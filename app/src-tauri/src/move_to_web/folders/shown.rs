//! What a page is told of the folders, before somebody ticks anything. All of it
//! has a limit: a page is no place for 100,000 lines. What is left out is counted.
//!
//! `path` is for the way back, as it is in the container. `name` is for people:
//! without signs that nobody sees, and with a token in it covered.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;

use super::choose::{amounts, hooks, lost, Amount, Choice};
use super::config::Lost;
use super::links::Word;
use super::repositories::{Belongs, Obstacle};
use super::sort::{Fate, Why};
use super::tree::{mark, Id, Kind, ROOT};
use super::Folders;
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Named {
    pub count: u64,
    pub names: Vec<String>,
}

impl Named {
    fn add(&mut self, name: impl FnOnce() -> String) {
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
    /// Not all of it could be looked through.
    pub is_unsure: bool,
    /// It only comes if somebody says yes to that.
    pub needs_yes: bool,
    /// How much its `.git` is.
    pub amount: Amount,
}

#[derive(Debug, Clone, Serialize)]
pub struct Repository {
    #[serde(flatten)]
    pub thing: Thing,
    /// The main repository of a worktree or submodule.
    pub of: Option<String>,
    pub is_worktree: bool,
    pub branch: Option<String>,
    /// Commits that no remote is known to have. None if git could not say it.
    pub ahead: Option<u64>,
    /// Files that are changed or new.
    pub changed: u64,
    pub stashes: u64,
    /// All of it is with a remote: to clone it there is quicker.
    pub is_all_pushed: bool,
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

fn thing(path: String) -> Thing {
    Thing {
        name: name(&path),
        path,
    }
}

impl Folders {
    pub fn shown(&self) -> Shown {
        let tree = &self.tree;
        let none = Choice::default();
        // As if all were ticked. A history that needs a yes is not in it.
        let all = self.settle(|_| true, &none, &HashSet::new());
        let mut found = Shown {
            is_incomplete: tree.is_incomplete,
            more_runs: all.runs.len().saturating_sub(MOST_KEYS) as u64,
            ..Shown::default()
        };
        let runs = all.runs.iter().take(MOST_KEYS);
        found.runs = runs
            .map(|(word, path)| Runs {
                thing: thing(path.clone()),
                word: *word,
            })
            .collect();

        let mut folders: HashMap<Id, Folder> = HashMap::new();
        for id in tree.children(ROOT).iter().copied() {
            let path = tree.path(id);
            match (self.fate(id), tree[id].kind) {
                (Fate::Folder, Kind::Folder) => {
                    let amount = all.folders.get(&path).cloned().unwrap_or_default();
                    let is_empty = amount.files + amount.links == 0;
                    let folder = Folder {
                        name: name(&path),
                        is_on: !is_empty && amount.bytes <= MOST_TICKED,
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
        self.fill(&mut folders, &all.left_links);
        for (number, one) in self.repositories(&none) {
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

    fn repositories(&self, choice: &Choice) -> Vec<(usize, Repository)> {
        let tree = &self.tree;
        let (_, obstacles) = self.with_history(|_| true, choice);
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
            let known = one.known.as_ref();
            let (changed, stashes) = (
                changed[number] + known.map_or(0, |known| known.gone),
                known.map_or(0, |known| known.stashes.count),
            );
            let has_all = |known: &super::ask::Known| {
                known.head.is_some() && known.ahead == Some(0) && known.stashes.count == 0
            };
            let shown = Repository {
                thing: thing(tree.path(one.place)),
                of: one
                    .of()
                    .map(|of| name(&tree.path(self.repositories[of].place))),
                is_worktree: matches!(one.belongs, Belongs::Worktree(..)),
                branch: known.and_then(|known| Some(name(known.branch.as_ref()?))),
                ahead: known.and_then(|known| known.ahead),
                changed,
                stashes,
                is_all_pushed: changed == 0 && known.is_some_and(has_all),
                obstacles,
                history: History {
                    reasons: known.map_or_else(Vec::new, |known| {
                        let all = known.history.keys.iter().take(MOST_REASONS);
                        all.map(|(why, one)| Reason {
                            name: name(one),
                            why: *why,
                        })
                        .collect()
                    }),
                    more_reasons: known.map_or(0, |known| {
                        known.history.more
                            + known.history.keys.len().saturating_sub(MOST_REASONS) as u64
                    }),
                    is_only_by_names: known.is_some(),
                    is_unsure: known.is_some_and(|known| known.history.is_unsure),
                    needs_yes: one.needs_yes(),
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
