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

use std::io::{self, Read, Write};
use std::time::Duration;

use bytes::Bytes;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use super::error::MoveError;
use crate::host::{AttachedExec, ContainerTarget, ExecChunk, ExecSpec};

/// Nothing at all for so long means that nobody is there any more. Reading
/// through all conversations of a large home has to fit in: `gzip` keeps back
/// the little that is found until it has enough. A container that stops, and a
/// line that breaks, are noticed at once.
const SILENCE: Duration = Duration::from_secs(900);
/// In the container, in case nobody is there to end it.
const LONGEST: &str = "21600";
/// How much of the error output is looked at.
const MOST_ERRORS: usize = 64 << 10;

/// Exit code of our scripts: a tool is missing.
const NO_TOOLS: i64 = 3;

/// Every script begins with this. `$1` is the home folder.
const BEGIN: &str = r#"
command -v gzip >/dev/null && command -v head >/dev/null || exit 3
H=$1
"#;

/// The running container of a project.
#[derive(Clone)]
pub enum Inside {
    Container(ContainerTarget),
    /// The same scripts on this computer, for tests.
    #[cfg(test)]
    Here {
        home: std::path::PathBuf,
        workspace: std::path::PathBuf,
    },
}

/// What a script wrote to its error output, reduced to what we ask of it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Said {
    /// `tar` filled up a file that became shorter while it was read.
    pub shrank: bool,
}

impl Inside {
    /// Without the environment of the container, which has keys and could
    /// change what the tools do (`TAR_OPTIONS`).
    fn command(script: &str, home: &str, workspace: &str, arguments: &[String]) -> Vec<String> {
        let mut command: Vec<String> = [
            "env",
            "-i",
            "PATH=/usr/local/bin:/usr/bin:/bin",
            "LC_ALL=C",
            &format!("HOME={home}"),
            "timeout",
            "-k",
            "5",
            LONGEST,
            "sh",
            "-c",
            &format!("{BEGIN}{script}"),
            "sh",
            home,
            workspace,
        ]
        .map(String::from)
        .to_vec();
        command.extend_from_slice(arguments);
        command
    }

    async fn open(&self, script: &str, arguments: &[String]) -> Result<AttachedExec, MoveError> {
        match self {
            Inside::Container(target) => {
                let command = Self::command(script, "/home/claude", "/workspace", arguments);
                // The reason can name the container, but nothing from inside it.
                target
                    .attach(ExecSpec::new(command).working_dir(Some("/")))
                    .await
                    .map_err(|error| {
                        log::warn!("Copy to Triple-C Web: could not start reading: {}", error);
                        MoveError::Interrupted
                    })
            }
            #[cfg(test)]
            Inside::Here { home, workspace } => {
                let command = Self::command(
                    script,
                    home.to_str().unwrap(),
                    workspace.to_str().unwrap(),
                    arguments,
                );
                super::tests::open_here(command)
            }
        }
    }

    pub async fn is_running(&self) -> bool {
        match self {
            Inside::Container(target) => target.is_running().await.unwrap_or(false),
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
        let AttachedExec {
            exec_id,
            mut output,
            input: mut stdin,
        } = self.open(script, arguments).await?;
        let (sender, receiver) = mpsc::channel::<Bytes>(16);
        let reader = tokio::task::spawn_blocking(move || {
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
            let mut errors = Vec::new();
            loop {
                match tokio::time::timeout(SILENCE, output.next()).await {
                    Ok(Some(Ok(ExecChunk::StdOut(data)))) => {
                        // The reader has seen enough, or gave up.
                        if sender.send(data).await.is_err() {
                            break;
                        }
                    }
                    Ok(Some(Ok(ExecChunk::StdErr(data)))) => {
                        let room = MOST_ERRORS - errors.len();
                        errors.extend_from_slice(&data[..data.len().min(room)]);
                    }
                    Ok(Some(Ok(ExecChunk::Other(_)))) => {}
                    Ok(Some(Err(_)) | None) | Err(_) => break,
                }
            }
            drop(sender);
            errors
        };
        // At the same time: the script may print before it has read everything.
        // But one that no longer reads must not keep us from going on.
        tokio::pin!(write);
        tokio::pin!(listen);
        let mut _stdin = None;
        let errors = loop {
            tokio::select! {
                written = &mut write, if _stdin.is_none() => _stdin = Some(written),
                errors = &mut listen => break errors,
            }
        };

        match reader.await {
            Ok(Ok(found)) => {
                let shrank = errors
                    .windows(b": File shrank by ".len())
                    .any(|part| part == b": File shrank by ");
                Ok((found, Said { shrank }))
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
head -c "$3" | tar -c -f - --format=gnu --null --no-recursion --hard-dereference --ignore-failed-read -T - | gzip -1
"#;

/// One file that `tar` brings.
pub struct Head {
    pub path: String,
    pub size: u64,
    pub time: u64,
}

const BLOCK: usize = 512;

/// Goes through an archive. We read the heads ourselves: the `tar` crate
/// takes long names and extensions of any size into memory, and this comes
/// from somebody who may want to harm us. `each` is told of each ordinary
/// file, and reads as much of it as it likes.
pub fn read_archive(
    from: &mut dyn Read,
    mut each: impl FnMut(Head, &mut dyn Read) -> Result<(), MoveError>,
) -> Result<(), MoveError> {
    let mut long_name: Option<Vec<u8>> = None;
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
            kind => {
                let name = long_name.take().unwrap_or_else(|| {
                    let name = &head.as_bytes()[..100];
                    name[..name.iter().position(|byte| *byte == 0).unwrap_or(100)].to_vec()
                });
                let mut content = from.take(size);
                // Something else took the place of a file since we looked.
                if matches!(kind, b'0' | 0) {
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
