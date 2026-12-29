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
    /// Where it was begun.
    pub folder: Option<String>,
    /// If not, it goes on in `/workspace`.
    pub is_folder_there: bool,
    pub at: DateTime<Utc>,
    /// Where it is open now, if it is.
    pub open: Option<Open>,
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
        let folder = self.folder.clone().filter(|_| self.is_folder_there);
        Continued {
            id: self.id,
            folder: folder.unwrap_or_else(|| ROOTS[0].into()),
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
    is_folder_there: bool,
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
        let folder = one.folder.filter(|folder| is_plain(folder));
        Some(Conversation {
            id: id(&one.id)?,
            title: one.title.and_then(|title| clean(&title)),
            is_folder_there: one.is_folder_there && folder.as_deref().is_some_and(is_allowed),
            folder,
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

fn clean(title: &str) -> Option<String> {
    let is_seen = |c: &char| !c.is_control() && !is_unseen(*c);
    let title: String = title.chars().filter(is_seen).take(MAX_TITLE).collect();
    Some(title.trim().to_owned()).filter(|title| !title.is_empty())
}

/// Whether a folder can be shown, and is what it looks like.
fn is_plain(folder: &str) -> bool {
    let is_odd = |c: char| c.is_control() || is_unseen(c);
    folder.starts_with('/') && folder.len() <= MAX_FOLDER && !folder.contains(is_odd)
}

/// Whether it is one of [`ROOTS`] or below, by its name alone.
fn is_allowed(folder: &str) -> bool {
    let is_below = |root: &str| {
        let rest = folder.strip_prefix(root);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    ROOTS.into_iter().any(is_below) && !folder.split('/').any(|part| part == "..")
}

#[cfg(test)]
mod tests;
