//! What becomes of each thing in the folders: it comes, somebody has to tick it
//! first, or it stays.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::names::{
    in_git, is_like_git, is_link, is_loose, is_part, is_target, is_top, Stage, MOST_INSIDE,
};
use super::repositories::Repository;
use super::search::{named, Named};
use super::tree::{mark, Id, Kind, Tree, ROOT};
use crate::move_to_web::keys;
use crate::move_to_web::rules::MOST_FILE;

/// Folders that a program makes again. `dist`, `build` and `vendor` are often
/// somebody's work.
const REMADE: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".gradle",
    ".next",
    ".tox",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// It can be made again in the system.
    Remade,
    /// Git ignores it.
    Ignored,
    /// Its name is one of keys.
    Key,
    /// There is a key in it, or nobody can say that there is none.
    HasKey,
    /// Only a word in the name of a program says it, and nothing was found in all of it.
    Doubtful,
    /// The system would not take its name, or its path is too long.
    Name,
    /// There is a token in its name.
    TokenInName,
    /// A link that leads out of its folder, or to a `.git`.
    Link,
    /// A pipe, a socket or a device.
    Special,
    Unreadable,
    TooLarge,
    /// A `.git` that is none of a repository that could come.
    NotARepository,
    /// With it, `/workspace` itself could become a repository.
    MakesRepository,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// A folder has none of its own: git knows none, and none comes empty.
    Folder,
    Comes,
    /// It can be ticked with the folder or file of this number ([`Sorted::lines`]).
    Off(Line),
    /// It needs a tick of its own.
    Key(Why),
    Stays(Why),
    /// Of the repository with this number, and it comes with its history.
    Git(usize, Stage),
    /// The same, and it never comes.
    LeftInGit(usize),
}

/// What is ticked in one go.
pub type Line = Id;

#[derive(Debug, Default)]
pub struct Sorted {
    pub fates: Vec<Fate>,
    /// The repository that each thing belongs to, by the place where it is.
    pub of: Vec<Option<u32>>,
    pub lines: HashMap<Line, Why>,
    /// By repository: git ignores its folder, or it is in one that stays.
    pub is_off: Vec<bool>,
    /// By repository: the line that its `.git` comes with.
    pub line_of: Vec<Option<Line>>,
}

impl Sorted {
    pub fn repository(&self, id: Id) -> Option<usize> {
        self.of[id as usize].map(|number| number as usize)
    }
}

/// What a folder says about everything in it.
#[derive(Clone, Copy)]
struct Above {
    repository: Option<u32>,
    /// It is off with this line.
    off: Option<(Line, Why)>,
    /// Somebody has ticked it, or a folder above.
    is_ticked: bool,
    /// In something ticked that can be made again: what else can be is a part of it.
    is_remade: bool,
    /// In a repository that is in something off, or in one that has a line of its own.
    is_inner: bool,
    /// In the `.git` of this one.
    git: Option<u32>,
    stays: Option<Why>,
    /// Git was asked, so what it does not name is ignored.
    is_known: bool,
}

