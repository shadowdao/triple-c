//! Dictation: recordings that become text. And who may do that and have answers read aloud,
//! and what a person has chosen for both.

use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;

use anyhow::Context;
use axum::body::{Body, HttpBody};
use axum::extract::{RawQuery, Request, State};
use axum::http::{header, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use chrono::Utc;
use futures_util::stream;
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio::time::{sleep, sleep_until, timeout, timeout_at, Instant};
use uuid::Uuid;

use super::extract::{check_text, parameters, present, ApiJson, Seen};
use super::reading::rule_here;
use super::speaking::in_trouble;
use super::systems::{check_version, version};
use super::teams::MAX_GROUP;
use super::voice_services::shown;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::dictation::{
    Dictation, Language, Place, Said, Trouble, LANGUAGES, LEAST_BYTES, MOST_BYTES, PIECE,
};
use crate::error::ApiError;
use crate::voice::speak::is_voice;
use crate::voice::{self, counts, own, services, Announced, Rule, ServiceVoice, Speak};
use crate::{limits, message, users, AppState};

type Text = Result<Said, Trouble>;

/// What the container does for somebody. Dropped, it is left alone, and then the places
/// are given back.
struct Work {
    text: Pin<Box<dyn Future<Output = Text> + Send>>,
    _place: Place,
    _of_person: OwnedSemaphorePermit,
}

/// Writes down a recording: its body is the bare samples, which are passed on as they
/// arrive. It is not in the activity log. The answer begins after the last of them, and
/// takes its time: so a trouble is in it, and not its status.
pub async fn transcribe(
    State(state): State<AppState>,
    user: CurrentUser,
    request: Request,
) -> Response {
    let Some(dictation) = state.dictation.clone() else {
        return ApiError::NotFound.into_response();
    };
    let end = Instant::now() + dictation.timing.whole;
    let mut body = request.into_body();
    let length = body.size_hint().exact();
    let answer = match begin(&state, &dictation, &user, length).await {
        Ok((length, language, places)) => {
            pass_on(&dictation, &mut body, length, language, places, end).await
        }
        Err(error) => Err(error.into_response()),
    };
    match answer {
        Ok(work) => in_time(dictation, work, end),
        Err(answer) => {
            throw_away_rest(&dictation, body, end).await;
            answer
        }
    }
}

/// Whether this one may be written down, how long it is, and in which language it is.
async fn begin(
    state: &AppState,
    dictation: &Dictation,
    user: &CurrentUser,
    length: Option<u64>,
) -> Result<(u64, Option<Language>, (Place, OwnedSemaphorePermit)), ApiError> {
    let length = length.ok_or_else(|| ApiError::Invalid("the length is not said".into()))?;
    if length > MOST_BYTES {
        return Err(ApiError::TooLarge);
    }
    if length < LEAST_BYTES || !length.is_multiple_of(2) {
        let reason = "the body must be samples with 16 bits, of half a second or more";
        return Err(ApiError::Invalid(reason.into()));
    }
    let may = async || match voice::may_dictate(&state.pool, user.id).await? {
        true => Ok(()),
        false => Err(ApiError::Refused(
            "dictation was switched off by an admin".into(),
        )),
    };
    may().await?;
    let of_person = dictation.of_person(user.id).ok_or_else(|| {
        ApiError::Conflict("another recording of yours is being written down".into())
    })?;
    state
        .activity_limit
        .dictate(user.id, std::time::Instant::now())?;
    let place = dictation.place().await;
    let place = place.ok_or(ApiError::Busy(
        "others are dictating; try again in a moment",
    ))?;
    // After waiting, which can take half a minute.
    may().await?;
    let language = voice::language(&state.pool, user.id).await?;
    Ok((length, language, (place, of_person)))
}

/// Gives the recording to the container. `Err` has the answer, if there will be no text.
async fn pass_on(
    dictation: &Dictation,
    body: &mut Body,
    length: u64,
    language: Option<Language>,
    (place, of_person): (Place, OwnedSemaphorePermit),
    end: Instant,
) -> Result<Work, Response> {
    let (sender, pieces) = mpsc::channel(1);
    let mut work = Work {
        text: Box::pin(dictation.ask(length, language, pieces)),
        _place: place,
        _of_person: of_person,
    };
    tokio::select! {
        // It does not wait for the end: nothing it says then is of use.
        text = &mut work.text => {
            let trouble = text.err().unwrap_or(Trouble::Broken);
            Err(Json(in_words(dictation, Err(trouble))).into_response())
        }
        passed = timeout_at(end, pieces_of(body, length, sender)) => {
            let passed = passed.unwrap_or(Err(ApiError::Timeout));
            passed.map(|()| work).map_err(IntoResponse::into_response)
        }
    }
}

/// Sends the body on, in pieces of at most [`PIECE`]. The last one is sent only when it is
/// known that nothing comes after it.
async fn pieces_of(
    body: &mut Body,
    length: u64,
    pieces: mpsc::Sender<Bytes>,
) -> Result<(), ApiError> {
    let wrong = || ApiError::Invalid("the recording is not as long as was said".into());
    let mut left = length;
    while left > 0 {
        let frame = body.frame().await.ok_or_else(wrong)?;
        let frame = frame.map_err(|_| ApiError::Invalid("the body cannot be read".into()))?;
        let mut data = frame.into_data().unwrap_or_default();
        left = left.checked_sub(data.len() as u64).ok_or_else(wrong)?;
        if left == 0 && body.frame().await.is_some() {
            return Err(wrong());
        }
        while !data.is_empty() {
            let piece = data.split_to(data.len().min(PIECE));
            if pieces.send(piece).await.is_err() {
                // The container wants no more. It is known in a moment why.
                std::future::pending::<()>().await;
            }
        }
    }
    Ok(())
}

/// Reads what is left of a body, and throws it away. A browser reads no answer before it has
/// sent all, and if the connection is closed before that it knows only of an error in the
/// network. Bounded in length, in time and in how many wait like this: the others
/// are answered at once.
async fn throw_away_rest(dictation: &Dictation, mut body: Body, end: Instant) {
    let Some(_place) = dictation.rest() else {
        return;
    };
    let rest = async {
        let mut left = MOST_BYTES;
        while let Some(Ok(frame)) = body.frame().await {
            let length = frame.data_ref().map_or(0, Bytes::len) as u64;
            match left.checked_sub(length) {
                Some(less) => left = less,
                None => break,
            }
        }
    };
    let _ = timeout(dictation.timing.rest, timeout_at(end, rest)).await;
}

/// The answer, which begins now and says each [`breath`](crate::dictation::DictationTiming)
/// that it is still there.
fn in_time(dictation: std::sync::Arc<Dictation>, work: Work, end: Instant) -> Response {
    let answer = stream::unfold(Some(work), move |work| {
        let dictation = dictation.clone();
        async move {
            let mut work = work?;
            let text = tokio::select! {
                text = &mut work.text => text,
                () = sleep_until(end) => Err(Trouble::TooSlow),
                () = sleep(dictation.timing.breath) => {
                    let blank = Ok::<_, Infallible>(Bytes::from_static(b" "));
                    return Some((blank, Some(work)));
                }
            };
            drop(work);
            let said = in_words(&dictation, text).to_string();
            Some((Ok(said.into()), None))
        }
    });
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        // nginx would keep what comes until there is more of it.
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    (headers, Body::from_stream(answer)).into_response()
}

fn in_words(dictation: &Dictation, text: Text) -> Value {
    match text {
        Ok(said) => {
            let text = message::plain(&said.text);
            // The container puts one more between its pieces, which begin with one.
            let words: Vec<&str> = text
                .trim()
                .split(' ')
                .filter(|one| !one.is_empty())
                .collect();
            json!({ "text": words.join(" "), "doubtful": said.doubtful })
        }
        Err(trouble) => {
            dictation.note(trouble);
            let trouble = match trouble {
                Trouble::TooSlow => "slow",
                Trouble::NotReached | Trouble::Refused(_) | Trouble::Broken => "gone",
            };
            json!({ "trouble": trouble })
        }
    }
}

/// Whether the caller can dictate and have things read aloud, and what they have chosen. The
/// query can have the ID of a device, to know whether that is the one that speaks.
pub async fn mine(
    State(state): State<AppState>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let device = parameters(query).remove("device");
    let device = device.and_then(|device| Uuid::parse_str(&device).ok());
    let rule = rule_here(&state, user.id).await?;
    let language = voice::language(&state.pool, user.id).await?;
    let speaks = match voice::speaker(&state.pool, user.id).await? {
        None => "nowhere",
        speaker if speaker == device => "here",
        Some(_) => "elsewhere",
    };
    Ok(Json(json!({
        "dictation": state.dictation.is_some() && rule.dictation,
        "language": language.map(Language::code),
        "languages": &LANGUAGES[..],
        "reading": rule.reading,
        "calls": rule.calls,
        "speak": voice::speak(&state.pool, user.id).await?,
        "speaks": speaks,
        "services": may_use(&state, user.id, &rule).await?,
        // Beside them: nobody has to be told of it, and it counts nothing.
        "own": (rule.reading && rule.own_voice).then(|| {
            json!({ "service": own::ID, "name": own::NAME, "voice": own::VOICE })
        }),
        "characters": {
            "used": counts::used(&state.pool, user.id, Utc::now()).await?,
            "limit": rule.speak_characters,
        },
    })))
}

/// The voice services that somebody may use, each with what they have to know of it and
/// whether they have said that they do.
async fn may_use(state: &AppState, user: Uuid, rule: &Rule) -> Result<Vec<Value>, ApiError> {
    if !rule.reading || !rule.service_voices {
        return Ok(Vec::new());
    }
    let confirmed = counts::confirmed(&state.pool, user).await?;
    let all = services::list(&state.pool).await?;
    let own = all.iter().filter(|one| rule.has(one.id));
    Ok(own
        .map(|one| {
            let mut told = json!(one.telling());
            told["is_told"] = confirmed.contains(&one.told).into();
            told
        })
        .collect())
}

/// Fails unless this is a voice of a service that `user` may use.
async fn check_voice(state: &AppState, user: Uuid, chosen: &ServiceVoice) -> Result<(), ApiError> {
    let wrong = || ApiError::Invalid("there is no such voice".into());
    if !is_voice(&chosen.voice) {
        return Err(wrong());
    }
    // It stays when something else is chosen, though it may not be there now.
    if voice::speak(&state.pool, user).await?.service.as_ref() == Some(chosen) {
        return Ok(());
    }
    let rule = rule_here(state, user).await?;
    let open = counts::usable(&state.pool, &rule, chosen.service).await?;
    let open = open.ok_or_else(wrong)?;
    let voices = &state.voices;
    let is_there = voices.has(&open, &state.sealer, &chosen.voice).await?;
    is_there
        .map_err(in_trouble)?
        .then_some(())
        .ok_or_else(wrong)
}

/// One of them at least. What is left out stays. As a language `null` is for finding out
/// each time.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    #[serde(default, deserialize_with = "present")]
    language: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    speak: Option<Speak>,
}

