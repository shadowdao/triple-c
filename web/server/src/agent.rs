//! The client for `triple-c-agent`, the server on a system that runs commands
//! there. Its protocol is
//! `docs/superpowers/specs/2026-11-13-triple-c-agent-protocol.md`. Each request
//! goes over a stream of its own through the system's connection.
//!
//! The owner of a system can put anything in the agent's place. So every
//! answer has a largest size and, but for what a terminal shows, a time limit;
//! redirects are not followed; and an error never repeats what the agent said,
//! which could be the token.
//!
//! On top of what `triple_c_mux` holds for a stream, a request takes at most
//! 16 KiB for the head of its answer and 16 KiB for a small body, a terminal
//! two messages of [`MAX_PIECE`], and a command about 2.5 MiB, if its answer is
//! as long as it may be and made of empty chunks: that is why only
//! [`MOST_COMMANDS`] run at once on a connection. Most of that is there only
//! while the answer is read, which waits for nothing; until then it is 540 KiB.
//! How many requests there can be at once is [`crate::hub`]'s to say.

use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt;
use std::future::{pending, Future};
use std::io;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE, HOST};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};
use triple_c_mux::{Kind, MuxStream, Opener};

use crate::error::ApiError;
use crate::hub::{PortRoom, Streams, TerminalRoom};
use crate::updates::door::Shut;

/// The most output of a command that [`AgentClient::exec`] takes, whatever its
/// caller allows.
pub const MAX_OUTPUT: usize = 64 * 1024;
/// How many commands run at once on one connection. More wait for their turn.
const MOST_COMMANDS: usize = 4;
/// How many of them may be about files. A disk that does not answer can hold those up, and
/// terminals need commands too.
const MOST_FOR_FILES: usize = 2;
/// How long a command may take, with the wait for its turn.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// How long everything else may take, and a terminal to start.
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long after a system has connected its workspace may still be starting. The
/// connector is there first.
const STARTS_WITHIN: Duration = Duration::from_secs(120);
/// The largest head of an answer, and the largest body of a small one.
const MAX_SMALL: usize = 16 * 1024;
/// The port on which the agent listens on a system. See
/// `crate::machines::work`, which tells the machine.
pub const AGENT_PORT: u16 = 47900;
/// With it a request is no use of the system. An agent that does not know it
/// ignores it.
const BACKGROUND: &str = "X-Triple-C-Background";
/// How long the program between the agent and `::1` may live. More than
/// whoever asks for it waits, and only for when nobody can end it.
const RELAY_LASTS: Duration = Duration::from_secs(90);
/// The largest message of a terminal, either way. The agent sends up to 32 KiB.
pub(crate) const MAX_PIECE: usize = 64 * 1024;

/// What the agent of a system wants to see with every request.
#[derive(Debug)]
pub struct AgentToken(HeaderValue);

