//! Calls `triple-c-move` in a system: `docs/superpowers/specs/2026-12-28-web-move-format.md`.
//! As with the updater, its text goes along with each call. So it is always the one that
//! belongs to this service, and nothing of it lies in the system for others to change.
//!
//! It has a second part, `triple-c-files`, for the files of a project, which are only in
//! format 2: `docs/superpowers/specs/2026-12-29-web-move-format-2.md`. Without that one it is
//! the program of format 1.
//!
//! Whoever has the system can answer whatever they like. An answer is only good if it is in
//! the form that is read here: numbers, words that are known, and texts that are cut and
//! cleaned. None of it goes into a log.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::MoveId;
use crate::agent::{AgentClient, AgentError, ExecSpec};
use crate::memory::REQUEST;

/// Both parts, packed by `build.rs`.
const PROGRAM: &str = include_str!(concat!(env!("OUT_DIR"), "/triple-c-move"));
const FILES: &str = include_str!(concat!(env!("OUT_DIR"), "/triple-c-files"));
const STARTER: &str = r#"import base64, os, zlib; exec(compile(zlib.decompress(base64.b64decode(os.environ.pop("MOVE"))), "triple-c-move", "exec"))"#;
/// Whose files they are: `claude`.
pub(super) const OWNER: (u32, u32) = (1000, 1000);
/// Where pieces go, below which nobody else puts anything. Files of a project cannot be
/// renamed from the first to where they belong, so theirs go into the second.
const MOVES: &str = "/home/claude/.claude/.triple-c-moves";
const MOVES_WITH_FILES: &str = "/workspace/.triple-c-moves";
/// The format with the files of the project, and the one before.
pub(super) const WITH_FILES: i32 = 2;
pub(super) const WITHOUT_FILES: i32 = 1;

/// The largest answer, and that of a list of what was placed.
const ANSWER: usize = 8 * 1024;
const LIST: usize = 48 * 1024;
/// How much of a text is kept, and of a name, which can be a path.
const TEXT: usize = 200;
const NAME: usize = 1000;

// The kernel takes no longer text for a variable, and the command and its answer have to fit
// into what a request to a system may take.
const _: () = assert!(PROGRAM.len() < 100 * 1024 && FILES.len() < 100 * 1024);
const _: () = assert!(3 * (PROGRAM.len() + FILES.len()) + 8 * LIST + 16 * 1024 <= REQUEST);

/// What was asked of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "kebab-case")]
#[sqlx(type_name = "text", rename_all = "kebab-case")]
pub enum Work {
    Unpack,
    Place,
    TakeBack,
}

/// How far a move is in the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Stage {
    Sending,
    Placing,
    Done,
    Cancelled,
    TakingBack,
    TakenBack,
}

/// What went wrong: the words of the program, and then those of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Fault {
    Usage,
    OldPython,
    WrongUser,
    OtherFormat,
    NoMove,
    OtherMove,
    WrongState,
    Busy,
    Cancelled,
    NoRoom,
    Incomplete,
    Damaged,
    Refused,
    TooMuch,
    Failed,
    /// It was ended from outside, again and again.
    #[serde(skip_deserializing)]
    CutOff,
    /// The system knows nothing of the move any more.
    #[serde(skip_deserializing)]
    Gone,
    /// The system has less than it had, such as after going back to a snapshot.
    #[serde(skip_deserializing)]
    WentBack,
    /// It does not answer in a way that can be understood.
    #[serde(skip_deserializing)]
    Unexpected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    Conversation,
    Memory,
    Plan,
    Skill,
    Agent,
    Command,
    Instructions,
    /// One directly in `/workspace`.
    Folder,
    /// The same for a file.
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Status {
    Placed,
    Same,
    Kept,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Back {
    Removed,
    Stayed,
    /// Somebody else has moved or removed it.
    Gone,
}

/// Why something stayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum BackWhy {
    InUse,
    Changed,
    Borrowed,
    Unsure,
    Left,
    GivenUp,
}

/// The disk that has no room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Disk {
    Home,
    Workspace,
}

/// What of a folder can run something by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Runs {
    ClaudeSettings,
    Mcp,
    VscodeTasks,
    Envrc,
    Mise,
    CodeWorkspace,
    BareRepository,
    ClaudeSkill,
    ClaudeAgent,
    ClaudeCommand,
}

/// What of a repository is not as it was, or why nobody could look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Differs {
    Head,
    Branch,
    Branches,
    Stashes,
    Changed,
    New,
    Fsck,
    Tie,
    Git,
    Memory,
    Time,
}

