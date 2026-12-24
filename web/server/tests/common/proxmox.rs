//! A Proxmox inside the test process, over HTTPS. Where data is at stake it
//! does what Proxmox 9 does, which was read from its source: what a change does
//! to disks, what is refused and when, what a guest looks like while it is
//! cloned or destroyed. Volumes hold bytes. The database, the network and the
//! time it takes are not those of a real one. Files named in comments are those
//! of Proxmox: `Qemu.pm` is `PVE/API2/Qemu.pm` of qemu-server.
//!
//! What it does not do: rolling back to a snapshot, waiting 10 seconds for a lock (it fails at
//! once), and checking the token's privileges, but that guests, bridges and
//! VNets are not seen without them.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::ext::ReasonPhrase;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use triple_c_web::platforms::{REQUIRED_ON_BRIDGE, REQUIRED_ON_POOL, REQUIRED_ON_STORAGE};
use triple_c_web::proxmox::{ApiToken, NodeName, Proxmox, Vmid};
use url::Url;

use super::https::Https;

/// Not one that any Proxmox has given out.
pub const API_TOKEN: &str = "tcw@pve!web=feedc0de-0000-4000-8000-fa4efa4efa4e";
pub const NODE: &str = "node1";
pub const POOL: &str = "tcw";
pub const STORAGE: &str = "local-zfs";
pub const BRIDGE: &str = "vmbr0";
pub const TEMPLATE: u32 = 9000;
/// All settings of the template that `build-template.sh` makes.
pub const TEMPLATE_HAS: [&str; 22] = [
    "agent",
    "boot",
    "ciupgrade",
    "cores",
    "cpu",
    "description",
    "ide2",
    "ipconfig0",
    "machine",
    "memory",
    "meta",
    "name",
    "net0",
    "ostype",
    "scsi0",
    "scsihw",
    "serial0",
    "smbios1",
    "tags",
    "template",
    "vga",
    "vmgenid",
];
/// What is left on a volume that was pulled from a running VM.
pub const TORN: &[u8] = b"torn";
/// The VMIDs that [`FakeProxmox::platform`] gives to systems.
pub const FIRST: u32 = 8200;
pub const LAST: u32 = 8219;

/// What goes wrong with one call.
#[derive(Debug, Clone, Copy)]
pub enum How {
    /// It is refused with this status, and nothing is done.
    Refuse(u16),
    /// It is done, and the connection ends before the answer.
    LoseAnswer,
    /// It is done, and the answer is not Proxmox's.
    Garble,
    /// Its task fails, and nothing is done. A call without a task is refused.
    FailTask,
    /// Its task is killed halfway. A change of the configuration leaves half of
    /// its settings, and at least one, pending; destroying takes one volume and
    /// leaves the VM; cloning leaves the new guest, locked and in no pool. Any
    /// other task does nothing.
    KillTask,
    /// Its task is done, and ends with a warning.
    WarnTask,
    /// It is done, and answered so much later.
    Late(Duration),
    /// It is done, and answered only after [`FakeProxmox::recover`]. For
    /// [`FakeProxmox::fail`].
    Held,
    /// Proxmox does not answer from this call on, for so long. Calls meanwhile
    /// are neither counted nor done.
    Away(Duration),
}

/// What `/cluster/resources` says of a guest's name, power and whether it is a
/// template. Proxmox takes these from what each node last broadcast, but the
/// VMID, pool, tags and lock from the cluster's files (`API2/Cluster.pm`,
/// `extract_vm_stats` in `API2Tools.pm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Statistics {
    Live,
    /// They stay as they are now: the listing lags.
    Frozen,
    /// There are none, as after a restart of the node or without `pvestatd`:
    /// the power is `unknown`, and the name and `template` are left out.
    Missing,
}

/// A VM that was started, as [`FakeProxmox::on_start`] sees it.
#[derive(Clone)]
pub struct Started {
    pub vmid: u32,
    pub proxmox: FakeProxmox,
    /// Cancelled when the VM is off again, for whatever reason.
    pub off: CancellationToken,
}

