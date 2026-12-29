//! A machine inside the test process: a connector, and an agent that does what
//! a test needs. `web/e2e` uses this file too, with the real agent, so it
//! needs nothing else from here.

#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::extract::ws::{Message as AgentMessage, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async, WebSocketStream};
use triple_c_mux::{
    drive_connector, drive_service, Hello, MessageIo, MuxStream, Opener, Timing, VERSION,
};

pub const AGENT_TOKEN: &str = "stand-in-agent-token-0123456789abcdef";

/// Longer than anything takes, unless it hangs, also on a slow and busy machine.
pub const HANGS: Duration = Duration::from_secs(60);

/// Gives up after [`HANGS`].
pub async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(HANGS, what).await.expect("it hangs")
}

/// Waits until `condition` holds.
pub async fn until(mut condition: impl FnMut() -> bool) {
    soon(async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

/// What is done with each stream the service opens.
pub type Agent = Arc<dyn Fn(MuxStream) + Send + Sync>;

/// An agent that treats each stream as `serve` does.
pub fn agent<F>(serve: impl Fn(MuxStream) -> F + Send + Sync + 'static) -> Agent
where
    F: Future<Output = ()> + Send + 'static,
{
    Arc::new(move |stream| {
        tokio::spawn(serve(stream));
    })
}

/// A well-behaved agent, which gives `name` as its version. `exec` prints the
/// command. A terminal repeats what is typed; at `exit` it ends with code 3.
pub fn stand_in(name: &str) -> Agent {
    serving(stand_in_router(name))
}

pub fn stand_in_router(name: &str) -> Router {
    let name = name.to_owned();
    Router::new()
        .route(
            "/v1/health",
            get(async move || Json(json!({ "agent": "stand-in", "version": name, "protocol": 1 }))),
        )
        .route(
            "/v1/exec",
            post(async |Json(spec): Json<Value>| {
                let out = STANDARD.encode(spec["cmd"].to_string());
                Json(json!({ "chunks": [{ "s": "out", "d": out }], "exit_code": 0 }))
            }),
        )
        .route("/v1/attach", get(terminal))
        .route("/v1/tunnel", get(tunnel))
        .layer(middleware::from_fn_with_state(AGENT_TOKEN, bearer))
}

/// An agent that is this router.
pub fn serving(router: Router) -> Agent {
    agent(move |stream| {
        let service = TowerToHyperService::new(router.clone());
        async move {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
        }
    })
}

async fn bearer(State(token): State<&'static str>, request: Request, next: Next) -> Response {
    let expected = format!("Bearer {token}");
    match request.headers().get(header::AUTHORIZATION) {
        Some(value) if value.as_bytes() == expected.as_bytes() => next.run(request).await,
        _ => StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// What listens on every port repeats what it gets.
async fn tunnel(upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async |mut socket| {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, AgentMessage::Binary(_)) && socket.send(message).await.is_err() {
                return;
            }
        }
    })
}

async fn terminal(upgrade: WebSocketUpgrade) -> Response {
    let text = |value: Value| AgentMessage::Text(value.to_string().into());
    upgrade.on_upgrade(async move |mut socket| {
        let _spec = socket.recv().await;
        let started = json!({ "type": "started", "exec_id": "stand-in-1" });
        if socket.send(text(started)).await.is_err() {
            return;
        }
        while let Some(Ok(message)) = socket.recv().await {
            let AgentMessage::Binary(typed) = message else {
                continue;
            };
            if &typed[..] == b"exit" {
                let _ = socket
                    .send(text(json!({ "type": "exit", "code": 3 })))
                    .await;
                return;
            }
            // In pieces as large as the real agent's.
            for piece in typed.chunks(32 * 1024) {
                let shown = AgentMessage::Binary([b"\x01", piece].concat().into());
                if socket.send(shown).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// A connection without a WebSocket: what the service opens streams with, and
/// `agent` behind it.
pub fn wire(agent: Agent) -> Opener {
    let (service, connector) = tokio::io::duplex(1 << 20);
    let (opener, driver) = drive_service(service, Timing::default());
    tokio::spawn(driver);
    tokio::spawn(async move {
        drive_connector(connector, Timing::default(), move |stream| agent(stream)).await
    });
    opener
}

pub type Socket = WebSocketStream<TcpStream>;

/// Opens a connector's WebSocket, or says with what status it was refused.
pub async fn try_dial(service: SocketAddr, authorization: &str) -> Result<Socket, u16> {
    let dialed = reach(service, authorization).await;
    dialed.map_err(|refused| refused.expect("nobody answers"))
}

/// The same of a service that may be away: then there is no status.
pub async fn reach(service: SocketAddr, authorization: &str) -> Result<Socket, Option<u16>> {
    let stream = TcpStream::connect(service).await.map_err(|_| None)?;
    // As the real one does. Else a copy waits 40 ms for each piece.
    stream.set_nodelay(true).map_err(|_| None)?;
    let mut request = format!("ws://{service}/connect")
        .into_client_request()
        .unwrap();
    let authorization = authorization.parse().unwrap();
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, authorization);
    match soon(client_async(request, stream)).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => {
            Err(Some(reply.status().as_u16()))
        }
        Err(_) => Err(None),
    }
}

pub async fn dial(service: SocketAddr, authorization: &str) -> Socket {
    try_dial(service, authorization).await.expect("refused")
}

/// A good first message.
pub fn hello(agent_token: &str) -> Message {
    let hello = Hello {
        version: VERSION,
        agent_token: agent_token.into(),
        connector_version: "0.0.0-test".into(),
    };
    Message::text(hello.encode().unwrap())
}

/// Code and reason with which the service closed the connection, or `None` if
/// it just ended. Whatever comes before is skipped.
pub async fn closed(socket: &mut Socket) -> Option<(u16, String)> {
    soon(async {
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Close(frame) = message {
                return frame.map(reason);
            }
        }
        None
    })
    .await
}

fn reason(frame: CloseFrame) -> (u16, String) {
    (frame.code.into(), frame.reason.to_string())
}

/// A connector that got its welcome. Dropped, it is gone without a word.
pub struct Machine {
    task: JoinHandle<()>,
    seen: Arc<Mutex<Option<(u16, String)>>>,
}

impl Machine {
    pub async fn connect(service: SocketAddr, authorization: &str, agent: Agent) -> Machine {
        Machine::on(dial(service, authorization).await, agent).await
    }

    /// Goes on with `socket`, on which nothing has been said yet.
    pub async fn on(socket: Socket, agent: Agent) -> Machine {
        Machine::try_on(socket, agent).await.expect("no welcome")
    }

    /// `None` if the connection ends before the welcome.
    pub async fn try_on(mut socket: Socket, agent: Agent) -> Option<Machine> {
        socket.send(hello(AGENT_TOKEN)).await.ok()?;
        match soon(socket.next()).await {
            Some(Ok(Message::Text(welcome))) => {
                assert_eq!(welcome.as_str(), format!("{{\"version\":{VERSION}}}"))
            }
            _ => return None,
        }
        let seen = Arc::<Mutex<_>>::default();
        let link = Link {
            socket,
            seen: seen.clone(),
        };
        let task = tokio::spawn(async move {
            let on_stream = move |stream| agent(stream);
            drive_connector(MessageIo::new(link), Timing::default(), on_stream).await;
        });
        Some(Machine { task, seen })
    }

    pub fn is_connected(&self) -> bool {
        !self.task.is_finished()
    }

    /// Waits for the end, and says as [`closed`] how it came.
    pub async fn closed(&mut self) -> Option<(u16, String)> {
        soon(&mut self.task).await.unwrap();
        self.seen.lock().unwrap().take()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Link {
    socket: Socket,
    seen: Arc<Mutex<Option<(u16, String)>>>,
}

impl Stream for Link {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match ready!(self.socket.poll_next_unpin(cx)) {
                Some(Ok(Message::Binary(data))) => return Poll::Ready(Some(Ok(data))),
                Some(Ok(Message::Close(frame))) => {
                    *self.seen.lock().unwrap() = frame.map(reason);
                    return Poll::Ready(None);
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return Poll::Ready(Some(Err(io::Error::other(error)))),
                None => return Poll::Ready(None),
            }
        }
    }
}

impl Sink<Bytes> for Link {
    type Error = io::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_ready_unpin(cx).map_err(io::Error::other)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Bytes) -> io::Result<()> {
        let sent = self.socket.start_send_unpin(Message::Binary(message));
        sent.map_err(io::Error::other)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_flush_unpin(cx).map_err(io::Error::other)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_close_unpin(cx).map_err(io::Error::other)
    }
}

/// Never ends: for an agent that keeps a stream and does nothing.
pub async fn forever<T>(_held: T) -> Infallible {
    std::future::pending().await
}
