mod auth_bridge;
mod aws;
mod browser_view;
#[cfg(test)]
mod command_census;
mod commands;
mod container_watch;
mod oom_notice;
#[cfg(target_os = "linux")]
mod linux_media;
mod docker;
mod host;
pub mod file_viewer;
mod install_helper;
mod logging;
mod marketplace;
mod models;
mod move_to_web;
mod project_lock;
mod sidecar_placeholder;
mod storage;
#[cfg(all(test, unix))]
mod test_scripts;
mod util;
pub mod url_open;
pub mod web_terminal;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use auth_bridge::AuthBridgeManager;
use host::ExecSessionManager;
use storage::projects_store::ProjectsStore;
use storage::settings_store::SettingsStore;
use tauri::async_runtime::JoinHandle;
use tauri::{Emitter, Manager};
use tokio::sync::watch;
use web_terminal::WebTerminalServer;

pub struct AppState {
    pub projects_store: Arc<ProjectsStore>,
    pub settings_store: Arc<SettingsStore>,
    pub exec_manager: Arc<ExecSessionManager>,
    pub auth_bridge: Arc<AuthBridgeManager>,
    pub web_terminal_server: Arc<tokio::sync::Mutex<Option<WebTerminalServer>>>,
    pub lifecycle: Arc<Lifecycle>,
    /// The file `preview_settings_import` last decrypted successfully, held
    /// so `apply_settings_import` can re-read and re-decrypt the same file
    /// without the frontend ever passing a host path back to Rust as an
    /// argument — see the doc comment on `commands::settings_export_commands`
    /// for why that direction specifically is the one this app treats as
    /// dangerous. Deliberately re-decrypted rather than cached in plaintext:
    /// nothing here holds a decrypted secret in memory for longer than one
    /// command's execution.
    ///
    /// Also pins a hash of the file's ciphertext at preview time, so
    /// `apply_settings_import` can refuse to proceed if the file on disk
    /// changed underneath the pending import — otherwise confirming a
    /// preview is not actually binding on what gets applied.
    pub pending_settings_import:
        Arc<tokio::sync::Mutex<Option<commands::settings_export_commands::PendingSettingsImport>>>,
    pub marketplace: Arc<marketplace::MarketplaceManager>,
    /// The copies of projects to Triple-C Web that are under way.
    pub web_copies: Arc<move_to_web::Copies>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Startup / shutdown coordination
// ─────────────────────────────────────────────────────────────────────────────

/// Total wall-clock budget for teardown before the process exits regardless.
///
/// Six teardown steps used to run *serially* inside a `block_on` on the
/// window-event thread with no timeout: two container stops at Docker's default
/// 10s grace, a `docker exec` per browser-view project, and every bollard call
/// inheriting a 120s client timeout. Quitting after Docker Desktop had already
/// gone away froze the window for minutes. Nothing here is worth more than a
/// few seconds of a user's exit.
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(8);

/// How long the in-flight auto-start tasks get to notice cancellation before
/// they are aborted. They only have to reach their next await point.
const STARTUP_CANCEL_BUDGET: Duration = Duration::from_secs(3);

/// Backoff (seconds) between auto-start attempts. Docker Desktop routinely
/// takes 30-60s to accept API calls after login, which is exactly the window in
/// which Triple-C used to be launched, fail once, and stay broken for the whole
/// session.
const AUTOSTART_DELAYS: [u64; 8] = [0, 2, 4, 8, 15, 15, 30, 30];

/// Owns the "is the app going away?" signal and the handles of the background
/// tasks started during `setup`.
///
/// Both auto-starts are fire-and-forget, and quitting quickly used to race
/// them: `CloseRequested` stopped a gateway container that did not exist yet,
/// and the detached task then created and started it *after* the app was gone —
/// leaving an orphan proxy holding a provider key. The same shape orphaned the
/// web terminal, whose task wrote its server into the state slot that
/// `CloseRequested` had already `take()`-n. Shutdown therefore cancels and
/// waits for these tasks *before* running teardown, so teardown always sees the
/// final state of the world.
pub struct Lifecycle {
    cancel: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    shutting_down: AtomicBool,
}

impl Lifecycle {
    fn new() -> Self {
        let (cancel, _) = watch::channel(false);
        Self {
            cancel,
            tasks: Mutex::new(Vec::new()),
            shutting_down: AtomicBool::new(false),
        }
    }

    /// A receiver that flips to `true` when the app starts shutting down.
    pub fn cancellation(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.cancel.borrow()
    }

    /// Register a startup task so shutdown can wait for it.
    fn track(&self, handle: JoinHandle<()>) {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(handle);
    }

    /// `true` the first time only — the window can emit `CloseRequested` again
    /// once we ask the app to exit, and teardown must not restart.
    fn begin_shutdown(&self) -> bool {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return false;
        }
        // `send_replace`, not `send`: `send` reports an error *and leaves the
        // value untouched* when nothing is subscribed, which is exactly the
        // case when neither auto-start is enabled — and `is_shutting_down` (the
        // web terminal's check) reads that stored value.
        self.cancel.send_replace(true);
        true
    }

    /// Let the tracked startup tasks unwind, then abort whatever is left.
    async fn settle_startup_tasks(&self) {
        let mut handles: Vec<JoinHandle<()>> = std::mem::take(
            &mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()),
        );
        if handles.is_empty() {
            return;
        }
        let settle = async {
            for handle in &mut handles {
                let _ = handle.await;
            }
        };
        if tokio::time::timeout(STARTUP_CANCEL_BUDGET, settle).await.is_err() {
            log::warn!("Startup tasks did not settle in time — aborting them");
            for handle in &handles {
                handle.abort();
            }
        }
    }
}

