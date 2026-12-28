//! The editor on a system: a script puts it there, starts and ends it, and says how it is.
//!
//! The download takes longer than a command may, so that part goes on by itself, and whoever
//! wants to know asks again and again. Which program it is says this service, with a SHA-256:
//! wherever it comes from, no other one is unpacked.
//!
//! All that the script prints is from the system, whose user can say what they like there: only
//! words that are known here are told, and numbers.

use std::fmt;
use std::time::Duration;

use serde::Serialize;
use url::Url;
use zeroize::Zeroizing;

use super::pinned::{Archive, Release};
use super::EDITOR_PORT;
use crate::agent::{AgentClient, AgentError};
use crate::terminals;

const SCRIPT: &str = include_str!("editor.sh");
/// What VS Code is set to until its user sets it: light or dark as the computer is, and none of
/// its own AI, which would need an account at GitHub.
const SETTINGS: &str = r#"{
  "window.autoDetectColorScheme": true,
  "chat.disableAIFeatures": true,
  "chat.agentHost.enabled": false
}"#;
/// Claude's own, as Open VSX has it.
const EXTENSION: &str = "Anthropic.claude-code";
const LOOK_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LOOK: usize = 1024;
/// It gives what runs ten seconds to end, twice.
const STOP_TIMEOUT: Duration = Duration::from_secs(40);

/// What the script is to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Look,
    Open(How),
    Stop,
}

/// How it is to be opened. Not one of these ends an editor that answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct How {
    /// Whether Claude's extension is to be installed too.
    pub extension: bool,
    /// Whether one that is there and does not answer is to be ended first, with all that runs in
    /// it. Without this it is left alone.
    pub end_first: bool,
    /// Whether it is to be installed again, though it is there.
    pub install_again: bool,
}

/// What opening has done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// It was begun just now.
    Begun,
    /// One was there already, or on its way.
    WasThere,
}

/// The command for it. Everybody on the system can read all of it.
pub fn command(what: Do, release: &Release, from: &Url, port: u16) -> Vec<String> {
    let (word, how) = match what {
        Do::Look => ("look", How::default()),
        Do::Open(how) => ("open", how),
        Do::Stop => ("stop", How::default()),
    };
    let extension = if how.extension { EXTENSION } else { "" };
    let how = match (how.end_first, how.install_again) {
        (false, false) => "",
        (true, false) => "end-first",
        (false, true) => "install-again",
        (true, true) => "end-first install-again",
    };
    let archive = |archive: &Archive| format!("{} {}", archive.sha256, archive.size);
    [
        "/bin/sh",
        "-c",
        SCRIPT,
        "triple-c-editor",
        word,
        release.version,
        from.as_str().trim_end_matches('/'),
        &archive(&release.amd64),
        &archive(&release.arm64),
        &port.to_string(),
        SETTINGS,
        extension,
        how,
        SCRIPT,
    ]
    .map(String::from)
    .into()
}

/// How the editor of a system is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    None,
    Installing,
    /// Claude's, in the editor that is there by now.
    Extension,
    Starting,
    Running,
    /// It is there and does not answer: the system may be busy. Its terminals are there too.
    Silent,
    Failed,
}

#[derive(Default, PartialEq, Eq, Serialize)]
pub struct Look {
    pub state: State,
    /// Of the one that runs.
    pub version: Option<String>,
    /// Why it failed the last time, for people.
    pub problem: Option<&'static str>,
    /// How much of the archive is there while it is installed.
    pub bytes: Option<u64>,
    /// Whether the one that would be started is there already.
    pub installed: bool,
    /// Another version that is there, from before.
    pub before: Option<String>,
    /// Whether the one that is there did not start, so that installing it again may help.
    pub is_broken: bool,
    /// Whether Claude's extension was asked for and could not be had.
    pub extension_failed: bool,
    /// How much memory the system has left, in MiB.
    pub memory: Option<u64>,
}

impl fmt::Debug for Look {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut look = f.debug_struct("Look");
        look.field("state", &self.state).finish_non_exhaustive()
    }
}

