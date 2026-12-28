//! Systems with updates, and what comes of them.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::TimeDelta;
use serde_json::Value;
use triple_c_web::machines::MachineTiming;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::{self, Known, UpdateTiming};

use super::creation::Site;
use super::jobs::age;
use super::kit::Stage;
use super::machine::{soon, until};
use super::managed::is_waiting;
use super::snapshots::{to_the_end, Ended};
use super::{Client, Reply};

pub const MINUTE: Duration = Duration::from_secs(60);

/// Asks again at once, and long enough for a busy machine.
pub fn quick() -> UpdateTiming {
    UpdateTiming {
        every: Duration::from_millis(20),
        again: Duration::from_millis(1),
        answer: Duration::from_secs(60),
        prepare: Duration::from_secs(60),
        // Of ports: what they did before this is not known, so it would count.
        lately: Duration::ZERO,
        editor_lately: Duration::ZERO,
        doors: Duration::from_millis(20),
        start: UpdateTiming::default().start,
    }
}

/// Ann's system, connected, with one update waiting.
pub async fn site() -> (Site, SystemId) {
    site_with(|_| {}).await
}

pub async fn site_with(timing: impl FnOnce(&mut MachineTiming)) -> (Site, SystemId) {
    let mut site = Site::with(|_| {}, timing).await;
    site.setup.state.update_timing = quick();
    let system = site.created("box").await;
    until(|| site.state().hub.is_connected(system)).await;
    site.setup.fake.tmux().kit.waits(1);
    // Nobody's window begins soon, whatever time it is.
    window_in(&site, TimeDelta::hours(12)).await;
    (site, system)
}

/// The window for everybody begins so long from now, and there is none before that.
pub async fn window_in(site: &Site, time: TimeDelta) {
    let query = "INSERT INTO update_windows (id, days, starts, minutes, zone)
                 VALUES (gen_random_uuid(), 127, ((now() + $1) AT TIME ZONE 'UTC')::time, 120, 'UTC')
                 ON CONFLICT ((true)) WHERE user_id IS NULL AND oidc_group IS NULL
                 DO UPDATE SET starts = excluded.starts";
    sqlx::query(query)
        .bind(time)
        .execute(site.pool())
        .await
        .unwrap();
}

pub async fn known(site: &Site, system: SystemId) -> Known {
    let known = updates::known(site.pool(), system).await.unwrap();
    known.expect("nobody has asked it")
}

pub async fn update_as(client: &Client, system: SystemId) -> Reply {
    let path = format!("/api/systems/{}/update", system.0);
    client.send(Method::POST, &path, None).await
}

/// Ann asks for it, and nobody has begun it.
pub async fn asks_to_update(site: &Site, system: SystemId) {
    let reply = update_as(&site.setup.ann().await, system).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
}

pub async fn updated(site: &Site, system: SystemId) -> Ended {
    asks_to_update(site, system).await;
    to_the_end(site, system).await
}

