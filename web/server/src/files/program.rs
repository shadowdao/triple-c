//! Calls `triple-c-browse` in a system. Its text goes along with each call, as that of
//! `triple-c-move` does: so it is always the one that belongs to this service, and nothing of
//! it lies in the system for others to change.
//!
//! Whoever has the system can answer whatever they like. An answer is only good if it is in
//! the form that is read here, has a largest size, and none of it goes into a log.

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use super::names::{from_hex, marked};
use super::upload::{is_version, Begun, Piece, Upload};
use super::{Problem, RawName, RawPath, Refused};
use crate::agent::{AgentClient, AgentError, ExecSpec, Output, Piped};
use crate::hub::TerminalRoom;
use crate::memory::REQUEST;

const PROGRAM: &str = include_str!("triple-c-browse");
const STARTER: &str =
    r#"import os; exec(compile(os.environ.pop("BROWSE"), "triple-c-browse", "exec"))"#;
/// The same with the part that packs a folder, which is sent along only for that.
const ZIP: &str = concat!(
    include_str!("triple-c-browse"),
    "\n",
    include_str!("triple-c-zip")
);
const ZIP_STARTER: &str = r#"import os; exec(compile(os.environ.pop("BROWSE"), "triple-c-zip", "exec"), {"__name__": "zip"})"#;
/// How long the system lets it take, in seconds. So it ends also if nobody waits any more.
const LIMIT: &str = "10";
/// How long it may take as a whole, with the wait for its turn and the way there and back.
const LONGEST: Duration = Duration::from_secs(20);

/// The same for sending a file, which ends by itself long before if nobody listens.
const LASTS: &str = "86400";
/// The same for a piece of an upload, which waits for the disk, and for one that works in the
/// same folder. Proxies end what is silent for a minute.
const ADDS: &str = "40";
const LONGEST_ADD: Duration = Duration::from_secs(45);
/// How much of a piece is one message.
const GIVEN: usize = 16 * 1024;
/// The longest version of a file.
pub(super) const MOST_VERSION: usize = 80;

/// The largest answer, and that of a list.
const ANSWER: usize = 1024;
const LIST: usize = 60 * 1024;
const WEIGHED: usize = 16 * 1024;
/// What the program gives at most: rows in one answer, and entries of a folder.
const MOST_ROWS: usize = 500;
const MOST_ENTRIES: u32 = 20_000;
/// How much is kept of where a link leads, in characters.
const MOST_TARGET: usize = 1024;

// The kernel takes no longer text for a variable, and the command and its answer have to fit
// into what a request to a system may take. In JSON the program is a little longer, and the
// longest path comes in digits.
const _: () = assert!(PROGRAM.len() + 7 < 128 * 1024);
const _: () = assert!(3 * PROGRAM.len() + 8 * LIST + 3 * 16 * 1024 <= REQUEST);
const _: () = assert!(ZIP.len() + 7 < 128 * 1024);
const _: () = assert!(3 * ZIP.len() + 8 * WEIGHED + 3 * 16 * 1024 <= REQUEST);

/// The words of the program for what went wrong.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Word {
    Usage,
    TooOld,
    Gone,
    NotAllowed,
    Outside,
    NoFolder,
    Circle,
    TooLong,
    Exists,
    InUse,
    NoRoom,
    CannotHere,
    NoFile,
    Changed,
    Busy,
    Damaged,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Folder,
    File,
    Link,
    /// A pipe, a socket or a device.
    Other,
    /// Its name can be read, and nothing else.
    Unknown,
}

/// What is in a folder.
#[derive(Serialize)]
pub struct Entry {
    kind: Kind,
    /// To name it in another request.
    name: RawName,
    /// For people.
    shown: String,
    size: Option<u64>,
    changed: Option<DateTime<Utc>>,
    /// Where a link leads, for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// What is there, if it can be found.
    #[serde(skip_serializing_if = "Option::is_none")]
    leads_to: Option<Kind>,
    /// Whether a key or a password may be in it, by its name or folder. Only the program in the
    /// system knows such names, so that a folder and a single file are asked about alike.
    looks_secret: bool,
}

/// A part of what is in a folder: folders first, then by name.
#[derive(Serialize)]
pub struct Listing {
    /// Where the folder really is, once all links are followed.
    path: RawPath,
    shown: String,
    entries: Vec<Entry>,
    /// Where the next part begins.
    next: Option<u32>,
    /// Whether there are no more than are ever shown.
    are_all: bool,
    /// Another one once something was added to the folder or taken out of it: then parts do
    /// not belong together.
    version: String,
    /// Whether something can be changed in this folder.
    can_change: bool,
}

