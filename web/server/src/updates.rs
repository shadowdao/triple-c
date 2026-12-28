//! Updates of systems: of the VM, the workspace and Claude Code.
//!
//! The work is done in the VM by `updates/triple-c-update`.

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::activity::Actor;
use crate::editor::IDLE;
use crate::error::ApiError;
use crate::jobs::{self, JobId, JobKind};
use crate::machines::{self, set_up, Power, Wanted};
use crate::platforms;
use crate::snapshots;
use crate::systems::{self, System, SystemId};
use facts::{Facts, Outcome, Said};

pub mod door;
pub mod due;
pub mod emergency;
pub mod facts;
pub mod in_use;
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
    /// An admin did not wait for the end.
    Stopped,
    /// Its VM is no longer in Proxmox.
    Gone,
}

const DPKG: &str = "Some updates could not be installed. The system can be used. Try again; if it \
                    does not work then either, a rebuild brings a new system and keeps your files.";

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

    /// Whether it has cost somebody something, and would do so again the next night.
    fn pauses(self) -> bool {
        matches!(
            self,
            Failure::Dpkg
                | Failure::Failed
                | Failure::Workspace
                | Failure::NoRestart
                | Failure::NotBack
        )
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
                 installed. Try again in a few minutes."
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
            Failure::Dpkg => DPKG,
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
                "The updates could not be made ready, or installing did not begin in time. \
                 Nothing was installed. Try again in a few minutes."
            }
            Failure::NotBack => {
                "The system did not come back after an update, so it was switched off. Start it \
                 again. If that does not help, a rebuild brings a new system and keeps your files."
            }
            Failure::Stopped => {
                "The system was stopped while updates were being installed. When it starts, it \
                 repairs itself, which can take some minutes. If it does not start, a rebuild \
                 brings a new system and keeps your files."
            }
            Failure::Gone => {
                "The system's machine is no longer in Proxmox, so it was not updated. Ask an \
                 administrator: they may have a backup of it. Without one, only deleting the \
                 system is left."
            }
        }
    }
}

impl Failure {
    /// [`Self::sentence`], with how many packages stayed old, if that is known.
    pub fn with_number(self, stayed: Option<u32>) -> String {
        match (self, stayed) {
            (Failure::Dpkg, Some(1)) => DPKG.replacen("Some updates", "One update", 1),
            (Failure::Dpkg, Some(count @ 2..)) => {
                DPKG.replacen("Some updates", &format!("{count} updates"), 1)
            }
            _ => self.sentence().into(),
        }
    }
}

/// Why a system is updated now, which says who may be interrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Why {
    /// Its owner wants it now, and was told what ends.
    Asked,
    Admin {
        even_if_in_use: bool,
    },
    /// It is its turn. If it is the `last` one, it is used whatever runs.
    Window {
        last: bool,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    },
    /// It was off, or has a new disk. Nobody is in it yet.
    Start,
    /// An admin has declared all updates urgent, so it is used whatever runs.
    Emergency,
}

impl Why {
    /// Whether nobody has asked for this one: it is only switched on for all.
    pub(crate) fn is_by_itself(self) -> bool {
        matches!(self, Why::Window { .. } | Why::Start)
    }
}

/// In the data of a job that has changed nothing because somebody works.
pub(crate) const PUT_OFF: &str = "put_off";

/// So many people whose systems did not come back stop the windows of a platform, unless one
/// came back in between. Several, or one who breaks their own would decide for all.
const MOST_LOST: i64 = 3;
/// And so many systems of one person stop them for theirs, also where nobody else is.
pub(crate) const MOST_LOST_OF_ONE: i64 = 3;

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
    /// How long after something happened in a terminal or at a port somebody still works.
    pub lately: Duration,
    /// The same for the editor, which goes on that long without a tab, with the programs in
    /// its terminals.
    pub editor_lately: Duration,
    /// How often the doors are compared with the database.
    pub doors: Duration,
    /// How long a system that has started may take before it begins to install. Then people
    /// get in as it is.
    pub start: Duration,
}

