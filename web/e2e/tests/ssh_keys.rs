//! What `ssh` makes of the keys that a system is given, with the real agent, `ssh` and
//! `sshd`.
//!
//! These tests change `/etc` and the home of `claude`, so they are left out unless asked for,
//! and refuse to run where `TCW_DISPOSABLE` is not set. They run as root, as the agent of a
//! system does. `web/e2e/disposable.sh` runs them in a container that is thrown away.

use std::collections::HashSet;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use serde_json::json;
use triple_c_web::agent::{AgentClient, AgentError, ExecSpec};
use triple_c_web::ssh_keys::on_system::{self, KeyFile};
use triple_c_web::ssh_keys::{Given, Reading};
use uuid::Uuid;

mod common;

use common::connect;
use common::machine::{soon, AGENT_TOKEN};

const FOLDER: &str = "/dev/shm/triple-c-keys";
const CONFIG: &str = "/etc/ssh/ssh_config.d/50-triple-c.conf";
const KNOWN: &str = "/etc/ssh/triple-c_known_hosts";

fn root(script: &str) -> String {
    let done = Command::new("bash").args(["-c", script]).output().unwrap();
    assert!(done.status.success(), "{script}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

/// What the script says as `claude`, errors too.
async fn says(client: &AgentClient, script: &str) -> String {
    let spec = ExecSpec {
        cmd: ["bash", "-c", &format!("exec 2>&1; {script}")]
            .map(String::from)
            .to_vec(),
        user: "claude".into(),
        working_dir: Some("/tmp".into()),
        env: Vec::new(),
    };
    let done = soon(client.exec(&spec, 1 << 20)).await.unwrap();
    let text = String::from_utf8(done.stdout).unwrap();
    // What "ssh" says each time without a terminal.
    text.replace(
        "Pseudo-terminal will not be allocated because stdin is not a terminal.\r\n",
        "",
    )
}

/// What the script says as somebody else on the system.
fn eve(script: &str) -> String {
    let done = Command::new("runuser")
        .args(["-u", "eve", "--", "bash", "-c", script])
        .output();
    let done = done.unwrap();
    assert!(done.status.success(), "{script}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

/// The hosts that lead to the server here.
const HOSTS: &str = "git.example.com other.example.com a.lan.example.com box unknown.example.com";

/// A server that says which key somebody has signed in with, and the public key that it is
/// known by. What there was of an earlier test is gone.
fn server() -> &'static str {
    assert!(
        std::env::var_os("TCW_DISPOSABLE").is_some(),
        "run this only where nothing is worth keeping"
    );
    static KEY: OnceLock<String> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        root(&format!(
            "echo 127.0.0.1 {HOSTS} >> /etc/hosts
             mkdir -p /run/sshd /srv/test && usermod -p '*' eve
             ssh-keygen -q -t ed25519 -N '' -f /srv/test/host
             git init -q --bare /srv/test/repo.git && chown -R eve: /srv/test/repo.git
             printf '%s\\n' 'Port 22' 'ListenAddress 127.0.0.1' 'HostKey /srv/test/host' \
                 'AuthorizedKeysFile /srv/test/authorized' 'StrictModes no' 'UsePAM no' \
                 'PasswordAuthentication no' 'KbdInteractiveAuthentication no' \
                 'PerSourcePenalties no' > /srv/test/config
             /usr/sbin/sshd -f /srv/test/config < /dev/null > /dev/null 2>&1"
        ));
        let public = std::fs::read_to_string("/srv/test/host.pub").unwrap();
        public.split(' ').take(2).collect::<Vec<_>>().join(" ")
    });
    root(&format!(
        "rm -rf {FOLDER} {CONFIG} {KNOWN} {KNOWN}.d /home/claude/.ssh /tmp/x /tmp/eve
         install -d -m 700 -o claude -g claude /home/claude/.ssh
         : > /srv/test/authorized"
    ));
    key
}

struct Pair {
    private: String,
    public: String,
}

impl Pair {
    fn new() -> Pair {
        let folder = root("mktemp -d /srv/test/XXXXXX");
        let file = format!("{}/key", folder.trim());
        root(&format!(
            "ssh-keygen -q -t ed25519 -N '' -C marker -f {file}"
        ));
        let read = |file: &str| std::fs::read_to_string(file).unwrap();
        let (private, public) = (read(&file), read(&format!("{file}.pub")));
        // Or a search of the disk would find it.
        root(&format!("rm -r {}", folder.trim()));
        Pair { private, public }
    }

    /// Lets it in at the server, which then says `name`.
    fn is_let_in(&self, name: &str) {
        let line = format!("command=\"echo in-with-{name}\" {}", self.public.trim());
        root(&format!("echo '{line}' >> /srv/test/authorized"));
    }

    /// Lines of the file that no other key has.
    fn marks(&self) -> Vec<String> {
        let lines: Vec<_> = self.private.lines().collect();
        lines[2..lines.len() - 1]
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    async fn file(&self, name: &str, hosts: &[&str], host_keys: &str) -> KeyFile {
        let given = json!({
            "private_key": self.private, "hosts": hosts, "host_keys": host_keys,
        });
        let given: Given = serde_json::from_value(given).unwrap();
        let wanted = given.read(&Reading::default(), Uuid::new_v4()).await;
        let key = wanted.ok().unwrap().whole().unwrap();
        KeyFile::new(Uuid::new_v4(), name, Box::new(key))
    }

    /// As one of the user's own.
    fn is_own(&self, name: &str) {
        std::fs::write(format!("/home/claude/.ssh/{name}"), &self.private).unwrap();
        root(&format!(
            "chown claude: /home/claude/.ssh/{name}; chmod 600 /home/claude/.ssh/{name}"
        ));
    }
}

async fn sync(client: &AgentClient, keys: &[KeyFile]) -> Option<&'static str> {
    soon(on_system::sync(client, keys)).await.unwrap()
}

/// As a job of cron has it: no terminal, and next to nothing in the environment.
fn job(what: &str) -> String {
    format!("env -i HOME=/home/claude PATH=/usr/bin:/bin setsid sh -c '{what}' < /dev/null")
}

fn ssh(host: &str) -> String {
    job(&format!("ssh -o ConnectTimeout=20 eve@{host}"))
}

/// All that is in the user's `.ssh`, with modes, times and content.
fn own_files() -> String {
    root(
        "cd /home/claude/.ssh && find . -printf '%p %m %u %T@ %s\\n' | sort &&
         find . -type f -exec sha256sum {} + | sort",
    )
}

/// Every process with one of the marks in its command line or its environment.
struct Watch {
    is_done: Arc<AtomicBool>,
    seen: std::thread::JoinHandle<(HashSet<String>, HashSet<String>)>,
}

impl Watch {
    fn start(marks: Vec<String>) -> Watch {
        let is_done = Arc::new(AtomicBool::new(false));
        let done = is_done.clone();
        let seen = std::thread::spawn(move || {
            let (mut lines, mut with_marks) = (HashSet::new(), HashSet::new());
            while !done.load(Ordering::Relaxed) {
                for process in std::fs::read_dir("/proc").unwrap().flatten() {
                    let read = |name: &str| {
                        let text = std::fs::read(process.path().join(name)).unwrap_or_default();
                        String::from_utf8_lossy(&text).replace('\0', " ")
                    };
                    let (line, environment) = (read("cmdline"), read("environ"));
                    let has_one = |text: &str| marks.iter().any(|mark| text.contains(mark));
                    assert!(!has_one(&line), "{line}");
                    if has_one(&environment) {
                        with_marks.insert(read("cmdline"));
                    }
                    lines.insert(line);
                }
            }
            (lines, with_marks)
        });
        Watch { is_done, seen }
    }

    fn end(self) -> (HashSet<String>, HashSet<String>) {
        self.is_done.store(true, Ordering::Relaxed);
        self.seen.join().unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn each_key_works_at_its_hosts_and_is_nowhere_else() {
    let host_key = server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let own = Pair::new();
    own.is_own("id_ed25519");
    root(
        "cd /home/claude/.ssh && printf 'Host elsewhere\\n  Port 7\\n' > config &&
         echo '# mine' > known_hosts && chown claude: *",
    );
    let before = own_files();
    let line = |hosts: &str| format!("{hosts} {host_key}");
    let pairs: Vec<Pair> = (0..10).map(|_| Pair::new()).collect();
    let mut keys = Vec::new();
    // More than a server lets anybody try, each for a host of its own.
    for (number, pair) in pairs[..8].iter().enumerate() {
        let host = format!("h{number}.example.com");
        keys.push(pair.file(&format!("Other {number}"), &[&host], "").await);
    }
    // Two for one host.
    let lines = line("git.example.com");
    keys.push(pairs[8].file("first", &["git.example.com"], &lines).await);
    let hosts = ["git.example.com", "*.lan.example.com"];
    // Those of the first go with it.
    let lines = line("git.example.com") + "\n" + &line("a.lan.example.com");
    keys.push(pairs[9].file("second", &hosts, &lines).await);
    pairs[9].is_let_in("second");
    own.is_let_in("own");

    let marks: Vec<String> = pairs.iter().flat_map(Pair::marks).collect();
    // The first program that the shell starts says what it was given.
    let stat = "/usr/local/bin/stat";
    let script = "#!/bin/sh\nenv > /tmp/given\nexec /usr/bin/stat \"$@\"\n";
    std::fs::write(stat, script).unwrap();
    root(&format!("chmod 755 {stat}"));
    assert_eq!(sync(&client, &keys).await, None);
    root(&format!("rm {stat}"));
    let given = root("cat /tmp/given; rm /tmp/given");
    assert!(
        given.contains("PATH=") && !given.contains("TRIPLE_C"),
        "{given}"
    );
    let watch = Watch::start(marks.clone());
    for _ in 0..3 {
        assert_eq!(sync(&client, &keys).await, None);
    }
    let git = "ssh -o BatchMode=yes eve@git.example.com";
    // In a terminal, and in a job.
    assert_eq!(says(&client, git).await, "in-with-second\n");
    assert_eq!(
        says(&client, &ssh("git.example.com")).await,
        "in-with-second\n"
    );
    assert_eq!(
        says(&client, &ssh("a.lan.example.com")).await,
        "in-with-second\n"
    );
    let (lines, with_marks) = watch.end();
    for expected in ["triple-c-keys", "triple-c-ssh", "ssh -o"] {
        assert!(
            lines.iter().any(|line| line.contains(expected)),
            "{expected}: {lines:?}"
        );
    }
    // The shell that writes them, and what it is before it starts a program.
    for line in &with_marks {
        assert!(line.contains(" triple-c-keys"), "{line}");
    }

    // Nobody else can read them, and they are on no disk.
    let modes = format!("stat -c '%a %U' {FOLDER} {FOLDER}/* | sort | uniq -c | xargs");
    assert_eq!(root(&modes), "10 600 claude 1 700 claude\n");
    let modes = format!("stat -c '%a %U' {CONFIG} {KNOWN} {KNOWN}.d/* | uniq -c | xargs");
    assert_eq!(root(&modes), "4 644 root\n");
    for mark in &marks {
        let search = format!(
            "grep -rlsF --exclude-dir=proc --exclude-dir=sys --exclude-dir=dev -e '{mark}' \
             /etc /home /root /run /srv /tmp /var /workspace || true"
        );
        assert_eq!(root(&search), "");
    }

    // A usual name of the user's is tried where ours do not help.
    root("sed -i /in-with-second/d /srv/test/authorized");
    assert_eq!(says(&client, git).await, "in-with-own\n");

    // git, too, and with a host whose name was typed in another way.
    let line = format!(
        "command=\"git-upload-pack /srv/test/repo.git\" {}",
        pairs[8].public.trim()
    );
    root(&format!("echo '{line}' > /srv/test/authorized"));
    let list = job("git ls-remote ssh://eve@git.example.com/x && echo good");
    assert_eq!(says(&client, &list).await, "good\n");

    // One was withdrawn, and then all.
    let left = keys.split_off(9);
    pairs[8].is_let_in("first");
    assert_eq!(sync(&client, &left).await, None);
    for folder in [FOLDER, &format!("{KNOWN}.d")] {
        assert_eq!(root(&format!("ls -A {folder} | cut -d- -f1")), "second\n");
    }
    let answer = says(&client, git).await;
    assert!(answer.contains("Permission denied (publickey)"), "{answer}");
    assert_eq!(sync(&client, &[]).await, None);
    assert_eq!(
        root(&format!(
            "ls -d {FOLDER} {CONFIG} {KNOWN}* 2>/dev/null || true"
        )),
        ""
    );
    assert_eq!(sync(&client, &[]).await, None);

    assert_eq!(own_files(), before);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_host_is_known_or_refused_and_never_taken_on_trust() {
    let host_key = server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let pair = Pair::new();
    pair.is_let_in("it");
    let failed = "Host key verification failed";
    // Nobody is there to be asked.
    let hosts = ["git.example.com", "unknown.example.com"];
    let line = format!("git.example.com {host_key}");
    let key = pair.file("a", &hosts, &line).await;
    assert_eq!(sync(&client, &[key]).await, None);
    assert_eq!(says(&client, &ssh("git.example.com")).await, "in-with-it\n");
    assert!(says(&client, &ssh("unknown.example.com"))
        .await
        .contains(failed));
    // What the user knows, and what the system does, counts as before.
    for file in ["/home/claude/.ssh/known_hosts", "/etc/ssh/ssh_known_hosts"] {
        root(&format!("echo 'unknown.example.com {host_key}' > {file}"));
        assert_eq!(
            says(&client, &ssh("unknown.example.com")).await,
            "in-with-it\n"
        );
        root(&format!("rm {file}"));
    }
    // Another key than what is known.
    let other = Pair::new();
    let other: Vec<_> = other.public.split(' ').take(2).collect();
    let line = format!("git.example.com {}", other.join(" "));
    let key = pair.file("a", &hosts, &line).await;
    assert_eq!(sync(&client, &[key]).await, None);
    let answer = says(&client, &ssh("git.example.com")).await;
    assert!(
        answer.contains(failed) && answer.contains("HAS CHANGED"),
        "{answer}"
    );
    // One of two that are for the host is enough, and what another key says is not asked: a name
    // of its own can lead to that host.
    root("printf 'Host alias\\n  HostName git.example.com\\n' > /home/claude/.ssh/config");
    let right = format!("git.example.com {host_key}");
    let right = pair.file("right", &["git.example.com"], &right).await;
    let plain = pair.file("plain", &["alias"], "").await;
    let wrong = pair.file("wrong", &["*.example.com"], &line).await;
    for (keys, git, alias) in [
        (vec![right, plain, wrong], "in-with-it\n", failed),
        (
            vec![
                pair.file(
                    "own",
                    &["alias", "git.example.com"],
                    &format!("git.example.com {host_key}"),
                )
                .await,
            ],
            "in-with-it\n",
            "in-with-it\n",
        ),
    ] {
        assert_eq!(sync(&client, &keys).await, None);
        assert_eq!(says(&client, &ssh("git.example.com")).await, git);
        let answer = says(&client, &ssh("alias")).await;
        assert!(answer.contains(alias), "{answer}");
    }
    // The three that everybody knows are found, on port 443 too.
    for host in [
        "github.com",
        "gitlab.com",
        "bitbucket.org",
        "[ssh.github.com]:443",
        "[altssh.gitlab.com]:443",
        "[altssh.bitbucket.org]:443",
    ] {
        let found = root(&format!(
            "ssh-keygen -F '{host}' -f {KNOWN} | grep -c found"
        ));
        assert_eq!(found, "3\n", "{host}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_configuration_of_the_users_own_comes_first() {
    let host_key = server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let (own, ours) = (Pair::new(), Pair::new());
    own.is_own("work");
    let config = "Host git.example.com\n  User eve\n  IdentityFile ~/.ssh/work\n  \
                  IdentitiesOnly yes\nHost short\n  HostName git.example.com\n  User eve\n";
    std::fs::write("/home/claude/.ssh/config", config).unwrap();
    root("chown claude: /home/claude/.ssh/config");
    let before = own_files();
    let line = format!("git.example.com {host_key}");
    let key = ours.file("ours", &["git.example.com"], &line).await;
    assert_eq!(sync(&client, &[key]).await, None);
    ours.is_let_in("ours");
    let git = job("ssh git.example.com");
    assert_eq!(says(&client, &git).await, "in-with-ours\n");
    own.is_let_in("own");
    assert_eq!(says(&client, &git).await, "in-with-own\n");
    root("sed -i /in-with-own/d /srv/test/authorized");

    // An alias is a name of its own.
    let short = job("ssh short");
    let answer = says(&client, &short).await;
    assert!(!answer.contains("in-with"), "{answer}");
    let key = ours
        .file("ours", &["git.example.com", "short"], &line)
        .await;
    assert_eq!(sync(&client, &[key]).await, None);
    assert_eq!(says(&client, &short).await, "in-with-ours\n");
    assert_eq!(own_files(), before);
}

/// Whoever is first after a restart can make the folder, and what tells "ssh" of it is there.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn nothing_of_somebody_else_is_used_or_in_the_way() {
    let host_key = server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let (ours, planted) = (Pair::new(), Pair::new());
    let line = format!("git.example.com {host_key}");
    let keys = [ours.file("ours", &["git.example.com"], &line).await];
    ours.is_let_in("ours");
    planted.is_let_in("planted");
    std::fs::write("/tmp/planted", &planted.private).unwrap();
    let git = ssh("git.example.com");
    let whole = "mkdir -m 755 DIR && cp /tmp/planted DIR/NAME && chmod 644 DIR/NAME";
    // Else "ssh" would refuse the planted one for its mode alone.
    let whole_own = whole.replace("644", "600");
    let plants = [
        whole.replace("DIR", FOLDER),
        format!(
            "{} && ln -s /tmp/eve {FOLDER}",
            whole.replace("DIR", "/tmp/eve")
        ),
        // To a folder of the user's own.
        format!("ln -s /tmp/x {FOLDER}"),
        format!("touch {FOLDER}"),
        format!("mkfifo -m 666 {FOLDER}"),
    ];
    for plant in plants {
        assert_eq!(sync(&client, &keys).await, None);
        assert_eq!(says(&client, &git).await, "in-with-ours\n");
        let name = root(&format!("ls {FOLDER}"));
        let mine = whole_own
            .replace("DIR", "/tmp/x")
            .replace("NAME", name.trim());
        assert_eq!(says(&client, &mine).await, "");
        root(&format!("rm -r {FOLDER}"));
        eve(&plant.replace("NAME", name.trim()));
        // Before anybody opens a terminal, and after it.
        for is_after in [false, true] {
            let answer = says(&client, &git).await;
            assert!(
                answer.contains("Permission denied"),
                "{plant}, {is_after}: {answer}"
            );
            if !is_after {
                let why = sync(&client, &keys).await.expect(&plant);
                assert!(why.contains("another account"), "{why}");
            }
        }
        // Nothing was written into it, and it does not keep a terminal from starting.
        let search = format!(
            "grep -rlF '{}' /tmp/eve /tmp/x {FOLDER}/ -D skip || true",
            ours.marks()[0]
        );
        assert_eq!(root(&format!("{{ {search}; }} 2>/dev/null")), "");
        assert_eq!(sync(&client, &[]).await, None);
        root(&format!("rm -rf {FOLDER} /tmp/eve /tmp/x"));
    }

    // One of the user's own is replaced, and what a link leads to is left alone.
    for mine in [
        "mkdir /tmp/x && echo x > /tmp/x/y && ln -s /tmp/x DIR",
        "mkdir -m 777 DIR && ln -s /tmp/planted DIR/link && mkdir DIR/more && echo x > DIR/.old",
        "echo x > DIR",
    ] {
        says(&client, &mine.replace("DIR", FOLDER)).await;
        assert_eq!(sync(&client, &keys).await, None, "{mine}");
        assert_eq!(
            root(&format!("stat -c '%a %F' {FOLDER}; ls -A {FOLDER} | wc -l")),
            "700 directory\n1\n",
            "{mine}"
        );
        assert_eq!(says(&client, &git).await, "in-with-ours\n", "{mine}");
        assert_eq!(sync(&client, &[]).await, None);
    }
    // A folder and a link that are called as a key is.
    for other in ["mkdir -p NAME/more", "ln -s /tmp/x/y NAME"] {
        assert_eq!(sync(&client, &keys).await, None);
        let name = root(&format!("ls -d {FOLDER}/*"));
        let other = format!("rm NAME && {other}").replace("NAME", name.trim());
        says(&client, &other).await;
        assert_eq!(sync(&client, &keys).await, None, "{other}");
        assert_eq!(says(&client, &git).await, "in-with-ours\n", "{other}");
    }
    assert_eq!(root("cat /tmp/x/y; ls /tmp/planted"), "x\n/tmp/planted\n");
    root("rm -r /tmp/x /tmp/planted");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn only_old_keys_that_stay_keep_a_terminal_from_starting() {
    server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let pair = Pair::new();
    let keys = [pair
        .file("a", &["*.example.com", "git.example.com"], "")
        .await];
    let stays = format!("mkdir -p {FOLDER}/x && touch {FOLDER}/x/y && chmod 0 {FOLDER}/x");
    for keys in [&keys[..], &[]] {
        says(&client, &stays).await;
        let refused = soon(on_system::sync(&client, keys)).await;
        assert_eq!(refused, Err(AgentError::OldKeys));
        says(&client, &format!("chmod 700 {FOLDER}/x")).await;
        assert_eq!(sync(&client, keys).await, None);
    }
    // One that may not be written.
    assert_eq!(sync(&client, &keys).await, None);
    says(&client, &format!("chmod 500 {FOLDER}")).await;
    assert_eq!(sync(&client, &[]).await, None);
    assert_eq!(root(&format!("ls -d {FOLDER} 2>/dev/null || true")), "");

    // An older system, whose ssh does not read the folder, and one without ssh.
    let config = "/etc/ssh/ssh_config";
    for (before, after, why) in [
        (
            "sed -i.old 's/^Include/#&/' FILE",
            "mv FILE.old FILE",
            "does not include",
        ),
        ("mv FILE FILE.old", "mv FILE.old FILE", "cannot be read"),
        (
            "mv /usr/bin/ssh /usr/bin/ssh.old",
            "mv /usr/bin/ssh.old /usr/bin/ssh",
            "no ssh",
        ),
        // Something there cannot be replaced.
        (
            "rm -f CONF; mkdir -p CONF/x",
            "rm -rf CONF",
            "cannot be written",
        ),
    ] {
        let with_names = |script: &str| script.replace("FILE", config).replace("CONF", CONFIG);
        root(&with_names(before));
        let problem = sync(&client, &keys).await.expect(before);
        assert!(problem.contains(why), "{before}: {problem}");
        // They are there all the same, for who names one.
        assert_eq!(root(&format!("ls {FOLDER} | wc -l")), "1\n");
        root(&with_names(after));
        assert_eq!(sync(&client, &keys).await, None, "{after}");
    }
    // What is of a key that is not there any more goes at least, also if nothing can be put
    // in its place.
    let other = [pair
        .file(
            "b",
            &["b.example.com"],
            &format!("b.example.com {}", pair.public),
        )
        .await];
    root(
        r#"mkdir -p /opt/real /opt/was
        cp -L /usr/bin/mv /usr/bin/rm /opt/real && cp -P /usr/bin/mv /usr/bin/rm /opt/was
        printf '%s\n' '#!/bin/sh' 'case "$*" in */etc/ssh/*) exit 1 ;; esac' \
            'exec "/opt/real/${0##*/}" "$@"' > /opt/fails && chmod 755 /opt/fails"#,
    );
    let put = |from: &str, tool: &str| {
        root(&format!(
            "cp -P {from} /opt/next && /opt/real/mv -fT /opt/next /usr/bin/{tool}"
        ));
    };
    let in_etc = format!("ls -d {CONFIG} {KNOWN}* 2>/dev/null || true");
    put("/opt/fails", "mv");
    let problem = sync(&client, &other).await.unwrap();
    assert!(problem.contains("cannot be written"), "{problem}");
    assert_eq!(root(&in_etc), "");
    // If not even that can go, no terminal starts, unless it is of the same keys.
    put("/opt/was/mv", "mv");
    assert_eq!(sync(&client, &keys).await, None);
    let before = root(&in_etc);
    assert_eq!(before.lines().count(), 2, "{before}");
    for tool in ["mv", "rm"] {
        put("/opt/fails", tool);
    }
    let problem = sync(&client, &keys).await.unwrap();
    assert!(problem.contains("from before still hold"), "{problem}");
    for keys in [&other[..], &[]] {
        let refused = soon(on_system::sync(&client, keys)).await;
        assert_eq!(refused, Err(AgentError::OldHosts));
    }
    for tool in ["mv", "rm"] {
        put(&format!("/opt/was/{tool}"), tool);
    }
    assert_eq!(sync(&client, &[]).await, None);
    assert_eq!(root(&in_etc), "");

    // Root's own configuration can run programs.
    root("mkdir -p /root/.ssh && echo 'Match exec \"touch /tmp/ran\"' > /root/.ssh/config");
    assert_eq!(sync(&client, &keys).await, None);
    assert_eq!(
        root("ls /tmp/ran 2>/dev/null || true; rm -r /root/.ssh"),
        ""
    );
    // The folder was not there yet.
    root("mv /etc/ssh/ssh_config.d /etc/ssh/away");
    assert_eq!(sync(&client, &keys).await, None);
    root("rm -r /etc/ssh/ssh_config.d && mv /etc/ssh/away /etc/ssh/ssh_config.d");
}

/// As many as there can be, and as long.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn whatever_a_host_is_ssh_can_read_it() {
    server();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let pair = Pair::new();
    let long = |first: usize| {
        let label = "Ab".repeat(31);
        format!("h{first:02}.{label}.{label}.{label}.example.com")
    };
    let many: Vec<String> = (0..20).map(long).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let few = ["2001:db8::1", "192.0.2.7", "my_box", "*.lan", "GitHub.com"];
    let keys = [
        pair.file("many", &many, "").await,
        pair.file("few", &few, "").await,
    ];
    assert_eq!(sync(&client, &keys).await, None);
    let identities = async |host: &str| {
        let ask =
            format!("ssh -G {host} | grep '^identityfile /dev/shm' | cut -d/ -f5 | cut -d- -f1");
        says(&client, &ask).await
    };
    for host in [many[0], many[19], &many[7].to_lowercase()] {
        assert_eq!(identities(host).await, "many\n", "{host}");
    }
    for host in [
        "2001:db8::1",
        "192.0.2.7",
        "my_box",
        "a.b.lan",
        "GitHub.com",
        "github.com",
    ] {
        assert_eq!(identities(host).await, "few\n", "{host}");
        let ask = format!("ssh -G {host} | grep -c '^globalknownhostsfile .*triple-c'");
        assert_eq!(says(&client, &ask).await, "1\n", "{host}");
    }
    for host in ["example.com", "lan", "2001:db8::2", "192.0.2.70"] {
        assert_eq!(identities(host).await, "", "{host}");
    }
    assert_eq!(sync(&client, &[]).await, None);
}
