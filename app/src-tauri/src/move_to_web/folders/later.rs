//! What was chosen, looked at again later: when the copy begins, after a break, and once more
//! at the end. People and Claude go on working meanwhile, so nothing of it is an
//! error here. What is not there any more is left out, and **what is new and does not come is
//! named**: nobody was shown it.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::again::{compare, Was};
use super::before::Before;
use super::choose::{over, Choice, Chosen, File};
use super::history;
use super::repositories::Obstacle;
use super::search::{self, Named as ByName};
use super::shown::{name, Named};
use super::sort::{key, name_of, sort, Fate, Why};
use super::tree::{mark, Id, Kind, Seen, ROOT};
use super::Folders;
use crate::move_to_web::copying::{Stayed, StayedWhy};
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::Inside;

/// What somebody could see of what does not come when they chose. All are paths below
/// `/workspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    pub out: BTreeSet<String>,
    pub without_history: BTreeSet<String>,
    /// What was held against each history that comes. Nothing against those that needed no yes.
    pub histories: BTreeMap<String, history::Shown>,
    /// Those of the ticked keys in which nothing was found: a page has one tick for all of them.
    pub doubtful: BTreeSet<String>,
    pub before: Before,
    /// What can run something and has no yes: [`Chosen::kept_back`].
    #[serde(default)]
    pub kept_back: BTreeSet<String>,
    #[serde(default)]
    pub here: Here,
}

/// What stays here since nobody ticked it, and without which the project may not start there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Here {
    /// Keys, then what can run something, then what git ignores.
    pub files: Named,
    /// It can be made again there.
    pub again: Named,
    /// Those of `files` that git has, if the history comes: it says there that they are gone.
    #[serde(default)]
    pub missed: Named,
    /// Repositories that come without their history since nobody ticked it.
    #[serde(default)]
    pub history: Named,
    /// The same for another reason.
    #[serde(default)]
    pub no_history: Named,
}

impl Here {
    pub fn is_empty(&self) -> bool {
        let all = [
            &self.files,
            &self.again,
            &self.missed,
            &self.history,
            &self.no_history,
        ];
        all.iter().all(|one| one.count == 0)
    }
}

/// A file that was read, and must not come as long as it is as it was then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub seen: Seen,
    pub why: StayedWhy,
}

/// What of it is different from the first time.
#[derive(Debug, Default)]
pub struct Limits<'a> {
    pub held: Option<&'a BTreeMap<String, Held>>,
    /// Repositories of which not all could be read as it is, and why: their files come alone.
    pub busy: Option<&'a BTreeMap<String, Obstacle>>,
    /// Of one file.
    pub most: u64,
    /// How many bytes may still go, and what is in the system.
    pub room: Option<(u64, &'a BTreeMap<String, Was>)>,
}

#[derive(Debug)]
pub struct Later {
    pub chosen: Chosen,
    /// What was agreed and does not come, or is new and does not.
    pub left: Vec<Stayed>,
}

/// How the bytes of a file are looked at once more when they come: it may be another one by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judge {
    /// Somebody said yes to it, or it is one of git without any words of people.
    Nothing,
    /// A log of git, or its list of what it ignores.
    Log,
    /// `is_told`: whoever chose it was told that nobody could search it.
    Keys { named: ByName, is_told: bool },
}

