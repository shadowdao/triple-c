//! Terminals on a system, and the browsers attached to them.
//!
//! An attached terminal is a WebSocket. Its binary messages are what is typed
//! and shown, its text messages control: so nothing a terminal prints can pass
//! for control. The browser is told how it ended by the close code, since a
//! page cannot see the answer to an upgrade that was refused.
//!
//! What is typed is no use of the session: a browser's terminal also sends
//! answers by itself, and attaches again by itself. The page says when a
//! person did something.
//!
//! One task sees to each. At most 256 KiB wait in it in either direction: a
//! message from one side, what is in the pipe between them, and a piece on its
//! way to the other side.
//!
//! As much again can be on its way to the browser, until its page says that it
//! has shown it. The buffers of the kernel and of a proxy would take megabytes,
//! which on a slow link means minutes, and so would the page's own, if it draws
//! more slowly than it receives. The answers to pings do not count for that:
//! the browser gives them, whatever its page does.

use std::convert::Infallible;
use std::future::{pending, Future};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{split, AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::{oneshot, watch};
use tokio::time::{
    interval_at, sleep, sleep_until, timeout, timeout_at, Instant, MissedTickBehavior,
};
use uuid::Uuid;

use super::connect::{goodbye, Close, OWN_FAULT, STOPPING};
use super::extract::{check_text, parameters, ApiJson, Id};
use super::limit::Attaching;
use crate::activity::{self, Actor, Entry, Outcome};
use crate::agent::{AgentClient, AgentError, Attached, Output, TerminalOutput, MAX_PIECE};
use crate::auth::{self, authorize_change, session, Access, CurrentUser};
use crate::bedrock;
use crate::conversations::{self, Conversations};
use crate::error::ApiError;
use crate::hub::TerminalRoom;
use crate::injection::Choice;
use crate::jobs::{self, JobKind};
use crate::machines;
use crate::notes;
use crate::pages;
use crate::pictures;
use crate::serve::Place;
use crate::settings::Mode;
use crate::ssh_keys::on_system;
use crate::systems::{self, System, SystemId};
use crate::terminals::{self, Kind, TerminalId, MAX_NAME, MOST_ATTACHED, MOST_PER_SYSTEM};
use crate::updates::door::Shut;
use crate::voice;
use crate::AppState;
use crate::{git_access, injection};

/// The largest message from a browser.
const MAX_MESSAGE: usize = 64 * 1024;
/// The largest message to one, and piece of what is typed. Small, so that a
/// slow browser is seen to take something.
const PIECE: usize = 16 * 1024;
/// What waits in the pipe, in each direction.
const PIPE: usize = 256 * 1024 - MAX_PIECE - PIECE;
/// The most that was sent to a browser and that its page has not shown. The
/// page says so at least after every 32 KiB.
const ON_THE_WAY: u64 = 256 * 1024;
/// The most columns or rows.
const MAX_SIZE: u16 = 1000;

/// The browser must sign in again.
pub(super) const OVER: Close = (4401, "the session is over");
/// It must not try again.
pub(super) const GONE: Close = (4404, "the terminal is gone");
/// An admin has forbidden calls.
pub(super) const OFF: Close = (4403, "voice calls are not allowed");
/// It may try again.
pub(super) const LOST: Close = (4503, "the system is not connected");
/// The same: its agent does not listen yet.
pub(super) const NOT_YET: Close = (4425, "the workspace is still starting");
/// The same: nobody gets in before its updates are installed.
const SHUT: Close = (4423, "the system is being updated");
/// Somebody detached it, as with `tmux detach`. The terminal is still there,
/// but attaching again by itself would undo what was asked for.
const DETACHED: Close = (4410, "detached from the terminal");
/// It may try again later.
const BUSY: Close = (1013, "too many attempts");
/// The same: the user has too much open already.
const TOO_MUCH: Close = (4429, "too much is going on on your systems");
/// The same: all users together have.
pub(super) const FULL: Close = (4513, "the service is full");

/// How long the parts of an attached terminal may take.
#[derive(Debug, Clone, Copy)]
pub struct TerminalTiming {
    /// How long it is from one look at the session to the next.
    pub check_every: Duration,
    /// How long a terminal goes on if nobody can say whether it may.
    pub unchecked: Duration,
    /// How long it is from one ping to the browser to the next. `timeout tunnel`
    /// of the proxies depends on it: see `web/tls/haproxy.cfg`.
    pub ping_every: Duration,
    /// How long nothing may come from a browser, not even answers to pings.
    pub silent: Duration,
    /// How long a browser may take nothing of what is sent to it, and how long
    /// it has for all that is left once the terminal has ended.
    pub stuck: Duration,
}

impl Default for TerminalTiming {
    fn default() -> TerminalTiming {
        TerminalTiming {
            check_every: Duration::from_secs(10),
            unchecked: Duration::from_secs(30),
            ping_every: Duration::from_secs(25),
            silent: Duration::from_secs(60),
            stuck: Duration::from_secs(60),
        }
    }
}

/// The `{id}` and `{terminal}` of the path. One that is not an id names
/// nothing.
pub struct Named(pub(super) SystemId, pub(super) TerminalId);

impl<S: Send + Sync> FromRequestParts<S> for Named {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let Path((system, terminal)) = Path::<(Uuid, Uuid)>::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::NotFound)?;
        Ok(Named(SystemId(system), TerminalId(terminal)))
    }
}

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let terminals = terminals::list(&state.hub.agent(system.id)?).await?;
    Ok(Json(json!(terminals)))
}

