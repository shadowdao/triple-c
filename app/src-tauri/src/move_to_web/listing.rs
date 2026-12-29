//! Which files there are below `~/.claude`, and which of them may go.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read};

use serde::Serialize;

use super::error::MoveError;
use super::inside::{broken, Inside};
use super::rules::{self, place_of, shown, Place, Why};

/// One record for each thing, ended by a NUL: kind, size, time, mode, number
/// of names, what it is on the disk, path. It ends with how `find` ended.
/// What is known to be large and to stay is not gone through.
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
  else
    printf 'end\t0\0'
  fi
} | gzip -1
"#;

const MOST_RECORDS: usize = 1_000_000;
const MOST_RECORD: u64 = 8 << 10;
/// Names of what stays behind that are kept, of each reason.
const MOST_NAMES: usize = 50;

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
    /// Some of them, by their path. A stranger's texts: show them as text.
    pub names: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub files: BTreeMap<String, File>,
    pub left: BTreeMap<Why, Left>,
    /// Some folder could not be read.
    pub is_incomplete: bool,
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
        if left.names.len() < MOST_NAMES {
            left.names.push(shown(path, 300));
        }
    }

    fn parse(from: &mut dyn Read) -> Result<Listing, MoveError> {
        let mut found = Listing::default();
        // Files that may go and have more than one name.
        let mut linked: HashMap<String, (u64, Vec<String>)> = HashMap::new();
        let mut from = BufReader::new(from);
        let mut record = Vec::new();
        for number in 0.. {
            if number > MOST_RECORDS {
                return Err(MoveError::TooMuch);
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

    fn take(
        &mut self,
        record: &[u8],
        linked: &mut HashMap<String, (u64, Vec<String>)>,
    ) -> Result<(), MoveError> {
        let parts: Vec<&[u8]> = record.splitn(7, |byte| *byte == b'\t').collect();
        let [kind, size, time, mode, names, disk, path] = parts[..] else {
            return Err(MoveError::Unexpected);
        };
        if kind == b"d" {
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
        let disk = text(disk)?.to_string();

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
                if names > 1 {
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
