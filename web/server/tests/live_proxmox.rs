//! A VM from nothing on a real Proxmox: checks what the plan only assumes of
//! Proxmox, creates a system, works in its terminal, stops and starts it, rebuilds
//! it twice, of which the second time cannot work, deletes it, and removes
//! everything else. It runs only when asked for, and only with leave of
//! whoever owns the Proxmox:
//!
//! ```sh
//! export TCW_LIVE_PROXMOX=DIRECTORY TCW_LIVE_URL=https://NODE:8006 TCW_LIVE_ADDRESS=192.0.2.9
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 3h" \
//!     cargo test --locked --test live_proxmox a_vm_from_nothing -- --ignored --exact --nocapture
//! ```
//!
//! **It needs up to three hours**, and most often some minutes: it ends itself
//! after two at the latest, and then cleans up. A shorter limit from outside,
//! such as the minute that other tests get, kills it halfway.
//!
//! - `TCW_LIVE_PROXMOX`: a directory with three files, none of which is ever
//!   shown: the API token in `token` (`user@realm!name=uuid`), the cluster's CA
//!   in `ca.pem`, and in `live-rules.json` what tests may do there. All of it
//!   must be given, and it must not contradict itself:
//!
//!   ```json
//!   {
//!     "node": "node1", "pool": "tcw", "template_vmid": 9000,
//!     "storage": "local-zfs", "bridge": "vmbr0",
//!     "vmid_first": 7200, "vmid_last": 7299, "forbidden_vmids": [7110],
//!     "network": "192.0.2.0/24", "gateway": "192.0.2.1",
//!     "addresses": ["192.0.2.50", "192.0.2.51"],
//!     "forbidden_addresses": ["192.0.2.60"],
//!     "most_vms": 2
//!   }
//!   ```
//!
//!   The range has at most 100 VMIDs. The VMs may have only `addresses`, and the
//!   gateway is their DNS server. What is forbidden is what others have there:
//!   it is listed so that a mistake in the rest is noticed. **Nobody checks
//!   whether the addresses are free**, and that the gateway is right.
//! - `TCW_LIVE_URL`: `https`, or nothing is sent.
//! - `TCW_LIVE_ADDRESS`: an address of the Docker host that the VMs reach.
//! - `TCW_LIVE_IMAGE`: if it is not the usual workspace image.
//!
//! It also needs Docker, for HAProxy, and must run on the Docker host or in a
//! container of its default bridge.
//!
//! Every call goes through [`Gate`], which lets through only what is on its list,
//! whatever this test or the service does. The list is tested here with the fake
//! Proxmox, and so is this whole test.
//!
//! What it made it removes also if it fails, or if the service does not delete it, once it is proven to be its own.
//! **A run that is killed leaves** up to two VMs, protected, of which one may run
//! with its address; the container `tcw-test-proxmox-…` with HAProxy; and the
//! schema of its database. The VMs are in `live-made.json`, beside the rules, and
//! no other run begins while that names any. This removes them, with the same
//! proof before each change, in at most an hour:
//!
//! ```sh
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 1h" \
//!     cargo test --locked --test live_proxmox what_a_killed_run_left -- --ignored --exact --nocapture
//! ```
//!
//! What it cannot prove it leaves, and names: a clone that was killed at Proxmox
//! can be removed only by an admin. Once that is done, run it again. The
//! container and the schema have to be removed by hand.
//!
//! Not checked, because it needs the datacenter's firewall and a VM that takes
//! a wrong address: whether `ipfilter` stops that.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use futures_util::FutureExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::{self, leftover, MachineTiming, MachineWork};
use triple_c_web::platforms::{self, Platform, REQUIRED_ON_POOL};
use triple_c_web::proxmox::{
    self, ApiToken, Change, Expected, Marks, NodeName, NotOurs, Number, Power, Proxmox, PveError,
    TaskState, Upid, Vmid, VolumeId,
};
use triple_c_web::systems::SystemId;
use url::Url;
use uuid::Uuid;

mod common;

use common::creation::{patient, run_vms};
use common::gate::{Behind, Gate, Rules, RULES};
use common::jobs::{age, quick, Worker};
use common::journal::{Entry, Journal, MADE};
use common::proxmox::{vmid, FakeProxmox, API_TOKEN, BRIDGE, NODE, POOL, STORAGE, TEMPLATE};
use common::terminals::Setup;
use common::{add_user, Client};

const IMAGE: &str = "ghcr.io/shadowdao/triple-c-sandbox:latest";
const PROXY_IMAGE: &str = "haproxy:3.2";
/// More than the steps of a creation may take together.
const CREATION: Duration = Duration::from_secs(60 * 60);
/// More than those of a rebuild, and of going back, may take.
const REBUILD: Duration = Duration::from_secs(80 * 60);
/// What the files in the workspace and in the home go up to.
const WORKSPACE: u32 = 2_000_000;
const HOME: u32 = 300_000;
/// Then the test has failed, and cleans up.
const LONGEST: Duration = Duration::from_secs(2 * 60 * 60);
/// How long anything else may take.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// The Proxmox, and what may be done there.
struct Access {
    rules: Rules,
    behind: Behind,
    journal: Journal,
}

impl Access {
    /// Asks nothing of Proxmox. No error quotes a file.
    fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Access, String> {
        let need = |name: &str| get(name).ok_or(format!("{name} is not set"));
        let from = PathBuf::from(need("TCW_LIVE_PROXMOX")?);
        let read = |name: &str| {
            let text = std::fs::read_to_string(from.join(name));
            let text = text.map_err(|_| format!("cannot read {name} in TCW_LIVE_PROXMOX"))?;
            Ok::<String, String>(text.trim().to_owned())
        };
        let rules = Rules::read(&read(RULES)?)?;
        let url = Url::parse(&need("TCW_LIVE_URL")?).map_err(|_| "TCW_LIVE_URL is no URL")?;
        let is_origin = url.path() == "/" && url.query().is_none() && url.username().is_empty();
        if url.scheme() != "https" || !is_origin {
            return Err("TCW_LIVE_URL is not https://HOST:PORT".into());
        }
        Ok(Access {
            journal: Journal::open(&from, &url, &rules.node, &rules.pool)?,
            behind: Behind {
                url,
                ca: read("ca.pem")?,
                token: read("token")?,
            },
            rules,
        })
    }
}

