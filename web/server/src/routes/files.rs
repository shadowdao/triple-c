//! The files of a system: see [`crate::files`]. Only its owner gets here, as with terminals.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use super::extract::{ApiJson, Id};
use super::limit::Browsing;
use crate::activity::{self, Entry, Outcome};
use crate::agent::AgentClient;
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::files::{self, Listing, NewName, Problem, RawName, RawPath, Use};
use crate::settings;
use crate::systems::{self, SystemId};
use crate::AppState;

/// Without Debug, as all of these: paths and names tell what somebody works on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    path: String,
    #[serde(default)]
    from: u32,
}

/// What is in a folder. It changes nothing, and is no GET, so that the path is in no address.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Folder { path, from }): ApiJson<Folder>,
) -> Result<Json<Listing>, ApiError> {
    let agent = admit(&state, &user, SystemId(id), Use::Look).await?;
    let path = RawPath::parse(&path)?;
    Ok(Json(files::list(&agent, &path, from).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renamed {
    folder: String,
    name: String,
    /// As somebody has typed it.
    new: String,
}

pub async fn rename(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Renamed { folder, name, new }): ApiJson<Renamed>,
) -> Result<StatusCode, ApiError> {
    let agent = admit(&state, &user, SystemId(id), Use::Change).await?;
    let (folder, name) = (RawPath::parse(&folder)?, RawName::parse(&name)?);
    files::rename(&agent, &folder, &name, &NewName::parse(&new)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFolder {
    folder: String,
    /// As somebody has typed it.
    name: String,
}

pub async fn make_folder(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(NewFolder { folder, name }): ApiJson<NewFolder>,
) -> Result<StatusCode, ApiError> {
    let agent = admit(&state, &user, SystemId(id), Use::Change).await?;
    files::make_folder(&agent, &RawPath::parse(&folder)?, &NewName::parse(&name)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The way to a system for `user`, if it is theirs and the settings let them do this with its
/// files now. That they use its files is recorded once in 10 minutes, and never which.
async fn admit(
    state: &AppState,
    user: &CurrentUser,
    system: SystemId,
    wanted: Use,
) -> Result<AgentClient, ApiError> {
    // Before the database is asked anything: it is the same for everybody.
    state.activity_limit.browse(user.id, Instant::now())?;
    let context = "cannot let somebody use the files of a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, system).await?;
    let levels = settings::find(&mut *tx, Some(user.id), Some(system.id)).await?;
    if let Some(why) = files::why_not(&levels.effective().files, wanted) {
        return Err(ApiError::Refused(why.into()));
    }
    let agent = state.hub.agent(system.id).map_err(|error| match error {
        // With its code: a page offers to start the system.
        ApiError::Unavailable(_) => ApiError::File(Problem::NotConnected),
        other => other,
    })?;
    let browsing = Browsing::new(&user, system.id);
    let is_first = state.activity_limit.is_first_look(browsing, Instant::now());
    if is_first {
        let entry = Entry {
            actor: user.into(),
            action: "open_files",
            target: Some(system.target()),
            result: Outcome::Ok,
            detail: json!({}),
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)?;
    if is_first {
        state.activity_limit.browsed(browsing, Instant::now());
    }
    Ok(agent)
}
