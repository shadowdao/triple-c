//! Signing in through the provider: the way out and the way back.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{AppendHeaders, Html, IntoResponse, Redirect, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};

use super::extract::parameters;
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::oidc::{Denied, Groups, Person, Refusal, Started};
use crate::auth::policy::{self, Decision};
use crate::auth::session::{self, SessionToken};
use crate::auth::token;
use crate::client_address::ClientAddress;
use crate::error::ApiError;
use crate::{users, AppState};

/// How long the provider may take to send the browser back.
const VALID: TimeDelta = TimeDelta::minutes(10);
/// Ties attempts to the browser that made them.
const COOKIE: &str = "tcw-sign-in";
const MAX_RETURN_TO: usize = 512;

/// Sends the browser to the provider.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let started = match state.provider.start(&state.config).await? {
        Ok(started) => started,
        Err(refusal) => {
            tracing::warn!("sign-in cannot start: {}", refusal.reason);
            return Ok(page(&refusal));
        }
    };
    let return_to = parameters(query).remove("return_to");
    let return_to = return_to.filter(|to| is_local(to)).unwrap_or("/".into());
    // Several tabs share the cookie, or only the last could finish.
    let public_url = &state.config.public_url;
    let browser = match session::read_cookie(COOKIE, &headers, public_url) {
        Some(browser) if session::is_token(&browser) => browser,
        _ => session::random_token()?,
    };
    save_attempt(&state.pool, &started, &return_to, &browser, Utc::now()).await?;
    let cookie = session::cookie(COOKIE, &browser, VALID, public_url);
    Ok((
        AppendHeaders([(header::SET_COOKIE, cookie)]),
        Redirect::to(&started.url),
    )
        .into_response())
}

/// Takes the browser back from the provider and signs it in.
pub async fn finish(
    State(state): State<AppState>,
    address: Option<ClientAddress>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let mut parameters = parameters(query);
    let attempt = match parameters.remove("state") {
        Some(value) => take_attempt(&state.pool, &value).await?,
        None => None,
    };
    let Some(attempt) = attempt else {
        return Ok(turn_away(&state, stale("no such sign-in is under way")));
    };
    if let Some(error) = parameters.get("error") {
        // Only what is known is repeated: anyone can write this parameter.
        return Ok(turn_away(
            &state,
            Refusal::invalid(match error.as_str() {
                "access_denied" => "the provider answered access_denied",
                _ => "the provider answered with an error",
            }),
        ));
    }

    let browser = session::read_cookie(COOKIE, &headers, &state.config.public_url);
    if attempt.created_at <= Utc::now() - VALID {
        return Ok(turn_away(&state, stale("it took too long")));
    }
    if browser.map(|browser| session::hash(&browser)) != Some(attempt.browser_hash) {
        return Ok(turn_away(&state, stale("another browser started it")));
    }
    let Some(code) = parameters.remove("code") else {
        return Ok(turn_away(&state, Refusal::invalid("there is no code")));
    };

    let address = address.map(|ClientAddress(address)| address);
    let person = state
        .provider
        .finish(&state.config, code, attempt.nonce, attempt.pkce_verifier)
        .await;
    match person {
        Ok(person) => {
            let there = session::from_headers(&headers, &state.config.public_url);
            admit(&state, person, address, there, &attempt.return_to).await
        }
        Err(Denied::WithToken(refusal)) => {
            let unknown = Actor {
                id: None,
                label: "unknown".into(),
                address,
                token_of: None,
            };
            refuse(&state, unknown, None, refusal).await
        }
        Err(Denied::BadCode(refusal)) => Ok(turn_away(&state, refusal)),
        Err(Denied::WithoutToken(refusal)) => {
            // A warning: a wrong client secret ends up here.
            tracing::warn!("sign-in refused: {}", refusal.reason);
            Ok(page(&refusal))
        }
    }
}

