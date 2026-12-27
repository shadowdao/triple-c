//! Going back to a snapshot while Proxmox gives a wrong answer to one of the calls, or none
//! from there on. The system does what it did before, or it is off, marked, and can go back
//! again.

use std::time::Duration;

use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;

mod common;

use common::cases::{all, assert_all_hit, hit, At, ONCE};
use common::jobs::{age, ended, HOUR};
use common::machine::until;
use common::managed::{does, done, is_waiting, reason, Does};
use common::proxmox::{never_two_moments, How, FIRST};
use common::rebuild::mixed;
use common::restore::{
    assert_as_before, assert_went_back, both, bytes, times, SINCE, THEN, UNCHANGED,
};
use common::restore_calls::{asked, calls, is_rollback, ROLLBACK, SETTINGS, SHUTDOWN, START};
use common::snapshots::{failed, goes_back, to_the_end};

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_answer_that_goes_wrong() {
    let cases = mixed(calls(true).await, &ONCE);
    let hit = all(cases, |(call, how): (At, How)| async move {
        let case = format!("{call:?} {how:?}");
        let (site, system, id, before) = asked(true).await;
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        let (state, error) = to_the_end(&site, system).await;
        let hit = hit(&site, before, call);
        match state.as_str() {
            "done" => assert_went_back(&site, system, id, true, &case).await,
            // Proxmox said no to the one call that is made only once.
            _ => {
                assert!(is_rollback(&hit), "{case}: {error:?}");
                assert_as_before(&site, system, id, &case).await;
                assert_eq!(times(&site, before, ROLLBACK), 1, "{case}");
            }
        }
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN, SETTINGS, START], &hit);
}

/// Proxmox stays away at any point. The job ends by itself. If nobody knows what became of
/// the disks the system is marked, and goes back once Proxmox is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn proxmox_away_for_an_hour_loses_nothing() {
    let hit = all(calls(true).await, |call: At| async move {
        let (site, system, id, before) = asked(true).await;
        let case = format!("{call:?}");
        call.when(&site, before, |proxmox, n| {
            proxmox.fail_from(n, How::Away(Duration::from_millis(1)))
        });
        let worker = site.worker();
        let limit = tokio::time::Instant::now() + Duration::from_secs(40);
        while is_waiting(&site, system).await {
            assert!(
                tokio::time::Instant::now() < limit,
                "{case}: it does not end"
            );
            if reason(&site, system).await.is_some() {
                age(site.pool(), system, HOUR).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        worker.stop().await;
        let (state, error) = ended(site.pool(), system).await;
        let hit = hit(&site, before, call);
        site.proxmox.recover();
        until(|| site.proxmox.is_idle()).await;
        if hit.is_none() {
            assert_eq!(state, "done", "{case}: {error:?}");
            site.finish().await;
            return hit;
        }
        let error = failed((state, error));
        let is_asked = times(&site, before, ROLLBACK) > 0;
        let is_marked = site.row(system).await.restore_unfinished;
        assert!(is_asked || !is_marked, "{case}");
        reconcile::once(site.state()).await;
        if is_marked {
            assert!(!error.contains(UNCHANGED), "{case}: {error}");
            assert!(!site.proxmox.is_running(FIRST), "{case}");
            assert_eq!(goes_back(&site, system, id).await, done(), "{case}");
            assert_went_back(&site, system, id, false, &case).await;
        } else {
            let row = site.row(system).await;
            let is_running = site.proxmox.is_running(FIRST);
            assert_eq!(row.power == Some(Power::Running), is_running, "{case}");
            assert_eq!(row.wanted == Wanted::Running, is_running, "{case}");
            assert!(!is_asked || !error.contains(UNCHANGED), "{case}: {error}");
            let expected = if is_asked { THEN } else { SINCE };
            assert_eq!(bytes(&site), both(expected), "{case}");
        }
        assert_eq!(does(&site, Does::Start, system).await, done(), "{case}");
        never_two_moments(&site.proxmox);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN, SETTINGS, START], &hit);
}