/// The conversations that a new terminal can go on with.
pub async fn conversations(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Conversations>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let found = conversations::list(&state.hub.agent(system.id)?).await?;
    Ok(Json(found))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    kind: Kind,
    name: String,
    /// The system's if absent.
    #[serde(default)]
    backend: Choice,
    /// What the settings say if absent. Only for Claude Code.
    permission_mode: Option<Mode>,
    /// The conversation to go on with. Only for Claude Code.
    conversation: Option<Uuid>,
}

pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let New {
        kind,
        name,
        backend,
        permission_mode,
        conversation,
    } = new;
    if conversation.is_some() && kind != Kind::Claude {
        let reason = "conversation is only for a terminal of Claude Code";
        return Err(ApiError::Invalid(reason.into()));
    }
    if permission_mode.is_some() && kind != Kind::Claude {
        let reason = "permission_mode is only for a terminal of Claude Code";
        return Err(ApiError::Invalid(reason.into()));
    }
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    // Until it is ready its disk is new, and may be destroyed.
    let machine = machines::find(&state.pool, system.id).await?;
    if machine.is_some_and(|machine| !machine.data_ready) {
        return Err(ApiError::Conflict("the system is not ready yet".into()));
    }
    check_text("name", &name, MAX_NAME)?;
    state
        .activity_limit
        .change(user.id, Instant::now().into_std())?;
    let terminal = TerminalId(Uuid::new_v4());
    let turn = state.terminals.turn(system.id).await;
    let agent = state.hub.agent(system.id)?;
    if terminals::list(&agent).await?.len() >= MOST_PER_SYSTEM {
        let message = format!("there are already {MOST_PER_SYSTEM} terminals on this system");
        return Err(ApiError::Conflict(message));
    }
    // While it is our turn: of two that ask for the same one, the second sees the first.
    let continues = match conversation {
        Some(id) => {
            let found = conversations::find(&agent, id).await?;
            let found = found.ok_or_else(|| {
                ApiError::Conflict("this conversation is not there any more".into())
            })?;
            // Claude Code would only warn, and go on in both without the work of the other.
            if found.open.is_some() {
                let message = "this conversation is open already on this system";
                return Err(ApiError::Conflict(message.into()));
            }
            Some(found.to_continue())
        }
        None => None,
    };
    let (git_problem, ssh_key_problem, backend_problem, settings_problem, memory_problem) =
        see_through(async move {
            let _turn = turn;
            let (actor, system) = authorize(&state, &user, system.id).await?;
            // What they may use now, and not a moment longer than it takes.
            let owner = system.owner_id;
            let now = Utc::now();
            let given = injection::for_terminal(
                &state,
                owner,
                system.id,
                kind,
                backend,
                permission_mode,
                now,
            );
            let mut given = given.await?;
            let git_problem = git_access::sync(&agent, &given.git).await?;
            let ssh_key_problem = on_system::sync(&agent, &given.ssh_keys).await?;
            let settings_problem = given.settings.put(&agent, &mut given.env).await?;
            // Before it starts, for what asks for a page at once.
            pages::put(&agent).await;
            let more = async {
                bedrock::give(&state, &system, terminal, kind, &mut given).await?;
                match kind {
                    Kind::Claude => {
                        notes::give(&state, &agent, &system, terminal, &mut given).await
                    }
                    Kind::Bash | Kind::Setup => Ok(None),
                }
            };
            let memory_problem = match more.await {
                Ok(problem) => problem,
                Err(error) => {
                    // There may be a credential already.
                    auth::terminal::ended(&state.pool, system.id, terminal).await;
                    return Err(error);
                }
            };
            let backend_problem = given.backend_problem;
            if kind == Kind::Claude {
                let now = Utc::now();
                state.reports.opens(system.id, terminal, &name, now);
            }
            let continues = continues.as_ref();
            let created = terminals::create(&agent, terminal, kind, continues, &name, &given).await;
            // An admin may have changed the rules since they were looked up.
            let created = match created {
                Ok(()) => given.settings.check_still(&state.pool).await,
                Err(error) => Err(error.into()),
            };
            drop(given);
            let result = match created {
                Ok(()) => Outcome::Ok,
                Err(_) => {
                    // It may run all the same, if only the answer was lost.
                    let _ = terminals::end(&agent, terminal).await;
                    auth::terminal::ended(&state.pool, system.id, terminal).await;
                    Outcome::Failed
                }
            };
            let entry = entry(actor, "create_terminal", &system, terminal, kind, result);
            if let Err(error) = record(&state, entry).await {
                tracing::error!("the creation of terminal {} is not recorded", terminal.0);
                // The log must know of every terminal there is.
                let _ = terminals::end(&agent, terminal).await;
                auth::terminal::ended(&state.pool, system.id, terminal).await;
                return Err(error);
            }
            created?;
            Ok((
                git_problem,
                ssh_key_problem,
                backend_problem,
                settings_problem,
                memory_problem,
            ))
        })
        .await?;
    let created = json!({
        "id": terminal,
        "git_problem": git_problem,
        "ssh_key_problem": ssh_key_problem,
        "backend_problem": backend_problem,
        "settings_problem": settings_problem,
        "memory_problem": memory_problem,
    });
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn end(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
) -> Result<StatusCode, ApiError> {
    let system = systems::find(&state.pool, &user, system).await?;
    state
        .activity_limit
        .change(user.id, Instant::now().into_std())?;
    // Whatever the system answers, and if it is not connected: whoever has got into it
    // could see to that.
    auth::terminal::ended(&state.pool, system.id, terminal).await;
    let agent = state.hub.agent(system.id)?;
    let found = terminals::find(&agent, terminal).await?;
    let kind = found.ok_or(ApiError::NotFound)?;
    see_through(async move {
        let (actor, system) = authorize(&state, &user, system.id).await?;
        let ended = terminals::end(&agent, terminal).await;
        if ended.is_ok() {
            state.reports.closed(system.id, terminal);
        }
        let result = match ended {
            Ok(true) => Outcome::Ok,
            // It ended by itself just now.
            Ok(false) => return Err(ApiError::NotFound),
            Err(_) => Outcome::Failed,
        };
        let entry = entry(actor, "end_terminal", &system, terminal, kind, result);
        if let Err(error) = record(&state, entry).await {
            tracing::error!("the end of terminal {} is not recorded", terminal.0);
            return Err(error);
        }
        ended?;
        // It is ended, whatever becomes of its pictures.
        tokio::spawn(async move { pictures::forget(&agent, terminal).await });
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// Does `what` to its end, even if the client hangs up meanwhile: otherwise
/// something could be done and not recorded.
pub(super) async fn see_through<T: Send + 'static>(
    what: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    let done = tokio::spawn(what).await;
    done.context("what was done on a system broke off")?
}

/// Whether the user may do something to the system now. It is done after this:
/// no transaction may wait for a system, which can take as long as it likes.
pub(super) async fn authorize(
    state: &AppState,
    user: &CurrentUser,
    system: SystemId,
) -> Result<(Actor, System), ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot check a user")?;
    let user = authorize_change(&mut tx, user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, system).await?;
    tx.commit().await.context("cannot check a user")?;
    Ok((user.into(), system))
}

/// Never the terminal's name, nor anything else that the system said.
fn entry(
    actor: Actor,
    action: &'static str,
    system: &System,
    terminal: TerminalId,
    kind: Kind,
    result: Outcome,
) -> Entry {
    Entry {
        actor,
        action,
        target: Some(system.target()),
        result,
        detail: json!({ "terminal": terminal, "kind": kind }),
    }
}

pub(super) async fn record(state: &AppState, entry: Entry) -> Result<(), ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot record activity")?;
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot record activity")?;
    Ok(())
}

