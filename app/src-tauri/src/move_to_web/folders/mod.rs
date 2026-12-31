//! The files of the project, for format 2 of the copy (`docs/superpowers/specs/
//! 2026-12-29-web-move-format-2.md`): which folders and repositories there are in
//! `/workspace`, what of them may come, and what somebody has to be asked about.
//!
//! **Every answer comes from a container that may be hostile.** What is read has a
//! limit, what does not fit its form ends the look, no name of a file becomes a path
//! on this computer, and git never runs what a repository names (`ask.rs`).
//!
//! - `names.rs`: which names and paths the format takes.
//! - `tree.rs`: everything that is there, as one list.
//! - `repositories.rs`: which repositories, and how they belong together.
//! - `ask.rs`, `config.rs`: what git says of them, and which settings come.
//! - `history.rs`: the only place that says whether a history may go without a yes.
//! - `budget.rs`: how much one look may hold.
//! - `sort.rs`, `search.rs`, `secrets.rs`: what comes, what is off, and what looks like a key.
//! - `choose.rs`, `links.rs`: what comes of the ticks of somebody.
//! - `again.rs`: a repository that changes while it is read.
//! - `later.rs`: the same choice, when everything is looked at once more.
//! - `before.rs`: what there was when it was made, and that a no holds until the end.
//! - `shown.rs`: what a page is told, never more than it can show.
//! - `offered.rs`: that a choice has nothing in it that was not shown.

use std::collections::{HashMap, HashSet};

pub mod again;
pub mod ask;
pub mod before;
pub mod budget;
pub mod choose;
pub mod config;
pub mod history;
pub mod later;
pub mod links;
pub mod names;
pub mod offered;
pub mod repositories;
pub mod search;
pub mod secrets;
pub mod shown;
pub mod sort;
pub mod tree;

use super::error::MoveError;
use super::inside::Inside;
use budget::Budget;
use history::Against;
use names::is_ref;
use repositories::{Obstacle, Repository};
use sort::Sorted;
use tree::{Id, Kind, Tree};

/// How often everything is looked at until nothing has changed meanwhile.
const ROUNDS: usize = 3;
/// Of one log. A larger one stays.
const MOST_LOG: u64 = 16 << 20;

/// Everything in `/workspace` as it was at one moment.
#[derive(Debug)]
pub struct Folders {
    pub tree: Tree,
    pub repositories: Vec<Repository>,
    /// What becomes of each, with the ticks of the last choice.
    pub sorted: Sorted,
    /// What `/workspace` is called there.
    workspace: String,
    /// Folders in which the rights say nothing.
    without_rights: HashSet<Id>,
    /// Whether the text of a skill or command, or of an agent, needs a yes, for those that were
    /// read.
    brings: HashMap<Id, [bool; 2]>,
    /// They would come, but must not: `later.rs`.
    withheld: HashSet<Id>,
    /// What is left of it after the look, for what is worked out of it.
    budget: Budget,
    /// By repository: what is held against its history, by all that was read until now.
    pub against: Vec<Against>,
}

/// Looks at all folders. Nothing in the container is changed.
pub async fn look(inside: &Inside) -> Result<Folders, MoveError> {
    look_within(inside, Budget::default).await
}

/// With what each round may hold.
pub async fn look_within(
    inside: &Inside,
    budget: impl Fn() -> Budget,
) -> Result<Folders, MoveError> {
    let mut round = 1;
    let (tree, mut repositories, budget) = loop {
        let budget = budget();
        let tree = Tree::read(inside, &budget).await?;
        let found = repositories::find(inside, &tree, &budget).await?;
        let (tree, mut found) = ask::ask(inside, tree, found, &budget).await?;
        let is_settled = |one: &Repository| again::is_settled(&tree, one);
        if round == ROUNDS || found.iter().all(is_settled) {
            // The files of one in which somebody works can come, but not what git knows.
            for one in found
                .iter_mut()
                .filter(|one| !again::is_settled(&tree, one))
            {
                one.obstacles.insert(Obstacle::Busy);
            }
            break (tree, found, budget);
        }
        round += 1;
    };
    for one in &mut repositories {
        let said = said_by_git(one);
        one.obstacles.extend(said);
    }
    leave_logs(inside, &tree, &mut repositories).await?;

    let none = HashSet::new();
    let sorted = sort::sort(&tree, &repositories, &none);
    let without_rights = sort::without_rights(&tree);
    let mut folders = Folders {
        tree,
        repositories,
        sorted,
        workspace: inside.workspace(),
        without_rights,
        brings: HashMap::new(),
        withheld: HashSet::new(),
        budget,
        against: Vec::new(),
    };
    folders.search(inside, &none).await?;
    // `shown` holds no more than this.
    let all = folders.settle(|_| true, &choose::Choice::default(), &none)?;
    folders.read_unread(inside, &all).await?;
    Ok(folders)
}

