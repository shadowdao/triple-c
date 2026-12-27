//! The calls. The API token is in the header of each and never leaves this
//! module: what Proxmox says is looked through before it is read or logged.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context};
use bytes::Bytes;
use hyper::ext::ReasonPhrase;
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{redirect, Certificate, Method, StatusCode};
use serde_json::{Map, Value};
use url::Url;
use zeroize::Zeroizing;

use super::change::{self, Change, Firewall};
use super::proof::Owned;
use super::types::{
    flag, is_conflict, number, ApiToken, BridgeName, Listed, NodeName, Permissions, Power,
    Settings, SnapshotName, Snapshots, StorageId, StorageState, TagRules, TaskState, Upid, Version,
    VmConfig, Vmid, VolumeId, Why,
};
use super::{NotOurs, PveError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a call may take, with everything. The steps of jobs count on it.
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// The most characters of what Proxmox says that are logged.
const MAX_LOGGED: usize = 500;
/// The most bytes that the guest agent takes for one file.
pub const MAX_FILE: usize = 60 * 1024;
/// What Proxmox shows at each snapshot of ours. The name that somebody gave it stays
/// here.
const SNAPSHOT: &str = "Taken by Triple-C. Delete it there and not here.";
/// The addresses that the first network card may send from.
const ADDRESSES: &str = "ipfilter-net0";

/// One Proxmox cluster, as one API token may use it.
#[derive(Clone)]
pub struct Proxmox(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    url: Url,
    token: ApiToken,
    header: HeaderValue,
}

impl std::fmt::Debug for Proxmox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Proxmox({})", self.0.url)
    }
}

/// A call without a result. `said` is what Proxmox gave as the reason: it may
/// hold anything, so this has no `Debug`.
struct Failure {
    error: PveError,
    said: String,
}

impl Failure {
    fn is_about(&self, texts: &[&str]) -> bool {
        texts.iter().any(|text| self.said.contains(text))
    }
}

struct Call<'a> {
    method: Method,
    path: Vec<&'a str>,
    query: &'a [(&'a str, &'a str)],
    parameters: &'a [(&'a str, &'a str)],
    /// Whether it carries a secret besides the token, so that nothing of what
    /// Proxmox says about it is logged.
    is_secret: bool,
}

impl Call<'_> {
    fn name(&self) -> String {
        format!("{} /{}", self.method, self.path.join("/"))
    }
}

