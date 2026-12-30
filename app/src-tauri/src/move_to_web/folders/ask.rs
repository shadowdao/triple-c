//! What git says of each repository.
//!
//! **Git must not run anything that a repository names**: its settings can have
//! programs for watching, for filters, for signatures and for fetching, and
//! hooks. There is no way to have git leave the settings of a repository out, so
//! ours are put over them, through the environment, which counts more than all
//! files, those that are included too. If ours do not hold (git before 2.31 does
//! not know this way), nothing is asked at all.
//!
//! The numbers of the check come from the calls that the format names ("The
//! check"), with that environment and with the few settings that the system will
//! have. What git ignores is asked with the person's own settings.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read};

use sha2::{Digest, Sha256};

use super::config::{autocrlf, values, Remote, Setting};
use super::names::{in_git, is_like_git, is_ref, is_sum, Stage};
use super::repositories::Repository;
use super::search::{named, Named};
use super::shown;
use super::sort::Why;
use super::tree::{mark, next, Id, Kind, Seen, Tree};
use crate::move_to_web::error::MoveError;
use crate::move_to_web::inside::{self, Inside};
use crate::move_to_web::keys;

/// The names are two for each repository, below `/workspace`: its `.git`, and its
/// folder. A `-` behind them says that it is a worktree, `=` that it is none.
///
/// Each part of the answer begins with its name. What git prints has a NUL
/// behind each thing or none at all, so an empty record is never in it: one, or two
/// if the last was not ended, and then `=end` with its exit code are the end.
///
/// `timeout` stays in the group of the script (`--foreground`), so that it ends
/// with all others when nobody listens any more.
pub const ASK: &str = r#"
command -v timeout >/dev/null && command -v sed >/dev/null || exit 3
input "$3"
W=$2
nl='
'
told() {
  # All questions to one repository have one time together.
  left=$((END - $(date +%s)))
  [ "$left" -gt 0 ] || return 124
  [ "$left" -lt "$T" ] || left=$T
  timeout --foreground -k 5 "$left" git --no-pager "$@" 2>/dev/null
}
g() { told "$@" </dev/null; }
part() {
  printf '=part %s\0' "$1"
  shift
  "$@"
  printf '\0\0=end %s\0' "$?"
}
with() {
  eval "export GIT_CONFIG_KEY_$n=\"\$1\" GIT_CONFIG_VALUE_$n=\"\$2\""
  n=$((n + 1))
  export GIT_CONFIG_COUNT="$n"
}
seen() (
  cd -P "$GIT_DIR" 2>/dev/null && find . -mindepth 1 \
    \( -path ./objects -o -path ./modules -o -path ./worktrees -o -path ./lfs -o -path ./hooks \) -prune \
    -o -type f -printf '%s\t%T@\t%D:%i\t%P\0' 2>/dev/null
)
settings() {
  printf 'filemode=%s\0ignorecase=%s\0autocrlf=%s\0objects=%s\0' "$f" "$i" "$c" "$(g rev-parse --show-object-format)"
}
filtered() {
  { g ls-files -z
    g diff-index --cached --name-only --no-renames --diff-filter=D --ignore-submodules=all -z HEAD
  } | told check-attr -z --stdin filter |
    sed -z 'N;N;/\x00filter\x00\(unspecified\|unset\)$/d;s/\x00filter\x00[^\x00]*$//'
}
history() {
  {
    codes=$( {
      { T=$L g rev-list --all --reflog; echo "$?" >&5; } |
        { T=$L told diff-tree --stdin -r -c --root --no-commit-id --name-only --no-renames --no-ext-diff --no-textconv --diff-filter=A -z; echo "$?" >&5; } |
        { head -c 400000000 >&6; [ -z "$(head -c 1 | tr '\0' x)" ]; echo "$?" >&5; }
    } 5>&1 )
  } 6>&1
  # The last one says that nothing was behind the end.
  [ "$codes" = "0${nl}0${nl}0" ]
}
repository() {
  export GIT_DIR="$W/$1" GIT_WORK_TREE="$W/$2"
  cd -P "$GIT_WORK_TREE" 2>/dev/null || return
  # Whoever opens a pipe waits for ever, and a link can lead to one.
  for one in HEAD index config config.worktree commondir packed-refs shallow info/attributes info/exclude info/grafts; do
    [ ! -e "$GIT_DIR/$one" ] || [ -f "$GIT_DIR/$one" ] || return
  done
  END=$(($(date +%s) + T))
  part before seen
  # Reading the settings runs nothing.
  part config g config -z --list --show-scope
  f=$(g config --type=bool --get core.filemode)
  i=$(g config --type=bool --get core.ignorecase)
  c=$(g config --type=bool --get core.autocrlf)
  # That is no yes and no no.
  case $(g config --get core.autocrlf) in [iI][nN][pP][uU][tT]) c=input ;; esac
  drivers=$(g config --name-only --get-regexp '^filter\.')
  [ "$?" -le 1 ] || return
  n=0
  with core.fsmonitor false
  with core.hooksPath /dev/null
  with core.untrackedCache false
  with core.bare false
  with safe.directory '*'
  with log.showSignature false
  with gpg.program false
  last=
  IFS=$nl
  for driver in $drivers; do
    driver=${driver%.*}
    [ "$driver" = "$last" ] && continue
    last=$driver
    with "$driver.clean" ''
    with "$driver.smudge" ''
    with "$driver.process" ''
    with "$driver.required" false
    [ "$n" -lt 2000 ] || return
  done
  unset IFS
  with triple-c.look yes
  [ "$(g config --get triple-c.look)" = yes ] || return
  part settings settings
  part others g ls-files -z --others --exclude-standard

  export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1
  with core.excludesFile /dev/null
  with core.attributesFile /dev/null
  with core.filemode "${f:-true}"
  with core.ignorecase "${i:-false}"
  [ -z "$c" ] || with core.autocrlf "$c"
  with core.symlinks true
  with core.eol native
  with core.safecrlf false
  with core.precomposeunicode false
  with core.sparseCheckout false
  with core.trustctime true
  with core.checkStat default
  with core.ignoreStat false
  part head g rev-parse --verify --quiet 'HEAD^{commit}'
  part branch g symbolic-ref --quiet --short HEAD
  part branches g for-each-ref '--format=%(objectname) %(refname)' refs/heads
  part stashes g stash list --format=%H
  part refs g for-each-ref '--format=%(refname)'
  part tracked g ls-files -z --stage -v
  part filtered filtered
  part status g status --porcelain=v1 -z --untracked-files=all --no-renames --ignore-submodules=all
  part after seen
  [ "$3" = - ] && return
  # Tags, notes and all else too, and the `HEAD` of each worktree.
  part ahead g rev-list --count --exclude=refs/stash --all --not --remotes
  part history history
}
export GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1 GIT_TERMINAL_PROMPT=0
export GIT_ALLOW_PROTOCOL=none GIT_SSH_COMMAND=false GIT_ASKPASS=false GIT_EDITOR=false
{
  if command -v git >/dev/null; then
    T=$4 L=$5
    ulimit -d 2097152 2>/dev/null
    set -f
    IFS=$nl
    set -- $names
    unset IFS
    while [ $# -ge 3 ]; do
      printf '=repository\0'
      (repository "$1" "$2" "$3")
      shift 3
    done
  fi
  printf '=all\0'
} | gzip -1
"#;

/// Seconds for all questions about one repository, and for all names in its history.
const FOR_ONE: u32 = 900;
const FOR_HISTORY: u32 = 300;
/// Texts of one part that are kept: the branches, the settings.
const MOST_TEXT: usize = 32 << 20;
const MOST_NAMED: usize = 1_000;
const MOST_THINGS: u64 = 10_000_000;
/// Bytes of one part, whether they are kept or not. A thing can have 64 KiB.
const MOST_PART: u64 = 1 << 30;
/// Bytes that are kept, of all repositories together: `before`, `after`, the settings, and names.
const MOST_KEPT: usize = 128 << 20;
/// What a thing takes besides its own text.
const FOR_EACH: usize = 128;
/// Names in a history that were looked at already.
const MOST_REMEMBERED: usize = 1_000_000;

/// How many, and the SHA-256 of the lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sum {
    pub count: u64,
    pub sha256: String,
}

