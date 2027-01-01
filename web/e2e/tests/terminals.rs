//! What a terminal is given, with the real agent, tmux and git.
//!
//! These tests change the home and `/workspace` of whoever runs them, so they
//! are left out unless asked for, and refuse to run where `TCW_DISPOSABLE` is
//! not set. `web/e2e/disposable.sh` runs them in a container that is thrown
//! away afterwards.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine};
use triple_c_web::agent::{AgentClient, AgentError, ExecSpec};
use triple_c_web::finishing::{self, Address, Problem};
use triple_c_web::git_access::{self, GitLogin};
use triple_c_web::injection::Injected;
use triple_c_web::terminals::{self, Kind, TerminalId};
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::machine::{soon, AGENT_TOKEN, HANGS};
use common::{connect, Page};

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

fn command(script: &str) -> ExecSpec {
    ExecSpec {
        cmd: ["bash", "-c", script].map(String::from).to_vec(),
        user: "claude".into(),
        working_dir: Some("/tmp".into()),
        env: Vec::new(),
    }
}

/// What the script says as `claude`.
async fn says(client: &AgentClient, script: &str) -> String {
    let spec = command(script);
    let done = soon(client.exec(&spec, 1 << 20)).await.unwrap();
    String::from_utf8(done.stdout).unwrap()
}

/// The screen of the terminal, once `text` is on it.
async fn shows(client: &AgentClient, id: TerminalId, text: &str) -> String {
    let look = format!("tmux -L triple-c-{} capture-pane -p -S -", id.0);
    let mut screen = String::new();
    let began = Instant::now();
    while began.elapsed() < HANGS {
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
    soon(terminals::create(
        &client,
        id,
        Kind::Bash,
        None,
        "work",
        &given,
    ))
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
    // However the URL says the host.
    let answer = fill("Example.ORG:443").await;
    assert!(answer.contains(&format!("password={MARKER}\n")), "{answer}");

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

    // A link of the user's own is replaced, and what it leads to is left alone.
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
        // git waits for its end for ever.
        (
            "rm ~/.gitconfig; mkfifo ~/.gitconfig",
            "rm ~/.gitconfig",
            "repair it",
        ),
        (
            "mkdir -p /dev/shm/triple-c-git/credentials/x",
            "true",
            "cannot be written",
        ),
    ] {
        says(&client, before).await;
        let problem = git_access::sync(&client, &new).await.unwrap();
        let problem = problem.expect(before);
        assert!(problem.contains(why), "{before}: {problem}");
        says(&client, after).await;
        assert_eq!(soon(git_access::sync(&client, &new)).await.unwrap(), None);
        soon(git_access::sync(&client, &[])).await.unwrap();
    }

    // One that may not be written can be removed all the same.
    soon(git_access::sync(&client, &new)).await.unwrap();
    says(&client, &format!("chmod 500 {dir}")).await;
    assert_eq!(soon(git_access::sync(&client, &[])).await.unwrap(), None);
    assert_eq!(says(&client, &format!("ls -d {dir}")).await, "");

    let stays = format!("mkdir -p {dir}/x && touch {dir}/x/y && chmod 0 {dir}/x");
    says(&client, &stays).await;
    let refused = soon(git_access::sync(&client, &[])).await;
    assert_eq!(refused, Err(AgentError::OldTokens));
    says(&client, &format!("chmod 700 {dir}/x")).await;
    assert_eq!(soon(git_access::sync(&client, &[])).await.unwrap(), None);
    says(&client, "rm -f ~/.gitconfig").await;
}

/// What the script says as somebody else on the system.
async fn eve(client: &AgentClient, script: &str) -> String {
    let script = format!("sudo -n -u eve bash -c \"$(cat << 'END'\n{script}\nEND\n)\"");
    says(client, &script).await
}

