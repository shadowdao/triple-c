//! Which secrets a new terminal is given, and what becomes of them there.
//!
//! The owner chooses secrets for each system; required ones come by
//! themselves. What was chosen is only a wish: at the start of each terminal
//! the database is asked what the owner may use at that moment.
//!
//! **A value leaves this service in one way: in the environment of the request
//! that starts a terminal**, or of the one that writes git's file. It is never
//! part of a command, which everybody on a system can read.

use std::collections::HashSet;
use std::fmt;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent::AgentError;
use crate::error::ApiError;
use crate::git_access::{self, GitLogin};
use crate::memory::{NoPlace, Taken};
use crate::secrets::{self, variable_rule, Scope, SecretStore, SecretValue, SecretView};
use crate::secrets::{VariableRule, MAX_CHOSEN};
use crate::systems::SystemId;
use crate::AppState;

/// The most that all values of a terminal can be together, as JSON writes them:
/// that is how they are sent.
pub const MOST: usize = 256 * 1024;
/// More than this takes one of the few places in [`crate::memory::Large`].
const SMALL: usize = 16 * 1024;

/// What a terminal is given.
#[derive(Default)]
pub struct Injected {
    /// `NAME=value`.
    pub env: Vec<Zeroizing<String>>,
    pub git: Vec<GitLogin>,
    pub withheld: Vec<Withheld>,
    /// Until this is dropped.
    _room: Option<Taken>,
}

impl fmt::Debug for Injected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Injected")
            .field("env", &self.env.len())
            .field("git", &self.git.len())
            .field("withheld", &self.withheld)
            .finish()
    }
}

/// A secret that was chosen or is required, and is not given all the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Withheld {
    pub secret: Uuid,
    pub reason: &'static str,
}

/// A secret that was chosen for a system or is required.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: Uuid,
    /// `None` if the owner may not use it now: then it is not for them to see
    /// what it is.
    pub secret: Option<SecretView>,
    pub chosen: bool,
    /// Why no terminal gets it, if none does.
    pub withheld: Option<&'static str>,
}

const NOT_USABLE: &str = "you cannot use it at the moment";
const SHARED_BEDROCK: &str = "a shared AWS credential for Bedrock is not given to systems";
const RESERVED: &str = "nobody may set its variable";
const NEEDS_ADMIN: &str = "its variable must be set by an admin, and its value was not";
const SAME_VARIABLE: &str = "another secret sets the same variable";
const SAME_ACCOUNT: &str = "another secret signs Claude in";

/// The variables that a secret of this kind and with this metadata sets.
pub fn variables<'a>(kind: &str, meta: &'a Value) -> Vec<&'a str> {
    match kind {
        "anthropic_api_key" => vec!["ANTHROPIC_API_KEY"],
        "bedrock" => vec![
            "CLAUDE_CODE_USE_BEDROCK",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_REGION",
        ],
        "env" => meta["variable"].as_str().into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Whether it is what Claude signs in with.
fn signs_in(secret: &SecretView) -> bool {
    matches!(&*secret.kind, "anthropic_api_key" | "bedrock")
}

/// Why no system may have this secret, whatever else there is.
fn never(secret: &SecretView) -> Option<&'static str> {
    if secret.kind == "bedrock" && !matches!(secret.scope, Scope::User(_)) {
        return Some(SHARED_BEDROCK);
    }
    // Those of an API key or a Bedrock credential follow from its kind.
    let variable = (secret.kind == "env").then(|| secret.meta["variable"].as_str())?;
    let Some(variable) = variable else {
        return Some(RESERVED);
    };
    match variable_rule(variable) {
        VariableRule::Nobody => Some(RESERVED),
        VariableRule::AdminIfShared
            if matches!(secret.scope, Scope::Team(_)) && !secret.set_by_admin =>
        {
            Some(NEEDS_ADMIN)
        }
        _ => None,
    }
}

