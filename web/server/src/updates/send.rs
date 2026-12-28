//! The way to the kit: from the workspace, through its Docker, into the VM.
//!
//! The kit goes along each time, so there are never two versions to think of. **It never
//! gets a secret.** What it answers may be made up by anybody with root there: see
//! [`super::facts`].

use uuid::Uuid;

use super::facts::{self, Said};
use super::kit;
use crate::agent::{AgentClient, AgentError, ExecSpec};

/// Runs in the workspace, as root. `$1` is what runs in the VM, and the rest goes to that.
const WAY_IN: &str = include_str!("way_in.sh");
/// Keeps the kit in the VM and becomes it.
const SEND: &str = include_str!("send.py");
/// How [`WAY_IN`] ends if there is no Docker, or no workspace in it.
const NO_DOCKER: i64 = 96;
/// More than the kit ever says, and [`facts::read`] reads.
const MAX_OUTPUT: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// Looks at everything. Installs nothing.
    Check,
    /// Only how far a run is.
    State,
    /// Begins to download, and does not wait for that.
    Prepare,
    /// The same, after it has asked the package sources anew, unless that was only minutes
    /// ago. The kit does so if it is asked for a package by name.
    PrepareAnew,
    /// Begins to install, unless the VM has started anew since or its clock is past `until`.
    /// The same `id` a second time begins nothing new.
    Run { id: Uuid, boot: Uuid, until: u32 },
    /// Calls it off, unless installing has begun.
    Cancel { id: Uuid },
}

impl Verb {
    fn arguments(self) -> Vec<String> {
        match self {
            Verb::Check => vec!["check".into()],
            Verb::State => vec!["state".into()],
            Verb::Prepare => vec!["prepare".into()],
            Verb::PrepareAnew => ["prepare", "--need", "apt"].map(String::from).into(),
            Verb::Run { id, boot, until } => vec![
                "run".into(),
                id.to_string(),
                boot.to_string(),
                until.to_string(),
            ],
            Verb::Cancel { id } => vec!["cancel".into(), id.to_string()],
        }
    }
}

/// None of them says that something failed, or that nothing is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAsked {
    /// The system has no connection.
    NotConnected,
    /// There is no Docker that the workspace can ask, or no workspace in it.
    NoDocker,
    /// Whatever else it was, such as a Docker that starts anew: ask again.
    NoAnswer,
}

/// Asks once. The agent does not count it as a use of the system. The kit may have done
/// what it was asked for, whatever comes of this.
pub async fn ask(agent: &AgentClient, verb: Verb) -> Result<Said, NotAsked> {
    // Less than the agent's client waits.
    let command = ["timeout", "-k", "2", "50", "sh", "-c", WAY_IN];
    let mut cmd: Vec<String> = command.map(String::from).into();
    cmd.extend(["triple-c-update".into(), SEND.into()]);
    cmd.extend(verb.arguments());
    let spec = ExecSpec {
        cmd,
        user: "root".into(),
        working_dir: None,
        env: vec![format!("KIT={}", kit())],
    };
    let done = agent.exec_in_background(&spec, MAX_OUTPUT).await;
    let done = done.map_err(|error| match error {
        AgentError::NotConnected => NotAsked::NotConnected,
        _ => NotAsked::NoAnswer,
    })?;
    match done.exit_code {
        0 => facts::read(&done.stdout).map_err(|_| NotAsked::NoAnswer),
        NO_DOCKER => Err(NotAsked::NoDocker),
        _ => Err(NotAsked::NoAnswer),
    }
}
