//! What is shown of the things that could be copied: titles of conversations,
//! names of what is set up besides, what a skill brings.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{BufRead, BufReader, Read};

use base64::Engine;
use serde_json::Value;

use super::brings::{self, Word, Words};
use super::doubt;
use super::error::MoveError;
use super::inside::{self, broken, read_all, Inside};
use super::keys;
use super::listing::Listing;
use super::rules::{shown, Kind, Place, Why};

// ── conversations ────────────────────────────────────────────────────────────

/// For each conversation: its beginning and end, packed, and the names of its
/// plans, which can be anywhere in it.
const ENDS: &str = r#"
cd "$H/.claude" 2>/dev/null || exit 4
input "$3"
{
  printf '%s\n' "$names" | while IFS= read -r p; do
    [ -f "$p" ] && [ ! -L "$p" ] || continue
    printf '%s\t' "$p"
    { head -c 131072 "$p"; echo; tail -c 131072 "$p"; } 2>/dev/null | gzip -1 | base64 -w0
    printf '\t'
    grep -aoE '"slug":"[A-Za-z0-9_-]{1,200}"' "$p" 2>/dev/null | sort -u | head -n 101 | tr '\n' ' '
    echo
  done
  echo end
} | gzip -1
"#;

const MOST_ENDS: u64 = 2 * 131_072 + 1;
/// Packed and in base64, never longer than this.
const MOST_LINE: u64 = 1 << 20;
/// Of one conversation. The script sends one more, by which it is known.
const MOST_PLANS: usize = 100;
/// Of all that is kept of all conversations, in bytes.
const MOST_TOLD: usize = 64 << 20;

/// What a conversation says of itself. Claude Code describes these files
/// nowhere, so nothing here has to be there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    pub title: Option<String>,
    /// Its last time, as it is written there.
    pub last: Option<String>,
    /// Where Claude was started.
    pub cwd: Option<String>,
    /// Made by `claude -p`, as scheduled tasks are.
    pub scripted: bool,
    pub plans: BTreeSet<String>,
    /// It names more plans than are looked for.
    pub has_more_plans: bool,
}

impl Told {
    fn size(&self) -> usize {
        let texts = [&self.title, &self.last, &self.cwd].into_iter().flatten();
        texts.map(String::len).sum::<usize>()
            + self.plans.iter().map(|plan| plan.len() + 64).sum::<usize>()
            + 256
    }
}

/// By unit. Those that are gone meanwhile are missing.
pub async fn conversations(
    inside: &Inside,
    units: Vec<String>,
) -> Result<BTreeMap<String, Told>, MoveError> {
    if units.is_empty() {
        return Ok(BTreeMap::new());
    }
    // Their names have no new line: `rules` takes only letters, digits and `-`.
    let input: String = units.iter().map(|unit| format!("{unit}.jsonl\n")).collect();
    let arguments = [input.len().to_string()];
    let read = move |from: &mut dyn Read| {
        let mut units: HashSet<String> = units.into_iter().collect();
        let mut found = BTreeMap::new();
        let mut kept = 0;
        let mut from = BufReader::new(from);
        loop {
            let mut line = Vec::new();
            from.by_ref()
                .take(MOST_LINE)
                .read_until(b'\n', &mut line)
                .map_err(broken)?;
            if line == b"end\n" {
                return Ok(found);
            }
            if line.is_empty() {
                return Err(MoveError::Interrupted);
            }
            let line = String::from_utf8(line).map_err(|_| MoveError::Unexpected)?;
            let mut parts = line.trim_end().splitn(3, '\t');
            let unit = parts
                .next()
                .and_then(|path| path.strip_suffix(".jsonl"))
                .unwrap_or("");
            // One that was not asked for, or came before.
            if !units.remove(unit) {
                return Err(MoveError::Unexpected);
            }
            let ends = parts.next().unwrap_or("");
            let ends = base64::engine::general_purpose::STANDARD
                .decode(ends)
                .unwrap_or_default();
            let mut text = Vec::new();
            // As far as it can be read.
            let _ = flate2::read::GzDecoder::new(&ends[..])
                .take(MOST_ENDS)
                .read_to_end(&mut text);
            let mut told = told(&text);
            for (number, plan) in parts.next().unwrap_or("").split_whitespace().enumerate() {
                let plan = plan
                    .strip_prefix("\"slug\":\"")
                    .and_then(|plan| plan.strip_suffix('"'))
                    .filter(|plan| plan.len() <= 200)
                    .ok_or(MoveError::Unexpected)?;
                match number {
                    ..MOST_PLANS => _ = told.plans.insert(plan.to_string()),
                    MOST_PLANS => told.has_more_plans = true,
                    _ => return Err(MoveError::Unexpected),
                }
            }
            kept += told.size();
            if kept > MOST_TOLD {
                return Err(MoveError::TooManyFiles);
            }
            found.insert(unit.to_string(), told);
        }
    };
    Ok(inside
        .run(ENDS, &arguments, input.into_bytes(), read)
        .await?
        .0)
}

