//! The scripts for the node (`common/by_hand.sh`), with stand-ins for its commands. Each is
//! run by root on a real Proxmox, perhaps long after the test that wrote it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::by_hand::{script, ALL};
use common::proxmox::vmid;

/// Notes each call that changes something, and is the VM as the files `config`, without the
/// description, `of` and `status` have it. After as many looks at it as
/// `until` says, the VM belongs to somebody else.
const STAND_IN: &str = r##"#!/bin/bash
cd "$(dirname "$0")/.." || exit 9
me=$(basename "$0")
looks() {
    echo look >> looks
    if [ -e until ] && [ "$(wc -l < looks)" -gt "$(cat until)" ]; then echo "somebody else's" > of; fi
}
case "$me $1" in
    "qm config")
        looks
        [ -e config ] || exit 2
        echo "agent: 1"
        echo "description: $(cat of)%0A"
        cat config ;;
    "qm status") looks; [ -e config ] && echo "status: $(cat status)" ;;
    "qm unlock") echo "qm $*" >> calls; sed -i '/^lock/d' config ;;
    "pvesm path") echo "/dev/zvol/rpool/data/${2#*:}" ;;
    "zfs get") cat "written-${*: -1:1}" 2> /dev/null || cat "written-${5##*/}" ;;
    "zfs list")
        if [ "$3" = "-t" ] && [ "$4" = snapshot ]; then grep -qx "$5" hidden; else cat volumes; fi ;;
    "zfs snapshot") echo "zfs $*" >> calls; echo "$2" >> hidden ;;
    "zfs destroy") echo "zfs $*" >> calls; sed -i "\\|^$2\$|d" hidden ;;
    "lvs --noheadings") cat volumes ;;
    vzdump*)
        echo "vzdump $*" >> calls
        exec 9>> run/vzdump.lock
        flock -n 9 || exit 3
        mkdir -p logs; echo log > "logs/qemu-$1.log"
        while [ "$1" != --dumpdir ]; do shift; done
        echo conf > "$2/conf"
        over() { sed -i '/^lock/d' config; echo "$1" >> ended; exit "$2"; }
        trap 'over interrupted 4' TERM
        [ ! -e fails ] || { echo "it cannot" >&2; exit 5; }
        echo "lock: backup" >> config
        head -c 100000 /dev/zero
        # Not longer than a test could take.
        n=0; until [ -e end ] || [ $n -ge 2400 ]; do sleep 0.05; n=$((n + 1)); done
        over good 0 ;;
    *) echo "not known: $me $*" >> calls; exit 9 ;;
esac
"##;

/// In place of the shell's own, which a script asks right after it has begun its backup and
/// before it looks at the VM again. If the VM changes hands by the number of looks, it waits
/// until the backup has noted whose it was: that may take longer than the next look.
const KILL: &str = r##"() {
    while [ -e "$TCW_RUN/../until" ] && ! grep -q "^vzdump" "$TCW_RUN/../calls"; do
        builtin kill -0 "${@: -1}" 2> /dev/null || break
        sleep 0.02
    done
    builtin kill "$@"
}"##;

struct Node {
    root: TempDir,
    installation: Uuid,
    system: SystemId,
}

impl Node {
    fn new() -> Node {
        let node = Node {
            root: tempfile::tempdir().unwrap(),
            installation: Uuid::new_v4(),
            system: SystemId(Uuid::new_v4()),
        };
        for one in ["bin", "run"] {
            std::fs::create_dir(node.root.path().join(one)).unwrap();
        }
        for one in ["qm", "vzdump", "zfs", "pvesm", "lvs"] {
            node.write(&format!("bin/{one}"), STAND_IN);
            let path = node.root.path().join("bin").join(one);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let of = triple_c_web::proxmox::description(node.installation, node.system);
        node.write("of", &of);
        let disk = |n: u32| format!("scsi{n}: local-zfs:vm-7200-disk-{n},size=10G\n");
        let ide = "ide2: local-zfs:vm-7200-cloudinit,media=cdrom\n";
        node.write("config", &(ide.to_owned() + &disk(0) + &disk(1)));
        node.write("status", "stopped");
        for one in ["hidden", "calls", "volumes"] {
            node.write(one, "");
        }
        node
    }

    fn write(&self, name: &str, what: &str) {
        std::fs::write(self.root.path().join(name), what).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.path().join(name)).unwrap_or_default()
    }

