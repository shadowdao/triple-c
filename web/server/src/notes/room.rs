//! How much of the service may be busy with the notes, for agents and for people, so that
//! nobody's many or large requests make the pages slow. It is a part of what [`crate::memory`] counts already, and nothing
//! on top: connections of requests, with bodies and answers of the usual size.

use std::future::Future;
use std::time::Duration;

use anyhow::Context;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

use crate::error::ApiError;
use crate::memory::{NoPlace, Places, Taken};

/// How many requests of agents are handled at once, and how many of one person's.
const MOST: usize = 8;
const MOST_PER_OWNER: usize = 2;
/// How many of them use the database at once. It has 5 connections in all.
const MOST_IN_DATABASE: usize = 2;
/// So that nobody's slow searches stop the agents of everybody else.
const MOST_IN_DATABASE_PER_OWNER: usize = 1;
/// The same for people who look at many notes at once: a list, a part of an export, or how
/// much there is. With those of agents that leaves a connection for all else.
const MOST_LOOKS: usize = 2;
const MOST_LOOKS_PER_USER: usize = 1;
/// How long a request waits for each of these places.
const WAIT: Duration = Duration::from_secs(2);
/// How long the database may work on one statement of theirs, in ms.
const STATEMENT: &str = "2000";
/// The same for people, of whom fewer ask, and some for all that there is.
const STATEMENT_OF_LOOKS: &str = "5000";

const BUSY: &str = "the shared memory is busy; try again in a few seconds";

/// The places for what agents ask, and for people who look at many notes at once.
pub struct Room {
    places: Places,
    database: Places,
    looks: Places,
}

impl Default for Room {
    fn default() -> Room {
        Room {
            places: Places::new(MOST, MOST_PER_OWNER),
            database: Places::new(MOST_IN_DATABASE, MOST_IN_DATABASE_PER_OWNER),
            looks: Places::new(MOST_LOOKS, MOST_LOOKS_PER_USER),
        }
    }
}

/// A transaction that has a place. Dropped, it is undone, and its place is free, although the
/// database may still be busy with it: so whatever has one runs [`to_the_end`].
pub struct Work {
    pub tx: Transaction<'static, Postgres>,
    // After the transaction, which is dropped first.
    _place: Vec<OwnedSemaphorePermit>,
}

impl Work {
    /// Saves what was done. If the database does not say that it did, nobody knows.
    pub async fn commit(self) -> Result<(), ApiError> {
        let done = self.tx.commit().await.context("cannot save a note");
        done.map_err(busy_or)
    }
}

impl Room {
    /// A place for a request of `owner`'s agents, until this is dropped.
    pub(crate) async fn enter(&self, owner: Uuid) -> Result<Taken, ApiError> {
        let place = self.places.of(owner).wait_for(WAIT).await;
        place.map_err(|why| match why {
            NoPlace::OfUser => ApiError::TooMany(WAIT),
            NoPlace::AtAll => ApiError::Busy(BUSY),
        })
    }

    /// Every use of the database by an agent goes through this. Its `owner` is known but
    /// for looking up whose it is, which is one quick look into an index.
    pub async fn begin(&self, pool: &PgPool, owner: Option<Uuid>) -> Result<Work, ApiError> {
        let place = match owner {
            Some(owner) => {
                let place = self.database.of(owner).wait_for(WAIT).await;
                place.map(Vec::from)
            }
            None => self.database.wait_for_any(WAIT).await.map(|one| vec![one]),
        };
        let place = place.map_err(|_| ApiError::Busy(BUSY))?;
        begin_with(pool, place, STATEMENT).await
    }

    /// Does `work` for `user`, who looks at many notes at once. It waits before it takes a
    /// connection, so whoever asks for many of them only waits for themselves. The place is
    /// kept here, whatever `work` does with its transaction.
    pub async fn look<T, F>(
        &self,
        pool: &PgPool,
        user: Uuid,
        work: impl FnOnce(Transaction<'static, Postgres>) -> F,
    ) -> Result<T, ApiError>
    where
        F: Future<Output = Result<T, ApiError>>,
    {
        let place = self.looks.of(user).wait_for(WAIT).await;
        let place = place.map_err(|why| match why {
            NoPlace::OfUser => ApiError::TooMany(WAIT),
            NoPlace::AtAll => ApiError::Busy(BUSY),
        })?;
        let Work { tx, _place } = begin_with(pool, Vec::from(place), STATEMENT_OF_LOOKS).await?;
        work(tx).await.map_err(busy_or)
    }
}

async fn begin_with(
    pool: &PgPool,
    place: Vec<OwnedSemaphorePermit>,
    most: &str,
) -> Result<Work, ApiError> {
    let begin = timeout(WAIT, pool.begin()).await;
    let begin = begin.map_err(|_| ApiError::Busy(BUSY))?;
    let mut tx = begin
        .context("cannot begin with the notes")
        .map_err(busy_or)?;
    // One process for each: more would take what others need, and the shared memory that
    // a container has. And a plan for what is asked: one for whatever could be asked makes
    // a search many times slower, and a connection that has taken to it keeps it.
    sqlx::query(
        "SELECT set_config('statement_timeout', $1, true),
             set_config('max_parallel_workers_per_gather', '0', true),
             set_config('plan_cache_mode', 'force_custom_plan', true)",
    )
    .bind(most)
    .execute(&mut *tx)
    .await
    .context("cannot limit the time for the notes")
    .map_err(busy_or)?;
    Ok(Work { tx, _place: place })
}

/// Does `work` to its end, also if whoever waits for it goes away: a request is dropped
/// once its client has closed the connection. A service that stops waits for what
/// `running` has, as [`crate::AppState::close_sockets`] says. The database would work on, and the places
/// would be free all the same. So `work` has to own its places.
///
/// A change can therefore be saved without its agent knowing. That does no harm if it is
/// sent again: the same text changes nothing, one made from an older version is a
/// conflict, and so is a new note whose title is taken. If `work` panics, that is a failure
/// like others.
pub(crate) async fn to_the_end<T: Send + 'static>(
    running: &TaskTracker,
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    let done = running.spawn(work).await;
    done.context("what was asked of the notes did not come to its end")?
}

/// What went wrong with the notes. If the database had no time or is away, it is
/// worth trying again, and is said so.
pub(crate) fn busy_or(error: impl Into<ApiError>) -> ApiError {
    match error.into() {
        ApiError::Internal(cause) if is_passing(&cause) => {
            tracing::warn!("the shared memory did not answer: {cause:#}");
            ApiError::Busy(BUSY)
        }
        error => error,
    }
}

/// Whether the database had no time, or is away.
pub(crate) fn is_passing(cause: &anyhow::Error) -> bool {
    let mut errors = cause
        .chain()
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>());
    errors.any(|error| match error {
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Io(_) => true,
        // Took too long, too many connections, or it is being stopped.
        sqlx::Error::Database(error) => error
            .code()
            .is_some_and(|code| matches!(&*code, "57014" | "53300") || code.starts_with("57P0")),
        _ => false,
    })
}
