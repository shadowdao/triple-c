//! What the kit says about a system.
//!
//! Whoever has root in the system can make it say anything. So only numbers, dates, words
//! that are known and versions in a small alphabet get through, and nothing of what cannot
//! be read is ever shown or logged.

use chrono::{DateTime, TimeDelta, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

/// The kit's own tests keep it below 2 KiB.
const MAX_BYTES: usize = 8 * 1024;
const MAX_TEXT: usize = 64;
/// As many as the kit can be asked for.
const MAX_NEEDS: usize = 20;
/// 1 January 2100.
const MAX_TIME: u32 = 4_102_444_800;

/// Says nothing of what was in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("what the system said about its updates cannot be read")
    }
}

impl std::error::Error for Unreadable {}

/// A version, or the name of a package or a kernel.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct Text(String);

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Text {
    type Error = Unreadable;

    fn try_from(text: String) -> Result<Text, Unreadable> {
        let is_good = (1..=MAX_TEXT).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".+:~-".contains(&byte));
        if is_good {
            Ok(Text(text))
        } else {
            Err(Unreadable)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// It has not begun, and can be called off.
    Waiting,
    Installing,
    Restarting,
    /// It has not begun, and never will.
    Cancelled,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    NoNetwork,
    NoRoom,
    Locked,
    /// Some package sources did not answer. The rest was updated.
    Source,
    Dpkg,
    /// It was cut off, and the VM has repaired itself. Nobody has looked at the workspace.
    CutOff,
    Failed,
    /// `dpkg` was cut off before. Nothing can be downloaded until a run that has begun
    /// finishes that, since it runs scripts of packages.
    Interrupted,
    /// The VM was updated. Docker did not say what is with the workspace, or it does not run.
    Workspace,
    /// All was installed, but the VM did not restart: something held it up, or somebody
    /// installed packages all the time. It is never forced to while one is being installed.
    NoRestart,
}

/// Whether a package is there in the version that is needed, in the VM and in the
/// workspace. It is the worse one of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Is {
    Met,
    Absent,
    Held,
    NotOffered,
    Old,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub step: Step,
    /// How many packages it installs. Not known before it begins.
    pub count: Option<u32>,
    pub repairs: u32,
    /// How many packages it should have installed and did not. Unless this is 0, the
    /// system is not up to date, whatever `result` is. Not known before it has ended, nor
    /// if nobody could ask the workspace.
    pub stayed: Option<u32>,
    /// Always there if it has ended.
    pub result: Option<Outcome>,
}

/// What VM and workspace have in common. `None` is "not known", here and below.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Packages {
    pub release: Option<Text>,
    pub waiting: Option<u32>,
    pub security: Option<u32>,
    pub kept_back: Option<u32>,
    pub held: Option<u32>,
    #[serde(
        default,
        deserialize_with = "maybe_time",
        serialize_with = "maybe_seconds"
    )]
    pub lists_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Vm {
    #[serde(flatten)]
    pub state: Packages,
    pub kernel: Option<Text>,
    /// The one that a restart would start.
    pub kernel_new: Option<Text>,
    /// One that did not start, and is not tried again.
    pub kernel_failed: Option<Text>,
    pub docker: Option<Text>,
    /// Docker is not Ubuntu's but Docker's own.
    pub docker_ce: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Workspace {
    #[serde(flatten)]
    pub state: Packages,
    pub claude: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Need {
    pub name: Text,
    pub is: Is,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Said {
    pub kit: u32,
    /// Another one after each start of the VM.
    pub boot: Uuid,
    /// Seconds since the VM started.
    pub clock: u32,
    /// By the VM's own clock.
    #[serde(deserialize_with = "time")]
    pub at: DateTime<Utc>,
    pub preparing: bool,
    #[serde(default, deserialize_with = "maybe_time")]
    pub prepared_at: Option<DateTime<Utc>>,
    pub prepare_failed: Option<Outcome>,
    /// The last one. It has to be named, also if there was none: "not known" must not look
    /// like "nothing is going on".
    #[serde(deserialize_with = "Option::deserialize")]
    pub run: Option<Run>,
    pub vm: Option<Vm>,
    pub workspace: Option<Workspace>,
    /// Something old runs, and a restart would help.
    pub old_runs: Option<bool>,
    /// The VM was restarted for that, and something looks old again.
    pub still_old: Option<bool>,
    /// A `claude` runs in the workspace without a terminal.
    pub works: Option<bool>,
    pub free_mib: Option<u32>,
    pub boot_free_mib: Option<u32>,
    #[serde(default)]
    pub needs: Vec<Need>,
}

/// What is kept of it, as the column `facts`, and shown on the page. Its dates are by our
/// clock.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Facts {
    pub vm: Option<Vm>,
    pub workspace: Option<Workspace>,
    pub old_runs: Option<bool>,
    pub still_old: Option<bool>,
    pub free_mib: Option<u32>,
    pub boot_free_mib: Option<u32>,
    #[serde(
        default,
        deserialize_with = "maybe_time",
        serialize_with = "maybe_seconds"
    )]
    pub prepared_at: Option<DateTime<Utc>>,
    pub prepare_failed: Option<Outcome>,
    /// How many packages the last run did not install, though it should have.
    pub stayed: Option<u32>,
}

/// How long a list of packages says what there is. There is a look each day.
const LISTS_GOOD: TimeDelta = TimeDelta::hours(48);
/// How old lists are fetched anew: the kit does it after 20 hours.
const LISTS_FRESH: TimeDelta = TimeDelta::hours(20);
/// How long nothing is downloaded again that was downloaded.
const PREPARED: TimeDelta = TimeDelta::hours(2);

