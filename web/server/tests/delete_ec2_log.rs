//! That no system is forgotten without a word whose machine was not seen to end. In a test binary
//! of its own, which has the whole process's log to itself.

use std::time::Duration;

use tracing::Level;
use triple_c_web::machines::Power;
use triple_c_web::reconcile;

mod common;

use common::cloud::Cloud;
use common::log::Log;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_was_not_seen_to_end_is_in_the_log() {
    let log = Log::capture(Level::WARN);
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    for is_seen in [true, false] {
        let (system, id) = cloud.created("box").await;
        if !is_seen {
            cloud.ec2.hide(id.as_str(), 1_000_000_000);
            for _ in 0..3 {
                reconcile::once(cloud.state()).await;
            }
            assert_eq!(cloud.row(system).await.power, Some(Power::Missing));
        }
        log.take();
        cloud.ask_to_delete(system, "box").await;
        assert_eq!(cloud.run(system).await.0, "done");
        assert!(cloud.found(system).await.is_none());
        let text = log.take();
        let mut lines = text.lines();
        let is_told =
            lines.any(|line| line.contains("not seen it end") && line.contains(id.as_str()));
        assert_eq!(is_told, !is_seen, "{text}");
    }
    cloud.finish().await;
}
