//! The activity log: who did what, to what, and how it went.
//!
//! Append-only: entries are never changed, and are removed only by [`prune`].

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::client_address::network;

/// The most rows one call to [`list`] returns.
const MAX_PAGE: u32 = 200;

/// Who acted. `id` is `None` when no known user did.
#[derive(Debug, Clone)]
pub struct Actor {
    pub id: Option<Uuid>,
    pub label: String,
    /// Where their request came from. `None` if no request caused the entry.
    pub address: Option<IpAddr>,
    /// Whose API token it was, if that acted: `id` and `label` are the token's.
    pub token_of: Option<Maker>,
}

/// Who had made a token.
#[derive(Debug, Clone)]
pub struct Maker {
    pub id: Uuid,
    pub label: String,
}

/// What was acted on.
#[derive(Debug, Clone)]
pub struct Target {
    pub kind: &'static str,
    pub id: Option<Uuid>,
    pub label: String,
}

#[derive(Debug, Clone, Copy)]
pub enum Outcome {
    Ok,
    Refused,
    Failed,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Refused => "refused",
            Outcome::Failed => "failed",
        }
    }
}

/// One thing that happened.
#[derive(Debug, Clone)]
pub struct Entry {
    pub actor: Actor,
    pub action: &'static str,
    pub target: Option<Target>,
    pub result: Outcome,
    /// Free-form context, stored and shown as it is. It must never hold a
    /// secret value, and neither may any other field of an entry.
    pub detail: serde_json::Value,
}

/// A stored entry.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Row {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub actor_id: Option<Uuid>,
    pub actor_label: String,
    /// `token`, or `None` for a person and for the service itself.
    pub actor_kind: Option<String>,
    /// Who had made the token.
    pub token_maker_id: Option<Uuid>,
    pub token_maker_label: Option<String>,
    pub action: String,
    pub target_kind: Option<String>,
    pub target_id: Option<Uuid>,
    pub target_label: Option<String>,
    pub result: String,
    pub detail: serde_json::Value,
    pub address: Option<String>,
}

/// Adds an entry. Pass the transaction that makes the change being recorded,
/// so that neither can be saved without the other.
pub async fn record(tx: &mut Transaction<'_, Postgres>, entry: Entry) -> Result<()> {
    let (kind, id, label) = match entry.target {
        Some(target) => (Some(target.kind), target.id, Some(target.label)),
        None => (None, None, None),
    };
    let (maker_id, maker_label) = entry.actor.token_of.map(|of| (of.id, of.label)).unzip();
    sqlx::query(
        "INSERT INTO activity
             (actor_id, actor_label, action, target_kind, target_id, target_label, result, detail,
              address, actor_kind, token_maker_id, token_maker_label)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(entry.actor.id)
    .bind(entry.actor.label)
    .bind(entry.action)
    .bind(kind)
    .bind(id)
    .bind(label)
    .bind(entry.result.as_str())
    .bind(entry.detail)
    .bind(entry.actor.address.map(|address| address.to_string()))
    .bind(maker_id.map(|_| "token"))
    .bind(maker_id)
    .bind(maker_label)
    .execute(&mut **tx)
    .await
    .context("cannot record activity")?;
    Ok(())
}

/// Whether there is an entry of `actor` having done that within this time, by the
/// database's clock, which also dates the entries, and from the same [`network`]: from
/// elsewhere it may be somebody else, with a session that is not theirs.
pub async fn did_lately(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    action: &str,
    within: Duration,
) -> Result<bool> {
    let addresses: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT DISTINCT address FROM activity
         WHERE at > now() - make_interval(secs => $3) AND actor_id = $1 AND action = $2",
    )
    .bind(actor.id)
    .bind(action)
    .bind(within.as_secs_f64())
    .fetch_all(&mut **tx)
    .await
    .context("cannot look into the activity log")?;
    let here = actor.address.map(network);
    // An unknown address is the same only as an unknown one.
    let from = |address: Option<String>| address.map(|text| text.parse().map(network)).transpose();
    Ok(addresses.into_iter().any(|one| from(one) == Ok(here)))
}

/// Entries newest first, at most 200. `before` is the last id of the page
/// already seen.
pub async fn list(pool: &PgPool, before: Option<i64>, limit: u32) -> Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT id, at, actor_id, actor_label, actor_kind, token_maker_id, token_maker_label,
                action, target_kind, target_id, target_label, result, detail, address
         FROM activity
         WHERE $1::bigint IS NULL OR id < $1
         ORDER BY id DESC
         LIMIT $2",
    )
    .bind(before)
    .bind(i64::from(limit.min(MAX_PAGE)))
    .fetch_all(pool)
    .await
    .context("cannot list activity")
}

/// Removes entries older than `older_than`, and says how many there were.
pub async fn prune(pool: &PgPool, older_than: Duration) -> Result<u64> {
    let done = sqlx::query("DELETE FROM activity WHERE at < now() - make_interval(secs => $1)")
        .bind(older_than.as_secs_f64())
        .execute(pool)
        .await
        .context("cannot prune activity")?;
    Ok(done.rows_affected())
}