/// Why a history did not come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WhyLost {
    Index,
    Replace,
    Git,
    Memory,
    Time,
    NoRepository,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Brings {
    #[serde(rename = "hooks")]
    Hooks,
    #[serde(rename = "mcpServers")]
    McpServers,
    #[serde(rename = "permissionMode")]
    PermissionMode,
    #[serde(rename = "initialPrompt")]
    InitialPrompt,
    #[serde(rename = "allowed-tools")]
    AllowedTools,
    #[serde(rename = "commands")]
    Commands,
    #[serde(rename = "programs")]
    Programs,
    #[serde(rename = "unclear")]
    Unclear,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Sum {
    #[serde(default)]
    pub bundles: u32,
    pub files: u64,
    pub bytes: u64,
}

pub(super) type Counts = BTreeMap<Kind, BTreeMap<Status, u32>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct TakenBack {
    pub removed: u32,
    pub stayed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<u32>,
}

/// The last failure of something that ran without anybody waiting for it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Failed {
    pub verb: Work,
    pub error: Fault,
    pub at: f64,
    pub why: Option<String>,
    pub needed: Option<u64>,
    pub free: Option<u64>,
    pub disk: Option<Disk>,
}

impl Failed {
    /// git needed longer than one call may take. What was done until then counts, and the next
    /// call goes on: nothing is wrong.
    pub fn is_only_time(&self) -> bool {
        self.verb == Work::Place
            && self.error == Fault::Failed
            && self.why.as_deref() == Some("time")
    }
}

/// Whatever the program can say, but for a list. What is not there was not said.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct Answer {
    pub ok: bool,
    pub error: Option<Fault>,
    pub why: Option<String>,
    pub needed: Option<u64>,
    pub free: Option<u64>,
    pub disk: Option<Disk>,
    /// How much room there is for the files of a project.
    pub workspace_free: Option<u64>,
    /// How much was done, while it is placed or taken back.
    pub steps: Option<u64>,
    /// For each name that was asked for: how many are in the way before one is free.
    pub places: Option<Vec<Option<u32>>>,
    #[serde(rename = "move")]
    pub of: Option<uuid::Uuid>,
    pub state: Option<Stage>,
    pub unpacked: Option<Sum>,
    pub received: Option<u64>,
    pub failed: Option<Failed>,
    #[serde(default)]
    pub working: bool,
    pub counts: Option<Counts>,
    pub placed: Option<Sum>,
    pub back: Option<TakenBack>,
    pub formats: Option<Vec<u32>>,
    pub conversations: Option<u64>,
    pub memory: Option<Memory>,
}

/// Two different things have this name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub(super) enum Memory {
    IsThere(bool),
    Choice(String),
}

/// What became of the things of a move, from one number on.
#[derive(Debug, Serialize, Deserialize)]
pub struct Items {
    items: Vec<Item>,
    next: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Item {
    kind: Kind,
    name: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    files: u64,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pointer: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    brings: Vec<Brings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    about: Option<About>,
    #[serde(skip_serializing_if = "Option::is_none")]
    back: Option<Back>,
    // The rest is only of what has its place in `/workspace`.
    #[serde(skip_serializing_if = "Option::is_none")]
    back_why: Option<BackWhy>,
    /// How many files are still there.
    #[serde(skip_serializing_if = "Option::is_none")]
    left: Option<u64>,
    /// Where files lie that could not go back into their folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    rest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    links: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repositories: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<Git>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filtered: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    differs: Vec<Different>,
    #[serde(skip_serializing_if = "Option::is_none")]
    differs_more: Option<u64>,
    /// Why the files came without their history.
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<Lost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    runs: Vec<Runs>,
}

/// What git found in the repository that a folder is.
#[derive(Debug, Serialize, Deserialize)]
struct Git {
    head: Option<String>,
    branch: Option<String>,
    #[serde(default)]
    branches: u64,
    #[serde(default)]
    stashes: u64,
    #[serde(default)]
    changed: u64,
    #[serde(default)]
    new: u64,
}

/// The first repository that could not come, for which its folder has none.
#[derive(Debug, Serialize, Deserialize)]
struct Lost {
    repository: String,
    why: WhyLost,
}

#[derive(Debug, Serialize, Deserialize)]
struct Different {
    repository: String,
    what: Vec<Differs>,
}

#[derive(Debug, Serialize, Deserialize)]
struct About {
    cwd: Option<String>,
    title: Option<String>,
    last: Option<String>,
    #[serde(default)]
    scripted: bool,
}

/// What nobody sees, or what turns the text around it.
fn is_odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}')
}

/// At most so many characters of a text, with a mark for each odd one.
pub(super) fn clean(text: &str, most: usize) -> String {
    let marked = |c| if is_odd(c) { '\u{fffd}' } else { c };
    text.chars().take(most).map(marked).collect()
}

