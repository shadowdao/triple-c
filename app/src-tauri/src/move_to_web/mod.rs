//! "Copy to Triple-C Web", the half on this computer: looks through a project
//! and packs what is to be copied. Sending it, the commands and the page come
//! with the next part; nothing here contacts anybody but the container.
//!
//! ```text
//! look(project)            what is there, and what is not copied -> Inventory
//! choose(project, choice)  what goes, and into which bundle      -> Plan
//! begin(project, id, plan) writes the plan down                  -> Copying
//! copying.bundle(n)        makes bundle n, or finds it again     -> Bundle
//! copying.piece(n, offset) what is sent
//! copying.has_arrived(n)   the system has it: it goes from here
//! copying.end()            and everything else too
//! ```
//!
//! What has to hold:
//! - **Only what fits a pattern in `rules.rs` is copied**, never "all but".
//!   The list of the container is checked again for each bundle, and again
//!   what `tar` brings against what was asked for.
//! - No credential, no value of a variable and no text from the container gets
//!   into an error or the log. `error.rs` has only words of our own.
//! - The container is only read, through [`ContainerTarget`], so it is the same
//!   for Docker and AWS. It needs no Python and no new image.
//! - What a hostile container prints is bounded, and never names a file here.
//! - No `project_lock` is held: Stop, Reset and Remove stay possible, end the
//!   reading with the container, and the copy goes on later or is ended.

mod about;
pub mod brings;
pub mod copying;
pub mod error;
pub mod git;
mod inside;
pub mod inventory;
mod keys;
mod listing;
mod pack;
pub mod plan;
pub mod rules;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::host::ContainerTarget;
use crate::models::{AppSettings, Project};

pub use copying::Copying;
pub use error::MoveError;
pub use inside::Inside;
pub use inventory::Inventory;
pub use plan::{Choice, Plan};

/// The project's container, if it can be read now. **Ask before each bundle**:
/// the container may be another one by then, or be moved to a new base.
pub async fn inside(project: &Project) -> Result<Inside, MoveError> {
    if let Some(op) = crate::project_lock::held(&project.id) {
        return Err(MoveError::Busy {
            text: format!("{}. Wait for it to finish.", op.describe()),
        });
    }
    let target = ContainerTarget::for_project_waiting(project)
        .await
        .ok_or(MoveError::NotRunning)?;
    let inside = Inside::Container(target);
    if !inside.is_running().await {
        return Err(MoveError::NotRunning);
    }
    Ok(inside)
}

fn known(project: &Project, settings: &AppSettings) -> inventory::Known {
    let mut environment: Vec<String> = settings
        .global_custom_env_vars
        .iter()
        .chain(&project.custom_env_vars)
        .map(|variable| variable.key.clone())
        .filter(|key| !key.is_empty())
        .collect();
    environment.sort();
    environment.dedup();
    // Only the project's own: the container has them mixed with others that
    // are true only on this computer.
    let instructions = project
        .claude_instructions
        .clone()
        .filter(|text| !text.trim().is_empty());
    inventory::Known {
        instructions,
        environment,
    }
}

pub async fn look(project: &Project, settings: &AppSettings) -> Result<Inventory, MoveError> {
    inventory::look(&inside(project).await?, &known(project, settings)).await
}

/// Looks again, so that nothing goes that is not there as it was shown.
pub async fn choose(
    project: &Project,
    settings: &AppSettings,
    choice: &Choice,
) -> Result<Plan, MoveError> {
    plan::choose(&inside(project).await?, &known(project, settings), choice).await
}

/// `move_id` is what the service calls this copy.
pub fn begin(project_id: &str, move_id: &str, plan: Plan) -> Result<Copying, MoveError> {
    Copying::begin(&store::root()?, project_id, move_id, plan)
}

/// The copy of a project that is under way, if there is one.
pub fn open(project_id: &str) -> Result<Option<Copying>, MoveError> {
    Copying::open(&store::root()?, project_id)
}

/// Removes what is left of a copy of this project on this computer.
pub fn clear(project_id: &str) -> Result<(), MoveError> {
    store::Folder::of(&store::root()?, project_id)?.clear()
}

/// At the start of the app: what nobody came back for.
pub fn sweep_logged() {
    if let Ok(root) = store::root() {
        let removed = store::sweep(&root, std::time::SystemTime::now());
        if removed > 0 {
            log::info!(
                "Copy to Triple-C Web: removed {} leftover(s) of earlier copies",
                removed
            );
        }
    }
}

static COPYING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Released when it is dropped.
#[must_use = "the claim is released as soon as this guard is dropped"]
#[derive(Debug)]
pub struct Claim(String);

impl Drop for Claim {
    fn drop(&mut self) {
        copying()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.0);
    }
}

fn copying() -> &'static Mutex<HashSet<String>> {
    COPYING.get_or_init(Default::default)
}

/// One at a time looks through a project or copies it. Deliberately not
/// `project_lock`, which would refuse Stop, Reset and Remove for as long.
pub fn claim(project_id: &str) -> Result<Claim, MoveError> {
    if copying()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(project_id.to_string())
    {
        Ok(Claim(project_id.to_string()))
    } else {
        Err(MoveError::Busy {
            text: "This project is already being copied.".to_string(),
        })
    }
}
