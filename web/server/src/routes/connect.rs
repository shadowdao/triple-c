//! Where the connectors of systems call in.

use std::convert::Infallible;
use std::future::{ready, Future};
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::response::Response;
use bytes::Bytes;
use chrono::Utc;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::Deserialize;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;
use triple_c_mux::{Hello, MessageIo, Welcome, MAX_MESSAGE, VERSION};

use super::limit::ConnectLimit;
use crate::agent::AgentToken;
use crate::error::ApiError;
use crate::hub::Registration;
use crate::serve::Place;
use crate::systems::{self, Caller, CredentialKey, Presented};
use crate::updates::door;
use crate::AppState;

/// An attempt to connect that was let in. It has a place until it is dropped.
struct Attempt {
    limit: Arc<ConnectLimit>,
    refused: Arc<AtomicU64>,
    address: Option<IpAddr>,
    credential: Option<CredentialKey>,
    _place: OwnedSemaphorePermit,
}

impl Attempt {
    /// Counts it as a failure of its address, and only then gives up its place.
    fn fail(self) {
        tracing::debug!("connection refused: the credential is not good");
        self.limit
            .failed(self.address, self.credential, Instant::now());
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// What `finding` finds out about it. It fails if that is nothing, and only
    /// then: an error or a panic is the service's own fault.
    ///
    /// `finding` runs in a task of its own, which goes on if the client hangs
    /// up. Otherwise hanging up early would hide a failure, or make a good
    /// machine fail.
    async fn judge<T: Send + 'static>(
        self,
        finding: impl Future<Output = anyhow::Result<Option<T>>> + Send + 'static,
    ) -> Result<T, ApiError> {
        let judged = tokio::spawn(async move {
            let found = finding.await;
            match (&found, self.credential) {
                (Ok(None), _) => self.fail(),
                (Ok(Some(_)), Some(key)) => self.limit.is_good(key, Instant::now()),
                _ => {}
            }
            found
        });
        let found = judged.await.context("an attempt to connect broke off")??;
        found.ok_or(ApiError::Unauthenticated)
    }
}

/// Which system a request to an [`crate::auth::Access::Connector`] route comes
/// from, and with what credential. Every refusal is the same, except of what is
/// over the limit.
///
/// What a web page can make a visitor's browser send is refused before the
/// limits and does not count towards them: it would keep out the systems
/// behind the visitor's address. That is anything with an `Origin` or `Cookie`
/// header, or without `Authorization`. So is what is no WebSocket, which must
/// not use up a token.
pub(crate) async fn admit(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    address: Option<IpAddr>,
) -> Result<(Caller, CredentialKey), ApiError> {
    let refuse = |error, reason| {
        tracing::debug!("connection refused: {reason}");
        state.refused_connections.fetch_add(1, Ordering::Relaxed);
        error
    };
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(refuse(ApiError::Unauthenticated, "it is from a browser"));
    }
    if !is_websocket(method, headers) {
        return Err(refuse(ApiError::Unauthenticated, "it is no WebSocket"));
    }
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = authorization.next() else {
        return Err(refuse(ApiError::Unauthenticated, "it has no credential"));
    };

    let presented = match authorization.next() {
        None => first.to_str().ok().and_then(Presented::parse),
        Some(_) => None,
    };
    let credential = presented.as_ref().map(Presented::key);
    let place = state
        .connect_limit
        .admit(address, credential, Instant::now())
        .map_err(|wait| refuse(ApiError::TooMany(wait), "too many attempts"))?;
    let attempt = Attempt {
        limit: state.connect_limit.clone(),
        refused: state.refused_connections.clone(),
        address,
        credential,
        _place: place,
    };
    let (Some(presented), Some(key)) = (presented, credential) else {
        attempt.fail();
        return Err(ApiError::Unauthenticated);
    };
    let pool = state.pool.clone();
    let finding = async move { systems::authenticate(&pool, presented, address, Utc::now()).await };
    Ok((attempt.judge(finding).await?, key))
}

