//! What a page can have ticks for, by what it was shown. **Whatever else is in a choice was not
//! seen by anybody**: a key in a line that is off, or a yes that was given for other ticks. The
//! page leaves these out (`webCopyFiles.ts`), and if it does not, nothing goes.

use std::collections::{BTreeMap, BTreeSet};

use super::choose::Choice;
use super::repositories::Obstacle;
use super::shown::Shown;

#[derive(Debug, Default)]
struct OfFolder {
    /// What is off, if it is not ticked.
    lines: BTreeSet<String>,
    keys: BTreeSet<String>,
    histories: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Offered {
    folders: BTreeMap<String, OfFolder>,
    /// And whether it needs a tick as a key.
    loose: BTreeMap<String, bool>,
    /// What can run something, and the ticks for which it was asked about. A yes is only good for
    /// these.
    runs: (Choice, BTreeSet<String>),
}

impl Offered {
    pub fn of(shown: &Shown) -> Offered {
        let folders = shown.folders.iter().map(|one| {
            let keys = one.keys.iter().chain(&one.doubtful);
            let asked = one.repositories.iter().filter(|git| {
                git.history.needs_yes && git.obstacles.iter().all(|word| *word == Obstacle::Off)
            });
            let of_folder = OfFolder {
                lines: one.lines.iter().map(|one| one.thing.path.clone()).collect(),
                keys: keys.map(|one| one.thing.path.clone()).collect(),
                histories: asked.map(|one| one.thing.path.clone()).collect(),
            };
            (one.path.clone(), of_folder)
        });
        let loose = shown.loose.iter();
        Offered {
            folders: folders.collect(),
            loose: loose
                .map(|one| (one.thing.path.clone(), one.key.is_some()))
                .collect(),
            runs: Default::default(),
        }
    }

    /// These were just asked about.
    pub fn ask<'a>(&mut self, choice: &Choice, runs: impl Iterator<Item = &'a String>) {
        let base = without_runs(choice);
        if self.runs.0 != base {
            self.runs = (base, BTreeSet::new());
        }
        self.runs.1.extend(runs.cloned());
    }

    /// The first that nobody can have ticked.
    pub fn unseen<'a>(&self, choice: &'a Choice) -> Option<&'a String> {
        let of = |path: &str| {
            let top = path.split('/').next().unwrap_or("");
            choice
                .folders
                .get(top)
                .and_then(|top| self.folders.get(top))
        };
        let is_in_off_line = |folder: &OfFolder, path: &str| {
            // A line can be in another one. Then the inner one says it.
            let around = folder.lines.iter().filter(|line| {
                let rest = path.strip_prefix(line.as_str());
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            let line = around.max_by_key(|line| line.len());
            line.is_some_and(|line| !choice.more.contains(line))
        };
        let is_loose_key =
            |path: &str| choice.loose.contains(path) && self.loose.get(path) == Some(&true);
        let folders = choice
            .folders
            .iter()
            .filter(|path| !self.folders.contains_key(*path));
        let loose = choice.loose.iter().filter(|path| {
            let key = self.loose.get(*path);
            key.is_none_or(|is_key| *is_key && !choice.keys.contains(*path))
        });
        let more = choice
            .more
            .iter()
            .filter(|path| !of(path).is_some_and(|one| one.lines.contains(*path)));
        let keys = choice.keys.iter().filter(|path| {
            let is_seen = |one: &OfFolder| one.keys.contains(*path) && !is_in_off_line(one, path);
            !of(path).is_some_and(is_seen) && !is_loose_key(path)
        });
        let histories = choice.history.iter().filter(|path| {
            let is_seen =
                |one: &OfFolder| one.histories.contains(*path) && !is_in_off_line(one, path);
            !of(path).is_some_and(is_seen)
        });
        let is_same = choice.runs.is_empty() || self.runs.0 == without_runs(choice);
        let runs = choice
            .runs
            .iter()
            .filter(|path| !is_same || !self.runs.1.contains(*path));
        let mut all = keys.chain(runs).chain(histories);
        let mut rest = folders.chain(loose).chain(more);
        all.next().or_else(|| rest.next())
    }
}

fn without_runs(choice: &Choice) -> Choice {
    Choice {
        runs: BTreeSet::new(),
        ..choice.clone()
    }
}
