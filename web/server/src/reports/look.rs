//! One look at a system, and what it says. All of that is the system's to choose:
//! what does not read as it should is left out.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, MAX_OUTPUT};
use crate::backends::is_unseen;
use crate::terminals::{self, TerminalId, MAX_NAME, MOST_PER_SYSTEM};

const SCRIPT: &str = include_str!("look.sh");
/// How long the system lets it take. Asking Claude Code has its own limit, with
/// which it stays below this.
const LIMIT: &str = "8";
/// The most processes of a terminal that are looked at.
const MOST_PROCESSES: usize = 20;
/// The version of what the hooks write.
const VERSION: i64 = 1;

/// What a hook is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Event {
    UserPromptSubmit,
    Stop,
    StopFailure,
    Interrupt,
}

impl Event {
    pub(super) const ALL: [Event; 4] = [
        Event::UserPromptSubmit,
        Event::Stop,
        Event::StopFailure,
        Event::Interrupt,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Event::UserPromptSubmit => "UserPromptSubmit",
            Event::Stop => "Stop",
            Event::StopFailure => "StopFailure",
            Event::Interrupt => "Interrupt",
        }
    }
}

/// What the hooks of a terminal said last.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Hook {
    pub event: Event,
    /// By the system's clock, in ms.
    pub at: i64,
    kind: Option<String>,
    /// Not cleaned yet.
    pub message: Option<String>,
}

impl Hook {
    /// Why the turn failed, in words of this service: those of the server could
    /// say anything.
    pub(super) fn failure(&self) -> &'static str {
        match self.kind.as_deref().unwrap_or_default() {
            "rate_limit" => "usage limit reached",
            "overloaded" => "Claude is overloaded",
            "authentication_failed" | "oauth_org_not_allowed" => "Claude needs to be signed in",
            "billing_error" => "a problem with the payment",
            "invalid_request" => "Claude refused the request",
            "model_not_found" => "the model was not found",
            "max_output_tokens" => "the answer became too long",
            "server_error" => "an error at Claude",
            _ => "an error ended it",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Process {
    pub pid: i64,
    pub is_gone: bool,
    /// Whether its Claude Code keeps its things where nobody looks.
    pub is_elsewhere: bool,
}

/// A terminal of Claude that is there.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Seen {
    pub name: Option<String>,
    /// These two by the system's clock, in ms.
    pub opened: i64,
    pub attached: Option<i64>,
    pub processes: Vec<Process>,
}

/// What Claude Code says of one of its processes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Answer {
    pub pid: i64,
    /// Empty if it does not say.
    pub status: String,
    pub waits_for: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Look {
    /// What the system's clock said when it began, in ms.
    pub at: i64,
    pub terminals: BTreeMap<TerminalId, Seen>,
    /// Those whose tmux does not answer.
    pub stuck: HashSet<TerminalId>,
    /// `None` if Claude Code does not tell.
    pub answers: Option<Vec<Answer>>,
    pub hooks: HashMap<TerminalId, Hook>,
}

impl Look {
    /// A time of the system's clock by ours. That one may be wrong, so only how
    /// long ago it was counts. Never later than now.
    pub(super) fn time(&self, at: i64, now: DateTime<Utc>) -> DateTime<Utc> {
        let ago = TimeDelta::try_milliseconds(self.at.saturating_sub(at));
        let time = ago.and_then(|ago| now.checked_sub_signed(ago));
        time.unwrap_or(now).min(now)
    }
}

pub(super) async fn take(agent: &AgentClient) -> Result<Look, AgentError> {
    let command = [
        "timeout",
        "-k",
        "1",
        LIMIT,
        "sh",
        "-c",
        SCRIPT,
        "triple-c-look",
    ];
    let command = command.map(String::from).to_vec();
    let limit = Duration::from_secs(15);
    let done = terminals::run_in_background(agent, command, MAX_OUTPUT, limit).await?;
    match done.exit_code {
        0 => read(&String::from_utf8_lossy(&done.stdout)).ok_or(AgentError::Broken),
        // Cut short, it could say that terminals are gone.
        _ => Err(AgentError::TimedOut),
    }
}

/// `None` if it is not from the script.
pub(super) fn read(text: &str) -> Option<Look> {
    let mut lines = text.split('\n');
    let at = lines.next()?.strip_prefix("N\t")?;
    let mut look = Look {
        at: milliseconds(at)?,
        terminals: BTreeMap::new(),
        stuck: HashSet::new(),
        answers: None,
        hooks: HashMap::new(),
    };
    for line in lines {
        match line.split_once('\t') {
            Some(("Q", id)) if look.stuck.len() < MOST_PER_SYSTEM => {
                look.stuck.extend(self::id(id))
            }
            Some(("P", rest)) => {
                look.add_process(rest);
            }
            Some(("A", rest)) => look.answers = answers(rest),
            Some(("R", rest)) => look.add_hooks(rest),
            _ => {}
        }
    }
    Some(look)
}

impl Look {
    fn add_process(&mut self, line: &str) -> Option<()> {
        let mut fields = line.splitn(6, '\t');
        let id = id(fields.next()?)?;
        let pid = fields.next()?.parse().ok()?;
        let how = fields.next()?;
        let mut seconds = || milliseconds(&format!("{}000", fields.next()?));
        let (opened, attached) = (seconds(), seconds());
        let (opened, name) = (opened?, name(fields.next()?));
        if self.terminals.len() >= MOST_PER_SYSTEM && !self.terminals.contains_key(&id) {
            return None;
        }
        let seen = self.terminals.entry(id).or_insert_with(|| Seen {
            name,
            opened,
            attached,
            processes: Vec::new(),
        });
        if seen.processes.len() < MOST_PROCESSES {
            seen.processes.push(Process {
                pid,
                is_gone: how == "gone",
                is_elsewhere: how == "elsewhere",
            });
        }
        Some(())
    }

