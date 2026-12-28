//! What is answered at the address of a port. **Nobody there has proven anything yet**, and
//! every answer that is not for somebody who was let in is the same for each name, also for
//! one that no port has.
//!
//! What passes between a browser and the program is read by hyper on both sides and written
//! anew, each request on a connection of its own to the program and as the last one on that
//! of the browser. So a request is one request for both, and an answer that is none spoils
//! nothing but itself. Bodies pass piece by piece: each waits until the other side takes it.

use std::future::{pending, Future};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use bytes::Bytes;
use chrono::Utc;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::client::conn::http1;
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use tokio::io::{split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tokio::time::{sleep_until, timeout, Instant};

use super::programs::Way;
use super::rules::{self, Asker, KIND};
use super::used::Last;
use super::{ask, redeem, worker, Admitted, Code, Kind, NotAdmitted, PortToken};
use crate::agent::{AgentClient, AgentError, ChannelEnd};
use crate::auth::session::is_secure;
use crate::client_address;
use crate::error::ApiError;
use crate::hosts::{is_ahead_of_a_click, sealed, PortName};
use crate::hub::{PortRequestRoom, PortRoom};
use crate::memory::NoPlace;
use crate::routes::ONLY_HTTPS;
use crate::serve::Place;
use crate::AppState;

const OPEN: &str = "/.triple-c/open";
const ENTER: &str = "/.triple-c/enter";
const SCRIPT: &str = "/.triple-c/enter.js";
const SCRIPT_TYPE: [(HeaderName, &str); 1] =
    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")];
/// More than a code has.
const LONGEST_BODY: usize = 128;
/// How long a request may wait for one of the places that its owner has.
const FOR_ROOM: Duration = Duration::from_secs(30);
/// How long it may wait for a stream: the first ones may wait for a compiler.
const FOR_STREAM: Duration = Duration::from_secs(120);
/// How long it may take to find out where the program listens: a listing, and the pause
/// before it.
const FOR_WAY: Duration = Duration::from_secs(30);
/// How long the program may take to begin its answer, from the last piece of the request.
const FOR_HEAD: Duration = Duration::from_secs(120);
/// How long nothing may pass of an answer, or of the request that goes on meanwhile.
const QUIET: Duration = Duration::from_secs(120);
/// The same for what lasts: WebSockets, and events.
const QUIET_LASTING: Duration = Duration::from_secs(60 * 60);
/// How long a way to `::1` lasts at most. It ends with its stream.
const LONGEST_WAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a connection has to say why it ended, and a browser to take the last piece.
const LAST_WORDS: Duration = Duration::from_secs(5);
/// How many ways are tried: both loopbacks, and both again after the program was started
/// anew.
const TRIES: usize = 4;
/// What waits on its way to and from the program, in each direction.
const PIPE: usize = 16 * 1024;
/// How many answers may come before the real one, such as `103 Early Hints`. One that
/// sends them without end would keep a processor busy.
const MOST_EARLY: usize = 20;
/// How many WebSockets a tab of the editor has.
const FOR_EDITOR: usize = 2;
const TOO_MANY_TABS: &str = "too many tabs of editors and other ports are open: close one of \
                             them, and load this page again";
const NO_ROOM: &str = "the service has no room for one more editor at the moment, since many people have \
                       tabs of ports open: close some of yours, or ask an admin, and load this page \
                       again";
/// How much of a WebSocket is copied at a time.
const PIECE: usize = 8 * 1024;
/// After how many seconds somebody may ask again who found no room.
const AGAIN: u64 = 5;

/// Answers a request to the port called `name`, which did not cross the network in the
/// clear.
pub async fn answer(state: AppState, name: PortName, request: Request) -> Response {
    let is_https = is_secure(&state.config.public_url);
    let mut answer = match rules::is_reserved(request.uri().path()) {
        true => {
            let answer = way_in(&state, &name, request).await;
            sealed(answer.unwrap_or_else(IntoResponse::into_response), is_https)
        }
        false => {
            let is_page = wants_a_page(request.headers());
            match pass(&state, &name, request).await {
                Ok(Answered::Program(answer)) => answer,
                Ok(Answered::Own(answer)) => sealed(answer, is_https),
                Err(why) => sealed(why.into_response(is_page), is_https),
            }
        }
    };
    if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
        let close = HeaderValue::from_static("close");
        answer.headers_mut().insert(header::CONNECTION, close);
    }
    answer
}

