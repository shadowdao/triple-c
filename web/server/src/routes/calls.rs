//! Voice calls with Claude in a terminal: whether a system has what they need, and the sound.
//! See [`crate::calls`].
//!
//! The sound of a call is a WebSocket of its own, so that a long output of the terminal does not
//! hold it up. Its binary messages are pieces of sound in both directions, its text messages the
//! few words of [`FromPage`] and [`Said`], and everything else is ignored. The close code says
//! how it ended.
//!
//! While there is a call, all that files take of the system's connection is held back: see
//! [`AgentClient::is_called`]. That has to be said again and again, so it ends by itself with
//! the task here, whatever becomes of that.

use std::convert::Infallible;
use std::future::{pending, Future};
use std::time::Duration;

use anyhow::Context;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use bytes::Bytes;
use chrono::Utc;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{
    interval_at, sleep, sleep_until, timeout, timeout_at, Instant, MissedTickBehavior,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::connect::{goodbye, Close, STOPPING};
use super::extract::{parameters, Id};
use super::terminals::{
    authorize, close_for, record, see_through, Named, Right, Used, FULL, GONE, LOST, NOT_YET, OFF,
    OVER,
};
use crate::activity::{Actor, Entry, Outcome, Target};
use crate::agent::{AgentClient, Output, PipedInput, PipedOutput};
use crate::auth::CurrentUser;
use crate::calls::on_system::{self, Do};
use crate::calls::{
    self, Call, CallTiming, FromPage, Next, Press, Problem, Rate, Record, Records, Said, Way,
    MOST_TEXT, SOCKET,
};
use crate::error::ApiError;
use crate::hub::TerminalRoom;
use crate::memory::{NoPlace, Taken};
use crate::serve::Place;
use crate::systems::{self, SystemId};
use crate::terminals::{self, TerminalId};
use crate::{machines, voice, AppState};

pub(super) const FORBIDDEN: &str = "voice calls are not allowed: an admin can allow them";
/// The largest message from a browser: a piece of sound, or a word.
const MAX_MESSAGE: usize = 4 * 1024;
const _: () = assert!(MAX_MESSAGE >= calls::PIECE && MAX_MESSAGE >= MOST_TEXT);

/// The page has ended it, and it must not begin again by itself.
const ENDED: Close = (1000, "the call is over");
/// The same person calls from somewhere else, or has done so since this page had its call. It must
/// not try again, or the two would take the call from each other for ever.
const TAKEN: Close = (4409, "the call goes on elsewhere");
/// It must not try again.
const TOO_LONG: Close = (4408, "this call has lasted as long as one may");
/// The sound does not work in the system. The page was told more, if there is more to tell.
const FAILED: Close = (4502, "the sound does not work on the system");
/// The person's call before this one does not end.
const NOT_FREE: Close = (4429, "another call of yours has not ended yet");
/// Calls count among the changes that a person makes, of which there are only so many a minute.
/// A page that tries again by itself would use them up for all else that they do.
const TOO_OFTEN: Close = (4430, "too many changes: wait a minute");

/// Whether the person may call from this system, and if so whether it has what that needs.
pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    if !voice::rule_of(&state.pool, user.id).await?.calls {
        return Ok(Json(
            json!({ "allowed": false, "reason": FORBIDDEN, "sound": null }),
        ));
    }
    let look = on_system::see_to(&state.hub.agent(system.id)?, Do::Look).await?;
    Ok(Json(
        json!({ "allowed": true, "reason": null, "sound": look }),
    ))
}

