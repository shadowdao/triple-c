//! The cryptography of notifications: what is in them can be read by the browser
//! alone (RFC 8291 with RFC 8188), and the push service sees which key they come
//! from (RFC 8292). The tests have the examples of these documents.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::Aes128Gcm;
use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde_json::json;
use sha2::Sha256;
use zeroize::Zeroizing;

/// The size of a record. There is one: whatever is sent is shorter.
const RECORD: u32 = 4096;
/// Salt, size of a record, and the sender's key with its length.
const HEADER: usize = 16 + 4 + 1 + 65;
/// What a text is filled up to, or a multiple of it: how long it is would say
/// something of the names in it.
const STEP: usize = 512;
/// The longest text.
pub(super) const LONGEST: usize = 6 * STEP - 1;
const _: () = assert!(HEADER + LONGEST + 1 + 16 < RECORD as usize);

/// What a proof of the sender is good for. Services take a day at most, and
/// Apple's wants no new one more often than every hour.
const GOOD_FOR: TimeDelta = TimeDelta::hours(12);
const RENEWED_BEFORE: TimeDelta = TimeDelta::hours(6);
/// For how many services one is kept.
const MOST_PROOFS: usize = 64;
/// Whom a push service could turn to, which it asks for: the makers of this
/// program. The address of this installation is nobody's business there.
const CONTACT: &str = "https://github.com/shadowdao/triple-c";

/// The keys of a browser.
#[derive(Clone)]
pub(super) struct Receiver {
    key: PublicKey,
    auth: [u8; 16],
}

impl Receiver {
    /// `None` if these are no such keys: 65 and 16 bytes, filled up with `=` as they
    /// should be or not at all.
    pub(super) fn new(key: &str, auth: &str) -> Option<Receiver> {
        fn read(text: &str, fill: &str, length: usize) -> Option<Vec<u8>> {
            let bytes = text.strip_suffix(fill).unwrap_or(text);
            let bytes = (bytes.len() == length).then_some(bytes)?;
            URL_SAFE_NO_PAD.decode(bytes).ok()
        }
        Some(Receiver {
            key: PublicKey::from_sec1_bytes(&read(key, "=", 87)?).ok()?,
            auth: read(auth, "==", 22)?.try_into().ok()?,
        })
    }

    /// The two that it was made of, always written in the same way.
    pub(super) fn keys(&self) -> (String, String) {
        let key = self.key.to_sec1_point(false);
        let write = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
        (write(key.as_bytes()), write(&self.auth))
    }

    /// `text`, for this browser alone.
    pub(super) fn encrypt(&self, text: &[u8]) -> Result<Vec<u8>> {
        anyhow::ensure!(text.len() <= LONGEST, "a notification is too long");
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).context("no random bytes for a notification")?;
        let filled = (text.len() + 1).next_multiple_of(STEP);
        self.encrypt_with(&new_secret()?, salt, text, filled)
    }

    /// `filled` is how long the text is with the sign for its end.
    fn encrypt_with(
        &self,
        sender: &SecretKey,
        salt: [u8; 16],
        text: &[u8],
        filled: usize,
    ) -> Result<Vec<u8>> {
        let own = sender.public_key().to_sec1_point(false);
        let shared = sender.diffie_hellman(&self.key);
        let expand = |salt: &[u8], from: &[u8], info: &[u8], into: &mut [u8]| {
            let expanded = Hkdf::<Sha256>::new(Some(salt), from).expand(info, into);
            expanded.map_err(|_| anyhow::anyhow!("cannot make a key"))
        };
        let info = [
            &b"WebPush: info\0"[..],
            self.key.to_sec1_point(false).as_bytes(),
            own.as_bytes(),
        ]
        .concat();
        let mut from = Zeroizing::new([0; 32]);
        expand(&self.auth, shared.raw_secret_bytes(), &info, &mut *from)?;
        let mut key = Zeroizing::new([0; 16]);
        expand(&salt, &*from, b"Content-Encoding: aes128gcm\0", &mut *key)?;
        let mut nonce = [0; 12];
        expand(&salt, &*from, b"Content-Encoding: nonce\0", &mut nonce)?;

        let mut plain = Zeroizing::new(vec![0; filled.max(text.len() + 1)]);
        plain[..text.len()].copy_from_slice(text);
        // This is the last record.
        plain[text.len()] = 2;
        let cipher = Aes128Gcm::new((&*key).into());
        let payload = Payload::from(&**plain);
        let encrypted = cipher.encrypt((&nonce).into(), payload);
        let encrypted = encrypted.map_err(|_| anyhow::anyhow!("cannot encrypt"))?;
        let length = [own.as_bytes().len() as u8];
        let size = RECORD.to_be_bytes();
        Ok([&salt[..], &size, &length, own.as_bytes(), &encrypted].concat())
    }
}

