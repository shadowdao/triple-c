//! Which secrets a new terminal is given, and what becomes of them there.
//!
//! The owner chooses secrets for each system; required ones, and those of their own
//! that they want on all of their systems, come by themselves. What was chosen is only a wish: at the start of each terminal
//! the database is asked what the owner may use at that moment. The same holds
//! for the backend, which decides whether what signs Claude in is given at all.
//!
//! **A value leaves this service in one way: in the environment of the request
//! that starts a terminal**, or of those that write git's file and the SSH keys. It
//! is never part of a command, which everybody on a system can read.

use std::collections::{HashMap, HashSet};
use std::fmt;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent::AgentError;
use crate::backends::{self, rules};
use crate::bedrock;
use crate::error::ApiError;
use crate::git_access::{self, GitLogin};
use crate::memory::{NoPlace, Taken};
use crate::secrets::{self, variable_rule, Scope, SecretStore, SecretValue, SecretView};
use crate::secrets::{VariableRule, MAX_CHOSEN};
use crate::settings::{self, Effective, Mode, Prepared};
use crate::ssh_keys::on_system::{self, KeyFile};
use crate::ssh_keys::{self, MOST_ON_A_SYSTEM};
use crate::systems::SystemId;
use crate::terminals::Kind;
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
    pub ssh_keys: Vec<KeyFile>,
    pub withheld: Vec<Withheld>,
    /// What the backend is called. `None` for Claude.
    pub backend: Option<String>,
    /// Why the one that was chosen is not given.
    pub backend_problem: Option<&'static str>,
    /// The backend, if it is on Amazon Bedrock. Nothing of it is in `env` yet: see
    /// [`crate::bedrock::give`].
    pub bedrock: Option<Uuid>,
    /// How Claude Code is to work, but for what is in `env` already.
    pub settings: Prepared,
    /// Until this is dropped.
    _room: Option<Taken>,
}

impl fmt::Debug for Injected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Injected")
            .field("env", &self.env.len())
            .field("git", &self.git.len())
            .field("ssh_keys", &self.ssh_keys.len())
            .field("withheld", &self.withheld)
            .field("backend_problem", &self.backend_problem)
            .finish_non_exhaustive()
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
    /// What else there is to know about it.
    pub remark: Option<&'static str>,
    /// If it is withheld because it is for other servers now, which it was chosen for, as
    /// [`ssh_keys::servers`] has them.
    pub chosen_for: Option<Value>,
}

/// Which backend a new terminal is to have.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    OfSystem,
    Claude,
    Is(Uuid),
}

impl Choice {
    fn or(self, of_system: Option<Uuid>) -> Option<Uuid> {
        match self {
            Choice::OfSystem => of_system,
            Choice::Claude => None,
            Choice::Is(id) => Some(id),
        }
    }
}

/// The backend that a terminal on this system would have with this choice, whether it can be
/// used or not. `None` for Claude. Not found if the system is not `owner`'s.
pub async fn chosen_backend(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    choice: Choice,
) -> Result<Option<Uuid>, ApiError> {
    let (_, of_system) = owned(state, owner, system).await?;
    Ok(choice.or(of_system))
}

/// `"claude"`, or an ID. No `null`, which elsewhere is Claude: here it could be
/// meant for the system's.
impl<'de> Deserialize<'de> for Choice {
    fn deserialize<D: Deserializer<'de>>(text: D) -> Result<Choice, D::Error> {
        match &*String::deserialize(text)? {
            "claude" => Ok(Choice::Claude),
            id => Uuid::parse_str(id)
                .map(Choice::Is)
                .map_err(serde::de::Error::custom),
        }
    }
}