impl Folders {
    pub async fn choose_again(
        &mut self,
        inside: &Inside,
        choice: &Choice,
        told: &Told,
        limits: Limits<'_>,
    ) -> Result<Later, MoveError> {
        let mut left = Vec::new();
        for number in 0..self.repositories.len() {
            let place = self.tree.path(self.repositories[number].place);
            let why = limits.busy.and_then(|busy| busy.get(&place));
            self.repositories[number].obstacles.extend(why);
        }
        let mut choice = choice.clone();
        let mut others = Vec::new();
        for id in self.others(told, &choice) {
            let path = self.tree.path(id);
            left.push(stayed(&path, StayedWhy::Changed));
            if !choice.folders.remove(&path) {
                self.withhold(id);
            }
            others.push(format!("{path}/"));
        }
        let is_of_other = |path: &str| others.iter().any(|other| path.starts_with(other));
        for ticks in [&mut choice.more, &mut choice.keys] {
            ticks.retain(|path| !is_of_other(path));
        }
        let choice = self.still_there(inside, &choice, told, &mut left).await?;
        let ticks = self.ticks(&choice, false)?;
        self.sorted = sort(&self.tree, &self.repositories, &ticks);

        let kept = self.keep_back(told, &choice);
        left.extend(kept.iter().map(|(path, why)| stayed(path, *why)));

        let held = limits.held.into_iter().flatten();
        for (path, held) in held {
            let id = self.tree.find(ROOT, path);
            if let Some(id) = id.filter(|id| self.tree[*id].seen() == held.seen) {
                self.withheld.insert(id);
                left.push(stayed(path, held.why));
            }
        }
        // Whatever has become of it: nobody said yes to it, and it was said that it stays.
        for path in &told.kept_back {
            if let Some(id) = self.first_link(path) {
                self.withhold(id);
            }
        }
        let mut chosen = self.settled(inside, &choice, &ticks).await?;
        let before = self.withheld.len();
        let large = chosen.files.iter().filter(|file| file.size > limits.most);
        let large: Vec<Id> = large.map(|file| file.id).collect();
        for id in large {
            self.withheld.insert(id);
            left.push(stayed(&self.tree.path(id), StayedWhy::Grown));
        }
        for id in self.unsearched(&chosen, told, limits.most) {
            self.withheld.insert(id);
            left.push(stayed(&self.tree.path(id), StayedWhy::Unsearched));
        }
        if let Some((room, sent)) = limits.room {
            for id in self.over_room(&chosen, room, sent) {
                self.withheld.insert(id);
                match self.fate(id) {
                    // Without it git would find nothing there.
                    Fate::Git(number, _) => {
                        self.repositories[number].obstacles.insert(Obstacle::NoRoom);
                    }
                    _ => left.push(stayed(&self.tree.path(id), StayedWhy::NoRoom)),
                }
            }
        }
        if self.withheld.len() > before {
            drop(chosen);
            chosen = self.settled(inside, &choice, &ticks).await?;
        }
        loop {
            chosen = self
                .without_open_runs(inside, &choice, &ticks, chosen, false)
                .await?;
            let open = chosen.open_runs.iter();
            left.extend(open.map(|(_, path)| stayed(path, StayedWhy::Runs)));
            // Where a link leads is only known when it is known what comes.
            let links = chosen.links.keys();
            let links = links.filter(|path| told.out.contains(*path) && !told.before.came(path));
            let links: Vec<String> = links.cloned().collect();
            if links.is_empty() {
                break;
            }
            for path in links {
                // One that nobody can keep back must not come either.
                let id = self.tree.find(ROOT, &path).ok_or(MoveError::Unexpected)?;
                self.withheld.insert(id);
                left.push(stayed(&path, StayedWhy::NotChosen));
            }
            drop(chosen);
            chosen = self.settled(inside, &choice, &ticks).await?;
        }
        if over(&chosen).is_some() {
            return Err(MoveError::Outgrown);
        }
        left.extend(self.unlisted(told, &choice));
        let now = self.out(&chosen, &choice);
        let off_now = self.off_now(told, &choice);
        for (path, why) in now {
            // It was to come, so whoever chose it has to hear that it does not.
            if why == StayedWhy::Off && off_now.contains(&path) {
                left.push(stayed(&path, StayedWhy::OffNow));
                continue;
            }
            if !told.out.contains(&path) {
                left.push(stayed(&path, self.if_it_came(told, &path, why)));
            }
        }
        for (place, why) in self.without_history(&choice) {
            if !told.without_history.contains(&place) {
                left.push(stayed(&place, why));
            }
        }
        // The first reason of each is the one that it was found by.
        let mut named = HashSet::new();
        left.retain(|one| {
            !is_of_other(Chosen::out_of_list(&one.path)) && named.insert(one.path.clone())
        });
        Ok(Later { chosen, left })
    }

