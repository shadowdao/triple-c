//! Copying a project from the desktop app into a system: see [`crate::moves`]. The owner of
//! the system asks for a code and sees what became of it. The app uses that code, and then
//! has a pass for the rest.

use std::time::Instant;

use anyhow::Context;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::extract::{parameters, ApiJson, Id};
use super::terminals::{authorize, see_through};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::move_pass::{CurrentMove, Started};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::moves::sending::{self, Names, Piece, Plan};
use crate::moves::{self, Digest, End, Items, MoveId};
use crate::systems::{self, SystemId};
use crate::AppState;

/// Makes a code. It is in this answer and nowhere else, in the line that is pasted into the
/// app: what is behind `#` is sent to no server by whoever opens it by mistake.
pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot make a code for a move";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let new = moves::new_code(&mut tx, &user, system.id, Utc::now()).await?;
    let entry = Entry {
        actor: Actor::from(user),
        action: "create_move_code",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    let base = state.config.public_url.as_str().trim_end_matches('/');
    let answer = json!({
        "id": new.id,
        "line": format!("{base}/move#{}", new.code.expose()),
        "until": new.until.to_rfc3339(),
    });
    Ok((StatusCode::CREATED, Json(answer)))
}

/// The moves into the system, the newest first.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let now = Utc::now();
    let moves = moves::list(&state.pool, &user, system.id, now).await?;
    // Why nothing goes on now, if so.
    let trouble = sending::trouble(&state, system.id);
    let mut answer = json!({ "moves": moves, "trouble": trouble, "now": now.to_rfc3339() });
    // The page says then that files can come too. While they are not offered, nothing says it.
    if state.copies_files {
        answer["with_files"] = true.into();
    }
    Ok(Json(answer))
}

/// Withdraws a code, or ends a move whose app has its pass already.
pub async fn cancel(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, one)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let one = one.parse().map_err(|_| ApiError::NotFound)?;
    let context = "cannot cancel a move";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    moves::cancel(&mut tx, user, &system, MoveId(one), Utc::now()).await?;
    tx.commit().await.context(context)?;
    state.wake_moves.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

/// Has the system remove again what a move has placed. It is under way with the answer.
pub async fn take_back(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, one)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let one = one.parse().map_err(|_| ApiError::NotFound)?;
    let context = "cannot have a move taken back";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    moves::take_back(&mut tx, user, &system, MoveId(one), Utc::now()).await?;
    tx.commit().await.context(context)?;
    state.wake_moves.notify_one();
    Ok(StatusCode::ACCEPTED)
}

/// Has the system try again to put a move into its place, after it could not. It is under
/// way with the answer.
pub async fn place_again(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, one)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let one = one.parse().map_err(|_| ApiError::NotFound)?;
    let context = "cannot have a move placed again";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    moves::place_again(&mut tx, user, &system, MoveId(one)).await?;
    tx.commit().await.context(context)?;
    state.wake_moves.notify_one();
    Ok(StatusCode::ACCEPTED)
}

/// What became of each thing of a move, for the owner of the system.
pub async fn items_of(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, one)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Json<Items>, ApiError> {
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let one = MoveId(one.parse().map_err(|_| ApiError::NotFound)?);
    let from = first_of(query)?;
    let (_, system) = authorize(&state, &user, SystemId(id)).await?;
    if !moves::is_of(&state.pool, one, &system).await? {
        return Err(ApiError::NotFound);
    }
    let items = sending::items(&state, system.owner_id, system.id, one, from).await?;
    Ok(Json(items))
}

/// The number in `?from=`, at first 0.
fn first_of(query: Option<String>) -> Result<u32, ApiError> {
    let given = parameters(query).remove("from");
    let from = given.map_or(Ok(0), |from| from.parse());
    from.map_err(|_| ApiError::Invalid("from is a number".into()))
}

/// Gives the app the pass for the code that it came with, which is used up by then.
pub async fn start(started: Started) -> (StatusCode, Json<Value>) {
    let mut answer = about(&started.current);
    answer["pass"] = started.pass.expose().into();
    (StatusCode::CREATED, Json(answer))
}

/// What the move of the pass is for, and how far it is.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<Json<Value>, ApiError> {
    shown(&state, &current).await.map(Json)
}

fn about(current: &CurrentMove) -> Value {
    json!({
        "id": current.id,
        "system": { "id": current.system.id.0, "name": current.system.name },
        "account": current.owner_label,
        "until": current.until.to_rfc3339(),
    })
}

async fn shown(state: &AppState, current: &CurrentMove) -> Result<Value, ApiError> {
    let mut answer = about(current);
    let more = sending::shown(state, current).await?;
    if let (Value::Object(answer), Value::Object(more)) = (&mut answer, more) {
        answer.extend(more);
    }
    Ok(answer)
}