/// The backend that was chosen, as it is now.
enum Backend {
    Claude,
    Other {
        name: String,
        variables: Vec<(&'static str, Zeroizing<String>)>,
    },
    /// One on Amazon Bedrock, and how much room its variables take.
    OnAws {
        id: Uuid,
        size: usize,
    },
    /// It cannot be used, for this reason. Nothing takes its place.
    Gone(&'static str),
}

/// What no secret may set in a terminal with another backend than Claude: all
/// that a backend sets, and what would sign in somewhere else, or send the
/// backend's key or the user's code there. In capitals; the case does not count.
pub const RESERVED_BY_BACKEND: [&str; 20] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_CUSTOM_HEADERS",
    "ANTHROPIC_UNIX_SOCKET",
    "CLAUDE_CODE_API_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_GATEWAY",
    "CLAUDE_CODE_USE_GATEWAY_AUTH",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_VERTEX",
];

/// And what none may set beside a backend on Amazon Bedrock, for the same reasons. What signs
/// in to AWS for other work is not among them: Claude Code does not use it in its terminal.
pub const RESERVED_BY_BEDROCK: [&str; 12] = [
    "AWS_REGION",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "ANTHROPIC_BEDROCK_MANTLE_BASE_URL",
    "ANTHROPIC_BEDROCK_REGION_PREFIX",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION",
    "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
];

/// The same whether there never was one, it was removed, or it is not for this
/// user: that is not for them to know. Only who would have it after signing in
/// again is told that.
const NO_BACKEND: &str = "the backend that was chosen was removed, or you cannot use it at the \
                          moment; choose another";
const LATE_FOR_BACKEND: &str = "you signed in too long ago to use the backend that was chosen: \
                                sign in again, or choose another";
const NOT_ALLOWED: &str = "an admin does not allow you the backend that was chosen: choose another";
const NO_LOGIN: &str = "an admin does not allow Claude with a login of your own: choose a backend";
const NO_KEYS: &str = "an admin allows Claude Code only keys that an admin has shared";
pub(crate) const UNREADABLE_BACKEND: &str =
    "the key of the backend cannot be read: save it again, or choose another backend";
const NOT_CLAUDE: &str = "another backend than Claude is chosen";
const OF_SETTING: &str = "a setting of Claude Code, git or the time zone says the same or the \
                          opposite of its variable";
const NOT_USABLE: &str = "you cannot use it at the moment";
const SHARED_BEDROCK: &str = "a shared AWS credential for Bedrock is not given to systems";
const RESERVED: &str = "nobody may set its variable";
const NEEDS_ADMIN: &str = "only an admin may set its variable: an admin must save its value again";
const SAME_VARIABLE: &str = "another secret sets the same variable";
const SAME_ACCOUNT: &str = "another secret signs Claude in";
const SAME_LOGIN: &str = "another secret is for the same git host and user name";
const NO_ROOM: &str = "there is no room for it: the secrets of a terminal can be 256 KiB \
                       together, and git tokens 96 KiB";
const CHANGED: &str = "it was being changed";
const UNREADABLE: &str = "it cannot be read: save its value again";
const OTHER_SERVERS: &str = "its servers were changed by whoever manages it: look at them and \
                             choose it again";
const TOO_MANY_KEYS: &str = "a system gets at most 20 SSH keys, and others come first";
const SECOND_FOR_HOST: &str = "another secret for this git host comes first: git uses this one \
                               only where the repository's URL has its user name";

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

fn is_ssh_key(secret: &SecretView) -> bool {
    secret.kind == "ssh_key"
}

/// Whether the choice of this secret holds only for the servers that it was for then.
fn is_for_servers(secret: &SecretView) -> bool {
    is_ssh_key(secret) && !matches!(secret.scope, Scope::User(_))
}

/// What this one was chosen for, if it is for more by now and nobody requires it.
pub fn outgrown(secret: &SecretView, chosen_for: Option<&Value>) -> Option<Value> {
    if !is_for_servers(secret) || secret.terms.required {
        return None;
    }
    let then = chosen_for.cloned();
    let then = then.unwrap_or_else(|| json!({ "hosts": [], "host_keys": [] }));
    ssh_keys::is_wider(&secret.meta, &then).then_some(then)
}

/// Whether it is what Claude signs in with.
fn signs_in(secret: &SecretView) -> bool {
    matches!(&*secret.kind, "anthropic_api_key" | "bedrock")
}

/// What signs Claude Code in without anything that its user does.
const SIGN_IN: [&str; 6] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_VERTEX",
];

