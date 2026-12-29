//! SSH keys that are made when a test runs: none is in this repository.

use std::path::Path;
use std::process::Command;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use ssh_key::private::Ed25519Keypair;
use ssh_key::{LineEnding, PrivateKey};
use tempfile::TempDir;

/// What `ssh-keygen` has made: the file, and the public half without the comment.
pub struct Made {
    pub private: String,
    pub public: String,
    _directory: TempDir,
}

pub const COMMENT: &str = "ann@her-laptop";

/// A key of `ssh-keygen` with these arguments, and with `passphrase` if it is not empty.
pub fn keygen(arguments: &[&str], passphrase: &str) -> Made {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("key");
    let mut command = Command::new("ssh-keygen");
    command.args(["-q", "-C", COMMENT, "-N", passphrase, "-f"]);
    let made = command.arg(&file).args(arguments).output().unwrap();
    assert!(made.status.success(), "{made:?}");
    let public = std::fs::read_to_string(directory.path().join("key.pub")).unwrap();
    Made {
        private: std::fs::read_to_string(&file).unwrap(),
        public: without_comment(&public),
        _directory: directory,
    }
}

pub fn ed25519() -> Made {
    keygen(&["-t", "ed25519"], "")
}

fn without_comment(public: &str) -> String {
    let words: Vec<_> = public.split_whitespace().take(2).collect();
    words.join(" ")
}

/// What `ssh-keygen` says with these arguments and the file, which only its user may read:
/// else it refuses a private key.
pub fn asked(arguments: &[&str], file: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("asked");
    std::fs::write(&path, file).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
    let mut command = Command::new("ssh-keygen");
    let said = command.args(arguments).arg("-f").arg::<&Path>(&path);
    let said = said.output().unwrap();
    assert!(said.status.success(), "{said:?}");
    String::from_utf8(said.stdout).unwrap().trim().to_owned()
}

/// The public half that `ssh-keygen` works out of a private key.
pub fn public_of(private: &str) -> String {
    without_comment(&asked(&["-y", "-P", ""], private))
}

pub fn fingerprint_of(public: &str) -> String {
    let said = asked(&["-l"], public);
    said.split(' ').nth(1).unwrap().to_owned()
}

pub fn file(key: &PrivateKey) -> String {
    key.to_openssh(LineEnding::LF).unwrap().to_string()
}

/// An Ed25519 key whose secret half is `seed`, and that has this comment.
pub fn with_seed(seed: &[u8; 32], comment: &str) -> PrivateKey {
    PrivateKey::new(Ed25519Keypair::from_seed(seed).into(), comment).unwrap()
}

/// What a request has as `ssh_key` for a file.
pub fn given(private: &str, hosts: &[&str]) -> Value {
    json!({ "private_key": private, "hosts": hosts })
}

/// A field with its length before it, as SSH writes them.
pub fn field(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_be_bytes()[..], bytes].concat()
}

/// A file of OpenSSH with any type of key in it. `public` and `private` are the fields after
/// the name of the type.
pub fn file_of(kind: &str, public: &[u8], private: &[u8]) -> String {
    let kind = field(kind.as_bytes());
    let mut secret = [&[7; 8][..], &kind, private, &field(b"comment")].concat();
    secret.extend((1..).take(secret.len().next_multiple_of(8) - secret.len()));
    let whole = [
        &b"openssh-key-v1\0"[..],
        &field(b"none"),
        &field(b"none"),
        &field(b""),
        &1u32.to_be_bytes(),
        &field(&[&kind[..], public].concat()),
        &field(&secret),
    ];
    armored(&whole.concat())
}

/// The bytes as the lines of such a file.
pub fn armored(bytes: &[u8]) -> String {
    let kind = "OPENSSH PRIVATE KEY";
    let text = STANDARD.encode(bytes);
    let lines: Vec<_> = text.as_bytes().chunks(70).collect();
    let lines = lines.join(&b'\n');
    let lines = String::from_utf8(lines).unwrap();
    format!("-----BEGIN {kind}-----\n{lines}\n-----END {kind}-----\n")
}

/// The bytes of such a file.
pub fn bytes_of(file: &str) -> Vec<u8> {
    let lines = file.lines().filter(|line| !line.starts_with('-'));
    STANDARD.decode(lines.collect::<String>()).unwrap()
}
