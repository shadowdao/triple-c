//! Reading in the project's container. It is only ever read there: nothing is
//! written, no file of ours is put in, and Claude can go on working.
//!
//! The scripts need no Python, which old and own images may not have: only a
//! shell, GNU `find` and `tar`, and `gzip`, which every Ubuntu has. What they
//! print goes through `gzip`, because on AWS it crosses the network, and
//! because the sum at its end tells a whole answer from one that was cut off.
//!
//! **Whoever is in the container may be hostile.** So whatever comes is
//! counted and bounded here before it is kept, nothing of it is taken for a
//! path on this computer, and nothing of it, the error output least of all,
//! gets into an error or the log.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::time::Duration;

use bytes::Bytes;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use super::error::MoveError;
use crate::host::{AttachedExec, ContainerTarget, ExecChunk, ExecSpec};

/// Nothing at all for so long means that nobody is there any more. Reading
/// through all conversations of a large home has to fit in: `gzip` keeps back
/// the little that is found until it has enough. A container that stops, and a
/// line that breaks, are noticed at once.
const SILENCE: Duration = Duration::from_secs(900);
/// A script may not take longer, however busy it seems, here and in the
/// container. Looking is asked for by somebody who waits.
const TO_LOOK: Duration = Duration::from_secs(3600);
/// One bundle can be a single file of 8 GiB, over a slow line.
pub const TO_PACK: Duration = Duration::from_secs(6 * 3600);
/// Once everything has come, the script has this long to end.
const TO_END: Duration = Duration::from_secs(10);
/// For a question that is answered at once.
const TO_ANSWER: Duration = Duration::from_secs(60);
/// What `tar` says of a file that became shorter.
const SHRANK: &[u8] = b": File shrank by ";
/// What else it says of files that it leaves out, or that somebody works on.
const USUAL: [&[u8]; 8] = [
    b": Cannot stat: No such file or directory",
    b": Cannot open: No such file or directory",
    b": Cannot stat: Permission denied",
    b": Cannot open: Permission denied",
    b": File removed before we read it",
    b": file changed as we read it",
    b": socket ignored",
    b": Exiting with failure status due to previous errors",
];
/// Of one line in the error output. A name in it can be four times as long as it is.
const MOST_SAID: usize = 32 << 10;

const WORKSPACE: &str = "/workspace";

/// Exit code of our scripts: a tool is missing.
const NO_TOOLS: i64 = 3;

/// Every script begins with this. `$1` is the home folder.
///
/// Neither Docker nor the agent ends a script when the app or the line to it is
/// gone. They throw away what it prints, so it does not notice, and would read
/// through gigabytes for nobody. But both end its input then, which stays open
/// as long as somebody listens. `gone` waits for that and ends the script with
/// all that it has started: `timeout`, Docker and the agent each give it a
/// process group of its own. It begins at once if there is no input. It turns its
/// outputs away itself: `dash` keeps the old ones open if that stands behind the
/// call.
///
/// All input is names, and `input` takes all of them into `$names`, one on each
/// line, before the work begins: were they handed on one by one, `gone` could only
/// begin with the last ones. They are in the memory of the shell and never on a
/// disk, in their order, and no name that goes has a line break (`rules.rs`).
const BEGIN: &str = r#"
command -v gzip >/dev/null && command -v head >/dev/null || exit 3
H=$1
exec 3<&0
gone() {
  exec <&3 >/dev/null 2>&1
  trap '' TERM
  while read -r _; do :; done
  kill -0 $$ || exit
  kill -s TERM 0
  sleep 5
  kill -s KILL 0
}
input() {
  names=$(head -c "$1" | tr '\0' '\n')
  gone &
}
"#;

const NO_INPUT: &str = "gone &\n";

/// The running container of a project.
#[derive(Clone)]
pub enum Inside {
    Container(ContainerTarget),
    /// The same scripts on this computer, for tests.
    #[cfg(test)]
    Here {
        home: std::path::PathBuf,
        workspace: std::path::PathBuf,
        /// Scripts in the place of those that have this text in them, as from
        /// somebody who has replaced the tools.
        instead: Vec<(String, String)>,
    },
}

