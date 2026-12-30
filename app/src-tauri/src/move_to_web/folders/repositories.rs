//! Which repositories there are, how they belong to each other, and which of
//! them cannot come with their history.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::ask::Known;
use super::budget::Budget;
use super::names::{in_git, is_ref, is_sum, MOST_INSIDE};
use super::search;
use super::tree::{mark, Id, Kind, Tree, ROOT};
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::Inside;
use crate::move_to_web::rules::MOST_FILE;

/// Those behind it are folders like others, and their `.git` stays.
pub const MOST: usize = 1_000;
/// Of a file that only says where something is.
const MOST_TIE: u64 = 4 << 10;
const MOST_TIES: usize = 5 * MOST;
/// Of an index that may be one of two files.
const MOST_INDEX: u64 = 16 << 20;

/// Why only the files of a repository can come, and not its history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Obstacle {
    /// A merge, rebase, cherry-pick, revert or bisect. Finish it first, or end it.
    UnderWay,
    /// Its objects are in another repository.
    Borrowed,
    /// Its objects are fetched when they are needed.
    Partial,
    /// Its branches are in another form than files.
    Form,
    /// Its `.git` is outside of the project, or not where git puts it.
    Elsewhere,
    /// A worktree of a submodule.
    OfSubmodule,
    /// The repository that it belongs to comes without its history, or not at all.
    MainStays,
    /// The folders would need each other in a circle.
    Circle,
    /// Something in its `.git` is a link.
    Link,
    /// There is a path in its index that git would never have written there.
    Index,
    /// The name of its branch does not fit.
    Branch,
    /// There is an address with a password in the log of the stashes.
    StashLog,
    /// Something in its `.git` may not be read.
    Unreadable,
    /// Git is not there, or cannot read it, or needed too long.
    Git,
    /// Somebody is working in there right now.
    Busy,
    /// Its index is in two files. Git renews the time of one of them each time that it reads
    /// it, and nothing here may change something there, so git was not asked. `git update-index
    /// --no-split-index` puts it into one.
    SplitIndex,
    /// The name of a branch or a tag is no text (UTF-8).
    RefNotText,
    /// Something that it needs is larger than one file of a copy can be, such as a pack.
    TooLarge,
    /// The path of something that it needs is longer than the system takes.
    LongPath,
    /// It is in a folder that is off, such as an ignored one, and comes if its line is ticked.
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Belongs {
    /// It has a folder `.git`.
    Own,
    /// To the one of this number. The name is that below `modules/`.
    Module(usize, String),
    Worktree(usize, String),
}

#[derive(Debug)]
pub struct Repository {
    /// Its folder.
    pub place: Id,
    /// Where its `HEAD` is, if that is in the project.
    pub git: Option<Id>,
    pub belongs: Belongs,
    /// The one in whose folder it is.
    pub inside: Option<usize>,
    pub obstacles: BTreeSet<Obstacle>,
    /// What git says of it. None if it could not be asked.
    pub known: Option<Known>,
    /// Logs with a password in them, which stay.
    pub logs: Vec<Id>,
    /// Nothing that git opens is a pipe, for which it would wait.
    pub can_ask: bool,
    /// Repositories of submodules that have no folder here, below `modules/`. They stay, with
    /// all that only they have.
    pub left_modules: Vec<Id>,
    /// Worktrees whose folder is elsewhere or gone. What is in their index stays.
    pub left_worktrees: Vec<Id>,
}

impl Repository {
    fn new(place: Id, git: Option<Id>, belongs: Belongs, obstacle: Option<Obstacle>) -> Self {
        Repository {
            place,
            git,
            belongs,
            inside: None,
            obstacles: obstacle.into_iter().collect(),
            known: None,
            logs: Vec::new(),
            can_ask: true,
            left_modules: Vec::new(),
            left_worktrees: Vec::new(),
        }
    }

    /// The same without what git says, for working out what can come.
    pub fn without_known(&self) -> Repository {
        Repository {
            place: self.place,
            git: self.git,
            belongs: self.belongs.clone(),
            inside: self.inside,
            obstacles: self.obstacles.clone(),
            known: None,
            logs: Vec::new(),
            can_ask: self.can_ask,
            left_modules: Vec::new(),
            left_worktrees: Vec::new(),
        }
    }

    /// Then `packed-refs` is written anew without them.
    pub fn has_left_refs(&self) -> bool {
        let known = self.known.as_ref();
        known.is_some_and(|known| !known.left_refs.is_empty())
    }