/// The longest name of a voice, and of its language: longer than any there is.
const MAX_VOICE: usize = 200;
const MAX_VOICE_LANGUAGE: usize = 35;

/// It is not in the activity log: it changes nothing for anybody else.
pub async fn choose(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(choice): ApiJson<Choice>,
) -> Result<Json<Value>, ApiError> {
    if choice.language.is_none() && choice.speak.is_none() {
        return Err(ApiError::Invalid("there is nothing to change".into()));
    }
    let known = |code: String| {
        Language::of(&code).ok_or_else(|| ApiError::Invalid("this language is not known".into()))
    };
    let language = choice.language.map(|code| code.map(known).transpose());
    let language = language.transpose()?;
    if let Some(voice) = choice.speak.as_ref().and_then(|speak| speak.voice.as_ref()) {
        check_text("name", &voice.name, MAX_VOICE)?;
        check_text("language", &voice.language, MAX_VOICE_LANGUAGE)?;
    }
    if choice
        .speak
        .as_ref()
        .is_some_and(|speak| speak.states.len() > Announced::ALL.len())
    {
        return Err(ApiError::Invalid("each state can be there once".into()));
    }
    if let Some(service) = choice
        .speak
        .as_ref()
        .and_then(|speak| speak.service.as_ref())
    {
        check_voice(&state, user.id, service).await?;
    }
    let context = "cannot save what a user has chosen for voice";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state
        .activity_limit
        .change(user.id, std::time::Instant::now())?;
    if let Some(language) = language {
        voice::choose_language(&mut tx, user.id, language).await?;
    }
    if let Some(speak) = &choice.speak {
        voice::choose_speak(&mut tx, user.id, speak).await?;
    }
    let language = voice::language(&mut *tx, user.id).await?;
    let speak = voice::speak(&mut *tx, user.id).await?;
    tx.commit().await.context(context)?;
    Ok(Json(
        json!({ "language": language.map(Language::code), "speak": speak }),
    ))
}

