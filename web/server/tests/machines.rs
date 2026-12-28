//! What the database knows of machines, and what is made of it.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use triple_c_web::activity::Actor;
use triple_c_web::error::ApiError;
use triple_c_web::jobs::{Job, JobId, JobKind, Phase};
use triple_c_web::machines::{self, Machine, Needs, Power, SystemState, Wanted};
use triple_c_web::platforms::Kind;
use triple_c_web::platforms::{self, Addressing, Platform, ProxmoxPlatform, Size};
use triple_c_web::proxmox::BridgeName;
use triple_c_web::systems::{self, SystemId};
use uuid::Uuid;

mod common;

use common::add_user;
use common::creation::{with_addresses, Site};
use common::enrol::{add_system, enrol};
use common::proxmox::vmid;

fn machine(power: Option<Power>, since: DateTime<Utc>) -> Machine {
    Machine {
        system: SystemId(Uuid::nil()),
        platform: Uuid::nil(),
        platform_name: "Home".into(),
        kind: Kind::Proxmox,
        cores: 2,
        memory_mib: 4096,
        data_gib: 20,
        image: "registry.example.com/workspace:1".into(),
        vmid: Some(vmid(8200)),
        instance: None,
        instance_type: None,
        launch_job: None,
        address: None,
        os_volume: None,
        data_volume: None,
        leftovers: Vec::new(),
        unknown_disks: json!([]),
        data_ready: true,
        wanted: Wanted::Running,
        power,
        power_since: Some(since),
        failure: None,
        restore_unfinished: false,
        seen_lock: None,
    }
}

fn job(kind: JobKind, phase: Phase) -> Job {
    Job {
        id: JobId(Uuid::nil()),
        system: SystemId(Uuid::nil()),
        kind,
        phase,
        step: "a".into(),
        data: json!({}),
        error: None,
        actor: Actor {
            id: None,
            label: "ann".into(),
            address: None,
            token_of: None,
        },
        created_at: Utc::now(),
    }
}

#[test]
fn states_are_told_apart() {
    use SystemState::*;
    let now = Utc::now();
    let (just_now, before) = (now - TimeDelta::seconds(299), now - TimeDelta::seconds(300));
    let running = |since| machine(Some(Power::Running), since);
    let other = |power| machine(power, just_now);
    for (machine, connected, expected) in [
        (running(just_now), false, Starting),
        (running(just_now), true, Running),
        (running(before), true, Running),
        (running(before), false, Unreachable),
        (other(Some(Power::Stopped)), false, Stopped),
        // The connection ends a little later than the machine.
        (other(Some(Power::Stopped)), true, Stopped),
        (other(Some(Power::Missing)), false, Failed),
        (other(Some(Power::Missing)), true, Failed),
        (other(None), true, Running),
        (other(None), false, Unreachable),
    ] {
        let state = |machine: &Machine, job: Option<Job>| {
            machines::state(machine, job.as_ref(), connected, now)
        };
        assert_eq!(state(&machine, None), expected, "{machine:?}");
        let mut broken = machine.clone();
        broken.failure = Some("a reason".into());
        assert_eq!(state(&broken, None), Failed, "{machine:?}");
        // Whatever it was before, it is the job that counts.
        for (kind, expected) in [
            (JobKind::Create, Creating),
            (JobKind::Start, Starting),
            (JobKind::Stop, Stopping),
            (JobKind::Rebuild, Rebuilding),
            (JobKind::Restore, Restoring),
            (JobKind::Delete, Deleting),
            // As if there was none.
            (
                JobKind::SetUp,
                machines::state(&machine, None, connected, now),
            ),
            (
                JobKind::Snapshot,
                machines::state(&machine, None, connected, now),
            ),
            (
                JobKind::DropSnapshot,
                machines::state(&machine, None, connected, now),
            ),
        ] {
            for phase in [Phase::Forward, Phase::Back] {
                let job = || Some(job(kind, phase));
                assert_eq!(state(&machine, job()), expected, "{kind:?}");
                let of_broken =
                    if [JobKind::SetUp, JobKind::Snapshot, JobKind::DropSnapshot].contains(&kind) {
                        Failed
                    } else {
                        expected
                    };
                assert_eq!(state(&broken, job()), of_broken, "{kind:?}");
            }
        }
    }
    let all = [
        Creating,
        Starting,
        Running,
        Unreachable,
        Stopping,
        Stopped,
        Rebuilding,
        Restoring,
        Deleting,
        Failed,
    ];
    let names: BTreeSet<&str> = all.iter().map(|state| state.as_str()).collect();
    assert_eq!(names.len(), all.len());
}