impl Default for UpdateTiming {
    fn default() -> UpdateTiming {
        UpdateTiming {
            every: Duration::from_secs(60),
            again: Duration::from_secs(5),
            answer: Duration::from_secs(2 * 60),
            prepare: Duration::from_secs(15 * 60),
            lately: Duration::from_secs(30 * 60),
            // It looks at the time only now and then.
            editor_lately: IDLE + Duration::from_secs(5 * 60),
            doors: Duration::from_secs(5),
            start: Duration::from_secs(5 * 60),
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
    /// The last one after which nothing is installed by itself for some days.
    pub paused_by: Option<Failure>,
    pub paused_at: Option<DateTime<Utc>>,
    pub terminals_ended: Option<i32>,
    pub put_off_since: Option<DateTime<Utc>>,
    pub last_turn_from: Option<DateTime<Utc>>,
    pub last_turn_until: Option<DateTime<Utc>>,
}

impl Known {
    /// For how long nothing is installed by itself after what has failed last.
    pub fn pause(&self, now: DateTime<Utc>) -> Option<due::Pause> {
        due::Pause::after(self.facts.as_deref(), self.paused_by, self.paused_at, now)
    }
}

/// For whom no window is used at present, because systems did not come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedFor {
    /// All on the platform, until an admin lets them go on.
    Everybody,
    /// One owner, until an update has worked in one of their systems.
    Owner,
}

/// `None` if nobody has asked it yet.
pub async fn known(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Known>> {
    sqlx::query_as(
        "SELECT facts, checked_at, updated_at, failure, failed_at, paused_by, paused_at,
                terminals_ended,
                put_off_since, last_turn_from, last_turn_until
         FROM system_updates WHERE system_id = $1",
    )
    .bind(system)
    .fetch_optional(db)
    .await
    .context("cannot look up what is known of a system's updates")
}

/// Saves what a system has said about itself. If it has nothing to install and that
/// `counts`, it has no failure any more, whoever installed it.
///
/// Whether it is done with an emergency follows from what it says, whatever `counts`.
pub(crate) async fn save(db: &PgPool, system: SystemId, said: &Said, counts: bool) -> Result<()> {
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
             last_turn_from = CASE WHEN $3 THEN NULL ELSE u.last_turn_from END,
             last_turn_until = CASE WHEN $3 THEN NULL ELSE u.last_turn_until END,
             failure = CASE WHEN $3 OR u.failure = $4 THEN NULL ELSE u.failure END,
             failed_at = CASE WHEN $3 OR u.failure = $4 THEN NULL ELSE u.failed_at END,
             paused_by = CASE WHEN $3 THEN NULL ELSE u.paused_by END,
             paused_at = CASE WHEN $3 THEN NULL ELSE u.paused_at END",
    )
    .bind(system)
    .bind(Json(&facts))
    .bind(counts && facts.is_up_to_date(now) == Some(true))
    .bind(Failure::NoDocker)
    .execute(db)
    .await
    .context("cannot save what a system said about its updates")?;
    emergency::note_done(db, system, &facts).await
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

/// Saves what came of an update for which the terminals ended. One that `counts` may still
/// have a failure, which is a hint then. Whoever has lost their work for one that did not
/// count does not lose it again the next night: they can put it off anew.
pub(crate) async fn save_end(
    db: impl PgExecutor<'_>,
    system: SystemId,
    failure: Option<Failure>,
    counts: bool,
    terminals_ended: i32,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO system_updates AS u
             (system_id, failure, failed_at, updated_at, terminals_ended, paused_by, paused_at)
         VALUES ($1, $2, CASE WHEN $2 IS NOT NULL THEN clock_timestamp() END,
                 CASE WHEN $3 THEN clock_timestamp() END, $4,
                 CASE WHEN $5 THEN $2 END, CASE WHEN $5 THEN clock_timestamp() END)
         ON CONFLICT (system_id) DO UPDATE SET
             failure = excluded.failure,
             failed_at = excluded.failed_at,
             updated_at = coalesce(excluded.updated_at, u.updated_at),
             put_off_since = NULL, last_turn_from = NULL, last_turn_until = NULL,
             terminals_ended = excluded.terminals_ended,
             paused_by = CASE WHEN $5 OR $3 OR $2 IS NULL
                 THEN excluded.paused_by ELSE u.paused_by END,
             paused_at = CASE WHEN $5 OR $3 OR $2 IS NULL
                 THEN excluded.paused_at ELSE u.paused_at END",
    )
    .bind(system)
    .bind(failure)
    .bind(counts)
    .bind(terminals_ended)
    .bind(failure.is_some_and(Failure::pauses))
    .execute(db)
    .await
    .context("cannot save what came of an update")?;
    Ok(())
}

/// By the database's clock, as all turns are.
pub async fn now(db: impl PgExecutor<'_>) -> Result<DateTime<Utc>> {
    let now = sqlx::query_scalar("SELECT clock_timestamp()").fetch_one(db);
    now.await.context("cannot look at the clock")
}

/// Whether windows are used for the systems of this owner on this platform.
pub async fn windows_stopped_for(
    db: impl PgExecutor<'_>,
    platform: Uuid,
    owner: Uuid,
) -> Result<Option<StoppedFor>> {
    let (all, one): (bool, bool) = sqlx::query_as(
        "SELECT updates_stopped_at IS NOT NULL,
                (SELECT count(*) FROM system_updates u JOIN systems s ON s.id = u.system_id
                     JOIN machines m ON m.system_id = s.id
                 WHERE m.platform_id = p.id AND s.owner_id = $2 AND u.lost_at IS NOT NULL) >= $3
         FROM platforms p WHERE id = $1",
    )
    .bind(platform)
    .bind(owner)
    .bind(MOST_LOST_OF_ONE)
    .fetch_one(db)
    .await
    .context("cannot look up whether windows are used on a platform")?;
    Ok(match (all, one) {
        (true, _) => Some(StoppedFor::Everybody),
        (false, true) => Some(StoppedFor::Owner),
        (false, false) => None,
    })
}

/// Windows are used on this platform again, for everybody. Says what it is called, if there
/// is one.
pub(crate) async fn let_go_on(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
) -> Result<Option<String>> {
    let context = "cannot let the updates of a platform go on";
    let name = sqlx::query_scalar(
        "UPDATE platforms SET updates_stopped_at = NULL WHERE id = $1 RETURNING name",
    )
    .bind(platform)
    .fetch_optional(&mut **tx)
    .await
    .context(context)?;
    sqlx::query(
        "UPDATE system_updates SET lost_at = NULL
         WHERE system_id IN (SELECT system_id FROM machines WHERE platform_id = $1)
             AND lost_at IS NOT NULL",
    )
    .bind(platform)
    .execute(&mut **tx)
    .await
    .context(context)?;
    Ok(name)
}

/// Whoever was told of a last turn is told anew: it was of a window that is another now.
pub(crate) async fn forget_last_turns(db: impl PgExecutor<'_>) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET last_turn_from = NULL, last_turn_until = NULL
         WHERE last_turn_from IS NOT NULL",
    )
    .execute(db)
    .await
    .context("cannot forget the last turns")?;
    Ok(())
}

