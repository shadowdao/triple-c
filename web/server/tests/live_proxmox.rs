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
//! `a_system_from_first_to_last` does it again as its owner does: in a browser, by
//! clicking through the page. See below.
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
//! # Through the page
//!
//! `a_system_from_first_to_last` takes the same variables and keeps the same
//! rules. In the page it creates a system with a repository and a script, works in
//! terminals, stops and starts it, rebuilds it while the service is stopped and
//! another one started, rebuilds it with an image that does not exist, disconnects
//! it and lets it back in, and deletes it. The browser and Node.js run on this
//! machine, and what they do is in `web/e2e/page/live.mjs`:
//!
//! ```sh
//! (cd ../e2e/page && npm ci --ignore-scripts && \
//!     node node_modules/playwright-core/cli.js install --only-shell chromium)
//! mkdir -p /tmp/live-shots && export TCW_LIVE_SCREENSHOTS=/tmp/live-shots
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 3h" \
//!     cargo test --locked --test live_proxmox a_system_from_first_to_last -- --ignored --exact --nocapture
//! ```
//!
//! It makes one VM, starts it six times, and probably needs a quarter of an hour
//! to half an hour. Its limits are those above: it ends itself after two hours. The
//! VM has to reach github.com, besides what every machine needs, and no credential
//! is given to it: Claude Code is only watched until its first question.
//!
//! `TCW_LIVE_SCREENSHOTS` is an empty directory for some 25 pictures of the page,
//! and may be left out. They and the output hold no secret, but the output has
//! VMIDs, and perhaps names of the network: neither belongs in the repository. If
//! a step fails, the error has the text of the page.
//!
//! If it is killed, the browser ends by itself, its files stay in the directory
//! for temporary files, and the rest is as below.
//!
//! # Snapshots
//!
//! `a_snapshot_from_first_to_last` takes the same variables and keeps the same rules. It
//! creates a system, takes a snapshot of it and goes back to it: as it is meant to be,
//! with Proxmox's answer lost, with the service killed right after the call, and cut off in
//! the middle. It checks what is on both disks each time, that Proxmox was asked just once,
//! and that `vmgenid` changes when it should, and says how long a rollback took to lock the
//! VM and to end. It also has going back refused, and deletes the system with its snapshot.
//! The API token needs `VM.Snapshot` on the pool:
//!
//! ```sh
//! mkdir /tmp/live-by-hand && export TCW_LIVE_BY_HAND=/tmp/live-by-hand
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 5h" \
//!     cargo test --locked --test live_proxmox a_snapshot_from_first_to_last -- --ignored --exact --nocapture
//! ```
//!
//! **Some of it needs somebody who is root on the node**, as no API token can do it: `qm
//! unlock` after a rollback that was cut off, backups, and a snapshot that is not in Proxmox's
//! list. For each of these the test writes `NAME.sh` in the empty directory
//! `TCW_LIVE_BY_HAND`, and says so (see `common/by_hand.sh`). Run it on the node with
//! `ssh NODE bash -s < NAME.sh`, and make a file `NAME.done` beside it within five minutes, or
//! `NAME.skip` to leave it out (not one that unlocks: then the test fails, and leaves the VM).
//! Without that variable all this is left out, also the rollback that is cut off, since the VM
//! would stay locked.
//!
//! - Each script does something only if the VM with this number is the one of this run, by its
//!   description, and looks again right before each change. It ends with `DONE`, or with
//!   `NOT DONE`, the reason and an error.
//! - **The two backups last some minutes, and say `NOW` when `NAME.done` has to be made**, which
//!   is before they end. `backup-once-it-is-off` waits until the test switches the VM off. If it
//!   comes too late then and says `NOT DONE`, that is no failure of the test.
//! - A backup goes nowhere, has the lock and the speed of an ordinary one, and does not begin
//!   beside another one on the node. It leaves only its line in Proxmox's list of tasks. No script
//!   waits longer than a quarter of an hour, or leaves anything running when it is ended.
//!
//! That rollback is cut off by stopping its task, which the gate does and the service cannot ask for.
//! A rollback of ZFS works on the disks for only some tenths of a second. The test tries it ten
//! times, stops it each time after another wait, and otherwise says `not shown`. Which disk had gone back
//! by then is said by the script that unlocks: after the next rollback both have.
//!
//! If a run fails while a backup has the VM locked, the clean-up waits for its end. If a
//! rollback or a snapshot has left a lock, it cannot remove the VM, and names the lock: run
//! `qm unlock VMID`, and then what is below.
//!
//! # Updates
//!
//! `an_update_from_first_to_last` takes the same variables as the first, keeps the same rules,
//! and needs `VM.Snapshot` too, but nobody at the node. It creates a system and adds an update
//! of a package of its own in the workspace and in the VM, so that there is always one, which
//! takes 20 seconds in each and wants a restart. Whatever else waits there is installed too.
//! Then it waits until the service has found it, takes a snapshot, and presses "Update now":
//!
//! - with a terminal open, and "Stop" pressed in the middle, which is refused;
//! - once more, when there is nothing to do;
//! - after going back to the snapshot, in a window that opens a few seconds later, while a
//!   program runs in a terminal: it is put off, and nothing is changed;
//! - in the next window, in which nobody works, with the service killed right after it has
//!   asked for the run, and again while the VM starts anew.
//!
//! "A short time ago" is ten seconds there, and not half an hour. Each time it checks that all was installed exactly once, that the VM has started anew by
//! itself, and what the page is told. It makes one VM:
//!
//! ```sh
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 3h" \
//!     cargo test --locked --test live_proxmox an_update_from_first_to_last -- --ignored --exact --nocapture
//! ```
//!
//! # The door
//!
//! `a_door_from_first_to_last` takes the same variables, and is started in the same way. It makes one VM, too, with the
//! same package that waits, and a snapshot before anything is installed:
//!
//! - with updates at a start switched on, Ann stops the system and starts it: she gets in only
//!   once the package is installed;
//! - after going back to the snapshot, with that switched off, an admin declares an emergency for
//!   this system while a program runs in a terminal. Ann reads it. The test does not wait
//!   for the five minutes of notice, but ends them in its database. Then the terminal is
//!   closed, the package is installed, Ann gets in again, and the emergency ends by itself.
//!
//! # A copy
//!
//! `a_copy_from_first_to_last` takes the same variables, keeps the same rules and makes one VM. A
//! made-up project of about 600 MB in a container of this Docker host is copied into it by the code of
//! the desktop app ("Copy to Triple-C Web"), which is another program and has to be built before:
//!
//! ```sh
//! (cd ../../app/src-tauri && cargo test --lib --locked --no-run)
//! export TCW_LIVE_APP=…/app/src-tauri/target/debug/deps/triple_c_lib-…
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 3h" \
//!     cargo test --locked --test live_proxmox a_copy_from_first_to_last -- --ignored --exact --nocapture
//! ```
//!
//! - While it is sent, nothing gets through between the VM and the service for some time, and later the
//!   service is stopped and started.
//! - Every file is compared by its checksum, with its owner and its mode, before and after the VM is
//!   stopped and started. "Show what came" has to list all of it.
//! - The service has to list one conversation with its title and its folder, which the VM does not have.
//!   `claude --resume` has to find it in a terminal, and not one that is not there. No credential is in the
//!   VM, so Claude Code only says that nobody is signed in.
//! - The copy is taken back, and Claude Code's folder has to be as it was before, with what was in it.
//!   Then the project is copied once more, and the page's own terminal goes on with that conversation.
//!
//! It says how long each part took, and what the service, the VM and its disk needed. It needs 2 GB of free
//! memory and 3 GB of disk here besides, and the workspace image. The app talks to the service on this machine
//! without TLS, and the VM through HAProxy, as in the other tests.
//!
//! `the_test_of_a_copy_works_with_the_fake` does the same with a container in the place of the VM. It needs
//! Docker, the image and `TCW_LIVE_APP`, so it too runs only when asked for:
//!
//! ```sh
//! cargo test --locked --test live_proxmox the_test_of_a_copy_ -- --ignored --nocapture --test-threads 1
//! ```
//!
//! ## With the files of the project
//!
//! `a_copy_with_files_from_first_to_last` is started in the same way, and makes one VM with a disk of 20 GB. It
//! copies about 5 GB of files, and what Claude knows is little. `common/made_up_files.py` makes them: a
//! repository in which somebody works (a branch, a tag, a stash, changes, a link), one with a name in its
//! history that looks like a key, 50,000 small files, one of 3.5 GB, and names that the system has too. The app
//! goes through the steps of the dialog, and is told what to tick.
//!
//! - Before anything is sent there has to be room on the disks of the VM.
//! - While it is sent, the service is stopped and started, and later the VM. The copy has to go on by itself.
//! - Every file is compared by its checksum, mode, owner and time, and git has to say the same of the
//!   repository. What had to stay must not be there, and both the steps and the last page have to name it.
//!   What the system had is as it was, and a folder of the same name is beside it.
//! - It is taken back, and a second copy is cancelled half way: both times all is as before.
//!
//! It needs 4 GB of free memory and 8 GB of disk here. `the_test_of_a_copy_with_files_works_with_the_fake` does the
//! same with a container and 480 MB.
//!
//! If it is killed, the containers `tcw-test-copy-…` end by themselves after four hours at the latest.
//!
//! # What it may do, and what it leaves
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

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::TimeDelta;
use futures_util::{FutureExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::error::Elapsed;
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::agent::{ExecSpec, MAX_OUTPUT};
use triple_c_web::jobs::{JobTiming, Phase};
use triple_c_web::machines::{self, leftover, MachineTiming, MachineWork};
use triple_c_web::platforms::{self, ProxmoxPlatform, REQUIRED_ON_POOL};
use triple_c_web::proxmox::{
    self, ApiToken, Change, Expected, Force, Marks, NodeName, NotOurs, Number, Owned, Power,
    Proxmox, PveError, TaskState, Upid, Vmid, VolumeId,
};
use triple_c_web::reconcile;
use triple_c_web::routes::ActivityLimit;
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;
use url::Url;
use uuid::Uuid;

mod common;
#[path = "common/live_copy_files.rs"]
mod copy_files;

use common::by_hand;
use common::container::{agent_in, Container};
use common::creation::{patient, run_vm, run_vms, Inside};
use common::gate::{Behind, Gate, Meddle, Rules, RULES};
use common::jobs::{age, expire_leases, quick, Worker, HOUR};
use common::journal::{Entry, Journal, MADE};
use common::kit::{Kit, Stage};
use common::line::Line;
use common::page::{self, Page};
use common::proxmox::{vmid, FakeProxmox, API_TOKEN, BRIDGE, NODE, POOL, STORAGE, TEMPLATE};
use common::service::{Place, Service};
use common::terminals::{Fake as Terminals, Setup};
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
/// The same with somebody at the node: with all the waiting for them.
const LONGEST_BY_HAND: Duration = Duration::from_secs(
    LONGEST.as_secs()
        + by_hand::ALL.len() as u64 * BY_HAND.as_secs()
        + 2 * BACKUP.as_secs()
        + 2 * CUTS.len() as u64 * A_CUT.as_secs(),
);
/// How long anything else may take.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// How long a service may take to stop: more than its own limits together.
const STOP: Duration = Duration::from_secs(60);

/// What the test through the page clones: public, tiny, and as it is for years.
const REPOSITORY: &str = "https://github.com/octocat/Hello-World";
/// What it runs then.
const SCRIPT: &str = "echo set-up-$((40+2)) > /workspace/mark";
/// What shows that both are there.
const CLONE_AND_MARK: &str = "cat /workspace/Hello-World/README /workspace/mark";
/// The checksums, without the files' names.
const SUMS: &str = "sha256sum < /workspace/data; sha256sum < ~/data";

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
    platform: ProxmoxPlatform,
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
        let platform = platform.on_proxmox().unwrap();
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
    /// Says what was shown until then.
    async fn work(&self, ann: &Client, system: SystemId, command: &str, answer: &str) -> String {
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
        shown
    }

    async fn until(&self, what: &str, condition: impl AsyncFnMut() -> bool) {
        self.until_in(PATIENCE, what, condition).await;
    }

    async fn until_in(&self, time: Duration, what: &str, mut condition: impl AsyncFnMut() -> bool) {
        let start = Instant::now();
        while !condition().await {
            assert!(start.elapsed() < time, "too long until {what}");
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
        for answer in [sum(WORKSPACE), sum(HOME)] {
            let answer = if echoes { SUMS.into() } else { answer };
            self.work(ann, system, SUMS, &answer).await;
        }
    }

    async fn write_files(&self, ann: &Client, system: SystemId, echoes: bool) {
        let answer = if echoes { "seq" } else { "is-42" };
        self.work(ann, system, &write_files(), answer).await;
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

        self.set_image(&format!("{}-does-not-exist", self.platform.image))
            .await;
        let shown = self.rebuild(ann, system, true).await;
        let error = shown["error"].as_str().unwrap_or_default();
        assert!(error.contains("workspace did not come up"), "{error}");
        self.is_up(ann, system).await;
        self.clean_up(system).await;
        assert_eq!(self.disks(system).await, second);
        self.has_its_files(ann, system, echoes).await;
        self.says("it is as before the rebuild that failed, and has its files");
    }

    /// What the machines get from now on.
    async fn set_image(&self, image: &str) {
        let set = sqlx::query("UPDATE platforms SET image = $1").bind(image);
        set.execute(&self.setup.pool).await.unwrap();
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
        self.finish(done).await
    }

    /// Removes what there is, and only then says how the test went. No service
    /// may run any more.
    async fn finish<T>(self, done: std::thread::Result<Result<T, Elapsed>>) -> T {
        let cleaner = Cleaner {
            gate: self.gate.clone(),
            proxmox: self.proxmox.clone(),
            poll: self.timing.poll,
            of_backup: BACKUP,
        };
        let left = AssertUnwindSafe(cleaner.clean_up()).catch_unwind().await;
        println!("made: {:?}", self.gate.made());
        println!("refused by the gate: {:?}", self.gate.refused());
        let done = match done {
            Ok(done) => done.expect("it took too long"),
            Err(panic) => std::panic::resume_unwind(panic),
        };
        assert_eq!(left.expect("the clean-up failed"), [""; 0]);
        self.setup.finish().await;
        done
    }

    /// The whole test through the page. The service is another one than in
    /// [`Self::run`]: with all that its program has, and at the same address
    /// each time.
    async fn run_page(mut self, hands: Hands) {
        let place = self.makes_room().await;
        let mut service = None;
        let test = self.first_to_last(&place, &mut service, &hands);
        let test = tokio::time::timeout(hands.longest, test);
        let done = AssertUnwindSafe(test).catch_unwind().await;
        // The browser is gone by now.
        if let Some(service) = &mut service {
            let stopped = tokio::time::timeout(STOP, service.stop()).await;
            if stopped.is_err() {
                self.says("the service does not stop");
            }
        }
        drop(service);
        self.finish(done).await
    }

    /// Ends the service that a test has from the beginning. Another one can be there then.
    async fn makes_room(&mut self) -> Place {
        let ended = tokio::spawn(async {});
        let server = std::mem::replace(&mut self.setup.server, ended);
        drop(self.setup.stop.take());
        server.await.unwrap();
        Place::hold(self.setup.address)
    }

    async fn start_service(&mut self, place: &Place) -> Service {
        let service = Service::start(place, &self.setup.state, self.timing).await;
        // Whoever asks from here asks the one that runs.
        self.setup.state = service.state.clone();
        self.setup.router = triple_c_web::app(service.state.clone());
        self.says("the service runs");
        service
    }

    /// Everything but the end: `web/e2e/page/live.mjs` does it, and asks for
    /// what is not to be had at the page.
    async fn first_to_last(&mut self, place: &Place, service: &mut Option<Service>, hands: &Hands) {
        *service = Some(self.start_service(place).await);
        let millis = |limit: Duration| limit.as_millis() as u64;
        let work = json!({
            "name": "live",
            "repository": REPOSITORY,
            "script": SCRIPT,
            "clone": { "read": CLONE_AND_MARK, "shown": ["Hello World!", "set-up-42"] },
            "files": {
                "write": write_files(), "written": "is-42",
                "read": SUMS, "sums": [sum(WORKSPACE), sum(HOME)],
            },
            "limits": {
                "creation": millis(CREATION),
                "rebuild": millis(REBUILD),
                "usual": millis(hands.patience),
            },
        });
        let session = self.setup.ann().await.token.unwrap();
        let shots = hands.shots.as_deref();
        let mut page = Page::open(place.address, &session, &work, shots, self.start);
        let mut disks = None;
        while let Some(asked) = page.next().await {
            self.says(&asked);
            let helped = async {
                (hands.before)(&asked, &page);
                self.help(&asked, place, service, hands, &mut disks).await
            };
            match AssertUnwindSafe(helped).catch_unwind().await {
                Ok(()) => page.answer(json!({})).await,
                Err(panic) => {
                    // It still says what the page shows.
                    page.answer(json!({ "error": "the test failed there" }))
                        .await;
                    let _ = page.end().await;
                    std::panic::resume_unwind(panic);
                }
            }
        }
        if let Err(why) = page.end().await {
            panic!("the test in the browser failed: {why}");
        }
    }

    /// Does what the script asks for, or fails. `disks` are those that the
    /// system had when they were looked at last.
    async fn help(
        &mut self,
        asked: &str,
        place: &Place,
        service: &mut Option<Service>,
        hands: &Hands,
        disks: &mut Option<[VolumeId; 2]>,
    ) {
        match asked {
            "note its disks" => *disks = Some(self.disks(self.system().await).await),
            "wait until its system disk is replaced" => {
                hands.hold(true);
                self.is_replaced(disks).await;
            }
            "stop the service" => {
                assert!(self.has_new_machine().await, "the rebuild is over");
                service.as_mut().unwrap().stop().await;
                *service = None;
                let is_away = tokio::net::TcpStream::connect(place.address).await.is_err();
                assert!(is_away, "something still listens");
                // Its job was given back, and waits for the next service.
                assert!(self.has_new_machine().await, "the rebuild is over");
            }
            "start the service again" => {
                *service = Some(self.start_service(place).await);
                hands.hold(false);
            }
            "see that only its system disk is another" => {
                let system = self.system().await;
                self.is_cleaned_up(system).await;
                let now = self.disks(system).await;
                let before = disks.replace(now.clone()).unwrap();
                assert_ne!(before[0], now[0]);
                assert_eq!(before[1], now[1]);
            }
            "let there be no such image" => {
                self.set_image(&format!("{}-does-not-exist", self.platform.image))
                    .await;
            }
            "let its time run out" => {
                let system = self.system().await;
                self.until("the new machine is looked at", async || {
                    self.rebuilding().await.is_some_and(|step| step == "verify")
                })
                .await;
                // It has tried to get its image by then.
                sleep(self.timing.poll * 60).await;
                let time = self.setup.state.machine_timing.workspace;
                age(&self.setup.pool, system, time).await;
            }
            "see that its disks are the same" => {
                let system = self.system().await;
                self.set_image(&self.platform.image).await;
                self.is_cleaned_up(system).await;
                assert_eq!(Some(self.disks(system).await), *disks);
            }
            "see that it is shut out" => {
                let system = self.system().await;
                assert!(!self.setup.state.hub.is_connected(system));
                // That is no Stop.
                let vmid = self.machine(system).await.vmid.unwrap();
                let power = self.proxmox.power(&self.platform.node, vmid).await;
                assert_eq!(power, Ok(Power::Running));
            }
            "see that a new machine is on its way" => {
                hands.hold(true);
                self.is_replaced(disks).await;
                hands.hold(false);
            }
            "see that its machine is gone" => {
                let made = self.gate.made();
                assert_eq!(made.len(), 1, "{made:?}");
                let number = self.proxmox.number(vmid(made[0].vmid)).await;
                assert_ne!(number, Ok(Number::Taken));
            }
            _ => panic!("nobody here knows how to {asked}"),
        }
    }

    /// The one that there is.
    async fn system(&self) -> SystemId {
        let one = sqlx::query_scalar("SELECT id FROM systems");
        one.fetch_one(&self.setup.pool).await.unwrap()
    }

    /// The step of a rebuild that goes on and has not begun to go back.
    async fn rebuilding(&self) -> Option<String> {
        let step = sqlx::query_scalar(
            "SELECT step FROM jobs WHERE state = 'waiting' AND kind = 'rebuild' AND phase = $1",
        );
        let step = step.bind(Phase::Forward);
        step.fetch_optional(&self.setup.pool).await.unwrap()
    }

    /// Whether a rebuild has replaced the system disk, and is not over.
    async fn has_new_machine(&self) -> bool {
        let step = self.rebuilding().await;
        step.is_some_and(|step| ["start", "enrol", "verify"].contains(&&*step))
    }

    /// Waits until the system's VM has another system disk than in `disks`, and
    /// has not been changed over to yet.
    async fn is_replaced(&self, disks: &Option<[VolumeId; 2]>) {
        self.until("the system disk is replaced", async || {
            self.has_new_machine().await
        })
        .await;
        let vmid = self.machine(self.system().await).await.vmid.unwrap();
        let config = self.proxmox.config(&self.platform.node, vmid).await;
        let now = config.unwrap().volume("scsi0").cloned();
        assert_ne!(now, disks.as_ref().map(|[system, _]| system.clone()));
    }

    /// The service itself destroys what a rebuild has left.
    async fn is_cleaned_up(&self, system: SystemId) {
        self.until("what the rebuild has left is gone", async || {
            let left = leftover::of(&self.setup.pool, &[system]).await.unwrap();
            left.is_empty()
        })
        .await;
    }
}

type Disturb = dyn Fn(&str, &Page) + Send + Sync;

/// What the test through the page has, and how it is disturbed.
struct Hands {
    /// Then it has failed.
    longest: Duration,
    /// Where the pictures of the page go.
    shots: Option<PathBuf>,
    /// How long the script waits for anything but a creation and a rebuild.
    patience: Duration,
    /// The VMs of the fake, which would be quicker than anybody at the page.
    inside: Option<Arc<Mutex<Inside>>>,
    /// Called with what the script asks for, before that is done.
    before: Box<Disturb>,
}

impl Hands {
    /// Whether new machines wait before they enrol.
    fn hold(&self, waits: bool) {
        if let Some(inside) = &self.inside {
            inside.lock().unwrap().waits = waits;
        }
    }
}

/// Who can do on the node what no API token can.
struct OnTheNode {
    /// Where they are told, and say that it is done. `None` if there is nobody.
    by_hand: Option<PathBuf>,
    /// Called before a rollback is to be cut off.
    before_a_cut: Box<dyn Fn() + Send + Sync>,
    /// How long to wait each time before it is asked for, in milliseconds.
    waits: Vec<u64>,
}

/// How long somebody may take for that.
const BY_HAND: Duration = Duration::from_secs(5 * 60);
/// How long a backup may take: more than its script lets it.
const BACKUP: Duration = Duration::from_secs(20 * 60);
/// From the call to the lock: the service relies on it (`MachineTiming::untouched`).
const LOCKED_IN: Duration = Duration::from_secs(30);

/// Files on both disks: in the workspace and the home, which are on the data disk, and in
/// `/etc`, which is on the other. The large ones give Proxmox something to do, right before
/// the VM is switched off.
fn write_moment(moment: &str) -> String {
    if moment == CUT {
        return write_scattered();
    }
    format!(
        "for f in /workspace/live ~/live /etc/live; do echo {moment} | sudo tee $f; done; \
         for d in /workspace /var/tmp; do \
         sudo dd if=/dev/urandom of=$d/bulk-{moment} bs=1M count=300; done; \
         sync; echo wrote-$((40+2))"
    )
}

/// What is written before a rollback that is to be cut off. ZFS frees by blocks, so it is slower
/// with many small changes than with a large one: 4 KiB in every 16 of 2 GiB, whose place on the
/// disk is given out before.
fn write_scattered() -> String {
    format!(
        "for f in /workspace/live ~/live /etc/live; do echo {CUT} | sudo tee $f; done; \
         for d in /workspace /var/tmp; do sudo fallocate -l 2G $d/bulk-{CUT}; \
         sudo perl -e 'open(R,\"<\",\"/dev/urandom\");read(R,$b,4096);open(F,\"+<\",$ARGV[0]);\
         for($i=0;$i<131072;$i++){{seek(F,$i*16384,0);print F $b}}' $d/bulk-{CUT}; done; \
         sync; echo wrote-$((40+2))"
    )
}

/// The moment before a rollback that is to be cut off.
const CUT: &str = "cut";
/// The waits before that is asked for, in milliseconds. One of 300 MB had
/// locked the VM after 84 to 177, and ended after 271 to 515.
const CUTS: [u64; 10] = [100, 150, 50, 200, 0, 300, 125, 175, 75, 250];
/// How long one of these tries may take on average. It needs some 40 seconds.
const A_CUT: Duration = Duration::from_secs(2 * 60);

/// What the files say, and how many large ones there are.
const MOMENT: &str = "echo is-$(cat /workspace/live ~/live /etc/live | tr -d '\\n')\
                      -$(ls /workspace | grep -c bulk-)-$(ls /var/tmp | grep -c bulk-)-";

/// What [`MOMENT`] says if everything is of `moment`, the first one.
fn is_of(moment: &str) -> String {
    format!("is-{moment}{moment}{moment}-1-1-")
}

/// What a new terminal is told.
const TOLD: &str = "echo told-$TCW_LIVE-";

/// A system with a snapshot, and its owner.
struct Kept<'a> {
    live: &'a Live,
    node: &'a OnTheNode,
    ann: Client,
    admin: Client,
    system: SystemId,
    vmid: Vmid,
    /// Of the moment `then`.
    snapshot: SnapshotId,
}

