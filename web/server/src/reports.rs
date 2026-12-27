//! How each terminal of Claude Code is doing: whether it works, needs somebody or
//! is done. The service looks at every connected system from time to time, and
//! what it finds is kept **in memory only**: no word of an agent is ever in the
//! database, a log, an error or an API token's reach.
//!
//! The state is what `claude agents --json` says. Hooks add why a turn failed and
//! how its last message begins. They alone would be wrong: if a subagent asks for
//! something, the end of the main turn is reported right after that.
//!
//! What a system says is its own to choose. It speaks only for terminals of that
//! system, its size is limited, and only what the owner is shown depends on it.

pub(crate) mod excerpt;
mod look;
mod news;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use serde_json::{json, Map, Value};
use tokio::task::JoinSet;
use tokio::time::{interval, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError, MAX_OUTPUT};
use crate::auth::terminal;
use crate::settings;
use crate::systems::SystemId;
use crate::terminals::{self, TerminalId, MAX_NAME, MOST_PER_SYSTEM};
use crate::voice;
use crate::AppState;
use look::{Answer, Event, Hook, Look, Process};
pub use news::{Batch, Front, Item, Kind, Seen};

/// What a hook writes of a message: more than is shown, since some is left out.
const MESSAGE_READ: usize = 1000;
/// What it writes of the answer for [`answer`], in characters: each has 4 bytes at most, and
/// a command says no more than [`crate::agent::MAX_OUTPUT`].
const ANSWER_READ: usize = 15_000;
/// The longest that a system may take to say it.
const ANSWER_TAKES: Duration = Duration::from_secs(8);
/// The most looks at once.
pub const MOST_LOOKS: usize = 8;
/// How many of these can be at systems of owners of whom one was slow lately, or
/// of whom nothing is known yet, and at the systems of one of them. So whatever
/// they do, there are places that they do not take.
const MOST_SLOW: usize = 3;
const MOST_SLOW_PER_USER: usize = 1;
/// How many can be at the systems of one of all others.
const MOST_QUICK_PER_USER: usize = 2;
/// What is kept of each until it is judged.
pub const LOOK: usize = look::LOOK;
/// How many looks in a row may bring nothing before that is said.
const MISSES: u32 = 3;
/// The most terminals that are remembered of a system, with those that ended.
const MOST_OF_SYSTEM: usize = 2 * MOST_PER_SYSTEM;
/// And on all systems together. Each takes up to 1120 bytes for its name and its
/// message, and little more.
pub const MOST_KEPT: usize = 5000;
pub const KEPT: usize = 1600;
/// How many are remembered that were opened and not seen yet, which the next look
/// does, and for how long.
const MOST_OPENED: usize = 500;
const OPENED: TimeDelta = TimeDelta::minutes(10);
/// What they take.
pub const JUST_OPENED: usize = MOST_OPENED * 512;
/// The most that a page is told of at once.
const MOST_SHOWN: usize = 200;

/// When looks are made, and how long what they found is good.
#[derive(Debug, Clone, Copy)]
pub struct ReportTiming {
    /// From one look at a system to the next while its owner has a page open.
    pub often: Duration,
    /// And while not.
    pub seldom: Duration,
    /// The longest wait for a system that does not answer.
    pub longest: Duration,
    /// How long a page counts as open after it asked. One that nobody sees asks
    /// less often than this.
    pub page: Duration,
    /// How long a look may take. The system gives up before that.
    pub look: Duration,
    /// A look that takes longer is slow: its system is looked at less often, and
    /// its owner's have their turn with those of others whose are.
    pub quick: Duration,
    /// For how long after the last slow look that is so.
    pub slow: Duration,
    /// How old an answer may be before the state is unknown, for whatever reason
    /// there was no newer one.
    pub stale: Duration,
    /// How long Claude Code may take to start: its first questions are reported
    /// nowhere.
    pub start: Duration,
    /// How long a terminal that is gone is shown.
    pub ended: Duration,
    /// How long anything is kept of a system that does not call any more.
    pub kept: Duration,
    /// How often what is not to be kept any more is dropped.
    pub tidy: Duration,
    /// How often it is seen what is due.
    pub tick: Duration,
    /// How long an agent must have needed somebody, or be done, before anybody is
    /// told on their devices.
    pub hold: Duration,
    /// How long it is from one time that somebody is told to the next.
    pub rest: Duration,
}

impl Default for ReportTiming {
    fn default() -> ReportTiming {
        ReportTiming {
            often: Duration::from_secs(10),
            seldom: Duration::from_secs(30),
            longest: Duration::from_secs(120),
            page: Duration::from_secs(20),
            look: Duration::from_secs(8),
            quick: Duration::from_secs(2),
            slow: Duration::from_secs(10 * 60),
            stale: Duration::from_secs(180),
            start: Duration::from_secs(180),
            ended: Duration::from_secs(60 * 60),
            kept: Duration::from_secs(24 * 60 * 60),
            tidy: Duration::from_secs(60),
            tick: Duration::from_secs(1),
            hold: Duration::from_secs(10),
            rest: Duration::from_secs(30),
        }
    }
}