/// As `about` in the program of the system does it.
pub fn told(text: &[u8]) -> Told {
    let mut first = None;
    let mut cwd = None;
    let mut entrypoint = None;
    let mut last: [Option<String>; 5] = Default::default();
    const LAST: [&str; 5] = [
        "customTitle",
        "agentName",
        "aiTitle",
        "summary",
        "timestamp",
    ];
    for line in text.split(|byte| *byte == b'\n') {
        let Ok(Value::Object(said)) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let text_of = |key: &str| {
            said.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(String::from)
        };
        cwd = cwd.or_else(|| text_of("cwd"));
        entrypoint = entrypoint.or_else(|| text_of("entrypoint"));
        first = first.or_else(|| first_words(&said));
        for (key, last) in LAST.iter().zip(&mut last) {
            *last = text_of(key).or(last.take());
        }
    }
    let [custom, agent, ai, summary, time] = last;
    Told {
        title: [custom, agent, ai, summary, first]
            .into_iter()
            .flatten()
            // Before it is cut: a part of a token would not be known as one.
            .map(|title| shown(&keys::blanked(&shown(&title, usize::MAX)), 120))
            .find(|title| !title.is_empty()),
        // Digits, `-`, `:`, `T`, `.` and `Z`, or nothing.
        last: time
            .filter(|time| chrono::DateTime::parse_from_rfc3339(time).is_ok() && time.len() <= 40),
        cwd: cwd
            .filter(|cwd| cwd.starts_with('/') && cwd.len() <= 1000 && shown(cwd, 1000) == *cwd),
        scripted: entrypoint.as_deref() == Some("sdk-cli"),
        plans: BTreeSet::new(),
        has_more_plans: false,
    }
}

fn first_words(said: &serde_json::Map<String, Value>) -> Option<String> {
    if said.get("type")?.as_str()? != "user"
        || said.get("isMeta").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let content = said.get("message")?.get("content")?;
    let text = match content {
        Value::Array(parts) => parts
            .iter()
            .find(|part| part["type"] == "text")?
            .get("text")?,
        text => text,
    };
    text.as_str()
        .filter(|text| !text.is_empty())
        .map(String::from)
}

// ── what is set up besides ───────────────────────────────────────────────────

/// Only names leave the container: the files that they are in have keys, so
/// `jq` takes them out there.
const NAMES: &str = r#"
one() { if [ -f "$3" ]; then printf '%s\t' "$1"; timeout 60 jq -c "$2" "$3" 2>/dev/null; printf '\0'; fi; }
{
  if command -v jq >/dev/null; then
    one mcp '[(.mcpServers? // {} | keys[]?), (.projects? // {} | .[]? | .mcpServers? // {} | keys[]?)]' "$H/.claude.json"
    for f in "$2/.mcp.json" "$2"/*/.mcp.json; do
      one mcp '(.mcpServers? // {}) | keys' "$f"
    done
    one plugin '(.enabledPlugins? // {}) | keys' "$H/.claude/settings.json"
    one plugin '(.plugins? // {}) | keys' "$H/.claude/plugins/installed_plugins.json"
    one market '[.items? // {} | .[]? | .path? | strings]' "$H/.claude/triple-c/marketplace/state.json"
  else
    printf 'nothing\t\0'
  fi
  for d in /opt/mission-control/.claude/skills/* "$H"/mission-control/.claude/skills/* /opt/triple-c-skills/*; do
    if [ -d "$d" ]; then printf 'ours\t%s\0' "${d##*/}"; fi
  done
  printf 'end\0'
} | gzip -1
"#;

const MOST_NAMES_TEXT: usize = 8 << 20;
const MOST_SHOWN: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// None if they could not be read.
    pub mcp_servers: Option<BTreeSet<String>>,
    pub plugins: Option<BTreeSet<String>>,
    /// How many more there are of the two than are told of.
    pub more: [u64; 2],
    /// Units that the marketplace has put there.
    pub market: BTreeSet<String>,
    /// Units that Triple-C puts there at each start.
    pub ours: BTreeSet<String>,
}

pub async fn names(inside: &Inside) -> Result<Names, MoveError> {
    Ok(inside.run(NAMES, &[], Vec::new(), parse_names).await?.0)
}

