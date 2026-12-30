//! Which names may come, by "Paths of the project", "In `.git`" and "Config"
//! of the format. `triple-c-files`, the program in the system, looks at the same
//! again and refuses the whole bundle for one that does not fit, so both have
//! to say the same: `tests/folders/against_the_program.rs` asks both.

use crate::move_to_web::brings::small;
use crate::move_to_web::rules::{is_invisible, is_name, MOST_PATH};

/// Before the path of each file of the project.
pub const IN_WORKSPACE: &str = "workspace/";
/// Of a path below `/workspace`, in bytes.
pub const MOST_INSIDE: usize = MOST_PATH - IN_WORKSPACE.len();
const MOST_PART: usize = 255;
const MOST_TOP: usize = 200;
/// Of an address, a rule or the name of a branch, in characters.
const MOST_TEXT: usize = 1_000;

/// Unicode's Cf: signs that nobody sees and that change how others look.
fn is_format(c: char) -> bool {
    let is_private = matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}');
    is_invisible(c) && !c.is_control() && !is_private && !matches!(c, '\u{2028}' | '\u{2029}')
}

pub fn is_part(part: &str) -> bool {
    (1..=MOST_PART).contains(&part.len())
        && !matches!(part, "." | "..")
        && !part
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\u{2028}' | '\u{2029}'))
}

/// `whole`, or one of `short` with a number (as Windows shortens names), and
/// behind it dots and spaces, or a `:` with anything. Also behind a `\`, where
/// another system would see the end of a folder.
fn is_like(part: &str, whole: &str, short: &[&str]) -> bool {
    let is_end = |rest: &str| {
        let rest = rest.trim_start_matches([' ', '.']);
        rest.is_empty() || rest.starts_with(':')
    };
    let text: String = part.chars().filter(|c| !is_format(*c)).map(small).collect();
    text.split('\\').any(|name| {
        name.strip_prefix(whole).is_some_and(is_end)
            || short.iter().any(|short| {
                name.strip_prefix(short).is_some_and(|rest| {
                    let behind = rest.trim_start_matches(|c: char| c.is_ascii_digit());
                    behind.len() < rest.len() && is_end(behind)
                })
            })
    })
}

/// What some system could take for `.git`.
pub fn is_like_git(part: &str) -> bool {
    is_like(part, ".git", &["git~"])
}

pub fn is_like_modules(part: &str) -> bool {
    is_like(part, ".gitmodules", &["gitmod~", "gi7eba~"])
}

/// The name of something in `/workspace` itself.
pub fn is_top(name: &str) -> bool {
    is_part(name)
        && name.len() <= MOST_TOP
        && !is_like_git(name)
        && !name.to_lowercase().starts_with(".triple-c")
        && name != "lost+found"
}

/// With one of these, git would take `/workspace` itself for a repository.
pub fn is_loose(name: &str) -> bool {
    is_top(name) && !matches!(name.to_lowercase().as_str(), "head" | "commondir")
}

/// A path below `/workspace` that is not in a `.git`.
pub fn is_place(path: &str) -> bool {
    path.len() <= MOST_INSIDE
        && path.split('/').next().is_some_and(is_top)
        && path
            .split('/')
            .all(|part| is_part(part) && !is_like_git(part))
}

pub fn is_link(path: &str) -> bool {
    is_place(path)
        && path
            .rsplit_once('/')
            .is_some_and(|(_, name)| !is_like_modules(name))
}

/// Where a link leads to, as text.
pub fn is_target(text: &str) -> bool {
    (1..=MOST_PATH).contains(&text.len())
        && !text.starts_with('/')
        && text
            .split('/')
            .all(|part| matches!(part, "" | "." | "..") || (is_part(part) && !is_like_git(part)))
}

/// The name of a branch, a tag, a remote, a submodule or a worktree.
pub fn is_ref(name: &str) -> bool {
    name.chars().count() <= MOST_TEXT && name.split('/').all(is_part_of_ref)
}

fn is_part_of_ref(part: &str) -> bool {
    is_name(part)
        && !part.ends_with('.')
        && !part.ends_with(".lock")
        && !part.contains("..")
        && !part.contains("@{")
        && !part.contains([' ', '~', '^', ':', '?', '*', '['])
}

/// When something of a `.git` is read: git writes an object before anything
/// names it, so what names them comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Names,
    Objects,
    Rest,
}

