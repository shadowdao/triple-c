//! Voice calls with Claude Code: the sound between a person's browser and `triple-c-voice` in
//! their system, where Claude finds it as a microphone and a speaker.
//!
//! Sound that is late is worth nothing, so none of it ever queues: at each place where it could
//! wait only the last few pieces do. It is nobody's business either. It is in no log, no error
//! and no trace, and nothing that holds any has a `Debug`.
//!
//! Whoever has the system can have it say whatever they like. Only what is known here is read of
//! that, with a largest size.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, ExecSpec, Piped, MAX_PIECE};
use crate::hub::TerminalRoom;
use crate::memory::{Minutely, NoPlace, Places, Taken};
use crate::systems::SystemId;

pub mod on_system;

/// Its text goes along with each start, as that of `triple-c-browse` does: so it is always the
/// one that belongs to this service.
const PROGRAM: &str = include_str!("calls/triple-c-voice");
const STARTER: &str =
    r#"import os; exec(compile(os.environ.pop("VOICE"), "triple-c-voice", "exec"))"#;
// The kernel takes no longer text for a variable.
const _: () = assert!(PROGRAM.len() + 6 < 128 * 1024);
/// Of install.sh.
const FOLDER: &str = "/run/triple-c-voice";

/// The largest piece: 20 ms of sound, 48,000 samples a second, one channel, 16 bits.
pub const PIECE: usize = 1920;

/// How many samples a second go both ways in a call. It is the same in both directions, and for
/// as long as a connection lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    /// 48,000, for computers.
    Full,
    /// 24,000, which is ample for a voice, for phones: they pay for what goes over the air.
    Half,
}

impl Rate {
    pub fn read(text: &str) -> Option<Rate> {
        [Rate::Full, Rate::Half]
            .into_iter()
            .find(|rate| rate.as_str() == text)
    }

    fn as_str(self) -> &'static str {
        match self {
            Rate::Full => "48000",
            Rate::Half => "24000",
        }
    }

    /// The size of 20 ms.
    pub const fn piece(self) -> usize {
        match self {
            Rate::Full => PIECE,
            Rate::Half => PIECE / 2,
        }
    }
}
/// How many pieces wait at most on their way through the service, in each direction: 100 ms.
pub const MOST_PIECES: usize = 5;
/// How many short texts do. The oldest goes: none but the last one matters for long.
const MOST_TEXTS: usize = 16;
/// The largest text of a record, and message of a page.
pub const MOST_TEXT: usize = 1024;

/// How many calls there can be, and how many of one person.
pub const MOST_CALLS: usize = 10;
const MOST_CALLS_PER_USER: usize = 1;

const SOUND: u8 = 1;
const TEXT: u8 = 2;
const HEAD: usize = 3;

/// What a call holds beside its stream: what waits in both directions, a record that is not
/// whole, what the system has printed at once, and the buffers of the browser's WebSocket.
pub(crate) const HELD: usize = 2 * MOST_PIECES * (HEAD + PIECE + 64)
    + 2 * MOST_TEXTS * (HEAD + MOST_TEXT + 64)
    + 2 * (HEAD + PIECE)
    + MAX_PIECE
    + 2 * SOCKET;
/// Of the browser's WebSocket, in each direction.
pub(crate) const SOCKET: usize = 16 * 1024;

/// How long things take. The defaults, except in tests.
#[derive(Debug, Clone, Copy)]
pub struct CallTiming {
    /// How long it is from one ping to the browser to the next.
    pub ping_every: Duration,
    /// How long nothing may come from a browser, not even answers to pings, and how long it may
    /// take nothing. Then the call has no page any more, and the program in the system is told.
    pub silent: Duration,
    /// How long other files of the system are held back before the page may begin, so that what
    /// is on its way is through.
    pub before: Duration,
    /// How often it is said that they are to be. Less than what [`AgentClient::is_called`] holds.
    pub hold_every: Duration,
    /// The longest call. Nobody talks for so long, but a page can be forgotten.
    pub longest: Duration,
    /// How long the program has to end once the page has.
    pub end: Duration,
    /// How long a call waits for the one that it takes the place of.
    pub takes_over: Duration,
    /// After how long without Claude a call was not picked up.
    pub unanswered: Duration,
    /// How long the database has to answer when a call begins, and for each entry in the
    /// activity log.
    pub database: Duration,
}

impl Default for CallTiming {
    fn default() -> CallTiming {
        CallTiming {
            ping_every: Duration::from_secs(5),
            silent: Duration::from_secs(15),
            before: Duration::from_secs(1),
            hold_every: Duration::from_secs(2),
            longest: Duration::from_secs(3 * 60 * 60),
            end: Duration::from_secs(5),
            takes_over: Duration::from_secs(10),
            unanswered: Duration::from_secs(25),
            database: Duration::from_secs(5),
        }
    }
}

/// Why the program in the system does not go on, in its own words.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Problem {
    /// The programs for sound are not there.
    Missing,
    /// Nor is the folder for their socket.
    Folder,
    /// Another call has not ended in time.
    Busy,
    /// The programs for sound do not work.
    Sound,
    /// Another call goes on in place of this one.
    Taken,
}

