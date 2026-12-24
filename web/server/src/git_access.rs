//! What git on a system signs in with.
//!
//! The tokens are in one file, in memory only: a shell on the system writes it
//! before each terminal starts, with exactly the logins that its owner may use
//! then. So a token that was withdrawn is gone with the next terminal.
//!
//! git asks for them with a helper beside those that the user has. It only ever
//! reads: git would otherwise add to the file what the user types, and take out
//! what a server refuses.

use std::fmt::{self, Write};

use zeroize::Zeroizing;

use crate::agent::AgentClient;
use crate::error::ApiError;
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

/// `printf` is part of the shell, so the text is no program's argument.
const WRITE: &str = r#"set -eu
umask 077
text=${TRIPLE_C_GIT-}
unset TRIPLE_C_GIT
d=/dev/shm/triple-c-git
if [ -z "$text" ]; then
  rm -f "$d/credentials" "$d/credentials.new"
  exit 0
fi
mkdir "$d" 2>/dev/null || true
# Somebody else may have made something of that name.
if [ -L "$d" ] || [ ! -d "$d" ] || [ ! -O "$d" ]; then exit 1; fi
chmod 700 "$d"
rm -f "$d/credentials.new"
printf '%s' "$text" > "$d/credentials.new"
mv -fT "$d/credentials.new" "$d/credentials"
helper='!f() { test "$1" != get || git credential-store --file /dev/shm/triple-c-git/credentials get; }; f'
if [ "$(git config --global --get-all credential.helper triple-c-git || true)" != "$helper" ]; then
  git config --global --replace-all credential.helper "$helper" triple-c-git
fi
"#;

/// Makes `logins` all that git gets from this service on the system. The first
/// for a host comes first.
pub async fn sync(agent: &AgentClient, logins: &[GitLogin]) -> Result<(), ApiError> {
    let text = text(logins);
    let mut variable = Zeroizing::new(String::with_capacity(TEXT.len() + 1 + text.len()));
    variable.push_str(TEXT);
    variable.push('=');
    variable.push_str(&text);
    let command = ["sh", "-c", WRITE].map(String::from).to_vec();
    match terminals::run(agent, command, &[variable]).await?.exit_code {
        0 => Ok(()),
        _ => Err(ApiError::Unavailable(
            "the system could not take the git tokens",
        )),
    }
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
        text.push_str(&login.host);
        text.push('\n');
    }
    text
}

fn encode(text: &mut String, part: &str) {
    for byte in part.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                text.push(byte.into());
            }
            _ => write!(text, "%{byte:02X}").expect("a text takes all"),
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
        ];
        let text = text(&logins);
        assert_eq!(
            *text,
            "https://a%40b%3Ac:x%2Fy%40z%25%C3%A9@git.example.com:8443\n\
             https://bot:plain-1._~@[2001:db8::1]\n"
        );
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