    /// The choice without what is gone, or is not what it was. That is named, unless it is new
    /// and therefore found with all that is ([`Folders::out`]).
    async fn still_there(
        &mut self,
        inside: &Inside,
        choice: &Choice,
        told: &Told,
        left: &mut Vec<Stayed>,
    ) -> Result<Choice, MoveError> {
        let mut choice = choice.clone();
        // Of what is in a folder that could not be looked through, that folder is named.
        let tree = &self.tree;
        let mut unlisted = choice.more.iter().chain(&choice.keys);
        let unlisted = unlisted
            .by_ref()
            .chain(&choice.folders)
            .chain(&choice.loose);
        let unlisted = unlisted.filter(|path| tree.is_unlisted(path));
        let unlisted: BTreeSet<String> = unlisted.cloned().collect();
        let mut gone = |path: &str, why| {
            let is_unlisted = unlisted.contains(path);
            match why {
                StayedWhy::Removed if is_unlisted => {}
                StayedWhy::Gone if is_unlisted => left.push(stayed(path, StayedWhy::Unlisted)),
                _ => left.push(stayed(path, why)),
            }
        };
        let there = |folders: &Folders, path: &str| folders.tree.find(ROOT, path);

        let none = sort(&self.tree, &self.repositories, &HashSet::new());
        let lines = none.fates.iter().filter_map(|fate| match fate {
            Fate::Off(line) => Some(*line),
            _ => None,
        });
        let lines: HashSet<Id> = lines.collect();
        choice.more.retain(|path| match there(self, path) {
            // The yes was to one file, and now a folder has its name.
            Some(id) if self.tree[id].kind == Kind::Folder && told.before.came(path) => {
                gone(path, StayedWhy::Changed);
                false
            }
            // Also if only some of it is ignored now. A file that comes by itself, or looks like
            // a key, needs no line.
            Some(id) => self.tree[id].kind == Kind::Folder || lines.contains(&id),
            None => {
                gone(path, StayedWhy::Removed);
                false
            }
        });
        let ticks = choice.more.iter().filter_map(|path| there(self, path));
        let ticks: HashSet<Id> = ticks.collect();
        // There can be keys in it that nobody has looked for yet.
        self.sorted = sort(&self.tree, &self.repositories, &ticks);
        self.search(inside, &ticks).await?;

        choice.keys.retain(|path| match there(self, path) {
            Some(id) => matches!(self.fate(id), Fate::Key(_)),
            None => {
                gone(path, StayedWhy::Removed);
                false
            }
        });
        // Nothing was found in these when somebody said yes to all of them at once.
        let worse: Vec<String> = choice
            .keys
            .iter()
            .filter(|path| told.doubtful.contains(*path))
            .filter(|path| {
                there(self, path).is_some_and(|id| self.fate(id) != Fate::Key(Why::Doubtful))
            })
            .cloned()
            .collect();
        for path in worse {
            choice.keys.remove(&path);
            gone(&path, StayedWhy::HasKey);
        }
        choice.folders.retain(|path| {
            let id = there(self, path);
            let is_there = id.is_some_and(|id| {
                self.tree[id].kind == Kind::Folder && self.fate(id) == Fate::Folder
            });
            if !is_there {
                gone(path, StayedWhy::Gone);
            }
            is_there
        });
        choice.loose.retain(|path| {
            let is_fine = |id: Id| match self.fate(id) {
                Fate::Comes => true,
                Fate::Key(_) => choice.keys.contains(path),
                _ => false,
            };
            let id = there(self, path);
            if !id.is_some_and(is_fine) {
                let is_key = id.is_some_and(|id| matches!(self.fate(id), Fate::Key(_)));
                gone(
                    path,
                    if is_key {
                        StayedWhy::HasKey
                    } else {
                        StayedWhy::Gone
                    },
                );
                return false;
            }
            true
        });
        // Exactly those that somebody could see coming, with a yes or without need of one.
        choice.history.clear();
        for (number, one) in self.repositories.iter().enumerate() {
            let path = self.tree.path(one.place);
            let is_chosen = choice
                .folders
                .contains(self.tree.name(self.tree.top(one.place)));
            if !is_chosen || self.withheld.contains(&one.place) {
                continue;
            }
            let Some(before) = told.histories.get(&path) else {
                // Without it, as somebody saw it, also if nothing is held against it any more.
                if told.without_history.contains(&path) {
                    self.withheld.extend(one.git);
                }
                continue;
            };
            if self.against[number].is_within(before) {
                choice.history.insert(path);
            } else if one.obstacles.is_empty() {
                gone(&format!("{path}/.git"), self.why_unsure(number));
            }
        }
        Ok(choice)
    }

    /// The first link on the way to it, or itself: without that it is not there.
    pub(super) fn first_link(&self, path: &str) -> Option<Id> {
        let mut at = ROOT;
        for part in path.split('/') {
            at = self.tree.child(at, part)?;
            if self.tree[at].kind == Kind::Link {
                break;
            }
        }
        Some(at)
    }

