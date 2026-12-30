//! Sends a copy, from wherever it is to its end.
//!
//! Each turn begins with what the service says that is there, so it is the same
//! whether it is the first, or comes after a break or a restart of the app.
//! Whatever passes by itself is waited for, as long as it takes: the line, a
//! restart of the service, updates in the system. What needs a person ends the
//! run, which can be begun again from there.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::client::{Client, Failure, Item, Placed, Refusal, Shown, Work};
use super::copying::{Bundle, Copying, Missing, Stayed, StayedWhy, MOST_PIECE};
use super::error::MoveError;
use super::folders;
use super::folders::later::Here;
use super::inside::Inside;
use super::inventory::Known;
use super::lanes::Lanes;
use super::problem::Problem;
use super::rules;

/// Where the project is read. Asked anew each time: the container may be
/// another one by then.
pub trait Source: Send + Sync + 'static {
    fn inside(&self) -> impl Future<Output = Result<Inside, MoveError>> + Send;
    fn known(&self) -> Known;
    fn name(&self) -> String;
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between two questions how far the system is.
    pub look: Duration,
    /// The first wait after something that passes, if the service names none.
    pub again: Duration,
    /// The longest.
    pub longest: Duration,
    /// A piece that takes longer than this is felt by somebody who types.
    pub felt: Duration,
    /// So many bytes are sent to see how fast one piece after another is, and as many to see
    /// how fast two at once are.
    pub measure: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            look: Duration::from_secs(2),
            again: Duration::from_secs(2),
            longest: Duration::from_secs(60),
            felt: Duration::from_millis(200),
            measure: 8 << 20,
        }
    }
}

/// What becomes of the project's notes if the system has some for the same folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Notes {
    Beside,
    Leave,
}

impl Notes {
    fn word(self) -> &'static str {
        match self {
            Notes::Beside => "beside",
            Notes::Leave => "leave",
        }
    }
}

/// When a piece takes too long, or is too large for a proxy.
const SMALL_PIECE: usize = 128 << 10;
/// While somebody types in the system and a piece took longer than [`Timing::felt`], they
/// are so small. Over a line of 20 Mbit a second this keeps a key waiting for some 10 ms, and
/// one of [`MOST_PIECE`] for up to 60.
const QUIET_PIECE: usize = 32 << 10;
/// How often something is tried again that did not help.
const TRIES: u32 = 5;
/// The page shows so many names of a group.
const MOST_NAMES: usize = 200;
const MOST_ITEMS: usize = 200_000;
const MOST_PAGES: usize = 1_000;
/// `LEAST_FREE` of the program in the system.
const STAYS_FREE: u64 = 256 << 20;
/// Between two reports of a number that only grows.
const REPORT_EVERY: Duration = Duration::from_millis(400);
/// Before that, a guess at the time would jump about.
const GUESS_AFTER: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    Beginning,
    /// Reading in the project's container.
    Packing,
    Sending,
    Unpacking,
    Placing,
    Finishing,
}

/// In bytes before they are packed: how much there is in all is not known otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub all: u64,
    pub seconds_left: Option<u64>,
    /// While the system works: a number that grows, and nobody knows how far. So it only says
    /// that it goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u64>,
    pub waiting: Option<Problem>,
}

/// What came of it, for the last page. Names and texts are a stranger's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub placed: Placed,
    /// The names below could not be asked for.
    pub is_without_names: bool,
    /// The system's own stays.
    pub kept: Vec<Thing>,
    pub failed: Vec<Thing>,
    /// In its place, but under another name.
    pub beside: Vec<Thing>,
    /// Chosen, but it was not sent.
    pub stayed: Vec<Behind>,
    /// More than are listed.
    pub more: u64,
    /// Of the project: folders and loose files, whatever became of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Came>,
    /// What nobody ticked, and the project may need there.
    #[serde(default, skip_serializing_if = "Here::is_empty")]
    pub here: Here,
}

