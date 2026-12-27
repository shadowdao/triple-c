//! Going back to a snapshot with a task that is cut off after the first disk, while the
//! service stops at each of the calls.

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At};
use common::managed::{die, done, Dies, DEATHS};
use common::proxmox::FIRST;
use common::restore::{assert_between, assert_went_back, times};
use common::restore_calls::{asked, calls, is_rollback, ROLLBACK, SHUTDOWN};
use common::snapshots::goes_back;

/// The task is cut off after the first disk, and the service stops at any point. It never
/// starts the system, and never says that nothing was changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_around_a_task_that_is_cut_off() {
    let cases = pairs(calls(true).await, &DEATHS);
    let hit = all(cases, |(call, dies): (At, Dies)| async move {
        let case = format!("{call:?} {dies:?}");
        let (site, system, id, before) = asked(true).await;
        site.proxmox.cut_next_task_after(1);
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        let starts = times(&site, 0, "/status/start");
        assert_between(&site, system, starts, &case).await;
        worker.stop().await;
        assert_eq!(times(&site, before, "/status/start"), 0, "{case}");
        let hit = hit(&site, before, call);
        // One that was never made does not count.
        let made = times(&site, before, ROLLBACK);
        let is_lost = is_rollback(&hit) && matches!(dies, Dies::Before);
        assert_eq!(made, 1 + usize::from(is_lost), "{case}");
        site.proxmox.unlock(FIRST);
        assert_eq!(goes_back(&site, system, id).await, done(), "{case}");
        assert_went_back(&site, system, id, false, &case).await;
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN], &hit);
}