/// How an agent is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Claude Code is not there yet.
    Starting,
    Working,
    NeedsYou,
    Done,
    Failed,
    /// Nothing says that it was ever asked for anything, or it was interrupted.
    Ready,
    /// Its terminal is gone, or its Claude Code is.
    Ended,
    Unknown,
    NotConnected,
}

const PERMISSION: &str = "asks for permission";
const QUESTION: &str = "asks a question";
const WAITS: &str = "waits for you";
const NOT_STARTED: &str = "not started yet: open it, it may have a first question";
const NO_ANSWER: &str = "the system does not answer";
const IS_LATE: &str = "Claude Code did not say in time how it is doing: the system may be busy";
const DOES_NOT_TELL: &str = "Claude Code does not say how it is doing: it is too old, or its \
                             agent view is turned off. A new terminal updates it";
const ELSEWHERE: &str = "Claude Code does not say how it is doing, because a secret sets \
                         CLAUDE_CONFIG_DIR for its terminal";

/// What a page is told of a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub system: Uuid,
    pub system_name: String,
    pub terminal: TerminalId,
    pub name: Option<String>,
    pub state: State,
    /// Why, or what helps.
    pub reason: Option<&'static str>,
    /// How the last message begins, if it is done.
    pub message: Option<String>,
    /// Since when it has been in this state.
    pub since: DateTime<Utc>,
    /// Another one after each change, and always a higher one.
    pub change: i64,
    /// Whether somebody should look at it: it needs that, or it came to an end and
    /// its owner has not opened it since.
    pub counts: bool,
}

/// Where one belongs in the list: first those that need somebody.
fn rank(state: State, counts: bool) -> u8 {
    match (state, counts) {
        (State::NeedsYou, _) => 0,
        (State::Failed, true) => 1,
        (State::Starting, true) => 2,
        (State::Done, true) => 3,
        (State::Working, _) => 4,
        (State::Starting, _) => 5,
        (State::Unknown, _) => 6,
        (State::Failed | State::Done | State::Ready, _) => 7,
        (State::Ended, _) => 8,
        (State::NotConnected, _) => 9,
    }
}

/// What a page is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub agents: Vec<Report>,
    /// How many there are, which can be more.
    pub all: usize,
    /// How many of all somebody should look at.
    pub count: usize,
    /// How many more there are of which nothing is known, because the service
    /// remembers no more.
    pub left_out: usize,
}

/// What is remembered of a terminal.
struct Known {
    name: Option<String>,
    /// Whether this service gave it that name. Else the system says so, where the
    /// agent can change it.
    is_named_here: bool,
    opened: DateTime<Utc>,
    state: State,
    reason: Option<&'static str>,
    message: Option<String>,
    since: DateTime<Utc>,
    change: i64,
    /// When the system says that the turn ended, or the question was asked, which
    /// this state is about.
    turn: Option<i64>,
    /// When it was last seen at work, or waiting for somebody.
    worked: Option<DateTime<Utc>>,
    /// When it was first found idle after that, without a report of its end.
    stopped: Option<DateTime<Utc>>,
    /// When its owner last had it before them.
    seen: Option<DateTime<Utc>>,
    /// The process that Claude Code listed.
    listed: Option<i64>,
    misses: u32,
    news: news::News,
}

struct OfSystem {
    owner: Uuid,
    /// Which of its connections was looked at last, and whether that brought
    /// anything yet.
    connection: u64,
    is_known: bool,
    terminals: HashMap<TerminalId, Known>,
    /// Those that ended before their owner's eyes while a look is on its way,
    /// which may still name them.
    closed: HashSet<TerminalId>,
    /// Those whose tmux hung when it was asked, the one first that was asked the
    /// longest time ago.
    hung: Vec<TerminalId>,
    answered: DateTime<Utc>,
    looked: DateTime<Utc>,
    /// How long that look took.
    took: Duration,
    is_looking: bool,
    misses: u32,
    /// How many of its terminals there was no room for.
    left_out: usize,
}

/// Whose turn it is to be looked at goes by owner, so that nobody's many or slow
/// systems are at the cost of others.
struct Owner {
    /// The number of the last look at a system of theirs.
    turn: u64,
    /// Whether all their systems have answered quickly lately.
    is_quick: bool,
    slow_until: DateTime<Utc>,
}

impl Owner {
    fn new() -> Owner {
        Owner {
            turn: 0,
            is_quick: false,
            slow_until: DateTime::<Utc>::MIN_UTC,
        }
    }
}

#[derive(Default)]
struct Kept {
    systems: HashMap<SystemId, OfSystem>,
    owners: HashMap<Uuid, Owner>,
    /// How many looks there were.
    turns: u64,
    /// When the service began to look.
    began: Option<DateTime<Utc>>,
    /// When a page of each user last asked.
    asked: HashMap<Uuid, DateTime<Utc>>,
    /// What each user had before them, and when a page last said so.
    fronts: HashMap<Uuid, Vec<(Front, DateTime<Utc>)>>,
    /// When each user was last told something on their devices, and how many times
    /// there were with all.
    told: HashMap<Uuid, DateTime<Utc>>,
    batches: u64,
    /// The names of terminals that were opened and that no look has seen yet.
    opened: HashMap<(SystemId, TerminalId), (String, DateTime<Utc>)>,
}

