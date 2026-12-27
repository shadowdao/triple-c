//! Updates of systems: of the VM, the workspace and Claude Code.
//!
//! The work is done in the VM by `updates/triple-c-update`.

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::types::Json;
use sqlx::PgExecutor;

use crate::systems::SystemId;
use facts::{Facts, Outcome, Said};

pub mod facts;
pub mod look;
pub mod rules;
pub mod send;
pub mod window;

/// Why a system is not up to date, or nobody knows. What a system says itself is never
/// quoted: these words are all that there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Failure {
    NoDocker,
    NoAnswer,
    NoNetwork,
    NoRoom,
    Locked,
    Source,
    Dpkg,
    CutOff,
    Failed,
    Workspace,
    NoRestart,
    NotBegun,
    NotBack,
}

impl Failure {
    /// `None` if it went well.
    pub fn of(outcome: Outcome) -> Option<Failure> {
        Some(match outcome {
            Outcome::Ok => return None,
            Outcome::NoNetwork => Failure::NoNetwork,
            Outcome::NoRoom => Failure::NoRoom,
            Outcome::Locked => Failure::Locked,
            Outcome::Source => Failure::Source,
            Outcome::Dpkg => Failure::Dpkg,
            Outcome::CutOff | Outcome::Interrupted => Failure::CutOff,
            Outcome::Failed => Failure::Failed,
            Outcome::Workspace => Failure::Workspace,
            Outcome::NoRestart => Failure::NoRestart,
        })
    }

    /// For somebody who has never looked after such a system.
    pub fn sentence(self) -> &'static str {
        match self {
            Failure::NoDocker => {
                "The service cannot look for updates here: the system's own Docker cannot be \
                 reached. A rebuild puts that right and keeps your files."
            }
            Failure::NoAnswer => {
                "The system did not answer when it was asked about its updates. Nothing was \
                 changed. Try again in a few minutes."
            }
            Failure::NoNetwork => {
                "The updates could not be downloaded. The system may have no internet \
                 connection, or the servers with the updates may be busy. Nothing was changed. \
                 Try again later."
            }
            Failure::NoRoom => {
                "There is not enough free space for the updates: at least 2 GB are needed \
                 outside your files. Nothing was changed. Docker images that you no longer use \
                 often take the most: `docker system df` shows how much."
            }
            Failure::Locked => {
                "Something else was installing software all the time. Nothing was changed. Try \
                 again in a few minutes."
            }
            Failure::Source => {
                "One of the places that the system gets its software from does not answer. All \
                 the others were used."
            }
            Failure::Dpkg => "Some updates could not be installed. The system can be used.",
            Failure::CutOff => {
                "The update was cut off, and the system has repaired itself. Update it once \
                 more to be sure that all is there."
            }
            Failure::Failed => {
                "The update did not work. Try again; if it does not work then either, a rebuild \
                 brings a new system and keeps your files."
            }
            Failure::Workspace => {
                "The machine was updated, but the workspace, in which you work, was not. Update \
                 once more."
            }
            Failure::NoRestart => {
                "All updates are installed, but the system has not started anew, and only then \
                 are they all in use. Stop it and start it again when it suits you."
            }
            Failure::NotBegun => {
                "The update did not begin in time, so it was called off. Nothing was changed. \
                 Try again in a few minutes."
            }
            Failure::NotBack => {
                "The system did not come back after an update. A rebuild keeps your files."
            }
        }
    }
}

/// How long things are waited for. The defaults are for everything but tests.
#[derive(Debug, Clone, Copy)]
pub struct UpdateTiming {
    /// How often the systems that are due are looked for.
    pub every: Duration,
    /// How long after a question the same is asked again.
    pub again: Duration,
    /// How long a system that is only looked at is asked again for an answer.
    pub answer: Duration,
    /// How long downloading may take. The kit itself ends it after 10 minutes.
    pub prepare: Duration,
}

impl Default for UpdateTiming {
    fn default() -> UpdateTiming {
        UpdateTiming {
            every: Duration::from_secs(60),
            again: Duration::from_secs(5),
            answer: Duration::from_secs(2 * 60),
            prepare: Duration::from_secs(15 * 60),
        }
    }
}

/// What is saved about the updates of a system.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Known {
    pub facts: Option<Json<Facts>>,
    pub checked_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub failure: Option<Failure>,
    pub failed_at: Option<DateTime<Utc>>,
    pub terminals_ended: Option<i32>,
}