/// Otherwise two would each have the last room: on the platform, or of what one
/// user may have, wherever.
#[tokio::test]
async fn nobody_else_is_admitted_meanwhile() {
    let site = Site::new().await;
    let needs = Needs {
        new_system: true,
        cores: 1,
        memory_mib: 1,
    };
    let (home, ann) = (site.platform, site.setup.ann);
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let like = platforms::find(site.pool(), home).await.unwrap();
    let like = like.on_proxmox().unwrap();
    let mut other = like.clone();
    (other.id, other.name) = (Uuid::new_v4(), "Other".into());
    save(&site, &other).await;
    for (platform, owner, waits) in [
        (home, bob, true),
        (other.id, ann, true),
        (other.id, bob, false),
    ] {
        let mut first = site.pool().begin().await.unwrap();
        machines::admit(&mut first, home, ann, needs).await.unwrap();
        let mut second = site.pool().begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout = '100ms'")
            .execute(&mut *second)
            .await
            .unwrap();
        let admitted = machines::admit(&mut second, platform, owner, needs).await;
        match waits {
            true => assert!(
                matches!(admitted, Err(ApiError::Internal(_))),
                "{admitted:?}"
            ),
            false => admitted.unwrap(),
        }
    }
    site.finish().await;
}

/// A platform like `like` whose range is `first` to `last`.
fn platform(like: &ProxmoxPlatform, name: &str, first: u8, last: u8) -> ProxmoxPlatform {
    let mut platform = like.clone();
    platform.id = Uuid::new_v4();
    platform.name = name.into();
    set_range(&mut platform, first, last);
    platform
}

fn set_range(platform: &mut ProxmoxPlatform, first: u8, last: u8) {
    let Addressing::Static(range) = &mut platform.network.addressing else {
        panic!("it has no addresses");
    };
    range.first = Ipv4Addr::new(192, 0, 2, first);
    range.last = Ipv4Addr::new(192, 0, 2, last);
}

