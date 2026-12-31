//! What may be copied: a file goes only if its path fits one of the patterns
//! here. Everything else stays and is counted, so that a new version of Claude
//! Code shows up, and never travels by accident.
//!
//! The patterns are those of `docs/superpowers/specs/2026-12-28-web-move-format.md`
//! ("Paths"), which the program in the system checks again. There is no list
//! of secrets to leave out that could be incomplete; `keys.rs` is
//! an additional help for what people put into their skills.

use serde::{Deserialize, Serialize};

use super::keys;

pub const FORMAT: u32 = 1;
/// With files of the project. A copy without any stays one of format 1.
pub const FORMAT_OF_FILES: u32 = 2;
/// The largest that a `ustar` head can say.
pub const MOST_FILE: u64 = (8 << 30) - 1;
pub const MOST_FILES: usize = 200_000;
pub const MOST_BUNDLE_FILES: usize = 20_000;
pub const MOST_BUNDLES: u32 = 4_096;
pub const MOST_PATH: usize = 1_000;
pub const MOST_LIST: usize = 64 << 20;

/// The project's instructions. They come from the app; the file of this name
/// in the container is never read.
pub const INSTRUCTIONS: &str = "CLAUDE.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// `UUID.jsonl`, and the title that somebody gave it.
    Conversation,
    /// Subagents and long outputs of a conversation.
    Work,
    Memory,
    Plan,
    Skill,
    Agent,
    Command,
}

/// Where a file belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub kind: Kind,
    /// The name of what it is copied with: `projects/FOLDER/UUID`,
    /// `projects/FOLDER/memory`, `skills/NAME`, or its own path.
    pub unit: String,
}

/// Why something stays behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// Sign-ins and keys of Claude Code.
    SignIn,
    /// `settings.json` and its likes: keys, hooks, permissions.
    Settings,
    /// What was typed and pasted, and earlier versions of files.
    History,
    /// The scheduler, whose `.env` has every key.
    Scheduler,
    Plugins,
    /// What is only true in this container.
    State,
    /// A name that begins with a dot.
    Hidden,
    /// Its name, or that of a folder it is in, is one of keys or passwords.
    Key,
    /// There is a private key or a token in it.
    HasKey,
    /// A link, or a file that is also somewhere else.
    Link,
    /// Neither a file nor a folder.
    Special,
    /// A name that the system would not take.
    Name,
    TooLarge,
    /// Belongs to a conversation that is not there.
    NoConversation,
    /// The user or Claude wrote it to keep it, and this app does not copy it yet.
    NotYet,
    /// Of a kind that this app does not know.
    Unknown,
}

/// Names directly in `~/.claude` that are known and never copied.
const NEVER: &[(&str, Why)] = &[
    (".credentials.json", Why::SignIn),
    (".claude.json", Why::SignIn),
    ("sessions", Why::SignIn),
    ("backups", Why::SignIn),
    ("remote-settings.json", Why::Settings),
    ("policy-limits.json", Why::Settings),
    ("settings.json", Why::Settings),
    ("settings.local.json", Why::Settings),
    ("history.jsonl", Why::History),
    ("paste-cache", Why::History),
    ("file-history", Why::History),
    ("image-cache", Why::History),
    ("scheduler", Why::Scheduler),
    ("plugins", Why::Plugins),
    ("agent-memory", Why::NotYet),
    ("rules", Why::NotYet),
    ("output-styles", Why::NotYet),
    ("workflows", Why::NotYet),
    (INSTRUCTIONS, Why::State),
    ("session-env", Why::State),
    ("shell-snapshots", Why::State),
    ("state", Why::State),
    ("debug", Why::State),
    ("telemetry", Why::State),
    ("statsig", Why::State),
    ("cache", Why::State),
    ("downloads", Why::State),
    ("ide", Why::State),
    ("tasks", Why::State),
    ("todos", Why::State),
    ("triple-c", Why::State),
    ("bin", Why::State),
    (".last-cleanup", Why::State),
    (".triple-c-moves", Why::State),
];

/// The place of a file below `~/.claude`, or why it has none.
pub fn place_of(path: &str) -> Result<Place, Why> {
    let parts: Vec<&str> = path.split('/').collect();
    let (first, rest) = (parts[0], &parts[1..]);
    if let Some((_, why)) = NEVER.iter().find(|(name, _)| *name == first) {
        return Err(*why);
    }
    let found = match first {
        "projects" => in_project(rest),
        "plans" => a_text(rest, 1).map(|()| (Kind::Plan, path.len())),
        "agents" => an_own(rest).map(|()| (Kind::Agent, path.len())),
        "commands" => an_own(rest).map(|()| (Kind::Command, path.len())),
        "skills" => in_skill(rest).map(|()| (Kind::Skill, "skills/".len() + rest[0].len())),
        _ => Err(Why::Unknown),
    }?;
    if path.len() > MOST_PATH {
        return Err(Why::Name);
    }
    let (kind, length) = found;
    Ok(Place {
        kind,
        unit: path[..length].to_string(),
    })
}

