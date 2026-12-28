//! Updates in their windows: who has a turn, who works, and who is put off.

use std::future::Future;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use triple_c_web::reports;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::{self, due, look, Failure};
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::kit::{Stage, Trouble};
use common::machine::{soon, until};
use common::managed::{asks, done, is_waiting, until_it_waits, Does};
use common::proxmox::How;
use common::snapshots::{entries, failed, run, to_the_end};
use common::updates::{
    asks_to_update, known, page, passes, plays, site, site_with, until_waits_for, updated,
    window_in, works_in_the_editor, MINUTE,
};

/// Ann's system with one update waiting, which is known. Everybody's window has been open
/// for half an hour, of two.
async fn tonight() -> (Site, SystemId) {
    let (site, system) = site().await;
    opens(&site).await;
    (site, system)
}

async fn opens(site: &Site) {
    look::once(site.state()).await.unwrap();
    window_in(site, TimeDelta::minutes(-30)).await;
}

/// Why each system is updated now, by its id.
async fn begun(site: &Site) -> Vec<(SystemId, Value)> {
    due::once(site.state()).await.unwrap();
    let query = "SELECT system_id, data -> 'why' FROM jobs
                 WHERE kind = 'update' AND state = 'waiting' ORDER BY system_id";
    let jobs = sqlx::query_as(query).fetch_all(site.pool());
    jobs.await.unwrap()
}

/// Its turn comes, and is tried to the end.
async fn has_its_turn(site: &Site, system: SystemId) {
    assert_eq!(begun(site).await.len(), 1);
    assert_eq!(to_the_end(site, system).await, done());
}

/// It was put off for the first time so long ago.
async fn put_off_for(site: &Site, system: SystemId, time: TimeDelta) {
    let query = "UPDATE system_updates SET put_off_since = now() - $2 WHERE system_id = $1";
    let query = sqlx::query(query).bind(system).bind(time);
    query.execute(site.pool()).await.unwrap();
}

/// Its owner was told a day ago that the turn which is open now is the last.
async fn was_told(site: &Site, system: SystemId) {
    let query = "UPDATE system_updates SET last_turn_from = now() - interval '30 minutes',
                     last_turn_until = now() + interval '90 minutes' WHERE system_id = $1";
    let query = sqlx::query(query).bind(system);
    query.execute(site.pool()).await.unwrap();
}

/// The jobs that there were are of another night.
async fn a_night_passes(site: &Site) {
    run(
        site,
        "UPDATE jobs SET created_at = created_at - interval '1 day'",
    )
    .await;
}

fn runs(site: &Site) -> usize {
    site.setup.fake.tmux().kit.count("run")
}

fn is_there(site: &Site, terminal: Uuid) -> bool {
    let tmux = site.setup.fake.tmux();
    tmux.sessions.contains_key(&terminal.to_string())
}

fn front(site: &Site, terminal: Uuid, front: &'static str) {
    let mut tmux = site.setup.fake.tmux();
    let session = tmux.sessions.get_mut(&terminal.to_string());
    session.unwrap().front = front;
}

#[tokio::test]
async fn a_system_is_updated_in_its_window() {
    let (site, system) = tonight().await;
    window_in(&site, TimeDelta::minutes(1)).await;
    assert_eq!(begun(&site).await, []);
    window_in(&site, TimeDelta::zero()).await;
    let found = begun(&site).await;
    assert_eq!(found.len(), 1);
    assert_eq!(
        (&found[0].1["of"], &found[0].1["last"]),
        (&json!("window"), &json!(false))
    );
    // Another look finds the same.
    assert_eq!(begun(&site).await, found);
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(runs(&site), 1);
    assert!(known(&site, system).await.updated_at.is_some());
    assert_eq!(begun(&site).await, []);
    // Nobody asked for it.
    let query = "SELECT actor_label FROM activity WHERE action = 'update_finished'";
    let by: Vec<String> = sqlx::query_scalar(query)
        .fetch_all(site.pool())
        .await
        .unwrap();
    assert_eq!(by, ["the service"]);
    assert!(entries(&site, "update_system").await.is_empty());
    site.finish().await;
}