/// Eve's helper leaves the name of whoever runs it, and a login of hers.
const PLANT: &str = "mkdir -m 755 /dev/shm/triple-c-git && cd /dev/shm/triple-c-git &&
    echo 'id -un > /tmp/ran/by; echo username=eve; echo password=eve' > helper &&
    echo https://eve:eve@example.org > credentials && echo planted";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn nothing_of_somebody_else_is_used_or_in_the_way() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let new = [login("example.org", MARKER)];
    says(&client, "rm -f ~/.gitconfig; mkdir -m 777 /tmp/ran").await;
    assert_eq!(eve(&client, "id -un").await, "eve\n");
    let unplant = "rm -r /dev/shm/triple-c-git /tmp/eve";
    let link = PLANT.replace("/dev/shm/triple-c-git", "/tmp/eve")
        + " && ln -s /tmp/eve /dev/shm/triple-c-git";
    // Theirs, but it is Eve who says that it is used.
    let to_ours = "ln -s /tmp/ours /dev/shm/triple-c-git && echo planted";
    let ours = PLANT.replace("/dev/shm/triple-c-git", "/tmp/ours");
    assert_eq!(says(&client, &ours).await, "planted\n");
    // As it was in the first version of this.
    let old = "git config --global credential.helper \
        '!test ! -r /dev/shm/triple-c-git/helper || sh /dev/shm/triple-c-git/helper'";
    let assert_unused = async |case: &str| {
        let fill = "printf 'protocol=https\nhost=example.org\n\n' |
            GIT_TERMINAL_PROMPT=0 git credential fill 2>&1";
        let answer = says(&client, fill).await;
        assert!(!answer.contains("password="), "{case}: {answer}");
        assert!(!answer.contains("triple-c-git"), "{case}: {answer}");
        assert_eq!(says(&client, "ls /tmp/ran").await, "", "{case}");
    };
    for plant in [PLANT, &link, to_ours] {
        // The tokens were withdrawn, or are gone with a restart.
        for is_restart in [false, true] {
            let case = format!("{plant}, restart: {is_restart}");
            assert_eq!(soon(git_access::sync(&client, &new)).await.unwrap(), None);
            if is_restart {
                says(&client, "rm -r /dev/shm/triple-c-git").await;
            } else {
                soon(git_access::sync(&client, &[])).await.unwrap();
            }
            assert_eq!(eve(&client, plant).await, "planted\n", "{case}");
            assert_unused(&case).await;

            // Terminals start, and the owner reads why git has no tokens.
            for logins in [&new[..], &[]] {
                says(&client, old).await;
                let problem = soon(git_access::sync(&client, logins)).await.unwrap();
                assert_eq!(problem.is_some(), !logins.is_empty(), "{case}");
                let is_told = problem.is_none_or(|why| why.contains("another account"));
                assert!(is_told, "{case}: {problem:?}");
                assert_unused(&case).await;
            }
            eve(&client, unplant).await;
            says(&client, old).await;
            assert_eq!(soon(git_access::sync(&client, &new)).await.unwrap(), None);
            let lines = says(&client, "git config --global --get-all credential.helper").await;
            assert!(
                lines.lines().count() == 1 && lines.contains("-O ."),
                "{lines}"
            );
            soon(git_access::sync(&client, &[])).await.unwrap();
        }
    }
    says(&client, "rm -rf /tmp/ran /tmp/ours ~/.gitconfig").await;
}

/// Eve puts her folder there in the moment in which the owner's goes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_swap_at_the_wrong_moment_runs_nothing_of_somebody_else() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    says(&client, "rm -f ~/.gitconfig; mkdir -m 777 /tmp/ran").await;
    let new = [login("example.org", MARKER)];
    assert_eq!(soon(git_access::sync(&client, &new)).await.unwrap(), None);
    let race = "
        line=$(git config --global --get-all credential.helper)
        dir=/dev/shm/triple-c-git
        cat > /tmp/swap << 'END'
            helper=$1; end=$((SECONDS + 5))
            while [ $SECONDS -lt $end ]; do
                mkdir -m 755 $2 2> /dev/null && echo \"$helper\" > $2/helper && touch /tmp/ran/$3
                rm -rf $2 2> /dev/null
            done
