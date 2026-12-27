//! What the kit says about a system.
//!
//! Whoever has root in the system can make it say anything. So only numbers, dates, words
//! that are known and versions in a small alphabet get through, and nothing of what cannot
//! be read is ever shown or logged.

use chrono::{DateTime, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Packages {
    pub release: Option<Text>,
    pub waiting: Option<u32>,
    pub security: Option<u32>,
    pub kept_back: Option<u32>,
    pub held: Option<u32>,
    #[serde(default, deserialize_with = "maybe_time")]
    pub lists_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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
