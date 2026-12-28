use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output};

use super::*;

/// Both scripts as they are, but in a folder of the test's own. What tmux does with
/// a real terminal is tested in `web/e2e`.
struct Machine {
    root: tempfile::TempDir,
}

const NAMES: [&str; 8] = [
    "xdg-open",
    "sensible-browser",
    "www-browser",
    "x-www-browser",
    "gnome-open",
    "gvfs-open",
    "kde-open",
    "open",
];

impl Machine {
    fn new() -> Machine {
        let machine = Machine {
            root: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(machine.path("bin")).unwrap();
        machine
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    fn program(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.path(name), mode).unwrap();
    }

    fn put(&self, text: &str) -> Option<i32> {
        let bin = self.path("bin");
        let script = PUT.replace("/usr/local/bin", bin.to_str().unwrap());
        assert!(!script.contains("/usr/local"));
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script, "triple-c-pages"]);
        command.env(TEXT, text).status().unwrap().code()
    }

    /// The stand-in, with these variables and no other.
    fn open(&self, targets: &[&str], env: &[(&str, &str)]) -> Output {
        self.program("open.sh", OPEN);
        let mut command = Command::new("bash");
        command.arg(self.path("open.sh")).args(targets).env_clear();
        let path = format!("{}:/usr/bin:/bin", self.path("bin").display());
        command.env("PATH", path).envs(env.iter().copied());
        command.output().unwrap()
    }
}

fn said(output: &Output) -> String {
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn the_stand_in_takes_the_place_of_the_images() {
    let machine = Machine::new();
    let image = include_str!("../../../../container/triple-c-open");
    machine.program("bin/triple-c-open", image);
    symlink("triple-c-open", machine.path("bin/xdg-open")).unwrap();
    assert_eq!(machine.put(OPEN.trim_end()), Some(0));
    assert_eq!(machine.read("bin/triple-c-open"), OPEN);
    assert_eq!(machine.read("bin/xdg-open"), OPEN);
    let there = machine.path("bin/triple-c-open");
    let mode = there.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    // Whoever runs the old one reads the whole of it.
    let mut old = std::fs::File::open(&there).unwrap();
    let newer = format!("{}\n# newer", OPEN.trim_end());
    assert_eq!(machine.put(&newer), Some(0));
    assert_eq!(machine.read("bin/triple-c-open"), format!("{newer}\n"));
    let mut read = String::new();
    std::io::Read::read_to_string(&mut old, &mut read).unwrap();
    assert_eq!(read, OPEN);
    // The same once more changes nothing.
    let id = |path: &PathBuf| std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
    let before = id(&there);
    assert_eq!(machine.put(&newer), Some(0));
    assert_eq!(id(&there), before);
    assert!(!machine.path("bin/triple-c-open.new").exists());
}

#[test]
fn what_somebody_has_put_there_stays() {
    let machine = Machine::new();
    let own = "#!/bin/sh\n# my own triple-c-open\nexec firefox \"$@\"\n";
    machine.program("bin/triple-c-open", own);
    assert_eq!(machine.put(OPEN), Some(0));
    assert_eq!(machine.read("bin/triple-c-open"), own);

    // Nor is a link touched, wherever it leads.
    let machine = Machine::new();
    machine.program("theirs", OPEN);
    symlink(machine.path("theirs"), machine.path("bin/triple-c-open")).unwrap();
    machine.program("bin/xdg-open", own);
    assert_eq!(machine.put("#!/bin/sh\n# triple-c-open: other"), Some(0));
    assert_eq!(machine.read("theirs"), OPEN);
    assert!(machine.path("bin/triple-c-open").is_symlink());
    assert_eq!(machine.read("bin/xdg-open"), own);
}

#[test]
fn an_image_without_a_stand_in_gets_one_under_all_names() {
    let machine = Machine::new();
    let own = "#!/bin/sh\n# mine\n";
    machine.program("bin/open", own);
    assert_eq!(machine.put(OPEN.trim_end()), Some(0));
    assert_eq!(machine.read("bin/open"), own);
    for name in NAMES {
        // The machine that runs this may have some.
        let is_elsewhere = ["/usr/bin", "/bin"]
            .iter()
            .any(|folder| PathBuf::from(folder).join(name).exists());
        if name != "open" && !is_elsewhere {
            assert_eq!(machine.read(&format!("bin/{name}")), OPEN, "{name}");
        }
    }
}

#[test]
fn what_cannot_be_written_is_said() {
    let machine = Machine::new();
    std::fs::create_dir_all(machine.path("bin/triple-c-open.new/sub")).unwrap();
    assert_eq!(machine.put(OPEN), Some(3));
}

#[test]
fn without_a_terminal_of_ours_the_address_is_printed() {
    let machine = Machine::new();
    // It is asked for the clients, but only one of ours.
    let tmux = format!(
        "#!/bin/sh\necho \"$2\" >> {}\n",
        machine.path("asked").display()
    );
    machine.program("bin/tmux", &tmux);
    let page = "https://example.com/a?b=c&d='$(id)'";
    for env in [
        &[][..],
        &[("TMUX", "/tmp/tmux-1000/default,12,0")],
        &[("TMUX", "/tmp/tmux-1000/triple-c-1,12,0")],
        // Nothing can be seen there without a display.
        &[("BROWSER", "firefox")],
    ] {
        let done = machine.open(&["--new-tab", page], env);
        assert_eq!(done.status.code(), Some(0));
        let said = said(&done);
        assert!(said.contains("Open this yourself"), "{said}");
        assert!(said.ends_with(&format!("\n{page}\n")), "{said}");
    }
    assert_eq!(machine.read("asked"), "/tmp/tmux-1000/triple-c-1\n");
}

#[test]
fn only_pages_are_handed_over() {
    let machine = Machine::new();
    let long = format!("https://example.com/{}", "a".repeat(8192));
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "/workspace/a.html",
        "https://",
        "https://ann@example.com/",
        "https://ann:s3cret@example.com/",
        "https:///ann@example.com/",
        "https:\\\\ann@example.com",
        "HTTPS://@example.com?a",
        "https://example.com/a b",
        "https://example.com/\u{1b}]0;x\u{7}",
        "https://example.com/\nhttps://evil.example",
        &long,
    ] {
        let done = machine.open(&[bad], &[]);
        assert_eq!(done.status.code(), Some(4), "{bad}");
        let said = said(&done);
        let is_repeated = bad != "https://" && said.contains(bad);
        assert!(!is_repeated && !said.contains('\u{1b}'), "{said}");
    }
    assert_eq!(machine.open(&[], &[]).status.code(), Some(1));
    let many = ["https://example.com/"; 9];
    assert_eq!(machine.open(&many, &[]).status.code(), Some(4));
}

