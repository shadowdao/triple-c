//! A copy under way: makes its bundles, one after another.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::about::{is_doubtful, is_main, is_read};
use super::brings::{self, Word, Words};
use super::doubt;
use super::error::MoveError;
use super::folders::repositories::Obstacle;
use super::folders::sort::Why;
use super::inside::{self, broken, Inside};
use super::keys;
use super::listing::Listing;
use super::pack::{self, hex, Entry};
use super::plan::{is_cut, Plan, Planned, GROWTH};
use super::project::{At, Bundled, Next, Sender};
use super::rules::{self, Kind, INSTRUCTIONS};
use super::store::Folder;

/// The service takes no more in one piece.
pub const MOST_PIECE: usize = 512 << 10;

const PLAN: &str = "plan.json";
const MADE: &str = "made.json";
const VERSION: u32 = 1;
/// With files of the project. An app that knows none of them must not go on with it.
const VERSION_OF_FILES: u32 = 2;
/// How often a bundle is begun again because a file became shorter meanwhile.
const TRIES: usize = 4;

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    move_id: String,
    created: u64,
    plan: Plan,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    /// By their numbers, from 1.
    made: Vec<Made>,
    /// What stayed behind after the last bundle, once there is nothing more.
    end: Option<Vec<Stayed>>,
    /// Of the bundles before this one nobody asks any more how often it was looked again
    /// ([`Copying::look_again`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    looks_from: usize,
    /// What stayed of the last parts of `~/.claude`, if they have no bundle and files of the
    /// project come after them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    home_left: Vec<Stayed>,
}

fn is_zero(number: &usize) -> bool {
    *number == 0
}

/// So often what was changed is sent once more at the end. Whoever works on and on would
/// wait forever otherwise.
const MOST_ENDS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    /// Which part of the plan it is. One of which nothing is left has no bundle. With files of
    /// the project it is behind the last of them.
    batch: usize,
    size: u64,
    sha256: String,
    files: u64,
    bytes: u64,
    /// How much of [`GROWTH`] it took.
    growth: u64,
    stayed: Vec<Stayed>,
    /// [`Bundled::said`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    said: Option<String>,
}

/// Something that was chosen and could not be copied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stayed {
    pub path: String,
    pub why: StayedWhy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StayedWhy {
    /// Removed since, or it cannot be read.
    Gone,
    /// It has grown by more than was announced.
    Grown,
    /// A conversation without one whole line.
    Empty,
    /// It brings more than the person said yes to, or has other files than then.
    /// Or it was a conversation, and was emptied.
    Changed,
    /// A key or a token is in it since it was chosen.
    HasKey,
    // The rest is only of the project, whose paths begin with `workspace/`.
    /// Something that was ticked by itself is not there any more. Nobody would miss it.
    Removed,
    /// New since, and off as others of its kind: git ignores it, or it can be made again.
    Off,
    /// It was to come, and now git ignores it, or it is in a folder that can be made again.
    OffNow,
    /// It was shown as staying, or is below something that was. It would come now, and stays.
    NotChosen,
    /// A folder that nobody could look through: what is new or changed in it is not known.
    Unlisted,
    /// It was changed after it was sent, or is new, and what was announced has no room for it.
    NoRoom,
    /// It could not be searched for keys, mostly since it is too large, and nobody was told so.
    Unsearched,
    /// It can run something by itself, and nobody said yes to it.
    Runs,
    CannotCome(Why),
    /// Something of a `.git` that has no place in the system.
    OfGit,
    /// The files of this repository come, but not its history.
    History(Obstacle),
    /// The same, since something in it looks like a key.
    HistoryHasKey,
    /// The same, since something of it is not known any more that was known when it was chosen.
    HistoryUnsure,
    /// A key was found in it after it was sent: it was too large to be searched before that. It is
    /// taken out of the system, but whoever has the key should change it.
    KeySent,
    /// The same for a history that was sent before.
    HistoryKeySent,
}

/// A bundle that lies on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub number: u32,
    pub size: u64,
    pub sha256: String,
    pub files: u64,
    pub bytes: u64,
}

