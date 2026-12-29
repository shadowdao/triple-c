//! Addresses for what listens on ports of systems: each a name of its own below
//! `TCW_PORTS_DOMAIN`, which only the owner of the system can open.
//!
//! **What listens there is hostile**: Claude wrote it, or it came with a package. The
//! session's cookie never goes there. A browser gets a code from the service's page, once
//! and for a minute, and for that a cookie of the port's address:
//!
//! 1. [`ask`]: the port's address gives the browser a cookie, and sends it to the service
//!    with the hash of that.
//! 2. [`hand_out`]: the service makes a code for its owner, for that hash.
//! 3. [`redeem`]: the port's address takes the code from the browser that has the cookie of
//!    the first step, and from no other. Otherwise somebody could send a link that lets
//!    another's browser in at *their* program, which would then see cookies of that browser.
//!
//! None of them says who may see something: [`Admissions::admit`] alone does, at each
//! request.
//!
//! **No code, cookie, hash, path or name of a port is ever logged**, so the types here
//! that have one do not show it.

use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::http::{HeaderMap, HeaderValue};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use crate::agent::AGENT_PORT;
use crate::auth::session::{self, hash, is_token, random_token};
use crate::auth::CurrentUser;
use crate::editor::{self, EDITOR_PORT};
use crate::error::ApiError;
use crate::hosts::PortName;
use crate::jobs::{self, JobKind};
use crate::settings::{self, Applied, Source, WebPorts};
use crate::systems::{self, System, SystemId};

mod admissions;
pub mod pass;
pub mod programs;
pub mod rules;
pub mod used;
mod worker;

pub use admissions::{Admissions, Admitted, NotAdmitted};

/// How many ports of a system can have an address.
pub const MOST_PER_SYSTEM: i64 = 20;
/// How long a code is good.
const CODE_LASTS: TimeDelta = TimeDelta::seconds(60);
/// How long the way in may take, with a sign-in on it.
const ASK_LASTS: TimeDelta = TimeDelta::minutes(10);
/// How many browsers, or tabs that began at once, one session keeps for a port.
const MOST_PER_SESSION: i64 = 20;
/// The cookie of a browser that was let in.
const COOKIE: &str = "tcw-port";
/// What the name of the cookie of one that asks begins with. Each has 8 random characters
/// after it, so that tabs do not take each other's.
const ASK_COOKIE: &str = "tcw-ask-";
const ASK_NAME: usize = 8;
/// How many names of cookies are held back, and how long each can be.
const MOST_HELD_BACK: usize = 64;
const LONGEST_HELD_BACK: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct PortId(pub Uuid);

/// What an address is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Kind {
    /// What a person has running there, at the port that they named.
    Program,
    /// The [`crate::editor`], at a port that nobody can name.
    Editor,
}

/// A port that has an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub port: u16,
    pub name: PortName,
    pub since: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct Row {
    port: i32,
    name: String,
    created_at: DateTime<Utc>,
}

impl Row {
    fn open(self) -> Result<Open> {
        Ok(Open {
            port: u16::try_from(self.port).context("a port has a number that is none")?,
            name: PortName::parse(&self.name).context("a port has a name that is none")?,
            since: self.created_at,
        })
    }
}

/// The ports of a system of `user` that have an address, without that of the editor.
pub async fn list(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    system: SystemId,
) -> Result<Vec<Open>, ApiError> {
    of_kind(db, user, system, Kind::Program).await
}

/// The address of the editor of a system of `user`, if it has one.
pub async fn of_editor(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    system: SystemId,
) -> Result<Option<Open>, ApiError> {
    Ok(of_kind(db, user, system, Kind::Editor).await?.pop())
}

async fn of_kind(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    system: SystemId,
    kind: Kind,
) -> Result<Vec<Open>, ApiError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.port, p.name, p.created_at
         FROM ports p JOIN systems s ON s.id = p.system_id AND s.owner_id = p.owner_id
         WHERE p.system_id = $1 AND p.owner_id = $2 AND p.kind = $3
         ORDER BY p.port",
    )
    .bind(system)
    .bind(user.id)
    .bind(kind)
    .fetch_all(db)
    .await
    .context("cannot list the ports of a system")?;
    let ports = rows.into_iter().map(Row::open);
    Ok(ports.collect::<Result<_>>()?)
}

