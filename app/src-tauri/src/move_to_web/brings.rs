//! What a skill, an agent or a command can run or allow, in fixed words, so
//! that somebody can say yes or no before it is copied.
//!
//! The rules are those of `docs/superpowers/specs/2026-12-28-web-move-format.md`
//! ("What can run or allow something"), and the program in the system
//! (`web/server/src/moves/triple-c-move`, `brought_by`) has them too. Change
//! all three together. `tests/against_the_program.rs` asks both the same.
//!
//! It is a help and no protection: nothing found does not mean harmless.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// How much of a file is read for this. A longer one is `Unclear`.
pub const MOST_READ: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Word {
    #[serde(rename = "allowed-tools")]
    AllowedTools,
    #[serde(rename = "commands")]
    Commands,
    #[serde(rename = "hooks")]
    Hooks,
    #[serde(rename = "initialPrompt")]
    InitialPrompt,
    #[serde(rename = "mcpServers")]
    McpServers,
    #[serde(rename = "permissionMode")]
    PermissionMode,
    #[serde(rename = "programs")]
    Programs,
    #[serde(rename = "unclear")]
    Unclear,
}

pub type Words = BTreeSet<Word>;

/// Without `-` and `_`, in small letters.
const KEYS: &[(&str, &str, Word)] = &[
    ("hooks", "", Word::Hooks),
    ("mcp", "servers", Word::McpServers),
    ("permission", "mode", Word::PermissionMode),
    ("initial", "prompt", Word::InitialPrompt),
    ("allowed", "tools", Word::AllowedTools),
];

/// The keys that a head may have to be clear.
const KNOWN: &[&str] = &[
    "name",
    "description",
    "when_to_use",
    "argument-hint",
    "arguments",
    "disable-model-invocation",
    "user-invocable",
    "allowed-tools",
    "disallowed-tools",
    "model",
    "effort",
    "context",
    "agent",
    "background",
    "hooks",
    "paths",
    "shell",
    "metadata",
    "license",
    "compatibility",
    "tools",
    "disallowedTools",
    "permissionMode",
    "maxTurns",
    "autoCompactWindow",
    "skills",
    "mcpServers",
    "memory",
    "omitClaudeMd",
    "isolation",
    "color",
    "initialPrompt",
    "experimental",
    "version",
    "author",
    "homepage",
    "repository",
    "title",
    "category",
    "tags",
];

/// Of a file with this beginning (at most [`MOST_READ`] bytes of it). In an
/// agent, commands in the text are only text.
pub fn in_file(beginning: &[u8], size: u64, is_agent: bool) -> Words {
    let beginning = &beginning[..beginning.len().min(MOST_READ)];
    let text = String::from_utf8_lossy(beginning).replace("\r\n", "\n");
    let mut found = Words::new();
    if size > MOST_READ as u64 || text.contains('\u{fffd}') {
        found.insert(Word::Unclear);
    }
    let head = match head_of(&text) {
        Some(head) => {
            if !is_plain(head) {
                found.insert(Word::Unclear);
            }
            Some(head)
        }
        None if nearly_has_a_head(&text) => {
            found.insert(Word::Unclear);
            Some(text.as_str())
        }
        None => None,
    };
    if let Some(head) = head {
        keys_in(head, &mut found);
    }
    // Claude Code runs them before Claude sees the text.
    if !is_agent && (text.contains("!`") || text.contains("```!")) {
        found.insert(Word::Commands);
    }
    found
}

/// What is between a first line `---` and the next line that is exactly that.
fn head_of(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---\n")?;
    let mut start = 0;
    for line in rest.split_inclusive('\n') {
        if line == "---\n" || line == "---" {
            return Some(&rest[..start]);
        }
        start += line.len();
    }
    None
}

/// It looks like a head, and may be one for Claude Code or not.
fn nearly_has_a_head(text: &str) -> bool {
    let end = text
        .find(|c: char| c.is_alphanumeric() || c == '_')
        .unwrap_or(text.len());
    text[..end].contains("---")
}

