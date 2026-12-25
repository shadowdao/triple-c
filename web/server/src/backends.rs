//! Backends: where Claude Code gets its answers from, if not from Claude. They
//! are for everybody, for a team or for one user, as secrets are.
//!
//! **A key goes only to the server it was entered for.** It is sealed together
//! with the kind and the address, so it does not open for another one, and the
//! row is always read and written in one statement.

use std::net::Ipv4Addr;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use url::{Host, Url};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::auth::Principal;
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::secrets::{self, Scope, SHARED_FOR};
use crate::teams::TeamView;

/// The most backends a user may have of their own.
pub const MAX_OWN: i64 = 50;
/// The most a team may have, and the most for everybody.
pub const MAX_SHARED: i64 = 100;

/// Where Ollama Cloud is. No request can say otherwise.
pub const OLLAMA_CLOUD: &str = "https://ollama.com";

const MAX_ADDRESS: usize = 500;
const MAX_MODEL: usize = 200;
const MAX_KEY: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Kind {
    OllamaCloud,
    Ollama,
    /// LiteLLM, or another server that speaks the Anthropic API.
    Compatible,
}

impl Kind {
    /// As the database and the API write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::OllamaCloud => "ollama_cloud",
            Kind::Ollama => "ollama",
            Kind::Compatible => "compatible",
        }
    }

    /// What Claude Code sends if there is no key: it refuses to talk to another
    /// server without any.
    fn placeholder(self) -> &'static str {
        match self {
            Kind::OllamaCloud | Kind::Ollama => "ollama",
            Kind::Compatible => "none",
        }
    }
}

/// What a request says about a backend, checked, but for its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields {
    pub kind: Kind,
    pub name: String,
    pub address: String,
    pub model: String,
    pub small_model: Option<String>,
}

impl Fields {
    /// `name` has been checked, but for what nobody sees. An error names the
    /// field and does not quote it.
    pub fn checked(
        kind: Kind,
        name: String,
        address: Option<&str>,
        model: String,
        small_model: Option<String>,
    ) -> Result<Fields, ApiError> {
        let address = match (kind, address) {
            (Kind::OllamaCloud, None) => OLLAMA_CLOUD.into(),
            (Kind::OllamaCloud, Some(_)) => {
                return invalid(format!(
                    "address is not for Ollama Cloud, which is always at {OLLAMA_CLOUD}"
                ))
            }
            (_, address) => checked_address(address.unwrap_or_default())?,
        };
        if name.contains(is_unseen) {
            return invalid("name must not have invisible characters");
        }
        check_model("model", &model)?;
        if let Some(model) = &small_model {
            check_model("small_model", model)?;
        }
        Ok(Fields {
            kind,
            name,
            address,
            model,
            small_model,
        })
    }
}

fn invalid<T>(message: impl Into<String>) -> Result<T, ApiError> {
    Err(ApiError::Invalid(message.into()))
}

/// Characters that show nothing or turn the text around them: with one, a name
/// can look like another.
fn is_unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

fn check_model(field: &str, model: &str) -> Result<(), ApiError> {
    let is_odd = |c: char| c.is_control() || c.is_whitespace() || is_unseen(c);
    if !(1..=MAX_MODEL).contains(&model.chars().count()) || model.contains(is_odd) {
        return invalid(format!(
            "{field} must be 1 to {MAX_MODEL} characters, without spaces, control characters and \
             invisible ones"
        ));
    }
    Ok(())
}

/// Whether it can be sent as a key, which is a header.
pub fn check_key(key: &str) -> Result<(), ApiError> {
    if !(1..=MAX_KEY).contains(&key.len()) || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return invalid(format!(
            "key must be 1 to {MAX_KEY} letters, digits and signs, without spaces"
        ));
    }
    Ok(())
}

