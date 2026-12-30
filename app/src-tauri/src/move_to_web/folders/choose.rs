//! What comes of a choice: the files in the order in which they are read, the
//! links, and what is said of the folders and repositories at the end.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::config::{values, Follows, Lost, Module, Remote};
use super::links::{self, Word};
use super::names::{is_place, Stage, IN_WORKSPACE};
use super::repositories::{coming, Belongs, Obstacle, Repository};
use super::search::look_into;
use super::sort::{sort, to_search, Fate, Sorted, Why};
use super::tree::{mark, Id, Kind, Seen, ROOT};
use super::Folders;
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::Inside;
use crate::move_to_web::rules;

/// Of a copy, by the format.
const MOST_BYTES: u64 = 64 << 30;
const MOST_FOLDERS: usize = 1_000;
/// Folders in all folders, and the length of all their paths.
const MOST_INSIDE: usize = 400_000;
const MOST_INSIDE_TEXT: usize = 64 << 20;

/// What somebody has ticked. All are paths below `/workspace`, as they were shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub folders: BTreeSet<String>,
    pub loose: BTreeSet<String>,
    /// Lines of what is off otherwise: ignored, or can be made again.
    pub more: BTreeSet<String>,
    /// Files that look like keys, each by itself, and those that are only doubtful: a page can
    /// have one tick for all of these, and sends each that it has shown.
    pub keys: BTreeSet<String>,
    /// Repositories whose history has names of keys, and comes all the same.
    pub history: BTreeSet<String>,
    /// Files that can run something by themselves, and a yes to them.
    pub runs: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub id: Id,
    /// Below `/workspace`.
    pub path: String,
    pub size: u64,
    pub time: u64,
    pub run: bool,
    /// Nobody but its owner may read it, or it is one of keys.
    pub private: bool,
    pub seen: Seen,
    /// Lines have to be taken out of it ([`super::again::packed_refs`]).
    pub is_rewritten: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Amount {
    pub files: u64,
    pub bytes: u64,
    pub links: u64,
}

/// The line of a repository, as the format has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Said {
    pub repository: String,
    pub kind: &'static str,
    pub of: Option<String>,
    pub name: Option<String>,
    pub objects: &'static str,
    pub filemode: bool,
    pub ignorecase: bool,
    pub autocrlf: Option<&'static str>,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub branches: u64,
    pub stashes: u64,
    pub branches_sha256: String,
    pub stashes_sha256: String,
    pub changed: u64,
    pub new: u64,
}

#[derive(Debug, Default)]
pub struct Chosen {
    /// In the order in which they are to be read.
    pub files: Vec<File>,
    /// By their path, and where they lead.
    pub links: BTreeMap<String, String>,
    pub folders: BTreeMap<String, Amount>,
    pub repositories: Vec<Said>,
    pub remotes: Vec<Remote>,
    pub follows: Vec<Follows>,
    pub modules: Vec<Module>,
    pub runs: BTreeSet<(Word, String)>,
    /// Links that would lead out of their folder. They stay.
    pub left_links: BTreeSet<String>,
    /// Absolute links that became relative ones.
    pub turned_links: BTreeSet<String>,
}

#[derive(Debug)]
pub enum Answer {
    Ready(Box<Chosen>),
    /// These can run something, and nobody said yes to them.
    Ask(BTreeSet<(Word, String)>),
}

impl Folders {
    /// Works out what is ticked. A path that is not there any more, or is not of the
    /// kind that it was ticked as, is an error: somebody saw something else.
    pub async fn choose(&mut self, inside: &Inside, choice: &Choice) -> Result<Answer, MoveError> {
        let ticks = self.ticks(choice)?;
        // Nobody has looked into what can be made again.
        self.sorted = sort(&self.tree, &self.repositories, &ticks);
        let more = to_search(&self.tree, &self.sorted);
        look_into(inside, &mut self.tree, more).await?;
        self.sorted = sort(&self.tree, &self.repositories, &ticks);

        let chosen = self.settle(|name| choice.folders.contains(name), choice, &ticks);
        if chosen.files.is_empty() && chosen.links.is_empty() {
            return Err(MoveError::NothingChosen);
        }
        self.fits(&chosen)?;
        let open: BTreeSet<_> = chosen
            .runs
            .iter()
            .filter(|(_, path)| !choice.runs.contains(path))
            .cloned()
            .collect();
        Ok(if open.is_empty() {
            Answer::Ready(Box::new(chosen))
        } else {
            Answer::Ask(open)
        })
    }