/// `None` if nobody has asked it yet.
pub async fn known(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Known>> {
    sqlx::query_as(
        "SELECT facts, checked_at, updated_at, failure, failed_at, terminals_ended
         FROM system_updates WHERE system_id = $1",
    )
    .bind(system)
    .fetch_optional(db)
    .await
    .context("cannot look up what is known of a system's updates")
}

/// Saves what a system has said about itself. One that has nothing to install has no
/// failure any more, whoever installed it.
pub(crate) async fn save(db: impl PgExecutor<'_>, system: SystemId, said: &Said) -> Result<()> {
    let now = Utc::now();
    let facts = Facts::of(said, now);
    sqlx::query(
        "INSERT INTO system_updates AS u (system_id, facts, checked_at, updated_at)
         VALUES ($1, $2, clock_timestamp(), CASE WHEN $3 THEN clock_timestamp() END)
         ON CONFLICT (system_id) DO UPDATE SET
             facts = excluded.facts,
             checked_at = excluded.checked_at,
             updated_at = coalesce(excluded.updated_at, u.updated_at),
             put_off_since = CASE WHEN $3 THEN NULL ELSE u.put_off_since END,
             failure = CASE WHEN $3 OR u.failure = $4 THEN NULL ELSE u.failure END,
             failed_at = CASE WHEN $3 OR u.failure = $4 THEN NULL ELSE u.failed_at END",
    )
    .bind(system)
    .bind(Json(&facts))
    .bind(facts.is_up_to_date(now) == Some(true))
    .bind(Failure::NoDocker)
    .execute(db)
    .await
    .context("cannot save what a system said about its updates")?;
    Ok(())
}

/// What is known of the system stays.
pub(crate) async fn save_failure(
    db: impl PgExecutor<'_>,
    system: SystemId,
    failure: Failure,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO system_updates (system_id, failure, failed_at)
         VALUES ($1, $2, clock_timestamp())
         ON CONFLICT (system_id) DO UPDATE SET
             failure = excluded.failure, failed_at = excluded.failed_at",
    )
    .bind(system)
    .bind(failure)
    .execute(db)
    .await
    .context("cannot save why a system was not updated")?;
    Ok(())
}

/// The system has another disk than before, so nothing that was known holds. Only since
/// when it is put off stays: nobody moves that by going back to a snapshot.
pub(crate) async fn forget(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET facts = NULL, checked_at = NULL, updated_at = NULL,
             failure = NULL, failed_at = NULL, terminals_ended = NULL WHERE system_id = $1",
    )
    .bind(system)
    .execute(db)
    .await
    .context("cannot forget what was known of a system's updates")?;
    Ok(())
}

/// The kit as it is sent, without its comments: it goes in a variable of the environment, and
/// they are a fifth of it. It stays the same program: see `tests/update_facts.rs`.
pub fn kit() -> &'static str {
    static KIT: LazyLock<String> =
        LazyLock::new(|| without_comments(include_str!("updates/triple-c-update")));
    &KIT
}

/// Only for how the kit is written: comments on lines of their own, and docstrings that
/// begin a line. Another text of several lines with a line that begins with `#` would be
/// damaged; the test would notice.
fn without_comments(program: &str) -> String {
    const QUOTES: &str = "\"\"\"";
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut lines = program.lines();
    // Which program runs it.
    let mut sent = format!("{}\n", lines.next().unwrap_or_default());
    let mut in_text = false;
    // How far a docstring was indented after which nothing has come yet.
    let mut only = None;
    while let Some(line) = lines.next() {
        let begins = line.trim_start();
        if !in_text {
            if begins.is_empty() || begins.starts_with('#') {
                continue;
            }
            if let Some(rest) = begins.strip_prefix(QUOTES) {
                if !rest.contains(QUOTES) {
                    lines.by_ref().find(|line| line.contains(QUOTES));
                }
                only = Some(indent(line));
                continue;
            }
            // It was all that there was.
            if let Some(was) = only.take().filter(|was| indent(line) < *was) {
                sent += &format!("{:was$}pass\n", "");
            }
        }
        in_text ^= line.matches(QUOTES).count() % 2 == 1;
        sent += line;
        sent.push('\n');
    }
    sent
}