fn cleaned(text: &mut Option<String>, most: usize) {
    *text = text.as_deref().map(|text| clean(text, most));
}

impl Items {
    fn clean(mut self) -> Items {
        for item in &mut self.items {
            item.name = clean(&item.name, NAME);
            item.brings.truncate(8);
            cleaned(&mut item.to, NAME);
            cleaned(&mut item.why, TEXT);
            cleaned(&mut item.rest, NAME);
            if let Some(lost) = &mut item.history {
                lost.repository = clean(&lost.repository, NAME);
            }
            item.runs.truncate(16);
            item.differs.truncate(8);
            for one in &mut item.differs {
                one.repository = clean(&one.repository, NAME);
                one.what.truncate(12);
            }
            if let Some(git) = &mut item.git {
                cleaned(&mut git.head, 80);
                cleaned(&mut git.branch, NAME);
            }
            if let Some(about) = &mut item.about {
                cleaned(&mut about.cwd, NAME);
                cleaned(&mut about.title, TEXT);
                cleaned(&mut about.last, 40);
            }
        }
        self
    }
}

/// Whether the system counts what is done as use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    People,
    Service,
}

/// The way to the program in a system.
#[derive(Clone)]
pub(super) struct Program {
    pub client: AgentClient,
    /// Whether its second part goes along.
    pub has_files: bool,
}

impl Program {
    fn spec(&self, arguments: &[&str]) -> ExecSpec {
        let command = ["/usr/bin/python3", "-I", "-c", STARTER];
        let mut env = vec![format!("MOVE={PROGRAM}")];
        if self.has_files {
            env.push(format!("MOVE_FILES={FILES}"));
        }
        ExecSpec {
            cmd: command
                .iter()
                .chain(arguments)
                .map(|&one| one.into())
                .collect(),
            user: "claude".into(),
            working_dir: Some("/".into()),
            env,
        }
    }

    /// What the program answers. That it refuses is an answer too.
    pub async fn ask(&self, by: By, arguments: &[&str]) -> Result<Answer, AgentError> {
        let mut answer: Answer = self.said(by, arguments, ANSWER).await?;
        // Each says why, or has no reason to.
        if answer.ok == answer.error.is_some() {
            return Err(AgentError::Broken);
        }
        cleaned(&mut answer.why, TEXT);
        if let Some(failed) = &mut answer.failed {
            cleaned(&mut failed.why, TEXT);
        }
        Ok(answer)
    }

    /// `None` if the system knows no such move.
    pub async fn items(&self, id: MoveId, from: u32) -> Result<Option<Items>, AgentError> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Said {
            Items(Items),
            Not { error: Fault },
        }
        let (id, start) = (id.0.to_string(), from.to_string());
        let arguments = ["state", &id, "items", &start];
        match self.said(By::People, &arguments, LIST).await? {
            // Else whoever goes on with `next` would never come to an end.
            Said::Items(list) if list.next.is_some_and(|next| next <= from) => {
                Err(AgentError::Broken)
            }
            Said::Items(list) => Ok(Some(list.clean())),
            Said::Not {
                error: Fault::NoMove,
            } => Ok(None),
            Said::Not { .. } => Err(AgentError::Broken),
        }
    }

    async fn said<T: for<'de> Deserialize<'de>>(
        &self,
        by: By,
        arguments: &[&str],
        limit: usize,
    ) -> Result<T, AgentError> {
        let spec = self.spec(arguments);
        let done = match by {
            By::People => self.client.exec(&spec, limit).await?,
            By::Service => self.client.exec_in_background(&spec, limit).await?,
        };
        if !matches!(done.exit_code, 0..=2) {
            return Err(AgentError::Broken);
        }
        // Not why: that would quote what the system said.
        serde_json::from_slice(&done.stdout).map_err(|_| AgentError::Broken)
    }

    /// Begins what takes longer than a command may. What comes of it is in the state.
    pub async fn begin(&self, arguments: &[&str]) -> Result<(), AgentError> {
        self.client.exec_detached(&self.spec(arguments)).await
    }
}

/// Where a piece goes: a folder and a name of numbers and digits only.
pub(super) fn place_of(
    format: i32,
    id: MoveId,
    bundle: u32,
    sha256: &Digest,
    at: u64,
    size: usize,
) -> [String; 2] {
    let name = format!("{bundle}.{}.{at}.{size}", sha256.as_str());
    let moves = if format == WITH_FILES {
        MOVES_WITH_FILES
    } else {
        MOVES
    };
    [format!("{moves}/{}/pieces", id.0), name]
}