async fn save(site: &Site, platform: &ProxmoxPlatform) {
    let mut tx = site.pool().begin().await.unwrap();
    platforms::save(&mut tx, &Platform::from(platform.clone()))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Adds a machine on the platform, and gives its address.
async fn add_on(tx: &mut Transaction<'_, Postgres>, owner: Uuid, on: &ProxmoxPlatform) -> String {
    let name = format!("box-{}", Uuid::new_v4().simple());
    let system = systems::create(tx, owner, &name).await.unwrap();
    let size = Size {
        id: Uuid::nil(),
        platform_id: on.id,
        name: "Small".into(),
        cores: 1,
        memory_mib: 2048,
        data_gib: 1,
        instance_type: None,
    };
    machines::add(tx, system.id, &Platform::from(on.clone()), &size)
        .await
        .unwrap();
    sqlx::query_scalar("SELECT address FROM machines WHERE system_id = $1")
        .bind(system.id)
        .fetch_one(&mut **tx)
        .await
        .unwrap()
}

/// The first platform's range was moved, and its machine keeps its address.
#[tokio::test]
async fn an_address_that_a_neighbour_still_has_is_not_given_out() {
    let site = Site::with(with_addresses, |_| {}).await;
    let ann = site.setup.ann;
    let first = platforms::find(site.pool(), site.platform).await.unwrap();
    let mut first = first.on_proxmox().unwrap();
    set_range(&mut first, 10, 15);
    save(&site, &first).await;
    let mut tx = site.pool().begin().await.unwrap();
    assert_eq!(add_on(&mut tx, ann, &first).await, "192.0.2.10");
    tx.commit().await.unwrap();
    set_range(&mut first, 20, 30);
    save(&site, &first).await;

    let mut port = platform(&first, "Port", 10, 15);
    port.url.set_port(Some(1)).unwrap();
    let mut bridge = platform(&first, "Bridge", 10, 15);
    bridge.bridge = BridgeName::new("vmbr7").unwrap();
    for (on, expected) in [
        (platform(&first, "Same", 10, 15), "192.0.2.11"),
        (port, "192.0.2.11"),
        // Another bridge may be another network.
        (bridge, "192.0.2.10"),
    ] {
        save(&site, &on).await;
        // Nothing is kept, so that each has the same choice.
        let mut tx = site.pool().begin().await.unwrap();
        assert_eq!(add_on(&mut tx, ann, &on).await, expected, "{}", on.name);
    }
    site.finish().await;
}

/// Each has locked its own platform only.
#[tokio::test]
async fn two_neighbours_do_not_give_out_one_address_at_a_time() {
    let site = Site::with(with_addresses, |_| {}).await;
    let ann = site.setup.ann;
    let first = platforms::find(site.pool(), site.platform).await.unwrap();
    let first = first.on_proxmox().unwrap();
    // Nobody can save this, so whoever adds must see to it alone.
    let one = platform(&first, "One", 10, 15);
    let two = platform(&first, "Two", 10, 15);
    save(&site, &one).await;
    save(&site, &two).await;
    let mut early = site.pool().begin().await.unwrap();
    let mut late = site.pool().begin().await.unwrap();
    let given = add_on(&mut early, ann, &one).await;
    let (other, ()) = tokio::join!(add_on(&mut late, ann, &two), async {
        // The other is at it by now, and waits or has not seen this one.
        tokio::time::sleep(Duration::from_millis(300)).await;
        early.commit().await.unwrap();
    });
    assert_ne!(given, other);
    late.commit().await.unwrap();
    site.finish().await;
}

#[tokio::test]
async fn what_may_run_is_added_up_for_each_platform() {
    let site = Site::with(
        |platform| {
            platform["max_running_cores"] = json!(6);
            platform["max_running_memory_mib"] = json!(10000);
        },
        |_| {},
    )
    .await;
    let system = site.create("box").await;
    let row = site.row(system).await;
    assert_eq!((row.cores, row.memory_mib, row.data_gib), (2, 4096, 20));
    assert_eq!((row.wanted, row.power), (Wanted::Running, None));
    assert_eq!(row.image, "registry.example.com/workspace:1");
    for (cores, memory_mib, fits) in [
        (4, 5904, true),
        (5, 1, false),
        (1, 5905, false),
        (i32::MAX, 1, false),
        (1, i32::MAX, false),
    ] {
        let mut tx = site.pool().begin().await.unwrap();
        let needs = Needs {
            new_system: false,
            cores,
            memory_mib,
        };
        let admitted = machines::admit(&mut tx, site.platform, site.setup.ann, needs).await;
        match fits {
            true => admitted.unwrap(),
            false => assert!(matches!(admitted, Err(ApiError::Conflict(_))), "{needs:?}"),
        }
    }
    let mut tx = site.pool().begin().await.unwrap();
    let needs = Needs {
        new_system: true,
        cores: 1,
        memory_mib: 1,
    };
    let nowhere = machines::admit(&mut tx, Uuid::new_v4(), site.setup.ann, needs).await;
    assert!(matches!(nowhere, Err(ApiError::NotFound)));
    drop(tx);
    site.finish().await;
}

#[tokio::test]
async fn a_system_without_a_machine_has_none() {
    let site = Site::new().await;
    let by_hand = add_system(site.pool(), site.setup.ann, "by hand").await;
    let system = site.create("box").await;
    assert_eq!(machines::find(site.pool(), by_hand).await.unwrap(), None);
    let both = machines::find_all(site.pool(), &[by_hand, system]).await;
    let both: Vec<SystemId> = both.unwrap().into_keys().collect();
    assert_eq!(both, [system]);
    // It goes with its system.
    sqlx::query("DELETE FROM systems WHERE id = $1")
        .bind(system)
        .execute(site.pool())
        .await
        .unwrap();
    assert_eq!(machines::find(site.pool(), system).await.unwrap(), None);
    site.finish().await;
}

#[tokio::test]
async fn the_newest_good_credential_is_the_one_that_enrolled() {
    let pool = common::test_db().await;
    let ann = common::add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let other = add_system(&pool, ann, "other").await;
    enrol(&pool, other).await;
    let enrolled = async |except| {
        let found = systems::enrolled(&pool, system, except).await;
        found.unwrap()
    };
    assert_eq!(enrolled(None).await, None);

    let (_, old, active) = enrol(&pool, system).await;
    assert_eq!(enrolled(None).await, Some((old, active)));
    assert_eq!(enrolled(Some(old)).await, None);
    let (_, new, pending) = enrol(&pool, system).await;
    assert_ne!(active, pending);
    assert_eq!(enrolled(None).await, Some((new, pending)));
    assert_eq!(enrolled(Some(old)).await, Some((new, pending)));
    assert_eq!(enrolled(Some(new)).await, Some((old, active)));

    let mut tx = pool.begin().await.unwrap();
    systems::revoke_all(&mut tx, system).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(enrolled(None).await, None);
    common::drop_test_db(pool).await;
}
