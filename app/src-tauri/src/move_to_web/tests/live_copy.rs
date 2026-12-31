//! The app without a window, for the test of the service that copies a project into a real VM
//! (`a_copy_from_first_to_last` in `web/server/tests/live_proxmox.rs`). That test starts this
//! program. It copies all that is in the container `TCW_LIVE_CONTAINER`, once for each line
//! with an address and a code that it reads, and says on lines that begin with `>> ` how far
//! it is. It waits as long as the app does, and keeps the pass in its memory.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::sending::{memory, App};
use super::*;
use crate::host::ContainerTarget;
use crate::move_to_web::copies::{Copies, View};
use crate::move_to_web::run::{Notes, Timing};

fn says(what: Value) {
    println!(">> {what}");
}

/// The most memory that this program has needed, in KiB.
fn most_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    line?.split_whitespace().next()?.parse().ok()
}

fn app_with(container: String) -> App {
    let world = World::new();
    let seen = Arc::<Mutex<Vec<View>>>::default();
    let timing = Timing::default();
    let copies = Copies::for_tests(world.store.clone(), memory(), timing, Arc::new(|_, _| {}));
    App {
        world,
        container: Some(Inside::Container(ContainerTarget::Docker {
            container_id: container,
        })),
        is_running: Arc::new(AtomicBool::new(true)),
        seen,
        copies,
        project: uuid::Uuid::new_v4().to_string(),
    }
}

/// From the line to the end, whatever that is.
async fn copy(app: &App, line: &str) -> Result<Value, String> {
    let started = Instant::now();
    let there = app.copies.look(&app.project, app.source()).await?;
    says(json!({ "looked": there.conversations.len() }));
    let choice = everything(&there);
    let (project, source) = (&app.project, app.source());
    let signed = app
        .copies
        .sign_in(project, source, line, &choice, None)
        .await?;
    match signed {
        View::SignedIn {
            to,
            needed,
            free,
            trouble,
            ..
        } => says(json!({ "signed_in": {
            "system": to.system, "needed": needed, "free": free,
            "trouble": trouble.map(|problem| problem.code),
        } })),
        other => return Err(format!("not signed in: {other:?}")),
    }
    let source = app.source();
    app.copies.start(project, source, Notes::Beside).await?;
    let mut last = None;
    loop {
        match app.view() {
            View::Going { progress, .. } => {
                let waits_for = progress.waiting.as_ref().map(|problem| &problem.code);
                let now = json!({
                    "stage": progress.stage, "done": progress.done, "all": progress.all,
                    "waits_for": waits_for,
                });
                if last.as_ref() != Some(&now) {
                    // Whoever reads it may be late.
                    let at = started.elapsed().as_secs_f64();
                    says(json!({ "going": now, "at": at }));
                    last = Some(now);
                }
            }
            View::Done { outcome, .. } => {
                // The next copy begins where this one did.
                app.copies.forget(project).await?;
                let at = started.elapsed().as_secs_f64();
                return Ok(json!({ "outcome": *outcome, "most_memory": most_memory(), "at": at }));
            }
            other => return Err(format!("it does not go on: {other:?}")),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "only the live test of the service starts it"]
async fn the_app_for_the_live_test_of_a_copy() {
    let container = std::env::var("TCW_LIVE_CONTAINER").expect("which container has the project");
    let app = app_with(container);
    says(json!("ready"));
    let (say, mut lines) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if say.send(line).is_err() {
                return;
            }
        }
    });
    // What it has on the disk goes with it, once nobody asks any more.
    while let Some(line) = lines.recv().await {
        let ended = tokio::select! {
            ended = copy(&app, &line) => ended,
            _ = lines.recv() => return,
        };
        match ended {
            Ok(done) => says(json!({ "done": done })),
            Err(why) => says(json!({ "failed": why })),
        }
    }
}
