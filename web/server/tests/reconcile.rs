//! What the database says of machines follows what Proxmox says, and the
//! systems of blocked users are stopped.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::machine::{soon, until};
use common::managed::*;
use common::ports::{add_used_port, count};
use common::proxmox::{How, FIRST, POOL, STORAGE};
use common::{add_user, process_id, wait_for_blocked, Client};

async fn power(site: &Site, system: SystemId) -> (Wanted, Option<Power>) {
    let row = site.row(system).await;
    (row.wanted, row.power)
}

const RUNS: (Wanted, Option<Power>) = (Wanted::Running, Some(Power::Running));
const IS_OFF: (Wanted, Option<Power>) = (Wanted::Stopped, Some(Power::Stopped));

/// What an admin is shown of a platform.
async fn platform_named(site: &Site, name: &str) -> Value {
    let reply = site.admin.get("/api/platforms").await;
    assert_eq!(reply.status, StatusCode::OK);
    let all = reply.json();
    let mut all = all.as_array().unwrap().iter();
    all.find(|platform| platform["name"] == name)
        .unwrap()
        .clone()
}

async fn platform(site: &Site) -> Value {
    platform_named(site, "Home").await
}

#[tokio::test]
async fn poweroff_inside_shows_as_stopped_and_frees_the_quota() {
    let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
    let system = site.created("box").await;
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    let ann = site.setup.ann().await;
    assert_eq!(site.ask(&ann, "other").await.status, StatusCode::CONFLICT);

    add_used_port(site.pool(), site.setup.ann, system).await;
    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, IS_OFF);
    assert_eq!(count(site.pool(), system).await, (1, 0, 0));
    until_shown(&site, system, "stopped").await;
    assert_eq!(does(&site, Does::Start, system).await, done());
    until_shown(&site, system, "running").await;

    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    site.created("other").await;
    site.finish().await;
}

