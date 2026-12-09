//! Old **tagged** sandbox images (triple-c#89, gap 3).
//!
//! `sweep_orphaned_snapshots` collects untagged `triple-c.managed` images. An
//! older sandbox image that still has a tag — `ghcr.io/shadowdao/triple-c-sandbox:<sha>`,
//! `:edge`, a local `triple-c-sandbox:<tag>` — is not dangling, so nothing ever
//! removed it. This runs at startup beside the other housekeeping and removes
//! such a tag when it is:
//!
//! * a `triple-c-sandbox` repository (registry or local) — never anything else,
//!   and **never the gateway or STT images**, which have their own housekeeping;
//! * not `:latest`;
//! * not the configured image (Settings → Container, including a custom one);
//! * not the image of any container, running or stopped, ours or not;
//! * not the base of any snapshot or rollback pin a project still has.
//!
//! The last one costs nothing to honour: a snapshot is a child of its base, so
//! untagging the base frees no bytes while the snapshot exists.
//!
//! **The daemon is not a safety net here, and nothing below relies on it.**
//! Removing the last tag of an image that has dependent child images does not
//! fail: Docker untags it and keeps the layers for the child, so a snapshot's
//! base would quietly lose its name. That is why bases and parents are
//! excluded *here*, from the snapshot images' own lineage labels and parent
//! ids, and why every container's image is excluded by id and by name rather
//! than trusting the 409 a stopped container would produce. `force` stays off
//! regardless.
//!
//! **Removed by tag, never by image id** (CLAUDE.md, the probe-image lesson): a
//! removal by id untags an image everywhere, so an id that carries another name
//! would lose that name too. Removing one reference only ever removes that
//! reference, and the image goes only if it was the last.

use std::collections::{HashMap, HashSet};

use crate::docker::migration::{LABEL_BASE_IMAGE_ID, LABEL_CREATE_IMAGE};

/// The repositories this sweep may touch, as `docker images` names them.
pub const SANDBOX_REPOSITORIES: &[&str] = &[
    "ghcr.io/shadowdao/triple-c-sandbox",
    "triple-c-sandbox",
];

/// Label every project container (and so every snapshot) carries naming the
/// image it was configured with.
const LABEL_IMAGE: &str = "triple-c.image";

/// An image as the sweep sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageFacts {
    pub id: String,
    pub repo_tags: Vec<String>,
    pub repo_digests: Vec<String>,
    pub parent_id: String,
    pub labels: HashMap<String, String>,
}

/// A container as the sweep sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContainerFacts {
    /// The resolved image id (`ImageID`).
    pub image_id: String,
    /// The reference it was created with (`Image`): a name, or an id.
    pub image: String,
    pub labels: HashMap<String, String>,
}

fn strip_default_registry(r: &str) -> &str {
    r.strip_prefix("docker.io/library/")
        .or_else(|| r.strip_prefix("docker.io/"))
        .or_else(|| r.strip_prefix("index.docker.io/library/"))
        .or_else(|| r.strip_prefix("index.docker.io/"))
        .unwrap_or(r)
}

/// A reference in its two comparable forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReference {
    /// `repo:tag`, as `docker images` prints tags. `None` for a bare
    /// `repo@digest`, which names no tag.
    pub tagged: Option<String>,
    /// `repo@sha256:…`, as `RepoDigests` lists it, when the reference has a
    /// digest.
    pub digested: Option<String>,
}

/// Parse `repo`, `repo:tag`, `repo@digest` or `repo:tag@digest`, normalised the
/// way `docker images` prints them: no `docker.io/` or `library/` prefix, and
/// an implicit `:latest` made explicit only when there is no digest.
pub fn parse_reference(reference: &str) -> ParsedReference {
    let r = strip_default_registry(reference.trim());
    let (name, digest) = match r.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (r, None),
    };
    let last_segment = name.rsplit('/').next().unwrap_or(name);
    let has_tag = last_segment.contains(':');
    let repo = if has_tag {
        &name[..name.rfind(':').unwrap_or(name.len())]
    } else {
        name
    };
    let tagged = if has_tag {
        Some(name.to_string())
    } else if digest.is_none() {
        Some(format!("{}:latest", name))
    } else {
        None
    };
    ParsedReference {
        tagged,
        digested: digest.map(|d| format!("{}@{}", repo, d)),
    }
}

/// The `repo:tag` form of a tag reference (see [`parse_reference`]); a
/// reference with no tag but a digest comes back in its digest form.
pub fn normalize_reference(reference: &str) -> String {
    let p = parse_reference(reference);
    p.tagged.or(p.digested).unwrap_or_default()
}