    pub fn is_worktree(&self) -> bool {
        matches!(self.belongs, Belongs::Worktree(..))
    }

    pub fn of(&self) -> Option<usize> {
        match self.belongs {
            Belongs::Own => None,
            Belongs::Module(of, _) | Belongs::Worktree(of, _) => Some(of),
        }
    }
}

/// The marks of something that goes on, in the `.git` of a repository.
const UNDER_WAY: &[&str] = &[
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "BISECT_START",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];

/// Git would take this folder for a repository, or a `.git`.
pub fn is_git(tree: &Tree, git: Id) -> bool {
    let kind = |name| tree.child(git, name).map(|id| tree[id].kind);
    let has = |name, wanted| kind(name) == Some(wanted) || kind(name) == Some(Kind::Link);
    has("HEAD", Kind::File) && has("objects", Kind::Folder) && has("refs", Kind::Folder)
}

/// Finds all of them, each after the one in whose folder it is.
pub async fn find(
    inside: &Inside,
    tree: &Tree,
    budget: &Budget,
) -> Result<Vec<Repository>, MoveError> {
    let root = inside.workspace();
    let mut dots: Vec<Id> = tree
        .ids()
        // In a `.git` nothing is a repository of ours.
        .filter(|id| tree.name(*id) == ".git" && tree[*id].above != ROOT)
        .filter(|id| {
            !tree
                .up(tree[*id].above)
                .any(|above| tree.name(above) == ".git")
        })
        .collect();
    // The outer one first, whatever stands before its `.git`.
    dots.sort_by_key(|id| tree[*id].above);
    let mut ties: Vec<Id> = Vec::new();
    for dot in &dots {
        match tree[*dot].kind {
            Kind::File => ties.push(*dot),
            Kind::Folder => {
                let worktrees = tree.child(*dot, "worktrees");
                for one in worktrees.map_or(&[][..], |id| tree.children(id)) {
                    ties.extend(
                        ["commondir", "gitdir"]
                            .iter()
                            .filter_map(|name| tree.child(*one, name)),
                    );
                }
            }
            _ => {}
        }
    }
    ties.retain(|id| tree[*id].kind == Kind::File && tree[*id].size <= MOST_TIE);
    ties.truncate(MOST_TIES);
    // What each may be, before any of them is kept.
    let mut lent = budget.lend();
    for _ in &ties {
        lent.keep(MOST_TIE as usize)?;
    }
    let texts = read_ties(inside, tree, ties).await?;

    let mut found: Vec<Repository> = Vec::new();
    // By their `.git`.
    let mut gits: HashMap<Id, usize> = HashMap::new();
    for dot in dots
        .iter()
        .copied()
        .filter(|dot| tree[*dot].kind == Kind::Folder)
    {
        if is_git(tree, dot) && found.len() < MOST {
            gits.insert(dot, found.len());
            // With this, git would look for everything elsewhere.
            let obstacle = tree.child(dot, "commondir").map(|_| Obstacle::Elsewhere);
            found.push(Repository::new(
                tree[dot].above,
                Some(dot),
                Belongs::Own,
                obstacle,
            ));
        }
    }
    // Submodules can be in each other, so those above come first. Of two folders
    // with the same `.git`, the one that it names itself.
    let mut tied: Vec<(usize, bool, Id, Option<Id>)> = Vec::new();
    for dot in dots
        .iter()
        .copied()
        .filter(|dot| tree[*dot].kind == Kind::File)
    {
        let place = tree[dot].above;
        let git = texts.get(&dot).and_then(|text| {
            let path = text
                .strip_prefix("gitdir: ")?
                .trim_end_matches(['\n', '\r']);
            tree.follow(place, path, &root)
        });
        let depth = git.map_or(0, |git| tree.up(git).count());
        let names_it = git.is_some_and(|git| {
            let back = tree.child(git, "gitdir").and_then(|id| texts.get(&id));
            let back = back.and_then(|text| tree.follow(git, text.trim_end_matches('\n'), &root));
            back == Some(dot)
                || tree.path(git).ends_with(&format!(
                    "/modules/{}",
                    tree.path_in(place, tree.top(place))
                ))
        });
        tied.push((depth, !names_it, dot, git));
    }
    tied.sort_unstable();
    for (_, _, dot, git) in tied {
        let place = tree[dot].above;
        let belongs = git.filter(|git| !gits.contains_key(git)).and_then(|git| {
            let above = tree.up(git).find(|id| gits.contains_key(id))?;
            let of = gits[&above];
            let path = tree.path_in(git, above);
            let (kind, name) = path.split_once('/')?;
            let main = &found[of];
            match kind {
                "worktrees" if is_ref(name) && !name.contains('/') => {
                    let common = tree.child(git, "commondir").and_then(|id| texts.get(&id));
                    let is_usual = common.is_some_and(|text| text.trim_end() == "../..");
                    let obstacle = if main.belongs != Belongs::Own {
                        Some(Obstacle::OfSubmodule)
                    } else {
                        (!is_usual).then_some(Obstacle::Elsewhere)
                    };
                    Some((git, Belongs::Worktree(of, name.to_string()), obstacle))
                }
                "modules" if is_ref(name) && is_git(tree, git) => {
                    let is_there = tree.is_in(place, main.place) && place != main.place;
                    let is_plain = main.of().is_none_or(|_| !main.is_worktree());
                    let is_usual = is_there && is_plain && tree.child(git, "commondir").is_none();
                    let obstacle = (!is_usual).then_some(Obstacle::Elsewhere);
                    Some((git, Belongs::Module(of, name.to_string()), obstacle))
                }
                _ => None,
            }
        });
        if found.len() >= MOST {
            break;
        }
        let elsewhere = Some(Obstacle::Elsewhere);
        found.push(match belongs {
            Some((git, belongs, obstacle)) => {
                gits.insert(git, found.len());
                Repository::new(place, Some(git), belongs, obstacle)
            }
            None => Repository::new(place, None, Belongs::Own, elsewhere),
        });
    }
    for one in &mut found {
        one.obstacles.extend(seen_in(tree, one));
        if one.git.is_some_and(|git| has_pipe(tree, git)) {
            one.can_ask = false;
            one.obstacles.insert(Obstacle::Unreadable);
        }
        let Some(git) = one.git.filter(|_| !one.is_worktree()) else {
            continue;
        };
        // Nobody can say what is in such a folder, so it is named as if one were in it.
        let is_closed = |id: Id| tree[id].kind == Kind::Folder && tree[id].has(mark::UNLISTED);
        let modules = tree.child(git, "modules");
        let of_modules = modules
            .into_iter()
            .flat_map(|id| std::iter::once(id).chain(tree.all_in(id)));
        one.left_modules = of_modules
            .filter(|id| {
                let is_one = tree.name(*id) != "modules" && is_git(tree, *id);
                // Within one that is named, it is enough to name that.
                let is_in_one = || {
                    let mut above = tree.up(*id).skip_while(|above| above == id);
                    above.any(|above| above != git && is_git(tree, above))
                };
                !gits.contains_key(id) && (is_one || is_closed(*id) && !is_in_one())
            })
            // That of one in one that is there is named with that.
            .filter(|id| tree.up(*id).find(|id| gits.contains_key(id)) == Some(git))
            .collect();
        let worktrees = tree.child(git, "worktrees");
        one.left_worktrees = worktrees
            .map_or(&[][..], |id| tree.children(id))
            .iter()
            .copied()
            .filter(|id| tree[*id].kind == Kind::Folder && !gits.contains_key(id))
            .chain(worktrees.filter(|id| is_closed(*id)))
            .collect();
    }
    // Git reads these in each folder.
    let places: HashMap<Id, usize> = found
        .iter()
        .enumerate()
        .map(|(number, one)| (one.place, number))
        .collect();
    let is_read = |id: &Id| {
        tree[*id].kind == Kind::Other
            && matches!(
                tree.name(*id),
                ".gitattributes" | ".gitignore" | ".gitmodules" | ".mailmap"
            )
    };
    for id in tree.ids().filter(is_read) {
        let number = tree.up(id).find_map(|above| places.get(&above).copied());
        if let Some(number) = number {
            found[number].can_ask = false;
            found[number].obstacles.insert(Obstacle::Unreadable);
        }
    }
    let split = split_indexes(inside, tree, &found, budget).await?;
    for one in &mut found {
        if one.git.is_some_and(|git| split.contains(&git)) {
            one.can_ask = false;
            one.obstacles.insert(Obstacle::SplitIndex);
        }
    }
    set_inside(tree, &mut found);
    Ok(found)
}