/// How the container that reads aloud is, for admins.
async fn own_voice(state: &AppState) -> Value {
    let Some(own) = state.voices.own() else {
        return json!({ "is_set_up": false });
    };
    let health = own.health().await;
    let health = health.as_ref();
    json!({
        "is_set_up": true,
        "id": own::ID,
        "address": own.address(),
        "answers": health.is_some(),
        "model": health.and_then(|health| health.model.as_ref()),
        "is_old": health.is_some_and(|health| health.is_old),
        "secret": health.map(|health| health.secret),
        "at_once": health.and_then(|health| health.at_once),
        "threads": health.and_then(|health| health.threads),
    })
}

/// The containers as they are now, the rules, and the groups that users have, to choose from.
pub async fn show(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let of_dictation = async {
        match &state.dictation {
            Some(dictation) => dictation.health().await,
            None => None,
        }
    };
    let (health, own_voice) = tokio::join!(of_dictation, own_voice(&state));
    let groups = limits::groups(&state.pool).await?.into_iter();
    // An admin has named some of them there.
    let names: HashMap<_, _> = groups
        .filter_map(|group| Some((group.oidc_group, group.limits.name?)))
        .collect();
    let mut everybody = Value::Null;
    let mut groups = Vec::new();
    for (group, rule) in voice::list(&state.pool).await? {
        let mut shown = json!(rule);
        shown["version"] = version(&Some(&rule)).into();
        match group {
            None => everybody = shown,
            Some(group) => {
                shown["name"] = json!(names.get(&group));
                shown["group"] = group.into();
                groups.push(shown);
            }
        }
    }
    let all = services::list(&state.pool).await?;
    let users = users::list(&state.pool).await?;
    let known: BTreeSet<&String> = users.iter().flat_map(|user| &user.groups).collect();
    Ok(Json(json!({
        "is_set_up": state.dictation.is_some(),
        "answers": health.is_some(),
        "model": health.as_ref().and_then(|health| health.model.as_ref()),
        "is_old": health.as_ref().is_some_and(|health| health.is_old),
        "address": state.dictation.as_ref().map(|dictation| dictation.address()),
        "secret": health.as_ref().map(|health| health.secret),
        "own": own_voice,
        "everybody": everybody,
        "groups": groups,
        "services": all.iter().map(shown).collect::<Vec<_>>(),
        "known_groups": known,
        "version_of_none": version(&None::<&Rule>),
    })))
}

