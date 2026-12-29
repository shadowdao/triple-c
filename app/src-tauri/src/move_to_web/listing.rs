//! Which files there are below `~/.claude`, and which of them may go.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read};

use serde::Serialize;

use super::error::MoveError;
use super::inside::{broken, Inside};
use super::keys::blanked_path;
use super::rules::{self, place_of, shown, Place, Why};

/// One record for each thing, ended by a NUL: kind, size, time, mode, number
/// of names, what it is on the disk, path. It ends with how `find` ended.
/// What is known to be large and to stay ([`PRUNED`]) is not gone through.
const LIST: &str = r#"
find --version 2>/dev/null | grep -q GNU || exit 3
{
  if cd -P "$H/.claude" 2>/dev/null; then
    F='%y\t%s\t%T@\t%m\t%n\t%D:%i\t%P\0'
    find . -mindepth 1 -ignore_readdir_race \
      \( -path ./plugins -o -path ./file-history -o -path ./paste-cache -o -path ./image-cache \
         -o -path ./shell-snapshots -o -path ./cache -o -path ./debug -o -path ./telemetry \
         -o -path ./downloads -o -path ./.triple-c-moves \) -prune -printf "$F" \
      -o -printf "$F" 2>/dev/null
    printf 'end\t%s\0' "$?"
  elif [ -e "$H/.claude" ] || [ -L "$H/.claude" ] || { [ -e "$H" ] && [ ! -x "$H" ]; }; then
    # It is there, and nobody may go in.
    printf 'end\t1\0'
  else
    printf 'end\t0\0'
  fi
} | gzip -1
"#;

const MOST_RECORDS: usize = 1_000_000;
const MOST_RECORD: u64 = 8 << 10;
/// Folders of which only the name comes.
const PRUNED: &[&str] = &[
    "plugins",
    "file-history",
    "paste-cache",
    "image-cache",
    "shell-snapshots",
    "cache",
    "debug",
    "telemetry",
    "downloads",
    ".triple-c-moves",
];
/// So much of all that comes is kept, in bytes, with what each entry takes
/// besides. A real home has a small part of it.
const MOST_KEPT: usize = 128 << 20;
const ENTRY: usize = 256;
/// Names of what stays behind that are kept, of each reason and each folder
/// in `~/.claude`, so that many of one kind do not hide the others.
const MOST_NAMES: usize = 50;
/// So many files of one folder are named, then the folder.
const MOST_OF_FOLDER: usize = 5;
const MOST_BESIDE: usize = 100;

/// By disk and number there: how many names it has, and those that we know.
type Linked = HashMap<(u64, u64), (u64, Vec<String>)>;

/// A file that may go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub place: Place,
    pub size: u64,
    pub time: u64,
    /// Somebody can execute it.
    pub run: bool,
}

/// What stays behind for one reason.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Left {
    pub files: u64,
    pub bytes: u64,
    /// Whole folders that were not gone through: how much is in them nobody
    /// knows. They are among the names.
    pub folders: u64,
    /// By their path; a folder has a `/` behind it. Of a hidden folder, one of
    /// keys, and of one with many files, only the folder. A stranger's texts:
    /// show them as text.
    pub names: Vec<String>,
    /// How many files have no name here, nor their folder.
    pub unnamed: u64,
}

/// Something that stays though the skill that it is in could go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Beside {
    pub name: String,
    pub why: Why,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllBeside {
    pub names: Vec<Beside>,
    /// How many more there are.
    pub more: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub files: BTreeMap<String, File>,
    pub left: BTreeMap<Why, Left>,
    /// Some folder could not be read.
    pub is_incomplete: bool,
    /// By skill.
    pub beside: BTreeMap<String, AllBeside>,
    /// Files with a key in them, or perhaps, which were taken out of `files`.
    pub with_key: BTreeSet<String>,
    /// How many names there are of a reason and a folder.
    named: HashMap<(Why, String), usize>,
    kept: usize,
}

