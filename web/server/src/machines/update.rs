use super::work::{MachineWork, Tried};
use crate::jobs::{Job, Phase, Running, StepError};

pub(super) fn first(_: Phase) -> &'static str {
    "look"
}
pub(crate) fn is_in_the_way(_: &Job) -> bool {
    true
}
impl MachineWork {
    pub(super) async fn update(&self, _: &mut Running) -> Tried {
        Err(StepError::Fail("not yet".into()))
    }
}