/// Sees to it that the system has it. It may only begin to be installed: the page then asks how
/// it is.
pub async fn open(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    // Until it is ready its disk is new, and may be destroyed.
    let machine = machines::find(&state.pool, system.id).await?;
    if machine.is_some_and(|machine| !machine.data_ready) {
        return Err(ApiError::Conflict("the system is not ready yet".into()));
    }
    if !voice::rule_of(&state.pool, user.id).await?.calls {
        return Err(ApiError::Conflict(FORBIDDEN.into()));
    }
    let now = std::time::Instant::now();
    state.activity_limit.change(user.id, now)?;
    let agent = state.hub.agent(system.id)?;
    let limit = state.call_timing.database;
    see_through(async move {
        let (actor, system) = in_time(limit, authorize(&state, &user, system.id)).await?;
        // Before it is done, as it goes on by itself: the log must know of all that is installed.
        // Mostly all is there, and then nothing is done.
        let look = on_system::see_to(&agent, Do::Look).await?;
        if matches!(
            look.state,
            on_system::State::None | on_system::State::Failed
        ) {
            let entry = Entry {
                actor,
                action: "install_sound",
                target: Some(system.target()),
                result: Outcome::Ok,
                detail: json!({}),
            };
            // Nor may it begin when nobody remembers any more that they asked for it.
            in_time(limit, record(&state, entry)).await?;
        }
        let look = on_system::see_to(&agent, Do::Open).await?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "sound": look }))))
    })
    .await
}

/// What the address says: `call`, an ID that the page makes at each press of the button and names
/// again when it comes back, and `ago`, how many milliseconds that press is past. Without them it
/// is a press now.
fn press(state: &AppState, call: Option<String>, ago: Option<String>) -> Result<Press, ApiError> {
    let call = call.map_or(Ok(Uuid::new_v4()), |call| call.parse());
    let call = call.map_err(|_| ApiError::Invalid("call must be an ID".into()))?;
    let ago = ago.map_or(Ok(0), |ago| ago.parse());
    let ago = ago.map_err(|_| ApiError::Invalid("ago must be milliseconds".into()))?;
    Ok(state.calls.press(call, Duration::from_millis(ago)))
}

/// The sound of a call. Only for whoever may type into the terminal, and is allowed to call.
pub async fn sound(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    RawQuery(query): RawQuery,
    place: Option<Extension<Place>>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    // First, so that nobody else learns anything about it.
    let system = systems::find(&state.pool, &user, system).await?.id;
    let mut asked = parameters(query);
    let rate = asked.remove("rate");
    let rate = rate.map_or(Some(Rate::Full), |rate| Rate::read(&rate));
    let rate = rate.ok_or_else(|| ApiError::Invalid("rate must be 48000 or 24000".into()))?;
    let press = press(&state, asked.remove("call"), asked.remove("ago"))?;
    let upgrade = upgrade.map_err(|_| ApiError::Invalid("this is not a WebSocket".into()))?;
    let place = place.map(|Extension(place)| place).unwrap_or_default();
    let open = state.sockets.token();
    let upgrade = upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .read_buffer_size(SOCKET)
        .write_buffer_size(0)
        .max_write_buffer_size(SOCKET);
    Ok(upgrade.on_upgrade(async move |socket| {
        let right = Right {
            state: &state,
            user: &user,
            system,
            calls: true,
        };
        let wanted = Wanted {
            right,
            terminal,
            press,
            rate,
        };
        let (mut sink, mut stream) = socket.split();
        let count = |room| place.becomes(room);
        let mut start = None;
        let ways = (&mut sink, &mut stream);
        let (close, end) = wanted.keep(ways, count, &mut start).await;
        let closing = async {
            if let (Some(close), Ok(socket)) = (close, sink.reunite(stream)) {
                goodbye(socket, close, state.connect_timing.goodbye, || {}).await;
            }
        };
        // The page must know at once that nobody hears it any more, whatever becomes of the entry.
        // And that does not wait for a browser: the service may be stopping.
        tokio::join!(closing, wanted.record_end(start, end));
        drop(open);
    }))
}

/// Who wants to call in which terminal.
struct Wanted<'a> {
    right: Right<'a>,
    terminal: TerminalId,
    press: Press,
    rate: Rate,
}

/// What a call has before anything of it is in the system.
struct Admitted {
    agent: AgentClient,
    room: TerminalRoom,
    /// Until it is dropped the person has no other call, and there is one less for others.
    call: (Call, Taken),
    who: Who,
}

