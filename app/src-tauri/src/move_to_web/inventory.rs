//! What there is in a project, and what of it is not copied, for the page.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::Serialize;

use super::about::{self, Names, Told};
use super::brings::Words;
use super::error::MoveError;
use super::git::{self, Repository};
use super::inside::Inside;
use super::keys;
use super::listing::{AllBeside, Beside, Left, Listing};
use super::rules::{is_invisible, shown, Kind, Why};

/// Of the newest of these the titles are read. Others are listed without.
const MOST_READ: usize = 3_000;
/// Of one skill.
const MOST_FILES: usize = 1_000;

/// What goes to the page at most, of each list: so many things and bytes. A
/// container can have a million files. What is not listed cannot be chosen, so
/// it stays, and `unlisted` says how much that is.
const MOST_CONVERSATIONS: (usize, usize) = (10_000, 8 << 20);
const MOST_OWN: (usize, usize) = (1_000, 4 << 20);
const MOST_OTHERS: (usize, usize) = (500, 256 << 10);
/// Names of files, of all skills together.
const MOST_FILES_TEXT: usize = 2 << 20;

/// All names and texts in it but those of the environment come from the
/// container: they are cut and cleaned, and have to be shown as text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Inventory {
    /// The newest first.
    pub conversations: Vec<Conversation>,
    /// Of so many, the oldest, no title was read: there are too many.
    pub without_titles: u64,
    pub memory: Vec<Memory>,
    pub skills: Vec<Own>,
    pub agents: Vec<Own>,
    pub commands: Vec<Own>,
    /// Bytes of the project's instructions in the app, if it has any.
    pub instructions: Option<u64>,
    /// There is a key or a token in them: they need `knows` too.
    pub instructions_have_key: bool,
    pub unlisted: Unlisted,
    pub not_copied: NotCopied,
}

/// How many more there are than are in the lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Unlisted {
    /// The oldest.
    pub conversations: u64,
    pub skills: u64,
    pub agents: u64,
    pub commands: u64,
    /// These go all the same, with the others.
    pub memory: Amount,
    pub from_triple_c: u64,
    pub from_marketplace: u64,
    pub other_plans: u64,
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
    /// It names more plans than are looked for: some may stay.
    pub has_more_plans: bool,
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
    /// All of its files that go, below its name, if it is a skill: the first
    /// thousand, or fewer if there are many skills. `amount` says how many there are.
    pub files: Vec<String>,
    /// What is in its folder and stays, with the reason: **has to be shown**,
    /// because the skill may not work without it. A folder has a `/` behind it.
    pub stays: Vec<Beside>,
    /// How many more stay than are in `stays`.
    pub more_stay: u64,
    /// So many of its files are too large, or there were too many, to look for
    /// keys in them. They go.
    pub not_looked: u64,
    /// `U+0435` and so on: letters in its name that are not ASCII, and spaces
    /// in a row. The name can look like another one, so show them.
    pub unusual: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotCopied {
    /// Names of environment variables, never their values.
    pub environment: Vec<String>,
    /// None if they could not be read.
    pub mcp_servers: Option<Vec<String>>,
    pub plugins: Option<Vec<String>>,
    /// How many more there are than are named here.
    pub more_mcp_servers: u64,
    pub more_plugins: u64,
    pub more_repositories: u64,
    /// Skills that Triple-C itself installs, and what is from its marketplace.
    pub from_triple_c: Vec<String>,
    pub from_marketplace: Vec<String>,
    /// None if it could not be found out.
    pub repositories: Option<Vec<Repository>>,
    /// Plans that belong to no conversation that is there.
    pub other_plans: Vec<String>,
    /// All other files in `~/.claude`.
    pub left: BTreeMap<Why, Left>,
    /// Some folder could not be read, or Claude Code was told to use another
    /// one, so there may be more.
    pub is_incomplete: bool,
}

/// What of the project the app knows itself.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub instructions: Option<String>,
    pub environment: Vec<String>,
}

