//! Dictation: a recording goes through the service to the speech container, and the text
//! comes back. Nothing of it is kept.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body::{Frame, SizeHint};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tower::ServiceExt;
use triple_c_web::dictation::{Dictation, DictationTiming, MOST_BYTES};
use triple_c_web::routes::{router, table};
use triple_c_web::serve::serve;
use triple_c_web::voice;
use triple_c_web::AppState;

mod common;

use common::machine::{soon, until};
use common::stt::{Act, Heard, Stt};
use common::{add_user, send, Client, Reply, COOKIE, ORIGIN};

const PATH: &str = "/api/voice/transcriptions";
const MINE: &str = "/api/me/voice";
const ADMIN: &str = "/api/admin/voice";
const SECOND: usize = 32_000;

struct World {
    pool: PgPool,
    state: AppState,
    stt: Stt,
}

/// For everybody, or for a group.
async fn rule(pool: &PgPool, group: Option<&str>, dictation: bool) {
    sqlx::query(
        "INSERT INTO voice_rules (oidc_group, dictation) VALUES ($1, $2)
         ON CONFLICT (oidc_group) DO UPDATE SET dictation = $2",
    )
    .bind(group)
    .bind(dictation)
    .execute(pool)
    .await
    .unwrap();
}

impl World {
    /// Everybody may dictate.
    async fn new() -> World {
        World::with(DictationTiming::default()).await
    }

    async fn with(timing: DictationTiming) -> World {
        let pool = common::test_db().await;
        let stt = Stt::start().await;
        let mut state = common::state_with(pool.clone(), &[("TCW_DICTATION_URL", &stt.url)]);
        let url = state.config.dictation_url.clone().unwrap();
        state.dictation = Some(Arc::new(Dictation::new(&url, None, None, timing).unwrap()));
        rule(&pool, None, true).await;
        World { pool, state, stt }
    }

    fn router(&self) -> Router {
        router(self.state.clone())
    }

    async fn person(&self, name: &str) -> Person {
        let id = add_user(&self.pool, name, false, &[]).await;
        let client = Client::signed_in(&self.router(), &self.pool, id).await;
        Person {
            router: self.router(),
            client,
        }
    }

    /// The service on a real connection.
    async fn listen(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            self.router(),
            std::future::pending(),
            std::future::ready(()),
            Duration::from_secs(60),
            Duration::ZERO,
        ));
        address
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

struct Person {
    router: Router,
    client: Client,
}

impl Person {
    fn request(&self, body: Body) -> Request<Body> {
        self.client.request(Method::POST, PATH).body(body).unwrap()
    }

    async fn dictates(&self, sound: Vec<u8>) -> Reply {
        soon(send(&self.router, self.request(sound.into()))).await
    }

    fn dictates_beside(&self, sound: Vec<u8>) -> tokio::task::JoinHandle<Reply> {
        let (router, request) = (self.router.clone(), self.request(sound.into()));
        tokio::spawn(async move { send(&router, request).await })
    }

    /// The head of a request on a real connection.
    fn head(&self, length: usize) -> String {
        let token = self.client.token.as_deref().unwrap();
        format!(
            "POST {PATH} HTTP/1.1\r\nHost: tcw.example.com\r\nOrigin: {ORIGIN}\r\n\
             Cookie: {COOKIE}={token}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
        )
    }
}

/// Or a connection that nobody uses would stay for a minute and a half, and the next recording
/// would share its fate.
#[tokio::test]
async fn each_recording_has_a_connection_that_ends_with_it() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    world.stt.act(Act::Stay("Hello.".into()));
    for n in 1..=2 {
        let reply = ann.dictates(sound(SECOND)).await;
        assert_eq!(reply.json(), json!({ "text": "Hello.", "doubtful": false }));
        until(|| world.stt.closed() == n).await;
    }
    assert_eq!(world.stt.begun(), 2);
    world.finish().await;
}

/// Samples of which no two parts are the same.
fn sound(bytes: usize) -> Vec<u8> {
    let samples = (0..bytes as u32 / 2).map(|n| (n.wrapping_mul(2_654_435_761) >> 16) as u16);
    samples.flat_map(u16::to_le_bytes).collect()
}

/// A body that comes when a test sends it.
struct Slowly {
    pieces: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    length: Option<u64>,
    taken: Arc<AtomicUsize>,
}

impl http_body::Body for Slowly {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        let piece = ready!(self.pieces.poll_recv(cx));
        if let Some(Ok(piece)) = &piece {
            self.taken.fetch_add(piece.len(), Ordering::SeqCst);
        }
        Poll::Ready(piece.map(|piece| piece.map(Frame::data)))
    }

    fn size_hint(&self) -> SizeHint {
        self.length.map(SizeHint::with_exact).unwrap_or_default()
    }
}

