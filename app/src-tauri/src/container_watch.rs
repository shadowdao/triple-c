//! Notices a project container that stopped without the app asking.
//!
//! Until this existed the app only ever learned a container's state from its
//! own commands and from `reconcile_project_statuses`, which the frontend runs
//! once, when Docker first answers. A container that died underneath a running
//! app — the entrypoint's keepalive killed, an OOM, `docker stop` from a shell,
//! a daemon restart — left its project at Running indefinitely: every terminal
//! disconnected, while the sidebar, Start/Stop and Project Home all still
//! described a live container.
//!
//! One subscription to the host's death reports (`host::watch`; for Docker,
//! the daemon's event stream filtered to `die` and `oom`, so an idle
//! daemon costs nothing and the app hears about a death as it happens — no
//! polling loop). Each `die` naming a project's container is
//! confirmed with one inspect before anything changes (an event can be
//! replayed, and a restart can reuse the id), and the flip itself is
//! [`ProjectsStore::mark_exited`]'s compare-and-set, which never touches a
//! project a command owns and refuses if the store changed while the inspect
//! was in flight. The frontend hears it on [`CONTAINER_EXITED_EVENT`].
//!
//! The same subscription carries Docker's `oom` events: a process killed for
//! memory in a container that survives it is announced on [`OOM_NOTICE_EVENT`],
//! once per burst. `oom_notice.rs` decides when.
//!
//! The stream drops whenever the daemon does. Each (re)subscription asks for
//! events since just before it, and first re-checks every Running project once —
//! the only window that replay cannot cover is a daemon restart, which forgets
//! its event history, and that is exactly when containers go away.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

use crate::aws::tasks::StopKind;
use crate::docker::events::ExitFacts;
use crate::host::watch::{ExitSource, HostEvent};
use crate::host::ContainerTarget;
use crate::models::{Project, ProjectStatus};
use crate::oom_notice::OomNotices;
use crate::storage::projects_store::{ExitMark, ProjectsStore};

/// Emitted as a [`ContainerExited`] whenever this module flips a project to
/// Stopped.
pub const CONTAINER_EXITED_EVENT: &str = "project-container-exited";

/// Emitted as an [`OomNotice`] when a project's container lost a process for
/// lack of memory and is still running.
pub const OOM_NOTICE_EVENT: &str = "project-oom-notice";

const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A stream that stayed up this long (or delivered anything) was a working
/// connection, so its loss starts the backoff over. Anything shorter — the
/// daemon answers ping but the events call fails — keeps backing off, or it
/// would re-sweep and re-log every five seconds forever.
const STABLE_AFTER: Duration = Duration::from_secs(60);
/// How often `settle` re-confirms when the store keeps changing under it.
const SETTLE_ATTEMPTS: usize = 3;

/// How the app found out, which decides whether it is news to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    /// The container died while this app was running and watching — any
    /// sessions it had were just cut off.
    Exited,
    /// Found already stopped on the first look of this run: it went down
    /// while the app was closed (a host reboot, typically). Nothing the user
    /// can see was interrupted, so it is not news.
    FoundStopped,
}