/// Says of each secret that was chosen or is required whether a terminal gets
/// it. Where two are in each other's way the owner's own comes first, then a
/// global one, then a team's, and among equals the first by name.
fn decide(usable: Vec<SecretView>, chosen: &[Uuid]) -> Vec<Listed> {
    let mut wanted: Vec<SecretView> = usable
        .into_iter()
        .filter(|secret| secret.required || chosen.contains(&secret.id))
        .collect();
    let rank = |scope| match scope {
        Scope::User(_) => 0,
        Scope::Global => 1,
        Scope::Team(_) => 2,
    };
    wanted.sort_by(|a, b| (rank(a.scope), &a.name, a.id).cmp(&(rank(b.scope), &b.name, b.id)));
    let mut taken = HashSet::new();
    let mut is_signed_in = false;
    let mut listed = Vec::new();
    for secret in wanted {
        let names = variables(&secret.kind, &secret.meta);
        let names: Vec<String> = names.iter().map(|n| n.to_ascii_uppercase()).collect();
        let withheld = never(&secret)
            .or_else(|| (signs_in(&secret) && is_signed_in).then_some(SAME_ACCOUNT))
            .or_else(|| {
                let is_taken = names.iter().any(|name| taken.contains(name));
                is_taken.then_some(SAME_VARIABLE)
            });
        if withheld.is_none() {
            is_signed_in |= signs_in(&secret);
            taken.extend(names);
        }
        listed.push(Listed {
            id: secret.id,
            chosen: chosen.contains(&secret.id),
            secret: Some(secret),
            withheld,
        });
    }
    for id in chosen {
        if listed.iter().all(|secret| secret.id != *id) {
            listed.push(Listed {
                id: *id,
                secret: None,
                chosen: true,
                withheld: Some(NOT_USABLE),
            });
        }
    }
    listed
}

/// The secrets that were chosen for a system of `owner`, and the required ones,
/// with what would become of each in a terminal that starts at `now`.
pub async fn listed(
    pool: &PgPool,
    owner: Uuid,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    let chosen: Vec<Uuid> = sqlx::query_scalar(
        "SELECT secret_id FROM system_secrets WHERE system_id = $1 ORDER BY secret_id",
    )
    .bind(system)
    .fetch_all(pool)
    .await
    .context("cannot look up the secrets of a system")?;
    let usable = secrets::usable_by(pool, owner, now).await?;
    Ok(decide(usable, &chosen))
}

/// What a terminal on this system is given that starts at `now`. Ask right
/// before it starts, and once for each. Not found if the system is not
/// `owner`'s, and forbidden while they are blocked.
pub async fn for_terminal(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<Injected, ApiError> {
    let is_blocked: Option<bool> = sqlx::query_scalar(
        "SELECT u.blocked FROM systems s JOIN users u ON u.id = s.owner_id
         WHERE s.id = $1 AND s.owner_id = $2",
    )
    .bind(system)
    .bind(owner)
    .fetch_optional(&state.pool)
    .await
    .context("cannot look up a system's owner")?;
    if is_blocked.ok_or(ApiError::NotFound)? {
        return Err(ApiError::Forbidden);
    }
    let mut injected = Injected::default();
    let mut size = 0;
    for Listed {
        id,
        secret,
        withheld,
        ..
    } in listed(&state.pool, owner, system, now).await?
    {
        let secret = match (withheld, secret) {
            (None, Some(secret)) => secret,
            (reason, _) => {
                let reason = reason.unwrap_or(NOT_USABLE);
                injected.withheld.push(Withheld { secret: id, reason });
                continue;
            }
        };
        let value = state.secrets.get(id).await?;
        if value.meta() != secret.meta {
            // What was decided was about another value.
            let reason = "a secret of this system was changed just now; try again";
            return Err(ApiError::Conflict(reason.into()));
        }
        size += injected.add(value);
        if size > MOST {
            return Err(ApiError::Conflict(format!(
                "the secrets of this system are more than {} KiB together; choose fewer",
                MOST / 1024
            )));
        }
        if size > SMALL && injected._room.is_none() {
            injected._room = Some(room(state, owner)?);
        }
    }
    if git_access::text(&injected.git).len() > git_access::MOST {
        let reason = "the git tokens of this system are too long together; choose fewer";
        return Err(ApiError::Conflict(reason.into()));
    }
    Ok(injected)
}

fn room(state: &AppState, owner: Uuid) -> Result<Taken, ApiError> {
    state.large.take(owner).map_err(|why| match why {
        NoPlace::OfUser => AgentError::Busy.into(),
        NoPlace::AtAll => {
            state.hub.full().note("terminals with many secrets");
            ApiError::Full
        }
    })
}

impl Injected {
    /// Adds what the value is for a terminal, and says how much that is.
    fn add(&mut self, value: SecretValue) -> usize {
        let before = self.env.len();
        match value {
            SecretValue::AnthropicApiKey { key } => {
                self.env.push(pair("ANTHROPIC_API_KEY", &key));
            }
            SecretValue::Bedrock {
                access_key_id,
                secret_access_key,
                region,
            } => self.env.extend([
                pair("CLAUDE_CODE_USE_BEDROCK", "1"),
                pair("AWS_ACCESS_KEY_ID", &access_key_id),
                pair("AWS_SECRET_ACCESS_KEY", &secret_access_key),
                pair("AWS_REGION", &region),
            ]),
            SecretValue::Env { variable, value } => self.env.push(pair(&variable, &value)),
            SecretValue::Git {
                host,
                username,
                token,
            } => {
                let size = json_size(&token);
                self.git.push(GitLogin {
                    host,
                    username,
                    token,
                });
                return size;
            }
        }
        self.env[before..].iter().map(|pair| json_size(pair)).sum()
    }
}

/// `name=value`, without a copy left behind by a text that grew.
fn pair(name: &str, value: &str) -> Zeroizing<String> {
    let mut pair = Zeroizing::new(String::with_capacity(name.len() + 1 + value.len()));
    pair.push_str(name);
    pair.push('=');
    pair.push_str(value);
    pair
}

/// How many bytes JSON makes of a text.
fn json_size(text: &str) -> usize {
    let each = text.bytes().map(|byte| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
        0..=31 => 6,
        _ => 1,
    });
    each.sum()
}

