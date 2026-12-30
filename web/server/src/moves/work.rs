//! What moves have to do in their systems and what takes longer than a request: unpacking,
//! placing, taking back, and removing what is left of one that has ended. It is in the
//! database first. So it goes on when the service starts again, or when the system is back:
//! while that is away or nobody gets in, nothing is asked of it and nothing is lost.
//!
//! The program is started and then asked how far it is. If it is ended from outside, such as
//! by a restart of the system, it is started again, but only [`MOST_TRIES`] times.
//!
//! With the files of a project (format 2) it can take long, so what was cut off after it got
//! further does not count as a try. And if these files cannot be taken back, that is given up in
//! the end, which leaves them where people see them.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::program::{Answer, By, Counts, Disk, Failed, Fault, Program, Stage, Sum, TakenBack};
use super::program::{Work, WITH_FILES};
use super::{hold, MoveId, State};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::systems::{System, SystemId};
use crate::{users, AppState};

/// How often something is begun: once, and three times more if it was cut off.
const MOST_TRIES: i32 = 4;
/// How often after that taking files back is given up, which can be cut off too.
const MOST_ENDS: i32 = 3;
/// How often in all, however much further it gets each time: only the system says that it does.
/// What takes its time ends when git had half an hour, so this is more than four days.
const MOST_STARTS: i32 = 200;
/// How many systems are asked at once. One that does not answer keeps nobody else waiting.
const MOST_AT_ONCE: usize = 8;
/// More than there ever is between two looks at something that works.
const LATELY: Duration = Duration::from_secs(60);
/// The longest between two looks at what a move left in a system that does not do its part.
const LONGEST: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, sqlx::FromRow)]
struct Row {
    id: MoveId,
    system_id: SystemId,
    owner_id: Uuid,
    state: State,
    format: i32,
    work: Option<Work>,
    unpacked: i32,
    bundle_sha256: Option<String>,
    bundle_size: Option<i64>,
    tries: i32,
    begun_at: Option<DateTime<Utc>>,
    failed_at: Option<f64>,
    plan_files: Option<i64>,
    plan_bytes: Option<i64>,
    is_placed: bool,
    /// Whether it was taken back before.
    is_back: bool,
    /// The most that was done whenever it was begun.
    steps: Option<i64>,
    /// How often it was begun since somebody asked for it.
    starts: i32,
}

/// Looks after all moves until the service stops.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let mut at_work = JoinSet::new();
    let mut busy = HashSet::new();
    let mut last = Instant::now();
    loop {
        // Whoever has something new to do says so. Only systems come back without a word, and
        // while there was nothing for a while, that is seen a little later.
        let look = state.move_timing.look;
        let wait = if last.elapsed() < LATELY {
            look
        } else {
            3 * look
        };
        match due(&state, &busy).await {
            Ok(rows) => {
                if !rows.is_empty() {
                    last = Instant::now();
                }
                for row in rows.into_iter().take(MOST_AT_ONCE - at_work.len()) {
                    busy.insert(row.owner_id);
                    let state = state.clone();
                    at_work.spawn(async move {
                        let owner = row.owner_id;
                        if let Err(error) = go_on(&state, row).await {
                            tracing::error!("{error:#}");
                        }
                        owner
                    });
                }
            }
            Err(error) => tracing::error!("{error:#}"),
        }
        tokio::select! {
            () = stopping.cancelled() => return,
            Some(done) = at_work.join_next() => match done {
                Ok(owner) => {
                    busy.remove(&owner);
                }
                // Whose it was is not said.
                Err(_) => {
                    tracing::error!("looking after a move broke off");
                    at_work.shutdown().await;
                    busy.clear();
                }
            },
            () = state.wake_moves.notified(), if at_work.len() < MOST_AT_ONCE => {}
            () = sleep(wait) => {}
        }
    }
}

