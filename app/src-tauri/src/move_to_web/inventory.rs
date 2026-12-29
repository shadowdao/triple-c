//! What there is in a project, and what of it is not copied, for the page.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::Serialize;

use super::about::{self, Names, Told};
use super::brings::Words;
use super::error::MoveError;
use super::git::{self, Repository};
use super::inside::Inside;
use super::listing::{Left, Listing};
use super::rules::{shown, Kind, Why};

/// Of the newest of these the titles are read. Others are listed without.
const MOST_READ: usize = 3_000;

/// All names and texts in it but those of the environment come from the
/// container: they are cut and cleaned, and have to be shown as text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Inventory {
    /// The newest first.
    pub conversations: Vec<Conversation>,
    pub memory: Vec<Memory>,
    pub skills: Vec<Own>,
    pub agents: Vec<Own>,
    pub commands: Vec<Own>,
    /// Bytes of the project's instructions in the app, if it has any.
    pub instructions: Option<u64>,
    pub not_copied: NotCopied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conversation {
    /// `projects/FOLDER/UUID`, by which it is chosen.
    pub name: String,
    pub title: Option<String>,
    pub last: Option<String>,
    /// When its file was last written to, in seconds since 1970.
    pub time: u64,
    pub cwd: Option<String>,
    /// Made by `claude -p`, as scheduled tasks are. Claude Code does not list those.
    pub scripted: bool,
    pub bytes: u64,
    /// Subagents and long outputs.
    pub work: Amount,
    /// The plans that come with it.
    pub plans: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Amount {
    pub files: u64,
    pub bytes: u64,
}

impl Amount {
    fn add(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Memory {
    /// The folder of Claude Code that it belongs to.
    pub folder: String,
    pub amount: Amount,
}

/// A skill, an agent or a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Own {
    pub name: String,
    pub amount: Amount,
    /// What it can run or allow. **Has to be shown, and a yes got for it**,
    /// before anything is sent; the yes comes back as [`super::plan::Yes`].
    pub brings: Words,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotCopied {
    /// Names of environment variables, never their values.
    pub environment: Vec<String>,
    /// None if they could not be read.
    pub mcp_servers: Option<Vec<String>>,
    pub plugins: Option<Vec<String>>,
    /// Skills that Triple-C itself installs, and what is from its marketplace.
    pub from_triple_c: Vec<String>,
    pub from_marketplace: Vec<String>,
    /// None if it could not be found out.
    pub repositories: Option<Vec<Repository>>,
    /// Plans that belong to no conversation that is there.
    pub other_plans: Vec<String>,
    /// All other files in `~/.claude`.
    pub left: BTreeMap<Why, Left>,
    /// Some folder could not be read, so there may be more.
    pub is_incomplete: bool,
}

/// What of the project the app knows itself.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub instructions: Option<String>,
    pub environment: Vec<String>,
}

/// What may go in the end: without what Triple-C and the marketplace brought.
pub struct Found {
    pub listing: Listing,
    pub names: Names,
    from_triple_c: BTreeSet<String>,
    from_marketplace: BTreeSet<String>,
}

pub async fn find(inside: &Inside) -> Result<Found, MoveError> {
    let (listing, names) = tokio::join!(Listing::read(inside), about::names(inside));
    let (mut listing, names) = (listing?, names?);
    let (from_triple_c, from_marketplace) = about::only_own(&mut listing, &names);
    Ok(Found {
        listing,
        names,
        from_triple_c,
        from_marketplace,
    })
}

pub async fn look(inside: &Inside, known: &Known) -> Result<Inventory, MoveError> {
    let (found, repositories) = tokio::join!(find(inside), git::repositories(inside));
    let Found {
        listing,
        names,
        from_triple_c,
        from_marketplace,
    } = found?;
    let newest = {
        let mut all: Vec<(u64, &str)> = main_files(&listing)
            .map(|(unit, _, time)| (time, unit))
            .collect();
        all.sort_unstable_by(|one, other| other.cmp(one));
        all.into_iter()
            .take(MOST_READ)
            .map(|(_, unit)| unit.to_string())
            .collect()
    };
    let (told, brought) = tokio::join!(
        about::conversations(inside, newest),
        about::brought(inside, &listing, |_| true)
    );
    let (mut told, brought) = (told?, brought?);

    let mut all: Vec<Conversation> = Vec::new();
    let mut amounts: BTreeMap<(&str, Kind), Amount> = BTreeMap::new();
    for file in listing.files.values() {
        amounts
            .entry((&file.place.unit, file.place.kind))
            .or_default()
            .add(file.size);
    }
    let mut used = HashSet::new();
    for (unit, _, time) in main_files(&listing) {
        let Told {
            title,
            last,
            cwd,
            scripted,
            plans,
        } = told.remove(unit).unwrap_or_default();
        let plans: Vec<String> = plans_of(&listing, &plans).map(String::from).collect();
        used.extend(plans.iter().cloned());
        all.push(Conversation {
            name: unit.to_string(),
            title,
            last,
            time,
            cwd,
            scripted,
            bytes: amounts[&(unit, Kind::Conversation)].bytes,
            work: amounts
                .get(&(unit, Kind::Work))
                .copied()
                .unwrap_or_default(),
            plans,
        });
    }
    all.sort_by(|one, other| {
        other
            .time
            .cmp(&one.time)
            .then_with(|| one.name.cmp(&other.name))
    });

    let own = |kind| {
        amounts
            .iter()
            .filter(|((_, other), _)| *other == kind)
            .map(|((unit, _), amount)| Own {
                name: unit.to_string(),
                amount: *amount,
                brings: brought.get(*unit).cloned().unwrap_or_default(),
            })
            .collect()
    };
    let list = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>();
    Ok(Inventory {
        conversations: all,
        memory: amounts
            .iter()
            .filter(|((_, kind), _)| *kind == Kind::Memory)
            .map(|((unit, _), amount)| Memory {
                folder: unit.split('/').nth(1).unwrap_or("").to_string(),
                amount: *amount,
            })
            .collect(),
        skills: own(Kind::Skill),
        agents: own(Kind::Agent),
        commands: own(Kind::Command),
        instructions: known.instructions.as_ref().map(|text| text.len() as u64),
        not_copied: NotCopied {
            environment: known.environment.clone(),
            mcp_servers: names.mcp_servers.map(list),
            plugins: names.plugins.map(list),
            from_triple_c: list(from_triple_c),
            from_marketplace: list(from_marketplace),
            repositories: repositories.ok(),
            other_plans: listing
                .files
                .iter()
                .filter(|(path, file)| file.place.kind == Kind::Plan && !used.contains(*path))
                .map(|(path, _)| shown(path, 300))
                .collect(),
            is_incomplete: listing.is_incomplete,
            left: listing.left,
        },
    })
}

/// Unit, size and time of each conversation.
pub fn main_files(listing: &Listing) -> impl Iterator<Item = (&str, u64, u64)> {
    listing.files.iter().filter_map(|(path, file)| {
        (file.place.kind == Kind::Conversation
            && path.len() == file.place.unit.len() + ".jsonl".len())
        .then_some((file.place.unit.as_str(), file.size, file.time))
    })
}

/// The files of plans that conversations name: `SLUG.md`, and those of their
/// subagents, `SLUG-agent-ID.md`.
pub fn plans_of<'a>(
    listing: &'a Listing,
    slugs: &'a BTreeSet<String>,
) -> impl Iterator<Item = &'a str> {
    listing
        .files
        .iter()
        .filter(|(_, file)| file.place.kind == Kind::Plan)
        .filter_map(|(path, _)| {
            let name = path.strip_prefix("plans/")?.strip_suffix(".md")?;
            let slug = name.find("-agent-").map(|end| &name[..end]).unwrap_or(name);
            (slugs.contains(name) || slugs.contains(slug)).then_some(path.as_str())
        })
}
