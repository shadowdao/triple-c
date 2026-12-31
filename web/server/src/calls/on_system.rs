//! What a call needs in a system: a script looks whether it is there, and installs it.
//!
//! That takes about a minute, which is longer than a command may, so it goes on by itself and
//! whoever wants to know asks again. Of what the script prints only the words that are known here
//! are told: it is the system's, whose user can have it say whatever they like.

use serde::Serialize;

use crate::agent::{AgentClient, AgentError};
use crate::terminals;

const SCRIPT: &str = include_str!("install.sh");
/// The most packages that it names, and how long a name is.
const MOST_PACKAGES: usize = 10;
const MOST_NAME: usize = 60;
/// How it ends if it could do nothing, and says why all the same.
const SAYS_WHY: [i64; 3] = [0, 3, 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Look,
    /// Sees to it that all is there. That may have only begun then.
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    /// All is there, but Claude's sound would go somewhere else.
    Elsewhere,
    /// Something is missing, and nobody sees to it.
    None,
    Installing,
    Failed,
}

/// Why it could not be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The disk has no room for it.
    Space,
    /// The packages cannot be fetched.
    Reach,
    /// Another program installs something, and did not end.
    Lock,
    /// Some of the user's packages would have to go.
    Remove,
    Failed,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Look {
    pub state: State,
    pub reason: Option<Reason>,
    /// The packages that would have to go.
    pub packages: Vec<String>,
    /// With [`State::Elsewhere`]: what programs use by default.
    pub goes: Option<String>,
    /// The sound settings that somebody has made there.
    pub own: Vec<&'static str>,
}

impl Look {
    /// What makes no sense is left out, but for the state: without one there is no answer.
    fn read(printed: &str) -> Option<Look> {
        let mut lines = printed.lines().map(|line| line.split(' '));
        let mut first = lines.next()?;
        let (state, reason) = match (first.next()?, first.next()?, first.next()) {
            ("state", "ready", None) => (State::Ready, None),
            ("state", "elsewhere", None) => (State::Elsewhere, None),
            ("state", "none", None) => (State::None, None),
            ("state", "installing", None) => (State::Installing, None),
            ("state", "failed", word) => {
                let reason = match word {
                    Some("space") => Reason::Space,
                    Some("reach") => Reason::Reach,
                    Some("lock") => Reason::Lock,
                    Some("remove") => Reason::Remove,
                    _ => Reason::Failed,
                };
                (State::Failed, Some(reason))
            }
            _ => return None,
        };
        let mut look = Look {
            state,
            reason,
            packages: Vec::new(),
            goes: None,
            own: Vec::new(),
        };
        for mut line in lines {
            let (Some(name), Some(value), None) = (line.next(), line.next(), line.next()) else {
                continue;
            };
            match name {
                "package" if reason == Some(Reason::Remove) => {
                    if look.packages.len() < MOST_PACKAGES && is_package(value) {
                        look.packages.push(value.into());
                    }
                }
                "goes" if state == State::Elsewhere && is_type(value) => {
                    look.goes = Some(value.into())
                }
                "own" => {
                    let file = own_file(value).filter(|file| !look.own.contains(file));
                    look.own.extend(file);
                }
                _ => {}
            }
        }
        Some(look)
    }
}

fn is_package(name: &str) -> bool {
    let is_good = |one: u8| one.is_ascii_lowercase() || one.is_ascii_digit();
    name.len() <= MOST_NAME
        && name.bytes().next().is_some_and(is_good)
        && name
            .bytes()
            .all(|one| is_good(one) || b".+-".contains(&one))
}

fn is_type(name: &str) -> bool {
    let is_good =
        |one: u8| one.is_ascii_lowercase() || one.is_ascii_digit() || b"_-".contains(&one);
    (1..=30).contains(&name.len()) && name.bytes().all(is_good)
}

/// By a name of ours: where a home folder is, is the system's to say.
fn own_file(path: &str) -> Option<&'static str> {
    match path {
        "/etc/asound.conf" => Some("/etc/asound.conf"),
        _ if path.ends_with("/.config/alsa/asoundrc") => Some("~/.config/alsa/asoundrc"),
        _ if path.ends_with("/.asoundrc") => Some("~/.asoundrc"),
        _ => None,
    }
}