/// What else signs Claude Code in as somebody, or says where such a sign-in or a key goes, and
/// is for nothing else. Only a rule keeps these out: without one, whoever saves them knows why.
const ONLY_FOR_CLAUDE: [&str; 14] = [
    "ANTHROPIC_AWS_API_KEY",
    "ANTHROPIC_AWS_BASE_URL",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_AUTH_TOKEN",
    "ANTHROPIC_FOUNDRY_BASE_URL",
    "ANTHROPIC_FOUNDRY_RESOURCE",
    "ANTHROPIC_GOOGLE_CLOUD_BASE_URL",
    "ANTHROPIC_IDENTITY_TOKEN",
    "ANTHROPIC_IDENTITY_TOKEN_FILE",
    "ANTHROPIC_PROFILE",
    "ANTHROPIC_VERTEX_BASE_URL",
    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
];

/// Whether a secret that sets these variables, in capitals, signs Claude Code in or sends
/// what it is told elsewhere. A model or a region does neither.
fn leads_elsewhere(names: &[String]) -> bool {
    let is_only_which = |name: &String| name.contains("MODEL") || name == "AWS_REGION";
    let is_reserved = |name: &String| {
        let lists = [
            &RESERVED_BY_BACKEND[..],
            &RESERVED_BY_BEDROCK,
            &ONLY_FOR_CLAUDE,
        ];
        lists.iter().any(|list| list.contains(&&**name))
    };
    names
        .iter()
        .any(|name| is_reserved(name) && !is_only_which(name))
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

/// What else a terminal gets, which some secrets do not go with.
#[derive(Clone, Copy)]
struct Beside<'a> {
    backend: &'a Backend,
    /// The variables that its settings decide about, in capitals.
    reserved: &'a [&'static str],
    /// Whether an admin lets keys reach Claude Code that no admin has shared.
    own_keys: bool,
}

/// How often everything is looked at again because a secret changed meanwhile.
const ROUNDS: usize = 3;

/// Where one comes among those that are in each other's way: the owner's own
/// first, then a global one, then a team's, and among equals the first by name. Of the
/// owner's own, those that were chosen for this system come before those that are on all.
fn rank<'a>(secret: &'a SecretView, chosen: &[Uuid]) -> (u8, &'a str, Uuid) {
    let of_scope = match secret.scope {
        Scope::User(_) if chosen.contains(&secret.id) => 0,
        Scope::User(_) => 1,
        Scope::Global => 2,
        Scope::Team(_) => 3,
    };
    (of_scope, &secret.name, secret.id)
}

/// Says of each secret that was chosen for a system of `owner` or is required
/// whether a terminal that starts at `now` with `beside` gets it, and gives
/// those to `given` if there is one. Of values it holds one at a time otherwise.
async fn judge(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    now: DateTime<Utc>,
    beside: Beside<'_>,
    mut given: Option<&mut Injected>,
) -> Result<Vec<Listed>, ApiError> {
    for round in 1.. {
        let given = given.as_deref_mut();
        let is_last = round == ROUNDS;
        let judged = judge_once(state, owner, system, now, beside, given, is_last);
        if let Some(listed) = judged.await? {
            return Ok(listed);
        }
    }
    unreachable!("the last round always says something")
}

/// The secrets that were chosen for a system, also those that its owner may not
/// use any more. With each what [`save`] remembers of a shared SSH key.
pub async fn chosen(
    db: impl PgExecutor<'_>,
    system: SystemId,
) -> Result<Vec<(Uuid, Option<Value>)>> {
    sqlx::query_as(
        "SELECT secret_id, chosen_for FROM system_secrets WHERE system_id = $1 ORDER BY secret_id",
    )
    .bind(system)
    .fetch_all(db)
    .await
    .context("cannot look up the secrets of a system")
}