/// With a length that is said, or none, and how much of it was taken.
fn slowly(
    length: Option<usize>,
) -> (
    mpsc::Sender<Result<Bytes, std::io::Error>>,
    Body,
    Arc<AtomicUsize>,
) {
    let (sender, pieces) = mpsc::channel(1);
    let taken = Arc::<AtomicUsize>::default();
    let body = Slowly {
        pieces,
        length: length.map(|length| length as u64),
        taken: taken.clone(),
    };
    (sender, Body::new(body), taken)
}

/// All of it, with a word that somebody has to look at it.
#[tokio::test]
async fn what_may_be_noise_comes_back_with_a_mark() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    for doubtful in [true, false] {
        let said = json!({ "text": "Yes yes yes.", "language": "en", "doubtful": doubtful });
        let said = said.to_string().into_bytes();
        world.stt.act(Act::Answer(200, String::new(), said));
        let reply = ann.dictates(sound(SECOND)).await;
        let expected = json!({ "text": "Yes yes yes.", "doubtful": doubtful });
        assert_eq!(reply.json(), expected);
    }
    world.finish().await;
}

#[tokio::test]
async fn what_was_said_comes_back() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    world.stt.says("  Run\u{7}  the tests.\r\nThen commit. ");
    let sound = sound(3 * SECOND);
    let reply = ann.dictates(sound.clone()).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    // As the writing box would have it: nothing that is a key.
    assert_eq!(
        reply.json(),
        json!({ "text": "Run the tests.\nThen commit.", "doubtful": false })
    );
    assert_eq!(reply.headers["content-type"], "application/json");
    let heard = Heard {
        language: None,
        token: None,
        vad: Some("true".into()),
        sound,
    };
    assert_eq!(world.stt.heard(), [heard]);
    world.finish().await;
}

