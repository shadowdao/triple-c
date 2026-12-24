//! Rebuilding a system: another machine with the same data. What happens if a
//! call goes wrong is in the other files named `rebuild_….rs`.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::agent::AgentToken;
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::systems::{self, Caller, CredentialId, State, SystemId};
use uuid::Uuid;

mod common;

use common::cases::{guests, is_back};
use common::creation::{Site, ENROL_FILE, NO_IMAGE};
use common::enrol::{add_system, authenticate, enrol, new_credential, new_token, with_token};
use common::jobs::{ended, expire_leases};
use common::machine::{soon, until, wire, Machine, AGENT_TOKEN};
use common::proxmox::{FIRST, STORAGE};
use common::rebuild::*;
use common::sign_in::entries;
use common::{process_id, wait_for_blocked};

const SHORT: Duration = Duration::from_millis(100);

/// The dead worker's job goes on, and ends.
async fn fails(site: &Site, before: &Before) -> String {
    let worker = site.worker();
    let (state, error) = ended(site.pool(), before.system).await;
    assert_eq!(state, "failed", "{error:?}");
    worker.stop().await;
    error.unwrap()
}

async fn succeeds(site: &Site, before: &Before) {
    let worker = site.worker();
    let ended = ended(site.pool(), before.system).await;
    assert_eq!(ended, ("done".into(), None));
    worker.stop().await;
}

async fn disconnect(site: &Site, system: SystemId) {
    let path = format!("/api/systems/{}/disconnect", system.0);
    let reply = site.setup.ann().await.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
}

/// As the database has it when the machine is off.
async fn turn_off(site: &Site, system: SystemId) {
    site.proxmox.power_off(FIRST);
    sqlx::query("UPDATE machines SET wanted = 'stopped', power = 'stopped' WHERE system_id = $1")
        .bind(system)
        .execute(site.pool())
        .await
        .unwrap();
}

/// How many calls that change something there were since.
fn changes(site: &Site, before: &Before) -> Vec<String> {
    let mut calls = site.proxmox.calls().split_off(before.calls);
    calls.retain(|call| !call.starts_with("GET ") && !call.contains("/agent/ping"));
    calls
}

#[tokio::test]
async fn a_rebuild_keeps_what_was_written() {
    let (site, system) = in_use(|_| {}).await;
    // The second is of a machine that was rebuilt itself.
    for round in 1..=2 {
        let mut before = asks(&site, system).await;
        assert_eq!(shown(&site, &before).await.0, "rebuilding");
        succeeds(&site, &before).await;

        assert_kept(&site, &before, "");
        assert_ne!(site.proxmox.volume(FIRST, "scsi0"), Some(before.os.clone()));
        assert_eq!(site.proxmox.destroyed().len(), round);
        assert_eq!(site.proxmox.destroyed()[round - 1], before.os);
        assert_eq!(site.volumes().len(), 3);
        assert_eq!(site.row(system).await.image, NEW_IMAGE);
        assert_ne!(credential(&site, system).await, before.credential);
        is_connected(&site, &before).await;
        assert_eq!(shown(&site, &before).await, ("running".into(), "".into()));
        let last = site.inside.lock().unwrap().files.last().cloned().unwrap();
        assert_eq!(last["workspace"]["image"], NEW_IMAGE);
        assert_eq!(last["system"], json!(system.0));
        let path = format!("/api/systems/{}/terminals", system.0);
        let terminals = site.setup.ann().await.get(&path).await;
        assert_eq!(terminals.status, StatusCode::OK);
        before.calls = site.proxmox.calls().len();
        assert_eq!(changes(&site, &before), [""; 0]);
    }
    let names: Vec<_> = entries(site.pool()).await;
    let names: Vec<_> = names.iter().map(|entry| entry.action.as_str()).collect();
    let count = |action: &str| names.iter().filter(|name| **name == action).count();
    assert_eq!((count("rebuild_system"), count("rebuild_finished")), (2, 2));
    site.finish().await;
}

/// Protection guards the whole VM, so it is off only while a disk is destroyed.
#[tokio::test]
async fn the_vm_is_protected_until_its_old_disk_goes() {
    let (site, before) = asked().await;
    succeeds(&site, &before).await;
    let changes = changes(&site, &before);
    let at = |what: &str| changes.iter().position(|call| call.contains(what)).unwrap();
    let off = at("protection=0");
    assert!(at("scsi0=") < off && at("file-write") < off, "{changes:#?}");
    assert_eq!(at("delete=unused0"), off + 1, "{changes:#?}");
    assert_eq!(at("protection=1"), off + 2, "{changes:#?}");
    site.finish().await;
}