impl Started {
    /// What the guest agent has written to `path`, as soon as it has. A file is
    /// on the OS disk, and stays there until that is destroyed.
    pub async fn file(&self, path: &str) -> String {
        loop {
            if let Some(content) = self.proxmox.file(self.vmid, path) {
                return content;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

type Hook = Arc<dyn Fn(Started) + Send + Sync>;

/// A request as it came, for an answer that is made up.
pub struct Seen {
    pub call: String,
    pub headers: HeaderMap,
    pub body: String,
}

type Meanwhile = Box<dyn FnOnce(&FakeProxmox) + Send>;
type IsIt = Box<dyn Fn(&str) -> bool + Send>;
type OnFirst = Box<dyn FnOnce(&FakeProxmox, usize) + Send>;
type Answer = Arc<dyn Fn(&Seen) -> Response<Body> + Send + Sync>;

#[derive(Clone)]
pub struct FakeProxmox {
    pub url: Url,
    /// The CA of its certificate.
    pub ca: String,
    state: Arc<Mutex<State>>,
}

struct State {
    guests: BTreeMap<u32, Guest>,
    /// The bytes of each volume by its name.
    volumes: BTreeMap<String, Vec<u8>>,
    /// By the volume of the OS disk that they are on, and their path.
    files: BTreeMap<(String, String), String>,
    destroyed: Vec<String>,
    tasks: Vec<Task>,
    /// The token's privileges by path.
    privileges: BTreeMap<String, BTreeSet<String>>,
    version: String,
    storage_is_active: bool,
    storage_content: String,
    /// Bridges of the node itself.
    bridges: BTreeSet<String>,
    /// The zone of each VNet.
    vnets: BTreeMap<String, String>,
    /// `user-tag-access` and `registered-tags` of the datacenter.
    user_allow: String,
    registered_tags: Vec<String>,
    /// The datacenter's `next-id`, if it has `enforce`: the range for new
    /// VMIDs, without its end, and `unique`.
    vmid_range: Option<Range<u32>>,
    is_unique: bool,
    used_vmids: BTreeSet<u32>,
    /// The guests that a backup job names.
    backup_jobs: BTreeSet<u32>,
    /// The guests whose lock file somebody else holds.
    held: BTreeSet<u32>,
    statistics: Statistics,
    /// What each guest was like when the statistics froze.
    frozen: BTreeMap<u32, Guest>,
    /// Whether the task whose effect is under way is killed halfway.
    is_killed: bool,
    calls: Vec<String>,
    meanwhile: BTreeMap<usize, Meanwhile>,
    on_first: Option<(IsIt, OnFirst)>,
    failures: BTreeMap<usize, How>,
    fail_from: Option<(usize, How)>,
    away_until: Option<Instant>,
    node_is_dead: bool,
    /// The answer to the first call with this in it is lost, and its task takes
    /// so long.
    lose_answer_to: Option<(&'static str, Duration)>,
    /// So many calls with this in them are refused.
    refuse: Vec<(&'static str, usize)>,
    task_time: Duration,
    /// Of the next task alone.
    next_task_time: Option<Duration>,
    /// The call that the next task waits for before it goes on.
    next_task_waits_for: Option<&'static str>,
    ignores_shutdown: bool,
    hides_power: bool,
    is_mute: bool,
    hook: Option<Hook>,
    answer: Option<Answer>,
    kept: Option<Kept>,
    /// When what is [`FakeProxmox::keep`]t was not as it was.
    not_kept: Vec<String>,
}

/// A disk that nobody may touch.
struct Kept {
    vmid: u32,
    slot: &'static str,
    /// Its volume and options.
    value: String,
    bytes: Vec<u8>,
}

#[derive(Default, Clone)]
struct Guest {
    pool: Option<String>,
    is_container: bool,
    config: BTreeMap<String, String>,
    /// What waits for the VM to be started again, or was left by a task that
    /// did not get to its end.
    pending: BTreeMap<String, String>,
    /// While it runs.
    off: Option<CancellationToken>,
    agent_answers: bool,
    firewall: BTreeMap<String, String>,
    rules: Vec<BTreeMap<String, String>>,
    ipsets: BTreeMap<String, Vec<String>>,
    /// The configuration that each snapshot has kept.
    snapshots: BTreeMap<String, BTreeMap<String, String>>,
}

struct Task {
    upid: String,
    kind: &'static str,
    /// Whose task it is.
    vmid: u32,
    /// Whose configuration nobody else can change until it ends.
    locks: u32,
    /// `None` while it runs.
    end: Option<String>,
}

/// Why a call is refused, in the words of Proxmox.
struct Refusal(u16, String);

fn refused<T>(status: u16, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal(status, message.into()))
}

type Parameters = BTreeMap<String, String>;
/// What a task does once its time is over.
type Effect = Box<dyn FnOnce(&mut State) -> Result<(), String> + Send>;

/// What a call comes to.
enum Done {
    Data(Value),
    /// A task that has begun.
    Task {
        kind: &'static str,
        vmid: u32,
        locks: u32,
        /// One after the other, each after the time that a task takes.
        effects: Vec<Effect>,
    },
}

impl FakeProxmox {
    /// With a template and nothing else, and a token that may do what it
    /// should.
    pub async fn start() -> FakeProxmox {
        let https = Https::listen().await;
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let fake = FakeProxmox {
            url: https.url.clone(),
            ca: https.ca.clone(),
            state: Arc::new(Mutex::new(State {
                guests: BTreeMap::new(),
                volumes: BTreeMap::new(),
                files: BTreeMap::new(),
                destroyed: Vec::new(),
                tasks: Vec::new(),
                privileges: BTreeMap::from([
                    (format!("/pool/{POOL}"), names(&REQUIRED_ON_POOL)),
                    (format!("/storage/{STORAGE}"), names(&REQUIRED_ON_STORAGE)),
                    (
                        format!("/sdn/zones/localnetwork/{BRIDGE}"),
                        names(&REQUIRED_ON_BRIDGE),
                    ),
                ]),
                version: "9.3.1".into(),
                storage_is_active: true,
                storage_content: "images,rootdir".into(),
                bridges: BTreeSet::from([BRIDGE.into()]),
                vnets: BTreeMap::new(),
                user_allow: "free".into(),
                registered_tags: Vec::new(),
                vmid_range: None,
                is_unique: false,
                used_vmids: BTreeSet::new(),
                backup_jobs: BTreeSet::new(),
                held: BTreeSet::new(),
                statistics: Statistics::Live,
                frozen: BTreeMap::new(),
                is_killed: false,
                meanwhile: BTreeMap::new(),
                on_first: None,
                calls: Vec::new(),
                failures: BTreeMap::new(),
                fail_from: None,
                away_until: None,
                node_is_dead: false,
                lose_answer_to: None,
                refuse: Vec::new(),
                task_time: Duration::from_millis(10),
                next_task_time: None,
                next_task_waits_for: None,
                ignores_shutdown: false,
                hides_power: false,
                is_mute: false,
                hook: None,
                answer: None,
                kept: None,
                not_kept: Vec::new(),
            })),
        };
        // As `build-template.sh` left it on a real node.
        let disk = format!("{STORAGE}:base-{TEMPLATE}-disk-0,discard=on,iothread=1,size=20G,ssd=1");
        fake.add_guest(
            TEMPLATE,
            Some(POOL),
            &[
                ("name", "triple-c-template"),
                ("template", "1"),
                ("tags", "triple-c-template"),
                ("description", "Triple-C template version 1\nmade today"),
                ("agent", "enabled=1,fstrim_cloned_disks=1"),
                ("ciupgrade", "0"),
                ("cores", "2"),
                ("cpu", "x86-64-v2-AES"),
                ("ipconfig0", "ip=dhcp"),
                ("machine", "q35"),
                ("memory", "2048"),
                ("ostype", "l26"),
                ("serial0", "socket"),
                ("smbios1", "uuid=00000000-0000-4000-8000-000000009000"),
                ("vga", "serial0"),
                ("scsihw", "virtio-scsi-single"),
                ("boot", "order=scsi0"),
                ("net0", "virtio=BC:24:11:00:00:00,bridge=vmbr0"),
                ("meta", "creation-qemu=10.1.2,ctime=1766000000"),
                ("vmgenid", "00000000-0000-4000-8000-000000009001"),
                ("scsi0", &disk),
                (
                    "ide2",
                    &format!("{STORAGE}:vm-{TEMPLATE}-cloudinit,media=cdrom"),
                ),
            ],
        );
        fake.write(&format!("{STORAGE}:base-{TEMPLATE}-disk-0"), b"template");

        let (away, serving) = (fake.clone(), fake.clone());
        https.serve(
            move || away.lock().is_away(),
            move |request| {
                let fake = serving.clone();
                async move { fake.serve(request).await }
            },
        );
        fake
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A test that failed while it held this says so itself.
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn client(&self) -> Proxmox {
        let token = ApiToken::parse(API_TOKEN).unwrap();
        Proxmox::new(&self.url, Some(&self.ca), &token).unwrap()
    }

    /// The fields of a platform that is this one, for `POST /api/platforms`.
    pub fn platform(&self, name: &str) -> Value {
        json!({
            "name": name,
            "url": self.url,
            "ca": self.ca,
            "token": API_TOKEN,
            "node": NODE,
            "pool": POOL,
            "storage": STORAGE,
            "bridge": BRIDGE,
            "template_vmid": TEMPLATE,
            "vmid_first": FIRST,
            "vmid_last": LAST,
            // A DNS server of a network that nobody has.
            "network": { "addressing": "dhcp", "dns": ["203.0.113.53"] },
            "image": "registry.example.com/workspace:1",
            // Of a network that nobody has, and that is not blocked.
            "connect_url": "wss://203.0.113.10/connect",
            "max_running_cores": 16,
            "max_running_memory_mib": 32768,
            "max_data_gib": null,
            "enabled": true,
        })
    }

    // What goes wrong, and what is seen.

    /// The `call`-th call goes wrong, counted from 1 since the start.
    pub fn fail(&self, call: usize, how: How) {
        self.lock().failures.insert(call, how);
    }

    /// The answer to the next call with `text` in it is lost, while its task
    /// takes `time`.
    pub fn lose_answer_to(&self, text: &'static str, time: Duration) {
        self.lock().lose_answer_to = Some((text, time));
    }

    /// The next `times` calls with `text` in them are refused.
    pub fn refuse(&self, text: &'static str, times: usize) {
        self.lock().refuse.push((text, times));
    }

    /// Every call from the `call`-th on goes wrong, until [`Self::recover`]. If
    /// it is their tasks that fail, calls without one are done as usual.
    pub fn fail_from(&self, call: usize, how: How) {
        self.lock().fail_from = Some((call, how));
    }

    /// Nothing goes wrong any more.
    pub fn recover(&self) {
        let mut state = self.lock();
        state.failures.clear();
        state.refuse.clear();
        state.fail_from = None;
        state.away_until = None;
    }

    /// The node is gone, while another member of its cluster answers.
    pub fn kill_node(&self) {
        self.lock().node_is_dead = true;
    }

    /// Something that happens just before the `call`-th call is done.
    pub fn meanwhile(&self, call: usize, what: impl FnOnce(&FakeProxmox) + Send + 'static) {
        self.lock().meanwhile.insert(call, Box::new(what));
    }

    /// Something that is done with the number of the first call that `is_it`, just
    /// before it counts, such as [`Self::fail`].
    pub fn on_first(
        &self,
        is_it: impl Fn(&str) -> bool + Send + 'static,
        what: impl FnOnce(&FakeProxmox, usize) + Send + 'static,
    ) {
        self.lock().on_first = Some((Box::new(is_it), Box::new(what)));
    }

    /// Every call that was counted, such as `POST /nodes/node1/qemu/8200/config
    /// cores=2 digest=…`. Of a file for the guest only the length is in it.
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    /// Those calls that change something, or try to.
    pub fn changes(&self) -> Vec<String> {
        let mut calls = self.calls();
        calls.retain(|call| !call.starts_with("GET ") && !call.contains("/agent/ping"));
        calls
    }

    /// Every volume that was destroyed, in order.
    pub fn destroyed(&self) -> Vec<String> {
        self.lock().destroyed.clone()
    }

    /// From now on it is looked after every call, and after every part of a task,
    /// whether the disk in this slot is still there, as it is and with what is on
    /// it: see [`Self::not_kept`].
    pub fn keep(&self, vmid: u32, slot: &'static str) {
        let volume = self.volume(vmid, slot).expect("there is no such disk");
        let kept = Kept {
            vmid,
            slot,
            value: self.config(vmid)[slot].clone(),
            bytes: self.read(&volume).unwrap(),
        };
        self.lock().kept = Some(kept);
    }

    /// After what the disk was not as it should be.
    pub fn not_kept(&self) -> Vec<String> {
        self.lock().not_kept.clone()
    }

    /// The disk was put back.
    pub fn keep_again(&self) {
        self.lock().not_kept.clear();
    }

    /// Called for each VM that is started, in a task of its own.
    pub fn on_start<F>(&self, hook: impl Fn(Started) -> F + Send + Sync + 'static)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.lock().hook = Some(Arc::new(move |started| {
            tokio::spawn(hook(started));
        }));
    }

    /// Answers everything from now on with what `answer` makes.
    pub fn answer(&self, answer: impl Fn(&Seen) -> Response<Body> + Send + Sync + 'static) {
        self.lock().answer = Some(Arc::new(answer));
    }

    /// How long tasks take from now on.
    pub fn tasks_take(&self, time: Duration) {
        self.lock().task_time = time;
    }

    /// The next task runs at least until a call has this in it, however long that
    /// takes: for a test that has to see it running.
    pub fn next_task_waits_for(&self, call: &'static str) {
        self.lock().next_task_waits_for = Some(call);
    }

    /// Whether VMs do nothing when they are asked to shut down.
    pub fn ignore_shutdown(&self, ignore: bool) {
        self.lock().ignores_shutdown = ignore;
    }

    /// Whether no guest agent answers.
    pub fn mute_agents(&self, mute: bool) {
        self.lock().is_mute = mute;
    }

    /// Whether Proxmox does not know which VMs run.
    pub fn hide_power(&self, hide: bool) {
        self.lock().hides_power = hide;
    }

    pub fn set_version(&self, version: &str) {
        self.lock().version = version.into();
    }

    pub fn set_storage_active(&self, active: bool) {
        self.lock().storage_is_active = active;
    }

    /// The kinds of content that the storage takes, such as `images,rootdir`.
    pub fn set_storage_content(&self, content: &str) {
        self.lock().storage_content = content.into();
    }

    pub fn add_bridge(&self, name: &str) {
        self.lock().bridges.insert(name.into());
    }

    pub fn add_vnet(&self, zone: &str, vnet: &str) {
        self.lock().vnets.insert(vnet.into(), zone.into());
    }

    /// Which tags users may set, as in the datacenter's options: `free`,
    /// `existing`, `list` or `none`, and those that only admins may.
    pub fn set_tag_rules(&self, user_allow: &str, registered: &[&str]) {
        let mut state = self.lock();
        state.user_allow = user_allow.into();
        state.registered_tags = registered.iter().map(|tag| tag.to_string()).collect();
    }

    /// No VMID is given out that is not in `range`.
    pub fn enforce_vmid_range(&self, range: Range<u32>) {
        self.lock().vmid_range = Some(range);
    }

    /// No VMID is given out that a guest had before.
    pub fn enforce_unique_vmids(&self) {
        self.lock().is_unique = true;
    }

    /// Some guest had it once, and is gone.
    pub fn use_vmid(&self, vmid: u32) {
        self.lock().used_vmids.insert(vmid);
    }

    /// A backup job that names the guest.
    pub fn add_backup_job(&self, vmid: u32) {
        self.lock().backup_jobs.insert(vmid);
    }

    /// The guests that backup jobs name.
    pub fn backup_jobs(&self) -> Vec<u32> {
        self.lock().backup_jobs.iter().copied().collect()
    }

    /// Somebody else's task at this VM, such as a move of a disk. It runs until
    /// what this returns is called.
    pub fn begin_task(&self, vmid: u32) -> impl FnOnce() + use<> {
        let mut state = self.lock();
        let number = state.tasks.len();
        let upid = format!(
            "UPID:{NODE}:000ABCDE:{:08X}:6B2A0000:qmmove:{vmid}:root@pam:",
            number + 1
        );
        state.tasks.push(Task {
            upid,
            kind: "qmmove",
            vmid,
            locks: vmid,
            end: None,
        });
        let fake = self.clone();
        move || fake.lock().tasks[number].end = Some("OK".into())
    }

    /// Whether somebody else holds the lock file of the guest: every task for it
    /// fails meanwhile. A lock *in* its configuration, as a backup sets it, is
    /// `set(vmid, "lock", "backup")`.
    pub fn hold_lock(&self, vmid: u32, is_held: bool) {
        let mut state = self.lock();
        match is_held {
            true => state.held.insert(vmid),
            false => state.held.remove(&vmid),
        };
    }

    pub fn set_statistics(&self, statistics: Statistics) {
        let mut state = self.lock();
        state.frozen = state.guests.clone();
        state.statistics = statistics;
    }

    pub fn grant(&self, path: &str, privilege: &str) {
        let mut state = self.lock();
        let privileges = state.privileges.entry(path.into()).or_default();
        privileges.insert(privilege.into());
    }

    pub fn revoke(&self, path: &str, privilege: &str) {
        if let Some(privileges) = self.lock().privileges.get_mut(path) {
            privileges.remove(privilege);
        }
    }

    // What somebody else does at Proxmox, or in a VM.

    /// A VM that is off, with a volume for each disk it names.
    pub fn add_guest(&self, vmid: u32, pool: Option<&str>, config: &[(&str, &str)]) {
        let mut state = self.lock();
        let mut guest = Guest {
            pool: pool.map(Into::into),
            ..Guest::default()
        };
        for (key, value) in config {
            if let Some(volume) = volume_in(key, value) {
                state.volumes.entry(volume).or_default();
            }
            guest.config.insert(key.to_string(), value.to_string());
        }
        state.guests.insert(vmid, guest);
    }

    /// A Proxmox container, which has a VMID too.
    pub fn add_container(&self, vmid: u32, pool: Option<&str>, tags: &str) {
        self.add_guest(vmid, pool, &[("tags", tags)]);
        self.lock().guests.get_mut(&vmid).unwrap().is_container = true;
    }

    pub fn set(&self, vmid: u32, key: &str, value: &str) {
        let mut state = self.lock();
        if let Some(volume) = volume_in(key, value) {
            state.volumes.entry(volume).or_default();
        }
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.config.insert(key.into(), value.into());
    }

    pub fn unset(&self, vmid: u32, key: &str) {
        let mut state = self.lock();
        state.guests.get_mut(&vmid).unwrap().config.remove(key);
    }

    /// An administrator takes a disk out of its slot. `is_kept`: it is unused then,
    /// in the first slot that is free, as Proxmox does it. Gives what the slot had.
    pub fn take_out(&self, vmid: u32, slot: &str, is_kept: bool) -> String {
        let mut state = self.lock();
        let config = &mut state.guests.get_mut(&vmid).unwrap().config;
        let disk = config.remove(slot).expect("there is no such disk");
        if is_kept {
            state.keep_unused(vmid, volume_in(slot, &disk).unwrap());
        }
        disk
    }

    /// And puts it back, wherever it was.
    pub fn put_back(&self, vmid: u32, slot: &str, disk: &str) {
        let mut state = self.lock();
        let volume = volume_in(slot, disk).unwrap();
        let config = &mut state.guests.get_mut(&vmid).unwrap().config;
        config.retain(|key, value| !key.starts_with("unused") || *value != volume);
        config.insert(slot.into(), disk.into());
    }

    /// Whether no task runs.
    pub fn is_idle(&self) -> bool {
        self.lock().tasks.iter().all(|task| task.end.is_some())
    }

    /// Something that waits for the VM to be started again. An empty value is the
    /// removal of what is there.
    pub fn set_pending(&self, vmid: u32, key: &str, value: &str) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.pending.insert(key.into(), value.into());
    }

    /// The VM has just this configuration again.
    pub fn restore(&self, vmid: u32, config: &BTreeMap<String, String>) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.config = config.clone();
        guest.pending.clear();
        state.not_kept.clear();
    }

    pub fn take_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        let config = guest.config.clone();
        guest.snapshots.insert(name.into(), config);
    }

