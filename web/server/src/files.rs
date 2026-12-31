//! The files of a system, for whoever owns it: what is in a folder, another name, a new
//! folder, and what is in a file.
//!
//! A program that this service sends along does the work there as `claude`: see
//! `files/triple-c-browse` and [`program`]. So Linux itself decides what may be read and
//! written, and whoever has a terminal can do all of it anyway.
//!
//! Names tell much about somebody's work. None is in a log, nor in the activity log.

use axum::http::StatusCode;

use crate::agent::{AgentClient, AgentError};
use crate::error::{ApiError, Refusal};
use crate::settings::{Applied, Files, Source};

mod download;
mod link;
mod names;
mod program;
mod upload;

pub use download::{
    pipe, Download, DownloadRoom, Downloads, FileTiming, Giver, Pace, MOST_DOWNLOADS,
    MOST_DOWNLOADS_PER_USER,
};
pub use link::{FolderLink, Link, Part};
pub use names::{NewName, RawName, RawPath};
pub use program::{Entry, Kind, Listing, State, Weighed};
pub use upload::{
    Begun, Piece, Sum, Upload, Uploads, BLOCK, MOST_PIECE, MOST_UPLOAD, MOST_UPLOADS,
};

/// Why something is not done with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotRead,
    NotWritten,
    /// Not below one of the places where something may be changed.
    Outside,
    Gone,
    NoFolder,
    Exists,
    /// Links that lead to each other.
    Circle,
    TooLong,
    InUse,
    NoRoom,
    /// The disk has no way to give a name without the danger of replacing something.
    CannotHere,
    /// A folder, a pipe, a device, or a file of the kernel's.
    NoFile,
    TooLarge,
    /// For a zip: files and folders, bytes, or what cannot be counted in time.
    TooMany,
    FolderTooLarge,
    /// With links and what else is left out.
    TooManyThings,
    NotCounted,
    /// For a link, which is an address and not as long as a path can be.
    PathTooLong,
    /// It is another file than the one that was asked for, or has other contents.
    Changed,
    /// The link has served its time, or was never one for whoever has it.
    LinkOver,
    /// The person has as many downloads as one can have.
    TwoRunning,
    /// All together have.
    AllRunning,
    /// Another upload of the same person takes too long.
    OtherUpload,
    UploadTooLarge,
    /// Another upload works in the same folder.
    Busy,
    /// A piece did not arrive as it was sent.
    Damaged,
    /// The system has no Python that is new enough.
    TooOld,
    NotConnected,
    /// The system could not do it, and does not say more.
    Failed,
}