/// Gives a port of a system of `user` an address, or finds the one it has. Says whether
/// it is new.
pub async fn open(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: SystemId,
    port: u16,
) -> Result<(Open, bool), ApiError> {
    if port == 0 || port == AGENT_PORT {
        return Err(ApiError::Invalid(
            "port must be 1 to 65535, and not that of the system itself".into(),
        ));
    }
    if port == EDITOR_PORT {
        return Err(ApiError::Invalid(format!(
            "port {EDITOR_PORT} is for the editor: use another one"
        )));
    }
    open_as(tx, user, system, port, Kind::Program).await
}

/// Gives the editor of a system of `user` an address, or finds the one it has. Says whether
/// it is new.
pub async fn open_editor(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: SystemId,
) -> Result<(Open, bool), ApiError> {
    open_as(tx, user, system, EDITOR_PORT, Kind::Editor).await
}

async fn open_as(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: SystemId,
    port: u16,
    kind: Kind,
) -> Result<(Open, bool), ApiError> {
    systems::find(&mut **tx, user, system).await?;
    systems::lock(tx, system).await?;
    // Again: it may have changed hands before it was locked.
    systems::find(&mut **tx, user, system).await?;
    if is_being_deleted(tx, system).await? {
        return Err(ApiError::Conflict("the system is being deleted".into()));
    }
    check_allowed(tx, user.id, system, kind).await?;
    // Those of an owner before count for nothing, and their names are never used again.
    sqlx::query("DELETE FROM ports WHERE system_id = $1 AND owner_id <> $2")
        .bind(system)
        .bind(user.id)
        .execute(&mut **tx)
        .await
        .context("cannot close the ports of another owner")?;
    let there = of_kind(&mut **tx, user, system, kind).await?;
    if let Some(open) = there.iter().find(|open| open.port == port) {
        return Ok((open.clone(), false));
    }
    if kind == Kind::Editor {
        // What an older instance of this service gave there while both ran, or an editor at
        // another number.
        let others = "DELETE FROM ports WHERE system_id = $1 AND (port = $2 OR kind = 'editor')";
        sqlx::query(others)
            .bind(system)
            .bind(i32::from(port))
            .execute(&mut **tx)
            .await
            .context("cannot make room for the address of an editor")?;
    }
    if there.len() as i64 >= MOST_PER_SYSTEM {
        return Err(ApiError::Conflict(format!(
            "{MOST_PER_SYSTEM} ports of this system have an address already; remove one of them first"
        )));
    }
    let row: Row = sqlx::query_as(
        "INSERT INTO ports (id, name, system_id, owner_id, port, kind)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING port, name, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(PortName::random()?.as_str())
    .bind(system)
    .bind(user.id)
    .bind(i32::from(port))
    .bind(kind)
    .fetch_one(&mut **tx)
    .await
    .context("cannot give a port an address")?;
    Ok((row.open()?, true))
}

/// Takes the address of a program's port away, with all cookies and codes for it. Tell
/// [`Admissions::forget`] once that is committed.
pub async fn close(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: SystemId,
    port: u16,
) -> Result<PortId, ApiError> {
    systems::find(&mut **tx, user, system).await?;
    systems::lock(tx, system).await?;
    let closed: Option<PortId> = sqlx::query_scalar(
        "DELETE FROM ports WHERE system_id = $1 AND port = $2 AND owner_id = $3 AND kind = $4
         RETURNING id",
    )
    .bind(system)
    .bind(i32::from(port))
    .bind(user.id)
    .bind(Kind::Program)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot close a port")?;
    closed.ok_or(ApiError::NotFound)
}

/// Ends the cookies and codes for all ports of a system that was turned off or shut out.
/// The ports keep their addresses.
pub async fn end_all(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    // In this order: whoever is redeeming a code holds it, so its cookie is there to be
    // seen by the second statement.
    for query in [
        "DELETE FROM port_codes c USING ports p WHERE p.id = c.port_id AND p.system_id = $1",
        "DELETE FROM port_sessions c USING ports p WHERE p.id = c.port_id AND p.system_id = $1",
    ] {
        sqlx::query(query)
            .bind(system)
            .execute(&mut **tx)
            .await
            .context("cannot end the use of a system's ports")?;
    }
    Ok(())
}

pub(crate) async fn is_being_deleted(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<bool, ApiError> {
    let job = jobs::unfinished(&mut **tx, system).await?;
    Ok(job.is_some_and(|job| job.kind == JobKind::Delete))
}

/// Refuses if the settings of `owner` and `system` say that no port can be opened, or the
/// rules that they may not use the editor.
async fn check_allowed(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    system: SystemId,
    kind: Kind,
) -> Result<(), ApiError> {
    let levels = settings::find(&mut **tx, Some(owner), Some(system)).await?;
    if let Some(why) = why_off(&levels.effective().web_ports) {
        return Err(ApiError::Refused(why.into()));
    }
    match may_use(tx, owner, kind).await? {
        true => Ok(()),
        false => Err(ApiError::Refused(editor::FORBIDDEN.into())),
    }
}

/// Whether the rules let `owner` have an address of this kind, if they may have any.
async fn may_use(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    kind: Kind,
) -> Result<bool, ApiError> {
    match kind {
        Kind::Program => Ok(true),
        Kind::Editor => Ok(editor::is_allowed(&mut **tx, owner).await?),
    }
}

/// Why no port can be opened, if the settings say so.
pub(crate) fn why_off(applied: &Applied<Option<WebPorts>>) -> Option<&'static str> {
    if applied.value.unwrap_or_default() == WebPorts::Allowed {
        return None;
    }
    Some(match applied.source {
        Source::System => "web ports are turned off in the settings of this system",
        Source::User => "web ports are turned off in the settings of your account",
        _ => "web ports are turned off by an admin",
    })
}

macro_rules! hidden {
    ($($name:ident),*) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(<redacted>)"))
            }
        }
    )*};
}