/// Has the script do it, as root, and says how it is then.
pub async fn see_to(agent: &AgentClient, what: Do) -> Result<Look, AgentError> {
    let word = match what {
        Do::Look => "look",
        Do::Open => "open",
    };
    let command = ["sh", "-c", SCRIPT, "triple-c-calls", word, SCRIPT];
    let done = terminals::run_as_root(agent, command.map(String::from).into(), &[]).await?;
    if !SAYS_WHY.contains(&done.exit_code) {
        return Err(AgentError::Broken);
    }
    let look = Look::read(&String::from_utf8_lossy(&done.stdout));
    look.ok_or(AgentError::Broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(printed: &str) -> Look {
        Look::read(printed).expect("it is no answer")
    }

    fn plain(state: State, reason: Option<Reason>) -> Look {
        Look {
            state,
            reason,
            packages: Vec::new(),
            goes: None,
            own: Vec::new(),
        }
    }

    #[test]
    fn each_word_of_the_script_is_known() {
        for (word, state) in [
            ("ready", State::Ready),
            ("none", State::None),
            ("installing", State::Installing),
            ("elsewhere", State::Elsewhere),
        ] {
            assert!(SCRIPT.contains(&format!("state {word}")), "{word}");
            assert_eq!(read(&format!("state {word}\n")), plain(state, None));
        }
        for (word, reason) in [
            ("space", Reason::Space),
            ("reach", Reason::Reach),
            ("lock", Reason::Lock),
            ("remove", Reason::Remove),
            ("failed", Reason::Failed),
        ] {
            assert!(SCRIPT.contains(word), "{word}");
            let found = read(&format!("state failed {word}\n"));
            assert_eq!(found, plain(State::Failed, Some(reason)));
        }
    }

    #[test]
    fn the_rest_is_told_too() {
        let found = read("state failed remove\npackage libfoo2\npackage foo-bar1.2+x\n");
        assert_eq!(found.packages, ["libfoo2", "foo-bar1.2+x"]);
        let found = read("state elsewhere\ngoes pulse\nown /home/claude/.asoundrc\n");
        assert_eq!(found.goes.as_deref(), Some("pulse"));
        assert_eq!(found.own, ["~/.asoundrc"]);
        let found = read(
            "state ready\nown /etc/asound.conf\nown /home/x/.asoundrc\nown /home/x/.config/alsa/asoundrc\n",
        );
        let all = ["/etc/asound.conf", "~/.asoundrc", "~/.config/alsa/asoundrc"];
        assert_eq!(found.own, all);
    }

    #[test]
    fn what_a_system_makes_up_is_not_told() {
        for printed in [
            "",
            "ready",
            "state",
            "state READY",
            "state ready now",
            "state <b>",
        ] {
            assert_eq!(Look::read(printed), None, "{printed}");
        }
        assert_eq!(
            read("state failed <script>"),
            plain(State::Failed, Some(Reason::Failed))
        );
        let long = "x".repeat(61);
        let found = read(&format!(
            "state failed remove\npackage <b>\npackage -x\npackage {long}\npackage a b\nother x\npackage \n"
        ));
        assert_eq!(found, plain(State::Failed, Some(Reason::Remove)));
        let found = read(&format!(
            "state failed remove\n{}",
            "package x\n".repeat(20)
        ));
        assert_eq!(found.packages.len(), 10);
        // Each only with what it belongs to.
        let found = read("state ready\npackage x\ngoes pulse\nown /etc/passwd\n");
        assert_eq!(found, plain(State::Ready, None));
        for goes in ["Pulse", "a b", "<b>", &long] {
            assert_eq!(read(&format!("state elsewhere\ngoes {goes}")).goes, None);
        }
        let twice = "own /x/.asoundrc\nown /etc/asound.conf\n".repeat(9);
        let found = read(&format!("state ready\n{twice}"));
        assert_eq!(found.own, ["~/.asoundrc", "/etc/asound.conf"]);
    }
}