impl Kept {
    /// How many terminals are remembered.
    fn count(&self) -> usize {
        self.systems.values().map(|s| s.terminals.len()).sum()
    }

    /// Forgets the systems that were silent for the longest time, if there is not
    /// enough room for all terminals of `system`.
    fn make_room(&mut self, system: SystemId, now: DateTime<Utc>, timing: &ReportTiming) {
        while self.count() + MOST_OF_SYSTEM > MOST_KEPT {
            let silent = self.systems.iter().filter(|(id, other)| {
                let is_silent = now - other.answered >= delta(timing.stale);
                **id != system && !other.is_looking && is_silent && !other.terminals.is_empty()
            });
            let first = silent.min_by_key(|(_, other)| other.answered);
            let Some(id) = first.map(|(id, _)| *id) else {
                return;
            };
            self.systems.remove(&id);
        }
    }
}

/// What is known of all agents.
#[derive(Default)]
pub struct Reports(Mutex<Kept>);

/// A system that is connected.
#[derive(Debug, Clone, Copy)]
pub struct Connected {
    pub owner: Uuid,
    pub system: SystemId,
    /// Which connection it is: after another one, all may be different.
    pub connection: u64,
}

fn delta(duration: Duration) -> TimeDelta {
    TimeDelta::from_std(duration).unwrap_or(TimeDelta::MAX)
}

/// Adds to the settings that `claude` is started with what tells how it is doing.
/// Hooks that are there already stay, and so do those of the user, of a project
/// and of an admin, which Claude Code runs besides. If `with_messages` is false,
/// the hooks do not write what it said, neither its beginning for the overview nor
/// the whole answer, which is only for [`answer`].
pub fn add_hooks(settings: &mut Map<String, Value>, terminal: TerminalId, with_messages: bool) {
    let length = if with_messages { MESSAGE_READ } else { 0 };
    // The ID is in the command and in no variable, since programs that Claude
    // starts inherit those, and one of them can be another Claude.
    let command = include_str!("reports/hook.sh")
        .replace("TERMINAL", &terminal.0.to_string())
        .replace("LENGTH", &length.to_string())
        .replace("ANSWER", &ANSWER_READ.to_string());
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    for event in Event::ALL {
        let hook = json!({ "type": "command", "command": command.trim_end(), "timeout": 2 });
        let hook = json!({ "hooks": [hook] });
        match hooks[event.name()].as_array_mut() {
            Some(others) => others.push(hook),
            None => hooks[event.name()] = json!([hook]),
        }
    }
}

/// What Claude answered last in this terminal: the first [`ANSWER_READ`] characters, or `None`
/// if there is nothing, or the hooks must not write it, or did not know yet that they may.
/// It is asked for when somebody wants it, and never kept.
pub async fn answer(
    agent: &AgentClient,
    terminal: TerminalId,
) -> Result<Option<Zeroizing<String>>, AgentError> {
    let script = include_str!("reports/said.sh");
    let command = ["sh", "-c", script, "triple-c-said", &terminal.0.to_string()].map(String::from);
    let done =
        terminals::run_in_background(agent, command.into(), MAX_OUTPUT, ANSWER_TAKES).await?;
    let said = Zeroizing::new(done.stdout);
    if done.exit_code != 0 || said.is_empty() {
        return Ok(None);
    }
    Ok(Some(Zeroizing::new(
        String::from_utf8_lossy(&said).into_owned(),
    )))
}

/// How long after a prompt Claude Code may still say that it is idle, in ms.
const BEGINS: i64 = 3000;
/// Work that is seen this long after an interruption is not what was interrupted:
/// a look and its answer are not at one moment.
const AFTERWARDS: TimeDelta = TimeDelta::seconds(15);

/// What a look says of one terminal.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Is(State, Option<&'static str>),
    /// This time nothing can be said, for this reason.
    Nothing(&'static str),
}

/// What was known of a terminal before a look.
#[derive(Debug, Clone, Copy)]
struct Before {
    state: State,
    /// The process that was listed for it.
    listed: Option<i64>,
    /// Whether it was seen at work after what its hooks said last.
    has_worked: bool,
}

