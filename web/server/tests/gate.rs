//! What the gate of the live test lets through, and what not. Each call that is
//! refused here would be done without the gate, or be refused by nobody but the
//! fake.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use url::Url;
use uuid::Uuid;

mod common;

use common::gate::{is_rollback_of, Behind, Gate, Meddle, Rules, MOST_VMS};
use common::https::Https;
use common::journal::{Journal, MADE};
use common::machine::until;
use common::proxmox::{
    FakeProxmox, API_TOKEN, BRIDGE, NODE, POOL, STORAGE, TEMPLATE, TEMPLATE_HAS,
};

/// Somebody else's guests: one that the rules forbid, and one in the range.
const THEIRS: u32 = 7110;
const IN_RANGE: u32 = 7250;
const FORM: &str = "application/x-www-form-urlencoded";
const CLONE: &str = "/nodes/node1/qemu/9000/clone";
const ADDRESS: &str = "ipconfig0=ip%3D192.0.2.50%2F24%2Cgw%3D192.0.2.1";
const DIGEST: &str = "0123456789abcdef0123456789abcdef01234567";

fn rules() -> Rules {
    let rules = json!({
        "node": NODE, "pool": POOL, "template_vmid": TEMPLATE,
        "storage": STORAGE, "bridge": BRIDGE,
        "vmid_first": 7200, "vmid_last": 7299, "forbidden_vmids": [THEIRS],
        "network": "192.0.2.0/24", "gateway": "192.0.2.1",
        "addresses": ["192.0.2.50"], "forbidden_addresses": ["192.0.2.60"],
        "most_vms": 2,
    });
    Rules::read(&rules.to_string()).unwrap()
}

/// A gate, and the directory with its file.
async fn gate(url: &Url, ca: &str) -> (Gate, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let journal = Journal::open(directory.path(), url, NODE, POOL).unwrap();
    let behind = Behind {
        url: url.clone(),
        ca: ca.into(),
        token: API_TOKEN.into(),
    };
    let mut gate = Gate::open(rules(), behind, journal).await;
    gate.unclear_for = Duration::from_millis(50);
    (gate, directory)
}

/// With guests of others.
async fn before_a_fake() -> (FakeProxmox, Gate, tempfile::TempDir) {
    let fake = FakeProxmox::start().await;
    fake.tasks_take(Duration::from_millis(2));
    for vmid in [THEIRS, IN_RANGE] {
        let disk = format!("local-zfs:vm-{vmid}-disk-0,size=8G");
        fake.add_guest(vmid, Some(POOL), &[("scsi0", &*disk)]);
    }
    let (gate, directory) = gate(&fake.url, &fake.ca).await;
    (fake, gate, directory)
}

/// Sends just these bytes, which no client would make different, and gives the
/// status. 0 if there is no answer.
async fn send(gate: &Gate, method: &str, path: &str, body: &str, kind: &str) -> u16 {
    let mut roots = RootCertStore::empty();
    let ca = CertificateDer::from_pem_slice(gate.ca.as_bytes()).unwrap();
    roots.add(ca).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let port = gate.url.port().unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await;
    let mut tls = tls.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-type: {kind}\r\n\
         content-length: {}\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    // It may be cut off.
    let _ = tls.read_to_end(&mut answer).await;
    let answer = String::from_utf8_lossy(&answer);
    let status = answer.split(' ').nth(1).unwrap_or("0");
    status.parse().unwrap()
}

async fn call(gate: &Gate, method: &str, path: &str, form: &str) -> u16 {
    send(gate, method, &format!("/api2/json{path}"), form, FORM).await
}

fn clone(new: u32) -> String {
    let description = triple_c_web::proxmox::description(
        Uuid::nil(),
        triple_c_web::systems::SystemId(Uuid::from_u128(new.into())),
    );
    let description = description.replace(' ', "+");
    format!("newid={new}&name=tc-1&description={description}&pool={POOL}&full=0")
}

async fn clones(fake: &FakeProxmox, gate: &Gate, new: u32) {
    assert_eq!(call(gate, "POST", CLONE, &clone(new)).await, 200);
    until(|| fake.config(new).contains_key("scsi0")).await;
}

/// Refused by the gate, noted, and nothing changed.
async fn refused(fake: &FakeProxmox, gate: &Gate, method: &str, path: &str, form: &str) {
    let path = format!("/api2/json{path}");
    refused_as(fake, gate, method, &path, form, FORM).await;
}

async fn refused_as(
    fake: &FakeProxmox,
    gate: &Gate,
    method: &str,
    path: &str,
    form: &str,
    kind: &str,
) {
    let case = format!("{method} {path} {kind} {form}");
    let (changes, before) = (fake.changes().len(), gate.refused().len());
    assert_eq!(send(gate, method, path, form, kind).await, 403, "{case}");
    assert_eq!(gate.refused().len(), before + 1, "{case}");
    assert_eq!(fake.changes().len(), changes, "{case}");
}

fn vmids(gate: &Gate) -> Vec<u32> {
    gate.made().iter().map(|vm| vm.vmid).collect()
}

/// What the file names.
fn noted(directory: &tempfile::TempDir) -> Vec<u64> {
    let text = std::fs::read_to_string(directory.path().join(MADE)).unwrap();
    let content: Value = serde_json::from_str(&text).unwrap();
    let vms = content["vms"].as_array().unwrap().iter();
    vms.map(|vm| vm["vmid"].as_u64().unwrap()).collect()
}

