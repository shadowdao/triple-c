//! The browsers that are to be told, in the database.

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::crypt::Receiver;
use super::hosts::{self, Service};
use crate::auth::CurrentUser;
use crate::crypto::Sealer;
use crate::error::ApiError;

/// The most that a user can have.
pub const MOST_PER_USER: i64 = 10;
/// How long a browser is told that nobody has opened a page in.
const KEPT: TimeDelta = TimeDelta::days(60);

/// What a browser gives to whoever may send to it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

/// Where to send, and for whom.
pub(super) struct Target {
    pub(super) url: Url,
    pub(super) service: Service,
    pub(super) receiver: Receiver,
}

impl Subscription {
    /// `None` if it is none that this service would send to.
    pub(super) fn target(&self, added: &[String]) -> Option<Target> {
        let (url, service) = hosts::service(&self.endpoint, added)?;
        let receiver = Receiver::new(&self.p256dh, &self.auth)?;
        Some(Target {
            url,
            service,
            receiver,
        })
    }

    /// Says which of its parts is wrong, and never what it was.
    pub fn check(&self, added: &[String]) -> Result<(), ApiError> {
        if hosts::service(&self.endpoint, added).is_none() {
            return Err(ApiError::Invalid(
                "this browser's push service is not one that this service sends to; an admin can \
                 add it"
                    .into(),
            ));
        }
        if self.target(added).is_none() {
            return Err(ApiError::Invalid(
                "p256dh and auth must be the keys that the browser gave".into(),
            ));
        }
        Ok(())
    }
}

fn hash(endpoint: &str) -> Vec<u8> {
    Sha256::digest(endpoint.as_bytes()).to_vec()
}

fn context(id: Uuid, user: Uuid) -> String {
    format!("device:{id}:{user}")
}

/// What a device wants to be told of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choices {
    pub needs_you: bool,
    pub ended: bool,
}

/// A device in the list of its user.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Listed {
    pub id: Uuid,
    pub name: String,
    pub needs_you: bool,
    pub ended: bool,
    pub created_at: DateTime<Utc>,
    pub visited_at: DateTime<Utc>,
}

pub async fn list(pool: &PgPool, user: Uuid, now: DateTime<Utc>) -> Result<Vec<Listed>> {
    sqlx::query_as(
        "SELECT id, name, needs_you, ended, created_at, visited_at FROM devices
         WHERE user_id = $1 AND visited_at > $2 ORDER BY created_at, id",
    )
    .bind(user)
    .bind(now - KEPT)
    .fetch_all(pool)
    .await
    .context("cannot list devices")
}

/// Whether [`add`] made another one.
pub struct Added {
    pub id: Uuid,
    pub is_new: bool,
}

/// Adds the browser that `user` asks with, or changes what it was added with.
/// `tx` has to hold the user and their session: see
/// [`crate::auth::authorize_change`].
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    user: &CurrentUser,
    subscription: &Subscription,
    name: &str,
    choices: Choices,
    now: DateTime<Utc>,
) -> Result<Added, ApiError> {
    let endpoint = hash(&subscription.endpoint);
    let plain = serde_json::to_vec(subscription).context("cannot seal a device")?;
    let plain = Zeroizing::new(plain);
    // A browser is one person's: whoever used it before is not told there any more.
    // And what is too old makes room.
    sqlx::query(
        "DELETE FROM devices
         WHERE endpoint_hash = $1 AND user_id <> $2 OR user_id = $2 AND visited_at <= $3",
    )
    .bind(&endpoint)
    .bind(user.id)
    .bind(now - KEPT)
    .execute(&mut **tx)
    .await
    .context("cannot make room for a device")?;
    let own: Vec<(Uuid, Vec<u8>)> =
        sqlx::query_as("SELECT id, endpoint_hash FROM devices WHERE user_id = $1")
            .bind(user.id)
            .fetch_all(&mut **tx)
            .await
            .context("cannot count devices")?;
    let known = own.iter().find(|(_, hash)| *hash == endpoint);
    if known.is_none() && own.len() as i64 >= MOST_PER_USER {
        return Err(ApiError::Conflict(format!(
            "you can have {MOST_PER_USER} devices that are told; remove one of them first"
        )));
    }
    let id = known.map_or_else(Uuid::new_v4, |(id, _)| *id);
    // Somebody else may add the same browser at this moment.
    let done = sqlx::query(
        "INSERT INTO devices (id, user_id, session_hash, endpoint_hash, sealed, name, needs_you,
                              ended, created_at, visited_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         ON CONFLICT (endpoint_hash) DO UPDATE
         SET session_hash = $3, sealed = $5, name = $6, needs_you = $7, ended = $8, visited_at = $9
         WHERE devices.id = $1",
    )
    .bind(id)
    .bind(user.id)
    .bind(user.session.known_by())
    .bind(&endpoint)
    .bind(sealer.seal(&context(id, user.id), &plain))
    .bind(name)
    .bind(choices.needs_you)
    .bind(choices.ended)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot add a device")?;
    if done.rows_affected() == 0 {
        let reason = "somebody else has just added this browser; try again";
        return Err(ApiError::Conflict(reason.into()));
    }
    Ok(Added {
        id,
        is_new: known.is_none(),
    })
}

/// What a page finds out about its own browser.
pub enum Visit {
    Known(Uuid),
    /// It was another user's, who is not told here any more.
    OfAnother,
    Unknown,
}