/// What a script wrote to its error output, reduced to what we ask of it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Said {
    /// `tar` filled up a file that became shorter while it was read.
    pub shrank: bool,
    /// Something was said that we do not know, or that a file could not be read to its end:
    /// `tar` fills that up with zeros too, and ends as if all were well.
    pub is_odd: bool,
}

impl Inside {
    /// Without the environment of the container, which has keys and could
    /// change what the tools do (`TAR_OPTIONS`).
    fn command(
        script: &str,
        has_input: bool,
        longest: Duration,
        home: &str,
        workspace: &str,
        arguments: &[String],
    ) -> Vec<String> {
        let mut command: Vec<String> = [
            "env",
            "-i",
            "PATH=/usr/local/bin:/usr/bin:/bin",
            "LC_ALL=C",
            &format!("HOME={home}"),
            "timeout",
            "-k",
            "5",
            &longest.as_secs().max(1).to_string(),
            "sh",
            "-c",
            &format!("{BEGIN}{}{script}", if has_input { "" } else { NO_INPUT }),
            "sh",
            home,
            workspace,
        ]
        .map(String::from)
        .to_vec();
        command.extend_from_slice(arguments);
        command
    }

    async fn open(
        &self,
        script: &str,
        has_input: bool,
        longest: Duration,
        arguments: &[String],
    ) -> Result<AttachedExec, MoveError> {
        match self {
            Inside::Container(target) => {
                let command = Self::command(
                    script,
                    has_input,
                    longest,
                    "/home/claude",
                    WORKSPACE,
                    arguments,
                );
                let spec = ExecSpec::new(command).working_dir(Some("/"));
                match tokio::time::timeout(TO_ANSWER, target.attach(spec)).await {
                    Ok(Ok(exec)) => Ok(exec),
                    // Not the reason: on AWS it is a text of the agent, and
                    // that is in the container.
                    _ => {
                        let kind = match target {
                            ContainerTarget::Docker { .. } => "Docker container",
                            ContainerTarget::Agent(_) => "AWS workspace",
                        };
                        log::warn!(
                            "Copy to Triple-C Web: could not start reading in the {}",
                            kind
                        );
                        Err(MoveError::Interrupted)
                    }
                }
            }
            #[cfg(test)]
            Inside::Here {
                home,
                workspace,
                instead,
            } => {
                let other = instead
                    .iter()
                    .find(|(part, _)| script.contains(part.as_str()));
                let command = Self::command(
                    other.map_or(script, |(_, other)| other),
                    has_input,
                    longest,
                    home.to_str().unwrap(),
                    workspace.to_str().unwrap(),
                    arguments,
                );
                super::tests::open_here(command)
            }
        }
    }

    /// Where the folders of the project are in there.
    pub fn workspace(&self) -> String {
        match self {
            Inside::Container(_) => WORKSPACE.to_string(),
            #[cfg(test)]
            Inside::Here { workspace, .. } => workspace.to_str().unwrap().to_string(),
        }
    }

    pub async fn is_running(&self) -> bool {
        match self {
            Inside::Container(target) => {
                let answer = tokio::time::timeout(TO_ANSWER, target.is_running()).await;
                matches!(answer, Ok(Ok(true)))
            }
            #[cfg(test)]
            Inside::Here { .. } => true,
        }
    }

    async fn exit_code(&self, id: &str) -> Option<i64> {
        match self {
            Inside::Container(target) => {
                tokio::time::timeout(Duration::from_secs(5), target.wait_exec_exit(id))
                    .await
                    .ok()
                    .flatten()
            }
            #[cfg(test)]
            Inside::Here { .. } => super::tests::exit_code(id).await,
        }
    }

