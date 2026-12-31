//! Puts a message into the prompt of Claude Code in a terminal, and sends it.
//!
//! What is on the screen there can change at any time. So one script on the system
//! looks, puts in, looks again, and only then presses Enter: see `message/say.sh`.
//! A message can hold a secret, so nothing here has it in a log or an error, or in
//! an argument, which everybody on the system could read.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tokio::time::sleep;
use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError};
use crate::pictures::Picture;
use crate::terminals::{self, TerminalId};

/// The longest message, in bytes, as [`clean`] leaves it.
pub const MOST_TEXT: usize = 40_000;
/// The most pictures with one.
pub const MOST_PICTURES: usize = 6;

const SCRIPT: &str = include_str!("message/say.sh");
/// `timeout` ends the script after this, and 2 seconds later for good. It presses
/// nothing after 15.
const SCRIPT_ENDS: &str = "25";

/// How long things take. The defaults, except in tests.
#[derive(Clone, Copy)]
pub struct MessageTiming {
    /// How long the script is waited for. It is over before.
    pub answer: Duration,
    /// How long after losing the system it cannot run any more.
    pub over: Duration,
}

impl Default for MessageTiming {
    fn default() -> MessageTiming {
        MessageTiming {
            answer: Duration::from_secs(35),
            over: Duration::from_secs(30),
        }
    }
}

/// The text without what is a key or an order to a terminal.
pub(crate) fn plain(text: &str) -> Zeroizing<String> {
    // At once as large as it can get, since growing it would leave copies.
    let mut plain = Zeroizing::new(String::with_capacity(text.len() + 1));
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\r' if characters.peek() == Some(&'\n') => {}
            '\r' | '\u{2028}' | '\u{2029}' => plain.push('\n'),
            '\n' | '\t' => plain.push(character),
            _ if character.is_control() || is_direction(character) => {}
            _ => plain.push(character),
        }
    }
    plain
}

/// The text as Claude Code can take it, or `None` if nothing is left. No character in
/// it presses a key or ends what is pasted.
pub fn clean(text: &str) -> Option<Zeroizing<String>> {
    let mut clean = plain(text);
    let length = clean.trim_end().len();
    clean.truncate(length);
    if clean.chars().all(is_unseen) {
        return None;
    }
    // Enter would make a new line after a backslash, and take a suggestion for the
    // beginning of a command, a file or an emoji.
    let last = clean.rsplit(char::is_whitespace).next().unwrap_or_default();
    let last = last.trim_matches(is_unseen);
    if last.ends_with('\\') || (last.starts_with(['/', '@', ':']) && !is_command(&clean)) {
        clean.push(' ');
    }
    Some(clean)
}

