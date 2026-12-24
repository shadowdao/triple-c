//! What a terminal is given, with the real agent, tmux and git.
//!
//! These tests need the workspace image and change the home and `/workspace` of
//! whoever runs them, so they are left out unless asked for, and refuse to run
//! where `TCW_DISPOSABLE` is not set. As the user `claude` in a container that
//! is thrown away afterwards, with `terminals-…` from `target/debug/deps`:
//! `TCW_DISPOSABLE=1 ./terminals-… --ignored --test-threads=1`

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use triple_c_web::agent::{AgentClient, ExecSpec};
use triple_c_web::git_access::{self, GitLogin};
use triple_c_web::injection::Injected;
use triple_c_web::terminals::{self, Kind, TerminalId};
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::connect;
use common::machine::{soon, AGENT_TOKEN};

const MARKER: &str = "marker5c0e";

fn assert_disposable() {
    let is_set = std::env::var_os("TCW_DISPOSABLE").is_some();
    assert!(is_set, "run this only where nothing is worth keeping");
}

/// Every command line that is seen on the machine until it is stopped.
struct Watch {
    is_done: Arc<AtomicBool>,
    seen: std::thread::JoinHandle<HashSet<String>>,
}

impl Watch {
    fn start() -> Watch {
        let is_done = Arc::new(AtomicBool::new(false));
        let done = is_done.clone();
        let seen = std::thread::spawn(move || {
            let mut seen = HashSet::new();
            while !done.load(Ordering::Relaxed) {
                for process in std::fs::read_dir("/proc").unwrap().flatten() {
                    if let Ok(line) = std::fs::read(process.path().join("cmdline")) {
                        seen.insert(String::from_utf8_lossy(&line).replace('\0', " "));
                    }
                }
            }
            seen
        });
        Watch { is_done, seen }
    }

    /// `expected` shows that it did look.
    fn assert_never(self, marker: &str, expected: &str) {
        self.is_done.store(true, Ordering::Relaxed);
        let seen = self.seen.join().unwrap();
        assert!(seen.iter().any(|line| line.contains(expected)), "{seen:?}");
        for line in seen {
            assert!(!line.contains(marker), "{line}");
        }
    }
}

/// What the script says as `claude`.
async fn says(client: &AgentClient, script: &str) -> String {
    let spec = ExecSpec {
        cmd: ["bash", "-c", script].map(String::from).to_vec(),
        user: "claude".into(),
        working_dir: Some("/tmp".into()),
        env: Vec::new(),
    };
    let done = soon(client.exec(&spec, 1 << 20)).await.unwrap();
    String::from_utf8(done.stdout).unwrap()
}