impl AgentToken {
    /// `None` if it is empty or fits no header.
    pub fn new(token: &str) -> Option<AgentToken> {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
        // Nothing prints it from now on.
        value.set_sensitive(true);
        (!token.is_empty()).then_some(AgentToken(value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentError {
    /// The connection to the system has ended.
    NotConnected,
    /// Nothing has answered on this connection yet, which is new: time will tell.
    Starting,
    /// The same, for longer than a start takes.
    Absent,
    /// As many streams are open as there can be on the connection or for its
    /// user.
    Busy,
    /// As many are open as there can be in all, whoever's they are.
    Full,
    TimedOut,
    TooMuchOutput,
    /// The agent answered with this status.
    Refused(u16),
    /// Tokens that git had before are still there, so nothing may start.
    OldTokens,
    /// The same with SSH keys.
    OldKeys,
    /// `ssh` would still use a key that was withdrawn, as a file on the disk says.
    OldHosts,
    /// What an admin enforces is not in place, for this reason, so nothing may
    /// start.
    NoSettings(&'static str),
    /// The agent could not start a terminal's command.
    NotStarted,
    /// Nobody gets in now, because of the system's updates.
    Shut(Shut),
    /// The answer broke off or makes no sense. That can also be the first sign
    /// that the connection has ended.
    Broken,
}

impl AgentError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            AgentError::NotConnected => "the system is not connected",
            AgentError::Starting => {
                "the workspace of the system is still starting; try again in a moment"
            }
            AgentError::Absent => {
                "the workspace of the system does not answer yet; try again in a few minutes, and \
                 restart the system only if that does not help"
            }
            AgentError::Busy => "too much is going on on your systems; try again later",
            AgentError::Full => "the service is full; try again later",
            AgentError::TimedOut => "the system did not answer in time",
            AgentError::TooMuchOutput => "the system sent too much output",
            AgentError::Refused(_) => "the system refused the request",
            AgentError::OldTokens => {
                "the old git tokens could not be removed from the system; restart it and try again"
            }
            AgentError::OldKeys => {
                "the old SSH keys could not be removed from the system; restart it and try again"
            }
            // The file is still there after a restart.
            AgentError::OldHosts => {
                "ssh on the system still knows of SSH keys that were withdrawn, and /etc/ssh there \
                 cannot be changed; repair or rebuild the system and try again"
            }
            AgentError::NoSettings(reason) => reason,
            AgentError::NotStarted => "the system could not start the command",
            AgentError::Shut(why) => why.sentence(),
            AgentError::Broken => "the system did not answer as expected",
        }
    }
}

impl AgentError {
    /// Whether the agent could not be asked, or went away meanwhile: something
    /// that time may change.
    pub fn is_out_of_reach(self) -> bool {
        use AgentError::{Busy, Full, NotConnected, Shut, Starting};
        matches!(self, NotConnected | Starting | Busy | Full | Shut(_))
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for AgentError {}

impl From<AgentError> for ApiError {
    fn from(error: AgentError) -> ApiError {
        match error {
            AgentError::Busy => ApiError::Busy(error.message()),
            AgentError::Full => ApiError::Full,
            AgentError::Starting => ApiError::Starting(error.message()),
            AgentError::Absent => ApiError::Absent(error.message()),
            AgentError::Shut(_) => ApiError::Shut(error.message()),
            _ => ApiError::Unavailable(error.message()),
        }
    }
}

/// A command to run on a system. Both it and its environment can hold what is
/// in no log, such as a terminal's name or a credential.
#[derive(Clone)]
pub struct ExecSpec {
    pub cmd: Vec<String>,
    pub user: String,
    /// The agent's own if there is none.
    pub working_dir: Option<String>,
    /// `NAME=value`, on top of the agent's own.
    pub env: Vec<String>,
}

impl fmt::Debug for ExecSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut spec = f.debug_struct("ExecSpec");
        spec.field("user", &self.user).finish_non_exhaustive()
    }
}

impl ExecSpec {
    /// As the protocol has it, with `more` members.
    fn to_json(&self, tty: bool, more: Value) -> String {
        let mut spec = json!({
            "cmd": self.cmd,
            "user": self.user,
            "working_dir": self.working_dir,
            "env": self.env,
            "tty": tty,
        });
        if let (Value::Object(spec), Value::Object(more)) = (&mut spec, more) {
            spec.extend(more);
        }
        spec.to_string()
    }
}

/// What a command did.
#[derive(Debug, PartialEq, Eq)]
pub struct ExecResult {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i64,
}

/// What an agent says about itself.
#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct Health {
    /// Of the agent: at most 64 visible ASCII characters.
    pub version: String,
    pub protocol: u32,
}

/// Names a terminal's command to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecId(String);

impl ExecId {
    /// It becomes part of a path, so not everything will do.
    fn new(id: String) -> Option<ExecId> {
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
        ((1..=128).contains(&id.len()) && id.bytes().all(is_plain)).then_some(ExecId(id))
    }
}

/// Talks to the agent of one system, through the connection the system had when
/// [`crate::hub::Hub`] made this. It does not keep that connection, and it holds
/// the token only as long as the hub does.
#[derive(Clone)]
pub struct AgentClient {
    opener: Opener,
    streams: Streams,
    token: Weak<AgentToken>,
    commands: Arc<Semaphore>,
    for_files: Arc<Semaphore>,
    connected: Instant,
    /// Whether anything has answered since.
    has_answered: Arc<AtomicBool>,
    /// When somebody last typed in any terminal of the system.
    typed: Typed,
    /// When it was last said that there is a voice call on the system.
    called: Typed,
    /// `None` for what the service itself does, which a closed door does not end.
    opening: Option<Opening>,
}

type Typed = Arc<Mutex<Option<Instant>>>;

/// Whoever stops for longer than this is not typing any more.
const TYPES_ON: Duration = Duration::from_secs(5);

fn is_lately(at: &Typed) -> bool {
    let at = *at.lock().unwrap_or_else(PoisonError::into_inner);
    at.is_some_and(|at| at.elapsed() < TYPES_ON)
}

/// One time that the door of a system is open: see [`crate::updates::door`]. When that is
/// over, all that was given out in it ends.
#[derive(Clone, Default)]
pub(crate) struct Opening {
    end: CancellationToken,
    why: Arc<Mutex<Option<Shut>>>,
}

impl Opening {
    fn why(&self) -> MutexGuard<'_, Option<Shut>> {
        self.why.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn ends(&self, why: Shut) {
        // First, so that whoever is ended by it finds it.
        self.why().get_or_insert(why);
        self.end.cancel();
    }

