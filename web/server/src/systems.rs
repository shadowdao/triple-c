//! Systems: the machines people open terminals on, and how the service knows
//! which one is calling.
//!
//! A machine's connector makes a credential, saves it, and presents it with a
//! one-time token. From then on the credential alone says which system it is:
//! nothing else a connector sends does.
//!
//! Whatever changes a system's credentials or tokens locks the system's row
//! first, so that such changes take turns. A transaction that also locks users
//! does so before that.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome, Target};
use crate::auth::session::{hash, is_token, random_token};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::moves;
use crate::ports;
use crate::users;

/// How long an enrolment token is good for.
const TOKEN_VALID: TimeDelta = TimeDelta::minutes(30);
/// Use of a credential is noted at most this often.
const SEEN_EVERY: TimeDelta = TimeDelta::minutes(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct SystemId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct CredentialId(pub Uuid);

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct System {
    pub id: SystemId,
    pub owner_id: Uuid,
    pub name: String,
}

impl System {
    /// What an activity entry calls it.
    pub fn target(&self) -> Target {
        Target {
            kind: "system",
            id: Some(self.id.0),
            label: self.name.clone(),
        }
    }
}

/// What a credential that is not revoked is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum State {
    /// Known, but not used for the owner until [`activate`].
    Pending,
    /// The system's one connection.
    Active,
}

/// A machine that proved to be a system, and whose the system is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct Caller {
    pub owner: Uuid,
    pub system: SystemId,
    pub credential: CredentialId,
    /// As it was then.
    pub state: State,
}

/// Lets one machine become a system, once.
pub struct EnrolmentToken(String);

impl EnrolmentToken {
    /// For whoever sets the machine up, and for nobody else.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for EnrolmentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnrolmentToken(<redacted>)")
    }
}

/// What a connector made up to prove which system it is.
pub struct Credential(String);

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential(<redacted>)")
    }
}

/// Tells credentials apart without being one: its hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct CredentialKey([u8; 32]);

impl CredentialKey {
    pub(crate) fn of(credential: &str) -> CredentialKey {
        CredentialKey(Sha256::digest(credential.as_bytes()).into())
    }
}

/// What a connector presents. Tokens and credentials are 256 random bits in
/// unpadded URL-safe base64.
#[derive(Debug)]
pub enum Presented {
    Credential(Credential),
    Enrol {
        token: EnrolmentToken,
        credential: Credential,
    },
}

impl Presented {
    /// Reads an `Authorization` header: `Triple-C <credential>`, or
    /// `Triple-C-Enrol <token>.<credential>`.
    pub fn parse(authorization: &str) -> Option<Presented> {
        let checked = |text: &str| is_token(text).then(|| text.to_owned());
        match authorization.split_once(' ')? {
            ("Triple-C", credential) => {
                Some(Presented::Credential(Credential(checked(credential)?)))
            }
            ("Triple-C-Enrol", both) => {
                let (token, credential) = both.split_once('.')?;
                Some(Presented::Enrol {
                    token: EnrolmentToken(checked(token)?),
                    credential: Credential(checked(credential)?),
                })
            }
            _ => None,
        }
    }

    pub(crate) fn key(&self) -> CredentialKey {
        let (Presented::Credential(credential) | Presented::Enrol { credential, .. }) = self;
        CredentialKey::of(&credential.0)
    }
}

/// The system with this id, if it is `user`'s: not found otherwise, for admins
/// too. **The only way to load a system for a request**, but for what
/// [`find_for_admin`] is for.
pub async fn find(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    id: SystemId,
) -> Result<System, ApiError> {
    sqlx::query_as("SELECT id, owner_id, name FROM systems WHERE id = $1 AND owner_id = $2")
        .bind(id)
        .bind(user.id)
        .fetch_optional(db)
        .await
        .context("cannot look up a system")?
        .ok_or(ApiError::NotFound)
}

/// The names of this user's own systems.
pub async fn names(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
) -> Result<HashMap<SystemId, String>> {
    let names: Vec<(SystemId, String)> =
        sqlx::query_as("SELECT id, name FROM systems WHERE owner_id = $1")
            .bind(user.id)
            .fetch_all(db)
            .await
            .context("cannot list the names of systems")?;
    Ok(names.into_iter().collect())
}