/// A folder of the project in the system, or a loose file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Came {
    pub kind: String,
    pub name: String,
    /// `placed`, `same`, `kept` or `failed`.
    pub status: String,
    /// The name that it got, if it is another one.
    pub to: Option<String>,
    pub why: Option<String>,
    pub files: Option<u64>,
    pub bytes: Option<u64>,
    pub links: Option<u64>,
    pub repositories: Option<u64>,
    /// Its files came, but not their history: for which repository first, and why.
    pub history: Option<Lost>,
    /// Repositories in which git finds something else than here, and what.
    pub differs: Vec<(String, Vec<String>)>,
    pub differs_more: u64,
    pub filtered: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lost {
    pub repository: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thing {
    pub kind: String,
    pub name: String,
    /// Of a conversation.
    pub title: Option<String>,
    pub why: Option<String>,
    pub to: Option<String>,
    /// Of notes beside others: whether Claude is told of them.
    pub pointer: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Behind {
    pub name: String,
    pub why: StayedWhy,
    /// It is of the project, and `name` a path below `/workspace`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_of_project: bool,
}

/// What was agreed and is not there any more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lack {
    #[serde(flatten)]
    pub count: Missing,
    /// The first of them.
    pub names: Vec<Behind>,
}

/// Why a run has ended before the copy has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    /// Somebody has to do something; then it can go on.
    Stop(Problem),
    /// Something that was agreed is not there any more. Somebody has to say
    /// whether the rest is worth it, before anything gets into its place.
    Missing(Box<Lack>),
    /// It is being put into its place, so the service lets nobody cancel it.
    Placing(Problem),
    /// It can only be cancelled, and begun again with a new code.
    Stuck(Problem),
    /// The service knows nothing of it any more.
    Over(Problem),
    /// Everything was in its place, and then the service was not heard to end
    /// it: it is there, or was taken back at that moment.
    Unseen(Box<Outcome>),
}

fn stop(problem: impl Into<Problem>) -> Halt {
    Halt::Stop(problem.into())
}

impl From<MoveError> for Halt {
    fn from(error: MoveError) -> Halt {
        stop(error)
    }
}

fn lost_track() -> Halt {
    Halt::Stuck(Problem::new(
        "lost-track",
        "What is in the system and what this computer knows of the copy do not fit together, such as after going back to a \
         snapshot. Cancel it and begin again with a new code.",
    ))
}

enum Next {
    /// Look at the service again.
    Turn,
    Wait,
    Done(Box<Outcome>),
}

type Note = Arc<dyn Fn(Option<&Outcome>) + Send + Sync>;

pub struct Job<S> {
    pub client: Arc<Client>,
    pub source: S,
    pub root: PathBuf,
    pub project_id: String,
    pub move_id: String,
    /// The name that the service is told, the same each time.
    pub project: String,
    pub notes: Notes,
    /// Somebody has seen that so many files are missing, and wants the rest.
    pub without: Option<u64>,
    pub timing: Timing,
    pub tell: Arc<dyn Fn(Progress) + Send + Sync>,
    /// Everything is in its place, and the service is about to hear that it can
    /// end the copy. None: it is not in its place any more.
    pub placed: Note,
}

pub struct Run<S> {
    job: Job<S>,
    now: Progress,
    told: Option<Instant>,
    /// When it began to send without a break, and how much was there.
    since: Option<(Instant, u64)>,
    /// What had failed before somebody pressed "Continue" is tried again.
    is_first: bool,
    piece: usize,
    /// Pieces are of [`QUIET_PIECE`] for now.
    is_quiet: bool,
    in_vain: u32,
    failures: u32,
    interrupted: u32,
    planned: u32,
    /// The most that was unpacked, and whether it was being placed. Only what is
    /// more than ever before is progress; a service can say anything else.
    best: Option<(u32, bool)>,
    /// Bytes that the system has unpacked.
    unpacked: u64,
    lanes: Lanes,
    /// Files of the project come too.
    has_project: bool,
    /// How often in a row somebody had to make room first.
    waited: u32,
}

impl<S: Source> Run<S> {
    pub fn new(job: Job<S>) -> Self {
        Run {
            lanes: Lanes::new(job.timing.measure),
            has_project: false,
            waited: 0,
            job,
            now: Progress {
                stage: Stage::Beginning,
                done: 0,
                all: 0,
                seconds_left: None,
                steps: None,
                waiting: None,
            },
            told: None,
            since: None,
            is_first: true,
            piece: MOST_PIECE,
            is_quiet: false,
            in_vain: 0,
            failures: 0,
            interrupted: 0,
            planned: 0,
            best: None,
            unpacked: 0,
        }
    }

