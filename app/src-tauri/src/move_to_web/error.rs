//! What can go wrong. Nothing here has a text from the container in it: such a
//! text could hold a secret, and errors go into the log and onto the page.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "kebab-case")]
pub enum MoveError {
    /// Something else is done with the project. The text is ours.
    Busy {
        text: String,
    },
    NotRunning,
    /// The container was stopped, or the line to it broke.
    Interrupted,
    /// The container has none of the ordinary tools (GNU tar and find, gzip).
    Tools,
    /// What came is not what was asked for.
    Unexpected,
    /// More than a copy can have.
    TooMuch,
    /// There are more files, or longer names, than the app takes in.
    TooManyFiles,
    /// The same for the folders of the project.
    TooManyProjectFiles,
    NothingChosen,
    /// The person has not said yes to what conversations can contain.
    NotAgreed,
    /// Since it was shown, this skill, agent or command is gone, or brings more.
    Changed {
        name: String,
    },
    /// There is no copy of this project under way.
    NoCopy,
    /// The bundles have to be asked for one after another.
    WrongBundle,
    /// The disk of this computer is full.
    NoRoom,
    Disk {
        kind: String,
    },
}

impl std::fmt::Display for MoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MoveError::Busy { text } => text,
            MoveError::NotRunning => "Start the project first. Its conversations can only be read while it runs.",
            MoveError::Interrupted => "The connection to the project's container broke. Is it still running?",
            MoveError::Tools => {
                "This project's container lacks the tools to read its files (GNU tar, GNU find and gzip). \
                 Updating its container base brings them."
            }
            MoveError::Unexpected => "The project's container gave an unexpected answer.",
            MoveError::TooMuch => {
                "This is more than one copy can hold. Choose fewer conversations, or leave out the work of subagents."
            }
            MoveError::TooManyFiles => {
                "Claude's folder in this project has more files than can be looked through, so it cannot be copied."
            }
            MoveError::TooManyProjectFiles => {
                "This project's folders have more files than can be looked through, so they cannot be copied."
            }
            MoveError::NothingChosen => "Nothing is chosen that could be copied.",
            MoveError::NotAgreed => "What you have chosen can contain passwords and keys. Confirm that first.",
            MoveError::Changed { name } => {
                return write!(f, "{} has changed since it was shown. Look through the project again.", name)
            }
            MoveError::NoCopy => "No copy of this project is under way.",
            MoveError::WrongBundle => "This part of the copy cannot be made now.",
            MoveError::NoRoom => "The disk of this computer is full.",
            MoveError::Disk { kind } => return write!(f, "A file of the copy could not be used ({}).", kind),
        })
    }
}

impl From<MoveError> for String {
    fn from(error: MoveError) -> String {
        error.to_string()
    }
}

/// An error of a file of ours on this computer. The path is not in it.
impl From<std::io::Error> for MoveError {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::StorageFull {
            MoveError::NoRoom
        } else {
            MoveError::Disk {
                kind: error.kind().to_string(),
            }
        }
    }
}
