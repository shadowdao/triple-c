//! Running the server, stopping it, and asking whether one is up.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::pin;
use std::time::Duration;

use axum::http::Request;
use axum::serve::Listener;
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use socket2::SockRef;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::memory::SOCKET_BUFFER;

/// The most of an answer that waits to be sent, and how much of a request may be
/// there before more is read: twice as much at most, also of headers.
const HTTP_BUFFER: usize = 64 * 1024;

/// How long [`health`] waits.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);

/// The other end of the connection a request arrived on, which [`serve`] puts
/// in each request's extensions.
#[derive(Debug, Clone, Copy)]
pub struct Peer(pub SocketAddr);

/// Serves `router` until `stop` completes. Then no new connection is taken,
/// `closing` is run, and the running requests have `grace` to finish.
/// WebSockets are not among those: `closing` must end them.
///
/// A connection is closed if the headers of a request have not arrived within
/// `header_timeout`, counted from its start or from the answer to the request
/// before. `axum::serve` has no such limit, and is otherwise the same.
pub async fn serve(
    mut listener: TcpListener,
    router: Router,
    stop: impl Future<Output = ()>,
    closing: impl Future<Output = ()>,
    header_timeout: Duration,
    grace: Duration,
) {
    let mut stop = pin!(stop);
    let (stopping, _) = watch::channel(());
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            // axum's, which waits and tries again after an error.
            (stream, peer) = Listener::accept(&mut listener) => {
                let (router, stopping) = (router.clone(), stopping.subscribe());
                connections.spawn(connection(stream, Peer(peer), router, header_timeout, stopping));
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

/// Serves one connection. When `stopping` closes, it ends after the request
/// that is running.
async fn connection(
    stream: TcpStream,
    peer: Peer,
    router: Router,
    header_timeout: Duration,
    mut stopping: watch::Receiver<()>,
) {
    // What is typed in a terminal goes out at once. An error matters to nobody.
    let _ = stream.set_nodelay(true);
    // The kernel would otherwise hold megabytes for a client that stops reading.
    // Not set on the listener: those who connect before that would be missed.
    let socket = SockRef::from(&stream);
    let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
    let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
    let router = TowerToHyperService::new(router);
    let service = service_fn(move |mut request: Request<Incoming>| {
        request.extensions_mut().insert(peer);
        router.call(request)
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
    }
    connection.as_mut().graceful_shutdown();
    let _ = connection.await;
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