/// Nothing is put off where nothing is installed by itself. The seven days begin anew if
/// that changes.
pub(crate) async fn forget_put_off(db: impl PgExecutor<'_>) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates
         SET put_off_since = NULL, last_turn_from = NULL, last_turn_until = NULL
         WHERE put_off_since IS NOT NULL",
    )
    .execute(db)
    .await
    .context("cannot forget what was put off")?;
    Ok(())
}

/// Somebody works, so its turn is over. Since when that is so stays, whatever happens.
pub(crate) async fn put_off(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query(
        "INSERT INTO system_updates (system_id, put_off_since) VALUES ($1, clock_timestamp())
         ON CONFLICT (system_id) DO UPDATE SET
             put_off_since = coalesce(system_updates.put_off_since, excluded.put_off_since)",
    )
    .bind(system)
    .execute(db)
    .await
    .context("cannot put an update off")?;
    Ok(())
}

/// It was due in the turn that began then, and there was no place or no time for it.
pub(crate) async fn had_no_turn(
    db: impl PgExecutor<'_>,
    system: SystemId,
    starts_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("UPDATE system_updates SET no_turn_at = $2 WHERE system_id = $1")
        .bind(system)
        .bind(starts_at)
        .execute(db)
        .await
        .context("cannot save that a system had no turn")?;
    Ok(())
}

