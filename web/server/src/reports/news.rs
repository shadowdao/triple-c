//! What a person is to be told of on their devices: an agent needs them, or is
//! done. This only decides what and when; `crate::push` sends it.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use chrono::{DateTime, TimeDelta, Utc};
use uuid::Uuid;

use super::{
    delta, Connected, Kept, Known, OfSystem, Overview, Report, ReportTiming, Reports, State,
};
use crate::systems::SystemId;
use crate::terminals::TerminalId;

/// How old something may be that a terminal has when it is seen for the first
/// time.
const NEW: TimeDelta = TimeDelta::minutes(10);
/// How many places one user can have before them at once: one for each device.
const MOST_FRONTS: usize = 8;
/// The batch of what its owner has seen, and of what nobody is to be told.
const NOBODY: u64 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    NeedsYou,
    Failed,
    Done,
}

impl Kind {
    fn of(state: State) -> Option<Kind> {
        match state {
            State::NeedsYou => Some(Kind::NeedsYou),
            State::Failed => Some(Kind::Failed),
            State::Done => Some(Kind::Done),
            _ => None,
        }
    }
}

/// What there is to be told of a terminal.
#[derive(Default)]
pub(super) struct News {
    /// Whether it was judged before.
    is_known: bool,
    last: Option<Thing>,
}

struct Thing {
    kind: Kind,
    turn: Option<i64>,
    /// Since when it has been so, as far as this service knows.
    noted: DateTime<Utc>,
    /// It held for long enough.
    is_ripe: bool,
    /// The terminal does something else now.
    is_over: bool,
    /// With which others it was told, if it was.
    batch: Option<u64>,
}

impl News {
    /// What a look has found. `since` is when that began, and `is_new` whether it
    /// can be news if the terminal was never seen before.
    fn note(
        &mut self,
        (state, turn): (State, Option<i64>),
        since: DateTime<Utc>,
        is_new: bool,
        now: DateTime<Utc>,
        hold: TimeDelta,
    ) {
        let is_first = !std::mem::replace(&mut self.is_known, true);
        let Some(kind) = Kind::of(state) else {
            if let Some(last) = &mut self.last {
                (last.is_over, last.is_ripe) = (true, false);
            }
            return;
        };
        let is_same = |last: &&mut Thing| {
            last.kind == kind
                && match (last.turn, turn) {
                    (Some(before), Some(now)) => before == now,
                    // Which turn it is about is not always said at once.
                    _ => !last.is_over,
                }
        };
        match self.last.as_mut().filter(is_same) {
            Some(last) => {
                if std::mem::take(&mut last.is_over) {
                    last.noted = now;
                }
                last.turn = turn.or(last.turn);
            }
            None => {
                self.last = Some(Thing {
                    kind,
                    turn,
                    noted: now,
                    is_ripe: false,
                    is_over: false,
                    batch: (is_first && !is_new).then_some(NOBODY),
                })
            }
        }
        if let Some(last) = &mut self.last {
            last.is_ripe |= now - last.noted.min(since) >= hold;
        }
    }

    fn untold(&self) -> Option<&Thing> {
        let last = self.last.as_ref();
        last.filter(|last| !last.is_over && last.batch.is_none())
    }
}

impl Known {
    /// After a look that said how it is.
    pub(super) fn note(&mut self, began: DateTime<Utc>, now: DateTime<Utc>, hold: TimeDelta) {
        // What was so before the service began was told by the one before it, and
        // it is not known what of that its owner has seen.
        let is_later = self.opened >= began || self.turn.is_some() && self.since >= began;
        let is_new = is_later && now - self.since < NEW;
        let what = (self.state, self.turn);
        self.news.note(what, self.since, is_new, now, hold);
    }

    /// What is so now and held for long enough, and with which batch it was told if
    /// it was.
    fn now(&self) -> Option<(Kind, Option<u64>)> {
        let last = self.news.last.as_ref()?;
        let is_so = !last.is_over && last.is_ripe && Kind::of(self.state) == Some(last.kind);
        is_so.then_some((last.kind, last.batch))
    }

    /// What is so now and is to be told.
    fn news(&self) -> Option<Kind> {
        let (kind, batch) = self.now()?;
        batch.is_none().then_some(kind)
    }