fn judge(look: &Look, terminal: TerminalId, before: Option<Before>, slow: TimeDelta) -> Verdict {
    use Verdict::{Is, Nothing};
    let Some(seen) = look.terminals.get(&terminal) else {
        return match look.stuck.contains(&terminal) {
            true => Nothing(NO_ANSWER),
            false => Is(State::Ended, None),
        };
    };
    let hook = look.hooks.get(&terminal);
    let of = |process: &Process| {
        let mut all = look.answers.iter().flatten();
        all.find(|answer| answer.pid == process.pid)
    };
    let answers: Vec<&Answer> = seen.processes.iter().filter_map(of).collect();
    // Whichever of them it is, somebody is needed.
    for answer in &answers {
        let why = match answer.waits_for.as_deref() {
            _ if answer.status != "waiting" => continue,
            // The person opened it: with /model, say.
            Some("dialog open") => continue,
            Some("permission prompt") => PERMISSION,
            Some("input needed") => QUESTION,
            _ => WAITS,
        };
        return Is(State::NeedsYou, Some(why));
    }
    if answers.iter().any(|answer| answer.status == "busy") {
        return Is(State::Working, None);
    }
    let is_idle = |answer: &&Answer| matches!(&*answer.status, "idle" | "waiting");
    if answers.iter().any(is_idle) {
        let has_worked = before.is_some_and(|before| before.has_worked);
        return match hook.map(|hook| (hook.event, hook)) {
            Some((Event::Stop, _)) => Is(State::Done, None),
            Some((Event::StopFailure, hook)) => Is(State::Failed, Some(hook.failure())),
            // Claude Code may not have begun when it was asked how it is doing.
            Some((Event::UserPromptSubmit, hook)) if hook.at >= look.at - BEGINS => {
                Is(State::Working, None)
            }
            // It was asked for something and is over, and the hook that says how
            // was cut short. That it was interrupted would be said too.
            Some((Event::UserPromptSubmit, _)) => Is(State::Done, None),
            // Opened before there were hooks, or they are turned off or were cut
            // short: then only this service saw it at work.
            _ if has_worked => Is(State::Done, None),
            Some((Event::Interrupt, _)) | None => Is(State::Ready, None),
        };
    }
    if seen.processes.iter().any(|process| process.is_elsewhere) {
        return Nothing(ELSEWHERE);
    }
    let is_slow = look.at - seen.opened >= slow.num_milliseconds();
    // While Claude Code is brought up to date it can say nothing.
    let is_new = before.is_none_or(|before| before.state == State::Starting) && !is_slow;
    if look.is_late && !is_new {
        return Nothing(IS_LATE);
    }
    if !answers.is_empty() || look.answers.is_none() && !is_new {
        return Nothing(DOES_NOT_TELL);
    }
    let is_there = |pid| seen.processes.iter().any(|p| p.pid == pid && !p.is_gone);
    match before.and_then(|before| before.listed) {
        Some(pid) if !is_there(pid) => Is(State::Ended, None),
        Some(_) => Nothing(DOES_NOT_TELL),
        None if seen.processes.iter().all(|process| process.is_gone) => Is(State::Ended, None),
        None => Is(State::Starting, is_slow.then_some(NOT_STARTED)),
    }
}

impl Known {
    fn new(name: Option<String>, opened: DateTime<Utc>, seen: Option<DateTime<Utc>>) -> Known {
        Known {
            name,
            is_named_here: false,
            opened,
            state: State::Starting,
            reason: None,
            message: None,
            since: opened,
            change: 0,
            turn: None,
            worked: None,
            stopped: None,
            seen,
            listed: None,
            misses: 0,
            news: news::News::default(),
        }
    }

    /// Every change of a state is made here, and nowhere else.
    fn becomes(
        &mut self,
        state: State,
        reason: Option<&'static str>,
        turn: Option<i64>,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        if (self.state, self.reason, self.turn) == (state, reason, turn) && self.change > 0 {
            return;
        }
        if (self.state, self.turn) != (state, turn) || self.change == 0 {
            self.since = since;
        }
        (self.state, self.reason, self.turn) = (state, reason, turn);
        // From the time, so that it also rises if the service starts again.
        self.change = now.timestamp_millis().max(self.change + 1);
        self.message = None;
    }

    fn counts(&self) -> bool {
        let is_seen = self.seen.is_some_and(|seen| seen >= self.since);
        match self.state {
            State::NeedsYou => true,
            State::Done | State::Failed => !is_seen,
            State::Starting => self.reason.is_some() && self.seen.is_none(),
            _ => false,
        }
    }

    /// When the turn ended that this hook tells of. Not before it was last seen at
    /// work: work in the background can go on for longer than the turn.
    fn ended_at(&self, hook: &Hook, look: &Look, now: DateTime<Utc>) -> DateTime<Utc> {
        let at = look.time(hook.at, now).max(self.opened);
        self.worked.map_or(at, |worked| at.max(worked))
    }
}

impl OfSystem {
    /// When it is to be looked at again: less and less often if it does not
    /// answer, and less often if that takes long.
    fn due(&self, id: SystemId, is_open: bool, timing: &ReportTiming) -> DateTime<Utc> {
        let every = if is_open { timing.often } else { timing.seldom };
        let pause = every * (1 << self.misses.min(10));
        // One that takes long is asked for a tenth of the time at most.
        let is_slow = self.took > timing.quick;
        let pause = pause
            + if is_slow {
                self.took * 10
            } else {
                Duration::ZERO
            };
        let every = pause.min(timing.longest.max(every));
        // A little sooner for some, so that those that called together, after a
        // restart of the service, do not stay together.
        let usual = self.looked + delta(every - every / 1000 * (id.0.as_u128() % 125) as u32);
        let sooner = self.due_for_news(timing);
        let sooner = sooner.filter(|_| self.misses == 0 && !is_slow);
        sooner.map_or(usual, |sooner| sooner.min(usual))
    }