/// Who calls, and on what, for the activity log.
type Who = (Actor, Target);

/// The entry of a call's start while it is being written. That goes on when nobody waits for it
/// any more: it could be there already, and then the one of the end has to be too.
struct Start {
    who: Who,
    written: JoinHandle<Result<(), ApiError>>,
}

fn entry(action: &'static str, (actor, target): Who, detail: Value) -> Entry {
    Entry {
        actor,
        action,
        target: Some(target),
        result: Outcome::Ok,
        detail,
    }
}

/// Does something with the database, but not for ever: it can be that a table is locked, and
/// nothing else would end that.
async fn in_time<T>(
    limit: Duration,
    what: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    let done = timeout(limit, what).await;
    done.context("the database does not answer in time")?
}

/// What is known of a call at its end.
#[derive(Default)]
struct Known {
    input: Option<PipedInput>,
    facts: Facts,
    problem: Option<Problem>,
}

impl Wanted<'_> {
    /// Sees a call through. Returns how to close the browser's connection, or `None` if that is
    /// lost, and what there is to record of its end. Once there is room for a call the connection
    /// counts as `count` says. `start` is left if it ends while that is being written.
    async fn keep(
        &self,
        (sink, stream): (
            &mut SplitSink<WebSocket, Message>,
            &mut SplitStream<WebSocket>,
        ),
        count: impl FnOnce(TerminalRoom),
        start: &mut Option<Start>,
    ) -> (Option<Close>, Option<Entry>) {
        let used = watch::Sender::new(None);
        let admitted = async { self.admit(count, start).await.map_err(Some) };
        let admitted = match self.unless_over(&used, admitted).await {
            Ok(admitted) => admitted,
            Err(close) => {
                let who = start.as_ref().map(|start| start.who.clone());
                return (close, who.map(|who| self.end(who, Duration::ZERO, close)));
            }
        };
        let Admitted {
            agent,
            room,
            call: (call, seat),
            who,
        } = admitted;
        let begun = Instant::now();
        let mut known = Known::default();
        let ways = (&mut *sink, stream);
        let talk = self.talk((&agent, room), &call, ways, &used, &mut known);
        let talk = async { Err::<Infallible, _>(talk.await) };
        let Err(close) = self.unless_over(&used, talk).await;
        if let Some(problem) = known.problem {
            let text = Message::Text(Said::Problem { word: problem }.to_json().into());
            let _ = timeout(self.right.state.connect_timing.goodbye, sink.send(text)).await;
        }
        self.finish(&mut known, close).await;
        // Another call of the person waits for that, and nothing of this one is there any more.
        drop((known, seat, call));
        (close, Some(self.end(who, begun.elapsed(), close)))
    }

    fn end(&self, who: Who, lasted: Duration, close: Option<Close>) -> Entry {
        let detail = json!({
            "terminal": self.terminal,
            "seconds": lasted.as_secs(),
            "how": in_words(close),
        });
        entry("end_call", who, detail)
    }

    /// Records the end of a call whose start is recorded.
    async fn record_end(&self, start: Option<Start>, end: Option<Entry>) {
        let Some(end) = end else { return };
        if let Some(start) = start {
            if !matches!(start.written.await, Ok(Ok(()))) {
                return;
            }
        }
        if self.record(end).await.is_err() {
            tracing::error!(
                "the end of a call on {} is not recorded",
                self.right.system.0
            );
        }
    }

    fn record(&self, entry: Entry) -> impl Future<Output = Result<(), ApiError>> + Send + 'static {
        let state = self.right.state.clone();
        async move { in_time(state.call_timing.database, record(&state, entry)).await }
    }

    /// Does `what` as long as the person may, and the service goes on.
    async fn unless_over<T>(
        &self,
        used: &Used,
        what: impl Future<Output = Result<T, Option<Close>>>,
    ) -> Result<T, Option<Close>> {
        tokio::select! {
            biased;
            () = self.right.state.stopping.cancelled() => Err(Some(STOPPING)),
            close = self.right.watch(used) => Err(Some(close)),
            done = what => done,
        }
    }

    /// Whether they may have a call here now. If so it takes over from another one of theirs,
    /// and not before: a call that cannot be must not end one that is. Nor does it if the other
    /// one was asked for later, and this page only comes back. Its start is recorded
    /// then, before anything of it is in the system.
    async fn admit(
        &self,
        count: impl FnOnce(TerminalRoom),
        start: &mut Option<Start>,
    ) -> Result<Admitted, Close> {
        let Right { state, user, .. } = self.right;
        let admitted = async {
            // The rule too. What else could have changed since the request is asked below.
            self.right.check().await?;
            let agent = state.hub.agent(self.right.system)?;
            let found = terminals::find(&agent, self.terminal).await?;
            found.ok_or(ApiError::NotFound)?;
            let limit = state.call_timing.database;
            let (actor, system) = in_time(limit, authorize(state, user, self.right.system)).await?;
            let now = std::time::Instant::now();
            state.activity_limit.change(user.id, now)?;
            let room = agent.terminal_room()?;
            Ok((agent, room, (actor, system.target())))
        };
        let (agent, room, who) = match admitted.await {
            Ok(admitted) => admitted,
            Err(error) => return Err(self.why(error).await),
        };
        let begun = state.calls.begin(user.id, self.right.system, self.press);
        let call = begun.map_err(|_| TAKEN)?;
        let begins = async {
            let seat = match call.place(state.call_timing.takes_over).await {
                Ok(seat) => seat,
                Err(NoPlace::OfUser) => return Err(NOT_FREE),
                Err(NoPlace::AtAll) => {
                    state.hub.full().note("calls");
                    return Err(FULL);
                }
            };
            count(room.clone());
            let terminal = json!({ "terminal": self.terminal });
            let record = self.record(entry("start_call", who.clone(), terminal));
            let who = who.clone();
            let written = tokio::spawn(record);
            let written = &mut start.insert(Start { who, written }).written;
            let done = written.await;
            *start = None;
            match done
                .context("an entry was not written")
                .map_err(ApiError::from)
            {
                Ok(Ok(())) => Ok(seat),
                Ok(Err(error)) | Err(error) => Err(self.why(error).await),
            }
        };
        let seat = tokio::select! {
            biased;
            () = call.is_taken() => return Err(TAKEN),
            seat = begins => seat?,
        };
        Ok(Admitted {
            agent,
            room,
            call: (call, seat),
            who,
        })
    }

    /// How to close for an error of the system, or of the person.
    async fn why(&self, error: ApiError) -> Close {
        match error {
            ApiError::Unavailable(_) | ApiError::Absent(_) | ApiError::Shut(_) => {
                self.right.lost().await
            }
            ApiError::Starting(_) => match self.right.lost().await {
                LOST => NOT_YET,
                close => close,
            },
            ApiError::Forbidden => OFF,
            ApiError::TooMany(_) => TOO_OFTEN,
            error => close_for(error),
        }
    }

    /// Carries the sound until something ends that.
    async fn talk(
        &self,
        (agent, room): (&AgentClient, TerminalRoom),
        call: &Call,
        (sink, stream): (
            &mut SplitSink<WebSocket, Message>,
            &mut SplitStream<WebSocket>,
        ),
        used: &Used,
        known: &mut Known,
    ) -> Option<Close> {
        let timing = self.right.state.call_timing;
        let may_begin = Instant::now() + timing.before;
        let ends = async {
            tokio::select! {
                () = call.is_taken() => TAKEN,
                () = sleep(timing.longest) => TOO_LONG,
                () = self.is_gone(agent) => GONE,
            }
        };
        let (to_page, to_system) = (Way::default(), Way::default());
        let (heard, last) = watch::channel(Instant::now());
        // Once the page has ended it.
        let hangs_up = CancellationToken::new();
        let on_system = async {
            let (input, output) = match calls::start(agent, room, timing.longest, self.rate).await {
                Ok(piped) => piped.split(),
                Err(error) => return self.why(error.into()).await,
            };
            let input = known.input.insert(input);
            let end = tokio::select! {
                end = hear((output, Records::new(self.rate)), &to_page, may_begin, &mut known.facts) => end,
                never = speak(input, &to_system) => match never {},
            };
            match end {
                // It has done what it was told.
                End::Exited if hangs_up.is_cancelled() => ENDED,
                End::Problem(Problem::Taken) => TAKEN,
                End::Problem(problem) => {
                    known.problem = Some(problem);
                    FAILED
                }
                End::Exited | End::Nonsense => FAILED,
                End::Lost => self.right.lost().await,
            }
        };
        let on_page = async {
            tokio::select! {
                () = give(sink, &to_page, timing) => {}
                () = receive(stream, (&to_system, self.rate), heard, used, &hangs_up) => {}
                () = silence(last, timing.silent) => {}
            }
            // One that has hung up may be gone before the system has heard of it.
            if hangs_up.is_cancelled() {
                pending::<()>().await
            }
        };
        let hung_up = async {
            hangs_up.cancelled().await;
            sleep(timing.end).await;
        };
        tokio::select! {
            biased;
            never = hold_back(agent, timing.hold_every) => match never {},
            close = ends => Some(close),
            close = on_system => Some(close),
            () = hung_up => Some(ENDED),
            () = on_page => None,
        }
    }

    /// Completes once the terminal is not there any more. Whoever may not type into it has no
    /// call in it either.
    async fn is_gone(&self, agent: &AgentClient) {
        loop {
            sleep(self.right.state.terminal_timing.check_every).await;
            if let Ok(None) = terminals::find(agent, self.terminal).await {
                return;
            }
        }
    }

    /// What is left to do in the system, and to say of a call that Claude never came to.
    async fn finish(&self, known: &mut Known, close: Option<Close>) {
        let timing = self.right.state.call_timing;
        let is_for_good = matches!(close, Some(OFF | OVER | GONE | TOO_LONG));
        if let Some(input) = known.input.as_mut().filter(|_| is_for_good) {
            // Without that Claude would hear silence for half a minute, and wait for a page.
            let _ = timeout(
                self.right.state.connect_timing.goodbye,
                input.send(calls::end()),
            )
            .await;
        }
        let Facts {
            ready,
            claude,
            was_there,
        } = &known.facts;
        if ready.is_some_and(|at| at.elapsed() >= timing.unanswered) && !was_there {
            self.right.state.calls.was_missed(claude.as_deref());
        }
    }
}

