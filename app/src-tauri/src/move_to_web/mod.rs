//! "Copy to Triple-C Web", the half on this computer: looks through a project,
//! packs what is to be copied, and sends it to the service.
//!
//! ```text
//! inventory::look      what is there, and what is not copied
//! plan::choose         what goes, and into which bundle
//! client::sign_in      the pasted code becomes a pass
//! folders, project     the same for the files of the project, which are sent in rounds
//! copying              makes bundle after bundle, one at a time on the disk
//! run                  sends them, waits, goes on, to the end
//! copies               all of that for the page, and after a restart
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
//! - Only `client.rs` talks to the service, and only with the address that was
//!   pasted. What it answers is a stranger's text.
//! - Only one window of the app copies a project: it holds the lock in the
//!   folder of the copy (`store::Hold`).
//! - No `project_lock` is held: Stop, Reset and Remove stay possible, end the
//!   reading with the container, and the copy goes on later or is ended.

mod about;
pub mod brings;
pub mod client;
pub mod copies;
pub mod copying;
mod doubt;
pub mod error;
pub mod folders;
pub mod git;
mod inside;
pub mod inventory;
mod keys;
mod lanes;
mod listing;
mod pack;
pub mod plan;
pub mod problem;
pub mod project;
pub mod rules;
pub mod run;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::host::ContainerTarget;
use crate::models::{AppSettings, Project};

pub use copies::Copies;
pub use error::MoveError;
pub use inside::Inside;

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

pub fn known(project: &Project, settings: &AppSettings) -> inventory::Known {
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

/// The project is removed: nothing of its copy stays on this computer.
pub fn clear(project_id: &str) -> Result<(), MoveError> {
    store::Folder::of(&store::root()?, project_id)?.remove_all()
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
