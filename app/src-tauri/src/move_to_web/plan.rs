//! What was chosen, and which file goes into which bundle.
//!
//! This is decided once and written down before the first bundle is made: the
//! system refuses a file that comes in two of them, so after a restart the
//! division has to be the same.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::about;
use super::brings::Words;
use super::error::MoveError;
use super::folders::later::Told;
use super::folders::{choose::Choice as FolderChoice, choose::Chosen, Folders};
use super::inside::Inside;
use super::inventory::{find, main_files, plans_of, Known};
use super::project::Project;
use super::rules::{self, Kind};

/// Unpacked, so packed it is always less than the 256 MiB that a bundle may
/// have. A larger file is a bundle of its own.
pub const BUNDLE_BYTES: u64 = 256 << 20;
/// Notes and skills can grow until they are packed. So much more than was seen
/// is announced for that; a conversation is cut where it was.
pub const GROWTH: u64 = 4 << 20;

/// What the person chose, by the names of the inventory. It comes from the
/// page, so nothing in it is taken for true: what is not there is refused.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Choice {
    pub conversations: Vec<String>,
    /// Subagents and long outputs of these conversations.
    pub work: bool,
    pub memory: bool,
    /// Those of the chosen conversations.
    pub plans: bool,
    /// Skills, agents and commands.
    pub own: Vec<Yes>,
    pub instructions: bool,
    /// "I know that conversations can contain passwords and keys".
    pub knows: bool,
}

/// A yes to one skill, agent or command, and to what was shown of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yes {
    pub name: String,
    pub brings: Words,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planned {
    pub path: String,
    pub kind: Kind,
    pub unit: String,
    /// When it was chosen.
    pub size: u64,
}

/// Everything that is to go. `files` and `bytes` are what the service is told
/// in the plan of the copy; there will never be more, and often a little less.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub files: u64,
    pub bytes: u64,
    pub(super) batches: Vec<Vec<Planned>>,
    /// What may be in each skill, agent and command.
    pub(super) agreed: BTreeMap<String, Words>,
    /// Files of these in which a key was found: they are known to be there.
    #[serde(default)]
    pub(super) with_key: BTreeSet<String>,
    /// As they were then.
    pub(super) instructions: Option<String>,
    /// Files of the project. What is above says nothing of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) project: Option<Project>,
}

/// Which files of the project come, as the person has seen it.
pub struct OfProject<'a> {
    pub folders: &'a Folders,
    pub chosen: &'a Chosen,
    pub choice: &'a FolderChoice,
}

/// What the service is told before anything comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Announced {
    pub files: u64,
    pub bytes: u64,
    pub of_project: Option<OfWorkspace>,
}

/// The part of it that goes to `/workspace`, and the largest bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfWorkspace {
    pub files: u64,
    pub bytes: u64,
    pub largest: u64,
}

impl Plan {
    /// Bytes as they were when it was chosen, without what is announced for growth.
    pub fn seen(&self) -> u64 {
        let files = self.batches.iter().flatten().map(|file| file.size);
        let instructions = self.instructions.iter().map(|text| text.len() as u64);
        let project = self.project.iter().map(|project| project.seen_bytes);
        files.chain(instructions).chain(project).sum()
    }

    /// Files, as they were when it was chosen.
    pub fn seen_files(&self) -> u64 {
        self.files
            + self
                .project
                .as_ref()
                .map_or(0, |project| project.seen_files)
    }

    /// The same without the project.
    pub fn seen_files_at_home(&self) -> u64 {
        self.files
    }

    pub fn has_project(&self) -> bool {
        self.project.is_some()
    }

    pub fn announced(&self) -> Announced {
        let of_project = self.project.as_ref().map(|project| OfWorkspace {
            files: project.files,
            bytes: project.bytes,
            largest: project.largest,
        });
        Announced {
            files: self.files + of_project.map_or(0, |more| more.files),
            bytes: self.bytes + of_project.map_or(0, |more| more.bytes),
            of_project,
        }
    }

    /// Room that the system wants to have: the files and a tenth more, a block for
    /// each, one bundle, and what has to stay free. See `begin` in the program.
    ///
    /// It is that of `~/.claude` alone; for the project see [`Project::needed`].
    pub fn needed(&self) -> u64 {
        self.bytes + self.bytes / 10 + self.files * 4096 + (512 << 20)
    }
}

