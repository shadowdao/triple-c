//! In real containers, over Docker and over the agent, and into the workspace
//! image with the real program. They have made-up data only, and no network.
//!
//! ```sh
//! cargo test move_to_web::tests::live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `TRIPLEC_MOVE_E2E_IMAGE` is a workspace image with `triple-c-agent` and Python.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

use super::super::{about, inside};
use super::secrets::{secret_home, MARK};
use super::*;
use crate::host::{AgentEndpoint, ContainerTarget};

pub(super) fn image() -> String {
    std::env::var("TRIPLEC_MOVE_E2E_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/shadowdao/triple-c-sandbox:latest".to_string())
}

pub(super) struct Machine(pub(super) String);

impl Machine {
    /// With this home folder. It goes by itself when it stops.
    pub(super) fn start(image: &str, world: &World) -> Machine {
        let name = format!("tcw-1d-move7-{}", uuid::Uuid::new_v4().simple());
        let run = [
            "run",
            "-d",
            "--rm",
            "--init",
            "--network",
            "none",
            "--memory",
            "2g",
            "--name",
            &name,
        ];
        docker(
            &[&run[..], &["--entrypoint", "sleep", image, "1500"]].concat(),
            b"",
        );
        let machine = Machine(name);
        let prepare = "id claude >/dev/null 2>&1 || useradd -m claude 2>/dev/null || adduser -D claude; mkdir -p /workspace";
        machine.exec("root", &["sh", "-c", prepare], b"");
        let packed = Command::new("tar")
            .arg("-cC")
            .arg(world.home.parent().unwrap())
            .arg("home")
            .arg("workspace")
            .output()
            .unwrap();
        // Links into the home folder still lead there.
        let unpack = "mkdir /t && tar -xC /t && cp -a /t/home/. /home/claude/ && cp -a /t/workspace/. /workspace/ \
            && chown -R claude /home/claude /workspace";
        machine.exec("root", &["sh", "-c", unpack], &packed.stdout);
        machine
    }

    pub(super) fn exec(&self, user: &str, command: &[&str], input: &[u8]) -> Output {
        docker(
            &[&["exec", "-i", "-u", user, &self.0], command].concat(),
            input,
        )
    }

    pub(super) fn inside(&self) -> Inside {
        Inside::Container(ContainerTarget::Docker {
            container_id: self.0.clone(),
        })
    }

    pub(super) fn start_agent(&self, token: &str) {
        let variable = format!("TRIPLEC_AGENT_TOKEN={token}");
        docker(
            &[
                "exec",
                "-d",
                "-u",
                "root",
                "-e",
                &variable,
                &self.0,
                "/usr/local/bin/triple-c-agent",
            ],
            b"",
        );
    }