/// Whether a request asks for a WebSocket, as [`WebSocketUpgrade`] sees it.
fn is_websocket(method: &Method, headers: &HeaderMap) -> bool {
    let value = |name| headers.get(name).map_or(&b""[..], HeaderValue::as_bytes);
    let connection = value(header::CONNECTION).to_ascii_lowercase();
    *method == Method::GET
        && connection.windows(7).any(|part| part == b"upgrade")
        && value(header::UPGRADE).eq_ignore_ascii_case(b"websocket")
        && value(header::SEC_WEBSOCKET_VERSION) == b"13"
        && headers.contains_key(header::SEC_WEBSOCKET_KEY)
}

/// Logs, once in every `period`, how many connections were refused in it, if
/// there were any. `count` is [`AppState::refused_connections`]. Never returns.
pub async fn report_refused(count: Arc<AtomicU64>, period: Duration) {
    super::report(count, period, "connections from machines refused").await
}

/// How long the parts of a connection may take.
#[derive(Debug, Clone, Copy)]
pub struct ConnectTiming {
    /// How long a machine has to say hello, and the service to answer that.
    pub hello: Duration,
    /// How long a connection has to close.
    pub goodbye: Duration,
    /// How long it is from one note that the machine was seen to the next.
    pub seen_every: Duration,
    pub mux: triple_c_mux::Timing,
}

impl Default for ConnectTiming {
    fn default() -> ConnectTiming {
        ConnectTiming {
            hello: Duration::from_secs(10),
            goodbye: Duration::from_secs(2),
            seen_every: Duration::from_secs(60),
            mux: triple_c_mux::Timing::default(),
        }
    }
}

/// A close code and its reason. The codes from 4000 on are the service's own.
pub(super) type Close = (u16, &'static str);

/// The machine may call again at once.
pub(super) const STOPPING: Close = (1001, "the service is stopping");
/// Revoked, blocked or replaced. The machine is not told which.
const ENDED: Close = (1000, "");
const BAD_HELLO: Close = (1002, "the hello is not good");
const NO_HELLO: Close = (1002, "no hello in time");
pub(super) const OWN_FAULT: Close = (1011, "internal error");
const FULL: Close = (1013, "too many connections");
const UPDATE: Close = (4001, "update the connector");

/// Keeps a connection to a system, from which on its agent can be reached.
pub async fn connect(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(key): Extension<CredentialKey>,
    place: Option<Extension<Place>>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::Invalid("this is not a WebSocket".into()))?;
    // Others are done with theirs in a moment, also when all systems come back
    // at once.
    let waiting = state.hub.waiting(&caller);
    let waiting = waiting.ok_or(ApiError::TooMany(Duration::from_secs(1)))?;
    let place = place.map(|Extension(place)| place).unwrap_or_default();
    place.keep(waiting);
    let open = state.sockets.token();
    // Room to send one message while another is stuck, and a pong or a close.
    let upgrade = upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(3 * MAX_MESSAGE);
    Ok(upgrade.on_upgrade(async move |socket| {
        keep(state, caller, key, place, socket).await;
        drop(open);
    }))
}

/// Sees a connection through from its first message to its last. It counts as
/// one of requests until the machine has said hello.
async fn keep(
    state: AppState,
    caller: Caller,
    key: CredentialKey,
    place: Place,
    mut socket: WebSocket,
) {
    let hello = tokio::select! {
        biased;
        () = state.stopping.cancelled() => Err(STOPPING),
        first = timeout(state.connect_timing.hello, first_message(&mut socket)) => match first {
            Ok(Some(message)) => read_hello(message),
            // It is gone.
            Ok(None) => return,
            Err(_) => Err(NO_HELLO),
        },
    };
    let token = match hello {
        Ok(token) => token,
        Err(close) => {
            return goodbye(socket, close, state.connect_timing.goodbye, || {
                place.hurry()
            })
            .await
        }
    };
    // Before the hub has it: what it ends is not over until its socket is.
    let Some(room) = state.hub.room(&caller).await else {
        return goodbye(socket, FULL, state.connect_timing.goodbye, || place.hurry()).await;
    };
    place.becomes(room);
    // Shared only with what is dropped before this goes on.
    let socket = Arc::new(Mutex::new(socket));
    let close = tokio::select! {
        biased;
        () = state.stopping.cancelled() => Some(STOPPING),
        close = join(&state, caller, key, token, Link(socket.clone())) => close,
    };
    if close.is_none() {
        // It is lost, and the other side does not close it any more. All of a
        // user's could be lost together, and then each needs the place again.
        return place.hurry();
    }
    if close == Some(ENDED) && !state.hub.has_room(caller.owner) {
        // Another connection needs the place, perhaps the one that ended this.
        return place.hurry();
    }
    if let (Some(close), Some(socket)) = (close, Arc::into_inner(socket)) {
        let socket = socket.into_inner().unwrap_or_else(PoisonError::into_inner);
        goodbye(socket, close, state.connect_timing.goodbye, || {
            place.hurry()
        })
        .await;
    }
}

