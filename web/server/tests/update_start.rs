//! A system that was off is updated before anybody gets in, once an admin has switched that
//! on. And whatever happens then, people get in again.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{self, Shut};
use triple_c_web::updates::{look, Failure};

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::kit::Stage;
use common::machine::until;
use common::managed::{asks, does, done, Does};
use common::proxmox::FIRST;
use common::snapshots::{failed, run, taken};
use common::updates::{
    at_start, goes_to, known, page, plays, quick, site, starts_again, switched, until_shut,
    until_waits_for, works_in_the_editor, Doors,
};

const START: Option<Shut> = Some(Shut::Start);

/// Switched on for all, with a system that was not updated yet.
async fn on() -> (Site, SystemId) {
    let (site, system) = site().await;
    at_start(&site, true).await;
    (site, system)
}

async fn updates_of(site: &Site, system: SystemId) -> Vec<(String, Option<String>, Value)> {
    let query = "SELECT state, error, data -> 'why' FROM jobs
                 WHERE system_id = $1 AND kind = 'update' ORDER BY created_at";
    let jobs = sqlx::query_as(query).bind(system).fetch_all(site.pool());
    jobs.await.unwrap()
}

/// Waits until its update has begun, as those that wait look at the last job.
async fn until_asked(site: &Site, system: SystemId) {
    common::machine::soon(async {
        while updates_of(site, system).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

/// As if it had connected so many seconds ago.
async fn waited(site: &Site, system: SystemId, seconds: i32) {
    let query = "UPDATE system_updates SET waits_since = waits_since - make_interval(secs => $2)
                 WHERE system_id = $1 AND waits_since IS NOT NULL";
    let done = sqlx::query(query).bind(system).bind(f64::from(seconds));
    assert_eq!(done.execute(site.pool()).await.unwrap().rows_affected(), 1);
}

async fn notes(site: &Site, system: SystemId) -> (bool, bool, bool) {
    let query = "SELECT off_since IS NOT NULL, waits_since IS NOT NULL, try_again_at IS NOT NULL
                 FROM system_updates WHERE system_id = $1";
    let row = sqlx::query_as(query).bind(system).fetch_one(site.pool());
    row.await.unwrap()
}

#[tokio::test]
async fn a_system_that_was_off_is_updated_before_anybody_gets_in() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    assert_eq!(site.state().hub.shut(system), START);
    let terminals = format!("/api/systems/{}/terminals", system.0);
    let ann = site.setup.ann().await;
    let refused = ann.get(&terminals).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.json()["error"], Shut::Start.sentence());

    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;

    let updates = updates_of(&site, system).await;
    assert_eq!(updates, [("done".into(), None, json!({ "of": "start" }))]);
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    assert!(known(&site, system).await.updated_at.is_some());
    assert_eq!(notes(&site, system).await, (false, false, false));
    assert_eq!(ann.get(&terminals).await.status, StatusCode::OK);
    site.finish().await;
}

/// It has ended with the VM, whatever is remembered of it.
#[tokio::test]
async fn an_editor_from_before_does_not_hold_off_a_start() {
    let (mut site, system) = on().await;
    works_in_the_editor(&mut site, system).await;
    starts_again(&site, system).await;
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    let updates = updates_of(&site, system).await;
    assert_eq!(updates, [("done".into(), None, json!({ "of": "start" }))]);
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    site.finish().await;
}

/// The version that brings it changes nothing for anybody.
#[tokio::test]
async fn nothing_waits_before_an_admin_has_switched_it_on() {
    let (site, system) = site().await;
    at_start(&site, false).await;
    starts_again(&site, system).await;
    until_shut(&site, system, None).await;
    // Nor later, for a start that was before.
    at_start(&site, true).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    run(&site, "DELETE FROM update_windows").await;
    starts_again(&site, system).await;
    until_shut(&site, system, None).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(updates_of(&site, system).await, []);
    site.finish().await;
}

#[tokio::test]
async fn one_that_was_updated_less_than_a_day_ago_is_open_at_once() {
    let (site, system) = on().await;
    let of = "INSERT INTO system_updates (system_id, updated_at)
              SELECT id, now() - interval '23 hours' FROM systems";
    run(&site, of).await;
    starts_again(&site, system).await;
    until_shut(&site, system, None).await;
    assert_eq!(notes(&site, system).await, (false, false, false));
    run(
        &site,
        "UPDATE system_updates SET updated_at = now() - interval '25 hours'",
    )
    .await;
    starts_again(&site, system).await;
    until_shut(&site, system, START).await;
    site.finish().await;
}

/// At the platform, by whoever, or from inside.
#[tokio::test]
async fn however_it_was_switched_off_and_on() {
    let (site, system) = on().await;
    site.proxmox.power_off(FIRST);
    until(|| !site.state().hub.is_connected(system)).await;
    triple_c_web::reconcile::once(site.state()).await;
    assert_eq!(notes(&site, system).await, (true, false, false));
    asks(&site, Does::Start, system).await;
    let worker = site.worker();
    until_shut(&site, system, START).await;
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn a_lost_connection_is_no_start() {
    let (site, system) = on().await;
    site.inside.lock().unwrap().is_cut_off = true;
    until(|| !site.state().hub.is_connected(system)).await;
    site.inside.lock().unwrap().is_cut_off = false;
    until_shut(&site, system, None).await;
    site.finish().await;
}

/// Somebody works in it already, so it has not just started, whatever is noted.
#[tokio::test]
async fn terminals_are_never_ended_by_a_start() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    site.setup.fake.add(uuid::Uuid::new_v4());
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.asked, Vec::<Vec<String>>::new());
    let terminals = format!("/api/systems/{}/terminals", system.0);
    let there = site.setup.ann().await.get(&terminals).await.json();
    assert_eq!(there.as_array().unwrap().len(), 1);
    site.finish().await;
}