/// Of each user one, whose system is connected and lets people in: also what is left to
/// remove waits for that, and does not get in the way of updates. Whoever has waited longest
/// comes first, so that nobody's system can keep the others from their turn.
async fn due(state: &AppState, busy: &HashSet<Uuid>) -> Result<Vec<Row>> {
    let doors = state.hub.connected().into_iter().map(|one| one.system);
    let open = doors.filter(|system| state.hub.shut(*system).is_none());
    let open: Vec<Uuid> = open.map(|system| system.0).collect();
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let busy: Vec<Uuid> = busy.iter().copied().collect();
    sqlx::query_as(
        "SELECT * FROM (SELECT DISTINCT ON (m.owner_id) m.id, m.system_id, m.owner_id, m.state,
             m.format, m.steps, m.starts, m.work, m.unpacked, m.bundle_sha256, m.bundle_size,
             m.tries, m.begun_at, m.failed_at, m.plan_files, m.plan_bytes, m.placed IS NOT NULL AS is_placed,
             m.back IS NOT NULL AS is_back, m.look_at
         FROM moves m JOIN systems s ON s.id = m.system_id AND s.owner_id = m.owner_id
             JOIN users u ON u.id = m.owner_id AND NOT u.blocked
         WHERE m.system_id = ANY($1) AND m.owner_id <> ALL($2)
             AND (m.work IS NOT NULL OR m.left_over AND m.state NOT IN ('waiting', 'open'))
             AND (m.look_at IS NULL OR m.look_at <= $3)
         ORDER BY m.owner_id, m.look_at NULLS FIRST, m.id) due
         ORDER BY look_at NULLS FIRST, id",
    )
    .bind(open)
    .bind(busy)
    .bind(Utc::now())
    .fetch_all(&state.pool)
    .await
    .context("cannot look for moves with something to do")
}

/// One look at a move, and what follows from it.
async fn go_on(state: &AppState, row: Row) -> Result<()> {
    let Ok(client) = state.hub.agent(row.system_id) else {
        // It has just gone. It is due again when it is back.
        return later(state, &row, state.move_timing.again, false).await;
    };
    let program = Program {
        client,
        has_files: state.copies_files || row.format == WITH_FILES,
    };
    let look = Look {
        state,
        row,
        program,
    };
    match look.row.work {
        Some(work) => look.at(work).await,
        None => look.clean_up().await,
    }
}

struct Look<'a> {
    state: &'a AppState,
    row: Row,
    program: Program,
}