    fn ticks(&self, choice: &Choice) -> Result<HashSet<Id>, MoveError> {
        let changed = |path: &String| MoveError::Changed {
            name: rules::shown(&crate::move_to_web::keys::blanked_path(path), 300),
        };
        let find = |path: &String| self.tree.find(ROOT, path).ok_or_else(|| changed(path));
        for path in &choice.folders {
            let id = find(path)?;
            if self.tree[id].above != ROOT
                || self.fate(id) != Fate::Folder
                || self.tree[id].kind != Kind::Folder
            {
                return Err(changed(path));
            }
        }
        for path in &choice.loose {
            let id = find(path)?;
            let is_fine = matches!(self.fate(id), Fate::Comes)
                || (matches!(self.fate(id), Fate::Key(_)) && choice.keys.contains(path));
            if self.tree[id].above != ROOT || !is_fine {
                return Err(changed(path));
            }
        }
        for path in &choice.history {
            let id = find(path)?;
            if !self.repositories.iter().any(|one| one.place == id) {
                return Err(changed(path));
            }
        }
        let mut ticks = HashSet::new();
        // As it was shown, without the ticks of an earlier choice. A line that is a key
        // itself, or has nothing else in it, was not shown.
        let shown = sort(&self.tree, &self.repositories, &ticks);
        let lines: HashSet<Id> = shown
            .fates
            .iter()
            .filter_map(|fate| match fate {
                Fate::Off(line) => Some(*line),
                _ => None,
            })
            .collect();
        for path in &choice.more {
            let id = find(path)?;
            if !lines.contains(&id) {
                return Err(changed(path));
            }
            ticks.insert(id);
        }
        // In something that was just ticked there can be keys that were not there before.
        let sorted = sort(&self.tree, &self.repositories, &ticks);
        for path in &choice.keys {
            let id = find(path)?;
            if !matches!(sorted.fates[id as usize], Fate::Key(_)) {
                return Err(changed(path));
            }
            ticks.insert(id);
        }
        Ok(ticks)
    }

    pub fn fate(&self, id: Id) -> Fate {
        self.sorted.fates[id as usize]
    }

    /// Which repositories come with their history, and why others do not.
    pub fn with_history(
        &self,
        is_chosen: impl Fn(&str) -> bool,
        choice: &Choice,
    ) -> (Vec<bool>, Vec<BTreeSet<Obstacle>>) {
        let mut all: Vec<Repository> = self
            .repositories
            .iter()
            .map(Repository::without_known)
            .collect();
        let by_place: HashMap<Id, usize> = all
            .iter()
            .enumerate()
            .map(|(number, one)| (one.place, number))
            .collect();
        let comes = coming(&self.tree, &mut all, |one| {
            let number = by_place[&one.place];
            let needs_yes = self.repositories[number].needs_yes();
            is_chosen(self.tree.name(self.tree.top(one.place)))
                && !self.sorted.is_off[number]
                && is_place(&self.tree.path(one.place))
                && (!needs_yes || choice.history.contains(&self.tree.path(one.place)))
        });
        (comes, all.into_iter().map(|one| one.obstacles).collect())
    }

