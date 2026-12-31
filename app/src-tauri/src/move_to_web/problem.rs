//! What went wrong, in words for the person, with what to do. All sentences are
//! ours. What the service or the system says itself is only ever in `said`,
//! which the page shows as somebody else's words.

use serde::Serialize;

use super::client::{word, BadLine, Disk, Failure, Refusal, Said};
use super::copying::Missing;
use super::error::MoveError;
use super::run::Lack;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// For tests and the log.
    pub code: String,
    pub text: String,
    /// A stranger's text, cut and cleaned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

const TOO_OLD: &str =
    "This service is too old for copies from the app. An administrator can update it.";
/// Of [`Problem::no_files`]: the page offers the rest without them.
pub const NO_FILES: &str = "no-files";
const NOT_THROUGH: &str = "Something between this computer and the service, such as a proxy or a firewall, does not let the copy \
     through. An administrator has to allow /api/move there, with bodies of 512 KiB.";
const STRANGE: &str = "The service answers in a way that this version of Triple-C does not understand. One of the two may be \
     too old: update Triple-C, or ask an administrator about the service.";
const BY_ITSELF: &str = "It goes on by itself.";

impl Problem {
    pub fn new(code: &str, text: impl Into<String>) -> Problem {
        Problem {
            code: word(code),
            text: text.into(),
            said: None,
        }
    }

    /// While it goes on by itself, and nobody has to do anything here.
    pub fn waiting(refusal: &Refusal) -> Problem {
        let code = refusal.code().unwrap_or_default();
        let text = match refusal {
            Refusal::NoConnection | Refusal::Broke => "The connection to the service is gone.",
            Refusal::Slow => "The service takes very long to answer.",
            Refusal::Certificate => "The service shows a certificate that this computer does not trust. You may be in a network that asks \
                 you to sign in first.",
            Refusal::Elsewhere => "The service sends us to another address. You may be in a network that asks you to sign in first.",
            Refusal::Strange => "Something else than the service answers. It may be restarting.",
            Refusal::NotLetIn => ENDED,
            Refusal::Said(said) => match code {
                "" if said.status == 429 => "The service has a lot to do.",
                "" if matches!(said.status, 401 | 403 | 407) => "Something between this computer and the service, such as a proxy, wants a sign-in or refuses the \
                     copy.",
                "" => "The service does not answer now. It may be restarting.",
                _ => trouble(code),
            },
        };
        let code = match refusal {
            Refusal::Said(_) if !code.is_empty() => code,
            other => name(other),
        };
        Problem::new(code, format!("{text} {BY_ITSELF}"))
    }

    /// While somebody makes room in the system.
    pub fn no_room(needed: Option<u64>, free: Option<u64>, disk: Option<Disk>) -> Problem {
        let text = room(needed, free, disk)
            .replace(CONTINUE, "Make some there, then it goes on by itself.");
        Problem::new("no-room", text)
    }

    /// Conversations and all that could come from the app before can go there, but nothing else.
    pub fn no_files() -> Problem {
        let text = "This service cannot take files of the project yet. An administrator can update it. The rest of what you chose can \
             be copied without them.";
        Problem::new(NO_FILES, text)
    }

    /// `trouble` in what the service shows.
    pub fn of_trouble(code: &str) -> Problem {
        Problem::new(code, format!("{} {BY_ITSELF}", trouble(code)))
    }

    /// When the code was used, or was to be.
    pub fn signing_in(refusal: &Refusal) -> Problem {
        let text = match refusal {
            Refusal::NoConnection => "The service cannot be reached. Is the address right, and is this computer in the network that it needs? The \
                 code was not used, and is good for 10 minutes.",
            Refusal::Broke | Refusal::Slow => "No answer came. The code may be used all the same: then cancel the copy on the page of the system, \
                 and get a new code.",
            Refusal::Certificate => "This computer does not trust the certificate of the service, so nothing of the project was sent. If your company has a \
                 certificate authority of its own, it has to be in the certificate store of this computer.",
            Refusal::Elsewhere => "This address leads to another one, so nothing of the project was sent. Get a new code on the page of the service and \
                 paste the line as it is there.",
            Refusal::NotLetIn => "This code has been used or has ended. Get a new one in Triple-C Web. It is good for 10 minutes, once.",
            Refusal::Strange => STRANGE,
            Refusal::Said(said) => match said.status {
                404 | 405 => TOO_OLD,
                429 => "There were too many wrong codes from here. Wait ten minutes, then get a new one.",
                401 | 403 | 407 | 413 => NOT_THROUGH,
                500.. => "The service does not answer now. It may be restarting. Try again in a minute; the code is good for 10 \
                 minutes.",
                _ => STRANGE,
            },
        };
        Problem::new(name(refusal), text)
    }

