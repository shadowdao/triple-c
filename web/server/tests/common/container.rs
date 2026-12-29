//! A container of the workspace image, for tests with the real agent and real files. It has
//! no network, and no port of it is opened: whatever talks to it does so over `docker exec`.

use std::io::Write;
use std::ops::Deref;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use super::machine::{agent, soon, Agent, AGENT_TOKEN};

/// It ends by itself after this, and is gone then, also if nobody is left to stop it.
const LASTS: &str = "14400";

/// Stopped when it is dropped, and gone with that.
pub struct Container(Named);

/// One that somebody else stops.
#[derive(Clone)]
pub struct Named(pub String);

impl Deref for Container {
    type Target = Named;

    fn deref(&self) -> &Named {
        &self.0
    }
}

impl Container {
    /// Its name begins with `name`. Claude Code's folder and the workspace belong to `claude`.
    pub fn start(image: &str, name: &str) -> Container {
        // Named before it is made, so that whatever goes wrong with it stops it.
        let container = Container(Named(format!("{name}-{}", Uuid::new_v4().simple())));
        docker(
            &[
                "run",
                "-d",
                "--rm",
                "--network",
                "none",
                "--memory",
                "3g",
                "--pids-limit",
                "1024",
                "--name",
                &container.0 .0,
                "--entrypoint",
                "sleep",
                image,
                LASTS,
            ],
            b"",
        );
        let prepare = "mkdir -p /workspace /home/claude/.claude && \
                       chown claude:claude /workspace /home/claude /home/claude/.claude";
        container.exec("root", &["sh", "-c", prepare], b"");
        container
    }
}

impl Named {
    /// What it prints. It must end well.
    pub fn exec(&self, user: &str, command: &[&str], input: &[u8]) -> Vec<u8> {
        let to = ["exec", "-i", "-u", user, &self.0];
        docker(&[&to, command].concat(), input).stdout
    }

    /// All that runs in it ends, and its files stay, as with a machine that is switched off
    /// and on.
    pub fn restart(&self) {
        docker(&["restart", "-t", "0", &self.0], b"");
    }

    /// Returns once it answers.
    pub async fn start_agent(&self) {
        let token = format!("TRIPLEC_AGENT_TOKEN={AGENT_TOKEN}");
        let program = "/usr/local/bin/triple-c-agent";
        let to = ["exec", "-d", "-u", "root", "-e", &token, &self.0, program];
        docker(&to, b"");
        let answers = "socat -u OPEN:/dev/null TCP:127.0.0.1:47900";
        soon(async {
            loop {
                let look = ["exec", &self.0, "sh", "-c", answers];
                let looked = Command::new("docker").args(look).output().unwrap();
                if looked.status.success() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
    }

    pub fn is_there(&self) -> bool {
        let look = ["container", "inspect", &self.0];
        let looked = Command::new("docker").args(look).output().unwrap();
        looked.status.success()
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let stop = ["stop", "-t", "0", &self.0 .0];
        let _ = Command::new("docker").args(stop).output();
    }
}

/// The agent of the container with this name. Each stream is one line into it.
pub fn agent_in(name: String) -> Agent {
    agent(move |stream| {
        let name = name.clone();
        async move {
            let mut line = tokio::process::Command::new("docker")
                .args(["exec", "-i", &name, "socat", "-", "TCP:127.0.0.1:47900"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (mut to, mut from) = (line.stdin.take().unwrap(), line.stdout.take().unwrap());
            let (mut read, mut write) = tokio::io::split(stream);
            let there = async move {
                let _ = tokio::io::copy(&mut read, &mut to).await;
                // Or the agent would wait for more, and the lines of a copy pile up.
                drop(to);
                // Its answer may still come.
                std::future::pending::<()>().await;
            };
            let back = async {
                let _ = tokio::io::copy(&mut from, &mut write).await;
                let _ = write.shutdown().await;
            };
            tokio::select! { () = there => {}, () = back => {} }
        }
    })
}

fn docker(arguments: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new("docker")
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("cannot run docker");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let done = child.wait_with_output().unwrap();
    writer.join().unwrap();
    let error = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "docker {}: {error}", arguments[0]);
    done
}
