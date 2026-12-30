//! Links, and what can run something by itself. Both are looked at in the
//! folders **as they will be in the system**, by the same rules as the program
//! there (`follow_links` and `runs_of` in `triple-c-files`), which refuses the
//! whole copy for one link that is not as it has to be.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;

/// The kernel follows no more. What comes after those is still looked at, as
/// programs that work out a path themselves go on.
const MOST_HOPS: usize = 40;
/// Parts of paths, for all links together.
const MOST_STEPS: usize = 20_000_000;

/// A link as it is written in the system: an absolute one into its own folder
/// becomes a relative one. None if it leads elsewhere.
pub fn relative(link: &str, to: &str, workspace: &str) -> Option<String> {
    if !to.starts_with('/') {
        return Some(to.to_string());
    }
    let top = link.split('/').next()?;
    let mut parts = to.split('/').filter(|part| !matches!(*part, "" | "."));
    let own = workspace.split('/').filter(|part| !part.is_empty());
    for wanted in own.chain([top]) {
        if parts.next()? != wanted {
            return None;
        }
    }
    let up = link.matches('/').count().checked_sub(1)?;
    let all: Vec<&str> = std::iter::repeat_n("..", up).chain(parts).collect();
    Some(if all.is_empty() {
        ".".to_string()
    } else {
        all.join("/")
    })
}

