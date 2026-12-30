//! The scripts run here as they would in a container, with a home folder that
//! is made up. Everything that must not travel has a mark in it, and no mark
//! may be in a bundle, an error or what is shown.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};

use futures_util::StreamExt;
use tokio::io::AsyncReadExt;

use super::brings::{Word, Words};
use super::copying::Copying;
use super::copying::{Bundle, StayedWhy};
use super::error::MoveError;
use super::inside::Inside;
use super::inventory::{self, Inventory, Known};
use super::plan::{self, Choice, Plan, Yes};
use super::rules::Why;
use crate::host::{AttachedExec, ExecChunk};

mod against_the_program;
#[cfg(target_os = "linux")]
mod folders;
#[cfg(target_os = "linux")]
mod hostile;
mod keys;
mod live;
#[cfg(target_os = "linux")]
mod live_copy;
#[cfg(target_os = "linux")]
mod packing;
mod parts;
#[cfg(target_os = "linux")]
mod project;
#[cfg(target_os = "linux")]
mod review;
#[cfg(target_os = "linux")]
mod secrets;
#[cfg(target_os = "linux")]
mod sending;
#[cfg(target_os = "linux")]
mod sending_files;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
mod whole;

// ── the scripts, on this computer ────────────────────────────────────────────

fn exits() -> &'static Mutex<BTreeMap<String, i64>> {
    static EXITS: OnceLock<Mutex<BTreeMap<String, i64>>> = OnceLock::new();
    EXITS.get_or_init(Default::default)
}

