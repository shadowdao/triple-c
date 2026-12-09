//! Disk housekeeping the startup sweeps do not reach (triple-c#89).
//!
//! * [`orphans`] — home/config volumes no project owns: listed in Settings,
//!   deleted one at a time against the typed volume name, never automatically.
//! * [`usage`] — how big a project's volumes and container are, from one
//!   cached, single-flight, time-bounded `system df`.
//! * [`caches`] — "Clear caches" inside a running project.
//! * [`sandbox_tags`] — the startup sweep of old *tagged* sandbox images.
//!
//! Kept apart from `container.rs`'s `sweep_orphaned_snapshots` and from the
//! gateway/STT image housekeeping, which have their own owners.

pub mod caches;
pub mod orphans;
pub mod sandbox_tags;
pub mod usage;
