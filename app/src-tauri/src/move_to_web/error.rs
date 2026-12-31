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
    /// The same, and this folder has the most.
    TooManyThings {
        name: String,
    },
    /// What git says of this repository has no end.
    TooMuchOfGit {
        name: String,
    },
    /// What is chosen of the project is more than a copy can hold.
    OverLimit(OverLimit),
    /// So much was changed in the project since it was announced that it does not fit any more.
    Outgrown,
    NothingChosen,
    /// The person has not said yes to what conversations can contain.
    NotAgreed,
    /// Since it was shown, this skill, agent or command is gone, or brings more.
    Changed {
        name: String,
    },
    /// It is in the choice, and the page had no tick for it.
    NotShown {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Limit {
    /// Files and links.
    Files,
    Bytes,
    /// Folders in folders.
    Folders,
    /// The length of all their paths.
    Names,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OverLimit {
    pub what: Limit,
    pub has: u64,
    pub most: u64,
    /// The folder that has the most of it.
    pub name: String,
}

/// `1,234,567`
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut found = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            found.push(',');
        }
        found.push(digit);
    }
    found
}

impl std::fmt::Display for OverLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let amount = |number: u64| match self.what {
            Limit::Files => format!("{} files", grouped(number)),
            Limit::Folders => format!("{} folders", grouped(number)),
            Limit::Bytes => format!("{:.1} GB", number as f64 / 1e9),
            Limit::Names => format!("{:.0} MB of names of folders", number as f64 / 1e6),
        };
        write!(
            f,
            "What you have chosen of the project's folders has {}, and one copy can hold {}. The most is in {}. \
             Leave out something there, or copy it later by itself.",
            amount(self.has),
            amount(self.most),
            self.name
        )
    }
}

/// What can be done about too many files, whoever has counted them.
const LESS: &str =
    "Folders that can be made again, such as node_modules, count too: remove them, then look again.";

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
            MoveError::TooManyThings { name } => {
                return write!(
                    f,
                    "This project has more files and folders than can be looked through, or very long names, so its \
                     folders cannot be copied. The most are in {name}. Move it out of them if it does not have to come. {LESS}"
                )
            }
            MoveError::TooMuchOfGit { name } => {
                return write!(
                    f,
                    "Git has more to say about the repository {name} than can be looked through, \
                     so the project's folders cannot be copied. Move it out of them if it does not have to come. {LESS}"
                )
            }
            MoveError::OverLimit(over) => return over.fmt(f),
            MoveError::Outgrown => {
                "Much more was changed in the project's folders than was left for that. Cancel the copy and begin again with a new code."
            }
            MoveError::NothingChosen => "Nothing is chosen that could be copied.",
            MoveError::NotAgreed => "What you have chosen can contain passwords and keys. Confirm that first.",
            MoveError::Changed { name } => {
                return write!(f, "{} has changed since it was shown. Look through the project again.", name)
            }
            MoveError::NotShown { name } => {
                return write!(f, "{} would come too, but there is no tick for it on this page, so nothing was sent. Go back, and look through the project again.", name)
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