/// What the program says, and what a page is told of it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Said {
    /// From here on sound goes both ways.
    Ready {
        /// The version of Claude Code there.
        claude: Option<String>,
    },
    /// How many programs have the microphone or the speaker open: Claude's, and others. And the
    /// terminals that these Claudes run in, as far as they run in one.
    Users {
        claude: u32,
        others: u32,
        #[serde(default)]
        terminals: Vec<Uuid>,
    },
    Echo {
        at: f64,
    },
    Problem {
        word: Problem,
    },
}

impl Said {
    /// Nothing for what is not known here.
    fn read(text: &[u8]) -> Option<Said> {
        let mut said = serde_json::from_slice(text).ok()?;
        if let Said::Ready { claude } = &mut said {
            let is_version = |text: &String| {
                (1..=20).contains(&text.len())
                    && text.bytes().all(|one| one.is_ascii_digit() || one == b'.')
            };
            claude.take_if(|claude| !is_version(claude));
        }
        Some(said)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("it is plain JSON")
    }
}

/// What a page says. Everything else is ignored.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FromPage {
    End,
    /// A person did something: at most once a minute.
    Used,
    /// Comes back from the system, to see how long that takes.
    Echo {
        at: f64,
    },
}

/// A record is a kind, a length, and so many bytes.
fn record(kind: u8, data: &[u8]) -> Bytes {
    let size = u16::try_from(data.len()).expect("records are short");
    let mut record = Vec::with_capacity(HEAD + data.len());
    record.push(kind);
    record.extend(size.to_be_bytes());
    record.extend_from_slice(data);
    record.into()
}

/// A piece of the page's sound for the program. `None` if it is none.
pub fn sound(piece: &[u8], rate: Rate) -> Option<Bytes> {
    (piece.len() == rate.piece()).then(|| record(SOUND, piece))
}

pub fn echo(at: f64) -> Bytes {
    let text = serde_json::json!({ "type": "echo", "at": at }).to_string();
    record(TEXT, text.as_bytes())
}

/// Has the program end the sound too, and not only itself: then Claude's call ends at once.
pub fn end() -> Bytes {
    record(TEXT, br#"{"type":"end"}"#)
}

/// What comes out of the system.
pub enum Record {
    Sound(Bytes),
    Said(Said),
}

/// The program does not keep to its form.
pub struct NoRecord;

/// Puts together what the program prints, wherever that is cut.
pub struct Records {
    part: Vec<u8>,
    piece: usize,
}

impl Records {
    pub fn new(rate: Rate) -> Records {
        Records {
            part: Vec::new(),
            piece: rate.piece(),
        }
    }

    /// The next one of what is in `data`, which gets shorter by it. `None` once all of it is
    /// read.
    pub fn next(&mut self, data: &mut Bytes) -> Result<Option<Record>, NoRecord> {
        loop {
            if !self.fill(HEAD, data) {
                return Ok(None);
            }
            let size = usize::from(u16::from_be_bytes([self.part[1], self.part[2]]));
            let is_good = match self.part[0] {
                SOUND => size == self.piece,
                TEXT => size <= MOST_TEXT,
                _ => false,
            };
            if !is_good {
                return Err(NoRecord);
            }
            if !self.fill(HEAD + size, data) {
                return Ok(None);
            }
            // Of its own, so that a piece that waits holds nothing of what came with it.
            let whole = Bytes::from(std::mem::take(&mut self.part));
            if whole[0] == SOUND {
                return Ok(Some(Record::Sound(whole.slice(HEAD..))));
            }
            if let Some(said) = Said::read(&whole[HEAD..]) {
                return Ok(Some(Record::Said(said)));
            }
        }
    }

    /// Takes as much as is there, and says whether that is all of `size`.
    fn fill(&mut self, size: usize, data: &mut Bytes) -> bool {
        let missing = size.saturating_sub(self.part.len());
        self.part.reserve_exact(missing);
        let part = data.split_to(missing.min(data.len()));
        self.part.extend_from_slice(&part);
        self.part.len() >= size
    }
}

/// What waits on its way in one direction. Whoever puts something in never waits: of sound and
/// of texts the oldest goes.
#[derive(Default)]
pub struct Way {
    waiting: Mutex<(VecDeque<Bytes>, VecDeque<Bytes>)>,
    more: Notify,
}

/// One of them.
pub enum Next {
    Sound(Bytes),
    Text(Bytes),
}

impl Way {
    /// Held for a moment only, and by nothing but this call.
    fn lock(&self) -> MutexGuard<'_, (VecDeque<Bytes>, VecDeque<Bytes>)> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn put_sound(&self, piece: Bytes) {
        push(&mut self.lock().0, piece, MOST_PIECES);
        self.more.notify_one();
    }

    pub fn put_text(&self, text: Bytes) {
        push(&mut self.lock().1, text, MOST_TEXTS);
        self.more.notify_one();
    }

    /// Texts first: there are few, and sound comes all the time.
    pub async fn next(&self) -> Next {
        loop {
            {
                let (sound, texts) = &mut *self.lock();
                if let Some(text) = texts.pop_front() {
                    return Next::Text(text);
                }
                if let Some(piece) = sound.pop_front() {
                    return Next::Sound(piece);
                }
            }
            self.more.notified().await;
        }
    }
}

