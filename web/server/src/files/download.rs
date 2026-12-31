//! Sends a file from a system to a browser.
//!
//! The program in the system sends only what it was granted. More is granted once the browser
//! has taken what came before, and not so much that it would wait in front of a narrow line:
//! somebody who types in a terminal over that line would wait behind it. Hardly anything has
//! to be read for nobody after a cancel either.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use axum::body::Body;
use bytes::Bytes;
use futures_util::stream;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout, Instant};
use uuid::Uuid;

use super::program::Sending;
use super::{FolderLink, Link, Problem, Refused};
use crate::agent::{AgentClient, AgentError};
use crate::hub::{Hub, TerminalRoom};
use crate::memory::{NoPlace, Places, Taken};
use crate::systems::SystemId;

/// How many downloads there can be at once in all, and of one person.
pub const MOST_DOWNLOADS: usize = 12;
pub const MOST_DOWNLOADS_PER_USER: usize = 2;

/// So long a new one waits for a place: one that has just ended has it until its connection is
/// closed.
const ENDS: Duration = Duration::from_secs(2);

/// How fast files are sent, and how much of one is on its way at once.
#[derive(Debug, Clone, Copy)]
pub struct FileTiming {
    pub most: Pace,
    /// While the person types in a terminal, or somebody is in a voice call on the system.
    pub quiet: Pace,
    /// The most that can come of a folder.
    pub most_zip: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Bytes in a second, for all downloads of a person together that go at this pace.
    pub rate: u64,
    /// The most bytes that are granted and have not come yet.
    pub ahead: u64,
    /// How many are granted at once.
    pub piece: u64,
}

/// As much as the agent sends at once. It sends what is less than the kernel's packets only once
/// the connector has confirmed what came before (Nagle's algorithm), which each grant on its way
/// to the agent does, and else the connector only after 40 ms.
const PIECE: u64 = 16 << 10;

impl Default for FileTiming {
    fn default() -> FileTiming {
        FileTiming {
            most: Pace {
                rate: 20 << 20,
                ahead: 256 << 10,
                piece: PIECE,
            },
            quiet: Pace {
                rate: 512 << 10,
                ahead: 32 << 10,
                piece: PIECE,
            },
            // 4 GB of files, which may not get smaller, and what a zip has around 50,000 of them.
            most_zip: (4 << 30) + (512 << 20),
        }
    }
}

/// When the next piece may be granted.
type Next = Mutex<Option<Instant>>;

/// That of a person, for each pace. A voice call holds back only the files of its own system: a
/// quiet piece of those must not keep the ones of another system waiting.
#[derive(Default)]
struct Nexts {
    most: Next,
    quiet: Next,
}

/// The room for downloads, and how fast those of each person go.
pub struct Downloads {
    places: Places,
    /// An entry is good for as long as a download uses it.
    next: Mutex<HashMap<Uuid, Weak<Nexts>>>,
}

impl Default for Downloads {
    fn default() -> Downloads {
        Downloads {
            places: Places::new(MOST_DOWNLOADS, MOST_DOWNLOADS_PER_USER),
            next: Mutex::default(),
        }
    }
}

/// Room for one download, with its stream and the browser's connection. Taken until this is
/// dropped.
pub struct DownloadRoom(#[allow(dead_code)] Taken, #[allow(dead_code)] TerminalRoom);

impl Downloads {
    /// Room for one more. It takes that of a terminal too: so there is no more memory for
    /// all together than without downloads.
    pub async fn room(
        &self,
        user: Uuid,
        agent: &AgentClient,
    ) -> Result<(DownloadRoom, TerminalRoom), Refused> {
        let place = self.place(user).await?;
        let of_terminal = agent.terminal_room()?;
        Ok((DownloadRoom(place, of_terminal.clone()), of_terminal))
    }

    /// Why there is none now, if so.
    pub async fn why_none(&self, user: Uuid) -> Option<Problem> {
        self.place(user).await.err()
    }

    async fn place(&self, user: Uuid) -> Result<Taken, Problem> {
        let places = self.places.of(user);
        let place = places.wait_until(Instant::now() + ENDS).await;
        place.map_err(problem)
    }

    fn next(&self, user: Uuid) -> Arc<Nexts> {
        let mut all = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, next| next.strong_count() > 0);
        all.get(&user).and_then(Weak::upgrade).unwrap_or_else(|| {
            let next = Arc::<Nexts>::default();
            all.insert(user, Arc::downgrade(&next));
            next
        })
    }
}

