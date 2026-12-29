//! Where copies under way lie on this computer: `<data_local_dir>/triple-c/moves/`,
//! a folder for each project. The app chooses it; no path of it comes from the
//! page or goes there. Whole conversations are in it, so only the user can
//! read it, and nothing stays longer than it is needed: a bundle goes once the
//! system has it, the folder at the end of the copy or with the project, and
//! what a crash left at a later start of the app.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::error::MoveError;

const PART: &str = ".part";
/// Whoever copies the project holds a lock on it, also against other windows of
/// the app. The file itself stays: with a new one, two could hold "the" lock.
pub const LOCK: &str = "lock";
/// What came of the copy, until somebody has closed it.
pub const DONE: &str = "done.json";
/// The service forgets a copy after 7 days without a sign.
const FORGOTTEN: Duration = Duration::from_secs(8 * 24 * 3600);
/// A second copy of the app may be at work on a younger one.
const PART_LEFT: Duration = Duration::from_secs(24 * 3600);

pub fn root() -> Result<PathBuf, MoveError> {
    // On Windows `data_dir` can be copied to a server of the company.
    let data = dirs::data_local_dir().ok_or(MoveError::Disk {
        kind: "no data folder".to_string(),
    })?;
    Ok(data.join("triple-c").join("moves"))
}

/// The folder of one project.
#[derive(Debug, Clone)]
pub struct Folder(PathBuf);

impl Folder {
    /// Project IDs are UUIDs, but could come from the page.
    pub fn of(root: &Path, project_id: &str) -> Result<Folder, MoveError> {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if project_id.is_empty() || project_id.len() > 64 || !project_id.chars().all(is_plain) {
            return Err(MoveError::NoCopy);
        }
        Ok(Folder(root.join(project_id)))
    }

    pub fn make(&self) -> Result<(), MoveError> {
        fs::create_dir_all(&self.0)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let only_me = || fs::Permissions::from_mode(0o700);
            if let Some(root) = self.0.parent() {
                fs::set_permissions(root, only_me())?;
            }
            fs::set_permissions(&self.0, only_me())?;
        }
        Ok(())
    }

    /// A new file, which is removed again unless it is kept.
    pub fn part(&self) -> Result<Part, MoveError> {
        let path = self
            .0
            .join(format!("{}{PART}", uuid::Uuid::new_v4().simple()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok(Part { path, file })
    }

    pub fn open(&self, name: &str) -> Result<Option<File>, MoveError> {
        match File::open(self.0.join(name)) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// After a crash at any point it is there as before or as a whole.
    pub fn save(&self, name: &str, value: &impl Serialize) -> Result<(), MoveError> {
        let mut part = self.part()?;
        let data = serde_json::to_vec(value).map_err(|_| MoveError::Unexpected)?;
        part.file.write_all(&data)?;
        part.file.sync_all()?;
        part.keep(self, name)
    }

    /// None if it is not there, or damaged.
    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, MoveError> {
        let Some(file) = self.open(name)? else {
            return Ok(None);
        };
        Ok(serde_json::from_reader(std::io::BufReader::new(file)).ok())
    }

    pub fn exists(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }

    pub fn remove(&self, name: &str) -> Result<(), MoveError> {
        gone(fs::remove_file(self.0.join(name)))
    }

    /// Everything but the lock.
    pub fn clear(&self) -> Result<(), MoveError> {
        self.clear_but(&[])
    }

    pub fn clear_but(&self, kept: &[&str]) -> Result<(), MoveError> {
        let files = match fs::read_dir(&self.0) {
            Ok(files) => files,
            Err(error) => return gone(Err(error)),
        };
        let mut is_empty = true;
        for file in files {
            let file = file?;
            if file.file_name() == LOCK || kept.iter().any(|kept| file.file_name() == *kept) {
                is_empty = false;
            } else if file.file_type()?.is_dir() {
                gone(fs::remove_dir_all(file.path()))?;
            } else {
                gone(fs::remove_file(file.path()))?;
            }
        }
        if is_empty {
            gone(fs::remove_dir(&self.0))?;
        }
        Ok(())
    }

    /// The project itself goes.
    pub fn remove_all(&self) -> Result<(), MoveError> {
        gone(fs::remove_dir_all(&self.0))
    }

    /// None if somebody else holds it.
    pub fn hold(&self) -> Result<Option<Hold>, MoveError> {
        self.make()?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(self.0.join(LOCK))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Hold(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Whether somebody holds it now, also this window.
    pub fn is_held(&self) -> bool {
        let Ok(Some(file)) = self.open(LOCK) else {
            return false;
        };
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(error) => matches!(error, TryLockError::WouldBlock),
        }
    }
}

/// The system releases it when the program ends, however it ends.
#[must_use = "the lock is released as soon as this is dropped"]
#[derive(Debug)]
pub struct Hold(File);

impl Drop for Hold {
    fn drop(&mut self) {
        // Not only by closing it: a program that is just being started may
        // still have a copy of the open file.
        let _ = self.0.unlock();
    }
}

fn gone(result: std::io::Result<()>) -> Result<(), MoveError> {
    match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub struct Part {
    path: PathBuf,
    pub file: File,
}

impl Part {
    pub fn keep(mut self, folder: &Folder, name: &str) -> Result<(), MoveError> {
        fs::rename(&self.path, folder.0.join(name))?;
        // Nothing to remove any more.
        self.path = PathBuf::new();
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes copies that nobody comes back for, and half files of a crash.
pub fn sweep(root: &Path, now: SystemTime) -> usize {
    let mut removed = 0;
    let age = |path: &Path| {
        let time = fs::symlink_metadata(path)
            .and_then(|there| there.modified())
            .ok()?;
        now.duration_since(time).ok()
    };
    for project in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = project.path();
        // Not through a link.
        if !project.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let folder = Folder(path.clone());
        // Somebody waits for a system for long, or has not seen yet what came of it.
        if folder.is_held() || folder.exists(DONE) {
            continue;
        }
        let files: Vec<PathBuf> = fs::read_dir(&path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|file| file.path())
            .collect();
        // One that cannot be read counts as new.
        let youngest = files
            .iter()
            .chain([&path])
            .map(|file| age(file).unwrap_or_default())
            .min();
        if youngest.is_some_and(|age| age > FORGOTTEN) {
            removed += usize::from(fs::remove_dir_all(&path).is_ok());
            continue;
        }
        for file in files {
            let is_part = file.to_string_lossy().ends_with(PART);
            if is_part && age(&file).is_some_and(|age| age > PART_LEFT) {
                removed += usize::from(fs::remove_file(&file).is_ok());
            }
        }
    }
    removed
}