impl Look<'_> {
    async fn ask(&self, verb: &str) -> Option<Answer> {
        let id = self.row.id.0.to_string();
        let arguments = [verb, &id];
        let ask = self.program.ask(By::Service, &arguments);
        // A `cancel` waits up to ten seconds for what it stops.
        let answer = timeout(self.state.move_timing.answer, ask).await;
        // Why is of no use to anybody: the same is asked again.
        answer.ok()?.ok()
    }

    async fn at(&self, work: Work) -> Result<()> {
        let row = &self.row;
        let Some(answer) = self.ask("state").await else {
            // It may be on its way out, or nothing sensible is there.
            if row.tries >= MOST_TRIES {
                return self.failed(work, Failure::of(Fault::Unexpected)).await;
            }
            return later(self.state, row, self.back_off(), true).await;
        };
        match answer.error {
            None => {}
            Some(Fault::NoMove) => return self.gone(work).await,
            // It says so each time: somebody has to hear why.
            Some(fault) if row.tries >= MOST_TRIES => {
                let why = answer.why;
                return self
                    .failed(
                        work,
                        Failure {
                            why,
                            ..Failure::of(fault)
                        },
                    )
                    .await;
            }
            Some(_) => return later(self.state, row, self.back_off(), true).await,
        }
        let unpacked = answer.unpacked.unwrap_or_default().bundles;
        let next = row.unpacked.unsigned_abs() + 1;
        let steps = answer.steps.map(|steps| steps.min(i64::MAX as u64) as i64);
        let steps = steps.max(row.steps);
        // Of one that is taken back again, this may still be from the time before. If it had
        // come to its end once more, that would be a step.
        let is_from_before =
            row.is_back && (row.begun_at.is_none() || steps.is_some() && steps == row.steps);
        match (work, answer.state) {
            (Work::Unpack, Some(Stage::Sending)) if unpacked == next => {
                return self.unpacked().await;
            }
            (Work::Unpack | Work::Place, Some(Stage::Sending)) if unpacked != next - 1 => {
                return self.went_back(work, unpacked).await;
            }
            // It says so first, and then removes what it does not need any more.
            (Work::Place, Some(Stage::Done)) | (Work::TakeBack, Some(Stage::TakenBack))
                if answer.working => {}
            (Work::Place, Some(Stage::Done)) => return self.placed(&answer).await,
            (Work::TakeBack, Some(Stage::TakenBack)) if is_from_before => {}
            (Work::TakeBack, Some(Stage::TakenBack)) => return self.taken_back(&answer).await,
            (Work::TakeBack, Some(Stage::Sending | Stage::Cancelled)) => {
                return self.never_placed().await;
            }
            (Work::Unpack | Work::Place, Some(Stage::TakingBack | Stage::TakenBack)) => {
                return self.is_taken_back_already().await;
            }
            _ => {}
        }
        if answer.working {
            self.has_come_to(steps).await?;
            return later(self.state, row, self.pace(), false).await;
        }
        // The one from before the start is not news.
        let last = answer.failed.as_ref().map(|failed| failed.at);
        let (new, known) = match answer.failed.filter(|failed| failed.verb == work) {
            Some(failed) if row.begun_at.is_none() => (None, Some(failed)),
            failed => (failed.filter(|one| Some(one.at) != row.failed_at), None),
        };
        let is_before_placing = answer.state == Some(Stage::Sending);
        let tries = match steps > row.steps {
            // Then it goes on as if it had got no further, and comes to an end.
            _ if row.starts >= MOST_STARTS => row.tries.max(MOST_TRIES),
            true => 0,
            false => row.tries,
        };
        // Files of a project are never left behind in our own folder, however often it fails.
        let can_be_ended = work == Work::TakeBack
            && row.format == WITH_FILES
            && answer.state == Some(Stage::TakingBack);
        if let Some(failed) = new {
            // The program gets further each time, however long it takes in the end. One that says
            // so and does not is not begun for ever.
            if row.format == WITH_FILES && failed.is_only_time() && tries < MOST_TRIES {
                return self.begin(work, last, tries, steps).await;
            }
            if can_be_ended && tries < MOST_TRIES + MOST_ENDS {
                return self.wait_after(&failed, tries, steps).await;
            }
            let failure = Failure::from(failed);
            return self
                .failed(
                    work,
                    Failure {
                        is_before_placing,
                        ..failure
                    },
                )
                .await;
        }
        if self.has_just_begun() {
            return later(self.state, row, self.state.move_timing.look, false).await;
        }
        if row.state != State::Open && work == Work::Place && is_before_placing {
            // It ended before anything was placed. Then nothing is.
            return self.give_up_work().await;
        }
        if tries >= MOST_TRIES + if can_be_ended { MOST_ENDS } else { 0 } {
            // If nothing was begun since it failed, that is still the reason, and nothing was cut off.
            let failure = known.map_or_else(|| Failure::of(Fault::CutOff), Failure::from);
            return self
                .failed(
                    work,
                    Failure {
                        is_before_placing,
                        ..failure
                    },
                )
                .await;
        }
        self.begin(work, last, tries, steps).await
    }

    /// Then it may not be seen to work yet.
    fn has_just_begun(&self) -> bool {
        self.row.tries > 0 && self.since_begun() < self.state.move_timing.grace
    }

    /// So that people see that it is not stuck.
    async fn has_come_to(&self, steps: Option<i64>) -> Result<()> {
        if steps.is_none() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE moves SET steps_seen = $3
             WHERE id = $1 AND work = $2 AND steps_seen IS DISTINCT FROM $3",
        )
        .bind(self.row.id)
        .bind(self.row.work)
        .bind(steps)
        .execute(&self.state.pool)
        .await
        .context("cannot save how far a system is with a move")?;
        Ok(())
    }

    /// Whatever kept it from taking files back may be over soon. At the next look it is as if
    /// it had not been begun, and that failure is not news.
    async fn wait_after(&self, failed: &Failed, tries: i32, steps: Option<i64>) -> Result<()> {
        let row = &self.row;
        sqlx::query(
            "UPDATE moves SET tries = $4, begun_at = NULL, failed_at = $5, look_at = $6, steps = $7,
                 steps_seen = $7
             WHERE id = $1 AND work = $2 AND tries = $3",
        )
        .bind(row.id)
        .bind(row.work)
        .bind(row.tries)
        .bind(tries.max(1))
        .bind(failed.at)
        .bind(Utc::now() + of(self.back_off()))
        .bind(steps)
        .execute(&self.state.pool)
        .await
        .context("cannot save when a move is taken back again")?;
        Ok(())
    }

    fn since_begun(&self) -> Duration {
        let since = self.row.begun_at.map(|at| Utc::now() - at);
        since.map_or(Duration::MAX, |since| since.to_std().unwrap_or_default())
    }

    /// The longer it takes, the less often it is asked.
    fn pace(&self) -> Duration {
        let timing = &self.state.move_timing;
        if self.row.begun_at.is_none() {
            // Something else is at work there, mostly for a moment.
            return timing.look;
        }
        let since = self.since_begun().min(LONGEST) / 20;
        since.clamp(timing.look, timing.look_later.max(timing.look))
    }

    /// Twice as long each time.
    fn back_off(&self) -> Duration {
        let times = 1 << self.row.tries.clamp(0, 12);
        (self.state.move_timing.again * times).min(LONGEST)
    }

    /// Starts it. That is saved before: if the service ends in between, it counts as a try,
    /// and what has begun to be placed is never taken for something that can be cancelled.
    /// `tries` are those before it that got nowhere, and `steps` how far it got until now.
    async fn begin(
        &self,
        work: Work,
        failed_at: Option<f64>,
        tries: i32,
        steps: Option<i64>,
    ) -> Result<()> {
        let row = &self.row;
        let [id, bundles, next] = [
            row.id.0.to_string(),
            row.unpacked.to_string(),
            (row.unpacked + 1).to_string(),
        ];
        let size = row.bundle_size.unwrap_or_default().to_string();
        let arguments: &[&str] = match (work, &row.bundle_sha256) {
            (Work::Unpack, Some(sha256)) => &["unpack", &id, &next, &size, sha256],
            // It was given up.
            (Work::Unpack, None) => return later(self.state, row, self.back_off(), true).await,
            (Work::Place, _) => &["place", &id, &bundles],
            // It looks at nothing any more, and removes nothing: whatever is still there stays.
            (Work::TakeBack, _) if row.format == WITH_FILES && tries >= MOST_TRIES => {
                &["cancel", &id]
            }
            (Work::TakeBack, _) => &["take-back", &id],
        };
        let look = self.state.move_timing.look;
        let begun = sqlx::query(
            "UPDATE moves SET tries = $8 + 1, starts = starts + 1, steps = $9, steps_seen = $9,
                 begun_at = $5, failed_at = $6, look_at = $7,
                 is_placing = is_placing OR work = 'place'
             WHERE id = $1 AND work = $2 AND tries = $3 AND state = $4",
        )
        .bind(row.id)
        .bind(work)
        .bind(row.tries)
        .bind(row.state)
        .bind(Utc::now())
        .bind(failed_at)
        .bind(Utc::now() + of(look))
        .bind(tries)
        .bind(steps)
        .execute(&self.state.pool)
        .await
        .context("cannot save that something of a move is begun")?;
        if begun.rows_affected() == 1 {
            // If that does not work, it is seen at the next look, as if it was cut off.
            let _ = self.program.begin(arguments).await;
        }
        Ok(())
    }

    async fn unpacked(&self) -> Result<()> {
        let row = &self.row;
        sqlx::query(
            "UPDATE moves SET work = NULL, tries = 0, failure = NULL, unpacked = unpacked + 1,
                 sent = sent + coalesce(bundle_size, 0), bundle_sha256 = NULL, bundle_size = NULL,
                 received = 0, ahead_from = NULL, ahead_to = NULL
             WHERE id = $1 AND work = 'unpack' AND unpacked = $2 AND state = 'open'",
        )
        .bind(row.id)
        .bind(row.unpacked)
        .execute(&self.state.pool)
        .await
        .context("cannot save that a bundle is unpacked")?;
        Ok(())
    }

    /// The system has another number of bundles than it had. The app goes on from there.
    async fn went_back(&self, work: Work, unpacked: u32) -> Result<()> {
        let row = &self.row;
        if row.state != State::Open {
            return self.give_up_work().await;
        }
        sqlx::query(
            "UPDATE moves SET work = NULL, tries = 0, unpacked = $3, bundle_sha256 = NULL,
                 sent = CASE WHEN $3 < unpacked THEN 0 ELSE sent END,
                 bundle_size = NULL, received = 0, ahead_from = NULL, ahead_to = NULL,
                 is_placing = false, failure = $4
             WHERE id = $1 AND work = $2 AND state = 'open'",
        )
        .bind(row.id)
        .bind(work)
        // More than there can be is no answer either.
        .bind(unpacked.min(4096) as i32)
        .bind(Failure::of(Fault::WentBack).shown(work))
        .execute(&self.state.pool)
        .await
        .context("cannot save how much of a move is unpacked")?;
        Ok(())
    }

    /// Of one that has ended, there is nothing to bring to its end any more. What is left of
    /// it is removed a little later: a system that contradicts itself would else be asked
    /// again and again without a pause.
    async fn give_up_work(&self) -> Result<()> {
        sqlx::query(
            "UPDATE moves SET work = NULL, is_placing = false, tries = 0, look_at = $2
             WHERE id = $1 AND state <> 'open'",
        )
        .bind(self.row.id)
        .bind(Utc::now() + of(self.state.move_timing.again))
        .execute(&self.state.pool)
        .await
        .context("cannot give up what a move had to do")?;
        Ok(())
    }

    /// There is nothing to take back, as nothing got to its place, or the system went back to
    /// before that. What came of it is removed.
    async fn never_placed(&self) -> Result<()> {
        sqlx::query(
            "UPDATE moves SET work = NULL, is_placing = false, tries = 0, look_at = $2,
                 left_over = true, failure = NULL, back = $3
             WHERE id = $1 AND work = 'take-back' AND state <> 'open'",
        )
        .bind(self.row.id)
        .bind(Utc::now() + of(self.state.move_timing.again))
        .bind(json!({ "removed": 0, "stayed": 0 }))
        .execute(&self.state.pool)
        .await
        .context("cannot save that there was nothing to take back")?;
        Ok(())
    }

    /// The database is older than the system, and did not know that yet. The system does nothing
    /// else with it any more, so that its app is done too.
    async fn is_taken_back_already(&self) -> Result<()> {
        let row = &self.row;
        let context = "cannot save that a move was taken back already";
        let mut tx = self.state.pool.begin().await.context(context)?;
        hold(&mut tx, row.owner_id, row.system_id).await?;
        sqlx::query(
            "UPDATE moves SET work = 'take-back', is_placing = true, tries = 0, starts = 0,
                 steps = NULL, steps_seen = NULL, begun_at = NULL,
                 look_at = NULL, failure = NULL, pass_hash = NULL, bundle_sha256 = NULL,
                 bundle_size = NULL, received = 0, ahead_from = NULL, ahead_to = NULL,
                 ended_at = coalesce(ended_at, $3),
                 state = CASE state WHEN 'open' THEN 'cancelled' ELSE state END
             WHERE id = $1 AND work = $2",
        )
        .bind(row.id)
        .bind(row.work)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context(context)?;
        tx.commit().await.context(context)
    }

    /// The system does not know the move any more, such as after going back to a snapshot.
    async fn gone(&self, work: Work) -> Result<()> {
        sqlx::query(
            "UPDATE moves SET work = NULL, tries = 0, left_over = false, is_placing = false,
                 failure = $3, unpacked = 0, sent = 0, plan_files = NULL, plan_bytes = NULL,
                 plan_largest = NULL, bundle_sha256 = NULL, bundle_size = NULL, received = 0,
                 ahead_from = NULL, ahead_to = NULL
             WHERE id = $1 AND work = $2",
        )
        .bind(self.row.id)
        .bind(work)
        .bind(Failure::of(Fault::Gone).shown(work))
        .execute(&self.state.pool)
        .await
        .context("cannot save that a system does not know a move")?;
        Ok(())
    }

    async fn failed(&self, work: Work, failure: Failure) -> Result<()> {
        let row = &self.row;
        // What is all in its place can stay there. What is not has to come to an end.
        if row.state != State::Open && !row.is_placed {
            // Nobody else would try again. An hour later it is as if somebody had asked for it, for
            // as long as it takes until, say, there is room.
            sqlx::query(
                "UPDATE moves SET tries = 0, starts = 0, begun_at = NULL, failure = $3, look_at = $4
                 WHERE id = $1 AND work = $2",
            )
            .bind(row.id)
            .bind(work)
            .bind(failure.shown(work))
            .bind(Utc::now() + of(LONGEST))
            .execute(&self.state.pool)
            .await
            .context("cannot save that something of a move failed")?;
            return Ok(());
        }
        // Then its pieces are gone.
        let has_none = matches!(
            failure.error,
            Fault::Damaged | Fault::Refused | Fault::TooMuch
        );
        // And of these nobody knows where they went. The app has to announce the bundle to hear
        // what is there, and does not get further without that.
        let is_missing = work == Work::Unpack && failure.error == Fault::Incomplete;
        let context = "cannot save that something of a move failed";
        let mut tx = self.state.pool.begin().await.context(context)?;
        hold(&mut tx, row.owner_id, row.system_id).await?;
        let noted: Option<bool> = sqlx::query_scalar(
            "UPDATE moves m SET work = NULL, tries = 0, failure = $4, failure_noted = true,
                 received = CASE WHEN $5 OR $7 THEN 0 ELSE m.received END,
                 bundle_sha256 = CASE WHEN NOT $7 THEN m.bundle_sha256 END,
                 bundle_size = CASE WHEN NOT $7 THEN m.bundle_size END,
                 ahead_from = NULL, ahead_to = NULL,
                 is_placing = m.is_placing AND NOT $6
             FROM (SELECT failure_noted FROM moves WHERE id = $1) before
             WHERE m.id = $1 AND m.work = $2 AND m.tries = $3
             RETURNING before.failure_noted",
        )
        .bind(row.id)
        .bind(work)
        .bind(row.tries)
        .bind(failure.shown(work))
        .bind(has_none)
        .bind(failure.is_before_placing)
        .bind(is_missing)
        .fetch_optional(&mut *tx)
        .await
        .context(context)?;
        if noted == Some(false) {
            let detail = json!({ "why": failure.error });
            self.note(&mut tx, work, Outcome::Failed, detail).await?;
        }
        tx.commit().await.context(context)
    }

    async fn placed(&self, answer: &Answer) -> Result<()> {
        let row = &self.row;
        let sum = answer.placed.unwrap_or_default();
        let counts = answer.counts.clone().unwrap_or_default();
        let shown = shown_placed(sum, &counts, row.plan_files, row.plan_bytes);
        let context = "cannot save that a move is placed";
        let mut tx = self.state.pool.begin().await.context(context)?;
        hold(&mut tx, row.owner_id, row.system_id).await?;
        // The program has removed the bundles. What it still has is for taking it back.
        let done = sqlx::query(
            "UPDATE moves SET work = NULL, tries = 0, failure = NULL, failure_noted = false,
                 is_placing = true, left_over = false, placed = $2,
                 state = CASE state WHEN 'ended' THEN 'finished' ELSE state END
             WHERE id = $1 AND work = 'place'",
        )
        .bind(row.id)
        .bind(&shown)
        .execute(&mut *tx)
        .await
        .context(context)?;
        if done.rows_affected() == 1 {
            self.note(&mut tx, Work::Place, Outcome::Ok, shown).await?;
        }
        tx.commit().await.context(context)
    }

    async fn taken_back(&self, answer: &Answer) -> Result<()> {
        let none = TakenBack {
            removed: 0,
            stayed: 0,
            unknown: None,
        };
        let back = json!(answer.back.as_ref().unwrap_or(&none));
        sqlx::query(
            "UPDATE moves SET work = NULL, tries = 0, failure = NULL, back = $2,
                 is_placing = false, left_over = false
             WHERE id = $1 AND work = 'take-back'",
        )
        .bind(self.row.id)
        .bind(back)
        .execute(&self.state.pool)
        .await
        .context("cannot save that a move was taken back")?;
        Ok(())
    }

    /// Removes what is there of a move that has ended before anything was placed.
    async fn clean_up(&self) -> Result<()> {
        let row = &self.row;
        // Of one with files `cancel` would give up what the system is still taking back.
        let answer = match row.format {
            WITH_FILES => match self.ask("state").await {
                Some(before) if before.state != Some(Stage::TakingBack) => self.ask("cancel").await,
                // Also if it did not say how it is.
                before => before,
            },
            _ => self.ask("cancel").await,
        };
        let (is_clean, goes_on) = match answer.map(|answer| (answer.error, answer.state)) {
            Some((None, Some(Stage::TakingBack))) => (false, Some(Work::TakeBack)),
            Some((None | Some(Fault::NoMove), _)) => (true, None),
            // The database is older than the system, and did not know that yet.
            Some((Some(Fault::WrongState), Some(Stage::Placing | Stage::Done))) => {
                (false, Some(Work::Place))
            }
            Some((Some(Fault::WrongState), Some(_))) => (true, None),
            _ => return later(self.state, row, self.back_off(), true).await,
        };
        sqlx::query(
            "UPDATE moves SET left_over = NOT $2, work = $3, tries = 0, look_at = now()
             WHERE id = $1 AND work IS NULL AND state <> 'open' AND tries = $4",
        )
        .bind(row.id)
        .bind(is_clean)
        .bind(goes_on)
        // More if something came into the system meanwhile.
        .bind(row.tries)
        .execute(&self.state.pool)
        .await
        .context("cannot save that nothing is left of a move")?;
        Ok(())
    }

    /// Never a name, nor any text of the system: admins read it.
    async fn note(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        work: Work,
        result: Outcome,
        mut detail: Value,
    ) -> Result<()> {
        let row = &self.row;
        let of: Option<(String, Option<String>, Option<String>, String)> = sqlx::query_as(
            "SELECT u.subject, u.email, u.display_name, s.name FROM users u, systems s
             WHERE u.id = $1 AND s.id = $2",
        )
        .bind(row.owner_id)
        .bind(row.system_id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up whose move this is")?;
        let Some((subject, email, display_name, name)) = of else {
            return Ok(());
        };
        detail["by"] = "desktop app".into();
        let system = System {
            id: row.system_id,
            owner_id: row.owner_id,
            name,
        };
        let action = match work {
            Work::Unpack => "unpack_move",
            Work::Place => "place_move",
            Work::TakeBack => {
                detail["by"] = "web page".into();
                "take_back_move"
            }
        };
        let entry = Entry {
            actor: Actor {
                id: Some(row.owner_id),
                label: users::label(email, display_name, subject),
                address: None,
                token_of: None,
            },
            action,
            target: Some(system.target()),
            result,
            detail,
        };
        activity::record(tx, entry).await
    }
}