fn problem(why: NoPlace) -> Problem {
    match why {
        NoPlace::OfUser => Problem::TwoRunning,
        NoPlace::AtAll => Problem::AllRunning,
    }
}

const INEXACT: Duration = Duration::from_millis(5);

/// Returns once `bytes` more may be granted, and counts them then. If it is dropped before,
/// nothing is counted.
async fn turn(next: &Next, bytes: u64, rate: u64) {
    loop {
        let at = {
            let mut next = next.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            match *next {
                Some(at) if at > now => at,
                was => {
                    // What a clock that is not exact lost, and no more.
                    let from = was.map_or(now, |at| at.max(now - INEXACT));
                    *next = Some(from + Duration::from_secs_f64(bytes as f64 / rate as f64));
                    return;
                }
            }
        };
        sleep_until(at).await;
    }
}

/// A download that has begun in the system.
pub struct Download {
    program: Sending,
    left: u64,
    /// Whether the end of the program says that this was all, and not the length.
    is_open: bool,
    owner: Uuid,
    system: SystemId,
    next: Arc<Nexts>,
    hub: Hub,
    timing: FileTiming,
    /// How long the browser may take nothing, and the system give nothing or not read.
    stuck: Duration,
}

/// What the browser takes from.
pub struct Taker(mpsc::Receiver<Bytes>, Arc<AtomicBool>);
/// And what is put there.
pub struct Giver(mpsc::Sender<Bytes>, Arc<AtomicBool>);

pub fn pipe() -> (Giver, Taker) {
    let ((give, take), is_whole) = (mpsc::channel(1), Arc::default());
    (Giver(give, Arc::clone(&is_whole)), Taker(take, is_whole))
}

impl Taker {
    /// If nothing more is given, and nobody said that this was all, the answer breaks off: a
    /// browser would else take what has come of a zip for the whole.
    pub fn into_body(self) -> Body {
        Body::from_stream(stream::unfold(Some(self), async |taker| {
            let mut taker = taker?;
            match taker.0.recv().await {
                Some(data) => Some((Ok(data), Some(taker))),
                None if taker.1.load(Ordering::Acquire) => None,
                None => Some((Err(AgentError::Broken), None)),
            }
        }))
    }
}

impl Giver {
    /// Completes when the browser has gone.
    pub async fn is_gone(&self) {
        self.0.closed().await;
    }

    /// Says that this was all.
    pub fn ends(self) {
        self.1.store(true, Ordering::Release);
    }
}

impl Download {
    /// Starts to read a part of a file.
    pub async fn start(
        agent: &AgentClient,
        room: TerminalRoom,
        link: &Link,
        part: (u64, u64),
        (owner, system): (Uuid, SystemId),
        (downloads, hub): (&Downloads, &Hub),
        (timing, stuck): (FileTiming, Duration),
    ) -> Result<Download, Refused> {
        let program = Sending::start(agent, room, &link.file, &link.state, part).await?;
        Ok(Download {
            program,
            left: part.1 - part.0,
            is_open: false,
            owner,
            system,
            next: downloads.next(owner),
            hub: hub.clone(),
            timing,
            stuck,
        })
    }