enum Answered {
    Program(Response),
    Own(Response),
}

impl Answered {
    /// One of the service's own.
    fn script(text: &'static str) -> Answered {
        Answered::Own((SCRIPT_TYPE, text).into_response())
    }
}

/// Why nothing is passed on, or no answer comes back. The text is for people, and is never
/// from the system or its program.
struct Problem {
    status: StatusCode,
    text: &'static str,
    /// In how many seconds it may be different.
    again: Option<u64>,
}

impl Problem {
    fn new(status: StatusCode, text: &'static str) -> Problem {
        Problem {
            status,
            text,
            again: None,
        }
    }

    fn later(text: &'static str) -> Problem {
        Problem {
            again: Some(AGAIN),
            ..Problem::new(StatusCode::SERVICE_UNAVAILABLE, text)
        }
    }

    fn signed_out() -> Problem {
        NotAdmitted::No.into()
    }

    fn no_worker() -> Problem {
        const TEXT: &str = "service workers do not work at the address of a port";
        Problem::new(StatusCode::FORBIDDEN, TEXT)
    }

    fn unreadable() -> Problem {
        const TEXT: &str = "the program answered with something that is no proper answer";
        Problem::new(StatusCode::BAD_GATEWAY, TEXT)
    }

    fn nothing_listens() -> Problem {
        const TEXT: &str = "nothing listens on this port of the system: start the program, and \
                            load this again";
        Problem::new(StatusCode::BAD_GATEWAY, TEXT)
    }

    fn silent() -> Problem {
        const TEXT: &str = "the program did not answer within 2 minutes";
        Problem::new(StatusCode::GATEWAY_TIMEOUT, TEXT)
    }

    /// A page is HTML without a script, and everything else text.
    fn into_response(self, is_page: bool) -> Response {
        let Problem {
            status,
            text,
            again,
        } = self;
        let again = again.map(|seconds| [(header::RETRY_AFTER, seconds.to_string())]);
        match is_page {
            true => {
                let page = include_str!("../../static/port-problem.html");
                let (first, rest) = text.split_at(1);
                let sentence = format!("{}{rest}.", first.to_uppercase());
                (status, again, Html(page.replace("TEXT", &sentence))).into_response()
            }
            false => (status, again, text).into_response(),
        }
    }
}

impl From<NotAdmitted> for Problem {
    fn from(why: NotAdmitted) -> Problem {
        match why {
            NotAdmitted::No => Problem::new(
                StatusCode::UNAUTHORIZED,
                "not signed in here: load the page again",
            ),
            NotAdmitted::TooMany(wait) => Problem {
                again: Some(wait.as_secs_f64().ceil().max(1.0) as u64),
                ..Problem::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many attempts; try again later",
                )
            },
            NotAdmitted::NotNow => {
                Problem::later("the service is busy; try again in a few seconds")
            }
        }
    }
}

impl From<NoPlace> for Problem {
    fn from(why: NoPlace) -> Problem {
        Problem::later(match why {
            NoPlace::OfUser => {
                "too much is open on your ports: close some of their tabs, and try again"
            }
            NoPlace::AtAll => "there is no room for more on ports now; try again later",
        })
    }
}

impl From<AgentError> for Problem {
    fn from(error: AgentError) -> Problem {
        match error {
            AgentError::NotConnected => Problem::later("the system is not connected"),
            AgentError::Starting => Problem::later(
                "the workspace of the system is still starting; try again in a moment",
            ),
            AgentError::Shut(why) => Problem::later(why.sentence()),
            AgentError::Busy | AgentError::Full => {
                Problem::later("too much is going on on the system; try again later")
            }
            AgentError::TimedOut => Problem::new(
                StatusCode::GATEWAY_TIMEOUT,
                "the system did not answer in time",
            ),
            _ => Problem::new(
                StatusCode::BAD_GATEWAY,
                "the system did not answer as expected",
            ),
        }
    }
}

