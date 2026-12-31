//! Reads files of the project and looks into them for keys.

use std::collections::HashMap;
use std::io::Read;

use super::names::MOST_INSIDE;
use super::secrets;
use super::tree::{mark, Id, Tree};
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::{self, broken, Inside};
use crate::move_to_web::{doubt, keys};

/// So much is asked for at once: files, and what is read of them.
const AT_ONCE: usize = 10_000;
const BYTES_AT_ONCE: u64 = 256 << 20;
/// A text up to this size is looked through as a whole, piece by piece.
pub const MOST_WHOLE: u64 = 16 << 20;
/// In all files together, so much is read to look for keys.
pub const MOST_LOOKED: u64 = 2 << 30;

/// Reads the beginning of each, `most` bytes of it, and what `look` makes of that and
/// of its whole size. One that is gone or cannot be read is not in the answer.
pub async fn read<T: Send + 'static>(
    inside: &Inside,
    tree: &Tree,
    ids: Vec<Id>,
    most: u64,
    look: impl Fn(Id, &[u8], u64) -> T + Send + Sync + 'static,
) -> Result<Vec<(Id, T)>, MoveError> {
    let look = std::sync::Arc::new(look);
    let mut found = Vec::new();
    let mut rest = &ids[..];
    while !rest.is_empty() {
        let (mut count, mut size) = (0, 0);
        for id in rest.iter().take(AT_ONCE) {
            size += tree[*id].size;
            if count > 0 && size > BYTES_AT_ONCE {
                break;
            }
            count += 1;
        }
        let (now, later) = rest.split_at(count);
        rest = later;
        // One name stands on each line, so there is none with a line break.
        let mut wanted: HashMap<String, Id> = now
            .iter()
            .map(|id| (tree.path(*id), *id))
            .filter(|(path, _)| !path.contains(['\n', '\0']) && path.len() <= MOST_INSIDE)
            .collect();
        if wanted.is_empty() {
            continue;
        }
        // A name that begins with `-` would be an option of `tar`.
        let names: Vec<String> = wanted.keys().map(|path| format!("./{path}")).collect();
        let (input, arguments) = inside::names(names.iter().map(String::as_str));
        let look = look.clone();
        let go_through = move |from: &mut dyn Read| {
            let mut found = Vec::new();
            let mut beginning = Vec::new();
            let came = inside::read_files(from, wanted.len(), |head, content| {
                let path = head.path.strip_prefix("./").unwrap_or(&head.path);
                // One that was not asked for, or came before.
                let id = wanted.remove(path).ok_or(MoveError::Unexpected)?;
                beginning.clear();
                content
                    .take(most)
                    .read_to_end(&mut beginning)
                    .map_err(broken)?;
                found.push((id, look(id, &beginning, head.size)));
                Ok(())
            })?;
            let came = came.iter().map(|one| one.ends_with_zero);
            Ok(came.zip(found).collect::<Vec<_>>())
        };
        let run = inside.run(inside::PACK_PROJECT, &arguments, input, go_through);
        let (now, said) = run.await?;
        // Where something could not be read to its end there are zeros instead, and nobody knows
        // of which it was said.
        let is_unsure = said.is_odd || said.shrank;
        let now = now
            .into_iter()
            .filter(|(has_zero, _)| !(is_unsure && *has_zero));
        found.extend(now.map(|(_, one)| one));
    }
    Ok(found)
}

const SETTINGS: &[&str] = &[
    "settings.json",
    "settings.local.json",
    ".mcp.json",
    "mcp.json",
    ".envrc",
];

/// What the name of something says, below the folder of the project that it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Fine,
    /// It goes only if the stricter search finds nothing in it.
    Doubtful,
    /// A program of which only a word in its name is one of keys. If git tracks it and nothing
    /// is found in all of it, it is doubtful for people too; else it is a key.
    AboutKeys,
    Key,
    /// The name itself has a token in it, so it is never shown as it is.
    IsToken,
}

/// The rules are those for skills (`keys.rs`), but for one: in a skill, a folder
/// `private`, `tokens` or `keys` has the keys of somebody. In a project it is
/// often a part of the program. So a program or a text in one is doubtful, if its
/// own name says nothing. And the settings of editors and of Claude Code, which can
/// have keys in them, are a usual part of a project.
pub fn named(parts: &[&str]) -> Named {
    if parts.iter().any(|part| keys::in_text(part.as_bytes())) {
        return Named::IsToken;
    }
    if keys::is_doubtful(parts) {
        return Named::Doubtful;
    }
    let file = parts[parts.len() - 1];
    let is_by_itself = |at| at + 1 == parts.len();
    if SETTINGS.contains(&file) && keys::in_path(parts).is_none_or(is_by_itself) {
        return Named::Doubtful;
    }
    if secrets::is_name_of_key(file) {
        return Named::Key;
    }
    let Some(at) = keys::in_path(parts) else {
        return Named::Fine;
    };
    let is_of_program = at + 1 < parts.len()
        && keys::is_source(file)
        && keys::in_path(&[file]).is_none()
        && !file.starts_with('.');
    if is_of_program {
        Named::Doubtful
    } else if is_by_itself(at) && keys::is_program_about_keys(file) {
        Named::AboutKeys
    } else {
        Named::Key
    }
}

