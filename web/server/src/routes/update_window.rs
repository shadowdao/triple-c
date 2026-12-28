//! When updates are installed: what people choose for their own systems, and admins for all.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{NaiveTime, TimeDelta, Timelike};
use serde::Deserialize;
use serde_json::{json, Value};

use super::extract::ApiJson;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::updates::window::{self, Days, Window, Zone};
use crate::updates::{self, rules};
use crate::AppState;

const NOT_SET: &str =
    "no admin has set when updates are installed, so nothing is installed by itself; \
                       until then nobody can choose a time of their own";
const ENFORCED: &str = "an admin has set when updates are installed, and it cannot be changed here";

/// As the page has it. Days are numbers from 1, which is Monday, and the time is by the
/// clock on the wall in that zone.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chosen {
    days: Vec<u8>,
    starts: String,
    minutes: u16,
    zone: String,
}

impl Chosen {
    async fn window(self, state: &AppState) -> Result<Window, ApiError> {
        let invalid = |text: &str| ApiError::Invalid(text.into());
        let starts = NaiveTime::parse_from_str(&self.starts, "%H:%M");
        let zone = Zone::known(&state.pool, &self.zone).await?;
        if !(60..=720).contains(&self.minutes) {
            return Err(invalid("minutes must be from 60 to 720"));
        }
        Ok(Window {
            days: Days::of_week(&self.days)
                .ok_or_else(|| invalid("days must be one or more numbers from 1 to 7"))?,
            starts: starts.map_err(|_| invalid("starts must be a time such as 03:00"))?,
            minutes: self.minutes,
            zone: zone.ok_or_else(|| {
                invalid("zone must be the name of a time zone, such as Europe/Berlin")
            })?,
        })
    }
}

pub(super) fn shown(window: &Window) -> Value {
    let starts = window.starts;
    json!({
        "days": window.days.week(),
        "starts": format!("{:02}:{:02}", starts.hour(), starts.minute()),
        "minutes": window.minutes,
        "zone": window.zone.as_str(),
    })
}

/// What counts for the caller's own systems, and when that is next. All of it is null if
/// nothing is installed by itself.
pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let rule = rules::of(&state.pool, &[user.id]).await?;
    let Some(rule) = rule.get(&user.id) else {
        return Ok(Json(json!({ "window": null, "from": null, "next": null })));
    };
    let now = updates::now(&state.pool).await?;
    let turns = window::turns(&state.pool, &rule.windows, now, now + TimeDelta::days(9)).await?;
    let next = turns.iter().find(|turn| turn.starts_at > now);
    Ok(Json(json!({
        "window": rule.windows.first().map(shown),
        "from": rule.from,
        "next": next.map(|turn| turn.starts_at.to_rfc3339()),
    })))
}

/// Chooses it for all systems of the caller. Since when one is put off does not change.
pub async fn choose(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(chosen): ApiJson<Chosen>,
) -> Result<StatusCode, ApiError> {
    let window = chosen.window(&state).await?;
    change(&state, &user, Some(window)).await
}

/// From then on the one for everybody counts.
pub async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<StatusCode, ApiError> {
    change(&state, &user, None).await
}

async fn change(
    state: &AppState,
    user: &CurrentUser,
    window: Option<Window>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change when updates are installed";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    match rules::everybody(&mut *tx).await? {
        None if window.is_some() => return Err(ApiError::Conflict(NOT_SET.into())),
        Some(all) if all.enforced => return Err(ApiError::Conflict(ENFORCED.into())),
        _ => {}
    }
    let is_new = match &window {
        Some(window) => {
            rules::save_own(&mut *tx, user.id, window).await?;
            true
        }
        None => rules::drop_own(&mut *tx, user.id).await?,
    };
    if is_new {
        let entry = Entry {
            actor: user.into(),
            action: "set_update_window",
            target: None,
            result: Outcome::Ok,
            detail: json!({ "window": window.as_ref().map(shown) }),
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForAll {
    window: Chosen,
    /// Whether people cannot choose their own. Those that they have count again later.
    enforced: bool,
    /// Whether a system that was off is updated before anybody gets in.
    #[serde(default)]
    at_start: bool,
}

/// From then on updates are installed by themselves.
pub async fn choose_for_everybody(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<ForAll>,
) -> Result<StatusCode, ApiError> {
    let window = new.window.window(&state).await?;
    change_for_everybody(&state, &admin, Some((window, new.enforced, new.at_start))).await
}

/// From then on nothing is installed by itself, for nobody.
pub async fn switch_off(
    State(state): State<AppState>,
    admin: CurrentUser,
) -> Result<StatusCode, ApiError> {
    change_for_everybody(&state, &admin, None).await
}

async fn change_for_everybody(
    state: &AppState,
    admin: &CurrentUser,
    new: Option<(Window, bool, bool)>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change when updates are installed";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    match &new {
        Some((window, enforced, at_start)) => {
            rules::save_everybody(&mut *tx, window, *enforced, *at_start).await?;
            updates::forget_last_turns(&mut *tx).await?;
        }
        None => {
            if !rules::drop_everybody(&mut *tx).await? {
                return Ok(StatusCode::NO_CONTENT);
            }
            updates::forget_put_off(&mut *tx).await?;
        }
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_update_window",
        target: Some(Target {
            kind: "everybody",
            id: None,
            label: "everybody".into(),
        }),
        result: Outcome::Ok,
        detail: json!({
            "window": new.as_ref().map(|(window, ..)| shown(window)),
            "enforced": new.as_ref().is_some_and(|(_, enforced, _)| *enforced),
            "at_start": new.as_ref().is_some_and(|(.., at_start)| *at_start),
        }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
