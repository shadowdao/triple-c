//! The client for Proxmox: whom it trusts, which guests it takes for ours, and
//! what it can never do to a disk.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Response};
use serde_json::json;
use triple_c_web::proxmox::{
    description, tags, Allowed, ApiToken, BridgeName, Change, Expected, Firewall, IpConfig, Marks,
    NotOurs, Number, Owned, Power, Proxmox, PveError, StorageId, TaskState, Upid, VolumeId,
    MAX_FILE,
};
use triple_c_web::systems::SystemId;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::machine::{soon, until};
use common::proxmox::{
    node, vmid, FakeProxmox, How, Statistics, API_TOKEN, BRIDGE, NODE, POOL, STORAGE, TEMPLATE,
    TORN,
};

const VM: u32 = 8200;
const OTHER: u32 = 8300;

/// A task that would fail again.
const FAILED: TaskState = TaskState::Failed { transient: false };
/// One that need not.
const WAITS: TaskState = TaskState::Failed { transient: true };

struct Setup {
    fake: FakeProxmox,
    proxmox: Proxmox,
    expected: Expected,
}

impl Setup {
    /// A Proxmox where nothing is ours yet.
    async fn new() -> Setup {
        let fake = FakeProxmox::start().await;
        Setup {
            proxmox: fake.client(),
            fake,
            expected: Expected {
                installation: Uuid::new_v4(),
                system: SystemId(Uuid::new_v4()),
                vmid: vmid(VM),
                node: node(),
                pool: POOL.into(),
            },
        }
    }

    /// One with a VM that is ours, with an OS disk and a data disk.
    async fn with_vm() -> Setup {
        let setup = Setup::new().await;
        setup.add(VM, Some(POOL), &setup.tags());
        setup.fake.write(&disk(0), b"os");
        setup.fake.write(&disk(1), b"data");
        setup
    }

    fn tags(&self) -> String {
        tags(self.expected.installation, self.expected.system).join(";")
    }

    fn add(&self, id: u32, pool: Option<&str>, tags: &str) {
        let config = [
            ("tags", tags),
            ("agent", "1"),
            ("cores", "2"),
            ("net0", "virtio=BC:24:11:00:20:08,bridge=vmbr0,firewall=1"),
            (
                "scsi0",
                &format!("{STORAGE}:vm-{id}-disk-0,discard=on,size=3G"),
            ),
            ("scsi1", &format!("{STORAGE}:vm-{id}-disk-1,size=8G")),
        ];
        self.fake.add_guest(id, pool, &config);
    }

    async fn prove(&self) -> Result<Owned, NotOurs> {
        self.proxmox.prove(&self.expected, Marks::Tags).await
    }

    async fn done(&self, task: Upid) -> TaskState {
        soon(async {
            loop {
                match self.proxmox.task(&node(), &task).await.unwrap() {
                    TaskState::Running => tokio::time::sleep(Duration::from_millis(5)).await,
                    end => return end,
                }
            }
        })
        .await
    }

    /// Proves, changes and waits.
    async fn configure(&self, changes: &[Change]) -> Result<TaskState, NotOurs> {
        let owned = self.prove().await?;
        match self.proxmox.configure(&owned, changes).await? {
            Some(task) => Ok(self.done(task).await),
            None => Ok(TaskState::Ok),
        }
    }

    /// The number of the call that comes next, or after `more` others.
    fn next_call(&self, more: usize) -> usize {
        self.fake.calls().len() + 1 + more
    }

    async fn start(&self) {
        let owned = self.prove().await.unwrap();
        let task = self.proxmox.start(&owned).await.unwrap();
        assert_eq!(self.done(task).await, TaskState::Ok);
    }

