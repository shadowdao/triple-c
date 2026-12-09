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
use tokio::sync::Mutex;

use super::client::get_docker;
use super::service_image::{self, ChosenImage, ImageInfo};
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

/// The legacy floating tag earlier app versions built.
const STT_LEGACY_LOCAL_IMAGE: &str = "triple-c-stt:latest";

/// The STT images present locally, with their ages. STT has no pin: the
/// registry tag floats, so how old an image is is the only order there is.
#[derive(Debug, Clone, Default, PartialEq)]
struct SttImages {
    /// A build of this app version's context.
    local: Option<ImageInfo>,
    /// Whatever the user last pulled of the floating registry tag.
    registry: Option<ImageInfo>,
    /// A `triple-c-stt:latest` an earlier app version built.
    legacy: Option<ImageInfo>,
}

/// Looks all three up. As with the gateway, a found build of this app's
/// context decides on its own; otherwise any failed lookup leaves the answer
/// unknown.
async fn stt_images() -> Result<SttImages, String> {
    let local_ref = local_image_ref();
    let (local, registry, legacy) = tokio::join!(
        service_image::image_info(&local_ref),
        service_image::image_info(STT_REGISTRY_IMAGE),
        service_image::image_info(STT_LEGACY_LOCAL_IMAGE)
    );
    match local {
        Ok(Some(local)) => Ok(SttImages {
            local: Some(local),
            registry: registry.unwrap_or_else(|e| {
                log::warn!("{}", e);
                None
            }),
            legacy: legacy.unwrap_or_else(|e| {
                log::warn!("{}", e);
                None
            }),
        }),
        Ok(None) => Ok(SttImages {
            local: None,
            registry: registry?,
            legacy: legacy?,
        }),
        Err(e) => Err(e),
    }
}

/// The image this app version would run: a build of its own context, else the
/// registry image — but not a registry pull that is older than a legacy local
/// build (or whose age, or the build's, is unknown). Updating the app must not
/// downgrade a user who built locally after their last pull.
fn current_image(images: &SttImages) -> Option<(ChosenImage, &ImageInfo)> {
    let chosen = |reference: &str, info: &ImageInfo| ChosenImage {
        reference: reference.to_string(),
        id: info.id.clone(),
    };
    if let Some(local) = &images.local {
        return Some((chosen(&local_image_ref(), local), local));
    }
    let registry = images.registry.as_ref()?;
    match &images.legacy {
        Some(legacy) if !registry.not_older_than(legacy) => None,
        _ => Some((chosen(STT_REGISTRY_IMAGE, registry), registry)),
    }
}

/// What `ensure` may move the container onto: the current image, unless it
/// is older than the image the container already runs (STT never moves a
/// container backwards). `running` is `None` when there is no container.
fn move_target(images: &SttImages, running: Option<&ImageInfo>) -> Option<ChosenImage> {
    let (chosen, info) = current_image(images)?;
    match running {
        Some(running) if !info.not_older_than(running) => None,
        _ => Some(chosen),
    }
}

/// Whether the legacy `triple-c-stt:latest` may be swept while STT runs
/// `running`: only once the container is on the current image, and only when
/// the legacy build isn't newer than it.
fn legacy_sweepable(images: &SttImages, running_image_id: Option<&str>) -> bool {
    let (Some((current, info)), Some(legacy)) = (current_image(images), &images.legacy) else {
        return false;
    };
    running_image_id == Some(current.id.as_str()) && info.not_older_than(legacy)
}

/// Only the legacy floating tag, and only per [`legacy_sweepable`]. STT
/// builds have no pin to order, so a build with another context hash can't be
/// told apart from a second install's current one (a release and a dev build
/// sharing a daemon) and is kept. Those two installs also share the one
/// `triple-c-stt` container, so its in-use check protects only whichever
/// install started it last.
fn is_stale_local_tag(tag: &str) -> bool {
    tag == "latest"
}

