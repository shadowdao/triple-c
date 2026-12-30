//! How many bytes one look may hold of what a container says. There is one budget for all
//! folders, all repositories and all parts of an answer, and it is taken from **before**
//! something is kept: so no list needs a limit of its own that others go around.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::move_to_web::error::MoveError;

const MOST: usize = 1 << 30;
/// What one part of an answer may have, whether it is kept or not.
const MOST_PART: u64 = 1 << 30;
/// What a thing takes besides its own text.
const FOR_EACH: usize = 128;

#[derive(Debug, Clone)]
pub struct Budget {
    all: usize,
    left: Arc<AtomicUsize>,
    pub of_part: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Budget::of(MOST, MOST_PART)
    }
}

impl Budget {
    pub fn of(bytes: usize, of_part: u64) -> Budget {
        Budget {
            all: bytes,
            left: Arc::new(AtomicUsize::new(bytes)),
            of_part,
        }
    }

    /// So many bytes, for as long as there is this look.
    pub fn take(&self, bytes: usize) -> Result<(), MoveError> {
        let less = |left: usize| left.checked_sub(bytes);
        let order = Ordering::Relaxed;
        let taken = self.left.fetch_update(order, order, less);
        taken.map(drop).map_err(|_| MoveError::TooManyProjectFiles)
    }

    /// The same for one thing with a text of this length.
    pub fn keep(&self, length: usize) -> Result<(), MoveError> {
        self.take(length + FOR_EACH)
    }

    pub fn is_half_gone(&self) -> bool {
        self.left.load(Ordering::Relaxed) < self.all / 2
    }

    /// For what is only held for a while.
    pub fn lend(&self) -> Lent {
        Lent {
            of: self.clone(),
            taken: 0,
        }
    }

    #[cfg(test)]
    pub fn left(&self) -> usize {
        self.left.load(Ordering::Relaxed)
    }
}

/// Goes back when this is dropped.
#[derive(Debug, Default)]
pub struct Lent {
    of: Budget,
    taken: usize,
}

impl Lent {
    pub fn take(&mut self, bytes: usize) -> Result<(), MoveError> {
        self.of.take(bytes)?;
        self.taken += bytes;
        Ok(())
    }

    pub fn keep(&mut self, length: usize) -> Result<(), MoveError> {
        self.take(length + FOR_EACH)
    }

    /// One thing of this length is not held any more.
    pub fn give_back(&mut self, length: usize) {
        let bytes = (length + FOR_EACH).min(self.taken);
        self.taken -= bytes;
        self.of.left.fetch_add(bytes, Ordering::Relaxed);
    }

    /// It is held for as long as there is this look.
    pub fn stay(mut self) {
        self.taken = 0;
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        self.of.left.fetch_add(self.taken, Ordering::Relaxed);
    }
}