/// The screen of the terminal, once `text` is on it.
async fn shows(client: &AgentClient, id: TerminalId, text: &str) -> String {
    let look = format!("tmux -L triple-c-{} capture-pane -p -S -", id.0);
    let mut screen = String::new();
    for _ in 0..100 {
        screen = says(client, &look).await;
        if screen.contains(text) {
            return screen;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no {text:?} in {screen}");
}

async fn types(client: &AgentClient, id: TerminalId, line: &str) {
    let keys = format!("tmux -L triple-c-{} send-keys -l '{line}'", id.0);
    let enter = format!("tmux -L triple-c-{} send-keys Enter", id.0);
    says(client, &format!("{keys} && {enter}")).await;
}

fn given(pairs: &[(&str, &str)]) -> Injected {
    let mut given = Injected::default();
    for (name, value) in pairs {
        given.env.push(Zeroizing::new(format!("{name}={value}")));
    }
    given
}

fn login(host: &str, token: &str) -> GitLogin {
    GitLogin {
        host: host.into(),
        username: "a@b".into(),
        token: Zeroizing::new(token.into()),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the workspace image, see the top of the file"]
async fn the_shell_has_the_variable_and_ps_does_not_show_it() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let long = MARKER.repeat(10_000);
    let given = given(&[("APP_TOKEN", MARKER), ("LONG", &long)]);
    let watch = Watch::start();
    let id = TerminalId(Uuid::new_v4());
    soon(terminals::create(&client, id, Kind::Bash, "work", &given))
        .await
        .unwrap();

    // In capitals, so that what is typed is not taken for what is answered.
    types(&client, id, "echo \"${APP_TOKEN^^} ${#LONG} $TERM\"").await;
    let screen = shows(&client, id, &MARKER.to_uppercase()).await;

    assert!(screen.contains("100000 "), "{screen}");
    let ps = says(&client, "ps axww -o args").await;
    assert!(ps.contains("tmux") && !ps.contains(MARKER), "{ps}");
    watch.assert_never(MARKER, "new-session");
    assert!(soon(terminals::end(&client, id)).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the workspace image, see the top of the file"]
async fn git_reads_the_tokens_and_changes_nothing() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let file = "/dev/shm/triple-c-git/credentials";
    says(
        &client,
        "git config --global credential.helper 'cache --timeout=9'",
    )
    .await;
    let watch = Watch::start();
    let odd = format!("{MARKER}/@:%é");
    let both = [
        login("git.example.com:8443", &odd),
        login("example.org", MARKER),
    ];
    for _ in 0..2 {
        soon(git_access::sync(&client, &both)).await.unwrap();
    }
    watch.assert_never(MARKER, "triple-c-git");

    let modes =
        format!("stat -c '%a %U' /dev/shm/triple-c-git {file}; ls -A /dev/shm/triple-c-git");
    let modes = says(&client, &modes).await;
    assert_eq!(modes, "700 claude\n600 claude\ncredentials\n");
    // Theirs is still there, and ours is there once.
    let helpers = says(&client, "git config --global --get-all credential.helper").await;
    assert_eq!(helpers.lines().count(), 2, "{helpers}");
    assert!(helpers.starts_with("cache --timeout=9\n"), "{helpers}");
    let fill = async |host: &str| {
        let ask = format!(
            "printf 'protocol=https\nhost={host}\n\n' | GIT_TERMINAL_PROMPT=0 git credential fill"
        );
        says(&client, &ask).await
    };
    let answer = fill("git.example.com:8443").await;
    assert!(answer.contains("username=a@b\n"), "{answer}");
    assert!(answer.contains(&format!("password={odd}\n")), "{answer}");
    assert!(!fill("git.example.com").await.contains("password"));

    // What git learns from the user stays out, and a refusal takes nothing.
    let before = says(&client, &format!("cat {file}")).await;
    for (what, host) in [("approve", "typed.example.com"), ("reject", "example.org")] {
        let text = "protocol=https\nhost=HOST\nusername=a@b\npassword=typed\n\n";
        let text = text.replace("HOST", host);
        says(&client, &format!("printf '{text}' | git credential {what}")).await;
    }
    assert_eq!(says(&client, &format!("cat {file}")).await, before);

    soon(git_access::sync(&client, &both[1..])).await.unwrap();
    assert!(!fill("git.example.com:8443").await.contains("password"));
    soon(git_access::sync(&client, &[])).await.unwrap();
    assert_eq!(says(&client, "ls -A /dev/shm/triple-c-git").await, "");
    assert!(!fill("example.org").await.contains("password"));

    // Somebody else's link is not followed.
    says(
        &client,
        "rmdir /dev/shm/triple-c-git; mkdir /tmp/x; ln -s /tmp/x /dev/shm/triple-c-git",
    )
    .await;
    assert!(soon(git_access::sync(&client, &both)).await.is_err());
    assert_eq!(says(&client, "ls -A /tmp/x").await, "");
    says(&client, "rm /dev/shm/triple-c-git").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the workspace image, see the top of the file"]
async fn a_machine_is_set_up_in_a_terminal_that_stays() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let prepare = "git init -q -b main /tmp/app && cd /tmp/app &&
        git -c user.name=a -c user.email=a@example.com commit -q --allow-empty -m first &&
        git config --global url./tmp/.insteadOf https://git.example.com/ && echo good";
    assert_eq!(says(&client, prepare).await, "good\n");
    let repos = r#"[{"url":"https://git.example.com/app","branch":"main","folder":"my app"},
        {"url":"https://git.example.com/none","branch":null,"folder":"none"}]"#;
    // The last line has no end, and nothing after a failure is run.
    let script = "pwd\ngit -C 'my app' log --format=%s\necho \"left: ${!TRIPLE_C_*}.\"\n\
                  echo \"${APP_TOKEN^^}\"\nfalse\necho never";
    let given = given(&[
        ("APP_TOKEN", MARKER),
        ("TRIPLE_C_SETUP_REPOS", repos),
        ("TRIPLE_C_SETUP_SCRIPT", script),
    ]);
    let watch = Watch::start();
    let id = TerminalId(Uuid::new_v4());
    soon(terminals::create(&client, id, Kind::Setup, "Setup", &given))
        .await
        .unwrap();

    let screen = shows(&client, id, "ended with code 1").await;
    let marker = MARKER.to_uppercase();
    let lines = [
        "/workspace",
        "first",
        "left: .",
        &marker,
        "clone of none failed",
    ];
    for line in lines {
        assert!(screen.contains(line), "no {line:?} in {screen}");
    }
    assert!(!screen.contains("never"), "{screen}");
    watch.assert_never(MARKER, "new-session");
    types(
        &client,
        id,
        "echo \"still ${APP_TOKEN^^} in $PWD, ${!TRIPLE_C_*}.\"",
    )
    .await;
    shows(&client, id, &format!("still {marker} in /workspace, .")).await;
    let listed = soon(terminals::list(&client)).await.unwrap();
    let setup = listed.iter().find(|terminal| terminal.id == id).unwrap();
    assert_eq!(
        (setup.kind, setup.name.as_deref()),
        (Kind::Setup, Some("Setup"))
    );
    assert!(soon(terminals::end(&client, id)).await.unwrap());
}