impl Kept<'_> {
    fn path(&self, rest: &str) -> String {
        format!("/api/systems/{}{rest}", self.system.0)
    }

    async fn shown(&self) -> Value {
        self.live_answer(&self.path("")).await
    }

    async fn live_answer(&self, path: &str) -> Value {
        let reply = self.ann.get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    async fn types(&self, command: &str, answer: &str) {
        self.live
            .work(&self.ann, self.system, command, answer)
            .await;
    }

    /// What Proxmox changes whenever it goes back.
    async fn generation(&self) -> String {
        let config = self.live.gate.config(self.vmid.get()).await.unwrap();
        config["vmgenid"].as_str().unwrap_or_default().to_owned()
    }

    async fn lock(&self) -> Option<String> {
        let config = self.live.gate.config(self.vmid.get()).await.ok()?;
        config["lock"].as_str().map(str::to_owned)
    }

    async fn owned(&self) -> Owned {
        let expected = self.live.expected(self.system, self.vmid);
        let owned = self.live.proxmox.prove(&expected, Marks::Tags).await;
        owned.unwrap()
    }

    /// The settings that are not as the snapshot has them.
    async fn changed(&self) -> Vec<String> {
        let (proxmox, owned) = (&self.live.proxmox, self.owned().await);
        let then = proxmox.settings_of(&owned, &self.snapshot.name()).await;
        let now = proxmox.settings(&owned).await.unwrap();
        then.unwrap().differences(&now).into_iter().collect()
    }

    /// Until nothing is done with the system any more, and then what is shown of it.
    async fn over(&self) -> Value {
        let (start, mut last) = (Instant::now(), String::new());
        loop {
            let shown = self.shown().await;
            let now = format!("{} {}", shown["state"], shown["step"]);
            if now != last {
                self.live.says(&now);
                last = now;
            }
            if shown["doing"].is_null() {
                return shown;
            }
            assert!(start.elapsed() < REBUILD, "it takes too long");
            sleep(self.live.timing.poll).await;
        }
    }

    async fn is_running(&self) {
        let is_running = async || {
            let shown = self.shown().await;
            assert_ne!(shown["state"], "failed", "{}", shown["error"]);
            shown["state"] == "running" && shown["connected"] == true
        };
        self.live.until("it runs", is_running).await;
        self.live.is_up(&self.ann, self.system).await;
    }

    async fn take(&self) -> SnapshotId {
        self.take_as(json!({})).await
    }

    async fn take_as(&self, new: Value) -> SnapshotId {
        let path = self.path("/snapshots");
        let reply = self.ann.send(Method::POST, &path, Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let id = serde_json::from_value(reply.json()["id"].clone()).unwrap();
        let shown = self.over().await;
        assert_eq!(shown["error"], Value::Null);
        let listed = self.live_answer(&path).await;
        let newest = &listed["snapshots"][0];
        assert_eq!(
            (&newest["id"], &newest["state"]),
            (&json!(id), &json!("ready"))
        );
        SnapshotId(id)
    }

    async fn asks_to_go_back(&self, to: SnapshotId) {
        let path = self.path(&format!("/snapshots/{}/restore", to.0));
        let name = Some(json!({ "name": "live" }));
        self.live.ask(&self.ann, Method::POST, &path, name).await;
    }

    /// Goes back with files that were written since, `before` what is done while it does.
    /// Everything is as it was then, and Proxmox was asked and the VM started once.
    async fn goes_back(&self, how: &str, meanwhile: impl AsyncFnOnce()) {
        let gate = &self.live.gate;
        self.types(&write_moment(how), "wrote-42").await;
        let (asked, started) = (gate.rollbacks().len(), gate.starts());
        let before = self.generation().await;
        self.asks_to_go_back(self.snapshot).await;
        meanwhile().await;
        let shown = self.over().await;
        assert_eq!(shown["error"], Value::Null, "{how}");
        self.is_running().await;
        let took = self.last_rollback().await;
        self.live.says(&format!("{how}: {took:?}"));
        assert_eq!(gate.rollbacks().len(), asked + 1, "{how}");
        assert_eq!(gate.starts(), started + 1, "{how}");
        assert_ne!(self.generation().await, before, "{how}");
        self.is_of_then().await;
        self.live.says(&format!("{how}: everything went back"));
    }

    async fn is_of_then(&self) {
        self.types(MOMENT, &is_of("then")).await;
        assert_eq!(self.changed().await, [""; 0]);
        assert_eq!(self.lock().await, None);
    }

    /// The gate may see the end of it later than the service.
    async fn last_rollback(&self) -> common::gate::Rollback {
        let last = || self.live.gate.rollbacks().pop().unwrap();
        let has_ended = async || last().ended.is_some();
        self.live.until("Proxmox is done with it", has_ended).await;
        last()
    }

    /// Going back is refused, and nothing changes.
    async fn is_refused(&self, to: SnapshotId, why: &str) {
        let before = self.generation().await;
        self.asks_to_go_back(to).await;
        let shown = self.over().await;
        let error = shown["error"].as_str().unwrap_or_default().to_owned();
        self.live.says(&format!("refused: {error}"));
        assert!(error.contains(why), "{error}");
        assert_eq!(shown["is_between"], false);
        self.is_running().await;
        assert_eq!(self.generation().await, before);
        assert_eq!(self.lock().await, None);
    }

    /// Whether somebody has done it.
    async fn by_hand(&self, name: &str) -> bool {
        let Some(to) = &self.node.by_hand else {
            self.live
                .says(&format!("left out, as nobody is there for it: {name}"));
            return false;
        };
        let file = |end: &str| to.join(format!("{name}.{end}"));
        let installation = self.live.setup.state.installation;
        let snapshot = self.snapshot.name();
        let script = by_hand::script(name, self.vmid, installation, self.system, &snapshot);
        // Whole at once: somebody may be a program.
        std::fs::write(file("new"), script).unwrap();
        std::fs::rename(file("new"), file("sh")).unwrap();
        self.live.says(&format!(
            "BY HAND: run {} on the node, and make {}",
            file("sh").display(),
            file("done").display()
        ));
        let is_over = async || file("done").exists() || file("skip").exists();
        self.live.until_in(BY_HAND, name, is_over).await;
        file("done").exists()
    }

    async fn unlock(&self, name: &str) {
        assert!(self.by_hand(name).await, "it stays locked");
        assert_eq!(self.lock().await, None, "it is not unlocked");
    }

    /// The words of each refusal that can be brought about.
    async fn refusals(&self) {
        // Of somebody else, also if it is called as ours are.
        let theirs = SnapshotId(Uuid::new_v4());
        let (owned, name) = (self.owned().await, theirs.name());
        let taken = self.live.proxmox.take_snapshot(&owned, &name);
        let task = taken.await.unwrap();
        assert_eq!(self.live.end(&task).await, TaskState::Ok);
        let newer = "somebody has taken a newer snapshot";
        self.is_refused(self.snapshot, newer).await;
        self.drops(theirs).await;

        let second = self.take().await;
        self.drops(second).await;
        self.is_refused(second, "that snapshot is no longer in Proxmox")
            .await;
        // Nobody has to delete it any more.
        let listed = self.live_answer(&self.path("/snapshots")).await;
        let listed = listed["snapshots"].as_array().unwrap().iter();
        let listed: Vec<_> = listed.map(|one| one["id"].clone()).collect();
        assert_eq!(listed, [json!(self.snapshot.0)]);

        // The storage has it, and Proxmox does not know it.
        if self.by_hand("hidden-snapshot").await {
            let hidden = "Proxmox has a newer snapshot of the machine's disks";
            self.is_refused(self.snapshot, hidden).await;
            let is_gone = self.by_hand("no-hidden-snapshot").await;
            assert!(is_gone, "it stays in the way");
        }
    }

    /// Behind the service's back.
    async fn drops(&self, one: SnapshotId) {
        let owned = self.owned().await;
        let name = one.name();
        let dropped = self.live.proxmox.drop_snapshot(&owned, &name, Force::No);
        let task = dropped.await.unwrap();
        assert_eq!(self.live.end(&task).await, TaskState::Ok);
    }

    /// Its owner starts it.
    async fn starts(&self) {
        let path = self.path("/start");
        self.live.ask(&self.ann, Method::POST, &path, None).await;
        assert_eq!(self.over().await["error"], Value::Null);
        self.is_running().await;
    }

    /// One of a system that is stopped, and one that begins when it is switched off.
    async fn backups(&self) {
        let vmid = self.vmid;
        let (state, gate) = (&self.live.setup.state, &self.live.gate);
        self.live
            .ask(&self.ann, Method::POST, &self.path("/stop"), None)
            .await;
        assert_eq!(self.over().await["state"], "stopped");
        if self.by_hand("backup-of-one-that-is-off").await {
            let started = gate.starts();
            let node = &self.live.platform.node;
            assert_eq!(
                self.lock().await.as_deref(),
                Some("backup"),
                "it was too quick"
            );
            // As the service does all the time.
            for _ in 0..2 {
                reconcile::once(state).await;
                assert_eq!(
                    self.live.proxmox.power(node, vmid).await,
                    Ok(Power::Stopped)
                );
                assert_eq!(self.shown().await["state"], "stopped");
            }
            self.asks_to_go_back(self.snapshot).await;
            let shown = self.over().await;
            assert_eq!(
                (&shown["state"], &shown["error"]),
                (&json!("stopped"), &Value::Null)
            );
            assert_eq!(gate.starts(), started);
            self.live
                .says("it went back after the backup, and stayed off");
        }
        self.starts().await;
        self.is_of_then().await;

        if self.by_hand("backup-once-it-is-off").await {
            self.types(&write_moment("backup"), "wrote-42").await;
            let asked = gate.rollbacks().len();
            self.asks_to_go_back(self.snapshot).await;
            let shown = self.over().await;
            let error = shown["error"].as_str().unwrap_or_default();
            self.live
                .says(&format!("with a backup in between: {error:?}"));
            self.is_running().await;
            // It may have begun only once the VM was on again, which it leaves on.
            let is_free = async || self.lock().await.is_none();
            self.live
                .until_in(BACKUP, "the backup is over", is_free)
                .await;
            // It depends on which was first.
            if error.is_empty() {
                assert_eq!(gate.rollbacks().len(), asked + 1);
                self.is_of_then().await;
            } else {
                let busy = "Nothing was changed: Proxmox has been busy with the machine since";
                assert!(error.contains(busy), "{error}");
                let kept = is_of("backup").replace("-1-1-", "-2-2-");
                self.types(MOMENT, &kept).await;
            }
        }
    }

    /// Has a rollback cut off in the middle, and says after how many milliseconds that worked.
    /// The VM is locked then. Begins with `first`, which has worked before.
    async fn is_cut_off(&self, first: Option<u64>) -> Option<u64> {
        for wait in first.iter().chain(&self.node.waits).copied() {
            self.types(&write_moment(CUT), "wrote-42").await;
            let before = self.generation().await;
            (self.node.before_a_cut)();
            let stop = Meddle::Stop(Duration::from_millis(wait));
            self.live.gate.meddle(stop);
            self.asks_to_go_back(self.snapshot).await;
            let shown = self.over().await;
            let last = self.last_rollback().await;
            self.live
                .says(&format!("to be cut off after {wait} ms: {last:?}"));
            // It was stopped too late, or before it had locked the VM.
            if shown["is_between"] == false {
                self.is_running().await;
                continue;
            }
            assert_eq!(self.lock().await.as_deref(), Some("rollback"));
            assert_eq!(shown["state"], "failed");
            let error = shown["error"].as_str().unwrap();
            self.live.says(&format!("cut off: {error}"));
            assert!(error.starts_with("Going back was cut off"), "{error}");
            assert_eq!(self.generation().await, before);
            let node = &self.live.platform.node;
            assert_eq!(
                self.live.proxmox.power(node, self.vmid).await,
                Ok(Power::Stopped)
            );
            let start = self
                .ann
                .send(Method::POST, &self.path("/start"), None)
                .await;
            assert_eq!(start.status, StatusCode::CONFLICT, "{}", start.text());
            let all = self.admin.get("/api/admin/systems").await.json();
            let mut all = all.as_array().unwrap().iter();
            let ours = all.find(|one| one["id"] == json!(self.system.0)).unwrap();
            assert_eq!(ours["lock"]["name"], "rollback", "{ours}");
            return Some(wait);
        }
        None
    }
}

impl Live {
    async fn snapshots(&self, node: &OnTheNode, worker: &mut Option<Worker>) -> Facts {
        let mut facts = Facts::new();
        let ann = self.setup.ann().await;
        let told = |value: &str| json!({ "env": { "variable": "TCW_LIVE", "value": value } });
        let secret = json!({
            "scope": "user", "name": "live", "on_all_systems": true, "value": told("then"),
        });
        let secret = add(&ann, "/api/secrets", secret).await;
        let system = self.create(&ann).await;
        let boss = add_user(&self.setup.pool, "boss", true, &[]).await;
        let mut kept = Kept {
            live: self,
            node,
            admin: self.setup.client(boss).await,
            vmid: self.machine(system).await.vmid.unwrap(),
            // Until there is one.
            snapshot: SnapshotId(Uuid::nil()),
            ann,
            system,
        };
        kept.is_running().await;
        kept.types(TOLD, "told-then-").await;
        kept.types(&write_moment("then"), "wrote-42").await;
        kept.snapshot = kept.take().await;
        let kept = kept;
        let changed = kept.changed().await;
        self.says(&format!("changed by the snapshot: {changed:?}"));
        facts.push(("a snapshot changes no setting", changed.is_empty()));
        let has_generation = !["", "0"].contains(&&*kept.generation().await);
        facts.push(("the VM has a vmgenid", has_generation));

        let secret = format!("/api/secrets/{secret}");
        let now = Some(json!({ "name": "live", "value": told("now") }));
        let reply = kept.ann.send(Method::PUT, &secret, now).await;
        assert!(reply.status.is_success(), "{}", reply.text());
        kept.goes_back("now", async || {}).await;
        kept.types(TOLD, "told-now-").await;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.unwrap().as_secs();
        let clock =
            format!("[ $(($(date +%s)-{now})) -ge -5 ] && [ $(($(date +%s)-{now})) -lt 60 ]");
        kept.types(&format!("{clock} && echo time-$((40+2))"), "time-42")
            .await;
        self.says("the time and the secrets are those of now");

        self.gate.meddle(Meddle::LoseAnswer);
        kept.goes_back("answer", async || {}).await;
        let asked = self.gate.rollbacks().len();
        self.gate.meddle(Meddle::LoseAnswer);
        let is_asked = async || self.gate.rollbacks().len() > asked;
        kept.goes_back("killed", async || {
            self.until("Proxmox was asked", is_asked).await;
            worker.take().unwrap().kill().await;
            self.says("the service was killed");
            // Nobody waits for the lease of a fake.
            if self.timing.lease >= HOUR {
                expire_leases(&self.setup.pool).await;
            }
            *worker = Some(self.start_worker());
        })
        .await;

        kept.refusals().await;
        kept.backups().await;
        if node.by_hand.is_some() {
            let is_cut_off = kept.is_cut_off(None).await;
            if is_cut_off.is_none() {
                self.says("not shown: no rollback could be cut off in the middle");
            }
            if is_cut_off.is_some() {
                kept.unlock("unlock-to-go-back").await;
                kept.asks_to_go_back(kept.snapshot).await;
                let shown = kept.over().await;
                assert_eq!(shown["error"], Value::Null);
                // It was off by then, so it is started only when its owner wants that.
                assert_eq!(shown["state"], "stopped");
                kept.starts().await;
                kept.is_of_then().await;
                self.says("everything went back after it was cut off");
            }
            if is_cut_off.is_some() && kept.is_cut_off(is_cut_off).await.is_some() {
                let unlock = kept.unlock("unlock-to-delete");
                tokio::join!(self.delete(&kept.ann, system), unlock);
            } else {
                self.delete(&kept.ann, system).await;
            }
        } else {
            self.says("left out, as nobody is there for it: a rollback that is cut off");
            self.delete(&kept.ann, system).await;
        }
        kept.by_hand("look-whether-nothing-is-left").await;

        let all = self.gate.rollbacks();
        for one in &all {
            println!("a rollback: {one:?}");
        }
        // One whose lock nobody saw had it before the end.
        let ended = |one: &common::gate::Rollback| one.ended.as_ref().map(|(at, _)| *at);
        let locked = all.iter().filter_map(|one| one.locked.or(ended(one)));
        let is_quick = locked.max().is_some_and(|longest| longest < LOCKED_IN);
        facts.push(("a rollback has locked the VM within 30 s", is_quick));
        let refused = |one: &common::gate::Rollback| {
            let ended = one.ended.as_ref();
            one.stopped.is_none() && ended.is_some_and(|(_, how)| how.contains("busy"))
        };
        facts.push(("the storage is never busy", !all.iter().any(refused)));
        facts
    }

    fn start_worker(&self) -> Worker {
        let work = Arc::new(MachineWork(self.setup.state.clone()));
        Worker::start(&self.setup.pool, work, self.timing)
    }

    async fn run_snapshots(self, node: OnTheNode) -> Facts {
        let mut worker = Some(self.start_worker());
        let longest = match node.by_hand {
            Some(_) => LONGEST_BY_HAND,
            None => LONGEST,
        };
        let test = tokio::time::timeout(longest, self.snapshots(&node, &mut worker));
        let done = AssertUnwindSafe(test).catch_unwind().await;
        if let Some(worker) = worker {
            worker.kill().await;
        }
        let facts = self.finish(done).await;
        for (fact, is_so) in &facts {
            println!("{}: {fact}", if *is_so { "yes" } else { "NO" });
        }
        facts
    }
}

/// A package with an update, in the workspace and in the VM.
const ADD_UPDATE: &str = include_str!("common/live_update.sh");
/// Says which version of it is installed, and how often that was done, such as `2-1`.
const SAY: &str = "/var/lib/triple-c-live/say";
/// How often the systems to look at are looked for, so that nobody waits for that.
const OFTEN: Duration = Duration::from_secs(5);

/// How long after the last output of a terminal somebody still works.
const LATELY: Duration = Duration::from_secs(10);
/// How soon a window opens. Longer than [`LATELY`], as the test itself works before.
const WINDOW: TimeDelta = TimeDelta::seconds(25);

/// As root in the VM, from its workspace.
fn in_vm(command: &str) -> String {
    let docker = "sudo docker -H unix:///var/run/docker.sock";
    format!(
        "{docker} run --rm -i --privileged --pid=host --userns=host --network=none \
         --entrypoint nsenter \"$({docker} container inspect -f '{{{{.Image}}}}' workspace)\" \
         -t 1 -m -u -i -n -p -- {command}"
    )
}

fn add_update() -> String {
    let script = STANDARD.encode(ADD_UPDATE);
    let in_vm = in_vm("bash -s");
    format!(
        "echo {script} | base64 -d > /tmp/live.sh && sudo bash /tmp/live.sh && \
         {in_vm} < /tmp/live.sh && echo added-$((40+2))"
    )
}

/// Asks for [`InsideNow`]: `is-WORKSPACE-VM-BOOT-end42`.
fn what_is_there() -> String {
    let in_vm = in_vm(SAY);
    let boot = "$(cat /proc/sys/kernel/random/boot_id)";
    format!("echo is-$({SAY})-$({in_vm} < /dev/null)-{boot}-end$((40+2))")
}

/// What there is of that package in the workspace and in the VM, and which start of the VM
/// this is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InsideNow {
    versions: String,
    boot: Uuid,
}