fn push(waiting: &mut VecDeque<Bytes>, one: Bytes, most: usize) {
    if waiting.len() == most {
        waiting.pop_front();
    }
    waiting.push_back(one);
}

/// Starts the program. `room` is taken for as long as its stream is there. Once that is gone the
/// program goes on by itself for half a minute, for a page that comes back.
pub async fn start(
    agent: &AgentClient,
    room: TerminalRoom,
    longest: Duration,
    rate: Rate,
) -> Result<Piped, AgentError> {
    let lasts = longest.as_secs() + 60;
    let command = [
        "timeout",
        "-k",
        "1",
        &lasts.to_string(),
        "/usr/bin/python3",
        "-I",
        "-c",
        STARTER,
        FOLDER,
        rate.as_str(),
    ];
    let spec = ExecSpec {
        cmd: command.map(String::from).into(),
        user: "claude".into(),
        working_dir: None,
        env: vec![format!("VOICE={PROGRAM}")],
    };
    agent.pipe_in(room, &spec).await
}

/// Which call a page wants, and when the button was pressed for it. A page that comes back names
/// the one that it had.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Press {
    call: Uuid,
    /// In milliseconds since the service has started, so it can be before that.
    at: i128,
}

/// The person has pressed the button for another call since.
#[derive(Debug)]
pub(crate) struct Outdated;

/// The calls that there are.
pub struct Calls {
    places: Places,
    running: Mutex<Running>,
    missed: Minutely,
    since: Instant,
}

#[derive(Default)]
struct Running {
    /// Of each person the last one. It stays once that is over, or a page that comes back later
    /// would not be told that there was a later one.
    last: HashMap<Uuid, Last>,
    count: u64,
}

struct Last {
    number: u64,
    press: Press,
    /// Where it is on, and what ends it. `None` once it is over.
    on: Option<(SystemId, CancellationToken)>,
}

impl Default for Calls {
    fn default() -> Calls {
        Calls {
            places: Places::new(MOST_CALLS, MOST_CALLS_PER_USER),
            running: Mutex::default(),
            missed: Minutely::default(),
            since: Instant::now(),
        }
    }
}

impl Calls {
    fn lock(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has to be asked when the request comes: until the call may begin it can take a while, and
    /// another one can overtake it meanwhile.
    pub(crate) fn press(&self, call: Uuid, ago: Duration) -> Press {
        let millis = |time: Duration| i128::try_from(time.as_millis()).unwrap_or(i128::MAX / 2);
        let at = millis(self.since.elapsed()) - millis(ago);
        Press { call, at }
    }

    /// Takes over from the call that this person has, if they have one, and waits until that has
    /// made room. The one that was pressed last wins, so this one can be over before it has begun,
    /// and a page that comes back takes nothing from a later one.
    pub(crate) fn begin(
        self: &Arc<Calls>,
        user: Uuid,
        system: SystemId,
        press: Press,
    ) -> Result<Call, Outdated> {
        let is_over = CancellationToken::new();
        let mut running = self.lock();
        let last = running.last.get(&user).map(|last| last.press);
        if last.is_some_and(|last| last.call != press.call && last.at > press.at) {
            return Err(Outdated);
        }
        running.count += 1;
        let number = running.count;
        let this = Last {
            number,
            press,
            on: Some((system, is_over.clone())),
        };
        if let Some((_, before)) = running.last.insert(user, this).and_then(|last| last.on) {
            before.cancel();
        }
        drop(running);
        Ok(Call {
            calls: self.clone(),
            user,
            number,
            is_over,
        })
    }

    /// Whether somebody is in a call on this system.
    pub fn is_on(&self, system: SystemId) -> bool {
        let running = self.lock();
        let mut on = running.last.values().filter_map(|last| last.on.as_ref());
        on.any(|(on, _)| *on == system)
    }

    /// Claude has not come. That is how a new version of it shows that something has changed.
    pub(crate) fn was_missed(&self, claude: Option<&str>) {
        if self.missed.may_say() {
            let version = claude.unwrap_or("of an unknown version");
            tracing::warn!("a call was not picked up, Claude Code {version}");
        }
    }
}

/// One person's call. Dropped, it is over.
pub(crate) struct Call {
    calls: Arc<Calls>,
    user: Uuid,
    number: u64,
    is_over: CancellationToken,
}

impl Call {
    pub(crate) async fn place(&self, wait: Duration) -> Result<Taken, NoPlace> {
        self.calls.places.of(self.user).wait_for(wait).await
    }

    /// Completes once another one has taken over.
    pub(crate) async fn is_taken(&self) {
        self.is_over.cancelled().await
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut running = self.calls.lock();
        let last = running.last.get_mut(&self.user);
        if let Some(last) = last.filter(|last| last.number == self.number) {
            last.on = None;
        }
    }
}

#[cfg(test)]
mod tests;
