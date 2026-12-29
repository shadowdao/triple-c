use tauri::{Emitter, State};

use crate::commands::aws_commands;
use crate::docker;
use crate::host::lifecycle::{DiscardLeftovers, ProjectHost};
use crate::host::ContainerTarget;
use crate::models::{
    AwsPlacement, AwsWorkspaceConfig, Backend, BedrockAuthMethod, Project, ProjectPath,
    ProjectRemovalReport, ProjectResetOutcome, ProjectStatus, UnsavedWork, WipChoice,
};
use crate::storage::secure;
use crate::AppState;

pub(crate) fn emit_progress(app_handle: &tauri::AppHandle, project_id: &str, message: &str) {
    let _ = app_handle.emit(
        "container-progress",
        serde_json::json!({
            "project_id": project_id,
            "message": message,
        }),
    );
}

/// Every project secret, as the JSON pointer it arrives under and the keychain
/// key it is stored as.
///
/// The keychain keys are the ones already in users' keychains — changing one
/// orphans the secret rather than migrating it.
const PROJECT_SECRET_FIELDS: &[(&str, &str)] = &[
    ("/git_token", "git-token"),
    ("/bedrock_config/aws_access_key_id", "aws-access-key-id"),
    ("/bedrock_config/aws_secret_access_key", "aws-secret-access-key"),
    ("/bedrock_config/aws_session_token", "aws-session-token"),
    ("/bedrock_config/aws_bearer_token", "aws-bearer-token"),
    ("/openai_compatible_config/api_key", "openai-compatible-api-key"),
    ("/ollama_config/api_key", "ollama-api-key"),
];

/// The keychain keys the caller sent an explicit `null` for.
///
/// **Absent and `null` are different things here, and treating them alike
/// destroys credentials.** Every secret field is `#[serde(skip_serializing)]`,
/// so the `Project` the frontend holds has no `git_token` key at all — a save
/// from the Workspace, Runtime or Model section spreads that object and sends
/// the field *absent*, while the editor that owns the field sends
/// `git_token: null` when the user blanks it (`AccessSection.tsx`:
/// `save({ git_token: gitToken || null })`). Serde maps both to `None`, which
/// is why this reads the payload rather than the deserialised struct: absent
/// means "not mine to touch", `null` means "the user emptied it".
fn explicitly_cleared_secrets(payload: &serde_json::Value) -> Vec<&'static str> {
    PROJECT_SECRET_FIELDS
        .iter()
        .filter(|(pointer, _)| matches!(payload.pointer(pointer), Some(serde_json::Value::Null)))
        .map(|(_, key)| *key)
        .collect()
}

/// Store one secret, clear it, or leave it alone — see
/// [`explicitly_cleared_secrets`] for which is which.
fn save_secret(
    project_id: &str,
    key_name: &str,
    value: Option<&str>,
    explicitly_cleared: &[&str],
) -> Result<(), String> {
    if value.is_none() && !explicitly_cleared.contains(&key_name) {
        return Ok(());
    }
    secure::store_or_clear_project_secret(project_id, key_name, value)
}

/// Extract secret fields from a project and store them in the OS keychain,
/// **deleting the ones the caller blanked**.
///
/// The `if let Some(v) = …` this replaces could only ever write: a blanked
/// token left the old value in the keychain, `load_secrets_for_project` read it
/// straight back onto the project, and the container went on getting the
/// credential the user had just revoked.
fn store_secrets_for_project(project: &Project, explicitly_cleared: &[&str]) -> Result<(), String> {
    save_secret(
        &project.id,
        "git-token",
        project.git_token.as_deref(),
        explicitly_cleared,
    )?;
    if let Some(ref bedrock) = project.bedrock_config {
        save_secret(
            &project.id,
            "aws-access-key-id",
            bedrock.aws_access_key_id.as_deref(),
            explicitly_cleared,
        )?;
        save_secret(
            &project.id,
            "aws-secret-access-key",
            bedrock.aws_secret_access_key.as_deref(),
            explicitly_cleared,
        )?;
        save_secret(
            &project.id,
            "aws-session-token",
            bedrock.aws_session_token.as_deref(),
            explicitly_cleared,
        )?;
        save_secret(
            &project.id,
            "aws-bearer-token",
            bedrock.aws_bearer_token.as_deref(),
            explicitly_cleared,
        )?;
    }
    if let Some(ref ollama) = project.ollama_config {
        save_secret(
            &project.id,
            "ollama-api-key",
            ollama.api_key.as_deref(),
            explicitly_cleared,
        )?;
    }
    if let Some(ref oai_config) = project.openai_compatible_config {
        save_secret(
            &project.id,
            "openai-compatible-api-key",
            oai_config.api_key.as_deref(),
            explicitly_cleared,
        )?;
    }
    Ok(())
}

/// Populate secret fields on a project struct from the OS keychain.
pub(crate) fn load_secrets_for_project(project: &mut Project) {
    project.git_token = secure::get_project_secret(&project.id, "git-token")
        .unwrap_or(None);
    if let Some(ref mut bedrock) = project.bedrock_config {
        bedrock.aws_access_key_id = secure::get_project_secret(&project.id, "aws-access-key-id")
            .unwrap_or(None);
        bedrock.aws_secret_access_key = secure::get_project_secret(&project.id, "aws-secret-access-key")
            .unwrap_or(None);
        bedrock.aws_session_token = secure::get_project_secret(&project.id, "aws-session-token")
            .unwrap_or(None);
        bedrock.aws_bearer_token = secure::get_project_secret(&project.id, "aws-bearer-token")
            .unwrap_or(None);
    }
    if let Some(ref mut ollama) = project.ollama_config {
        ollama.api_key = secure::get_project_secret(&project.id, "ollama-api-key")
            .unwrap_or(None);
    }
    if let Some(ref mut oai_config) = project.openai_compatible_config {
        oai_config.api_key = secure::get_project_secret(&project.id, "openai-compatible-api-key")
            .unwrap_or(None);
    }
}

/// Validate the folder list a project is about to be stored with.
///
/// ## Why this is not cosmetic
///
/// `mount_name` is interpolated straight into a container mount target —
/// `docker::create_container` builds `/workspace/{mount_name}` — and the daemon
/// **normalises** what it is given. Confirmed against Engine 29.7 through the
/// same API bollard uses: a mount named `../tmp/claude-x` is created with a
/// destination of `/tmp/claude-x`, i.e. the host directory is mounted straight
/// on top of one of the paths the pre-commit scrub owns. The next recreate then
/// runs the scrub, as root, over the user's own project directory. That is the
/// C1 data-loss chain end to end, and
/// [`check_mount_name_stays_under_workspace`] is the half of it that stops the
/// path ever being spelled.
///
/// `host_path` is the other side of the same mount. `/` there bind-mounts the
/// entire host filesystem read-write into a container whose agent has
/// passwordless sudo. Anything short of a filesystem root is the user choosing
/// a folder — the Browse button and the free-text field lead to the same place
/// — so only the roots themselves are refused, and *root* is answered by
/// resolving the path rather than by reading it: `/..` is spelled like a folder
/// and is the root. See [`classify_mount_source`].
///
/// This is the **whole** rule set, and it belongs to `add_project`, where every
/// row is new by definition. `update_project` runs
/// [`validate_project_paths_update`] instead: see there for why a list that is
/// already in `projects.json` cannot be held to all of it.
fn validate_project_paths(paths: &[ProjectPath]) -> Result<(), String> {
    let mut seen_names = std::collections::HashSet::new();
    for p in paths {
        // The Config tab's "+ Add folder" inserts an empty row and saves the
        // whole list on the next blur, so a wholly blank entry is the UI's
        // placeholder rather than an attempt at anything. It is stored as it
        // always was; a half-filled one is refused.
        if p.host_path.is_empty() && p.mount_name.is_empty() {
            continue;
        }
        validate_one_path(p)?;
        if !seen_names.insert(p.mount_name.clone()) {
            return Err(format!("Duplicate mount name '{}'.", p.mount_name));
        }
    }
    Ok(())
}

/// Every rule that applies to a single folder row, duplicates aside.
fn validate_one_path(p: &ProjectPath) -> Result<(), String> {
    if p.mount_name.is_empty() {
        return Err("Mount name cannot be empty.".to_string());
    }
    if !p.mount_name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.') {
        return Err(format!("Mount name '{}' contains invalid characters. Use alphanumeric, dash, underscore, or dot.", p.mount_name));
    }
    check_mount_name_stays_under_workspace(&p.mount_name)?;
    // Trimmed: a host path of spaces is not a folder, and `classify_mount_source`
    // is deliberately silent about a path with nothing in it — this is the
    // message that names the mount it belongs to.
    if p.host_path.trim().is_empty() {
        return Err(format!(
            "Folder mounted at '/workspace/{}' has no host path.",
            p.mount_name
        ));
    }
    match classify_mount_source(&p.host_path) {
        None => {}
        Some(UnmountableHostPath::FilesystemRoot { resolved }) => {
            return Err(filesystem_root_message(
                &p.host_path,
                &resolved,
                "using it as a project folder",
            ));
        }
        Some(UnmountableHostPath::NotAbsolute) => {
            return Err(format!(
                "'{}' is not a full path to a folder — where it lands is decided by wherever \
                 Triple-C is running from rather than by you. Give the whole path.",
                p.host_path
            ));
        }
    }
    Ok(())
}

/// The one rule that survives every exemption: the mount has to land under
/// `/workspace`.
///
/// A name carrying a path separator, or one that is nothing but dots, does not
/// name a folder inside `/workspace` — it moves the mount. `/workspace/..` is
/// `/`, `/workspace/../tmp/claude-x` normalises to `/tmp/claude-x`, and
/// `/workspace/.` is `/workspace` itself, shadowing every other mount. The
/// first of those is the C1 chain: a host directory mounted over a path the
/// pre-commit scrub empties as root.
///
/// Everything else `validate_one_path` checks is hygiene — a space or an `@` in
/// a mount name is untidy, not an escape — which is why only this one is
/// applied to rows [`validate_project_paths_update`] otherwise grandfathers.
fn check_mount_name_stays_under_workspace(mount_name: &str) -> Result<(), String> {
    if mount_name.contains('/') || mount_name.contains('\\') {
        return Err(format!(
            "Mount name '{}' contains a path separator, so the folder would be mounted somewhere \
             /workspace/{{name}} does not reach. Use a plain folder name.",
            mount_name
        ));
    }
    // **An empty name is not refused here, and that is a live residual.** It
    // makes the target `/workspace/`, which the daemon normalises to
    // `/workspace` — so the host folder shadows the directory the other mounts
    // land in, and Docker then creates their mount points *inside it*, on the
    // host. It is not refused because it cannot be: an empty name is what a
    // half-filled row holds, `legacy_rows` shows those are already in
    // `projects.json`, and this function runs on grandfathered rows too, so
    // refusing it would make every such project unsavable — the exact
    // regression [`validate_project_paths_update`] exists to prevent.
    //
    // Introducing one is closed at both ends: `validate_one_path` refuses an
    // empty name on any new or edited row, and `WorkspaceSection` no longer
    // sends half-filled or blank ones. What remains is the *stored* row, and it
    // belongs where the mount is built — `docker::create_container` should skip
    // a row with no mount name or no host path, which is the same filter that
    // stops a stored blank row failing the create with
    // `field Source must not be empty`.
    if !mount_name.is_empty() && mount_name.chars().all(|c| c == '.') {
        return Err(format!(
            "Mount name '{}' is not a folder name — it names the directory the mount would sit in.",
            mount_name
        ));
    }
    Ok(())
}

/// Validate the folder list of a project that **already exists**, admitting the
/// rows it is already stored with.
///
/// ## Why this is not just [`validate_project_paths`]
///
/// `update_project` validated nothing at all until recently, while
/// `WorkspaceSection` saved `{paths}` on every blur — so `projects.json` files
/// in the field hold rows that the full rule set refuses: a half-filled row, a
/// mount name with a space in it, two rows sharing a name, `/` as a host path.
///
/// Running the full check on every save made every such project **entirely
/// unsavable**. Not just its folder list: `update_project` is the one command
/// behind the Config tab, so every toggle, every permission-mode change and
/// `useTerminal.ts`'s tab rename came back with a message about folders. The
/// remedy exists — fix the row in the Workspace section — but nothing about
/// "cannot save" on a sandbox switch points at it.
///
/// And blocking the save bought nothing for the rows it was blocking. They are
/// *already stored*, and already mounted on every container start; refusing to
/// persist an unrelated field does not unmount them.
///
/// So: a row carried over verbatim from what is stored is admitted, and a row
/// that is new or edited is held to every rule. That is enough to keep the
/// escalation closed, because escalation means *introducing* a bad value
/// through this command, and an introduced row is never a carried-over one.
///
/// The single exception is [`check_mount_name_stays_under_workspace`], which
/// runs on every row either way. A stored `..` is a live data-loss chain rather
/// than untidy data, its remedy is one edit in the Workspace section, and the
/// message names the mount rather than talking about folders in the abstract.
fn validate_project_paths_update(
    stored: &[ProjectPath],
    incoming: &[ProjectPath],
) -> Result<(), String> {
    let is_blank = |p: &ProjectPath| p.host_path.is_empty() && p.mount_name.is_empty();

    // Rows carried over, counted rather than set-tested: a *second* copy of an
    // existing row is a new row, and has to be checked like one.
    let mut carried: std::collections::HashMap<(&str, &str), usize> =
        std::collections::HashMap::new();
    for p in stored.iter().filter(|p| !is_blank(p)) {
        *carried
            .entry((p.host_path.as_str(), p.mount_name.as_str()))
            .or_insert(0) += 1;
    }

    for p in incoming.iter().filter(|p| !is_blank(p)) {
        check_mount_name_stays_under_workspace(&p.mount_name)?;

        match carried.get_mut(&(p.host_path.as_str(), p.mount_name.as_str())) {
            Some(remaining) if *remaining > 0 => {
                *remaining -= 1;
                log::debug!(
                    "Admitting a stored folder row unchanged: '{}' at /workspace/{}",
                    p.host_path,
                    p.mount_name
                );
            }
            _ => validate_one_path(p)?,
        }
    }

    // Duplicates get the same treatment, one level up: a name may repeat as
    // many times as it already did, and no more. Counting both sides keeps the
    // answer independent of the order the rows arrive in.
    let count_names = |rows: &[ProjectPath]| {
        let mut counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for p in rows.iter().filter(|p| !is_blank(p)) {
            *counts.entry(p.mount_name.clone()).or_insert(0) += 1;
        }
        counts
    };
    let stored_names = count_names(stored);
    for (name, count) in count_names(incoming) {
        let allowed = stored_names.get(&name).copied().unwrap_or(0).max(1);
        if count > allowed {
            return Err(format!("Duplicate mount name '{}'.", name));
        }
    }

    Ok(())
}

/// Refuse a filesystem root newly set as `ssh_key_path` or `ca_cert_path`.
///
/// Both are bind-mounted into the container by `docker::create_container` —
/// `/tmp/.host-ssh` and `/tmp/.host-ca` — and neither had any check at all, so
/// `/` handed the whole host filesystem to the agent to read. Read-only, so
/// this is disclosure rather than the read-write hole a `/` project folder is,
/// but it is the same check: [`classify_mount_source`], resolved rather than
/// spelled, so `/..` and `/home/..` are refused here too.
///
/// Same grandfathering as the folder list, for the same reason: a value already
/// stored is already mounted on every start, and refusing an unrelated save
/// does not unmount it. Only a *change* is held to the rule.
pub(crate) fn validate_mounted_host_path(
    label: &str,
    stored: Option<&str>,
    incoming: Option<&str>,
) -> Result<(), String> {
    let Some(value) = incoming.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    if stored.map(str::trim) == Some(value) {
        return Ok(());
    }
    match classify_mount_source(value) {
        None => {}
        Some(UnmountableHostPath::FilesystemRoot { resolved }) => {
            return Err(filesystem_root_message(
                value,
                &resolved,
                &format!("setting it as {}", label),
            ));
        }
        Some(UnmountableHostPath::NotAbsolute) => {
            return Err(format!(
                "'{}' is not a full path, so it cannot be used as {}. Give the whole path.",
                value, label
            ));
        }
    }
    Ok(())
}

/// Why a host path may not be used as the source of a bind mount.
///
/// Two answers rather than a `bool` because they need different sentences, and
/// because "is a root" is no longer a question about how the path is *spelled*
/// — the refusal has to be able to say where the path actually landed.
#[derive(Debug, PartialEq)]
enum UnmountableHostPath {
    /// The path is, or resolves to, the root of a filesystem. `resolved` is
    /// what it lands on, which is the same string only when a root was typed
    /// outright.
    FilesystemRoot { resolved: String },
    /// The path does not name a location at all. Where it lands is decided by
    /// whatever directory Triple-C happens to be running from, so it can be a
    /// root tomorrow and a folder today, and nothing here can judge it.
    NotAbsolute,
}

/// Length of a `C:` drive prefix at the head of `path`, or 0.
///
/// Duplicated from `commands::file_commands::drive_prefix_len`, together with
/// [`is_windows_style_path`] and [`normalize_host_path`] below. Those are
/// private to that module and it is not this branch's file to change; if the
/// two copies are ever merged, that one is the original and carries the wider
/// test coverage.
fn drive_prefix_len(path: &str) -> usize {
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        2
    } else {
        0
    }
}