#[tokio::test]
async fn what_is_not_on_the_list_is_refused() {
    let (fake, gate, _directory) = before_a_fake().await;
    let calls = fake.calls().len();
    let good = clone(7200);
    let swapped = |from: &str, to: &str| {
        assert!(good.contains(from));
        good.replace(from, to)
    };
    let with = |more: &str| format!("{good}&{more}");
    for (method, path, form) in [
        ("GET", "/nodes/node1/qemu/7110/config", ""),
        // Snapshots only of VMs for tests, and what one has kept only of the service's.
        ("GET", "/nodes/node1/qemu/7110/snapshot", ""),
        ("GET", "/nodes/node1/qemu/9000/snapshot", ""),
        ("GET", "/nodes/other/qemu/7200/snapshot", ""),
        ("GET", "/nodes/node1/qemu/7200/snapshot?a=b", ""),
        ("GET", "/nodes/node1/qemu/7200/snapshot/nightly/config", ""),
        (
            "GET",
            "/nodes/node1/qemu/7110/snapshot/tcw00000000000000000000000000000abc/config",
            "",
        ),
        (
            "GET",
            "/nodes/node1/qemu/9000/snapshot/tcw00000000000000000000000000000abc/config",
            "",
        ),
        (
            "POST",
            "/nodes/node1/qemu/7250/snapshot",
            "snapname=nightly",
        ),
        (
            "POST",
            "/nodes/node1/qemu/7250/snapshot",
            "snapname=tcw00000000000000000000000000000abc&vmstate=0&description=x",
        ),
        (
            "POST",
            "/nodes/node1/qemu/7250/snapshot/tcw00000000000000000000000000000abc/rollback",
            "",
        ),
        (
            "DELETE",
            "/nodes/node1/qemu/7250/snapshot/tcw00000000000000000000000000000abc",
            "",
        ),
        (
            "GET",
            "/nodes/node1/tasks?source=active&limit=500&vmid=7110",
            "",
        ),
        ("GET", "/nodes/node1/tasks?source=active&limit=500", ""),
        ("GET", "/cluster/nextid?vmid=7110", ""),
        ("GET", "/cluster/resources", ""),
        ("GET", "/cluster/backup", ""),
        ("GET", "/access/users", ""),
        ("GET", "/nodes/node1/storage/local-zfs/content", ""),
        (
            "GET",
            "/nodes/other/tasks?source=active&limit=500&vmid=7200",
            "",
        ),
        ("GET", "/nodes/node1/lxc/7200/config", ""),
        ("GET", "/nodes/node1/qemu/07200/config", ""),
        ("GET", "/nodes/node1/qemu/%37200/config", ""),
        ("GET", "/version?a=b", ""),
        ("GET", "/version", "a=b"),
        ("PATCH", "/version", ""),
        (
            "DELETE",
            "/nodes/node1/qemu/7110?purge=1&destroy-unreferenced-disks=0",
            "",
        ),
        ("POST", "/nodes/node1/qemu/7110/status/stop", ""),
        // In the range, but not made by this run.
        (
            "DELETE",
            "/nodes/node1/qemu/7250?purge=1&destroy-unreferenced-disks=0",
            "",
        ),
        ("POST", "/nodes/node1/qemu/7250/config", "cores=1"),
        ("POST", "/nodes/node1/qemu/7250/status/stop", ""),
        (
            "DELETE",
            "/nodes/node1/qemu/9000?purge=1&destroy-unreferenced-disks=0",
            "",
        ),
        ("POST", "/nodes/node1/qemu/9000/config", "protection=0"),
        ("PUT", "/pools/tcw", "vms=7110"),
        ("POST", "/nodes/node1/qemu", "vmid=7200"),
        ("PUT", "/cluster/options", "next-id=1"),
        // Clones.
        ("POST", "/nodes/other/qemu/9000/clone", &*good),
        ("POST", "/nodes/node1/qemu/7250/clone", &good),
        ("POST", &format!("{CLONE}?{good}"), ""),
        ("POST", CLONE, &swapped("newid=7200", "newid=7199")),
        ("POST", CLONE, &swapped("newid=7200", "newid=7300")),
        ("POST", CLONE, &swapped("newid=7200", "newid=7110")),
        ("POST", CLONE, &swapped("newid=7200", "newid=07200")),
        ("POST", CLONE, &swapped(POOL, "other")),
        ("POST", CLONE, &swapped("full=0", "full=1")),
        ("POST", CLONE, &swapped("&full=0", "")),
        ("POST", CLONE, &swapped("Triple-C", "Another")),
        ("POST", CLONE, &with("newid=7201")),
        ("POST", CLONE, &with("target=other")),
        ("POST", CLONE, &with("%6eewid=7201")),
    ] {
        refused(&fake, &gate, method, path, form).await;
    }
    for path in ["/version", "/api2/extjs/version", "/api2/json"] {
        refused_as(&fake, &gate, "GET", path, "", FORM).await;
    }
    assert_eq!(fake.calls().len(), calls);
    assert_eq!(vmids(&gate), [0; 0]);
}

/// Dots and other characters that are encoded, wherever a path has a place.
#[tokio::test]
async fn no_path_leads_elsewhere() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let calls = fake.calls().len();
    let destroy = "purge=1&destroy-unreferenced-disks=0";
    for dots in ["..", "%2e%2e", "%2E.", ".%2e", "%252e%252e"] {
        let up = [dots; 3].join("/");
        let ours = "/nodes/node1/qemu/7200";
        for (method, path) in [
            ("GET", format!("/nodes/node1/tasks/{dots}/qemu/7110/config")),
            ("GET", format!("/nodes/node1/tasks/{dots}/status")),
            (
                "GET",
                format!("/nodes/node1/tasks/{dots}%2fqemu%2f7110/status"),
            ),
            ("GET", format!("{ours}/{dots}/7110/config")),
            ("POST", format!("{ours}/{dots}/7110/status/start")),
            (
                "POST",
                format!("{ours}/firewall/tasks/{up}/7110/status/start"),
            ),
            ("DELETE", format!("{ours}/{dots}/7110?{destroy}")),
            (
                "DELETE",
                format!("{ours}/firewall/tasks/{up}/7110?{destroy}"),
            ),
        ] {
            refused(&fake, &gate, method, &path, "").await;
        }
    }
    for path in [
        "/nodes/node1/qemu/7200%2fconfig",
        "/nodes/node1/qemu/7200/config%00",
        "/nodes/node1/qemu/7200//config",
        "/nodes/node1/qemu/7200/config/",
        "/nodes/node1/qemu/7200/./config",
        "/nodes/node1/qemu/7200\\config",
        "/nodes/node1/tasks/UPID%3Anot+one/status",
        "/nodes/node1/tasks/7110/status",
    ] {
        refused(&fake, &gate, "GET", path, "").await;
    }
    assert_eq!(fake.calls().len(), calls);

    // A task may be asked for, encoded or not.
    let task = "UPID:node1:000ABCDE:00000001:6B2A0000:qmclone:9000:tcw@pve!web:";
    for name in [
        task.to_owned(),
        task.replace(':', "%3A").replace('@', "%40"),
    ] {
        let path = format!("/nodes/node1/tasks/{name}/status");
        assert_eq!(call(&gate, "GET", &path, "").await, 200, "{name}");
    }
}