/// Where each link leads: to a path without links in it, or None if nothing is
/// there. **One that leaves its folder at any point of its way is an error**, also if
/// it comes back.
pub fn follow(
    links: &BTreeMap<String, String>,
    files: &HashSet<String>,
    folders: &HashSet<String>,
) -> Result<HashMap<String, Option<String>>, BTreeSet<String>> {
    let mut leads = HashMap::new();
    let mut out = BTreeSet::new();
    let mut steps = 0;
    for (link, to) in links {
        let mut at: Vec<&str> = link.split('/').collect();
        at.pop();
        let mut rest: Vec<&str> = to.split('/').rev().collect();
        let (mut hops, mut is_there, mut is_out) = (1, true, false);
        while let Some(part) = rest.pop() {
            steps += 1;
            if steps > MOST_STEPS {
                return Err(links.keys().cloned().collect());
            }
            match part {
                "" | "." => continue,
                ".." if at.len() == 1 => {
                    is_out = true;
                    break;
                }
                ".." => {
                    at.pop();
                    continue;
                }
                _ => {}
            }
            at.push(part);
            let path = at.join("/");
            if let Some(next) = links.get(&path) {
                hops += 1;
                if hops <= MOST_HOPS {
                    at.pop();
                    rest.extend(next.split('/').rev());
                    continue;
                }
            }
            is_there =
                is_there && (folders.contains(&path) || (rest.is_empty() && files.contains(&path)));
        }
        if is_out {
            out.insert(link.clone());
        } else {
            leads.insert(link.clone(), is_there.then(|| at.join("/")));
        }
    }
    if out.is_empty() {
        Ok(leads)
    } else {
        Err(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Word {
    ClaudeSettings,
    Mcp,
    VscodeTasks,
    Envrc,
    /// `mise.toml`, which can set variables and run commands.
    Mise,
    CodeWorkspace,
    BareRepository,
    ClaudeSkill,
    ClaudeAgent,
    ClaudeCommand,
}

/// A file of a skill, an agent or a command in the project. Whether it needs a yes is
/// seen in the file itself, as with those of the person.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InClaude {
    pub word: Word,
    pub path: String,
    /// The file that is meant, if `path` is a link.
    pub real: String,
}

impl InClaude {
    /// Claude Code reads it, so what is written in it counts.
    pub fn is_text(&self) -> bool {
        let last = self.path.rsplit('/').next().unwrap_or("").to_lowercase();
        match self.word {
            Word::ClaudeSkill => last == "skill.md",
            _ => last.ends_with(".md"),
        }
    }
}

/// All that is in `skills`, `agents` or `commands` of a `.claude`, also behind links
/// (`in_claude` in `triple-c-files`).
pub fn in_claude(
    files: &HashSet<String>,
    folders: &HashSet<String>,
    leads: &HashMap<String, Option<String>>,
) -> BTreeSet<InClaude> {
    let last = |path: &str| path.rsplit('/').next().unwrap_or("").to_string();
    let to_folder = |link: &String| leads.get(link)?.as_ref().filter(|to| folders.contains(*to));
    let mut by_path: Vec<&String> = leads.keys().collect();
    by_path.sort_unstable();
    let real = folders.iter().filter(|path| last(path) == ".claude");
    let linked = by_path.iter().filter(|link| last(link) == ".claude");
    let claude: BTreeSet<&String> = real
        .chain(linked.filter_map(|link| to_folder(link)))
        .collect();
    let mut found = BTreeSet::new();
    for (name, word) in [
        ("skills", Word::ClaudeSkill),
        ("agents", Word::ClaudeAgent),
        ("commands", Word::ClaudeCommand),
    ] {
        let is_in = |tops: &HashSet<String>, path: &str| {
            std::iter::successors(Some(path), |path| Some(path.rsplit_once('/')?.0))
                .any(|above| tops.contains(above))
        };
        let mut tops: HashSet<String> = HashSet::new();
        let mut todo: Vec<String> = claude
            .iter()
            .filter_map(|above| {
                let path = format!("{above}/{name}");
                match leads.contains_key(&path) {
                    true => to_folder(&path).cloned(),
                    false => folders.contains(&path).then_some(path),
                }
            })
            .collect();
        while let Some(top) = todo.pop() {
            if is_in(&tops, &top) {
                continue;
            }
            let front = format!("{top}/");
            let start = by_path.partition_point(|link| **link < front);
            let below = by_path[start..].iter();
            let below = below.take_while(|link| link.starts_with(&front));
            todo.extend(below.filter_map(|link| to_folder(link).cloned()));
            tops.insert(top);
        }
        if tops.is_empty() {
            continue;
        }
        let linked = leads
            .iter()
            .filter_map(|(link, to)| Some((link, to.as_ref().filter(|to| files.contains(*to))?)));
        found.extend(
            files
                .iter()
                .map(|path| (path, path))
                .chain(linked)
                .filter(|(path, _)| !path.contains("/.git/") && is_in(&tops, path))
                .map(|(path, real)| InClaude {
                    word,
                    path: path.clone(),
                    real: real.clone(),
                }),
        );
    }
    found
}

/// What can run something by itself, by its path alone. What a link leads to is there
/// under the name of the link too.
pub fn runs(
    files: &HashSet<String>,
    folders: &HashSet<String>,
    leads: &HashMap<String, Option<String>>,
) -> BTreeSet<(Word, String)> {
    let mut paths: HashSet<String> = files.iter().chain(leads.keys()).cloned().collect();
    let behind: Vec<String> = leads
        .iter()
        .filter_map(|(link, lead)| Some((link, lead.as_ref()?)))
        .filter(|(_, lead)| folders.contains(*lead))
        .flat_map(|(link, lead)| {
            ["settings.json", "settings.local.json", "tasks.json"]
                .into_iter()
                .filter(|name| paths.contains(&format!("{lead}/{name}")))
                .map(|name| format!("{link}/{name}"))
                .collect::<Vec<_>>()
        })
        .collect();
    paths.extend(behind);
    let mut found = BTreeSet::new();
    let has = |path: String| paths.contains(&path) || folders.contains(&path);
    // In a `.git` it is only a branch that is called so.
    for path in paths.iter().filter(|path| !path.contains("/.git/")) {
        let (above, last) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = above.rsplit('/').next().unwrap_or("");
        let word = match (folder, last) {
            (".claude", "settings.json" | "settings.local.json") => Word::ClaudeSettings,
            (_, ".mcp.json") => Word::Mcp,
            (".vscode", "tasks.json") => Word::VscodeTasks,
            (_, ".envrc") => Word::Envrc,
            (_, "mise.toml" | ".mise.toml") => Word::Mise,
            (_, name) if name.ends_with(".code-workspace") => Word::CodeWorkspace,
            // More than git takes for a repository, and never less.
            (_, "HEAD") if !above.is_empty() => {
                let is_whole = has(format!("{above}/objects")) && has(format!("{above}/refs"));
                if !is_whole && !has(format!("{above}/commondir")) {
                    continue;
                }
                Word::BareRepository
            }
            _ => continue,
        };
        found.insert((word, path.clone()));
    }
    found
}