/// What the test is given, checked.
struct Given {
    platform: Value,
    access: Access,
    address: Ipv4Addr,
}

impl Given {
    /// Asks nothing of Proxmox. No error quotes a file.
    fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Given, String> {
        let access = Access::from_vars(&get)?;
        if !access.journal.is_empty() {
            return Err(format!(
                "{MADE} names VMs of an earlier run: clean up first, with what_a_killed_run_left"
            ));
        }
        let rules = &access.rules;
        let need = |name: &str| get(name).ok_or(format!("{name} is not set"));
        // The probe and the system.
        if rules.most_vms < 2 || rules.vmid_first == rules.vmid_last {
            return Err("this test needs two VMs".into());
        }
        let address: Ipv4Addr = need("TCW_LIVE_ADDRESS")?
            .parse()
            .map_err(|_| "TCW_LIVE_ADDRESS is no address")?;
        if rules.addresses.contains(&address) {
            return Err("a VM cannot have this machine's address".into());
        }
        let (first, last) = (rules.addresses.first(), rules.addresses.last());
        let (first, last) = first.zip(last).ok_or("there is no address for VMs")?;
        // The service gives out a range: all that is between them is left out.
        let except: Vec<Ipv4Addr> = (u32::from(*first)..=u32::from(*last))
            .map(Ipv4Addr::from)
            .filter(|between| !rules.addresses.contains(between))
            .take(1001)
            .collect();
        let platform = json!({
            "name": "Live test",
            "token": API_TOKEN,
            "node": rules.node,
            "pool": rules.pool,
            "storage": rules.storage,
            "bridge": rules.bridge,
            "template_vmid": rules.template_vmid,
            "vmid_first": rules.vmid_first,
            // The last is the probe's.
            "vmid_last": rules.vmid_last - 1,
            "network": { "addressing": {
                "first": first, "last": last, "except": except,
                "prefix": rules.network.prefix_len(),
                "gateway": rules.gateway, "dns": [rules.gateway],
            } },
            "image": get("TCW_LIVE_IMAGE").unwrap_or(IMAGE.into()),
            "max_running_cores": 4,
            "max_running_memory_mib": 8192,
            "max_data_gib": null,
            "enabled": true,
        });
        Ok(Given {
            platform,
            access,
            address,
        })
    }
}

/// The service with one platform, and what the test needs beside it.
struct Live {
    setup: Setup,
    gate: Gate,
    platform: Platform,
    proxmox: Proxmox,
    size: Uuid,
    timing: JobTiming,
    /// A VM that is only for finding out about Proxmox, and never starts: its
    /// VMID, and the system that it is marked as.
    probe: (u32, SystemId),
    start: Instant,
}

impl Live {
    async fn new(setup: Setup, gate: Gate, mut fields: Value, timing: JobTiming) -> Live {
        fields["url"] = json!(gate.url);
        fields["ca"] = json!(gate.ca);
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let admin = setup.client(root).await;
        let platform = add(&admin, "/api/platforms", fields).await;
        let size = json!({ "name": "Live", "cores": 2, "memory_mib": 4096, "data_gib": 10 });
        let size = add(&admin, &format!("/api/platforms/{platform}/sizes"), size).await;
        let path = format!("/api/platforms/{platform}/check");
        let found = admin.send(Method::POST, &path, None).await;
        println!("the check says {}", found.text());
        assert_eq!(found.status, StatusCode::OK);
        let platform = platforms::find(&setup.pool, platform).await.unwrap();
        let probe = (platform.vmid_last.get() + 1, SystemId(Uuid::new_v4()));
        let has_error = platform.findings.iter();
        let has_error = has_error.map(|finding| finding.level);
        assert!(!has_error.into_iter().any(|l| l == platforms::Level::Error));
        Live {
            proxmox: platforms::client(&setup.state, &platform).unwrap(),
            setup,
            gate,
            platform,
            size,
            timing,
            probe,
            start: Instant::now(),
        }
    }

    fn says(&self, what: &str) {
        println!("{:>6.1} s  {what}", self.start.elapsed().as_secs_f64());
    }

    fn expected(&self, system: SystemId, vmid: Vmid) -> Expected {
        Expected {
            installation: self.setup.state.installation,
            system,
            vmid,
            node: self.platform.node.clone(),
            pool: self.platform.pool.clone(),
        }
    }

    /// How a task ends.
    async fn end(&self, task: &Upid) -> TaskState {
        let task = async || self.proxmox.task(&self.platform.node, task).await.unwrap();
        let start = Instant::now();
        loop {
            match task().await {
                TaskState::Running if start.elapsed() < PATIENCE => {
                    sleep(self.timing.poll).await;
                }
                end => return end,
            }
        }
    }

    async fn configure(&self, expected: &Expected, change: Change) -> Result<TaskState, NotOurs> {
        let owned = self.proxmox.prove(expected, Marks::TagsOrDescription).await;
        match self.proxmox.configure(&owned?, &[change]).await? {
            Some(task) => Ok(self.end(&task).await),
            None => Ok(TaskState::Ok),
        }
    }

