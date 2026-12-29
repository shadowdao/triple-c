//! What admins see of the updates of all systems, and do about them. Numbers, versions and
//! "in use", and never what somebody has installed, or who works on what.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{ApiJson, Id};
use super::updates::described;
use super::{commit_then, update_window};
use crate::activity::{self, Actor, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::machines::{self, update};
use crate::systems::{self, SystemId};
use crate::updates::due::{self, Pause};
use crate::updates::window::Rule;
use crate::updates::{self, emergency, in_use, rules, Known, Why, MOST_LOST_OF_ONE};
use crate::AppState;

/// For how long it is told that a system had no turn: a window is often each night.
const NO_TURN: TimeDelta = TimeDelta::hours(48);

const IN_USE: &str = "somebody works on this system, or nobody can say whether that is so; it was \
                      not updated";

#[derive(sqlx::FromRow)]
struct Row {
    system: SystemId,
    platform: Uuid,
    is_image_old: bool,
    /// `None` if it is from before this was noted.
    is_template_old: Option<bool>,
    no_turn_at: Option<DateTime<Utc>>,
    /// `None` if nothing is known of it.
    is_lost: Option<bool>,
    #[sqlx(flatten)]
    known: Known,
}

#[derive(sqlx::FromRow)]
struct Platform {
    id: Uuid,
    name: String,
    updates_stopped_at: Option<DateTime<Utc>>,
}

/// Nobody is asked for this: it is what is saved. A system that somebody connected by hand
/// is theirs to update, and is not in it. Nor is one on a platform where this service does not
/// update systems; how many those are is said.
pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let context = "cannot list the updates of all systems";
    let systems = systems::list_all(&state.pool).await?;
    let ids: Vec<SystemId> = systems.iter().map(|system| system.id).collect();
    // The jobs first: one that ends in between has then left its result.
    let jobs = jobs::unfinished_of(&state.pool, &ids).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT m.system_id AS system, m.platform_id AS platform, m.image <> p.image AS is_image_old,
                m.template_vmid <> p.template_vmid AS is_template_old, u.no_turn_at,
                u.facts, u.checked_at, u.updated_at, u.failure, u.failed_at, u.paused_by,
                u.paused_at, u.terminals_ended,
                u.put_off_since, u.last_turn_from, u.last_turn_until, u.lost_at IS NOT NULL AS is_lost
         FROM machines m JOIN platforms p ON p.id = m.platform_id AND p.kind = 'proxmox'
             LEFT JOIN system_updates u ON u.system_id = m.system_id",
    )
    .fetch_all(&state.pool)
    .await
    .context(context)?;
    let platforms: Vec<Platform> = sqlx::query_as(
        "SELECT id, name, updates_stopped_at FROM platforms
         WHERE kind = 'proxmox' ORDER BY name, id",
    )
    .fetch_all(&state.pool)
    .await
    .context(context)?;
    // `None` if nothing is installed by itself.
    let everybody = rules::everybody(&state.pool).await?;
    let now = updates::now(&state.pool).await?;

    let owners: Vec<Uuid> = systems.iter().map(|system| system.owner_id).collect();
    let mut next = Next::default();
    let rules = rules::of(&state.pool, &owners).await?;
    let mut rows: HashMap<SystemId, Row> = rows.into_iter().map(|row| (row.system, row)).collect();
    let mut no_turn: HashMap<Uuid, u32> = HashMap::new();
    let mut lost: HashMap<Uuid, HashMap<Uuid, (String, i64)>> = HashMap::new();
    let mut shown = Vec::new();
    for system in systems {
        let id = system.id;
        let Some(row) = rows.remove(&id) else {
            continue;
        };
        if row.no_turn_at.is_some_and(|at| now - at < NO_TURN) {
            *no_turn.entry(row.platform).or_default() += 1;
        }
        if row.is_lost == Some(true) {
            let of = lost.entry(row.platform).or_default();
            let label = || (system.owner_label(), 0);
            of.entry(system.owner_id).or_insert_with(label).1 += 1;
        }
        let pause = row.known.pause(now);
        let next = match rules.get(&system.owner_id) {
            Some(rule) => next.of(&state, rule, pause, now).await?,
            None => None,
        };
        let job = jobs.get(&id);
        let job = job.filter(|job| job.kind == JobKind::Update);
        let time = |at: Option<DateTime<Utc>>| at.map(|at| at.to_rfc3339());
        let mut one = described(Some(&row.known), now);
        for (name, value) in [
            ("id", json!(id.0)),
            ("name", json!(system.name)),
            (
                "owner",
                json!({ "id": system.owner_id, "label": system.owner_label() }),
            ),
            ("platform", json!(row.platform)),
            ("is_connected", json!(state.hub.is_connected(id))),
            ("shut", json!(state.hub.shut(id))),
            ("is_image_old", json!(row.is_image_old)),
            ("is_template_old", json!(row.is_template_old)),
            ("put_off_since", json!(time(row.known.put_off_since))),
            // Only that somebody works, and not who or on what.
            ("was_in_use", json!(state.at_work.get(id).is_some())),
            ("next_window", json!(time(next))),
            // Of a window. Without one nothing is installed by itself anyway.
            ("pause", json!(pause.filter(|_| next.is_some()))),
            ("job", json!(job.map(update::progress))),
        ] {
            one[name] = value;
        }
        shown.push(one);
    }
    let platforms = platforms.into_iter().map(|platform| {
        let lost = lost.get(&platform.id).into_iter().flatten();
        let lost = lost.filter(|(_, (_, count))| *count >= MOST_LOST_OF_ONE);
        let whom = lost.map(|(id, (label, _))| json!({ "id": id, "label": label }));
        let mut whom: Vec<Value> = whom.collect();
        whom.sort_by_key(|one| one["label"].to_string());
        json!({
            "id": platform.id,
            "name": platform.name,
            "stopped_at": platform.updates_stopped_at.map(|at| at.to_rfc3339()),
            // The people who have so many lost systems that nothing is installed in theirs.
            "stopped_for": whom,
            // The window was too short for so many.
            "no_turn": no_turn.get(&platform.id).unwrap_or(&0),
        })
    });
    let platforms: Vec<Value> = platforms.collect();
    let mut all = json!({
        "window": everybody.as_ref().map(|all| update_window::shown(&all.window)),
        "enforced": everybody.as_ref().is_some_and(|all| all.enforced),
        "at_start": everybody.is_some_and(|all| all.at_start),
        "platforms": platforms,
        "sums": sums(&shown),
        "systems": shown,
    });
    // Those of the platforms that this service does not update: their admins see to that.
    let left_out = emergency::left_out(&state.pool).await?;
    if left_out > 0 {
        all["left_out"] = left_out.into();
    }
    Ok(Json(all))
}

