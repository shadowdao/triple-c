//! Who may dictate and have answers read aloud, and what they have chosen for that.
//!
//! Nobody may dictate until an admin has allowed it for everybody or for a group. Reading
//! aloud is allowed at first. What is set for
//! groups counts for their members instead of what is set for everybody, and off wins among
//! them: nobody gets past a rule that forbids by being in another group too.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::dictation::Language;
use crate::reports::State;

/// What is set for everybody or for a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct Rule {
    pub dictation: bool,
    /// Whether answers and announcements may be read aloud.
    pub reading: bool,
}

/// What applies to `user`: each part is allowed only if all rules that count allow it.
pub async fn rule_of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Rule> {
    sqlx::query_as(
        "SELECT coalesce(
             bool_and(dictation) FILTER (WHERE oidc_group IS NOT NULL),
             bool_and(dictation) FILTER (WHERE oidc_group IS NULL),
             false
         ) AS dictation,
         coalesce(
             bool_and(reading) FILTER (WHERE oidc_group IS NOT NULL),
             bool_and(reading) FILTER (WHERE oidc_group IS NULL),
             false
         ) AS reading
         FROM voice_rules
         WHERE oidc_group IS NULL
             OR oidc_group = ANY(SELECT unnest(groups) FROM users WHERE id = $1)",
    )
    .bind(user)
    .fetch_one(db)
    .await
    .context("cannot look up what a user may do with voice")
}

/// Whether `user` may dictate, if there is a speech container.
pub async fn may_dictate(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool> {
    Ok(rule_of(db, user).await?.dictation)
}

/// All rules: first that for everybody, then those of groups by their names.
pub async fn list(pool: &PgPool) -> Result<Vec<(Option<String>, Rule)>> {
    let rows: Vec<(Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT oidc_group, dictation, reading FROM voice_rules ORDER BY oidc_group NULLS FIRST",
    )
    .fetch_all(pool)
    .await
    .context("cannot list who may dictate")?;
    let rules = rows.into_iter();
    Ok(rules
        .map(|(group, dictation, reading)| (group, Rule { dictation, reading }))
        .collect())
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
    sqlx::query_as(
        "SELECT dictation, reading FROM voice_rules WHERE oidc_group IS NOT DISTINCT FROM $1",
    )
    .bind(group)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up who may dictate")
}

pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
    rule: &Rule,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO voice_rules (oidc_group, dictation, reading) VALUES ($1, $2, $3)
         ON CONFLICT (oidc_group) DO UPDATE SET dictation = $2, reading = $3",
    )
    .bind(group)
    .bind(rule.dictation)
    .bind(rule.reading)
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
    /// `None` for the one that the browser takes by itself.
    #[serde(deserialize_with = "Option::deserialize")]
    pub voice: Option<DeviceVoice>,
    /// Which states are announced.
    pub states: Vec<Announced>,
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