impl Sum {
    fn of(lines: &[u8]) -> Sum {
        Sum {
            count: lines.iter().filter(|byte| **byte == b'\n').count() as u64,
            sha256: crate::move_to_web::pack::hex(&Sha256::digest(lines)),
        }
    }
}

/// What looks like a key in the history, the index, or a file that git has. **In the history
/// itself only names were looked at**, and what nothing points to has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    /// Names of keys, then files with one in them, then what is doubtful. All need a yes.
    pub keys: BTreeSet<(Why, String)>,
    /// More than are kept.
    pub more: u64,
    /// Not all of it was looked through.
    pub is_unsure: bool,
}

/// What the name alone says, below the folder of the repository.
pub fn by_name(path: &str) -> Option<Why> {
    let parts: Vec<&str> = path.split('/').collect();
    match named(&parts) {
        Named::Key | Named::IsToken => Some(Why::Key),
        Named::AboutKeys => Some(Why::Doubtful),
        Named::Fine | Named::Doubtful => None,
    }
}

impl History {
    fn name(&mut self, path: &str) {
        if let Some(why) = by_name(path) {
            self.add(why, path);
        }
    }

    /// Below the folder of the repository.
    pub fn add(&mut self, why: Why, path: &str) {
        let path = keys::blanked_path(path);
        // The first of these is the one to tell.
        for other in [Why::Key, Why::HasKey, Why::Doubtful] {
            let other = (other, path.clone());
            if other.0 < why && self.keys.contains(&other) {
                return;
            }
            if other.0 > why {
                self.keys.remove(&other);
            }
        }
        self.keys.insert((why, path));
        if self.keys.len() > MOST_NAMED {
            self.keys.pop_last();
            self.more += 1;
        }
    }
}