    /// Why it is over, if it is.
    fn is_over(&self) -> Option<Shut> {
        self.end
            .is_cancelled()
            .then(|| self.why().unwrap_or(Shut::Unknown))
    }
}

/// A stream to an agent, which ends with the opening that it belongs to.
struct Stream {
    inner: MuxStream,
    // One for each direction, since two tasks can wait for them.
    ends: Option<[Pin<Box<WaitForCancellationFutureOwned>>; 2]>,
    is_over: bool,
}

impl Stream {
    fn new(inner: MuxStream, opening: Option<&Opening>) -> Stream {
        let end = |opening: &Opening| Box::pin(opening.end.clone().cancelled_owned());
        Stream {
            inner,
            ends: opening.map(|opening| [end(opening), end(opening)]),
            is_over: false,
        }
    }

    /// An error once it is over. Whoever waits is woken then.
    fn goes_on(&mut self, direction: usize, cx: &mut Context<'_>) -> io::Result<()> {
        if let (false, Some(ends)) = (self.is_over, &mut self.ends) {
            self.is_over = ends[direction].as_mut().poll(cx).is_ready();
        }
        match self.is_over {
            true => Err(io::ErrorKind::ConnectionAborted.into()),
            false => Ok(()),
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.goes_on(0, cx)?;
        Pin::new(&mut self.inner).poll_read(cx, into)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.goes_on(1, cx)?;
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.goes_on(1, cx)?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl AgentClient {
    /// Of a new connection.
    pub(crate) fn new(opener: Opener, token: &Arc<AgentToken>, streams: Streams) -> AgentClient {
        AgentClient {
            opener,
            streams,
            token: Arc::downgrade(token),
            commands: Arc::new(Semaphore::new(MOST_COMMANDS)),
            for_files: Arc::new(Semaphore::new(MOST_FOR_FILES)),
            connected: Instant::now(),
            has_answered: Arc::default(),
            typed: Typed::default(),
            called: Typed::default(),
            opening: None,
        }
    }

    /// The same, for as long as this opening lasts.
    pub(crate) fn within(&self, opening: &Opening) -> AgentClient {
        AgentClient {
            opening: Some(opening.clone()),
            ..self.clone()
        }
    }

    pub async fn health(&self) -> Result<Health, AgentError> {
        let request = self.call(Method::GET, "/v1/health", Bytes::new(), MAX_SMALL, false);
        let answer = within(TIMEOUT, request).await?.ok_or(AgentError::Broken)?;
        let health: Health = serde_json::from_slice(&answer).map_err(|_| AgentError::Broken)?;
        let is_plain = health.version.bytes().all(|byte| byte.is_ascii_graphic());
        if !is_plain || health.version.len() > 64 {
            return Err(AgentError::Broken);
        }
        Ok(health)
    }

    /// Runs a command to its end and returns what it printed. More than `limit`
    /// bytes, or than [`MAX_OUTPUT`], are an error. If it takes more than a
    /// minute that is one too, but the command may go on.
    pub async fn exec(&self, spec: &ExecSpec, limit: usize) -> Result<ExecResult, AgentError> {
        self.exec_at(spec, limit, false).await
    }

    /// Whoever runs a command about files waits for this first, and keeps it meanwhile.
    pub(crate) async fn turn_for_files(&self) -> impl Sized + use<'_> {
        self.for_files.acquire().await
    }

    /// [`AgentClient::exec`], which the agent does not count as a use of the
    /// system.
    pub async fn exec_in_background(
        &self,
        spec: &ExecSpec,
        limit: usize,
    ) -> Result<ExecResult, AgentError> {
        self.exec_at(spec, limit, true).await
    }

    async fn exec_at(
        &self,
        spec: &ExecSpec,
        limit: usize,
        is_background: bool,
    ) -> Result<ExecResult, AgentError> {
        let limit = limit.min(MAX_OUTPUT);
        let body = spec.to_json(false, json!({ "limit": limit }));
        // In base64, and with JSON around pieces that can be small.
        let most = 8 * limit + MAX_SMALL;
        let run = async {
            let _turn = self.commands.acquire().await;
            let answer = self.call(Method::POST, "/v1/exec", body.into(), most, is_background);
            let answer = answer.await;
            let answer = match answer {
                Err(AgentError::Refused(413)) | Ok(None) => return Err(AgentError::TooMuchOutput),
                Err(error) => return Err(error),
                Ok(Some(answer)) => answer,
            };
            read_result(&answer, limit)
        };
        within(COMMAND_TIMEOUT, run).await
    }

    /// Starts a command and does not wait for its end. Nobody ever hears what it prints, nor
    /// how it ended: it has to leave that where it can be asked for.
    pub async fn exec_detached(&self, spec: &ExecSpec) -> Result<(), AgentError> {
        let body = spec.to_json(false, json!({}));
        let path = "/v1/exec/detached";
        let request = self.call(Method::POST, path, body.into(), MAX_SMALL, false);
        within(TIMEOUT, request).await?;
        Ok(())
    }

    /// Room for a terminal, for [`AgentClient::attach_in`].
    pub fn terminal_room(&self) -> Result<TerminalRoom, AgentError> {
        self.streams.take_terminal()
    }

    /// [`AgentClient::attach_in`], in room that lasts as long as the stream.
    pub async fn attach(
        &self,
        spec: &ExecSpec,
        cols: u16,
        rows: u16,
    ) -> Result<Attached, AgentError> {
        self.attach_in(self.terminal_room()?, spec, cols, rows)
            .await
    }

    /// Starts a command on a terminal of its own. `room` is taken for at least
    /// as long as its stream holds anything.
    pub async fn attach_in(
        &self,
        room: TerminalRoom,
        spec: &ExecSpec,
        cols: u16,
        rows: u16,
    ) -> Result<Attached, AgentError> {
        let more = json!({ "attach_stdin": true, "cols": cols, "rows": rows });
        let spec = Message::text(spec.to_json(true, more));
        within(TIMEOUT, async {
            let mut socket = self.socket(room, "/v1/attach").await?;
            let id = self.start(&mut socket, spec).await?;
            let (input, output) = socket.split();
            Ok(Attached {
                id,
                input: TerminalInput(input, self.typed.clone()),
                output: TerminalOutput(output),
            })
        })
        .await
    }

    /// Starts a command that is given input and prints bytes, without a terminal. `room` is
    /// taken for at least as long as its stream holds anything. Dropped, the command's input
    /// ends, and nothing else ends the command.
    pub async fn pipe_in(&self, room: TerminalRoom, spec: &ExecSpec) -> Result<Piped, AgentError> {
        let spec = Message::text(spec.to_json(false, json!({ "attach_stdin": true })));
        within(TIMEOUT, async {
            let mut socket = self.socket(room, "/v1/attach").await?;
            self.start(&mut socket, spec).await?;
            Ok(Piped(socket))
        })
        .await
    }

    /// A way to what listens on `port` of the system's loopback. It takes the
    /// room of a short call, and none of a terminal's.
    ///
    /// The agent only connects to 127.0.0.1. For `::1` it starts `socat`, which
    /// is in the workspace image. The port is all that others on the system can
    /// see of that: what is sent goes through its input.
    pub async fn dial(&self, port: u16, at: Loopback) -> Result<Channel, AgentError> {
        let room = self.streams.take()?;
        self.dial_with(room, port, at, RELAY_LASTS).await
    }

    /// The same for what is passed on to a port, in `room` instead: it is taken for at least
    /// as long as the stream holds anything. It ends after `longest` if `at` is `::1`.
    pub async fn dial_in(
        &self,
        room: PortRoom,
        port: u16,
        at: Loopback,
        longest: Duration,
    ) -> Result<Channel, AgentError> {
        self.dial_with(room, port, at, longest).await
    }

    async fn dial_with(
        &self,
        room: impl Send + Sync + 'static,
        port: u16,
        at: Loopback,
        longest: Duration,
    ) -> Result<Channel, AgentError> {
        within(TIMEOUT, async {
            let is_relayed = at == Loopback::V6;
            let socket = if is_relayed {
                let mut socket = self.socket(room, "/v1/attach").await?;
                let spec = relay(port, longest).to_json(false, json!({ "attach_stdin": true }));
                self.start(&mut socket, Message::text(spec)).await?;
                socket
            } else {
                self.socket(room, &format!("/v1/tunnel?port={port}"))
                    .await?
            };
            Ok(Channel { socket, is_relayed })
        })
        .await
    }

    /// Opens a WebSocket of the agent's.
    async fn socket(
        &self,
        room: impl Send + Sync + 'static,
        path: &str,
    ) -> Result<WebSocketStream<Stream>, AgentError> {
        let mut request = format!("ws://localhost{path}")
            .into_client_request()
            .map_err(|_| AgentError::Broken)?;
        request.headers_mut().insert(AUTHORIZATION, self.token()?);
        let config = WebSocketConfig::default()
            .read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_write_buffer_size(4 * MAX_PIECE)
            .max_message_size(Some(MAX_PIECE))
            .max_frame_size(Some(MAX_PIECE));
        let stream = self.stream(room).await?;
        let opened = client_async_with_config(request, stream, Some(config)).await;
        // Without an agent the stream just ends.
        let is_silence = |error: &tungstenite::Error| {
            use tungstenite::error::ProtocolError::HandshakeIncomplete;
            use tungstenite::Error::{Io, Protocol};
            matches!(error, Io(_) | Protocol(HandshakeIncomplete))
        };
        if !opened.as_ref().is_err_and(is_silence) {
            self.answered();
        }
        let (socket, _) = opened.map_err(|error| match error {
            tungstenite::Error::Http(answer) => AgentError::Refused(answer.status().as_u16()),
            _ => self.broken(),
        })?;
        Ok(socket)
    }

    /// Starts the command of an attach.
    async fn start(
        &self,
        socket: &mut WebSocketStream<Stream>,
        spec: Message,
    ) -> Result<ExecId, AgentError> {
        socket.send(spec).await.map_err(|_| self.broken())?;
        loop {
            match next(socket).await.ok_or_else(|| self.broken())? {
                Said::Started(id) => return ExecId::new(id).ok_or(AgentError::Broken),
                Said::Failed => return Err(AgentError::NotStarted),
                Said::Output(_) | Said::Exit(_) => return Err(AgentError::Broken),
                Said::Other => {}
            }
        }
    }

    /// Tells a terminal its new size.
    pub async fn resize(&self, id: &ExecId, cols: u16, rows: u16) -> Result<(), AgentError> {
        let path = format!("/v1/exec/{}/resize", id.0);
        let size = json!({ "cols": cols, "rows": rows }).to_string();
        within(
            TIMEOUT,
            self.call(Method::POST, &path, size.into(), MAX_SMALL, false),
        )
        .await?;
        Ok(())
    }

    /// Writes a file into a folder that is there, in place of one with this name. It is
    /// written as root, and then belongs to `owner`, a user's ID and a group's.
    pub async fn put_file(
        &self,
        folder: &str,
        name: &str,
        mode: u32,
        (user, group): (u32, u32),
        bytes: Bytes,
    ) -> Result<(), AgentError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("dir", folder)
            .append_pair("name", name)
            .append_pair("mode", &format!("{mode:o}"))
            .append_pair("uid", &user.to_string())
            .append_pair("gid", &group.to_string())
            .finish();
        let path = format!("/v1/files?{query}");
        let request = self.call(Method::PUT, &path, bytes, MAX_SMALL, false);
        within(COMMAND_TIMEOUT, request).await?;
        Ok(())
    }

    fn token(&self) -> Result<HeaderValue, AgentError> {
        let token = self.token.upgrade().ok_or(AgentError::NotConnected)?;
        Ok(token.0.clone())
    }

    async fn stream(&self, room: impl Send + Sync + 'static) -> Result<Stream, AgentError> {
        self.is_let_in()?;
        let stream = self.opener.open_with(Kind::Agent, room).await;
        let stream = stream.map_err(|error| {
            if error.kind() == io::ErrorKind::QuotaExceeded {
                return AgentError::Busy;
            }
            AgentError::NotConnected
        })?;
        // The door may have closed since, and then the stream ends before anything is sent.
        Ok(Stream::new(stream, self.opening.as_ref()))
    }

    /// An error if the door has closed since this was given out.
    pub(crate) fn is_let_in(&self) -> Result<(), AgentError> {
        let over = self.opening.as_ref().and_then(Opening::is_over);
        over.map_or(Ok(()), |why| Err(AgentError::Shut(why)))
    }

    /// Whether somebody types in a terminal of the system, and would feel what else goes
    /// over its connection.
    pub fn is_typed_in(&self) -> bool {
        is_lately(&self.typed)
    }

    /// There is a voice call on the system. It has to be said again before [`TYPES_ON`] is over:
    /// so nothing is held back for a call that ended without a word.
    pub fn is_called(&self) {
        *self.called.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }

    /// Whether files that come and go have to leave room on its connection, for whoever types
    /// there or for the sound of a call.
    pub fn is_talking(&self) -> bool {
        self.is_typed_in() || self.has_call()
    }

    pub fn has_call(&self) -> bool {
        is_lately(&self.called)
    }

    /// Something listens in the agent's place, whatever it says.
    fn answered(&self) {
        self.has_answered.store(true, Ordering::Relaxed);
    }

    /// Why an answer broke off, or did not even begin.
    fn broken(&self) -> AgentError {
        if let Err(shut) = self.is_let_in() {
            shut
        } else if self.token.strong_count() == 0 {
            AgentError::NotConnected
        } else if self.has_answered.load(Ordering::Relaxed) {
            AgentError::Broken
        } else if self.connected.elapsed() < STARTS_WITHIN {
            AgentError::Starting
        } else {
            AgentError::Absent
        }
    }

    /// Sends a request and returns the body of the answer if that is a success,
    /// or `None` if it is longer than `most` bytes.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
        most: usize,
        is_background: bool,
    ) -> Result<Option<Vec<u8>>, AgentError> {
        let kind = match method {
            Method::PUT => "application/octet-stream",
            _ => "application/json",
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, "localhost")
            .header(CONTENT_TYPE, kind)
            .header(AUTHORIZATION, self.token()?);
        if is_background {
            request = request.header(BACKGROUND, "1");
        }
        let request = request
            .body(Full::new(body))
            .map_err(|_| AgentError::Broken)?;
        let stream = TokioIo::new(self.stream(self.streams.take()?).await?);
        let (mut sender, connection) = http1::Builder::new()
            .max_buf_size(MAX_SMALL)
            .handshake(stream)
            .await
            .map_err(|_| self.broken())?;
        let exchange = async {
            let answer = sender.send_request(request).await;
            // Without an agent the stream just ends.
            if answer
                .as_ref()
                .map_or_else(|error| error.is_parse(), |_| true)
            {
                self.answered();
            }
            let answer = answer.map_err(|_| self.broken())?;
            if !answer.status().is_success() {
                return Err(AgentError::Refused(answer.status().as_u16()));
            }
            let mut body = pin!(answer.into_body());
            // Copied, since each of many tiny pieces would keep a whole buffer.
            // At once as large as it can get, since growing it takes twice that.
            let mut received = Vec::with_capacity(most);
            while let Some(frame) = body.frame().await {
                let frame = frame.map_err(|_| self.broken())?;
                let data = frame.data_ref().map_or(&[][..], |data| data);
                if received.len() + data.len() > most {
                    return Ok(None);
                }
                received.extend_from_slice(data);
            }
            Ok(Some(received))
        };
        // The connection moves the bytes. It may end before all are read.
        let connection = async {
            let _ = connection.await;
            pending::<Infallible>().await
        };
        tokio::select! {
            biased;
            done = exchange => done,
            never = connection => match never {},
        }
    }
}

async fn within<T>(
    limit: Duration,
    what: impl Future<Output = Result<T, AgentError>>,
) -> Result<T, AgentError> {
    let done = tokio::time::timeout(limit, what).await;
    done.unwrap_or(Err(AgentError::TimedOut))
}

fn read_result(answer: &[u8], limit: usize) -> Result<ExecResult, AgentError> {
    #[derive(Deserialize)]
    struct Answer<'a> {
        #[serde(borrow)]
        chunks: Vec<Chunk<'a>>,
        exit_code: i64,
    }
    #[derive(Deserialize)]
    struct Chunk<'a> {
        s: Source,
        #[serde(borrow)]
        d: Cow<'a, str>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Source {
        Out,
        Err,
    }

    let answer: Answer = serde_json::from_slice(answer).map_err(|_| AgentError::Broken)?;
    let mut result = ExecResult {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_code: answer.exit_code,
    };
    for Chunk { s, d } in answer.chunks {
        let stream = match s {
            Source::Out => &mut result.stdout,
            Source::Err => &mut result.stderr,
        };
        STANDARD
            .decode_vec(d.as_bytes(), stream)
            .map_err(|_| AgentError::Broken)?;
        if result.stdout.len() + result.stderr.len() > limit {
            return Err(AgentError::TooMuchOutput);
        }
    }
    Ok(result)
}

