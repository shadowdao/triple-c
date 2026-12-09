//! Disk visibility and cleanup (triple-c#89). The logic lives in
//! `docker::disk`; these are the IPC entry points.
//!
//! `delete_orphan_volume` is the only destructive one, and it trusts nothing
//! the webview sends: the confirmation must be the volume's name, and the
//! volume must still be an orphan by a detection re-run at the moment of the
//! delete. Without both it would be a delete-any-volume primitive.

use std::collections::HashSet;

use tauri::State;

use crate::docker::container::{config_volume_name, home_volume_name};
use crate::docker::disk::{caches, orphans, usage};
use crate::host::ContainerTarget;
use crate::AppState;

/// The live-project ids, or why they cannot be trusted. Read fresh per call.
async fn known_project_ids(state: &State<'_, AppState>) -> Result<HashSet<String>, String> {
    let in_memory: Vec<String> = state.projects_store.list().into_iter().map(|p| p.id).collect();
    let store = state.projects_store.clone();
    let (on_disk, corrupt_since) =
        tokio::task::spawn_blocking(move || (store.ids_on_disk(), store.corrupt_since()))
            .await
            .map_err(|e| format!("Could not read the project list: {}", e))?;
    orphans::trusted_project_ids(&in_memory, on_disk, corrupt_since.as_deref())
}

/// Home/config volumes no project owns. Never deletes anything.
#[tauri::command]
pub async fn list_orphan_volumes(
    state: State<'_, AppState>,
) -> Result<orphans::OrphanVolumeReport, String> {
    let known = known_project_ids(&state).await;
    Ok(orphans::list_orphan_volumes(known).await)
}

/// Delete one orphaned volume. `confirmation` is what the user typed.
#[tauri::command]
pub async fn delete_orphan_volume(
    name: String,
    confirmation: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let known = known_project_ids(&state).await;
    orphans::delete_orphan_volume(&name, &confirmation, known).await
}

/// Every volume's size, from the shared measurement. Slow on a big host; it
/// answers "pending" after [`usage::USAGE_WAIT`] and keeps measuring.
#[tauri::command]
pub async fn get_volume_sizes(refresh: Option<bool>) -> Result<usage::VolumeSizes, String> {
    Ok(usage::volume_sizes(refresh.unwrap_or(false)).await)
}

/// A local project's home volume, config volume and container writable layer.
#[tauri::command]
pub async fn get_project_disk_usage(
    project_id: String,
    refresh: Option<bool>,
    state: State<'_, AppState>,
) -> Result<usage::ProjectDiskUsage, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    if project.is_aws() {
        return Err("Disk usage is shown for local Docker projects only.".to_string());
    }
    match usage::usage_snapshot(refresh.unwrap_or(false), usage::USAGE_WAIT).await {
        Ok(snapshot) => Ok(usage::project_usage(
            &snapshot,
            &home_volume_name(&project.id),
            &config_volume_name(&project.id),
            project.container_id.as_deref(),
            &project.container_name(),
        )),
        Err(e) => {
            let (error, pending) = usage::describe(e);
            Ok(usage::ProjectDiskUsage {
                home_warn_bytes: usage::HOME_VOLUME_WARN_BYTES,
                error: Some(error),
                pending,
                ..Default::default()
            })
        }
    }
}

/// Run the safe cache cleanups in a running local project's container.
#[tauri::command]
pub async fn clear_project_caches(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<caches::CacheClearReport, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    if project.is_aws() {
        return Err("Clear caches is available for local Docker projects only.".to_string());
    }
    // Refuse to *start* while a recreate, reset, migration or removal holds the
    // project — but do not hold the claim for the exec. The clear can run for
    // many minutes; holding the exclusive claim that long would refuse Stop,
    // Remove, Reset and Migrate, and would be released at the timeout while
    // the script carried on anyway. Not holding it is safe because the exec
    // lives inside the container: whatever stops or removes the container ends
    // the exec with it, and the report then says it did not finish. The only
    // overlap this has to prevent is a second clear of the same project, which
    // `caches::claim` does without blocking anything else.
    drop(crate::project_lock::try_acquire(
        &project_id,
        crate::project_lock::ProjectOp::CacheClear,
    )?);
    let _clearing = caches::claim(&project_id)?;
    let target = ContainerTarget::for_project(&project).ok_or_else(|| {
        "The container is not running. Start the project to clear its caches.".to_string()
    })?;
    let report = caches::clear_caches(&target).await?;
    log::info!(
        "Cleared caches for project {}: {} bytes freed",
        project_id,
        report.freed_bytes
    );
    Ok(report)
}
