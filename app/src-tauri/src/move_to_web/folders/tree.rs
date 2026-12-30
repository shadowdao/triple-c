//! Everything in `/workspace`, as one list tells it. Names and numbers in it are
//! those of a stranger: how much is kept has a limit, and nothing of it is
//! ever a path on this computer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};

use serde::{Deserialize, Serialize};

use super::budget::Budget;
use super::shown;
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::{broken, Inside};

/// Two records for each thing, each ended by a NUL: whether it can be read (`r`),
/// kind, size, time, mode, disk and number there, path; and where a link leads.
/// A folder comes before what is in it. The last one says how `find` ended, and the one before it
/// what it could not look through, if there was something. What only the rights forbid is marked
/// with the folder itself.
pub const LIST: &str = r#"
find --version 2>/dev/null | grep -q GNU || exit 3
{
  if cd -P "$2" 2>/dev/null; then
    # What it prints goes past the words of its errors.
    { words=$( {
      {
    find . -mindepth 1 -ignore_readdir_race \
      \( -type l -printf r -o -type d ! -executable -printf n -o -readable -printf r -o -printf n \) \
      -printf '\t%y\t%s\t%T@\t%m\t%D:%i\t%P\0%l\0' 2>&1 >&5 5>&-
        printf 'end%s' "$?"
      } | sed '/: Permission denied$/d' | tail -c 60000
    } ); } 5>&1
    code=${words##*end}
    [ "$code" = 0 ] || printf 'words\t%s\0' "${words%end*}"
    printf 'end\t%s\0' "$code"
  else
    printf 'end\t2\0'
  fi
} | gzip -1
"#;

pub const MOST_NODES: usize = 2_000_000;
/// Folders in each other. The shortest path of this depth is longer than one that may come, so
/// nothing below could.
pub const MOST_DEPTH: usize = 500;
/// All names, and where the links lead. They are in numbers of 32 bits.
const MOST_NAMES: usize = 128 << 20;
/// `find` can go deeper than the longest path that Linux takes.
const MOST_RECORD: u64 = 64 << 10;
/// What `find` said may have been cut off then.
const MOST_WORDS: usize = 59_000;
const MOST_NAME: usize = 4 << 10;

pub type Id = u32;
/// `/workspace` itself.
pub const ROOT: Id = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Link,
    Other,
}

/// What git and a look into the files say of it later.
pub mod mark {
    /// Nobody of ours can read it, or go into it.
    pub const UNREADABLE: u16 = 1;
    /// Its name is no text.
    pub const NO_TEXT: u16 = 1 << 1;
    /// In the index of its repository. Of a folder: a submodule.
    pub const TRACKED: u16 = 1 << 2;
    /// It can be run, by the index.
    pub const INDEX_RUNS: u16 = 1 << 3;
    /// Git was told not to look whether it is changed.
    pub const UNWATCHED: u16 = 1 << 4;
    /// Not in the index and not ignored either, with the person's own settings.
    pub const NEW: u16 = 1 << 5;
    /// The same with the settings that the system has: a line `??` of `git status`.
    pub const UNTRACKED: u16 = 1 << 6;
    /// Another line of `git status`.
    pub const CHANGED: u16 = 1 << 7;
    /// A `filter` changes it, as that of LFS.
    pub const FILTERED: u16 = 1 << 8;
    /// Somebody has looked for a key in it.
    pub const SEARCHED: u16 = 1 << 9;
    pub const HAS_KEY: u16 = 1 << 10;
    /// Too large, not a text, or gone: nobody knows what is in it.
    pub const NOT_SEARCHED: u16 = 1 << 11;
    /// It begins as programs do.
    pub const IS_PROGRAM: u16 = 1 << 12;
    /// What is in this folder is too deep to come, and was not kept.
    pub const TOO_DEEP: u16 = 1 << 13;
    /// It was read, and it is no text, but a picture or something like that.
    pub const NO_WORDS: u16 = 1 << 14;
    /// The disk answered with an error, so more can be in this folder than was listed.
    pub const INCOMPLETE: u16 = 1 << 15;
    /// Of a folder: nobody knows all that is in it.
    pub const UNLISTED: u16 = UNREADABLE | INCOMPLETE;
}

