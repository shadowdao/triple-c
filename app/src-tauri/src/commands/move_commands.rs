//! "Copy to Triple-C Web". The page sends the pasted line once, in
//! [`web_copy_sign_in`], and never gets the code, the pass or an address back:
//! see `move_to_web/copies.rs`.

use std::sync::{Arc, OnceLock};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::move_to_web::copies::{Checked, View};
use crate::move_to_web::folders::choose::Choice as FolderChoice;
use crate::move_to_web::folders::shown::Shown;
use crate::move_to_web::inventory::{Inventory, Known};
use crate::move_to_web::plan::Choice;
use crate::move_to_web::run::{Notes, Source};
use crate::move_to_web::{self, Copies, Inside, MoveError};
use crate::storage::projects_store::ProjectsStore;
use crate::storage::settings_store::SettingsStore;
use crate::AppState;

const CHANGED: &str = "web-copy-changed";

#[derive(Clone, Serialize)]
struct Changed<'a> {
    project_id: &'a str,
    view: &'a View,
}

/// `app` is there as soon as the app is set up, and nothing is copied before.
pub fn copies(app: Arc<OnceLock<AppHandle>>) -> Arc<Copies> {
    Copies::new(Arc::new(move |project_id, view| {
        if let Some(app) = app.get() {
            let _ = app.emit(CHANGED, Changed { project_id, view });
        }
    }))
}

/// The project as it is at that moment, not as it was at the start.
struct Stored {
    projects: Arc<ProjectsStore>,
    settings: Arc<SettingsStore>,
    id: String,
}

impl Source for Stored {
    async fn inside(&self) -> Result<Inside, MoveError> {
        let project = self.projects.get(&self.id).ok_or(MoveError::NotRunning)?;
        move_to_web::inside(&project).await
    }

    fn known(&self) -> Known {
        match self.projects.get(&self.id) {
            Some(project) => move_to_web::known(&project, &self.settings.get()),
            None => Known::default(),
        }
    }

    fn name(&self) -> String {
        self.projects
            .get(&self.id)
            .map(|project| project.name)
            .unwrap_or_default()
    }
}

fn stored(state: &AppState, project_id: &str) -> Result<Stored, String> {
    state
        .projects_store
        .get(project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    Ok(Stored {
        projects: state.projects_store.clone(),
        settings: state.settings_store.clone(),
        id: project_id.to_string(),
    })
}

/// Whether a copy of the project is under way, also one from before a restart.
#[tauri::command]
pub async fn web_copy_state(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<View, String> {
    stored(&state, &project_id)?;
    Ok(state.web_copies.view(&project_id))
}

/// What there is to be copied, and what is not copied. Reads in the container.
#[tauri::command]
pub async fn web_copy_look(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Inventory, String> {
    let source = stored(&state, &project_id)?;
    state.web_copies.look(&project_id, source).await
}

#[tauri::command]
pub async fn web_copy_stop_looking(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    stored(&state, &project_id)?;
    state.web_copies.stop_looking(&project_id);
    Ok(())
}

/// The folders of the project, and what in them needs a yes. What was found is kept for the
/// next two, until somebody stops looking.
#[tauri::command]
pub async fn web_copy_look_files(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Shown, String> {
    let source = stored(&state, &project_id)?;
    state.web_copies.look_files(&project_id, source).await
}

/// How much these ticks are, and which of the files need a yes since they can run something.
#[tauri::command]
pub async fn web_copy_check_files(
    project_id: String,
    files: FolderChoice,
    state: State<'_, AppState>,
) -> Result<Checked, String> {
    let source = stored(&state, &project_id)?;
    let copies = &state.web_copies;
    copies.check_files(&project_id, source, &files).await
}

/// `line` is address and code, as copied from the service. `files`: ticks among what
/// [`web_copy_look_files`] has shown.
#[tauri::command]
pub async fn web_copy_sign_in(
    project_id: String,
    line: String,
    choice: Choice,
    files: Option<FolderChoice>,
    state: State<'_, AppState>,
) -> Result<View, String> {
    let line = zeroize::Zeroizing::new(line);
    let source = stored(&state, &project_id)?;
    state
        .web_copies
        .sign_in(&project_id, source, &line, &choice, files.as_ref())
        .await
}

/// Asks the system again how much room it has.
#[tauri::command]
pub async fn web_copy_ask_room(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<View, String> {
    stored(&state, &project_id)?;
    state.web_copies.ask_room(&project_id).await
}

#[tauri::command]
pub async fn web_copy_start(
    project_id: String,
    notes: Notes,
    state: State<'_, AppState>,
) -> Result<View, String> {
    let source = stored(&state, &project_id)?;
    state.web_copies.start(&project_id, source, notes).await
}

/// The service cannot take files of the project yet: the rest is copied without them.
#[tauri::command]
pub async fn web_copy_without_files(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<View, String> {
    let source = stored(&state, &project_id)?;
    state.web_copies.without_files(&project_id, source).await
}

/// `without` is how many files are missing, if somebody was shown that and wants the rest.
#[tauri::command]
pub async fn web_copy_continue(
    project_id: String,
    without: Option<u64>,
    state: State<'_, AppState>,
) -> Result<View, String> {
    let source = stored(&state, &project_id)?;
    state.web_copies.resume(&project_id, source, without).await
}

#[tauri::command]
pub async fn web_copy_cancel(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<View, String> {
    stored(&state, &project_id)?;
    state.web_copies.cancel(&project_id).await
}

/// Puts away what is left here, without telling the service.
#[tauri::command]
pub async fn web_copy_forget(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<View, String> {
    stored(&state, &project_id)?;
    state.web_copies.forget(&project_id).await
}

/// Opens the address that the person has pasted, in the browser. The page names
/// none: it could have been made to name another one.
#[tauri::command]
pub async fn web_copy_open(
    project_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let address = state
        .web_copies
        .address(&project_id)
        .ok_or_else(|| MoveError::NoCopy.to_string())?;
    crate::url_open::open_url_external(app, address).await
}