    fn lock(&self, lock: &str) {
        let config = self.read("config");
        self.write("config", &format!("{config}lock: {lock}\n"));
    }

    /// As it is read by `ssh NODE bash -s < NAME.sh`.
    fn start(&self, name: &str, longest: u32) -> Child {
        let snapshot = SnapshotId(Uuid::nil()).name();
        let script = script(name, vmid(7200), self.installation, self.system, &snapshot);
        let root = self.root.path();
        let path = std::env::var("PATH").unwrap();
        let mut child = Command::new("bash")
            .arg("-s")
            .env("PATH", format!("{}:{path}", root.join("bin").display()))
            .env("TCW_RUN", root.join("run"))
            .env("TCW_LOGS", root.join("logs"))
            .env("TCW_LONGEST", longest.to_string())
            .env("BASH_FUNC_kill%%", KILL)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        child
    }

    fn run(&self, name: &str) -> (bool, String) {
        ended(self.start(name, 30))
    }

    fn calls(&self) -> Vec<String> {
        self.read("calls").lines().map(str::to_owned).collect()
    }

    /// Nothing is left of a backup, and nobody runs one.
    fn is_clean(&self) {
        let left = |name: &str| std::fs::read_dir(self.root.path().join(name)).unwrap();
        let left = left("run").chain(left("logs"));
        let left: Vec<_> = left.map(|one| one.unwrap().file_name()).collect();
        assert_eq!(left, ["vzdump.lock"]);
        assert!(self.is_free(), "a backup still runs");
    }

    fn is_free(&self) -> bool {
        let lock = self.root.path().join("run/vzdump.lock");
        let status = Command::new("flock")
            .arg("-n")
            .arg(lock)
            .arg("true")
            .status();
        status.unwrap().success()
    }
}

fn ended(child: Child) -> (bool, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = child.wait_with_output().unwrap();
    let said = [stdout, stderr].concat();
    (status.success(), String::from_utf8(said).unwrap())
}

