//! Uploads through the service, with the real program on real folders. What the program itself
//! does with cuts, full disks and what appears at the last moment is tested in
//! `web/files/tests`.

use std::fs;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use triple_c_web::files::{Problem, Uploads, BLOCK, MOST_PIECE, MOST_UPLOAD, MOST_UPLOADS};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::files::Tree;
use common::machine::{until, Machine};
use common::terminals::{Fake, Setup};
use common::uploads::{sum, Upload};
use common::{add_user, Client, Reply, ALL_AREAS};

const STEP: usize = 2 * BLOCK as usize;

struct World {
    setup: Setup,
    tree: Tree,
    ann: Client,
    system: SystemId,
    _machine: Machine,
}

impl World {
    async fn new() -> World {
        let setup = Setup::empty(|_| {}).await;
        let tree = Tree::new();
        let system = add_system(&setup.pool, setup.ann, "box").await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        let to = with_credential(&credential);
        World {
            ann: setup.ann().await,
            _machine: Machine::connect(setup.address, &to, tree.agent()).await,
            system,
            tree,
            setup,
        }
    }

    fn upload(&self, name: &str, size: usize) -> Upload {
        Upload {
            system: self.system.0,
            folder: self.tree.path("workspace").to_str().unwrap().into(),
            name: name.into(),
            content: (0..size).map(|at| (at / 7 + size) as u8).collect(),
        }
    }

    fn there(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.tree.path("workspace").join(name)).ok()
    }

    /// All that is in the folder, whatever its name.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.tree.path("workspace")).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    fn asked(&self) -> usize {
        self.tree.knobs().asked.len()
    }

    fn says(&self, said: &str) {
        self.tree.knobs().says = Some((format!("{said}\n"), 1));
    }

    async fn uploaded(&self) -> Vec<Value> {
        let rows = triple_c_web::activity::list(&self.setup.pool, None, 200).await;
        let rows = rows.unwrap().into_iter();
        let rows = rows.filter(|row| row.action == "upload_file");
        rows.inspect(|row| assert_eq!(row.target_id, Some(self.system.0)))
            .map(|row| row.detail)
            .collect()
    }

    async fn set(&self, value: &str) {
        sqlx::query("DELETE FROM settings")
            .execute(&self.setup.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO settings (scope, system_id, chosen, enforced, version)
             VALUES ('system', $1, $2, '[]', 1)",
        )
        .bind(self.system.0)
        .bind(json!({ "files": value }))
        .execute(&self.setup.pool)
        .await
        .unwrap();
    }
}

/// The first piece as it is on the line.
fn request(world: &World, upload: &Upload, to: usize) -> Vec<u8> {
    let request = world.ann.request(Method::PUT, &upload.path());
    let body = upload.body(0, to, None);
    let mut head = format!("PUT {} HTTP/1.1\r\nhost: localhost\r\n", upload.path());
    for (name, value) in request.body(()).unwrap().headers() {
        head += &format!("{name}: {}\r\n", value.to_str().unwrap());
    }
    head += &format!("content-length: {}\r\n\r\n", body.len());
    [head.into_bytes(), body].concat()
}