/// What happened to a project's container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change<'a> {
    /// It stopped; the project was flipped to Stopped.
    Stopped(ExitReason, &'a ExitFacts),
    /// A process in it was killed for lack of memory and it is still running.
    /// The project is unchanged.
    SurvivedOom { memory_limit: Option<i64> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OomNotice {
    pub project_id: String,
    /// The container's memory limit ("8 GiB"), or `None` when it has none.
    pub limit: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerExited<'a> {
    pub project: &'a Project,
    pub reason: ExitReason,
    /// Why it stopped. AWS: what ECS says (P8). Docker: only when memory ran
    /// out while it was up ([`StopNote::of_docker`]). `None` when there is
    /// nothing on record.
    pub stop: Option<StopNote>,
}

/// Why a container or AWS task stopped, for the UI's toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StopNote {
    /// `spot`, `idle`, `lifetime`, `failed` (the project goes to Error), `user` (someone
    /// stopped it: no toast) or `exited` (on its own). Docker: `oom` or
    /// `oom_earlier`.
    pub kind: &'static str,
    /// ECS's stopped reason, or a fixed text. For the two `oom` kinds, the
    /// container's memory limit ("8 GiB"), or `None` when it had none.
    pub message: Option<String>,
}

impl StopNote {
    pub fn of(kind: &StopKind) -> StopNote {
        let (kind, message) = match kind {
            StopKind::Spot => ("spot", Some("Spot interruption".to_string())),
            StopKind::Idle => ("idle", None),
            StopKind::LifetimeCap => ("lifetime", None),
            StopKind::FailedToStart(r) => ("failed", Some(r.clone())),
            StopKind::UserInitiated => ("user", None),
            StopKind::Exited(r) => ("exited", r.clone()),
        };
        StopNote { kind, message }
    }

    /// What Docker's record supports saying about memory, if anything.
    ///
    /// `OOMKilled` only means that some process in the container was killed for
    /// memory since it started (see [`ExitFacts::oom_killed`]). With exit code
    /// 137 (killed by SIGKILL, which is how that killer kills) it is reported as
    /// the cause; with any other code the container outlived it, so it is only
    /// mentioned. A 137 without the flag is a plain exit: `docker kill` gives
    /// the same code.
    pub fn of_docker(facts: &ExitFacts) -> Option<StopNote> {
        if !facts.oom_killed {
            return None;
        }
        Some(StopNote {
            kind: if facts.exit_code == Some(137) { "oom" } else { "oom_earlier" },
            message: facts.memory_limit.map(memory_text),
        })
    }
}

/// A memory limit for people: "512 MiB", "8 GiB", "30.2 GiB".
fn memory_text(bytes: i64) -> String {
    if bytes < 1 << 30 {
        return format!("{} MiB", bytes >> 20);
    }
    let text = format!("{:.1}", bytes as f64 / (1u64 << 30) as f64);
    format!("{} GiB", text.strip_suffix(".0").unwrap_or(&text))
}

fn project_busy(project_id: &str) -> bool {
    crate::project_lock::held(project_id).is_some()
}

/// Confirm `container` really stopped and, if a project was Running on it,
/// flip that project. Returns what changed.
async fn settle(store: &ProjectsStore, container: &ContainerTarget) -> Option<(Project, ExitFacts)> {
    let container_id = container.id();
    for _ in 0..SETTLE_ATTEMPTS {
        // Cheap and allocation-free: most containers that die are not ours
        // (probe and scratch containers, other software on the daemon), and
        // those cost no inspect at all.
        let seen = store.running_on(container_id)?;
        // Positive exit only: a host that can't answer must not mark every
        // project Stopped.
        let facts = container.exit_facts().await?;
        match store.mark_exited(container_id, &seen, project_busy) {
            ExitMark::Flipped(p) => {
                // An AWS task that stopped by itself (idle, lifetime cap,
                // crash) took its persistent terminals with it.
                if p.is_aws() {
                    crate::storage::terminal_store::clear(&p.id);
                }
                return Some((*p, facts));
            }
            ExitMark::NotApplicable => return None,
            // The store moved while the host was answering — possibly a stop and
            // start of this very container. The inspect is stale; ask again.
            ExitMark::Changed => continue,
        }
    }
    None
}

/// Re-check every Running project once. Used on each (re)subscription.
async fn sweep(store: &ProjectsStore) -> Vec<(Project, ExitFacts)> {
    let mut changed = Vec::new();
    for p in store.list() {
        if p.status != ProjectStatus::Running {
            continue;
        }
        let Some(container) = ContainerTarget::for_project(&p) else { continue };
        if let Some(c) = settle(store, &container).await {
            changed.push(c);
        }
    }
    changed
}

/// Tell the user about each due notice whose container really is still up.
async fn announce_due(
    store: &ProjectsStore,
    notices: &mut OomNotices,
    on_change: &impl Fn(&Project, Change<'_>),
) {
    for id in notices.take_due(tokio::time::Instant::now()) {
        let running_on_it = || {
            store.list().into_iter().find(|p| {
                !p.is_aws()
                    && p.status == ProjectStatus::Running
                    && p.container_id.as_deref() == Some(id.as_str())
            })
        };
        let Some(container) = running_on_it().as_ref().and_then(ContainerTarget::for_project) else {
            continue;
        };
        let Some(memory_limit) = container.survived_oom().await else { continue };
        // Asked again after the inspect: a project the user stopped meanwhile
        // has no use for the notice.
        if let Some(p) = running_on_it() {
            on_change(&p, Change::SurvivedOom { memory_limit });
        }
    }
}

/// The wait before connection attempt `n + 1`, after `n` consecutive
/// unproductive ones: 5 s, 10 s, 20 s, 40 s, then 60 s for good.
fn retry_delay(consecutive_failures: u32) -> Duration {
    let doublings = consecutive_failures.saturating_sub(1).min(8);
    (RETRY_MIN * 2u32.pow(doublings)).min(RETRY_MAX)
}

/// `fut`, unless the app starts shutting down first. Every host call in here
/// goes through this: a wedged daemon must not hold shutdown for its full
/// budget.
async fn unless_cancelled<T>(
    cancel: &mut watch::Receiver<bool>,
    fut: impl Future<Output = T>,
) -> Option<T> {
    if *cancel.borrow() {
        return None;
    }
    tokio::select! {
        // `Err` means the sender is gone, i.e. so is the app.
        _ = cancel.changed() => None,
        v = fut => Some(v),
    }
}

/// One connection: ping, sweep, then follow the event stream until it ends.
/// `None` when cancelled; otherwise whether the connection was a working one
/// (see [`STABLE_AFTER`]).
async fn watch_once(
    store: &ProjectsStore,
    source: &ExitSource,
    notices: &mut OomNotices,
    cancel: &mut watch::Receiver<bool>,
    sweep_reason: ExitReason,
    on_change: &impl Fn(&Project, Change<'_>),
) -> Option<bool> {
    if !unless_cancelled(cancel, source.reachable()).await? {
        return Some(false);
    }
    // A second's overlap: the host replays from `since`, so a death during
    // the sweep below is still delivered. Duplicates are harmless — `settle`
    // confirms with an inspect every time.
    let since = chrono::Utc::now().timestamp() - 1;
    for (p, facts) in unless_cancelled(cancel, sweep(store)).await? {
        if let Some(id) = p.container_id.as_deref() {
            notices.died(id);
        }
        on_change(&p, Change::Stopped(sweep_reason, &facts));
    }
    let mut events = source.events(since);
    let connected = Instant::now();
    let mut delivered = false;
    loop {
        let due = notices.next_due();
        let next = async {
            tokio::select! {
                // First, so that a death already waiting cancels its notice.
                biased;
                e = events.next() => Some(e),
                _ = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => None,
            }
        };
        let Some(event) = unless_cancelled(cancel, next).await? else {
            unless_cancelled(cancel, announce_due(store, notices, on_change)).await?;
            continue;
        };
        match event {
            Some(Ok(HostEvent::OutOfMemory { container, at_ns })) => {
                delivered = true;
                // Not ours costs nothing, as with a death.
                if store.running_on(container.id()).is_some() {
                    notices.killed(container.id(), at_ns, tokio::time::Instant::now());
                }
            }
            Some(Ok(HostEvent::Died(container))) => {
                delivered = true;
                notices.died(container.id());
                if let Some((p, facts)) = unless_cancelled(cancel, settle(store, &container)).await? {
                    on_change(&p, Change::Stopped(ExitReason::Exited, &facts));
                }
            }
            Some(Err(e)) => {
                log::info!("Container watch: event stream ended ({e}) — reconnecting");
                break;
            }
            None => {
                log::info!("Container watch: event stream closed — reconnecting");
                break;
            }
        }
    }
    Some(delivered || connected.elapsed() >= STABLE_AFTER)
}

/// Watch until `cancel` flips, calling `on_change` for every project whose
/// container is found to have stopped on its own. Separate from [`spawn`] so a
/// test can drive it without a Tauri app.
pub(crate) async fn run(
    store: Arc<ProjectsStore>,
    source: ExitSource,
    mut cancel: watch::Receiver<bool>,
    on_change: impl Fn(&Project, Change<'_>),
) {
    // Only the first look of the run finds containers that stopped while the
    // app was closed. A sweep after a reconnect finds ones that died while we
    // were running — the daemon restarting is the usual cause — and those
    // cut off live sessions just as a `die` event would.
    let mut sweep_reason = ExitReason::FoundStopped;
    let mut failures: u32 = 0;
    // Outlives each connection, so a reconnect cannot repeat a notice.
    let mut notices = OomNotices::default();
    loop {
        let Some(healthy) = watch_once(&store, &source, &mut notices, &mut cancel, sweep_reason, &on_change).await else {
            return;
        };
        sweep_reason = ExitReason::Exited;
        failures = if healthy { 1 } else { failures + 1 };
        unless_cancelled(&mut cancel, tokio::time::sleep(retry_delay(failures))).await;
        if *cancel.borrow() {
            return;
        }
    }
}

/// Start a watcher on `source` for the life of the app. One per host kind:
/// Docker's event stream, and (Task 6) the AWS task poll.
pub fn spawn(
    app: AppHandle,
    store: Arc<ProjectsStore>,
    source: ExitSource,
    cancel: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        let store_for_aws = store.clone();
        run(store, source, cancel, move |p, change| {
            let (reason, facts) = match change {
                Change::Stopped(reason, facts) => (reason, facts),
                Change::SurvivedOom { memory_limit } => {
                    log::warn!(
                        "Project '{}' ({}): a process in its container was killed for lack of memory (limit {:?}); the container is still running",
                        p.name,
                        p.id,
                        memory_limit
                    );
                    let notice = OomNotice { project_id: p.id.clone(), limit: memory_limit.map(memory_text) };
                    let _ = app.emit(OOM_NOTICE_EVENT, notice);
                    return;
                }
            };
            log::warn!(
                "Project '{}' ({}): its container stopped without the app asking ({:?}, {:?}) — marking Stopped",
                p.name,
                p.id,
                reason,
                facts
            );
            // Why ECS stopped it, read before the tunnel (and with it the
            // registry's record) goes.
            let kind = p
                .is_aws()
                .then(|| p.container_id.as_deref().and_then(crate::host::tunnels::stop_kind))
                .flatten();
            let mut shown = p.clone();
            // A task that never got going is an error, not a stop (P8).
            if let Some(StopKind::FailedToStart(_)) = kind {
                if store_for_aws.update_status(&p.id, ProjectStatus::Error).is_ok() {
                    shown.status = ProjectStatus::Error;
                }
            }
            // An AWS task that stopped: its tunnel leads nowhere now, and its
            // task ARN is history (the data's access point stays).
            if p.is_aws() {
                if let Some(a) = p.aws.as_ref() {
                    let _ = store_for_aws.set_aws_runtime(
                        &p.id,
                        None,
                        a.access_point_id.clone(),
                        a.task_definition_arn.clone(),
                        a.workspace_access_point_id.clone(),
                    );
                }
                let id = p.id.clone();
                if let Some(arn) = p.aws.as_ref().and_then(|a| a.task_arn.clone()) {
                    tauri::async_runtime::spawn(async move {
                        crate::host::tunnels::close_if_task(&id, &arn).await
                    });
                }
            }
            if let Some(store_p) = store_for_aws.get(&p.id) {
                shown = store_p;
            }
            let stop = kind.as_ref().map(StopNote::of).or_else(|| StopNote::of_docker(facts));
            let _ = app.emit(CONTAINER_EXITED_EVENT, ContainerExited { project: &shown, reason, stop });
        })
        .await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_back_off_to_a_minute_and_stay_there() {
        let secs: Vec<u64> = (1..=7).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(secs, vec![5, 10, 20, 40, 60, 60, 60]);
        assert_eq!(retry_delay(0), RETRY_MIN);
        assert_eq!(retry_delay(u32::MAX), RETRY_MAX);
    }

    #[test]
    fn the_event_says_why_so_the_ui_can_tell_news_from_housekeeping() {
        let p = Project::new("demo".to_string(), Vec::new());
        let v = serde_json::to_value(ContainerExited { project: &p, reason: ExitReason::Exited, stop: None })
            .unwrap();
        assert_eq!(v["reason"], "exited");
        assert_eq!(v["project"]["name"], "demo");
        assert!(v["stop"].is_null());
        let v = serde_json::to_value(ContainerExited {
            project: &p,
            reason: ExitReason::FoundStopped,
            stop: Some(StopNote::of(&StopKind::Spot)),
        })
        .unwrap();
        assert_eq!(v["reason"], "found_stopped");
        assert_eq!(v["stop"], serde_json::json!({ "kind": "spot", "message": "Spot interruption" }));
        assert_eq!(CONTAINER_EXITED_EVENT, "project-container-exited");
    }

    #[test]
    fn every_stop_kind_has_a_note_for_the_ui() {
        let cases = [
            (StopKind::Spot, "spot", Some("Spot interruption")),
            (StopKind::Idle, "idle", None),
            (StopKind::LifetimeCap, "lifetime", None),
            (StopKind::FailedToStart("CannotPull".into()), "failed", Some("CannotPull")),
            (StopKind::UserInitiated, "user", None),
            (StopKind::Exited(Some("OOM".into())), "exited", Some("OOM")),
            (StopKind::Exited(None), "exited", None),
        ];
        for (k, kind, message) in cases {
            let n = StopNote::of(&k);
            assert_eq!((n.kind, n.message.as_deref()), (kind, message), "{k:?}");
        }
    }

    #[test]
    fn memory_is_named_as_the_cause_only_when_the_exit_code_agrees() {
        let facts = |exit_code, oom_killed, memory_limit| ExitFacts { exit_code, oom_killed, memory_limit };
        let note = |f| StopNote::of_docker(&f).map(|n| (n.kind, n.message));
        let limit = Some(8 << 30);
        assert_eq!(note(facts(Some(137), true, limit)), Some(("oom", Some("8 GiB".to_string()))));
        assert_eq!(note(facts(Some(137), true, None)), Some(("oom", None)));
        // The container outlived the kill: `docker stop` hours later, or a clean exit.
        for code in [Some(0), Some(1), Some(143), None] {
            assert_eq!(note(facts(code, true, limit)).unwrap().0, "oom_earlier", "{code:?}");
        }
        // `docker kill` is a 137 as well.
        assert_eq!(note(facts(Some(137), false, limit)), None);
        assert_eq!(memory_text(32_439_795_712), "30.2 GiB");
        assert_eq!(memory_text(512 << 20), "512 MiB");
    }

    /// The shutdown path: a host call that never answers (a wedged daemon)
    /// must give way to cancellation at once, not hold teardown.
    #[tokio::test]
    async fn a_hung_docker_call_yields_to_cancellation() {
        let (tx, mut rx) = watch::channel(false);
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = tx.send(true);
        });
        let hung = std::future::pending::<()>();
        let out = tokio::time::timeout(Duration::from_secs(2), unless_cancelled(&mut rx, hung)).await;
        assert_eq!(out.expect("returned promptly"), None);
        canceller.await.unwrap();
        // Already cancelled: it does not even start the call.
        assert_eq!(unless_cancelled(&mut rx, async { 1 }).await, None);
    }

    /// The AWS source drives the same loop: it is "reachable" without a
    /// ping, polls its lookup every interval, and gives way to cancellation.
    /// No project is Running, so nothing is confirmed (and nothing reaches
    /// Docker or AWS).
    #[tokio::test(start_paused = true)]
    async fn an_aws_source_polls_its_lookup_until_cancelled() {
        use crate::host::watch::{AwsTaskLookup, AwsWatch, TaskGroup, WatchedTask};
        use futures_util::future::BoxFuture;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Lookup(AtomicUsize);
        impl AwsTaskLookup for Lookup {
            fn running_tasks(&self) -> Vec<WatchedTask> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Vec::new()
            }
            fn stopped<'a>(
                &'a self,
                _: &'a TaskGroup,
                _: &'a [String],
            ) -> BoxFuture<'a, Result<Vec<String>, String>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }

        let dir = std::env::temp_dir().join(format!("triple-c-watch-aws-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(ProjectsStore::over_file_for_test(dir.join("projects.json"), Vec::new()));
        let lookup = Arc::new(Lookup(AtomicUsize::new(0)));
        let source = ExitSource::Aws(AwsWatch::every(lookup.clone(), Duration::from_secs(15)));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let watcher = tokio::spawn(run(store, source, cancel_rx, |_, _| panic!("nothing stopped")));
        tokio::time::sleep(Duration::from_secs(46)).await;
        assert_eq!(lookup.0.load(Ordering::SeqCst), 3);
        let _ = cancel_tx.send(true);
        tokio::time::timeout(Duration::from_secs(1), watcher)
            .await
            .expect("stops at once")
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// End to end against a real daemon: a Running project whose container is
    /// killed from outside the app is flipped to Stopped and reported as a live
    /// exit; one found already stopped on the first look is reported as such;
    /// and one whose container is still up is left alone.
    #[tokio::test]
    #[ignore = "needs a Docker daemon; creates and removes throwaway containers"]
    async fn a_container_killed_outside_the_app_flips_its_project_to_stopped() {
        use std::process::Command;
        fn docker_cli(args: &[&str]) -> String {
            let out = Command::new("docker").args(args).output().expect("docker cli");
            assert!(out.status.success(), "docker {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let doomed = docker_cli(&["run", "-d", "--name", &format!("tc-watch-a-{tag}"), "alpine:3", "sleep", "300"]);
        let alive = docker_cli(&["run", "-d", "--name", &format!("tc-watch-b-{tag}"), "alpine:3", "sleep", "300"]);
        let already = docker_cli(&["create", "--name", &format!("tc-watch-c-{tag}"), "alpine:3", "true"]);

        let dir = std::env::temp_dir().join(format!("triple-c-watch-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let running = |name: &str, cid: &str| {
            let mut p = Project::new(name.to_string(), Vec::new());
            p.container_id = Some(cid.to_string());
            p.status = ProjectStatus::Running;
            p
        };
        let (a, b, c) = (running("a", &doomed), running("b", &alive), running("c", &already));
        let (a_id, b_id, c_id) = (a.id.clone(), b.id.clone(), c.id.clone());
        let store = Arc::new(ProjectsStore::over_file_for_test(dir.join("projects.json"), vec![a, b, c]));

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel::<(String, ExitReason)>();
        let watcher = tokio::spawn(run(store.clone(), ExitSource::Docker, cancel_rx, move |p, change| {
            if let Change::Stopped(why, _) = change {
                let _ = seen_tx.send((p.id.clone(), why));
            }
        }));
        let first = tokio::time::timeout(Duration::from_secs(10), seen_rx.recv()).await;
        // Subscribed by now (the sweep precedes it, and `since` overlaps);
        // kill from "outside".
        docker_cli(&["kill", &doomed]);
        let second = tokio::time::timeout(Duration::from_secs(15), seen_rx.recv()).await;

        let t0 = Instant::now();
        let _ = cancel_tx.send(true);
        let _ = watcher.await;
        let shutdown = t0.elapsed();
        let statuses: Vec<ProjectStatus> =
            [&a_id, &b_id, &c_id].iter().map(|id| store.get(id).unwrap().status).collect();
        docker_cli(&["rm", "-f", &doomed, &alive, &already]);
        std::fs::remove_dir_all(&dir).ok();

        assert_eq!(first.expect("sweep within 10s"), Some((c_id, ExitReason::FoundStopped)));
        assert_eq!(second.expect("die within 15s"), Some((a_id, ExitReason::Exited)));
        assert_eq!(statuses, vec![ProjectStatus::Stopped, ProjectStatus::Running, ProjectStatus::Stopped]);
        assert!(shutdown < Duration::from_secs(1), "stopped watching in {shutdown:?}");
    }

    #[test]
    fn the_oom_notice_names_the_project_and_its_limit() {
        let v = serde_json::to_value(OomNotice { project_id: "p1".into(), limit: Some(memory_text(8 << 30)) }).unwrap();
        assert_eq!(v, serde_json::json!({ "project_id": "p1", "limit": "8 GiB" }));
        assert_eq!(OOM_NOTICE_EVENT, "project-oom-notice");
    }

    /// Against a real daemon, with 64 MiB containers: one whose main process
    /// runs out of memory is only ever reported as stopped by it; one that
    /// loses many `docker exec` processes (which is what terminals are) gets a
    /// single notice; one that loses a child and exits normally a while later
    /// gets the notice, then the hedged exit.
    #[tokio::test]
    #[ignore = "needs a Docker daemon and TRIPLEC_LIMITS_TEST_IMAGE (default alpine:3); creates and removes throwaway containers"]
    async fn running_out_of_memory_is_reported_once_and_in_the_right_words() {
        use std::process::Command;
        let image = std::env::var("TRIPLEC_LIMITS_TEST_IMAGE").unwrap_or("alpine:3".into());
        let tag = uuid::Uuid::new_v4().simple().to_string();
        // `tail` buffers an endless line; the limits below stop it.
        let start = |n: &str, script: &str| {
            let name = format!("tc-limits-test-{n}-{tag}");
            let out = Command::new("docker")
                .args(["run", "-d", "--init", "--network", "none", "--name", &name])
                .args(["--memory", "64m", "--memory-swap", "64m", "--pids-limit", "64"])
                .args(["--entrypoint", "sh", &image, "-c", script])
                .output()
                .expect("docker cli");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let main = start("main", "sleep 4; exec tail /dev/zero");
        let child = start("child", "sleep 4; tail /dev/zero; sleep 8; exit 0");
        let execs = start("execs", "sleep 60");

        let dir = tempfile::tempdir().unwrap();
        let projects = [("main", &main), ("child", &child), ("execs", &execs)].map(|(name, cid)| {
            let mut p = Project::new(name.to_string(), Vec::new());
            p.container_id = Some(cid.to_string());
            p.status = ProjectStatus::Running;
            p
        });
        let store = ProjectsStore::over_file_for_test(dir.path().join("projects.json"), projects.to_vec());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watcher = tokio::spawn(run(Arc::new(store), ExitSource::Docker, cancel_rx, move |p, change| {
            let what = match change {
                Change::SurvivedOom { memory_limit } => ("notice", memory_limit.map(memory_text)),
                Change::Stopped(_, facts) => StopNote::of_docker(facts).map_or(("stopped", None), |n| (n.kind, n.message)),
            };
            let _ = tx.send((p.name.clone(), what));
        }));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let hogs = tokio::task::spawn_blocking({
            let execs = execs.clone();
            move || {
                for _ in 0..6 {
                    let _ = Command::new("docker").args(["exec", &execs, "tail", "/dev/zero"]).output();
                }
            }
        });
        // Past every script above and every notice it could cause.
        tokio::time::sleep(Duration::from_secs(18)).await;
        let _ = hogs.await;
        let _ = cancel_tx.send(true);
        let _ = watcher.await;
        let _ = Command::new("docker").args(["rm", "-f", &main, &child, &execs]).output();

        let mut seen = Vec::new();
        while let Ok(e) = rx.try_recv() {
            seen.push(e);
        }
        // Stable: keeps each project's own order.
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        let e = |name: &str, kind| (name.to_string(), (kind, Some("64 MiB".to_string())));
        assert_eq!(
            seen,
            vec![e("child", "notice"), e("child", "oom_earlier"), e("execs", "notice"), e("main", "oom")]
        );
    }
}