/// Whatever is the service's own at this address.
async fn way_in(state: &AppState, name: &PortName, request: Request) -> Result<Response, ApiError> {
    if is_ahead_of_a_click(request.headers()) {
        return Err(ApiError::Forbidden);
    }
    let is_get = matches!(*request.method(), Method::GET | Method::HEAD);
    match request.uri().path() {
        OPEN if is_get => match is_whole_page(request.headers()) {
            true => lead(state, name, request.headers(), "/"),
            // A page beside it could else fill the browser with cookies.
            false => Err(ApiError::Forbidden),
        },
        ENTER if is_get => Ok(Html(include_str!("../../static/enter.html")).into_response()),
        SCRIPT if is_get => {
            Ok((SCRIPT_TYPE, include_str!("../../static/enter.js")).into_response())
        }
        ENTER if request.method() == Method::POST => enter(state, name, request).await,
        _ => Err(ApiError::NotFound),
    }
}

/// Whether [`pass`] would take a place for this request that is its owner's. All else is
/// answered from the places for everybody, so it has to count for its address: also what is
/// the service's own here, and what is refused.
///
/// One whose session has ended is remembered only until its next request, which asks the
/// database and has it forgotten.
pub(crate) fn is_known<B>(state: &AppState, name: &PortName, request: &Request<B>) -> bool {
    let Some(domain) = &state.config.ports_domain else {
        return false;
    };
    !rules::is_reserved(request.uri().path())
        && may_ask(request, &domain.origin(name)).is_ok()
        && state.ports.knows(state, name, request.headers()).is_some()
}