/// For the activity log.
fn in_words(close: Option<Close>) -> &'static str {
    match close {
        Some(ENDED) => "hung_up",
        None => "browser_lost",
        Some(TAKEN) => "taken_over",
        Some(OFF) => "not_allowed",
        Some(OVER) => "signed_out",
        Some(GONE) => "terminal_gone",
        Some(TOO_LONG) => "too_long",
        Some(STOPPING) => "service_stopped",
        Some(FAILED) => "no_sound",
        Some(_) => "system_lost",
    }
}

/// Has files of the system leave room for the sound, from now on.
async fn hold_back(agent: &AgentClient, every: Duration) -> Infallible {
    loop {
        agent.is_called();
        sleep(every).await;
    }
}

/// What the program has said of a call.
#[derive(Default)]
struct Facts {
    /// Since when there was sound.
    ready: Option<Instant>,
    /// The version of Claude Code, and whether it has ever had the microphone or the speaker.
    claude: Option<String>,
    was_there: bool,
}

/// Why nothing more comes from the system.
enum End {
    Problem(Problem),
    Exited,
    Nonsense,
    Lost,
}

/// Takes what comes from the system, as quickly as it does: nothing may wait there. Sound counts
/// once the page was told that it begins, and that is not before `may_begin`.
async fn hear(
    (mut output, mut records): (PipedOutput, Records),
    to_page: &Way,
    may_begin: Instant,
    facts: &mut Facts,
) -> End {
    let mut ready = None;
    loop {
        let printed = tokio::select! {
            biased;
            () = sleep_until(may_begin), if ready.is_some() => {
                facts.ready.get_or_insert_with(Instant::now);
                to_page.put_text(ready.take().unwrap_or_default());
                continue;
            }
            printed = output.next() => printed,
        };
        let mut data = match printed {
            Ok(Output::Data(data)) => data,
            Ok(Output::Ended(_)) => return End::Exited,
            Err(_) => return End::Lost,
        };
        loop {
            let said = match records.next(&mut data) {
                Ok(Some(Record::Said(said))) => said,
                Ok(Some(Record::Sound(piece))) => {
                    if facts.ready.is_some() {
                        to_page.put_sound(piece);
                    }
                    continue;
                }
                Ok(None) => break,
                Err(_) => return End::Nonsense,
            };
            let text = Bytes::from(said.to_json());
            match said {
                Said::Ready { claude } => {
                    facts.claude = claude;
                    ready = Some(text);
                }
                Said::Users { claude, .. } => {
                    facts.was_there |= claude > 0;
                    to_page.put_text(text);
                }
                Said::Echo { .. } => to_page.put_text(text),
                Said::Problem { word } => return End::Problem(word),
            }
        }
    }
}

