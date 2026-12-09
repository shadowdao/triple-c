use bollard::Docker;
use std::sync::Mutex;

static DOCKER: Mutex<Option<Docker>> = Mutex::new(None);

pub fn get_docker() -> Result<Docker, String> {
    let mut guard = DOCKER.lock().map_err(|e| format!("Lock poisoned: {}", e))?;
    if let Some(docker) = guard.as_ref() {
        return Ok(docker.clone());
    }
    let docker = Docker::connect_with_local_defaults()
        .map_err(|e| format!("Failed to connect to Docker daemon: {}", e))?;
    guard.replace(docker.clone());
    Ok(docker)
}

/// [`get_docker`] with a different request timeout, for the calls that
/// legitimately outlast bollard's default 120 s: `system df` on a big host
/// (`docker::disk::usage`) and `docker commit` ([`get_docker_for_commit`]).
/// The shared client is untouched.
pub fn get_docker_with_timeout(timeout: std::time::Duration) -> Result<Docker, String> {
    Ok(get_docker()?.with_timeout(timeout))
}

/// How long a `docker commit` may take before the app gives up on it.
///
/// The daemon answers a commit only once the whole layer is written, and the
/// shared client's 120 s request timeout covers waiting for that answer. A
/// container moved onto a new base with its packages replayed is a fresh,
/// multi-gigabyte layer — the first Ubuntu 26.04 migrations timed out at the
/// final save and could only be finished by resuming until one commit happened
/// to fit in two minutes. An hour is far past any commit measured here; it is a
/// backstop against a hung daemon, not a budget.
pub const IMAGE_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The client every `docker commit` goes through. See [`IMAGE_COMMIT_TIMEOUT`].
pub fn get_docker_for_commit() -> Result<Docker, String> {
    get_docker_with_timeout(IMAGE_COMMIT_TIMEOUT)
}

/// The error text for a failed commit. A timeout says what happened in words
/// rather than bollard's "Timeout error", and that Docker may still be writing.
pub fn describe_commit_error(e: &bollard::errors::Error) -> String {
    match e {
        bollard::errors::Error::RequestTimeoutError => format!(
            "Docker did not finish saving the image within {} minutes (it may still be writing it in the background)",
            IMAGE_COMMIT_TIMEOUT.as_secs() / 60
        ),
        other => other.to_string(),
    }
}

pub async fn check_docker_available() -> Result<bool, String> {
    Ok(docker_status().await.state == super::status::DockerState::Running)
}

/// Ping the daemon and, when it does not answer, say why: not installed, installed
/// but not running, or running but refusing us. See `docker/status.rs`.
pub async fn docker_status() -> super::status::DockerStatus {
    use super::status::{self, PingOutcome};
    let docker_host = std::env::var("DOCKER_HOST").ok();
    let os = status::current_os();
    let endpoint = status::endpoint(docker_host.as_deref());

    let (ping, detail) = match get_docker() {
        Err(e) => (PingOutcome::Unreachable, Some(e)),
        Ok(docker) => match docker.ping().await {
            Ok(_) => (PingOutcome::Ok, None),
            Err(e) => {
                // Connection object exists but daemon not responding — clear cache
                if let Ok(mut guard) = DOCKER.lock() {
                    *guard = None;
                }
                (status::ping_outcome_from_error(&e), Some(e.to_string()))
            }
        },
    };
    let installed = ping == PingOutcome::Unreachable
        && (status::docker_installed(os, docker_host.as_deref())
            // An explicit DOCKER_HOST means the user has a daemon somewhere.
            || docker_host.as_deref().is_some_and(|h| !h.trim().is_empty()));
    status::DockerStatus { state: status::classify(ping, installed), endpoint, detail, os }
}

/// The daemon socket a project container gets bind-mounted when Docker access
/// is enabled and no path is configured.
pub fn default_docker_socket() -> String {
    if cfg!(target_os = "windows") {
        "//./pipe/docker_engine".to_string()
    } else {
        "/var/run/docker.sock".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_timeout_is_explained_in_words() {
        let msg = describe_commit_error(&bollard::errors::Error::RequestTimeoutError);
        assert!(msg.contains("did not finish saving the image within 60 minutes"), "{msg}");
    }

    #[test]
    fn the_commit_client_outlasts_the_default() {
        assert!(IMAGE_COMMIT_TIMEOUT > std::time::Duration::from_secs(120));
        let docker = get_docker_with_timeout(IMAGE_COMMIT_TIMEOUT);
        // No daemon is needed to build a client; the timeout is what matters.
        if let Ok(d) = docker {
            assert_eq!(d.timeout(), IMAGE_COMMIT_TIMEOUT);
        }
    }
}