#[derive(Deserialize)]
struct Head {
    ok: bool,
    error: Option<Word>,
    /// Of the disk, in bytes.
    needed: Option<u64>,
    free: Option<u64>,
}

#[derive(Deserialize)]
struct SaidList {
    path: String,
    rows: Vec<Row>,
    next: Option<u32>,
    are_all: bool,
    version: String,
    can_change: bool,
}

#[derive(Deserialize)]
struct Row {
    kind: Kind,
    name: Option<String>,
    /// Instead of the name, if that is no text.
    hex: Option<String>,
    size: Option<u64>,
    at: Option<i64>,
    to: Option<String>,
    leads: Option<Kind>,
    #[serde(default)]
    secret: bool,
}

impl Row {
    fn entry(self) -> Option<Entry> {
        let name = match (self.name, self.hex) {
            (Some(name), None) => name.into_bytes(),
            (None, Some(hex)) => from_hex(&hex)?,
            _ => return None,
        };
        let name = RawName::checked(name).ok()?;
        Some(Entry {
            kind: self.kind,
            shown: name.shown(),
            name,
            size: self.size,
            // Linux knows times that no calendar has.
            changed: self.at.and_then(|at| DateTime::from_timestamp(at, 0)),
            to: self.to.map(|to| marked(&to, MOST_TARGET)),
            leads_to: self.leads,
            looks_secret: self.secret,
        })
    }
}

impl SaidList {
    /// `None` if it is not from the program.
    fn listing(self, from: u32) -> Option<Listing> {
        // Else whoever goes on with `next` would never come to an end.
        let goes_on = |next| from < next && next <= MOST_ENTRIES;
        let is_number = |text: &str| {
            let digits = text.strip_prefix('-').unwrap_or(text);
            // Nanoseconds: a clock of 64 bits in seconds gives 28 digits.
            (1..=32).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
        };
        if self.rows.len() > MOST_ROWS
            || !self.next.is_none_or(goes_on)
            || !is_number(&self.version)
        {
            return None;
        }
        let path = RawPath::checked(from_hex(&self.path)?).ok()?;
        let entries = self.rows.into_iter().map(Row::entry);
        Some(Listing {
            shown: path.shown(),
            path,
            entries: entries.collect::<Option<_>>()?,
            next: self.next,
            are_all: self.are_all,
            version: self.version,
            can_change: self.can_change,
        })
    }
}

/// `limit` is how many seconds the system lets it take.
fn spec(limit: &str, arguments: &[&str]) -> ExecSpec {
    let (program, starter) = match arguments[0] {
        "weigh" | "zip" => (ZIP, ZIP_STARTER),
        _ => (PROGRAM, STARTER),
    };
    let command = ["timeout", "-k", "1", limit];
    // With its path: the user can put another one before it.
    let python = ["/usr/bin/python3", "-I", "-c", starter];
    let command = command.iter().chain(&python).chain(arguments);
    ExecSpec {
        cmd: command.map(|word| word.to_string()).collect(),
        user: "claude".into(),
        working_dir: Some("/".into()),
        env: vec![format!("BROWSE={program}")],
    }
}

/// What the program prints if it could do it. `denied` is what "not allowed" means here.
async fn ask(
    agent: &AgentClient,
    arguments: &[&str],
    limit: usize,
    denied: Problem,
) -> Result<Vec<u8>, Refused> {
    let run = async {
        let _turn = agent.turn_for_files().await;
        agent.exec(&spec(LIMIT, arguments), limit).await
    };
    let done = timeout(LONGEST, run).await;
    let done = done.unwrap_or(Err(AgentError::TimedOut))?;
    match done.exit_code {
        0..=1 => {}
        124 | 137 => return Err(AgentError::TimedOut.into()),
        // There is no such program.
        127 => return Err(Problem::TooOld.into()),
        _ => return Err(AgentError::Broken.into()),
    }
    read_head(&done.stdout, denied)?;
    Ok(done.stdout)
}

/// Whether it could do it.
fn read_head(said: &[u8], denied: Problem) -> Result<(), Refused> {
    match serde_json::from_slice(said).map_err(|_| AgentError::Broken)? {
        Head {
            ok: true,
            error: None,
            ..
        } => Ok(()),
        Head {
            error: Some(Word::NoRoom),
            needed: Some(needed),
            free: Some(free),
            ok: false,
        } => Err(Refused::NoRoom { needed, free }),
        Head {
            ok: false,
            error: Some(word),
            ..
        } => Err(problem(word, denied)),
        _ => Err(AgentError::Broken.into()),
    }
}

