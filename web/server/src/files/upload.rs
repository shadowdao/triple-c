//! Uploads. Each piece of one is a request by itself, and all that is known of an upload is
//! in the system: how much of it has come, and the sum of that. So nothing is lost when the
//! service starts anew, and an upload goes on after whatever cut it off.

use std::time::Duration;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use uuid::Uuid;

use super::names::{from_hex, to_hex, NewName, RawPath};
use super::program::{Kind, MOST_VERSION};
use super::Problem;
use crate::error::ApiError;
use crate::memory::{NoPlace, Places, Taken};

/// The largest file that can be uploaded.
pub const MOST_UPLOAD: u64 = 4 << 30;
/// The most of it in one piece: with what is before it, less than the 1 MiB that nginx lets pass
/// by itself.
pub const MOST_PIECE: usize = 992 << 10;
/// Pieces are cut at multiples of this. It is also what the sum goes on by.
pub const BLOCK: u64 = 32 << 10;

/// How many pieces can be on their way to systems at once, and of one person.
pub const MOST_UPLOADS: usize = 6;
const MOST_UPLOADS_PER_USER: usize = 1;
/// So long a piece waits for its place. The one before it may have it, if the browser went away
/// before that came to its end. Of those that a browser waits for, a person has only one: there
/// is no room for more bodies.
const TURN: Duration = Duration::from_secs(10);

/// The room for pieces on their way.
pub struct Uploads(Places);

impl Default for Uploads {
    fn default() -> Uploads {
        Uploads(Places::new(MOST_UPLOADS, MOST_UPLOADS_PER_USER))
    }
}

impl Uploads {
    /// Until this is dropped.
    pub async fn place(&self, user: Uuid) -> Result<Taken, Problem> {
        let places = self.0.of(user);
        let place = places.wait_until(Instant::now() + TURN).await;
        place.map_err(|why| match why {
            NoPlace::OfUser => Problem::OtherUpload,
            NoPlace::AtAll => Problem::AllRunning,
        })
    }
}

/// A SHA-256: of nothing it is all zeros, and of more that of the sum before it and the next
/// [`BLOCK`] bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sum([u8; 32]);

impl Sum {
    pub fn parse(text: &str) -> Result<Sum, ApiError> {
        let is_plain = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        let bytes = Some(text).filter(|text| text.bytes().all(is_plain));
        let bytes = bytes.and_then(from_hex).and_then(|sum| sum.try_into().ok());
        let message = "a sum has 64 small hexadecimal digits";
        bytes
            .map(Sum)
            .ok_or_else(|| ApiError::Invalid(message.into()))
    }

    pub(super) fn hex(self) -> String {
        to_hex(&self.0)
    }
}

/// A file on its way into a folder. Without Debug: names tell what somebody works on.
pub struct Upload {
    pub(super) folder: RawPath,
    pub(super) name: NewName,
    pub(super) size: u64,
    /// Which file of somebody's computer it is, as far as a page can tell.
    pub(super) key: Sum,
}

impl Upload {
    /// `source` and `changed` are the name of the file where it comes from, and its time.
    pub fn new(
        (folder, name): (RawPath, NewName),
        (source, size, changed): (&str, u64, i64),
    ) -> Result<Upload, ApiError> {
        if size > MOST_UPLOAD {
            return Err(ApiError::File(Problem::UploadTooLarge));
        }
        let mut sum = Sha256::new();
        sum.update(changed.to_be_bytes());
        sum.update(source.as_bytes());
        Ok(Upload {
            folder,
            name,
            size,
            key: Sum(sum.finalize().into()),
        })
    }
}

pub struct Piece {
    pub(super) start: u64,
    pub(super) before: Sum,
    pub(super) after: Sum,
    /// Of the file that this one takes the place of.
    pub(super) version: Option<String>,
    pub(super) data: Bytes,
}

impl Piece {
    pub fn new(
        of: &Upload,
        start: u64,
        [before, after]: [Sum; 2],
        version: Option<String>,
        data: Bytes,
    ) -> Result<Piece, ApiError> {
        let invalid = |message: &str| Err(ApiError::Invalid(message.into()));
        let length = data.len() as u64;
        let is_last = start.checked_add(length).map(|end| end.cmp(&of.size));
        let is_last = match is_last {
            Some(order) if order.is_le() => order.is_eq(),
            _ => return invalid("the file is not so large"),
        };
        if data.len() > MOST_PIECE {
            return Err(ApiError::TooLarge);
        }
        let is_whole = length > 0 && length.is_multiple_of(BLOCK);
        if !(start.is_multiple_of(BLOCK) || start == of.size) || !(is_whole || is_last) {
            return invalid("a file is cut into pieces at multiples of 32768 bytes");
        }
        if version.as_deref().is_some_and(|text| !is_version(text)) {
            return invalid("there is no such version");
        }
        Ok(Piece {
            start,
            before,
            after,
            version,
            data,
        })
    }
}

pub(super) fn is_version(text: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_hexdigit() || byte == b'-';
    (1..=MOST_VERSION).contains(&text.len()) && text.bytes().all(is_plain)
}

/// What has the name already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct There {
    kind: Kind,
    /// This and the version: of an ordinary file, which alone can be replaced.
    size: Option<u64>,
    version: Option<String>,
    #[serde(rename(deserialize = "at"), serialize_with = "as_time")]
    changed: i64,
}

fn as_time<S: serde::Serializer>(at: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    // Linux knows times that no calendar has.
    chrono::DateTime::from_timestamp(*at, 0).serialize(serializer)
}

/// How much of an upload is there. A page goes on from here, if its file has the same sum up
/// to there; else it is another file, and it gives up what is there and begins anew.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Begun {
    pub received: u64,
    #[serde(rename(serialize = "sum"))]
    chain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    #[serde(default)]
    there: Option<There>,
    /// Whether it took the place of another file.
    #[serde(default, skip_serializing)]
    pub replaced: bool,
    /// Whether all was done before already, and this changed nothing.
    #[serde(default, skip_serializing)]
    pub again: bool,
}

impl Begun {
    /// `None` if it is not from the program.
    pub(super) fn checked(self, of: &Upload) -> Option<Begun> {
        let version = self.there.as_ref().and_then(|there| there.version.as_ref());
        let is_good = self.received <= of.size
            && Sum::parse(&self.chain).is_ok()
            && version.is_none_or(|version| is_version(version));
        is_good.then_some(self)
    }

    /// Whether all of it is there, with this sum.
    pub(super) fn is_whole(&self, of: &Upload, sum: &str) -> bool {
        self.received == of.size && self.chain == sum
    }
}