/// The names of those of these systems that `owner` still has.
pub(crate) async fn names_of(
    db: impl PgExecutor<'_>,
    owner: Uuid,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, String>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let names: Vec<(SystemId, String)> =
        sqlx::query_as("SELECT id, name FROM systems WHERE owner_id = $1 AND id = ANY($2)")
            .bind(owner)
            .bind(ids)
            .fetch_all(db)
            .await
            .context("cannot look up the names of systems")?;
    Ok(names.into_iter().collect())
}

/// The system with this id, whoever owns it, for an admin who stops or deletes
/// it, or has it forgotten. **For nothing else**: what is on a system is its owner's alone.
pub async fn find_for_admin(
    tx: &mut Transaction<'_, Postgres>,
    admin: &CurrentUser,
    id: SystemId,
) -> Result<System, ApiError> {
    if !admin.is_admin {
        return Err(ApiError::Forbidden);
    }
    sqlx::query_as("SELECT id, owner_id, name FROM systems WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a system")?
        .ok_or(ApiError::NotFound)
}

/// Every system there is, with its owner: no more than an admin needs to stop
/// or delete one.
pub async fn list_all(db: impl PgExecutor<'_>) -> Result<Vec<Owned>> {
    sqlx::query_as(
        "SELECT s.id, s.name, s.owner_id, u.subject, u.email, u.display_name
         FROM systems s JOIN users u ON u.id = s.owner_id
         ORDER BY s.name, s.id",
    )
    .fetch_all(db)
    .await
    .context("cannot list systems")
}

/// A system in the list of all.
#[derive(Debug, sqlx::FromRow)]
pub struct Owned {
    pub id: SystemId,
    pub name: String,
    pub owner_id: Uuid,
    subject: String,
    email: Option<String>,
    display_name: Option<String>,
}

impl Owned {
    pub fn owner_label(&self) -> String {
        let (email, name) = (self.email.clone(), self.display_name.clone());
        users::label(email, name, self.subject.clone())
    }
}

/// A system in its owner's list.
#[derive(Debug, sqlx::FromRow)]
pub struct Listed {
    pub id: SystemId,
    pub name: String,
    pub created_at: DateTime<Utc>,
    /// When a machine last proved to be this system.
    pub last_seen: Option<DateTime<Utc>>,
    /// Whether it had a machine that is not let in any more, and nothing could
    /// enrol as it now.
    pub is_shut_out: bool,
    /// What was chosen for its terminals, which may be gone. `None` for Claude.
    pub backend_id: Option<Uuid>,
}

/// The systems of `user`, by name, or `only` one of them. An admin too gets only
/// their own.
pub async fn list(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    only: Option<SystemId>,
) -> Result<Vec<Listed>> {
    sqlx::query_as(
        "SELECT s.id, s.name, s.created_at, s.backend_id,
                (SELECT max(last_seen_at) FROM credentials WHERE system_id = s.id) AS last_seen,
                EXISTS (SELECT FROM credentials WHERE system_id = s.id)
                AND NOT EXISTS (SELECT FROM credentials
                                WHERE system_id = s.id AND state <> 'revoked')
                AND NOT EXISTS (SELECT FROM enrolments
                                WHERE system_id = s.id AND credential_id IS NULL
                                AND expires_at > now()) AS is_shut_out
         FROM systems s
         WHERE s.owner_id = $1 AND ($2::uuid IS NULL OR s.id = $2)
         ORDER BY s.name, s.id",
    )
    .bind(user.id)
    .bind(only)
    .fetch_all(db)
    .await
    .context("cannot list systems")
}

/// Which of these there still are.
pub async fn those_left(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashSet<SystemId>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let left: Vec<SystemId> = sqlx::query_scalar("SELECT id FROM systems WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(db)
        .await
        .context("cannot look which systems there are")?;
    Ok(left.into_iter().collect())
}

/// Fails as a conflict if the owner has a system with this name.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    name: &str,
) -> Result<System, ApiError> {
    sqlx::query_as(
        "INSERT INTO systems (id, owner_id, name) VALUES ($1, $2, $3)
         RETURNING id, owner_id, name",
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(name)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| {
        let constraint = error.as_database_error().and_then(|e| e.constraint());
        if constraint == Some("systems_name_per_owner") {
            return ApiError::Conflict("there is already a system with this name".into());
        }
        anyhow::Error::new(error)
            .context("cannot create a system")
            .into()
    })
}

/// Chooses the backend of the system's terminals, or Claude.
pub async fn set_backend(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    backend: Option<Uuid>,
) -> Result<()> {
    sqlx::query("UPDATE systems SET backend_id = $2 WHERE id = $1")
        .bind(system)
        .bind(backend)
        .execute(&mut **tx)
        .await
        .context("cannot choose a system's backend")?;
    Ok(())
}