    /// Runs a script, gives it `input`, and has `read` go through what it
    /// prints, unpacked, on a thread of its own. If this is dropped, the thread
    /// comes to an end by itself, with [`MoveError::Interrupted`].
    pub async fn run<T: Send + 'static>(
        &self,
        script: &str,
        arguments: &[String],
        input: Vec<u8>,
        read: impl FnOnce(&mut dyn Read) -> Result<T, MoveError> + Send + 'static,
    ) -> Result<(T, Said), MoveError> {
        self.run_for(TO_LOOK, script, arguments, input, read).await
    }

    /// Which of these files did not come as they are. If one cannot be read to its end, `tar`
    /// fills it up with zeros, warns, and ends as if all were well. So **each that ends with a zero
    /// is read once more by something else**, and compared; and all of them if `tar` has said
    /// something that is not known here. A file that was changed since is none of these, unless
    /// something was said.
    pub async fn differing(
        &self,
        is_home: bool,
        came: Vec<Member>,
        said: Said,
    ) -> Result<BTreeSet<String>, MoveError> {
        let is_unsure = |one: &Member| one.size > 0 && (said.is_odd || one.ends_with_zero);
        let came: Vec<Member> = came.into_iter().filter(is_unsure).collect();
        if came.is_empty() {
            return Ok(BTreeSet::new());
        }
        let sizes: Vec<String> = came.iter().map(|one| one.size.to_string()).collect();
        let both = came.iter().zip(&sizes);
        let both = both.flat_map(|(one, size)| [one.path.as_str(), size.as_str()]);
        let (input, mut arguments) = names(both);
        arguments.push(if is_home { "home" } else { "" }.to_string());
        let most = came.len() * 128;
        let read = move |from: &mut dyn Read| read_all(from, most);
        let run = self.run_for(TO_PACK, PROVE, &arguments, input, read);
        let answer = String::from_utf8(run.await?.0).map_err(|_| MoveError::Unexpected)?;
        let answer: Vec<&str> = answer.lines().collect();
        if answer.len() != came.len() {
            return Err(MoveError::Unexpected);
        }
        let mut found = BTreeSet::new();
        for (one, line) in came.into_iter().zip(answer) {
            let (sum, now) = line.split_once(' ').ok_or(MoveError::Unexpected)?;
            let is_as_it_was = now == format!("{}:{}", one.size, one.time);
            if sum != super::pack::hex(&one.sum) && (is_as_it_was || said.is_odd) {
                found.insert(one.path);
            }
        }
        Ok(found)
    }

    /// The same, and it is over after `longest`.
    pub async fn run_for<T: Send + 'static>(
        &self,
        longest: Duration,
        script: &str,
        arguments: &[String],
        input: Vec<u8>,
        read: impl FnOnce(&mut dyn Read) -> Result<T, MoveError> + Send + 'static,
    ) -> Result<(T, Said), MoveError> {
        let AttachedExec {
            exec_id,
            mut output,
            input: mut stdin,
        } = self
            .open(script, !input.is_empty(), longest, arguments)
            .await?;
        let over = tokio::time::sleep(longest);
        let (sender, receiver) = mpsc::channel::<Bytes>(16);
        let mut reader = tokio::task::spawn_blocking(move || {
            let mut unpacked = GzDecoder::new(Arriving {
                receiver,
                rest: Bytes::new(),
            });
            let found = read(&mut unpacked)?;
            // Only now the sum at the end has been compared.
            match io::copy(&mut unpacked.by_ref().take(1), &mut io::sink()) {
                Ok(0) => Ok(found),
                Ok(_) => Err(MoveError::Unexpected),
                Err(error) => Err(broken(error)),
            }
        });

        let write = async {
            // An error here shows in what comes back.
            let _ = stdin.write_all(&input).await;
            let _ = stdin.flush().await;
            stdin
        };
        let listen = async {
            let mut said = Watched::default();
            let silence = tokio::time::sleep(SILENCE);
            tokio::pin!(silence);
            loop {
                let chunk = tokio::select! {
                    chunk = output.next() => chunk,
                    // Only what is read counts: warnings can go on for ever.
                    _ = &mut silence => break,
                };
                match chunk {
                    Some(Ok(ExecChunk::StdOut(data))) => {
                        silence
                            .as_mut()
                            .reset(tokio::time::Instant::now() + SILENCE);
                        // The reader has seen enough, or gave up. Warnings may
                        // still come.
                        let _ = sender.send(data).await;
                    }
                    Some(Ok(ExecChunk::StdErr(data))) => said.look_at(&data),
                    Some(Ok(ExecChunk::Other(_))) => {}
                    Some(Err(_)) | None => break,
                }
            }
            drop(sender);
            said.end()
        };
        // At the same time: the script may print before it has read everything.
        // But one that no longer reads must not keep us from going on.
        tokio::pin!(write);
        tokio::pin!(listen);
        tokio::pin!(over);
        // Kept until the end: the script ends with it.
        let mut _stdin = None;
        let mut said = None;
        let found = loop {
            tokio::select! {
                written = &mut write, if _stdin.is_none() => _stdin = Some(written),
                heard = &mut listen, if said.is_none() => said = Some(heard),
                found = &mut reader => break found,
                // What is not read any more ends the reader too.
                _ = &mut over => return Err(MoveError::Interrupted),
            }
        };

        match found {
            Ok(Ok(found)) => {
                let said = match said {
                    Some(said) => said,
                    None => tokio::time::timeout(TO_END, listen)
                        .await
                        .map_err(|_| MoveError::Unexpected)?,
                };
                Ok((found, said))
            }
            Ok(Err(MoveError::Interrupted)) => Err(match self.exit_code(&exec_id).await {
                Some(NO_TOOLS | 126 | 127) => MoveError::Tools,
                _ if !self.is_running().await => MoveError::NotRunning,
                _ => MoveError::Interrupted,
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(MoveError::Unexpected),
        }
    }
}

/// Goes through the error output, however much of it there is.
#[derive(Default)]
struct Watched {
    said: Said,
    line: Vec<u8>,
}

impl Watched {
    fn look_at(&mut self, data: &[u8]) {
        for part in data.split_inclusive(|byte| *byte == b'\n') {
            match part.strip_suffix(b"\n") {
                Some(end) => {
                    self.line.extend_from_slice(end);
                    self.look_at_line();
                    self.line.clear();
                }
                None => self.line.extend_from_slice(part),
            }
            if self.line.len() > MOST_SAID {
                self.look_at_line();
                self.said.is_odd = true;
                // What we look for can be cut in the middle.
                let keep = SHRANK.len() - 1;
                self.line.drain(..self.line.len() - keep);
            }
        }
    }

    fn look_at_line(&mut self) {
        let line = &self.line;
        if line.windows(SHRANK.len()).any(|part| part == SHRANK) {
            self.said.shrank = true;
        } else if !line.is_empty() && !USUAL.iter().any(|end| line.ends_with(end)) {
            self.said.is_odd = true;
        }
    }

    fn end(mut self) -> Said {
        self.look_at_line();
        self.said
    }
}

/// An error while reading what comes from the container.
pub fn broken(error: io::Error) -> MoveError {
    match error.kind() {
        // Neither packed nor whole: often nothing came at all.
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe => MoveError::Interrupted,
        _ => MoveError::Unexpected,
    }
}

/// What has come so far, for somebody who reads and waits.
struct Arriving {
    receiver: mpsc::Receiver<Bytes>,
    rest: Bytes,
}

impl Read for Arriving {
    fn read(&mut self, mut buffer: &mut [u8]) -> io::Result<usize> {
        while self.rest.is_empty() {
            match self.receiver.blocking_recv() {
                Some(data) => self.rest = data,
                None => return Ok(0),
            }
        }
        let size = buffer.len().min(self.rest.len());
        buffer.write_all(&self.rest.split_to(size))?;
        Ok(size)
    }
}

/// All of it, if it is no more than `most`.
pub fn read_all(from: &mut dyn Read, most: usize) -> Result<Vec<u8>, MoveError> {
    let mut found = Vec::new();
    from.take(most as u64 + 1)
        .read_to_end(&mut found)
        .map_err(broken)?;
    if found.len() > most {
        return Err(MoveError::TooMuch);
    }
    Ok(found)
}

// ── files, as `tar` packs them ───────────────────────────────────────────────

/// Packs the files that it is told of. `$3` is the length of the names, each
/// with a NUL behind it. `tar` follows no links, gives a pipe no chance to keep
/// it waiting, reads as much of a growing file as its head has said, and goes
/// on if one is gone.
pub const PACK: &str = r#"
command -v tar >/dev/null && tar --version 2>/dev/null | grep -q GNU || exit 3
cd "$H/.claude" 2>/dev/null || exit 4
input "$3"
printf '%s\n' "$names" | tr '\n' '\0' | tar -c -f - --format=gnu --null --no-recursion --hard-dereference --ignore-failed-read -T - | gzip -1
"#;

/// The same for files of the project.
pub const PACK_PROJECT: &str = r#"
command -v tar >/dev/null && tar --version 2>/dev/null | grep -q GNU || exit 3
cd -P "$2" 2>/dev/null || exit 4
input "$3"
printf '%s\n' "$names" | tr '\n' '\0' | tar -c -f - --format=gnu --null --no-recursion --hard-dereference --ignore-failed-read -T - | gzip -1
"#;

/// Reads files on its own, each up to a size, and says the sum of that, and how large it is now
/// and when it was changed. The names and sizes come by turns. `$4` is `home`, or nothing. A file
/// that cannot be read has the sum of something shorter.
pub const PROVE: &str = r#"
command -v sha256sum >/dev/null && command -v stat >/dev/null || exit 3
if [ "$4" = home ]; then cd "$H/.claude"; else cd -P "$2"; fi 2>/dev/null || exit 4
input "$3"
printf '%s\n' "$names" | while IFS= read -r one && IFS= read -r size; do
  sum=- now=-
  if [ -f "$one" ]; then
    sum=$(head -c "$size" -- "$one" 2>/dev/null | sha256sum)
    now=$(stat -L -c '%s:%Y' -- "$one" 2>/dev/null)
  fi
  printf '%s %s\n' "${sum%% *}" "${now:--}"
done | gzip -1
"#;

/// One file that `tar` brings.
pub struct Head {
    pub path: String,
    pub size: u64,
    pub time: u64,
}

const BLOCK: usize = 512;
/// Linux takes no longer path, with its zero.
const MOST_LINK: u64 = 4097;

/// Goes through an archive. We read the heads ourselves: the `tar` crate
/// takes long names and extensions of any size into memory, and this comes
/// from somebody who may want to harm us. `each` is told of each ordinary
/// file, and reads as much of it as it likes. More than `most` members, which
/// is how many were asked for, are none of ours.
pub fn read_archive(
    from: &mut dyn Read,
    most: usize,
    mut each: impl FnMut(Head, &mut dyn Read) -> Result<(), MoveError>,
) -> Result<(), MoveError> {
    let mut long_name: Option<Vec<u8>> = None;
    let mut has_long_link = false;
    let mut members = 0;
    loop {
        let mut head = [0; BLOCK];
        from.read_exact(&mut head).map_err(broken)?;
        if head == [0; BLOCK] {
            // The end: a second one, and zeros until a full record.
            return finish(from);
        }
        let head = tar::Header::from_byte_slice(&head);
        check_sum(head)?;
        let size = head.entry_size().map_err(|_| MoveError::Unexpected)?;
        let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
        match head.as_bytes()[156] {
            b'L' => {
                if long_name.is_some() || size > 2 * super::rules::MOST_PATH as u64 {
                    return Err(MoveError::Unexpected);
                }
                let mut name = read_exactly(from, size)?;
                skip(from, padding)?;
                while name.last() == Some(&0) {
                    name.pop();
                }
                long_name = Some(name);
            }
            // Where a long link leads to.
            b'K' => {
                if has_long_link || size > MOST_LINK {
                    return Err(MoveError::Unexpected);
                }
                skip(from, size + padding)?;
                has_long_link = true;
            }
            kind => {
                let is_file = matches!(kind, b'0' | 0);
                members += 1;
                // Nothing else has a content.
                if members > most || (!is_file && size > 0) {
                    return Err(MoveError::Unexpected);
                }
                has_long_link = false;
                let name = long_name.take().unwrap_or_else(|| {
                    let name = &head.as_bytes()[..100];
                    name[..name.iter().position(|byte| *byte == 0).unwrap_or(100)].to_vec()
                });
                let mut content = from.take(size);
                // Something else took the place of a file since we looked.
                if is_file {
                    let path = String::from_utf8(name).map_err(|_| MoveError::Unexpected)?;
                    // Before 1970 it is a number without end.
                    let time = head
                        .mtime()
                        .ok()
                        .filter(|time| *time <= 1 << 40)
                        .unwrap_or(0);
                    each(Head { path, size, time }, &mut content)?;
                }
                let rest = content.limit();
                skip(from, rest + padding)?;
            }
        }
    }
}

/// A file as it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub path: String,
    pub size: u64,
    pub time: u64,
    sum: [u8; 32],
    /// The last byte is a zero, as in one that could not be read to its end.
    pub ends_with_zero: bool,
}

