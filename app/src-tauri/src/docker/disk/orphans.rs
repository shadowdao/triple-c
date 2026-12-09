//! Home and config volumes that no project owns any more (triple-c#89, gap 1).
//!
//! `remove_project` deletes both of a project's volumes, but a removal that
//! failed half way, a project removed by an older build, or a data directory
//! that moved leaves `triple-c-home-*` / `triple-c-claude-config-*` volumes
//! behind with nothing in the app able to name them. One host had about 15 of
//! them, one 9.5 GB. This module **lists** them for Settings and deletes one
//! when the user types its name. It never deletes anything on its own.
//!
//! The rules below are the ones the held-back Disk panel (`hold/disk-and-dragout`)
//! paid for, ported rather than re-derived:
//!
//! * **The project store is the authority, and only it.** From the daemon's
//!   side an idle live project and a deleted one look the same: a project not
//!   opened for a while may have no container and no snapshot image, only its
//!   two volumes. "No container" is therefore *never* evidence of an orphan; it
//!   is an extra brake on top of the store check.
//! * **The store is read from disk as well as from memory.** A second copy of
//!   the app on the same data directory has projects this process never
//!   loaded.
//! * **A store that cannot be trusted lists nothing.** A corrupt load empties
//!   the list (and the next save hides that it happened), an unreadable file
//!   says nothing, and an empty list is what a moved data directory looks like.
//!   In all three every live project's volumes would look unclaimed.
//! * **Delete re-checks everything.** The webview names a volume; the backend
//!   re-runs the whole detection and refuses a name that is not an orphan *now*,
//!   and refuses a confirmation that is not the volume's name. Without that the
//!   command is an arbitrary volume-delete primitive.
//! * **Never inspect a volume by mounting it.** `docker run -v name:/x` creates
//!   the volume when it does not exist. Everything shown here comes from the
//!   daemon's metadata and from images and records the app already has.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::docker::container::{CONFIG_VOLUME_PREFIX, HOME_VOLUME_PREFIX};

/// Which of a project's two volumes this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeRole {
    /// `/home/claude`: dotfiles, toolchains, caches, Playwright browsers.
    Home,
    /// `/home/claude/.claude`: the Claude login, plugins and every transcript.
    Config,
}

/// One orphaned volume, as the Settings list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrphanVolume {
    pub name: String,
    /// The project id parsed out of the name. It matches no project in the
    /// store, which is why this row exists.
    pub project_id: String,
    pub role: VolumeRole,
    /// Recovered from the project's snapshot image labels or a pending-cleanup
    /// record, when either survives. `None` is common and honest.
    pub project_name: Option<String>,
    /// When Docker created the volume (RFC 3339 as the daemon reports it).
    pub created_at: Option<String>,
    /// Best available "last used" evidence: the newest of the project's
    /// snapshot image's creation (its last recreation) and the time its removal
    /// was recorded. Docker keeps no access time for a volume, so this is a
    /// floor, not a fact.
    pub last_used_at: Option<String>,
}

/// What [`list_orphan_volumes`] found, or why it would not look.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OrphanVolumeReport {
    pub volumes: Vec<OrphanVolume>,
    /// Set when detection was refused (store not trustworthy, daemon down).
    /// The list is then empty, and this says why.
    pub unavailable: Option<String>,
}

/// A volume as the daemon lists it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VolumeFacts {
    pub name: String,
    pub created_at: Option<String>,
}

/// What the app still knows about a project id from elsewhere — a snapshot
/// image's labels, a pending-cleanup record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectHint {
    pub name: Option<String>,
    pub last_used_at: Option<String>,
}

/// Split a project volume name into `(project_id, role)`.
///
/// `triple-c-claude-config-` is checked first. `triple-c-home-` does not prefix
/// it today, but a future prefix that nests would mis-attribute silently if the
/// order were reversed.
pub fn parse_project_volume_name(name: &str) -> Option<(&str, VolumeRole)> {
    if let Some(id) = name.strip_prefix(CONFIG_VOLUME_PREFIX) {
        return (!id.is_empty()).then_some((id, VolumeRole::Config));
    }
    if let Some(id) = name.strip_prefix(HOME_VOLUME_PREFIX) {
        return (!id.is_empty()).then_some((id, VolumeRole::Home));
    }
    None
}