/// The size of a terminal. A browser says it when it attaches and when it
/// changes.
#[derive(Debug, Clone, Copy, Deserialize)]
struct Size {
    cols: u16,
    rows: u16,
}

impl Size {
    fn checked(self) -> Option<Size> {
        let is_good = |length| (1..=MAX_SIZE).contains(&length);
        (is_good(self.cols) && is_good(self.rows)).then_some(self)
    }

    fn from_query(query: Option<String>) -> Result<Size, ApiError> {
        let parameters = parameters(query);
        let read = |name| parameters.get(name)?.parse().ok();
        let size = read("cols").zip(read("rows"));
        let size = size.and_then(|(cols, rows)| Size { cols, rows }.checked());
        size.ok_or_else(|| {
            ApiError::Invalid(format!(
                "cols and rows must be numbers from 1 to {MAX_SIZE}"
            ))
        })
    }
}

/// A text message from the browser. Any other is ignored.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Control {
    Resize(Size),
    /// A person did something. The page says so at most once a minute.
    Used,
    /// A person has the terminal before them: the page is in front. It says so
    /// when they come, when they leave, and if there is something new meanwhile.
    Seen,
    /// How much of the output the page has shown since it was attached, all
    /// together.
    Shown {
        bytes: u64,
    },
}

/// Attaches a browser to a terminal.
pub async fn attach(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    RawQuery(query): RawQuery,
    place: Option<Extension<Place>>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    // First, so that nobody else learns anything about it.
    let system = systems::find(&state.pool, &user, system).await?.id;
    let size = Size::from_query(query)?;
    let upgrade = upgrade.map_err(|_| ApiError::Invalid("this is not a WebSocket".into()))?;
    // A browser that leaves while it is being attached is noticed only after
    // that, and keeps its place until then: for up to about 35 seconds, if the
    // system does not answer.
    let attached = state.terminals.take(user.id).ok_or_else(|| {
        ApiError::Conflict(format!(
            "you are already attached to {MOST_ATTACHED} terminals"
        ))
    })?;
    let place = place.map(|Extension(place)| place).unwrap_or_default();
    let attached = Arc::new(attached);
    place.keep(attached.clone());
    let open = state.sockets.token();
    let upgrade = upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(4 * PIECE);
    Ok(upgrade.on_upgrade(async move |socket| {
        let right = Right {
            state: &state,
            user: &user,
            system,
            calls: false,
        };
        let terminal = Wanted {
            right,
            terminal,
            size,
        };
        let (mut sink, mut stream) = socket.split();
        // Whatever it counts as, it does until its socket is closed: how long
        // that takes is up to the browser.
        let count = |room| place.becomes((room, attached));
        let close = terminal.keep(&mut sink, &mut stream, count).await;
        if let (Some(close), Ok(socket)) = (close, sink.reunite(stream)) {
            // On a slow link it may still be reading what was shown last: its
            // socket has a little more time.
            goodbye(socket, close, state.connect_timing.goodbye, || {}).await;
        }
        drop(open);
    }))
}