END
        chmod 644 /tmp/swap
        rm -r $dir
        sudo -n -u eve bash /tmp/swap 'touch /tmp/ran/bad' $dir eve &
        bash /tmp/swap : $dir claude &
        while kill -0 $! 2> /dev/null; do
            for _ in $(seq 20); do sh -c \"${line#!} get\" < /dev/null; done
        done > /dev/null 2>&1
        wait
        ls /tmp/ran";
    // Both had it at times, and nothing of Eve's was run.
    assert_eq!(says(&client, race).await, "claude\neve\n");
    says(&client, "rm -rf /tmp/ran /tmp/swap ~/.gitconfig").await;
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
    soon(terminals::create(
        &client,
        id,
        Kind::Setup,
        None,
        "Setup",
        &given,
    ))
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

/// What runs in a terminal finds its tmux in $TMUX, and can begin sessions there.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_terminal_is_found_whatever_else_its_tmux_has() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let given = Injected::default();
    let on = async |id: TerminalId, order: &str| {
        let order = format!("tmux -L triple-c-{} {order} 2>&1; echo $?", id.0);
        says(&client, &order).await
    };
    let new = async || {
        let id = TerminalId(Uuid::new_v4());
        let made = terminals::create(&client, id, Kind::Bash, None, "work", &given);
        soon(made).await.unwrap();
        types(&client, id, "tmux new-session -d -s dev sleep 900").await;
        let began = Instant::now();
        while on(id, "has-session -t dev").await != "0\n" {
            assert!(began.elapsed() < HANGS, "it begins nothing");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        id
    };
    let is_listed = async |id: TerminalId| {
        let all = soon(terminals::list(&client)).await.unwrap();
        let one = all.into_iter().find(|terminal| terminal.id == id);
        one.map(|one| (one.kind, one.name))
    };
    let find = async |id| soon(terminals::find(&client, id)).await;

    let id = new().await;
    // What tmux says if nobody tells it which one is meant.
    let newest = on(id, "display-message -p '#{session_name}'").await;
    assert_eq!(newest, "dev\n0\n");
    assert_eq!(find(id).await, Ok(Some(Kind::Bash)));
    let name = Some("work".to_owned());
    assert_eq!(is_listed(id).await, Some((Kind::Bash, name)));
    // It is the one that a page is attached to.
    let (room, size) = (client.terminal_room().unwrap(), (80, 24));
    let attached = terminals::attach(&client, room, id, size.0, size.1);
    let attached = soon(attached).await.unwrap();
    let mut clients = String::new();
    let began = Instant::now();
    while clients.is_empty() && began.elapsed() < HANGS {
        let order = "list-clients -F '#{session_name}' | head -n 1 #";
        clients = on(id, order).await;
    }
    assert_eq!(clients, "bash\n");
    drop(attached);
    // With another name it still runs.
    on(id, "rename-session -t '$0' other").await;
    assert_eq!(find(id).await, Err(AgentError::Broken));
    on(id, "rename-session -t other bash").await;
    assert_eq!(soon(terminals::end(&client, id)).await, Ok(true));
    // Its socket is still there, with nobody behind it.
    assert_eq!(find(id).await, Ok(None));
    assert_eq!(soon(terminals::end(&client, id)).await, Ok(false));

    // It ends by itself, and what it has begun goes on.
    let id = new().await;
    on(id, "send-keys -t '$0:' exit Enter").await;
    let began = Instant::now();
    while find(id).await != Ok(None) {
        assert!(began.elapsed() < HANGS, "it does not end");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(on(id, "has-session -t dev").await, "0\n");
    assert_eq!(is_listed(id).await, None);
    on(id, "kill-server").await;
    // One that never was has no socket.
    let never = TerminalId(Uuid::new_v4());
    assert_eq!(find(never).await, Ok(None));
    assert_eq!(soon(terminals::end(&client, never)).await, Ok(false));

    // It runs, and tmux cannot ask it.
    let id = new().await;
    let socket = format!("/tmp/tmux-$(id -u)/triple-c-{}", id.0);
    says(&client, &format!("chmod 000 {socket}")).await;
    assert_eq!(find(id).await, Err(AgentError::Broken));
    let ended = soon(terminals::end(&client, id)).await;
    assert_eq!(ended, Err(AgentError::Broken));
    says(&client, &format!("chmod 700 {socket}")).await;
    assert_eq!(soon(terminals::end(&client, id)).await, Ok(true));
}

/// Answers one request like a program that waits for a browser, writes what it
/// was sent to `/tmp/asked-PORT`, and ends.
const LISTENER: &str = r#"
import socket, sys
address, port = sys.argv[1], int(sys.argv[2])
family = socket.AF_INET6 if ":" in address else socket.AF_INET
with socket.socket(family) as listening:
    listening.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listening.bind((address, port))
    listening.listen()
    print("listens", flush=True)
    caller = listening.accept()[0]
    asked = b""
    while not asked.endswith(b"\r\n\r\n"):
        asked += caller.recv(4096)
    open(f"/tmp/asked-{port}", "wb").write(asked)
    caller.sendall(b"HTTP/1.1 200 OK\r\n\r\n<p>" + b"Signed in. " * 5000)
    caller.close()
"#;

/// Wherever a program listens, and nobody on the system sees the address.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_sign_in_is_finished_wherever_its_program_listens() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let none = soon(finishing::listeners(&client)).await.unwrap();
    for (address, port) in [("127.0.0.1", 8250), ("::1", 8251), ("0.0.0.0", 8252)] {
        let start = format!(
            "python3 -c '{LISTENER}' {address} {port} > /tmp/listens-{port} 2>&1 &
             until grep -q listens /tmp/listens-{port}; do sleep 0.1; done"
        );
        says(&client, &start).await;
        let found = soon(finishing::listeners(&client)).await.unwrap();
        let new: Vec<_> = found.keys().filter(|p| !none.contains_key(p)).collect();
        assert_eq!(new, [&port], "{address}");

        let given = format!("http://localhost:{port}/callback?code={MARKER}");
        let given = Address::parse(&given).unwrap();
        let watch = Watch::start();
        let done = soon(finishing::finish(&client, &given, &found)).await;
        let answer = done.unwrap_or_else(|problem| panic!("{address}: {problem:?}"));
        assert_eq!(answer.status, 200);
        assert!(
            answer.text.starts_with("Signed in. Signed in."),
            "{address}"
        );
        let expected = if address == "::1" {
            "socat"
        } else {
            "terminals"
        };
        watch.assert_never(MARKER, expected);

        let asked = says(&client, &format!("cat /tmp/asked-{port}")).await;
        let start = format!("GET /callback?code={MARKER} HTTP/1.1\r\n");
        assert!(asked.starts_with(&start), "{asked}");
        // It has ended, so nothing listens. From then on neither way hangs.
        says(
            &client,
            &format!("while pgrep -f 'asked-.* {port}$'; do sleep 0.1; done"),
        )
        .await;
        let done = soon(finishing::finish(&client, &given, &found)).await;
        assert_eq!(done, Err(Problem::Unreached), "{address}");
        let found = soon(finishing::listeners(&client)).await.unwrap();
        assert_eq!(found, none, "{address}");
    }
    // One that takes the address and breaks off has it all the same.
    let script = LISTENER.replace(
        "caller.sendall(",
        "caller.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, bytes([1, 0, 0, 0] + [0] * 4)); \
         sys.exit(caller.close()); caller.sendall(",
    );
    for (address, port) in [("127.0.0.1", 8253), ("::1", 8254)] {
        let start = format!(
            "python3 -c '{script}' {address} {port} > /tmp/listens-{port} 2>&1 &
             until grep -q listens /tmp/listens-{port}; do sleep 0.1; done"
        );
        says(&client, &start).await;
        let found = soon(finishing::listeners(&client)).await.unwrap();
        let given = Address::parse(&format!("http://localhost:{port}/callback")).unwrap();
        let done = soon(finishing::finish(&client, &given, &found)).await;
        assert_eq!(done, Err(Problem::Unreadable), "{address}");
    }
    // Nothing stays behind of the way to ::1.
    says(&client, "while pgrep socat; do sleep 0.1; done").await;
}

