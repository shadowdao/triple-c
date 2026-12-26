//! Notes, for the people who read them. The rules are in [`crate::notes`]. Each change
//! and its activity entry share a transaction. An entry has IDs and never a title or a
//! text; what somebody does with their own notes is only in there if it is for good.

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::extract::{parameters, ApiJson, Id};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::notes;
use crate::notes::numbers::{self, Numbers};
use crate::notes::page::{self, Changed, New, Proposal, Shown, Version, Wanted};
use crate::{teams, AppState};

/// The longest part of an export.
const PART: usize = 200 * 1024;
const EXPORT: &str = "export_notes";
/// What somebody exports in this time is in the activity log once, for each network that
/// they do it from. No API token gets here.
const ONE_EXPORT: Duration = Duration::from_secs(60 * 60);

/// The parameters of a query, all of which must be among `known`: a filter that is
/// misspelled would show more than was asked for.
fn known(query: Option<String>, known: &[&str]) -> Result<HashMap<String, String>, ApiError> {
    let given = parameters(query);
    match given.keys().all(|name| known.contains(&name.as_str())) {
        true => Ok(given),
        false => Err(ApiError::Invalid("a parameter is unknown".into())),
    }
}

fn is_yes(given: Option<&String>) -> Result<bool, ApiError> {
    match given.map(String::as_str) {
        None => Ok(false),
        Some("yes") => Ok(true),
        Some(_) => Err(ApiError::Invalid("such a parameter can only be yes".into())),
    }
}

fn not_from_here() -> ApiError {
    ApiError::Invalid("after must be what an answer gave as next".into())
}

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let names = ["words", "owner", "project", "deleted", "proposed", "after"];
    let mut given = known(query, &names)?;
    let team = given.get("owner").filter(|owner| *owner != "own");
    let team = team.map(|id| Uuid::parse_str(id)).transpose();
    let wanted = Wanted {
        is_own: given.get("owner").is_some_and(|owner| owner == "own"),
        team: team.map_err(|_| ApiError::Invalid("owner must be own or a team's id".into()))?,
        is_deleted: is_yes(given.get("deleted"))?,
        is_proposed: is_yes(given.get("proposed"))?,
        after: match given.get("after") {
            Some(after) => Some(place(after).ok_or_else(not_from_here)?),
            None => None,
        },
        words: given
            .remove("words")
            .filter(|words| !words.trim().is_empty()),
        project: given.remove("project"),
    };
    let now = Utc::now();
    let is_first = wanted.after.is_none();
    let (found, teams, projects) = look(&state, user.id, move |mut tx| async move {
        let found = page::list(&mut tx, user.id, &wanted, now).await?;
        if !is_first {
            return Ok((found, Vec::new(), Vec::new()));
        }
        let teams = page::teams(&mut tx, user.id, now).await?;
        let projects = page::projects(&mut tx, user.id, now).await?;
        Ok((found, teams, projects))
    })
    .await?;
    let notes: Vec<Value> = found
        .notes
        .iter()
        .map(|one| shown(one, "excerpt"))
        .collect();
    let next = found
        .next
        .map(|(at, id)| format!("{}.{id}", at.timestamp_micros()));
    let mut said = json!({ "notes": notes, "next": next });
    if is_first {
        // What the list can be narrowed to.
        let teams = teams
            .iter()
            .map(|(id, name)| json!({ "id": id, "name": name }));
        said["teams"] = teams.collect();
        said["projects"] = projects.into();
    }
    Ok(Json(said))
}

