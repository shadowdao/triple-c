//! Updates in their windows: who has a turn, who works, and who is put off.

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use triple_c_web::reports;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::{due, look, Failure};
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::kit::Stage;
use common::machine::{soon, until};
use common::managed::{done, is_waiting, until_it_waits};
use common::proxmox::How;
use common::snapshots::{entries, failed, run, to_the_end};
use common::updates::{
    asks_to_update, known, page, passes, plays, site, site_with, until_waits_for, updated,
    window_in, MINUTE,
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
            "Claude Code works without a terminal, such as on a scheduled task.",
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
    let found = begun(&site).await;
    assert_eq!(found[0].1["last"], true);
    assert_eq!(to_the_end(&site, system).await, done());
    assert!(!is_there(&site, terminal));
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    let now = known(&site, system).await;
    assert_eq!((now.put_off_since, now.terminals_ended), (None, Some(1)));
    site.finish().await;
}

#[tokio::test]
async fn ann_is_warned_a_day_before() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    // The window begins in 12 hours, and once each day.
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
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    assert!(known(&site, system).await.put_off_since.is_some());
    assert_eq!(begun(&site).await, []);

    a_night_passes(&site).await;
    site.setup.fake.tmux().kit.prepare_failed = None;
    plays(&site, &[&[Stage::Ended("dpkg", Some(1))]]);
    assert_eq!(begun(&site).await.len(), 1);
    failed(to_the_end(&site, system).await);
    let now = known(&site, system).await;
    assert_eq!(
        (now.put_off_since, now.failure),
        (None, Some(Failure::Dpkg))
    );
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
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
    // Or it was long ago.
    let set = "UPDATE system_updates SET facts = jsonb_set(facts, '{vm,waiting}', to_jsonb(1)),
                   failed_at = now() - interval '8 days'";
    run(&site, set).await;
    assert_eq!(begun(&site).await.len(), 1);
    site.finish().await;
}

#[tokio::test]
async fn none_begins_at_the_end() {
    let (site, system) = tonight().await;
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
    let last = TimeDelta::hours(7 * 24 - 4);
    for system in &systems[..3] {
        put_off_for(&site, *system, last).await;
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

/// Something is wrong with the updates or the platform, and nobody looks at night.
#[tokio::test]
async fn three_in_a_row_stop_the_windows() {
    let busy = MINUTE * 60;
    let (site, system) = site_with(|timing| timing.busy = busy).await;
    opens(&site).await;
    let row = || async {
        let query = "SELECT updates_lost, updates_stopped_at IS NOT NULL FROM platforms";
        let row: (i32, bool) = sqlx::query_as(query).fetch_one(site.pool()).await.unwrap();
        row
    };
    // One that comes back in between: those before do not count.
    run(&site, "UPDATE platforms SET updates_lost = 2").await;
    has_its_turn(&site, system).await;
    assert_eq!(row().await, (0, false));

    for (before, after) in [(1, (2, false)), (2, (3, true))] {
        let set = format!("UPDATE platforms SET updates_lost = {before}");
        run(&site, &set).await;
        a_night_passes(&site).await;
        {
            let mut tmux = site.setup.fake.tmux();
            tmux.kit.waits(1);
            tmux.kit.run = None;
        }
        run(&site, "UPDATE system_updates SET checked_at = NULL").await;
        window_in(&site, TimeDelta::hours(12)).await;
        opens(&site).await;
        plays(&site, &[&[Stage::Installing]]);
        assert_eq!(begun(&site).await.len(), 1);
        let worker = site.worker();
        until_waits_for(&site, system, "wait", "the installation").await;
        site.proxmox.fail_each("/qemu/", How::Refuse(500));
        passes(&site, system, 91).await;
        until_it_waits(&site, system, "back").await;
        passes(&site, system, 61).await;
        assert_eq!(
            failed(ended(site.pool(), system).await),
            Failure::NotBack.sentence()
        );
        worker.stop().await;
        site.proxmox.recover();
        assert_eq!(row().await, after);
    }
    a_night_passes(&site).await;
    assert_eq!(begun(&site).await, []);
    assert_eq!(page(&site, system).await["are_windows_stopped"], true);
    // Ann still can, and that lets nobody else go on.
    site.setup.fake.tmux().kit.run = None;
    plays(&site, &[]);
    assert_eq!(updated(&site, system).await, done());
    assert_eq!(row().await, (0, true));
    site.finish().await;
}
