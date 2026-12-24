//! The connection between the Triple-C web service and the connector on a
//! system, as both ends use it.
//!
//! A system can only dial out, so its connector opens one WebSocket to the
//! service. After a [`Hello`] and a [`Welcome`], each one text message, the
//! WebSocket's binary messages carry [yamux], and through that any number of
//! byte streams at once. The service opens every stream and says with its
//! first byte what [`Kind`] it is.
//!
//! The crate knows no WebSocket library. Each end turns its own into a stream
//! and sink of [`Bytes`], wraps that in [`MessageIo`] and passes it to
//! [`drive_service`] or [`drive_connector`]. The adapter sees to pings, pongs
//! and closing. It must set the largest message its WebSocket accepts to
//! [`MAX_MESSAGE`], and limit what the WebSocket buffers for sending. Like
//! tokio's own sockets it must now and then return `Pending` even if more has
//! arrived, or a peer that sends without a pause keeps the timers from running.
//!
//! # What both programs must do
//!
//! **Cap the log target `yamux` at `warn`.** yamux can log what a stream carries,
//! at the level `trace`, and this crate cannot prevent it.
//!
//! **Send small pieces together.** A stream fails if more than 8192 writes wait
//! for its reader. A terminal's output without tmux, copied as it comes, gets
//! there in 26 ms once the reader stops. The crate does not put writes together
//! itself: they pile up at the reader, which the writer cannot see, so it would
//! have to delay every one of them. Who copies from such a source should wait a
//! few milliseconds for more before it writes, and who reads should keep reading.
//!
//! **Keep the WebSocket's and the socket's send buffers small if a link may be
//! slow.** A ping waits its turn behind one frame of 16 KiB for each stream that
//! is sending, and behind all that those buffers hold. It must be through within
//! 20 seconds (`dead_after` less `ping_every`), or a link that works is given up.
//! In a simulation, the slowest link that kept its connection for 10 minutes, in
//! KiB/s:
//!
//! | Streams sending without a pause | 64 KiB buffered | 1 MiB | 4 MiB |
//! |---|---|---|---|
//! | 4, from the system | 8 | 48 | 48 |
//! | 4, both ways | 32 | 64 | 64 |
//! | 64, from the system | 64 | 128 | 384 |
//! | 64, both ways | 192 | 384 | 768 |
//!
//! # The other side is hostile
//!
//! The owner of a system is root on it and can put anything in the connector's
//! place. Whatever the other side sends, neither end panics, waits for ever or
//! uses memory without limit. A side that breaks the protocol loses the
//! connection; one that floods a stream with tiny pieces loses that stream.
//!
//! # Memory
//!
//! For each stream a connection holds at most:
//!
//! | | KiB |
//! |---|---|
//! | data received and not yet read: yamux's window | 256 |
//! | the frame being read from | 16 |
//! | keeping 8192 frames of it apart, 32 bytes in the queue and up to 32 in the allocator for each | 512 |
//! | data to send: 11 frames of 16 KiB | 176 |
//! | **together** | **960** |
//!
//! The service has at most 65 streams (64 and a ping): 61 MiB. Up to 64 more may
//! be ending, each with 176 KiB still to send, a last frame of 16 KiB and the
//! 256 KiB of its emptied queue: 28 MiB. So **one connection holds at most 89 MiB
//! in the service**, and only if the other side sets out to do so. With data in
//! pieces of a usual size, and a WebSocket that takes what is sent, it is 17 MiB,
//! and with streams that are read next to nothing. The connector lets the
//! service have 128 streams, since it may hear of the end of one after the start
//! of the next: at most 148 MiB. What the WebSocket itself buffers comes on top.
//!
//! Beside the streams that were asked for, a connection holds at most 1104 KiB:
//! 784 for a ping, which has nothing to send, 272 for one that is ending, and
//! three frames on their way.
//!
//! Who has many connections can bound the streams of all of them together with
//! [`Opener::open_with`]: its permit is held for as long as the stream holds
//! anything, also while it is ending.
//!
//! [yamux]: https://github.com/hashicorp/yamux/blob/master/spec.md

