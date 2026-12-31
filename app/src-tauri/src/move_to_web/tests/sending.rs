//! The whole way with a small service: what is sent, what is waited for, what
//! ends it, and that neither code nor pass gets out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::service::{Instead, Service, CODE, PASS};
use super::*;
use crate::move_to_web::client::{read_line, BadLine};
use crate::move_to_web::copies::{Copies, Keep, View};
use crate::move_to_web::run::{Notes, Outcome, Source, Stage, Timing};
use crate::move_to_web::store;

/// The app: the project's container, and what the page was shown.
pub(super) struct App {
    pub world: World,
    /// Where the project is, if not in this process.
    pub container: Option<Inside>,
    pub is_running: Arc<AtomicBool>,
    pub seen: Arc<Mutex<Vec<View>>>,
    pub copies: Arc<Copies>,
    pub project: String,
}

pub(super) struct Here {
    inside: Inside,
    is_running: Arc<AtomicBool>,
}

impl Source for Here {
    async fn inside(&self) -> Result<Inside, MoveError> {
        match self.is_running.load(Ordering::SeqCst) {
            true => Ok(self.inside.clone()),
            false => Err(MoveError::NotRunning),
        }
    }
    fn known(&self) -> Known {
        known()
    }
    fn name(&self) -> String {
        "Beans\u{202e} and\npeas".to_string()
    }
}

pub(super) const FAST: Timing = Timing {
    look: Duration::from_millis(20),
    again: Duration::from_millis(20),
    longest: Duration::from_millis(100),
    felt: Duration::from_secs(20),
    measure: 8 << 20,
};

pub(super) fn memory() -> Keep {
    Keep::Memory(Arc::default())
}

impl App {
    pub fn new() -> App {
        App::with(memory())
    }

    pub fn with(keep: Keep) -> App {
        App::of(World::filled(), keep)
    }

    pub fn of(world: World, keep: Keep) -> App {
        let seen: Arc<Mutex<Vec<View>>> = Arc::default();
        let copies = open(&world, keep, &seen);
        App {
            world,
            container: None,
            is_running: Arc::new(AtomicBool::new(true)),
            seen,
            copies,
            // The claims are for the whole process.
            project: uuid::Uuid::new_v4().to_string(),
        }
    }

    pub fn source(&self) -> Here {
        Here {
            inside: self
                .container
                .clone()
                .unwrap_or_else(|| self.world.inside()),
            is_running: self.is_running.clone(),
        }
    }

    pub async fn choice(&self) -> Choice {
        let there = self.copies.look(&self.project, self.source()).await;
        everything(&there.unwrap())
    }

    pub async fn sign_in(&self, line: &str) -> Result<View, String> {
        let choice = self.choice().await;
        self.copies
            .sign_in(&self.project, self.source(), line, &choice, None)
            .await
    }

    /// As far as "Start", in three bundles.
    pub async fn begun(&self, service: &Service) {
        self.sign_in(&service.line()).await.unwrap();
        self.divide(Some(3));
        self.start().await;
    }

