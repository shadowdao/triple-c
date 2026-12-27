//! What goes to Proxmox and comes from it. What becomes part of a path or of a
//! list of options is checked when it is made.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Says what is malformed, and never quotes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "this is not {}", self.0)
    }
}

impl std::error::Error for Malformed {}

/// The number of a guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct Vmid(u32);

impl Vmid {
    pub fn new(number: i64) -> Result<Vmid, Malformed> {
        match number {
            100..=999_999_999 => Ok(Vmid(number as u32)),
            _ => Err(Malformed("a VMID, which is from 100 to 999999999")),
        }
    }

    pub fn get(self) -> u32 {
        self.0
    }

    /// As the database keeps it.
    pub fn as_i32(self) -> i32 {
        self.0 as i32
    }
}

impl TryFrom<i64> for Vmid {
    type Error = Malformed;

    fn try_from(number: i64) -> Result<Vmid, Malformed> {
        Vmid::new(number)
    }
}

impl From<Vmid> for i64 {
    fn from(vmid: Vmid) -> i64 {
        vmid.0.into()
    }
}

impl fmt::Display for Vmid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A text that is known to look like what it is called.
macro_rules! checked_text {
    ($(#[$doc:meta])* $name:ident, $what:literal, $check:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn new(text: impl Into<String>) -> Result<$name, Malformed> {
                let text = text.into();
                let check: fn(&str) -> bool = $check;
                match check(&text) {
                    true => Ok($name(text)),
                    false => Err(Malformed($what)),
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = Malformed;

            fn try_from(text: String) -> Result<$name, Malformed> {
                $name::new(text)
            }
        }

        impl From<$name> for String {
            fn from(checked: $name) -> String {
                checked.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

fn is_made_of(text: &str, most: usize, besides: &str) -> bool {
    (1..=most).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || besides.contains(c))
}

fn starts_and_ends_alphanumeric(text: &str) -> bool {
    let is_alphanumeric = |c: char| c.is_ascii_alphanumeric();
    text.starts_with(is_alphanumeric) && text.ends_with(is_alphanumeric)
}

fn is_storage(text: &str) -> bool {
    is_made_of(text, 100, "-_.")
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && starts_and_ends_alphanumeric(text)
}

fn is_volume(text: &str) -> bool {
    let Some((storage, name)) = text.split_once(':') else {
        return false;
    };
    // `/` is in the names of linked clones.
    let has_parts = |part: &str| !part.is_empty() && !part.chars().all(|c| c == '.');
    is_storage(storage) && is_made_of(name, 500, "-_./+") && name.split('/').all(has_parts)
}

checked_text!(NodeName, "the name of a Proxmox node", |text| is_made_of(
    text, 63, "-"
)
    && starts_and_ends_alphanumeric(text));
checked_text!(StorageId, "the name of a Proxmox storage", is_storage);
checked_text!(BridgeName, "the name of a bridge", |text| is_made_of(
    text, 15, "-_."
) && text
    .starts_with(|c: char| c.is_ascii_alphabetic()));
checked_text!(
    /// A disk on a storage, such as `local-zfs:vm-100-disk-0`.
    VolumeId,
    "the name of a volume",
    is_volume
);

impl VolumeId {
    /// The storage that it is on.
    pub fn storage(&self) -> StorageId {
        let (storage, _) = self.0.split_once(':').expect("a volume names its storage");
        StorageId(storage.into())
    }
}
checked_text!(
    /// Names a task.
    Upid,
    "the name of a task",
    |text| text.starts_with("UPID:") && is_made_of(text, 500, ":@!-_.")
);
checked_text!(
    /// Of a guest's configuration. It changes with every change to that.
    Digest,
    "a digest",
    |text| text.len() == 40 && is_made_of(text, 40, "")
);
checked_text!(Mac, "a MAC address", |text| {
    let is_byte = |part: &str| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit());
    text.split(':').count() == 6 && text.split(':').all(is_byte)
});

/// What the service proves itself with at Proxmox: `user@realm!name=uuid`.
#[derive(Clone)]
pub struct ApiToken(Zeroizing<String>);

impl ApiToken {
    /// The error does not quote what was given.
    pub fn parse(text: &str) -> Result<ApiToken, Malformed> {
        let is_token = || {
            let (id, secret) = text.split_once('=')?;
            let (user, name) = id.split_once('!')?;
            let (user, realm) = user.rsplit_once('@')?;
            let is_uuid = secret.len() == 36 && Uuid::parse_str(secret).is_ok();
            let is_known = is_made_of(user, 64, "-_.@+")
                && is_made_of(realm, 32, "-_.")
                && is_made_of(name, 128, "-_.");
            (is_uuid && is_known).then_some(())
        };
        match is_token() {
            Some(()) => Ok(ApiToken(Zeroizing::new(text.into()))),
            None => Err(Malformed("an API token of the form user@realm!name=uuid")),
        }
    }

    /// For the header of a request, and for sealing. For nothing else.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// Whether `text` holds the token's secret or the beginning or end of it,
    /// however its letters and dashes are written.
    pub(super) fn is_in(&self, text: &str) -> bool {
        let plain = |text: &str| {
            let lower = Zeroizing::new(text.to_ascii_lowercase());
            let mut plain = Zeroizing::new(String::with_capacity(lower.len()));
            let undashed = Zeroizing::new(lower.replace("%2d", "").replace("\\u002d", ""));
            plain.extend(undashed.chars().filter(char::is_ascii_alphanumeric));
            plain
        };
        let secret = plain(self.0.split_once('=').map_or("", |(_, secret)| secret));
        let text = plain(text);
        text.contains(&secret[..8]) || text.contains(&secret[20..])
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    /// All of it, such as `9.3.1`.
    pub text: String,
}

impl Version {
    pub(super) fn read(answer: &Value) -> Option<Version> {
        let text = answer["version"].as_str()?;
        let (major, _) = text.split_once('.')?;
        is_made_of(text, 40, ".-~+").then_some(())?;
        Some(Version {
            major: major.parse().ok()?,
            text: text.into(),
        })
    }
}

/// The token's privileges by path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions(pub BTreeMap<String, BTreeSet<String>>);

impl Permissions {
    pub(super) fn read(answer: &Value) -> Option<Permissions> {
        // Without any, Perl may write an empty list.
        if answer.as_array().is_some_and(Vec::is_empty) {
            return Some(Permissions::default());
        }
        let paths = answer.as_object()?.iter().map(|(path, privileges)| {
            let names = privileges.as_object()?.keys().cloned().collect();
            Some((path.clone(), names))
        });
        paths.collect::<Option<_>>().map(Permissions)
    }

    pub fn has(&self, path: &str, privilege: &str) -> bool {
        self.0
            .get(path)
            .is_some_and(|privileges| privileges.contains(privilege))
    }
}

/// Which tags the token may set, as far as it may know that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRules {
    /// Of `user-tag-access`: `free` if any tag may be set that is not registered.
    /// `None` is as good as `free` for who has `Sys.Audit` on `/`; others are
    /// not told.
    pub user_allow: Option<String>,
    /// Those that may be set in any case. Tags of guests that the token sees are
    /// among them, unless the rules forbid them.
    pub allowed: BTreeSet<String>,
}

impl TagRules {
    pub(super) fn read(answer: &Value) -> Option<TagRules> {
        let user_allow = answer["user-tag-access"]["user-allow"].as_str();
        let is_known = |rule: &str| ["free", "existing", "list", "none"].contains(&rule);
        let allowed = match &answer["allowed-tags"] {
            Value::Null => BTreeSet::new(),
            tags => tags
                .as_array()?
                .iter()
                .map(|tag| tag.as_str().map(String::from))
                .collect::<Option<_>>()?,
        };
        Some(TagRules {
            user_allow: match user_allow {
                Some(rule) if is_known(rule) => Some(rule.into()),
                Some(_) => return None,
                None => None,
            },
            allowed,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Running,
    Stopped,
    /// Its node has not said anything lately.
    Unknown,
}

impl Power {
    pub(super) fn read(status: &Value) -> Power {
        match status.as_str() {
            Some("running") => Power::Running,
            Some("stopped") => Power::Stopped,
            _ => Power::Unknown,
        }
    }
}

/// A guest in the cluster's list, which has only those the token may see.
/// Whether it is a template is not here: Proxmox knows that only from what the
/// node last broadcast, and says nothing if that is missing.
/// [`VmConfig::is_template`] is always there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub vmid: Vmid,
    pub node: NodeName,
    pub name: Option<String>,
    /// Up to some 10 seconds old. [`super::Proxmox::power`] asks for it now.
    pub power: Power,
    pub tags: BTreeSet<String>,
    pub pool: Option<String>,
    /// Whether it is a Proxmox container rather than a VM.
    pub is_container: bool,
}

impl Listed {
    pub(super) fn read(entry: &Value) -> Option<Listed> {
        Some(Listed {
            vmid: Vmid::new(number(&entry["vmid"])?).ok()?,
            node: NodeName::new(entry["node"].as_str()?).ok()?,
            name: text(&entry["name"]),
            power: Power::read(&entry["status"]),
            tags: tags(&entry["tags"]),
            pool: text(&entry["pool"]),
            is_container: entry["type"] != "qemu",
        })
    }
}

/// A drive of a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    /// `None` if there is none, or none that a storage of Proxmox holds.
    pub volume: Option<VolumeId>,
    pub is_cloud_init: bool,
    pub options: BTreeMap<String, String>,
}

impl Disk {
    fn read(value: &str) -> Disk {
        let mut volume = None;
        let mut options = BTreeMap::new();
        for part in value.split(',') {
            match part.split_once('=') {
                Some(("file", file)) => volume = Some(file),
                Some((name, value)) => {
                    options.insert(name.to_owned(), value.to_owned());
                }
                None => volume = Some(part),
            }
        }
        let volume = volume.and_then(|volume| VolumeId::new(volume).ok());
        Disk {
            is_cloud_init: volume.as_ref().is_some_and(is_cloud_init),
            volume,
            options,
        }
    }
}

/// By its name, which is how Proxmox tells too.
fn is_cloud_init(volume: &VolumeId) -> bool {
    let name = volume.as_str().rsplit([':', '/']).next();
    let name = name.unwrap_or_default();
    let name = name.split_once('.').map_or(name, |(name, _)| name);
    let of_guest = name
        .strip_prefix("vm-")
        .and_then(|rest| rest.split_once('-'));
    match of_guest {
        Some((vmid, rest)) => rest == "cloudinit" && vmid.chars().all(|c| c.is_ascii_digit()),
        None => name == "cloudinit",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net0 {
    pub mac: Mac,
    pub bridge: Option<BridgeName>,
    /// The VLAN that it is in.
    pub tag: Option<u16>,
    /// The VLANs that the VM may use itself, such as `5;10-12`.
    pub trunks: Option<String>,
    pub firewall: bool,
}

impl Net0 {
    fn read(value: &str) -> Option<Net0> {
        let options: BTreeMap<&str, &str> = value
            .split(',')
            .filter_map(|part| part.split_once('='))
            .collect();
        let is_vlan = |tag: &u16| (1..=4094).contains(tag);
        let tag = options
            .get("tag")
            .map(|tag| tag.parse().ok().filter(is_vlan));
        let trunks = options.get("trunks").map(|trunks| {
            let is_plain = trunks
                .chars()
                .all(|c| c.is_ascii_digit() || ";-".contains(c));
            is_plain.then(|| trunks.to_string())
        });
        const MODELS: [&str; 5] = ["virtio", "e1000", "e1000e", "rtl8139", "vmxnet3"];
        let mac = MODELS.iter().find_map(|model| options.get(model));
        Some(Net0 {
            mac: Mac::new(*mac.or(options.get("macaddr"))?).ok()?,
            bridge: options
                .get("bridge")
                .and_then(|bridge| BridgeName::new(*bridge).ok()),
            // One that is not understood is not left out.
            tag: tag.map_or(Some(None), |tag| tag.map(Some))?,
            trunks: trunks.map_or(Some(None), |trunks| trunks.map(Some))?,
            firewall: options.get("firewall") == Some(&"1"),
        })
    }
}

/// A VM's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmConfig {
    pub digest: Digest,
    /// Without space at its end.
    pub description: String,
    pub tags: BTreeSet<String>,
    /// What Proxmox is doing with the VM, such as `clone`.
    pub lock: Option<String>,
    /// What Proxmox makes anew with each clone, and at the very end of each rollback
    /// (`__snapshot_rollback_hook` in `QemuConfig.pm`). `None` if it does not.
    pub generation: Option<String>,
    pub is_protected: bool,
    pub is_template: bool,
    /// Whether Proxmox may talk to the guest agent.
    pub has_agent: bool,
    /// Every drive by its slot, such as `scsi0`. A change that waits for the VM
    /// to stop is here too, as `scsi2 (pending)`: destroying the VM would
    /// destroy that disk as well.
    pub disks: BTreeMap<String, Disk>,
    /// Volumes that belong to the VM and are in no slot, by `unused0` and so on.
    pub unused: BTreeMap<String, VolumeId>,
    /// The settings with a change, or a removal, that is written but not made
    /// yet. The next start makes all of them, and while the VM is off so does
    /// the next change to anything.
    pub pending: BTreeSet<String>,
    /// `None` also if it is not understood.
    pub net0: Option<Net0>,
    /// Whether there is a first network card that `net0` cannot say all of.
    pub(super) has_odd_net0: bool,
    /// The settings, also pending ones, that give the VM what no system may
    /// have: another network card, which our firewall does not cover; a device,
    /// a file or a program of the host; or a start of its own.
    pub extras: BTreeSet<String>,
}

impl VmConfig {
    /// `now` is what applies, and `later` what will once pending changes are
    /// made. `None` if this is no configuration.
    pub(super) fn read(now: &Map<String, Value>, later: &Map<String, Value>) -> Option<VmConfig> {
        let get = |name: &str| now.get(name).and_then(text);
        let mut disks = BTreeMap::new();
        let mut unused = BTreeMap::new();
        for (slot, value) in now.iter().filter(|(slot, _)| is_drive(slot)) {
            let disk = Disk::read(&text(value)?);
            match (slot.starts_with("unused"), &disk.volume) {
                (true, Some(volume)) => {
                    unused.insert(slot.clone(), volume.clone());
                }
                // One that is not understood is not left out.
                _ => {
                    disks.insert(slot.clone(), disk);
                }
            }
        }
        for (slot, value) in later.iter().filter(|(slot, _)| is_drive(slot)) {
            let disk = Disk::read(&text(value)?);
            let before = now.get(slot).and_then(text);
            if before.is_none_or(|before| Disk::read(&before).volume != disk.volume) {
                disks.insert(format!("{slot} (pending)"), disk);
            }
        }
        let extras = now.iter().chain(later);
        let extras = extras.filter(|(name, value)| is_extra(name, value));
        let extras = extras.map(|(name, _)| name.clone()).collect();
        let names: BTreeSet<&String> = now.keys().chain(later.keys()).collect();
        let pending = names
            .into_iter()
            .filter(|name| now.get(*name).and_then(text) != later.get(*name).and_then(text))
            .cloned()
            .collect();
        let net0 = get("net0").map(|value| Net0::read(&value));
        let agent = get("agent").unwrap_or_default();
        let agent = agent.split(',').next().unwrap_or_default();
        Some(VmConfig {
            digest: Digest::new(get("digest")?).ok()?,
            description: get("description").unwrap_or_default().trim_end().into(),
            tags: now.get("tags").map(tags).unwrap_or_default(),
            lock: get("lock"),
            generation: get("vmgenid").filter(|id| !["", "0"].contains(&&**id)),
            is_protected: now.get("protection").is_some_and(flag),
            is_template: now.get("template").is_some_and(flag),
            has_agent: matches!(agent, "1" | "enabled=1"),
            disks,
            unused,
            pending,
            has_odd_net0: net0 == Some(None),
            net0: net0.flatten(),
            extras,
        })
    }

    /// Whether a change to a disk is written but not made yet.
    pub fn has_pending_disk(&self) -> bool {
        self.pending.iter().any(|name| is_drive(name))
    }

    /// Whether every drive is a volume or an empty CD drive.
    pub(super) fn knows_all_disks(&self) -> bool {
        self.disks.values().all(|disk| {
            let is_cd = disk
                .options
                .get("media")
                .is_some_and(|media| media == "cdrom");
            disk.volume.is_some() || is_cd
        })
    }

    /// The volume in `slot`, if there is one.
    pub fn volume(&self, slot: &str) -> Option<&VolumeId> {
        self.disks.get(slot)?.volume.as_ref()
    }

    /// Every volume it names, in a slot, pending or unused: those that go when
    /// the VM is destroyed.
    pub fn volumes(&self) -> BTreeSet<VolumeId> {
        let disks = self.disks.values().filter_map(|disk| disk.volume.as_ref());
        disks.chain(self.unused.values()).cloned().collect()
    }
}

/// Whether an entry of a configuration names a volume.
fn is_drive(name: &str) -> bool {
    const KINDS: [&str; 7] = [
        "ide", "sata", "scsi", "virtio", "efidisk", "tpmstate", "unused",
    ];
    KINDS.iter().any(|kind| is_numbered(name, kind))
}

/// Whether `name` is `kind` with a number, such as `scsi0`.
fn is_numbered(name: &str, kind: &str) -> bool {
    name.strip_prefix(kind).is_some_and(|number| {
        !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit())
    })
}

/// See [`VmConfig::extras`].
fn is_extra(name: &str, value: &Value) -> bool {
    match name {
        "net0" => false,
        "onboot" => flag(value),
        // The last two are the host's memory, and its files for cloud-init.
        "args" | "hookscript" | "ivshmem" | "cicustom" => true,
        // Anything else is a device of the host.
        _ if is_numbered(name, "serial") => text(value).as_deref() != Some("socket"),
        _ => ["net", "hostpci", "usb", "parallel", "virtiofs"]
            .iter()
            .any(|kind| is_numbered(name, kind)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Ok,
    /// In Proxmox's own words it is in the server's log.
    Failed {
        why: Why,
    },
}

/// Why a task failed, as far as Proxmox says it in words that are known here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Proxmox does something else with the guest, or was cut off at it.
    Locked,
    /// Somebody else was at work on the same: a lock file, or a configuration
    /// that changed meanwhile.
    Busy,
    /// There is a later snapshot on one of the disks.
    NotNewest,
    /// There is no such snapshot, or one of the disks has none.
    Gone,
    NoSpace,
    /// Replication runs, or has to run first.
    Replication,
    Other,
}

impl Why {
    /// `said` is how the task ended. A text counts from its beginning where it is
    /// a proof of something: storages quote others in the middle of theirs.
    pub(super) fn read(said: &str) -> Why {
        // Some have a line break too many, of which the end of a task makes a space
        // (`snapshot_create` in `AbstractConfig.pm`, `fork_worker` in
        // `RESTEnvironment.pm`).
        let said = said.trim();
        let is_name = |name: &str| is_made_of(name, 40, "-_");
        // `check_lock` in `AbstractConfig.pm`.
        let lock = said
            .strip_prefix("VM is locked (")
            .and_then(|rest| rest.strip_suffix(')'));
        if lock.is_some_and(is_name) {
            return Why::Locked;
        }
        // `volume_rollback_is_possible` in `ZFSPoolPlugin.pm`, `LVMPlugin.pm` and
        // `Plugin.pm` of the storages.
        let refused = said.strip_prefix("can't rollback, ").unwrap_or_default();
        let is_older = refused
            .strip_prefix('\'')
            .and_then(|rest| rest.split_once("' is not most recent snapshot on '"));
        if is_older.is_some_and(|(name, _)| is_name(name)) {
            return Why::NotNewest;
        }
        let is_on_no_disk = refused
            .strip_prefix("snapshot '")
            .and_then(|rest| rest.split_once("' does not exist on '"));
        // `snapshot_rollback` and `snapshot_delete` in `AbstractConfig.pm`.
        let is_not_listed = said
            .strip_prefix("snapshot '")
            .and_then(|rest| rest.strip_suffix("' does not exist"));
        if is_on_no_disk.is_some_and(|(name, _)| is_name(name))
            || is_not_listed.is_some_and(is_name)
        {
            return Why::Gone;
        }
        // `snapshot_delete` there, and `delsnapshot` in `Qemu.pm`.
        const REPLICATION: [&str; 2] = [
            "needed by replication job",
            "Failed to obtain guest migration lock",
        ];
        if REPLICATION.iter().any(|text| said.contains(text)) {
            return Why::Replication;
        }
        // The last is `run_with_timeout` in `Tools.pm`. Only by itself: a VM that
        // does not shut down in time ends with it too.
        if is_conflict(said) || said == "got timeout" {
            return Why::Busy;
        }
        // `libzfs_util.c` of OpenZFS, the system's own error, and `lv_manip.c` of
        // LVM.
        const NO_SPACE: [&str; 3] = [
            "out of space",
            "No space left on device",
            "nsufficient free space",
        ];
        match NO_SPACE.iter().any(|text| said.contains(text)) {
            true => Why::NoSpace,
            false => Why::Other,
        }
    }

    /// Whether the same may well succeed later. Part of it may have been done.
    pub fn is_transient(self) -> bool {
        matches!(self, Why::Locked | Why::Busy | Why::Replication)
    }

    /// Whether a rollback says this only before it locks or touches anything
    /// (`snapshot_rollback` in `AbstractConfig.pm`). It is not so for `NotNewest` and
    /// `Gone`: each disk is asked once more right before it is taken back
    /// (`volume_snapshot_rollback` in `Storage.pm`), when others may be back already.
    /// Nor for `Busy`: the lock of a storage is also waited for between two disks.
    pub fn is_before_the_first_change(self) -> bool {
        self == Why::Locked
    }

    /// For a person.
    pub fn sentence(self) -> &'static str {
        match self {
            Why::Locked => {
                "Proxmox has the machine locked, for example for a backup. Try again later."
            }
            Why::Busy => {
                "Proxmox is busy with the machine, for example with a backup. Try again later."
            }
            Why::NotNewest => {
                "Proxmox has a newer snapshot of the machine's disks, and can only go back to the \
                 newest."
            }
            Why::Gone => "Proxmox no longer has this snapshot.",
            Why::NoSpace => "Proxmox has too little room on the machine's storage.",
            Why::Replication => {
                "Proxmox replicates the machine, has to do that first, or changes another of its \
                 snapshots. Try again later."
            }
            Why::Other => "Proxmox refused; the reason is in the service's log.",
        }
    }
}

/// Whether what Proxmox says, in an answer or at the end of a task, is that
/// somebody else is at work on the same. The next try begins with a new look.
pub(super) fn is_conflict(said: &str) -> bool {
    const TEXTS: [&str; 5] = [
        // The lock file of a guest or a storage.
        "can't lock file",
        // One that the whole cluster shares.
        "got lock request timeout",
        // `VM is locked (backup)`.
        "is locked (",
        // Two ways to say that a digest is an old one.
        "checksum mismatch",
        "detected modified configuration",
    ];
    TEXTS.iter().any(|text| said.contains(text))
}

/// What a snapshot of ours is called at Proxmox. Only
/// [`crate::snapshots::SnapshotId::name`] makes one, so no name that was read or
/// sent gets into a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotName(String);

impl SnapshotName {
    /// 35 characters. Proxmox takes 40, and wants a letter first
    /// (`pve-snapshot-name` in `JSONSchema.pm`).
    pub(crate) fn of(id: Uuid) -> SnapshotName {
        SnapshotName(format!("tcw{}", id.simple()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A snapshot in Proxmox's list, whoever has taken it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedSnapshot {
    pub name: String,
    pub unfinished: Option<Unfinished>,
    /// In seconds, by the node's clock.
    pub taken_at: i64,
}

/// What was begun with a snapshot, and may have been cut off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfinished {
    /// It is not complete, but may still become that. Only one that is read after the VM
    /// was seen without a lock never does.
    Taking,
    Deleting,
    /// Something that is not known here, so that nobody takes it for one that was never
    /// complete.
    Other,
}

/// All snapshots of a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshots {
    pub all: Vec<ListedSnapshot>,
    /// The one that the VM, as it is now, comes from.
    pub parent: Option<String>,
}

impl Snapshots {
    pub(super) fn read(answer: &Value) -> Option<Snapshots> {
        let (mut all, mut current) = (Vec::new(), None);
        // One that is not understood is not left out.
        for entry in answer.as_array()? {
            let name = entry["name"].as_str()?;
            if name == "current" {
                current = Some(entry);
                continue;
            }
            all.push(ListedSnapshot {
                name: name.into(),
                unfinished: match &entry["snapstate"] {
                    Value::Null => None,
                    state if state == "prepare" => Some(Unfinished::Taking),
                    state if state == "delete" => Some(Unfinished::Deleting),
                    _ => Some(Unfinished::Other),
                },
                taken_at: number(&entry["snaptime"])?,
            });
        }
        // The VM as it is now is always among them.
        let parent = match &current?["parent"] {
            Value::Null => None,
            parent => Some(parent.as_str()?.to_owned()),
        };
        Some(Snapshots { all, parent })
    }

    pub fn find(&self, name: &SnapshotName) -> Option<&ListedSnapshot> {
        self.all.iter().find(|one| one.name == name.0)
    }

    /// Whether nothing was taken after it. An unfinished one counts too, though the
    /// VM never comes from it; and after somebody went back to an older one, none is
    /// the newest.
    pub fn is_newest(&self, name: &SnapshotName) -> bool {
        self.parent.as_ref() == Some(&name.0)
            && self.find(name).is_some_and(|this| {
                let mut others = self.all.iter();
                !others.any(|other| other.taken_at > this.taken_at)
            })
    }
}

/// A VM's settings as text, by name. One that has no text, or is about to be
/// another, is `None` and equal to nothing.
pub struct Settings(BTreeMap<String, Option<String>>);

impl Settings {
    /// `now` is what applies, and `later` what will once pending changes are made.
    pub(super) fn read(now: &Map<String, Value>, later: &Map<String, Value>) -> Settings {
        let names = now.keys().chain(later.keys());
        let settings = names.map(|name| {
            let of = |settings: &Map<String, Value>| settings.get(name).and_then(text);
            (
                name.clone(),
                of(now).filter(|now| of(later).as_ref() == Some(now)),
            )
        });
        Settings(settings.collect())
    }

    /// The names of those that differ, are only in one, or have a change pending.
    /// Without what Proxmox writes by itself (`__snapshot_copy_config`,
    /// `__snapshot_prepare` and `__snapshot_apply_config` in `AbstractConfig.pm`,
    /// `__snapshot_rollback_hook` in `QemuConfig.pm`), and without what this service
    /// sets itself after going back.
    pub fn differences(&self, now: &Settings) -> BTreeSet<String> {
        const NOT_COMPARED: [&str; 11] = [
            "cores",
            "description",
            "digest",
            "lock",
            "memory",
            "meta",
            "parent",
            "protection",
            "snapstate",
            "snaptime",
            "vmgenid",
        ];
        let is_compared = |name: &str| {
            !NOT_COMPARED.contains(&name)
                && !name.starts_with("running")
                && !is_numbered(name, "unused")
        };
        let names = self.0.keys().chain(now.0.keys());
        let names = names.filter(|name| is_compared(name)).filter(|name| {
            let of = |settings: &Settings| settings.0.get(*name).cloned().flatten();
            of(self).is_none() || of(self) != of(now)
        });
        names.cloned().collect()
    }
}

/// The names only: a value may be anything that somebody has put there.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Settings")?;
        f.debug_set().entries(self.0.keys()).finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageState {
    pub is_active: bool,
    /// Whether disks of VMs may be there.
    pub holds_disks: bool,
    /// In bytes, if Proxmox says so.
    pub free: Option<u64>,
    pub total: Option<u64>,
}

/// Perl does not tell numbers from texts, and neither does Proxmox's JSON.
pub(super) fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

pub(super) fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

pub(super) fn flag(value: &Value) -> bool {
    *value == Value::Bool(true) || number(value) == Some(1)
}

fn tags(value: &Value) -> BTreeSet<String> {
    let tags = value.as_str().unwrap_or_default();
    tags.split([';', ',', ' '])
        .filter(|tag| !tag.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SECRET: &str = "feedc0de-0000-4000-8000-fa4efa4efa4e";

    fn token() -> ApiToken {
        ApiToken::parse(&format!("tcw@pve!web={SECRET}")).unwrap()
    }

    #[test]
    fn what_becomes_part_of_a_path_is_checked() {
        for bad in ["", "..", "a/b", "a b", "-a", "a?b", "a%2fb", "ä"] {
            assert!(NodeName::new(bad).is_err(), "{bad}");
            assert!(StorageId::new(bad).is_err(), "{bad}");
            assert!(BridgeName::new(bad).is_err(), "{bad}");
            assert!(Upid::new(bad).is_err(), "{bad}");
        }
        for bad in [
            "local",
            "local:",
            ":vm-100-disk-0",
            "local:../x",
            "local:a//b",
            "local:vm-100-disk-0,size=1G",
            "/dev/sda",
        ] {
            assert!(VolumeId::new(bad).is_err(), "{bad}");
        }
        for good in [
            "local-zfs:base-9000-disk-0/vm-8200-disk-0",
            "local:9000/base-9000-disk-0.qcow2/8200/vm-8200-disk-0.qcow2",
        ] {
            assert!(VolumeId::new(good).is_ok(), "{good}");
        }
        assert!(Upid::new("UPID:pve:0001:0002:0003:qmstart:8200:tcw@pve!web:").is_ok());
        assert!(Upid::new("UPID:pve/../x").is_err());
        let digest = "0123456789abcdef0123456789abcdef01234567";
        assert!(Digest::new(digest).is_ok());
        assert!(Digest::new(&digest[1..]).is_err());
        assert!(Digest::new(format!("{digest}0")).is_err());
        for (number, is_good) in [(99, false), (100, true), (999_999_999, true), (-1, false)] {
            assert_eq!(Vmid::new(number).is_ok(), is_good, "{number}");
        }
    }

    #[test]
    fn a_token_is_parsed_and_never_quoted() {
        for bad in [
            SECRET.to_owned(),
            format!("tcw@pve={SECRET}"),
            format!("tcw!web={SECRET}"),
            format!("tcw@pve!web={}", SECRET.replace('-', "")),
            format!("tcw@pve!web={SECRET}\n"),
            format!("tcw@pve!we b={SECRET}"),
        ] {
            let error = ApiToken::parse(&bad).unwrap_err();
            assert!(!format!("{error} {error:?}").contains("fa4e"), "{error}");
        }
        assert!(!format!("{:?}", token()).contains("fa4e"));
    }

    #[test]
    fn the_token_is_found_however_it_is_written() {
        for text in [
            SECRET.to_owned(),
            SECRET.to_uppercase(),
            SECRET.replace('-', "%2D"),
            SECRET.replace('-', "\\u002d"),
            SECRET.replace('-', ""),
            format!("PVEAPIToken=tcw@pve!web={}", &SECRET[..20]),
            format!("…{}", &SECRET[20..]),
        ] {
            assert!(token().is_in(&text), "{text}");
        }
        assert!(!token().is_in("tcw@pve!web may not do this"));
    }

    #[test]
    fn no_drive_is_left_out_of_a_configuration() {
        let digest = "0123456789abcdef0123456789abcdef01234567";
        let now = json!({
            "digest": digest,
            "description": "text\n",
            "tags": "b;A",
            "protection": "1",
            "agent": "enabled=1,fstrim_cloned_disks=1",
            "net0": "virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1",
            "scsihw": "virtio-scsi-single",
            "scsi0": "local-zfs:base-9000-disk-0/vm-8200-disk-0,size=3G",
            "scsi2": "/dev/sdb,size=1G",
            "sata5": "none,media=cdrom",
            "ide2": "local-zfs:vm-8200-cloudinit,media=cdrom",
            "efidisk0": "local-zfs:vm-8200-disk-1,size=1M",
            "tpmstate0": "local-zfs:vm-8200-disk-3,size=4M",
            "virtio11": "file=local-zfs:vm-8200-disk-4",
            "unused0": "local-zfs:vm-8200-disk-5",
            "unused1": "what is this?",
        });
        let mut later = now.as_object().unwrap().clone();
        later.remove("scsi2");
        later["scsi0"] = json!("local-zfs:vm-8200-disk-7,size=3G");
        later.insert("scsi3".into(), json!("local-zfs:vm-8200-disk-8"));

        let config = VmConfig::read(now.as_object().unwrap(), &later).unwrap();

        let slots: Vec<&str> = config.disks.keys().map(String::as_str).collect();
        assert_eq!(
            slots,
            [
                "efidisk0",
                "ide2",
                "sata5",
                "scsi0",
                "scsi0 (pending)",
                "scsi2",
                "scsi3 (pending)",
                "tpmstate0",
                "unused1",
                "virtio11"
            ]
        );
        assert_eq!(config.unused.len(), 1);
        assert!(config.disks["ide2"].is_cloud_init);
        assert!(!config.disks["scsi0"].is_cloud_init);
        assert_eq!(config.volume("scsi2"), None);
        assert_eq!(config.description, "text");
        assert_eq!(config.tags, ["a", "b"].map(String::from).into());
        assert!(config.is_protected && config.has_agent);
        assert!(config.net0.unwrap().firewall);
    }
}