/// Which of the system's own addresses something is reached at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loopback {
    /// 127.0.0.1
    V4,
    /// `::1`
    V6,
}

/// Copies between its input and output and what listens there. The end of its
/// input ends it, also if the other side goes on, and so does `longest`.
fn relay(port: u16, longest: Duration) -> ExecSpec {
    let to = format!("TCP6:[::1]:{port},connect-timeout=10");
    // 0 would be for ever.
    let seconds = longest.as_secs().max(1).to_string();
    let command = ["timeout", "-k", "5", &seconds, "socat", "-", &to];
    ExecSpec {
        cmd: command.map(String::from).to_vec(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    }
}

/// A connection to a program on a system. Dropped, it is closed.
pub struct Channel {
    socket: WebSocketStream<Stream>,
    /// Whether it goes through [`relay`].
    is_relayed: bool,
}

/// How a [`Channel`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelEnd {
    /// The program was not reached: what was sent reached nobody.
    Unreached,
    /// It was closed, by whichever side.
    Closed,
    /// The way to the program broke off. It may have had more to say.
    BrokenOff,
}

impl Channel {
    /// Copies between the program and `pipe` until one of them ends.
    pub async fn join(self, pipe: DuplexStream) -> ChannelEnd {
        let (mut sink, mut stream) = self.socket.split();
        let (mut given, mut taken) = split(pipe);
        let sending = async {
            let mut piece = vec![0; 16 * 1024];
            while let Ok(count @ 1..) = given.read(&mut piece).await {
                let message = Message::Binary(Bytes::copy_from_slice(&piece[..count]));
                if sink.send(message).await.is_err() {
                    // What came last says why.
                    return pending().await;
                }
            }
        };
        let receiving = async {
            // Of a relay that is only known once it says that it could not
            // connect. If it ends in another way, the program may have hung up.
            let mut is_reached = false;
            let mut is_refused = false;
            loop {
                tokio::task::coop::consume_budget().await;
                let data = match (stream.next().await, self.is_relayed) {
                    (Some(Ok(Message::Binary(data))), false) => data,
                    (Some(Ok(Message::Binary(mut data))), true) => match data.first() {
                        Some(1) => data.split_off(1),
                        // What `socat` complains about, by the call that failed.
                        _ => {
                            is_refused |= data.windows(8).any(|part| part == b"connect(");
                            continue;
                        }
                    },
                    // The agent could not connect, or the relay has ended. If it
                    // had connected, that is no error, whatever came then.
                    (Some(Ok(Message::Text(text))), _) => match serde_json::from_str(&text) {
                        Ok(Control::Error) if !is_reached => return ChannelEnd::Unreached,
                        // `timeout` ends with the others if there is no `socat`.
                        Ok(Control::Exit { code }) if !is_reached => {
                            let is_unreached = matches!(code, 125..=127) || is_refused && code != 0;
                            return match is_unreached {
                                true => ChannelEnd::Unreached,
                                false => ChannelEnd::Closed,
                            };
                        }
                        Ok(Control::Error | Control::Exit { .. }) => return ChannelEnd::Closed,
                        _ => continue,
                    },
                    (Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))), _) => {
                        continue
                    }
                    (Some(Ok(Message::Close(_))), _) => return ChannelEnd::Closed,
                    // The agent always says so when a program has hung up.
                    (Some(Err(_)) | None, _) => return ChannelEnd::BrokenOff,
                };
                is_reached |= !data.is_empty();
                if taken.write_all(&data).await.is_err() {
                    return ChannelEnd::Closed;
                }
            }
        };
        tokio::select! {
            () = sending => ChannelEnd::Closed,
            end = receiving => end,
        }
    }
}

