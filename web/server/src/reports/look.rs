//! One look at a system, and what it says. All of that is the system's to choose:
//! what does not read as it should is left out.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, MAX_OUTPUT};
use crate::backends::is_unseen;
use crate::terminals::{self, TerminalId, MAX_NAME, MOST_PER_SYSTEM};

const SCRIPT: &str = include_str!("look.sh");
/// How long the system lets it take. Asking Claude Code and each tmux has its own
/// limit, with which it stays below this.
const LIMIT: &str = "6";
/// How long it may take as a whole, with the way there and back.
const LONGEST: Duration = Duration::from_secs(8);
/// The most processes of a terminal that are looked at.
const MOST_PROCESSES: usize = 20;
/// The most entries of a list that are kept.
const MOST_LISTED: usize = MOST_PER_SYSTEM * MOST_PROCESSES;
/// What the service keeps of a look at most until it is judged: the texts, which
/// are part of the answer, and the lists around them.
pub(super) const LOOK: usize = 2 * MAX_OUTPUT + 128 * 1024;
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
    /// Since when it waits, by the system's clock, in ms, if that is known.
    pub waits_since: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Look {
    /// What the system's clock said when it began, in ms.
    pub at: i64,
    pub terminals: BTreeMap<TerminalId, Seen>,
    /// Those whose tmux does not answer.
    pub stuck: HashSet<TerminalId>,
    /// Those of them that were asked, in that order. The others were left out
    /// because of these.
    pub hung: Vec<TerminalId>,
    /// `None` if Claude Code does not tell.
    pub answers: Option<Vec<Answer>>,
    /// Whether it does not tell because it took too long.
    pub is_late: bool,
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

/// What the hooks on a system may write of what Claude says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    Nothing,
    /// How it begins, for the overview.
    Beginning,
    /// The whole last answer too, to have it read aloud.
    Answer,
}

/// `None` as `kept` leaves it as it is. `hung` are the terminals to ask last, in this order.
pub(super) async fn take(
    agent: &AgentClient,
    kept: Option<Kept>,
    hung: &[TerminalId],
) -> Result<Look, AgentError> {
    let hung: Vec<String> = hung.iter().map(|id| id.0.to_string()).collect();
    let command = [
        "timeout",
        "-k",
        "1",
        LIMIT,
        "sh",
        "-c",
        SCRIPT,
        "triple-c-look",
        match kept {
            Some(Kept::Nothing) => "off",
            Some(Kept::Beginning) => "on",
            Some(Kept::Answer) => "aloud",
            None => "as before",
        },
        &hung.join(" "),
    ];
    let command = command.map(String::from).to_vec();
    let done = terminals::run_in_background(agent, command, MAX_OUTPUT, LONGEST).await?;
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
        hung: Vec::new(),
        answers: None,
        is_late: false,
        hooks: HashMap::new(),
    };
    for line in lines {
        match line.split_once('\t') {
            Some((kind @ ("Q" | "L"), id)) if look.stuck.len() < MOST_PER_SYSTEM => {
                let id = self::id(id).filter(|id| look.stuck.insert(*id));
                look.hung.extend(id.filter(|_| kind == "Q"));
            }
            Some(("P", rest)) => {
                look.add_process(rest);
            }
            Some(("A", rest)) => look.add_answers(rest),
            Some(("W", rest)) => look.add_waiting(rest),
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

    fn add_answers(&mut self, line: &str) {
        let (code, list) = line.split_once('\t').unwrap_or((line, ""));
        self.is_late = matches!(code, "124" | "137");
        let list: Option<Vec<Said>> = (code == "0").then(|| listed(list)).flatten();
        self.answers = list.map(|list| {
            let each = list.into_iter().filter_map(|one| {
                Some(Answer {
                    pid: one.pid.number()?,
                    status: one.status.text().unwrap_or_default(),
                    waits_for: one.waiting_for.text(),
                    waits_since: None,
                })
            });
            // Not where the longer ones were.
            let mut answers = Vec::new();
            answers.extend(each);
            answers
        });
    }

    fn add_waiting(&mut self, list: &str) {
        for one in listed::<Said>(list).unwrap_or_default() {
            let (pid, at) = (one.pid.number(), one.at.number());
            for answer in self.answers.iter_mut().flatten() {
                if Some(answer.pid) == pid {
                    answer.waits_since = at.filter(|at| is_time(*at));
                }
            }
        }
    }

    fn add_hooks(&mut self, list: &str) {
        for one in listed::<Said>(list).unwrap_or_default() {
            let event = one.event.text().unwrap_or_default();
            let event = Event::ALL.into_iter().find(|known| known.name() == event);
            let at = one.at.number().filter(|at| is_time(*at));
            let id = one.id.text().and_then(|text| id(&text));
            let (Some(id), Some(event), Some(at)) = (id, event, at) else {
                continue;
            };
            if one.v.number() != Some(VERSION) || !self.terminals.contains_key(&id) {
                continue;
            }
            let (kind, message) = (one.kind.text(), one.message.text());
            let hook = Hook {
                event,
                at,
                kind,
                message,
            };
            self.hooks.insert(id, hook);
        }
    }
}

/// Whatever is said of a process or by a hook. It is read into this and not into
/// any JSON there can be, which would take a hundred times its size.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Said {
    pid: Loose,
    status: Loose,
    #[serde(rename = "waitingFor")]
    waiting_for: Loose,
    id: Loose,
    v: Loose,
    event: Loose,
    at: Loose,
    kind: Loose,
    message: Loose,
}

