//! Installs the updates of a system that runs. The work is the kit's, in the VM: see
//! [`crate::updates`]. This asks for it, waits, and helps a VM that does not come back.
//!
//! **What is being installed is never left alone, and nothing of ours interrupts it.** A
//! kit that is cut off leaves a system that may not start. So from [`RUN`] on the job does
//! not end before the kit has said that it is over or has not begun, or the VM is off. Only
//! [`OPEN`] fails then, and it does so last.
//!
//! **No answer is no answer.** Docker may start anew, a connection may be gone, a command
//! may have taken too long: none of that says that something failed, or that nothing is
//! going on. The same question is asked again, and each has an ID with which a second one
//! begins nothing new.
//!
//! The VM starts anew by itself, from inside. Only one that gives no sign for long is
//! switched off and on at Proxmox, once. If Proxmox does not answer either, that proves
//! nothing, and is waited for.
//!
//! **But whoever has root in the VM can make the kit say anything**, and must not keep the
//! system from its owner and the admins. So all of it together has a limit by our own
//! clock, [`WHOLE`], and an admin can interrupt it at any time: see [`interrupt`].

use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::set_up::{self, SET_UP};
use super::snapshot::BUSY;
use super::work::{
    forget, internal, is_enough, note, noted, waited, MachineWork, Off, Tried, Unused,
};
use super::Machine;
use crate::auth;
use crate::error::ApiError;
use crate::jobs::{self, Job, JobKind, JobTiming, Next, Phase, Running, StepError, To};
use crate::proxmox::{Marks, NotOurs, Power};
use crate::snapshots::CUT_OFF;
use crate::systems::{CredentialId, SystemId};
use crate::terminals;
use crate::updates::door::{self, Leaf, Shut};
use crate::updates::facts::{Outcome, Run, Said, Step};
use crate::updates::in_use::{self, Work};
use crate::updates::send::{self, NotAsked, Verb};
use crate::updates::{self, due, emergency, rules, Failure, StoppedFor, Why, PUT_OFF};

const LOOK: &str = "look";
const PREPARE: &str = "prepare";
/// All is downloaded. Whether there is anything shows here.
const COUNT: &str = "count";
/// The terminals end.
const CLOSE: &str = "close";
const RUN: &str = "run";
const WAIT: &str = "wait";
/// Switches the VM off and on.
const BACK: &str = "back";
/// That did not help either.
const LEAVE: &str = "leave";
const CHECK: &str = "check";
const OPEN: &str = "open";
/// Going back: nothing was changed, or what was is over.
const END: &str = "end";

/// Why the system is updated: [`Why`].
const WHY: &str = "why";
/// Whether the kit was asked to download.
const DOWNLOADS: &str = "downloads";
/// How many terminals there were.
const TERMINALS: &str = "terminals";
/// The run that was asked for: [`Sent`].
const SENT: &str = "sent";
/// It is called off.
const CANCEL: &str = "cancel";
/// Where the run was last, and how many packages it installs: [`Stage`].
const STAGE: &str = "stage";
/// Whether this is the run after one that was cut off.
const SECOND: &str = "second";
/// Whether the VM is off, for [`BACK`].
const OFF: &str = "is_off";
/// Whether the VM was switched off and on.
const SWITCHED: &str = "switched";
/// What came of it, unless it went well: [`Failure`].
const FAILURE: &str = "failure";
/// How long [`RUN`] and [`WAIT`] took, those that are over.
const SPENT: &str = "spent";
/// Whether this is a part of the job that makes the system or gives it a new disk, before
/// its set-up.
const FIRST: &str = "updates_first";
/// How long a run at a start may wait before it begins, once it was sent.
const LEFT: &str = "left";
/// How many packages stayed old.
const STAYED: &str = "stayed";
/// The kit did not know the run when it was asked last.
const UNKNOWN: &str = "unknown";
/// How often in a row Proxmox had no such VM.
const MISSING: &str = "missing";

const fn minutes(minutes: u64) -> Duration {
    Duration::from_secs(60 * minutes)
}

/// How long a system that is connected may give no answer.
const ANSWERS: Duration = minutes(10);
/// The same for `prepare`, and for ending the terminals.
const SOON: Duration = minutes(2);
/// How long a VM may give no sign at all.
const SILENT: Duration = minutes(10);
/// How long it may take to connect: it may repair itself.
const REPAIRS: Duration = minutes(40);
const INSTALLS: Duration = minutes(90);
const RESTARTS: Duration = minutes(30);
/// How long it may go on, whatever is answered: a slow update, one that was cut off and
/// repaired itself, and the second run after that fit in. The VM can be switched off and on
/// only when Proxmox lets it, for instance after a backup, and that has a limit of its own.
const WHOLE: Duration = minutes(4 * 60);
/// What is left of that at least once it was switched on again, or it would be switched off
/// in the middle of its repair.
const AFTER: Duration = minutes(40 + 90 + 30);
/// How long after it was asked for a run may begin to install. By the VM's clock.
const BEGINS_SECONDS: u32 = 5 * 60;
/// How long after that it is called off, if it says that it still waits.
const LATE: Duration = Duration::from_secs(30);
const BEGINS: Duration = Duration::from_secs(5 * 60 + 30);
/// How often a run is sent that never arrives.
const MOST_SENT: u32 = 5;