/// Nothing was installed yet.
const OLD: &str = "1-0-1-0";
/// It was installed once in each, and not twice.
const NEW: &str = "2-1-2-1";

/// How far an update is before the fake goes on with it. A real one does not wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Installing,
    Restarting,
}

type GoOn = dyn Fn(Seen) + Send + Sync;

/// What the system is made for.
#[derive(Debug, Clone, Copy)]
enum About {
    Updates,
    Door,
}

/// The window for everybody begins so long from now, and lasts for two hours. There is none
/// before that.
async fn opens_in(db: &PgPool, time: TimeDelta) {
    let query = "INSERT INTO update_windows (id, days, starts, minutes, zone)
                 VALUES (gen_random_uuid(), 127,
                         ((clock_timestamp() + $1) AT TIME ZONE 'UTC')::time, 120, 'UTC')
                 ON CONFLICT ((true)) WHERE user_id IS NULL AND oidc_group IS NULL
                 DO UPDATE SET starts = excluded.starts";
    sqlx::query(query).bind(time).execute(db).await.unwrap();
}

/// The test of updates.
struct Updated<'a> {
    live: &'a mut Live,
    place: &'a Place,
    /// `None` only while it is killed.
    service: &'a mut Option<Service>,
    go_on: &'a GoOn,
    system: SystemId,
    vmid: Vmid,
    window: TimeDelta,
}

fn nobody_at_the_node() -> OnTheNode {
    OnTheNode {
        by_hand: None,
        before_a_cut: Box::new(|| {}),
        waits: Vec::new(),
    }
}