    /// Each conversation, skill and so on in a bundle of its own, and not more
    /// than so many of them.
    pub fn divide(&self, most: Option<usize>) {
        let path = self.world.store.join(&self.project).join("plan.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let batches = saved["plan"]["batches"].as_array().unwrap();
        let all = batches.iter().flat_map(|batch| batch.as_array().unwrap());
        let mut files: Vec<Vec<Value>> = Vec::new();
        for file in all {
            match files.last_mut() {
                Some(last) if last[0]["unit"] == file["unit"] => last.push(file.clone()),
                _ => files.push(vec![file.clone()]),
            }
        }
        let most = most.unwrap_or(files.len());
        saved["plan"]["batches"] = json!(files[..most]);
        std::fs::write(path, saved.to_string()).unwrap();
    }

    pub async fn start(&self) {
        let started = self
            .copies
            .start(&self.project, self.source(), Notes::Beside)
            .await;
        assert!(matches!(started.unwrap(), View::Going { .. }));
    }

    pub async fn resume(&self) {
        self.go_on(None).await;
    }

    pub async fn go_on(&self, without: Option<u64>) {
        let source = self.source();
        let going = self.copies.resume(&self.project, source, without).await;
        assert!(matches!(going.unwrap(), View::Going { .. }));
    }

    pub async fn cancel(&self) -> View {
        let cancelled = self.copies.cancel(&self.project).await;
        cancelled.unwrap()
    }

    pub fn view(&self) -> View {
        self.copies.view(&self.project)
    }

    pub async fn ended(&self) -> View {
        for _ in 0..1500 {
            match self.view() {
                View::Going { .. } => tokio::time::sleep(Duration::from_millis(20)).await,
                there => return there,
            }
        }
        panic!("it goes on and on: {:?}", self.view());
    }

    pub async fn done(&self) -> Outcome {
        match self.ended().await {
            View::Done {
                outcome,
                is_unseen: false,
                ..
            } => *outcome,
            other => panic!("{other:?}"),
        }
    }

    /// What came of it, if the last answer of the service was lost.
    pub async fn ended_unseen(&self) -> Outcome {
        match self.ended().await {
            View::Done {
                outcome,
                is_unseen: true,
                ..
            } => *outcome,
            other => panic!("{other:?}"),
        }
    }

    /// Code of the problem, and what can be done.
    pub async fn stopped(&self) -> (String, [bool; 3]) {
        match self.ended().await {
            View::Stopped {
                problem,
                can_continue,
                can_cancel,
                can_forget,
                ..
            } => (problem.code, [can_continue, can_cancel, can_forget]),
            other => panic!("{other:?}"),
        }
    }

    /// But for the lock, which has nothing in it.
    pub fn folder_is_empty(&self) -> bool {
        self.files().iter().all(|name| name == "lock")
    }

    pub fn files(&self) -> Vec<String> {
        let folder = self.world.store.join(&self.project);
        let files = std::fs::read_dir(folder).into_iter().flatten();
        let mut names: Vec<String> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// A second window of the app, with the same disk and keychain.
    pub fn window(&self) -> Arc<Copies> {
        open(&self.world, self.copies.kept_for_tests(), &Arc::default())
    }

    pub fn waited_for(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let mut codes: Vec<String> = seen
            .iter()
            .filter_map(|view| match view {
                View::Going { progress, .. } => Some(progress.waiting.as_ref()?.code.clone()),
                _ => None,
            })
            .collect();
        codes.dedup();
        codes
    }

    /// The app is started again: the disk and the keychain are what they were.
    pub fn again(self) -> App {
        let copies = open(&self.world, self.copies.kept_for_tests(), &self.seen);
        App { copies, ..self }
    }
}

pub(super) fn open(world: &World, keep: Keep, seen: &Arc<Mutex<Vec<View>>>) -> Arc<Copies> {
    open_with(world, keep, seen, FAST)
}

pub(super) fn open_with(
    world: &World,
    keep: Keep,
    seen: &Arc<Mutex<Vec<View>>>,
    timing: Timing,
) -> Arc<Copies> {
    let seen = seen.clone();
    let tell = Arc::new(move |_: &str, view: &View| seen.lock().unwrap().push(view.clone()));
    Copies::for_tests(world.store.clone(), keep, timing, tell)
}

// ── the line ─────────────────────────────────────────────────────────────────

#[test]
fn only_an_https_address_with_a_code_is_a_line() {
    let good = format!("  https://web.example.com/move#{CODE}\n");
    let (address, code) = read_line(&good).unwrap();
    assert_eq!(address.as_str(), "https://web.example.com/");
    assert_eq!(address.host(), "web.example.com");
    assert_eq!(code.expose(), CODE);
    let below = format!("https://web.example.com:8443/tools/move#{CODE}");
    let (address, _) = read_line(&below).unwrap();
    assert_eq!(address.as_str(), "https://web.example.com:8443/tools/");
    assert_eq!(address.host(), "web.example.com:8443/tools");

    for (line, why) in [
        (String::new(), BadLine::Other),
        (CODE.to_string(), BadLine::Other),
        ("https://web.example.com/move".into(), BadLine::NoCode),
        (
            format!("https://web.example.com/move#{}", &CODE[..40]),
            BadLine::NoCode,
        ),
        (
            format!("https://web.example.com/move#{PASS}"),
            BadLine::NoCode,
        ),
        (
            format!("https://web.example.com/move#{CODE}x"),
            BadLine::NoCode,
        ),
        (
            format!("http://web.example.com/move#{CODE}"),
            BadLine::NotSafe,
        ),
        (
            format!("https://web.example.com/other#{CODE}"),
            BadLine::Other,
        ),
        (
            format!("https://web.example.com/remove#{CODE}"),
            BadLine::Other,
        ),
        // The first would look like that host, and be another one.
        (
            format!("https://web.example.com@192.0.2.7/move#{CODE}"),
            BadLine::Other,
        ),
        (
            format!("https://web.example.com/move?to=x#{CODE}"),
            BadLine::Other,
        ),
        (
            format!("file://web.example.com/move#{CODE}"),
            BadLine::Other,
        ),
        (
            format!("https://web.example.com/mo ve#{CODE}"),
            BadLine::Other,
        ),
        (
            format!("https://{}.example.com/move#{CODE}", "a".repeat(400)),
            BadLine::Other,
        ),
    ] {
        assert_eq!(read_line(&line).err(), Some(why), "{line}");
    }
    // A letter of another alphabet does not pass for one of ours.
    let (address, _) = read_line(&format!("https://web.ex\u{0430}mple.com/move#{CODE}")).unwrap();
    assert!(address.host().contains("xn--"), "{}", address.host());
}

// ── the whole way ────────────────────────────────────────────────────────────

#[tokio::test]
async fn everything_that_was_chosen_arrives_and_nothing_stays_here() {
    let service = Service::start().await;
    let app = App::new();
    let View::SignedIn {
        to,
        needed,
        free,
        conversations,
        has_memory,
        trouble,
        files: None,
    } = app.sign_in(&service.line()).await.unwrap()
    else {
        panic!("not signed in");
    };
    assert_eq!((to.system.as_str(), to.account.as_str()), ("garden", "ann"));
    assert!(service.address.contains(&to.host));
    assert!(needed > 512 << 20);
    assert_eq!((free, conversations), (Some(40_000_000_000), Some(3)));
    assert!(has_memory && trouble.is_none());
    // Nothing is sent before somebody has seen where it goes.
    assert_eq!(service.count("PUT"), 0);

    app.start().await;
    let outcome = app.done().await;
    assert_eq!(outcome.placed.counts["conversation"]["placed"], 2);
    assert!(outcome.stayed.is_empty() && !outcome.is_without_names);
    assert_eq!(app.files(), ["done.json", "lock"]);
    assert!(app.copies.kept_text(&app.project).is_none());
    assert_eq!(
        app.copies.address(&app.project),
        Some(service.address.clone())
    );

    let inner = service.inner();
    assert!(inner.is_finished);
    let plan = inner.plan.as_ref().unwrap();
    assert_eq!(plan["project"], "Beans and peas");
    assert_eq!(plan["memory"], "beside");
    let paths: Vec<&str> = inner.files[0].iter().map(|one| one.path.as_str()).collect();
    assert!(paths.contains(&format!("{FOLDER}/{FIRST}.jsonl").as_str()));
    assert!(paths.contains(&"skills/peel/SKILL.md"));
    // The code goes once, and only the pass after that.
    assert_eq!(inner.credentials[0], format!("Bearer {CODE}"));
    assert!(inner.credentials[1..]
        .iter()
        .all(|one| *one == format!("Bearer {PASS}")));
    let shown = serde_json::to_string(&*app.seen.lock().unwrap()).unwrap();
    assert!(!shown.contains("made-up"), "{shown}");
}

#[tokio::test]
async fn a_code_is_not_used_up_for_nothing() {
    let service = Service::start().await;
    let app = App::new();
    let choice = Choice {
        knows: false,
        ..app.choice().await
    };
    let line = service.line();
    let refused = app
        .copies
        .sign_in(&app.project, app.source(), &line, &choice, None)
        .await;
    assert!(refused.unwrap_err().contains("Confirm that first"));
    let closed = App::with(Keep::Broken);
    let refused = closed.sign_in(&line).await.unwrap_err();
    assert!(refused.contains("keychain"), "{refused}");
    assert_eq!(service.count(""), 0);
}

#[tokio::test]
async fn who_refuses_a_code_is_told_apart() {
    let service = Service::start().await;
    let app = App::new();
    let html = "<html>404</html>";
    for (status, body, words) in [
        (404, json!(html), "too old for copies"),
        (403, json!(html), "/api/move"),
        (
            401,
            json!({"error": "not signed in", "code": "copy_pass_ended"}),
            "Get a new one",
        ),
        (401, json!({"error": "not signed in"}), "/api/move"),
        (401, json!(html), "/api/move"),
        (429, json!({}), "Wait ten minutes"),
        (502, json!(html), "Try again in a minute"),
        (200, json!(html), "does not understand"),
        // Not somewhere else, and not with the code.
        (302, json!(html), "leads to another one"),
    ] {
        service.instead("POST /", 1, status, body);
        let error = app.sign_in(&service.line()).await.unwrap_err();
        assert!(error.contains(words), "{status}: {error}");
        assert_eq!(app.view(), View::None);
        assert!(app.copies.kept_text(&app.project).is_none());
    }
    // Nobody is there any more.
    let gone = format!("http://127.0.0.1:1/move#{CODE}");
    let error = app.sign_in(&gone).await.unwrap_err();
    assert!(error.contains("was not used"), "{error}");
}

#[tokio::test]
async fn no_redirect_is_followed() {
    let (service, other) = (Service::start().await, Service::start().await);
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    service.inner().instead.push(Instead {
        at: "GET /",
        times: 2,
        status: 307,
        body: String::new(),
        headers: vec![("location", format!("{}api/move", other.address))],
        is_done: false,
    });
    app.start().await;
    app.done().await;
    assert_eq!(other.count(""), 0);
    assert_eq!(app.waited_for(), ["elsewhere"]);
}

#[tokio::test]
#[ignore = "needs openssl"]
async fn a_certificate_that_nobody_vouches_for_gets_no_code() {
    let folder = tempfile::tempdir().unwrap();
    let openssl = |arguments: &str| {
        let mut command = tokio::process::Command::new("openssl");
        command.args(arguments.split(' ')).current_dir(&folder);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(Stdio::null()).kill_on_drop(true);
        command
    };
    let make =
        "req -x509 -newkey rsa:2048 -nodes -keyout key -out cert -days 2 -subj /CN=localhost \
                -addext subjectAltName=DNS:localhost";
    let make = make.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(openssl(&make).status().await.unwrap().success());
    let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let serve = format!("s_server -accept 127.0.0.1:{port} -key key -cert cert");
    let mut server = openssl(&serve).spawn().unwrap();
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let app = App::new();
    let line = format!("https://localhost:{port}/move#{CODE}");
    let error = app.sign_in(&line).await.unwrap_err();
    assert!(error.contains("does not trust the certificate"), "{error}");
    server.start_kill().unwrap();
    let said = server.wait_with_output().await.unwrap();
    assert!(!String::from_utf8_lossy(&said.stdout).contains("made-up"));
}

#[tokio::test]
async fn an_answer_without_an_end_is_not_read() {
    let service = Service::start().await;
    let app = App::new();
    let huge = json!({
        "pass": PASS, "id": MOVE, "system": {"name": "garden"}, "more": "x".repeat(3 << 20)
    });
    service.instead("POST /", 1, 201, huge);
    let error = app.sign_in(&service.line()).await.unwrap_err();
    assert!(error.contains("does not understand"), "{error}");
}

#[tokio::test]
async fn what_passes_is_waited_for() {
    let service = Service::start().await;
    let app = App::new();
    let code = |code: &str| json!({"code": code, "error": "A text of the service."});
    service.instead("PUT /plan", 2, 503, code("not_connected"));
    service.instead("POST /bundles/1", 1, 503, code("shut"));
    service.instead("PUT /bundles/2", 2, 502, json!("<html>restarting</html>"));
    service.instead("POST /bundles/3/unpack", 1, 429, json!({}));
    service.instead("POST /place", 1, 504, code("no_answer"));
    app.begun(&service).await;
    app.done().await;
    assert_eq!(
        app.waited_for(),
        ["not_connected", "shut", "refused", "no_answer"]
    );
    let shown = serde_json::to_string(&*app.seen.lock().unwrap()).unwrap();
    assert!(!shown.contains("A text of the service"));
    assert_eq!(service.inner().files.len(), 3);
}

#[tokio::test]
async fn an_answer_that_is_lost_does_no_harm() {
    let service = Service::start().await;
    let app = App::new();
    for at in [
        "PUT /plan",
        "PUT /bundles/1",
        "POST /bundles/1/unpack",
        "PUT /bundles/2",
        "POST /place",
    ] {
        service.inner().instead.push(Instead {
            at,
            times: 1,
            status: 502,
            body: String::new(),
            headers: Vec::new(),
            is_done: true,
        });
    }
    app.begun(&service).await;
    app.done().await;
    let inner = service.inner();
    assert!(inner.is_finished);
    assert_eq!(inner.files.len(), 3);
}

#[tokio::test]
async fn a_service_that_names_a_time_is_left_alone_for_so_long() {
    let service = Service::start().await;
    let app = App::new();
    service.inner().instead.push(Instead {
        at: "PUT /plan",
        times: 1,
        status: 503,
        body: json!({"code": "starting"}).to_string(),
        headers: vec![("retry-after", "2".to_string())],
        is_done: false,
    });
    app.begun(&service).await;
    service.until("PUT /plan").await;
    let refused = std::time::Instant::now();
    while service.count("PUT /plan") < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Not from the start: what comes before takes its time as well.
    assert!(refused.elapsed() >= Duration::from_millis(1700));
    app.done().await;
}

/// Sends so many MiB, and says what pieces came: their sizes in KiB, and the milliseconds
/// from one to the next.
async fn pieces(service: &Service, timing: Timing, size: usize) -> (Vec<usize>, Vec<u128>) {
    let mut app = App::new();
    let store = app.world.store.clone();
    app.copies = Copies::for_tests(store, memory(), timing, Arc::new(|_, _| {}));
    // It does not get smaller by packing.
    let noise: String = (0..size << 15)
        .map(|_| uuid::Uuid::new_v4().simple().to_string())
        .collect();
    let path = format!("{FOLDER}/{FIRST}/tool-results/toolu_02.txt");
    app.world.write(&path, noise);
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    app.done().await;
    let inner = service.inner();
    let sizes = inner.pieces.iter().map(|(size, _)| size >> 10).collect();
    let between = inner.pieces.windows(2);
    let between = between.map(|two| two[1].1.duration_since(two[0].1).as_millis());
    (sizes, between.collect())
}

/// Without a clock: in a slow build the pieces are that far apart by themselves.
#[test]
fn no_pace_is_without_a_pause_or_hardly_goes_on() {
    let paces = [
        None,
        Some(0),
        Some(19),
        Some(26),
        Some(1_001),
        Some(1 << 40),
    ];
    let kept = paces.map(super::super::client::pace_of);
    assert_eq!(kept, [105, 20, 20, 26, 1_000, 1_000]);
}

#[tokio::test]
async fn it_goes_as_fast_as_the_service_says() {
    // An older one says nothing, and allows 600 requests a minute.
    let service = Service::start().await;
    let (sizes, between) = pieces(&service, FAST, 4).await;
    assert!(sizes.len() >= 5 && sizes[0] == 512, "{sizes:?}");
    // The way there takes a little more or less each time.
    let all: u128 = between.iter().sum();
    assert!(all + 50 >= 105 * between.len() as u128, "{between:?}");

    let service = Service::start().await;
    service.inner().says = Some((26, 0));
    let (_, between) = pieces(&service, FAST, 4).await;
    assert!(between.iter().any(|one| *one < 90), "{between:?}");

    // Neither without a pause nor hardly at all, whatever it says.
    for (says, least, most) in [(0, 10, 500), (1 << 40, 900, 20_000)] {
        let service = Service::start().await;
        service.inner().says = Some((says, 0));
        let (_, between) = pieces(&service, FAST, 4).await;
        // The first piece went before it had said anything. After one that comes late
        // the next is early, so it is the one in the middle that counts.
        let mut rest = between[1..].to_vec();
        rest.sort_unstable();
        assert!(rest.len() >= 3, "{between:?}");
        let one = rest[rest.len() / 2];
        assert!((least..most).contains(&one), "{says}: {between:?}");
    }
}

#[tokio::test]
async fn pieces_are_small_while_somebody_types_and_feels_them() {
    let felt = Timing {
        felt: Duration::from_millis(50),
        ..FAST
    };
    let service = Service::start().await;
    {
        let mut inner = service.inner();
        (inner.says, inner.takes) = (Some((20, 10)), Duration::from_millis(100));
    }
    let (sizes, _) = pieces(&service, felt, 4).await;
    assert_eq!(sizes[0], 512, "{sizes:?}");
    // The answer to the tenth says that nobody types any more.
    assert!(sizes[1..10].iter().all(|size| *size == 32), "{sizes:?}");
    assert_eq!(sizes[10], 512, "{sizes:?}");

    // Over a line on which nobody feels them they stay as they are.
    let service = Service::start().await;
    service.inner().says = Some((20, usize::MAX));
    let (sizes, _) = pieces(&service, FAST, 4).await;
    assert!(sizes[..4].iter().all(|size| *size == 512), "{sizes:?}");
}

#[tokio::test]
async fn a_proxy_that_takes_less_gets_smaller_pieces() {
    let service = Service::start().await;
    let app = App::new();
    // It does not get smaller by packing.
    let noise: String = (0..12_000)
        .map(|_| uuid::Uuid::new_v4().simple().to_string())
        .collect();
    app.world.write(
        &format!("{FOLDER}/{FIRST}/tool-results/toolu_02.txt"),
        noise,
    );
    service.inner().most_piece = Some(200_000);
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    app.done().await;
    assert!(service.inner().bytes > 200_000);
}

#[tokio::test]
async fn it_goes_on_after_the_app_was_closed() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/2").await;
    app.copies.kill_for_tests(&app.project).await;
    let app = app.again();
    assert_eq!(
        app.stopped().await,
        ("app-ended".to_string(), [true, true, false])
    );
    // Nothing goes on by itself.
    let before = service.count("");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(service.count(""), before);

    service.inner().instead.clear();
    // The bundle that lies there needs no container, but the third does.
    app.is_running.store(false, Ordering::SeqCst);
    app.resume().await;
    assert_eq!(app.stopped().await.0, "not-running");
    assert_eq!(service.inner().files.len(), 2);
    app.is_running.store(true, Ordering::SeqCst);
    app.resume().await;
    app.done().await;
    assert_eq!(service.count("PUT /plan"), 1);
}

#[tokio::test]
async fn somebody_who_has_not_pressed_start_is_asked_again_after_a_restart() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let app = app.again();
    assert!(matches!(app.view(), View::SignedIn { free: None, .. }));
    let asked = app.copies.ask_room(&app.project).await.unwrap();
    assert!(matches!(asked, View::SignedIn { free: Some(_), .. }));
    app.start().await;
    app.done().await;
}