use std::fmt;
use std::future::{poll_fn, Future};
use std::io;
use std::pin::{pin, Pin};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll, Wake, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::FuturesUnordered;
use futures_util::{AsyncWrite as _, Sink, Stream, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep, Instant};
use yamux::{ConnectionError, FrameDecodeError, Mode};

mod guard;

use guard::{Guard, Ledger, MAX_FRAME};

/// The version of all this. An end that is given another one hangs up.
pub const VERSION: u32 = 1;

/// The most streams the service can have open on one connection.
pub const MAX_STREAMS: usize = 64;

/// The largest message either end sends, in bytes.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// The largest [`Hello`] or [`Welcome`], in bytes.
pub const MAX_HELLO: usize = 16 * 1024;

/// How many streams can be ending: dropped, but still known to yamux, which
/// forgets them once it can send again. Beyond that the connection ends.
const MAX_ENDING: usize = 64;

/// How many streams of pings there can be, with those that are ending. A side
/// that answers pings without reading them would otherwise make them pile up.
/// Where data gets through, the one before the last is forgotten long before
/// the next is due.
const MOST_PINGS: usize = 2;

/// What the connector says first, before yamux starts.
#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// What the agent on the system wants to see with every request.
    pub agent_token: String,
    pub connector_version: String,
}

impl fmt::Debug for Hello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hello")
            .field("version", &self.version)
            .field("agent_token", &"<redacted>")
            .field("connector_version", &self.connector_version)
            .finish()
    }
}

/// What the service answers to a [`Hello`]. Then yamux starts.
#[derive(Debug, Serialize, Deserialize)]
pub struct Welcome {
    pub version: u32,
}

impl Hello {
    /// The text message to send. An error if it would be too large.
    pub fn encode(&self) -> io::Result<String> {
        encode(self)
    }

    /// Reads a text message. The error does not quote it.
    pub fn decode(text: &str) -> io::Result<Hello> {
        decode(text)
    }
}

impl Welcome {
    /// The text message to send.
    pub fn encode(&self) -> io::Result<String> {
        encode(self)
    }

    /// Reads a text message.
    pub fn decode(text: &str) -> io::Result<Welcome> {
        decode(text)
    }
}

fn encode(message: &impl Serialize) -> io::Result<String> {
    let text = serde_json::to_string(message)?;
    check_size(&text)?;
    Ok(text)
}

fn decode<T: DeserializeOwned>(text: &str) -> io::Result<T> {
    check_size(text)?;
    // The parser's own error quotes what it does not like, perhaps the token.
    serde_json::from_str(text).map_err(|_| invalid("the first message cannot be read"))
}

fn check_size(text: &str) -> io::Result<()> {
    if text.len() > MAX_HELLO {
        return Err(invalid("the first message is too large"));
    }
    Ok(())
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// A byte stream over the binary messages of a WebSocket. Where one message
/// ends and the next begins means nothing.
pub struct MessageIo<T> {
    messages: T,
    /// What is left of the last message.
    rest: Bytes,
}

impl<T> MessageIo<T> {
    pub fn new(messages: T) -> MessageIo<T> {
        MessageIo {
            messages,
            rest: Bytes::new(),
        }
    }
}

impl<T: Stream<Item = io::Result<Bytes>> + Unpin> AsyncRead for MessageIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while self.rest.is_empty() {
            match ready!(self.messages.poll_next_unpin(cx)?) {
                Some(message) if message.len() > MAX_MESSAGE => {
                    return Poll::Ready(Err(invalid("the other side sent too large a message")));
                }
                Some(message) => self.rest = message,
                None => return Poll::Ready(Ok(())),
            }
        }
        let n = self.rest.len().min(out.remaining());
        out.put_slice(&self.rest.split_to(n));
        Poll::Ready(Ok(()))
    }
}

