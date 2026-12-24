//! What stands between yamux and the other side.
//!
//! yamux bounds the bytes a stream may send ahead of its reader, and little
//! else. [`Guard`] reads the header of every frame that passes, and adds what
//! an untrusted peer makes necessary:
//!
//! - A stream holds at most [`MAX_UNREAD`] frames: a frame costs far more
//!   memory than the one byte it may carry. Data for a stream that is gone is
//!   thrown away.
//! - yamux answers a broken rule and then goes on; here the connection ends.
//! - A frame larger than this side would send is refused, as is a header that
//!   makes yamux 0.13.10 panic in a debug build.
//! - yamux's own pings are thrown away. It reads nothing while its answer to one
//!   waits to be sent, so if both sides were sending much, neither would read
//!   again. They only measure how far to widen a window, and ours stay as they
//!   are.
//! - A stream dropped after its writing end was closed is reset. yamux leaves
//!   the other side waiting for ever if it still has something to send.
//! - It is known whether a stream was ended or merely stopped. yamux is not told
//!   of either: then every stream it knows may still receive something, and
//!   keeps the waker by which [`crate::Opener::open_with`] learns that yamux has
//!   forgotten the stream. Nor does yamux see any frame for a stream that is
//!   gone, which would make it let go of that waker.

use std::collections::{HashMap, HashSet};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll, Wake};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{Last, Waiting};

/// The most data in one frame. This side sends no larger ones.
pub(crate) const MAX_FRAME: usize = 16 * 1024;

/// The most frames with data that wait in one stream.
pub(crate) const MAX_UNREAD: usize = 8192;

const HEADER: usize = 12;

const DATA: u8 = 0;
const WINDOW_UPDATE: u8 = 1;
const PING: u8 = 2;
const GO_AWAY: u8 = 3;

const SYN: u16 = 1;
const FIN: u16 = 4;
const RST: u16 = 8;

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn overrun() -> io::Error {
    invalid("the other side sent too many small pieces unread")
}

/// The start of a frame: version, tag, flags, stream and length.
#[derive(Clone, Copy, Default)]
struct Header([u8; HEADER]);

impl Header {
    fn reset(id: u32) -> Header {
        let mut header = Header::default();
        header.0[2..4].copy_from_slice(&RST.to_be_bytes());
        header.0[4..8].copy_from_slice(&id.to_be_bytes());
        header
    }

    fn tag(&self) -> u8 {
        self.0[1]
    }

    fn has(&self, flag: u16) -> bool {
        u16::from_be_bytes([self.0[2], self.0[3]]) & flag != 0
    }

    fn clear(&mut self, flag: u16) {
        let flags = u16::from_be_bytes([self.0[2], self.0[3]]) & !flag;
        self.0[2..4].copy_from_slice(&flags.to_be_bytes());
    }

    fn set(&mut self, flag: u16) {
        let flags = u16::from_be_bytes([self.0[2], self.0[3]]) | flag;
        self.0[2..4].copy_from_slice(&flags.to_be_bytes());
    }

    fn number(&self, at: usize) -> u32 {
        u32::from_be_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn id(&self) -> u32 {
        self.number(4)
    }

    /// The length of the data, or the credit of a window update.
    fn length(&self) -> u32 {
        self.number(8)
    }

    /// How many bytes follow.
    fn body(&self) -> usize {
        match self.tag() {
            DATA => self.length() as usize,
            _ => 0,
        }
    }
}

/// The streams in use, as [`Guard`] and [`crate::MuxStream`] see them.
#[derive(Default)]
pub(crate) struct Ledger(Mutex<Entries>);

#[derive(Default)]
struct Entries {
    streams: HashMap<u32, Entry>,
    /// Streams to reset once the end of their data has been sent.
    leaving: HashSet<u32>,
    /// Streams to reset now.
    resets: Vec<u32>,
    /// Streams that yamux is about to reset, although nothing is lost: it had no
    /// room to be told to end them. Their reset goes out as an end.
    finishing: HashSet<u32>,
    /// The stream whose frame yamux is being given.
    current: Option<u32>,
    /// That stream, if it was dropped meanwhile, and whether to end it rather
    /// than reset it. yamux still puts the frame into it.
    parked: Option<(Last, bool)>,
}

#[derive(Default)]
struct Entry {
    /// Frames with data that have come and have not been read.
    unread: usize,
    /// There were too many, and some were thrown away.
    overrun: bool,
    /// The other side has said that it sends no more.
    ended: bool,
    /// The other side has given up on it.
    reset: bool,
    /// This side has said that it sends no more.
    end_sent: bool,
    /// Who waits for the stream. Not known yet if its first frame is not
    /// processed.
    waiting: Option<Arc<Waiting>>,
}

impl Ledger {
    fn entries(&self) -> MutexGuard<'_, Entries> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a stream. One that the other side opened is there already.
    pub(crate) fn enter(&self, id: u32, waiting: &Arc<Waiting>) {
        let mut entries = self.entries();
        let entry = entries.streams.entry(id).or_default();
        entry.waiting = Some(waiting.clone());
    }

