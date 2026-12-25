//! How much of the service agents may have for the notes, so that busy ones never make
//! the pages slow. It is a part of what [`crate::memory`] counts already, and nothing
//! on top: connections of requests, with bodies and answers of the usual size.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use uuid::Uuid;

use crate::error::ApiError;
use crate::memory::{NoPlace, Places, Taken};

/// How many requests of agents are handled at once, and how many of one person's.
const MOST: usize = 8;
const MOST_PER_OWNER: usize = 2;
/// How many of them use the database at once. It has 5 connections in all.
const MOST_IN_DATABASE: usize = 2;
/// How long a request waits for each of these places.
const WAIT: Duration = Duration::from_secs(2);
/// How long the database may work on one statement of theirs, in ms.
const STATEMENT: &str = "2000";

const BUSY: &str = "the shared memory is busy; try again in a few seconds";

/// The places for what agents ask.
pub struct Room {
    places: Places,
    database: Arc<Semaphore>,
}

impl Default for Room {
    fn default() -> Room {
        Room {
            places: Places::new(MOST, MOST_PER_OWNER),
            database: Arc::new(Semaphore::new(MOST_IN_DATABASE)),
        }
    }
}

/// A transaction for an agent. Dropped, it is undone, and its place is free.
pub struct Work {
    pub tx: Transaction<'static, Postgres>,
    // After the transaction, which is dropped first.
    _place: OwnedSemaphorePermit,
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

    /// Every use of the database by an agent goes through this.
    pub async fn begin(&self, pool: &PgPool) -> Result<Work, ApiError> {
        let busy = |_| ApiError::Busy(BUSY);
        let place = timeout(WAIT, self.database.clone().acquire_owned());
        let place = place
            .await
            .map_err(busy)?
            .context("nobody closes this")
            .map_err(ApiError::Internal)?;
        let begin = timeout(WAIT, pool.begin()).await.map_err(busy)?;
        let mut tx = begin
            .context("cannot begin with the notes")
            .map_err(busy_or)?;
        sqlx::query("SELECT set_config('statement_timeout', $1, true)")
            .bind(STATEMENT)
            .execute(&mut *tx)
            .await
            .context("cannot limit the time for the notes")
            .map_err(busy_or)?;
        Ok(Work { tx, _place: place })
    }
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

fn is_passing(cause: &anyhow::Error) -> bool {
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