fn set_inside(tree: &Tree, all: &mut [Repository]) {
    let places: HashMap<Id, usize> = all
        .iter()
        .enumerate()
        .map(|(number, one)| (one.place, number))
        .collect();
    for one in all {
        one.inside = tree
            .up(tree[one.place].above)
            .find_map(|id| places.get(&id).copied());
    }
}

/// Each `.git` whose index names a second file. One that nobody names any more can lie there
/// for weeks, and git does not touch it. Each index is looked at while it is read, and none is
/// kept.
async fn split_indexes(
    inside: &Inside,
    tree: &Tree,
    all: &[Repository],
    budget: &Budget,
) -> Result<BTreeSet<Id>, MoveError> {
    // The sum in the name of the second file, as it is in the first.
    let mut sums: HashMap<Id, (Id, HashSet<Vec<u8>>)> = HashMap::new();
    let mut lent = budget.lend();
    for git in all.iter().filter_map(|one| one.git) {
        let parts = tree.children(git).iter().map(|id| tree.name(*id));
        let shared = parts.filter_map(|name| name.strip_prefix("sharedindex."));
        let index = tree.child(git, "index");
        let Some(index) = index.filter(|id| tree[*id].kind == Kind::File) else {
            continue;
        };
        let mut named = HashSet::new();
        for sum in shared.filter(|sum| is_sum(sum)) {
            lent.keep(sum.len())?;
            named.insert(raw(sum));
        }
        if !named.is_empty() {
            sums.insert(index, (git, named));
        }
    }
    // One in two files is small. A large one is taken for such a one unread.
    let is_large = |id: &Id| tree[*id].size > MOST_INDEX;
    let mut found: BTreeSet<Id> = sums
        .iter()
        .filter(|(id, _)| is_large(id))
        .map(|(_, (git, _))| *git)
        .collect();
    let small = sums.keys().copied().filter(|id| !is_large(id)).collect();
    let look = move |id: Id, data: &[u8], _| {
        let (git, named) = sums.get(&id)?;
        names_one(data, named).then_some(*git)
    };
    let read = search::read(inside, tree, small, MOST_INDEX, look).await?;
    found.extend(read.into_iter().filter_map(|(_, git)| git));
    Ok(found)
}