#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub above: Id,
    name: (u32, u16),
    pub kind: Kind,
    pub mode: u16,
    pub marks: u16,
    nanos: u32,
    pub size: u64,
    /// In seconds since 1970.
    pub time: u64,
    disk: u64,
    number: u64,
    /// Of its path below `/workspace`, in bytes.
    pub length: u32,
}

/// Which file it was, and as it was then. Another one means that it has to be
/// read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Seen {
    pub size: u64,
    pub time: (u64, u32),
    pub file: (u64, u64),
}

#[derive(Debug)]
pub struct Tree {
    /// A folder is before what is in it.
    nodes: Vec<Node>,
    names: String,
    links: HashMap<Id, String>,
    /// By the folder that they are in, then by name.
    order: Vec<Id>,
    /// Where those of a folder begin in `order`.
    first: Vec<u32>,
    /// Some folder could not be read to its end.
    pub is_incomplete: bool,
}

impl Tree {
    pub async fn read(inside: &Inside, budget: &Budget) -> Result<Tree, MoveError> {
        let budget = budget.clone();
        let parse = move |from: &mut dyn Read| Tree::parse(from, &budget);
        Ok(inside.run(LIST, &[], Vec::new(), parse).await?.0)
    }

    pub fn parse(from: &mut dyn Read, budget: &Budget) -> Result<Tree, MoveError> {
        let mut found = Tree {
            nodes: vec![Node {
                above: ROOT,
                name: (0, 0),
                kind: Kind::Folder,
                mode: 0o755,
                marks: 0,
                nanos: 0,
                size: 0,
                time: 0,
                disk: 0,
                number: 0,
                length: 0,
            }],
            names: String::new(),
            links: HashMap::new(),
            order: Vec::new(),
            first: Vec::new(),
            is_incomplete: false,
        };
        let mut from = BufReader::with_capacity(64 << 10, from);
        let (mut record, mut target) = (Vec::new(), Vec::new());
        // The folders that we are in: the length of their path, and which they are.
        let mut path: Vec<u8> = Vec::new();
        let mut inside: Vec<(usize, Id)> = vec![(0, ROOT)];
        let mut words: Vec<u8> = Vec::new();
        let mut odd_names: HashMap<Id, Vec<u8>> = HashMap::new();
        loop {
            next(&mut from, &mut record)?;
            if let Some(code) = record.strip_prefix(b"end\t") {
                found.is_incomplete = match code {
                    b"0" => false,
                    b"1" => true,
                    _ => return Err(MoveError::Interrupted),
                };
                break;
            }
            if let Some(said) = record.strip_prefix(b"words\t") {
                words = said.to_vec();
                continue;
            }
            next(&mut from, &mut target)?;
            // Its place in the lists is counted with it.
            let has_room = budget.keep(record.len() + target.len()).is_ok();
            if !has_room || found.nodes.len() >= MOST_NODES || found.names.len() > MOST_NAMES {
                return Err(found.too_many());
            }
            let before = found.nodes.len() as Id;
            found.take(&record, &target, &mut path, &mut inside)?;
            let id = found.nodes.len() as Id - 1;
            if id == before && found[id].has(mark::NO_TEXT) {
                // Only names in one folder are compared, and there can be many.
                let path = record.splitn(7, |byte| *byte == b'\t').last();
                let name = path.and_then(|path| path.rsplit(|byte| *byte == b'/').next());
                odd_names.insert(id, name.unwrap_or_default().to_vec());
            }
        }
        found.sort(odd_names)?;
        if found.is_incomplete {
            found.mark_incomplete(&words);
        }
        Ok(found)
    }

    /// Finds the folders that `find` could not look through. If its words are not understood it
    /// can have been any of them.
    fn mark_incomplete(&mut self, words: &[u8]) {
        let is_cut = words.len() >= MOST_WORDS;
        let text = std::str::from_utf8(words).ok();
        let lines = text.filter(|text| !is_cut && !text.contains('\\'));
        let mut those: Vec<Id> = Vec::new();
        for line in lines.into_iter().flat_map(str::lines) {
            let path = line.strip_prefix("find: '");
            let path = path.and_then(|rest| Some(&rest[..rest.rfind("': ")?]));
            let mut at = ROOT;
            for name in path.unwrap_or("").split('/').filter(|name| *name != ".") {
                match self.child(at, name) {
                    Some(id) if self[id].kind == Kind::Folder => at = id,
                    _ => break,
                }
            }
            those.push(at);
        }
        let is_closed = |id: Id| self[id].has(mark::UNREADABLE);
        if those.is_empty() && !self.ids().any(is_closed) {
            those.push(ROOT);
        }
        if lines.is_none() {
            those.push(ROOT);
        }
        for id in those {
            self.nodes[id as usize].marks |= mark::INCOMPLETE;
        }
    }

