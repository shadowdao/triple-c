//! Secrets: for everybody, for a team or for one user. A value goes in and
//! comes out only through a [`SecretStore`]; nothing else here holds one.

use std::future::Future;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::auth::Principal;
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::teams::{self, TeamView};

mod value;
mod variable;

pub use value::{SecretValue, MAX_VARIABLE};
pub use variable::{rules, variable_rule, VariableRule, CREDENTIAL_ENDINGS};

/// How long after signing in a user may use shared secrets and backends: their groups are
/// read at sign-in alone, so they may have left since.
pub(crate) const SHARED_FOR: TimeDelta = TimeDelta::days(7);

/// The most secrets a user may have of their own.
pub const MAX_OWN: i64 = 200;
/// The most secrets a team may have, and the most global ones.
pub const MAX_SHARED: i64 = 500;

/// The most secrets that can be chosen for a system.
pub const MAX_CHOSEN: usize = 100;

/// The longest value that can be visible: a list has all of them.
const MAX_VISIBLE: usize = 4 * 1024;

/// Who may use the secret `s` at the moment, with its team `t` if it has one: the user
/// `u`. Shared ones only if they signed in after the parameter that is named.
macro_rules! may_use {
    ($after:literal) => {
        concat!(
            "(s.user_id = u.id OR (",
            $crate::teams::may_share!($after),
            " AND (s.scope = 'global' OR ",
            $crate::teams::is_member!(),
            ")))"
        )
    };
}

/// Whose secret it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    Team(Uuid),
    User(Uuid),
}