/// When a person did something that the session does not know of yet.
pub(super) type Used = watch::Sender<Option<DateTime<Utc>>>;

/// What has to stay so for as long as somebody is joined to a system: with a terminal, or with
/// the sound of a call.
#[derive(Clone, Copy)]
pub(super) struct Right<'a> {
    pub state: &'a AppState,
    pub user: &'a CurrentUser,
    pub system: SystemId,
    /// Whether they have to be allowed to call besides.
    pub calls: bool,
}

impl Right<'_> {
    /// Whether that is still so.
    pub(super) async fn check(&self) -> Result<(), ApiError> {
        let pool = &self.state.pool;
        if !session::still_valid(pool, &self.user.session, Utc::now()).await? {
            return Err(ApiError::Unauthenticated);
        }
        systems::find(pool, self.user, self.system).await?;
        if self.calls && !voice::rule_of(pool, self.user.id).await?.calls {
            return Err(ApiError::Forbidden);
        }
        Ok(())
    }

    /// Looks at the session from time to time, and returns once it is over or
    /// could not be looked at for too long. It also notes the use of it.
    pub(super) async fn watch(&self, used: &Used) -> Close {
        let timing = self.state.terminal_timing;
        // The guard has just let the user in.
        let mut sure = Instant::now();
        loop {
            let give_up = sure + timing.unchecked;
            let start = Instant::now();
            sleep_until(give_up.min(start + timing.check_every)).await;
            let asked = Instant::now();
            if asked >= give_up {
                return OVER;
            }
            let look = async {
                if let Some(at) = used.send_replace(None) {
                    session::touch(&self.state.pool, &self.user.session, at).await?;
                }
                self.check().await
            };
            match timeout_at(give_up, look).await {
                Ok(Ok(())) => sure = asked,
                Ok(Err(ApiError::Unauthenticated)) | Err(_) => return OVER,
                Ok(Err(ApiError::NotFound)) => return GONE,
                Ok(Err(ApiError::Forbidden)) => return OFF,
                Ok(Err(ApiError::Internal(cause))) => tracing::warn!("{cause:#}"),
                Ok(Err(_)) => {}
            }
        }
    }

    /// How to close when the system is gone. Blocking a user also ends the
    /// connections of their systems, and must not look like that.
    pub(super) async fn lost(&self) -> Close {
        match timeout(self.state.connect_timing.goodbye, self.check_lost()).await {
            Ok(Err(ApiError::Unauthenticated)) => OVER,
            Ok(Err(ApiError::NotFound)) => GONE,
            Ok(Err(ApiError::Forbidden)) => OFF,
            _ if self.is_shut() => SHUT,
            _ => LOST,
        }
    }

    /// If it has only just connected, it is asked in a moment.
    fn is_shut(&self) -> bool {
        let shut = self.state.hub.shut(self.system);
        shut.is_some_and(|why| why != Shut::Unknown)
    }

    /// As [`Self::check`], and a system that is being deleted counts as gone.
    async fn check_lost(&self) -> Result<(), ApiError> {
        self.check().await?;
        match jobs::unfinished(&self.state.pool, self.system).await? {
            Some(job) if job.kind == JobKind::Delete => Err(ApiError::NotFound),
            _ => Ok(()),
        }
    }
}