fn problem(word: Word, denied: Problem) -> Refused {
    Refused::Problem(match word {
        // What was checked here is not understood there.
        Word::Usage => return AgentError::Broken.into(),
        Word::TooOld => Problem::TooOld,
        Word::Gone => Problem::Gone,
        Word::NotAllowed => denied,
        Word::Outside => Problem::Outside,
        Word::NoFolder => Problem::NoFolder,
        Word::Circle => Problem::Circle,
        Word::TooLong => Problem::TooLong,
        Word::Exists => Problem::Exists,
        Word::InUse => Problem::InUse,
        Word::NoRoom => Problem::NoRoom,
        Word::CannotHere => Problem::CannotHere,
        Word::NoFile => Problem::NoFile,
        Word::Changed => Problem::Changed,
        Word::Busy => Problem::Busy,
        Word::Damaged => Problem::Damaged,
        Word::Failed => Problem::Failed,
    })
}

pub(super) async fn list(
    agent: &AgentClient,
    folder: &RawPath,
    from: u32,
) -> Result<Listing, Refused> {
    let arguments = ["list", &folder.hex(), &from.to_string()];
    let said = ask(agent, &arguments, LIST, Problem::NotRead).await?;
    read_list(&said, from).ok_or(AgentError::Broken.into())
}

fn read_list(said: &[u8], from: u32) -> Option<Listing> {
    let said: SaidList = serde_json::from_slice(said).ok()?;
    said.listing(from)
}

pub(super) async fn change(agent: &AgentClient, arguments: &[&str]) -> Result<(), Refused> {
    ask(agent, arguments, ANSWER, Problem::NotWritten).await?;
    Ok(())
}

/// Which file it is, and in which state: another one once somebody has written to it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct State {
    pub(super) version: String,
    pub size: u64,
}

impl State {
    /// `None` if it is not from the program.
    pub(super) fn checked(self) -> Option<State> {
        is_version(&self.version).then_some(self)
    }
}

pub(super) async fn look(agent: &AgentClient, file: &RawPath) -> Result<State, Refused> {
    let said = ask(agent, &["look", &file.hex()], ANSWER, Problem::NotRead).await?;
    let state: Option<State> = serde_json::from_slice(&said).ok();
    let state = state.and_then(State::checked);
    state.ok_or(AgentError::Broken.into())
}

/// What a zip of a folder would have in it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Weighed {
    /// Files and folders.
    pub count: u64,
    /// Before it is packed.
    pub size: u64,
    /// False if there are more than were counted, or if that took too long.
    #[serde(skip_serializing)]
    pub are_all: bool,
    #[serde(skip_serializing)]
    pub fits: bool,
    /// What in the folder has the most, and how large that is if it is a file.
    #[serde(skip_serializing)]
    pub largest: Option<String>,
    #[serde(skip_serializing)]
    pub largest_file: Option<u64>,
    /// Files that often hold a key: where some of them are, for people, and how many more.
    pub secrets: Vec<String>,
    pub more_secrets: u64,
    /// How many of what is not in it, for each reason.
    pub left: BTreeMap<Left, u64>,
}

/// Why something is not taken along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all(deserialize = "kebab-case", serialize = "snake_case"))]
pub enum Left {
    NotAllowed,
    Link,
    Upload,
    Special,
    MadeUp,
    Deep,
    Failed,
}

pub(super) async fn weigh(agent: &AgentClient, folder: &RawPath) -> Result<Weighed, Refused> {
    let arguments = ["weigh", &folder.hex()];
    let said = ask(agent, &arguments, WEIGHED, Problem::NotRead).await?;
    let mut weighed: Weighed = serde_json::from_slice(&said).map_err(|_| AgentError::Broken)?;
    for name in weighed.secrets.iter_mut().chain(&mut weighed.largest) {
        *name = marked(name, MOST_TARGET);
    }
    Ok(weighed)
}

/// How much of an upload is there, and what has its name.
pub(super) async fn begun(agent: &AgentClient, of: &Upload) -> Result<Begun, Refused> {
    let (folder, name, key) = (of.folder.hex(), of.name.hex(), of.key.hex());
    let arguments = ["begun", &folder, &name, &key, &of.size.to_string()];
    let said = ask(agent, &arguments, ANSWER, Problem::NotWritten).await?;
    read_begun(&said, of)
}

fn read_begun(said: &[u8], of: &Upload) -> Result<Begun, Refused> {
    let begun: Option<Begun> = serde_json::from_slice(said).ok();
    let begun = begun.and_then(|begun| begun.checked(of));
    begun.ok_or(AgentError::Broken.into())
}