    pub fn remove_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.snapshots.remove(name);
    }

    /// Takes away a volume that is in no configuration, and what is on it.
    pub fn lose(&self, volume: &str) {
        let mut state = self.lock();
        state.volumes.remove(volume);
        state.files.retain(|(on, _), _| on != volume);
    }

    pub fn unset_pending(&self, vmid: u32, key: &str) {
        let mut state = self.lock();
        state.guests.get_mut(&vmid).unwrap().pending.remove(key);
    }

    pub fn move_to_pool(&self, vmid: u32, pool: Option<&str>) {
        self.lock().guests.get_mut(&vmid).unwrap().pool = pool.map(Into::into);
    }

    /// Takes the guest away with its volumes, as somebody at Proxmox could.
    pub fn remove(&self, vmid: u32) {
        let mut state = self.lock();
        state.stop(vmid);
        state.free_volumes(vmid, false);
        state.guests.remove(&vmid);
    }

    /// As `poweroff` in the VM does.
    pub fn power_off(&self, vmid: u32) {
        self.lock().stop(vmid);
    }

    /// Somebody turns it on at Proxmox. Nothing runs in it.
    pub fn power_on(&self, vmid: u32) {
        let mut state = self.lock();
        state.guests.get_mut(&vmid).unwrap().off = Some(CancellationToken::new());
    }

    pub fn guests(&self) -> Vec<u32> {
        self.lock().guests.keys().copied().collect()
    }

    pub fn is_running(&self, vmid: u32) -> bool {
        let state = self.lock();
        state.guests.get(&vmid).is_some_and(|g| g.off.is_some())
    }

    /// The guest's configuration without what is pending. Empty if there is no
    /// such guest.
    pub fn config(&self, vmid: u32) -> BTreeMap<String, String> {
        let state = self.lock();
        state
            .guests
            .get(&vmid)
            .map_or_else(BTreeMap::new, |guest| guest.config.clone())
    }

    /// The volume in a slot of the guest, such as `scsi1` or `unused0`.
    pub fn volume(&self, vmid: u32, slot: &str) -> Option<String> {
        volume_in(slot, self.config(vmid).get(slot)?)
    }

    pub fn volumes(&self) -> Vec<String> {
        self.lock().volumes.keys().cloned().collect()
    }

    /// What is on a volume. `None` if it was destroyed.
    pub fn read(&self, volume: &str) -> Option<Vec<u8>> {
        self.lock().volumes.get(volume).cloned()
    }

    pub fn write(&self, volume: &str, bytes: &[u8]) {
        let mut state = self.lock();
        let content = state
            .volumes
            .get_mut(volume)
            .expect("there is no such volume");
        *content = bytes.into();
    }

    /// A file on the VM's present OS disk.
    pub fn file(&self, vmid: u32, path: &str) -> Option<String> {
        let os = self.volume(vmid, "scsi0")?;
        self.lock().files.get(&(os, path.into())).cloned()
    }

    /// Puts a file into the VM.
    pub fn put_file(&self, vmid: u32, path: &str, content: &str) {
        let os = self.volume(vmid, "scsi0").expect("it has no OS disk");
        self.lock().files.insert((os, path.into()), content.into());
    }

    /// A rule before the others, as somebody else could make it.
    pub fn set_firewall_rule(&self, vmid: u32, dest: &str) {
        let rule = [("type", "out"), ("action", "ACCEPT"), ("dest", dest)];
        let rule = rule.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.rules.insert(0, rule.into());
    }

    pub fn set_firewall_option(&self, vmid: u32, name: &str, value: &str) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        guest.firewall.insert(name.into(), value.into());
    }

    /// What is pending for the guest.
    pub fn pending(&self, vmid: u32) -> BTreeMap<String, String> {
        let state = self.lock();
        state
            .guests
            .get(&vmid)
            .map_or_else(BTreeMap::new, |guest| guest.pending.clone())
    }

    /// Its firewall: `options`, `rules` in the order that counts, and `ipset`.
    pub fn firewall(&self, vmid: u32) -> Value {
        let state = self.lock();
        let guest = &state.guests[&vmid];
        json!({ "options": guest.firewall, "rules": guest.rules, "ipset": guest.ipsets })
    }

    // Serving.

    /// An error ends the connection without an answer.
    async fn serve(&self, request: Request<Incoming>) -> io::Result<Response<Body>> {
        let (head, body) = request.into_parts();
        let body = to_bytes(Body::new(body), 1 << 20)
            .await
            .map_err(io::Error::other)?;
        let path = head.uri.path().trim_start_matches("/api2/json").to_owned();
        let query = head.uri.query().unwrap_or_default().as_bytes();
        let of = |form: &[u8]| -> Parameters {
            url::form_urlencoded::parse(form).into_owned().collect()
        };
        let mut parameters = of(query);
        parameters.extend(of(&body));
        let mut call = format!("{} {path}", head.method);
        for (name, value) in &parameters {
            match path.ends_with("/agent/file-write") && name == "content" {
                true => call += &format!(" content=<{} bytes>", value.len()),
                false => call += &format!(" {name}={value}"),
            }
        }

        let gone = || Err(io::Error::other("no answer"));
        let first = {
            let mut state = self.lock();
            let number = state.calls.len() + 1;
            let is_away = state.is_away();
            let first = state
                .on_first
                .take_if(|(is_it, _)| !is_away && is_it(&call));
            first.map(|(_, what)| (what, number))
        };
        if let Some((what, number)) = first {
            what(self, number);
        }
        let (number, how, is_lasting, answer, meanwhile) = {
            let mut state = self.lock();
            if state.is_away() {
                return gone();
            }
            state.calls.push(call.clone());
            let number = state.calls.len();
            let from = state.fail_from.filter(|(from, _)| number >= *from);
            let how = state.failures.get(&number).copied();
            let meanwhile = state.meanwhile.remove(&number);
            let is_lasting = how.is_none();
            let mut how = how.or(from.map(|(_, how)| how));
            if let Some((_, time)) = state.lose_answer_to.filter(|(t, _)| call.contains(t)) {
                state.lose_answer_to = None;
                how = Some(How::LoseAnswer);
                state.next_task_time = Some(time);
            }
            let mut refused = state.refuse.iter_mut();
            if let Some((_, times)) = refused.find(|(text, n)| *n > 0 && call.contains(text)) {
                *times -= 1;
                how = Some(How::Refuse(500));
            }
            if state.node_is_dead && path.starts_with(&format!("/nodes/{NODE}/")) {
                how = Some(How::Refuse(595));
            }
            (number, how, is_lasting, state.answer.clone(), meanwhile)
        };
        if let Some(meanwhile) = meanwhile {
            meanwhile(self);
        }
        if let Some(answer) = answer {
            return Ok(answer(&Seen {
                call,
                headers: head.headers,
                body: String::from_utf8_lossy(&body).into(),
            }));
        }
        if let Some(How::Away(time)) = how {
            self.lock().away_until = Some(Instant::now() + time);
            return gone();
        }
        if let Some(How::Refuse(status)) = how {
            return Ok(refusal(Refusal(status, "refused by the test".into())));
        }
        let expected = format!("PVEAPIToken={API_TOKEN}");
        if head
            .headers
            .get(header::AUTHORIZATION)
            .map(|v| v.as_bytes())
            != Some(expected.as_bytes())
        {
            return Ok(refusal(Refusal(401, "invalid token value!".into())));
        }
        // Proxmox would take these from the URL, where they would be logged.
        let is_change = matches!(head.method, Method::POST | Method::PUT);
        assert!(!is_change || query.is_empty(), "in the URL: {call}");
        if head.method == Method::DELETE && !body.is_empty() {
            let message = "Unexpected content for method 'DELETE'";
            return Ok(refusal(Refusal(501, message.into())));
        }

        let result = self.act(&head.method, &path, parameters, how, is_lasting);
        self.lock().look_after(&call);
        if let Some(How::Late(time)) = how {
            tokio::time::sleep(time).await;
        }
        while matches!(how, Some(How::Held)) && self.lock().failures.contains_key(&number) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if matches!(how, Some(How::LoseAnswer)) {
            return gone();
        }
        if matches!(how, Some(How::Garble)) {
            return Ok(Response::new(Body::from("<html>a proxy</html>")));
        }
        Ok(match result {
            Ok(data) => Response::new(Body::from(json!({ "data": data }).to_string())),
            Err(error) => refusal(error),
        })
    }

    fn act(
        &self,
        method: &Method,
        path: &str,
        parameters: Parameters,
        how: Option<How>,
        is_lasting: bool,
    ) -> Result<Value, Refusal> {
        let mut state = self.lock();
        let parts: Vec<&str> = path.split('/').skip(1).collect();
        let done = state.call(method, &parts, parameters)?;
        let (kind, vmid, locks, effects) = match done {
            Done::Data(_) if !is_lasting && matches!(how, Some(How::FailTask | How::KillTask)) => {
                return refused(500, "failed by the test")
            }
            Done::Data(data) => return Ok(data),
            Done::Task {
                kind,
                vmid,
                locks,
                effects,
            } => (kind, vmid, locks, effects),
        };
        let number = state.tasks.len() + 1;
        let upid = format!("UPID:{NODE}:000ABCDE:{number:08X}:6B2A0000:{kind}:{vmid}:tcw@pve!web:");
        state.tasks.push(Task {
            upid: upid.clone(),
            kind,
            vmid,
            locks,
            end: None,
        });
        let time = state.next_task_time.take().unwrap_or(state.task_time);
        let waits_for = state.next_task_waits_for.take();
        let calls = state.calls.len();
        let fake = self.clone();
        tokio::spawn(async move {
            if let Some(text) = waits_for {
                let is_made = || fake.lock().calls[calls..].iter().any(|c| c.contains(text));
                let start = Instant::now();
                while !is_made() {
                    assert!(
                        start.elapsed() < super::machine::HANGS,
                        "nobody has called {text}"
                    );
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            let mut end = Ok(());
            for (part, effect) in effects.into_iter().enumerate() {
                tokio::time::sleep(time).await;
                end = fake.go_on(number - 1, part == 0, effect, how);
                if end.is_err() {
                    break;
                }
            }
            fake.finish(number - 1, end, how);
        });
        Ok(upid.into())
    }

    /// The next part of a task. Most of what can be wrong shows only here, since
    /// Proxmox takes the VM's lock file in the task and not in the call: the call
    /// is answered with the name of a task that then fails (`fork_worker` around
    /// `lock_config` in `update_vm_api`, `vm_start`, `vm_stop`, `vm_shutdown` and
    /// `destroy_vm` of `Qemu.pm`).
    fn go_on(
        &self,
        task: usize,
        is_first: bool,
        effect: Effect,
        how: Option<How>,
    ) -> Result<(), String> {
        let mut state = self.lock();
        let (kind, vmid) = (state.tasks[task].kind, state.tasks[task].locks);
        // Unlike one that is killed, a clone that fails cleans up.
        let clean_up = |state: &mut State| {
            if kind == "qmclone" {
                state.guests.remove(&vmid);
            }
        };
        if matches!(how, Some(How::FailTask)) {
            clean_up(&mut state);
            return Err("failed by the test".into());
        }
        let mut before = state.tasks[..task].iter();
        let is_locked = state.held.contains(&vmid)
            || before.any(|task| task.end.is_none() && task.locks == vmid);
        // It has the lock file until it ends.
        if is_first && is_locked {
            clean_up(&mut state);
            // `lock_file_full` in `Tools.pm`.
            let file = format!("/var/lock/qemu-server/lock-{vmid}.conf");
            return Err(format!("can't lock file '{file}' - got timeout"));
        }
        state.is_killed = matches!(how, Some(How::KillTask));
        let end = match state.is_killed && !["qmconfig", "qmdestroy"].contains(&kind) {
            true => Err("interrupted by signal".into()),
            false => effect(&mut state),
        };
        state.is_killed = false;
        state.look_after(&format!("a part of {kind}"));
        end
    }

    fn finish(&self, task: usize, end: Result<(), String>, how: Option<How>) {
        let mut state = self.lock();
        let (kind, vmid) = (state.tasks[task].kind, state.tasks[task].locks);
        let good = match how {
            Some(How::WarnTask) => "WARNINGS: 1",
            _ => "OK",
        };
        let is_started = kind == "qmstart" && end.is_ok();
        state.tasks[task].end = Some(end.err().unwrap_or(good.into()));
        if !is_started {
            return;
        }
        let guest = state.guests.get_mut(&vmid).unwrap();
        let off = CancellationToken::new();
        guest.off = Some(off.clone());
        let (time, hook) = (state.task_time, state.hook.clone());
        drop(state);
        // The guest agent is one of the last things to start in the VM.
        let (fake, is_off) = (self.clone(), off.clone());
        tokio::spawn(async move {
            tokio::time::sleep(time).await;
            if let Some(guest) = fake.lock().guests.get_mut(&vmid) {
                guest.agent_answers = !is_off.is_cancelled();
            }
        });
        if let Some(hook) = hook {
            hook(Started {
                vmid,
                proxmox: self.clone(),
                off,
            });
        }
    }
}

/// As Proxmox says it: in the status line, and in the body.
fn refusal(Refusal(status, message): Refusal) -> Response<Body> {
    let mut response = Response::new(Body::from(
        json!({ "data": null, "message": format!("{message}\n") }).to_string(),
    ));
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    let reason = ReasonPhrase::try_from(message.into_bytes()).unwrap();
    response.extensions_mut().insert(reason);
    response
}

/// The slots of a VM's drives.
fn is_drive(key: &str) -> bool {
    let kind = key.trim_end_matches(|c: char| c.is_ascii_digit());
    kind != key && ["ide", "sata", "scsi", "virtio", "unused"].contains(&kind)
}

/// The volume that an entry of a configuration names.
fn volume_in(key: &str, value: &str) -> Option<String> {
    let volume = value.split(',').next().filter(|_| is_drive(key))?;
    volume.contains(':').then(|| volume.into())
}

/// Whether Proxmox takes the volume for one of this guest: by its name.
fn is_of(volume: &str, vmid: u32) -> bool {
    let name = volume.rsplit([':', '/']).next().unwrap_or_default();
    name.starts_with(&format!("vm-{vmid}-")) || name.starts_with(&format!("base-{vmid}-"))
}

/// Refuses a parameter that is not in `known`, as Proxmox does.
fn only(parameters: &Parameters, known: &[&str]) -> Result<(), Refusal> {
    match parameters
        .keys()
        .find(|name| !known.contains(&name.as_str()))
    {
        Some(name) => refused(
            400,
            format!("Parameter verification failed. {name}: property is not defined in schema"),
        ),
        None => Ok(()),
    }
}

/// Of all of it, also what is pending, as Proxmox takes it of the whole file.
fn digest(guest: &Guest) -> String {
    digest_of(&(&guest.config, &guest.pending))
}

fn digest_of(what: &impl std::fmt::Debug) -> String {
    let hash = Sha256::digest(format!("{what:?}"));
    hash[..20]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl State {
    fn look_after(&mut self, what: &str) {
        let Some(kept) = &self.kept else {
            return;
        };
        let guest = self.guests.get(&kept.vmid);
        let volume = volume_in(kept.slot, &kept.value).unwrap();
        let is_kept = guest.is_some_and(|guest| {
            guest.config.get(kept.slot) == Some(&kept.value)
                && !guest.pending.contains_key(kept.slot)
                && guest.volumes().filter(|named| *named == volume).count() == 1
        }) && self.volumes.get(&volume) == Some(&kept.bytes);
        if !is_kept {
            self.not_kept.push(what.into());
        }
    }

    fn is_away(&self) -> bool {
        self.away_until.is_some_and(|until| Instant::now() < until)
    }

    fn may(&self, path: &str, privilege: &str) -> bool {
        let privileges = self.privileges.get(path);
        privileges.is_some_and(|privileges| privileges.contains(privilege))
    }

    /// The privileges on `path`, also those set further up.
    fn effective(&self, path: &str) -> BTreeSet<String> {
        let ends = path.match_indices('/').map(|(at, _)| at).skip(1);
        let mut above: Vec<&str> = ends.map(|end| &path[..end]).collect();
        above.extend(["/", path]);
        let found = above.iter().filter_map(|path| self.privileges.get(*path));
        found.flatten().cloned().collect()
    }

    fn may_any(&self, path: &str, privileges: &[&str]) -> bool {
        let effective = self.effective(path);
        privileges.iter().any(|name| effective.contains(*name))
    }

    fn is_seen(&self, vmid: u32, guest: &Guest) -> bool {
        let pool = guest.pool.as_ref();
        pool.is_some_and(|pool| self.may(&format!("/pool/{pool}"), "VM.Audit"))
            || self.may("/vms", "VM.Audit")
            || self.may(&format!("/vms/{vmid}"), "VM.Audit")
    }

    /// A VM that the token may see.
    fn guest(&mut self, vmid: u32) -> Result<&mut Guest, Refusal> {
        match self.guests.get(&vmid) {
            Some(guest) if !self.is_seen(vmid, guest) => refused(
                403,
                format!("Permission check failed (/vms/{vmid}, VM.Audit)"),
            ),
            Some(guest) if !guest.is_container => Ok(self.guests.get_mut(&vmid).unwrap()),
            _ => {
                let file = format!("nodes/{NODE}/qemu-server/{vmid}.conf");
                refused(500, format!("Configuration file '{file}' does not exist"))
            }
        }
    }

    /// The guest of a task, unless Proxmox has locked it for something else,
    /// such as a backup (`check_lock` in `AbstractConfig.pm`).
    fn unlocked(&mut self, vmid: u32) -> Result<&mut Guest, String> {
        let guest = self.guests.get_mut(&vmid).ok_or("no such VM")?;
        match guest.config.get("lock") {
            Some(lock) => Err(format!("VM is locked ({lock})")),
            None => Ok(guest),
        }
    }

    fn call(
        &mut self,
        method: &Method,
        path: &[&str],
        parameters: Parameters,
    ) -> Result<Done, Refusal> {
        let data = |value: Value| Ok(Done::Data(value));
        let p = &parameters;
        match (method.as_str(), path) {
            ("GET", ["version"]) => {
                only(p, &[])?;
                data(json!({ "version": self.version, "release": "9.3", "repoid": "0" }))
            }
            ("GET", ["access", "permissions"]) => {
                only(p, &["path"])?;
                data(self.permissions(p.get("path")))
            }
            ("GET", ["cluster", "resources"]) => {
                only(p, &["type"])?;
                data(self.resources())
            }
            ("GET", ["cluster", "nextid"]) => {
                only(p, &["vmid"])?;
                let vmid = p["vmid"].parse().unwrap();
                let refuse = |why: &str| {
                    let message =
                        format!("Parameter verification failed. vmid: guest ID {vmid} {why}");
                    refused(400, message)
                };
                // First whether some guest has it, and only then the rules for
                // new ones (`nextid` in `API2/Cluster.pm`,
                // `assert_id_satisfies_next_id_settings` in `GuestID.pm`).
                let range = self.vmid_range.clone().unwrap_or(0..u32::MAX);
                match self.guests.contains_key(&vmid) {
                    true => refuse("is already in use"),
                    false if vmid < range.start => refuse(&format!(
                        "is below the lower boundary {} of the next-id range",
                        range.start
                    )),
                    false if vmid >= range.end => refuse(&format!(
                        "is not below the upper boundary {} of the next-id range",
                        range.end
                    )),
                    false if self.is_unique && self.used_vmids.contains(&vmid) => {
                        refuse("was used before")
                    }
                    false => data(vmid.to_string().into()),
                }
            }
            ("GET", ["cluster", "options"]) => {
                only(p, &[])?;
                data(self.options())
            }
            ("GET", ["cluster", "sdn", "vnets"]) => {
                only(p, &[])?;
                let seen = self.vnets.iter().filter(|(vnet, zone)| {
                    let path = format!("/sdn/zones/{zone}/{vnet}");
                    self.may_any(&path, &["SDN.Audit", "SDN.Allocate"])
                });
                data(
                    seen.map(|(vnet, zone)| json!({ "vnet": vnet, "zone": zone, "type": "vnet" }))
                        .collect(),
                )
            }
            ("GET", ["nodes", NODE, "tasks"]) => {
                only(p, &["source", "limit", "vmid"])?;
                assert_eq!(p["source"], "active", "ended tasks are not kept apart");
                let tasks = self.tasks.iter();
                let tasks = tasks.filter(|task| task.vmid.to_string() == p["vmid"]);
                // Those that ended lately are among them (`API2/Tasks.pm`).
                let shown = tasks.map(|task| match &task.end {
                    None => json!({ "upid": task.upid, "status": "RUNNING" }),
                    Some(end) => json!({ "upid": task.upid, "status": end, "endtime": 1 }),
                });
                data(shown.collect())
            }
            ("GET", ["nodes", NODE, "tasks", upid, "status"]) => {
                only(p, &[])?;
                // The path is not decoded otherwise.
                let upid = percent_decoded(upid);
                match self.tasks.iter().find(|task| task.upid == upid) {
                    None => refused(500, "no such task"),
                    Some(Task { end: None, .. }) => data(json!({ "status": "running" })),
                    Some(Task { end: Some(end), .. }) => {
                        data(json!({ "status": "stopped", "exitstatus": end }))
                    }
                }
            }
            ("GET", ["nodes", NODE, "storage", STORAGE, "status"]) => data(json!({
                "active": u8::from(self.storage_is_active), "enabled": 1,
                "content": self.storage_content, "type": "zfspool",
            })),
            ("GET", ["nodes", NODE, "storage", storage, "status"]) => {
                refused(500, format!("storage '{storage}' does not exist"))
            }
            ("GET", ["nodes", NODE, "network"]) => {
                only(p, &["type"])?;
                // Those that the token may not use or see are left out
                // (`API2/Network.pm`, `get_local_vnets` in `Network/SDN.pm`).
                let may = |zone: &str, name: &str| {
                    let path = format!("/sdn/zones/{zone}/{name}");
                    self.may_any(&path, &["SDN.Audit", "SDN.Use"])
                };
                let bridges = self.bridges.iter();
                let bridges = bridges.filter(|name| may("localnetwork", name));
                let mut shown: Vec<Value> = bridges
                    .map(|name| json!({ "iface": name, "type": "bridge", "active": 1 }))
                    .collect();
                let vnets = self.vnets.iter().filter(|(vnet, zone)| may(zone, vnet));
                shown.extend(
                    vnets.map(|(vnet, _)| json!({ "iface": vnet, "type": "vnet", "active": "1" })),
                );
                data(shown.into())
            }
            (_, ["nodes", NODE, "qemu", vmid, rest @ ..]) => {
                let vmid = vmid.parse().unwrap();
                self.call_guest(method, vmid, rest, parameters)
            }
            ("GET" | "POST" | "PUT" | "DELETE", ["nodes", node, ..]) if *node != NODE => {
                refused(500, format!("hostname lookup '{node}' failed"))
            }
            _ => refused(
                501,
                format!("Method '{method} /{}' not implemented", path.join("/")),
            ),
        }
    }

    fn call_guest(
        &mut self,
        method: &Method,
        vmid: u32,
        rest: &[&str],
        parameters: Parameters,
    ) -> Result<Done, Refusal> {
        let data = |value: Value| Ok(Done::Data(value));
        let task = |kind, effect: Effect| {
            Ok(Done::Task {
                kind,
                vmid,
                locks: vmid,
                effects: vec![effect],
            })
        };
        let p = &parameters;
        match (method.as_str(), rest) {
            ("GET", ["config"]) => {
                only(p, &["current"])?;
                let is_current = p.get("current").is_some_and(|current| current == "1");
                let guest = self.guest(vmid)?;
                let mut config = guest.config.clone();
                if !is_current {
                    config.extend(guest.pending.clone());
                    config.retain(|_, value| !value.is_empty());
                }
                let mut shown: Map<String, Value> = config
                    .into_iter()
                    .map(|(key, value)| match (key.as_str(), value.parse::<u32>()) {
                        ("cores" | "onboot" | "protection" | "template", Ok(number)) => {
                            (key, number.into())
                        }
                        _ => (key, value.into()),
                    })
                    .collect();
                shown.insert("digest".into(), digest(guest).into());
                data(shown.into())
            }
            ("GET", ["status", "current"]) => {
                let is_running = self.guest(vmid)?.off.is_some();
                let status = match is_running {
                    _ if self.hides_power => "unknown",
                    true => "running",
                    false => "stopped",
                };
                data(json!({ "vmid": vmid, "status": status }))
            }
            // Also without any the VM as it is now is listed.
            ("GET", ["snapshot"]) => {
                only(p, &[])?;
                let guest = self.guest(vmid)?;
                let names = guest.snapshots.keys().map(String::as_str);
                let names = names.chain(["current"]);
                data(names.map(|name| json!({ "name": name })).collect())
            }
            ("POST", ["clone"]) => self.clone_guest(vmid, p),
            ("POST", ["config"]) => {
                self.check_config(vmid, p)?;
                task(
                    "qmconfig",
                    Box::new(move |state| state.configure(vmid, parameters)),
                )
            }
            ("POST", ["status", "start"]) => {
                only(p, &[])?;
                self.guest(vmid)?;
                task(
                    "qmstart",
                    Box::new(move |state| {
                        let guest = state.guests.get(&vmid).ok_or("no such VM")?;
                        if guest.config.contains_key("template") {
                            return Err("you can't start a vm if it's a template".into());
                        }
                        let is_running = guest.off.is_some();
                        state.unlocked(vmid)?;
                        if is_running {
                            return Err(format!("VM {vmid} already running"));
                        }
                        state.apply_pending(vmid);
                        Ok(())
                    }),
                )
            }
            ("POST", ["status", "stop"]) => {
                only(p, &[])?;
                self.guest(vmid)?;
                task("qmstop", Box::new(move |state| state.stop_unlocked(vmid)))
            }
            ("POST", ["status", "shutdown"]) => {
                only(p, &["timeout"])?;
                self.guest(vmid)?;
                task(
                    "qmshutdown",
                    Box::new(move |state| {
                        let is_running = state.guests.get(&vmid).is_some_and(|g| g.off.is_some());
                        if is_running && state.ignores_shutdown {
                            state.unlocked(vmid)?;
                            return Err("VM quit/powerdown failed - got timeout".into());
                        }
                        state.stop_unlocked(vmid)
                    }),
                )
            }
            ("DELETE", []) => {
                only(p, &["purge", "destroy-unreferenced-disks"])?;
                let is_on = |name: &str| p.get(name).is_some_and(|on| on == "1");
                let (purges, others) = (is_on("purge"), is_on("destroy-unreferenced-disks"));
                self.guest(vmid)?;
                // Of all that is wrong, these two alone show in the call, and
                // are looked at again in the task (`$early_checks`, `Qemu.pm`).
                self.may_be_destroyed(vmid)
                    .map_err(|why| Refusal(500, why))?;
                self.used_vmids.insert(vmid);
                // First the volumes go and the configuration is another, then
                // the VM leaves its pool, and only at the end its VMID is free
                // (`destroy_vm`, `remove_vm_access` and `destroy_config` there).
                Ok(Done::Task {
                    kind: "qmdestroy",
                    vmid,
                    locks: vmid,
                    effects: vec![
                        Box::new(move |state| {
                            state.may_be_destroyed(vmid)?;
                            state.unlocked(vmid)?;
                            state.free_volumes(vmid, others);
                            if state.is_killed {
                                return Err("interrupted by signal".into());
                            }
                            let guest = state.guests.get_mut(&vmid).unwrap();
                            *guest = Guest {
                                pool: guest.pool.take(),
                                config: [("lock".into(), "destroyed".into())].into(),
                                ..Guest::default()
                            };
                            Ok(())
                        }),
                        Box::new(move |state| {
                            state.guests.get_mut(&vmid).ok_or("no such VM")?.pool = None;
                            if purges {
                                state.backup_jobs.remove(&vmid);
                            }
                            Ok(())
                        }),
                        Box::new(move |state| {
                            state.guests.remove(&vmid);
                            Ok(())
                        }),
                    ],
                })
            }
            ("POST", ["agent", what]) => {
                let is_mute = self.is_mute;
                let guest = self.guest(vmid)?;
                if !guest.config.contains_key("agent") {
                    return refused(500, "No QEMU guest agent configured");
                }
                if guest.off.is_none() {
                    return refused(500, format!("VM {vmid} is not running"));
                }
                if !guest.agent_answers || is_mute {
                    return refused(500, "QEMU guest agent is not running");
                }
                let os = volume_in("scsi0", &guest.config["scsi0"]).unwrap();
                match *what {
                    "ping" => {
                        only(p, &[])?;
                        data(json!({ "result": {} }))
                    }
                    "file-write" => {
                        only(p, &["file", "content", "encode"])?;
                        if p["content"].len() > 60 * 1024 {
                            return refused(
                                400,
                                "content: value may only be 61440 characters long",
                            );
                        }
                        let file = (os, p["file"].clone());
                        self.files.insert(file, p["content"].clone());
                        data(Value::Null)
                    }
                    _ => refused(501, "not implemented"),
                }
            }
            // It has a configuration and a lock of its own.
            (_, ["firewall", rest @ ..]) => self.guest(vmid)?.call_firewall(method, rest, p),
            _ => refused(501, "not implemented"),
        }
    }

    fn permissions(&self, path: Option<&String>) -> Value {
        let shown = |privileges: &BTreeSet<String>| -> Value {
            privileges
                .iter()
                .map(|name| (name.clone(), json!(1)))
                .collect::<Map<_, _>>()
                .into()
        };
        if let Some(path) = path {
            return json!({ path: shown(&self.effective(path)) });
        }
        let mut all: Map<String, Value> = self
            .privileges
            .iter()
            .map(|(path, privileges)| (path.clone(), shown(privileges)))
            .collect();
        // What a pool gives is listed for each of its guests.
        for (vmid, guest) in &self.guests {
            let pool = guest.pool.as_ref().map(|pool| format!("/pool/{pool}"));
            if let Some(privileges) = pool.and_then(|pool| self.privileges.get(&pool)) {
                all.entry(format!("/vms/{vmid}"))
                    .or_insert(shown(privileges));
            }
        }
        all.into()
    }

    /// Without `Sys.Audit` only which tags the token may set besides new ones:
    /// not whether it may set new ones (`get_options` in `API2/Cluster.pm`,
    /// `get_allowed_tags` in `GuestHelpers.pm`).
    fn options(&self) -> Value {
        let is_listed = ["free", "existing"].contains(&self.user_allow.as_str());
        let seen = self
            .guests
            .iter()
            .filter(|(vmid, guest)| self.is_seen(**vmid, guest));
        let tags: BTreeSet<&str> = seen
            .filter(|_| is_listed)
            .filter_map(|(_, guest)| guest.config.get("tags"))
            .flat_map(|tags| tags.split(';'))
            .filter(|tag| !self.registered_tags.iter().any(|only| only == tag))
            .collect();
        let mut options = json!({ "allowed-tags": tags });
        if self.may("/", "Sys.Audit") {
            options["user-tag-access"] = json!({ "user-allow": self.user_allow });
            options["registered-tags"] = json!(self.registered_tags);
        }
        options
    }

    fn resources(&self) -> Value {
        let seen = self
            .guests
            .iter()
            .filter(|(vmid, guest)| self.is_seen(**vmid, guest));
        seen.map(|(vmid, guest)| {
            let mut entry = json!({
                "id": format!("qemu/{vmid}"),
                "type": if guest.is_container { "lxc" } else { "qemu" },
                "vmid": vmid,
                "node": NODE,
                "status": "unknown",
            });
            let broadcast = match self.statistics {
                Statistics::Live => Some(guest),
                Statistics::Frozen => self.frozen.get(vmid),
                Statistics::Missing => None,
            };
            if let Some(guest) = broadcast {
                let is_running = guest.off.is_some();
                entry["status"] = if is_running { "running" } else { "stopped" }.into();
                entry["template"] = u8::from(guest.config.contains_key("template")).into();
                entry["name"] = guest.config.get("name").cloned().into();
            }
            for key in ["tags", "lock"] {
                if let Some(value) = guest.config.get(key) {
                    entry[key] = value.clone().into();
                }
            }
            if let Some(pool) = &guest.pool {
                entry["pool"] = pool.clone().into();
            }
            entry
        })
        .collect()
    }

    fn stop(&mut self, vmid: u32) {
        if let Some(guest) = self.guests.get_mut(&vmid) {
            guest.agent_answers = false;
            if let Some(off) = guest.off.take() {
                off.cancel();
            }
        }
    }

    /// A new volume of the guest, with the lowest number that is free: one that
    /// was destroyed gives its name to the next.
    fn new_volume(&mut self, vmid: u32, base: Option<&str>, bytes: Vec<u8>) -> String {
        let is_taken = |name: &str| {
            let mut volumes = self.volumes.keys();
            volumes.any(|volume| volume.rsplit([':', '/']).next() == Some(name))
        };
        let name = (0..)
            .map(|number| format!("vm-{vmid}-disk-{number}"))
            .find(|name| !is_taken(name))
            .unwrap();
        let volume = match base {
            Some(base) => format!("{base}/{name}"),
            None => format!("{STORAGE}:{name}"),
        };
        self.volumes.insert(volume.clone(), bytes);
        volume
    }

    fn free(&mut self, volume: &str) {
        if self.volumes.remove(volume).is_some() {
            self.files.retain(|(on, _), _| on != volume);
            self.destroyed.push(volume.into());
        }
    }

    /// Stops the VM if it runs. One that is off is left alone, locked or not
    /// (`_do_vm_stop` in `QemuServer.pm`).
    fn stop_unlocked(&mut self, vmid: u32) -> Result<(), String> {
        let guest = self.guests.get(&vmid).ok_or("no such VM")?;
        if guest.off.is_some() {
            self.unlocked(vmid)?;
            self.stop(vmid);
        }
        Ok(())
    }

    fn may_be_destroyed(&self, vmid: u32) -> Result<(), String> {
        let guest = self.guests.get(&vmid).ok_or("no such VM")?;
        if guest.is_protected() {
            return Err(format!("can't remove VM {vmid} - protection mode enabled"));
        }
        if guest.off.is_some() {
            return Err(format!("VM {vmid} is running - destroy failed"));
        }
        Ok(())
    }

    /// Everything that the configuration names and that is the guest's, also
    /// what is pending or unused. Only the first if the task is killed.
    fn free_volumes(&mut self, vmid: u32, others: bool) {
        let Some(guest) = self.guests.get(&vmid) else {
            return;
        };
        let mut volumes: BTreeSet<String> = guest
            .volumes()
            .filter(|volume| is_of(volume, vmid))
            .collect();
        if others {
            volumes.extend(self.volumes.keys().filter(|v| is_of(v, vmid)).cloned());
        }
        let most = if self.is_killed { 1 } else { volumes.len() };
        for volume in volumes.iter().take(most) {
            self.free(volume);
        }
    }

    /// A linked clone. Until its task ends the new guest has a lock and nothing
    /// else, and is in no pool; the task is the template's.
    fn clone_guest(&mut self, vmid: u32, p: &Parameters) -> Result<Done, Refusal> {
        only(p, &["newid", "name", "description", "pool", "full"])?;
        let source = self.guest(vmid)?.config.clone();
        if !source.contains_key("template") || p["full"] != "0" {
            return refused(500, "the fake makes linked clones of templates only");
        }
        let new: u32 = p["newid"].parse().unwrap();
        if self.guests.contains_key(&new) {
            let message = format!("unable to create VM {new}: config file already exists");
            return refused(500, message);
        }
        let locked = BTreeMap::from([("lock".to_owned(), "clone".to_owned())]);
        self.guests.insert(
            new,
            Guest {
                config: locked,
                ..Guest::default()
            },
        );
        let p = p.clone();
        Ok(Done::Task {
            kind: "qmclone",
            vmid,
            locks: new,
            effects: vec![Box::new(move |state| {
                let mut config = source;
                config.remove("template");
                config.insert("name".into(), p["name"].clone());
                config.insert("description".into(), p["description"].clone());
                if let Some(id) = config.get_mut("smbios1") {
                    *id = format!("uuid={}", uuid::Uuid::new_v4());
                }
                for (key, value) in config.iter_mut() {
                    if key.starts_with("net") {
                        let mac = format!("BC:24:11:00:{:02X}:{:02X}", new >> 8 & 0xff, new & 0xff);
                        *value = value.replace("BC:24:11:00:00:00", &mac);
                    }
                    let Some(volume) = volume_in(key, value) else {
                        continue;
                    };
                    let made = match volume.ends_with("cloudinit") {
                        true => {
                            let made = format!("{STORAGE}:vm-{new}-cloudinit");
                            state.volumes.insert(made.clone(), Vec::new());
                            made
                        }
                        false => {
                            let bytes = state.volumes[&volume].clone();
                            state.new_volume(new, Some(&volume), bytes)
                        }
                    };
                    *value = value.replace(&volume, &made);
                }
                let guest = state.guests.get_mut(&new).ok_or("no such VM")?;
                guest.config = config;
                guest.pool = Some(p["pool"].clone());
                Ok(())
            })],
        })
    }

    /// What Proxmox checks before the task begins: the first
    /// `$load_and_check_config` in `update_vm_api`, `Qemu.pm`. That a disk is
    /// protected is not among it.
    fn check_config(&mut self, vmid: u32, p: &Parameters) -> Result<(), Refusal> {
        only(
            p,
            &[
                "agent",
                "cores",
                "delete",
                "description",
                "digest",
                "ide2",
                "ipconfig0",
                "memory",
                "name",
                "nameserver",
                "net0",
                "onboot",
                "protection",
                "revert",
                "scsi0",
                "scsi1",
                "tags",
            ],
        )?;
        self.guest(vmid)?;
        self.may_be_configured(vmid, p)
            .map_err(|why| Refusal(500, why))
    }

    fn may_be_configured(&mut self, vmid: u32, p: &Parameters) -> Result<(), String> {
        let guest = self.guests.get(&vmid).ok_or("no such VM")?;
        if p.get("digest").is_some_and(|sent| *sent != digest(guest)) {
            return Err("checksum mismatch (file change by other user?)".into());
        }
        self.unlocked(vmid).map(drop)
    }

    /// `$updatefn` in `update_vm_api`, `Qemu.pm`. It is not all or nothing: each
    /// setting is written as pending by itself, in no order, and all are applied
    /// at the end. What a task leaves that did not get there is applied by the
    /// next one, or by the next start.
    fn configure(&mut self, vmid: u32, mut p: Parameters) -> Result<(), String> {
        self.may_be_configured(vmid, &p)?;
        p.remove("digest");
        let named = |names: Option<String>| -> Vec<String> {
            let names = names.unwrap_or_default();
            names
                .split(',')
                .filter(|n| !n.is_empty())
                .map(Into::into)
                .collect()
        };
        let mut delete = named(p.remove("delete"));
        for key in named(p.remove("revert")) {
            let guest = &self.guests[&vmid];
            match guest.config.get(&key) {
                Some(value) => {
                    p.insert(key, value.clone());
                }
                None if guest.pending.contains_key(&key) => delete.push(key),
                None => {}
            }
        }
        for key in &delete {
            self.delete(vmid, key)?;
        }
        let changed: Vec<String> = p.keys().cloned().collect();
        let written = match self.is_killed {
            true => p.len().div_ceil(2),
            false => p.len(),
        };
        for (key, value) in p.into_iter().take(written) {
            let waiting = self.guests[&vmid].pending.get(&key).cloned();
            if waiting.as_ref() == Some(&value) {
                continue;
            }
            // A disk that was to come is not lost.
            if let Some(volume) = waiting.and_then(|waiting| volume_in(&key, &waiting)) {
                self.guests.get_mut(&vmid).unwrap().pending.remove(&key);
                self.keep_unused(vmid, volume);
            }
            let value = match is_drive(&key) {
                true => self.prepare_disk(vmid, &value)?,
                false => value,
            };
            let guest = self.guests.get_mut(&vmid).unwrap();
            guest.pending.insert(key, value);
            guest.tidy();
        }
        if self.is_killed {
            return Err("interrupted by signal".into());
        }
        let guest = self.guests.get_mut(&vmid).unwrap();
        let config = &guest.config;
        guest
            .pending
            .retain(|key, value| config.get(key) != Some(value));
        if guest.off.is_none() {
            self.apply_pending(vmid);
            return Ok(());
        }
        // Disks and network cards are changed while the VM runs, as `hotplug`
        // is `network,disk,usb` unless it says otherwise
        // (`vmconfig_hotplug_pending` in `QemuServer.pm`).
        for key in guest.pending.keys().cloned().collect::<Vec<_>>() {
            let is_plain = ["description", "name", "onboot", "protection", "tags"];
            let is_plugged = is_drive(&key) || key.starts_with("net");
            if is_plain.contains(&key.as_str()) || is_plugged && changed.contains(&key) {
                self.apply(vmid, &key);
            }
        }
        Ok(())
    }

    fn delete(&mut self, vmid: u32, key: &str) -> Result<(), String> {
        let guest = self.guests.get_mut(&vmid).unwrap();
        if is_drive(key) && guest.is_protected() {
            let what = match key.starts_with("unused") {
                true => format!("can't remove unused disk '{key}'"),
                false => format!("can't remove drive '{key}'"),
            };
            return Err(format!("{what} - protection mode enabled"));
        }
        let waiting = guest.pending.remove(key).and_then(|w| volume_in(key, &w));
        let old = guest
            .config
            .remove(key)
            .and_then(|old| volume_in(key, &old));
        let is_unused = key.starts_with("unused");
        for volume in waiting.into_iter().chain(old) {
            // A snapshot has it as a disk, not as an unused one
            // (`is_volume_in_use` in `QemuServer/Drive.pm`).
            let guest = &self.guests[&vmid];
            let mut kept = guest.snapshots.values().flatten();
            let is_used = guest.volumes().any(|used| used == volume)
                || kept.any(|(key, value)| {
                    !key.starts_with("unused") && volume_in(key, value).as_ref() == Some(&volume)
                });
            match is_unused && is_of(&volume, vmid) {
                true if is_used => {
                    let guest = self.guests.get_mut(&vmid).unwrap();
                    guest.config.insert(key.into(), volume.clone());
                    return Err(format!(
                        "unable to delete '{volume}' - volume is still in use"
                    ));
                }
                true => self.free(&volume),
                false if is_unused => {}
                false => self.keep_unused(vmid, volume),
            }
        }
        Ok(())
    }

    fn apply_pending(&mut self, vmid: u32) {
        let pending = &self.guests[&vmid].pending;
        for key in pending.keys().cloned().collect::<Vec<_>>() {
            self.apply(vmid, &key);
        }
    }

    /// A disk that is replaced becomes an unused one. One that is pulled from a
    /// running VM is no longer whole, and its system stops.
    fn apply(&mut self, vmid: u32, key: &str) {
        let guest = self.guests.get_mut(&vmid).unwrap();
        let value = guest.pending.remove(key).unwrap();
        if value.is_empty() {
            if let Some(old) = guest
                .config
                .remove(key)
                .and_then(|old| volume_in(key, &old))
            {
                self.keep_unused(vmid, old);
            }
            return;
        }
        let new = volume_in(key, &value);
        let old = guest.config.insert(key.into(), value);
        guest.tidy();
        let old = old.and_then(|old| volume_in(key, &old));
        let Some(old) = old.filter(|old| Some(old) != new.as_ref()) else {
            return;
        };
        if guest.off.is_some() {
            guest.agent_answers = false;
            self.volumes.insert(old.clone(), TORN.into());
        }
        self.keep_unused(vmid, old);
    }

    fn keep_unused(&mut self, vmid: u32, volume: String) {
        let guest = self.guests.get_mut(&vmid).unwrap();
        let is_kept = guest.volumes().any(|kept| kept == volume);
        if is_kept || !is_of(&volume, vmid) || volume.ends_with("cloudinit") {
            return;
        }
        let slot = (0..)
            .map(|number| format!("unused{number}"))
            .find(|slot| !guest.config.contains_key(slot))
            .unwrap();
        guest.config.insert(slot, volume);
    }

    /// Makes the volume that `storage:size` stands for, empty or a copy.
    fn prepare_disk(&mut self, vmid: u32, value: &str) -> Result<String, String> {
        let mut parts: Vec<String> = value.split(',').map(Into::into).collect();
        let size = parts[0].strip_prefix(&format!("{STORAGE}:"));
        let Some(size) = size.ok_or("no such storage")?.parse::<u32>().ok() else {
            return match self.volumes.contains_key(&parts[0]) {
                true => Ok(value.into()),
                false => Err(format!("volume '{}' does not exist", parts[0])),
            };
        };
        let from = parts
            .iter()
            .find_map(|part| part.strip_prefix("import-from="));
        let bytes = match from {
            Some(from) if size == 0 => {
                let bytes = self.volumes.get(from).cloned();
                bytes.ok_or(format!("volume '{from}' does not exist"))?
            }
            Some(_) => return Err("the size must be 0 with import-from".into()),
            None if size == 0 => return Err("a disk cannot be empty".into()),
            None => Vec::new(),
        };
        parts.retain(|part| !part.starts_with("import-from="));
        parts[0] = self.new_volume(vmid, None, bytes);
        parts.push(format!("size={}G", size.max(3)));
        Ok(parts.join(","))
    }
}

impl Guest {
    fn is_protected(&self) -> bool {
        self.config.get("protection").is_some_and(|on| on == "1")
    }

    /// Every volume that it names, also what is pending or unused.
    fn volumes(&self) -> impl Iterator<Item = String> + '_ {
        let entries = self.config.iter().chain(&self.pending);
        entries.filter_map(|(key, value)| volume_in(key, value))
    }

    /// An unused volume that is in a slot, or is to be, is no longer unused
    /// (`write_vm_config` in `QemuServer.pm`).
    fn tidy(&mut self) {
        let entries = self.config.iter().chain(&self.pending);
        let used: BTreeSet<String> = entries
            .filter(|(key, _)| !key.starts_with("unused"))
            .filter_map(|(key, value)| volume_in(key, value))
            .collect();
        self.config.retain(|key, value| {
            let volume = volume_in(key, value).filter(|_| key.starts_with("unused"));
            volume.is_none_or(|volume| !used.contains(&volume))
        });
    }

    /// Refuses a change to something that is another by now, if it says to
    /// what (`assert_if_modified` in `Tools.pm`).
    fn check_digest(p: &Parameters, now: &impl std::fmt::Debug) -> Result<(), Refusal> {
        match p.get("digest") {
            Some(sent) if *sent != digest_of(now) => refused(
                500,
                "detected modified configuration - file changed by other user? Try again.",
            ),
            _ => Ok(()),
        }
    }

    fn call_firewall(
        &mut self,
        method: &Method,
        rest: &[&str],
        p: &Parameters,
    ) -> Result<Done, Refusal> {
        let done = |value: Value| Ok(Done::Data(value));
        match (method.as_str(), rest) {
            ("PUT", ["options"]) => {
                only(
                    p,
                    &[
                        "dhcp",
                        "digest",
                        "enable",
                        "ipfilter",
                        "macfilter",
                        "ndp",
                        "policy_in",
                        "policy_out",
                        "radv",
                    ],
                )?;
                Self::check_digest(p, &self.firewall)?;
                self.firewall.extend(p.clone());
                self.firewall.remove("digest");
                done(Value::Null)
            }
            ("GET", ["options"]) => {
                let mut shown = json!(self.firewall);
                shown["digest"] = digest_of(&self.firewall).into();
                done(shown)
            }
            ("GET", ["rules"]) => {
                let mut shown = json!(self.rules);
                for rule in shown.as_array_mut().unwrap() {
                    rule["digest"] = digest_of(&self.rules).into();
                }
                done(shown)
            }
            ("POST", ["rules"]) => {
                only(p, &["action", "dest", "dport", "enable", "proto", "type"])?;
                // A new rule comes before the others.
                self.rules.insert(0, p.clone());
                done(Value::Null)
            }
            ("DELETE", ["rules", position]) => {
                only(p, &["digest"])?;
                Self::check_digest(p, &self.rules)?;
                let position: usize = position.parse().unwrap();
                if position >= self.rules.len() {
                    return refused(500, format!("no rule at position {position}"));
                }
                self.rules.remove(position);
                done(Value::Null)
            }
            ("GET", ["ipset"]) => done(
                self.ipsets
                    .keys()
                    .map(|name| json!({ "name": name }))
                    .collect(),
            ),
            ("POST", ["ipset"]) => {
                only(p, &["name"])?;
                if self.ipsets.contains_key(&p["name"]) {
                    return refused(500, format!("IPSet '{}' already exists", p["name"]));
                }
                self.ipsets.insert(p["name"].clone(), Vec::new());
                done(Value::Null)
            }
            ("POST", ["ipset", name]) => {
                only(p, &["cidr"])?;
                let Some(set) = self.ipsets.get_mut(*name) else {
                    return refused(500, format!("no such IPSet '{name}'"));
                };
                set.push(p["cidr"].clone());
                done(Value::Null)
            }
            ("DELETE", ["ipset", name]) => {
                only(p, &["force"])?;
                let entries = self.ipsets.get(*name).map(Vec::len);
                if entries.is_none() || entries > Some(0) && !p.contains_key("force") {
                    return refused(500, format!("IPSet '{name}' is not empty"));
                }
                self.ipsets.remove(*name);
                done(Value::Null)
            }
            _ => refused(501, "not implemented"),
        }
    }
}

fn percent_decoded(text: &str) -> String {
    // A form decodes the same, but for `+`, which no task has in its name.
    let decoded = url::form_urlencoded::parse(text.as_bytes()).next();
    decoded
        .map(|(text, _)| text.into_owned())
        .unwrap_or_default()
}

pub fn node() -> NodeName {
    NodeName::new(NODE).unwrap()
}

pub fn vmid(number: u32) -> Vmid {
    Vmid::new(number.into()).unwrap()
}