#[tokio::test]
async fn an_image_that_does_not_start_goes_back() {
    let (site, system) = in_use(|timing| timing.workspace = SHORT).await;
    set_image(&site, &format!("registry.example.com/{NO_IMAGE}:1")).await;
    let before = asks(&site, system).await;
    let error = fails(&site, &before).await;
    assert!(error.contains("workspace did not come up"), "{error}");
    assert_old(&site, &before, "").await;
    assert_eq!(site.proxmox.destroyed().len(), 1);
    assert_eq!(shown(&site, &before).await, ("running".into(), error));

    // The next one is not taken in by what is left, though its disk has the name
    // of the one that went.
    set_image(&site, NEW_IMAGE).await;
    let before = asks(&site, system).await;
    succeeds(&site, &before).await;
    assert_kept(&site, &before, "");
    is_connected(&site, &before).await;
    assert_eq!(shown(&site, &before).await, ("running".into(), "".into()));
    assert_eq!(site.good_credentials(system).await, 1);
    site.finish().await;
}

/// What an earlier attempt could have left: a machine that has enrolled, and is
/// connected and well, and a token that was not used.
#[tokio::test]
async fn a_leftover_pending_machine_is_not_activated() {
    let (site, system) = in_use(|_| {}).await;
    let (other, pending, state) = enrol(site.pool(), system).await;
    assert_eq!(state, State::Pending);
    let token = new_token(site.pool(), system).await;
    let service = site.setup.address;
    let good = common::enrol::with_credential(&other);
    let mut machine = Machine::connect(service, &good, site.setup.fake.agent()).await;
    let hub = &site.state().hub;
    assert!(hub.pending_agent(system).is_ok());
    let active = active(&site, system).await;

    let mut before = asks(&site, system).await;
    before.credential = active;
    let worker = site.worker();
    // It is shut out before anything is changed.
    machine.closed().await;
    assert_eq!(authenticate(site.pool(), &good).await, None);
    let late = with_token(&token, &new_credential());
    assert_eq!(authenticate(site.pool(), &late).await, None);
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_ne!(credential(&site, system).await, Some(pending));
    assert_new(&site, &before, "").await;
    site.finish().await;
}

/// The new machine starts, and does not enrol.
#[tokio::test]
async fn the_old_credential_does_not_pass_for_the_new() {
    let (site, before) = asked().await;
    site.inside.lock().unwrap().ignores = usize::MAX;
    let worker = site.worker();
    reaches(&site, &before, "enrol").await;
    // It gets at least one token.
    until(|| site.inside.lock().unwrap().files.len() > 1).await;
    let timing = site.state().machine_timing;
    common::jobs::age(site.pool(), before.system, timing.enrol).await;
    let (state, error) = ended(site.pool(), before.system).await;
    assert_eq!(state, "failed");
    worker.stop().await;
    let error = error.unwrap();
    assert!(error.contains("did not connect to this service"), "{error}");
    assert_old(&site, &before, "").await;
    site.finish().await;
}

/// The new machine is up and connected, but the owner's requests do not go there
/// before it was found to be well.
#[tokio::test]
async fn the_new_machine_is_used_only_once_it_is_well() {
    let (site, before) = asked().await;
    site.setup.fake.tmux().read_only = true;
    let worker = site.worker();
    let hub = &site.state().hub;
    reaches(&site, &before, "verify").await;
    until(|| hub.pending_agent(before.system).is_ok()).await;
    assert!(!hub.is_connected(before.system));
    let active = active(&site, before.system).await;
    assert_eq!(active, before.credential);
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), before.system).await.0, "done");
    worker.stop().await;
    assert_new(&site, &before, "").await;
    site.finish().await;
}

