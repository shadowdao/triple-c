//! Reading aloud: the last answer of a terminal, and what a page says by itself. For a voice
//! of the device the page gets texts, which are made here and kept nowhere. For one of a
//! voice service it gets a reading, whose sound is in `speaking.rs`.
//!
//! **No request says what is to be spoken.** The page names a terminal, and the service
//! looks itself what there is, so nothing gets past [`speech`].

use std::time::Duration;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::Instant;
use uuid::Uuid;

use super::extract::ApiJson;
use super::terminals::Named;
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::readings::What;
use crate::reports::{self, Seen};
use crate::systems::{self, SystemId};
use crate::voice::services::{Open, Telling};
use crate::voice::speak::Trouble;
use crate::voice::{self, counts, own, Rule, ServiceVoice};
use crate::{settings, speech, AppState};

/// How many announcements are said one by one.
const MOST_AT_ONCE: usize = 3;
/// How many a page can ask for: more than are ever shown.
const MOST_NAMED: usize = 200;
/// How long an answer waits until others are made into sentences, which takes milliseconds.
const PLACE_WAIT: Duration = Duration::from_secs(5);

/// Texts, or why there are none.
pub(super) fn reading(texts: &[String], why: Option<&str>) -> Json<Value> {
    Json(json!({ "texts": texts, "why": why }))
}

pub(super) async fn may_read(state: &AppState, user: Uuid) -> Result<(), ApiError> {
    match voice::rule_of(&state.pool, user).await?.reading {
        true => Ok(()),
        false => Err(ApiError::Refused(
            "reading aloud was switched off by an admin".into(),
        )),
    }
}

/// What applies to somebody, with the own voice only if there is one.
pub(super) async fn rule_here(state: &AppState, user: Uuid) -> Result<Rule, ApiError> {
    let mut rule = voice::rule_of(&state.pool, user).await?;
    rule.own_voice &= state.voices.own().is_some();
    Ok(rule)
}

/// Whose voice reads something to a person.
enum Mouth {
    /// The device's.
    Device,
    /// The device's too, since the one that they have chosen is not there any more.
    Gone,
    /// And since a voice service, which has this name, does not even give its list.
    Trouble(Trouble, String),
    Service(ServiceVoice, String),
    /// That of our own server, for a device without voices: with why it would have been the
    /// device, and the name of the voice service that is in trouble, if that is why.
    Stands(ServiceVoice, &'static str, Option<String>),
    /// They have to be told first where their text goes.
    Untold(Telling),
}

/// The person is asked nothing for this, and nothing is counted yet. It takes two seconds at
/// most: the device can read, and somebody waits for that. If it has no voices, that of our own
/// server reads instead, if there is one that they may use.
async fn mouth(
    state: &AppState,
    user: Uuid,
    on_device: bool,
    no_voices: bool,
) -> Result<Mouth, ApiError> {
    let rule = rule_here(state, user).await?;
    let mouth = match on_device {
        true => Mouth::Device,
        false => chosen_mouth(state, user, &rule).await?,
    };
    if !no_voices || !rule.own_voice {
        return Ok(mouth);
    }
    let (why, service) = match mouth {
        Mouth::Device => ("no_voices", None),
        Mouth::Gone => ("gone", None),
        Mouth::Trouble(trouble, name) if name != own::NAME => (trouble.as_str(), Some(name)),
        other => return Ok(other),
    };
    let own = ServiceVoice::own();
    let list = state
        .voices
        .voices_soon(&Open::own(), &state.sealer)
        .await?;
    Ok(match list {
        Ok(_) => Mouth::Stands(own, why, service),
        Err(trouble) => Mouth::Trouble(trouble, own::NAME.into()),
    })
}

async fn chosen_mouth(state: &AppState, user: Uuid, rule: &Rule) -> Result<Mouth, ApiError> {
    let speak = voice::speak(&state.pool, user).await?;
    let Some((chosen, is_chosen)) = speak.by_service(rule.own_voice) else {
        return Ok(Mouth::Device);
    };
    let open = counts::usable(&state.pool, rule, chosen.service).await?;
    let Some(open) = open else {
        return Ok(Mouth::Gone);
    };
    let told = counts::confirmed(&state.pool, user).await?;
    if !open.is_own() && !told.contains(&open.service.told) {
        return Ok(Mouth::Untold(open.service.telling()));
    }
    // It was in the list when it was chosen, and may have gone with an account.
    let voices = &state.voices;
    let has = voices.has_soon(&open, &state.sealer, &chosen.voice).await?;
    Ok(match has {
        // If nobody has chosen it, another voice of our own does too.
        Ok(has) if has || !is_chosen => Mouth::Service(chosen, open.service.name),
        Ok(_) => Mouth::Gone,
        Err(trouble) => Mouth::Trouble(trouble, open.service.name),
    })
}

/// What the page says first, before anything goes to a voice service.
pub(super) fn not_told(telling: &Telling) -> Json<Value> {
    Json(json!({ "texts": [], "why": "not_told", "telling": telling }))
}

/// A reading by a voice service, whose pieces the page asks for one by one. If there is no
/// room for it, the device reads it.
pub(super) fn of_service(
    state: &AppState,
    user: Uuid,
    what: What,
    voice: ServiceVoice,
    name: &str,
    pieces: &[String],
) -> Json<Value> {
    let id = state.kept_readings.add(user, what, voice, pieces);
    match id {
        Some(id) => Json(json!({
            "texts": [], "why": null, "id": id, "pieces": pieces.len(), "service": name,
        })),
        None => reading(pieces, None),
    }
}

/// The same by our own server's voice, in short pieces, or why it cannot read this. `words` say
/// in which language it is.
pub(super) async fn of_own(
    state: &AppState,
    user: Uuid,
    what: What,
    voice: ServiceVoice,
    texts: &[String],
    words: &[String],
) -> Result<Result<Json<Value>, &'static str>, ApiError> {
    let voices = &state.voices;
    let list = voices.voices_soon(&Open::own(), &state.sealer).await?;
    let list = match list {
        Ok(list) => list,
        Err(trouble) => return Ok(Err(trouble.as_str())),
    };
    let Some(fits) = own::voice_for(&list, &voice.voice, words) else {
        return Ok(Err("language"));
    };
    let voice = ServiceVoice {
        voice: fits,
        ..voice
    };
    let pieces = speech::shorter(texts);
    let read = of_service(state, user, what, voice, own::NAME, &pieces);
    Ok(Ok(read))
}

