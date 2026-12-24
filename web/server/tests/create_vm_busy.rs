//! Somebody else is at work on the VM while it is made.

mod common;

use common::cases::*;
use common::jobs::ended;
use common::proxmox::FIRST;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn somebody_elses_lock_makes_every_call_wait() {
    let cases = pairs(forward().await, &[Busy::File, Busy::Backup]);
    all(cases, |(call, busy)| async move {
        let (site, system, before) = asked().await;
        let case = format!("{call:?} {busy:?}");
        waits(&site, system, before, call, busy).await;
        assert_eq!(
            ended(site.pool(), system).await,
            ("done".into(), None),
            "{case}"
        );
        assert_eq!(guests(&site), [FIRST], "{case}");
        site.assert_whole(system, FIRST, &case).await;
        site.finish().await;
        None
    })
    .await;
}
