//! Sends the files of the project: bundle after bundle, while people and Claude go on
//! working in it. `docs/superpowers/specs/2026-12-29-web-move-format-2.md` says in what order
//! ("The order of reading"), and what is said at the end.
//!
//! It goes in **rounds**. Each begins with a look at everything, and sends what is not in the
//! system as it is there now. The last one is that whose files fit into one bundle and came
//! exactly as the look had them: only then what is said of the folders and repositories is true
//! of what was sent. After a break a new round begins, so a restart is nothing special.
//!
//! **Between the look and `tar` anything can happen**: a file grows, or goes, or a folder on the
//! way to it becomes a link to somewhere else, which `tar` follows. So each file that comes is
//! compared with the look. One that is another is only sent if it is newer, after its bytes
//! were searched for keys, and is looked at again in the next round.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::copying::{blocking, bundle_name, write_into, Stayed, StayedWhy};
use super::error::{Limit, MoveError, OverLimit};
use super::folders::again::{compare, packed_refs, Was};
use super::folders::choose::{Choice, Chosen, File, MOST_BYTES};
use super::folders::later::{Held, Judge, Later, Limits, Told};
use super::folders::repositories::Obstacle;
use super::folders::{self, Folders};
use super::inside::{self, broken, Inside};
use super::pack::{self, hex, Entry};
use super::plan::BUNDLE_BYTES;
use super::rules::{MOST_BUNDLE_FILES, MOST_FILE, MOST_FILES, MOST_LIST};
use super::store::{Folder, Part};

/// The second look is done so often before what is still different comes as it is, or a
/// repository without its history.
const LOOKS: u32 = 3;
/// How often something is read again because a file became shorter meanwhile, and how often a
/// round can find nothing that it could send.
const TRIES: u32 = 4;
const MOST_IDLE: u32 = 20;
/// How long somebody who works in a repository right now is waited for.
const A_MOMENT: Duration = Duration::from_secs(2);
/// Room for what is changed until the end.
const LEAST_MORE: u64 = 256 << 20;
/// Git may pack a repository anew: then all of it comes again, as a large file that is changed.
/// Not everybody has room for that.
const MOST_REPACKED: u64 = 2 << 30;
/// Of `packed-refs`, which has to be read as a whole.
const MOST_REFS: u64 = 256 << 20;
/// All that is said at the end, in bytes. A list with files besides has to fit into
/// [`MOST_LIST`] too.
const MOST_SAID: usize = MOST_LIST / 2;

/// What comes of the folders, and what the service is told of it before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub choice: Choice,
    /// What was shown with it.
    pub told: Told,
    /// The most that will come: files and other lines, and bytes. With what is sent twice.
    pub files: u64,
    pub bytes: u64,
    /// The most that a bundle will have, packed.
    pub largest: u64,
    /// The largest file that comes, and the most in one bundle.
    pub most: u64,
    /// As it was when it was chosen.
    pub seen_files: u64,
    pub seen_bytes: u64,
}