/// The address as Claude Code will read it, which is by the same rules: what is
/// stored and shown is where the key goes, whatever somebody typed. What the
/// rules take apart or drop without a word is refused.
fn checked_address(given: &str) -> Result<String, ApiError> {
    let is_odd =
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '@' | '?' | '#');
    let has_scheme = given.starts_with("http://") || given.starts_with("https://");
    let url = Url::parse(given)
        .ok()
        .filter(|url| has_scheme && !given.contains(is_odd) && url.has_host());
    let address = url.map(|url| url.as_str().trim_end_matches('/').to_owned());
    match address.filter(|address| address.len() <= MAX_ADDRESS) {
        Some(address) => Ok(address),
        None => invalid(format!(
            "address must begin with http:// or https://, have at most {MAX_ADDRESS} characters, \
             and hold no user name, password, query or spaces"
        )),
    }
}

/// A backend without its key.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Backend {
    pub id: Uuid,
    team_id: Option<Uuid>,
    user_id: Option<Uuid>,
    pub kind: Kind,
    pub name: String,
    pub address: String,
    pub model: String,
    pub small_model: Option<String>,
    pub has_key: bool,
    /// Another one after each change, also of the key.
    pub version: i32,
}

/// The columns of a [`Backend`], from `backends b`.
macro_rules! columns {
    () => {
        "b.id, b.team_id, b.user_id, b.kind, b.name, b.address, b.model, b.small_model, \
         b.sealed IS NOT NULL AS has_key, b.version"
    };
}

/// Whether the user `u` can use the backend `b` of the team `t`, if signed in
/// after `$2`: the same rule as in [`secrets::usable_by`].
macro_rules! usable {
    () => {
        "coalesce(b.user_id = u.id
             OR (NOT u.blocked AND u.last_sign_in > $2
                 AND (b.scope = 'global' OR t.oidc_group = ANY(u.groups))), false)"
    };
}

impl Backend {
    pub fn scope(&self) -> Scope {
        // The database keeps these two and `scope` consistent.
        match (self.team_id, self.user_id) {
            (Some(id), _) => Scope::Team(id),
            (_, Some(id)) => Scope::User(id),
            _ => Scope::Global,
        }
    }

    pub fn fields(&self) -> Fields {
        Fields {
            kind: self.kind,
            name: self.name.clone(),
            address: self.address.clone(),
            model: self.model.clone(),
            small_model: self.small_model.clone(),
        }
    }

    /// Whether key and prompts travel unencrypted.
    pub fn is_plain(&self) -> bool {
        self.address.starts_with("http://")
    }

    /// Whether the address looks like one of a private network.
    pub fn is_private(&self) -> bool {
        let is_private = |ip: Ipv4Addr| {
            // Of providers and of networks such as Tailscale's: 100.64.0.0/10.
            let is_shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            let is_here = ip.is_loopback() || ip.is_unspecified();
            is_here || is_shared || ip.is_private() || ip.is_link_local()
        };
        let url = Url::parse(&self.address).ok();
        match url.as_ref().and_then(Url::host) {
            Some(Host::Ipv4(ip)) => is_private(ip),
            Some(Host::Ipv6(ip)) => match ip.to_ipv4_mapped() {
                Some(ip) => is_private(ip),
                None => {
                    let is_here = ip.is_loopback() || ip.is_unspecified();
                    is_here || ip.is_unique_local() || ip.is_unicast_link_local()
                }
            },
            Some(Host::Domain(name)) => {
                let name = name.strip_suffix('.').unwrap_or(name);
                let endings = [".local", ".lan", ".internal", ".home.arpa", ".localhost"];
                !name.contains('.') || endings.iter().any(|ending| name.ends_with(ending))
            }
            None => false,
        }
    }
}

/// A backend in the list of somebody who can use or manage it.
pub struct Listed {
    pub backend: Backend,
    pub can_use: bool,
    pub can_manage: bool,
}