hidden!(AskedHash, Code, PortToken, HeldBack, Asked);

/// The hash of an ask cookie. It is a secret too: whoever knows it can have a code made
/// that fits that browser.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AskedHash([u8; 32]);

impl AskedHash {
    fn of(cookie: &str) -> AskedHash {
        let hash = hash(cookie).try_into();
        AskedHash(hash.expect("SHA-256 has 32 bytes"))
    }

    /// Reads what [`AskedHash::in_fragment`] gives.
    pub fn parse(given: &str) -> Option<AskedHash> {
        if !is_token(given) {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(given).ok()?;
        bytes.try_into().ok().map(AskedHash)
    }

    /// For the fragment of an address, and for nothing else.
    pub fn in_fragment(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }
}

/// What a browser that asks to be let in gets, and takes along.
pub struct Asked {
    pub cookie: HeaderValue,
    pub hash: AskedHash,
}

/// The browser's own ask cookie if it brings one, whose time begins anew, or else a new
/// one. So a browser has only as many as tabs that began at once. Asks nobody.
pub fn ask(headers: &HeaderMap, public_url: &Url) -> Result<Asked> {
    let own = ask_cookies(headers, public_url).next();
    let (name, value) = match own {
        Some((name, value)) => (name.to_owned(), value.to_owned()),
        None => {
            // As many random characters of the same sort.
            let random = PortName::random()?;
            (random.as_str()[..ASK_NAME].to_owned(), random_token()?)
        }
    };
    Ok(Asked {
        hash: AskedHash::of(&value),
        cookie: session::cookie(
            &format!("{ASK_COOKIE}{name}"),
            &value,
            ASK_LASTS,
            public_url,
        ),
    })
}

/// What tells them apart, and the value, of all ask cookies that have exactly the form of
/// those that [`ask`] makes.
fn ask_cookies<'a>(
    headers: &'a HeaderMap,
    public_url: &Url,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let prefix = session::cookie_name(ASK_COOKIE, public_url);
    session::all_cookies(headers).filter_map(move |(name, value)| {
        let name = std::str::from_utf8(name).ok()?.strip_prefix(&*prefix)?;
        let value = std::str::from_utf8(value).ok()?;
        let is_ours = name.len() == ASK_NAME
            && name
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7'));
        (is_ours && is_token(value)).then_some((name, value))
    })
}

