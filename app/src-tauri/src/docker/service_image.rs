//! Image choice and image housekeeping shared by the two service containers
//! Triple-C runs beside projects: the model gateway (`docker::gateway`) and
//! STT (`docker::stt`).
//!
//! Each has an image that is either built locally from an embedded Dockerfile
//! or pulled from a registry. The rules here exist because of what a floating
//! `:latest` local tag did: a build made by an older app version kept winning
//! over the image the current version ships, forever. So:
//!
//! * **A local build is tagged with a hash of its build context**
//!   ([`build_context_hash`]), so a build from an older Dockerfile simply
//!   doesn't match and is never chosen.
//! * **Local build first, then the registry image** ([`chosen_image`]). Both
//!   references name what this app version ships, so either is current.
//! * **A container is moved onto the chosen image when one is present**
//!   ([`needs_recreate`]); with none, a working container keeps its current
//!   image ([`image_to_run`]) rather than being torn down.
//! * **Old local tags are swept** ([`sweep_stale_tags`]) — by exact repository
//!   name, by tag, never an image any container uses. See that function for
//!   why the per-service staleness rule is narrower than "anything unused".

use bollard::container::ListContainersOptions;
use bollard::image::{ListImagesOptions, RemoveImageOptions};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

use super::client::get_docker;

/// The image a service container should run, and its content id. The
/// container is created from the id, so a build or pull retagging the image
/// mid-create can't make the container disagree with what was chosen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChosenImage {
    pub reference: String,
    pub id: String,
}

/// Ids of the locally present images this app version would run.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PresentImages {
    pub local: Option<String>,
    pub registry: Option<String>,
}

/// Local build first, then the registry image.
pub(crate) fn chosen_image(
    present: &PresentImages,
    local_ref: &str,
    registry_ref: &str,
) -> Option<ChosenImage> {
    let pick = |reference: &str, id: &Option<String>| {
        id.clone().map(|id| ChosenImage {
            reference: reference.to_string(),
            id,
        })
    };
    pick(local_ref, &present.local).or_else(|| pick(registry_ref, &present.registry))
}

/// Looks both images up. A failed lookup of one doesn't hide the other; an
/// error is returned only when it leaves the answer unknown — so "Docker is
/// unreachable" is not mistaken for "image missing".
pub(crate) async fn present_images(
    local_ref: &str,
    registry_ref: &str,
) -> Result<PresentImages, String> {
    let (local, registry) = tokio::join!(
        super::migration::image_id(local_ref),
        super::migration::image_id(registry_ref)
    );
    match (local, registry) {
        (Ok(local), Ok(registry)) => Ok(PresentImages { local, registry }),
        // The local build is preferred, so it alone decides when present.
        (Ok(Some(local)), Err(e)) => {
            log::warn!("{}", e);
            Ok(PresentImages {
                local: Some(local),
                registry: None,
            })
        }
        // But a failed lookup of the preferred local build leaves the answer
        // unknown even when the registry image is there: choosing the
        // registry image would swap a working local-build container over.
        (Err(e), _) | (_, Err(e)) => Err(e),
    }
}

/// An image's id and `Created` time, for images that have no pin to order
/// them by (STT's floating registry tag, legacy `latest` builds).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImageInfo {
    pub id: String,
    pub created: Option<DateTime<Utc>>,
}

impl ImageInfo {
    /// Not older than `other`: the same image, or both ages known and this
    /// one's no earlier. An unknown age is never "not older" — callers use
    /// this to permit a move or a removal, so unknown means no.
    pub fn not_older_than(&self, other: &ImageInfo) -> bool {
        self.id == other.id
            || matches!((self.created, other.created), (Some(a), Some(b)) if a >= b)
    }
}

/// `reference`'s id and creation time, `None` when it doesn't exist.
pub(crate) async fn image_info(reference: &str) -> Result<Option<ImageInfo>, String> {
    let docker = get_docker()?;
    match docker.inspect_image(reference).await {
        Ok(info) => Ok(info.id.filter(|s| !s.is_empty()).map(|id| ImageInfo {
            id,
            created: info
                .created
                .as_deref()
                .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
                .map(|c| c.with_timezone(&Utc)),
        })),
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(None),
        Err(e) => Err(format!("Failed to inspect image {}: {}", reference, e)),
    }
}

