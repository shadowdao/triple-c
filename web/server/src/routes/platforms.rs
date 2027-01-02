//! Platforms and sizes: what an admin does with them, and the sizes that users
//! can choose from. An API token is only ever received. Each change and its
//! activity entry share a transaction, which locks the user and then the
//! platform.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{SubsecRound, Utc};
use reqwest::Certificate;
use serde::de::Error;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use sqlx::{PgExecutor, Postgres, Transaction};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::extract::{check_text, name, ApiJson, Id};
use super::systems::{check_version, version};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::limits;
use crate::machines::{self, By};
use crate::platforms::aws::check::{Asks, Checked};
use crate::platforms::known::{self, Known};
use crate::platforms::{
    self, AwsPlatform, Chooses, Finding, Kind, Level, Network, NetworkFields, OfKind, Place,
    Platform, ProxmoxPlace, ProxmoxPlatform, SealedKey, SealedToken, Size,
};
use crate::proxmox::{ApiToken, Malformed, Proxmox, Vmid};
use crate::AppState;

pub mod aws;

/// The most bytes of a CA certificate. Two of them must fit, with all else
/// that a new system is told, into what the guest agent takes for one file.
const MAX_CA: usize = 16 * 1024;
const MAX_URL: usize = 500;

pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let platforms = platforms::list(&state.pool).await?;
    let sizes = platforms::sizes(&state.pool, Chooses::Everything).await?;
    let known = known::list(&state.pool).await?;
    let mut in_use = HashMap::new();
    for platform in &platforms {
        let taken = machines::taken(&state.pool, By::Platform(platform.id)).await?;
        in_use.insert(platform.id, taken);
    }
    let platforms: Vec<Value> = platforms
        .iter()
        .map(|platform| {
            let mut shown = shown(platform, &sizes);
            shown["findings"] = with_known(platform.id, &platform.findings, &known);
            let taken = &in_use[&platform.id];
            // As the limits are called that they count towards.
            shown["in_use"] = json!({
                "systems": taken.systems,
                "running_cores": taken.cores,
                "running_memory_mib": taken.memory_mib,
                "data_gib": taken.data_gib,
            });
            let seen = state.seen.of(platform.id);
            shown["unreachable_since"] = json!(seen.unreachable_since);
            shown["unreachable_node"] = json!(seen.unreachable_node);
            shown["unknown_guests"] = json!(seen.unknown_guests);
            shown["out_of_sight"] = json!(seen.out_of_sight);
            shown["without_tags"] = json!(seen.without_tags);
            if platform.kind() == Kind::Aws {
                shown["unknown_instances"] = json!(seen.unknown_instances);
                shown["unseen_instances"] = json!(seen.unseen_instances);
                shown["untagged_instances"] = json!(seen.untagged_instances);
            }
            shown
        })
        .collect();
    Ok(Json(platforms.into()))
}

/// A platform as somebody wants it. Without a kind it is a Proxmox, as all were before there
/// was another.
pub enum Given {
    Proxmox(Box<Fields>),
    Aws(Box<aws::Fields>),
}

impl<'de> Deserialize<'de> for Given {
    fn deserialize<D: Deserializer<'de>>(body: D) -> Result<Given, D::Error> {
        #[derive(Deserialize)]
        struct Which {
            kind: Option<String>,
        }
        // Not as a `Value`, which would leave copies of the secrets in memory.
        let body = <&RawValue>::deserialize(body)?.get();
        let which: Which = serde_json::from_str(body).map_err(D::Error::custom)?;
        match which.kind.as_deref() {
            None | Some("proxmox") => serde_json::from_str(body).map(Given::Proxmox),
            Some("aws") => serde_json::from_str(body).map(Given::Aws),
            Some(_) => return Err(D::Error::custom("an unknown kind")),
        }
        .map_err(D::Error::custom)
    }
}

impl Given {
    fn version(&self) -> Option<&str> {
        match self {
            Given::Proxmox(fields) => fields.version.as_deref(),
            Given::Aws(fields) => fields.version.as_deref(),
        }
    }
}