/// Everything else, which is the program's.
async fn pass(
    state: &AppState,
    name: &PortName,
    mut request: Request,
) -> Result<Answered, Problem> {
    let domain = state.config.ports_domain.as_ref();
    let domain = domain.ok_or(Problem::new(StatusCode::NOT_FOUND, "not found"))?;
    let origin = domain.origin(name);
    // None of this depends on whether there is such a port.
    may_ask(&request, &origin)?;
    let headers = request.headers();
    // One that is here is that of an editor, at the right path.
    let is_worker = rules::is_service_worker(headers);
    let worker = worker::copy_for(request.method(), request.uri()).filter(|_| is_worker);
    let address =
        client_address::from_request(request.extensions(), headers, &state.config.trusted_proxies);
    let rooms = state.hub.ports();
    let place = request.extensions().get::<Place>().cloned();
    // Whoever is known leaves the places that are for everybody before the database is asked.
    let known = state.ports.knows(state, name, headers);
    let mut room = known
        .and_then(|owner| rooms.request(owner).ok())
        .map(|room| Room::new(room, place.as_ref()));
    let waiting = match room {
        Some(_) => None,
        None => Some(rooms.waiting()?),
    };
    let admitted = match state.ports.admit(state, name, headers, address).await {
        Ok(admitted) => admitted,
        // Only if it is certain: an editor that is open needs its worker. "Too many" is not:
        // while a signed-out tab goes on asking it can come instead of this, and the worker
        // ends about a minute after the last of its requests.
        Err(NotAdmitted::No) if worker.is_some() => return Ok(Answered::script(worker::END)),
        Err(why) => {
            // Nobody is asked for this, so it is for whoever has to wait too.
            let is_page = *request.method() == Method::GET
                && !headers.contains_key(header::UPGRADE)
                && is_whole_page(headers);
            if is_page && why != NotAdmitted::NotNow {
                let path = request.uri().path_and_query();
                let path = path.map_or("/", |path| path.as_str());
                let to = lead(state, name, headers, path);
                return Ok(Answered::Own(
                    to.unwrap_or_else(IntoResponse::into_response),
                ));
            }
            return Err(why.into());
        }
    };
    if let Some(waiting) = waiting {
        let found = rooms.request_soon(&waiting, admitted.owner, FOR_ROOM);
        room = Some(Room::new(found.await?, place.as_ref()));
    }
    if let Some(copy) = worker {
        // What listens there is not asked, and does not learn of it.
        return match admitted.kind {
            Kind::Editor => Ok(Answered::script(copy)),
            Kind::Program => Err(Problem::no_worker()),
        };
    }

    // Its page would come, and then only say that it cannot connect.
    let is_page = *request.method() == Method::GET && is_whole_page(request.headers());
    if admitted.kind == Kind::Editor && is_page {
        match rooms.no_lasting(admitted.owner, FOR_EDITOR) {
            Some(NoPlace::OfUser) => return Err(Problem::later(TOO_MANY_TABS)),
            Some(NoPlace::AtAll) => return Err(Problem::later(NO_ROOM)),
            None => {}
        }
    }

    let kind = request
        .headers()
        .get(KIND)
        .and_then(|kind| kind.to_str().ok());
    let kind = kind.map(String::from);
    let browser = request.extensions_mut().remove::<OnUpgrade>();
    let (state, of) = (state.clone(), admitted.clone());
    let mut ended: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin({
        let state = state.clone();
        async move { state.ports.ended(&state, &of).await }
    });
    let to_program = ToProgram::of(request, &origin, &admitted)?;
    let is_websocket = to_program.is_websocket;
    let sent = to_program.body.clone();
    // Also while it still waits for something.
    let reached = tokio::select! {
        biased;
        () = &mut ended => return Err(Problem::signed_out()),
        reached = reach(&state, &admitted, to_program) => reached?,
    };
    let Reached {
        answer,
        work,
        clock,
        is_broken,
        room: stream_room,
    } = reached;
    let (mut head, body) = answer.into_parts();
    let status = head.status;
    if status == StatusCode::SWITCHING_PROTOCOLS && !is_websocket {
        return Err(Problem::unreadable());
    }
    if head.headers.len() > rules::MOST_HEADERS || !rules::is_plainly_sent(&head.headers) {
        return Err(Problem::unreadable());
    }
    let is_events = rules::is_events(&head.headers);
    if is_events {
        stream_room.lasts()?;
    }
    let length = match body.is_end_stream() {
        true if status != StatusCode::NO_CONTENT => rules::length_without_body(&head.headers),
        _ => None,
    };
    // Nothing but the end of the connection says that such a body is whole.
    let ends_with_connection =
        body.size_hint().exact().is_none() && !head.headers.contains_key(header::TRANSFER_ENCODING);
    let answers = std::mem::take(&mut head.headers);
    let is_upgrade = is_the_websocket(&answers);
    let mut headers = rules::to_browser(answers, &origin, admitted.number, kind.as_deref());
    if is_secure(&state.config.public_url) {
        let rule = HeaderValue::from_static(ONLY_HTTPS);
        headers.insert(header::STRICT_TRANSPORT_SECURITY, rule);
    }

    if status == StatusCode::SWITCHING_PROTOCOLS {
        let Some(browser) = browser.filter(|_| is_upgrade) else {
            return Err(Problem::unreadable());
        };
        let program = head.extensions.remove::<OnUpgrade>();
        let program = program.ok_or_else(Problem::unreadable)?;
        let websocket = [
            (header::CONNECTION, "Upgrade"),
            (header::UPGRADE, "websocket"),
        ];
        for (name, value) in websocket {
            headers.insert(name, HeaderValue::from_static(value));
        }
        let stopping = state.stopping.clone();
        state.sockets.spawn(async move {
            // Until nothing of it is there any more.
            let _rooms = (room, stream_room);
            let mut work = work;
            let work = async {
                (&mut work).await;
                // What came last may still be on its way.
                pending::<()>().await
            };
            let has_gone = async {
                match place {
                    Some(place) => place.has_gone().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                () = has_gone => {}
                () = join(browser, program, &clock) => {}
                () = work => {}
                () = &mut ended => {}
                () = clock.quiet_for(QUIET_LASTING) => {}
                () = stopping.cancelled() => {}
            }
        });
        return Ok(Answered::Program(passed(status, headers, Body::empty())));
    }

    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, length);
    }
    let quiet = match is_events {
        true => QUIET_LASTING,
        false => QUIET,
    };
    let on_its_way = clock.clone();
    let is_stuck = async move {
        on_its_way.quiet_for(QUIET).await;
        // Nobody can say whether a client is there that waits for its bytes to be taken.
        if !given(&sent).is_over {
            return;
        }
        on_its_way.quiet_for(quiet).await;
    };
    let mut work = work;
    // Apart from the answer: a browser that takes nothing must not keep this from ending.
    let keeper = tokio::spawn(async move {
        // It is for what this holds, so it is free once that has ended.
        let _room = stream_room;
        tokio::select! {
            _ = &mut work => {}
            () = &mut ended => {}
            () = is_stuck => {}
        }
    });
    let body = FromProgram {
        body,
        is_broken: ends_with_connection.then_some(is_broken),
        clock,
        _keeper: Keeper(keeper.abort_handle()),
        _room: room,
    };
    Ok(Answered::Program(passed(status, headers, Body::new(body))))
}

