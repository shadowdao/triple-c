//! Creations that are undone while the service or Proxmox goes away.

use std::time::Duration;

mod common;

use common::cases::*;
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::soon;
use common::proxmox::How;

/// The worker dies while it undoes a VM that is not complete, and has never run.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_half_made_vm_is_removed_whenever_the_service_dies() {
    // Up to here it was made. The last answer is lost.
    const MADE: [&str; 5] = [FORWARD[0], FORWARD[1], FORWARD[2], FORWARD[3], FORWARD[4]];
    let calls = (1..=30).map(At::Call).chain(BACK.map(At::First));
    let hit = all(pairs(calls.collect(), &MADE), |(call, made)| async move {
        let (site, system, before) = asked().await;
        let case = format!("after {made}, {call:?}");
        let last = At::First(made);
        last.when(&site, before, |proxmox, n| proxmox.fail(n, How::Late(HOUR)));
        let worker = site.worker();
        soon(async {
            while last.number(&site, before).is_none() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        worker.kill().await;
        expire_leases(site.pool()).await;
        go_to(&site, "back", "remove").await;

        let before = site.proxmox.calls().len();
        call.when(&site, before, |proxmox, n| proxmox.fail(n, How::Late(HOUR)));
        let worker = site.worker();
        soon(async {
            while call.number(&site, before).is_none()
                && ended_already(&site, system).await.is_none()
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        worker.kill().await;
        expire_leases(site.pool()).await;
        assert_eq!(fails(&site, system).await, "a reason", "{case}");
        site.assert_nothing(system, &case).await;
        assert_eq!(guests(&site), [0; 0], "{case}");
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    // It never ran, so there is nothing to stop.
    assert_all_hit(&BACK[1..], &hit);
}

/// It answers nothing for an hour, whatever the job was at.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn proxmox_may_be_away_for_an_hour() {
    all(FORWARD.map(At::First).into(), |call| async move {
        let (site, system, before) = asked().await;
        let case = format!("{call:?}");
        call.when(&site, before, |proxmox, n| proxmox.fail(n, How::Away(HOUR)));
        let worker = site.worker();
        let tries = async |phase: &str| {
            soon(async {
                let count = "SELECT tries FROM jobs WHERE phase = $1";
                while sqlx::query_scalar::<_, i32>(count)
                    .bind(phase)
                    .fetch_optional(site.pool())
                    .await
                    .unwrap()
                    .is_none_or(|tries| tries < 3)
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await;
        };
        // It is worth waiting for, so far.
        tries("forward").await;
        assert_eq!(site.shown(system).await["state"], "creating", "{case}");
        age(site.pool(), system, HOUR).await;
        tries("back").await;
        let shown = site.shown(system).await["error"].to_string();
        assert!(!shown.contains("administrator"), "{case}: {shown}");
        age(site.pool(), system, HOUR).await;
        soon(async {
            let shown = async || site.shown(system).await["error"].to_string();
            while !shown().await.contains("an administrator has to look") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        site.proxmox.recover();
        assert_eq!(ended(site.pool(), system).await.0, "failed", "{case}");
        worker.stop().await;
        site.assert_nothing(system, &case).await;
        assert_eq!(guests(&site), [0; 0], "{case}");
        let shown = site.shown(system).await["error"].to_string();
        assert!(!shown.contains("administrator"), "{case}: {shown}");
        site.finish().await;
        None
    })
    .await;
}
