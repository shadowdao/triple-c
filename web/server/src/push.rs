//! Tells people on their devices that an agent needs them, or is done: Web Push
//! (RFC 8030, 8291 and 8292), made here and sent to the service of the browser's
//! maker.
//!
//! `crate::reports` says what there is to tell. From there on it waits in a queue
//! of its own, for each push service apart, so that a slow one holds up neither the
//! others nor looks or requests. Right before anything is sent it is asked again
//! whether it is still so, and whether the device may still be told.
//!
//! No address, key or name of a device is ever in a log or an error, nor what a
//! notification says.

mod client;
mod crypt;
pub mod devices;
pub mod hosts;
mod queue;
mod words;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::PgPool;
use tokio::sync::{Mutex, Notify, OnceCell, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{interval, timeout, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::crypto::Sealer;
use crate::memory::Minutely;
use crate::reports::Item;
use crate::systems::{self, SystemId};
use crate::{settings, AppState};
use client::{Answer, Client};
pub use crypt::Sender;
use devices::Device;
use hosts::Finder;
use queue::{Delivery, Queue, LANES, QUEUE};
use words::Message;

/// How many are sent at once to a service of a browser's maker, and to a host that
/// an admin added.
const MOST_AT_ONCE: usize = 2;
const MOST_AT_ONCE_ADDED: usize = 1;
/// How many that is in all, tests included.
pub const MOST_SENT: usize = 4 * MOST_AT_ONCE + hosts::MOST_ADDED * MOST_AT_ONCE_ADDED;
/// What each takes beside its socket: TLS, the notification, and the headers of
/// the answer, of which 400 KiB are read at most. Nothing else is read of it.
pub const SENT: usize = 512 * 1024;
/// For how many people devices are looked up at once. Each has 10 at most.
const MOST_OWNERS: usize = 16;
/// What that takes, with what waits to be sent.
pub const WAITING: usize = QUEUE + MOST_OWNERS * devices::MOST_PER_USER as usize * devices::SIZE;
/// How long the database may take before a notification is given up.
const LONGEST_QUESTION: Duration = Duration::from_secs(10);
/// How long a test waits for its turn.
const LONGEST_WAIT: Duration = Duration::from_secs(5);
const KEY_CONTEXT: &str = "push_key";

/// When something is sent.
#[derive(Debug, Clone, Copy)]
pub struct PushTiming {
    /// How often it is seen whether there is something to tell.
    pub tick: Duration,
    /// How long after each failure it is tried again. After the last it is not.
    pub again: [Duration; 2],
    /// How long a push service may take.
    pub limit: Duration,
}

impl Default for PushTiming {
    fn default() -> PushTiming {
        PushTiming {
            tick: Duration::from_secs(1),
            again: [Duration::from_secs(30), Duration::from_secs(120)],
            limit: Duration::from_secs(10),
        }
    }
}

pub struct Push {
    /// The hosts that an admin added.
    added: Vec<String>,
    client: Client,
    sender: OnceCell<Sender>,
    queue: Queue,
    /// The places for each service.
    lanes: [Arc<Semaphore>; LANES],
    /// Only one at a time asks the database, which has few connections.
    asking: Mutex<()>,
    /// Told once a place is free.
    freed: Notify,
    timing: PushTiming,
    full: Minutely,
    failed: [Minutely; LANES],
}

/// What became of a test.
#[derive(Debug, PartialEq, Eq)]
pub enum Tested {
    Sent,
    NoSuchDevice,
    /// The push service does not know the browser any more, and so it is removed.
    Gone,
    /// It did not take it, with this status if it said any.
    Failed(Option<u16>),
    Busy,
}

impl Push {
    pub fn new(added: Vec<String>) -> Result<Push> {
        Push::with(added, Finder::default(), None, PushTiming::default())
    }

    /// `finder`, `ca` and `timing` are other than usual only in tests.
    pub fn with(
        added: Vec<String>,
        finder: Finder,
        ca: Option<&str>,
        timing: PushTiming,
    ) -> Result<Push> {
        let places = |lane| match lane {
            0..4 => MOST_AT_ONCE,
            _ => MOST_AT_ONCE_ADDED,
        };
        Ok(Push {
            added,
            client: Client::new(finder, ca, timing.limit)?,
            sender: OnceCell::new(),
            queue: Queue::default(),
            lanes: std::array::from_fn(|lane| Arc::new(Semaphore::new(places(lane)))),
            asking: Mutex::default(),
            freed: Notify::new(),
            timing,
            full: Minutely::default(),
            failed: Default::default(),
        })
    }

    pub fn added(&self) -> &[String] {
        &self.added
    }

    /// The key pair of this installation, which is made if there is none.
    pub async fn sender(&self, pool: &PgPool, sealer: &Sealer) -> Result<&Sender> {
        let read = || async {
            let new = crypt::new_secret()?.to_bytes();
            // Of two that start at once, one makes it.
            sqlx::query(
                "INSERT INTO push_key (id, sealed) VALUES (1, $1) ON CONFLICT (id) DO NOTHING",
            )
            .bind(sealer.seal(KEY_CONTEXT, &new))
            .execute(pool)
            .await
            .context("cannot store the key for notifications")?;
            let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM push_key WHERE id = 1")
                .fetch_one(pool)
                .await
                .context("cannot read the key for notifications")?;
            let secret = sealer
                .open(KEY_CONTEXT, &sealed)
                .context("cannot open the key for notifications")?;
            Sender::new(&secret)
        };
        self.sender.get_or_try_init(read).await
    }

    /// Notes that a service did not take one. At most once a minute for each, and
    /// never which device it was.
    fn note_failure(&self, lane: usize, status: Option<u16>) {
        if !self.failed[lane].may_say() {
            return;
        }
        let name = queue::name(lane);
        match status {
            Some(status) => tracing::warn!(
                "the push service of {name} did not take a notification: it answered {status}"
            ),
            None => tracing::warn!(
                "the push service of {name} could not be reached, or did not answer in time"
            ),
        }
    }

    /// Notes what became of one, and says whether it can be tried again, and how
    /// long after now at least.
    async fn settle(&self, pool: &PgPool, device: &Device, answer: Answer) -> Option<Duration> {
        let lane = queue::lane(device.target.service);
        match answer {
            Answer::Taken => None,
            Answer::Gone => {
                if let Err(error) = devices::forget(pool, device.id, &device.endpoint).await {
                    tracing::warn!("{error:#}");
                }
                None
            }
            Answer::Refused(status) => {
                self.note_failure(lane, Some(status.as_u16()));
                None
            }
            Answer::Later(status, wait) => {
                self.note_failure(lane, status.map(|status| status.as_u16()));
                Some(wait)
            }
        }
    }

    async fn send(&self, state: &AppState, device: &Device, message: &Message) -> Result<Answer> {
        let sender = self.sender(&state.pool, &state.sealer).await?;
        let origin = device.target.url.origin().ascii_serialization();
        let proof = sender.proof(&origin, Utc::now());
        let target = &device.target;
        self.client.send(target, device.id, message, proof).await
    }
}

/// Sends something to a device of `user`, for them to see whether it arrives.
pub async fn test(state: &AppState, user: Uuid, id: Uuid) -> Result<Tested> {
    let push = &state.push;
    let find = async || {
        let these = (&[id][..], &[][..]);
        let added = &push.added;
        let found = devices::find(&state.pool, &state.sealer, added, these, Utc::now()).await?;
        let device = found.into_iter().next();
        anyhow::Ok(device.filter(|device| device.user == user))
    };
    let Some(device) = find().await? else {
        return Ok(Tested::NoSuchDevice);
    };
    let places = push.lanes[queue::lane(device.target.service)].clone();
    let Ok(place) = timeout(LONGEST_WAIT, places.acquire_owned()).await else {
        return Ok(Tested::Busy);
    };
    let _place = place?;
    // It may have waited.
    let Some(device) = find().await? else {
        return Ok(Tested::NoSuchDevice);
    };
    let answer = push.send(state, &device, &words::test()).await?;
    push.settle(&state.pool, &device, answer).await;
    push.freed.notify_one();
    Ok(match answer {
        Answer::Taken => Tested::Sent,
        Answer::Gone => Tested::Gone,
        Answer::Refused(status) => Tested::Failed(Some(status.as_u16())),
        Answer::Later(status, _) => Tested::Failed(status.map(|status| status.as_u16())),
    })
}

/// Tells people of what there is until the service stops. What waits then is lost:
/// that is better than something old.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let push = state.push.clone();
    let mut ticks = interval(push.timing.tick);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut sending = JoinSet::new();
    let trouble = Minutely::default();
    loop {
        tokio::select! {
            () = stopping.cancelled() => return,
            _ = ticks.tick() => {
                let done = timeout(LONGEST_QUESTION, collect(&state)).await;
                let done = done.unwrap_or_else(|_| Err(anyhow::anyhow!("the database is slow")));
                if let Err(error) = done {
                    if trouble.may_say() {
                        tracing::warn!("nobody can be told of agents: {error:#}");
                    }
                }
            }
            // Another may begin.
            Some(_) = sending.join_next() => {}
            () = push.freed.notified() => {}
        }
        for (lane, places) in push.lanes.iter().enumerate() {
            while let Ok(place) = places.clone().try_acquire_owned() {
                let Some(delivery) = push.queue.next(lane, Instant::now()) else {
                    break;
                };
                sending.spawn(deliver(state.clone(), lane, delivery, place));
            }
        }
    }
}

/// Puts what there is to tell into the queue, for each device that wants it.
async fn collect(state: &AppState) -> Result<()> {
    let connected = state.hub.connected();
    let timing = &state.report_timing;
    let owners = state.reports.with_news(&connected, Utc::now(), timing);
    for owners in owners.chunks(MOST_OWNERS) {
        collect_for(state, owners).await?;
    }
    Ok(())
}

async fn collect_for(state: &AppState, owners: &[Uuid]) -> Result<()> {
    let push = &state.push;
    let timing = &state.report_timing;
    let found = {
        let _turn = push.asking.lock().await;
        let these = (&[][..], owners);
        devices::find(&state.pool, &state.sealer, &push.added, these, Utc::now()).await?
    };
    for &owner in owners {
        let theirs: Vec<&Device> = found.iter().filter(|one| one.user == owner).collect();
        let wants = (
            theirs.iter().any(|one| one.choices.needs_you),
            theirs.iter().any(|one| one.choices.ended),
        );
        let connected = state.hub.connected();
        // It counts as told also if they have no device: whoever adds one wants to
        // hear of what comes.
        let batch = state
            .reports
            .tell(owner, wants, &connected, Utc::now(), timing);
        let Some(batch) = batch else { continue };
        for device in theirs {
            let wants = device.choices;
            if !(wants.needs_you && batch.needs_you || wants.ended && batch.ended) {
                continue;
            }
            let delivery = Delivery::new(device.id, owner, batch.number, Instant::now());
            let lane = queue::lane(device.target.service);
            if !push.queue.add(lane, delivery) && push.full.may_say() {
                let name = queue::name(lane);
                tracing::warn!("too many notifications wait for the push service of {name}");
            }
        }
    }
    Ok(())
}

async fn deliver(state: AppState, lane: usize, delivery: Delivery, _place: OwnedSemaphorePermit) {
    let push = &state.push;
    let asked = timeout(LONGEST_QUESTION, ask_again(&state, &delivery)).await;
    let wait = match asked {
        Ok(Ok(Some((device, message)))) => match push.send(&state, &device, &message).await {
            Ok(answer) => push.settle(&state.pool, &device, answer).await,
            Err(error) => {
                tracing::warn!("cannot make a notification: {error:#}");
                None
            }
        },
        Ok(Ok(None)) => None,
        // As long as nobody can say whether they may be told, they are not.
        Ok(Err(_)) | Err(_) => Some(Duration::ZERO),
    };
    let Some(wait) = wait else { return };
    let now = Instant::now();
    let delivery = match push.timing.again.get(delivery.tries) {
        Some(again) => delivery.again(wait.max(*again), now),
        None if wait > Duration::ZERO => delivery.over(wait, now),
        None => return,
    };
    push.queue.add(lane, delivery);
}

/// Whether the device may still be told, and what: nothing of what it was when it
/// was put into the queue counts any more.
async fn ask_again(state: &AppState, delivery: &Delivery) -> Result<Option<(Device, Message)>> {
    let _turn = state.push.asking.lock().await;
    let these = (&[delivery.device][..], &[][..]);
    let added = &state.push.added;
    let found = devices::find(&state.pool, &state.sealer, added, these, Utc::now());
    let Some(device) = found.await?.pop().filter(|one| one.user == delivery.user) else {
        return Ok(None);
    };
    let still = || -> Vec<Item> {
        let mut items = state.reports.still(
            delivery.user,
            &delivery.batches,
            &state.hub.connected(),
            Utc::now(),
            &state.report_timing,
        );
        items.retain(|item| match item.kind {
            crate::reports::Kind::NeedsYou => device.choices.needs_you,
            _ => device.choices.ended,
        });
        items
    };
    let ids: HashSet<SystemId> = still().iter().map(|item| item.system).collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let ids: Vec<SystemId> = ids.into_iter().collect();
    let names: HashMap<SystemId, String> =
        systems::names_of(&state.pool, delivery.user, &ids).await?;
    let named = settings::naming_in_notifications(&state.pool, delivery.user, &ids).await?;
    // The last thing before it is sent, since only this changes all the time.
    Ok(words::of(&still(), &names, &named).map(|message| (device, message)))
}