impl<T> AsyncWrite for MessageIo<T>
where
    T: Sink<Bytes, Error: Into<io::Error>> + Unpin,
{
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(Pin::new(&mut self.messages).poll_ready(cx)).map_err(Into::into)?;
        let bytes = &bytes[..bytes.len().min(MAX_MESSAGE)];
        Pin::new(&mut self.messages)
            .start_send(Bytes::copy_from_slice(bytes))
            .map_err(Into::into)?;
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.messages)
            .poll_flush(cx)
            .map_err(Into::into)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.messages)
            .poll_close(cx)
            .map_err(Into::into)
    }
}

/// What a stream is for: its first byte, which the stream's users never see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// The connector joins it to the agent on its system.
    Agent = b'a',
    /// The connector answers with one byte. This crate sees to it.
    Ping = b'p',
}

/// When each side asks whether the other is there, and when it gives up.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long the service waits from one ping to the next. `timeout tunnel`
    /// of the proxies depends on it: see `web/tls/haproxy.cfg`.
    pub ping_every: Duration,
    /// How long after the last completed ping a side ends the connection.
    pub dead_after: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            ping_every: Duration::from_secs(10),
            dead_after: Duration::from_secs(30),
        }
    }
}

/// The two tasks that can wait for one stream.
///
/// In yamux, reading and writing wait for the same queue, which remembers one
/// waker: the task that asked first would never hear from it again. So yamux
/// gets a waker that wakes both.
#[derive(Default)]
pub(crate) struct Waiting(Mutex<[Option<Waker>; 2]>);

/// The places in [`Waiting`].
const READER: usize = 0;
const WRITER: usize = 1;

impl Waiting {
    fn wakers(&self) -> MutexGuard<'_, [Option<Waker>; 2]> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Wake for Waiting {
    fn wake(self: Arc<Self>) {
        // Each asks again if it still has to wait.
        let wakers = std::mem::take(&mut *self.wakers());
        wakers.into_iter().flatten().for_each(Waker::wake);
    }
}

/// One of the byte streams in a connection.
///
/// Reading comes to an end only if the other side shut its writing end down.
/// If the stream was reset or the connection lost, it is an error. Dropping a
/// stream that is not finished resets it, after what was written to it.
pub struct MuxStream {
    /// There until this is dropped.
    stream: Option<yamux::Stream>,
    id: u32,
    ledger: Arc<Ledger>,
    /// The frame being read, and how much of it has been.
    frame: Option<(yamux::Packet, usize)>,
    is_shut_down: bool,
    waiting: Arc<Waiting>,
    /// The stream's place among those that may be open.
    _slot: Option<OwnedSemaphorePermit>,
    /// See [`Opener::open_with`].
    held: Option<Held>,
}

impl MuxStream {
    fn new(
        stream: yamux::Stream,
        ledger: &Arc<Ledger>,
        slot: Option<OwnedSemaphorePermit>,
        held: Option<Held>,
    ) -> MuxStream {
        let id = stream.id().val();
        let waiting = Arc::<Waiting>::default();
        ledger.enter(id, &waiting);
        MuxStream {
            stream: Some(stream),
            id,
            ledger: ledger.clone(),
            frame: None,
            is_shut_down: false,
            waiting,
            _slot: slot,
            held,
        }
    }

    /// Polls yamux for the reader or the writer, so that neither makes it
    /// forget the other.
    fn poll_yamux<T>(
        &mut self,
        who: usize,
        cx: &mut Context<'_>,
        poll: impl FnOnce(Pin<&mut yamux::Stream>, &mut Context<'_>) -> Poll<T>,
    ) -> Poll<T> {
        let Some(stream) = &mut self.stream else {
            return Poll::Pending;
        };
        // Before yamux is asked: it may call at once.
        self.waiting.wakers()[who] = Some(cx.waker().clone());
        let waker = Waker::from(self.waiting.clone());
        let polled = poll(Pin::new(stream), &mut Context::from_waker(&waker));
        if polled.is_ready() {
            self.waiting.wakers()[who] = None;
        }
        polled
    }
}

impl fmt::Debug for MuxStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the data that is waiting.
        f.debug_struct("MuxStream").field("id", &self.id).finish()
    }
}

