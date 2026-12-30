//! Whether a history may go without a yes.
//!
//! **Asking is the default.** [`weigh`] is the only place that decides it. A history is only
//! clean if each single point was found out, and found to be good, for the repository and all
//! its worktrees. Whatever is unknown, was left out, was over a limit or went wrong is a
//! reason to ask, and nobody has to think of it: a point counts as open until something says
//! that it is settled.
//!
//! What this can never say: in older versions only the names of files were looked at, and in
//! what nothing points to, such as a dropped stash, not even those. That is said with each
//! history (`shown.rs`, `is_only_by_names`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::ask::{self, Known};
use super::repositories::{Belongs, Obstacle, Repository};
use super::sort::{self, Why};
use super::tree::{mark, Id, Kind, Tree};
use crate::move_to_web::keys;

/// Reasons that are kept for one history.
pub const MOST_REASONS: usize = 1_000;

/// What is not known of a history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Open {
    /// Git could not be asked or did not answer everything, or something in its `.git` cannot
    /// be read.
    Git,
    /// The search through the names in all commits did not come to its end.
    Names,
    /// Not every name in the index was read.
    Index,
    /// Git was told to hide commits (`info/grafts`, `shallow`), or something points to a thing
    /// that is no commit, in which nobody looks for names.
    Hidden,
    /// The index of one of its worktrees was not read: its folder is outside of the project or
    /// gone, or git could not be asked there.
    Worktree,
    /// Files that git has are too large or cannot be read, or nobody has looked into them yet.
    Files,
    /// Files that git has are not there any more, so nobody can look into them.
    Gone,
}

/// All that is held against one history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Against {
    /// Names of keys, then files with one in them, then what is doubtful, each below the
    /// folder of its repository.
    pub keys: BTreeSet<(Why, String)>,
    /// More than are kept.
    pub more: u64,
    pub open: BTreeSet<Open>,
}

/// What was held against a history when somebody chose, and saw it. Empty: it was clean.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    /// Each with the reason that was shown with it.
    pub names: BTreeMap<String, Why>,
    pub more: u64,
    pub open: BTreeSet<Open>,
}

impl Against {
    pub fn shown(&self) -> Shown {
        Shown {
            names: self
                .keys
                .iter()
                .map(|(why, name)| (name.clone(), *why))
                .collect(),
            more: self.more,
            open: self.open.clone(),
        }
    }

    /// Whether what was agreed to then still covers all of it. A yes to a name in which nothing
    /// was found is none to a key that is found in it now: the worst reason is the least. **A file that is deleted
    /// meanwhile is no reason to ask anew**: that is work as usual, and whatever was in it when
    /// somebody chose was looked at or agreed to. What it got after that is only in an older
    /// version, of which nobody ever sees more than the names.
    pub fn is_within(&self, before: &Shown) -> bool {
        let is_agreed = |open: &Open| *open == Open::Gone || before.open.contains(open);
        self.more <= before.more
            && self
                .keys
                .iter()
                .all(|(why, name)| before.names.get(name).is_some_and(|then| then <= why))
            && self.open.iter().all(is_agreed)
    }

    pub fn is_clean(&self) -> bool {
        self.keys.is_empty() && self.more == 0 && self.open.is_empty()
    }

    fn add(&mut self, why: Why, path: String) {
        // The first of these is the one to tell.
        for other in [Why::Key, Why::HasKey, Why::Doubtful] {
            let other = (other, path.clone());
            if other.0 < why && self.keys.contains(&other) {
                return;
            }
            if other.0 > why {
                self.keys.remove(&other);
            }
        }
        self.keys.insert((why, path));
        if self.keys.len() > MOST_REASONS {
            self.keys.pop_last();
            self.more += 1;
        }
    }

    fn add_all(&mut self, other: Against) {
        self.more += other.more;
        self.open.extend(other.open);
        for (why, path) in other.keys {
            self.add(why, path);
        }
    }
}

/// What is held against each. That of a worktree is with its main repository, which has its
/// objects, and here it is empty: nobody is asked about it by itself.
pub fn weigh(tree: &Tree, all: &[Repository]) -> Vec<Against> {
    let mut found: Vec<Against> = all
        .iter()
        .map(|one| Against {
            open: open(tree, all, one),
            ..Against::default()
        })
        .collect();
    for (one, found) in all.iter().zip(&mut found) {
        if let Some(known) = &one.known {
            found.more += known.names.more;
            for (why, path) in &known.names.keys {
                found.add(*why, path.clone());
            }
        }
    }
    look_at_files(tree, all, &mut found);
    for (number, one) in all.iter().enumerate() {
        if let Belongs::Worktree(of, _) = one.belongs {
            let of_worktree = std::mem::take(&mut found[number]);
            found[of].add_all(of_worktree);
        }
    }
    found
}