/// Who wants to be attached to what.
struct Wanted<'a> {
    right: Right<'a>,
    terminal: TerminalId,
    size: Size,
}

impl Wanted<'_> {
    /// Sees an attached terminal through. Returns how to close the browser's
    /// connection, or `None` if that is lost. The connection is one of requests
    /// until there is room for a terminal, which is given to `count`.
    async fn keep(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        stream: &mut SplitStream<WebSocket>,
        count: impl FnOnce(TerminalRoom),
    ) -> Option<Close> {
        let used = watch::Sender::new(None);
        let attached = async {
            // Kept to the end: what is still on its way to the browser when the
            // stream is gone counts too.
            let agent = self.right.state.hub.agent(self.right.system);
            let room = agent.and_then(|agent| Ok((agent.terminal_room()?, agent)));
            let (room, agent) = match room {
                Ok(room) => room,
                Err(ApiError::Unavailable(_) | ApiError::Shut(_)) => {
                    return Some(self.right.lost().await)
                }
                Err(error) => return Some(close_for(error)),
            };
            count(room.clone());
            match self.open(&agent, room.clone()).await {
                Ok(attached) => self.join(agent, attached, sink, stream, &used).await,
                Err(ApiError::Unavailable(_) | ApiError::Absent(_)) => {
                    Some(self.right.lost().await)
                }
                Err(ApiError::Starting(_)) => Some(match self.right.lost().await {
                    LOST => NOT_YET,
                    close => close,
                }),
                Err(ApiError::Shut(_)) => Some(self.right.lost().await),
                Err(error) => Some(close_for(error)),
            }
        };
        // Everything else is dropped at once when one of the first two is done.
        tokio::select! {
            biased;
            () = self.right.state.stopping.cancelled() => Some(STOPPING),
            close = self.right.watch(&used) => Some(close),
            close = attached => close,
        }
    }

    /// tmux says so too when it fails for another reason, for want of memory for example.
    /// So the credential of the terminal stays until the next look at the system, which
    /// tells the two apart.
    fn seems_gone(&self) {
        self.right
            .state
            .reports
            .closed(self.right.system, self.terminal);
    }

    /// Attaches to the terminal, if it is there.
    async fn open(&self, agent: &AgentClient, room: TerminalRoom) -> Result<Attached, ApiError> {
        let found = terminals::find(agent, self.terminal).await?;
        let Some(kind) = found else {
            self.seems_gone();
            return Err(ApiError::NotFound);
        };
        let (actor, system) =
            authorize(self.right.state, self.right.user, self.right.system).await?;
        // Not each time: a page attaches again by itself, and can do it as
        // often as it likes.
        let limit = &self.right.state.activity_limit;
        let what = Attaching::new(self.right.user, self.right.system, self.terminal);
        if limit.attach(what, Instant::now().into_std())? {
            let action = "attach_terminal";
            let entry = entry(actor, action, &system, self.terminal, kind, Outcome::Ok);
            record(self.right.state, entry).await?;
            limit.attached(what, Instant::now().into_std());
        }
        let Size { cols, rows } = self.size;
        Ok(terminals::attach(agent, room, self.terminal, cols, rows).await?)
    }

    /// Joins the terminal to the browser.
    async fn join(
        &self,
        agent: AgentClient,
        attached: Attached,
        sink: &mut SplitSink<WebSocket, Message>,
        stream: &mut SplitStream<WebSocket>,
        used: &Used,
    ) -> Option<Close> {
        let timing = self.right.state.terminal_timing;
        let (near, far) = tokio::io::duplex(PIPE);
        let (shown, typing) = split(near);
        let (size, sizes) = watch::channel(self.size);
        let (heard, answers) = watch::channel(Heard {
            at: Instant::now(),
            shown: 0,
        });
        let sent = AtomicU64::new(0);
        let (exited, exit) = oneshot::channel();
        let seen = || {
            let reports = &self.right.state.reports;
            reports.seen(self.right.system, self.terminal, Utc::now());
        };
        let on_system = async {
            let Ok(code) = run(&agent, attached, far, sizes).await else {
                return self.right.lost().await;
            };
            // `tmux detach` ends this too, and not the terminal.
            let end = match terminals::find(&agent, self.terminal).await {
                Ok(None) => {
                    // Whoever is attached is told.
                    self.seems_gone();
                    Ok(code)
                }
                Ok(Some(_)) => Err(DETACHED),
                Err(AgentError::Shut(_)) => return self.right.lost().await,
                Err(error) => match self.right.lost().await {
                    // Or there was no room to ask.
                    LOST => Err(close_for(error.into())),
                    close => return close,
                },
            };
            // The browser first gets what still waits for it.
            let _ = exited.send(end);
            // But it could take for ever over that.
            sleep(timing.stuck).await;
            end.err().unwrap_or(GONE)
        };
        // Each goes on until all of them are dropped. So none is ever stopped
        // half-way in sending something and then started again.
        tokio::select! {
            close = on_system => Some(close),
            close = show(sink, shown, &sent, exit, answers.clone(), timing) => close,
            () = receive(stream, typing, size, &sent, heard, used, seen) => None,
            () = silence(answers, timing.silent) => None,
        }
    }
}