/// The VM gets another token, and enrols with that.
async fn enrols_again(site: &Site, system: SystemId) -> CredentialId {
    let first = credential(site, system).await;
    let token = new_token(site.pool(), system).await;
    let file = site.proxmox.file(FIRST, ENROL_FILE).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&file).unwrap();
    file["token"] = token.into();
    site.proxmox.put_file(FIRST, ENROL_FILE, &file.to_string());
    soon(async {
        while credential(site, system).await == first {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    credential(site, system).await.unwrap()
}

/// It has lost the credential that it enrolled with, and gets another token.
#[tokio::test]
async fn a_machine_that_enrols_twice_is_activated_with_what_it_has() {
    let (site, before) = asked().await;
    let system = before.system;
    site.inside.lock().unwrap().forgets = true;
    site.setup.fake.tmux().read_only = true;
    let worker = site.worker();
    reaches(&site, &before, "verify").await;
    let second = enrols_again(&site, system).await;
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(credential(&site, system).await, Some(second));
    assert_new(&site, &before, "").await;
    site.finish().await;
}

/// The same, once the first was found to be well.
#[tokio::test]
async fn a_machine_that_enrols_again_at_the_last_moment_is_looked_at_again() {
    let (site, before) = at("verify").await;
    let system = before.system;
    site.inside.lock().unwrap().forgets = true;
    let first = credential(&site, system).await.unwrap();
    sqlx::query("UPDATE jobs SET data = data || jsonb_build_object('new_credential', $1::uuid)")
        .bind(first.0)
        .execute(site.pool())
        .await
        .unwrap();
    common::cases::go_to(&site, "forward", "activate").await;
    let second = enrols_again(&site, system).await;

    let worker = site.worker();
    reaches(&site, &before, "verify").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let active = active(&site, system).await;
    assert_eq!(active, before.credential);
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(credential(&site, system).await, Some(second));
    assert_new(&site, &before, "").await;
    site.finish().await;
}

#[tokio::test]
async fn disconnect_during_a_rebuild_shuts_both_out() {
    for step in ["", "off", "replace", "start", "enrol", "verify"] {
        let (site, before) = match step {
            "" => asked().await,
            step => at(step).await,
        };
        site.setup.fake.tmux().read_only = false;
        disconnect(&site, before.system).await;
        let error = fails(&site, &before).await;
        assert!(error.contains("disconnected"), "{step}: {error}");
        assert_kept(&site, &before, step);
        let os = site.proxmox.volume(FIRST, "scsi0");
        assert_eq!(os.as_deref(), Some(&*before.os), "{step}");
        assert!(site.proxmox.is_running(FIRST), "{step}");
        assert_eq!(site.volumes().len(), 3, "{step}");
        assert_eq!(site.good_credentials(before.system).await, 0, "{step}");
        assert!(!site.state().hub.is_connected(before.system), "{step}");

        // Rebuilding lets it in again.
        let before = asks(&site, before.system).await;
        succeeds(&site, &before).await;
        is_connected(&site, &before).await;
        assert_kept(&site, &before, step);
        site.finish().await;
    }
}

/// The job has seen that the system is let in, and is about to make a token.
#[tokio::test]
async fn a_disconnect_wins_over_the_token_that_is_made_after_it() {
    for (had_machine, dies) in [(true, false), (false, false), (true, true), (false, true)] {
        let case = format!("{had_machine} {dies}");
        let (site, system) = in_use(|_| {}).await;
        if !had_machine {
            disconnect(&site, system).await;
        }
        let before = asks(&site, system).await;
        // Until it is committed only a transaction that locks the system waits.
        let mut tx = site.pool().begin().await.unwrap();
        let holder = process_id(&mut tx).await;
        systems::revoke_all(&mut tx, system).await.unwrap();
        let mut worker = site.worker();
        wait_for_blocked(site.pool(), holder, 1).await;
        assert_eq!(site.place(system).await.0, "enrol", "{case}");
        tx.commit().await.unwrap();
        site.state().hub.disconnect_system(system);
        if dies {
            worker.kill().await;
            expire_leases(site.pool()).await;
            worker = site.worker();
        }
        let (state, error) = ended(site.pool(), system).await;
        worker.stop().await;
        assert_eq!(state, "failed", "{case}");
        assert!(error.unwrap().contains("disconnected"), "{case}");
        assert_eq!(site.good_credentials(system).await, 0, "{case}");
        assert!(!site.state().hub.is_connected(system), "{case}");
        // Only the creation's: the new machine was never told anything.
        assert_eq!(site.inside.lock().unwrap().files.len(), 1, "{case}");
        assert_kept(&site, &before, &case);
        let os = site.proxmox.volume(FIRST, "scsi0");
        assert_eq!(os, Some(before.os), "{case}");
        site.finish().await;
    }
}

#[tokio::test]
async fn a_shut_out_system_enrols_again_by_rebuilding() {
    let (site, system) = in_use(|_| {}).await;
    disconnect(&site, system).await;
    let before = asks(&site, system).await;
    assert_eq!(before.credential, None);
    succeeds(&site, &before).await;
    assert_new(&site, &before, "").await;
    site.finish().await;
}

/// Such as one that could not be deleted. It is as good as any once it has a new
/// machine, and no better than before if it gets none.
#[tokio::test]
async fn a_system_that_cannot_be_used_can_be_rebuilt() {
    let (site, system) = in_use(|timing| timing.workspace = SHORT).await;
    disconnect(&site, system).await;
    sqlx::query("UPDATE machines SET failure = 'a reason'")
        .execute(site.pool())
        .await
        .unwrap();
    set_image(&site, NO_IMAGE).await;
    let before = asks(&site, system).await;
    fails(&site, &before).await;
    assert_eq!(site.row(system).await.failure.as_deref(), Some("a reason"));
    assert_eq!(shown(&site, &before).await.0, "failed");
    assert_eq!(site.good_credentials(system).await, 0);

    set_image(&site, NEW_IMAGE).await;
    let before = asks(&site, system).await;
    succeeds(&site, &before).await;
    is_connected(&site, &before).await;
    let row = site.row(system).await;
    assert_eq!(row.failure, None);
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Running, Some(Power::Running))
    );
    assert_eq!(shown(&site, &before).await, ("running".into(), "".into()));
    site.finish().await;
}

