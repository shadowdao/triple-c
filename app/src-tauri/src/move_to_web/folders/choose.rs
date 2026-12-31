//! What comes of a choice: the files in the order in which they are read, the
//! links, and what is said of the folders and repositories at the end.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::budget::Lent;
use super::config::{values, Follows, Lost, Module, Remote};
use super::links::{self, Word};
use super::names::{is_place, Stage, IN_WORKSPACE};
use super::repositories::{coming, Belongs, Obstacle, Repository};
use super::search;
use super::sort::{sort, Fate, Sorted};
use super::tree::{mark, Id, Kind, Seen, ROOT};
use super::Folders;
use crate::move_to_web::brings;
use crate::move_to_web::error::{Limit, MoveError, OverLimit};
use crate::move_to_web::inside::Inside;
use crate::move_to_web::rules;

/// Of a copy, by the format.
pub const MOST_BYTES: u64 = 64 << 30;
const MOST_FOLDERS: usize = 1_000;
/// Of all skills, agents and commands of a project, so much is read.
const MOST_BROUGHT: u64 = 256 << 20;
/// Folders in all folders, and the length of all their paths.
const MOST_INSIDE: u64 = 400_000;
const MOST_INSIDE_TEXT: u64 = 64 << 20;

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
    /// Repositories whose history comes all the same, though something is held against it
    /// (`history.rs`).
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

/// So often `settle` holds a path, and what it needs for each besides, in bytes.
const HELD: usize = 5;
const FOR_EACH: usize = 256;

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
    /// Of skills, agents and commands: nobody has read these yet. Until then they count as
    /// something that can run.
    pub unread: BTreeSet<Id>,
    /// Repositories that come without their history only because nobody said yes to it.
    pub without_yes: BTreeSet<String>,
    /// What can run something, and stays since nobody said yes to it: for the question.
    pub open_runs: BTreeSet<(Word, String)>,
    /// What was kept back for that: these files, or the whole skill or bare repository, or the
    /// link that leads there.
    pub kept_back: BTreeSet<String>,
    /// Links that would lead out of their folder. They stay.
    pub left_links: BTreeSet<String>,
    /// Absolute links that became relative ones.
    pub turned_links: BTreeSet<String>,
    /// For as long as all this is held.
    pub(in crate::move_to_web) room: Lent,
}

impl Folders {
    /// Works out what is ticked. A path that is not there any more, or is not of the
    /// kind that it was ticked as, is an error: somebody saw something else.
    ///
    /// What can run something and has no yes is not in it, and is named in `open_runs`. If
    /// that is all there was, no file is in it.
    pub async fn choose(&mut self, inside: &Inside, choice: &Choice) -> Result<Chosen, MoveError> {
        let ticks = self.ticks(choice, true)?;
        // By the choice before.
        self.withheld.clear();
        // Nobody has looked into what can be made again.
        self.sorted = sort(&self.tree, &self.repositories, &ticks);
        self.search(inside, &ticks).await?;

        let chosen = self.settled(inside, choice, &ticks).await?;
        let chosen = self
            .without_open_runs(inside, choice, &ticks, chosen, true)
            .await?;
        if chosen.is_empty() && chosen.open_runs.is_empty() {
            return Err(MoveError::NothingChosen);
        }
        if let Some(over) = over(&chosen) {
            return Err(MoveError::OverLimit(over));
        }
        Ok(chosen)
    }

    /// Reads what the ticks need, and works out what comes of them.
    pub(super) async fn settled(
        &mut self,
        inside: &Inside,
        choice: &Choice,
        ticks: &HashSet<Id>,
    ) -> Result<Chosen, MoveError> {
        let is_chosen = |name: &str| choice.folders.contains(name);
        let chosen = self.settle(is_chosen, choice, ticks)?;
        if !self.read_unread(inside, &chosen).await? {
            return Ok(chosen);
        }
        // There is not room for both.
        drop(chosen);
        self.settle(is_chosen, choice, ticks)
    }

    /// Keeps back whatever can run something and has no yes, until there is nothing more of it.
    /// `is_whole`: with a skill or a bare repository all of its folder stays, since a part of
    /// it is of no use.
    pub(super) async fn without_open_runs(
        &mut self,
        inside: &Inside,
        choice: &Choice,
        ticks: &HashSet<Id>,
        mut chosen: Chosen,
        is_whole: bool,
    ) -> Result<Chosen, MoveError> {
        let (mut all, mut kept_back) = (BTreeSet::new(), BTreeSet::new());
        // What one of these brings can be what another needs.
        loop {
            let open = chosen.runs.iter();
            let open: Vec<_> = open
                .filter(|(_, path)| !choice.runs.contains(path))
                .cloned()
                .collect();
            if open.is_empty() {
                (chosen.open_runs, chosen.kept_back) = (all, kept_back);
                return Ok(chosen);
            }
            let before = self.withheld.len();
            for (word, path) in open {
                let what = if is_whole { whole(word, &path) } else { &path };
                if let Some(id) = self.first_link(what) {
                    self.withhold(id);
                    kept_back.insert(self.tree.path(id));
                }
                all.insert((word, path));
            }
            // One that nobody can keep back must not come either.
            if self.withheld.len() == before {
                return Err(MoveError::Unexpected);
            }
            drop(chosen);
            chosen = self.settled(inside, choice, ticks).await?;
        }
    }

