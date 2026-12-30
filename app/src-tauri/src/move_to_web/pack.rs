//! One bundle, as `docs/superpowers/specs/2026-12-28-web-move-format.md` has
//! it: a list, and files whose names are only numbers. With files of the project
//! it is one of format 2 (`2026-12-29-web-move-format-2.md`), whose list says more.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use flate2::write::GzEncoder;
use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::error::MoveError;
use super::rules::{FORMAT, FORMAT_OF_FILES, MOST_LIST};

const BLOCK: u64 = 512;

/// A file that lies in the raw file, from `start` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub start: u64,
    pub size: u64,
    pub time: u64,
    pub run: bool,
    /// Only its owner may read it. Format 1 does not say so.
    pub private: bool,
    pub sha256: String,
}

#[derive(Serialize)]
struct First<'a> {
    format: u32,
    r#move: &'a str,
    bundle: u32,
    files: usize,
    bytes: u64,
    /// How many lines follow those of the files. Only in format 2.
    #[serde(skip_serializing_if = "Option::is_none")]
    more: Option<usize>,
}

#[derive(Serialize)]
struct Line<'a> {
    path: &'a str,
    size: u64,
    time: u64,
    run: bool,
    sha256: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    private: Option<bool>,
}

/// Size and SHA-256 of what was written. The same entries always give the
/// same bytes: no time, no name of this computer is in it. `more` are the lines
/// behind those of the files, and with them, also with none, it is of format 2.
pub fn write(
    into: File,
    move_id: &str,
    number: u32,
    entries: &[Entry],
    more: Option<&[Value]>,
    raw: &File,
) -> Result<(u64, String), MoveError> {
    let mut list = Vec::new();
    let first = First {
        format: match more {
            Some(_) => FORMAT_OF_FILES,
            None => FORMAT,
        },
        r#move: move_id,
        bundle: number,
        files: entries.len(),
        bytes: entries.iter().map(|entry| entry.size).sum(),
        more: more.map(|lines| lines.len()),
    };
    line(&mut list, &first)?;
    for Entry {
        path,
        size,
        time,
        run,
        private,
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
                private: more.map(|_| *private),
            },
        )?;
    }
    for one in more.unwrap_or_default() {
        line(&mut list, one)?;
    }
    if list.len() > MOST_LIST {
        return Err(MoveError::TooMuch);
    }

    let summed = Summed {
        into: BufWriter::new(into),
        size: 0,
        sum: Sha256::new(),
    };
    let done = match more {
        None => {
            let mut packed = GzEncoder::new(summed, Compression::default());
            fill(&mut packed, &list, entries, raw, |_, _| Ok(()))?;
            packed.finish()?
        }
        Some(_) => {
            let mut packed = Gzip::new(summed)?;
            fill(&mut packed, &list, entries, raw, |packed, entry| {
                packed.stores(entry.is_some_and(is_packed))
            })?;
            packed.finish()?
        }
    };
    let Summed {
        mut into,
        size,
        sum,
    } = done;
    into.flush()?;
    into.get_ref().sync_all()?;
    Ok((size, hex(&sum.finalize())))
}

/// The archive. `before` is told of each file whose content comes next, and that it is over.
fn fill<W: Write>(
    into: &mut W,
    list: &[u8],
    entries: &[Entry],
    raw: &File,
    before: impl Fn(&mut W, Option<&Entry>) -> io::Result<()>,
) -> Result<(), MoveError> {
    let mut start = |into: &mut W| before(into, None);
    member(into, "list", list.len() as u64, &mut &list[..], &mut start)?;
    let mut raw = BufReader::new(raw);
    for (name, entry) in entries.iter().enumerate() {
        raw.seek(SeekFrom::Start(entry.start))?;
        let mut start = |into: &mut W| before(into, Some(entry));
        member(into, &name.to_string(), entry.size, &mut raw, &mut start)?;
        before(into, None)?;
    }
    into.write_all(&[0; 2 * BLOCK as usize])?;
    Ok(())
}

/// Below that, to say how long it is costs more than to pack it.
const LEAST_STORED: u64 = 64 << 10;

/// Whether to pack it once more would only take time: the objects of git, and what
/// is called like something packed.
fn is_packed(entry: &Entry) -> bool {
    const ENDS: &[&str] = &[
        "7z", "br", "bz2", "gif", "gz", "jar", "jpeg", "jpg", "mp3", "mp4", "pack", "pdf", "png",
        "tgz", "webm", "webp", "whl", "woff2", "xz", "zip", "zst",
    ];
    let end = entry.path.rsplit_once('.').map_or("", |(_, end)| end);
    let is_object = entry
        .path
        .split_once("/.git/")
        .is_some_and(|(_, rest)| rest.contains("objects/"));
    entry.size >= LEAST_STORED
        && (is_object || ENDS.iter().any(|one| end.eq_ignore_ascii_case(one)))
}

fn line(list: &mut Vec<u8>, value: &impl Serialize) -> Result<(), MoveError> {
    serde_json::to_writer(&mut *list, value).map_err(|_| MoveError::Unexpected)?;
    list.push(b'\n');
    Ok(())
}

