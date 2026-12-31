//! Who may dictate, have answers read aloud and talk with Claude, and what they have chosen for
//! that.
//!
//! Nobody may dictate or call until an admin has allowed it for everybody or for a group. Reading
//! aloud is allowed at first. What is set for
//! groups counts for their members instead of what is set for everybody, and off wins among
//! them: nobody gets past a rule that forbids by being in another group too.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::dictation::Language;
use crate::reports::State;

pub mod counts;
pub mod own;
pub mod services;
pub mod speak;

/// What a person may have spoken in a month at first.
pub const CHARACTERS: i32 = 100_000;

/// What is set for everybody or for a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub dictation: bool,
    /// Whether answers and announcements may be read aloud.
    pub reading: bool,
    /// Whether that may be by voices of voice services.
    pub service_voices: bool,
    /// By which of them, or `None` for all. Some may be gone.
    pub services: Option<BTreeSet<Uuid>>,
    /// How many characters each person may have spoken there in a month. 0 for no limit.
    pub speak_characters: i32,
    /// Whether they may be read by the voice of this installation's own server, which none of
    /// the three before is about.
    pub own_voice: bool,
    /// Whether they may talk with Claude Code in its terminals: see [`crate::calls`].
    pub calls: bool,
}

#[derive(FromRow)]
struct Row {
    oidc_group: Option<String>,
    dictation: bool,
    reading: bool,
    service_voices: bool,
    services: Option<Vec<Uuid>>,
    speak_characters: i32,
    own_voice: bool,
    calls: bool,
}

impl Row {
    fn apart(self) -> (Option<String>, Rule) {
        let rule = Rule {
            dictation: self.dictation,
            reading: self.reading,
            service_voices: self.service_voices,
            services: self.services.map(BTreeSet::from_iter),
            speak_characters: self.speak_characters,
            own_voice: self.own_voice,
            calls: self.calls,
        };
        (self.oidc_group, rule)
    }
}

impl Rule {
    /// Whether voices of this service may be used.
    pub fn has(&self, service: Uuid) -> bool {
        if service == own::ID {
            return self.own_voice;
        }
        let is_in = |all: &BTreeSet<Uuid>| all.contains(&service);
        self.service_voices && self.services.as_ref().is_none_or(is_in)
    }

    /// Only what both allow.
    fn and(self, other: Rule) -> Rule {
        Rule {
            dictation: self.dictation && other.dictation,
            reading: self.reading && other.reading,
            service_voices: self.service_voices && other.service_voices,
            services: match (self.services, other.services) {
                (Some(one), Some(other)) => Some(&one & &other),
                (one, other) => one.or(other),
            },
            speak_characters: match (self.speak_characters, other.speak_characters) {
                (0, one) | (one, 0) => one,
                (one, other) => one.min(other),
            },
            own_voice: self.own_voice && other.own_voice,
            calls: self.calls && other.calls,
        }
    }
}

/// What applies to `user`: of each part what the strictest of the rules says that count.
pub async fn rule_of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Rule> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT * FROM voice_rules
         WHERE oidc_group IS NULL
             OR oidc_group = ANY(SELECT unnest(groups) FROM users WHERE id = $1)",
    )
    .bind(user)
    .fetch_all(db)
    .await
    .context("cannot look up what a user may do with voice")?;
    let has_group = rows.iter().any(|row| row.oidc_group.is_some());
    let count = rows
        .into_iter()
        .filter(|row| row.oidc_group.is_some() == has_group);
    let rule = count.map(|row| row.apart().1).reduce(Rule::and);
    // There is always one for everybody.
    rule.context("there is no rule for voice")
}

/// Whether `user` may dictate, if there is a speech container.
pub async fn may_dictate(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool> {
    Ok(rule_of(db, user).await?.dictation)
}

/// All rules: first that for everybody, then those of groups by their names.
pub async fn list(pool: &PgPool) -> Result<Vec<(Option<String>, Rule)>> {
    let rows: Vec<Row> =
        sqlx::query_as("SELECT * FROM voice_rules ORDER BY oidc_group NULLS FIRST")
            .fetch_all(pool)
            .await
            .context("cannot list who may dictate")?;
    Ok(rows.into_iter().map(Row::apart).collect())
}

/// What is set for `group`, or for everybody. No other change can be made to any rule
/// until the transaction ends.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
) -> Result<Option<Rule>> {
    sqlx::query("LOCK TABLE voice_rules IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock who may dictate")?;
    let row: Option<Row> =
        sqlx::query_as("SELECT * FROM voice_rules WHERE oidc_group IS NOT DISTINCT FROM $1")
            .bind(group)
            .fetch_optional(&mut **tx)
            .await
            .context("cannot look up who may dictate")?;
    Ok(row.map(|row| row.apart().1))
}

pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
    rule: &Rule,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO voice_rules
             (oidc_group, dictation, reading, service_voices, services, speak_characters,
              own_voice, calls)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (oidc_group) DO UPDATE
         SET dictation = $2, reading = $3, service_voices = $4, services = $5,
             speak_characters = $6, own_voice = $7, calls = $8",
    )
    .bind(group)
    .bind(rule.dictation)
    .bind(rule.reading)
    .bind(rule.service_voices)
    .bind(rule.services.as_ref().map(Vec::from_iter))
    .bind(rule.speak_characters)
    .bind(rule.own_voice)
    .bind(rule.calls)
    .execute(&mut **tx)
    .await
    .context("cannot save who may dictate")?;
    Ok(())
}