/// The letter for which a pattern without case would take it.
pub(super) fn small(c: char) -> char {
    match c {
        '\u{130}' | '\u{131}' => 'i',
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        c => c.to_ascii_lowercase(),
    }
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// The keys of the table anywhere in it, however they are written. Rather too
/// many than too few: also in a comment, or behind a letter that is not ASCII.
fn keys_in(head: &str, found: &mut Words) {
    let head: Vec<char> = head.chars().map(small).collect();
    let word_at = |at: usize, word: &str| {
        let end = at + word.len();
        (end <= head.len() && word.chars().eq(head[at..end].iter().copied())).then_some(end)
    };
    for start in 0..head.len() {
        if start > 0 {
            let before = head[start - 1];
            if before.is_ascii_alphanumeric() || before == '_' || before == '-' {
                continue;
            }
        }
        for (first, second, word) in KEYS {
            let Some(mut at) = word_at(start, first) else {
                continue;
            };
            if !second.is_empty() {
                if matches!(head.get(at), Some('-' | '_')) {
                    at += 1;
                }
                let Some(end) = word_at(at, second) else {
                    continue;
                };
                at = end;
            }
            if matches!(head.get(at), Some('"' | '\'')) {
                at += 1;
            }
            // Bounded by the next character that is no space, and only behind a
            // whole key, so this stays linear for any text.
            while head.get(at).is_some_and(|c| is_space(*c)) {
                at += 1;
            }
            if head.get(at) == Some(&':') {
                found.insert(*word);
            }
        }
    }
}

/// What a reader may take for the end of a line, or nobody sees.
fn is_odd(c: char) -> bool {
    matches!(c,
        '\0'..='\u{9}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{a0}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}')
}

/// Whether each line is of the few kinds by which nothing can be hidden.
fn is_plain(head: &str) -> bool {
    if head.contains(is_odd) || head.contains("---") {
        return false;
    }
    // Text goes on in all lines that are further to the right than this.
    let mut text: Option<usize> = None;
    let mut has_key = false;
    for line in head.strip_suffix('\n').unwrap_or(head).split('\n') {
        let line = line.trim_end_matches(' ');
        let after_indent = line.trim_start_matches(' ');
        let indent = line.len() - after_indent.len();
        if line.trim().is_empty() || text.is_some_and(|text| indent > text) {
            continue;
        }
        text = None;
        let after_dash = match after_indent.strip_prefix("- ") {
            Some(rest) => rest.trim_start_matches(' '),
            None => after_indent,
        };
        let dash = after_indent.len() - after_dash.len();
        let (name, value) = split_key(after_dash);
        if indent == 0 && dash == 0 {
            if !name.is_some_and(|name| KNOWN.contains(&name)) {
                return false;
            }
            has_key = true;
        } else if !has_key || (name.is_none() && (value.contains(": ") || value.ends_with(':'))) {
            return false;
        }
        if name.is_some() && matches!(value, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            text = Some(indent + dash);
        } else if !(is_value(value) || (name.is_some() && value.is_empty())) {
            return false;
        }
    }
    true
}

/// `KEY: VALUE` or `KEY:`; otherwise all of it is a value.
fn split_key(line: &str) -> (Option<&str>, &str) {
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-')))
        .unwrap_or(line.len());
    let begins_well = line.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    if begins_well {
        if let Some(rest) = line[end..].strip_prefix(':') {
            if rest.is_empty() || rest.starts_with(' ') {
                return (Some(&line[..end]), rest.trim_start_matches(' '));
            }
        }
    }
    (None, line)
}

const SIGNS: &str = "\"'[]{},&*!|>%@`#";

/// In one line: quoted, a list, or text that begins with nothing that has a meaning.
fn is_value(value: &str) -> bool {
    if value == "{}" || quoted(value) == Some("") {
        return true;
    }
    if let Some(rest) = value.strip_prefix('[') {
        return match after_list(rest) {
            Some("") => true,
            Some(rest) => rest.trim_start_matches(' ').starts_with(['[', '<', '(']),
            None => false,
        };
    }
    let mut all = value.chars();
    let Some(first) = all.next() else {
        return false;
    };
    let has_meaning = matches!(first, '-' | '?' | ':') && matches!(all.next(), None | Some(' '));
    !has_meaning && !is_space(first) && !SIGNS.contains(first)
}

/// What is behind a quoted text at the beginning.
fn quoted(value: &str) -> Option<&str> {
    if let Some(mut rest) = value.strip_prefix('\'') {
        loop {
            rest = &rest[rest.find('\'')? + 1..];
            match rest.strip_prefix('\'') {
                Some(more) => rest = more,
                None => return Some(rest),
            }
        }
    }
    let mut rest = value.strip_prefix('"')?;
    loop {
        rest = &rest[rest.find(['"', '\\'])?..];
        if let Some(behind) = rest.strip_prefix('"') {
            return Some(behind);
        }
        let mut escaped = rest[1..].chars();
        match escaped.next()? {
            '"' | '\\' | '/' | 'n' | 't' => rest = &rest[2..],
            'u' if rest.len() >= 6 && rest.as_bytes()[2..6].iter().all(u8::is_ascii_hexdigit) => {
                rest = &rest[6..]
            }
            _ => return None,
        }
    }
}

/// What is behind the `]` of a list, of which the `[` is gone already.
fn after_list(list: &str) -> Option<&str> {
    let mut rest = list.trim_start_matches(' ');
    if let Some(behind) = rest.strip_prefix(']') {
        return Some(behind);
    }
    loop {
        rest = if rest.starts_with(['"', '\'']) {
            quoted(rest)?
        } else {
            let first = rest.chars().next()?;
            if rest.starts_with("- ")
                || is_space(first)
                || matches!(first, '?' | ':')
                || SIGNS.contains(first)
            {
                return None;
            }
            &rest[rest.find(['"', '\'', '[', ']', '{', '}', ',', '#'])?..]
        };
        if let Some(behind) = rest.strip_prefix(']') {
            return Some(behind);
        }
        rest = rest.strip_prefix(',')?.trim_start_matches(' ');
    }
}