fn member<W: Write>(
    into: &mut W,
    name: &str,
    size: u64,
    from: &mut impl Read,
    before: &mut impl FnMut(&mut W) -> io::Result<()>,
) -> Result<(), MoveError> {
    into.write_all(&head(name, size))?;
    before(into)?;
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

/// A `.gz` in which some parts are not made smaller. It is still one member, as the
/// program in the system takes no other.
struct Gzip<W: Write> {
    into: W,
    deflate: Compress,
    /// It has taken something since it began anew.
    is_begun: bool,
    /// What comes now goes as it is.
    is_stored: bool,
    crc: Crc,
    buffer: Vec<u8>,
}

/// The most that one part can have that goes as it is.
const MOST_STORED: usize = u16::MAX as usize;

impl<W: Write> Gzip<W> {
    fn new(mut into: W) -> io::Result<Self> {
        // No name, no time, and nothing of this computer.
        into.write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff])?;
        Ok(Gzip {
            into,
            deflate: Compress::new(Compression::default(), false),
            is_begun: false,
            is_stored: false,
            crc: Crc::new(),
            buffer: Vec::with_capacity(64 << 10),
        })
    }

    fn stores(&mut self, is_stored: bool) -> io::Result<()> {
        if is_stored && self.is_begun {
            // Up to a whole byte. After that it must not point back to what was before: in
            // between is something that it does not know of.
            self.deflate(&[], FlushCompress::Sync)?;
            self.deflate.reset();
            self.is_begun = false;
        }
        self.is_stored = is_stored;
        Ok(())
    }

    fn deflate(&mut self, mut data: &[u8], flush: FlushCompress) -> io::Result<()> {
        loop {
            self.buffer.clear();
            let before = self.deflate.total_in();
            let status = self.deflate.compress_vec(data, &mut self.buffer, flush);
            let status = status.map_err(io::Error::other)?;
            data = &data[(self.deflate.total_in() - before) as usize..];
            self.into.write_all(&self.buffer)?;
            let is_over = match flush {
                FlushCompress::Finish => status == Status::StreamEnd,
                // There may be more as long as it fills the whole buffer.
                _ => data.is_empty() && self.buffer.len() < self.buffer.capacity(),
            };
            if is_over {
                return Ok(());
            }
        }
    }

    fn finish(mut self) -> io::Result<W> {
        self.deflate(&[], FlushCompress::Finish)?;
        self.into.write_all(&self.crc.sum().to_le_bytes())?;
        self.into.write_all(&self.crc.amount().to_le_bytes())?;
        Ok(self.into)
    }
}

impl<W: Write> Write for Gzip<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.is_stored {
            for part in data.chunks(MOST_STORED) {
                let size = part.len() as u16;
                let [low, high] = size.to_le_bytes();
                self.into.write_all(&[0, low, high, !low, !high])?;
                self.into.write_all(part)?;
            }
        } else {
            self.is_begun = true;
            self.deflate(data, FlushCompress::None)?;
        }
        self.crc.update(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.into.flush()
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every byte that could be packed twice, and what lies between.
    #[test]
    fn a_bundle_with_parts_that_are_not_packed_is_one_whole_gzip() {
        let noise: Vec<u8> = (0..12_000u32)
            .flat_map(|number| Sha256::digest(number.to_le_bytes()))
            .collect();
        let text = b"beans and peas\n".repeat(20_000);
        let mut raw = tempfile::tempfile().unwrap();
        let mut entries = Vec::new();
        let mut start = 0;
        for (path, data) in [
            ("workspace/shop/a.txt", &text[..]),
            ("workspace/shop/.git/objects/pack/pack-1.pack", &noise[..]),
            ("workspace/shop/b.PNG", &noise[..65_536]),
            ("workspace/shop/empty.zip", &[]),
            ("workspace/shop/c.txt", &text[..100]),
            ("workspace/shop/small.zip", &noise[..100]),
        ] {
            raw.write_all(data).unwrap();
            entries.push(Entry {
                path: path.to_string(),
                start,
                size: data.len() as u64,
                time: 7,
                run: false,
                private: false,
                sha256: hex(&Sha256::digest(data)),
            });
            start += data.len() as u64;
        }
        let into = tempfile::NamedTempFile::new().unwrap();
        let move_id = "00000000-0000-4000-8000-000000000001";
        let more = [serde_json::json!({"gone": "shop/d"})];
        let file = into.reopen().unwrap();
        let (size, sha256) = write(file, move_id, 1, &entries, Some(&more), &raw).unwrap();
        assert_eq!(sum_of(&mut into.reopen().unwrap()).unwrap(), (size, sha256));
        // The noise as it is, and the text much smaller.
        assert!(
            (noise.len() + 65_536..noise.len() + 80_000).contains(&(size as usize)),
            "{size}"
        );

        let mut packed = BufReader::new(into.reopen().unwrap());
        let mut data = Vec::new();
        flate2::bufread::GzDecoder::new(&mut packed)
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(packed.read(&mut [0]).unwrap(), 0, "something is behind it");
        let mut archive = tar::Archive::new(&data[..]);
        let mut found: Vec<Vec<u8>> = Vec::new();
        for file in archive.entries().unwrap() {
            let mut data = Vec::new();
            file.unwrap().read_to_end(&mut data).unwrap();
            found.push(data);
        }
        let list = String::from_utf8(found.remove(0)).unwrap();
        let lines: Vec<Value> = list
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            (&lines[0]["format"], &lines[0]["more"]),
            (&2.into(), &1.into())
        );
        assert_eq!(lines[1]["private"], false);
        assert_eq!(lines.last().unwrap(), &more[0]);
        assert_eq!(found.len(), entries.len());
        for (data, entry) in found.iter().zip(&entries) {
            assert_eq!(hex(&Sha256::digest(data)), entry.sha256, "{}", entry.path);
        }
    }
}
