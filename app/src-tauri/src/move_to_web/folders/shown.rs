//! What a page is told of the folders, before somebody ticks anything. All of it
//! has a limit: a page is no place for 100,000 lines. What is left out is counted.
//!
//! `path` is for the way back, as it is in the container. `name` is for people:
//! without signs that nobody sees, and with a token in it covered.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::budget::Budget;
use super::choose::{amounts, hooks, lost, over, Amount, Choice, Chosen};
use super::config::Lost;
use super::history::Open;
use super::links::Word;
use super::names::in_git;
use super::repositories::{is_git, Belongs, Obstacle};
use super::sort::{Fate, Why};
use super::tree::{mark, Id, Kind, ROOT};
use super::Folders;
use crate::move_to_web::error::OverLimit;
use crate::move_to_web::{keys, rules};

/// A folder that is larger is only copied if somebody ticks it.
const MOST_TICKED: u64 = 2_000_000_000;
const MOST_FOLDERS: usize = 1_000;
const MOST_LINES: usize = 200;
const MOST_KEYS: usize = 500;
const MOST_NAMES: usize = 20;
const MOST_REASONS: usize = 100;
const MOST_NAME: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Thing {
    pub path: String,
    pub name: String,
}

/// Some of them by name, and how many there are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub count: u64,
    pub names: Vec<String>,
}

