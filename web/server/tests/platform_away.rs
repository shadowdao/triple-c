//! A job of a system whose platform cannot be looked up.

use std::time::Duration;

use serde_json::json;
use triple_c_web::jobs::{enqueue, JobKind};

mod common;

use common::cases::go_to;
use common::creation::Site;
use common::jobs::{actor, ended};
use common::machine::soon;

/// Also in a step that needs no platform, and on the way back: nobody can say whose it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_its_platform_a_job_is_tried_again_and_nothing_is_called() {
    for (kind, phase, step, end) in [
        (JobKind::Stop, "forward", "stop", "done"),
        (JobKind::Delete, "forward", "check", "done"),
        (JobKind::Delete, "forward", "forget", "done"),
        (JobKind::Delete, "back", "keep", "failed"),
    ] {
        let case = format!("{kind:?} {step}");
        let site = Site::new().await;
        let system = site.created("box").await;
        let mut tx = site.pool().begin().await.unwrap();
        enqueue(&mut tx, system, kind, json!({}), actor())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        go_to(&site, phase, step).await;
        sqlx::raw_sql("ALTER TABLE platforms RENAME TO platforms_away")
            .execute(site.pool())
            .await
            .unwrap();

        let before = site.proxmox.calls().len();
        let worker = site.worker();
        soon(async {
            let tried = "SELECT tries >= 3 FROM jobs WHERE state = 'waiting'";
            // Without a row the job has ended.
            while !sqlx::query_scalar::<_, bool>(tried)
                .fetch_one(site.pool())
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert_eq!(
            site.place(system).await,
            (step.into(), phase.into()),
            "{case}"
        );
        assert_eq!(site.proxmox.calls().len(), before, "{case}");

        sqlx::raw_sql("ALTER TABLE platforms_away RENAME TO platforms")
            .execute(site.pool())
            .await
            .unwrap();
        assert_eq!(ended(site.pool(), system).await.0, end, "{case}");
        worker.stop().await;
        site.finish().await;
    }
}
