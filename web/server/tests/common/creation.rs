//! A platform where users create systems: the running service, a Proxmox whose
//! VMs do what the template's programs do, and workers for the jobs.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::{self, Machine as Row, MachineTiming, MachineWork};
use triple_c_web::systems::SystemId;
use triple_c_web::AppState;
use uuid::Uuid;

use super::enrol::{new_credential, with_credential, with_token};
use super::jobs::{ended, quick, Worker};
use super::machine::{reach, serving, Agent, Machine};
use super::proxmox::{FakeProxmox, Started, FIRST, STORAGE, TEMPLATE};
use super::terminals::Setup;
use super::{add_user, Client, Reply};

/// What an image has in its name that VMs do not find.
pub const NO_IMAGE: &str = "does-not-exist";
pub const ENROL_FILE: &str = "/run/triple-c/enrol/enrol.json";
/// Where the connector keeps its credential, on the OS disk.
const CREDENTIAL_FILE: &str = "/var/lib/triple-c/credential";
/// Longer than any test, and than what tests let pass.
pub const NEVER: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long Proxmox must be out of reach for a system to be forgotten. It is
/// counted from one look to another, so after a single one it is not over.
pub const AWAY: Duration = Duration::from_millis(100);

/// Looks often, and gives nothing up by itself.
pub fn patient() -> MachineTiming {
    MachineTiming {
        task: Duration::from_millis(1),
        look: Duration::from_millis(2),
        clone: NEVER,
        agent: NEVER,
        token: NEVER,
        enrol: NEVER,
        shutdown: Duration::from_secs(90),
        unanswered: Duration::ZERO,
        clean_up: Duration::from_secs(120),
        workspace: NEVER,
        set_up: NEVER,
        // For what is left of a clone that was killed.
        unproven: Duration::from_millis(500),
        away: AWAY,
        task_most: NEVER,
        lock: NEVER,
        busy: NEVER,
        untouched: Duration::from_secs(30),
        watch: Duration::from_millis(2),
        settles: Duration::ZERO,
        resend: NEVER,
        order: NEVER,
    }
}

/// The platform gives out addresses itself: the first is 192.0.2.10.
pub fn with_addresses(platform: &mut Value) {
    platform["network"] = json!({ "addressing": {
        "first": "192.0.2.10", "last": "192.0.2.12", "prefix": 24,
        "gateway": "192.0.2.1", "dns": ["192.0.2.2"],
    } });
}

/// What the VMs have, and what is wrong with them.
#[derive(Default)]
pub struct Inside {
    /// It has no network: its connection ends, and none is made.
    pub is_cut_off: bool,
    /// Every `enrol.json` that a VM has read.
    pub files: Vec<Value>,
    /// So many files are deleted without a word, as if they were bad.
    pub ignores: usize,
    /// VMs read files, but do not enrol with them yet.
    pub waits: bool,
    /// Each file gets a new credential, as if the VM had lost the one it has.
    /// The real connector keeps its own.
    pub forgets: bool,
}

pub struct Site {
    pub setup: Setup,
    pub proxmox: FakeProxmox,
    pub inside: Arc<Mutex<Inside>>,
    pub platform: Uuid,
    pub size: Uuid,
    pub admin: Client,
}

impl Site {
    pub async fn new() -> Site {
        Site::with(|_| {}, |_| {}).await
    }

    /// `platform` and `timing` change what is usual.
    pub async fn with(
        platform: impl FnOnce(&mut Value),
        timing: impl FnOnce(&mut MachineTiming),
    ) -> Site {
        Site::with_settings(platform, timing, &[]).await
    }

    /// As [`Self::with`], of a service with these settings.
    pub async fn with_settings(
        platform: impl FnOnce(&mut Value),
        timing: impl FnOnce(&mut MachineTiming),
        settings: &[(&str, &str)],
    ) -> Site {
        Site::with_state(platform, timing, settings, |_| {}).await
    }

    /// As [`Self::with_settings`], and `change` has the last word on the service's state.
    pub async fn with_state(
        platform: impl FnOnce(&mut Value),
        timing: impl FnOnce(&mut MachineTiming),
        settings: &[(&str, &str)],
        change: impl FnOnce(&mut AppState),
    ) -> Site {
        let mut quickly = patient();
        timing(&mut quickly);
        let setup = Setup::empty(|state| {
            state.machine_timing = quickly;
            state.report_timing.often = Duration::from_millis(200);
            state.report_timing.tick = Duration::from_millis(50);
            let set = super::state_with(state.pool.clone(), settings);
            (state.config, state.provider) = (set.config, set.provider);
            state.dictation = set.dictation;
            change(state);
        })
        .await;
        // Only what the platform has is in the way, but in the tests of limits.
        sqlx::query(
            "UPDATE limits SET max_systems = 50, max_cores = 9999, max_memory_mib = 9999999",
        )
        .execute(&setup.pool)
        .await
        .unwrap();
        let proxmox = FakeProxmox::start().await;
        proxmox.tasks_take(Duration::from_millis(1));
        let inside = run_vms(&proxmox, &setup);
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let admin = setup.client(root).await;
        let mut fields = proxmox.platform("Home");
        platform(&mut fields);
        let mut site = Site {
            setup,
            proxmox,
            inside,
            platform: Uuid::nil(),
            size: Uuid::nil(),
            admin,
        };
        site.platform = site.add("/api/platforms", fields).await;
        site.size = site.add_size("Small", 2, 4096).await;
        site
    }

