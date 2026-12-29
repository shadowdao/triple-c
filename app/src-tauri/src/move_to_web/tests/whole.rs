//! From end to end, without a window: a made-up project in a container, the
//! code of the app, the real service with its database, the real agent and the
//! real program in another container, and what is there in the end. Meanwhile
//! the line to the system breaks, the service is restarted, and the app is
//! closed and opened.
//!
//! ```sh
//! (cd web/server && cargo test --test live_app --no-run)
//! TRIPLEC_MOVE_SERVICE=…/web/server/target/debug/deps/live_app-… \
//! TCW_TEST_DATABASE_URL=postgres://… \
//!     cargo test move_to_web::tests::whole -- --ignored --nocapture --test-threads=1
//! ```

use std::collections::BTreeMap;
use std::process::Command;
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

use super::live::{image, Machine};
use super::secrets::{secret_home, MARK};
use super::sending::{memory, App};
use super::*;
use crate::move_to_web::copies::View;
use crate::move_to_web::run::Stage;

/// What the service's tests give the agent of a system.
const AGENT_TOKEN: &str = "stand-in-agent-token-0123456789abcdef";

struct Real {
    address: String,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    _child: Child,
}

impl Real {
    async fn start(system: &Machine) -> Real {
        let program = std::env::var("TRIPLEC_MOVE_SERVICE").expect("the service's test program");
        let mut child = tokio::process::Command::new(program)
            .args(["--ignored", "--nocapture"])
            .env("TCW_LIVE_CONTAINER", &system.0)
            .env("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut real = Real {
            address: String::new(),
            input: child.stdin.take().unwrap(),
            output,
            _child: child,
        };
        real.address = real.answer().await;
        real
    }

    async fn answer(&mut self) -> String {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(120), self.output.next_line());
            let line = line.await.expect("no answer").unwrap();
            let line = line.expect("the service has ended");
            // The test runner writes before the first one.
            if let Some((_, answer)) = line.split_once(">> ") {
                return answer.to_string();
            }
        }
    }

    async fn ask(&mut self, word: &str) -> String {
        let line = format!("{word}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
        self.answer().await
    }

    async fn line(&mut self) -> String {
        let code = self.ask("code").await;
        format!("http://{}/move#{code}", self.address)
    }
}

/// Of each file below `~/.claude`, but for what the program keeps for itself.
fn sums(machine: &Machine) -> BTreeMap<String, String> {
    let list =
        "cd ~/.claude && find . -name .triple-c-moves -prune -o -type f -exec sha256sum {} +";
    let done = machine.exec("claude", &["sh", "-c", list], b"");
    String::from_utf8(done.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let (sum, path) = line.split_once("  ./").unwrap();
            (path.to_string(), sum.to_string())
        })
        .collect()
}