/// A SHA-256 in small hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest(String);

impl Digest {
    pub fn of(bytes: &[u8]) -> Digest {
        let digits = Sha256::digest(bytes);
        Digest(digits.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub fn parse(text: &str) -> Option<Digest> {
        let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        (text.len() == 64 && text.bytes().all(is_digit)).then(|| Digest(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_is_nothing_but_64_small_digits() {
        let good = "0123456789abcdef".repeat(4);
        assert_eq!(Digest::parse(&good).unwrap().as_str(), good);
        for bad in [
            "",
            &good[1..],
            &format!("{good}0"),
            &good.to_uppercase(),
            &good.replace('0', "/"),
        ] {
            assert_eq!(Digest::parse(bad), None, "{bad}");
        }
        // As many bytes, but not of digits.
        assert_eq!(Digest::parse(&"é".repeat(32)), None);
    }

    #[test]
    fn every_word_for_what_can_run_something_reaches_the_page() {
        // As the program has them, of one folder that has all.
        let words = serde_json::json!([
            "bare-repository",
            "claude-agent",
            "claude-command",
            "claude-settings",
            "claude-skill",
            "code-workspace",
            "envrc",
            "mcp",
            "mise",
            "vscode-tasks"
        ]);
        let item = serde_json::json!({"kind": "folder", "name": "shop", "status": "placed", "files": 1, "bytes": 1, "runs": words});
        let all: Items = serde_json::from_value(serde_json::json!({"items": [item]})).unwrap();
        let shown = serde_json::to_value(all.clean()).unwrap();
        assert_eq!(shown["items"][0]["runs"], words);
    }

    #[test]
    fn a_piece_lies_in_the_folder_of_its_move_under_numbers() {
        let digest = Digest::parse(&"0a".repeat(32)).unwrap();
        let id = MoveId(uuid::Uuid::nil());
        let [folder, name] = place_of(WITHOUT_FILES, id, 3, &digest, 524288, 7);
        assert_eq!(
            folder,
            "/home/claude/.claude/.triple-c-moves/00000000-0000-0000-0000-000000000000/pieces"
        );
        assert_eq!(name, format!("3.{}.524288.7", "0a".repeat(32)));
        // What becomes a project waits where it can be renamed to its place.
        let [folder, same] = place_of(WITH_FILES, id, 3, &digest, 524288, 7);
        assert_eq!(
            folder,
            "/workspace/.triple-c-moves/00000000-0000-0000-0000-000000000000/pieces"
        );
        assert_eq!(same, name);
    }

    #[test]
    fn texts_are_cut_and_marked() {
        assert_eq!(clean("Obst 🍎 <b>", 200), "Obst 🍎 <b>");
        assert_eq!(
            clean("a\u{1b}[2Jb\u{202e}c\n", 200),
            "a\u{fffd}[2Jb\u{fffd}c\u{fffd}"
        );
        assert_eq!(clean(&"é".repeat(300), 200).chars().count(), 200);
    }

    /// One item that nobody can read would hide what became of all the others.
    #[test]
    fn a_folder_that_came_without_its_history_can_be_told() {
        for why in ["index", "replace", "git", "memory", "time", "no-repository"] {
            let history = serde_json::json!({"repository": "shop", "why": why});
            let said = serde_json::json!({"items": [
                {"kind": "folder", "name": "shop", "status": "placed", "to": "shop-desktop",
                 "why": "differs", "files": 2, "bytes": 4, "history": history},
                {"kind": "folder", "name": "shed", "status": "placed", "files": 1, "bytes": 2},
            ], "next": null});
            let items: Items = serde_json::from_value(said).unwrap();
            let told = serde_json::to_value(items.clean()).unwrap();
            assert_eq!(told["items"][0]["history"], history);
            assert_eq!(told["items"][1].get("history"), None);
        }
    }

    /// The words of the service are not the system's to say.
    #[test]
    fn a_system_says_only_what_the_program_can() {
        let read = |text: &str| serde_json::from_str::<Answer>(text).is_ok();
        assert!(read(
            r#"{"ok":false,"error":"no-room","needed":1,"free":0}"#
        ));
        for bad in [
            r#"{"ok":false,"error":"gone"}"#,
            r#"{"ok":false,"error":"<b>"}"#,
            r#"{"ok":true,"state":"asleep"}"#,
            r#"{"ok":true,"free":-1}"#,
            r#"{"ok":true,"counts":{"virus":{"placed":1}}}"#,
            r#"{"ok":true,"failed":{"verb":"rm","error":"failed","at":1}}"#,
        ] {
            assert!(!read(bad), "{bad}");
        }
    }
}