/// Each point that is not settled, but for the files that are there.
fn open(tree: &Tree, all: &[Repository], one: &Repository) -> BTreeSet<Open> {
    let is = |settled: fn(&Known) -> bool| one.known.as_ref().is_some_and(settled);
    let mut settled = vec![
        (Open::Git, is(|_| true)),
        (Open::Git, !one.obstacles.contains(&Obstacle::Unreadable)),
        (Open::Index, is(|known| known.names.has_index)),
        (Open::Files, is(|known| known.not_seen == 0)),
        (Open::Gone, is(|known| known.not_there == 0)),
    ];
    // All else is a matter of the main repository.
    if !one.is_worktree() {
        settled.extend([
            (Open::Names, is(|known| known.names.has_history)),
            (Open::Hidden, is(|known| known.points_to_commits)),
            (Open::Hidden, is(|known| !known.has_unread_refs)),
            (Open::Hidden, hides_nothing(tree, one)),
            (Open::Worktree, has_all_worktrees(tree, all, one)),
        ]);
    }
    let open = settled.into_iter().filter(|(_, is_settled)| !is_settled);
    open.map(|(open, _)| open).collect()
}

/// None of the files is there that make git leave commits out.
fn hides_nothing(tree: &Tree, one: &Repository) -> bool {
    let Some(git) = one.git else { return false };
    let is_listed = |id: Id| tree[id].kind == Kind::Folder && !tree[id].has(mark::UNREADABLE);
    let is_empty = |id: Id| tree[id].kind == Kind::File && tree[id].size == 0;
    is_listed(git)
        && tree.child(git, "info").is_none_or(is_listed)
        && ["info/grafts", "shallow"]
            .iter()
            .all(|path| tree.find(git, path).is_none_or(is_empty))
        && !has_own_refs(tree, git)
}

/// A worktree can have refs of its own, of which git tells nobody else.
fn has_own_refs(tree: &Tree, git: Id) -> bool {
    let worktrees = tree.child(git, "worktrees").into_iter();
    let mut refs = worktrees
        .flat_map(|id| tree.children(id))
        .filter_map(|id| tree.child(*id, "refs"));
    refs.any(|refs| {
        ask::could_be_ref(tree, refs) || tree.all_in(refs).any(|id| ask::could_be_ref(tree, id))
    })
}

/// Git was asked in each, or there is nothing that could be staged.
fn has_all_worktrees(tree: &Tree, all: &[Repository], one: &Repository) -> bool {
    let Some(git) = one.git else { return false };
    let Some(worktrees) = tree.child(git, "worktrees") else {
        return true;
    };
    let is_listed = |id: Id| tree[id].kind == Kind::Folder && !tree[id].has(mark::UNREADABLE);
    let asked: BTreeSet<Id> = all
        .iter()
        .filter(|one| one.known.is_some())
        .filter_map(|one| one.git)
        .collect();
    is_listed(worktrees)
        && tree
            .children(worktrees)
            .iter()
            .all(|id| asked.contains(id) || is_listed(*id) && tree.child(*id, "index").is_none())
}

/// A key in a file that git has is most often in its objects too, also if the file itself
/// stays. So each of them has to be looked at.
fn look_at_files(tree: &Tree, all: &[Repository], found: &mut [Against]) {
    let places: HashMap<Id, usize> = all
        .iter()
        .enumerate()
        .map(|(number, one)| (one.place, number))
        .collect();
    for id in tree.ids() {
        let node = &tree[id];
        if !node.has(mark::TRACKED) || node.kind == Kind::Folder {
            continue;
        }
        let number = tree.up(id).find_map(|above| places.get(&above).copied());
        let Some(number) = number else { continue };
        let found = &mut found[number];
        let path = || tree.path_in(id, all[number].place);
        if node.kind == Kind::Link {
            if keys::in_text(tree.target(id).as_bytes()) {
                found.add(Why::HasKey, keys::blanked_path(&path()));
            }
            continue;
        }
        match sort::key(tree, id).filter(|_| node.kind == Kind::File) {
            // All names in the index were looked at, but not the folders above the repository.
            Some(why) if why == Why::HasKey || ask::by_name(&path()).is_none() => {
                found.add(why, keys::blanked_path(&path()));
            }
            Some(_) => {}
            None if is_looked_at(tree, id) => {}
            None => {
                found.open.insert(Open::Files);
            }
        }
    }
}

/// Somebody has read all of it, and it is a text without a key, or it is none, such as a
/// picture.
fn is_looked_at(tree: &Tree, id: Id) -> bool {
    let node = &tree[id];
    node.kind == Kind::File
        && node.has(mark::SEARCHED)
        && (!node.has(mark::NOT_SEARCHED) || node.has(mark::NO_WORDS))
}