#[tokio::test]
async fn without_its_pass_a_copy_can_only_be_put_away() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let App {
        world,
        seen,
        project,
        ..
    } = app;
    let copies = open(&world, memory(), &seen);
    let app = App {
        world,
        copies,
        seen,
        project,
        container: None,
        is_running: Arc::new(AtomicBool::new(true)),
    };
    assert_eq!(
        app.stopped().await,
        ("no-pass".to_string(), [false, false, true])
    );
    assert_eq!(app.copies.forget(&app.project).await.unwrap(), View::None);
    assert!(app.folder_is_empty());
}

#[tokio::test]
async fn what_came_of_it_is_there_until_somebody_has_closed_it() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    app.done().await;
    let shown = app.view();
    assert_eq!(app.files(), ["done.json", "lock"]);
    let saved = std::fs::read_to_string(app.world.store.join(&app.project).join("done.json"));
    assert!(!saved.unwrap().contains(PASS));
    // Nobody has seen it for weeks.
    let later = std::time::SystemTime::now() + Duration::from_secs(30 * 24 * 3600);
    store::sweep(&app.world.store, later);

    let app = app.again();
    assert_eq!(app.view(), shown);
    assert_eq!(
        app.copies.address(&app.project).unwrap(),
        service.line().split("move#").next().unwrap()
    );
    assert_eq!(app.copies.forget(&app.project).await.unwrap(), View::None);
    assert!(app.folder_is_empty());
    let app = app.again();
    assert_eq!(app.view(), View::None);
    app.choice().await;
}