/// `(repository, tag)` of a normalised `repo:tag` reference.
fn split_tag(reference: &str) -> Option<(&str, &str)> {
    let slash = reference.rfind('/').map(|i| i + 1).unwrap_or(0);
    let colon = reference[slash..].rfind(':')? + slash;
    Some((&reference[..colon], &reference[colon + 1..]))
}

/// Whether `reference` is a non-`latest` tag in one of [`SANDBOX_REPOSITORIES`].
pub fn is_sweepable_sandbox_tag(reference: &str) -> bool {
    let normalized = normalize_reference(reference);
    match split_tag(&normalized) {
        Some((repo, tag)) => tag != "latest" && SANDBOX_REPOSITORIES.contains(&repo),
        None => false,
    }
}

/// The tags to remove. Pure: everything it needs is passed in.
///
/// `configured_image` is the image projects are created from
/// (`resolve_image_name` of the current settings).
pub fn sandbox_tags_to_sweep(
    images: &[ImageFacts],
    containers: &[ContainerFacts],
    configured_image: &str,
) -> Vec<String> {
    // Names that must keep their tag, and digests whose image keeps all of its.
    let mut kept_names: HashSet<String> = HashSet::new();
    let mut kept_digests: HashSet<String> = HashSet::new();
    // Image ids none of whose tags may go.
    let mut kept_ids: HashSet<String> = HashSet::new();

    // Every reference is kept in both its forms, so `repo:tag@sha256:…` (how a
    // pinned custom image is often written) protects the tag *and* the image
    // the digest names.
    let keep_reference = |reference: &str, kept_names: &mut HashSet<String>, kept_digests: &mut HashSet<String>| {
        let parsed = parse_reference(reference);
        kept_names.extend(parsed.tagged);
        kept_digests.extend(parsed.digested);
    };
    keep_reference(configured_image, &mut kept_names, &mut kept_digests);

    let keep_labels = |labels: &HashMap<String, String>,
                       kept_ids: &mut HashSet<String>,
                       kept_names: &mut HashSet<String>,
                       kept_digests: &mut HashSet<String>| {
        if let Some(id) = labels.get(LABEL_BASE_IMAGE_ID).filter(|v| !v.is_empty()) {
            kept_ids.insert(id.clone());
        }
        for key in [LABEL_IMAGE, LABEL_CREATE_IMAGE] {
            if let Some(name) = labels.get(key).filter(|v| !v.is_empty()) {
                keep_reference(name, kept_names, kept_digests);
            }
        }
    };

    for c in containers {
        if !c.image_id.is_empty() {
            kept_ids.insert(c.image_id.clone());
        }
        if !c.image.is_empty() {
            if c.image.starts_with("sha256:") {
                kept_ids.insert(c.image.clone());
            } else {
                keep_reference(&c.image, &mut kept_names, &mut kept_digests);
            }
        }
        keep_labels(&c.labels, &mut kept_ids, &mut kept_names, &mut kept_digests);
    }

    for image in images {
        let is_project_image = image.repo_tags.iter().any(|t| t.starts_with("triple-c-snapshot-"));
        if is_project_image {
            // Its base (recorded lineage), its parent (the image the committed
            // container ran on) and the image it was configured with.
            if !image.parent_id.is_empty() {
                kept_ids.insert(image.parent_id.clone());
            }
            keep_labels(&image.labels, &mut kept_ids, &mut kept_names, &mut kept_digests);
        }
    }
    // Any image a kept digest names keeps every tag.
    for image in images {
        if image
            .repo_digests
            .iter()
            .any(|d| parse_reference(d).digested.is_some_and(|d| kept_digests.contains(&d)))
        {
            kept_ids.insert(image.id.clone());
        }
    }

    let mut out: Vec<String> = images
        .iter()
        .filter(|image| !kept_ids.contains(&image.id))
        .flat_map(|image| image.repo_tags.iter())
        .filter(|tag| is_sweepable_sandbox_tag(tag))
        .filter(|tag| !kept_names.contains(&normalize_reference(tag)))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

// ── Daemon-facing half ───────────────────────────────────────────────────────

/// What a sweep did, for the log.
#[derive(Debug, Default, PartialEq)]
pub struct SandboxSweepReport {
    pub removed: Vec<String>,
    /// Refused by the daemon as in use (409) — left for a later start.
    pub in_use: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// List and decide, removing nothing: the tags a sweep would remove now.
pub async fn plan_sandbox_sweep(configured_image: &str) -> Result<Vec<String>, String> {
    use bollard::container::ListContainersOptions;
    use bollard::image::ListImagesOptions;

    let docker = super::super::client::get_docker()?;
    let images: Vec<ImageFacts> = docker
        .list_images(Some(ListImagesOptions::<String> {
            all: false,
            ..Default::default()
        }))
        .await
        .map_err(|e| format!("Could not list images: {}", e))?
        .into_iter()
        .map(|i| ImageFacts {
            id: i.id,
            repo_tags: i.repo_tags,
            repo_digests: i.repo_digests,
            parent_id: i.parent_id,
            labels: i.labels,
        })
        .collect();
    // A failed container list stops the sweep: without it "used by no
    // container" cannot be known.
    let containers: Vec<ContainerFacts> = docker
        .list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        }))
        .await
        .map_err(|e| format!("Could not list containers: {}", e))?
        .into_iter()
        .map(|c| ContainerFacts {
            image_id: c.image_id.unwrap_or_default(),
            image: c.image.unwrap_or_default(),
            labels: c.labels.unwrap_or_default(),
        })
        .collect();

    Ok(sandbox_tags_to_sweep(&images, &containers, configured_image))
}