/// Remembers what goes through it.
struct Summed<'a> {
    from: &'a mut dyn Read,
    sum: Sha256,
    last: Option<u8>,
}

impl Read for Summed<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let size = self.from.read(buffer)?;
        self.sum.update(&buffer[..size]);
        self.last = buffer[..size].last().copied().or(self.last);
        Ok(size)
    }
}

/// [`read_archive`], and what is needed for [`Inside::differing`]. Of each file all is read.
pub fn read_files(
    from: &mut dyn Read,
    most: usize,
    mut each: impl FnMut(Head, &mut dyn Read) -> Result<(), MoveError>,
) -> Result<Vec<Member>, MoveError> {
    let mut found = Vec::new();
    read_archive(from, most, |head, content| {
        let (path, size, time) = (head.path.clone(), head.size, head.time);
        let mut content = Summed {
            from: content,
            sum: Sha256::new(),
            last: None,
        };
        each(head, &mut content)?;
        io::copy(&mut content, &mut io::sink()).map_err(broken)?;
        found.push(Member {
            path,
            size,
            time,
            sum: content.sum.finalize().into(),
            ends_with_zero: content.last == Some(0),
        });
        Ok(())
    })?;
    Ok(found)
}

fn check_sum(head: &tar::Header) -> Result<(), MoveError> {
    let bytes = head.as_bytes();
    let sum: u32 = bytes[..148]
        .iter()
        .chain(&bytes[156..])
        .map(|byte| u32::from(*byte))
        .sum::<u32>()
        + 8 * 32;
    if head.cksum().ok() == Some(sum) {
        Ok(())
    } else {
        Err(MoveError::Unexpected)
    }
}