/// Also if nobody can say anything, at each place where it waits.
#[tokio::test]
async fn not_begun_in_five_minutes_people_get_in_with_a_warning() {
    for (step, failure) in [("look", Failure::NoAnswer), ("prepare", Failure::NoNetwork)] {
        let (site, system) = on().await;
        starts_again(&site, system).await;
        {
            let kit = &mut site.setup.fake.tmux().kit;
            match step {
                "look" => kit.is_silent = true,
                _ => kit.prepare_takes = 1_000_000,
            }
        }
        let _doors = Doors::of(&site);
        let worker = site.worker();
        until_asked(&site, system).await;
        common::restore::until_step(&site, system, step).await;
        assert_eq!(site.state().hub.shut(system), START, "{step}");
        waited(&site, system, 290).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(site.state().hub.shut(system), START, "{step}");
        waited(&site, system, 10).await;
        until_shut(&site, system, None).await;
        worker.stop().await;
        let ended = ended(site.pool(), system).await;
        assert_eq!(failed(ended), failure.sentence(), "{step}");
        assert_eq!(known(&site, system).await.failure, Some(failure), "{step}");
        assert_eq!(
            page(&site, system).await["failure"]["text"],
            failure.sentence()
        );
        // Nothing begins afterwards.
        assert_eq!(site.setup.fake.tmux().kit.count("run"), 0, "{step}");
        assert_eq!(notes(&site, system).await, (false, false, true), "{step}");
        site.finish().await;
    }
}

/// The run is told when its time is over, and called off after that.
#[tokio::test]
async fn a_run_gets_what_is_left_of_the_five_minutes() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    waited(&site, system, 200).await;
    plays(&site, &[&[Stage::Waiting]]);
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_asked(&site, system).await;
    until_waits_for(&site, system, "wait", "the beginning").await;
    let left: u64 = {
        let kit = &site.setup.fake.tmux().kit;
        let run = kit.asked.iter().find(|call| call[0] == "run").unwrap();
        run[3].parse::<u64>().unwrap() - 5000
    };
    assert!((60..=105).contains(&left), "{left}");
    common::jobs::age(site.pool(), system, Duration::from_secs(left + 31)).await;
    until_shut(&site, system, None).await;
    worker.stop().await;
    let ended = ended(site.pool(), system).await;
    assert_eq!(failed(ended), Failure::NotBegun.sentence());
    assert_eq!(site.setup.fake.tmux().kit.installed, 0);
    site.finish().await;
}

/// Nobody may interrupt what is being installed, however long that takes.
#[tokio::test]
async fn one_that_has_begun_is_finished_first() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    plays(&site, &[&[Stage::Installing]]);
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_asked(&site, system).await;
    until_waits_for(&site, system, "wait", "the installation").await;
    waited(&site, system, 20 * 60).await;
    door::once(site.state()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(site.state().hub.shut(system).is_some());
    assert_eq!(page(&site, system).await["job"]["step"], "installing");
    goes_to(&site, Stage::Ended("ok", Some(0)));
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(switched(&site).0, 1);
    site.finish().await;
}