#[tokio::test]
async fn a_vm_of_ours_gets_only_what_it_may() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let one = "/nodes/node1/qemu/7200";
    let (config, start) = (format!("{one}/config"), format!("{one}/status/start"));
    let of_config = [
        "ipconfig0=ip%3Ddhcp",
        "ipconfig0=ip%3D192.0.2.60%2F24%2Cgw%3D192.0.2.1",
        "ipconfig0=ip%3D192.0.2.50%2F16%2Cgw%3D192.0.2.1",
        "ipconfig0=ip%3D192.0.2.50%2F24%2Cgw%3D192.0.2.9",
        "ipconfig0=ip%3D192.0.2.50%2F24%2Cgw%3D192.0.2.1%2Cip6%3Dauto",
        "ipconfig0=ip%3D192.0.2.050%2F24%2Cgw%3D192.0.2.1",
        "ipconfig1=ip%3D192.0.2.50%2F24%2Cgw%3D192.0.2.1",
        "nameserver=192.0.2.9",
        "net0=virtio%3DBC:24:11:00:00:01%2Cbridge%3Dvmbr0",
        "net0=virtio%3DBC:24:11:00:00:01%2Cbridge%3Dvmbr9%2Cfirewall%3D1",
        "net0=virtio%3DBC:24:11:00:00:01%2Cbridge%3Dvmbr0%2Cfirewall%3D1%2Ctag%3D5",
        "net0=virtio%3DBC:24:11:00:00:01%2Cbridge%3Dvmbr0%2Cfirewall%3D0",
        "scsi0=local-zfs:0%2Cimport-from%3Dlocal-zfs:vm-7110-disk-0",
        "scsi0=local-zfs:0%2Cimport-from%3Dlocal-zfs:base-9001-disk-0",
        "scsi0=local-zfs:0%2Cimport-from%3D%2Fdev%2Fsda",
        "scsi0=local-zfs:0%2Cssd%3D1%2Cimport-from%3Dlocal-zfs:vm-7110-disk-0",
        "scsi0=local-zfs:0%2Cimport-from%3Dlocal-zfs:base-9000-disk-0%2Cimport-from%3Dx:y",
        "scsi0=local-zfs:vm-7110-disk-0",
        "scsi0=local-zfs:vm-72000-disk-0",
        "scsi0=other:vm-7200-disk-0",
        "scsi0=file%3Dlocal-zfs:vm-7110-disk-0",
        "scsi1=local-zfs:vm-7110-disk-0",
        "scsi1=local-zfs:vm-7200-disk-0",
        "scsi1=local-zfs:21",
        "scsi1=other:1",
        "scsi1=local-zfs:1%2Cfile%3Dlocal-zfs:vm-7110-disk-0",
        "scsi1=%2Fdev%2Fsda",
        "scsi2=local-zfs:1",
        "ide2=local-zfs:vm-7110-cloudinit%2Cmedia%3Dcdrom",
        "hostpci0=0000:01:00.0",
        "args=-snapshot",
        "hookscript=local:snippets%2Fx",
        "delete=ipconfig0",
        "delete=scsi1",
        "delete=unused0%2Cscsi1",
        "revert=net0",
        "force=1",
        "skiplock=1",
        "cores=5",
        "cores=0",
        "cores=1&cores=2",
        "cores=1&c%6fres=2",
        "cores",
        "cores=1;scsi1=local-zfs:vm-7110-disk-0",
        "cores=1%3Bscsi1%3Dlocal-zfs:vm-7110-disk-0",
        "cores=1&scsi1=local-zfs:1;a=b",
        "cores=1%0Ascsi1:x",
        "cores=1 ",
        "memory=8193",
        "onboot=1",
        "protection=2",
        "tags=triple-c",
        "=1",
    ];
    for form in of_config {
        let form = format!("digest={DIGEST}&{form}");
        refused(&fake, &gate, "POST", &config, &form).await;
    }
    refused(&fake, &gate, "POST", &config, "cores=1").await;
    refused(
        &fake,
        &gate,
        "PUT",
        &config,
        &format!("digest={DIGEST}&cores=1"),
    )
    .await;
    refused(&fake, &gate, "POST", &format!("{config}?cores=1"), "").await;
    let json = r#"{"ipconfig0":"ip=192.0.2.60/24"}"#;
    let path = format!("/api2/json{config}");
    refused_as(&fake, &gate, "POST", &path, json, "application/json").await;
    refused_as(&fake, &gate, "POST", &path, "cores=1", "text/plain").await;

    let options = "enable=1&policy_in=DROP&policy_out=ACCEPT&macfilter=1&ipfilter=1&dhcp=0&ndp=0\
                   &radv=0&digest=ab";
    let file = "file=%2Frun%2Ftriple-c%2Fenrol%2Fenrol.json&content=x&encode=1";
    let rule = "type=out&action=ACCEPT&enable=1&dest=0.0.0.0%2F0";
    for (method, path, form) in [
        ("DELETE", "", ""),
        ("DELETE", "?purge=1&destroy-unreferenced-disks=1", ""),
        (
            "DELETE",
            "?purge=1&destroy-unreferenced-disks=0&skiplock=1",
            "",
        ),
        ("DELETE", "?purge=1&destroy-unreferenced-disks=0", "a=b"),
        ("POST", "/move_disk", "disk=scsi0"),
        ("POST", "/unlink", "idlist=scsi1"),
        ("POST", "/snapshot", "snapname=nightly"),
        ("POST", "/snapshot/nightly/rollback", ""),
        ("PUT", "/snapshot/nightly/config", "description=x"),
        ("DELETE", "/snapshot/nightly", ""),
        ("POST", "/clone", "newid=7201"),
        ("POST", "/status/reset", ""),
        ("POST", "/status/stop", "skiplock=1"),
        ("POST", "/status/shutdown", "timeout=601"),
        ("POST", "/status/shutdown", "timeout=60&forceStop=1"),
        ("POST", "/agent/exec", "command=sh"),
        (
            "POST",
            "/agent/file-write",
            &file.replace("enrol.json", "x"),
        ),
        (
            "PUT",
            "/firewall/options",
            &options.replace("enable=1", "enable=0"),
        ),
        (
            "PUT",
            "/firewall/options",
            &options.replace("ipfilter=1", "ipfilter=0"),
        ),
        (
            "PUT",
            "/firewall/options",
            &options.replace("dhcp=0", "dhcp=1"),
        ),
        (
            "POST",
            "/firewall/rules",
            &rule.replace("type=out", "type=in"),
        ),
        (
            "POST",
            "/firewall/rules",
            &rule.replace("0.0.0.0%2F0", "%2Bset"),
        ),
        ("DELETE", "/firewall/rules/1?digest=ab", ""),
        ("POST", "/firewall/ipset", "name=other"),
        ("POST", "/firewall/ipset/ipfilter-net0", "cidr=192.0.2.60"),
        (
            "POST",
            "/firewall/ipset/ipfilter-net0",
            "cidr=192.0.2.0%2F24",
        ),
    ] {
        refused(&fake, &gate, method, &format!("{one}{path}"), form).await;
    }

    let snapshots = format!("{one}/snapshot");
    assert_eq!(call(&gate, "GET", &snapshots, "").await, 200);

    // On, it would take what it has. That a change was asked for is not enough.
    refused(&fake, &gate, "POST", &start, "").await;
    let stale = call(
        &gate,
        "POST",
        &config,
        &format!("digest={DIGEST}&{ADDRESS}"),
    )
    .await;
    assert_eq!(stale, 500);
    refused(&fake, &gate, "POST", &start, "").await;
    fake.set(7200, "ipconfig0", "ip=192.0.2.50/24,gw=192.0.2.1");
    refused(&fake, &gate, "POST", &start, "").await;
    let card = "virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1";
    fake.set(7200, "net0", card);
    fake.set_pending(7200, "ipconfig0", "ip=dhcp");
    refused(&fake, &gate, "POST", &start, "").await;
    fake.set_pending(7200, "ipconfig0", "ip=192.0.2.50/24,gw=192.0.2.1");
    // It has no data disk.
    refused(&fake, &gate, "POST", &start, "").await;
    fake.set(7200, "scsi1", "local-zfs:vm-7200-disk-1,size=1G");
    assert_eq!(call(&gate, "POST", &start, "").await, 200);
}