/// How much of what was agreed cannot go, and of how much.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Missing {
    pub files: u64,
    pub of_files: u64,
    pub conversations: u64,
    pub of_conversations: u64,
}

pub struct Piece {
    pub data: Vec<u8>,
    pub sha256: String,
}

pub struct Copying {
    folder: Folder,
    move_id: String,
    created: u64,
    plan: Plan,
    record: Record,
    sender: Sender,
}

pub fn bundle_name(number: u32) -> String {
    format!("bundle-{number}.tar.gz")
}

impl Copying {
    /// Writes down what goes into which bundle. `move_id` is what the service
    /// calls this copy. Asked for again with the same, it goes on with what is
    /// there; another copy of the project has to be ended first.
    pub fn begin(
        root: &Path,
        project_id: &str,
        move_id: &str,
        plan: Plan,
    ) -> Result<Copying, MoveError> {
        if !rules::is_id(move_id) {
            return Err(MoveError::Unexpected);
        }
        let folder = Folder::of(root, project_id)?;
        if let Some(there) = Self::open(root, project_id)? {
            return if there.move_id == move_id {
                Ok(there)
            } else {
                Err(MoveError::Busy {
                    text: "An earlier copy of this project is not finished.".to_string(),
                })
            };
        }
        // What is left of one whose plan was lost.
        folder.clear()?;
        folder.make()?;
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |now| now.as_secs());
        let saved = Saved {
            version: match plan.project {
                Some(_) => VERSION_OF_FILES,
                None => VERSION,
            },
            move_id: move_id.to_string(),
            created,
            plan,
        };
        folder.save(PLAN, &saved)?;
        Ok(Copying {
            folder,
            move_id: saved.move_id,
            created,
            plan: saved.plan,
            record: Record::default(),
            sender: Sender::default(),
        })
    }

    /// The copy of a project that is under way, also from before a restart.
    /// One that is damaged, or from another version of the app, is none.
    pub fn open(root: &Path, project_id: &str) -> Result<Option<Copying>, MoveError> {
        let folder = Folder::of(root, project_id)?;
        let Some(saved) = folder
            .load::<Saved>(PLAN)?
            .filter(|saved| matches!(saved.version, VERSION | VERSION_OF_FILES))
        else {
            return Ok(None);
        };
        // Without it nobody knows which files the system has already.
        let record = match folder.load(MADE)? {
            Some(record) => record,
            None if folder.exists(MADE) => return Ok(None),
            None => Record::default(),
        };
        let Saved {
            move_id,
            created,
            plan,
            ..
        } = saved;
        Ok(Some(Copying {
            folder,
            move_id,
            created,
            plan,
            record,
            sender: Sender::default(),
        }))
    }

    pub fn move_id(&self) -> &str {
        &self.move_id
    }

    /// Seconds since 1970.
    #[cfg(test)]
    pub fn created(&self) -> u64 {
        self.created
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// How many bundles there are, once the last one is made.
    pub fn bundles(&self) -> Option<u32> {
        self.record
            .end
            .as_ref()
            .map(|_| self.record.made.len() as u32)
    }

    /// How many bundles were made so far.
    pub fn made(&self) -> u32 {
        self.record.made.len() as u32
    }

    /// Bytes, before they are packed, of so many of the first bundles.
    pub fn bytes_of(&self, bundles: u32) -> u64 {
        let made = self.record.made.iter().take(bundles as usize);
        made.map(|made| made.bytes).sum()
    }

    /// Bundle `number` if it lies on the disk: then no container is needed.
    pub async fn ready(&self, number: u32) -> Result<Option<Bundle>, MoveError> {
        match number {
            0 => Err(MoveError::WrongBundle),
            _ => self.on_disk(number).await,
        }
    }

    /// What of the plan could not be copied, as far as bundles are made.
    pub fn stayed(&self) -> impl Iterator<Item = &Stayed> {
        let made = &self.record.made;
        let of_home = made.iter().take(self.of_home());
        // Of the project only what the last look has found: before, it was another one.
        let last = made.iter().skip(self.of_home()).last();
        let last = last.filter(|_| self.record.end.is_none());
        of_home
            .chain(last)
            .flat_map(|made| &made.stayed)
            .chain(&self.record.home_left)
            .chain(self.record.end.iter().flatten())
    }

    /// How many bundles are of `~/.claude`. They are the first.
    fn of_home(&self) -> usize {
        let batches = self.plan.batches.len();
        let made = self.record.made.iter();
        made.take_while(|made| made.batch < batches).count()
    }

    /// The service takes no files. Only as long as nothing of it was sent.
    pub fn leave_files(&mut self) -> Result<(), MoveError> {
        if !self.record.made.is_empty() {
            return Err(MoveError::Unexpected);
        }
        if self.plan.seen_files_at_home() == 0 {
            return Err(MoveError::NothingChosen);
        }
        self.plan.project = None;
        let saved = Saved {
            version: VERSION,
            move_id: self.move_id.clone(),
            created: self.created,
            plan: self.plan.clone(),
        };
        self.folder.save(PLAN, &saved)
    }

    /// Somebody has seen that something is missing, and has perhaps brought it back. So
    /// the end is not the end: the next bundle is looked for once more.
    pub fn look_again(&mut self) -> Result<bool, MoveError> {
        if self.plan.project.is_none() || self.record.end.is_none() {
            return Ok(false);
        }
        self.record.end = None;
        self.record.looks_from = self.record.made.len();
        self.folder.save(MADE, &self.record)?;
        Ok(true)
    }

    /// The conversations that were chosen, without their work.
    fn conversations(&self) -> BTreeSet<&str> {
        let is_main =
            |unit: &str, path: &str| path.strip_prefix(unit).is_some_and(|end| end == ".jsonl");
        let files = self.plan.batches.iter().flatten();
        files
            .filter(|file| file.kind == Kind::Conversation && is_main(&file.unit, &file.path))
            .map(|file| file.path.as_str())
            .collect()
    }

    /// What was agreed and cannot go. Work of a subagent that has not one whole
    /// line had none when it was chosen, too, and nobody would miss it.
    pub fn lacking(&self) -> impl Iterator<Item = &Stayed> {
        let conversations = self.conversations();
        self.stayed().filter(move |one| match one.why {
            StayedWhy::Empty => conversations.contains(one.path.as_str()),
            // New since, or such as the person has seen others of. It is only named.
            StayedWhy::Removed
            | StayedWhy::Off
            | StayedWhy::NotChosen
            | StayedWhy::OfGit
            | StayedWhy::CannotCome(_) => false,
            _ => true,
        })
    }

    pub fn missing(&self) -> Missing {
        let conversations = self.conversations();
        let mut missing = Missing {
            of_files: self.plan.seen_files(),
            of_conversations: conversations.len() as u64,
            ..Missing::default()
        };
        for one in self.lacking() {
            missing.files += 1;
            missing.conversations += u64::from(conversations.contains(one.path.as_str()));
        }
        missing
    }

    /// Bundle `number`, from 1. If it is on the disk it is that one; if not, it
    /// is made, and then has another SHA-256 than one that was lost. None if
    /// there are only `number - 1`. They come one after another: a new one can
    /// be made only after the last.
    ///
    /// It can be dropped at any time, and asked for again.
    pub async fn bundle(
        &mut self,
        inside: &Inside,
        number: u32,
    ) -> Result<Option<Bundle>, MoveError> {
        let made = self.record.made.len() as u32;
        if number == 0 || number > made + 1 {
            return Err(MoveError::WrongBundle);
        }
        if let Some(there) = self.on_disk(number).await? {
            return Ok(Some(there));
        }
        if number < made {
            return Err(MoveError::WrongBundle);
        }
        if number > made && self.record.end.is_some() {
            return Ok(None);
        }

        let before = &self.record.made[..number as usize - 1];
        let first = before.last().map_or(0, |made| made.batch + 1);
        let growth = GROWTH.saturating_sub(before.iter().map(|made| made.growth).sum());
        let mut stayed = Vec::new();
        for batch in first..self.plan.batches.len() {
            let Some(mut found) = self
                .make(inside, number, batch, growth, &mut stayed)
                .await?
            else {
                continue;
            };
            found.stayed = stayed;
            let bundle = found.bundle(number);
            self.record.made.truncate(number as usize - 1);
            self.record.made.push(found);
            self.record.end = None;
            self.folder.save(MADE, &self.record)?;
            return Ok(Some(bundle));
        }
        self.record.made.truncate(number as usize - 1);
        if self.plan.project.is_some() {
            return self.of_project(inside, number, stayed).await;
        }
        self.record.end = Some(stayed);
        self.folder.save(MADE, &self.record)?;
        Ok(None)
    }

    /// The same for files of the project. `stayed` is what the last parts of `~/.claude`
    /// have left behind without a bundle of their own.
    async fn of_project(
        &mut self,
        inside: &Inside,
        number: u32,
        stayed: Vec<Stayed>,
    ) -> Result<Option<Bundle>, MoveError> {
        let Some(project) = &self.plan.project else {
            return Err(MoveError::Unexpected);
        };
        if number > rules::MOST_BUNDLES {
            return Err(MoveError::Outgrown);
        }
        let batches = self.plan.batches.len();
        let home = self.of_home();
        let made = &self.record.made;
        let last = made.last().filter(|made| made.batch == batches);
        let ends = made.iter().skip(self.record.looks_from);
        let ends = ends.filter(|made| made.said.is_some()).count();
        let next = match last {
            Some(last) if last.said.is_some() && ends >= MOST_ENDS => {
                Next::End(last.stayed.clone())
            }
            _ => {
                let at = At {
                    folder: &self.folder,
                    project,
                    move_id: &self.move_id,
                    number,
                    home: home as u32,
                    said: last.and_then(|last| last.said.as_deref()),
                };
                self.sender.next(inside, at).await?
            }
        };
        let bundle = match next {
            Next::Bundle(bundle) => {
                let Bundled {
                    size,
                    sha256,
                    files,
                    bytes,
                    said,
                    left,
                } = *bundle;
                let made = Made {
                    batch: batches,
                    size,
                    sha256,
                    files,
                    bytes,
                    growth: 0,
                    stayed: left,
                    said,
                };
                let bundle = made.bundle(number);
                self.record.made.push(made);
                self.record.end = None;
                Some(bundle)
            }
            Next::End(left) => {
                self.record.end = Some(left);
                None
            }
        };
        if !stayed.is_empty() {
            self.record.home_left = stayed;
        }
        self.folder.save(MADE, &self.record)?;
        Ok(bundle)
    }

    async fn on_disk(&self, number: u32) -> Result<Option<Bundle>, MoveError> {
        let Some(made) = self.record.made.get(number as usize - 1).cloned() else {
            return Ok(None);
        };
        let Some(mut file) = self.folder.open(&bundle_name(number))? else {
            return Ok(None);
        };
        // It has been there through a crash, perhaps.
        let (size, sha256) = blocking(move || Ok(pack::sum_of(&mut file)?)).await?;
        Ok(((size, &sha256) == (made.size, &made.sha256)).then(|| made.bundle(number)))
    }

    /// A piece of a bundle that is on the disk.
    pub async fn piece(&self, number: u32, offset: u64, most: usize) -> Result<Piece, MoveError> {
        let mut file = self
            .folder
            .open(&bundle_name(number))?
            .ok_or(MoveError::WrongBundle)?;
        blocking(move || {
            file.seek(SeekFrom::Start(offset))?;
            let mut data = Vec::new();
            file.take(most.min(MOST_PIECE) as u64)
                .read_to_end(&mut data)?;
            let sha256 = hex(&Sha256::digest(&data));
            Ok(Piece { data, sha256 })
        })
        .await
    }

    /// The system has unpacked bundle `number`: it is not needed here any more.
    pub fn has_arrived(&self, number: u32) -> Result<(), MoveError> {
        self.folder.remove(&bundle_name(number))
    }

    /// Removes everything of it from this computer.
    pub fn end(self) -> Result<(), MoveError> {
        self.folder.clear()
    }

    async fn make(
        &self,
        inside: &Inside,
        number: u32,
        batch: usize,
        growth: u64,
        stayed: &mut Vec<Stayed>,
    ) -> Result<Option<Made>, MoveError> {
        let planned = &self.plan.batches[batch];
        let mut tries = 0;
        let mut read = loop {
            tries += 1;
            let (mut read, bad) = self.read(inside, planned, growth).await?;
            // Of a note that was written anew meanwhile we would have a half,
            // with zeros behind it.
            if !read.shrank && (bad.is_empty() || tries > 1) {
                read.leave(&bad);
                break read;
            }
            if tries == TRIES {
                return Err(MoveError::Unexpected);
            }
        };
        if let Some(text) = self.plan.instructions.as_ref().filter(|_| batch == 0) {
            read.add(INSTRUCTIONS, self.created, text.as_bytes())?;
        }
        stayed.append(&mut read.stayed);

        let (folder, move_id, agreed) = (
            self.folder.clone(),
            self.move_id.clone(),
            self.plan.agreed.clone(),
        );
        let with_files = self.plan.project.is_some();
        let (packed, more) = blocking(move || {
            let left = read.leave_what_changed(&agreed)?;
            if read.entries.is_empty() {
                return Ok((None, left));
            }
            let Taken {
                raw,
                entries,
                growth,
                ..
            } = read;
            let part = folder.part()?;
            let into = part.file.try_clone()?;
            let more: Option<&[_]> = with_files.then_some(&[]);
            let (size, sha256) = pack::write(into, &move_id, number, &entries, more, &raw.file)?;
            let bytes = entries.iter().map(|entry| entry.size).sum();
            let files = entries.len() as u64;
            let made = Made {
                batch,
                size,
                sha256,
                files,
                bytes,
                growth,
                stayed: Vec::new(),
                said: None,
            };
            Ok((Some((made, part)), left))
        })
        .await?;
        stayed.extend(more);
        let Some((made, part)) = packed else {
            return Ok(None);
        };
        // Not on that thread: it goes on for a while if this was dropped, and
        // must not put its bundle in the place of a later one then.
        part.keep(&self.folder, &bundle_name(number))?;
        Ok(Some(made))
    }

    /// Reads the files of one bundle out of the container into one raw file.
    async fn read(
        &self,
        inside: &Inside,
        planned: &[Planned],
        growth: u64,
    ) -> Result<(Taken, BTreeSet<String>), MoveError> {
        // What was a file when it was chosen may be a link now.
        let listing = Listing::read(inside).await?;
        let mut stayed = Vec::new();
        let mut waiting: BTreeMap<String, Wanted> = BTreeMap::new();
        for file in planned {
            match listing.files.get(&file.path) {
                Some(now) if now.place.kind == file.kind => {
                    let run = now.run && file.kind == Kind::Skill;
                    waiting.insert(
                        file.path.clone(),
                        Wanted {
                            file: file.clone(),
                            run,
                        },
                    );
                }
                _ => stayed.push(Stayed {
                    path: file.path.clone(),
                    why: StayedWhy::Gone,
                }),
            }
        }
        // A skill that has other files now is another skill.
        let chosen: BTreeSet<&str> = planned.iter().map(|file| file.path.as_str()).collect();
        let units: BTreeSet<&str> = of_skills(planned).collect();
        let changed: BTreeSet<String> = listing
            .files
            .iter()
            .filter(|(path, file)| {
                units.contains(file.place.unit.as_str())
                    && !chosen.contains(path.as_str())
                    && !self.plan.with_key.contains(*path)
            })
            .map(|(_, file)| file.place.unit.clone())
            .collect();
        let mut parts: BTreeMap<String, usize> = BTreeMap::new();
        for unit in of_skills(planned) {
            *parts.entry(unit.to_string()).or_default() += 1;
        }

        let raw = self.folder.part()?;
        let mut read = Taken {
            raw,
            end: 0,
            entries: Vec::new(),
            units: HashMap::new(),
            changed,
            parts,
            growth: 0,
            stayed,
            shrank: false,
        };
        if waiting.is_empty() {
            return Ok((read, BTreeSet::new()));
        }
        let (input, arguments) = inside::names(waiting.keys().map(String::as_str));
        let go_through = move |from: &mut dyn Read| {
            let most = waiting.len();
            let came = inside::read_files(from, most, |head, content| {
                // One that was not asked for, or came before.
                let wanted = waiting.remove(&head.path).ok_or(MoveError::Unexpected)?;
                read.take(wanted, head, content, growth)
            })?;
            let gone = waiting.into_keys().map(|path| Stayed {
                path,
                why: StayedWhy::Gone,
            });
            read.stayed.extend(gone);
            Ok((read, came))
        };
        let ((mut read, came), said) = inside
            .run_for(inside::TO_PACK, inside::PACK, &arguments, input, go_through)
            .await?;
        read.shrank = said.shrank;
        if read.shrank {
            return Ok((read, BTreeSet::new()));
        }
        let bad = inside.differing(true, came, said).await?;
        Ok((read, bad))
    }
}