    /// What does not pass by itself.
    pub fn lasting(refusal: &Refusal) -> Problem {
        let Refusal::Said(said) = refusal else {
            return match refusal {
                Refusal::NotLetIn => Problem::new("ended", ENDED),
                _ => Problem {
                    text: Problem::waiting(refusal)
                        .text
                        .replace(BY_ITSELF, "Try again later."),
                    ..Problem::waiting(refusal)
                },
            };
        };
        let mut problem = match said.code.as_deref() {
            Some(code) => Problem::new(code, of_code(code, said)),
            None => match said.status {
                404 | 405 => Problem::new("too-old", TOO_OLD),
                401 | 403 | 407 | 413 => Problem::new("not-through", NOT_THROUGH),
                _ => Problem::new("strange", STRANGE),
            },
        };
        problem.said = said.why.clone();
        problem
    }

    /// The system could not unpack or place.
    pub fn failed(failure: &Failure) -> Problem {
        let text = of_fault(&failure.error, failure.needed, failure.free, failure.disk);
        let said = failure.why.as_deref();
        Problem {
            said: said.map(|why| super::rules::shown(why, 300)),
            ..Problem::new(&failure.error, text)
        }
    }

    /// While it is put into its place the service lets nobody cancel it.
    pub fn while_placing(self) -> Problem {
        // Some of the texts say that it can be cancelled.
        let text = match self.text.contains("ancel") {
            true => "The system could not put the copy into its place. Continue to try again."
                .to_string(),
            false => self.text,
        };
        Problem {
            text: format!("{text} {TAKE_BACK}"),
            ..self
        }
    }

    pub fn missing(lack: &Lack) -> Problem {
        let Missing {
            files,
            of_files,
            conversations,
            of_conversations,
        } = lack.count;
        let what = match conversations {
            0 => format!("{files} of {of_files} files that you chose"),
            _ => format!("{conversations} of {of_conversations} conversations that you chose ({files} of {of_files} files)"),
        };
        Problem::new(
            "missing",
            format!("The project has changed: {what} cannot be copied any more. Nothing was put into its place in the system yet."),
        )
    }

    pub fn too_late() -> Problem {
        Problem::new(
            "too-late",
            format!("The system is putting the copy into its place already, so it cannot be cancelled any more. Continue to see what \
                 comes of it. {TAKE_BACK}"),
        )
    }
}

const TAKE_BACK: &str =
    "You can also put it away here, and take it back on the page of the system.";
const ENDED: &str = "The service does not know this copy any more. It was cancelled on the page, it is more than a day since it last \
     went on, or the sign-in of its owner was ended. Get a new code to begin again.";

fn name(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::NoConnection => "no-connection",
        Refusal::Broke => "broke",
        Refusal::Slow => "slow",
        Refusal::Certificate => "certificate",
        Refusal::Elsewhere => "elsewhere",
        Refusal::NotLetIn => "not-let-in",
        Refusal::Said(_) => "refused",
        Refusal::Strange => "strange",
    }
}

/// Codes after which the same may work a little later.
fn trouble(code: &str) -> &'static str {
    match code {
        "not_connected" => "The system is off, or not connected. Start it on its page.",
        "starting" => "The system is starting.",
        "absent" => "The system does not answer. It may be off: look at its page.",
        "shut" => {
            "Updates are being installed in the system, or nobody gets in for another reason."
        }
        "other_copy" => "An earlier copy into this system is being brought to its end first.",
        "busy" | "one_at_a_time" | "full" => "The service has a lot to do.",
        "no_answer" => "The system takes very long to answer.",
        _ => "The system cannot go on now.",
    }
}

