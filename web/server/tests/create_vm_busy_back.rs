//! Somebody else is at work on the VM while a failed creation is undone.

mod common;

use common::cases::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn somebody_elses_lock_makes_going_back_wait() {
    let cases = pairs(back().await, &[Busy::File, Busy::Backup]);
    all(cases, |(call, busy)| async move {
        let (site, system, before) = about_to_go_back().await;
        waits(&site, system, before, call, busy).await;
        assert_removed(&site, system, &format!("{call:?} {busy:?}")).await;
        site.finish().await;
        None
    })
    .await;
}