pub(super) fn close_for(error: ApiError) -> Close {
    match error {
        ApiError::Unauthenticated => OVER,
        ApiError::NotFound => GONE,
        ApiError::Forbidden => OFF,
        ApiError::Unavailable(_) | ApiError::Absent(_) => LOST,
        ApiError::Starting(_) => NOT_YET,
        ApiError::Shut(_) => SHUT,
        ApiError::TooMany(_) => BUSY,
        ApiError::Busy(_) => TOO_MUCH,
        ApiError::Full => FULL,
        ApiError::Internal(cause) => {
            tracing::error!("cannot join somebody to a system: {cause:#}");
            OWN_FAULT
        }
        _ => OWN_FAULT,
    }
}

/// The system's side: moves bytes between the terminal and the pipe until the
/// terminal ends, and returns with what code. By then its stream is closed:
/// there are not many of them.
async fn run(
    agent: &AgentClient,
    attached: Attached,
    pipe: DuplexStream,
    mut sizes: watch::Receiver<Size>,
) -> Result<i64, AgentError> {
    let Attached {
        id,
        mut input,
        output,
    } = attached;
    let (mut typed, shown) = split(pipe);
    let typing = async {
        let mut piece = vec![0; PIECE];
        while let Ok(count @ 1..) = typed.read(&mut piece).await {
            let sent = input.send(Bytes::copy_from_slice(&piece[..count])).await;
            if sent.is_err() {
                break;
            }
        }
        // The output says how it ended.
        pending::<Infallible>().await
    };
    let resizing = async {
        while sizes.changed().await.is_ok() {
            let Size { cols, rows } = *sizes.borrow_and_update();
            // It may have ended just now. If not, the next one may work.
            let _ = agent.resize(&id, cols, rows).await;
        }
        pending::<Infallible>().await
    };
    tokio::select! {
        ended = print(output, shown) => ended,
        never = typing => match never {},
        never = resizing => match never {},
    }
}