/// Its new machine is its only one, and does not stay in if it is given up, or
/// if the owner disconnects it.
#[tokio::test]
async fn a_shut_out_system_stays_so_if_its_rebuild_fails() {
    for is_disconnected in [false, true] {
        let (site, system) = in_use(|_| {}).await;
        disconnect(&site, system).await;
        let before = asks(&site, system).await;
        site.setup.fake.tmux().read_only = true;
        let worker = site.worker();
        reaches(&site, &before, "verify").await;
        worker.kill().await;
        expire_leases(site.pool()).await;
        assert!(site.state().hub.is_connected(system));
        match is_disconnected {
            true => disconnect(&site, system).await,
            false => common::jobs::age(site.pool(), system, common::jobs::HOUR).await,
        }
        let error = fails(&site, &before).await;
        assert_eq!(error.contains("disconnected"), is_disconnected, "{error}");
        assert_old(&site, &before, "").await;
        site.finish().await;
    }
}

/// The hub was not told what is committed, and the machine is still in the
/// place of a pending one.
#[tokio::test]
async fn a_hub_that_was_not_told_is_put_right() {
    let (site, before) = asked().await;
    let system = before.system;
    site.proxmox.refuse("delete=", usize::MAX);
    let worker = site.worker();
    reaches(&site, &before, "clean").await;
    is_connected(&site, &before).await;
    // It would call again.
    site.proxmox.power_off(FIRST);
    let hub = &site.state().hub;
    until(|| !hub.is_connected(system)).await;
    let caller = Caller {
        owner: site.setup.ann,
        system,
        credential: credential(&site, system).await.unwrap(),
        state: State::Pending,
    };
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let agent = wire(site.setup.fake.agent());
    let _live = hub.register(caller, agent, token).ok().unwrap();
    until(|| hub.is_connected(system)).await;
    worker.stop().await;
    site.finish().await;
}

/// It is not in any more once the job goes back, though it still runs.
#[tokio::test]
async fn a_machine_that_is_given_up_is_shut_out_at_once() {
    for was_shut_out in [false, true] {
        let (site, system) = in_use(|_| {}).await;
        if was_shut_out {
            disconnect(&site, system).await;
        }
        let before = asks(&site, system).await;
        site.setup.fake.tmux().read_only = true;
        let worker = site.worker();
        reaches(&site, &before, "verify").await;
        let new = credential(&site, system).await.unwrap();
        let hub = &site.state().hub;
        until(|| hub.agent_with(new).is_ok()).await;
        site.proxmox.refuse("/status/", usize::MAX);
        common::jobs::age(site.pool(), system, common::jobs::HOUR).await;
        reaches(&site, &before, "restore").await;
        until(|| hub.agent_with(new).is_err()).await;
        assert!(site.proxmox.is_running(FIRST), "{was_shut_out}");
        assert_eq!(credential(&site, system).await, before.credential);
        site.proxmox.recover();
        assert_eq!(ended(site.pool(), system).await.0, "failed");
        worker.stop().await;
        assert_old(&site, &before, "").await;
        site.finish().await;
    }
}