fn until(what: &str, is_so: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < common::machine::HANGS, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The next line that a script says.
fn line(child: &mut Child) -> String {
    let mut line = String::new();
    // One byte at a time, so that what follows is left for others.
    let stdout = child.stdout.as_mut().unwrap();
    BufReader::with_capacity(1, stdout)
        .read_line(&mut line)
        .unwrap();
    line
}

fn end(child: &Child) {
    let id = child.id().to_string();
    let status = Command::new("kill").arg(id).status();
    assert!(status.unwrap().success());
}

#[test]
fn a_script_that_is_run_late_leaves_the_vm_of_somebody_else_alone() {
    for (name, _) in ALL {
        let node = Node::new();
        node.write("of", "somebody else's");
        node.lock("rollback");
        let (is_done, said) = node.run(name);
        assert!(!is_done, "{name}: {said}");
        assert_eq!(node.calls(), [""; 0], "{name}");
        assert!(said.contains("NOT DONE"), "{name}: {said}");

        // Nor is anything done with one that is gone.
        std::fs::remove_file(node.root.path().join("config")).unwrap();
        let (is_done, said) = node.run(name);
        assert_eq!(is_done, name == "look-whether-nothing-is-left", "{said}");
        assert_eq!(node.calls(), [""; 0], "{name}");
    }
}

/// The last look is right before each change, wherever in the script the number changes hands.
#[test]
fn a_number_that_changes_hands_meanwhile_is_noticed() {
    for (name, _) in ALL.iter().filter(|(name, _)| !name.starts_with("look")) {
        for looks in 1..20 {
            let node = Node::new();
            node.write("end", "");
            if name.starts_with("unlock") {
                node.lock("rollback");
            }
            node.write("until", &looks.to_string());
            let hidden = "rpool/data/vm-7200-disk-0@by-hand\nrpool/data/vm-7200-disk-1@by-hand\n";
            node.write(
                "hidden",
                if *name == "no-hidden-snapshot" {
                    hidden
                } else {
                    ""
                },
            );
            // Each change notes whose the VM is.
            for one in ["qm", "zfs", "vzdump"] {
                let noted = STAND_IN.replace("*\" >> calls", "*\" of \"$(cat of)\" >> calls");
                node.write(&format!("bin/{one}"), &noted);
            }
            let (is_done, _) = node.run(name);
            for call in node.calls() {
                assert!(!call.contains("somebody"), "{name}, {looks}: {call}");
            }
            if is_done {
                break;
            }
            assert!(looks < 19, "{name} never ends well");
        }
    }
}

#[test]
fn only_a_rollback_is_unlocked_and_what_went_back_is_said() {
    let node = Node::new();
    let (is_done, said) = node.run("unlock-to-go-back");
    assert!(
        !is_done && said.contains("not locked by a rollback"),
        "{said}"
    );
    node.lock("backup");
    let (is_done, said) = node.run("unlock-to-go-back");
    assert!(!is_done && said.contains("but: 'backup'"), "{said}");
    assert_eq!(node.calls(), [""; 0]);

    let node = Node::new();
    node.lock("rollback");
    node.write("written-vm-7200-disk-0", "0\n");
    node.write("written-vm-7200-disk-1", "4096\n");
    let (is_done, said) = node.run("unlock-to-delete");
    assert!(is_done, "{said}");
    assert!(
        said.contains("had gone back: rpool/data/vm-7200-disk-0"),
        "{said}"
    );
    let other = "had not gone back, or was not seen: rpool/data/vm-7200-disk-1 (4096";
    assert!(said.contains(other), "{said}");
    assert_eq!(node.calls(), ["qm unlock 7200"]);

    // On a storage that is not ZFS it is unlocked all the same.
    let node = Node::new();
    node.write("bin/pvesm", "#!/bin/bash\necho /dev/pve/vm-7200-disk-0\n");
    node.lock("rollback");
    let (is_done, said) = node.run("unlock-to-delete");
    assert!(is_done && said.contains("cannot be seen here"), "{said}");
    assert_eq!(node.calls(), ["qm unlock 7200"]);
}

#[test]
fn a_hidden_snapshot_is_of_both_disks_and_is_removed_again() {
    let node = Node::new();
    assert!(node.run("hidden-snapshot").0);
    let disk = |n: u32| format!("rpool/data/vm-7200-disk-{n}@by-hand");
    assert_eq!(node.read("hidden"), format!("{}\n{}\n", disk(0), disk(1)));
    assert!(node.run("no-hidden-snapshot").0);
    assert_eq!(node.read("hidden"), "");
    assert_eq!(node.calls().len(), 4);
    // One that is gone already is no failure.
    assert!(node.run("no-hidden-snapshot").0);
    assert_eq!(node.calls().len(), 4);

    // A disk of another VM is not touched.
    let node = Node::new();
    let config = node
        .read("config")
        .replace("vm-7200-disk-1", "vm-7201-disk-1");
    node.write("config", &config);
    let (is_done, said) = node.run("hidden-snapshot");
    assert!(!is_done && said.contains("not one of its disks"), "{said}");
    assert_eq!(node.calls(), [""; 0]);
}

#[test]
fn a_backup_says_when_to_go_on_and_leaves_nothing() {
    let node = Node::new();
    let mut backup = node.start("backup-of-one-that-is-off", 30);
    assert_eq!(line(&mut backup), "the backup has VM 7200 locked\n");
    let now = "NOW make the file backup-of-one-that-is-off.done, while this goes on\n";
    assert_eq!(line(&mut backup), now);
    assert!(node.read("config").contains("lock: backup"));
    assert!(backup.try_wait().unwrap().is_none());
    node.write("end", "");
    let (is_done, said) = ended(backup);
    assert!(is_done, "{said}");
    assert_eq!(node.read("ended"), "good\n");
    node.is_clean();
    let calls = node.calls();
    assert_eq!(calls.len(), 1);
    let begin = "vzdump 7200 --mode stop --bwlimit 102400 --lockwait 0 --stdout --dumpdir ";
    assert!(calls[0].starts_with(begin), "{calls:?}");
    assert!(calls[0][begin.len()..].starts_with(node.root.path().to_str().unwrap()));
}

#[test]
fn a_backup_that_begins_once_the_vm_is_off_waits_for_that() {
    let node = Node::new();
    node.write("status", "running");
    node.write("end", "");
    let mut backup = node.start("backup-once-it-is-off", 30);
    let now = "NOW make the file backup-once-it-is-off.done, while this goes on\n";
    assert_eq!(line(&mut backup), now);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(node.calls(), [""; 0]);
    node.write("status", "stopped");
    let (is_done, said) = ended(backup);
    assert!(is_done, "{said}");
    // If it is on again by then, it must not be stopped.
    assert!(node.calls()[0].starts_with("vzdump 7200 --mode snapshot "));
    node.is_clean();
}

#[test]
fn no_script_waits_for_ever() {
    // The VM is never switched off.
    let node = Node::new();
    node.write("status", "running");
    let (is_done, said) = ended(node.start("backup-once-it-is-off", 2));
    assert!(
        !is_done && said.contains("it was not switched off"),
        "{said}"
    );
    // It is gone.
    let mut backup = node.start("backup-once-it-is-off", 30);
    line(&mut backup);
    std::fs::remove_file(node.root.path().join("config")).unwrap();
    let (is_done, said) = ended(backup);
    assert!(!is_done && said.contains("no VM 7200 any more"), "{said}");
    assert_eq!(node.calls(), [""; 0]);
    // The backup does not end by itself.
    let node = Node::new();
    let (is_done, said) = ended(node.start("backup-of-one-that-is-off", 2));
    assert!(!is_done && said.contains("the backup failed"), "{said}");
    assert_eq!(node.read("ended"), "interrupted\n");
    assert!(!node.read("config").contains("lock"));
    node.is_clean();
    // It fails before it has the lock.
    let node = Node::new();
    node.write("fails", "");
    let (is_done, said) = node.run("backup-of-one-that-is-off");
    assert!(!is_done && said.contains("it cannot"), "{said}");
    assert!(!said.contains("NOW"), "{said}");
    node.is_clean();
}

#[test]
fn a_script_that_is_ended_takes_its_backup_with_it() {
    let node = Node::new();
    let mut backup = node.start("backup-of-one-that-is-off", 30);
    line(&mut backup);
    end(&backup);
    let (is_done, said) = ended(backup);
    assert!(!is_done, "{said}");
    until("it ends", || node.is_free());
    assert_eq!(node.read("ended"), "interrupted\n");
    node.is_clean();
}

#[test]
fn a_backup_does_not_begin_beside_another() {
    for name in ["backup-of-one-that-is-off", "backup-once-it-is-off"] {
        let node = Node::new();
        let lock = node.root.path().join("run/vzdump.lock");
        std::fs::write(&lock, "").unwrap();
        let other = hold(&lock);
        let (is_done, said) = node.run(name);
        assert!(
            !is_done && said.contains("another backup is running"),
            "{said}"
        );
        assert_eq!(node.calls(), [""; 0]);
        end(&other);
        ended(other);
    }
}

/// A process with the lock of all backups.
fn hold(lock: &Path) -> Child {
    let mut other = Command::new("bash");
    other.arg("-c");
    other.arg("exec 9>> \"$0\"; flock 9; echo has; exec sleep 30");
    let mut other = other
        .arg(lock)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(line(&mut other), "has\n");
    other
}

#[test]
fn what_is_left_is_named() {
    let node = Node::new();
    std::fs::remove_file(node.root.path().join("config")).unwrap();
    node.write("volumes", "rpool/data/vm-7201-disk-0\n");
    assert!(node.run("look-whether-nothing-is-left").0);
    node.write("volumes", "rpool/data/vm-7200-disk-0@old\n");
    let (is_done, said) = node.run("look-whether-nothing-is-left");
    assert!(!is_done && said.contains("vm-7200-disk-0@old"), "{said}");
}