    /// Folders of these that could not be looked through, though the rights are there.
    fn unlisted(&self, told: &Told, choice: &Choice) -> Vec<Stayed> {
        let tree = &self.tree;
        let is_whole = !tree[ROOT].has(mark::INCOMPLETE);
        let is_named = |id: &Id| {
            let top = tree.top(*id);
            // If it was not even known what is in `/workspace`, each of them is named.
            let is_so = tree[*id].has(mark::INCOMPLETE) || !is_whole && *id == top;
            is_so && choice.folders.contains(tree.name(top)) && {
                let mut out = tree.up(*id).map(|id| tree.path(id));
                !out.any(|path| told.out.contains(&path))
            }
        };
        let those = tree.ids().filter(is_named);
        those
            .map(|id| stayed(&tree.path(id), StayedWhy::Unlisted))
            .collect()
    }

    /// It was agreed, and now it cannot be read, or is too large: that counts as missing.
    fn if_it_came(&self, told: &Told, path: &str, why: StayedWhy) -> StayedWhy {
        match why {
            StayedWhy::CannotCome(Why::Unreadable) if told.before.was_folder(path) => {
                StayedWhy::Unlisted
            }
            StayedWhy::CannotCome(Why::Unreadable) if told.before.came(path) => StayedWhy::Gone,
            StayedWhy::CannotCome(Why::TooLarge) if told.before.came(path) => StayedWhy::Grown,
            why => why,
        }
    }

    /// Files that are too large to be searched for keys, of which nobody was told so: they are
    /// new, or have grown since. All others are searched when they are read ([`Judge`]).
    fn unsearched(&self, chosen: &Chosen, told: &Told, most: u64) -> Vec<Id> {
        let is_so = |file: &&File| {
            (search::MOST_WHOLE + 1..=most).contains(&file.size)
                && self.fate(file.id) == Fate::Comes
                && !told.before.was_unsearched(&file.path)
        };
        let those = chosen.files.iter().filter(is_so);
        those.map(|file| file.id).collect()
    }

    /// Files for which there is no room any more, of all that would be sent now: first those that
    /// the system does not have, then the small ones.
    fn over_room(&self, chosen: &Chosen, room: u64, sent: &BTreeMap<String, Was>) -> Vec<Id> {
        let anew = compare(sent, chosen).anew;
        let anew: HashSet<&str> = anew.iter().map(String::as_str).collect();
        let files = chosen.files.iter();
        let mut files: Vec<&File> = files
            .filter(|file| anew.contains(file.path.as_str()))
            .collect();
        files.sort_by_key(|file| (sent.contains_key(&file.path), file.size));
        let mut room = room;
        let mut over = Vec::new();
        for file in files {
            match room.checked_sub(file.size) {
                Some(rest) => room = rest,
                None => over.push(file.id),
            }
        }
        over
    }

    /// What was sent of it is as it is here, or nobody can say that it is not.
    pub fn may_be_there(&self, path: &str, was: &Was) -> bool {
        // A history is only taken there with what git says of it here, and as a whole.
        if path.contains("/.git/") {
            return false;
        }
        self.tree.is_unlisted(path)
            || self.tree.find(ROOT, path).is_some_and(|id| {
                self.fate(id) == Fate::Stays(Why::Unreadable)
                    && was.seen == Some(self.tree[id].seen())
            })
    }

    /// Something of these could not be looked through.
    pub fn is_unlisted(&self, choice: &Choice) -> bool {
        self.tree[ROOT].has(mark::INCOMPLETE)
            || choice.folders.iter().any(|name| {
                let id = self.tree.find(ROOT, name);
                id.is_some_and(|id| self.is_unlisted_in(id))
            })
    }