impl Problem {
    pub fn code(self) -> &'static str {
        match self {
            Problem::NotRead => "may_not_read",
            Problem::NotWritten => "may_not_write",
            Problem::Outside => "outside",
            Problem::Gone => "gone",
            Problem::NoFolder => "no_folder",
            Problem::Exists => "exists",
            Problem::Circle => "circle",
            Problem::TooLong => "too_long",
            Problem::InUse => "in_use",
            Problem::NoRoom => "no_room",
            Problem::CannotHere => "cannot_here",
            Problem::NoFile => "no_file",
            Problem::TooLarge => "too_large",
            Problem::TooMany | Problem::TooManyThings => "too_many",
            Problem::FolderTooLarge => "folder_too_large",
            Problem::NotCounted => "not_counted",
            Problem::PathTooLong => "path_too_long",
            Problem::Changed => "changed",
            Problem::LinkOver => "link_over",
            Problem::TwoRunning => "two_running",
            Problem::AllRunning => "all_running",
            Problem::OtherUpload => "other_upload",
            Problem::UploadTooLarge => "too_large",
            Problem::Busy => "busy",
            Problem::Damaged => "damaged",
            Problem::TooOld => "too_old",
            Problem::NotConnected => "not_connected",
            Problem::Failed => "failed",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Problem::NotRead | Problem::NotWritten | Problem::Outside => StatusCode::FORBIDDEN,
            Problem::Gone
            | Problem::NoFolder
            | Problem::Exists
            | Problem::Circle
            | Problem::InUse
            | Problem::CannotHere
            | Problem::NoFile
            | Problem::TooLarge
            | Problem::TooMany
            | Problem::FolderTooLarge
            | Problem::TooManyThings
            | Problem::NotCounted
            | Problem::Changed
            | Problem::OtherUpload
            | Problem::Busy
            | Problem::TwoRunning => StatusCode::CONFLICT,
            Problem::TooLong | Problem::PathTooLong | Problem::Damaged => StatusCode::BAD_REQUEST,
            Problem::UploadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Problem::LinkOver => StatusCode::GONE,
            Problem::NoRoom => StatusCode::INSUFFICIENT_STORAGE,
            Problem::TooOld | Problem::NotConnected | Problem::AllRunning | Problem::Failed => {
                StatusCode::SERVICE_UNAVAILABLE
            }
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Problem::NotRead => "you may not read this",
            Problem::NotWritten => "you may not write here",
            Problem::Outside => {
                "files can only be changed in /workspace, /home/claude and /tmp, and this is \
                 somewhere else"
            }
            Problem::Gone => "this is not there any more",
            Problem::NoFolder => "this is no folder",
            Problem::Exists => "something with this name is there already",
            Problem::Circle => "the links here lead in a circle",
            Problem::TooLong => "the name or the path is too long",
            Problem::InUse => "the system is using this, so it has to stay as it is",
            Problem::NoRoom => "the disk of the system is full",
            Problem::CannotHere => {
                "this disk cannot give a new name without the danger of replacing something; do it \
                 in a terminal"
            }
            Problem::NoFile => "this is a device or the like, not a file",
            Problem::TooLarge => "this file is too large: at most 16 GB can be downloaded here",
            Problem::TooMany => {
                "this folder has more than 50,000 files and folders in it, which are too many for \
                 a zip; choose a folder inside it"
            }
            Problem::FolderTooLarge => {
                "this folder is too large: at most 4 GB can be downloaded as a zip; choose a \
                 folder inside it"
            }
            Problem::TooManyThings => {
                "this folder has more than 500,000 things in it, with links and others that are left \
                 out, which are too many for a zip; choose a folder inside it"
            }
            Problem::NotCounted => {
                "it takes too long to count what is in this folder; choose a folder inside it"
            }
            Problem::PathTooLong => {
                "the path is too long to download; rename a folder, or copy the file elsewhere"
            }
            Problem::Changed => "this file has changed meanwhile; choose it again",
            Problem::LinkOver => "this download is over; choose the file again",
            Problem::TwoRunning => "two downloads are running; wait for one, or cancel it",
            Problem::AllRunning => {
                "the service is busy with other files; try again in a few minutes"
            }
            Problem::OtherUpload => "another upload of yours is running; this one has to wait",
            Problem::UploadTooLarge => {
                "this file is too large: at most 4 GB can be uploaded here; use scp or rsync in a \
                 terminal"
            }
            Problem::Busy => "another upload works in this folder; try again in a moment",
            Problem::Damaged => "a piece of the file did not arrive as it was sent; send it again",
            Problem::TooOld => "the workspace of this system is too old for this; rebuild it",
            Problem::NotConnected => AgentError::NotConnected.message(),
            Problem::Failed => "the system could not do this; try again in a moment",
        }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Problem(Problem),
    /// [`Problem::NoRoom`], with how much is needed, and free beside what has to stay so.
    NoRoom {
        needed: u64,
        free: u64,
    },
    /// Nobody knows whether something was done.
    Agent(AgentError),
}

impl From<Problem> for Refused {
    fn from(problem: Problem) -> Refused {
        Refused::Problem(problem)
    }
}

impl From<AgentError> for Refused {
    fn from(error: AgentError) -> Refused {
        Refused::Agent(error)
    }
}

/// Of a question, which changes nothing.
impl From<Refused> for ApiError {
    fn from(refused: Refused) -> ApiError {
        match refused {
            Refused::Problem(problem) => ApiError::File(problem),
            Refused::NoRoom { needed, free } => ApiError::Copy(Box::new(Refusal {
                status: Problem::NoRoom.status(),
                code: Problem::NoRoom.code(),
                message: Problem::NoRoom.message(),
                wait: None,
                more: [("needed", needed), ("free", free)]
                    .map(|(name, bytes)| (name.to_owned(), bytes.into()))
                    .into_iter()
                    .collect(),
            })),
            Refused::Agent(AgentError::NotConnected) => ApiError::File(Problem::NotConnected),
            Refused::Agent(error) => error.into(),
        }
    }
}