/// The most characters that can be set for a month.
const MOST_CHARACTERS: i32 = 100_000_000;
/// The most services that a rule can name.
const MOST_SERVICES: usize = 100;

/// A [`Rule`], and which state the change was made from. Without that, whatever is there
/// is replaced.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    dictation: bool,
    /// What is left out stays, and is as at first where nothing was set: a page from
    /// before there was this does not know of it.
    #[serde(default, deserialize_with = "present")]
    reading: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    service_voices: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    services: Option<Option<BTreeSet<Uuid>>>,
    #[serde(default, deserialize_with = "present")]
    speak_characters: Option<i32>,
    #[serde(default, deserialize_with = "present")]
    own_voice: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    calls: Option<bool>,
    version: Option<String>,
}

/// The group that the query names: see `limits.rs`.
fn group(query: Option<String>) -> Result<String, ApiError> {
    let group = parameters(query).remove("group").unwrap_or_default();
    check_text("group", &group, MAX_GROUP)?;
    Ok(group)
}

pub async fn set_everybody(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let seen = new.version.clone();
    set(&state, &admin, None, Some(new), seen).await
}

pub async fn set_group(
    State(state): State<AppState>,
    admin: CurrentUser,
    RawQuery(query): RawQuery,
    ApiJson(new): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let seen = new.version.clone();
    set(&state, &admin, Some(group(query)?), Some(new), seen).await
}