/// The list of guests is asked for, and before it comes the system is started.
#[tokio::test]
async fn an_old_listing_does_not_undo_a_start() {
    for finished in [true, false] {
        let site = Site::new().await;
        let system = site.created("box").await;
        assert_eq!(does(&site, Does::Stop, system).await, done());
        // It stays as it is now, however long the VM runs.
        site.proxmox
            .set_statistics(common::proxmox::Statistics::Frozen);
        let next = site.proxmox.calls().len() + 1;
        site.proxmox
            .fail(next, How::Late(Duration::from_millis(300)));
        let state = site.state().clone();
        let look = tokio::spawn(async move { reconcile::once(&state).await });
        until(|| site.proxmox.calls().len() >= next).await;
        asks(&site, Does::Start, system).await;
        if finished {
            let worker = site.worker();
            assert_eq!(ended(site.pool(), system).await, done());
            worker.stop().await;
        }
        soon(look).await.unwrap();
        assert_eq!(site.row(system).await.wanted, Wanted::Running, "{finished}");
        if finished {
            assert_eq!(power(&site, system).await, RUNS);
            // One begun after the start still has the old list.
            reconcile::once(site.state()).await;
            assert_eq!(power(&site, system).await, RUNS);
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn an_unreachable_platform_changes_no_state() {
    let site = Site::new().await;
    let system = site.created("box").await;
    reconcile::once(site.state()).await;
    assert_eq!(platform(&site).await["unreachable_since"], json!(null));
    for how in [
        How::Refuse(500),
        How::Refuse(403),
        How::Garble,
        How::LoseAnswer,
    ] {
        let next = site.proxmox.calls().len() + 1;
        site.proxmox.fail_from(next, how);
        site.proxmox.power_off(FIRST);
        reconcile::once(site.state()).await;
        let since = platform(&site).await["unreachable_since"].clone();
        assert!(since.is_string(), "{how:?}: {since}");
        reconcile::once(site.state()).await;
        assert_eq!(platform(&site).await["unreachable_since"], since, "{how:?}");
        assert_eq!(power(&site, system).await, RUNS, "{how:?}");
        site.proxmox.recover();
    }
    reconcile::once(site.state()).await;
    assert_eq!(platform(&site).await["unreachable_since"], json!(null));
    assert_eq!(power(&site, system).await, IS_OFF);
    site.finish().await;
}

#[tokio::test]
async fn a_power_that_proxmox_does_not_know_changes_nothing() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.hide_power(true);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

#[tokio::test]
async fn unknown_guests_are_listed_and_left_alone() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let ours = format!("triple-c;tci-{}", site.state().installation);
    let strange = format!("{ours};tcs-{}", uuid::Uuid::new_v4());
    let disk = |vmid: u32| format!("{STORAGE}:vm-{vmid}-disk-0,size=8G");
    let (lost, others) = (FIRST + 40, FIRST + 41);
    let config = [
        ("tags", &*strange),
        ("name", "lost"),
        ("scsi0", &*disk(lost)),
    ];
    site.proxmox.add_guest(lost, Some(POOL), &config);
    let elsewhere = format!("triple-c;tci-{}", uuid::Uuid::new_v4());
    site.proxmox
        .add_guest(others, Some(POOL), &[("tags", &elsewhere)]);
    let (guests, volumes) = (site.proxmox.guests(), site.proxmox.volumes());
    let changes = site.proxmox.changes().len();
    for _ in 0..3 {
        reconcile::once(site.state()).await;
    }
    let shown = platform(&site).await["unknown_guests"].clone();
    assert_eq!(
        shown,
        json!([{ "vmid": lost, "name": "lost", "marked": true }])
    );
    assert_eq!(site.proxmox.changes().len(), changes);
    assert_eq!(
        (site.proxmox.guests(), site.proxmox.volumes()),
        (guests, volumes)
    );
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

#[tokio::test]
async fn a_machine_that_is_gone_is_shown_and_keeps_its_row() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.remove(FIRST);
    reconcile::once(site.state()).await;
    assert_eq!(
        power(&site, system).await,
        (Wanted::Stopped, Some(Power::Missing))
    );
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert_eq!(shown["error"], "its machine is no longer in Proxmox");
    assert_eq!(shown["is_lost"], true);
    let row = site.row(system).await;
    assert_eq!(row.vmid.unwrap().get(), FIRST);
    assert!(row.data_volume.is_some());
    site.finish().await;
}

/// Its VMID is taken, so it is only out of sight.
#[tokio::test]
async fn a_machine_that_left_the_pool_is_not_gone() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.move_to_pool(FIRST, None);
    assert_eq!(platform(&site).await["out_of_sight"], json!([]));
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    // Somebody is told, since nothing is known of it any more.
    let expected = json!([{ "system": system.0, "vmid": FIRST }]);
    let shown = platform(&site).await;
    assert_eq!(shown["out_of_sight"], expected);
    assert_eq!(shown["unreachable_since"], json!(null));
    assert_eq!(site.shown(system).await["is_lost"], true);
    site.proxmox.move_to_pool(FIRST, Some(POOL));
    reconcile::once(site.state()).await;
    assert_eq!(site.shown(system).await["is_lost"], false);
    assert_eq!(platform(&site).await["out_of_sight"], json!([]));
    site.finish().await;
}

/// The service does nothing to a machine that it cannot recognise, so its owner is
/// told before they delete it, and an admin what there is to put right.
#[tokio::test]
async fn a_machine_without_its_tags_is_told_of() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let tags = site.proxmox.config(FIRST)["tags"].clone();
    let ours = format!("triple-c;tci-{}", site.state().installation);
    for left in [None, Some(&*ours)] {
        match left {
            None => site.proxmox.unset(FIRST, "tags"),
            Some(left) => site.proxmox.set(FIRST, "tags", left),
        }
        reconcile::once(site.state()).await;
        let expected = json!([{ "system": system.0, "vmid": FIRST }]);
        let shown = platform(&site).await;
        assert_eq!(shown["without_tags"], expected, "{left:?}");
        assert_eq!(shown["out_of_sight"], json!([]), "{left:?}");
        assert_eq!(site.shown(system).await["is_lost"], true, "{left:?}");
        assert_eq!(power(&site, system).await, RUNS, "{left:?}");
        site.proxmox.set(FIRST, "tags", &tags);
        reconcile::once(site.state()).await;
        assert_eq!(platform(&site).await["without_tags"], json!([]));
        assert_eq!(site.shown(system).await["is_lost"], false);
    }
    site.finish().await;
}