/// The names of cookies that a program must not see: they were set for a domain above, by
/// others.
#[derive(Clone, PartialEq, Eq)]
pub struct HeldBack(Vec<String>);

impl HeldBack {
    /// Those that a browser sends to the service and that are not the service's: what a
    /// port's address gets of them was not set there either.
    pub fn of(headers: &HeaderMap, public_url: &Url) -> Result<HeldBack, ApiError> {
        let cannot = || {
            ApiError::Invalid(format!(
                "this browser sends more than {MOST_HELD_BACK} cookies of other services here, \
                 or one with an odd name, and they could not all be kept from the program: \
                 delete the cookies of this domain and those above it, and try again"
            ))
        };
        let (own, more) = (
            session::cookie_name("tcw", public_url),
            session::cookie_name("tcw-", public_url),
        );
        let mut names: Vec<String> = Vec::new();
        for (name, _) in session::all_cookies(headers) {
            let name = name.trim_ascii();
            // One without a name cannot be recognised later. No program gets any.
            if name.is_empty() || name == own.as_bytes() || name.starts_with(more.as_bytes()) {
                continue;
            }
            let name = std::str::from_utf8(name).map_err(|_| cannot())?;
            if names.iter().any(|known| known == name) {
                continue;
            }
            if names.len() >= MOST_HELD_BACK || name.len() > LONGEST_HELD_BACK {
                return Err(cannot());
            }
            names.push(name.into());
        }
        Ok(HeldBack(names))
    }

    pub fn names(&self) -> &[String] {
        &self.0
    }
}

/// Lets one browser in at one port, once.
pub struct Code(String);

impl Code {
    /// `None` if it cannot be one.
    pub fn parse(given: &str) -> Option<Code> {
        is_token(given).then(|| Code(given.into()))
    }