impl Folders {
    /// Looks into all that nobody has looked into yet, and weighs anew what that says. There is
    /// no other way for the marks of a search to get into the tree.
    async fn search(&mut self, inside: &Inside, ticks: &HashSet<Id>) -> Result<(), MoveError> {
        let those = sort::to_search(&self.tree, &self.sorted);
        search::look_into(inside, &mut self.tree, those).await?;
        self.sorted = sort::sort(&self.tree, &self.repositories, ticks);
        self.against = history::weigh(&self.tree, &self.repositories);
        Ok(())
    }

    /// Of a worktree its main repository is asked about.
    pub fn needs_yes(&self, number: usize) -> bool {
        !self.against[number].is_clean()
    }
}

/// What stands in the way of the history, by what git says.
fn said_by_git(one: &Repository) -> Vec<Obstacle> {
    let Some(known) = &one.known else {
        // If there is another reason, that is the one to tell.
        let is_only = one.obstacles.is_empty();
        return is_only.then_some(Obstacle::Git).into_iter().collect();
    };
    let settings = config::values(&known.settings, "");
    let is_named = known.branch.as_deref().is_none_or(is_ref);
    [
        (settings.is_partial, Obstacle::Partial),
        (settings.has_other_form, Obstacle::Form),
        (known.has_bad_index, Obstacle::Index),
        (!is_named, Obstacle::Branch),
        (known.has_odd_ref, Obstacle::RefNotText),
    ]
    .into_iter()
    .filter_map(|(is_so, obstacle)| is_so.then_some(obstacle))
    .collect()
}

/// Git writes the address into its log when it clones or pulls, and people write
/// anything into a message. A log with a password in it stays, and so does one that
/// nobody could look through. That of the stashes is all that knows of them.
async fn leave_logs(inside: &Inside, tree: &Tree, all: &mut [Repository]) -> Result<(), MoveError> {
    let mut logs: Vec<(usize, Id)> = Vec::new();
    for (number, one) in all.iter().enumerate() {
        // Of one that does not come, nobody needs to know.
        let Some(git) = one.git.filter(|_| one.obstacles.is_empty()) else {
            continue;
        };
        let below = tree.child(git, "logs");
        let below = below.into_iter().flat_map(|id| tree.all_in(id));
        let exclude = tree.find(git, "info/exclude");
        let files = below
            .chain(exclude)
            .filter(|id| tree[*id].kind == Kind::File && tree[*id].size > 0);
        logs.extend(files.map(|id| (number, id)));
    }
    let small = logs.iter().map(|(_, id)| *id);
    let small = small.filter(|id| tree[*id].size <= MOST_LOG).collect();
    let is_clean = |_, data: &[u8], size| {
        size <= MOST_LOG && !search::has_login(data) && !secrets::in_long_text(data)
    };
    let read = search::read(inside, tree, small, MOST_LOG, is_clean).await?;
    let clean: HashSet<Id> = read
        .into_iter()
        .filter_map(|(id, is_clean)| is_clean.then_some(id))
        .collect();
    for (number, id) in logs {
        if clean.contains(&id) {
            continue;
        }
        let one = &mut all[number];
        one.logs.push(id);
        let of_stashes = one.git.and_then(|git| tree.find(git, "logs/refs/stash"));
        if of_stashes == Some(id) {
            one.obstacles.insert(Obstacle::StashLog);
        }
    }
    Ok(())
}