const NOT_CONNECTED: &str = "The system is not connected, so it could not be updated. Nothing was \
                             changed.";
const IS_OFF: &str = "The system is off, so it could not be updated. Nothing was changed.";
const BLOCKED: &str = "The system's owner is blocked, so it is not updated.";
const IN_USE: &str = "Somebody works on the system, or nobody can say whether that is so. Nothing \
                      was changed.";
const NO_PROXMOX: &str = "The platform did not answer, so the update was not begun. Nothing was \
                          changed. Try again later.";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Sent {
    id: Uuid,
    /// How often.
    times: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stage {
    step: Step,
    count: Option<u32>,
}

pub(super) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => LOOK,
        Phase::Back => END,
    }
}

/// Whether the system cannot be used while the job is there.
pub(crate) fn is_in_the_way(job: &Job) -> bool {
    job.phase == Phase::Forward && ![LOOK, PREPARE, COUNT, ""].contains(&job.step.as_str())
}

/// Whether it may still find that somebody works, and end without a change.
pub(crate) fn may_leave_alone(job: &Job) -> bool {
    job.step == CLOSE && !is_forced(why(job))
}

/// Whether a system that is made, or made anew, is just being updated.
pub(crate) fn comes_before_set_up(job: &Job) -> bool {
    matches!(job.kind, JobKind::Create | JobKind::Rebuild) && noted(job, FIRST) == Some(true)
}

/// For the page: how far it is, in one word, and how many packages are installed.
pub(crate) fn progress(job: &Job) -> Value {
    let stage: Option<Stage> = noted(job, STAGE);
    let word = match job.step.as_str() {
        "" | LOOK | COUNT => "looking",
        PREPARE => "downloading",
        BACK | LEAVE => "starting_again",
        CHECK | OPEN => "checking",
        WAIT => match stage.map(|stage| stage.step) {
            Some(Step::Installing) => "installing",
            Some(Step::Restarting | Step::Ended) => "restarting",
            _ => "beginning",
        },
        _ => "beginning",
    };
    json!({
        "step": word,
        "count": stage.and_then(|stage| stage.count),
        "since": job.created_at.to_rfc3339(),
    })
}

/// Goes on with that step. What was waited for in this one is forgotten, or it would count
/// when the job comes here again.
fn go(job: &mut Running, step: &'static str) -> Tried {
    if [RUN, WAIT].contains(&job.step.as_str()) {
        let spent = whole(job);
        note(job, SPENT, &spent);
    }
    if let Some(data) = job.data.as_object_mut() {
        data.retain(|key, _| !key.starts_with("waits for "));
    }
    Ok(To::Step(step).into())
}

/// How long it has gone on in [`RUN`] and [`WAIT`], without the time that the service was away.
fn whole(job: &Running) -> Duration {
    noted::<Duration>(job, SPENT).unwrap_or_default() + job.step_age()
}

fn forget_waiting(job: &mut Running, what: &str) {
    forget(job, &format!("waits for {what}"));
}

fn why(job: &Job) -> Why {
    noted(job, WHY).unwrap_or(Why::Asked)
}

/// Whether it goes on whoever works.
fn is_forced(why: Why) -> bool {
    match why {
        Why::Asked => true,
        Why::Admin { even_if_in_use } => even_if_in_use,
        Why::Window { last, .. } => last,
        // Nobody is let in.
        Why::Start | Why::Emergency => true,
    }
}

/// What came of a run that has ended.
fn failure(run: &Run) -> Option<Failure> {
    match (run.result, run.stayed) {
        (Some(Outcome::Ok), Some(0)) => None,
        // It did what it could, and some are still old.
        (Some(Outcome::Ok | Outcome::Source), Some(1..)) => Some(Failure::Dpkg),
        (Some(Outcome::Ok | Outcome::Source), None) => Some(Failure::Workspace),
        (Some(outcome), _) => Failure::of(outcome),
        // The kit always says it.
        (None, _) => Some(Failure::Failed),
    }
}

/// The update has counted all the same.
fn is_only_a_hint(failure: Failure) -> bool {
    failure == Failure::Source
}

/// What an admin has to know before they interrupt it.
const MAY_BREAK: &str = "If it is not waited for, what is being installed is cut off, and the \
                         system may not start again: then only a rebuild helps, which keeps its \
                         files. With \"even_if_updating\" it is done all the same";

/// For a stop or a deletion that does not wait. Ends the update of this system if there is
/// one, also one before its set-up, and gives how long to wait before anything else is done,
/// since a call to Proxmox may still come through. `None` if there is none. The caller has
/// locked the system.
pub(crate) async fn interrupt(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    reason: &str,
) -> Result<Option<Duration>, ApiError> {
    let Some((job, is_held)) = jobs::end_update(tx, system, reason).await? else {
        return Ok(None);
    };
    if is_in_the_way(&job) {
        // As if it had failed: it does not count, and the page says how many terminals ended.
        let ended = noted::<i32>(&job, TERMINALS).unwrap_or(0);
        updates::save_end(&mut **tx, system, Some(Failure::Stopped), false, ended).await?;
    }
    if comes_before_set_up(&job) {
        set_up::was_left_out(tx, system).await?;
    }
    let is_calling = is_held && [BACK, LEAVE].contains(&job.step.as_str());
    Ok(Some(match is_calling {
        true => JobTiming::default().call,
        false => Duration::ZERO,
    }))
}