#[tokio::test]
async fn a_crash_right_at_the_end_does_not_lose_what_came_of_it() {
    let service = Service::start().await;
    let app = App::new();
    app.begun(&service).await;
    let folder = app.world.store.join(&app.project);
    let plan = std::fs::read(folder.join("plan.json")).unwrap();
    let pass = app.copies.kept_text(&app.project).unwrap();
    app.done().await;
    // It had written it down, and put nothing away.
    std::fs::write(folder.join("plan.json"), plan).unwrap();
    let keep = memory();
    let Keep::Memory(all) = &keep else {
        unreachable!()
    };
    all.lock().unwrap().insert(app.project.clone(), pass);
    let copies = open(&app.world, keep, &app.seen);
    let app = App { copies, ..app };
    assert!(matches!(app.view(), View::Done { .. }));
    assert_eq!(app.files(), ["done.json", "lock"]);
    assert!(app.copies.kept_text(&app.project).is_none());
}

// ── two windows of the app ───────────────────────────────────────────────────

pub(super) fn code_of(view: &View) -> &str {
    match view {
        View::Stopped { problem, .. } => &problem.code,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn two_windows_do_not_go_on_with_the_same_copy() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/2").await;
    app.copies.kill_for_tests(&app.project).await;

    // Both show it as stopped, and somebody presses Continue in both.
    let app = app.again();
    let other = app.window();
    assert_eq!(code_of(&app.view()), "app-ended");
    assert_eq!(code_of(&other.view(&app.project)), "app-ended");
    app.resume().await;
    let refused = other
        .resume(&app.project, app.source(), None)
        .await
        .unwrap();
    assert_eq!(code_of(&refused), "elsewhere");
    assert_eq!(code_of(&other.view(&app.project)), "elsewhere");
    // Nor can it be cancelled from there, or put away.
    assert!(other.forget(&app.project).await.is_err());
    assert_eq!(
        code_of(&other.cancel(&app.project).await.unwrap()),
        "elsewhere"
    );
    assert!(!service.inner().is_cancelled);

    // Once it has stopped there, it can go on here.
    app.copies.kill_for_tests(&app.project).await;
    assert_eq!(code_of(&other.view(&app.project)), "app-ended");
    service.inner().instead.clear();
    let going = other
        .resume(&app.project, app.source(), None)
        .await
        .unwrap();
    assert!(matches!(going, View::Going { .. }));
    while !matches!(other.view(&app.project), View::Done { .. }) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_window_that_is_behind_does_nothing_to_the_next_copy() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let other = app.window();
    assert!(matches!(other.view(&app.project), View::SignedIn { .. }));
    app.start().await;
    app.done().await;
    // It still shows "Start", and somebody presses it.
    let there = other
        .start(&app.project, app.source(), Notes::Beside)
        .await
        .unwrap();
    assert!(matches!(there, View::Done { .. }));

    // The first window goes on to another copy, the second closes the old one.
    app.copies.forget(&app.project).await.unwrap();
    let next = Service::start().await;
    app.sign_in(&next.line()).await.unwrap();
    let there = other.forget(&app.project).await.unwrap();
    assert!(matches!(there, View::SignedIn { .. }));
    app.start().await;
    app.done().await;
}

/// Not a test: another program that holds the lock, for the next one.
#[test]
#[ignore = "the other program of the next test"]
fn another_program_holds_the_lock() {
    let Some(root) = std::env::var_os("TRIPLEC_TEST_LOCK") else {
        return;
    };
    let _hold = store::Folder::of(Path::new(&root), PROJECT)
        .unwrap()
        .hold()
        .unwrap()
        .unwrap();
    println!("held");
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
fn the_lock_goes_with_the_program_that_holds_it() {
    let root = tempfile::tempdir().unwrap();
    let folder = store::Folder::of(root.path(), PROJECT).unwrap();
    let mut other = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["another_program_holds_the_lock", "--ignored", "--nocapture"])
        .env("TRIPLEC_TEST_LOCK", root.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = std::io::BufReader::new(other.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("held") {
        assert!(std::io::BufRead::read_line(&mut said, &mut line).unwrap() > 0);
    }
    assert!(folder.is_held());
    assert!(folder.hold().unwrap().is_none());
    // Putting files away leaves the lock what it is.
    folder.clear().unwrap();
    assert!(folder.hold().unwrap().is_none());
    // Killed, not asked to end.
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(!folder.is_held());
    let hold = folder.hold().unwrap().unwrap();
    assert!(folder.is_held());
    drop(hold);
    assert!(!folder.is_held());
}

// ── what somebody has to do something about ──────────────────────────────────

#[tokio::test]
async fn a_full_system_stops_it_and_it_can_be_continued() {
    let service = Service::start().await;
    let app = App::new();
    service.instead(
        "PUT /plan",
        1,
        507,
        json!({"code": "no_room", "needed": 3u64 << 30, "free": 1_000_000}),
    );
    app.begun(&service).await;
    let View::Stopped {
        problem,
        can_continue: true,
        can_cancel: true,
        ..
    } = app.ended().await
    else {
        panic!("{:?}", app.view());
    };
    assert!(problem
        .text
        .contains("3.0 GB are needed, and 976.6 KB are free"));
    app.resume().await;
    app.done().await;
}

/// The system only says what the next piece needs. Whoever made just that much
/// would be stopped again a moment later.
#[tokio::test]
async fn a_full_system_names_the_room_for_all_that_is_still_to_come() {
    let service = Service::start().await;
    let app = App::new();
    let full = json!({"code": "no_room", "needed": 512 << 10, "free": 0});
    service.instead("PUT /bundles/2", 1, 507, full);
    let fulls = [
        (
            json!({"work": "unpack", "error": "no-room", "needed": 1000, "free": 7}),
            "256.0 MB are needed, and 7 B are free",
        ),
        (
            json!({"work": "unpack", "error": "no-room"}),
            "256.0 MB are needed. Make",
        ),
    ];
    app.begun(&service).await;
    let text = |view| match view {
        View::Stopped { problem, .. } => problem.text,
        other => panic!("{other:?}"),
    };
    let first = text(app.ended().await);
    assert!(
        first.contains("256.0 MB are needed, and 0 B are free"),
        "{first}"
    );
    for (full, words) in fulls {
        service.instead("GET /", 1, 200, json!({"files": 9, "unpacked": 1}));
        let failed = json!({"files": 9, "unpacked": 1, "failure": full});
        service.instead("GET /", 1, 200, failed);
        app.resume().await;
        let text = text(app.ended().await);
        assert!(text.contains(words), "{text}");
    }
    app.resume().await;
    app.done().await;
}

#[tokio::test]
async fn a_pass_that_has_ended_takes_everything_here_with_it() {
    let service = Service::start().await;
    let app = App::new();
    let ended = json!({"error": "not signed in", "code": "copy_pass_ended"});
    service.instead("POST /bundles/2", 1, 401, ended);
    app.begun(&service).await;
    assert_eq!(
        app.stopped().await,
        ("ended".to_string(), [false, false, true])
    );
    assert!(app.folder_is_empty());
    assert!(app.copies.kept_text(&app.project).is_none());
    // The next one can begin.
    assert_eq!(app.copies.forget(&app.project).await.unwrap(), View::None);
    let service = Service::start().await;
    app.sign_in(&service.line()).await.unwrap();
}

#[tokio::test]
async fn a_bundle_that_arrives_damaged_is_sent_again_but_not_for_ever() {
    let service = Service::start().await;
    let app = App::new();
    let damaged = json!({"work": "unpack", "error": "damaged"});
    let refused = json!({"work": "unpack", "error": "refused", "why": "bad \u{202e}<b>path</b>\n"});
    // Unpacking fails, and what was sent is gone.
    let failing = |failure: &Value| {
        json!({
            "id": MOVE, "system": {"id": MOVE, "name": "garden"}, "files": 9, "bytes": 9, "unpacked": 0,
            "failure": failure
        })
    };
    app.sign_in(&service.line()).await.unwrap();
    // One from before is tried again without a word.
    service.instead("GET /", 3, 200, failing(&damaged));
    service.inner().plan = Some(json!({"files": 9, "bytes": 9}));
    // The answers leave out that the small service has unpacked it.
    service.instead("POST /bundles/1/unpack", 2, 202, failing(&damaged));
    app.start().await;
    app.done().await;

    for (failure, tries) in [(&refused, 1), (&damaged, 6)] {
        let service = Service::start().await;
        let app = App::new();
        app.sign_in(&service.line()).await.unwrap();
        service.inner().plan = Some(json!({"files": 9, "bytes": 9}));
        service.instead("GET /", u32::MAX, 200, failing(failure));
        let at = "POST /bundles/1/unpack";
        service.instead(at, u32::MAX, 202, failing(failure));
        app.start().await;
        let View::Stopped { problem, .. } = app.ended().await else {
            panic!("{:?}", app.view());
        };
        assert_eq!(problem.code, failure["error"]);
        let said = failure.get("why").map(|_| "bad <b>path</b>");
        assert_eq!(problem.said.as_deref(), said);
        assert_eq!(service.count(at), tries);
    }
}

#[tokio::test]
async fn a_system_that_has_forgotten_all_gets_all_again() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/3", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/3").await;
    {
        let mut inner = service.inner();
        inner.instead.clear();
        inner.plan = None;
        inner.files.clear();
    }
    app.done().await;
    let inner = service.inner();
    assert_eq!(inner.files.len(), 3);
    assert_eq!(
        inner
            .requests
            .iter()
            .filter(|one| *one == "PUT /plan")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_system_that_has_less_than_before_is_not_filled_with_a_hole() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/3", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/3").await;
    service.inner().files.truncate(1);
    service.inner().instead.clear();
    assert_eq!(
        app.stopped().await,
        ("lost-track".to_string(), [false, true, false])
    );
}

#[tokio::test]
async fn a_service_that_claims_to_have_more_than_was_sent_is_not_believed() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let more = json!({"files": 9, "bytes": 9, "unpacked": u32::MAX});
    service.instead("GET /", u32::MAX, 200, more);
    app.start().await;
    assert_eq!(app.stopped().await.0, "lost-track");
}