    /// The agent, over a line that `docker exec` makes: no port is opened.
    pub(super) async fn agent(&self) -> Inside {
        let token = uuid::Uuid::new_v4().simple().to_string().repeat(2);
        self.start_agent(&token);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let name = self.0.clone();
        tokio::spawn(async move {
            while let Ok((mut near, _)) = listener.accept().await {
                let mut line = tokio::process::Command::new("docker")
                    .args(["exec", "-i", &name, "socat", "-", "TCP:127.0.0.1:47900"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                tokio::spawn(async move {
                    let (mut to, mut from) =
                        (line.stdin.take().unwrap(), line.stdout.take().unwrap());
                    let (mut read, mut write) = near.split();
                    let there = async {
                        let _ = tokio::io::copy(&mut read, &mut to).await;
                        let _ = to.shutdown().await;
                        drop(to);
                    };
                    let back = async {
                        let _ = tokio::io::copy(&mut from, &mut write).await;
                        let _ = write.shutdown().await;
                    };
                    tokio::join!(there, back);
                    let _ = line.start_kill();
                });
            }
        });
        let target = ContainerTarget::Agent(AgentEndpoint::loopback(port, token));
        for _ in 0..60 {
            if target.is_running().await.unwrap_or(false) {
                return Inside::Container(target);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("the agent does not answer");
    }

    pub(super) fn stop(&self) {
        let _ = Command::new("docker")
            .args(["stop", "-t", "0", &self.0])
            .output();
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn docker(arguments: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new("docker")
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let done = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(
        done.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done
}

/// Everything that is there, packed. What the app's own text says is left out:
/// its time is that of the copy.
async fn copied(
    inside: &Inside,
    world: &World,
) -> (Inventory, Plan, Vec<(Bundle, Vec<Packed>)>, Vec<Vec<u8>>) {
    let there = inventory::look(inside, &known()).await.unwrap();
    let choice = Choice {
        instructions: false,
        ..everything(&there)
    };
    let plan = plan::choose(inside, &known(), &choice, None).await.unwrap();
    let project = uuid::Uuid::new_v4().to_string();
    let mut copying = Copying::begin(&world.store, &project, MOVE, plan.clone()).unwrap();
    let (mut all, mut raw) = (Vec::new(), Vec::new());
    while let Some(bundle) = copying.bundle(inside, all.len() as u32 + 1).await.unwrap() {
        let data = whole(&copying, &bundle).await;
        all.push((bundle.clone(), unpacked(&data, bundle.number)));
        raw.push(data);
    }
    assert!(copying.stayed().next().is_none());
    (there, plan, all, raw)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the images"]
async fn it_works_in_old_and_foreign_images() {
    let world = secret_home();
    let mut seen: Vec<Vec<Vec<u8>>> = Vec::new();
    let own = image();
    // Older ones, one with an old Python, and those with none.
    for image in [
        own.as_str(),
        "ubuntu:24.04",
        "ubuntu:22.04",
        "python:3.9-slim",
        "debian:12-slim",
    ] {
        let machine = Machine::start(image, &world);
        let started = Instant::now();
        let (there, _, all, raw) = copied(&machine.inside(), &world).await;
        println!(
            "{image}: {:?}, mcp {:?}",
            started.elapsed(),
            there.not_copied.mcp_servers
        );
        assert_eq!(paths(&all).len(), 13, "{image}: {:?}", paths(&all));
        assert!(!format!("{there:?}").contains(MARK));
        for (_, files) in &all {
            assert!(files
                .iter()
                .all(|file| !String::from_utf8_lossy(&file.data).contains(MARK)));
        }
        // Without `jq` it does not know them, and says so.
        assert_eq!(there.not_copied.mcp_servers.is_some(), image == own);
        seen.push(raw);
    }
    // The same files are the same bundles, whatever they were read with.
    assert!(seen.iter().all(|raw| *raw == seen[0]));

    let machine = Machine::start("alpine:3.20", &world);
    assert_eq!(
        inventory::look(&machine.inside(), &known())
            .await
            .unwrap_err(),
        MoveError::Tools
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the images"]
async fn over_the_agent_it_is_the_same_and_the_program_places_it() {
    let world = secret_home();
    world.write(
        "skills/peel/SKILL.md",
        "---\nname: peel\nhooks: {}\n---\n!`id`\n",
    );
    let from = Machine::start(&image(), &world);
    // Some of it large, so that it does not fit into any buffer on the way.
    let more = "cd ~/.claude/projects/-workspace/11111111-1111-4111-8111-111111111111/tool-results && \
        head -c 40000000 /dev/urandom > large.bin && for n in $(seq 1 3000); do echo $n > many-$n.txt; done";
    from.exec("claude", &["bash", "-c", more], b"");
    let agent = from.agent().await;
    let started = Instant::now();
    let (there, plan, all, raw) = copied(&agent, &world).await;
    println!("agent: {:?}", started.elapsed());
    let started = Instant::now();
    let (_, _, _, over_docker) = copied(&from.inside(), &world).await;
    println!("docker: {:?}", started.elapsed());
    assert!(raw == over_docker);
    assert_eq!(paths(&all).len(), 13 + 3001);

    // Into a new system, by the program that is there.
    let empty = World::new();
    let to = Machine::start(&image(), &empty);
    let program = include_bytes!("../../../../../web/server/src/moves/triple-c-move");
    to.exec("claude", &["sh", "-c", "cat > /tmp/program"], program);
    let mut names = Vec::new();
    for (number, data) in raw.iter().enumerate() {
        names.push(format!("/tmp/bundle-{number}"));
        to.exec(
            "claude",
            &["sh", "-c", &format!("cat > /tmp/bundle-{number}")],
            data,
        );
    }
    let copy = serde_json::json!({"move": MOVE, "files": plan.files, "bytes": plan.bytes, "bundles": names});
    let place = [
        "/usr/bin/python3",
        "-I",
        "-c",
        include_str!("kit.py"),
        "/tmp/program",
        "place",
        "/home/claude/.claude",
    ];
    let items = to
        .exec("claude", &place, copy.to_string().as_bytes())
        .stdout;
    let items: Vec<serde_json::Value> = serde_json::from_slice(&items).unwrap();
    assert_eq!(items.len(), 7, "{items:#?}");
    assert!(
        items.iter().all(|item| item["status"] == "placed"),
        "{items:#?}"
    );
    let brought = items
        .iter()
        .find(|item| item["name"] == "skills/peel")
        .unwrap();
    assert_eq!(
        serde_json::from_value::<Words>(brought["brings"].clone()).unwrap(),
        there.skills[0].brings
    );

    let sums = |machine: &Machine| {
        let all: Vec<&str> = plan
            .batches
            .iter()
            .flatten()
            .map(|file| file.path.as_str())
            .collect();
        let script = "cd ~/.claude && xargs -0 sha256sum";
        String::from_utf8(
            machine
                .exec("claude", &["sh", "-c", script], all.join("\0").as_bytes())
                .stdout,
        )
        .unwrap()
    };
    assert_eq!(sums(&from), sums(&to));
    let marks = to.exec(
        "claude",
        &["sh", "-c", &format!("grep -rl {MARK} ~ /workspace; true")],
        b"",
    );
    assert!(marks.stdout.is_empty());
}

/// 8 GiB for nobody, if the app is closed or somebody cancels.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the images"]
async fn packing_ends_when_nobody_listens_any_more() {
    let world = World::filled();
    let machine = Machine::start(&image(), &world);
    let unit = format!("{FOLDER}/{FIRST}");
    let large = format!("truncate -s 200G ~/.claude/{unit}.jsonl");
    machine.exec("claude", &["sh", "-c", &large], b"");
    let count = |programs: &str| {
        let look = format!("pgrep -x '{programs}' | wc -l");
        let said = machine.exec("root", &["sh", "-c", &look], b"").stdout;
        String::from_utf8(said).unwrap().trim().to_string()
    };
    let agent = machine.agent().await;
    for inside in [machine.inside(), agent] {
        for is_pack in [true, false] {
            // More than a pipe holds, and the large one first.
            let work = async {
                if !is_pack {
                    let done = about::conversations(&inside, vec![unit.clone(); 5000]).await;
                    panic!("it reads for longer: {}", done.is_ok());
                }
                let mut paths = vec![format!("{unit}.jsonl")];
                paths.extend((0..5000).map(|n| format!("{FOLDER}/{n:050}")));
                let (names, length) = inside::names(paths.iter().map(String::as_str));
                let read = |from: &mut dyn Read| {
                    std::io::copy(from, &mut std::io::sink()).map_err(inside::broken)
                };
                let done = inside.run(inside::PACK, &length, names, read).await;
                panic!("it packs for longer: {done:?}");
            };
            let begun = async {
                while tokio::task::block_in_place(|| count("tar|grep")) != "1" {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            tokio::select! {
                () = work => {}
                _ = begun => {}
            }
            let gone = Instant::now();
            let all = "tar|gzip|timeout|grep|head|tail";
            while count(all) != "0" {
                let left = count(all);
                assert!(gone.elapsed() < Duration::from_secs(30), "{left} go on");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            println!("packing {is_pack}: nothing left after {:?}", gone.elapsed());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the images"]
async fn a_stop_ends_it_at_once_and_it_goes_on_later() {
    let world = World::filled();
    for over_agent in [false, true] {
        let machine = Machine::start(&image(), &world);
        let large = "head -c 250000000 /dev/urandom > ~/.claude/projects/-workspace/11111111-1111-4111-8111-111111111111/tool-results/large.bin";
        machine.exec("claude", &["sh", "-c", large], b"");
        let inside = if over_agent {
            machine.agent().await
        } else {
            machine.inside()
        };
        let there = inventory::look(&inside, &known()).await.unwrap();
        let plan = plan::choose(&inside, &known(), &everything(&there), None)
            .await
            .unwrap();
        let project = uuid::Uuid::new_v4().to_string();
        let mut copying = Copying::begin(&world.store, &project, MOVE, plan).unwrap();
        let name = Machine(machine.0.clone());
        let stopping = tokio::task::spawn_blocking(move || {
            std::thread::sleep(Duration::from_millis(700));
            name.stop();
            Instant::now()
        });
        let ended = copying.bundle(&inside, 1).await;
        let waited = stopping.await.unwrap().elapsed();
        println!("over the agent {over_agent}: {ended:?}, {waited:?} after the stop");
        assert!(matches!(
            ended,
            Err(MoveError::Interrupted | MoveError::NotRunning)
        ));
        assert!(waited < Duration::from_secs(20));
        assert!(!inside.is_running().await);
        drop(copying);

        // In a container that is made anew, after a restart of the app.
        let machine = Machine::start(&image(), &world);
        let mut copying = Copying::open(&world.store, &project).unwrap().unwrap();
        let bundle = copying.bundle(&machine.inside(), 1).await.unwrap().unwrap();
        assert_eq!(bundle.files, 14);
        let gone = copying.bundle(&machine.inside(), 2).await.unwrap();
        assert!(gone.is_none());
        assert_eq!(stayed(&copying).len(), 1);
        copying.end().unwrap();
    }
}