/// Signs `person` in if the policy lets them. If not, they also lose what an
/// earlier sign-in gave them. `there` is the session that the browser has already.
async fn admit(
    state: &AppState,
    person: Person,
    address: Option<IpAddr>,
    there: Option<SessionToken>,
    return_to: &str,
) -> Result<Response, ApiError> {
    let Person {
        mut identity,
        groups,
    } = person;
    let subject = identity.subject.clone();
    let mut actor = Actor {
        id: None,
        label: users::label(
            identity.email.clone(),
            identity.display_name.clone(),
            subject.clone(),
        ),
        address,
        token_of: None,
    };
    let decide = |groups: &[String]| policy::decide(&state.config.oidc, &subject, groups);
    // Unknown groups are not "no groups". They matter to everyone except the
    // admin who is known by subject.
    let is_admin_by_subject = decide(&[]) == Decision::Admit { is_admin: true };
    let decision = match groups {
        Groups::Known(groups) => {
            identity.groups = groups;
            match decide(&identity.groups) {
                Decision::Admit { is_admin } => Ok(is_admin),
                Decision::Refuse(reason) => Err(forbidden(
                    "Your account may not use this service. Ask its administrator for access.",
                    reason,
                )),
            }
        }
        Groups::TooMany | Groups::Unknown(_) if is_admin_by_subject => {
            tracing::warn!("the admin's groups are not known");
            Ok(true)
        }
        Groups::TooMany => Err(Refusal::too_many_groups()),
        // This says nothing about the person, so it takes nothing away.
        Groups::Unknown(refusal) => {
            return refuse(state, actor, Some(&subject), refusal).await;
        }
    };

    let mut tx = state.pool.begin().await.context("cannot sign in")?;
    let mut known = users::lock(&mut tx, &identity.issuer, &subject).await?;
    let groups = identity.groups.clone();
    // Of whoever is no admin any more.
    let mut revoked = 0;
    let admitted = match decision {
        _ if known.as_ref().is_some_and(|user| user.blocked) => Err(blocked()),
        Err(refusal) => Err(refusal),
        Ok(is_admin) => {
            let user = users::upsert(&mut tx, identity, is_admin).await?;
            if !is_admin {
                // For good: nobody would remember them when the person is one again.
                revoked = token::revoke_all(&mut tx, user.id).await?;
            }
            // The row may be one that `lock` did not see.
            let admitted = match user.blocked {
                true => Err(blocked()),
                false => Ok(user.id),
            };
            known = Some(user);
            admitted
        }
    };
    let user_id = match admitted {
        Ok(id) => id,
        Err(refusal) => {
            if let Some(user) = known {
                revoked += users::withdraw(&mut tx, user.id, &groups).await?;
                actor.id = Some(user.id);
            }
            record_refusal(&mut tx, actor, Some(&subject), &refusal, revoked).await?;
            tx.commit().await.context("cannot refuse a sign-in")?;
            return Ok(page(&refusal));
        }
    };

    // Its cookie is replaced, so whoever had it could not sign out here any more, while what
    // they have open at ports stayed open to the next person.
    if let Some(there) = there {
        if let Some(other) = session::end_of_another(&mut tx, &there, user_id).await? {
            let entry = Entry {
                actor: Actor {
                    id: Some(other),
                    label: users::label_of(&mut tx, other).await?,
                    address,
                    token_of: None,
                },
                action: "sign_out",
                target: None,
                result: Outcome::Ok,
                detail: json!({ "because": "somebody else signed in in the same browser" }),
            };
            activity::record(&mut tx, entry).await?;
        }
    }

    actor.id = Some(user_id);
    let token = session::create(&mut *tx, user_id, Utc::now()).await?;
    let entry = Entry {
        actor,
        action: "sign_in",
        target: None,
        result: Outcome::Ok,
        detail: with_revoked(json!({}), revoked),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot sign in")?;
    let config = &state.config;
    let cookie = session::set_cookie(&token, config.session_max_age, &config.public_url);
    Ok((
        AppendHeaders([(header::SET_COOKIE, cookie)]),
        Redirect::to(return_to),
    )
        .into_response())
}

/// Refuses a callback for which the provider returned no token. Anyone can do
/// this, so the activity log does not have it, and the server log has only
/// what [`report_turned_away`] says, except at the debug level.
fn turn_away(state: &AppState, refusal: Refusal) -> Response {
    tracing::debug!("sign-in refused: {}", refusal.reason);
    state.turned_away.fetch_add(1, Ordering::Relaxed);
    page(&refusal)
}

/// Logs, once in every `period`, how many callbacks were turned away in it, if
/// there were any. `count` is [`AppState::turned_away`]. Never returns.
pub async fn report_turned_away(count: Arc<AtomicU64>, period: Duration) {
    super::report(count, period, "sign-in callbacks refused").await
}

/// The answer to a sign-in for which [`super::limit`] has no room.
pub(super) fn busy() -> Response {
    let refusal = Refusal {
        status: StatusCode::TOO_MANY_REQUESTS,
        message: "Too many sign-ins are under way. Wait a few seconds, then reload this page.",
        reason: "too many sign-ins at once",
        outcome: Outcome::Refused,
    };
    tracing::debug!("sign-in refused: {}", refusal.reason);
    ([(header::RETRY_AFTER, "1")], page(&refusal)).into_response()
}

/// Refuses a sign-in, and changes nothing else.
async fn refuse(
    state: &AppState,
    actor: Actor,
    subject: Option<&str>,
    refusal: Refusal,
) -> Result<Response, ApiError> {
    let mut tx = state
        .pool
        .begin()
        .await
        .context("cannot record a refusal")?;
    record_refusal(&mut tx, actor, subject, &refusal, 0).await?;
    tx.commit().await.context("cannot record a refusal")?;
    Ok(page(&refusal))
}

async fn record_refusal(
    tx: &mut Transaction<'_, Postgres>,
    actor: Actor,
    subject: Option<&str>,
    refusal: &Refusal,
    revoked: u64,
) -> Result<()> {
    let shown = subject.unwrap_or("unknown");
    tracing::warn!("sign-in refused: {} ({shown:?})", refusal.reason);
    let entry = Entry {
        actor,
        action: "sign_in",
        target: None,
        result: refusal.outcome,
        // The subject is what TCW_ADMIN_SUBJECT is compared with.
        detail: with_revoked(
            json!({ "reason": refusal.reason, "subject": subject }),
            revoked,
        ),
    };
    activity::record(tx, entry).await
}

/// So that the activity log says why a program has stopped.
fn with_revoked(mut detail: Value, revoked: u64) -> Value {
    if revoked > 0 {
        detail["revoked_tokens"] = revoked.into();
    }
    detail
}

fn forbidden(message: &'static str, reason: &'static str) -> Refusal {
    Refusal {
        status: StatusCode::FORBIDDEN,
        message,
        reason,
        outcome: Outcome::Refused,
    }
}

fn blocked() -> Refusal {
    forbidden(
        "Your account is blocked. Ask the administrator of this service.",
        "the user is blocked",
    )
}

fn stale(reason: &'static str) -> Refusal {
    Refusal {
        message: "This sign-in has expired, was already used, or was started in another browser.",
        ..Refusal::invalid(reason)
    }
}

/// A page for the visitor. The message is one of ours, so there is nothing to
/// escape. The page has no script, and nothing inline, which the policy forbids.
fn page(refusal: &Refusal) -> Response {
    let html = include_str!("../../static/sign-in-failed.html");
    let html = html.replace("{message}", refusal.message);
    (refusal.status, Html(html)).into_response()
}

/// Whether `to` is a path on this service, whatever a browser makes of it:
/// they read `\` as `/`, and drop tabs and line ends.
fn is_local(to: &str) -> bool {
    to.starts_with('/')
        && !to.starts_with("//")
        && to.len() <= MAX_RETURN_TO
        && to
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'\\')
}