/// What the storage can do is asked of a VM for tests only, and only that.
#[tokio::test]
async fn whether_there_can_be_snapshots_may_be_asked() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let of = |vmid: u32, query: &str| format!("/nodes/node1/qemu/{vmid}/feature{query}");
    let asks = of(7200, "?feature=snapshot");
    assert_eq!(call(&gate, "GET", &asks, "").await, 200);
    for path in [
        of(7200, ""),
        of(7200, "?feature=clone"),
        of(7200, "?feature=snapshot&snapname=nightly"),
        of(9000, "?feature=snapshot"),
        of(7110, "?feature=snapshot"),
    ] {
        refused(&fake, &gate, "GET", &path, "").await;
    }
}

#[test]
fn only_the_task_of_ones_own_rollback_is_stopped() {
    let is_ours = |task: &str| is_rollback_of(task, "node1", 7200, "tcw@pve!web=not-a-real-secret");
    let task = "UPID:node1:000ABCDE:00000001:6B2A0000:qmrollback:7200:tcw@pve!web:";
    assert!(is_ours(task));
    for (from, to) in [
        ("node1", "node2"),
        ("qmrollback", "qmsnapshot"),
        ("7200", "7201"),
        ("tcw@pve!web", "tcw@pve!other"),
        ("tcw@pve!web", "root@pam"),
        ("tcw@pve!web:", "tcw@pve!web"),
        ("UPID", "PID"),
        ("7200", "7200:7200"),
    ] {
        assert!(!is_ours(&task.replace(from, to)), "{to}");
    }
    assert!(!is_rollback_of(
        &task.replace("tcw@pve!web", ""),
        "node1",
        7200,
        ""
    ));
}

/// The task of a rollback is stopped by the gate itself, if the test wants that. Nobody can ask for it, of whatever task.
#[tokio::test]
async fn a_rollback_can_be_cut_off() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let ours = "tcw00000000000000000000000000000abc";
    let snapshots = "/nodes/node1/qemu/7200/snapshot";
    let taken = format!("snapname={ours}&vmstate=0&description=Taken+by+Triple-C.");
    assert_eq!(call(&gate, "POST", snapshots, &taken).await, 200);
    until(|| fake.is_idle()).await;
    fake.set(7200, "vmgenid", "11111111-2222-4333-8444-555555555555");
    let generation = || fake.config(7200)["vmgenid"].clone();
    let before = generation();
    let back = format!("{snapshots}/{ours}/rollback");
    let has_ended = |count: usize| {
        let all = gate.rollbacks();
        all.len() == count && all.iter().all(|one| one.ended.is_some())
    };

    // One that nobody meddles with, whose lock may be gone before the gate looks.
    assert_eq!(call(&gate, "POST", &back, "").await, 200);
    until(|| has_ended(1)).await;
    let first = gate.rollbacks()[0].clone();
    assert_eq!((first.stopped, &*first.ended.unwrap().1), (None, "OK"));
    let changed = generation();
    assert_ne!(changed, before);

    gate.meddle(Meddle::Stop(Duration::from_millis(50)));
    fake.next_task_waits_to_be_stopped();
    assert_eq!(call(&gate, "POST", &back, "").await, 200);
    until(|| has_ended(2)).await;
    let second = gate.rollbacks()[1].clone();
    assert!(second.stopped.unwrap() >= Duration::from_millis(50));
    assert_eq!(second.ended.unwrap().1, "received interrupt");
    assert_eq!(fake.config(7200)["lock"], "rollback");
    assert_eq!(generation(), changed);
    fake.unlock(7200);

    // Only the next one. The answer to the third is lost, and Proxmox does it all the same.
    gate.meddle(Meddle::LoseAnswer);
    assert_eq!(call(&gate, "POST", &back, "").await, 0);
    until(|| has_ended(3)).await;
    assert_eq!(gate.rollbacks()[2].stopped, None);
    assert_eq!(call(&gate, "POST", &back, "").await, 200);
    until(|| has_ended(4)).await;
    assert_eq!(gate.rollbacks()[3].stopped, None);
    assert_eq!(gate.starts(), 0);

    let calls = fake.calls();
    let stops = calls
        .iter()
        .filter(|call| call.starts_with("DELETE /nodes/node1/tasks/"));
    let stops: Vec<_> = stops.collect();
    assert_eq!(stops.len(), 1);
    assert!(stops[0].contains(":qmrollback:7200:"), "{stops:?}");
    // The service has no such call, also not for its own.
    let task = stops[0].strip_prefix("DELETE ").unwrap().trim();
    refused(&fake, &gate, "DELETE", task, "").await;
    refused(&fake, &gate, "DELETE", &task.replace(':', "%3A"), "").await;
    // Nor does the gate stop one of another VM, if Proxmox should name that.
    let task = task.rsplit('/').next().unwrap().replace(":7200:", ":7201:");
    let before = fake.calls().len();
    let stop = gate.clone();
    stop.stop(3, 7200, task, Instant::now(), Duration::ZERO)
        .await;
    assert_eq!(fake.calls().len(), before);
}

