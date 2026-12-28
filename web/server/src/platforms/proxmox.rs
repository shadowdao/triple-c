//! What makes a platform one of Proxmox: one node of a cluster, which an admin has set up.

use std::fmt;

use anyhow::{Context, Result};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::Platform;
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::proxmox::{ApiToken, Proxmox};
use crate::AppState;

pub(super) mod check;
pub(super) mod network;

/// An API token as it is stored, bound to its platform.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedToken(pub(super) Vec<u8>);

impl SealedToken {
    pub fn seal(sealer: &Sealer, platform: Uuid, token: &ApiToken) -> SealedToken {
        SealedToken(sealer.seal(&context(platform), token.expose().as_bytes()))
    }

    pub fn sealed(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SealedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedToken(<redacted>)")
    }
}

fn context(platform: Uuid) -> String {
    format!("platform:{platform}")
}

/// The Proxmox of a platform. Nothing is asked of it yet.
pub fn client(state: &AppState, platform: &Platform) -> Result<Proxmox, ApiError> {
    let id = platform.id;
    let opened = state
        .sealer
        .open(&context(id), &platform.token.0)
        .with_context(|| format!("cannot open the API token of platform {id}"))?;
    let token = std::str::from_utf8(&opened)
        .ok()
        .and_then(|token| ApiToken::parse(token).ok())
        .with_context(|| format!("the API token of platform {id} is damaged"))?;
    Ok(Proxmox::new(&platform.url, platform.ca.as_deref(), &token)?)
}

/// The other platforms whose systems are certainly in one network with those of
/// `platform`: on the same bridge of the same node, at the same host. Nothing
/// says whether two hosts, or two nodes, are of one network. Until the
/// transaction ends, nobody else saves a platform or gives out an address after
/// calling this. Lock the platform's row before, and nothing of others after.
pub async fn neighbours(
    tx: &mut Transaction<'_, Postgres>,
    platform: &Platform,
) -> Result<Vec<Platform>> {
    let context = "cannot compare platforms";
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('platform addresses'))")
        .execute(&mut **tx)
        .await
        .context(context)?;
    let mut others: Vec<Platform> =
        sqlx::query_as("SELECT * FROM platforms WHERE node = $1 AND bridge = $2 AND id <> $3")
            .bind(platform.node.as_str())
            .bind(platform.bridge.as_str())
            .bind(platform.id)
            .fetch_all(&mut **tx)
            .await
            .context(context)?;
    others.retain(|other| other.url.host() == platform.url.host());
    Ok(others)
}

/// The name of a neighbour that gives out an address that `platform` does too.
/// Addresses that its systems have from an older range are not among them:
/// [`crate::machines::add`] leaves those out.
pub async fn shares_addresses(
    tx: &mut Transaction<'_, Postgres>,
    platform: &Platform,
) -> Result<Option<String>> {
    let others = neighbours(tx, platform).await?;
    let same = others
        .into_iter()
        .find(|other| other.network.shares_addresses(&platform.network));
    Ok(same.map(|other| other.name))
}