fn parse_names(from: &mut dyn Read) -> Result<Names, MoveError> {
    let text = read_all(from, MOST_NAMES_TEXT)?;
    let text = String::from_utf8_lossy(&text);
    let mut found = Names {
        mcp_servers: Some(BTreeSet::new()),
        plugins: Some(BTreeSet::new()),
        ..Names::default()
    };
    // Also in a container that is too old to have them where we look.
    found.ours.insert("skills/pia-vpn".to_string());
    let mut is_whole = false;
    for record in text.split('\0') {
        if record == "end" {
            is_whole = true;
            break;
        }
        let Some((kind, value)) = record.split_once('\t') else {
            break;
        };
        if kind == "ours" {
            found.ours.insert(format!("skills/{value}"));
            continue;
        }
        let names: Option<Vec<String>> = serde_json::from_str(value.trim()).ok();
        let (into, more) = match kind {
            "mcp" => (&mut found.mcp_servers, &mut found.more[0]),
            "plugin" => (&mut found.plugins, &mut found.more[1]),
            "market" => {
                let below = |path: &String| {
                    path.split_once("/.claude/")
                        .map(|(_, below)| below.trim_end_matches('/').to_string())
                };
                found
                    .market
                    .extend(names.unwrap_or_default().iter().filter_map(below));
                continue;
            }
            _ => {
                (found.mcp_servers, found.plugins) = (None, None);
                continue;
            }
        };
        match names {
            Some(names) => {
                if let Some(into) = into {
                    let names = names
                        .iter()
                        .map(|name| shown(name, 100))
                        .filter(|name| !name.is_empty());
                    for name in names {
                        if into.len() < MOST_SHOWN || into.contains(&name) {
                            into.insert(name);
                        } else {
                            *more += 1;
                        }
                    }
                }
            }
            None => *into = None,
        }
    }
    if is_whole {
        Ok(found)
    } else {
        Err(MoveError::Interrupted)
    }
}

// ── own skills, agents and commands ──────────────────────────────────────────

/// Whether a file of a skill, an agent or a command is read for what it brings.
pub fn is_read(kind: Kind, path: &str) -> bool {
    match kind {
        Kind::Skill => path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("skill.md")),
        Kind::Agent | Kind::Command => true,
        _ => false,
    }
}

/// See [`keys::is_doubtful`]. For the files of skills.
pub fn is_doubtful(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    keys::is_doubtful(&parts)
}

/// The file without which nothing of it has a use.
pub fn is_main(kind: Kind, unit: &str, path: &str) -> bool {
    is_read(kind, path) && (kind != Kind::Skill || path.len() == unit.len() + "/SKILL.md".len())
}

/// Takes the skills, agents and commands out that Triple-C or its marketplace
/// brought, which come back by themselves or are installed again, and folders
/// in `skills` that are none. What it took are the names.
pub fn only_own(listing: &mut Listing, names: &Names) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut taken = (BTreeSet::new(), BTreeSet::new());
    let skills: HashSet<String> = listing
        .files
        .iter()
        .filter(|(path, file)| {
            file.place.kind == Kind::Skill && is_main(Kind::Skill, &file.place.unit, path)
        })
        .map(|(_, file)| file.place.unit.clone())
        .collect();
    let all: Vec<String> = listing
        .files
        .iter()
        .filter(|(_, file)| matches!(file.place.kind, Kind::Skill | Kind::Agent | Kind::Command))
        .map(|(path, _)| path.clone())
        .collect();
    for path in all {
        let file = &listing.files[&path];
        let (unit, size) = (file.place.unit.clone(), file.size);
        if names.ours.contains(&unit) {
            taken.0.insert(shown(&unit, 300));
        } else if names.market.contains(&unit) {
            taken.1.insert(shown(&unit, 300));
        } else if file.place.kind == Kind::Skill && !skills.contains(&unit) {
            listing.leave(Why::Unknown, &path, size);
        } else {
            continue;
        }
        listing.files.remove(&path);
    }
    taken
}

/// What was found in the files of a skill, an agent or a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Looked {
    pub brings: Words,
    /// Files in which nobody has looked for keys: they are large, or many.
    pub not_looked: u64,
}

/// In all skills together, so much is read to look for keys.
const MOST_LOOKED: u64 = 64 << 20;