    /// Tries on a VM that never starts what the plan has from documentation
    /// only, and says of each whether it is so.
    async fn facts(&self) -> Vec<(&'static str, bool)> {
        let mut facts = Vec::new();
        let privileges = self.proxmox.permissions().await.unwrap();
        let on_pool = format!("/pool/{}", self.platform.pool);
        let has_all = REQUIRED_ON_POOL
            .iter()
            .all(|privilege| privileges.has(&on_pool, privilege));
        facts.push(("a token is shown its privileges on the pool", has_all));

        let (node, template) = (&self.platform.node, self.platform.template_vmid);
        let expected = self.expected(self.probe.1, vmid(self.probe.0));
        let description = proxmox::description(expected.installation, expected.system);
        let clone = self.proxmox.clone_template(
            template,
            expected.vmid,
            "tc-live-probe",
            &description,
            &self.platform.pool,
        );
        let task = clone.await.unwrap();
        let running = self.proxmox.running_tasks(node, template).await.unwrap();
        facts.push(("a token sees its own running task", running.contains(&task)));
        assert_eq!(self.end(&task).await, TaskState::Ok);
        self.says("the probe is there");

        let ids = [
            self.gate.config(template.get()).await.unwrap(),
            self.gate.config(self.probe.0).await.unwrap(),
        ];
        let [old, new] = ids.map(|config| config["smbios1"].clone());
        let is_new = new.is_string() && old != new;
        facts.push(("a clone gets a new product_uuid", is_new));

        for change in [Change::Tags, Change::Protection(true)] {
            assert_eq!(self.configure(&expected, change).await, Ok(TaskState::Ok));
        }
        let config = self.proxmox.config(node, expected.vmid).await.unwrap();
        let before = config.volume("scsi0").cloned().unwrap();
        let config = self.proxmox.config(node, template).await.unwrap();
        let replaced = self.configure(
            &expected,
            Change::OsFromTemplate {
                storage: self.platform.storage.clone(),
                template: config.volume("scsi0").cloned().unwrap(),
            },
        );
        let replaced = replaced.await == Ok(TaskState::Ok);
        facts.push(("a token may import the template's disk", replaced));
        let config = self.proxmox.config(node, expected.vmid).await.unwrap();
        let slot = config.unused.iter().find(|(_, volume)| **volume == before);
        let is_unused = slot.is_some() && config.volume("scsi0") != Some(&before);
        facts.push(("the old disk is unused then", is_unused));

        if let Some((slot, volume)) = slot {
            let (slot, volume) = (slot.clone(), volume.clone());
            let dropped = self.configure(&expected, Change::DropUnused { slot, volume });
            let _ = dropped.await;
            let config = self.proxmox.config(node, expected.vmid).await.unwrap();
            let is_kept = config.unused.values().any(|volume| *volume == before);
            facts.push(("protection keeps unused disks", is_kept));
        }
        let owned = self.proxmox.prove(&expected, Marks::Tags).await.unwrap();
        let volumes = owned.config().volumes();
        if let Ok(task) = self.proxmox.destroy(&owned, &volumes).await {
            self.end(&task).await;
        }
        let is_there = self.proxmox.prove(&expected, Marks::Tags).await;
        let is_there = is_there.is_ok_and(|owned| owned.config().volumes() == volumes);
        facts.push(("protection keeps the VM", is_there));
        facts
    }

    /// Ann creates a system, and it becomes ready.
    async fn create(&self, ann: &Client) -> SystemId {
        let new = json!({ "name": "live", "size_id": self.size });
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let system = SystemId(serde_json::from_value(reply.json()["id"].clone()).unwrap());
        let (path, mut last) = (format!("/api/systems/{}", system.0), String::new());
        let start = Instant::now();
        loop {
            let shown = ann.get(&path).await.json();
            let now = format!("{} {}", shown["state"], shown["step"]);
            if now != last {
                self.says(&now);
                last = now;
            }
            match shown["state"].as_str().unwrap() {
                "creating" => assert!(start.elapsed() < CREATION, "it takes too long"),
                "running" => return system,
                _ => panic!("it failed: {}", shown["error"]),
            }
            sleep(self.timing.poll).await;
        }
    }

    /// Types a command in a new terminal, and waits for `answer`.
    async fn work(&self, ann: &Client, system: SystemId, command: &str, answer: &str) {
        let path = format!("/api/systems/{}/terminals", system.0);
        let body = json!({ "kind": "bash", "name": "live" });
        let made = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let id = made.json()["id"].as_str().unwrap().to_owned();
        let path = format!("{path}/{id}/attach?cols=100&rows=30");
        let mut browser = self.setup.open(ann, &path).await.unwrap();
        browser.types(&format!("{command}\r")).await;
        let mut shown = String::new();
        while !shown.contains(answer) {
            match browser.next().await {
                Some(Message::Binary(bytes)) => shown += &String::from_utf8_lossy(&bytes),
                other => panic!("{other:?} after {shown:?}"),
            }
        }
    }

    async fn until(&self, what: &str, mut condition: impl AsyncFnMut() -> bool) {
        let start = Instant::now();
        while !condition().await {
            assert!(start.elapsed() < PATIENCE, "too long until {what}");
            sleep(self.timing.poll).await;
        }
        self.says(what);
    }

    async fn machine(&self, system: SystemId) -> machines::Machine {
        let machine = machines::find(&self.setup.pool, system).await;
        machine.unwrap().unwrap()
    }

    /// The disk that a rebuild has left is destroyed, as the service does it by
    /// itself. A second try is due after a minute.
    async fn clean_up(&self, system: SystemId) {
        let state = &self.setup.state;
        let is_gone = async || {
            leftover::once(state).await;
            let left = leftover::of(&state.pool, &[system]).await.unwrap();
            left.is_empty()
        };
        self.until("what the rebuild has left is gone", is_gone)
            .await;
    }

    /// The disks that the VM has, that none is in a slot where nobody expects it,
    /// and that the VM is protected.
    async fn disks(&self, system: SystemId) -> [VolumeId; 2] {
        let machine = self.machine(system).await;
        let node = &self.platform.node;
        let config = self.proxmox.config(node, machine.vmid.unwrap()).await;
        let config = config.unwrap();
        let disks = ["scsi0", "scsi1"].map(|slot| config.volume(slot).cloned().unwrap());
        assert_eq!(config.unused.len(), 0, "{:?}", config.unused);
        assert!(!config.has_pending_disk() && config.is_protected);
        assert_eq!(machine.os_volume.as_ref(), Some(&disks[0]));
        assert_eq!(machine.data_volume.as_ref(), Some(&disks[1]));
        disks
    }

