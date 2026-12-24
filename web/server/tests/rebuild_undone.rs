//! From some call to Proxmox on everything goes wrong. The system has the new
//! machine afterwards or the old one, and never a third.

use std::time::Duration;

mod common;

use common::cases::{all, assert_all_hit, ended_already, hit, is_back, At};
use common::jobs::{age, ended, HOUR};
use common::machine::soon;
use common::proxmox::How;
use common::rebuild::*;

/// From the `call`-th call on everything goes wrong, until the job goes back or
/// cannot any more.
async fn new_or_old(call: At, how: How) -> Option<String> {
    let (site, before) = asked().await;
    let system = before.system;
    let case = format!("from {call:?} {how:?}");
    call.when(&site, before.calls, move |p, n| p.fail_from(n, how));
    let worker = site.worker();
    soon(async {
        while ended_already(&site, system).await.is_none() && !is_back(&site, system).await {
            let begun = call.number(&site, before.calls);
            if begun.is_some_and(|begun| site.proxmox.calls().len() > begun + 20) {
                if site.place(system).await.0 == "clean" {
                    break;
                }
                // What nobody counts goes on until the step's time is over.
                age(site.pool(), system, HOUR).await;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    site.proxmox.recover();
    let (state, error) = ended(site.pool(), system).await;
    worker.stop().await;
    match state == "done" {
        true => assert_new(&site, &before, &case).await,
        false => {
            assert!(error.is_some(), "{case}");
            assert_old(&site, &before, &case).await;
        }
    }
    let hit = hit(&site, before.calls, call);
    site.finish().await;
    hit
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_failure_leaves_the_new_machine_or_the_old() {
    let how = [
        How::Refuse(500),
        How::LoseAnswer,
        How::FailTask,
        How::KillTask,
    ];
    let cases = mixed(forward().await, &how);
    let hit = all(cases, |(call, how)| new_or_old(call, how)).await;
    assert_all_hit(&FORWARD, &hit);
}

/// It answers nothing for an hour, whatever the job was at.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn proxmox_away_for_an_hour_loses_nothing() {
    all(FORWARD.map(At::First).into(), |call| async move {
        let (site, before) = asked().await;
        let system = before.system;
        let case = format!("{call:?}");
        call.when(&site, before.calls, |p, n| p.fail(n, How::Away(HOUR)));
        let worker = site.worker();
        let tries = async || {
            sqlx::query_scalar::<_, i32>("SELECT tries FROM jobs WHERE state = 'waiting'")
                .fetch_optional(site.pool())
                .await
                .unwrap()
        };
        soon(async {
            while tries().await.is_none_or(|tries| tries < 3) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        assert_eq!(shown(&site, &before).await.0, "rebuilding", "{case}");
        let is_past = site.place(system).await.0 == "clean";
        // While it goes forward.
        age(site.pool(), system, HOUR).await;
        if !is_past {
            // The first step back is about nobody but this service.
            reaches(&site, &before, "restore").await;
            age(site.pool(), system, HOUR).await;
            soon(async {
                let help = "an administrator has to look";
                while !shown(&site, &before).await.1.contains(help) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
        }
        site.proxmox.recover();
        let state = ended(site.pool(), system).await.0;
        worker.stop().await;
        match is_past {
            true => {
                assert_eq!(state, "done", "{case}");
                assert_new(&site, &before, &case).await;
            }
            false => {
                assert_eq!(state, "failed", "{case}");
                assert_old(&site, &before, &case).await;
                let error = shown(&site, &before).await.1;
                assert!(!error.contains("administrator"), "{case}: {error}");
            }
        }
        site.finish().await;
        None
    })
    .await;
}