    /// All that comes of these folders.
    pub fn settle(
        &self,
        is_chosen: impl Fn(&str) -> bool,
        choice: &Choice,
        ticks: &HashSet<Id>,
    ) -> Chosen {
        let tree = &self.tree;
        let (comes, _) = self.with_history(&is_chosen, choice);
        let mut chosen = Chosen::default();
        // By stage, so that all refs and indexes are read before all objects.
        let mut files: Vec<((Stage, u8, usize), File)> = Vec::new();
        let mut links: BTreeMap<String, (Id, String)> = BTreeMap::new();
        let mut is_wanted = false;
        for id in tree.ids() {
            let node = &tree[id];
            if node.above == ROOT {
                let name = tree.name(id);
                is_wanted = match node.kind {
                    Kind::Folder => is_chosen(name),
                    _ => choice.loose.contains(name),
                };
            }
            if !is_wanted {
                continue;
            }
            let place = match self.fate(id) {
                Fate::Comes => (Stage::Rest, 1, 0),
                Fate::Git(of, stage) if comes[of] => {
                    // Git writes `packed-refs` and then takes the files of `refs` away. Whoever
                    // reads in the same order can miss a branch.
                    let is_packed = tree.name(id) == "packed-refs";
                    (stage, u8::from(is_packed && stage == Stage::Names), of)
                }
                _ => continue,
            };
            let path = tree.path(id);
            if node.kind == Kind::Link {
                match links::relative(&path, tree.target(id), &self.workspace) {
                    Some(to) if super::names::is_target(&to) => {
                        links.insert(path, (id, to));
                    }
                    _ => {
                        chosen.left_links.insert(path);
                    }
                }
                continue;
            }
            let is_work = matches!(self.fate(id), Fate::Comes);
            let is_rewritten = matches!(self.fate(id), Fate::Git(of, _)
                if tree.name(id) == "packed-refs" && self.repositories[of].has_left_refs());
            files.push((
                place,
                File {
                    id,
                    size: node.size,
                    time: node.time,
                    run: is_work && self.can_run(id),
                    private: node.mode & 0o044 == 0 || ticks.contains(&id) && self.is_key(id),
                    seen: node.seen(),
                    is_rewritten,
                    path,
                },
            ));
        }
        files.sort_by(|(one, a), (other, b)| one.cmp(other).then_with(|| a.path.cmp(&b.path)));
        chosen.files = files.into_iter().map(|(_, file)| file).collect();

        let names: HashSet<String> = chosen.files.iter().map(|file| file.path.clone()).collect();
        let leads = loop {
            let folders = folders_of(names.iter().chain(links.keys()));
            let folders = folders
                .into_iter()
                .chain(
                    self.repositories
                        .iter()
                        .zip(&comes)
                        .filter(|(_, comes)| **comes)
                        .map(|(one, _)| tree.path(one.place)),
                )
                .collect();
            let texts = links
                .iter()
                .map(|(link, (_, to))| (link.clone(), to.clone()));
            // Without one, another can lead elsewhere.
            match links::follow(&texts.collect(), &names, &folders) {
                Ok(leads) => {
                    let work: HashSet<String> = names
                        .iter()
                        .filter(|path| !path.contains("/.git/"))
                        .cloned()
                        .collect();
                    chosen.runs = links::runs(&work, &folders, &leads);
                    break leads;
                }
                Err(out) => {
                    links.retain(|link, _| !out.contains(link));
                    chosen.left_links.extend(out);
                }
            }
        };
        debug_assert_eq!(leads.len(), links.len());
        for (link, (id, to)) in &links {
            if tree.target(*id) != to {
                chosen.turned_links.insert(link.clone());
            }
        }

        for path in names.iter().filter(|path| path.contains('/')) {
            let top = path.split('/').next().unwrap_or("");
            chosen.folders.entry(top.to_string()).or_default().files += 1;
        }
        for file in chosen.files.iter().filter(|file| file.path.contains('/')) {
            let top = file.path.split('/').next().unwrap_or("");
            if let Some(amount) = chosen.folders.get_mut(top) {
                amount.bytes += file.size;
            }
        }
        for link in links.keys() {
            let top = link.split('/').next().unwrap_or("");
            chosen.folders.entry(top.to_string()).or_default().links += 1;
        }
        chosen.links = links
            .into_iter()
            .map(|(link, (_, to))| (link, to))
            .collect();
        self.say(&mut chosen, &comes);
        chosen
    }

    pub fn is_key(&self, id: Id) -> bool {
        self.tree[id].has(mark::HAS_KEY)
            || super::sort::name_of(&self.tree, id) == super::search::Named::Key
    }

    /// Where the rights say something, they count. Else it is the index of git, and
    /// for others how the file begins.
    fn can_run(&self, id: Id) -> bool {
        let node = &self.tree[id];
        let known = self
            .sorted
            .repository(id)
            .and_then(|number| self.repositories[number].known.as_ref());
        let has_rights = known.is_none_or(|known| known.filemode)
            && !self.without_rights.contains(&self.tree.top(id));
        if has_rights {
            node.mode & 0o111 != 0
        } else if node.has(mark::TRACKED) {
            node.has(mark::INDEX_RUNS)
        } else {
            node.has(mark::IS_PROGRAM)
        }
    }