    fn add_hooks(&mut self, list: &str) {
        let list: Vec<Value> = serde_json::from_str(list).unwrap_or_default();
        for one in list {
            let Some(id) = one["id"].as_str().and_then(id) else {
                continue;
            };
            let event = one["event"].as_str().unwrap_or_default();
            let event = Event::ALL.into_iter().find(|known| known.name() == event);
            let at = one["at"].as_i64().filter(|at| is_time(*at));
            let (Some(event), Some(at)) = (event, at) else {
                continue;
            };
            if one["v"] != VERSION || !self.terminals.contains_key(&id) {
                continue;
            }
            let text = |name: &str| one[name].as_str().map(String::from);
            let hook = Hook {
                event,
                at,
                kind: text("kind"),
                message: text("message"),
            };
            self.hooks.insert(id, hook);
        }
    }
}

fn answers(line: &str) -> Option<Vec<Answer>> {
    let list: Vec<Value> = serde_json::from_str(line.strip_prefix("0\t")?).ok()?;
    let each = list.iter().filter_map(|one| {
        let text = |name: &str| one[name].as_str().map(String::from);
        Some(Answer {
            pid: one["pid"].as_i64()?,
            status: text("status").unwrap_or_default(),
            waits_for: text("waitingFor"),
        })
    });
    Some(each.take(MOST_PER_SYSTEM * MOST_PROCESSES).collect())
}

/// Only as this service writes them.
fn id(text: &str) -> Option<TerminalId> {
    let id = Uuid::parse_str(text).ok();
    id.filter(|id| id.to_string() == text).map(TerminalId)
}

/// Whether it can be a time, in ms: what is far from any would not fit where it
/// is used.
fn is_time(at: i64) -> bool {
    (0..=i64::from(u32::MAX) * 1000).contains(&at)
}

fn milliseconds(text: &str) -> Option<i64> {
    text.parse().ok().filter(|at| is_time(*at))
}

fn name(text: &str) -> Option<String> {
    let is_plain = |c: &char| !c.is_control() && !is_unseen(*c);
    let name: String = text.chars().filter(is_plain).take(MAX_NAME).collect();
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}
