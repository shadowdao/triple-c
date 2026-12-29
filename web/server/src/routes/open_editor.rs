//! The editor of a system for its owner: how it is, opening and ending it. See
//! [`crate::editor`].

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::extract::{ApiJson, Id};
use super::terminals::{authorize, record, see_through};
use crate::activity::{Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::editor::on_system::{self, How, Opened};
use crate::editor::pinned::{Release, RELEASES};
use crate::editor::{self, FORBIDDEN};
use crate::error::ApiError;
use crate::hosts::PortsDomain;
use crate::injection::{self, Choice};
use crate::ports;
use crate::settings;
use crate::ssh_keys;
use crate::systems::{self, System, SystemId};
use crate::terminals::Kind;
use crate::{git_access, machines, pages, AppState};

const NEWEST: &Release = &RELEASES[0];
const NOT_SET_UP: &str = "the editor needs addresses for web ports, which an admin has to set up";

const HELD: &str =
    "something of the editor still runs on the system, but nobody can say what: wait a \
                    few minutes, or stop and start the system";

/// Without it there is no address for an editor either.
fn domain(state: &AppState) -> Result<&PortsDomain, ApiError> {
    let domain = state.config.ports_domain.as_ref();
    domain.ok_or_else(|| ApiError::Conflict(NOT_SET_UP.into()))
}

/// How it is on the system, and whether the user may have it. Who may not is told so without
/// asking the system, unless there was one before.
pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let is_set_up = state.config.ports_domain.is_some();
    let levels = settings::find(&state.pool, Some(user.id), Some(system.id)).await?;
    let reason = match ports::why_off(&levels.effective().web_ports) {
        _ if !is_set_up => Some(NOT_SET_UP),
        None if !editor::is_allowed(&state.pool, user.id).await? => Some(FORBIDDEN),
        reason => reason,
    };
    let mut answer = json!({
        "system": system.name,
        "set_up": is_set_up,
        "allowed": reason.is_none(),
        "reason": reason,
    });
    let open = ports::of_editor(&state.pool, &user, system.id).await?;
    let look = async || {
        let agent = state.hub.agent(system.id)?;
        let look = on_system::look(&agent, NEWEST, &state.config.editor_url).await?;
        Ok::<_, ApiError>(look)
    };
    if reason.is_some() {
        // One that was opened before can still run, and be ended.
        if is_set_up && open.is_some() {
            if let Ok(look) = look().await {
                answer["editor"] = json!({ "state": look.state });
            }
        }
        return Ok(Json(answer));
    }
    let look = look().await?;
    answer["editor"] = json!(look);
    answer["editor"]["size"] = NEWEST.amd64.size.into();
    answer["address"] = match (&state.config.ports_domain, open) {
        (Some(domain), Some(open)) => domain.origin(&open.name).into(),
        _ => Value::Null,
    };
    Ok(Json(answer))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Wanted {
    /// Whether Claude's extension is to be installed too. Not while the editor runs.
    extension: bool,
    /// Whether an editor that is there and does not answer is to be ended first, with the
    /// programs in its terminals. Nothing else here ends one.
    end_first: bool,
    /// Whether it is to be installed anew, though it is there.
    install_again: bool,
}

/// Sees to it that it runs and has an address. It may only begin to be installed: the page
/// then asks how it is. What it is given is what a shell in a new terminal is, and if it runs
/// already it keeps what it has.
pub async fn open(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(wanted): ApiJson<Wanted>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let how = How {
        extension: wanted.extension,
        end_first: wanted.end_first,
        install_again: wanted.install_again,
    };
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let domain = domain(&state)?.clone();
    // Until it is ready its disk is new, and may be destroyed.
    let machine = machines::find(&state.pool, system.id).await?;
    if machine.is_some_and(|machine| !machine.data_ready) {
        return Err(ApiError::Conflict("the system is not ready yet".into()));
    }
    state.activity_limit.change(user.id, Instant::now())?;
    let agent = state.hub.agent(system.id)?;
    see_through(async move {
        let context = "cannot open the editor";
        let mut tx = state.pool.begin().await.context(context)?;
        let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
        let system = systems::find(&mut *tx, &user, system.id).await?;
        let (open, _) = ports::open_editor(&mut tx, &user, system.id).await?;
        tx.commit().await.context(context)?;

        let given = injection::for_terminal(
            &state,
            system.owner_id,
            system.id,
            Kind::Bash,
            Choice::OfSystem,
            None,
            Utc::now(),
        );
        let mut given = given.await?;
        // A terminal that opens writes the same files.
        let turn = state.terminals.turn(system.id).await;
        let git_problem = git_access::sync(&agent, &given.git).await?;
        let ssh_key_problem = ssh_keys::on_system::sync(&agent, &given.ssh_keys).await?;
        drop(turn);
        let settings_problem = given.settings.put(&agent, &mut given.env).await?;
        pages::put(&agent).await;
        let from = &state.config.editor_url;
        let opened = on_system::open(&agent, NEWEST, from, how, &given.env).await;
        let backend_problem = given.backend_problem;
        drop(given);
        let entry = entry(
            user.into(),
            "open_editor",
            &system,
            matches!(opened, Ok(Some(_))),
        );
        if let Err(error) = record(&state, entry).await {
            tracing::error!("an editor opened on system {} is not recorded", system.id.0);
            // The log must know of every one that somebody has started. One that was there
            // before is in it, and somebody may work in it.
            if matches!(opened, Ok(Some(Opened::Begun))) {
                let _ = on_system::stop(&agent, NEWEST, from).await;
            }
            return Err(error);
        }
        if opened?.is_none() {
            return Err(ApiError::Conflict(HELD.into()));
        }
        let answer = json!({
            "address": domain.origin(&open.name),
            "git_problem": git_problem,
            "ssh_key_problem": ssh_key_problem,
            "backend_problem": backend_problem,
            "settings_problem": settings_problem,
        });
        Ok((StatusCode::ACCEPTED, Json(answer)))
    })
    .await
}

/// Ends it with all that runs in its terminals, or its installation. Also for who may not have
/// it any more.
pub async fn stop(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?.id;
    state.activity_limit.change(user.id, Instant::now())?;
    let agent = state.hub.agent(system)?;
    see_through(async move {
        let (actor, system) = authorize(&state, &user, system).await?;
        let stopped = on_system::stop(&agent, NEWEST, &state.config.editor_url).await;
        let entry = entry(actor, "stop_editor", &system, stopped.is_ok());
        if let Err(error) = record(&state, entry).await {
            tracing::error!("the end of an editor on {} is not recorded", system.id.0);
            return Err(error);
        }
        stopped?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

fn entry(actor: Actor, action: &'static str, system: &System, is_done: bool) -> Entry {
    Entry {
        actor,
        action,
        target: Some(system.target()),
        result: if is_done {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
        detail: json!({}),
    }
}