impl Scope {
    /// As the database and the API write it.
    pub fn name(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Team(_) => "team",
            Scope::User(_) => "user",
        }
    }

    pub fn team_id(self) -> Option<Uuid> {
        match self {
            Scope::Team(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn user_id(self) -> Option<Uuid> {
        match self {
            Scope::User(id) => Some(id),
            _ => None,
        }
    }
}

/// What is said about a secret beside what it is called and holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Terms {
    /// Whether every system that can have it gets it.
    pub required: bool,
    /// Whether whoever may use it is shown its value.
    pub visible: bool,
    /// Whether every system of its owner gets it.
    pub on_all_systems: bool,
}

impl Terms {
    /// Whether they are possible for a secret there of this kind, and for `value` if a
    /// new one is given.
    pub fn check(
        self,
        scope: Scope,
        kind: &str,
        value: Option<&SecretValue>,
    ) -> Result<(), ApiError> {
        if self.on_all_systems && !matches!(scope, Scope::User(_)) {
            return Err(ApiError::Invalid(
                "only a secret of one's own can be on all systems; a shared one can be required"
                    .into(),
            ));
        }
        if self.visible && kind != "env" {
            return Err(ApiError::Invalid(
                "only the value of a variable can be visible".into(),
            ));
        }
        match value {
            Some(SecretValue::Env { value, .. }) if self.visible && value.len() > MAX_VISIBLE => {
                Err(ApiError::Invalid(format!(
                    "a value that can be seen must be at most {} KiB; a hidden one can be longer",
                    MAX_VISIBLE / 1024
                )))
            }
            _ => Ok(()),
        }
    }
}

/// All there is to see of a secret, but for the value of one that is visible: see
/// [`SecretStore::visible`].
#[derive(Debug, Clone, PartialEq)]
pub struct SecretView {
    pub id: Uuid,
    pub scope: Scope,
    pub kind: String,
    pub name: String,
    /// See [`SecretValue::meta`].
    pub meta: Value,
    pub terms: Terms,
    /// Raised with every change.
    pub version: i32,
    pub updated_at: DateTime<Utc>,
    /// The label of whoever set the value, as it was then. A new name or
    /// `required` does not change it.
    pub value_set_by: Option<String>,
    /// Whether that was an admin.
    pub set_by_admin: bool,
    pub can_manage: bool,
}

/// The columns of a [`Row`], from `secrets s`.
macro_rules! columns {
    () => {
        "s.id, s.team_id, s.user_id, s.kind, s.name, s.meta, s.required, s.visible, s.on_all_systems, \
         s.version, s.updated_at, s.value_set_by, s.set_by_admin"
    };
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    team_id: Option<Uuid>,
    user_id: Option<Uuid>,
    kind: String,
    name: String,
    meta: Value,
    required: bool,
    visible: bool,
    on_all_systems: bool,
    version: i32,
    updated_at: DateTime<Utc>,
    value_set_by: Option<String>,
    set_by_admin: bool,
}

impl Row {
    fn scope(&self) -> Scope {
        // The database keeps these two and `scope` consistent.
        match (self.team_id, self.user_id) {
            (Some(id), _) => Scope::Team(id),
            (_, Some(id)) => Scope::User(id),
            _ => Scope::Global,
        }
    }

    fn view(self, can_manage: bool) -> SecretView {
        SecretView {
            scope: self.scope(),
            id: self.id,
            kind: self.kind,
            name: self.name,
            meta: self.meta,
            terms: Terms {
                required: self.required,
                visible: self.visible,
                on_all_systems: self.on_all_systems,
            },
            version: self.version,
            updated_at: self.updated_at,
            value_set_by: self.value_set_by,
            set_by_admin: self.set_by_admin,
            can_manage,
        }
    }
}

/// Where values are kept. A store outside the database would go here.
pub trait SecretStore {
    /// Stores the value of the secret `id`, whose row exists, as part of `tx`.
    fn put(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        value: &SecretValue,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Who may have the value is for the caller to check. An error names the
    /// secret by its id alone.
    fn get(&self, id: Uuid) -> impl Future<Output = Result<SecretValue>> + Send;

    /// The same as part of `tx`, for a change that leaves some of it as it is.
    fn get_for_change(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> impl Future<Output = Result<SecretValue>> + Send;

    /// The same for a list, and only if the secret is visible and still has this version:
    /// what was seen of it before does not say that it is not hidden by now.
    fn visible(
        &self,
        id: Uuid,
        version: i32,
    ) -> impl Future<Output = Result<Option<SecretValue>>> + Send;
}

/// Keeps values in the database, sealed and bound to their row.
#[derive(Clone)]
pub struct DbSecretStore {
    pool: PgPool,
    sealer: Arc<Sealer>,
}

impl DbSecretStore {
    pub fn new(pool: PgPool, sealer: Arc<Sealer>) -> DbSecretStore {
        DbSecretStore { pool, sealer }
    }

    async fn read(&self, db: impl PgExecutor<'_>, id: Uuid) -> Result<SecretValue> {
        let sealed: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sealed FROM secrets WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await
                .with_context(|| format!("cannot read secret {id}"))?;
        let sealed = sealed.ok_or_else(|| anyhow!("there is no secret {id}"))?;
        self.open(id, &sealed)
    }

    fn open(&self, id: Uuid, sealed: &[u8]) -> Result<SecretValue> {
        let json = self
            .sealer
            .open(&context(id), sealed)
            .with_context(|| format!("cannot open secret {id}"))?;
        SecretValue::from_json(&json)
            .ok_or_else(|| anyhow!("secret {id} is not in a form this service knows"))
    }
}

fn context(id: Uuid) -> String {
    format!("secret:{id}")
}

impl SecretStore for DbSecretStore {
    async fn put(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        value: &SecretValue,
    ) -> Result<()> {
        let sealed = self.sealer.seal(&context(id), &value.to_json());
        let done = sqlx::query("UPDATE secrets SET sealed = $2 WHERE id = $1")
            .bind(id)
            .bind(sealed)
            .execute(&mut **tx)
            .await
            .with_context(|| format!("cannot store secret {id}"))?;
        if done.rows_affected() != 1 {
            bail!("there is no secret {id} to store a value for");
        }
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<SecretValue> {
        self.read(&self.pool, id).await
    }

    async fn get_for_change(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<SecretValue> {
        self.read(&mut **tx, id).await
    }

    async fn visible(&self, id: Uuid, version: i32) -> Result<Option<SecretValue>> {
        let sealed: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT sealed FROM secrets WHERE id = $1 AND version = $2 AND visible",
        )
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
        .with_context(|| format!("cannot read secret {id}"))?;
        sealed.map(|sealed| self.open(id, &sealed)).transpose()
    }
}

/// A secret in the list of whoever asks.
pub struct Listed {
    pub secret: SecretView,
    /// Whether their systems may be given it now: see [`usable_by`].
    pub can_use: bool,
    /// Those of their own systems that it was chosen for.
    pub systems: Vec<Uuid>,
}

#[derive(sqlx::FromRow)]
struct ListedRow {
    #[sqlx(flatten)]
    row: Row,
    can_use: bool,
    systems: Vec<Uuid>,
}

/// The secrets `user` may know of, by name: global ones, those of the teams
/// they see, and their own. Not even an admin gets another user's, and a token gets
/// nobody's.
///
/// At most `count` of them, from the one after `last` on. `teams` are those that
/// the user sees.
pub async fn for_user(
    pool: &PgPool,
    user: &Principal,
    teams: &[TeamView],
    last: Option<&SecretView>,
    count: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    let ids: Vec<Uuid> = teams.iter().map(|view| view.team.id).collect();
    let rows: Vec<ListedRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", coalesce(",
        may_use!("$6"),
        ", false) AS can_use,
           ARRAY(
               SELECT y.id FROM system_secrets c JOIN systems y ON y.id = c.system_id
               WHERE c.secret_id = s.id AND y.owner_id = $2 ORDER BY y.id
           ) AS systems
         FROM secrets s
             LEFT JOIN teams t ON t.id = s.team_id
             LEFT JOIN users u ON u.id = $2
         WHERE (s.scope = 'global' OR s.team_id = ANY($1) OR s.user_id = $2)
             AND ($3::text IS NULL OR (s.name, s.id) > ($3, $4))
         ORDER BY s.name, s.id
         LIMIT $5"
    ))
    .bind(ids)
    .bind(user.user_id())
    .bind(last.map(|last| &last.name))
    .bind(last.map(|last| last.id))
    .bind(count)
    .bind(now - SHARED_FOR)
    .fetch_all(pool)
    .await
    .context("cannot list secrets")?;
    let manages = |scope| match scope {
        Scope::Global => user.is_admin(),
        Scope::Team(id) => teams
            .iter()
            .any(|view| view.team.id == id && view.can_manage),
        Scope::User(_) => true,
    };
    Ok(rows
        .into_iter()
        .map(|listed| {
            let can_manage = manages(listed.row.scope());
            Listed {
                secret: listed.row.view(can_manage),
                can_use: listed.can_use,
                systems: listed.systems,
            }
        })
        .collect())
}

/// The most of [`choices`] that are looked up.
const MOST_CHOICES: i64 = 20;

/// Which servers `user` has chosen a shared SSH key for, and on which of their systems. A few
/// at most: each can be 10 KiB, and a system says it of its own ones.
pub async fn choices(
    pool: &PgPool,
    user: Uuid,
    secret: Uuid,
) -> Result<Vec<(Option<Value>, Vec<Uuid>)>> {
    sqlx::query_as(
        "SELECT c.chosen_for, array_agg(y.id ORDER BY y.id)
         FROM system_secrets c JOIN systems y ON y.id = c.system_id
         WHERE c.secret_id = $1 AND y.owner_id = $2
         GROUP BY c.chosen_for ORDER BY min(y.id::text) LIMIT $3",
    )
    .bind(secret)
    .bind(user)
    .bind(MOST_CHOICES)
    .fetch_all(pool)
    .await
    .context("cannot look up what a secret was chosen for")
}

#[derive(sqlx::FromRow)]
struct Usable {
    #[sqlx(flatten)]
    row: Row,
    manager_group: Option<String>,
    is_admin: bool,
    groups: Vec<String>,
}

/// The secrets that a system of this user may be given at `now`, by name.
///
/// That is not what they may see: managing a team's secrets, or being an
/// admin, does not let anybody use them. Shared secrets are left out if the
/// user is blocked or last signed in 7 days ago or longer. All of it is what
/// the database says at this moment, whatever a session says.
pub async fn usable_by(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<SecretView>> {
    let rows: Vec<Usable> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", t.manager_group, u.is_admin, u.groups
         FROM users u CROSS JOIN secrets s LEFT JOIN teams t ON t.id = s.team_id
         WHERE u.id = $1 AND ",
        may_use!("$2"),
        " ORDER BY s.name, s.id"
    ))
    .bind(user_id)
    .bind(now - SHARED_FOR)
    .fetch_all(db)
    .await
    .context("cannot list a user's secrets")?;
    Ok(rows
        .into_iter()
        .map(|usable| {
            let can_manage = match usable.row.scope() {
                Scope::Global => usable.is_admin,
                Scope::Team(_) => teams::manages(
                    usable.is_admin,
                    &usable.groups,
                    usable.manager_group.as_ref(),
                ),
                Scope::User(_) => true,
            };
            usable.row.view(can_manage)
        })
        .collect())
}

/// Whether `actor` may add, change and remove secrets there: not found if
/// they may not know of the place, and forbidden if they may only see it.
///
/// Call it as [`teams::require_manager`] says; it locks a team as that does.
pub async fn require_writer(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    scope: Scope,
) -> Result<(), ApiError> {
    match scope {
        Scope::Global if actor.is_admin() => Ok(()),
        Scope::Global => Err(ApiError::Forbidden),
        Scope::Team(id) => teams::require_manager(tx, actor, id).await.map(drop),
        Scope::User(id) if actor.user_id() == Some(id) => Ok(()),
        Scope::User(_) => Err(ApiError::NotFound),
    }
}

/// The secret, if `actor` may change it, whose row stays locked until `tx`
/// ends. Fails as [`require_writer`] does.
pub async fn find_for_change(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    id: Uuid,
) -> Result<SecretView, ApiError> {
    // Read first without a lock, which must come after the team's. A secret's
    // scope never changes.
    let row = find(
        tx,
        id,
        concat!("SELECT ", columns!(), " FROM secrets s WHERE s.id = $1"),
    )
    .await?;
    require_writer(tx, actor, row.scope()).await?;
    let row = find(
        tx,
        id,
        concat!(
            "SELECT ",
            columns!(),
            " FROM secrets s WHERE s.id = $1 FOR UPDATE"
        ),
    )
    .await?;
    Ok(row.view(true))
}

async fn find(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    query: &'static str,
) -> Result<Row, ApiError> {
    let row: Option<Row> = sqlx::query_as(query)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a secret")?;
    row.ok_or(ApiError::NotFound)
}

/// Fails as a conflict if there is no room for `more` secrets there. Until
/// `tx` ends, nobody else can add one: the team is locked only against
/// changes to it, and for global secrets there is no row to lock.
async fn require_room(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    more: i64,
) -> Result<(), ApiError> {
    let owner = scope.team_id().or(scope.user_id());
    sqlx::query(
        "SELECT pg_advisory_xact_lock(
             hashtextextended(jsonb_build_array('secrets', $1::text, $2::uuid)::text, 0))",
    )
    .bind(scope.name())
    .bind(owner)
    .execute(&mut **tx)
    .await
    .context("cannot lock a place for secrets")?;
    // A statement of its own, to see what was added while this one waited.
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM secrets
         WHERE scope = $1 AND team_id IS NOT DISTINCT FROM $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(scope.name())
    .bind(scope.team_id())
    .bind(scope.user_id())
    .fetch_one(&mut **tx)
    .await
    .context("cannot count secrets")?;
    let (max, there_are, secrets) = match scope {
        Scope::Global => (MAX_SHARED, "there are already", "global secrets"),
        Scope::Team(_) => (MAX_SHARED, "the team already has", "secrets"),
        Scope::User(_) => (MAX_OWN, "you already have", "secrets of your own"),
    };
    if count >= max {
        return Err(ApiError::Conflict(format!(
            "{there_are} {max} {secrets}, the most there can be; delete one first"
        )));
    }
    if count + more > max {
        return Err(ApiError::Conflict(format!(
            "of the {max} {secrets} that there can be, {count} are there already: there is no \
             room for {more} more"
        )));
    }
    Ok(())
}

