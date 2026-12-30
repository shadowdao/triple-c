//! The activity log: who did what, to what, and how it went.
//!
//! Entries are never changed, but for the numbers of those that [`add_up`] makes, and are
//! removed only by [`prune`].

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

/// For how long [`add_up`] adds to the same entry.
const TOGETHER: Duration = Duration::from_secs(60);
/// From how many networks somebody has entries of their own in that time. Whoever has more
/// addresses than that could else fill the log.
const MOST_NETWORKS: usize = 4;

/// Records what a person can do many times a minute. Within a minute there is one entry for
/// the same person, action, target and result, from the same [`network`]: the numbers of its
/// `detail` are added up, and the rest stays that of the first. It is in the database at once,
/// so nothing that was done is missing if the service ends.
pub async fn add_up(tx: &mut Transaction<'_, Postgres>, entry: Entry) -> Result<()> {
    let target = entry.target.as_ref().and_then(|target| target.id);
    // Two at once would not see each other's.
    let what = format!("activity {:?} {} {target:?}", entry.actor.id, entry.action);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(what)
        .execute(&mut **tx)
        .await
        .context("cannot add up activity")?;
    let mut lately: Vec<(i64, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT id, address, detail FROM activity
         WHERE at > now() - make_interval(secs => $1) AND actor_id = $2 AND action = $3
             AND target_id IS NOT DISTINCT FROM $4 AND result = $5
         ORDER BY id",
    )
    .bind(TOGETHER.as_secs_f64())
    .bind(entry.actor.id)
    .bind(entry.action)
    .bind(target)
    .bind(entry.result.as_str())
    .fetch_all(&mut **tx)
    .await
    .context("cannot look into the activity log")?;
    let here = entry.actor.address.map(network);
    let from_here = |(_, address, _): &(_, Option<String>, _)| is_from(address.as_deref(), here);
    let at = match lately.iter().position(from_here) {
        Some(at) => at,
        None if lately.len() < MOST_NETWORKS => return record(tx, entry).await,
        None => lately.len() - 1,
    };
    let (id, _, mut detail) = lately.swap_remove(at);
    let more = entry.detail.as_object().into_iter().flatten();
    for (name, more) in more {
        if let (Some(sum), Some(more)) = (detail[name].as_u64(), more.as_u64()) {
            detail[name] = sum.saturating_add(more).into();
        }
    }
    sqlx::query("UPDATE activity SET detail = $1 WHERE id = $2")
        .bind(detail)
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot add up activity")?;
    Ok(())
}

/// Whether an address of the log is in this network. An unknown one is only the same as
/// another that is unknown.
fn is_from(address: Option<&str>, here: Option<IpAddr>) -> bool {
    address.map(|text| text.parse().map(network)).transpose() == Ok(here)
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
    Ok(addresses.iter().any(|one| is_from(one.as_deref(), here)))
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