/// The set of project ids that count as live, or why there is no such set.
///
/// * `in_memory` — this process's store.
/// * `on_disk` — `projects.json` re-read now: `Ok(None)` no file, `Err` unreadable.
/// * `corrupt_since` — the sticky marker a corrupt load leaves.
///
/// Refuses in every state where a live project could be missing from the
/// answer. A fresh install loses nothing by being refused — it has, by
/// definition, nothing to find — which is what makes refusing the cheap side.
pub fn trusted_project_ids(
    in_memory: &[String],
    on_disk: Result<Option<Vec<String>>, String>,
    corrupt_since: Option<&str>,
) -> Result<HashSet<String>, String> {
    // Checked first, because in this state the list itself looks fine: the
    // first save after a corrupt load rewrote it with only what was in memory.
    if let Some(since) = corrupt_since {
        return Err(format!(
            "Triple-C once loaded a projects.json it could not read ({}), so its project list may \
             be missing projects and their volumes cannot be told from orphans. A copy was kept \
             beside it as projects.json.bak. Restore it, or delete the projects.json.corrupt file \
             next to it to accept the loss.",
            since
        ));
    }
    let on_disk = match on_disk {
        Ok(ids) => ids,
        Err(e) => {
            return Err(format!(
                "{}. Without the project list there is no way to tell an orphaned volume from a \
                 live project's, so nothing is listed.",
                e
            ))
        }
    };
    let file_exists = on_disk.is_some();
    // The union: a project added by another copy of the app is on disk only,
    // one added here a moment ago may be in memory only.
    let mut known: HashSet<String> = on_disk.unwrap_or_default().into_iter().collect();
    known.extend(in_memory.iter().cloned());
    if known.is_empty() {
        return Err(if file_exists {
            "The project list is empty, which is also what a recovered-from-corrupt list looks \
             like, so volumes are not listed as orphans."
                .to_string()
        } else {
            "There is no projects.json in this data directory. A moved or partly restored data \
             directory looks exactly like a fresh install, so volumes are not listed as orphans."
                .to_string()
        });
    }
    Ok(known)
}

