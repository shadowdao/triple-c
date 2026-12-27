//! A Proxmox inside the test process, over HTTPS. Where data is at stake it
//! does what Proxmox 9 does, which was read from its source: what a change does
//! to disks, what is refused and when, what a guest looks like while it is
//! cloned or destroyed. Volumes hold bytes. The database, the network and the
//! time it takes are not those of a real one. Files named in comments are those
//! of Proxmox: `Qemu.pm` is `PVE/API2/Qemu.pm` of qemu-server.
//!
//! A snapshot keeps the settings and what is on the disks. `AbstractConfig.pm`,
//! which has most of what is said about them here, is that of pve-guest-common.
//!
//! What it does not do: snapshots with memory, replication, waiting 10 seconds for
//! a lock (it fails at once), and checking the token's privileges, but that guests,
//! bridges, VNets and storages are not seen without them, and that snapshots need
//! theirs.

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
use triple_c_web::platforms::{
    FOR_SNAPSHOTS, REQUIRED_ON_BRIDGE, REQUIRED_ON_POOL, REQUIRED_ON_STORAGE,
};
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
    /// Its task runs, and the call is refused with this status all the same. The list of
    /// tasks does not show it: `fork_worker` in `RESTEnvironment.pm` lets the task go, and
    /// fails if `active_workers` cannot write that list after it.
    LoseTask(u16),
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

/// What the storage can do with snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snaps {
    /// LVM-thin, Ceph, qcow2: going back to any (`volume_rollback_is_possible` in
    /// `LvmThinPlugin.pm`).
    Any,
    /// ZFS and volume chains (the same in `ZFSPoolPlugin.pm`).
    NewestOnly,
    /// Raw files and plain LVM.
    None,
}