#[tokio::test]
async fn the_worker_begins_by_itself() {
    let (site, system) = tonight().await;
    let stopping = CancellationToken::new();
    let worker = tokio::spawn(due::run(site.state().clone(), stopping.clone()));
    soon(async {
        while !is_waiting(&site, system).await {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    stopping.cancel();
    soon(worker).await.unwrap();
    site.finish().await;
}

#[tokio::test]
async fn it_is_put_off_and_nothing_is_changed() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    front(&site, terminal, "other");
    has_its_turn(&site, system).await;
    assert_eq!(runs(&site), 0);
    assert!(is_there(&site, terminal));
    let since = known(&site, system).await.put_off_since.unwrap();
    let shown = page(&site, system).await["put_off"].clone();
    // Ann sees which terminal it is, and nobody else does.
    assert_eq!(
        shown["because"],
        json!(["A program runs in the terminal \"work\"."])
    );
    assert_eq!(shown["is_soon"], false);
    let log = entries(&site, "update_finished").await;
    assert_eq!(log, [("ok".to_owned(), json!({ "put_off": true }))]);

    // Not a second time in the same turn, also if nobody works any more.
    front(&site, terminal, "shell");
    assert_eq!(begun(&site).await, []);
    // The next night. Since when it is put off stays.
    a_night_passes(&site).await;
    front(&site, terminal, "other");
    has_its_turn(&site, system).await;
    assert_eq!(known(&site, system).await.put_off_since, Some(since));
    // And once more, and nobody works.
    a_night_passes(&site).await;
    front(&site, terminal, "shell");
    has_its_turn(&site, system).await;
    assert_eq!(runs(&site), 1);
    assert_eq!(known(&site, system).await.put_off_since, None);
    assert_eq!(page(&site, system).await["put_off"], Value::Null);
    site.finish().await;
}

/// A tab that is open shows the terminal, and that is all.
#[tokio::test]
async fn an_open_tab_alone_does_not_count() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    {
        let mut tmux = site.setup.fake.tmux();
        let session = tmux.sessions.get_mut(&terminal.to_string()).unwrap();
        session.clients = 1;
    }
    has_its_turn(&site, system).await;
    assert_eq!(runs(&site), 1);
    assert_eq!(known(&site, system).await.terminals_ended, Some(1));
    site.finish().await;
}

/// It has no terminal, and 3 o'clock is its time.
#[tokio::test]
async fn a_scheduled_task_counts() {
    for (works, sentence) in [
        (
            json!(true),
            "Claude Code runs where this service cannot see whether it waits: in a \
             scheduled task or in a terminal of the editor.",
        ),
        (
            Value::Null,
            "The system did not say whether somebody works.",
        ),
    ] {
        let (site, system) = tonight().await;
        site.setup.fake.tmux().kit.facts["works"] = works.clone();
        assert_eq!(begun(&site).await.len(), 1);
        let worker = site.worker();
        if works.is_null() {
            // It may say it a moment later.
            until_waits_for(&site, system, "count", "who works").await;
            passes(&site, system, 2).await;
        }
        assert_eq!(ended(site.pool(), system).await, done());
        worker.stop().await;
        assert_eq!(runs(&site), 0);
        let shown = page(&site, system).await;
        assert_eq!(shown["put_off"]["because"], json!([sentence]));
        site.finish().await;
    }
}

#[tokio::test]
async fn an_editor_is_waited_for_and_so_is_a_claude_in_it() {
    for (works, sentence) in [
        (false, "The editor may have been open a short time ago."),
        (
            true,
            "Claude Code runs where this service cannot see whether it waits: in a \
             scheduled task or in a terminal of the editor.",
        ),
    ] {
        let (mut site, system) = tonight().await;
        works_in_the_editor(&mut site, system).await;
        site.setup.fake.tmux().kit.facts["works"] = works.into();
        assert_eq!(begun(&site).await.len(), 1);
        let worker = site.worker();
        if !works {
            until_waits_for(&site, system, "count", "who works").await;
            passes(&site, system, 2).await;
        }
        assert_eq!(ended(site.pool(), system).await, done());
        worker.stop().await;
        assert_eq!(runs(&site), 0);
        let because = page(&site, system).await["put_off"]["because"].clone();
        let because = because.as_array().unwrap();
        assert!(because.contains(&json!(sentence)), "{because:?}");
        site.finish().await;
    }
}

#[tokio::test]
async fn claude_code_that_waits_for_ann_counts() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    let asks = json!({ "status": "waiting", "waitingFor": "permission prompt" });
    site.setup.fake.add_agent(terminal, "build", asks);
    let looks = reports::run(site.state().clone(), site.state().stopping.clone());
    let looks = tokio::spawn(looks);
    has_its_turn(&site, system).await;
    let because = page(&site, system).await["put_off"]["because"].clone();
    assert_eq!(
        because,
        json!(["Claude Code waits for you in the terminal \"build\"."])
    );
    assert_eq!(runs(&site), 0);

    // One that waits for its next task was only left open.
    a_night_passes(&site).await;
    let (before, idle) = (site.setup.fake.tmux().looks.0, json!({ "status": "idle" }));
    site.setup.fake.says(terminal, idle);
    until(|| site.setup.fake.tmux().looks.0 >= before + 2).await;
    has_its_turn(&site, system).await;
    assert_eq!(runs(&site), 1);
    site.state().stopping.cancel();
    soon(looks).await.unwrap();
    site.finish().await;
}

/// The question who works gets no answer, or one without sense.
#[tokio::test]
async fn what_is_not_known_counts() {
    for answer in [(1, ""), (0, "what?\n")] {
        let (site, system) = tonight().await;
        site.setup.fake.tmux().at_work = Some((answer.0, answer.1.into()));
        assert_eq!(begun(&site).await.len(), 1);
        let worker = site.worker();
        until_waits_for(&site, system, "count", "who works").await;
        passes(&site, system, 2).await;
        assert_eq!(ended(site.pool(), system).await, done());
        worker.stop().await;
        assert_eq!(runs(&site), 0);
        assert!(known(&site, system).await.put_off_since.is_some());
        site.finish().await;
    }
}

/// Or a moment without an answer would cost a day.
#[tokio::test]
async fn it_asks_again_who_works() {
    let (site, system) = tonight().await;
    site.setup.fake.tmux().at_work = Some((1, String::new()));
    assert_eq!(begun(&site).await.len(), 1);
    let worker = site.worker();
    until_waits_for(&site, system, "count", "who works").await;
    site.setup.fake.tmux().at_work = None;
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(runs(&site), 1);
    site.finish().await;
}

/// The service was away between the two steps, and somebody has begun to work.
#[tokio::test]
async fn work_that_begins_in_between_is_noticed() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    front(&site, terminal, "other");
    assert_eq!(begun(&site).await.len(), 1);
    run(
        &site,
        "UPDATE jobs SET step = 'close' WHERE state = 'waiting'",
    )
    .await;
    assert_eq!(to_the_end(&site, system).await, done());
    assert!(is_there(&site, terminal));
    assert_eq!(runs(&site), 0);
    assert!(known(&site, system).await.put_off_since.is_some());
    site.finish().await;
}

