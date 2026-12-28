//! Encryption of stored secrets: AES-256-GCM under the master key.
//!
//! A sealed value is one version byte, a random 12-byte nonce, then the
//! ciphertext and its tag. The context it was sealed for is authenticated but
//! not stored, so a value moved to another row does not open there.

use std::fmt;

use aes_gcm::aead::{Aead, Generate, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use anyhow::{anyhow, bail, Context, Result};
use sqlx::PgPool;
use zeroize::Zeroizing;

const VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
/// The context and value of the `key_check` row.
const CHECK_CONTEXT: &str = "key_check";
const CHECK_VALUE: &[u8] = b"triple-c-web";

/// Seals and opens secrets. It holds the key, so it has no `Debug`.
pub struct Sealer(Aes256Gcm);

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    /// Sealed in a format this build does not know.
    UnknownVersion,
    /// Another key or context, or the bytes were damaged; which is not said.
    Unopenable,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            OpenError::UnknownVersion => "sealed value has an unknown version",
            OpenError::Unopenable => "sealed value cannot be opened",
        })
    }
}

impl std::error::Error for OpenError {}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Sealer {
        Sealer(Aes256Gcm::new(key.into()))
    }

    /// Seals `plain` so that it opens only with the same `context`.
    ///
    /// # Panics
    /// If the operating system gives no random bytes, or `plain` is beyond the
    /// cipher's limit of about 64 GiB.
    pub fn seal(&self, context: &str, plain: &[u8]) -> Vec<u8> {
        let nonce = Nonce::generate();
        let payload = Payload {
            msg: plain,
            aad: context.as_bytes(),
        };
        let encrypted = self
            .0
            .encrypt(&nonce, payload)
            .expect("the value is too large to encrypt");
        [&[VERSION][..], &nonce, &encrypted].concat()
    }

    pub fn open(&self, context: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        let (&version, rest) = sealed.split_first().ok_or(OpenError::Unopenable)?;
        if version != VERSION {
            return Err(OpenError::UnknownVersion);
        }
        let (nonce, encrypted) = rest
            .split_first_chunk::<NONCE_LEN>()
            .ok_or(OpenError::Unopenable)?;
        let payload = Payload {
            msg: encrypted,
            aad: context.as_bytes(),
        };
        self.0
            .decrypt(nonce.into(), payload)
            .map(Zeroizing::new)
            .map_err(|_| OpenError::Unopenable)
    }
}

/// Refuses a key other than the one this database was first used with.
///
/// The first start stores a sealed value and later ones open it. An existing
/// row is never replaced, and none is made for a database that already holds
/// secrets, platforms, keys of backends or of voice services or the key for notifications, which are sealed too: they were sealed
/// under a key this one cannot be checked against.
pub async fn check_key(pool: &PgPool, sealer: &Sealer) -> Result<()> {
    // One statement, so that two first starts cannot both store their key.
    sqlx::query(
        "INSERT INTO key_check (id, sealed)
         SELECT 1, $1
         WHERE NOT EXISTS (SELECT 1 FROM secrets) AND NOT EXISTS (SELECT 1 FROM platforms)
             AND NOT EXISTS (SELECT 1 FROM backends WHERE sealed IS NOT NULL)
             AND NOT EXISTS (SELECT 1 FROM push_key)
             AND NOT EXISTS (SELECT 1 FROM voice_services WHERE sealed IS NOT NULL)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(sealer.seal(CHECK_CONTEXT, CHECK_VALUE))
    .execute(pool)
    .await
    .context("cannot store the key check")?;
    let stored: Option<Vec<u8>> = sqlx::query_scalar("SELECT sealed FROM key_check WHERE id = 1")
        .fetch_optional(pool)
        .await
        .context("cannot read the key check")?;
    let Some(stored) = stored else {
        bail!(
            "the database has secrets but no key check, so TCW_MASTER_KEY cannot be verified; \
             restore the key_check row from a backup"
        );
    };
    match sealer.open(CHECK_CONTEXT, &stored) {
        Ok(_) => Ok(()),
        Err(OpenError::Unopenable) => Err(anyhow!("TCW_MASTER_KEY does not match this database")),
        Err(e @ OpenError::UnknownVersion) => Err(anyhow!(e).context("cannot use the key check")),
    }
}

#[cfg(test)]
mod tests {
    use base64::{engine::general_purpose::STANDARD, Engine};

    use super::*;

    const PLAIN: &[u8] = b"sk-ant-s3cret-value";

    fn sealer() -> Sealer {
        Sealer::new(&[7; 32])
    }

    #[test]
    fn round_trips() {
        for plain in [PLAIN, b""] {
            let sealed = sealer().seal("secret:a", plain);
            // Version, nonce, ciphertext, tag.
            assert_eq!(sealed.len(), 1 + 12 + plain.len() + 16);
            assert_eq!(sealed[0], 1);
            assert_eq!(*sealer().open("secret:a", &sealed).unwrap(), plain);
        }
    }

    #[test]
    fn same_input_seals_differently() {
        let first = sealer().seal("secret:a", PLAIN);
        let second = sealer().seal("secret:a", PLAIN);
        assert_ne!(first[1..13], second[1..13], "the nonce was reused");
        assert_ne!(first[13..], second[13..]);
    }

    #[test]
    fn wrong_context_fails() {
        let sealed = sealer().seal("secret:a", PLAIN);
        let error = sealer().open("secret:b", &sealed).unwrap_err();
        assert_eq!(error, OpenError::Unopenable);
    }

    #[test]
    fn wrong_key_fails() {
        let sealed = sealer().seal("secret:a", PLAIN);
        let error = Sealer::new(&[8; 32]).open("secret:a", &sealed).unwrap_err();
        assert_eq!(error, OpenError::Unopenable);
    }

    #[test]
    fn any_flipped_byte_fails() {
        let sealed = sealer().seal("secret:a", PLAIN);
        for position in 0..sealed.len() {
            let mut damaged = sealed.clone();
            damaged[position] ^= 1;
            assert!(
                sealer().open("secret:a", &damaged).is_err(),
                "byte {position}"
            );
        }
    }

    #[test]
    fn truncated_values_fail() {
        let sealed = sealer().seal("secret:a", PLAIN);
        for len in 0..sealed.len() {
            let error = sealer().open("secret:a", &sealed[..len]).unwrap_err();
            assert_eq!(error, OpenError::Unopenable, "length {len}");
        }
    }

    #[test]
    fn unknown_version_fails() {
        let mut sealed = sealer().seal("secret:a", PLAIN);
        sealed[0] = 2;
        let error = sealer().open("secret:a", &sealed).unwrap_err();
        assert_eq!(error, OpenError::UnknownVersion);
    }

    /// Values already in databases must keep opening. This one was not made
    /// by this crate but by Node 22's `crypto.createCipheriv("aes-256-gcm")`:
    /// key bytes 00..1f, nonce a0..ab, additional data `secret:a`, then
    /// base64 of 01, nonce, ciphertext, tag.
    #[test]
    fn opens_a_value_sealed_by_another_implementation() {
        let key = std::array::from_fn(|i| i as u8);
        let sealed = STANDARD
            .decode("AaChoqOkpaanqKmqq5V9HUEgryLaDhbipG8fsrsBk4q4bxyNHwPuRfTBBjwC")
            .unwrap();
        let plain = Sealer::new(&key).open("secret:a", &sealed).unwrap();
        assert_eq!(*plain, b"sealed elsewhere");
    }
}