impl Proxmox {
    /// Nothing is asked of Proxmox yet. With a `ca`, only what that has signed
    /// is trusted. No error quotes what was given.
    pub fn new(url: &Url, ca: Option<&str>, token: &ApiToken) -> anyhow::Result<Proxmox> {
        let is_origin = url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none();
        ensure!(
            url.scheme() == "https" && url.has_host() && is_origin,
            "the URL must be https:// with a host and perhaps a port, and nothing else"
        );
        let mut http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none());
        if let Some(ca) = ca {
            let certificates = Certificate::from_pem_bundle(ca.as_bytes())
                .ok()
                .filter(|certificates| !certificates.is_empty())
                .context("the CA is not a certificate in PEM form")?;
            http = http.tls_certs_only(certificates);
        }
        let header = Zeroizing::new(format!("PVEAPIToken={}", token.expose()));
        let mut header = HeaderValue::from_str(&header).context("the token cannot be sent")?;
        header.set_sensitive(true);
        Ok(Proxmox(Arc::new(Inner {
            http: http
                .build()
                .context("cannot set up the connection to Proxmox")?,
            url: url.clone(),
            token: token.clone(),
            header,
        })))
    }

    pub(super) fn url(&self) -> &Url {
        &self.0.url
    }

    // Reading.

    pub async fn version(&self) -> Result<Version, PveError> {
        let answer = self.get(&["version"], &[]).await?;
        Version::read(&answer).ok_or_else(|| broken("version"))
    }

    /// The token's privileges wherever some are set, and on every guest in a
    /// pool.
    pub async fn permissions(&self) -> Result<Permissions, PveError> {
        let answer = self.get(&["access", "permissions"], &[]).await?;
        Permissions::read(&answer).ok_or_else(|| broken("permissions"))
    }

    /// The token's privileges on `path`, also those set further up, which
    /// [`Proxmox::permissions`] lists only there.
    pub async fn permissions_on(&self, path: &str) -> Result<BTreeSet<String>, PveError> {
        let query = [("path", path)];
        let answer = self.get(&["access", "permissions"], &query).await?;
        let mut found = Permissions::read(&answer).ok_or_else(|| broken("permissions"))?;
        Ok(found.0.remove(path).unwrap_or_default())
    }

    /// Every guest of the cluster that the token may see.
    pub async fn guests(&self) -> Result<Vec<Listed>, PveError> {
        let query = [("type", "vm")];
        let answer = self.get(&["cluster", "resources"], &query).await?;
        // One that is not understood is not left out: it would count as gone.
        let guests = answer
            .as_array()
            .and_then(|guests| guests.iter().map(Listed::read).collect());
        guests.ok_or_else(|| broken("the list of guests"))
    }

    /// Whether a new guest can have this VMID. Guests that the token cannot
    /// see count too, and so do the cluster's rules for new numbers.
    pub async fn is_free(&self, vmid: Vmid) -> Result<bool, PveError> {
        Ok(self.number(vmid).await? == Number::Free)
    }

    /// Whether any guest has this VMID, seen or not.
    pub async fn exists(&self, vmid: Vmid) -> Result<bool, PveError> {
        Ok(self.number(vmid).await? == Number::Taken)
    }

    pub async fn number(&self, vmid: Vmid) -> Result<Number, PveError> {
        let vmid = vmid.to_string();
        let query = [("vmid", &*vmid)];
        let call = get(&["cluster", "nextid"], &query);
        let failure = match self.send(&call).await {
            Ok(_) => return Ok(Number::Free),
            Err(failure) => failure,
        };
        // In the words of Proxmox 9 and of those before it. Other words are an
        // error, so that no guest counts as gone by mistake.
        let is_refused = failure.error == PveError::Refused(400);
        if is_refused && failure.is_about(&["is already in use", "already exists"]) {
            return Ok(Number::Taken);
        }
        if is_refused && failure.is_about(&["was used before", "of the next-id range"]) {
            return Ok(Number::Forbidden);
        }
        Err(self.logged(&call, failure))
    }

    /// The VM's configuration as it applies now, with the disks that a pending
    /// change would bring.
    pub async fn config(&self, node: &NodeName, vmid: Vmid) -> Result<VmConfig, PveError> {
        let (now, later) = self.now_and_later(node, vmid).await?;
        VmConfig::read(&now, &later).ok_or_else(|| broken("a configuration"))
    }

    /// The configuration as it applies now, and as it will once pending changes are
    /// made, both from one moment.
    async fn now_and_later(
        &self,
        node: &NodeName,
        vmid: Vmid,
    ) -> Result<(Map<String, Value>, Map<String, Value>), PveError> {
        let vmid = vmid.to_string();
        let path = ["nodes", node.as_str(), "qemu", &vmid, "config"];
        for _ in 0..3 {
            let now = self.get(&path, &[("current", "1")]).await?;
            let later = self.get(&path, &[]).await?;
            let (Value::Object(now), Value::Object(later)) = (now, later) else {
                return Err(broken("a configuration"));
            };
            if now.get("digest") == later.get("digest") {
                return Ok((now, later));
            }
        }
        tracing::warn!("Proxmox: the configuration of {vmid} changes all the time");
        Err(PveError::TimedOut)
    }

    /// Whether there is any snapshot of the VM: Proxmox destroys no volume that
    /// one has. The `parent` in the configuration does not tell, since it is gone
    /// once the first of several is deleted.
    pub async fn has_snapshots(&self, owned: &Owned) -> Result<bool, PveError> {
        Ok(!self.snapshots(owned).await?.all.is_empty())
    }

    /// Every snapshot of the VM, also those that somebody else has taken.
    pub async fn snapshots(&self, owned: &Owned) -> Result<Snapshots, PveError> {
        let answer = self.get_of(owned, &["snapshot"], &[]).await?;
        Snapshots::read(&answer).ok_or_else(|| broken("the snapshots"))
    }

    /// Whether every disk of the VM is on a storage that can take snapshots.
    pub async fn can_snapshot(&self, owned: &Owned) -> Result<bool, PveError> {
        let query = [("feature", "snapshot")];
        let answer = self.get_of(owned, &["feature"], &query).await?;
        match &answer["hasFeature"] {
            Value::Null => Err(broken("what the storage can do")),
            has => Ok(flag(has)),
        }
    }

    /// The VM's settings, to compare with those of a snapshot.
    pub async fn settings(&self, owned: &Owned) -> Result<Settings, PveError> {
        let expected = owned.expected();
        let (now, later) = self.now_and_later(&expected.node, expected.vmid).await?;
        Ok(Settings::read(&now, &later))
    }

    /// The settings that a snapshot has kept.
    pub async fn settings_of(
        &self,
        owned: &Owned,
        name: &SnapshotName,
    ) -> Result<Settings, PveError> {
        let what = ["snapshot", name.as_str(), "config"];
        let answer = self.get_of(owned, &what, &[]).await?;
        let kept = answer.as_object();
        let kept = kept.ok_or_else(|| broken("a snapshot's configuration"))?;
        Ok(Settings::read(kept, kept))
    }

    /// Whether the VM runs at this moment. One that is off is run for a backup without the
    /// system in it, and is off all the same (`enforce_vm_running_for_backup` in
    /// `VZDump/QemuServer.pm`).
    pub async fn power(&self, node: &NodeName, vmid: Vmid) -> Result<Power, PveError> {
        let vmid = vmid.to_string();
        let path = ["nodes", node.as_str(), "qemu", &vmid, "status", "current"];
        let answer = self.get(&path, &[]).await?;
        let is_for_backup = answer["qmpstatus"] == "prelaunch" && answer["lock"] == "backup";
        Ok(match Power::read(&answer["status"]) {
            Power::Running if is_for_backup => Power::Stopped,
            power => power,
        })
    }

    pub async fn task(&self, node: &NodeName, task: &Upid) -> Result<TaskState, PveError> {
        let path = ["nodes", node.as_str(), "tasks", task.as_str(), "status"];
        let answer = self.get(&path, &[]).await?;
        self.task_state(task, &answer)
    }

    /// The same, or `None` if Proxmox knows no such task: it keeps only so many.
    pub async fn task_if_known(
        &self,
        node: &NodeName,
        task: &Upid,
    ) -> Result<Option<TaskState>, PveError> {
        let path = ["nodes", node.as_str(), "tasks", task.as_str(), "status"];
        let call = get(&path, &[]);
        match self.send(&call).await {
            Ok(answer) => self.task_state(task, &answer).map(Some),
            // `read_task_status` in `API2/Tasks.pm`. Other words are an error, so
            // that no task that runs counts as forgotten.
            Err(failure)
                if failure.error == PveError::Refused(400)
                    && failure.is_about(&["no such task"]) =>
            {
                Ok(None)
            }
            Err(failure) => Err(self.logged(&call, failure)),
        }
    }

    fn task_state(&self, task: &Upid, answer: &Value) -> Result<TaskState, PveError> {
        match (answer["status"].as_str(), answer["exitstatus"].as_str()) {
            (Some("running"), _) => Ok(TaskState::Running),
            // Such as that a cache could not be dropped: it was done.
            (Some("stopped"), Some(end)) if end == "OK" || end.starts_with("WARNINGS") => {
                Ok(TaskState::Ok)
            }
            (Some("stopped"), end) => {
                let end = end.unwrap_or("no reason given");
                let shown = self.loggable(end);
                tracing::warn!("Proxmox: the task {task} failed: {shown}");
                Ok(TaskState::Failed {
                    why: Why::read(end),
                })
            }
            _ => Err(broken("a task")),
        }
    }

    /// The tasks under way for a guest, among those the token may see: its own.
    /// Cloning is a task of the template and not of the clone.
    pub async fn running_tasks(&self, node: &NodeName, vmid: Vmid) -> Result<Vec<Upid>, PveError> {
        let vmid = vmid.to_string();
        let query = [("source", "active"), ("limit", "500"), ("vmid", &vmid)];
        let answer = self.get(&["nodes", node.as_str(), "tasks"], &query).await?;
        let tasks = answer
            .as_array()
            .ok_or_else(|| broken("the list of tasks"))?;
        tasks
            .iter()
            .filter(|task| task["endtime"].is_null())
            .map(|task| Upid::new(task["upid"].as_str().unwrap_or_default()).ok())
            .collect::<Option<_>>()
            .ok_or_else(|| broken("the list of tasks"))
    }

    pub async fn storage(
        &self,
        node: &NodeName,
        storage: &StorageId,
    ) -> Result<StorageState, PveError> {
        let path = [
            "nodes",
            node.as_str(),
            "storage",
            storage.as_str(),
            "status",
        ];
        let answer = self.get(&path, &[]).await?;
        let content = answer["content"].as_str().unwrap_or_default();
        let bytes = |name: &str| u64::try_from(number(&answer[name])?).ok();
        Ok(StorageState {
            is_active: flag(&answer["active"]) && answer.get("enabled").is_none_or(flag),
            // The second is a part of the first, and may be there without it.
            holds_disks: content
                .split(',')
                .any(|kind| ["images", "vm-vol"].contains(&kind.trim())),
            free: bytes("avail"),
            total: bytes("total"),
        })
    }

    /// What `name` is on the node. One that the token may neither see nor use is
    /// missing, as Proxmox leaves it out.
    pub async fn bridge(&self, node: &NodeName, name: &BridgeName) -> Result<Bridge, PveError> {
        let path = ["nodes", node.as_str(), "network"];
        let bridges = self.get(&path, &[("type", "any_bridge")]).await?;
        let bridges = bridges.as_array().ok_or_else(|| broken("the bridges"))?;
        let found = bridges.iter().find(|entry| entry["iface"] == name.as_str());
        match found {
            None => return Ok(Bridge::Missing),
            Some(entry) if entry["type"] != "vnet" => return Ok(Bridge::Local),
            Some(_) => {}
        }
        // Only here is the zone, and only for who may see more than use it.
        let vnets = self.get(&["cluster", "sdn", "vnets"], &[]).await?;
        let vnets = vnets.as_array().ok_or_else(|| broken("the VNets"))?;
        let found = vnets.iter().find(|entry| entry["vnet"] == name.as_str());
        let zone = found.map(|entry| {
            let zone = entry["zone"].as_str().and_then(|zone| {
                let is_plain = zone.chars().all(|c| c.is_ascii_alphanumeric());
                (is_plain && !zone.is_empty()).then(|| zone.to_owned())
            });
            zone.ok_or_else(|| broken("the VNets"))
        });
        Ok(Bridge::Vnet(zone.transpose()?))
    }

    /// The datacenter's rules for tags.
    pub async fn tag_rules(&self) -> Result<TagRules, PveError> {
        let answer = self.get(&["cluster", "options"], &[]).await?;
        TagRules::read(&answer).ok_or_else(|| broken("the datacenter's options"))
    }

    // Changing.

    /// Makes a linked clone of a template, on the template's node. Until the
    /// task ends, the new guest is in no pool, so the token does not see it,
    /// but its VMID is taken.
    pub async fn clone_template(
        &self,
        template: Vmid,
        new: Vmid,
        name: &str,
        description: &str,
        pool: &str,
    ) -> Result<Upid, NotOurs> {
        let (node, _) = self.template(template, pool).await?;
        let (id, new) = (template.to_string(), new.to_string());
        let parameters = [
            ("newid", &*new),
            ("name", name),
            ("description", description),
            ("pool", pool),
            ("full", "0"),
        ];
        let path = ["nodes", node.as_str(), "qemu", &id, "clone"];
        let answer = self.call(&post(&path, &parameters)).await?;
        Ok(task_named(&answer)?)
    }

    /// A template in `pool`, and the node it is on.
    async fn template(&self, vmid: Vmid, pool: &str) -> Result<(NodeName, VmConfig), NotOurs> {
        let guests = self.guests().await?;
        let mut found = guests.into_iter().filter(|guest| guest.vmid == vmid);
        let found = found
            .find(|guest| !guest.is_container && guest.pool.as_deref() == Some(pool))
            .ok_or(NotOurs::Foreign(
                "the template is not in the platform's pool",
            ))?;
        let config = self.config(&found.node, vmid).await?;
        match config.is_template {
            true => Ok((found.node, config)),
            false => Err(NotOurs::Foreign("what should be the template is none")),
        }
    }

    /// Changes the configuration, unless it has changed since the proof. The
    /// next change therefore needs a new proof. `None` if it is done already.
    ///
    /// **It is not all or nothing.** If the task fails or is killed, some of the
    /// changes may be left pending, and the next change of anything, or the next
    /// start, makes them: see [`VmConfig::pending`] and [`Change::Revert`].
    pub async fn configure(
        &self,
        owned: &Owned,
        changes: &[Change],
    ) -> Result<Option<Upid>, NotOurs> {
        let mut parameters = change::parameters(owned, changes).map_err(NotOurs::Foreign)?;
        if parameters.is_empty() {
            return Ok(None);
        }
        parameters.push(("digest", owned.config().digest.to_string()));
        for change in changes {
            self.check_os(owned, change).await?;
        }
        let answer = self.act(owned, &["config"], &parameters).await?;
        match answer.is_null() {
            true => Ok(None),
            false => Ok(Some(task_named(&answer)?)),
        }
    }

    /// What the proof cannot say about a change of the OS disk.
    async fn check_os(&self, owned: &Owned, change: &Change) -> Result<(), NotOurs> {
        let expected = owned.expected();
        if let Change::OsFromTemplate { template, .. } = change {
            let refused = NotOurs::Foreign("the disk to copy is not that of a template");
            let vmid = Change::template(template).ok_or(refused)?;
            let (_, config) = self.template(vmid, &expected.pool).await?;
            if config.volume("scsi0") != Some(template) {
                return Err(refused);
            }
        }
        // The last question, since anybody may start it.
        if change.is_about_the_os()
            && self.power(&expected.node, expected.vmid).await? != Power::Stopped
        {
            return Err(NotOurs::Foreign(
                "it has to be off before its OS disk is changed",
            ));
        }
        Ok(())
    }

    pub async fn start(&self, owned: &Owned) -> Result<Upid, NotOurs> {
        let answer = self.act(owned, &["status", "start"], &[]).await?;
        Ok(task_named(&answer)?)
    }

    /// Asks the system in the VM to shut down. The task fails if that takes
    /// longer than `timeout`.
    pub async fn shutdown(&self, owned: &Owned, timeout: Duration) -> Result<Upid, NotOurs> {
        let parameters = [("timeout", timeout.as_secs().to_string())];
        let answer = self
            .act(owned, &["status", "shutdown"], &parameters)
            .await?;
        Ok(task_named(&answer)?)
    }

    /// Pulls the plug.
    pub async fn stop(&self, owned: &Owned) -> Result<Upid, NotOurs> {
        let answer = self.act(owned, &["status", "stop"], &[]).await?;
        Ok(task_named(&answer)?)
    }

    /// Takes a snapshot of the VM's disks and settings, and never of its memory: that
    /// has secrets which are written nowhere else.
    pub async fn take_snapshot(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs> {
        let parameters = [
            ("snapname", name.as_str().to_owned()),
            ("vmstate", "0".into()),
            ("description", SNAPSHOT.into()),
        ];
        let answer = self.act(owned, &["snapshot"], &parameters).await?;
        Ok(task_named(&answer)?)
    }

    /// Takes the disks and settings back to what they were, and leaves the VM off.
    /// What was written since is lost. Cut off, it leaves disks of two moments.
    pub async fn roll_back(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs> {
        let what = ["snapshot", name.as_str(), "rollback"];
        let answer = self.act(owned, &what, &[]).await?;
        Ok(task_named(&answer)?)
    }

    pub async fn drop_snapshot(
        &self,
        owned: &Owned,
        name: &SnapshotName,
        force: Force,
    ) -> Result<Upid, NotOurs> {
        owned.check(self)?;
        let expected = owned.expected();
        let vmid = expected.vmid.to_string();
        let answer = self
            .call(&Call {
                method: Method::DELETE,
                path: vec![
                    "nodes",
                    expected.node.as_str(),
                    "qemu",
                    &vmid,
                    "snapshot",
                    name.as_str(),
                ],
                // Proxmox refuses a DELETE with a body.
                query: match force {
                    Force::No => &[],
                    Force::NeverComplete => &[("force", "1")],
                },
                parameters: &[],
                is_secret: false,
            })
            .await?;
        Ok(task_named(&answer)?)
    }

    /// Destroys the VM and **every volume in its configuration**, unused and
    /// pending ones too, but none that is not in it. Proxmox takes no digest
    /// here, so the configuration is read once more right before: its volumes
    /// must be exactly `volumes`, those that the caller knows of.
    pub async fn destroy(
        &self,
        owned: &Owned,
        volumes: &BTreeSet<VolumeId>,
    ) -> Result<Upid, NotOurs> {
        self.destroy_if(owned, volumes, async { true }).await
    }

    /// The same, but only if `may` still says so after the configuration was
    /// read: that can take a while. `may` must not: what happens to the VM
    /// meanwhile is not seen.
    pub async fn destroy_if(
        &self,
        owned: &Owned,
        volumes: &BTreeSet<VolumeId>,
        may: impl Future<Output = bool>,
    ) -> Result<Upid, NotOurs> {
        owned.check(self)?;
        let expected = owned.expected();
        let now = self.config(&expected.node, expected.vmid).await?;
        if !now.knows_all_disks() || now.volumes() != *volumes {
            return Err(NotOurs::Foreign("its disks are not those it should have"));
        }
        if now.digest != owned.config().digest {
            tracing::warn!("Proxmox: {} was changed after it was proven", expected.vmid);
            return Err(PveError::TimedOut.into());
        }
        // The answer may have taken long, or the reading: then it has to be proven
        // again, which is not this one's to do.
        if !may.await || owned.check(self).is_err() {
            return Err(PveError::TimedOut.into());
        }
        let vmid = expected.vmid.to_string();
        let answer = self
            .call(&Call {
                method: Method::DELETE,
                path: vec!["nodes", owned.expected().node.as_str(), "qemu", &vmid],
                // Proxmox refuses a DELETE with a body.
                query: &[("purge", "1"), ("destroy-unreferenced-disks", "0")],
                parameters: &[],
                is_secret: false,
            })
            .await?;
        Ok(task_named(&answer)?)
    }

    /// Whether the guest agent answers.
    pub async fn agent_ping(&self, owned: &Owned) -> Result<bool, NotOurs> {
        owned.check(self)?;
        let vmid = owned.expected().vmid.to_string();
        let node = owned.expected().node.as_str();
        let call = post(&["nodes", node, "qemu", &vmid, "agent", "ping"], &[]);
        match self.send(&call).await {
            Ok(_) => Ok(true),
            Err(failure) if failure.is_about(&["not running"]) => Ok(false),
            Err(failure) => Err(self.logged(&call, failure).into()),
        }
    }

    /// Writes a file in the VM, through its guest agent: at most [`MAX_FILE`]
    /// bytes. Neither it nor what Proxmox says about it is logged.
    pub async fn agent_write(
        &self,
        owned: &Owned,
        path: &str,
        content: Zeroizing<String>,
    ) -> Result<(), NotOurs> {
        if content.len() > MAX_FILE {
            tracing::error!("Proxmox: a file for a VM is over {MAX_FILE} bytes");
            return Err(PveError::Refused(413).into());
        }
        owned.check(self)?;
        let vmid = owned.expected().vmid.to_string();
        let node = owned.expected().node.as_str();
        let parameters = [("file", path), ("content", &**content), ("encode", "1")];
        let path = ["nodes", node, "qemu", &vmid, "agent", "file-write"];
        self.call(&Call {
            is_secret: true,
            ..post(&path, &parameters)
        })
        .await?;
        Ok(())
    }

    /// Replaces all of the VM's own firewall settings. Until that is complete,
    /// also if it never is, nothing goes out. It is several calls, which
    /// together take no longer than one may.
    pub async fn set_firewall(&self, owned: &Owned, firewall: &Firewall) -> Result<(), NotOurs> {
        owned.check(self)?;
        let vmid = owned.expected().vmid.to_string();
        let base = [
            "nodes",
            owned.expected().node.as_str(),
            "qemu",
            &vmid,
            "firewall",
        ];
        match tokio::time::timeout(TIMEOUT, self.replace_firewall(&base, firewall)).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(PveError::TimedOut.into()),
        }
    }

    async fn replace_firewall(&self, base: &[&str], firewall: &Firewall) -> Result<(), PveError> {
        let at = |rest: &[&'static str]| [base, rest].concat();
        let digest = async || {
            let options = self.get(&at(&["options"]), &[]).await?;
            let digest = options["digest"].as_str().map(String::from);
            digest.ok_or_else(|| broken("the firewall's options"))
        };
        let set_options = async |is_open, digest| {
            let mut options = firewall.options(is_open);
            options.push(("digest", digest));
            let options = borrowed(&options);
            let call = Call {
                method: Method::PUT,
                ..post(&at(&["options"]), &options)
            };
            self.call(&call).await
        };
        let remove = async |path: &[&str], query: &[(&str, &str)]| {
            let call = Call {
                method: Method::DELETE,
                query,
                ..post(path, &[])
            };
            self.call(&call).await
        };
        set_options(false, digest().await?).await?;
        // If the options are others at the end, somebody else has changed them, or
        // another VM has the number by now, and it stays as it is.
        let closed = digest().await?;

        // The digest is of all rules, and is on each. The caller's time limit is
        // the only one.
        loop {
            let rules = self.get(&at(&["rules"]), &[]).await?;
            let rules = rules.as_array().ok_or_else(|| broken("the rules"))?;
            let Some(digest) = rules.first().map(|rule| &rule["digest"]) else {
                break;
            };
            let digest = digest.as_str().ok_or_else(|| broken("the rules"))?;
            remove(&at(&["rules", "0"]), &[("digest", digest)]).await?;
        }
        let sets = self.get(&at(&["ipset"]), &[]).await?;
        let sets = sets.as_array().ok_or_else(|| broken("the address sets"))?;
        if sets.iter().any(|set| set["name"] == ADDRESSES) {
            remove(&at(&["ipset", ADDRESSES]), &[("force", "1")]).await?;
        }

        if let Some(address) = firewall.address {
            let name = [("name", ADDRESSES)];
            self.call(&post(&at(&["ipset"]), &name)).await?;
            let address = address.to_string();
            let entry = [("cidr", &*address)];
            self.call(&post(&at(&["ipset", ADDRESSES]), &entry)).await?;
        }
        // Proxmox puts a new rule before the others.
        for rule in firewall.rules().iter().rev() {
            self.call(&post(&at(&["rules"]), &borrowed(rule))).await?;
        }
        set_options(true, closed).await?;
        Ok(())
    }

    /// The one way to ask for a change to a guest's configuration or state.
    async fn act(
        &self,
        owned: &Owned,
        what: &[&str],
        parameters: &[(&'static str, String)],
    ) -> Result<Value, NotOurs> {
        owned.check(self)?;
        let expected = owned.expected();
        let vmid = expected.vmid.to_string();
        let path = [&["nodes", expected.node.as_str(), "qemu", &vmid][..], what].concat();
        Ok(self.call(&post(&path, &borrowed(parameters))).await?)
    }

    // Sending.

    /// Asks about a guest that is ours.
    async fn get_of(
        &self,
        owned: &Owned,
        what: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Value, PveError> {
        let expected = owned.expected();
        let vmid = expected.vmid.to_string();
        let path = [&["nodes", expected.node.as_str(), "qemu", &vmid][..], what].concat();
        self.get(&path, query).await
    }

    async fn get(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Value, PveError> {
        self.call(&get(path, query)).await
    }

    /// Sends `call`, and logs why it failed.
    async fn call(&self, call: &Call<'_>) -> Result<Value, PveError> {
        let sent = self.send(call).await;
        sent.map_err(|failure| self.logged(call, failure))
    }

    fn logged(&self, call: &Call<'_>, failure: Failure) -> PveError {
        let said = match call.is_secret {
            true => String::new(),
            false => format!(": {}", self.loggable(&failure.said)),
        };
        tracing::warn!("Proxmox: {}: {}{said}", call.name(), failure.error);
        failure.error
    }

    /// `said` as it may be in the log. The token is looked for before anything
    /// is cut off, since a part of it could be left.
    fn loggable(&self, said: &str) -> String {
        if self.0.token.is_in(said) {
            return "(not logged: it holds the API token)".into();
        }
        said.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_LOGGED)
            .collect()
    }

    async fn send(&self, call: &Call<'_>) -> Result<Value, Failure> {
        let mut url = self.0.url.clone();
        url.path_segments_mut()
            .expect("an https URL has a path")
            .pop_if_empty()
            .extend(["api2", "json"])
            .extend(&call.path);
        if !call.query.is_empty() {
            url.query_pairs_mut().extend_pairs(call.query);
        }
        let mut request = self
            .0
            .http
            .request(call.method.clone(), url)
            .header(AUTHORIZATION, self.0.header.clone());
        if matches!(call.method, Method::POST | Method::PUT) {
            request = request
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(body(call.parameters));
        }
        let mut response = request.send().await.map_err(unanswered)?;
        let status = response.status();
        let mut answer = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unanswered)? {
            if answer.len() + chunk.len() > MAX_ANSWER {
                return Err(Failure {
                    error: PveError::Broken,
                    said: "the answer is too long".into(),
                });
            }
            answer.extend_from_slice(&chunk);
        }
        if status.is_success() {
            return self.data(&answer);
        }
        // Proxmox gives its reason in the status line and, since 8, also in the
        // body.
        let reason = response.extensions().get::<ReasonPhrase>();
        let reason = reason.map_or(&b""[..], ReasonPhrase::as_bytes);
        let said = [reason, b" ", &answer].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        Err(Failure {
            error: refusal(status, &said),
            said,
        })
    }

    /// The `data` of a good answer.
    fn data(&self, answer: &[u8]) -> Result<Value, Failure> {
        let failure = |said: &str| Failure {
            error: PveError::Broken,
            said: said.into(),
        };
        // What was read from it would be shown and logged elsewhere.
        if self.0.token.is_in(&String::from_utf8_lossy(answer)) {
            return Err(failure("the answer holds the API token"));
        }
        let mut answer: Map<String, Value> =
            serde_json::from_slice(answer).map_err(|_| failure("the answer is not JSON"))?;
        let data = answer.remove("data");
        data.ok_or_else(|| failure("the answer has no data"))
    }
}

/// Whether a snapshot is deleted though a disk may have none, which is an error
/// otherwise and leaves the VM locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Force {
    No,
    /// Only for one of ours of which Proxmox says that it is
    /// [`Unfinished::Taking`](super::Unfinished::Taking), read after the VM was seen
    /// without a lock and without a task: it says the same while one is being taken. Or
    /// if that was so before the first such call: from that on it says `Deleting`, also
    /// if it was cut off. Or if Proxmox had failed to take it, and was cut off while it
    /// tidied up: the one task that was asked for is known to have failed, and the list
    /// said `Deleting` right after that. Of any other this could leave something on a storage that
    /// Proxmox no longer lists.
    NeverComplete,
}

/// Whether a VMID can be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    Free,
    /// Some guest has it, seen or not.
    Taken,
    /// No guest has it, but the datacenter gives it to no new one: it was used
    /// before, or is outside the range for new ones.
    Forbidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bridge {
    Missing,
    /// One of the node itself.
    Local,
    /// One of the cluster's network, in this zone. `None` if the token may use
    /// it but not see the zone.
    Vnet(Option<String>),
}

fn get<'a>(path: &[&'a str], query: &'a [(&'a str, &'a str)]) -> Call<'a> {
    Call {
        method: Method::GET,
        path: path.to_vec(),
        query,
        parameters: &[],
        is_secret: false,
    }
}

fn post<'a>(path: &[&'a str], parameters: &'a [(&'a str, &'a str)]) -> Call<'a> {
    Call {
        method: Method::POST,
        path: path.to_vec(),
        query: &[],
        parameters,
        is_secret: false,
    }
}