/// Run an auto-start until it succeeds, the app quits, or the retries run out.
///
/// Without this a launch that beats the Docker daemon (or Docker Desktop) to
/// readiness left the gateway and STT down for the entire session, with no
/// path back: nothing re-attempts them.
async fn autostart_with_retry<F, Fut>(label: &str, mut cancel: watch::Receiver<bool>, mut attempt: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    for (index, delay) in AUTOSTART_DELAYS.iter().enumerate() {
        if *delay > 0 {
            tokio::select! {
                _ = cancel.changed() => return,
                _ = tokio::time::sleep(Duration::from_secs(*delay)) => {}
            }
        }
        if *cancel.borrow() {
            return;
        }

        // Cancellation races the attempt itself, not just the backoff, so a
        // quick quit isn't held up by an in-flight Docker call — and, more
        // importantly, so the attempt cannot complete after teardown has run.
        let result = tokio::select! {
            _ = cancel.changed() => return,
            r = attempt() => r,
        };

        match result {
            Ok(()) => {
                if index > 0 {
                    log::info!("{} auto-start succeeded on attempt {}", label, index + 1);
                }
                return;
            }
            Err(e) => {
                let last = index + 1 == AUTOSTART_DELAYS.len();
                if index == 0 {
                    log::warn!("{} auto-start failed ({}) — will retry", label, e);
                } else if last {
                    log::error!("{} auto-start gave up after {} attempts: {}", label, index + 1, e);
                } else {
                    log::debug!("{} auto-start attempt {} failed: {}", label, index + 1, e);
                }
            }
        }
    }
}

/// The detached OpenTofu runner (`aws::tofu`): `Some(exit code)` when this
/// process was started as one, `None` for a normal launch. `main` asks
/// before anything Tauri or GTK starts, so a runner never opens a window.
pub fn tofu_runner_main() -> Option<i32> {
    aws::tofu::runner_main(std::env::args_os())
}