#[derive(Debug, Clone)]
pub struct Known {
    pub settings: Vec<Setting>,
    pub filemode: bool,
    pub ignorecase: bool,
    pub autocrlf: Option<&'static str>,
    pub objects: &'static str,
    pub head: Option<String>,
    pub branch: Option<String>,
    /// Without those whose names do not fit.
    pub branches: Sum,
    pub stashes: Sum,
    /// Names of branches, tags and so on that do not fit, and `refs/replace/…`: they stay.
    pub left_refs: Vec<String>,
    pub more_left_refs: u64,
    pub replaces: bool,
    /// Files that git calls changed and that are not there, without those of a filter.
    pub gone: u64,
    pub has_bad_index: bool,
    /// Commits that no remote is known to have, whatever names them.
    pub ahead: Option<u64>,
    /// There are branches of a remote that is not in the settings any more, or whose address
    /// nobody could use there. So nobody can say what is pushed.
    pub has_lost_remote: bool,
    /// Files with a changed content that git was told not to look at, or that may have one.
    pub unwatched: u64,
    /// The name of a branch or a tag is no text.
    pub has_odd_ref: bool,
    pub history: History,
    /// `HEAD`, the refs, the logs and the index, before and after all of this.
    pub before: BTreeMap<String, Seen>,
    pub after: BTreeMap<String, Seen>,
}

/// One and those that it belongs to.
fn can_ask(all: &[Repository], number: usize) -> bool {
    let mut at = Some(number);
    std::iter::from_fn(|| {
        let one = &all[at?];
        at = one.of();
        Some(one)
    })
    .all(|one| one.can_ask)
}

