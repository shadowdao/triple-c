use bollard::container::{
    Config, CreateContainerOptions, ListContainersOptions, StartContainerOptions,
    StopContainerOptions,
};
use bollard::image::BuildImageOptions;
use bollard::models::{HostConfig, Mount, MountTypeEnum, PortBinding};
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::OnceLock;

use super::client::get_docker;
use super::service_image::{self, ChosenImage, PresentImages};
use crate::models::app_settings::{SttSettings, SttStatus};

const STT_CONTAINER_NAME: &str = "triple-c-stt";
const STT_MODEL_VOLUME: &str = "triple-c-stt-model-cache";
const STT_REGISTRY_IMAGE: &str = "ghcr.io/shadowdao/triple-c-stt:latest";
const STT_DOCKERFILE: &str = include_str!("../../../../stt-container/Dockerfile");
const STT_SERVER: &str = include_str!("../../../../stt-container/server.py");

/// Local builds are tagged with a hash of the embedded build context
/// (`triple-c-stt:ctx-1a2b3c4d`), never `latest`: a build an older app version
/// made from an older Dockerfile then doesn't match, instead of winning over a
/// newer registry image for good the way `triple-c-stt:latest` did. As with
/// the gateway, a legacy `latest` build records nothing about what it was
/// built from, so it is not reused — only swept once unused.
const STT_LOCAL_REPO: &str = "triple-c-stt";

fn local_image_ref() -> String {
    static REF: OnceLock<String> = OnceLock::new();
    REF.get_or_init(|| {
        format!(
            "{}:ctx-{}",
            STT_LOCAL_REPO,
            service_image::build_context_hash(STT_DOCKERFILE, &[STT_SERVER])
        )
    })
    .clone()
}

/// Local build of this app's context first, then the registry image.
fn chosen(present: &PresentImages) -> Option<ChosenImage> {
    service_image::chosen_image(present, &local_image_ref(), STT_REGISTRY_IMAGE)
}

/// Only the legacy floating tag. STT builds have no pin to order, so a build
/// with another context hash can't be told apart from a second install's
/// current one (a release and a dev build sharing a daemon) and is kept.
fn is_stale_local_tag(tag: &str) -> bool {
    tag == "latest"
}

pub async fn get_stt_status(settings: &SttSettings) -> Result<SttStatus, String> {
    let image_exists = match service_image::present_images(&local_image_ref(), STT_REGISTRY_IMAGE).await {
        Ok(present) => chosen(&present).is_some(),
        Err(e) => {
            log::warn!("STT image check failed: {}", e);
            false
        }
    };

    let (container_exists, running, model) = match find_stt_container().await? {
        Some(c) => (true, c.state == "running", c.model),
        None => (false, false, settings.model.clone()),
    };

    Ok(SttStatus {
        container_exists,
        running,
        port: settings.port,
        model,
        image_exists,
    })
}

/// The existing STT container, as far as `ensure` and status need it.
#[derive(Debug, Clone)]
struct SttContainer {
    id: String,
    state: String,
    model: String,
    image_id: Option<String>,
}

/// Whether a container summary's names contain *exactly* our container.
/// Docker's `name` filter is an unanchored regex, and `ensure` may now remove
/// the container it finds — so `my-triple-c-stt` must not be adopted.
fn is_stt_container(names: Option<&Vec<String>>) -> bool {
    let expected = format!("/{}", STT_CONTAINER_NAME);
    names.is_some_and(|names| names.iter().any(|n| n == &expected))
}

async fn find_stt_container() -> Result<Option<SttContainer>, String> {
    let docker = get_docker()?;

    let filters: HashMap<String, Vec<String>> = HashMap::from([(
        "name".to_string(),
        vec![format!("/{}", STT_CONTAINER_NAME)],
    )]);

    let containers = docker
        .list_containers(Some(ListContainersOptions {
            all: true,
            filters,
            ..Default::default()
        }))
        .await
        .map_err(|e| format!("Failed to list containers: {}", e))?;

    // The filter is a prefilter only — the exact-name check is what decides.
    if let Some(container) = containers
        .iter()
        .find(|c| is_stt_container(c.names.as_ref()))
    {
        // The model the container was created with
        let model = container
            .labels
            .as_ref()
            .and_then(|l| l.get("triple-c.stt.model"))
            .cloned()
            .unwrap_or_else(|| "tiny".to_string());

        return Ok(Some(SttContainer {
            id: container.id.clone().unwrap_or_default(),
            state: container.state.clone().unwrap_or_default(),
            model,
            image_id: container.image_id.clone().filter(|s| !s.is_empty()),
        }));
    }

    Ok(None)
}