/// Reads what the terminal shows for as long as there is room for it.
async fn print(
    mut output: TerminalOutput,
    mut pipe: WriteHalf<DuplexStream>,
) -> Result<i64, AgentError> {
    loop {
        match output.next().await? {
            Output::Data(data) => {
                let written = pipe.write_all(&data).await;
                written.map_err(|_| AgentError::Broken)?;
            }
            Output::Ended(code) => return Ok(code),
        }
    }
}

/// What came from the browser.
struct Heard {
    /// When anything last did.
    at: Instant,
    /// How much output its page has shown. Never more than was sent.
    shown: u64,
}

/// Sends the browser what the terminal shows, and pings. Returns when the
/// browser has everything and is to be closed, or takes nothing more. `sent`
/// is how much output there was. `exit` says with what code the terminal ended,
/// or how to close if it did not.
async fn show(
    sink: &mut SplitSink<WebSocket, Message>,
    mut pipe: ReadHalf<DuplexStream>,
    sent: &AtomicU64,
    exit: oneshot::Receiver<Result<i64, Close>>,
    mut answers: watch::Receiver<Heard>,
    timing: TerminalTiming,
) -> Option<Close> {
    let mut pings = interval_at(Instant::now() + timing.ping_every, timing.ping_every);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut send = async |message| {
        let sent = timeout(timing.stuck, sink.send(message)).await;
        sent.ok()?.ok()
    };
    let mut piece = vec![0; PIECE];
    loop {
        let on_the_way = sent.load(Ordering::Relaxed) - answers.borrow_and_update().shown;
        let room = PIECE.min((ON_THE_WAY - on_the_way) as usize);
        tokio::select! {
            biased;
            _ = pings.tick() => send(Message::Ping(Bytes::new())).await?,
            read = pipe.read(&mut piece[..room]), if room > 0 => match read {
                Ok(count @ 1..) => {
                    // First, or the page could have shown more than was sent.
                    sent.fetch_add(count as u64, Ordering::Relaxed);
                    let data = Bytes::copy_from_slice(&piece[..count]);
                    send(Message::Binary(data)).await?;
                }
                _ => break,
            },
            changed = answers.changed(), if room == 0 => changed.ok()?,
        }
    }
    let code = match exit.await.ok()? {
        Ok(code) => code,
        Err(close) => return Some(close),
    };
    let ended = json!({ "type": "ended", "code": code }).to_string();
    send(Message::Text(ended.into())).await?;
    Some(GONE)
}