impl Updated<'_> {
    async fn ann(&self) -> Client {
        self.live.setup.ann().await
    }

    fn path(&self, rest: &str) -> String {
        format!("/api/systems/{}{rest}", self.system.0)
    }

    async fn asks(&self, path: &str) -> Value {
        let reply = self.ann().await.get(&self.path(path)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    async fn inside(&self) -> InsideNow {
        let ann = self.ann().await;
        let command = what_is_there();
        let said = self.live.work(&ann, self.system, &command, "-end42").await;
        let said = said.split("-end42").next().unwrap();
        let (_, said) = said.rsplit_once("is-").unwrap();
        let (versions, boot) = said.split_at_checked(8).unwrap_or_default();
        InsideNow {
            versions: versions.trim_end_matches('-').into(),
            boot: boot.parse().unwrap_or_else(|_| panic!("{said:?}")),
        }
    }

    /// Of a system that nobody has asked yet.
    async fn is_looked_at(&self) {
        let is_found = async || {
            let shown = self.asks("/updates").await;
            shown["is_up_to_date"] == false && shown["is_downloaded"] == true
        };
        self.live.until("the updates are found", is_found).await;
        let shown = self.asks("/updates").await;
        self.live.says(&format!(
            "waiting: {}, for security: {}, kept back: {}",
            shown["waiting"], shown["security"], shown["kept_back"]
        ));
        assert!(shown["waiting"].as_u64() >= Some(2), "{shown}");
        assert_eq!(shown["failure"], Value::Null);
        assert_eq!(self.asks("").await["state"], "running");
    }

    async fn kept(&self, snapshot: SnapshotId, node: &OnTheNode, what: impl AsyncFnOnce(Kept<'_>)) {
        what(Kept {
            live: self.live,
            node,
            ann: self.ann().await,
            admin: self.ann().await,
            system: self.system,
            vmid: self.vmid,
            snapshot,
        })
        .await
    }

    async fn presses_update(&self) {
        let (ann, path) = (self.ann().await, self.path("/update"));
        self.live.ask(&ann, Method::POST, &path, None).await;
        self.live.says("Ann presses \"Update now\"");
    }

    /// Until the page says one of `words`, or the system is away if that is enough.
    async fn until_step(&self, words: &[&str], or_away: bool) {
        let hub = &self.live.setup.state.hub;
        let is_there = async || {
            let shown = self.asks("/updates").await;
            let step = shown["job"]["step"].as_str();
            let step = step.unwrap_or_else(|| panic!("it was over before {words:?}: {shown}"));
            words.contains(&step) || or_away && !hub.is_connected(self.system)
        };
        self.live.until(&format!("it is {words:?}"), is_there).await;
    }

    /// It is over: what the page says then, and what is there. It was installed once, and the
    /// VM has started anew by itself, not by Proxmox.
    async fn is_updated(&self, before: &InsideNow, starts: usize, terminals: usize) {
        let (start, mut last) = (Instant::now(), String::new());
        let shown = loop {
            let shown = self.asks("/updates").await;
            let now = shown["job"].to_string();
            if now != last {
                self.live.says(&now);
                last = now;
            }
            if shown["job"].is_null() {
                break shown;
            }
            assert!(start.elapsed() < REBUILD, "it takes too long");
            sleep(self.live.timing.poll).await;
        };
        assert_eq!(shown["failure"], Value::Null);
        assert_eq!(shown["is_up_to_date"], true, "{shown}");
        assert_eq!(shown["needs_restart"], false, "{shown}");
        assert_eq!(shown["terminals_ended"], terminals);
        assert!(shown["updated_at"].is_string());
        let system = self.asks("").await;
        assert_eq!(
            (&system["state"], &system["error"]),
            (&json!("running"), &Value::Null)
        );
        self.live.is_up(&self.ann().await, self.system).await;
        let now = self.inside().await;
        assert_eq!(now.versions, NEW);
        assert_ne!(now.boot, before.boot, "it did not start anew");
        assert_eq!(self.live.gate.starts(), starts);
        self.live.says("it is updated, and has started anew");
    }

    async fn terminals(&self) -> usize {
        self.asks("/terminals").await.as_array().unwrap().len()
    }

    /// How a terminal that is open ends. Whoever reads it is no browser that shows it.
    async fn opens_terminal(&self) -> JoinHandle<Option<Message>> {
        let (ann, path) = (self.ann().await, self.path("/terminals"));
        let body = json!({ "kind": "bash", "name": "open" });
        let made = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let id = made.json()["id"].as_str().unwrap().to_owned();
        let path = format!("{path}/{id}/attach?cols=100&rows=30");
        let mut browser = self.live.setup.open(&ann, &path).await.unwrap();
        browser.types("sleep 7200\r").await;
        tokio::spawn(async move {
            let mut last = None;
            while let Some(Ok(message)) = browser.socket.next().await {
                let is_end = matches!(message, Message::Text(_) | Message::Close(_));
                last = if is_end { Some(message) } else { last };
            }
            last
        })
    }

    /// A terminal is open, and Ann presses "Stop" in the middle.
    async fn is_not_interrupted(&self) {
        let (before, starts) = (self.inside().await, self.live.gate.starts());
        assert_eq!(before.versions, OLD);
        let open = self.opens_terminal().await;
        let terminals = self.terminals().await;
        self.presses_update().await;
        self.until_step(&["installing"], false).await;
        let ann = self.ann().await;
        assert_eq!(self.asks("").await["state"], "updating");
        let stopped = ann.send(Method::POST, &self.path("/stop"), None).await;
        self.live
            .says(&format!("Ann presses \"Stop\": {}", stopped.text()));
        assert_eq!(stopped.status, StatusCode::CONFLICT);
        assert!(stopped.text().contains("this system is being updated"));
        let ended = tokio::time::timeout(PATIENCE, open).await;
        let ended = ended.expect("the terminal is still open").unwrap();
        self.live
            .says(&format!("the open terminal has ended: {ended:?}"));
        (self.go_on)(Seen::Installing);
        self.until_step(&["restarting", "checking"], true).await;
        (self.go_on)(Seen::Restarting);
        self.is_updated(&before, starts, terminals).await;
    }

    /// Nothing is to be done, so no terminal ends and nothing starts anew.
    async fn has_nothing_to_do(&self) {
        let before = self.inside().await;
        let open = self.opens_terminal().await;
        let terminals = self.terminals().await;
        self.presses_update().await;
        let is_over = async || self.asks("/updates").await["job"].is_null();
        self.live.until("there is nothing to do", is_over).await;
        let shown = self.asks("/updates").await;
        assert_eq!(shown["failure"], Value::Null);
        assert_eq!(shown["is_up_to_date"], true, "{shown}");
        assert_eq!(self.terminals().await, terminals);
        assert!(!open.is_finished(), "the open terminal has ended");
        assert_eq!(self.inside().await, before);
    }

    /// Kills the service, and starts another one in its place.
    async fn is_killed(&mut self, when: &str) {
        self.service.take().unwrap().kill().await;
        self.live.says(&format!("the service was killed {when}"));
        // Nobody has it any more, so nobody has to wait for its end.
        expire_leases(&self.live.setup.pool).await;
        *self.service = Some(self.live.start_service(self.place).await);
    }

    /// A window opens while Ann's program runs, and nothing of hers is touched.
    async fn is_put_off(&self) {
        let before = self.inside().await;
        assert_eq!(before.versions, OLD);
        let open = self.opens_terminal().await;
        let terminals = self.terminals().await;
        opens_in(&self.live.setup.pool, self.window).await;
        let is_put_off = async || {
            let shown = self.asks("/updates").await;
            shown["put_off"].is_object() && shown["job"].is_null()
        };
        self.live.until("it is put off", is_put_off).await;
        let shown = self.asks("/updates").await;
        self.live.says(&shown["put_off"].to_string());
        assert_eq!(shown["failure"], Value::Null);
        let because = json!(["A program runs in the terminal \"open\"."]);
        assert_eq!(shown["put_off"]["because"], because);
        assert_eq!(self.terminals().await, terminals);
        assert!(!open.is_finished(), "the open terminal has ended");
        assert_eq!(self.inside().await, before);

        let ann = self.ann().await;
        let path = self.path("/terminals");
        let there = self.asks("/terminals").await;
        let there = there.as_array().unwrap().iter();
        for one in there.filter(|one| one["name"] == "open") {
            let path = format!("{path}/{}", one["id"].as_str().unwrap());
            let ended = ann.send(Method::DELETE, &path, None).await;
            assert_eq!(ended.status, StatusCode::NO_CONTENT, "{}", ended.text());
        }
    }

    /// A window opens, and nobody works.
    async fn begins_by_itself(&self) {
        opens_in(&self.live.setup.pool, self.window).await;
        let has_begun = async || self.asks("/updates").await["job"].is_object();
        self.live.until("it begins by itself", has_begun).await;
    }

    /// The service is killed right after it has asked for the run, and once more while the VM
    /// starts anew.
    async fn is_updated_all_the_same(&mut self) {
        let (before, starts) = (self.inside().await, self.live.gate.starts());
        assert_eq!(before.versions, OLD);
        let terminals = self.terminals().await;
        self.begins_by_itself().await;
        let start = Instant::now();
        loop {
            let sent: Option<bool> = sqlx::query_scalar(
                "SELECT coalesce((data -> 'sent' ->> 'times')::int > 0, false) FROM jobs
                 WHERE system_id = $1 AND state = 'waiting'",
            )
            .bind(self.system)
            .fetch_optional(&self.live.setup.pool)
            .await
            .unwrap();
            if sent.expect("it was over before the run was sent") {
                break;
            }
            assert!(start.elapsed() < PATIENCE, "the run is not sent");
            sleep(Duration::from_millis(10)).await;
        }
        self.is_killed("right after the run was sent").await;
        // The VM may need a while to connect again, and does not wait with the rest.
        self.until_step(&["installing", "restarting"], false).await;
        (self.go_on)(Seen::Installing);
        // While it is away the page still says what was last heard of it.
        self.until_step(&["restarting"], true).await;
        self.is_killed("while the VM starts anew").await;
        (self.go_on)(Seen::Restarting);
        self.is_updated(&before, starts, terminals).await;
    }

    async fn is_kept(&self) -> SnapshotId {
        let node = nobody_at_the_node();
        let mut snapshot = SnapshotId(Uuid::nil());
        self.kept(snapshot, &node, async |kept| {
            snapshot = kept.take_as(json!({ "label": "Before an update" })).await;
        })
        .await;
        self.live.says("there is a snapshot");
        snapshot
    }

    async fn goes_back(&self, snapshot: SnapshotId) {
        self.kept(snapshot, &nobody_at_the_node(), async |kept| {
            kept.asks_to_go_back(snapshot).await;
            assert_eq!(kept.over().await["error"], Value::Null);
            kept.is_running().await;
            assert_eq!(kept.changed().await, [""; 0]);
            assert_eq!(kept.lock().await, None);
        })
        .await;
        assert_eq!(self.inside().await.versions, OLD);
        self.live.says("it is as it was before the update");
        // What was known of the other disk is forgotten.
        self.is_looked_at().await;
    }

    /// Nobody gets in, and that is said.
    async fn is_closed(&self) {
        let body = json!({ "kind": "bash", "name": "too early" });
        let path = self.path("/terminals");
        let refused = self.ann().await.send(Method::POST, &path, Some(body)).await;
        assert_eq!(
            refused.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{}",
            refused.text()
        );
        assert_eq!(refused.json()["code"], "shut", "{}", refused.text());
        self.live
            .says(&format!("Ann does not get in: {}", refused.text()));
    }

    /// It is being installed, and nobody gets in until that is over.
    async fn is_updated_behind_the_door(
        &self,
        before: &InsideNow,
        starts: usize,
        terminals: usize,
    ) {
        self.until_step(&["installing"], false).await;
        self.is_closed().await;
        (self.go_on)(Seen::Installing);
        self.until_step(&["restarting", "checking"], true).await;
        (self.go_on)(Seen::Restarting);
        self.is_updated(before, starts, terminals).await;
        assert_eq!(self.asks("").await["shut"], Value::Null);
    }

    /// Ann stops it and starts it, and the update comes before her.
    async fn is_updated_at_its_start(&self) {
        let db = &self.live.setup.pool;
        let (before, starts) = (self.inside().await, self.live.gate.starts());
        assert_eq!(before.versions, OLD);
        let set = "UPDATE update_windows SET at_start = $1";
        let on = sqlx::query(set).bind(true).execute(db).await.unwrap();
        assert_eq!(on.rows_affected(), 1);
        let ann = self.ann().await;
        self.live
            .ask(&ann, Method::POST, &self.path("/stop"), None)
            .await;
        let is_off = async || self.asks("").await["state"] == "stopped";
        self.live.until("it is off", is_off).await;
        self.live
            .ask(&ann, Method::POST, &self.path("/start"), None)
            .await;
        let has_begun = async || self.asks("/updates").await["job"].is_object();
        self.live
            .until("it is updated at its start", has_begun)
            .await;
        self.is_updated_behind_the_door(&before, starts + 1, 0)
            .await;
        sqlx::query(set).bind(false).execute(db).await.unwrap();
    }

    /// An admin declares an emergency while Ann works.
    async fn has_an_emergency(&self) {
        let db = &self.live.setup.pool;
        let (before, starts) = (self.inside().await, self.live.gate.starts());
        assert_eq!(before.versions, OLD);
        let open = self.opens_terminal().await;
        let terminals = self.terminals().await;
        let boss = add_user(db, "boss", true, &[]).await;
        let boss = self.live.setup.client(boss).await;
        let path = "/api/admin/emergencies";
        let body = json!({
            "reason": "A hole in the kernel", "systems": [self.system.0], "notice_minutes": 5,
        });
        let declared = boss.send(Method::POST, path, Some(body)).await;
        assert_eq!(declared.status, StatusCode::CREATED, "{}", declared.text());
        let ann = self.ann().await;
        let told = ann.get("/api/emergencies").await.json();
        assert_eq!(told[0]["has_begun"], false, "{told}");
        assert_eq!(told[0]["systems"][0]["state"], "waits", "{told}");
        self.live.says(&format!("Ann reads: {told}"));
        assert!(!open.is_finished(), "the open terminal has ended too early");

        let now = "UPDATE emergencies SET starts_at = clock_timestamp()";
        sqlx::query(now).execute(db).await.unwrap();
        let ended = tokio::time::timeout(PATIENCE, open).await;
        let ended = ended.expect("the terminal is still open").unwrap();
        self.live
            .says(&format!("the open terminal has ended: {ended:?}"));
        let Some(Message::Close(Some(close))) = ended else {
            panic!("it does not say why: {ended:?}");
        };
        assert_eq!(u16::from(close.code), 4423);
        let has_begun = async || self.asks("/updates").await["job"].is_object();
        self.live.until("its update begins", has_begun).await;
        self.is_updated_behind_the_door(&before, starts, terminals)
            .await;

        let is_over = async || boss.get(path).await.json()["open"] == json!([]);
        self.live.until("the emergency is over", is_over).await;
        assert_eq!(ann.get("/api/emergencies").await.json(), json!([]));
        let over = boss.get(path).await.json();
        assert_eq!(over["over"][0]["reason"], "A hole in the kernel", "{over}");
    }

    /// The test of the door, but for the creation and the end of the system.
    async fn goes_through_the_door(&self) {
        self.is_looked_at().await;
        let snapshot = self.is_kept().await;
        self.is_updated_at_its_start().await;
        self.goes_back(snapshot).await;
        self.has_an_emergency().await;
    }

    /// Everything but its creation and its end.
    async fn goes_through(&mut self) {
        self.is_looked_at().await;
        let snapshot = self.is_kept().await;
        self.is_not_interrupted().await;
        self.has_nothing_to_do().await;
        self.goes_back(snapshot).await;
        self.is_put_off().await;
        self.is_updated_all_the_same().await;
        assert_eq!(self.asks("/updates").await["put_off"], Value::Null);
    }
}

impl Live {
    async fn updates(
        &mut self,
        place: &Place,
        service: &mut Option<Service>,
        go_on: &GoOn,
        window: TimeDelta,
        about: About,
    ) {
        // None opens before it is meant to, whatever time it is.
        opens_in(&self.setup.pool, TimeDelta::hours(12)).await;
        // Nobody looks before there is something to find: the lists are read once a day.
        let often = self.setup.state.update_timing.every;
        self.setup.state.update_timing.every = LONGEST;
        *service = Some(self.start_service(place).await);
        let ann = self.setup.ann().await;
        let system = self.create(&ann).await;
        self.is_up(&ann, system).await;
        self.work(&ann, system, &add_update(), "added-42").await;
        self.says("there is an update");
        service.take().unwrap().kill().await;
        self.setup.state.update_timing.every = often;
        *service = Some(self.start_service(place).await);
        let is_back = async || self.setup.state.hub.is_connected(system);
        self.until("it is connected", is_back).await;

        let vmid = self.machine(system).await.vmid.unwrap();
        let mut updated = Updated {
            live: self,
            place,
            service,
            go_on,
            system,
            vmid,
            window,
        };
        match about {
            About::Updates => updated.goes_through().await,
            About::Door => updated.goes_through_the_door().await,
        }
        self.delete(&self.setup.ann().await, system).await;
    }

    async fn run_updates(mut self, window: TimeDelta, about: About, go_on: &GoOn) {
        let place = self.makes_room().await;
        let mut service = None;
        let test = self.updates(&place, &mut service, go_on, window, about);
        let test = tokio::time::timeout(LONGEST, test);
        let done = AssertUnwindSafe(test).catch_unwind().await;
        if let Some(service) = service {
            service.kill().await;
        }
        self.finish(done).await
    }
}

/// The whole of `~/.claude` that a copy may change, by path: what each thing is with its mode,
/// whose it is, and its checksum.
type Listing = BTreeMap<String, (String, String, String)>;

const LIST: &str = r#"
import hashlib, json, os, pwd, stat
os.chdir(os.path.expanduser("~/.claude"))
def tell(path):
    there = os.lstat(path)
    kind = "file" if stat.S_ISREG(there.st_mode) else "folder" if stat.S_ISDIR(there.st_mode) else "other"
    sum = ""
    if kind == "file":
        with open(path, "rb") as file:
            sum = hashlib.file_digest(file, "sha256").hexdigest()
    print(json.dumps([path, [f"{kind} {stat.S_IMODE(there.st_mode):o}", pwd.getpwuid(there.st_uid).pw_name, sum]]))
    if kind == "folder":
        for name in sorted(os.listdir(path)):
            tell(f"{path}/{name}")
for top in sorted(os.listdir(".")):
    if top in ("projects", "skills", "agents", "commands", "plans") or top.startswith("CLAUDE"):
        tell(top)
"#;

fn read_listing(text: &str) -> Listing {
    let one = |line| serde_json::from_str::<(String, _)>(line).unwrap();
    text.lines().map(one).collect()
}

/// What is in the VM before: notes for a folder that the project has notes for, too. Claude Code
/// was there once, as it takes the rights of others to some folders away when it starts.
const OWN_THINGS: &str = r"
cd ~/.claude && mkdir -p projects/-workspace/memory skills/dig
echo '- [Old](old.md)' > projects/-workspace/memory/MEMORY.md
echo 'From before.' > projects/-workspace/memory/old.md
printf -- '---\nname: dig\ndescription: Digs\n---\nDig.\n' > skills/dig/SKILL.md
cd /workspace && timeout 50 claude -p --no-session-persistence --resume none hello </dev/null >&2; true";
const INDEX: &str = "projects/-workspace/memory/MEMORY.md";

/// Notes what is needed most, until it is told that it is enough: the least memory that was free
/// in the VM, the most of the agent and of Python in MiB, and the most in `~/.claude`.
const WATCH: &str = r#"
least=999999999; agent=0; python=0; disk=0
for i in $(seq 3600); do
  [ -e /tmp/live-copy-enough ] && exit
  free=$(awk '/MemAvailable/{print $2}' /proc/meminfo); [ $free -lt $least ] && least=$free
  for one in /proc/[0-9]*; do
    name=$(cat $one/comm 2>/dev/null); size=$(awk '/VmRSS/{print $2}' $one/status 2>/dev/null)
    case $name in
      triple-c-agent) [ ${size:-0} -gt $agent ] && agent=$size;;
      python3*) [ ${size:-0} -gt $python ] && python=$size;;
    esac
  done
  now=$(du -sm ~/.claude 2>/dev/null | cut -f1); [ ${now:-0} -gt $disk ] && disk=$now
  echo "free memory at least $((least/1024)) MiB, agent at most $((agent/1024)) MiB, the program at most $((python/1024)) MiB, ~/.claude at most $disk MiB" > /tmp/live-copy-needs
  sleep 1
