//! Going back to a snapshot while the service stops at each of the calls. At the end both
//! disks are of then, and the system does what it did before.

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At};
use common::managed::{die, Dies, DEATHS};
use common::rebuild::mixed;
use common::restore::{assert_went_back, times};
use common::restore_calls::{asked, calls, is_rollback, ROLLBACK, SETTINGS, SHUTDOWN, START};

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
        // Once more only if it died in that very call, and does not know the task.
        let most = 1 + usize::from(is_rollback(&hit));
        let all = times(&site, before, ROLLBACK);
        assert!((1..=most).contains(&all), "{case}: {all}");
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