    /// What is said of each repository that comes.
    fn say(&self, chosen: &mut Chosen, comes: &[bool]) {
        let tree = &self.tree;
        let place = |number: usize| tree.path(self.repositories[number].place);
        let (changed, new) = self.numbers(chosen, comes);
        for (number, one) in self.repositories.iter().enumerate() {
            let Some(known) = one.known.as_ref().filter(|_| comes[number]) else {
                continue;
            };
            let (kind, of, name) = match &one.belongs {
                Belongs::Own => ("own", None, None),
                Belongs::Module(of, name) => ("module", Some(place(*of)), Some(name.clone())),
                Belongs::Worktree(of, name) => ("worktree", Some(place(*of)), Some(name.clone())),
            };
            chosen.repositories.push(Said {
                repository: place(number),
                kind,
                of,
                name,
                objects: known.objects,
                filemode: known.filemode,
                ignorecase: known.ignorecase,
                autocrlf: known.autocrlf,
                head: known.head.clone(),
                branch: known.branch.clone(),
                branches: known.branches.count,
                stashes: known.stashes.count,
                branches_sha256: known.branches.sha256.clone(),
                stashes_sha256: known.stashes.sha256.clone(),
                changed: changed[number],
                new: new[number],
            });
            if !one.is_worktree() {
                let found = values(&known.settings, &place(number));
                chosen.remotes.extend(found.remotes);
                chosen.follows.extend(found.follows);
                chosen.modules.extend(found.modules);
            }
        }
    }

    /// How many files git will say are changed, and new, in the system: what it says
    /// here, and what is different because something stays.
    fn numbers(&self, chosen: &Chosen, comes: &[bool]) -> (Vec<u64>, Vec<u64>) {
        let tree = &self.tree;
        let mut changed: Vec<u64> = self
            .repositories
            .iter()
            .map(|one| one.known.as_ref().map_or(0, |known| known.gone))
            .collect();
        let mut new = vec![0; self.repositories.len()];
        let sent: HashSet<Id> = chosen.files.iter().map(|file| file.id).collect();
        let is_sent = |id: Id| match tree[id].kind {
            Kind::Link => chosen.links.contains_key(&tree.path(id)),
            _ => sent.contains(&id),
        };
        // The nearest repository above that comes, if what is in between is new to it.
        let outer = |number: usize| -> Option<usize> {
            let mut at = number;
            while !comes[at] {
                if !tree[self.repositories[at].place].has(mark::UNTRACKED) {
                    return None;
                }
                at = self.repositories[at].inside?;
            }
            Some(at)
        };
        for (number, one) in self.repositories.iter().enumerate() {
            // It is one line for the one around it.
            if comes[number] && tree[one.place].has(mark::UNTRACKED) {
                if let Some(around) = one.inside.and_then(outer) {
                    new[around] += 1;
                }
            }
        }
        for id in tree.ids() {
            let node = &tree[id];
            let Some(number) = self.sorted.repository(id) else {
                continue;
            };
            // The folder of a repository belongs to the one around it.
            let is_place = self.repositories[number].place == id;
            if is_place || matches!(self.fate(id), Fate::Git(..) | Fate::LeftInGit(_)) {
                continue;
            }
            if comes[number] {
                let is_left = node.has(mark::TRACKED)
                    && node.kind != Kind::Folder
                    && !node.has(mark::UNWATCHED)
                    && (!is_sent(id)
                        || (node.kind == Kind::Link
                            && chosen.turned_links.contains(&tree.path(id))));
                if (node.has(mark::CHANGED) || is_left) && !node.has(mark::FILTERED) {
                    changed[number] += 1;
                }
                if node.has(mark::UNTRACKED) && node.kind != Kind::Folder && is_sent(id) {
                    new[number] += 1;
                }
            } else if node.has(mark::TRACKED | mark::UNTRACKED)
                && node.kind != Kind::Folder
                && is_sent(id)
            {
                if let Some(around) = outer(number) {
                    new[around] += 1;
                }
            }
        }
        (changed, new)
    }