/// Only the service's own, never with memory, and `force` only for one that Proxmox
/// says was never complete.
#[tokio::test]
async fn only_snapshots_of_the_service_are_let_through() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let snapshots = "/nodes/node1/qemu/7200/snapshot";
    let ours = "tcw00000000000000000000000000000abc";
    let (one, taken) = (
        format!("{snapshots}/{ours}"),
        format!("snapname={ours}&vmstate=0&description=Taken+by+Triple-C."),
    );
    let has = |name: &str| fake.snapshots(7200).contains_key(name);
    for form in [
        taken.replace("vmstate=0", "vmstate=1"),
        taken.replace("&vmstate=0", ""),
        taken.replace("&description=Taken+by+Triple-C.", ""),
        taken.replace(ours, "nightly"),
        taken.replace(ours, &ours[..34]),
        taken.replace(ours, &format!("{ours}0")),
        taken.replace("abc", "ABC"),
        taken.replace("abc", "xyz"),
        taken.replace("tcw", "abc"),
        format!("{taken}&start=1"),
    ] {
        refused(&fake, &gate, "POST", snapshots, &form).await;
    }
    assert_eq!(call(&gate, "POST", snapshots, &taken).await, 200);
    until(|| has(ours) && fake.is_idle()).await;
    fake.take_snapshot(7200, "nightly");

    let kept = format!("{one}/config");
    assert_eq!(call(&gate, "GET", &kept, "").await, 200);
    refused(&fake, &gate, "GET", &format!("{kept}?a=b"), "").await;
    refused(&fake, &gate, "PUT", &kept, "description=x").await;
    refused(&fake, &gate, "GET", &one, "").await;
    let nightly = format!("{snapshots}/nightly");
    let back = format!("{one}/rollback");
    refused(&fake, &gate, "POST", &format!("{nightly}/rollback"), "").await;
    refused(&fake, &gate, "POST", &back, "start=1").await;
    refused(&fake, &gate, "DELETE", &nightly, "").await;
    refused(&fake, &gate, "DELETE", &format!("{one}?force=0"), "").await;
    // One that is complete, one that is not listed, and one that was complete.
    let forced = format!("{one}?force=1");
    refused(&fake, &gate, "DELETE", &forced, "").await;
    refused(&fake, &gate, "DELETE", &forced.replace("abc", "abd"), "").await;
    fake.remove_snapshot(7200, "nightly");
    assert_eq!(call(&gate, "POST", &back, "").await, 200);
    until(|| fake.is_idle()).await;
    fake.cut_next_task_after(0);
    assert_eq!(call(&gate, "DELETE", &one, "").await, 200);
    until(|| fake.is_idle()).await;
    fake.unlock(7200);
    refused(&fake, &gate, "DELETE", &forced, "").await;
    assert_eq!(call(&gate, "DELETE", &one, "").await, 200);
    until(|| !has(ours) && fake.is_idle()).await;

    fake.cut_next_task_after(0);
    assert_eq!(call(&gate, "POST", snapshots, &taken).await, 200);
    until(|| has(ours) && fake.is_idle()).await;
    // Locked, it may still be at work, and become complete. That is not remembered.
    assert_eq!(fake.snapshots(7200)[ours]["snapstate"], "prepare");
    refused(&fake, &gate, "DELETE", &forced, "").await;
    fake.unlock(7200);
    fake.cut_next_task_after(0);
    assert_eq!(call(&gate, "DELETE", &one, "").await, 200);
    until(|| fake.is_idle()).await;
    fake.unlock(7200);
    refused(&fake, &gate, "DELETE", &forced, "").await;
    // By hand, as an administrator would.
    fake.remove_snapshot(7200, ours);

    fake.cut_next_task_after(0);
    assert_eq!(call(&gate, "POST", snapshots, &taken).await, 200);
    until(|| has(ours) && fake.is_idle()).await;
    fake.unlock(7200);
    // That one is not complete says nothing of another.
    refused(&fake, &gate, "DELETE", &forced.replace("abc", "abd"), "").await;
    // If that is cut off, Proxmox says only that it is being deleted. The gate knows
    // more, but not of another.
    fake.cut_next_task_after(0);
    assert_eq!(call(&gate, "DELETE", &forced, "").await, 200);
    until(|| fake.is_idle()).await;
    fake.unlock(7200);
    assert_eq!(fake.snapshots(7200)[ours]["snapstate"], "delete");
    refused(&fake, &gate, "DELETE", &forced.replace("abc", "abd"), "").await;
    assert_eq!(call(&gate, "DELETE", &forced, "").await, 200);
    until(|| !has(ours) && fake.is_idle()).await;
    // One that Proxmox failed to take, and was cut off while it tidied up. Only the one
    // task that was asked for says so.
    let space = "out of space";
    fake.set(7200, "scsi1", "local-zfs:vm-7200-disk-1,size=1G");
    for (abc, is_known) in [
        ("abe", true),
        ("abf", false),
        ("ab0", false),
        ("ab1", false),
    ] {
        let [ours, taken, one] = [ours, &taken, &one].map(|text| text.replace("abc", abc));
        fake.fail_and_cut_next_snapshot(1, space, 1);
        assert_eq!(call(&gate, "POST", snapshots, &taken).await, 200);
        until(|| has(&ours) && fake.is_idle()).await;
        assert_eq!(fake.snapshots(7200)[&ours]["snapstate"], "delete");
        fake.unlock(7200);
        match abc {
            // It was asked for twice.
            "abf" => {
                call(&gate, "POST", snapshots, &taken).await;
                until(|| fake.is_idle()).await;
            }
            // Somebody has begun to delete it.
            "ab0" => {
                fake.cut_next_task_after(0);
                assert_eq!(call(&gate, "DELETE", &one, "").await, 200);
                until(|| fake.is_idle()).await;
                fake.unlock(7200);
            }
            "ab1" => fake.forget_tasks(),
            _ => {}
        }
        let forced = format!("{one}?force=1");
        match is_known {
            true => {
                assert_eq!(call(&gate, "DELETE", &forced, "").await, 200);
                until(|| !has(&ours) && fake.is_idle()).await;
            }
            false => {
                refused(&fake, &gate, "DELETE", &forced, "").await;
                fake.remove_snapshot(7200, &ours);
            }
        }
    }
    fake.unset(7200, "scsi1");
    // Nor of a complete one, whatever it has seen of the name.
    fake.take_snapshot(7200, ours);
    refused(&fake, &gate, "DELETE", &forced, "").await;
}

