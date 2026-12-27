//! Creating a system whose machine is a VM. What happens if a call goes wrong is
//! in the other `create_vm_*.rs`. The slow ones hold one test each, since each
//! file has its own time limit.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::jobs::{enqueue, JobKind};
use triple_c_web::machines::MachineTiming;
use triple_c_web::platforms;
use triple_c_web::systems;

mod common;

use common::cases::{about_to_go_back, assert_left_alone, fails, kind, FORWARD};
use common::creation::{with_addresses, Site, ENROL_FILE};
use common::enrol::{authenticate, new_credential, with_token};
use common::jobs::{actor, ended, expire_leases};
use common::machine::{soon, until};
use common::proxmox::{How, BRIDGE, FIRST, POOL, STORAGE, TEMPLATE};
use common::sign_in::entries;
use common::{add_user, process_id, wait_for_blocked, Client};

/// For what is to take too long. All else must be done by then, also on a busy
/// machine.
const SHORT: Duration = Duration::from_secs(2);
/// The number of the call, among those of a job, that asks for the clone.
const CLONES: usize = 8;

#[tokio::test]
async fn a_user_creates_a_vm_and_types_in_its_terminal() {
    let mut site = Site::new().await;
    let ann = site.setup.ann().await;
    let woken = site.state().wake_jobs.clone();
    let system = site.create("box").await;
    soon(woken.notified()).await;
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "creating");
    assert_eq!(shown["platform"], "Home");
    assert_eq!(
        (&shown["step"], &shown["error"]),
        (&Value::Null, &Value::Null)
    );
    let size = json!({ "cores": 2, "memory_mib": 4096, "data_gib": 20 });
    assert_eq!(shown["size"], size);

    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));

    let mut shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["connected"]),
        (&json!("running"), &json!(true))
    );
    assert_eq!(
        (&shown["step"], &shown["error"]),
        (&Value::Null, &Value::Null)
    );
    let list = ann.get("/api/systems").await.json();
    // Only for whoever looks at one.
    for field in ["setup", "rebuild_warning", "snapshots", "updates"] {
        assert!(shown.as_object_mut().unwrap().remove(field).is_some());
    }
    assert_eq!(list, json!([shown]));
    site.assert_whole(system, FIRST, "").await;
    let config = site.proxmox.config(FIRST);
    let id = system.0.simple().to_string();
    assert_eq!(config["name"], format!("tc-{}", &id[..8]));
    assert_eq!(config["ipconfig0"], "ip=dhcp");
    assert_eq!(config["onboot"], "0");
    let card = format!("virtio=BC:24:11:00:20:08,bridge={BRIDGE},firewall=1");
    assert_eq!(config["net0"], card);

    site.setup.system = system;
    let terminal = site.setup.terminal().await;
    let mut browser = site.setup.attached_as(&ann, terminal).await;
    browser.types("hello").await;
    browser.shows("hello").await;
    until(|| site.setup.fake.typed(terminal) == "hello").await;

    let entries = entries(site.pool()).await;
    let actions: Vec<(&str, &str)> = entries.iter().map(|e| (&*e.action, &*e.result)).collect();
    let expected = [
        ("create_system", "ok"),
        ("enrol", "ok"),
        ("create_finished", "ok"),
    ];
    assert_eq!(actions[2..5], expected);
    assert_eq!(entries[2].actor_id, Some(site.setup.ann));
    assert_eq!(entries[2].target_id, Some(system.0));
    assert_eq!(
        entries[2].detail,
        json!({ "platform": "Home", "size": "Small" })
    );
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn a_machine_gets_all_that_it_needs_to_enrol() {
    let ca = "-----BEGIN CERTIFICATE-----\nnot a real one\n-----END CERTIFICATE-----\n";
    for (connect_ca, url, expected_url) in [
        (
            Value::Null,
            json!("wss://203.0.113.10/connect"),
            "wss://203.0.113.10/connect",
        ),
        (Value::Null, Value::Null, "wss://tcw.example.com/connect"),
    ] {
        let site = Site::with(
            |platform| {
                platform["connect_ca"] = connect_ca;
                platform["connect_url"] = url;
            },
            |_| {},
        )
        .await;
        if expected_url.contains("203") {
            sqlx::query("UPDATE platforms SET connect_ca = $1")
                .bind(ca)
                .execute(site.pool())
                .await
                .unwrap();
        }
        let system = site.created("box").await;
        let mut files = site.inside.lock().unwrap().files.clone();
        assert_eq!(files.len(), 1);
        let token = files[0]["token"].take();
        assert_eq!(token.as_str().unwrap().len(), 43);
        let ca = if expected_url.contains("203") {
            json!(ca)
        } else {
            Value::Null
        };
        let expected = json!({
            "version": 1,
            "system": system.0,
            "token": null,
            "connector": { "url": expected_url, "ca": ca, "agent": "127.0.0.1:47900" },
            "workspace": { "image": "registry.example.com/workspace:1" },
            "data": { "new": true },
        });
        assert_eq!(files[0], expected);
        site.finish().await;
    }
}