/// Asks git about each that can be asked, and marks the files in the tree.
pub async fn ask(
    inside: &Inside,
    mut tree: Tree,
    mut all: Vec<Repository>,
) -> Result<(Tree, Vec<Repository>), MoveError> {
    let mut asked = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for (number, one) in all.iter().enumerate() {
        let Some(git) = one.git.filter(|_| can_ask(&all, number)) else {
            continue;
        };
        let paths = [tree.path(git), tree.path(one.place)];
        if paths.iter().any(|path| path.contains('\n')) {
            continue;
        }
        names.extend(paths);
        names.push(if one.is_worktree() { "-" } else { "=" }.to_string());
        asked.push(number);
    }
    if asked.is_empty() {
        return Ok((tree, all));
    }
    let (input, mut arguments) = inside::names(names.iter().map(String::as_str));
    arguments.extend([FOR_ONE, FOR_HISTORY].map(|seconds| seconds.to_string()));
    let read = move |from: &mut dyn Read| {
        let mut from = Parts::new(from);
        for number in asked {
            if from.control()? != "=repository" {
                // There is no git.
                return Ok((tree, all));
            }
            let place = all[number].place;
            // That of a worktree is a matter of its main repository.
            let has_history = !all[number].is_worktree();
            let known = from.known(&mut tree, place, has_history);
            all[number].known = known.map_err(|error| match error {
                MoveError::TooManyProjectFiles => MoveError::TooMuchOfGit {
                    name: shown::name(&tree.path(place)),
                },
                error => error,
            })?;
        }
        if from.control()? != "=all" {
            return Err(MoveError::Unexpected);
        }
        Ok((tree, all))
    };
    Ok(inside.run(ASK, &arguments, input, read).await?.0)
}

struct Parts<'a> {
    from: BufReader<&'a mut dyn Read>,
    record: Vec<u8>,
    /// Of all of it.
    things: u64,
    /// Bytes that may still be kept.
    room: usize,
    /// What comes next, if it was read already.
    waiting: Option<String>,
}

impl<'a> Parts<'a> {
    fn new(from: &'a mut dyn Read) -> Self {
        Parts {
            from: BufReader::with_capacity(64 << 10, from),
            record: Vec::new(),
            things: 0,
            room: MOST_KEPT,
            waiting: None,
        }
    }

    fn control(&mut self) -> Result<String, MoveError> {
        if let Some(waiting) = self.waiting.take() {
            return Ok(waiting);
        }
        next(&mut self.from, &mut self.record)?;
        String::from_utf8(std::mem::take(&mut self.record)).map_err(|_| MoveError::Unexpected)
    }

    /// Everything of one part, one thing after another. Says whether it was good.
    fn each(
        &mut self,
        mut take: impl FnMut(&[u8]) -> Result<(), MoveError>,
    ) -> Result<bool, MoveError> {
        let mut size = 0;
        loop {
            next(&mut self.from, &mut self.record)?;
            if !self.record.is_empty() {
                self.things += 1;
                size += self.record.len() as u64;
                if self.things > MOST_THINGS || size > MOST_PART {
                    return Err(MoveError::TooManyProjectFiles);
                }
                take(&self.record)?;
                continue;
            }
            next(&mut self.from, &mut self.record)?;
            if self.record.is_empty() {
                next(&mut self.from, &mut self.record)?;
            }
            let code = self.record.strip_prefix(b"=end ");
            return Ok(code.ok_or(MoveError::Unexpected)? == b"0");
        }
    }

    /// A part that is one text, with its last line break.
    fn text(&mut self) -> Result<(Vec<u8>, bool), MoveError> {
        let mut found = Vec::new();
        self.from
            .by_ref()
            .take(MOST_TEXT as u64)
            .read_until(0, &mut found)
            .map_err(inside::broken)?;
        match found.pop() {
            Some(0) => {}
            Some(_) if found.len() + 1 >= MOST_TEXT => return Err(MoveError::TooManyProjectFiles),
            _ => return Err(MoveError::Interrupted),
        }
        next(&mut self.from, &mut self.record)?;
        if !self.record.is_empty() {
            return Err(MoveError::Unexpected);
        }
        next(&mut self.from, &mut self.record)?;
        let code = self.record.strip_prefix(b"=end ");
        Ok((found, code.ok_or(MoveError::Unexpected)? == b"0"))
    }

    /// One line, or none if git had nothing to say.
    fn line(&mut self) -> Result<Option<String>, MoveError> {
        let (text, is_good) = self.text()?;
        let text = String::from_utf8(text).ok().filter(|_| is_good);
        Ok(text
            .map(|text| text.trim_end_matches('\n').to_string())
            .filter(|text| !text.is_empty() && !text.contains('\n')))
    }

