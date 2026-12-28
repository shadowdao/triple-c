//! What is done to the instances at AWS. The parts of jobs that no platform has to itself are
//! in the modules above.
//!
//! There is no rebuild, no snapshot and no update here: see [`crate::platforms::Kind::can`].

use super::work::{MachineWork, Tried};
use crate::jobs::{JobKind, Phase, Running, StepError, To};

mod create;
mod delete;
mod power;
mod work;

/// The same work as [`MachineWork`], for a machine at AWS. Its own type, so that no step of a
/// Proxmox can be taken for one of these.
struct OnEc2<'a>(&'a MachineWork);

impl MachineWork {
    /// One step of a job of a system whose machine is at AWS.
    pub(super) async fn on_ec2(&self, job: &mut Running) -> Tried {
        let here = OnEc2(self);
        match (job.kind, job.phase) {
            (JobKind::Create, _) => here.create(job).await,
            (JobKind::Start, _) => here.start_system(job).await,
            (JobKind::Stop, _) => here.stop_system(job).await,
            (JobKind::Delete, _) => here.delete_system(job).await,
            (JobKind::SetUp, _) => self.set_up(job, To::Done).await,
            // Nobody can ask for these, and there is nothing to go back from.
            (_, Phase::Forward) => Err(StepError::Fail(
                "this cannot be done with systems on this platform".into(),
            )),
            (_, Phase::Back) => Ok(To::Done.into()),
        }
    }
}
