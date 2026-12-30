//! What there was when somebody chose, for the looks that come later. **A no holds for the path
//! and for all below it as long as the copy goes on, whatever git says by then**: a branch without
//! that `.gitignore`, a `.git` that is gone or that git cannot read, or a `git add -f` make
//! nothing come at that path that was shown as staying. And where git does not answer any more,
//! nothing new comes, since nobody can say whether it is ignored.
//!
//! It does not hold for the same thing under another name: `mv dumps dumps-old` makes a new
//! folder, which comes like all that is new and that git does not ignore.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::choose::{Choice, Chosen};
use super::later::Told;
use super::sort::Fate;
use super::tree::{mark, Id, Kind, ROOT};
use super::Folders;
use crate::move_to_web::copying::StayedWhy;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    /// Each file and link that came, and the folders that these are in: the beginning of the
    /// SHA-256 of each, since there can be some hundred thousand.
    came: BTreeSet<u64>,
    /// Those of them that nobody could search for keys, which was said then.
    unsearched: BTreeSet<u64>,
    /// Repositories of which git said what it ignores.
    asked: BTreeSet<String>,
    /// The chosen folders, and the repositories in them.
    places: BTreeMap<String, Identity>,
}

/// Which folder it is, besides its name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    /// The disk, and the number on it. A folder that was made anew, such as a new clone, has
    /// another one, and on some disks each has one after a restart.
    folder: (u64, u64),
    /// Commits without one before them. None if git did not say it.
    first: BTreeSet<String>,
}

fn mark_of(path: &str, is_folder: bool) -> u64 {
    let kind: &[u8] = if is_folder { b"d" } else { b"f" };
    let sum = Sha256::new().chain_update(kind).chain_update(path);
    let sum = sum.finalize();
    sum.iter()
        .take(8)
        .fold(0, |all, byte| all << 8 | u64::from(*byte))
}

/// The path, and each folder that it is in, from the top.
fn on_the_way(path: &str) -> impl Iterator<Item = &str> {
    let ends = path.match_indices('/').map(|(at, _)| at);
    ends.chain([path.len()]).map(|end| &path[..end])
}

impl Before {
    pub fn came(&self, path: &str) -> bool {
        self.came.contains(&mark_of(path, false))
    }

    pub fn was_unsearched(&self, path: &str) -> bool {
        self.unsearched.contains(&mark_of(path, false))
    }

    pub fn was_folder(&self, path: &str) -> bool {
        self.came.contains(&mark_of(path, true))
    }
}

impl Folders {
    pub(super) fn before(&self, chosen: &Chosen, choice: &Choice) -> Before {
        let mut before = Before::default();
        let files = chosen.files.iter().map(|file| &file.path);
        for path in files.chain(chosen.links.keys()) {
            if path.contains("/.git/") {
                continue;
            }
            before.came.insert(mark_of(path, false));
            for (at, _) in path.rmatch_indices('/') {
                if !before.came.insert(mark_of(&path[..at], true)) {
                    break;
                }
            }
        }
        let unsearched = chosen.files.iter();
        let unsearched = unsearched.filter(|file| self.tree[file.id].has(mark::NOT_SEARCHED));
        before.unsearched = unsearched.map(|file| mark_of(&file.path, false)).collect();
        for (path, identity) in self.identities(choice) {
            before.places.insert(path, identity);
        }
        for one in &self.repositories {
            let is_chosen = choice
                .folders
                .contains(self.tree.name(self.tree.top(one.place)));
            if is_chosen && one.known.is_some() {
                before.asked.insert(self.tree.path(one.place));
            }
        }
        before
    }

    fn identities(&self, choice: &Choice) -> BTreeMap<String, Identity> {
        let mut found = BTreeMap::new();
        let tops = choice.folders.iter();
        for id in tops.filter_map(|name| self.tree.find(ROOT, name)) {
            let folder = self.tree[id].seen().file;
            let first = BTreeSet::new();
            found.insert(self.tree.path(id), Identity { folder, first });
        }
        for one in &self.repositories {
            if choice
                .folders
                .contains(self.tree.name(self.tree.top(one.place)))
            {
                let first = one.known.as_ref().map(|known| known.first.clone());
                let folder = self.tree[one.place].seen().file;
                let first = first.unwrap_or_default();
                found.insert(self.tree.path(one.place), Identity { folder, first });
            }
        }
        found
    }