/// How a task for a snapshot ends before its time.
#[derive(Debug, Clone, Copy)]
enum Break {
    /// Nothing tidies up: the node has died, or the task was killed for good.
    Cut,
    /// An error with this text.
    Error(&'static str),
    /// The same, and while Proxmox tidies up after it, nothing does any more once it has
    /// removed the snapshots of so many disks. Only of a snapshot that is taken.
    CutAtTheEnd(&'static str, usize),
    /// Everything is done, and then there is an error with this text: a write of the
    /// cluster's files may report one and be done all the same. Only of a rollback.
    ErrorAfterAll(&'static str),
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
    /// See [`FakeProxmox::is_missing`].
    missing: Option<Guest>,
    /// The bytes of each volume by its name.
    volumes: BTreeMap<String, Vec<u8>>,
    /// By the volume of the OS disk that they are on, and their path.
    files: BTreeMap<(String, String), String>,
    destroyed: Vec<String>,
    /// The snapshots of each volume, in the order in which they were taken.
    disk_snapshots: BTreeMap<String, Vec<DiskSnapshot>>,
    /// The snapshot that the content of a volume is of. One that is not here is of
    /// now.
    moments: BTreeMap<String, String>,
    /// See [`FakeProxmox::started_with`].
    started: Vec<BTreeMap<String, Option<String>>>,
    snaps: Snaps,
    makes_volumes_anew: bool,
    waits_to_be_stopped: bool,
    /// Whether whoever stops a task comes too late, which changes nothing.
    stops_come_too_late: bool,
    /// After how many disks the next task for a snapshot ends, and how.
    next_break: Option<(usize, Break)>,
    /// See [`FakeProxmox::hide_snapshot_in_next_rollback`].
    hides_later: Option<String>,
    /// When the last snapshot was taken. Each is a second later.
    snapped_at: u64,
    /// The free and total bytes of each storage.
    space: BTreeMap<String, (u64, u64)>,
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
    fail_each: Option<(&'static str, How)>,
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
    /// Whether it runs only for a backup, without the system in it.
    is_paused: bool,
    agent_answers: bool,
    firewall: BTreeMap<String, String>,
    rules: Vec<BTreeMap<String, String>>,
    ipsets: BTreeMap<String, Vec<String>>,
    /// The configuration that each snapshot has kept, with `snaptime`, `snapstate`,
    /// `description` and `parent` of its own, as in the file.
    snapshots: BTreeMap<String, BTreeMap<String, String>>,
}

struct DiskSnapshot {
    name: String,
    bytes: Vec<u8>,
    /// By their path.
    files: BTreeMap<String, String>,
    /// The older snapshot that this content was of already, as in [`State::moments`].
    moment: Option<String>,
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
    /// Whether Proxmox has removed its log since.
    is_forgotten: bool,
    /// Whether somebody has stopped it: it does nothing more.
    is_stopped: bool,
}

/// No call to Proxmox, but it counts like one.
const LET_GO: &str = "GET the test lets the task go";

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
                missing: None,
                volumes: BTreeMap::new(),
                files: BTreeMap::new(),
                destroyed: Vec::new(),
                disk_snapshots: BTreeMap::new(),
                moments: BTreeMap::new(),
                started: Vec::new(),
                snaps: Snaps::NewestOnly,
                makes_volumes_anew: false,
                waits_to_be_stopped: false,
                stops_come_too_late: false,
                next_break: None,
                hides_later: None,
                snapped_at: 1_766_000_000,
                space: BTreeMap::from([(STORAGE.into(), (800 << 30, 1000 << 30))]),
                tasks: Vec::new(),
                privileges: BTreeMap::from([
                    (
                        format!("/pool/{POOL}"),
                        names(&[&REQUIRED_ON_POOL[..], &[FOR_SNAPSHOTS]].concat()),
                    ),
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
                fail_each: None,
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

    /// Every call with `text` in it goes wrong like this.
    pub fn fail_each(&self, text: &'static str, how: How) {
        self.lock().fail_each = Some((text, how));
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
        state.fail_each = None;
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

    /// The next task runs until [`Self::let_task_go`].
    pub fn hold_next_task(&self) {
        self.next_task_waits_for(LET_GO);
    }

    pub fn let_task_go(&self) {
        self.lock().calls.push(LET_GO.into());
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
            is_forgotten: false,
            is_stopped: false,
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

    /// Somebody else takes a snapshot.
    pub fn take_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        state.prepare_snapshot(vmid, name, "").unwrap();
        for (_, volume) in disks(&state.guests[&vmid].config) {
            state.snap_disk(&volume, name).unwrap();
        }
        state.commit_snapshot(vmid, name).unwrap();
    }

    /// Somebody else removes one, whoever has taken it.
    pub fn remove_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        for (_, volume) in disks(&state.guests[&vmid].snapshots[name]) {
            // One that was cut off is not on every disk.
            let _ = state.drop_disk_snapshot(&volume, name);
        }
        state.forget_snapshot(vmid, name);
    }

    /// A snapshot of every disk that is not in Proxmox's list, as another tool makes
    /// it on the storage.
    pub fn hide_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        for (_, volume) in disks(&state.guests[&vmid].config) {
            state.snap_disk(&volume, name).unwrap();
        }
    }

    /// Whoever made it removes it.
    pub fn remove_hidden_snapshot(&self, vmid: u32, name: &str) {
        let mut state = self.lock();
        for (_, volume) in disks(&state.guests[&vmid].config) {
            state.drop_disk_snapshot(&volume, name).unwrap();
        }
    }

    /// The same, right after the next rollback has taken the first disk back.
    pub fn hide_snapshot_in_next_rollback(&self, name: &str) {
        self.lock().hides_later = Some(name.into());
    }

    /// The snapshots in Proxmox's list, by name, with what each has kept.
    pub fn snapshots(&self, vmid: u32) -> BTreeMap<String, BTreeMap<String, String>> {
        self.lock().guests[&vmid].snapshots.clone()
    }

    /// The names of the snapshots that a volume has, in order.
    pub fn snapshots_on(&self, volume: &str) -> Vec<String> {
        let state = self.lock();
        let snapshots = state.disk_snapshots.get(volume).into_iter().flatten();
        snapshots.map(|one| one.name.clone()).collect()
    }

    pub fn snapshots_can(&self, what: Snaps) {
        self.lock().snaps = what;
    }

    /// Whether a rollback removes the volume and makes it anew, as on LVM-thin
    /// (`volume_snapshot_rollback` in `LvmThinPlugin.pm`): if it is cut off, the volume
    /// is missing, and a further rollback fails there.
    pub fn volumes_are_made_anew(&self, yes: bool) {
        self.lock().makes_volumes_anew = yes;
    }

    /// The next task that takes, goes back to or deletes a snapshot ends after so
    /// many disks, as when the node dies: the lock and `snapstate` stay.
    pub fn cut_next_task_after(&self, disks: usize) {
        self.lock().next_break = Some((disks, Break::Cut));
    }

    /// The next task that comes to its third part waits there until somebody stops it, and
    /// dies there also if that was done earlier. A rollback has the lock by then, and has
    /// taken the first disk back.
    pub fn next_task_waits_to_be_stopped(&self) {
        self.lock().waits_to_be_stopped = true;
    }

    /// From now on each task has ended before it can be stopped.
    pub fn stops_come_too_late(&self) {
        self.lock().stops_come_too_late = true;
    }

    /// The next such task has an error in these words: with 0 before it locks the VM,
    /// and otherwise after so many disks.
    pub fn fail_next_task(&self, disks: usize, text: &'static str) {
        self.lock().next_break = Some((disks, Break::Error(text)));
    }

    /// The next rollback takes everything back, and then has an error in these words.
    pub fn fail_next_rollback_after_all(&self, text: &'static str) {
        self.lock().next_break = Some((usize::MAX, Break::ErrorAfterAll(text)));
    }

    /// The next snapshot fails in these words after so many disks, and the node dies when
    /// `tidied` of them are tidied up.
    pub fn fail_and_cut_next_snapshot(&self, disks: usize, text: &'static str, tidied: usize) {
        self.lock().next_break = Some((disks, Break::CutAtTheEnd(text, tidied)));
    }

    /// Somebody else begins to take a snapshot, whose task the token does not see. It is
    /// complete once what this returns is called.
    pub fn others_snapshot(&self, vmid: u32, name: &str) -> impl FnOnce() + use<> {
        let mut state = self.lock();
        state.prepare_snapshot(vmid, name, "").unwrap();
        for (_, volume) in disks(&state.guests[&vmid].config) {
            state.snap_disk(&volume, name).unwrap();
        }
        let (fake, name) = (self.clone(), name.to_owned());
        move || fake.lock().commit_snapshot(vmid, &name).unwrap()
    }

    /// What Proxmox says that is under way with a snapshot, in a word of its own.
    pub fn set_snapstate(&self, vmid: u32, name: &str, word: &str) {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        let kept = guest.snapshots.get_mut(name).unwrap();
        kept.insert("snapstate".into(), word.into());
    }

    /// `qm unlock` on the node.
    pub fn unlock(&self, vmid: u32) {
        self.unset(vmid, "lock");
    }

    /// Somebody else's task, such as a backup, locks the VM until what this returns is
    /// called. The token does not see it in the list of tasks (`API2/Tasks.pm`).
    pub fn others_task(&self, vmid: u32, lock: &'static str) -> impl FnOnce() + use<> {
        self.set(vmid, "lock", lock);
        let fake = self.clone();
        move || {
            let mut state = fake.lock();
            let guest = state.guests.get_mut(&vmid);
            if let Some(guest) = guest.filter(|g| g.config.get("lock").is_some_and(|l| l == lock)) {
                guest.config.remove("lock");
            }
        }
    }

    /// A backup begins, which runs a VM that is off without the system in it, and turns it
    /// off at the end (`enforce_vm_running_for_backup` in `VZDump/QemuServer.pm`). It ends
    /// once what this returns is called.
    pub fn back_up(&self, vmid: u32) -> impl FnOnce() + use<> {
        let mut state = self.lock();
        let guest = state.guests.get_mut(&vmid).unwrap();
        if guest.off.is_none() {
            guest.off = Some(CancellationToken::new());
            guest.is_paused = true;
        }
        drop(state);
        let end = self.others_task(vmid, "backup");
        let fake = self.clone();
        move || {
            let mut state = fake.lock();
            if state.guests.get(&vmid).is_some_and(|guest| guest.is_paused) {
                state.stop(vmid);
            }
            drop(state);
            end();
        }
    }

    /// Proxmox removes the logs of all tasks that have ended, and knows them no more.
    pub fn forget_tasks(&self) {
        for task in &mut self.lock().tasks {
            task.is_forgotten |= task.end.is_some();
        }
    }

    /// How much room a storage has, in bytes. One that is not known yet is there then.
    pub fn set_free(&self, storage: &str, free: u64, total: u64) {
        self.lock().space.insert(storage.into(), (free, total));
    }

    /// For each start through the API the disks that the VM had, and of which snapshot
    /// the content of each was. `None` is what was written since the last start.
    pub fn started_with(&self) -> Vec<BTreeMap<String, Option<String>>> {
        self.lock().started.clone()
    }

    /// Takes away a volume that is in no configuration, and what is on it.
    pub fn lose(&self, volume: &str) {
        let mut state = self.lock();
        state.volumes.remove(volume);
        state.files.retain(|(on, _), _| on != volume);
        state.disk_snapshots.remove(volume);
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

    /// Proxmox says that there is no such VM, though it runs, or knows it again.
    pub fn is_missing(&self, vmid: u32, is_missing: bool) {
        let mut state = self.lock();
        match is_missing {
            true => state.missing = state.guests.remove(&vmid),
            false => {
                let guest = state.missing.take().expect("it was not missing");
                state.guests.insert(vmid, guest);
            }
        }
    }

    /// As `poweroff` in the VM does.
    pub fn power_off(&self, vmid: u32) {
        self.lock().stop(vmid);
    }

    /// Somebody turns it on at Proxmox. Nothing runs in it.
    pub fn power_on(&self, vmid: u32) {
        let mut state = self.lock();
        state.guests.get_mut(&vmid).unwrap().off = Some(CancellationToken::new());
        // What it writes is of now.
        state.disks_as_started(vmid);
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

    /// An administrator puts an empty volume where one is missing.
    pub fn make_volume(&self, volume: &str) {
        let before = self.lock().volumes.insert(volume.into(), Vec::new());
        assert_eq!(before, None, "there is one");
    }

    /// A file on the VM's present OS disk.
    pub fn file(&self, vmid: u32, path: &str) -> Option<String> {
        let os = {
            let state = self.lock();
            // What runs in it notices nothing of that.
            let guest = state.guests.get(&vmid).or(state.missing.as_ref())?;
            volume_in("scsi0", guest.config.get("scsi0")?)?
        };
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
        let meanwhile = {
            let mut state = self.lock();
            let number = state.calls.len() + 1;
            match state.is_away() {
                true => None,
                false => state.meanwhile.remove(&number),
            }
        };
        if let Some(meanwhile) = meanwhile {
            meanwhile(self);
        }
        // Counted and carried out at once: whoever sees the call sees what it did.
        let (number, how, result) = {
            let mut state = self.lock();
            if state.is_away() {
                return gone();
            }
            state.calls.push(call.clone());
            let number = state.calls.len();
            let from = state.fail_from.filter(|(from, _)| number >= *from);
            let how = state.failures.get(&number).copied();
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
            if let Some((_, each)) = state.fail_each.filter(|(text, _)| call.contains(text)) {
                how = Some(each);
            }
            if state.node_is_dead && path.starts_with(&format!("/nodes/{NODE}/")) {
                how = Some(How::Refuse(595));
            }
            if let Some(answer) = state.answer.clone() {
                drop(state);
                return Ok(answer(&Seen {
                    call,
                    headers: head.headers,
                    body: String::from_utf8_lossy(&body).into(),
                }));
            }
            if let Some(How::Away(time)) = how {
                state.away_until = Some(Instant::now() + time);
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
            let result = self.act(&mut state, &head.method, &path, parameters, how, is_lasting);
            state.look_after(&call);
            (number, how, result)
        };
        if let Some(How::Late(time)) = how {
            tokio::time::sleep(time).await;
        }
        while matches!(how, Some(How::Held)) && self.lock().failures.contains_key(&number) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if matches!(how, Some(How::LoseAnswer)) {
            return gone();
        }
        if let Some(How::LoseTask(status)) = how {
            return Ok(refusal(Refusal(status, "unable to open file".into())));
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
        state: &mut State,
        method: &Method,
        path: &str,
        parameters: Parameters,
        how: Option<How>,
        is_lasting: bool,
    ) -> Result<Value, Refusal> {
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
            is_forgotten: matches!(how, Some(How::LoseTask(_))),
            is_stopped: false,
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
                if part == 2 && std::mem::take(&mut fake.lock().waits_to_be_stopped) {
                    let start = Instant::now();
                    while !fake.lock().tasks[number - 1].is_stopped {
                        assert!(start.elapsed() < super::machine::HANGS, "nobody stops it");
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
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
        // The worker is sent a signal, and dies of that (`fork_worker`).
        if state.tasks[task].is_stopped && !state.waits_to_be_stopped {
            clean_up(&mut state);
            return Err("received interrupt".into());
        }
        if matches!(how, Some(How::FailTask)) {
            clean_up(&mut state);
            return Err("failed by the test".into());
        }
        let before = state.tasks[..task].iter();
        let mut before = before.filter(|task| task.end.is_none() && task.locks == vmid);
        // One for a snapshot has the lock file only for moments, and otherwise a lock in
        // the configuration (`lock_config` in `snapshot_create`, `snapshot_delete` and
        // `snapshot_rollback` in `AbstractConfig.pm`).
        let is_locked =
            state.held.contains(&vmid) || before.any(|task| !OF_SNAPSHOTS.contains(&task.kind));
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
        let with = state.disks_as_started(vmid);
        state.started.push(with);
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

/// The kinds of the tasks for snapshots.
const OF_SNAPSHOTS: [&str; 3] = ["qmsnapshot", "qmrollback", "qmdelsnapshot"];
/// How a task ended that nobody ended (`read_status` in `UPID.pm`).
const CUT: &str = "unexpected status";

/// The disks of a configuration, without CD drives, in the order in which Proxmox goes
/// through them (`valid_drive_names` in `QemuServer/Drive.pm`).
fn disks(config: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for kind in ["ide", "scsi", "virtio", "sata"] {
        let slots = config.iter().filter_map(|(slot, value)| {
            let number: u32 = slot.strip_prefix(kind)?.parse().ok()?;
            let is_cd = value.split(',').any(|option| option == "media=cdrom");
            let volume = volume_in(slot, value).filter(|_| !is_cd)?;
            Some((number, slot.clone(), volume))
        });
        let mut slots: Vec<_> = slots.collect();
        slots.sort();
        found.extend(slots.into_iter().map(|(_, slot, volume)| (slot, volume)));
    }
    found
}

/// What a snapshot takes from a configuration, and going back to it puts into one
/// (`__snapshot_copy_config` in `AbstractConfig.pm`).
fn copied(config: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    const NOT_COPIED: [&str; 6] = [
        "snapstate",
        "snaptime",
        "vmstate",
        "lock",
        "digest",
        "description",
    ];
    let entries = config
        .iter()
        .filter(|(key, _)| !NOT_COPIED.contains(&key.as_str()) && !key.starts_with("unused"));
    entries.map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// A configuration as the API gives it.
fn shown(config: BTreeMap<String, String>) -> Map<String, Value> {
    let entries = config.into_iter();
    entries
        .map(|(key, value)| match (key.as_str(), value.parse::<u32>()) {
            ("cores" | "onboot" | "protection" | "snaptime" | "template", Ok(number)) => {
                (key, number.into())
            }
            _ => (key, value.into()),
        })
        .collect()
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

/// Of all of it, also what is pending and the snapshots, as Proxmox takes it of the
/// whole file.
fn digest(guest: &Guest) -> String {
    digest_of(&(&guest.config, &guest.pending, &guest.snapshots))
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

    /// Refuses a call for a guest on which the token has none of these privileges.
    fn needs(&self, vmid: u32, privileges: &[&str]) -> Result<(), Refusal> {
        let pool = self.guests.get(&vmid).and_then(|g| g.pool.as_ref());
        let path = format!("/vms/{vmid}");
        if self.may_any(&path, privileges)
            || pool.is_some_and(|pool| self.may_any(&format!("/pool/{pool}"), privileges))
        {
            return Ok(());
        }
        let names = privileges.join("|");
        refused(403, format!("Permission check failed ({path}, {names})"))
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
                let tasks = tasks.filter(|task| !task.is_forgotten);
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
                let mut tasks = self.tasks.iter();
                match tasks.find(|task| task.upid == upid && !task.is_forgotten) {
                    // `raise_param_exc` in `read_task_status`, `API2/Tasks.pm`, if its log
                    // is not there.
                    None => refused(400, "Parameter verification failed. upid: no such task"),
                    Some(Task { end: None, .. }) => data(json!({ "status": "running" })),
                    Some(Task { end: Some(end), .. }) => {
                        data(json!({ "status": "stopped", "exitstatus": end }))
                    }
                }
            }
            // `stop_task` in `API2/Tasks.pm`: whoever began it may do that, and a token is
            // whoever began its own.
            ("DELETE", ["nodes", NODE, "tasks", upid]) => {
                only(p, &[])?;
                let (upid, is_late) = (percent_decoded(upid), self.stops_come_too_late);
                let mut tasks = self.tasks.iter_mut();
                match tasks.find(|task| task.upid == upid && !task.is_forgotten) {
                    None => refused(400, "Parameter verification failed. upid: no such task"),
                    Some(task) => {
                        task.is_stopped = !is_late;
                        data(Value::Null)
                    }
                }
            }
            // `read_status` in `API2/Storage/Status.pm`.
            ("GET", ["nodes", NODE, "storage", storage, "status"]) => {
                let path = format!("/storage/{storage}");
                let needed = ["Datastore.Audit", "Datastore.AllocateSpace"];
                match self.space.get(*storage) {
                    None => refused(500, format!("storage '{storage}' does not exist")),
                    Some(_) if !self.may_any(&path, &needed) => {
                        let needed = needed.join("|");
                        refused(403, format!("Permission check failed ({path}, {needed})"))
                    }
                    Some((free, total)) => data(json!({
                        "active": u8::from(self.storage_is_active), "enabled": 1,
                        "content": self.storage_content, "type": "zfspool",
                        "avail": free, "total": total, "used": total - free,
                    })),
                }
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
                let mut shown = shown(config);
                shown.insert("digest".into(), digest(guest).into());
                data(shown.into())
            }
            ("GET", ["status", "current"]) => {
                let guest = self.guest(vmid)?;
                let (is_running, is_paused) = (guest.off.is_some(), guest.is_paused);
                let lock = guest.config.get("lock").cloned();
                let status = match is_running {
                    _ if self.hides_power => "unknown",
                    true => "running",
                    false => "stopped",
                };
                // `vmstatus` in `QemuServer.pm`.
                let qmpstatus = if is_paused { "prelaunch" } else { status };
                let mut answer = json!({ "vmid": vmid, "status": status, "qmpstatus": qmpstatus });
                if let Some(lock) = lock {
                    answer["lock"] = lock.into();
                }
                data(answer)
            }
            // Also without any the VM as it is now is listed (`snapshot_list` in
            // `Qemu.pm`).
            ("GET", ["snapshot"]) => {
                only(p, &[])?;
                let guest = self.guest(vmid)?;
                let mut all = Vec::new();
                for (name, kept) in &guest.snapshots {
                    let mut entry = json!({
                        "name": name, "vmstate": 0,
                        "snaptime": kept["snaptime"].parse::<u64>().unwrap(),
                        "description": kept.get("description").map_or("", |text| text),
                    });
                    for key in ["parent", "snapstate"] {
                        if let Some(value) = kept.get(key) {
                            entry[key] = value.clone().into();
                        }
                    }
                    all.push(entry);
                }
                let mut current = json!({
                    "name": "current", "description": "You are here!",
                    "running": u8::from(guest.off.is_some()), "digest": digest(guest),
                });
                if let Some(parent) = guest.config.get("parent") {
                    current["parent"] = parent.clone().into();
                }
                all.push(current);
                data(all.into())
            }
            // `get_snapshot_config` there. All of the entry, and no digest.
            ("GET", ["snapshot", name, "config"]) => {
                only(p, &[])?;
                self.needs(vmid, &["VM.Snapshot", "VM.Snapshot.Rollback", "VM.Audit"])?;
                match self.vm(vmid)?.snapshots.get(*name) {
                    Some(kept) => data(shown(kept.clone()).into()),
                    None => refused(500, format!("snapshot '{name}' does not exist")),
                }
            }
            // `vm_feature` there, and `has_feature` in `QemuConfig.pm`.
            ("GET", ["feature"]) => {
                only(p, &["feature"])?;
                assert_eq!(p["feature"], "snapshot", "nobody asks for another");
                let can = self.snaps != Snaps::None || disks(&self.guest(vmid)?.config).is_empty();
                data(json!({ "hasFeature": u8::from(can), "nodes": [NODE] }))
            }
            ("POST", ["snapshot"]) => self.take(vmid, p),
            ("POST", ["snapshot", name, "rollback"]) => self.roll_back(vmid, name, p),
            ("DELETE", ["snapshot", name]) => self.drop_snapshot(vmid, name, p),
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
                        // `activate_volumes`, here in the words of `LvmThinPlugin.pm`.
                        let mut all = disks(&state.guests[&vmid].config).into_iter();
                        match all.find(|(_, volume)| !state.volumes.contains_key(volume)) {
                            Some((_, lost)) => Err(format!("no such logical volume {lost}")),
                            None => Ok(()),
                        }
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

    /// A VM, for a call that needs no `VM.Audit`.
    fn vm(&self, vmid: u32) -> Result<&Guest, Refusal> {
        let vm = self.guests.get(&vmid).filter(|guest| !guest.is_container);
        vm.ok_or_else(|| {
            let file = format!("nodes/{NODE}/qemu-server/{vmid}.conf");
            Refusal(500, format!("Configuration file '{file}' does not exist"))
        })
    }

    /// `snapshot` in `Qemu.pm`, and `snapshot_create` in `AbstractConfig.pm`: the lock
    /// and an entry that is not complete, then each disk, then the entry is complete and
    /// the lock goes.
    fn take(&mut self, vmid: u32, p: &Parameters) -> Result<Done, Refusal> {
        only(p, &["snapname", "vmstate", "description"])?;
        self.needs(vmid, &["VM.Snapshot"])?;
        // `pve-snapshot-name` and `pve-configid` in `JSONSchema.pm`.
        let name = p.get("snapname").cloned().unwrap_or_default();
        let is_name = name.starts_with(|c: char| c.is_ascii_alphabetic())
            && (2..=40).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        if !is_name {
            let message = "Parameter verification failed. snapname: invalid format";
            return refused(400, message);
        }
        if ["current", "pending"].contains(&name.as_str()) {
            let message = format!("unable to use snapshot name '{name}' (reserved name)");
            return refused(500, message);
        }
        if p.get("vmstate").is_some_and(|with| with != "0") {
            return refused(501, "the fake keeps no memory");
        }
        let count = disks(&self.vm(vmid)?.config).len();
        let broken = Breaking::of(self.next_break.take(), count);
        let description = p.get("description").cloned().unwrap_or_default();
        let mut effects: Vec<Effect> = Vec::new();
        effects.push({
            let name = name.clone();
            Box::new(move |state| {
                broken.before_the_lock()?;
                state.prepare_snapshot(vmid, &name, &description)
            })
        });
        for at in 0..count {
            let name = name.clone();
            effects.push(Box::new(move |state| {
                if broken.is_cut_after(at) {
                    return Err(CUT.into());
                }
                let all = disks(state.kept(vmid, &name)?);
                let taken = broken
                    .after(at)
                    .and_then(|()| state.snap_disk(&all[at].1, &name));
                let Err(error) = taken else {
                    return Ok(());
                };
                // It tidies up what it has done: `snapshot_delete` with `force` and
                // `$drivehash`. The lock is still `snapshot`, and as always with `force`
                // the entry goes on naming the disks that are done.
                let guest = state.guests.get_mut(&vmid).unwrap();
                let kept = guest.snapshots.get_mut(&name).unwrap();
                kept.insert("snapstate".into(), "delete".into());
                for (tidied, (_, volume)) in all[..at].iter().enumerate() {
                    broken.while_tidying(tidied)?;
                    let _ = state.drop_disk_snapshot(volume, &name);
                }
                broken.while_tidying(at)?;
                state.forget_snapshot(vmid, &name);
                Err(error)
            }));
        }
        effects.push(Box::new(move |state| {
            // An error here is not tidied up after (`__snapshot_commit` is outside of the
            // `eval`).
            broken.after(count)?;
            state.commit_snapshot(vmid, &name)
        }));
        Ok(Done::Task {
            kind: "qmsnapshot",
            vmid,
            locks: vmid,
            effects,
        })
    }

    /// `rollback` in `Qemu.pm`, and `snapshot_rollback` in `AbstractConfig.pm`. Whatever
    /// goes wrong after the lock leaves it.
    fn roll_back(&mut self, vmid: u32, name: &str, p: &Parameters) -> Result<Done, Refusal> {
        only(p, &["start"])?;
        self.needs(vmid, &["VM.Snapshot", "VM.Snapshot.Rollback"])?;
        if p.contains_key("start") {
            return refused(501, "the fake does not start it");
        }
        let guest = self.vm(vmid)?;
        // This one shows in the call already.
        let Some(kept) = guest.snapshots.get(name) else {
            return refused(500, format!("snapshot '{name}' does not exist"));
        };
        let count = disks(kept).len();
        let own = self.tasks.len();
        if guest.off.is_some() {
            self.needs(vmid, &["VM.PowerMgmt"])?;
        }
        let broken = Breaking::of(self.next_break.take(), count);
        let name = name.to_owned();
        let mut effects: Vec<Effect> = Vec::new();
        effects.push({
            let name = name.clone();
            Box::new(move |state| {
                if state.has_migration_lock(own, vmid) {
                    let file = format!("/var/lock/pve-manager/pve-migrate-{vmid}");
                    return Err(format!("can't lock file '{file}' - got timeout"));
                }
                broken.before_the_lock()?;
                state.prepare_rollback(vmid, &name)
            })
        });
        for at in 0..count {
            let name = name.clone();
            effects.push(Box::new(move |state| {
                let volume = disks(state.kept(vmid, &name)?)[at].1.clone();
                if broken.is_cut_after(at) {
                    if state.makes_volumes_anew {
                        state.lose_volume(&volume);
                    }
                    return Err(CUT.into());
                }
                broken.after(at)?;
                state.roll_back_disk(&volume, &name)?;
                if let Some(hidden) = state.hides_later.take() {
                    for (_, volume) in disks(&state.guests[&vmid].config) {
                        state.snap_disk(&volume, &hidden)?;
                    }
                }
                Ok(())
            }));
        }
        effects.push(Box::new(move |state| {
            broken.after(count)?;
            state.finish_rollback(vmid, &name)?;
            broken.after_all()
        }));
        Ok(Done::Task {
            kind: "qmrollback",
            vmid,
            locks: vmid,
            effects,
        })
    }

    /// `delsnapshot` in `Qemu.pm`, and `snapshot_delete` in `AbstractConfig.pm`: first
    /// the lock, and then each disk. **An error there leaves the lock**, but with `force`
    /// it is only a warning.
    fn drop_snapshot(&mut self, vmid: u32, name: &str, p: &Parameters) -> Result<Done, Refusal> {
        only(p, &["force"])?;
        self.needs(vmid, &["VM.Snapshot"])?;
        let is_forced = p.get("force").is_some_and(|force| force == "1");
        // That there is none shows only in the task.
        let kept = self.vm(vmid)?.snapshots.get(name);
        let slots: Vec<String> = kept
            .map(disks)
            .unwrap_or_default()
            .into_iter()
            .map(|(slot, _)| slot)
            .collect();
        let count = slots.len();
        let own = self.tasks.len();
        let broken = Breaking::of(self.next_break.take(), count);
        let name = name.to_owned();
        let mut effects: Vec<Effect> = Vec::new();
        effects.push({
            let name = name.clone();
            Box::new(move |state| {
                // With `force` it does not wait for that.
                if !is_forced && state.has_migration_lock(own, vmid) {
                    let text = "Failed to obtain guest migration lock - replication running?";
                    return Err(text.into());
                }
                state.kept(vmid, &name)?;
                // Such as that replication needs it, which it looks for here.
                broken.before_the_lock()?;
                let guest = state.unlocked(vmid)?;
                guest.set("lock", "snapshot-delete");
                // Also of one that was never complete.
                let kept = guest.snapshots.get_mut(&name).unwrap();
                kept.insert("snapstate".into(), "delete".into());
                Ok(())
            })
        });
        let all_dropped: Arc<Mutex<Vec<String>>> = Arc::default();
        for (at, slot) in slots.into_iter().enumerate() {
            let (name, dropped) = (name.clone(), all_dropped.clone());
            effects.push(Box::new(move |state| {
                if broken.is_cut_after(at) {
                    return Err(CUT.into());
                }
                let volume = volume_in(&slot, &state.kept(vmid, &name)?[&slot]).unwrap();
                let ended = broken
                    .after(at)
                    .and_then(|()| state.drop_disk_snapshot(&volume, &name));
                if ended.is_ok() {
                    dropped.lock().unwrap().push(volume.clone());
                }
                if is_forced {
                    return Ok(());
                }
                ended?;
                // The disk is done, and the next try does not look for it
                // (`__snapshot_delete_remove_drive` in `QemuConfig.pm`).
                let guest = state.has_lock(vmid, "snapshot-delete")?;
                let kept = guest.snapshots.get_mut(&name).unwrap();
                kept.remove(&slot);
                let free = (0..).map(|number| format!("unused{number}"));
                let free = free.into_iter().find(|slot| !kept.contains_key(slot));
                kept.insert(free.unwrap(), volume);
                Ok(())
            }));
        }
        effects.push(Box::new(move |state| {
            broken.after(count)?;
            state.has_lock(vmid, "snapshot-delete")?;
            state.kept(vmid, &name)?;
            state.forget_snapshot(vmid, &name);
            // A disk that only the snapshot had is an unused one of the VM then.
            for volume in all_dropped.lock().unwrap().drain(..) {
                state.keep_unused(vmid, volume);
            }
            Ok(())
        }));
        Ok(Done::Task {
            kind: "qmdelsnapshot",
            vmid,
            locks: vmid,
            effects,
        })
    }

    /// `__snapshot_prepare` in `AbstractConfig.pm`.
    fn prepare_snapshot(&mut self, vmid: u32, name: &str, description: &str) -> Result<(), String> {
        let (at, snaps) = (self.snapped_at + 1, self.snaps);
        let guest = self.guests.get_mut(&vmid).ok_or("no such VM")?;
        if guest.config.contains_key("template") {
            return Err("you can't take a snapshot if it's a template".into());
        }
        let guest = self.unlocked(vmid)?;
        if guest.snapshots.contains_key(name) {
            return Err(format!("snapshot name '{name}' already used"));
        }
        if snaps == Snaps::None && !disks(&guest.config).is_empty() {
            return Err("snapshot feature is not available".into());
        }
        let mut kept = copied(&guest.config);
        kept.insert("snapstate".into(), "prepare".into());
        kept.insert("snaptime".into(), at.to_string());
        if !description.is_empty() {
            kept.insert("description".into(), description.into());
        }
        guest.snapshots.insert(name.into(), kept);
        guest.set("lock", "snapshot");
        self.snapped_at = at;
        Ok(())
    }

    /// `__snapshot_commit` there.
    fn commit_snapshot(&mut self, vmid: u32, name: &str) -> Result<(), String> {
        let guest = self.guests.get_mut(&vmid).ok_or("no such VM")?;
        if guest.config.get("lock").is_none_or(|l| l != "snapshot") {
            return Err("missing snapshot lock".into());
        }
        let Some(kept) = guest.snapshots.get_mut(name) else {
            return Err(format!("snapshot '{name}' does not exist"));
        };
        kept.remove("snapstate");
        guest.config.remove("lock");
        guest.set("parent", name);
        Ok(())
    }

    /// The end of `snapshot_delete` there: the entry and the lock go, and whatever comes
    /// from it comes from what that came from.
    fn forget_snapshot(&mut self, vmid: u32, name: &str) {
        let guest = self.guests.get_mut(&vmid).unwrap();
        let kept = guest.snapshots.remove(name).unwrap();
        guest.config.remove("lock");
        let others = guest.snapshots.values_mut();
        for config in others.chain([&mut guest.config]) {
            if config.get("parent").is_some_and(|parent| parent == name) {
                match kept.get("parent") {
                    Some(before) => config.insert("parent".into(), before.clone()),
                    None => config.remove("parent"),
                };
            }
        }
    }

    /// The first half of `$updatefn` in `snapshot_rollback` there: it asks the storage
    /// of every disk, looks for a lock, stops the VM, and only then locks it.
    fn prepare_rollback(&mut self, vmid: u32, name: &str) -> Result<(), String> {
        let guest = self.guests.get(&vmid).ok_or("no such VM")?;
        if guest.config.contains_key("template") {
            return Err("you can't rollback if vm is a template".into());
        }
        let kept = self.kept(vmid, name)?;
        for (_, volume) in disks(kept) {
            self.may_be_rolled_back(&volume, name)?;
        }
        if let Some(state) = kept.get("snapstate") {
            return Err(format!(
                "unable to rollback to incomplete snapshot (snapstate = {state})"
            ));
        }
        self.unlocked(vmid)?;
        self.stop(vmid);
        self.unlocked(vmid)?.set("lock", "rollback");
        Ok(())
    }

    /// The second half: the settings of then, but the description, the unused disks and
    /// the list of snapshots of now (`__snapshot_apply_config`). What was pending is gone.
    fn finish_rollback(&mut self, vmid: u32, name: &str) -> Result<(), String> {
        let guest = self.guests.get_mut(&vmid).ok_or("no such VM")?;
        let kept = guest.snapshots.get(name);
        let kept = kept.ok_or_else(|| format!("snapshot '{name}' does not exist"))?;
        if guest.config.get("lock").is_none_or(|l| l != "rollback") {
            return Err("got wrong lock".into());
        }
        let mut config = copied(kept);
        let before = disks(&guest.config);
        for (key, value) in &guest.config {
            if key.starts_with("unused") || key == "description" {
                config.insert(key.clone(), value.clone());
            }
        }
        config.insert("parent".into(), name.into());
        // `__snapshot_rollback_hook` in `QemuConfig.pm`.
        if let Some(id) = config.get_mut("vmgenid").filter(|id| *id != "0") {
            *id = uuid::Uuid::new_v4().to_string();
        }
        guest.config = config;
        guest.pending.clear();
        guest.tidy();
        // A disk that came later is an unused one (`__snapshot_rollback_get_unused`).
        for (_, volume) in before {
            self.keep_unused(vmid, volume);
        }
        self.is_whole_again(vmid);
        Ok(())
    }

    /// If all disks went back to the same moment, that is what the machine is now, and a
    /// disk made after it fits. Those of two moments stay what they are.
    fn is_whole_again(&mut self, vmid: u32) {
        let volumes = disks(&self.guests[&vmid].config).into_iter();
        let volumes: Vec<String> = volumes.map(|(_, volume)| volume).collect();
        let moments: BTreeSet<_> = volumes.iter().map(|one| self.moments.get(one)).collect();
        if moments.len() == 1 {
            for volume in &volumes {
                self.moments.remove(volume);
            }
        }
    }

    /// What a snapshot in Proxmox's list has kept.
    fn kept(&self, vmid: u32, name: &str) -> Result<&BTreeMap<String, String>, String> {
        let guest = self.guests.get(&vmid).ok_or("no such VM")?;
        let kept = guest.snapshots.get(name);
        kept.ok_or_else(|| format!("snapshot '{name}' does not exist"))
    }

    /// The guest, if it has just this lock (`$ensure_correct_lock` in `snapshot_delete`).
    fn has_lock(&mut self, vmid: u32, lock: &str) -> Result<&mut Guest, String> {
        let guest = self.guests.get_mut(&vmid).ok_or("no such VM")?;
        match guest.config.get("lock").is_some_and(|has| has == lock) {
            true => Ok(guest),
            false => Err(format!("encountered invalid lock, expected '{lock}'")),
        }
    }

    /// `volume_snapshot` of a storage.
    fn snap_disk(&mut self, volume: &str, name: &str) -> Result<(), String> {
        let Some(bytes) = self.volumes.get(volume).cloned() else {
            return Err(format!(
                "zfs error: cannot open '{volume}': dataset does not exist"
            ));
        };
        let files = self.files.iter().filter(|((on, _), _)| on == volume);
        let files = files.map(|((_, path), content)| (path.clone(), content.clone()));
        let files = files.collect();
        let on_disk = self.disk_snapshots.entry(volume.into()).or_default();
        if on_disk.iter().any(|one| one.name == name) {
            return Err(format!(
                "zfs error: cannot create snapshot '{volume}@{name}': dataset already exists"
            ));
        }
        on_disk.push(DiskSnapshot {
            name: name.into(),
            bytes,
            files,
            moment: self.moments.get(volume).cloned(),
        });
        Ok(())
    }

    /// `volume_snapshot_delete` of a storage.
    fn drop_disk_snapshot(&mut self, volume: &str, name: &str) -> Result<(), String> {
        let on_disk = self.disk_snapshots.entry(volume.into()).or_default();
        let at = on_disk.iter().position(|one| one.name == name);
        let at =
            at.ok_or("zfs error: could not find any snapshots to destroy; check snapshot names.")?;
        on_disk.remove(at);
        Ok(())
    }

    /// `volume_rollback_is_possible` of a storage: in `LvmThinPlugin.pm` it always is.
    fn may_be_rolled_back(&self, volume: &str, name: &str) -> Result<(), String> {
        if self.snaps != Snaps::NewestOnly {
            return Ok(());
        }
        let on_disk = self.disk_snapshots.get(volume).into_iter().flatten();
        let names: Vec<&str> = on_disk.map(|one| one.name.as_str()).collect();
        if !names.contains(&name) {
            return Err(format!(
                "can't rollback, snapshot '{name}' does not exist on '{volume}'"
            ));
        }
        match names.last() == Some(&name) {
            true => Ok(()),
            false => Err(format!(
                "can't rollback, '{name}' is not most recent snapshot on '{volume}'"
            )),
        }
    }

    /// Whether a rollback or an ordinary deletion of the VM runs that began before the
    /// task `own`. They exclude each other (`guest_migration_lock` in `rollback` and
    /// `delsnapshot` of `Qemu.pm`).
    fn has_migration_lock(&self, own: usize, vmid: u32) -> bool {
        let mut before = self.tasks[..own].iter();
        before.any(|task| {
            task.end.is_none()
                && task.locks == vmid
                && ["qmrollback", "qmdelsnapshot"].contains(&task.kind)
        })
    }

    /// `volume_snapshot_rollback` of a storage. It asks once more whether this one can go
    /// back (`volume_snapshot_rollback` in `Storage.pm`).
    fn roll_back_disk(&mut self, volume: &str, name: &str) -> Result<(), String> {
        if self.makes_volumes_anew && !self.volumes.contains_key(volume) {
            return Err(format!(
                "lvremove '{volume}' error: Failed to find logical volume \"{volume}\""
            ));
        }
        self.may_be_rolled_back(volume, name)?;
        let on_disk = self.disk_snapshots.get(volume).into_iter().flatten();
        let mut on_disk = on_disk.filter(|one| one.name == name);
        let Some(kept) = on_disk.next() else {
            if self.makes_volumes_anew {
                self.lose_volume(volume);
            }
            return Err(format!("rollback of '{volume}' error: no such snapshot"));
        };
        let (bytes, files) = (kept.bytes.clone(), kept.files.clone());
        let moment = kept.moment.clone().unwrap_or(name.into());
        self.volumes.insert(volume.into(), bytes);
        self.files.retain(|(on, _), _| on != volume);
        for (path, content) in files {
            self.files.insert((volume.into(), path), content);
        }
        self.moments.insert(volume.into(), moment);
        Ok(())
    }

    /// The volume goes, and its snapshots stay, as `lvremove` leaves them on LVM-thin.
    fn lose_volume(&mut self, volume: &str) {
        self.volumes.remove(volume);
        self.files.retain(|(on, _), _| on != volume);
        self.moments.remove(volume);
    }

    /// Of which snapshot the content of each disk is. From now on the VM writes to all of
    /// them, so they are of one moment again if they were.
    fn disks_as_started(&mut self, vmid: u32) -> BTreeMap<String, Option<String>> {
        let all = disks(&self.guests[&vmid].config).into_iter();
        all.map(|(_, volume)| {
            let moment = self.moments.remove(&volume);
            (volume, moment)
        })
        .collect()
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
            guest.is_paused = false;
            if let Some(off) = guest.off.take() {
                off.cancel();
            }
        }
    }

    /// A new volume of the guest, with the lowest number that is free: one that
    /// was destroyed gives its name to the next.
    fn new_volume(&mut self, vmid: u32, base: Option<&str>, bytes: Vec<u8>) -> String {
        let is_taken = |name: &str| {
            // One that a rollback has removed has snapshots left.
            let mut volumes = self.volumes.keys().chain(self.disk_snapshots.keys());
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
            // With its snapshots (`zfs destroy -r` in `ZFSPoolPlugin.pm`, `free_image` in
            // `LvmThinPlugin.pm`).
            self.disk_snapshots.remove(volume);
            self.moments.remove(volume);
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

/// Where a task for a snapshot ends before its time.
#[derive(Clone, Copy)]
struct Breaking(Option<(usize, Break)>);

impl Breaking {
    /// `count` is how many disks there are.
    fn of(next: Option<(usize, Break)>, count: usize) -> Breaking {
        Breaking(next.map(|(after, how)| (after.min(count), how)))
    }

    /// An error before anything is locked.
    fn before_the_lock(self) -> Result<(), String> {
        match self.0 {
            Some((0, Break::Error(text) | Break::CutAtTheEnd(text, _))) => Err(text.into()),
            _ => Ok(()),
        }
    }

    fn is_cut_after(self, disks: usize) -> bool {
        matches!(self.0, Some((after, Break::Cut)) if after == disks)
    }

    /// Whatever ends it after so many disks.
    fn after(self, disks: usize) -> Result<(), String> {
        match self.0 {
            Some((after, Break::Cut)) if after == disks => Err(CUT.into()),
            Some((after, Break::Error(text) | Break::CutAtTheEnd(text, _))) if after == disks => {
                Err(text.into())
            }
            _ => Ok(()),
        }
    }

    fn after_all(self) -> Result<(), String> {
        match self.0 {
            Some((_, Break::ErrorAfterAll(text))) => Err(text.into()),
            _ => Ok(()),
        }
    }

    /// Whether that ends too, after so many disks.
    fn while_tidying(self, tidied: usize) -> Result<(), String> {
        match self.0 {
            Some((_, Break::CutAtTheEnd(_, most))) if most == tidied => Err(CUT.into()),
            _ => Ok(()),
        }
    }
}

impl Guest {
    fn set(&mut self, key: &str, value: &str) {
        self.config.insert(key.into(), value.into());
    }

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

/// No VM was started with one disk of a snapshot and another of a different moment. For
/// the end of every test that starts VMs with snapshots.
pub fn never_two_moments(fake: &FakeProxmox) {
    for disks in fake.started_with() {
        let moments: BTreeSet<_> = disks.values().collect();
        assert!(moments.len() <= 1, "a VM was started with {disks:?}");
    }
}

pub fn node() -> NodeName {
    NodeName::new(NODE).unwrap()
}

pub fn vmid(number: u32) -> Vmid {
    Vmid::new(number.into()).unwrap()
}
