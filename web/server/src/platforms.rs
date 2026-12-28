//! Platforms: the places where systems can run, and the sizes offered there.
//! Each is one node of a Proxmox cluster, which an admin has set up.
//!
//! Whatever changes a platform, or what is on it, locks its row: after the
//! user's, and before a system's.

use std::fmt;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Row, Transaction};
use url::Url;
use uuid::Uuid;

use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::machines;
use crate::proxmox::{ApiToken, BridgeName, NodeName, Proxmox, StorageId, Vmid};
use crate::systems::SystemId;
use crate::AppState;

mod proxmox;

pub use proxmox::check::{
    check, FOR_SNAPSHOTS, REQUIRED_ON_BRIDGE, REQUIRED_ON_POOL, REQUIRED_ON_STORAGE,
};
pub use proxmox::network::{Addressing, Network, NetworkFields, StaticRange};

/// The most sizes a platform may have.
pub const MAX_SIZES: i64 = 50;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub id: Uuid,
    pub name: String,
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
    /// The workspace image that new and rebuilt systems run.
    pub image: String,
    /// See [`connect_url`].
    pub connect_url: Option<Url>,
    pub connect_ca: Option<String>,
    /// For all running systems together.
    pub max_running_cores: i32,
    pub max_running_memory_mib: i32,
    /// For the data disks of all systems, stopped ones too. `None`: no limit.
    pub max_data_gib: Option<i32>,
    /// Whether users can create systems on it.
    pub enabled: bool,
    /// When these settings were last checked, and what was found.
    pub checked_at: Option<DateTime<Utc>>,
    pub findings: Vec<Finding>,
    /// Whether a system said that it could reach the Proxmox API.
    pub api_reachable: Option<bool>,
    pub created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for Platform {
    fn from_row(row: &'r PgRow) -> sqlx::Result<Platform> {
        fn checked<T, E>(result: Result<T, E>) -> sqlx::Result<T>
        where
            E: std::error::Error + Send + Sync + 'static,
        {
            result.map_err(|error| sqlx::Error::Decode(Box::new(error)))
        }
        let text = |column| row.try_get::<String, _>(column);
        let vmid = |column| checked(Vmid::new(row.try_get::<i32, _>(column)?.into()));
        let Json(network) = row.try_get::<Json<NetworkFields>, _>("network")?;
        let Json(findings) = row.try_get("findings")?;
        let connect_url: Option<String> = row.try_get("connect_url")?;
        Ok(Platform {
            id: row.try_get("id")?,
            name: text("name")?,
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
            image: text("image")?,
            connect_url: checked(connect_url.map(|url| Url::parse(&url)).transpose())?,
            connect_ca: row.try_get("connect_ca")?,
            max_running_cores: row.try_get("max_running_cores")?,
            max_running_memory_mib: row.try_get("max_running_memory_mib")?,
            max_data_gib: row.try_get("max_data_gib")?,
            enabled: row.try_get("enabled")?,
            checked_at: row.try_get("checked_at")?,
            findings,
            api_reachable: row.try_get("api_reachable")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Systems will not work.
    Error,
    Warning,
    Ok,
}

/// One thing that a check has to say to an admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Size {
    pub id: Uuid,
    pub platform_id: Uuid,
    pub name: String,
    pub cores: i32,
    pub memory_mib: i32,
    pub data_gib: i32,
}

/// What marks this installation's guests: it stays the same for as long as the
/// database does.
pub async fn installation(pool: &PgPool) -> Result<Uuid> {
    sqlx::query_scalar("SELECT id FROM installation")
        .fetch_one(pool)
        .await
        .context("cannot read the installation's ID")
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

/// Where the connectors of a platform's systems call: what the platform says,
/// or else the service's public URL.
pub fn connect_url(state: &AppState, platform: &Platform) -> Url {
    if let Some(url) = &platform.connect_url {
        return url.clone();
    }
    let mut url = state.config.public_url.clone();
    let scheme = if url.scheme() == "http" { "ws" } else { "wss" };
    url.set_scheme(scheme)
        .expect("a web URL can be a WebSocket's");
    url.set_path("/connect");
    url
}

/// Where Claude Code on a system finds the shared memory. `None` is for one that somebody
/// else set up.
pub fn memory_url(state: &AppState, platform: Option<&Platform>) -> Url {
    url_beside(state, platform, "mcp")
}

/// Where it gets credentials of AWS.
pub fn aws_credentials_url(state: &AppState, platform: Option<&Platform>) -> Url {
    url_beside(state, platform, "aws-credentials")
}

/// Beside where the connector calls, since that is known to be in the reach of a system.
fn url_beside(state: &AppState, platform: Option<&Platform>, name: &str) -> Url {
    let of_platform = platform.and_then(|platform| platform.connect_url.clone());
    let Some(mut url) = of_platform else {
        let mut url = state.config.public_url.clone();
        url.set_path(name);
        return url;
    };
    let scheme = if url.scheme() == "ws" {
        "http"
    } else {
        "https"
    };
    url.set_scheme(scheme)
        .expect("a WebSocket's URL can be a web URL");
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop().push(name);
    }
    url
}

pub async fn find(db: impl PgExecutor<'_>, id: Uuid) -> Result<Platform, ApiError> {
    let found = sqlx::query_as("SELECT * FROM platforms WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .context("cannot look up a platform")?;
    found.ok_or(ApiError::NotFound)
}

/// The one that a system's machine is on, if this service made it.
pub async fn of_system(pool: &PgPool, system: SystemId) -> Result<Option<Platform>, ApiError> {
    match machines::find(pool, system).await? {
        Some(machine) => Ok(Some(find(pool, machine.platform).await?)),
        None => Ok(None),
    }
}

/// As [`find`]. The row stays locked until `tx` ends.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Platform, ApiError> {
    let found = sqlx::query_as("SELECT * FROM platforms WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a platform")?;
    found.ok_or(ApiError::NotFound)
}

/// All platforms, by name.
pub async fn list(pool: &PgPool) -> Result<Vec<Platform>> {
    sqlx::query_as("SELECT * FROM platforms ORDER BY name, id")
        .fetch_all(pool)
        .await
        .context("cannot list platforms")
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

/// Creates or changes a platform: all but its ID and when it was created. Fails
/// as a conflict if another one has the name.
pub async fn save(tx: &mut Transaction<'_, Postgres>, platform: &Platform) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO platforms (id, created_at,
             name, url, ca, sealed, node, pool, storage, bridge, template_vmid, vmid_first,
             vmid_last, network, image, connect_url, connect_ca, max_running_cores,
             max_running_memory_mib, enabled, checked_at, findings, api_reachable, max_data_gib)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                 $19, $20, $21, $22, $23, $24)
         ON CONFLICT (id) DO UPDATE SET
             name = excluded.name, url = excluded.url, ca = excluded.ca,
             sealed = excluded.sealed, node = excluded.node, pool = excluded.pool,
             storage = excluded.storage, bridge = excluded.bridge,
             template_vmid = excluded.template_vmid, vmid_first = excluded.vmid_first,
             vmid_last = excluded.vmid_last, network = excluded.network, image = excluded.image,
             connect_url = excluded.connect_url, connect_ca = excluded.connect_ca,
             max_running_cores = excluded.max_running_cores,
             max_running_memory_mib = excluded.max_running_memory_mib,
             enabled = excluded.enabled, checked_at = excluded.checked_at,
             findings = excluded.findings, api_reachable = excluded.api_reachable,
             max_data_gib = excluded.max_data_gib",
    )
    .bind(platform.id)
    .bind(platform.created_at)
    .bind(&platform.name)
    .bind(platform.url.as_str())
    .bind(&platform.ca)
    .bind(&platform.token.0)
    .bind(platform.node.as_str())
    .bind(&platform.pool)
    .bind(platform.storage.as_str())
    .bind(platform.bridge.as_str())
    .bind(platform.template_vmid.as_i32())
    .bind(platform.vmid_first.as_i32())
    .bind(platform.vmid_last.as_i32())
    .bind(Json(platform.network.fields()))
    .bind(&platform.image)
    .bind(platform.connect_url.as_ref().map(Url::as_str))
    .bind(&platform.connect_ca)
    .bind(platform.max_running_cores)
    .bind(platform.max_running_memory_mib)
    .bind(platform.enabled)
    .bind(platform.checked_at)
    .bind(Json(&platform.findings))
    .bind(platform.api_reachable)
    .bind(platform.max_data_gib)
    .execute(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot save a platform"))?;
    Ok(())
}

/// The platform's sizes go with it. Fails as a conflict if a system is on it.
pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM platforms WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(|error| refused(error, "cannot delete a platform"))?;
    Ok(())
}