/// Whether `path` is written in Windows form, and so whether `\` separates its
/// components. On Linux a backslash is an ordinary filename character, which is
/// why this is a question rather than an unconditional substitution.
///
/// Copy of `file_commands::is_windows_style_path` — see [`drive_prefix_len`].
fn is_windows_style_path(path: &str) -> bool {
    cfg!(windows) || path.starts_with("\\\\") || drive_prefix_len(path) > 0
}

/// `path` with its separators unified and any Win32 verbatim/device prefix
/// removed — the form every rule below is expressed against.
///
/// `\\?\C:\Windows` and `\\?\UNC\server\share` name the *same locations* as
/// `C:\Windows` and `\\server\share`; the prefix only turns off Win32 path
/// parsing. Stripping it is what stops four characters being a bypass — and it
/// has to run on our own output as well, because `std::fs::canonicalize` hands
/// back exactly that spelling on Windows.
///
/// Copy of `file_commands::normalize_host_path` — see [`drive_prefix_len`].
fn normalize_host_path(path: &str) -> String {
    let mut s = if is_windows_style_path(path) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    // Slicing by byte index is safe here only because a prefix matched
    // case-insensitively as ASCII is ASCII, so its end is a char boundary.
    for prefix in ["//?/unc/", "//./unc/"] {
        if s.len() >= prefix.len()
            && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
        {
            return format!("//{}", &s[prefix.len()..]);
        }
    }
    for prefix in ["//?/", "//./"] {
        if s.len() >= prefix.len()
            && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
        {
            s = s[prefix.len()..].to_string();
            break;
        }
    }
    s
}

/// A normalised absolute path split into the root it hangs off and the part
/// below it, or `None` when it names no location at all.
///
/// The three roots the desktop platforms have: `/`, a drive (`C:/`), and a UNC
/// share (`//server/share` — the share *is* the root; `//server` alone names a
/// machine and nothing on it).
fn split_host_root(norm: &str) -> Option<(&str, &str)> {
    if let Some(rest) = norm.strip_prefix("//") {
        let mut parts = rest.splitn(3, '/');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if server.is_empty() || share.is_empty() {
            // `//server`, `//server/`: no share, so nothing under it is named.
            return Some((norm, ""));
        }
        let root_len = 2 + server.len() + 1 + share.len();
        return Some((&norm[..root_len], &norm[root_len..]));
    }
    let drive = drive_prefix_len(norm);
    if drive > 0 {
        // `C:x` is drive-*relative* — it means "x under the current directory
        // on C:", which is a location only the process's own state decides.
        return match norm[drive..].strip_prefix('/') {
            Some(tail) => Some((&norm[..drive + 1], tail)),
            None if norm.len() == drive => Some((norm, "")),
            None => None,
        };
    }
    norm.strip_prefix('/').map(|tail| (&norm[..1], tail))
}

/// How many named components deep `tail` ends up, with `.` dropped and `..`
/// applied — clamped at the root, because `/..` is `/` and not an error.
fn depth_below_root(tail: &str) -> usize {
    let mut depth = 0usize;
    for segment in tail.split('/') {
        match segment {
            "" | "." => {}
            ".." => depth = depth.saturating_sub(1),
            _ => depth += 1,
        }
    }
    depth
}

/// Whether a host path can be handed to Docker as a bind-mount source, and if
/// not, why.
///
/// ## Resolved, not spelled
///
/// This used to be `is_filesystem_root`, and it was purely lexical: trim the
/// trailing separators, say yes to what was left over only if it was empty or a
/// bare `C:`. Nothing in this file called `canonicalize`, so `/..`, `/./`,
/// `/home/..`, `/etc/../` and `C:\..` all sailed through and were passed
/// verbatim to `docker::create_container`, which builds a
/// `Mount { source, read_only: Some(false) }` out of them. Verified against the
/// daemon: `-v /..:/mnt/probe` mounts the host root. That is the whole host
/// filesystem, read-write, in a container whose agent has passwordless sudo —
/// the same escalation `check_mount_name_stays_under_workspace` exists to
/// close, reached through the host-path half of the mount instead of the
/// mount-name half.
///
/// So the answer comes from the OS where the OS can give one: `canonicalize`
/// applies `..`, follows every symlink in the path, and on Windows returns the
/// long name for an 8.3 alias and the verbatim spelling of a UNC share — all
/// things a string comparison cannot see.
///
/// ## When the path cannot be resolved
///
/// `canonicalize` fails on a path that does not exist *here*, which is an
/// ordinary state rather than an attack: `projects.json` syncs between machines
/// and names `C:\Users\jo\code` on a box that has never had a `C:`, and a
/// folder can be created after the project is. Refusing outright would make
/// every such project unsavable, which is the exact failure
/// [`validate_project_paths_update`] exists to avoid — so an unresolvable path
/// falls back to the lexical answer, with `.` and `..` collapsed by
/// [`depth_below_root`] rather than ignored.
///
/// That is a weaker guarantee, not a wrong one, and the gap is bounded: what
/// resolution adds over the lexical rule is symlinks and 8.3 aliases, and both
/// of those are properties of a path that *exists* — precisely the case where
/// `canonicalize` answers. What is left is a path that does not exist at save
/// time and is a symlink to the root by the time the container starts, i.e. the
/// user doing it to themselves after being asked.
///
/// Blocking on the filesystem here is deliberate: this runs on a save, once per
/// row, and is a single `realpath` walk.
fn classify_mount_source(host_path: &str) -> Option<UnmountableHostPath> {
    let raw = host_path.trim();
    if raw.is_empty() {
        // Emptiness is somebody else's error message — see
        // `validate_one_path`, which names the mount it belongs to.
        return None;
    }

    // Nothing but separators, in either spelling: `/`, `//`, `\`, `\\`. Taken
    // first because a lone `\` is a *relative* name on Linux, and reporting a
    // Windows root as "not a full path" would be answering a question the user
    // did not ask.
    if raw.chars().all(|c| c == '/' || c == '\\') {
        return Some(UnmountableHostPath::FilesystemRoot {
            resolved: raw.to_string(),
        });
    }

    // Absoluteness is judged on what the user typed, **before** resolution.
    //
    // `canonicalize` resolves a relative path against Triple-C's own working
    // directory, so it hands back an absolute path and the `NotAbsolute` branch
    // below never fires — it was reachable only when canonicalize *failed*,
    // i.e. only for relative paths that happened not to exist. That made the
    // verdict depend on where the app was launched from: `.` and `..` were
    // accepted from the repo, refused from `/`. The daemon then refuses the
    // mount outright (`invalid mount path: '..' mount path must be absolute`),
    // so the project saved cleanly and could never start again — the bricking
    // mode `project_path_mounts`'s filter exists to prevent, reached through
    // the host-path half of the row instead of the mount-name half.
    if split_host_root(&normalize_host_path(raw)).is_none() {
        return Some(UnmountableHostPath::NotAbsolute);
    }

    let canonical = std::fs::canonicalize(raw)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let judged = canonical.as_deref().unwrap_or(raw);
    let norm = normalize_host_path(judged);

    let Some((root, tail)) = split_host_root(&norm) else {
        return Some(UnmountableHostPath::NotAbsolute);
    };
    if depth_below_root(tail) == 0 {
        return Some(UnmountableHostPath::FilesystemRoot {
            resolved: root.to_string(),
        });
    }
    None
}

/// The refusal for a host path that lands on a filesystem root, naming the
/// resolved location as well as what was typed when those differ. `/..` reads
/// as a folder; `/..` *is* `/`, and a message that only quoted it back would
/// leave the user with nothing to act on.
fn filesystem_root_message(typed: &str, resolved: &str, use_for: &str) -> String {
    let where_it_lands = if typed.trim() == resolved {
        format!("'{}' is a filesystem root", typed)
    } else {
        format!("'{}' resolves to '{}', which is a filesystem root", typed, resolved)
    };
    format!(
        "{}, so {} would mount the whole drive into the container. Choose the folder itself.",
        where_it_lands, use_for
    )
}

#[tauri::command]
pub async fn list_projects(state: State<'_, AppState>) -> Result<Vec<Project>, String> {
    Ok(state.projects_store.list())
}

#[tauri::command]
pub async fn add_project(
    name: String,
    paths: Vec<ProjectPath>,
    host_id: Option<String>,
    aws_placement: Option<AwsPlacement>,
    aws: Option<AwsWorkspaceConfig>,
    state: State<'_, AppState>,
) -> Result<Project, String> {
    let settings = state.settings_store.get();
    let project = new_project(name, paths, host_id, aws_placement, aws, &settings.hosts)?;
    validate_gateway_sidecar_update(&Project::new(String::new(), Vec::new()), &project, &settings.gateway)?;
    // Nothing can have been blanked on a project that did not exist a line ago.
    store_secrets_for_project(&project, &[])?;
    state.projects_store.add(project)
}

/// The project `add_project` creates. A local project needs a folder; an
/// AWS project (all three host fields) clones repositories instead and
/// takes no folders. The host fields are checked as a save would check them.
fn new_project(
    name: String,
    paths: Vec<ProjectPath>,
    host_id: Option<String>,
    aws_placement: Option<AwsPlacement>,
    aws: Option<AwsWorkspaceConfig>,
    hosts: &[crate::models::HostConnection],
) -> Result<Project, String> {
    let on_host = host_id.is_some() || aws_placement.is_some() || aws.is_some();
    if on_host {
        if paths.iter().any(|p| !p.host_path.is_empty() || !p.mount_name.is_empty()) {
            return Err("A project on AWS clones repositories; it can't mount folders from this machine.".into());
        }
        let blank = Project::new(name.clone(), Vec::new());
        let mut project = Project::new(name, Vec::new());
        project.host_id = host_id;
        project.aws_placement = aws_placement;
        // Runtime handles belong to the start path, never to the caller.
        project.aws = aws.map(|a| AwsWorkspaceConfig {
            task_arn: None,
            access_point_id: None,
            task_definition_arn: None,
            ..a
        });
        validate_aws_update(&blank, &project, hosts)?;
        return Ok(project);
    }
    // A new project needs a folder; the blank row `validate_project_paths`
    // tolerates is the Config tab's placeholder on an *existing* one.
    if paths.is_empty()
        || paths
            .iter()
            .all(|p| p.host_path.is_empty() && p.mount_name.is_empty())
    {
        return Err("At least one folder path is required.".to_string());
    }
    validate_project_paths(&paths)?;
    Ok(Project::new(name, paths))
}

#[tauri::command]
pub async fn remove_project(
    project_id: String,
    discard_data: Option<bool>,
    forget_aws_resources: Option<bool>,
    state: State<'_, AppState>,
) -> Result<ProjectRemovalReport, String> {
    // **H-2: the only writer of these three categories that held nothing.**
    // This purges migration artifacts, removes `triple-c-snapshot-{id}` and
    // both named volumes — and a compaction resolves that same tag when its
    // build starts and commits back over it minutes later. Compact a project,
    // then remove it from the sidebar, and `restore_image_config` commits a
    // flat image back onto `triple-c-snapshot-{id}:latest` for a project that
    // no longer exists: not dangling, not a `:pre-migration-*` tag, and not
    // reachable by the per-project scan, so no reclaim path can ever see it
    // again. Taken for the whole removal, like every other writer.
    //
    // Refusing is safe for the UI: `useProjects.remove` only drops the sidebar
    // row *after* the command resolves, and `ProjectHome` turns the rejection
    // into a toast, so the row stays and the message names what is running.
    let _guard =
        crate::project_lock::try_acquire(&project_id, crate::project_lock::ProjectOp::Destroy)?;

    // An AWS project's task and resources go first, and a failure keeps the
    // project: its record is the only handle on a billed task and its
    // secret. Its EFS access points go only when asked (the files stay on the
    // user's own file system until offboarding).
    if let Some(project) = state.projects_store.get(&project_id).filter(|p| p.is_aws()) {
        let settings = state.settings_store.get();
        if let Some(target) = ContainerTarget::for_project(&project) {
            state.exec_manager.close_sessions_for_container(target.id()).await;
        }
        crate::storage::terminal_store::clear(&project_id);
        let connection_exists = project
            .host_id
            .as_deref()
            .is_some_and(|id| settings.hosts.iter().any(|h| h.id == id));
        if connection_exists {
            ProjectHost::for_project(&project)
                .remove_aws_resources(&project, &settings, discard_data.unwrap_or(false))
                .await?;
        } else {
            missing_connection_removal(forget_aws_resources.unwrap_or(false))?;
            log::warn!(
                "Project {}: removed without its AWS connection; its task, secret and data (if \
                 any) are left in AWS, as the user confirmed",
                project_id
            );
            crate::host::tunnels::close(&project_id).await;
        }
    }

    // Release any host loopback ports the auth bridge holds for this project
    // before the container (and the project record) go away.
    state.auth_bridge.stop(&project_id).await;

    // A migration record outliving its project leaks a state file, a staged
    // payload tar that can run to several GB, and a `:pre-migration-<ts>` tag
    // holding an entire snapshot image that nothing will ever reference again.
    crate::commands::migration_commands::purge_migration_artifacts(&project_id).await;

    // A project's notes are the one piece of its state that is purely the
    // user's prose, so removal takes them with it rather than leaving an
    // orphan file keyed by an id nothing will ever look up again. Logged and
    // not propagated: an orphaned notes file is harmless, and a project that
    // cannot be removed is not.
    if let Err(e) = crate::storage::notes_store::clear(&project_id) {
        log::warn!("Could not remove notes for project {}: {}", project_id, e);
    }

    // A copy to Triple-C Web that is under way has whole conversations of the
    // project in its bundles, which must not outlive it.
    state.web_copies.remove(&project_id).await;
    if let Err(e) = crate::move_to_web::clear(&project_id) {
        log::warn!("Could not remove an unfinished copy of project {}: {}", project_id, e);
    }

    // Stop and remove container if it exists. Everything named in `report`
    // below is what will be unreachable the moment this function drops the
    // project record — see [`ProjectRemovalReport`] and
    // `storage::pending_cleanup`, which is what makes it reachable anyway.
    let mut report = ProjectRemovalReport::default();
    let existing_project = state.projects_store.get(&project_id);

    if let Some(ref project) = existing_project {
        // Resolved via `find_existing_container` unconditionally rather than
        // trusting `project.container_id` — that field can be *stale*, not
        // just absent: `start_project_container_locked`'s recreate path
        // removes the old container, creates a new one, and does not persist
        // the new id until after `start_container` succeeds, so a start
        // failure in between (a missing `/dev/net/tun`, an image that exits
        // immediately) leaves the stored id pointing at a container that no
        // longer exists while a live one sits under the same deterministic
        // name. Removing by a stale id then 404s — success as far as Docker
        // is concerned — while the real container survives to block every
        // subsequent volume removal with a 409, with nothing in the report
        // ever naming it. `find_existing_container` is what every other
        // destroyer of a project's container already resolves through
        // (`start_project_container`, migration's recreate paths) for this
        // exact reason.
        //
        // A `Docker unreachable` error here is treated as "assume a
        // container is still there" rather than "assume none is", matching
        // `remove_volumes_by_name`'s fail-closed handling of the same
        // situation — the alternative silently drops the one resource most
        // likely to block everything else if it does exist.
        //
        // Exec sessions are closed for `project.container_id` unconditionally,
        // before the lookup above and regardless of whether it succeeds —
        // that is host-side state with no Docker dependency, so it must not
        // wait on a daemon that might not answer. Resolving through
        // `find_existing_container` instead of using it directly would leave
        // these open in exactly the two cases this whole change exists to
        // handle: Docker unreachable (no id resolved, no way to ever close
        // them again once the project record is gone) and the stale-id race
        // (sessions were opened against the container that actually exists,
        // which is what gets resolved below, not the stored id).
        if let Some(ref stored_id) = project.container_id {
            state.exec_manager.close_sessions_for_container(stored_id).await;
        }
        let host = ProjectHost::for_project(project);
        let container_ref = match host.find_current(project).await {
            Ok(found) => found,
            Err(e) => {
                log::warn!(
                    "Could not check for an existing container for project {}: {}",
                    project_id, e
                );
                report.container = Some(project.container_name());
                None
            }
        };
        if let Some(ref container) = container_ref {
            if project.container_id.as_deref() != Some(container.id()) {
                state.exec_manager.close_sessions_for_container(container.id()).await;
            }
            if let Err(e) = host.remove(container).await {
                log::warn!(
                    "Failed to remove container {} for project {}: {}",
                    container.id(), project_id, e
                );
                // Recorded by name, not id: the name is the stable handle a
                // later retry can still resolve (Docker's remove-container
                // call accepts either), and it is what `container_ref` above
                // falls back to finding in the first place.
                report.container = Some(project.container_name());
            }
        }

        // Legacy MCP cleanup (pre-MCP-removal installs): drop any leftover MCP
        // containers first, then the per-project network they were attached to.
        host.remove_legacy_leftovers(project).await;

        // Clean up the snapshot image + volumes
        let left = host.discard_project_state(project).await;
        report.image = left.image;
        report.volumes = left.volumes;
    }

    // Clean up keychain secrets for this project
    if let Err(e) = secure::delete_project_secrets(&project_id) {
        log::warn!("Failed to delete keychain secrets for project {}: {}", project_id, e);
    }

    if !report.is_clean() {
        let record = crate::storage::pending_cleanup::PendingCleanup {
            project_id: project_id.clone(),
            project_name: existing_project.map(|p| p.name).unwrap_or_default(),
            container_id: report.container.clone(),
            image: report.image.clone(),
            volumes: report.volumes.clone(),
            recorded_at: chrono::Utc::now().to_rfc3339(),
        };
        match crate::storage::pending_cleanup::save(&record) {
            Ok(()) => {
                report.retry_scheduled = true;
                log::warn!(
                    "Project {} removed; could not confirm these Docker resources were removed: \
                     {:?} — recorded for automatic retry on next launch",
                    project_id, report
                );
            }
            Err(e) => {
                report.retry_scheduled = false;
                log::error!(
                    "Project {} removed; could not confirm these Docker resources were removed \
                     ({:?}), and the pending-cleanup record could not be written ({}) — nothing \
                     will retry removing them",
                    project_id, report, e
                );
            }
        }
    }

    // The pending-cleanup record above must not outlive the project record it
    // describes: if the store's own write fails (full disk, permissions) the
    // project is still on disk and will reload on the next launch, but the
    // record would tell startup housekeeping to delete its container and
    // volumes out from under it. Roll the record back rather than leaving
    // that mismatch for the retry to discover the hard way.
    //
    // This is a second, narrower line of defence, not the only one — a crash
    // between the `save` above and the `remove` below leaves exactly the same
    // mismatch with no error for either side to catch, which is why
    // `retry_pending_cleanup_logged` also refuses to act on a record whose
    // project is still listed in `projects.json`. Belt and suspenders: a
    // caught failure here is handled immediately rather than waiting for the
    // next launch to notice.
    if let Err(e) = state.projects_store.remove(&project_id) {
        if !report.is_clean() {
            if let Err(clear_err) = crate::storage::pending_cleanup::clear(&project_id) {
                log::error!(
                    "Project {} was not removed ({}), and its pending-cleanup record could not \
                     be rolled back either ({}) — it will name this still-live project until \
                     startup housekeeping's own guard clears it",
                    project_id, e, clear_err
                );
            }
        }
        return Err(e);
    }
    Ok(report)
}