/// A sign-in under way. Without `Debug`: it holds secrets.
#[derive(sqlx::FromRow)]
struct Attempt {
    nonce: String,
    pkce_verifier: String,
    return_to: String,
    browser_hash: Vec<u8>,
    created_at: DateTime<Utc>,
}

/// Saves an attempt, and removes those that are too old to finish: anyone can
/// make them, so they must not pile up.
async fn save_attempt(
    pool: &PgPool,
    started: &Started,
    return_to: &str,
    browser: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    prune(pool, now).await?;
    sqlx::query(
        "INSERT INTO sign_in_attempts
             (state_hash, nonce, pkce_verifier, return_to, browser_hash, created_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(session::hash(&started.state))
    .bind(&started.nonce)
    .bind(&started.pkce_verifier)
    .bind(return_to)
    .bind(session::hash(browser))
    .bind(now)
    .execute(pool)
    .await
    .context("cannot save a sign-in")?;
    Ok(())
}

/// Removes the sign-ins that are too old to finish, and says how many there
/// were.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query("DELETE FROM sign_in_attempts WHERE created_at <= $1")
        .bind(now - VALID)
        .execute(pool)
        .await
        .context("cannot remove old sign-ins")?;
    Ok(done.rows_affected())
}

/// Takes the attempt with this state, which nobody can take again.
async fn take_attempt(pool: &PgPool, state: &str) -> Result<Option<Attempt>> {
    sqlx::query_as(
        "DELETE FROM sign_in_attempts WHERE state_hash = $1
         RETURNING nonce, pkce_verifier, return_to, browser_hash, created_at",
    )
    .bind(session::hash(state))
    .fetch_optional(pool)
    .await
    .context("cannot look up a sign-in")
}
