//! Emergencies: what those concerned are told, and what admins do about them. The rules are
//! in [`crate::updates::emergency`].

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Context;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::types::Json as Stored;
use uuid::Uuid;

use super::extract::{ApiJson, Id};
use crate::activity::{self, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::machines::update;
use crate::systems::{self, SystemId};
use crate::updates::emergency::{self, target};
use crate::updates::facts::Facts;
use crate::updates::Failure;
use crate::users;
use crate::AppState;

/// So many characters may the text for people have.
const LONGEST: usize = 500;
/// So many systems can be named.
const MOST_NAMED: usize = 500;
/// From when on it can begin, in minutes.
const NOTICE: std::ops::RangeInclusive<i64> = 5..=1440;
/// So many that are over are shown to admins.
const OVER: i64 = 5;

#[derive(sqlx::FromRow)]
struct One {
    id: Uuid,
    reason: String,
    for_all: bool,
    created_label: String,
    created_at: DateTime<Utc>,
    starts_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    has_begun: bool,
}

/// What is so of one in a system that it concerns.
#[derive(sqlx::FromRow)]
struct Concerned {
    emergency: Uuid,
    system: SystemId,
    name: String,
    owner_id: Uuid,
    subject: String,
    email: Option<String>,
    display_name: Option<String>,
    is_off: bool,
    /// It has no disk yet, or gets another one.
    is_being_made: bool,
    /// Going back to a snapshot was cut off. No update begins before that is done again.
    is_half_way_back: bool,
    done_at: Option<DateTime<Utc>>,
    let_in_at: Option<DateTime<Utc>>,
    /// Of its last update, since this was declared.
    failure: Option<Failure>,
    facts: Option<Stored<Facts>>,
}

impl Concerned {
    fn state(&self, state: &AppState, has_begun: bool, is_updating: bool) -> &'static str {
        if self.done_at.is_some() {
            "done"
        } else if self.is_being_made {
            "being_made"
        } else if is_updating {
            "updating"
        } else if self.let_in_at.is_some() {
            "let_in"
        } else if self.is_half_way_back {
            "half_way_back"
        } else if self.is_off {
            "off"
        } else if !state.hub.is_connected(self.system) {
            "not_connected"
        } else if has_begun {
            "locked"
        } else {
            "waits"
        }
    }
}

/// Those that go on, and what is so in the systems that they concern: of `owner`, or of
/// everybody.
async fn open(
    state: &AppState,
    owner: Option<Uuid>,
) -> Result<Vec<(One, Vec<(Concerned, &'static str)>)>, ApiError> {
    let context = "cannot list the emergencies";
    let all: Vec<One> = sqlx::query_as(
        "SELECT id, reason, for_all, created_label, created_at, starts_at, ended_at,
                starts_at <= clock_timestamp() AS has_begun
         FROM emergencies WHERE ended_at IS NULL ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await
    .context(context)?;
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let concerned: Vec<Concerned> = sqlx::query_as(
        "SELECT e.emergency_id AS emergency, s.id AS system, s.name, s.owner_id,
                o.subject, o.email, o.display_name,
                m.power IS NOT DISTINCT FROM 'stopped' AS is_off, e.done_at, e.let_in_at,
                e.is_being_made, m.restore_unfinished AS is_half_way_back, u.facts,
                CASE WHEN u.failed_at >= e.created_at THEN u.failure END AS failure
         FROM open_emergencies e JOIN systems s ON s.id = e.system_id
             JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
             LEFT JOIN system_updates u ON u.system_id = s.id
         WHERE $1::uuid IS NULL OR s.owner_id = $1 ORDER BY s.name, s.id",
    )
    .bind(owner)
    .fetch_all(&state.pool)
    .await
    .context(context)?;
    let ids: Vec<SystemId> = concerned.iter().map(|one| one.system).collect();
    let jobs = jobs::unfinished_of(&state.pool, &ids).await?;
    let mut of: HashMap<Uuid, Vec<Concerned>> = HashMap::new();
    for one in concerned {
        of.entry(one.emergency).or_default().push(one);
    }
    let with = all.into_iter().map(|one| {
        let systems = of.remove(&one.id).unwrap_or_default();
        let systems = systems.into_iter().map(|system| {
            let job = jobs.get(&system.system);
            let is_updating = job
                .is_some_and(|job| job.kind == JobKind::Update || update::comes_before_set_up(job));
            let now = system.state(state, one.has_begun, is_updating);
            (system, now)
        });
        let systems = systems.collect();
        (one, systems)
    });
    Ok(with.collect())
}

/// What concerns the caller's own systems. Every page asks for it.
pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let all = open(&state, Some(user.id)).await?;
    let mine = all.iter().filter(|(_, systems)| !systems.is_empty());
    let shown = mine.map(|(one, systems)| {
        let systems = systems.iter().map(
            |(system, now)| json!({ "id": system.system.0, "name": system.name, "state": now }),
        );
        json!({
            "id": one.id,
            "reason": one.reason,
            "starts_at": one.starts_at.to_rfc3339(),
            "has_begun": one.has_begun,
            "systems": systems.collect::<Vec<_>>(),
        })
    });
    Ok(Json(shown.collect()))
}

/// All that go on, with each system, and the last ones that are over.
pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let about = |one: &One| {
        json!({
            "id": one.id,
            "reason": one.reason,
            "for_all": one.for_all,
            "by": one.created_label,
            "created_at": one.created_at.to_rfc3339(),
            "starts_at": one.starts_at.to_rfc3339(),
            "has_begun": one.has_begun,
            "ended_at": one.ended_at.map(|at| at.to_rfc3339()),
        })
    };
    let now = Utc::now();
    let mut shown = Vec::new();
    for (one, systems) in open(&state, None).await? {
        let mut counts: HashMap<&str, u32> = HashMap::new();
        let each = systems.into_iter().map(|(system, is)| {
            *counts.entry(is).or_default() += 1;
            let owner = users::label(system.email, system.display_name, system.subject);
            json!({
                "id": system.system.0,
                "name": system.name,
                "owner": { "id": system.owner_id, "label": owner },
                "state": is,
                "failure": system.failure.map(Failure::sentence),
                // Then nothing fails, and it is not done all the same.
                "is_held_up": !system.is_being_made
                    && system.facts.is_some_and(|facts| facts.is_held_up(now)),
            })
        });
        let each: Vec<Value> = each.collect();
        let mut one = about(&one);
        one["systems"] = each.into();
        one["counts"] = json!(counts);
        shown.push(one);
    }
    let over: Vec<One> = sqlx::query_as(
        "SELECT id, reason, for_all, created_label, created_at, starts_at, ended_at,
                starts_at <= ended_at AS has_begun
         FROM emergencies WHERE ended_at IS NOT NULL ORDER BY ended_at DESC LIMIT $1",
    )
    .bind(OVER)
    .fetch_all(&state.pool)
    .await
    .context("cannot list the emergencies")?;
    let over: Vec<Value> = over.iter().map(about).collect();
    let mut all = json!({ "open": shown, "over": over });
    // So that no admin thinks that these are covered.
    let left_out = emergency::left_out(&state.pool).await?;
    if left_out > 0 {
        all["left_out"] = left_out.into();
    }
    Ok(Json(all))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    /// For people to read.
    reason: String,
    /// `null` for everybody.
    #[serde(deserialize_with = "Option::deserialize")]
    systems: Option<Vec<Uuid>>,
    /// In so many minutes it begins.
    notice_minutes: i64,
}

