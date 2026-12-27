//! Going back to a snapshot while the service stops at each of the calls. At the end both
//! disks are of then, and the system does what it did before.

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At};
use common::managed::{die, Dies, DEATHS};
use common::rebuild::mixed;
use common::restore::assert_went_back;
use common::restore_calls::{asked, calls, ROLLBACK, SETTINGS, SHUTDOWN, START};

async fn a_crash_at_any_point(runs: bool) {
    let calls = calls(runs).await;
    // What differs for a stopped one is only what is left out.
    let cases = match runs {
        true => pairs(calls, &DEATHS),
        false => mixed(calls, &DEATHS),
    };
    let hit = all(cases, move |(call, dies): (At, Dies)| async move {
        let case = format!("{call:?} {dies:?}");
        let (site, system, id, before) = asked(runs).await;
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        assert_went_back(&site, system, id, runs, &case).await;
        worker.stop().await;
        let hit = hit(&site, before, call);
        // Once more only if it died before it knew the task. That may be in a call after the
        // one that the test waited for.
        let calls = site.proxmox.calls().split_off(before);
        let asked: Vec<_> = calls.split(|call| call.ends_with(ROLLBACK)).collect();
        assert!((2..=3).contains(&asked.len()), "{case}: {calls:#?}");
        if let [_, between, _] = &asked[..] {
            let about = |what: &str| between.iter().any(|call| call.contains(what));
            assert!(!about(":qmrollback:"), "{case}: {between:#?}");
            // It looked for one that still runs.
            assert!(about("source=active"), "{case}: {between:#?}");
        }
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SETTINGS], &hit);
    if runs {
        assert_all_hit(&[SHUTDOWN, START], &hit);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_of_a_running_system() {
    a_crash_at_any_point(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_of_a_stopped_system() {
    a_crash_at_any_point(false).await;
}