/// As the service attaches a page.
async fn page(client: &AgentClient, id: TerminalId) -> Page {
    let attach = format!(
        "exec tmux -L triple-c-{} -f /etc/triple-c/tmux.conf attach-session",
        id.0
    );
    let mut spec = command(&attach);
    spec.env = vec!["TERM=xterm-256color".into()];
    Page::new(soon(client.attach(&spec, 100, 30)).await.unwrap())
}

const OPEN: &str = include_str!("../../server/src/pages/open.sh");

/// The same, but what it starts may take long: on a machine whose disk stalls, a program
/// that is started for the first time does. The real one says then that nobody looks.
fn patient_open() -> String {
    let mut text = OPEN.to_owned();
    for (from, to) in [
        ("timeout -k 1 2 ", "timeout -k 1 50 "),
        ("read -r -t 4 ", "read -r -t 60 "),
    ] {
        assert_eq!(text.matches(from).count(), 1, "{from}");
        text = text.replace(from, to);
    }
    text
}

/// Writes a program to `/tmp`.
async fn put(client: &AgentClient, name: &str, text: &str) {
    // Another one may be running from the file that is there.
    let put = format!(
        "printf %s \"$TEXT\" > /tmp/{name}.new && chmod 755 /tmp/{name}.new &&
         mv /tmp/{name}.new /tmp/{name}"
    );
    let mut spec = command(&put);
    spec.env = vec![format!("TEXT={text}")];
    assert_eq!(soon(client.exec(&spec, 1024)).await.unwrap().exit_code, 0);
}