#[tokio::test]
async fn after_seven_days_it_happens_anyway() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    front(&site, terminal, "other");
    // Tomorrow's window would be too late.
    put_off_for(&site, system, TimeDelta::hours(7 * 24 - 4)).await;
    was_told(&site, system).await;
    let found = begun(&site).await;
    assert_eq!(found[0].1["last"], true);
    assert_eq!(to_the_end(&site, system).await, done());
    assert!(!is_there(&site, terminal));
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    let now = known(&site, system).await;
    assert_eq!((now.put_off_since, now.terminals_ended), (None, Some(1)));
    // Nor is it told of one any more.
    assert_eq!((now.last_turn_from, now.last_turn_until), (None, None));
    site.finish().await;
}

#[tokio::test]
async fn ann_is_warned_a_day_before() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    // The window begins in less than a day, and once each day.
    window_in(&site, TimeDelta::minutes(23 * 60 + 30)).await;
    for (days, is_soon) in [(2, false), (5, false), (6, true)] {
        put_off_for(&site, system, TimeDelta::days(days)).await;
        let shown = page(&site, system).await;
        assert_eq!(shown["put_off"]["is_soon"], is_soon, "{days}");
        let next = &shown["next_window"];
        assert_eq!(shown["put_off"]["latest"] == *next, is_soon, "{days}");
    }
    assert_eq!(page(&site, system).await["window_from"], "everybody");
    site.finish().await;
}

/// Ann would like to put it off for ever, and moves her window or takes it away.
#[tokio::test]
async fn moving_the_window_moves_no_deadline() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    // 7 days were over 30 minutes ago.
    let time = TimeDelta::days(7) + TimeDelta::minutes(30);
    put_off_for(&site, system, time).await;
    was_told(&site, system).await;
    let own = "INSERT INTO update_windows (id, user_id, days, starts, minutes, zone)
               SELECT gen_random_uuid(), owner_id, 127,
                   ((now() + interval '20 hours') AT TIME ZONE 'UTC')::time, 60, 'UTC'
               FROM systems";
    run(&site, own).await;
    let found = begun(&site).await;
    assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(true)));
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
    run(
        &site,
        "DELETE FROM update_windows WHERE user_id IS NOT NULL",
    )
    .await;
    let found = begun(&site).await;
    assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(true)));
    site.finish().await;
}

/// Nobody has lost anything, so the next turn is the last again. If their terminals have
/// ended, they can put the next try off anew.
#[tokio::test]
async fn a_last_turn_that_fails() {
    let (site, system) = tonight().await;
    put_off_for(&site, system, TimeDelta::hours(7 * 24 - 4)).await;
    was_told(&site, system).await;
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    assert!(known(&site, system).await.put_off_since.is_some());
    assert_eq!(begun(&site).await, []);

    a_night_passes(&site).await;
    was_told(&site, system).await;
    site.setup.fake.tmux().kit.prepare_failed = None;
    plays(&site, &[&[Stage::Ended("dpkg", Some(1))]]);
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    let now = known(&site, system).await;
    assert_eq!(
        (now.put_off_since, now.failure),
        (None, Some(Failure::Dpkg))
    );
    assert_eq!((now.last_turn_from, now.last_turn_until), (None, None));
    site.finish().await;
}

/// Its terminals would end each night, for nothing.
#[tokio::test]
async fn what_cannot_be_installed_is_not_tried_each_night() {
    let (site, system) = tonight().await;
    plays(&site, &[&[Stage::Ended("dpkg", Some(1))]]);
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    a_night_passes(&site).await;
    assert_eq!(begun(&site).await, []);
    // There is another one.
    let set = "UPDATE system_updates SET facts =
                   jsonb_set(facts, '{vm,waiting}', to_jsonb(2))";
    run(&site, set).await;
    assert_eq!(begun(&site).await.len(), 1);
    // Or something that is installed waits for a restart.
    for old_runs in [true, false] {
        run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
        let set = format!(
            "UPDATE system_updates SET facts =
                 jsonb_set(facts, '{{vm,waiting}}', to_jsonb(1)) || '{{\"old_runs\": {old_runs}}}'"
        );
        run(&site, &set).await;
        assert_eq!(begun(&site).await.len(), usize::from(old_runs));
    }
    // Or it was long ago.
    let set = "UPDATE system_updates SET facts = jsonb_set(facts, '{vm,waiting}', to_jsonb(1)),
                   paused_at = now() - interval '8 days'";
    run(&site, set).await;
    assert_eq!(begun(&site).await.len(), 1);
    site.finish().await;
}

#[tokio::test]
async fn none_begins_at_the_end() {
    let (site, system) = tonight().await;
    was_started(&site, TimeDelta::hours(5)).await;
    // 15 minutes are left.
    window_in(&site, TimeDelta::minutes(-105)).await;
    assert_eq!(begun(&site).await, []);
    let no_turn_at = || async {
        let query = "SELECT no_turn_at FROM system_updates";
        let at: Option<DateTime<Utc>> = sqlx::query_scalar(query)
            .fetch_one(site.pool())
            .await
            .unwrap();
        at
    };
    let at = no_turn_at().await.expect("it had no turn");
    assert!((Utc::now() - at - TimeDelta::minutes(105)).abs() < TimeDelta::minutes(5));
    // The next night it has one.
    window_in(&site, TimeDelta::minutes(-95)).await;
    assert_eq!(begun(&site).await.len(), 1);
    assert_eq!(no_turn_at().await, None);
    // And its download took too long.
    let late = "UPDATE jobs SET data = jsonb_set(data, '{why,ends_at}',
                    to_jsonb(now() + interval '19 minutes'))";
    run(&site, late).await;
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(runs(&site), 0);
    assert!(no_turn_at().await.is_some());
    assert_eq!(known(&site, system).await.put_off_since, None);
    site.finish().await;
}

/// The service has started all systems so long ago.
async fn was_started(site: &Site, time: TimeDelta) {
    let query = "UPDATE jobs SET finished_at = now() - $1 WHERE kind <> 'update'";
    let query = sqlx::query(query).bind(time);
    query.execute(site.pool()).await.unwrap();
}

