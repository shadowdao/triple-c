//! What the owner calls a snapshot is shown to nobody else. The log belongs to the whole
//! process, so this is the only test here.

use axum::http::StatusCode;
use serde_json::json;
use tracing::Level;

mod common;

use common::creation::Site;
use common::log::Log;
use common::managed::done;
use common::snapshots::{admins, drops, path, rows, take_as, to_the_end};

const LABEL: &str = "label-that-must-not-leak";

#[tokio::test]
async fn the_label_stays_here() {
    let log = Log::capture(Level::TRACE);
    let site = Site::new().await;
    let system = site.created("box").await;
    let ann = site.setup.ann().await;
    let reply = take_as(&ann, system, json!({ "label": LABEL })).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert!(!reply.text().contains(LABEL));
    // One that is refused too.
    let bad = json!({ "label": format!("{LABEL}\u{7}") });
    let reply = take_as(&ann, system, bad).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(!reply.text().contains(LABEL));
    assert_eq!(to_the_end(&site, system).await, done());

    let listed = ann.get(&path(system)).await;
    assert_eq!(listed.json()["snapshots"][0]["label"], LABEL);
    let of_admin = admins(&site).await;
    assert_eq!(of_admin["snapshots"].as_array().unwrap().len(), 1);
    let id = rows(&site, system).await[0].id;
    assert_eq!(drops(&site, system, id).await, done());

    let table = async |query: &'static str| {
        let rows: Vec<String> = sqlx::query_scalar(query)
            .fetch_all(site.pool())
            .await
            .unwrap();
        assert!(!rows.is_empty());
        rows.join("\n")
    };
    let log = log.take();
    assert!(!log.is_empty());
    for (place, text) in [
        ("calls", site.proxmox.calls().join("\n")),
        ("activity", table("SELECT a::text FROM activity a").await),
        ("jobs", table("SELECT j::text FROM jobs j").await),
        ("admin's list", of_admin.to_string()),
        ("log", log),
    ] {
        assert!(!text.contains(LABEL), "it is in the {place}");
    }
    site.finish().await;
}