/// `None` if a secret changed meanwhile, unless this is the last round.
async fn judge_once(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    now: DateTime<Utc>,
    beside: Beside<'_>,
    mut given: Option<&mut Injected>,
    is_last: bool,
) -> Result<Option<Vec<Listed>>, ApiError> {
    if let Some(given) = given.as_deref_mut() {
        *given = Injected::default();
    }
    let chosen = chosen(&state.pool, system).await?;
    let chosen_for: HashMap<Uuid, Option<Value>> = chosen.iter().cloned().collect();
    let chosen: Vec<Uuid> = chosen.into_iter().map(|(id, _)| id).collect();
    let mut wanted = secrets::usable_by(&state.pool, owner, now).await?;
    wanted.retain(|secret| {
        let is_everywhere = secret.terms.required || secret.terms.on_all_systems;
        is_everywhere || chosen.contains(&secret.id)
    });
    wanted.sort_by(|a, b| rank(a, &chosen).cmp(&rank(b, &chosen)));

    let mut listed = Vec::new();
    // The variables, in capitals, and the logins for git so far.
    let mut taken = HashSet::new();
    let mut logins: Vec<(String, String)> = Vec::new();
    let mut is_signed_in = false;
    let mut ssh_keys = 0;
    let (mut size, mut size_of_git) = (beside.backend.size(), 0);
    for secret in wanted {
        let names = variables(&secret.kind, &secret.meta);
        let names: Vec<String> = names.iter().map(|n| n.to_ascii_uppercase()).collect();
        let login = git_login(&secret);
        // Not whom it is for but who saved it: a team's manager is no admin either.
        let is_of_admin = secret.set_by_admin && !matches!(secret.scope, Scope::User(_));
        ssh_keys += usize::from(is_ssh_key(&secret));
        let then = chosen_for.get(&secret.id).and_then(Option::as_ref);
        let outgrown = outgrown(&secret, then);
        let mut withheld = (is_ssh_key(&secret) && ssh_keys > MOST_ON_A_SYSTEM)
            .then_some(TOO_MANY_KEYS)
            .or_else(|| outgrown.is_some().then_some(OTHER_SERVERS))
            .or_else(|| never(&secret))
            .or_else(|| {
                let is_kept_out = !is_of_admin && !beside.own_keys && leads_elsewhere(&names);
                is_kept_out.then_some(NO_KEYS)
            })
            .or_else(|| beside.backend.keeps_out(&names).then_some(NOT_CLAUDE))
            .or_else(|| {
                let is_set = |name: &String| beside.reserved.contains(&&**name);
                names.iter().any(is_set).then_some(OF_SETTING)
            })
            .or_else(|| (signs_in(&secret) && is_signed_in).then_some(SAME_ACCOUNT))
            .or_else(|| {
                let is_taken = names.iter().any(|name| taken.contains(name));
                is_taken.then_some(SAME_VARIABLE)
            })
            .or_else(|| {
                let is_taken = login.as_ref().is_some_and(|login| logins.contains(login));
                is_taken.then_some(SAME_LOGIN)
            });
        let mut value = None;
        if withheld.is_none() {
            match read(state, &secret).await? {
                Ok(read) => value = Some(read),
                Err(_) if !is_last => return Ok(None),
                Err(reason) => withheld = Some(reason),
            }
        }
        if let Some(value) = value {
            let (more, more_of_git) = sizes(&value);
            if size + more > MOST || size_of_git + more_of_git > git_access::MOST {
                withheld = Some(NO_ROOM);
            } else {
                size += more;
                size_of_git += more_of_git;
                if let Some(given) = given.as_deref_mut() {
                    if size > SMALL && given._room.is_none() {
                        given._room = Some(room(state, owner)?);
                    }
                    given.add(secret.id, &secret.name, value);
                }
            }
        }
        let mut remark = None;
        if let Some(reason) = withheld {
            if let Some(given) = given.as_deref_mut() {
                let secret = secret.id;
                given.withheld.push(Withheld { secret, reason });
            }
        } else {
            is_signed_in |= signs_in(&secret);
            taken.extend(names);
            if let Some(login) = login {
                let is_second = logins.iter().any(|(host, _)| *host == login.0);
                remark = is_second.then_some(SECOND_FOR_HOST);
                logins.push(login);
            }
        }
        listed.push(Listed {
            id: secret.id,
            chosen: chosen.contains(&secret.id),
            secret: Some(secret),
            withheld,
            remark,
            chosen_for: outgrown,
        });
    }
    for id in chosen {
        if listed.iter().all(|secret| secret.id != id) {
            let reason = NOT_USABLE;
            if let Some(given) = given.as_deref_mut() {
                given.withheld.push(Withheld { secret: id, reason });
            }
            listed.push(Listed {
                id,
                secret: None,
                chosen: true,
                withheld: Some(reason),
                remark: None,
                chosen_for: None,
            });
        }
    }
    Ok(Some(listed))
}