/// The new machine works from then on, whatever becomes of the old disk.
#[tokio::test]
async fn a_disk_that_cannot_be_dropped_does_not_undo_the_rebuild() {
    let (site, before) = asked().await;
    site.proxmox.refuse("delete=", 12);
    let worker = site.worker();
    reaches(&site, &before, "clean").await;
    is_connected(&site, &before).await;
    let path = format!("/api/systems/{}/terminals", before.system.0);
    let terminals = site.setup.ann().await.get(&path).await;
    assert_eq!(terminals.status, StatusCode::OK);
    assert_eq!(ended(site.pool(), before.system).await.0, "done");
    worker.stop().await;
    assert_new(&site, &before, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_disk_never_verified_is_not_rebuilt() {
    let refused = async |site: &Site, system: SystemId, why: &str| {
        let (row, calls) = (site.row(system).await, site.proxmox.calls().len());
        let reply = ask(site, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{why}");
        assert!(reply.text().contains(why), "{}", reply.text());
        assert_eq!(site.row(system).await, row);
        assert_eq!(site.proxmox.calls().len(), calls);
    };
    // Still being made, failed, and left for an administrator.
    let (site, system, _) = common::cases::about_to_go_back().await;
    refused(&site, system, "never ready").await;
    site.proxmox
        .set(FIRST, "scsi5", "local-zfs:vm-8200-disk-7,size=1G");
    let error = common::cases::fails(&site, system).await;
    common::cases::assert_left_alone(&site, system).await;
    refused(&site, system, "never ready").await;
    assert!(error.contains("verify"), "{error}");
    site.finish().await;

    let site = Site::with(|_| {}, |timing| timing.workspace = SHORT).await;
    site.setup.fake.tmux().read_only = true;
    let system = site.create("box").await;
    common::cases::fails(&site, system).await;
    refused(&site, system, "never ready").await;
    // One that somebody enrolled by hand.
    let other = add_system(site.pool(), site.setup.ann, "other").await;
    let reply = ask(&site, other).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("no machine"), "{}", reply.text());
    let nobodys = ask(&site, SystemId(Uuid::new_v4())).await;
    assert_eq!(nobodys.status, StatusCode::NOT_FOUND);
    site.finish().await;
}

#[tokio::test]
async fn one_thing_at_a_time() {
    let (site, before) = asked().await;
    let reply = ask(&site, before.system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(reply.text().contains("something else is being done"));
    site.finish().await;
}

/// A rebuilt machine runs, so there must be room for it. One that comes back is
/// off as before.
#[tokio::test]
async fn a_stopped_system_needs_room_to_be_rebuilt() {
    let (site, system) = in_use(|_| {}).await;
    turn_off(&site, system).await;
    let most = async |cores: i32| {
        sqlx::query("UPDATE platforms SET max_running_cores = $1")
            .bind(cores)
            .execute(site.pool())
            .await
            .unwrap();
    };
    most(1).await;
    let reply = ask(&site, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("not enough processor cores"));
    assert_eq!(site.row(system).await.wanted, Wanted::Stopped);

    // Just enough: it does not count twice.
    most(2).await;
    set_image(&site, NO_IMAGE).await;
    let before = asks(&site, system).await;
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    let worker = site.worker();
    reaches(&site, &before, "verify").await;
    worker.kill().await;
    expire_leases(site.pool()).await;
    common::jobs::age(site.pool(), system, common::jobs::HOUR).await;
    let error = fails(&site, &before).await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped))
    );
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(before.os.clone()));
    assert_eq!(credential(&site, system).await, before.credential);
    assert_eq!(shown(&site, &before).await, ("stopped".into(), error));
    assert_kept(&site, &before, "");

    set_image(&site, NEW_IMAGE).await;
    let before = asks(&site, system).await;
    succeeds(&site, &before).await;
    assert_kept(&site, &before, "");
    is_connected(&site, &before).await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Running, Some(Power::Running))
    );

    // One that runs has its room already.
    most(1).await;
    assert_eq!(ask(&site, system).await.status, StatusCode::ACCEPTED);
    site.finish().await;
}

