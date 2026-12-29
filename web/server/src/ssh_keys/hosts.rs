//! Which hosts a key is for, and by which keys these are known.
//!
//! **Both become lines of files that `ssh` reads.** So a host has only signs that mean
//! nothing there, and of a line with a host key nothing is taken over as it came: it is
//! written anew from what was understood.

use std::fmt;
use std::net::Ipv6Addr;

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::Deserializer;
use ssh_key::{Algorithm, PublicKey};

use super::invalid;
use crate::error::ApiError;

/// The most hosts of a key.
pub const MOST_HOSTS: usize = 20;
/// The most that the lines with host keys can be together, line breaks included. A list has
/// all of them.
const MAX_KEYS: usize = 4 * 1024;
/// The same before comments and empty lines are left out.
const MAX_TEXT: usize = 16 * 1024;

/// Host keys that everybody knows, and that each system with an SSH key gets. Each is from what
/// the company publishes, over HTTPS and never from a connection to the host itself. **To be
/// compared again before each release**: GitHub has changed one before.
///
/// - GitHub: `ssh_keys` in <https://api.github.com/meta>, the same as in
///   <https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/githubs-ssh-key-fingerprints>
/// - GitLab.com: "SSH known_hosts entries" in <https://docs.gitlab.com/user/gitlab_com/>. It has
///   one more of a type that `ssh` 10.2 does not know.
/// - Bitbucket: <https://bitbucket.org/site/ssh>. The fingerprints are in
///   <https://support.atlassian.com/bitbucket-cloud/docs/configure-ssh-and-two-step-verification/>
///
/// They have the same keys at the names for port 443, for whoever is behind a firewall:
///
/// - GitHub: <https://docs.github.com/en/authentication/troubleshooting-ssh/using-ssh-over-the-https-port>
///   shows the same fingerprint for `[ssh.github.com]:443`.
/// - GitLab.com: `altssh.gitlab.com`, on the page above together with the keys.
/// - Bitbucket: <https://www.atlassian.com/blog/bitbucket/ssh-host-key-changes> takes the lines
///   above for `[altssh.bitbucket.org]:443`.
///
/// Read on 2026-12-29.
pub(super) const KNOWN_HOSTS: &str = include_str!("known_hosts");

/// Whose hosts these are. Nobody else has a name below them.
const KNOWN_DOMAINS: [&str; 3] = ["github.com", "gitlab.com", "bitbucket.org"];

/// The hosts of a key, at least one, and lines for a `known_hosts` file that name no others.
///
/// A name has only letters, digits, `.`, `-`, `_` and `:`, and never begins with a hyphen. One
/// can begin with `*.`. It is as it was typed, since `ssh` compares capitals too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    names: Vec<String>,
    keys: Vec<String>,
}

impl Hosts {
    /// The errors count from 1 and quote nothing: something else may have been pasted there.
    pub(super) fn checked(names: Vec<String>, keys: &str) -> Result<Hosts, ApiError> {
        if names.is_empty() || names.len() > MOST_HOSTS {
            return Err(invalid(format!(
                "an SSH key needs at least one host and can have {MOST_HOSTS}"
            )));
        }
        let mut hosts = Vec::with_capacity(names.len());
        for (index, name) in names.into_iter().enumerate() {
            if !is_host(&name) {
                return Err(invalid(format!(
                    "number {} of the hosts is none: it must be a name or an address as it is \
                     typed after \"ssh\", without a user, a port and brackets; a name can begin \
                     with *. for all below it",
                    index + 1
                )));
            }
            if !hosts.contains(&name) {
                hosts.push(name);
            }
        }
        let keys = host_keys(keys, &hosts)?;
        Ok(Hosts { names: hosts, keys })
    }

    /// Those that were checked before they were sealed.
    pub(super) fn as_sealed(names: Vec<String>, keys: Vec<String>) -> Hosts {
        Hosts { names, keys }
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Lines without comments and line breaks: names, type and key.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }
}

/// Keeps no more than one above [`MOST_HOSTS`], which is enough to refuse them: many short
/// ones would take more memory than is counted for a body.
pub(super) fn one_too_many<'de, D: Deserializer<'de>>(
    list: D,
) -> Result<Option<Vec<String>>, D::Error> {
    struct Bounded;
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of hosts")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
            let mut kept = Vec::new();
            while kept.len() <= MOST_HOSTS {
                match list.next_element()? {
                    Some(one) => kept.push(one),
                    None => return Ok(kept),
                }
            }
            while list.next_element::<IgnoredAny>()?.is_some() {}
            Ok(kept)
        }
    }
    list.deserialize_seq(Bounded).map(Some)
}

fn is_host(name: &str) -> bool {
    let below = name.strip_prefix("*.").unwrap_or(name);
    is_name(below) || name.parse::<Ipv6Addr>().is_ok()
}

/// Also an alias, which can have an underscore, and an IPv4 address.
fn is_name(name: &str) -> bool {
    let is_label = |label: &str| {
        let is_known = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
        (1..=63).contains(&label.len())
            && label.bytes().all(is_known)
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    name.len() <= 253 && name.split('.').all(is_label)
}

fn host_keys(text: &str, hosts: &[String]) -> Result<Vec<String>, ApiError> {
    let too_long = || {
        invalid(format!(
            "the host keys must be at most {} KiB",
            MAX_KEYS / 1024
        ))
    };
    if text.len() > MAX_TEXT {
        return Err(too_long());
    }
    let mut lines = Vec::new();
    let mut length = 0;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = host_key(line, hosts)
            .map_err(|why| invalid(format!("line {} of the host keys {why}", index + 1)))?;
        if lines.contains(&line) {
            continue;
        }
        length += line.len() + 1;
        if length > MAX_KEYS {
            return Err(too_long());
        }
        lines.push(line);
    }
    Ok(lines)
}

