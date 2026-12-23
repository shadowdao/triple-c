use tauri::State;

use crate::docker;
use crate::models::{container_config, ContainerInfo};
use crate::AppState;

#[tauri::command]
pub async fn check_docker() -> Result<bool, String> {
    docker::check_docker_available().await
}

/// Like `check_docker`, but says *why* Docker is unavailable.
#[tauri::command]
pub async fn check_docker_status() -> Result<docker::status::DockerStatus, String> {
    Ok(docker::client::docker_status().await)
}

/// What "Default" means for a project's memory and process limits on this
/// Docker engine. Never an error: an unread engine is a missing number.
#[tauri::command]
pub async fn get_resource_limit_defaults() -> Result<docker::limits::LimitDefaults, String> {
    Ok(docker::limits::defaults().await)
}

#[tauri::command]
pub async fn check_image_exists(state: State<'_, AppState>) -> Result<bool, String> {
    let settings = state.settings_store.get();
    let image_name = container_config::resolve_image_name(&settings.image_source, &settings.custom_image_name);
    docker::image_exists(&image_name).await
}

#[tauri::command]
pub async fn build_image(app_handle: tauri::AppHandle) -> Result<(), String> {
    use tauri::Emitter;
    docker::build_image(move |msg| {
        let _ = app_handle.emit("image-build-progress", msg);
    })
    .await
}

#[tauri::command]
pub async fn get_container_info(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Option<ContainerInfo>, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    // An AWS project has no Docker container (its own name could match a
    // stale one from before it moved to AWS).
    if project.is_aws() {
        return Ok(None);
    }
    docker::get_container_info(&project).await
}