/// Something else is done with the system first, for longer than people wait.
#[tokio::test]
async fn another_job_keeps_nobody_out_for_long() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    common::snapshots::asks_to_take(&site, system).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), START);
    waited(&site, system, 301).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(updates_of(&site, system).await, []);
    assert_eq!(known(&site, system).await.failure, Some(Failure::NotBegun));
    site.finish().await;
}

/// That one ends while the doors are compared with the database.
#[tokio::test]
async fn a_start_has_one_update_and_no_second_one() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    assert_eq!(notes(&site, system).await, (true, true, false));
    let mut hold = site.pool().begin().await.unwrap();
    let holder = common::process_id(&mut hold).await;
    let lock = sqlx::query("LOCK TABLE jobs IN ACCESS EXCLUSIVE MODE");
    lock.execute(&mut *hold).await.unwrap();
    let state = site.state().clone();
    let once = tokio::spawn(async move { door::once(&state).await });
    // It has seen that the system waits, and asks for its job.
    common::wait_for_blocked(site.pool(), holder, 1).await;
    let is_over = "UPDATE system_updates SET off_since = NULL, waits_since = NULL";
    sqlx::query(is_over).execute(&mut *hold).await.unwrap();
    hold.commit().await.unwrap();
    once.await.unwrap().unwrap();
    assert_eq!(updates_of(&site, system).await, []);
    assert_eq!(site.state().hub.shut(system), None);
    site.finish().await;
}

/// Whoever waits need not any more.
#[tokio::test]
async fn switched_off_meanwhile_people_get_in() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    let reply = site
        .admin
        .send(Method::DELETE, "/api/admin/update-windows/everybody", None);
    assert_eq!(reply.await.status, StatusCode::NO_CONTENT);
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(updates_of(&site, system).await, []);
    site.finish().await;
}

/// The next connection finds it as it was.
#[tokio::test]
async fn after_a_restart_of_the_service_it_is_as_before() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    site.state().hub.disconnect_system(system);
    until_shut(&site, system, START).await;
    assert_eq!(notes(&site, system).await, (true, true, false));
    site.finish().await;
}

/// Only the download is tried again, and nobody notices it.
#[tokio::test]
async fn later_all_is_downloaded_while_people_work() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(known(&site, system).await.failure, Some(Failure::NoNetwork));
    let due = || async { look::due(site.state()).await.unwrap().len() };
    assert_eq!(due().await, 0);
    run(&site, "UPDATE system_updates SET try_again_at = now()").await;
    assert_eq!(due().await, 1);
    // It fails again, and then it works.
    look::once(site.state()).await.unwrap();
    assert_eq!(due().await, 0);
    assert_eq!(notes(&site, system).await, (false, false, true));
    site.setup.fake.tmux().kit.prepare_failed = None;
    run(&site, "UPDATE system_updates SET try_again_at = now()").await;
    let mut state = site.state().clone();
    state.looks = Default::default();
    look::once(&state).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(notes(&site, system).await, (false, false, false));
    let shown = page(&site, system).await;
    assert_eq!(shown["failure"], Value::Null);
    assert_eq!(shown["is_downloaded"], true);
    assert_eq!(site.setup.fake.tmux().kit.installed, 0);
    site.finish().await;
}

/// Before the owner's script runs in it. If that fails, the system is there all the same.
#[tokio::test]
async fn a_new_system_is_updated_first() {
    for script in [Stage::Ended("ok", Some(0)), Stage::Ended("failed", None)] {
        let (mut site, _) = on().await;
        site.setup.state.update_timing = quick();
        site.setup.fake.tmux().kit.waits(1);
        // It goes on installing until the test has looked.
        plays(&site, &[&[Stage::Installing]]);
        let _doors = Doors::of(&site);
        let system = site.create("second").await;
        let worker = site.worker();
        until_waits_for(&site, system, "wait", "the installation").await;
        assert!(site.state().hub.shut(system).is_some());
        goes_to(&site, script);
        assert_eq!(ended(site.pool(), system).await, done());
        until_shut(&site, system, None).await;
        worker.stop().await;
        assert_eq!(site.setup.fake.tmux().kit.installed, 1);
        let is_good = script == Stage::Ended("ok", Some(0));
        let failure = known(&site, system).await.failure;
        assert_eq!(failure.is_none(), is_good, "{failure:?}");
        assert_eq!(updates_of(&site, system).await, []);
        site.finish().await;
    }
}