/// Retry every pending-cleanup record left behind by a [`remove_project`]
/// that could not finish. Run once at startup alongside the other reapers
/// (see `lib.rs`'s "Startup disk housekeeping" block) — never on a timer and
/// never blocking anything, since a locked volume or an in-use image can sit
/// unresolved for an arbitrary amount of time and the daemon may not even be
/// up yet.
///
/// Not a `#[tauri::command]`: nothing in the UI surfaces this list yet
/// (deliberately — see `SnapshotSweepReport`'s doc comment for the same
/// reasoning), so there is no IPC contract to keep. A record that still has
/// leftovers after this is written back so the next run does not lose track
/// of what changed; one that is now empty is deleted.
///
/// Takes the `ProjectsStore` so it can refuse to touch a project that is
/// still live: `remove_project` writes a pending-cleanup record durably
/// (fsync'd) *before* it asks the store to drop the project, and that
/// store write is a plain `fs::write` with no fsync of its own. A crash or
/// power loss in the gap between the two — or the store write failing
/// outright, on top of the round-2 fix that only rolls the record back when
/// that failure is caught in-process — can leave a record on disk pointing
/// at a project `projects.json` still lists. Without this check, the very
/// first retry after such a crash deletes that project's container,
/// snapshot image and *both volumes, including the one holding the OAuth
/// credential and every session transcript*, out from under a project the
/// user still sees in the sidebar. A record whose project still exists is
/// therefore always stale — cleared without touching Docker, not retried.
pub async fn retry_pending_cleanup_logged(projects_store: &crate::storage::projects_store::ProjectsStore) {
    let records = crate::storage::pending_cleanup::list();
    if records.is_empty() {
        return;
    }

    let mut cleaned = 0usize;
    let mut still_pending = 0usize;

    for mut record in records {
        if projects_store.get(&record.project_id).is_some() {
            log::warn!(
                "Pending cleanup record for project {} ({}) names a project that still exists — \
                 clearing the record without touching Docker rather than risk deleting a live \
                 project's resources",
                record.project_id, record.project_name
            );
            if let Err(e) = crate::storage::pending_cleanup::clear(&record.project_id) {
                log::error!(
                    "Could not clear the stale pending-cleanup record for still-live project {} \
                     ({}): {}",
                    record.project_id, record.project_name, e
                );
            }
            continue;
        }

        if let Some(container_id) = record.container_id.take() {
            match docker::remove_container(&container_id).await {
                Ok(()) => {}
                Err(e) => {
                    log::warn!(
                        "Pending cleanup: still could not remove container {} for project {} \
                         ({}): {}",
                        container_id, record.project_id, record.project_name, e
                    );
                    record.container_id = Some(container_id);
                }
            }
        }

        if let Some(image) = record.image.take() {
            match docker::remove_image_by_name(&image).await {
                Ok(()) => {}
                Err(e) => {
                    log::warn!(
                        "Pending cleanup: still could not remove image {} for project {} ({}): {}",
                        image, record.project_id, record.project_name, e
                    );
                    record.image = Some(image);
                }
            }
        }

        if !record.volumes.is_empty() {
            record.volumes = docker::remove_volumes_by_name(&record.volumes).await;
        }

        if record.is_empty() {
            if let Err(e) = crate::storage::pending_cleanup::clear(&record.project_id) {
                log::warn!(
                    "Pending cleanup for project {} ({}) finished but the record could not be \
                     deleted: {}",
                    record.project_id, record.project_name, e
                );
            }
            cleaned += 1;
        } else {
            still_pending += 1;
            // `recorded_at` is otherwise write-only — nothing read it back,
            // which is exactly the shape `storage::migration_store` calls out
            // as a bug in its own history ("nothing ever removed them"). A
            // record that has failed every retry for a week is no longer
            // routine: escalate the log level so it is not indistinguishable
            // from one seen for the first time.
            match pending_cleanup_is_stale(&record.recorded_at, chrono::Utc::now()) {
                Some(true) => {
                    log::error!(
                        "Pending cleanup for project {} ({}) has not succeeded in over {} \
                         days: {:?} — this may need a manual `docker volume rm` / \
                         `docker rmi` / `docker rm`",
                        record.project_id, record.project_name, PENDING_CLEANUP_STALE_AFTER_DAYS, record
                    );
                }
                Some(false) => {}
                // Silent otherwise would mean a record with a corrupted
                // timestamp never escalates and nothing says why.
                None => log::debug!(
                    "Pending cleanup record for project {} ({}) has an unreadable recorded_at \
                     ({:?}) — its age cannot be tracked",
                    record.project_id, record.project_name, record.recorded_at
                ),
            }
            if let Err(e) = crate::storage::pending_cleanup::save(&record) {
                log::warn!(
                    "Could not update pending cleanup record for project {} ({}): {}",
                    record.project_id, record.project_name, e
                );
            }
        }
    }

    log::info!(
        "Pending cleanup retry: {} project(s) fully cleaned up, {} still have leftovers",
        cleaned, still_pending
    );
}

/// After this many days of a pending-cleanup record failing every retry,
/// `retry_pending_cleanup_logged` escalates its log line from `warn` to
/// `error` — see the comment at its call site.
const PENDING_CLEANUP_STALE_AFTER_DAYS: i64 = 7;

/// Whether a pending-cleanup record's `recorded_at` is older than
/// [`PENDING_CLEANUP_STALE_AFTER_DAYS`], measured against `now`. `None` means
/// the timestamp could not be parsed at all — a corrupted or (hypothetically)
/// hand-edited record — which callers must not silently treat as "not stale"
/// without saying why. `now` is a parameter rather than read internally so
/// this is testable without a live clock.
fn pending_cleanup_is_stale(recorded_at: &str, now: chrono::DateTime<chrono::Utc>) -> Option<bool> {
    let recorded = chrono::DateTime::parse_from_rfc3339(recorded_at)
        .ok()?
        .with_timezone(&chrono::Utc);
    Some(now.signed_duration_since(recorded) > chrono::Duration::days(PENDING_CLEANUP_STALE_AFTER_DAYS))
}