    /// It is not in the list, and it could be there all the same.
    pub fn is_unlisted(&self, path: &str) -> bool {
        let mut at = ROOT;
        for name in path.split('/') {
            if self[at].has(mark::UNLISTED) && self[at].kind == Kind::Folder {
                return self.find(ROOT, path).is_none();
            }
            match self.child(at, name) {
                Some(id) => at = id,
                None => return false,
            }
        }
        false
    }

    fn take(
        &mut self,
        record: &[u8],
        target: &[u8],
        path: &mut Vec<u8>,
        inside: &mut Vec<(usize, Id)>,
    ) -> Result<(), MoveError> {
        let parts: Vec<&[u8]> = record.splitn(7, |byte| *byte == b'\t').collect();
        let [readable, kind, size, time, mode, disk, whole] = parts[..] else {
            return Err(MoveError::Unexpected);
        };
        let text = |part| std::str::from_utf8(part).map_err(|_| MoveError::Unexpected);
        let number = |part| -> Result<u64, MoveError> {
            text(part)?.parse().map_err(|_| MoveError::Unexpected)
        };
        let (above, name) = match whole.iter().rposition(|byte| *byte == b'/') {
            Some(at) => (&whole[..at], &whole[at + 1..]),
            None => (&whole[..0], whole),
        };
        if name.is_empty() || name.len() > MOST_NAME {
            return Err(MoveError::Unexpected);
        }
        let mut slashes = whole.iter().enumerate().filter(|(_, byte)| **byte == b'/');
        if let Some((end, _)) = slashes.nth(MOST_DEPTH - 1) {
            // Somebody whose folder is the last that is kept will be told of it.
            let last = inside
                .iter()
                .rfind(|(length, _)| whole.get(..*length) == Some(&whole[..end]));
            let (_, id) = last
                .filter(|(length, _)| *length == end)
                .ok_or(MoveError::Unexpected)?;
            self.nodes[*id as usize].marks |= mark::TOO_DEEP;
            return Ok(());
        }
        let above_id = loop {
            let (length, id) = *inside.last().ok_or(MoveError::Unexpected)?;
            path.truncate(length);
            if path == above {
                break id;
            }
            inside.pop();
        };
        let (seconds, rest) = text(time)?.split_once('.').unwrap_or((text(time)?, ""));
        let nanos: String = rest.chars().chain("000000000".chars()).take(9).collect();
        let (disk, inode) = text(disk)?.split_once(':').ok_or(MoveError::Unexpected)?;
        let lossy = String::from_utf8_lossy(name);
        let mut marks = 0;
        if readable != b"r" {
            marks |= mark::UNREADABLE;
        }
        if matches!(lossy, std::borrow::Cow::Owned(_)) {
            marks |= mark::NO_TEXT;
        }
        let id = self.nodes.len() as Id;
        // As it is shown and sent: a sign that is no text is another there.
        let before = if above_id == ROOT {
            0
        } else {
            self.nodes[above_id as usize].length + 1
        };
        let length = before + lossy.len() as u32;
        let start = self.names.len() as u32;
        self.names.push_str(&lossy);
        let kind = match kind {
            b"f" => Kind::File,
            b"d" => Kind::Folder,
            b"l" => Kind::Link,
            _ => Kind::Other,
        };
        if kind == Kind::Folder {
            path.clear();
            path.extend_from_slice(whole);
            inside.push((whole.len(), id));
        }
        if kind == Kind::Link {
            // One that is no text leads nowhere that we would name.
            let to = String::from_utf8(target.to_vec()).unwrap_or_default();
            // It counts against the same limit as the names.
            if self.names.len() + self.links.len() * 64 + to.len() > MOST_NAMES {
                return Err(self.too_many());
            }
            self.links.insert(id, to);
        }
        self.nodes.push(Node {
            above: above_id,
            name: (start, lossy.len() as u16),
            kind,
            mode: u16::from_str_radix(text(mode)?, 8).map_err(|_| MoveError::Unexpected)?,
            marks,
            nanos: nanos.parse().unwrap_or(0),
            size: number(size)?,
            // Before 1970 it is 0.
            time: seconds.parse().unwrap_or(0).min(1 << 40),
            disk: disk.parse().map_err(|_| MoveError::Unexpected)?,
            number: inode.parse().map_err(|_| MoveError::Unexpected)?,
            length,
        });
        Ok(())
    }