/// What the system has already, and how much room.
pub async fn system(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<Json<Value>, ApiError> {
    sending::system(&state, &current).await.map(Json)
}

/// Which names in `/workspace` are taken. They come as a body: what is copied is in no address,
/// which others on the way may write down.
pub async fn look(
    State(state): State<AppState>,
    current: CurrentMove,
    ApiJson(names): ApiJson<Names>,
) -> Result<Json<Value>, ApiError> {
    sending::look(&state, &current, names).await.map(Json)
}

/// The app says what is about to come.
pub async fn plan(
    State(state): State<AppState>,
    current: CurrentMove,
    ApiJson(plan): ApiJson<Plan>,
) -> Result<Json<Value>, ApiError> {
    let shown = async move {
        sending::begin(&state, &current, plan).await?;
        shown(&state, &current).await
    };
    see_through(shown).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    size: u64,
    sha256: String,
}

fn number(text: &str) -> Result<u64, ApiError> {
    let is_plain = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let number = text.parse().ok().filter(|_| is_plain);
    number.ok_or(ApiError::NotFound)
}

fn bundle_number(text: &str) -> Result<u32, ApiError> {
    u32::try_from(number(text)?).map_err(|_| ApiError::NotFound)
}

fn digest(text: Option<&String>) -> Result<Digest, ApiError> {
    let digest = text.and_then(|text| Digest::parse(text));
    digest.ok_or_else(|| ApiError::Invalid("a SHA-256 has 64 small hexadecimal digits".into()))
}

/// The bundle that comes next. Says how much of it is there already.
pub async fn announce(
    State(state): State<AppState>,
    current: CurrentMove,
    Path(bundle): Path<String>,
    ApiJson(about): ApiJson<Bundle>,
) -> Result<Json<Value>, ApiError> {
    let bundle = bundle_number(&bundle)?;
    let sha256 = digest(Some(&about.sha256))?;
    let announced =
        async move { sending::announce(&state, &current, bundle, about.size, &sha256).await };
    see_through(announced).await.map(Json)
}

/// A piece of it, as the body. Whether the client waits or not, what has come is passed on.
pub async fn piece(
    State(state): State<AppState>,
    current: CurrentMove,
    Path((bundle, offset)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    bytes: Bytes,
) -> Result<Json<Value>, ApiError> {
    let given = parameters(query);
    let piece = Piece {
        number: bundle_number(&bundle)?,
        offset: number(&offset)?,
        bundle: digest(given.get("bundle"))?,
        sha256: digest(given.get("sha256"))?,
        is_ahead: given.get("ahead").is_some_and(|ahead| ahead == "yes"),
    };
    let passed_on = async move { sending::piece(&state, &current, piece, bytes).await };
    see_through(passed_on).await.map(Json)
}

/// Has a bundle unpacked. It is under way with the answer.
pub async fn unpack(
    State(state): State<AppState>,
    current: CurrentMove,
    Path(bundle): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    sending::unpack(&state, &current, bundle_number(&bundle)?).await?;
    Ok((StatusCode::ACCEPTED, Json(shown(&state, &current).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Whole {
    bundles: u32,
}

/// Has everything put into its place, in the same way.
pub async fn place(
    State(state): State<AppState>,
    current: CurrentMove,
    ApiJson(whole): ApiJson<Whole>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    sending::place(&state, &current, whole.bundles).await?;
    Ok((StatusCode::ACCEPTED, Json(shown(&state, &current).await?)))
}

/// What became of each thing, for the app.
pub async fn items(
    State(state): State<AppState>,
    current: CurrentMove,
    RawQuery(query): RawQuery,
) -> Result<Json<Items>, ApiError> {
    let from = first_of(query)?;
    let items = sending::own_items(&state, &current, from).await?;
    Ok(Json(items))
}

/// The app says that it knows that all is done. Its pass is good for nothing afterwards.
pub async fn finish(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<StatusCode, ApiError> {
    end(&state, &current, End::Finish).await
}

pub async fn give_up(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<StatusCode, ApiError> {
    end(&state, &current, End::Cancel).await
}

async fn end(state: &AppState, current: &CurrentMove, how: End) -> Result<StatusCode, ApiError> {
    let context = "cannot end a move";
    let mut tx = state.pool.begin().await.context(context)?;
    moves::end(&mut tx, current, how, Utc::now()).await?;
    tx.commit().await.context(context)?;
    state.wake_moves.notify_one();
    Ok(StatusCode::NO_CONTENT)
}