/// Unknown fields are refused: a misspelled one that may be left out would
/// otherwise be lost.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    /// Which has led here, if there is one.
    #[serde(rename = "kind")]
    _kind: Option<String>,
    name: String,
    url: String,
    ca: Option<String>,
    /// Only ever received. Needed for a new platform, and to send it to another
    /// place; otherwise the one there is stays.
    token: Option<Zeroizing<String>>,
    node: String,
    pool: String,
    storage: String,
    bridge: String,
    template_vmid: i64,
    vmid_first: i64,
    vmid_last: i64,
    network: NetworkFields,
    image: String,
    connect_url: Option<String>,
    connect_ca: Option<String>,
    max_running_cores: i32,
    max_running_memory_mib: i32,
    /// `null` for no limit. It has to be there: whoever forgets it must not take
    /// a limit away.
    #[serde(deserialize_with = "Option::deserialize")]
    max_data_gib: Option<i32>,
    #[serde(default)]
    enabled: bool,
    /// Only in a change: which settings it was made from. Without it, whatever
    /// is there is replaced.
    version: Option<String>,
}

impl Fields {
    /// The platform with these fields, if they will do. No error quotes one: it
    /// may be the token, put in the wrong place. `old` is what it was.
    fn into_platform(
        self,
        sealer: &Sealer,
        id: Uuid,
        old: Option<&ProxmoxPlatform>,
    ) -> Result<ProxmoxPlatform, ApiError> {
        let url = origin(&self.url)?;
        check_ca("ca", self.ca.as_deref())?;
        check_ca("connect_ca", self.connect_ca.as_deref())?;
        let token = self.token.as_deref().map(|text| ApiToken::parse(text));
        let token = token.transpose().map_err(field("token"))?;
        let token = match (token, old) {
            (Some(token), _) => {
                // Whether the certificate can be used shows only here.
                Proxmox::new(&url, self.ca.as_deref(), &token)
                    .map_err(|_| invalid("ca is not a certificate that can be used"))?;
                SealedToken::seal(sealer, id, &token)
            }
            // An admin may set a token but not learn it, and whoever can say
            // where it is sent could.
            (None, Some(old)) if old.url == url && old.ca == self.ca => old.token.clone(),
            (None, Some(_)) => {
                return Err(invalid(
                    "with another url or ca the token must be given again",
                ))
            }
            (None, None) => return Err(invalid("token is missing")),
        };
        check_pool(&self.pool)?;
        check_image(&self.image)?;
        let platform = Platform {
            id,
            name: name(&self.name)?,
            place: ProxmoxPlace {
                url,
                ca: self.ca,
                token,
                node: self.node.try_into().map_err(field("node"))?,
                pool: self.pool,
                storage: self.storage.try_into().map_err(field("storage"))?,
                bridge: self.bridge.try_into().map_err(field("bridge"))?,
                template_vmid: Vmid::new(self.template_vmid).map_err(field("template_vmid"))?,
                vmid_first: Vmid::new(self.vmid_first).map_err(field("vmid_first"))?,
                vmid_last: Vmid::new(self.vmid_last).map_err(field("vmid_last"))?,
                network: Network::new(self.network).map_err(invalid)?,
            },
            image: self.image,
            connect_url: self.connect_url.as_deref().map(connect_url).transpose()?,
            connect_ca: self.connect_ca,
            max_running_cores: self.max_running_cores,
            max_running_memory_mib: self.max_running_memory_mib,
            max_data_gib: self.max_data_gib,
            enabled: self.enabled,
            checked_at: None,
            findings: Vec::new(),
            api_reachable: None,
            created_at: old.map_or_else(|| Utc::now().trunc_subsecs(6), |old| old.created_at),
        };
        let vmids = platform.vmid_first..=platform.vmid_last;
        if vmids.is_empty() || vmids.contains(&platform.template_vmid) {
            return Err(invalid(
                "vmid_first must not be above vmid_last, nor template_vmid between them",
            ));
        }
        if platform.max_running_cores < 1 || platform.max_running_memory_mib < 1 {
            return Err(invalid(
                "max_running_cores and max_running_memory_mib must be at least 1",
            ));
        }
        if platform.max_data_gib.is_some_and(|most| most < 1) {
            return Err(invalid("max_data_gib must be at least 1, or null"));
        }
        Ok(platform)
    }
}