    /// With the folder that has the most of them.
    pub fn too_many(&self) -> MoveError {
        let (mut count, mut top): (HashMap<Id, usize>, Id) = (HashMap::new(), ROOT);
        for id in self.ids() {
            if self[id].above == ROOT {
                top = id;
            }
            *count.entry(top).or_default() += 1;
        }
        let most = count
            .into_iter()
            .max_by_key(|(id, count)| (*count, std::cmp::Reverse(self.name(*id))));
        MoveError::TooManyThings {
            name: most.map_or(String::new(), |(id, _)| shown::name(self.name(id))),
        }
    }

    /// Numbers everything anew: a folder before what is in it, and what is in one folder by its
    /// name. A disk lists it in an order of its own, and nothing that is said or cut off later
    /// may depend on that. `names` are those that are no text, as they are.
    fn sort(&mut self, names: HashMap<Id, Vec<u8>>) -> Result<(), MoveError> {
        let mut order: Vec<Id> = (1..self.nodes.len() as Id).collect();
        order.sort_unstable_by(|one, other| {
            let key = |id: Id| (self[id].above, self.name(id), names.get(&id));
            key(*one).cmp(&key(*other))
        });
        for two in order.windows(2) {
            let is_same =
                self[two[0]].above == self[two[1]].above && self.name(two[0]) == self.name(two[1]);
            // No folder has two of one name, but for those that are no text.
            if is_same && (self[two[0]].marks | self[two[1]].marks) & mark::NO_TEXT == 0 {
                return Err(MoveError::Unexpected);
            }
        }
        (self.order, self.first) = (order, self.count_children());

        let mut new = vec![ROOT; self.nodes.len()];
        let (mut next, mut rest) = (ROOT, vec![ROOT]);
        while let Some(id) = rest.pop() {
            new[id as usize] = next;
            next += 1;
            rest.extend(self.children(id).iter().rev());
        }
        for node in &mut self.nodes {
            node.above = new[node.above as usize];
        }
        let links = std::mem::take(&mut self.links).into_iter();
        self.links = links.map(|(id, to)| (new[id as usize], to)).collect();
        // In its place: there may be millions.
        for at in 0..new.len() {
            while new[at] as usize != at {
                let to = new[at] as usize;
                self.nodes.swap(at, to);
                new.swap(at, to);
            }
        }
        self.first = self.count_children();
        let mut free = self.first.clone();
        for id in self.ids() {
            let place = &mut free[self.nodes[id as usize].above as usize];
            self.order[*place as usize] = id;
            *place += 1;
        }
        Ok(())
    }

    /// Where the children of each begin in `order`.
    fn count_children(&self) -> Vec<u32> {
        let mut first = vec![0; self.nodes.len() + 1];
        for id in self.ids() {
            first[self[id].above as usize + 1] += 1;
        }
        for at in 1..first.len() {
            first[at] += first[at - 1];
        }
        first
    }

    /// All but `/workspace` itself, a folder before what is in it, and by their names.
    pub fn ids(&self) -> std::ops::Range<Id> {
        1..self.nodes.len() as Id
    }

    pub fn count(&self) -> usize {
        self.nodes.len()
    }

    pub fn name(&self, id: Id) -> &str {
        let (start, length) = self[id].name;
        &self.names[start as usize..start as usize + usize::from(length)]
    }

    /// Below `/workspace`.
    pub fn path(&self, id: Id) -> String {
        self.path_in(id, ROOT)
    }

    /// Below a folder that it is in.
    pub fn path_in(&self, id: Id, folder: Id) -> String {
        let (mut parts, mut at) = (Vec::new(), id);
        while at != folder && at != ROOT {
            parts.push(self.name(at));
            at = self[at].above;
        }
        parts.reverse();
        parts.join("/")
    }