/// Somebody else's guest got the number, so ours is gone. The row keeps the
/// number, since nobody has asked for more.
#[tokio::test]
async fn a_machine_whose_number_somebody_else_has_is_missing() {
    let ours = |site: &Site, system: SystemId| {
        let installation = site.state().installation;
        format!("triple-c;tci-{installation};tcs-{}", system.0)
    };
    for case in [
        "another system",
        "another installation",
        "a container",
        "nobody's marks",
    ] {
        let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
        let system = site.created("box").await;
        site.proxmox.remove(FIRST);
        let other = uuid::Uuid::new_v4();
        let tags = match case {
            "another system" => format!("triple-c;tci-{};tcs-{other}", site.state().installation),
            "another installation" => format!("triple-c;tci-{other};tcs-{}", uuid::Uuid::new_v4()),
            "a container" => ours(&site, system),
            _ => "web".into(),
        };
        match case {
            "a container" => site.proxmox.add_container(FIRST, Some(POOL), &tags),
            _ => site
                .proxmox
                .add_guest(FIRST, Some(POOL), &[("tags", &tags)]),
        }
        let changes = site.proxmox.changes().len();
        reconcile::once(site.state()).await;
        // Tags can be lost, so without any it may be ours still.
        let is_certain = case != "nobody's marks";
        let expected = match is_certain {
            true => (Wanted::Stopped, Some(Power::Missing)),
            false => RUNS,
        };
        assert_eq!(power(&site, system).await, expected, "{case}");
        assert_eq!(site.row(system).await.vmid.unwrap().get(), FIRST, "{case}");
        let reply = site.ask(&site.setup.ann().await, "other").await;
        let expected = match is_certain {
            true => StatusCode::ACCEPTED,
            false => StatusCode::CONFLICT,
        };
        assert_eq!(reply.status, expected, "{case}");
        assert_eq!(site.proxmox.changes().len(), changes, "{case}");
        site.finish().await;
    }
}

