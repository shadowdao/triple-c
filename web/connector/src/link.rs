//! The connection to the service: made, kept, and made again.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{header, HeaderMap, HeaderValue, Response, StatusCode};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};
use triple_c_mux::{drive_connector, Hello, MessageIo, Welcome, MAX_MESSAGE, VERSION};
use url::Host;

use crate::backoff::{jittered, Backoff, Delays, Ended};
use crate::config::Config;
use crate::join::join;
use crate::store::{Proof, Store};
use crate::tls;

/// How much the system may hold that is on its way to the service. A ping waits
/// behind it, and on a slow link must not wait for too long: `triple_c_mux` has
/// the numbers.
const SEND_BUFFER: u32 = 256 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long each step can take: looking the service up, connecting to one
    /// of its addresses, TLS, the WebSocket, its welcome; and connecting to the
    /// agent.
    pub step: Duration,
    pub delays: Delays,
    pub mux: triple_c_mux::Timing,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            step: Duration::from_secs(10),
            delays: Delays::default(),
            mux: triple_c_mux::Timing::default(),
        }
    }
}

/// How an attempt or a connection came to its end, and why, for the log.
struct End(Ended, String);

/// Anything that may be better in a moment.
fn lost(why: impl ToString) -> End {
    End(Ended::Lost, why.to_string())
}

/// Keeps this system connected.
pub async fn run(config: Config, store: Store, timing: Timing) -> Infallible {
    let mut connector = Connector {
        config,
        store,
        timing,
        was_accepted: false,
        leave_token_out: false,
    };
    let mut backoff = Backoff::new(timing.delays);
    loop {
        let mut connected = None;
        let End(ended, why) = connector.connect(&mut connected).await;
        let connected = connected.map_or(Duration::ZERO, |since: Instant| since.elapsed());
        let wait = jittered(backoff.after(ended, connected), ended);
        tracing::warn!("{why}; trying again in {:.1} s", wait.as_secs_f64());
        sleep(wait).await;
    }
}

struct Connector {
    config: Config,
    store: Store,
    timing: Timing,
    /// Whether the service has let the credential in since the start.
    was_accepted: bool,
    /// Whether to try the credential without the token, though there is one.
    leave_token_out: bool,
}

impl Connector {
    /// Makes a connection and keeps it until it ends. Sets `connected` when the
    /// service has let this system in.
    async fn connect(&mut self, connected: &mut Option<Instant>) -> End {
        match self.attempt(connected).await {
            Ok(end) | Err(end) => end,
        }
    }

    async fn attempt(&mut self, connected: &mut Option<Instant>) -> Result<End, End> {
        // First, since an attempt without it would be for nothing.
        let agent_token = self.store.agent_token().map_err(lost)?;
        let proof = self
            .store
            .proof(!self.was_accepted && !self.leave_token_out)
            .map_err(lost)?;
        if proof.is_new {
            self.was_accepted = false;
        }
        let with_token = proof.with_token;
        let opened = self.open(proof).await;
        if let Err(End(Ended::Refused, _)) = opened {
            // The token may have expired after it was spent, if the answer to
            // that was lost. Or it is good and something else is wrong. So
            // they take turns, and neither is given up.
            self.leave_token_out = with_token;
        }
        let mut socket = opened?;
        self.greet(&mut socket, agent_token).await?;

        *connected = Some(Instant::now());
        tracing::info!("connected to {}", self.config.host());
        if !self.was_accepted {
            self.was_accepted = true;
            if let Err(error) = self.store.forget_token() {
                tracing::warn!("{error}");
            }
        }
        Ok(self.keep(socket).await)
    }