/// Notes that the browser with this address was here, with the session that it
/// has now. `tx` as for [`add`].
pub async fn visit(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    endpoint: &str,
    now: DateTime<Utc>,
) -> Result<Visit> {
    let endpoint = hash(endpoint);
    let known: Option<Uuid> = sqlx::query_scalar(
        "UPDATE devices SET session_hash = $3, visited_at = $4
         WHERE endpoint_hash = $1 AND user_id = $2 AND visited_at > $5 RETURNING id",
    )
    .bind(&endpoint)
    .bind(user.id)
    .bind(user.session.known_by())
    .bind(now)
    .bind(now - KEPT)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot note a visit")?;
    if let Some(id) = known {
        return Ok(Visit::Known(id));
    }
    let gone = sqlx::query("DELETE FROM devices WHERE endpoint_hash = $1")
        .bind(&endpoint)
        .execute(&mut **tx)
        .await
        .context("cannot remove a device")?;
    Ok(match gone.rows_affected() {
        0 => Visit::Unknown,
        _ => Visit::OfAnother,
    })
}

/// Whether this user has such a device, which now wants that.
pub async fn choose(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    choices: Choices,
) -> Result<bool> {
    let done =
        sqlx::query("UPDATE devices SET needs_you = $3, ended = $4 WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user)
            .bind(choices.needs_you)
            .bind(choices.ended)
            .execute(&mut **tx)
            .await
            .context("cannot change a device")?;
    Ok(done.rows_affected() > 0)
}

/// Whether this user had such a device.
pub async fn remove(tx: &mut Transaction<'_, Postgres>, user: Uuid, id: Uuid) -> Result<bool> {
    let done = sqlx::query("DELETE FROM devices WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user)
        .execute(&mut **tx)
        .await
        .context("cannot remove a device")?;
    Ok(done.rows_affected() > 0)
}

/// A device that may be told, by the state of the database now.
pub(super) struct Device {
    pub(super) id: Uuid,
    pub(super) user: Uuid,
    pub(super) choices: Choices,
    pub(super) target: Target,
    /// Which address that is.
    pub(super) endpoint: Vec<u8>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    user_id: Uuid,
    endpoint_hash: Vec<u8>,
    sealed: Vec<u8>,
    needs_you: bool,
    ended: bool,
}

/// Those of these devices, or of the devices of these users, that may be told. One
/// that cannot be opened or that nothing may be sent to any more is left out.
pub(super) async fn find(
    pool: &PgPool,
    sealer: &Sealer,
    added: &[String],
    (devices, users): (&[Uuid], &[Uuid]),
    now: DateTime<Utc>,
) -> Result<Vec<Device>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT d.id, d.user_id, d.endpoint_hash, d.sealed, d.needs_you, d.ended
         FROM devices d JOIN users u ON u.id = d.user_id
         WHERE (d.id = ANY($1) OR d.user_id = ANY($2)) AND NOT u.blocked AND d.visited_at > $3
         ORDER BY d.id",
    )
    .bind(devices)
    .bind(users)
    .bind(now - KEPT)
    .fetch_all(pool)
    .await
    .context("cannot look up devices")?;
    let open = |row: Row| {
        let plain = sealer
            .open(&context(row.id, row.user_id), &row.sealed)
            .ok()?;
        let subscription: Subscription = serde_json::from_slice(&plain).ok()?;
        Some(Device {
            id: row.id,
            user: row.user_id,
            choices: Choices {
                needs_you: row.needs_you,
                ended: row.ended,
            },
            target: subscription.target(added)?,
            endpoint: row.endpoint_hash,
        })
    };
    Ok(rows.into_iter().filter_map(open).collect())
}

/// The push service says that there is no such browser any more. Not if it was
/// added anew meanwhile, with another address.
pub(super) async fn forget(pool: &PgPool, id: Uuid, endpoint: &[u8]) -> Result<()> {
    sqlx::query("DELETE FROM devices WHERE id = $1 AND endpoint_hash = $2")
        .bind(id)
        .bind(endpoint)
        .execute(pool)
        .await
        .context("cannot remove a device")?;
    Ok(())
}

/// Removes those that nobody has opened a page in for long, and says how many.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query("DELETE FROM devices WHERE visited_at <= $1")
        .bind(now - KEPT)
        .execute(pool)
        .await
        .context("cannot prune devices")?;
    Ok(done.rows_affected())
}

/// What a browser is called in the list: of closed lists, so that nobody can have
/// anything else shown there.
pub fn name(agent: &str) -> String {
    let find = |all: &[(&str, &'static str)]| {
        let found = all.iter().find(|(sign, _)| agent.contains(sign));
        found.map(|(_, name)| *name)
    };
    // Each also says the names of those further down.
    let browser = find(&[
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
        ("AppleWebKit/", "Safari"),
    ]);
    let system = find(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("CrOS", "ChromeOS"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ]);
    let browser = browser.unwrap_or("A browser");
    match system {
        Some(system) => format!("{browser} on {system}"),
        None => browser.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_called_by_its_browser_and_system() {
        let kit = "AppleWebKit/537.36 (KHTML, like Gecko)";
        for (agent, expected) in [
            (format!("Mozilla/5.0 (X11; Linux x86_64) {kit} Chrome/140.0.0.0 Safari/537.36"), "Chrome on Linux"),
            (format!("Mozilla/5.0 (Linux; Android 10; K) {kit} Chrome/140.0.0.0 Mobile Safari/537.36"), "Chrome on Android"),
            (format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) {kit} Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0"), "Edge on Windows"),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:140.0) Gecko/20100101 Firefox/140.0".into(), "Firefox on Mac"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148".into(), "Safari on iPhone"),
            ("<b>SECRET</b>".into(), "A browser"),
            (String::new(), "A browser"),
        ] {
            assert_eq!(name(&agent), expected, "{agent}");
        }
    }
}
