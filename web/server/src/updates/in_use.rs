//! Who works on a system, before an update ends that.
//!
//! What nobody can say counts as work. An open tab alone does not, nor does a Claude Code
//! that waits for its next task.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use uuid::Uuid;

use crate::ports::used::Use;
use crate::ports::Kind as PortKind;
use crate::reports::State;
use crate::systems::SystemId;
use crate::terminals::{self, clean_name, Kind, TerminalId, MAX_NAME};
use crate::AppState;

const LOOK: &str = include_str!("in_use.sh");
/// The script asks each terminal for a second at most.
const LOOK_TAKES: Duration = Duration::from_secs(30);
const MAX_OUTPUT: usize = 64 * 1024;
/// How long it is remembered who worked.
const KEPT: TimeDelta = TimeDelta::days(8);

/// Something that an update would end. Its owner sees which, and nobody else does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// How Claude Code is doing in a terminal of this name.
    Claude(Option<String>, State),
    /// It showed something a short time ago.
    Lately(Option<String>),
    /// Something other than a shell and Claude Code is in front there.
    Program(Option<String>),
    /// It does not say what it is doing.
    Silent,
    /// Claude Code runs without a terminal, as scheduled tasks do, or in one that this
    /// service did not open, as those of the editor.
    Scheduled,
    Port,
    /// The service has not been there for long enough to know.
    MaybePort,
    /// Somebody has the editor open, or had it a short time ago.
    Editor,
    MaybeEditor,
    /// Somebody talks with Claude Code.
    Call,
    /// The system did not say who works.
    NoAnswer,
}

impl Work {
    /// Whether that is so. Otherwise nobody can say, and a moment later somebody may.
    pub fn is_sure(&self) -> bool {
        !matches!(
            self,
            Work::Claude(_, State::Unknown)
                | Work::Silent
                | Work::MaybePort
                | Work::MaybeEditor
                | Work::NoAnswer
        )
    }

    pub fn sentence(&self) -> String {
        let named = |name: &Option<String>| match name {
            Some(name) => format!("the terminal \"{name}\""),
            None => "a terminal".into(),
        };
        match self {
            Work::Claude(name, state) => {
                let name = named(name);
                match state {
                    State::Working => format!("Claude Code works in {name}."),
                    State::NeedsYou => format!("Claude Code waits for you in {name}."),
                    State::Starting => format!("Claude Code is starting in {name}."),
                    _ => format!("Claude Code does not say whether it works in {name}."),
                }
            }
            Work::Lately(name) => {
                let name = named(name);
                format!("Something happened in {name} a short time ago.")
            }
            Work::Program(name) => format!("A program runs in {}.", named(name)),
            Work::Silent => "A terminal does not say what it is doing.".into(),
            Work::Scheduled => {
                "Claude Code runs where this service cannot see whether it waits: in a scheduled task \
                 or in a terminal of the editor."
                    .into()
            }
            Work::Port => "One of the system's ports was used a short time ago.".into(),
            Work::MaybePort => {
                "One of the system's ports may have been used a short time ago.".into()
            }
            Work::Editor => "The editor is open, or was a short time ago.".into(),
            Work::MaybeEditor => "The editor may have been open a short time ago.".into(),
            Work::Call => "Somebody is in a voice call.".into(),
            Work::NoAnswer => "The system did not say whether somebody works.".into(),
        }
    }
}

type Seen = HashMap<SystemId, (DateTime<Utc>, Vec<Work>)>;

/// Who worked when a system was looked at last. Not in the database, since it has names of
/// terminals in it.
#[derive(Default)]
pub struct AtWork(Mutex<Seen>);