/// The orphans among `volumes`: a project volume whose id is not in `known`
/// **and** that no container — running or stopped, ours or not — mounts.
///
/// `mounted` is the set of volume names any container references. A volume a
/// container mounts belongs to something whatever the store says, and Docker
/// would refuse to delete it anyway.
///
/// Sorted by project id then role, so a project's two volumes sit together.
pub fn find_orphans(
    volumes: &[VolumeFacts],
    known: &HashSet<String>,
    mounted: &HashSet<String>,
    hints: &HashMap<String, ProjectHint>,
) -> Vec<OrphanVolume> {
    let mut out: Vec<OrphanVolume> = volumes
        .iter()
        .filter_map(|v| {
            let (id, role) = parse_project_volume_name(&v.name)?;
            if known.contains(id) || mounted.contains(&v.name) {
                return None;
            }
            let hint = hints.get(id).cloned().unwrap_or_default();
            Some(OrphanVolume {
                name: v.name.clone(),
                project_id: id.to_string(),
                role,
                project_name: hint.name,
                created_at: v.created_at.clone(),
                last_used_at: hint.last_used_at,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.project_id
            .cmp(&b.project_id)
            .then_with(|| (a.role == VolumeRole::Config).cmp(&(b.role == VolumeRole::Config)))
    });
    out
}

/// Whether a typed confirmation names the volume. Trimmed (a pasted trailing
/// space is not a different intent) and case-sensitive.
pub fn confirmation_matches(volume_name: &str, typed: &str) -> bool {
    !volume_name.trim().is_empty() && typed.trim() == volume_name.trim()
}

/// Keep the later of two RFC 3339 timestamps; an unparseable one loses.
fn later(a: Option<String>, b: Option<String>) -> Option<String> {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
    match (a, b) {
        (Some(a), Some(b)) => match (parse(&a), parse(&b)) {
            (Some(pa), Some(pb)) => Some(if pb > pa { b } else { a }),
            (Some(_), None) => Some(a),
            (None, Some(_)) => Some(b),
            (None, None) => Some(a),
        },
        (a, b) => a.or(b),
    }
}

/// Fold one piece of evidence about a project id into `hints`.
pub fn add_hint(
    hints: &mut HashMap<String, ProjectHint>,
    project_id: &str,
    name: Option<String>,
    used_at: Option<String>,
) {
    let entry = hints.entry(project_id.to_string()).or_default();
    if entry.name.is_none() {
        entry.name = name.filter(|n| !n.trim().is_empty());
    }
    entry.last_used_at = later(entry.last_used_at.take(), used_at);
}

// ── Daemon-facing half ───────────────────────────────────────────────────────

use super::super::client::get_docker;

/// Everything detection needs from the daemon, read once.
async fn daemon_facts() -> Result<(Vec<VolumeFacts>, HashSet<String>, HashMap<String, ProjectHint>), String> {
    use bollard::container::ListContainersOptions;
    use bollard::image::ListImagesOptions;
    use bollard::volume::ListVolumesOptions;

    let docker = get_docker()?;

    let volumes = docker
        .list_volumes(None::<ListVolumesOptions<String>>)
        .await
        .map_err(|e| format!("Could not list Docker volumes: {}", e))?
        .volumes
        .unwrap_or_default()
        .into_iter()
        .map(|v| VolumeFacts {
            name: v.name,
            created_at: v.created_at,
        })
        .collect::<Vec<_>>();

    // Every container, any state. A failure here is a refusal, not "none":
    // unknown is never permission.
    let containers = docker
        .list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        }))
        .await
        .map_err(|e| format!("Could not list Docker containers: {}", e))?;
    let mounted: HashSet<String> = containers
        .iter()
        .flat_map(|c| c.mounts.iter().flatten())
        .filter_map(|m| m.name.clone())
        .collect();

    // Names are best effort: a failed image list just means fewer names.
    let mut hints = HashMap::new();
    let filters = HashMap::from([(
        "reference".to_string(),
        vec!["triple-c-snapshot-*".to_string()],
    )]);
    if let Ok(images) = docker
        .list_images(Some(ListImagesOptions {
            all: false,
            filters,
            ..Default::default()
        }))
        .await
    {
        for image in images {
            // `docker commit` copies the container's labels, so a snapshot
            // carries the project's id and name from its last recreation.
            let Some(id) = image.labels.get("triple-c.project-id").cloned().or_else(|| {
                image.repo_tags.iter().find_map(|t| {
                    t.strip_prefix("triple-c-snapshot-")
                        .and_then(|rest| rest.split(':').next())
                        .map(str::to_string)
                })
            }) else {
                continue;
            };
            let created = chrono::DateTime::from_timestamp(image.created, 0).map(|t| t.to_rfc3339());
            add_hint(
                &mut hints,
                &id,
                image.labels.get("triple-c.project-name").cloned(),
                created,
            );
        }
    }
    for record in tokio::task::spawn_blocking(crate::storage::pending_cleanup::list)
        .await
        .unwrap_or_default()
    {
        add_hint(
            &mut hints,
            &record.project_id,
            Some(record.project_name.clone()),
            Some(record.recorded_at.clone()),
        );
    }

    Ok((volumes, mounted, hints))
}

/// List orphaned volumes. `known` is the result of [`trusted_project_ids`].
pub async fn list_orphan_volumes(known: Result<HashSet<String>, String>) -> OrphanVolumeReport {
    let known = match known {
        Ok(k) => k,
        Err(why) => {
            return OrphanVolumeReport {
                volumes: Vec::new(),
                unavailable: Some(why),
            }
        }
    };
    match daemon_facts().await {
        Ok((volumes, mounted, hints)) => OrphanVolumeReport {
            volumes: find_orphans(&volumes, &known, &mounted, &hints),
            unavailable: None,
        },
        Err(e) => OrphanVolumeReport {
            volumes: Vec::new(),
            unavailable: Some(e),
        },
    }
}