    /// Those that have only the name of what was chosen: their commits have nothing to do with
    /// those of before, also if somebody emptied the folder and made another repository in it.
    /// Where the commits say nothing it has to be a folder that was made since, in which nothing
    /// is there of all that was.
    pub(super) fn others(&self, told: &Told, choice: &Choice) -> Vec<Id> {
        let mut found = Vec::new();
        for (path, now) in self.identities(choice) {
            let Some(before) = told.before.places.get(&path) else {
                continue;
            };
            let Some(id) = self.tree.find(ROOT, &path) else {
                continue;
            };
            if self.is_unlisted_in(id) {
                continue;
            }
            let is_other = if before.first.is_empty() || now.first.is_empty() {
                let mut all = self.tree.all_in(id);
                now.folder != before.folder
                    && told.before.was_folder(&path)
                    && !all.any(|id| {
                        self.tree[id].kind != Kind::Folder && told.before.came(&self.tree.path(id))
                    })
            } else {
                before.first.is_disjoint(&now.first)
            };
            if is_other {
                found.push(id);
            }
        }
        found
    }

    /// Something in this folder could not be looked through.
    pub(super) fn is_unlisted_in(&self, folder: Id) -> bool {
        let mut all = std::iter::once(folder).chain(self.tree.all_in(folder));
        all.any(|id| self.tree[id].has(mark::INCOMPLETE))
    }

    /// Keeps back what would come now though it was shown as staying, and what is new where git
    /// does not say any more what it ignores. Each is named by the folder or file that it is
    /// about.
    pub(super) fn keep_back(
        &mut self,
        told: &Told,
        choice: &Choice,
    ) -> BTreeMap<String, StayedWhy> {
        let before = &told.before;
        let tree = &self.tree;
        // Whether git says of each repository what it ignores.
        let places = self.repositories.iter();
        let places = places.map(|one| (tree.path(one.place), one.known.is_some()));
        let places: HashMap<String, bool> = places.collect();
        // `is_place`: it is the folder of a repository, of which its own git says nothing.
        let why = |path: &str, is_place: bool| -> Option<(String, StayedWhy)> {
            if let Some(no) = on_the_way(path).find(|one| told.out.contains(*one)) {
                return Some((no.to_string(), StayedWhy::NotChosen));
            }
            let is_around = |one: &&str| !is_place || *one != path;
            let around = || on_the_way(path).filter(is_around);
            let asked = around().filter(|one| before.asked.contains(*one)).last()?;
            let now = around().filter(|one| places.contains_key(*one)).last();
            if now.is_some_and(|now| places[now] && now.len() >= asked.len()) {
                return None;
            }
            let new = on_the_way(path).find(|one| !before.was_folder(one));
            Some((new.unwrap_or(path).to_string(), StayedWhy::Off))
        };
        let mut found = BTreeMap::new();
        let mut kept: HashSet<Id> = HashSet::new();
        for (number, one) in self.repositories.iter().enumerate() {
            let Some(git) = one.git else { continue };
            let path = tree.path(one.place);
            let is_chosen = choice.folders.contains(tree.name(tree.top(one.place)));
            let was_told =
                told.histories.contains_key(&path) || told.without_history.contains(&path);
            if !is_chosen || was_told || self.sorted.is_off[number] {
                continue;
            }
            // Its own git says nothing of whether its folder is ignored.
            if let Some((path, why)) = why(&path, true) {
                kept.insert(git);
                found.insert(path, why);
            }
        }
        let mut is_wanted = false;
        for id in tree.ids() {
            if tree[id].above == ROOT {
                is_wanted = choice.folders.contains(tree.name(id));
            }
            if !is_wanted || self.fate(id) != Fate::Comes || self.withheld.contains(&id) {
                continue;
            }
            let path = tree.path(id);
            // `choose_again` looks at these when it is known where they lead.
            let is_left_link = tree[id].kind == Kind::Link && told.out.contains(&path);
            if before.came(&path) || is_left_link {
                continue;
            }
            if let Some((path, why)) = why(&path, false) {
                kept.insert(id);
                found.insert(path, why);
            }
        }
        self.withheld.extend(kept);
        found
    }

    /// Lines that are off now, and have something in them that came when somebody chose.
    pub(super) fn off_now(&self, told: &Told, choice: &Choice) -> BTreeSet<String> {
        let tree = &self.tree;
        let mut found: HashMap<Id, bool> = HashMap::new();
        for id in tree.ids() {
            let Fate::Off(line) = self.fate(id) else {
                continue;
            };
            let is_chosen = || choice.folders.contains(tree.name(tree.top(id)));
            if found.get(&line) != Some(&true) && is_chosen() {
                let has_come = told.before.came(&tree.path(id));
                *found.entry(line).or_default() |= has_come;
            }
        }
        let found = found.into_iter().filter(|(_, has_come)| *has_come);
        found.map(|(line, _)| tree.path(line)).collect()
    }
}