/// A system can count for several of them.
fn sums(systems: &[Value]) -> Value {
    let count = |is_so: fn(&Value) -> bool| systems.iter().filter(|one| is_so(one)).count();
    json!({
        "all": systems.len(),
        "up_to_date": count(|one| one["is_up_to_date"] == true),
        "waiting": count(|one| one["waiting"].as_u64() > Some(0)),
        "held_up": count(|one| one["is_held_up"] == true),
        "needs_restart": count(|one| one["needs_restart"] == true),
        "needs_rebuild": count(|one| one["is_image_old"] == true || one["is_template_old"] == true),
        "not_known": count(|one| one["is_up_to_date"].is_null()),
    })
}

/// When the next window of each rule begins. Most people have the same.
#[derive(Default)]
struct Next(Vec<(Rule, Option<Pause>, Option<DateTime<Utc>>)>);

impl Next {
    async fn of(
        &mut self,
        state: &AppState,
        rule: &Rule,
        pause: Option<Pause>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<DateTime<Utc>>> {
        let mut known = self.0.iter();
        if let Some((.., next)) = known.find(|(known, its, _)| known == rule && *its == pause) {
            return Ok(*next);
        }
        let next = due::next_turn(&state.pool, rule, pause, now).await?;
        let next = next.map(|turn| turn.starts_at);
        self.0.push((rule.clone(), pause, next));
        Ok(next)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Now {
    /// Whoever works loses what is open.
    even_if_in_use: bool,
}

/// Acts like a window. Whether somebody works is asked first, and by the job again, but not in
/// an emergency that has begun.
pub async fn update_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(Now { even_if_in_use }): ApiJson<Now>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id = SystemId(id);
    // Before the system has to work for it.
    state.activity_limit.change(admin.id, Instant::now())?;
    // One that is not connected or is not ours is refused below, or by its job.
    let is_ours = machines::find(&state.pool, id).await?.is_some();
    let may_wait = !even_if_in_use && !emergency::is_locked(&state.pool, id).await?;
    if may_wait && is_ours && state.hub.is_connected(id) {
        let work = in_use::look(&state, id).await?;
        let is_in_use = !work.is_empty();
        state.at_work.note(id, work);
        if is_in_use {
            return Err(ApiError::Conflict(IN_USE.into()));
        }
    }
    let context = "cannot update a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, id).await?;
    let actor = Actor::from(admin);
    let why = Why::Admin { even_if_in_use };
    let job = updates::ask_update(&mut tx, &system, why, actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "update_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "even_if_in_use": even_if_in_use }),
    };
    activity::record(&mut tx, entry).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context(context)?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "job": job.0 }))))
}

/// After too many systems of a platform did not come back.
pub async fn go_on(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot let the updates of a platform go on";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let name = updates::let_go_on(&mut tx, id).await?;
    let name = name.ok_or(ApiError::NotFound)?;
    let entry = Entry {
        actor: admin.into(),
        action: "let_updates_go_on",
        target: Some(Target {
            kind: "platform",
            id: Some(id),
            label: name,
        }),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
