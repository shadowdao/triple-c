//! What an owner does with the snapshots of a system, and what is there afterwards.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::snapshots::{self, Snapshot, SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

use super::creation::Site;
use super::jobs::ended;
use super::managed::done;
use super::proxmox::FIRST;
use super::{Client, Reply};

pub type Ended = (String, Option<String>);

pub fn path(system: SystemId) -> String {
    format!("/api/systems/{}/snapshots", system.0)
}

pub async fn take_as(client: &Client, system: SystemId, body: Value) -> Reply {
    client.send(Method::POST, &path(system), Some(body)).await
}

pub async fn drop_as(client: &Client, system: SystemId, id: SnapshotId) -> Reply {
    let path = format!("{}/{}", path(system), id.0);
    client.send(Method::DELETE, &path, None).await
}

/// Ann asks for one, which nobody has begun.
pub async fn asks_to_take(site: &Site, system: SystemId) -> SnapshotId {
    let reply = take_as(&site.setup.ann().await, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let id: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    SnapshotId(id)
}

pub async fn asks_to_drop(site: &Site, system: SystemId, id: SnapshotId) {
    let reply = drop_as(&site.setup.ann().await, system, id).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
}

/// The system's name must be `box`.
pub async fn restore_as(client: &Client, system: SystemId, id: SnapshotId) -> Reply {
    let path = format!("{}/{}/restore", path(system), id.0);
    let body = Some(json!({ "name": "box" }));
    client.send(Method::POST, &path, body).await
}

pub async fn asks_to_go_back(site: &Site, system: SystemId, id: SnapshotId) {
    let reply = restore_as(&site.setup.ann().await, system, id).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
}

pub async fn goes_back(site: &Site, system: SystemId, id: SnapshotId) -> Ended {
    asks_to_go_back(site, system, id).await;
    to_the_end(site, system).await
}

/// Tries the system's last job to the end.
pub async fn to_the_end(site: &Site, system: SystemId) -> Ended {
    let worker = site.worker();
    let ended = ended(site.pool(), system).await;
    worker.stop().await;
    ended
}

pub async fn takes(site: &Site, system: SystemId) -> (SnapshotId, Ended) {
    let id = asks_to_take(site, system).await;
    (id, to_the_end(site, system).await)
}

pub async fn taken(site: &Site, system: SystemId) -> SnapshotId {
    let (id, ended) = takes(site, system).await;
    assert_eq!(ended, done());
    id
}

pub async fn drops(site: &Site, system: SystemId, id: SnapshotId) -> Ended {
    asks_to_drop(site, system, id).await;
    to_the_end(site, system).await
}

/// Why it failed, which it must have.
pub fn failed((state, error): Ended) -> String {
    assert_eq!(state, "failed", "{error:?}");
    error.unwrap()
}

pub async fn rows(site: &Site, system: SystemId) -> Vec<Snapshot> {
    snapshots::list(site.pool(), system).await.unwrap()
}

/// Each with its state, the newest first.
pub async fn states(site: &Site, system: SystemId) -> Vec<(SnapshotId, SnapshotState)> {
    let rows = rows(site, system).await;
    rows.into_iter().map(|row| (row.id, row.state)).collect()
}

pub fn name(id: SnapshotId) -> String {
    id.name().as_str().to_owned()
}

/// The names of all that the VM has at Proxmox.
pub fn there(site: &Site) -> Vec<String> {
    site.proxmox.snapshots(FIRST).into_keys().collect()
}

/// The calls since the first `before` that take or delete one.
pub fn asked(site: &Site, before: usize) -> Vec<String> {
    let calls = site.proxmox.calls().into_iter().skip(before);
    let changes = calls.filter(|call| !call.starts_with("GET ") && call.contains("/snapshot"));
    changes.collect()
}

/// What an admin is shown of the only system.
pub async fn admins(site: &Site) -> Value {
    let reply = site.admin.get("/api/admin/systems").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()[0].clone()
}

/// A row for a snapshot that the service knows nothing about yet.
pub async fn add_row(
    site: &Site,
    system: SystemId,
    state: &str,
    never_complete: bool,
) -> SnapshotId {
    let id = SnapshotId(Uuid::new_v4());
    sqlx::query(
        "INSERT INTO snapshots (id, system_id, state, never_complete) VALUES ($1, $2, $3, $4)",
    )
    .bind(id.0)
    .bind(system)
    .bind(state)
    .bind(never_complete)
    .execute(site.pool())
    .await
    .unwrap();
    id
}

pub async fn run(site: &Site, sql: &str) {
    let sql = sqlx::AssertSqlSafe(sql.to_owned());
    sqlx::query(sql).execute(site.pool()).await.unwrap();
}

/// The result and detail of each entry of the log for this, in order.
pub async fn entries(site: &Site, action: &str) -> Vec<(String, Value)> {
    let query = "SELECT result, detail FROM activity WHERE action = $1 ORDER BY id";
    let entries = sqlx::query_as(query).bind(action);
    entries.fetch_all(site.pool()).await.unwrap()
}
