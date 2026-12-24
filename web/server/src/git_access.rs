//! What git on a system signs in with.
//!
//! The tokens are in one file, in memory only: a shell on the system writes it
//! before each terminal starts, with exactly the logins that its owner may use
//! then. So a token that was withdrawn is gone with the next terminal.
//!
//! git asks for them with a helper beside those that the user has. It only ever
//! reads: git would otherwise add to the file what the user types, and take out
//! what a server refuses. And it marks its answers, so that git gives them to no
//! other helper, which would write them to the disk: see `git_access/helper.sh`.

use std::fmt::{self, Write};

use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError};
use crate::terminals;

/// The longest text for the file. It goes in as one variable, for which Linux
/// has 128 KiB.
pub const MOST: usize = 96 * 1024;

/// What git signs in with on one host, over HTTPS alone.
pub struct GitLogin {
    /// With a port if it is not the usual one.
    pub host: String,
    pub username: String,
    pub token: Zeroizing<String>,
}

impl fmt::Debug for GitLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut login = f.debug_struct("GitLogin");
        login.field("host", &self.host).finish_non_exhaustive()
    }
}

/// Holds the file's text. Nobody may name a variable like this in a secret.
const TEXT: &str = "TRIPLE_C_GIT";

/// Lies beside the tokens. Not a secret.
const HELPER: &str = include_str!("git_access/helper.sh");
/// Writes both and tells git, or removes them if there is no token.
const WRITE: &str = include_str!("git_access/write.sh");

/// Makes `logins` all that git gets from this service on the system. The first
/// for a host comes first. Says why if git does not have them: a terminal can
/// start without. It fails if older ones may still be there.
pub async fn sync(
    agent: &AgentClient,
    logins: &[GitLogin],
) -> Result<Option<&'static str>, AgentError> {
    let text = text(logins);
    let mut variable = Zeroizing::new(String::with_capacity(TEXT.len() + 1 + text.len()));
    variable.push_str(TEXT);
    variable.push('=');
    variable.push_str(&text);
    let command = ["sh", "-c", WRITE, "triple-c-git", HELPER].map(String::from);
    let done = terminals::run(agent, command.to_vec(), &[variable]).await?;
    match done.exit_code {
        0 => Ok(None),
        3 => Ok(Some(
            "git access could not be set up: git cannot read or change ~/.gitconfig; repair it \
             and open another terminal",
        )),
        4 => Ok(Some(
            "git access could not be set up: ~/.gitconfig is locked; if no git is running, delete \
             ~/.gitconfig.lock and open another terminal",
        )),
        5 => Ok(Some(
            "git access could not be set up: there is no git on the system",
        )),
        6 => Ok(Some(
            "git access could not be set up: /dev/shm/triple-c-git on the system cannot be written, \
             or belongs to another account there",
        )),
        _ => Err(AgentError::OldTokens),
    }
}

/// The host as git asks for it: in lower case, and without the usual port.
pub(crate) fn plain_host(host: &str) -> String {
    let host = host.to_ascii_lowercase();
    host.strip_suffix(":443").map(String::from).unwrap_or(host)
}

/// The file: a URL on each line, as `git credential-store` reads it.
pub(crate) fn text(logins: &[GitLogin]) -> Zeroizing<String> {
    let each = |login: &GitLogin| {
        // Each byte can become three.
        12 + 3 * (login.username.len() + login.token.len()) + login.host.len()
    };
    let mut text = Zeroizing::new(String::with_capacity(logins.iter().map(each).sum()));
    for login in logins {
        text.push_str("https://");
        encode(&mut text, &login.username);
        text.push(':');
        encode(&mut text, &login.token);
        text.push('@');
        text.push_str(&plain_host(&login.host));
        text.push('\n');
    }
    text
}

/// The size of its line in [`text`].
pub(crate) fn line_size(host: &str, username: &str, token: &str) -> usize {
    let encoded = |part: &str| -> usize {
        part.bytes()
            .map(|byte| if is_plain(byte) { 1 } else { 3 })
            .sum()
    };
    "https://:@\n".len() + encoded(username) + encoded(token) + plain_host(host).len()
}

fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)
}

fn encode(text: &mut String, part: &str) {
    for byte in part.bytes() {
        match is_plain(byte) {
            true => text.push(byte.into()),
            false => write!(text, "%{byte:02X}").expect("a text takes all"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_a_login_has_stays_in_its_place() {
        let login = |host: &str, username: &str, token: &str| GitLogin {
            host: host.into(),
            username: username.into(),
            token: Zeroizing::new(token.into()),
        };
        let logins = [
            login("git.example.com:8443", "a@b:c", "x/y@z%\u{e9}"),
            login("[2001:db8::1]", "bot", "plain-1._~"),
            login("Git.Example.ORG:443", "bot", "x"),
        ];
        let sizes = logins
            .iter()
            .map(|login| line_size(&login.host, &login.username, &login.token));
        let text = text(&logins);
        assert_eq!(
            *text,
            "https://a%40b%3Ac:x%2Fy%40z%25%C3%A9@git.example.com:8443\n\
             https://bot:plain-1._~@[2001:db8::1]\n\
             https://bot:x@git.example.org\n"
        );
        assert_eq!(sizes.sum::<usize>(), text.len());
        assert_eq!(*super::text(&[]), "");
    }

    #[test]
    fn the_text_never_moves() {
        let login = GitLogin {
            host: "h".into(),
            username: "@".repeat(100),
            token: Zeroizing::new("@".repeat(1000)),
        };
        let text = text(&[login]);
        assert!(text.len() > 3300 && text.capacity() < text.len() + 20);
    }
}