fn invalid(message: &str) -> ApiError {
    ApiError::Invalid(message.into())
}

fn field(name: &'static str) -> impl Fn(Malformed) -> ApiError {
    move |Malformed(what)| ApiError::Invalid(format!("{name} is not {what}"))
}

/// Where the token is sent: over HTTPS, without exception.
fn origin(url: &str) -> Result<Url, ApiError> {
    let parsed = Url::parse(url).ok().filter(|_| url.len() <= MAX_URL);
    let is_origin = |url: &Url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    };
    parsed.filter(is_origin).ok_or(invalid(
        "url must be https:// with a host and perhaps a port, such as https://pve.example.com:8006",
    ))
}

fn connect_url(url: &str) -> Result<Url, ApiError> {
    let parsed = Url::parse(url).ok().filter(|_| url.len() <= MAX_URL);
    let is_good = |url: &Url| {
        url.scheme() == "wss"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    };
    parsed.filter(is_good).ok_or(invalid(
        "connect_url must be such as wss://triple-c.example.com/connect",
    ))
}

/// Certificates and nothing else: these are shown to admins and sent to
/// systems, so a private key must not get in with them.
fn check_ca(field: &str, ca: Option<&str>) -> Result<(), ApiError> {
    let Some(ca) = ca else {
        return Ok(());
    };
    let mut begins = ca.lines().filter(|line| line.contains("-----BEGIN"));
    let is_plain = begins.all(|line| line.trim() == "-----BEGIN CERTIFICATE-----");
    let found = Certificate::from_pem_bundle(ca.as_bytes()).unwrap_or_default();
    if ca.len() > MAX_CA || !is_plain || found.is_empty() {
        return Err(ApiError::Invalid(format!(
            "{field} must be certificates in PEM form, nothing else, of at most 16 KiB"
        )));
    }
    Ok(())
}

fn check_pool(pool: &str) -> Result<(), ApiError> {
    let is_part = |part: &str| {
        let is_known = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        part.starts_with(|c: char| c.is_ascii_alphanumeric()) && part.chars().all(is_known)
    };
    // Pools can be in pools.
    if pool.len() > 100 || !pool.split('/').all(is_part) {
        return Err(invalid("pool is not the name of a Proxmox pool"));
    }
    Ok(())
}

fn check_image(image: &str) -> Result<(), ApiError> {
    check_text("image", image, 255)?;
    let is_known = |c: char| c.is_ascii_alphanumeric() || "-_./:@".contains(c);
    if !image.starts_with(|c: char| c.is_ascii_alphanumeric()) || !image.chars().all(is_known) {
        return Err(invalid("image is not the name of a container image"));
    }
    Ok(())
}

pub async fn create(
    State(state): State<AppState>,
    admin: Principal,
    ApiJson(given): ApiJson<Given>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if given.version().is_some() {
        return Err(invalid("a new platform has no version yet"));
    }
    let (sealer, id) = (&state.sealer, Uuid::new_v4());
    let platform = match given {
        Given::Proxmox(fields) => Platform::from(fields.into_platform(sealer, id, None)?),
        Given::Aws(fields) => Platform::from(fields.into_platform(sealer, id, None)?),
    };
    let context = "cannot create a platform";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    check_addresses(&mut tx, &platform).await?;
    platforms::save(&mut tx, &platform).await?;
    let entry = entry(admin, "create_platform", &platform, values(&platform));
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok((StatusCode::CREATED, Json(shown(&platform, &[]))))
}

/// Two systems with one address would disturb each other.
async fn check_addresses(
    tx: &mut Transaction<'_, Postgres>,
    platform: &Platform,
) -> Result<(), ApiError> {
    let platform = match platform.of_kind() {
        OfKind::Proxmox(platform) => platform,
        // It gives them itself.
        OfKind::Aws(_) => return Ok(()),
    };
    match platforms::shares_addresses(tx, &platform).await? {
        Some(other) => Err(ApiError::Conflict(format!(
            "the platform {other:?} gives out some of these addresses on the same bridge"
        ))),
        None => Ok(()),
    }
}

