//! Reading a repository that somebody works in. What this makes sure of is in the
//! format under "The order of reading".

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::choose::Chosen;
use super::names::{in_git, Stage};
use super::repositories::Repository;
use super::tree::{mark, Kind, Seen, Tree};

/// Whether refs, logs and index were the same all the time: when they were listed,
/// and before and after git was asked. Then what git said and what is sent
/// belong together.
pub fn is_settled(tree: &Tree, one: &Repository) -> bool {
    let (Some(git), Some(known)) = (one.git, &one.known) else {
        return true;
    };
    let mut listed: BTreeMap<String, Seen> = BTreeMap::new();
    for part in tree.children(git) {
        if matches!(
            tree.name(*part),
            "objects" | "modules" | "worktrees" | "lfs" | "hooks"
        ) {
            continue;
        }
        for id in std::iter::once(*part).chain(tree.all_in(*part)) {
            let path = tree.path_in(id, git);
            if tree[id].kind == Kind::File
                // The other lists do not have them, and they are a reason by themselves.
                && !tree[id].has(mark::NO_TEXT)
                && in_git(&path, false) == Some(Stage::Names)
            {
                listed.insert(path, tree[id].seen());
            }
        }
    }
    known.before == known.after && known.before == listed
}

/// What is different at the second look.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Again {
    /// New, or another one than was sent, in the order in which they are read.
    pub anew: Vec<String>,
    pub gone: BTreeSet<String>,
    /// A pack that was sent is gone from these `.git`: git has packed it anew.
    pub repacked: BTreeSet<String>,
}

impl Again {
    #[cfg(test)]
    pub fn is_nothing(&self) -> bool {
        self.anew.is_empty() && self.gone.is_empty()
    }
}

/// How a file was when it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Was {
    /// None: it was another one than the list had said, so nobody knows which.
    pub seen: Option<Seen>,
    pub size: u64,
    pub run: bool,
    pub private: bool,
}

pub fn compare(sent: &BTreeMap<String, Was>, now: &Chosen) -> Again {
    let mut found = Again::default();
    let mut rest: BTreeSet<&str> = sent.keys().map(String::as_str).collect();
    for file in &now.files {
        rest.remove(file.path.as_str());
        let is_same = sent.get(&file.path).is_some_and(|was| {
            was.seen == Some(file.seen) && (was.run, was.private) == (file.run, file.private)
        });
        if !is_same {
            found.anew.push(file.path.clone());
        }
    }
    for path in rest {
        if let Some((git, _)) = path.rsplit_once("/objects/pack/") {
            found.repacked.insert(git.to_string());
        }
        found.gone.insert(path.to_string());
    }
    found
}

/// `packed-refs` without the refs that may not come: with one `refs/replace/…` the
/// system lets the whole history go. The line behind one that begins with `^`
/// belongs to it.
pub fn packed_refs(text: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(text.len());
    let mut is_left = false;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        is_left = match line.first() {
            Some(b'#') => false,
            Some(b'^') => is_left,
            _ => {
                let end = line.len() - usize::from(line.ends_with(b"\n"));
                let name = line[..end].splitn(2, |byte| *byte == b' ').nth(1);
                !name
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .is_some_and(|name| name.starts_with("refs/") && in_git(name, false).is_some())
            }
        };
        if !is_left {
            kept.extend_from_slice(line);
        }
    }
    kept
}