/// The backends that `user` can use at `now` or manage, by name. `teams` are
/// those that they see. Not even an admin gets another user's. A token can use none,
/// and gets all shared ones.
pub async fn for_user(
    pool: &PgPool,
    user: &Principal,
    teams: &[TeamView],
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        backend: Backend,
        can_use: bool,
    }
    let ids: Vec<Uuid> = teams.iter().map(|view| view.team.id).collect();
    let rows: Vec<Row> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", ",
        usable!(),
        " AS can_use
         FROM backends b LEFT JOIN users u ON u.id = $1 LEFT JOIN teams t ON t.id = b.team_id
         WHERE b.scope = 'global' OR b.team_id = ANY($3) OR b.user_id = $1
         ORDER BY b.name, b.id"
    ))
    .bind(user.user_id())
    .bind(now - SHARED_FOR)
    .bind(ids)
    .fetch_all(pool)
    .await
    .context("cannot list backends")?;
    let manages = |backend: &Backend| match backend.scope() {
        Scope::Global => user.is_admin(),
        Scope::Team(id) => {
            let mut teams = teams.iter();
            teams.any(|view| view.team.id == id && view.can_manage)
                && check_kind(user, backend.scope(), backend.kind).is_ok()
        }
        Scope::User(_) => true,
    };
    let each = rows.into_iter().map(|row| Listed {
        can_manage: manages(&row.backend),
        can_use: row.can_use,
        backend: row.backend,
    });
    let is_seen = |one: &Listed| one.can_use || one.can_manage || user.sees_all();
    Ok(each.filter(is_seen).collect())
}

/// A backend that somebody can use, with its key.
#[derive(sqlx::FromRow)]
pub struct Usable {
    #[sqlx(flatten)]
    pub backend: Backend,
    sealed: Option<Vec<u8>>,
}

impl Usable {
    /// The variables that make Claude Code use it, as the desktop app sets them
    /// in `app/src-tauri/src/docker/workspace_env.rs`. An error names the backend
    /// by its id alone.
    pub fn variables(&self, sealer: &Sealer) -> Result<Vec<(&'static str, Zeroizing<String>)>> {
        let Backend {
            id,
            kind,
            address,
            model,
            small_model,
            ..
        } = &self.backend;
        let key = match &self.sealed {
            Some(sealed) => {
                let opened = sealer.open(&context(*id, *kind, address), sealed);
                let mut opened = opened.with_context(|| format!("cannot open backend {id}"))?;
                // Without what it says, which can quote the key.
                String::from_utf8(std::mem::take(&mut *opened))
                    .map_err(|_| anyhow::anyhow!("the key of backend {id} is no text"))?
            }
            None => kind.placeholder().into(),
        };
        let plain = |text: &String| Zeroizing::new(text.clone());
        Ok(vec![
            ("ANTHROPIC_BASE_URL", plain(address)),
            ("ANTHROPIC_AUTH_TOKEN", Zeroizing::new(key)),
            ("ANTHROPIC_MODEL", plain(model)),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", plain(model)),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", plain(model)),
            (
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                plain(small_model.as_ref().unwrap_or(model)),
            ),
            ("ANTHROPIC_DEFAULT_FABLE_MODEL", plain(model)),
        ])
    }
}

/// What a key is sealed for.
fn context(id: Uuid, kind: Kind, address: &str) -> String {
    format!("backend:{id}:{}:{address}", kind.as_str())
}

/// The backends that a system of this user may use at `now`, or `only` one of
/// them, as the database says at this moment. That is not what they may manage.
pub async fn usable_by(
    db: impl PgExecutor<'_>,
    user: Uuid,
    now: DateTime<Utc>,
    only: Option<Uuid>,
) -> Result<Vec<Usable>> {
    sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", b.sealed
         FROM users u CROSS JOIN backends b LEFT JOIN teams t ON t.id = b.team_id
         WHERE u.id = $1 AND ($3::uuid IS NULL OR b.id = $3) AND ",
        usable!(),
        " ORDER BY b.name, b.id"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(only)
    .fetch_all(db)
    .await
    .context("cannot list a user's backends")
}