/// Such an index has a part `link`: that word, its length in four bytes, and the sum.
fn names_one(index: &[u8], sums: &HashSet<Vec<u8>>) -> bool {
    let begins = |(at, byte): &(usize, &u8)| **byte == b'l' && index[*at..].starts_with(b"link");
    index.iter().enumerate().filter(begins).any(|(at, _)| {
        [20, 32].iter().any(|length| {
            let sum = index.get(at + 8..at + 8 + length);
            sum.is_some_and(|sum| sums.contains(sum))
        })
    })
}

/// The bytes of a sum that was looked at.
fn raw(sum: &str) -> Vec<u8> {
    let digits: Vec<u32> = sum.chars().filter_map(|digit| digit.to_digit(16)).collect();
    let (pairs, _) = digits.as_chunks::<2>();
    pairs
        .iter()
        .map(|[high, low]| (high * 16 + low) as u8)
        .collect()
}

/// All in a `.git` that is its own.
fn own_of(tree: &Tree, git: Id) -> impl Iterator<Item = Id> + '_ {
    let parts = tree.children(git).iter().copied();
    parts
        .filter(|id| !matches!(tree.name(*id), "modules" | "worktrees"))
        .flat_map(|id| std::iter::once(id).chain(tree.all_in(id)))
}

/// A pipe, a socket or a device. That of git's own watcher is only for those who ask it. For
/// the logs of all, git also reads those of the worktrees.
fn has_pipe(tree: &Tree, git: Id) -> bool {
    let worktrees = tree.child(git, "worktrees").into_iter();
    own_of(tree, git)
        .chain(worktrees.flat_map(|id| tree.all_in(id)))
        .any(|id| tree[id].kind == Kind::Other && tree.name(id) != "fsmonitor--daemon.ipc")
}

async fn read_ties(
    inside: &Inside,
    tree: &Tree,
    ties: Vec<Id>,
) -> Result<HashMap<Id, String>, MoveError> {
    let mut found = HashMap::new();
    let read = search::read(inside, tree, ties, MOST_TIE, |_, data, _| {
        String::from_utf8(data.to_vec()).ok()
    });
    for (id, text) in read.await? {
        found.extend(text.map(|text| (id, text)));
    }
    Ok(found)
}