impl AsyncRead for MuxStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.frame.is_none() {
            let next = this.poll_yamux(READER, cx, |stream, cx| stream.poll_next(cx));
            match next? {
                Poll::Ready(Some(frame)) => {
                    this.ledger.read(this.id)?;
                    this.frame = Some((frame, 0));
                }
                // yamux does not know how the other side ended a stream. If that
                // comes only now, this task is woken.
                nothing => {
                    return match this.ledger.end(this.id) {
                        Some(end) => Poll::Ready(end),
                        None if nothing.is_pending() => Poll::Pending,
                        // The connection is lost.
                        None => Poll::Ready(Err(io::ErrorKind::ConnectionReset.into())),
                    };
                }
            }
        }
        let Some((frame, read)) = &mut this.frame else {
            return Poll::Ready(Ok(()));
        };
        let rest = &frame.as_ref()[*read..];
        let n = rest.len().min(out.remaining());
        out.put_slice(&rest[..n]);
        *read += n;
        if n == rest.len() {
            this.frame = None;
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for MuxStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let (ledger, id) = (self.ledger.clone(), self.id);
        self.poll_yamux(WRITER, cx, |stream, cx| {
            // Asked only now, when a reset would wake this task.
            if ledger.is_reset(id) {
                return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
            }
            stream.poll_write(cx, bytes)
        })
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_yamux(WRITER, cx, |stream, cx| stream.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.is_shut_down && !self.ledger.is_reset(self.id) {
            ready!(self.poll_yamux(WRITER, cx, |stream, cx| stream.poll_close(cx)))?;
            self.is_shut_down = true;
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for MuxStream {
    fn drop(&mut self) {
        // yamux may keep its waker for longer.
        *self.waiting.wakers() = [None, None];
        self.frame = None;
        if let Some(stream) = self.stream.take() {
            let last = Last {
                stream,
                held: self.held.take(),
            };
            // From here on, data for it is thrown away.
            self.ledger.leave(self.id, self.is_shut_down, last);
        }
    }
}

/// A stream that nobody uses any more.
struct Last {
    stream: yamux::Stream,
    held: Option<Held>,
}

/// Lies in yamux's own record of a stream, in the place of a reader. yamux
/// drops it when it forgets the stream, or when more data comes for it.
struct Holding {
    _held: Held,
}

// It is there to be dropped, which a waker of the standard library is not.
#[allow(clippy::manual_noop_waker)]
impl Wake for Holding {
    fn wake(self: Arc<Self>) {}
}

impl Last {
    /// Drops the stream. No more frames may reach yamux for it. With `finish` it
    /// is ended instead of reset.
    fn let_go(mut self, finish: Option<&Ledger>) {
        let waker = match self.held.take() {
            Some(held) => Waker::from(Arc::new(Holding { _held: held })),
            None => Waker::noop().clone(),
        };
        let mut cx = Context::from_waker(&waker);
        if let Some(ledger) = finish {
            // There is no waiting for room in its queue.
            if Pin::new(&mut self.stream).poll_close(&mut cx).is_pending() {
                ledger.finish(self.stream.id().val());
            }
        }
        // yamux forgets the stream only when it can send again. What has come
        // must not wait for that. Once nothing is left yamux keeps the waker,
        // unless the connection has ended: it believes that every stream may
        // still receive something, since the guard keeps ends and resets from it.
        while let Poll::Ready(Some(Ok(_))) = self.stream.poll_next_unpin(&mut cx) {}
    }
}

/// What is dropped once a stream is forgotten.
type Held = Box<dyn Send + Sync>;

/// Asks the driver for a stream.
struct Request {
    slot: Option<OwnedSemaphorePermit>,
    held: Option<Held>,
    answer: oneshot::Sender<MuxStream>,
}

type Requests = mpsc::Sender<Request>;

/// Opens a stream and says what it is for. This needs nothing from the other
/// side, so it does not wait for it.
async fn open(
    requests: &Requests,
    slot: Option<OwnedSemaphorePermit>,
    held: Option<Held>,
    kind: Kind,
) -> io::Result<MuxStream> {
    let (answer, stream) = oneshot::channel();
    // There is always room: nobody asks without a slot, except for one ping.
    let request = Request { slot, held, answer };
    requests.try_send(request).map_err(|_| gone())?;
    let mut stream = stream.await.map_err(|_| gone())?;
    stream.write_all(&[kind as u8]).await?;
    Ok(stream)
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the connection has ended")
}

/// Opens streams on a connection, for as long as its driver runs.
#[derive(Clone)]
pub struct Opener {
    requests: Requests,
    slots: Arc<Semaphore>,
}

impl Opener {
    /// Opens a stream. If the connection has ended this is an error of the kind
    /// `NotConnected`; if [`MAX_STREAMS`] are open, at once `QuotaExceeded`.
    /// That the stream opened does not mean that the other side has it.
    pub async fn open(&self, kind: Kind) -> io::Result<MuxStream> {
        self.open_holding(kind, None).await
    }

    /// As [`Opener::open`], for a stream that counts elsewhere too. `permit` is
    /// dropped once yamux has forgotten the stream and what it held is gone,
    /// which on a connection that cannot send is long after the stream was
    /// dropped; or with the connection; or at once if there is no stream. It may
    /// be several permits. Dropping it must not wait for anything.
    pub async fn open_with(
        &self,
        kind: Kind,
        permit: impl Send + Sync + 'static,
    ) -> io::Result<MuxStream> {
        self.open_holding(kind, Some(Box::new(permit))).await
    }

    async fn open_holding(&self, kind: Kind, held: Option<Held>) -> io::Result<MuxStream> {
        if self.requests.is_closed() {
            return Err(gone());
        }
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(io::ErrorKind::QuotaExceeded, "too many streams are open")
        })?;
        open(&self.requests, Some(slot), held, kind).await
    }
}

/// The service's end of a connection. The connection works while the future is
/// polled and ends when it is dropped. The future completes with the reason
/// the connection ended; there always is one.
pub fn drive_service<T>(io: T, timing: Timing) -> (Opener, impl Future<Output = io::Error> + Send)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (requests, mut requested) = mpsc::channel::<Request>(MAX_STREAMS + 1);
    let opener = Opener {
        requests: requests.clone(),
        slots: Arc::new(Semaphore::new(MAX_STREAMS)),
    };
    let driver = async move {
        let (mut connection, ledger) = start(io, Mode::Client, MAX_STREAMS + 1);
        let mut dead = pin!(sleep(timing.dead_after));
        let pings = Arc::new(Semaphore::new(MOST_PINGS));
        let mut ping = pin!(ping(&requests, &pings, Duration::ZERO));
        loop {
            tokio::select! {
                biased;
                () = &mut dead => return silent(),
                done = &mut ping => {
                    if done.is_ok() {
                        dead.as_mut().reset(Instant::now() + timing.dead_after);
                    }
                    ping.set(self::ping(&requests, &pings, timing.ping_every));
                }
                // Everything that is sent or received is so in here. Before
                // the requests, so that yamux forgets old streams before it gets new
                // ones.
                stream = poll_fn(|cx| connection.poll_next_inbound(cx)) => match stream {
                    // The connector may open none. Dropping it resets it.
                    Some(Ok(stream)) => drop(stream),
                    Some(Err(error)) => return ended(Some(error)),
                    None => return ended(None),
                },
                Some(Request { slot, held, answer }) = requested.recv() => {
                    // Ready at once: yamux waits only for a peer that has not
                    // acknowledged more streams than there can be.
                    let opened = poll_fn(|cx| Poll::Ready(connection.poll_new_outbound(cx)));
                    match opened.await {
                        Poll::Ready(Ok(stream)) => {
                            // Dropped if nobody waits for it any more.
                            let _ = answer.send(MuxStream::new(stream, &ledger, slot, held));
                        }
                        Poll::Ready(Err(error)) => return ended(Some(error)),
                        Poll::Pending => {}
                    }
                }
            }
        }
    };
    (opener, driver)
}