/// The window is long enough: it was off.
#[tokio::test]
async fn one_that_is_started_at_the_end_has_missed_no_turn() {
    let (site, _) = tonight().await;
    let missed = async |started: i64| {
        was_started(&site, TimeDelta::minutes(started)).await;
        assert_eq!(begun(&site).await, []);
        let query = "SELECT no_turn_at IS NOT NULL FROM system_updates";
        let missed = sqlx::query_scalar::<_, bool>(query).fetch_one(site.pool());
        missed.await.unwrap()
    };
    // 15 minutes are left. The last ones began 5 minutes ago.
    window_in(&site, TimeDelta::minutes(-105)).await;
    assert!(!missed(3).await);
    assert!(missed(7).await);
    site.finish().await;
}

#[tokio::test]
async fn a_window_while_the_service_was_away() {
    let (site, _) = tonight().await;
    window_in(&site, TimeDelta::hours(-3)).await;
    assert_eq!(begun(&site).await, []);
    site.finish().await;
}

/// Ten systems that have nothing in common but their platform.
#[tokio::test]
async fn the_last_ones_go_first_and_two_at_a_time() {
    let (site, first) = site().await;
    let room = "UPDATE platforms SET max_running_cores = 99, max_running_memory_mib = 999999";
    run(&site, room).await;
    let mut systems = vec![first];
    for number in 1..10 {
        systems.push(site.created(&format!("box{number}")).await);
    }
    until(|| site.state().hub.connected().len() == 10).await;
    site.setup.fake.tmux().kit.waits(1);
    opens(&site).await;
    // Or it is not about the order.
    let asked = "SELECT count(*) FROM system_updates WHERE facts IS NOT NULL";
    let asked = sqlx::query_scalar::<_, i64>(asked).fetch_one(site.pool());
    let connected = site.state().hub.connected().len();
    assert_eq!((asked.await.unwrap(), connected), (10, 10));
    let last = TimeDelta::hours(7 * 24 - 4);
    for system in &systems[..3] {
        put_off_for(&site, *system, last).await;
        was_told(&site, *system).await;
    }
    for system in &systems[3..5] {
        let query = "UPDATE system_updates SET no_turn_at = now() - interval '1 day'
                     WHERE system_id = $1";
        let query = sqlx::query(query).bind(system);
        query.execute(site.pool()).await.unwrap();
    }
    let sorted = |systems: &[SystemId]| {
        let mut systems = systems.to_vec();
        systems.sort_unstable_by_key(|system| system.0);
        systems
    };
    let now = || async {
        let found = begun(&site).await;
        found
            .into_iter()
            .map(|(system, _)| system)
            .collect::<Vec<_>>()
    };
    let are_over = "UPDATE jobs SET state = 'done', finished_at = now()
                    WHERE kind = 'update' AND state = 'waiting'";
    // Those whose last window it is, all three, and nobody else.
    assert_eq!(now().await, sorted(&systems[..3]));
    assert_eq!(now().await, sorted(&systems[..3]));
    run(&site, are_over).await;
    // Then those that had no turn, and then the rest.
    assert_eq!(now().await, sorted(&systems[3..5]));
    run(&site, are_over).await;
    let mut rest = Vec::new();
    for count in [2, 2, 1, 0] {
        let some = now().await;
        assert_eq!(some.len(), count);
        rest.extend(some);
        run(&site, are_over).await;
    }
    assert_eq!(sorted(&rest), sorted(&systems[5..]));

    // One of the others has begun: the last ones have five places more, and no other has.
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
    for system in &systems[..9] {
        put_off_for(&site, *system, last).await;
        was_told(&site, *system).await;
    }
    assert_eq!(now().await.len(), 7);
    site.finish().await;
}

#[tokio::test]
async fn some_systems_have_no_turn() {
    let (site, system) = tonight().await;
    for (change, back) in [
        (
            "UPDATE users SET blocked = true",
            "UPDATE users SET blocked = false",
        ),
        (
            "UPDATE machines SET restore_unfinished = true",
            "UPDATE machines SET restore_unfinished = false",
        ),
        (
            "UPDATE platforms SET updates_stopped_at = now()",
            "UPDATE platforms SET updates_stopped_at = NULL",
        ),
        (
            "UPDATE system_updates SET failure = 'no_docker', failed_at = now()",
            "UPDATE system_updates SET failure = NULL, failed_at = NULL",
        ),
        (
            "UPDATE system_updates SET facts = jsonb_set(facts, '{vm,waiting}', to_jsonb(0))",
            "UPDATE system_updates SET facts = jsonb_set(facts, '{vm,waiting}', to_jsonb(1))",
        ),
    ] {
        run(&site, change).await;
        assert_eq!(begun(&site).await, [], "{change}");
        run(&site, back).await;
    }
    // Ann was faster.
    asks_to_update(&site, system).await;
    assert_eq!(begun(&site).await[0].1["of"], "asked");
    site.finish().await;
}

/// What stops the windows, as the page says it.
async fn stopped_for(site: &Site, system: SystemId) -> Value {
    page(site, system).await["windows_stopped_for"].clone()
}

/// It is updated, and does not come back. `begins` asks for that.
async fn does_not_come_back<F: Future<Output = ()>>(
    site: &Site,
    system: SystemId,
    begins: impl FnOnce() -> F,
) {
    {
        let mut tmux = site.setup.fake.tmux();
        tmux.kit.waits(1);
        tmux.kit.run = None;
    }
    plays(site, &[&[Stage::Installing]]);
    begins().await;
    let worker = site.worker();
    until_waits_for(site, system, "wait", "the installation").await;
    site.proxmox.fail_each("/qemu/", How::Refuse(500));
    passes(site, system, 91).await;
    until_it_waits(site, system, "back").await;
    passes(site, system, 61).await;
    assert_eq!(
        failed(ended(site.pool(), system).await),
        Failure::NotBack.sentence()
    );
    worker.stop().await;
    site.proxmox.recover();
}

