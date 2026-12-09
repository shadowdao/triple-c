//! A persistent id for this Triple-C install (triple-c#89 review).
//!
//! One Docker daemon can serve more than one install: Windows and WSL builds,
//! two Linux users, or a development build running inside a Triple-C
//! container against the host's socket. Each has its own `projects.json`, so
//! to install B an idle project of install A looks exactly like an orphan.
//! New home and config volumes are therefore labelled with the id of the
//! install that created them (`docker::disk::orphans::LABEL_INSTALL_ID`), and
//! orphan detection never lists a volume another install labelled.
//!
//! Generated once, kept in `<data_dir>/triple-c/install-id`. Not a secret: it
//! sits in a Docker label anyone with the socket can read.

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

static INSTALL_ID: OnceLock<Option<String>> = OnceLock::new();

/// This install's id, created on first use. `None` only when the data
/// directory cannot be found or written — volumes are then left unlabelled,
/// which the orphan rules already handle.
pub fn get() -> Option<String> {
    INSTALL_ID
        .get_or_init(|| {
            let dir = dirs::data_dir()?.join("triple-c");
            match get_or_create_in(&dir) {
                Ok(id) => Some(id),
                Err(e) => {
                    log::warn!("Could not read or create this install's id: {}", e);
                    None
                }
            }
        })
        .clone()
}

/// Read `<dir>/install-id`, or write a fresh UUID there. A file holding
/// something that is not a UUID is replaced rather than trusted.
pub fn get_or_create_in(dir: &Path) -> Result<String, String> {
    let path = dir.join("install-id");
    if let Ok(existing) = fs::read_to_string(&path) {
        let existing = existing.trim();
        if uuid::Uuid::parse_str(existing).is_ok() {
            return Ok(existing.to_string());
        }
    }
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create {}: {}", dir.display(), e))?;
    let id = uuid::Uuid::new_v4().to_string();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &id).map_err(|e| format!("Failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("Failed to write {}: {}", path.display(), e))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_created_once_and_then_reused() {
        let dir = std::env::temp_dir().join(format!("tctest-install-id-{}", uuid::Uuid::new_v4().simple()));
        let first = get_or_create_in(&dir).unwrap();
        assert!(uuid::Uuid::parse_str(&first).is_ok());
        assert_eq!(get_or_create_in(&dir).unwrap(), first);
        // A damaged file is replaced, not trusted.
        fs::write(dir.join("install-id"), "not an id").unwrap();
        let replaced = get_or_create_in(&dir).unwrap();
        assert_ne!(replaced, first);
        assert!(uuid::Uuid::parse_str(&replaced).is_ok());
        fs::remove_dir_all(&dir).ok();
    }
}