/// Adds a secret, for a caller whom [`require_writer`] let through. Fails as
/// a conflict if its owner has one with this name, or as many as there can be.
pub async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    store: &impl SecretStore,
    scope: Scope,
    name: &str,
    terms: Terms,
    value: &SecretValue,
    actor: &Principal,
) -> Result<SecretView, ApiError> {
    require_room(tx, scope, 1).await?;
    insert_one(tx, store, scope, name, terms, value, actor).await
}

/// Adds several, each with its name, as [`insert`] does. If one cannot be added, `tx` is
/// for nothing any more.
pub async fn insert_several(
    tx: &mut Transaction<'_, Postgres>,
    store: &impl SecretStore,
    scope: Scope,
    terms: Terms,
    values: &[(String, SecretValue)],
    actor: &Principal,
) -> Result<Vec<SecretView>, ApiError> {
    require_room(tx, scope, values.len() as i64).await?;
    let names: Vec<&str> = values.iter().map(|(name, _)| &**name).collect();
    // The database would not say which.
    let taken: Option<String> = sqlx::query_scalar(
        "SELECT name FROM secrets
         WHERE scope = $1 AND team_id IS NOT DISTINCT FROM $2 AND user_id IS NOT DISTINCT FROM $3
             AND name = ANY($4)
         ORDER BY name LIMIT 1",
    )
    .bind(scope.name())
    .bind(scope.team_id())
    .bind(scope.user_id())
    .bind(names)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look for the names of secrets")?;
    if let Some(name) = taken {
        return Err(ApiError::Conflict(format!(
            "there is already a secret called \"{name}\""
        )));
    }
    let mut added = Vec::with_capacity(values.len());
    for (name, value) in values {
        added.push(insert_one(tx, store, scope, name, terms, value, actor).await?);
    }
    Ok(added)
}