/// Somebody was at work on the VM. Nothing at all is changed.
#[tokio::test]
async fn a_vm_with_other_disks_is_not_touched() {
    type Meddle = fn(&Site, &Before);
    let cases: [Meddle; 7] = [
        // The data disk is nowhere, in no slot, in another, or another is in its
        // place.
        |site, _| site.proxmox.unset(FIRST, "scsi1"),
        |site, before| {
            site.proxmox.unset(FIRST, "scsi1");
            site.proxmox.set(FIRST, "unused0", &before.data);
        },
        |site, before| {
            site.proxmox.unset(FIRST, "scsi1");
            site.proxmox.set(FIRST, "scsi2", &before.data);
        },
        |site, before| {
            let other = format!("{STORAGE}:vm-{FIRST}-disk-9");
            site.proxmox.set(FIRST, "scsi1", &other);
            site.proxmox.set(FIRST, "unused0", &before.data);
        },
        |site, _| {
            let other = format!("{STORAGE}:vm-{FIRST}-disk-9");
            site.proxmox.set_pending(FIRST, "scsi1", &other);
        },
        |site, _| {
            let other = format!("{STORAGE}:vm-{FIRST}-disk-9");
            site.proxmox.set(FIRST, "unused3", &other);
        },
        |site, _| site.proxmox.set(FIRST, "tags", "somebody"),
    ];
    for (number, meddle) in cases.into_iter().enumerate() {
        let (site, before) = asked().await;
        meddle(&site, &before);
        let volumes = site.proxmox.volumes();
        let config = site.proxmox.config(FIRST);
        let error = fails(&site, &before).await;
        assert!(error.contains("left alone"), "{number}: {error}");
        assert_eq!(changes(&site, &before), [""; 0], "{number}");
        assert_eq!(site.proxmox.config(FIRST), config, "{number}");
        assert_eq!(site.proxmox.volumes(), volumes, "{number}");
        assert!(site.proxmox.is_running(FIRST), "{number}");
        // It works as before.
        assert_eq!(shown(&site, &before).await.0, "running", "{number}");
        assert_eq!(credential(&site, before.system).await, before.credential);
        site.finish().await;
    }
}

