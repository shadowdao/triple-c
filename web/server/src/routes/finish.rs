//! Finishing a sign-in that a program on a system has begun: see
//! [`crate::finishing`].

use std::time::Instant;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::extract::{ApiJson, Id};
use super::terminals::{authorize, record, see_through};
use crate::activity::{Entry, Outcome};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::finishing::{self, Address, Answer};
use crate::systems::{self, SystemId};
use crate::AppState;

/// The ports on which programs on the system listen.
pub async fn ports(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let found = finishing::listeners(&state.hub.agent(system.id)?).await?;
    let ports: Vec<u16> = found.into_keys().collect();
    Ok(Json(json!({ "ports": ports })))
}

/// Never with Debug: the address has a code in it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    address: Zeroizing<String>,
}

pub async fn finish(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Given { address }): ApiJson<Given>,
) -> Result<Json<Answer>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?.id;
    let address = Address::parse(&address).map_err(|why| ApiError::Invalid(why.into()))?;
    let agent = state.hub.agent(system)?;
    state.activity_limit.finish(user.id, Instant::now())?;
    let place = state.finishing.take(system).ok_or(ApiError::Busy(
        "two sign-ins are being finished on this system already; try again when they are done",
    ))?;
    let found = finishing::listeners(&agent).await?;
    see_through(async move {
        let _place = place;
        let (actor, system) = authorize(&state, &user, system).await?;
        let done = finishing::finish(&agent, &address, &found).await;
        let is_done = matches!(&done, Ok(answer) if answer.status < 400);
        // Nothing of the address but its port, and nothing of the answer.
        let entry = Entry {
            actor,
            action: "finish_sign_in",
            target: Some(system.target()),
            result: if is_done {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
            detail: json!({ "port": address.port() }),
        };
        if let Err(error) = record(&state, entry).await {
            tracing::error!(
                "a sign-in finished on system {} is not recorded",
                system.id.0
            );
            return Err(error);
        }
        Ok(Json(done?))
    })
    .await
}