async fn insert_one(
    tx: &mut Transaction<'_, Postgres>,
    store: &impl SecretStore,
    scope: Scope,
    name: &str,
    terms: Terms,
    value: &SecretValue,
    actor: &Principal,
) -> Result<SecretView, ApiError> {
    // The store fills in what is sealed, in this transaction.
    let row: Row = sqlx::query_as(concat!(
        "INSERT INTO secrets AS s
             (id, scope, team_id, user_id, kind, name, meta, required, visible, on_all_systems,
              value_set_by, set_by_admin, updated_at, sealed)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, clock_timestamp(), '')
         RETURNING ",
        columns!()
    ))
    .bind(Uuid::new_v4())
    .bind(scope.name())
    .bind(scope.team_id())
    .bind(scope.user_id())
    .bind(value.kind())
    .bind(name)
    .bind(value.meta())
    .bind(terms.required)
    .bind(terms.visible)
    .bind(terms.on_all_systems)
    .bind(actor.label())
    .bind(actor.is_admin())
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot create a secret"))?;
    store.put(tx, row.id, value).await?;
    Ok(row.view(true))
}

/// The user's own secrets that all of their systems get, by name.
pub async fn on_all_systems(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
) -> Result<Vec<SecretView>> {
    let rows: Vec<Row> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM secrets s WHERE s.user_id = $1 AND s.on_all_systems ORDER BY s.name, s.id"
    ))
    .bind(user)
    .fetch_all(&mut **tx)
    .await
    .context("cannot look up the secrets on all systems")?;
    Ok(rows.into_iter().map(|row| row.view(true)).collect())
}

