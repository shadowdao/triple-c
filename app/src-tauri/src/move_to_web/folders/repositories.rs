//! Which repositories there are, how they belong to each other, and which of
//! them cannot come with their history.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use super::ask::Known;
use super::names::is_ref;
use super::search;
use super::tree::{mark, Id, Kind, Tree, ROOT};
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::Inside;

/// Those behind it are folders like others, and their `.git` stays.
pub const MOST: usize = 1_000;
/// Of a file that only says where something is.
const MOST_TIE: u64 = 4 << 10;
const MOST_TIES: usize = 5 * MOST;

/// Why only the files of a repository can come, and not its history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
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
        }
    }

    /// There may be a key in its history, or nobody could look through all of it. So it
    /// only comes if somebody says yes to that. Of a worktree the main repository is asked
    /// about, which has its objects.
    pub fn needs_yes(&self) -> bool {
        let Some(known) = &self.known else {
            return false;
        };
        !known.history.keys.is_empty() || known.history.more > 0 || known.history.is_unsure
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

/// `.git` is a folder, and git would take it for a repository.
fn is_git(tree: &Tree, git: Id) -> bool {
    let kind = |name| tree.child(git, name).map(|id| tree[id].kind);
    let has = |name, wanted| kind(name) == Some(wanted) || kind(name) == Some(Kind::Link);
    has("HEAD", Kind::File) && has("objects", Kind::Folder) && has("refs", Kind::Folder)
}

/// Finds all of them, each after the one in whose folder it is.
pub async fn find(inside: &Inside, tree: &Tree) -> Result<Vec<Repository>, MoveError> {
    let root = inside.workspace();
    let dots: Vec<Id> = tree
        .ids()
        // In a `.git` nothing is a repository of ours.
        .filter(|id| tree.name(*id) == ".git" && tree[*id].above != ROOT)
        .filter(|id| {
            !tree
                .up(tree[*id].above)
                .any(|above| tree.name(above) == ".git")
        })
        .collect();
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

async fn read_ties(
    inside: &Inside,
    tree: &Tree,
    ties: Vec<Id>,
) -> Result<HashMap<Id, String>, MoveError> {
    let mut found = HashMap::new();
    let read = search::read(inside, tree, ties, MOST_TIE, |data, _| {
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
    if UNDER_WAY.iter().any(|name| tree.child(git, name).is_some()) {
        found.push(Obstacle::UnderWay);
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
        if all().any(|id| tree[id].has(mark::UNREADABLE)) {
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