/// What is in a file, as marks for the tree.
fn marks_of(data: &[u8], size: u64, named: Named) -> u16 {
    let mut marks = mark::SEARCHED;
    if data.starts_with(b"#!") || data.starts_with(b"\x7fELF") {
        marks |= mark::IS_PROGRAM;
    }
    let is_wide = data.starts_with(b"\xff\xfe") || data.starts_with(b"\xfe\xff");
    let is_binary = !is_wide && data[..data.len().min(8_000)].contains(&0);
    // Its name is one of keys, so it goes only if somebody has looked at all of it.
    if named == Named::Doubtful {
        if size > keys::MOST_DOUBTED || !doubt::is_clear(data) || secrets::in_text(data) {
            marks |= mark::HAS_KEY;
        }
    } else if named == Named::AboutKeys {
        let is_whole = size == data.len() as u64 && doubt::is_text(data);
        let has_fixed = || std::str::from_utf8(data).is_ok_and(doubt::has_fixed_value);
        if !is_whole || secrets::in_text(data) || has_fixed() {
            marks |= mark::HAS_KEY;
        }
    } else if is_binary {
        marks |= mark::NOT_SEARCHED | mark::NO_WORDS;
    } else if is_wide && data.len() > keys::MOST_READ {
        marks |= mark::NOT_SEARCHED;
    } else if secrets::in_long_text(data) {
        marks |= mark::HAS_KEY;
    } else if size != data.len() as u64 {
        marks |= mark::NOT_SEARCHED;
    }
    marks
}

/// So much is read of one with such a name. Of a larger one nobody can say that it has no key.
pub fn until(named: Named) -> u64 {
    match named {
        Named::Doubtful | Named::AboutKeys => keys::MOST_READ as u64,
        _ => MOST_WHOLE,
    }
}

/// The same question about bytes that are about to go. The second answer is whether it can be
/// a text of which not all was searched.
pub fn has_key(data: &[u8], size: u64, named: Named) -> (bool, bool) {
    let marks = marks_of(data, size, named);
    let is_open = marks & (mark::NOT_SEARCHED | mark::NO_WORDS) == mark::NOT_SEARCHED;
    (marks & mark::HAS_KEY != 0, is_open)
}

/// Looks into these and marks them in the tree. The second of each is what its name says.
pub async fn look_into(
    inside: &Inside,
    tree: &mut Tree,
    those: Vec<(Id, Named)>,
) -> Result<(), MoveError> {
    let (mut plain, mut doubtful, mut about) = (Vec::new(), Vec::new(), Vec::new());
    let mut size = 0;
    for (id, named) in those {
        let (list, until_read) = match named {
            Named::Doubtful => (&mut doubtful, mark::HAS_KEY),
            Named::AboutKeys => (&mut about, mark::HAS_KEY),
            _ => (&mut plain, mark::NOT_SEARCHED),
        };
        tree[id].marks |= mark::SEARCHED | until_read;
        if tree[id].size > until(named) || size + tree[id].size > MOST_LOOKED {
            continue;
        }
        size += tree[id].size;
        list.push(id);
    }
    for (ids, named) in [
        (plain, Named::Fine),
        (doubtful, Named::Doubtful),
        (about, Named::AboutKeys),
    ] {
        let most = until(named);
        let look = move |_, data: &[u8], size| marks_of(data, size, named);
        for (id, marks) in read(inside, tree, ids, most, look).await? {
            tree[id].marks &= !(mark::HAS_KEY | mark::NOT_SEARCHED);
            tree[id].marks |= marks;
        }
    }
    Ok(())
}

/// Whether an address with a user or a password is in it. An older git wrote
/// that into its logs when it cloned or pulled. The user of `ssh` is no secret.
pub fn has_login(text: &[u8]) -> bool {
    let is_end = |byte: &u8| byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\'');
    if text.split(is_end).any(has_login_without_scheme) {
        return true;
    }
    let mut rest = text;
    while let Some(at) = rest.windows(3).position(|part| part == b"://") {
        let is_ssh = rest[..at].ends_with(b"ssh");
        rest = &rest[at + 3..];
        let end = rest
            .iter()
            .position(|byte| {
                byte.is_ascii_whitespace() || matches!(byte, b'/' | b'"' | b'\'' | b'?' | b'#')
            })
            .unwrap_or(rest.len());
        let user = rest[..end].iter().rposition(|byte| *byte == b'@');
        if user.is_some_and(|user| !is_ssh || rest[..user].contains(&b':')) {
            return true;
        }
    }
    false
}

/// `gardener:PASSWORD@host:path`, or a parameter as in `?private_token=…`.
fn has_login_without_scheme(word: &[u8]) -> bool {
    let at = |part: &[u8], wanted: u8| part.iter().position(|byte| *byte == wanted);
    let has_scheme = word.windows(3).any(|part| part == b"://");
    if let Some((user, host)) = at(word, b'@').map(|end| (&word[..end], &word[end + 1..])) {
        let password = at(user, b':').map(|end| &user[end + 1..]);
        if !has_scheme && password.is_some_and(|one| !one.is_empty()) && host.contains(&b':') {
            return true;
        }
    }
    word.split(|byte| matches!(byte, b'?' | b'&'))
        .skip(1)
        .any(|part| {
            let Some(end) = at(part, b'=') else {
                return false;
            };
            let name = part[..end].to_ascii_lowercase();
            let is_secret = ["token", "secret", "passw", "key", "auth", "signature"]
                .iter()
                .any(|one| name.windows(one.len()).any(|here| here == one.as_bytes()));
            has_scheme && is_secret && part.len() > end + 1
        })
}