#[tokio::test]
async fn two_users_get_different_vmids_and_addresses() {
    let site = Site::with(with_addresses, |_| {}).await;
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    let ann = site.setup.ann().await;
    let (hers, his) = tokio::join!(site.create_as(&ann, "box"), site.create_as(&bob, "box"));
    // Two copies of the service at once.
    let workers = [site.worker(), site.worker()];
    for system in [hers, his] {
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    }
    for worker in workers {
        worker.stop().await;
    }

    let mut machines = [site.row(hers).await, site.row(his).await];
    machines.sort_by_key(|machine| machine.vmid);
    let vmids = machines.each_ref().map(|m| m.vmid.unwrap().get());
    assert_eq!(vmids, [FIRST, FIRST + 1]);
    let mut addresses = machines.each_ref().map(|m| m.address.unwrap().to_string());
    for (vmid, address) in vmids.iter().zip(&addresses) {
        let config = site.proxmox.config(*vmid);
        assert_eq!(config["ipconfig0"], format!("ip={address}/24,gw=192.0.2.1"));
        assert_eq!(config["nameserver"], "192.0.2.2");
        let firewall = site.proxmox.firewall(*vmid);
        assert_eq!(firewall["options"]["ipfilter"], "1");
        assert_eq!(firewall["ipset"], json!({ "ipfilter-net0": [address] }));
    }
    addresses.sort();
    assert_eq!(addresses, ["192.0.2.10", "192.0.2.11"]);
    for (client, other) in [(&ann, his), (&bob, hers)] {
        let theirs = client.get(&format!("/api/systems/{}", other.0)).await;
        assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    }
    site.finish().await;
}

#[tokio::test]
async fn a_vmid_taken_meanwhile_is_not_ours() {
    // Before the first look at it, and just before the clone is made; out of
    // sight, and in our own pool.
    let cases = [
        (2, None),
        (2, Some(POOL)),
        (CLONES, None),
        (CLONES, Some(POOL)),
    ];
    for (call, pool) in cases {
        // Proxmox answers with an error of its own, which could also come after it began, and
        // the copy cannot be seen before it is in the pool.
        let short = |timing: &mut MachineTiming| timing.clone = Duration::from_millis(50);
        let site = Site::with(|_| {}, short).await;
        let system = site.create("box").await;
        let disk = format!("{STORAGE}:vm-{FIRST}-disk-0,size=8G");
        let theirs = [("name", "theirs".to_owned()), ("scsi0", disk)];
        let added = theirs.clone();
        let is_early = call < CLONES;
        let call = site.proxmox.calls().len() + call;
        site.proxmox.meanwhile(call, move |proxmox| {
            let added = added.each_ref().map(|(key, value)| (*key, &**value));
            proxmox.add_guest(FIRST, pool, &added);
        });
        let worker = site.worker();
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;

        assert_eq!(site.row(system).await.vmid.unwrap().get(), FIRST + 1);
        let config: Vec<_> = site.proxmox.config(FIRST).into_iter().collect();
        assert_eq!(config, theirs.map(|(key, value)| (key.to_owned(), value)));
        let touched = format!("/qemu/{FIRST}");
        let changes = site.proxmox.changes();
        let clones = changes.iter().filter(|call| kind(call) == FORWARD[0]);
        assert_eq!(clones.count(), if is_early { 1 } else { 2 });
        assert!(
            !changes.iter().any(|call| call.contains(&touched)),
            "{pool:?}: {changes:#?}"
        );
        assert_eq!(site.proxmox.destroyed(), [""; 0]);
        site.finish().await;
    }
}

#[tokio::test]
async fn a_vmid_that_is_forbidden_is_not_asked_for() {
    let site = Site::new().await;
    site.proxmox.enforce_unique_vmids();
    site.proxmox.use_vmid(FIRST);
    let system = site.created("box").await;
    site.assert_whole(system, FIRST + 1, "").await;
    site.finish().await;

    let site = Site::new().await;
    site.proxmox.enforce_vmid_range(1..2);
    let system = site.create("box").await;
    let worker = site.worker();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed");
    assert_eq!(
        error.unwrap(),
        "the platform has no VMID left for another system"
    );
    worker.stop().await;
    site.assert_nothing(system, "").await;
    site.finish().await;
}

