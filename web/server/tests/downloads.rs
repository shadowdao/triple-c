//! Files on their way to a browser: with the real program on real files, over real connections.

use std::fs;
use std::io::Write;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use triple_c_web::files::{Pace, MOST_DOWNLOADS};
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{Leaf, Shut};
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::files::Tree;
use common::machine::{until, Machine};
use common::terminals::Setup;
use common::{add_user, Client, Reply};

/// More than all buffers on the way hold.
const LARGE: u64 = 64 << 20;

struct World {
    setup: Setup,
    tree: Tree,
    ann: Client,
    system: SystemId,
    _machine: Machine,
}

impl World {
    async fn new() -> World {
        World::with(|_| {}).await
    }

    async fn with(change: impl FnOnce(&mut AppState)) -> World {
        World::of(Setup::empty(change).await).await
    }

    async fn of(setup: Setup) -> World {
        let tree = Tree::new();
        let (system, machine) = connect(&setup, setup.ann, "box", &tree).await;
        let large = fs::File::create(tree.path("workspace/large")).unwrap();
        large.set_len(LARGE).unwrap();
        World {
            ann: setup.ann().await,
            _machine: machine,
            system,
            tree,
            setup,
        }
    }

    fn at(&self, name: &str) -> String {
        let path = self.tree.path("workspace").join(name);
        path.to_str().unwrap().replace('%', "%25")
    }

    fn write(&self, name: &str, content: &[u8]) {
        fs::write(self.tree.path("workspace").join(name), content).unwrap();
    }

    async fn prepare_as(&self, who: &Client, name: &str) -> Reply {
        let path = format!("/api/systems/{}/files/download", self.system.0);
        let body = json!({ "path": self.at(name) });
        who.send(Method::POST, &path, Some(body)).await
    }

    /// The link to a file.
    async fn link(&self, name: &str) -> String {
        let reply = self.prepare_as(&self.ann, name).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()["url"].as_str().unwrap().into()
    }

    async fn get(&self, link: &str, more: &[(&str, &str)]) -> Answer {
        self.ask(&self.ann, "GET", link, more).await
    }

    async fn ask(&self, who: &Client, how: &str, link: &str, more: &[(&str, &str)]) -> Answer {
        let request = who.request(Method::GET, link).body(()).unwrap();
        let mut head = format!("{how} {link} HTTP/1.1\r\nhost: localhost\r\n");
        for (name, value) in request.headers() {
            head += &format!("{name}: {}\r\n", value.to_str().unwrap());
        }
        for (name, value) in more {
            head += &format!("{name}: {value}\r\n");
        }
        let mut stream = TcpStream::connect(self.setup.address).await.unwrap();
        let sent = stream.write_all(format!("{head}\r\n").as_bytes()).await;
        sent.unwrap();
        let mut said = Vec::new();
        while !said.ends_with(b"\r\n\r\n") {
            said.push(stream.read_u8().await.unwrap());
        }
        let said = String::from_utf8(said).unwrap();
        let mut lines = said.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        let headers = lines.filter_map(|line| line.split_once(": "));
        Answer {
            status: status.parse().unwrap(),
            headers: headers
                .map(|(name, value)| (name.to_lowercase(), value.into()))
                .collect(),
            stream,
        }
    }

    /// Ann's download of the large file, of which something has come.
    async fn begun(&self) -> Answer {
        let link = self.link("large").await;
        let mut answer = self.get(&link, &[]).await;
        assert_eq!(answer.status, 200);
        answer.stream.read_exact(&mut [0; 1000]).await.unwrap();
        assert!(self.tree.knobs().sending > 0);
        answer
    }

    /// Nothing sends any more, soon.
    async fn has_ended(&self, within: Duration) {
        let begin = Instant::now();
        until(|| self.tree.knobs().sending == 0).await;
        assert!(begin.elapsed() < within, "{:?}", begin.elapsed());
    }

    /// The entries of downloads in the log, the oldest first, once they are of so many parts.
    async fn recorded(&self, count: usize) -> Vec<(String, Value)> {
        let begin = Instant::now();
        loop {
            let rows = triple_c_web::activity::list(&self.setup.pool, None, 200).await;
            let mut rows = rows.unwrap();
            rows.reverse();
            rows.retain(|row| row.action == "download_file");
            let parts = rows.iter().map(|row| row.detail["parts"].as_u64().unwrap());
            if parts.sum::<u64>() >= count as u64 {
                // All of this is within a minute.
                assert!(rows.len() <= 2, "{rows:?}");
                assert!(rows.iter().all(|row| row.target_id == Some(self.system.0)));
                return rows
                    .into_iter()
                    .map(|row| (row.result, row.detail))
                    .collect();
            }
            assert!(begin.elapsed() < Duration::from_secs(10), "not recorded");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn set(&self, value: &str) {
        let pool = &self.setup.pool;
        sqlx::query("DELETE FROM settings")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO settings (scope, user_id, chosen, enforced, version)
             VALUES ('user', $1, $2, '[]', 1)",
        )
        .bind(self.setup.ann)
        .bind(json!({ "files": value }))
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn connect(setup: &Setup, owner: Uuid, name: &str, tree: &Tree) -> (SystemId, Machine) {
    let system = add_system(&setup.pool, owner, name).await;
    let (credential, ..) = enrol(&setup.pool, system).await;
    let to = with_credential(&credential);
    let machine = Machine::connect(setup.address, &to, tree.agent()).await;
    (system, machine)
}

/// What came back, with a body that may not be there yet.
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    stream: TcpStream,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        let mut found = self.headers.iter().filter(|(one, _)| one == name);
        let value = found.next().map_or("", |(_, value)| value);
        assert!(found.next().is_none(), "{name} comes twice");
        value
    }

    fn length(&self) -> usize {
        self.header("content-length").parse().unwrap()
    }

    /// All of it.
    async fn body(&mut self) -> Vec<u8> {
        let mut body = vec![0; self.length()];
        let read = timeout(Duration::from_secs(20), self.stream.read_exact(&mut body));
        read.await.expect("it takes too long").unwrap();
        body
    }

    /// What comes until the connection ends.
    async fn rest(&mut self) -> usize {
        let (mut size, mut piece) = (0, vec![0; 1 << 16]);
        let read = async {
            while let Ok(more @ 1..) = self.stream.read(&mut piece).await {
                size += more;
            }
        };
        timeout(Duration::from_secs(30), read)
            .await
            .expect("it does not end");
        size
    }
}

fn refused(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status.as_u16(), status, "{}", reply.text());
    assert_eq!(reply.json()["code"], code, "{}", reply.text());
}