    /// Opens the WebSocket.
    async fn open(&self, proof: Proof) -> Result<Socket, End> {
        let stream = self.reach().await?;
        let request = self.config.url.as_str().into_client_request();
        let mut request = request.map_err(|_| lost("the service's URL does not work"))?;
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, proof.authorization);
        // Room to send one message while another is stuck, and a pong or a close.
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE))
            .read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_write_buffer_size(3 * MAX_MESSAGE);
        let opening = client_async_with_config(request, stream, Some(config));
        match self.step("the WebSocket", opening).await? {
            Ok((socket, _)) => Ok(socket),
            Err(tungstenite::Error::Http(answer)) => Err(refusal(&answer)),
            Err(error) => Err(lost(broken(error))),
        }
    }

    /// Connects to the service, up to where HTTP begins.
    async fn reach(&self) -> Result<Box<dyn Transport>, End> {
        let port = self.config.port();
        let (addresses, name) = match self.config.url.host() {
            Some(Host::Domain(domain)) => {
                let looking = tokio::net::lookup_host((domain, port));
                let found = self.step("looking the service up", looking).await?;
                let found = found.map_err(|e| lost(format!("cannot look {domain} up: {e}")))?;
                (found.collect(), ServerName::try_from(domain.to_owned()))
            }
            Some(Host::Ipv4(ip)) => (
                vec![(ip, port).into()],
                Ok(ServerName::IpAddress(ip_name(ip))),
            ),
            Some(Host::Ipv6(ip)) => (
                vec![(ip, port).into()],
                Ok(ServerName::IpAddress(ip_name(ip))),
            ),
            None => (Vec::new(), ServerName::try_from(String::new())),
        };
        let name = name.map_err(|_| lost("the service's name can have no certificate"))?;
        let stream = self.dial(addresses).await?;
        if self.config.url.scheme() != "wss" {
            // Only with `insecure-test`: see `Config::parse`.
            return Ok(Box::new(stream));
        }
        let tls = TlsConnector::from(tls::client(&self.config.ca).map_err(lost)?);
        let securing = self.step("TLS", tls.connect(name, stream)).await?;
        let stream = securing.map_err(|error| lost(format!("no TLS with the service: {error}")))?;
        Ok(Box::new(stream))
    }

    /// Connects to the first address that answers. Each has its own time, or
    /// one that leads nowhere would hide the others.
    async fn dial(&self, addresses: Vec<SocketAddr>) -> Result<TcpStream, End> {
        let mut last = lost("the service has no address");
        for address in addresses {
            match self.step("connecting", dial(address)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(error)) => last = lost(format!("cannot connect to {address}: {error}")),
                Err(End(ended, why)) => last = End(ended, format!("{address}: {why}")),
            }
        }
        Err(last)
    }

    /// Says hello and waits to be let in.
    async fn greet(&self, socket: &mut Socket, agent_token: String) -> Result<(), End> {
        let hello = Hello {
            version: VERSION,
            agent_token,
            connector_version: env!("CARGO_PKG_VERSION").into(),
        };
        let hello = hello.encode().map_err(lost)?;
        let greeting = async {
            let sent = socket.send(Message::text(hello)).await;
            sent.map_err(|error| lost(broken(error)))?;
            loop {
                match socket.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Text(text))) => return Welcome::decode(&text).map_err(lost),
                    Some(Ok(Message::Close(frame))) => {
                        return Err(closed(frame.map(|frame| frame.code.into())))
                    }
                    Some(Ok(_)) => return Err(lost("the service did not begin with a welcome")),
                    Some(Err(error)) => return Err(lost(broken(error))),
                    None => return Err(closed(None)),
                }
            }
        };
        let welcome = self.step("the service's welcome", greeting).await??;
        match welcome.version {
            VERSION => Ok(()),
            _ => Err(outdated()),
        }
    }

    /// Joins what the service opens to the agent, until the connection ends.
    async fn keep(&self, socket: Socket) -> End {
        let close = Arc::<Mutex<Option<u16>>>::default();
        let link = Link {
            socket,
            close: close.clone(),
        };
        let (agent, limit) = (self.config.agent, self.timing.step);
        // Those that are left end with the connection.
        let mut joined = JoinSet::new();
        let on_stream = |stream| {
            // Those that have ended need no more memory.
            while joined.try_join_next().is_some() {}
            joined.spawn(async move {
                if let Err(error) = join(stream, agent, limit).await {
                    tracing::debug!("a stream to the agent broke off: {error}");
                }
            });
        };
        let why = drive_connector(MessageIo::new(link), self.timing.mux, on_stream).await;
        let code = *close.lock().unwrap_or_else(PoisonError::into_inner);
        match code {
            Some(code) => closed(Some(code)),
            None => lost(format!("the connection is lost: {why}")),
        }
    }

    /// Runs one step of an attempt, which has only so much time.
    async fn step<T>(&self, what: &str, step: impl Future<Output = T>) -> Result<T, End> {
        let done = timeout(self.timing.step, step).await;
        done.map_err(|_| lost(format!("{what} took too long")))
    }
}

