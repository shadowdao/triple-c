//! The VMs that a live test has made, in a file beside its rules, so that they
//! can be found and proven after a run that was killed.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use triple_c_web::proxmox;
use triple_c_web::systems::SystemId;
use url::Url;
use uuid::Uuid;

pub const MADE: &str = "live-made.json";
const LOCK: &str = "live-made.lock";

/// A VM, and what proves that it is that of a live test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub vmid: u32,
    pub installation: Uuid,
    pub system: Uuid,
    /// When its clone was asked for.
    pub sent: DateTime<Utc>,
    /// Whether Proxmox has said that it makes it.
    pub is_answered: bool,
}

impl Entry {
    /// The VM that `description` belongs to, if it is one of this service's. It
    /// has no VMID yet.
    pub fn described(description: &str) -> Option<Entry> {
        let mut ids = description.split(' ').filter_map(|word| word.parse().ok());
        let (system, installation) = (ids.next()?, ids.next()?);
        let is_it = description == proxmox::description(installation, SystemId(system));
        is_it.then(|| Entry {
            vmid: 0,
            installation,
            system,
            sent: Utc::now(),
            is_answered: false,
        })
    }

    pub fn description(&self) -> String {
        proxmox::description(self.installation, SystemId(self.system))
    }

    pub fn tags(&self) -> String {
        proxmox::tags(self.installation, SystemId(self.system)).join(";")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    /// Where they are: elsewhere the same VMIDs are others.
    url: Url,
    node: String,
    pool: String,
    vms: Vec<Entry>,
}

pub struct Journal {
    directory: PathBuf,
    url: Url,
    node: String,
    pool: String,
    /// Those of an earlier run.
    pub vms: Vec<Entry>,
    /// Held as long as this is: one run at a time.
    lock: File,
}

impl Journal {
    /// Of the runs with the rules in `directory`. No error quotes the file.
    pub fn open(directory: &Path, url: &Url, node: &str, pool: &str) -> Result<Journal, String> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(directory.join(LOCK));
        let lock = lock.map_err(|_| format!("cannot open {LOCK}"))?;
        lock.try_lock()
            .map_err(|_| "another live test runs with these rules")?;
        let mut journal = Journal {
            directory: directory.into(),
            url: url.clone(),
            node: node.into(),
            pool: pool.into(),
            vms: Vec::new(),
            lock,
        };
        let text = match std::fs::read_to_string(directory.join(MADE)) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(journal),
            Err(_) => return Err(format!("cannot read {MADE}")),
        };
        let content: Content =
            serde_json::from_str(&text).map_err(|_| format!("{MADE} cannot be understood"))?;
        let is_here = content.url == *url && content.node == node && content.pool == pool;
        if !content.vms.is_empty() && !is_here {
            return Err(format!("{MADE} names VMs on another Proxmox"));
        }
        journal.vms = content.vms;
        Ok(journal)
    }

    pub fn is_empty(&self) -> bool {
        self.vms.is_empty()
    }

    /// As when the process ends.
    pub fn close(&self) {
        self.lock.unlock().expect("cannot unlock");
    }

    /// Replaces the file, and returns once it is on the disk.
    pub fn save(&self, vms: Vec<Entry>) -> Result<(), String> {
        let content = Content {
            url: self.url.clone(),
            node: self.node.clone(),
            pool: self.pool.clone(),
            vms,
        };
        let write = || -> std::io::Result<()> {
            let new = self.directory.join(format!("{MADE}.new"));
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(&serde_json::to_vec_pretty(&content)?)?;
            file.sync_all()?;
            std::fs::rename(&new, self.directory.join(MADE))?;
            File::open(&self.directory)?.sync_all()
        };
        write().map_err(|_| format!("cannot write {MADE}"))
    }
}