    fn seen(&mut self) -> Result<BTreeMap<String, Seen>, MoveError> {
        let mut found = BTreeMap::new();
        let mut room = self.room;
        self.each(|record| {
            if let Some((path, seen)) = seen_of(record) {
                // Everything else may change: it does not come.
                if in_git(&path, false) == Some(Stage::Names) {
                    keep(&mut room, path.len())?;
                    found.insert(path, seen);
                }
            }
            Ok(())
        })?;
        self.room = room;
        Ok(found)
    }

    /// None if git could not say all of it.
    fn known(
        &mut self,
        tree: &mut Tree,
        place: Id,
        has_history: bool,
    ) -> Result<Option<Known>, MoveError> {
        let mut known = Known {
            settings: Vec::new(),
            filemode: true,
            ignorecase: false,
            autocrlf: None,
            objects: "sha1",
            head: None,
            branch: None,
            branches: Sum::of(b""),
            stashes: Sum::of(b""),
            left_refs: Vec::new(),
            more_left_refs: 0,
            replaces: false,
            gone: 0,
            has_bad_index: false,
            ahead: None,
            has_lost_remote: false,
            unwatched: 0,
            has_odd_ref: false,
            history: History::default(),
            before: BTreeMap::new(),
            after: BTreeMap::new(),
        };
        let (mut good, mut heard) = (BTreeSet::new(), BTreeSet::new());
        // Names that were looked at: one can come with each commit.
        let mut names = Names::default();
        let mut is_through = !has_history;
        // Files of git that are not in the tree: those of a filter, and those in a folder that
        // cannot be listed. Git may see that these are there.
        let (mut filtered, mut hidden) = (HashSet::new(), HashSet::new());
        loop {
            let control = self.control()?;
            let Some(part) = control.strip_prefix("=part ") else {
                self.waiting = Some(control);
                break;
            };
            // Else it could go on for ever.
            if !heard.insert(part.to_string()) {
                return Err(MoveError::Unexpected);
            }
            let is_good = match part {
                "before" => {
                    known.before = self.seen()?;
                    true
                }
                "after" => {
                    known.after = self.seen()?;
                    true
                }
                "config" => self.config(&mut known)?,
                "settings" => self.settings(&mut known)?,
                "others" => self.each(|record| {
                    set(tree, place, record, mark::NEW);
                    Ok(())
                })?,
                "head" => {
                    known.head = self.line()?.filter(|head| is_sum(head));
                    true
                }
                "branch" => {
                    known.branch = self.line()?;
                    true
                }
                "branches" => {
                    let (text, is_good) = self.text()?;
                    known.branches = Sum::of(&without_bad_names(&text));
                    is_good
                }
                "stashes" => {
                    let (text, is_good) = self.text()?;
                    known.stashes = Sum::of(&text);
                    is_good
                }
                "refs" => self.refs(&mut known)?,
                "tracked" => self.tracked(tree, place, &mut names, &mut hidden, &mut known)?,
                "filtered" => {
                    let mut room = self.room;
                    let is_good = self.each(|record| {
                        if set(tree, place, record, mark::FILTERED).is_none() {
                            keep(&mut room, record.len())?;
                            filtered.insert(String::from_utf8_lossy(record).into_owned());
                        }
                        Ok(())
                    })?;
                    self.room = room;
                    is_good
                }
                "status" => {
                    filtered.extend(hidden.iter().cloned());
                    self.status(tree, place, &filtered, &mut known)?
                }
                "ahead" => {
                    known.ahead = self.line()?.and_then(|line| line.parse().ok());
                    true
                }
                "history" => {
                    is_through = self.history(&mut names, &mut known.history)?;
                    true
                }
                _ => return Err(MoveError::Unexpected),
            };
            if is_good {
                good.insert(part.to_string());
            }
        }
        known.history.is_unsure = !is_through;
        const NEEDED: &[&str] = &[
            "before", "config", "settings", "others", "head", "branch", "branches", "stashes",
            "refs", "tracked", "filtered", "status", "after",
        ];
        let is_whole = NEEDED.iter().all(|part| good.contains(*part));
        Ok(is_whole.then_some(known))
    }

