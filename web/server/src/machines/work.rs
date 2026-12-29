//! The jobs of machines, and what their steps have in common.
//!
//! Which platform a machine is on decides who runs a step: [`super::on_proxmox`] or
//! [`super::on_ec2`]. What follows is about the first.
//!
//! A step can be cut off anywhere and is then run again, so each looks at the
//! VM, makes at most a few changes and looks again. [`MachineWork::look`] waits
//! until nothing that was asked for before is under way, and gives a new proof
//! that the VM is ours; [`MachineWork::act`] makes one change with it.
//!
//! What a step wants to know the next time goes into `job.data`, with [`note`]:
//! one key for each thing, so that no kind of job needs to know the others'.

use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};

use super::set_up::SET_UP;
use super::{create, delete, power, rebuild, restore, snapshot, update, Machine};
use crate::agent::{AgentClient, ExecSpec};
use crate::error::ApiError;
use crate::jobs::{Job, JobKind, Next, Phase, Running, StepError, Work};
use crate::platforms::{self, Kind};
use crate::systems::{self, CredentialId, SystemId};
use crate::AppState;

pub use super::on_proxmox::work::is_of;

pub type Tried = Result<Next, StepError>;

/// The version of the agent's protocol that this service speaks.
const AGENT_PROTOCOL: u32 = 1;
/// The most output of a command that has little to say.
const MAX_SMALL: usize = 1024;
/// How often a step may be refused something before it gives up. In between
/// are the waits that jobs make.
const MOST_REFUSALS: u32 = 4;
/// How long going back may be in somebody's way before that counts as stuck.
const STUCK: Duration = Duration::from_secs(10 * 60);
/// Whether going back needs an admin.
const NEEDS_ADMIN: &str = "needs_admin";
/// What keeps a machine from being removed, for an admin to read.
pub(super) const IN_THE_WAY: &str = "in_the_way";

/// What is done to machines, with one module for each kind of job.
#[derive(Clone)]
pub struct MachineWork(pub AppState);

impl Work for MachineWork {
    fn first(&self, kind: JobKind, phase: Phase) -> &'static str {
        match kind {
            JobKind::Create => create::first(phase),
            JobKind::Rebuild => rebuild::first(phase),
            JobKind::Start => power::first_of_start(phase),
            JobKind::Stop => power::first_of_stop(phase),
            JobKind::Delete => delete::first(phase),
            JobKind::SetUp => SET_UP,
            JobKind::Snapshot | JobKind::DropSnapshot => snapshot::first(phase),
            JobKind::Restore => restore::first(phase),
            JobKind::Update => update::first(phase),
        }
    }

    fn limit(&self, job: &Job) -> Option<Duration> {
        match job.kind {
            _ if update::comes_before_set_up(job) => None,
            JobKind::Create => create::limit(job),
            JobKind::Rebuild => rebuild::limit(job),
            JobKind::Start | JobKind::Stop => power::limit(job),
            JobKind::Delete => delete::limit(job),
            JobKind::SetUp => None,
            JobKind::Snapshot | JobKind::DropSnapshot => {
                snapshot::limit(job, &self.0.machine_timing)
            }
            JobKind::Restore => restore::limit(job, &self.0.machine_timing),
            // Each step ends by itself: what is being installed is never left alone.
            JobKind::Update => None,
        }
    }

    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Tried> {
        Box::pin(async move {
            // Of the job as it is now: a step can change what it says of itself.
            let may_need_admin = job.phase == Phase::Back && may_need_admin(job);
            let tried = match self.kind(job.system).await {
                Ok(Kind::Proxmox) => self.on_proxmox(job).await,
                Ok(Kind::Aws) => self.on_ec2(job).await,
                // Nothing is called without knowing where.
                Err(error) => Err(error),
            };
            match may_need_admin {
                true => going_back(job, tried).await,
                false => tried,
            }
        })
    }
}

/// How [`MachineWork::power_off`] does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// Asks the system in the VM, and pulls the plug if it is not off after so
    /// long.
    Gently(Duration),
    /// Pulls the plug: for a VM with nothing on it that is worth anything.
    AtOnce,
}

impl MachineWork {
    pub(super) fn state(&self) -> &AppState {
        &self.0
    }

    /// Where the system's machine is. Without a machine there is nothing anywhere, and the
    /// steps find that out themselves, as those for a Proxmox always did.
    async fn kind(&self, system: SystemId) -> Result<Kind, StepError> {
        let found = platforms::kind_of(&self.0.pool, system).await;
        Ok(found.map_err(internal)?.unwrap_or(Kind::Proxmox))
    }

