//! The repositories of a project, which are not copied: where they come from
//! and what is only here, so that somebody can push first and clone there.

use std::io::Read;

use serde::Serialize;

use super::error::MoveError;
use super::inside::{read_all, Inside};
use super::keys::is_opaque;
use super::rules::shown;

/// For each repository up to three folders deep: its folder, how many commits
/// no remote has, how many files are changed, how many stashes there are, its
/// remotes with their addresses, and `end`. `-` is what could not be found
/// out. Git changes nothing here (no locks, so no new index), and starts none
/// of the programs that a repository can name for hooks and for watching.
const LOOK: &str = r#"
{
  command -v git >/dev/null && find -P "$2" -mindepth 1 -maxdepth 4 -name .git -prune -exec sh -c '
    d=${1%/.git}
    g() { timeout 20 git --no-optional-locks -c core.fsmonitor=false -c core.hooksPath=/dev/null -c "safe.directory=*" -C "$d" "$@" 2>/dev/null; }
    count() { { "$@" && echo =ok; } | awk "\$0 == \"=ok\" { ok = 1; next } { n++ } END { print ok ? n + 0 : \"-\" }"; }
    n=$(g rev-list --count --branches --not --remotes) || n=-
    printf "%s\0" "$d" "${n:--}" "$(count g status --porcelain --ignore-submodules=dirty)" "$(count g stash list)"
    g config -z --get-regexp "^remote\..*\.url$"
    printf "end\0"
  ' sh {} \; 2>/dev/null
  printf 'all\0'
} | gzip -1
"#;

const MOST_REPOSITORIES: usize = 100;
const MOST_TEXT: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repository {
    /// Its folder in the container, `/workspace/NAME`.
    pub folder: String,
    pub remotes: Vec<Remote>,
    /// Commits on a branch that no remote is known to have.
    pub not_pushed: Option<u64>,
    /// Changed and new files.
    pub changed: Option<u64>,
    pub stashes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub name: String,
    /// Without user, password and anything else that could be a token. None if
    /// it is not of a form that is known.
    pub address: Option<String>,
}

/// And how many more there are than are told of.
pub async fn repositories(inside: &Inside) -> Result<(Vec<Repository>, u64), MoveError> {
    Ok(inside.run(LOOK, &[], Vec::new(), parse).await?.0)
}

fn parse(from: &mut dyn Read) -> Result<(Vec<Repository>, u64), MoveError> {
    let text = read_all(from, MOST_TEXT)?;
    let text = String::from_utf8_lossy(&text);
    let mut parts = text.split('\0');
    let mut found = Vec::new();
    let mut more = 0;
    loop {
        let folder = parts.next().ok_or(MoveError::Interrupted)?;
        if folder == "all" {
            return Ok((found, more));
        }
        let mut number = || {
            Ok::<_, MoveError>(
                parts
                    .next()
                    .ok_or(MoveError::Interrupted)?
                    .trim()
                    .parse()
                    .ok(),
            )
        };
        let (not_pushed, changed, stashes) = (number()?, number()?, number()?);
        let mut remotes = Vec::new();
        loop {
            let part = parts.next().ok_or(MoveError::Interrupted)?;
            if part == "end" {
                break;
            }
            if let Some((key, address)) = part.split_once('\n') {
                let name = key
                    .strip_prefix("remote.")
                    .and_then(|key| key.strip_suffix(".url"))
                    .unwrap_or("");
                // A name can be an address too, with everything that is in it.
                let name = if name.contains(['/', '@', ':']) || is_opaque(name) {
                    ""
                } else {
                    name
                };
                remotes.push(Remote {
                    name: shown(name, 100),
                    address: without_secrets(address),
                });
            }
        }
        if found.len() < MOST_REPOSITORIES {
            found.push(Repository {
                folder: shown(folder, 300),
                remotes,
                not_pushed,
                changed,
                stashes,
            });
        } else {
            more += 1;
        }
    }
}

/// The address of a remote, put together anew from the parts that are known
/// to be none of user, password, token.
pub fn without_secrets(address: &str) -> Option<String> {
    let is_path = |path: &str| {
        path.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '~' | '+' | '-'))
            // Some services take a token as a folder.
            && !path.split('/').any(is_opaque)
    };
    let is_host = |host: &str| {
        !host.is_empty()
            && host.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':' | '_')
            })
    };
    if address.contains("://") {
        let url = url::Url::parse(address).ok()?;
        let host = url.host_str().filter(|host| is_host(host))?;
        // Another address in the path (a proxy) can have a password of its own.
        if !matches!(url.scheme(), "https" | "http" | "ssh" | "git") || !is_path(url.path()) {
            return None;
        }
        let port = url
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        return Some(format!("{}://{}{}{}", url.scheme(), host, port, url.path()));
    }
    // `git@host:path`, as SSH has it. A local folder has no meaning elsewhere.
    let (host, path) = address.split_once(':')?;
    let (user, host) = host.rsplit_once('@').unwrap_or(("", host));
    if !is_host(host) || host.len() < 2 || path.is_empty() || !is_path(path) {
        return None;
    }
    let user = if user == "git" { "git@" } else { "" };
    Some(format!("{user}{host}:{path}"))
}