/// A command that runs on a terminal. If both ends are dropped, the agent hangs
/// up on it.
pub struct Attached {
    pub id: ExecId,
    pub input: TerminalInput,
    pub output: TerminalOutput,
}

/// A command without a terminal: see [`AgentClient::pipe_in`]. What it is given is nothing
/// that somebody types.
pub struct Piped(WebSocketStream<Stream>);

impl Piped {
    pub async fn send(&mut self, input: Bytes) -> Result<(), AgentError> {
        let sent = self.0.send(Message::Binary(input)).await;
        sent.map_err(|_| AgentError::Broken)
    }

    /// Waits for more of what it prints. While nobody asks, the system is held up. If this is
    /// dropped before it is done, nothing is lost.
    pub async fn next(&mut self) -> Result<Output, AgentError> {
        next_output(&mut self.0).await
    }

    /// Both ends by themselves, for a command whose input can wait while it prints. The input
    /// ends once both are dropped.
    pub fn split(self) -> (PipedInput, PipedOutput) {
        let (input, output) = self.0.split();
        (PipedInput(input), PipedOutput(output))
    }
}

pub struct PipedInput(SplitSink<WebSocketStream<Stream>, Message>);

impl PipedInput {
    /// Waits as long as the system takes nothing. If this is dropped before it is done, the
    /// next one goes on with what is left.
    pub async fn send(&mut self, input: Bytes) -> Result<(), AgentError> {
        let sent = self.0.send(Message::Binary(input)).await;
        sent.map_err(|_| AgentError::Broken)
    }
}