done"#;

const PROJECT: &str = include_str!("common/made_up_project.py");
/// How large the project is, in MiB.
const LARGE: u32 = 600;
/// The conversation of the project that Claude Code goes on with.
const CALLED: &str = "0000beef-1111-4111-8111-111111111111";
/// One that is nowhere.
const NOT_THERE: &str = "99999999-9999-4999-8999-999999999999";

/// A container here with a project, and the program that copies it.
struct Sender {
    project: Container,
    program: PathBuf,
}

impl Sender {
    fn new(program: PathBuf, megabytes: u32) -> Sender {
        let project = Container::start(IMAGE, "tcw-test-copy-project");
        let make = ["python3", "-", &megabytes.to_string()];
        project.exec("claude", &make, PROJECT.as_bytes());
        Sender { project, program }
    }

    /// Before anything is made.
    fn program() -> Result<PathBuf, String> {
        let program = std::env::var_os("TCW_LIVE_APP").ok_or("TCW_LIVE_APP is not set")?;
        let program = PathBuf::from(program);
        match program.is_file() {
            true => Ok(program),
            false => Err("TCW_LIVE_APP is no file".into()),
        }
    }
}

/// The desktop app without its window: `app/src-tauri/src/move_to_web/tests/live_copy.rs`.
struct TheApp {
    // Ended before its files go.
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    _files: tempfile::TempDir,
}

impl TheApp {
    async fn start(sender: &Sender) -> TheApp {
        let files = tempfile::tempdir().unwrap();
        let test = "move_to_web::tests::live_copy::the_app_for_the_live_test_of_a_copy";
        let mut child = tokio::process::Command::new(&sender.program)
            .args([test, "--exact", "--ignored", "--nocapture"])
            .env("TCW_LIVE_CONTAINER", &sender.project.0)
            .env("TMPDIR", files.path())
            .env("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("cannot run TCW_LIVE_APP");
        let mut app = TheApp {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            _files: files,
        };
        assert_eq!(app.next().await, "ready");
        app
    }

    async fn copy(&mut self, asked: &Value) {
        let line = format!("{asked}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
    }

    /// What it says next.
    async fn next(&mut self) -> Value {
        loop {
            let line = tokio::time::timeout(PATIENCE, self.output.next_line()).await;
            let line = line.expect("the app says nothing").unwrap();
            let line = line.expect("the app has ended");
            // What runs the tests writes before the first one.
            if let Some((_, said)) = line.split_once(">> ") {
                return serde_json::from_str(said).unwrap();
            }
        }
    }

    async fn end(self) {
        let TheApp {
            mut child, input, ..
        } = self;
        drop(input);
        let ended = tokio::time::timeout(STOP, child.wait()).await;
        assert!(ended.expect("the app does not end").unwrap().success());
    }
}

/// The most memory that this process has needed, in MiB, and from now on.
fn most_memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let most: u64 = line
        .unwrap()
        .trim()
        .trim_end_matches(" kB")
        .parse()
        .unwrap();
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    most / 1024
}

/// What a terminal shows, without colours, places and gaps.
fn letters(shown: &str) -> String {
    let mut letters = String::new();
    let mut rest = shown.chars().peekable();
    while let Some(one) = rest.next() {
        if one != '\x1b' {
            letters.extend((!one.is_whitespace() && !one.is_control()).then_some(one));
        } else if rest.next() == Some('[') {
            while rest.next().is_some_and(|one| !('@'..='~').contains(&one)) {}
        }
    }
    letters
}

/// The test of a copy.
struct Copied<'a> {
    live: &'a mut Live,
    place: &'a Place,
    /// `None` only while there is none.
    service: &'a mut Option<Service>,
    /// What the VM's connections go through.
    line: &'a Line,
    /// Where the app finds the service: it speaks without TLS only with this machine.
    to_app: Line,
    app: TheApp,
    system: SystemId,
    /// What the project has.
    source: Listing,
    /// What the VM had before.
    before: Listing,
    parts: Vec<(String, Duration)>,
    /// What the app has said, but for how far it is.
    said: Vec<Value>,
}

/// What happens while something is sent.
#[derive(Clone, Copy)]
enum Trouble {
    Line,
    Service,
    Vm,
}

const TROUBLES: [(u64, Trouble); 2] = [(1, Trouble::Line), (4, Trouble::Service)];

/// What a log takes of what the app says.
fn shortened(said: &Value) -> String {
    let said = said.to_string();
    match said.char_indices().nth(1500) {
        Some((end, _)) => format!("{}…", &said[..end]),
        None => said,
    }
}