    /// Before anything was asked.
    pub fn progress(&self, copying: &Copying) -> Progress {
        Progress {
            // What is sent twice comes to it as it is known: "330 MB of 301 MB" says nothing.
            all: copying.plan().seen(),
            ..self.now.clone()
        }
    }

    /// To the end, or to where somebody has to do something. Can be dropped at any time.
    pub async fn go(&mut self, copying: Copying) -> Result<Outcome, Halt> {
        self.now = self.progress(&copying);
        self.has_project = copying.plan().has_project();
        let mut copying = Some(copying);
        let client = self.job.client.clone();
        loop {
            let shown = self.patiently(u32::MAX, || client.show()).await;
            let shown = shown.map_err(|refusal| self.halt(&refusal))?;
            // A service that contradicts itself must not keep us busy without an end.
            let is_at = (shown.unpacked, shown.is_placing);
            if self
                .best
                .is_none_or(|(unpacked, is_placing)| is_at.0 > unpacked || is_at.1 && !is_placing)
            {
                self.best = Some(is_at);
                (self.in_vain, self.failures, self.waited) = (0, 0, 0);
            }
            let next = self.turn(&mut copying, shown).await?;
            self.is_first = false;
            match next {
                Next::Done(outcome) => return Ok(*outcome),
                Next::Wait => tokio::time::sleep(self.job.timing.look).await,
                Next::Turn => {
                    self.in_vain += 1;
                    if self.in_vain > 4 * TRIES {
                        return Err(stop(Problem::lasting(&Refusal::Strange)));
                    }
                }
            }
        }
    }

    async fn turn(&mut self, copying: &mut Option<Copying>, shown: Shown) -> Result<Next, Halt> {
        if shown.back.is_some() || shown.work == Some(Work::TakeBack) {
            return Err(Halt::Over(Problem::new(
                "taken-back",
                "This copy was taken back on the page of the system.",
            )));
        }
        if let Some(placed) = shown.placed {
            return self.finish(copying, placed).await;
        }
        let waiting = shown
            .trouble
            .as_ref()
            .map(|trouble| Problem::of_trouble(&trouble.code));
        if let Some(work) = shown.work {
            self.now.stage = match work {
                Work::Place => Stage::Placing,
                _ => Stage::Unpacking,
            };
            self.now.steps = shown.steps;
            self.report(waiting);
            return Ok(Next::Wait);
        }
        self.now.steps = None;
        if let Some(failure) = &shown.failure {
            if !self.is_first && self.passes(&failure.error) {
                self.wait_for_room(failure).await;
            }
        }
        let failure = shown.failure;
        let failure = failure.filter(|failure| !self.passes(&failure.error));
        if shown.is_placing {
            // Too late to cancel: it only goes forward.
            if let Some(failure) = failure.filter(|_| !self.is_first) {
                return Err(Halt::Placing(Problem::failed(&failure).while_placing()));
            }
            return self.place(shown.unpacked).await;
        }
        let Some(open) = copying else {
            return Err(lost_track());
        };
        if shown.files.is_none() {
            return self.plan(copying).await;
        }

        if let Some(failure) = failure.filter(|_| !self.is_first) {
            self.failures += 1;
            // Something was lost on the way. The rest would fail in the same way again.
            let is_worth_it = matches!(failure.error.as_str(), "incomplete" | "damaged");
            if !is_worth_it || self.failures > TRIES {
                return Err(stop(Problem::failed(&Failure {
                    // Without a number the disk was full in the middle of a file.
                    needed: Some(self.room(failure.needed.unwrap_or(0))),
                    ..failure
                })));
            }
        }
        if shown.unpacked > open.made() {
            return Err(lost_track());
        }
        for number in 1..=shown.unpacked {
            open.has_arrived(number)?;
        }
        self.now.done = open.bytes_of(shown.unpacked);
        self.now.all = self.now.all.max(self.now.done);
        self.unpacked = self.now.done;
        // Whoever goes on may have brought back what was missing.
        let looks_again = self.is_first
            && self.job.without.is_none()
            && open.bundles() == Some(shown.unpacked)
            && open.missing().files > 0
            && open.look_again()?;
        if !looks_again && open.bundles() == Some(shown.unpacked) {
            return self.place_all(open, shown.unpacked).await;
        }

        let number = shown.unpacked + 1;
        let bundle = match open.ready(number).await? {
            Some(bundle) => bundle,
            None => {
                self.now.stage = Stage::Packing;
                self.report(None);
                match self.pack(open, number).await? {
                    Some(bundle) => bundle,
                    None => return self.place_all(open, shown.unpacked).await,
                }
            }
        };
        self.send(open, &bundle).await
    }

