//! An admin declares all updates urgent: people are told, and after that nobody gets into a
//! system before they are there, until an admin lets them in.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::TimeDelta;
use serde_json::{json, Value};
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{self, Shut};
use triple_c_web::updates::{due, look, Failure};
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::kit::Stage;
use common::machine::{soon, until};
use common::managed::{asks, does, done, Does};
use common::proxmox::FIRST;
use common::snapshots::{entries, run};
use common::updates::{
    at_start, known, page, passes, plays, site, starts_again, until_shut, updated, window_in,
    works_in_the_editor, Doors,
};
use common::Reply;

const EMERGENCY: Option<Shut> = Some(Shut::Emergency);

async fn asks_for(site: &Site, body: Value) -> Reply {
    let path = "/api/admin/emergencies";
    site.admin.send(Method::POST, path, Some(body)).await
}

/// In 15 minutes, for everybody or for these.
async fn declares(site: &Site, systems: Option<&[SystemId]>) -> Uuid {
    let systems: Option<Vec<Uuid>> = systems.map(|all| all.iter().map(|one| one.0).collect());
    let body = json!({
        "reason": "A hole in the kernel", "systems": systems, "notice_minutes": 15,
    });
    let reply = asks_for(site, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

/// The notice is over.
async fn begins(site: &Site) {
    run(
        site,
        "UPDATE emergencies SET starts_at = clock_timestamp() WHERE ended_at IS NULL",
    )
    .await;
}

async fn admins(site: &Site) -> Value {
    let reply = site.admin.get("/api/admin/emergencies").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

/// What Ann is told.
async fn anns(site: &Site) -> Value {
    let reply = site.setup.ann().await.get("/api/emergencies").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

async fn tells(site: &Site, id: Uuid, what: &str) -> StatusCode {
    let path = format!("/api/admin/emergencies/{id}{what}");
    site.admin.send(Method::POST, &path, None).await.status
}

async fn tries(site: &Site, system: SystemId) -> i64 {
    let query = "SELECT count(*) FROM jobs WHERE system_id = $1 AND kind = 'update'
                     AND data -> 'why' ->> 'of' = 'emergency'";
    let count = sqlx::query_scalar(query)
        .bind(system)
        .fetch_one(site.pool());
    count.await.unwrap()
}

/// Until its update has been tried so often and to the end.
async fn until_tried(site: &Site, system: SystemId, times: i64) -> (String, Option<String>) {
    soon(async {
        while tries(site, system).await < times {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    ended(site.pool(), system).await
}

#[tokio::test]
async fn those_concerned_are_told_and_nothing_else_happens_yet() {
    let (site, system) = site().await;
    // Whose system is not updated by this service.
    let eve = common::add_user(site.pool(), "eve", false, &[]).await;
    common::enrol::add_system(site.pool(), eve, "by hand").await;
    declares(&site, None).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(tries(&site, system).await, 0);

    let told = anns(&site).await;
    let one = &told[0];
    assert_eq!(one["reason"], "A hole in the kernel");
    assert_eq!(one["has_begun"], false);
    assert_eq!(
        one["systems"],
        json!([{ "id": system.0, "name": "box", "state": "waits" }])
    );
    assert_eq!(told.as_array().unwrap().len(), 1);
    // Who has declared it is the admins' business.
    assert_eq!(one.as_object().unwrap().len(), 5);
    let eves = site.setup.client(eve).await.get("/api/emergencies").await;
    assert_eq!(eves.json(), json!([]));

    let all = admins(&site).await;
    assert_eq!(all["open"][0]["counts"], json!({ "waits": 1 }));
    assert_eq!(all["open"][0]["for_all"], true);
    let log = entries(&site, "declare_emergency").await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].1, json!({ "systems": null, "notice_minutes": 15 }));
    site.finish().await;
}

#[tokio::test]
async fn what_makes_no_sense_is_refused() {
    let (site, system) = site().await;
    let by_hand = common::enrol::add_system(site.pool(), site.setup.ann, "by hand").await;
    let long = "x".repeat(501);
    for (reason, systems, minutes, status) in [
        ("", json!(null), 15, StatusCode::BAD_REQUEST),
        ("  ", json!(null), 15, StatusCode::BAD_REQUEST),
        ("two\nlines", json!(null), 15, StatusCode::BAD_REQUEST),
        (&*long, json!(null), 15, StatusCode::BAD_REQUEST),
        ("why", json!(null), 4, StatusCode::BAD_REQUEST),
        ("why", json!(null), 1441, StatusCode::BAD_REQUEST),
        ("why", json!([]), 15, StatusCode::BAD_REQUEST),
        ("why", json!([by_hand.0]), 15, StatusCode::CONFLICT),
        (
            "why",
            json!([system.0, Uuid::new_v4()]),
            15,
            StatusCode::CONFLICT,
        ),
    ] {
        let body = json!({ "reason": reason, "systems": systems, "notice_minutes": minutes });
        let reply = asks_for(&site, body.clone()).await;
        assert_eq!(reply.status, status, "{body}: {}", reply.text());
    }
    // Whoever leaves out for whom it is has not said that it is for all.
    let without = json!({ "reason": "why", "notice_minutes": 15 });
    assert_eq!(
        asks_for(&site, without).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(admins(&site).await["open"], json!([]));
    for _ in 0..10 {
        declares(&site, Some(&[system, system])).await;
    }
    let body = json!({ "reason": "why", "systems": null, "notice_minutes": 15 });
    assert_eq!(asks_for(&site, body).await.status, StatusCode::CONFLICT);
    site.finish().await;
}

/// Whoever works then loses what is open: they were told.
#[tokio::test]
async fn when_it_begins_all_are_out_and_the_updates_are_installed() {
    let (site, system) = site().await;
    // Also if nobody has ever switched on that something happens by itself.
    run(&site, "DELETE FROM update_windows").await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    site.setup
        .fake
        .tmux()
        .sessions
        .get_mut(&terminal.to_string())
        .unwrap()
        .front = "claude";
    let ann = site.setup.ann().await;
    let attach = format!(
        "/api/systems/{}/terminals/{terminal}/attach?cols=80&rows=24",
        system.0
    );
    let mut browser = site.setup.open(&ann, &attach).await.unwrap();
    until(|| site.setup.fake.clients(terminal) == Some(1)).await;
    declares(&site, None).await;
    begins(&site).await;

    let _doors = Doors::of(&site);
    assert_eq!(browser.closed().await, 4423);
    until_shut(&site, system, EMERGENCY).await;
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;

    assert_eq!(until_tried(&site, system, 1).await, done());
    assert_eq!(tries(&site, system).await, 1);
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    // It was done in all, so it is over.
    until_over(&site).await;
    assert_eq!(anns(&site).await, json!([]));
    assert_eq!(
        admins(&site).await["over"][0]["reason"],
        "A hole in the kernel"
    );
    // And nobody has to wait again.
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 1);
    site.finish().await;
}

/// Nobody can be asked to end their work first: nobody gets in.
#[tokio::test]
async fn work_in_the_editor_does_not_hold_it_off() {
    let (mut site, system) = site().await;
    works_in_the_editor(&mut site, system).await;
    declares(&site, None).await;
    begins(&site).await;
    let _doors = Doors::of(&site);
    until_shut(&site, system, EMERGENCY).await;
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    assert_eq!(until_tried(&site, system, 1).await, done());
    assert_eq!(tries(&site, system).await, 1);
    until_over(&site).await;
    site.finish().await;
}

/// An admin helps, or it was a system's turn just before: that installs as well.
#[tokio::test]
async fn once_it_has_begun_no_update_waits_for_whoever_worked() {
    for by_admin in [true, false] {
        let (mut site, system) = site().await;
        works_in_the_editor(&mut site, system).await;
        look::once(site.state()).await.unwrap();
        window_in(&site, TimeDelta::minutes(-30)).await;
        declares(&site, None).await;
        if !by_admin {
            due::once(site.state()).await.unwrap();
        }
        begins(&site).await;
        if by_admin {
            let path = format!("/api/admin/systems/{}/update", system.0);
            let body = json!({ "even_if_in_use": false });
            let reply = site.admin.send(Method::POST, &path, Some(body)).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        }
        let worker = site.worker();
        assert_eq!(ended(site.pool(), system).await, done());
        worker.stop().await;
        assert_eq!(site.setup.fake.tmux().kit.installed, 1, "{by_admin}");
        assert_eq!(tries(&site, system).await, 0);
        site.finish().await;
    }
}

async fn until_over(site: &Site) {
    soon(async {
        while !admins(site).await["open"].as_array().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn one_that_is_off_is_done_when_it_starts() {
    let (site, system) = site().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    declares(&site, None).await;
    begins(&site).await;
    let doors = Doors::of(&site);
    let all = admins(&site).await;
    assert_eq!(all["open"][0]["counts"], json!({ "off": 1 }));
    // Nobody starts it.
    let worker = site.worker();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!site.proxmox.is_running(FIRST));
    worker.stop().await;
    // Or its update may begin while it is still started.
    drop(doors);
    assert_eq!(does(&site, Does::Start, system).await, done());
    until_shut(&site, system, EMERGENCY).await;
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until_shut(&site, system, None).await;
    worker.stop().await;
    until_over(&site).await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    site.finish().await;
}

/// The five minutes of a start are no way around it.
#[tokio::test]
async fn at_a_start_an_emergency_counts_more_than_the_five_minutes() {
    let (site, system) = site().await;
    at_start(&site, true).await;
    declares(&site, None).await;
    begins(&site).await;
    starts_again(&site, system).await;
    until_shut(&site, system, EMERGENCY).await;
    run(
        &site,
        "UPDATE system_updates SET waits_since = waits_since - interval '6 minutes'",
    )
    .await;
    door::once(site.state()).await.unwrap();
    door::once(site.state()).await.unwrap();
    assert!(site.state().hub.shut(system).is_some());
    site.finish().await;
}

#[tokio::test]
async fn one_that_fails_stays_closed_and_is_tried_again() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    declares(&site, None).await;
    begins(&site).await;
    let doors = Doors::of(&site);
    let worker = site.worker();
    let (state, _) = until_tried(&site, system, 1).await;
    assert_eq!(state, "failed");
    until_shut(&site, system, EMERGENCY).await;
    let shown = admins(&site).await["open"][0]["systems"][0].clone();
    assert_eq!(shown["state"], "locked");
    assert_eq!(shown["failure"], Failure::NoNetwork.sentence());
    // Not at once, and then again: after ten minutes, and later each hour.
    let ago = async |minutes: i32| {
        let query = "UPDATE jobs SET finished_at = clock_timestamp() - make_interval(mins => $1)
                     WHERE system_id = $2 AND kind = 'update'";
        let old = sqlx::query(query).bind(minutes).bind(system);
        old.execute(site.pool()).await.unwrap();
        // Nor has anybody started it since.
        run(
            &site,
            "UPDATE machines SET power_since = now() - interval '1 day'",
        )
        .await;
        door::once(site.state()).await.unwrap();
        tries(&site, system).await
    };
    run(
        &site,
        "UPDATE machines SET power_since = now() - interval '1 day'",
    )
    .await;
    assert_eq!(ago(9).await, 1);
    assert_eq!(ago(10).await, 2);
    until_tried(&site, system, 2).await;
    assert_eq!(ago(59).await, 2);
    assert_eq!(ago(60).await, 3);
    until_tried(&site, system, 3).await;
    until_shut(&site, system, EMERGENCY).await;
    // It works at last.
    site.setup.fake.tmux().kit.prepare_failed = None;
    ago(60).await;
    until_shut(&site, system, None).await;
    worker.stop().await;
    drop(doors);
    until_over_or_once(&site).await;
    site.finish().await;
}

async fn until_over_or_once(site: &Site) {
    door::once(site.state()).await.unwrap();
    until_over(site).await;
}

#[tokio::test]
async fn an_admin_lets_people_in_for_this_one_only() {
    let (site, system) = site().await;
    let first = declares(&site, Some(&[system])).await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert!(site.state().hub.shut(system).is_some());
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
    let let_in = format!("/systems/{}/let-in", system.0);
    assert_eq!(tells(&site, first, &let_in).await, StatusCode::NO_CONTENT);
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    let log = entries(&site, "let_people_in").await;
    assert_eq!(log[0].1, json!({ "emergency": "A hole in the kernel" }));
    // Twice makes no sense, and it is not done, so it goes on.
    assert_eq!(tells(&site, first, &let_in).await, StatusCode::CONFLICT);
    let all = admins(&site).await;
    assert_eq!(all["open"][0]["counts"], json!({ "let_in": 1 }));
    assert_eq!(tries(&site, system).await, 0);

    let second = declares(&site, None).await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert!(site.state().hub.shut(system).is_some());
    run(&site, "DELETE FROM jobs WHERE kind = 'update'").await;
    // An admin ends it for all.
    assert_eq!(tells(&site, second, "/end").await, StatusCode::NO_CONTENT);
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(tells(&site, second, "/end").await, StatusCode::NO_CONTENT);
    assert_eq!(entries(&site, "end_emergency").await.len(), 1);
    assert_eq!(tells(&site, second, &let_in).await, StatusCode::CONFLICT);
    assert_eq!(
        tells(&site, Uuid::new_v4(), "/end").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        tells(&site, Uuid::new_v4(), &let_in).await,
        StatusCode::NOT_FOUND
    );
    site.finish().await;
}

/// It has not begun to install yet, so it need not.
#[tokio::test]
async fn one_that_is_ended_stops_what_has_not_begun() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.prepare_takes = 1_000_000;
    let id = declares(&site, None).await;
    begins(&site).await;
    let _doors = Doors::of(&site);
    let worker = site.worker();
    soon(async {
        while tries(&site, system).await == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    until(|| site.setup.fake.tmux().kit.preparing > 1).await;
    assert_eq!(tells(&site, id, "/end").await, StatusCode::NO_CONTENT);
    // People get in at once, and the job sees it when it goes on.
    until_shut(&site, system, None).await;
    site.setup.fake.tmux().kit.preparing = 1;
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 0);
    site.finish().await;
}

#[tokio::test]
async fn only_those_that_were_named_are_concerned() {
    let (site, system) = site().await;
    let other = site.created("second").await;
    until(|| site.state().hub.is_connected(other)).await;
    declares(&site, Some(&[other])).await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert!(site.state().hub.shut(other).is_some());
    assert_eq!(
        (tries(&site, system).await, tries(&site, other).await),
        (0, 1)
    );
    let told = anns(&site).await;
    assert_eq!(told[0]["systems"].as_array().unwrap().len(), 1);
    site.finish().await;
}

/// Whether the system asked for new lists, and did not take what was downloaded before.
fn has_asked_anew(site: &Site) -> bool {
    let kit = &site.setup.fake.tmux().kit;
    let mut asked = kit.asked.iter();
    asked.any(|call| call.len() == 3 && call[0] == "prepare")
}

/// "Update now" during the notice, and nobody has to wait later.
#[tokio::test]
async fn whoever_updates_in_time_is_done() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    assert!(has_asked_anew(&site));
    assert_eq!(anns(&site).await[0]["systems"][0]["state"], "done");
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(tries(&site, system).await, 0);
    assert_eq!(anns(&site).await, json!([]));
    site.finish().await;
}

/// Its new disk comes from the old template.
#[tokio::test]
async fn one_that_was_done_and_is_rebuilt_is_to_do_again() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    let state = async || anns(&site).await[0]["systems"][0]["state"].clone();
    assert_eq!(state().await, "done");
    let reply = common::rebuild::ask(&site, system).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(common::snapshots::to_the_end(&site, system).await, done());
    assert_eq!(state().await, "waits");
    site.finish().await;
}

/// So that it takes the shorter time when it begins.
#[tokio::test]
async fn all_is_downloaded_during_the_notice() {
    let (site, system) = site().await;
    assert!(look::once(site.state()).await.is_ok());
    let before = known(&site, system).await.facts.unwrap().prepared_at;
    let id = declares(&site, None).await;
    // As if some time had passed since.
    run(
        &site,
        "UPDATE emergencies SET created_at = created_at + interval '2 seconds'",
    )
    .await;
    assert_eq!(look::due(site.state()).await.unwrap().len(), 1);
    tokio::time::sleep(Duration::from_millis(3100)).await;
    look::once(site.state()).await.unwrap();
    let after = known(&site, system).await.facts.unwrap().prepared_at;
    assert!(after > before, "{before:?} {after:?}");
    assert!(has_asked_anew(&site));
    assert_eq!(site.state().hub.shut(system), None);
    assert_eq!(site.setup.fake.tmux().kit.installed, 0);
    assert_eq!(look::due(site.state()).await.unwrap().len(), 0);
    assert_eq!(tells(&site, id, "/end").await, StatusCode::NO_CONTENT);
    site.finish().await;
}

/// What stays old may be what it is about.
#[tokio::test]
async fn one_with_something_on_hold_that_keeps_others_back_is_not_done() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    run(&site, "UPDATE emergency_systems SET done_at = NULL").await;
    {
        let vm = &mut site.setup.fake.tmux().kit.facts["vm"];
        vm["held"] = 1.into();
        vm["kept_back"] = 1.into();
    }
    assert_eq!(updated(&site, system).await, done());
    assert_ne!(anns(&site).await[0]["systems"][0]["state"], "done");
    // Nothing has failed, so this is all that says why it stays closed.
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    let one = admins(&site).await["open"][0]["systems"][0].clone();
    assert_eq!(
        (&one["is_held_up"], &one["failure"]),
        (&json!(true), &Value::Null)
    );
    let page = page(&site, system).await;
    assert_eq!(page["is_held_up"], true);
    assert_eq!(page["is_up_to_date"], false);
    let all = site.admin.get("/api/admin/updates").await.json();
    assert_eq!(all["systems"][0]["is_held_up"], true);
    assert_eq!(all["sums"]["up_to_date"], 0);
    assert_eq!(common::snapshots::to_the_end(&site, system).await, done());
    // Something that is only held is in nobody's way, and is no reason.
    site.setup.fake.tmux().kit.facts["vm"]["kept_back"] = 0.into();
    assert_eq!(updated(&site, system).await, done());
    let page = common::updates::page(&site, system).await;
    assert_eq!(
        (&page["is_held_up"], &page["is_up_to_date"]),
        (&json!(false), &json!(true))
    );
    site.finish().await;
}

/// Compares the doors a few times, as while something goes on. It goes on afterwards.
async fn stays_open(site: &Site) {
    for _ in 0..3 {
        door::once(site.state()).await.unwrap();
    }
    let open = admins(site).await["open"].clone();
    assert_eq!(open.as_array().unwrap().len(), 1, "it is over");
}

/// It ends once this system has its updates, and nobody was in before.
async fn ends_with(site: &Site, system: SystemId) {
    let installed = site.setup.fake.tmux().kit.installed;
    let doors = Doors::of(site);
    let worker = site.worker();
    // One that is about to have another disk is open until then.
    until(|| site.setup.fake.tmux().kit.installed == installed + 1).await;
    until_shut(site, system, None).await;
    until_over(site).await;
    worker.stop().await;
    drop(doors);
    // Nobody has ended it, and that is written down.
    let ended = entries(site, "end_emergency").await;
    assert_eq!(ended, [("ok".into(), json!({ "by_itself": true }))]);
}

#[tokio::test]
async fn it_goes_on_while_a_system_is_made() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    let second = site.create("second").await;
    begins(&site).await;
    stays_open(&site).await;
    let shown = admins(&site).await["open"][0]["counts"].clone();
    assert_eq!(shown, json!({ "done": 1, "being_made": 1 }));
    site.setup.fake.tmux().kit.waits(1);
    ends_with(&site, second).await;
    site.finish().await;
}

#[tokio::test]
async fn it_goes_on_while_a_system_that_was_done_is_rebuilt() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    let reply = common::rebuild::ask(&site, system).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    begins(&site).await;
    stays_open(&site).await;
    let shown = admins(&site).await["open"][0]["counts"].clone();
    assert_eq!(shown, json!({ "being_made": 1 }));
    site.setup.fake.tmux().kit.waits(1);
    ends_with(&site, system).await;
    site.finish().await;
}

#[tokio::test]
async fn it_goes_on_while_a_system_that_was_done_goes_back_to_a_snapshot() {
    let (site, system) = site().await;
    let snapshot = common::snapshots::taken(&site, system).await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    common::snapshots::asks_to_go_back(&site, system, snapshot).await;
    begins(&site).await;
    stays_open(&site).await;
    let shown = admins(&site).await["open"][0]["counts"].clone();
    assert_eq!(shown, json!({ "being_made": 1 }));
    site.setup.fake.tmux().kit.waits(1);
    ends_with(&site, system).await;
    site.finish().await;
}

/// Its disks may be of two moments, and what it had before says nothing about them.
#[tokio::test]
async fn one_that_is_half_way_back_is_not_done() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    run(&site, "UPDATE machines SET restore_unfinished = true").await;
    begins(&site).await;
    stays_open(&site).await;
    assert_eq!(anns(&site).await[0]["systems"][0]["state"], "half_way_back");
    let shown = admins(&site).await["open"][0]["counts"].clone();
    assert_eq!(shown, json!({ "half_way_back": 1 }));
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    // It is never updated like that, whoever asks.
    assert_eq!(tries(&site, system).await, 0);
    let path = format!("/api/systems/{}/update", system.0);
    let hers = site.setup.ann().await.send(Method::POST, &path, None).await;
    assert_eq!(hers.status, StatusCode::CONFLICT);
    site.finish().await;
}