/// After `wait`, sends something through the connection and back.
async fn ping(requests: &Requests, pings: &Arc<Semaphore>, wait: Duration) -> io::Result<()> {
    sleep(wait).await;
    let permit = pings.clone().acquire_owned().await.map_err(|_| gone())?;
    let mut stream = open(requests, None, Some(Box::new(permit)), Kind::Ping).await?;
    stream.read_u8().await?;
    // Tells the connector that its answer has arrived.
    stream.shutdown().await
}

/// The connector's end of a connection, as [`drive_service`]. `on_stream` is
/// given each stream of [`Kind::Agent`]. Nothing else happens on the connection
/// until it returns, so it should pass the stream on to a task.
pub async fn drive_connector<T>(
    io: T,
    timing: Timing,
    mut on_stream: impl FnMut(MuxStream) + Send,
) -> io::Error
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // The service may open a stream before this side has noticed the end of
    // another, so there is room for more than it can have.
    let most = 2 * MAX_STREAMS;
    let (mut connection, ledger) = start(io, Mode::Server, most);
    let slots = Arc::new(Semaphore::new(most));
    let mut dead = pin!(sleep(timing.dead_after));
    let mut arrivals = FuturesUnordered::new();
    loop {
        tokio::select! {
            biased;
            () = &mut dead => return silent(),
            Some(arrival) = arrivals.next() => match arrival {
                Ok(Some(stream)) => on_stream(stream),
                // A ping was completed.
                Ok(None) => dead.as_mut().reset(Instant::now() + timing.dead_after),
                // Of no known kind, or it has ended already.
                Err(_) => {}
            },
            stream = poll_fn(|cx| connection.poll_next_inbound(cx)) => match stream {
                Some(Ok(stream)) => {
                    let slot = slots.clone().try_acquire_owned().ok();
                    let is_one_too_many = slot.is_none();
                    let stream = MuxStream::new(stream, &ledger, slot, None);
                    if !is_one_too_many {
                        arrivals.push(arrive(stream));
                    }
                }
                Some(Err(error)) => return ended(Some(error)),
                None => return ended(None),
            },
        }
    }
}

