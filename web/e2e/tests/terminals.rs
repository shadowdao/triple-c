//! What a terminal is given, with the real agent, tmux and git.
//!
//! These tests change the home and `/workspace` of whoever runs them, so they
//! are left out unless asked for, and refuse to run where `TCW_DISPOSABLE` is
//! not set. `web/e2e/disposable.sh` runs them in a container that is thrown
//! away afterwards.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use triple_c_web::agent::{AgentClient, AgentError, ExecSpec};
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
#[ignore = "needs a container of its own, see the top of the file"]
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
#[ignore = "needs a container of its own, see the top of the file"]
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
        assert_eq!(soon(git_access::sync(&client, &both)).await.unwrap(), None);
    }
    watch.assert_never(MARKER, "triple-c-git");

    let modes =
        format!("stat -c '%a %U' /dev/shm/triple-c-git {file}; ls -A /dev/shm/triple-c-git");
    let modes = says(&client, &modes).await;
    assert_eq!(modes, "700 claude\n600 claude\ncredentials\nhelper\n");
    // Theirs is still there, and ours is there once.
    let helpers = says(&client, "git config --global --get-all credential.helper").await;
    assert_eq!(helpers.lines().count(), 2, "{helpers}");
    assert!(helpers.starts_with("cache --timeout=9\n"), "{helpers}");
    let fill = async |host: &str| {
        let ask = format!(
            "printf 'protocol=https\nhost={host}\n\n' | GIT_TERMINAL_PROMPT=0 git credential fill 2>&1"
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
    assert_eq!(says(&client, "ls -d /dev/shm/triple-c-git*").await, "");
    // And git says nothing of a helper that is gone.
    let answer = fill("example.org").await;
    assert!(
        !answer.contains("password") && !answer.contains("triple-c-git"),
        "{answer}"
    );

    // Somebody else's link is replaced, and what it leads to is left alone.
    let link = "mkdir /tmp/x; echo x > /tmp/x/credentials; ln -s /tmp/x /dev/shm/triple-c-git";
    for logins in [&both[..], &[]] {
        says(&client, link).await;
        soon(git_access::sync(&client, logins)).await.unwrap();
        assert_eq!(
            says(&client, "ls -A /tmp/x; cat /tmp/x/*").await,
            "credentials\nx\n"
        );
        let is_link = says(&client, "test -L /dev/shm/triple-c-git && echo yes").await;
        assert_eq!(is_link, "");
        assert_eq!(
            fill("example.org").await.contains("password"),
            !logins.is_empty()
        );
        soon(git_access::sync(&client, &[])).await.unwrap();
        says(&client, "rm -r /tmp/x").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn only_old_tokens_that_stay_keep_a_terminal_from_starting() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let new = [login("example.org", MARKER)];
    let dir = "/dev/shm/triple-c-git";
    says(&client, "rm -f ~/.gitconfig").await;
    for (before, after, why) in [
        ("touch ~/.gitconfig.lock", "rm ~/.gitconfig.lock", "locked"),
        ("echo '[' > ~/.gitconfig", "rm ~/.gitconfig", "repair it"),
        (
            "mkdir -p /dev/shm/triple-c-git/credentials/x",
            "true",
            "cannot be written",
        ),
    ] {
        says(&client, before).await;
        let problem = soon(git_access::sync(&client, &new)).await.unwrap();
        let problem = problem.expect(before);
        assert!(problem.contains(why), "{before}: {problem}");
        says(&client, after).await;
        assert_eq!(soon(git_access::sync(&client, &new)).await.unwrap(), None);
        soon(git_access::sync(&client, &[])).await.unwrap();
    }

    let stays = format!("mkdir -p {dir}/x && touch {dir}/x/y && chmod 0 {dir}/x");
    says(&client, &stays).await;
    let refused = soon(git_access::sync(&client, &[])).await;
    assert_eq!(refused, Err(AgentError::OldTokens));
    says(&client, &format!("chmod 700 {dir}/x")).await;
    assert_eq!(soon(git_access::sync(&client, &[])).await.unwrap(), None);
    says(&client, "rm -f ~/.gitconfig").await;
}

/// A repository behind a password, which two users have. Prints its port.
const SERVER: &str = r#"
import base64, http.server, os, ssl, subprocess
GOOD = [base64.b64encode(s).decode() for s in (b"a@b:marker5c0e", b"me:mine")]
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.headers.get("Authorization", "")[6:] not in GOOD:
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="git"')
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        path, _, query = self.path.partition("?")
        env = dict(os.environ, GIT_PROJECT_ROOT="/tmp/served", GIT_HTTP_EXPORT_ALL="1",
                   PATH_INFO=path, QUERY_STRING=query, REQUEST_METHOD=self.command,
                   CONTENT_TYPE=self.headers.get("Content-Type", ""),
                   CONTENT_LENGTH=str(len(body)))
        done = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True)
        head, _, content = done.stdout.partition(b"\r\n\r\n")
        self.send_response(200)
        for line in head.decode().split("\r\n"):
            self.send_header(*line.split(": ", 1))
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)
    do_POST = do_GET
    def log_message(self, *_):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/tmp/served.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