/// The secrets with these IDs, if `owner` may choose them together for a system
/// at `now`: not found if they cannot use one, and a conflict if two are in
/// each other's way or none of their systems could have one.
///
/// Pass the transaction of the change, after
/// [`crate::auth::authorize_change`] and before anything of the system is
/// locked. Until it ends none of them can be deleted.
pub async fn choose(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<SecretView>, ApiError> {
    if ids.len() > MAX_CHOSEN {
        let reason = format!("a system can have at most {MAX_CHOSEN} secrets");
        return Err(ApiError::Invalid(reason));
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query("SELECT 1 FROM secrets WHERE id = ANY($1) ORDER BY id FOR KEY SHARE")
        .bind(ids)
        .execute(&mut **tx)
        .await
        .context("cannot lock secrets")?;
    let mut chosen = secrets::usable_by(&mut **tx, owner, now).await?;
    chosen.retain(|secret| ids.contains(&secret.id));
    let is_missing = |id: &Uuid| chosen.iter().all(|secret| secret.id != *id);
    if ids.iter().any(is_missing) {
        return Err(ApiError::NotFound);
    }
    let shared = |secret: &&SecretView| never(secret) == Some(SHARED_BEDROCK);
    if let Some(secret) = chosen.iter().find(shared) {
        return Err(ApiError::Conflict(format!(
            "\"{}\" cannot be chosen: {SHARED_BEDROCK}",
            secret.name
        )));
    }
    for (index, one) in chosen.iter().enumerate() {
        for other in &chosen[index + 1..] {
            if let Some(why) = clash(one, other) {
                let (one, other) = (&one.name, &other.name);
                return Err(ApiError::Conflict(format!(
                    "\"{one}\" and \"{other}\" {why}; choose one of them"
                )));
            }
        }
    }
    Ok(chosen)
}

/// What two secrets are in each other's way about.
fn clash(one: &SecretView, other: &SecretView) -> Option<String> {
    if signs_in(one) && signs_in(other) {
        return Some("both sign Claude in".into());
    }
    let others = variables(&other.kind, &other.meta);
    let same = variables(&one.kind, &one.meta)
        .into_iter()
        .find(|name| others.iter().any(|other| name.eq_ignore_ascii_case(other)))?;
    Some(format!("both set the variable {same}"))
}

/// Makes `chosen` the secrets of the system, whose row must be locked or new.
pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    chosen: &[SecretView],
) -> Result<()> {
    let ids: Vec<Uuid> = chosen.iter().map(|secret| secret.id).collect();
    sqlx::query("DELETE FROM system_secrets WHERE system_id = $1 AND secret_id <> ALL($2)")
        .bind(system)
        .bind(&ids)
        .execute(&mut **tx)
        .await
        .context("cannot change the secrets of a system")?;
    sqlx::query(
        "INSERT INTO system_secrets (system_id, secret_id) SELECT $1, unnest($2::uuid[])
         ON CONFLICT DO NOTHING",
    )
    .bind(system)
    .bind(&ids)
    .execute(&mut **tx)
    .await
    .map_err(|error| anyhow!(error).context("cannot save the secrets of a system"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_is_what_json_writes() {
        let text: String = (0..=0x7f)
            .map(char::from)
            .chain("é\u{2028}😀".chars())
            .collect();
        let json = serde_json::to_string(&text).unwrap();
        assert_eq!(json_size(&text), json.len() - 2);
    }

    #[test]
    fn values_are_in_no_debug_text() {
        let secret = || Zeroizing::new("marker".to_owned());
        let mut injected = Injected::default();
        injected.add(SecretValue::AnthropicApiKey { key: secret() });
        injected.add(SecretValue::Git {
            host: "git.example.com".into(),
            username: "bot".into(),
            token: secret(),
        });
        let debug = format!("{injected:?} {injected:#?} {:?}", injected.git);
        assert!(debug.contains("git.example.com"), "{debug}");
        assert!(!debug.contains("marker"), "{debug}");
    }
}