impl Listing {
    pub async fn read(inside: &Inside) -> Result<Listing, MoveError> {
        Ok(inside
            .run(LIST, &[], Vec::new(), |from| Self::parse(from))
            .await?
            .0)
    }

    pub fn leave(&mut self, why: Why, path: &str, bytes: u64) {
        let left = self.left.entry(why).or_default();
        left.files += 1;
        left.bytes = left.bytes.saturating_add(bytes);

        let named = rules::named(path, why);
        let is_folder = named.len() < path.len();
        let slash = if is_folder { "/" } else { "" };
        self.leave_beside(why, named, slash);
        self.name(why, named, is_folder);
    }

    fn name(&mut self, why: Why, named: &str, is_folder: bool) {
        // For a folder itself, and for the files of one.
        let (of, most) = if is_folder {
            (named, 0)
        } else {
            (
                named.rsplit_once('/').map_or("", |(of, _)| of),
                MOST_OF_FOLDER,
            )
        };
        let top = named.split('/').next().unwrap_or("");
        let left = self.left.entry(why).or_default();
        let count = |named: &HashMap<_, usize>, of: &str| {
            named.get(&(why, of.to_string())).copied().unwrap_or(0)
        };
        let before = count(&self.named, of);
        // Its folder has a name here already.
        if before > most && !of.is_empty() {
            return;
        }
        // `\0` is in no name.
        let all = format!("\0{top}");
        let of_top = count(&self.named, &all);
        // The second is for one who makes up folders.
        if of_top >= MOST_NAMES || self.named.len() > 20_000 {
            left.unnamed += 1;
            return;
        }
        self.kept += of.len() + all.len() + 2 * ENTRY;
        *self.named.entry((why, all)).or_default() += 1;
        *self.named.entry((why, of.to_string())).or_default() += 1;
        let is_first = before < most || of.is_empty();
        left.names.push(if is_first {
            shown(&blanked_path(named), 300)
        } else {
            shown(&blanked_path(of), 299) + "/"
        });
    }