async fn until(app: &App, what: &str, is_so: impl Fn(&View) -> bool) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(120) {
        if is_so(&app.view()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it never came to {what}: {:?}", app.view());
}

fn is_waiting(view: &View) -> bool {
    matches!(view, View::Going { progress, .. } if progress.waiting.is_some())
}

fn has_sent(view: &View, least: u64) -> bool {
    matches!(view, View::Going { progress, .. }
        if progress.stage == Stage::Sending && progress.done > least && progress.waiting.is_none())
}

/// A project with secrets in it, and a system with something in it.
fn both() -> (App, Machine, Machine) {
    let world = secret_home();
    // Large, and no smaller when it is packed.
    let noise: String = std::iter::repeat_with(|| uuid::Uuid::new_v4().simple().to_string())
        .take(700_000)
        .collect();
    world.write(
        &format!("{FOLDER}/{FIRST}/tool-results/toolu_09.txt"),
        noise,
    );
    let project = Machine::start(&image(), &world);

    let there = World::new();
    there.write(&format!("{FOLDER}/memory/MEMORY.md"), "- [Old](old.md)\n");
    there.write(&format!("{FOLDER}/memory/old.md"), "From before.\n");
    there.write("skills/peel/SKILL.md", "Another one.\n");
    let system = Machine::start(&image(), &there);
    system.start_agent(AGENT_TOKEN);

    let mut app = App::of(world, memory());
    app.container = Some(project.inside());
    (app, project, system)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker, the image, PostgreSQL and the service's test program"]
async fn a_project_gets_from_the_app_through_the_service_into_a_system() {
    let (app, project, system) = both();
    let (before, source) = (sums(&system), sums(&project));
    let mut real = Real::start(&system).await;

    let line = real.line().await;
    let signed = app.sign_in(&line).await.unwrap();
    let View::SignedIn {
        to,
        free: Some(free),
        needed,
        has_memory: true,
        trouble: None,
        ..
    } = signed
    else {
        panic!("{signed:?}");
    };
    println!("to {to:?}: {needed} of {free}");
    assert_eq!(to.system, "garden");
    let again = App::of(World::filled(), memory()).sign_in(&line).await;
    assert!(again.unwrap_err().contains("has been used"));

    app.divide(None);
    let started = Instant::now();
    app.start().await;
    until(&app, "sending", |view| has_sent(view, 2 << 20)).await;
    println!(
        "the line to the system breaks: {}",
        real.ask("line off").await
    );
    until(&app, "waiting", is_waiting).await;
    assert_eq!(app.waited_for(), ["not_connected"]);
    real.ask("line on").await;

    until(&app, "sending again", |view| has_sent(view, 6 << 20)).await;
    println!("the service ends: {}", real.ask("stop").await);
    until(&app, "waiting", is_waiting).await;
    real.ask("start").await;

    until(&app, "sending again", |view| has_sent(view, 12 << 20)).await;
    app.copies.kill_for_tests(&app.project).await;
    println!("the app is closed: {}", real.ask("state").await);
    let app = app.again();
    assert_eq!(app.stopped().await.0, "app-ended");
    app.resume().await;
    let outcome = app.done().await;
    println!("done after {:?}: {outcome:?}", started.elapsed());
    println!("waited for {:?}", app.waited_for());

    // ── what is there ──
    let after = sums(&system);
    // Nothing that was there has changed, but for one line in the list of notes.
    let list = format!("{FOLDER}/memory/MEMORY.md");
    for (path, sum) in before.iter().filter(|(path, _)| **path != list) {
        assert_eq!(after.get(path), Some(sum), "{path}");
    }
    let new: Vec<&String> = after
        .keys()
        .filter(|path| !before.contains_key(*path))
        .collect();
    println!("new: {new:#?}");
    // Conversations are, byte for byte, those of the project.
    let conversations: Vec<&&String> = new
        .iter()
        .filter(|path| path.starts_with("projects/") && !path.contains("/memory/"))
        .collect();
    assert!(conversations.len() >= 4, "{conversations:?}");
    for path in conversations {
        assert_eq!(after[*path], source[*path], "{path}");
    }
    assert!(new.iter().any(|path| path.contains("/memory/from-")));
    assert_eq!(outcome.kept.len(), 1, "{:?}", outcome.kept);
    assert_eq!(outcome.kept[0].name, "skills/peel");
    assert!(!outcome.beside.is_empty() && outcome.failed.is_empty());
    assert!(outcome.stayed.is_empty());

    // No secret, and nothing left of the way.
    let look = format!("! grep -rl {MARK} ~/.claude && test -z \"$(ls -A ~/.claude/.triple-c-moves/*/pieces ~/.claude/.triple-c-moves/*/bundles 2>/dev/null)\"");
    system.exec("claude", &["sh", "-c", &look], b"");
    assert_eq!(app.files(), ["done.json", "lock"]);
    assert!(app.copies.kept_text(&app.project).is_none());
    assert_eq!(real.ask("state").await, "finished -");
    // The project is as it was.
    assert_eq!(sums(&project), source);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker, the image, PostgreSQL and the service's test program"]
async fn a_copy_that_is_cancelled_leaves_the_system_as_it_was() {
    let (app, project, system) = both();
    let before = sums(&system);
    let mut real = Real::start(&system).await;
    app.sign_in(&real.line().await).await.unwrap();
    app.divide(None);
    app.start().await;
    until(&app, "sending", |view| has_sent(view, 4 << 20)).await;
    // The project's container ends, and the copy says so; what is packed still goes.
    project.stop();
    let (code, can) = app.stopped().await;
    println!("without the container: {code}");
    assert_eq!(can, [true, true, false]);

    assert_eq!(app.cancel().await, View::None);
    assert!(app.folder_is_empty());
    assert_eq!(real.ask("state").await, "cancelled -");
    assert_eq!(sums(&system), before);
    let gone = "test -z \"$(ls -A ~/.claude/.triple-c-moves/*/pieces ~/.claude/.triple-c-moves/*/bundles 2>/dev/null)\"";
    for _ in 0..60 {
        let mut look = Command::new("docker");
        look.args(["exec", "-u", "claude", &system.0, "sh", "-c", gone]);
        if look.status().unwrap().success() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("what was sent is still there");
}
