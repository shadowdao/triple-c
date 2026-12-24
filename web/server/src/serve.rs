//! Running the server, stopping it, and asking whether one is up.
//!
//! Anybody can connect, and each connection takes memory and may be slow. So
//! there are only so many, of which one address can have only some: see
//! [`Limits`].

use std::future::{ready, Future};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::Request;
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use axum::Router;
use futures_util::future::Either;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use ipnet::IpNet;
use socket2::SockRef;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::client_address;
use crate::error::ApiError;
use crate::memory::{
    Each, FullLog, HTTP_BUFFER, MORE_FROM_HERE, MOST_PLAIN, MOST_PLAIN_PER_ADDRESS, SOCKET_BUFFER,
};

/// How long a connection may go on, unless it is a WebSocket. What is asked last
/// has as long again. Twice as long as any answer takes.
const LONGEST: Duration = Duration::from_secs(120);
/// What a connection is told for which there is no room, before anything is read
/// from it.
const NO_ROOM: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\n\
    Content-Type: application/json\r\nContent-Length: 48\r\nConnection: close\r\n\r\n\
    {\"error\":\"the service is full; try again later\"}";

/// How long [`health`] waits.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);

/// The other end of the connection a request arrived on, which [`serve`] puts
/// in each request's extensions.
#[derive(Debug, Clone, Copy)]
pub struct Peer(pub SocketAddr);

/// What a client may do. The numbers of connections are in [`crate::memory`],
/// and count those that are no WebSocket, or whose WebSocket still has its
/// [`Place`].
#[derive(Clone)]
pub struct Limits {
    /// How long it has to send the headers of a request, counted from the start
    /// of the connection or from the answer to the request before.
    pub header_timeout: Duration,
    /// See [`LONGEST`].
    pub longest: Duration,
    /// The proxies. Their connections are those of many clients, and only the
    /// headers say of whom.
    pub trusted: Vec<IpNet>,
    /// Where it is noted that there is no room.
    pub full: FullLog,
}

impl From<Duration> for Limits {
    fn from(header_timeout: Duration) -> Limits {
        Limits {
            header_timeout,
            longest: LONGEST,
            trusted: Vec::new(),
            full: FullLog::default(),
        }
    }
}

/// The place of a connection among all, and among those of its client. Each
/// request has it in its extensions. A WebSocket keeps it until it is counted
/// elsewhere.
#[derive(Clone)]
pub struct Place {
    _of_all: Arc<OwnedSemaphorePermit>,
    _of_client: Option<Arc<OwnedSemaphorePermit>>,
}

struct Door {
    limits: Limits,
    all: Arc<Semaphore>,
    /// For this machine itself, once all others are taken.
    here: Arc<Semaphore>,
    clients: Each<IpAddr>,
}

impl Door {
    fn new(limits: Limits) -> Door {
        Door {
            limits,
            all: Arc::new(Semaphore::new(MOST_PLAIN)),
            here: Arc::new(Semaphore::new(MORE_FROM_HERE)),
            clients: Each::new(MOST_PLAIN_PER_ADDRESS),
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
        Some(Place {
            _of_all: Arc::new(of_all.ok()?),
            _of_client: of_client,
        })
    }

    fn client(&self, address: IpAddr) -> Option<Arc<OwnedSemaphorePermit>> {
        let places = self.clients.of(client_address::network(address));
        places.try_acquire_owned().ok().map(Arc::new)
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
/// long, it ends after the request that is running. This returns once it is
/// over or a WebSocket, and gives up `place` then.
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
    let Limits {
        header_timeout,
        longest,
        ..
    } = door.limits;
    let router = TowerToHyperService::new(router);
    // Whose place it has is kept beyond the answer, which the client may not
    // have read yet, to the next request.
    let current = Mutex::new(place);
    let service = service_fn(move |mut request: Request<Incoming>| {
        let place = {
            let mut place = current.lock().unwrap_or_else(PoisonError::into_inner);
            if client_address::is_trusted(peer.ip(), &door.limits.trusted) {
                // First, or it could be in its own way.
                place._of_client = None;
                if let Some(client) = door.client_of(peer.ip(), &request) {
                    place._of_client = door.client(client);
                    if place._of_client.is_none() {
                        let refusal = ApiError::TooMany(Duration::from_secs(1));
                        return Either::Left(ready(Ok::<Response, _>(refusal.into_response())));
                    }
                }
            }
            place.clone()
        };
        request.extensions_mut().insert(Peer(peer));
        request.extensions_mut().insert(place);
        Either::Right(router.call(request))
    });
    let mut connection = pin!(http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .max_buf_size(HTTP_BUFFER)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades());
    // An error is the client's doing, and there is nobody to tell.
    tokio::select! {
        _ = &mut connection => return,
        _ = stopping.changed() => {}
        () = tokio::time::sleep(longest) => {}
    }
    connection.as_mut().graceful_shutdown();
    let _ = tokio::time::timeout(longest, connection).await;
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