pub async fn remove_group(
    State(state): State<AppState>,
    admin: CurrentUser,
    RawQuery(query): RawQuery,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let seen = Seen::version(seen);
    set(&state, &admin, Some(group(query)?), None, seen).await
}

/// The rule that this makes of `old`. If there was none, `everybody` is what was set for all: a
/// new rule of a group does not allow a voice again that is forbidden, unless it says so.
fn with(old: Option<&Rule>, everybody: Option<&Rule>, new: Fields) -> Result<Rule, ApiError> {
    let at_first = Rule {
        dictation: false,
        reading: true,
        service_voices: false,
        services: None,
        speak_characters: voice::CHARACTERS,
        own_voice: everybody.is_none_or(|rule| rule.own_voice),
        calls: everybody.is_some_and(|rule| rule.calls),
    };
    let old = old.unwrap_or(&at_first).clone();
    let rule = Rule {
        dictation: new.dictation,
        reading: new.reading.unwrap_or(old.reading),
        service_voices: new.service_voices.unwrap_or(old.service_voices),
        services: new.services.unwrap_or(old.services),
        speak_characters: new.speak_characters.unwrap_or(old.speak_characters),
        own_voice: new.own_voice.unwrap_or(old.own_voice),
        calls: new.calls.unwrap_or(old.calls),
    };
    if !(0..=MOST_CHARACTERS).contains(&rule.speak_characters) {
        let reason = format!("speak_characters must be 0 to {MOST_CHARACTERS}");
        return Err(ApiError::Invalid(reason));
    }
    if rule
        .services
        .as_ref()
        .is_some_and(|all| all.len() > MOST_SERVICES)
    {
        return Err(ApiError::Invalid("these are too many services".into()));
    }
    Ok(rule)
}

/// Sets or removes a rule, and records that. The same as before is no change.
async fn set(
    state: &AppState,
    admin: &CurrentUser,
    group: Option<String>,
    new: Option<Fields>,
    seen: Option<String>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a rule for voice";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, admin, Access::Admin, None).await?;
    let old = voice::find_for_update(&mut tx, group.as_deref()).await?;
    if let Some(seen) = seen {
        check_version(&seen, &version(&old))?;
    }
    let everybody = match old {
        Some(_) => None,
        None => voice::find_for_update(&mut tx, None).await?,
    };
    let new = new.map(|new| with(old.as_ref(), everybody.as_ref(), new));
    let new = new.transpose()?;
    if old == new {
        return Ok(StatusCode::NO_CONTENT);
    }
    state
        .activity_limit
        .change(admin.id, std::time::Instant::now())?;
    match (&new, &group) {
        (Some(new), group) => voice::save(&mut tx, group.as_deref(), new).await?,
        (None, Some(group)) => voice::remove(&mut tx, group).await?,
        (None, None) => return Err(anyhow::anyhow!("there has to be one for everybody").into()),
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_voice",
        target: Some(Target {
            kind: if group.is_some() { "group" } else { "voice" },
            id: None,
            label: group.unwrap_or_else(|| "everybody".into()),
        }),
        result: Outcome::Ok,
        detail: json!({ "old": old, "new": new }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