/// Whether signing in again would let `user` use this backend: it is for them by
/// the groups of their last sign-in, which only was too long ago.
pub async fn is_only_late(pool: &PgPool, user: Uuid, id: Uuid) -> Result<bool> {
    let last: DateTime<Utc> = sqlx::query_scalar("SELECT last_sign_in FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .context("cannot look up a user's last sign-in")?;
    Ok(!usable_by(pool, user, last, Some(id)).await?.is_empty())
}

/// The backend, if `owner` may choose it for a system at `now`. One that is not
/// for them is not found, as one that does not exist.
pub async fn choose(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Backend, ApiError> {
    let found = usable_by(&mut **tx, owner, now, Some(id)).await?.pop();
    found.map(|found| found.backend).ok_or(ApiError::NotFound)
}

/// Whether `actor` may add, change or remove one of this kind there, given that
/// they manage the place. Whoever chooses a server sends it all their prompts
/// and code, so for others an admin names it.
fn check_kind(actor: &Principal, scope: Scope, kind: Kind) -> Result<(), ApiError> {
    if matches!(scope, Scope::Team(_)) && !actor.is_admin() && kind != Kind::OllamaCloud {
        return Err(ApiError::Refused(
            "a team's manager may manage backends of Ollama Cloud only: an admin must do it".into(),
        ));
    }
    Ok(())
}

/// Whether `actor` may add, change and remove backends of this kind there. Fails
/// and locks as [`secrets::require_writer`] does.
pub async fn require_writer(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    scope: Scope,
    kind: Kind,
) -> Result<(), ApiError> {
    secrets::require_writer(tx, actor, scope).await?;
    check_kind(actor, scope, kind)
}

/// The backend, if `actor` may change it, whose row stays locked until `tx`
/// ends. Fails as [`require_writer`] does.
pub async fn find_for_change(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    id: Uuid,
) -> Result<Backend, ApiError> {
    // Read first without a lock, which must come after the team's. The scope
    // never changes, and the kind may.
    let query = concat!("SELECT ", columns!(), " FROM backends b WHERE b.id = $1");
    let backend = find(tx, id, query).await?;
    secrets::require_writer(tx, actor, backend.scope()).await?;
    let query = concat!(
        "SELECT ",
        columns!(),
        " FROM backends b WHERE b.id = $1 FOR UPDATE"
    );
    let backend = find(tx, id, query).await?;
    check_kind(actor, backend.scope(), backend.kind)?;
    Ok(backend)
}

async fn find(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    query: &'static str,
) -> Result<Backend, ApiError> {
    let backend: Option<Backend> = sqlx::query_as(query)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a backend")?;
    backend.ok_or(ApiError::NotFound)
}

/// Fails as a conflict if there is no room for another backend there. Until `tx`
/// ends, nobody else can add one.
async fn require_room(tx: &mut Transaction<'_, Postgres>, scope: Scope) -> Result<(), ApiError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(
             hashtextextended(jsonb_build_array('backends', $1::text, $2::uuid)::text, 0))",
    )
    .bind(scope.name())
    .bind(scope.team_id().or(scope.user_id()))
    .execute(&mut **tx)
    .await
    .context("cannot lock a place for backends")?;
    // A statement of its own, to see what was added while this one waited.
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM backends
         WHERE scope = $1 AND team_id IS NOT DISTINCT FROM $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(scope.name())
    .bind(scope.team_id())
    .bind(scope.user_id())
    .fetch_one(&mut **tx)
    .await
    .context("cannot count backends")?;
    let (max, there_are, backends) = match scope {
        Scope::Global => (MAX_SHARED, "there are already", "backends for everybody"),
        Scope::Team(_) => (MAX_SHARED, "the team already has", "backends"),
        Scope::User(_) => (MAX_OWN, "you already have", "backends of your own"),
    };
    if count >= max {
        return Err(ApiError::Conflict(format!(
            "{there_are} {max} {backends}, the most there can be; delete one first"
        )));
    }
    Ok(())
}