/// Another platform of the same cluster, for other numbers or on another node.
#[tokio::test]
async fn a_system_of_another_platform_at_the_same_host_is_not_unknown() {
    for change in [
        json!({ "vmid_first": FIRST + 20, "vmid_last": FIRST + 39 }),
        json!({ "node": "node2" }),
    ] {
        let site = Site::new().await;
        let mut fields = site.proxmox.platform("Second");
        for (name, value) in change.as_object().unwrap() {
            fields[name] = value.clone();
        }
        let path = "/api/platforms";
        let reply = site.admin.send(Method::POST, path, Some(fields)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let system = site.created("box").await;
        // One that lost its tags is known by its number.
        for has_tags in [true, false] {
            if !has_tags {
                site.proxmox.unset(FIRST, "tags");
            }
            reconcile::once(site.state()).await;
            for name in ["Home", "Second"] {
                let shown = platform_named(&site, name).await;
                assert_eq!(shown["unreachable_since"], json!(null), "{name}: {change}");
                assert_eq!(shown["unknown_guests"], json!([]), "{name}: {change}");
            }
        }
        assert_eq!(power(&site, system).await, RUNS);
        // One without marks is only shown where a clone could have been made.
        site.proxmox.add_guest(FIRST + 1, Some(POOL), &[]);
        reconcile::once(site.state()).await;
        for (name, count) in [("Home", 1), ("Second", 0)] {
            let shown = platform_named(&site, name).await["unknown_guests"].clone();
            assert_eq!(shown.as_array().unwrap().len(), count, "{name}: {change}");
        }
        site.finish().await;
    }
}

/// An admin copied the system's VM, and the copy kept its tags.
#[tokio::test]
async fn a_copy_of_a_systems_vm_is_listed_with_the_reason() {
    let site = Site::new().await;
    let mut fields = site.proxmox.platform("Second");
    fields["vmid_first"] = json!(FIRST + 20);
    fields["vmid_last"] = json!(FIRST + 39);
    let path = "/api/platforms";
    let reply = site.admin.send(Method::POST, path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let system = site.created("box").await;
    let tags = site.proxmox.config(FIRST)["tags"].clone();
    let copy = FIRST + 50;
    let config = [("tags", &*tags), ("name", "copy")];
    site.proxmox.add_guest(copy, Some(POOL), &config);
    let shown = async |name: &str| {
        reconcile::once(site.state()).await;
        platform_named(&site, name).await["unknown_guests"].clone()
    };
    let reason = "carries the marks of a system that has another VMID";
    let expected = json!([{ "vmid": copy, "name": "copy", "marked": true, "reason": reason }]);
    for name in ["Home", "Second"] {
        assert_eq!(shown(name).await, expected, "{name}");
    }
    // Something is being done with the system: it may be about to get this one.
    asks(&site, Does::Stop, system).await;
    assert_eq!(shown("Home").await, json!([]));
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(shown("Home").await, expected);
    // At another cluster it can have any number.
    let elsewhere = "UPDATE platforms SET url = 'https://127.0.0.2:1' WHERE name = 'Home'";
    sqlx::query(elsewhere).execute(site.pool()).await.unwrap();
    assert_eq!(shown("Second").await, json!([]));
    let back = "UPDATE platforms SET url = (SELECT url FROM platforms WHERE name = 'Second')";
    sqlx::query(back).execute(site.pool()).await.unwrap();
    assert_eq!(shown("Second").await, expected);
    // Then the VMID that it has is not certain.
    let unset = "UPDATE machines SET vmid = NULL";
    sqlx::query(unset).execute(site.pool()).await.unwrap();
    assert_eq!(shown("Home").await, json!([]));
    site.finish().await;
}

/// A creation can leave a clone that never got its tags. It may as well be
/// somebody else's, and that is said.
#[tokio::test]
async fn guests_without_marks_among_our_numbers_are_listed_too() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let elsewhere = format!("tci-{}", uuid::Uuid::new_v4());
    for (vmid, pool, tags) in [
        (FIRST + 1, Some(POOL), ""),
        (FIRST + 2, Some(POOL), &*elsewhere),
        (FIRST + 3, None, ""),
        (FIRST + 40, Some(POOL), ""),
    ] {
        let config = [("tags", tags), ("name", "left")];
        site.proxmox.add_guest(vmid, pool, &config);
    }
    site.proxmox.add_container(FIRST + 4, Some(POOL), "");
    // The token may see more than its pool.
    site.proxmox.grant("/pool/other", "VM.Audit");
    site.proxmox
        .add_guest(FIRST + 5, Some("other"), &[("name", "left")]);
    reconcile::once(site.state()).await;
    let shown = platform(&site).await["unknown_guests"].clone();
    let left = json!([{ "vmid": FIRST + 1, "name": "left", "marked": false }]);
    assert_eq!(shown, left);
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

/// A system that goes or comes while the guests are listed is not unknown.
#[tokio::test]
async fn a_guest_is_known_if_a_system_had_it_before_or_has_it_after() {
    for by_number in [true, false] {
        for comes in [true, false] {
            let case = format!("by number: {by_number}, comes: {comes}");
            let site = Site::new().await;
            let system = site.created("box").await;
            // Either its number or its tag says whose it is.
            let (gone, back) = match by_number {
                true => {
                    site.proxmox.unset(FIRST, "tags");
                    let (gone, back) = ("vmid = NULL", "vmid = 8200");
                    (
                        format!("UPDATE machines SET {gone}"),
                        format!("UPDATE machines SET {back}"),
                    )
                }
                false => {
                    let sql = "UPDATE machines SET vmid = NULL";
                    sqlx::query(sql).execute(site.pool()).await.unwrap();
                    sqlx::query("DELETE FROM machines")
                        .execute(site.pool())
                        .await
                        .unwrap();
                    let id = system.0;
                    (
                        format!("DELETE FROM systems WHERE id = '{id}'"),
                        format!(
                            "INSERT INTO systems (id, owner_id, name)
                             VALUES ('{id}', '{}', 'box')",
                            site.setup.ann
                        ),
                    )
                }
            };
            let run = async |sql: &str| {
                let sql = sqlx::AssertSqlSafe(sql.to_owned());
                sqlx::query(sql).execute(site.pool()).await.unwrap();
            };
            let meanwhile = match comes {
                true => {
                    run(&gone).await;
                    back
                }
                false => gone,
            };
            let next = site.proxmox.calls().len() + 1;
            let late = How::Late(Duration::from_millis(300));
            site.proxmox.fail(next, late);
            let change = async {
                until(|| site.proxmox.calls().len() >= next).await;
                run(&meanwhile).await;
            };
            tokio::join!(reconcile::once(site.state()), change);
            let shown = platform(&site).await["unknown_guests"].clone();
            assert_eq!(shown, json!([]), "{case}");
            site.finish().await;
        }
    }
}

/// What is wrong with one guest says nothing of the others.
#[tokio::test]
async fn a_guest_that_cannot_be_asked_does_not_keep_the_others_from_it() {
    for bad in [FIRST, FIRST + 1] {
        let site = Site::new().await;
        let systems = [site.created("box").await, site.created("other").await];
        site.proxmox.power_off(FIRST);
        site.proxmox.power_off(FIRST + 1);
        let about: &'static str = match bad == FIRST {
            true => "/8200/status/current",
            false => "/8201/status/current",
        };
        site.proxmox.refuse(about, 1);
        reconcile::once(site.state()).await;
        let good = systems[usize::from(bad == FIRST)];
        let failed = systems[usize::from(bad != FIRST)];
        assert_eq!(power(&site, good).await, IS_OFF, "{bad}");
        assert_eq!(power(&site, failed).await, RUNS, "{bad}");
        assert_eq!(platform(&site).await["unreachable_since"], json!(null));
        reconcile::once(site.state()).await;
        assert_eq!(power(&site, failed).await, IS_OFF, "{bad}");
        site.finish().await;
    }
}

/// But if nothing answers any more, that is the platform's.
#[tokio::test]
async fn a_platform_that_goes_away_during_a_look_is_unreachable() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.power_off(FIRST);
    // The list still comes, and the node answers.
    let next = site.proxmox.calls().len() + 3;
    site.proxmox
        .fail(next, How::Away(Duration::from_millis(50)));
    reconcile::once(site.state()).await;
    let shown = platform(&site).await;
    assert!(shown["unreachable_since"].is_string(), "{shown}");
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

/// Its marks are neither ours nor somebody else's: that is not certain.
#[tokio::test]
async fn half_of_our_marks_say_nothing_of_what_a_failed_creation_left() {
    let site = Site::new().await;
    let system = site.created("box").await;
    sqlx::query("UPDATE machines SET data_ready = false, failure = 'left', wanted = 'stopped'")
        .execute(site.pool())
        .await
        .unwrap();
    let tags = format!("triple-c;tci-{}", site.state().installation);
    site.proxmox.set(FIRST, "tags", &tags);
    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    let expected = (Wanted::Stopped, Some(Power::Running));
    assert_eq!(power(&site, system).await, expected);
    site.finish().await;
}

#[tokio::test]
async fn what_was_seen_of_a_deleted_platform_is_forgotten() {
    let site = Site::new().await;
    site.proxmox.fail_from(1, How::Refuse(500));
    reconcile::once(site.state()).await;
    let seen = site.state().seen.of(site.platform);
    assert!(seen.unreachable_since.is_some());
    let path = format!("/api/platforms/{}", site.platform);
    let reply = site.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    reconcile::once(site.state()).await;
    assert_eq!(site.state().seen.of(site.platform), Default::default());
    site.finish().await;
}

/// A left row counts until its VM was seen to be off or gone.
#[tokio::test]
async fn what_a_failed_creation_left_frees_its_room_once_it_is_off_or_gone() {
    for goes in [false, true] {
        let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
        let system = site.created("box").await;
        sqlx::query(
            "UPDATE machines SET data_ready = false, failure = 'left', wanted = 'stopped',
                 power = NULL",
        )
        .execute(site.pool())
        .await
        .unwrap();
        let ann = site.setup.ann().await;
        // Nobody has looked yet, so it may run.
        assert_eq!(site.ask(&ann, "other").await.status, StatusCode::CONFLICT);
        // It may never have got its tags.
        site.proxmox.unset(FIRST, "tags");
        reconcile::once(site.state()).await;
        assert_eq!(
            power(&site, system).await,
            (Wanted::Stopped, Some(Power::Running))
        );
        assert_eq!(site.ask(&ann, "other").await.status, StatusCode::CONFLICT);
        match goes {
            true => site.proxmox.remove(FIRST),
            false => site.proxmox.power_off(FIRST),
        }
        reconcile::once(site.state()).await;
        assert_eq!(site.ask(&ann, "other").await.status, StatusCode::ACCEPTED);
        let row = site.row(system).await;
        assert_eq!(row.vmid.unwrap().get(), FIRST);
        assert_eq!(row.failure.as_deref(), Some("left"));
        site.finish().await;
    }
}

async fn block(site: &Site, blocked: bool) {
    let path = format!("/api/users/{}/blocked", site.setup.ann);
    let body = Some(json!({ "blocked": blocked }));
    let reply = site.admin.send(Method::PUT, &path, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

#[tokio::test]
async fn blocking_stops_the_machines_and_keeps_the_disks() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    let bobs = site.create_as(&bob, "bobs").await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), bobs).await, done());
    let volumes = site.volumes();

    // It is told, and does not wait for its minute.
    let state = site.state().clone();
    let run = tokio::spawn(reconcile::run(state.clone(), state.stopping.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    block(&site, true).await;
    until(|| !site.proxmox.is_running(FIRST)).await;
    assert_eq!(ended(site.pool(), system).await, done());
    assert_eq!(power(&site, system).await, IS_OFF);
    assert_eq!(site.volumes(), volumes);
    assert!(site.proxmox.is_running(FIRST + 1));
    let actor: String = sqlx::query_scalar(
        "SELECT actor_label FROM activity WHERE action = 'stop_system' ORDER BY at LIMIT 1",
    )
    .fetch_one(site.pool())
    .await
    .unwrap();
    assert_eq!(actor, "the service");

    block(&site, false).await;
    reconcile::once(site.state()).await;
    assert!(!is_waiting(&site, system).await);
    assert!(!site.proxmox.is_running(FIRST));
    state.stopping.cancel();
    soon(run).await.unwrap();
    worker.stop().await;
    site.finish().await;
}

async fn stops(site: &Site, system: SystemId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE system_id = $1 AND kind = 'stop'")
        .bind(system)
        .fetch_one(site.pool())
        .await
        .unwrap()
}

/// One that failed is not asked for again every minute, but later each time.
#[tokio::test]
async fn a_stop_for_a_blocked_user_is_asked_for_less_and_less_often() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let run = async |sql: &str| {
        let sql = sqlx::AssertSqlSafe(sql.to_owned());
        sqlx::query(sql).execute(site.pool()).await.unwrap();
    };
    run("UPDATE jobs SET finished_at = now() - interval '9 days'").await;
    block(&site, true).await;
    for _ in 0..3 {
        reconcile::once(site.state()).await;
    }
    assert_eq!(stops(&site, system).await, 1);
    // How many have failed, and how many minutes later there is another.
    let failed = async |minutes: i64| {
        run(&format!(
            "UPDATE jobs SET state = 'failed', lease = NULL, lease_until = NULL,
                 finished_at = now() - interval '{minutes} minutes' WHERE kind = 'stop'"
        ))
        .await;
        reconcile::once(site.state()).await;
        is_waiting(&site, system).await
    };
    for (count, minutes) in [(1, 10), (2, 20), (3, 40), (4, 80)] {
        assert_eq!(stops(&site, system).await, count);
        assert!(!failed(minutes - 1).await, "{count}");
        assert!(failed(minutes + 1).await, "{count}");
    }
    // Once a day at least.
    for _ in 0..30 {
        run(
            "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label, state,
                 finished_at)
             SELECT gen_random_uuid(), system_id, 'box', 'stop', '{}', 'the service', 'failed',
                 now() FROM jobs WHERE kind = 'create'",
        )
        .await;
    }
    assert!(!failed(24 * 60 - 1).await);
    assert!(failed(24 * 60 + 1).await);
    // Whoever is blocked anew is not one who was tried for days.
    assert!(!failed(1).await);
    block(&site, false).await;
    block(&site, true).await;
    reconcile::once(site.state()).await;
    assert!(is_waiting(&site, system).await);
    // And so it is after something has worked.
    assert!(!failed(0).await);
    run("UPDATE jobs SET finished_at = now() WHERE kind = 'create'").await;
    reconcile::once(site.state()).await;
    assert!(is_waiting(&site, system).await);
    site.finish().await;
}