/// The system did not come back from an update of a window. Says for whom no window is used
/// any more, if so.
pub(crate) async fn is_lost(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<Option<StoppedFor>> {
    let context = "cannot count the systems that did not come back";
    // Also the lock: of two at the same moment, the second counts the first.
    let of: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT p.id, s.owner_id FROM platforms p JOIN machines m ON m.platform_id = p.id
             JOIN systems s ON s.id = m.system_id
         WHERE s.id = $1 FOR UPDATE OF p",
    )
    .bind(system)
    .fetch_optional(&mut **tx)
    .await
    .context(context)?;
    let Some((platform, owner)) = of else {
        return Ok(None);
    };
    sqlx::query(
        "INSERT INTO system_updates (system_id, lost_at) VALUES ($1, clock_timestamp())
         ON CONFLICT (system_id) DO UPDATE SET lost_at = excluded.lost_at",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context(context)?;
    sqlx::query(
        "UPDATE platforms p SET updates_stopped_at = clock_timestamp()
         WHERE id = $1 AND updates_stopped_at IS NULL AND $2 <= (
             SELECT count(DISTINCT s.owner_id) FROM system_updates u
                 JOIN systems s ON s.id = u.system_id JOIN machines m ON m.system_id = s.id
             WHERE m.platform_id = p.id
                 AND u.lost_at > coalesce(p.updates_came_back_at, '-infinity'))",
    )
    .bind(platform)
    .bind(MOST_LOST)
    .execute(&mut **tx)
    .await
    .context(context)?;
    windows_stopped_for(&mut **tx, platform, owner).await
}

/// An update has worked in this system, or it needs none, so those of its owner are not lost any more. If it
/// was `of_window`, the next one on the platform that does not come back is the first again.
/// What an admin has to let go on stays stopped.
pub(crate) async fn came_back(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    of_window: bool,
) -> Result<()> {
    let context = "cannot save that a system came back";
    // First the platform, as in `is_lost`.
    if of_window {
        sqlx::query(
            "UPDATE platforms SET updates_came_back_at = clock_timestamp()
             WHERE id = (SELECT platform_id FROM machines WHERE system_id = $1)",
        )
        .bind(system)
        .execute(&mut **tx)
        .await
        .context(context)?;
    }
    sqlx::query(
        "UPDATE system_updates SET lost_at = NULL
         WHERE lost_at IS NOT NULL AND system_id IN (
             SELECT s.id FROM systems s JOIN machines m ON m.system_id = s.id
                 JOIN systems own ON own.owner_id = s.owner_id
                 JOIN machines its ON its.system_id = own.id AND its.platform_id = m.platform_id
             WHERE own.id = $1)",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context(context)?;
    Ok(())
}

/// Adds the job that updates this system now. All terminals end; `why` says whether that
/// depends on who works. What only Proxmox or the system knows, the job asks first.
pub async fn ask_update(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
    why: Why,
    actor: Actor,
) -> Result<JobId, ApiError> {
    let conflict = |text: &str| Err(ApiError::Conflict(text.into()));
    systems::lock(tx, system.id).await?;
    let Some(machine) = machines::find(&mut **tx, system.id).await? else {
        return conflict(
            "This service did not make this system, so it does not update it either. Update it \
             yourself, as you set it up.",
        );
    };
    let kind = platforms::kind_of(&mut **tx, system.id).await?;
    if kind.is_some_and(|kind| !kind.can().updates) {
        return conflict("This service does not update systems on this platform.");
    }
    if machine.restore_unfinished {
        return Err(snapshots::not_whole(tx, system.id).await?);
    }
    if !machine.data_ready || machine.failure.is_some() {
        return conflict("This system cannot be used, so it is not updated.");
    }
    if machine.wanted == Wanted::Stopped || machine.power == Some(Power::Stopped) {
        return conflict("This system is off. Start it first, then update it.");
    }
    // It is not ended for this: its repositories would never be cloned.
    let job = jobs::unfinished(&mut **tx, system.id).await?;
    if job.is_some_and(|job| set_up::is_for(&job)) {
        return conflict("Its set-up has not begun yet. Try again in a few minutes.");
    }
    jobs::enqueue(tx, system.id, JobKind::Update, json!({ "why": why }), actor).await
}

/// The system has another disk than before, so nothing that was known holds. Only since
/// when it is put off stays: nobody moves that by going back to a snapshot.
pub(crate) async fn forget(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET facts = NULL, checked_at = NULL, updated_at = NULL,
             failure = NULL, failed_at = NULL, terminals_ended = NULL,
             paused_by = NULL, paused_at = NULL WHERE system_id = $1",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context("cannot forget what was known of a system's updates")?;
    emergency::forget_done(tx, system).await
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