    fn fits(&self, chosen: &Chosen) -> Result<(), MoveError> {
        let bytes: u64 = chosen.files.iter().map(|file| file.size).sum();
        let count = chosen.files.len() + chosen.links.len();
        let folders = folders_of(
            chosen
                .files
                .iter()
                .map(|file| &file.path)
                .chain(chosen.links.keys()),
        );
        let text: usize = folders.iter().map(String::len).sum();
        if bytes > MOST_BYTES
            || count > rules::MOST_FILES
            || chosen.folders.len() > MOST_FOLDERS
            // The program makes a few more in each `.git`.
            || folders.len() + 8 * chosen.repositories.len() > MOST_INSIDE
            || text + (64 << 10) * chosen.repositories.len().min(64) > MOST_INSIDE_TEXT
        {
            return Err(MoveError::TooMuch);
        }
        Ok(())
    }
}

/// All folders that these are in.
fn folders_of<'a>(paths: impl Iterator<Item = &'a String>) -> HashSet<String> {
    let mut found: HashSet<String> = HashSet::new();
    for path in paths {
        let mut path = path.as_str();
        while let Some((above, _)) = path.rsplit_once('/') {
            if found.contains(above) {
                break;
            }
            found.insert(above.to_string());
            path = above;
        }
    }
    found
}

impl Chosen {
    /// The lines that are said at the end, all but those of the folders, whose size is
    /// only known when everything was read.
    pub fn lines(&self) -> Vec<Value> {
        let links = self
            .links
            .iter()
            .map(|(link, to)| json!({"link": link, "to": to}));
        let said = self.repositories.iter().map(|one| json!(one));
        let remotes = self.remotes.iter().map(|one| json!(one));
        let follows = self.follows.iter().map(|one| json!(one));
        let modules = self.modules.iter().map(|one| json!(one));
        links
            .chain(said)
            .chain(remotes)
            .chain(follows)
            .chain(modules)
            .collect()
    }

    /// The path in the list of a bundle.
    pub fn in_list(path: &str) -> String {
        format!("{IN_WORKSPACE}{path}")
    }
}

/// Never sent: what of the settings, hooks and refs stays with a repository.
pub fn lost(folders: &Folders, one: &Repository) -> BTreeSet<Lost> {
    let Some(known) = &one.known else {
        return BTreeSet::new();
    };
    let mut found = values(&known.settings, "").lost;
    let Some(git) = one.git else {
        return found;
    };
    let tree = &folders.tree;
    if tree.child(git, "locked").is_some() {
        found.insert(Lost::Locked);
    }
    if tree.child(git, "config.worktree").is_some() {
        found.insert(Lost::OfWorktree);
    }
    if tree
        .find(git, "info/sparse-checkout")
        .is_some_and(|id| tree[id].size > 0)
        && known
            .settings
            .iter()
            .any(|one| one.name == "sparsecheckout")
    {
        found.insert(Lost::Sparse);
    }
    if tree
        .find(git, "info/attributes")
        .is_some_and(|id| tree[id].size > 0)
    {
        found.insert(Lost::Attributes);
    }
    if hooks(folders, one) > 0 {
        found.insert(Lost::Hooks);
    }
    found
}

/// How many hooks there are, without the samples that git puts there.
pub fn hooks(folders: &Folders, one: &Repository) -> u64 {
    let tree = &folders.tree;
    let hooks = one.git.and_then(|git| tree.child(git, "hooks"));
    let all = hooks.map_or(&[][..], |id| tree.children(id));
    all.iter()
        .filter(|id| tree[**id].kind != Kind::Folder && !tree.name(**id).ends_with(".sample"))
        .count() as u64
}

/// Of a line, or of a reason: how much it is.
pub fn amounts(folders: &Folders, sorted: &Sorted) -> HashMap<Id, Amount> {
    let mut found: HashMap<Id, Amount> = HashMap::new();
    for id in folders.tree.ids() {
        if let Fate::Off(line) = sorted.fates[id as usize] {
            let amount = found.entry(line).or_default();
            if folders.tree[id].kind == Kind::Link {
                amount.links += 1;
            } else {
                amount.files += 1;
                amount.bytes += folders.tree[id].size;
            }
        }
    }
    found
}

/// Why something stays, as it is counted for the page.
pub fn why_of(fate: Fate) -> Option<Why> {
    match fate {
        Fate::Stays(why) => Some(why),
        _ => None,
    }
}