    /// Starts to pack a folder.
    pub async fn pack(
        agent: &AgentClient,
        room: TerminalRoom,
        link: &FolderLink,
        (owner, system): (Uuid, SystemId),
        (downloads, hub): (&Downloads, &Hub),
        (timing, stuck): (FileTiming, Duration),
    ) -> Result<Download, Refused> {
        let program = Sending::pack(agent, room, &link.folder, link.leaves).await?;
        Ok(Download {
            program,
            left: timing.most_zip,
            is_open: true,
            owner,
            system,
            next: downloads.next(owner),
            hub: hub.clone(),
            timing,
            stuck,
        })
    }

    /// Sends it to its end. `sent` counts what the browser was given.
    pub async fn run(mut self, to: &Giver, sent: &mut u64) -> Result<(), AgentError> {
        let mut way = Way::new(self.timing.most);
        let mut speed = Speed::new(self.stuck);
        let mut hears = true;
        while self.left > 0 || way.ahead > 0 {
            let begin = Instant::now();
            let (pace, most, next) = match self.hub.is_busy(self.owner, self.system) {
                true => {
                    let quiet = self.timing.quiet;
                    (quiet, quiet.ahead, &self.next.quiet)
                }
                false => (self.timing.most, way.most, &self.next.most),
            };
            let piece = pace.piece.min(self.left);
            let may_grant = hears && piece > 0 && (way.ahead == 0 || way.ahead + piece <= most);
            tokio::select! {
                () = turn(next, piece, pace.rate), if may_grant => {
                    let granted = timeout(self.stuck, self.program.grant(piece)).await;
                    match granted.map_err(|_| AgentError::TimedOut)? {
                        // It may have ended just now. What it has said to that comes yet.
                        Err(_) if self.is_open => {
                            hears = false;
                            continue;
                        }
                        granted => granted?,
                    }
                    self.left -= piece;
                    way.is_granted(piece, Instant::now());
                }
                data = self.program.next() => {
                    let Some(data) = data? else {
                        return match self.is_open {
                            true => Ok(()),
                            false => Err(AgentError::Broken),
                        };
                    };
                    let count = data.len() as u64;
                    // Not the time in which the service itself held it up.
                    let begin = if may_grant { Instant::now() } else { begin };
                    // It says more than it was asked for.
                    if !way.has_come(count, Instant::now()) {
                        return Err(AgentError::Broken);
                    }
                    let given = timeout(self.stuck, to.0.send(data)).await;
                    given.map_err(|_| AgentError::TimedOut)?.map_err(|_| AgentError::NotConnected)?;
                    *sent += count;
                    if !speed.is_enough(count, begin.elapsed(), self.left == 0) {
                        return Err(AgentError::TimedOut);
                    }
                }
                // The disk there does not answer.
                () = sleep_until(way.waits_since + self.stuck), if way.ahead > 0 => {
                    return Err(AgentError::TimedOut);
                }
            }
        }
        // More than there can be of a folder that fits.
        if self.is_open {
            return Err(AgentError::Broken);
        }
        Ok(())
    }
}

/// The least that has to come in the time in which something must, so that nobody holds a place
/// with a byte now and then.
const LEAST_SPEED: u64 = 64 << 10;
/// How many times as long the rest may take, once all is granted. It can be less than that.
const REST: u32 = 10;

struct Speed {
    time: Duration,
    came: u64,
    took: Duration,
    rest_took: Duration,
}

impl Speed {
    fn new(time: Duration) -> Speed {
        Speed {
            time,
            came: 0,
            took: Duration::ZERO,
            rest_took: Duration::ZERO,
        }
    }

    /// Whether it goes on fast enough, now that so much came after such a time.
    fn is_enough(&mut self, bytes: u64, took: Duration, is_rest: bool) -> bool {
        if is_rest {
            self.rest_took += took;
            return self.rest_took < self.time * REST;
        }
        (self.came, self.took) = (self.came + bytes, self.took + took);
        if self.took < self.time {
            return true;
        }
        let came = std::mem::take(&mut self.came);
        self.took = Duration::ZERO;
        came >= LEAST_SPEED
    }
}

