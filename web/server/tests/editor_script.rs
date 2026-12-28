//! The script that puts the editor on a system, with stand-ins for `curl` and the editor. Each
//! test has a home folder of its own.

use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use triple_c_web::editor::on_system::{command, Do, Look, State};
use triple_c_web::editor::pinned::{Archive, Release, RELEASES};
use url::Url;

const OPEN: Do = Do::Open { extension: false };
/// Nothing here takes so long.
const LONGEST: Duration = Duration::from_secs(40);

/// It answers as long as there is its file, and takes that along when it ends.
const EDITOR: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/editor-calls"
case "$*" in *--install-extension*) exit "$(cat "$HOME/extension-exit" 2> /dev/null || echo 0)" ;; esac
[ ! -e "$HOME/editor-fails" ] || { echo "it is broken"; exit 1; }
trap 'mv "$HOME/answers" "$HOME/ended"; exit 0' TERM
env > "$HOME/editor-env"
umask > "$HOME/editor-umask"
: > "$HOME/answers"
# Not longer than a test could take.
n=0; while [ $n -lt 600 ]; do sleep 0.1; n=$((n + 1)); done
"#;

/// Takes the next line of `$HOME/web`: `whole`, `cut`, or a code to end with.
const CURL: &str = r#"#!/bin/bash
out= last= goes_on=
while [ $# -gt 0 ]; do
  case $1 in -o) out=$2; shift ;; --proto) proto=$2; shift ;; -C) goes_on=$2 ;; esac
  last=$1; shift
done
case $last in */healthz) [ -e "$HOME/answers" ]; exit ;; esac
echo "$proto $last" >> "$HOME/curl-calls"
[ "$goes_on" = - ] || : > "$out"
what=$(head -n 1 "$HOME/web"); sed -i 1d "$HOME/web"
have=$(stat -c %s "$out" 2> /dev/null || echo 0)
echo "$have" >> "$HOME/curl-from"
[ ! -e "$HOME/slow" ] || while [ -e "$HOME/slow" ]; do sleep 0.05; done
case $what in
  whole) tail -c "+$((have + 1))" "$HOME/archive" >> "$out" ;;
  cut) head -c 100 "$HOME/archive" >> "$out"; exit 18 ;;
  *) exit "${what:-22}" ;;
esac
"#;

struct System {
    home: TempDir,
    bin: PathBuf,
    port: u16,
    release: Release,
}

fn write(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// One that nothing listens on, and that no other test here gets: below those that the system
/// gives to whoever asks for any.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 20_000 + (std::process::id() % 100) as u16 * 100;
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::Relaxed);
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

impl System {
    fn new() -> System {
        let home = tempfile::tempdir().unwrap();
        let (bin, archive) = (home.path().join("bin"), home.path().join("made"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(archive.join("code-server-x/bin")).unwrap();
        write(&bin.join("curl"), CURL);
        // The waits between two tries.
        write(
            &bin.join("sleep"),
            "#!/bin/sh\ncase $1 in 0.*) exec /bin/sleep \"$1\" ;; *) echo \"$1\" >> \"$HOME/waits\" ;; esac\n",
        );
        write(&archive.join("code-server-x/bin/code-server"), EDITOR);
        let made = Command::new("tar")
            .args(["-czf", "../archive", "code-server-x"])
            .current_dir(&archive)
            .status();
        assert!(made.unwrap().success());
        let bytes = fs::read(home.path().join("archive")).unwrap();
        let sha256 = Sha256::digest(&bytes);
        let sha256: String = sha256.iter().map(|byte| format!("{byte:02x}")).collect();
        let sha256: &'static str = sha256.leak();
        let of_it = || Archive {
            sha256,
            size: bytes.len() as u64,
        };
        let system = System {
            port: free_port(),
            bin,
            release: Release {
                version: "4.151.0",
                commit: "",
                worker: "",
                worker_sha256: "",
                amd64: of_it(),
                arm64: of_it(),
            },
            home,
        };
        system.web(&["whole"]);
        system
    }

    fn at(&self, path: &str) -> PathBuf {
        self.home.path().join(path)
    }

    fn editor(&self, path: &str) -> PathBuf {
        self.at(".local/share/triple-c/editor").join(path)
    }

    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.at(path)).unwrap_or_default()
    }

    /// What the next downloads do.
    fn web(&self, does: &[&str]) {
        fs::write(self.at("web"), does.join("\n") + "\n").unwrap();
    }