pub struct PipedOutput(SplitStream<WebSocketStream<Stream>>);

impl PipedOutput {
    /// [`Piped::next`]
    pub async fn next(&mut self) -> Result<Output, AgentError> {
        next_output(&mut self.0).await
    }
}

pub struct TerminalInput(SplitSink<WebSocketStream<Stream>, Message>, Typed);

impl TerminalInput {
    /// Types something. Waits as long as the system takes nothing.
    pub async fn send(&mut self, mut typed: Bytes) -> Result<(), AgentError> {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        while !typed.is_empty() {
            let piece = typed.split_to(typed.len().min(MAX_PIECE));
            let sent = self.0.send(Message::Binary(piece)).await;
            sent.map_err(|_| AgentError::Broken)?;
        }
        Ok(())
    }
}

/// What a terminal shows.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    Data(Bytes),
    /// The command ended with this code. Nothing comes after.
    Ended(i64),
}

pub struct TerminalOutput(SplitStream<WebSocketStream<Stream>>);

impl TerminalOutput {
    /// Waits for more. While nobody asks, the system is held up.
    pub async fn next(&mut self) -> Result<Output, AgentError> {
        next_output(&mut self.0).await
    }
}

/// A message of a terminal.
enum Said {
    Started(String),
    Failed,
    Output(Bytes),
    Exit(i64),
    /// Nothing this program knows.
    Other,
}

