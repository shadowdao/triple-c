//! Voice services, for admins. A key is only ever received: no response, error or activity
//! entry holds one.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::extract::{name, present, ApiJson, Id, Seen};
use super::systems::check_version;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::backends::KeyChange;
use crate::error::ApiError;
use crate::voice::services::{self, Fields, Kind, Open, Service};
use crate::voice::{counts, own};
use crate::{users, AppState};

/// What a service is tried with.
const TRIED: &str = "This voice service works.";

pub(super) fn shown(service: &Service) -> Value {
    let mut shown = json!(service.fields());
    shown["id"] = json!(service.id);
    shown["has_key"] = service.has_key.into();
    shown["version"] = service.version.to_string().into();
    shown
}

/// All of it but the key, which nobody can read back.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    kind: Kind,
    name: String,
    region: String,
    model: String,
    no_logging: bool,
    /// Of Amazon Polly alone.
    role_arn: Option<String>,
    /// Needed for a new one, but for Polly with a role. For one that is changed, it stays if
    /// this is left out, and `null` removes it.
    #[serde(default, deserialize_with = "present")]
    key: Option<Option<Zeroizing<String>>>,
    /// The one that a change was made from.
    version: Option<String>,
}

impl New {
    fn fields(&self) -> Result<Fields, ApiError> {
        let fields = Fields {
            kind: self.kind,
            name: name(&self.name)?,
            region: self.region.clone(),
            model: self.model.clone(),
            no_logging: self.no_logging,
            role_arn: self.role_arn.clone(),
        };
        fields.check()?;
        Ok(fields)
    }

    fn key(&self) -> KeyChange<'_> {
        match &self.key {
            None => KeyChange::Keep,
            Some(None) => KeyChange::Remove,
            Some(Some(key)) => KeyChange::Set(key),
        }
    }
}

pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let all = services::list(&state.pool).await?;
    Ok(Json(all.iter().map(shown).collect()))
}

pub async fn create(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot create a voice service";
    let fields = new.fields()?;
    let key = new.key.as_ref().and_then(|key| key.as_ref());
    let key = key.map(|key| key.as_str());
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let service = services::insert(&mut tx, &state.sealer, &fields, key).await?;
    let detail = json!(fields);
    activity::record(
        &mut tx,
        entry(admin, "create_voice_service", &service, detail),
    )
    .await?;
    tx.commit().await.context(context)?;
    learn(&state, service.id).await;
    Ok((StatusCode::CREATED, Json(shown(&service))))
}

/// Asks a service that is new, or another one now, for its voices, so that nobody who has
/// something read waits for them.
async fn learn(state: &AppState, id: Uuid) {
    state.voices.forget(id);
    let open = services::open(&state.pool, id).await;
    let asked = open.and_then(|open| match open {
        Some(open) => state.voices.learn(open, &state.sealer),
        None => Ok(()),
    });
    // The change is saved. It is asked again by whoever needs it.
    if let Err(error) = asked {
        tracing::warn!("cannot ask a voice service for its voices: {error:#}");
    }
}

pub async fn update(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<New>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a voice service";
    let fields = new.fields()?;
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let old = find(&state, &mut tx, &admin, id).await?;
    if let Some(given) = &new.version {
        check_version(given, &old.version.to_string())?;
    }
    if new.key.is_none() && fields == old.fields() {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id, Instant::now())?;
    services::update(&mut tx, &state.sealer, &old, &fields, &new.key()).await?;
    let detail = json!({ "old": old.fields(), "new": fields, "key_changed": new.key.is_some() });
    activity::record(&mut tx, entry(admin, "update_voice_service", &old, detail)).await?;
    tx.commit().await.context(context)?;
    learn(&state, id).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot delete a voice service";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let old = find(&state, &mut tx, &admin, id).await?;
    if let Some(given) = Seen::version(seen) {
        check_version(&given, &old.version.to_string())?;
    }
    state.activity_limit.change(admin.id, Instant::now())?;
    services::delete(&mut tx, id).await?;
    let detail = json!(old.fields());
    activity::record(&mut tx, entry(admin, "delete_voice_service", &old, detail)).await?;
    tx.commit().await.context(context)?;
    state.voices.forget(id);
    Ok(StatusCode::NO_CONTENT)
}

/// Looking for what is not there counts as a change.
async fn find(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    admin: &CurrentUser,
    id: Uuid,
) -> Result<Service, ApiError> {
    let found = services::find_for_update(tx, id).await;
    if found.is_err() {
        state.activity_limit.change(admin.id, Instant::now())?;
    }
    found
}

fn entry(admin: CurrentUser, action: &'static str, service: &Service, detail: Value) -> Entry {
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "voice_service",
            id: Some(service.id),
            label: service.name.clone(),
        }),
        result: Outcome::Ok,
        detail,
    }
}

/// Asks a service for its voices, and has the first say a short sentence of ours, which costs
/// the installation some characters and counts for nobody.
pub async fn test(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    state.activity_limit.speak(admin.id, Instant::now())?;
    let open = match id == own::ID && state.voices.own().is_some() {
        true => Some(Open::own()),
        false => services::open(&state.pool, id).await?,
    };
    let open = open.ok_or(ApiError::NotFound)?;
    let kind = open.service.kind;
    let list = state.voices.voices(&open, &state.sealer).await?;
    let list = match list {
        Ok(list) => list,
        Err(trouble) => {
            return Ok(Json(json!({
                "voices": null, "trouble": trouble.as_str(), "why": trouble.why(),
            })))
        }
    };
    let mut trouble = None;
    if let Some(voice) = list.voices.first() {
        let means = open.means(&state.sealer)?;
        let place = state.voices.place(id, admin.id).await;
        let _place = place.map_err(|_| ApiError::Busy("others have answers read; try again"))?;
        let tried = state.voices.try_out(&open, &means, &voice.id, TRIED).await;
        trouble = tried.err();
    }
    if let Some(trouble) = trouble {
        state.voices.note(kind, trouble);
    }
    Ok(Json(json!({
        "voices": list.voices.len(),
        "has_more": list.has_more,
        "trouble": trouble.map(|one| one.as_str()),
        "why": trouble.and_then(|one| one.why()),
    })))
}

/// How much everybody has had spoken this month, and nothing of what it was.
pub async fn used(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let used = counts::of_all(&state.pool, Utc::now()).await?;
    let people = users::list(&state.pool).await?;
    let people: HashMap<Uuid, String> = people.iter().map(|one| (one.id, one.label())).collect();
    let each = used.iter().map(|one| {
        json!({
            "user_id": one.user_id,
            "user": people.get(&one.user_id),
            "service_id": one.service_id,
            "service": one.service,
            "characters": one.characters,
            "requests": one.requests,
        })
    });
    Ok(Json(each.collect()))
}