    /// The job's machine, as the database has it now.
    pub async fn machine(&self, system: SystemId) -> Result<Machine, StepError> {
        let machine = super::find(&self.0.pool, system).await.map_err(internal)?;
        machine.ok_or_else(|| StepError::Fail("the system has no machine".into()))
    }

    /// A transaction for `Next.tx`: begun last.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, StepError> {
        let begun = self.0.pool.begin().await;
        begun
            .context("cannot begin a transaction")
            .map_err(internal)
    }

    /// The credential that the VM has enrolled with, other than `except`. If
    /// there is none yet, sees to it with `deliver` that the VM has a good token, and
    /// is to be called again a little later; it fails if that takes too long.
    ///
    /// The credential may be a pending one, and the machine may enrol once more
    /// after this, with a token that was on its way. Whoever verifies the machine
    /// asks again for the newest, and for its agent with `Hub::agent_with`.
    ///
    /// The VM deletes a file that it does not like without a word, so only a
    /// missing enrolment tells that something is wrong.
    pub async fn enrolled(
        &self,
        job: &mut Running,
        except: Option<CredentialId>,
        deliver: impl AsyncFnOnce(&mut Running) -> Result<(), StepError>,
    ) -> Result<Option<CredentialId>, StepError> {
        let found = systems::enrolled(&self.0.pool, job.system, except).await;
        if let Some((credential, _)) = found.map_err(internal)? {
            return Ok(Some(credential));
        }
        // Before it waits for long: what counts is asked in `deliver`.
        let is_let_in = systems::is_let_in(&self.0.pool, job.system, except).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        let timing = self.0.machine_timing;
        if waited(job, "enrolment") >= timing.enrol {
            let reason = "the machine was started, but did not connect to this service";
            return Err(StepError::Fail(reason.into()));
        }
        let delivered: Option<DateTime<Utc>> = noted(job, "delivered");
        if delivered.is_none_or(|at| since(at) >= timing.token) {
            deliver(job).await?;
        }
        Ok(None)
    }

    /// Whether the workspace behind `agent` is up; `None` if there is no
    /// connection. If not, ask again a little later; it fails if that takes too
    /// long.
    pub async fn is_up(
        &self,
        job: &mut Running,
        agent: Option<&AgentClient>,
    ) -> Result<bool, StepError> {
        let healthy = match agent {
            Some(agent) => healthy(agent).await,
            None => Err("the machine is not connected".into()),
        };
        let Err(reason) = healthy else {
            return Ok(true);
        };
        if waited(job, "workspace") >= self.0.machine_timing.workspace {
            let reason = format!("the machine's workspace did not come up: {reason}");
            return Err(StepError::Fail(reason));
        }
        tracing::debug!("job {}: not up yet: {reason}", job.id.0);
        Ok(false)
    }
}

/// Jobs for snapshots and updates never need an admin to end: see [`snapshot`].
fn may_need_admin(job: &Job) -> bool {
    match job.kind {
        JobKind::Snapshot | JobKind::DropSnapshot | JobKind::Restore | JobKind::Update => false,
        _ => !update::comes_before_set_up(job),
    }
}

/// There is nowhere left to go back to, so what fails is tried for ever. The jobs
/// layer logs a [`StepError::Fail`] then as an error, and the owner is shown
/// that somebody has to help: see [`needs_admin`].
async fn going_back(job: &mut Running, tried: Tried) -> Tried {
    let error = match tried {
        Ok(next) => {
            if needs_admin(job) {
                forget(job, NEEDS_ADMIN);
            }
            return Ok(next);
        }
        // Nobody should be in the way for so long.
        Err(StepError::Retry(reason)) if job.step_age() >= STUCK => StepError::Fail(reason),
        Err(error) => error,
    };
    if matches!(error, StepError::Fail(_)) && !needs_admin(job) {
        note(job, NEEDS_ADMIN, &true);
        // The error would forget it. If this fails, the next try notes it.
        let _ = job.save().await;
    }
    Err(error)
}

/// The owner, or an administrator, wants no machine to get in as this system.
pub(super) fn shut_out() -> StepError {
    StepError::Fail("the system was disconnected before it was ready".into())
}

/// Whether the job can only go back once an admin has helped.
pub fn needs_admin(job: &Job) -> bool {
    job.phase == Phase::Back && noted(job, NEEDS_ADMIN) == Some(true)
}