    /// Asks for a rebuild, and waits until it is over. If `gives_up`, the new
    /// machine gets all the time that it has, but nobody waits for that. Says
    /// what the owner is told.
    async fn rebuild(&self, ann: &Client, system: SystemId, gives_up: bool) -> Value {
        let path = format!("/api/systems/{}", system.0);
        let rebuild = format!("{path}/rebuild");
        let reply = ann.send(Method::POST, &rebuild, None).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let (start, mut last, mut looked) = (Instant::now(), String::new(), 0);
        loop {
            let shown = ann.get(&path).await.json();
            let now = format!("{} {}", shown["state"], shown["step"]);
            if now != last {
                self.says(&now);
                last = now;
            }
            if shown["state"] != "rebuilding" {
                return shown;
            }
            assert!(start.elapsed() < REBUILD, "it takes too long");
            if gives_up && shown["step"] == "verify" {
                looked += 1;
                // It has tried to get its image by then.
                if looked == 60 {
                    let time = self.setup.state.machine_timing.workspace;
                    age(&self.setup.pool, system, time).await;
                }
            }
            sleep(self.timing.poll).await;
        }
    }

    /// Whether the files in the workspace and the home are what
    /// [`Self::write_files`] wrote.
    async fn has_its_files(&self, ann: &Client, system: SystemId, echoes: bool) {
        // Shown without the file's name, so that it is not what was typed.
        let sums = "sha256sum < /workspace/data; sha256sum < ~/data";
        let (first, second) = (sum(WORKSPACE), sum(HOME));
        for answer in [first, second] {
            let answer = if echoes { sums.into() } else { answer };
            self.work(ann, system, sums, &answer).await;
        }
    }

    async fn write_files(&self, ann: &Client, system: SystemId, echoes: bool) {
        let command =
            format!("seq {WORKSPACE} > /workspace/data; seq {HOME} > ~/data; echo is-$((40+2))");
        let answer = if echoes { "seq" } else { "is-42" };
        self.work(ann, system, &command, answer).await;
    }

    async fn is_up(&self, ann: &Client, system: SystemId) {
        let path = format!("/api/systems/{}/terminals", system.0);
        let is_up = async || ann.get(&path).await.status == StatusCode::OK;
        self.until("its workspace is up", is_up).await;
    }

    /// Another machine with the same files, and then one that never comes up, so
    /// that the one before it is put back.
    async fn rebuild_twice(&self, ann: &Client, system: SystemId, echoes: bool) {
        self.write_files(ann, system, echoes).await;
        self.has_its_files(ann, system, echoes).await;
        let first = self.disks(system).await;

        let shown = self.rebuild(ann, system, false).await;
        assert_eq!(shown["state"], "running", "{}", shown["error"]);
        assert_eq!(shown["error"], Value::Null);
        self.is_up(ann, system).await;
        let left = leftover::of(&self.setup.pool, &[system]).await.unwrap();
        assert_eq!(left[&system].len(), 1);
        assert_eq!(left[&system][0].volume, first[0].as_str());
        self.clean_up(system).await;
        let second = self.disks(system).await;
        assert_ne!(first[0], second[0]);
        assert_eq!(first[1], second[1]);
        self.has_its_files(ann, system, echoes).await;
        self.says("it is rebuilt, and has its files");

        let image = format!("{}-does-not-exist", self.platform.image);
        sqlx::query("UPDATE platforms SET image = $1")
            .bind(image)
            .execute(&self.setup.pool)
            .await
            .unwrap();
        let shown = self.rebuild(ann, system, true).await;
        let error = shown["error"].as_str().unwrap_or_default();
        assert!(error.contains("workspace did not come up"), "{error}");
        self.is_up(ann, system).await;
        self.clean_up(system).await;
        assert_eq!(self.disks(system).await, second);
        self.has_its_files(ann, system, echoes).await;
        self.says("it is as before the rebuild that failed, and has its files");
    }

    /// Ann asks for something to be done with her system.
    async fn ask(&self, ann: &Client, method: Method, path: &str, body: Option<Value>) {
        let reply = ann.send(method, path, body).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    }

    /// Stops the system and starts it again, as its owner does.
    async fn restart(&self, ann: &Client, system: SystemId) {
        let path = format!("/api/systems/{}", system.0);
        let is_shown = async |state: &str| {
            let shown = ann.get(&path).await.json();
            // Not only a wait that ends too late.
            assert_ne!(shown["state"], "failed", "{}", shown["error"]);
            // One that a job shows while it waits is only why its last try failed.
            if !["stopping", "starting"].contains(&shown["state"].as_str().unwrap()) {
                assert_eq!(shown["error"], json!(null));
            }
            shown["state"] == state
        };
        let machine = machines::find(&self.setup.pool, system).await.unwrap();
        let (node, vmid) = (&self.platform.node, machine.unwrap().vmid.unwrap());
        let hub = &self.setup.state.hub;
        self.ask(ann, Method::POST, &format!("{path}/stop"), None)
            .await;
        self.until("it is stopped", async || is_shown("stopped").await)
            .await;
        assert_eq!(self.proxmox.power(node, vmid).await, Ok(Power::Stopped));
        assert!(!hub.is_connected(system));
        self.ask(ann, Method::POST, &format!("{path}/start"), None)
            .await;
        self.until("it is back", async || {
            is_shown("running").await && hub.is_connected(system)
        })
        .await;
    }

    /// Deletes the system, as its owner does.
    async fn delete(&self, ann: &Client, system: SystemId) {
        let path = format!("/api/systems/{}", system.0);
        let machine = machines::find(&self.setup.pool, system).await.unwrap();
        let vmid = machine.unwrap().vmid.unwrap();
        let name = json!({ "name": "live" });
        self.ask(ann, Method::DELETE, &path, Some(name)).await;
        self.until("it is deleted", async || {
            let shown = ann.get(&path).await;
            if shown.status == StatusCode::NOT_FOUND {
                return true;
            }
            let shown = shown.json();
            assert_eq!(shown["state"], "deleting", "{}", shown["error"]);
            false
        })
        .await;
        assert_ne!(self.proxmox.number(vmid).await, Ok(Number::Taken));
    }