#[tokio::test]
async fn a_rebuilt_system_is_updated_first() {
    let (site, system) = on().await;
    run(
        &site,
        "INSERT INTO system_updates (system_id, updated_at) SELECT id, now() FROM systems",
    )
    .await;
    let _doors = Doors::of(&site);
    common::rebuild::asks(&site, system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    let updated = known(&site, system).await.updated_at.unwrap();
    assert!(Utc::now() - updated < chrono::TimeDelta::minutes(5));
    site.finish().await;
}

#[tokio::test]
async fn after_going_back_to_a_snapshot_it_is_updated_first() {
    let (site, system) = on().await;
    run(
        &site,
        "INSERT INTO system_updates (system_id, updated_at) SELECT id, now() FROM systems",
    )
    .await;
    let id = taken(&site, system).await;
    assert_eq!(
        common::snapshots::goes_back(&site, system, id).await,
        done()
    );
    until_shut(&site, system, START).await;
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(updates_of(&site, system).await.len(), 1);
    site.finish().await;
}

/// It stops in the middle of it, and starts later.
#[tokio::test]
async fn one_that_is_stopped_while_people_wait_begins_anew() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    waited(&site, system, 100).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(notes(&site, system).await, (true, false, false));
    site.finish().await;
}

/// Before its new machine counts as the system's, or people would be in for a moment.
#[tokio::test]
async fn a_rebuilt_system_is_never_open_before_its_updates() {
    let (site, system) = on().await;
    common::rebuild::asks(&site, system).await;
    site.setup.fake.tmux().kit.prepare_takes = 1_000_000;
    let worker = site.worker();
    until_waits_for(&site, system, "prepare", "the download").await;
    // Nothing compares the doors here.
    until(|| site.state().hub.is_connected(system)).await;
    assert_eq!(site.state().hub.shut(system), START);
    worker.stop().await;
    site.finish().await;
}

/// So many of a platform are looked at together. The others wait, and are let in in time.
#[tokio::test]
async fn at_most_five_of_a_platform_start_with_their_updates_together() {
    let (site, system) = on().await;
    starts_again(&site, system).await;
    let begun = |count: i32| {
        let others = "WITH others AS (
                INSERT INTO systems (id, owner_id, name)
                    SELECT gen_random_uuid(), s.owner_id, 'x' || n
                    FROM systems s, generate_series(1, $1) n WHERE s.id = $2 RETURNING id
            ), theirs AS (
                INSERT INTO machines (system_id, platform_id, cores, memory_mib, data_gib, image,
                                      data_ready, wanted)
                    SELECT o.id, m.platform_id, 1, 1024, 10, 'x', true, 'running'
                    FROM others o, machines m WHERE m.system_id = $2 RETURNING system_id
            ) INSERT INTO jobs (id, system_id, kind, step, data, system_label, actor_label)
              SELECT gen_random_uuid(), system_id, 'update', 'look',
                     '{\"why\": {\"of\": \"start\"}}', 'x', 'x' FROM theirs";
        let others = sqlx::query(others).bind(count).bind(system);
        others.execute(site.pool())
    };
    begun(5).await.unwrap();
    door::once(site.state()).await.unwrap();
    assert_eq!(updates_of(&site, system).await, []);
    assert_eq!(site.state().hub.shut(system), START);
    let over = "UPDATE jobs SET state = 'done', finished_at = now() WHERE id =
                (SELECT id FROM jobs WHERE state = 'waiting' LIMIT 1)";
    run(&site, over).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(updates_of(&site, system).await.len(), 1);
    site.finish().await;
}

/// Its door is decided on before anybody else may move it.
#[tokio::test]
async fn a_start_is_never_open_right_after_it_has_connected() {
    let (site, system) = on().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let mut hold = site.pool().begin().await.unwrap();
    let holder = common::process_id(&mut hold).await;
    let lock = sqlx::query("LOCK TABLE update_windows IN ACCESS EXCLUSIVE MODE");
    lock.execute(&mut *hold).await.unwrap();
    asks(&site, Does::Start, system).await;
    let worker = site.worker();
    // It is asked whether systems wait at a start.
    common::wait_for_blocked(site.pool(), holder, 1).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), Some(Shut::Unknown));
    hold.commit().await.unwrap();
    until_shut(&site, system, START).await;
    worker.stop().await;
    site.finish().await;
}