/// What Ann is shown of the updates.
pub async fn page(site: &Site, system: SystemId) -> Value {
    let path = format!("/api/systems/{}/updates", system.0);
    let reply = site.setup.ann().await.get(&path).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

/// The next runs go like this.
pub fn plays(site: &Site, scripts: &[&[Stage]]) {
    let scripts = scripts.iter().map(|script| script.to_vec());
    site.setup.fake.tmux().kit.scripts = scripts.collect();
}

/// The present run is from now on there.
pub fn goes_to(site: &Site, stage: Stage) {
    let run = &mut site.setup.fake.tmux().kit.run;
    let (_, _, script) = run.as_mut().expect("there is no run");
    script.push_back(stage);
}

/// Waits until the job is at this step and waits for `what`.
pub async fn until_waits_for(site: &Site, system: SystemId, step: &str, what: &str) {
    let key = format!("waits for {what}");
    soon(async {
        loop {
            let waits: Option<bool> = sqlx::query_scalar(
                "SELECT step = $2 AND coalesce(data -> $3 <> 'null', false) FROM jobs
                 WHERE system_id = $1 AND state = 'waiting'",
            )
            .bind(system)
            .bind(step)
            .bind(&key)
            .fetch_optional(site.pool())
            .await
            .unwrap();
            match waits {
                Some(true) => return,
                Some(false) => tokio::time::sleep(Duration::from_millis(2)).await,
                None => panic!("the job is over"),
            }
        }
    })
    .await;
}

/// Waits until the job does not wait for `what` any more.
pub async fn until_waits_no_more_for(site: &Site, system: SystemId, what: &str) {
    let key = format!("waits for {what}");
    soon(async {
        loop {
            let waits: bool = sqlx::query_scalar(
                "SELECT coalesce(data -> $2 <> 'null', false) FROM jobs
                 WHERE system_id = $1 AND state = 'waiting'",
            )
            .bind(system)
            .bind(&key)
            .fetch_one(site.pool())
            .await
            .unwrap();
            if !waits {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

/// The job goes on for some looks, and is not over.
pub async fn stays_a_while(site: &Site, system: SystemId, step: &str) {
    let asked = || site.setup.fake.tmux().kit.asked.len();
    let before = asked();
    until(|| asked() >= before + 10).await;
    assert!(is_waiting(site, system).await);
    assert_eq!(site.place(system).await.0, step);
}

/// So much time passes for the job.
pub async fn passes(site: &Site, system: SystemId, minutes: u32) {
    age(site.pool(), system, MINUTE * minutes).await;
}

/// How often the VM was turned off and on.
pub fn switched(site: &Site) -> (usize, usize) {
    let changes = site.proxmox.changes();
    let count = |end: &str| {
        let calls = changes.iter().map(|call| call.split(' ').nth(1).unwrap());
        calls.filter(|path| path.ends_with(end)).count()
    };
    let off = count("/status/stop") + count("/status/shutdown");
    // The first one is its creation's.
    (off, count("/status/start") - 1)
}

/// Whether a system that was off is updated before anybody gets in.
pub async fn at_start(site: &Site, is_on: bool) {
    let query = "UPDATE update_windows SET at_start = $1 WHERE user_id IS NULL";
    let done = sqlx::query(query).bind(is_on).execute(site.pool()).await;
    assert_eq!(done.unwrap().rows_affected(), 1);
}

/// What moves the doors, until it is dropped.
pub struct Doors(tokio::task::JoinHandle<()>);

impl Doors {
    pub fn of(site: &Site) -> Doors {
        let state = site.state().clone();
        let stopping = state.stopping.clone();
        Doors(tokio::spawn(updates::door::run(state, stopping)))
    }
}

impl Drop for Doors {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Ann stops it and starts it, and it has connected again.
pub async fn starts_again(site: &Site, system: SystemId) {
    use super::managed::{does, done, Does};
    assert_eq!(does(site, Does::Stop, system).await, done());
    assert!(!site.state().hub.is_connected(system));
    assert_eq!(does(site, Does::Start, system).await, done());
    until(|| site.state().hub.is_connected(system)).await;
}

/// Waits until its door stands like this.
pub async fn until_shut(site: &Site, system: SystemId, why: Option<updates::door::Shut>) {
    let hub = &site.state().hub;
    until(|| hub.is_connected(system) && hub.shut(system) == why).await;
}

/// The editor may have been open a short time ago, and a Claude Code runs in one of its
/// terminals.
pub async fn works_in_the_editor(site: &mut Site, system: SystemId) {
    let timing = &mut site.setup.state.update_timing;
    timing.editor_lately = UpdateTiming::default().editor_lately;
    site.setup.fake.tmux().kit.facts["works"] = true.into();
    sqlx::query(
        "INSERT INTO ports (id, name, system_id, owner_id, port, kind)
         SELECT gen_random_uuid(), repeat('a', 26), id, owner_id, 27901, 'editor'
         FROM systems WHERE id = $1",
    )
    .bind(system)
    .execute(site.pool())
    .await
    .unwrap();
}