fn ip_name(ip: impl Into<std::net::IpAddr>) -> rustls::pki_types::IpAddr {
    ip.into().into()
}

async fn dial(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.set_send_buffer_size(SEND_BUFFER)?;
    let stream = socket.connect(address).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// What the WebSocket runs on: TLS, or in some tests TCP.
trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}

type Socket = WebSocketStream<Box<dyn Transport>>;

/// What an answer that is no WebSocket means. Nothing in it is quoted: it could
/// repeat the request.
fn refusal<T>(answer: &Response<T>) -> End {
    let status = answer.status();
    match status {
        StatusCode::UNAUTHORIZED => End(
            Ended::Refused,
            "refused (401): the token or credential is not good, or a proxy does not pass on \
             WebSockets"
                .into(),
        ),
        StatusCode::TOO_MANY_REQUESTS => End(
            Ended::TooMany(retry_after(answer.headers())),
            "refused (429): too many attempts from this address".into(),
        ),
        _ => lost(format!("the service answered {}", status.as_u16())),
    }
}

/// `Retry-After` in seconds. Its other form, a date, is not used by the service.
fn retry_after(headers: &HeaderMap<HeaderValue>) -> Option<Duration> {
    let seconds = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    seconds.trim().parse().ok().map(Duration::from_secs)
}

/// What it means that the service closed the connection with this code. The
/// reason it gave is not quoted.
fn closed(code: Option<u16>) -> End {
    match code {
        Some(1001) => End(Ended::Stopping, "the service is restarting".into()),
        Some(4001) => outdated(),
        Some(code) => lost(format!("the service closed the connection (code {code})")),
        None => lost("the service closed the connection"),
    }
}

fn outdated() -> End {
    let why = "the service does not know this version of the connector: update it";
    End(Ended::Outdated, why.into())
}

/// Only what is known to quote nothing that was sent or received is passed on.
fn broken(error: tungstenite::Error) -> io::Error {
    match error {
        tungstenite::Error::Io(error) => error,
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => {
            io::ErrorKind::ConnectionAborted.into()
        }
        _ => io::Error::new(io::ErrorKind::InvalidData, "that is not a good WebSocket"),
    }
}

/// The WebSocket as [`MessageIo`] wants it: only binary messages come out.
struct Link {
    socket: Socket,
    /// The code with which the service closed the connection.
    close: Arc<Mutex<Option<u16>>>,
}

impl Stream for Link {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Many small messages can come out of one read from the network. The
        // timers must run in between.
        let budget = ready!(tokio::task::coop::poll_proceed(cx));
        let message = ready!(self.socket.poll_next_unpin(cx));
        budget.made_progress();
        Poll::Ready(match message {
            Some(Ok(Message::Binary(data))) => Some(Ok(data)),
            // Nothing to read, which is not the end.
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => Some(Ok(Bytes::new())),
            Some(Ok(Message::Close(frame))) => {
                let code = frame.map(|frame| frame.code.into());
                *self.close.lock().unwrap_or_else(PoisonError::into_inner) = code;
                None
            }
            Some(Ok(_)) => {
                let kind = io::ErrorKind::InvalidData;
                Some(Err(io::Error::new(kind, "a text message among the data")))
            }
            Some(Err(error)) => Some(Err(broken(error))),
            None => None,
        })
    }
}