#[test]
fn a_real_browser_wins_where_it_can_be_seen() {
    let machine = Machine::new();
    machine.program("bin/firefox", "#!/bin/sh\necho \"firefox $*\" >&2\n");
    let page = "https://example.com/";
    for display in ["DISPLAY", "WAYLAND_DISPLAY"] {
        let done = machine.open(&[page], &[(display, ":0")]);
        assert_eq!(said(&done), format!("firefox {page}\n"));
    }
    assert!(said(&machine.open(&[page], &[])).contains("yourself"));
}

#[test]
fn an_address_with_a_user_name_is_said_not_to_be_offered() {
    let machine = Machine::new();
    let done = machine.open(&["https://ann:s3cret@example.com/"], &[]);
    let said = said(&done);
    assert!(said.contains("with a user name or a password"), "{said}");
    // These have none.
    for page in [
        "https://example.com/@ann",
        "https://example.com?to=ann@example.com",
        "https://example.com#@ann",
        "https://example.com\\@ann",
    ] {
        assert_eq!(machine.open(&[page], &[]).status.code(), Some(0), "{page}");
    }
}

/// A server that is stopped keeps what its client has handed to it, so the end of
/// the client is not the end of what it writes. And it may not end when told to.
const HANGS: &str = "trap '' TERM; sleep 40 & echo $! >> \"$0.left\"; sleep 40";

#[test]
fn a_tmux_that_hangs_holds_nobody_up() {
    // When it is asked who is there, and when it is to draw again.
    let cases = [
        (HANGS.to_string(), "Open this yourself"),
        (
            format!("case \"$*\" in *list-clients*) echo /dev/null; exit ;; esac\n{HANGS}"),
            "offers to open this",
        ),
    ];
    for (script, wanted) in cases {
        let machine = Machine::new();
        machine.program("bin/tmux", &format!("#!/bin/sh\n{script}\n"));
        let began = std::time::Instant::now();
        let env = [("TMUX", "/tmp/tmux-1000/triple-c-1,12,0")];
        // Each costs no time of its own. All that it writes is read, to the end.
        let done = machine.open(&["https://example.com/"; 8], &env);
        let took = began.elapsed();
        // They have ended by themselves if this fails.
        for left in machine.read("bin/tmux.left").lines() {
            let _ = Command::new("kill").arg(left).status();
        }
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
        assert_eq!(done.status.code(), Some(0));
        assert_eq!(said(&done).matches(wanted).count(), 8, "{done:?}");
    }
}

#[test]
fn a_page_that_got_only_a_part_is_drawn_anew() {
    let machine = Machine::new();
    let asked = machine.path("asked");
    let tmux = format!(
        "#!/bin/sh\necho \"$*\" >> {}\ncase \"$*\" in *list-clients*) echo /dev/full ;; esac\n",
        asked.display()
    );
    machine.program("bin/tmux", &tmux);
    let env = [("TMUX", "/tmp/tmux-1000/triple-c-1,12,0")];
    let done = machine.open(&["https://example.com/"], &env);
    assert!(said(&done).contains("Open this yourself"));
    let asked = machine.read("asked");
    assert!(asked.contains("refresh-client -t /dev/full"), "{asked}");
}