/// The value, or why there is none that belongs to what was judged.
async fn read(
    state: &AppState,
    secret: &SecretView,
) -> Result<Result<SecretValue, &'static str>, ApiError> {
    match state.secrets.get(secret.id).await {
        Ok(value) if value.meta() == secret.meta => Ok(Ok(value)),
        Ok(_) => Ok(Err(CHANGED)),
        // The database. Nothing is known of the secret.
        Err(error) if error.is::<sqlx::Error>() => Err(error.into()),
        // It was deleted, or cannot be opened.
        Err(error) => {
            tracing::warn!("a terminal goes without a secret: {error:#}");
            Ok(Err(UNREADABLE))
        }
    }
}

/// The host as git asks for it, and the user name.
fn git_login(secret: &SecretView) -> Option<(String, String)> {
    let of = |field| secret.meta[field].as_str();
    let is_git = secret.kind == "git";
    let (host, username) = of("host").zip(of("username")).filter(|_| is_git)?;
    Some((git_access::plain_host(host), username.into()))
}

/// How much of the room for all values this takes, and of that for git's.
fn sizes(value: &SecretValue) -> (usize, usize) {
    let pair = |name: &str, value: &str| name.len() + 1 + json_size(value);
    match value {
        SecretValue::AnthropicApiKey { key } => (pair("ANTHROPIC_API_KEY", key), 0),
        SecretValue::Bedrock {
            access_key_id,
            secret_access_key,
            region,
        } => {
            let size = pair("CLAUDE_CODE_USE_BEDROCK", "1")
                + pair("AWS_ACCESS_KEY_ID", access_key_id)
                + pair("AWS_SECRET_ACCESS_KEY", secret_access_key)
                + pair("AWS_REGION", region);
            (size, 0)
        }
        SecretValue::Env { variable, value } => (pair(variable, value), 0),
        SecretValue::Git {
            host,
            username,
            token,
        } => {
            let size = git_access::line_size(host, username, token);
            (size, size)
        }
        SecretValue::SshKey(key) => (on_system::size(key), 0),
    }
}

