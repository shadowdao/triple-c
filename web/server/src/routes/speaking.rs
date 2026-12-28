//! Reading aloud with voices of voice services: the sound of one piece after the other.
//!
//! **No request says what is to be spoken.** The pieces are those of a reading that was made
//! here, and the voice is that of the reading. What is given to a voice service was counted
//! before, for somebody who has confirmed that they know it.

use std::time::Instant;

use anyhow::Context;
use axum::body::Body;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{ApiJson, Id};
use super::reading::{may_read, not_told, of_own, of_service, rule_here};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::readings::What;
use crate::voice::counts::{self, No};
use crate::voice::services::Telling;
use crate::voice::speak::{is_voice, Trouble, SOUND};
use crate::voice::{own, ServiceVoice};
use crate::{settings, speech, AppState};

/// What a voice is tried with.
const TRIED: &str = "This is how it sounds when something is read aloud.";

/// The `{reading}` and `{piece}` of the path. What are none name nothing.
pub struct Piece(Uuid, usize);

impl<S: Send + Sync> FromRequestParts<S> for Piece {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let path = Path::<(Uuid, u16)>::from_request_parts(parts, state).await;
        let Path((reading, piece)) = path.map_err(|_| ApiError::NotFound)?;
        Ok(Piece(reading, piece.into()))
    }
}

/// Fails if there is no such reading of theirs, or if it is one of an answer that is not to
/// be shown any more.
async fn check(state: &AppState, user: Uuid, reading: Uuid) -> Result<(), ApiError> {
    let what = state.kept_readings.what(user, reading);
    if let What::Answer(Some(system)) = what.ok_or(ApiError::NotFound)? {
        let shown = settings::showing_messages(&state.pool, user, &[system]).await?;
        if !shown.contains(&system) {
            state.kept_readings.forget(user, reading);
            return Err(ApiError::NotFound);
        }
    }
    Ok(())
}