/// The same for some systems, each in a window of its own.
async fn are_lost_in_windows(site: &Site, systems: &[SystemId]) {
    for system in systems {
        a_night_passes(site).await;
        // Only this one has something to do, and what has failed before was long ago.
        let set = "UPDATE system_updates SET paused_at = paused_at - interval '8 days', facts =
                       jsonb_set(facts, '{vm,waiting}', to_jsonb((system_id = $1)::int))";
        let set = sqlx::query(set).bind(system);
        set.execute(site.pool()).await.unwrap();
        does_not_come_back(site, *system, async || {
            let found = begun(site).await;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].0, *system);
        })
        .await;
    }
}

/// Ann's systems, and some of these are somebody else's from now on.
async fn some(site: &Site, first: SystemId, count: usize) -> Vec<SystemId> {
    let room = "UPDATE platforms SET max_running_cores = 99, max_running_memory_mib = 999999";
    run(site, room).await;
    let mut systems = vec![first];
    for number in 1..count {
        systems.push(site.created(&format!("box{number}")).await);
    }
    until(|| site.state().hub.connected().len() == count).await;
    site.setup.fake.tmux().kit.waits(1);
    opens(site).await;
    systems
}

async fn belongs_to(site: &Site, system: SystemId, name: &'static str) -> Uuid {
    let user = common::add_user(site.pool(), name, false, &[]).await;
    let query = "UPDATE systems SET owner_id = $2, name = 'box' WHERE id = $1";
    let query = sqlx::query(query).bind(system).bind(user);
    query.execute(site.pool()).await.unwrap();
    user
}

/// Ann presses "Update now" in a system that is broken, or lies, again and again.
#[tokio::test]
async fn nobody_stops_the_windows_by_what_they_ask_for() {
    let (site, system) = site_with(|timing| timing.busy = MINUTE * 60).await;
    opens(&site).await;
    for _ in 0..4 {
        does_not_come_back(&site, system, || asks_to_update(&site, system)).await;
        assert_eq!(stopped_for(&site, system).await, Value::Null);
    }
    let lost = "SELECT count(lost_at) FROM system_updates";
    let lost = sqlx::query_scalar::<_, i64>(lost).fetch_one(site.pool());
    assert_eq!(lost.await.unwrap(), 0);
    site.finish().await;
}

/// Something is wrong with the updates or the platform, and nobody looks at night.
#[tokio::test]
async fn systems_of_three_people_stop_the_windows_of_a_platform() {
    let (site, first) = site_with(|timing| timing.busy = MINUTE * 60).await;
    let systems = some(&site, first, 4).await;
    let bob = belongs_to(&site, systems[2], "bob").await;
    belongs_to(&site, systems[3], "carl").await;
    // Two of Ann's count as one, and also the same one again.
    are_lost_in_windows(&site, &[systems[0], systems[1], systems[1], systems[2]]).await;
    assert_eq!(stopped_for(&site, first).await, Value::Null);
    are_lost_in_windows(&site, &systems[3..]).await;
    assert_eq!(stopped_for(&site, first).await, "everybody");
    a_night_passes(&site).await;
    let something = "UPDATE system_updates SET facts =
                         jsonb_set(facts, '{vm,waiting}', to_jsonb(1))";
    run(&site, something).await;
    assert_eq!(begun(&site).await, []);

    // Ann still can, and that lets nobody else go on.
    site.setup.fake.tmux().kit.run = None;
    plays(&site, &[]);
    assert_eq!(updated(&site, first).await, done());
    assert_eq!(stopped_for(&site, first).await, "everybody");
    let path = format!("/api/admin/platforms/{}/updates-go-on", site.platform);
    site.admin.send(Method::POST, &path, None).await;
    assert_eq!(stopped_for(&site, first).await, Value::Null);
    let bobs = updates::windows_stopped_for(site.pool(), site.platform, bob);
    assert_eq!(bobs.await.unwrap(), None);
    a_night_passes(&site).await;
    run(&site, something).await;
    assert_eq!(begun(&site).await.len(), 2);
    site.finish().await;
}

/// One that comes back in between: those before do not count.
#[tokio::test]
async fn one_that_comes_back_begins_the_count_anew() {
    let (site, first) = site_with(|timing| timing.busy = MINUTE * 60).await;
    let systems = some(&site, first, 4).await;
    belongs_to(&site, systems[1], "bob").await;
    belongs_to(&site, systems[2], "carl").await;
    belongs_to(&site, systems[3], "dora").await;
    are_lost_in_windows(&site, &systems[1..3]).await;
    a_night_passes(&site).await;
    let set = "UPDATE system_updates SET facts =
                   jsonb_set(facts, '{vm,waiting}', to_jsonb((system_id = $1)::int))";
    let set = sqlx::query(set).bind(first);
    set.execute(site.pool()).await.unwrap();
    {
        let mut tmux = site.setup.fake.tmux();
        tmux.kit.waits(1);
        tmux.kit.run = None;
    }
    plays(&site, &[]);
    has_its_turn(&site, first).await;
    are_lost_in_windows(&site, &systems[3..]).await;
    assert_eq!(stopped_for(&site, first).await, Value::Null);
    site.finish().await;
}