/// An answer with nothing of the program's but this.
fn passed(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut answer = Response::new(body);
    *answer.status_mut() = status;
    *answer.headers_mut() = headers;
    answer
}

/// The place of the request. The connection has it, until its socket is closed. In a test
/// there may be none, and then this has it.
struct Room(#[allow(dead_code)] Option<PortRequestRoom>);

impl Room {
    fn new(room: PortRequestRoom, place: Option<&Place>) -> Room {
        match place {
            Some(place) => {
                place.lasts(room);
                Room(None)
            }
            None => Room(Some(room)),
        }
    }
}

/// Refuses what no program gets, whoever asks and whatever the name is.
fn may_ask<B>(request: &Request<B>, origin: &str) -> Result<(), Problem> {
    let (headers, uri) = (request.headers(), request.uri());
    if matches!(*request.method(), Method::CONNECT | Method::TRACE) {
        return Err(Problem::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "this kind of request is not passed on",
        ));
    }
    match rules::is_allowed_from(request.method(), headers, origin) {
        Asker::Allowed => {}
        Asker::Elsewhere => {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "this was asked for by a page at another address, which can only lead here",
            ))
        }
        Asker::Unknown => {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "this browser does not say which page asks, so it cannot open ports: use a \
                 version from 2023 or later",
            ))
        }
    }
    let is_worker = rules::is_service_worker(headers);
    if is_worker && worker::copy_for(request.method(), uri).is_none() {
        return Err(Problem::no_worker());
    }
    let path = uri.path_and_query().map_or("", |path| path.as_str());
    let is_whole = path.starts_with('/') && rules::is_plainly_sent(headers);
    if !is_whole {
        return Err(Problem::new(
            StatusCode::BAD_REQUEST,
            "the request makes no sense",
        ));
    }
    if rules::size(headers) + path.len() > rules::MOST_OF_HEAD {
        return Err(Problem::new(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "the headers of the request are longer than 32 KiB: delete the cookies of this \
             address and those above it, and try again",
        ));
    }
    Ok(())
}

/// A request as the program gets it.
struct ToProgram {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Arc<Mutex<Given>>,
    is_websocket: bool,
}

impl ToProgram {
    fn of(request: Request, origin: &str, to: &Admitted) -> Result<ToProgram, Problem> {
        let (parts, body) = request.into_parts();
        let Parts {
            method,
            uri,
            headers,
            ..
        } = parts;
        let is_websocket = rules::is_websocket(&method, &headers);
        if is_websocket && !body.is_end_stream() {
            return Err(Problem::new(
                StatusCode::BAD_REQUEST,
                "the request makes no sense",
            ));
        }
        let has_length = headers.contains_key(header::CONTENT_LENGTH);
        let headers = rules::to_program(headers, origin, to.number, &to.held_back);
        let mut headers = headers.map_err(|_| {
            Problem::new(
                StatusCode::BAD_REQUEST,
                "this has a token for the service, which no program on a port may have",
            )
        })?;
        // Said once, and by whoever writes the body.
        match body.size_hint().exact() {
            Some(length) if has_length || length > 0 => {
                headers.insert(header::CONTENT_LENGTH, length.into());
            }
            Some(_) => {}
            None => {
                let pieces = HeaderValue::from_static("chunked");
                headers.insert(header::TRANSFER_ENCODING, pieces);
            }
        }
        let connection = match is_websocket {
            true => "Upgrade",
            false => "close",
        };
        headers.insert(header::CONNECTION, HeaderValue::from_static(connection));
        if is_websocket {
            let to = HeaderValue::from_static("websocket");
            headers.insert(header::UPGRADE, to);
        }
        // Without the host that an address in full has.
        let path = uri.into_parts().path_and_query;
        let path = path.ok_or(Problem::new(
            StatusCode::BAD_REQUEST,
            "the request makes no sense",
        ))?;
        Ok(ToProgram {
            method,
            uri: Uri::from(path),
            headers,
            body: Arc::new(Mutex::new(Given {
                is_over: body.is_end_stream(),
                body,
                is_touched: false,
            })),
            is_websocket,
        })
    }

    fn request(&self, clock: &Clock) -> hyper::Request<Pieces> {
        let mut request = hyper::Request::new(Pieces {
            given: self.body.clone(),
            clock: clock.clone(),
        });
        *request.method_mut() = self.method.clone();
        *request.uri_mut() = self.uri.clone();
        *request.headers_mut() = self.headers.clone();
        request
    }