/// What came out before an emergency was declared may not have been what it is about. A few
/// minutes do not count, since the system asks for nothing anew in them.
#[tokio::test]
async fn lists_from_before_it_was_declared_are_not_enough() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.waits(0);
    look::once(site.state()).await.unwrap();
    for (minutes, state) in [(6, "waits"), (4, "done")] {
        let id = declares(&site, None).await;
        // As if the system had asked so long before, and nothing newer had come since.
        let later = "UPDATE emergencies SET created_at = created_at + make_interval(mins => $1)
                     WHERE ended_at IS NULL";
        let later = sqlx::query(later).bind(minutes).execute(site.pool());
        assert_eq!(later.await.unwrap().rows_affected(), 1);
        look::once(site.state()).await.unwrap();
        let checked = known(&site, system).await;
        assert_eq!(checked.facts.unwrap().sum(|one| one.waiting), Some(0));
        let shown = anns(&site).await[0]["systems"][0]["state"].clone();
        assert_eq!(shown, state, "{minutes} minutes");
        assert_eq!(tells(&site, id, "/end").await, StatusCode::NO_CONTENT);
    }
    site.finish().await;
}

/// Somebody has started it, perhaps to help.
#[tokio::test]
async fn one_that_was_started_since_is_tried_again_at_once() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.prepare_failed = Some("no_network");
    declares(&site, None).await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    let ended = common::snapshots::to_the_end(&site, system).await;
    assert_eq!(ended.0, "failed");
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 1);
    starts_again(&site, system).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 2);
    site.finish().await;
}