impl Project {
    /// `home` is what goes besides: files, bytes, and the most in one bundle.
    pub fn of(
        folders: &Folders,
        chosen: &Chosen,
        choice: &Choice,
        told: Told,
        home: (u64, u64, u64),
    ) -> Result<Project, MoveError> {
        let lines = chosen.lines();
        let said = (lines.len() + chosen.folders.len()) as u64;
        let files = chosen.files.len() as u64;
        let bytes: u64 = chosen.files.iter().map(|file| file.size).sum();
        let over = |what, has, most| {
            Err(MoveError::OverLimit(OverLimit {
                what,
                has,
                most,
                name: largest_of(chosen),
            }))
        };
        let most_files = MOST_FILES as u64 - home.0;
        if files + said > most_files {
            return over(Limit::Files, files + said, most_files);
        }
        if bytes + home.1 > MOST_BYTES {
            return over(Limit::Bytes, bytes + home.1, MOST_BYTES);
        }
        let size: usize = lines.iter().map(|line| line.to_string().len()).sum();
        if size > MOST_SAID {
            return over(Limit::Names, size as u64, MOST_SAID as u64);
        }
        let sizes = chosen.files.iter().map(|file| file.size);
        // It may be changed once more, as a database or the image of a disk.
        let largest_file = sizes.max().unwrap_or(0);
        let more = LEAST_MORE
            .max(bytes / 10)
            .max(folders.largest_objects().min(MOST_REPACKED))
            .max(largest_file.min(MOST_REPACKED));
        let most = BUNDLE_BYTES
            .max(largest_file + largest_file / 10)
            .min(MOST_FILE);
        Ok(Project {
            choice: choice.clone(),
            told,
            files: (2 * (files + said) + 1_000).min(most_files),
            bytes: (bytes + more).min(MOST_BYTES - home.1),
            // Some thousandth more if it cannot be packed at all, the list, and a head and a
            // rest for each file.
            largest: {
                let most = most.max(home.2);
                most + most / 1_000 + (MOST_LIST + 1_024 * MOST_BUNDLE_FILES) as u64
            },
            most,
            seen_files: files,
            seen_bytes: bytes,
        })
    }

    /// Room that `/workspace` has to have: see "Room" in the format.
    pub fn needed(&self) -> u64 {
        self.bytes + self.bytes / 10 + self.largest + self.files * 4096 + (256 << 20)
    }

    /// All names in `/workspace` that it wants: folders, then loose files.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.choice.folders.iter().chain(&self.choice.loose)
    }
}

fn largest_of(chosen: &Chosen) -> String {
    let largest = chosen.folders.iter().max_by_key(|(_, amount)| amount.files);
    largest.map_or(String::new(), |(name, _)| folders::shown::name(name))
}

/// What a bundle had, for whoever makes the next.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Sent {
    files: BTreeMap<String, Was>,
    gone: BTreeSet<String>,
    /// How many lines it had that are no files.
    lines: u64,
    held: BTreeMap<String, Held>,
    busy: BTreeMap<String, Obstacle>,
    looks: u32,
    exposed: BTreeMap<String, StayedWhy>,
}

/// What is in the system after so many bundles.
#[derive(Default)]
struct State {
    after: u32,
    files: BTreeMap<String, Was>,
    /// Files and lines, and bytes, of what was announced.
    used: (u64, u64),
    held: BTreeMap<String, Held>,
    busy: BTreeMap<String, Obstacle>,
    looks: u32,
    /// Where a key was found after it had been sent. That is said until the end, also if
    /// the key is gone again by then.
    exposed: BTreeMap<String, StayedWhy>,
}

impl State {
    fn add(&mut self, sent: &Sent) {
        self.after += 1;
        self.used.0 += sent.files.len() as u64 + sent.lines;
        self.used.1 += sent.files.values().map(|was| was.size).sum::<u64>();
        for path in &sent.gone {
            self.files.remove(path);
        }
        self.files
            .extend(sent.files.iter().map(|(path, was)| (path.clone(), *was)));
        self.held.extend(sent.held.clone());
        self.busy.extend(sent.busy.clone());
        self.looks = sent.looks;
        self.exposed.extend(sent.exposed.clone());
    }