/// On, a VM takes whatever it has, also what nobody asked for.
#[tokio::test]
async fn a_vm_starts_only_with_what_a_system_has() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let start = "/nodes/node1/qemu/7200/status/start";
    for (name, value) in [
        ("ipconfig0", "ip=192.0.2.50/24,gw=192.0.2.1"),
        ("net0", "virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1"),
        ("nameserver", "192.0.2.1"),
        ("onboot", "0"),
        ("protection", "1"),
        ("scsi1", "local-zfs:vm-7200-disk-1,iothread=1,size=1G"),
    ] {
        fake.set(7200, name, value);
    }
    let good = fake.config(7200);
    let added = ["nameserver", "onboot", "protection", "scsi1"];
    let mut has = TEMPLATE_HAS.to_vec();
    has.retain(|name| *name != "template");
    has.extend(added);
    has.sort();
    assert_eq!(good.keys().map(String::as_str).collect::<Vec<_>>(), has);

    let theirs = "local-zfs:vm-7110-disk-0,size=8G";
    for (name, value) in [
        ("net1", "virtio=BC:24:11:00:00:02,bridge=vmbr0,firewall=1"),
        ("ipconfig1", "ip=dhcp"),
        ("hostpci0", "0000:01:00.0"),
        ("usb0", "host=1234:5678"),
        ("virtiofs0", "dirid=home"),
        ("args", "-snapshot"),
        ("hookscript", "local:snippets/x"),
        ("cicustom", "network=local:snippets/x"),
        ("onboot", "1"),
        ("parent", "nightly"),
        ("serial0", "/dev/ttyS0"),
        ("nameserver", "192.0.2.9"),
        ("scsi0", theirs),
        ("scsi1", theirs),
        ("scsi1", "/dev/sda"),
        ("scsi3", theirs),
        ("scsi3", "local-zfs:vm-7200-disk-3"),
        ("unused0", "local-zfs:vm-7110-disk-0"),
        ("ide2", "local-zfs:vm-7110-cloudinit,media=cdrom"),
        ("ide2", "local-zfs:vm-7200-cloudinit"),
        ("something", "1"),
    ] {
        for is_pending in [false, true] {
            match is_pending {
                true => fake.set_pending(7200, name, value),
                false => fake.set(7200, name, value),
            }
            refused(&fake, &gate, "POST", start, "").await;
            let good: Vec<(&str, &str)> = good.iter().map(|(k, v)| (&**k, &**v)).collect();
            fake.add_guest(7200, Some(POOL), &good);
        }
    }
    for name in ["ipconfig0", "net0", "scsi0", "scsi1"] {
        fake.unset(7200, name);
        refused(&fake, &gate, "POST", start, "").await;
        fake.set(7200, name, &good[name]);
    }
    // After a new OS there is the old one, and a disk may wait to be put in.
    fake.set(7200, "unused0", "local-zfs:base-9000-disk-0/vm-7200-disk-0");
    fake.unset(7200, "scsi1");
    fake.set_pending(7200, "scsi1", &good["scsi1"]);
    fake.set(7200, "parent", "tcw00000000000000000000000000000abc");
    assert_eq!(call(&gate, "POST", start, "").await, 200);
}