print(server.server_port, flush=True)
server.serve_forever()
"#;

struct Server {
    process: std::process::Child,
    host: String,
}

impl Server {
    async fn start(client: &AgentClient) -> Server {
        let prepare = "rm -rf /tmp/served; git init -q -b main /tmp/served/work &&
            cd /tmp/served/work &&
            git -c user.name=a -c user.email=a@example.com commit -q --allow-empty -m first &&
            git clone -q --bare . ../app.git &&
            openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
                -keyout /tmp/served.pem -out /tmp/served.crt 2> /dev/null &&
            cat /tmp/served.crt >> /tmp/served.pem && echo good";
        assert_eq!(says(client, prepare).await, "good\n");
        let mut process = std::process::Command::new("python3")
            .args(["-c", SERVER])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        let printed = process.stdout.take().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(printed), &mut port).unwrap();
        Server {
            process,
            host: format!("LocalHost:{}", port.trim()),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// git gives what has worked to every helper to keep, and tells every helper
/// what was refused.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn the_users_own_helper_learns_nothing_and_forgets_nothing() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let server = Server::start(&client).await;
    let clone = format!(
        "rm -rf /tmp/clone; GIT_TERMINAL_PROMPT=0 git clone -q https://{}/app.git /tmp/clone 2>&1 \
         && git -C /tmp/clone log --format=%s",
        server.host
    );
    let good = [login(&server.host, MARKER)];
    let bad = [login(&server.host, "refused")];
    let ask = |user: &str| {
        // As git asks: with the case that the URL has.
        let host = &server.host;
        format!("printf 'protocol=https\nhost={host}\n{user}\n'")
    };
    for helper in ["store", "cache"] {
        for is_first in [true, false] {
            for has_own in [true, false] {
                let case = format!("{helper}, first: {is_first}, has one: {has_own}");
                let add = format!("git config --global --add credential.helper {helper}");
                says(
                    &client,
                    "git credential-cache exit; rm -f ~/.gitconfig ~/.git-credentials
                     git config --global http.sslVerify false
                     git config --global credential.helper '!cat >> /tmp/told #'",
                )
                .await;
                if is_first {
                    says(&client, &add).await;
                }
                let done = soon(git_access::sync(&client, &good)).await.unwrap();
                assert_eq!(done, None, "{case}");
                if !is_first {
                    says(&client, &add).await;
                }
                if has_own {
                    let mine = ask("username=me\npassword=mine\n");
                    says(&client, &format!("{mine} | git credential-{helper} store")).await;
                }
                // What their helper has for the host, whoever's it is.
                let kept = async || {
                    let mut kept = Vec::new();
                    for ask in [ask(""), ask("username=a@b\\n")] {
                        let get = format!("{ask} | git credential-{helper} get");
                        kept.push(says(&client, &get).await);
                    }
                    kept
                };
                let before = kept().await;
                assert_eq!(before[0].contains("password=mine\n"), has_own, "{case}");
                assert_eq!(before[1], "", "{case}");

                assert_eq!(says(&client, &clone).await, "first\n", "{case}");
                assert_eq!(kept().await, before, "{case}");

                soon(git_access::sync(&client, &bad)).await.unwrap();
                // Theirs is used if it comes first.
                let works = is_first && has_own;
                let said = says(&client, &clone).await;
                assert_eq!(said == "first\n", works, "{case}: {said}");
                assert_eq!(kept().await, before, "{case}");
            }
        }
    }
    // One that does not know this form of a login is told whose was refused.
    let told = says(&client, "cat /tmp/told; rm /tmp/told").await;
    assert!(told.contains("\nusername=a@b\n"), "{told}");
    assert!(!told.contains(&format!("password={MARKER}")), "{told}");
    let everywhere = format!("grep -rlE '{MARKER}|refused' ~ 2> /dev/null");
    assert_eq!(says(&client, &everywhere).await, "");
    soon(git_access::sync(&client, &[])).await.unwrap();
    says(
        &client,
        "git credential-cache exit; rm -f ~/.gitconfig ~/.git-credentials",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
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