impl Named {
    pub(super) fn add(&mut self, name: impl FnOnce() -> String) {
        self.count += 1;
        if self.names.len() < MOST_NAMES {
            self.names.push(name());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    #[serde(flatten)]
    pub thing: Thing,
    pub why: Why,
    pub amount: Amount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Key {
    #[serde(flatten)]
    pub thing: Thing,
    /// `key` by its name, `has-key` by what is in it, or `doubtful`.
    pub why: Why,
    /// Without it, git will say that it is gone.
    pub is_tracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Runs {
    #[serde(flatten)]
    pub thing: Thing,
    pub word: Word,
    /// **To be said with it.** It is a repository without a folder of work, and all its
    /// versions come with it. Nobody has looked for keys in any of them, not by their names
    /// either, so the yes to this is one to that too.
    pub has_unseen_history: bool,
    /// Git has it, and the history comes: without a yes, git will say there that it is gone.
    pub is_tracked: bool,
}

impl Runs {
    fn of(word: Word, path: &str, is_tracked: bool) -> Runs {
        Runs {
            thing: thing(path.to_string()),
            word,
            has_unseen_history: word == Word::BareRepository,
            is_tracked,
        }
    }
}

/// Something in a history that may be a key, below the folder of the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reason {
    pub name: String,
    /// `key`: by a name in the history or the index. `has-key`: there is one in the file as it
    /// is now. `doubtful`: a program with a word of keys in its name.
    pub why: Why,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct History {
    pub reasons: Vec<Reason>,
    pub more_reasons: u64,
    /// **To be said with each history that can come**, also if there is no reason: only names
    /// were looked at in it. A key in an older version of a harmless file, or in what nothing
    /// points to any more, such as a dropped stash, would come too.
    pub is_only_by_names: bool,
    /// What nobody knows of it. Each needs a yes as a reason does.
    pub open: BTreeSet<Open>,
    /// It only comes if somebody says yes to that.
    pub needs_yes: bool,
    /// How much its `.git` is.
    pub amount: Amount,
}

/// Whether a remote has all of it. Then to clone it there is quicker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pushed {
    /// Every commit that a branch, a tag, a note or a worktree names is with a remote that
    /// can be used there, and nothing is changed or stashed. Only then may a page say so.
    All,
    NotAll,
    Unknown,
}

/// What stays, or arrives in another way, and has no line, key or obstacle of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aside {
    /// A submodule that has no folder here, but has commits in `.git/modules`.
    Submodule,
    /// A worktree whose folder is outside of the project or gone. Its commits come, but
    /// nothing names those that are on no branch, and what is staged there stays.
    Worktree,
    /// Git could not use this bare repository there: it is empty, or something of it stays.
    BareRepository,
    /// Something in a `.git` that git itself does not make.
    InGit,
    /// It is not made there.
    EmptyFolder,
    /// An absolute link into its own folder becomes a relative one. Git will call it changed.
    TurnedLink,
}

#[derive(Debug, Clone, Serialize)]
pub struct Repository {
    #[serde(flatten)]
    pub thing: Thing,
    /// The main repository of a worktree or submodule.
    pub of: Option<String>,
    pub is_worktree: bool,
    pub branch: Option<String>,
    /// Commits that no remote is known to have, whatever names them. None if nobody can say it.
    pub ahead: Option<u64>,
    /// Files that are changed or new. None if git was not asked: that is not known then, and a
    /// page has to say so.
    pub changed: Option<u64>,
    /// As `changed`.
    pub stashes: Option<u64>,
    /// Files that git was told not to look at: they may be changed or not.
    pub unwatched: u64,
    pub pushed: Pushed,
    /// Why only its files can come.
    pub obstacles: BTreeSet<Obstacle>,
    pub history: History,
    /// What of its settings does not come.
    pub lost: BTreeSet<Lost>,
    pub hooks: u64,
    /// Branches and tags whose names the system would not take.
    pub left_refs: Named,
    /// Logs with a password in them.
    pub left_logs: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Folder {
    pub path: String,
    pub name: String,
    /// What comes of it if nothing more is ticked, with the history that can come.
    pub amount: Amount,
    /// Whether it is ticked from the start.
    pub is_on: bool,
    /// What is off, the largest first.
    pub lines: Vec<Line>,
    pub more_lines: u64,
    pub keys: Vec<Key>,
    pub more_keys: u64,
    /// Programs with a word of keys in their name, in which nothing was found. They are not
    /// ticked, and can be ticked all at once.
    pub doubtful: Vec<Key>,
    pub more_doubtful: u64,
    pub repositories: Vec<Repository>,
    pub stays: BTreeMap<Why, Named>,
    /// The rest of what does not come as it is, for one short list.
    pub aside: BTreeMap<Aside, Named>,
    /// It alone is more than one copy can hold.
    pub over: Option<OverLimit>,
    /// Too large to be searched for keys, or no text.
    pub not_searched: Named,
    /// Links that lead out of the folder.
    pub left_links: Named,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Shown {
    pub folders: Vec<Folder>,
    pub more_folders: u64,
    /// Files directly in `/workspace`.
    pub loose: Vec<Loose>,
    pub more_loose: u64,
    /// Folders and files of `/workspace` that cannot come at all.
    pub stays: BTreeMap<Why, Named>,
    /// What can run something by itself, and needs a yes.
    pub runs: Vec<Runs>,
    pub more_runs: u64,
    /// Some folder could not be read to its end.
    pub is_incomplete: bool,
    /// All that is ticked from the start is more than one copy can hold.
    pub over: Option<OverLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Loose {
    #[serde(flatten)]
    pub thing: Thing,
    pub bytes: u64,
    /// It looks like a key, and is never ticked by us.
    pub key: Option<Why>,
}

/// For people, however it is called.
pub fn name(path: &str) -> String {
    rules::shown(&keys::blanked_path(path), MOST_NAME)
}

/// In a `.git`: it comes, git makes it again, or it is said in another place.
fn is_usual_in_git(name: &str) -> bool {
    const USUAL: &[&str] = &[
        "HEAD",
        "index",
        "packed-refs",
        "shallow",
        "refs",
        "logs",
        "objects",
        "info",
        "lfs",
        "modules",
        "worktrees",
        "hooks",
        "config",
        "config.worktree",
        "locked",
        "description",
        "branches",
        "commondir",
        "gitdir",
        "COMMIT_EDITMSG",
        "ORIG_HEAD",
        "FETCH_HEAD",
        "AUTO_MERGE",
        "MERGE_MSG",
        "MERGE_RR",
        "SQUASH_MSG",
        "gc.log",
        "gc.pid",
    ];
    USUAL.contains(&name) || name.starts_with("sharedindex.") || name.starts_with("fsmonitor--")
}

pub fn thing(path: String) -> Thing {
    Thing {
        name: name(&path),
        path,
    }
}

impl Folders {
    /// The look has worked out all of them already, and has found that there is room for it.
    fn settled_before(&self, is_chosen: impl Fn(&str) -> bool) -> Chosen {
        let (none, room) = (Choice::default(), Budget::of(usize::MAX, 0).lend());
        self.settle_with(is_chosen, &none, &HashSet::new(), room)
            .unwrap_or_default()
    }

    pub fn shown(&self) -> Shown {
        let tree = &self.tree;
        // As if all were ticked. A history that needs a yes is not in it.
        let mut all = self.settled_before(|_| true);
        let mut found = Shown {
            is_incomplete: tree.is_incomplete,
            more_runs: all.runs.len().saturating_sub(MOST_KEYS) as u64,
            ..Shown::default()
        };
        let (comes, _) = self.with_history(|_| true, &Choice::default());
        found.runs = self.asked(all.runs.iter().take(MOST_KEYS), &comes);

        // Only then does it have to be known of which.
        let is_over = over(&all).is_some();
        // The largest lists: below, each folder is worked out by itself.
        let sent: HashSet<Id> = all.files.iter().map(|file| file.id).collect();
        (all.files, all.links) = Default::default();
        let mut folders: HashMap<Id, Folder> = HashMap::new();
        for id in tree.children(ROOT).iter().copied() {
            let path = tree.path(id);
            match (self.fate(id), tree[id].kind) {
                (Fate::Folder, Kind::Folder) => {
                    let amount = all.folders.get(&path).cloned().unwrap_or_default();
                    let is_empty = amount.files + amount.links == 0;
                    let is_alone = |one: &str| one == path;
                    let over = is_over
                        .then(|| over(&self.settled_before(is_alone)))
                        .flatten();
                    let folder = Folder {
                        name: name(&path),
                        is_on: !is_empty && amount.bytes <= MOST_TICKED && over.is_none(),
                        over,
                        amount,
                        path,
                        ..Folder::default()
                    };
                    if folders.len() < MOST_FOLDERS {
                        folders.insert(id, folder);
                    } else {
                        found.more_folders += 1;
                    }
                }
                (fate @ (Fate::Comes | Fate::Key(_)), _) => {
                    let loose = Loose {
                        thing: thing(path),
                        bytes: tree[id].size,
                        key: match fate {
                            Fate::Key(why) => Some(why),
                            _ => None,
                        },
                    };
                    if found.loose.len() < MOST_KEYS {
                        found.loose.push(loose);
                    } else {
                        found.more_loose += 1;
                    }
                }
                (Fate::Stays(why), _) => found.stays.entry(why).or_default().add(|| name(&path)),
                _ => {}
            }
        }
        if is_over {
            let on: HashSet<&str> = folders
                .values()
                .filter(|one| one.is_on)
                .map(|one| one.path.as_str())
                .collect();
            found.over = over(&self.settled_before(|one| on.contains(one)));
        }
        self.fill(&mut folders, &all.left_links);
        self.set_aside(&mut folders, &all, &sent);
        let mut repositories = self.repositories();
        // Also if the outer one is a submodule, which is found last.
        repositories.sort_by_key(|(number, _)| self.repositories[*number].place);
        for (number, one) in repositories {
            let top = tree.top(self.repositories[number].place);
            if let Some(folder) = folders.get_mut(&top) {
                folder.repositories.push(one);
            }
        }
        found.folders = folders.into_values().collect();
        found
            .folders
            .sort_by(|one, other| one.path.cmp(&other.path));
        found
    }

    /// `comes`: which histories, by [`Folders::with_history`].
    pub fn asked<'a>(
        &self,
        runs: impl Iterator<Item = &'a (Word, String)>,
        comes: &[bool],
    ) -> Vec<Runs> {
        runs.map(|(word, path)| {
            let id = self.first_link(path);
            Runs::of(*word, path, id.is_some_and(|id| self.is_missed(id, comes)))
        })
        .collect()
    }

    /// If it stays, git says there that it is gone.
    pub(super) fn is_missed(&self, id: Id, comes: &[bool]) -> bool {
        let is_one = self.tree[id].kind != Kind::Folder && self.tree[id].has(mark::TRACKED);
        is_one && self.sorted.repository(id).is_some_and(|of| comes[of])
    }

    fn fill(&self, folders: &mut HashMap<Id, Folder>, left_links: &BTreeSet<String>) {
        let tree = &self.tree;
        let mut lines: Vec<(Id, Amount)> = amounts(self, &self.sorted).into_iter().collect();
        lines.sort_by_key(|(id, amount)| (std::cmp::Reverse(amount.bytes), *id));
        for (id, amount) in lines {
            let Some(folder) = folders.get_mut(&tree.top(id)) else {
                continue;
            };
            if folder.lines.len() < MOST_LINES {
                folder.lines.push(Line {
                    thing: thing(tree.path(id)),
                    why: self.sorted.lines[&id],
                    amount,
                });
            } else {
                folder.more_lines += 1;
            }
        }
        for link in left_links {
            let folder = tree.find(ROOT, link).map(|id| tree.top(id));
            if let Some(folder) = folder.and_then(|top| folders.get_mut(&top)) {
                folder.left_links.add(|| name(link));
            }
        }
        for id in tree.ids() {
            let fate = self.fate(id);
            // Of a folder that stays, it is enough to name the folder.
            let is_first =
                tree[id].above == ROOT || !matches!(self.fate(tree[id].above), Fate::Stays(_));
            let is_named = matches!(fate, Fate::Key(_))
                || matches!(fate, Fate::Stays(_)) && is_first
                || fate == Fate::Comes && tree[id].has(mark::NOT_SEARCHED);
            if !is_named || tree[id].above == ROOT {
                continue;
            }
            let Some(folder) = folders.get_mut(&tree.top(id)) else {
                continue;
            };
            let path = || tree.path(id);
            match fate {
                Fate::Key(why) => {
                    let (list, more) = match why {
                        Why::Doubtful => (&mut folder.doubtful, &mut folder.more_doubtful),
                        _ => (&mut folder.keys, &mut folder.more_keys),
                    };
                    if list.len() < MOST_KEYS {
                        list.push(Key {
                            thing: thing(path()),
                            why,
                            is_tracked: tree[id].has(mark::TRACKED),
                        });
                    } else {
                        *more += 1;
                    }
                }
                Fate::Stays(why) => folder.stays.entry(why).or_default().add(|| name(&path())),
                _ => folder.not_searched.add(|| name(&path())),
            }
        }
    }

    fn set_aside(&self, folders: &mut HashMap<Id, Folder>, all: &Chosen, sent: &HashSet<Id>) {
        let tree = &self.tree;
        let mut add = |why: Aside, id: Id| {
            if let Some(folder) = folders.get_mut(&tree.top(id)) {
                let named = folder.aside.entry(why).or_default();
                named.add(|| name(&tree.path(id)));
            }
        };
        for one in &self.repositories {
            for id in &one.left_modules {
                add(Aside::Submodule, *id);
            }
            for id in &one.left_worktrees {
                add(Aside::Worktree, *id);
            }
            // If all of it stays, that is said with it.
            let git = one.git.filter(|_| one.obstacles.is_empty());
            for part in git.map_or(&[][..], |git| tree.children(git)) {
                if !is_usual_in_git(tree.name(*part)) {
                    add(Aside::InGit, *part);
                }
            }
        }
        for link in &all.turned_links {
            if let Some(id) = tree.find(ROOT, link) {
                add(Aside::TurnedLink, id);
            }
        }

        // Of each folder: whether something is in it that is no folder.
        let mut is_empty = vec![true; tree.count()];
        for id in tree.ids() {
            if tree[id].kind != Kind::Folder || tree[id].has(mark::UNLISTED | mark::TOO_DEEP) {
                for one in tree.up(id) {
                    if !std::mem::replace(&mut is_empty[one as usize], false) {
                        break;
                    }
                }
            }
        }
        // In what stays or is off as a whole, and in a `.git`, nobody has to know of it.
        let mut is_out = vec![false; tree.count()];
        for id in tree.ids().filter(|id| tree[*id].kind == Kind::Folder) {
            let (above, here) = (tree[id].above, id as usize);
            is_out[here] = is_out[above as usize]
                || tree.name(id) == ".git"
                || matches!(self.fate(id), Fate::Stays(_))
                || self.sorted.lines.contains_key(&id);
            if is_out[here] {
                continue;
            }
            if is_git(tree, id) {
                is_out[here] = true;
                let mut parts = tree
                    .all_in(id)
                    .filter(|part| tree[*part].kind == Kind::File);
                let needs = |part: &Id| in_git(&tree.path_in(*part, id), false).is_some();
                let has_objects = tree
                    .child(id, "objects")
                    .is_some_and(|objects| !is_empty[objects as usize]);
                let is_borrowed = tree.find(id, "objects/info/alternates").is_some();
                if !has_objects
                    || is_borrowed
                    || parts.any(|part| needs(&part) && !sent.contains(&part))
                {
                    add(Aside::BareRepository, id);
                }
                continue;
            }
            // The folder of a submodule that was not fetched is made there.
            if above != ROOT && is_empty[here] && !tree[id].has(mark::TRACKED) {
                is_out[here] = true;
                add(Aside::EmptyFolder, id);
            }
        }
    }

    fn repositories(&self) -> Vec<(usize, Repository)> {
        let tree = &self.tree;
        // A main repository that needs a yes can still come: nothing is in the way of its worktrees.
        let agreed = Choice {
            history: self
                .repositories
                .iter()
                .map(|one| tree.path(one.place))
                .collect(),
            ..Choice::default()
        };
        let (_, obstacles) = self.with_history(|_| true, &agreed);
        let mut changed = vec![0; self.repositories.len()];
        let mut sizes = vec![Amount::default(); self.repositories.len()];
        for id in tree.ids() {
            let node = &tree[id];
            if let Fate::Git(number, _) = self.fate(id) {
                sizes[number].files += 1;
                sizes[number].bytes += node.size;
            } else if let Some(number) = self.sorted.repository(id) {
                changed[number] += u64::from(node.has(mark::CHANGED | mark::UNTRACKED));
            }
        }
        let all = self.repositories.iter().zip(obstacles).enumerate();
        all.map(|(number, (one, obstacles))| {
            let (known, against) = (one.known.as_ref(), &self.against[number]);
            let changed = known.map(|known| changed[number] + known.gone);
            let stashes = known.map(|known| known.stashes.count);
            let ahead = known.filter(|known| !known.has_lost_remote);
            let ahead = ahead.and_then(|known| known.ahead);
            let unwatched = known.map_or(0, |known| known.unwatched);
            let has_more = !one.left_modules.is_empty() || !one.left_worktrees.is_empty();
            let pushed = match known {
                _ if changed > Some(0) || stashes > Some(0) || ahead > Some(0) => Pushed::NotAll,
                Some(known) if known.head.is_some() && ahead == Some(0) => {
                    if unwatched > 0 || has_more {
                        Pushed::Unknown
                    } else {
                        Pushed::All
                    }
                }
                _ => Pushed::Unknown,
            };
            let shown = Repository {
                thing: thing(tree.path(one.place)),
                of: one
                    .of()
                    .map(|of| name(&tree.path(self.repositories[of].place))),
                is_worktree: matches!(one.belongs, Belongs::Worktree(..)),
                branch: known.and_then(|known| Some(name(known.branch.as_ref()?))),
                ahead,
                changed,
                stashes,
                unwatched,
                pushed,
                obstacles,
                history: History {
                    reasons: against
                        .keys
                        .iter()
                        .take(MOST_REASONS)
                        .map(|(why, one)| Reason {
                            name: name(one),
                            why: *why,
                        })
                        .collect(),
                    more_reasons: against.more
                        + against.keys.len().saturating_sub(MOST_REASONS) as u64,
                    is_only_by_names: known.is_some(),
                    open: against.open.clone(),
                    needs_yes: self.needs_yes(number),
                    amount: std::mem::take(&mut sizes[number]),
                },
                lost: lost(self, one),
                hooks: hooks(self, one),
                left_refs: known.map_or_else(Named::default, |known| Named {
                    count: known.left_refs.len() as u64 + known.more_left_refs,
                    names: known
                        .left_refs
                        .iter()
                        .take(MOST_NAMES)
                        .map(|one| name(one))
                        .collect(),
                }),
                left_logs: one.logs.len() as u64,
            };
            (number, shown)
        })
        .collect()
    }
}
