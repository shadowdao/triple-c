//! The Proxmox API, as far as this service needs it.
//!
//! A call that changes a guest takes a proof that the guest is this service's,
//! an [`Owned`], which only [`Proxmox::prove`] makes. The one exception is
//! [`Proxmox::clone_template`], when there is no guest yet.

use std::fmt;

mod change;
mod client;
mod proof;
mod types;

pub use change::{Allowed, Change, Firewall, IpConfig};
pub use client::{Bridge, Force, Number, Proxmox, MAX_FILE};
pub use proof::{
    description, installation_tag, is_mark, tags, Expected, Marks, Owned, PROOF_VALID,
};
pub use types::{
    ApiToken, BridgeName, Digest, Disk, Listed, ListedSnapshot, Mac, Malformed, Net0, NodeName,
    Permissions, Power, Settings, SnapshotName, Snapshots, StorageId, StorageState, TagRules,
    TaskState, Unfinished, Upid, Version, VmConfig, Vmid, VolumeId, Why,
};

/// Why a call gave no result. What Proxmox said is only in the server's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PveError {
    /// No connection, or it ended before the answer: what was asked for may
    /// have been done all the same.
    Unreachable,
    /// No answer in time, or somebody else was at work on the same: a backup or
    /// another task held a lock, or the configuration changed after it was read.
    /// After no answer it may have been done.
    TimedOut,
    /// The token is wrong, or has expired.
    Unauthorized,
    /// The token lacks a privilege.
    Denied,
    /// Any other status than success.
    Refused(u16),
    /// The answer makes no sense.
    Broken,
}

impl PveError {
    /// Whether the same call may well succeed later.
    pub fn is_transient(self) -> bool {
        match self {
            // A 5xx for a lock, a change or a timeout is `TimedOut` already.
            PveError::Unreachable | PveError::TimedOut => true,
            // How a node says that it cannot reach another.
            PveError::Refused(status) => (595..=599).contains(&status),
            _ => false,
        }
    }

    /// Whether Proxmox has refused a call that begins a task before there was one. A 5xx
    /// does not say that: `fork_worker` in `RESTEnvironment.pm` lets the task go, and fails
    /// if the list of tasks cannot be written after that. Then the task runs, and the list
    /// does not show it. Only 501 is said of a call that is not even looked at.
    pub fn is_refusal(self) -> bool {
        match self {
            PveError::Unauthorized | PveError::Denied => true,
            PveError::Refused(status) => (400..500).contains(&status) || status == 501,
            _ => false,
        }
    }

    /// Whether a call that begins no task has no effect later than now. A proxy between
    /// this service and Proxmox may have said 502 to 504, and the call have come through.
    pub fn ends_a_call(self) -> bool {
        let is_a_proxys = matches!(self, PveError::Refused(502..=504));
        !self.is_transient() && self != PveError::Broken && !is_a_proxys
    }
}

impl fmt::Display for PveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PveError::Unreachable => f.write_str("Proxmox cannot be reached"),
            PveError::TimedOut => {
                f.write_str("Proxmox did not answer in time, or was busy with the same machine")
            }
            PveError::Unauthorized => f.write_str("Proxmox does not accept the API token"),
            PveError::Denied => f.write_str("the API token lacks a privilege for this"),
            PveError::Refused(status) => write!(f, "Proxmox refused this with status {status}"),
            PveError::Broken => f.write_str("Proxmox gave an answer that makes no sense"),
        }
    }
}

impl std::error::Error for PveError {}

/// Why a guest was left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOurs {
    /// No guest has this VMID, also none that the token cannot see.
    Gone,
    /// There is one, but it is not proven to be ours, or not fit for what was
    /// asked. The text completes "the machine was left alone: ".
    Foreign(&'static str),
    /// There is one that the token cannot see. A clone is like this until its
    /// task ends, and so is a guest at the end of being destroyed; otherwise it
    /// is somebody else's.
    Hidden,
    Pve(PveError),
}

impl From<PveError> for NotOurs {
    fn from(error: PveError) -> NotOurs {
        NotOurs::Pve(error)
    }
}

impl fmt::Display for NotOurs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotOurs::Gone => f.write_str("the machine is no longer in Proxmox"),
            NotOurs::Foreign(reason) => write!(f, "the machine was left alone: {reason}"),
            NotOurs::Hidden => {
                f.write_str("the machine is not in the platform's pool, or not yet or no longer")
            }
            NotOurs::Pve(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for NotOurs {}