/// The first message that says something, or `None` if none will come.
async fn first_message(socket: &mut WebSocket) -> Option<Message> {
    loop {
        match socket.recv().await?.ok()? {
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => return None,
            message => return Some(message),
        }
    }
}

fn read_hello(message: Message) -> Result<AgentToken, Close> {
    #[derive(Deserialize)]
    struct AnyVersion {
        version: u32,
    }
    let Message::Text(text) = message else {
        return Err(BAD_HELLO);
    };
    // First, since another version may look different otherwise.
    match serde_json::from_str(&text) {
        Ok(AnyVersion { version }) if version != VERSION => return Err(UPDATE),
        _ => {}
    }
    let hello = Hello::decode(&text).map_err(|_| BAD_HELLO)?;
    AgentToken::new(&hello.agent_token).ok_or(BAD_HELLO)
}

/// Makes the machine's agent reachable for as long as that may be. Returns how
/// to close the connection, or `None` if it is lost.
async fn join(
    state: &AppState,
    caller: Caller,
    key: CredentialKey,
    token: AgentToken,
    link: Link,
) -> Option<Close> {
    // Nothing is sent or received before the driver is polled.
    let binary = |data| ready(io::Result::Ok(Message::Binary(data)));
    let io = MessageIo::new(link.clone().with(binary));
    let (opener, driver) = triple_c_mux::drive_service(io, state.connect_timing.mux);
    let Ok(registration) = state.hub.register(caller, opener, token) else {
        return Some(FULL);
    };
    let used = async {
        let admitted = welcome(state, caller, &registration, link);
        match timeout(state.connect_timing.hello, admitted).await {
            Ok(Ok(())) => {}
            Ok(Err(close)) => return Some(close),
            Err(_) => return Some(OWN_FAULT),
        }
        let system = caller.system.0;
        tracing::debug!("system {system} is connected");
        tokio::select! {
            why = driver => tracing::debug!("system {system} is disconnected: {why}"),
            never = keep_seen(state, caller, key) => match never {},
        }
        None
    };
    tokio::select! {
        biased;
        () = registration.ended() => Some(ENDED),
        close = used => close,
    }
}

/// Lets the machine in, if it still may. What happened to its credential since
/// it was looked at is in the database by now, or else whoever does it finds
/// the connection in the hub.
async fn welcome(
    state: &AppState,
    caller: Caller,
    registration: &Registration,
    mut link: Link,
) -> Result<(), Close> {
    match systems::standing(&state.pool, caller.credential).await {
        Ok(Some(now)) => {
            registration.confirm(now);
            let caller = Caller {
                state: now,
                ..caller
            };
            let Some(seen) = registration.door() else {
                return Err(ENDED);
            };
            match door::at_connection(state, caller).await {
                Ok(leaf) => state.hub.settle(seen, leaf),
                Err(error) => {
                    // It stays closed, and the machine calls again.
                    tracing::error!("cannot let anybody into a system: {error:#}");
                    return Err(OWN_FAULT);
                }
            }
            state.wake_doors.notify_one();
        }
        Ok(None) => return Err(ENDED),
        Err(error) => {
            tracing::error!("cannot let a system connect: {error:#}");
            return Err(OWN_FAULT);
        }
    }
    let welcome = Welcome { version: VERSION };
    let welcome = welcome.encode().map_err(|_| OWN_FAULT)?;
    // If it is lost, the driver will notice.
    let _ = link.send(Message::Text(welcome.into())).await;
    Ok(())
}

