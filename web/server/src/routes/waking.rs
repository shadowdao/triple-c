//! Waking the computer of a backend, for a page that is about to start Claude with it: see
//! [`crate::wake`].
//!
//! Each request is one look, and one packet if nobody answers. The page asks until somebody
//! does. So nothing goes on once it is closed, and what has changed meanwhile counts at once.
//! Nobody can say here what is woken, only whose turn it is: the address is the saved one.

use std::time::Instant;

use axum::extract::State;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::extract::{ApiJson, Id};
use super::limit::Waking;
use super::{backends as entries, terminals};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::injection::Choice;
use crate::systems::{self, SystemId};
use crate::wake::{self, Look, NotSent};
use crate::{backends, injection, AppState};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// As for a new terminal: the system's if absent.
    #[serde(default)]
    backend: Choice,
}

/// What `state` says: `answers`, `silent` (and now a packet is on its way, unless `problem`
/// says otherwise), `unknown` if the system cannot tell, or `none` if there is nothing to wake.
/// A page waits only for one that is silent. Why else a terminal does not start, that says.
pub async fn wake(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(wanted): ApiJson<Wanted>,
) -> Result<Json<Value>, ApiError> {
    let said = |state: &str, problem: Option<&str>| {
        Ok(Json(json!({ "state": state, "problem": problem })))
    };
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    state.activity_limit.wake(user.id, Instant::now())?;
    let Some(socket) = &state.config.wake_socket else {
        return said("none", None);
    };
    let chosen =
        injection::chosen_backend(&state, system.owner_id, system.id, wanted.backend).await?;
    let Some(chosen) = chosen else {
        return said("none", None);
    };
    // Whoever may use it now may wake it.
    let usable = backends::usable_by(&state.pool, system.owner_id, Utc::now(), Some(chosen));
    let usable = usable.await?.pop();
    let backend = usable.map(|usable| usable.backend);
    let Some((backend, mac)) = backend.and_then(|one| one.mac().map(|mac| (one, mac))) else {
        return said("none", None);
    };
    let agent = state.hub.agent(system.id)?;
    match wake::look(&agent, &backend.address).await? {
        Look::Answers => return said("answers", None),
        Look::Unknown => return said("unknown", None),
        Look::Silent => {}
    }
    match wake::send(socket, mac).await {
        Ok(()) => {}
        // Others have it send enough, and the page asks again.
        Err(NotSent::Busy) => return said("silent", None),
        Err(NotSent::NoHelper) => {
            let problem = "the part of Triple-C that wakes computers does not answer: an admin \
                           must look at it";
            return said("silent", Some(problem));
        }
        Err(NotSent::Failed) => {
            let problem = "the wake-up signal could not be sent: an admin must look at the \
                           network of Triple-C";
            return said("silent", Some(problem));
        }
    }
    let waking = Waking {
        user: user.id,
        backend: backend.id,
    };
    if state.activity_limit.is_first_waking(waking, Instant::now()) {
        let detail = json!({ "system": system.name, "address": backend.address });
        let entry = entries::entry(user.into(), "wake_backend", &backend, detail);
        terminals::record(&state, entry).await?;
    }
    said("silent", None)
}
