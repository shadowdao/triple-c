//! What a creation leaves in the log and elsewhere. The log belongs to the whole
//! process, so this is the only test here.

use tracing::Level;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::log::Log;
use common::proxmox::{How, API_TOKEN, FIRST};

/// Every row of every table, as text.
async fn everything(site: &Site) -> String {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = current_schema()",
    )
    .fetch_all(site.pool())
    .await
    .unwrap();
    assert!(tables.iter().any(|table| table == "jobs"), "{tables:?}");
    let mut all = String::new();
    for table in tables {
        let query = format!("SELECT t::text FROM {table} t");
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(site.pool())
            .await
            .unwrap();
        all += &rows.join("\n");
    }
    all
}

#[tokio::test]
async fn the_token_is_only_in_the_file() {
    let log = Log::capture(Level::TRACE);
    let site = Site::with(|_| {}, |timing| timing.token = std::time::Duration::ZERO).await;
    // An interrupted clone, a token that is lost, and answers that are.
    site.inside.lock().unwrap().ignores = 1;
    let system = site.create("box").await;
    site.proxmox
        .fail(site.proxmox.calls().len() + 8, How::KillTask);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    let shown = site.shown(system).await.to_string();

    let files = site.inside.lock().unwrap().files.clone();
    assert!(files.len() >= 2);
    let (log, all) = (log.take(), everything(&site).await);
    let calls = site.proxmox.calls().join("\n");
    assert!(
        all.contains("triple-c-web") || all.contains("Home"),
        "{all}"
    );
    let mut secrets: Vec<&str> = files.iter().map(|f| f["token"].as_str().unwrap()).collect();
    let secret = API_TOKEN.split('=').nth(1).unwrap();
    secrets.push(secret);
    for secret in secrets {
        for (place, text) in [
            ("log", &log),
            ("tables", &all),
            ("calls", &calls),
            ("answer", &shown),
        ] {
            assert!(!text.contains(secret), "a secret is in the {place}");
        }
    }

    // What is left of the clone is for an admin to look at.
    let told = log.lines().find(|line| line.contains("ERROR")).unwrap();
    assert!(
        told.contains(&format!("look at VMID {FIRST} in Proxmox")),
        "{told}"
    );
    site.assert_whole(system, FIRST + 1, "").await;
    site.finish().await;
}