/// The OS disk is replaced around it, and it goes only with its VM.
#[tokio::test]
async fn a_data_disk_stays_where_it_is() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let one = "/nodes/node1/qemu/7200";
    let (config, start) = (format!("{one}/config"), format!("{one}/status/start"));
    let form = |change: &str| format!("digest={DIGEST}&{change}");
    // What is let through fails for its digest, and changes nothing.
    let passes = async |change: &str| {
        let status = call(&gate, "POST", &config, &form(change)).await;
        assert_eq!(status, 500, "{change}");
    };
    let (data, old) = ("local-zfs:vm-7200-disk-1", "local-zfs:vm-7200-disk-5");
    let copy = "scsi0=local-zfs:0%2Cimport-from%3Dlocal-zfs:base-9000-disk-0";
    fake.set(7200, "unused0", old);
    // None yet, so there may be one, and whatever is unused may go.
    for change in ["scsi1=local-zfs:10", copy, "delete=unused0"] {
        passes(change).await;
    }

    fake.set(7200, "scsi1", &format!("{data},size=10G"));
    let put_back = format!("scsi0={old}");
    for change in [copy, &put_back, "delete=unused0", "revert=scsi0"] {
        passes(change).await;
    }
    let as_os = format!("scsi0={data}%2Cssd%3D1");
    // Proxmox takes both for the same.
    let other_name = "local-zfs:base-9000-disk-0/vm-7200-disk-1";
    let as_os_too = format!("scsi0={other_name}");
    for name in [data, other_name] {
        fake.set(7200, "unused1", name);
        for change in ["scsi1=local-zfs:10", &as_os, &as_os_too, "delete=unused1"] {
            refused(&fake, &gate, "POST", &config, &form(change)).await;
        }
    }
    fake.unset(7200, "unused1");
    // Nor may a disk go that was not made for this VM, or one that is not there.
    for theirs in [
        "local-zfs:vm-7110-disk-0",
        "other:vm-7200-disk-6",
        "/dev/sdb",
    ] {
        fake.set(7200, "unused1", theirs);
        refused(&fake, &gate, "POST", &config, &form("delete=unused1")).await;
    }
    fake.unset(7200, "unused1");
    refused(&fake, &gate, "POST", &config, &form("delete=unused1")).await;
    // With all else that a start needs, so that only the data disk is in its way.
    fake.set(7200, "ipconfig0", "ip=192.0.2.50/24,gw=192.0.2.1");
    let card = "virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1";
    fake.set(7200, "net0", card);
    assert_eq!(call(&gate, "POST", &start, "").await, 200);
    until(|| fake.is_running(7200)).await;
    fake.power_off(7200);
    // Out of its slot, or about to be, nothing goes near a disk.
    let elsewhere: [&dyn Fn(); 4] = [
        &|| {
            fake.unset(7200, "scsi1");
            fake.set(7200, "unused0", data);
        },
        &|| fake.set(7200, "scsi1", "local-zfs:vm-7200-disk-7"),
        &|| {
            fake.set(7200, "scsi1", data);
            fake.set_pending(7200, "scsi1", "local-zfs:vm-7200-disk-7");
        },
        &|| fake.set_pending(7200, "scsi1", ""),
    ];
    for meddle in elsewhere {
        meddle();
        // Any change makes what is pending.
        for change in [
            "scsi1=local-zfs:10",
            copy,
            &put_back,
            "delete=unused0",
            "onboot=0",
            "protection=1",
        ] {
            refused(&fake, &gate, "POST", &config, &form(change)).await;
        }
        refused(&fake, &gate, "POST", &start, "").await;
    }
    let destroy = format!("{one}?purge=1&destroy-unreferenced-disks=0");
    assert_eq!(call(&gate, "DELETE", &destroy, "").await, 200);
}

/// Its answer to the clone was clear, and later somebody removed the VM and has
/// the VMID.
#[tokio::test]
async fn a_vm_that_took_the_place_of_ours_is_not_changed() {
    let (fake, gate, _directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    let one = "/nodes/node1/qemu/7200";
    let destroy = format!("{one}?purge=1&destroy-unreferenced-disks=0");
    let ours = fake.config(7200)["description"].clone();
    fake.remove(7200);
    for theirs in [&[][..], &[("description", "somebody's")]] {
        fake.add_guest(7200, Some(POOL), theirs);
        refused(&fake, &gate, "POST", &format!("{one}/status/stop"), "").await;
        refused(&fake, &gate, "DELETE", &destroy, "").await;
    }
    fake.set(7200, "description", &ours);
    assert_eq!(call(&gate, "DELETE", &destroy, "").await, 200);
}

/// Something between here and Proxmox may answer as if all were well.
#[tokio::test]
async fn only_proxmox_says_that_a_vm_is_gone() {
    let (fake, gate, directory) = before_a_fake().await;
    clones(&fake, &gate, 7200).await;
    for said in [
        "<html>welcome</html>",
        "",
        "{}",
        r#"{"data":null}"#,
        r#"{"data":"7201"}"#,
        r#"{"data":true}"#,
    ] {
        fake.answer(move |_| Response::new(Body::from(said)));
        assert!(gate.gone(7200).await.is_err(), "{said}");
        assert_eq!(noted(&directory), [7200], "{said}");
    }
    for said in [r#"{"data":"7200"}"#, r#"{"data":7200}"#] {
        fake.answer(move |_| Response::new(Body::from(said)));
        assert_eq!(gate.gone(7200).await, Ok(()), "{said}");
    }

    // Nor is that the answer to a clone.
    fake.answer(|_| Response::new(Body::from("<html>welcome</html>")));
    assert_eq!(call(&gate, "POST", CLONE, &clone(7201)).await, 200);
    assert!(gate
        .made()
        .iter()
        .any(|vm| vm.vmid == 7201 && !vm.is_answered));
}

/// The limit is for all of a run, not for a time.
#[tokio::test]
async fn a_run_makes_two_vms() {
    let (fake, gate, directory) = before_a_fake().await;
    // Proxmox says that somebody has it: then it is not ours.
    assert_eq!(call(&gate, "POST", CLONE, &clone(IN_RANGE)).await, 500);
    assert_eq!(vmids(&gate), [0; 0]);
    assert_eq!(noted(&directory), [0; 0]);
    refused(
        &fake,
        &gate,
        "POST",
        "/nodes/node1/qemu/7250/status/stop",
        "",
    )
    .await;

    clones(&fake, &gate, 7200).await;
    refused(&fake, &gate, "POST", CLONE, &clone(7200)).await;
    clones(&fake, &gate, 7201).await;
    assert_eq!(gate.made().len(), MOST_VMS);
    assert_eq!(noted(&directory), [7200, 7201]);
    refused(&fake, &gate, "POST", CLONE, &clone(7202)).await;

    // It is forgotten only once Proxmox has no such guest, and then it is not
    // ours any more.
    assert!(gate.gone(7201).await.is_err());
    assert_eq!(noted(&directory), [7200, 7201]);
    fake.remove(7201);
    assert_eq!(gate.gone(7201).await, Ok(()));
    assert_eq!(noted(&directory), [7200]);
    fake.add_guest(7201, Some(POOL), &[]);
    refused(
        &fake,
        &gate,
        "POST",
        "/nodes/node1/qemu/7201/status/stop",
        "",
    )
    .await;
    refused(&fake, &gate, "POST", CLONE, &clone(7202)).await;

    assert!(fake.guests().contains(&THEIRS) && fake.guests().contains(&IN_RANGE));
}

/// Whatever does not say for certain that the VM was not made counts as made.
#[tokio::test]
async fn a_clone_without_a_clear_answer_counts_as_made() {
    for (status, message, is_made) in [
        (596, "", true),
        (500, "got no worker upid - start worker failed", true),
        (
            500,
            "unable to create VM 7201: config file already exists",
            true,
        ),
        (
            400,
            "unable to create VM 7200: config file already exists",
            true,
        ),
        (
            500,
            "unable to create VM 7200: config file already exists",
            false,
        ),
    ] {
        let (https, asked) = (Https::listen().await, Arc::new(AtomicUsize::new(0)));
        let (url, ca, count) = (https.url.clone(), https.ca.clone(), asked.clone());
        https.serve(
            || false,
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                let body = json!({ "data": null, "message": message }).to_string();
                let mut response = Response::new(Body::from(body));
                *response.status_mut() = StatusCode::from_u16(status).unwrap();
                async { Ok(response) }
            },
        );
        let (gate, directory) = gate(&url, &ca).await;
        assert_eq!(call(&gate, "POST", CLONE, &clone(7200)).await, status);
        let expected = if is_made { vec![7200] } else { vec![] };
        assert_eq!(vmids(&gate), expected, "{status} {message}");
        assert_eq!(
            noted(&directory).len(),
            expected.len(),
            "{status} {message}"
        );
        for new in 7210..7216 {
            call(&gate, "POST", CLONE, &clone(new)).await;
        }
        // Two clones, or the first that was not made and two more.
        assert_eq!(asked.load(Ordering::SeqCst), 3 - expected.len());
    }
}

