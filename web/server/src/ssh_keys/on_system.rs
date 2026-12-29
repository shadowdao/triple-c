//! How the keys get onto a system.
//!
//! Each is a file, in memory only: a shell on the system writes them before each terminal
//! starts, exactly those that its owner may use then. So one that was withdrawn is gone with
//! the next terminal. Nothing in `~/.ssh` is read or changed.
//!
//! `ssh` learns of them from a file in `/etc/ssh/ssh_config.d`, which has nothing secret and
//! stays after a restart. By then the keys are gone, and anybody on the system can make a
//! folder of that name, so it looks each time whether that is the user's own.
//!
//! **What a key says of its hosts holds for these alone.** The host keys of each are a file of
//! its own, which `ssh` reads for the hosts of that key. Where several keys are for a host, it
//! reads those of all of them: it signs in with whichever the server takes, so there is no
//! telling them apart. Nor can it tell the user's own keys from these at such a host, and one
//! host key that fits is enough, whatever else the user knows of the host.

use std::cmp::Reverse;
use std::fmt::{self, Write};

use uuid::Uuid;
use zeroize::Zeroizing;

use super::choice::covers;
use super::hosts::KNOWN_HOSTS;
use super::SshKey;
use crate::agent::{AgentClient, AgentError};
use crate::terminals;

const FOLDER: &str = "/dev/shm/triple-c-keys";

/// Holds a key. Nobody may name a variable like these in a secret.
const KEY: &str = "TRIPLE_C_SSH_KEY_";
const CONFIG: &str = "TRIPLE_C_SSH_CONFIG";
/// Holds the host keys that everybody knows, and with a number those of a key.
const KNOWN: &str = "TRIPLE_C_KNOWN_HOSTS";

/// The longest that the configuration can be. One variable can have 128 KiB.
const MAX_CONFIG: usize = 120 * 1024;

/// Writes the keys, or removes them.
const WRITE: &str = include_str!("write.sh");
/// Tells `ssh`, as root.
const CONFIGURE: &str = include_str!("configure.sh");

const NOT_WRITTEN: &str = "the SSH keys could not be put in place: /dev/shm/triple-c-keys on the \
                           system cannot be written, or belongs to another account there";
const NOT_CONFIGURED: &str = "ssh does not know of the SSH keys: /etc/ssh on the system cannot be \
                              written";
const OLD_STAY: &str = "ssh does not know of the SSH keys as they are now: /etc/ssh on the system \
                        cannot be written, so the hosts and the host keys from before still hold; \
                        repair it or rebuild the system, and open another terminal";
const NOT_ROOT: &str = "ssh does not know of the SSH keys: this service is not allowed to act as \
                        root on the system";
const NO_SSH: &str = "the SSH keys are of no use: there is no ssh on the system";
const TOO_LONG: &str = "ssh does not know of the SSH keys: together they are for too many hosts";
const NOT_INCLUDED: &str = "ssh does not know of the SSH keys: /etc/ssh/ssh_config on the system \
                            cannot be read, or does not include /etc/ssh/ssh_config.d/*.conf; \
                            repair it or rebuild the system, and open another terminal";

/// A key that a system is given.
pub struct KeyFile {
    /// Has only small letters, digits and hyphens.
    name: String,
    key: Box<SshKey>,
}

impl fmt::Debug for KeyFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyFile")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl KeyFile {
    /// Of the secret with this ID and name. The file is called after both: people see it in
    /// what `ssh` says, and two secrets can have the same name.
    pub fn new(secret: Uuid, called: &str, key: Box<SshKey>) -> KeyFile {
        let mut name = String::new();
        for c in called.chars() {
            match c.is_ascii_alphanumeric() {
                true => name.push(c.to_ascii_lowercase()),
                false if !name.is_empty() && !name.ends_with('-') => name.push('-'),
                false => {}
            }
            if name.len() == 32 {
                break;
            }
        }
        let id = secret.simple().to_string();
        let name = match name.trim_end_matches('-') {
            "" => format!("key-{}", &id[..8]),
            name => format!("{name}-{}", &id[..8]),
        };
        KeyFile { name, key }
    }

    /// The variable with that number for one of its files: the name, a line break, and what is
    /// in it.
    fn variable(&self, variable: &str, number: usize, file: &str) -> Zeroizing<String> {
        let length = variable.len() + 8 + self.name.len() + file.len();
        let mut text = Zeroizing::new(String::with_capacity(length));
        writeln!(text, "{variable}{number}={}", self.name).expect("a text takes all");
        text.push_str(file);
        text
    }

    /// Its hosts in small letters, as `ssh` compares them for a "Match".
    fn hosts(&self) -> impl Iterator<Item = String> + '_ {
        let names = self.key.hosts().names().iter();
        names.map(|name| name.to_ascii_lowercase())
    }

    fn has_host_keys(&self) -> bool {
        !self.key.hosts().keys().is_empty()
    }
}