    /// Of a skill, everything that stays is told with it.
    fn leave_beside(&mut self, why: Why, named: &str, slash: &str) {
        let mut parts = named.split('/');
        let (Some("skills"), Some(skill), Some(_)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let unit = format!("skills/{skill}");
        let name = shown(&blanked_path(&named[unit.len() + 1..]), 300) + slash;
        if !self.beside.contains_key(&unit) {
            self.kept += unit.len() + ENTRY;
        }
        let beside = self.beside.entry(unit).or_default();
        if beside.names.iter().any(|one| one.name == name) {
            return;
        }
        if beside.names.len() < MOST_BESIDE {
            self.kept += name.len() + ENTRY / 2;
            beside.names.push(Beside { name, why });
        } else {
            beside.more += 1;
        }
    }

    /// Takes a file out after a look into it. Says what it belonged to.
    pub fn leave_out(&mut self, path: &str, why: Why) -> Option<Place> {
        let file = self.files.remove(path)?;
        self.leave(why, path, file.size);
        self.with_key.insert(path.to_string());
        Some(file.place)
    }

    fn parse(from: &mut dyn Read) -> Result<Listing, MoveError> {
        let mut found = Listing::default();
        // Files that may go and have more than one name.
        let mut linked = Linked::new();
        let mut from = BufReader::new(from);
        let mut record = Vec::new();
        for number in 0.. {
            if number > MOST_RECORDS {
                return Err(MoveError::TooManyFiles);
            }
            record.clear();
            let size = from
                .by_ref()
                .take(MOST_RECORD)
                .read_until(0, &mut record)
                .map_err(broken)?;
            if size == 0 {
                return Err(MoveError::Interrupted);
            }
            if record.pop() != Some(0) {
                return Err(MoveError::Unexpected);
            }
            if let Some(code) = record.strip_prefix(b"end\t") {
                // 1: something could not be read. Above it was ended from outside.
                match code {
                    b"0" => {}
                    b"1" => found.is_incomplete = true,
                    _ => return Err(MoveError::Interrupted),
                }
                break;
            }
            found.take(&record, &mut linked)?;
            if found.kept > MOST_KEPT {
                return Err(MoveError::TooManyFiles);
            }
        }
        // One file with two names, of which only one is where it may be copied
        // from, could be a sign-in under another name.
        for (names, paths) in linked.into_values() {
            if names != paths.len() as u64 {
                for path in paths {
                    if let Some(file) = found.files.remove(&path) {
                        found.leave(Why::Link, &path, file.size);
                    }
                }
            }
        }
        found.without_conversation();
        Ok(found)
    }

    fn take(&mut self, record: &[u8], linked: &mut Linked) -> Result<(), MoveError> {
        let parts: Vec<&[u8]> = record.splitn(7, |byte| *byte == b'\t').collect();
        let [kind, size, time, mode, names, disk, path] = parts[..] else {
            return Err(MoveError::Unexpected);
        };
        if kind == b"d" {
            if let Some(name) = PRUNED.iter().find(|name| name.as_bytes() == path) {
                let why = place_of(name).err().unwrap_or(Why::Unknown);
                let left = self.left.entry(why).or_default();
                left.folders += 1;
                left.names.push(format!("{name}/"));
            }
            return Ok(());
        }
        let text = |part| std::str::from_utf8(part).map_err(|_| MoveError::Unexpected);
        let size: u64 = text(size)?.parse().map_err(|_| MoveError::Unexpected)?;
        // With a fraction. Before 1970 it is 0.
        let time = text(time)?
            .split('.')
            .next()
            .and_then(|time| time.parse().ok())
            .unwrap_or(0)
            .min(1 << 40);
        let mode = u32::from_str_radix(text(mode)?, 8).map_err(|_| MoveError::Unexpected)?;
        let names: u64 = text(names)?.parse().map_err(|_| MoveError::Unexpected)?;
        let disk = text(disk)?
            .split_once(':')
            .and_then(|(disk, number)| Some((disk.parse().ok()?, number.parse().ok()?)))
            .ok_or(MoveError::Unexpected)?;

        let lossy = String::from_utf8_lossy(path);
        let is_text = std::str::from_utf8(path).is_ok();
        let place = place_of(&lossy);
        let why = match place {
            // What is known and stays is no surprise, whatever it is.
            Err(why) if why != Why::Unknown => why,
            _ if kind == b"l" => Why::Link,
            _ if kind != b"f" => Why::Special,
            Err(why) => why,
            Ok(_) if !is_text => Why::Name,
            Ok(_) if size > rules::MOST_FILE => Why::TooLarge,
            Ok(place) => {
                let path = lossy.into_owned();
                self.kept += ENTRY + path.len() + place.unit.len();
                if names > 1 {
                    self.kept += ENTRY + path.len();
                    let all = linked.entry(disk).or_insert((names, Vec::new()));
                    all.0 = all.0.max(names);
                    all.1.push(path.clone());
                }
                self.files.insert(
                    path,
                    File {
                        place,
                        size,
                        time,
                        run: mode & 0o111 != 0,
                    },
                );
                return Ok(());
            }
        };
        self.leave(why, &lossy, size);
        Ok(())
    }

    /// Nothing of a conversation has a use without its `UUID.jsonl`.
    fn without_conversation(&mut self) {
        let alone: Vec<String> = self
            .files
            .iter()
            .filter(|(_, file)| {
                matches!(
                    file.place.kind,
                    rules::Kind::Conversation | rules::Kind::Work
                )
            })
            .filter(|(_, file)| {
                !self
                    .files
                    .contains_key(&format!("{}.jsonl", file.place.unit))
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in alone {
            if let Some(file) = self.files.remove(&path) {
                self.leave(Why::NoConversation, &path, file.size);
            }
        }
    }
}