/// Makes a token that lets one machine enrol as this system, and cancels the
/// earlier ones that were not used. A used one stays until it expires, for a
/// machine that did not get the answer.
pub async fn new_enrolment(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<EnrolmentToken> {
    lock(tx, system).await?;
    let now = Utc::now();
    sqlx::query(
        "DELETE FROM enrolments
         WHERE system_id = $1 AND (credential_id IS NULL OR expires_at <= $2)",
    )
    .bind(system)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot cancel enrolments")?;
    let token = EnrolmentToken(random_token()?);
    sqlx::query("INSERT INTO enrolments (token_hash, system_id, expires_at) VALUES ($1, $2, $3)")
        .bind(hash(&token.0))
        .bind(system)
        .bind(now + TOKEN_VALID)
        .execute(&mut **tx)
        .await
        .context("cannot create an enrolment")?;
    Ok(token)
}

/// Which system a connector is, if what it presents is good and the system's
/// owner is not blocked. The first use of a token enrols the machine, which is
/// recorded with the `address` it came from.
///
/// The credential may be revoked as soon as this returns: see [`standing`].
pub async fn authenticate(
    pool: &PgPool,
    presented: Presented,
    address: Option<IpAddr>,
    now: DateTime<Utc>,
) -> Result<Option<Caller>> {
    let found: Option<Caller> = match presented {
        Presented::Credential(credential) => sqlx::query_as(
            "SELECT s.owner_id AS owner, s.id AS system, c.id AS credential, c.state
             FROM credentials c
             JOIN systems s ON s.id = c.system_id
             JOIN users u ON u.id = s.owner_id
             WHERE c.hash = $1 AND c.state <> 'revoked' AND NOT u.blocked",
        )
        .bind(hash(&credential.0))
        .fetch_optional(pool)
        .await
        .context("cannot look up a credential")?,
        Presented::Enrol { token, credential } => {
            enrol(pool, &token, &credential, address, now).await?
        }
    };
    if let Some(caller) = found {
        note_use(pool, caller.credential, now).await?;
    }
    Ok(found)
}

/// What a credential is good for now, or `None` if it is revoked or the owner
/// of its system is blocked.
pub(crate) async fn standing(pool: &PgPool, credential: CredentialId) -> Result<Option<State>> {
    sqlx::query_scalar(
        "SELECT c.state
         FROM credentials c
         JOIN systems s ON s.id = c.system_id
         JOIN users u ON u.id = s.owner_id
         WHERE c.id = $1 AND c.state <> 'revoked' AND NOT u.blocked",
    )
    .bind(credential)
    .fetch_optional(pool)
    .await
    .context("cannot look up a credential")
}

/// Notes that a machine uses the credential, if that was not done in the last
/// minute.
pub(crate) async fn note_use(
    pool: &PgPool,
    credential: CredentialId,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "UPDATE credentials SET last_seen_at = $2
         WHERE id = $1 AND (last_seen_at IS NULL OR last_seen_at <= $3)",
    )
    .bind(credential)
    .bind(now)
    .bind(now - SEEN_EVERY)
    .execute(pool)
    .await
    .context("cannot note the use of a credential")?;
    Ok(())
}