/// What is named of something that stays: the hidden folder, or that of keys,
/// and not each file in it.
pub fn named(path: &str, why: Why) -> &str {
    let parts: Vec<&str> = path.split('/').collect();
    let at = match why {
        Why::Hidden => parts.iter().position(|part| part.starts_with('.')),
        // Beside others in `tokens`, those of a design can go.
        Why::Key => keys::in_path(&parts[1..])
            .map(|at| at + 1)
            .filter(|at| !matches!(parts[*at], "token" | "tokens")),
        _ => None,
    };
    match at {
        Some(at) => {
            &path[..parts[..=at]
                .iter()
                .map(|part| part.len() + 1)
                .sum::<usize>()
                - 1]
        }
        None => path,
    }
}

fn in_project(rest: &[&str]) -> Result<(Kind, usize), Why> {
    let Some((folder, rest)) = rest.split_first() else {
        return Err(Why::Unknown);
    };
    if !is_made_of(folder, 208, "-") {
        return Err(Why::Unknown);
    }
    let start = "projects/".len() + folder.len() + 1;
    let of_conversation = |kind| Ok((kind, start + 36));
    match rest {
        [file] if file.strip_suffix(".jsonl").is_some_and(is_id) => {
            of_conversation(Kind::Conversation)
        }
        ["memory", file] => {
            a_text(&[file], 1)?;
            Ok((Kind::Memory, start + "memory".len()))
        }
        // Notes in folders, which the system does not take.
        ["memory", folders @ .., file] if !folders.is_empty() && file.ends_with(".md") => {
            all_names(&rest[1..])?;
            Err(Why::NotYet)
        }
        [id, "custom-title.json"] if is_id(id) => of_conversation(Kind::Conversation),
        [id, "subagents", file] if is_id(id) && is_agent(file) => of_conversation(Kind::Work),
        [id, "tool-results", file] if is_id(id) && is_result(file) => of_conversation(Kind::Work),
        _ => Err(Why::Unknown),
    }
}

/// A `.md`, at most so deep.
fn a_text(rest: &[&str], deepest: usize) -> Result<(), Why> {
    let Some(last) = rest.last() else {
        return Err(Why::Unknown);
    };
    all_names(rest)?;
    if !last.ends_with(".md") {
        return Err(Why::Unknown);
    }
    if rest.len() > deepest {
        return Err(Why::Name);
    }
    Ok(())
}

/// An agent or a command. Only a name that is a token itself is one of a key.
fn an_own(rest: &[&str]) -> Result<(), Why> {
    a_text(rest, 6)?;
    if rest.iter().any(|part| keys::in_text(part.as_bytes())) {
        return Err(Why::Key);
    }
    Ok(())
}

/// The only hidden files of a skill that go. The program in the system takes
/// the same.
const HIDDEN_SAMPLES: &[&str] = &[".env.example", ".env.sample", ".env.template"];

fn in_skill(rest: &[&str]) -> Result<(), Why> {
    // A file directly in `skills` is none.
    if rest.len() < 2 {
        return Err(Why::Unknown);
    }
    let (folders, file) = rest.split_at(rest.len() - 1);
    all_names(folders)?;
    if !HIDDEN_SAMPLES.contains(&file[0]) {
        all_names(file)?;
    }
    if rest.len() > 8 {
        return Err(Why::Name);
    }
    if keys::in_path(rest).is_some() {
        return Err(Why::Key);
    }
    Ok(())
}

fn all_names(parts: &[&str]) -> Result<(), Why> {
    for part in parts {
        if part.starts_with('.') {
            return Err(Why::Hidden);
        }
        if !is_name(part) {
            return Err(Why::Name);
        }
    }
    Ok(())
}

/// A name that people gave.
pub fn is_name(name: &str) -> bool {
    (1..=200).contains(&name.len())
        && !name.starts_with(['.', '-', ' '])
        && !name.ends_with(' ')
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\') || is_invisible(c))
}

/// Unicode's categories Cc, Cf, Cs, Co, Zl and Zp. `tests/` compares it with
/// Python's, which is what the system goes by.
pub fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}'
            | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{e000}'..='\u{f8ff}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
}

/// 1 to `most` of `A-Z a-z 0-9` and `more`.
fn is_made_of(text: &str, most: usize, more: &str) -> bool {
    (1..=most).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
}

/// A UUID in small letters.
pub fn is_id(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn is_agent(file: &str) -> bool {
    file.strip_prefix("agent-")
        .and_then(|rest| {
            rest.strip_suffix(".meta.json")
                .or_else(|| rest.strip_suffix(".jsonl"))
        })
        .is_some_and(|id| is_made_of(id, 100, "_-"))
}

fn is_result(file: &str) -> bool {
    is_made_of(file, 200, "_.-") && !file.starts_with(['.', '-'])
}

/// Text from the container in one line, without what a page or a terminal
/// would take for something else. It still is a stranger's text.
pub fn shown(text: &str, most: usize) -> String {
    let mut found = String::new();
    let mut length = 0;
    for word in text
        .split(|c: char| c.is_whitespace())
        .map(|word| {
            word.chars()
                .filter(|c| !is_invisible(*c))
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
    {
        if length > 0 {
            found.push(' ');
            length += 1;
        }
        for c in word.chars() {
            if length >= most {
                return found.trim_end().to_string();
            }
            found.push(c);
            length += 1;
        }
    }
    found
}