/// A text or a whole number. Anything else that is there is not kept.
#[derive(Default)]
enum Loose {
    #[default]
    Nothing,
    Text(String),
    Number(i64),
}

impl Loose {
    fn text(self) -> Option<String> {
        match self {
            Loose::Text(text) => Some(text),
            _ => None,
        }
    }

    fn number(&self) -> Option<i64> {
        match self {
            Loose::Number(number) => Some(*number),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Loose {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Loose, D::Error> {
        struct Any;

        impl<'de> Visitor<'de> for Any {
            type Value = Loose;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("anything")
            }

            fn visit_str<E>(self, text: &str) -> Result<Loose, E> {
                Ok(Loose::Text(text.to_owned()))
            }

            fn visit_i64<E>(self, number: i64) -> Result<Loose, E> {
                Ok(Loose::Number(number))
            }

            fn visit_u64<E>(self, number: u64) -> Result<Loose, E> {
                Ok(i64::try_from(number).map_or(Loose::Nothing, Loose::Number))
            }

            fn visit_f64<E>(self, _: f64) -> Result<Loose, E> {
                Ok(Loose::Nothing)
            }

            fn visit_bool<E>(self, _: bool) -> Result<Loose, E> {
                Ok(Loose::Nothing)
            }

            fn visit_unit<E>(self) -> Result<Loose, E> {
                Ok(Loose::Nothing)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Loose, A::Error> {
                while list.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Loose::Nothing)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Loose, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Loose::Nothing)
            }
        }

        from.deserialize_any(Any)
    }
}

/// The first [`MOST_LISTED`] entries of a list. `None` if it is none, or has
/// something in it that is no object.
fn listed<T: DeserializeOwned>(json: &str) -> Option<Vec<T>> {
    struct First<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for First<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Vec<T>, A::Error> {
            let mut first = Vec::new();
            while first.len() < MOST_LISTED {
                match list.next_element()? {
                    Some(one) => first.push(one),
                    None => return Ok(first),
                }
            }
            while list.next_element::<IgnoredAny>()?.is_some() {}
            Ok(first)
        }
    }

    let mut from = serde_json::Deserializer::from_str(json);
    let list = from.deserialize_seq(First(PhantomData)).ok()?;
    from.end().is_ok().then_some(list)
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