pub async fn get_stt_status(settings: &SttSettings) -> Result<SttStatus, String> {
    // `None` when the lookup failed: unknown, not "no image".
    let image_exists = match stt_images().await {
        Ok(images) => Some(current_image(&images).is_some()),
        Err(e) => {
            log::warn!("STT image check failed: {}", e);
            None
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

/// Serialises every mutation of the fixed-name STT container, and the image
/// sweep, for the gateway's reasons (`gateway_lock`): the setup auto-start and
/// the user's Start can race, and a sweep must not remove an image between an
/// `ensure`'s choice and its create.
fn stt_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub async fn ensure_stt_running(settings: &SttSettings) -> Result<SttStatus, String> {
    let _guard = stt_lock().lock().await;
    ensure_stt_running_locked(settings).await
}

/// The image info of what the container runs; its age unknown if it can't be
/// inspected (which then blocks any move by age).
async fn running_image(container: Option<&SttContainer>) -> Option<ImageInfo> {
    let id = container?.image_id.clone()?;
    match service_image::image_info(&id).await {
        Ok(Some(info)) => Some(info),
        _ => Some(ImageInfo { id, created: None }),
    }
}

async fn ensure_stt_running_locked(settings: &SttSettings) -> Result<SttStatus, String> {
    let docker = get_docker()?;

    let (existing, images) = tokio::join!(find_stt_container(), stt_images());
    let existing = existing?;
    let running = running_image(existing.as_ref()).await;
    let (image, current) = service_image::image_to_run(
        "STT",
        images
            .as_ref()
            .map(|i| move_target(i, running.as_ref()))
            .map_err(Clone::clone),
        existing.as_ref().and_then(|c| c.image_id.as_deref()),
        || "STT image not found. Please build or pull the image first.".to_string(),
    )?;

    if let Some(c) = existing {
        if service_image::needs_recreate(
            c.model != settings.model,
            c.image_id.as_deref(),
            current.then_some(&image),
        ) {
            // The model changed, or a newer current image is present and the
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
            spawn_local_image_sweep();
            return get_stt_status(settings).await;
        }
    }

    // Create and start new container
    let id = create_stt_container(settings, &image).await?;
    docker
        .start_container(&id, None::<StartContainerOptions<String>>)
        .await
        .map_err(|e| format!("Failed to start STT container: {}", e))?;
    spawn_local_image_sweep();

    get_stt_status(settings).await
}

/// Best-effort, detached: removes the legacy `triple-c-stt:latest` when
/// [`legacy_sweepable`] says so. Runs under [`stt_lock`] and decides from a
/// fresh look at the images and the container, not from what `ensure` saw.
fn spawn_local_image_sweep() {
    tokio::spawn(async move {
        let _guard = stt_lock().lock().await;
        let (images, container) = tokio::join!(stt_images(), find_stt_container());
        let (Ok(images), Ok(container)) = (images, container) else {
            return;
        };
        if !legacy_sweepable(&images, container.as_ref().and_then(|c| c.image_id.as_deref())) {
            return;
        }
        let keep: HashSet<String> = [&images.local, &images.registry]
            .into_iter()
            .flatten()
            .map(|i| i.id.clone())
            .collect();
        service_image::sweep_stale_tags(STT_LOCAL_REPO, is_stale_local_tag, keep).await;
    });
}

pub async fn stop_stt_container() -> Result<(), String> {
    // Same lock as `ensure_stt_running`, so a stop can't interleave with a
    // create/start.
    let _guard = stt_lock().lock().await;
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

    fn at(id: &str, secs: Option<i64>) -> Option<ImageInfo> {
        Some(ImageInfo {
            id: id.to_string(),
            created: secs.map(|s| chrono::DateTime::from_timestamp(s, 0).unwrap()),
        })
    }

    fn images(
        local: Option<ImageInfo>,
        registry: Option<ImageInfo>,
        legacy: Option<ImageInfo>,
    ) -> SttImages {
        SttImages { local, registry, legacy }
    }

    fn current_ref(i: &SttImages) -> Option<String> {
        current_image(i).map(|(c, _)| c.reference)
    }

    #[test]
    fn a_current_local_build_wins_then_the_registry_image() {
        assert_eq!(
            current_ref(&images(at("l", Some(1)), at("r", Some(5)), None)),
            Some(local_image_ref())
        );
        // A legacy `triple-c-stt:latest` is never chosen itself…
        assert_eq!(
            current_ref(&images(None, at("r", Some(5)), at("old", Some(1)))),
            Some(STT_REGISTRY_IMAGE.to_string())
        );
        assert_eq!(current_ref(&images(None, None, at("old", Some(1)))), None);
        assert_eq!(current_ref(&images(None, None, None)), None);
    }

    #[test]
    fn an_older_registry_pull_does_not_outrank_a_newer_legacy_build() {
        // …but a registry pull older than the user's own legacy build isn't
        // current: the app update must not downgrade them.
        assert_eq!(current_ref(&images(None, at("r", Some(1)), at("old", Some(5)))), None);
        // Unknown ages: don't guess.
        assert_eq!(current_ref(&images(None, at("r", None), at("old", Some(5)))), None);
        assert_eq!(current_ref(&images(None, at("r", Some(5)), at("old", None))), None);
        // Equal ages are fine.
        assert_eq!(
            current_ref(&images(None, at("r", Some(5)), at("old", Some(5)))),
            Some(STT_REGISTRY_IMAGE.to_string())
        );
    }

    #[test]
    fn a_container_is_never_moved_onto_an_older_image() {
        let i = images(None, at("r", Some(5)), None);
        assert!(move_target(&i, None).is_some());
        assert!(move_target(&i, at("r", Some(5)).as_ref()).is_some());
        assert!(move_target(&i, at("x", Some(1)).as_ref()).is_some());
        // Running something newer, or of unknown age: stay.
        assert_eq!(move_target(&i, at("x", Some(9)).as_ref()), None);
        assert_eq!(move_target(&i, at("x", None).as_ref()), None);
        // A build of this app's context is no exception.
        let l = images(at("l", Some(3)), None, None);
        assert_eq!(move_target(&l, at("x", Some(9)).as_ref()), None);
    }

    #[test]
    fn a_legacy_build_is_swept_only_when_not_newer_than_what_runs() {
        let i = images(None, at("r", Some(5)), at("old", Some(1)));
        assert!(legacy_sweepable(&i, Some("r")));
        // Not while the container isn't on the current image.
        assert!(!legacy_sweepable(&i, Some("old")));
        assert!(!legacy_sweepable(&i, None));
        // Never a legacy build newer than the current image.
        let newer = images(at("l", Some(3)), None, at("old", Some(9)));
        assert!(!legacy_sweepable(&newer, Some("l")));
        let unknown = images(at("l", Some(3)), None, at("old", None));
        assert!(!legacy_sweepable(&unknown, Some("l")));
        assert!(!legacy_sweepable(&images(at("l", Some(3)), None, None), Some("l")));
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
