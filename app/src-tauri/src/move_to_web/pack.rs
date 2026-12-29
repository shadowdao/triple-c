//! One bundle, as `docs/superpowers/specs/2026-12-28-web-move-format.md` has
//! it: a list, and files whose names are only numbers.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use flate2::write::GzEncoder;
use flate2::Compression;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::error::MoveError;
use super::rules::{FORMAT, MOST_LIST};

const BLOCK: u64 = 512;

/// A file that lies in the raw file, from `start` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub start: u64,
    pub size: u64,
    pub time: u64,
    pub run: bool,
    pub sha256: String,
}

#[derive(Serialize)]
struct First<'a> {
    format: u32,
    r#move: &'a str,
    bundle: u32,
    files: usize,
    bytes: u64,
}

#[derive(Serialize)]
struct Line<'a> {
    path: &'a str,
    size: u64,
    time: u64,
    run: bool,
    sha256: &'a str,
}

/// Size and SHA-256 of what was written. The same entries always give the
/// same bytes: no time, no name of this computer is in it.
pub fn write(
    into: File,
    move_id: &str,
    number: u32,
    entries: &[Entry],
    raw: &File,
) -> Result<(u64, String), MoveError> {
    let mut list = Vec::new();
    let first = First {
        format: FORMAT,
        r#move: move_id,
        bundle: number,
        files: entries.len(),
        bytes: entries.iter().map(|entry| entry.size).sum(),
    };
    line(&mut list, &first)?;
    for Entry {
        path,
        size,
        time,
        run,
        sha256,
        ..
    } in entries
    {
        line(
            &mut list,
            &Line {
                path,
                size: *size,
                time: *time,
                run: *run,
                sha256,
            },
        )?;
    }
    if list.len() > MOST_LIST {
        return Err(MoveError::TooMuch);
    }

    let summed = Summed {
        into: BufWriter::new(into),
        size: 0,
        sum: Sha256::new(),
    };
    let mut packed = GzEncoder::new(summed, Compression::default());
    member(&mut packed, "list", list.len() as u64, &mut &list[..])?;
    let mut raw = BufReader::new(raw);
    for (name, entry) in entries.iter().enumerate() {
        raw.seek(SeekFrom::Start(entry.start))?;
        member(&mut packed, &name.to_string(), entry.size, &mut raw)?;
    }
    packed.write_all(&[0; 2 * BLOCK as usize])?;
    let Summed {
        mut into,
        size,
        sum,
    } = packed.finish()?;
    into.flush()?;
    into.get_ref().sync_all()?;
    Ok((size, hex(&sum.finalize())))
}

fn line(list: &mut Vec<u8>, value: &impl Serialize) -> Result<(), MoveError> {
    serde_json::to_writer(&mut *list, value).map_err(|_| MoveError::Unexpected)?;
    list.push(b'\n');
    Ok(())
}

fn member(
    into: &mut impl Write,
    name: &str,
    size: u64,
    from: &mut impl Read,
) -> Result<(), MoveError> {
    into.write_all(&head(name, size))?;
    if io::copy(&mut from.take(size), into)? != size {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    into.write_all(&[0; BLOCK as usize][..((BLOCK - size % BLOCK) % BLOCK) as usize])?;
    Ok(())
}

/// An ordinary file of plain `ustar`. The system takes nothing else.
fn head(name: &str, size: u64) -> [u8; BLOCK as usize] {
    let mut head = [0; BLOCK as usize];
    let mut put =
        |at: usize, text: &str| head[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(0, name);
    put(100, "0000600");
    put(108, "0001750");
    put(116, "0001750");
    put(124, &format!("{size:011o}"));
    put(136, "00000000000");
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\u{0}00");
    let sum: u32 = head.iter().map(|byte| u32::from(*byte)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    head
}

/// Counts and sums up what goes through it.
struct Summed<W> {
    into: W,
    size: u64,
    sum: Sha256,
}

impl<W: Write> Write for Summed<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let size = self.into.write(data)?;
        self.sum.update(&data[..size]);
        self.size += size as u64;
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.into.flush()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Size and SHA-256 of a file.
pub fn sum_of(file: &mut File) -> io::Result<(u64, String)> {
    let mut summed = Summed {
        into: io::sink(),
        size: 0,
        sum: Sha256::new(),
    };
    io::copy(file, &mut summed)?;
    Ok((summed.size, hex(&summed.sum.finalize())))
}
