//! What is done to the VMs at Proxmox. The parts of jobs that no platform has to itself are
//! in the modules above.

use super::update::comes_before_set_up;
use super::work::{MachineWork, Tried};
use crate::jobs::{JobKind, Running, To};

pub(super) mod create;
pub(super) mod delete;
pub mod leftover;
pub(super) mod power;
pub mod rebuild;
pub(crate) mod restore;
pub(super) mod snapshot;
pub(super) mod update;
pub(super) mod work;

impl MachineWork {
    /// One step of a job of a system whose machine is at a Proxmox.
    pub(super) async fn on_proxmox(&self, job: &mut Running) -> Tried {
        match job.kind {
            JobKind::Snapshot | JobKind::DropSnapshot => self.snapshot(job).await,
            JobKind::Restore => self.restore_snapshot(job).await,
            JobKind::Update => self.update(job).await,
            _ if comes_before_set_up(job) => self.update_first(job).await,
            JobKind::Create => self.create(job).await,
            JobKind::Rebuild => self.rebuild(job).await,
            JobKind::Start => self.start_system(job).await,
            JobKind::Stop => self.stop_system(job).await,
            JobKind::Delete => self.delete_system(job).await,
            JobKind::SetUp => self.set_up(job, To::Done).await,
        }
    }
}