/// Finds out what a new stream is for. Returns one for the agent, and nothing
/// once a ping has been answered and the service has the answer.
async fn arrive(mut stream: MuxStream) -> io::Result<Option<MuxStream>> {
    let kind = stream.read_u8().await?;
    if kind == Kind::Agent as u8 {
        return Ok(Some(stream));
    }
    if kind != Kind::Ping as u8 {
        return Err(invalid("a stream of an unknown kind"));
    }
    stream.write_all(&[kind]).await?;
    stream.shutdown().await?;
    match stream.read(&mut [0]).await? {
        0 => Ok(None),
        _ => Err(invalid("a ping of more than one byte")),
    }
}

/// Starts yamux, for at most `streams` streams besides those that are ending.
fn start<T>(io: T, mode: Mode, streams: usize) -> (yamux::Connection<Guard<T>>, Arc<Ledger>)
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let mut config = yamux::Config::default();
    config.set_split_send_size(MAX_FRAME);
    let streams = streams + MAX_ENDING;
    config.set_max_num_streams(streams);
    // The least there can be, so that no stream's window ever grows.
    let window = streams * yamux::DEFAULT_CREDIT as usize;
    config.set_max_connection_receive_window(Some(window));
    let ledger = Arc::<Ledger>::default();
    let guard = Guard::new(io, ledger.clone(), mode == Mode::Server);
    (yamux::Connection::new(guard, config, mode), ledger)
}

fn silent() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the other side does not answer")
}

/// Why yamux stopped.
fn ended(error: Option<ConnectionError>) -> io::Error {
    match error {
        Some(ConnectionError::Io(error) | ConnectionError::Decode(FrameDecodeError::Io(error))) => {
            error
        }
        Some(error @ ConnectionError::Decode(_)) => {
            io::Error::new(io::ErrorKind::InvalidData, error)
        }
        None | Some(ConnectionError::Closed) => io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "the other side ended the connection",
        ),
        Some(error) => io::Error::other(error),
    }
}