/// What the agent itself says, in a text message.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Control {
    Started { exec_id: String },
    Error,
    Exit { code: i64 },
}

/// The next message, or `None` if there is none any more.
async fn next<S>(socket: &mut S) -> Option<Said>
where
    S: futures_util::Stream<Item = Result<Message, tungstenite::Error>> + Unpin,
{
    // An agent that sends without a pause must not keep the thread.
    tokio::task::coop::consume_budget().await;
    Some(match socket.next().await?.ok()? {
        // On a terminal there is only channel 1.
        Message::Binary(mut data) if data.first() == Some(&1) && data.len() > 1 => {
            Said::Output(data.split_off(1))
        }
        Message::Text(text) => match serde_json::from_str(&text) {
            Ok(Control::Started { exec_id }) => Said::Started(exec_id),
            Ok(Control::Error) => Said::Failed,
            Ok(Control::Exit { code }) => Said::Exit(code),
            Err(_) => Said::Other,
        },
        Message::Close(_) => return None,
        _ => Said::Other,
    })
}

async fn next_output<S>(socket: &mut S) -> Result<Output, AgentError>
where
    S: futures_util::Stream<Item = Result<Message, tungstenite::Error>> + Unpin,
{
    loop {
        match next(socket).await.ok_or(AgentError::Broken)? {
            Said::Output(data) => return Ok(Output::Data(data)),
            Said::Exit(code) => return Ok(Output::Ended(code)),
            Said::Failed => return Err(AgentError::Broken),
            // Also what a command without a terminal complains about, which comes on channel 2.
            Said::Started(_) | Said::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_time_may_change_is_out_of_reach() {
        use AgentError::*;
        for (error, is) in [
            (NotConnected, true),
            (Starting, true),
            (Absent, false),
            (Busy, true),
            (Full, true),
            (TimedOut, false),
            (TooMuchOutput, false),
            (Refused(500), false),
            (OldTokens, false),
            (OldKeys, false),
            (OldHosts, false),
            (NoSettings(""), false),
            (NotStarted, false),
            (Shut(crate::updates::door::Shut::Start), true),
            (Broken, false),
        ] {
            assert_eq!(error.is_out_of_reach(), is, "{error:?}");
        }
    }

    /// By which the page knows whether to wait.
    #[test]
    fn a_start_and_its_end_have_codes() {
        for (error, code) in [
            (AgentError::Starting, Some("starting")),
            (AgentError::Absent, Some("absent")),
            (AgentError::Shut(Shut::Update), Some("shut")),
            (AgentError::NotConnected, None),
            (AgentError::Broken, None),
        ] {
            assert_eq!(ApiError::from(error).code(), code, "{error:?}");
        }
    }
}