/// Whether the container should be moved onto `chosen` — the image half of
/// [`needs_recreate`]. A container whose image id is unknown counts as not on
/// it.
pub(crate) fn image_switch_pending(existing_image_id: Option<&str>, chosen: &ChosenImage) -> bool {
    existing_image_id != Some(chosen.id.as_str())
}

/// The one rule for replacing an existing container: its settings changed, or
/// a current image is present and the container runs something else. With no
/// current image (`chosen: None`) the container keeps its image.
pub(crate) fn needs_recreate(
    settings_changed: bool,
    existing_image_id: Option<&str>,
    chosen: Option<&ChosenImage>,
) -> bool {
    settings_changed || chosen.is_some_and(|c| image_switch_pending(existing_image_id, c))
}

/// What `ensure` runs: the chosen image (`true`: it is current), else the
/// image the existing container already runs (`false`), else `missing`.
///
/// A failed lookup takes the "nothing chosen" path, so it never fails a
/// container that's fine as it is — and with no container it is the error
/// returned, rather than a misleading "not found".
pub(crate) fn image_to_run(
    service: &str,
    lookup: Result<Option<ChosenImage>, String>,
    existing_image_id: Option<&str>,
    missing: impl FnOnce() -> String,
) -> Result<(ChosenImage, bool), String> {
    let lookup_error = match lookup {
        Ok(Some(chosen)) => return Ok((chosen, true)),
        Ok(None) => None,
        Err(e) => {
            log::warn!("{} image check failed: {}", service, e);
            Some(e)
        }
    };
    match existing_image_id {
        // No current image yet (an app update moved it, until the user pulls
        // or builds). Never tear down a working container over that: keep it
        // on the image it already runs — recreated with new settings if those
        // changed.
        Some(id) => {
            log::warn!(
                "{}: no current image to move to; keeping the container on its image {}",
                service,
                id
            );
            Ok((
                ChosenImage {
                    reference: id.to_string(),
                    id: id.to_string(),
                },
                false,
            ))
        }
        None => Err(lookup_error.unwrap_or_else(missing)),
    }
}

/// A short hash of a build context: the Dockerfile's significant lines, then
/// each other file whole, `\0`-separated. Rewording a Dockerfile comment in a
/// later release therefore doesn't make every local build look outdated.
pub(crate) fn build_context_hash(dockerfile: &str, other_files: &[&str]) -> String {
    let mut input = significant_lines(dockerfile);
    for file in other_files {
        // Hashed whole: a `#` line can sit inside a YAML block scalar or a
        // Python string, and these files are rarely edited.
        input.push('\0');
        input.push_str(file);
    }
    sha256_hex(&input)[..8].to_string()
}