    fn take(
        &mut self,
        look: &Look,
        mut name_of: impl FnMut(TerminalId) -> Option<String>,
        keeps: bool,
        room: usize,
        (began, now): (DateTime<Utc>, DateTime<Utc>),
        timing: &ReportTiming,
    ) {
        let closed = std::mem::take(&mut self.closed);
        let mut room = room;
        self.left_out = 0;
        self.hung
            .retain(|id| look.stuck.contains(id) && !look.hung.contains(id));
        self.hung.extend(&look.hung);
        for (id, seen) in &look.terminals {
            if let Some(known) = self.terminals.get_mut(id) {
                // Whatever changes it later is something on the system, and could
                // have it say what it likes.
                if known.name.is_none() {
                    known.name.clone_from(&seen.name);
                }
                continue;
            }
            if self.terminals.len() >= MOST_OF_SYSTEM {
                self.forget_ended();
            }
            let is_full = room == 0 || self.terminals.len() >= MOST_OF_SYSTEM;
            if closed.contains(id) {
                continue;
            }
            if is_full {
                self.left_out += 1;
                continue;
            }
            room -= 1;
            let opened = look.time(seen.opened, now);
            // Before the service started again they may have seen it already. Pages
            // that nobody looks at attach again by themselves after that, so what
            // is later says nothing. tmux knows whole seconds.
            let attached = seen.attached.map(|at| look.time(at, now));
            let attached = attached.filter(|at| *at < began - TimeDelta::seconds(1));
            let given = name_of(*id);
            let is_named_here = given.is_some();
            let name = given.or_else(|| seen.name.clone());
            let known = Known::new(name, opened, attached);
            let known = Known {
                is_named_here,
                ..known
            };
            self.terminals.insert(*id, known);
        }
        for (id, known) in &mut self.terminals {
            let hook = look.hooks.get(id);
            let said = hook.map(|hook| look.time(hook.at, now) + AFTERWARDS);
            let before = (known.change > 0).then_some(Before {
                state: known.state,
                listed: known.listed,
                has_worked: known.worked.is_some() && known.worked > said,
            });
            let verdict = judge(look, *id, before, delta(timing.start));
            let (state, reason) = match verdict {
                Verdict::Is(state, reason) => (state, reason),
                Verdict::Nothing(why) => {
                    known.misses += 1;
                    if known.misses >= MISSES || known.change == 0 {
                        known.becomes(State::Unknown, Some(why), None, now, now);
                    }
                    continue;
                }
            };
            known.misses = 0;
            if matches!(state, State::Working | State::NeedsYou) {
                (known.worked, known.stopped) = (Some(now), None);
            }
            let mut asked = None;
            if let Some(seen) = look.terminals.get(id) {
                let is_own = |answer: &&Answer| seen.processes.iter().any(|p| p.pid == answer.pid);
                let mut own = look.answers.iter().flatten().filter(is_own);
                known.listed = own.clone().next().map(|one| one.pid).or(known.listed);
                asked = own.find_map(|one| one.waits_since);
            }
            let is_end = |hook: &&Hook| matches!(hook.event, Event::Stop | Event::StopFailure);
            let end = hook.filter(is_end);
            let end = end.filter(|_| matches!(state, State::Done | State::Failed));
            let (turn, since) = match (state, end) {
                (_, Some(hook)) => (Some(hook.at), known.ended_at(hook, look, now)),
                // Another question than before, also if nobody saw it answered. A
                // look that does not say when this one was asked changes nothing.
                (State::NeedsYou, _) => match asked {
                    Some(at) => (asked, look.time(at, now).max(known.opened)),
                    None if known.state == State::NeedsYou => (known.turn, known.since),
                    None => (None, now),
                },
                (State::Done, _) => (None, *known.stopped.get_or_insert(now)),
                (State::Starting, _) => (None, known.opened),
                (State::Ready, _) if known.change == 0 => (None, known.opened),
                _ => (None, now),
            };
            known.becomes(state, reason, turn, since, now);
            known.note(began, now, delta(timing.hold));
            let message = end.filter(|_| keeps && state == State::Done);
            known.message = message.and_then(|hook| excerpt::of(hook.message.as_deref()?));
        }
    }

    /// Forgets the terminal that ended first.
    fn forget_ended(&mut self) {
        let ended = self.terminals.iter();
        let ended = ended.filter(|(_, known)| known.state == State::Ended);
        let first = ended.min_by_key(|(_, known)| known.since);
        if let Some(id) = first.map(|(id, _)| *id) {
            self.terminals.remove(&id);
        }
    }

    /// Its look brought nothing.
    fn miss(&mut self, now: DateTime<Utc>) {
        self.misses += 1;
        for known in self.terminals.values_mut() {
            known.misses += 1;
            if known.misses >= MISSES && known.state != State::Ended {
                known.becomes(State::Unknown, Some(NO_ANSWER), None, now, now);
            }
        }
    }
}