impl Copied<'_> {
    fn path(&self, rest: &str) -> String {
        format!("/api/systems/{}{rest}", self.system.0)
    }

    async fn asks(&self, path: &str) -> Value {
        let ann = self.live.setup.ann().await;
        let reply = ann.get(&self.path(path)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    fn took(&mut self, what: &str, since: Instant) {
        let took = since.elapsed();
        self.live
            .says(&format!("{what}: {:.1} s", took.as_secs_f64()));
        self.parts.push((what.into(), took));
    }

    /// Nothing gets through for longer than the service waits.
    async fn the_line_breaks(&mut self) {
        let start = Instant::now();
        let (live, system) = (&*self.live, self.system);
        let is_connected = async || live.setup.state.hub.is_connected(system);
        self.line.cut();
        live.says("the line is cut");
        live.until("the service has noticed", async || !is_connected().await)
            .await;
        sleep(Duration::from_secs(5)).await;
        self.line.mend();
        live.until("it is connected again", is_connected).await;
        self.took("the line was cut", start);
    }

    async fn the_service_restarts(&mut self) {
        let start = Instant::now();
        let mut service = self.service.take().unwrap();
        let stopped = tokio::time::timeout(STOP, service.stop()).await;
        stopped.expect("the service does not stop");
        drop(service);
        self.live.says("the service has stopped");
        sleep(Duration::from_secs(3)).await;
        *self.service = Some(self.live.start_service(self.place).await);
        let (live, system) = (&*self.live, self.system);
        let is_back = async || live.setup.state.hub.is_connected(system);
        live.until("it is connected again", is_back).await;
        self.took("the service was away", start);
    }

    async fn the_vm_restarts(&mut self) {
        let start = Instant::now();
        let ann = self.live.setup.ann().await;
        self.live.restart(&ann, self.system).await;
        self.took("the VM was away", start);
    }

    /// Ann gets a code, and the app copies with it, `asked` what else it is told. Says what
    /// became of it, for the app. Each of `disturbed` happens once so many eighths have been sent.
    async fn copy(&mut self, which: &str, mut asked: Value, disturbed: &[(u64, Trouble)]) -> Value {
        let begin = Instant::now();
        let ann = self.live.setup.ann().await;
        let made = ann.send(Method::POST, &self.path("/moves"), None).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let code = common::moves::code_in(&made.json());
        asked["line"] = json!(format!("http://{}/move#{code}", self.to_app.address));
        self.app.copy(&asked).await;
        let mut left = disturbed;
        let (mut stage, mut since) = (String::from("looking and signing in"), 0.0);
        let mut stages = BTreeMap::<String, f64>::new();
        let mut waited_for = Vec::new();
        let outcome = loop {
            let said = self.app.next().await;
            if let Some(done) = said.get("done") {
                *stages.entry(stage).or_default() += done["at"].as_f64().unwrap() - since;
                break done.clone();
            }
            let Some(going) = said.get("going") else {
                self.live.says(&format!("the app: {}", shortened(&said)));
                self.said.push(said.clone());
                assert!(said.get("failed").is_none(), "the app has failed: {said}");
                continue;
            };
            let mut now = going["stage"].as_str().unwrap().to_owned();
            if let Some(why) = going["waits_for"].as_str() {
                now = format!("waiting for {why}");
                waited_for.push(why.to_owned());
            }
            if now != stage {
                let mib = going["done"].as_u64().unwrap() >> 20;
                self.live.says(&format!("the app: {now}, {mib} MiB"));
                // By its own clock: what it says is read later while something is disturbed.
                let at = said["at"].as_f64().unwrap();
                *stages
                    .entry(std::mem::replace(&mut stage, now))
                    .or_default() += at - since;
                since = at;
            }
            let (done, all) = (going["done"].as_u64(), going["all"].as_u64().unwrap());
            let is_past = |eighths| stage == "sending" && done > Some(all / 8 * eighths);
            if let Some(((eighths, trouble), rest)) = left.split_first() {
                if is_past(*eighths) {
                    left = rest;
                    match trouble {
                        Trouble::Line => self.the_line_breaks().await,
                        Trouble::Service => self.the_service_restarts().await,
                        Trouble::Vm => self.the_vm_restarts().await,
                    }
                }
            }
        };
        assert!(left.is_empty(), "it was over before all was disturbed");
        waited_for.dedup();
        self.live
            .says(&format!("the app waited for {waited_for:?}"));
        assert_eq!(waited_for.is_empty(), disturbed.is_empty());
        for (stage, took) in stages {
            let took = Duration::from_secs_f64(took);
            self.parts.push((format!("  of {which}, {stage}"), took));
        }
        self.took(which, begin);
        if let Some(most) = outcome["most_memory"].as_u64() {
            let most = most / 1024;
            self.live
                .says(&format!("the app needed at most {most} MiB"));
        }
        outcome
    }

    /// Runs it in the VM's workspace as its user, not in a terminal.
    async fn inside(&self, command: &str) -> String {
        let agent = self.live.setup.state.hub.agent(self.system);
        let agent = agent.unwrap_or_else(|_| panic!("the system is not connected"));
        let done = agent.exec(&in_workspace(command), MAX_OUTPUT).await;
        let done = done.unwrap();
        let error = String::from_utf8_lossy(&done.stderr);
        assert_eq!(done.exit_code, 0, "{error}");
        String::from_utf8(done.stdout).unwrap()
    }

    async fn listing(&self) -> Listing {
        read_listing(&self.listed(LIST).await)
    }

    /// What this program prints there, however much it is and however long it takes: one call
    /// may last a minute, and a disk with some GB is read for longer.
    async fn listed(&self, script: &str) -> String {
        let script = STANDARD.encode(script);
        let make = format!(
            "echo {script} | base64 -d > /tmp/live-copy-list.py && : > /tmp/live-copy-size"
        );
        self.inside(&make).await;
        let run = "python3 -I /tmp/live-copy-list.py > /tmp/live-copy-list && \
                   wc -c < /tmp/live-copy-list > /tmp/live-copy-size || \
                   echo failed > /tmp/live-copy-size";
        let agent = self.live.setup.state.hub.agent(self.system);
        let agent = agent.unwrap_or_else(|_| panic!("the system is not connected"));
        agent.exec_detached(&in_workspace(run)).await.unwrap();
        let start = Instant::now();
        let size: usize = loop {
            let size = self.inside("cat /tmp/live-copy-size").await;
            // Only a whole line is a number.
            if size.ends_with('\n') {
                break size.trim().parse().expect("the list was made");
            }
            assert!(start.elapsed() < PATIENCE, "too long until all is listed");
            sleep(Duration::from_millis(200)).await;
        };
        let mut text = String::new();
        // More than one answer can have.
        while text.len() < size {
            let from = text.len() + 1;
            let read = format!("tail -c +{from} /tmp/live-copy-list | head -c 48000");
            text += &self.inside(&read).await;
        }
        text
    }

    /// Every file of the project is in its place, and nothing else has changed.
    async fn is_all_there(&mut self, when: &str) {
        let start = Instant::now();
        let mut now = self.listing().await;
        let memory = "projects/-workspace/memory/";
        let beside: Vec<String> = now
            .iter()
            .filter(|(path, (kind, ..))| {
                path.starts_with(&format!("{memory}from-")) && kind.starts_with("folder")
            })
            .map(|(path, _)| path.clone())
            .collect();
        let [beside] = &beside[..] else {
            panic!("the notes are not in one place: {beside:?}");
        };
        let (mut files, mut bytes_differ) = (0, Vec::new());
        for (path, (kind, _, sum)) in &self.source {
            if kind.starts_with("folder") {
                continue;
            }
            // Only the notes come into a folder that has some.
            let place = match path.strip_prefix(memory) {
                Some(name) => format!("{beside}/{name}"),
                None => path.clone(),
            };
            let is_program = u32::from_str_radix(&kind["file ".len()..], 8).unwrap() & 0o100 != 0;
            let kind = if is_program { "file 700" } else { "file 600" };
            let expected = (kind.to_owned(), "claude".to_owned(), sum.clone());
            match now.remove(&place) {
                Some(there) if there == expected => files += 1,
                there => bytes_differ.push((place, there, expected)),
            }
        }
        let first = &bytes_differ[..bytes_differ.len().min(5)];
        let count = bytes_differ.len();
        assert!(
            first.is_empty(),
            "{count} are not as they should be: {first:#?}"
        );

        let own = |listing: &Listing| {
            let mut own = listing.clone();
            own.remove(INDEX);
            own
        };
        let before = own(&self.before);
        for (path, there) in &before {
            assert_eq!(now.remove(path).as_ref(), Some(there), "{path}");
        }
        now.remove(INDEX);
        // Folders on the way there, and the instructions, which the app has and not the project.
        let name = beside.rsplit('/').next().unwrap();
        let instructions = now.remove(&format!("CLAUDE.{name}.md"));
        assert_eq!(
            instructions.map(|(kind, owner, _)| (kind, owner)),
            Some(("file 600".into(), "claude".into()))
        );
        for (path, (kind, owner, _)) in &now {
            assert_eq!((&**kind, &**owner), ("folder 700", "claude"), "{path}");
        }
        let index = self.inside(&format!("cat ~/.claude/{INDEX}")).await;
        let lines: Vec<&str> = index.lines().collect();
        assert_eq!((lines.len(), lines[0]), (2, "- [Old](old.md)"));
        assert!(lines[1].contains(name), "{index}");
        self.took(&format!("{files} files are the same {when}"), start);
    }

    /// The newest copy, as the page is told of it.
    async fn newest(&self) -> Value {
        self.asks("/moves").await["moves"][0].clone()
    }

    /// "Show what came".
    async fn shown(&self) -> BTreeMap<String, usize> {
        let newest = self.newest().await;
        assert_eq!(newest["state"], "finished", "{newest}");
        assert_eq!(newest["failure"], Value::Null);
        let path = format!("/moves/{}/items", newest["id"].as_str().unwrap());
        let (mut from, mut kinds) = (0, BTreeMap::<String, usize>::new());
        loop {
            let page = self.asks(&format!("{path}?from={from}")).await;
            for item in page["items"].as_array().unwrap() {
                let is_there = item["status"] == "placed" || item["kind"] == "file";
                assert!(is_there, "{item}");
                *kinds
                    .entry(item["kind"].as_str().unwrap().into())
                    .or_default() += 1;
            }
            match page["next"].as_u64() {
                Some(next) => from = next,
                None => break,
            }
        }
        self.live.says(&format!("\"Show what came\": {kinds:?}"));
        kinds
    }

    /// All that Claude knew.
    fn known(&self) -> BTreeMap<String, usize> {
        let is_conversation = |path: &&String| {
            path.ends_with(".jsonl")
                && path.starts_with("projects/")
                && !path.contains("/subagents/")
        };
        let conversations = self.source.keys().filter(is_conversation).count();
        let expected = [
            ("agent", 1),
            ("command", 1),
            ("conversation", conversations),
            ("instructions", 1),
            ("memory", 2),
            ("plan", 1),
            ("skill", 1),
        ];
        BTreeMap::from(expected.map(|(kind, count)| (kind.to_owned(), count)))
    }

    async fn all_is_shown(&self) {
        assert_eq!(self.shown().await, self.known());
    }

    /// The service lists the conversation, and Claude Code finds it in a terminal, where it
    /// does not find another one.
    async fn claude_finds_it(&mut self) {
        let start = Instant::now();
        let listed = self.asks("/conversations").await;
        let listed = listed["conversations"].as_array().unwrap();
        let one = listed.iter().find(|one| one["id"] == CALLED);
        let one = one.unwrap_or_else(|| panic!("the conversation is not listed: {listed:?}"));
        assert_eq!(one["title"], "How do beans grow?");
        assert_eq!(one["folder"], "/workspace/beans and peas");
        assert_eq!(one["folder_is"], "gone");
        self.live.says("the conversation is listed");
        let ann = self.live.setup.ann().await;
        for (id, answer) in [(CALLED, "is-42-end42"), (NOT_THERE, "is-41-end42")] {
            // It writes nothing: the conversation stays as it came.
            let command = format!(
                "cd /workspace; said=$(timeout 50 claude -p --no-session-persistence --resume {id} \
                 hello </dev/null 2>&1); case $said in *'No conversation found'*) n=1;; '') n=0;; \
                 *) n=2;; esac; clear; echo \"$said\"; echo is-$((40+n))-end$((40+2))"
            );
            let shown = self.live.work(&ann, self.system, &command, "-end42").await;
            // After the command itself.
            let said = shown.rsplit("$((40+2))").next().unwrap_or_default();
            let said = letters(said);
            self.live.says(&format!("claude --resume {id}: {said}"));
            assert!(shown.contains(answer), "{shown:?}");
        }
        self.took("claude has looked for two conversations", start);
    }

    /// As the page does it: a terminal of Claude Code that goes on with the conversation.
    async fn a_terminal_goes_on_with_it(&self) {
        let ann = self.live.setup.ann().await;
        let path = self.path("/terminals");
        let body = json!({ "kind": "claude", "name": "beans", "conversation": CALLED });
        let made = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let id = made.json()["id"].as_str().unwrap().to_owned();
        let path = format!("{path}/{id}/attach?cols=100&rows=30");
        let mut browser = self.live.setup.open(&ann, &path).await.unwrap();
        let (mut shown, mut until) = (String::new(), Instant::now() + PATIENCE);
        let mut is_there = false;
        // Some time longer, in which it could still say that it has not found it.
        while let Ok(message) = tokio::time::timeout_at(until.into(), browser.socket.next()).await {
            match message {
                Some(Ok(Message::Binary(bytes))) => shown += &String::from_utf8_lossy(&bytes),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            }
            if !is_there && letters(&shown).contains("ClaudeCode") {
                is_there = true;
                until = Instant::now() + Duration::from_secs(20);
            }
        }
        let shown = letters(&shown);
        let last: Vec<char> = shown.chars().rev().take(300).collect();
        let last: String = last.into_iter().rev().collect();
        self.live
            .says(&format!("the terminal that goes on with it: …{last}"));
        assert!(is_there, "Claude Code did not start: {shown}");
        assert!(!shown.contains("Noconversationfound"), "{shown}");
    }

    async fn is_taken_back(&mut self) {
        let start = Instant::now();
        let id = self.newest().await["id"].as_str().unwrap().to_owned();
        let path = self.path(&format!("/moves/{id}/take-back"));
        let ann = self.live.setup.ann().await;
        self.live.ask(&ann, Method::POST, &path, None).await;
        let is_back = async || {
            let newest = self.newest().await;
            assert_eq!(newest["failure"], Value::Null, "{newest}");
            !newest["back"].is_null()
        };
        self.live.until("it is taken back", is_back).await;
        let back = self.newest().await["back"].clone();
        self.live.says(&format!("taken back: {back}"));
        assert_eq!(back["stayed"], 0, "{back}");
        self.took("it was taken back", start);
        let now = self.listing().await;
        let changed = now
            .iter()
            .filter(|(path, there)| self.before.get(*path) != Some(there));
        let changed: Vec<_> = changed.take(5).collect();
        assert!(changed.is_empty(), "it is not as before: {changed:#?}");
        assert_eq!(now.len(), self.before.len(), "something of before is gone");
        self.live.says("everything is as it was before");
    }

    /// How much of the disk is used on which the home folder is, in MiB.
    async fn used(&self) -> String {
        let used = "df -BM --output=used ~ | tail -1";
        self.inside(used).await.trim().to_owned()
    }

    async fn goes_through(&mut self) {
        most_memory();
        let watch = in_workspace(WATCH);
        let agent = self.live.setup.state.hub.agent(self.system);
        let agent = agent.unwrap_or_else(|_| panic!("the system is not connected"));
        agent.exec_detached(&watch).await.unwrap();
        let mut used = vec![("before", self.used().await)];

        let outcome = self.copy("the first copy", json!({}), &TROUBLES).await;
        self.is_well(&outcome["outcome"]);
        used.push(("after the first copy", self.used().await));
        let service = most_memory();
        let needs = "touch /tmp/live-copy-enough; cat /tmp/live-copy-needs";
        let needs = self.inside(needs).await;
        self.is_all_there("in the VM").await;
        self.all_is_shown().await;
        self.claude_finds_it().await;

        let start = Instant::now();
        let ann = self.live.setup.ann().await;
        self.live.restart(&ann, self.system).await;
        self.live.is_up(&ann, self.system).await;
        self.took("the VM was stopped and started", start);
        self.is_all_there("after that").await;
        self.all_is_shown().await;
        self.claude_finds_it().await;

        self.is_taken_back().await;
        used.push(("after taking it back", self.used().await));
        let outcome = self.copy("the second copy", json!({}), &[]).await;
        self.is_well(&outcome["outcome"]);
        self.is_all_there("in the VM once more").await;
        self.all_is_shown().await;
        self.a_terminal_goes_on_with_it().await;

        println!("how long it took:");
        for (what, took) in &self.parts {
            println!("{:>8.1} s  {what}", took.as_secs_f64());
        }
        println!(
            "the service, in one program with this test, needed at most {service} MiB of memory"
        );
        println!("the VM: {}", needs.trim());
        println!("the disk with its home folder has used: {used:?}");
    }

    /// What the app is told: all has come, and only what the VM can have already is beside that.
    fn is_well(&self, outcome: &Value) {
        self.live
            .says(&format!("placed, says the app: {}", outcome["placed"]));
        for none in ["kept", "failed", "stayed"] {
            assert_eq!(outcome[none], json!([]), "{none}");
        }
        let beside = outcome["beside"].as_array().unwrap().iter();
        let beside: Vec<_> = beside.map(|one| one["kind"].as_str().unwrap()).collect();
        assert_eq!(beside, ["memory", "instructions"]);
    }
}

fn in_workspace(command: &str) -> ExecSpec {
    ExecSpec {
        cmd: ["bash", "-c", command].map(str::to_owned).to_vec(),
        user: "claude".into(),
        working_dir: None,
        env: vec!["HOME=/home/claude".into()],
    }
}

impl Live {
    async fn copies(
        &mut self,
        place: &Place,
        service: &mut Option<Service>,
        line: &Line,
        sender: &Sender,
        megabytes: Option<u32>,
    ) {
        let list = ["python3", "-I", "-c", LIST];
        let source = sender.project.exec("claude", &list, b"");
        let source = read_listing(&String::from_utf8(source).unwrap());
        self.says(&format!(
            "the project has {} files and folders",
            source.len()
        ));
        *service = Some(self.start_service(place).await);
        let start = Instant::now();
        let ann = self.setup.ann().await;
        let system = self.create(&ann).await;
        self.is_up(&ann, system).await;
        let mut copied = Copied {
            to_app: Line::new(Ipv4Addr::LOCALHOST.into(), place.address).await,
            app: TheApp::start(sender).await,
            live: self,
            place,
            service,
            line,
            system,
            source,
            before: Listing::new(),
            parts: Vec::new(),
            said: Vec::new(),
        };
        copied.took("the system was created", start);
        copied.inside(OWN_THINGS).await;
        copied.before = copied.listing().await;
        match megabytes {
            Some(megabytes) => copied.brings_files(sender, megabytes).await,
            None => copied.goes_through().await,
        }
        let Copied { app, .. } = copied;
        app.end().await;
        self.delete(&self.setup.ann().await, system).await;
    }

    /// `line` leads the VM's connections to the service.
    /// With files of the project too, so many MiB, if that is given.
    async fn run_copies(mut self, line: Line, sender: Sender, megabytes: Option<u32>) {
        if megabytes.is_some() {
            self.setup.state.copies_files = true;
            self.takes_a_large_disk().await;
        }
        let place = self.makes_room().await;
        let mut service = None;
        let test = self.copies(&place, &mut service, &line, &sender, megabytes);
        let test = tokio::time::timeout(LONGEST, test);
        let done = AssertUnwindSafe(test).catch_unwind().await;
        if let Some(service) = service {
            service.kill().await;
        }
        drop(sender);
        self.finish(done).await
    }
}

/// What is so and what is not.
type Facts = Vec<(&'static str, bool)>;

/// Removes the VMs that the gate knows of, through the gate.
struct Cleaner {
    gate: Gate,
    proxmox: Proxmox,
    poll: Duration,
    /// How long to wait for the end of a backup.
    of_backup: Duration,
}

/// No token can unlock a VM. These locks stay if their task was cut off, and others belong to
/// somebody who is at work.
fn locked(lock: &str) -> String {
    let what = match lock {
        "rollback" | "snapshot" | "snapshot-delete" => "run `qm unlock` on the node",
        "backup" => "wait until the backup is over",
        _ => "look in Proxmox who has locked it",
    };
    format!("it is locked (`{lock}`): {what}, and clean up again")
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
            of_backup: BACKUP,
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
        let (start, mut lock, mut looks) = (Instant::now(), None::<String>, 0);
        loop {
            sleep(self.poll).await;
            let patience = match lock.as_deref() {
                Some("backup") => self.of_backup,
                _ => PATIENCE,
            };
            if start.elapsed() > patience {
                let lock = lock.as_deref().map(locked);
                return Err(lock.unwrap_or_else(|| "it takes too long".into()));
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
            lock = config.lock.clone();
            if let Some(lock) = &lock {
                // No task runs, so one whose task has begun here was left.
                if ["snapshot", "snapshot-delete", "rollback"].contains(&&**lock) {
                    looks += 1;
                }
                if looks >= 10 {
                    return Err(locked(lock));
                }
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

/// The command for it. What it says at the end is not what was typed.
fn write_files() -> String {
    format!("seq {WORKSPACE} > /workspace/data; seq {HOME} > ~/data; echo is-$((40+2))")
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

/// The service, with the real Proxmox that the variables name, and what the VMs
/// reach it through. `None` if there is none.
async fn with_the_real_one() -> Option<(Live, Proxy)> {
    with_the_real_one_behind(async |service| service).await
}

/// The same, and the VMs' connections go to what `front` makes of the service's address.
async fn with_the_real_one_behind(
    front: impl AsyncFnOnce(SocketAddr) -> SocketAddr,
) -> Option<(Live, Proxy)> {
    if std::env::var_os("TCW_LIVE_PROXMOX").is_none() {
        println!("skipped: TCW_LIVE_PROXMOX is not set");
        return None;
    }
    let given = Given::from_vars(|name| std::env::var(name).ok());
    let given = given.unwrap_or_else(|why| panic!("refused: {why}"));
    let setup = Setup::empty_at(own_address(), |state| {
        state.machine_timing = MachineTiming::default();
    })
    .await;
    let proxy = Proxy::start(given.address, front(setup.address).await);
    let mut platform = given.platform;
    let url = format!("wss://{}:{}/connect", given.address, proxy.port);
    platform["connect_url"] = json!(url);
    platform["connect_ca"] = json!(proxy.ca);
    let to_here = json!([{ "net": format!("{}/32", given.address), "port": proxy.port }]);
    platform["network"]["allowed"] = to_here;
    let access = given.access;
    let gate = Gate::open(access.rules, access.behind, access.journal).await;
    let live = Live::new(setup, gate, platform, JobTiming::default()).await;
    Some((live, proxy))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_vm_from_nothing() {
    let Some((live, _proxy)) = with_the_real_one().await else {
        return;
    };
    let facts = live.run(false).await;
    let wrong: Vec<_> = facts.iter().filter(|(_, is_so)| !is_so).collect();
    assert!(wrong.is_empty(), "the plan is wrong about: {wrong:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_system_from_first_to_last() {
    // Before anything is made.
    let shots = std::env::var_os("TCW_LIVE_SCREENSHOTS").map(PathBuf::from);
    let shots = shots.map(|shots| empty("TCW_LIVE_SCREENSHOTS", &shots));
    let shots = shots.map(|shots| shots.unwrap_or_else(|why| panic!("refused: {why}")));
    page::check().unwrap_or_else(|why| panic!("refused: {why}"));
    let Some((live, _proxy)) = with_the_real_one().await else {
        return;
    };
    let hands = Hands {
        longest: LONGEST,
        shots,
        patience: PATIENCE,
        inside: None,
        before: Box::new(|_, _| {}),
    };
    live.run_page(hands).await;
}

/// The directory for the pictures, in which there must be none of another run.
fn empty(name: &str, directory: &Path) -> Result<PathBuf, String> {
    let directory = directory.canonicalize();
    let directory = directory.map_err(|_| format!("{name} is no directory"))?;
    match std::fs::read_dir(&directory).map(|mut files| files.next().is_none()) {
        Ok(true) => Ok(directory),
        _ => Err(format!("{name} is no empty directory")),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_snapshot_from_first_to_last() {
    // Before anything is made.
    let by_hand = std::env::var_os("TCW_LIVE_BY_HAND").map(PathBuf::from);
    let by_hand = by_hand.map(|by_hand| empty("TCW_LIVE_BY_HAND", &by_hand));
    let by_hand = by_hand.map(|by_hand| by_hand.unwrap_or_else(|why| panic!("refused: {why}")));
    let Some((live, _proxy)) = with_the_real_one().await else {
        return;
    };
    let node = OnTheNode {
        by_hand,
        before_a_cut: Box::new(|| {}),
        waits: CUTS.to_vec(),
    };
    let facts = live.run_snapshots(node).await;
    let wrong: Vec<_> = facts.iter().filter(|(_, is_so)| !is_so).collect();
    assert!(wrong.is_empty(), "the plan is wrong about: {wrong:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn an_update_from_first_to_last() {
    let Some((mut live, _proxy)) = with_the_real_one().await else {
        return;
    };
    live.setup.state.update_timing.every = OFTEN;
    live.setup.state.update_timing.lately = LATELY;
    live.run_updates(WINDOW, About::Updates, &|_| {}).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_door_from_first_to_last() {
    let Some((mut live, _proxy)) = with_the_real_one().await else {
        return;
    };
    live.setup.state.update_timing.every = OFTEN;
    live.setup.state.update_timing.lately = LATELY;
    live.run_updates(WINDOW, About::Door, &|_| {}).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_copy_from_first_to_last() {
    if std::env::var_os("TCW_LIVE_PROXMOX").is_none() {
        println!("skipped: TCW_LIVE_PROXMOX is not set");
        return;
    }
    // Before anything is made at Proxmox.
    let program = Sender::program().unwrap_or_else(|why| panic!("refused: {why}"));
    copy_for_real(Sender::new(program, LARGE), None).await;
}

/// `megabytes` of files of the project, if they are to be copied.
async fn copy_for_real(sender: Sender, megabytes: Option<u32>) {
    let mut line = None;
    let front = async |service: SocketAddr| {
        let new = Line::new(service.ip(), service).await;
        line.insert(new).address
    };
    let Some((live, _proxy)) = with_the_real_one_behind(front).await else {
        return;
    };
    live.run_copies(line.unwrap(), sender, megabytes).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes VMs on a real Proxmox: see the top of this file"]
async fn a_copy_with_files_from_first_to_last() {
    if std::env::var_os("TCW_LIVE_PROXMOX").is_none() {
        println!("skipped: TCW_LIVE_PROXMOX is not set");
        return;
    }
    // Before anything is made at Proxmox.
    let program = Sender::program().unwrap_or_else(|why| panic!("refused: {why}"));
    let sender = Sender::with_files(program, copy_files::LARGE);
    copy_for_real(sender, Some(copy_files::LARGE)).await;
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
    // The first clone has to run still when it is asked for, and the gate writes
    // to the disk before it passes on the answer.
    fake.next_task_waits_for("source=active");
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

/// The shells of the fake for the test of snapshots: what they write is on the VM's disks, so
/// that it goes back with them.
async fn act_as_shells_with_disks(fake: FakeProxmox, terminals: Terminals) {
    const MOMENTS: [&str; 6] = ["then", "now", "answer", "killed", "backup", "cut"];
    let mut done = HashMap::<Uuid, usize>::new();
    let read = |slot: &str| -> Vec<String> {
        let volume = fake.volume(FIRST, slot);
        let bytes = volume.and_then(|volume| fake.read(&volume));
        let text = String::from_utf8(bytes.unwrap_or_default()).unwrap();
        // What the disk had before is no moment.
        let all = text.split_whitespace().filter(|one| MOMENTS.contains(one));
        all.map(str::to_owned).collect()
    };
    loop {
        sleep(Duration::from_millis(5)).await;
        let sessions: Vec<_> = {
            let tmux = terminals.tmux();
            let each = tmux.sessions.iter().map(|(id, session)| {
                let id: Uuid = id.parse().unwrap();
                let told = session
                    .env
                    .iter()
                    .find_map(|one| one.strip_prefix("TCW_LIVE="));
                let typed = String::from_utf8(session.typed.clone()).unwrap();
                (id, told.unwrap_or_default().to_owned(), typed)
            });
            each.collect()
        };
        for (id, told, typed) in sessions {
            let done = done.entry(id).or_default();
            while let Some(end) = typed[*done..].find('\r') {
                let command = typed[*done..*done + end].to_owned();
                *done += end + 1;
                let written = MOMENTS.iter().find(|m| command == write_moment(m));
                let answer = if let Some(moment) = written {
                    for slot in ["scsi0", "scsi1"] {
                        let mut all = read(slot);
                        all.retain(|one| one != moment);
                        all.push((*moment).into());
                        let volume = fake.volume(FIRST, slot).unwrap();
                        fake.write(&volume, all.join(" ").as_bytes());
                    }
                    "wrote-42".into()
                } else if command == MOMENT {
                    let (os, data) = (read("scsi0"), read("scsi1"));
                    let last = |all: &[String]| all.last().cloned().unwrap_or_default();
                    let (of_os, of_data) = (last(&os), last(&data));
                    format!("is-{of_data}{of_data}{of_os}-{}-{}-", data.len(), os.len())
                } else if command == TOLD {
                    format!("told-{told}-")
                } else if command.ends_with("echo time-$((40+2))") {
                    "time-42".into()
                } else {
                    format!("not known: {command}")
                };
                terminals.show(id, format!("\r\n{answer}\r\n$ "));
            }
        }
    }
}

async fn asked_to_go_back(pool: &PgPool) -> i64 {
    let jobs = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'restore'");
    jobs.fetch_one(pool).await.unwrap()
}

/// Does on the fake what the test wants done by hand, and says what that was.
async fn act_as_root(
    fake: FakeProxmox,
    pool: PgPool,
    to: PathBuf,
    seen: Arc<Mutex<Vec<String>>>,
    unlocks: bool,
) {
    loop {
        sleep(Duration::from_millis(5)).await;
        let files = std::fs::read_dir(&to)
            .unwrap()
            .map(|file| file.unwrap().path());
        for file in files.filter(|file| file.extension().is_some_and(|end| end == "sh")) {
            let name = file.file_stem().unwrap().to_str().unwrap().to_owned();
            if seen.lock().unwrap().contains(&name) {
                continue;
            }
            let command = std::fs::read_to_string(&file).unwrap();
            assert!(command.contains(&format!("vmid={FIRST} ")), "{command}");
            match &*name {
                "hidden-snapshot" => fake.hide_snapshot(FIRST, "by-hand"),
                "no-hidden-snapshot" => fake.remove_hidden_snapshot(FIRST, "by-hand"),
                "backup-of-one-that-is-off" => {
                    let end = fake.back_up(FIRST);
                    // Until somebody wants to go back.
                    let before = asked_to_go_back(&pool).await;
                    let pool = pool.clone();
                    tokio::spawn(async move {
                        while asked_to_go_back(&pool).await == before {
                            sleep(Duration::from_millis(5)).await;
                        }
                        sleep(Duration::from_millis(300)).await;
                        end();
                    });
                }
                "backup-once-it-is-off" => fake.on_first(
                    |call| call.contains("/rollback"),
                    |fake, _| {
                        let end = fake.back_up(FIRST);
                        tokio::spawn(async move {
                            sleep(Duration::from_millis(500)).await;
                            end();
                        });
                    },
                ),
                "unlock-to-go-back" | "unlock-to-delete" if !unlocks => {}
                "unlock-to-go-back" | "unlock-to-delete" => fake.unlock(FIRST),
                "look-whether-nothing-is-left" => {
                    assert_eq!(fake.volume(FIRST, "scsi0"), None);
                }
                _ => panic!("nobody knows how to do {name}"),
            }
            seen.lock().unwrap().push(name);
            std::fs::write(file.with_extension("done"), "").unwrap();
        }
    }
}

/// Who is at the node of the fake.
#[derive(Clone, Copy, PartialEq)]
enum There {
    Nobody,
    Somebody,
    /// Who says that the VM is unlocked, and it is not.
    Careless,
    /// And its storage goes back before anybody can stop it.
    SomebodyWhoseStorageIsQuick,
}

/// Whether the test of snapshots did all with the fake.
async fn snapshots_with_the_fake(there: There) {
    let has_somebody = there != There::Nobody;
    let is_quick = there == There::SomebodyWhoseStorageIsQuick;
    let (fake, gate, platform, from) = behind_a_gate().await;
    fake.grant(&format!("/pool/{POOL}"), "VM.Snapshot");
    let setup = Setup::empty(|state| {
        state.machine_timing = patient();
        // It does in seconds what otherwise takes minutes.
        state.activity_limit = Arc::new(ActivityLimit::with_changes(1000));
    })
    .await;
    run_vms(&fake, &setup);
    let directory = tempfile::tempdir().unwrap();
    let to = directory.path().to_owned();
    let seen = Arc::<Mutex<Vec<String>>>::default();
    let shells = act_as_shells_with_disks(fake.clone(), setup.fake.clone());
    let root = act_as_root(
        fake.clone(),
        setup.pool.clone(),
        to.clone(),
        seen.clone(),
        there != There::Careless,
    );
    let helpers = [tokio::spawn(shells), tokio::spawn(root)];
    let of_node = fake.clone();
    let tries = AtomicUsize::new(0);
    let node = OnTheNode {
        by_hand: has_somebody.then_some(to),
        before_a_cut: Box::new(move || {
            match (is_quick, tries.fetch_add(1, Ordering::Relaxed)) {
                (true, _) => of_node.stops_come_too_late(),
                // It is stopped before it has locked the VM.
                (false, 0) => of_node.fail_next_task(0, "received interrupt"),
                (false, _) => of_node.next_task_waits_to_be_stopped(),
            }
        }),
        // Not all of them: a system may connect only ten times in a minute.
        waits: CUTS[..3].to_vec(),
    };
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let facts = live.run_snapshots(node).await;
    for helper in &helpers {
        // One that has failed says so itself.
        assert!(!helper.is_finished());
        helper.abort();
    }
    let wrong: Vec<_> = facts.iter().filter(|(_, is_so)| !is_so).collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    assert_eq!(facts.len(), 4);
    let all = by_hand::ALL.iter().map(|(name, _)| (*name).to_owned());
    let all = all.filter(|name| has_somebody && !(is_quick && name.starts_with("unlock")));
    assert_eq!(*seen.lock().unwrap(), all.collect::<Vec<_>>());
    let rollbacks = gate.rollbacks();
    let stopped = |one: &&common::gate::Rollback| {
        let ended = one.ended.as_ref();
        ended.is_some_and(|(_, how)| how == "received interrupt")
    };
    let stopped = rollbacks.iter().filter(stopped).count();
    assert_eq!(stopped, if there == There::Somebody { 3 } else { 0 });
    assert_eq!(vmids(&gate), [FIRST]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(gate.refused(), [""; 0]);
    assert_eq!(fake.guests(), [TEMPLATE]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_of_snapshots_works_with_the_fake() {
    snapshots_with_the_fake(There::Somebody).await;
}

/// That it was not shown is no failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_of_snapshots_works_with_a_storage_that_is_too_quick() {
    snapshots_with_the_fake(There::SomebodyWhoseStorageIsQuick).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whether_the_vm_was_unlocked_is_looked_at() {
    let test = AssertUnwindSafe(snapshots_with_the_fake(There::Careless));
    let failed = test.catch_unwind().await.unwrap_err();
    let said = failed.downcast::<String>().unwrap();
    assert!(said.contains("it is not unlocked"), "{said}");
}

/// A backup is somebody's work, and is over some time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_clean_up_waits_for_a_backup() {
    let (fake, gate, platform, from) = behind_a_gate().await;
    let setup = Setup::empty(|state| state.machine_timing = patient()).await;
    run_vms(&fake, &setup);
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let ann = live.setup.ann().await;
    let worker = live.start_worker();
    live.create(&ann).await;
    worker.kill().await;
    let end = fake.back_up(FIRST);

    let mut cleaner = Cleaner::new(gate, Duration::from_millis(1));
    cleaner.of_backup = Duration::from_secs(2);
    let left = cleaner.clean_up().await;
    assert_eq!(left.len(), 1);
    assert!(left[0].contains(&locked("backup")), "{left:?}");
    assert!(!left[0].contains("unlock"), "{left:?}");

    cleaner.of_backup = BACKUP;
    let ends = async {
        sleep(Duration::from_secs(1)).await;
        assert_eq!(fake.guests(), [FIRST, TEMPLATE]);
        end();
    };
    let (left, ()) = tokio::join!(cleaner.clean_up(), ends);
    assert_eq!(left, [""; 0]);
    assert_eq!(noted(&from).len(), 0);
    live.setup.finish().await;
}

/// Nobody unlocks the VM, and no token can. That is said at once, and the VM stays noted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_vm_that_stays_locked_is_named() {
    let (fake, gate, platform, from) = behind_a_gate().await;
    fake.grant(&format!("/pool/{POOL}"), "VM.Snapshot");
    let setup = Setup::empty(|state| state.machine_timing = patient()).await;
    run_vms(&fake, &setup);
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let ann = live.setup.ann().await;
    let worker = live.start_worker();
    live.create(&ann).await;
    worker.kill().await;
    fake.set(FIRST, "lock", "rollback");
    let failed = AssertUnwindSafe(live.finish(Ok(Ok(()))))
        .catch_unwind()
        .await;
    let said = failed.unwrap_err().downcast::<String>().unwrap();
    assert!(said.contains(&locked("rollback")), "{said}");
    assert!(said.contains("qm unlock"), "{said}");
    assert_eq!(noted(&from).len(), 1);
    assert_eq!(fake.guests(), [FIRST, TEMPLATE]);

    fake.unlock(FIRST);
    let cleaner = Cleaner::new(gate, Duration::from_millis(1));
    assert_eq!(cleaner.clean_up().await, [""; 0]);
    assert_eq!(noted(&from).len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_of_snapshots_works_without_somebody_at_the_node() {
    snapshots_with_the_fake(There::Nobody).await;
}

/// The shells of the fake for the test of updates, and what goes back with the disk.
async fn act_as_shells_with_updates(fake: FakeProxmox, terminals: Terminals) {
    let mut done = HashMap::<Uuid, usize>::new();
    let (mut started, mut ended) = (0, 0);
    loop {
        sleep(Duration::from_millis(5)).await;
        let mut tmux = terminals.tmux();
        // No terminal outlives its machine.
        let ends = |call: &&String| call.contains("/status/stop") || call.contains("/shutdown");
        let ends = fake.calls().iter().filter(ends).count();
        if ends > ended {
            ended = ends;
            tmux.sessions.clear();
        }
        // It is off then, and its disk is as it was before the update.
        let rollbacks = fake.calls();
        let rollbacks = rollbacks.iter().filter(|call| call.contains("/rollback"));
        let rollbacks = rollbacks.count();
        if rollbacks > started {
            started = rollbacks;
            (tmux.kit.run, tmux.kit.installed) = (None, 0);
            has_an_update(&mut tmux.kit);
        }
        let boot = tmux.kit.boot;
        let versions = match tmux.kit.installed {
            0 => OLD.to_owned(),
            // One that is installed twice says so.
            count => format!("2-{count}-2-{count}"),
        };
        let mut answers = Vec::new();
        for (id, session) in &mut tmux.sessions {
            let id: Uuid = id.parse().unwrap();
            let typed = String::from_utf8(session.typed.clone()).unwrap();
            let done = done.entry(id).or_default();
            while let Some(end) = typed[*done..].find('\r') {
                let command = &typed[*done..*done + end];
                *done += end + 1;
                let answer = match command {
                    "sleep 7200" => {
                        session.front = "other";
                        continue;
                    }
                    command if command == add_update() => "added-42".into(),
                    command if command == what_is_there() => {
                        format!("is-{versions}-{boot}-end42")
                    }
                    command => format!("not known: {command}"),
                };
                answers.push((id, answer));
            }
        }
        drop(tmux);
        for (id, answer) in answers {
            terminals.show(id, format!("\r\n{answer}\r\n$ "));
        }
    }
}

/// One in the VM and one in the workspace, which the kit has downloaded already.
fn has_an_update(kit: &mut Kit) {
    kit.waits(1);
    kit.facts["workspace"]["waiting"] = 1.into();
    kit.prepared_at = Some(chrono::Utc::now().timestamp());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_of_updates_works_with_the_fake() {
    updates_with_the_fake(About::Updates).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_of_the_door_works_with_the_fake() {
    updates_with_the_fake(About::Door).await;
}

async fn updates_with_the_fake(about: About) {
    let (fake, gate, platform, from) = behind_a_gate().await;
    fake.grant(&format!("/pool/{POOL}"), "VM.Snapshot");
    let setup = Setup::empty(|state| {
        state.machine_timing = patient();
        state.update_timing = common::updates::quick();
        // It does in seconds what otherwise takes minutes.
        state.activity_limit = Arc::new(ActivityLimit::with_changes(1000));
    })
    .await;
    run_vms(&fake, &setup);
    let terminals = setup.fake.clone();
    {
        let mut tmux = terminals.tmux();
        has_an_update(&mut tmux.kit);
        tmux.kit.scripts = [vec![Stage::Installing], vec![Stage::Installing]].into();
    }
    let shells = tokio::spawn(act_as_shells_with_updates(fake.clone(), terminals.clone()));
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let kits = terminals.clone();
    live.run_updates(TimeDelta::seconds(3), about, &move |seen| {
        let mut tmux = kits.tmux();
        let (_, _, script) = tmux.kit.run.as_mut().expect("there is no run");
        script.push_back(match seen {
            Seen::Installing => Stage::Restarting,
            Seen::Restarting => Stage::Ended("ok", Some(0)),
        });
    })
    .await;
    // One that has failed says so itself.
    assert!(!shells.is_finished());
    shells.abort();
    assert_eq!(terminals.tmux().kit.runs.len(), 2);
    assert_eq!(gate.rollbacks().len(), 1);
    assert_eq!(vmids(&gate), [FIRST]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(gate.refused(), [""; 0]);
    assert_eq!(fake.guests(), [TEMPLATE]);
}

/// What the shells of the fake are like. It has no VM's programs: it knows the
/// commands of the test through the page, and keeps on the VM's data disk what
/// they leave, so that it is gone with that disk.
/// The test of a copy with a container in the place of the VM: the real agent, and all that is
/// in the workspace image. How the test ended.
async fn copies_with_the_fake(program: PathBuf, megabytes: u32) -> std::thread::Result<()> {
    with_the_fake(Sender::new(program, megabytes), None).await
}

async fn with_the_fake(sender: Sender, files: Option<u32>) -> std::thread::Result<()> {
    let (fake, gate, platform, from) = behind_a_gate().await;
    let setup = Setup::empty(|state| state.machine_timing = patient()).await;
    let line = Line::new(setup.address.ip(), setup.address).await;
    let vm = Container::start(IMAGE, "tcw-test-copy-vm");
    let (name, service) = ((*vm).clone(), line.address);
    let starts = Arc::new(AtomicUsize::new(0));
    let of_vm = starts.clone();
    fake.on_start(move |started| {
        let (name, is_first) = (name.clone(), of_vm.fetch_add(1, Ordering::Relaxed) == 0);
        async move {
            if !is_first {
                name.restart();
            }
            name.start_agent().await;
            let agent = agent_in(name.0);
            run_vm(started, service, agent, Arc::default()).await;
        }
    });
    let project = (*sender.project).clone();
    let live = Live::new(setup, gate.clone(), platform, quick()).await;
    let ended = AssertUnwindSafe(live.run_copies(line, sender, files));
    let ended = ended.catch_unwind().await;
    // Whatever became of it.
    assert_eq!(vmids(&gate), [FIRST]);
    assert_eq!(noted(&from), [Value::Null; 0]);
    assert_eq!(gate.refused(), [""; 0]);
    assert_eq!(fake.guests(), [TEMPLATE]);
    let is_gone = async || !project.is_there();
    let gone = async {
        while !is_gone().await {
            sleep(Duration::from_millis(200)).await;
        }
    };
    common::machine::soon(gone).await;
    if ended.is_ok() {
        assert_eq!(starts.load(Ordering::Relaxed), 2);
    }
    ended
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker, the workspace image and TCW_LIVE_APP: see the top of this file"]
async fn the_test_of_a_copy_works_with_the_fake() {
    if std::env::var_os("TCW_LIVE_APP").is_none() {
        println!("skipped: TCW_LIVE_APP is not set");
        return;
    }
    let program = Sender::program().unwrap_or_else(|why| panic!("{why}"));
    if let Err(failed) = copies_with_the_fake(program, LARGE).await {
        std::panic::resume_unwind(failed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker, the workspace image and TCW_LIVE_APP: see the top of this file"]
async fn the_test_of_a_copy_with_files_works_with_the_fake() {
    if std::env::var_os("TCW_LIVE_APP").is_none() {
        println!("skipped: TCW_LIVE_APP is not set");
        return;
    }
    let program = Sender::program().unwrap_or_else(|why| panic!("{why}"));
    let sender = Sender::with_files(program, copy_files::SMALL);
    if let Err(failed) = with_the_fake(sender, Some(copy_files::SMALL)).await {
        std::panic::resume_unwind(failed);
    }
}

/// The app does not start, once there is a VM.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker and the workspace image: see the top of this file"]
async fn the_test_of_a_copy_that_fails_leaves_nothing() {
    let failed = copies_with_the_fake("/bin/false".into(), 1).await;
    let said = failed.unwrap_err().downcast::<String>();
    let said = said.map(|said| *said).unwrap_or_default();
    assert!(said.is_empty() || said.contains("the app"), "{said}");
}

#[tokio::test]
async fn a_line_that_is_cut_is_silent_and_a_new_one_works_after_it() {
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = echo.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut one, _)) = echo.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = one.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    let line = Line::new(to.ip(), to).await;
    let says = async |on: &mut TcpStream| {
        on.write_all(b"a").await.unwrap();
        let mut said = [0];
        on.read(&mut said).await.map(|count| (count, said[0]))
    };
    let mut first = TcpStream::connect(line.address).await.unwrap();
    assert_eq!(says(&mut first).await.unwrap(), (1, b'a'));
    line.cut();
    let mut second = TcpStream::connect(line.address).await.unwrap();
    for on in [&mut first, &mut second] {
        let said = tokio::time::timeout(Duration::from_millis(200), says(on)).await;
        assert!(said.is_err(), "{said:?}");
    }
    line.mend();
    for on in [&mut first, &mut second] {
        let ended = common::machine::soon(on.read(&mut [0])).await;
        assert!(matches!(ended, Ok(0) | Err(_)), "{ended:?}");
    }
    let mut third = TcpStream::connect(line.address).await.unwrap();
    assert_eq!(says(&mut third).await.unwrap(), (1, b'a'));
}

async fn act_as_shells(fake: FakeProxmox, terminals: Terminals) {
    const PROMPT: &str = "$ ";
    // By terminal: how many are attached, and how much of what was typed is done.
    let mut seen = HashMap::<Uuid, (usize, usize)>::new();
    let content = || {
        let data = fake.volume(FIRST, "scsi1")?;
        Some((fake.read(&data).unwrap_or_default(), data))
    };
    let has = |what: &str| {
        let content = content().unwrap_or_default().0;
        String::from_utf8_lossy(&content).contains(what)
    };
    let keep = |what: &str| {
        let (content, data) = content().expect("it has no data disk");
        fake.write(&data, &[&content[..], what.as_bytes()].concat());
    };
    loop {
        sleep(Duration::from_millis(5)).await;
        let sessions: Vec<_> = {
            let tmux = terminals.tmux();
            let each = tmux.sessions.iter().map(|(id, session)| {
                let id: Uuid = id.parse().unwrap();
                let typed = String::from_utf8(session.typed.clone()).unwrap();
                let is_told = |what| session.env.iter().any(|given| given.contains(what));
                let is_told = is_told(REPOSITORY) && is_told(SCRIPT);
                (id, session.kind.clone(), is_told, session.clients, typed)
            });
            each.collect()
        };
        for (id, kind, is_told, clients, typed) in sessions {
            // Once only, or what is lost would come back.
            if kind == "setup" && is_told && !seen.contains_key(&id) {
                keep("set-up ");
            }
            let (attached, done) = seen.entry(id).or_default();
            if clients > *attached {
                let shown = match &*kind {
                    "claude" => "Welcome\x1b[1Cto\x1b[1CClaude\x1b[1CCode\r\n",
                    "setup" => "Triple-C: the set-up script ended with code 0\r\n$ ",
                    _ => PROMPT,
                };
                terminals.show(id, shown);
            }
            *attached = clients;
            while let Some(end) = typed[*done..].find('\r') {
                let command = typed[*done..*done + end].to_owned();
                *done += end + 1;
                let answer = if command == write_files() {
                    keep("files ");
                    "is-42".into()
                } else if command == SUMS && has("files") {
                    format!("{}  -\r\n{}  -", sum(WORKSPACE), sum(HOME))
                } else if command == CLONE_AND_MARK && has("set-up") {
                    "Hello World!\r\nset-up-42".into()
                } else {
                    "No such file or directory".into()
                };
                terminals.show(id, format!("\r\n{answer}\r\n{PROMPT}"));
            }
        }
    }
}

/// How the test through the page went with the fake, disturbed by `before`.
struct Clicked {
    result: std::thread::Result<()>,
    fake: FakeProxmox,
    gate: Gate,
    from: tempfile::TempDir,
    /// Every process that the script was seen to have.
    processes: Vec<u32>,
    address: SocketAddr,
}

impl Clicked {
    async fn new(
        longest: Duration,
        shots: Option<PathBuf>,
        before: impl Fn(&str, &Page) + Send + Sync + 'static,
    ) -> Clicked {
        let (fake, gate, platform, from) = behind_a_gate().await;
        let theirs = [("scsi0", "local-zfs:vm-7110-disk-0,size=8G")];
        fake.add_guest(THEIRS, Some(POOL), &theirs);
        let setup = Setup::empty(|state| state.machine_timing = patient()).await;
        let (address, inside) = (setup.address, run_vms(&fake, &setup));
        fake.tasks_take(Duration::from_millis(100));
        let shells = tokio::spawn(act_as_shells(fake.clone(), setup.fake.clone()));
        let processes = Arc::<Mutex<Vec<u32>>>::default();
        let live = Live::new(setup, gate.clone(), platform, quick()).await;
        let seen = processes.clone();
        let hands = Hands {
            longest,
            shots,
            // The page looks every half a minute if nothing goes on.
            patience: Duration::from_secs(60),
            inside: Some(inside),
            before: Box::new(move |asked, page| {
                seen.lock().unwrap().extend(page.processes());
                before(asked, page);
            }),
        };
        let result = AssertUnwindSafe(live.run_page(hands)).catch_unwind().await;
        shells.abort();
        let processes = std::mem::take(&mut *processes.lock().unwrap());
        Clicked {
            result,
            fake,
            gate,
            from,
            processes,
            address,
        }
    }

    /// Nothing is left: no VM, no disk, no browser and no service. What is
    /// somebody else's is still there.
    async fn assert_nothing(&self) {
        assert_eq!(vmids(&self.gate), [FIRST]);
        assert_eq!(noted(&self.from), [Value::Null; 0]);
        assert_eq!(self.gate.refused(), [""; 0]);
        assert_eq!(self.fake.guests(), [THEIRS, TEMPLATE]);
        let volumes = self.fake.volumes();
        let is_ours = |volume: &&String| volume.contains(&format!("-{FIRST}-"));
        assert_eq!(volumes.iter().find(is_ours), None);
        // A browser at least.
        assert!(self.processes.len() > 2, "{:?}", self.processes);
        common::machine::until(|| page::running(&self.processes).is_empty()).await;
        let service = tokio::net::TcpStream::connect(self.address).await;
        assert!(service.is_err(), "the service still listens");
    }

    /// Why it failed.
    fn why(&self) -> &str {
        let why = self.result.as_ref().expect_err("it did not fail");
        let text = why.downcast_ref::<String>().map(String::as_str);
        text.or(why.downcast_ref::<&str>().copied()).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_page_test_works_with_the_fake() {
    let shots = tempfile::tempdir().unwrap();
    let clicked = Clicked::new(LONGEST, Some(shots.path().into()), |_, _| {}).await;
    if clicked.result.is_err() {
        panic!("{}", clicked.why());
    }
    clicked.assert_nothing().await;
    // The service itself has deleted the system's VM.
    let removal = format!("DELETE /nodes/{NODE}/qemu/{FIRST} ");
    let calls = clicked.fake.calls();
    let removals = calls.iter().filter(|call| call.starts_with(&removal));
    assert_eq!(removals.count(), 1);
    let pictures = std::fs::read_dir(shots.path()).unwrap().count();
    assert!(pictures > 20, "{pictures}");
}

/// Two of the worst moments: a rebuild is half done and no service is there, and
/// a system is shut out and gets a new machine.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_page_test_that_fails_leaves_nothing() {
    for at in [
        "start the service again",
        "see that a new machine is on its way",
    ] {
        let clicked = Clicked::new(LONGEST, None, move |asked, _| assert_ne!(asked, at)).await;
        assert!(clicked.why().contains(at), "{}", clicked.why());
        clicked.assert_nothing().await;
    }
}

/// Nobody asks the script then what it has seen: it is killed with its browser.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_page_test_that_takes_too_long_leaves_nothing() {
    // On a slow machine nothing worth killing is there after the first of these.
    for longest in [12, 30, 75] {
        let clicked = Clicked::new(Duration::from_secs(longest), None, |_, _| {}).await;
        let why = clicked.why();
        assert!(why.contains("it took too long"), "{why}");
        if !clicked.processes.is_empty() || longest == 75 {
            return clicked.assert_nothing().await;
        }
    }
}

/// Of the script's processes only the browser, or the script itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_page_test_whose_browser_is_killed_leaves_nothing() {
    for is_browser in [true, false] {
        let clicked = Clicked::new(LONGEST, None, move |asked, page| {
            if asked != "stop the service" {
                return;
            }
            let all = page.processes();
            let victim = if is_browser { all[1] } else { all[0] };
            let killed = Command::new("kill")
                .args(["-9", &victim.to_string()])
                .status();
            assert!(killed.unwrap().success());
        })
        .await;
        let why = clicked.why();
        assert!(why.contains("the test in the browser failed"), "{why}");
        clicked.assert_nothing().await;
    }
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