/// Of a change: a page must not say that nothing was done if nobody knows.
fn of_change(refused: Refused) -> ApiError {
    match refused {
        Refused::Agent(AgentError::TimedOut) => {
            ApiError::TooSlow("the system did not answer in time, so look whether it was done")
        }
        // Before anything was asked of the system.
        Refused::Problem(_)
        | Refused::NoRoom { .. }
        | Refused::Agent(
            AgentError::Starting | AgentError::Absent | AgentError::Busy | AgentError::Full,
        ) => refused.into(),
        // Also if its door was closed or the connection ended: that may have been just after.
        Refused::Agent(_) => {
            ApiError::Unknown("the system did not answer as expected, so look whether it was done")
        }
    }
}

/// What is in a folder, from one number on.
pub async fn list(agent: &AgentClient, folder: &RawPath, from: u32) -> Result<Listing, ApiError> {
    Ok(program::list(agent, folder, from).await?)
}

/// Gives `name` in `folder` another one, unless there is something with that.
pub async fn rename(
    agent: &AgentClient,
    folder: &RawPath,
    name: &RawName,
    new: &NewName,
) -> Result<(), ApiError> {
    let arguments = ["rename", &folder.hex(), &name.hex(), &new.hex()];
    program::change(agent, &arguments).await.map_err(of_change)
}

pub async fn make_folder(
    agent: &AgentClient,
    folder: &RawPath,
    name: &NewName,
) -> Result<(), ApiError> {
    let arguments = ["make-folder", &folder.hex(), &name.hex()];
    program::change(agent, &arguments).await.map_err(of_change)
}

pub async fn begun(agent: &AgentClient, upload: &Upload) -> Result<Begun, ApiError> {
    Ok(program::begun(agent, upload).await?)
}

pub async fn add(agent: &AgentClient, upload: &Upload, piece: Piece) -> Result<Begun, ApiError> {
    program::add(agent, upload, piece).await.map_err(of_change)
}

/// Forgets what is there of an upload. The file that it was for stays as it is.
pub async fn give_up(agent: &AgentClient, upload: &Upload) -> Result<(), ApiError> {
    let (folder, key) = (upload.folder.hex(), upload.key.hex());
    let arguments = ["give-up", &folder, &key, &upload.size.to_string()];
    program::change(agent, &arguments).await.map_err(of_change)
}

/// The largest file that can be downloaded.
pub const MOST_BYTES: u64 = 16 << 30;

/// Which file is there now, for a [`Link`] to it.
pub async fn look(agent: &AgentClient, file: &RawPath) -> Result<State, ApiError> {
    if !file.fits_link() {
        return Err(ApiError::File(Problem::PathTooLong));
    }
    let state = program::look(agent, file).await?;
    match state.size > MOST_BYTES {
        true => Err(ApiError::File(Problem::TooLarge)),
        false => Ok(state),
    }
}

/// What a zip of a folder would have in it, if there can be one.
pub async fn weigh(agent: &AgentClient, folder: &RawPath) -> Result<Weighed, ApiError> {
    if !folder.fits_link() {
        return Err(ApiError::File(Problem::PathTooLong));
    }
    let weighed = program::weigh(agent, folder).await?;
    if weighed.fits {
        return Ok(weighed);
    }
    let things = weighed
        .left
        .values()
        .fold(weighed.count, |all, one| all.saturating_add(*one));
    // Each is so also if not all was counted.
    let problem = match weighed {
        _ if weighed.count > MOST_PACKED => Problem::TooMany,
        _ if weighed.size > MOST_PACKED_BYTES => Problem::FolderTooLarge,
        _ if things >= MOST_COUNTED => Problem::TooManyThings,
        _ => Problem::NotCounted,
    };
    let can_come_alone = weighed.largest_file.map(|size| size <= MOST_BYTES);
    // With what helps to choose another one.
    let more = [
        ("count", weighed.count.into()),
        ("size", weighed.size.into()),
        ("largest", weighed.largest.into()),
        // Null if it is a folder.
        ("largest_can_come_alone", can_come_alone.into()),
    ];
    Err(ApiError::Copy(Box::new(Refusal {
        status: problem.status(),
        code: problem.code(),
        message: problem.message(),
        wait: None,
        more: more
            .map(|(name, value): (&str, serde_json::Value)| (name.to_owned(), value))
            .into_iter()
            .collect(),
    })))
}