// ── ending it ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cancel_ends_it_on_both_sides() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/2").await;
    assert_eq!(app.cancel().await, View::None);
    assert!(service.inner().is_cancelled);
    assert!(app.folder_is_empty());
    assert!(app.copies.kept_text(&app.project).is_none());
    // Nobody holds the project any more.
    app.choice().await;
}

#[tokio::test]
async fn a_service_that_cannot_be_told_leaves_a_choice() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    service.instead("DELETE /", 1, 502, json!("<html></html>"));
    let View::Stopped {
        can_continue: false,
        can_cancel: true,
        can_forget: true,
        ..
    } = app.cancel().await
    else {
        panic!("{:?}", app.view());
    };
    assert!(!app.folder_is_empty());
    assert_eq!(app.cancel().await, View::None);
    assert!(service.inner().is_cancelled && app.folder_is_empty());
}

#[tokio::test]
async fn whoever_cancels_when_all_is_in_its_place_hears_that_it_is_done() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("GET /items", 2, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("GET /items").await;
    let View::Done { outcome, .. } = app.cancel().await else {
        panic!("{:?}", app.view());
    };
    assert!(!outcome.is_without_names);
    assert!(service.inner().is_finished && !service.inner().is_cancelled);
    assert!(app.copies.kept_text(&app.project).is_none());
    assert_eq!(app.files(), ["done.json", "lock"]);
}

