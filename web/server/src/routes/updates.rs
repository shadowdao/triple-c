//! What owners see of the updates of their systems, and "Update now". The rules are in
//! [`crate::updates`].

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::commit_then;
use super::extract::Id;
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::machines::{self, update};
use crate::systems::{self, System, SystemId};
use crate::updates::facts::{Facts, Packages};
use crate::updates::in_use::Work;
use crate::updates::window::Turn;
use crate::updates::{self, door, due, rules, Known, Why};
use crate::AppState;

/// Of a system of the user's own.
pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    Ok(Json(of(&state, &system).await?))
}

/// What the owner is told of the updates of `system`. Nothing for one that somebody
/// connected by hand, which is theirs to update.
pub(super) async fn of(state: &AppState, of: &System) -> Result<Value, ApiError> {
    let system = of.id;
    let Some(machine) = machines::find(&state.pool, system).await? else {
        return Ok(Value::Null);
    };
    if !machine.kind.can().updates {
        return Ok(Value::Null);
    }
    // The job first: one that ends in between has then left its result.
    let job = jobs::unfinished(&state.pool, system).await?;
    let job = job.filter(|job| job.kind == JobKind::Update);
    let known = updates::known(&state.pool, system).await?;
    let mut shown = described(known.as_ref(), Utc::now());
    shown["job"] = job.as_ref().map(update::progress).into();
    let told = known.as_ref();
    let told = told.and_then(|known| Turn::of(known.last_turn_from, known.last_turn_until));
    let now = updates::now(&state.pool).await?;
    let pause = known.as_ref().and_then(|known| known.pause(now));
    let put_off_since = known.and_then(|known| known.put_off_since);
    let rule = rules::of(&state.pool, &[of.owner_id]).await?;
    let stopped = updates::windows_stopped_for(&state.pool, machine.platform, of.owner_id).await?;
    shown["windows_stopped_for"] = json!(stopped);
    shown["at_start"] = json!(door::is_on(&state.pool).await?);
    for unknown in ["next_window", "window_from", "put_off", "pause"] {
        shown[unknown] = Value::Null;
    }
    // Nothing is installed by itself, so nothing is put off either.
    let Some(rule) = rule.get(&of.owner_id) else {
        return Ok(shown);
    };
    let next = due::next_turn(&state.pool, rule, pause, now).await?;
    shown["pause"] = json!(pause);
    shown["next_window"] = json!(next.map(|turn| turn.starts_at.to_rfc3339()));
    shown["window_from"] = json!(rule.from);
    shown["put_off"] = match put_off_since {
        None => Value::Null,
        Some(since) => {
            let last = due::last_turn(&state.pool, rule, since, told, now).await?;
            let work = state.at_work.get(system);
            let work = work.iter().flat_map(|(_, work)| work);
            json!({
                "since": since.to_rfc3339(),
                // Then it is installed whatever runs.
                "latest": last.starts_at.to_rfc3339(),
                "is_soon": last.starts_at - now <= due::SOON,
                "because": work.map(Work::sentence).collect::<Vec<_>>(),
            })
        }
    };
    Ok(shown)
}

/// All that the page needs, without a word that a system could have made up.
pub(super) fn described(known: Option<&Known>, now: DateTime<Utc>) -> Value {
    let time = |at: Option<DateTime<Utc>>| at.map(|at| at.to_rfc3339());
    let facts = known.and_then(|known| known.facts.as_deref());
    let sum = |of: fn(&Packages) -> Option<u32>| facts.and_then(|facts| facts.sum(of));
    let stayed = facts.and_then(|facts| facts.stayed);
    let is_held_up = facts.is_some_and(|facts| facts.is_held_up(now));
    let is_up_to_date = facts.and_then(|facts| facts.is_up_to_date(now));
    json!({
        "is_up_to_date": is_up_to_date.map(|is_so| is_so && !is_held_up),
        // Nothing can be installed, and yet it has not all.
        "is_held_up": is_held_up,
        "waiting": sum(|place| place.waiting),
        "security": sum(|place| place.security),
        "kept_back": sum(|place| place.kept_back),
        "held": sum(|place| place.held),
        "needs_restart": facts.and_then(|facts| facts.old_runs),
        "is_downloaded": facts.is_some_and(|facts| facts.is_prepared(now)),
        "facts": facts.map(facts_of),
        "checked_at": known.and_then(|known| time(known.checked_at)),
        "updated_at": known.and_then(|known| time(known.updated_at)),
        "failure": known.and_then(|known| known.failure).map(|failure| json!({
            "kind": failure,
            "text": failure.with_number(stayed),
            "at": known.and_then(|known| time(known.failed_at)),
        })),
        "terminals_ended": known.and_then(|known| known.terminals_ended),
    })
}

/// For whoever wants to know it exactly. Versions are in a small alphabet, see
/// [`crate::updates::facts`].
fn facts_of(facts: &Facts) -> Value {
    let place = |place: &Packages| {
        json!({
            "release": place.release,
            "waiting": place.waiting,
            "security": place.security,
            "kept_back": place.kept_back,
            "held": place.held,
            "lists_at": place.lists_at.map(|at| at.to_rfc3339()),
        })
    };
    json!({
        "vm": facts.vm.as_ref().map(|vm| {
            let mut shown = place(&vm.state);
            shown["kernel"] = json!(vm.kernel);
            shown["kernel_new"] = json!(vm.kernel_new);
            shown["kernel_failed"] = json!(vm.kernel_failed);
            shown["docker"] = json!(vm.docker);
            shown["docker_ce"] = json!(vm.docker_ce);
            shown
        }),
        "workspace": facts.workspace.as_ref().map(|workspace| {
            let mut shown = place(&workspace.state);
            shown["claude"] = json!(workspace.claude);
            shown
        }),
        "still_old": facts.still_old,
        "free_mib": facts.free_mib,
        "boot_free_mib": facts.boot_free_mib,
    })
}

/// **All terminals of the system end**, and it may start anew. Answers before that is done,
/// and the job says what is in the way, such as that the system is not connected.
pub async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot update a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    let job = updates::ask_update(&mut tx, &system, Why::Asked, actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "update_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context(context)?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "job": job.0 }))))
}