    /// What does not come of what was chosen, and why.
    fn out(&self, chosen: &Chosen, choice: &Choice) -> BTreeMap<String, StayedWhy> {
        let tree = &self.tree;
        let mut found = BTreeMap::new();
        let mut is_wanted = false;
        for id in tree.ids() {
            let above = tree[id].above;
            if above == ROOT {
                is_wanted = choice.folders.contains(tree.name(id));
            }
            if !is_wanted {
                continue;
            }
            let why = match self.fate(id) {
                Fate::Key(_) => StayedWhy::HasKey,
                // Of a folder that stays, it is enough to name the folder.
                Fate::Stays(why)
                    if above == ROOT || !matches!(self.fate(above), Fate::Stays(_)) =>
                {
                    StayedWhy::CannotCome(why)
                }
                _ if self.sorted.lines.contains_key(&id)
                    && !choice.more.contains(&tree.path(id)) =>
                {
                    StayedWhy::Off
                }
                _ => continue,
            };
            found.insert(tree.path(id), why);
        }
        let links = chosen.left_links.iter();
        found.extend(links.map(|path| (path.clone(), StayedWhy::CannotCome(Why::Link))));
        for one in &self.repositories {
            if !choice.folders.contains(tree.name(tree.top(one.place))) {
                continue;
            }
            let logs = one.logs.iter().map(|id| (*id, StayedWhy::HasKey));
            let parts = one.left_modules.iter().chain(&one.left_worktrees);
            let parts = parts.map(|id| (*id, StayedWhy::OfGit));
            found.extend(logs.chain(parts).map(|(id, why)| (tree.path(id), why)));
            let refs = one.known.iter().flat_map(|known| &known.left_refs);
            let place = tree.path(one.place);
            found.extend(refs.map(|name| (format!("{place}/.git/{name}"), StayedWhy::OfGit)));
        }
        found
    }

    /// Repositories of the chosen folders whose files come alone.
    fn without_history(&self, choice: &Choice) -> BTreeMap<String, StayedWhy> {
        let is_chosen = |name: &str| choice.folders.contains(name);
        let (comes, obstacles) = self.with_history(is_chosen, choice);
        let all = self.repositories.iter().enumerate();
        let all = all.zip(comes).zip(obstacles);
        all.filter(|(((_, one), comes), _)| {
            !comes && is_chosen(self.tree.name(self.tree.top(one.place)))
        })
        // That is said with the line that it is in.
        .filter(|(_, obstacles)| !obstacles.contains(&Obstacle::Off))
        .map(|(((number, one), _), obstacles)| {
            let why = match obstacles.first() {
                Some(obstacle) => StayedWhy::History(*obstacle),
                None => self.why_unsure(number),
            };
            (self.tree.path(one.place), why)
        })
        .collect()
    }

    fn why_unsure(&self, number: usize) -> StayedWhy {
        let against = &self.against[number];
        match against.keys.is_empty() && against.more == 0 {
            true => StayedWhy::HistoryUnsure,
            false => StayedWhy::HistoryHasKey,
        }
    }

    /// What was shown of all this to whoever made the choice.
    pub fn told(&self, chosen: &Chosen, choice: &Choice) -> Told {
        let is_chosen = |name: &str| choice.folders.contains(name);
        let (comes, _) = self.with_history(is_chosen, choice);
        let all = self.repositories.iter().zip(&self.against).zip(comes);
        let histories = all.filter(|(_, comes)| *comes);
        let histories = histories
            .map(|((one, against), _)| (self.tree.path(one.place), against.shown()))
            .collect();
        Told {
            out: self.out(chosen, choice).into_keys().collect(),
            without_history: self.without_history(choice).into_keys().collect(),
            histories,
            doubtful: self.doubtful_of(choice),
            before: self.before(chosen, choice),
            kept_back: chosen.kept_back.clone(),
            here: self.here(chosen, choice),
        }
    }

    pub fn here(&self, chosen: &Chosen, choice: &Choice) -> Here {
        let tree = &self.tree;
        let (mut keys, mut ignored) = (Vec::new(), Vec::new());
        let mut found = Here::default();
        let mut is_wanted = false;
        for id in tree.ids() {
            let is_top = tree[id].above == ROOT;
            if is_top {
                // Files beside the folders belong to no folder that somebody could leave out.
                is_wanted = tree[id].kind != Kind::Folder || choice.folders.contains(tree.name(id));
            }
            if !is_wanted {
                continue;
            }
            match (self.fate(id), self.sorted.lines.get(&id)) {
                (Fate::Key(_), _) => keys.push(id),
                // Those that are ticked are no lines any more.
                (_, Some(Why::Remade)) => found.again.add(|| name(&tree.path(id))),
                (_, Some(_)) => ignored.push(id),
                _ => {}
            }
        }
        let (comes, _) = self.with_history(|name| choice.folders.contains(name), choice);
        let kept_back = chosen.kept_back.iter();
        let kept_back = kept_back.filter_map(|path| tree.find(ROOT, path));
        for id in keys.iter().copied().chain(kept_back) {
            // Of a skill all that is in it.
            let mut all = std::iter::once(id).chain(tree.all_in(id));
            if all.any(|id| self.is_missed(id, &comes)) {
                found.missed.add(|| name(&tree.path(id)));
            }
        }
        for place in self.without_history(choice).keys() {
            match chosen.without_yes.contains(place) {
                true => found.history.add(|| name(place)),
                false => found.no_history.add(|| name(place)),
            }
        }
        let keys = keys.into_iter().map(|id| tree.path(id));
        let ignored = ignored.into_iter().map(|id| tree.path(id));
        let runs = chosen.kept_back.iter().cloned();
        for path in keys.chain(runs).chain(ignored) {
            found.files.add(|| name(&path));
        }
        found
    }