/// The skill of each file that belongs to one.
fn of_skills(files: &[Planned]) -> impl Iterator<Item = &str> {
    files
        .iter()
        .filter(|file| file.kind == Kind::Skill)
        .map(|file| file.unit.as_str())
}

impl Made {
    fn bundle(&self, number: u32) -> Bundle {
        Bundle {
            number,
            size: self.size,
            sha256: self.sha256.clone(),
            files: self.files,
            bytes: self.bytes,
        }
    }
}

struct Wanted {
    file: Planned,
    run: bool,
}

/// What came out of the container for one bundle.
struct Taken {
    raw: super::store::Part,
    end: u64,
    entries: Vec<Entry>,
    /// Of skills, agents and commands, by path.
    units: HashMap<String, (Kind, String)>,
    /// Skills that have other files than when they were chosen.
    changed: BTreeSet<String>,
    /// How many files each skill had then.
    parts: BTreeMap<String, usize>,
    growth: u64,
    stayed: Vec<Stayed>,
    shrank: bool,
}

impl Taken {
    fn take(
        &mut self,
        wanted: Wanted,
        head: inside::Head,
        content: &mut dyn Read,
        growth: u64,
    ) -> Result<(), MoveError> {
        let Wanted { file, run } = wanted;
        let is_cut = is_cut(&file.path);
        let grown = head.size.saturating_sub(file.size);
        if !is_cut && (self.growth + grown > growth || head.size > rules::MOST_FILE) {
            self.stayed.push(Stayed {
                path: file.path,
                why: StayedWhy::Grown,
            });
            return Ok(());
        }
        let size = if is_cut {
            head.size.min(file.size)
        } else {
            head.size
        };
        let (size, sha256) = self.write(&mut content.take(size), size, is_cut)?;
        if is_cut && size == 0 {
            // Claude Code only adds to these, so somebody has emptied it since.
            let has_shrunk = head.size < file.size;
            self.stayed.push(Stayed {
                path: file.path,
                why: if has_shrunk {
                    StayedWhy::Changed
                } else {
                    StayedWhy::Empty
                },
            });
            return Ok(());
        }
        if !is_cut {
            self.growth += grown;
        }
        if matches!(file.kind, Kind::Skill | Kind::Agent | Kind::Command) {
            self.units.insert(file.path.clone(), (file.kind, file.unit));
        }
        self.entries.push(Entry {
            path: file.path,
            start: self.end,
            size,
            time: head.time,
            run,
            private: false,
            sha256,
        });
        self.end += size;
        Ok(())
    }