    fn config(&mut self, known: &mut Known) -> Result<bool, MoveError> {
        let mut room = self.room;
        let mut scope: Option<String> = None;
        let is_good = self.each(|record| {
            keep(&mut room, record.len())?;
            let text = String::from_utf8_lossy(record).into_owned();
            match scope.take() {
                None => scope = Some(text),
                Some(scope) => known.settings.extend(Setting::parse(&scope, &text)),
            }
            Ok(())
        })?;
        self.room = room;
        Ok(is_good)
    }

    fn settings(&mut self, known: &mut Known) -> Result<bool, MoveError> {
        let mut crlf = String::new();
        let mut is_known = false;
        let is_good = self.each(|record| {
            let text = String::from_utf8_lossy(record);
            match text.split_once('=') {
                Some(("filemode", value)) => known.filemode = value != "false",
                Some(("ignorecase", value)) => known.ignorecase = value == "true",
                Some(("autocrlf", value)) => crlf = value.to_string(),
                Some(("objects", "sha1")) => is_known = true,
                Some(("objects", "sha256")) => {
                    known.objects = "sha256";
                    is_known = true;
                }
                _ => {}
            }
            Ok(())
        })?;
        known.autocrlf = autocrlf(&known.settings, &crlf);
        Ok(is_good && is_known)
    }

    fn refs(&mut self, known: &mut Known) -> Result<bool, MoveError> {
        let (text, is_good) = self.text()?;
        known.has_odd_ref |= std::str::from_utf8(&text).is_err();
        let remotes = values(&known.settings, "").remotes;
        known.has_lost_remote |= remotes.is_empty();
        for name in String::from_utf8_lossy(&text).lines() {
            if let Some(name) = name.strip_prefix("refs/remotes/") {
                let is_of = |one: &Remote| {
                    let rest = name.strip_prefix(one.remote.as_str());
                    rest.is_some_and(|rest| rest.starts_with('/'))
                };
                known.has_lost_remote |= !remotes.iter().any(is_of);
            }
            known.replaces |= name.starts_with("refs/replace/");
            if in_git(name, false).is_some() {
                continue;
            }
            if known.left_refs.len() < MOST_NAMED {
                known.left_refs.push(name.to_string());
            } else {
                known.more_left_refs += 1;
            }
        }
        Ok(is_good)
    }

    /// `H 100644 0123… 0<tab>PATH`
    fn tracked(
        &mut self,
        tree: &mut Tree,
        place: Id,
        names: &mut Names,
        hidden: &mut HashSet<String>,
        known: &mut Known,
    ) -> Result<bool, MoveError> {
        let mut room = self.room;
        let is_good = self.each(|record| {
            let at = record.iter().position(|byte| *byte == b'\t');
            let (about, path) = record.split_at(at.ok_or(MoveError::Unexpected)?);
            let path = &path[1..];
            let about = std::str::from_utf8(about).map_err(|_| MoveError::Unexpected)?;
            let mut about = about.split(' ');
            let (tag, mode) = (about.next().unwrap_or(""), about.next().unwrap_or(""));
            known.has_bad_index |= is_bad(mode, path);
            if names.is_new(path) {
                known.history.name(&String::from_utf8_lossy(path));
            }
            let mut marks = mark::TRACKED;
            if mode == "100755" {
                marks |= mark::INDEX_RUNS;
            }
            if tag == "S" || tag.starts_with(|c: char| c.is_ascii_lowercase()) {
                marks |= mark::UNWATCHED;
            }
            let path = String::from_utf8_lossy(path);
            let Some(id) = tree.find(place, &path) else {
                let is_watched = marks & mark::UNWATCHED == 0;
                if is_watched && mode != "160000" && is_hidden(tree, place, &path) {
                    keep(&mut room, path.len())?;
                    // One with a conflict comes three times.
                    known.gone += u64::from(hidden.insert(path.into_owned()));
                }
                return Ok(());
            };
            // A submodule is a folder, and nothing else is.
            if (mode == "160000") == (tree[id].kind == Kind::Folder) {
                known.unwatched +=
                    u64::from(marks & mark::UNWATCHED != 0 && !tree[id].has(mark::UNWATCHED));
                tree[id].marks |= marks;
            }
            Ok(())
        })?;
        self.room = room;
        Ok(is_good)
    }