async fn enrol(
    pool: &PgPool,
    token: &EnrolmentToken,
    credential: &Credential,
    address: Option<IpAddr>,
    now: DateTime<Utc>,
) -> Result<Option<Caller>> {
    let (token, credential) = (hash(&token.0), hash(&credential.0));
    let mut tx = pool.begin().await.context("cannot enrol a machine")?;
    // Only to know what to lock. A made-up or expired token locks nothing.
    let system: Option<System> = sqlx::query_as(
        "SELECT s.id, s.owner_id, s.name
         FROM enrolments e JOIN systems s ON s.id = e.system_id
         WHERE e.token_hash = $1 AND e.expires_at > $2",
    )
    .bind(&token)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await
    .context("cannot look up an enrolment")?;
    let Some(system) = system else {
        return Ok(None);
    };
    let caller = |credential, state| Caller {
        owner: system.owner_id,
        system: system.id,
        credential,
        state,
    };
    let owner = users::lock_rows(&mut tx, &[system.owner_id]).await?;
    if owner.iter().all(|owner| owner.blocked) {
        return Ok(None);
    }
    lock(&mut tx, system.id).await?;
    // Read now that nobody else can spend or cancel the token.
    let spent_on: Option<Option<CredentialId>> = sqlx::query_scalar(
        "SELECT credential_id FROM enrolments WHERE token_hash = $1 AND expires_at > $2",
    )
    .bind(&token)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await
    .context("cannot look up an enrolment")?;
    let Some(spent_on) = spent_on else {
        return Ok(None);
    };

    if let Some(id) = spent_on {
        let known: Option<(bool, String)> =
            sqlx::query_as("SELECT hash = $2, state FROM credentials WHERE id = $1")
                .bind(id)
                .bind(&credential)
                .fetch_optional(&mut *tx)
                .await
                .context("cannot look up a credential")?;
        let state = match known {
            Some((true, state)) if state == "active" => Some(State::Active),
            Some((true, state)) if state == "pending" => Some(State::Pending),
            Some((true, _)) => None,
            _ => {
                tracing::warn!(
                    "a used enrolment token of system {} came with another credential",
                    system.id.0
                );
                None
            }
        };
        return Ok(state.map(|state| caller(id, state)));
    }

    let has_active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM credentials WHERE system_id = $1 AND state = 'active')",
    )
    .bind(system.id)
    .fetch_one(&mut *tx)
    .await
    .context("cannot look up credentials")?;
    let (state, shown) = match has_active {
        true => (State::Pending, "pending"),
        false => (State::Active, "active"),
    };
    let id: Option<CredentialId> = sqlx::query_scalar(
        "INSERT INTO credentials (id, system_id, hash, state) VALUES ($1, $2, $3, $4)
         ON CONFLICT (hash) DO NOTHING RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(system.id)
    .bind(&credential)
    .bind(state)
    .fetch_optional(&mut *tx)
    .await
    .context("cannot save a credential")?;
    let Some(id) = id else {
        // Of this system or another, revoked or not: it must be a new one.
        tracing::warn!(
            "an enrolment token of system {} came with a credential that is already known",
            system.id.0
        );
        return Ok(None);
    };
    sqlx::query("UPDATE enrolments SET credential_id = $2 WHERE token_hash = $1")
        .bind(&token)
        .bind(id)
        .execute(&mut *tx)
        .await
        .context("cannot use an enrolment")?;
    let entry = Entry {
        actor: Actor {
            id: None,
            label: "connector".into(),
            address,
            token_of: None,
        },
        action: "enrol",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "credential": shown }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot enrol a machine")?;
    Ok(Some(caller(id, state)))
}