/// How much longer than on a free line a piece may take. So much waits in front of a narrow
/// one.
const QUEUE: Duration = Duration::from_millis(20);
const SOME: usize = 4;
/// The least that is on its way, and by how much that grows and shrinks.
const LEAST: u64 = 64 << 10;
const GROWS: u64 = 4 << 10;
const SHRINKS: u64 = 8 << 10;
/// After this long the line may be another one, so it is measured again.
const MEASURES: Duration = Duration::from_secs(30);

/// What was granted and has not come yet, and how much of that there may be.
struct Way {
    ahead: u64,
    /// Of each piece on its way, how much is missing, and when it was granted, until its first
    /// bytes come.
    pieces: VecDeque<(u64, Option<Instant>)>,
    most: u64,
    /// The bound of that.
    limit: u64,
    /// How long the last pieces took.
    last: [Duration; SOME],
    /// How long the quickest piece took, since when that is measured.
    quickest: Option<(Duration, Instant)>,
    /// Since when nothing came although something should.
    waits_since: Instant,
}

impl Way {
    fn new(pace: Pace) -> Way {
        Way {
            ahead: 0,
            pieces: VecDeque::new(),
            most: LEAST.min(pace.ahead),
            limit: pace.ahead,
            last: [Duration::ZERO; SOME],
            quickest: None,
            waits_since: Instant::now(),
        }
    }

    fn is_granted(&mut self, bytes: u64, now: Instant) {
        if self.ahead == 0 {
            self.waits_since = now;
        }
        self.ahead += bytes;
        self.pieces.push_back((bytes, Some(now)));
    }

    /// False if so much was not granted.
    fn has_come(&mut self, mut bytes: u64, now: Instant) -> bool {
        let Some(ahead) = self.ahead.checked_sub(bytes) else {
            return false;
        };
        (self.ahead, self.waits_since) = (ahead, now);
        while bytes > 0 {
            let Some((missing, granted)) = self.pieces.front_mut() else {
                break;
            };
            let part = bytes.min(*missing);
            (*missing, bytes) = (*missing - part, bytes - part);
            let (is_done, granted) = (*missing == 0, granted.take());
            if is_done {
                self.pieces.pop_front();
            }
            if let Some(at) = granted {
                self.learns(now - at, now);
            }
        }
        true
    }