    /// These could not be read to their end, twice. A skill stays as a whole then.
    fn leave(&mut self, bad: &BTreeSet<String>) {
        self.entries.retain(|entry| !bad.contains(&entry.path));
        self.stayed.retain(|one| !bad.contains(&one.path));
        self.stayed.extend(bad.iter().map(|path| Stayed {
            path: path.clone(),
            why: StayedWhy::Gone,
        }));
    }

    fn write(
        &mut self,
        from: &mut dyn Read,
        size: u64,
        lines: bool,
    ) -> Result<(u64, String), MoveError> {
        write_into(&self.raw.file, self.end, from, size, lines)
    }

    fn add(&mut self, path: &str, time: u64, content: &[u8]) -> Result<(), MoveError> {
        let (size, sha256) = self.write(&mut &content[..], content.len() as u64, false)?;
        self.entries.push(Entry {
            path: path.to_string(),
            start: self.end,
            size,
            time,
            run: false,
            private: false,
            sha256,
        });
        self.end += size;
        Ok(())
    }

    /// Between the yes and now somebody, or Claude, may have written hooks or
    /// a key into a skill. It is judged by exactly the bytes that would go, and
    /// goes as it was then, as a whole, or stays.
    fn leave_what_changed(
        &mut self,
        agreed: &BTreeMap<String, Words>,
    ) -> Result<Vec<Stayed>, MoveError> {
        #[derive(Default)]
        struct Now {
            words: Words,
            has_main: bool,
            files: usize,
        }
        let mut now: BTreeMap<&str, Now> = BTreeMap::new();
        let mut with_key: BTreeSet<String> = BTreeSet::new();
        for entry in &self.entries {
            let Some((kind, unit)) = self.units.get(&entry.path) else {
                continue;
            };
            let now = now.entry(unit).or_default();
            now.files += 1;
            if entry.run {
                now.words.insert(Word::Programs);
            }
            now.has_main |= is_main(*kind, unit, &entry.path);
            let mut beginning = Vec::new();
            (&self.raw.file).seek(SeekFrom::Start(entry.start))?;
            let most = entry
                .size
                .min(brings::MOST_READ.max(keys::MOST_READ) as u64);
            (&self.raw.file).take(most).read_to_end(&mut beginning)?;
            // The name was one of keys, and nothing was found in it then.
            let is_unsure = *kind == Kind::Skill
                && is_doubtful(&entry.path)
                && (entry.size > keys::MOST_DOUBTED || !doubt::is_clear(&beginning));
            if is_unsure || keys::in_text(&beginning) {
                with_key.insert(entry.path.clone());
            }
            if is_read(*kind, &entry.path) {
                let is_agent = *kind == Kind::Agent;
                now.words
                    .extend(brings::in_file(&beginning, entry.size, is_agent));
            }
        }
        let bad: BTreeSet<&str> = now
            .iter()
            .filter(|(unit, now)| {
                !now.has_main
                    || self.changed.contains(**unit)
                    || self
                        .parts
                        .get(**unit)
                        .is_some_and(|then| *then != now.files)
                    || !agreed
                        .get(**unit)
                        .is_some_and(|agreed| now.words.is_subset(agreed))
            })
            .map(|(unit, _)| *unit)
            .chain(
                with_key
                    .iter()
                    .map(|path| self.units[path.as_str()].1.as_str()),
            )
            .collect();
        let mut stayed = Vec::new();
        self.entries.retain(|entry| {
            let is_bad = self
                .units
                .get(&entry.path)
                .is_some_and(|(_, unit)| bad.contains(unit.as_str()));
            if is_bad {
                stayed.push(Stayed {
                    path: entry.path.clone(),
                    why: if with_key.contains(&entry.path) {
                        StayedWhy::HasKey
                    } else {
                        StayedWhy::Changed
                    },
                });
            }
            !is_bad
        });
        Ok(stayed)
    }
}

