//! Reads a private key that somebody has pasted, and makes new ones.
//!
//! An error says which rule was broken, and quotes nothing: whatever was pasted may be a
//! part of a key.

use anyhow::Result;
use aws_lc_rs::signature::{
    EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING,
    ECDSA_P521_SHA512_FIXED_SIGNING,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, RsaPrivateKey};
use ssh_key::private::{EcdsaKeypair, Ed25519Keypair, KeypairData, RsaKeypair};
use ssh_key::{Algorithm, Cipher, EcdsaCurve, Error, Kdf, PrivateKey};
use zeroize::Zeroizing;

use super::invalid;
use super::pair::{leaving_nothing, Pair, BEGIN, END};
use crate::error::ApiError;

const MAX_FILE: usize = 16 * 1024;
const MAX_PASSPHRASE: usize = 1024;
/// How often a passphrase is stirred to unlock a key: the file says so, and it is what takes
/// the time. `ssh-keygen` does it 24 times if nobody asks for more.
pub const MOST_ROUNDS: u32 = 100;
const FEWEST_RSA_BITS: usize = 2048;

const TOO_LONG: &str = "private_key must be at most 16 KiB";
const NONE: &str = "private_key must not be empty";
const LONG_PASSPHRASE: &str = "passphrase must be at most 1 KiB";
const PUBLIC: &str = "this is a public key: the private one is needed, which is in the file whose \
                      name does not end in .pub";
const PUTTY: &str = "this is a key of PuTTY: open it in PuTTYgen and export it as an OpenSSH key";
const OLD: &str = "this key is in an older format: make a copy of the file, run \
                   \"ssh-keygen -p -f COPY\", and use the copy";
const NO_KEY: &str = "this is no private key of OpenSSH: such a file begins with BEGIN OPENSSH \
                      PRIVATE KEY between five hyphens on each side";
const DAMAGED: &str = "this private key cannot be read: something of the file is missing or \
                       damaged, or it is of a kind that is not known here";
const LOCKED: &str = "this key has a passphrase: enter it too";
const WRONG_PASSPHRASE: &str = "the passphrase does not fit, or the file is damaged";
const COMPRESSED: &str =
    "this ECDSA key has its public half in a short form that ssh cannot read: use \
                          another key";
const HARDWARE: &str = "this is the file of a security key, which is no key without the device: \
                        use another one";
const OTHER_TYPE: &str = "keys of this type are not supported: use Ed25519, ECDSA with 256, 384 \
                          or 521 bits, or RSA with at least 2048 bits";
const SHORT_RSA: &str = "this RSA key is too short: it needs at least 2048 bits";

/// Before anything is waited for.
pub(super) fn check_size(
    file: &str,
    passphrase: Option<&Zeroizing<String>>,
) -> Result<(), ApiError> {
    if file.len() > MAX_FILE {
        return Err(invalid(TOO_LONG));
    }
    if passphrase.is_some_and(|text| text.len() > MAX_PASSPHRASE) {
        return Err(invalid(LONG_PASSPHRASE));
    }
    Ok(())
}

/// The key in this file, without passphrase and comment. This can take a second or two.
pub(super) fn read(file: &str, passphrase: Option<&Zeroizing<String>>) -> Result<Pair, ApiError> {
    leaving_nothing(|| unlocked(file, passphrase))
}

fn unlocked(file: &str, passphrase: Option<&Zeroizing<String>>) -> Result<Pair, ApiError> {
    let damaged = |_| invalid(DAMAGED);
    let bytes = decoded(body(file)?).ok_or_else(|| invalid(DAMAGED))?;
    let mut key = PrivateKey::from_bytes(&bytes).map_err(|error| match error {
        Error::AlgorithmUnsupported { .. } => invalid(OTHER_TYPE),
        _ => invalid(DAMAGED),
    })?;
    // Before it is unlocked: that would be for nothing.
    check_type(&key.algorithm())?;
    if key.is_encrypted() {
        let passphrase = passphrase.filter(|text| !text.is_empty());
        let passphrase = passphrase.ok_or_else(|| invalid(LOCKED))?;
        match key.kdf() {
            Kdf::Bcrypt { rounds, .. } if *rounds <= MOST_ROUNDS => {}
            Kdf::Bcrypt { .. } => {
                return Err(invalid(format!(
                    "unlocking this key takes too long: make a copy of the file, run \
                     \"ssh-keygen -p -a {MOST_ROUNDS} -f COPY\" or give it no passphrase, and use \
                     the copy"
                )))
            }
            _ => return Err(invalid(DAMAGED)),
        }
        // Not known here, which would look like a wrong passphrase. The same command helps.
        if key.cipher() == Cipher::TdesCbc {
            return Err(invalid(OLD));
        }
        key = key
            .decrypt(passphrase.as_bytes())
            .map_err(|_| invalid(WRONG_PASSPHRASE))?;
    }
    check_halves(key.key_data())?;
    let key = PrivateKey::new(key.key_data().clone(), "").map_err(damaged)?;
    Pair::of(&key).ok_or_else(|| invalid(DAMAGED))
}

/// A new Ed25519 key.
pub(super) fn make() -> Result<Pair> {
    let mut seed = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *seed)
        .map_err(|error| anyhow::anyhow!("no random bytes for an SSH key: {error}"))?;
    let pair = leaving_nothing(|| Pair::of(&Ed25519Keypair::from_seed(&seed).into()));
    pair.ok_or_else(|| anyhow::anyhow!("a new SSH key cannot be written"))
}