/// The newest credential of the system that is not revoked, and is not `except`:
/// that of the machine it has already, when another is to take its place.
pub async fn enrolled(
    db: impl PgExecutor<'_>,
    system: SystemId,
    except: Option<CredentialId>,
) -> Result<Option<(CredentialId, State)>> {
    sqlx::query_as(
        "SELECT id, state FROM credentials
         WHERE system_id = $1 AND state <> 'revoked' AND ($2::uuid IS NULL OR id <> $2)
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(system)
    .bind(except)
    .fetch_optional(db)
    .await
    .context("cannot look up credentials")
}

/// Makes a pending credential the system's active one. Every other credential
/// of the system is revoked, pending ones too, and its unused tokens are
/// cancelled: they are left over from other attempts to replace the machine.
/// Says whether the credential is active now. If it was revoked, it stays so,
/// and nothing changes.
pub async fn activate(
    tx: &mut Transaction<'_, Postgres>,
    credential: CredentialId,
) -> Result<bool> {
    let system: Option<SystemId> =
        sqlx::query_scalar("SELECT system_id FROM credentials WHERE id = $1")
            .bind(credential)
            .fetch_optional(&mut **tx)
            .await
            .context("cannot look up a credential")?;
    let Some(system) = system else {
        return Ok(false);
    };
    lock(tx, system).await?;
    let is_revoked: bool =
        sqlx::query_scalar("SELECT state = 'revoked' FROM credentials WHERE id = $1")
            .bind(credential)
            .fetch_one(&mut **tx)
            .await
            .context("cannot look up a credential")?;
    if is_revoked {
        return Ok(false);
    }
    // First this, or there would be two for a moment.
    sqlx::query(
        "UPDATE credentials SET state = 'revoked'
         WHERE system_id = $1 AND state <> 'revoked' AND id <> $2",
    )
    .bind(system)
    .bind(credential)
    .execute(&mut **tx)
    .await
    .context("cannot revoke credentials")?;
    sqlx::query("DELETE FROM enrolments WHERE system_id = $1 AND credential_id IS NULL")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot cancel enrolments")?;
    sqlx::query("UPDATE credentials SET state = 'active' WHERE id = $1")
        .bind(credential)
        .execute(&mut **tx)
        .await
        .context("cannot activate a credential")?;
    Ok(true)
}

/// Revokes the system's pending credentials and cancels its unused tokens, so
/// that whoever enrols from now on is the machine that is made next. Says which
/// were revoked: their connections are to be ended once `tx` is committed.
pub async fn revoke_pending(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<Vec<CredentialId>> {
    lock(tx, system).await?;
    sqlx::query("DELETE FROM enrolments WHERE system_id = $1 AND credential_id IS NULL")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot cancel enrolments")?;
    sqlx::query_scalar(
        "UPDATE credentials SET state = 'revoked' WHERE system_id = $1 AND state = 'pending'
         RETURNING id",
    )
    .bind(system)
    .fetch_all(&mut **tx)
    .await
    .context("cannot revoke credentials")
}

/// Revokes this credential, whatever it is good for. Its connection is to be
/// ended once `tx` is committed.
pub async fn revoke(tx: &mut Transaction<'_, Postgres>, credential: CredentialId) -> Result<()> {
    let system: Option<SystemId> =
        sqlx::query_scalar("SELECT system_id FROM credentials WHERE id = $1")
            .bind(credential)
            .fetch_optional(&mut **tx)
            .await
            .context("cannot look up a credential")?;
    let Some(system) = system else {
        return Ok(());
    };
    lock(tx, system).await?;
    sqlx::query("UPDATE credentials SET state = 'revoked' WHERE id = $1")
        .bind(credential)
        .execute(&mut **tx)
        .await
        .context("cannot revoke a credential")?;
    Ok(())
}

pub async fn is_owner_blocked(db: impl PgExecutor<'_>, system: SystemId) -> Result<bool> {
    let query = "SELECT u.blocked FROM systems s JOIN users u ON u.id = s.owner_id WHERE s.id = $1";
    let is_blocked: Option<bool> = sqlx::query_scalar(query)
        .bind(system)
        .fetch_optional(db)
        .await
        .context("cannot look whether an owner is blocked")?;
    Ok(is_blocked.unwrap_or(false))
}

/// Whether nobody shut the system out since it had `active` as its active
/// credential. If it had none, a token was made for it then, used or not, and
/// only [`revoke_all`] leaves a system without any.
///
/// So **whoever makes a token for a job asks this first, in the same transaction
/// and with the system locked**. A token made later would hide that it was shut
/// out.
pub async fn is_let_in(
    db: impl PgExecutor<'_>,
    system: SystemId,
    active: Option<CredentialId>,
) -> Result<bool> {
    let query = match active {
        Some(_) => {
            "SELECT EXISTS (SELECT 1 FROM credentials
                            WHERE system_id = $1 AND id = $2 AND state = 'active')"
        }
        None => {
            "SELECT EXISTS (SELECT 1 FROM enrolments WHERE system_id = $1 AND $2::uuid IS NULL)"
        }
    };
    sqlx::query_scalar(query)
        .bind(system)
        .bind(active)
        .fetch_one(db)
        .await
        .context("cannot look up credentials")
}

/// Revokes every credential of the system, removes its tokens, and ends the use of its
/// ports and what is being copied into it. Says how many credentials were revoked.
pub async fn revoke_all(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<u64> {
    lock(tx, system).await?;
    sqlx::query("DELETE FROM enrolments WHERE system_id = $1")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot cancel enrolments")?;
    let done = sqlx::query(
        "UPDATE credentials SET state = 'revoked' WHERE system_id = $1 AND state <> 'revoked'",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context("cannot revoke credentials")?;
    ports::end_all(tx, system).await?;
    moves::end_all(tx, system).await?;
    Ok(done.rows_affected())
}

/// Removes the system with its machine, credentials and tokens from the
/// database. **Its VM must be gone**, unless an admin has it forgotten: nothing
/// would say any more whose it is.
pub(crate) async fn delete(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    sqlx::query("DELETE FROM systems WHERE id = $1")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot remove a system")?;
    Ok(())
}

/// Locks the system's row until `tx` ends. Nobody enrols as it meanwhile.
pub async fn lock(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    sqlx::query("SELECT 1 FROM systems WHERE id = $1 FOR UPDATE")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot lock a system")?;
    Ok(())
}
