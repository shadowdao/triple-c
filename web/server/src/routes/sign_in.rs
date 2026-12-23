//! Signing in through the provider: the way out and the way back.

use std::collections::HashMap;

use anyhow::{Context, Result};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{AppendHeaders, Html, IntoResponse, Redirect, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sqlx::PgPool;

use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::oidc::{Person, Refusal, Started};
use crate::auth::policy::{self, Decision};
use crate::auth::session;
use crate::error::ApiError;
use crate::{users, AppState};

/// How long the provider may take to send the browser back.
const VALID: TimeDelta = TimeDelta::minutes(10);
/// Ties attempts to the browser that made them.
const COOKIE: &str = "tcw-sign-in";
const MAX_RETURN_TO: usize = 2048;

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
        Some(browser) if is_token(&browser) => browser,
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
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let mut parameters = parameters(query);
    let attempt = match parameters.remove("state") {
        Some(value) => take_attempt(&state.pool, &value).await?,
        None => None,
    };
    let Some(attempt) = attempt else {
        // Not in the activity log, which anyone could fill this way.
        let refusal = stale("no such sign-in is under way");
        tracing::info!("sign-in refused: {}", refusal.reason);
        return Ok(page(&refusal));
    };

    let unknown = Actor {
        id: None,
        label: "unknown".into(),
    };
    let browser = session::read_cookie(COOKIE, &headers, &state.config.public_url);
    if attempt.created_at <= Utc::now() - VALID {
        return refuse(&state, unknown, None, stale("it took too long")).await;
    }
    if browser.map(|browser| session::hash(&browser)) != Some(attempt.browser_hash) {
        return refuse(&state, unknown, None, stale("another browser started it")).await;
    }
    if let Some(error) = parameters.get("error") {
        // Only what is known is repeated: anyone can write this parameter.
        let refusal = Refusal::invalid(match error.as_str() {
            "access_denied" => "the provider answered access_denied",
            _ => "the provider answered with an error",
        });
        return refuse(&state, unknown, None, refusal).await;
    }
    let Some(code) = parameters.remove("code") else {
        return refuse(&state, unknown, None, Refusal::invalid("there is no code")).await;
    };

    let person = state
        .provider
        .finish(&state.config, code, attempt.nonce, attempt.pkce_verifier)
        .await;
    match person {
        Ok(person) => admit(&state, person, &attempt.return_to).await,
        Err(refusal) => refuse(&state, unknown, None, refusal).await,
    }
}

/// Signs `person` in if the policy lets them.
async fn admit(state: &AppState, person: Person, return_to: &str) -> Result<Response, ApiError> {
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
    };
    let decide = |groups: &[String]| policy::decide(&state.config.oidc, &subject, groups);
    let decision = match groups {
        Ok(groups) => {
            identity.groups = groups;
            decide(&identity.groups)
        }
        // Unknown groups are not "no groups". They matter to everyone except
        // the admin who is known by subject.
        Err(refusal) => match decide(&[]) {
            admin @ Decision::Admit { is_admin: true } => {
                tracing::warn!("the admin's groups are not known: {}", refusal.reason);
                admin
            }
            _ => return refuse(state, actor, Some(&subject), refusal).await,
        },
    };
    let is_admin = match decision {
        Decision::Admit { is_admin } => is_admin,
        Decision::Refuse(reason) => {
            let refusal = Refusal {
                status: StatusCode::FORBIDDEN,
                message: "Your account may not use this service. Ask its administrator for access.",
                reason,
                outcome: Outcome::Refused,
            };
            return refuse(state, actor, Some(&subject), refusal).await;
        }
    };

    let mut tx = state.pool.begin().await.context("cannot sign in")?;
    let user = users::upsert(&mut tx, identity, is_admin).await?;
    actor.id = Some(user.id);
    if user.blocked {
        tx.rollback().await.context("cannot refuse a sign-in")?;
        let refusal = Refusal {
            status: StatusCode::FORBIDDEN,
            message: "Your account is blocked. Ask the administrator of this service.",
            reason: "the user is blocked",
            outcome: Outcome::Refused,
        };
        return refuse(state, actor, Some(&subject), refusal).await;
    }
    let token = session::create(&mut *tx, user.id, Utc::now()).await?;
    let entry = Entry {
        actor,
        action: "sign_in",
        target: None,
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot sign in")?;
    let cookie = session::set_cookie(&token, &state.config.public_url);
    Ok((
        AppendHeaders([(header::SET_COOKIE, cookie)]),
        Redirect::to(return_to),
    )
        .into_response())
}

/// Records a refusal and tells the visitor.
async fn refuse(
    state: &AppState,
    actor: Actor,
    subject: Option<&str>,
    refusal: Refusal,
) -> Result<Response, ApiError> {
    let subject_shown = subject.unwrap_or("unknown");
    tracing::warn!("sign-in refused: {} ({subject_shown:?})", refusal.reason);
    let entry = Entry {
        actor,
        action: "sign_in",
        target: None,
        result: refusal.outcome,
        // The subject is what TCW_ADMIN_SUBJECT is compared with.
        detail: json!({ "reason": refusal.reason, "subject": subject }),
    };
    let mut tx = state
        .pool
        .begin()
        .await
        .context("cannot record a refusal")?;
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot record a refusal")?;
    Ok(page(&refusal))
}

fn stale(reason: &'static str) -> Refusal {
    Refusal {
        message: "This sign-in has expired, was already used, or was started in another browser.",
        ..Refusal::invalid(reason)
    }
}

/// A page for the visitor. The message is one of ours, so there is nothing to
/// escape, and the page has no script or style, which the policy forbids.
fn page(refusal: &Refusal) -> Response {
    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\">\
         <title>Sign-in failed</title></head>\n<body>\n<h1>Sign-in failed</h1>\n<p>{}</p>\n\
         <p><a href=\"/auth/sign-in\">Try again</a></p>\n</body>\n</html>\n",
        refusal.message
    );
    (refusal.status, Html(html)).into_response()
}

fn parameters(query: Option<String>) -> HashMap<String, String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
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

/// Whether `value` looks like one of [`session::random_token`].
fn is_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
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
    sqlx::query("DELETE FROM sign_in_attempts WHERE created_at <= $1")
        .bind(now - VALID)
        .execute(pool)
        .await
        .context("cannot remove old sign-ins")?;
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