/// Adds a backend, for a caller whom [`require_writer`] let through. Fails as a
/// conflict if its owner has one with this name, or as many as there can be, or if
/// the ID was already used, whoever that was.
pub async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    id: Uuid,
    scope: Scope,
    fields: &Fields,
    key: Option<&str>,
) -> Result<Backend, ApiError> {
    if let Some(key) = key {
        check_key(key)?;
    }
    need_key(fields.kind, key.is_some())?;
    // Systems keep the choice of one that is gone, and must not get another for it.
    let is_chosen: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM systems WHERE backend_id = $1)")
            .bind(id)
            .fetch_one(&mut **tx)
            .await
            .context("cannot create a backend")?;
    if is_chosen {
        return Err(id_taken());
    }
    require_room(tx, scope).await?;
    let context = context(id, fields.kind, &fields.address);
    sqlx::query_as(concat!(
        "INSERT INTO backends AS b
             (id, scope, team_id, user_id, kind, name, address, model, small_model, sealed,
              updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, clock_timestamp())
         RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(scope.name())
    .bind(scope.team_id())
    .bind(scope.user_id())
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.address)
    .bind(&fields.model)
    .bind(&fields.small_model)
    .bind(key.map(|key| sealer.seal(&context, key.as_bytes())))
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot create a backend"))
}

/// What a change does to the key.
pub enum KeyChange<'a> {
    Keep,
    Remove,
    Set(&'a str),
}

/// Changes the backend that [`find_for_change`] found, for a caller whom
/// [`require_writer`] let through for the new kind too. Fails as a conflict if
/// the kept key would go to another server, or as [`insert`] does.
pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    old: &Backend,
    fields: &Fields,
    key: &KeyChange<'_>,
) -> Result<(), ApiError> {
    let is_elsewhere = (fields.kind, &fields.address) != (old.kind, &old.address);
    let (is_kept, key) = match key {
        KeyChange::Keep if is_elsewhere && old.has_key => {
            return Err(ApiError::Conflict(
                "the type or address is another one, so the key must be entered again".into(),
            ))
        }
        KeyChange::Keep => (true, None),
        KeyChange::Remove => (false, None),
        KeyChange::Set(key) => {
            check_key(key)?;
            (false, Some(key))
        }
    };
    need_key(fields.kind, key.is_some() || is_kept && old.has_key)?;
    let context = context(old.id, fields.kind, &fields.address);
    sqlx::query(
        "UPDATE backends SET kind = $2, name = $3, address = $4, model = $5, small_model = $6,
             sealed = CASE WHEN $7 THEN sealed ELSE $8 END,
             version = version + 1, updated_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(old.id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.address)
    .bind(&fields.model)
    .bind(&fields.small_model)
    .bind(is_kept)
    .bind(key.map(|key| sealer.seal(&context, key.as_bytes())))
    .execute(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot change a backend"))?;
    Ok(())
}

fn need_key(kind: Kind, has_key: bool) -> Result<(), ApiError> {
    match kind == Kind::OllamaCloud && !has_key {
        true => invalid("key is required for Ollama Cloud"),
        false => Ok(()),
    }
}

pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM backends WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot delete a backend")?;
    Ok(())
}

fn id_taken() -> ApiError {
    ApiError::Conflict("a backend with this id was already made".into())
}

/// What a failed write means: that the name or ID was taken, or that something else
/// went wrong.
fn refused(error: sqlx::Error, context: &'static str) -> ApiError {
    let constraint = error.as_database_error().and_then(|e| e.constraint());
    match constraint {
        Some("backends_pkey") => id_taken(),
        Some("backends_name_per_owner") => {
            ApiError::Conflict("there is already a backend with this name".into())
        }
        _ => anyhow::Error::new(error).context(context).into(),
    }
}