    /// What was told and is still so, and whether that was in one of these batches.
    /// Nothing that its owner has seen since.
    fn told(&self, batches: &RangeInclusive<u64>) -> Option<(Kind, bool)> {
        let (kind, batch) = self.now()?;
        let batch = batch.filter(|batch| *batch != NOBODY)?;
        let is_new = batches.contains(&batch);
        let is_seen = self.seen.is_some_and(|seen| seen >= self.since);
        (is_new || !is_seen).then_some((kind, is_new))
    }
}

impl OfSystem {
    /// When it is to be looked at for the sake of news, if that is sooner: once
    /// more before anything is told, and often as long as that has to wait.
    pub(super) fn due_for_news(&self, timing: &ReportTiming) -> Option<DateTime<Utc>> {
        let each = self.terminals.values().filter_map(|known| {
            let thing = known.news.untold()?;
            let holds = thing.noted + delta(timing.hold);
            match thing.is_ripe {
                // Nobody is told of what is not so any more, or not known.
                true if Kind::of(known.state) != Some(thing.kind) => None,
                true => Some(self.looked + delta(timing.often)),
                // That one look could not say how it is: the next has time.
                false if self.looked >= holds => None,
                false => Some(holds.max(self.looked + delta(timing.tick))),
            }
        });
        each.min()
    }

    /// Whether it is known how its terminals are now.
    fn is_current(
        &self,
        id: SystemId,
        connected: &[Connected],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> bool {
        let mut all = connected.iter();
        let is_same = all.any(|one| one.system == id && one.connection == self.connection);
        is_same && self.is_known && now - self.answered < delta(timing.stale)
    }
}

/// What somebody has before them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    Overview,
    Terminal(SystemId, TerminalId),
}

impl Front {
    fn shows(self, system: SystemId, terminal: TerminalId) -> bool {
        self == Front::Overview || self == Front::Terminal(system, terminal)
    }

    /// `overview`, or the IDs of a system and its terminal.
    pub fn read(text: &str) -> Option<Front> {
        if text == "overview" {
            return Some(Front::Overview);
        }
        let (system, terminal) = text.split_once('/')?;
        let id = |text| Uuid::parse_str(text).ok();
        Some(Front::Terminal(
            SystemId(id(system)?),
            TerminalId(id(terminal)?),
        ))
    }
}

/// A state of a terminal that a page has seen begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Seen {
    pub system: SystemId,
    pub terminal: TerminalId,
    pub change: i64,
}

/// How long something is worth saying. A page that nobody sees asks for it with a delay: a
/// browser may let it do that only once in a minute.
const NEWS: TimeDelta = TimeDelta::seconds(150);

/// What was told together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Batch {
    pub number: u64,
    /// Whether anybody is needed in it, and whether anything came to an end.
    pub needs_you: bool,
    pub ended: bool,
}

/// Something to be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub system: SystemId,
    pub terminal: TerminalId,
    /// `None` also if only the system says it, where the agent can change it.
    pub name: Option<String>,
    /// Whether it is of these batches. If not, it was told before.
    pub is_new: bool,
}