/// About how much a key adds to the variables of [`sync`].
pub(crate) fn size(key: &SshKey) -> usize {
    let hosts = key.hosts();
    let names: usize = hosts.names().iter().map(|name| 3 * (name.len() + 1)).sum();
    let lines: usize = hosts.keys().iter().map(|line| line.len() + 1).sum();
    key.file().len() + names + lines + 512
}

/// Makes `keys` all that the system has from this service. Says why if `ssh` does not have
/// them: a terminal can start without. It fails if older ones may still be there, or what they
/// say of their hosts.
pub async fn sync(
    agent: &AgentClient,
    keys: &[KeyFile],
) -> Result<Option<&'static str>, AgentError> {
    let each = keys.iter().zip(1..);
    let variables = each.map(|(key, number)| key.variable(KEY, number, &key.key.file()));
    let variables: Vec<_> = variables.collect();
    let command = ["sh", "-c", WRITE, "triple-c-keys"].map(String::from);
    let done = terminals::run(agent, command.to_vec(), &variables).await?;
    drop(variables);
    let problem = match done.exit_code {
        0 => None,
        6 => Some(NOT_WRITTEN),
        _ => return Err(AgentError::OldKeys),
    };
    if keys.is_empty() && done.stdout.is_empty() {
        return Ok(problem);
    }
    // Also if they could not be written: it has more than the keys.
    let told = configure(agent, keys).await?;
    let says = |word: &[u8]| done.stdout.split(|byte| *byte == b'\n').any(|l| l == word);
    if !told.is_old_gone && says(b"withdrawn") {
        return Err(AgentError::OldHosts);
    }
    if !told.is_old_gone && says(b"read") {
        return Ok(Some(OLD_STAY));
    }
    // Without keys, what is left is nothing that "ssh" reads.
    Ok(problem.or(told.problem.filter(|_| !keys.is_empty())))
}

/// What became of telling `ssh`.
struct Told {
    problem: Option<&'static str>,
    /// Whether it certainly reads nothing of keys from before.
    is_old_gone: bool,
}

async fn configure(agent: &AgentClient, keys: &[KeyFile]) -> Result<Told, AgentError> {
    let config = config(keys);
    if config.len() > MAX_CONFIG {
        // What is there now is for other keys.
        let told = Box::pin(configure(agent, &[])).await?;
        return Ok(Told {
            problem: Some(TOO_LONG),
            ..told
        });
    }
    let mut variables = vec![Zeroizing::new(format!("{CONFIG}={config}"))];
    if !keys.is_empty() {
        variables.push(Zeroizing::new(format!("{KNOWN}={KNOWN_HOSTS}")));
    }
    for (key, number) in keys.iter().filter(|key| key.has_host_keys()).zip(1..) {
        let lines = key.key.hosts().keys().join("\n") + "\n";
        variables.push(key.variable(&format!("{KNOWN}_"), number, &lines));
    }
    // Any that begins with "*." has names below it.
    let host = keys.first().and_then(|key| key.hosts().next());
    let host = host.map_or(String::new(), |host| host.replace('*', "x"));
    // With its path: the user can put another one before it.
    let command = ["/bin/sh", "-c", CONFIGURE, "triple-c-ssh", &host].map(String::from);
    let done = terminals::run_as_root(agent, command.to_vec(), &variables).await;
    let (problem, is_old_gone) = match done.map(|done| done.exit_code) {
        Ok(0) => (None, true),
        Ok(3) => (Some(NOT_CONFIGURED), true),
        Ok(5) => (Some(NO_SSH), true),
        Ok(7) => (Some(NOT_INCLUDED), true),
        Ok(_) => (Some(NOT_CONFIGURED), false),
        Err(AgentError::Refused(_)) => (Some(NOT_ROOT), false),
        // No terminal would start either.
        Err(error) if error.is_out_of_reach() => return Err(error),
        Err(_) => (Some(NOT_CONFIGURED), false),
    };
    Ok(Told {
        problem,
        is_old_gone,
    })
}