/// Puts so many bytes to that place in `raw`, or as many of them as there are whole lines.
pub fn write_into(
    mut raw: &File,
    start: u64,
    from: &mut dyn Read,
    size: u64,
    lines: bool,
) -> Result<(u64, String), MoveError> {
    raw.seek(SeekFrom::Start(start))?;
    let mut into = BufWriter::with_capacity(1 << 20, raw);
    let mut sum = Sha256::new();
    let mut until_line = (0, Sha256::new());
    let mut buffer = vec![0; 256 << 10];
    let mut done = 0;
    while done < size {
        let most = buffer.len().min((size - done) as usize);
        let count = from.read(&mut buffer[..most]).map_err(broken)?;
        if count == 0 {
            return Err(MoveError::Interrupted);
        }
        let data = &buffer[..count];
        into.write_all(data)?;
        let line_end = data
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        sum.update(&data[..line_end]);
        if line_end > 0 {
            until_line = (done + line_end as u64, sum.clone());
        }
        sum.update(&data[line_end..]);
        done += count as u64;
    }
    into.flush()?;
    let (size, sum) = if lines { until_line } else { (size, sum) };
    Ok((size, hex(&sum.finalize())))
}

/// Work with files, on a thread that may wait.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, MoveError> + Send + 'static,
) -> Result<T, MoveError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::Other).into()))
}
