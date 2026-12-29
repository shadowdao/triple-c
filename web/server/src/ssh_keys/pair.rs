//! A private key with its public half, as it is kept in memory.
//!
//! **The private half is on the heap alone, and cleared when dropped.** The types of
//! `ssh_key` have the numbers of Ed25519 and ECDSA in themselves, so that each move leaves them
//! behind on the stack. They are only used within [`leaving_nothing`].

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ssh_key::{PrivateKey, PublicKey};
use zeroize::{Zeroize, Zeroizing};

/// What a file of OpenSSH has between its first and last line.
pub(super) struct Pair {
    bytes: Zeroizing<Vec<u8>>,
    public: PublicKey,
}

/// In two pieces, so that nobody who looks for keys in this repository finds one here.
pub(super) const BEGIN: &str = concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----");
pub(super) const END: &str = concat!("-----END ", "OPENSSH PRIVATE KEY-----");

const MAGIC: &[u8] = b"openssh-key-v1\0";
/// How long a line of a file is.
const WIDTH: usize = 70;

impl Pair {
    /// `None` if it has a passphrase or cannot be written.
    pub fn of(key: &PrivateKey) -> Option<Pair> {
        Pair::from_bytes(key.to_bytes().ok()?)
    }

    /// `None` if this is not what [`Pair::bytes`] gave. Of the private half it reads nothing,
    /// which was checked before it was sealed.
    pub fn from_bytes(bytes: Zeroizing<Vec<u8>>) -> Option<Pair> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        // The cipher, how the passphrase is stirred, and with what.
        for expected in ["none", "none", ""] {
            if field(&mut rest)? != expected.as_bytes() {
                return None;
            }
        }
        let mut rest = rest.strip_prefix(&1_u32.to_be_bytes())?;
        let public = PublicKey::from_bytes(field(&mut rest)?).ok()?;
        Some(Pair { bytes, public })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn public(&self) -> &PublicKey {
        &self.public
    }

    pub fn file(&self) -> Zeroizing<String> {
        // Neither of the two grows, which would leave a copy behind.
        let length = base64::encoded_len(self.bytes.len(), true).expect("a key is short");
        let mut text = Zeroizing::new(String::with_capacity(length));
        STANDARD.encode_string(&*self.bytes, &mut text);
        let lines = length.div_ceil(WIDTH);
        let length = BEGIN.len() + 1 + length + lines + END.len() + 1;
        let mut file = Zeroizing::new(String::with_capacity(length));
        file.push_str(BEGIN);
        file.push('\n');
        for at in (0..text.len()).step_by(WIDTH) {
            file.push_str(&text[at..text.len().min(at + WIDTH)]);
            file.push('\n');
        }
        file.push_str(END);
        file.push('\n');
        file
    }
}

/// The next field, which begins with its length.
fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, after) = rest.split_first_chunk()?;
    let length = u32::from_be_bytes(*length).try_into().ok()?;
    let (field, after) = after.split_at_checked(length)?;
    *rest = after;
    Some(field)
}

/// Does something with private keys and then clears the part of the stack that it has used.
/// What it gives back must have no private key but on the heap.
pub(super) fn leaving_nothing<T>(run: impl FnOnce() -> T) -> T {
    // A call of its own, whose frame is gone when the next one begins at the same place.
    #[inline(never)]
    fn call<T>(run: impl FnOnce() -> T) -> T {
        run()
    }
    let done = call(run);
    clear_stack();
    done
}

/// More than reading a key takes, and little of the 2 MiB that a thread has.
const DEEPEST: usize = 256 * 1024;

#[inline(never)]
fn clear_stack() {
    let mut unused = [0_u8; DEEPEST];
    unused.zeroize();
    std::hint::black_box(&unused);
}

#[cfg(test)]
mod tests {
    use ssh_key::private::{Ed25519Keypair, KeypairData};
    use ssh_key::LineEnding;

    use super::*;

    #[test]
    fn the_file_is_what_the_crate_would_write() {
        // Of lengths that end within a line, and at the end of one.
        for length in 0..60 {
            let key = Ed25519Keypair::from_seed(&[7; 32]);
            let key = PrivateKey::new(KeypairData::Ed25519(key), "a".repeat(length)).unwrap();
            let pair = Pair::of(&key).unwrap();
            assert_eq!(*pair.file(), *key.to_openssh(LineEnding::LF).unwrap());
            assert_eq!(pair.file().capacity(), pair.file().len());
            assert_eq!(pair.public().key_data(), key.public_key().key_data());
        }
    }

    #[test]
    fn what_is_cut_off_or_locked_is_none() {
        let key: PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
        let bytes = key.to_bytes().unwrap();
        let public = 39 + 51;
        for length in 0..public {
            let part = Zeroizing::new(bytes[..length].to_vec());
            assert!(Pair::from_bytes(part).is_none(), "{length}");
        }
        for (from, to) in [(&b"none"[..], &b"nine"[..]), (b"\0\0\0\x01", b"\0\0\0\x02")] {
            let at = bytes.windows(4).position(|part| part == from).unwrap();
            let mut other = bytes.clone();
            other[at..at + 4].copy_from_slice(to);
            assert!(Pair::from_bytes(other).is_none());
        }
    }
}