fn good(reply: &Reply) -> Value {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

fn refused(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.text());
    assert_eq!(reply.json()["code"], code, "{}", reply.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_comes_in_pieces_and_is_recorded_once_by_its_size() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP + 5);
    let begun = good(&upload.begin(&world.ann).await);
    let nothing = json!({ "received": 0, "sum": sum(b""), "there": null, "typing": false });
    assert_eq!(begun, nothing);
    for from in [0, STEP] {
        let answer = good(&upload.piece(&world.ann, from, from + STEP).await);
        let so_far = sum(&upload.content[..from + STEP]);
        let expected = json!({
            "received": from + STEP, "sum": so_far, "done": false, "there": null, "typing": false
        });
        assert_eq!(answer, expected);
        assert_eq!(world.there("new.txt"), None);
        assert_eq!(good(&upload.begin(&world.ann).await)["sum"], so_far);
    }
    assert!(world.uploaded().await.is_empty());
    let answer = good(&upload.piece(&world.ann, 2 * STEP, 3 * STEP).await);
    assert_eq!(
        (&answer["done"], &answer["received"]),
        (&true.into(), &(2 * STEP + 5).into())
    );
    assert_eq!(world.there("new.txt").unwrap(), upload.content);
    // The answer was lost, and the page sends it again.
    let answer = good(&upload.piece(&world.ann, 2 * STEP, 3 * STEP).await);
    assert_eq!(answer["done"], true);
    let expected = json!({ "files": 1, "bytes": 2 * STEP + 5, "replaced": 0 });
    assert_eq!(world.uploaded().await, [expected]);

    // The largest piece, and a file with nothing in it, are one request each.
    for (name, size) in [("large", MOST_PIECE), ("empty", 0)] {
        let upload = world.upload(name, size);
        assert_eq!(good(&upload.piece(&world.ann, 0, size).await)["done"], true);
        assert_eq!(world.there(name).unwrap(), upload.content);
    }
    assert_eq!(world.names(), ["empty", "large", "new.txt"]);
    // They came within a minute, so it is still one entry.
    let bytes = 2 * STEP + 5 + MOST_PIECE;
    let expected = json!({ "files": 3, "bytes": bytes, "replaced": 0 });
    assert_eq!(world.uploaded().await, [expected]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_there_is_replaced_only_as_somebody_has_seen_it() {
    let world = World::new().await;
    let file = world.tree.path("workspace/new.txt");
    fs::write(&file, "old").unwrap();
    let upload = world.upload("new.txt", STEP);
    let there = good(&upload.begin(&world.ann).await)["there"].clone();
    assert_eq!(
        (&there["kind"], &there["size"]),
        (&"file".into(), &3.into())
    );
    assert!(
        there["changed"].as_str().unwrap().starts_with("20"),
        "{there}"
    );
    let seen = there["version"].as_str().unwrap();
    refused(&upload.piece(&world.ann, 0, STEP).await, 409, "exists");
    fs::write(&file, "newer").unwrap();
    // All of it is in the system, so no byte is needed again.
    let body = upload.body(STEP, STEP, Some(seen));
    refused(&upload.give(&world.ann, body).await, 409, "changed");
    assert_eq!(world.there("new.txt").unwrap(), b"newer");
    let begun = good(&upload.begin(&world.ann).await);
    assert_eq!(begun["received"], STEP);
    let seen = begun["there"]["version"].as_str().unwrap();
    let body = upload.body(STEP, STEP, Some(seen));
    assert_eq!(good(&upload.give(&world.ann, body).await)["done"], true);
    assert_eq!(world.there("new.txt").unwrap(), upload.content);
    let expected = json!({ "files": 1, "bytes": STEP, "replaced": 1 });
    assert_eq!(world.uploaded().await, [expected]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_was_given_up_leaves_nothing() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP);
    good(&upload.piece(&world.ann, 0, STEP).await);
    assert_eq!(world.names(), [".triple-c-uploads"]);
    let reply = upload.give_up(&world.ann).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert!(world.names().is_empty());
    assert_eq!(good(&upload.begin(&world.ann).await)["received"], 0);
    assert!(world.uploaded().await.is_empty());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_on_only_with_what_a_page_takes_for_the_same_file() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP);
    good(&upload.piece(&world.ann, 0, STEP).await);
    for (what, value, received) in [
        ("name", json!("other name here"), STEP),
        ("source", json!("another.txt"), 0),
        ("changed", json!(1), 0),
        ("size", json!(2 * STEP + 1), 0),
    ] {
        let mut about = upload.about();
        about[what] = value;
        let path = upload.path();
        let begun = good(&world.ann.send(Method::POST, &path, Some(about)).await);
        assert_eq!(begun["received"], received, "{what}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_piece_that_has_come_is_kept_though_the_browser_has_gone() {
    let world = World::new().await;
    let upload = world.upload("new.txt", STEP);
    let release = world.tree.path("outside/release");
    let new = world.tree.path("workspace/new.txt");
    let (path, to) = (release.to_str().unwrap(), new.to_str().unwrap());
    let last = sum(&upload.content);
    world.tree.knobs().instead = Some(format!(
        "import json, os, time\n\
         while not os.path.exists('{path}'): time.sleep(0.01)\n\
         open('{to}', 'w').close()\n\
         print(json.dumps(dict(ok=True, received={STEP}, chain='{last}', done=True)))"
    ));
    let request = request(&world, &upload, STEP);
    let mut browser = TcpStream::connect(world.setup.address).await.unwrap();
    browser.write_all(&request).await.unwrap();
    until(|| world.tree.knobs().sending == 1).await;
    drop(browser);
    tokio::time::sleep(Duration::from_secs(1)).await;
    fs::write(&release, "").unwrap();
    let ended = Instant::now() + Duration::from_secs(20);
    while world.uploaded().await.is_empty() {
        assert!(Instant::now() < ended, "it was not recorded");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(new.exists());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setting_holds_for_each_piece() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP);
    for (value, may) in [("upload", true), ("off", false), ("download", false)] {
        world.set(value).await;
        let before = world.asked();
        for reply in [
            upload.begin(&world.ann).await,
            upload.piece(&world.ann, 0, STEP).await,
            upload.give_up(&world.ann).await,
        ] {
            assert_eq!(reply.status.is_success(), may, "{value}: {}", reply.text());
            if !may {
                assert_eq!(reply.status, StatusCode::FORBIDDEN, "{value}");
            }
        }
        assert_eq!(world.asked() - before, if may { 3 } else { 0 }, "{value}");
    }
    // In the middle of one.
    world.set("allowed").await;
    good(&upload.piece(&world.ann, 0, STEP).await);
    world.set("download").await;
    let reply = upload.piece(&world.ann, STEP, 2 * STEP).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(world.there("new.txt"), None);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_uploads_to_a_system() {
    let world = World::new().await;
    let pool = &world.setup.pool;
    let bob = add_user(pool, "bob", false, &[]).await;
    let root = add_user(pool, "root", true, &["admins"]).await;
    let (_, token) = Client::program(&world.setup.router, pool, root, &ALL_AREAS).await;
    let upload = world.upload("new.txt", STEP);
    let (bob, root) = (
        world.setup.client(bob).await,
        world.setup.client(root).await,
    );
    let nobody = Client::anonymous(&world.setup.router);
    for (client, expected) in [(&bob, 404), (&root, 404), (&nobody, 401), (&token, 403)] {
        for reply in [
            upload.begin(client).await,
            upload.piece(client, 0, STEP).await,
            upload.give_up(client).await,
        ] {
            let is_token = expected == 403 && reply.status == StatusCode::UNAUTHORIZED;
            assert!(reply.status == expected || is_token, "{}", reply.text());
        }
    }
    assert_eq!(world.asked(), 0);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_makes_no_sense_never_reaches_the_system() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP);
    let good_body = upload.body(0, STEP, None);
    let end = good_body.iter().position(|byte| *byte == b'\n').unwrap();
    let head: Value = serde_json::from_slice(&good_body[..end]).unwrap();
    let with = |change: &dyn Fn(&mut Value), length: usize| {
        let mut head = head.clone();
        change(&mut head);
        [format!("{head}\n").into_bytes(), vec![1; length]].concat()
    };
    let block = BLOCK as usize;
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("nothing", vec![]),
        ("no line", vec![b'{'; 1000]),
        ("no JSON", b"{\n".to_vec()),
        (
            "something more",
            with(&|head| head["more"] = 1.into(), STEP),
        ),
        (
            "no place in the file",
            with(&|head| head["from"] = 1.into(), block),
        ),
        ("part of a block", with(&|_| {}, block + 1)),
        ("nothing in the middle", with(&|_| {}, 0)),
        ("behind the end", with(&|_| {}, 3 * STEP)),
        (
            "far behind",
            with(&|head| head["from"] = u64::MAX.into(), block),
        ),
        (
            "a short sum",
            with(&|head| head["before"] = "ab".into(), STEP),
        ),
        (
            "a large sum",
            with(&|head| head["after"] = "A".repeat(64).into(), STEP),
        ),
        (
            "no version",
            with(&|head| head["replaces"] = "a b".into(), STEP),
        ),
        (
            "an empty version",
            with(&|head| head["replaces"] = "".into(), STEP),
        ),
        (
            "a path as name",
            with(&|head| head["upload"]["name"] = "a/b".into(), STEP),
        ),
        (
            "a relative folder",
            with(&|head| head["upload"]["folder"] = "a".into(), STEP),
        ),
    ];
    for (what, body) in cases {
        let reply = upload.give(&world.ann, body).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{what}: {}",
            reply.text()
        );
    }
    // More than a piece may have, though it fits into the body.
    let large = world.upload("large", 2 * MOST_PIECE);
    let reply = large.piece(&world.ann, 0, MOST_PIECE + 1).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    let mut about = upload.about();
    about["size"] = (MOST_UPLOAD + 1).into();
    let reply = world
        .ann
        .send(Method::POST, &upload.path(), Some(about.clone()))
        .await;
    refused(&reply, 413, "too_large");
    assert!(
        reply.text().contains("4 GB can be uploaded"),
        "{}",
        reply.text()
    );
    assert_eq!(world.asked(), 0);
    about["size"] = MOST_UPLOAD.into();
    world.says(&format!(
        r#"{{"ok":true,"received":0,"chain":"{}","there":null}}"#,
        sum(b"")
    ));
    good(
        &world
            .ann
            .send(Method::POST, &upload.path(), Some(about))
            .await,
    );
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_learns_why_an_upload_does_not_go_on() {
    let world = World::new().await;
    let upload = world.upload("new.txt", 2 * STEP);
    for (word, status, code) in [
        ("no-room", 507, "no_room"),
        ("busy", 409, "busy"),
        ("damaged", 400, "damaged"),
        ("exists", 409, "exists"),
        ("cannot-here", 409, "cannot_here"),
        ("not-allowed", 403, "may_not_write"),
    ] {
        world.says(&format!(r#"{{"ok":false,"error":"{word}"}}"#));
        let reply = upload.piece(&world.ann, 0, STEP).await;
        refused(&reply, status, code);
    }
    world.says(r#"{"ok":false,"error":"no-room","needed":2000000000,"free":1200000000}"#);
    for reply in [
        upload.begin(&world.ann).await,
        upload.piece(&world.ann, 0, STEP).await,
    ] {
        refused(&reply, 507, "no_room");
        let said = reply.json();
        let numbers = (said["needed"].as_u64(), said["free"].as_u64());
        assert_eq!(numbers, (Some(2_000_000_000), Some(1_200_000_000)));
    }
    // What the program never says is not passed on.
    let nothing = sum(b"");
    for said in [
        String::new(),
        "{}".into(),
        r#"{"ok":true}"#.into(),
        format!(
            r#"{{"ok":true,"received":{},"chain":"{nothing}"}}"#,
            2 * STEP + 1
        ),
        r#"{"ok":true,"received":1,"chain":"<b>"}"#.into(),
        format!(
            r#"{{"ok":true,"received":1,"chain":"{nothing}","there":{{"kind":"file","at":1,"size":1,"version":"<b>"}}}}"#
        ),
    ] {
        world.says(&said);
        let begun = upload.begin(&world.ann).await;
        assert_eq!(begun.status, StatusCode::SERVICE_UNAVAILABLE, "{said}");
        // It may have been done.
        let piece = upload.piece(&world.ann, 0, STEP).await;
        assert_eq!(piece.status, StatusCode::BAD_GATEWAY, "{said}");
    }
    // Nor that it is done, unless this was the last piece and all of it is there.
    let whole = sum(&upload.content);
    let done = |received: usize, chain: &str| {
        format!(r#"{{"ok":true,"received":{received},"chain":"{chain}","done":true}}"#)
    };
    for (to, said) in [
        (STEP, done(2 * STEP, &whole)),
        (STEP, done(2 * STEP, &sum(&upload.content[..STEP]))),
        (2 * STEP, done(STEP, &whole)),
        (2 * STEP, done(2 * STEP, &nothing)),
    ] {
        world.says(&said);
        let from = to - STEP;
        let piece = upload.piece(&world.ann, from, to).await;
        assert_eq!(piece.status, StatusCode::BAD_GATEWAY, "{said}");
        assert!(world.uploaded().await.is_empty(), "{said}");
    }
    world.says(&done(2 * STEP, &whole));
    let piece = upload.piece(&world.ann, STEP, 2 * STEP).await;
    assert_eq!(good(&piece)["done"], true);
    world.setup.finish().await;
}

/// Longer than a proxy waits would be too long.
#[tokio::test(flavor = "multi_thread")]
async fn a_piece_that_hangs_ends_before_a_proxy_ends_it() {
    let world = World::new().await;
    world.tree.knobs().instead = Some("import time; time.sleep(120)".into());
    let (begin, upload) = (Instant::now(), world.upload("new.txt", STEP));
    let others = async {
        until(|| world.tree.knobs().sending == 1).await;
        // Another page of the same person has to try again.
        let reply = upload.piece(&world.ann, 0, STEP).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    };
    let (reply, ()) = tokio::join!(upload.piece(&world.ann, 0, STEP), others);
    assert_eq!(
        reply.status,
        StatusCode::GATEWAY_TIMEOUT,
        "{}",
        reply.text()
    );
    assert!(
        begin.elapsed() < Duration::from_secs(58),
        "{:?}",
        begin.elapsed()
    );
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_piece_waits_only_so_long_for_one_that_nobody_waits_for_any_more() {
    let world = World::new().await;
    world.tree.knobs().instead = Some("import time; time.sleep(120)".into());
    let upload = world.upload("new.txt", STEP);
    let begin = Instant::now();
    tokio::select! {
        _ = upload.piece(&world.ann, 0, STEP) => panic!("it hangs"),
        () = until(|| world.tree.knobs().sending == 1) => {}
    }
    world.tree.knobs().instead = None;
    let since = Instant::now();
    let reply = upload.piece(&world.ann, 0, STEP).await;
    refused(&reply, 409, "other_upload");
    let waited = since.elapsed();
    assert!((5..30).contains(&waited.as_secs()), "{waited:?}");
    assert_eq!(world.tree.knobs().sent, 1);
    // It gives its place back when it ends.
    while upload.piece(&world.ann, 0, STEP).await.status != StatusCode::OK {
        assert!(begin.elapsed() < Duration::from_secs(80));
    }
    assert_eq!(world.there("new.txt").unwrap(), upload.content);
    world.setup.finish().await;
}

/// As over a telephone. The page makes the pieces smaller if they take long.
#[tokio::test(flavor = "multi_thread")]
async fn the_smallest_piece_comes_also_at_two_kilobytes_a_second() {
    let world = World::new().await;
    let upload = world.upload("new.txt", BLOCK as usize);
    let request = request(&world, &upload, BLOCK as usize);
    let mut browser = TcpStream::connect(world.setup.address).await.unwrap();
    for part in request.chunks(1000) {
        browser.write_all(part).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mut begin = [0; 12];
    browser.read_exact(&mut begin).await.unwrap();
    assert_eq!(&begin, b"HTTP/1.1 200");
    assert_eq!(world.there("new.txt").unwrap(), upload.content);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pieces_have_a_limit_of_their_own() {
    let world = World::new().await;
    let upload = world.upload("new.txt", STEP);
    // More than there may be of all other questions.
    for number in 0..2400 {
        let reply = upload.give(&world.ann, vec![]).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{number}");
    }
    let reply = upload.piece(&world.ann, 0, STEP).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    good(&upload.begin(&world.ann).await);
    world.setup.finish().await;
}

#[tokio::test(start_paused = true)]
async fn each_person_has_one_upload_and_all_together_six() {
    let uploads = Uploads::default();
    let mut places = Vec::new();
    let first = Uuid::new_v4();
    places.push(uploads.place(first).await.unwrap());
    let refused = |problem: Result<_, Problem>| problem.err().map(|problem| problem.code());
    assert_eq!(refused(uploads.place(first).await), Some("other_upload"));
    for _ in 1..MOST_UPLOADS {
        places.push(uploads.place(Uuid::new_v4()).await.unwrap());
    }
    assert_eq!(MOST_UPLOADS, 6);
    assert_eq!(
        refused(uploads.place(Uuid::new_v4()).await),
        Some("all_running")
    );
    // Whoever waits gets the place that becomes free.
    let next = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        drop(places.remove(0));
    };
    let (again, ()) = tokio::join!(uploads.place(first), next);
    assert!(again.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_says_whether_the_person_types() {
    let world = World::new().await;
    let fake = Fake::default();
    let ann = world.setup.ann;
    let (system, _typed_in) = world.setup.system(ann, "other", &fake).await;
    let terminals = format!("/api/systems/{}/terminals", system.0);
    let body = Some(json!({ "kind": "bash", "name": "work" }));
    let made = world.ann.send(Method::POST, &terminals, body).await.json();
    let path = format!(
        "{terminals}/{}/attach?cols=80&rows=24",
        made["id"].as_str().unwrap()
    );
    let mut browser = world.setup.open(&world.ann, &path).await.unwrap();
    // It goes on: on a slow computer the answers can take longer than one key counts.
    let types = async {
        loop {
            browser.types("x").await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let uploads = async {
        until(|| world.setup.state.hub.is_busy(ann, world.system)).await;
        let upload = world.upload("new.txt", STEP);
        assert_eq!(good(&upload.begin(&world.ann).await)["typing"], true);
        let piece = upload.piece(&world.ann, 0, STEP).await;
        assert_eq!(good(&piece)["typing"], true);
    };
    tokio::select! {
        () = types => unreachable!(),
        () = uploads => {}
    }
    world.setup.finish().await;
}