#[tokio::test]
async fn the_language_is_named_only_if_one_is_chosen() {
    let world = World::new().await;
    let (ann, bob) = (world.person("ann").await, world.person("bob").await);
    let mine = ann.client.get(MINE).await.json();
    assert_eq!(
        (&mine["dictation"], &mine["language"]),
        (&json!(true), &json!(null))
    );
    let known = mine["languages"].as_array().unwrap();
    for code in ["de", "en", "es", "yue"] {
        assert!(known.contains(&json!(code)), "{code}");
    }
    let choose = |choice: Value| ann.client.send(Method::PUT, MINE, Some(choice));

    for language in [Some("de"), None, Some("es")] {
        let reply = choose(json!({ "language": language })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        assert_eq!(reply.json()["language"], json!(language));
        assert_eq!(
            ann.client.get(MINE).await.json()["language"],
            json!(language)
        );
        let reply = ann.dictates(sound(SECOND)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let heard = world.stt.heard().pop().unwrap();
        assert_eq!(heard.language.as_deref(), language);
    }
    bob.dictates(sound(SECOND)).await;
    assert_eq!(world.stt.heard().pop().unwrap().language, None);

    // Another one would end in an error there.
    for wrong in [
        json!({ "language": "xx" }),
        json!({ "language": "DE" }),
        json!({ "language": "de\r\nx: y" }),
        json!({ "language": 1 }),
        json!({}),
        json!({ "language": "de", "dictation": true }),
    ] {
        let reply = choose(wrong.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    assert_eq!(ann.client.get(MINE).await.json()["language"], "es");
    // The other choices are left as they are.
    let open = json!({ "writing_box": true });
    let path = "/api/me/preferences";
    let reply = ann.client.send(Method::PUT, path, Some(open.clone())).await;
    assert_eq!(reply.json(), open);
    choose(json!({ "language": "de" })).await;
    assert_eq!(ann.client.get(path).await.json(), open);
    assert_eq!(ann.client.get(MINE).await.json()["language"], "de");
    world.finish().await;
}

#[tokio::test]
async fn a_recording_is_passed_on_while_it_arrives() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    let sound = sound(10 * SECOND);
    let (browser, body, _) = slowly(Some(sound.len()));
    let request = ann.request(body);
    let router = ann.router.clone();
    let reply = tokio::spawn(async move { send(&router, request).await });
    let mut pieces = sound.chunks(SECOND).map(Bytes::copy_from_slice);
    browser.send(Ok(pieces.next().unwrap())).await.unwrap();
    // The container has it, though the rest is not there yet.
    until(|| world.stt.bytes() >= SECOND).await;
    assert!(world.stt.heard().is_empty());
    for piece in pieces {
        soon(browser.send(Ok(piece))).await.unwrap();
    }
    drop(browser);
    let reply = soon(reply).await.unwrap();
    assert_eq!(reply.json(), json!({ "text": "Hello.", "doubtful": false }));
    assert_eq!(world.stt.heard()[0].sound, sound);
    world.finish().await;
}

#[tokio::test]
async fn a_slow_container_gets_all_of_it() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    world.stt.reads(false);
    let sound = sound(MOST_BYTES as usize);
    let (browser, body, taken) = slowly(Some(sound.len()));
    let request = ann.request(body);
    let router = ann.router.clone();
    let reply = tokio::spawn(async move { send(&router, request).await });
    let pieces: Vec<_> = sound
        .chunks(16 * 1024)
        .map(Bytes::copy_from_slice)
        .collect();
    let sending = tokio::spawn(async move {
        for piece in pieces {
            browser.send(Ok(piece)).await.unwrap();
        }
    });
    // Until no more is taken for two seconds.
    let mut last = (0, Instant::now());
    soon(async {
        while last.1.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let now = taken.load(Ordering::SeqCst);
            if now != last.0 {
                last = (now, Instant::now());
            }
        }
    })
    .await;
    // The kernel holds as much of it as it likes: what the service does is in `voice_memory.rs`.
    world.stt.reads(true);
    soon(sending).await.unwrap();
    assert_eq!(soon(reply).await.unwrap().status, StatusCode::OK);
    assert_eq!(world.stt.heard()[0].sound, sound);
    world.finish().await;
}

#[tokio::test]
async fn too_much_too_little_and_no_length() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    let most = MOST_BYTES as usize;
    for (length, expected) in [
        (0, StatusCode::BAD_REQUEST),
        (SECOND / 2 - 2, StatusCode::BAD_REQUEST),
        (SECOND / 2 + 1, StatusCode::BAD_REQUEST),
        (most + 2, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let reply = ann.dictates(vec![0; length]).await;
        assert_eq!(reply.status, expected, "{length}");
    }
    let (browser, body, _) = slowly(None);
    drop(browser);
    let reply = soon(send(&ann.router, ann.request(body))).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(world.stt.begun(), 0);

    // Another length than was said: never a short recording that looks whole.
    for pieces in [vec![SECOND], vec![SECOND, SECOND, 2]] {
        let (browser, body, _) = slowly(Some(2 * SECOND));
        let request = ann.request(body);
        let router = ann.router.clone();
        let reply = tokio::spawn(async move { send(&router, request).await });
        for piece in pieces {
            // It may be refused before the last.
            let _ = browser.send(Ok(vec![1; piece].into())).await;
        }
        drop(browser);
        assert_eq!(soon(reply).await.unwrap().status, StatusCode::BAD_REQUEST);
    }
    for good in [SECOND / 2, most] {
        assert_eq!(ann.dictates(vec![0; good]).await.status, StatusCode::OK);
    }
    assert_eq!(world.stt.heard().len(), 2);
    world.finish().await;
}

#[tokio::test]
async fn a_browser_that_leaves_ends_it() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    let (browser, body, _) = slowly(Some(4 * SECOND));
    let request = ann.request(body);
    let router = ann.router.clone();
    let reply = tokio::spawn(async move { send(&router, request).await });
    browser.send(Ok(sound(SECOND).into())).await.unwrap();
    until(|| world.stt.bytes() >= SECOND).await;
    let gone = std::io::Error::other("gone");
    browser.send(Err(gone)).await.unwrap();
    // The container sees that it is not whole.
    until(|| world.stt.broken() == 1).await;
    assert_eq!(soon(reply).await.unwrap().status, StatusCode::BAD_REQUEST);
    assert!(world.stt.heard().is_empty());

    // On a real connection too.
    let address = world.listen().await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = ann.head(4 * SECOND);
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&sound(SECOND)).await.unwrap();
    until(|| world.stt.begun() == 2 && world.stt.bytes() >= 2 * SECOND).await;
    drop(stream);
    until(|| world.stt.broken() == 2).await;
    until_free(&ann).await;
    world.finish().await;
}