/// What has just failed is not run again at once, whatever it was run for.
#[tokio::test]
async fn after_a_start_that_failed_it_waits_as_long() {
    let (site, system) = site().await;
    at_start(&site, true).await;
    declares(&site, None).await;
    starts_again(&site, system).await;
    plays(&site, &[&[Stage::Ended("failed", None)]]);
    door::once(site.state()).await.unwrap();
    let ended = common::snapshots::to_the_end(&site, system).await;
    assert_eq!(ended.0, "failed");
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    assert_eq!(tries(&site, system).await, 0);
    let ago = "UPDATE jobs SET finished_at = clock_timestamp() - interval '10 minutes'";
    let on = "UPDATE machines SET power_since = now() - interval '1 day'";
    // An admin need not wait for that.
    let path = format!("/api/admin/systems/{}/update", system.0);
    let body = Some(json!({ "even_if_in_use": true }));
    let reply = site.admin.send(Method::POST, &path, body).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    run(&site, "DELETE FROM jobs WHERE state = 'waiting'").await;
    run(&site, ago).await;
    run(&site, on).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 1);
    site.finish().await;
}

#[tokio::test]
async fn after_first_updates_that_failed_it_waits_as_long() {
    let (site, system) = site().await;
    declares(&site, None).await;
    begins(&site).await;
    plays(&site, &[&[Stage::Ended("failed", None)]]);
    common::rebuild::asks(&site, system).await;
    let ended = common::snapshots::to_the_end(&site, system).await;
    assert_eq!(ended, done());
    assert_eq!(known(&site, system).await.failure, Some(Failure::Failed));
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    assert_eq!(tries(&site, system).await, 0);
    run(
        &site,
        "UPDATE system_updates SET failed_at = failed_at - interval '10 minutes'",
    )
    .await;
    run(
        &site,
        "UPDATE jobs SET created_at = created_at - interval '20 minutes'",
    )
    .await;
    run(
        &site,
        "UPDATE machines SET power_since = now() - interval '1 day'",
    )
    .await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 1);
    site.finish().await;
}