pub async fn exit_code(id: &str) -> Option<i64> {
    for _ in 0..500 {
        if let Some(code) = exits().lock().unwrap().get(id) {
            return Some(*code);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    None
}

pub fn open_here(command: Vec<String>) -> Result<AttachedExec, MoveError> {
    let mut child = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Not killed: that would only hit `timeout`, and what it watches over
        // would go on for ever. As in a container, it ends with its input, also
        // if this program is killed.
        .spawn()
        .unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let stdin = child.stdin.take().unwrap();
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    let out = forward(
        child.stdout.take().unwrap(),
        sender.clone(),
        ExecChunk::StdOut,
    );
    let err = forward(child.stderr.take().unwrap(), sender, ExecChunk::StdErr);
    let known = id.clone();
    tokio::spawn(async move {
        tokio::join!(out, err);
        let code = child
            .wait()
            .await
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(-1);
        exits().lock().unwrap().insert(known, code.into());
    });
    let output = futures_util::stream::unfold(receiver, |mut receiver| async {
        receiver.recv().await.map(|chunk| (Ok(chunk), receiver))
    });
    Ok(AttachedExec {
        exec_id: id,
        output: output.boxed(),
        input: Box::pin(stdin),
    })
}

async fn forward(
    mut from: impl tokio::io::AsyncRead + Unpin,
    to: tokio::sync::mpsc::Sender<ExecChunk>,
    kind: fn(bytes::Bytes) -> ExecChunk,
) {
    let mut data = vec![0; 8192];
    while let Ok(size @ 1..) = from.read(&mut data).await {
        // As Docker and the agent do, it reads on when nobody listens any more: a
        // program does not notice.
        let _ = to
            .send(kind(bytes::Bytes::copy_from_slice(&data[..size])))
            .await;
    }
}

// ── a made-up project ────────────────────────────────────────────────────────

const PROJECT: &str = "00000000-0000-4000-8000-00000000000a";
const MOVE: &str = "00000000-0000-4000-8000-000000000001";
const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const FOLDER: &str = "projects/-workspace";

struct World {
    /// Goes with the test.
    _root: tempfile::TempDir,
    claude: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    store: PathBuf,
    /// Scripts in the place of ours that have this text in them.
    instead: Mutex<Vec<(String, String)>>,
}

fn unit(id: &str) -> String {
    format!("{FOLDER}/{id}")
}

impl World {
    fn new() -> World {
        let root = tempfile::tempdir().unwrap();
        let (home, workspace) = (root.path().join("home"), root.path().join("workspace"));
        let claude = home.join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        World {
            claude,
            home,
            workspace,
            store: root.path().join("store"),
            instead: Mutex::default(),
            _root: root,
        }
    }

    fn write(&self, path: &str, data: impl AsRef<[u8]>) -> PathBuf {
        put(&self.claude, path, data)
    }

    /// Two conversations, one with work and a plan, notes, and one of each of the others.
    fn filled() -> World {
        let world = World::new();
        world.write(
            &format!("{FOLDER}/{FIRST}.jsonl"),
            conversation("How do beans grow?", Some("green-beans")),
        );
        world.write(
            &format!("{FOLDER}/{FIRST}/subagents/agent-a1.jsonl"),
            "{\"a\":1}\n",
        );
        world.write(
            &format!("{FOLDER}/{FIRST}/subagents/agent-a1.meta.json"),
            "{}",
        );
        world.write(
            &format!("{FOLDER}/{FIRST}/tool-results/toolu_01.txt"),
            "long\noutput without an end",
        );
        world.write(&format!("{FOLDER}/{FIRST}/custom-title.json"), "{}");
        world.write(
            &format!("{FOLDER}/{SECOND}.jsonl"),
            conversation("And peas?", None),
        );
        world.write(
            &format!("{FOLDER}/memory/MEMORY.md"),
            "- [Beans](beans.md)\n",
        );
        world.write(&format!("{FOLDER}/memory/beans.md"), "They climb.\n");
        world.write("plans/green-beans.md", "# Beans\n");
        world.write("plans/forgotten.md", "# Nobody knows\n");
        world.write(
            "skills/peel/SKILL.md",
            "---\nname: peel\ndescription: Peels\n---\nPeel.\n",
        );
        world.write("skills/peel/scripts/peel.sh", "#!/bin/sh\necho peel\n");
        world.write(
            "agents/gardener.md",
            "---\nname: gardener\ndescription: Digs\n---\nDig.\n",
        );
        world.write("commands/garden/water.md", "Water the beans.\n");
        world
    }

    /// As if somebody in the container had put another program there.
    #[cfg(target_os = "linux")]
    fn instead(&self, of: &str, script: &str) {
        let mut all = self.instead.lock().unwrap();
        all.retain(|(part, _)| part != of);
        all.push((of.to_string(), script.to_string()));
    }

    fn inside(&self) -> Inside {
        Inside::Here {
            home: self.home.clone(),
            workspace: self.workspace.clone(),
            instead: self.instead.lock().unwrap().clone(),
        }
    }

    async fn look(&self) -> Inventory {
        inventory::look(&self.inside(), &known()).await.unwrap()
    }

    async fn choose(&self, choice: &Choice) -> Result<Plan, MoveError> {
        plan::choose(&self.inside(), &known(), choice, None).await
    }

    async fn begin(&self) -> Copying {
        let plan = self.choose(&everything(&self.look().await)).await.unwrap();
        Copying::begin(&self.store, PROJECT, MOVE, plan).unwrap()
    }

    /// All bundles, each with what is in it.
    async fn all(&self, copying: &mut Copying) -> Vec<(Bundle, Vec<Packed>)> {
        let mut found = Vec::new();
        while let Some(bundle) = copying
            .bundle(&self.inside(), found.len() as u32 + 1)
            .await
            .unwrap()
        {
            let content = unpacked(&whole(copying, &bundle).await, bundle.number);
            found.push((bundle, content));
        }
        found
    }
}

fn known() -> Known {
    Known {
        instructions: Some("Always water in the morning.".to_string()),
        environment: vec!["GARDEN_KEY".to_string()],
    }
}

fn put(below: &Path, path: &str, data: impl AsRef<[u8]>) -> PathBuf {
    let path = below.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, data).unwrap();
    path
}

fn conversation(question: &str, slug: Option<&str>) -> String {
    let slug = slug
        .map(|slug| format!(r#","slug":"{slug}""#))
        .unwrap_or_default();
    format!(
        "{{\"type\":\"user\",\"cwd\":\"/workspace\",\"entrypoint\":\"cli\",\"timestamp\":\"2026-12-01T10:00:00.000Z\",\"message\":{{\"content\":\"{question}\"}}{slug}}}\n\
         {{\"type\":\"assistant\",\"timestamp\":\"2026-12-01T10:00:05.000Z\",\"message\":{{}}}}\n"
    )
}

/// A yes to all that is shown.
fn everything(there: &Inventory) -> Choice {
    let own = there
        .skills
        .iter()
        .chain(&there.agents)
        .chain(&there.commands);
    Choice {
        conversations: there
            .conversations
            .iter()
            .map(|one| one.name.clone())
            .collect(),
        work: true,
        memory: true,
        plans: true,
        own: own
            .map(|one| Yes {
                name: one.name.clone(),
                brings: one.brings.clone(),
            })
            .collect(),
        instructions: true,
        knows: true,
    }
}

fn words(words: &[Word]) -> Words {
    words.iter().copied().collect()
}

// ── what came out ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct Packed {
    path: String,
    run: bool,
    time: u64,
    data: Vec<u8>,
}

/// In pieces, as it will be sent.
async fn whole(copying: &Copying, bundle: &Bundle) -> Vec<u8> {
    let mut data = Vec::new();
    while (data.len() as u64) < bundle.size {
        let piece = copying
            .piece(bundle.number, data.len() as u64, usize::MAX)
            .await
            .unwrap();
        assert!((1..=super::copying::MOST_PIECE).contains(&piece.data.len()));
        assert_eq!(piece.sha256, sha256(&piece.data));
        data.extend(piece.data);
    }
    assert_eq!(sha256(&data), bundle.sha256);
    data
}

fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    super::pack::hex(&sha2::Sha256::digest(data))
}

fn unpacked(bundle: &[u8], number: u32) -> Vec<Packed> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bundle));
    let mut members = archive.entries().unwrap().map(|member| {
        let mut member = member.unwrap();
        assert!(member.header().entry_type().is_file());
        let mut data = Vec::new();
        member.read_to_end(&mut data).unwrap();
        (member.path().unwrap().to_str().unwrap().to_string(), data)
    });
    let (name, list) = members.next().unwrap();
    assert_eq!(name, "list");
    let list = String::from_utf8(list).unwrap();
    let mut lines = list
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
    let mut head = lines.next().unwrap();
    // Of format 2 only its files are asked for here; the real program reads the rest.
    let is_plain = head["format"] == 1;
    if !is_plain {
        assert_eq!(head["format"].take(), 2);
        head["format"] = 1.into();
        assert!(head.as_object_mut().unwrap().remove("more").is_some());
    }
    let files: Vec<Packed> = lines
        .zip(members)
        .enumerate()
        .map(|(at, (line, (name, data)))| {
            assert_eq!(name, at.to_string());
            assert_eq!(line["size"], data.len());
            assert_eq!(line["sha256"], sha256(&data));
            let path = line["path"].as_str().unwrap().to_string();
            Packed {
                path,
                run: line["run"].as_bool().unwrap(),
                time: line["time"].as_u64().unwrap(),
                data,
            }
        })
        .collect();
    let bytes: usize = files.iter().map(|file| file.data.len()).sum();
    assert_eq!(
        head,
        serde_json::json!({"format": 1, "move": MOVE, "bundle": number, "files": files.len(), "bytes": bytes})
    );
    files
}

fn paths(all: &[(Bundle, Vec<Packed>)]) -> Vec<&str> {
    let mut found: Vec<&str> = all
        .iter()
        .flat_map(|(_, files)| files)
        .map(|file| file.path.as_str())
        .collect();
    found.sort_unstable();
    found
}

fn content<'a>(all: &'a [(Bundle, Vec<Packed>)], path: &str) -> &'a [u8] {
    &all.iter()
        .flat_map(|(_, files)| files)
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path}"))
        .data
}

fn stayed(copying: &Copying) -> Vec<(String, StayedWhy)> {
    copying
        .stayed()
        .map(|one| (one.path.clone(), one.why))
        .collect()
}

fn left(there: &Inventory, why: Why) -> Vec<&str> {
    there
        .not_copied
        .left
        .get(&why)
        .map(|left| left.names.iter().map(String::as_str).collect())
        .unwrap_or_default()
}