/// Somebody takes the data disk out in the middle. Nobody but they can say what
/// that is about, so everything stays as it is until it is back.
#[tokio::test]
async fn a_data_disk_that_was_taken_out_stops_everything() {
    for (step, unused) in [
        ("replace", Some("unused0")),
        ("start", Some("unused1")),
        ("verify", Some("unused1")),
        // To another VM, for example.
        ("replace", None),
        ("start", None),
        ("verify", None),
    ] {
        let (site, before) = at(step).await;
        let disk = site.proxmox.config(FIRST)["scsi1"].clone();
        site.proxmox.unset(FIRST, "scsi1");
        if let Some(unused) = unused {
            site.proxmox.set(FIRST, unused, &before.data);
        }
        let config = site.proxmox.config(FIRST);
        if step == "verify" {
            common::jobs::age(site.pool(), before.system, common::jobs::HOUR).await;
        }
        let worker = site.worker();
        soon(async {
            while !shown(&site, &before).await.1.contains("administrator") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let (state, error) = shown(&site, &before).await;
        assert_eq!(state, "rebuilding", "{step}");
        assert!(!error.contains("cannot be removed"), "{step}: {error}");
        assert_eq!(site.proxmox.config(FIRST), config, "{step}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{step}");
        assert_eq!(
            site.proxmox.read(&before.data).as_deref(),
            Some(WORK),
            "{step}"
        );
        // Nor may another job begin.
        assert_eq!(ask(&site, before.system).await.status, StatusCode::CONFLICT);

        if let Some(unused) = unused {
            site.proxmox.unset(FIRST, unused);
        }
        site.proxmox.set(FIRST, "scsi1", &disk);
        site.proxmox.keep_again();
        assert_eq!(ended(site.pool(), before.system).await.0, "failed");
        worker.stop().await;
        assert_old(&site, &before, step).await;
        site.finish().await;
    }
}

/// Any change to a VM that is off makes all that is pending, so there is none.
#[tokio::test]
async fn a_data_disk_that_is_about_to_go_stops_everything() {
    let (site, before) = at("replace").await;
    site.proxmox.set_pending(FIRST, "scsi1", "");
    site.proxmox.set(FIRST, "protection", "0");
    let config = site.proxmox.config(FIRST);
    let worker = site.worker();
    soon(async {
        while !shown(&site, &before).await.1.contains("administrator") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(site.proxmox.config(FIRST), config);
    site.proxmox.unset_pending(FIRST, "scsi1");
    site.proxmox.keep_again();
    assert_eq!(ended(site.pool(), before.system).await.0, "failed");
    worker.stop().await;
    assert_old(&site, &before, "").await;
    site.finish().await;
}

/// Somebody is at work on the VM while the job is, and nothing is changed until
/// it is as it was.
#[tokio::test]
async fn a_vm_that_somebody_works_on_meanwhile_is_left_alone() {
    type Meddle = fn(&Site, &Before);
    fn theirs(number: u32) -> String {
        format!("{STORAGE}:vm-{FIRST}-disk-{number}")
    }
    let cases: [(&str, Meddle); 9] = [
        // Turning it off would take the disk out.
        ("off", |site, _| {
            site.proxmox.set_pending(FIRST, "scsi1", "")
        }),
        // Before the job asked for a copy, this one is not its own.
        ("replace", |site, before| {
            site.proxmox.set(FIRST, "scsi0", &theirs(8));
            site.proxmox.set(FIRST, "unused0", &before.os);
        }),
        ("replace", |site, _| {
            site.proxmox.set_pending(FIRST, "scsi0", &theirs(8));
        }),
        ("replace", |site, _| {
            site.proxmox.set(FIRST, "scsi5", &theirs(8));
            site.proxmox.set(FIRST, "protection", "0");
        }),
        // The data disk is no copy of anything, whatever was asked for.
        ("asked", |site, before| {
            site.proxmox.set_pending(FIRST, "scsi0", &before.data);
        }),
        // The old one is what going back needs.
        ("replaced", |site, _| site.proxmox.unset(FIRST, "unused0")),
        ("replaced", |site, _| {
            site.proxmox.set(FIRST, "unused1", &theirs(8));
        }),
        ("replaced", |site, _| {
            site.proxmox.set(FIRST, "scsi5", &theirs(8));
        }),
        ("replaced", |site, _| {
            site.proxmox.set(FIRST, "scsi0", &theirs(8));
        }),
    ];
    for (number, (step, meddle)) in cases.into_iter().enumerate() {
        let (site, before) = match step {
            "replaced" => at("start").await,
            _ => asked().await,
        };
        if step == "replaced" {
            common::cases::go_to(&site, "forward", "replace").await;
        } else {
            let notes = json!({ "has_begun": true, "os_asked": step == "asked" });
            sqlx::query("UPDATE jobs SET data = data || $1")
                .bind(notes)
                .execute(site.pool())
                .await
                .unwrap();
            let step = if step == "asked" { "replace" } else { step };
            common::cases::go_to(&site, "forward", step).await;
        }
        if step != "off" {
            site.proxmox.power_off(FIRST);
        }
        let good = site.proxmox.config(FIRST);
        meddle(&site, &before);
        let config = site.proxmox.config(FIRST);
        let worker = site.worker();
        soon(async {
            while !shown(&site, &before).await.1.contains("administrator") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert_eq!(site.proxmox.config(FIRST), config, "{number}");
        assert_eq!(site.proxmox.is_running(FIRST), step == "off", "{number}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{number}");

        site.proxmox.restore(FIRST, &good);
        assert_eq!(ended(site.pool(), before.system).await.0, "failed");
        worker.stop().await;
        site.proxmox.lose(&theirs(8));
        assert_old(&site, &before, &format!("{number}")).await;
        site.finish().await;
    }
}

/// Somebody else has an unused disk in the VM too, and in the first slot.
#[tokio::test]
async fn nothing_but_the_old_os_disk_is_ever_destroyed() {
    let (site, before) = asked().await;
    site.proxmox.refuse("protection=0", usize::MAX);
    let worker = site.worker();
    reaches(&site, &before, "clean").await;
    worker.kill().await;
    expire_leases(site.pool()).await;
    let theirs = format!("{STORAGE}:vm-{FIRST}-disk-9");
    assert_eq!(site.proxmox.config(FIRST)["unused0"], before.os);
    site.proxmox.set(FIRST, "unused0", &theirs);
    site.proxmox.write(&theirs, b"theirs");
    site.proxmox.set(FIRST, "unused1", &before.os);
    site.proxmox.recover();
    succeeds(&site, &before).await;
    assert_eq!(site.proxmox.destroyed(), [&*before.os]);
    assert_eq!(site.proxmox.read(&theirs).as_deref(), Some(&b"theirs"[..]));
    assert_eq!(site.proxmox.config(FIRST)["unused0"], theirs);
    assert_kept(&site, &before, "");
    site.finish().await;
}

/// The new machine is the system's already, so there is no way back.
#[tokio::test]
async fn cleaning_up_waits_for_the_disks_to_be_where_they_were() {
    type Meddle = fn(&Site, &Before);
    let cases: [Meddle; 2] = [
        |site, _| site.proxmox.unset(FIRST, "scsi1"),
        |site, _| {
            let other = format!("{STORAGE}:vm-{FIRST}-disk-9");
            site.proxmox.set(FIRST, "scsi0", &other);
        },
    ];
    for meddle in cases {
        let (site, before) = asked().await;
        site.proxmox.refuse("protection=0", usize::MAX);
        let worker = site.worker();
        reaches(&site, &before, "clean").await;
        worker.kill().await;
        expire_leases(site.pool()).await;
        // Nothing in it is asked for any more.
        site.proxmox.power_off(FIRST);
        let good = site.proxmox.config(FIRST);
        meddle(&site, &before);
        let config = site.proxmox.config(FIRST);
        site.proxmox.recover();
        let worker = site.worker();
        soon(async {
            while !shown(&site, &before).await.1.contains("left alone") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert_eq!(site.proxmox.config(FIRST), config);
        assert_eq!(site.place(before.system).await.0, "clean");
        site.proxmox.restore(FIRST, &good);
        assert_eq!(ended(site.pool(), before.system).await.0, "done");
        worker.stop().await;
        assert_eq!(site.proxmox.destroyed(), [&*before.os]);
        assert_kept(&site, &before, "");
        site.finish().await;
    }
}

/// The new machine was found well, and is about to be made the system's.
#[tokio::test]
async fn a_disconnect_wins_over_the_activation_that_comes_after_it() {
    for had_machine in [true, false] {
        let (site, system) = in_use(|_| {}).await;
        if !had_machine {
            disconnect(&site, system).await;
        }
        let before = asks(&site, system).await;
        site.setup.fake.tmux().read_only = true;
        let worker = site.worker();
        reaches(&site, &before, "verify").await;
        let mut tx = site.pool().begin().await.unwrap();
        let holder = process_id(&mut tx).await;
        systems::revoke_all(&mut tx, system).await.unwrap();
        site.setup.fake.tmux().read_only = false;
        wait_for_blocked(site.pool(), holder, 1).await;
        assert_eq!(site.place(system).await.0, "activate");
        tx.commit().await.unwrap();
        site.state().hub.disconnect_system(system);
        let (state, error) = ended(site.pool(), system).await;
        worker.stop().await;
        assert_eq!(state, "failed", "{had_machine}");
        assert!(error.unwrap().contains("disconnected"), "{had_machine}");
        assert_eq!(site.good_credentials(system).await, 0, "{had_machine}");
        assert!(!site.state().hub.is_connected(system), "{had_machine}");
        assert_kept(&site, &before, "");
        site.finish().await;
    }
}

/// Its data is lost, and nothing here can change that.
#[tokio::test]
async fn a_vm_that_is_gone_ends_the_job() {
    let (site, before) = about_to_go_back().await;
    site.proxmox.remove(FIRST);
    let calls = site.proxmox.changes().len();
    let begun = Instant::now();
    fails(&site, &before).await;
    // A listing can be wrong for a moment.
    assert!(begun.elapsed() >= site.state().machine_timing.unproven);
    assert_eq!(site.proxmox.changes().len(), calls);
    let row = site.row(before.system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Missing))
    );
    // Nobody else gets them.
    assert!(row.vmid.is_some() && row.address.is_some());
    let (state, error) = shown(&site, &before).await;
    assert_eq!(state, "failed");
    assert!(error.contains("no longer in Proxmox"), "{error}");
    assert_eq!(guests(&site), [0; 0]);
    site.finish().await;
}

/// Out of the pool it cannot be seen, and is not known to be gone.
#[tokio::test]
async fn a_vm_out_of_the_pool_is_waited_for() {
    let (site, before) = about_to_go_back().await;
    site.proxmox.move_to_pool(FIRST, None);
    let worker = site.worker();
    soon(async {
        while !shown(&site, &before).await.1.contains("administrator") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    // Longer than a VM that is gone is waited for.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(is_back(&site, before.system).await);
    site.proxmox
        .move_to_pool(FIRST, Some(common::proxmox::POOL));
    assert_eq!(ended(site.pool(), before.system).await.0, "failed");
    worker.stop().await;
    assert_old(&site, &before, "").await;
    site.finish().await;
}