/// The five minutes of a start do not count for it, so it is not begun as one.
#[tokio::test]
async fn a_start_in_an_emergency_has_one_update() {
    let (site, system) = site().await;
    at_start(&site, true).await;
    declares(&site, None).await;
    begins(&site).await;
    starts_again(&site, system).await;
    plays(&site, &[&[Stage::Ended("failed", None)]]);
    let doors = Doors::of(&site);
    let worker = site.worker();
    let (state, _) = until_tried(&site, system, 1).await;
    assert_eq!(state, "failed");
    worker.stop().await;
    drop(doors);
    run(
        &site,
        "UPDATE machines SET power_since = now() - interval '1 day'",
    )
    .await;
    door::once(site.state()).await.unwrap();
    let all = "SELECT count(*) FROM jobs WHERE kind = 'update'";
    let all = sqlx::query_scalar::<_, i64>(all).fetch_one(site.pool());
    assert_eq!(all.await.unwrap(), 1);
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    site.finish().await;
}

/// The systems of people who are not let in anyway, and those of others, connected by hand.
#[tokio::test]
async fn blocked_people_do_not_keep_it_open() {
    let (site, system) = site().await;
    declares(&site, None).await;
    run(
        &site,
        "UPDATE users SET blocked = true WHERE id IN (SELECT owner_id FROM systems)",
    )
    .await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 0);
    assert_eq!(admins(&site).await["open"], json!([]));
    site.finish().await;
}