    /// For the fragment of the port's address, and for nothing else.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// The secret of a browser that was let in at a port.
pub struct PortToken(String);

impl PortToken {
    /// The cookie's value.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The `Set-Cookie` value. It is worth nothing any more once the session is over, which
    /// lasts `max_age` at most.
    pub fn cookie(&self, max_age: TimeDelta, public_url: &Url) -> HeaderValue {
        session::cookie(COOKIE, &self.0, max_age, public_url)
    }
}

/// What [`hand_out`] made, and what for.
pub struct HandedOut {
    pub code: Code,
    pub port: PortId,
    pub number: u16,
    pub system: System,
}

/// Makes a code for a port of `user`, who was authorized in `tx`. An unknown name, a port
/// that was closed, and one of somebody else are all not found.
pub async fn hand_out(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    name: &PortName,
    asked: AskedHash,
    held_back: HeldBack,
    now: DateTime<Utc>,
) -> Result<HandedOut, ApiError> {
    #[derive(sqlx::FromRow)]
    struct Found {
        port_id: PortId,
        port: i32,
        kind: Kind,
        #[sqlx(flatten)]
        system: System,
    }
    // Until the end nobody closes the port, or shuts the system out: whoever does so
    // afterwards sees the code.
    let found: Option<Found> = sqlx::query_as(
        "SELECT p.id AS port_id, p.port, p.kind, s.id, s.owner_id, s.name
         FROM ports p JOIN systems s ON s.id = p.system_id AND s.owner_id = p.owner_id
         WHERE p.name = $1 AND p.owner_id = $2
         FOR SHARE OF s, p",
    )
    .bind(name.as_str())
    .bind(user.id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a port")?;
    let found = found.ok_or(ApiError::NotFound)?;
    if is_being_deleted(tx, found.system.id).await? {
        return Err(ApiError::NotFound);
    }
    check_allowed(tx, user.id, found.system.id, found.kind).await?;
    remove_old_codes(&mut **tx, now).await?;
    let code = Code(random_token()?);
    sqlx::query(
        "INSERT INTO port_codes (code_hash, port_id, session_hash, asked_hash, held_back, created_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(hash(&code.0))
    .bind(found.port_id)
    .bind(user.session.known_by())
    .bind(&asked.0[..])
    .bind(held_back.0)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot save a code for a port")?;
    Ok(HandedOut {
        code,
        port: found.port_id,
        number: u16::try_from(found.port).context("a port has a number that is none")?,
        system: found.system,
    })
}

/// Takes a code at the address `name`, and makes the cookie of the browser that brings it.
/// **The code is used up in any case.** `None` if it is not good: also if it was made for
/// another address, or if the browser has no ask cookie that fits.
///
/// That alone lets nobody in: see [`Admissions::admit`].
pub async fn redeem(
    tx: &mut Transaction<'_, Postgres>,
    name: &PortName,
    code: &Code,
    headers: &HeaderMap,
    public_url: &Url,
    now: DateTime<Utc>,
) -> Result<Option<PortToken>> {
    #[derive(sqlx::FromRow)]
    struct Found {
        port_id: PortId,
        session_hash: Vec<u8>,
        asked_hash: Vec<u8>,
        held_back: Vec<String>,
        created_at: DateTime<Utc>,
    }
    // First what the code belongs to, as whoever ends that does: else the two could wait for
    // each other.
    let name_there: Option<String> = sqlx::query_scalar(
        "SELECT p.name
         FROM port_codes c
             JOIN sessions s ON s.token_hash = c.session_hash
             JOIN ports p ON p.id = c.port_id
         WHERE c.code_hash = $1
         FOR KEY SHARE OF s, p",
    )
    .bind(hash(&code.0))
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a code for a port")?;
    // Of two at once, one gets it.
    let found: Option<Found> = sqlx::query_as(
        "DELETE FROM port_codes WHERE code_hash = $1
         RETURNING port_id, session_hash, asked_hash, held_back, created_at",
    )
    .bind(hash(&code.0))
    .fetch_optional(&mut **tx)
    .await
    .context("cannot use a code for a port")?;
    let Some(found) = found else {
        return Ok(None);
    };
    let is_here = name_there.as_deref() == Some(name.as_str());
    let is_of_this_browser = ask_cookies(headers, public_url)
        .any(|(_, value)| AskedHash::of(value).0[..] == found.asked_hash[..]);
    if !is_here || !is_of_this_browser || found.created_at <= now - CODE_LASTS {
        return Ok(None);
    }
    let token = PortToken(random_token()?);
    sqlx::query(
        "INSERT INTO port_sessions (token_hash, port_id, session_hash, held_back, created_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(hash(&token.0))
    .bind(found.port_id)
    .bind(&found.session_hash)
    .bind(found.held_back)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot let a browser in at a port")?;
    sqlx::query(
        "DELETE FROM port_sessions
         WHERE port_id = $1 AND session_hash = $2 AND token_hash <> $3 AND token_hash NOT IN (
             SELECT token_hash FROM port_sessions
             WHERE port_id = $1 AND session_hash = $2 AND token_hash <> $3
             ORDER BY created_at DESC LIMIT $4)",
    )
    .bind(found.port_id)
    .bind(&found.session_hash)
    .bind(hash(&token.0))
    .bind(MOST_PER_SESSION - 1)
    .execute(&mut **tx)
    .await
    .context("cannot remove old cookies of a port")?;
    Ok(Some(token))
}

/// Removes codes that nobody used in time, and says how many there were. What was let in
/// goes with its session.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<u64> {
    remove_old_codes(pool, now).await
}

async fn remove_old_codes(db: impl PgExecutor<'_>, now: DateTime<Utc>) -> Result<u64> {
    // Past those that somebody is just using or ending, for whom this must not wait.
    let done = sqlx::query(
        "DELETE FROM port_codes WHERE code_hash IN (
             SELECT code_hash FROM port_codes WHERE created_at <= $1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now - CODE_LASTS)
    .execute(db)
    .await
    .context("cannot remove old codes for ports")?;
    Ok(done.rows_affected())
}

/// The names as the database has them, for whoever uses them at each request.
fn held_back(names: Vec<String>) -> Arc<HeldBack> {
    Arc::new(HeldBack(names))
}