    /// Where a link leads to, as it was written.
    pub fn target(&self, id: Id) -> &str {
        self.links.get(&id).map_or("", String::as_str)
    }

    pub fn children(&self, id: Id) -> &[Id] {
        let at = id as usize;
        &self.order[self.first[at] as usize..self.first[at + 1] as usize]
    }

    pub fn child(&self, id: Id, name: &str) -> Option<Id> {
        let all = self.children(id);
        all.binary_search_by(|one| self.name(*one).cmp(name))
            .ok()
            .map(|at| all[at])
    }

    /// What is there under this path, without following links.
    pub fn find(&self, from: Id, path: &str) -> Option<Id> {
        path.split('/')
            .try_fold(from, |at, name| self.child(at, name))
    }

    /// Itself, the folder that it is in, and so on, without `/workspace`.
    pub fn up(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(Some(id), |id| Some(self[*id].above)).take_while(|id| *id != ROOT)
    }

    pub fn is_in(&self, id: Id, folder: Id) -> bool {
        folder == ROOT || self.up(id).any(|one| one == folder)
    }

    /// The folder in `/workspace` that it is in, or itself.
    pub fn top(&self, id: Id) -> Id {
        self.up(id).last().unwrap_or(ROOT)
    }

    /// Everything in a folder, in the same order as [`Tree::ids`].
    pub fn all_in(&self, folder: Id) -> impl Iterator<Item = Id> + '_ {
        let mut rest = vec![folder];
        std::iter::from_fn(move || {
            let id = rest.pop()?;
            rest.extend(self.children(id).iter().rev());
            Some(id)
        })
        .skip(1)
    }

    /// Where the kernel gets to from a folder, over links. `root` is what
    /// `/workspace` is called there. None if nothing is there, or outside.
    pub fn follow(&self, from: Id, text: &str, root: &str) -> Option<Id> {
        const MOST_LINKS: u32 = 40;
        let mut rest: Vec<String> = Vec::new();
        let mut at = self.start(from, text, root, &mut rest)?;
        let mut links = 0;
        while let Some(part) = rest.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." if at == ROOT => return None,
                ".." => {
                    at = self[at].above;
                    continue;
                }
                _ => {}
            }
            if self[at].kind != Kind::Folder {
                return None;
            }
            let next = self.child(at, &part)?;
            if self[next].kind != Kind::Link {
                at = next;
                continue;
            }
            links += 1;
            if links > MOST_LINKS {
                return None;
            }
            at = self.start(at, self.target(next), root, &mut rest)?;
        }
        Some(at)
    }

    fn start(&self, from: Id, text: &str, root: &str, rest: &mut Vec<String>) -> Option<Id> {
        let (at, text) = match text.strip_prefix(root) {
            Some(inside) if inside.is_empty() || inside.starts_with('/') => (ROOT, inside),
            _ if text.starts_with('/') || text.is_empty() => return None,
            _ => (from, text),
        };
        rest.extend(text.split('/').rev().map(String::from));
        Some(at)
    }
}

impl std::ops::Index<Id> for Tree {
    type Output = Node;

    fn index(&self, id: Id) -> &Node {
        &self.nodes[id as usize]
    }
}

impl std::ops::IndexMut<Id> for Tree {
    fn index_mut(&mut self, id: Id) -> &mut Node {
        &mut self.nodes[id as usize]
    }
}

impl Node {
    pub fn has(&self, marks: u16) -> bool {
        self.marks & marks != 0
    }

    pub fn seen(&self) -> Seen {
        Seen {
            size: self.size,
            time: (self.time, self.nanos),
            file: (self.disk, self.number),
        }
    }
}

/// The next record, without its NUL.
pub fn next(from: &mut impl BufRead, record: &mut Vec<u8>) -> Result<(), MoveError> {
    record.clear();
    let size = from
        .by_ref()
        .take(MOST_RECORD)
        .read_until(0, record)
        .map_err(broken)?;
    if size == 0 {
        return Err(MoveError::Interrupted);
    }
    match record.pop() {
        Some(0) => Ok(()),
        _ => Err(MoveError::Unexpected),
    }
}