/// The file for `/etc/ssh/ssh_config.d`, empty without keys. A host has no signs that mean
/// something here: see [`super::Hosts`].
fn config(keys: &[KeyFile]) -> String {
    let mut text = String::new();
    if keys.is_empty() {
        return text;
    }
    text.push_str(
        "# Of the web service of Triple-C, which writes this again when a terminal opens.\n",
    );
    for key in keys {
        text.push_str(&format!(
            "Match originalhost {} exec \"test -O {FOLDER} && test ! -L {FOLDER}\"\n  \
             IdentityFile {FOLDER}/{}\n",
            key.hosts().collect::<Vec<_>>().join(","),
            key.name
        ));
    }
    let mut hosts: Vec<String> = keys.iter().flat_map(KeyFile::hosts).collect();
    // Of several "GlobalKnownHostsFile" the first counts. So a host is before each pattern that
    // it is below, and then all keys that are for a name are also for what it is found by here.
    hosts.sort_by_cached_key(|host| {
        (
            host.starts_with('*'),
            Reverse(host.len()),
            known_by(host, keys),
            host.clone(),
        )
    });
    hosts.dedup();
    // After all of the above, so that ours come first. "ssh" forgets the usual names once
    // another one is there.
    text.push_str(&format!(
        "Match originalhost {}\n  \
         IdentityFile ~/.ssh/id_ed25519\n  \
         IdentityFile ~/.ssh/id_ecdsa\n  \
         IdentityFile ~/.ssh/id_rsa\n",
        hosts.join(",")
    ));
    for same in hosts.chunk_by(|one, other| known_by(one, keys) == known_by(other, keys)) {
        text.push_str(&format!(
            "Match originalhost {}\n  GlobalKnownHostsFile /etc/ssh/ssh_known_hosts \
             /etc/ssh/ssh_known_hosts2 /etc/ssh/triple-c_known_hosts",
            same.join(",")
        ));
        for name in known_by(&same[0], keys) {
            text.push_str(&format!(" /etc/ssh/triple-c_known_hosts.d/{name}"));
        }
        text.push('\n');
    }
    text
}

/// The names of the keys that are for this host or pattern and have host keys.
fn known_by<'a>(host: &str, keys: &'a [KeyFile]) -> Vec<&'a str> {
    let is_for = |key: &&KeyFile| key.hosts().any(|pattern| covers(&pattern, host));
    let keys = keys.iter().filter(|key| key.has_host_keys());
    keys.filter(is_for).map(|key| &*key.name).collect()
}

#[cfg(test)]
mod tests {
    use ssh_key::private::Ed25519Keypair;
    use ssh_key::PrivateKey;

    use super::super::pair::Pair;
    use super::super::Hosts;
    use super::*;