/// The Dockerfile minus full-line comments and blank lines. Parser directives
/// (`# syntax=`, `# escape=`, `# check=`) look like comments but change the
/// build, so they are kept.
pub(crate) fn significant_lines(text: &str) -> String {
    text.lines()
        .map(str::trim_end)
        .filter(|l| {
            let t = l.trim_start();
            if t.is_empty() {
                return false;
            }
            match t.strip_prefix('#') {
                None => true,
                Some(rest) => rest
                    .split_once('=')
                    .map(|(key, _)| key.trim())
                    .is_some_and(|key| matches!(key, "syntax" | "escape" | "check")),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

// ─────────────────────────────────────────────────────────────────────────────
// Housekeeping
// ─────────────────────────────────────────────────────────────────────────────

/// One image as `list_images` reports it.
#[derive(Debug, Clone)]
pub(crate) struct ListedImage {
    pub id: String,
    pub repo_tags: Vec<String>,
}

/// `repo:tag` split at the tag's colon — the last `:` with no `/` after it, so
/// a registry port (`localhost:5000/x`) isn't mistaken for one. `None` for an
/// untagged reference.
fn split_repo_tag(reference: &str) -> Option<(&str, &str)> {
    let (repo, tag) = reference.rsplit_once(':')?;
    (!tag.contains('/') && !repo.is_empty() && !tag.is_empty()).then_some((repo, tag))
}

/// The tags to remove: tags of exactly `repo` that `is_stale` accepts, on
/// images not in `keep_ids`. Pure; [`sweep_stale_tags`] supplies the inputs.
pub(crate) fn stale_tags(
    images: &[ListedImage],
    repo: &str,
    is_stale: impl Fn(&str) -> bool,
    keep_ids: &HashSet<String>,
) -> Vec<String> {
    let mut out: Vec<String> = images
        .iter()
        .filter(|image| !keep_ids.contains(&image.id))
        .flat_map(|image| image.repo_tags.iter())
        .filter(|reference| {
            split_repo_tag(reference).is_some_and(|(r, tag)| r == repo && is_stale(tag))
        })
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A `vMAJOR.MINOR.PATCH` release, for ordering pins. Anything else
/// (`v1.80.0-stable`, `main`) is `None`: not orderable, so never stale.
pub(crate) fn parse_release(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.strip_prefix('v')?.split('.');
    // Digits only: `u64::from_str` alone also takes a leading `+`.
    let mut next = || {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<u64>().ok()
    };
    let release = (next()?, next()?, next()?);
    parts.next().is_none().then_some(release)
}

/// Removes the tags of `repo` that `is_stale` accepts, best-effort, and
/// returns the ones removed.
///
/// What may go is decided per service by `is_stale`, and it is deliberately
/// narrower than "every tag of ours no container uses": two app versions can
/// share one Docker daemon (a release and a dev build), and each one's current
/// tag is a tag the other doesn't recognise. They also share the one
/// fixed-name container per service, so whichever install started it last
/// owns it and the other's build is, by then, unused — the container check
/// does not protect the other install. Only the narrow `is_stale` rule keeps
/// the two from deleting each other's builds. The guards that hold for every
/// service:
///
/// * **Exact repository name only** (`triple-c-gateway`, `triple-c-stt`) —
///   never a registry repository, which the user may also pull for their own
///   use. `reference=` is only a prefilter.
/// * **Never an image any container uses**, running or stopped, nor one in
///   `keep_ids` (what this app version would run). If the container list
///   can't be read, nothing is removed.
/// * **By tag, without `force`.** Removing a tag from an image with others
///   only untags it; removing the last one from an image a container was
///   created from in the meantime is refused by Docker. A `force` removal by
///   id would untag the image everywhere.
pub(crate) async fn sweep_stale_tags(
    repo: &str,
    is_stale: impl Fn(&str) -> bool,
    mut keep_ids: HashSet<String>,
) -> Vec<String> {
    let docker = match get_docker() {
        Ok(d) => d,
        Err(e) => {
            log::debug!("Skipping the {} image sweep: {}", repo, e);
            return Vec::new();
        }
    };

    let filters: HashMap<String, Vec<String>> =
        HashMap::from([("reference".to_string(), vec![repo.to_string()])]);
    let images = match docker
        .list_images(Some(ListImagesOptions {
            all: false,
            filters,
            ..Default::default()
        }))
        .await
    {
        Ok(images) => images,
        Err(e) => {
            log::warn!("Skipping the {} image sweep: failed to list images: {}", repo, e);
            return Vec::new();
        }
    };
    let images: Vec<ListedImage> = images
        .into_iter()
        .map(|i| ListedImage {
            id: i.id,
            repo_tags: i.repo_tags,
        })
        .collect();

    let containers = match docker
        .list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        }))
        .await
    {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Skipping the {} image sweep: failed to list containers: {}", repo, e);
            return Vec::new();
        }
    };
    keep_ids.extend(containers.into_iter().filter_map(|c| c.image_id));

    let mut removed = Vec::new();
    for tag in stale_tags(&images, repo, is_stale, &keep_ids) {
        match docker
            .remove_image(
                &tag,
                Some(RemoveImageOptions {
                    force: false,
                    noprune: false,
                }),
                None,
            )
            .await
        {
            Ok(_) => {
                log::info!("Removed old image {}", tag);
                removed.push(tag);
            }
            Err(e) => log::warn!("Could not remove old image {}: {}", tag, e),
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(reference: &str, id: &str) -> ChosenImage {
        ChosenImage {
            reference: reference.to_string(),
            id: id.to_string(),
        }
    }

    fn present(local: Option<&str>, registry: Option<&str>) -> PresentImages {
        PresentImages {
            local: local.map(str::to_string),
            registry: registry.map(str::to_string),
        }
    }

    fn image(id: &str, tags: &[&str]) -> ListedImage {
        ListedImage {
            id: id.to_string(),
            repo_tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn ids(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn local_build_wins_then_registry_then_nothing() {
        assert_eq!(
            chosen_image(&present(Some("sha256:l"), Some("sha256:r")), "loc", "reg"),
            Some(chosen("loc", "sha256:l"))
        );
        assert_eq!(
            chosen_image(&present(None, Some("sha256:r")), "loc", "reg"),
            Some(chosen("reg", "sha256:r"))
        );
        assert_eq!(chosen_image(&present(None, None), "loc", "reg"), None);
    }

    #[test]
    fn recreate_on_settings_change_or_a_present_current_image() {
        let current = chosen("reg", "sha256:new");
        assert!(!needs_recreate(false, Some("sha256:new"), Some(&current)));
        assert!(needs_recreate(false, Some("sha256:old"), Some(&current)));
        // Unknown image id: not on it.
        assert!(needs_recreate(false, None, Some(&current)));
        // No current image: keep the working container on its image.
        assert!(!needs_recreate(false, Some("sha256:old"), None));
        assert!(needs_recreate(true, Some("sha256:new"), Some(&current)));
        assert!(needs_recreate(true, Some("sha256:old"), None));
    }

    #[test]
    fn image_to_run_prefers_current_then_keeps_the_existing_image() {
        let missing = || "not found".to_string();
        let current = chosen("reg", "sha256:new");
        assert_eq!(
            image_to_run("X", Ok(Some(current.clone())), Some("sha256:old"), missing),
            Ok((current, true))
        );
        assert_eq!(
            image_to_run("X", Ok(None), Some("sha256:old"), missing),
            Ok((chosen("sha256:old", "sha256:old"), false))
        );
        // A failed lookup never fails a container that's fine as it is…
        assert_eq!(
            image_to_run("X", Err("daemon hiccup".into()), Some("sha256:old"), missing),
            Ok((chosen("sha256:old", "sha256:old"), false))
        );
        // …and with no container, the lookup error is what's reported.
        assert_eq!(
            image_to_run("X", Err("daemon hiccup".into()), None, missing),
            Err("daemon hiccup".to_string())
        );
        assert_eq!(
            image_to_run("X", Ok(None), None, missing),
            Err("not found".to_string())
        );
    }

    #[test]
    fn comment_edits_dont_change_the_context_hash() {
        let a = "# about\nFROM x\n\n  # indented note\nRUN y\n";
        let b = "# reworded\nFROM x\nRUN y\n# trailing\n";
        assert_eq!(significant_lines(a), significant_lines(b));
        assert_eq!(build_context_hash(a, &["f"]), build_context_hash(b, &["f"]));
        assert_ne!(significant_lines(a), significant_lines("FROM x\nRUN z\n"));
        // A parser directive changes the build.
        assert_ne!(
            significant_lines(b),
            significant_lines(&format!("# syntax=docker/dockerfile:1.7\n{b}"))
        );
        // Other files are hashed whole, comments included.
        assert_ne!(build_context_hash(a, &["x: 1"]), build_context_hash(a, &["# c\nx: 1"]));
        let h = build_context_hash(a, &[]);
        assert_eq!(h.len(), 8);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn context_hash_input_format_is_stable() {
        // Gateway builds made since the hash was introduced are tagged with
        // exactly this; changing it would orphan them.
        assert_eq!(
            build_context_hash("FROM x\n", &["cfg"]),
            sha256_hex("FROM x\0cfg")[..8]
        );
    }

    #[test]
    fn repo_tags_split_at_the_tag_colon() {
        assert_eq!(split_repo_tag("triple-c-gateway:latest"), Some(("triple-c-gateway", "latest")));
        assert_eq!(
            split_repo_tag("localhost:5000/triple-c-gateway:v1"),
            Some(("localhost:5000/triple-c-gateway", "v1"))
        );
        assert_eq!(split_repo_tag("localhost:5000/triple-c-gateway"), None);
        assert_eq!(split_repo_tag("<none>:<none>"), Some(("<none>", "<none>")));
    }

    #[test]
    fn only_stale_tags_of_exactly_our_repo_on_unkept_images() {
        let images = vec![
            image("sha256:a", &["triple-c-gateway:latest", "ghcr.io/x/triple-c-gateway:latest"]),
            image("sha256:b", &["triple-c-gateway-dev:latest", "my/triple-c-gateway:latest"]),
            image("sha256:c", &["triple-c-gateway:latest"]),
            image("sha256:d", &["triple-c-gateway:keep-me", "<none>:<none>"]),
        ];
        let stale = |tag: &str| tag == "latest";
        assert_eq!(
            stale_tags(&images, "triple-c-gateway", stale, &ids(&[])),
            vec!["triple-c-gateway:latest".to_string()]
        );
        // A kept image (in use, or current) keeps every tag.
        assert_eq!(
            stale_tags(&images[..1], "triple-c-gateway", stale, &ids(&["sha256:a"])),
            Vec::<String>::new()
        );
        assert_eq!(
            stale_tags(&images[3..], "triple-c-gateway", |_| true, &ids(&[])),
            vec!["triple-c-gateway:keep-me".to_string()]
        );
    }

    #[test]
    fn an_image_is_not_older_only_when_both_ages_say_so() {
        let at = |id: &str, secs: Option<i64>| ImageInfo {
            id: id.to_string(),
            created: secs.map(|s| DateTime::from_timestamp(s, 0).unwrap()),
        };
        assert!(at("a", Some(2)).not_older_than(&at("b", Some(1))));
        assert!(at("a", Some(1)).not_older_than(&at("b", Some(1))));
        assert!(!at("a", Some(1)).not_older_than(&at("b", Some(2))));
        assert!(!at("a", None).not_older_than(&at("b", Some(1))));
        assert!(!at("a", Some(2)).not_older_than(&at("b", None)));
        // The same image is never older than itself, age or no age.
        assert!(at("a", None).not_older_than(&at("a", None)));
    }

    #[test]
    fn releases_parse_only_when_plainly_orderable() {
        assert_eq!(parse_release("v1.106.6"), Some((1, 106, 6)));
        assert!(parse_release("v1.96.0") < parse_release("v1.106.6"));
        assert_eq!(parse_release("1.106.6"), None);
        assert_eq!(parse_release("v1.106"), None);
        assert_eq!(parse_release("v1.106.6.1"), None);
        assert_eq!(parse_release("v1.80.0-stable"), None);
        assert_eq!(parse_release("latest"), None);
        assert_eq!(parse_release("v+1.106.6"), None);
        assert_eq!(parse_release("v1.+106.6"), None);
        assert_eq!(parse_release("v1..6"), None);
    }

    /// Against the real daemon (`cargo test --lib live_sweep -- --ignored`):
    /// builds three tiny `FROM scratch` images under a `tctest-` repository,
    /// so nothing of the user's is ever tagged or removed, and cleans up.
    #[tokio::test]
    #[ignore]
    async fn live_sweep_removes_only_unused_stale_tags() {
        use std::process::Command;
        let repo = format!("tctest-svc-{}", std::process::id());
        let docker = |args: &[&str]| {
            let out = Command::new("docker").args(args).output().expect("docker CLI");
            assert!(out.status.success(), "docker {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let dir = std::env::temp_dir().join(&repo);
        std::fs::create_dir_all(&dir).unwrap();
        let build = |name: &str| {
            std::fs::write(dir.join("f"), name).unwrap();
            std::fs::write(dir.join("Dockerfile"), "FROM scratch\nCOPY f /f\nCMD [\"/f\"]\n").unwrap();
            docker(&["build", "-q", "-t", &format!("{repo}:{name}"), dir.to_str().unwrap()]);
            docker(&["image", "inspect", "-f", "{{.Id}}", &format!("{repo}:{name}")])
        };
        let current = build("v2.0.0-aaaaaaaa");
        let _stale = build("latest");
        build("v1.0.0-bbbbbbbb");
        // A second tag on the current image, and a stopped container on another.
        docker(&["tag", &format!("{repo}:v2.0.0-aaaaaaaa"), &format!("{repo}:v0.1.0-cccccccc")]);
        let container = docker(&["create", "--name", &format!("{repo}-c"), &format!("{repo}:v1.0.0-bbbbbbbb")]);

        let is_stale = |tag: &str| tag != "v2.0.0-aaaaaaaa";
        let removed = sweep_stale_tags(&repo, is_stale, HashSet::from([current.clone()])).await;

        let left = docker(&["images", "--format", "{{.Tag}}", &repo]);
        docker(&["rm", "-f", &container]);
        for tag in left.lines() {
            docker(&["rmi", &format!("{repo}:{tag}")]);
        }
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(removed, vec![format!("{repo}:latest")]);
        let mut left: Vec<&str> = left.lines().collect();
        left.sort();
        assert_eq!(left, vec!["v0.1.0-cccccccc", "v1.0.0-bbbbbbbb", "v2.0.0-aaaaaaaa"]);
    }
}