const NO_LINE: &str = "is none as in a known_hosts file: names, the type and the key";
const MARKER: &str = "begins with @, which is not supported: only keys of single hosts are";
const HASHED: &str = "has hidden names, which begin with |: get it with names that can be read, \
                      such as with \"ssh-keyscan HOST\"";
const NO_HOST: &str = "names something that is no host of this key: add that to its hosts, or \
                       take it out of the line";
const KNOWN: &str = "is for github.com, gitlab.com or bitbucket.org, a name below one of them, or \
                     a pattern that they are below: their keys are known already, so take it out";
const NO_KEY: &str = "has no public key of a host: Ed25519, ECDSA or RSA";

/// The line as it is written, or what is wrong with it.
fn host_key(line: &str, hosts: &[String]) -> Result<String, &'static str> {
    if line.starts_with('@') {
        return Err(MARKER);
    }
    let mut parts = line.split_whitespace();
    let (Some(names), Some(kind), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(NO_LINE);
    };
    if names.starts_with('|') {
        return Err(HASHED);
    }
    // It is for the whole system. Without this, a shared key could say for hosts that it is
    // not for by which key they are known.
    if !names.split(',').all(|name| is_of(name, hosts)) {
        return Err(NO_HOST);
    }
    // Else whoever manages a shared key could say how these are known.
    if names.split(',').any(is_for_known) {
        return Err(KNOWN);
    }
    let key = PublicKey::from_openssh(&format!("{kind} {key}")).map_err(|_| NO_KEY)?;
    let is_known = matches!(
        key.algorithm(),
        Algorithm::Ed25519 | Algorithm::Ecdsa { .. } | Algorithm::Rsa { .. }
    );
    let key = key.to_openssh().ok().filter(|_| is_known).ok_or(NO_KEY)?;
    // In small letters, as "ssh" looks for them.
    Ok(format!("{} {}", names.to_ascii_lowercase(), key.trim_end()))
}

/// A name of a line without the port that it can have, if that is one.
fn without_port(name: &str) -> Option<&str> {
    let Some(rest) = name.strip_prefix('[') else {
        return Some(name);
    };
    let (name, port) = rest.split_once("]:")?;
    is_port(port).then_some(name)
}

/// Whether this name of a line is one of [`KNOWN_DOMAINS`], below one, or a pattern that one is
/// below. On another port too.
fn is_for_known(name: &str) -> bool {
    let name = without_port(name).unwrap_or(name).to_ascii_lowercase();
    KNOWN_DOMAINS.iter().any(|domain| {
        let above = name.strip_suffix(domain);
        let is_below = above.is_some_and(|above| above.is_empty() || above.ends_with('.'));
        is_below
            || name
                .strip_prefix('*')
                .is_some_and(|end| domain.ends_with(end))
    })
}

/// Whether this name of a line, with or without a port, is one of the hosts or below one.
fn is_of(name: &str, hosts: &[String]) -> bool {
    let Some(name) = without_port(name) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    is_host(&name)
        && hosts.iter().any(|host| {
            let host = host.to_ascii_lowercase();
            let is_below = |end: &str| name.ends_with(end);
            name == host || host.strip_prefix('*').is_some_and(is_below)
        })
}

fn is_port(port: &str) -> bool {
    // `parse` alone would take a plus sign.
    port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use ssh_key::HashAlg;

    use super::*;

    /// The fingerprints are from what the companies publish too, beside the keys.
    #[test]
    fn the_known_hosts_are_whole() {
        let lines: Vec<_> = KNOWN_HOSTS
            .lines()
            .map(|l| l.split_once(' ').unwrap())
            .collect();
        let fingerprints = |host: &str| {
            let of_host = lines.iter().filter(|(name, _)| *name == host);
            let keys = of_host.map(|(_, key)| PublicKey::from_openssh(key).unwrap());
            let each = keys.map(|key| key.fingerprint(HashAlg::Sha256).to_string());
            each.collect::<Vec<_>>()
        };
        let github = [
            "SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU",
            "SHA256:p2QAMXNIC1TJYWeIOttrVc98/R1BUFWu3/LiyKgUfQM",
            "SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s",
        ];
        let gitlab = [
            "SHA256:eUXGGm1YGsMAS7vkcx6JOJdOGHPem5gQp4taiCfCLB8",
            "SHA256:HbW3g8zUjNSksFbqTiUWPWg2Bq1x8xdGUrliXFzSnUw",
            "SHA256:ROQFvPThGrW4RuWLoL9tq9I9zJ42fK4XywyRtbOz/EQ",
        ];
        assert_eq!(fingerprints("github.com"), github);
        assert_eq!(fingerprints("gitlab.com"), gitlab);
        let bitbucket = [
            "SHA256:ybgmFkzwOSotHTHLJgHO0QN8L0xErw6vd0VhFA9m3SM",
            "SHA256:FC73VB6C4OQLSCrjEayhMp9UMxS97caD/Yyi2bhW/J0",
            "SHA256:46OSHA1Rmj8E8ERTC6xkNcmGOw9oFxYr0WF6zWW8l1E",
        ];
        assert_eq!(fingerprints("[ssh.github.com]:443"), github);
        assert_eq!(fingerprints("[altssh.gitlab.com]:443"), gitlab);
        for host in [
            "bitbucket.org",
            "ssh.bitbucket.org",
            "[altssh.bitbucket.org]:443",
        ] {
            assert_eq!(fingerprints(host), bitbucket);
        }
        assert_eq!(lines.len(), 21);
    }
}