    fn key(hosts: &[&str], host_keys: &str) -> Box<SshKey> {
        let hosts = hosts.iter().map(|host| host.to_string()).collect();
        Box::new(SshKey {
            key: Pair::of(&PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]))).unwrap(),
            hosts: Hosts::checked(hosts, host_keys).unwrap(),
            is_made_here: true,
        })
    }

    #[test]
    fn a_file_is_called_after_its_secret_in_plain_signs() {
        let id: Uuid = "01234567-89ab-cdef-0123-456789abcdef".parse().unwrap();
        let long = "a".repeat(40);
        for (called, name) in [
            ("work", "work-01234567"),
            ("My Work (new)", "my-work-new-01234567"),
            ("../../etc/passwd", "etc-passwd-01234567"),
            ("a\nProxyCommand x", "a-proxycommand-x-01234567"),
            ("\u{fc}\u{2028}", "key-01234567"),
            (&long, &format!("{}-01234567", &long[..32])),
        ] {
            assert_eq!(KeyFile::new(id, called, key(&["box"], "")).name, name);
        }
    }

    #[test]
    fn debug_hides_the_key() {
        let one = KeyFile::new(Uuid::nil(), "work", key(&["box"], ""));
        let debug = format!("{one:?} {one:#?}");
        assert!(debug.contains("work-00000000"), "{debug}");
        let file = one.key.file();
        // Of the lines between the first and the last.
        assert!(!file.lines().any(|line| debug.contains(&line[..20])));
    }

    /// A host key of `names`.
    fn line(names: &str) -> String {
        let (_, key) = KNOWN_HOSTS.lines().next().unwrap().split_once(' ').unwrap();
        format!("{names} {key}")
    }

    #[test]
    fn a_configuration_has_ours_first_then_the_usual_names() {
        let id = Uuid::nil();
        let keys = [
            KeyFile::new(id, "One", key(&["Git.example.com", "*.lan"], "")),
            KeyFile::new(id, "two", key(&["2001:db8::1"], &line("2001:db8::1"))),
        ];
        let ours =
            "exec \"test -O /dev/shm/triple-c-keys && test ! -L /dev/shm/triple-c-keys\"\n  \
             IdentityFile /dev/shm/triple-c-keys";
        let known = "GlobalKnownHostsFile /etc/ssh/ssh_known_hosts /etc/ssh/ssh_known_hosts2 \
                     /etc/ssh/triple-c_known_hosts";
        let expected = format!(
            "Match originalhost git.example.com,*.lan {ours}/one-00000000\n\
             Match originalhost 2001:db8::1 {ours}/two-00000000\n\
             Match originalhost git.example.com,2001:db8::1,*.lan\n  \
             IdentityFile ~/.ssh/id_ed25519\n  IdentityFile ~/.ssh/id_ecdsa\n  \
             IdentityFile ~/.ssh/id_rsa\n\
             Match originalhost git.example.com\n  {known}\n\
             Match originalhost 2001:db8::1\n  \
             {known} /etc/ssh/triple-c_known_hosts.d/two-00000000\n\
             Match originalhost *.lan\n  {known}\n"
        );
        let text = config(&keys);
        let (first, rest) = text.split_once('\n').unwrap();
        assert!(first.starts_with("# "));
        assert_eq!(rest, expected);
        assert_eq!(config(&[]), "");
    }

    /// What `ssh` would read for a name: the first that fits.
    fn read_for(text: &str, name: &str) -> String {
        let blocks = text.split("Match originalhost ").skip(1);
        let mut blocks = blocks.filter(|block| block.contains("GlobalKnown"));
        let found = blocks.find(|block| {
            let hosts = block.lines().next().unwrap();
            hosts.split(',').any(|host| covers(host, name))
        });
        let files = found.map_or("", |block| block.trim_end());
        let of_keys = files
            .split(' ')
            .filter_map(|file| file.split_once("hosts.d/"));
        let names = of_keys.map(|(_, name)| name.split('-').next().unwrap());
        names.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_host_is_known_by_the_keys_that_are_for_it_and_no_other() {
        let of = |name: &str, hosts: &[&str]| {
            KeyFile::new(Uuid::nil(), name, key(hosts, &line(hosts[0])))
        };
        let keys = [
            of("wide", &["*.Example.com"]),
            of("zone", &["*.lan.example.com", "box"]),
            of("one", &["a.lan.example.com", "git.example.com"]),
            of("same", &["Git.example.com", "*.example.com"]),
            KeyFile::new(Uuid::nil(), "none", key(&["box", "*.org"], "")),
            of("net", &["*.net"]),
            of("tiny", &["a.net"]),
        ];
        let text = config(&keys);
        for (name, expected) in [
            ("a.lan.example.com", "wide zone one same"),
            ("b.lan.example.com", "wide zone same"),
            ("git.example.com", "wide one same"),
            ("x.example.com", "wide same"),
            ("box", "zone"),
            ("x.org", ""),
            // As long as the pattern.
            ("a.net", "net tiny"),
            ("b.net", "net"),
            ("example.com", ""),
        ] {
            assert_eq!(read_for(&text, name), expected, "{name}");
        }
    }

    #[test]
    fn the_size_is_never_too_small() {
        let name = "A".repeat(63) + "." + &"B".repeat(63);
        let one = KeyFile::new(Uuid::nil(), &name, key(&[&name], &line(&name)));
        let size = size(&one.key);
        let file = one.key.file();
        let known = one.key.hosts().keys().join("\n");
        let keys = [one];
        let of_key = |text: &str| keys[0].variable(KNOWN, 1, text).len();
        let texts = of_key(&file) + of_key(&known) + config(&keys).len();
        // What there is once, however many keys there are.
        assert!(size + 400 > texts, "{size} {texts}");
    }
}