    async fn agent_answers(&self) {
        soon(async {
            let owned = self.prove().await.unwrap();
            while !self.proxmox.agent_ping(&owned).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
    }
}

/// A disk of [`VM`].
fn disk(number: u32) -> String {
    format!("{STORAGE}:vm-{VM}-disk-{number}")
}

fn volume(name: &str) -> VolumeId {
    VolumeId::new(name).unwrap()
}

fn storage() -> StorageId {
    StorageId::new(STORAGE).unwrap()
}

fn new_data_disk() -> Change {
    Change::NewDataDisk {
        storage: storage(),
        gib: 20,
    }
}

fn os_from_template() -> Change {
    Change::OsFromTemplate {
        storage: storage(),
        template: volume(&format!("{STORAGE}:base-{TEMPLATE}-disk-0")),
    }
}

fn drop_unused(slot: &str, number: u32) -> Change {
    Change::DropUnused {
        slot: slot.into(),
        volume: volume(&disk(number)),
    }
}

fn foreign<T: std::fmt::Debug>(result: Result<T, NotOurs>) -> &'static str {
    match result {
        Err(NotOurs::Foreign(reason)) => reason,
        other => panic!("not foreign but {other:?}"),
    }
}

#[tokio::test]
async fn a_wrong_certificate_is_refused() {
    let fake = FakeProxmox::start().await;
    let other = FakeProxmox::start().await;
    let token = ApiToken::parse(API_TOKEN).unwrap();

    // No CA at all, and that of another.
    for ca in [None, Some(&*other.ca)] {
        let proxmox = Proxmox::new(&fake.url, ca, &token).unwrap();
        assert_eq!(proxmox.version().await, Err(PveError::Unreachable));
    }

    // The right one, for another name.
    let mut url = fake.url.clone();
    url.set_host(Some("localhost")).unwrap();
    let proxmox = Proxmox::new(&url, Some(&fake.ca), &token).unwrap();
    assert_eq!(proxmox.version().await, Err(PveError::Unreachable));
    assert_eq!(fake.calls(), [""; 0]);
    assert_eq!(fake.client().version().await.unwrap().major, 9);
}

#[tokio::test]
async fn only_an_https_origin_and_a_certificate_are_taken() {
    let fake = FakeProxmox::start().await;
    let token = ApiToken::parse(API_TOKEN).unwrap();
    for bad in [
        "http://pve.example.com:8006",
        "https://user@pve.example.com",
        "https://pve.example.com/api2",
        "https://pve.example.com/?a=b",
    ] {
        let url = bad.parse().unwrap();
        assert!(Proxmox::new(&url, None, &token).is_err(), "{bad}");
    }
    for bad in ["", "nothing"] {
        assert!(Proxmox::new(&fake.url, Some(bad), &token).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let fake = FakeProxmox::start().await;
    let second = FakeProxmox::start().await;
    let to = second.url.join("/api2/json/version").unwrap();
    // Trusted too, so that nothing but the rule keeps the token from it.
    let token = ApiToken::parse(API_TOKEN).unwrap();
    let both = format!("{}{}", fake.ca, second.ca);
    let proxmox = Proxmox::new(&fake.url, Some(&both), &token).unwrap();
    assert!(proxmox.version().await.is_ok());

    for status in [301, 302, 303, 307, 308] {
        let to = to.clone();
        fake.answer(move |_| {
            Response::builder()
                .status(status)
                .header(header::LOCATION, to.as_str())
                .body(Body::empty())
                .unwrap()
        });
        assert_eq!(proxmox.version().await, Err(PveError::Refused(status)));
    }
    assert_eq!(second.calls(), [""; 0]);
}

#[tokio::test]
async fn an_answer_has_an_end() {
    let fake = FakeProxmox::start().await;
    fake.answer(|_| {
        // Good, if it were read to its end.
        let long = "x".repeat(5 * 1024 * 1024);
        let body = json!({ "data": { "version": "9.1" }, "more": long });
        Response::new(Body::from(body.to_string()))
    });
    assert_eq!(fake.client().version().await, Err(PveError::Broken));
}

#[tokio::test]
async fn failures_are_told_apart() {
    let fake = FakeProxmox::start().await;
    let proxmox = fake.client();
    for (status, said, expected, is_transient) in [
        (401, "", PveError::Unauthorized, false),
        (403, "", PveError::Denied, false),
        (400, "", PveError::Refused(400), false),
        (500, "no such VM", PveError::Refused(500), false),
        (500, "can't lock file 'x'", PveError::TimedOut, true),
        (500, "got timeout", PveError::TimedOut, true),
        (500, "VM is locked (backup)", PveError::TimedOut, true),
        (500, "checksum mismatch (file", PveError::TimedOut, true),
        (
            500,
            "detected modified configuration - file",
            PveError::TimedOut,
            true,
        ),
        (400, "got timeout", PveError::Refused(400), false),
        (595, "", PveError::Refused(595), true),
        (599, "", PveError::Refused(599), true),
    ] {
        fake.answer(move |_| {
            let body = json!({ "data": null, "message": said }).to_string();
            Response::builder()
                .status(status)
                .body(body.into())
                .unwrap()
        });
        let error = proxmox.version().await.unwrap_err();
        assert_eq!(error, expected, "{status} {said}");
        assert_eq!(error.is_transient(), is_transient, "{status} {said}");
    }
    for bad in ["", "<html>", "{}", r#"{"data": null}"#, r#"{"data": []}"#] {
        fake.answer(move |_| Response::new(Body::from(bad)));
        assert_eq!(proxmox.version().await, Err(PveError::Broken), "{bad}");
        assert_eq!(proxmox.guests().await.is_err(), bad != r#"{"data": []}"#);
    }
}

#[tokio::test]
async fn a_guest_that_makes_no_sense_is_not_left_out() {
    let fake = FakeProxmox::start().await;
    fake.answer(|_| {
        let guests = json!([{ "vmid": "what?", "node": NODE, "type": "qemu" }]);
        Response::new(Body::from(json!({ "data": guests }).to_string()))
    });
    assert_eq!(fake.client().guests().await, Err(PveError::Broken));
}

#[tokio::test]
async fn a_lost_answer_is_not_asked_for_again() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    setup
        .fake
        .fail(setup.fake.calls().len() + 1, How::LoseAnswer);

    let result = setup.proxmox.start(&owned).await;

    assert!(matches!(result, Err(NotOurs::Pve(PveError::Unreachable))));
    until(|| setup.fake.is_running(VM)).await;
    assert_eq!(setup.fake.changes().len(), 1);
}

#[tokio::test]
async fn what_is_ours_is_proven() {
    let setup = Setup::with_vm().await;

    let owned = setup.prove().await.unwrap();

    assert_eq!(owned.expected(), &setup.expected);
    assert_eq!(owned.config().volume("scsi1"), Some(&volume(&disk(1))));
    assert_eq!(setup.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn a_guest_without_our_tags_is_not_ours() {
    let setup = Setup::with_vm().await;
    let ours = tags(setup.expected.installation, setup.expected.system);
    for missing in 0..ours.len() {
        let mut fewer = ours.to_vec();
        fewer.remove(missing);
        setup.fake.set(VM, "tags", &fewer.join(";"));
        foreign(setup.prove().await);
    }
    setup.fake.unset(VM, "tags");
    foreign(setup.prove().await);

    // The description is proof only for the steps before the tags.
    let described = description(setup.expected.installation, setup.expected.system);
    setup.fake.set(VM, "description", &described);
    foreign(setup.prove().await);
    let early = async || {
        setup
            .proxmox
            .prove(&setup.expected, Marks::TagsOrDescription)
            .await
    };
    early().await.unwrap();
    setup
        .fake
        .set(VM, "description", &format!("{described} or so"));
    foreign(early().await);
}

#[tokio::test]
async fn a_guest_of_another_installation_is_not_ours() {
    let setup = Setup::with_vm().await;
    let [service, _, system] = tags(setup.expected.installation, setup.expected.system);
    let [_, other, _] = tags(Uuid::new_v4(), setup.expected.system);
    // Also when it carries ours beside the other's.
    let ours = setup.tags();
    let described = description(setup.expected.installation, setup.expected.system);
    setup.fake.set(VM, "description", &described);
    for theirs in [
        format!("{service};{other};{system}"),
        format!("{ours};{other}"),
        other.clone(),
    ] {
        setup.fake.set(VM, "tags", &theirs);
        for marks in [Marks::Tags, Marks::TagsOrDescription] {
            let reason = foreign(setup.proxmox.prove(&setup.expected, marks).await);
            assert!(reason.contains("another installation"), "{reason}");
        }
    }
}

#[tokio::test]
async fn a_guest_of_another_system_is_not_ours() {
    let setup = Setup::with_vm().await;
    let other = tags(setup.expected.installation, SystemId(Uuid::new_v4()));
    let described = description(setup.expected.installation, setup.expected.system);
    setup.fake.set(VM, "description", &described);
    for theirs in [other.join(";"), format!("{};{}", setup.tags(), other[2])] {
        setup.fake.set(VM, "tags", &theirs);
        for marks in [Marks::Tags, Marks::TagsOrDescription] {
            let reason = foreign(setup.proxmox.prove(&setup.expected, marks).await);
            assert!(reason.contains("another system"), "{reason}");
        }
    }
}

#[tokio::test]
async fn a_guest_outside_the_pool_is_not_ours() {
    let setup = Setup::with_vm().await;
    // One that the token does not see is no missing one.
    setup.fake.move_to_pool(VM, None);
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    // One that it sees, in another pool.
    setup.fake.grant("/pool/other", "VM.Audit");
    setup.fake.move_to_pool(VM, Some("other"));
    foreign(setup.prove().await);
    // The same without a pool.
    setup.fake.grant("/vms", "VM.Audit");
    setup.fake.move_to_pool(VM, None);
    foreign(setup.prove().await);
}

#[tokio::test]
async fn a_guest_elsewhere_or_of_another_kind_is_not_ours() {
    let setup = Setup::with_vm().await;
    let elsewhere = Expected {
        node: "pve2".to_owned().try_into().unwrap(),
        ..setup.expected.clone()
    };
    foreign(setup.proxmox.prove(&elsewhere, Marks::Tags).await);
    setup.fake.set(VM, "template", "1");
    foreign(setup.prove().await);
    setup.fake.remove(VM);
    setup.fake.add_container(VM, Some(POOL), &setup.tags());
    foreign(setup.prove().await);
}

#[tokio::test]
async fn only_a_guest_that_nobody_has_is_gone() {
    let setup = Setup::new().await;
    assert!(matches!(setup.prove().await, Err(NotOurs::Gone)));
    let calls = setup.fake.calls().len();
    // The question whether anybody has it, without an answer.
    for how in [How::Refuse(400), How::Refuse(500), How::LoseAnswer] {
        setup.fake.fail(setup.fake.calls().len() + 2, how);
        let result = setup.prove().await;
        assert!(
            matches!(result, Err(NotOurs::Pve(_))),
            "{how:?}: {result:?}"
        );
    }
    assert!(setup.fake.calls().len() > calls);
}

#[tokio::test]
async fn an_old_proof_is_no_proof() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    setup.start().await;
    setup.agent_answers().await;
    let calls = setup.fake.calls().len();
    let proxmox = &setup.proxmox;
    let firewall = Firewall {
        address: None,
        dns: None,
        allowed: vec![],
        blocked: vec![],
    };

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;

    let minute = Duration::from_secs(60);
    let content = Zeroizing::new("text".to_owned());
    let results = [
        proxmox.configure(&owned, &[Change::Tags]).await.map(drop),
        proxmox.start(&owned).await.map(drop),
        proxmox.shutdown(&owned, minute).await.map(drop),
        proxmox.stop(&owned).await.map(drop),
        proxmox
            .destroy(&owned, &owned.config().volumes())
            .await
            .map(drop),
        proxmox.agent_ping(&owned).await.map(drop),
        proxmox.agent_write(&owned, "/a", content).await,
        proxmox.set_firewall(&owned, &firewall).await,
    ];
    for result in results {
        let reason = foreign(result);
        assert!(reason.contains("too long ago"), "{reason}");
    }
    assert_eq!(setup.fake.calls().len(), calls);
}

/// It was good when the configuration was read, and is too old now.
#[tokio::test]
async fn a_proof_that_expires_on_the_way_destroys_nothing() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    let may = async {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
        true
    };
    let volumes = owned.config().volumes();
    let result = setup.proxmox.destroy_if(&owned, &volumes, may).await;
    // It is proven again, then.
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    assert_eq!(setup.fake.destroyed(), [""; 0]);
}

#[tokio::test]
async fn a_proof_is_good_for_one_proxmox() {
    let setup = Setup::with_vm().await;
    let other = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();

    foreign(other.proxmox.stop(&owned).await);
    foreign(
        other
            .proxmox
            .destroy(&owned, &owned.config().volumes())
            .await,
    );

    assert_eq!(other.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn the_data_disk_cannot_be_replaced() {
    let setup = Setup::with_vm().await;
    let refused = async |change: Change| {
        let owned = setup.prove().await.unwrap();
        foreign(setup.proxmox.configure(&owned, &[change]).await);
    };
    refused(new_data_disk()).await;
    // Neither can it be the OS disk, or be dropped.
    refused(Change::OsVolume(volume(&disk(1)))).await;
    refused(Change::DropUnused {
        slot: "scsi1".into(),
        volume: volume(&disk(1)),
    })
    .await;
    refused(Change::OsFromTemplate {
        storage: storage(),
        template: volume(&disk(1)),
    })
    .await;
    refused(Change::Revert("scsi1".into())).await;
    // Somebody has detached it: it is still not lost to a new one.
    setup.fake.unset(VM, "scsi1");
    setup.fake.set(VM, "unused0", &disk(1));
    refused(new_data_disk()).await;
    setup.fake.unset(VM, "unused0");
    // Or it is only to be attached.
    setup.fake.set_pending(VM, "scsi1", &disk(1));
    let owned = setup.prove().await.unwrap();
    let result = setup.proxmox.configure(&owned, &[new_data_disk()]).await;
    assert!(foreign(result).contains("still pending"));
    refused(Change::Revert("scsi1".into())).await;

    assert_eq!(setup.fake.changes(), [""; 0]);
    assert_eq!(setup.fake.read(&disk(1)).unwrap(), b"data");
}

/// Every change there is, on a VM with nothing in the way, and what is sent.
#[tokio::test]
async fn no_change_but_the_new_disk_names_the_data_disk() {
    let setup = Setup::with_vm().await;
    setup.fake.unset(VM, "scsi1");
    setup.fake.set(VM, "unused3", &disk(5));
    let unused = volume(&disk(5));
    let sent = async |change: Change| {
        let before = setup.fake.changes().len();
        setup.configure(&[change]).await.unwrap();
        let changes = setup.fake.changes();
        assert_eq!(changes.len(), before + 1);
        changes[before].clone()
    };
    let address = "192.0.2.10".parse().unwrap();
    let gateway = "192.0.2.1".parse().unwrap();
    for (change, expected) in [
        (Change::Tags, format!(" tags={}", setup.tags())),
        (Change::Cores(4), " cores=4".into()),
        (Change::MemoryMib(4096), " memory=4096".into()),
        (
            Change::Net0 {
                mac: "BC:24:11:00:20:08".to_owned().try_into().unwrap(),
                bridge: BridgeName::new(BRIDGE).unwrap(),
            },
            " net0=virtio=BC:24:11:00:20:08,bridge=vmbr0,firewall=1".into(),
        ),
        (
            Change::IpConfig(IpConfig::Dhcp),
            " ipconfig0=ip=dhcp".into(),
        ),
        (
            Change::IpConfig(IpConfig::Static {
                address,
                prefix: 24,
                gateway,
            }),
            " ipconfig0=ip=192.0.2.10/24,gw=192.0.2.1".into(),
        ),
        (
            Change::NameServer(vec![gateway, address]),
            " nameserver=192.0.2.1 192.0.2.10".into(),
        ),
        (Change::OnBoot(false), " onboot=0".into()),
        (Change::Protection(false), " protection=0".into()),
        (
            Change::OsVolume(unused),
            format!(" scsi0={},discard=on", disk(5)),
        ),
        (
            os_from_template(),
            format!(" scsi0={STORAGE}:0,import-from={STORAGE}:base-9000-disk-0,discard=on"),
        ),
    ] {
        let call = sent(change).await;
        assert!(call.contains(&expected), "{call} | {expected}");
        assert!(call.contains(" digest="), "{call}");
        assert!(!call.contains("scsi1"), "{call}");
    }
    for slot in ["unused0", "unused1"] {
        let volume = volume(&setup.fake.volume(VM, slot).unwrap());
        let slot = slot.to_owned();
        let call = sent(Change::DropUnused { slot, volume }).await;
        assert!(!call.contains("scsi1"), "{call}");
    }
    let call = sent(new_data_disk()).await;
    assert!(
        call.contains(&format!(" scsi1={STORAGE}:20,discard=on")),
        "{call}"
    );
}

#[tokio::test]
async fn an_os_disk_is_replaced_and_put_back() {
    let setup = Setup::with_vm().await;

    assert_eq!(
        setup.configure(&[os_from_template()]).await,
        Ok(TaskState::Ok)
    );

    let owned = setup.prove().await.unwrap();
    let new = owned.config().volume("scsi0").unwrap().clone();
    assert_eq!(setup.fake.read(new.as_str()).unwrap(), b"template");
    assert_eq!(owned.config().unused["unused0"], volume(&disk(0)));
    assert_eq!(owned.config().volume("scsi1"), Some(&volume(&disk(1))));

    let back = Change::OsVolume(volume(&disk(0)));
    assert_eq!(setup.configure(&[back]).await, Ok(TaskState::Ok));

    let owned = setup.prove().await.unwrap();
    assert_eq!(owned.config().volume("scsi0"), Some(&volume(&disk(0))));
    assert_eq!(owned.config().unused["unused0"], new);
    assert_eq!(setup.fake.destroyed(), [""; 0]);
}

#[tokio::test]
async fn only_the_named_unused_volume_is_dropped() {
    let setup = Setup::with_vm().await;
    setup.fake.set(VM, "unused0", &disk(2));
    setup.fake.set(VM, "unused1", &disk(3));
    let drop = |slot: &str, number| Change::DropUnused {
        slot: slot.into(),
        volume: volume(&disk(number)),
    };
    for wrong in [drop("unused0", 3), drop("unused2", 2), drop("scsi0", 0)] {
        foreign(setup.configure(&[wrong]).await);
    }
    // A slot that has changed hands since the proof.
    let owned = setup.prove().await.unwrap();
    setup.fake.set(VM, "unused0", &disk(3));
    setup.fake.set(VM, "unused1", &disk(2));
    let result = setup.proxmox.configure(&owned, &[drop("unused0", 2)]).await;
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    // The same volume in a slot that is in use.
    setup.fake.set(VM, "scsi2", &disk(2));
    foreign(setup.configure(&[drop("unused1", 2)]).await);
    setup.fake.unset(VM, "scsi2");
    // Together with another disk's change, or while one is to come.
    foreign(
        setup
            .configure(&[drop("unused1", 2), os_from_template()])
            .await,
    );
    for pending in [2, 6] {
        setup.fake.set_pending(VM, "scsi2", &disk(pending));
        foreign(setup.configure(&[drop("unused1", 2)]).await);
    }
    assert_eq!(setup.fake.destroyed(), [""; 0]);

    let setup = Setup::with_vm().await;
    setup.fake.set(VM, "unused0", &disk(2));
    setup.fake.set(VM, "unused1", &disk(3));
    assert_eq!(
        setup.configure(&[drop("unused1", 3)]).await,
        Ok(TaskState::Ok)
    );

    assert_eq!(setup.fake.destroyed(), [disk(3)]);
    assert_eq!(setup.fake.volume(VM, "unused0"), Some(disk(2)));
}

#[tokio::test]
async fn a_changed_config_is_not_overwritten() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    setup.fake.set(VM, "cores", "7");

    let result = setup.proxmox.configure(&owned, &[Change::Cores(4)]).await;

    // Whoever asks once more looks at it again first.
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    assert_eq!(setup.fake.config(VM)["cores"], "7");
    assert_eq!(
        setup.configure(&[Change::Cores(4)]).await,
        Ok(TaskState::Ok)
    );
    assert_eq!(setup.fake.config(VM)["cores"], "4");
}

#[tokio::test]
async fn changes_that_contradict_each_other_are_refused() {
    let setup = Setup::with_vm().await;
    foreign(setup.configure(&[Change::Cores(1), Change::Cores(2)]).await);
    assert_eq!(setup.configure(&[]).await, Ok(TaskState::Ok));
    assert_eq!(setup.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn a_clone_is_hidden_until_it_is_ours() {
    let setup = Setup::new().await;
    // It runs until the second clone is asked for.
    setup.fake.next_task_waits_for("/clone ");
    let expected = &setup.expected;
    let described = description(expected.installation, expected.system);
    let clone = async |new: u32| {
        let new = vmid(new);
        let template = vmid(TEMPLATE);
        let proxmox = &setup.proxmox;
        proxmox
            .clone_template(template, new, "tc-1", &described, POOL)
            .await
    };

    let task = clone(VM).await.unwrap();

    // Taken, by a guest that cannot be seen; and the task is the template's.
    assert!(!setup.proxmox.is_free(vmid(VM)).await.unwrap());
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    let running = async |id| {
        setup
            .proxmox
            .running_tasks(&node(), vmid(id))
            .await
            .unwrap()
    };
    assert_eq!(running(TEMPLATE).await, std::slice::from_ref(&task));
    assert_eq!(running(VM).await, []);
    let twice = clone(VM).await;
    assert_eq!(twice, Err(NotOurs::Pve(PveError::Refused(500))));

    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert_eq!(running(TEMPLATE).await, []);
    let owned = setup
        .proxmox
        .prove(expected, Marks::TagsOrDescription)
        .await
        .unwrap();
    let os = owned.config().volume("scsi0").unwrap().as_str();
    assert_eq!(setup.fake.read(os).unwrap(), b"template");
    let mac = &owned.config().net0.as_ref().unwrap().mac;
    assert_ne!(mac.as_str(), "BC:24:11:00:00:00");
    foreign(setup.prove().await);
}

#[tokio::test]
async fn only_a_template_in_the_pool_is_cloned() {
    let setup = Setup::with_vm().await;
    setup.fake.add_container(OTHER, Some(POOL), "");
    setup.fake.set(OTHER, "template", "1");
    let clone = async |template| {
        let new = vmid(OTHER + 2);
        setup
            .proxmox
            .clone_template(vmid(template), new, "tc-1", "text", POOL)
            .await
    };
    foreign(clone(VM).await);
    foreign(clone(OTHER).await);
    foreign(clone(OTHER + 1).await);
    setup.fake.grant("/pool/other", "VM.Audit");
    setup.fake.move_to_pool(TEMPLATE, Some("other"));
    foreign(clone(TEMPLATE).await);
    assert_eq!(setup.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn a_failed_task_says_so_and_does_nothing() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    // After three questions about the template, and one about the VM.
    setup.fake.fail(setup.next_call(4), How::FailTask);
    let task = setup.proxmox.configure(&owned, &[os_from_template()]).await;
    let task = task.unwrap().unwrap();

    assert_eq!(setup.done(task).await, FAILED);
    assert_eq!(setup.fake.volume(VM, "scsi0"), Some(disk(0)));
}

#[tokio::test]
async fn a_vm_is_started_written_to_and_shut_down() {
    let setup = Setup::with_vm().await;
    let (seen, mut was_seen) = tokio::sync::mpsc::unbounded_channel();
    setup.fake.on_start(move |started| {
        let seen = seen.clone();
        async move {
            let content = started.file("/run/enrol.json").await;
            seen.send(content).unwrap();
            started.off.cancelled().await;
            seen.send("off".into()).unwrap();
        }
    });
    let proxmox = &setup.proxmox;
    let owned = setup.prove().await.unwrap();
    assert!(!proxmox.agent_ping(&owned).await.unwrap());
    assert_eq!(proxmox.power(&node(), vmid(VM)).await, Ok(Power::Stopped));

    setup.start().await;
    setup.agent_answers().await;
    // Everything that a form encodes, and nothing lost by it.
    let content = "{\"a\": \"+ &=%\u{e4}\n\"}";
    let owned = setup.prove().await.unwrap();
    let text = Zeroizing::new(content.to_owned());
    proxmox
        .agent_write(&owned, "/run/enrol.json", text)
        .await
        .unwrap();

    assert_eq!(proxmox.power(&node(), vmid(VM)).await, Ok(Power::Running));
    assert_eq!(soon(was_seen.recv()).await.unwrap(), content);
    assert!(!setup.fake.calls().join("\n").contains("+ &=%"));
    let long = Zeroizing::new("x".repeat(MAX_FILE + 1));
    let calls = setup.fake.calls().len();
    assert!(proxmox.agent_write(&owned, "/a", long).await.is_err());
    assert_eq!(setup.fake.calls().len(), calls);

    let minute = Duration::from_secs(60);
    setup.fake.ignore_shutdown(true);
    let task = proxmox.shutdown(&owned, minute).await.unwrap();
    assert_eq!(setup.done(task).await, FAILED);
    setup.fake.ignore_shutdown(false);
    let task = proxmox.shutdown(&owned, minute).await.unwrap();
    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert_eq!(soon(was_seen.recv()).await.unwrap(), "off");
    assert!(!setup.fake.is_running(VM));
}

#[tokio::test]
async fn destroying_takes_the_vm_and_its_own_volumes() {
    let setup = Setup::with_vm().await;
    setup.add(OTHER, Some(POOL), "somebody");
    // Named like a disk of the VM, but not in its configuration.
    setup
        .fake
        .add_guest(OTHER + 1, None, &[("scsi5", &disk(7))]);
    setup.fake.set(VM, "protection", "1");
    let owned = setup.prove().await.unwrap();
    let result = setup
        .proxmox
        .destroy(&owned, &owned.config().volumes())
        .await;
    assert!(matches!(result, Err(NotOurs::Pve(PveError::Refused(500)))));

    setup.configure(&[Change::Protection(false)]).await.unwrap();
    let owned = setup.prove().await.unwrap();
    let task = setup
        .proxmox
        .destroy(&owned, &owned.config().volumes())
        .await
        .unwrap();

    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert_eq!(setup.fake.destroyed(), [disk(0), disk(1)]);
    assert_eq!(setup.fake.guests(), [OTHER, OTHER + 1, TEMPLATE]);
    assert!(matches!(setup.prove().await, Err(NotOurs::Gone)));
}

fn dest(rule: &serde_json::Value) -> (&str, &str, &str) {
    let get = |name: &str| rule[name].as_str().unwrap_or("");
    (get("action"), get("dest"), get("dport"))
}

#[tokio::test]
async fn a_firewall_is_set_whole_each_time() {
    let setup = Setup::with_vm().await;
    let blocked = ["10.0.0.0/8", "192.168.0.0/16"];
    let firewall = Firewall {
        address: Some("192.0.2.10".parse().unwrap()),
        dns: Some(vec!["192.0.2.1".parse().unwrap()]),
        allowed: vec![Allowed {
            net: "192.168.7.20/32".parse().unwrap(),
            port: 443,
        }],
        blocked: blocked.map(|net| net.parse().unwrap()).into(),
    };
    for _ in 0..2 {
        let owned = setup.prove().await.unwrap();
        setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    }

    let set = setup.fake.firewall(VM);
    let rules: Vec<_> = set["rules"].as_array().unwrap().iter().map(dest).collect();
    assert_eq!(
        rules,
        [
            ("ACCEPT", "192.0.2.1", "53"),
            ("ACCEPT", "192.0.2.1", "53"),
            ("ACCEPT", "192.168.7.20/32", "443"),
            ("DROP", "10.0.0.0/8", ""),
            ("DROP", "192.168.0.0/16", ""),
            ("DROP", "::/0", ""),
        ]
    );
    for rule in set["rules"].as_array().unwrap() {
        assert_eq!(
            (&rule["type"], &rule["enable"]),
            (&json!("out"), &json!("1"))
        );
    }
    let expected = json!({
        "enable": "1", "policy_in": "DROP", "policy_out": "ACCEPT", "macfilter": "1",
        "ipfilter": "1", "dhcp": "0", "ndp": "0", "radv": "0",
    });
    assert_eq!(set["options"], expected);
    assert_eq!(set["ipset"], json!({ "ipfilter-net0": ["192.0.2.10"] }));

    let by_dhcp = Firewall {
        address: None,
        ..firewall
    };
    let set_to = async |firewall: &Firewall| {
        let owned = setup.prove().await.unwrap();
        setup.proxmox.set_firewall(&owned, firewall).await.unwrap();
        let set = setup.fake.firewall(VM);
        // Before all rules Proxmox lets DHCP through then, also to a server in
        // a blocked network.
        assert_eq!(set["options"]["dhcp"], "1");
        assert_eq!(set["options"]["ipfilter"], "0");
        assert_eq!(set["ipset"], json!({}));
        set["rules"].clone()
    };
    let rules = set_to(&by_dhcp).await;
    let rules: Vec<_> = rules.as_array().unwrap().iter().map(dest).collect();
    assert_eq!(rules[0], ("ACCEPT", "192.0.2.1", "53"));
    assert_eq!(rules[2], ("ACCEPT", "192.168.7.20/32", "443"));

    // Nobody says which DNS servers there are: none in a blocked network can
    // be reached, and those elsewhere can, as everything there.
    let unknown = Firewall {
        dns: None,
        ..by_dhcp
    };
    let rules = set_to(&unknown).await;
    let rules: Vec<_> = rules.as_array().unwrap().iter().map(dest).collect();
    assert_eq!(
        rules,
        [
            ("ACCEPT", "192.168.7.20/32", "443"),
            ("DROP", "10.0.0.0/8", ""),
            ("DROP", "192.168.0.0/16", ""),
            ("DROP", "::/0", ""),
        ]
    );
}

#[tokio::test]
async fn a_firewall_that_is_not_complete_lets_nothing_out() {
    let setup = Setup::with_vm().await;
    let firewall = Firewall {
        address: Some("192.0.2.10".parse().unwrap()),
        dns: None,
        allowed: vec![],
        blocked: vec!["10.0.0.0/8".parse().unwrap()],
    };
    let owned = setup.prove().await.unwrap();
    setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    // Once more: there is something to replace now, as in each round below.
    let before = setup.fake.calls().len();
    setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    let count = setup.fake.calls().len() - before;
    assert!(count > 5);

    // The first two calls may fail without harm: all is as it was.
    for number in 3..=count {
        let owned = setup.prove().await.unwrap();
        setup
            .fake
            .fail(setup.fake.calls().len() + number, How::Refuse(500));
        let result = setup.proxmox.set_firewall(&owned, &firewall).await;
        assert!(result.is_err(), "{number}");
        let policy = &setup.fake.firewall(VM)["options"]["policy_out"];
        assert_eq!(policy, "DROP", "{number}");
        setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    }
}

#[tokio::test]
async fn proxmox_may_be_away_for_a_while() {
    let fake = FakeProxmox::start().await;
    let proxmox = fake.client();
    fake.fail(2, How::Away(Duration::from_millis(200)));
    assert!(proxmox.version().await.is_ok());
    assert_eq!(proxmox.version().await, Err(PveError::Unreachable));
    assert_eq!(proxmox.version().await, Err(PveError::Unreachable));
    assert_eq!(fake.calls().len(), 2);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(proxmox.version().await.is_ok());
}

#[tokio::test]
async fn no_answer_is_waited_for_for_ever() {
    // Takes connections and says nothing.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((connection, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            open.push(connection);
        }
    });
    let token = ApiToken::parse(API_TOKEN).unwrap();
    let proxmox = Proxmox::new(&url.parse().unwrap(), None, &token).unwrap();
    tokio::time::pause();
    let started = tokio::time::Instant::now();

    let error = proxmox.version().await.unwrap_err();

    assert!(error.is_transient(), "{error:?}");
    assert!(started.elapsed() <= Duration::from_secs(21));
    assert!(accepted.load(Ordering::SeqCst) <= 1);
}

#[tokio::test]
async fn an_answer_that_never_ends_is_given_up_on() {
    let fake = FakeProxmox::start().await;
    let proxmox = fake.client();
    // So that there is a connection already.
    proxmox.version().await.unwrap();
    fake.answer(|_| {
        let nothing = futures_util::stream::pending::<Result<Vec<u8>, std::io::Error>>();
        Response::new(Body::from_stream(nothing))
    });
    tokio::time::pause();

    let answer = tokio::time::timeout(Duration::from_secs(21), proxmox.version()).await;

    assert_eq!(answer.expect("it hangs"), Err(PveError::TimedOut));
}

/// The fake is relied on by the tests of everything that is built on this.
#[tokio::test]
async fn the_fake_refuses_what_proxmox_refuses() {
    let setup = Setup::with_vm().await;
    let ca = reqwest::Certificate::from_pem(setup.fake.ca.as_bytes()).unwrap();
    let http = reqwest::Client::builder()
        .tls_certs_only([ca])
        .build()
        .unwrap();
    let send = async |method: &str, path: &str, token: &str, body: &'static str| {
        let url = format!("{}api2/json{path}", setup.fake.url);
        let request = http.request(method.parse().unwrap(), url).body(body);
        let request = request.header("authorization", format!("PVEAPIToken={token}"));
        request.send().await.unwrap().status().as_u16()
    };
    let config = format!("/nodes/{NODE}/qemu/{VM}/config");
    assert_eq!(send("GET", "/version", "tcw@pve!web=wrong", "").await, 401);
    assert_eq!(send("POST", &config, API_TOKEN, "corse=4").await, 400);
    let vm = format!("/nodes/{NODE}/qemu/{VM}");
    assert_eq!(send("DELETE", &vm, API_TOKEN, "purge=1").await, 501);
    setup.fake.set(VM, "lock", "backup");
    assert_eq!(send("POST", &config, API_TOKEN, "cores=4").await, 500);
    let before: BTreeMap<_, _> = setup.fake.config(VM);
    assert_eq!(before["cores"], "2");
}

fn no_firewall() -> Firewall {
    Firewall {
        address: None,
        dns: None,
        allowed: vec![],
        blocked: vec![],
    }
}

#[tokio::test]
async fn a_task_that_meets_a_lock_may_be_tried_again() {
    let setup = Setup::with_vm().await;
    let proxmox = &setup.proxmox;
    let minute = Duration::from_secs(60);
    // The lock file shows only in the task, whatever it is for.
    setup.fake.hold_lock(VM, true);
    assert_eq!(setup.configure(&[Change::Cores(4)]).await, Ok(WAITS));
    let owned = setup.prove().await.unwrap();
    for task in [
        proxmox.start(&owned).await,
        proxmox.shutdown(&owned, minute).await,
        proxmox.stop(&owned).await,
        proxmox.destroy(&owned, &owned.config().volumes()).await,
    ] {
        assert_eq!(setup.done(task.unwrap()).await, WAITS);
    }
    setup.fake.hold_lock(VM, false);

    // A backup writes its lock into the configuration, which shows in the call
    // that would change it, and otherwise in the task.
    setup.fake.set(VM, "lock", "backup");
    let result = setup.configure(&[Change::Cores(4)]).await;
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    let owned = setup.prove().await.unwrap();
    for task in [
        proxmox.start(&owned).await,
        proxmox.destroy(&owned, &owned.config().volumes()).await,
    ] {
        assert_eq!(setup.done(task.unwrap()).await, WAITS);
    }
    setup.fake.unset(VM, "lock");

    assert_eq!(setup.fake.destroyed(), [""; 0]);
    assert_eq!(setup.fake.config(VM)["cores"], "2");
    assert_eq!(
        setup.configure(&[Change::Cores(4)]).await,
        Ok(TaskState::Ok)
    );
    setup.start().await;
    setup.fake.set(VM, "lock", "backup");
    let owned = setup.prove().await.unwrap();
    let task = proxmox.stop(&owned).await.unwrap();
    assert_eq!(setup.done(task).await, WAITS);
    assert!(setup.fake.is_running(VM));
}

#[tokio::test]
async fn a_task_with_warnings_is_done() {
    let setup = Setup::with_vm().await;
    setup.fake.fail(setup.next_call(3), How::WarnTask);
    assert_eq!(
        setup.configure(&[Change::Cores(4)]).await,
        Ok(TaskState::Ok)
    );
    assert_eq!(setup.fake.config(VM)["cores"], "4");
}

#[tokio::test]
async fn a_protected_volume_is_kept_by_the_task() {
    let setup = Setup::with_vm().await;
    setup.fake.set(VM, "unused0", &disk(2));
    setup.fake.set(VM, "protection", "1");
    assert_eq!(
        setup.configure(&[drop_unused("unused0", 2)]).await,
        Ok(FAILED)
    );
    assert_eq!(setup.fake.destroyed(), [""; 0]);
    assert_eq!(setup.fake.volume(VM, "unused0"), Some(disk(2)));
}

#[tokio::test]
async fn a_change_to_a_disk_goes_alone() {
    let setup = Setup::with_vm().await;
    setup.fake.set(VM, "unused0", &disk(2));
    setup.fake.set(VM, "unused1", &disk(3));
    for change in [
        os_from_template(),
        Change::OsVolume(volume(&disk(2))),
        drop_unused("unused0", 2),
    ] {
        for other in [Change::Protection(false), drop_unused("unused1", 3)] {
            let reason = foreign(setup.configure(&[other, change.clone()]).await);
            assert!(reason.contains("by itself"), "{reason}");
        }
    }
    assert_eq!(setup.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn a_change_that_was_cut_off_is_seen_and_taken_back() {
    let setup = Setup::with_vm().await;
    let kill = || setup.fake.fail(setup.next_call(4), How::KillTask);
    // Three questions for the proof, one for the template, with its two
    // configurations, and whether the VM is off.
    let kill_copy = || setup.fake.fail(setup.next_call(7), How::KillTask);
    kill_copy();
    assert_eq!(setup.configure(&[os_from_template()]).await, Ok(FAILED));

    // The copy is made, and is still to come.
    let owned = setup.prove().await.unwrap();
    let config = owned.config();
    assert_eq!(config.pending, BTreeSet::from(["scsi0".to_owned()]));
    assert_eq!(config.volume("scsi0"), Some(&volume(&disk(0))));
    let copy = config.volume("scsi0 (pending)").unwrap().clone();
    assert!(config.volumes().contains(&copy));
    // No other disk is changed before that is settled.
    let reason = foreign(setup.configure(&[os_from_template()]).await);
    assert!(reason.contains("pending"), "{reason}");
    foreign(setup.configure(&[Change::Revert("scsi1".into())]).await);
    foreign(setup.configure(&[Change::Revert("unused0".into())]).await);

    let revert = [Change::Revert("scsi0".into())];
    assert_eq!(setup.configure(&revert).await, Ok(TaskState::Ok));

    let owned = setup.prove().await.unwrap();
    assert_eq!(owned.config().volume("scsi0"), Some(&volume(&disk(0))));
    assert_eq!(owned.config().unused["unused0"], copy);
    assert_eq!(owned.config().pending, BTreeSet::new());
    foreign(setup.configure(&revert).await);
    // The same for one that is put back.
    let back = [Change::OsVolume(copy.clone())];
    kill();
    assert_eq!(setup.configure(&back).await, Ok(FAILED));
    assert!(setup.prove().await.unwrap().config().unused.is_empty());
    assert_eq!(setup.configure(&revert).await, Ok(TaskState::Ok));
    assert_eq!(setup.configure(&back).await, Ok(TaskState::Ok));
    assert_eq!(setup.fake.volume(VM, "scsi0"), Some(copy.to_string()));
    assert_eq!(setup.fake.volume(VM, "unused0"), Some(disk(0)));
    assert_eq!(setup.fake.volume(VM, "scsi1"), Some(disk(1)));
    assert_eq!(setup.fake.destroyed(), [""; 0]);
}

/// What the way back is for: anything else makes the change.
#[tokio::test]
async fn what_was_cut_off_is_made_by_the_next_change_or_start() {
    let setup = Setup::with_vm().await;
    setup.fake.set_pending(VM, "scsi0", &disk(4));
    assert_eq!(
        setup.configure(&[Change::OnBoot(false)]).await,
        Ok(TaskState::Ok)
    );
    assert_eq!(setup.fake.volume(VM, "scsi0"), Some(disk(4)));

    setup.fake.set_pending(VM, "cores", "8");
    setup.start().await;
    assert_eq!(setup.fake.config(VM)["cores"], "8");
}

#[tokio::test]
async fn the_os_disk_of_a_running_vm_is_not_touched() {
    let setup = Setup::with_vm().await;
    setup.fake.set(VM, "unused0", &disk(2));
    // The listing says for a while that it is off.
    setup.fake.set_statistics(Statistics::Frozen);
    setup.start().await;
    let changes = setup.fake.changes().len();

    for change in [os_from_template(), Change::OsVolume(volume(&disk(2)))] {
        let reason = foreign(setup.configure(&[change]).await);
        assert!(reason.contains("off"), "{reason}");
    }

    // Neither is what was left pending taken back.
    setup.fake.set_pending(VM, "scsi0", &disk(2));
    foreign(setup.configure(&[Change::Revert("scsi0".into())]).await);

    assert_eq!(setup.fake.changes().len(), changes);
    assert_eq!(setup.fake.read(&disk(0)).unwrap(), b"os");
    // And that it runs once it is off.
    setup.fake.set_statistics(Statistics::Frozen);
    setup.fake.power_off(VM);
    for change in [
        Change::Revert("scsi0".into()),
        Change::OsVolume(volume(&disk(2))),
    ] {
        assert_eq!(setup.configure(&[change]).await, Ok(TaskState::Ok));
    }
    assert_eq!(setup.fake.volume(VM, "scsi0"), Some(disk(2)));
}

#[tokio::test]
async fn an_os_disk_is_copied_from_the_template_only() {
    let setup = Setup::with_vm().await;
    setup.add(OTHER, Some(POOL), "somebody");
    let base = |id: u32, number: u32| format!("{STORAGE}:base-{id}-disk-{number}");
    // A template that the token does not see, and one that is none any more.
    let template = [("template", "1"), ("scsi0", &*base(OTHER + 1, 0))];
    setup.fake.add_guest(OTHER + 1, None, &template);
    let former = [("scsi0", &*base(OTHER + 2, 0))];
    setup.fake.add_guest(OTHER + 2, Some(POOL), &former);
    let linked = format!("{}/vm-{OTHER}-disk-0", base(TEMPLATE, 0));

    for wrong in [
        format!("{STORAGE}:vm-{OTHER}-disk-1"),
        base(OTHER + 1, 0),
        base(OTHER + 2, 0),
        base(TEMPLATE, 1),
        base(OTHER + 3, 0),
        linked,
    ] {
        let change = Change::OsFromTemplate {
            storage: storage(),
            template: volume(&wrong),
        };
        foreign(setup.configure(&[change]).await);
    }
    assert_eq!(setup.fake.changes(), [""; 0]);
}

#[tokio::test]
async fn a_template_is_known_by_its_configuration() {
    let setup = Setup::with_vm().await;
    for statistics in [Statistics::Missing, Statistics::Frozen] {
        setup.fake.set_statistics(statistics);
        let clone = |template| {
            let new = vmid(OTHER);
            let proxmox = &setup.proxmox;
            proxmox.clone_template(vmid(template), new, "tc-1", "text", POOL)
        };
        let task = clone(TEMPLATE).await.unwrap();
        assert_eq!(setup.done(task).await, TaskState::Ok);
        setup.fake.remove(OTHER);
        // And one that has become a template is no VM of ours, whatever the
        // listing says.
        assert!(setup.prove().await.is_ok());
        setup.fake.set(VM, "template", "1");
        let reason = foreign(setup.prove().await);
        assert!(reason.contains("template"), "{reason}");
        setup.fake.unset(VM, "template");
    }
}

#[tokio::test]
async fn a_vm_that_is_being_destroyed_is_hidden_and_then_gone() {
    let setup = Setup::with_vm().await;
    // Long enough for what is looked at in between, also on a slow machine.
    let part = Duration::from_secs(1);
    setup.fake.tasks_take(part);
    let owned = setup.prove().await.unwrap();
    let volumes = owned.config().volumes();
    let task = setup.proxmox.destroy(&owned, &volumes).await.unwrap();
    until(|| !setup.fake.destroyed().is_empty()).await;

    // First still in the pool, with nothing that shows whose it was.
    assert_eq!(setup.fake.config(VM)["lock"], "destroyed");
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    tokio::time::sleep(part + part / 10).await;
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    assert_eq!(setup.fake.guests(), [VM, TEMPLATE]);

    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert!(matches!(setup.prove().await, Err(NotOurs::Gone)));
}

#[tokio::test]
async fn a_vm_that_goes_while_it_is_looked_at_is_no_refusal() {
    let setup = Setup::with_vm().await;
    // Between the listing and the configuration.
    let next = setup.next_call(1);
    setup
        .fake
        .meanwhile(next, |fake| fake.move_to_pool(VM, None));
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    setup.fake.move_to_pool(VM, Some(POOL));
    let next = setup.next_call(1);
    setup.fake.meanwhile(next, |fake| fake.remove(VM));
    assert!(matches!(setup.prove().await, Err(NotOurs::Gone)));
    // Something else is wrong.
    setup.add(VM, Some(POOL), &setup.tags());
    setup.fake.fail(setup.next_call(1), How::Refuse(500));
    let result = setup.prove().await;
    assert!(matches!(result, Err(NotOurs::Pve(PveError::Refused(500)))));
}

#[tokio::test]
async fn only_what_was_agreed_on_is_destroyed() {
    let setup = Setup::with_vm().await;
    let known = BTreeSet::from([volume(&disk(0)), volume(&disk(1))]);
    let destroy = async |owned: &Owned| setup.proxmox.destroy(owned, &known).await;

    // Attached after the proof, in each way that would destroy it.
    let owned = setup.prove().await.unwrap();
    for slot in ["scsi2", "unused0"] {
        setup.fake.set(VM, slot, &disk(2));
        let reason = foreign(destroy(&owned).await);
        assert!(reason.contains("disks"), "{reason}");
        setup.fake.unset(VM, slot);
    }
    setup.fake.set_pending(VM, "scsi2", &disk(2));
    foreign(destroy(&owned).await);
    // Known to nobody but the proof.
    let owned = setup.prove().await.unwrap();
    foreign(destroy(&owned).await);
    setup.fake.remove(VM);
    setup.add(VM, Some(POOL), &setup.tags());
    // One that is missing, and one that cannot be named.
    setup.fake.unset(VM, "scsi1");
    foreign(destroy(&setup.prove().await.unwrap()).await);
    setup.fake.set(VM, "scsi1", &disk(1));
    setup.fake.set(VM, "scsi3", "/dev/sdb,size=1G");
    foreign(destroy(&setup.prove().await.unwrap()).await);
    setup.fake.unset(VM, "scsi3");
    // The same disks, but another configuration: to be looked at again.
    let owned = setup.prove().await.unwrap();
    setup.fake.set(VM, "tags", "somebody");
    let result = destroy(&owned).await;
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    assert_eq!(setup.fake.changes(), [""; 0]);

    setup.fake.set(VM, "tags", &setup.tags());
    setup.fake.set(VM, "ide2", "none,media=cdrom");
    let before = setup.fake.destroyed();
    let task = destroy(&setup.prove().await.unwrap()).await.unwrap();
    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert_eq!(setup.fake.destroyed()[before.len()..], [disk(0), disk(1)]);
}

#[tokio::test]
async fn a_destroyed_vm_is_in_no_backup_job() {
    let setup = Setup::with_vm().await;
    setup.fake.add_backup_job(VM);
    setup.fake.add_backup_job(OTHER);
    let owned = setup.prove().await.unwrap();
    let volumes = owned.config().volumes();
    let task = setup.proxmox.destroy(&owned, &volumes).await.unwrap();
    assert_eq!(setup.done(task).await, TaskState::Ok);
    assert_eq!(setup.fake.backup_jobs(), [OTHER]);
}

#[tokio::test]
async fn a_configuration_is_read_in_one_piece() {
    let setup = Setup::with_vm().await;
    // Between the two questions, another disk for one that was to come.
    let next = setup.next_call(2);
    setup
        .fake
        .meanwhile(next, |fake| fake.set(VM, "scsi0", &disk(5)));
    let owned = setup.prove().await.unwrap();
    assert_eq!(owned.config().volume("scsi0"), Some(&volume(&disk(5))));
    assert_eq!(owned.config().volume("scsi0 (pending)"), None);

    // One that changes all the time.
    for question in [2, 4, 6] {
        let next = setup.next_call(question);
        let cores = format!("1{question}");
        setup
            .fake
            .meanwhile(next, move |fake| fake.set(VM, "cores", &cores));
    }
    let result = setup.prove().await;
    assert!(matches!(result, Err(NotOurs::Pve(PveError::TimedOut))));
}

#[tokio::test]
async fn a_proof_is_as_old_as_its_first_question() {
    let setup = Setup::with_vm().await;
    // So that there is a connection already.
    setup.prove().await.unwrap();
    let next = setup.next_call(0);
    setup.fake.fail(next, How::Late(Duration::from_secs(12)));
    tokio::time::pause();
    let owned = setup.prove().await.unwrap();
    let reason = foreign(setup.proxmox.start(&owned).await);
    assert!(reason.contains("too long ago"), "{reason}");
}

#[tokio::test]
async fn a_firewall_does_not_take_for_ever() {
    let setup = Setup::with_vm().await;
    let owned = setup.prove().await.unwrap();
    let late = How::Late(Duration::from_secs(8));
    setup.fake.fail_from(setup.next_call(0), late);
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let result = setup.proxmox.set_firewall(&owned, &no_firewall()).await;
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    assert!(started.elapsed() <= Duration::from_secs(21));
}

#[tokio::test]
async fn a_firewall_that_somebody_else_changes_stays_closed() {
    let setup = Setup::with_vm().await;
    let firewall = Firewall {
        blocked: vec!["10.0.0.0/8".parse().unwrap()],
        ..no_firewall()
    };
    let owned = setup.prove().await.unwrap();
    setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    let before = setup.fake.calls().len();
    setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    let calls = setup.fake.calls()[before..].to_vec();
    let find = |what: &str| calls.iter().rposition(|call| call.starts_with(what));
    let base = format!("/nodes/{NODE}/qemu/{VM}/firewall");

    // While the rules are replaced.
    let first = find(&format!("DELETE {base}/rules")).unwrap();
    setup.fake.meanwhile(setup.next_call(first), |fake| {
        fake.set_firewall_option(VM, "enable", "0")
    });
    let result = setup.proxmox.set_firewall(&owned, &firewall).await;
    assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)));
    setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();

    // Another VM has the number by now, or an admin is at it.
    for what in [
        format!("PUT {base}/options"),
        format!("DELETE {base}/rules"),
    ] {
        let at = setup.next_call(find(&what).unwrap());
        let is_rule = what.contains("rules");
        setup.fake.meanwhile(at, move |fake| match is_rule {
            true => fake.set_firewall_rule(VM, "10.9.0.0/16"),
            false => fake.set_firewall_option(VM, "log_level_out", "info"),
        });
        let result = setup.proxmox.set_firewall(&owned, &firewall).await;
        assert_eq!(result, Err(NotOurs::Pve(PveError::TimedOut)), "{what}");
        let policy = &setup.fake.firewall(VM)["options"]["policy_out"];
        assert_eq!(policy, "DROP", "{what}");
        setup.proxmox.set_firewall(&owned, &firewall).await.unwrap();
    }
}

#[tokio::test]
async fn a_network_card_stays_in_its_vlan() {
    let setup = Setup::with_vm().await;
    let mac = "BC:24:11:00:20:08";
    let change = Change::Net0 {
        mac: mac.to_owned().try_into().unwrap(),
        bridge: BridgeName::new("vmbr1").unwrap(),
    };
    for vlan in ["", ",tag=50", ",trunks=5;10-12", ",tag=7,trunks=8"] {
        let old = format!("virtio={mac},bridge=vmbr0{vlan}");
        setup.fake.set(VM, "net0", &old);
        let done = setup.configure(std::slice::from_ref(&change)).await;
        assert_eq!(done, Ok(TaskState::Ok));
        let new = format!("virtio={mac},bridge=vmbr1,firewall=1{vlan}");
        assert_eq!(setup.fake.config(VM)["net0"], new);
    }
    // Better none than another one.
    for odd in [",tag=x", ",tag=0", ",tag=4095", ",trunks=a"] {
        let old = format!("virtio={mac},bridge=vmbr0{odd}");
        setup.fake.set(VM, "net0", &old);
        foreign(setup.configure(std::slice::from_ref(&change)).await);
    }
}

/// By the datacenter's `next-id`, in each way that it can refuse a number.
#[tokio::test]
async fn a_number_that_is_refused_is_not_free_and_nobody_s() {
    let rules: [fn(&FakeProxmox); 3] = [
        |fake| fake.enforce_unique_vmids(),
        |fake| fake.enforce_vmid_range(VM + 1..VM + 9),
        |fake| fake.enforce_vmid_range(100..VM),
    ];
    for rule in rules {
        let setup = Setup::with_vm().await;
        rule(&setup.fake);
        // While there is one, it is there, seen or not.
        assert!(setup.proxmox.exists(vmid(VM)).await.unwrap());
        setup.fake.move_to_pool(VM, None);
        assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
        setup.fake.move_to_pool(VM, Some(POOL));

        let owned = setup.prove().await.unwrap();
        let volumes = owned.config().volumes();
        let task = setup.proxmox.destroy(&owned, &volumes).await.unwrap();
        assert_eq!(setup.done(task).await, TaskState::Ok);

        // Gone for good, but not to be had again.
        assert!(matches!(setup.prove().await, Err(NotOurs::Gone)));
        assert!(!setup.proxmox.exists(vmid(VM)).await.unwrap());
        assert!(!setup.proxmox.is_free(vmid(VM)).await.unwrap());
        let number = setup.proxmox.number(vmid(VM)).await;
        assert_eq!(number, Ok(Number::Forbidden));
    }
}

#[tokio::test]
async fn a_storage_for_disks_may_name_them_in_two_ways() {
    let fake = FakeProxmox::start().await;
    for (content, holds_disks) in [
        ("images,rootdir", true),
        ("vm-vol", true),
        ("iso, vm-vol", true),
        ("iso,vm-state,ct-vol,backup", false),
        ("", false),
    ] {
        fake.set_storage_content(content);
        let state = fake.client().storage(&node(), &storage()).await.unwrap();
        assert_eq!(state.holds_disks, holds_disks, "{content}");
    }
}

/// What the tests of later steps would otherwise never notice.
#[tokio::test]
async fn the_fake_does_to_disks_what_proxmox_does() {
    let setup = Setup::with_vm().await;
    let ca = reqwest::Certificate::from_pem(setup.fake.ca.as_bytes()).unwrap();
    let http = reqwest::Client::builder().tls_certs_only([ca]);
    let http = http.build().unwrap();
    let send = async |method: &str, path: &str, body: &str| {
        let vm = format!("{}api2/json/nodes/{NODE}/qemu/{VM}", setup.fake.url);
        let request = http.request(method.parse().unwrap(), vm + path);
        let request = request.header("authorization", format!("PVEAPIToken={API_TOKEN}"));
        let answer = request.body(body.to_owned()).send().await.unwrap();
        let answer = answer.bytes().await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        let task = Upid::new(answer["data"].as_str().unwrap()).unwrap();
        setup.done(task).await
    };
    // Disks are pulled from a running VM, which does not survive it.
    setup.fake.set(VM, "unused0", &disk(2));
    setup.start().await;
    setup.agent_answers().await;
    let body = format!("scsi0={}&cores=4", disk(2));
    assert_eq!(send("POST", "/config", &body).await, TaskState::Ok);
    assert_eq!(setup.fake.volume(VM, "scsi0"), Some(disk(2)));
    assert_eq!(setup.fake.volume(VM, "unused0"), Some(disk(0)));
    assert_eq!(setup.fake.read(&disk(0)).unwrap(), TORN);
    let owned = setup.prove().await.unwrap();
    assert!(!setup.proxmox.agent_ping(&owned).await.unwrap());
    // Cores wait.
    assert_eq!(setup.fake.config(VM)["cores"], "2");
    assert_eq!(setup.fake.pending(VM)["cores"], "4");
    setup.fake.power_off(VM);

    // Half of the settings are left, and the next change makes them.
    setup.fake.unset(VM, "protection");
    setup.fake.fail(setup.next_call(0), How::KillTask);
    let body = "memory=512&onboot=1&protection=1&tags=x";
    assert_eq!(send("POST", "/config", body).await, FAILED);
    let left: Vec<String> = setup.fake.pending(VM).into_keys().collect();
    assert_eq!(left, ["cores", "memory", "onboot"]);
    assert_eq!(send("POST", "/config", "name=x").await, TaskState::Ok);
    assert_eq!(setup.fake.config(VM)["memory"], "512");
    assert_eq!(setup.fake.pending(VM).len(), 0);

    // What is destroyed halfway is still there.
    setup.fake.fail(setup.next_call(0), How::KillTask);
    assert_eq!(send("DELETE", "?purge=1", "").await, FAILED);
    assert_eq!(setup.fake.destroyed(), [disk(0)]);
    assert_eq!(setup.fake.volume(VM, "scsi1"), Some(disk(1)));
}

#[tokio::test]
async fn a_clone_that_is_killed_stays_hidden() {
    let setup = Setup::new().await;
    setup.fake.fail(setup.next_call(3), How::KillTask);
    let proxmox = &setup.proxmox;
    let task = proxmox
        .clone_template(vmid(TEMPLATE), vmid(VM), "tc-1", "text", POOL)
        .await
        .unwrap();
    assert_eq!(setup.done(task).await, FAILED);
    assert!(matches!(setup.prove().await, Err(NotOurs::Hidden)));
    let running = proxmox.running_tasks(&node(), vmid(TEMPLATE)).await;
    assert_eq!(running, Ok(vec![]));
}