impl Reports {
    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Which of those that are connected are to be looked at now. Each has to be
    /// told of with [`Reports::looked`] afterwards.
    fn due(
        &self,
        connected: &[Connected],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Vec<Connected> {
        let kept = &mut *self.lock();
        kept.began.get_or_insert(now);
        // Of each owner how many are being looked at, and who is waiting.
        let mut looking: HashMap<Uuid, usize> = HashMap::new();
        for system in kept.systems.values().filter(|system| system.is_looking) {
            *looking.entry(system.owner).or_default() += 1;
        }
        let mut waiting: HashMap<Uuid, Vec<(DateTime<Utc>, Connected)>> = HashMap::new();
        for one in connected {
            let asked = kept.asked.get(&one.owner);
            let is_open = asked.is_some_and(|at| now - *at < delta(timing.page));
            let when = match kept.systems.get(&one.system) {
                Some(system) if system.is_looking => continue,
                Some(system) if system.connection == one.connection => {
                    system.due(one.system, is_open, timing)
                }
                // It has just come.
                _ => DateTime::<Utc>::MIN_UTC,
            };
            if when <= now {
                waiting.entry(one.owner).or_default().push((when, *one));
            }
        }
        for systems in waiting.values_mut() {
            // The last is the first.
            systems.sort_by_key(|(when, one)| std::cmp::Reverse((*when, one.system.0)));
        }
        let mut chosen = Vec::new();
        for (is_quick, most, most_of_owner) in [
            // First those who can have few places: they wait for one of the others
            // to be over, which is soon.
            (false, MOST_SLOW, MOST_SLOW_PER_USER),
            (true, MOST_LOOKS, MOST_QUICK_PER_USER),
        ] {
            let owners = &mut kept.owners;
            let of_these = |id: &Uuid, owners: &HashMap<Uuid, Owner>| {
                owners.get(id).is_some_and(|owner| owner.is_quick) == is_quick
            };
            let these = looking.iter().filter(|(id, _)| of_these(id, owners));
            let free = most.saturating_sub(these.map(|(_, count)| count).sum());
            let mut free = free.min(MOST_LOOKS.saturating_sub(looking.values().sum()));
            let mut these: Vec<Uuid> = waiting.keys().copied().collect();
            these.retain(|id| of_these(id, owners));
            // Whoever had a turn last comes last.
            while free > 0 {
                these.retain(|id| {
                    let count = looking.get(id).copied().unwrap_or_default();
                    count < most_of_owner && !waiting[id].is_empty()
                });
                let turn = |id: &&Uuid| (owners.get(id).map_or(0, |owner| owner.turn), **id);
                let Some(id) = these.iter().min_by_key(turn).copied() else {
                    break;
                };
                let Some((_, one)) = waiting.get_mut(&id).and_then(Vec::pop) else {
                    break;
                };
                free -= 1;
                kept.turns += 1;
                owners.entry(id).or_insert_with(Owner::new).turn = kept.turns;
                *looking.entry(id).or_default() += 1;
                chosen.push(one);
            }
        }
        for one in &chosen {
            let system = kept.systems.entry(one.system).or_insert_with(|| OfSystem {
                owner: one.owner,
                connection: one.connection,
                is_known: false,
                terminals: HashMap::new(),
                closed: HashSet::new(),
                hung: Vec::new(),
                answered: now,
                looked: now,
                took: Duration::ZERO,
                is_looking: false,
                misses: 0,
                left_out: 0,
            });
            if system.connection != one.connection {
                (system.connection, system.misses) = (one.connection, 0);
                system.is_known = false;
            }
            system.is_looking = true;
        }
        chosen
    }

    /// The terminals of this system to ask last, since their tmux hung.
    fn hung(&self, system: SystemId) -> Vec<TerminalId> {
        let kept = self.lock();
        let system = kept.systems.get(&system);
        system.map_or(Vec::new(), |system| system.hung.clone())
    }

    /// What a look brought, whether messages may be kept, and how long it took.
    fn looked(
        &self,
        id: SystemId,
        result: Result<(Look, bool), AgentError>,
        took: Duration,
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) {
        let kept = &mut *self.lock();
        kept.make_room(id, now, timing);
        let all = kept.count();
        let Some(system) = kept.systems.get_mut(&id) else {
            return;
        };
        (system.is_looking, system.looked, system.took) = (false, now, took);
        let owner = kept.owners.entry(system.owner).or_insert_with(Owner::new);
        if took > timing.quick {
            (owner.is_quick, owner.slow_until) = (false, now + delta(timing.slow));
        } else if now >= owner.slow_until {
            owner.is_quick = true;
        }
        if result.is_err() {
            system.closed.clear();
        }
        match result {
            Ok((look, keeps)) => {
                (system.answered, system.misses, system.is_known) = (now, 0, true);
                let room = MOST_KEPT.saturating_sub(all);
                let began = kept.began.unwrap_or(now);
                let opened = &mut kept.opened;
                let name_of = |terminal| opened.remove(&(id, terminal)).map(|(name, _)| name);
                system.take(&look, name_of, keeps, room, (began, now), timing);
            }
            // Nobody asked it.
            Err(error) if error.is_out_of_reach() => {}
            Err(_) => system.miss(now),
        }
    }

    /// Drops what is not to be kept any more. `is_there` says whether a system
    /// still is.
    fn tidy(
        &self,
        is_there: impl Fn(SystemId, Uuid) -> bool,
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) {
        let kept = &mut *self.lock();
        kept.asked
            .retain(|_, at| now - *at < delta(timing.page) && *at <= now);
        kept.fronts.retain(|_, fronts| {
            fronts.retain(|(_, at)| now - *at < delta(timing.page));
            !fronts.is_empty()
        });
        kept.opened
            .retain(|_, (_, at)| now - *at < OPENED && *at <= now);
        kept.told
            .retain(|_, at| now - *at < delta(timing.rest) && *at <= now);
        kept.systems.retain(|id, system| {
            let is_new = now - system.answered < delta(timing.kept);
            system.is_looking || is_new && is_there(*id, system.owner)
        });
        // Nobody is taken for a new one by being away.
        let has_systems: HashSet<Uuid> = kept.systems.values().map(|s| s.owner).collect();
        kept.owners
            .retain(|id, owner| has_systems.contains(id) || now < owner.slow_until);
        for system in kept.systems.values_mut() {
            system.terminals.retain(|_, known| {
                known.state != State::Ended || now - known.since < delta(timing.ended)
            });
        }
    }

    /// The systems with something to say, and their owners.
    fn systems(&self) -> Vec<(SystemId, Uuid)> {
        let kept = self.lock();
        let each = kept.systems.iter();
        each.map(|(id, system)| (*id, system.owner)).collect()
    }

    /// The systems of this user where something is kept that an agent said.
    pub fn with_messages(&self, owner: Uuid) -> Vec<SystemId> {
        let kept = self.lock();
        let own = kept.systems.iter().filter(|(_, s)| s.owner == owner);
        let has_any = |system: &OfSystem| system.terminals.values().any(|t| t.message.is_some());
        own.filter(|(_, system)| has_any(system))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Forgets what agents of this system said.
    pub fn drop_messages(&self, system: SystemId) {
        if let Some(system) = self.lock().systems.get_mut(&system) {
            for known in system.terminals.values_mut() {
                known.message = None;
            }
        }
    }

    /// A page of this user is open.
    pub fn page_asked(&self, owner: Uuid, now: DateTime<Utc>) {
        self.lock().asked.insert(owner, now);
    }

    /// The owner has this terminal before them now.
    pub fn seen(&self, system: SystemId, terminal: TerminalId, now: DateTime<Utc>) {
        let kept = &mut *self.lock();
        let Some(system) = kept.systems.get_mut(&system) else {
            return;
        };
        if let Some(known) = system.terminals.get_mut(&terminal) {
            known.seen = Some(now);
        }
    }

    /// This service opens a terminal, and so knows what it is called whatever the
    /// system says later. To be told before it is there.
    pub fn opens(&self, system: SystemId, terminal: TerminalId, name: &str, now: DateTime<Utc>) {
        let Some(name) = terminals::clean_name(name, MAX_NAME) else {
            return;
        };
        let opened = &mut self.lock().opened;
        if opened.len() < MOST_OPENED {
            opened.insert((system, terminal), (name, now));
        }
    }

    /// The terminal has ended, and its owner knows.
    pub fn closed(&self, system: SystemId, terminal: TerminalId) {
        let kept = &mut *self.lock();
        kept.opened.remove(&(system, terminal));
        if let Some(system) = kept.systems.get_mut(&system) {
            system.terminals.remove(&terminal);
            // More than that are not there at once.
            if system.is_looking && system.closed.len() < MOST_OF_SYSTEM {
                system.closed.insert(terminal);
            }
        }
    }

    /// How each terminal of Claude of a system is doing. Those that are missing are not
    /// known, and all are if the system has not answered lately on this connection.
    pub fn states(
        &self,
        system: SystemId,
        connection: Option<u64>,
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> HashMap<TerminalId, State> {
        let kept = self.lock();
        let known = kept.systems.get(&system).filter(|known| {
            let is_stale = now - known.answered >= delta(timing.stale);
            connection == Some(known.connection) && known.is_known && !is_stale
        });
        let terminals = known.into_iter().flat_map(|known| &known.terminals);
        terminals.map(|(id, known)| (*id, known.state)).collect()
    }

    /// The reports of `owner`'s systems, which are `names`, with those first that
    /// need somebody. `connection` says which connection a system has.
    pub fn of(
        &self,
        owner: Uuid,
        names: &HashMap<SystemId, String>,
        connection: impl Fn(SystemId) -> Option<u64>,
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Overview {
        let kept = self.lock();
        let own = kept.systems.iter().filter(|(_, s)| s.owner == owner);
        let own = own.filter_map(|(id, system)| Some((id, names.get(id)?, system)));
        // Without the texts, since not all may be told.
        let mut found = Vec::new();
        let mut left_out = 0;
        for (id, system_name, system) in own {
            let is_same = connection(*id) == Some(system.connection);
            let is_stale = now - system.answered >= delta(timing.stale);
            // What was last known would pass for how it is now.
            let instead = if !is_same || !system.is_known && system.misses == 0 {
                Some((State::NotConnected, None))
            } else if is_stale || !system.is_known {
                Some((State::Unknown, Some(NO_ANSWER)))
            } else {
                None
            };
            if instead.is_none() {
                left_out += system.left_out;
            }
            for (terminal, known) in &system.terminals {
                let is_over = known.state == State::Ended;
                if is_over && now - known.since >= delta(timing.ended) {
                    continue;
                }
                let own = (known.state, known.reason, known.since, known.counts());
                let (state, reason, since, counts) = match instead {
                    Some((state, reason)) if !is_over => (state, reason, system.answered, false),
                    _ => own,
                };
                // Who waits longest comes first, and else what is new.
                let order = match state {
                    State::NeedsYou => since.timestamp_millis(),
                    _ => -since.timestamp_millis(),
                };
                let order = (rank(state, counts), order, terminal.0);
                let named = (id.0, system_name);
                found.push((order, named, *terminal, known, state, reason, since, counts));
            }
        }
        found.sort_unstable_by_key(|(order, ..)| *order);
        let all = found.len();
        let count = found.iter().filter(|(.., counts)| *counts).count();
        found.truncate(MOST_SHOWN);
        let agents = found.into_iter();
        let agents = agents.map(
            |(_, (system, system_name), terminal, known, state, reason, since, counts)| Report {
                system,
                system_name: system_name.clone(),
                terminal,
                name: known.name.clone(),
                state,
                reason,
                message: known.message.clone().filter(|_| state == State::Done),
                since,
                change: known.change,
                counts,
            },
        );
        Overview {
            agents: agents.collect(),
            all,
            count,
            left_out,
        }
    }
}

/// Looks at the systems until the service stops.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let timing = state.report_timing;
    let mut ticks = interval(timing.tick);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut looks = JoinSet::new();
    let mut tidied = Utc::now();
    loop {
        tokio::select! {
            () = stopping.cancelled() => return,
            _ = ticks.tick() => {}
            // Another may begin.
            Some(_) = looks.join_next() => {}
        }
        let now = Utc::now();
        for one in state.reports.due(&state.hub.connected(), now, &timing) {
            let state = state.clone();
            looks.spawn(async move {
                // So that one that breaks down is over too.
                let result = tokio::spawn(look_at(state.clone(), one)).await;
                let (result, took) = result.unwrap_or((Err(AgentError::Broken), Duration::ZERO));
                let timing = &state.report_timing;
                let reports = &state.reports;
                reports.looked(one.system, result, took, Utc::now(), timing);
            });
        }
        if now - tidied >= delta(timing.tidy) {
            tidied = now;
            if let Err(error) = tidy(&state).await {
                tracing::warn!("cannot tidy up what is known of agents: {error:#}");
            }
        }
    }
}

/// What a system is to keep, by whether messages are shown and may be read aloud. `None`,
/// which is as before, if one of them is not known: the database is away.
fn kept(messages: Option<bool>, reading: Option<bool>) -> Option<look::Kept> {
    match (messages, reading) {
        (Some(false), _) => Some(look::Kept::Nothing),
        (Some(true), Some(true)) => Some(look::Kept::Answer),
        (Some(true), Some(false)) => Some(look::Kept::Beginning),
        _ => None,
    }
}

/// What it brought, and how long the system took for that: not the database, which
/// would make all of them slow at once.
async fn look_at(state: AppState, one: Connected) -> (Result<(Look, bool), AgentError>, Duration) {
    let Ok(agent) = state.hub.agent_behind(one.system) else {
        return (Err(AgentError::NotConnected), Duration::ZERO);
    };
    let showing = async || {
        let showing = settings::showing_messages(&state.pool, one.owner, &[one.system]).await;
        Some(showing.ok()?.contains(&one.system))
    };
    let messages = showing().await;
    let rule = voice::rule_of(&state.pool, one.owner).await.ok();
    let kept = kept(messages, rule.map(|rule| rule.reading));
    let hung = state.reports.hung(one.system);
    let (began, asked) = (Instant::now(), Utc::now());
    let look = look::take(&agent, kept, &hung);
    let look = tokio::time::timeout(state.report_timing.look, look).await;
    let took = began.elapsed();
    let look = match look.unwrap_or(Err(AgentError::TimedOut)) {
        Ok(look) => look,
        Err(error) => return (Err(error), took),
    };
    let there: Vec<TerminalId> = look.terminals.keys().chain(&look.stuck).copied().collect();
    let done = terminal::withdraw_others(&state.pool, one.system, &there, asked).await;
    if let Err(error) = done {
        tracing::warn!("{error:#}");
    }
    // It may have been turned off meanwhile. If nobody can say whether they may be
    // kept, they are not.
    let keeps = messages == Some(true) && showing().await == Some(true);
    (Ok((look, keeps)), took)
}

/// Forgets what this user's agents said where that is turned off now.
pub async fn drop_unwanted(state: &AppState, owner: Uuid) -> Result<()> {
    let systems = state.reports.with_messages(owner);
    if systems.is_empty() {
        return Ok(());
    }
    let showing = settings::showing_messages(&state.pool, owner, &systems).await?;
    for system in systems.iter().filter(|system| !showing.contains(system)) {
        state.reports.drop_messages(*system);
    }
    Ok(())
}

async fn tidy(state: &AppState) -> Result<()> {
    let known = state.reports.systems();
    let ids: Vec<Uuid> = known.iter().map(|(id, _)| id.0).collect();
    let there: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, owner_id FROM systems WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&state.pool)
            .await?;
    let there: HashSet<(Uuid, Uuid)> = there.into_iter().collect();
    let is_there = |id: SystemId, owner| there.contains(&(id.0, owner));
    state
        .reports
        .tidy(is_there, Utc::now(), &state.report_timing);
    let owners: HashSet<Uuid> = known.into_iter().map(|(_, owner)| owner).collect();
    for owner in owners {
        drop_unwanted(state, owner).await?;
    }
    Ok(())
}