/// Reads these, by unit: `wanted` says which are asked for. Files with a key
/// in them are taken out of the listing, and with its main file a skill.
pub async fn look_into(
    inside: &Inside,
    listing: &mut Listing,
    wanted: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, Looked>, MoveError> {
    let mut found: BTreeMap<String, Looked> = BTreeMap::new();
    let mut read = BTreeMap::new();
    let mut size = 0;
    // The name is one of keys, and nobody can say that there is none in it.
    let mut unsure = Vec::new();
    for (path, file) in &listing.files {
        let is_own = matches!(file.place.kind, Kind::Skill | Kind::Agent | Kind::Command);
        if !is_own || !wanted(&file.place.unit) {
            continue;
        }
        let looked = found.entry(file.place.unit.clone()).or_default();
        let is_read = is_read(file.place.kind, path);
        let is_looked = file.size <= keys::MOST_READ as u64 && size + file.size <= MOST_LOOKED;
        let is_doubtful = file.place.kind == Kind::Skill && is_doubtful(path);
        if is_doubtful && !(is_looked && file.size <= keys::MOST_DOUBTED) {
            unsure.push(path.clone());
            continue;
        }
        if is_read {
            // Until it has been read.
            looked.brings.insert(Word::Unclear);
        }
        if is_looked {
            size += file.size;
        } else {
            looked.not_looked += 1;
        }
        if is_read || is_looked {
            read.insert(path.clone(), file.place.clone());
        }
    }
    let (mut words, mut missing, mut bad, mut packed) = (Vec::new(), read, Vec::new(), Vec::new());
    if !missing.is_empty() {
        let (input, arguments) = inside::names(missing.keys().map(String::as_str));
        let go_through = move |from: &mut dyn Read| {
            let most = missing.len();
            inside::read_archive(from, most, |head, content| {
                // One that was not asked for, or came before.
                let place = missing.remove(&head.path).ok_or(MoveError::Unexpected)?;
                let mut beginning = Vec::new();
                content
                    .take(brings::MOST_READ.max(keys::MOST_READ) as u64)
                    .read_to_end(&mut beginning)
                    .map_err(broken)?;
                let is_packed = keys::is_packed(&beginning);
                if is_doubtful(&head.path) && !doubt::is_text(&beginning) {
                    unsure.push(head.path);
                    return Ok(());
                }
                if keys::in_text(&beginning)
                    || (is_doubtful(&head.path) && !doubt::is_clear(&beginning))
                {
                    bad.push(head.path);
                    return Ok(());
                }
                if is_packed && head.size <= keys::MOST_READ as u64 {
                    packed.push(place.unit.clone());
                }
                if is_read(place.kind, &head.path) {
                    let one = brings::in_file(&beginning, head.size, place.kind == Kind::Agent);
                    words.push((place.unit, one));
                }
                Ok(())
            })?;
            Ok((words, missing, bad, packed, unsure))
        };
        (words, missing, bad, packed, unsure) = inside
            .run(inside::PACK, &arguments, input, go_through)
            .await?
            .0;
    }

    for unit in packed {
        if let Some(looked) = found.get_mut(&unit) {
            looked.not_looked += 1;
        }
    }
    // One that could not be read was not looked into either.
    unsure.extend(missing.keys().filter(|path| is_doubtful(path)).cloned());
    for path in unsure {
        listing.leave_out(&path, Why::Key);
    }
    let mut without_main = HashSet::new();
    for path in bad {
        if let Some(Place { kind, unit }) = listing.leave_out(&path, Why::HasKey) {
            if is_main(kind, &unit, &path) {
                found.remove(&unit);
                // The others have no other files.
                if kind == Kind::Skill {
                    without_main.insert(unit);
                }
            }
        }
    }
    if !without_main.is_empty() {
        let rest: Vec<String> = listing
            .files
            .iter()
            .filter(|(_, file)| without_main.contains(&file.place.unit))
            .map(|(path, _)| path.clone())
            .collect();
        for path in rest {
            listing.leave_out(&path, Why::HasKey);
        }
    }

    let mut clear: BTreeMap<String, Words> = BTreeMap::new();
    for (unit, one) in words {
        clear.entry(unit).or_default().extend(one);
    }
    // A file that could not be read stays unclear.
    let unclear: HashSet<String> = missing
        .into_iter()
        .filter(|(path, place)| is_read(place.kind, path))
        .map(|(_, place)| place.unit)
        .collect();
    for file in listing.files.values() {
        if file.run && file.place.kind == Kind::Skill {
            if let Some(looked) = found.get_mut(&file.place.unit) {
                looked.brings.insert(Word::Programs);
            }
        }
    }
    for (unit, looked) in &mut found {
        if let Some(clear) = clear.get(unit) {
            if !unclear.contains(unit) {
                looked.brings.remove(&Word::Unclear);
            }
            looked.brings.extend(clear);
        }
    }
    Ok(found)
}