/// What was placed, as the system says it, but no more than was announced: it is shown to
/// others than its owner.
fn shown_placed(sum: Sum, counts: &Counts, files: Option<i64>, bytes: Option<i64>) -> Value {
    let most = |said: u64, most: Option<i64>| said.min(most.map_or(0, i64::unsigned_abs));
    json!({
        "files": most(sum.files, files),
        "bytes": most(sum.bytes, bytes),
        "counts": counts,
    })
}

struct Failure {
    error: Fault,
    why: Option<String>,
    needed: Option<u64>,
    free: Option<u64>,
    disk: Option<Disk>,
    /// Whether it was seen before anything went to its place, so that the move can still be
    /// cancelled.
    is_before_placing: bool,
}

impl Failure {
    fn of(error: Fault) -> Failure {
        Failure {
            error,
            why: None,
            needed: None,
            free: None,
            disk: None,
            is_before_placing: false,
        }
    }

    /// For the app and the owner of the system.
    fn shown(&self, work: Work) -> Value {
        let mut shown = json!({ "work": work, "error": self.error });
        for (name, value) in [("needed", self.needed), ("free", self.free)] {
            if let Some(value) = value {
                shown[name] = value.into();
            }
        }
        if let Some(disk) = self.disk {
            shown["disk"] = json!(disk);
        }
        if let Some(why) = &self.why {
            shown["why"] = why.as_str().into();
        }
        shown
    }
}

impl From<Failed> for Failure {
    fn from(failed: Failed) -> Failure {
        Failure {
            error: failed.error,
            why: failed.why,
            needed: failed.needed,
            free: failed.free,
            disk: failed.disk,
            is_before_placing: false,
        }
    }
}

fn of(time: Duration) -> TimeDelta {
    TimeDelta::from_std(time).unwrap_or(TimeDelta::MAX)
}

/// Looks at it again after `wait`. `is_vain` counts it as a try.
async fn later(state: &AppState, row: &Row, wait: Duration, is_vain: bool) -> Result<()> {
    sqlx::query(
        "UPDATE moves SET look_at = $2, tries = tries + $3
         WHERE id = $1 AND work IS NOT DISTINCT FROM $4 AND tries = $5 AND state = $6",
    )
    .bind(row.id)
    .bind(Utc::now() + of(wait))
    .bind(i32::from(is_vain))
    .bind(row.work)
    .bind(row.tries)
    .bind(row.state)
    .execute(&state.pool)
    .await
    .context("cannot save when a move is looked at again")?;
    Ok(())
}