/// Where Ann is alone, too. Bob's go on.
#[tokio::test]
async fn three_systems_of_one_owner_stop_the_windows_for_theirs() {
    let (site, first) = site_with(|timing| timing.busy = MINUTE * 60).await;
    let systems = some(&site, first, 5).await;
    belongs_to(&site, systems[4], "bob").await;
    are_lost_in_windows(&site, &systems[..2]).await;
    assert_eq!(stopped_for(&site, first).await, Value::Null);
    let list = site.admin.get("/api/admin/updates").await.json();
    assert_eq!(list["platforms"][0]["stopped_for"], json!([]));
    are_lost_in_windows(&site, &systems[2..3]).await;
    assert_eq!(stopped_for(&site, first).await, "owner");
    let list = site.admin.get("/api/admin/updates").await.json();
    let platform = &list["platforms"][0];
    assert_eq!(
        (&platform["stopped_for"], &platform["stopped_at"]),
        (
            &json!([{ "id": site.setup.ann, "label": "ann@example.com" }]),
            &Value::Null
        )
    );
    a_night_passes(&site).await;
    let something = "UPDATE system_updates SET facts =
                         jsonb_set(facts, '{vm,waiting}', to_jsonb(1))";
    run(&site, something).await;
    let found = begun(&site).await;
    assert_eq!((found.len(), found[0].0), (1, systems[4]));
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;

    // Ann sees that it works, also in one that has repaired itself, where nothing is left to
    // install.
    for waiting in [0, 1] {
        {
            let mut tmux = site.setup.fake.tmux();
            tmux.kit.waits(waiting);
            tmux.kit.run = None;
        }
        plays(&site, &[]);
        let before = site.setup.fake.tmux().kit.installed;
        assert_eq!(updated(&site, systems[3]).await, done());
        let installed = site.setup.fake.tmux().kit.installed - before;
        assert_eq!(installed, waiting as usize);
        assert_eq!(stopped_for(&site, first).await, Value::Null);
        // And once more.
        let again = "UPDATE system_updates u SET lost_at = now() FROM systems s
                     WHERE s.id = u.system_id AND s.owner_id = $1";
        let again = sqlx::query(again).bind(site.setup.ann);
        again.execute(site.pool()).await.unwrap();
        assert_eq!(stopped_for(&site, first).await, "owner");
    }
    site.finish().await;
}

/// Its terminals would end each night, though nothing is wrong with them, or it would be
/// switched off.
#[tokio::test]
async fn what_fails_again_and_again_ends_no_terminals() {
    for (result, stayed, failure) in [
        ("workspace", None, Failure::Workspace),
        ("failed", None, Failure::Failed),
        ("no_restart", Some(0), Failure::NoRestart),
        ("", None, Failure::NotBack),
    ] {
        let (site, system) = site_with(|timing| timing.busy = MINUTE * 60).await;
        opens(&site).await;
        look::once(site.state()).await.unwrap();
        if failure == Failure::NotBack {
            are_lost_in_windows(&site, &[system]).await;
            asks(&site, Does::Start, system).await;
            assert_eq!(to_the_end(&site, system).await, done());
            until(|| site.state().hub.is_connected(system)).await;
        } else {
            plays(&site, &[&[Stage::Ended(result, stayed)]]);
            assert_eq!(begun(&site).await.len(), 1);
            to_the_end(&site, system).await;
        }
        // There is something to do, also something new.
        let more = "UPDATE system_updates SET facts =
                        jsonb_set(facts, '{vm,waiting}', to_jsonb(9))";
        run(&site, more).await;
        assert_eq!(known(&site, system).await.failure, Some(failure));
        // The page names the time at which it is tried again, and that this is a pause.
        for _ in 0..3 {
            a_night_passes(&site).await;
            assert_eq!(begun(&site).await, [], "{failure:?}");
        }
        let paused_at = known(&site, system).await.paused_at.unwrap();
        for shown in [
            page(&site, system).await,
            site.admin.get("/api/admin/updates").await.json()["systems"][0].clone(),
        ] {
            assert_eq!(shown["pause"]["unless_new"], false, "{failure:?}");
            let next = shown["next_window"].as_str().unwrap();
            let next = next.parse::<DateTime<Utc>>().unwrap() - paused_at;
            // The window is two hours long and began 25 minutes ago.
            let week = TimeDelta::days(7);
            assert!(
                next > week - TimeDelta::hours(2) && next <= week + TimeDelta::days(1),
                "{failure:?}: {next}"
            );
        }
        let long_ago = "UPDATE system_updates SET paused_at = now() - interval '8 days'";
        run(&site, long_ago).await;
        assert_eq!(page(&site, system).await["pause"], Value::Null);
        assert_eq!(begun(&site).await.len(), 1, "{failure:?}");
        site.finish().await;
    }
}

/// Other failures come and go in these days, and say nothing about the one that counts.
#[tokio::test]
async fn a_pause_outlives_other_failures_and_ends_with_an_update_that_works() {
    let (site, system) = tonight().await;
    plays(&site, &[&[Stage::Ended("failed", None)]]);
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    let paused_at = known(&site, system).await.paused_at;
    assert!(paused_at.is_some());

    // Docker is away when it is looked at, and there again the next time.
    site.setup.fake.tmux().kit.trouble = [("check", Trouble::Code(96))].into();
    for failure in [Some(Failure::NoDocker), None] {
        let long_ago = "UPDATE system_updates SET checked_at = now() - interval '2 days'";
        run(&site, long_ago).await;
        // It does not remember that it asked in vain a moment ago.
        let mut state = site.state().clone();
        state.looks = Default::default();
        look::once(&state).await.unwrap();
        assert_eq!(known(&site, system).await.failure, failure);
    }
    // Ann tries it, and there is no network.
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    failed(updated(&site, system).await);
    let now = known(&site, system).await;
    assert_eq!(
        (now.failure, now.paused_by, now.paused_at),
        (Some(Failure::NoNetwork), Some(Failure::Failed), paused_at)
    );
    // Then it is cut off, and the repair too, for which all terminals ended.
    let again = |site: &Site| {
        let mut tmux = site.setup.fake.tmux();
        tmux.kit.prepare_failed = None;
        tmux.kit.run = None;
    };
    again(&site);
    let cut_off: &[Stage] = &[Stage::Installing, Stage::Ended("cut_off", None)];
    plays(&site, &[cut_off, cut_off]);
    failed(updated(&site, system).await);
    let now = known(&site, system).await;
    assert_eq!(
        (now.failure, now.paused_by, now.paused_at),
        (Some(Failure::CutOff), Some(Failure::Failed), paused_at)
    );
    a_night_passes(&site).await;
    assert_eq!(begun(&site).await, []);

    again(&site);
    plays(&site, &[]);
    assert_eq!(updated(&site, system).await, done());
    let now = known(&site, system).await;
    assert_eq!(
        (now.failure, now.paused_by, now.paused_at),
        (None, None, None)
    );
    site.finish().await;
}