/// Takes what the browser sends, until it is gone.
async fn receive(
    stream: &mut SplitStream<WebSocket>,
    mut pipe: WriteHalf<DuplexStream>,
    size: watch::Sender<Size>,
    sent: &AtomicU64,
    heard: watch::Sender<Heard>,
    used: &Used,
    seen: impl Fn(),
) {
    // After a close this goes on, which sends the answer to it.
    while let Some(Ok(message)) = stream.next().await {
        // Not only the answers to pings: they wait behind what is pasted.
        heard.send_modify(|heard| heard.at = Instant::now());
        match message {
            Message::Binary(data) => {
                // The terminal may have ended. The browser is about to hear.
                let _ = pipe.write_all(&data).await;
            }
            Message::Text(text) => match serde_json::from_str(&text) {
                Ok(Control::Resize(new)) => {
                    if let Some(new) = new.checked() {
                        size.send_replace(new);
                    }
                }
                Ok(Control::Seen) => seen(),
                Ok(Control::Used) => {
                    seen();
                    used.send_replace(Some(Utc::now()));
                }
                Ok(Control::Shown { bytes }) => {
                    // Whatever it claims, it cannot make room for what is not
                    // sent yet, nor take any back.
                    let shown = bytes.min(sent.load(Ordering::Relaxed));
                    heard.send_modify(|heard| heard.shown = heard.shown.max(shown));
                }
                Err(_) => {}
            },
            _ => {}
        }
        // Many small messages can come out of one read from the network.
        tokio::task::coop::consume_budget().await;
    }
}

/// Completes when nothing has come from the browser for `limit`.
async fn silence(mut answers: watch::Receiver<Heard>, limit: Duration) {
    loop {
        let last = answers.borrow_and_update().at;
        match timeout_at(last + limit, answers.changed()).await {
            Ok(Ok(())) => {}
            // Nobody listens any more.
            Ok(Err(_)) => pending().await,
            Err(_) => return,
        }
    }
}