/// With the real tmux: it drops the sequence from a terminal's own output, and
/// what an agent runs has no terminal to write to.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn a_program_asks_each_attached_page_once() {
    assert_disposable();
    // Only for what must not come.
    const QUIET: Duration = Duration::from_secs(2);
    let (client, _live) = connect(AGENT_TOKEN).await;
    put(&client, "open.sh", &patient_open()).await;
    let id = TerminalId(Uuid::new_v4());
    soon(terminals::create(
        &client,
        id,
        Kind::Bash,
        None,
        "work",
        &given(&[]),
    ))
    .await
    .unwrap();

    // Nobody looks: then it is printed.
    let asks = |path: &str| {
        format!("setsid -w bash -c \"/tmp/open.sh https://example.com/{path}; echo ended-\\$?\"")
    };
    types(&client, id, &asks("nobody")).await;
    let screen = shows(&client, id, "ended-0").await;
    assert!(screen.contains("Open this yourself"), "{screen}");

    let long = "a".repeat(6000);
    let (mut one, mut other) = (page(&client, id).await, page(&client, id).await);
    // What tmux draws first shows that it knows of the page.
    for page in [&mut one, &mut other] {
        page.until_drawn("ended-0").await;
    }
    let script = asks("$(printf a%.0s {1..6000})");
    types(&client, id, &script).await;
    let wanted = [format!("https://example.com/{long}")];
    // Once each, however long somebody waits.
    for (which, page) in [("one", &mut one), ("other", &mut other)] {
        page.until_asked(1).await;
        page.until_quiet(QUIET).await;
        let asked = page.asked();
        let lengths: Vec<_> = asked.iter().map(String::len).collect();
        let screen = shows(&client, id, "").await;
        assert!(asked == wanted, "{which}: {lengths:?} {screen}");
        page.forget();
    }

    // What a terminal only prints asks for nothing, wrapped for tmux or not, nor in two
    // pieces, in a title, or in a link, which tmux passes on.
    for (n, fake) in [
        "printf \"\\033]7777;open;aHR0cDovL2EuYi8=;end\\a\\033Ptmux;\\033\\033]7777;open;\
         aHR0cDovL2EuYi8=;end\\a\\033\\\\\"",
        "printf \"\\033]77\"; sleep 1; printf \"77;open;aHR0cDovL2EuYi8=;end\\a\"",
        "printf \"\\033]2;x\\033]7777;open;aHR0cDovL2EuYi8=;end\\a\\033\\134\"",
        "printf \"\\033]8;;http://a/\\033]7777;open;aHR0cDovL2EuYi8=;end\\aT\\033]8;;\\a\"",
    ]
    .into_iter()
    .enumerate()
    {
        // What is printed after it shows that tmux has read it. As it is typed it is another.
        types(&client, id, &format!("{fake}; echo after-$((70 + {n}))")).await;
        one.until_drawn(&format!("after-{}", 70 + n)).await;
        one.until_quiet(Duration::from_secs(1)).await;
        assert_eq!(one.asked(), [""; 0], "{fake}");
        one.forget();
    }

    // With a character for ESC ] that is different: tmux passes it on as text, at once and
    // to a page that comes later. So the page must not take it for a sequence, and does not:
    // see `what_a_terminal_only_prints_is_no_sequence` in `page/tests.mjs`.
    let printed = "\u{9d}7777;open;aHR0cDovL2EuYi8=;end";
    let fake = "clear; printf \"text\\302\\2357777;open;aHR0cDovL2EuYi8=;end\\033[1mx\\033[m\"";
    types(&client, id, fake).await;
    one.until_drawn(printed).await;
    one.until_quiet(QUIET).await;
    assert_eq!(one.asked(), [""; 0]);

    // A page that comes later is told nothing of the one that was asked for.
    let mut late = page(&client, id).await;
    late.until_drawn(printed).await;
    late.until_quiet(QUIET).await;
    assert_eq!(late.asked(), [""; 0]);

    // One that takes nothing any more holds nobody up for long, while the others hear it.
    // Its terminal always has room for a short address.
    drop((other, late));
    // With its real limits.
    put(&client, "open.sh", OPEN).await;
    let stuck = format!(
        "python3 -c 'import os, pty, time
if pty.fork()[0] == 0:
    os.environ[\"TERM\"] = \"xterm-256color\"
    os.execvp(\"tmux\", [\"tmux\", \"-L\", \"triple-c-{}\", \"attach-session\"])
time.sleep(600)' > /dev/null 2>&1 &",
        id.0
    );
    says(&client, &stuck).await;
    let noise = "(while :; do echo $RANDOM$RANDOM$RANDOM$RANDOM; done) & sleep 3";
    types(&client, id, noise).await;
    let reads = tokio::spawn(async move {
        one.until_asked(1).await;
        one.asked()
    });
    let began = Instant::now();
    let socket = format!(
        "$(tmux -L triple-c-{} display-message -p '#{{socket_path}}')",
        id.0
    );
    let hand =
        format!("sleep 2; TMUX={socket},1,0 timeout 50 /tmp/open.sh https://example.com/$(printf a%.0s {{1..6000}}) 2>&1");
    let said = says(&client, &hand).await;
    assert!(said.contains("offers to open this"), "{said}");
    // For good would be until the one that takes nothing ends, ten minutes later.
    let took = began.elapsed();
    assert!(took < Duration::from_secs(45), "{took:?}");
    assert!(soon(reads).await.unwrap() == wanted);
    assert!(soon(terminals::end(&client, id)).await.unwrap());
}

/// A program that listens at a port, and has the stand-in open a sign-in that ends there, in
/// the way that it is told.
const SIGNS_IN: &str = r#"
import os, socket, subprocess, sys, time, urllib.parse, webbrowser
way, tool = sys.argv[1], "/tmp/open.sh"
there = socket.create_server(("", 0), family=socket.AF_INET6 if way == "six" else socket.AF_INET)
port = there.getsockname()[1]
end = f"http://localhost:{port}/callback"
if way == "six":
    end = f"http://[::1]:{port}/callback"
if way == "elsewhere":
    end = f"http://localhost:{port - 1 or 1}/callback"
if way == "encoded":
    end = urllib.parse.quote(f"http://127.0.0.1:{port}/callback", safe="")
page = f"https://example.com/{way}?a=b&redirect_uri={end}&state=x"
if way == "two":
    page += f"&redirect_uri={end}"
if way == "fragment":
    page = f"https://example.com/{way}?a=b#&redirect_uri={end}"
if way == "shell":
    subprocess.run(["sh", "-c", f"sh -c \"{tool} '{page}'; true\"; true"])
elif way == "webbrowser":
    os.environ["BROWSER"] = tool
    webbrowser.open_new_tab(page)
elif way == "session":
    subprocess.Popen([tool, page], start_new_session=True).wait()
elif way == "detached":
    # What has started it is gone before it looks.
    subprocess.run(["sh", "-c", f"(sleep 1; exec {tool} '{page}') &"])
    time.sleep(3)
elif way == "beside" and os.fork() == 0:
    # Listens, but has not asked for the page.
    time.sleep(3)
elif way == "beside":
    there.close()
    subprocess.run([tool, page])
elif way == "over":
    there.close()
    subprocess.run([tool, page])
else:
    subprocess.run([tool, page])
"#;

/// Whoever signs in listens where the sign-in ends, and starts the browser itself. One that
/// opens a link in somebody else's text does not, so nothing says that it waits for it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of its own, see the top of the file"]
async fn only_a_program_that_listens_there_is_said_to_wait() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    put(&client, "open.sh", &patient_open()).await;
    put(&client, "signs_in.py", SIGNS_IN).await;
    let id = TerminalId(Uuid::new_v4());
    let none = given(&[]);
    soon(terminals::create(
        &client,
        id,
        Kind::Bash,
        None,
        "work",
        &none,
    ))
    .await
    .unwrap();
    let mut one = page(&client, id).await;
    one.until("a prompt", |page| !page.drawn().is_empty()).await;
    for (way, is_waited_for) in [
        ("direct", true),
        ("encoded", true),
        ("six", true),
        ("shell", true),
        ("webbrowser", true),
        ("session", true),
        ("detached", false),
        ("beside", false),
        ("over", false),
        ("elsewhere", false),
        ("two", false),
        ("fragment", false),
    ] {
        types(&client, id, &format!("python3 /tmp/signs_in.py {way}")).await;
        one.until_asked(1).await;
        // Another one would be there right after it.
        one.until_quiet(Duration::from_secs(1)).await;
        let (asked, drawn) = (one.asked(), one.drawn());
        assert!(
            asked.len() == 1 && asked[0].contains(way),
            "{way}: {asked:?}"
        );
        let said = drawn.split("\x1b]7777;waits;").nth(1);
        let said = said.map(|one| STANDARD.decode(one.split(";end\x07").next().unwrap()));
        let said = said.map(|one| String::from_utf8(one.unwrap()).unwrap());
        assert_eq!(said.is_some(), is_waited_for, "{way}");
        assert!(said.is_none_or(|one| one == asked[0]), "{way}");
        one.forget();
    }
    assert!(soon(terminals::end(&client, id)).await.unwrap());
}