/// Somebody has installed it by hand, perhaps.
#[tokio::test]
async fn a_look_that_finds_nothing_left_ends_a_pause() {
    let (site, system) = tonight().await;
    plays(&site, &[&[Stage::Ended("failed", None)]]);
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    assert!(known(&site, system).await.paused_at.is_some());
    site.setup.fake.tmux().kit.waits(0);
    let long_ago = "UPDATE system_updates SET checked_at = now() - interval '2 days'";
    run(&site, long_ago).await;
    look::once(site.state()).await.unwrap();
    let now = known(&site, system).await;
    assert_eq!((now.paused_by, now.paused_at), (None, None));
    site.finish().await;
}

/// Or an admin reads the time of another system.
#[tokio::test]
async fn each_system_has_its_own_next_time_in_the_list() {
    let (site, first) = tonight().await;
    let systems = some(&site, first, 2).await;
    let pause =
        "UPDATE system_updates SET paused_by = 'failed', paused_at = now() WHERE system_id = $1";
    let pause = sqlx::query(pause).bind(systems[1]);
    let paused = pause.execute(site.pool()).await.unwrap();
    assert_eq!(paused.rows_affected(), 1);
    let shown = async |system: SystemId| {
        let list = site.admin.get("/api/admin/updates").await.json();
        let mut list = list["systems"].as_array().unwrap().iter();
        list.find(|one| one["id"] == json!(system.0))
            .unwrap()
            .clone()
    };
    let time = |one: &Value| {
        let time = one["next_window"].as_str().unwrap();
        time.parse::<DateTime<Utc>>().unwrap()
    };
    let (soon, later) = (shown(systems[0]).await, shown(systems[1]).await);
    assert!(time(&later) - time(&soon) >= TimeDelta::days(5));
    assert_eq!(soon["pause"], Value::Null);
    assert_eq!(later["pause"]["unless_new"], false);
    // As its owner reads it.
    for (system, shown) in systems.iter().zip([soon, later]) {
        let page = page(&site, *system).await;
        assert_eq!(page["pause"], shown["pause"]);
        assert_eq!(time(&page), time(&shown));
    }

    // Without a time there is nothing that pauses.
    run(&site, "DELETE FROM update_windows").await;
    for one in [shown(systems[1]).await, page(&site, systems[1]).await] {
        assert_eq!(
            (&one["next_window"], &one["pause"]),
            (&Value::Null, &Value::Null)
        );
    }
    site.finish().await;
}

/// The time that is said is one that is used: nothing begins in the last minutes of a turn.
#[tokio::test]
async fn the_next_turn_after_a_pause_can_be_used() {
    let (site, _) = tonight().await;
    let ann = site.setup.ann;
    let rules = updates::rules::of(site.pool(), &[ann]).await.unwrap();
    let now = updates::now(site.pool()).await.unwrap();
    let next = async |until: Option<DateTime<Utc>>| {
        let pause = until.map(|until| due::Pause {
            until,
            unless_new: false,
        });
        let next = due::next_turn(site.pool(), &rules[&ann], pause, now).await;
        next.unwrap().unwrap()
    };
    // One is open now, for 90 more minutes, and there is one each day.
    let tomorrow = next(None).await;
    assert!(tomorrow.starts_at > now);
    let open = next(Some(now + TimeDelta::minutes(5))).await;
    assert!(open.starts_at < now && open.ends_at > now, "{open:?}");
    let too_late = open.ends_at - TimeDelta::minutes(10);
    assert_eq!(next(Some(too_late)).await.starts_at, tomorrow.starts_at);
    site.finish().await;
}

/// Nothing was changed and nobody has lost anything, so there is no reason to wait a week.
#[tokio::test]
async fn a_download_that_fails_is_tried_the_next_night() {
    let (site, system) = tonight().await;
    site.setup.fake.tmux().kit.prepare_failed = Some("failed");
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    assert_eq!(known(&site, system).await.failure, Some(Failure::NotBegun));
    a_night_passes(&site).await;
    assert_eq!(begun(&site).await.len(), 1);
    site.finish().await;
}

/// Ann's own "Update now" says nothing about the systems of the others.
#[tokio::test]
async fn one_that_somebody_updated_themselves_does_not_begin_the_count_anew() {
    let (site, first) = site_with(|timing| timing.busy = MINUTE * 60).await;
    let systems = some(&site, first, 4).await;
    belongs_to(&site, systems[1], "bob").await;
    belongs_to(&site, systems[2], "carl").await;
    belongs_to(&site, systems[3], "dora").await;
    are_lost_in_windows(&site, &systems[1..3]).await;
    for waiting in [1, 0] {
        {
            let mut tmux = site.setup.fake.tmux();
            tmux.kit.waits(waiting);
            tmux.kit.run = None;
        }
        plays(&site, &[]);
        assert_eq!(updated(&site, first).await, done());
    }
    are_lost_in_windows(&site, &systems[3..]).await;
    assert_eq!(stopped_for(&site, first).await, "everybody");
    site.finish().await;
}