/// Delete one orphaned volume, after re-running the whole detection.
///
/// `known` must be computed by the caller *now*, not reused from the listing.
pub async fn delete_orphan_volume(
    name: &str,
    confirmation: &str,
    known: Result<HashSet<String>, String>,
) -> Result<(), String> {
    if !confirmation_matches(name, confirmation) {
        return Err("The confirmation does not match the volume's name.".to_string());
    }
    let Some((project_id, _)) = parse_project_volume_name(name) else {
        return Err(format!("{} is not a Triple-C project volume.", name));
    };
    // Held for the delete so two deletes of the same project's volumes, or a
    // delete racing anything else keyed on this id, cannot interleave.
    let _guard = crate::project_lock::try_acquire(project_id, crate::project_lock::ProjectOp::Destroy)?;

    let report = list_orphan_volumes(known).await;
    if let Some(why) = report.unavailable {
        return Err(why);
    }
    if !report.volumes.iter().any(|v| v.name == name) {
        return Err(format!(
            "{} is not an orphaned volume (it belongs to a project, a container uses it, or it is \
             already gone). Nothing was deleted.",
            name
        ));
    }

    let docker = get_docker()?;
    match docker.remove_volume(name, None).await {
        Ok(()) => {
            log::info!("Deleted orphaned volume {} at the user's request", name);
            Ok(())
        }
        Err(bollard::errors::Error::DockerResponseServerError { status_code: 409, .. }) => Err(
            format!("{} is in use by a container, so it was not deleted.", name),
        ),
        Err(e) => Err(format!("Could not delete {}: {}", name, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(name: &str) -> VolumeFacts {
        VolumeFacts {
            name: name.to_string(),
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
        }
    }

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn names(found: &[OrphanVolume]) -> Vec<&str> {
        found.iter().map(|v| v.name.as_str()).collect()
    }

    #[test]
    fn volume_names_parse_to_id_and_role() {
        assert_eq!(
            parse_project_volume_name("triple-c-home-abc"),
            Some(("abc", VolumeRole::Home))
        );
        assert_eq!(
            parse_project_volume_name("triple-c-claude-config-abc"),
            Some(("abc", VolumeRole::Config))
        );
        assert_eq!(parse_project_volume_name("triple-c-home-"), None);
        assert_eq!(parse_project_volume_name("triple-c-claude-config-"), None);
        assert_eq!(parse_project_volume_name("postgres-data"), None);
        assert_eq!(parse_project_volume_name("my-triple-c-home-abc"), None);
    }

    #[test]
    fn a_volume_of_an_existing_project_is_never_an_orphan_even_with_no_container() {
        // The resting state of an idle project: volumes, no container, nothing
        // running. That is the case the old heuristic got wrong on real data.
        let volumes = [vol("triple-c-home-live"), vol("triple-c-claude-config-live")];
        let found = find_orphans(&volumes, &set(&["live"]), &HashSet::new(), &HashMap::new());
        assert!(found.is_empty(), "{:?}", found);
    }

    #[test]
    fn a_volume_whose_project_is_gone_and_unmounted_is_an_orphan() {
        let volumes = [
            vol("triple-c-home-gone"),
            vol("triple-c-claude-config-gone"),
            vol("triple-c-home-live"),
        ];
        let found = find_orphans(&volumes, &set(&["live"]), &HashSet::new(), &HashMap::new());
        assert_eq!(
            names(&found),
            vec!["triple-c-home-gone", "triple-c-claude-config-gone"]
        );
        assert_eq!(found[0].project_id, "gone");
        assert_eq!(found[0].role, VolumeRole::Home);
        assert_eq!(found[1].role, VolumeRole::Config);
        assert_eq!(found[0].created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn a_volume_any_container_mounts_is_not_an_orphan_whatever_the_store_says() {
        let volumes = [vol("triple-c-home-gone"), vol("triple-c-claude-config-gone")];
        let found = find_orphans(
            &volumes,
            &set(&["live"]),
            &set(&["triple-c-home-gone"]),
            &HashMap::new(),
        );
        assert_eq!(names(&found), vec!["triple-c-claude-config-gone"]);
    }

    #[test]
    fn other_volumes_on_the_daemon_are_never_listed() {
        let volumes = [vol("postgres-data"), vol("triple-c-gateway-cache"), vol("triple-c-home-")];
        let found = find_orphans(&volumes, &set(&["live"]), &HashSet::new(), &HashMap::new());
        assert!(found.is_empty(), "{:?}", found);
    }

    #[test]
    fn hints_supply_the_name_and_the_latest_use() {
        let mut hints = HashMap::new();
        add_hint(&mut hints, "gone", Some("whp".into()), Some("2026-03-01T00:00:00Z".into()));
        add_hint(&mut hints, "gone", Some("ignored".into()), Some("2026-05-01T00:00:00+00:00".into()));
        add_hint(&mut hints, "gone", None, Some("not a date".into()));
        let found = find_orphans(&[vol("triple-c-home-gone")], &set(&["live"]), &HashSet::new(), &hints);
        assert_eq!(found[0].project_name.as_deref(), Some("whp"));
        assert_eq!(found[0].last_used_at.as_deref(), Some("2026-05-01T00:00:00+00:00"));
    }

    #[test]
    fn the_known_set_is_the_union_of_memory_and_disk() {
        // A second copy of the app added "other" to the file; this process
        // added "fresh" a moment ago. Both are live.
        let known = trusted_project_ids(
            &["fresh".to_string()],
            Ok(Some(vec!["other".to_string()])),
            None,
        )
        .unwrap();
        assert_eq!(known, set(&["fresh", "other"]));
    }

    #[test]
    fn a_corrupt_load_refuses_even_when_the_list_looks_fine() {
        // After a corrupt load the first save rewrites the file with only what
        // was in memory, so the list parses and is non-empty — and incomplete.
        let r = trusted_project_ids(
            &["a".to_string()],
            Ok(Some(vec!["a".to_string()])),
            Some("2026-02-03T04:05:06Z"),
        );
        let why = r.unwrap_err();
        assert!(why.contains("2026-02-03T04:05:06Z"), "{}", why);
        assert!(why.contains("projects.json.corrupt"), "{}", why);
    }

    #[test]
    fn an_unreadable_store_refuses_rather_than_reading_as_empty() {
        let r = trusted_project_ids(&["a".to_string()], Err("projects.json could not be parsed".into()), None);
        assert!(r.is_err());
    }

    #[test]
    fn an_empty_store_refuses_whether_or_not_the_file_exists() {
        assert!(trusted_project_ids(&[], Ok(Some(vec![])), None).is_err());
        assert!(trusted_project_ids(&[], Ok(None), None).is_err());
    }

    #[test]
    fn a_refused_store_lists_nothing() {
        let report = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(list_orphan_volumes(Err("no list".into())));
        assert!(report.volumes.is_empty());
        assert_eq!(report.unavailable.as_deref(), Some("no list"));
    }

    #[test]
    fn delete_refuses_a_wrong_confirmation_before_touching_anything() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let err = rt
            .block_on(delete_orphan_volume(
                "triple-c-home-gone",
                "triple-c-home-gon",
                Ok(set(&["live"])),
            ))
            .unwrap_err();
        assert!(err.contains("does not match"), "{}", err);
        let err = rt
            .block_on(delete_orphan_volume("postgres-data", "postgres-data", Ok(set(&["live"]))))
            .unwrap_err();
        assert!(err.contains("not a Triple-C project volume"), "{}", err);
        // A refused store refuses the delete too, even with a matching name.
        let err = rt
            .block_on(delete_orphan_volume(
                "triple-c-home-gone",
                "triple-c-home-gone",
                Err("store untrusted".into()),
            ))
            .unwrap_err();
        assert_eq!(err, "store untrusted");
    }

    #[test]
    fn confirmation_is_trimmed_and_case_sensitive() {
        assert!(confirmation_matches("triple-c-home-Ab", " triple-c-home-Ab \n"));
        assert!(!confirmation_matches("triple-c-home-Ab", "triple-c-home-ab"));
        assert!(!confirmation_matches("", ""));
    }
}