    async fn pack(&mut self, copying: &mut Copying, number: u32) -> Result<Option<Bundle>, Halt> {
        loop {
            let inside = self.job.source.inside().await?;
            match copying.bundle(&inside, number).await {
                Ok(made) => {
                    self.interrupted = 0;
                    return Ok(made);
                }
                Err(MoveError::WrongBundle) => return Err(lost_track()),
                Err(error @ MoveError::Outgrown) => return Err(Halt::Stuck(error.into())),
                // The line to a container that still runs, such as one at AWS.
                Err(MoveError::Interrupted) if self.interrupted < 3 => {
                    self.interrupted += 1;
                    tokio::time::sleep(self.job.timing.again).await;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// What somebody can do in the system, or what only takes longer. With files of the
    /// project a copy can be so large that nobody sits beside it.
    fn passes(&self, error: &str) -> bool {
        self.has_project && matches!(error, "no-room" | "time")
    }

    async fn wait_for_room(&mut self, failure: &Failure) {
        let problem = match failure.error.as_str() {
            "no-room" => {
                let needed = Some(self.room(failure.needed.unwrap_or(0)));
                Problem::no_room(needed, failure.free, failure.disk)
            }
            _ => Problem::of_trouble("no_answer"),
        };
        self.waited += 1;
        self.report(Some(problem));
        (self.since, self.in_vain) = (None, 0);
        tokio::time::sleep(self.usual(self.waited)).await;
    }

    /// The system knows nothing of the copy: it hears what is to come, and gets
    /// all of it, also what it had once.
    async fn plan(&mut self, copying: &mut Option<Copying>) -> Result<Next, Halt> {
        let client = self.job.client.clone();
        self.now.stage = Stage::Beginning;
        self.report(None);
        // Going back to a snapshot does that once. A service that does it on and on is none.
        self.planned += 1;
        if self.planned > TRIES {
            return Err(stop(Problem::lasting(&Refusal::Strange)));
        }
        // All is sent again, and that is progress again.
        (self.best, self.in_vain) = (None, 0);
        if let Some(old) = copying.take_if(|open| open.made() > 0) {
            let plan = old.plan().clone();
            old.end()?;
            *copying = Some(Copying::begin(
                &self.job.root,
                &self.job.project_id,
                &self.job.move_id,
                plan,
            )?);
        }
        let size = copying.as_ref().ok_or_else(lost_track)?.plan().announced();
        if self.has_project {
            let room = self.patiently(u32::MAX, || client.room()).await;
            let room = room.map_err(|refusal| self.halt(&refusal))?;
            if !room.formats.contains(&rules::FORMAT_OF_FILES) {
                return Err(stop(Problem::no_files()));
            }
        }
        let (project, memory) = (self.job.project.clone(), self.job.notes.word());
        self.now.done = 0;
        let planned = self
            .patiently(u32::MAX, || client.plan(&project, size, memory))
            .await;
        // It was switched off just now.
        if let (true, Err(refusal)) = (self.has_project, &planned) {
            if refusal.code() == Some("other_format") {
                return Err(stop(Problem::no_files()));
            }
        }
        self.or_look(planned.map(drop))
    }

    async fn send(&mut self, copying: &Copying, bundle: &Bundle) -> Result<Next, Halt> {
        let client = self.job.client.clone();
        let before = self.now.done;
        self.now.all = self.now.all.max(before + bundle.bytes);
        self.now.stage = Stage::Sending;
        self.report(None);
        let (mut there, mut takes_two) =
            match self.patiently(u32::MAX, || client.announce(bundle)).await {
                Ok(there) => (there.received, there.takes_two),
                Err(refusal) => return self.or_look(Err(refusal)),
            };
        self.since.get_or_insert((Instant::now(), before));
        self.lanes.broke();
        let (mut stuck, mut most) = (0, there);
        // What is on its way, by where it begins and ends, and where the last of them ends.
        let mut flights = FuturesUnordered::new();
        let mut on_way: Vec<(u64, u64)> = Vec::new();
        let mut next = there;
        while there < bundle.size || !on_way.is_empty() {
            self.now.done = before + part(bundle, there);
            self.report(None);
            loop {
                let is_ahead = match on_way[..] {
                    [] => {
                        next = there;
                        false
                    }
                    // The second goes behind the one that comes next, and never a third: one
                    // that waits behind a gap is all that the service keeps.
                    [(from, to)] if from == there && to == next => {
                        takes_two && !self.is_quiet && self.lanes.count() == 2
                    }
                    _ => false,
                };
                if next >= bundle.size || !on_way.is_empty() && !is_ahead {
                    break;
                }
                let size = match self.is_quiet {
                    true => self.piece.min(QUIET_PIECE),
                    false => self.piece,
                };
                let piece = copying.piece(bundle.number, next, size).await?;
                let (from, length) = (next, piece.data.len() as u64);
                on_way.push((from, from + length));
                next += length;
                self.lanes.goes(Instant::now());
                let client = &client;
                flights.push(async move {
                    let begun = Instant::now();
                    let sent = client.piece(bundle, from, piece, is_ahead).await;
                    (from, length, size, begun.elapsed(), sent)
                });
            }
            let Some((from, length, size, took, sent)) = flights.next().await else {
                return Err(stop(Problem::lasting(&Refusal::Strange)));
            };
            on_way.retain(|(start, _)| *start != from);
            let now = match sent {
                Ok(now) => {
                    // How long a small one takes says nothing: so until nobody types any more.
                    let is_felt = self.is_quiet || took > self.job.timing.felt;
                    self.is_quiet = now.is_typing && is_felt;
                    takes_two = now.takes_two;
                    match self.is_quiet {
                        true => self.lanes.broke(),
                        false => self.lanes.came(length, Instant::now()),
                    }
                    now.received
                }
                Err(refusal) => {
                    // Whatever comes next has to wait for the other one.
                    let had_more = !on_way.is_empty();
                    while let Some((.., other)) = flights.next().await {
                        if let Ok(other) = other {
                            there = there.max(other.received.min(bundle.size));
                        }
                    }
                    on_way.clear();
                    self.lanes.broke();
                    if refusal.code() == Some("wrong_offset") && !had_more {
                        stuck += 1;
                        there = match &refusal {
                            Refusal::Said(said) => said.received.unwrap_or(0).min(bundle.size),
                            _ => 0,
                        };
                        if stuck > TRIES {
                            return Err(stop(Problem::lasting(&Refusal::Strange)));
                        }
                        continue;
                    }
                    // Too slow a line, or a proxy that takes less.
                    let is_too_large = matches!(refusal, Refusal::Slow)
                        || refusal.code().is_none() && matches!(refusal.status(), Some(408 | 413));
                    if is_too_large && size > SMALL_PIECE {
                        self.piece = SMALL_PIECE;
                        continue;
                    }
                    stuck += 1;
                    // What was said of one while the other was on its way may be wrong by now.
                    let is_stale = refusal.code() == Some("wrong_offset") && stuck <= TRIES;
                    let is_damaged = refusal.code() == Some("wrong_checksum") && stuck > 2 * TRIES;
                    let wait = match is_stale {
                        true => Some(self.job.timing.again / 2),
                        false => self.wait_for(&refusal, stuck),
                    };
                    let Some(wait) = wait.filter(|_| !is_damaged) else {
                        return self.or_look(Err(refusal));
                    };
                    self.pause(&refusal, wait, stuck).await;
                    // Only the system knows what arrived.
                    match self.patiently(u32::MAX, || client.announce(bundle)).await {
                        Ok(now) => {
                            there = now.received.min(bundle.size);
                            takes_two = now.takes_two;
                        }
                        Err(refusal) => return self.or_look(Err(refusal)),
                    }
                    continue;
                }
            };
            if now <= bundle.size && now > most {
                (stuck, most) = (0, now);
            } else if on_way.is_empty() {
                // Of one that waits for the other, the service says nothing yet.
                stuck += 1;
                if stuck > TRIES {
                    return Err(stop(Problem::lasting(&Refusal::Strange)));
                }
            }
            there = there.max(now.min(bundle.size));
        }
        drop(flights);
        self.now.done = before + bundle.bytes;
        self.now.stage = Stage::Unpacking;
        self.report(None);
        let number = bundle.number;
        let begun = self.patiently(u32::MAX, || client.unpack(number)).await;
        self.or_look(begun.map(drop))
    }

    async fn place_all(&mut self, copying: &Copying, bundles: u32) -> Result<Next, Halt> {
        if bundles == 0 {
            return Err(Halt::Stuck(Problem::new(
                "nothing-left",
                "Nothing of what you chose is there any more, so there is nothing to copy. Cancel this copy.",
            )));
        }
        let count = copying.missing();
        if count.files > 0 && self.job.without != Some(count.files) {
            let names = copying.lacking();
            return Err(Halt::Missing(Box::new(Lack {
                count,
                names: names.take(MOST_NAMES).map(Behind::of).collect(),
            })));
        }
        self.place(bundles).await
    }

    async fn place(&mut self, bundles: u32) -> Result<Next, Halt> {
        let client = self.job.client.clone();
        self.now.stage = Stage::Placing;
        self.now.done = self.now.all;
        self.report(None);
        let begun = self.patiently(u32::MAX, || client.place(bundles)).await;
        self.or_look(begun.map(drop))
    }

    async fn finish(
        &mut self,
        copying: &mut Option<Copying>,
        placed: Placed,
    ) -> Result<Next, Halt> {
        let client = self.job.client.clone();
        self.now.stage = Stage::Finishing;
        self.now.done = self.now.all;
        self.report(None);
        let mut outcome = Outcome {
            placed,
            ..Outcome::default()
        };
        let plan = copying.as_ref().map(|open| open.plan());
        if let Some(project) = plan.and_then(|plan| plan.project.as_ref()) {
            outcome.here = project.told.here.clone();
        }
        for one in copying.iter().flat_map(|open| open.stayed()) {
            put(&mut outcome.stayed, Behind::of(one), &mut outcome.more);
        }
        let (mut from, mut seen) = (0, 0);
        for _ in 0..MOST_PAGES {
            // All is in its place, so nobody has to wait long for a list.
            let Ok(page) = self.patiently(TRIES, || client.items(from)).await else {
                outcome.is_without_names = true;
                break;
            };
            if page.items.is_empty() {
                break;
            }
            seen += page.items.len();
            page.items
                .into_iter()
                .for_each(|item| sort_in(&mut outcome, item));
            match page.next {
                Some(next) if next > from && seen < MOST_ITEMS => from = next,
                _ => break,
            }
        }
        // After that the pass is good for nothing, so nobody could ask any more
        // what came of it if this was ended before the answer is here.
        (self.job.placed)(Some(&outcome));
        match self.patiently(TRIES, || client.finish()).await {
            Ok(()) => {}
            // The answer to an earlier one was lost, or it was taken back or cancelled
            // meanwhile. The pass says the same in both cases.
            Err(Refusal::NotLetIn) => return Err(Halt::Unseen(Box::new(outcome))),
            Err(refusal) if refusal.code() == Some("not_placed") => {
                (self.job.placed)(None);
                return Ok(Next::Turn);
            }
            // All was in its place, and the service ends it by itself after a day. It can
            // have been taken back meanwhile, so this is not the same as an answer.
            Err(refusal) => {
                log::warn!("Copy to Triple-C Web: the end was not told: {refusal}");
                return Err(Halt::Unseen(Box::new(outcome)));
            }
        }
        // What lies here goes once it is written down what came of it: `Copies::ended`.
        Ok(Next::Done(Box::new(outcome)))
    }

    /// After a refusal that says that the copy is somewhere else than we thought.
    fn or_look(&self, done: Result<(), Refusal>) -> Result<Next, Halt> {
        let Err(refusal) = done else {
            return Ok(Next::Turn);
        };
        match refusal.code() {
            Some(
                "begin_again" | "wrong_bundle" | "incomplete" | "at_work" | "placing" | "placed"
                | "not_placed" | "wrong_offset",
            ) => Ok(Next::Turn),
            _ => Err(self.halt(&refusal)),
        }
    }

    /// The system names what its next step needs. Whoever makes just that much
    /// room would be stopped again at the next one.
    fn room(&self, step: u64) -> u64 {
        let rest = self.now.all.saturating_sub(self.unpacked);
        step.max(rest + rest / 10 + STAYS_FREE)
    }

    fn halt(&self, refusal: &Refusal) -> Halt {
        log::warn!("Copy to Triple-C Web: stopped: {}", refusal);
        let problem = match refusal {
            Refusal::Said(said) if said.needed.is_some() => {
                let mut said = said.clone();
                said.needed = said.needed.map(|needed| self.room(needed));
                Problem::lasting(&Refusal::Said(said))
            }
            _ => Problem::lasting(refusal),
        };
        match (refusal, refusal.code()) {
            (Refusal::NotLetIn, _) => Halt::Over(problem),
            (_, Some("other_plan" | "wrong_plan" | "too_much")) => Halt::Stuck(problem),
            // Only if it has begun: before that it can be cancelled.
            _ if self.best.is_some_and(|(_, is_placing)| is_placing) => {
                Halt::Placing(problem.while_placing())
            }
            _ => Halt::Stop(problem),
        }
    }

    /// Asks until there is an answer that waiting does not change, or so many times.
    async fn patiently<T, F>(&mut self, most: u32, ask: impl Fn() -> F + Send) -> Result<T, Refusal>
    where
        F: Future<Output = Result<T, Refusal>> + Send,
    {
        let mut tries = 0;
        loop {
            let refusal = match ask().await {
                Ok(answer) => return Ok(answer),
                Err(refusal) => refusal,
            };
            tries += 1;
            match self.wait_for(&refusal, tries) {
                Some(wait) if tries < most => self.pause(&refusal, wait, tries).await,
                _ => return Err(refusal),
            }
        }
    }

    fn usual(&self, tries: u32) -> Duration {
        let usual = self.job.timing.again * 2u32.pow(tries.saturating_sub(1).min(6));
        usual.min(self.job.timing.longest)
    }

    /// How long until it makes sense to ask again. None: waiting does not help.
    fn wait_for(&self, refusal: &Refusal, tries: u32) -> Option<Duration> {
        let usual = self.usual(tries);
        match refusal {
            Refusal::NotLetIn => None,
            Refusal::Said(said) => {
                let passes = match said.code.as_deref() {
                    Some(
                        "not_connected" | "starting" | "absent" | "shut" | "busy" | "full"
                        | "one_at_a_time" | "other_copy" | "no_answer" | "unexpected"
                        | "wrong_checksum",
                    ) => true,
                    Some("no_room") => self.has_project,
                    Some("failed") => {
                        let is_lasting = matches!(
                            said.reason.as_deref(),
                            Some("old-python" | "wrong-user" | "usage" | "other-format")
                        );
                        !is_lasting && tries < TRIES
                    }
                    Some(_) => false,
                    // A proxy says such things while the service restarts.
                    None if matches!(said.status, 403..=405) => tries < TRIES,
                    None => matches!(said.status, 401 | 408 | 409 | 429 | 500..),
                };
                // What it names, but longer if that was not enough again and again.
                let wait = said.wait.map(|wait| match tries {
                    ..=TRIES => wait,
                    _ => wait.max(usual),
                });
                passes.then(|| wait.unwrap_or(usual).max(self.job.timing.again / 2))
            }
            _ => Some(usual),
        }
    }

    async fn pause(&mut self, refusal: &Refusal, wait: Duration, tries: u32) {
        if tries == 1 {
            log::info!("Copy to Triple-C Web: waits: {}", refusal);
        }
        // Somebody else had their turn; that is not worth a word.
        if refusal.code() != Some("one_at_a_time") || tries > 3 {
            let problem = match refusal {
                Refusal::Said(said) if refusal.code() == Some("no_room") => {
                    let needed = said.needed.map(|needed| self.room(needed));
                    Problem::no_room(needed, said.free, said.disk)
                }
                _ => Problem::waiting(refusal),
            };
            self.report(Some(problem));
        }
        // The time that this took says nothing about the rest.
        self.since = None;
        self.lanes.broke();
        tokio::time::sleep(wait).await;
    }

    fn report(&mut self, waiting: Option<Problem>) {
        self.now.seconds_left = self.since.and_then(|(since, before)| {
            let (took, sent) = (since.elapsed(), self.now.done.saturating_sub(before));
            if took < GUESS_AFTER || sent == 0 {
                return None;
            }
            let left = self.now.all.saturating_sub(self.now.done);
            Some((took.as_secs_f64() * left as f64 / sent as f64).min(1e9) as u64)
        });
        let is_new = self.now.waiting != waiting;
        self.now.waiting = waiting;
        let is_sending = self.now.stage == Stage::Sending;
        let is_soon = self.told.is_some_and(|told| told.elapsed() < REPORT_EVERY);
        if is_sending && !is_new && is_soon {
            return;
        }
        self.told = Some(Instant::now());
        (self.job.tell)(self.now.clone());
    }
}

impl Behind {
    fn of(one: &Stayed) -> Behind {
        let of_project = one.path.strip_prefix(folders::names::IN_WORKSPACE);
        Behind {
            name: match of_project {
                Some(path) => folders::shown::name(path),
                None => rules::shown(&one.path, 300),
            },
            why: one.why,
            is_of_project: of_project.is_some(),
        }
    }
}

/// How much of the files of a bundle came with so many bytes of it.
fn part(bundle: &Bundle, there: u64) -> u64 {
    (bundle.bytes as f64 * there as f64 / bundle.size.max(1) as f64) as u64
}

fn put<T>(list: &mut Vec<T>, one: T, more: &mut u64) {
    if list.len() < MOST_NAMES {
        list.push(one);
    } else {
        *more += 1;
    }
}

fn sort_in(outcome: &mut Outcome, item: Item) {
    if matches!(item.kind.as_str(), "folder" | "file") {
        let came = Came::of(item);
        return put(&mut outcome.folders, came, &mut outcome.more);
    }
    let list = match item.status.as_str() {
        "kept" => &mut outcome.kept,
        "failed" => &mut outcome.failed,
        "placed" if item.to.is_some() => &mut outcome.beside,
        _ => return,
    };
    let thing = Thing {
        kind: rules::shown(&item.kind, 40),
        name: rules::shown(&item.name, 300),
        title: item
            .about
            .and_then(|about| about.title)
            .map(|title| rules::shown(&title, 200)),
        why: item.why.map(|why| rules::shown(&why, 80)),
        to: item.to.map(|to| rules::shown(&to, 300)),
        pointer: item.pointer,
    };
    put(list, thing, &mut outcome.more);
}

impl Came {
    pub(super) fn of(item: Item) -> Came {
        const MOST_DIFFERS: usize = 5;
        let word = |text: String| rules::shown(&text, 80);
        let all = item.differs.len();
        let differs = item.differs.into_iter().take(MOST_DIFFERS);
        let differs = differs.map(|one| {
            let what = one.what.into_iter().take(16).map(word);
            (folders::shown::name(&one.repository), what.collect())
        });
        Came {
            kind: rules::shown(&item.kind, 40),
            name: folders::shown::name(&item.name),
            status: rules::shown(&item.status, 40),
            to: item.to.map(|to| folders::shown::name(&to)),
            why: item.why.map(word),
            files: item.files,
            bytes: item.bytes,
            links: item.links,
            repositories: item.repositories,
            history: item.history.map(|lost| Lost {
                repository: folders::shown::name(&lost.repository),
                why: word(lost.why),
            }),
            differs: differs.collect(),
            differs_more: item.differs_more.unwrap_or(0) + all.saturating_sub(MOST_DIFFERS) as u64,
            filtered: item.filtered.unwrap_or(0),
        }
    }
}