/// Adds a piece to it. The last one gives the file its name.
pub(super) async fn add(agent: &AgentClient, of: &Upload, piece: Piece) -> Result<Begun, Refused> {
    let end = piece.start + piece.data.len() as u64;
    let after = piece.after.hex();
    let numbers = [of.size, piece.start, piece.data.len() as u64].map(|one| one.to_string());
    let sums = [piece.before, piece.after].map(|sum| sum.hex());
    let (folder, name, key) = (of.folder.hex(), of.name.hex(), of.key.hex());
    let mut arguments = vec!["add", &folder, &name, &key];
    arguments.extend(numbers.iter().chain(&sums).map(String::as_str));
    arguments.push(piece.version.as_deref().unwrap_or("none"));
    let spec = spec(ADDS, &arguments);
    let added = async {
        let mut program = agent.pipe_in(agent.terminal_room()?, &spec).await?;
        let mut data = piece.data;
        while !data.is_empty() {
            let next = data.split_to(GIVEN.min(data.len()));
            if program.send(next).await.is_err() {
                // It has ended. It may have said why.
                break;
            }
        }
        first_line(&mut program).await
    };
    let added = timeout(LONGEST_ADD, added).await;
    let (line, _) = added.unwrap_or(Err(AgentError::TimedOut.into()))?;
    read_head(&line, Problem::NotWritten)?;
    let begun = read_begun(&line, of)?;
    match begun.done == Some(true) && !(end == of.size && begun.is_whole(of, &after)) {
        true => Err(AgentError::Broken.into()),
        false => Ok(begun),
    }
}

/// The program as it sends a file. It sends as many bytes as [`Sending::grant`] was called
/// with, together, and ends when this is dropped.
pub(super) struct Sending {
    program: Piped,
    /// What came with the first line.
    begun: Bytes,
}

impl Sending {
    /// Of the bytes from `from` up to `to`, if the file is still in this state.
    pub(super) async fn start(
        agent: &AgentClient,
        room: TerminalRoom,
        file: &RawPath,
        state: &State,
        (from, to): (u64, u64),
    ) -> Result<Sending, Refused> {
        let [size, from, to] = [state.size, from, to].map(|number| number.to_string());
        let arguments = ["send", &file.hex(), &state.version, &size, &from, &to];
        Sending::with(agent, room, &arguments).await
    }

    /// A folder as a zip file, which has no length before it has come. `leaves` is whether files
    /// that often hold a key stay out of it.
    pub(super) async fn pack(
        agent: &AgentClient,
        room: TerminalRoom,
        folder: &RawPath,
        leaves: bool,
    ) -> Result<Sending, Refused> {
        let which = if leaves { "careful" } else { "all" };
        Sending::with(agent, room, &["zip", &folder.hex(), which]).await
    }

    async fn with(
        agent: &AgentClient,
        room: TerminalRoom,
        arguments: &[&str],
    ) -> Result<Sending, Refused> {
        let mut program = agent.pipe_in(room, &spec(LASTS, arguments)).await?;
        let first = timeout(LONGEST, first_line(&mut program)).await;
        let (line, begun) = first.unwrap_or(Err(AgentError::TimedOut.into()))?;
        read_head(&line, Problem::NotRead)?;
        Ok(Sending { program, begun })
    }

    pub(super) async fn grant(&mut self, bytes: u64) -> Result<(), AgentError> {
        self.program.send(format!("{bytes}\n").into()).await
    }

    /// The next bytes, or `None` if it says that there are no more. Of a file nobody asks for
    /// more then. If this is dropped before it is done, nothing is lost.
    pub(super) async fn next(&mut self) -> Result<Option<Bytes>, AgentError> {
        if !self.begun.is_empty() {
            return Ok(Some(std::mem::take(&mut self.begun)));
        }
        match self.program.next().await? {
            Output::Data(data) => Ok(Some(data)),
            Output::Ended(0) => Ok(None),
            Output::Ended(_) => Err(AgentError::Broken),
        }
    }
}

