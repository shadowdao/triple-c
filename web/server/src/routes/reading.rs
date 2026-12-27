//! Reading aloud: the last answer of a terminal, and what a page says by itself. Here with
//! voices of the device: the page gets texts, which are made here and kept nowhere.
//!
//! **No request says what is to be spoken.** The page names a terminal, and the service
//! looks itself what there is, so nothing gets past [`speech`].

use std::time::Duration;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::Instant;
use uuid::Uuid;

use super::extract::ApiJson;
use super::terminals::Named;
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::reports::{self, Seen};
use crate::systems::{self, SystemId};
use crate::{settings, speech, voice, AppState};

/// How many announcements are said one by one.
const MOST_AT_ONCE: usize = 3;
/// How many a page can ask for: more than are ever shown.
const MOST_NAMED: usize = 200;
/// How long an answer waits until others are made into sentences, which takes milliseconds.
const PLACE_WAIT: Duration = Duration::from_secs(5);

/// Texts, or why there are none.
fn reading(texts: &[String], why: Option<&str>) -> Json<Value> {
    Json(json!({ "texts": texts, "why": why }))
}

async fn may_read(state: &AppState, user: Uuid) -> Result<(), ApiError> {
    match voice::rule_of(&state.pool, user).await?.reading {
        true => Ok(()),
        false => Err(ApiError::Refused(
            "reading aloud was switched off by an admin".into(),
        )),
    }
}

/// What Claude answered last in a terminal, as it is spoken.
pub async fn answer(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, system).await?.id;
    state
        .activity_limit
        .speak(user.id, std::time::Instant::now())?;
    may_read(&state, user.id).await?;
    let shows = async || settings::showing_messages(&state.pool, user.id, &[system]).await;
    if !shows().await?.contains(&system) {
        return Ok(reading(&[], Some("off")));
    }
    let agent = state.hub.agent(system)?;
    let answer = reports::answer(&agent, terminal).await?;
    // It may have been switched off while the system was asked.
    if !shows().await?.contains(&system) {
        return Ok(reading(&[], Some("off")));
    }
    let Some(answer) = answer else {
        return Ok(reading(&[], Some("none")));
    };
    let place = state.readings.of(user.id);
    let place = place.wait_until(Instant::now() + PLACE_WAIT).await;
    let _place = place.map_err(|_| ApiError::Busy("others have answers read; try again"))?;
    let texts = speech::of(&answer);
    let why = texts.is_empty().then_some("code");
    Ok(reading(&texts, why))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct News {
    device: Uuid,
    of: Vec<One>,
}

/// A state of a terminal that the page has seen begin.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct One {
    system: Uuid,
    terminal: Uuid,
    change: i64,
}

/// What is said by itself of these. Only what is still so, what nobody has before them and
/// what began a moment ago; and only to the device that speaks.
pub async fn announce(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(news): ApiJson<News>,
) -> Result<Json<Value>, ApiError> {
    if news.of.len() > MOST_NAMED {
        let reason = format!("at most {MOST_NAMED} can be asked for at once");
        return Err(ApiError::Invalid(reason));
    }
    state
        .activity_limit
        .speak(user.id, std::time::Instant::now())?;
    may_read(&state, user.id).await?;
    if voice::speaker(&state.pool, user.id).await? != Some(news.device) {
        return Ok(reading(&[], Some("elsewhere")));
    }
    let wants = voice::speak(&state.pool, user.id).await?.states;
    let names = systems::names(&state.pool, &user).await?;
    let connected = state.hub.connected();
    let connection = |system| {
        let one = connected.iter().find(|one| one.system == system);
        one.map(|one| one.connection)
    };
    let of = news.of.iter();
    let of: Vec<Seen> = of
        .map(|one| Seen {
            system: SystemId(one.system),
            terminal: crate::terminals::TerminalId(one.terminal),
            change: one.change,
        })
        .collect();
    let now = Utc::now();
    let timing = &state.report_timing;
    let all = state.reports.of(user.id, &names, connection, now, timing);
    let new = state.reports.to_say(user.id, all, &of, now, timing);
    let texts = new
        .iter()
        .filter(|report| wants.iter().any(|one| one.is(report.state)));
    let texts = texts.filter_map(|report| {
        speech::announcement(
            report.name.as_deref(),
            &report.system_name,
            report.state,
            report.reason,
        )
    });
    let texts: Vec<String> = texts.collect();
    Ok(match texts.len() {
        0..=MOST_AT_ONCE => reading(&texts, None),
        more => reading(&[speech::summary(more)], None),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speaker {
    device: Uuid,
    speaks: bool,
}

/// From now on this device speaks and no other, or it does no more.
pub async fn set_speaker(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<Speaker>,
) -> Result<StatusCode, ApiError> {
    if new.speaks {
        may_read(&state, user.id).await?;
    }
    let context = "cannot save which device speaks";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state
        .activity_limit
        .change(user.id, std::time::Instant::now())?;
    voice::set_speaker(&mut tx, user.id, new.device, new.speaks).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