/// Before that the owner reads nothing of it, and may move the window.
#[tokio::test]
async fn a_last_turn_is_fixed_only_a_day_before() {
    let (site, system) = tonight().await;
    for (days, is_told) in [(5, false), (6, true)] {
        // It is each night, and the present one is not the last.
        put_off_for(&site, system, TimeDelta::days(days)).await;
        run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
        begun(&site).await;
        let known = known(&site, system).await;
        assert_eq!(known.last_turn_from.is_some(), is_told, "{days}");
    }
    site.finish().await;
}

/// It was put off, and then off for nine days. Now Ann has started it, and works.
#[tokio::test]
async fn whoever_comes_back_is_told_a_day_before() {
    let (site, system) = tonight().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    front(&site, terminal, "other");
    put_off_for(&site, system, TimeDelta::days(9)).await;
    let latest = async || {
        let shown = page(&site, system).await["put_off"].clone();
        let latest = shown["latest"].as_str().unwrap().parse::<DateTime<Utc>>();
        (latest.unwrap() - Utc::now(), shown["is_soon"] == true)
    };
    let (time, is_soon) = latest().await;
    assert!(is_soon && time > TimeDelta::hours(23), "{time}");
    // It has its turn, and that is not the last.
    let found = begun(&site).await;
    assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(false)));
    assert_eq!(to_the_end(&site, system).await, done());
    assert!(is_there(&site, terminal));

    // A day later it is the one that she was told of, whatever she does with her window.
    let shift = "UPDATE system_updates SET put_off_since = put_off_since - interval '1 day',
                     last_turn_from = last_turn_from - interval '1 day',
                     last_turn_until = last_turn_until - interval '1 day'";
    let told = "SELECT last_turn_from FROM system_updates";
    let told: Option<DateTime<Utc>> = sqlx::query_scalar(told)
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert!((told.unwrap() - Utc::now() - time).abs() < TimeDelta::minutes(1));
    run(&site, shift).await;
    a_night_passes(&site).await;
    let (time, _) = latest().await;
    assert!(time < TimeDelta::zero(), "{time}");
    let found = begun(&site).await;
    assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(true)));
    site.finish().await;
}

/// It was off for one night, in its last turn. That is no way to have another day each time.
#[tokio::test]
async fn whoever_was_told_lately_is_not_told_again() {
    for (days, last) in [(2, true), (5, false)] {
        let (site, system) = tonight().await;
        put_off_for(&site, system, TimeDelta::days(8)).await;
        let query = "UPDATE system_updates SET last_turn_from = now() - $1 - interval '2 hours',
                         last_turn_until = now() - $1";
        let query = sqlx::query(query).bind(TimeDelta::days(days));
        query.execute(site.pool()).await.unwrap();
        let found = begun(&site).await;
        assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(last)));
        site.finish().await;
    }
}

/// It was put off in the turn of today, and the last one, at another hour, is open too.
#[tokio::test]
async fn the_last_turn_comes_before_the_usual_one() {
    let (site, system) = tonight().await;
    put_off_for(&site, system, TimeDelta::days(7)).await;
    let tried = "INSERT INTO jobs (id, system_id, system_label, kind, state, data, actor_label,
                     created_at, finished_at)
                 SELECT gen_random_uuid(), id, name, 'update', 'done', '{}', 'a',
                     now() - interval '20 minutes', now() - interval '19 minutes' FROM systems";
    run(&site, tried).await;
    let last = "UPDATE system_updates SET last_turn_from = now() - interval '10 minutes',
                    last_turn_until = now() + interval '110 minutes'";
    run(&site, last).await;
    let found = begun(&site).await;
    assert_eq!((found.len(), &found[0].1["last"]), (1, &json!(true)));
    site.finish().await;
}

/// It is Bob's by the time that it is Ann's turn.
#[tokio::test]
async fn one_that_has_another_owner_by_now_waits_for_theirs() {
    let (site, system) = tonight().await;
    let bob = common::add_user(site.pool(), "bob", false, &[]).await;
    // It has read whose the systems are, and waits to read the windows.
    let mut held = site.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE update_windows IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let state = site.state().clone();
    let looks = tokio::spawn(async move { due::once(&state).await });
    soon(async {
        let waits = "SELECT EXISTS (SELECT FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
                         WHERE c.relname = 'update_windows' AND NOT l.granted
                             AND l.database = (SELECT oid FROM pg_database
                                               WHERE datname = current_database()))";
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(site.pool())
            .await
            .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    sqlx::query("UPDATE systems SET owner_id = $1 WHERE id = $2")
        .bind(bob)
        .bind(system)
        .execute(site.pool())
        .await
        .unwrap();
    held.commit().await.unwrap();
    soon(looks).await.unwrap().unwrap();
    assert!(!is_waiting(&site, system).await);
    // The next look knows it.
    assert_eq!(begun(&site).await.len(), 1);
    site.finish().await;
}

/// An admin has switched it off, also while a system looks for its updates.
#[tokio::test]
async fn without_a_window_nothing_is_installed_by_itself() {
    let (site, system) = tonight().await;
    assert_eq!(begun(&site).await.len(), 1);
    let path = "/api/admin/update-windows/everybody";
    let reply = site.admin.send(Method::DELETE, path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(runs(&site), 0);
    a_night_passes(&site).await;
    assert_eq!(begun(&site).await, []);
    // One that somebody has chosen for themselves does not switch it on.
    let own = "INSERT INTO update_windows (id, user_id, days, starts, minutes, zone)
               SELECT gen_random_uuid(), owner_id, 127,
                   ((now() - interval '30 minutes') AT TIME ZONE 'UTC')::time, 120, 'UTC'
               FROM systems";
    run(&site, own).await;
    assert_eq!(begun(&site).await, []);
    look::once(site.state()).await.unwrap();
    assert_eq!(updated(&site, system).await, done());
    assert_eq!(runs(&site), 1);
    site.finish().await;
}