/// How many files and folders a zip can have, how much is in them, and how far it is counted: see
/// `triple-c-zip`.
const MOST_PACKED: u64 = 50_000;
const MOST_PACKED_BYTES: u64 = 4 << 30;
const MOST_COUNTED: u64 = 500_000;

/// What somebody wants to do with files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// See what is there, but nothing that is in a file.
    Look,
    /// Get what is in one.
    Read,
    Change,
}

/// Why it cannot be done, if the settings say so.
pub fn why_not(applied: &Applied<Option<Files>>, wanted: Use) -> Option<&'static str> {
    let is_download = match (applied.value.unwrap_or_default(), wanted) {
        (Files::Allowed, _)
        | (Files::Upload, Use::Look | Use::Change)
        | (Files::Download, Use::Look | Use::Read) => return None,
        (Files::Upload, Use::Read) => {
            return Some(match applied.source {
                Source::System => "the settings of this system let files be uploaded and not read",
                Source::User => "the settings of your account let files be uploaded and not read",
                _ => "an admin lets files be uploaded and not read",
            })
        }
        (Files::Download, Use::Change) => true,
        (Files::Off, _) => false,
    };
    Some(match (is_download, applied.source) {
        (false, Source::System) => "files are turned off in the settings of this system",
        (false, Source::User) => "files are turned off in the settings of your account",
        (false, _) => "files are turned off by an admin",
        (true, Source::System) => {
            "the settings of this system let files be downloaded and not changed"
        }
        (true, Source::User) => {
            "the settings of your account let files be downloaded and not changed"
        }
        (true, _) => "an admin lets files be downloaded and not changed",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::door::Shut;

    #[test]
    fn each_value_of_the_setting_allows_what_it_says() {
        let all = [
            (None, true, true, true),
            (Some(Files::Allowed), true, true, true),
            (Some(Files::Upload), true, false, true),
            (Some(Files::Download), true, true, false),
            (Some(Files::Off), false, false, false),
        ];
        for (value, can_look, can_read, can_change) in all {
            for (source, whose) in [
                (Source::Everybody, "an admin"),
                (Source::User, "your account"),
                (Source::System, "this system"),
            ] {
                let applied = Applied {
                    value,
                    source,
                    enforced: false,
                };
                for (wanted, can) in [
                    (Use::Look, can_look),
                    (Use::Read, can_read),
                    (Use::Change, can_change),
                ] {
                    let why = why_not(&applied, wanted);
                    assert_eq!(why.is_none(), can, "{value:?} {wanted:?}");
                    assert!(why.is_none_or(|why| why.contains(whose)), "{why:?}");
                }
            }
        }
    }

    #[test]
    fn a_page_is_not_told_that_nothing_was_done_if_nobody_knows() {
        for (error, asked, changed) in [
            (AgentError::TimedOut, "Unavailable", "TooSlow"),
            (AgentError::Broken, "Unavailable", "Unknown"),
            (AgentError::Busy, "Busy", "Busy"),
            (AgentError::Full, "Full", "Full"),
            (AgentError::Starting, "Starting", "Starting"),
            (AgentError::Absent, "Absent", "Absent"),
            (AgentError::NotConnected, "File(NotConnected)", "Unknown"),
            (AgentError::TooMuchOutput, "Unavailable", "Unknown"),
            (AgentError::Refused(500), "Unavailable", "Unknown"),
            (AgentError::Shut(Shut::Update), "Shut", "Unknown"),
        ] {
            let name = |error: ApiError| format!("{error:?}");
            assert!(name(Refused::Agent(error).into()).starts_with(asked));
            assert!(name(of_change(Refused::Agent(error))).starts_with(changed));
        }
    }
}