/// Whether a path below the `.git` of a repository may come. Everything else
/// stays: it can be a program, or have a password in it, or git makes it again.
pub fn in_git(path: &str, is_worktree: bool) -> Option<Stage> {
    let is_shared = path.strip_prefix("sharedindex.").is_some_and(is_sum);
    if matches!(path, "HEAD" | "index" | "logs/HEAD") || is_shared {
        return Some(Stage::Names);
    }
    if is_worktree {
        return None;
    }
    match path {
        "packed-refs" => return Some(Stage::Names),
        "shallow" | "info/exclude" => return Some(Stage::Rest),
        _ => {}
    }
    if let Some(name) = path
        .strip_prefix("refs/")
        .or_else(|| path.strip_prefix("logs/refs/"))
    {
        return (!name.starts_with("replace/") && is_ref(name)).then_some(Stage::Names);
    }
    if let Some(rest) = path.strip_prefix("objects/pack/pack-") {
        let is_pack = rest
            .strip_suffix(".pack")
            .or_else(|| rest.strip_suffix(".idx"))
            .is_some_and(is_sum);
        return is_pack.then_some(Stage::Objects);
    }
    let digits: Vec<&str> = path.split('/').collect();
    match digits[..] {
        ["objects", two, rest] => {
            (is_hex(two, 2) && (is_hex(rest, 38) || is_hex(rest, 62))).then_some(Stage::Objects)
        }
        ["lfs", "objects", one, two, all] => {
            (is_hex(one, 2) && is_hex(two, 2) && is_hex(all, 64)).then_some(Stage::Rest)
        }
        _ => None,
    }
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_sum(text: &str) -> bool {
    is_hex(text, 40) || is_hex(text, 64)
}

/// The address of a remote: no path on this computer, no program, and neither a
/// password nor a user, but that of `ssh`.
pub fn is_address(text: &str) -> bool {
    let small = text.to_ascii_lowercase();
    if text.len() > MOST_TEXT
        || !text.bytes().all(|b| matches!(b, b'!'..=b'~'))
        || text.contains(['"', '\'', '\\', '?', '#', '`', '<', '>'])
        || ["%00", "%0a", "%0d"].iter().any(|bad| small.contains(bad))
    {
        return false;
    }
    let is_web = ["https://", "http://", "git://"].iter().any(|scheme| {
        text.strip_prefix(scheme)
            .and_then(behind_host)
            .and_then(behind_port)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    });
    if is_web {
        return true;
    }
    if let Some(rest) = text.strip_prefix("ssh://") {
        return behind_host(behind_user(rest).unwrap_or(rest))
            .and_then(behind_port)
            .is_some_and(|rest| rest.starts_with('/') && !rest.starts_with("/-"));
    }
    // `git@host:path`. One letter alone is a disk of Windows.
    let host = match behind_user(text) {
        Some(host) => host,
        None if text.as_bytes().get(1) == Some(&b':') => return false,
        None => text,
    };
    behind_host(host)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|path| {
            !path.is_empty()
                && !path.starts_with(['-', ':'])
                && !path.starts_with("//")
                && !path.contains('@')
        })
}

fn behind_user(text: &str) -> Option<&str> {
    let (user, rest) = text.split_once('@')?;
    let is_user = user.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    is_user.then_some(rest)
}

fn behind_host(text: &str) -> Option<&str> {
    if let Some(number) = text.strip_prefix('[') {
        let (number, rest) = number.split_once(']')?;
        let is_number = !number.is_empty()
            && number
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
        return is_number.then_some(rest);
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .unwrap_or(text.len());
    text.starts_with(|c: char| c.is_ascii_alphanumeric())
        .then(|| &text[end..])
}

fn behind_port(text: &str) -> Option<&str> {
    let Some(rest) = text.strip_prefix(':') else {
        return Some(text);
    };
    let behind = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    (1..=5)
        .contains(&(rest.len() - behind.len()))
        .then_some(behind)
}

/// `+refs/heads/*:refs/remotes/origin/*`, but nothing that could fetch into
/// `refs/replace`.
pub fn is_rule(text: &str) -> bool {
    if text.chars().count() > MOST_TEXT {
        return false;
    }
    let sides: Vec<&str> = text.strip_prefix('+').unwrap_or(text).split(':').collect();
    if let [_, into] = sides[..] {
        let first = into
            .strip_prefix("refs/")
            .and_then(|name| name.split('/').next());
        if matches!(first, Some("replace" | "*")) {
            return false;
        }
    }
    sides.len() <= 2
        && sides.iter().all(|side| {
            let parts: Vec<&str> = side.split('/').collect();
            side.starts_with("refs/")
                && parts.iter().filter(|part| **part == "*").count() <= 1
                && side.chars().count() <= MOST_TEXT
                && parts
                    .iter()
                    .enumerate()
                    .all(|(at, part)| (at > 0 && *part == "*") || is_part_of_ref(part))
        })
}