/// Ticks are lines and keys, by what they are in the tree.
pub fn sort(tree: &Tree, all: &[Repository], ticks: &HashSet<Id>) -> Sorted {
    let places: HashMap<Id, u32> = all
        .iter()
        .zip(0..)
        .map(|(one, at)| (one.place, at))
        .collect();
    let gits: HashMap<Id, u32> = all
        .iter()
        .zip(0..)
        .filter_map(|(one, at)| Some((one.git?, at)))
        .collect();
    let mut found = Sorted {
        fates: vec![Fate::Folder; tree.count()],
        of: vec![None; tree.count()],
        lines: HashMap::new(),
        is_off: vec![false; all.len()],
        line_of: vec![None; all.len()],
    };
    let mut above = vec![
        Above {
            repository: None,
            off: None,
            is_ticked: false,
            is_remade: false,
            is_inner: false,
            git: None,
            stays: None,
            is_known: false,
        };
        tree.count()
    ];
    // The line of these is only known when everything was looked at.
    let mut ignored: Vec<Id> = Vec::new();
    // A folder comes before what is in it.
    for id in tree.ids() {
        let node = &tree[id];
        let mut here = above[node.above as usize];
        here.is_ticked |= ticks.contains(&id);
        found.of[id as usize] = here.repository;
        if let Some(git) = here.git {
            let git = gits.get(&id).copied().unwrap_or(git);
            let one = &all[git as usize];
            let path = one
                .git
                .map(|folder| tree.path_in(id, folder))
                .unwrap_or_default();
            let stage = in_git(&path, one.is_worktree()).filter(|_| {
                node.kind == Kind::File
                    && !node.has(mark::UNREADABLE | mark::NO_TEXT)
                    && node.size <= MOST_FILE
                    && !one.logs.contains(&id)
                    && node.length as usize <= MOST_INSIDE
            });
            found.fates[id as usize] = match (node.kind, stage) {
                (Kind::Folder, _) => Fate::Folder,
                (_, Some(stage)) => Fate::Git(git as usize, stage),
                (_, None) => Fate::LeftInGit(git as usize),
            };
            here.git = Some(git);
            above[id as usize] = here;
            continue;
        }
        let name = tree.name(id);
        if name == ".git" && node.above != ROOT && here.stays.is_none() {
            match gits.get(&id) {
                Some(git) => {
                    here.git = Some(*git);
                    above[id as usize] = here;
                    continue;
                }
                // It only says where the other one is. The program writes it anew.
                None if places.contains_key(&node.above) && node.kind == Kind::File => {
                    let of = places[&node.above];
                    found.fates[id as usize] = Fate::LeftInGit(of as usize);
                    continue;
                }
                None => {}
            }
        }
        here.stays = here.stays.or_else(|| why_not(tree, id));
        if node.kind == Kind::Folder {
            if let Some(number) = places.get(&id) {
                // Git names it if it does not ignore it.
                let is_ignored = here.is_known && !node.has(mark::TRACKED | mark::NEW);
                if is_ignored && here.off.is_none() && !here.is_ticked {
                    here.off = Some((id, Why::Ignored));
                }
                // One in `node_modules` or `.venv` can have somebody's work in it. So it is no
                // part of the line of that, and only comes with a tick of its own.
                let is_in_remade = matches!(here.off, Some((_, Why::Remade))) || here.is_remade;
                if is_in_remade && !here.is_inner {
                    here.is_ticked = ticks.contains(&id);
                    here.is_remade = here.is_ticked;
                    here.off = (!here.is_ticked).then_some((id, Why::Remade));
                    here.is_inner = true;
                }
                here.is_inner |= here.off.is_some();
                found.line_of[*number as usize] = here.off.map(|(line, _)| line);
                here.repository = Some(*number);
                found.of[id as usize] = here.repository;
                here.is_known = all[*number as usize].known.is_some();
                found.is_off[*number as usize] = here.off.is_some() || here.stays.is_some();
            } else if node.has(mark::TRACKED) {
                // A submodule without its repository. Git does not look into it.
                here.repository = None;
                here.is_known = false;
            }
            let is_in_one = here.is_remade || matches!(here.off, Some((_, Why::Remade)));
            if REMADE.contains(&name) && !is_in_one {
                here.is_ticked = ticks.contains(&id);
                here.is_remade = here.is_ticked;
                here.off = (!here.is_ticked).then_some((id, Why::Remade));
            }
            above[id as usize] = here;
            if let Some(why) = here.stays {
                found.fates[id as usize] = Fate::Stays(why);
            }
            continue;
        }
        found.fates[id as usize] = match here.stays {
            Some(why) => Fate::Stays(why),
            None => {
                let is_ours = node.has(mark::TRACKED);
                // What its own index says of an inner one says nothing about the folder around it.
                let is_off_whole = here.is_inner || matches!(here.off, Some((_, Why::Ignored)));
                match here.off {
                    _ if here.is_ticked => Fate::Comes,
                    // What is in the index is no folder that somebody can make again.
                    Some(_) if is_ours && !is_off_whole => Fate::Comes,
                    Some((line, why)) => {
                        found.lines.insert(line, why);
                        Fate::Off(line)
                    }
                    None if !here.is_known || node.has(mark::TRACKED | mark::NEW) => Fate::Comes,
                    None => {
                        ignored.push(id);
                        Fate::Off(id)
                    }
                }
            }
        };
    }
    lines_of(tree, &mut found, &ignored);
    find_keys(tree, &mut found, ticks);
    found
}

/// Why something can never come, whatever somebody ticks.
fn why_not(tree: &Tree, id: Id) -> Option<Why> {
    let (node, name) = (&tree[id], tree.name(id));
    let is_loose_one = node.above == ROOT && node.kind != Kind::Folder;
    if name == ".git" {
        return Some(Why::NotARepository);
    }
    if node.has(mark::NO_TEXT) || !is_part(name) || is_like_git(name) {
        return Some(Why::Name);
    }
    if keys::in_text(name.as_bytes()) {
        return Some(Why::TokenInName);
    }
    if node.above == ROOT && !is_top(name) {
        return Some(Why::Name);
    }
    if is_loose_one && node.kind == Kind::File && !is_loose(name) {
        return Some(Why::MakesRepository);
    }
    if node.has(mark::UNREADABLE) {
        return Some(Why::Unreadable);
    }
    if node.has(mark::TOO_DEEP) {
        return Some(Why::Name);
    }
    match node.kind {
        Kind::Folder => None,
        Kind::Other => Some(Why::Special),
        _ if node.length as usize > MOST_INSIDE => Some(Why::Name),
        // Absolute ones are looked at when it is known what comes.
        Kind::Link if is_loose_one || !is_link(&tree.path(id)) => Some(Why::Link),
        Kind::Link => {
            let to = tree.target(id).trim_start_matches('/');
            (!is_target(to) && !to.is_empty()).then_some(Why::Link)
        }
        Kind::File => (node.size > MOST_FILE).then_some(Why::TooLarge),
    }
}