    /// With all that is in it.
    pub(super) fn withhold(&mut self, id: Id) {
        self.withheld.insert(id);
        self.withheld.extend(self.tree.all_in(id));
    }

    /// `is_shown`: each line has to be one that is shown. Later a part of it may not be ignored
    /// any more.
    pub(super) fn ticks(&self, choice: &Choice, is_shown: bool) -> Result<HashSet<Id>, MoveError> {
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
            if is_shown && !lines.contains(&id) {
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
        for (one, _) in all
            .iter_mut()
            .zip(&self.sorted.is_off)
            .filter(|(_, is_off)| **is_off)
        {
            one.obstacles.insert(Obstacle::Off);
        }
        let by_place: HashMap<Id, usize> = all
            .iter()
            .enumerate()
            .map(|(number, one)| (one.place, number))
            .collect();
        let comes = coming(&self.tree, &mut all, |one| {
            let number = by_place[&one.place];
            is_chosen(self.tree.name(self.tree.top(one.place)))
                && is_place(&self.tree.path(one.place))
                && !self.lacks_yes(number, choice)
                && !one.git.is_some_and(|git| self.withheld.contains(&git))
        });
        (comes, all.into_iter().map(|one| one.obstacles).collect())
    }

    fn lacks_yes(&self, number: usize, choice: &Choice) -> bool {
        let path = self.tree.path(self.repositories[number].place);
        self.needs_yes(number) && !choice.history.contains(&path)
    }

    /// All that comes of these folders.
    pub fn settle(
        &self,
        is_chosen: impl Fn(&str) -> bool,
        choice: &Choice,
        ticks: &HashSet<Id>,
    ) -> Result<Chosen, MoveError> {
        self.settle_with(is_chosen, choice, ticks, self.budget.lend())
            .map_err(|_| self.tree.too_many())
    }

    pub(super) fn settle_with(
        &self,
        is_chosen: impl Fn(&str) -> bool,
        choice: &Choice,
        ticks: &HashSet<Id>,
        mut room: Lent,
    ) -> Result<Chosen, MoveError> {
        let tree = &self.tree;
        let (comes, obstacles) = self.with_history(&is_chosen, choice);
        let mut chosen = Chosen::default();
        for (number, one) in self.repositories.iter().enumerate() {
            let is_here = is_chosen(tree.name(tree.top(one.place)));
            if is_here && obstacles[number].is_empty() && self.lacks_yes(number, choice) {
                chosen.without_yes.insert(tree.path(one.place));
            }
        }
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
            if !is_wanted || self.withheld.contains(&id) {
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
            let leads_to = match node.kind {
                Kind::Link => tree.target(id).len(),
                _ => 0,
            };
            // Below there is a copy in each of the lists.
            room.take(HELD * (path.len() + leads_to) + FOR_EACH)?;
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
            let packed = packed_bare(&names, &links, &folders);
            let folders = folders
                .into_iter()
                .chain(packed)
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
                    self.look_at_claude(&mut chosen, &work, &folders, &leads);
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
        chosen.room = room;
        Ok(chosen)
    }

    /// What of the skills, agents and commands needs a yes, as far as it was read.
    fn look_at_claude(
        &self,
        chosen: &mut Chosen,
        work: &HashSet<String>,
        folders: &HashSet<String>,
        leads: &HashMap<String, Option<String>>,
    ) {
        let those = links::in_claude(work, folders, leads);
        if those.is_empty() {
            return;
        }
        let files: HashMap<&str, (Id, bool)> = chosen
            .files
            .iter()
            .map(|file| (file.path.as_str(), (file.id, file.run)))
            .collect();
        for one in those {
            let Some((id, run)) = files.get(one.real.as_str()) else {
                continue;
            };
            let brings = self.brings.get(id);
            if one.is_text() && brings.is_none() {
                chosen.unread.insert(*id);
            }
            let is_agent = one.word == Word::ClaudeAgent;
            let does = brings.is_none_or(|brings| brings[usize::from(is_agent)]);
            if *run || one.is_text() && does {
                chosen.runs.insert((one.word, one.path));
            }
        }
    }

    /// Reads them. False if there are none.
    pub async fn read_unread(
        &mut self,
        inside: &Inside,
        chosen: &Chosen,
    ) -> Result<bool, MoveError> {
        let mut room = MOST_BROUGHT;
        // What nobody can read may bring anything.
        let unknown = chosen.unread.iter().map(|id| (*id, [true; 2]));
        self.brings.extend(unknown);
        let ids = chosen.unread.iter().copied().filter(|id| {
            let size = self.tree[*id].size;
            let is_read = size <= room && size <= brings::MOST_READ as u64;
            room -= if is_read { size } else { 0 };
            is_read
        });
        let look = |_, data: &[u8], size| {
            [false, true].map(|is_agent| !brings::in_file(data, size, is_agent).is_empty())
        };
        let most = brings::MOST_READ as u64;
        let ids = ids.collect();
        let read = search::read(inside, &self.tree, ids, most, look).await?;
        self.brings.extend(read);
        Ok(!chosen.unread.is_empty())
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
        let mut all: Vec<_> = self.repositories.iter().enumerate().collect();
        all.sort_by_key(|(_, one)| one.place);
        for (number, one) in all {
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
}

/// The folder of the skill or of the bare repository, or the file itself.
fn whole(word: Word, path: &str) -> &str {
    match word {
        Word::BareRepository => path.rsplit_once('/').map_or(path, |(above, _)| above),
        Word::ClaudeSkill => {
            const SKILLS: &str = ".claude/skills/";
            let at = match path.starts_with(SKILLS) {
                true => Some(0),
                false => path.find(&format!("/{SKILLS}")).map(|at| at + 1),
            };
            let name = at.map(|at| at + SKILLS.len());
            // What is behind a link has another path, and belongs to others too.
            name.and_then(|name| Some(name + path[name..].find('/')?))
                .map_or(path, |end| &path[..end])
        }
        _ => path,
    }
}

/// The first limit of a copy that this is over.
pub fn over(chosen: &Chosen) -> Option<OverLimit> {
    let paths = chosen.files.iter().map(|file| &file.path);
    let folders = folders_of(paths.chain(chosen.links.keys()));
    let repositories = chosen.repositories.len();
    let top = |path: &str| path.split('/').next().unwrap_or("").to_string();
    // How much of it is in which folder.
    let mut files: BTreeMap<String, u64> = BTreeMap::new();
    let mut bytes = files.clone();
    let (mut inside, mut text) = (files.clone(), files.clone());
    for file in &chosen.files {
        *files.entry(top(&file.path)).or_default() += 1;
        *bytes.entry(top(&file.path)).or_default() += file.size;
    }
    for link in chosen.links.keys() {
        *files.entry(top(link)).or_default() += 1;
    }
    for folder in &folders {
        *inside.entry(top(folder)).or_default() += 1;
        *text.entry(top(folder)).or_default() += folder.len() as u64;
    }
    // The program makes a few more in each `.git`.
    let more = [
        8 * repositories as u64,
        (64 << 10) * repositories.min(64) as u64,
    ];
    let looked = [
        (Limit::Files, files, 0, rules::MOST_FILES as u64),
        (Limit::Bytes, bytes, 0, MOST_BYTES),
        (Limit::Folders, inside, more[0], MOST_INSIDE),
        (Limit::Names, text, more[1], MOST_INSIDE_TEXT),
    ];
    for (what, all, more, most) in looked {
        let has = all.values().sum::<u64>() + more;
        if has > most {
            let name = all.into_iter().max_by_key(|(_, much)| *much);
            return Some(OverLimit {
                what,
                has,
                most,
                name: name.map_or(String::new(), |(name, _)| super::shown::name(&name)),
            });
        }
    }
    (chosen.folders.len() > MOST_FOLDERS).then(|| OverLimit {
        what: Limit::Folders,
        has: chosen.folders.len() as u64,
        most: MOST_FOLDERS as u64,
        name: String::new(),
    })
}

/// `refs` of a bare repository that has all of them in `packed-refs`, as `git clone --bare`
/// makes it. No empty folder comes, but git takes none for a repository without this one, so
/// the program there makes it, by the same rule (`packed_bare` in `triple-c-files`).
fn packed_bare(
    names: &HashSet<String>,
    links: &BTreeMap<String, (Id, String)>,
    folders: &HashSet<String>,
) -> Vec<String> {
    let is_there = |path: &String| names.contains(path) || links.contains_key(path);
    names
        .iter()
        .chain(links.keys())
        .filter_map(|path| path.strip_suffix("/HEAD"))
        .filter(|place| !format!("{place}/").contains("/.git/"))
        .filter(|place| {
            let objects = format!("{place}/objects");
            is_there(&format!("{place}/packed-refs"))
                && (folders.contains(&objects) || is_there(&objects))
        })
        .map(|place| format!("{place}/refs"))
        .filter(|path| !is_there(path) && !folders.contains(path))
        .collect()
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
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.links.is_empty()
    }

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

    pub fn out_of_list(path: &str) -> &str {
        path.strip_prefix(IN_WORKSPACE).unwrap_or(path)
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
    // With a repository its history comes, if nothing else is in the way.
    let line_of = |number: usize| {
        let can_come = folders.repositories[number].obstacles.is_empty();
        sorted.line_of[number].filter(|line| can_come && sorted.lines.contains_key(line))
    };
    for id in folders.tree.ids() {
        let line = match sorted.fates[id as usize] {
            Fate::Off(line) => Some(line),
            Fate::Git(number, _) => line_of(number),
            _ => None,
        };
        if let Some(line) = line {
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