/// The clone's task takes its time, and the answer that names it is lost.
#[tokio::test]
async fn a_clone_under_way_is_waited_for() {
    for how in [How::LoseAnswer, How::WarnTask] {
        let site = Site::new().await;
        site.proxmox.tasks_take(Duration::from_millis(200));
        let system = site.create("box").await;
        let clone = site.proxmox.calls().len() + CLONES;
        site.proxmox.fail(clone, how);
        let worker = site.worker();
        until(|| site.proxmox.guests().contains(&FIRST)).await;
        site.proxmox.tasks_take(Duration::from_millis(1));
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        let calls = site.proxmox.calls();
        assert_eq!(kind(&calls[clone - 1]), FORWARD[0]);
        let clones = calls.iter().filter(|call| kind(call) == FORWARD[0]);
        assert_eq!(clones.count(), 1, "{how:?}");
        site.assert_whole(system, FIRST, "").await;
        site.finish().await;
    }
}

/// Being in the way is no failure that is counted.
#[tokio::test]
async fn a_clone_is_tried_as_long_as_somebody_is_in_the_way() {
    let site = Site::new().await;
    let system = site.create("box").await;
    site.proxmox.hold_lock(FIRST, true);
    let worker = site.worker();
    let clones = || {
        let calls = site.proxmox.calls();
        calls.iter().filter(|call| kind(call) == FORWARD[0]).count()
    };
    until(|| clones() > 8).await;
    site.proxmox.hold_lock(FIRST, false);
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_clone_that_does_not_come_is_given_up() {
    for how in [How::LoseAnswer, How::WarnTask] {
        let site = Site::with(|_| {}, |timing| timing.clone = SHORT).await;
        // Longer than this test.
        site.proxmox.tasks_take(Duration::from_secs(3600));
        let system = site.create("box").await;
        let clone = site.proxmox.calls().len() + CLONES;
        site.proxmox.fail(clone, how);
        let worker = site.worker();
        until(|| site.proxmox.guests().contains(&FIRST)).await;
        site.proxmox.tasks_take(Duration::from_millis(1));
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        site.assert_whole(system, FIRST + 1, "").await;
        let touched = format!("/qemu/{FIRST}");
        assert!(!site
            .proxmox
            .changes()
            .iter()
            .any(|call| call.contains(&touched)));
        site.finish().await;
    }
}

#[tokio::test]
async fn clones_that_never_come_do_not_use_up_all_vmids() {
    let site = Site::new().await;
    let system = site.create("box").await;
    site.proxmox.fail_from(1, How::KillTask);
    let worker = site.worker();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("its VMID was taken each time"));
    worker.stop().await;
    site.assert_nothing(system, "").await;
    let ruins: Vec<u32> = site.proxmox.guests();
    assert_eq!(
        ruins,
        (FIRST..FIRST + 5).chain([TEMPLATE]).collect::<Vec<_>>()
    );
    site.finish().await;
}