impl Sink<Bytes> for Link {
    type Error = io::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_ready_unpin(cx).map_err(broken)
    }

    fn start_send(mut self: Pin<&mut Self>, data: Bytes) -> io::Result<()> {
        let sent = self.socket.start_send_unpin(Message::Binary(data));
        sent.map_err(broken)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_flush_unpin(cx).map_err(broken)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.socket.poll_close_unpin(cx).map_err(broken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, retry_after: Option<&str>) -> Ended {
        let mut answer = Response::builder().status(status);
        if let Some(value) = retry_after {
            answer = answer.header(header::RETRY_AFTER, value);
        }
        refusal(&answer.body(()).unwrap()).0
    }

    #[test]
    fn answers_and_closes_decide_about_the_next_attempt() {
        assert_eq!(answer(401, None), Ended::Refused);
        let wait = Some(Duration::from_secs(17));
        assert_eq!(answer(429, Some("17")), Ended::TooMany(wait));
        for other in [
            None,
            Some("soon"),
            Some("-1"),
            Some("Wed, 21 Oct 2026 07:28:00 GMT"),
        ] {
            assert_eq!(answer(429, other), Ended::TooMany(None));
        }
        for status in [200, 308, 400, 403, 404, 500, 502, 503] {
            assert_eq!(answer(status, Some("17")), Ended::Lost, "{status}");
        }
        assert_eq!(closed(Some(1001)).0, Ended::Stopping);
        assert_eq!(closed(Some(4001)).0, Ended::Outdated);
        for code in [Some(1000), Some(1002), Some(1011), Some(1013), None] {
            assert_eq!(closed(code).0, Ended::Lost, "{code:?}");
        }
    }

    /// What becomes of the greeting if the service answers with `answer`.
    async fn greeted(answer: Message) -> Result<(), Ended> {
        use tokio_tungstenite::tungstenite::protocol::Role;
        let config = r#"{"url": "wss://a.example/", "agent": "127.0.0.1:1"}"#;
        let connector = Connector {
            config: Config::parse(config).unwrap_or_else(|error| panic!("{error}")),
            store: Store::new("/nowhere".into(), "/nowhere".into()),
            timing: Timing::default(),
            was_accepted: false,
            leave_token_out: false,
        };
        let (service, stream) = tokio::io::duplex(1024);
        let mut service = WebSocketStream::from_raw_socket(service, Role::Server, None).await;
        let stream: Box<dyn Transport> = Box::new(stream);
        let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
        let answering = async {
            let Some(Ok(Message::Text(hello))) = service.next().await else {
                panic!("no hello");
            };
            let hello = Hello::decode(&hello).unwrap();
            assert_eq!(
                (hello.version, &*hello.agent_token),
                (VERSION, "agent-token")
            );
            service.send(Message::Ping(Bytes::new())).await.unwrap();
            service.send(answer).await.unwrap();
        };
        let greeting = connector.greet(&mut socket, "agent-token".into());
        let (greeted, ()) = tokio::join!(greeting, answering);
        greeted.map_err(|End(ended, _)| ended)
    }

    #[tokio::test]
    async fn only_a_welcome_of_this_version_is_one() {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        let welcome = |version| Message::text(Welcome { version }.encode().unwrap());
        assert_eq!(greeted(welcome(VERSION)).await, Ok(()));
        assert_eq!(greeted(welcome(VERSION + 1)).await, Err(Ended::Outdated));
        assert_eq!(greeted(Message::text("{}")).await, Err(Ended::Lost));
        let binary = Message::binary(&b"{\"version\":1}"[..]);
        assert_eq!(greeted(binary).await, Err(Ended::Lost));
        for (code, ended) in [
            (4001, Ended::Outdated),
            (1001, Ended::Stopping),
            (1002, Ended::Lost),
        ] {
            let frame = CloseFrame {
                code: code.into(),
                reason: "".into(),
            };
            assert_eq!(greeted(Message::Close(Some(frame))).await, Err(ended));
        }
    }

    #[tokio::test]
    async fn the_send_buffer_is_small() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = dial(listener.local_addr().unwrap()).await.unwrap();
        let size = socket2::SockRef::from(&stream).send_buffer_size().unwrap();
        // Linux doubles what it is given, for its own needs. Left to itself, it
        // begins with less and goes up to 4 MiB.
        assert!(size <= 2 * SEND_BUFFER as usize, "{size}");
        assert!(size >= 128 * 1024, "{size}");
        assert!(stream.nodelay().unwrap());
    }
}