impl Facts {
    /// `now` is when `said` came.
    pub fn of(said: &Said, now: DateTime<Utc>) -> Facts {
        // By how long ago it was, since a system's clock may be wrong. What is still to
        // come there was never.
        let ours = |at: Option<DateTime<Utc>>| {
            let age = said.at - at?;
            (age >= TimeDelta::zero()).then(|| now - age)
        };
        let mut facts = Facts {
            vm: said.vm.clone(),
            workspace: said.workspace.clone(),
            old_runs: said.old_runs,
            still_old: said.still_old,
            free_mib: said.free_mib,
            boot_free_mib: said.boot_free_mib,
            prepared_at: ours(said.prepared_at),
            prepare_failed: said.prepare_failed,
            stayed: said.run.as_ref().and_then(|run| run.stayed),
        };
        if let Some(vm) = &mut facts.vm {
            vm.state.lists_at = ours(vm.state.lists_at);
        }
        if let Some(workspace) = &mut facts.workspace {
            workspace.state.lists_at = ours(workspace.state.lists_at);
        }
        facts
    }

    /// A number of both together, or `None` if one of them did not say.
    pub fn sum(&self, of: impl Fn(&Packages) -> Option<u32>) -> Option<u64> {
        let vm = of(&self.vm.as_ref()?.state)?;
        let workspace = of(&self.workspace.as_ref()?.state)?;
        Some(u64::from(vm) + u64::from(workspace))
    }

    /// When the older one of the two lists of packages is from.
    pub fn lists_at(&self) -> Option<DateTime<Utc>> {
        let vm = self.vm.as_ref()?.state.lists_at?;
        Some(vm.min(self.workspace.as_ref()?.state.lists_at?))
    }

    fn are_lists_from(&self, now: DateTime<Utc>, most: TimeDelta) -> bool {
        self.lists_at().is_some_and(|at| now - at <= most)
    }

    /// Whether the package sources need not be asked again.
    pub fn are_lists_fresh(&self, now: DateTime<Utc>) -> bool {
        self.are_lists_from(now, LISTS_FRESH)
    }

    /// Whether all that would be installed was downloaded a short time ago.
    pub fn is_prepared(&self, now: DateTime<Utc>) -> bool {
        self.prepare_failed.is_none() && self.prepared_at.is_some_and(|at| now - at <= PREPARED)
    }

    /// `None` is "not known", which is never the same as yes.
    pub fn is_up_to_date(&self, now: DateTime<Utc>) -> Option<bool> {
        let waiting = |place: Option<&Packages>| place.and_then(|place| place.waiting);
        let vm = waiting(self.vm.as_ref().map(|vm| &vm.state));
        let workspace = waiting(self.workspace.as_ref().map(|place| &place.state));
        let waits = [vm, workspace].iter().flatten().any(|count| *count > 0);
        // One of them is enough to say no.
        if waits || self.old_runs == Some(true) {
            return Some(false);
        }
        let is_known = vm.is_some() && workspace.is_some() && self.old_runs.is_some();
        (is_known && self.are_lists_from(now, LISTS_GOOD)).then_some(true)
    }

    /// Since when the system is known to have all that there is: when it asked the package
    /// sources, if all of them have answered and there is nothing left. What Ubuntu keeps
    /// back counts only while somebody holds something: that may be what it needs.
    pub fn has_all_since(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let has_none = |of: fn(&Packages) -> Option<u32>| self.sum(of) == Some(0);
        let is_free = has_none(|place| place.held) || has_none(|place| place.kept_back);
        let is_all = self.is_up_to_date(now) == Some(true) && self.prepare_failed.is_none();
        (is_all && is_free).then(|| self.lists_at()).flatten()
    }

    /// Whether nothing can be installed only because somebody holds something, which others
    /// may need: nobody but them can change that.
    pub fn is_held_up(&self, now: DateTime<Utc>) -> bool {
        let has_some = |of: fn(&Packages) -> Option<u32>| self.sum(of) > Some(0);
        let is_so = has_some(|place| place.held) && has_some(|place| place.kept_back);
        is_so && self.is_up_to_date(now) == Some(true)
    }
}

/// Reads the one line that the kit has printed.
pub fn read(said: &[u8]) -> Result<Said, Unreadable> {
    if said.len() > MAX_BYTES {
        return Err(Unreadable);
    }
    let line = said.strip_suffix(b"\n").ok_or(Unreadable)?;
    if line.contains(&b'\n') {
        return Err(Unreadable);
    }
    let said: Said = serde_json::from_slice(line).map_err(|_| Unreadable)?;
    let has_ended_somehow = said
        .run
        .as_ref()
        .is_some_and(|run| run.step == Step::Ended && run.result.is_none());
    if has_ended_somehow || said.needs.len() > MAX_NEEDS {
        return Err(Unreadable);
    }
    Ok(said)
}

fn time<'de, D: Deserializer<'de>>(from: D) -> Result<DateTime<Utc>, D::Error> {
    let seconds = u32::deserialize(from)?;
    DateTime::from_timestamp(seconds.into(), 0)
        .filter(|_| seconds < MAX_TIME)
        .ok_or_else(|| D::Error::custom(Unreadable))
}

fn maybe_time<'de, D: Deserializer<'de>>(from: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    #[derive(Deserialize)]
    struct Time(#[serde(deserialize_with = "time")] DateTime<Utc>);
    Ok(Option::<Time>::deserialize(from)?.map(|Time(time)| time))
}

fn maybe_seconds<S: Serializer>(at: &Option<DateTime<Utc>>, to: S) -> Result<S::Ok, S::Error> {
    // As the kit writes it.
    at.map(|at| at.timestamp()).serialize(to)
}