/// Plan, then remove. Never fails the caller.
pub async fn sweep_old_sandbox_tags(configured_image: &str) -> Result<SandboxSweepReport, String> {
    use bollard::image::RemoveImageOptions;

    let tags = plan_sandbox_sweep(configured_image).await?;
    let docker = super::super::client::get_docker()?;
    let mut report = SandboxSweepReport::default();
    for tag in tags {
        // By tag, never by id; and never forced.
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
            Ok(_) => report.removed.push(tag),
            Err(bollard::errors::Error::DockerResponseServerError { status_code: 409, .. }) => {
                report.in_use.push(tag)
            }
            Err(e) => report.failed.push((tag, e.to_string())),
        }
    }
    Ok(report)
}

/// [`sweep_old_sandbox_tags`] with the outcome written to the log, which is
/// this housekeeping's whole interface.
pub async fn sweep_old_sandbox_tags_logged(configured_image: &str) {
    match sweep_old_sandbox_tags(configured_image).await {
        Err(e) => log::warn!("Old sandbox image sweep could not run: {}", e),
        Ok(report) => {
            for tag in &report.removed {
                log::info!("Removed old sandbox image tag {}", tag);
            }
            for tag in &report.in_use {
                log::info!("Kept old sandbox image tag {}: Docker reports it in use", tag);
            }
            for (tag, e) in &report.failed {
                log::warn!("Could not remove old sandbox image tag {}: {}", tag, e);
            }
            log::info!(
                "Old sandbox image sweep: {} removed, {} in use, {} failed (configured image {})",
                report.removed.len(),
                report.in_use.len(),
                report.failed.len(),
                configured_image
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GHCR: &str = "ghcr.io/shadowdao/triple-c-sandbox";
    const CONFIGURED: &str = "ghcr.io/shadowdao/triple-c-sandbox:latest";

    fn image(id: &str, tags: &[&str]) -> ImageFacts {
        ImageFacts {
            id: id.to_string(),
            repo_tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        }
    }

    fn container(image_id: &str, image: &str) -> ContainerFacts {
        ContainerFacts {
            image_id: image_id.to_string(),
            image: image.to_string(),
            labels: HashMap::new(),
        }
    }

    #[test]
    fn references_normalise_like_docker_images_prints_them() {
        assert_eq!(normalize_reference("triple-c-sandbox"), "triple-c-sandbox:latest");
        assert_eq!(normalize_reference("docker.io/library/triple-c-sandbox:x"), "triple-c-sandbox:x");
        assert_eq!(normalize_reference("localhost:5000/triple-c-sandbox"), "localhost:5000/triple-c-sandbox:latest");
        assert_eq!(normalize_reference(&format!("{GHCR}:edge")), format!("{GHCR}:edge"));
        assert_eq!(normalize_reference(&format!("{GHCR}@sha256:ab")), format!("{GHCR}@sha256:ab"));
    }

    #[test]
    fn only_non_latest_sandbox_tags_are_candidates() {
        assert!(is_sweepable_sandbox_tag(&format!("{GHCR}:edge")));
        assert!(is_sweepable_sandbox_tag(&format!("{GHCR}:1a2b3c4")));
        assert!(is_sweepable_sandbox_tag("triple-c-sandbox:dev"));
        assert!(!is_sweepable_sandbox_tag(&format!("{GHCR}:latest")));
        assert!(!is_sweepable_sandbox_tag("triple-c-sandbox:latest"));
        assert!(!is_sweepable_sandbox_tag("triple-c-sandbox"));
        // Not ours to sweep: the gateway and STT images, the local build, a
        // look-alike repository, snapshots.
        assert!(!is_sweepable_sandbox_tag("ghcr.io/shadowdao/triple-c-gateway:old"));
        assert!(!is_sweepable_sandbox_tag("ghcr.io/shadowdao/triple-c-stt:old"));
        assert!(!is_sweepable_sandbox_tag("triple-c-stt:old"));
        assert!(!is_sweepable_sandbox_tag("triple-c:old"));
        assert!(!is_sweepable_sandbox_tag("someone/triple-c-sandbox:old"));
        assert!(!is_sweepable_sandbox_tag("triple-c-snapshot-abc:latest"));
        assert!(!is_sweepable_sandbox_tag("<none>:<none>"));
    }

    #[test]
    fn an_unused_old_tag_is_swept_and_latest_is_kept() {
        let images = [
            image("sha256:new", &[CONFIGURED]),
            image("sha256:old", &[&format!("{GHCR}:1a2b3c4")]),
            image("sha256:edge", &[&format!("{GHCR}:edge")]),
            image("sha256:local", &["triple-c-sandbox:dev", "triple-c-sandbox:latest"]),
        ];
        assert_eq!(
            sandbox_tags_to_sweep(&images, &[], CONFIGURED),
            vec![format!("{GHCR}:1a2b3c4"), format!("{GHCR}:edge"), "triple-c-sandbox:dev".to_string()]
        );
    }

    #[test]
    fn the_configured_image_is_kept_including_a_custom_one() {
        let images = [image("sha256:edge", &[&format!("{GHCR}:edge")])];
        assert!(sandbox_tags_to_sweep(&images, &[], &format!("{GHCR}:edge")).is_empty());
        let images = [image("sha256:dev", &["triple-c-sandbox:dev"])];
        assert!(sandbox_tags_to_sweep(&images, &[], "docker.io/library/triple-c-sandbox:dev").is_empty());
    }

    #[test]
    fn references_parse_into_tag_and_digest_forms() {
        assert_eq!(
            parse_reference(&format!("{GHCR}:edge@sha256:feed")),
            ParsedReference {
                tagged: Some(format!("{GHCR}:edge")),
                digested: Some(format!("{GHCR}@sha256:feed")),
            }
        );
        assert_eq!(
            parse_reference(&format!("{GHCR}@sha256:feed")),
            ParsedReference { tagged: None, digested: Some(format!("{GHCR}@sha256:feed")) }
        );
        assert_eq!(
            parse_reference("localhost:5000/triple-c-sandbox@sha256:ab"),
            ParsedReference { tagged: None, digested: Some("localhost:5000/triple-c-sandbox@sha256:ab".into()) }
        );
        assert_eq!(
            parse_reference("docker.io/library/triple-c-sandbox:dev@sha256:ab").tagged.as_deref(),
            Some("triple-c-sandbox:dev")
        );
    }

    #[test]
    fn a_configured_tag_and_digest_reference_protects_both_forms() {
        // `repo:tag@digest`: the tag is protected even if it now points at
        // another image, and the image the digest names keeps all its tags.
        let edge = image("sha256:edge-now", &[&format!("{GHCR}:edge")]);
        let mut pinned = image("sha256:pinned", &[&format!("{GHCR}:1a2b3c4")]);
        pinned.repo_digests = vec![format!("{GHCR}@sha256:feed")];
        let other = image("sha256:other", &[&format!("{GHCR}:9z9z9z9")]);
        assert_eq!(
            sandbox_tags_to_sweep(&[edge, pinned, other], &[], &format!("{GHCR}:edge@sha256:feed")),
            vec![format!("{GHCR}:9z9z9z9")]
        );
    }

    #[test]
    fn a_container_created_from_a_digest_reference_keeps_that_image() {
        let mut pinned = image("sha256:pinned", &[&format!("{GHCR}:1a2b3c4")]);
        pinned.repo_digests = vec![format!("{GHCR}@sha256:feed")];
        let c = container("", &format!("{GHCR}:edge@sha256:feed"));
        assert!(sandbox_tags_to_sweep(&[pinned], &[c], CONFIGURED).is_empty());
    }

    #[test]
    fn a_configured_digest_reference_keeps_the_image_it_resolves_to() {
        let mut pinned = image("sha256:p", &[&format!("{GHCR}:1a2b3c4")]);
        pinned.repo_digests = vec![format!("{GHCR}@sha256:feed")];
        assert!(sandbox_tags_to_sweep(&[pinned], &[], &format!("{GHCR}@sha256:feed")).is_empty());
    }

    #[test]
    fn any_container_using_the_image_keeps_every_tag_on_it() {
        let images = [image("sha256:old", &[&format!("{GHCR}:1a2b3c4"), &format!("{GHCR}:edge")])];
        // By resolved id — a stopped container counts the same as a running one.
        assert!(sandbox_tags_to_sweep(&images, &[container("sha256:old", "whatever")], CONFIGURED).is_empty());
        // By the name it was created with, even if the id moved on.
        let swept = sandbox_tags_to_sweep(&images, &[container("sha256:other", &format!("{GHCR}:edge"))], CONFIGURED);
        assert_eq!(swept, vec![format!("{GHCR}:1a2b3c4")]);
        // By a bare id reference.
        assert!(sandbox_tags_to_sweep(&images, &[container("", "sha256:old")], CONFIGURED).is_empty());
    }

    #[test]
    fn the_base_of_a_snapshot_is_kept() {
        let mut by_label = image("sha256:snap1", &["triple-c-snapshot-p1:latest"]);
        by_label.labels.insert(LABEL_BASE_IMAGE_ID.to_string(), "sha256:base1".to_string());
        let mut by_parent = image("sha256:snap2", &["triple-c-snapshot-p2:pre-migration-20260101"]);
        by_parent.parent_id = "sha256:base2".to_string();
        let mut by_name = image("sha256:snap3", &["triple-c-snapshot-p3:latest"]);
        by_name.labels.insert(LABEL_IMAGE.to_string(), format!("{GHCR}:edge"));
        let images = [
            by_label,
            by_parent,
            by_name,
            image("sha256:base1", &[&format!("{GHCR}:aaa")]),
            image("sha256:base2", &[&format!("{GHCR}:bbb")]),
            image("sha256:base3", &[&format!("{GHCR}:edge")]),
            image("sha256:unused", &[&format!("{GHCR}:ccc")]),
        ];
        assert_eq!(sandbox_tags_to_sweep(&images, &[], CONFIGURED), vec![format!("{GHCR}:ccc")]);
    }

    #[test]
    fn a_container_lineage_label_keeps_its_base() {
        let mut c = container("sha256:snap", "triple-c-snapshot-p:latest");
        c.labels.insert(LABEL_BASE_IMAGE_ID.to_string(), "sha256:base".to_string());
        c.labels.insert(LABEL_CREATE_IMAGE.to_string(), "triple-c-sandbox:dev".to_string());
        let images = [
            image("sha256:base", &[&format!("{GHCR}:aaa")]),
            image("sha256:dev", &["triple-c-sandbox:dev"]),
        ];
        assert!(sandbox_tags_to_sweep(&images, &[c], CONFIGURED).is_empty());
    }

    #[test]
    fn empty_lineage_labels_protect_nothing_by_accident() {
        let mut snap = image("sha256:snap", &["triple-c-snapshot-p:latest"]);
        snap.labels.insert(LABEL_BASE_IMAGE_ID.to_string(), String::new());
        snap.labels.insert(LABEL_IMAGE.to_string(), String::new());
        let images = [snap, image("", &[&format!("{GHCR}:aaa")])];
        assert_eq!(sandbox_tags_to_sweep(&images, &[], CONFIGURED), vec![format!("{GHCR}:aaa")]);
    }

    /// Read-only against a real daemon: prints what a sweep would remove and
    /// removes nothing. `cargo test --lib plan_against_the_daemon -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs a Docker daemon; read-only"]
    async fn plan_against_the_daemon() {
        let plan = plan_sandbox_sweep(CONFIGURED).await.expect("daemon reachable");
        println!("would remove: {:?}", plan);
        for tag in &plan {
            assert!(is_sweepable_sandbox_tag(tag), "{}", tag);
        }
    }

    #[test]
    fn never_names_an_image_by_id() {
        let images = [image("sha256:old", &[&format!("{GHCR}:aaa")])];
        for r in sandbox_tags_to_sweep(&images, &[], CONFIGURED) {
            assert!(!r.starts_with("sha256:"), "{}", r);
            assert!(r.contains(':'), "{}", r);
        }
    }
}