    /// Whether what was sent of this can have had the key that is in it now. All else was
    /// searched as far as in a look, right before it was sent.
    fn exposes(&self, one: &Stayed) -> Option<(String, StayedWhy)> {
        let path = Chosen::out_of_list(&one.path);
        match one.why {
            StayedWhy::HasKey => {
                let is_large = |was: &Was| was.size > folders::search::MOST_WHOLE;
                let is_so = self.files.get(path).is_some_and(is_large);
                is_so.then(|| (path.to_string(), StayedWhy::KeySent))
            }
            StayedWhy::HistoryHasKey => {
                let place = path.strip_suffix("/.git").unwrap_or(path);
                let git = format!("{place}/.git/");
                let first = self.files.range(git.clone()..).next();
                let is_so = first.is_some_and(|(path, _)| path.starts_with(&git));
                is_so.then(|| (place.to_string(), StayedWhy::HistoryKeySent))
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
struct Wanted {
    file: File,
    judge: Judge,
    /// Of a file of git, the repository.
    of: Option<String>,
}

/// What one look has found, and what of it is still to be sent.
struct Round {
    rest: std::collections::VecDeque<Wanted>,
    gone: BTreeSet<String>,
    /// For the end: all but the folders, and how many links are in which folder.
    lines: Vec<Value>,
    links: BTreeMap<String, u64>,
    left: Vec<Stayed>,
    exposed: BTreeMap<String, StayedWhy>,
    is_begun: bool,
}

#[derive(Default)]
pub struct Sender {
    state: Option<State>,
    round: Option<Round>,
}

/// Which copy, and where it is.
pub struct At<'a> {
    pub folder: &'a Folder,
    pub project: &'a Project,
    pub move_id: &'a str,
    /// Of the bundle that comes next.
    pub number: u32,
    /// How many of those before are of `~/.claude`.
    pub home: u32,
    /// What was said last ([`Bundled::said`]), if the last bundle was one for the end.
    pub said: Option<&'a str>,
}

pub struct Bundled {
    pub size: u64,
    pub sha256: String,
    pub files: u64,
    pub bytes: u64,
    /// The sum of what it says of folders and repositories, if it is one for the end.
    pub said: Option<String>,
    pub left: Vec<Stayed>,
}

pub enum Next {
    Bundle(Box<Bundled>),
    /// All of it is there. What was left out may be other things than the last time.
    End(Vec<Stayed>),
}

fn files_name(number: u32) -> String {
    format!("files-{number}.json")
}

impl Sender {
    /// Makes the next bundle. If this is dropped or fails, the next call begins a new round.
    pub async fn next(&mut self, inside: &Inside, at: At<'_>) -> Result<Next, MoveError> {
        let state = self.state.take();
        let mut state = match state.filter(|state| state.after + 1 == at.number) {
            Some(state) => state,
            None => {
                self.round = None;
                stored(&at)?
            }
        };
        let mut round = self.round.take();
        for _ in 0..MOST_IDLE {
            let mut now = match round.take() {
                Some(round) => round,
                None => look(inside, &at, &state).await?,
            };
            let (next, is_over) = step(inside, &at, &mut state, &mut now).await?;
            if !is_over {
                round = Some(now);
            }
            if let Some(next) = next {
                (self.state, self.round) = (Some(state), round);
                return Ok(next);
            }
        }
        Err(MoveError::Unexpected)
    }
}

/// What the bundles before this one have brought.
fn stored(at: &At<'_>) -> Result<State, MoveError> {
    let mut state = State {
        after: at.home,
        ..State::default()
    };
    for number in at.home + 1..at.number {
        let sent: Option<Sent> = at.folder.load(&files_name(number))?;
        state.add(&sent.ok_or(MoveError::WrongBundle)?);
    }
    Ok(state)
}

async fn look(inside: &Inside, at: &At<'_>, state: &State) -> Result<Round, MoveError> {
    let choice = &at.project.choice;
    let mut tries = 0;
    let mut folders = loop {
        let folders = folders::look(inside).await?;
        tries += 1;
        if tries == LOOKS || !(folders.is_busy(choice) || folders.is_unlisted(choice)) {
            break folders;
        }
        tokio::time::sleep(A_MOMENT).await;
    };
    let told = &at.project.told;
    let limits = Limits {
        held: Some(&state.held),
        busy: Some(&state.busy),
        most: at.project.most,
        room: Some((at.project.bytes.saturating_sub(state.used.1), &state.files)),
    };
    let Later { chosen, mut left } = folders.choose_again(inside, choice, told, limits).await?;
    let mut exposed = state.exposed.clone();
    exposed.extend(left.iter().filter_map(|one| state.exposes(one)));
    left.retain(|one| {
        let path = Chosen::out_of_list(&one.path);
        !exposed.contains_key(path.strip_suffix("/.git").unwrap_or(path))
    });
    left.extend(exposed.iter().map(|(path, why)| Stayed {
        path: Chosen::in_list(path),
        why: *why,
    }));
    let mut again = compare(&state.files, &chosen);
    // Not known is not gone.
    again.gone.retain(|path| {
        let was = state.files.get(path);
        !was.is_some_and(|was| folders.may_be_there(path, was))
    });
    let anew: HashSet<&str> = again.anew.iter().map(String::as_str).collect();
    let files = chosen.files.iter();
    let rest = files
        .filter(|file| anew.contains(file.path.as_str()))
        .map(|file| Wanted {
            judge: folders.judge(file, choice, told),
            of: folders.repository_of(file),
            file: file.clone(),
        });
    Ok(Round {
        rest: rest.collect(),
        gone: again.gone,
        lines: chosen.lines(),
        links: chosen
            .folders
            .iter()
            .map(|(name, amount)| (name.clone(), amount.links))
            .collect(),
        left,
        exposed,
        is_begun: false,
    })
}

/// Sends the next files of a round, if there are any. The second answer is whether it is over.
async fn step(
    inside: &Inside,
    at: &At<'_>,
    state: &mut State,
    round: &mut Round,
) -> Result<(Option<Next>, bool), MoveError> {
    let (mut wanted, mut bytes) = (Vec::new(), 0);
    while let Some(next) = round.rest.front() {
        let is_full = wanted.len() >= MOST_BUNDLE_FILES || bytes + next.file.size > BUNDLE_BYTES;
        if is_full && !wanted.is_empty() {
            break;
        }
        bytes += next.file.size;
        wanted.extend(round.rest.pop_front());
    }
    let is_only = !std::mem::replace(&mut round.is_begun, true) && round.rest.is_empty();
    let is_over = round.rest.is_empty();
    let room = at.project.bytes.saturating_sub(state.used.1);
    let mut came = read(inside, at, wanted, room).await?;

    let mut sent = Sent {
        gone: std::mem::take(&mut round.gone),
        held: std::mem::take(&mut came.held),
        looks: state.looks,
        exposed: round.exposed.clone(),
        ..Sent::default()
    };
    let is_last = is_only && sent.held.is_empty() && {
        let mut restless: BTreeMap<String, Obstacle> = BTreeMap::new();
        for (of, why) in came.others.iter().flatten() {
            // That it cannot be read is no matter of time.
            let known = restless.entry(of.clone()).or_insert(*why);
            *known = (*known).min(*why);
        }
        if came.others.is_empty() {
            true
        } else if state.looks < LOOKS {
            sent.looks += 1;
            false
        } else {
            // What git knows of these would never fit to what is there.
            sent.busy = restless;
            sent.busy.is_empty()
        }
    };
    let files = came.entries.iter().zip(&came.was);
    sent.files = files
        .map(|(entry, was)| (Chosen::out_of_list(&entry.path).to_string(), *was))
        .collect();
    if is_last {
        // What the system has of these is an old one, and nobody can say that it is right.
        for path in came.unsent.drain(..) {
            // It is there, or was a moment ago, and was never read as it is.
            round.left.push(Stayed {
                path: Chosen::in_list(&path),
                why: StayedWhy::Gone,
            });
            if state.files.contains_key(&path) {
                sent.gone.insert(path);
            }
        }
    }
    let mut lines: Vec<Value> = sent
        .gone
        .iter()
        .map(|path| json!({ "gone": path }))
        .collect();

    let before = (state.used, sent.gone.is_empty() && sent.files.is_empty());
    let mut said = None;
    if is_last {
        let mut there: BTreeMap<&str, u64> = BTreeMap::new();
        let mut sizes: HashMap<&str, u64> = HashMap::new();
        let old = state.files.iter();
        let old =
            old.filter(|(path, _)| !sent.gone.contains(*path) && !sent.files.contains_key(*path));
        for (path, was) in old.chain(&sent.files) {
            if let Some((top, _)) = path.split_once('/') {
                *there.entry(top).or_default() += 1;
                *sizes.entry(top).or_default() += was.size;
            }
        }
        for top in round.links.keys() {
            there.entry(top).or_default();
        }
        let mut all = std::mem::take(&mut round.lines);
        for (name, files) in there {
            let links = round.links.get(name).copied().unwrap_or(0);
            if files + links > 0 {
                let bytes = sizes.get(name).copied().unwrap_or(0);
                all.push(json!({"folder": name, "files": files, "bytes": bytes, "links": links}));
            }
        }
        let sum = all.iter().fold(Sha256::new(), |sum, line| {
            sum.chain_update(line.to_string()).chain_update(b"\n")
        });
        said = Some(hex(&sum.finalize()));
        lines.append(&mut all);
    }
    let left = std::mem::take(&mut round.left);
    if before.1 && !is_last {
        // Nothing of this could be sent. What was found out about it counts all the same.
        state.held.extend(sent.held);
        state.busy.extend(sent.busy);
        state.looks = sent.looks;
        state.exposed.extend(sent.exposed);
        if !is_over {
            round.left = left;
        }
        return Ok((None, is_over));
    }
    if before.1 && at.said.is_some() && at.said == said.as_deref() {
        return Ok((Some(Next::End(left)), true));
    }
    let bytes: u64 = came.entries.iter().map(|entry| entry.size).sum();
    let files = came.entries.len() as u64;
    let used = (files + lines.len() as u64, bytes);
    if before.0 .0 + used.0 > at.project.files || before.0 .1 + used.1 > at.project.bytes {
        return Err(MoveError::Outgrown);
    }
    sent.lines = lines.len() as u64;

    let (folder, move_id, number) = (at.folder.clone(), at.move_id.to_string(), at.number);
    let (size, sha256, part) = blocking(move || {
        let part = folder.part()?;
        let into = part.file.try_clone()?;
        let raw = &came.raw.file;
        let (size, sha256) = pack::write(into, &move_id, number, &came.entries, Some(&lines), raw)?;
        Ok((size, sha256, part))
    })
    .await?;
    part.keep(at.folder, &bundle_name(number))?;
    at.folder.save(&files_name(number), &sent)?;
    state.add(&sent);
    if !is_over {
        round.left = left.clone();
    }
    let bundled = Bundled {
        size,
        sha256,
        files,
        bytes,
        left: if said.is_some() { left } else { Vec::new() },
        said,
    };
    Ok((Some(Next::Bundle(Box::new(bundled))), is_over))
}

/// What came out of the container.
struct Came {
    raw: Part,
    end: u64,
    most: u64,
    /// Of what was announced.
    room: u64,
    entries: Vec<Entry>,
    /// Of each entry.
    was: Vec<Was>,
    /// Files that were not as the look had them: of which repository, if git needs it, and what
    /// is the matter with it.
    others: Vec<Option<(String, Obstacle)>>,
    unsent: Vec<String>,
    held: BTreeMap<String, Held>,
}

async fn read(
    inside: &Inside,
    at: &At<'_>,
    wanted: Vec<Wanted>,
    room: u64,
) -> Result<Came, MoveError> {
    let (mut tries, mut is_again) = (0, false);
    loop {
        let came = Came {
            raw: at.folder.part()?,
            end: 0,
            most: at.project.most,
            room,
            entries: Vec::new(),
            was: Vec::new(),
            others: Vec::new(),
            unsent: Vec::new(),
            held: BTreeMap::new(),
        };
        if wanted.is_empty() {
            return Ok(came);
        }
        // A name that begins with `-` would be an option of `tar`. In the order in which they
        // are to be read.
        let names: Vec<String> = wanted
            .iter()
            .map(|one| format!("./{}", one.file.path))
            .collect();
        let (input, arguments) = inside::names(names.iter().map(String::as_str));
        let mut waiting: HashMap<String, Wanted> =
            names.into_iter().zip(wanted.iter().cloned()).collect();
        let go_through = move |from: &mut dyn Read| {
            let (most, mut came) = (waiting.len(), came);
            let members = inside::read_files(from, most, |head, content| {
                // One that was not asked for, or came before.
                let wanted = waiting.remove(&head.path).ok_or(MoveError::Unexpected)?;
                came.take(wanted, head, content)
            })?;
            for one in waiting.into_values() {
                came.others.push(one.of.map(|of| (of, Obstacle::Busy)));
                came.unsent.push(one.file.path);
            }
            Ok((came, members))
        };
        let run = inside.run_for(
            inside::TO_PACK,
            inside::PACK_PROJECT,
            &arguments,
            input,
            go_through,
        );
        let ((mut came, members), said) = run.await?;
        // Of a file that became shorter we would have zeros at the end.
        if !said.shrank {
            let bad = inside.differing(false, members, said).await?;
            if bad.is_empty() || is_again {
                came.leave(&bad, &wanted);
                return Ok(came);
            }
            is_again = true;
            continue;
        }
        tries += 1;
        if tries == TRIES {
            return Err(MoveError::Unexpected);
        }
    }
}

impl Came {
    /// These could not be read to their end, twice.
    fn leave(&mut self, bad: &BTreeSet<String>, wanted: &[Wanted]) {
        let is_bad = |path: &str| bad.contains(&format!("./{path}"));
        let mut was = std::mem::take(&mut self.was).into_iter();
        let entries = std::mem::take(&mut self.entries);
        for (entry, was) in entries.into_iter().zip(&mut was) {
            if !is_bad(Chosen::out_of_list(&entry.path)) {
                self.entries.push(entry);
                self.was.push(was);
            }
        }
        for one in wanted.iter().filter(|one| is_bad(&one.file.path)) {
            if !self.unsent.contains(&one.file.path) {
                self.unsent.push(one.file.path.clone());
            }
            let of = one.of.clone();
            self.others.push(of.map(|of| (of, Obstacle::Unreadable)));
        }
    }

    fn take(
        &mut self,
        wanted: Wanted,
        head: inside::Head,
        content: &mut dyn Read,
    ) -> Result<(), MoveError> {
        let Wanted { file, judge, of } = wanted;
        let is_same = (head.size, head.time) == (file.size, file.time);
        if !is_same {
            self.others.push(of.map(|of| (of, Obstacle::Busy)));
        }
        // Older than what was there: something else has its name now, perhaps over a link.
        let is_older = !is_same && head.time < file.time;
        // The next look works out what has room, if it has grown since this one.
        if is_older || self.end + head.size > self.most.min(self.room) {
            self.unsent.push(file.path);
            return Ok(());
        }
        let (size, sha256) = if file.is_rewritten {
            if head.size > MOST_REFS {
                return Err(MoveError::Unexpected);
            }
            let mut text = Vec::new();
            content.read_to_end(&mut text).map_err(broken)?;
            if text.len() as u64 != head.size {
                return Err(MoveError::Interrupted);
            }
            let text = packed_refs(&text);
            let size = text.len() as u64;
            write_into(&self.raw.file, self.end, &mut &text[..], size, false)?
        } else {
            let from = &mut content.take(head.size);
            write_into(&self.raw.file, self.end, from, head.size, false)?
        };
        if judge != Judge::Nothing {
            let mut beginning = Vec::new();
            (&self.raw.file).seek(SeekFrom::Start(self.end))?;
            let most = size.min(judge.needs());
            (&self.raw.file).take(most).read_to_end(&mut beginning)?;
            if let Some(why) = judge.refuses(&beginning, size) {
                if is_same {
                    let seen = file.seen;
                    self.held.insert(file.path.clone(), Held { seen, why });
                }
                self.unsent.push(file.path);
                return Ok(());
            }
        }
        self.was.push(Was {
            seen: is_same.then_some(file.seen),
            size,
            run: file.run,
            private: file.private,
        });
        self.entries.push(Entry {
            path: Chosen::in_list(&file.path),
            start: self.end,
            size,
            time: head.time,
            run: file.run,
            private: file.private,
            sha256,
        });
        self.end += size;
        Ok(())
    }
}