/// It was off, as far as anybody knew, until this look.
#[tokio::test]
async fn a_machine_that_is_only_now_seen_to_run_is_stopped_too() {
    let site = Site::new().await;
    let system = site.created("box").await;
    block(&site, true).await;
    sqlx::query("UPDATE machines SET wanted = 'stopped', power = 'stopped'")
        .execute(site.pool())
        .await
        .unwrap();
    reconcile::once(site.state()).await;
    assert_eq!(stops(&site, system).await, 1);
    site.finish().await;
}

/// Let in again in the moment in which the service was about to stop it.
#[tokio::test]
async fn whoever_is_let_in_again_is_not_stopped() {
    let site = Site::new().await;
    let system = site.created("box").await;
    block(&site, true).await;
    let mut tx = site.pool().begin().await.unwrap();
    sqlx::query("UPDATE users SET blocked = false WHERE id = $1")
        .bind(site.setup.ann)
        .execute(&mut *tx)
        .await
        .unwrap();
    let holder = process_id(&mut tx).await;
    let unblock = async {
        wait_for_blocked(site.pool(), holder, 1).await;
        tx.commit().await.unwrap();
    };
    tokio::join!(reconcile::once(site.state()), unblock);
    assert_eq!(stops(&site, system).await, 0);
    site.finish().await;
}