    /// Whether a program may have a part of the body that nobody has any more.
    fn is_touched(&self) -> bool {
        given(&self.body).is_touched
    }
}

/// The program's answer has begun.
struct Reached {
    answer: hyper::Response<Incoming>,
    /// Moves the bytes, and ends with the connection to the program.
    work: Work,
    clock: Clock,
    /// Set before the answer ends because the way to the program broke off.
    is_broken: Arc<AtomicBool>,
    room: PortRoom,
}

type Work = Pin<Box<dyn Future<Output = ChannelEnd> + Send>>;

/// Finds the program and asks it, once.
async fn reach(state: &AppState, to: &Admitted, request: ToProgram) -> Result<Reached, Problem> {
    let agent = state.hub.agent(to.system);
    let agent = agent.map_err(|error| match error {
        ApiError::Shut(why) => Problem::later(why),
        _ => AgentError::NotConnected.into(),
    })?;
    let used = state.ports_used.by(to.system, to.kind);
    let mut failed: Option<Way> = None;
    let mut room: Option<PortRoom> = None;
    for _ in 0..TRIES {
        let way = state.programs.way(&agent, to.system, to.number, failed);
        let way = timeout(FOR_WAY, way).await;
        let way = way.unwrap_or(Err(AgentError::TimedOut))?;
        let way = way.ok_or_else(Problem::nothing_listens)?;
        let stream_room = match &room {
            Some(room) => room.clone(),
            None => {
                let rooms = state.hub.ports();
                let found = rooms.stream(to.owner, request.is_websocket, FOR_STREAM);
                room.insert(found.await?).clone()
            }
        };
        let called = call(&agent, to.number, way, &request, stream_room, used.clone()).await;
        // Cut off by the door, it is not the program's fault.
        agent.is_let_in()?;
        match called? {
            Some(reached) => return Ok(reached),
            None => failed = Some(way),
        }
        if request.is_touched() {
            // The next request goes the right way.
            let next = state.programs.way(&agent, to.system, to.number, failed);
            let _ = timeout(FOR_WAY, next).await;
            break;
        }
    }
    Err(Problem::new(
        StatusCode::BAD_GATEWAY,
        "the program was not reached: it may just be starting; try again",
    ))
}

/// Asks the program there. `None` if nobody was reached.
async fn call(
    agent: &AgentClient,
    port: u16,
    way: Way,
    request: &ToProgram,
    room: PortRoom,
    used: Last,
) -> Result<Option<Reached>, Problem> {
    let channel = agent
        .dial_in(room.clone(), port, way.at, LONGEST_WAY)
        .await?;
    let (near, far) = tokio::io::duplex(PIPE);
    let handshake = http1::Builder::new()
        .max_buf_size(rules::MOST_OF_HEAD)
        .max_header_size(rules::MOST_OF_HEAD)
        .max_headers(rules::MOST_HEADERS)
        .handshake(TokioIo::new(near))
        .await;
    let (mut sender, connection) = handshake.map_err(|_| Problem::unreadable())?;
    let is_broken = Arc::new(AtomicBool::new(false));
    let broken = is_broken.clone();
    let mut work: Work = Box::pin(async move {
        let joined = async {
            let end = channel.join(far).await;
            // Before hyper is asked again, which then sees the end.
            broken.store(end == ChannelEnd::BrokenOff, Ordering::SeqCst);
            end
        };
        let (end, _) = tokio::join!(joined, connection.with_upgrades());
        end
    });
    let clock = Clock::new(used);
    let mut asked = request.request(&clock);
    let (early, too_many) = (AtomicUsize::new(0), Arc::new(Notify::new()));
    let says = too_many.clone();
    hyper::ext::on_informational(&mut asked, move |_| {
        if early.fetch_add(1, Ordering::Relaxed) == MOST_EARLY {
            says.notify_one();
        }
    });
    let mut answer = pin!(sender.send_request(asked));
    let mut end = None;
    let answer = loop {
        tokio::select! {
            biased;
            answer = &mut answer => break answer,
            () = too_many.notified() => return Err(Problem::unreadable()),
            how = &mut work, if end.is_none() => end = Some(how),
            () = clock.quiet_for(FOR_HEAD) => return Err(Problem::silent()),
        }
    };
    let error = match answer {
        Ok(answer) => {
            // It is not to be asked again once it has ended.
            if end.is_some() {
                work = Box::pin(async { ChannelEnd::Closed });
            }
            return Ok(Some(Reached {
                answer,
                work,
                clock,
                is_broken,
                room,
            }));
        }
        Err(error) => error,
    };
    if end.is_none() {
        end = timeout(LAST_WORDS, work).await.ok();
    }
    if end == Some(ChannelEnd::Unreached) {
        return Ok(None);
    }
    Err(match error.is_parse_too_large() {
        true => Problem::new(
            StatusCode::BAD_GATEWAY,
            "the headers of the program's answer are longer than 32 KiB, or more than 100",
        ),
        false => Problem::unreadable(),
    })
}