    /// Everything but the end. `echoes`: there is no shell in the terminal, so
    /// what is typed is all that is shown.
    async fn vm_from_nothing(&self, echoes: bool) -> Vec<(&'static str, bool)> {
        let facts = self.facts().await;
        for (fact, is_so) in &facts {
            self.says(&format!("{}: {fact}", if *is_so { "yes" } else { "NO" }));
        }
        let ann = self.setup.ann().await;
        let system = self.create(&ann).await;
        let answers = |command: &'static str, answer: &'static str| {
            (command, if echoes { command } else { answer })
        };
        let (command, answer) = answers("echo live-$((40+2)) | tee /workspace/kept", "live-42");
        self.work(&ann, system, command, answer).await;
        self.says("a terminal works");
        self.restart(&ann, system).await;
        let (command, answer) = answers("echo again-$(cat /workspace/kept)", "again-live-42");
        self.is_up(&ann, system).await;
        self.work(&ann, system, command, answer).await;
        self.says("and still has its files");
        self.rebuild_twice(&ann, system, echoes).await;
        self.delete(&ann, system).await;
        facts
    }

    /// The whole test: what the facts are.
    async fn run(self, echoes: bool) -> Vec<(&'static str, bool)> {
        let work = Arc::new(MachineWork(self.setup.state.clone()));
        let worker = Worker::start(&self.setup.pool, work, self.timing);
        let test = tokio::time::timeout(LONGEST, self.vm_from_nothing(echoes));
        let done = AssertUnwindSafe(test).catch_unwind().await;
        // As in a crash: what it was doing, the clean-up waits for.
        worker.kill().await;
        let cleaner = Cleaner {
            gate: self.gate.clone(),
            proxmox: self.proxmox.clone(),
            poll: self.timing.poll,
        };
        let left = AssertUnwindSafe(cleaner.clean_up()).catch_unwind().await;
        println!("made: {:?}", self.gate.made());
        println!("refused by the gate: {:?}", self.gate.refused());
        let facts = match done {
            Ok(facts) => facts.expect("it took too long"),
            Err(panic) => std::panic::resume_unwind(panic),
        };
        assert_eq!(left.expect("the clean-up failed"), [""; 0]);
        self.setup.finish().await;
        facts
    }
}

/// Removes the VMs that the gate knows of, through the gate.
struct Cleaner {
    gate: Gate,
    proxmox: Proxmox,
    poll: Duration,
}

impl Cleaner {
    /// For what a killed run left, without a service.
    fn new(gate: Gate, poll: Duration) -> Cleaner {
        // The gate puts the real one in.
        let token = ApiToken::parse(API_TOKEN).unwrap();
        let proxmox = Proxmox::new(&gate.url, Some(&gate.ca), &token).unwrap();
        Cleaner {
            gate,
            proxmox,
            poll,
        }
    }