pub fn run() {
    logging::init();

    let projects_store = Arc::new(match ProjectsStore::new() {
        Ok(s) => s,
        Err(e) => {
            log::error!("Failed to initialize projects store: {}", e);
            panic!("Failed to initialize projects store: {}", e);
        }
    });
    let settings_store = Arc::new(match SettingsStore::new() {
        Ok(s) => s,
        Err(e) => {
            log::error!("Failed to initialize settings store: {}", e);
            panic!("Failed to initialize settings store: {}", e);
        }
    });
    let exec_manager = Arc::new(ExecSessionManager::new());
    let auth_bridge = Arc::new(AuthBridgeManager::new());
    let lifecycle = Arc::new(Lifecycle::new());
    let marketplace = Arc::new(marketplace::MarketplaceManager::new(
        dirs::data_dir()
            .map(|d| d.join("triple-c"))
            .unwrap_or_else(|| std::env::temp_dir().join("triple-c")),
    ));
    let marketplace_setup = marketplace.clone();
    let app_for_copies = Arc::new(std::sync::OnceLock::new());
    let web_copies = commands::move_commands::copies(app_for_copies.clone());

    // Clone Arcs for the setup closure (web terminal auto-start)
    let projects_store_setup = projects_store.clone();
    let settings_store_setup = settings_store.clone();
    let exec_manager_setup = exec_manager.clone();
    let lifecycle_setup = lifecycle.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            projects_store,
            settings_store,
            exec_manager,
            auth_bridge,
            web_terminal_server: Arc::new(tokio::sync::Mutex::new(None)),
            lifecycle,
            pending_settings_import: Arc::new(tokio::sync::Mutex::new(None)),
            marketplace,
            web_copies,
        })
        .manage(file_viewer::registry::ViewerRegistry::default())
        .setup(move |app| {
            let _ = app_for_copies.set(app.handle().clone());
            #[cfg(target_os = "linux")]
            linux_media::enable_microphone(app.handle());

            match tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png")) {
                Ok(icon) => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.set_icon(icon);
                    }
                }
                Err(e) => {
                    log::error!("Failed to load window icon: {}", e);
                }
            }

            // ── Startup disk housekeeping ────────────────────────────────
            // Until now the only sweep ran *after* a recreation, so a user who
            // simply stopped launching a project kept its orphaned snapshot
            // layers forever, and anything a crash left behind (a probe
            // container pinning a base image, a rollback pin whose migration
            // record is gone) had no path back at all. All of it is
            // read-mostly and finishes in well under a second on an idle daemon,
            // but they are detached anyway: housekeeping must never delay the
            // window appearing, and a daemon that is not running yet is a
            // logged warning rather than a failed start.
            //
            // Ordering matters. Probes are removed first because a probe holds
            // an image open and the sweep will not force — both the probe
            // containers and the probe images, the latter being the one orphan
            // the sweep can never reach on its own; pins are untagged
            // second so the images they were holding are dangling by the time
            // the sweep lists them; the sweep runs last and collects both.
            let projects_store_for_cleanup = projects_store_setup.clone();
            let settings_store_for_cleanup = settings_store_setup.clone();
            // Bundles hold whole conversations; no daemon is needed to remove them.
            tauri::async_runtime::spawn_blocking(crate::move_to_web::sweep_logged);
            tauri::async_runtime::spawn(async move {
                crate::docker::reap_probe_containers().await;
                // Probe *images* too, and for a sharper reason: a probe
                // container merely pins an image the sweep then refuses to
                // touch, whereas a leftover probe image is tagged and so
                // nothing else in this app can ever collect it. See
                // `reap_probe_images`.
                crate::docker::reap_probe_images().await;
                let reaped = crate::docker::reap_stale_migration_pins().await;
                if reaped > 0 {
                    log::info!("Startup housekeeping dropped {} stale rollback pin(s)", reaped);
                }
                // Old *tagged* sandbox images (triple-c#89): untagging one
                // that is the last name of its image removes it; one still
                // pinned by a container or a snapshot is kept. By tag, never
                // by id — see `docker::disk::sandbox_tags`.
                let settings = settings_store_for_cleanup.get();
                let configured = crate::models::container_config::resolve_image_name(
                    &settings.image_source,
                    &settings.custom_image_name,
                );
                crate::docker::disk::sandbox_tags::sweep_old_sandbox_tags_logged(&configured).await;
                crate::docker::sweep_orphaned_snapshots_logged("startup").await;
                // A container/image/volume `remove_project` could not delete
                // is recorded rather than lost — see triple-c#31 — and this is
                // the only place anything ever retries it. Takes the store so
                // it can refuse to touch a project that turns out to still be
                // live — see the long comment on the function itself.
                crate::commands::project_commands::retry_pending_cleanup_logged(
                    &projects_store_for_cleanup,
                )
                .await;
            });

            // Notice a project container that stops without the app asking
            // (its keepalive killed, an OOM, a `docker stop` from a shell) and
            // flip the project to Stopped. One daemon-side-filtered event
            // subscription for the app's lifetime — see `container_watch`.
            lifecycle_setup.track(container_watch::spawn(
                app.handle().clone(),
                projects_store_setup.clone(),
                crate::host::watch::ExitSource::Docker,
                lifecycle_setup.cancellation(),
            ));
            // The same for AWS projects: a DescribeTasks poll every 15 s over
            // the tasks of Running AWS projects (none: no AWS calls at all).
            lifecycle_setup.track(container_watch::spawn(
                app.handle().clone(),
                projects_store_setup.clone(),
                crate::host::watch::ExitSource::Aws(crate::host::watch::AwsWatch::new(
                    std::sync::Arc::new(crate::host::aws_host::StoreTaskLookup {
                        projects: projects_store_setup.clone(),
                        settings: settings_store_setup.clone(),
                    }),
                )),
                lifecycle_setup.cancellation(),
            ));

            // Marketplaces: refresh each once at startup, in the background.
            // Failures are logged, not toasted — the Marketplace tab shows them.
            {
                let settings = settings_store_setup.get();
                let settings_store = settings_store_setup.clone();
                let marketplace = marketplace_setup.clone();
                tauri::async_runtime::spawn(async move {
                    for m in &settings.marketplaces {
                        // Reads the store again under the lock: one removed
                        // since startup is skipped (PR review #6).
                        let current = || settings_store.get();
                        let snap = crate::marketplace::refresh_marketplace(&marketplace, &current, &m.id).await;
                        if let Some(e) = snap.fetch_error {
                            log::warn!("Marketplace \"{}\" could not be refreshed at startup: {}", m.name, e);
                        }
                    }
                });
            }

            // Auto-start web terminal server if enabled in settings
            let settings = settings_store_setup.get();
            if settings.web_terminal.enabled {
                if let Some(token) = &settings.web_terminal.access_token {
                    let token = token.clone();
                    let port = settings.web_terminal.port;
                    let exec_mgr = exec_manager_setup.clone();
                    let proj_store = projects_store_setup.clone();
                    let set_store = settings_store_setup.clone();
                    let state = app.state::<AppState>();
                    let web_server_mutex = state.web_terminal_server.clone();
                    let lifecycle = lifecycle_setup.clone();

                    let handle = tauri::async_runtime::spawn(async move {
                        match WebTerminalServer::start(
                            port,
                            token,
                            exec_mgr,
                            proj_store,
                            set_store,
                        )
                        .await
                        {
                            Ok(server) => {
                                // The app may have been asked to quit while the
                                // server was coming up, in which case teardown
                                // has already emptied this slot and would never
                                // look at it again. Stop it here instead of
                                // storing an orphan.
                                if lifecycle.is_shutting_down() {
                                    server.stop();
                                    log::info!("Web terminal stopped immediately: app is exiting");
                                    return;
                                }
                                let mut guard = web_server_mutex.lock().await;
                                *guard = Some(server);
                                log::info!("Web terminal auto-started on port {}", port);
                            }
                            Err(e) => {
                                log::error!("Failed to auto-start web terminal: {}", e);
                            }
                        }
                    });
                    lifecycle_setup.track(handle);
                }
            }

            // Auto-start STT container if enabled in settings
            if settings.stt.enabled {
                let stt_settings = settings.stt.clone();
                let cancel = lifecycle_setup.cancellation();
                let handle = tauri::async_runtime::spawn(async move {
                    autostart_with_retry("STT container", cancel, || async {
                        let status = docker::stt::ensure_stt_running(&stt_settings).await?;
                        if status.running {
                            log::info!("STT container auto-started on port {}", stt_settings.port);
                            Ok(())
                        } else {
                            Err("container not running after ensure_stt_running".to_string())
                        }
                    })
                    .await;
                });
                lifecycle_setup.track(handle);
            }

            // Auto-start model gateway container if enabled in settings
            if settings.gateway.enabled {
                let gateway_settings = settings.gateway.clone();
                let cancel = lifecycle_setup.cancellation();
                let handle = tauri::async_runtime::spawn(async move {
                    autostart_with_retry("Model gateway", cancel, || async {
                        let status =
                            docker::gateway::ensure_gateway_running(&gateway_settings).await?;
                        if status.running {
                            log::info!(
                                "Model gateway auto-started on port {}",
                                gateway_settings.port
                            );
                            Ok(())
                        } else {
                            Err("container not running after ensure_gateway_running".to_string())
                        }
                    })
                    .await;
                });
                lifecycle_setup.track(handle);
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // This handler fires for *every* window, and what follows stops
                // containers and exits the process. Only the main window means
                // that. Secondary windows — the browser view's pop-out — are
                // closed and reopened freely and must just close.
                if window.label() != "main" {
                    return;
                }

                let state = window.state::<AppState>();
                let lifecycle = state.lifecycle.clone();

                // Already shutting down: let the window close. That covers our
                // own `exit` unwinding it, and it deliberately leaves a second
                // click on the X as a force-quit — teardown is a courtesy, not
                // a hostage situation.
                if !lifecycle.begin_shutdown() {
                    return;
                }

                let exec_manager = state.exec_manager.clone();
                let auth_bridge = state.auth_bridge.clone();
                let web_terminal_server = state.web_terminal_server.clone();
                drop(state);

                // Teardown talks to Docker, so it cannot be instant. Keep the
                // window alive and tell the UI what is happening rather than
                // blocking the event thread on it and looking hung.
                api.prevent_close();
                let _ = window.emit("app-shutting-down", ());

                let app_handle = window.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let teardown = async {
                        // First: let the auto-starts unwind. Anything they are
                        // midway through creating has to exist before the stops
                        // below run, or it outlives the app.
                        lifecycle.settle_startup_tasks().await;

                        // Then everything else, concurrently — these touch
                        // different subsystems and nothing here depends on
                        // another's result. Serially, the two container stops
                        // alone were 20s of Docker's default grace period.
                        let web_terminal = async {
                            if let Some(server) = web_terminal_server.lock().await.take() {
                                server.stop();
                            }
                        };
                        let stop_stt = async {
                            if let Err(e) = docker::stt::stop_stt_container().await {
                                log::warn!("Failed to stop the STT container on exit: {}", e);
                            }
                        };
                        let stop_gateway = async {
                            if let Err(e) = docker::gateway::stop_gateway_container().await {
                                log::warn!("Failed to stop the model gateway on exit: {}", e);
                            }
                        };
                        tokio::join!(
                            web_terminal,
                            stop_stt,
                            stop_gateway,
                            exec_manager.close_all_sessions(),
                            auth_bridge.stop_all(),
                            browser_view::manager().stop_all(),
                            // Each AWS tunnel is a session-manager-plugin
                            // child that `exit` would not end.
                            crate::host::tunnels::close_all(),
                        );
                    };

                    if tokio::time::timeout(SHUTDOWN_BUDGET, teardown).await.is_err() {
                        log::warn!(
                            "Shutdown exceeded {}s — exiting with teardown incomplete",
                            SHUTDOWN_BUDGET.as_secs()
                        );
                    }
                    app_handle.exit(0);
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Disk (triple-c#89)
            commands::disk_commands::list_orphan_volumes,
            commands::disk_commands::delete_orphan_volume,
            commands::disk_commands::get_volume_sizes,
            commands::disk_commands::get_project_disk_usage,
            commands::disk_commands::clear_project_caches,
            // Docker
            commands::docker_commands::check_docker,
            commands::docker_commands::check_docker_status,
            commands::docker_commands::get_resource_limit_defaults,
            commands::docker_commands::check_image_exists,
            commands::docker_commands::build_image,
            commands::docker_commands::get_container_info,
            // Projects
            commands::project_commands::list_projects,
            commands::project_commands::add_project,
            commands::project_commands::remove_project,
            commands::project_commands::update_project,
            commands::project_commands::start_project_container,
            commands::project_commands::stop_project_container,
            commands::project_commands::check_unsaved_work,
            commands::project_commands::aws_task_log,
            commands::project_commands::aws_workspace_status,
            commands::project_commands::aws_environment_max_hours,
            commands::project_commands::aws_ec2_capacity,
            commands::project_commands::ec2_fit_problem,
            commands::project_commands::remove_aws_resources,
            commands::project_commands::rebuild_project_container,
            commands::project_commands::reconcile_project_statuses,
            commands::project_commands::reconcile_aws_projects,
            // Notes
            commands::notes_commands::list_notes,
            commands::notes_commands::save_note,
            commands::notes_commands::delete_note,
            // Container base-image migration
            commands::migration_commands::get_container_staleness,
            commands::migration_commands::migrate_project_to_base,
            commands::migration_commands::confirm_migration,
            commands::migration_commands::rollback_migration,
            commands::migration_commands::get_migration_state,
            // Copy to Triple-C Web
            commands::move_commands::web_copy_state,
            commands::move_commands::web_copy_look,
            commands::move_commands::web_copy_look_files,
            commands::move_commands::web_copy_check_files,
            commands::move_commands::web_copy_stop_looking,
            commands::move_commands::web_copy_sign_in,
            commands::move_commands::web_copy_ask_room,
            commands::move_commands::web_copy_start,
            commands::move_commands::web_copy_without_files,
            commands::move_commands::web_copy_continue,
            commands::move_commands::web_copy_cancel,
            commands::move_commands::web_copy_forget,
            commands::move_commands::web_copy_open,
            // Auth bridge
            commands::auth_bridge_commands::set_auth_bridge_enabled,
            commands::auth_bridge_commands::get_auth_bridge_status,
            // Browser view (Playwright dashboard pane)
            browser_view::commands::set_browser_view_enabled,
            browser_view::commands::get_browser_view_status,
            browser_view::commands::check_browser_view_support,
            browser_view::commands::install_browser_view_support,
            browser_view::commands::install_browser_view_browser,
            browser_view::commands::open_browser_view_popout,
            browser_view::commands::close_browser_view_popout,
            browser_view::commands::get_browser_view_popout_state,
            browser_view::commands::set_browser_view_popout_always_on_top,
            browser_view::commands::open_page_in_container_browser,
            browser_view::commands::set_container_page_viewport,
            browser_view::commands::get_container_page_state,
            browser_view::commands::close_container_page,
            browser_view::commands::set_browser_view_match_window,
            browser_view::commands::get_browser_view_match_window,
            // Shared Claude Code auth token
            commands::auth_token_commands::acquire_claude_token,
            commands::auth_token_commands::submit_claude_token_code,
            commands::auth_token_commands::cancel_claude_token,
            commands::auth_token_commands::has_claude_token,
            commands::auth_token_commands::clear_claude_token,
            commands::auth_token_commands::sweep_claude_token_snapshots,
            // Marketplace
            commands::marketplace_commands::list_marketplace_snapshots,
            commands::marketplace_commands::refresh_marketplaces,
            commands::marketplace_commands::add_marketplace,
            commands::marketplace_commands::update_marketplace,
            commands::marketplace_commands::remove_marketplace,
            commands::marketplace_commands::install_marketplace_item,
            commands::marketplace_commands::uninstall_marketplace_item,
            commands::marketplace_commands::set_global_item_disabled,
            commands::marketplace_commands::forget_marketplace_installs,
            commands::marketplace_commands::list_marketplace_updates,
            commands::marketplace_commands::marketplace_item_diff,
            commands::marketplace_commands::marketplace_plugin_components,
            commands::marketplace_commands::update_marketplace_item,
            commands::marketplace_commands::apply_marketplace_now,
            commands::marketplace_commands::get_marketplace_sync_report,
            commands::marketplace_commands::add_marketplace_token_account,
            commands::marketplace_commands::add_marketplace_gh_host_account,
            commands::marketplace_commands::start_marketplace_gh_container_login,
            commands::marketplace_commands::cancel_marketplace_gh_login,
            commands::marketplace_commands::test_marketplace_account,
            commands::marketplace_commands::remove_marketplace_account,
            commands::marketplace_commands::marketplace_gh_host_available,
            // Settings
            commands::settings_commands::get_settings,
            commands::settings_commands::update_settings,
            commands::settings_commands::pull_image,
            commands::settings_commands::detect_aws_config,
            commands::settings_commands::inspect_ca_cert_path,
            commands::settings_commands::list_aws_profiles,
            // AWS host connections
            commands::host_commands::add_aws_profile_connection,
            commands::host_commands::add_aws_keys_connection,
            commands::host_commands::update_aws_connection,
            commands::host_commands::remove_host_connection,
            commands::host_commands::aws_connection_identity,
            commands::host_commands::aws_connection_sso_login,
            commands::host_commands::check_aws_permissions,
            commands::host_commands::aws_policy_document,
            commands::host_commands::aws_cost_estimate,
            commands::environment_commands::detect_aws_environments,
            commands::environment_commands::deploy_aws_environment,
            commands::environment_commands::update_aws_environment,
            commands::environment_commands::repair_aws_environment,
            commands::environment_commands::destroy_incomplete_aws_environment,
            commands::environment_commands::unlock_aws_state,
            commands::environment_commands::follow_aws_deployment,
            commands::environment_commands::cancel_aws_deployment,
            commands::environment_commands::push_aws_saved_state,
            commands::environment_commands::onboard_aws_user,
            commands::environment_commands::list_ec2_instance_types,
            commands::environment_commands::deploy_aws_permissions_boundary,
            commands::environment_commands::save_aws_admin_bundle,
            commands::settings_commands::detect_host_timezone,
            // Settings export/import
            commands::settings_export_commands::export_settings,
            commands::settings_export_commands::preview_settings_import,
            commands::settings_export_commands::apply_settings_import,
            // Terminal
            commands::terminal_commands::open_terminal_session,
            commands::terminal_commands::terminal_input,
            commands::terminal_commands::terminal_resize,
            commands::terminal_commands::close_terminal_session,
            commands::terminal_commands::list_workspace_terminals,
            commands::terminal_commands::reattach_terminal_session,
            commands::terminal_commands::end_workspace_terminal,
            commands::terminal_commands::paste_image_to_terminal,
            commands::terminal_commands::upload_host_file_to_terminal,
            commands::terminal_commands::start_audio_bridge,
            commands::terminal_commands::send_audio_data,
            commands::terminal_commands::stop_audio_bridge,
            // Files
            commands::file_commands::list_container_files,
            commands::file_commands::download_container_backup,
            commands::file_commands::download_container_file,
            commands::file_commands::upload_files_to_container,
            commands::file_commands::read_container_file,
            commands::file_commands::rename_container_path,
            commands::file_commands::create_container_directory,
            // Terminal file viewer
            commands::file_viewer_commands::open_file_viewer,
            commands::file_viewer_commands::viewer_get_state,
            commands::file_viewer_commands::viewer_choose_file,
            commands::file_viewer_commands::viewer_read_file,
            commands::file_viewer_commands::viewer_poll_file,
            commands::file_viewer_commands::viewer_write_file,
            // AWS
            commands::aws_commands::aws_sso_refresh,
            // Updates
            commands::update_commands::get_app_version,
            commands::update_commands::check_for_updates,
            commands::update_commands::check_image_update,
            // Help
            commands::help_commands::get_help_content,
            // Opening a link in the host browser (see `url_open` for why this
            // is not `@tauri-apps/plugin-opener` on Linux)
            url_open::open_url_external,
            // Install helper
            commands::install_helper_commands::detect_install_options,
            commands::install_helper_commands::run_docker_install,
            // Web Terminal
            commands::web_terminal_commands::start_web_terminal,
            commands::web_terminal_commands::stop_web_terminal,
            commands::web_terminal_commands::get_web_terminal_status,
            commands::web_terminal_commands::regenerate_web_terminal_token,
            // STT
            commands::stt_commands::get_stt_status,
            commands::stt_commands::start_stt,
            commands::stt_commands::stop_stt,
            commands::stt_commands::build_stt_image,
            commands::stt_commands::pull_stt_image,
            commands::stt_commands::transcribe_audio,
            // Model gateway (LiteLLM)
            commands::gateway_commands::get_gateway_status,
            commands::gateway_commands::start_gateway,
            commands::gateway_commands::stop_gateway,
            commands::gateway_commands::check_gateway_health,
            commands::gateway_commands::build_gateway_image,
            commands::gateway_commands::pull_gateway_image,
            commands::gateway_commands::set_gateway_api_key,
            commands::gateway_commands::clear_gateway_api_key,
            commands::gateway_commands::get_gateway_auth_token,
            commands::gateway_commands::regenerate_gateway_auth_token,
            // Container introspection (sessions / capabilities / scheduler)
            commands::inspect_commands::list_claude_sessions,
            commands::inspect_commands::list_container_capabilities,
            commands::inspect_commands::list_scheduled_tasks,
            commands::inspect_commands::add_scheduled_task,
            commands::inspect_commands::update_scheduled_task,
            commands::inspect_commands::get_scheduled_task_log,
            commands::inspect_commands::set_scheduled_task_enabled,
            commands::inspect_commands::run_scheduled_task_now,
            commands::inspect_commands::remove_scheduled_task,
            commands::inspect_commands::get_scheduler_notifications,
            commands::inspect_commands::clear_scheduler_notifications,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Drives the retry loop under a paused clock, so the real backoff schedule
    /// is exercised without waiting for it.
    async fn run_autostart(
        cancel: watch::Receiver<bool>,
        outcomes: Vec<Result<(), String>>,
    ) -> usize {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let outcomes = Arc::new(Mutex::new(outcomes.into_iter()));
        autostart_with_retry("test", cancel, move || {
            let counter = counter.clone();
            let outcomes = outcomes.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                outcomes
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or(Err("still down".to_string()))
            }
        })
        .await;
        calls.load(Ordering::SeqCst)
    }

    #[tokio::test(start_paused = true)]
    async fn a_working_autostart_runs_exactly_once() {
        let (_tx, rx) = watch::channel(false);
        assert_eq!(run_autostart(rx, vec![Ok(())]).await, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_autostart_that_beat_docker_to_readiness_recovers() {
        // The regression: Docker not being up yet used to cost the whole
        // session — gateway down, STT down, and nothing ever retried.
        let (_tx, rx) = watch::channel(false);
        let calls = run_autostart(
            rx,
            vec![
                Err("daemon not running".to_string()),
                Err("daemon not running".to_string()),
                Ok(()),
            ],
        )
        .await;
        assert_eq!(calls, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_permanently_failing_autostart_gives_up_rather_than_looping_forever() {
        let (_tx, rx) = watch::channel(false);
        assert_eq!(
            run_autostart(rx, vec![]).await,
            AUTOSTART_DELAYS.len(),
            "should attempt once per backoff step and then stop"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_quick_quit_stops_the_retries_before_they_start() {
        // Quitting before the first attempt must not leave a task that creates
        // and starts a container after teardown has already run.
        let (tx, rx) = watch::channel(false);
        tx.send(true).unwrap();
        assert_eq!(run_autostart(rx, vec![Ok(())]).await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_between_attempts_stops_the_retries() {
        let (tx, rx) = watch::channel(false);
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        autostart_with_retry("test", rx, move || {
            let counter = counter.clone();
            let tx = tx.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                // The app starts quitting while this attempt is in flight.
                let _ = tx.send(true);
                Err("daemon not running".to_string())
            }
        })
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shutdown_begins_exactly_once() {
        // `CloseRequested` fires again when our own `exit(0)` unwinds the
        // window; teardown must not start a second time.
        let lifecycle = Lifecycle::new();
        assert!(!lifecycle.is_shutting_down());
        assert!(lifecycle.begin_shutdown());
        assert!(lifecycle.is_shutting_down());
        assert!(!lifecycle.begin_shutdown());
    }

    #[tokio::test]
    async fn beginning_shutdown_notifies_already_running_startup_tasks() {
        let lifecycle = Lifecycle::new();
        let mut cancel = lifecycle.cancellation();
        assert!(!*cancel.borrow());
        lifecycle.begin_shutdown();
        assert!(cancel.changed().await.is_ok());
        assert!(*cancel.borrow());
    }

    #[tokio::test(start_paused = true)]
    async fn a_startup_task_that_ignores_cancellation_is_abandoned_not_awaited() {
        // The budget is what keeps a wedged auto-start from turning quit into a
        // multi-minute freeze.
        let lifecycle = Lifecycle::new();
        lifecycle.track(tauri::async_runtime::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
        }));
        lifecycle.begin_shutdown();
        let started = tokio::time::Instant::now();
        lifecycle.settle_startup_tasks().await;
        assert!(started.elapsed() <= STARTUP_CANCEL_BUDGET + Duration::from_secs(1));
    }

    /// The capability file is the app's entire IPC attack surface, and it is
    /// data — nothing in `cargo test` reads it, so a widened grant lands with a
    /// green suite. This is what noticing looks like.
    ///
    /// It exists because `core:default` was granted for months. That alias
    /// pulls in `core:image:default` → `allow-from-path`, which is an
    /// unconditional `std::fs::read` of any host path with no scope check, and
    /// nothing in the frontend has ever imported `@tauri-apps/api/image`.
    /// Every `#[tauri::command]` is registered, and every registration names a
    /// command that exists.
    ///
    /// This is the shape of the bug that caused the original OAuth-callback
    /// complaint: `set_auth_bridge_enabled` existed, worked, and had a typed
    /// frontend wrapper — with **zero call sites**. The switch the docs told
    /// users to flip was never wired to anything, so the bridge stayed off and
    /// every login callback was refused. Nothing failed; the feature was simply
    /// absent, and no test noticed because both halves compiled.
    ///
    /// The reverse direction matters too, and for a sharper reason: a command
    /// that is registered but reachable from nowhere is still IPC surface a
    /// compromised webview can call. `list_sibling_containers` — which returned
    /// every container on the daemon, including the user's unrelated work —
    /// sat in exactly that state, and this test is what found it. It has since
    /// been removed at all four levels: registration, command, docker helper,
    /// and the frontend wrapper and type.
    ///
    /// So this asserts the two lists agree, and leaves *deciding* what belongs
    /// on them to a human. It cannot see frontend call sites; `tsc` and the
    /// vitest suite cover that side.
    #[test]
    fn every_command_is_registered_exactly_once() {
        use std::collections::BTreeSet;

        let mut defined: BTreeSet<String> = BTreeSet::new();

        // Walk the source tree for the command attribute and take the `fn` name
        // that follows.
        //
        // The first version of this matched `line.trim() == "#[tauri::command]"`
        // exactly and broke on the first non-`#` line. An audit got five real,
        // compiling, unregistered commands past it — `#[tauri::command(async)]`,
        // `#[tauri::command(rename_all = "snake_case")]`, a trailing comment,
        // spaces in the path, and a bare `#[command]` after `use tauri::command`
        // — plus `pub(crate) fn` and a `///` line between attribute and `fn`.
        // Every one of those is a command the frontend could not call, which is
        // the bug this test exists for, and the test stayed green.
        //
        // The asymmetry matters: confusion on the *definition* side is a silent
        // pass, while on the *registration* side it fails loudly against
        // legitimate code — and rustc already covers that direction. So this
        // errs toward over-matching definitions.
        fn collect(dir: &std::path::Path, out: &mut BTreeSet<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    let lines: Vec<&str> = text.lines().collect();
                    for (i, line) in lines.iter().enumerate() {
                        let t = line.trim();
                        // `#[tauri::command]`, `#[tauri::command(async)]`,
                        // `#[tauri :: command]`, a bare `#[command]` under
                        // `use tauri::command`, and any of those with a
                        // trailing comment.
                        let attr = t.strip_prefix("#[").map(|a| {
                            a.split(']').next().unwrap_or("").replace(' ', "")
                        });
                        let is_command_attr = attr.is_some_and(|a| {
                            a == "command" || a == "tauri::command"
                                || a.starts_with("command(")
                                || a.starts_with("tauri::command(")
                        });
                        if !is_command_attr {
                            continue;
                        }
                        // Skip further attributes and doc comments rather than
                        // giving up at the first line that is not an attribute.
                        for next in lines.iter().skip(i + 1) {
                            let t = next.trim();
                            if t.starts_with('#') || t.starts_with("//") || t.is_empty() {
                                continue;
                            }
                            // Any visibility, then `fn` or `async fn`.
                            let after_vis = t
                                .strip_prefix("pub(crate) ")
                                .or_else(|| t.strip_prefix("pub(super) "))
                                .or_else(|| t.strip_prefix("pub(in crate) "))
                                .or_else(|| t.strip_prefix("pub "))
                                .unwrap_or(t);
                            let after_async =
                                after_vis.strip_prefix("async ").unwrap_or(after_vis);
                            if let Some(rest) = after_async.strip_prefix("fn ") {
                                if let Some(name) = rest.split(['(', '<']).next() {
                                    out.insert(name.trim().to_string());
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
        collect(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            &mut defined,
        );

        // The registration list, read from this file by the same parser `build.rs` uses to
        // declare the AppManifest — so if this test can see a command, the ACL can too.
        let ordered = crate::command_census::registered_commands(include_str!("lib.rs"))
            .expect("lib.rs should contain a generate_handler! list");
        let registered: BTreeSet<String> = ordered.iter().cloned().collect();

        assert!(
            !defined.is_empty() && !registered.is_empty(),
            "the scan found nothing — it has stopped testing anything (defined={}, registered={})",
            defined.len(),
            registered.len()
        );

        let unregistered: Vec<&String> = defined.difference(&registered).collect();
        assert!(
            unregistered.is_empty(),
            "these commands exist but are not registered, so the frontend cannot call them: {:?}",
            unregistered
        );

        let undefined: Vec<&String> = registered.difference(&defined).collect();
        assert!(
            undefined.is_empty(),
            "these are registered but no `#[tauri::command]` defines them: {:?}",
            undefined
        );

        // "exactly once" was in this test's name and not in its body: both
        // sides were sets, so registering the same command twice in a
        // hand-maintained 118-line list compiled, warned about nothing, and
        // passed here.
        let mut seen: Vec<&str> = Vec::new();
        let mut duplicated: Vec<&str> = Vec::new();
        for name in &ordered {
            if seen.contains(&name.as_str()) {
                duplicated.push(name);
            } else {
                seen.push(name);
            }
        }
        assert!(
            duplicated.is_empty(),
            "these are registered more than once: {:?}",
            duplicated
        );
    }

    #[test]
    fn the_capability_grants_are_the_ones_that_were_reviewed() {
        let raw = include_str!("../capabilities/default.json");
        let parsed: serde_json::Value =
            serde_json::from_str(raw).expect("capabilities/default.json must parse");
        let listed: Vec<String> = parsed["permissions"]
            .as_array()
            .expect("a `permissions` array")
            .iter()
            .map(|p| match p {
                // A scoped grant is an object; its identifier is what matters here.
                serde_json::Value::Object(o) => o["identifier"]
                    .as_str()
                    .expect("a scoped grant needs an identifier")
                    .to_string(),
                other => other.as_str().expect("a grant is a string or an object").to_string(),
            })
            .collect();

        // Plugin and core grants: the exact reviewed list, unchanged by the lockdown.
        let (bare, prefixed): (Vec<String>, Vec<String>) =
            listed.iter().cloned().partition(|g| !g.contains(':'));
        let mut sorted = prefixed;
        sorted.sort();
        let mut expected = vec![
            "core:event:allow-listen",
            "core:event:allow-unlisten",
            "core:webview:allow-internal-toggle-devtools",
            "dialog:allow-open",
            "dialog:allow-save",
        ];
        expected.sort();
        assert_eq!(
            sorted, expected,
            "the plugin/core capability set changed. That is allowed — but it is the IPC \
             surface a compromised webview can call, so update this list \
             deliberately rather than to make the test pass."
        );

        // App commands: since build.rs declares the AppManifest, the bare `allow-*` grants
        // are the complete list of app commands the main window may call. `build.rs` already
        // fails the build when they disagree with generate_handler!; this keeps the reviewed
        // rule ("every non-viewer command, exactly") visible where the plugin census lives.
        let registered = crate::command_census::registered_commands(include_str!("lib.rs"))
            .expect("lib.rs should contain a generate_handler! list");
        let mut expected_bare: Vec<String> = registered
            .iter()
            .filter(|c| crate::command_census::expected_windows(c) == ["main"])
            .map(|c| crate::command_census::allow_permission(c))
            .collect();
        expected_bare.sort();
        let mut bare = bare;
        bare.sort();
        assert_eq!(
            bare, expected_bare,
            "default.json's app-command grants must be exactly the main-window commands"
        );
        assert!(bare.len() >= 100, "the census found {} app grants; the parser has stopped seeing the list", bare.len());

        // Belt and braces: the `*:default` aliases are the specific trap here,
        // because they expand to a set the file never spells out. `store:*` in
        // particular was an arbitrary host-file read/write primitive.
        for grant in &listed {
            assert!(
                !grant.ends_with(":default"),
                "{} is an alias — it expands to permissions this file does not \
                 name. Enumerate them instead.",
                grant
            );
            assert!(
                !grant.starts_with("store:"),
                "store:* is `PathBuf::push` against AppData, which an absolute \
                 path discards: an arbitrary host-file read/write."
            );
        }
    }

    /// `build.rs` derives the AppManifest from the handler list and this reads back what
    /// tauri-build actually embedded. `cargo test` runs the build script first, so
    /// `gen/schemas/acl-manifests.json` is fresh. This guards against the committed/generated
    /// artifact diverging from `generate_handler!` — a stale `acl-manifests.json`, or a
    /// tauri-build naming change — using the same `registered_commands` parser `build.rs` used
    /// to derive the manifest in the first place. It is *not* independent of a parser dropout on
    /// its own: if `registered_commands` lost half the list, `build.rs` would declare half a
    /// manifest and this would still compare it against the same half. That guarantee is
    /// transitive, not local — `every_command_is_registered_exactly_once` covers it, by
    /// cross-checking the parser's output against an independent `#[tauri::command]` scan, so a
    /// parser regression that silently dropped commands fails there rather than going unnoticed
    /// here.
    #[test]
    fn the_generated_app_manifest_matches_the_handler_list() {
        use std::collections::BTreeSet;

        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/gen/schemas/acl-manifests.json");
        let raw = std::fs::read_to_string(path)
            .expect("gen/schemas/acl-manifests.json is written by build.rs on every build");
        let manifests: serde_json::Value =
            serde_json::from_str(&raw).expect("acl-manifests.json must parse");
        let app = manifests.get("__app-acl__").expect(
            "build.rs must declare an AppManifest — without it tauri skips the ACL for every \
             app command",
        );
        let embedded: BTreeSet<String> = app["permissions"]
            .as_object()
            .expect("the app manifest has a permissions map")
            .keys()
            .cloned()
            .collect();

        let registered = crate::command_census::registered_commands(include_str!("lib.rs"))
            .expect("lib.rs should contain a generate_handler! list");
        let expected: BTreeSet<String> = registered
            .iter()
            .flat_map(|c| {
                let allow = crate::command_census::allow_permission(c);
                let deny = format!("deny-{}", &allow["allow-".len()..]);
                [allow, deny]
            })
            .collect();

        assert!(registered.len() >= 100, "the parser sees {} commands", registered.len());
        assert_eq!(
            embedded, expected,
            "the embedded app manifest and generate_handler! disagree: build.rs and \
             tauri-build should have produced the same list"
        );
        assert!(
            app["permission_sets"].as_object().is_some_and(|s| s.is_empty()),
            "no permission sets: every grant is a literal allow-* string in a capability file"
        );
        assert!(app["default_permission"].is_null(), "no app `default` permission set");
    }

    /// `build.rs`'s `check_tauri_config` (inline `app.security.capabilities`, a JSON5/TOML tauri
    /// config, `TAURI_CONFIG`) only runs inside the build script, so it only re-runs on a clean
    /// build or in CI — cargo's incremental build has no reason to notice a new
    /// `tauri.<platform>.conf.json` dropped into an already-built tree (CLAUDE.md, "Known
    /// limit"). This runs the same check, using the same `command_census` functions build.rs
    /// calls, directly against the real `app/src-tauri` directory on every `cargo test`, so that
    /// gap is closed locally too.
    #[test]
    fn the_tauri_config_capability_check_runs_against_the_real_tree() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let mut problems = Vec::new();
        for entry in std::fs::read_dir(dir).expect("readable src-tauri/") {
            let path = entry.expect("readable entry in src-tauri/").path();
            let name = path
                .file_name()
                .expect("a directory entry has a file name")
                .to_string_lossy()
                .into_owned();
            match crate::command_census::tauri_config_file(&name) {
                None => {}
                Some(false) => problems.push(format!(
                    "{name}: the census reads JSON tauri configs only; a JSON5/TOML config \
                     could declare capabilities it cannot see"
                )),
                Some(true) => {
                    let json =
                        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
                    problems.extend(crate::command_census::tauri_config_problem(&name, &json));
                }
            }
        }
        if let Ok(json) = std::env::var("TAURI_CONFIG") {
            problems.extend(crate::command_census::tauri_config_problem("TAURI_CONFIG", &json));
        }
        assert!(
            problems.is_empty(),
            "cargo test found what build.rs would refuse on a clean build: {problems:?}"
        );
    }
}