/// One that is made meanwhile has old packages too, and a rebuilt one has them again.
#[tokio::test]
async fn new_ones_are_concerned_too() {
    let (site, system) = site().await;
    declares(&site, None).await;
    assert_eq!(updated(&site, system).await, done());
    // So that it goes on.
    let off = "INSERT INTO emergencies (id, reason, for_all, created_label, starts_at)
               VALUES (gen_random_uuid(), 'another', true, 'boss', now() + interval '1 hour')";
    run(&site, off).await;
    begins(&site).await;
    assert_eq!(updated(&site, system).await, done());
    site.setup.fake.tmux().kit.waits(1);
    let before = site.setup.fake.tmux().kit.installed;
    let second = site.create("second").await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), second).await, done());
    assert_eq!(site.setup.fake.tmux().kit.installed, before + 1);
    assert_eq!(tries(&site, second).await, 0);
    let _doors = Doors::of(&site);
    until_shut(&site, second, None).await;
    worker.stop().await;
    site.finish().await;
}

/// It never comes back while an update of the emergency is being installed: nothing about
/// that is different, and it is said.
#[tokio::test]
async fn what_an_emergency_has_begun_ends_like_any_update() {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Installing]]);
    let id = declares(&site, None).await;
    begins(&site).await;
    let _doors = Doors::of(&site);
    let worker = site.worker();
    until(|| site.setup.fake.tmux().kit.installed == 1).await;
    assert_eq!(anns(&site).await[0]["systems"][0]["state"], "updating");
    // To end it does not end what is being installed, and nobody gets in before.
    assert_eq!(tells(&site, id, "/end").await, StatusCode::NO_CONTENT);
    door::once(site.state()).await.unwrap();
    assert_eq!(site.state().hub.shut(system), Some(Shut::Update));
    passes(&site, system, 1).await;
    common::updates::goes_to(&site, Stage::Ended("ok", Some(0)));
    until_shut(&site, system, None).await;
    worker.stop().await;
    asks(&site, Does::Stop, system).await;
    site.finish().await;
}