    /// Removes a VM, by its marks. An error if it is not proven to be what the
    /// gate noted, or has a disk that no VM of this service has.
    async fn remove(&self, vm: &Entry) -> Result<(), String> {
        let rules = &self.gate.rules;
        let expected = Expected {
            installation: vm.installation,
            system: SystemId(vm.system),
            vmid: vmid(vm.vmid),
            node: NodeName::new(&*rules.node).unwrap(),
            pool: rules.pool.clone(),
        };
        let (node, marks) = (&expected.node, Marks::TagsOrDescription);
        let start = Instant::now();
        loop {
            sleep(self.poll).await;
            if start.elapsed() > PATIENCE {
                return Err("it takes too long".into());
            }
            let running = self.proxmox.running_tasks(node, expected.vmid).await;
            let cloning = self.proxmox.running_tasks(node, vmid(rules.template_vmid));
            if running != Ok(Vec::new()) || cloning.await != Ok(Vec::new()) {
                continue;
            }
            let owned = match self.proxmox.prove(&expected, marks).await {
                Ok(owned) => owned,
                Err(NotOurs::Gone) if self.gate.gone(vm.vmid).await.is_ok() => return Ok(()),
                Err(NotOurs::Gone | NotOurs::Pve(_)) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let config = owned.config();
            if config.lock.is_some() {
                continue;
            }
            let volumes = config.volumes();
            let slots = ["scsi0", "scsi1", "ide2"];
            let is_ours = volumes
                .iter()
                .all(|volume| machines::work::is_of(volume, expected.vmid))
                && config.disks.keys().all(|slot| {
                    // A run may be killed while a disk is made.
                    slots.contains(&slot.trim_end_matches(" (pending)"))
                });
            if !is_ours {
                return Err("it has a disk that this test did not make".into());
            }
            let task = match self.proxmox.power(node, expected.vmid).await {
                Ok(Power::Running) => self.proxmox.stop(&owned).await.map(Some),
                Ok(Power::Stopped) if config.is_protected => {
                    let change = [Change::Protection(false)];
                    self.proxmox.configure(&owned, &change).await
                }
                Ok(Power::Stopped) => self.proxmox.destroy(&owned, &volumes).await.map(Some),
                _ => continue,
            };
            // How its task ends shows the next time.
            match task {
                Ok(_) | Err(NotOurs::Pve(_)) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    /// Removes all that was made, and says what it could not. Then it shows what
    /// is in the pool and the range, whosever it is.
    async fn clean_up(&self) -> Vec<String> {
        let mut left = Vec::new();
        for vm in self.gate.made() {
            match self.remove(&vm).await {
                Ok(()) => println!("VMID {} is removed", vm.vmid),
                Err(why) => left.push(format!("VMID {}: {why}", vm.vmid)),
            }
        }
        println!("left behind: {left:?}");
        println!("in the pool and the range: {:?}", self.in_range().await);
        left
    }

    async fn in_range(&self) -> Result<Vec<u32>, PveError> {
        let rules = &self.gate.rules;
        let guests = self.proxmox.guests().await?.into_iter();
        let ours = guests.filter(|guest| {
            guest.pool.as_ref() == Some(&rules.pool) && rules.vmids().contains(&guest.vmid.get())
        });
        Ok(ours.map(|guest| guest.vmid.get()).collect())
    }
}

/// The checksum of what `seq` writes.
fn sum(last: u32) -> String {
    let mut sum = Sha256::new();
    for number in 1..=last {
        sum.update(format!("{number}\n"));
    }
    let bytes = sum.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn add(admin: &Client, path: &str, fields: Value) -> Uuid {
    let reply = admin.send(Method::POST, path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

/// HAProxy as the README sets it up, in a container that is removed when this
/// is dropped.
struct Proxy {
    id: String,
    /// The port that Docker publishes it on.
    port: u16,
    ca: String,
}

impl Proxy {
    fn start(address: Ipv4Addr, service: SocketAddr) -> Proxy {
        let name = format!("tcw-test-proxmox-{}", Uuid::new_v4().simple());
        let publish = format!("{address}::443");
        let id = docker(&[
            "create",
            "--name",
            &name,
            "--memory",
            "256m",
            "--pids-limit",
            "256",
            "-p",
            &publish,
            PROXY_IMAGE,
        ]);
        let (certificate, key, ca) = common::https::certificate(&address.to_string());
        let mut proxy = Proxy { id, port: 0, ca };
        let files = tempfile::tempdir().unwrap();
        let pem = certificate.pem() + &key.serialize_pem();
        for (file, content, to) in [
            (
                "haproxy.cfg",
                proxy_config(service),
                "/usr/local/etc/haproxy/haproxy.cfg",
            ),
            ("triple-c.pem", pem, "/usr/local/etc/haproxy/triple-c.pem"),
        ] {
            let file = files.path().join(file);
            std::fs::write(&file, content).unwrap();
            // It does not run as root there.
            let readable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
            std::fs::set_permissions(&file, readable).unwrap();
            docker(&["cp", file.to_str().unwrap(), &format!("{}:{to}", proxy.id)]);
        }
        docker(&["start", &proxy.id]);
        let published = docker(&["port", &proxy.id, "443/tcp"]);
        let port = published.lines().next().unwrap().rsplit(':').next();
        proxy.port = port.unwrap().parse().unwrap();
        proxy
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let removed = Command::new("docker")
            .args(["rm", "-f", "-v", &self.id])
            .output();
        if !removed.is_ok_and(|done| done.status.success()) {
            eprintln!("cannot remove the container {}", self.id);
        }
    }
}

fn docker(args: &[&str]) -> String {
    let done = Command::new("docker").args(args).output();
    let done = done.expect("cannot run docker");
    let error = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "docker {}: {error}", args[0]);
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// The README's example, for one that is called by its address.
fn proxy_config(service: SocketAddr) -> String {
    let readme = concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md");
    let readme = std::fs::read_to_string(readme).unwrap();
    let example = readme.split("```haproxy\n").nth(1).unwrap();
    let mut config = example.split("```").next().unwrap().to_owned();
    for (from, to) in [
        (
            "/etc/haproxy/certs/triple-c.pem",
            "/usr/local/etc/haproxy/triple-c.pem",
        ),
        (
            "use_backend triple_c if { hdr(host) -i triple-c.example.com }",
            "default_backend triple_c",
        ),
        ("127.0.0.1:8080", &service.to_string()),
    ] {
        assert_eq!(config.matches(from).count(), 1, "{from}");
        config = config.replace(from, to);
    }
    config
}

/// This machine's own address on Docker's default bridge.
fn own_address() -> Ipv4Addr {
    let format = "{{(index .IPAM.Config 0).Gateway}}";
    let gateway = docker(&["network", "inspect", "bridge", "--format", format]);
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing, and only chooses the way there.
    socket.connect((&*gateway, 9)).unwrap();
    match socket.local_addr().unwrap().ip() {
        IpAddr::V4(address) => address,
        address => panic!("{address} is no IPv4 address"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_vm_from_nothing() {
    if std::env::var_os("TCW_LIVE_PROXMOX").is_none() {
        println!("skipped: TCW_LIVE_PROXMOX is not set");
        return;
    }
    let given = Given::from_vars(|name| std::env::var(name).ok());
    let given = given.unwrap_or_else(|why| panic!("refused: {why}"));
    let setup = Setup::empty_at(own_address(), |state| {
        state.machine_timing = MachineTiming::default();
    })
    .await;
    let proxy = Proxy::start(given.address, setup.address);
    let mut platform = given.platform;
    let url = format!("wss://{}:{}/connect", given.address, proxy.port);
    platform["connect_url"] = json!(url);
    platform["connect_ca"] = json!(proxy.ca);
    let to_here = json!([{ "net": format!("{}/32", given.address), "port": proxy.port }]);
    platform["network"]["allowed"] = to_here;
    let access = given.access;
    let gate = Gate::open(access.rules, access.behind, access.journal).await;
    let live = Live::new(setup, gate, platform, JobTiming::default()).await;
    let facts = live.run(false).await;
    let wrong: Vec<_> = facts.iter().filter(|(_, is_so)| !is_so).collect();
    assert!(wrong.is_empty(), "the plan is wrong about: {wrong:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "removes VMs from a real Proxmox: see the top of this file"]
async fn what_a_killed_run_left() {
    if std::env::var_os("TCW_LIVE_PROXMOX").is_none() {
        println!("skipped: TCW_LIVE_PROXMOX is not set");
        return;
    }
    let access = Access::from_vars(|name| std::env::var(name).ok());
    let access = access.unwrap_or_else(|why| panic!("refused: {why}"));
    let gate = Gate::reopen(access.rules, access.behind, access.journal).await;
    let cleaner = Cleaner::new(gate, JobTiming::default().poll);
    assert_eq!(cleaner.clean_up().await, [""; 0]);
}

// From here on with the fake.

/// Somebody else's guest, which the rules forbid.
const THEIRS: u32 = 7110;
const FIRST: u32 = 7200;
const LAST: u32 = 7299;

fn rules() -> Value {
    json!({
        "node": NODE, "pool": POOL, "template_vmid": TEMPLATE,
        "storage": STORAGE, "bridge": BRIDGE,
        "vmid_first": FIRST, "vmid_last": LAST, "forbidden_vmids": [THEIRS],
        "network": "192.0.2.0/24", "gateway": "192.0.2.1",
        "addresses": ["192.0.2.50", "192.0.2.53"],
        "forbidden_addresses": ["192.0.2.60"],
        "most_vms": 2,
    })
}

/// A directory as `TCW_LIVE_PROXMOX` names it.
fn directory(rules: &str, ca: &str) -> tempfile::TempDir {
    let made = tempfile::tempdir().unwrap();
    for (name, content) in [(RULES, rules), ("ca.pem", ca), ("token", API_TOKEN)] {
        std::fs::write(made.path().join(name), content).unwrap();
    }
    made
}

fn given(from: &tempfile::TempDir, url: &str, address: &str) -> Result<Given, String> {
    Given::from_vars(|name| match name {
        "TCW_LIVE_PROXMOX" => Some(from.path().to_str().unwrap().into()),
        "TCW_LIVE_URL" => Some(url.into()),
        "TCW_LIVE_ADDRESS" => Some(address.into()),
        _ => None,
    })
}

#[test]
fn nothing_is_asked_of_proxmox_without_good_rules() {
    let given = |from: &tempfile::TempDir, address: &str| {
        given(from, "https://192.0.2.2:8006", address).map(|_| ())
    };
    let good = directory(&rules().to_string(), "");
    assert_eq!(given(&good, "192.0.2.9"), Ok(()));
    let error = given(&good, "192.0.2.50").unwrap_err();
    assert!(error.contains("this machine's address"), "{error}");

    let plain = self::given(&good, "http://192.0.2.2:8006", "192.0.2.9").map(|_| ());
    assert!(plain.unwrap_err().contains("is not https"));

    std::fs::remove_file(good.path().join(RULES)).unwrap();
    let error = given(&good, "192.0.2.9").unwrap_err();
    assert_eq!(error, "cannot read live-rules.json in TCW_LIVE_PROXMOX");

    let refused = |rules: &Value| {
        let error = given(&directory(&rules.to_string(), ""), "192.0.2.9").unwrap_err();
        for private in [NODE, "192.0.2", "7110"] {
            assert!(!error.contains(private), "{error}");
        }
        error
    };
    // Everything is needed, and nothing is ignored.
    for name in rules().as_object().unwrap().keys() {
        let mut rules = rules();
        rules.as_object_mut().unwrap().remove(name);
        assert!(refused(&rules).contains("not complete"), "{name}");
    }
    let many: Vec<String> = (2..=102).map(|last| format!("192.0.2.{last}")).collect();
    for (name, value, why) in [
        ("forbidden", json!([7110]), "something unknown"),
        ("node", json!(""), "the node"),
        ("pool", json!("a/b"), "the pool"),
        ("storage", json!("a:b"), "the storage"),
        ("bridge", json!("a,tag=2"), "the bridge"),
        ("vmid_first", json!(7300), "makes no sense"),
        ("vmid_first", json!(7199), "more VMIDs"),
        ("vmid_last", json!(7300), "more VMIDs"),
        ("forbidden_vmids", json!([]), "no VMID is forbidden"),
        ("forbidden_vmids", json!([THEIRS, 7299]), "is in the range"),
        ("template_vmid", json!(7200), "the template is in the range"),
        ("template_vmid", json!(THEIRS), "the template is forbidden"),
        ("gateway", json!("198.51.100.1"), "the gateway"),
        ("addresses", json!([]), "no address for VMs"),
        ("addresses", json!(many), "more addresses"),
        ("addresses", json!(["198.51.100.7"]), "not one for a VM"),
        ("addresses", json!(["192.0.2.1"]), "not one for a VM"),
        ("addresses", json!(["192.0.2.255"]), "not one for a VM"),
        (
            "addresses",
            json!(["192.0.2.50", "192.0.2.60"]),
            "both allowed and forbidden",
        ),
        ("forbidden_addresses", json!([]), "no address is forbidden"),
        ("most_vms", json!(0), "not a number of VMs"),
        ("most_vms", json!(3), "not a number of VMs"),
        ("most_vms", json!(1), "needs two VMs"),
    ] {
        let mut rules = rules();
        rules[name] = value.clone();
        let error = refused(&rules);
        assert!(error.contains(why), "{name} {value}: {error}");
    }
}

/// A fake Proxmox behind a gate, the fields of a platform, and the directory
/// with the rules.
async fn behind_a_gate() -> (FakeProxmox, Gate, Value, tempfile::TempDir) {
    let fake = FakeProxmox::start().await;
    fake.tasks_take(Duration::from_millis(5));
    let from = directory(&rules().to_string(), &fake.ca);
    let given = given(&from, fake.url.as_str(), "192.0.2.9");
    let given = given.unwrap_or_else(|why| panic!("{why}"));
    let mut platform = given.platform;
    platform["connect_url"] = json!("wss://203.0.113.10/connect");
    let access = given.access;
    let gate = Gate::open(access.rules, access.behind, access.journal).await;
    (fake, gate, platform, from)
}

fn vmids(gate: &Gate) -> Vec<u32> {
    gate.made().iter().map(|vm| vm.vmid).collect()
}

/// What `live-made.json` names.
fn noted(from: &tempfile::TempDir) -> Vec<Value> {
    let text = std::fs::read_to_string(from.path().join(MADE)).unwrap();
    let content: Value = serde_json::from_str(&text).unwrap();
    content["vms"].as_array().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_live_test_works_with_the_fake() {
    let (fake, gate, platform, from) = behind_a_gate().await;
    let setup = Setup::empty(|state| state.machine_timing = patient()).await;
    run_vms(&fake, &setup);
    // The gate writes to the disk before it passes on the answer to a clone, and
    // the task has to run still when it is asked for.
    fake.tasks_take(Duration::from_millis(100));
    // Somebody else's, which must not change.
    let theirs = [("scsi0", "local-zfs:vm-7110-disk-0,size=8G")];
    fake.add_guest(THEIRS, Some(POOL), &theirs);
    let (config, volumes) = (fake.config(THEIRS), fake.volumes());
    // A backup, for which the job waits. That is no failure.
    fake.on_first(
        |call| call.contains("/status/shutdown"),
        |fake, _| {
            fake.set(FIRST, "lock", "backup");
            let fake = fake.clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(500)).await;
                fake.unset(FIRST, "lock");
            });
        },
    );
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let facts = live.run(true).await;

    assert!(facts.iter().all(|(_, is_so)| *is_so), "{facts:?}");
    assert_eq!(facts.len(), 7);
    assert_eq!(vmids(&gate), [FIRST, LAST]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(gate.refused(), [""; 0]);
    // The service itself has deleted the system's VM.
    let removal = format!("DELETE /nodes/{NODE}/qemu/{FIRST} ");
    let calls = fake.calls();
    let removals = calls.iter().filter(|call| call.starts_with(&removal));
    assert_eq!(removals.count(), 1);
    assert_eq!(fake.guests(), [THEIRS, TEMPLATE]);
    assert_eq!(fake.config(THEIRS), config);
    assert_eq!(fake.volumes(), volumes);
}

/// What fails on the way is cleaned up all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_test_that_fails_leaves_nothing() {
    let (fake, gate, platform, from) = behind_a_gate().await;
    let setup = Setup::empty(|state| {
        state.machine_timing = MachineTiming {
            workspace: Duration::from_millis(50),
            ..patient()
        };
    })
    .await;
    run_vms(&fake, &setup);
    // Nobody can work there, so the service removes the system's VM itself.
    setup.fake.tmux().read_only = true;
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let failed = AssertUnwindSafe(live.run(true)).catch_unwind().await;
    assert!(failed.is_err());
    assert_eq!(vmids(&gate), [FIRST, LAST]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(fake.guests(), [TEMPLATE]);
}

/// Runs the live test until the system's VM runs, and kills it then.
async fn killed_halfway(platform: Value, gate: &Gate, fake: &FakeProxmox) {
    let setup = Setup::empty(|state| state.machine_timing = patient()).await;
    run_vms(fake, &setup);
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let work = Arc::new(MachineWork(live.setup.state.clone()));
    let worker = Worker::start(&live.setup.pool, work, live.timing);
    let test = async { live.vm_from_nothing(true).await };
    let runs = common::machine::until(|| fake.is_running(FIRST));
    tokio::select! {
        _ = test => panic!("it was not killed"),
        () = runs => {}
    }
    worker.kill().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_killed_run_left_is_removed() {
    let (fake, gate, platform, from) = behind_a_gate().await;
    let theirs = [("scsi0", "local-zfs:vm-7110-disk-0,size=8G")];
    fake.add_guest(THEIRS, Some(POOL), &theirs);
    killed_halfway(platform, &gate, &fake).await;
    assert_eq!(fake.guests(), [THEIRS, FIRST, LAST, TEMPLATE]);
    assert_eq!(fake.config(FIRST)["protection"], "1");
    assert_eq!(noted(&from).len(), 2);

    // Not while the run that made them is there.
    let again = || given(&from, fake.url.as_str(), "192.0.2.9").map(|_| ());
    assert!(again().unwrap_err().contains("another live test runs"));
    gate.close();
    let error = again().unwrap_err();
    assert!(error.contains("names VMs of an earlier run"), "{error}");

    let get = |name: &str| match name {
        "TCW_LIVE_PROXMOX" => Some(from.path().to_str().unwrap().into()),
        "TCW_LIVE_URL" => Some(fake.url.to_string()),
        _ => None,
    };
    let access = Access::from_vars(get).unwrap_or_else(|why| panic!("{why}"));
    let gate = Gate::reopen(access.rules, access.behind, access.journal).await;
    let cleaner = Cleaner::new(gate.clone(), Duration::from_millis(1));
    // One has a disk by now that no VM of a test has, and the other is not ours
    // any more.
    fake.set(FIRST, "scsi2", "local-zfs:vm-7200-disk-9,size=1G");
    let marks = (fake.config(LAST)["tags"].clone(), "description");
    let description = fake.config(LAST)[marks.1].clone();
    fake.set(LAST, "tags", "somebody");
    fake.set(LAST, "description", "somebody");
    let left = cleaner.clean_up().await;
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left[0].contains("did not make"), "{left:?}");
    assert_eq!(fake.destroyed(), [""; 0]);
    assert!(fake.is_running(FIRST));
    assert_eq!(noted(&from).len(), 2);
    assert_eq!(cleaner.in_range().await, Ok(vec![FIRST, LAST]));

    // A volume of somebody else in a slot of ours.
    fake.unset(FIRST, "scsi2");
    let data = fake.config(FIRST)["scsi1"].clone();
    fake.set(FIRST, "scsi1", "local-zfs:vm-7110-disk-0,size=8G");
    assert!(cleaner.clean_up().await[0].contains("did not make"));
    // Its own was being made when the run was killed.
    fake.unset(FIRST, "scsi1");
    fake.set_pending(FIRST, "scsi1", &data);
    fake.set(LAST, "tags", &marks.0);
    fake.set(LAST, "description", &description);
    assert_eq!(cleaner.clean_up().await, [""; 0]);
    assert_eq!(fake.guests(), [THEIRS, TEMPLATE]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(cleaner.in_range().await, Ok(vec![]));
    drop(cleaner);
    gate.close();
    assert_eq!(again(), Ok(()));
}

/// What such a file names can only be removed where it was made.
#[tokio::test]
async fn a_file_of_made_vms_that_is_not_right_stops_everything() {
    let vm = json!({
        "vmid": FIRST, "installation": Uuid::nil(), "system": Uuid::nil(),
        "sent": "2026-01-01T00:00:00Z", "is_answered": true,
    });
    let right = json!({
        "url": "https://192.0.2.2:8006/", "node": NODE, "pool": POOL, "vms": [vm],
    });
    let mut wrong = vec![("not json".to_owned(), "cannot be understood")];
    for (name, value) in [("url", "https://192.0.2.3/"), ("node", "x"), ("pool", "x")] {
        let mut content = right.clone();
        content[name] = json!(value);
        wrong.push((content.to_string(), "on another Proxmox"));
    }
    wrong.push((right.to_string(), "names VMs of an earlier run"));
    for (content, why) in wrong {
        let from = directory(&rules().to_string(), "");
        std::fs::write(from.path().join(MADE), &content).unwrap();
        let error = given(&from, "https://192.0.2.2:8006", "192.0.2.9").map(|_| ());
        let error = error.unwrap_err();
        assert!(error.contains(why), "{content}: {error}");
    }
}