    fn command(&self, what: Do) -> Command {
        let from = Url::parse("https://mirror.example.com/editor/").unwrap();
        let words = command(what, &self.release, &from, self.port);
        let mut command = Command::new(&words[0]);
        command
            .args(&words[1..])
            .env("HOME", self.home.path())
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("GREETING", "hello")
            .env("PORT", "1")
            .env("CODE_SERVER_HOST", "0.0.0.0");
        command
    }

    fn run(&self, what: Do) -> Output {
        let done = self.command(what).output().unwrap();
        assert!(done.status.success(), "{done:?}");
        done
    }

    fn look(&self) -> Look {
        let done = self.run(Do::Look);
        Look::read(&String::from_utf8(done.stdout).unwrap())
    }

    /// How it is once nothing is done to it any more.
    fn settled(&self) -> Look {
        let begun = Instant::now();
        loop {
            let look = self.look();
            if matches!(look.state, State::Running | State::Failed | State::None) {
                return look;
            }
            assert!(begun.elapsed() < LONGEST, "{look:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn opens(&self) -> Look {
        self.run(OPEN);
        self.settled()
    }

    fn fails(&self, why: &str) {
        let look = self.opens();
        assert_eq!(look.state, State::Failed);
        let problem = look.problem.unwrap();
        assert!(problem.contains(why), "{problem}");
    }

    fn waits_for(&self, what: impl Fn() -> bool) {
        let begun = Instant::now();
        while !what() {
            assert!(begun.elapsed() < LONGEST);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.at("slow"));
        let _ = self.command(Do::Stop).output();
    }
}

#[test]
fn it_is_installed_once_and_started() {
    let system = System::new();
    let look = system.look();
    assert_eq!((look.state, look.installed), (State::None, false));
    assert!(look.memory.unwrap() > 0);

    let look = system.opens();
    assert_eq!(look.state, State::Running);
    assert_eq!(look.version.as_deref(), Some("4.151.0"));
    assert!(look.installed && !look.extension_failed);
    let from = system.text("curl-calls");
    let machine = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let expected = format!(
        "=https https://mirror.example.com/editor/v4.151.0/code-server-4.151.0-linux-{machine}.tar.gz\n"
    );
    assert_eq!(from, expected);
    let call = system.text("editor-calls");
    for part in [
        "--auth none",
        // Not what the user has for one of their own.
        &format!("--config {}", system.editor("config.yaml").display()),
        &format!("--bind-addr 127.0.0.1:{}", system.port),
        "--disable-telemetry --disable-update-check --disable-proxy",
        &format!(
            "--idle-timeout-seconds {}",
            triple_c_web::editor::IDLE.as_secs()
        ),
        "--reconnection-grace-time 3600",
    ] {
        assert!(call.contains(part), "{call}");
    }
    // Opened again, nothing is done.
    assert_eq!(system.opens().state, State::Running);
    // Nor is it downloaded once it was ended.
    system.run(Do::Stop);
    assert_eq!(system.look().state, State::None);
    assert!(system.at("ended").exists());
    assert_eq!(system.opens().state, State::Running);
    assert_eq!(system.text("curl-calls"), expected);
    assert_eq!(system.text("editor-calls").lines().count(), 2);
}

/// They would let the editor listen where everybody gets to it, or elsewhere.
#[test]
fn it_has_the_users_variables_but_for_those_that_lead_it_elsewhere() {
    let system = System::new();
    let mut opens = system.command(OPEN);
    opens
        .env("ed_home", "mine")
        .env("CODE_SERVER_IDLE_TIMEOUT_SECONDS", "61");
    assert!(opens.output().unwrap().status.success());
    assert_eq!(system.settled().state, State::Running);
    let env = system.text("editor-env");
    let has = |line: &str| env.lines().any(|one| one.starts_with(line));
    assert!(has("GREETING=hello"), "{env}");
    for gone in ["PORT=", "CODE_SERVER_HOST=", "CODE_SERVER_IDLE"] {
        assert!(!has(gone), "{gone}");
    }
    // What people make in it is for others to read as what they make in a terminal.
    let own = Command::new("sh").args(["-c", "umask"]).output().unwrap();
    assert_eq!(system.text("editor-umask").as_bytes(), own.stdout);
}

#[test]
fn a_download_goes_on_where_it_broke_off() {
    let system = System::new();
    system.web(&["22", "cut", "whole"]);
    assert_eq!(system.opens().state, State::Running);
    assert_eq!(system.text("curl-from"), "0\n0\n100\n");
}

#[test]
fn why_nothing_came_is_said_and_the_next_try_goes_on() {
    let system = System::new();
    system.web(&["cut", "6", "6", "6", "6"]);
    system.fails("does not reach");
    system.web(&["22", "22", "22", "22", "22"]);
    system.fails("could not be downloaded");
    system.web(&["whole"]);
    assert_eq!(system.opens().state, State::Running);
    assert!(system.text("curl-from").ends_with("\n100\n"));
}

#[test]
fn another_archive_is_never_unpacked() {
    let system = System::new();
    let good = fs::read(system.at("archive")).unwrap();
    let mut bad = good.clone();
    bad[50] ^= 1;
    fs::write(system.at("archive"), &bad).unwrap();
    system.fails("not the editor");
    assert!(!system.editor("4.151.0").exists());
    assert!(!system.editor("4.151.0.tar.gz.part").exists());
    assert_eq!(system.text("editor-calls"), "");
    // What was left of something else is thrown away, and all of it asked for again.
    fs::write(system.editor("4.151.0.tar.gz.part"), &bad[..100]).unwrap();
    fs::write(system.at("archive"), &good).unwrap();
    system.web(&["whole", "whole"]);
    assert_eq!(system.opens().state, State::Running);
    assert!(system.text("curl-from").ends_with("100\n0\n"));
}

#[test]
fn a_full_disk_is_said_before_anything_is_downloaded() {
    let system = System::new();
    write(
        &system.bin.join("df"),
        "#!/bin/sh\necho 'a b c d'\necho 'disk 9 9 1572863 1% /'\n",
    );
    system.fails("1.5 GB");
    assert_eq!(system.text("curl-calls"), "");
    write(
        &system.bin.join("df"),
        "#!/bin/sh\necho 'a b c d'\necho 'disk 9 9 1572864 1% /'\n",
    );
    assert_eq!(system.opens().state, State::Running);
}

/// It fails between two steps of one look, which has read before that it installs.
#[test]
fn a_failure_in_the_middle_of_a_look_is_seen() {
    let system = System::new();
    fs::create_dir_all(system.editor("")).unwrap();
    fs::write(system.editor("state"), "installing\n").unwrap();
    fs::write(system.editor("worker"), "1 1 4.151.0\n").unwrap();
    write(
        &system.bin.join("sed"),
        "#!/bin/sh\necho 'failed space' > \"$HOME/.local/share/triple-c/editor/state\"\n\
         exec /usr/bin/sed \"$@\"\n",
    );
    assert_eq!(system.look().state, State::Failed);
}

#[test]
fn half_of_one_never_counts() {
    let system = System::new();
    write(
        &system.bin.join("tar"),
        "#!/bin/sh\nmkdir -p \"$4/bin\"; : > \"$4/bin/code-server\"; exit 2\n",
    );
    system.fails("unpacked");
    let look = system.look();
    assert!(!look.installed && !system.editor("4.151.0.new").exists());
    fs::rename(system.bin.join("tar"), system.bin.join("no-tar")).unwrap();
    assert_eq!(system.opens().state, State::Running);
}

#[test]
fn two_at_once_install_it_once() {
    let system = System::new();
    fs::write(system.at("slow"), "").unwrap();
    system.run(OPEN);
    system.waits_for(|| !system.text("curl-calls").is_empty());
    let look = system.look();
    assert_eq!((look.state, look.bytes), (State::Installing, Some(0)));
    system.run(OPEN);
    system.run(OPEN);
    fs::remove_file(system.at("slow")).unwrap();
    assert_eq!(system.settled().state, State::Running);
    assert_eq!(system.text("curl-calls").lines().count(), 1);
    assert_eq!(system.text("editor-calls").lines().count(), 1);
}

#[test]
fn an_installation_can_be_ended() {
    let system = System::new();
    fs::write(system.at("slow"), "").unwrap();
    system.run(OPEN);
    system.waits_for(|| !system.text("curl-calls").is_empty());
    system.run(Do::Stop);
    assert_eq!(system.look().state, State::None);
    fs::remove_file(system.at("slow")).unwrap();
    system.web(&["whole"]);
    assert_eq!(system.opens().state, State::Running);
}

#[test]
fn the_version_before_goes_once_the_new_one_has_answered() {
    let mut system = System::new();
    assert_eq!(system.opens().state, State::Running);
    system.release.version = "4.152.0";
    system.web(&["whole"]);
    // One that runs is left alone: somebody works in it.
    let look = system.opens();
    assert_eq!(look.version.as_deref(), Some("4.151.0"));
    assert!(!look.installed);
    system.run(Do::Stop);

    fs::write(system.at("editor-fails"), "").unwrap();
    system.fails("did not start");
    assert!(system.editor("4.151.0/bin/code-server").exists());
    fs::remove_file(system.at("editor-fails")).unwrap();
    let look = system.opens();
    assert_eq!(look.version.as_deref(), Some("4.152.0"));
    system.waits_for(|| !system.editor("4.151.0").exists());
    assert!(system.editor("4.152.0/bin/code-server").exists());
}

#[test]
fn whatever_else_listens_there_is_left_alone() {
    let system = System::new();
    let other = TcpListener::bind(("127.0.0.1", system.port)).unwrap();
    system.fails("something else");
    assert_eq!(system.text("editor-calls"), "");
    drop(other);
    assert_eq!(system.opens().state, State::Running);
}

/// After a restart of the system the number may be that of anything.
#[test]
fn a_process_that_only_has_its_number_is_never_ended() {
    let system = System::new();
    let mut other = Command::new("/bin/sleep").arg("60").spawn().unwrap();
    fs::create_dir_all(system.editor("")).unwrap();
    for name in ["editor", "worker"] {
        fs::write(system.editor(name), format!("{} 1 4.151.0\n", other.id())).unwrap();
    }
    fs::write(system.editor("state"), "starting\n").unwrap();
    fs::write(system.at("answers"), "").unwrap();
    assert_eq!(system.look().state, State::None);
    system.run(Do::Stop);
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn settings_are_only_for_who_has_none() {
    let system = System::new();
    system.opens();
    let settings = ".local/share/code-server/User/settings.json";
    let first: serde_json::Value = serde_json::from_str(&system.text(settings)).unwrap();
    assert_eq!(first["window.autoDetectColorScheme"], true);
    assert_eq!(first["chat.disableAIFeatures"], true);
    assert_eq!(first["chat.agentHost.enabled"], false);
    fs::write(system.at(settings), "{}").unwrap();
    system.run(Do::Stop);
    system.opens();
    assert_eq!(system.text(settings), "{}");
}

#[test]
fn claudes_extension_comes_only_when_asked_for_and_the_editor_without_it() {
    let system = System::new();
    fs::write(system.at("extension-exit"), "1").unwrap();
    system.run(Do::Open { extension: true });
    let look = system.settled();
    assert_eq!((look.state, look.extension_failed), (State::Running, true));
    system.run(Do::Stop);
    fs::write(system.at("extension-exit"), "0").unwrap();
    system.run(Do::Open { extension: true });
    assert!(!system.settled().extension_failed);
    let calls = system.text("editor-calls");
    let installs = calls.matches("--install-extension Anthropic.claude-code");
    assert_eq!(installs.count(), 2, "{calls}");
}

#[test]
fn a_system_can_say_only_what_is_known_here() {
    let look = Look::read(
        "state failed <b>of its own</b>\nversion 1.2;rm\nbytes many\nmemory -1\nmore words\n",
    );
    let problem = look.problem.unwrap();
    assert_eq!(problem, "the editor could not be started");
    assert_eq!((look.version, look.bytes, look.memory), (None, None, None));
    assert_eq!(Look::read("state <b>\n").state, State::None);
}

/// `web/ci/editor-version.sh`, which a workflow runs each week.
#[test]
fn a_newer_version_is_told_of() {
    let newest = &RELEASES[0];
    let says = |version: &str, amd64: &str| {
        let asset = |machine: &str, sha256: &str| {
            json!({
                "name": format!("code-server-{version}-linux-{machine}.tar.gz"),
                "digest": format!("sha256:{sha256}"),
                "size": 5,
            })
        };
        let assets = [asset("amd64", amd64), asset("arm64", newest.arm64.sha256)];
        let release = json!({ "tag_name": format!("v{version}"), "assets": assets });
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), release.to_string()).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../ci/editor-version.sh");
        let done = Command::new(script)
            .stdin(fs::File::open(file.path()).unwrap())
            .output();
        let done = done.unwrap();
        (done.status.code(), String::from_utf8(done.stdout).unwrap())
    };
    let good = newest.amd64.sha256;
    assert_eq!(says(newest.version, good), (Some(0), String::new()));
    let (code, said) = says("99.1.0", good);
    assert_eq!(code, Some(1));
    assert!(
        said.contains("99.1.0 is out") && said.contains(good),
        "{said}"
    );
    // Of the same version, another archive.
    let (code, said) = says(newest.version, &"0".repeat(64));
    assert_eq!(code, Some(1));
    assert!(said.contains("amd64"), "{said}");
    // One that was taken back.
    assert_eq!(says("1.0.0", good).0, Some(0));
}