/// A platform that hangs does not hold up the stop of who was blocked.
#[tokio::test]
async fn blocking_is_heard_while_a_platform_is_looked_at() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail(next, How::Late(Duration::from_secs(8)));
    let state = site.state().clone();
    let run = tokio::spawn(reconcile::run(state.clone(), state.stopping.clone()));
    until(|| site.proxmox.calls().len() >= next).await;
    let begun = std::time::Instant::now();
    block(&site, true).await;
    soon(async {
        while !is_waiting(&site, system).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(begun.elapsed() < Duration::from_secs(4));
    state.stopping.cancel();
    soon(run).await.unwrap();
    site.finish().await;
}

#[tokio::test]
async fn an_admin_stops_and_deletes_but_sees_no_terminal() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let terminal = site.setup.terminal().await;
    let admin: &Client = &site.admin;

    let reply = admin.get("/api/admin/systems").await;
    let owner = json!({ "id": site.setup.ann, "label": "ann@example.com" });
    let size = json!({ "cores": 2, "memory_mib": 4096, "data_gib": 20 });
    assert_eq!(
        reply.json(),
        json!([{ "id": system.0, "name": "box", "owner": owner, "state": "running",
                 "first_updates": false, "size": size, "platform": "Home", "vmid": FIRST, "address": null,
                 "leftovers": [], "snapshots": [], "lock": null, "unknown_disks": [], "error": null }])
    );
    // Everything else about it is its owner's.
    for (method, path) in [
        (Method::GET, String::new()),
        (Method::GET, "/terminals".into()),
        (Method::POST, "/start".into()),
        (Method::POST, "/stop".into()),
        (Method::POST, "/disconnect".into()),
    ] {
        let path = format!("/api/systems/{}{path}", system.0);
        let reply = admin.send(method, &path, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
    let refused = site
        .setup
        .open(admin, &site.setup.attach_path(terminal))
        .await;
    assert_eq!(refused.err(), Some(404));
    let reply = post(admin, &format!("/api/admin/systems/{}/start", system.0)).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let path = format!("/api/admin/systems/{}", system.0);
    let ann = site.setup.ann().await;
    assert_eq!(
        ann.get("/api/admin/systems").await.status,
        StatusCode::FORBIDDEN
    );
    let reply = post(&ann, &format!("{path}/stop")).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(
        delete(&ann, &path, "box").await.status,
        StatusCode::FORBIDDEN
    );

    let worker = site.worker();
    let reply = post(admin, &format!("{path}/stop")).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert_eq!(ended(site.pool(), system).await, done());
    assert_eq!(power(&site, system).await, IS_OFF);
    let reply = delete(admin, &path, "box").await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "by an admin").await;
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT actor_label FROM activity WHERE action IN ('stop_system', 'delete_system')",
    )
    .fetch_all(site.pool())
    .await
    .unwrap();
    assert_eq!(actors, ["root@example.com"; 2]);
    site.finish().await;
}