#[tokio::test]
async fn a_project_that_is_removed_takes_its_copy_along() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", u32::MAX, 503, json!({"code": "absent"}));
    app.begun(&service).await;
    service.until("PUT /bundles/2").await;
    app.copies.remove(&app.project).await;
    assert!(service.inner().is_cancelled);
    assert!(app.folder_is_empty());
    assert!(app.copies.kept_text(&app.project).is_none());
    assert_eq!(app.view(), View::None);
}

#[tokio::test]
async fn two_copies_of_one_project_do_not_mix() {
    let (service, other) = (Service::start().await, Service::start().await);
    let app = App::new();
    let (choice, line) = (app.choice().await, other.line());
    app.sign_in(&service.line()).await.unwrap();
    let again = app
        .copies
        .sign_in(&app.project, app.source(), &line, &choice, None);
    let error = again.await.unwrap_err();
    assert!(error.contains("not finished"), "{error}");
    assert_eq!(other.count(""), 0);
}

#[tokio::test]
async fn a_dialog_that_is_closed_ends_looking_but_not_signing_in() {
    let service = Service::start().await;
    let app = App::new();
    let line = service.line();
    let choice = app.choice().await;
    // The code would be used up, and nobody would have the pass.
    let signing = app
        .copies
        .sign_in(&app.project, app.source(), &line, &choice, None);
    let closing = async {
        while app.view() == View::None {
            app.copies.stop_looking(&app.project);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let (signed, ()) = tokio::join!(signing, closing);
    assert!(matches!(signed.unwrap(), View::SignedIn { .. }));
    // Opened again before it was done, it does not look through the project for nothing.
    assert!(app
        .copies
        .look(&app.project, app.source())
        .await
        .unwrap_err()
        .contains("under way"));

    let app = App::new();
    let looking = app.copies.look(&app.project, app.source());
    let closing = async {
        tokio::task::yield_now().await;
        app.copies.stop_looking(&app.project);
    };
    let (looked, ()) = tokio::join!(looking, closing);
    assert!(looked.is_err());
    app.choice().await;
}

// ── what is shown at the end ─────────────────────────────────────────────────

#[tokio::test]
async fn names_from_the_system_are_cleaned_and_only_differences_are_listed() {
    let service = Service::start().await;
    let app = App::new();
    let long = "n".repeat(5000);
    let item = |kind: &str, name: &str, status: &str, more: Value| {
        let mut one = json!({"kind": kind, "name": name, "status": status, "files": 1, "bytes": 1});
        one.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        one
    };
    service.inner().items = vec![
        item("conversation", "fine", "placed", json!({})),
        item("skill", "same", "same", json!({})),
        item("skill", "pe\u{202e}el\n", "kept", json!({"why": "other"})),
        item("agent", &long, "failed", json!({"why": "in-the-way"})),
        item(
            "memory",
            "notes",
            "placed",
            json!({"to": "memory/from-beans", "pointer": true}),
        ),
    ];
    // Something is gone before it was read.
    app.sign_in(&service.line()).await.unwrap();
    let gone = app.world.claude.join("agents/gardener.md");
    std::fs::rename(gone, app.world.home.join("away")).unwrap();
    app.start().await;
    assert_eq!(app.stopped().await.0, "missing");
    app.go_on(Some(1)).await;
    let outcome = app.done().await;
    assert_eq!(outcome.kept.len(), 1);
    assert_eq!(outcome.kept[0].name, "peel");
    assert_eq!(outcome.failed[0].name.len(), 300);
    assert_eq!(outcome.beside[0].to.as_deref(), Some("memory/from-beans"));
    assert_eq!(outcome.stayed.len(), 1);
    assert_eq!(outcome.stayed[0].name, "agents/gardener.md");
    assert_eq!(outcome.more, 0);
}

#[tokio::test]
async fn a_list_that_cannot_be_had_does_not_hold_up_the_end() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("GET /items", u32::MAX, 502, json!("<html></html>"));
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    assert!(app.done().await.is_without_names);
    assert!(service.inner().is_finished);
}

#[tokio::test]
async fn a_service_that_contradicts_itself_is_not_asked_for_ever() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    // It has a plan, and says that it has none.
    let none = json!({"files": null, "unpacked": 0});
    service.instead("GET /", u32::MAX, 200, none);
    app.start().await;
    assert_eq!(app.stopped().await.0, "strange");
    assert!(service.count("PUT /plan") < 10);
}

#[tokio::test]
async fn progress_only_grows_and_ends_with_everything() {
    let service = Service::start().await;
    let app = App::new();
    app.begun(&service).await;
    app.done().await;
    let seen = app.seen.lock().unwrap();
    let steps: Vec<(Stage, u64, u64)> = seen
        .iter()
        .filter_map(|view| match view {
            View::Going { progress, .. } => Some((progress.stage, progress.done, progress.all)),
            _ => None,
        })
        .collect();
    assert!(
        steps.windows(2).all(|two| two[0].1 <= two[1].1),
        "{steps:?}"
    );
    let last = steps.last().unwrap();
    assert_eq!((last.0, last.1), (Stage::Finishing, last.2));
}

#[test]
fn neither_code_nor_pass_can_be_printed() {
    let line = format!("https://web.example.com/move#{CODE}");
    let read = read_line(&line).unwrap();
    assert!(!format!("{read:?}").contains("made-up"));
}