/// The secrets that were chosen for a system of `owner`, and the required ones,
/// with what would become of each in a terminal that starts at `now`.
pub async fn listed(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>, ApiError> {
    let (_, chosen) = owned(state, owner, system).await?;
    let backend = find_backend(state, owner, system, chosen, now).await?;
    let levels = settings::find(&state.pool, Some(owner), Some(system)).await?;
    let beside = Beside {
        backend: &backend,
        reserved: &levels.effective().reserved(),
        own_keys: rules::of(&state.pool, owner).await?.own_keys,
    };
    judge(state, owner, system, now, beside, None).await
}

/// Whether the owner of the system is blocked, and which backend it has. Not
/// found if it is not `owner`'s.
async fn owned(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
) -> Result<(bool, Option<Uuid>), ApiError> {
    let found: Option<(bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT u.blocked, s.backend_id FROM systems s JOIN users u ON u.id = s.owner_id
         WHERE s.id = $1 AND s.owner_id = $2",
    )
    .bind(system)
    .bind(owner)
    .fetch_optional(&state.pool)
    .await
    .context("cannot look up a system's owner")?;
    found.ok_or(ApiError::NotFound)
}

/// What becomes of the choice for a terminal of `owner` that starts at `now`.
async fn find_backend(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    chosen: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Backend, ApiError> {
    let Some(id) = chosen else {
        return Ok(Backend::Claude);
    };
    // In one look, so that key and address belong together.
    let found = backends::usable_by(&state.pool, owner, now, Some(id)).await?;
    let Some(usable) = found.into_iter().next() else {
        return Ok(Backend::Gone(why_not_usable(state, owner, id).await?));
    };
    match usable.open(&state.sealer) {
        Ok(backends::Opened::Variables(variables)) => Ok(Backend::Other {
            name: usable.backend.name,
            variables,
        }),
        Ok(backends::Opened::Aws(_)) => Ok(match bedrock::place(state, system).await? {
            Ok(url) => Backend::OnAws {
                id,
                size: bedrock::size(&usable, &url),
            },
            Err(reason) => Backend::Gone(reason),
        }),
        Err(error) => {
            tracing::warn!("a terminal goes without its backend: {error:#}");
            Ok(Backend::Gone(UNREADABLE_BACKEND))
        }
    }
}

/// Why `owner` may not use this backend, which was not found among those that they may.
pub(crate) async fn why_not_usable(
    state: &AppState,
    owner: Uuid,
    id: Uuid,
) -> Result<&'static str> {
    if backends::is_only_disallowed(&state.pool, owner, Utc::now(), id).await? {
        return Ok(NOT_ALLOWED);
    }
    let is_late = backends::is_only_late(&state.pool, owner, id).await?;
    Ok(match is_late {
        true => LATE_FOR_BACKEND,
        false => NO_BACKEND,
    })
}

impl Backend {
    /// How much of the room for all values it takes.
    fn size(&self) -> usize {
        match self {
            Backend::Claude | Backend::Gone(_) => 0,
            Backend::Other { variables, .. } => size_of(variables),
            Backend::OnAws { size, .. } => *size,
        }
    }

    /// Whether a terminal goes without the secret that sets these variables, in
    /// capitals, because of this backend. What signs Claude in sets some of them.
    /// Also if the backend is gone: then Claude must not take its place.
    fn keeps_out(&self, names: &[String]) -> bool {
        let is_on_aws = matches!(self, Backend::OnAws { .. });
        let is_reserved = |name: &String| {
            RESERVED_BY_BACKEND.contains(&&**name)
                || is_on_aws && RESERVED_BY_BEDROCK.contains(&&**name)
        };
        !matches!(self, Backend::Claude) && names.iter().any(is_reserved)
    }
}

/// What a terminal on this system is given that starts at `now`. Ask right
/// before it starts, and once for each. Not found if the system is not
/// `owner`'s, and forbidden while they are blocked. What does not go together
/// or does not fit is withheld: that never keeps a terminal from starting.
///
/// A backend that cannot be used does, if it is to run Claude: anything else
/// would send the user's code where they did not choose. Others start without,
/// and with [`Injected::backend_problem`]. One on Amazon Bedrock is only named here:
/// [`crate::bedrock::give`] does the rest right before the start.
///
/// It fails with a reason if an admin does not allow `mode`, the permission mode
/// for this terminal alone, or Claude with nothing but a login of the owner's own.
pub async fn for_terminal(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    kind: Kind,
    choice: Choice,
    mode: Option<Mode>,
    now: DateTime<Utc>,
) -> Result<Injected, ApiError> {
    let (is_blocked, of_system) = owned(state, owner, system).await?;
    if is_blocked {
        return Err(ApiError::Forbidden);
    }
    let chosen = choice.or(of_system);
    let backend = find_backend(state, owner, system, chosen, now).await?;
    if let (Backend::Gone(reason), Kind::Claude) = (&backend, kind) {
        return Err(ApiError::BackendUnavailable(reason));
    }
    let levels = settings::find(&state.pool, Some(owner), Some(system)).await?;
    let effective = levels.for_terminal(mode)?;
    let allowed = rules::of(&state.pool, owner).await?;
    let beside = Beside {
        backend: &backend,
        reserved: &effective.reserved(),
        own_keys: allowed.own_keys,
    };
    let mut injected = Injected::default();
    judge(state, owner, system, now, beside, Some(&mut injected)).await?;
    let is_for_login = matches!((&backend, kind), (Backend::Claude, Kind::Claude));
    if is_for_login && !allowed.claude_login && !injected.signs_in() {
        return Err(ApiError::BackendUnavailable(NO_LOGIN));
    }
    injected.set(levels.everybody.set, &effective);
    if injected.settings.size() > SMALL && injected._room.is_none() {
        injected._room = Some(room(state, owner)?);
    }
    match backend {
        Backend::Claude => {}
        Backend::Other { name, variables } => {
            let pairs = variables.iter().map(|(name, value)| pair(name, value));
            injected.env.extend(pairs);
            injected.backend = Some(name);
        }
        Backend::OnAws { id, .. } => injected.bedrock = Some(id),
        Backend::Gone(reason) => injected.backend_problem = Some(reason),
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
    /// Whether Claude Code has what it signs in with.
    fn signs_in(&self) -> bool {
        // Written in another way it is another variable, which Claude Code does not read.
        let is_key = |pair: &Zeroizing<String>| {
            let pair = pair.split_once('=');
            pair.is_some_and(|(name, _)| SIGN_IN.contains(&name))
        };
        self.env.iter().any(is_key)
    }

    fn set(&mut self, everybody: settings::Everybody, effective: &Effective) {
        let variables = effective.variables().into_iter();
        let pairs = variables.map(|(name, value, _)| pair(name, value));
        self.env.extend(pairs);
        self.settings = Prepared::new(everybody, effective);
    }

    /// Adds what the value is for a terminal.
    fn add(&mut self, id: Uuid, name: &str, value: SecretValue) {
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
            } => self.git.push(GitLogin {
                host,
                username,
                token,
            }),
            SecretValue::SshKey(key) => self.ssh_keys.push(KeyFile::new(id, name, key)),
        }
    }
}