pub(super) fn new_secret() -> Result<SecretKey> {
    loop {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *bytes).context("no random bytes for a key")?;
        // All but one in 2^32 are.
        if let Ok(key) = SecretKey::from_slice(&*bytes) {
            return Ok(key);
        }
    }
}

/// The key pair of this installation, which every device is told the public half
/// of. It has no word for the secret one in `Debug`.
pub struct Sender {
    key: SigningKey,
    /// As browsers and push services take it.
    pub public: String,
    /// The proofs made lately, by service.
    proofs: Mutex<HashMap<String, (DateTime<Utc>, String)>>,
}

impl fmt::Debug for Sender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sender(<redacted>)")
    }
}

impl Sender {
    pub(super) fn new(secret: &[u8]) -> Result<Sender> {
        let secret = SecretKey::from_slice(secret);
        // Its error says nothing of the key, and nothing else either.
        let secret = secret.map_err(|_| anyhow::anyhow!("the key for notifications is damaged"))?;
        let public = secret.public_key().to_sec1_point(false);
        Ok(Sender {
            public: URL_SAFE_NO_PAD.encode(public.as_bytes()),
            key: secret.into(),
            proofs: Mutex::default(),
        })
    }

    /// The `Authorization` for the service at `origin`.
    pub(super) fn proof(&self, origin: &str, now: DateTime<Utc>) -> String {
        let mut proofs = self.proofs.lock().unwrap_or_else(PoisonError::into_inner);
        let is_good =
            |until: DateTime<Utc>| until - now > RENEWED_BEFORE && until - now <= GOOD_FOR;
        if let Some((_, proof)) = proofs.get(origin).filter(|(until, _)| is_good(*until)) {
            return proof.clone();
        }
        let until = now + GOOD_FOR;
        let claims = json!({ "aud": origin, "exp": until.timestamp(), "sub": CONTACT });
        let token = self.token(r#"{"typ":"JWT","alg":"ES256"}"#, &claims.to_string());
        let proof = format!("vapid t={token}, k={}", self.public);
        if proofs.len() >= MOST_PROOFS {
            proofs.clear();
        }
        proofs.insert(origin.to_owned(), (until, proof.clone()));
        proof
    }

    fn token(&self, header: &str, claims: &str) -> String {
        let signed = signed_part(header, claims);
        let signature: Signature = self.key.sign(signed.as_bytes());
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
    }
}

fn signed_part(header: &str, claims: &str) -> String {
    [header, claims]
        .map(|part| URL_SAFE_NO_PAD.encode(part))
        .join(".")
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::VerifyingKey;

    use super::*;

    // The example of RFC 8291, section 5 and appendix A.
    const TEXT: &[u8] = b"When I grow up, I want to be a watermelon";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const RECEIVER: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
    const RECEIVER_PUBLIC: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const SENDER: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    fn bytes(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).unwrap()
    }