async fn create_stt_container(settings: &SttSettings, image: &ChosenImage) -> Result<String, String> {
    let docker = get_docker()?;

    let port_binding = PortBinding {
        host_ip: Some("127.0.0.1".to_string()),
        host_port: Some(settings.port.to_string()),
    };

    let mut port_bindings = HashMap::new();
    port_bindings.insert(
        "9876/tcp".to_string(),
        Some(vec![port_binding]),
    );

    let host_config = HostConfig {
        port_bindings: Some(port_bindings),
        mounts: Some(vec![Mount {
            target: Some("/root/.cache/huggingface".to_string()),
            source: Some(STT_MODEL_VOLUME.to_string()),
            typ: Some(MountTypeEnum::VOLUME),
            ..Default::default()
        }]),
        ..Default::default()
    };

    let mut labels = HashMap::new();
    labels.insert(
        "triple-c.stt.model".to_string(),
        settings.model.clone(),
    );
    labels.insert(
        "triple-c.stt.port".to_string(),
        settings.port.to_string(),
    );

    let config = Config {
        // The resolved id, so a pull or build retagging mid-create can't
        // change what the container runs.
        image: Some(image.id.clone()),
        env: Some(vec![format!("WHISPER_MODEL={}", settings.model)]),
        host_config: Some(host_config),
        labels: Some(labels),
        ..Default::default()
    };

    let options = CreateContainerOptions {
        name: STT_CONTAINER_NAME,
        ..Default::default()
    };

    let response = docker
        .create_container(Some(options), config)
        .await
        .map_err(|e| format!("Failed to create STT container: {}", e))?;

    Ok(response.id)
}

pub async fn ensure_stt_running(settings: &SttSettings) -> Result<SttStatus, String> {
    let docker = get_docker()?;

    let local_ref = local_image_ref();
    let (existing, present) = tokio::join!(
        find_stt_container(),
        service_image::present_images(&local_ref, STT_REGISTRY_IMAGE)
    );
    let existing = existing?;
    let (image, current) = service_image::image_to_run(
        "STT",
        present.as_ref().map(chosen).map_err(Clone::clone),
        existing.as_ref().and_then(|c| c.image_id.as_deref()),
        || "STT image not found. Please build or pull the image first.".to_string(),
    )?;

    if let Some(c) = existing {
        if service_image::needs_recreate(
            c.model != settings.model,
            c.image_id.as_deref(),
            current.then_some(&image),
        ) {
            // The model changed, or a current image is present and the
            // container runs another: recreate.
            if c.state == "running" {
                docker
                    .stop_container(&c.id, None::<StopContainerOptions>)
                    .await
                    .map_err(|e| format!("Failed to stop STT container: {}", e))?;
            }
            super::container::remove_container(&c.id).await?;
        } else {
            if c.state != "running" {
                docker
                    .start_container(&c.id, None::<StartContainerOptions<String>>)
                    .await
                    .map_err(|e| format!("Failed to start STT container: {}", e))?;
            }
            if let (true, Ok(present)) = (current, &present) {
                spawn_local_image_sweep(&image, present);
            }
            return get_stt_status(settings).await;
        }
    }

    // Create and start new container
    let id = create_stt_container(settings, &image).await?;
    docker
        .start_container(&id, None::<StartContainerOptions<String>>)
        .await
        .map_err(|e| format!("Failed to start STT container: {}", e))?;
    if let (true, Ok(present)) = (current, &present) {
        spawn_local_image_sweep(&image, present);
    }

    get_stt_status(settings).await
}

/// Best-effort, detached: removes the legacy `triple-c-stt:latest` (see
/// [`is_stale_local_tag`]) once STT runs on a current image.
fn spawn_local_image_sweep(current: &ChosenImage, present: &PresentImages) {
    let mut keep: HashSet<String> = [present.local.clone(), present.registry.clone()]
        .into_iter()
        .flatten()
        .collect();
    keep.insert(current.id.clone());
    tokio::spawn(async move {
        service_image::sweep_stale_tags(STT_LOCAL_REPO, is_stale_local_tag, keep).await;
    });
}