    /// Those of the ticks to which somebody said yes because nothing was found in them.
    fn doubtful_of(&self, choice: &Choice) -> BTreeSet<String> {
        let is_doubtful = |path: &&String| {
            let id = self.tree.find(ROOT, path);
            id.is_some_and(|id| key(&self.tree, id) == Some(Why::Doubtful))
        };
        choice.keys.iter().filter(is_doubtful).cloned().collect()
    }

    pub fn judge(&self, file: &File, choice: &Choice, told: &Told) -> Judge {
        let Fate::Git(..) = self.fate(file.id) else {
            return match choice.keys.contains(&file.path) {
                // One in which nothing was found has to stay so.
                true if !told.doubtful.contains(&file.path) => Judge::Nothing,
                _ => Judge::Keys {
                    named: name_of(&self.tree, file.id),
                    is_told: told.before.was_unsearched(&file.path),
                },
            };
        };
        let rest = file.path.split_once("/.git/").map_or("", |(_, rest)| rest);
        let is_log = rest.starts_with("logs/")
            || rest.contains("/logs/")
            || rest == "info/exclude"
            || rest.ends_with("/info/exclude");
        match is_log {
            true => Judge::Log,
            false => Judge::Nothing,
        }
    }

    /// The place of the repository that a file of a `.git` belongs to.
    pub fn repository_of(&self, file: &File) -> Option<String> {
        match self.fate(file.id) {
            Fate::Git(number, _) => Some(self.tree.path(self.repositories[number].place)),
            _ => None,
        }
    }

    /// Somebody is at work in one of these right now, so that git gave no answer that holds.
    pub fn is_busy(&self, choice: &Choice) -> bool {
        self.repositories.iter().any(|one| {
            one.obstacles.contains(&Obstacle::Busy)
                && choice
                    .folders
                    .contains(self.tree.name(self.tree.top(one.place)))
        })
    }

    /// The largest `objects` of a repository: so much comes again if git packs them anew.
    pub fn largest_objects(&self) -> u64 {
        let mut all: BTreeMap<usize, u64> = BTreeMap::new();
        for id in self.tree.ids() {
            if let Fate::Git(number, super::names::Stage::Objects) = self.fate(id) {
                *all.entry(number).or_default() += self.tree[id].size;
            }
        }
        all.into_values().max().unwrap_or(0)
    }
}

impl Judge {
    /// Why these bytes may not go. `size` is that of the whole file, `data` how it begins.
    pub fn refuses(self, data: &[u8], size: u64) -> Option<StayedWhy> {
        let (has_key, is_unsearched) = match self {
            Judge::Nothing => (false, false),
            Judge::Log => {
                let is_fine = size <= super::MOST_LOG
                    && !search::has_login(data)
                    && !super::secrets::in_long_text(data);
                (!is_fine, false)
            }
            Judge::Keys { named, is_told } => {
                let (has_key, is_unsearched) = search::has_key(data, size, named);
                (has_key, is_unsearched && !is_told)
            }
        };
        match (has_key, is_unsearched) {
            (true, _) => Some(StayedWhy::HasKey),
            (_, true) => Some(StayedWhy::Unsearched),
            _ => None,
        }
    }

    /// So much of the file has to be looked at: as much as in a look.
    pub fn needs(self) -> u64 {
        match self {
            Judge::Nothing => 0,
            Judge::Log => super::MOST_LOG,
            Judge::Keys { named, .. } => search::until(named),
        }
    }
}

fn stayed(path: &str, why: StayedWhy) -> Stayed {
    Stayed {
        path: Chosen::in_list(path),
        why,
    }
}