/// From then on people are told, and after the notice nobody gets in before the updates are
/// there.
pub async fn declare(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let invalid = |text: &str| ApiError::Invalid(text.into());
    let reason = new.reason.trim();
    if reason.is_empty() || reason.chars().count() > LONGEST {
        return Err(invalid("reason must have 1 to 500 characters"));
    }
    if reason.chars().any(char::is_control) {
        return Err(invalid("reason must be one line of text"));
    }
    if !NOTICE.contains(&new.notice_minutes) {
        return Err(invalid("notice_minutes must be from 5 to 1440"));
    }
    let named = new.systems.map(|mut named| {
        named.sort();
        named.dedup();
        named.into_iter().map(SystemId).collect::<Vec<_>>()
    });
    if let Some(named) = &named {
        if named.is_empty() || named.len() > MOST_NAMED {
            return Err(invalid(
                "systems must name 1 to 500 systems, or be null for all",
            ));
        }
    }
    let context = "cannot declare an emergency";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    if emergency::open_count(&mut *tx).await? >= emergency::MOST {
        return Err(ApiError::Conflict(
            "ten emergencies go on already; end one of them first".into(),
        ));
    }
    if let Some(named) = &named {
        if !emergency::can_concern(&mut *tx, named).await? {
            return Err(ApiError::Conflict(
                "one of these systems is not there any more, or is not updated by this service; \
                 load the list again"
                    .into(),
            ));
        }
    }
    let actor = admin.into();
    let notice = TimeDelta::minutes(new.notice_minutes);
    let id = emergency::declare(&mut tx, reason, named.as_deref(), notice, &actor).await?;
    let entry = Entry {
        actor,
        action: "declare_emergency",
        target: Some(target(id, reason)),
        result: Outcome::Ok,
        detail: json!({
            "systems": named.as_ref().map(Vec::len),
            "notice_minutes": new.notice_minutes,
        }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    state.wake_doors.notify_one();
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

/// People get in again everywhere. What is being installed is finished first.
pub async fn end(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot end an emergency";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let reason = emergency::reason(&mut *tx, id).await?;
    let reason = reason.ok_or(ApiError::NotFound)?;
    // Somebody else was faster, or it was done everywhere.
    if !emergency::end(&mut tx, id).await? {
        return Ok(StatusCode::NO_CONTENT);
    }
    let entry = Entry {
        actor: admin.into(),
        action: "end_emergency",
        target: Some(target(id, &reason)),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    state.wake_doors.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

/// People get into this one system without the updates, while this emergency goes on.
pub async fn let_in(
    State(state): State<AppState>,
    admin: CurrentUser,
    both: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path((id, system)) = both.map_err(|_| ApiError::NotFound)?;
    let context = "cannot let people into a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(system)).await?;
    let reason = emergency::reason(&mut *tx, id).await?;
    let reason = reason.ok_or(ApiError::NotFound)?;
    if !emergency::let_in(&mut tx, id, system.id).await? {
        return Err(ApiError::Conflict(
            "this emergency is over, or not to do in this system any more".into(),
        ));
    }
    let entry = Entry {
        actor: admin.into(),
        action: "let_people_in",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "emergency": reason }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    state.wake_doors.notify_one();
    Ok(StatusCode::NO_CONTENT)
}