/// Notes from time to time that the machine is there. A credential in use is
/// good, so that it is let in again after days without being refused for what
/// others at its address did.
async fn keep_seen(state: &AppState, caller: Caller, key: CredentialKey) -> Infallible {
    loop {
        tokio::time::sleep(state.connect_timing.seen_every).await;
        state.connect_limit.is_good(key, Instant::now());
        if let Err(error) = systems::note_use(&state.pool, caller.credential, Utc::now()).await {
            tracing::warn!("{error:#}");
        }
    }
}

/// Closes a connection, and waits until the other side has too: what it still
/// sends would otherwise make the system discard the close on its way.
/// If it does not in time, `is_late` is called before the socket is dropped.
pub(super) async fn goodbye(
    mut socket: WebSocket,
    (code, reason): Close,
    limit: Duration,
    is_late: impl FnOnce(),
) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let closing = async {
        if socket.send(Message::Close(Some(frame))).await.is_ok() {
            while let Some(Ok(_)) = socket.recv().await {}
        }
    };
    if timeout(limit, closing).await.is_err() {
        is_late();
    }
}

/// A connection as [`MessageIo`] wants it: only binary messages come out.
#[derive(Clone)]
struct Link(Arc<Mutex<WebSocket>>);

impl Link {
    fn socket(&self) -> MutexGuard<'_, WebSocket> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Stream for Link {
    type Item = io::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Many small messages can come out of one read from the network. The
        // timers must run in between.
        let budget = ready!(tokio::task::coop::poll_proceed(cx));
        let message = ready!(self.socket().poll_next_unpin(cx));
        budget.made_progress();
        Poll::Ready(match message {
            Some(Ok(Message::Binary(data))) => Some(Ok(data)),
            // Nothing to read, which is not the end.
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => Some(Ok(Bytes::new())),
            Some(Ok(Message::Text(_))) => {
                let kind = io::ErrorKind::InvalidData;
                Some(Err(io::Error::new(kind, "a text message among the data")))
            }
            Some(Ok(Message::Close(_))) | None => None,
            Some(Err(error)) => Some(Err(io::Error::other(error))),
        })
    }
}

impl Sink<Message> for Link {
    type Error = io::Error;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket().poll_ready_unpin(cx).map_err(io::Error::other)
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> io::Result<()> {
        let sent = self.socket().start_send_unpin(message);
        sent.map_err(io::Error::other)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket().poll_flush_unpin(cx).map_err(io::Error::other)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket().poll_close_unpin(cx).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many failures are counted after an attempt that `finding` judges.
    async fn failures(
        finding: impl Future<Output = anyhow::Result<Option<()>>> + Send + 'static,
    ) -> (Result<(), ApiError>, u64) {
        let limit = Arc::<ConnectLimit>::default();
        let refused = Arc::<AtomicU64>::default();
        let attempt = Attempt {
            limit: limit.clone(),
            refused: refused.clone(),
            address: None,
            credential: None,
            _place: limit.admit(None, None, Instant::now()).unwrap(),
        };
        let judged = attempt.judge(finding).await;
        (judged, refused.load(Ordering::Relaxed))
    }

    #[tokio::test]
    async fn only_a_bad_credential_is_a_failure() {
        let (judged, count) = failures(async { Ok(None) }).await;
        assert!(matches!(judged, Err(ApiError::Unauthenticated)));
        assert_eq!(count, 1);
        let (judged, count) = failures(async { Ok(Some(())) }).await;
        assert!(judged.is_ok());
        assert_eq!(count, 0);
        let (judged, count) = failures(async { anyhow::bail!("no database") }).await;
        assert!(matches!(judged, Err(ApiError::Internal(_))));
        assert_eq!(count, 0);
        let (judged, count) = failures(async { panic!("a panic on purpose") }).await;
        assert!(matches!(judged, Err(ApiError::Internal(_))));
        assert_eq!(count, 0);
    }
}
