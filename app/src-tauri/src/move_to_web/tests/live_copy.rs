//! The app without a window, for the test of the service that copies a project into a real VM
//! (`a_copy_from_first_to_last` and `a_copy_with_files_from_first_to_last` in
//! `web/server/tests/live_proxmox.rs`). That test starts this program. It copies what Claude
//! knows in the container `TCW_LIVE_CONTAINER`, once for each [`Asked`] that it reads, and says
//! on lines that begin with `>> ` how far it is. With files it calls what the steps of the
//! dialog call, in their order. It waits as long as the app does, and keeps the pass in its
//! memory.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use super::sending::{memory, App};
use super::*;
use crate::host::ContainerTarget;
use crate::move_to_web::copies::{Copies, View};
use crate::move_to_web::folders::choose::Choice as FolderChoice;
use crate::move_to_web::run::{Notes, Timing};

/// One copy, as JSON on a line.
#[derive(Deserialize)]
struct Asked {
    /// The address and the code.
    line: String,
    /// The ticks of the step with the files, and in `runs` those of what can run something that
    /// get a yes afterwards.
    files: Option<FolderChoice>,
    /// Once so many bytes have been sent, it is cancelled.
    cancel_after: Option<u64>,
}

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

/// The steps with the files, and what the dialog is told in them.
async fn ticked(app: &App, wanted: &FolderChoice) -> Result<FolderChoice, String> {
    let (project, started) = (&app.project, Instant::now());
    let shown = app.copies.look_files(project, app.source()).await?;
    let took = started.elapsed().as_secs_f64();
    says(json!({ "found": shown, "took": took }));
    let mut choice = FolderChoice {
        runs: Default::default(),
        ..wanted.clone()
    };
    let (copies, started) = (&app.copies, Instant::now());
    let checked = copies.check_files(project, app.source(), &choice).await?;
    let took = started.elapsed().as_secs_f64();
    says(json!({ "checked": checked, "took": took }));
    choice.runs = wanted.runs.clone();
    let checked = copies.check_files(project, app.source(), &choice).await?;
    says(json!({ "agreed": checked }));
    Ok(choice)
}

/// From the line to the end, whatever that is.
async fn copy(app: &App, asked: &Asked) -> Result<Value, String> {
    let started = Instant::now();
    let there = app.copies.look(&app.project, app.source()).await?;
    says(json!({ "looked": there.conversations.len() }));
    let choice = everything(&there);
    let files = match &asked.files {
        Some(wanted) => Some(ticked(app, wanted).await?),
        None => None,
    };
    let (project, source) = (&app.project, app.source());
    let signed = app
        .copies
        .sign_in(project, source, &asked.line, &choice, files.as_ref())
        .await?;
    match signed {
        View::SignedIn {
            to,
            needed,
            free,
            trouble,
            files,
            ..
        } => says(json!({ "signed_in": {
            "system": to.system, "needed": needed, "free": free,
            "trouble": trouble.map(|problem| problem.code), "files": files,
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
                if asked
                    .cancel_after
                    .is_some_and(|least| progress.done >= least)
                {
                    app.copies.cancel(project).await?;
                    let at = started.elapsed().as_secs_f64();
                    return Ok(json!({ "cancelled": progress.done, "at": at }));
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
        // No error quotes it: it has the code.
        let Ok(asked) = serde_json::from_str(&line) else {
            panic!("this is nothing to copy");
        };
        let ended = tokio::select! {
            ended = copy(&app, &asked) => ended,
            _ = lines.recv() => return,
        };
        match ended {
            Ok(done) => says(json!({ "done": done })),
            Err(why) => says(json!({ "failed": why })),
        }
    }
}