/// `name=value`, without a copy left behind by a text that grew.
pub(crate) fn pair(name: &str, value: &str) -> Zeroizing<String> {
    let mut pair = Zeroizing::new(String::with_capacity(name.len() + 1 + value.len()));
    pair.push_str(name);
    pair.push('=');
    pair.push_str(value);
    pair
}

/// How much of the room for all values these variables take.
pub(crate) fn size_of(variables: &[(&str, Zeroizing<String>)]) -> usize {
    let each = variables.iter();
    each.map(|(name, value)| name.len() + 1 + json_size(value))
        .sum()
}

/// How many bytes JSON makes of a text.
pub(crate) fn json_size(text: &str) -> usize {
    let each = text.bytes().map(|byte| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
        0..=31 => 6,
        _ => 1,
    });
    each.sum()
}

/// Secrets by their IDs, with the version that somebody has looked at.
pub type Seen = HashMap<Uuid, String>;

/// The secrets with these IDs, if `owner` may choose them together for a system
/// at `now`: not found if they cannot use one, and a conflict if two are in
/// each other's way or none of their systems could have one.
///
/// `seen` has the versions of some of them that whoever chooses has looked at: a conflict if
/// one is another by now. Call [`check_seen`] too.
///
/// Pass the transaction of the change, after
/// [`crate::auth::authorize_change`] and before anything of the system is
/// locked. Until it ends none of them can be deleted.
pub async fn choose(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    ids: &[Uuid],
    seen: &Seen,
    now: DateTime<Utc>,
) -> Result<Vec<SecretView>, ApiError> {
    if seen.keys().any(|id| !ids.contains(id)) {
        let reason = "seen has a secret that is not chosen";
        return Err(ApiError::Invalid(reason.into()));
    }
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
    let is_other = |secret: &SecretView| {
        let seen = seen.get(&secret.id);
        seen.is_some_and(|version| *version != secret.version.to_string())
    };
    if chosen.iter().any(is_other) {
        return Err(ApiError::changed());
    }
    let shared = |secret: &&SecretView| never(secret) == Some(SHARED_BEDROCK);
    if let Some(secret) = chosen.iter().find(shared) {
        return Err(ApiError::Conflict(format!(
            "\"{}\" cannot be chosen: {SHARED_BEDROCK}",
            secret.name
        )));
    }
    if let Some(why) = first_clash(&chosen) {
        return Err(ApiError::Conflict(format!("{why}; choose one of them")));
    }
    if has_too_many_keys(&chosen) {
        return Err(ApiError::Conflict(format!(
            "a system can have at most {MOST_ON_A_SYSTEM} SSH keys"
        )));
    }
    Ok(chosen)
}