impl Known {
    pub fn has_key(&self) -> bool {
        let text = self.instructions.as_deref().unwrap_or("");
        text.as_bytes().chunks(keys::MOST_READ).any(keys::in_text)
    }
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

/// The variable that moves everything of Claude Code elsewhere.
const ELSEWHERE: &str = "CLAUDE_CONFIG_DIR";

pub async fn look(inside: &Inside, known: &Known) -> Result<Inventory, MoveError> {
    let (found, repositories) = tokio::join!(find(inside), git::repositories(inside));
    let Found {
        mut listing,
        names,
        from_triple_c,
        from_marketplace,
    } = found?;
    let mut looked = about::look_into(inside, &mut listing, |_| true).await?;
    let newest: Vec<String> = {
        let mut all: Vec<(u64, &str)> = main_files(&listing)
            .map(|(unit, _, time)| (time, unit))
            .collect();
        all.sort_unstable_by(|one, other| other.cmp(one));
        all.into_iter()
            .take(MOST_READ)
            .map(|(_, unit)| unit.to_string())
            .collect()
    };
    let with_titles = newest.len();
    let mut told = about::conversations(inside, newest).await?;

    let mut all: Vec<Conversation> = Vec::new();
    let mut amounts: BTreeMap<(&str, Kind), Amount> = BTreeMap::new();
    for file in listing.files.values() {
        amounts
            .entry((&file.place.unit, file.place.kind))
            .or_default()
            .add(file.size);
    }
    for (unit, _, time) in main_files(&listing) {
        let Told {
            title,
            last,
            cwd,
            scripted,
            plans,
            has_more_plans,
        } = told.remove(unit).unwrap_or_default();
        let plans: Vec<String> = plans_of(&listing, &plans).map(String::from).collect();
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
            has_more_plans,
        });
    }
    all.sort_by(|one, other| {
        other
            .time
            .cmp(&one.time)
            .then_with(|| one.name.cmp(&other.name))
    });
    // Those of conversations that are not listed belong to one, too.
    let used: HashSet<String> = all.iter().flat_map(|one| one.plans.clone()).collect();
    let mut unlisted = Unlisted {
        conversations: cut(&mut all, MOST_CONVERSATIONS).len() as u64,
        ..Unlisted::default()
    };
    let without_titles = all.len().saturating_sub(with_titles);

    let mut files: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut text = 0;
    for (path, file) in &listing.files {
        let unit = file.place.unit.as_str();
        if let (Kind::Skill, Some(name)) = (file.place.kind, path.get(unit.len() + 1..)) {
            let files = files.entry(unit).or_default();
            if files.len() < MOST_FILES && text < MOST_FILES_TEXT {
                text += name.len();
                files.push(name.to_string());
            }
        }
    }
    let mut own = |kind| {
        amounts
            .iter()
            .filter(|((_, other), _)| *other == kind)
            .map(|((unit, _), amount)| {
                let looked = looked.remove(*unit).unwrap_or_default();
                let AllBeside { names, more } =
                    listing.beside.get(*unit).cloned().unwrap_or_default();
                Own {
                    name: unit.to_string(),
                    amount: *amount,
                    brings: looked.brings,
                    files: files.remove(unit).unwrap_or_default(),
                    stays: names,
                    more_stay: more,
                    not_looked: looked.not_looked,
                    unusual: unusual(unit),
                }
            })
            .collect::<Vec<_>>()
    };
    let (mut skills, mut agents, mut commands) =
        (own(Kind::Skill), own(Kind::Agent), own(Kind::Command));
    unlisted.skills = cut(&mut skills, MOST_OWN).len() as u64;
    unlisted.agents = cut(&mut agents, MOST_OWN).len() as u64;
    unlisted.commands = cut(&mut commands, MOST_OWN).len() as u64;
    let mut memory: Vec<Memory> = amounts
        .iter()
        .filter(|((_, kind), _)| *kind == Kind::Memory)
        .map(|((unit, _), amount)| Memory {
            folder: unit.split('/').nth(1).unwrap_or("").to_string(),
            amount: *amount,
        })
        .collect();
    for Memory { amount, .. } in cut(&mut memory, MOST_OTHERS) {
        unlisted.memory.files += amount.files;
        unlisted.memory.bytes += amount.bytes;
    }
    let mut other_plans: Vec<String> = listing
        .files
        .iter()
        .filter(|(path, file)| file.place.kind == Kind::Plan && !used.contains(path.as_str()))
        .map(|(path, _)| shown(path, 300))
        .collect();
    unlisted.other_plans = cut(&mut other_plans, MOST_OTHERS).len() as u64;
    for left in listing.left.values_mut() {
        left.unnamed += cut(&mut left.names, MOST_OTHERS).len() as u64;
    }
    let mut from_triple_c: Vec<String> = from_triple_c.into_iter().collect();
    let mut from_marketplace: Vec<String> = from_marketplace.into_iter().collect();
    unlisted.from_triple_c = cut(&mut from_triple_c, MOST_OTHERS).len() as u64;
    unlisted.from_marketplace = cut(&mut from_marketplace, MOST_OTHERS).len() as u64;
    let (repositories, more_repositories) = match repositories {
        Ok((found, more)) => (Some(found), more),
        Err(_) => (None, 0),
    };
    let list = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>();
    Ok(Inventory {
        conversations: all,
        memory,
        without_titles: without_titles as u64,
        skills,
        agents,
        commands,
        instructions: known.instructions.as_ref().map(|text| text.len() as u64),
        instructions_have_key: known.has_key(),
        unlisted,
        not_copied: NotCopied {
            environment: known.environment.clone(),
            mcp_servers: names.mcp_servers.map(list),
            plugins: names.plugins.map(list),
            from_triple_c,
            from_marketplace,
            more_mcp_servers: names.more[0],
            more_plugins: names.more[1],
            more_repositories,
            repositories,
            other_plans,
            is_incomplete: listing.is_incomplete
                || known.environment.iter().any(|name| name == ELSEWHERE),
            left: listing.left,
        },
    })
}

/// Leaves so many of the first, and not more bytes of JSON. Gives the others.
pub(super) fn cut<T: Serialize>(list: &mut Vec<T>, (most, bytes): (usize, usize)) -> Vec<T> {
    let mut size = 0;
    let fits = list.iter().take(most).take_while(|one| {
        // A comma is between two.
        size += serde_json::to_string(one).map_or(usize::MAX / 2, |text| text.len() + 1);
        size <= bytes
    });
    let fits = fits.count();
    list.split_off(fits)
}

fn unusual(name: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut before = None;
    for c in name.chars() {
        let is_odd = !c.is_ascii() || is_invisible(c) || (c == ' ' && before == Some(' '));
        let code = format!("U+{:04X}", u32::from(c));
        if is_odd && found.len() < 20 && !found.contains(&code) {
            found.push(code);
        }
        before = Some(c);
    }
    found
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
    // This is asked for each conversation, so not all files each time.
    let plans = listing.files.range("plans/".to_string()..);
    plans
        .take_while(|(path, _)| path.starts_with("plans/"))
        .filter(|(_, file)| file.place.kind == Kind::Plan)
        .filter_map(|(path, _)| {
            let name = path.strip_prefix("plans/")?.strip_suffix(".md")?;
            let slug = name.find("-agent-").map(|end| &name[..end]).unwrap_or(name);
            (slugs.contains(name) || slugs.contains(slug)).then_some(path.as_str())
        })
}