    fn status(
        &mut self,
        tree: &mut Tree,
        place: Id,
        // Not to be counted here.
        others: &HashSet<String>,
        known: &mut Known,
    ) -> Result<bool, MoveError> {
        self.each(|record| {
            let Some(path) = record.get(3..) else {
                return Err(MoveError::Unexpected);
            };
            if record.starts_with(b"??") {
                set(tree, place, path, mark::UNTRACKED);
            } else if set(tree, place, path, mark::CHANGED).is_none()
                && !others.contains(&*String::from_utf8_lossy(path))
            {
                known.gone += 1;
            }
            Ok(())
        })
    }

    fn history(&mut self, names: &mut Names, found: &mut History) -> Result<bool, MoveError> {
        self.each(|record| {
            if names.is_new(record) {
                found.name(&String::from_utf8_lossy(record));
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Names {
    seen: HashSet<u64>,
    hasher: RandomState,
}

impl Names {
    fn is_new(&mut self, name: &[u8]) -> bool {
        self.seen.len() >= MOST_REMEMBERED || self.seen.insert(self.hasher.hash_one(name))
    }
}

/// Counts what is kept, before it is.
fn keep(room: &mut usize, size: usize) -> Result<(), MoveError> {
    let left = room.checked_sub(size + FOR_EACH);
    *room = left.ok_or(MoveError::TooManyProjectFiles)?;
    Ok(())
}

/// Whether it is in a folder that nobody of ours could list to its end.
fn is_hidden(tree: &Tree, place: Id, path: &str) -> bool {
    let mut at = place;
    for name in path.split('/') {
        match tree.child(at, name) {
            Some(id) => at = id,
            None => break,
        }
    }
    tree[at].kind == Kind::Folder && tree[at].has(mark::UNREADABLE)
}

/// Marks what is at this path of a repository. None if nothing is there.
fn set(tree: &mut Tree, place: Id, path: &[u8], marks: u16) -> Option<Id> {
    let path = String::from_utf8_lossy(path);
    // Of a repository in it, git says only the folder.
    let is_folder = path.ends_with('/');
    let id = tree.find(place, path.trim_end_matches('/'))?;
    if is_folder && tree[id].kind != Kind::Folder {
        return None;
    }
    tree[id].marks |= marks;
    Some(id)
}

/// `SIZE<tab>TIME<tab>DISK:NUMBER<tab>PATH`
fn seen_of(record: &[u8]) -> Option<(String, Seen)> {
    let text = std::str::from_utf8(record).ok()?;
    let mut parts = text.splitn(4, '\t');
    let (size, time) = (parts.next()?, parts.next()?);
    let (disk, number) = parts.next()?.split_once(':')?;
    let (seconds, rest) = time.split_once('.').unwrap_or((time, ""));
    let nanos: String = rest.chars().chain("000000000".chars()).take(9).collect();
    let seen = Seen {
        size: size.parse().ok()?,
        time: (
            seconds.parse().unwrap_or(0).min(1 << 40),
            nanos.parse().unwrap_or(0),
        ),
        file: (disk.parse().ok()?, number.parse().ok()?),
    };
    Some((parts.next()?.to_string(), seen))
}

/// The lines of the branches whose names may come.
fn without_bad_names(text: &[u8]) -> Vec<u8> {
    text.split_inclusive(|byte| *byte == b'\n')
        .filter(|line| {
            let name = std::str::from_utf8(line).ok().and_then(|line| {
                let (_, name) = line.trim_end_matches('\n').split_once(' ')?;
                name.strip_prefix("refs/")
            });
            name.is_some_and(is_ref)
        })
        .flatten()
        .copied()
        .collect()
}

/// Git would never have written such a path into its index, and the system
/// refuses the history for it.
fn is_bad(mode: &str, path: &[u8]) -> bool {
    let path = String::from_utf8_lossy(path);
    let mut parts = path.split('/');
    let last = path.rsplit('/').next().unwrap_or("");
    !matches!(mode, "100644" | "100755" | "120000" | "160000")
        || parts.any(|part| matches!(part, "" | "." | "..") || is_like_git(part))
        || (mode == "120000" && super::names::is_like_modules(last))
}