    /// Notes that one frame has been read.
    pub(crate) fn read(&self, id: u32) -> io::Result<()> {
        match self.entries().streams.get_mut(&id) {
            Some(entry) if entry.overrun => Err(overrun()),
            Some(entry) => {
                entry.unread = entry.unread.saturating_sub(1);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// What a reader is told once yamux has nothing for it: how the other side
    /// ended the stream, or `None` if it did not or a frame is still on its way.
    pub(crate) fn end(&self, id: u32) -> Option<io::Result<()>> {
        match self.entries().streams.get(&id)? {
            entry if entry.overrun => Some(Err(overrun())),
            entry if entry.unread > 0 => None,
            entry if entry.ended => Some(Ok(())),
            entry if entry.reset => Some(Err(io::ErrorKind::ConnectionReset.into())),
            _ => None,
        }
    }

    /// Whether the other side has given up on the stream.
    pub(crate) fn is_reset(&self, id: u32) -> bool {
        let entries = self.entries();
        entries.streams.get(&id).is_some_and(|entry| entry.reset)
    }

    /// Removes a stream and drops it. `is_shut_down` says that its writing end
    /// was closed. If it was not, yamux resets the stream.
    pub(crate) fn leave(&self, id: u32, is_shut_down: bool, last: Last) {
        let mut entries = self.entries();
        let mut finish = false;
        if let Some(entry) = entries.streams.remove(&id) {
            let is_over = entry.ended || entry.reset;
            // The other side has said all it had to, and needs no reset.
            finish = entry.ended && !entry.reset && !is_shut_down;
            if is_shut_down && !is_over {
                if entry.end_sent {
                    entries.resets.push(id);
                } else {
                    entries.leaving.insert(id);
                }
            }
        }
        if entries.current == Some(id) {
            entries.parked = Some((last, finish));
            return;
        }
        // It wakes the driver, which may want the ledger at once.
        drop(entries);
        last.let_go(finish.then_some(self));
    }

    /// Makes an end of the reset that yamux is about to send.
    pub(crate) fn finish(&self, id: u32) {
        self.entries().finishing.insert(id);
    }

    /// The end that is to go out instead of `header`, if it is such a reset.
    fn as_end(&self, mut header: Header) -> Option<Header> {
        let is_reset = header.tag() == DATA && header.has(RST);
        if !is_reset || !self.entries().finishing.remove(&header.id()) {
            return None;
        }
        header.clear(RST);
        header.set(FIN);
        Some(header)
    }

    /// Call when yamux has processed all it was given.
    fn processed(&self) {
        let mut entries = self.entries();
        entries.current = None;
        let parked = entries.parked.take();
        drop(entries);
        if let Some((last, finish)) = parked {
            last.let_go(finish.then_some(self));
        }
    }

    /// Notes that the end of a stream's data goes out.
    fn end_sent(&self, id: u32) {
        let mut entries = self.entries();
        if let Some(entry) = entries.streams.get_mut(&id) {
            entry.end_sent = true;
        } else if entries.leaving.remove(&id) {
            entries.resets.push(id);
        }
    }
}

/// Where reading is.
enum Inbound {
    Header {
        bytes: [u8; HEADER],
        filled: usize,
    },
    /// Handing a checked header to yamux.
    Deliver {
        header: Header,
        given: usize,
        body: Body,
    },
    Body(Body),
}

#[derive(Clone, Copy)]
struct Body {
    left: usize,
    keep: bool,
}

const NEXT: Inbound = Inbound::Header {
    bytes: [0; HEADER],
    filled: 0,
};

/// What to do with a frame.
enum Verdict {
    /// Give yamux the header, and the body if it is to be kept.
    Deliver(Body),
    /// Skip as many bytes.
    Ignore(usize),
}

/// The byte stream that yamux runs over.
pub(crate) struct Guard<T> {
    io: T,
    ledger: Arc<Ledger>,
    /// Whether the other side may open streams.
    accepts: bool,
    inbound: Inbound,
    /// The header being sent, how much of it is out, and how much of the body
    /// is still to come.
    outbound: (Header, usize, usize),
    /// What goes out instead of the header being sent.
    instead: Option<Header>,
    /// A reset of our own being sent, and how much of it is out.
    resetting: Option<(Header, usize)>,
    /// yamux found that the other side broke a rule.
    is_broken: bool,
}

impl<T: AsyncRead + AsyncWrite + Unpin> Guard<T> {
    pub(crate) fn new(io: T, ledger: Arc<Ledger>, accepts: bool) -> Guard<T> {
        Guard {
            io,
            ledger,
            accepts,
            inbound: NEXT,
            outbound: (Header::default(), 0, 0),
            instead: None,
            resetting: None,
            is_broken: false,
        }
    }

    /// Checks a header that has come in, and says what to do with the frame.
    fn check(&self, header: &mut Header) -> io::Result<Verdict> {
        let length = header.length();
        let body = Body {
            left: header.body(),
            keep: true,
        };
        if body.left > MAX_FRAME {
            return Err(invalid("the other side sent a frame that is too large"));
        }
        let opens = header.has(SYN) && !header.has(RST);
        // yamux adds these, and does not check that they fit.
        let overflows = length.checked_add(yamux::DEFAULT_CREDIT).is_none();
        if header.tag() == WINDOW_UPDATE && opens && overflows {
            return Err(invalid("the other side sent a window that is too large"));
        }
        if !matches!(header.tag(), DATA | WINDOW_UPDATE) {
            return Ok(Verdict::Deliver(body));
        }

        let mut entries = self.ledger.entries();
        if opens && self.accepts {
            entries.streams.entry(header.id()).or_default();
        }
        let (keep, waiting) = match entries.streams.get_mut(&header.id()) {
            // yamux says no, or lets the driver do it.
            None if opens => (false, None),
            None => return Ok(Verdict::Ignore(body.left)),
            Some(entry) => {
                let before = (entry.ended, entry.reset);
                let was_over = entry.ended || entry.reset;
                entry.ended |= header.has(FIN);
                entry.reset |= header.has(RST);
                let is_news = before != (entry.ended, entry.reset);
                let waiting = entry.waiting.clone().filter(|_| is_news);
                if entry.reset {
                    drop(entries);
                    if let Some(waiting) = waiting {
                        waiting.wake();
                    }
                    return Ok(Verdict::Ignore(body.left));
                }
                if body.left > 0 && !was_over {
                    entry.overrun |= entry.unread == MAX_UNREAD;
                    entry.unread += usize::from(!entry.overrun);
                }
                (!entry.overrun && !was_over, waiting)
            }
        };
        entries.current = Some(header.id());
        drop(entries);
        header.clear(FIN);
        if header.tag() == DATA && !keep {
            header.0[8..].fill(0);
        }
        if let Some(waiting) = waiting {
            waiting.wake();
        }
        Ok(Verdict::Deliver(Body { keep, ..body }))
    }

    /// Reads some bytes; 0 at the end.
    fn poll_some(&mut self, cx: &mut Context<'_>, out: &mut [u8]) -> Poll<io::Result<usize>> {
        let mut out = ReadBuf::new(out);
        ready!(Pin::new(&mut self.io).poll_read(cx, &mut out))?;
        Poll::Ready(Ok(out.filled().len()))
    }

    /// Notes what has gone out.
    fn sent(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let (header, filled, body) = &mut self.outbound;
            if *body > 0 {
                let n = bytes.len().min(*body);
                *body -= n;
                bytes = &bytes[n..];
                continue;
            }
            let n = bytes.len().min(HEADER - *filled);
            header.0[*filled..*filled + n].copy_from_slice(&bytes[..n]);
            *filled += n;
            bytes = &bytes[n..];
            if *filled == HEADER {
                *filled = 0;
                *body = header.body();
                if header.tag() == DATA && header.has(FIN) {
                    self.ledger.end_sent(header.id());
                }
                self.is_broken |= header.tag() == GO_AWAY;
            }
        }
    }

    /// Sends the resets that are due, if no frame is half sent.
    fn poll_resets(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let (_, filled, body) = self.outbound;
        if filled > 0 || body > 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            let Some((header, sent)) = &mut self.resetting else {
                let Some(id) = self.ledger.entries().resets.pop() else {
                    return Poll::Ready(Ok(()));
                };
                self.resetting = Some((Header::reset(id), 0));
                continue;
            };
            let n = ready!(Pin::new(&mut self.io).poll_write(cx, &header.0[*sent..]))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            *sent += n;
            if *sent == HEADER {
                self.resetting = None;
            }
        }
    }
}

impl<T> Drop for Guard<T> {
    fn drop(&mut self) {
        // Streams can outlive the connection.
        self.ledger.processed();
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> futures_util::AsyncRead for Guard<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.is_broken {
            return Poll::Ready(Err(invalid("the other side broke the protocol")));
        }
        if out.is_empty() {
            return Poll::Ready(Ok(0));
        }
        loop {
            match this.inbound {
                Inbound::Header { mut bytes, filled } => {
                    if filled == 0 {
                        // yamux asks for the next frame only after the last.
                        this.ledger.processed();
                    }
                    let n = ready!(this.poll_some(cx, &mut bytes[filled..]))?;
                    let filled = filled + n;
                    this.inbound = match n {
                        0 if filled == 0 => return Poll::Ready(Ok(0)),
                        0 => return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into())),
                        _ if filled < HEADER => Inbound::Header { bytes, filled },
                        _ if Header(bytes).tag() == PING => NEXT,
                        _ => {
                            let mut header = Header(bytes);
                            match this.check(&mut header)? {
                                Verdict::Deliver(body) => Inbound::Deliver {
                                    header,
                                    given: 0,
                                    body,
                                },
                                Verdict::Ignore(left) => Inbound::Body(Body { left, keep: false }),
                            }
                        }
                    };
                }
                Inbound::Deliver {
                    header,
                    given,
                    body,
                } => {
                    let n = out.len().min(HEADER - given);
                    out[..n].copy_from_slice(&header.0[given..given + n]);
                    this.inbound = match given + n {
                        HEADER => Inbound::Body(body),
                        given => Inbound::Deliver {
                            header,
                            given,
                            body,
                        },
                    };
                    return Poll::Ready(Ok(n));
                }
                Inbound::Body(Body { left: 0, .. }) => this.inbound = NEXT,
                Inbound::Body(Body { left, keep }) => {
                    let mut waste = [0; 4096];
                    let into = if keep { &mut *out } else { &mut waste };
                    let most = left.min(into.len());
                    let n = ready!(this.poll_some(cx, &mut into[..most]))?;
                    if n == 0 {
                        return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                    }
                    let left = left - n;
                    this.inbound = Inbound::Body(Body { left, keep });
                    if keep {
                        return Poll::Ready(Ok(n));
                    }
                }
            }
        }
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> futures_util::AsyncWrite for Guard<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.poll_resets(cx))?;
        let (_, filled, body) = this.outbound;
        if (filled, body) == (0, 0) {
            // yamux writes each header by itself.
            let header = bytes.first_chunk().copied().map(Header);
            this.instead = header.and_then(|header| this.ledger.as_end(header));
        }
        let instead = this.instead;
        let bytes = match &instead {
            Some(header) if body == 0 => &header.0[filled..],
            _ => bytes,
        };
        let n = ready!(Pin::new(&mut this.io).poll_write(cx, bytes))?;
        this.sent(&bytes[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_resets(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}
