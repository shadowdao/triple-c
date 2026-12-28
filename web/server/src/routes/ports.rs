//! What listens on ports of a system, and which of them have an address: see
//! [`crate::ports`]. What is answered at such an address is in [`crate::ports::pass`].

use std::time::Instant;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::commit_then;
use super::extract::{ApiJson, Id};
use super::limit::Entering;
use crate::activity::{self, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::editor::EDITOR_PORT;
use crate::error::ApiError;
use crate::finishing;
use crate::hosts::{PortName, PortsDomain};
use crate::ports::{self, rules, AskedHash, Code, HeldBack, Open};
use crate::settings;
use crate::systems::{self, System, SystemId};
use crate::AppState;

/// Without it there are no addresses, and these routes are not there.
fn domain(state: &AppState) -> Result<&PortsDomain, ApiError> {
    state.config.ports_domain.as_ref().ok_or(ApiError::NotFound)
}

fn shown(domain: &PortsDomain, open: &Open) -> Value {
    json!({
        "port": open.port,
        "address": domain.origin(&open.name),
        "name": open.name.as_str(),
        "since": open.since.to_rfc3339(),
    })
}

/// The ports on which programs on the system listen, and those that have an address. The
/// latter also if the system is away: whoever wants to close one need not wait for it.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let listening = listening(&state, system.id).await;
    let Ok(domain) = domain(&state) else {
        return Ok(Json(json!({ "ports": listening? })));
    };
    let code = listening.as_ref().err().and_then(ApiError::code);
    let (listening, problem) = match listening {
        Ok(ports) => (Some(ports), None),
        Err(
            ApiError::Unavailable(why)
            | ApiError::Starting(why)
            | ApiError::Absent(why)
            | ApiError::Shut(why)
            | ApiError::Busy(why),
        ) => (None, Some(why)),
        Err(ApiError::Full) => (None, Some("the service is full; try again later")),
        Err(error) => return Err(error),
    };
    let open = ports::list(&state.pool, &user, system.id).await?;
    let open: Vec<Value> = open.iter().map(|one| shown(domain, one)).collect();
    let levels = settings::find(&state.pool, Some(user.id), Some(system.id)).await?;
    let reason = ports::why_off(&levels.effective().web_ports);
    let mut answer = json!({
        "ports": listening,
        "open": open,
        "web": { "allowed": reason.is_none(), "reason": reason },
    });
    if let Some(why) = problem {
        answer["problem"] = why.into();
    }
    if let Some(code) = code {
        answer["code"] = code.into();
    }
    Ok(Json(answer))
}

async fn listening(state: &AppState, system: SystemId) -> Result<Vec<u16>, ApiError> {
    let found = finishing::listeners(&state.hub.agent(system)?).await?;
    // The editor has a place of its own on the page.
    Ok(found
        .into_keys()
        .filter(|port| *port != EDITOR_PORT)
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    port: u16,
}

pub async fn open(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Wanted { port }): ApiJson<Wanted>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let domain = domain(&state)?;
    let context = "cannot open a port";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let (open, is_new) = ports::open(&mut tx, &user, system.id, port).await?;
    let answer = Json(shown(domain, &open));
    if !is_new {
        return Ok((StatusCode::OK, answer));
    }
    activity::record(&mut tx, entry(user, "open_port", &system, port)).await?;
    tx.commit().await.context(context)?;
    Ok((StatusCode::CREATED, answer))
}

pub async fn close(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, port)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    domain(&state)?;
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let port = port.parse().map_err(|_| ApiError::NotFound)?;
    let context = "cannot close a port";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let closed = ports::close(&mut tx, &user, system.id, port).await?;
    activity::record(&mut tx, entry(user, "close_port", &system, port)).await?;
    let admissions = state.ports.clone();
    commit_then(tx, move || admissions.forget(closed))
        .await
        .context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Never with Debug: the hash is a secret, and so may the path be.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entrance {
    asked: String,
    path: String,
}

/// Says where to go on to be let in at a port, in the browser that asked there.
pub async fn enter(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(name): Path<String>,
    headers: HeaderMap,
    ApiJson(Entrance { asked, path }): ApiJson<Entrance>,
) -> Result<Json<Value>, ApiError> {
    let domain = domain(&state)?;
    // Whatever name it is: each costs a look into the database.
    state.activity_limit.enter(user.id, Instant::now())?;
    let name = PortName::parse(&name).ok_or(ApiError::NotFound)?;
    let asked = AskedHash::parse(&asked);
    let asked = asked.ok_or_else(|| ApiError::Invalid("asked is not from a port".into()))?;
    let held_back = HeldBack::of(&headers, &state.config.public_url)?;
    let (of, at) = (state.clone(), name.clone());
    let work = move |mut tx| async move {
        let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
        let made = ports::hand_out(&mut tx, &user, &at, asked, held_back, Utc::now()).await?;
        let entering = Entering::new(&user, made.port);
        let is_first = of.activity_limit.is_first_entry(entering, Instant::now());
        if is_first {
            let entry = entry(user, "enter_port", &made.system, made.number);
            activity::record(&mut tx, entry).await?;
        }
        Ok(((made.code, is_first.then_some(entering)), tx))
    };
    let at = name.clone();
    let then = move |state: &AppState, (code, entered): &(Code, Option<Entering>)| {
        state.ports.handed_out(&at, code);
        if let Some(entered) = entered {
            state.activity_limit.entered(*entered, Instant::now());
        }
    };
    let (code, _) = state.ports.change(&state, work, then).await?;
    let path = if rules::is_safe_path(&path) {
        &path
    } else {
        "/"
    };
    let origin = domain.origin(&name);
    let to = format!("{origin}/.triple-c/enter#{}{path}", code.expose());
    Ok(Json(json!({ "to": to })))
}

/// Never the name of the port, and nothing of what is asked there.
fn entry(user: CurrentUser, action: &'static str, system: &System, port: u16) -> Entry {
    Entry {
        actor: user.into(),
        action,
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "port": port }),
    }
}