/// What the device reads because `service` does not, and why.
fn in_its_place(texts: &[String], instead: &str, service: &str) -> Json<Value> {
    Json(json!({ "texts": texts, "why": null, "instead": instead, "service": service }))
}

/// The same with why our own voice reads it: see [`Mouth::Stands`].
fn standing_in(mut read: Json<Value>, why: &str, service: Option<&str>) -> Json<Value> {
    read["instead"] = why.into();
    if let Some(service) = service {
        read["instead_of"] = service.into();
    }
    read
}

/// How a page wants to have something read.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct How {
    /// By the device, whatever is chosen: nothing leaves the installation then.
    #[serde(default)]
    on_device: bool,
    /// The device has no voices, so that the one of our server is to read instead, if it may.
    #[serde(default)]
    no_voices: bool,
}

/// What Claude answered last in a terminal, as it is spoken.
pub async fn answer(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    how: Option<ApiJson<How>>,
) -> Result<Json<Value>, ApiError> {
    let how = how.map(|ApiJson(how)| how).unwrap_or_default();
    let system = systems::find(&state.pool, &user, system).await?.id;
    state
        .activity_limit
        .speak(user.id, std::time::Instant::now())?;
    may_read(&state, user.id).await?;
    let shows = async || settings::showing_messages(&state.pool, user.id, &[system]).await;
    if !shows().await?.contains(&system) {
        return Ok(reading(&[], Some("off")));
    }
    let mouth = mouth(&state, user.id, how.on_device, how.no_voices).await?;
    if let Mouth::Untold(telling) = &mouth {
        return Ok(not_told(telling));
    }
    let agent = state.hub.agent(system)?;
    let answer = reports::answer(&agent, terminal).await?;
    // It may have been switched off while the system was asked.
    if !shows().await?.contains(&system) {
        return Ok(reading(&[], Some("off")));
    }
    let Some(answer) = answer else {
        return Ok(reading(&[], Some("none")));
    };
    let place = state.readings.of(user.id);
    let place = place.wait_until(Instant::now() + PLACE_WAIT).await;
    let _place = place.map_err(|_| ApiError::Busy("others have answers read; try again"))?;
    let texts = speech::of(&answer);
    if texts.is_empty() {
        return Ok(reading(&[], Some("code")));
    }
    let (mouth, stands) = match mouth {
        Mouth::Stands(voice, why, service) => (
            Mouth::Service(voice, own::NAME.into()),
            Some((why, service)),
        ),
        other => (other, None),
    };
    Ok(match mouth {
        Mouth::Service(voice, name) if voice.service == own::ID => {
            let what = What::Answer(Some(system));
            let words = speech::plain_words(&answer);
            match of_own(&state, user.id, what, voice, &texts, &words).await? {
                Ok(read) => match stands {
                    Some((why, service)) => standing_in(read, why, service.as_deref()),
                    None => read,
                },
                Err(why) => in_its_place(&texts, why, &name),
            }
        }
        Mouth::Service(voice, name) => {
            let what = What::Answer(Some(system));
            of_service(&state, user.id, what, voice, &name, &texts)
        }
        Mouth::Gone => Json(json!({ "texts": texts, "why": null, "instead": "gone" })),
        Mouth::Trouble(trouble, name) => in_its_place(&texts, trouble.as_str(), &name),
        _ => reading(&texts, None),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct News {
    device: Uuid,
    of: Vec<One>,
    /// As in [`How`].
    #[serde(default)]
    on_device: bool,
    #[serde(default)]
    no_voices: bool,
}

/// A state of a terminal that the page has seen begin.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct One {
    system: Uuid,
    terminal: Uuid,
    change: i64,
}

/// What is said by itself of these. Only what is still so, what nobody has before them and
/// what began a moment ago; and only to the device that speaks.
pub async fn announce(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(news): ApiJson<News>,
) -> Result<Json<Value>, ApiError> {
    if news.of.len() > MOST_NAMED {
        let reason = format!("at most {MOST_NAMED} can be asked for at once");
        return Err(ApiError::Invalid(reason));
    }
    state
        .activity_limit
        .speak(user.id, std::time::Instant::now())?;
    may_read(&state, user.id).await?;
    if voice::speaker(&state.pool, user.id).await? != Some(news.device) {
        return Ok(reading(&[], Some("elsewhere")));
    }
    let wants = voice::speak(&state.pool, user.id).await?.states;
    let names = systems::names(&state.pool, &user).await?;
    let connected = state.hub.connected();
    let connection = |system| {
        let one = connected.iter().find(|one| one.system == system);
        one.map(|one| one.connection)
    };
    let of = news.of.iter();
    let of: Vec<Seen> = of
        .map(|one| Seen {
            system: SystemId(one.system),
            terminal: crate::terminals::TerminalId(one.terminal),
            change: one.change,
        })
        .collect();
    let now = Utc::now();
    let timing = &state.report_timing;
    let all = state.reports.of(user.id, &names, connection, now, timing);
    let new = state.reports.to_say(user.id, all, &of, now, timing);
    let texts = new
        .iter()
        .filter(|report| wants.iter().any(|one| one.is(report.state)));
    let texts = texts.filter_map(|report| {
        speech::announcement(
            report.name.as_deref(),
            &report.system_name,
            report.state,
            report.reason,
        )
    });
    let texts: Vec<String> = texts.collect();
    let texts = match texts.len() {
        0 => return Ok(reading(&[], None)),
        1..=MOST_AT_ONCE => texts,
        more => vec![speech::summary(more)],
    };
    // Nobody is asked anything by an announcement: until they have confirmed a voice
    // service, the device says it.
    let no_voices = news.no_voices;
    let mouth = match mouth(&state, user.id, news.on_device, no_voices).await? {
        Mouth::Untold(_) if no_voices => mouth(&state, user.id, true, no_voices).await?,
        other => other,
    };
    Ok(match mouth {
        Mouth::Stands(voice, why, service) => {
            let read = of_service(&state, user.id, What::News, voice, own::NAME, &texts);
            standing_in(read, why, service.as_deref())
        }
        Mouth::Service(voice, name) => {
            of_service(&state, user.id, What::News, voice, &name, &texts)
        }
        Mouth::Trouble(trouble, name) => in_its_place(&texts, trouble.as_str(), &name),
        _ => reading(&texts, None),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speaker {
    device: Uuid,
    speaks: bool,
}

/// From now on this device speaks and no other, or it does no more.
pub async fn set_speaker(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<Speaker>,
) -> Result<StatusCode, ApiError> {
    if new.speaks {
        may_read(&state, user.id).await?;
    }
    let context = "cannot save which device speaks";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state
        .activity_limit
        .change(user.id, std::time::Instant::now())?;
    voice::set_speaker(&mut tx, user.id, new.device, new.speaks).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
