//! Somebody at the page for the live test: `web/e2e/page/live.mjs` in Node.js,
//! which clicks through it in a browser, and asks here for what a person at the
//! page cannot do.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// How a line begins that asks for something.
const ASKS: &str = "ask: ";
/// How long the script has to say what it saw and to close its browser.
const LAST_WORDS: Duration = Duration::from_secs(60);

/// Dropped, the script is killed. The browser and all else it has started end
/// then too, since they lose the pipe to it.
pub struct Page {
    child: Child,
    says: Lines<BufReader<ChildStdout>>,
    answers: ChildStdin,
    /// When the test began: it says what the time is.
    start: Instant,
    /// What nobody may read.
    secret: String,
    /// All it said but its questions.
    said: Vec<String>,
    /// The browser's profile and whatever else it writes.
    _files: tempfile::TempDir,
}

impl Page {
    /// `work` is what the script has to know, and `shots` where it puts what
    /// the page looked like.
    pub fn open(
        service: SocketAddr,
        session: &str,
        work: &Value,
        shots: Option<&Path>,
        start: Instant,
    ) -> Page {
        let files = tempfile::tempdir().unwrap();
        let mut node = Command::new("node");
        node.arg(script())
            .env("SERVICE_HOST", service.ip().to_string())
            .env("SERVICE_PORT", service.port().to_string())
            .env("SESSION", session)
            .env("WORK", work.to_string())
            .env("TMPDIR", files.path())
            .env_remove("SHOTS")
            // Where the token for Proxmox is, is not its business.
            .env_remove("TCW_LIVE_PROXMOX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        if let Some(shots) = shots {
            node.env("SHOTS", shots);
        }
        let mut child = node.spawn().expect("cannot start node");
        Page {
            says: BufReader::new(child.stdout.take().unwrap()).lines(),
            answers: child.stdin.take().unwrap(),
            child,
            start,
            secret: session.into(),
            said: Vec::new(),
            _files: files,
        }
    }

    /// What it asks for next, or `None` once it has nothing more to say. What
    /// it says meanwhile is printed.
    pub async fn next(&mut self) -> Option<String> {
        while let Ok(Some(line)) = self.says.next_line().await {
            let line = line.replace(&self.secret, "[the session]");
            if let Some(asked) = line.strip_prefix(ASKS) {
                return Some(asked.into());
            }
            println!(
                "{:>6.1} s  page: {line}",
                self.start.elapsed().as_secs_f64()
            );
            self.said.push(line);
        }
        None
    }

    pub async fn answer(&mut self, answer: Value) {
        // It may be gone, which shows when it is waited for.
        let _ = self
            .answers
            .write_all(format!("{answer}\n").as_bytes())
            .await;
        let _ = self.answers.flush().await;
    }

    /// Waits until it has ended. The error is what it said last.
    pub async fn end(mut self) -> Result<(), String> {
        let last_words = async {
            while self.next().await.is_some() {}
            self.child.wait().await
        };
        let ended = timeout(LAST_WORDS, last_words).await;
        match ended {
            Ok(Ok(status)) if ExitStatus::success(&status) => Ok(()),
            Ok(status) => Err(format!("{status:?}\n{}", self.last_words())),
            Err(_) => Err(format!("it does not end\n{}", self.last_words())),
        }
    }

    fn last_words(&self) -> String {
        let from = self
            .said
            .iter()
            .rposition(|line| line.starts_with("FAILED"));
        self.said[from.unwrap_or(self.said.len().saturating_sub(20))..].join("\n")
    }

    /// The script, and all that it has started and they have.
    pub fn processes(&self) -> Vec<u32> {
        let mut found: Vec<u32> = self.child.id().into_iter().collect();
        let all = processes();
        let mut at = 0;
        while at < found.len() {
            let parent = found[at];
            found.extend(all.iter().filter(|(_, of, _)| *of == parent).map(|p| p.0));
            at += 1;
        }
        found
    }
}

/// Before anything is made: whether there is all that the script needs.
pub fn check() -> Result<(), String> {
    let modules = script().with_file_name("node_modules");
    if !modules.join("playwright-core").is_dir() {
        return Err("web/e2e/page has no node_modules: run npm ci there".into());
    }
    let node = std::process::Command::new("node").arg("--version").output();
    node.map(|_| ())
        .map_err(|error| format!("cannot start node: {error}"))
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../e2e/page/live.mjs")
}

/// Which of these still run.
pub fn running(ids: &[u32]) -> Vec<u32> {
    let all = processes().into_iter();
    // One that has ended, and that nobody has asked about, does not run.
    let run = all.filter(|(id, _, state)| ids.contains(id) && *state != 'Z');
    run.map(|(id, ..)| id).collect()
}

/// Every process with its parent and its state.
fn processes() -> Vec<(u32, u32, char)> {
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let of = all.filter_map(|entry| {
        let id: u32 = entry.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
        // The name before it may hold anything.
        let mut rest = stat.rsplit(") ").next()?.split(' ');
        let state = rest.next()?.chars().next()?;
        Some((id, rest.next()?.parse().ok()?, state))
    });
    of.collect()
}