async fn says(answer: &mut Answer, status: u16, code: &str) {
    let body: Value = serde_json::from_slice(&answer.body().await).unwrap();
    assert_eq!(
        (answer.status, &body["code"]),
        (status, &code.into()),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_in_a_file_comes_as_bytes_to_save() {
    let world = World::new().await;
    let page = b"<html><script>alert(document.cookie)</script></html>";
    let image = b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>";
    let odd = "50% \u{e9}\u{202e}\"\u{1f600}'\\;\r\n:.html";
    for (name, content, saved) in [
        ("page.html", &page[..], "page.html"),
        ("image.svg", image, "image.svg"),
        ("a.pdf", b"%PDF-1.7", "a.pdf"),
        ("empty", b"", "empty"),
        ("con.txt", b"x", "_con.txt"),
        (odd, page, "50%25%20%C3%A9__%F0%9F%98%80%27_%3B___.html"),
    ] {
        world.write(name, content);
        let mut answer = world.get(&world.link(name).await, &[]).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.length(), content.len());
        for (header, value) in [
            ("content-type", "application/octet-stream"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
            ("accept-ranges", "bytes"),
            ("x-accel-buffering", "no"),
            (
                "content-security-policy",
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ] {
            assert_eq!(answer.header(header), value, "{name}: {header}");
        }
        let disposition = answer.header("content-disposition").to_owned();
        assert!(
            disposition.starts_with("attachment; filename=\""),
            "{disposition}"
        );
        assert!(
            disposition.ends_with(&format!("; filename*=UTF-8''{saved}")),
            "{disposition}"
        );
        assert_eq!(disposition.matches('"').count(), 2, "{disposition}");
        assert_eq!(answer.body().await, content);
    }
    let reply = world.prepare_as(&world.ann, "page.html").await.json();
    assert_eq!(
        (&reply["name"], &reply["size"]),
        (&"page.html".into(), &page.len().into())
    );
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_of_a_file_comes_alone() {
    let world = World::new().await;
    let content: Vec<u8> = (0..200_000_u32).map(|at| (at % 251) as u8).collect();
    world.write("file", &content);
    let link = world.link("file").await;
    let mut whole = world.get(&link, &[]).await;
    assert_eq!(whole.body().await, content);
    let etag = whole.header("etag").to_owned();
    for (range, only, status, from, to) in [
        ("bytes=0-0", "", 206, 0, 1),
        ("bytes=70000-150000", "", 206, 70_000, 150_001),
        ("bytes=199999-", "", 206, 199_999, 200_000),
        ("bytes=100-999999999", "", 206, 100, 200_000),
        ("bytes=-10", "", 206, 199_990, 200_000),
        ("bytes=-999999999", "", 206, 0, 200_000),
        ("bytes=5-", &*etag, 206, 5, 200_000),
        // Another file by now: all of the new one.
        ("bytes=5-", "\"other\"", 200, 0, 200_000),
        ("bytes=5-", "Tue, 29 Dec 2026 00:00:00 GMT", 200, 0, 200_000),
        ("bytes=0-1,5-6", "", 200, 0, 200_000),
        ("bytes=6-5", "", 200, 0, 200_000),
        ("bytes=+5-", "", 200, 0, 200_000),
        ("bytes=-", "", 200, 0, 200_000),
        ("lines=1-2", "", 200, 0, 200_000),
        ("bytes=200000-", "", 416, 0, 0),
        ("bytes=99999999999999999999999-", "", 416, 0, 0),
        ("bytes=-0", "", 416, 0, 0),
    ] {
        let mut headers = vec![("range", range)];
        if !only.is_empty() {
            headers.push(("if-range", only));
        }
        let mut answer = world.get(&link, &headers).await;
        assert_eq!(answer.status, status, "{range} {only}");
        assert_eq!(answer.length(), to - from, "{range} {only}");
        assert!(answer.body().await == content[from..to], "{range} {only}");
        let expected = match status {
            206 => format!("bytes {from}-{}/200000", to - 1),
            416 => "bytes */200000".into(),
            _ => String::new(),
        };
        assert_eq!(answer.header("content-range"), expected, "{range} {only}");
    }
    let sent = world.tree.knobs().sent;
    // Only what it is like, for which no program runs.
    let answer = world.ask(&world.ann, "HEAD", &link, &[]).await;
    assert_eq!((answer.status, answer.length()), (200, 200_000));
    assert_eq!(answer.header("etag"), etag);
    assert_eq!(world.tree.knobs().sent, sent);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_is_good_only_for_whom_it_was_made() {
    let world = World::new().await;
    world.write("file", b"s3cret");
    let link = world.link("file").await;
    assert!(!link.contains("file?") && !link.contains("workspace"));
    let pool = &world.setup.pool;
    let bob = add_user(pool, "bob", true, &[]).await;
    let bob = world.setup.client(bob).await;
    // An admin too gets nothing of somebody else's.
    let mut answer = world.ask(&bob, "GET", &link, &[]).await;
    assert_eq!(answer.status, 404);
    answer.body().await;
    assert_eq!(
        world.prepare_as(&bob, "file").await.status,
        StatusCode::NOT_FOUND
    );
    // Nor for another system of the same person.
    let (other, _machine) = connect(&world.setup, world.setup.ann, "other", &world.tree).await;
    let elsewhere = link.replace(&world.system.0.to_string(), &other.0.to_string());
    let (path, sealed) = link.split_once("link=").unwrap();
    let mut altered = sealed.to_owned().into_bytes();
    altered[20] = if altered[20] == b'A' { b'B' } else { b'A' };
    let altered = format!("{path}link={}", String::from_utf8(altered).unwrap());
    let half = format!("{path}link={}", &sealed[..sealed.len() / 2]);
    for wrong in [
        elsewhere,
        altered,
        half,
        format!("{path}link="),
        path.into(),
    ] {
        let mut answer = world.get(&wrong, &[]).await;
        says(&mut answer, 410, "link_over").await;
    }
    // From another site it is refused, whoever has it.
    let from = [("sec-fetch-site", "cross-site")];
    assert_eq!(world.get(&link, &from).await.status, 403);
    // It ends with the session.
    let signed_out = Client::anonymous(&world.setup.router);
    assert_eq!(world.ask(&signed_out, "GET", &link, &[]).await.status, 401);
    assert_eq!(world.tree.knobs().sent, 0);
    assert_eq!(world.get(&link, &[]).await.body().await, b"s3cret");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_value_of_the_setting_holds_for_downloads() {
    let world = World::new().await;
    world.write("file", b"content");
    let link = world.link("file").await;
    for (value, status) in [
        ("download", 200),
        ("allowed", 200),
        ("upload", 403),
        ("off", 403),
    ] {
        world.set(value).await;
        assert_eq!(
            world.prepare_as(&world.ann, "file").await.status.as_u16(),
            status
        );
        let mut answer = world.get(&link, &[]).await;
        assert_eq!(answer.status, status, "{value}");
        answer.body().await;
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_downloaded_says_why() {
    let world = World::new().await;
    let make = |name: &str| fs::File::create(world.tree.path("workspace").join(name)).unwrap();
    make("huge").set_len((16 << 30) + 1).unwrap();
    make("most").set_len(16 << 30).unwrap();
    fs::create_dir(world.tree.path("workspace/folder")).unwrap();
    let long = format!("{}file", "folder/../".repeat(100));
    make("file");
    for (name, status, code) in [
        ("huge", 409, "too_large"),
        ("folder", 409, "no_file"),
        ("missing", 409, "gone"),
        (&long, 400, "path_too_long"),
    ] {
        refused(&world.prepare_as(&world.ann, name).await, status, code);
    }
    world.link("most").await;
    // It is another one by the time that it is asked for.
    let link = world.link("file").await;
    world.write("file", b"new");
    says(&mut world.get(&link, &[]).await, 409, "changed").await;
    fs::remove_file(world.tree.path("workspace/file")).unwrap();
    says(&mut world.get(&link, &[]).await, 409, "gone").await;
    // What is not from the program.
    let link = world.link("large").await;
    let long = format!("{{\"ok\":true}}{}\n", " ".repeat(5000));
    for said in ["", "{}\n", "[]\n", &long, "{\"ok\":false}\n"] {
        world.tree.knobs().says = Some((said.into(), 0));
        if !said.is_empty() {
            assert_eq!(world.get(&link, &[]).await.status, 503, "{said:.10}");
            world.has_ended(Duration::from_secs(5)).await;
        }
        assert_eq!(world.prepare_as(&world.ann, "large").await.status, 503);
    }
    for state in [
        json!({ "ok": true, "version": "../x", "size": 1 }),
        json!({ "ok": true, "version": "", "size": 1 }),
        json!({ "ok": true, "version": "a".repeat(81), "size": 1 }),
        json!({ "ok": true, "version": "a", "size": -1 }),
    ] {
        world.tree.knobs().says = Some((state.to_string(), 0));
        assert_eq!(
            world.prepare_as(&world.ann, "large").await.status,
            503,
            "{state}"
        );
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_is_not_whole_breaks_off() {
    let world = World::new().await;
    for how in ["grows", "shrinks", "says too much"] {
        if how == "says too much" {
            let said = format!("{{\"ok\":true}}\n{}", "x".repeat(100_000));
            let link = world.link("large").await;
            world.tree.knobs().says = Some((said, 0));
            let mut answer = world.get(&link, &[]).await;
            assert!(answer.rest().await < 100_000);
        } else {
            let mut answer = world.begun().await;
            let path = world.tree.path("workspace/large");
            let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
            match how {
                "grows" => file.write_all(b"more").unwrap(),
                _ => file.set_len(LARGE / 2).unwrap(),
            }
            assert!((answer.rest().await as u64) < LARGE - 1000, "{how}");
        }
        world.has_ended(Duration::from_secs(5)).await;
    }
    let all = world.recorded(3).await;
    assert_eq!((all.len(), &all[0].0[..]), (1, "failed"));
    assert_eq!(all[0].1["parts"], 3);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_cancel_nothing_runs_in_the_system() {
    let world = World::new().await;
    for takes in ["all", "nothing"] {
        let mut answer = world.begun().await;
        if takes == "all" {
            answer
                .stream
                .read_exact(&mut vec![0; 1 << 20])
                .await
                .unwrap();
        } else {
            // Until all buffers are full.
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert_eq!(world.tree.knobs().sending, 1);
        drop(answer);
        world.has_ended(Duration::from_secs(2)).await;
    }
    let all = world.recorded(2).await;
    let [(result, detail)] = &all[..] else {
        panic!("{all:?}");
    };
    assert_eq!(result, "failed");
    assert_eq!(
        (&detail["parts"], &detail["of"]),
        (&2.into(), &(2 * LARGE).into())
    );
    let bytes = detail["bytes"].as_u64().unwrap();
    assert!((1000..2 * LARGE).contains(&bytes), "{bytes}");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_takes_nothing_and_a_disk_that_gives_nothing_hold_nothing_for_long() {
    let stuck = Duration::from_secs(2);
    let world = World::with(|state| state.terminal_timing.stuck = stuck).await;
    let answer = world.begun().await;
    world.has_ended(Duration::from_secs(8)).await;
    drop(answer);
    // And who reads on, from a disk that does not answer.
    let link = world.link("large").await;
    world.tree.knobs().is_stuck = true;
    let mut answer = world.get(&link, &[]).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.rest().await, 0);
    world.has_ended(Duration::from_secs(2)).await;
    // A cancel ends that too, and sooner.
    let answer = world.get(&link, &[]).await;
    until(|| world.tree.knobs().sending == 1).await;
    drop(answer);
    world.has_ended(Duration::from_millis(1900)).await;
    // As long as something is taken now and then it goes on.
    world.tree.knobs().is_stuck = false;
    let mut answer = world.begun().await;
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        answer
            .stream
            .read_exact(&mut vec![0; 1 << 20])
            .await
            .unwrap();
    }
    assert_eq!(world.tree.knobs().sending, 1);
    drop(answer);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_ends_with_the_right_to_it() {
    let every = Duration::from_millis(300);
    let world = World::with(|state| state.terminal_timing.check_every = every).await;
    let pool = world.setup.pool.clone();
    let is_blocked = async |is_so: bool| {
        let query = sqlx::query("UPDATE users SET blocked = $1 WHERE id = $2");
        let query = query.bind(is_so).bind(world.setup.ann);
        query.execute(&pool).await.unwrap();
    };
    for what in ["setting", "door", "blocked", "sessions"] {
        let mut answer = world.begun().await;
        // It goes on while nothing is changed.
        tokio::time::sleep(4 * every).await;
        assert_eq!(world.tree.knobs().sending, 1, "{what}");
        match what {
            "setting" => world.set("upload").await,
            "door" => {
                let hub = &world.setup.state.hub;
                hub.move_door(world.system, Leaf::Closed(Shut::Update));
            }
            "blocked" => is_blocked(true).await,
            _ => {
                let query = sqlx::query("DELETE FROM sessions");
                query.execute(&pool).await.unwrap();
            }
        }
        world.has_ended(Duration::from_secs(5)).await;
        assert!((answer.rest().await as u64) < LARGE - 1000);
        world.setup.state.hub.move_door(world.system, Leaf::Open);
        world.set("allowed").await;
        is_blocked(false).await;
    }
    world.setup.finish().await;
}

/// A system that says `sends`, forever if need be, until its input ends.
fn instead(sends: &str) -> Option<String> {
    Some(format!(
        r#"
import os, sys, threading, time
def ends():
    while os.read(0, 1 << 16):
        pass
    os._exit(1)
threading.Thread(target=ends, daemon=True).start()
print('{{"ok":true}}', flush=True)
# Until something was granted.
time.sleep(1)
while True:
    {sends}
"#
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_never_reads_what_it_is_told_holds_no_download() {
    let world = World::with(|state| {
        state.terminal_timing.stuck = Duration::from_secs(2);
        // What it is told before the first byte comes is more than the way there holds.
        state.file_timing.most = Pace {
            rate: 1 << 40,
            ahead: 64 << 10,
            piece: 1,
        };
    })
    .await;
    world.tree.knobs().instead = instead("os.write(1, b'x'); time.sleep(0.1)");
    world.tree.knobs().is_deaf = true;
    let link = world.link("large").await;
    let mut answer = world.get(&link, &[]).await;
    assert_eq!(answer.status, 200);
    let rest = timeout(Duration::from_secs(60), answer.rest()).await;
    rest.expect("it is held");
    world.has_ended(Duration::from_secs(5)).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_hardly_goes_on_ends_but_not_the_rest_of_one() {
    let stuck = Duration::from_secs(2);
    let world = World::with(|state| state.terminal_timing.stuck = stuck).await;
    world.write("small", &[0; 40]);
    let small = world.link("small").await;
    let large = world.link("large").await;
    world.tree.knobs().instead = instead("os.write(1, b'x'); time.sleep(0.1)");
    let mut answer = world.get(&small, &[]).await;
    assert_eq!(answer.rest().await, 40);
    let mut answer = world.get(&large, &[]).await;
    assert_eq!(answer.status, 200);
    let rest = timeout(Duration::from_secs(20), answer.rest()).await;
    assert!(rest.expect("it goes on") > 0);
    world.has_ended(Duration::from_secs(5)).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_the_service_slows_down_goes_on() {
    let world = World::with(|state| {
        state.terminal_timing.stuck = Duration::from_secs(2);
        state.file_timing.most = Pace {
            rate: 4 << 10,
            ahead: 16 << 10,
            piece: 1 << 10,
        };
    })
    .await;
    world.write("some", &[7; 32 << 10]);
    let link = world.link("some").await;
    // What was granted before comes while the next has to wait.
    world.tree.knobs().instead = instead("os.write(1, bytes(1024)); time.sleep(0.28)");
    assert_eq!(world.get(&link, &[]).await.rest().await, 32 << 10);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_ends_with_the_service() {
    let world = World::new().await;
    let mut answer = world.begun().await;
    // Until all buffers are full, so that it waits for nothing but the browser.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let close = timeout(Duration::from_secs(5), world.setup.state.close_sockets());
    close.await.expect("the service waits for the download");
    // It is recorded by the time that the service ends.
    let entries = triple_c_web::activity::list(&world.setup.pool, None, 200).await;
    let mut entries = entries.unwrap().into_iter();
    assert!(entries.any(|entry| entry.action == "download_file"));
    assert_eq!(world.recorded(1).await[0].0, "failed");
    assert!((answer.rest().await as u64) < LARGE - 1000);
    world.has_ended(Duration::from_secs(2)).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_has_two_downloads_at_once_and_all_have_twelve() {
    let world = World::new().await;
    let link = world.link("large").await;
    let mut running = vec![world.begun().await, world.begun().await];
    refused(
        &world.prepare_as(&world.ann, "large").await,
        409,
        "two_running",
    );
    says(&mut world.get(&link, &[]).await, 409, "two_running").await;
    // Others have their own, until there are too many in all.
    let mut others = Vec::new();
    for number in 0..MOST_DOWNLOADS / 2 {
        let name = format!("user{number}");
        let user = add_user(&world.setup.pool, &name, false, &[]).await;
        let (system, machine) = connect(&world.setup, user, "box", &world.tree).await;
        let client = world.setup.client(user).await;
        let path = format!("/api/systems/{}/files/download", system.0);
        let file = world.at("large");
        for _ in 0..2 {
            let body = Some(json!({ "path": file }));
            let reply = client.send(Method::POST, &path, body).await;
            if running.len() == MOST_DOWNLOADS {
                refused(&reply, 503, "all_running");
                continue;
            }
            let url = reply.json()["url"].as_str().unwrap().to_owned();
            running.push(world.ask(&client, "GET", &url, &[]).await);
            assert_eq!(running.last().unwrap().status, 200);
        }
        others.push(machine);
    }
    assert_eq!(world.tree.knobs().sending, MOST_DOWNLOADS);
    // One that has ended leaves its place.
    drop(running.remove(0));
    assert_eq!(world.get(&link, &[]).await.status, 200);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_is_recorded_with_its_size_and_without_its_name() {
    let world = World::new().await;
    world.write("s3cret-name", &[7; 100_000]);
    let link = world.link("s3cret-name").await;
    world.get(&link, &[]).await.body().await;
    world
        .get(&link, &[("range", "bytes=50000-")])
        .await
        .body()
        .await;
    assert_eq!(
        world.recorded(2).await,
        [(
            "ok".to_owned(),
            json!({ "parts": 2, "bytes": 150_000, "of": 150_000 })
        )]
    );
    let rows = triple_c_web::activity::list(&world.setup.pool, None, 200).await;
    assert!(!format!(
        "{:?}",
        rows.unwrap()
            .iter()
            .map(|row| &row.detail)
            .collect::<Vec<_>>()
    )
    .contains("s3cret"));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_may_take_longer_than_other_requests() {
    let longest = Duration::from_secs(2);
    let change = |state: &mut AppState| state.file_timing.most.rate = 10 << 20;
    let limits = |limits: &mut triple_c_web::serve::Limits| limits.longest = longest;
    let setup = Setup::with_limits(Ipv4Addr::LOCALHOST, change, limits).await;
    let world = World::of(setup).await;
    let begin = Instant::now();
    let mut answer = world.get(&world.link("large").await, &[]).await;
    assert_eq!(answer.body().await.len() as u64, LARGE);
    // And it is held to its rate.
    assert!(begin.elapsed() > 2 * longest, "{:?}", begin.elapsed());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_is_over_takes_no_place() {
    let world = World::new().await;
    world.write("file", b"content");
    let link = world.link("file").await;
    let mut open = Vec::new();
    for _ in 0..4 {
        let mut answer = world.get(&link, &[]).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body().await, b"content");
        // The service closes it, whatever the browser does.
        assert_eq!(answer.rest().await, 0);
        open.push(answer);
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_that_is_empty_no_more_is_another_one() {
    let world = World::new().await;
    world.write("file", b"");
    let link = world.link("file").await;
    assert_eq!(world.get(&link, &[]).await.status, 200);
    world.write("file", b"x");
    says(&mut world.get(&link, &[]).await, 409, "changed").await;
    world.setup.finish().await;
}

/// How much comes in two seconds.
async fn takes(answer: &mut Answer) -> usize {
    let (begin, mut size) = (Instant::now(), 0);
    let mut piece = vec![0; 1 << 16];
    while begin.elapsed() < Duration::from_secs(2) {
        size += answer.stream.read(&mut piece).await.unwrap();
    }
    size
}

/// Whoever calls on one system loads from another as fast as ever, also while they load from both.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_costs_a_download_from_another_system_nothing() {
    let world = World::new().await;
    let tree = Tree::new();
    let (other, _machine) = connect(&world.setup, world.setup.ann, "other", &tree).await;
    // So much that neither comes to its end here.
    for tree in [&world.tree, &tree] {
        let large = fs::File::create(tree.path("workspace/large")).unwrap();
        large.set_len(8 << 30).unwrap();
    }
    let path = tree.path("workspace/large");
    let body = json!({ "path": path.to_str().unwrap() });
    let prepare = format!("/api/systems/{}/files/download", other.0);
    let reply = world.ann.send(Method::POST, &prepare, Some(body)).await;
    let link = reply.json()["url"].as_str().unwrap().to_owned();
    let mut free = world.get(&link, &[]).await;
    assert_eq!(free.status, 200);
    let mut held = world.begun().await;

    let hub = world.setup.state.hub.clone();
    let system = world.system;
    let calls = async {
        loop {
            hub.agent(system).unwrap().is_called();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let loads = async {
        // What was on its way by then still comes.
        tokio::join!(takes(&mut held), takes(&mut free));
        tokio::join!(takes(&mut held), takes(&mut free))
    };
    let (held, free) = tokio::select! {
        () = calls => unreachable!(),
        both = loads => both,
    };
    assert!(held < 2 << 20, "{held}");
    assert!(free > 4 << 20, "{free}");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_makes_room_for_whoever_types() {
    let world = World::new().await;
    let hub = world.setup.state.hub.clone();
    // So much that it does not come to its end here.
    let large = fs::OpenOptions::new()
        .write(true)
        .open(world.tree.path("workspace/large"));
    large.unwrap().set_len(8 << 30).unwrap();
    let mut answer = world.begun().await;
    let mut speed = async || {
        let size = takes(&mut answer).await;
        assert_eq!(world.tree.knobs().sending, 1);
        size
    };
    assert!(speed().await > 4 << 20);
    // What the program is granted is nothing that somebody types.
    assert!(!hub.is_busy(world.setup.ann, world.system));
    // In another system of hers: it can be the line to the browser that is narrow.
    let fake = common::terminals::Fake::default();
    let (system, _typed_in) = world.setup.system(world.setup.ann, "other", &fake).await;
    let terminals = format!("/api/systems/{}/terminals", system.0);
    let body = Some(json!({ "kind": "bash", "name": "work" }));
    let made = world.ann.send(Method::POST, &terminals, body).await.json();
    let terminal = made["id"].as_str().unwrap();
    let path = format!("{terminals}/{terminal}/attach?cols=80&rows=24");
    let mut browser = world.setup.open(&world.ann, &path).await.unwrap();
    browser.types("x").await;
    until(|| hub.is_busy(world.setup.ann, world.system)).await;
    assert!(!hub.is_busy(Uuid::new_v4(), world.system));
    // What was on its way by then still comes.
    speed().await;
    browser.types("x").await;
    assert!(speed().await < 2 << 20);
    until(|| !hub.is_busy(world.setup.ann, world.system)).await;

    // A call in the same system does the same, and one in another does not.
    let is_called = |system| hub.agent(system).unwrap().is_called();
    is_called(system);
    assert!(speed().await > 4 << 20);
    is_called(world.system);
    speed().await;
    is_called(world.system);
    assert!(speed().await < 2 << 20);
    world.setup.finish().await;
}

impl World {
    fn folder(&self, name: &str) {
        fs::create_dir_all(self.tree.path("workspace").join(name)).unwrap();
    }

    async fn weigh_as(&self, who: &Client, name: &str) -> Reply {
        let path = format!("/api/systems/{}/files/zip", self.system.0);
        let body = json!({ "path": self.at(name) });
        who.send(Method::POST, &path, Some(body)).await
    }

    async fn weighed(&self, name: &str) -> Value {
        let reply = self.weigh_as(&self.ann, name).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// A zip of a folder that is too large for the buffers, of which something has come.
    async fn packing(&self) -> Answer {
        self.folder("big");
        // It cannot be made smaller.
        let noise = (0..8 << 20).map(|_| rand::random()).collect::<Vec<u8>>();
        for number in 0..8 {
            self.write(&format!("big/{number}"), &noise);
        }
        let link = self.weighed("big").await["url"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut answer = self.get(&link, &[]).await;
        assert_eq!(answer.status, 200);
        answer.stream.read_exact(&mut [0; 1000]).await.unwrap();
        assert!(self.tree.knobs().sending > 0);
        answer
    }

    async fn recorded_folders(&self, count: u64) -> Vec<(String, Value)> {
        let begin = Instant::now();
        loop {
            let rows = triple_c_web::activity::list(&self.setup.pool, None, 200).await;
            let mut rows = rows.unwrap();
            rows.reverse();
            rows.retain(|row| row.action == "download_folder");
            let folders = rows
                .iter()
                .map(|row| row.detail["folders"].as_u64().unwrap());
            if folders.sum::<u64>() >= count {
                let rows = rows.into_iter();
                return rows.map(|row| (row.result, row.detail)).collect();
            }
            assert!(begin.elapsed() < Duration::from_secs(10), "not recorded");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Answer {
    /// What came of an answer without a length, and whether it says that this is all.
    async fn pieces(&mut self) -> (Vec<u8>, bool) {
        assert_eq!(self.header("transfer-encoding"), "chunked");
        let mut said = Vec::new();
        let read = async {
            let mut piece = vec![0; 1 << 16];
            while let Ok(more @ 1..) = self.stream.read(&mut piece).await {
                said.extend_from_slice(&piece[..more]);
            }
        };
        let read = timeout(Duration::from_secs(30), read).await;
        read.expect("it does not end");
        let (mut all, mut rest) = (Vec::new(), &said[..]);
        while let Some(end) = rest.windows(2).position(|two| two == b"\r\n") {
            let size = std::str::from_utf8(&rest[..end]).unwrap();
            let size = usize::from_str_radix(size, 16).unwrap();
            rest = &rest[end + 2..];
            if size == 0 {
                return (all, rest == b"\r\n");
            }
            let part = &rest[..size.min(rest.len())];
            all.extend_from_slice(part);
            rest = rest.get(size + 2..).unwrap_or_default();
        }
        (all, false)
    }
}

/// What a zip has in it by another program, or `None` if that says that it is no whole zip.
fn unpacked(zip: &[u8]) -> Option<std::collections::BTreeMap<String, String>> {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(zip).unwrap();
    let program = "import json, sys, zipfile
try:
    zip = zipfile.ZipFile(sys.argv[1])
except zipfile.BadZipFile:
    sys.exit(3)
assert zip.testzip() is None
print(json.dumps({one: zip.read(one).decode('latin-1') for one in zip.namelist()}))";
    let done = std::process::Command::new("python3")
        .args(["-I", "-c", program])
        .arg(file.path())
        .output()
        .unwrap();
    match done.status.code() {
        Some(3) => None,
        code => {
            assert_eq!(code, Some(0), "{}", String::from_utf8_lossy(&done.stderr));
            Some(serde_json::from_slice(&done.stdout).unwrap())
        }
    }
}

const NOT_HERE: &str = "What is not in this zip.txt";

/// A folder makes room for a call as a file does.
#[tokio::test(flavor = "multi_thread")]
async fn a_zip_makes_room_for_a_call_on_its_system() {
    let world = World::new().await;
    let hub = world.setup.state.hub.clone();
    let is_called = || hub.agent(world.system).unwrap().is_called();
    let mut answer = world.packing().await;
    let size = takes(&mut answer).await;
    assert!(size > 2 << 20, "{size}");
    // What was on its way by then still comes.
    is_called();
    takes(&mut answer).await;
    is_called();
    let size = takes(&mut answer).await;
    assert!(size > 0 && size < 2 << 20, "{size}");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_comes_as_a_zip_with_a_list_of_what_is_not_in_it() {
    let world = World::new().await;
    world.folder("shop/src/empty");
    world.write("shop/src/a.txt", b"hello");
    world.write("shop/.env", b"KEY=fake");
    world.write("shop/src/server.pem", b"fake");
    std::os::unix::fs::symlink("/etc/passwd", world.tree.path("workspace/shop/link")).unwrap();
    // Each has the name that it has if it is downloaded alone.
    let odd = ["con.txt", "a:b", "50% \u{e9}\u{202e}\u{1f600}'", "end. ."];
    for name in odd {
        world.write(&format!("shop/{name}"), b"odd");
    }
    let said = world.weighed("shop").await;
    assert_eq!(
        (&said["name"], &said["count"], &said["size"]),
        (&"shop.zip".into(), &9.into(), &29.into())
    );
    assert_eq!(said["secrets"], json!([".env", "src/server.pem"]));
    assert_eq!(said["more_secrets"], 0);
    assert_eq!(said["left"], json!({ "link": 1 }));

    for (which, has_all) in [("url", true), ("url_without_secrets", false)] {
        let link = said[which].as_str().unwrap();
        assert!(!link.contains("shop") && !link.contains("workspace"));
        let sent = world.tree.knobs().sent;
        let head = world.ask(&world.ann, "HEAD", link, &[]).await;
        assert_eq!((head.status, world.tree.knobs().sent), (200, sent));
        // A part of it cannot be had: all comes.
        let mut answer = world.get(link, &[("range", "bytes=5-")]).await;
        assert_eq!(answer.status, 200);
        for (header, value) in [
            ("content-type", "application/octet-stream"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
            ("accept-ranges", "none"),
            ("etag", ""),
            ("content-length", ""),
            ("x-accel-buffering", "no"),
            (
                "content-disposition",
                "attachment; filename=\"shop.zip\"; filename*=UTF-8''shop.zip",
            ),
            (
                "content-security-policy",
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ] {
            assert_eq!(answer.header(header), value, "{header}");
        }
        let (zip, is_whole) = answer.pieces().await;
        assert!(is_whole);
        let mut found = unpacked(&zip).unwrap();
        let list = found.remove(NOT_HERE).unwrap();
        assert!(list.contains("shop/link  ->  /etc/passwd"), "{list}");
        assert_eq!(list.contains("shop/.env"), !has_all, "{list}");
        assert_eq!(list.contains("shop/src/server.pem"), !has_all, "{list}");
        assert_eq!(found.remove("shop/.env").is_some(), has_all);
        assert_eq!(found.remove("shop/src/server.pem").is_some(), has_all);
        for name in odd {
            let single = world.prepare_as(&world.ann, &format!("shop/{name}")).await;
            let name = format!("shop/{}", single.json()["name"].as_str().unwrap());
            assert_eq!(found.remove(&name).as_deref(), Some("odd"), "{name}");
        }
        assert_eq!(
            json!(found),
            json!({ "shop/": "", "shop/src/": "", "shop/src/empty/": "", "shop/src/a.txt": "hello" })
        );
    }
    let all = world.recorded_folders(2).await;
    assert_eq!(
        (all.len(), &all[0].0[..], &all[0].1["folders"]),
        (1, "ok", &2.into())
    );
    assert!(!format!("{all:?}").contains("shop"));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zip_that_broke_off_is_never_taken_for_the_whole() {
    let world = World::with(|state| {
        state.terminal_timing.check_every = Duration::from_millis(300);
        // So that it does not come to its end before.
        state.file_timing.most.rate = 10 << 20;
    })
    .await;
    for how in ["program", "session"] {
        let mut answer = world.packing().await;
        match how {
            "program" => {
                let big = world.tree.path("workspace/big");
                for number in 1..8 {
                    // More than there may be, by the time that it comes there.
                    let file = fs::OpenOptions::new()
                        .write(true)
                        .open(big.join(number.to_string()));
                    file.unwrap().set_len(5 << 30).unwrap();
                }
            }
            _ => {
                let pool = &world.setup.pool;
                let query = sqlx::query("DELETE FROM sessions");
                query.execute(pool).await.unwrap();
            }
        }
        // What has come before is not looked at: some of it was read already.
        let mut last = Vec::new();
        let mut piece = vec![0; 1 << 16];
        let read = async {
            while let Ok(more @ 1..) = answer.stream.read(&mut piece).await {
                last.extend_from_slice(&piece[..more]);
                let end = last.len().saturating_sub(100);
                last.drain(..end);
            }
        };
        timeout(Duration::from_secs(60), read).await.expect(how);
        assert!(
            !last.ends_with(b"0\r\n\r\n"),
            "{how}: the answer says that it is whole"
        );
        assert!(
            !last.windows(4).any(|four| four == b"PK\x05\x06"),
            "{how}: it looks whole"
        );
        world.has_ended(Duration::from_secs(5)).await;
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_program_that_ends_well_has_sent_all() {
    let world = World::new().await;
    world.folder("shop");
    let link = world.weighed("shop").await["url"]
        .as_str()
        .unwrap()
        .to_owned();
    for (code, is_whole) in [(0, true), (1, false), (137, false)] {
        world.tree.knobs().instead = Some(format!(
            "import os, time
os.write(1, b'{{\"ok\":true}}\\n')
os.read(0, 100)
time.sleep(1)
os.write(1, b'something')
time.sleep(0.5)
os._exit({code})"
        ));
        let said = world.get(&link, &[]).await.pieces().await;
        assert_eq!(said.1, is_whole, "{code}");
        // The end of one that breaks off can overtake what came before it.
        assert!(!is_whole || said.0 == b"something", "{said:?}");
    }
    let all = world.recorded_folders(3).await;
    let results: Vec<_> = all.iter().map(|(result, _)| &result[..]).collect();
    assert_eq!(results, ["ok", "failed"]);
    // One that says more than it was asked for.
    world.tree.knobs().instead = instead("os.write(1, bytes(1 << 20))");
    assert!(!world.get(&link, &[]).await.pieces().await.1);
    world.has_ended(Duration::from_secs(5)).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zip_that_is_ready_before_the_browser_takes_it_is_whole() {
    let world = World::new().await;
    world.folder("shop");
    let link = world.weighed("shop").await["url"]
        .as_str()
        .unwrap()
        .to_owned();
    // Gives what it is asked for, and ends well once nobody asks for a while: the browser takes
    // nothing. By the time that it does, nobody is there who could be asked for more.
    world.tree.knobs().instead = Some(
        "import os, select
os.write(1, b'{\"ok\":true}\\n')
while select.select([0], [], [], 3)[0]:
    for line in os.read(0, 4096).split():
        rest = int(line)
        while rest:
            rest -= os.write(1, bytes(rest))
os._exit(0)"
            .into(),
    );
    let mut answer = world.get(&link, &[]).await;
    world.has_ended(Duration::from_secs(60)).await;
    let (came, is_whole) = answer.pieces().await;
    assert!(is_whole, "after {} bytes", came.len());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn more_than_a_folder_can_give_is_not_the_whole() {
    let world = World::with(|state| state.file_timing.most_zip = 100_000).await;
    world.folder("shop");
    let noise = (0..200_000).map(|_| rand::random()).collect::<Vec<u8>>();
    world.write("shop/noise", &noise);
    let said = world.weighed("shop").await;
    let mut answer = world.get(said["url"].as_str().unwrap(), &[]).await;
    let (came, is_whole) = answer.pieces().await;
    // The end of one that breaks off can overtake what came before it.
    assert!(came.len() <= 100_000 && !is_whole, "{} bytes", came.len());
    world.has_ended(Duration::from_secs(5)).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_cancel_nothing_is_packed_any_more() {
    let world = World::new().await;
    let answer = world.packing().await;
    // Until all buffers are full.
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(answer);
    world.has_ended(Duration::from_secs(2)).await;
    assert_eq!(world.recorded_folders(1).await[0].0, "failed");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_a_folder_is_good_for_nothing_else() {
    let world = World::new().await;
    world.folder("shop");
    world.write("shop/file", b"x");
    let folder = world.weighed("shop").await["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = world.link("shop/file").await;
    let sealed = |link: &str| link.split_once("link=").unwrap().1.to_owned();
    for (path, link) in [(&file, &folder), (&folder, &file)] {
        let path = path.split_once("link=").unwrap().0;
        let mixed = format!("{path}link={}", sealed(link));
        says(&mut world.get(&mixed, &[]).await, 410, "link_over").await;
    }
    let bob = add_user(&world.setup.pool, "bob", true, &[]).await;
    let bob = world.setup.client(bob).await;
    assert_eq!(world.ask(&bob, "GET", &folder, &[]).await.status, 404);
    let theirs = world.weigh_as(&bob, "shop").await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    for (value, status) in [("download", 200), ("upload", 403), ("off", 403)] {
        world.set(value).await;
        let reply = world.weigh_as(&world.ann, "shop").await;
        assert_eq!(reply.status.as_u16(), status, "{value}");
        assert_eq!(world.get(&folder, &[]).await.status, status, "{value}");
    }
    world.set("allowed").await;
    let from = [("sec-fetch-site", "cross-site")];
    assert_eq!(world.get(&folder, &from).await.status, 403);
    // One that is not there any more, and what is none.
    fs::rename(
        world.tree.path("workspace/shop"),
        world.tree.path("workspace/other"),
    )
    .unwrap();
    says(&mut world.get(&folder, &[]).await, 409, "gone").await;
    refused(&world.weigh_as(&world.ann, "shop").await, 409, "gone");
    refused(&world.weigh_as(&world.ann, "large").await, 409, "no_folder");
    let long = "other/../".repeat(120);
    refused(
        &world.weigh_as(&world.ann, &long).await,
        400,
        "path_too_long",
    );
    // As many at once as of files.
    let _running = [world.begun().await, world.packing().await];
    refused(
        &world.weigh_as(&world.ann, "other").await,
        409,
        "two_running",
    );
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_more_than_two_folders_are_counted_at_once_in_a_system() {
    let world = World::new().await;
    world.folder("shop");
    let counts = || {
        let knobs = world.tree.knobs();
        knobs.asked.iter().filter(|one| one[0] == "weigh").count()
    };
    world.tree.knobs().holds = true;
    let all = futures_util::future::join_all((0..4).map(|_| world.weigh_as(&world.ann, "shop")));
    let looks = async {
        until(|| counts() == 2).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(counts(), 2);
        world.tree.knobs().holds = false;
    };
    let (replies, ()) = tokio::join!(all, looks);
    assert!(replies.iter().all(|reply| reply.status == StatusCode::OK));
    assert_eq!(counts(), 4);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_too_large_says_what_in_it_is() {
    let world = World::new().await;
    world.folder("shop");
    let said = |count: u64, size: u64, are_all: bool, fits: bool| {
        json!({
            "ok": true, "count": count, "size": size, "are_all": are_all, "fits": fits,
            "largest": "node\u{202e}_modules", "largest_file": null, "secrets": ["a\n.env"], "more_secrets": 2, "left": {},
        })
    };
    for (said, code) in [
        (said(50_001, 1, true, false), "too_many"),
        (said(50_000, 5 << 30, true, false), "folder_too_large"),
        // Each of them is so already, whatever else is there.
        (said(70_000, 1, false, false), "too_many"),
        (said(7, 5 << 30, false, false), "folder_too_large"),
        (said(7, 1, false, false), "not_counted"),
    ] {
        world.tree.knobs().says = Some((said.to_string(), 0));
        let reply = world.weigh_as(&world.ann, "shop").await;
        refused(&reply, 409, code);
        let reply = reply.json();
        assert_eq!(reply["largest"], "node\u{fffd}_modules");
        assert_eq!(
            (&reply["count"], &reply["size"]),
            (&said["count"], &said["size"])
        );
        assert!(reply["url"].is_null() && reply["largest_can_come_alone"].is_null());
    }
    let mut many = said(7, 1, false, false);
    many["left"] = json!({ "link": 499_992 });
    for (links, reason) in [(499_992, "takes too long"), (499_993, "more than 500,000")] {
        many["left"]["link"] = links.into();
        world.tree.knobs().says = Some((many.to_string(), 0));
        let reply = world.weigh_as(&world.ann, "shop").await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(reply.text().contains(reason), "{}", reply.text());
    }
    for (size, can) in [(16_u64 << 30, true), ((16 << 30) + 1, false)] {
        let mut large = said(1, size, true, false);
        large["largest_file"] = size.into();
        world.tree.knobs().says = Some((large.to_string(), 0));
        let reply = world.weigh_as(&world.ann, "shop").await;
        refused(&reply, 409, "folder_too_large");
        assert_eq!(reply.json()["largest_can_come_alone"], can);
    }
    world.tree.knobs().says = Some((said(1, 1, true, true).to_string(), 0));
    let reply = world.weighed("shop").await;
    assert_eq!(reply["secrets"], json!(["a\u{fffd}.env"]));
    assert_eq!(reply["more_secrets"], 2);
    for wrong in ["{\"ok\":true}", "{\"ok\":true,\"count\":-1}"] {
        world.tree.knobs().says = Some((wrong.into(), 0));
        assert_eq!(world.weigh_as(&world.ann, "shop").await.status, 503);
    }
    world.setup.finish().await;
}