impl Look {
    /// Reads what the script printed. Whatever makes no sense is left out.
    pub fn read(printed: &str) -> Look {
        let mut look = Look::default();
        let version = |value: &str| is_version(value).then(|| value.into());
        for line in printed.lines() {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            match name {
                "state" => {
                    (look.state, look.problem) = read_state(value);
                    look.is_broken = value == "failed start";
                }
                "version" => look.version = version(value),
                "before" => look.before = version(value),
                "bytes" => look.bytes = value.parse().ok(),
                "installed" => look.installed = true,
                "no-extension" => look.extension_failed = true,
                "memory" => look.memory = value.parse().ok(),
                _ => {}
            }
        }
        look
    }
}

fn is_version(text: &str) -> bool {
    let is_good = |byte: u8| byte.is_ascii_digit() || byte == b'.';
    (1..=20).contains(&text.len()) && text.bytes().all(is_good)
}

fn read_state(text: &str) -> (State, Option<&'static str>) {
    let state = match text {
        "installing" => State::Installing,
        "extension" => State::Extension,
        "starting" => State::Starting,
        "running" => State::Running,
        "silent" => State::Silent,
        _ => match text.strip_prefix("failed") {
            Some(why) => return (State::Failed, Some(problem(why.trim()))),
            None => State::None,
        },
    };
    (state, None)
}

fn problem(why: &str) -> &'static str {
    match why {
        "machine" => "there is no editor for this sort of machine: it has to be amd64 or arm64",
        "tools" => "the system has no tar, gzip or sha256sum, which installing the editor needs",
        "space" => {
            "the home folder of the system has too little room: the editor needs 1.5 GB free to \
             be installed"
        }
        "reach" => {
            "the system does not reach the place that the editor comes from, which is github.com \
             if no admin has set another one"
        }
        "download" => "the editor could not be downloaded; try again later",
        "sum" => {
            "what was downloaded is not the editor that this service knows, so it was thrown away"
        }
        "unpack" => "the editor could not be unpacked: the disk of the system may be full",
        "port" => {
            "something else on the system listens where the editor would: end that program first"
        }
        "start" => {
            "the editor did not start; ~/.local/share/triple-c/editor/log on the system says why"
        }
        _ => "the editor could not be started",
    }
}

/// How it is. That is no use of the system.
pub async fn look(agent: &AgentClient, release: &Release, from: &Url) -> Result<Look, AgentError> {
    let command = command(Do::Look, release, from, EDITOR_PORT);
    let done = terminals::run_in_background(agent, command, MAX_LOOK, LOOK_TIMEOUT).await?;
    match done.exit_code {
        0 => Ok(Look::read(&String::from_utf8_lossy(&done.stdout))),
        _ => Err(AgentError::Broken),
    }
}

/// Whether something of an editor holds its folder, which nobody knows about.
const HELD: i64 = 4;

/// Sees to it that it runs, with `env` in its environment if it does not yet. That takes its
/// time: ask [`look`]. `None` if something else there is in the way.
pub async fn open(
    agent: &AgentClient,
    release: &Release,
    from: &Url,
    how: How,
    env: &[Zeroizing<String>],
) -> Result<Option<Opened>, AgentError> {
    let command = command(Do::Open(how), release, from, EDITOR_PORT);
    let done = terminals::run(agent, command, env).await?;
    match done.exit_code {
        0 if done.stdout.starts_with(b"begun") => Ok(Some(Opened::Begun)),
        0 => Ok(Some(Opened::WasThere)),
        HELD => Ok(None),
        _ => Err(AgentError::NotStarted),
    }
}

/// Ends it with all that runs in it, or its installation.
pub async fn stop(agent: &AgentClient, release: &Release, from: &Url) -> Result<(), AgentError> {
    let command = command(Do::Stop, release, from, EDITOR_PORT);
    let done = terminals::run_within(agent, command, &[], STOP_TIMEOUT).await?;
    match done.exit_code {
        0 => Ok(()),
        _ => Err(AgentError::Broken),
    }
}