    fn learns(&mut self, took: Duration, now: Instant) {
        let (quickest, since) = match self.quickest {
            Some((quickest, since)) if now - since < MEASURES => (quickest.min(took), since),
            Some(_) => {
                // Only a line that is nearly empty shows how long it takes.
                self.most = LEAST.min(self.limit);
                self.quickest = None;
                return;
            }
            None => (took, now),
        };
        self.quickest = Some((quickest, since));
        // One alone can be late for another reason: see `PIECE`.
        self.last.rotate_left(1);
        self.last[SOME - 1] = took;
        let is_free = self.last.iter().any(|took| *took <= quickest + QUEUE);
        self.most = match is_free {
            true => (self.most + GROWS).min(self.limit),
            false => self.most.saturating_sub(SHRINKS).max(LEAST.min(self.limit)),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACE: Pace = Pace {
        rate: 1 << 20,
        ahead: 512 << 10,
        piece: PIECE,
    };

    /// How much is on its way after so many seconds on a line with this delay and rate. The
    /// first ten seconds it is a nearer one.
    fn settles_at(delay: Duration, rate: f64, seconds: u64) -> u64 {
        let mut way = Way::new(PACE);
        let begin = Instant::now();
        let mut is_free = begin;
        let mut arrive = VecDeque::new();
        let mut now = begin;
        while now < begin + Duration::from_secs(seconds) {
            let delay = match now < begin + Duration::from_secs(10) {
                true => delay / 4,
                false => delay,
            };
            while way.ahead + PIECE <= way.most {
                way.is_granted(PIECE, now);
                let sends = Duration::from_secs_f64(PIECE as f64 / rate);
                is_free = is_free.max(now + delay / 2) + sends;
                arrive.push_back(is_free + delay / 2);
            }
            now = now.max(arrive.pop_front().unwrap());
            assert!(way.has_come(PIECE, now));
        }
        way.most
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_is_just_ending_leaves_its_place_to_the_next() {
        let downloads = Downloads::default();
        let user = Uuid::from_u128(1);
        let _first = downloads.place(user).await.unwrap();
        let second = downloads.place(user).await.unwrap();
        assert!(downloads.place(user).await.is_err());
        let ends = async {
            tokio::time::sleep(ENDS / 2).await;
            drop(second);
        };
        let (next, ()) = tokio::join!(downloads.place(user), ends);
        assert!(next.is_ok());
    }

    #[test]
    fn a_minute_has_to_bring_something_and_the_rest_has_ten() {
        let [second, minute] = [1, 60].map(Duration::from_secs);
        let mut speed = Speed::new(minute);
        // Each minute is looked at for itself.
        assert!((0..60).all(|_| speed.is_enough(LEAST_SPEED / 60 + 1, second, false)));
        assert!((0..59).all(|_| speed.is_enough(1, second, false)));
        assert!(!speed.is_enough(1, second, false));
        assert!((0..599).all(|_| speed.is_enough(1, second, true)));
        assert!(!speed.is_enough(1, second, true));
    }

    #[test]
    fn no_more_is_on_its_way_than_a_line_carries() {
        let delay = Duration::from_millis(40);
        // 20 Mbit a second hold 100 KB in 40 ms, and 20 ms more of waiting are 50.
        let narrow = settles_at(delay, 2.5e6, 60);
        assert!((100_000..230_000).contains(&narrow), "{narrow}");
        let slow = settles_at(delay, 1e5, 60);
        assert!((LEAST..=2 * LEAST).contains(&slow), "{slow}");
        // As long as the nearer line is what it is measured by, the other one seems to be full.
        assert_eq!(settles_at(delay, 1e9, 25), LEAST);
        assert_eq!(settles_at(delay, 1e9, 55), PACE.ahead);
    }

    #[test]
    fn nothing_comes_that_was_not_granted() {
        let (mut way, now) = (Way::new(PACE), Instant::now());
        way.is_granted(100, now);
        way.is_granted(100, now);
        assert!(way.has_come(150, now));
        assert_eq!((way.ahead, way.pieces.len()), (50, 1));
        assert!(!way.has_come(51, now));
        assert!(way.has_come(50, now));
        assert!(way.pieces.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn all_downloads_of_a_person_share_one_rate() {
        let all = Downloads::default();
        let (ann, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let (first, second, other) = (all.next(ann), all.next(ann), all.next(bob));
        let begin = Instant::now();
        let takes = async |next: &Next| {
            for _ in 0..50 {
                turn(next, PIECE, 1 << 20).await;
            }
            begin.elapsed().as_secs_f64()
        };
        let took = tokio::join!(takes(&first.most), takes(&second.most), takes(&other.most));
        // 50 pieces are 0.78 seconds.
        assert!((1.4..1.7).contains(&took.0.max(took.1)), "{took:?}");
        assert!((0.7..0.9).contains(&took.2), "{took:?}");
        // Whoever has waited gets no more at once for it.
        tokio::time::sleep(Duration::from_secs(60)).await;
        let begin = Instant::now();
        for _ in 0..50 {
            turn(&first.most, PIECE, 1 << 20).await;
        }
        assert!(begin.elapsed() > Duration::from_millis(700));
        // Nothing is kept of whoever has none.
        drop((first, second, other));
        drop(all.next(ann));
        assert_eq!(all.next.lock().unwrap().len(), 1);
    }
}
