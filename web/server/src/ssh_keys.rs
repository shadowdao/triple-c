//! SSH keys that systems sign in with elsewhere: at a git host, or on a server. They are a
//! kind of secret, [`crate::secrets::SecretValue::SshKey`].
//!
//! **The private half is received or made here, and never shown**: no response, error,
//! activity entry or line of the log holds any of it, nor of a passphrase. So an error of
//! what reads keys is not passed on. The public half is always worked out from the
//! private one.

use std::fmt;
use std::time::Duration;

use anyhow::anyhow;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use ssh_key::{Algorithm, HashAlg, PublicKey};
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::ApiError;
use crate::memory::{NoPlace, Places, Taken};

mod choice;
mod hosts;
pub mod on_system;
mod pair;
mod read;

pub use choice::{is_wider, servers};
pub use hosts::{Hosts, MOST_HOSTS};
use pair::Pair;
pub use read::MOST_ROUNDS;

/// The most keys that a system is given. A server refuses whoever offers too many, and
/// each has to be written before a terminal opens.
pub const MOST_ON_A_SYSTEM: usize = 20;

/// How many keys are read at once: unlocking one takes a processor for up to a second or two.
const MOST_READ: usize = 2;
/// How long one waits for that.
const WAIT: Duration = Duration::from_secs(10);

/// A private key without a passphrase and without the comment that it came with, which is
/// often somebody's name, and the hosts that it is for.
pub struct SshKey {
    key: Pair,
    hosts: Hosts,
    is_made_here: bool,
}

/// It shows nothing.
impl fmt::Debug for SshKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SshKey(<redacted>)")
    }
}

/// What a request says of a key. Like the kinds of [`crate::secrets::SecretValue`] it has no
/// `Debug` and no `Serialize`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    /// The file, in the format of OpenSSH.
    private_key: Option<Zeroizing<String>>,
    /// Used once, to unlock that. It is not kept.
    passphrase: Option<Zeroizing<String>>,
    /// Whether one is to be made here instead.
    #[serde(default)]
    make: bool,
    #[serde(default, deserialize_with = "hosts::one_too_many")]
    hosts: Option<Vec<String>>,
    /// Lines as in a `known_hosts` file.
    host_keys: Option<String>,
}

/// A key without its hosts, which [`Wanted::hosts`] may still leave open.
pub struct NewKey {
    key: Pair,
    is_made_here: bool,
}

/// [`Given`], once its key was read or made.
pub struct Wanted {
    /// `None` leaves the one that there is.
    pub key: Option<NewKey>,
    /// `None` leaves those that there are. The same is so for the next.
    hosts: Option<Vec<String>>,
    host_keys: Option<String>,
}

/// The room for keys that are read. One at a time for each user or API token.
pub struct Reading {
    places: Places,
    wait: Duration,
}