/// What is between the first and the last line of a private key of OpenSSH.
fn body(file: &str) -> Result<&str, ApiError> {
    let file = file.trim();
    if file.is_empty() {
        return Err(invalid(NONE));
    }
    if let Some(rest) = file.strip_prefix(BEGIN) {
        return rest.strip_suffix(END).ok_or_else(|| invalid(DAMAGED));
    }
    let first = file.lines().next().unwrap_or_default();
    let is_public = first.contains("PUBLIC KEY")
        // As in a .pub file, a certificate, or a line of authorized_keys.
        || first.split_whitespace().any(|word| word.starts_with("AAAA"));
    Err(invalid(if is_public {
        PUBLIC
    } else if first.starts_with("PuTTY-User-Key-File") {
        PUTTY
    } else if first.starts_with("-----BEGIN ") && first.contains("PRIVATE KEY-----") {
        OLD
    } else {
        NO_KEY
    }))
}

/// Base64, whatever its lines look like.
pub(super) fn decoded(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    // Neither of the two grows, which would leave a copy behind.
    let mut line = Zeroizing::new(String::with_capacity(text.len()));
    line.extend(text.chars().filter(|c| !c.is_ascii_whitespace()));
    let mut bytes = Zeroizing::new(Vec::with_capacity(base64::decoded_len_estimate(line.len())));
    STANDARD.decode_vec(&*line, &mut bytes).ok()?;
    Some(bytes)
}

fn check_type(algorithm: &Algorithm) -> Result<(), ApiError> {
    match algorithm {
        Algorithm::Ed25519 | Algorithm::Ecdsa { .. } | Algorithm::Rsa { .. } => Ok(()),
        Algorithm::SkEd25519 | Algorithm::SkEcdsaSha2NistP256 => Err(invalid(HARDWARE)),
        _ => Err(invalid(OTHER_TYPE)),
    }
}

/// Whether the public half is the one of the private half. The crate says so for Ed25519
/// alone, and else believes the file.
fn check_halves(key: &KeypairData) -> Result<(), ApiError> {
    let is_good = match key {
        KeypairData::Ed25519(_) => true,
        // "ssh" reads only the other form, and takes this for a damaged file.
        KeypairData::Ecdsa(pair) if is_compressed(pair) => return Err(invalid(COMPRESSED)),
        KeypairData::Ecdsa(pair) => is_whole_ecdsa(pair),
        KeypairData::Rsa(pair) => return check_rsa(pair),
        _ => return Err(invalid(OTHER_TYPE)),
    };
    is_good.then_some(()).ok_or_else(|| invalid(DAMAGED))
}

fn is_compressed(pair: &EcdsaKeypair) -> bool {
    let first = match pair {
        EcdsaKeypair::NistP256 { public, .. } => public.as_bytes().first(),
        EcdsaKeypair::NistP384 { public, .. } => public.as_bytes().first(),
        EcdsaKeypair::NistP521 { public, .. } => public.as_bytes().first(),
    };
    matches!(first, Some(2 | 3))
}

fn is_whole_ecdsa(pair: &EcdsaKeypair) -> bool {
    let (algorithm, public, private) = match pair {
        EcdsaKeypair::NistP256 { public, private } => (
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            public.as_bytes(),
            private.as_slice(),
        ),
        EcdsaKeypair::NistP384 { public, private } => (
            &ECDSA_P384_SHA384_FIXED_SIGNING,
            public.as_bytes(),
            private.as_slice(),
        ),
        EcdsaKeypair::NistP521 { public, private } => (
            &ECDSA_P521_SHA512_FIXED_SIGNING,
            public.as_bytes(),
            private.as_slice(),
        ),
    };
    EcdsaKeyPair::from_private_key_and_public_key(algorithm, private, public).is_ok()
}

fn check_rsa(pair: &RsaKeypair) -> Result<(), ApiError> {
    let number = |bytes: &[u8]| BigUint::from_bytes_be(bytes);
    let (public, private) = (pair.public(), pair.private());
    let (p, q) = (
        number(private.p().as_bytes()),
        number(private.q().as_bytes()),
    );
    // "from_components" looks whether the numbers belong together, but for this one.
    let one = number(&[1]);
    let is_inverse = p > one && number(private.iqmp().as_bytes()) * &q % &p == one;
    let key = RsaPrivateKey::from_components(
        number(public.n().as_bytes()),
        number(public.e().as_bytes()),
        number(private.d().as_bytes()),
        vec![p, q],
    );
    let key = key.ok().filter(|_| is_inverse);
    let key = key.ok_or_else(|| invalid(DAMAGED))?;
    match key.n().bits() >= FEWEST_RSA_BITS {
        true => Ok(()),
        false => Err(invalid(SHORT_RSA)),
    }
}

pub(super) fn bits(curve: EcdsaCurve) -> usize {
    match curve {
        EcdsaCurve::NistP256 => 256,
        EcdsaCurve::NistP384 => 384,
        EcdsaCurve::NistP521 => 521,
    }
}

/// How many bits a number has whose first byte is not zero.
pub(super) fn bits_of(number: &[u8]) -> usize {
    let unused = number.first().map_or(0, |first| first.leading_zeros());
    number.len() * 8 - unused as usize
}
