//! What is done to the VMs at Proxmox. The parts of jobs that no platform has to itself are
//! in the modules above.

pub(super) mod create;
pub(super) mod delete;
pub mod leftover;
pub(super) mod power;
pub mod rebuild;
pub(crate) mod restore;
pub(super) mod snapshot;
pub(super) mod update;
pub(super) mod work;