/// The sound of one piece, as it comes from the voice service.
pub async fn sound(
    State(state): State<AppState>,
    user: CurrentUser,
    Piece(reading, number): Piece,
) -> Result<Response, ApiError> {
    state.activity_limit.speak(user.id, Instant::now())?;
    check(&state, user.id, reading).await?;
    let service = state.kept_readings.service(user.id, reading);
    let service = service.ok_or(ApiError::NotFound)?;
    let place = state.voices.place(service, user.id).await;
    let place = place.map_err(|_| ApiError::Voice(StatusCode::SERVICE_UNAVAILABLE, "busy"))?;
    // After waiting.
    check(&state, user.id, reading).await?;
    let piece = state.kept_readings.piece(user.id, reading, number);
    let (ServiceVoice { service, voice }, text) = piece.ok_or(ApiError::NotFound)?;
    let characters = text.chars().count();
    let begun = counts::begin(&state.pool, user.id, service, characters, Utc::now()).await?;
    let begun = begun.map_err(|no| match no {
        No::Off => ApiError::Refused("reading aloud was switched off by an admin".into()),
        No::NoSuchService => ApiError::Voice(StatusCode::CONFLICT, "gone"),
        No::NotTold(_) => ApiError::Voice(StatusCode::CONFLICT, "not_told"),
        No::UsedUp => ApiError::Voice(StatusCode::PAYMENT_REQUIRED, "used_up"),
    })?;
    let means = begun.open.means(&state.sealer)?;
    let sound = state.voices.speak(&begun, &means, &voice, &text).await;
    drop((means, text));
    let sound = match sound {
        Ok(sound) => sound,
        Err(trouble) => {
            state.voices.note(begun.open.service.kind, trouble);
            if trouble.made_nothing() {
                begun.give_back().await?;
            }
            return Err(in_trouble(trouble));
        }
    };
    // What breaks off was made, and is counted. It must not look like a good end.
    let kind = begun.open.service.kind;
    let voices = state.voices.clone();
    let body = sound.passed_on(place, move |trouble| voices.note(kind, trouble));
    let headers = [
        (header::CONTENT_TYPE, SOUND),
        // nginx would keep what comes until there is more of it.
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    Ok((headers, Body::from_stream(body)).into_response())
}

pub(super) fn in_trouble(trouble: Trouble) -> ApiError {
    let status = match trouble {
        Trouble::Busy => StatusCode::SERVICE_UNAVAILABLE,
        Trouble::TooSlow => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::Voice(status, trouble.as_str())
}

/// Who is to read the rest.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Rest {
    /// The device cannot: see `reading.rs`.
    #[serde(default)]
    no_voices: bool,
}

/// The pieces of a reading from this one on, for a voice of the device: so it goes on where
/// a voice service has failed. If the device has none it is a reading by our own server, if
/// that may and can. Nothing leaves the installation by that, and it counts nothing.
pub async fn texts(
    State(state): State<AppState>,
    user: CurrentUser,
    Piece(reading, number): Piece,
    rest: Option<ApiJson<Rest>>,
) -> Result<Json<Value>, ApiError> {
    state.activity_limit.speak(user.id, Instant::now())?;
    may_read(&state, user.id).await?;
    check(&state, user.id, reading).await?;
    let texts = state.kept_readings.texts(user.id, reading, number);
    let texts = texts.ok_or(ApiError::NotFound)?;
    let kept = &state.kept_readings;
    let is_own = kept.service(user.id, reading) == Some(own::ID);
    let no_voices = rest.is_some_and(|ApiJson(rest)| rest.no_voices);
    if no_voices && !is_own && rule_here(&state, user.id).await?.own_voice {
        let what = kept.what(user.id, reading).ok_or(ApiError::NotFound)?;
        let texts: Vec<String> = texts.iter().map(|one| one.to_string()).collect();
        let words = speech::plain_words(&texts.join(" "));
        let voice = ServiceVoice::own();
        let goes_on = of_own(&state, user.id, what, voice, &texts, &words).await?;
        if let Ok(read) = goes_on {
            return Ok(read);
        }
    }
    let texts: Vec<&str> = texts.iter().map(|one| one.as_str()).collect();
    Ok(Json(json!({ "texts": texts })))
}

/// The voices of a service, if the caller may use it.
pub async fn voices(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let rule = rule_here(&state, user.id).await?;
    let open = counts::usable(&state.pool, &rule, id).await?;
    let open = open.ok_or(ApiError::NotFound)?;
    state.activity_limit.speak(user.id, Instant::now())?;
    let list = state.voices.voices(&open, &state.sealer).await?;
    Ok(Json(json!(*list.map_err(in_trouble)?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Told {
    service: Uuid,
    told: Uuid,
}

/// The caller has read where their text goes, and wants it. If that is another place by now,
/// they are told of that one.
pub async fn confirm(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(Told { service, told }): ApiJson<Told>,
) -> Result<Json<Value>, ApiError> {
    let context = "cannot save what a user has confirmed";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let telling: Option<Telling> = counts::confirm(&mut tx, user.id, service, told)
        .await?
        .err();
    tx.commit().await.context(context)?;
    Ok(Json(json!({ "telling": telling })))
}

/// Has a sentence of ours spoken, to hear how a voice sounds.
pub async fn try_out(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(wanted): ApiJson<ServiceVoice>,
) -> Result<Json<Value>, ApiError> {
    if !is_voice(&wanted.voice) {
        return Err(ApiError::Invalid("there is no such voice".into()));
    }
    state.activity_limit.speak(user.id, Instant::now())?;
    may_read(&state, user.id).await?;
    let rule = rule_here(&state, user.id).await?;
    let open = counts::usable(&state.pool, &rule, wanted.service).await?;
    let open = open.ok_or(ApiError::NotFound)?;
    let told = counts::confirmed(&state.pool, user.id).await?;
    if !open.is_own() && !told.contains(&open.service.told) {
        return Ok(not_told(&open.service.telling()));
    }
    let voices = &state.voices;
    let has = voices.has(&open, &state.sealer, &wanted.voice);
    if !has.await?.map_err(in_trouble)? {
        return Err(ApiError::Invalid("there is no such voice".into()));
    }
    let what = What::Answer(None);
    Ok(of_service(
        &state,
        user.id,
        what,
        wanted,
        &open.service.name,
        &[TRIED.into()],
    ))
}