/// What the owner is told then, and when a VM was left. `error` is why the
/// machine was to be removed.
pub fn left(error: Option<&str>) -> String {
    format!(
        "{}; its machine cannot be removed: an administrator has to look at it",
        error.unwrap_or("the machine could not be made")
    )
}

/// As [`left`], with what helps if that is known.
pub fn left_by(job: &Job) -> String {
    let left = left(job.error.as_deref());
    match noted::<String>(job, IN_THE_WAY) {
        Some(why) => format!("{left}. {why}"),
        None => left,
    }
}

/// Whether people can work there: the agent speaks our protocol, commands run
/// as the user they should, and home and workspace can be written. The error is
/// for the user, and quotes nothing that the machine said.
pub async fn healthy(agent: &AgentClient) -> Result<(), String> {
    let health = agent.health().await.map_err(|error| error.to_string())?;
    if health.protocol != AGENT_PROTOCOL {
        return Err("its agent speaks another version of the protocol".into());
    }
    let id = run(agent, &["id", "-u"]).await?;
    if id.0 != 0 || id.1.trim_ascii() != b"1000" {
        return Err("commands do not run as the user they should".into());
    }
    const CAN_WRITE: &str = r#"for d in /workspace /home/claude; do f=$(mktemp "$d/.triple-c.XXXXXX") && rm "$f" || exit 1; done"#;
    match run(agent, &["sh", "-c", CAN_WRITE]).await?.0 {
        0 => Ok(()),
        _ => Err("its home or its workspace cannot be written".into()),
    }
}

/// Runs a command as the owner would, and gives its exit code and output.
pub(super) async fn run(agent: &AgentClient, command: &[&str]) -> Result<(i64, Vec<u8>), String> {
    let spec = ExecSpec {
        cmd: command.iter().map(|word| word.to_string()).collect(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    let done = agent.exec(&spec, MAX_SMALL).await;
    let done = done.map_err(|error| error.to_string())?;
    Ok((done.exit_code, done.stdout))
}

/// Counts a failure that will hardly pass by itself. The step is tried again a
/// few times, and then the job goes back.
pub async fn failed(job: &mut Running, reason: String) -> StepError {
    match is_enough(job, "refusals").await {
        Ok(false) => StepError::Retry(reason),
        Ok(true) => StepError::Fail(reason),
        Err(error) => error,
    }
}

/// Counts a failure of this step under `what`, and says whether there were too
/// many. Each thing that is decided by it has a count of its own.
pub(super) async fn is_enough(job: &mut Running, what: &str) -> Result<bool, StepError> {
    let before: Option<(String, u32)> = noted(job, what);
    let here = format!("{:?} {}", job.phase, job.step);
    let count = 1 + before.map_or(0, |(step, count)| if step == here { count } else { 0 });
    note(job, what, &(here, count));
    // An error would forget it otherwise.
    job.save().await?;
    Ok(count >= MOST_REFUSALS)
}

/// Why is in the log only.
pub fn internal(error: impl Into<ApiError>) -> StepError {
    match error.into() {
        ApiError::Internal(cause) => tracing::error!("a job: {cause:#}"),
        other => tracing::error!("a job: {other:?}"),
    }
    StepError::Retry("internal error".into())
}

/// Keeps something in `job.data` for the steps that follow. Never a secret that is not sealed. An
/// error of the step forgets it, unless [`Running::save`] was called.
pub fn note(job: &mut Running, key: &str, value: &impl Serialize) {
    let value = serde_json::to_value(value).expect("notes are plain data");
    match job.data.as_object_mut() {
        Some(data) => {
            data.insert(key.into(), value);
        }
        None => job.data = json!({ key: value }),
    }
}

/// What was noted, if it was.
pub fn noted<T: DeserializeOwned>(job: &Job, key: &str) -> Option<T> {
    let value = job.data.get(key).filter(|value| !value.is_null())?;
    serde_json::from_value(value.clone()).ok()
}

pub fn forget(job: &mut Running, key: &str) {
    note(job, key, &Value::Null);
}

/// How long the step has waited for `what`: since this was first asked in it,
/// across tries, without the time that the service was down.
pub fn waited(job: &mut Running, what: &str) -> Duration {
    let key = format!("waits for {what}");
    let here = format!("{:?} {}", job.phase, job.step);
    let age = job.step_age();
    match noted::<(String, Duration)>(job, &key) {
        Some((step, begun)) if step == here => age.saturating_sub(begun),
        _ => {
            note(job, &key, &(here, age));
            Duration::ZERO
        }
    }
}

fn since(at: DateTime<Utc>) -> Duration {
    (Utc::now() - at).to_std().unwrap_or_default()
}
