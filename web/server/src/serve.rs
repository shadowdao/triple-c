//! Running the server, stopping it, and asking whether one is up.
//!
//! Anybody can connect, and each connection takes memory and may be slow. So
//! there are only so many, of which one address can have only some: see
//! [`Limits`].

use std::any::Any;
use std::future::{ready, Future};
use std::io::{self, ErrorKind, IoSlice};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use axum::Router;
use futures_util::future::Either;
use futures_util::{FutureExt, TryFutureExt};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use ipnet::IpNet;
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Interest, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::client_address;
use crate::error::ApiError;
use crate::files::DownloadRoom;
use crate::hub::PortRequestRoom;
use crate::memory::{
    Each, FullLog, Minutely, HTTP_BUFFER, MORE_FROM_HERE, MOST_PLAIN, MOST_PLAIN_PER_ADDRESS,
    SOCKET_BUFFER,
};

/// How long a connection may go on, unless it is a WebSocket or one that lasts: see
/// [`Place::lasts`]. What is asked last
/// has as long again. Twice as long as any answer takes.
const LONGEST: Duration = Duration::from_secs(120);
/// What a connection is told for which there is no room, before anything is read
/// from it.
const NO_ROOM: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\n\
    Content-Type: application/json\r\nContent-Length: 48\r\nConnection: close\r\n\r\n\
    {\"error\":\"the service is full; try again later\"}";

/// How long the other side of a WebSocket has to close it too.
const CLOSING: Duration = Duration::from_secs(10);
/// How long whoever has an answer waiting may take nothing of it.
const UNREAD: Duration = Duration::from_secs(60);
/// After how long a silence the kernel asks whether the other side is still there, and how
/// often. Whoever has vanished without a word is so gone after [`Limits::unread`], also on
/// a connection that lasts.
const SILENT: Duration = Duration::from_secs(30);
const ASKS: Duration = Duration::from_secs(10);
/// How often it is looked whether the client of a connection that lasts has closed it.
const LOOKS: Duration = Duration::from_secs(1);
/// So much of an answer is nothing to wait for: the kernel sends it by itself.
const LITTLE: usize = 4096;

/// How long [`health`] waits.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);

/// The other end of the connection a request arrived on, which [`serve`] puts
/// in each request's extensions.
#[derive(Debug, Clone, Copy)]
pub struct Peer(pub SocketAddr);

/// What a client may do. The numbers of connections are in [`crate::memory`],
/// and count those that have not become anything else: see [`Place`].
#[derive(Clone)]
pub struct Limits {
    /// How long it has to send the headers of a request, counted from the start
    /// of the connection or from the answer to the request before.
    pub header_timeout: Duration,
    /// See [`LONGEST`].
    pub longest: Duration,
    /// How long it may take nothing of an answer that waits for it.
    pub unread: Duration,
    /// How long it has to close a WebSocket too.
    pub closing: Duration,
    /// The proxies. Their connections are those of many clients, and only the
    /// headers say of whom.
    pub trusted: Vec<IpNet>,
    /// Where it is noted that there is no room.
    pub full: FullLog,
    /// Whether a request may go past the most that one address can have. It is asked for
    /// each request that would, so it must be quick, and it gives no right to anything.
    pub known: Option<Known>,
}

/// See [`Limits::known`].
pub type Known = Arc<dyn Fn(&Request<Incoming>) -> bool + Send + Sync>;

impl From<Duration> for Limits {
    fn from(header_timeout: Duration) -> Limits {
        Limits {
            header_timeout,
            longest: LONGEST,
            unread: UNREAD,
            closing: CLOSING,
            trusted: Vec::new(),
            full: FullLog::default(),
            known: None,
        }
    }
}

/// What a connection counts as, until its socket is closed. Each request has it
/// in its extensions.
///
/// It belongs to the socket: whoever has it can change what the connection
/// counts as, and cannot give that back before the socket is closed.
#[derive(Clone, Default)]
pub struct Place(Arc<Mutex<Held>>);

/// Room for a connection that may last. There are only so many of each.
pub trait Lasting: Any + Send {}
impl Lasting for PortRequestRoom {}
impl Lasting for DownloadRoom {}

/// Whatever is given back when it is dropped.
type Room = Box<dyn Any + Send>;

#[derive(Default)]
struct Held {
    /// The connection's place among all of [`MOST_PLAIN`].
    of_all: Option<OwnedSemaphorePermit>,
    /// And among those of its client.
    of_client: Option<OwnedSemaphorePermit>,
    rooms: Vec<Room>,
    /// The connection's socket, which this does not keep open.
    stream: Weak<TcpStream>,
    is_websocket: bool,
    is_lasting: bool,
    is_in_a_hurry: bool,
}

impl Place {
    fn new(of_all: OwnedSemaphorePermit, of_client: Option<OwnedSemaphorePermit>) -> Place {
        Place(Arc::new(Mutex::new(Held {
            of_all: Some(of_all),
            of_client,
            ..Held::default()
        })))
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The connection counts as `room` too.
    pub fn keep(&self, room: impl Any + Send) {
        self.held().rooms.push(Box::new(room));
    }

    /// The connection counts as `room` from now on, and as nothing else.
    pub fn becomes(&self, room: impl Any + Send) {
        let mut held = self.held();
        (held.of_all, held.of_client) = (None, None);
        held.rooms = vec![Box::new(room)];
    }

    /// The connection counts as `room` from now on, and as nothing else, and may go on as
    /// long as its handler wants. Its request is the last on it, or one that is for the
    /// service itself could go on as long.
    ///
    /// Only what is passed on to a port and a download have such a room, so no other route of
    /// the service can make its connection last.
    ///
    /// Call it as soon as there is the room: [`LONGEST`] counts from the start of the
    /// connection, so on one that is used again a request has only that long for certain.
    pub fn lasts(&self, room: impl Lasting) {
        self.becomes(room);
        self.held().is_lasting = true;
    }

    /// Returns once the client of a connection that lasts has closed it.
    ///
    /// Whoever reads from the connection sees that too, but only after all that came
    /// before. hyper reads nothing while something of the client waits: a second request,
    /// or a body that nobody takes. A place would then be taken by nobody for as long as the
    /// answer is silent.
    pub(crate) async fn has_gone(&self) {
        loop {
            tokio::time::sleep(LOOKS).await;
            let stream = match &*self.held() {
                held if held.is_lasting => held.stream.upgrade(),
                _ => continue,
            };
            let Some(stream) = stream else {
                return;
            };
            // What the kernel has said of it so far.
            let state = stream.ready(Interest::READABLE).now_or_never();
            if state.is_some_and(|state| state.is_ok_and(|state| state.is_read_closed())) {
                return;
            }
        }
    }

    /// There is no time to close the connection well: once it is dropped, what
    /// the other side has not taken yet is lost.
    pub(crate) fn hurry(&self) {
        self.held().is_in_a_hurry = true;
    }

    /// The socket is closed.
    fn give_back(&self) {
        let held = std::mem::take(&mut *self.held());
        drop(held);
    }
}

/// A client's connection with its [`Place`].
///
/// When a socket is closed, the kernel keeps what the other side has not taken
/// yet, and a proxy may keep its connection for as long as the client has not
/// closed its own. Nothing would count either. So this is dropped in two parts:
/// the service first waits for the other side to close too, and then breaks the
/// connection off.
struct Socket {
    /// There until this is dropped.
    stream: Option<Arc<TcpStream>>,
    place: Place,
    written: usize,
    /// See [`Limits`].
    unread: Duration,
    closing: Duration,
}

impl Socket {
    /// Only this and the last [`close`] keep it open.
    fn stream(&self) -> &TcpStream {
        let stream = self.stream.as_deref();
        stream.expect("it is there until the socket is dropped")
    }

    fn poll_send(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        send: impl Fn(&TcpStream) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        let socket = self.get_mut();
        loop {
            ready!(socket.stream().poll_write_ready(cx))?;
            match send(socket.stream()) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                done => {
                    let count = done?;
                    socket.written = socket.written.saturating_add(count);
                    return Poll::Ready(Ok(count));
                }
            }
        }
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buffer.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            ready!(self.stream().poll_read_ready(cx))?;
            match self.stream().try_read_buf(buffer) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                done => return Poll::Ready(done.map(drop)),
            }
        }
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, |stream| stream.try_write(data))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, |stream| stream.try_write_vectored(data))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The kernel has all of it.
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(say_no_more(self.stream()))
    }
}

