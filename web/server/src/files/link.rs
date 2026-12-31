//! A link to one file in one state, for a browser's own download. It is sealed: only the
//! service can read it or make one. So the service keeps nothing, and whoever comes by the
//! address learns no path from it, and gets nothing without the session of the same person.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::program::State;
use super::{Problem, RawPath};
use crate::crypto::Sealer;
use crate::systems::SystemId;

/// How long it can be used, also to go on after a cut.
const LASTS: TimeDelta = TimeDelta::hours(24);

pub struct Link {
    pub file: RawPath,
    pub state: State,
    pub until: DateTime<Utc>,
}

fn context(user: Uuid, system: SystemId) -> String {
    format!("download:{user}:{}", system.0)
}

/// Another one than for a file: so one is never taken for the other.
fn folder_context(user: Uuid, system: SystemId) -> String {
    format!("download-folder:{user}:{}", system.0)
}

impl Link {
    /// For a file that fits: see [`super::look`].
    pub fn new(file: RawPath, state: State, now: DateTime<Utc>) -> Link {
        let until = now + LASTS;
        Link { file, state, until }
    }

    /// As it stands in an address.
    pub fn seal(&self, sealer: &Sealer, user: Uuid, system: SystemId) -> String {
        let plain = [
            &self.until.timestamp().to_be_bytes()[..],
            &self.state.size.to_be_bytes(),
            &[self.state.version.len() as u8],
            self.state.version.as_bytes(),
            self.file.bytes(),
        ];
        URL_SAFE_NO_PAD.encode(sealer.seal(&context(user, system), &plain.concat()))
    }

    /// Of somebody else, for another system, altered or too old: all the same.
    pub fn open(
        text: &str,
        sealer: &Sealer,
        user: Uuid,
        system: SystemId,
        now: DateTime<Utc>,
    ) -> Result<Link, Problem> {
        let sealed = URL_SAFE_NO_PAD.decode(text).ok();
        let plain = sealed.and_then(|sealed| sealer.open(&context(user, system), &sealed).ok());
        let link = plain.and_then(|plain| Link::read(&plain));
        link.filter(|link| now < link.until)
            .ok_or(Problem::LinkOver)
    }

    fn read(plain: &[u8]) -> Option<Link> {
        let (until, rest) = plain.split_first_chunk()?;
        let (size, rest) = rest.split_first_chunk()?;
        let (&length, rest) = rest.split_first()?;
        let (version, file) = rest.split_at_checked(length.into())?;
        let state = State {
            version: String::from_utf8(version.into()).ok()?,
            size: u64::from_be_bytes(*size),
        };
        Some(Link {
            file: RawPath::checked(file.into()).ok()?,
            state: state.checked()?,
            until: DateTime::from_timestamp(i64::from_be_bytes(*until), 0)?,
        })
    }

    /// Another one once the file has changed.
    pub fn etag(&self) -> String {
        let of = format!("{}:{}", self.state.version, self.state.size);
        let mut sum = Sha256::new();
        sum.update(of.as_bytes());
        sum.update(self.file.bytes());
        format!("\"{}\"", URL_SAFE_NO_PAD.encode(&sum.finalize()[..18]))
    }
}

/// The same for a folder as a zip file, with whether files that often hold a key stay out of it.
pub struct FolderLink {
    pub folder: RawPath,
    pub leaves: bool,
    until: DateTime<Utc>,
}

impl FolderLink {
    /// For one that fits: see [`super::weigh`].
    pub fn new(folder: RawPath, leaves: bool, now: DateTime<Utc>) -> FolderLink {
        let until = now + LASTS;
        FolderLink {
            folder,
            leaves,
            until,
        }
    }

    pub fn seal(&self, sealer: &Sealer, user: Uuid, system: SystemId) -> String {
        let until = self.until.timestamp().to_be_bytes();
        let plain = [&until[..], &[self.leaves.into()], self.folder.bytes()].concat();
        URL_SAFE_NO_PAD.encode(sealer.seal(&folder_context(user, system), &plain))
    }

    pub fn open(
        text: &str,
        sealer: &Sealer,
        user: Uuid,
        system: SystemId,
        now: DateTime<Utc>,
    ) -> Result<FolderLink, Problem> {
        let sealed = URL_SAFE_NO_PAD.decode(text).ok();
        let context = folder_context(user, system);
        let plain = sealed.and_then(|sealed| sealer.open(&context, &sealed).ok());
        let link = plain.and_then(|plain| FolderLink::read(&plain));
        link.filter(|link| now < link.until)
            .ok_or(Problem::LinkOver)
    }