pub async fn choose(
    inside: &Inside,
    known: &Known,
    choice: &Choice,
    project: Option<OfProject<'_>>,
) -> Result<Plan, MoveError> {
    // Each of these can hold what Claude was shown.
    let has_secrets = !choice.conversations.is_empty()
        || choice.memory
        || (choice.instructions && known.has_key());
    if !choice.knows && has_secrets {
        return Err(MoveError::NotAgreed);
    }
    let mut listing = find(inside).await?.listing;
    let agreed: BTreeMap<String, Words> = choice
        .own
        .iter()
        .map(|yes| (yes.name.clone(), yes.brings.clone()))
        .collect();
    let looked = about::look_into(inside, &mut listing, |unit| agreed.contains_key(unit)).await?;
    let listing = &listing;

    let conversations: BTreeSet<&str> = choice.conversations.iter().map(String::as_str).collect();
    let there: HashSet<&str> = main_files(listing).map(|(unit, ..)| unit).collect();
    if let Some(gone) = conversations.iter().find(|name| !there.contains(**name)) {
        return Err(MoveError::Changed {
            name: rules::shown(gone, 300),
        });
    }
    for (name, words) in &agreed {
        if !looked
            .get(name)
            .is_some_and(|now| now.brings.is_subset(words))
        {
            return Err(MoveError::Changed {
                name: rules::shown(name, 300),
            });
        }
    }
    let plans: HashSet<String> = if choice.plans {
        let told = about::conversations(
            inside,
            conversations.iter().map(|unit| unit.to_string()).collect(),
        )
        .await?;
        let slugs = told.into_values().flat_map(|told| told.plans).collect();
        plans_of(listing, &slugs).map(String::from).collect()
    } else {
        HashSet::new()
    };

    let mut chosen: Vec<Planned> = Vec::new();
    for (path, file) in &listing.files {
        let unit = file.place.unit.as_str();
        let goes = match file.place.kind {
            Kind::Conversation => conversations.contains(unit),
            Kind::Work => choice.work && conversations.contains(unit),
            Kind::Memory => choice.memory,
            Kind::Plan => plans.contains(path),
            Kind::Skill | Kind::Agent | Kind::Command => agreed.contains_key(unit),
        };
        if goes {
            chosen.push(Planned {
                path: path.clone(),
                kind: file.place.kind,
                unit: unit.to_string(),
                size: file.size,
            });
        }
    }
    let instructions = known
        .instructions
        .clone()
        .filter(|text| choice.instructions && !text.trim().is_empty());
    let mut plan = divide(chosen, agreed, instructions, project.is_some())?;
    plan.with_key = listing.with_key.clone();
    if let Some(OfProject {
        folders,
        chosen,
        choice,
    }) = project
    {
        let batches = plan.batches.iter();
        let largest = batches.map(|batch| batch.iter().map(|file| file.size).sum::<u64>());
        let home = (plan.files, plan.bytes, largest.max().unwrap_or(0) + GROWTH);
        let told: Told = folders.told(chosen, choice);
        plan.project = Some(Project::of(folders, chosen, choice, told, home)?);
    }
    Ok(plan)
}

/// The small things first, then one conversation after another. A skill is
/// never divided, so that it can be left out as a whole.
fn divide(
    mut chosen: Vec<Planned>,
    agreed: BTreeMap<String, Words>,
    instructions: Option<String>,
    has_project: bool,
) -> Result<Plan, MoveError> {
    let has_growing = chosen.iter().any(|file| !is_cut(&file.path));
    let mut files = chosen.len() as u64;
    let mut bytes =
        chosen.iter().map(|file| file.size).sum::<u64>() + if has_growing { GROWTH } else { 0 };
    if let Some(text) = &instructions {
        files += 1;
        bytes += text.len() as u64;
    }
    if files == 0 && !has_project {
        return Err(MoveError::NothingChosen);
    }
    if files > rules::MOST_FILES as u64 {
        return Err(MoveError::TooMuch);
    }
    chosen.sort_by_cached_key(|file| {
        let is_conversation = matches!(file.kind, Kind::Conversation | Kind::Work);
        (is_conversation, file.unit.clone(), file.path.clone())
    });

    let mut batches: Vec<Vec<Planned>> = vec![Vec::new()];
    // The instructions are in the first one.
    let mut room = Room::new(instructions.as_ref().map(|text| text.len() as u64));
    let mut rest = chosen.into_iter().peekable();
    while let Some(file) = rest.next() {
        let mut together = vec![file];
        while together[0].kind == Kind::Skill
            && rest
                .peek()
                .is_some_and(|next| next.unit == together[0].unit)
        {
            together.extend(rest.next());
        }
        let size = together.iter().map(|file| file.size).sum();
        if together.len() > rules::MOST_BUNDLE_FILES
            || (together.len() > 1 && size > rules::MOST_FILE)
        {
            return Err(MoveError::TooMuch);
        }
        if !room.takes(together.len(), size) {
            batches.push(Vec::new());
            room = Room::new(None);
            room.takes(together.len(), size);
        }
        batches
            .last_mut()
            .expect("there is always one")
            .append(&mut together);
    }
    if batches.len() > rules::MOST_BUNDLES as usize {
        return Err(MoveError::TooMuch);
    }
    Ok(Plan {
        files,
        bytes,
        batches,
        agreed,
        with_key: BTreeSet::new(),
        instructions,
        project: None,
    })
}

struct Room {
    files: usize,
    bytes: u64,
}

impl Room {
    fn new(instructions: Option<u64>) -> Self {
        Room {
            files: usize::from(instructions.is_some()),
            bytes: instructions.unwrap_or(0),
        }
    }

    /// Whether so much more fits in. The first always does.
    fn takes(&mut self, files: usize, bytes: u64) -> bool {
        let fits =
            self.files + files <= rules::MOST_BUNDLE_FILES && self.bytes + bytes <= BUNDLE_BYTES;
        if fits || self.files == 0 {
            self.files += files;
            self.bytes += bytes;
            return true;
        }
        false
    }
}

/// Files to which Claude Code only adds lines. They go up to their last whole
/// line, and no further than what was seen when they were chosen.
pub fn is_cut(path: &str) -> bool {
    path.starts_with("projects/") && path.ends_with(".jsonl")
}

#[cfg(test)]
pub(super) fn divided(
    files: Vec<Planned>,
    instructions: Option<String>,
) -> Result<Plan, MoveError> {
    divide(files, BTreeMap::new(), instructions, false)
}
