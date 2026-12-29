//! The conversations that somebody had with Claude on a system, to go on with one in a
//! new terminal.
//!
//! Claude Code keeps each in a file of its own, which can have hundreds of MB. A program
//! that this service brings along reads a little of the newest: see `look.py`. All that
//! it says is the system's to choose. Titles and first words are what a person or Claude
//! wrote: they go to the page as text, and nothing here keeps or logs them.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, MAX_OUTPUT};
use crate::backends::is_unseen;
use crate::terminals::{self, TerminalId};

const SCRIPT: &str = include_str!("conversations/look.py");
/// How long the system lets it take. It stops reading before that.
const LIMIT: &str = "10";
/// How long it may take as a whole, with the way there and back.
const LONGEST: Duration = Duration::from_secs(15);
/// The most that are kept of an answer, and the longest texts in them, in characters.
const MOST: usize = 50;
const MAX_TITLE: usize = 200;
const MAX_FOLDER: usize = 1024;
/// Where a conversation can go on. Otherwise it does so in the first, where Claude
/// finds it too. The script of the terminal looks again, once the links are followed.
const ROOTS: [&str; 2] = ["/workspace", "/home/claude"];

/// Without Debug, which would show what it is about.
#[derive(Serialize)]
pub struct Conversation {
    pub id: Uuid,
    /// Its name, or how it begins. `None` if neither was found.
    pub title: Option<String>,
    /// Where it was begun, as a person can read it. It can differ from the real name.
    pub folder: Option<String>,
    pub folder_is: Folder,
    /// The real name, if it goes on there.
    #[serde(skip)]
    real: Option<String>,
    pub at: DateTime<Utc>,
    /// Where it is open now, if it is.
    pub open: Option<Open>,
}

/// Unless it is there, the conversation goes on in `/workspace`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Folder {
    There,
    Gone,
    /// It may be there, but no terminal of ours begins in it, or it is not known.
    Unusable,
}

#[derive(Serialize)]
pub struct Open {
    /// `None` if that is another program, such as an editor.
    pub terminal: Option<TerminalId>,
}

#[derive(Serialize)]
pub struct Conversations {
    pub conversations: Vec<Conversation>,
    /// Whether there are no others.
    pub are_all: bool,
}

/// What a new terminal goes on with. Without Debug: a folder can tell something too.
pub struct Continued {
    pub id: Uuid,
    /// Below one of [`ROOTS`], and there a moment ago.
    pub folder: String,
}

impl Conversation {
    pub fn to_continue(&self) -> Continued {
        Continued {
            id: self.id,
            folder: self.real.clone().unwrap_or_else(|| ROOTS[0].into()),
        }
    }
}

/// The newest, without those of scheduled tasks and other programs.
pub async fn list(agent: &AgentClient) -> Result<Conversations, AgentError> {
    look(agent, &["list"]).await
}

/// This one, or `None` if it is not there or none that [`list`] would show.
pub async fn find(agent: &AgentClient, id: Uuid) -> Result<Option<Conversation>, AgentError> {
    let found = look(agent, &["find", &id.to_string()]).await?;
    Ok(found.conversations.into_iter().find(|one| one.id == id))
}

async fn look(agent: &AgentClient, what: &[&str]) -> Result<Conversations, AgentError> {
    let command = ["timeout", "-k", "1", LIMIT];
    // With its path: the user can put another one before it.
    let python = ["/usr/bin/python3", "-I", "-c", SCRIPT];
    let command = command.iter().chain(&python).chain(what);
    let command = command.map(|word| word.to_string()).collect();
    let done = terminals::run_for(agent, command, &[], MAX_OUTPUT, LONGEST).await?;
    match done.exit_code {
        0 => read(&done.stdout, Utc::now()).ok_or(AgentError::Broken),
        124 | 137 => Err(AgentError::TimedOut),
        _ => Err(AgentError::Broken),
    }
}

#[derive(Deserialize)]
struct Said {
    conversations: Vec<SaidOfOne>,
    are_all: bool,
}

#[derive(Deserialize)]
struct SaidOfOne {
    id: String,
    title: Option<String>,
    folder: Option<String>,
    folder_is: Folder,
    /// How many seconds ago: the clock there may be wrong.
    ago: u32,
    open: Option<SaidOfOpen>,
}

#[derive(Deserialize)]
struct SaidOfOpen {
    terminal: Option<String>,
}

/// `None` if it is not from the script.
fn read(said: &[u8], now: DateTime<Utc>) -> Option<Conversations> {
    let said: Said = serde_json::from_slice(said).ok()?;
    let is_long = said.conversations.len() > MOST;
    let all = said.conversations.into_iter().take(MOST);
    let conversations = all.map(|one| {
        let folder = one.folder.filter(|folder| folder.len() <= MAX_FOLDER);
        let is_there = one.folder_is == Folder::There;
        let real = folder.clone().filter(|real| is_there && is_allowed(real));
        Some(Conversation {
            id: id(&one.id)?,
            title: one.title.and_then(|title| clean(&title, MAX_TITLE)),
            folder: folder.and_then(|folder| clean(&folder, MAX_FOLDER)),
            folder_is: match one.folder_is {
                Folder::There if real.is_none() => Folder::Unusable,
                is => is,
            },
            real,
            at: now - TimeDelta::seconds(one.ago.into()),
            open: one.open.map(|open| Open {
                terminal: open.terminal.and_then(|text| id(&text)).map(TerminalId),
            }),
        })
    });
    Some(Conversations {
        conversations: conversations.collect::<Option<_>>()?,
        are_all: said.are_all && !is_long,
    })
}

/// Only as Claude Code and this service write them.
fn id(text: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(text).ok();
    id.filter(|id| id.to_string() == text)
}

/// What a person can read of it.
fn clean(text: &str, most: usize) -> Option<String> {
    let is_seen = |c: &char| !c.is_control() && !is_unseen(*c);
    let text: String = text.chars().filter(is_seen).take(most).collect();
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

/// Whether it is one of [`ROOTS`] or below, by its name alone, and has nothing in it that
/// a terminal could take for a key.
fn is_allowed(folder: &str) -> bool {
    let is_below = |root: &str| {
        let rest = folder.strip_prefix(root);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let is_odd = folder.contains(char::is_control) || folder.split('/').any(|part| part == "..");
    ROOTS.into_iter().any(is_below) && !is_odd
}

#[cfg(test)]
mod tests;