/// Whether an answer goes on as a WebSocket and as nothing else.
fn is_the_websocket(headers: &HeaderMap) -> bool {
    let mut to = headers.get_all(header::UPGRADE).iter();
    let is_one = |to: &HeaderValue| to.as_bytes().eq_ignore_ascii_case(b"websocket");
    matches!((to.next(), to.next()), (Some(to), None) if is_one(to))
}

/// When something passed last, in either direction: here, and at any port of the system.
#[derive(Clone)]
struct Clock {
    here: Last,
    system: Last,
}

impl Clock {
    fn new(system: Last) -> Clock {
        Clock {
            here: Last::now(),
            system,
        }
    }

    fn begin_anew(&self) {
        self.here.is_now();
        self.system.is_now();
    }

    /// Returns once nothing has passed for so long.
    async fn quiet_for(&self, time: Duration) {
        loop {
            let until = self.here.get() + time;
            if Instant::now() >= until {
                return;
            }
            sleep_until(until).await;
        }
    }
}

/// The body of a request. It is there for another try as long as nothing was taken of it.
struct Given {
    body: Body,
    is_touched: bool,
    /// The program's side has all of it.
    is_over: bool,
}

fn given(body: &Mutex<Given>) -> MutexGuard<'_, Given> {
    body.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the program gets of it, without what comes after a body.
struct Pieces {
    given: Arc<Mutex<Given>>,
    clock: Clock,
}

impl HttpBody for Pieces {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let mut given = given(&self.given);
        let piece = ready!(Pin::new(&mut given.body).poll_frame(cx));
        given.is_touched |= piece.is_some();
        given.is_over = piece.is_none() || given.body.is_end_stream();
        self.clock.begin_anew();
        Poll::Ready(only_data(piece))
    }

    fn is_end_stream(&self) -> bool {
        given(&self.given).body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        given(&self.given).body.size_hint()
    }
}

/// The body of an answer, on its way to the browser.
struct FromProgram {
    body: Incoming,
    /// Whether the way to the program broke off, if the body cannot tell.
    is_broken: Option<Arc<AtomicBool>>,
    clock: Clock,
    _keeper: Keeper,
    _room: Option<Room>,
}

