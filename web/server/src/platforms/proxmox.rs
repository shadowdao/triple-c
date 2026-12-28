//! What makes a platform one of Proxmox: one node of a cluster, which an admin has set up.

use std::fmt;
use std::ops::{Deref, DerefMut};

use anyhow::{Context, Result};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use url::Url;
use uuid::Uuid;

use super::{Network, NetworkFields, Platform, ProxmoxPlatform};
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::proxmox::{ApiToken, BridgeName, NodeName, Proxmox, StorageId, Vmid};
use crate::AppState;

pub(super) mod check;
pub(super) mod network;

/// An API token as it is stored, bound to its platform.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedToken(Vec<u8>);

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

/// The settings that only a Proxmox has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxmoxPlace {
    pub url: Url,
    /// The only certificates trusted for `url`, if it is given.
    pub ca: Option<String>,
    pub token: SealedToken,
    pub node: NodeName,
    /// Holds this service's guests and its template, and should hold no more.
    pub pool: String,
    pub storage: StorageId,
    pub bridge: BridgeName,
    pub template_vmid: Vmid,
    /// Guests get VMIDs from this to `vmid_last`.
    pub vmid_first: Vmid,
    pub vmid_last: Vmid,
    pub network: Network,
}

impl<'r> FromRow<'r, PgRow> for ProxmoxPlace {
    fn from_row(row: &'r PgRow) -> sqlx::Result<ProxmoxPlace> {
        fn checked<T, E>(result: Result<T, E>) -> sqlx::Result<T>
        where
            E: std::error::Error + Send + Sync + 'static,
        {
            result.map_err(|error| sqlx::Error::Decode(Box::new(error)))
        }
        let text = |column| row.try_get::<String, _>(column);
        let vmid = |column| checked(Vmid::new(row.try_get::<i32, _>(column)?.into()));
        let Json(network) = row.try_get::<Json<NetworkFields>, _>("network")?;
        Ok(ProxmoxPlace {
            url: checked(Url::parse(&text("url")?))?,
            ca: row.try_get("ca")?,
            token: SealedToken(row.try_get("sealed")?),
            node: checked(NodeName::new(text("node")?))?,
            pool: text("pool")?,
            storage: checked(StorageId::new(text("storage")?))?,
            bridge: checked(BridgeName::new(text("bridge")?))?,
            template_vmid: vmid("template_vmid")?,
            vmid_first: vmid("vmid_first")?,
            vmid_last: vmid("vmid_last")?,
            network: Network::new(network).map_err(|error| sqlx::Error::Decode(error.into()))?,
        })
    }
}

/// The code for Proxmox reads `platform.node` and the like. Only a platform that is known to be
/// one has these: a [`Platform`] of any kind does not.
impl Deref for ProxmoxPlatform {
    type Target = ProxmoxPlace;

    fn deref(&self) -> &ProxmoxPlace {
        &self.place
    }
}

impl DerefMut for ProxmoxPlatform {
    fn deref_mut(&mut self) -> &mut ProxmoxPlace {
        &mut self.place
    }
}

/// The Proxmox of a platform. Nothing is asked of it yet.
pub fn client(state: &AppState, platform: &ProxmoxPlatform) -> Result<Proxmox, ApiError> {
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
    platform: &ProxmoxPlatform,
) -> Result<Vec<ProxmoxPlatform>> {
    let context = "cannot compare platforms";
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('platform addresses'))")
        .execute(&mut **tx)
        .await
        .context(context)?;
    let others: Vec<Platform> =
        sqlx::query_as("SELECT * FROM platforms WHERE node = $1 AND bridge = $2 AND id <> $3")
            .bind(platform.node.as_str())
            .bind(platform.bridge.as_str())
            .bind(platform.id)
            .fetch_all(&mut **tx)
            .await
            .context(context)?;
    let others: Result<Vec<_>> = others.iter().map(Platform::on_proxmox).collect();
    let mut others = others?;
    others.retain(|other| other.url.host() == platform.url.host());
    Ok(others)
}

/// The name of a neighbour that gives out an address that `platform` does too.
/// Addresses that its systems have from an older range are not among them:
/// [`crate::machines::add`] leaves those out.
pub async fn shares_addresses(
    tx: &mut Transaction<'_, Postgres>,
    platform: &ProxmoxPlatform,
) -> Result<Option<String>> {
    let others = neighbours(tx, platform).await?;
    let same = others
        .into_iter()
        .find(|other| other.network.shares_addresses(&platform.network));
    Ok(same.map(|other| other.name))
}