/// Does `work` with a place for looking at many notes, and to its end, as an agent's: a
/// connection that is closed does not stop the database.
async fn look<T, F>(
    state: &AppState,
    user: Uuid,
    work: impl FnOnce(Transaction<'static, Postgres>) -> F + Send + 'static,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ApiError>> + Send,
{
    let (room, pool) = (state.notes_room.clone(), state.pool.clone());
    let all = async move { room.look(&pool, user, work).await };
    notes::to_the_end(&state.sockets, all).await
}

/// Where a list goes on: a time and an ID. No note is older than the epoch, and what is
/// much older the database does not know.
fn place(given: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let (at, id) = given.split_once('.')?;
    let at = DateTime::from_timestamp_micros(at.parse().ok().filter(|at| *at >= 0)?)?;
    Some((at, Uuid::parse_str(id).ok()?))
}

/// A note for the page, with its text as the field `text_as`.
fn shown(shown: &Shown, text_as: &str) -> Value {
    let note = &shown.note;
    let named =
        |id: Option<Uuid>, name: &Option<String>| id.map(|id| json!({ "id": id, "name": name }));
    let mut said = json!({
        "id": note.id,
        "version": note.version,
        "title": note.title,
        "project": note.project,
        "team": named(shown.team, &note.team),
        "by_agent": note.by_agent,
        "person": note.person,
        "published_by": note.published_by,
        "system": note.system,
        "terminal": note.terminal,
        "changed_at": note.changed_at.to_rfc3339(),
        "deleted_at": shown.deleted_at.map(|at| at.to_rfc3339()),
        "proposed_for": named(shown.proposed_for, &note.proposed_for),
        "can_delete_for_good": shown.can_erase,
    });
    if shown.proposed_for.is_some() {
        said["proposed_for"]["is_member"] = shown.can_publish.into();
    }
    said[text_as] = note.text.as_str().into();
    said
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot read a note")?;
    let (note, there) = page::show(&mut tx, user.id, id, Utc::now()).await?;
    let mut said = shown(&note, "text");
    said["there"] = there.map(|there| shown(&there, "text")).into();
    Ok(Json(said))
}

/// What a note said before: a list without the texts, which together would be too long
/// for one answer, or one version with its text.
pub async fn versions(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let given = known(query, &["version"])?;
    let version = given
        .get("version")
        .map(|one| one.parse::<i32>())
        .transpose();
    let version = version.map_err(|_| ApiError::Invalid("version must be a number".into()))?;
    let mut tx = state.pool.begin().await.context("cannot read a note")?;
    let versions = page::versions(&mut tx, user.id, id, version, Utc::now()).await?;
    if let (Some(_), Some(one)) = (version, versions.first()) {
        return Ok(Json(told(one)));
    }
    let versions = versions.iter().map(|one| {
        let mut said = told(one);
        if let Some(said) = said.as_object_mut() {
            said.remove("text");
        }
        said
    });
    Ok(Json(json!({ "versions": versions.collect::<Vec<_>>() })))
}

fn told(one: &Version) -> Value {
    json!({
        "id": one.id,
        "version": one.version,
        "is_old": one.is_old,
        "title": one.title,
        "text": one.text,
        "project": one.project,
        "team": one.team_id.map(|id| json!({ "id": id, "name": one.team })),
        "by_agent": one.by_agent,
        "person": one.person,
        "published_by": one.published_by,
        "system": one.system_name,
        "terminal": one.terminal,
        "changed_at": one.changed_at.to_rfc3339(),
        "deleted_at": one.deleted_at.map(|at| at.to_rfc3339()),
    })
}

/// All that the user can read, in parts, which the page puts together.
pub async fn export(
    State(state): State<AppState>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let given = known(query, &["after"])?;
    let after = match given.get("after") {
        Some(after) => {
            let place = after.split_once('.');
            let place = place.and_then(|(id, version)| {
                Some((Uuid::parse_str(id).ok()?, version.parse::<i32>().ok()?))
            });
            Some(place.ok_or_else(not_from_here)?)
        }
        None => None,
    };
    state.activity_limit.export(user.id, Instant::now())?;
    let found = look(&state, user.id, move |mut tx| async move {
        // Held, so that parts asked for at once leave one entry together.
        let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
        // Not by whether this is the first part: whoever asks says where it begins.
        let actor = user.clone().into();
        if !activity::did_lately(&mut tx, &actor, EXPORT, ONE_EXPORT).await? {
            let entry = Entry {
                actor,
                action: EXPORT,
                target: None,
                result: Outcome::Ok,
                detail: json!({}),
            };
            activity::record(&mut tx, entry).await?;
        }
        let found = page::export(&mut tx, user.id, after, Utc::now()).await?;
        tx.commit().await.context("cannot export notes")?;
        Ok(found)
    })
    .await?;
    let (mut notes, mut next, mut length) = (Vec::new(), None, 200);
    let mut found = found.iter().peekable();
    let is_last = found.peek().is_none();
    for one in found {
        let said = told(one);
        length += said.to_string().len() + 1;
        if length > PART && !notes.is_empty() {
            break;
        }
        notes.push(said);
        next = Some(format!("{}.{}", one.id, one.version));
    }
    // The part after the last one is empty.
    Ok(Json(
        json!({ "notes": notes, "next": next.filter(|_| !is_last) }),
    ))
}

pub async fn numbers(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Numbers>, ApiError> {
    let numbers = look(&state, user.id, move |mut tx| async move {
        Ok(numbers::numbers(&mut tx, user.id, Utc::now()).await?)
    });
    Ok(Json(numbers.await?))
}

/// Begins a change of `user`'s, who is returned as they are now.
async fn begin(
    state: &AppState,
    user: &CurrentUser,
    needs: Access,
) -> Result<(Transaction<'static, Postgres>, CurrentUser), ApiError> {
    let mut tx = state.pool.begin().await.context("cannot change notes")?;
    let user = authorize_change(&mut tx, user, needs, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    Ok((tx, user))
}

/// Saves a change, with its entry if it is one of a team's note.
async fn commit(
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    action: &'static str,
    changed: Option<&Changed>,
) -> Result<(), ApiError> {
    if let Some(changed) = changed {
        if let Some((team, name)) = &changed.team {
            let entry = Entry {
                actor: user.into(),
                action,
                target: Some(Target {
                    kind: "team",
                    id: Some(*team),
                    label: name.clone(),
                }),
                result: Outcome::Ok,
                detail: json!({ "note": changed.id, "version": changed.version }),
            };
            activity::record(&mut tx, entry).await?;
        }
    }
    tx.commit().await.context("cannot change notes")?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fresh {
    title: String,
    text: String,
    project: Option<String>,
    team: Option<Uuid>,
}

pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(fresh): ApiJson<Fresh>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let new = New {
        title: &fresh.title,
        text: &fresh.text,
        project: fresh.project.as_deref(),
        team: fresh.team,
    };
    let added = page::add(&mut tx, user.id, new, Utc::now()).await?;
    commit(tx, user, "publish_note", Some(&added)).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": added.id }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edited {
    version: i32,
    title: String,
    text: String,
}

pub async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(edited): ApiJson<Edited>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let says = (&*edited.title, &*edited.text);
    let saved = page::save(&mut tx, user.id, id, edited.version, says, Utc::now()).await?;
    commit(tx, user, "change_team_note", saved.as_ref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Which version somebody has seen.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    version: i32,
}

pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Seen { version }): ApiJson<Seen>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let deleted = page::delete(&mut tx, user.id, id, version, Utc::now()).await?;
    commit(tx, user, "delete_team_note", deleted.as_ref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Back {
    /// The one that is there.
    version: i32,
    /// The one to go back to. Without it, a deleted note comes back as it was.
    to: Option<i32>,
}

pub async fn restore(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(back): ApiJson<Back>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let restored = page::restore(&mut tx, user.id, id, back.version, back.to, Utc::now()).await?;
    commit(tx, user, "restore_team_note", restored.as_ref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_for_good(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Seen { version }): ApiJson<Seen>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let gone = page::erase(&mut tx, user.id, id, version, Utc::now()).await?;
    if gone.team.is_some() {
        commit(tx, user, "delete_note_for_good", Some(&gone)).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let entry = Entry {
        actor: user.into(),
        action: "delete_note_for_good",
        target: Some(Target {
            kind: "note",
            id: Some(id),
            label: "an own note".into(),
        }),
        result: Outcome::Ok,
        detail: json!({ "version": version }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot delete a note for good")?;
    Ok(StatusCode::NO_CONTENT)
}

/// The proposal that somebody has read, and for whom it was.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    version: i32,
    team: Uuid,
    /// Only to publish: the team's note that the text takes the place of.
    over: Option<Over>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Over {
    id: Uuid,
    version: i32,
}

impl Answer {
    fn proposal(&self, id: Uuid) -> Proposal {
        Proposal {
            id,
            version: self.version,
            team: self.team,
        }
    }
}

pub async fn publish(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(answer): ApiJson<Answer>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    let over = answer.over.as_ref().map(|over| (over.id, over.version));
    let published = page::publish(&mut tx, user.id, answer.proposal(id), over, Utc::now()).await?;
    commit(tx, user, "publish_note", Some(&published)).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": published.id }))))
}

pub async fn decline(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(answer): ApiJson<Answer>,
) -> Result<StatusCode, ApiError> {
    if answer.over.is_some() {
        return Err(ApiError::Invalid("over is only for publishing".into()));
    }
    let (mut tx, user) = begin(&state, &user, Access::SignedIn).await?;
    page::decline(&mut tx, user.id, answer.proposal(id), Utc::now()).await?;
    commit(tx, user, "", None).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    name: String,
}

/// So that an admin can delete the team. They see how many there were, and no more.
pub async fn delete_all(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(named): ApiJson<Named>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, admin) = begin(&state, &admin, Access::Admin).await?;
    let team = teams::find_for_update(&mut tx, id).await?;
    let team = team.ok_or(ApiError::NotFound)?;
    if named.name != team.name {
        return Err(ApiError::Invalid(
            "name must be exactly that of the team".into(),
        ));
    }
    let notes = numbers::erase_all(&mut tx, id).await?;
    let entry = Entry {
        actor: admin.into(),
        action: "delete_team_notes",
        target: Some(Target {
            kind: "team",
            id: Some(id),
            label: team.name,
        }),
        result: Outcome::Ok,
        detail: json!({ "notes": notes }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot delete a team's notes")?;
    Ok(Json(json!({ "notes": notes })))
}