/// Changes the secret [`find_for_change`] found, and its value if there is a
/// new one, which must be of the same kind. Fails as a conflict if its owner
/// has another with this name.
pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    store: &impl SecretStore,
    secret: &SecretView,
    name: &str,
    terms: Terms,
    value: Option<&SecretValue>,
    actor: &Principal,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE secrets SET name = $2, required = $3, meta = coalesce($4, meta),
             version = version + 1, value_set_by = coalesce($5, value_set_by),
             set_by_admin = coalesce($6, set_by_admin), visible = $7, on_all_systems = $8,
             updated_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(secret.id)
    .bind(name)
    .bind(terms.required)
    .bind(value.map(SecretValue::meta))
    .bind(value.map(|_| actor.label()))
    .bind(value.map(|_| actor.is_admin()))
    .bind(terms.visible)
    .bind(terms.on_all_systems)
    .execute(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot change a secret"))?;
    if let Some(value) = value {
        store.put(tx, secret.id, value).await?;
    }
    Ok(())
}

pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM secrets WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot delete a secret")?;
    Ok(())
}

/// What a failed write means: that the name was taken, or that something else
/// went wrong.
fn refused(error: sqlx::Error, context: &'static str) -> ApiError {
    let constraint = error.as_database_error().and_then(|e| e.constraint());
    match constraint {
        Some("secrets_name_per_owner") => {
            ApiError::Conflict("there is already a secret with this name".into())
        }
        _ => anyhow::Error::new(error).context(context).into(),
    }
}