pub async fn stop_stt_container() -> Result<(), String> {
    let docker = get_docker()?;

    if let Some(SttContainer { id, state, .. }) = find_stt_container().await? {
        if state == "running" {
            docker
                .stop_container(&id, None::<StopContainerOptions>)
                .await
                .map_err(|e| format!("Failed to stop STT container: {}", e))?;
        }
    }

    Ok(())
}

pub async fn pull_stt_image<F>(on_progress: F) -> Result<(), String>
where
    F: Fn(String) + Send + 'static,
{
    super::image::pull_image(STT_REGISTRY_IMAGE, on_progress).await
}

pub async fn build_stt_image<F>(on_progress: F) -> Result<(), String>
where
    F: Fn(String) + Send + 'static,
{
    let docker = get_docker()?;

    let tar_bytes = create_stt_build_context()
        .map_err(|e| format!("Failed to create STT build context: {}", e))?;

    let tag = local_image_ref();
    let options = BuildImageOptions {
        t: tag.as_str(),
        rm: true,
        forcerm: true,
        ..Default::default()
    };

    let mut stream = docker.build_image(options, None, Some(tar_bytes.into()));

    while let Some(result) = stream.next().await {
        match result {
            Ok(output) => {
                if let Some(stream) = output.stream {
                    on_progress(stream);
                }
                if let Some(error) = output.error {
                    return Err(format!("Build error: {}", error));
                }
            }
            Err(e) => return Err(format!("Build stream error: {}", e)),
        }
    }

    Ok(())
}

fn create_stt_build_context() -> Result<Vec<u8>, std::io::Error> {
    let mut buf = Vec::new();
    {
        let mut archive = tar::Builder::new(&mut buf);

        let mut dockerfile_header = tar::Header::new_gnu();
        dockerfile_header.set_size(STT_DOCKERFILE.len() as u64);
        dockerfile_header.set_mode(0o644);
        dockerfile_header.set_cksum();
        archive.append_data(&mut dockerfile_header, "Dockerfile", STT_DOCKERFILE.as_bytes())?;

        let mut server_header = tar::Header::new_gnu();
        server_header.set_size(STT_SERVER.len() as u64);
        server_header.set_mode(0o644);
        server_header.set_cksum();
        archive.append_data(&mut server_header, "server.py", STT_SERVER.as_bytes())?;

        archive.finish()?;
    }

    let _ = buf.flush();
    Ok(buf)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_builds_are_tagged_with_the_build_context_not_latest() {
        let tag = local_image_ref();
        let hash = tag.strip_prefix("triple-c-stt:ctx-").expect("tag is repo:ctx-hash");
        assert_eq!(hash, service_image::build_context_hash(STT_DOCKERFILE, &[STT_SERVER]));
        assert_ne!(tag, "triple-c-stt:latest");
    }

    #[test]
    fn a_current_local_build_wins_then_the_registry_image() {
        let present = |local: Option<&str>, registry: Option<&str>| PresentImages {
            local: local.map(str::to_string),
            registry: registry.map(str::to_string),
        };
        assert_eq!(
            chosen(&present(Some("sha256:l"), Some("sha256:r"))).map(|c| c.reference),
            Some(local_image_ref())
        );
        // A legacy `triple-c-stt:latest` is never looked up, so with only the
        // registry image present, the registry image is what runs.
        assert_eq!(
            chosen(&present(None, Some("sha256:r"))).map(|c| c.reference),
            Some(STT_REGISTRY_IMAGE.to_string())
        );
        assert_eq!(chosen(&present(None, None)), None);
    }

    #[test]
    fn only_the_legacy_latest_tag_is_stale() {
        assert!(is_stale_local_tag("latest"));
        assert!(!is_stale_local_tag("ctx-1a2b3c4d"));
        assert!(!is_stale_local_tag(local_image_ref().split_once(':').unwrap().1));
        assert!(!is_stale_local_tag("mine"));
    }

    #[test]
    fn only_the_exact_container_name_is_adopted() {
        let names = |n: &[&str]| Some(n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(is_stt_container(names(&["/triple-c-stt"]).as_ref()));
        assert!(!is_stt_container(names(&["/my-triple-c-stt"]).as_ref()));
        assert!(!is_stt_container(names(&["/triple-c-stt-old"]).as_ref()));
        assert!(!is_stt_container(None));
    }
}