/// Waits until a person's place is given back.
async fn until_free(person: &Person) {
    soon(async {
        while person.dictates(sound(SECOND)).await.status == StatusCode::CONFLICT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn when_the_browser_leaves_the_container_is_left_too() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    world.stt.answers(false);
    let address = world.listen().await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = ann.head(SECOND);
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&sound(SECOND)).await.unwrap();
    world.stt.until_waiting(1).await;
    assert_eq!(world.stt.left(), 0);
    let left = Instant::now();
    drop(stream);
    until(|| world.stt.left() == 1).await;
    // Not only when the time for all of it is over.
    assert!(left.elapsed() < Duration::from_secs(20));
    world.stt.answers(true);
    until_free(&ann).await;
    world.finish().await;
}

#[tokio::test]
async fn after_the_whole_time_it_is_given_up() {
    let timing = DictationTiming {
        whole: Duration::from_secs(3),
        ..DictationTiming::default()
    };
    let world = World::with(timing).await;
    let (ann, bob) = (world.person("ann").await, world.person("bob").await);
    world.stt.answers(false);
    let reply = ann.dictates(sound(SECOND)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json(), json!({ "trouble": "slow" }));
    until(|| world.stt.left() == 1).await;
    // Also with a browser that is too slow.
    let (_browser, body, _) = slowly(Some(SECOND));
    let reply = soon(send(&bob.router, bob.request(body))).await;
    assert_eq!(reply.status, StatusCode::REQUEST_TIMEOUT);
    world.stt.answers(true);
    assert_eq!(ann.dictates(sound(SECOND)).await.json()["text"], "Hello.");
    assert_eq!(bob.dictates(sound(SECOND)).await.json()["text"], "Hello.");
    world.finish().await;
}

/// Sends all of a recording before it reads a word of the answer, as browsers do.
async fn sends_first(address: SocketAddr, person: &Person, bytes: usize) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = person.head(bytes);
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&vec![0; bytes]).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn a_refusal_arrives_though_the_recording_does_not_end() {
    let world = World::new().await;
    let address = world.listen().await;
    let most = MOST_BYTES as usize;
    let ann = world.person("ann").await;

    // Another one is under way.
    world.stt.answers(false);
    let first = ann.dictates_beside(sound(SECOND));
    world.stt.until_waiting(1).await;
    let answer = soon(sends_first(address, &ann, most)).await;
    assert!(answer.starts_with("HTTP/1.1 409 "), "{answer}");
    world.stt.answers(true);
    assert_eq!(soon(first).await.unwrap().status, StatusCode::OK);

    // Too often.
    for _ in 1..20 {
        assert_eq!(ann.dictates(sound(SECOND)).await.status, StatusCode::OK);
    }
    let answer = soon(sends_first(address, &ann, most)).await;
    assert!(answer.starts_with("HTTP/1.1 429 "), "{answer}");
    assert!(answer.to_lowercase().contains("retry-after: "), "{answer}");

    // Not allowed.
    let bob = world.person("bob").await;
    rule(&world.pool, None, false).await;
    let answer = soon(sends_first(address, &bob, most)).await;
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
    assert!(answer.contains("switched off"), "{answer}");
    assert_eq!(world.stt.begun(), 20);
    world.finish().await;
}

#[tokio::test]
async fn a_refusal_waits_only_so_long_and_only_for_four() {
    let timing = DictationTiming {
        rest: Duration::from_secs(4),
        ..DictationTiming::default()
    };
    let world = World::with(timing).await;
    rule(&world.pool, None, false).await;
    let ann = world.person("ann").await;
    // They send nothing at all.
    let start = Instant::now();
    let mut waiting = tokio::task::JoinSet::new();
    let mut browsers = Vec::new();
    let mut slow = || {
        let (browser, body, _) = slowly(Some(SECOND));
        browsers.push(browser);
        (ann.router.clone(), ann.request(body))
    };
    for _ in 0..5 {
        let (router, request) = slow();
        waiting.spawn(async move {
            let status = send(&router, request).await.status;
            (status, start.elapsed())
        });
    }
    let mut ended = Vec::new();
    while let Some(one) = soon(waiting.join_next()).await {
        let (status, after) = one.unwrap();
        assert_eq!(status, StatusCode::FORBIDDEN);
        ended.push(after);
    }
    let at_once = ended.iter().filter(|after| **after < timing.rest);
    assert_eq!(at_once.count(), 1, "{ended:?}");
    // And the places are there again.
    let (router, request) = slow();
    let start = Instant::now();
    soon(send(&router, request)).await;
    assert!(start.elapsed() >= timing.rest);
    world.finish().await;
}

/// What is refused is read to its end, but not for ever.
#[tokio::test]
async fn no_more_is_read_of_what_is_refused_than_a_recording_can_have() {
    let timing = DictationTiming {
        rest: Duration::from_secs(60),
        ..DictationTiming::default()
    };
    let world = World::with(timing).await;
    let ann = world.person("ann").await;
    let most = MOST_BYTES as usize;
    let (browser, body, taken) = slowly(Some(10 * most));
    let (router, request) = (ann.router.clone(), ann.request(body));
    let reply = tokio::spawn(async move { send(&router, request).await });
    let piece = Bytes::from(vec![0; SECOND]);
    let mut sent = 0;
    while sent < 4 * most && browser.send(Ok(piece.clone())).await.is_ok() {
        sent += piece.len();
    }
    drop(browser);
    let reply = soon(reply).await.unwrap();
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    let taken = taken.load(Ordering::SeqCst);
    assert!(taken >= most && taken <= most + SECOND, "{taken}");
    world.finish().await;
}

#[tokio::test]
async fn the_fifth_waits_and_the_thirteenth_does_not() {
    let world = World::new().await;
    world.stt.answers(false);
    let mut people = Vec::new();
    for n in 0..13 {
        people.push(world.person(&format!("user{n}")).await);
    }
    let mut under_way = Vec::new();
    for person in &people[..4] {
        under_way.push(person.dictates_beside(sound(SECOND)));
    }
    world.stt.until_waiting(4).await;
    let dictation = world.state.dictation.clone().unwrap();
    for (n, person) in people[4..12].iter().enumerate() {
        under_way.push(person.dictates_beside(sound(SECOND)));
        until(|| dictation.waiting() == n + 1).await;
    }
    let reply = people[12].dictates(sound(SECOND)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        reply.text().contains("others are dictating"),
        "{}",
        reply.text()
    );
    assert_eq!(world.stt.begun(), 4);

    // One of those who wait goes, and is not passed on.
    under_way.pop().unwrap().abort();
    until(|| dictation.waiting() == 7).await;
    world.stt.answers(true);
    for one in under_way {
        assert_eq!(soon(one).await.unwrap().status, StatusCode::OK);
    }
    assert_eq!((world.stt.begun(), world.stt.most_waiting()), (11, 4));
    assert_eq!(
        people[12].dictates(sound(SECOND)).await.status,
        StatusCode::OK
    );
    world.finish().await;
}