/// How many systems are on the platform. Lock its row before, so that this
/// stays true.
pub async fn systems(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM machines WHERE platform_id = $1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot count a platform's systems")
}

/// The sizes of all platforms, or only of those that are enabled, by name.
pub async fn sizes(pool: &PgPool, only_enabled: bool) -> Result<Vec<Size>> {
    sqlx::query_as(
        "SELECT s.* FROM sizes s JOIN platforms p ON p.id = s.platform_id
         WHERE p.enabled OR NOT $1
         ORDER BY p.name, s.cores, s.memory_mib, s.name",
    )
    .bind(only_enabled)
    .fetch_all(pool)
    .await
    .context("cannot list sizes")
}

/// A size of a platform that is enabled. Lock that platform's row and call this
/// again before anything depends on it.
pub async fn find_size(db: impl PgExecutor<'_>, id: Uuid) -> Result<Option<Size>> {
    sqlx::query_as(
        "SELECT s.* FROM sizes s JOIN platforms p ON p.id = s.platform_id
         WHERE s.id = $1 AND p.enabled",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .context("cannot look up a size")
}

/// Lock the platform's row before. Fails as a conflict if it has a size of this
/// name, or too many.
pub async fn insert_size(tx: &mut Transaction<'_, Postgres>, size: &Size) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sizes WHERE platform_id = $1")
        .bind(size.platform_id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot count sizes")?;
    if count >= MAX_SIZES {
        return Err(ApiError::Conflict(format!(
            "a platform has at most {MAX_SIZES} sizes"
        )));
    }
    sqlx::query(
        "INSERT INTO sizes (id, platform_id, name, cores, memory_mib, data_gib)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(size.id)
    .bind(size.platform_id)
    .bind(&size.name)
    .bind(size.cores)
    .bind(size.memory_mib)
    .bind(size.data_gib)
    .execute(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot create a size"))?;
    Ok(())
}

/// Removes the size, and says what it was.
pub async fn delete_size(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<Size, ApiError> {
    let found = sqlx::query_as("DELETE FROM sizes WHERE id = $1 RETURNING *")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot delete a size")?;
    found.ok_or(ApiError::NotFound)
}

fn refused(error: sqlx::Error, context: &'static str) -> ApiError {
    let database = error.as_database_error();
    let is_in_use = database.is_some_and(|error| error.is_foreign_key_violation());
    let message = match database.and_then(|error| error.constraint()) {
        Some("platforms_name_key") => "there is already a platform with this name",
        Some("sizes_name_per_platform") => "this platform already has a size with this name",
        _ if is_in_use => "this platform still has systems",
        _ => return anyhow::Error::new(error).context(context).into(),
    };
    ApiError::Conflict(message.into())
}