/// Whether it only says in which direction a text runs. Copied text has such signs. Claude
/// Code takes them out, asks for a look at the rest, and does not take the Enter: nothing
/// would be sent. The signs that join others stay, since emoji and some languages need them.
fn is_direction(character: char) -> bool {
    matches!(character,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether nobody sees anything of it: blanks, and what Unicode calls "default ignorable".
/// Claude Code takes most of them out.
fn is_unseen(character: char) -> bool {
    character.is_whitespace()
        || character.is_control()
        || matches!(character,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Whether Claude Code would do something at once instead of reading it: run a command,
/// which may be another one than was written, or end. `web/e2e/writing` tries the words.
pub fn is_command(text: &str) -> bool {
    // Claude Code may take out what nobody sees, and then it is one.
    let mut seen = Zeroizing::new(String::with_capacity(text.len()));
    seen.extend(
        text.chars()
            .filter(|one| one.is_whitespace() || !is_unseen(*one)),
    );
    let text = seen.trim();
    text.starts_with(['/', '!']) || ["exit", "quit", ":q", ":q!", ":wq", ":wq!"].contains(&text)
}

/// What became of a message. The script says what each means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Said {
    Sent,
    Put,
    Left,
    Draft,
    Asks,
    Elsewhere,
    Gone,
    Unknown,
    NoPicture,
    /// Only for a call.
    Busy,
    /// Only for a call.
    Own,
    /// Only for a call.
    Cannot,
}

impl Said {
    fn parse(word: &[u8]) -> Option<Said> {
        Some(match word {
            b"sent\n" => Said::Sent,
            b"put\n" => Said::Put,
            b"left\n" => Said::Left,
            b"draft\n" => Said::Draft,
            b"asks\n" => Said::Asks,
            b"elsewhere\n" => Said::Elsewhere,
            b"gone\n" => Said::Gone,
            b"unknown\n" => Said::Unknown,
            b"no-picture\n" => Said::NoPicture,
            b"busy\n" => Said::Busy,
            b"own\n" => Said::Own,
            b"cannot\n" => Said::Cannot,
            _ => return None,
        })
    }
}

/// Why there is no answer.
#[derive(Debug)]
pub enum Problem {
    /// Nothing was done.
    NotDone(AgentError),
    /// Nobody knows whether it was sent. Enter cannot come any more.
    NotKnown,
}

/// Puts pictures and then `text` into the prompt and, if `send`, presses Enter. The text
/// has to be [`clean`]. A command is only put in; behind a picture it is none.
pub async fn say(
    agent: &AgentClient,
    terminal: TerminalId,
    text: Option<&str>,
    pictures: &[Picture],
    send: bool,
    timing: MessageTiming,
) -> Result<Said, Problem> {
    let text = text.unwrap_or_default();
    let looks_like_a_command = is_command(text);
    let send = send && !(looks_like_a_command && pictures.is_empty());
    let how = if send { "send" } else { "put" };
    // Behind a picture, Enter would take the suggestion for a command: see `clean`.
    let blank = match looks_like_a_command && !pictures.is_empty() {
        true => " ",
        false => "",
    };
    let paths: Vec<String> = pictures.iter().map(|one| one.path(terminal)).collect();
    let env = [
        Zeroizing::new(format!("TRIPLE_C_TEXT={text}{blank}")),
        Zeroizing::new(format!("TRIPLE_C_PICTURES={}", paths.join("\n"))),
    ];
    run(agent, terminal, how, &env, timing).await
}

/// Puts `/voice call` into the prompt and presses Enter: the only command that gets one,
/// and only at an empty prompt of a Claude that waits. The script has the text.
pub async fn call(
    agent: &AgentClient,
    terminal: TerminalId,
    timing: MessageTiming,
) -> Result<Said, Problem> {
    run(agent, terminal, "call", &[], timing).await
}

async fn run(
    agent: &AgentClient,
    terminal: TerminalId,
    how: &str,
    env: &[Zeroizing<String>],
    timing: MessageTiming,
) -> Result<Said, Problem> {
    let mut command: Vec<String> = ["timeout", "-k", "2", SCRIPT_ENDS, "sh", "-c", SCRIPT, "say"]
        .map(String::from)
        .to_vec();
    command.extend([terminal.0.to_string(), how.into()]);
    let done = match terminals::run_within(agent, command, env, timing.answer).await {
        Ok(done) => done,
        // Before anything was asked of the system.
        Err(
            error @ (AgentError::NotConnected
            | AgentError::Starting
            | AgentError::Absent
            | AgentError::Busy
            | AgentError::Full),
        ) => return Err(Problem::NotDone(error)),
        Err(_) => {
            // It may have begun just before.
            sleep(timing.over).await;
            return Err(Problem::NotKnown);
        }
    };
    match Said::parse(&done.stdout) {
        Some(said) if done.exit_code == 0 => Ok(said),
        _ => Err(Problem::NotKnown),
    }
}

/// The terminals that get a message now. Two at once would be typed into each other.
#[derive(Default)]
pub struct Speaking(Mutex<HashSet<TerminalId>>);

/// The terminal gets no other message until this is dropped.
pub struct Turn {
    of: Arc<Speaking>,
    terminal: TerminalId,
}

impl Speaking {
    /// `None` if it gets one already.
    pub fn take(self: &Arc<Self>, terminal: TerminalId) -> Option<Turn> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.insert(terminal).then(|| Turn {
            of: self.clone(),
            terminal,
        })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut all = self.of.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&self.terminal);
    }
}

#[cfg(test)]
mod tests;