#[tauri::command]
pub async fn update_project(
    project: serde_json::Value,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Project, String> {
    // Taken as raw JSON, then deserialised, for one reason: a secret field that
    // arrived as `null` is a credential the user cleared, and a secret field
    // that did not arrive at all belongs to whichever editor is not saving
    // right now. `Option<String>` cannot tell those apart — see
    // [`explicitly_cleared_secrets`].
    let explicitly_cleared = explicitly_cleared_secrets(&project);
    let mut project: Project = serde_json::from_value(project)
        .map_err(|e| format!("Could not read the project being saved: {}", e))?;

    // Fields this command does not get to write, whoever is calling it.
    //
    // `container_id` is the one that matters: it is the handle the whole file
    // command surface resolves against, `list_sibling_containers` used to hand the
    // webview the ids of every other container on the daemon, and a project
    // save is not the place a container is adopted. It is assigned by
    // `start_project_container` through `projects_store::set_container_id` and
    // read back here. `status` has its own setter (`update_status`) for the
    // same reason, and neither `id` nor `created_at` is a thing a save can
    // mean to change.
    //
    // The privileged *toggles* — `allow_docker_access`, `vpn_support_enabled`,
    // `sandbox_mode_enabled`, `permission_mode` — are deliberately not in this
    // list: they are what the Config tab's own switches write, through this
    // command, and there is nothing here that can tell that call apart from
    // any other. Their boundary is the webview, not this function.
    let stored = state
        .projects_store
        .get(&project.id)
        .ok_or_else(|| format!("Project {} not found", project.id))?;

    // **This takes a whole `Project` over IPC and used to store it verbatim.**
    // `add_project` validated its folder list and this did not, so every check
    // there was one edit away from being bypassed — and the Config tab's mount
    // name is a free-text field on an existing project, saved on blur, calling
    // exactly this command. See [`validate_project_paths`] for what a mount
    // name of `../tmp/claude-x` does to the user's files.
    //
    // Validated against what is *stored*, not in isolation: a rule this command
    // never enforced can be violated by data already on disk, and a project
    // that cannot be saved at all is a Config tab that cannot be used at all.
    // See [`validate_project_paths_update`].
    validate_project_paths_update(&stored.paths, &project.paths)?;
    validate_mounted_host_path(
        "the SSH key folder",
        stored.ssh_key_path.as_deref(),
        project.ssh_key_path.as_deref(),
    )?;
    validate_mounted_host_path(
        "the CA certificate path",
        stored.ca_cert_path.as_deref(),
        project.ca_cert_path.as_deref(),
    )?;

    // Custom env var names had no charset check anywhere, so a key like
    // `BASH_FUNC_stat%%` reached the container environment verbatim. Same
    // grandfathering as the folder list, for the same reason — see
    // [`crate::models::validate_env_vars_update`].
    crate::models::validate_env_vars_update(&stored.custom_env_vars, &project.custom_env_vars)?;
    docker::limits::validate_update(&stored, &project)?;

    {
        let settings = state.settings_store.get();
        validate_aws_update(&stored, &project, &settings.hosts)?;
        validate_gateway_sidecar_update(&stored, &project, &settings.gateway)?;
    }

    restore_store_owned_fields(&mut project, &stored);
    project.updated_at = chrono::Utc::now().to_rfc3339();

    store_secrets_for_project(&project, &explicitly_cleared)?;

    // Nothing reconciles the *running* auth bridge here any more, and there is
    // nothing left for such a step to do. This command can no longer change
    // `auth_bridge_enabled` at all (see [`restore_store_owned_fields`]), so a
    // reconcile could only ever re-assert what was already true. The paths that
    // do change it each own their own side effect: `set_auth_bridge_enabled`
    // starts or stops the bridge itself, [`start_project_container`] arms it
    // when the container comes up, and `reconcile_project_statuses` re-arms it
    // for every already-running container at launch. The version of this that
    // re-asserted on every save is what turned a stale flag in a payload into a
    // restarted bridge.
    //
    // The restore above served the validation; it is redone under the store's
    // lock against the record as it is *now*, so a marketplace install, a
    // status change or a container id landing since `stored` was read is kept
    // rather than written over.
    let mappings_changed = stored.port_mappings != project.port_mappings;
    let left_aws = stored.is_aws() && !project.is_aws();
    let saved = state
        .projects_store
        .update_restoring(project, restore_store_owned_fields)?;

    // AWS (Q6): a connected workspace's forwards follow the saved mappings
    // now — there is no container to recreate. Nothing when not connected.
    if left_aws {
        // Moved to Docker: its workspace terminals went with the task.
        crate::storage::terminal_store::clear(&saved.id);
    }
    if saved.is_aws() && mappings_changed {
        let warn = ports_warner(&app_handle, &saved.id, &saved.name);
        if let Some(detail) = crate::host::port_forwards::open_for_project(&state.projects_store, &saved.id, Some(warn)).await {
            emit_ports_warning(&app_handle, &saved.id, &saved.name, &detail);
        }
    }
    Ok(saved)
}

/// Restore onto `project` the fields whose value belongs to the store rather
/// than to whoever is saving the project. See the comment above `stored` in
/// [`update_project`] for `container_id`, `status` and `created_at`.
///
/// **Both feature flags are in here, for one reason that covers them equally:
/// neither ever arrives through this command as an edit.** Each has a
/// dedicated setter — [`crate::browser_view::commands::set_browser_view_enabled`]
/// and [`crate::commands::auth_bridge_commands::set_auth_bridge_enabled`] —
/// and that setter is the only control the UI offers for it. Neither is wired
/// into the Config tab's `save`: the browser view's toggle lives in the Browser
/// tab, and `AuthBridgeRow`'s switch calls `set_auth_bridge_enabled` directly
/// even though it is rendered *in* the Config tab, because that tab's editors
/// are disabled while the container runs and the bridge is precisely the thing
/// a user needs to flip while a login is hanging.
///
/// So the flags in an incoming payload are never a choice — they are whatever
/// the frontend was told when it loaded the project, and the setters do not
/// write their new value back into frontend app state. Every unrelated save
/// (a renamed session, an env var, a mount name) carries that snapshot back.
/// Taking it would silently undo a toggle made since.
///
/// This restored only `browser_view_enabled` before, on the stated belief that
/// the Config tab edited `auth_bridge_enabled` through this save. It does not.
/// The consequence was specific: a user turns the bridge off — having been told
/// a bridged port is unauthenticated and reachable by any local process — then
/// closes a renamed terminal tab, and the stale `true` in that save re-persisted
/// and restarted the bridge.
fn restore_store_owned_fields(project: &mut Project, stored: &Project) {
    project.container_id = stored.container_id.clone();
    project.status = stored.status.clone();
    project.browser_view_enabled = stored.browser_view_enabled;
    project.auth_bridge_enabled = stored.auth_bridge_enabled;
    project.created_at = stored.created_at.clone();
    // Owned by the marketplace commands; a Config-tab save carries a stale copy.
    project.marketplace_installs = stored.marketplace_installs.clone();
    project.marketplace_disabled = stored.marketplace_disabled.clone();
    // Runtime handles of an AWS task belong to the start/stop path.
    if let Some(aws) = project.aws.as_mut() {
        let s = stored.aws.as_ref();
        aws.task_arn = s.and_then(|a| a.task_arn.clone());
        aws.access_point_id = s.and_then(|a| a.access_point_id.clone());
        aws.task_definition_arn = s.and_then(|a| a.task_definition_arn.clone());
        aws.workspace_access_point_id = s.and_then(|a| a.workspace_access_point_id.clone());
    }
}

/// The LLM gateway sidecar (Q7) needs the OpenAI-compatible backend and a
/// model in Settings → Model Gateway. A save is refused when the sidecar is
/// on without that backend, or is being turned on with no gateway model; a
/// project that already runs it still saves after the models were removed
/// from Settings (its start says what is missing).
fn validate_gateway_sidecar_update(
    stored: &Project,
    project: &Project,
    gateway: &crate::models::gateway_settings::GatewaySettings,
) -> Result<(), String> {
    let Some(problem) = crate::aws::workspace::gateway_sidecar_problem(project, gateway) else {
        return Ok(());
    };
    // Not on EC2 at all (bridge networking): refused whatever was stored.
    if problem == crate::aws::workspace::EC2_NO_SIDECAR {
        return Err(problem);
    }
    let was_on = stored.aws.as_ref().is_some_and(|a| a.gateway_sidecar);
    if was_on && project.backend == crate::models::project::Backend::OpenAiCompatible {
        return Ok(());
    }
    Err(problem)
}

/// Checks an incoming save's host placement against what is stored and the
/// configured connections.
fn validate_aws_update(
    stored: &Project,
    project: &Project,
    hosts: &[crate::models::HostConnection],
) -> Result<(), String> {
    match (&project.host_id, &project.aws_placement, &project.aws) {
        (None, None, None) => {}
        (Some(id), Some(place), Some(cfg)) => {
            if !hosts.iter().any(|h| &h.id == id) {
                return Err(format!("Host connection \"{}\" does not exist", id.escape_debug()));
            }
            crate::models::validate_region(&place.region)?;
            crate::aws::tofu_modules::validate_environment_name(&place.environment)?;
            crate::models::validate_aws_workspace(cfg)?;
            // Docker access and VPN need the user's own instance (E6, E7).
            if cfg.launch_type != crate::models::LaunchType::Ec2 {
                if project.allow_docker_access {
                    return Err("Docker access on AWS needs the EC2 launch type; turn it off first".into());
                }
                if project.vpn_support_enabled {
                    return Err("VPN support on AWS needs the EC2 launch type; turn it off first".into());
                }
            }
            // Q6: forwarded over loopback, TCP only, never a reserved port
            // (rows the save adds or edits; everything when newly on AWS).
            crate::host::port_forwards::validate_aws_port_mappings_update(
                stored.aws.as_ref().map(|a| (stored.port_mappings.as_slice(), a.gateway_sidecar)),
                &project.port_mappings,
                cfg.gateway_sidecar,
            )?;
        }
        _ => {
            return Err(
                "A host project needs a host, a placement and a workspace configuration together"
                    .into(),
            )
        }
    }
    let moved = stored.host_id != project.host_id || stored.aws_placement != project.aws_placement;
    if moved && stored.status != ProjectStatus::Stopped {
        return Err("Stop the project before changing its host or placement".into());
    }
    // The task, access point and task definition live in the stored
    // connection's account and region; moving the project would orphan them.
    if moved
        && stored.aws.as_ref().is_some_and(|a| {
            a.task_arn.is_some()
                || a.access_point_id.is_some()
                || a.workspace_access_point_id.is_some()
                || a.task_definition_arn.is_some()
        })
    {
        return Err(
            "This project still has AWS resources (a task, its saved files' access point or task \
             definitions) where it runs now; remove the workspace's AWS resources first — \
             including the access point (\"Also remove the workspace's file-system access \
             point\"), which stays when the saved files are kept"
                .into(),
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn start_project_container(
    project_id: String,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Project, String> {
    // **Acquired, not polled.** A migration removes the container and creates
    // its replacement moments later. Starting in that window finds no
    // container, creates a second one under the same name, and the migration's
    // own create then fails on the name conflict — which sends it into an
    // auto-rollback that also cannot create. This used to be a one-shot
    // `is_migrating` read, which covered that case and no other: a start also
    // commits `triple-c-snapshot-{id}:latest`, so it races a *compaction*
    // committing the same tag with nothing between them. The claim is held for
    // the whole start rather than checked at its door.
    //
    // The UI already refuses (`canMigrate` gates on the container being stopped
    // and no run being in flight); this is the same gate on the side that
    // actually owns the invariant.
    let _guard =
        crate::project_lock::try_acquire(&project_id, crate::project_lock::ProjectOp::Recreate)?;
    start_project_container_locked(project_id, app_handle, state).await
}

/// The body of [`start_project_container`], with **no claim of its own**.
///
/// Split out for exactly one caller: [`rebuild_project_container`] already
/// holds the project under [`crate::project_lock::ProjectOp::Reset`] for its
/// whole run, and a Reset that then went through the public command would be
/// refused by its own guard. Every other path must go through the command.
async fn start_project_container_locked(
    project_id: String,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Project, String> {
    let mut project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;

    // Populate secret fields from the OS keychain so they are available
    // in memory when building environment variables for the container.
    load_secrets_for_project(&mut project);

    // Load settings: backend validation below, and the host's start (image
    // resolution, global AWS, …).
    let settings = state.settings_store.get();

    // Validate backend requirements
    if project.backend == Backend::Bedrock {
        let bedrock = project.bedrock_config.as_ref()
            .ok_or_else(|| "Bedrock backend selected but no Bedrock configuration found.".to_string())?;
        // Region can come from per-project or global
        if bedrock.aws_region.is_empty() && settings.global_aws.aws_region.is_none() {
            return Err("AWS region is required for Bedrock backend. Set it per-project or in global AWS settings.".to_string());
        }
    }

    if project.backend == Backend::Ollama {
        let ollama = project.ollama_config.as_ref()
            .ok_or_else(|| "Ollama backend selected but no Ollama configuration found.".to_string())?;
        if ollama.base_url.is_empty()
            && settings.global_ollama.base_url.as_deref().map(str::trim).unwrap_or("").is_empty()
        {
            return Err("Ollama base URL is required. Set it per-project or in global Ollama settings.".to_string());
        }
        // Per-project URL, falling back to the global default — the same
        // resolution `workspace_env` uses for ANTHROPIC_BASE_URL.
        let effective_url = Some(ollama.base_url.trim())
            .filter(|u| !u.is_empty())
            .or_else(|| settings.global_ollama.base_url.as_deref().map(str::trim))
            .unwrap_or("");
        if crate::models::is_ollama_cloud_url(effective_url)
            && ollama.api_key.as_deref().map(str::trim).unwrap_or("").is_empty()
        {
            return Err("Ollama Cloud needs an API key. Create one at https://ollama.com/settings/keys and paste it into the project's Config → Model → API key.".to_string());
        }
    }

    if project.backend == Backend::LlamaCpp {
        let cfg = project.llamacpp_config.as_ref()
            .ok_or_else(|| "llama.cpp backend selected but no llama.cpp configuration found.".to_string())?;
        if cfg.base_url.trim().is_empty()
            && settings.global_llamacpp.base_url.as_deref().map(str::trim).unwrap_or("").is_empty()
        {
            return Err("llama.cpp base URL is required. Set it per-project or in global llama.cpp settings.".to_string());
        }
    }

    if project.backend == Backend::OpenAiCompatible {
        let oai_config = project.openai_compatible_config.as_ref()
            .ok_or_else(|| "OpenAI Compatible backend selected but no configuration found.".to_string())?;
        if oai_config.base_url.is_empty()
            && settings.global_openai_compatible.base_url.as_deref().map(str::trim).unwrap_or("").is_empty()
        {
            return Err("OpenAI Compatible base URL is required. Set it per-project or in global settings.".to_string());
        }
    }

    // Update status to starting
    state.projects_store.update_status(&project_id, ProjectStatus::Starting)?;

    // Pre-validate AWS SSO session on the host for Bedrock Profile projects.
    // If the session is expired, trigger `aws sso login` before starting the container
    // so the entrypoint copies already-fresh credentials from the host mount.
    if project.backend == Backend::Bedrock {
        if let Some(ref bedrock) = project.bedrock_config {
            if bedrock.auth_method == BedrockAuthMethod::Profile {
                let profile = aws_commands::resolve_profile_for_project(
                    &project,
                    settings.global_aws.aws_profile.as_deref(),
                );

                emit_progress(&app_handle, &project_id, "Validating AWS session...");

                let session_valid = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    aws_commands::check_sso_session(&profile),
                )
                .await;

                match session_valid {
                    Ok(Ok(true)) => {
                        emit_progress(&app_handle, &project_id, "AWS session valid.");
                    }
                    Ok(Ok(false)) => {
                        // Session expired — check if this is an SSO profile
                        if aws_commands::is_sso_profile(&profile).await.unwrap_or(false) {
                            emit_progress(
                                &app_handle,
                                &project_id,
                                "AWS session expired. Starting SSO login (check your browser)...",
                            );
                            match aws_commands::run_sso_login(&profile).await {
                                Ok(()) => {
                                    emit_progress(
                                        &app_handle,
                                        &project_id,
                                        "SSO login successful.",
                                    );
                                }
                                Err(e) => {
                                    log::warn!(
                                        "SSO login failed for profile '{}': {} — continuing anyway",
                                        profile,
                                        e
                                    );
                                    emit_progress(
                                        &app_handle,
                                        &project_id,
                                        "SSO login failed or cancelled. Continuing...",
                                    );
                                }
                            }
                        } else {
                            log::warn!(
                                "AWS session invalid for profile '{}' (not SSO). Continuing...",
                                profile
                            );
                        }
                    }
                    Ok(Err(e)) => {
                        log::warn!("Failed to check AWS session: {} — continuing anyway", e);
                    }
                    Err(_) => {
                        log::warn!("AWS session check timed out — continuing anyway");
                    }
                }
            }
        }
    }

    // Wrap container operations so that any failure resets status to Stopped.
    let host = ProjectHost::for_project(&project);
    let result: Result<ContainerTarget, String> = async {
        let target = host
            .ensure_started(&project, &settings, &state.projects_store, &|msg: &str| {
                emit_progress(&app_handle, &project_id, msg)
            }, &|detail: &str| emit_limits_warning(&app_handle, &project_id, &project.name, detail))
            .await?;

        // Sync Bedrock credentials on every start: refresh static/session creds
        // so rotated keys are picked up without a full container recreation, and
        // clear stale creds when the project no longer uses static-cred Bedrock.
        if let Err(e) = docker::sync_bedrock_credentials(&target, &project).await {
            log::warn!("Failed to sync AWS credentials for project {}: {}", project.id, e);
        }

        // Marketplace items sync in the background — see `spawn_project_sync`
        // for why the start never waits on it or fails because of it.
        crate::marketplace::spawn_project_sync(
            app_handle.clone(),
            state.marketplace.clone(),
            state.settings_store.get(),
            project.clone(),
            target.clone(),
        );

        Ok(target)
    }.await;

    // On failure, reset status to Stopped so the project doesn't get stuck —
    // unless an AWS task is still running (an attach that failed, or a start
    // that lost the race): Stopped would hide a billed task, so the project
    // is left in Error with its task ARN, which Stop and Start both use.
    if let Err(ref e) = result {
        log::error!("Failed to start container for project {}: {}", project_id, e);
        let task_left = state
            .projects_store
            .get(&project_id)
            .is_some_and(|p| aws_task_left_after_failed_start(&p));
        let status = if task_left { ProjectStatus::Error } else { ProjectStatus::Stopped };
        let _ = state.projects_store.update_status(&project_id, status);
        if task_left {
            return Err(format!(
                "{e}\n\nThe workspace's task is still running on AWS. Start again to connect to \
                 it, or Stop to stop it."
            ));
        }
    }

    let target = result?;
    let container_id = target.id().to_string();

    // Update project with container info using granular methods (Issue 14: TOCTOU)
    state.projects_store.set_container_id(&project_id, Some(container_id.clone()))?;
    // AWS: the task's handles, store-owned like the container id. The target
    // id stored above is the tunnel's endpoint URL, which is what the death
    // watch reports a stopped task as.
    if project.is_aws() {
        if let Some((task_arn, access_point_id, task_definition_arn, workspace_access_point_id)) =
            crate::host::tunnels::runtime(&project_id)
        {
            state.projects_store.set_aws_runtime(
                &project_id,
                Some(task_arn),
                access_point_id,
                Some(task_definition_arn),
                workspace_access_point_id,
            )?;
        }
    }
    state.projects_store.update_status(&project_id, ProjectStatus::Running)?;

    // Arm the auth bridge if this project opted in. Purely host-side, so it
    // happens after the container is up and never affects the start itself.
    if project.auth_bridge_enabled {
        state
            .auth_bridge
            .start(
                project_id.clone(),
                target.clone(),
                app_handle.clone(),
                state.projects_store.clone(),
            )
            .await;
    }

    // AWS (Q6): the project's port mappings become loopback forwards into
    // the workspace; a mapping that can't open is a warning, the rest work.
    if project.is_aws() {
        let warn = ports_warner(&app_handle, &project_id, &project.name);
        if let Some(detail) = crate::host::port_forwards::open_for_project(&state.projects_store, &project_id, Some(warn)).await {
            emit_ports_warning(&app_handle, &project_id, &project.name, &detail);
        }
    }

    // AWS, copy-at-connect (Q2): every connect copies the credentials in,
    // in the background (the clone waits for them); a failure is a warning.
    if project.is_aws() {
        let (handle, id, name) = (app_handle.clone(), project_id.clone(), project.name.clone());
        crate::host::aws_host::spawn_connect_push(&project, &settings, move |detail| {
            emit_connect_warning(&handle, &id, &name, &detail)
        });
    }

    // AWS: the start is done (Running, lock released when this returns);
    // the background clone and setup script are followed by a background
    // task that only reports a failure (ruling R5). Never for Docker.
    if project.is_aws() {
        let (handle, id, name) = (app_handle.clone(), project_id.clone(), project.name.clone());
        crate::host::aws_host::spawn_follow(&project, move |detail| {
            emit_workspace_warning(&handle, &id, &name, &detail)
        });
    }

    project.container_id = Some(container_id);
    project.status = ProjectStatus::Running;
    Ok(project)
}

/// The follower's warning channel (phase 6, Q4/R5): a started workspace
/// whose clone or setup script failed (or still ran after 35 minutes) is
/// reported as a `workspace-warning` event `{project_id, message, detail}`;
/// the frontend shows it as a warning toast.
fn emit_workspace_warning(app_handle: &tauri::AppHandle, project_id: &str, name: &str, detail: &str) {
    let _ = app_handle.emit(
        "workspace-warning",
        serde_json::json!({
            "project_id": project_id,
            "message": format!("“{name}” started, but not everything went well"),
            "detail": detail,
        }),
    );
}

/// Copy-at-connect's warning (Q2): the credentials could not be copied into
/// a connected workspace. Same `workspace-warning` event as the follower's,
/// with its own `topic` so neither replaces the other's toast.
fn emit_connect_warning(app_handle: &tauri::AppHandle, project_id: &str, name: &str, detail: &str) {
    let _ = app_handle.emit("workspace-warning", connect_warning_payload(project_id, name, detail));
}

/// A start that an app restart interrupted (EC2 cold start): topic "start".
fn emit_interrupted_warning(app_handle: &tauri::AppHandle, project_id: &str, name: &str, detail: &str) {
    let _ = app_handle.emit("workspace-warning", interrupted_warning_payload(project_id, name, detail));
}

fn interrupted_warning_payload(project_id: &str, name: &str, detail: &str) -> serde_json::Value {
    serde_json::json!({
        "project_id": project_id,
        "message": format!("“{name}”: a start was interrupted"),
        "detail": detail,
        "topic": "start",
    })
}

/// A Docker project that started without its memory or process limits: topic
/// "limits".
fn emit_limits_warning(app_handle: &tauri::AppHandle, project_id: &str, name: &str, detail: &str) {
    let _ = app_handle.emit(
        "workspace-warning",
        serde_json::json!({
            "project_id": project_id,
            "message": format!("“{name}” is starting without all of its resource limits"),
            "detail": detail,
            "topic": "limits",
        }),
    );
}

fn connect_warning_payload(project_id: &str, name: &str, detail: &str) -> serde_json::Value {
    serde_json::json!({
        "project_id": project_id,
        "message": format!("“{name}”: the credentials could not be copied into the workspace"),
        "detail": detail,
        "topic": "connect",
    })
}

/// Port mappings that could not be forwarded to a connected AWS workspace
/// (Q6): a busy host port, a host port mapped twice. Same `workspace-warning`
/// event, with its own `topic` so it does not replace the other warnings.
/// Where a port mapping's later notices ("nothing is listening") go: the
/// same `ports` warning toast.
fn ports_warner(app_handle: &tauri::AppHandle, project_id: &str, name: &str) -> crate::host::port_forwards::PortsWarn {
    let (handle, id, name) = (app_handle.clone(), project_id.to_string(), name.to_string());
    std::sync::Arc::new(move |detail: String| emit_ports_warning(&handle, &id, &name, &detail))
}

fn emit_ports_warning(app_handle: &tauri::AppHandle, project_id: &str, name: &str, detail: &str) {
    let _ = app_handle.emit(
        "workspace-warning",
        serde_json::json!({
            "project_id": project_id,
            "message": if detail.contains("nothing is listening") {
                format!("“{name}”: a port mapping found nothing listening in the workspace")
            } else {
                format!("“{name}”: some port mappings could not be opened")
            },
            "detail": detail,
            "topic": "ports",
        }),
    );
}

/// An AWS workspace's clone and setup-script status for Project Home
/// (background exec: never activity for idle stop). `None` for a local
/// project, a workspace with no tunnel, or an image without the reader.
#[tauri::command]
pub async fn aws_workspace_status(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Option<crate::host::aws_host::WorkspaceStatus>, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    crate::host::aws_host::workspace_status(&project).await
}

/// The lifetime cap (hours; 0 = none) of an AWS project's environment, read
/// from its record, for Host settings. `None` for a local project or when the
/// record can't be read; never an error.
#[tauri::command]
pub async fn aws_environment_max_hours(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Option<u32>, String> {
    let Some(project) = state.projects_store.get(&project_id) else {
        return Ok(None);
    };
    if !project.is_aws() {
        return Ok(None);
    }
    let settings = state.settings_store.get();
    Ok(crate::host::aws_host::environment_max_hours(&project, &settings).await)
}

/// The caller's EC2 capacity in an AWS project's environment, for Host
/// settings' launch-type control and reservation limits (phase 7). Never an
/// error: a local project or a failed read is `unknown`.
#[tauri::command]
pub async fn aws_ec2_capacity(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<crate::host::aws_host::Ec2Capacity, String> {
    let Some(project) = state.projects_store.get(&project_id).filter(|p| p.is_aws()) else {
        return Ok(crate::host::aws_host::Ec2Capacity::Unknown);
    };
    let settings = state.settings_store.get();
    Ok(crate::host::aws_host::ec2_capacity(&project, &settings).await)
}

/// Why `config`'s CPU/memory reservations don't fit `instance_type`, or
/// null (`models::project::ec2_fit_problem`: the start's own rule, so Host
/// settings never disagree with it).
#[tauri::command]
pub fn ec2_fit_problem(config: AwsWorkspaceConfig, instance_type: String) -> Option<String> {
    crate::models::project::ec2_fit_problem(&config, &instance_type)
}

#[tauri::command]
pub async fn stop_project_container(
    project_id: String,
    wip: Option<WipChoice>,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    // Stop had **no** exclusion at all, which is the one gap CLAUDE.md's "every
    // command that stops, removes or recreates the container consults
    // `is_migrating`" rule already named and this function did not honour. A
    // stop lands on the container a migration is mid-swap on, and it closes the
    // exec sessions a compaction's config replay is not expecting to lose.
    let _guard =
        crate::project_lock::try_acquire(&project_id, crate::project_lock::ProjectOp::Recreate)?;

    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;

    // The stop guard asked, and meanwhile the workspace stopped by itself
    // (idle stop, another window): what the user wanted has happened.
    if project.is_aws() && wip.is_some() && project.status == ProjectStatus::Stopped {
        return Ok(None);
    }

    state.projects_store.update_status(&project_id, ProjectStatus::Stopping)?;
    // AWS: the background clone/setup follower ends now (it holds no lock;
    // closing the tunnel would end it too).
    crate::host::tunnels::cancel_follow(&project_id);

    // AWS: the terminals and the auth bridge close *before* the stop guard's
    // push, so nothing written after its snapshot is silently dropped (the
    // entrypoint's hook skips its own push once `pushed` is recorded). A push
    // that fails aborts the stop with the status as it was; the auth bridge
    // is re-armed, and the error says the terminals were closed.
    let mut note = None;
    let guard_target = if project.is_aws() { ContainerTarget::for_project(&project) } else { None };
    if project.is_aws() {
        let close_first = async {
            state.auth_bridge.stop(&project_id).await;
            if let Some(container) = guard_target.as_ref() {
                state.exec_manager.close_sessions_for_container(container.id()).await;
                // Closing the tabs only detaches persistent terminals: end
                // their tmux servers too, before the push's snapshot.
                crate::host::persistent::end_all(container).await;
            }
            if wip == Some(WipChoice::Push) {
                emit_progress(&app_handle, &project_id, "Pushing unsaved work...");
            }
        };
        let guarded = aws_guard_before_stop(
            &state.projects_store,
            &project_id,
            project.status.clone(),
            guard_target.as_ref(),
            wip,
            super::stop_guard::PUSH_TIMEOUT,
            close_first,
        )
        .await;
        match guarded {
            Ok(n) => note = n,
            Err(e) => {
                if project.auth_bridge_enabled {
                    if let Some(target) = guard_target.clone() {
                        state
                            .auth_bridge
                            .start(project_id.clone(), target, app_handle.clone(), state.projects_store.clone())
                            .await;
                    }
                }
                return Err(e);
            }
        }
    } else {
        // Drop host listeners first: they only make sense while the container runs.
        state.auth_bridge.stop(&project_id).await;
    }

    if project.is_aws() {
        // A failed StopTask leaves a billed task running, so unlike Docker it
        // is not papered over: the project keeps its status and the user
        // sees why (expired SSO, typically), and can retry. Its terminals
        // and auth bridge were closed before the stop guard's step above.
        emit_progress(&app_handle, &project_id, "Stopping task...");
        let settings = state.settings_store.get();
        if let Err(e) = ProjectHost::for_project(&project).stop_project(&project, &settings).await {
            log::warn!("Stop failed for project {}: {}", project_id, e);
            // Still running: a later stop must push as configured again.
            super::stop_guard::forget_choice(guard_target.as_ref(), wip).await;
            let _ = state.projects_store.update_status(&project_id, project.status.clone());
            return Err(format!("Could not stop the task: {e}"));
        }
        if let Some(a) = project.aws.as_ref() {
            state.projects_store.set_aws_runtime(
                &project_id,
                None,
                a.access_point_id.clone(),
                a.task_definition_arn.clone(),
                a.workspace_access_point_id.clone(),
            )?;
        }
        state.projects_store.set_container_id(&project_id, None)?;
        // Its terminals ended with the task.
        crate::storage::terminal_store::clear(&project_id);
    } else if let Some(container) = ContainerTarget::for_project(&project) {
        // Close exec sessions for this project
        emit_progress(&app_handle, &project_id, "Stopping container...");
        state.exec_manager.close_sessions_for_container(container.id()).await;

        if let Err(e) = ProjectHost::for_project(&project).stop(&container).await {
            log::warn!("Stop failed for container {} (project {}): {} — resetting to Stopped anyway", container.id(), project_id, e);
        }
    }

    state.projects_store.update_status(&project_id, ProjectStatus::Stopped)?;
    Ok(note)
}

/// Appended to a failed stop-guard push: its terminals were closed first.
const TERMINALS_CLOSED_FOR_PUSH: &str =
    "Its terminals were closed before the push, so nothing written after it could be lost; \
     open them again to keep working.";

/// The AWS stop guard's step before StopTask ([`super::stop_guard::prepare_stop`]),
/// after `close_first` (the project's terminals and auth bridge): whatever
/// they write after the push's snapshot would otherwise be lost, since the
/// entrypoint's hook does not push again after `pushed`. A failed push puts
/// `previous` back, so the project's status is as it was.
async fn aws_guard_before_stop<R, F>(
    store: &crate::storage::projects_store::ProjectsStore,
    project_id: &str,
    previous: ProjectStatus,
    runner: Option<&R>,
    wip: Option<WipChoice>,
    push_timeout: std::time::Duration,
    close_first: F,
) -> Result<Option<String>, String>
where
    R: super::stop_guard::WipRunner,
    F: std::future::Future<Output = ()>,
{
    close_first.await;
    match super::stop_guard::prepare_stop(runner, wip, push_timeout).await {
        Ok(note) => Ok(note),
        Err(e) => {
            log::warn!("Project {}: WIP push before stop failed: {}", project_id, e);
            let _ = store.update_status(project_id, previous);
            Err(format!("{e}\n\n{TERMINALS_CLOSED_FOR_PUSH}"))
        }
    }
}

/// The stop guard's question: what would stopping this AWS workspace lose?
/// A local project (or a stopped one) has nothing to check.
#[tauri::command]
pub async fn check_unsaved_work(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<UnsavedWork, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    if !project.is_aws() || project.status != ProjectStatus::Running {
        return Ok(UnsavedWork { checked: true, ..Default::default() });
    }
    let target = ContainerTarget::for_project(&project);
    Ok(super::stop_guard::unsaved_work(target.as_ref(), super::stop_guard::DRY_RUN_TIMEOUT).await)
}

/// The last `limit` (1–200) lines of the AWS project's current or last task's
/// log. Empty when there is no task to read (or the project is local).
#[tauri::command]
pub async fn aws_task_log(
    project_id: String,
    limit: u32,
    state: State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    if !project.is_aws() {
        return Ok(Vec::new());
    }
    let settings = state.settings_store.get();
    crate::host::aws_host::task_log(&project, &settings, limit.clamp(1, 200) as i32).await
}

/// Remove an AWS project's task definitions, secret and (with
/// `discard_data`) saved files, keeping the project, so it can move to
/// another host. Stopped projects only.
#[tauri::command]
pub async fn remove_aws_resources(
    project_id: String,
    discard_data: bool,
    state: State<'_, AppState>,
) -> Result<Project, String> {
    let _guard =
        crate::project_lock::try_acquire(&project_id, crate::project_lock::ProjectOp::Destroy)?;
    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    check_aws_resources_removable(&project)?;
    let settings = state.settings_store.get();
    ProjectHost::for_project(&project)
        .remove_aws_resources(&project, &settings, discard_data)
        .await?;
    let (access_point_id, workspace_access_point_id) =
        access_points_after_removal(&project, discard_data);
    state.projects_store.set_aws_runtime(
        &project_id,
        None,
        access_point_id,
        None,
        workspace_access_point_id,
    )?;
    state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))
}

/// The access points (home, EFS `/workspace`) a removal leaves stored: kept
/// when the saved files were kept (they are still there, a later start
/// reuses them and a later removal with `discard_data` deletes them; and
/// while one is stored the project can't move away from it —
/// [`validate_aws_update`]), gone when they were not.
fn access_points_after_removal(
    project: &Project,
    discard_data: bool,
) -> (Option<String>, Option<String>) {
    match project.aws.as_ref() {
        Some(a) if !discard_data => (
            a.access_point_id.clone(),
            a.workspace_access_point_id.clone(),
        ),
        _ => (None, None),
    }
}

fn check_aws_resources_removable(project: &Project) -> Result<(), String> {
    if !project.is_aws() {
        return Err("This project does not run on AWS".into());
    }
    if project.status != ProjectStatus::Stopped {
        return Err("Stop the project before removing its AWS resources".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn rebuild_project_container(
    project_id: String,
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<ProjectResetOutcome, String> {
    // Reset deletes both volumes and the snapshot image. Doing that while a
    // migration is mid-flight pulls the ground out from under it and leaves an
    // orphan migration record pointing at images that no longer exist — and
    // doing it while a *compaction* is mid-flight is worse, because the
    // compaction then commits `flat(old)` back over the `:latest` this just
    // destroyed and resurrects the system layer the user asked to be rid of.
    // Held for the whole Reset, including the start at the end of it.
    let _guard =
        crate::project_lock::try_acquire(&project_id, crate::project_lock::ProjectOp::Reset)?;

    let project = state
        .projects_store
        .get(&project_id)
        .ok_or_else(|| format!("Project {} not found", project_id))?;
    refuse_aws(&project, "Reset")?;

    // Reset supersedes any migration decision that was still pending: the
    // snapshot image and both volumes are about to go, so a surviving record
    // could only describe things that no longer exist — while its
    // `:pre-migration-<ts>` tag held a whole snapshot image (multiple GB) alive
    // with nothing left that could ever use it.
    crate::commands::migration_commands::purge_migration_artifacts(&project_id).await;

    // The bridge is bound to the container that is about to be destroyed;
    // `start_project_container` below re-arms it against the new one.
    state.auth_bridge.stop(&project_id).await;

    // Remove existing container. Resolved via `find_existing_container`
    // unconditionally, not `project.container_id` — see the long comment in
    // `remove_project` for why that field can be stale, not just absent. A
    // container this misses blocks the volume removal immediately below with
    // a 409, and Reset silently keeping the old volumes is exactly the bug
    // this whole change is closing. Unlike `remove_project`'s best-effort
    // handling of the same lookup failing, `?` here aborts Reset outright:
    // every step after this one needs Docker too, so there is no useful
    // partial progress to make without it.
    // Closed for the stored id unconditionally, then again for the resolved
    // one if it differs — see the matching comment in `remove_project` for
    // why the stale-id race can leave sessions open under either identity.
    if let Some(ref stored_id) = project.container_id {
        state.exec_manager.close_sessions_for_container(stored_id).await;
    }
    let host = ProjectHost::for_project(&project);
    let container_ref = host.find_current(&project).await?;
    if let Some(ref container) = container_ref {
        if project.container_id.as_deref() != Some(container.id()) {
            state.exec_manager.close_sessions_for_container(container.id()).await;
        }
        host.remove(container).await?;
        state.projects_store.set_container_id(&project_id, None)?;
    }

    // Remove snapshot image + volumes so Reset creates from the clean base
    // image. Both leftovers are surfaced, not just logged — an image that
    // survives is the more serious of the two, since
    // `start_project_container_locked` below builds from
    // `triple-c-snapshot-{id}:latest` whenever it exists, so a leftover image
    // means Reset silently rebuilds the exact system layer it promised to
    // discard. No pending-cleanup record for either: unlike `remove_project`,
    // Reset keeps the project record, so a later Reset attempt can retry
    // these itself rather than needing startup housekeeping to do it.
    let DiscardLeftovers {
        image: leftover_image,
        volumes: leftover_volumes,
    } = host.discard_project_state(&project).await;
    if leftover_image.is_some() || !leftover_volumes.is_empty() {
        log::warn!(
            "Reset for project {} could not fully clean up — image: {:?}, volumes: {:?} — the \
             new container may be built from, or reuse, old contents instead of starting clean",
            project_id, leftover_image, leftover_volumes
        );
    }

    // Start fresh. The locked variant, because `_guard` above is this project's
    // claim and the public command would be refused by it.
    let project = start_project_container_locked(project_id, app_handle, state).await?;
    Ok(ProjectResetOutcome { project, leftover_image, leftover_volumes })
}

/// Reconcile project statuses against actual Docker container state.
/// Called by the frontend after Docker is confirmed available. Projects
/// marked as Running whose containers are no longer running get reset
/// to Stopped.
///
/// This is also where an interrupted **base-image migration** is picked up.
/// It runs at startup, which is exactly when a migration that died with the app
/// needs to be noticed — see
/// [`crate::commands::migration_commands::reconcile_migration`]. The migration
/// pass runs over *every* project, not just the Running ones, because a project
/// whose container was removed mid-migration reports Stopped.
/// Removing an AWS project whose connection was deleted can't reach AWS:
/// refused unless the user confirmed leaving its resources behind.
/// Stable prefix of that refusal, so the UI can offer the second confirm
/// without matching prose. Mirrored by `AWS_CONNECTION_MISSING` in `lib/types.ts`.
pub const AWS_CONNECTION_MISSING: &str = "AWS_CONNECTION_MISSING: ";

fn missing_connection_removal(forget_aws_resources: bool) -> Result<(), String> {
    if forget_aws_resources {
        return Ok(());
    }
    Err(AWS_CONNECTION_MISSING.to_string()
        + "This project's AWS connection no longer exists, so its task (which may still be \
         running and billed), secret and data can't be removed from here. Add the connection \
         again in Settings → Hosts and remove the project, or confirm removing it while leaving \
         those resources in AWS.")
}

/// After a failed start: an AWS project whose task ARN is still stored has
/// a task that may still be running (a start stops, and forgets, only a task
/// it ran itself).
fn aws_task_left_after_failed_start(project: &Project) -> bool {
    project.is_aws() && project.aws.as_ref().is_some_and(|a| a.task_arn.is_some())
}

/// How long reconcile waits on AWS for one project.
const AWS_RECONCILE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Refuse a Docker-only operation on an AWS project.
pub(crate) fn refuse_aws(project: &Project, what: &str) -> Result<(), String> {
    if project.is_aws() {
        return Err(format!(
            "{what} is not available for a project that runs on AWS; it applies to local \
             Docker containers only"
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn reconcile_project_statuses(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<Project>, String> {
    let projects = state.projects_store.list();

    for project in projects.iter().filter(|p| !p.is_aws()) {
        crate::commands::migration_commands::reconcile_migration(project, &app_handle).await;
    }

    for project in &projects {
        // `Starting` and `Stopping` are in here as a backstop, not because
        // anything is expected to leave a project in one. They are transitional
        // states owned by an in-flight command, so a project still wearing one
        // is a project whose command died — a crash mid-start, or a migration
        // that bailed out between the stop and the swap. Skipping them, as this
        // loop used to, meant nothing in the app ever put such a project right:
        // it sat at "Stopping" with the Start button disabled, permanently.
        // Docker is the authority either way, so the check below is correct for
        // all four.
        if !matches!(
            project.status,
            ProjectStatus::Running
                | ProjectStatus::Error
                | ProjectStatus::Starting
                | ProjectStatus::Stopping
        ) {
            continue;
        }
        // ...but never for a project this process is actively working on. A
        // migration's container is legitimately absent between the
        // `remove_container` and the create that follows, and so is a Reset's,
        // and so is a start's before its create returns. Reconciling into any
        // of those windows writes `Stopped` over a project that is mid-run.
        // Broadened from `is_migrating` to the whole lock for exactly that
        // reason — the migration was never the only operation with a gap.
        if crate::project_lock::held(&project.id).is_some() {
            continue;
        }

        // AWS projects are reconciled by `reconcile_aws_projects`, which the
        // UI runs at startup whether or not Docker answers.
        if project.is_aws() {
            continue;
        }

        let is_running = if let Some(container) = ContainerTarget::for_project(project) {
            container.is_running().await.unwrap_or(false)
        } else {
            false
        };

        if is_running {
            log::info!(
                "Project '{}' ({}) container is still running — keeping Running status",
                project.name,
                project.id
            );
            // The app may have restarted while the container kept running; the
            // bridge lives in this process, so re-arm it here. `start` is
            // idempotent, so a bridge that is already polling is untouched.
            if project.auth_bridge_enabled {
                if let Some(target) = crate::host::ContainerTarget::for_project(&project) {
                    state
                        .auth_bridge
                        .start(
                            project.id.clone(),
                            target,
                            app_handle.clone(),
                            state.projects_store.clone(),
                        )
                        .await;
                }
            }
        } else {
            log::info!(
                "Project '{}' ({}) container is not running — setting to Stopped",
                project.name,
                project.id
            );
            let _ = state.projects_store.update_status(&project.id, ProjectStatus::Stopped);
        }
    }

    Ok(state.projects_store.list())
}


/// How many AWS projects reconcile at once.
const AWS_RECONCILE_CONCURRENCY: usize = 4;

/// Whether an AWS project's status must be checked against ECS at startup:
/// anything but a clean Stopped — and a Stopped one that still has a task
/// ARN (Stop clears it, so the stored ARN means a start or stop never
/// finished and a billed task may be running).
pub(crate) fn needs_aws_reconcile(p: &Project) -> bool {
    match p.status {
        ProjectStatus::Running | ProjectStatus::Error | ProjectStatus::Starting | ProjectStatus::Stopping => true,
        ProjectStatus::Stopped => p.aws.as_ref().is_some_and(|a| a.task_arn.is_some()),
    }
}

/// Reconcile every AWS project against ECS (the authority), independently of
/// Docker: an app started without Docker still learns which tasks run and
/// re-opens their tunnels. One bounded DescribeTasks per project, a few at a
/// time; a live task's tunnel is re-opened in the background.
#[tauri::command]
pub async fn reconcile_aws_projects(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<Project>, String> {
    use futures_util::StreamExt;

    let projects: Vec<Project> = state.projects_store.list().into_iter().filter(|p| p.is_aws()).collect();
    // A target id left from the last run is a loopback URL whose port a new
    // tunnel (any project's) may now own; until a re-attach registers, the
    // project gets an id no tunnel can have (m9).
    // A stopped mark a past unattached spell left on that id is forgotten
    // first: reconcile asks ECS now, and a stale mark would make the death
    // watch report a live, billed task as stopped.
    for p in &projects {
        if let Some(id) = crate::host::aws_host::prepare_unattached(p) {
            let _ = state.projects_store.set_container_id(&p.id, Some(id));
        }
    }
    let settings = state.settings_store.get();
    let store = state.projects_store.clone();
    futures_util::stream::iter(projects.into_iter().filter(|p| {
        needs_aws_reconcile(p) && crate::project_lock::held(&p.id).is_none()
    }))
    .for_each_concurrent(AWS_RECONCILE_CONCURRENCY, |project| {
        let settings = settings.clone();
        let store = store.clone();
        let handle = app_handle.clone();
        async move {
            // The store's current copy: the id above may have changed.
            let project = store.get(&project.id).unwrap_or(project);
            let (id, name) = (project.id.clone(), project.name.clone());
            let ports_handle = handle.clone();
            let (ports_id, ports_name) = (id.clone(), name.clone());
            let on_ports_warning = move |detail: String| {
                emit_ports_warning(&ports_handle, &ports_id, &ports_name, &detail)
            };
            let (int_handle, int_id, int_name) = (handle.clone(), id.clone(), name.clone());
            let on_interrupted_warning = move |detail: String| {
                emit_interrupted_warning(&int_handle, &int_id, &int_name, &detail)
            };
            let on_connect_warning =
                move |detail: String| emit_connect_warning(&handle, &id, &name, &detail);
            if tokio::time::timeout(
                AWS_RECONCILE_TIMEOUT,
                crate::host::aws_host::reconcile(
                    &project,
                    &settings,
                    store,
                    on_connect_warning,
                    on_ports_warning,
                    on_interrupted_warning,
                ),
            )
            .await
            .is_err()
            {
                log::warn!(
                    "Project {}: AWS did not answer within {}s; status left as is",
                    project.id,
                    AWS_RECONCILE_TIMEOUT.as_secs()
                );
            }
        }
    })
    .await;
    Ok(state.projects_store.list())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_connect_warning_has_its_own_toast_topic() {
        let v = super::connect_warning_payload("p1", "demo", "upload failed");
        assert_eq!(v["topic"], "connect");
        assert_eq!(v["project_id"], "p1");
        assert_eq!(v["detail"], "upload failed");
        assert!(v["message"].as_str().unwrap().contains("demo"));
    }

    use super::*;

    #[test]
    fn the_interrupted_warning_has_its_own_topic_and_headline() {
        let v = interrupted_warning_payload("p1", "demo", "retry");
        assert_eq!(v["topic"], "start");
        assert_eq!(v["detail"], "retry");
        let m = v["message"].as_str().unwrap();
        assert!(m.contains("demo") && m.contains("a start was interrupted"));
        assert!(!m.contains("credentials"));
    }

    // ── Pending-cleanup aging ────────────────────────────────────────────

    #[test]
    fn a_record_younger_than_the_threshold_is_not_stale() {
        let now = "2026-08-25T00:00:00Z".parse().unwrap();
        let recorded_at = "2026-08-19T00:00:00Z"; // 6 days before `now`
        assert_eq!(pending_cleanup_is_stale(recorded_at, now), Some(false));
    }

    #[test]
    fn a_record_exactly_at_the_threshold_is_not_yet_stale() {
        let now = "2026-08-25T00:00:00Z".parse().unwrap();
        let recorded_at = "2026-08-18T00:00:00Z"; // exactly 7 days before `now`
        assert_eq!(
            pending_cleanup_is_stale(recorded_at, now),
            Some(false),
            "the boundary itself must not already read as stale"
        );
    }

    #[test]
    fn a_record_older_than_the_threshold_is_stale() {
        let now = "2026-08-25T00:00:00Z".parse().unwrap();
        let recorded_at = "2026-08-17T00:00:00Z"; // 8 days before `now`
        assert_eq!(pending_cleanup_is_stale(recorded_at, now), Some(true));
    }

    /// A clock that ran fast when the record was written leaves a timestamp
    /// in the future. This must read as "not stale" rather than underflow or
    /// panic — `signed_duration_since` returns a negative `Duration` here,
    /// which compares less than any positive threshold correctly.
    #[test]
    fn a_timestamp_in_the_future_is_not_stale() {
        let now = "2026-08-25T00:00:00Z".parse().unwrap();
        let recorded_at = "2026-08-26T00:00:00Z"; // one day after `now`
        assert_eq!(pending_cleanup_is_stale(recorded_at, now), Some(false));
    }

    /// A corrupted or hand-edited `recorded_at` must not silently read as
    /// "not stale" through some default — callers need to be able to tell
    /// "definitely not stale" apart from "cannot tell".
    #[test]
    fn an_unparseable_recorded_at_reports_unknown_rather_than_not_stale() {
        let now = "2026-08-25T00:00:00Z".parse().unwrap();
        assert_eq!(pending_cleanup_is_stale("not a timestamp", now), None);
        assert_eq!(pending_cleanup_is_stale("", now), None);
    }

    fn path(host: &str, mount: &str) -> ProjectPath {
        ProjectPath {
            host_path: host.to_string(),
            mount_name: mount.to_string(),
        }
    }

    /// The mount name that reaches the scrub. `docker::create_container` builds
    /// `/workspace/{mount_name}`, and the daemon normalises `..` out of it —
    /// verified against Engine 29.7, where a mount created with a target of
    /// `/workspace/../tmp/claude-x` is reported by `inspect` as `/tmp/claude-x`.
    #[test]
    fn a_mount_name_cannot_walk_out_of_workspace() {
        for escape in ["..", "../tmp/claude-x", "../../etc", "/tmp/claude-x", "a/../.."] {
            assert!(
                validate_project_paths(&[path("/home/u/project", escape)]).is_err(),
                "mount name '{}' was accepted, which puts the host folder somewhere \
                 /workspace/{{name}} does not reach",
                escape
            );
        }
        // The dotted names that are *not* a traversal stay usable.
        for ok in ["my.project", ".hidden", "a.b-c_d", "workspace2"] {
            assert!(
                validate_project_paths(&[path("/home/u/project", ok)]).is_ok(),
                "mount name '{}' should be usable",
                ok
            );
        }
    }

    #[test]
    fn the_whole_host_filesystem_cannot_be_mounted() {
        // A read-write bind of `/` into a container whose agent has
        // passwordless sudo.
        for root in ["/", "//", "\\", "C:\\", "c:/", "D:"] {
            assert!(
                validate_project_paths(&[path(root, "everything")]).is_err(),
                "host path '{}' was accepted as a project folder",
                root
            );
        }
        assert!(validate_project_paths(&[path("/home/u/project", "project")]).is_ok());
        assert!(validate_project_paths(&[path("C:\\Users\\u\\project", "project")]).is_ok());
    }

    /// Every spelling of a root that is not *spelled* like one.
    ///
    /// The predicate this replaces trimmed trailing separators and compared
    /// what was left, so `/..` — which the daemon mounts as the host root,
    /// verified with `docker run -v /..:/mnt/probe` — was indistinguishable
    /// from a project folder called `..`. No test in the repo contained a `.`
    /// or a `..` in a host path, which is why it shipped.
    #[test]
    fn a_host_path_that_resolves_to_a_root_is_refused() {
        let escapes = [
            "/..",
            "/../",
            "/./",
            "/.",
            "/home/..",
            "/etc/../",
            "/tmp/../..",
            // Deliberately not present on any machine, so this is the
            // unresolvable path taking the lexical route.
            "/no-such-dir-here/../..",
            "C:\\..",
            "C:\\Users\\..",
            "c:/foo/..",
            // Win32 verbatim spelling of a drive root.
            "\\\\?\\C:\\",
            "\\\\?\\C:\\..",
            // A UNC share root is the root of everything on that share, which
            // the old predicate accepted despite its doc comment claiming
            // otherwise.
            "\\\\server\\share",
            "//server/share/",
        ];
        for escape in escapes {
            assert!(
                validate_project_paths(&[path(escape, "everything")]).is_err(),
                "host path '{}' was accepted as a project folder, which bind-mounts a whole \
                 filesystem read-write into a container with passwordless sudo",
                escape
            );
            // The same value must not be reachable through the editor either.
            assert!(
                validate_project_paths_update(&[], &[path(escape, "everything")]).is_err(),
                "host path '{}' was accepted through update_project",
                escape
            );
            // And the two read-only mounts are the same check.
            assert!(
                validate_mounted_host_path("the SSH key folder", None, Some(escape)).is_err(),
                "'{}' was accepted as an SSH key path, which read-only bind-mounts a whole \
                 filesystem at /tmp/.host-ssh",
                escape
            );
        }
    }

    /// A drive-relative path (`C:x`, no separator) means "x under whatever the
    /// current directory on C: happens to be" — a location decided by the
    /// process rather than by the user, so it may be the drive root.
    #[test]
    fn a_relative_path_is_refused_however_it_resolves_from_here() {
        // The previous test for this passed by coincidence: its four examples
        // did not exist under `app/src-tauri`, so `canonicalize` failed and the
        // `NotAbsolute` branch fired for the wrong reason. Creating a directory
        // named `project` there flipped it red.
        //
        // These are paths that *do* exist relative to wherever the test runs,
        // so they exercise the branch that used to be unreachable. Judged on
        // the typed string, the answer is the same from any working directory —
        // which is the property that matters, because the daemon refuses a
        // relative mount source and the project would save fine and then never
        // start.
        for existing in [".", "..", "src", "./src"] {
            assert!(
                matches!(
                    classify_mount_source(existing),
                    Some(UnmountableHostPath::NotAbsolute)
                ),
                "{} is relative and must be refused regardless of cwd",
                existing
            );
        }

        // And the fix must not have made an absolute path unreachable.
        assert!(
            classify_mount_source("/usr").is_none(),
            "an ordinary absolute folder must still be accepted"
        );
    }

    #[test]
    fn a_path_that_names_no_location_is_refused_rather_than_guessed_at() {
        for relative in ["C:x", "C:Users\\jo", "relative/path", "./project"] {
            assert!(
                validate_project_paths(&[path(relative, "project")]).is_err(),
                "'{}' was accepted, though where it lands depends on Triple-C's own \
                 working directory",
                relative
            );
        }
    }

    /// The dots that are *not* an escape have to keep working — a folder can
    /// legitimately be reached through `.` or a `..` that goes back down again,
    /// and the Browse button produces paths on machines this list is not
    /// running on.
    #[test]
    fn an_ordinary_folder_is_still_accepted_however_it_is_spelled() {
        for ok in [
            "/home/u/./project",
            "/home/u/x/../project",
            "/home/u/..project",
            "/home/u/project/..hidden",
            "C:\\Users\\u\\x\\..\\project",
            "\\\\server\\share\\project",
            "\\\\?\\C:\\Users\\u\\project",
        ] {
            assert!(
                validate_project_paths(&[path(ok, "project")]).is_ok(),
                "host path '{}' should be usable",
                ok
            );
        }
    }

    /// The half of this that only resolution can answer.
    ///
    /// A lexical check sees a two-component path under `/tmp` and stops. The
    /// container is what plants the link — `/proc/self/mountinfo` inside a
    /// Triple-C container spells the host's project paths out verbatim — so the
    /// symlink is reachable, and the mount that follows it is read-write.
    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_root_is_refused_because_resolution_is_what_answers() {
        let dir = std::env::temp_dir().join(format!(
            "triple-c-root-link-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("innocent");
        std::os::unix::fs::symlink("/", &link).unwrap();

        let verdict = validate_project_paths(&[path(&link.to_string_lossy(), "project")]);
        std::fs::remove_file(&link).ok();
        std::fs::remove_dir(&dir).ok();

        assert!(
            verdict.is_err(),
            "a symlink to / was accepted as a project folder; only canonicalisation can see it"
        );
    }

    #[test]
    fn duplicate_and_half_filled_rows_are_refused_but_the_blank_row_is_not() {
        assert!(validate_project_paths(&[
            path("/home/u/a", "same"),
            path("/home/u/b", "same"),
        ])
        .is_err());
        assert!(validate_project_paths(&[path("/home/u/a", "")]).is_err());
        assert!(validate_project_paths(&[path("", "a")]).is_err());
        // "+ Add folder" inserts this and the next blur saves the whole list;
        // refusing it would turn an empty row into an error toast.
        assert!(validate_project_paths(&[path("/home/u/a", "a"), path("", "")]).is_ok());
    }

    /// The distinction the whole secret-clearing path rests on.
    ///
    /// Every secret field is `#[serde(skip_serializing)]`, so the project
    /// object the frontend holds has no `git_token` key — a save from the
    /// Workspace or Runtime section sends it *absent*, and clearing on absent
    /// would delete the token every time an unrelated setting was changed. The
    /// editor that owns the field sends an explicit `null`.
    #[test]
    fn a_blanked_secret_is_cleared_and_an_absent_one_is_left_alone() {
        let blanked = serde_json::json!({
            "id": "p1",
            "git_token": null,
            "bedrock_config": { "aws_bearer_token": null },
        });
        let cleared = explicitly_cleared_secrets(&blanked);
        assert!(cleared.contains(&"git-token"));
        assert!(cleared.contains(&"aws-bearer-token"));
        // Present in the same payload, absent from the clear list.
        assert!(!cleared.contains(&"aws-access-key-id"));

        // What a Workspace-section save looks like: no secret keys at all.
        let unrelated = serde_json::json!({ "id": "p1", "name": "renamed" });
        assert!(explicitly_cleared_secrets(&unrelated).is_empty());

        // And a value is neither.
        let written = serde_json::json!({ "id": "p1", "git_token": "ghp_xxx" });
        assert!(explicitly_cleared_secrets(&written).is_empty());
    }

    #[test]
    fn every_secret_field_can_be_cleared() {
        // A field the frontend can blank but this list does not name is a
        // credential that cannot be revoked through the UI, which is the bug
        // this exists to close. The keychain keys must match the ones
        // `load_secrets_for_project` reads back, or a save writes one name and
        // the container is handed another.
        for (pointer, key) in PROJECT_SECRET_FIELDS {
            let field = pointer.rsplit('/').next().unwrap();
            let payload = match pointer.matches('/').count() {
                1 => serde_json::json!({ field: null }),
                _ => {
                    let parent = pointer.trim_start_matches('/').split('/').next().unwrap();
                    serde_json::json!({ parent: { field: null } })
                }
            };
            assert!(
                explicitly_cleared_secrets(&payload).contains(key),
                "{} does not reach the keychain key {}",
                pointer,
                key
            );
        }
    }

    #[test]
    fn add_and_update_cannot_disagree_about_what_a_folder_list_may_contain() {
        // `update_project` used to validate nothing at all, so every rule in
        // `add_project` was one save-on-blur away from being bypassed. It now
        // validates against what is stored rather than in isolation, but a row
        // it has never seen before is held to exactly the same rules — this
        // fails if either side grows its own copy.
        let bad = [path("/home/u/project", "../tmp/claude-x")];
        assert!(validate_project_paths(&bad).is_err());
        assert!(validate_project_paths_update(&[], &bad).is_err());
        let good = [path("/home/u/project", "project")];
        assert!(validate_project_paths(&good).is_ok());
        assert!(validate_project_paths_update(&[], &good).is_ok());
    }

    // ── Folder lists that are already in `projects.json` ──────────────────
    //
    // `update_project` validated nothing while `WorkspaceSection` saved
    // `{paths}` on every blur, so a stored list can break rules that only
    // `add_project` ever enforced. Holding a save to all of them turned every
    // such project into one that cannot be saved *at all* — not its folders:
    // `update_project` is the single command behind the whole Config tab, so a
    // sandbox toggle, a permission-mode change and `useTerminal.ts`'s tab
    // rename all came back with a message about folders.

    /// The shapes a real `projects.json` can be holding. None of them is an
    /// escape from `/workspace`; all of them used to brick the editor.
    fn legacy_rows() -> Vec<Vec<ProjectPath>> {
        vec![
            // Half-filled: "+ Add folder", a host path typed, no name yet, and
            // an unrelated blur saved the list.
            vec![path("/home/u/a", "a"), path("/home/u/b", "")],
            vec![path("/home/u/a", "a"), path("", "b")],
            // A mount name the character check refuses but the daemon puts
            // exactly where it says: /workspace/my project.
            vec![path("/home/u/a", "my project")],
            vec![path("/home/u/a", "web@2")],
            // Two rows sharing a name.
            vec![path("/home/u/a", "same"), path("/home/u/b", "same")],
            // The whole drive, from before anything refused it.
            vec![path("/", "everything")],
            vec![path("C:\\", "everything")],
        ]
    }

    #[test]
    fn a_project_stored_with_a_bad_row_can_still_be_saved() {
        for rows in legacy_rows() {
            // The full rule set is what made these unsavable…
            assert!(
                validate_project_paths(&rows).is_err(),
                "fixture {:?} is not actually a rule violation",
                rows
            );
            // …and an unrelated Config save re-sends the list it was given.
            assert!(
                validate_project_paths_update(&rows, &rows).is_ok(),
                "saving an unrelated setting on a project stored as {:?} is refused, so every \
                 toggle in the Config tab fails with a message about folders",
                rows
            );
        }
    }

    #[test]
    fn the_same_bad_row_is_refused_when_it_is_new() {
        let stored = [path("/home/u/project", "project")];
        for rows in legacy_rows() {
            assert!(
                validate_project_paths_update(&stored, &rows).is_err(),
                "{:?} was introduced through update_project, which is the escalation the \
                 validation exists to stop",
                rows
            );
        }
    }

    /// The one rule no exemption reaches. `/workspace/../tmp/claude-x`
    /// normalises to `/tmp/claude-x` — a path the pre-commit scrub owns and
    /// empties as root — so a stored one is a live data-loss chain rather than
    /// untidy data, and the Workspace section is one edit away.
    #[test]
    fn a_mount_that_leaves_workspace_is_refused_however_it_got_there() {
        for escape in ["..", "../tmp/claude-x", "../../etc", "/tmp/claude-x", "a/../..", ".", "..\\x"] {
            let rows = [path("/home/u/project", escape)];
            assert!(
                validate_project_paths_update(&rows, &rows).is_err(),
                "mount name '{}' was grandfathered, so the C1 chain stays open for anyone who \
                 already has it stored",
                escape
            );
            assert!(validate_project_paths_update(&[], &rows).is_err());
        }
    }

    #[test]
    fn editing_a_grandfathered_row_holds_it_to_every_rule_again() {
        let stored = [path("/", "everything")];
        // Renaming the mount but keeping the root host path is a new row.
        assert!(
            validate_project_paths_update(&stored, &[path("/", "all")]).is_err(),
            "an edited row was admitted on the strength of the row it replaced"
        );
        // Fixing the host path is what the message asks for, and it saves.
        assert!(
            validate_project_paths_update(&stored, &[path("/home/u/a", "everything")]).is_ok()
        );
        // Dropping the row entirely is always fine.
        assert!(validate_project_paths_update(&stored, &[]).is_ok());
    }

    #[test]
    fn a_stored_duplicate_may_be_kept_but_not_multiplied() {
        let stored = [path("/home/u/a", "same"), path("/home/u/b", "same")];
        assert!(validate_project_paths_update(&stored, &stored).is_ok());
        // Order must not change the answer.
        let reordered = [stored[1].clone(), stored[0].clone()];
        assert!(validate_project_paths_update(&stored, &reordered).is_ok());
        // A third row taking the same name is new, and refused.
        let more = [
            stored[0].clone(),
            stored[1].clone(),
            path("/home/u/c", "same"),
        ];
        assert!(validate_project_paths_update(&stored, &more).is_err());
        // And a second copy of a name that was unique stays refused.
        let unique = [path("/home/u/a", "a")];
        assert!(validate_project_paths_update(
            &unique,
            &[path("/home/u/a", "a"), path("/home/u/b", "a")]
        )
        .is_err());
    }

    #[test]
    fn the_blank_placeholder_row_is_still_not_an_error_on_either_path() {
        let stored = [path("/home/u/a", "a")];
        let with_placeholder = [path("/home/u/a", "a"), path("", "")];
        assert!(validate_project_paths(&with_placeholder).is_ok());
        assert!(validate_project_paths_update(&stored, &with_placeholder).is_ok());
    }

    // ── The two host paths that had no check at all ───────────────────────

    #[test]
    fn a_filesystem_root_cannot_be_newly_set_as_an_ssh_or_ca_path() {
        for root in ["/", "//", "\\", "C:\\", "c:/", "D:"] {
            assert!(
                validate_mounted_host_path("the SSH key folder", None, Some(root)).is_err(),
                "'{}' was accepted as an SSH key path, which read-only bind-mounts the whole \
                 host filesystem at /tmp/.host-ssh",
                root
            );
            assert!(
                validate_mounted_host_path("the CA certificate path", Some("/etc/ssl"), Some(root))
                    .is_err(),
                "'{}' was accepted as a CA certificate path",
                root
            );
        }
        // A real folder, a cleared value and an absent one are all fine.
        assert!(validate_mounted_host_path("x", None, Some("/home/u/.ssh")).is_ok());
        assert!(validate_mounted_host_path("x", Some("/home/u/.ssh"), None).is_ok());
        assert!(validate_mounted_host_path("x", Some("/home/u/.ssh"), Some("")).is_ok());
    }

    #[test]
    fn an_ssh_path_already_stored_does_not_brick_the_editor_either() {
        // Nothing ever validated this field, so it can hold a root today — and
        // it is mounted on every container start whether or not an unrelated
        // Config save is allowed through.
        assert!(validate_mounted_host_path("x", Some("/"), Some("/")).is_ok());
        assert!(validate_mounted_host_path("x", Some("/"), Some(" / ")).is_ok());
        // Changing it to a different root is a change, and refused.
        assert!(validate_mounted_host_path("x", Some("/"), Some("C:\\")).is_err());
    }
    // ── Fields a generic save does not get to write ───────────────────────

    /// A project as the store holds it, plus the copy the frontend is about to
    /// save back: same record, one unrelated edit, and the flags as they were
    /// when the frontend last loaded it.
    fn stored_and_stale_payload() -> (Project, Project) {
        let mut stored = Project::new("demo".to_string(), Vec::new());
        stored.container_id = Some("abc123".to_string());
        stored.status = ProjectStatus::Running;

        let mut payload = stored.clone();
        payload.container_id = None;
        payload.status = ProjectStatus::Stopped;
        payload
            .renamed_session_names
            .insert("s1".to_string(), "build".to_string());

        (stored, payload)
    }

    /// The regression. The user turns the auth bridge off — the switch calls
    /// `set_auth_bridge_enabled`, which persists `false` and stops the bridge,
    /// and writes nothing back into the frontend's copy of the project. Every
    /// holder of that copy still has `auth_bridge_enabled: true`, and the next
    /// unrelated save (closing a renamed terminal tab) posts it back. That save
    /// must not re-enable the bridge.
    #[test]
    fn a_stale_auth_bridge_flag_in_a_save_cannot_re_enable_a_disabled_bridge() {
        let (mut stored, mut payload) = stored_and_stale_payload();
        stored.auth_bridge_enabled = false;
        payload.auth_bridge_enabled = true;

        restore_store_owned_fields(&mut payload, &stored);

        assert!(
            !payload.auth_bridge_enabled,
            "a save must not be able to turn the bridge back on: the stored value is the user's"
        );
        // The edit the save was actually for still goes through.
        assert_eq!(
            payload.renamed_session_names.get("s1").map(String::as_str),
            Some("build")
        );
    }

    /// The mirror image, and the reason the serde default going to `true`
    /// made this worse: a pre-existing record with no `auth_bridge_enabled`
    /// key reads as enabled, so the stale payload is `true` for every project
    /// that predates the field. A user who has *not* turned the bridge off is
    /// equally entitled to have the store's answer win.
    #[test]
    fn an_enabled_bridge_is_left_enabled_by_the_same_rule() {
        let (mut stored, mut payload) = stored_and_stale_payload();
        stored.auth_bridge_enabled = true;
        payload.auth_bridge_enabled = false;

        restore_store_owned_fields(&mut payload, &stored);

        assert!(payload.auth_bridge_enabled);
    }

    /// The flag that was already restored, kept under test beside the one that
    /// was not — the two are owned by their setters for the same reason and
    /// must not drift apart again.
    #[test]
    fn a_stale_browser_view_flag_cannot_undo_the_panes_toggle_either() {
        let (mut stored, mut payload) = stored_and_stale_payload();
        stored.browser_view_enabled = true;
        payload.browser_view_enabled = false;

        restore_store_owned_fields(&mut payload, &stored);

        assert!(payload.browser_view_enabled);
    }

    #[test]
    fn the_container_handle_status_and_creation_time_still_come_from_the_store() {
        let (stored, mut payload) = stored_and_stale_payload();

        restore_store_owned_fields(&mut payload, &stored);

        assert_eq!(payload.container_id.as_deref(), Some("abc123"));
        assert_eq!(payload.status, ProjectStatus::Running);
        assert_eq!(payload.created_at, stored.created_at);
    }

    /// The marketplace commands own a project's installs and opt-outs; the
    /// Config tab's next unrelated save carries a stale copy of both.
    #[test]
    fn a_stale_save_cannot_undo_a_marketplace_install() {
        use crate::models::marketplace::{ItemKind, MarketplaceInstall, MarketplaceItemRef};
        let (mut stored, mut payload) = stored_and_stale_payload();
        stored.marketplace_installs = vec![MarketplaceInstall {
            marketplace_id: "m1".into(),
            kind: ItemKind::Agent,
            key: "code-reviewer".into(),
            commit: "a".repeat(40),
        }];
        stored.marketplace_disabled = vec![MarketplaceItemRef {
            marketplace_id: "m1".into(),
            kind: ItemKind::Hook,
            key: "h".into(),
        }];

        restore_store_owned_fields(&mut payload, &stored);

        assert_eq!(payload.marketplace_installs, stored.marketplace_installs);
        assert_eq!(payload.marketplace_disabled, stored.marketplace_disabled);
    }

    #[test]
    fn a_save_cannot_change_the_aws_runtime_handles() {
        let (mut stored, mut payload) = stored_and_stale_payload();
        let mut sc = crate::models::AwsWorkspaceConfig::default();
        sc.task_arn = Some("arn:task".into());
        sc.access_point_id = Some("fsap-1".into());
        sc.task_definition_arn = Some("arn:td".into());
        sc.workspace_access_point_id = Some("fsap-w".into());
        stored.aws = Some(sc.clone());
        let mut pc = crate::models::AwsWorkspaceConfig::default();
        pc.cpu = 2048;
        pc.memory_mib = 8192;
        pc.task_arn = Some("evil".into());
        pc.access_point_id = None;
        pc.workspace_access_point_id = None;
        payload.aws = Some(pc);

        restore_store_owned_fields(&mut payload, &stored);

        let a = payload.aws.unwrap();
        assert_eq!(a.task_arn, sc.task_arn);
        assert_eq!(a.access_point_id, sc.access_point_id);
        assert_eq!(a.task_definition_arn, sc.task_definition_arn);
        assert_eq!(a.workspace_access_point_id, Some("fsap-w".into()));
        assert_eq!(a.cpu, 2048, "the edit itself goes through");
    }

    fn host(id: &str) -> crate::models::HostConnection {
        crate::models::HostConnection {
            id: id.into(),
            name: "n".into(),
            kind: crate::models::HostKind::Aws {
                auth: crate::models::AwsAuth::Profile { name: "p".into() },
                default_region: "us-west-2".into(),
            },
        }
    }

    fn aws_project() -> Project {
        let (mut p, _) = stored_and_stale_payload();
        p.status = ProjectStatus::Stopped;
        p.host_id = Some("h1".into());
        p.aws_placement = Some(crate::models::AwsPlacement { region: "us-west-2".into(), environment: "dev".into() });
        p.aws = Some(Default::default());
        p
    }

    #[test]
    fn the_gateway_sidecar_needs_the_openai_backend_and_a_gateway_model() {
        use crate::models::gateway_settings::{GatewayModel, GatewaySettings};
        use crate::models::project::Backend;
        let with_models = GatewaySettings {
            models: vec![GatewayModel { name: "gpt".into(), model_id: "gpt-5".into() }],
            ..Default::default()
        };
        let half = GatewaySettings {
            models: vec![GatewayModel { name: "gpt".into(), model_id: " ".into() }],
            ..Default::default()
        };
        let off = aws_project();
        let mut on = off.clone();
        on.aws.as_mut().unwrap().gateway_sidecar = true;

        // Wrong backend: always refused.
        on.backend = Backend::Anthropic;
        let e = validate_gateway_sidecar_update(&off, &on, &with_models).unwrap_err();
        assert!(e.contains("OpenAI Compatible"), "{e}");
        assert!(validate_gateway_sidecar_update(&on, &on, &with_models).is_err());

        // Turning it on without a complete gateway model row: refused.
        on.backend = Backend::OpenAiCompatible;
        let e = validate_gateway_sidecar_update(&off, &on, &half).unwrap_err();
        assert!(e.contains("Model Gateway"), "{e}");
        assert!(validate_gateway_sidecar_update(&off, &on, &with_models).is_ok());
        // Already on: an unrelated save still goes through.
        assert!(validate_gateway_sidecar_update(&on, &on, &half).is_ok());
        // Off: nothing to check.
        assert!(validate_gateway_sidecar_update(&off, &off, &half).is_ok());

        // EC2 (bridge networking): refused even when it was already on.
        let mut ec2 = on.clone();
        ec2.aws.as_mut().unwrap().launch_type = crate::models::LaunchType::Ec2;
        let e = validate_gateway_sidecar_update(&on, &ec2, &with_models).unwrap_err();
        assert_eq!(e, crate::aws::workspace::EC2_NO_SIDECAR);
        assert!(validate_gateway_sidecar_update(&ec2, &ec2, &with_models).is_err());
        ec2.aws.as_mut().unwrap().gateway_sidecar = false;
        assert!(validate_gateway_sidecar_update(&on, &ec2, &with_models).is_ok());
    }

    #[test]
    fn docker_and_vpn_on_aws_need_the_ec2_launch_type() {
        use crate::models::LaunchType;
        let hosts = vec![host("h1")];
        let stored = aws_project();
        for (docker, vpn) in [(true, false), (false, true)] {
            let mut p = stored.clone();
            p.allow_docker_access = docker;
            p.vpn_support_enabled = vpn;
            assert!(validate_aws_update(&stored, &p, &hosts).is_err());
            // Already stored that way on Fargate: still refused (no grandfathering).
            assert!(validate_aws_update(&p, &p, &hosts).is_err());
            // Ec2 -> Fargate with the flags still on: refused.
            let mut ec2 = p.clone();
            ec2.aws.as_mut().unwrap().launch_type = LaunchType::Ec2;
            assert!(validate_aws_update(&ec2, &ec2, &hosts).is_ok());
            assert!(validate_aws_update(&ec2, &p, &hosts).is_err());
            // Local -> AWS(Fargate) with the flags on: refused.
            let mut local = stored.clone();
            local.host_id = None;
            local.aws_placement = None;
            local.aws = None;
            local.allow_docker_access = docker;
            local.vpn_support_enabled = vpn;
            assert!(validate_aws_update(&local, &p, &hosts).is_err());
        }
    }

    #[test]
    fn a_stored_workspace_access_point_blocks_moving_the_host() {
        let hosts = vec![host("h1"), host("h2")];
        let mut stored = aws_project();
        stored.aws.as_mut().unwrap().workspace_access_point_id = Some("fsap-w".into());
        let mut moved = stored.clone();
        moved.host_id = Some("h2".into());
        assert!(validate_aws_update(&stored, &moved, &hosts).unwrap_err().contains("AWS resources"));
        stored.aws.as_mut().unwrap().workspace_access_point_id = None;
        assert!(validate_aws_update(&stored, &moved, &hosts).is_ok());
    }

    #[test]
    fn host_update_rules() {
        let hosts = vec![host("h1")];
        let local = { let mut p = aws_project(); p.host_id = None; p.aws_placement = None; p.aws = None; p };
        assert!(validate_aws_update(&local, &local, &hosts).is_ok());
        let aws = aws_project();
        assert!(validate_aws_update(&aws, &aws, &hosts).is_ok());
        // moving a stopped project onto a host is fine
        assert!(validate_aws_update(&local, &aws, &hosts).is_ok());
        // unknown connection
        assert!(validate_aws_update(&local, &aws, &[]).unwrap_err().contains("does not exist"));
        // partial triple
        let mut half = aws_project(); half.aws = None;
        assert!(validate_aws_update(&aws, &half, &hosts).is_err());
        let mut half = local.clone(); half.aws = Some(Default::default());
        assert!(validate_aws_update(&local, &half, &hosts).is_err());
        // bad region / environment / workspace
        let mut bad = aws_project(); bad.aws_placement.as_mut().unwrap().region = "nope".into();
        assert!(validate_aws_update(&aws, &bad, &hosts).is_err());
        let mut bad = aws_project(); bad.aws_placement.as_mut().unwrap().environment = "Bad_Env".into();
        assert!(validate_aws_update(&aws, &bad, &hosts).is_err());
        let mut bad = aws_project(); bad.aws.as_mut().unwrap().cpu = 300;
        assert!(validate_aws_update(&aws, &bad, &hosts).is_err());
        // host/placement frozen while not stopped; other edits still fine
        let mut running = aws_project(); running.status = ProjectStatus::Running;
        let mut moved = running.clone(); moved.aws_placement.as_mut().unwrap().environment = "prod".into();
        assert!(validate_aws_update(&running, &moved, &hosts).unwrap_err().contains("Stop the project"));
        let mut moved = running.clone(); moved.host_id = None; moved.aws_placement = None; moved.aws = None;
        assert!(validate_aws_update(&running, &moved, &hosts).is_err());
        let mut edited = running.clone(); edited.aws.as_mut().unwrap().spot = true;
        assert!(validate_aws_update(&running, &edited, &hosts).is_ok());
    }

    #[test]
    fn a_removal_that_keeps_the_saved_files_keeps_their_access_point_and_the_project_in_place() {
        let hosts = vec![host("h1")];
        let mut stored = aws_project();
        stored.aws.as_mut().unwrap().access_point_id = Some("fsap-1".into());
        assert_eq!(access_points_after_removal(&stored, false), (Some("fsap-1".into()), None));
        assert_eq!(access_points_after_removal(&stored, true), (None, None));
        // What the store holds after a keep-the-files removal still blocks a move.
        let mut after = stored.clone();
        let a = after.aws.as_mut().unwrap();
        a.task_arn = None;
        a.task_definition_arn = None;
        a.access_point_id = access_points_after_removal(&stored, false).0;
        let mut local = after.clone();
        local.host_id = None;
        local.aws_placement = None;
        local.aws = None;
        let e = validate_aws_update(&after, &local, &hosts).unwrap_err();
        assert!(e.contains("access point"), "{e}");
        // After a discarding removal it can move.
        after.aws.as_mut().unwrap().access_point_id = access_points_after_removal(&stored, true).0;
        assert!(validate_aws_update(&after, &local, &hosts).is_ok());
    }

    #[test]
    fn a_removal_keeps_or_drops_both_access_points_together() {
        let hosts = vec![host("h1")];
        // EFS switched to Hybrid: the /workspace access point is still stored.
        let mut stored = aws_project();
        let a = stored.aws.as_mut().unwrap();
        a.access_point_id = Some("fsap-1".into());
        a.workspace_access_point_id = Some("fsap-w".into());
        assert_eq!(
            access_points_after_removal(&stored, false),
            (Some("fsap-1".into()), Some("fsap-w".into()))
        );
        assert_eq!(access_points_after_removal(&stored, true), (None, None));
        // Kept: the stored /workspace access point alone still blocks a move.
        let mut after = stored.clone();
        after.aws.as_mut().unwrap().access_point_id = None;
        let mut local = after.clone();
        local.host_id = None;
        local.aws_placement = None;
        local.aws = None;
        assert!(validate_aws_update(&after, &local, &hosts).is_err());
    }

    #[test]
    fn a_project_with_aws_resources_cannot_be_moved_off_its_host() {
        let hosts = vec![host("h1"), host("h2")];
        let mut stored = aws_project();
        stored.aws.as_mut().unwrap().access_point_id = Some("fsap-1".into());
        let mut local = stored.clone();
        local.host_id = None;
        local.aws_placement = None;
        local.aws = None;
        let e = validate_aws_update(&stored, &local, &hosts).unwrap_err();
        assert!(e.contains("remove the workspace's AWS resources first"), "{e}");
        let mut other = stored.clone();
        other.host_id = Some("h2".into());
        assert!(validate_aws_update(&stored, &other, &hosts).is_err());
        let mut moved = stored.clone();
        moved.aws_placement.as_mut().unwrap().environment = "prod".into();
        assert!(validate_aws_update(&stored, &moved, &hosts).is_err());
        for set in [
            |a: &mut crate::models::AwsWorkspaceConfig| a.task_arn = Some("t".into()),
            |a: &mut crate::models::AwsWorkspaceConfig| a.task_definition_arn = Some("td".into()),
        ] {
            let mut st = aws_project();
            set(st.aws.as_mut().unwrap());
            assert!(validate_aws_update(&st, &local, &hosts).is_err());
        }
        // No handles: free to move. Other edits are fine with handles.
        assert!(validate_aws_update(&aws_project(), &local, &hosts).is_ok());
        let mut edited = stored.clone();
        edited.aws.as_mut().unwrap().cpu = 2048;
        edited.aws.as_mut().unwrap().memory_mib = 8192;
        assert!(validate_aws_update(&stored, &edited, &hosts).is_ok());
    }

    #[test]
    fn docker_only_operations_refuse_aws_projects() {
        assert!(refuse_aws(&aws_project(), "Reset").unwrap_err().contains("Reset is not available"));
        let mut local = aws_project();
        local.host_id = None;
        assert!(refuse_aws(&local, "Reset").is_ok());
    }

    #[test]
    fn a_failed_start_with_a_task_left_running_is_not_stopped() {
        let mut p = aws_project();
        assert!(!aws_task_left_after_failed_start(&p));
        p.aws.as_mut().unwrap().task_arn = Some("arn:aws:ecs:r:a:task/c/t".into());
        assert!(aws_task_left_after_failed_start(&p));
        let mut local = p.clone();
        local.host_id = None;
        assert!(!aws_task_left_after_failed_start(&local));
    }

    #[test]
    fn removing_without_the_connection_needs_explicit_confirmation() {
        let e = missing_connection_removal(false).unwrap_err();
        assert!(e.contains("still be running") && e.contains("Settings → Hosts"), "{e}");
        assert!(e.starts_with(AWS_CONNECTION_MISSING));
        assert!(missing_connection_removal(true).is_ok());
        // The frontend keys its second confirm on the same prefix.
        let ts = include_str!("../../../src/lib/types.ts");
        assert!(
            ts.contains(&format!("export const AWS_CONNECTION_MISSING = {:?};", AWS_CONNECTION_MISSING)),
            "lib/types.ts must mirror AWS_CONNECTION_MISSING"
        );
    }

    fn stop_store(status: ProjectStatus) -> (tempfile::TempDir, crate::storage::projects_store::ProjectsStore, String) {
        let mut p = aws_project();
        p.status = status;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage::projects_store::ProjectsStore::over_file_for_test(
            dir.path().join("projects.json"),
            vec![p.clone()],
        );
        (dir, store, p.id)
    }

    #[tokio::test]
    async fn a_failed_push_before_stop_puts_the_status_back_and_records_nothing() {
        use crate::commands::stop_guard::tests::Fake;
        let (_d, store, id) = stop_store(ProjectStatus::Running);
        store.update_status(&id, ProjectStatus::Stopping).unwrap();
        let fake = Fake::new(Ok(("push to origin failed: denied".into(), 1)));
        let e = aws_guard_before_stop(&store, &id, ProjectStatus::Running, Some(&fake), Some(WipChoice::Push), std::time::Duration::from_secs(5), async {})
            .await
            .unwrap_err();
        assert!(e.contains("denied"), "{e}");
        assert!(e.contains("terminals were closed"), "{e}");
        assert_eq!(store.get(&id).unwrap().status, ProjectStatus::Running);
        assert!(fake.markers.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_successful_push_before_stop_records_it_and_leaves_the_stop_going() {
        use crate::commands::stop_guard::tests::Fake;
        let (_d, store, id) = stop_store(ProjectStatus::Running);
        store.update_status(&id, ProjectStatus::Stopping).unwrap();
        let fake = Fake::new(Ok(("pushed".into(), 0)));
        let note = aws_guard_before_stop(&store, &id, ProjectStatus::Running, Some(&fake), Some(WipChoice::Push), std::time::Duration::from_secs(5), async {})
            .await
            .unwrap();
        assert_eq!(note, None);
        assert_eq!(store.get(&id).unwrap().status, ProjectStatus::Stopping, "untouched: the stop goes on");
        assert_eq!(*fake.markers.lock().unwrap(), vec!["pushed".to_string()]);
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_terminals_close_before_the_stop_guard_pushes_or_records_anything() {
        use crate::commands::stop_guard::tests::Fake;
        for wip in [Some(WipChoice::Push), Some(WipChoice::Discard), None] {
            let (_d, store, id) = stop_store(ProjectStatus::Running);
            let fake = Fake::new(Ok(("pushed".into(), 0)));
            let seen_at_close = std::sync::Mutex::new(None);
            aws_guard_before_stop(&store, &id, ProjectStatus::Running, Some(&fake), wip, std::time::Duration::from_secs(5), async {
                *seen_at_close.lock().unwrap() =
                    Some((fake.calls.lock().unwrap().len(), fake.markers.lock().unwrap().len()));
            })
            .await
            .unwrap();
            assert_eq!(*seen_at_close.lock().unwrap(), Some((0, 0)), "{wip:?}: closed first");
        }
        // Stop's own code closes them through that step, not after it.
        let src = include_str!("project_commands.rs");
        let stop = &src[src.find("pub async fn stop_project_container").unwrap()..];
        let stop = &stop[..stop.find("\n}\n").unwrap()];
        let close = stop.find("close_sessions_for_container").unwrap();
        assert!(close < stop.find("aws_guard_before_stop(").unwrap());
        // Closing a tab only detaches a persistent terminal: its tmux server
        // is ended in the same step, before the push's snapshot.
        let end_all = stop.find("persistent::end_all(container)").unwrap();
        assert!(close < end_all && end_all < stop.find("aws_guard_before_stop(").unwrap());
        let close_first = &stop[stop.find("let close_first = async").unwrap()..stop.find("let guarded").unwrap()];
        assert!(close_first.contains("persistent::end_all"), "inside the step that runs first");
        // A stopped task's terminals are gone: forgotten.
        assert!(stop.find("terminal_store::clear").unwrap() > stop.find("stop_project(&project").unwrap());
        assert!(stop.find("auth_bridge.stop").unwrap() < stop.find("aws_guard_before_stop(").unwrap());
    }

    #[test]
    fn a_new_aws_project_takes_repos_not_folders_and_no_runtime_handles() {
        let hosts = vec![host("h1")];
        let place = || Some(AwsPlacement { region: "us-west-2".into(), environment: "dev".into() });
        let cfg = AwsWorkspaceConfig {
            task_arn: Some("arn:forged".into()),
            access_point_id: Some("fsap-forged".into()),
            repos: vec![crate::models::RepoSource { url: "https://h/r.git".into(), branch: None, folder: "r".into() }],
            ..Default::default()
        };
        let p = new_project("a".into(), vec![], Some("h1".into()), place(), Some(cfg.clone()), &hosts).unwrap();
        assert!(p.is_aws() && p.paths.is_empty());
        let a = p.aws.unwrap();
        assert_eq!((a.task_arn, a.access_point_id, a.task_definition_arn), (None, None, None));
        assert_eq!(a.repos.len(), 1);
        // folders are refused, so are half placements, unknown hosts and invalid configs
        let folder = vec![ProjectPath { host_path: "/x".into(), mount_name: "x".into() }];
        assert!(new_project("a".into(), folder, Some("h1".into()), place(), Some(cfg.clone()), &hosts).is_err());
        assert!(new_project("a".into(), vec![], Some("h1".into()), None, Some(cfg.clone()), &hosts).is_err());
        assert!(new_project("a".into(), vec![], Some("nope".into()), place(), Some(cfg.clone()), &hosts).is_err());
        let bad = AwsWorkspaceConfig { cpu: 256, memory_mib: 8192, ..Default::default() };
        let e = new_project("a".into(), vec![], Some("h1".into()), place(), Some(bad), &hosts).unwrap_err();
        assert!(e.contains("not valid"), "{e}");
        // a local project still needs a folder
        assert!(new_project("a".into(), vec![], None, None, None, &hosts).is_err());
    }

    #[test]
    fn aws_resources_are_removable_only_from_a_stopped_aws_project() {
        let mut p = aws_project();
        assert!(check_aws_resources_removable(&p).is_ok());
        p.status = ProjectStatus::Running;
        assert!(check_aws_resources_removable(&p).unwrap_err().contains("Stop"));
        p.status = ProjectStatus::Error;
        assert!(check_aws_resources_removable(&p).is_err());
        let mut local = aws_project();
        local.host_id = None;
        assert!(check_aws_resources_removable(&local).is_err());
    }

    /// The text of `fn name` in this file, up to the next top-level item.
    fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("{name} missing"));
        let rest = &src[start..];
        let end = rest.find("\n}\n").unwrap();
        &rest[..end]
    }

    #[test]
    fn the_workspace_follower_is_spawned_after_the_start_succeeds_and_only_for_aws() {
        // Ruling R5: the start ends after "Connecting…" (Running, lock
        // released when the command returns); the clone/setup follow runs
        // in the background and never inside the start.
        let src = include_str!("project_commands.rs");
        let start = fn_body(src, "start_project_container_locked");
        let running = start
            .find("update_status(&project_id, ProjectStatus::Running)")
            .expect("the start sets Running");
        let spawn = start.find("aws_host::spawn_follow(").expect("the start spawns the follower");
        assert!(spawn > running, "the follower is spawned only after the project is Running");
        assert_eq!(start.matches("spawn_follow(").count(), 1);
        let guard = start[..spawn].rfind("if project.is_aws() {").expect("AWS-only");
        assert!(start[guard..spawn].lines().count() <= 4, "the spawn sits right in the AWS guard");
        assert!(!start.contains("follow_workspace_status"), "no follow inside the start");
        // Docker: `spawn_follow` itself also refuses a local project
        // (`status::tests::a_local_project_has_no_workspace_status_and_no_follower`).
    }

    #[test]
    fn every_connect_of_a_copy_at_connect_project_copies_the_credentials_in() {
        // Q2: a start (new task or attach) and the background re-attach at
        // app start both push; a failure is a `workspace-warning`.
        let src = include_str!("project_commands.rs");
        let start = fn_body(src, "start_project_container_locked");
        let running = start.find("update_status(&project_id, ProjectStatus::Running)").unwrap();
        let push = start.find("aws_host::spawn_connect_push(").expect("the start pushes");
        assert!(push > running, "only once the workspace is connected and Running");
        let guard = start[..push].rfind("if project.is_aws() {").expect("AWS-only");
        assert!(start[guard..push].lines().count() <= 4);
        assert!(start[push..].starts_with("aws_host::spawn_connect_push(&project, &settings, move |detail| {\n            emit_connect_warning("));
        let reconcile = fn_body(src, "reconcile_aws_projects");
        assert!(reconcile.contains("emit_connect_warning(&handle, &id, &name, &detail)"));
        assert!(reconcile.contains("aws_host::reconcile(\n                    &project,\n                    &settings,\n                    store,\n                    on_connect_warning,"));
    }

    #[test]
    fn an_aws_project_refuses_new_udp_and_reserved_mappings_and_a_local_one_does_not() {
        let hosts = vec![host("h1")];
        let udp = crate::models::PortMapping {
            host_port: 5353,
            container_port: 5353,
            protocol: "udp".into(),
        };
        let stored = aws_project();
        let mut aws = aws_project();
        aws.port_mappings = vec![udp.clone()];
        let e = validate_aws_update(&stored, &aws, &hosts).unwrap_err();
        assert!(e.contains("only TCP"), "{e}");
        // A stored UDP row does not block an unrelated save (it is skipped,
        // with a warning, at connect).
        assert!(validate_aws_update(&aws, &aws, &hosts).is_ok());
        // Moving a local project with one to AWS checks everything.
        let (mut local, _) = stored_and_stale_payload();
        local.port_mappings = vec![udp.clone()];
        assert!(validate_aws_update(&local, &aws, &hosts).unwrap_err().contains("only TCP"));
        aws.port_mappings[0].container_port = crate::host::ssm::AGENT_PORT;
        aws.port_mappings[0].protocol = "tcp".into();
        assert!(validate_aws_update(&stored, &aws, &hosts).is_err());
        aws.port_mappings[0].container_port = 3000;
        assert!(validate_aws_update(&stored, &aws, &hosts).is_ok());

        // Docker publishes UDP itself: a local project is not checked.
        assert!(validate_aws_update(&local, &local, &hosts).is_ok());
    }

    #[test]
    fn every_connect_of_an_aws_project_opens_its_port_mappings() {
        // Q6: the start (after Running), the background re-attach, and a save
        // of the mappings while connected; a failure is a `workspace-warning`.
        let src = include_str!("project_commands.rs");
        let start = fn_body(src, "start_project_container_locked");
        let running = start.find("update_status(&project_id, ProjectStatus::Running)").unwrap();
        let open = start
            .find("port_forwards::open_for_project(&state.projects_store, &project_id, Some(warn))")
            .expect("the start opens them");
        assert!(open > running);
        let guard = start[..open].rfind("if project.is_aws() {").expect("AWS-only");
        assert!(start[guard..open].lines().count() <= 3);
        assert!(start[guard..open].contains("let warn = ports_warner(&app_handle, &project_id, &project.name);"));
        assert!(start[open..].lines().nth(1).unwrap().contains("emit_ports_warning("));
        let update = fn_body(src, "update_project");
        assert!(update.contains("port_forwards::open_for_project(&state.projects_store, &saved.id, Some(warn))"));
        let reconcile = fn_body(src, "reconcile_aws_projects");
        assert!(reconcile.contains("on_ports_warning,"));
        assert!(reconcile.contains("emit_ports_warning(&ports_handle, &ports_id, &ports_name, &detail)"));
        let aws_host = include_str!("../host/aws_host.rs");
        let reattached = aws_host.find("Ok(true) => {").unwrap();
        let opened = aws_host.find("port_forwards::open_for_project(&store, &project.id, Some(warn.clone()))").unwrap();
        let pushed = aws_host[reattached..].find("connect::apply_connect(").unwrap() + reattached;
        assert!(reattached < opened && opened < pushed);
    }

    #[test]
    fn stop_ends_the_follower_before_it_stops_the_task() {
        let src = include_str!("project_commands.rs");
        let stop = fn_body(src, "stop_project_container");
        let cancel = stop.find("tunnels::cancel_follow(&project_id)").expect("stop cancels the follower");
        let task = stop.find(".stop_project(&project, &settings)").expect("stop stops the task");
        assert!(cancel < task);
        // Stop's own claim never waits on the follower: it holds none
        // (`status::tests::the_follower_takes_no_project_lock`).
    }

}