    /// What a browser does with it.
    fn decrypt(secret: &str, auth: &str, body: &[u8]) -> Vec<u8> {
        let secret = SecretKey::from_slice(&bytes(secret)).unwrap();
        let (salt, rest) = body.split_at(16);
        assert_eq!(rest[..5], [0, 0, 16, 0, 65]);
        let (sender, encrypted) = rest[5..].split_at(65);
        let shared = secret.diffie_hellman(&PublicKey::from_sec1_bytes(sender).unwrap());
        let own = secret.public_key().to_sec1_point(false);
        let info = [b"WebPush: info\0", own.as_bytes(), sender].concat();
        let mut from = [0; 32];
        let auth = bytes(auth);
        let first = Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes());
        first.expand(&info, &mut from).unwrap();
        let second = Hkdf::<Sha256>::new(Some(salt), &from);
        let (mut key, mut nonce) = ([0; 16], [0; 12]);
        second
            .expand(b"Content-Encoding: aes128gcm\0", &mut key)
            .unwrap();
        second
            .expand(b"Content-Encoding: nonce\0", &mut nonce)
            .unwrap();
        let cipher = Aes128Gcm::new((&key).into());
        cipher.decrypt((&nonce).into(), encrypted).unwrap()
    }

    #[test]
    fn keys_are_taken_as_browsers_write_them_and_no_longer() {
        let secret = new_secret().unwrap();
        let point = secret.public_key().to_sec1_point(false);
        let key = URL_SAFE_NO_PAD.encode(point.as_bytes());
        let auth = URL_SAFE_NO_PAD.encode([9; 16]);
        for (more, and) in [("", ""), ("=", "=="), ("", "=="), ("=", "")] {
            let one = Receiver::new(&format!("{key}{more}"), &format!("{auth}{and}"));
            assert_eq!(one.unwrap().keys(), (key.clone(), auth.clone()));
        }
        let many = "=".repeat(60_000);
        for (more, and) in [
            ("==", ""),
            ("", "="),
            ("", "==="),
            ("A", ""),
            ("", "AA"),
            (&*many, ""),
            ("", &*many),
        ] {
            let one = Receiver::new(&format!("{key}{more}"), &format!("{auth}{and}"));
            assert!(one.is_none(), "{more:.5} {and:.5}");
        }
        assert!(Receiver::new("", "").is_none());
        // Not cut between two characters.
        assert!(Receiver::new(&"é".repeat(44), &auth).is_none());
    }

    #[test]
    fn the_example_of_rfc_8291_comes_out_byte_for_byte() {
        let receiver = Receiver::new(RECEIVER_PUBLIC, AUTH).unwrap();
        let sender = SecretKey::from_slice(&bytes(SENDER)).unwrap();
        let salt = bytes(SALT).try_into().unwrap();
        // It has nothing after the sign for the end.
        let body = receiver
            .encrypt_with(&sender, salt, TEXT, TEXT.len() + 1)
            .unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(body), BODY);
    }

    #[test]
    fn a_browser_can_read_it_and_its_length_says_little() {
        let receiver = Receiver::new(RECEIVER_PUBLIC, AUTH).unwrap();
        let mut lengths = Vec::new();
        for text in [
            &b"a"[..],
            TEXT,
            &[b'x'; STEP - 1],
            &[b'x'; STEP],
            &[b'x'; LONGEST],
        ] {
            let body = receiver.encrypt(text).unwrap();
            assert!(body.len() <= RECORD as usize);
            let mut plain = decrypt(RECEIVER, AUTH, &body);
            while plain.last() == Some(&0) {
                plain.pop();
            }
            assert_eq!(plain.pop(), Some(2));
            assert_eq!(plain, text);
            lengths.push(body.len());
        }
        assert_eq!(lengths[0], lengths[1]);
        assert_eq!(lengths[0], lengths[2]);
        assert_eq!(lengths[3], lengths[0] + STEP);
        assert!(receiver.encrypt(&[b'x'; LONGEST + 1]).is_err());
        // Neither the salt nor the sender's key is used twice.
        let [one, two] = [(); 2].map(|()| receiver.encrypt(TEXT).unwrap());
        assert_ne!(one[..16], two[..16]);
        assert_ne!(one[21..HEADER], two[21..HEADER]);
    }

    /// The example of RFC 8292, section 2.4. The signature has a random part, so
    /// theirs is checked with the key, and ours is made with another key.
    #[test]
    fn the_example_of_rfc_8292_is_what_is_signed_here() {
        let token = "eyJ0eXAiOiJKV1QiLCJhbGciOiJFUzI1NiJ9.eyJhdWQiOiJodHRwczovL3B1c2guZXhhbXBsZS5uZXQiLCJleHAiOjE0NTM1MjM3NjgsInN1YiI6Im1haWx0bzpwdXNoQGV4YW1wbGUuY29tIn0.i3CYb7t4xfxCDquptFOepC9GAu_HLGkMlMuCGSK2rpiUfnK9ojFwDXb1JrErtmysazNjjvW2L9OkSSHzvoD1oA";
        let public = "BA1Hxzyi1RUM1b5wjxsn7nGxAszw2u61m164i3MrAIxHF6YK5h4SDYic-dRuU_RCPCfA5aq9ojSwk5Y2EmClBPs";
        let header = r#"{"typ":"JWT","alg":"ES256"}"#;
        let claims = r#"{"aud":"https://push.example.net","exp":1453523768,"sub":"mailto:push@example.com"}"#;
        let (signed, signature) = token.rsplit_once('.').unwrap();
        assert_eq!(signed_part(header, claims), signed);
        let is_signed = |public: &str, signed: &str, signature: &str| {
            let key = VerifyingKey::from_sec1_bytes(&bytes(public)).unwrap();
            let signature = Signature::from_slice(&bytes(signature)).unwrap();
            key.verify(signed.as_bytes(), &signature).is_ok()
        };
        assert!(is_signed(public, signed, signature));

        let sender = Sender::new(&bytes(SENDER)).unwrap();
        let ours = sender.token(header, claims);
        let (ours_signed, signature) = ours.rsplit_once('.').unwrap();
        assert_eq!(ours_signed, signed);
        assert!(is_signed(&sender.public, signed, signature));
    }

    #[test]
    fn a_proof_is_for_one_service_and_used_again_for_some_hours() {
        let sender = Sender::new(&bytes(SENDER)).unwrap();
        let now = DateTime::from_timestamp(1_766_600_000, 0).unwrap();
        let first = sender.proof("https://push.example.net", now);
        let after = |hours| sender.proof("https://push.example.net", now + TimeDelta::hours(hours));
        assert_eq!(after(5), first);
        let (token, key) = first
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        assert_eq!(key, sender.public);
        let claims = bytes(token.split('.').nth(1).unwrap());
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
        let until = now + TimeDelta::hours(12);
        assert_eq!(
            claims,
            json!({ "aud": "https://push.example.net", "exp": until.timestamp(), "sub": CONTACT })
        );
        assert_ne!(after(7), first);
        // Also if the clock was wrong before.
        assert_ne!(after(-24), first);
        let other = sender.proof("https://other.example.net", now);
        assert_ne!(other, first);
        for n in 0..2 * MOST_PROOFS {
            sender.proof(&format!("https://{n}.example.net"), now);
        }
        assert!(sender.proofs.lock().unwrap().len() <= MOST_PROOFS);
        assert_eq!(format!("{sender:?}"), "Sender(<redacted>)");
    }

    #[test]
    fn what_is_no_key_of_a_browser_is_refused() {
        assert!(Receiver::new(RECEIVER_PUBLIC, AUTH).is_some());
        assert!(Receiver::new(&format!("{RECEIVER_PUBLIC}="), &format!("{AUTH}==")).is_some());
        // Not on the curve: with such a key the secret one could be found out.
        let mut off = bytes(RECEIVER_PUBLIC);
        off[64] ^= 1;
        let off = URL_SAFE_NO_PAD.encode(off);
        let compressed = SecretKey::from_slice(&bytes(RECEIVER))
            .unwrap()
            .public_key();
        let compressed = URL_SAFE_NO_PAD.encode(compressed.to_sec1_point(true).as_bytes());
        for (key, auth) in [
            (&*off, AUTH),
            (&*compressed, AUTH),
            ("", AUTH),
            ("AA", AUTH),
            ("not base64!", AUTH),
            (RECEIVER_PUBLIC, ""),
            (RECEIVER_PUBLIC, "BTBZMqHH6r4Tts7J_aSI"),
            (RECEIVER_PUBLIC, RECEIVER),
        ] {
            assert!(Receiver::new(key, auth).is_none(), "{key} {auth}");
        }
    }
}