impl Kept {
    /// Whether the owner had it before them a moment ago, and may still. Then a
    /// page says so soon, or no more.
    fn may_be_seen(
        &self,
        owner: Uuid,
        (system, terminal): (SystemId, TerminalId),
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> bool {
        let mut fronts = self.fronts.get(&owner).into_iter().flatten();
        fronts.any(|(front, at)| {
            front.shows(system, terminal) && now - *at < delta(timing.page) && *at <= now
        })
    }
}

impl Reports {
    /// Those of `all` that a page may say, which has seen `seen` begin: what is still so,
    /// what began a moment ago, and what the owner has not before them, on any device.
    pub fn to_say(
        &self,
        owner: Uuid,
        all: Overview,
        seen: &[Seen],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Vec<Report> {
        let seen: HashSet<&Seen> = seen.iter().collect();
        let kept = self.lock();
        let mut all = all.agents;
        all.retain(|one| {
            let (system, terminal) = (SystemId(one.system), one.terminal);
            let is_seen = seen.contains(&Seen {
                system,
                terminal,
                change: one.change,
            });
            let is_new = now - one.since < NEWS;
            is_seen
                && is_new
                && one.counts
                && !kept.may_be_seen(owner, (system, terminal), now, timing)
        });
        all
    }

    /// This user has that before them, so nobody has to tell them of it.
    pub fn in_front(&self, owner: Uuid, front: Front, now: DateTime<Utc>, timing: &ReportTiming) {
        let kept = &mut *self.lock();
        let fronts = kept.fronts.entry(owner).or_default();
        fronts.retain(|(other, at)| *other != front && now - *at < delta(timing.page));
        if fronts.len() >= MOST_FRONTS {
            fronts.remove(0);
        }
        fronts.push((front, now));
        for (id, system) in &mut kept.systems {
            if system.owner != owner {
                continue;
            }
            for (terminal, known) in &mut system.terminals {
                let last = known.news.last.as_mut().filter(|last| !last.is_over);
                if let Some(last) = last.filter(|_| front.shows(*id, *terminal)) {
                    last.batch = Some(NOBODY);
                }
            }
        }
    }

    /// Who is to be told something now.
    pub fn with_news(
        &self,
        connected: &[Connected],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Vec<Uuid> {
        let kept = self.lock();
        let mut owners: Vec<Uuid> = Vec::new();
        for (id, system) in &kept.systems {
            let owner = system.owner;
            let rests = kept.told.get(&owner);
            let rests = rests.is_some_and(|at| now - *at < delta(timing.rest) && *at <= now);
            if rests || owners.contains(&owner) || !system.is_current(*id, connected, now, timing) {
                continue;
            }
            let has_any = system.terminals.iter().any(|(terminal, known)| {
                let place = (*id, *terminal);
                known.news().is_some() && !kept.may_be_seen(owner, place, now, timing)
            });
            if has_any {
                owners.push(owner);
            }
        }
        owners
    }

    /// Takes what this user is to be told now, which is not told again. `wants` is
    /// what any of their devices wants to hear of: that they are needed, and that
    /// something came to an end. `None` if that is nothing of it.
    pub fn tell(
        &self,
        owner: Uuid,
        wants: (bool, bool),
        connected: &[Connected],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Option<Batch> {
        let kept = &mut *self.lock();
        let mut taken = Vec::new();
        for (id, system) in kept.systems.iter().filter(|(_, s)| s.owner == owner) {
            if !system.is_current(*id, connected, now, timing) {
                continue;
            }
            for (terminal, known) in &system.terminals {
                let place = (*id, *terminal);
                let news = known.news();
                let news = news.filter(|_| !kept.may_be_seen(owner, place, now, timing));
                taken.extend(news.map(|kind| (place, kind)));
            }
        }
        let is_need = |kind: &Kind| *kind == Kind::NeedsYou;
        let mut batch = Batch {
            number: kept.batches + 1,
            needs_you: wants.0 && taken.iter().any(|(_, kind)| is_need(kind)),
            ended: wants.1 && taken.iter().any(|(_, kind)| !is_need(kind)),
        };
        let is_told = batch.needs_you || batch.ended;
        if is_told {
            kept.batches = batch.number;
            kept.told.insert(owner, now);
        } else {
            batch.number = NOBODY;
        }
        for ((system, terminal), _) in taken {
            let system = kept.systems.get_mut(&system);
            let known = system.and_then(|system| system.terminals.get_mut(&terminal));
            if let Some(last) = known.and_then(|known| known.news.last.as_mut()) {
                last.batch = Some(batch.number);
            }
        }
        is_told.then_some(batch)
    }

    /// What was told and is still so, of these batches and before: those first that
    /// need somebody, and of those what is new. Nothing if nothing is new.
    pub fn still(
        &self,
        owner: Uuid,
        batches: &RangeInclusive<u64>,
        connected: &[Connected],
        now: DateTime<Utc>,
        timing: &ReportTiming,
    ) -> Vec<Item> {
        let kept = self.lock();
        let mut found = Vec::new();
        for (id, system) in kept.systems.iter().filter(|(_, s)| s.owner == owner) {
            if !system.is_current(*id, connected, now, timing) {
                continue;
            }
            for (terminal, known) in &system.terminals {
                let Some((kind, is_new)) = known.told(batches) else {
                    continue;
                };
                let item = Item {
                    kind,
                    system: *id,
                    terminal: *terminal,
                    name: known.name.clone().filter(|_| known.is_named_here),
                    is_new,
                };
                found.push(((kind, !is_new, known.since, terminal.0), item));
            }
        }
        if !found.iter().any(|(_, item)| item.is_new) {
            return Vec::new();
        }
        found.sort_unstable_by_key(|(order, _)| *order);
        found.into_iter().map(|(_, item)| item).collect()
    }
}