/// Gives the system what the page has sent. How it ends says the output.
async fn speak(input: &mut PipedInput, to_system: &Way) -> Infallible {
    loop {
        let (Next::Sound(one) | Next::Text(one)) = to_system.next().await;
        if input.send(one).await.is_err() {
            // For ever: the output says how it ends.
            pending::<()>().await;
        }
    }
}

/// Sends the browser what there is for it, and pings. Returns when it takes nothing more.
async fn give(sink: &mut SplitSink<WebSocket, Message>, to_page: &Way, timing: CallTiming) {
    let mut pings = interval_at(Instant::now() + timing.ping_every, timing.ping_every);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let message = tokio::select! {
            biased;
            _ = pings.tick() => Message::Ping(Bytes::new()),
            next = to_page.next() => match next {
                Next::Sound(piece) => Message::Binary(piece),
                Next::Text(text) => match Utf8Bytes::try_from(text) {
                    Ok(text) => Message::Text(text),
                    Err(_) => continue,
                },
            },
        };
        match timeout(timing.silent, sink.send(message)).await {
            Ok(Ok(())) => {}
            _ => return,
        }
    }
}

/// Takes what the browser sends, until it is gone.
async fn receive(
    stream: &mut SplitStream<WebSocket>,
    (to_system, rate): (&Way, Rate),
    heard: watch::Sender<Instant>,
    used: &Used,
    hangs_up: &CancellationToken,
) {
    // After a close this goes on, which sends the answer to it.
    while let Some(Ok(message)) = stream.next().await {
        heard.send_replace(Instant::now());
        match message {
            Message::Binary(data) => {
                if let Some(piece) = calls::sound(&data, rate) {
                    to_system.put_sound(piece);
                }
            }
            Message::Text(text) => match serde_json::from_str(&text) {
                Ok(FromPage::Echo { at }) => to_system.put_text(calls::echo(at)),
                Ok(FromPage::Used) => drop(used.send_replace(Some(Utc::now()))),
                Ok(FromPage::End) if !hangs_up.is_cancelled() => {
                    to_system.put_text(calls::end());
                    hangs_up.cancel();
                }
                Ok(FromPage::End) | Err(_) => {}
            },
            _ => {}
        }
        // Many small messages can come out of one read from the network.
        tokio::task::coop::consume_budget().await;
    }
}

/// Completes when nothing has come from the browser for `limit`. A page in the background still
/// sends sound, and a browser that is there answers pings whatever its page does.
async fn silence(mut last: watch::Receiver<Instant>, limit: Duration) {
    loop {
        let at = *last.borrow_and_update();
        match timeout_at(at + limit, last.changed()).await {
            Ok(Ok(())) => {}
            // Nobody listens any more.
            Ok(Err(_)) => pending().await,
            Err(_) => return,
        }
    }
}