/// The place of whoever has a key read, until it is dropped.
pub struct Place(#[allow(dead_code)] Taken);

impl Default for Reading {
    fn default() -> Reading {
        Reading::with_wait(WAIT)
    }
}

impl Reading {
    /// Whoever comes in vain waits for so long.
    pub fn with_wait(wait: Duration) -> Reading {
        let places = Places::new(MOST_READ, 1);
        Reading { places, wait }
    }

    /// `whose` is the user or the API token that asks.
    pub async fn place(&self, whose: Uuid) -> Result<Place, NoPlace> {
        let end = Instant::now() + self.wait;
        self.places.of(whose).wait_until(end).await.map(Place)
    }
}

/// Why a key was not read.
pub enum NotRead {
    /// There was no place in time.
    NoPlace(NoPlace),
    Refused(ApiError),
}

impl From<ApiError> for NotRead {
    fn from(error: ApiError) -> NotRead {
        NotRead::Refused(error)
    }
}

impl Given {
    /// Whether it has a key to be read, which takes time.
    pub fn is_to_be_read(&self) -> bool {
        self.private_key.is_some()
    }

    /// Reads or makes the key. `whose` is the user or the API token that asks.
    pub async fn read(self, room: &Reading, whose: Uuid) -> Result<Wanted, NotRead> {
        let key = match (self.private_key, self.make) {
            (Some(_), true) => {
                return Err(invalid("give a private_key or let one be made, not both").into());
            }
            (Some(file), false) => {
                read::check_size(&file, self.passphrase.as_ref())?;
                let place = room.place(whose).await.map_err(NotRead::NoPlace)?;
                let read = tokio::task::spawn_blocking(move || {
                    // Also if nobody waits for the answer any more.
                    let _place = place;
                    read::read(&file, self.passphrase.as_ref())
                });
                // Why not is left out: it could say what was being read.
                let key = read.await;
                let key = key.map_err(|_| anyhow!("an SSH key was not read to the end"));
                Some(NewKey {
                    key: key.map_err(ApiError::from)??,
                    is_made_here: false,
                })
            }
            (None, true) => Some(NewKey {
                key: read::make().map_err(ApiError::from)?,
                is_made_here: true,
            }),
            (None, false) => None,
        };
        Ok(Wanted {
            key,
            hosts: self.hosts,
            host_keys: self.host_keys,
        })
    }
}

impl Wanted {
    /// Whether something of what there was stays, so that [`Wanted::instead_of`] needs it.
    pub fn leaves_something(&self) -> bool {
        self.key.is_none() || self.hosts.is_none() || self.host_keys.is_none()
    }

    /// The first key of a secret. Without host keys there are none.
    pub fn whole(self) -> Result<SshKey, ApiError> {
        let Some(NewKey { key, is_made_here }) = self.key else {
            return Err(invalid(
                "an SSH key needs its private_key, or \"make\": true for a new one",
            ));
        };
        let hosts = self.hosts.unwrap_or_default();
        Ok(SshKey {
            key,
            hosts: Hosts::checked(hosts, self.host_keys.as_deref().unwrap_or_default())?,
            is_made_here,
        })
    }

    /// The same with what stays of `old`.
    pub fn instead_of(self, old: SshKey) -> Result<SshKey, ApiError> {
        let of_old = old.hosts;
        let host_keys = match self.host_keys {
            Some(lines) => lines,
            None => of_old.keys().join("\n"),
        };
        let hosts = self.hosts.unwrap_or_else(|| of_old.names().to_vec());
        let hosts = Hosts::checked(hosts, &host_keys)?;
        let (key, is_made_here) = match self.key {
            Some(new) => (new.key, new.is_made_here),
            None => (old.key, old.is_made_here),
        };
        Ok(SshKey {
            key,
            hosts,
            is_made_here,
        })
    }
}

impl SshKey {
    /// The private key as a file of OpenSSH. For systems alone.
    pub fn file(&self) -> Zeroizing<String> {
        self.key.file()
    }

    /// Which hosts it is for, and their keys.
    pub fn hosts(&self) -> &Hosts {
        &self.hosts
    }

    /// The part that is not secret, and is shown.
    pub(crate) fn meta(&self) -> Value {
        let public = self.key.public();
        let (kind, bits) = match public.key_data().algorithm() {
            Algorithm::Ed25519 => ("ed25519", 256),
            Algorithm::Ecdsa { curve } => ("ecdsa", read::bits(curve)),
            _ => {
                let modulus = public.key_data().rsa().map(|key| key.n().as_bytes());
                ("rsa", modulus.map_or(0, read::bits_of))
            }
        };
        let line = public.to_openssh().expect("a public key can be written");
        json!({
            "type": kind,
            "bits": bits,
            "public_key": line.trim_end(),
            "fingerprint": public.fingerprint(HashAlg::Sha256).to_string(),
            "hosts": self.hosts.names(),
            "host_keys": self.hosts.keys(),
            "made_here": self.is_made_here,
        })
    }

    /// The private key in one line, as it is sealed: a line break would have JSON copy it
    /// to where nobody clears it.
    pub(crate) fn sealed_form(&self) -> (Zeroizing<String>, bool) {
        let bytes = self.key.bytes();
        let length = base64::encoded_len(bytes.len(), true).expect("a key is short");
        let mut line = Zeroizing::new(String::with_capacity(length));
        STANDARD.encode_string(bytes, &mut line);
        (line, self.is_made_here)
    }

    /// `None` if this is not what was sealed.
    pub(crate) fn from_sealed(
        line: &str,
        hosts: Vec<String>,
        host_keys: Vec<String>,
        is_made_here: bool,
    ) -> Option<SshKey> {
        Some(SshKey {
            key: Pair::from_bytes(read::decoded(line)?)?,
            hosts: Hosts::as_sealed(hosts, host_keys),
            is_made_here,
        })
    }
}

/// What an activity entry says of a key with this metadata. Of public keys, also those of
/// hosts, it has the fingerprints: it stays for a year.
pub fn for_activity(meta: &Value) -> Value {
    let lines = meta["host_keys"].as_array().into_iter().flatten();
    let lines = lines.filter_map(Value::as_str).filter_map(|line| {
        let (names, key) = line.split_once(' ')?;
        let key = PublicKey::from_openssh(key).ok()?;
        Some(format!("{names} {}", key.fingerprint(HashAlg::Sha256)))
    });
    let lines: Vec<String> = lines.collect();
    json!({
        "type": meta["type"],
        "bits": meta["bits"],
        "fingerprint": meta["fingerprint"],
        "hosts": meta["hosts"],
        "host_keys": lines,
        "made_here": meta["made_here"],
    })
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::Invalid(message.into())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use ssh_key::private::Ed25519Keypair;
    use ssh_key::PrivateKey;

    use super::*;
    use crate::secrets::SecretValue;

    /// Whoever comes in vain hears after ten seconds whose fault it is.
    #[tokio::test(start_paused = true)]
    async fn two_keys_are_read_at_a_time_and_one_of_a_user() {
        let room = Reading::default();
        let [ann, bob, carol] = [(); 3].map(|()| Uuid::new_v4());
        // Nothing of a key, so that no time is spent on it.
        let read = async |whose: Uuid| {
            let given = json!({ "private_key": "x", "hosts": ["box"] });
            let given: Given = serde_json::from_value(given).unwrap();
            let begun = Instant::now();
            let why = match given.read(&room, whose).await {
                Err(NotRead::NoPlace(why)) => {
                    assert!(begun.elapsed() >= WAIT);
                    Some(why)
                }
                Err(NotRead::Refused(_)) => None,
                Ok(_) => panic!("it was read"),
            };
            why.map(|why| matches!(why, NoPlace::OfUser))
        };
        let of_ann = room.place(ann).await.ok().unwrap();
        assert_eq!(read(ann).await, Some(true));
        assert_eq!(read(bob).await, None);
        let of_bob = room.place(bob).await.ok().unwrap();
        assert_eq!(read(carol).await, Some(false));
        drop(of_ann);
        assert_eq!(read(carol).await, None);
        assert_eq!(read(ann).await, None);
        drop(of_bob);
    }

    /// Hundreds of thousands fit into a body.
    #[test]
    fn of_too_many_hosts_only_one_too_many_is_kept() {
        let given = json!({ "make": true, "hosts": vec!["a"; 100_000] });
        let given: Given = serde_json::from_str(&given.to_string()).unwrap();
        assert_eq!(given.hosts.unwrap().len(), MOST_HOSTS + 1);
    }

    /// Those that are in databases have to be read for ever.
    #[test]
    fn the_sealed_form_is_fixed() {
        let key: PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
        let line = PublicKey::from(&key).to_openssh().unwrap();
        let hosts = vec!["box".to_owned()];
        let key = SshKey {
            hosts: Hosts::checked(hosts, &format!("box {line}")).unwrap(),
            key: Pair::of(&key).unwrap(),
            is_made_here: true,
        };
        let one = SecretValue::SshKey(Box::new(key));
        let sealed = String::from_utf8(one.to_json().to_vec()).unwrap();
        let begin = r#"{"ssh_key":{"key":"b3BlbnNzaC1rZXktdjEA"#;
        let end = r#"","hosts":["box"],"host_keys":["box LINE"],"made_here":true}}"#;
        assert!(sealed.starts_with(begin), "{sealed}");
        assert!(sealed.ends_with(&end.replace("LINE", &line)), "{sealed}");
        assert!(!sealed.contains('\\'), "{sealed}");
        let again = SecretValue::from_json(sealed.as_bytes()).unwrap();
        assert_eq!(*again.to_json(), *one.to_json());
        assert_eq!(again.meta(), one.meta());
        for damaged in [
            sealed.replace("b3BlbnNzaC1rZXktdjEA", "b3BlbnNzaC1rZXktdjEB"),
            sealed.replace("b3Blb", "b3Bl*"),
            sealed.replace("\"made_here\"", "\"made\""),
        ] {
            assert!(SecretValue::from_json(damaged.as_bytes()).is_none());
        }
        // A request has it in another way.
        assert!(serde_json::from_str::<SecretValue>(&sealed).is_err());
    }
}