#[tokio::test]
async fn a_guest_of_somebody_else_survives_going_back() {
    let theirs: [(&str, &str); 3] = [
        ("name", "theirs"),
        ("scsi0", "local-zfs:vm-8200-disk-0,size=8G"),
        ("scsi1", "local-zfs:vm-8200-disk-1,size=8G"),
    ];
    // Another guest has the VMID by now, in the pool or out of sight. In sight it
    // also counts if ours was never seen.
    let was_seen = "SELECT 1";
    let was_not = "UPDATE machines SET os_volume = NULL";
    for (pool, seen) in [
        (Some(POOL), was_seen),
        (None, was_seen),
        (Some(POOL), was_not),
    ] {
        let (site, system, _) = about_to_go_back().await;
        sqlx::query(seen).execute(site.pool()).await.unwrap();
        site.proxmox.remove(FIRST);
        site.proxmox.add_guest(FIRST, pool, &theirs);
        let (config, destroyed) = (site.proxmox.config(FIRST), site.proxmox.destroyed());
        let changes = site.proxmox.changes().len();
        fails(&site, system).await;
        assert_eq!(site.proxmox.config(FIRST), config, "{pool:?}");
        assert_eq!(site.proxmox.changes().len(), changes, "{pool:?}");
        assert_eq!(site.proxmox.destroyed(), destroyed, "{pool:?}");
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

#[tokio::test]
async fn a_disk_that_somebody_added_is_not_destroyed_and_nothing_else_is() {
    for (slot, value) in [
        ("scsi2", "local-zfs:vm-8200-disk-7,size=8G"),
        ("sata0", "local-zfs:vm-100-disk-0,size=8G"),
        ("unused0", "local-zfs:vm-8200-disk-7"),
        ("ide0", "local-zfs:vm-8201-cloudinit,media=cdrom"),
        // A second one, and one that no storage holds.
        ("sata1", "other:vm-8200-cloudinit,media=cdrom"),
        ("sata1", "/dev/disk/by-id/theirs,size=8G"),
        ("scsi0", "local-zfs:vm-8200-disk-7,size=8G"),
        ("scsi1", "local-zfs:vm-8200-disk-7,size=8G"),
    ] {
        let (site, system, _) = about_to_go_back().await;
        site.proxmox.set(FIRST, slot, value);
        let changes = site.proxmox.changes().len();
        fails(&site, system).await;
        assert_eq!(site.proxmox.changes().len(), changes, "{slot}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{slot}");
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

#[tokio::test]
async fn an_empty_cd_drive_is_no_disk() {
    let (site, system, _) = about_to_go_back().await;
    site.proxmox.set(FIRST, "ide0", "none,media=cdrom");
    fails(&site, system).await;
    site.assert_nothing(system, "").await;
    site.finish().await;
}

/// The service died before it saved which disks it made. It knows them by what
/// it asked for and by their names, and takes no others.
#[tokio::test]
async fn disks_that_were_not_saved_are_recognised_with_care() {
    let forget = "UPDATE machines SET os_volume = NULL, data_volume = NULL";
    let not_asked = "UPDATE jobs SET data = data - 'data_disk_asked'";
    let nothing = "SELECT 1";
    for (slot, value, more, is_ours) in [
        ("description", None, nothing, true),
        ("description", None, not_asked, false),
        ("scsi0", Some("local-zfs:vm-100-disk-0"), nothing, false),
        ("scsi1", Some("local-zfs:vm-100-disk-1"), nothing, false),
    ] {
        let (site, system, _) = about_to_go_back().await;
        if let Some(value) = value {
            site.proxmox.set(FIRST, slot, value);
        }
        for query in [forget, more] {
            sqlx::query(query).execute(site.pool()).await.unwrap();
        }
        fails(&site, system).await;
        match is_ours {
            true => site.assert_nothing(system, slot).await,
            false => {
                assert_eq!(site.proxmox.destroyed(), [""; 0], "{slot} {more}");
                assert_left_alone(&site, system).await;
            }
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn a_vm_with_the_tags_of_another_is_not_destroyed() {
    let (site, system, _) = about_to_go_back().await;
    let another = format!("triple-c;tcs-{}", uuid::Uuid::new_v4());
    site.proxmox.set(FIRST, "tags", &another);
    fails(&site, system).await;
    assert_eq!(site.proxmox.destroyed(), [""; 0]);
    assert_left_alone(&site, system).await;
    site.finish().await;
}

/// Even if it is free again: a clone that is late may still come.
#[tokio::test]
async fn a_vmid_that_was_given_up_is_not_taken_again() {
    let site = Site::new().await;
    let system = site.create("box").await;
    sqlx::query("UPDATE jobs SET data = jsonb_build_object('given_up', jsonb_build_array($1))")
        .bind(FIRST as i32)
        .execute(site.pool())
        .await
        .unwrap();
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST + 1, "").await;
    site.finish().await;
}

/// Proxmox would refuse most of it anyway, but not all.
#[tokio::test]
async fn nothing_is_changed_during_a_backup() {
    let (site, system, before) = about_to_go_back().await;
    site.proxmox.set(FIRST, "lock", "backup");
    let changes = site.proxmox.changes().len();
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before + 40).await;
    assert_eq!(site.proxmox.changes().len(), changes);
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    site.assert_nothing(system, "").await;
    site.finish().await;

    // The same on the way forward.
    let (site, _, before) = about_to_go_back().await;
    site.proxmox.power_off(FIRST);
    site.proxmox.set(FIRST, "lock", "backup");
    sqlx::query("UPDATE jobs SET step = 'start', step_since = now()")
        .execute(site.pool())
        .await
        .unwrap();
    let changes = site.proxmox.changes().len();
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before + 40).await;
    worker.stop().await;
    assert_eq!(site.proxmox.changes().len(), changes);
    site.finish().await;
}

/// However often it is looked at meanwhile.
#[tokio::test]
async fn a_clone_may_take_long() {
    let site = Site::new().await;
    let system = site.create("box").await;
    site.proxmox
        .lose_answer_to("/clone ", Duration::from_secs(2));
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// Each step may go wrong a few times.
#[tokio::test]
async fn refusals_are_counted_for_each_step() {
    let site = Site::new().await;
    let system = site.create("box").await;
    for text in ["/clone ", " scsi1=", "/status/start"] {
        site.proxmox.refuse(text, 3);
    }
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// The answer that named the task was lost.
#[tokio::test]
async fn a_disk_that_is_being_made_is_waited_for() {
    let site = Site::new().await;
    let system = site.create("box").await;
    let disks = || {
        let calls = site.proxmox.calls();
        calls.iter().filter(|call| kind(call) == FORWARD[3]).count()
    };
    site.proxmox
        .lose_answer_to(" scsi1=", Duration::from_millis(200));
    let worker = site.worker();
    until(|| disks() == 1).await;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(disks(), 1);
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// Starting would make what is pending, and use whatever is there.
#[tokio::test]
async fn a_vm_with_other_disks_is_not_started() {
    for (slot, value) in [
        ("scsi1", "local-zfs:vm-8200-disk-7,size=8G"),
        ("scsi0", "local-zfs:vm-8200-disk-7,size=8G"),
        ("scsi2", "local-zfs:vm-8200-disk-7,size=8G"),
        // Nobody has asked for these.
        ("unused0", "local-zfs:vm-8200-disk-7"),
        ("sata0", "/dev/disk/by-id/theirs,size=8G"),
    ] {
        let (site, system, _) = about_to_go_back().await;
        site.proxmox.power_off(FIRST);
        site.proxmox.set(FIRST, slot, value);
        sqlx::query("UPDATE jobs SET step = 'start', step_since = now()")
            .execute(site.pool())
            .await
            .unwrap();
        let changes = site.proxmox.changes().len();
        let worker = site.worker();
        let (state, error) = ended(site.pool(), system).await;
        assert_eq!(state, "failed", "{slot}");
        let expected = "its disks are not those it should have";
        assert!(error.unwrap().contains(expected), "{slot}");
        worker.stop().await;
        assert_eq!(site.proxmox.changes().len(), changes, "{slot}");
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

/// It never asked for a clone, so whatever has the VMID is not looked at.
#[tokio::test]
async fn a_vmid_that_was_only_reserved_is_let_go() {
    let site = Site::with(with_addresses, |_| {}).await;
    let system = site.create("box").await;
    sqlx::query("UPDATE machines SET vmid = $1")
        .bind(FIRST as i32)
        .execute(site.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET phase = 'back', error = 'a reason'")
        .execute(site.pool())
        .await
        .unwrap();
    // With our own marks, which nobody can explain.
    let description = triple_c_web::proxmox::description(site.state().installation, system);
    let theirs = [
        ("description", &*description),
        ("scsi0", "local-zfs:vm-8200-disk-0"),
    ];
    site.proxmox.add_guest(FIRST, Some(POOL), &theirs);
    let calls = site.proxmox.calls().len();
    fails(&site, system).await;
    assert_eq!(site.proxmox.calls().len(), calls);
    assert!(site.proxmox.guests().contains(&FIRST));
    let row = site.row(system).await;
    assert_eq!((row.vmid, row.address), (None, None));
    assert_eq!(row.failure.as_deref(), Some("a reason"));
    site.finish().await;
}

/// Whatever they did there would be destroyed.
#[tokio::test]
async fn nobody_works_on_a_system_that_is_not_ready() {
    let (site, system, _) = about_to_go_back().await;
    let ann = site.setup.ann().await;
    // It has enrolled, and is connected a moment later.
    until(|| site.state().hub.is_connected(system)).await;
    assert_eq!(site.shown(system).await["connected"], true);
    let path = format!("/api/systems/{}/terminals", system.0);
    let body = json!({ "kind": "bash", "name": "work" });
    let reply = ann.send(Method::POST, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.json()["error"], "the system is not ready yet");
    fails(&site, system).await;
    let mut destroyed = site.proxmox.destroyed();
    destroyed.sort();
    let of_vm = [
        format!("{STORAGE}:base-{TEMPLATE}-disk-0/vm-{FIRST}-disk-0"),
        format!("{STORAGE}:vm-{FIRST}-cloudinit"),
        format!("{STORAGE}:vm-{FIRST}-disk-1"),
    ];
    assert_eq!(destroyed, of_vm);
    site.finish().await;
}

#[tokio::test]
async fn a_verified_vm_is_never_removed_by_going_back() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let changes = site.proxmox.changes().len();
    let forced = sqlx::query(
        "UPDATE jobs SET state = 'waiting', phase = 'back', step = 'remove', finished_at = NULL,
             error = 'forced by the test'",
    );
    forced.execute(site.pool()).await.unwrap();
    fails(&site, system).await;
    assert_eq!(site.proxmox.changes().len(), changes);
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_lost_token_is_replaced() {
    let site = Site::with(|_| {}, |timing| timing.token = SHORT).await;
    site.inside.lock().unwrap().ignores = 2;
    let system = site.created("box").await;
    site.assert_whole(system, FIRST, "").await;
    let files = site.inside.lock().unwrap().files.clone();
    let tokens: Vec<&str> = files.iter().map(|f| f["token"].as_str().unwrap()).collect();
    assert_eq!(tokens.len(), 3);
    assert!(tokens[0] != tokens[1] && tokens[1] != tokens[2]);
    for token in tokens {
        let again = with_token(token, &new_credential());
        assert_eq!(authenticate(site.pool(), &again).await, None);
    }
    site.finish().await;
}

/// The next worker cannot know whether the VM got the token, and makes another.
#[tokio::test]
async fn a_token_of_a_worker_that_died_is_cancelled() {
    let site = Site::new().await;
    site.inside.lock().unwrap().ignores = 1;
    let system = site.create("box").await;
    let first = site.worker();
    until(|| site.proxmox.file(FIRST, ENROL_FILE).is_some()).await;
    first.kill().await;
    sqlx::query("UPDATE jobs SET data = data - 'delivered'")
        .execute(site.pool())
        .await
        .unwrap();
    expire_leases(site.pool()).await;
    let second = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    second.stop().await;
    let files = site.inside.lock().unwrap().files.clone();
    let old = with_token(files[0]["token"].as_str().unwrap(), &new_credential());
    assert_eq!(authenticate(site.pool(), &old).await, None);
    assert_eq!(site.good_credentials(system).await, 1);
    site.finish().await;
}

/// What is wrong with the machine, how long is waited for it, and a part of the
/// reason that the user is given.
type Wrong = (fn(&Site), fn(&mut MachineTiming), &'static str);

#[tokio::test]
async fn a_machine_that_does_not_come_up_is_removed_and_says_why() {
    let wrongs: [Wrong; 6] = [
        (
            |site| site.proxmox.on_start(|_| async {}),
            |t| t.enrol = SHORT,
            "did not connect",
        ),
        (
            |site| site.setup.fake.tmux().read_only = true,
            |t| t.workspace = SHORT,
            "cannot be written",
        ),
        (
            |site| site.setup.fake.tmux().user_id = Some(0),
            |t| t.workspace = SHORT,
            "as the user they should",
        ),
        (
            |site| site.setup.fake.tmux().protocol = Some(2),
            |t| t.workspace = SHORT,
            "another version",
        ),
        // Whatever starts is off again at once.
        (
            |site| {
                site.proxmox
                    .on_start(|vm| async move { vm.proxmox.unset(vm.vmid, "agent") })
            },
            |t| t.agent = SHORT,
            "",
        ),
        (
            |site| {
                site.proxmox.on_start(|vm| async move {
                    let config = vm.proxmox.config(vm.vmid);
                    assert!(config.contains_key("scsi1"));
                    vm.proxmox.power_off(vm.vmid);
                })
            },
            |t| t.agent = Duration::ZERO,
            "did not come up",
        ),
    ];
    let each = wrongs.map(|(wrong, timing, expected)| async move {
        let site = Site::with(with_addresses, timing).await;
        wrong(&site);
        let system = site.create("box").await;
        let worker = site.worker();
        let (state, error) = ended(site.pool(), system).await;
        let error = error.unwrap();
        assert_eq!(state, "failed", "{error}");
        assert!(error.contains(expected), "{error}");
        worker.stop().await;
        site.assert_nothing(system, &error).await;
        assert_eq!(site.proxmox.guests(), [TEMPLATE], "{error}");
        let shown = site.shown(system).await;
        assert_eq!(
            (&shown["state"], &shown["error"]),
            (&json!("failed"), &json!(error))
        );
        assert_eq!(site.row(system).await.failure, Some(error));
        site.finish().await;
    });
    futures_util::future::join_all(each).await;
}

/// Whether that is before the job makes a token, or while it does.
#[tokio::test]
async fn a_disconnect_wins_over_the_token_of_a_creation() {
    for is_at_work in [false, true] {
        let site = Site::new().await;
        let system = site.create("box").await;
        let mut tx = site.pool().begin().await.unwrap();
        let holder = process_id(&mut tx).await;
        systems::revoke_all(&mut tx, system).await.unwrap();
        let worker = match is_at_work {
            true => {
                let worker = site.worker();
                // It waits for the lock to make a token.
                wait_for_blocked(site.pool(), holder, 1).await;
                tx.commit().await.unwrap();
                worker
            }
            false => {
                tx.commit().await.unwrap();
                site.worker()
            }
        };
        let (state, error) = ended(site.pool(), system).await;
        worker.stop().await;
        assert_eq!(state, "failed", "{is_at_work}");
        assert!(error.unwrap().contains("disconnected"), "{is_at_work}");
        assert_eq!(site.inside.lock().unwrap().files.len(), 0);
        site.assert_nothing(system, "disconnected").await;
        site.finish().await;
    }
}

/// Not only when the VM would get another token.
#[tokio::test]
async fn a_creation_that_waits_for_its_machine_ends_with_a_disconnect() {
    let site = Site::new().await;
    site.inside.lock().unwrap().ignores = usize::MAX;
    let system = site.create("box").await;
    let worker = site.worker();
    until(|| !site.inside.lock().unwrap().files.is_empty()).await;
    let path = format!("/api/systems/{}/disconnect", system.0);
    let reply = site.setup.ann().await.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let (state, error) = ended(site.pool(), system).await;
    worker.stop().await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("disconnected"));
    site.assert_nothing(system, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_system_disconnected_too_early_is_not_finished() {
    let (site, system, _) = about_to_go_back().await;
    let path = format!("/api/systems/{}/disconnect", system.0);
    let reply = site.setup.ann().await.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    fails(&site, system).await;
    let shown = site.shown(system).await;
    let expected = "the system was disconnected before it was ready";
    assert_eq!(shown["error"], expected);
    site.assert_nothing(system, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_blocked_owner_gets_no_machine() {
    let site = Site::with(with_addresses, |timing| timing.enrol = SHORT).await;
    let ann = site.setup.ann().await;
    let system = site.create("box").await;
    sqlx::query("UPDATE users SET blocked = true WHERE id = $1")
        .bind(site.setup.ann)
        .execute(site.pool())
        .await
        .unwrap();
    let reply = site.ask(&ann, "other").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    fails(&site, system).await;
    site.assert_nothing(system, "").await;
    assert_eq!(site.proxmox.guests(), [TEMPLATE]);
    site.finish().await;
}

#[tokio::test]
async fn an_admin_learns_whether_systems_reach_proxmox() {
    for (exit, expected) in [
        (0, Some(true)),
        (1, Some(false)),
        (124, Some(false)),
        // Not known this time, but known before.
        (127, Some(true)),
    ] {
        let site = Site::new().await;
        if exit == 127 {
            sqlx::query("UPDATE platforms SET api_reachable = true")
                .execute(site.pool())
                .await
                .unwrap();
        }
        site.setup.fake.tmux().probe = Some(exit);
        site.created("box").await;
        let platform = platforms::find(site.pool(), site.platform).await.unwrap();
        assert_eq!(platform.api_reachable, expected, "{exit}");
        let port = site.proxmox.url.port().unwrap().to_string();
        let commands = site.setup.fake.tmux().commands.clone();
        let probe = commands.iter().find(|(_, command)| command[0] == "timeout");
        let (user, probe) = probe.unwrap();
        assert_eq!(
            (&**user, &probe[5..]),
            ("claude", &["127.0.0.1".to_owned(), port][..])
        );
        site.finish().await;
    }
}

async fn conflicts(site: &Site, client: &Client, name: &str, about: &str) {
    let reply = site.ask(client, name).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(reply.text().contains(about), "{}", reply.text());
}

#[tokio::test]
async fn the_platform_can_be_full() {
    for (field, room, about) in [
        ("max_running_cores", 5, "processor cores"),
        ("max_running_memory_mib", 9000, "memory"),
    ] {
        let site = Site::with(|platform| platform[field] = json!(room), |_| {}).await;
        let bob = add_user(site.pool(), "bob", false, &[]).await;
        let (ann, bob) = (site.setup.ann().await, site.setup.client(bob).await);
        let first = site.create("first").await;
        // Two at once for the last place.
        let both = tokio::join!(site.ask(&ann, "box"), site.ask(&bob, "box"));
        let mut statuses = [both.0.status, both.1.status];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::ACCEPTED, StatusCode::CONFLICT],
            "{field}"
        );
        conflicts(&site, &ann, "another", about).await;
        // Nothing is left of what was refused.
        let systems: i64 = sqlx::query_scalar("SELECT count(*) FROM systems")
            .fetch_one(site.pool())
            .await
            .unwrap();
        assert_eq!(systems, 2);

        sqlx::query("UPDATE machines SET wanted = 'stopped' WHERE system_id = $1")
            .bind(first)
            .execute(site.pool())
            .await
            .unwrap();
        site.create("another").await;
        site.finish().await;
    }
}

#[tokio::test]
async fn addresses_are_used_up_and_free_again() {
    let site = Site::with(with_addresses, |_| {}).await;
    let ann = site.setup.ann().await;
    let mut systems = Vec::new();
    for name in ["a", "b", "c"] {
        systems.push(site.create(name).await);
    }
    conflicts(&site, &ann, "d", "no address left").await;
    sqlx::query("UPDATE machines SET address = NULL WHERE system_id = $1")
        .bind(systems[1])
        .execute(site.pool())
        .await
        .unwrap();
    let fourth = site.create("d").await;
    let address = site.row(fourth).await.address.unwrap();
    assert_eq!(address.to_string(), "192.0.2.11");
    site.finish().await;
}

#[tokio::test]
async fn only_what_is_offered_can_be_created() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let post = async |body: Value| ann.send(Method::POST, "/api/systems", Some(body)).await;
    for bad in [
        json!({ "name": "box" }),
        json!({ "name": "box", "size_id": "1" }),
        json!({ "name": "box", "size_id": uuid::Uuid::new_v4() }),
        json!({ "name": " ", "size_id": site.size }),
        json!({ "name": "a\nb", "size_id": site.size }),
        json!({ "name": "box", "size_id": site.size, "vmid": 100 }),
    ] {
        let reply = post(bad.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    site.create("box").await;
    conflicts(&site, &ann, " box ", "already a system with this name").await;
    sqlx::query("UPDATE platforms SET enabled = false")
        .execute(site.pool())
        .await
        .unwrap();
    let reply = site.ask(&ann, "other").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json(), json!({ "error": "there is no such size" }));
    assert_eq!(site.proxmox.changes(), [""; 0]);
    site.finish().await;
}

/// An admin removes the size while somebody asks for it.
#[tokio::test]
async fn a_size_that_goes_meanwhile_is_not_used() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let mut admin = site.pool().begin().await.unwrap();
    platforms::find_for_update(&mut admin, site.platform)
        .await
        .unwrap();
    let asked = site.ask(&ann, "box");
    let removed = async {
        // The request waits for the platform by then.
        soon(async {
            let waiting = "SELECT count(*) FROM pg_stat_activity
                 WHERE wait_event_type = 'Lock' AND query LIKE '%platforms%FOR UPDATE%'
                   AND datname = current_database()
                   AND $1 = ANY(pg_blocking_pids(pid))";
            let own: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *admin)
                .await
                .unwrap();
            while sqlx::query_scalar::<_, i64>(waiting)
                .bind(own)
                .fetch_one(site.pool())
                .await
                .unwrap()
                == 0
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        platforms::delete_size(&mut admin, site.size).await.unwrap();
        admin.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(asked, removed);
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    assert_eq!(reply.json(), json!({ "error": "there is no such size" }));
    site.finish().await;
}

/// What went wrong before is not said of what is done now.
#[tokio::test]
async fn an_older_error_is_not_that_of_a_new_job() {
    let (site, system, _) = about_to_go_back().await;
    fails(&site, system).await;
    assert_ne!(site.shown(system).await["error"], Value::Null);
    let mut tx = site.pool().begin().await.unwrap();
    enqueue(&mut tx, system, JobKind::Start, json!({}), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(site.shown(system).await["error"], Value::Null);
    site.finish().await;
}

#[tokio::test]
async fn creating_is_limited() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let mut statuses = Vec::new();
    for _ in 0..40 {
        statuses.push(site.ask(&ann, "box").await.status);
    }
    assert_eq!(statuses[0], StatusCode::ACCEPTED);
    assert_eq!(statuses[39], StatusCode::TOO_MANY_REQUESTS);
    site.finish().await;
}