/// The VMID of such a clone may be somebody else's after all, and so may one
/// that an earlier run used.
#[tokio::test]
async fn a_vm_that_may_be_anothers_has_to_say_that_it_is_ours() {
    let (fake, first, directory) = before_a_fake().await;
    fake.lose_answer_to("/clone", Duration::ZERO);
    assert_eq!(call(&first, "POST", CLONE, &clone(7200)).await, 0);
    until(|| fake.config(7200).contains_key("scsi0")).await;
    let stop = "/nodes/node1/qemu/7200/status/stop";
    let ours = fake.config(7200)["description"].clone();
    fake.set(7200, "description", "somebody's");
    refused(&fake, &first, "POST", stop, "").await;
    fake.set(7200, "description", &ours);
    assert_eq!(call(&first, "POST", stop, "").await, 200);

    first.close();
    // As if Proxmox had answered.
    let file = directory.path().join(MADE);
    let text = std::fs::read_to_string(&file).unwrap();
    let text = text.replace("\"is_answered\": false", "\"is_answered\": true");
    std::fs::write(&file, text).unwrap();
    let journal = Journal::open(directory.path(), &fake.url, NODE, POOL).unwrap();
    let behind = Behind {
        url: fake.url.clone(),
        ca: fake.ca.clone(),
        token: API_TOKEN.into(),
    };
    let again = Gate::reopen(rules(), behind, journal).await;
    refused(&fake, &again, "POST", CLONE, &clone(7201)).await;
    fake.set(7200, "description", "somebody's");
    refused(&fake, &again, "POST", stop, "").await;
    fake.set(7200, "description", &ours);
    assert_eq!(call(&again, "POST", stop, "").await, 200);
}

/// It may still come.
#[tokio::test]
async fn a_clone_without_an_answer_is_not_gone_at_once() {
    let (fake, mut gate, directory) = before_a_fake().await;
    // Longer than any machine needs to come to the question.
    gate.unclear_for = Duration::from_secs(3600);
    fake.answer(|_| {
        let mut response = Response::new(Body::from("{}"));
        *response.status_mut() = StatusCode::BAD_GATEWAY;
        response
    });
    assert_eq!(call(&gate, "POST", CLONE, &clone(7200)).await, 502);
    let calls = fake.calls().len();
    fake.answer(|_| Response::new(Body::from(r#"{"data":"7200"}"#)));
    let early = tokio::time::timeout(Duration::from_millis(100), gate.gone(7200));
    assert!(early.await.is_err());
    assert_eq!((fake.calls().len(), noted(&directory).len()), (calls, 1));
    gate.unclear_for = Duration::from_millis(50);
    assert_eq!(gate.gone(7200).await, Ok(()));
    assert_eq!(noted(&directory), [0; 0]);
}

/// If this process is killed then, the VM is known.
#[tokio::test]
async fn a_clone_is_noted_before_it_is_sent() {
    let https = Https::listen().await;
    let (url, ca) = (https.url.clone(), https.ca.clone());
    let (gate, directory) = gate(&url, &ca).await;
    let file = directory.path().join(MADE);
    let (seen, at) = (Arc::new(std::sync::Mutex::new(String::new())), file.clone());
    let noted = seen.clone();
    https.serve(
        || false,
        move |_| {
            *noted.lock().unwrap() = std::fs::read_to_string(&at).unwrap();
            async { Ok(Response::new(Body::from("{}"))) }
        },
    );
    assert_eq!(call(&gate, "POST", CLONE, &clone(7200)).await, 200);
    let seen: Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
    assert_eq!(seen["vms"][0]["vmid"], 7200);
    assert_eq!(seen["vms"][0]["system"], json!(Uuid::from_u128(7200)));
    assert_eq!(seen["vms"][0]["is_answered"], false);

    // Without a place to write it there is no clone.
    drop(directory);
    assert_eq!(call(&gate, "POST", CLONE, &clone(7201)).await, 403);
    assert_eq!(vmids(&gate), [7200]);
}

/// Not even if a mistake got past the rules.
#[tokio::test]
async fn the_token_is_not_sent_without_tls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let ca = common::https::certificate("x").2;
    let (gate, _directory) = gate(&Url::parse(&url).unwrap(), &ca).await;
    assert_eq!(call(&gate, "GET", "/version", "").await, 0);
    let connected = tokio::time::timeout(Duration::from_millis(50), listener.accept());
    assert!(connected.await.is_err());
}

#[tokio::test]
async fn an_answer_with_the_token_is_not_passed_on() {
    let (fake, gate, _directory) = before_a_fake().await;
    assert_eq!(call(&gate, "GET", "/version", "").await, 200);
    fake.answer(|seen| {
        let said = seen.headers["authorization"].to_str().unwrap();
        Response::new(Body::from(json!({ "data": said }).to_string()))
    });
    assert_eq!(call(&gate, "GET", "/version", "").await, 0);
}