/// Where a whole folder is ignored, that is one line.
fn lines_of(tree: &Tree, found: &mut Sorted, ignored: &[Id]) {
    if ignored.is_empty() {
        return;
    }
    // Folders in which something is not.
    let mut is_mixed = vec![false; tree.count()];
    for id in tree.ids() {
        let is_other = match found.fates[id as usize] {
            Fate::Comes => true,
            // The folder of a repository, or something in its `.git`.
            Fate::Git(..) | Fate::LeftInGit(_) => true,
            _ => false,
        };
        if is_other {
            for one in tree.up(tree[id].above) {
                if std::mem::replace(&mut is_mixed[one as usize], true) {
                    break;
                }
            }
        }
    }
    for id in ignored {
        let line = tree
            .up(tree[*id].above)
            .take_while(|one| !is_mixed[*one as usize] && tree[*one].above != ROOT)
            .last()
            .unwrap_or(*id);
        found.fates[*id as usize] = Fate::Off(line);
        found.lines.insert(line, Why::Ignored);
    }
}

/// What looks like a key needs a tick of its own, also if git tracks it. In
/// folders that can be made again nobody looks, unless they are ticked.
fn find_keys(tree: &Tree, found: &mut Sorted, ticks: &HashSet<Id>) {
    for id in tree.ids() {
        let is_asked = match found.fates[id as usize] {
            Fate::Comes => true,
            Fate::Off(line) => found.lines.get(&line) == Some(&Why::Ignored),
            _ => false,
        };
        if !is_asked || tree[id].kind != Kind::File || ticks.contains(&id) {
            continue;
        }
        if let Some(why) = key(tree, id) {
            found.fates[id as usize] = Fate::Key(why);
        }
    }
}

pub fn key(tree: &Tree, id: Id) -> Option<Why> {
    match name_of(tree, id) {
        Named::Key | Named::IsToken => Some(Why::Key),
        _ if tree[id].has(mark::HAS_KEY) => Some(Why::HasKey),
        Named::AboutKeys => Some(Why::Doubtful),
        _ => None,
    }
}

/// What the name says, without that of the folder of the project. What git does not track is
/// no part of a program.
pub fn name_of(tree: &Tree, id: Id) -> Named {
    let path = tree.path(id);
    let parts: Vec<&str> = path.split('/').collect();
    match named(&parts[usize::from(parts.len() > 1)..]) {
        Named::AboutKeys if !tree[id].has(mark::TRACKED) => Named::Key,
        named => named,
    }
}

/// What has to be searched before this can be said: everything that comes, what may only
/// be doubtful, and what git ignores. The second is what its name says.
pub fn to_search(tree: &Tree, found: &Sorted) -> Vec<(Id, Named)> {
    let is_asked = |id: &Id| {
        tree[*id].kind == Kind::File
            && !tree[*id].has(mark::SEARCHED)
            && match found.fates[*id as usize] {
                Fate::Comes | Fate::Key(Why::Doubtful) => true,
                Fate::Off(line) => found.lines.get(&line) == Some(&Why::Ignored),
                _ => false,
            }
    };
    // Those that come first: there is a limit for all.
    let mut those: Vec<Id> = tree.ids().filter(is_asked).collect();
    those.sort_by_key(|id| found.fates[*id as usize] != Fate::Comes);
    those
        .into_iter()
        .map(|id| (id, name_of(tree, id)))
        .collect()
}

/// Folders in which the rights say nothing, as on a disk of Windows: there
/// everything can be run, a picture too.
pub fn without_rights(tree: &Tree) -> HashSet<Id> {
    const NEVER_RUN: &[&str] = &[
        ".json", ".yml", ".yaml", ".toml", ".txt", ".md", ".png", ".jpg", ".svg", ".lock", ".csv",
    ];
    let mut says_something: HashSet<Id> = HashSet::new();
    let mut runs_all: HashSet<Id> = HashSet::new();
    let mut top = ROOT;
    for id in tree.ids() {
        if tree[id].above == ROOT {
            top = id;
        }
        if tree[id].kind != Kind::File {
            continue;
        }
        let name = tree.name(id).to_lowercase();
        if tree[id].mode & 0o111 == 0 {
            says_something.insert(top);
        } else if NEVER_RUN.iter().any(|end| name.ends_with(end)) {
            runs_all.insert(top);
        }
    }
    runs_all.retain(|top| !says_something.contains(top));
    runs_all
}