    fn read(plain: &[u8]) -> Option<FolderLink> {
        let (until, rest) = plain.split_first_chunk()?;
        let (leaves, folder) = rest.split_first()?;
        Some(FolderLink {
            folder: RawPath::checked(folder.into()).ok()?,
            leaves: *leaves != 0,
            until: DateTime::from_timestamp(i64::from_be_bytes(*until), 0)?,
        })
    }

    pub fn to_save_as(&self) -> String {
        format!("{}.zip", self.folder.to_save_as())
    }
}

/// What a request wants of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    All,
    /// From one byte up to another, which is not among them.
    Some(u64, u64),
    /// Nothing that is there.
    Beyond,
}

impl Part {
    /// By the headers `Range` and `If-Range`. What is not understood counts as if it were
    /// not there, as HTTP says. So do several parts at once, which no browser asks for to
    /// save a file.
    pub fn read(range: Option<&str>, if_range: Option<&str>, etag: &str, size: u64) -> Part {
        if if_range.is_some_and(|only| only != etag) {
            return Part::All;
        }
        range
            .and_then(|range| Part::of(range, size))
            .unwrap_or(Part::All)
    }

    fn of(range: &str, size: u64) -> Option<Part> {
        let (unit, part) = range.split_once('=')?;
        let (first, last) = part.trim().split_once('-')?;
        let number = |text: &str| {
            let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
            // One that is too large for this is beyond every file.
            is_number.then(|| text.parse().unwrap_or(u64::MAX))
        };
        if !unit.eq_ignore_ascii_case("bytes") {
            return None;
        }
        let (from, to) = match (number(first), number(last)) {
            (Some(from), None) if last.is_empty() => (from, size),
            (Some(from), Some(last)) if from <= last => (from, size.min(last.saturating_add(1))),
            // The last so many.
            (None, Some(count)) if first.is_empty() => (size.saturating_sub(count), size),
            _ => return None,
        };
        Some(match from < to {
            true => Part::Some(from, to),
            false => Part::Beyond,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealer() -> Sealer {
        Sealer::new(&[7; 32])
    }

    fn link(now: DateTime<Utc>) -> Link {
        let state = State {
            version: "1f-2a".into(),
            size: 5 << 40,
        };
        Link::new(RawPath::parse("/a/%FFb").ok().unwrap(), state, now)
    }

    #[test]
    fn a_link_is_good_for_a_day_and_says_what_it_was_made_of() {
        let (user, system) = (Uuid::new_v4(), SystemId(Uuid::new_v4()));
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let made = link(now);
        let text = made.seal(&sealer(), user, system);
        assert!(text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)));
        let open = |after| Link::open(&text, &sealer(), user, system, now + after);
        let found = open(TimeDelta::hours(24) - TimeDelta::seconds(1))
            .ok()
            .unwrap();
        assert_eq!(
            (found.file.bytes(), &found.state),
            (made.file.bytes(), &made.state)
        );
        assert_eq!((found.until, found.etag()), (made.until, made.etag()));
        assert!(matches!(open(TimeDelta::hours(24)), Err(Problem::LinkOver)));
        for (user, system) in [(Uuid::new_v4(), system), (user, SystemId(Uuid::new_v4()))] {
            assert!(Link::open(&text, &sealer(), user, system, now).is_err());
        }
    }

    #[test]
    fn the_tag_is_another_one_for_each_file_and_state() {
        let now = Utc::now();
        let mut tags = vec![link(now).etag()];
        let mut other = link(now);
        other.state.size += 1;
        tags.push(other.etag());
        let mut other = link(now);
        other.state.version = "1f-2b".into();
        tags.push(other.etag());
        let mut other = link(now);
        other.file = RawPath::parse("/a/b").ok().unwrap();
        tags.push(other.etag());
        tags.sort();
        tags.dedup();
        assert_eq!(tags.len(), 4);
        assert!(tags
            .iter()
            .all(|tag| tag.starts_with('"') && tag.ends_with('"')));
    }

    #[test]
    fn the_longest_path_makes_an_address_that_proxies_take() {
        let state = State {
            version: "f".repeat(super::super::program::MOST_VERSION),
            size: 1,
        };
        let path = format!("/{}", "x".repeat(super::super::names::MOST_IN_LINK - 1));
        let link = Link::new(RawPath::parse(&path).ok().unwrap(), state, Utc::now());
        assert!(link.file.fits_link());
        let text = link.seal(&sealer(), Uuid::nil(), SystemId(Uuid::nil()));
        assert!(text.len() < 1600, "{}", text.len());
        assert!(!RawPath::parse(&format!("{path}x"))
            .ok()
            .unwrap()
            .fits_link());
    }
}