/// The first line that it prints, and what came after it already.
async fn first_line(program: &mut Piped) -> Result<(Vec<u8>, Bytes), Refused> {
    let mut line = Vec::new();
    loop {
        let mut data = match program.next().await? {
            Output::Data(data) => data,
            Output::Ended(127) => return Err(Problem::TooOld.into()),
            Output::Ended(_) => return Err(AgentError::Broken.into()),
        };
        let end = data.iter().position(|byte| *byte == b'\n');
        let rest = data.split_off(end.map_or(data.len(), |end| end + 1));
        line.extend_from_slice(&data);
        if line.len() > ANSWER {
            return Err(AgentError::Broken.into());
        }
        if end.is_some() {
            return Ok((line, rest));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn said() -> Value {
        json!({
            "ok": true, "path": "2f776f726b", "next": null, "are_all": true, "version": "17",
            "can_change": true, "rows": [
                { "kind": "file", "name": "a%\n", "size": 7, "at": 0, "secret": true },
                { "kind": "link", "hex": "ff", "at": i64::MAX, "to": "/x\u{202e}", "leads": "folder" },
            ],
        })
    }

    fn read(said: &Value) -> Option<Value> {
        read_list(said.to_string().as_bytes(), 0).map(|listing| json!(listing))
    }

    #[test]
    fn a_page_gets_what_is_shown_and_what_names_it() {
        let expected = json!({
            "path": "/work", "shown": "/work", "next": null, "are_all": true, "version": "17",
            "can_change": true, "entries": [
                { "kind": "file", "name": "a%25%0A", "shown": "a%\u{fffd}", "size": 7,
                  "changed": "1970-01-01T00:00:00Z", "looks_secret": true },
                { "kind": "link", "name": "%FF", "shown": "\u{fffd}", "size": null,
                  "changed": null, "to": "/x\u{fffd}", "leads_to": "folder", "looks_secret": false },
            ],
        });
        assert_eq!(read(&said()), Some(expected));
    }

    #[test]
    fn what_the_program_cannot_say_is_no_answer() {
        let row = |row: Value| json!([row]);
        for (field, bad) in [
            ("path", json!("776f726b")),
            ("path", json!("zz")),
            ("path", json!("2f".repeat(4096))),
            ("next", json!(0)),
            ("next", json!(20_001)),
            ("next", json!(-1)),
            ("version", json!("")),
            ("version", json!("1x")),
            ("version", json!("1".repeat(33))),
            ("rows", row(json!({ "kind": "file", "name": ".." }))),
            ("rows", row(json!({ "kind": "file", "name": "a/b" }))),
            (
                "rows",
                row(json!({ "kind": "file", "name": "x".repeat(256) })),
            ),
            ("rows", row(json!({ "kind": "file", "hex": "2e2e" }))),
            ("rows", row(json!({ "kind": "file" }))),
            (
                "rows",
                row(json!({ "kind": "file", "name": "a", "hex": "61" })),
            ),
            ("rows", row(json!({ "kind": "virus", "name": "a" }))),
            (
                "rows",
                row(json!({ "kind": "file", "name": "a", "size": -1 })),
            ),
            (
                "rows",
                vec![json!({ "kind": "file", "name": "a" }); 501].into(),
            ),
        ] {
            let mut said = said();
            said[field] = bad.clone();
            assert_eq!(read(&said), None, "{field}: {bad}");
        }
        let mut most = said();
        most["rows"] = vec![json!({ "kind": "file", "name": "a" }); 500].into();
        most["next"] = 20_000.into();
        assert!(read(&most).is_some());
    }

    #[test]
    fn a_long_target_is_cut() {
        let mut said = said();
        said["rows"][1]["to"] = "é".repeat(5_000).into();
        let to = read(&said).unwrap()["entries"][1]["to"].clone();
        assert_eq!(to.as_str().unwrap().chars().count(), MOST_TARGET);
    }

    /// The numbers are in both, and have to be the same.
    #[test]
    fn the_program_keeps_to_what_is_read_here() {
        for line in [
            format!("\nMOST_ROWS = {MOST_ROWS}\n"),
            "\nMOST_ENTRIES = 20_000\n".into(),
            "\nMOST_TARGET = 1_024\n".into(),
        ] {
            assert!(PROGRAM.contains(&line), "{line}");
        }
        assert_eq!((MOST_ENTRIES, MOST_TARGET), (20_000, 1_024));
        // Each word of the program is known here.
        let (_, words) = PROGRAM.split_once("WORDS = {").unwrap();
        let (words, rest) = words.split_once("\n}").unwrap();
        let of_linux = words.split('"').skip(1).step_by(2);
        let of_its_own = rest.split("Stop(\"").skip(1);
        let of_its_own = of_its_own.map(|part| part.split('"').next().unwrap());
        let mut count = 0;
        for word in of_linux.chain(of_its_own).chain(["failed"]) {
            assert!(
                serde_json::from_value::<Word>(word.into()).is_ok(),
                "{word}"
            );
            count += 1;
        }
        assert!(count > 15, "{count}");
    }
}