/// What the last check found is forgotten, as it was about other settings. The same
/// as before is no change, but a token that is given counts as another one: whether
/// it is the same is not said.
pub async fn update(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    ApiJson(given): ApiJson<Given>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a platform";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    let old = match platforms::find_for_update(&mut tx, id).await {
        Err(error) => {
            state.activity_limit.change(admin.id(), Instant::now())?;
            return Err(error);
        }
        Ok(old) => old,
    };
    if let Some(given) = given.version() {
        check_version(given, &version_of(&old))?;
    }
    let (new, change) = match (old.of_kind(), given) {
        (OfKind::Proxmox(old), Given::Proxmox(fields)) => {
            let token_changed = fields.token.is_some();
            let new = fields.into_platform(&state.sealer, id, Some(&old))?;
            let change = Change::of(&old, &new, token_changed);
            (Platform::from(new), change)
        }
        (OfKind::Aws(old), Given::Aws(fields)) => {
            let new = fields.into_platform(&state.sealer, id, Some(&old))?;
            let change = Change::at_aws(new.place.key != old.place.key);
            (Platform::from(new), change)
        }
        (OfKind::Proxmox(_), Given::Aws(_)) | (OfKind::Aws(_), Given::Proxmox(_)) => {
            return Err(invalid(
                "the kind of a platform cannot change: add another platform",
            ));
        }
    };
    if version_of(&new) == version_of(&old) {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    // Their guests and disks would still be where they were, and their addresses
    // in the old network.
    if let Some(refusal) = change.is_elsewhere {
        if platforms::systems(&mut tx, id).await? > 0 {
            return Err(ApiError::Conflict(refusal.into()));
        }
        known::forget(&mut tx, id).await?;
    }
    check_addresses(&mut tx, &new).await?;
    platforms::save(&mut tx, &new).await?;
    let mut detail = change.secrets;
    detail["old"] = values(&old);
    detail["new"] = values(&new);
    detail["connect_ca_changed"] = json!(old.connect_ca != new.connect_ca);
    activity::record(&mut tx, entry(admin, "update_platform", &new, detail)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What a change of a platform is, besides what its values say.
struct Change {
    /// Why it cannot be made as long as there are systems.
    is_elsewhere: Option<&'static str>,
    /// Which of what no entry shows was changed.
    secrets: Value,
}

impl Change {
    fn of(old: &ProxmoxPlatform, new: &ProxmoxPlatform, token_changed: bool) -> Change {
        let is_elsewhere = old.url.host() != new.url.host()
            || old.node != new.node
            || old.pool != new.pool
            || old.storage != new.storage
            || old.bridge != new.bridge;
        Change {
            is_elsewhere: is_elsewhere.then_some(
                "this platform has systems, so the host of its url, its node, its pool, its \
                 storage and its bridge cannot change",
            ),
            secrets: json!({ "token_changed": token_changed, "ca_changed": old.ca != new.ca }),
        }
    }

    /// Region and account never change there, and the next system is made with whatever else
    /// the platform has then.
    fn at_aws(key_changed: bool) -> Change {
        Change {
            is_elsewhere: None,
            secrets: json!({ "key_changed": key_changed }),
        }
    }
}

pub async fn delete(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot delete a platform";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let platform = platforms::find_for_update(&mut tx, id).await?;
    let systems = platforms::systems(&mut tx, id).await?;
    if systems > 0 {
        let plural = if systems == 1 { "" } else { "s" };
        return Err(ApiError::Conflict(format!(
            "this platform still has {systems} system{plural}"
        )));
    }
    platforms::delete(&mut tx, id).await?;
    let entry = entry(admin, "delete_platform", &platform, values(&platform));
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Asks Proxmox or AWS whether systems could work there, and keeps the answer. That
/// takes a while, in which nothing is locked.
pub async fn check(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let context = "cannot check a platform";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let asked = platforms::find(&mut *tx, id).await?;
    tx.commit().await.context(context)?;

    let connect_url = platforms::connect_url(&state, &asked);
    let mut account = None;
    let sizes = sizes_of(&state.pool, id).await?;
    let findings = match asked.of_kind() {
        OfKind::Proxmox(asked) => {
            let proxmox = platforms::client(&state, &asked)?;
            let all = platforms::list(&state.pool).await?;
            let all: Vec<_> = all.iter().filter_map(|one| one.on_proxmox().ok()).collect();
            platforms::check(&proxmox, &asked, &all, state.installation, &connect_url).await
        }
        OfKind::Aws(asked) => {
            let checked = check_at_aws(&state, &asked, &sizes, &connect_url).await?;
            account = checked.account;
            checked.findings
        }
    };

    let mut tx = state.pool.begin().await.context(context)?;
    authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    let now = platforms::find_for_update(&mut tx, id).await?;
    // Others may have checked it meanwhile, or a system may have tried to reach
    // the API; those are no settings.
    let same = Platform {
        checked_at: asked.checked_at,
        findings: asked.findings.clone(),
        api_reachable: asked.api_reachable,
        ..now.clone()
    };
    // At AWS the sizes are checked too.
    let has_same_sizes = now.kind() == Kind::Proxmox || sizes_of(&mut *tx, id).await? == sizes;
    if same != asked || !has_same_sizes {
        return Err(ApiError::Conflict(
            "the platform was changed during the check; check it again".into(),
        ));
    }
    let mut checked = Platform {
        checked_at: Some(Utc::now()),
        findings,
        ..now
    };
    if let (Place::Aws(place), Some(account)) = (&mut checked.place, account) {
        place.account = Some(account);
    }
    platforms::save(&mut tx, &checked).await?;
    known::keep_found(&mut tx, id, &checked.findings, checked.api_reachable).await?;
    let known = known::list(&mut *tx).await?;
    tx.commit().await.context(context)?;
    Ok(Json(with_known(id, &checked.findings, &known)))
}

/// What a check has found, and who has acknowledged which warning.
fn with_known(platform: Uuid, findings: &[Finding], known: &[Known]) -> Value {
    let shown = findings.iter().map(|finding| {
        let mut shown = json!(finding);
        let is_it =
            |one: &&Known| one.platform_id == platform && one.warning == known::key(finding);
        if let Some(known) = known.iter().find(is_it) {
            if finding.level == Level::Warning {
                shown["known"] = json!(known);
            }
        }
        shown
    });
    shown.collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledged {
    /// The warning's, as it was shown.
    text: String,
    known: bool,
}

/// Acknowledges a warning of the last check, or takes that back. It changes only how the
/// warning is shown. An error cannot be acknowledged: systems do not work with one.
pub async fn acknowledge(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    ApiJson(asked): ApiJson<Acknowledged>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot acknowledge a warning";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let platform = platforms::find_for_update(&mut tx, id).await?;
    let is_it = |one: &&Finding| one.level == Level::Warning && one.text == asked.text;
    let warning = platform
        .findings
        .iter()
        .find(is_it)
        .ok_or(ApiError::Conflict(
            "the last check has no such warning; look again".into(),
        ))?;
    let (is_changed, action) = if asked.known {
        let is_new = known::add(&mut tx, id, warning, &admin.label()).await?;
        (is_new, "acknowledge_warning")
    } else {
        let was_known = known::remove(&mut tx, id, warning).await?;
        (was_known, "unacknowledge_warning")
    };
    if is_changed {
        let entry = entry(admin, action, &platform, json!({ "warning": asked.text }));
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sizes_of(db: impl PgExecutor<'_>, platform: Uuid) -> Result<Vec<Size>, ApiError> {
    let mut sizes = platforms::sizes(db, Chooses::Everything).await?;
    sizes.retain(|size| size.platform_id == platform);
    Ok(sizes)
}

async fn check_at_aws(
    state: &AppState,
    platform: &AwsPlatform,
    sizes: &[Size],
    connect_url: &Url,
) -> Result<Checked, ApiError> {
    let who = platforms::aws::who(state, platform)?;
    let ec2 = platforms::aws::ec2(state, &platform.place.region, who.clone())?;
    let asks = Asks {
        sts: &state.sts,
        ec2: &ec2,
        who: &who,
    };
    let installation = state.installation;
    Ok(platforms::aws::check::check(asks, platform, sizes, installation, connect_url).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizeFields {
    name: String,
    /// These two only at a Proxmox.
    cores: Option<i32>,
    memory_mib: Option<i32>,
    data_gib: i32,
    /// Only at AWS.
    instance_type: Option<String>,
}

impl SizeFields {
    /// Cores and memory, given or by the type.
    fn machine(&self) -> Result<(i32, i32), ApiError> {
        match (&self.instance_type, self.cores, self.memory_mib) {
            (None, Some(cores), Some(memory_mib)) => Ok((cores, memory_mib)),
            (Some(given), None, None) => {
                let one = aws::checked_type(given)?;
                Ok((one.cores, one.memory_mib))
            }
            (Some(_), ..) => Err(invalid(
                "with instance_type there are no cores and no memory_mib: they follow from it",
            )),
            (None, ..) => Err(invalid(
                "a field of the body is missing, unknown or of the wrong type",
            )),
        }
    }
}

pub async fn create_size(
    State(state): State<AppState>,
    admin: Principal,
    Id(platform_id): Id,
    ApiJson(fields): ApiJson<SizeFields>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (cores, memory_mib) = fields.machine()?;
    let size = Size {
        id: Uuid::new_v4(),
        platform_id,
        name: name(&fields.name)?,
        cores,
        memory_mib,
        data_gib: fields.data_gib,
        instance_type: fields.instance_type,
    };
    let most_data = match size.instance_type {
        Some(_) => platforms::aws::MOST_DATA_GIB,
        None => 64 * 1024,
    };
    // The most is what is certainly a mistake. A workspace image does not run in
    // less than the least.
    for (field, value, least, most) in [
        ("cores", size.cores, 1, 512),
        ("memory_mib", size.memory_mib, 1024, 4 * 1024 * 1024),
        ("data_gib", size.data_gib, 1, most_data),
    ] {
        if !(least..=most).contains(&value) {
            return Err(ApiError::Invalid(format!(
                "{field} must be from {least} to {most}"
            )));
        }
    }
    let context = "cannot create a size";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let platform = platforms::find_for_update(&mut tx, platform_id).await?;
    match (platform.kind(), &size.instance_type) {
        (Kind::Proxmox, None) | (Kind::Aws, Some(_)) => {}
        (Kind::Proxmox, Some(_)) => {
            return Err(invalid("instance_type is only for a platform at AWS"));
        }
        (Kind::Aws, None) => {
            return Err(invalid(
                "a size of a platform at AWS has an instance_type instead of cores and memory_mib",
            ));
        }
    }
    platforms::insert_size(&mut tx, &size).await?;
    if platform.kind() == Kind::Aws {
        platforms::forget_check(&mut tx, platform_id).await?;
    }
    let entry = size_entry(admin, "create_size", &size, &platform);
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok((StatusCode::CREATED, Json(shown_size(&size))))
}

/// Systems of this size stay as they are.
pub async fn delete_size(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot delete a size";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let size = platforms::delete_size(&mut tx, id).await?;
    let platform = platforms::find(&mut *tx, size.platform_id).await?;
    let entry = size_entry(admin, "delete_size", &size, &platform);
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the user can choose from. Of the platforms users get no more than an ID,
/// by which sizes of one belong together. A token has no limits of its own, and
/// gets all sizes, also of platforms that are not enabled.
pub async fn sizes(
    State(state): State<AppState>,
    user: Principal,
) -> Result<Json<Value>, ApiError> {
    let sizes = match user {
        Principal::User(user) => {
            let limits = limits::of(&state.pool, user.id).await?;
            let chooses = Chooses::User {
                is_admin: user.is_admin,
            };
            let mut sizes = platforms::sizes(&state.pool, chooses).await?;
            sizes.retain(|size| limits.allows(size.id));
            // Whoever chose one of these would only be told to ask an admin.
            if sizes.iter().any(|size| size.instance_type.is_some()) {
                let platforms = platforms::list(&state.pool).await?;
                let not_yet = platforms.iter().filter(|platform| {
                    let platform = platform.on_aws();
                    platform.is_ok_and(|platform| !platforms::aws::is_in_order(&platform))
                });
                let not_yet: Vec<Uuid> = not_yet.map(|one| one.id).collect();
                sizes.retain(|size| !not_yet.contains(&size.platform_id));
            }
            sizes
        }
        Principal::Token(_) => platforms::sizes(&state.pool, Chooses::Everything).await?,
    };
    Ok(Json(sizes.iter().map(shown_size).collect()))
}

fn shown_size(size: &Size) -> Value {
    let mut shown = json!({
        "id": size.id,
        "platform": size.platform_id,
        "name": size.name,
        "cores": size.cores,
        "memory_mib": size.memory_mib,
        "data_gib": size.data_gib,
    });
    if let Some(instance_type) = &size.instance_type {
        shown["instance_type"] = json!(instance_type);
    }
    shown
}

fn shown(platform: &Platform, sizes: &[Size]) -> Value {
    let sizes = sizes.iter().filter(|size| size.platform_id == platform.id);
    let mut shown = values(platform);
    let more = json!({
        "id": platform.id,
        "connect_ca": platform.connect_ca,
        "checked_at": platform.checked_at,
        "findings": platform.findings,
        "api_reachable": platform.api_reachable,
        "created_at": platform.created_at,
        "version": version_of(platform),
        "sizes": sizes.map(shown_size).collect::<Vec<_>>(),
    });
    let of_kind = match platform.of_kind() {
        OfKind::Proxmox(platform) => {
            json!({ "kind": "proxmox", "ca": platform.ca, "has_token": true })
        }
        // It has nothing that its settings do not show.
        OfKind::Aws(_) => json!({}),
    };
    for more in [more, of_kind] {
        if let (Value::Object(shown), Value::Object(more)) = (&mut shown, more) {
            shown.extend(more);
        }
    }
    shown
}

/// Names the settings, with the token as it is stored: nobody is shown that, but
/// another one is another state.
fn version_of(platform: &Platform) -> String {
    let (values, connect_ca) = (values(platform), &platform.connect_ca);
    match platform.of_kind() {
        OfKind::Proxmox(platform) => {
            version(&(values, &platform.ca, connect_ca, platform.token.sealed()))
        }
        // What a check has learnt is no setting.
        OfKind::Aws(platform) => {
            let key = platform.place.key.as_ref().map(SealedKey::sealed);
            version(&(aws::settings(&platform), key))
        }
    }
}

/// What an activity entry says a platform was.
fn values(platform: &Platform) -> Value {
    let platform = match platform.of_kind() {
        OfKind::Proxmox(platform) => platform,
        OfKind::Aws(platform) => return aws::values(&platform),
    };
    json!({
        "name": platform.name,
        "url": platform.url,
        "node": platform.node,
        "pool": platform.pool,
        "storage": platform.storage,
        "bridge": platform.bridge,
        "template_vmid": platform.template_vmid,
        "vmid_first": platform.vmid_first,
        "vmid_last": platform.vmid_last,
        "network": platform.network.fields(),
        "image": platform.image,
        "connect_url": platform.connect_url,
        "max_running_cores": platform.max_running_cores,
        "max_running_memory_mib": platform.max_running_memory_mib,
        "max_data_gib": platform.max_data_gib,
        "enabled": platform.enabled,
    })
}

fn entry(admin: Principal, action: &'static str, platform: &Platform, detail: Value) -> Entry {
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "platform",
            id: Some(platform.id),
            label: platform.name.clone(),
        }),
        result: Outcome::Ok,
        detail,
    }
}

fn size_entry(admin: Principal, action: &'static str, size: &Size, platform: &Platform) -> Entry {
    let mut detail = json!({
        "platform": platform.name,
        "cores": size.cores,
        "memory_mib": size.memory_mib,
        "data_gib": size.data_gib,
    });
    if let Some(instance_type) = &size.instance_type {
        detail["instance_type"] = json!(instance_type);
    }
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "size",
            id: Some(size.id),
            label: size.name.clone(),
        }),
        result: Outcome::Ok,
        detail,
    }
}