fn of_code(code: &str, said: &Said) -> String {
    let text = match code {
        "no_room" => return room(said.needed, said.free, said.disk),
        "wrong_plan" | "too_much" => {
            "This is more than one copy can have. Cancel it and choose fewer conversations, or leave out the work of subagents."
        }
        "other_format" => {
            "The app sends copies in a form that this service does not know. Update Triple-C, or ask an administrator to update \
             the service."
        }
        "other_plan" => "The system has this copy in another state. Cancel it and begin again with a new code.",
        "other_copy_failed" => {
            "An earlier copy into this system could not be brought to its end. On the page of the system it can be tried again \
             or taken back. Then continue here."
        }
        "failed" => {
            let reason = said.reason.as_deref().unwrap_or_default();
            return of_fault(reason, said.needed, said.free, said.disk);
        }
        "wrong_checksum" => "What is sent arrives damaged again and again. Something on the way changes it.",
        _ => STRANGE,
    };
    text.to_string()
}

/// The words of the program in the system.
fn of_fault(fault: &str, needed: Option<u64>, free: Option<u64>, disk: Option<Disk>) -> String {
    let text = match fault {
        "no-room" => return room(needed, free, disk),
        "old-python" => "Python in the system is too old. Rebuild the system in its settings, which keeps its files, and continue.",
        "wrong-user" => "In the system the copy does not run as the user that it needs. An administrator can look into it.",
        "other-format" => return of_code("other_format", &Said::default()),
        "damaged" | "incomplete" => "What was sent did not arrive whole, several times. Continue to try again.",
        "refused" => "The system did not take what was sent: something in it is not allowed in a copy. Cancel it. This is a mistake in \
             Triple-C that we would like to know about.",
        "too-much" => "More came than was announced. Cancel the copy and begin again with a new code.",
        "cut-off" => "The system was interrupted again and again, such as by restarts. Continue to try again.",
        "gone" | "went-back" | "no-move" => {
            "The system has less of this copy than before, such as after going back to a snapshot. Continue, or cancel it and begin \
             again."
        }
        _ => "The system could not do it. Continue to try again. If that does not help, look at the page of the system.",
    };
    text.to_string()
}

const CONTINUE: &str = "Make some there, then continue.";

fn room(needed: Option<u64>, free: Option<u64>, disk: Option<Disk>) -> String {
    let place = match disk {
        Some(Disk::Workspace) => "on the disk with the projects of the system",
        Some(Disk::Home) => "on the disk with the home folder of the system",
        _ => "in the system",
    };
    let numbers = match (needed, free) {
        (Some(needed), Some(free)) => {
            format!(" {} are needed, and {} are free.", size(needed), size(free))
        }
        (Some(needed), None) => format!(" {} are needed.", size(needed)),
        _ => String::new(),
    };
    format!("There is not enough room {place}.{numbers} {CONTINUE} Nothing has to be sent again.")
}

/// As the page writes sizes of files.
fn size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1023.95 && unit + 1 < units.len() {
        (value, unit) = (value / 1024.0, unit + 1);
    }
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{value:.1} {}", units[unit]),
    }
}

impl From<BadLine> for Problem {
    fn from(bad: BadLine) -> Problem {
        let (code, text) = match bad {
            BadLine::Other => (
                "bad-line",
                "This is not the line from Triple-C Web. It begins with https:// and has the address and a code. Copy the whole line there.",
            ),
            BadLine::NoCode => (
                "no-code",
                "The code is missing or not complete. Copy the whole line in Triple-C Web, with all that is behind the #.",
            ),
            BadLine::NotSafe => (
                "not-safe",
                "This address begins with http://. Conversations are only sent to addresses with https://.",
            ),
        };
        Problem::new(code, text)
    }
}

impl From<MoveError> for Problem {
    fn from(error: MoveError) -> Problem {
        let code = serde_json::to_value(&error)
            .ok()
            .and_then(|all| Some(all.get("code")?.as_str()?.to_string()))
            .unwrap_or_default();
        Problem::new(&code, error.to_string())
    }
}