impl HttpBody for FromProgram {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let piece = ready!(Pin::new(&mut self.body).poll_frame(cx));
        self.clock.begin_anew();
        let is_broken = |is: Arc<AtomicBool>| is.load(Ordering::SeqCst);
        if piece.is_none() && self.is_broken.take().is_some_and(is_broken) {
            // Or a browser takes the half for the whole, and keeps it.
            let error = axum::Error::new("the way to the program broke off");
            return Poll::Ready(Some(Err(error)));
        }
        Poll::Ready(only_data(
            piece.map(|piece| piece.map_err(axum::Error::new)),
        ))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// Headers after a body are dropped. Nothing comes after them.
fn only_data<E>(piece: Option<Result<Frame<Bytes>, E>>) -> Option<Result<Frame<Bytes>, E>> {
    piece.filter(|piece| !matches!(piece, Ok(frame) if frame.is_trailers()))
}

/// Ends the connection to the program once nobody wants its answer any more.
struct Keeper(tokio::task::AbortHandle);

impl Drop for Keeper {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Copies between the two ends of a WebSocket until one of them has ended. Nobody looks at
/// what it is.
async fn join(browser: OnUpgrade, program: OnUpgrade, clock: &Clock) {
    let Ok((browser, program)) = tokio::try_join!(browser, program) else {
        return;
    };
    clock.begin_anew();
    let halves = |end: Upgraded| split(TokioIo::new(end));
    let (from_browser, mut to_browser) = halves(browser);
    let (from_program, mut to_program) = halves(program);
    tokio::select! {
        () = copy(from_program, &mut to_browser, clock) => {}
        () = copy(from_browser, &mut to_program, clock) => {}
    }
    let _ = timeout(LAST_WORDS, to_browser.shutdown()).await;
}

async fn copy(mut from: impl AsyncRead + Unpin, to: &mut (impl AsyncWrite + Unpin), clock: &Clock) {
    let mut piece = vec![0; PIECE];
    while let Ok(count @ 1..) = from.read(&mut piece).await {
        clock.begin_anew();
        let taken = async {
            to.write_all(&piece[..count]).await?;
            to.flush().await
        };
        // One that takes nothing is not just silent, and it hides whether the other is there.
        if !matches!(timeout(QUIET, taken).await, Ok(Ok(()))) {
            return;
        }
        clock.begin_anew();
    }
}

/// Whether a browser wants to show the answer as a page of its own. Older ones do not say.
fn is_whole_page(headers: &HeaderMap) -> bool {
    let mut kinds = headers.get_all(KIND).iter();
    kinds.all(|kind| kind == "document")
}

/// Whether somebody will look at the answer.
fn wants_a_page(headers: &HeaderMap) -> bool {
    let mut kinds = headers.get_all(KIND).iter().peekable();
    if kinds.peek().is_none() {
        let accepts = headers.get(header::ACCEPT).map(HeaderValue::as_bytes);
        return accepts.is_some_and(|accepts| accepts.starts_with(b"text/html"));
    }
    kinds.any(|kind| kind == "document" || kind == "iframe" || kind == "frame")
}

/// Sends the browser to the service, to come back to `path` with a code. Asks no database,
/// so nobody can find out from it which names there are.
fn lead(
    state: &AppState,
    name: &PortName,
    headers: &HeaderMap,
    path: &str,
) -> Result<Response, ApiError> {
    let public_url = &state.config.public_url;
    let asked = ask(headers, public_url)?;
    let path = if rules::is_safe_path(path) { path } else { "/" };
    let public = public_url.as_str().trim_end_matches('/');
    let to = format!(
        "{public}/port#{}.{}{path}",
        name.as_str(),
        asked.hash.in_fragment()
    );
    let mut to = HeaderValue::try_from(to).map_err(|_| ApiError::NotFound)?;
    to.set_sensitive(true);
    let headers = [(header::LOCATION, to), (header::SET_COOKIE, asked.cookie)];
    Ok((StatusCode::SEE_OTHER, headers).into_response())
}

/// Takes a code, and lets the browser in. Its page is the service's own, at this address.
async fn enter(state: &AppState, name: &PortName, request: Request) -> Result<Response, ApiError> {
    let domain = state.config.ports_domain.as_ref();
    let origin = domain.ok_or(ApiError::NotFound)?.origin(name);
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let is_own = matches!((origins.next(), origins.next()), (Some(one), None) if *one == *origin);
    if !is_own {
        return Err(ApiError::Unauthenticated);
    }
    let trusted = &state.config.trusted_proxies;
    let address = client_address::from_request(request.extensions(), request.headers(), trusted);
    let (parts, body) = request.into_parts();
    let body = timeout(state.body_timeout, to_bytes(body, LONGEST_BODY)).await;
    let body = body.map_err(|_| ApiError::Timeout)?;
    let code = body
        .ok()
        .and_then(|body| Code::parse(std::str::from_utf8(&body).ok()?));
    // There is nothing to look up for what has another form.
    let code = code.ok_or(ApiError::Unauthenticated)?;
    let place = state.ports.may_try(name, &code, address)?;
    let config = state.config.clone();
    let (at, given) = (name.clone(), Arc::new(code));
    let code = given.clone();
    let work = move |mut tx| async move {
        let public_url = &config.public_url;
        let token = redeem(&mut tx, &at, &code, &parts.headers, public_url, Utc::now()).await?;
        Ok((token, tx))
    };
    let name = name.clone();
    let then = move |state: &AppState, token: &Option<PortToken>| {
        state.ports.tried(&name, &given, address, token.as_ref());
        drop(place);
    };
    let token = state.ports.change(state, work, then).await?;
    let token = token.ok_or(ApiError::Unauthenticated)?;
    let config = &state.config;
    let cookie = token.cookie(config.session_max_age, &config.public_url);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}