#[tokio::test]
async fn who_waits_too_long_hears_that_others_dictate() {
    let timing = DictationTiming {
        queue: Duration::from_secs(2),
        ..DictationTiming::default()
    };
    let world = World::with(timing).await;
    world.stt.answers(false);
    let mut under_way = Vec::new();
    for n in 0..4 {
        let person = world.person(&format!("user{n}")).await;
        under_way.push(person.dictates_beside(sound(SECOND)));
    }
    world.stt.until_waiting(4).await;
    let ann = world.person("ann").await;
    let reply = ann.dictates(sound(SECOND)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(world.stt.begun(), 4);
    world.finish().await;
}

#[tokio::test]
async fn whoever_may_not_any_more_after_waiting_is_refused() {
    let world = World::new().await;
    world.stt.answers(false);
    let mut under_way = Vec::new();
    for n in 0..4 {
        let person = world.person(&format!("user{n}")).await;
        under_way.push(person.dictates_beside(sound(SECOND)));
    }
    world.stt.until_waiting(4).await;
    let ann = world.person("ann").await;
    let late = ann.dictates_beside(sound(SECOND));
    let dictation = world.state.dictation.clone().unwrap();
    until(|| dictation.waiting() == 1).await;
    rule(&world.pool, None, false).await;
    world.stt.answers(true);
    assert_eq!(soon(late).await.unwrap().status, StatusCode::FORBIDDEN);
    assert_eq!(world.stt.begun(), 4);
    world.finish().await;
}

#[tokio::test]
async fn the_answer_is_never_silent_for_long() {
    let timing = DictationTiming {
        breath: Duration::from_millis(300),
        ..DictationTiming::default()
    };
    let world = World::with(timing).await;
    let ann = world.person("ann").await;
    world.stt.answers(false);
    let request = ann.request(sound(SECOND).into());
    // The answer begins while the container works.
    let response = soon(ann.router.clone().oneshot(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // A proxy must neither collect it nor keep it.
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let mut body = response.into_body();
    for _ in 0..3 {
        let piece = soon(body.frame()).await.unwrap().unwrap();
        assert_eq!(piece.into_data().unwrap(), " ");
    }
    world.stt.answers(true);
    let rest = soon(body.collect()).await.unwrap().to_bytes();
    let answer: Value = serde_json::from_slice(&rest).unwrap();
    assert_eq!(answer, json!({ "text": "Hello.", "doubtful": false }));
    world.finish().await;
}

#[tokio::test]
async fn each_trouble_has_its_answer() {
    let world = World::new().await;
    let gone = json!({ "trouble": "gone" });
    let answer =
        |status, headers: &str, body: &[u8]| Act::Answer(status, headers.into(), body.into());
    let elsewhere = Stt::start().await;
    let redirect = format!("Location: {}/transcribe\r\n", elsewhere.url);
    let large = json!({ "text": "x".repeat(10 << 20), "language": "en" }).to_string();
    let long = json!({ "text": "x".repeat(33 << 10), "language": "en" }).to_string();
    let much_else = json!({ "text": "Hi.", "else": "x".repeat(65 << 10) }).to_string();
    for (n, act) in [
        answer(500, "", b"Internal Server Error"),
        answer(500, "", br#"{"text":"Hi."}"#),
        answer(503, "", br#"{"error":"Model not loaded"}"#),
        answer(200, "", b"<html>A page</html>"),
        answer(200, "", br#"{"language":"en"}"#),
        answer(200, "", large.as_bytes()),
        answer(200, "", long.as_bytes()),
        answer(200, "", much_else.as_bytes()),
        answer(307, &redirect, b""),
        answer(302, &redirect, b""),
        Act::CloseAfter(0),
        Act::CloseAfter(SECOND),
        Act::CloseAfter(usize::MAX),
    ]
    .into_iter()
    .enumerate()
    {
        world.stt.act(act);
        let person = world.person(&format!("user{n}")).await;
        let reply = person.dictates(sound(20 * SECOND)).await;
        assert_eq!(reply.status, StatusCode::OK, "{n}");
        assert_eq!(reply.json(), gone, "{n}");
        // Nothing holds the place any more.
        world.stt.says("Hello.");
        let reply = person.dictates(sound(SECOND)).await;
        assert_eq!(
            reply.json(),
            json!({ "text": "Hello.", "doubtful": false }),
            "{n}"
        );
    }
    assert_eq!(elsewhere.begun(), 0);
    // Nobody is there.
    let ann = world.person("ann").await;
    world.stt.act(Act::Say(String::new()));
    assert_eq!(
        ann.dictates(sound(SECOND)).await.json(),
        json!({ "text": "", "doubtful": false })
    );
    let World { pool, state, stt } = world;
    drop(stt);
    tokio::task::yield_now().await;
    let reply = soon(ann.dictates(sound(20 * SECOND))).await;
    assert_eq!(reply.json(), gone);
    World {
        pool,
        state,
        stt: elsewhere,
    }
    .finish()
    .await;
}

#[tokio::test]
async fn off_wins_among_groups() {
    let pool = common::test_db().await;
    let mut people = Vec::new();
    for groups in [
        &[][..],
        &["on"],
        &["off"],
        &["on", "off"],
        &["other", "on"],
        &["other"],
    ] {
        people.push(add_user(&pool, &groups.join("-"), false, groups).await);
    }
    let may = async || {
        let mut may = Vec::new();
        for person in &people {
            may.push(voice::may_dictate(&pool, *person).await.unwrap());
        }
        may
    };
    // Nobody may until an admin says so.
    assert_eq!(may().await, [false; 6]);
    rule(&pool, Some("on"), true).await;
    rule(&pool, Some("off"), false).await;
    assert_eq!(may().await, [false, true, false, false, true, false]);
    rule(&pool, None, true).await;
    assert_eq!(may().await, [true, true, false, false, true, true]);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn without_the_address_there_is_no_dictation() {
    let pool = common::test_db().await;
    rule(&pool, None, true).await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", true, &[]).await;
    let ann = Person {
        client: Client::signed_in(&router, &pool, ann).await,
        router,
    };
    assert_eq!(ann.client.get(MINE).await.json()["dictation"], false);
    assert_eq!(
        ann.dictates(sound(SECOND)).await.status,
        StatusCode::NOT_FOUND
    );
    let shown = ann.client.get(ADMIN).await.json();
    assert_eq!(
        (&shown["is_set_up"], &shown["answers"]),
        (&json!(false), &json!(false))
    );
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn only_one_route_passes_a_body_on() {
    let streamed: Vec<_> = table()
        .into_iter()
        .filter(|route| route.is_streamed)
        .map(|route| (route.method, route.path, route.body_limit))
        .collect();
    assert_eq!(streamed, [(Method::POST, PATH, MOST_BYTES as usize)]);
}

#[tokio::test]
async fn without_a_session_nothing_is_read() {
    let world = World::new().await;
    let (browser, body, taken) = slowly(Some(SECOND));
    let request = Request::post(PATH).header("origin", ORIGIN).body(body);
    let reply = soon(send(&world.router(), request.unwrap())).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(taken.load(Ordering::SeqCst), 0);
    drop(browser);
    world.finish().await;
}

#[tokio::test]
async fn an_admin_sees_what_the_container_is() {
    let world = World::new().await;
    let root = add_user(&world.pool, "root", true, &[]).await;
    let root = Client::signed_in(&world.router(), &world.pool, root).await;
    let look = async || {
        let shown = root.get(ADMIN).await.json();
        let of = |name: &str| shown[name].clone();
        json!([of("is_set_up"), of("answers"), of("model"), of("is_old")])
    };
    assert_eq!(look().await, json!([true, true, "small", false]));
    let answers = |status: u16, body: &str| {
        *world.stt.health.lock().unwrap() = (status, body.to_owned());
    };
    // As it was before it named its model.
    answers(200, r#"{"status":"ok"}"#);
    assert_eq!(look().await, json!([true, true, null, true]));
    answers(
        200,
        &json!({ "status": "ok", "model": "x".repeat(1000) }).to_string(),
    );
    assert_eq!(look().await, json!([true, true, null, false]));
    for (status, body) in [(503, "{}"), (200, "<html>"), (200, "[]")] {
        answers(status, body);
        assert_eq!(look().await, json!([true, false, null, false]), "{body}");
    }
    world.finish().await;
}

/// The container may stand on another machine, where others could reach it.
#[tokio::test]
async fn a_shared_secret_goes_with_each_recording_and_its_state_is_shown() {
    let secret = "not-a-real-secret-of-stt";
    let pool = common::test_db().await;
    let stt = Stt::start().await;
    rule(&pool, None, true).await;
    let ann = add_user(&pool, "ann", true, &[]).await;
    for (asks_for, has, expected) in [
        (None, None, "none"),
        (None, Some(secret), "not_asked"),
        (Some(secret), Some(secret), "good"),
        (Some(secret), None, "wrong"),
        (Some(secret), Some("another-secret-of-stt"), "wrong"),
    ] {
        *stt.token.lock().unwrap() = asks_for.map(str::to_owned);
        let mut vars = vec![("TCW_DICTATION_URL", stt.url.as_str())];
        vars.extend(has.map(|token| ("TCW_DICTATION_TOKEN", token)));
        let service = router(common::state_with(pool.clone(), &vars));
        let ann = Client::signed_in(&service, &pool, ann).await;
        let shown = ann.get(ADMIN).await.json();
        assert_eq!(shown["secret"], expected);
        assert_eq!(shown["address"], stt.url.as_str());
        let request = ann.request(Method::POST, PATH);
        let sound = Body::from(vec![0; SECOND]);
        let reply = soon(send(&service, request.body(sound).unwrap())).await;
        assert_eq!(reply.json()["text"], "Hello.", "{}", reply.text());
        let heard = stt.heard().pop().unwrap();
        assert_eq!(heard.token.as_deref(), has);
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_admin_switches_it_on_and_off() {
    let world = World::new().await;
    rule(&world.pool, None, false).await;
    let root = add_user(&world.pool, "root", true, &["staff", "ops"]).await;
    let root = Client::signed_in(&world.router(), &world.pool, root).await;
    let change = async |method: Method, path: &str, body: Value| {
        let path = format!("{ADMIN}{path}");
        root.send(method, &path, Some(body)).await.status
    };
    let shown = root.get(ADMIN).await.json();
    assert_eq!(shown["everybody"]["dictation"], false);
    assert_eq!(shown["groups"], json!([]));
    assert_eq!(shown["known_groups"], json!(["ops", "staff"]));
    let may = async || root.get(MINE).await.json()["dictation"].clone();
    assert_eq!(may().await, false);

    let seen = &shown["everybody"]["version"];
    let on = json!({ "dictation": true, "version": seen });
    let done = StatusCode::NO_CONTENT;
    assert_eq!(change(Method::PUT, "/everybody", on.clone()).await, done);
    assert_eq!(may().await, true);
    // Two admins: the other one has seen what it was before.
    assert_eq!(
        change(Method::PUT, "/everybody", on).await,
        StatusCode::CONFLICT
    );
    // As it is already: that is no change, and not in the log.
    let same = json!({ "dictation": true });
    assert_eq!(change(Method::PUT, "/everybody", same).await, done);

    let none = &shown["version_of_none"];
    let off = json!({ "dictation": false, "version": none });
    let group = "/groups?group=staff";
    assert_eq!(change(Method::PUT, group, off.clone()).await, done);
    assert_eq!(change(Method::PUT, group, off).await, StatusCode::CONFLICT);
    assert_eq!(may().await, false);
    let shown = root.get(ADMIN).await.json();
    let staff = &shown["groups"][0];
    assert_eq!(
        (&staff["group"], &staff["dictation"]),
        (&json!("staff"), &json!(false))
    );
    assert_eq!(
        change(Method::DELETE, group, json!({ "version": none })).await,
        StatusCode::CONFLICT
    );
    let seen = json!({ "version": staff["version"] });
    assert_eq!(change(Method::DELETE, group, seen).await, done);
    assert_eq!(may().await, true);

    for (path, body) in [
        ("/everybody", json!({})),
        ("/everybody", json!({ "dictation": null })),
        ("/everybody", json!({ "dictation": true, "other": 1 })),
        ("/everybody", json!({ "dictation": true, "reading": null })),
        ("/everybody", json!({ "reading": true })),
        ("/groups?group=", json!({ "dictation": true })),
        ("/groups", json!({ "dictation": true })),
    ] {
        assert_eq!(
            change(Method::PUT, path, body.clone()).await,
            StatusCode::BAD_REQUEST,
            "{path} {body}"
        );
    }

    // Each change is in the log, and dictating is not.
    let logged: Vec<(String, Option<String>, Value)> =
        sqlx::query_as("SELECT action, target_label, detail FROM activity ORDER BY at, id")
            .fetch_all(&world.pool)
            .await
            .unwrap();
    let logged: Vec<_> = logged
        .into_iter()
        .map(|(a, t, d)| (a, t.unwrap(), d))
        .collect();
    let entry = |target: &str, old: Value, new: Value| {
        let detail = json!({ "old": old, "new": new });
        ("set_voice".to_owned(), target.to_owned(), detail)
    };
    let of = |dictation: bool| {
        json!({ "dictation": dictation, "reading": true, "service_voices": false,
                "services": null, "speak_characters": 100_000, "own_voice": true,
                "calls": false })
    };
    let (on, off) = (of(true), of(false));
    assert_eq!(
        logged,
        [
            entry("everybody", off.clone(), on),
            entry("staff", json!(null), off.clone()),
            entry("staff", off, json!(null)),
        ]
    );
    world.finish().await;
}

#[tokio::test]
async fn one_large_piece_is_passed_on_in_small_ones() {
    let world = World::new().await;
    let ann = world.person("ann").await;
    let all = sound(MOST_BYTES as usize);
    let reply = ann.dictates(all.clone()).await;
    assert_eq!(reply.json(), json!({ "text": "Hello.", "doubtful": false }));
    assert!(world.stt.heard()[0].sound == all);
    world.finish().await;
}

/// Each part of a rule for itself. A page from before there was reading aloud says nothing
/// of it, and must not allow what an admin has forbidden.
#[tokio::test]
async fn an_admin_switches_reading_aloud_off_and_an_old_page_does_not_undo_it() {
    let world = World::new().await;
    let root = add_user(&world.pool, "root", true, &["staff"]).await;
    let root = Client::signed_in(&world.router(), &world.pool, root).await;
    let change = async |path: &str, body: Value| {
        let path = format!("{ADMIN}{path}");
        let reply = root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    let may = async || {
        let mine = root.get(MINE).await.json();
        (mine["dictation"] == true, mine["reading"] == true)
    };
    assert_eq!(may().await, (true, true));
    change("/everybody", json!({ "dictation": true, "reading": false })).await;
    assert_eq!(may().await, (true, false));
    change("/everybody", json!({ "dictation": false })).await;
    assert_eq!(may().await, (false, false));
    let shown = root.get(ADMIN).await.json();
    assert_eq!(shown["everybody"]["reading"], false);
    // For a group nothing was set, so it is as at first.
    change("/groups?group=staff", json!({ "dictation": false })).await;
    assert_eq!(may().await, (false, true));
    change(
        "/groups?group=staff",
        json!({ "dictation": true, "reading": false }),
    )
    .await;
    assert_eq!(may().await, (true, false));
    change("/groups?group=staff", json!({ "dictation": true })).await;
    assert_eq!(may().await, (true, false));
    world.finish().await;
}

/// Nobody may at first. Off wins among groups, a new rule begins as it is for everybody, and a
/// page from before there were calls changes nothing of them.
#[tokio::test]
async fn an_admin_allows_voice_calls_and_an_old_page_does_not_undo_it() {
    let world = World::new().await;
    let root = add_user(&world.pool, "root", true, &[]).await;
    let root = Client::signed_in(&world.router(), &world.pool, root).await;
    let mut people = Vec::new();
    for groups in [&[][..], &["a"], &["b"], &["a", "b"]] {
        people.push(add_user(&world.pool, &groups.join("-"), false, groups).await);
    }
    let change = async |path: &str, body: Value| {
        let path = format!("{ADMIN}{path}");
        let reply = root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    let may = async || {
        let mut may = Vec::new();
        for person in &people {
            may.push(voice::rule_of(&world.pool, *person).await.unwrap().calls);
        }
        may
    };
    let rule = |calls: bool| json!({ "dictation": true, "calls": calls });
    let old = || json!({ "dictation": true });
    assert_eq!(may().await, [false; 4]);
    change("/groups?group=a", rule(true)).await;
    assert_eq!(may().await, [false, true, false, true]);
    // Of another part of the rule.
    change("/groups?group=b", old()).await;
    assert_eq!(may().await, [false, true, false, false]);
    change("/everybody", rule(true)).await;
    assert_eq!(may().await, [true, true, false, false]);
    change("/everybody", old()).await;
    change("/groups?group=a", old()).await;
    change("/groups?group=b", old()).await;
    assert_eq!(may().await, [true, true, false, false]);
    assert_eq!(
        root.get(ADMIN).await.json()["groups"][1]["calls"],
        json!(false)
    );
    let path = format!("{ADMIN}/groups?group=b");
    let reply = root.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    change("/groups?group=b", old()).await;
    assert_eq!(may().await, [true; 4]);
    world.finish().await;
}

#[tokio::test]
#[ignore = "needs the real container: TCW_LIVE_DICTATION_URL, a recording of speech in _SOUND, and _TOKEN and _CA if it has them"]
async fn the_real_container_takes_a_recording() {
    let live = |name: &str| std::env::var(format!("TCW_LIVE_DICTATION_{name}")).ok();
    let ca = live("CA").map(|path| std::fs::read_to_string(path).unwrap());
    let given = [
        ("TCW_DICTATION_URL", live("URL")),
        ("TCW_DICTATION_TOKEN", live("TOKEN")),
        ("TCW_VOICE_CA", ca),
    ];
    let given = given.iter();
    let given: Vec<_> = given
        .filter_map(|(name, value)| Some((*name, value.as_deref()?)))
        .collect();
    let mut world = World::new().await;
    world.state.dictation = common::state_with(world.pool.clone(), &given).dictation;
    let id = add_user(&world.pool, "root", true, &[]).await;
    let admin = Client::signed_in(&world.router(), &world.pool, id).await;
    println!("{}", admin.get("/api/admin/voice").await.text());
    let ann = world.person("ann").await;
    let sound = std::fs::read(live("SOUND").unwrap()).unwrap();
    let reply = send(&ann.router, ann.request(sound.into())).await;
    println!("{}", reply.text());
    // The status is sent before it is known whether that goes well.
    assert_ne!(reply.json()["text"].as_str().unwrap(), "");
    world.finish().await;
}