/// Refuses once the terminals are ended for an update, and says what would come of it.
/// Before that nothing can break, but whoever makes the system may still be waiting for it.
pub(crate) async fn may_break(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<(), ApiError> {
    let job = jobs::unfinished(&mut **tx, system).await?;
    let is_so =
        |job: &Job| job.kind == JobKind::Update && is_in_the_way(job) || comes_before_set_up(job);
    if !job.as_ref().is_some_and(is_so) {
        return Ok(());
    }
    let what = jobs::in_the_way(tx, system).await?;
    Err(ApiError::Conflict(format!("{what}. {MAY_BREAK}")))
}

/// Whether the system gets its first updates. If so, its owner may delete it if they know
/// that, and are told so otherwise: they could do so if there were no first updates. The caller
/// has locked the system.
pub(crate) async fn first_goes_on(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    knows: bool,
) -> Result<bool, ApiError> {
    let job = jobs::unfinished(&mut **tx, system).await?;
    if !job.is_some_and(|job| comes_before_set_up(&job)) {
        return Ok(false);
    }
    if knows {
        return Ok(true);
    }
    let what = jobs::in_the_way(tx, system).await?;
    Err(ApiError::Conflict(format!(
        "{what}. With \"even_if_updating\" it is deleted all the same"
    )))
}

impl MachineWork {
    /// For the end of the step after which the new disk is the system's: goes on with its
    /// updates if nobody may get in without them, and otherwise with its set-up.
    pub(super) async fn goes_on_ready(
        &self,
        job: &mut Running,
        mut tx: Transaction<'static, Postgres>,
        credential: CredentialId,
    ) -> Tried {
        let first = door::before_its_set_up(&mut tx, job.system).await;
        let first = first.map_err(internal)?;
        if let Some(why) = first {
            note(job, WHY, &why);
            note(job, FIRST, &true);
        }
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            to: To::StepForGood(first.map_or(SET_UP, |_| LOOK)),
            tx: Some(tx),
            after: Some(Box::new(move || {
                // Before anybody could ask for the new machine.
                if let Some(why) = first {
                    hub.move_door(system, Leaf::Closed(shut_for(why)));
                }
                hub.activate(system, credential);
            })),
        })
    }

    /// Whatever comes of the updates, the system is ready, and its set-up is next.
    pub(super) async fn update_first(&self, job: &mut Running) -> Tried {
        let next = match self.update(job).await {
            Ok(next) if next.to == To::Done => next,
            Err(StepError::Fail(reason)) => {
                tracing::info!(
                    "system {}: it was not updated at first: {reason}",
                    job.system.0
                );
                self.lets_in(job, To::Done.into()).await?
            }
            tried => return tried,
        };
        forget(job, FIRST);
        Ok(Next {
            to: To::Step(SET_UP),
            ..next
        })
    }

    pub(super) async fn update(&self, job: &mut Running) -> Tried {
        let next = self.update_step(job).await?;
        match next.to {
            To::Done => self.lets_in(job, next).await,
            _ => Ok(next),
        }
    }

    /// The end of the job: people do not have to wait for it any more. Together with it, so
    /// that nothing can come in between.
    async fn lets_in(&self, job: &Running, mut next: Next) -> Tried {
        let mut tx = match next.tx.take() {
            Some(tx) => tx,
            None => self.begin().await?,
        };
        let looked = door::looked(&mut *tx, job.system).await;
        looked.map_err(internal)?;
        let (wake, before) = (self.state().wake_doors.clone(), next.after.take());
        Ok(Next {
            to: next.to,
            tx: Some(tx),
            after: Some(Box::new(move || {
                if let Some(before) = before {
                    before();
                }
                wake.notify_one();
            })),
        })
    }

    /// People wait at a start, so nothing may take long before it has begun.
    async fn update_step(&self, job: &mut Running) -> Tried {
        let is_early = [LOOK, PREPARE, COUNT, CLOSE].contains(&job.step.as_str());
        if !(is_early && why(job) == Why::Start) {
            return self.any_step(job).await;
        }
        let failure = match job.step.as_str() {
            LOOK => Failure::NoAnswer,
            PREPARE => Failure::NoNetwork,
            _ => Failure::NotBegun,
        };
        let left = self.left_at_start(job.system).await?;
        if !left.is_zero() {
            if let Ok(tried) = tokio::time::timeout(left, self.any_step(job)).await {
                return tried;
            }
        }
        self.not_begun(job, failure).await
    }

    /// How long people still wait at a start for the installation to begin.
    async fn left_at_start(&self, system: SystemId) -> Result<Duration, StepError> {
        let waited = door::has_waited(&self.state().pool, system).await;
        let most = self.state().update_timing.start;
        Ok(most.saturating_sub(waited.map_err(internal)?.unwrap_or(most)))
    }

    async fn any_step(&self, job: &mut Running) -> Tried {
        if [RUN, WAIT].contains(&job.step.as_str()) && whole(job) >= WHOLE {
            tracing::error!(
                "system {}: its update did not end in {} hours, so it is switched off",
                job.system.0,
                WHOLE.as_secs() / 3600
            );
            return go(job, LEAVE);
        }
        match job.step.as_str() {
            LOOK => {
                let tried = self.may_be_updated(job).await;
                self.ends_without_answers(job, tried, NO_PROXMOX).await
            }
            PREPARE => self.download(job).await,
            COUNT => self.is_there_anything(job).await,
            CLOSE => self.end_terminals(job).await,
            RUN => never_fails(self.begin_run(job).await),
            WAIT => never_fails(self.wait_for_run(job).await),
            BACK => {
                let tried = self.switch_off_and_on(job).await;
                self.never_for_ever(job, tried).await
            }
            LEAVE => {
                let tried = self.leave_off(job).await;
                self.never_for_ever(job, tried).await
            }
            CHECK => never_fails(self.see_what_came(job).await),
            OPEN => self.say_what_came(job).await,
            END => Ok(self.end()),
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    fn asks_again(&self) -> Tried {
        Ok(To::Again(self.state().update_timing.again).into())
    }

    async fn ask_kit(&self, job: &Running, verb: Verb) -> Result<Said, NotAsked> {
        let agent = self.state().hub.agent_behind(job.system);
        let agent = agent.map_err(|_| NotAsked::NotConnected)?;
        send::ask(&agent, verb).await
    }

    /// The same for what changes something. Nobody has to wait until that is settled: the
    /// kit does nothing a second time.
    async fn tell_kit(&self, job: &mut Running, verb: Verb) -> Result<Option<Said>, StepError> {
        job.act_now().await?;
        let said = self.ask_kit(job, verb).await;
        job.answered();
        Ok(said.ok())
    }

    /// Ends before anything was changed.
    async fn not_begun(&self, job: &Running, failure: Failure) -> Tried {
        let saved = updates::save_failure(&self.state().pool, job.system, failure).await;
        saved.map_err(internal)?;
        Err(StepError::Fail(failure.sentence().into()))
    }

    /// Changes nothing, and asks for all that would be in the way.
    async fn may_be_updated(&self, job: &mut Running) -> Tried {
        let fail = |reason: &str| Err(StepError::Fail(reason.into()));
        let machine = self.machine(job.system).await?;
        if machine.restore_unfinished {
            return fail(CUT_OFF);
        }
        let blocked: Option<bool> = sqlx::query_scalar(
            "SELECT blocked FROM users JOIN systems ON owner_id = users.id WHERE systems.id = $1",
        )
        .bind(job.system)
        .fetch_optional(&self.state().pool)
        .await
        .context("cannot look up whether a system's owner is blocked")
        .map_err(internal)?;
        if blocked != Some(false) {
            return fail(BLOCKED);
        }
        // While Proxmox has it locked, it could not be switched off and on.
        let proven = match self.look_for_long(job, &machine).await {
            Err(StepError::Fail(reason)) if reason == BUSY => {
                return Err(StepError::Fail(format!("Nothing was changed. {reason}")))
            }
            proven => proven?,
        };
        if self.power(job, &proven).await? != Power::Running {
            return fail(IS_OFF);
        }
        if why(job) == Why::Start {
            let agent = self.state().hub.agent_behind(job.system);
            let there = match agent {
                Ok(agent) => terminals::list(&agent).await.ok(),
                Err(_) => None,
            };
            match there {
                // They end with the VM, so it has not started: its connection was lost.
                Some(there) if !there.is_empty() => return Ok(self.end()),
                Some(_) => {}
                // Its workspace is still starting.
                None => return self.asks_again(),
            }
        }
        match self.ask_kit(job, Verb::Check).await {
            Ok(said) => {
                self.save_said(job, &said, true).await?;
                // One of a job that is not known any more, such as from before a backup of
                // the database was put back.
                let run = said.run.filter(|run| {
                    matches!(
                        run.step,
                        Step::Waiting | Step::Installing | Step::Restarting
                    )
                });
                if let Some(run) = run {
                    note(
                        job,
                        SENT,
                        &Sent {
                            id: run.id,
                            times: 1,
                        },
                    );
                    return go(job, WAIT);
                }
                go(job, PREPARE)
            }
            Err(NotAsked::NotConnected) => fail(NOT_CONNECTED),
            Err(NotAsked::NoDocker) => self.not_begun(job, Failure::NoDocker).await,
            Err(NotAsked::NoAnswer) if waited(job, "the kit") >= ANSWERS => {
                self.not_begun(job, Failure::NoAnswer).await
            }
            Err(NotAsked::NoAnswer) => self.asks_again(),
        }
    }

    async fn save_said(&self, job: &Running, said: &Said, counts: bool) -> Result<(), StepError> {
        let saved = updates::save(&self.state().pool, job.system, said, counts).await;
        saved.map_err(internal)
    }

    /// Nobody notices it: whoever works goes on.
    async fn download(&self, job: &mut Running) -> Tried {
        if noted(job, DOWNLOADS) != Some(true) {
            let known = updates::known(&self.state().pool, job.system).await;
            let facts = known.map_err(internal)?.and_then(|known| known.facts);
            let declared = emergency::declared(&self.state().pool, &[job.system]).await;
            let declared = declared.map_err(internal)?.remove(&job.system);
            // What an emergency is about may not have been there before it.
            let is_enough = |facts: &updates::facts::Facts| {
                facts.is_prepared(Utc::now())
                    && declared.is_none_or(|at| facts.prepared_at > Some(at))
            };
            if facts.is_some_and(|facts| is_enough(&facts)) {
                return go(job, COUNT);
            }
            let verb = match declared {
                Some(_) => Verb::PrepareAnew,
                None => Verb::Prepare,
            };
            // If there is one already, it joins that.
            return match self.tell_kit(job, verb).await? {
                Some(_) => {
                    note(job, DOWNLOADS, &true);
                    self.asks_again()
                }
                None => self.unless_silent(job, SOON).await,
            };
        }
        let Ok(said) = self.ask_kit(job, Verb::State).await else {
            return self.unless_silent(job, ANSWERS).await;
        };
        forget_waiting(job, "the kit");
        if said.preparing {
            if waited(job, "the download") >= self.state().update_timing.prepare {
                return self.not_begun(job, Failure::NoNetwork).await;
            }
            return self.asks_again();
        }
        match said.prepare_failed {
            // Only a run can mend it, or leaves the workspace out.
            None | Some(Outcome::Interrupted | Outcome::Workspace | Outcome::Source) => {
                go(job, COUNT)
            }
            Some(outcome) => {
                // Its terminals go on, so it can be tried again the next night.
                let failure = Failure::of(outcome).filter(|one| *one != Failure::Failed);
                let failure = failure.unwrap_or(Failure::NotBegun);
                self.not_begun(job, failure).await
            }
        }
    }

    /// Nothing was changed yet, so it can end at any time.
    async fn unless_silent(&self, job: &mut Running, most: Duration) -> Tried {
        if waited(job, "the kit") >= most {
            return self.not_begun(job, Failure::NoAnswer).await;
        }
        self.asks_again()
    }

    async fn is_there_anything(&self, job: &mut Running) -> Tried {
        let Ok(said) = self.ask_kit(job, Verb::Check).await else {
            return self.unless_silent(job, ANSWERS).await;
        };
        self.save_said(job, &said, true).await?;
        let now = Utc::now();
        let facts = updates::facts::Facts::of(&said, now);
        let can_wait = matches!(facts.prepare_failed, None | Some(Outcome::Source));
        if facts.is_up_to_date(now) == Some(true) && can_wait {
            if facts.prepare_failed.is_some() {
                let pool = &self.state().pool;
                let saved = updates::save_failure(pool, job.system, Failure::Source).await;
                saved.map_err(internal)?;
            }
            // Whoever has repaired it is told to press "Update now". That nothing was
            // installed says nothing about the others on the platform.
            self.came_back(job, false).await?;
            return Ok(self.end());
        }
        // Here nobody notices that it looks.
        if let Some(left) = self.is_left_alone(job, said.works).await? {
            return Ok(left);
        }
        go(job, CLOSE)
    }

    /// Looks who works, if that counts for this update, and ends it if somebody does. `works`
    /// is whether a `claude` runs without a terminal. `None` if it goes on.
    async fn is_left_alone(
        &self,
        job: &mut Running,
        works: Option<bool>,
    ) -> Result<Option<Next>, StepError> {
        let state = self.state();
        let why = why(job);
        if let Why::Window {
            starts_at, ends_at, ..
        } = why
        {
            // An admin has switched them off meanwhile.
            let everybody = rules::everybody(&state.pool).await;
            if everybody.map_err(internal)?.is_none() {
                return Ok(Some(self.end()));
            }
            let is_late = due::is_too_late(&state.pool, ends_at).await;
            if is_late.map_err(internal)? {
                let saved = updates::had_no_turn(&state.pool, job.system, starts_at).await;
                saved.map_err(internal)?;
                return Ok(Some(self.end()));
            }
        }
        let is_still_on = match why {
            Why::Start => door::is_on(&state.pool).await,
            Why::Emergency => emergency::is_locked(&state.pool, job.system).await,
            _ => Ok(true),
        };
        if !is_still_on.map_err(internal)? {
            return Ok(Some(self.end()));
        }
        // In an emergency that has begun nobody is let in, whoever has worked before.
        let is_locked = emergency::is_locked(&state.pool, job.system).await;
        if is_forced(why) || is_locked.map_err(internal)? {
            state.at_work.note(job.system, Vec::new());
            return Ok(None);
        }
        let mut work = in_use::look(state, job.system).await.map_err(internal)?;
        match works {
            Some(true) => work.push(Work::Scheduled),
            Some(false) => {}
            None => work.push(Work::NoAnswer),
        }
        let is_unsure = !work.is_empty() && !work.iter().any(Work::is_sure);
        if is_unsure && waited(job, "who works") < SOON {
            return self.asks_again().map(Some);
        }
        let is_in_use = !work.is_empty();
        state.at_work.note(job.system, work);
        if !is_in_use {
            return Ok(None);
        }
        if let Why::Admin { .. } = why {
            return Err(StepError::Fail(IN_USE.into()));
        }
        let saved = updates::put_off(&state.pool, job.system).await;
        saved.map_err(internal)?;
        note(job, PUT_OFF, &true);
        Ok(Some(self.end()))
    }

    async fn end_terminals(&self, job: &mut Running) -> Tried {
        // Once more, right before: it may be long after the first time. Nobody gets in from
        // here on, so nobody begins something meanwhile.
        let (hub, system) = (&self.state().hub, job.system);
        if !is_forced(why(job)) {
            hub.move_door(system, Leaf::Barred(Shut::Update));
            let Ok(said) = self.ask_kit(job, Verb::Check).await else {
                return self.unless_not_ended(job);
            };
            if let Some(left) = self.is_left_alone(job, said.works).await? {
                return Ok(left);
            }
        }
        // First, so that whoever is attached is told why.
        hub.move_door(system, Leaf::Closed(shut_for(why(job))));
        let Ok(agent) = hub.agent_behind(system) else {
            return self.unless_not_ended(job);
        };
        let Ok(there) = terminals::list(&agent).await else {
            return self.unless_not_ended(job);
        };
        if noted::<usize>(job, TERMINALS).is_none() {
            note(job, TERMINALS, &there.len());
        }
        let mut is_done = true;
        for terminal in there {
            job.act_now().await?;
            match terminals::end(&agent, terminal.id).await {
                Ok(_) => {
                    // Not before: one that does not end goes on, and asks for access to AWS
                    // with it every hour. If the answer is lost, the next look withdraws it.
                    auth::terminal::ended(&self.state().pool, job.system, terminal.id).await;
                    self.state().reports.closed(job.system, terminal.id);
                }
                Err(_) => is_done = false,
            }
            job.answered();
        }
        match is_done {
            true => go(job, RUN),
            false => self.unless_not_ended(job),
        }
    }

    /// Some may have ended already, so it says how many there were.
    fn unless_not_ended(&self, job: &mut Running) -> Tried {
        if waited(job, "the terminals") >= SOON {
            note(job, FAILURE, &Failure::NoAnswer);
            return go(job, OPEN);
        }
        self.asks_again()
    }

    /// From the first call on, only the kit can say whether something is installed.
    async fn begin_run(&self, job: &mut Running) -> Tried {
        let sent: Option<Sent> = noted(job, SENT);
        let has_sent = sent.is_some_and(|sent| sent.times > 0);
        let Ok(said) = self.ask_kit(job, Verb::State).await else {
            if has_sent {
                return go(job, WAIT);
            }
            if waited(job, "the kit") >= ANSWERS {
                let failure = match has_not_begun(job) {
                    Failure::NotBegun => Failure::NoAnswer,
                    other => other,
                };
                note(job, FAILURE, &failure);
                return go(job, OPEN);
            }
            return self.asks_again();
        };
        let mut sent = sent.unwrap_or(Sent {
            // The job's own, so that it stays the same whatever is lost.
            id: job.id.0,
            times: 0,
        });
        if said.run.as_ref().is_some_and(|run| run.id == sent.id) {
            return go(job, WAIT);
        }
        if sent.times >= MOST_SENT {
            note(job, CANCEL, &true);
            return go(job, WAIT);
        }
        let begins = Duration::from_secs(BEGINS_SECONDS.into());
        let begins = match why(job) {
            // Once more, after it was cut off: then people wait for that.
            Why::Start if noted(job, SECOND) != Some(true) => {
                begins.min(self.left_at_start(job.system).await?)
            }
            _ => begins,
        };
        if begins.is_zero() {
            note(job, FAILURE, &has_not_begun(job));
            return go(job, OPEN);
        }
        note(job, LEFT, &begins);
        sent.times += 1;
        note(job, SENT, &sent);
        let run = Verb::Run {
            id: sent.id,
            boot: said.boot,
            until: said.clock.saturating_add(begins.as_secs() as u32),
        };
        // Saves that it is asked for, before it is.
        self.tell_kit(job, run).await?;
        go(job, WAIT)
    }

    async fn wait_for_run(&self, job: &mut Running) -> Tried {
        let sent: Option<Sent> = noted(job, SENT);
        let sent = sent.ok_or_else(|| StepError::Fail("no run was sent".into()))?;
        let cancel = Verb::Cancel { id: sent.id };
        let mut said = self.ask_kit(job, Verb::State).await.ok();
        let is_known = |said: &Said| said.run.as_ref().is_some_and(|run| run.id == sent.id);
        if let Some(answer) = &said {
            if !is_known(answer) {
                if noted(job, CANCEL) != Some(true) {
                    // It did not arrive. Asking once more keeps a kit that says so again and
                    // again from being asked without a pause.
                    if noted(job, UNKNOWN) != Some(true) {
                        note(job, UNKNOWN, &true);
                        return self.asks_again();
                    }
                    forget(job, UNKNOWN);
                    return go(job, RUN);
                }
                // The kit remembers it, should it still come.
                return match self.tell_kit(job, cancel).await? {
                    Some(_) => self.came_to(job, Some(has_not_begun(job)), None),
                    None => self.asks_again(),
                };
            }
        }
        if noted(job, CANCEL) == Some(true) && said.is_some() {
            said = self.tell_kit(job, cancel).await?;
        }
        let Some(said) = said else {
            return self.gives_no_answer(job).await;
        };
        for what in ["the kit", "a connection", "the machine", "the end"] {
            forget_waiting(job, what);
        }
        forget(job, UNKNOWN);
        let Some(run) = said.run.filter(|run| run.id == sent.id) else {
            return self.asks_again();
        };
        let stage = Stage {
            step: run.step,
            count: run.count,
        };
        note(job, STAGE, &stage);
        match run.step {
            Step::Waiting => {
                let begins = noted(job, LEFT).map_or(BEGINS, |left: Duration| left + LATE);
                if waited(job, "the beginning") >= begins {
                    note(job, CANCEL, &true);
                }
                // It says that it waits, though it was called off. The kit never does.
                let is_off = noted(job, CANCEL) == Some(true);
                if is_off && waited(job, "the calling off") >= ANSWERS {
                    return self.gives_no_sign(job);
                }
                self.asks_again()
            }
            Step::Cancelled => self.came_to(job, Some(has_not_begun(job)), None),
            Step::Installing if waited(job, "the installation") >= INSTALLS => {
                self.gives_no_sign(job)
            }
            Step::Installing => self.asks_again(),
            // The kit says so until the VM has started anew.
            Step::Restarting if waited(job, "the restart") >= RESTARTS => self.gives_no_sign(job),
            Step::Restarting => self.asks_again(),
            Step::Ended
                if run.result == Some(Outcome::CutOff) && noted::<bool>(job, SECOND).is_none() =>
            {
                // It mends what the repair could not reach.
                note(job, SECOND, &true);
                let id = Uuid::new_v4();
                note(job, SENT, &Sent { id, times: 0 });
                go(job, RUN)
            }
            Step::Ended => self.came_to(job, failure(&run), run.stayed),
        }
    }

    fn came_to(&self, job: &mut Running, failure: Option<Failure>, stayed: Option<u32>) -> Tried {
        note(job, FAILURE, &failure);
        note(job, STAYED, &stayed);
        go(job, CHECK)
    }

    /// Once the VM is switched off and on. After that there is nothing left to try.
    fn gives_no_sign(&self, job: &mut Running) -> Tried {
        match noted(job, SWITCHED) {
            Some(true) => go(job, LEAVE),
            _ => go(job, BACK),
        }
    }

    async fn gives_no_answer(&self, job: &mut Running) -> Tried {
        if noted(job, SWITCHED) == Some(true) {
            let machine = self.machine(job.system).await?;
            if self.is_gone(job, &machine).await? {
                return self.has_no_machine(job);
            }
            return match waited(job, "the end") >= REPAIRS {
                true => self.gives_no_sign(job),
                false => self.asks_again(),
            };
        }
        let (now, other, most) = match self.state().hub.is_connected(job.system) {
            true => ("the kit", "a connection", ANSWERS),
            false => ("a connection", "the kit", REPAIRS),
        };
        forget_waiting(job, other);
        let is_long = waited(job, now) >= most;
        let machine = self.machine(job.system).await?;
        if self.is_gone(job, &machine).await? {
            return self.has_no_machine(job);
        }
        let is_silent = match self.answers(job, &machine).await {
            Some(false) => waited(job, "the machine") >= SILENT,
            // Or Proxmox did not say, which proves nothing.
            Some(true) | None => {
                forget_waiting(job, "the machine");
                false
            }
        };
        match is_long || is_silent {
            true => self.gives_no_sign(job),
            false => self.asks_again(),
        }
    }

    /// Whether Proxmox says for certain, some times in a row, that there is no such VM. Then
    /// nothing can be installing in it.
    async fn is_gone(&self, job: &mut Running, machine: &Machine) -> Result<bool, StepError> {
        // An error here would forget since when it is silent.
        let Ok(place) = self.place(machine).await else {
            return Ok(false);
        };
        match place.proxmox.prove(&place.expected, Marks::Tags).await {
            Err(NotOurs::Gone) => is_enough(job, MISSING).await,
            _ => {
                forget(job, MISSING);
                Ok(false)
            }
        }
    }

    fn has_no_machine(&self, job: &mut Running) -> Tried {
        note(job, FAILURE, &Failure::Gone);
        go(job, OPEN)
    }

    /// Whether the VM itself gives a sign, whatever is with its connection. `None` if nobody
    /// can say.
    async fn answers(&self, job: &mut Running, machine: &Machine) -> Option<bool> {
        let proven = self.prove(job, machine, Marks::Tags).await.ok()?;
        proven.proxmox.agent_ping(&proven.owned).await.ok()
    }

    /// The kit repairs what was cut off when the VM starts, and the kernel from before is
    /// started if a new one did not work.
    async fn switch_off_and_on(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        if noted(job, OFF) != Some(true) {
            self.is_switched_off(job, &machine).await?;
            note(job, OFF, &true);
            // An error of what follows would forget it, and it would be switched off again.
            job.save().await?;
        }
        let os = machine.os_volume.as_ref();
        let os = os.ok_or_else(|| StepError::Fail("the machine has no OS disk".into()))?;
        self.runs(job, &machine, os, Unused::Any).await?;
        note(job, SWITCHED, &true);
        let spent: Duration = noted(job, SPENT).unwrap_or_default();
        note(job, SPENT, &spent.min(WHOLE - AFTER));
        go(job, WAIT)
    }

    async fn is_switched_off(&self, job: &mut Running, machine: &Machine) -> Result<(), StepError> {
        let how = Off::Gently(self.state().machine_timing.shutdown);
        while self.power_off(job, machine, Marks::Tags, how).await? {
            // Whether it is off shows at the next look.
        }
        // It did not say goodbye if its plug was pulled.
        self.state().hub.disconnect_system(job.system);
        Ok(())
    }

    /// Only with the VM off is it certain that nothing goes on.
    async fn leave_off(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        self.is_switched_off(job, &machine).await?;
        tracing::error!(
            "system {}: it did not come back after an update, also after it was switched off and \
             on, and was left off",
            job.system.0
        );
        self.is_lost(job).await
    }

    /// Counts it together with the step, so once.
    async fn is_lost(&self, job: &mut Running) -> Tried {
        note(job, FAILURE, &Failure::NotBack);
        let begin = self.state().pool.begin().await;
        let begin = begin.context("cannot count a system that did not come back");
        let mut tx = begin.map_err(internal)?;
        // Whoever asks for updates themselves decides for nobody else.
        if why(job).is_by_itself() {
            let stopped = updates::is_lost(&mut tx, job.system).await;
            if let Some(whom) = stopped.map_err(internal)? {
                tracing::error!(
                    "too many systems did not come back after an update, so no window is used \
                     on the platform of system {} for its {}",
                    job.system.0,
                    match whom {
                        StoppedFor::Everybody => "systems, until an admin lets them go on",
                        StoppedFor::Owner => "owner, until an update of theirs has worked",
                    }
                );
            }
        }
        let next = go(job, OPEN)?;
        Ok(Next {
            tx: Some(tx),
            ..next
        })
    }

    /// Without Proxmox nothing can be done for the VM, and while there is a job the system
    /// can be neither deleted nor forgotten.
    async fn never_for_ever(&self, job: &mut Running, tried: Tried) -> Tried {
        if tried.is_err() {
            let machine = self.machine(job.system).await?;
            if self.is_gone(job, &machine).await? {
                return self.has_no_machine(job);
            }
        }
        if tried.is_err() && job.step_age() >= self.state().machine_timing.busy {
            return self.is_lost(job).await;
        }
        never_fails(tried)
    }

    async fn see_what_came(&self, job: &mut Running) -> Tried {
        let failure: Option<Failure> = noted(job, FAILURE);
        let is_good = failure.is_none_or(is_only_a_hint);
        match self.ask_kit(job, Verb::Check).await {
            Ok(said) => self.save_said(job, &said, is_good).await?,
            Err(_) if waited(job, "the kit") < ANSWERS => return self.asks_again(),
            // What the run said is enough.
            Err(_) => {}
        }
        go(job, OPEN)
    }

    async fn came_back(&self, job: &Running, of_window: bool) -> Result<(), StepError> {
        let context = "cannot save that a system came back";
        let tx = self.state().pool.begin().await.context(context);
        let mut tx = tx.map_err(internal)?;
        let saved = updates::came_back(&mut tx, job.system, of_window).await;
        saved.map_err(internal)?;
        tx.commit().await.context(context).map_err(internal)
    }

    async fn say_what_came(&self, job: &mut Running) -> Tried {
        let failure: Option<Failure> = noted(job, FAILURE);
        let ended = noted::<i32>(job, TERMINALS).unwrap_or(0);
        let saved = updates::save_end(
            &self.state().pool,
            job.system,
            failure,
            failure.is_none_or(is_only_a_hint),
            ended,
        );
        saved.await.map_err(internal)?;
        // The others say nothing about that.
        let has_run = !matches!(
            failure,
            Some(Failure::NotBack | Failure::NotBegun | Failure::NoAnswer | Failure::Gone)
        );
        if has_run {
            let of_window = why(job).is_by_itself();
            self.came_back(job, of_window).await?;
        }
        match failure.filter(|failure| !is_only_a_hint(*failure)) {
            Some(failure) => Err(StepError::Fail(failure.with_number(noted(job, STAYED)))),
            None => Ok(self.end()),
        }
    }
}

/// What people are told who are not let in.
fn shut_for(why: Why) -> Shut {
    match why {
        Why::Start => Shut::Start,
        Why::Emergency => Shut::Emergency,
        _ => Shut::Update,
    }
}

/// What there is to say of a run that is called off. What was cut off before is still so.
fn has_not_begun(job: &Running) -> Failure {
    match noted(job, SECOND) {
        Some(true) => Failure::CutOff,
        _ => Failure::NotBegun,
    }
}

/// While something may be installed, the job is not over.
fn never_fails(tried: Tried) -> Tried {
    match tried {
        Err(StepError::Fail(reason)) => Err(StepError::Retry(reason)),
        tried => tried,
    }
}