impl AtWork {
    fn lock(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn note(&self, system: SystemId, work: Vec<Work>) {
        let now = Utc::now();
        let mut all = self.lock();
        all.retain(|_, (at, _)| now - *at < KEPT);
        match work.is_empty() {
            true => drop(all.remove(&system)),
            false => drop(all.insert(system, (now, work))),
        }
    }

    pub fn get(&self, system: SystemId) -> Option<(DateTime<Utc>, Vec<Work>)> {
        self.lock().get(&system).cloned()
    }
}

/// Looks at everything that the service sees by itself: all but [`Work::Scheduled`], which
/// the kit says. Empty if nobody works.
pub async fn look(state: &AppState, system: SystemId) -> Result<Vec<Work>> {
    let mut work = in_terminals(state, system).await;
    if state.calls.is_on(system) {
        work.push(Work::Call);
    }
    let timing = &state.update_timing;
    for (kind, lately, is_used, may_be_used) in [
        (
            PortKind::Program,
            timing.lately,
            Work::Port,
            Work::MaybePort,
        ),
        (
            PortKind::Editor,
            timing.editor_lately,
            Work::Editor,
            Work::MaybeEditor,
        ),
    ] {
        match state.ports_used.within(system, kind, lately) {
            Use::Yes => work.push(is_used),
            Use::Unknown if has_ports(state, system, kind).await? => work.push(may_be_used),
            Use::Unknown | Use::No => {}
        }
    }
    Ok(work)
}

async fn has_ports(state: &AppState, system: SystemId, kind: PortKind) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM ports WHERE system_id = $1 AND kind = $2)")
        .bind(system)
        .bind(kind)
        .fetch_one(&state.pool)
        .await
        .context("cannot look up whether a system has ports")
}