/// Fails if one of `chosen` is a shared SSH key that the system does not have among `before`,
/// and is not among `seen` either: it may have been changed since somebody looked, and to
/// choose it is to agree to its servers.
pub fn check_seen(chosen: &[SecretView], seen: &Seen, before: &[Uuid]) -> Result<(), ApiError> {
    let is_unseen = |secret: &&SecretView| {
        let is_known = before.contains(&secret.id) || seen.contains_key(&secret.id);
        is_for_servers(secret) && !secret.terms.required && !is_known
    };
    match chosen.iter().find(is_unseen) {
        Some(secret) => Err(ApiError::Invalid(format!(
            "\"{}\" is an SSH key that others manage, and it was not said that you have looked at \
             its servers: open the page again, look at them and choose it there",
            secret.name
        ))),
        None => Ok(()),
    }
}

/// Fails as a conflict if two of the user's own secrets that are on all of their systems
/// are in each other's way: one of them would be given to none. Call it after such a
/// one was saved, in the same transaction, which must hold the user's row.
pub async fn check_on_all(tx: &mut Transaction<'_, Postgres>, owner: Uuid) -> Result<(), ApiError> {
    let on_all = secrets::on_all_systems(tx, owner).await?;
    if has_too_many_keys(&on_all) {
        return Err(ApiError::Conflict(format!(
            "at most {MOST_ON_A_SYSTEM} SSH keys can be on all systems"
        )));
    }
    match first_clash(&on_all) {
        Some(why) => Err(ApiError::Conflict(format!(
            "{why}; only one of them can be on all systems"
        ))),
        None => Ok(()),
    }
}

/// Whether these alone are more than a system gets. Together with those that others require
/// they can still be: then [`judge_once`] withholds some.
fn has_too_many_keys(secrets: &[SecretView]) -> bool {
    let keys = secrets.iter().filter(|secret| is_ssh_key(secret));
    keys.count() > MOST_ON_A_SYSTEM
}

/// Which two of these are in each other's way, and what about.
fn first_clash(secrets: &[SecretView]) -> Option<String> {
    for (index, one) in secrets.iter().enumerate() {
        for other in &secrets[index + 1..] {
            if let Some(why) = clash(one, other) {
                return Some(format!("\"{}\" and \"{}\" {why}", one.name, other.name));
            }
        }
    }
    None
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
///
/// Of a shared SSH key it remembers for which servers. One that was chosen before keeps what is
/// remembered, unless it is among `seen`: whoever changes something else has not looked at it.
pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    chosen: &[SecretView],
    seen: &Seen,
) -> Result<()> {
    let ids: Vec<Uuid> = chosen.iter().map(|secret| secret.id).collect();
    let servers = |secret| is_for_servers(secret).then(|| ssh_keys::servers(&secret.meta));
    let servers: Vec<Option<Value>> = chosen.iter().map(servers).collect();
    let seen: Vec<Uuid> = seen.keys().copied().collect();
    sqlx::query("DELETE FROM system_secrets WHERE system_id = $1 AND secret_id <> ALL($2)")
        .bind(system)
        .bind(&ids)
        .execute(&mut **tx)
        .await
        .context("cannot change the secrets of a system")?;
    sqlx::query(
        "INSERT INTO system_secrets AS there (system_id, secret_id, chosen_for)
             SELECT $1, * FROM unnest($2::uuid[], $3::jsonb[])
         ON CONFLICT (system_id, secret_id) DO UPDATE SET chosen_for = excluded.chosen_for
             WHERE there.secret_id = ANY($4)",
    )
    .bind(system)
    .bind(&ids)
    .bind(&servers)
    .bind(&seen)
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
        injected.add(
            Uuid::nil(),
            "",
            SecretValue::AnthropicApiKey { key: secret() },
        );
        injected.add(
            Uuid::nil(),
            "",
            SecretValue::Git {
                host: "git.example.com".into(),
                username: "bot".into(),
                token: secret(),
            },
        );
        let debug = format!("{injected:?} {injected:#?} {:?}", injected.git);
        assert!(debug.contains("git.example.com"), "{debug}");
        assert!(!debug.contains("marker"), "{debug}");
    }
}