#[tokio::test]
async fn at_most_eight_of_a_platform_are_updated_together() {
    let (site, system) = site().await;
    let waits = "WITH more AS (
            INSERT INTO systems (id, owner_id, name)
            SELECT gen_random_uuid(), owner_id, 'more ' || n FROM systems, generate_series(1, 8) n
            RETURNING id
        ), machines AS (
            INSERT INTO machines SELECT (jsonb_populate_record(m, jsonb_build_object(
                'system_id', more.id, 'vmid', 9100 + row_number() OVER (), 'address', NULL,
                'os_volume', NULL, 'data_volume', NULL, 'mac', NULL))).*
            FROM machines m, more RETURNING system_id
        ) INSERT INTO jobs (id, system_id, kind, step, data, system_label, actor_label)
          SELECT gen_random_uuid(), system_id, 'update', 'look',
                 '{\"why\": {\"of\": \"emergency\"}}', 'x', 'x' FROM machines";
    run(&site, waits).await;
    declares(&site, None).await;
    begins(&site).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 0);
    // It is closed all the same.
    assert_eq!(site.state().hub.shut(system), EMERGENCY);
    let over = "UPDATE jobs SET state = 'done', finished_at = now() WHERE id IN
                    (SELECT id FROM jobs WHERE state = 'waiting' LIMIT 1)";
    run(&site, over).await;
    door::once(site.state()).await.unwrap();
    assert_eq!(tries(&site, system).await, 1);
    site.finish().await;
}