async fn in_terminals(state: &AppState, system: SystemId) -> Vec<Work> {
    let Ok(agent) = state.hub.agent_behind(system) else {
        return vec![Work::NoAnswer];
    };
    let command = ["timeout", "-k", "2", "25", "sh", "-c", LOOK].map(String::from);
    let looked = terminals::run_in_background(&agent, command.into(), MAX_OUTPUT, LOOK_TAKES).await;
    let said = match looked {
        Ok(said) if said.exit_code == 0 => said.stdout,
        _ => return vec![Work::NoAnswer],
    };
    let connected = state.hub.connected();
    let connection = connected.iter().find(|one| one.system == system);
    let states = state.reports.states(
        system,
        connection.map(|one| one.connection),
        Utc::now(),
        &state.report_timing,
    );
    read(
        &String::from_utf8_lossy(&said),
        &states,
        state.update_timing.lately,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Front {
    Shell,
    Claude,
    Other,
}

struct Pane {
    terminal: TerminalId,
    /// `None` if it was opened as something that this service does not know.
    kind: Option<Kind>,
    /// Seconds since 1970, by the system's clock.
    shown_at: i64,
    front: Front,
    name: Option<String>,
}

impl Pane {
    /// What follows the letter.
    fn read(line: &str) -> Option<Pane> {
        let mut fields = line.splitn(5, '\t');
        let terminal = TerminalId(Uuid::parse_str(fields.next()?).ok()?);
        let kind = Kind::parse(fields.next()?);
        let shown_at = fields.next()?.parse().ok()?;
        let front = match fields.next()? {
            "shell" => Front::Shell,
            "claude" => Front::Claude,
            _ => Front::Other,
        };
        Some(Pane {
            terminal,
            kind,
            shown_at,
            front,
            name: clean_name(fields.next()?, MAX_NAME),
        })
    }

    fn work(self, now: i64, states: &HashMap<TerminalId, State>, lately: Duration) -> Option<Work> {
        if self.kind == Some(Kind::Claude) && self.front == Front::Claude {
            let state = states.get(&self.terminal).copied();
            let state = state.unwrap_or(State::Unknown);
            let is_idle = matches!(
                state,
                State::Done | State::Failed | State::Ready | State::Ended
            );
            if !is_idle {
                return Some(Work::Claude(self.name, state));
            }
        } else {
            match self.front {
                Front::Shell => {}
                // One that somebody started in a shell of theirs, which nobody asks.
                Front::Claude => return Some(Work::Claude(self.name, State::Unknown)),
                Front::Other => return Some(Work::Program(self.name)),
            }
        }
        // One of the future was written by a clock that was wrong.
        let is_long_ago = u64::try_from(now.saturating_sub(self.shown_at))
            .is_ok_and(|ago| ago >= lately.as_secs().max(1));
        (!is_long_ago).then_some(Work::Lately(self.name))
    }
}

/// Reads what [`LOOK`] prints. A line that makes no sense hides something.
fn read(said: &str, states: &HashMap<TerminalId, State>, lately: Duration) -> Vec<Work> {
    let mut lines = said.lines();
    let now = lines.next().and_then(|line| line.strip_prefix("N\t"));
    let Some(now) = now.and_then(|now| now.parse().ok()) else {
        return vec![Work::NoAnswer];
    };
    let mut found: Vec<Work> = Vec::new();
    for line in lines {
        let pane = line.strip_prefix("T\t").map(Pane::read);
        let work = match pane {
            Some(Some(pane)) => pane.work(now, states, lately),
            _ => Some(Work::Silent),
        };
        // A terminal can have several panes.
        if let Some(work) = work.filter(|work| !found.contains(work)) {
            found.push(work);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const HALF: Duration = Duration::from_secs(30 * 60);

    fn id(number: u128) -> TerminalId {
        TerminalId(Uuid::from_u128(number))
    }

    /// One terminal, opened for `kind`, which showed something so many seconds ago.
    fn one(kind: &str, ago: i64, front: &str, state: Option<State>) -> Vec<Work> {
        let text = format!(
            "N\t{NOW}\nT\t{}\t{kind}\t{}\t{front}\tbuild\n",
            id(1).0,
            NOW - ago
        );
        let states = state.map(|state| (id(1), state)).into_iter().collect();
        read(&text, &states, HALF)
    }

    #[test]
    fn each_kind_of_work_counts() {
        let name = || Some("build".to_owned());
        for state in [State::Working, State::NeedsYou, State::Starting] {
            let found = one("claude", 7200, "claude", Some(state));
            assert_eq!(found, [Work::Claude(name(), state)]);
            assert!(found[0].is_sure());
        }
        assert_eq!(one("bash", 7200, "other", None), [Work::Program(name())]);
        // Its set-up, and what runs before Claude Code does.
        assert_eq!(one("setup", 7200, "other", None), [Work::Program(name())]);
        assert_eq!(one("claude", 7200, "other", None), [Work::Program(name())]);
        assert_eq!(one("bash", 1799, "shell", None), [Work::Lately(name())]);
        let idle = one("claude", 1799, "claude", Some(State::Done));
        assert_eq!(idle, [Work::Lately(name())]);
    }

    #[test]
    fn who_waits_for_the_next_task_does_not_work() {
        assert_eq!(one("bash", 1800, "shell", None), []);
        assert_eq!(one("setup", 1800, "shell", None), []);
        for state in [State::Done, State::Failed, State::Ready, State::Ended] {
            assert_eq!(one("claude", 1800, "claude", Some(state)), []);
        }
    }

    #[test]
    fn what_is_not_known_counts() {
        let name = || Some("build".to_owned());
        let unknown = [Work::Claude(name(), State::Unknown)];
        assert_eq!(one("claude", 7200, "claude", None), unknown);
        assert_eq!(one("claude", 7200, "claude", Some(State::Unknown)), unknown);
        // Of one that somebody started by hand, nobody knows it.
        assert_eq!(one("bash", 7200, "claude", None), unknown);
        assert_eq!(one("bash", 7200, "what", None), [Work::Program(name())]);
        // The clock has gone back.
        assert_eq!(one("bash", -100, "shell", None), [Work::Lately(name())]);
        let states = HashMap::new();
        for text in ["", "N\t\n", "N\tx\n", "T\tx\n"] {
            assert_eq!(read(text, &states, HALF), [Work::NoAnswer], "{text}");
        }
        let hidden = [
            format!("Q\t{}", id(1).0),
            "T\t".into(),
            format!("T\t{}\tbash\tx\tshell\tbuild", id(1).0),
            format!("T\t{}\tbash\t1\tshell", id(1).0),
        ];
        for line in hidden {
            let text = format!("N\t{NOW}\n{line}\n");
            assert_eq!(read(&text, &states, HALF), [Work::Silent], "{line}");
        }
        assert!(!Work::Silent.is_sure() && !unknown[0].is_sure());
    }

    #[test]
    fn a_name_cannot_pretend_to_be_more() {
        let text = format!("N\t{NOW}\nT\t{}\tbash\t1\tother\ta\u{1b}[2Jb\tc\n", id(1).0);
        let found = read(&text, &HashMap::new(), HALF);
        assert_eq!(
            found[0].sentence(),
            "A program runs in the terminal \"a[2Jbc\"."
        );
    }

    #[test]
    fn it_is_told_once_for_each_terminal() {
        let line = format!("T\t{}\tbash\t1\tother\tbuild\n", id(1).0);
        let text = format!("N\t{NOW}\n{line}{line}");
        assert_eq!(read(&text, &HashMap::new(), HALF).len(), 1);
    }
}