/// What the names in its `.git` say.
fn seen_in(tree: &Tree, one: &Repository) -> Vec<Obstacle> {
    let mut found = Vec::new();
    let Some(git) = one.git else {
        return found;
    };
    let mut all = std::iter::once(git).chain(tree.all_in(git));
    if all.any(|id| tree[id].has(mark::INCOMPLETE)) {
        found.push(Obstacle::Unreadable);
    }
    if UNDER_WAY.iter().any(|name| tree.child(git, name).is_some()) {
        found.push(Obstacle::UnderWay);
    }
    for id in own_of(tree, git).filter(|id| tree[*id].kind == Kind::File) {
        let path = tree.path_in(id, git);
        if in_git(&path, one.is_worktree()).is_none() {
            continue;
        }
        if tree[id].has(mark::UNREADABLE) {
            found.push(Obstacle::Unreadable);
        }
        // Without its log a repository is whole.
        if path.starts_with("logs/") || path == "info/exclude" {
            continue;
        }
        if tree[id].has(mark::NO_TEXT) {
            found.push(Obstacle::RefNotText);
        }
        if tree[id].size > MOST_FILE {
            found.push(Obstacle::TooLarge);
        }
        if tree[id].length as usize > MOST_INSIDE {
            found.push(Obstacle::LongPath);
        }
    }
    if own_of(tree, git).any(|id| tree[id].has(mark::TOO_DEEP)) {
        found.push(Obstacle::LongPath);
    }
    if one.is_worktree() {
        let of_index = ["HEAD", "index", "logs"]
            .iter()
            .filter_map(|name| tree.child(git, name));
        if of_index.into_iter().any(|id| tree[id].kind == Kind::Link) {
            found.push(Obstacle::Link);
        }
        return found;
    }
    for name in ["alternates", "http-alternates"] {
        let path = format!("objects/info/{name}");
        if tree
            .find(git, &path)
            .is_some_and(|id| tree[id].size > 0 || tree[id].kind != Kind::File)
        {
            found.push(Obstacle::Borrowed);
        }
    }
    if tree.child(git, "reftable").is_some() {
        found.push(Obstacle::Form);
    }
    if let Some(packs) = tree.find(git, "objects/pack") {
        if tree
            .children(packs)
            .iter()
            .any(|id| tree.name(*id).ends_with(".promisor"))
        {
            found.push(Obstacle::Partial);
        }
    }
    for name in [
        "HEAD",
        "index",
        "packed-refs",
        "shallow",
        "refs",
        "objects",
        "logs",
    ] {
        let Some(id) = tree.child(git, name) else {
            continue;
        };
        let all = || std::iter::once(id).chain(tree.all_in(id));
        if all().any(|id| tree[id].kind == Kind::Link) {
            found.push(Obstacle::Link);
        }
        if all().any(|id| tree[id].has(mark::UNLISTED)) {
            found.push(Obstacle::Unreadable);
        }
    }
    found
}

/// Which of these come with their history. `is_wanted` says it of one alone: it is
/// chosen, and nothing of its own is in the way.
pub fn coming(
    tree: &Tree,
    all: &mut [Repository],
    is_wanted: impl Fn(&Repository) -> bool,
) -> Vec<bool> {
    let mut comes: Vec<bool> = all
        .iter()
        .map(|one| one.obstacles.is_empty() && is_wanted(one))
        .collect();
    // One belongs to another that stands before it.
    for number in 0..all.len() {
        if let Some(of) = all[number].of() {
            if !comes[of] {
                comes[number] = false;
                all[number].obstacles.insert(Obstacle::MainStays);
            }
        }
    }
    // A folder gets its place after those that have the repositories of its worktrees.
    let mut needs: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
    for (one, _) in all.iter().zip(&comes).filter(|(_, comes)| **comes) {
        let (Some(git), here) = (one.git, tree.top(one.place)) else {
            continue;
        };
        let there = tree.top(git);
        needs.entry(there).or_default();
        let mine = needs.entry(here).or_default();
        if there != here {
            mine.insert(there);
        }
    }
    let mut done: BTreeSet<Id> = BTreeSet::new();
    loop {
        let ready: Vec<Id> = needs
            .iter()
            .filter(|(_, those)| those.is_subset(&done))
            .map(|(top, _)| *top)
            .collect();
        if ready.is_empty() {
            break;
        }
        for top in ready {
            needs.remove(&top);
            done.insert(top);
        }
    }
    for (number, one) in all.iter_mut().enumerate() {
        let (Some(git), here) = (one.git, tree.top(one.place)) else {
            continue;
        };
        let there = tree.top(git);
        if comes[number] && there != here && needs.contains_key(&here) && needs.contains_key(&there)
        {
            comes[number] = false;
            one.obstacles.insert(Obstacle::Circle);
        }
    }
    comes
}