    /// Something that only an admin adds.
    async fn add(&self, path: &str, fields: Value) -> Uuid {
        let reply = self.admin.send(Method::POST, path, Some(fields)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    }

    pub async fn add_size(&self, name: &str, cores: i32, memory_mib: i32) -> Uuid {
        let size =
            json!({ "name": name, "cores": cores, "memory_mib": memory_mib, "data_gib": 20 });
        let path = format!("/api/platforms/{}/sizes", self.platform);
        self.add(&path, size).await
    }

    pub fn pool(&self) -> &PgPool {
        &self.setup.pool
    }

    pub fn state(&self) -> &AppState {
        &self.setup.state
    }

    pub async fn ask(&self, client: &Client, name: &str) -> Reply {
        let new = json!({ "name": name, "size_id": self.size });
        client.send(Method::POST, "/api/systems", Some(new)).await
    }

    /// Ann asks for a system, which is not begun yet.
    pub async fn create(&self, name: &str) -> SystemId {
        self.create_as(&self.setup.ann().await, name).await
    }

    pub async fn create_as(&self, client: &Client, name: &str) -> SystemId {
        let reply = self.ask(client, name).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        SystemId(serde_json::from_value(reply.json()["id"].clone()).unwrap())
    }

    pub fn worker(&self) -> Worker {
        self.worker_with(quick())
    }

    pub fn worker_with(&self, timing: JobTiming) -> Worker {
        let work = Arc::new(MachineWork(self.state().clone()));
        Worker::start(self.pool(), work, timing)
    }

    /// Ann's new system, which must become ready.
    pub async fn created(&self, name: &str) -> SystemId {
        let system = self.create(name).await;
        let worker = self.worker();
        let ended = ended(self.pool(), system).await;
        assert_eq!(ended, ("done".into(), None));
        worker.stop().await;
        system
    }

    pub async fn row(&self, system: SystemId) -> Row {
        let row = machines::find(self.pool(), system).await.unwrap();
        row.expect("the system has no machine")
    }

    /// What Ann is shown of her system.
    pub async fn shown(&self, system: SystemId) -> Value {
        let path = format!("/api/systems/{}", system.0);
        let reply = self.setup.ann().await.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// The step and phase of the system's last job.
    pub async fn place(&self, system: SystemId) -> (String, String) {
        sqlx::query_as(
            "SELECT step, phase FROM jobs WHERE system_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(system)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    /// Every volume but the template's.
    pub fn volumes(&self) -> Vec<String> {
        let mut volumes = self.proxmox.volumes();
        let template = [
            format!("{STORAGE}:base-{TEMPLATE}-disk-0"),
            format!("{STORAGE}:vm-{TEMPLATE}-cloudinit"),
        ];
        volumes.retain(|volume| !template.contains(volume));
        volumes
    }

    /// There is one VM, which is this system's and complete, and nothing was
    /// destroyed on the way.
    pub async fn assert_whole(&self, system: SystemId, vmid: u32, case: &str) {
        let row = self.row(system).await;
        assert_eq!(row.vmid.map(|v| v.get()), Some(vmid), "{case}");
        assert!(row.data_ready, "{case}");
        assert_eq!(row.failure, None, "{case}");
        let config = self.proxmox.config(vmid);
        for (slot, saved) in [("scsi0", &row.os_volume), ("scsi1", &row.data_volume)] {
            let there = self.proxmox.volume(vmid, slot);
            assert!(there.is_some(), "{case}: {slot}");
            assert_eq!(
                there.as_deref(),
                saved.as_ref().map(|v| v.as_str()),
                "{case}"
            );
        }
        assert!(
            !config.keys().any(|key| key.starts_with("unused")),
            "{case}"
        );
        assert!(self.proxmox.pending(vmid).is_empty(), "{case}");
        assert_eq!(config["protection"], "1", "{case}");
        assert_eq!(
            (&*config["cores"], &*config["memory"]),
            ("2", "4096"),
            "{case}"
        );
        assert_eq!(self.volumes().len(), 3, "{case}: {:?}", self.volumes());
        assert_eq!(self.proxmox.destroyed(), [""; 0], "{case}");
        assert!(self.proxmox.is_running(vmid), "{case}");
        let options = self.proxmox.firewall(vmid)["options"].clone();
        assert_eq!(options["policy_out"], "ACCEPT", "{case}");
        assert!(self.setup.state.hub.is_connected(system), "{case}");
        assert_eq!(self.good_credentials(system).await, 1, "{case}");
    }

    /// Nothing is left of the system's machine but the row that says why.
    pub async fn assert_nothing(&self, system: SystemId, case: &str) {
        let row = self.row(system).await;
        assert_eq!((row.vmid, row.address), (None, None), "{case}");
        assert_eq!((row.os_volume, row.data_volume), (None, None), "{case}");
        assert!(row.failure.is_some() && !row.data_ready, "{case}");
        assert_eq!(row.wanted, machines::Wanted::Stopped, "{case}");
        assert_eq!(self.volumes(), [""; 0], "{case}");
        assert_eq!(self.good_credentials(system).await, 0, "{case}");
        assert!(!self.setup.state.hub.is_connected(system), "{case}");
    }

    /// Credentials that are not revoked, and tokens.
    pub async fn good_credentials(&self, system: SystemId) -> i64 {
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM credentials WHERE system_id = $1 AND state <> 'revoked')
                  + (SELECT count(*) FROM enrolments
                     WHERE system_id = $1 AND credential_id IS NULL)",
        )
        .bind(system)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn finish(self) {
        for vmid in FIRST..FIRST + 100 {
            self.proxmox.power_off(vmid);
        }
        self.setup.finish().await;
    }
}

/// From now on VMs that start do what those of the template do.
pub fn run_vms(proxmox: &FakeProxmox, setup: &Setup) -> Arc<Mutex<Inside>> {
    let inside = Arc::<Mutex<Inside>>::default();
    let (address, agent, of_vms) = (setup.address, setup.fake.agent(), inside.clone());
    let fake = setup.fake.clone();
    proxmox.on_start(move |started| {
        fake.tmux().kit.starts_anew();
        run_vm(started, address, agent.clone(), of_vms.clone())
    });
    inside
}

/// What the template's programs do in a VM: enrol with each file that comes, and
/// stay connected with the credential, which is on the OS disk. A connection
/// that ends is made again, and a token that is refused is left out.
pub async fn run_vm(
    started: Started,
    address: SocketAddr,
    well: Agent,
    inside: Arc<Mutex<Inside>>,
) {
    let off = started.off.clone();
    let work = async {
        let known = started.proxmox.file(started.vmid, CREDENTIAL_FILE);
        // The workspace goes with the VM, and is the image of the last file.
        let mut agent = in_workspace(&started, &well);
        let mut last = None;
        if known.is_some() {
            last = started.proxmox.file(started.vmid, ENROL_FILE);
        }
        // None once it was refused, until there is another file.
        let mut credential = known;
        let mut machine: Option<Machine> = None;
        loop {
            let is_cut_off = inside.lock().unwrap().is_cut_off;
            if is_cut_off {
                drop(machine.take());
            }
            if let Some(mine) = credential.as_ref().filter(|_| !is_cut_off) {
                if !machine.as_ref().is_some_and(Machine::is_connected) {
                    match connect(address, &with_credential(mine), &agent).await {
                        Ok(new) => machine = new,
                        Err(Refused) => credential = None,
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
            let file = started.proxmox.file(started.vmid, ENROL_FILE);
            // It may be from another disk that the VM has got since.
            if started.off.is_cancelled() {
                return;
            }
            if file == last {
                continue;
            }
            last = file.clone();
            let file: Value = serde_json::from_str(&file.unwrap_or_default()).unwrap();
            let (is_ignored, forgets) = {
                let mut inside = inside.lock().unwrap();
                inside.files.push(file.clone());
                let is_ignored = inside.ignores > 0;
                inside.ignores = inside.ignores.saturating_sub(1);
                (is_ignored, inside.forgets)
            };
            if is_ignored {
                continue;
            }
            while inside.lock().unwrap().waits {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if started.off.is_cancelled() {
                return;
            }
            drop(machine.take());
            agent = in_workspace(&started, &well);
            let saved = started.proxmox.file(started.vmid, CREDENTIAL_FILE);
            let mine = saved.clone().filter(|_| !forgets);
            let mine = mine.unwrap_or_else(new_credential);
            let authorization = with_token(file["token"].as_str().unwrap(), &mine);
            // Before the service sees it, as the real connector does: the VM can be turned
            // off once the service has it, and before the answer is here.
            let proxmox = &started.proxmox;
            proxmox.put_file(started.vmid, CREDENTIAL_FILE, &mine);
            credential = match connect(address, &authorization, &agent).await {
                Ok(new) => {
                    machine = new;
                    Some(mine)
                }
                Err(Refused) => saved,
            };
        }
    };
    tokio::select! {
        () = off.cancelled() => {}
        () = work => {}
    }
}

/// `well`, unless the image that the VM was told to run does not exist.
fn in_workspace(started: &Started, well: &Agent) -> Agent {
    let file = started.proxmox.file(started.vmid, ENROL_FILE);
    match file.is_some_and(|file| file.contains(NO_IMAGE)) {
        true => serving(Router::new()),
        false => well.clone(),
    }
}

/// What it proves itself with is not good.
pub struct Refused;

/// `None` if the service let it in, but gave the connection up at once, or is away.
pub async fn connect(
    address: SocketAddr,
    authorization: &str,
    agent: &Agent,
) -> Result<Option<Machine>, Refused> {
    let socket = match reach(address, authorization).await {
        Ok(socket) => socket,
        Err(Some(_)) => return Err(Refused),
        Err(None) => return Ok(None),
    };
    Ok(Machine::try_on(socket, agent.clone()).await)
}