fn borrowed<'a>(parameters: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    parameters
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

/// `parameters` as a form, which is overwritten once it is sent.
fn body(parameters: &[(&str, &str)]) -> Bytes {
    // The most it can need: growing would leave a copy behind.
    let needed = parameters
        .iter()
        .map(|(name, value)| 3 * (name.len() + value.len()) + 2)
        .sum();
    let form = url::form_urlencoded::Serializer::new(String::with_capacity(needed))
        .extend_pairs(parameters)
        .finish();
    Bytes::from_owner(Zeroizing::new(form.into_bytes()))
}

fn unanswered(error: reqwest::Error) -> Failure {
    let kind = match error.is_timeout() && !error.is_connect() {
        true => PveError::TimedOut,
        false => PveError::Unreachable,
    };
    Failure {
        error: kind,
        said: format!("{:#}", anyhow::Error::new(error.without_url())),
    }
}

fn refusal(status: StatusCode, said: &str) -> PveError {
    match status.as_u16() {
        401 => PveError::Unauthorized,
        403 => PveError::Denied,
        500..=599 if is_conflict(said) || said.contains("got timeout") => PveError::TimedOut,
        status => PveError::Refused(status),
    }
}

/// An answer of which `what` is not as it should be.
fn broken(what: &str) -> PveError {
    tracing::warn!("Proxmox: {what} in its answer makes no sense");
    PveError::Broken
}

fn task_named(answer: &Value) -> Result<Upid, PveError> {
    let task = answer.as_str().and_then(|task| Upid::new(task).ok());
    task.ok_or_else(|| broken("the name of a task"))
}