/// Tells the other side that nothing more comes.
fn say_no_more(stream: &TcpStream) -> io::Result<()> {
    match SockRef::from(stream).shutdown(Shutdown::Write) {
        // It has closed too.
        Err(error) if error.kind() == ErrorKind::NotConnected => Ok(()),
        done => done,
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let Some(stream) = self.stream.take() else {
            return;
        };
        let place = self.place.clone();
        let limit = {
            let held = place.held();
            match (held.is_in_a_hurry, held.is_websocket) {
                (true, _) => Some(Duration::ZERO),
                (false, true) => Some(self.closing),
                (false, false) => (self.written > LITTLE).then_some(self.unread),
            }
        };
        match (limit, Handle::try_current()) {
            (Some(Duration::ZERO), _) => break_off(stream, &place),
            (Some(limit), Ok(runtime)) => {
                runtime.spawn(async move {
                    close(stream, &place, limit).await;
                });
            }
            _ => {
                drop(stream);
                place.give_back();
            }
        }
    }
}

/// Closes a socket, once the other side has too or `limit` is over.
async fn close(stream: Arc<TcpStream>, place: &Place, limit: Duration) {
    let closing = async {
        let _ = say_no_more(&stream);
        let mut waste = [0; 1024];
        while stream.readable().await.is_ok() {
            match stream.try_read(&mut waste) {
                Ok(1..) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(limit, closing).await;
    break_off(stream, place);
}

/// Closes a socket, and has the kernel forget at once what is not sent yet. If
/// the other side has closed too, there is nothing left to forget.
fn break_off(stream: Arc<TcpStream>, place: &Place) {
    let _ = SockRef::from(&*stream).set_linger(Some(Duration::ZERO));
    drop(stream);
    place.give_back();
}

struct Door {
    limits: Limits,
    all: Arc<Semaphore>,
    /// For this machine itself, once all others are taken.
    here: Arc<Semaphore>,
    clients: Each<IpAddr>,
    /// Where it is noted that a client has too many.
    crowded: Minutely,
    /// Whether it was said that somebody seems to be a proxy.
    has_warned: AtomicBool,
}

impl Door {
    fn new(limits: Limits) -> Door {
        Door {
            limits,
            all: Arc::new(Semaphore::new(MOST_PLAIN)),
            here: Arc::new(Semaphore::new(MORE_FROM_HERE)),
            clients: Each::new(MOST_PLAIN_PER_ADDRESS),
            crowded: Minutely::default(),
            has_warned: AtomicBool::new(false),
        }
    }

    /// The place of a new connection, if there is one. The client's own comes
    /// first, so that whoever has too many takes nothing from the others.
    fn enter(&self, peer: IpAddr) -> Option<Place> {
        let is_proxy = client_address::is_trusted(peer, &self.limits.trusted);
        let is_here = peer.to_canonical().is_loopback();
        let of_client = match is_proxy || is_here {
            true => None,
            false => Some(self.client(peer)?),
        };
        let mut of_all = self.all.clone().try_acquire_owned();
        if of_all.is_err() {
            self.limits.full.note("HTTP connections");
            if is_here && !is_proxy {
                of_all = self.here.clone().try_acquire_owned();
            }
        }
        Some(Place::new(of_all.ok()?, of_client))
    }

    fn client(&self, address: IpAddr) -> Option<OwnedSemaphorePermit> {
        let places = self.clients.of(client_address::customer(address));
        let place = places.try_acquire_owned().ok();
        if place.is_none() && self.crowded.may_say() {
            tracing::warn!(
                "{address} already has {MOST_PLAIN_PER_ADDRESS} connections for requests, and is \
                 refused more. If that is your reverse proxy, TCW_TRUSTED_PROXIES must name it"
            );
        }
        place
    }

    /// Says once that somebody who is not trusted speaks for others. Without a
    /// right setting everybody behind a proxy is one client.
    fn look_for_a_proxy(&self, peer: IpAddr, headers: &HeaderMap) {
        if headers.contains_key(client_address::FORWARDED_FOR)
            && !self.has_warned.swap(true, Ordering::Relaxed)
        {
            tracing::warn!(
                "{peer} sends X-Forwarded-For, and TCW_TRUSTED_PROXIES does not name it. If it is \
                 your reverse proxy, add it there: until then all who come through it count as one \
                 client, which can have only {MOST_PLAIN_PER_ADDRESS} connections"
            );
        }
    }

    /// Whether the most that an address can have is not for this request.
    fn is_known(&self, request: &Request<Incoming>) -> bool {
        let known = self.limits.known.as_ref();
        known.is_some_and(|known| known(request))
    }

    /// Whose request it is that came through a proxy. `None` if it is the
    /// proxy's own, as far as anybody can say, or if it does not count: systems
    /// are not kept out for what others at their address do, and `/connect` has
    /// limits of its own.
    fn client_of(&self, peer: IpAddr, request: &Request<Incoming>) -> Option<IpAddr> {
        let trusted = &self.limits.trusted;
        if !client_address::is_trusted(peer, trusted) || request.uri().path() == "/connect" {
            return None;
        }
        let client = client_address::of(peer, request.headers(), trusted);
        (!client_address::is_trusted(client, trusted)).then_some(client)
    }
}

/// Serves `router` until `stop` completes. Then no new connection is taken,
/// `closing` is run, and the running requests have `grace` to finish.
/// WebSockets are not among those: `closing` must end them.
///
/// `limits` can be only how long headers may take, and is then for a service
/// without a proxy. `axum::serve` has no limits, and is otherwise the same.
pub async fn serve(
    mut listener: TcpListener,
    router: Router,
    stop: impl Future<Output = ()>,
    closing: impl Future<Output = ()>,
    limits: impl Into<Limits>,
    grace: Duration,
) {
    let door = Arc::new(Door::new(limits.into()));
    let mut stop = pin!(stop);
    let (stopping, _) = watch::channel(());
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            // axum's, which waits and tries again after an error.
            (stream, peer) = Listener::accept(&mut listener) => {
                let Some(place) = door.enter(peer.ip()) else {
                    // It has room for this, or nobody is told. Whoever is not
                    // served must not be waited for.
                    let _ = stream.try_write(NO_ROOM);
                    continue;
                };
                let (router, stopping) = (router.clone(), stopping.subscribe());
                connections.spawn(connection(
                    stream, Peer(peer), router, door.clone(), place, stopping,
                ));
            }
            // Those that have ended need no more memory.
            Some(_) = connections.join_next() => {}
            () = &mut stop => break,
        }
    }
    drop(listener);
    drop(stopping);
    closing.await;
    let finished = async { while connections.join_next().await.is_some() {} };
    let _ = tokio::time::timeout(grace, finished).await;
}

/// Serves one connection. When `stopping` closes, or it has gone on for too
/// long, it ends after the request that is running, however long that takes if it lasts:
/// see [`Place::lasts`]. This returns once it is
/// over or a WebSocket. Its socket has `place` for as long as it is there.
async fn connection(
    stream: TcpStream,
    Peer(peer): Peer,
    router: Router,
    door: Arc<Door>,
    place: Place,
    mut stopping: watch::Receiver<()>,
) {
    // What is typed in a terminal goes out at once. An error matters to nobody.
    let _ = stream.set_nodelay(true);
    // The kernel would otherwise hold megabytes for a client that stops reading.
    // Not set on the listener: those who connect before that would be missed.
    let socket = SockRef::from(&stream);
    let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
    let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
    // Whoever takes nothing of what waits for them is gone after this, also when
    // the socket is closed. Only the kernel can tell that from a slow link.
    #[cfg(target_os = "linux")]
    let _ = socket.set_tcp_user_timeout(Some(door.limits.unread));
    let alive = TcpKeepalive::new().with_time(SILENT).with_interval(ASKS);
    let _ = socket.set_tcp_keepalive(&alive);
    let Limits {
        header_timeout,
        longest,
        unread,
        closing,
        ..
    } = door.limits;
    let router = TowerToHyperService::new(router);
    let stream = Arc::new(stream);
    place.held().stream = Arc::downgrade(&stream);
    let socket = Socket {
        stream: Some(stream),
        place: place.clone(),
        written: 0,
        unread,
        closing,
    };
    let of_requests = place.clone();
    // Whose place it has is kept beyond the answer, which the client may not
    // have read yet, to the next request.
    let service = service_fn(move |mut request: Request<Incoming>| {
        if of_requests.held().is_lasting {
            // Its last request was told so.
            let refusal = close_after(ApiError::Forbidden.into_response());
            return Either::Left(ready(Ok::<Response, _>(refusal)));
        }
        let is_known = door.is_known(&request);
        if client_address::is_trusted(peer.ip(), &door.limits.trusted) {
            // First, or it could be in its own way.
            of_requests.held().of_client = None;
            let client = door.client_of(peer.ip(), &request);
            if let Some(client) = client.filter(|_| !is_known) {
                let Some(of_client) = door.client(client) else {
                    let refusal = ApiError::TooMany(Duration::from_secs(1));
                    return Either::Left(ready(Ok::<Response, _>(refusal.into_response())));
                };
                of_requests.held().of_client = Some(of_client);
            }
        } else {
            door.look_for_a_proxy(peer.ip(), request.headers());
            if is_known {
                of_requests.held().of_client = None;
            }
        }
        request.extensions_mut().insert(Peer(peer));
        request.extensions_mut().insert(of_requests.clone());
        let (answer, of_requests) = (router.call(request), of_requests.clone());
        Either::Right(answer.map_ok(move |answer| {
            let mut held = of_requests.held();
            // Now, since its handler may drop the socket at any moment.
            if answer.status() == StatusCode::SWITCHING_PROTOCOLS {
                held.is_websocket = true;
                return answer;
            }
            // One that is known counts for no address, so it must not stay either.
            match held.is_lasting || is_known {
                true => close_after(answer),
                false => answer,
            }
        }))
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .max_buf_size(HTTP_BUFFER)
        .serve_connection(TokioIo::new(socket), service)
        .with_upgrades();
    let to_its_end = async {
        let mut connection = pin!(connection);
        // An error is the client's doing, and there is nobody to tell.
        tokio::select! {
            _ = &mut connection => return,
            _ = stopping.changed() => {}
            () = tokio::time::sleep(longest) => {}
        }
        connection.as_mut().graceful_shutdown();
        let rest = tokio::time::timeout(longest, connection.as_mut()).await;
        if rest.is_err() && place.held().is_lasting {
            // When the service stops, `serve` drops it after the grace.
            let _ = connection.await;
        }
    };
    tokio::select! {
        () = to_its_end => {}
        () = place.has_gone() => {}
    }
}

/// Tells the client, and hyper, that this was the last request on the connection.
fn close_after(mut answer: Response) -> Response {
    let close = HeaderValue::from_static("close");
    answer.headers_mut().insert(header::CONNECTION, close);
    answer
}

/// Completes on SIGTERM or SIGINT. The handlers are in place as soon as this
/// returns, not only once it is awaited.
#[cfg(unix)]
pub fn stop_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{signal, SignalKind};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

/// Completes on Ctrl+C.
#[cfg(not(unix))]
pub fn stop_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}

/// Whether the service that listens on `listen` answers its health check.
pub async fn health(listen: SocketAddr) -> Result<(), String> {
    let mut address = listen;
    if address.ip().is_unspecified() {
        address.set_ip(match address.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    let status = tokio::time::timeout(HEALTH_TIMEOUT, status_line(address))
        .await
        .map_err(|_| format!("{address} did not answer in time"))?
        .map_err(|e| format!("cannot ask {address}: {e}"))?;
    match status.starts_with("HTTP/1.1 200 ") {
        true => Ok(()),
        false => Err(format!("{address} answered {status:?}")),
    }
}

/// The first line of the answer to `GET /healthz`.
async fn status_line(address: SocketAddr) -> io::Result<String> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    stream.take(1024).read_to_end(&mut answer).await?;
    let line = answer
        .split(|byte| *byte == b'\r')
        .next()
        .unwrap_or_default();
    Ok(String::from_utf8_lossy(line).into_owned())
}