/// Its members may again what everybody may, or their other groups.
pub async fn remove(tx: &mut Transaction<'_, Postgres>, group: &str) -> Result<()> {
    sqlx::query("DELETE FROM voice_rules WHERE oidc_group = $1")
        .bind(group)
        .execute(&mut **tx)
        .await
        .context("cannot remove a rule for voice")?;
    Ok(())
}

/// What a person speaks, or `None` to find out each time.
pub async fn language(db: impl PgExecutor<'_>, user: Uuid) -> Result<Option<Language>> {
    let chosen: Option<Option<String>> =
        sqlx::query_scalar("SELECT dictation_language FROM preferences WHERE user_id = $1")
            .bind(user)
            .fetch_optional(db)
            .await
            .context("cannot look up a user's language")?;
    Ok(chosen.flatten().and_then(|code| Language::of(&code)))
}

pub async fn choose_language(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    language: Option<Language>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO preferences (user_id, dictation_language) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET dictation_language = $2",
    )
    .bind(user)
    .bind(language.map(Language::code))
    .execute(&mut **tx)
    .await
    .context("cannot save a user's language")?;
    Ok(())
}

/// What a person wants to hear, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speak {
    /// `None` for the one that the browser takes by itself, or if nothing was chosen.
    #[serde(deserialize_with = "Option::deserialize")]
    pub voice: Option<DeviceVoice>,
    /// Which states are announced.
    pub states: Vec<Announced>,
    /// A voice of a voice service instead. That of the device is for when it cannot be had.
    #[serde(default)]
    pub service: Option<ServiceVoice>,
    /// The device is to speak, with whatever voice its browser takes. Without this and without
    /// a voice nothing was chosen, and [`own`] speaks if there is one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_device: bool,
}

impl Speak {
    /// The voice of a voice service that is to speak, and whether it was chosen.
    pub fn by_service(self, has_own: bool) -> Option<(ServiceVoice, bool)> {
        let has_chosen = self.voice.is_some() || self.on_device;
        match self.service {
            Some(chosen) => Some((chosen, true)),
            None if has_own && !has_chosen => Some((ServiceVoice::own(), false)),
            None => None,
        }
    }
}

/// A voice of a voice service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceVoice {
    pub service: Uuid,
    /// What it is called there.
    pub voice: String,
}

impl ServiceVoice {
    /// What speaks if nothing was chosen.
    pub fn own() -> ServiceVoice {
        ServiceVoice {
            service: own::ID,
            voice: own::VOICE.into(),
        }
    }
}

/// One of a browser's voices. Another device may have none of that name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceVoice {
    pub name: String,
    /// As the browser says it, such as `de-DE`.
    pub language: String,
}

/// A state that is said by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Announced {
    Done,
    NeedsYou,
    Failed,
}

impl Announced {
    pub const ALL: [Announced; 3] = [Announced::Done, Announced::NeedsYou, Announced::Failed];

    pub fn is(self, state: State) -> bool {
        state
            == match self {
                Announced::Done => State::Done,
                Announced::NeedsYou => State::NeedsYou,
                Announced::Failed => State::Failed,
            }
    }
}

impl Default for Speak {
    fn default() -> Speak {
        Speak {
            voice: None,
            states: Announced::ALL.into(),
            service: None,
            on_device: false,
        }
    }
}

pub async fn speak(db: impl PgExecutor<'_>, user: Uuid) -> Result<Speak> {
    let chosen: Option<Option<Json<Speak>>> =
        sqlx::query_scalar("SELECT speak FROM preferences WHERE user_id = $1")
            .bind(user)
            .fetch_optional(db)
            .await
            .context("cannot look up what a user wants to hear")?;
    Ok(chosen
        .flatten()
        .map_or_else(Speak::default, |Json(speak)| speak))
}

pub async fn choose_speak(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    speak: &Speak,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO preferences (user_id, speak) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET speak = $2",
    )
    .bind(user)
    .bind(Json(speak))
    .execute(&mut **tx)
    .await
    .context("cannot save what a user wants to hear")?;
    Ok(())
}

/// The one device of a person that says announcements, so that never two do.
pub async fn speaker(db: impl PgExecutor<'_>, user: Uuid) -> Result<Option<Uuid>> {
    let device: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT speaks_on FROM preferences WHERE user_id = $1")
            .bind(user)
            .fetch_optional(db)
            .await
            .context("cannot look up which device speaks")?;
    Ok(device.flatten())
}

/// `device` speaks instead of any other, or it does no more: another one goes on.
pub async fn set_speaker(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    device: Uuid,
    speaks: bool,
) -> Result<()> {
    let change = match speaks {
        true => {
            "INSERT INTO preferences (user_id, speaks_on) VALUES ($1, $2)
             ON CONFLICT (user_id) DO UPDATE SET speaks_on = $2"
        }
        false => "UPDATE preferences SET speaks_on = NULL WHERE user_id = $1 AND speaks_on = $2",
    };
    sqlx::query(change)
        .bind(user)
        .bind(device)
        .execute(&mut **tx)
        .await
        .context("cannot save which device speaks")?;
    Ok(())
}