fn finish(from: &mut dyn Read) -> Result<(), MoveError> {
    let mut padding = 0;
    let mut data = [0; 4096];
    loop {
        let size = from.read(&mut data).map_err(broken)?;
        if size == 0 {
            return if padding >= BLOCK {
                Ok(())
            } else {
                Err(MoveError::Interrupted)
            };
        }
        padding += size;
        if padding > 1 << 20 || data[..size].iter().any(|byte| *byte != 0) {
            return Err(MoveError::Unexpected);
        }
    }
}

fn read_exactly(from: &mut dyn Read, size: u64) -> Result<Vec<u8>, MoveError> {
    let mut found = vec![0; size as usize];
    from.read_exact(&mut found).map_err(broken)?;
    Ok(found)
}

fn skip(from: &mut dyn Read, size: u64) -> Result<(), MoveError> {
    let skipped = io::copy(&mut from.take(size), &mut io::sink()).map_err(broken)?;
    if skipped == size {
        Ok(())
    } else {
        Err(MoveError::Interrupted)
    }
}

/// The names for [`PACK`], and its arguments.
pub fn names<'a>(paths: impl IntoIterator<Item = &'a str>) -> (Vec<u8>, Vec<String>) {
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let length = input.len().to_string();
    (input, vec![length])
}
