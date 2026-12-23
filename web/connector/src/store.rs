//! The connector's files.
//!
//! In the state directory, which stays: `config.json`; `agent-token`, which the
//! agent wants to see; and `credential`, which the connector makes up and which
//! from the first connection on proves which system this is. In the run
//! directory: `token`, which enrols the system once.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use tokio_tungstenite::tungstenite::http::HeaderValue;

pub struct Store {
    state: PathBuf,
    run: PathBuf,
}

/// What an attempt proves itself with.
pub struct Proof {
    /// The `Authorization` header. It is marked as sensitive, so its `Debug`
    /// does not show it.
    pub authorization: HeaderValue,
    /// Whether the enrolment token is in it.
    pub with_token: bool,
    /// Whether the credential was made just now.
    pub is_new: bool,
}

impl Store {
    pub fn new(state: PathBuf, run: PathBuf) -> Store {
        Store { state, run }
    }

    pub fn config(&self) -> PathBuf {
        self.state.join("config.json")
    }

    /// What the agent on this system wants to see.
    pub fn agent_token(&self) -> io::Result<String> {
        let path = self.state.join("agent-token");
        read(&path)?.ok_or_else(|| wrong(&path, "is missing or empty"))
    }

    /// The credential, with the enrolment token if there is one and `enrol` is
    /// set. Without a credential, but with a token, makes one. It is on the disk
    /// before anybody sees it: if the answer to an enrolment is lost, the
    /// service already knows it. A token that cannot be used does not keep a
    /// system out that has a credential.
    pub fn proof(&self, enrol: bool) -> io::Result<Proof> {
        let path = self.credential();
        let saved = secret(&path)?;
        let is_new = saved.is_none();
        let token = match enrol || is_new {
            true => match secret(&self.token()) {
                Err(error) if !is_new => {
                    tracing::warn!("{error}; trying the credential without it");
                    None
                }
                token => token?,
            },
            false => None,
        };
        let credential = match (saved, &token) {
            (Some(credential), _) => credential,
            (None, Some(_)) => {
                let credential = random()?;
                save(&path, &credential).map_err(|e| about(&path, "cannot be saved", &e))?;
                credential
            }
            (None, None) => {
                let what = "is missing: this system has not enrolled and has no credential";
                return Err(wrong(&self.token(), what));
            }
        };
        let text = match &token {
            Some(token) => format!("Triple-C-Enrol {token}.{credential}"),
            None => format!("Triple-C {credential}"),
        };
        let mut authorization = HeaderValue::from_str(&text)
            .map_err(|_| wrong(&path, "does not fit into a request"))?;
        authorization.set_sensitive(true);
        Ok(Proof {
            authorization,
            with_token: token.is_some(),
            is_new,
        })
    }

    /// Removes the enrolment token, which has served its purpose.
    pub fn forget_token(&self) -> io::Result<()> {
        let path = self.token();
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(about(&path, "cannot be removed", &error))
            }
            _ => Ok(()),
        }
    }

    fn credential(&self) -> PathBuf {
        self.state.join("credential")
    }

    fn token(&self) -> PathBuf {
        self.run.join("token")
    }
}

/// The text in a file, or `None` if there is none.
fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(about(path, "cannot be read", &error)),
    }
}

/// A token or credential in a file: 256 random bits in unpadded URL-safe
/// base64. Anything else there is an error, and stays as it is.
fn secret(path: &Path) -> io::Result<Option<String>> {
    let text = match fs::exists(path) {
        Ok(false) => return Ok(None),
        _ => read(path)?.unwrap_or_default(),
    };
    let fits = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    match text.len() == 43 && text.bytes().all(fits) {
        true => Ok(Some(text)),
        false => Err(wrong(path, "does not have the right form")),
    }
}

fn random() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Writes a file that only its owner can read. After a crash at any point it is
/// there as a whole or not at all, and once this returns it stays.
fn save(path: &Path, text: &str) -> io::Result<()> {
    let temporary = path.with_extension("new");
    // Left by a crash.
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    match path.parent() {
        Some(directory) => File::open(directory)?.sync_all(),
        None => Ok(()),
    }
}

fn wrong(path: &Path, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} {what}", path.display()),
    )
}

fn about(path: &Path, what: &str, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{} {what}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const TOKEN: &str = "not-a-real-token-not-a-real-token-not-a-rea";

    fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_owned();
        (directory, Store::new(path.clone(), path))
    }

    fn shown(proof: &Proof) -> &str {
        proof.authorization.to_str().unwrap()
    }

    #[test]
    fn a_credential_is_saved_before_it_is_shown() {
        let (_directory, store) = store();
        fs::write(store.token(), format!("{TOKEN}\n")).unwrap();
        // Of an earlier crash.
        fs::write(store.state.join("credential.new"), "half").unwrap();

        let proof = store.proof(true).unwrap();

        let saved = fs::read_to_string(store.credential()).unwrap();
        assert_eq!(shown(&proof), format!("Triple-C-Enrol {TOKEN}.{saved}"));
        assert!(proof.with_token && proof.is_new);
        let mode = fs::metadata(store.credential()).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        assert!(!store.state.join("credential.new").exists());

        // The same from then on.
        let again = store.proof(true).unwrap();
        assert_eq!(shown(&again), shown(&proof));
        assert!(!again.is_new);
        let alone = store.proof(false).unwrap();
        assert_eq!(shown(&alone), format!("Triple-C {saved}"));
        assert!(!alone.with_token);
    }

    #[test]
    fn nothing_is_made_up_without_a_token() {
        let (_directory, store) = store();
        assert!(store.proof(true).is_err());
        assert!(!store.credential().exists());
        store.forget_token().unwrap();
    }

    #[test]
    fn a_file_that_makes_no_sense_is_left_alone_and_not_quoted() {
        let (_directory, store) = store();
        fs::write(store.token(), TOKEN).unwrap();
        for text in [
            "",
            "s3cret",
            "s3cret\r\nEvil: 1",
            &"s3cret.".repeat(7)[..43],
        ] {
            fs::write(store.credential(), text).unwrap();
            let error = store.proof(true).err().unwrap().to_string();
            assert!(!error.contains("s3cret"), "{error}");
            assert_eq!(fs::read_to_string(store.credential()).unwrap(), text);
        }
        fs::remove_file(store.credential()).unwrap();
        fs::write(store.token(), "s3cret").unwrap();
        let error = store.proof(true).err().unwrap().to_string();
        assert!(!error.contains("s3cret"), "{error}");
    }

    #[test]
    fn a_bad_token_does_not_keep_the_credential_back() {
        let (_directory, store) = store();
        fs::write(store.credential(), TOKEN).unwrap();
        for text in ["", "s3cret"] {
            fs::write(store.token(), text).unwrap();
            let proof = store.proof(true).unwrap();
            assert_eq!(shown(&proof), format!("Triple-C {TOKEN}"));
            assert!(!proof.with_token && !proof.is_new);
        }
        // One that cannot be read.
        fs::remove_file(store.token()).unwrap();
        fs::create_dir(store.token()).unwrap();
        assert!(!store.proof(true).unwrap().with_token);
    }

    #[test]
    fn a_proof_does_not_show_in_debug_text() {
        let (_directory, store) = store();
        fs::write(store.token(), TOKEN).unwrap();
        let proof = store.proof(true).unwrap();
        assert!(!format!("{:?}", proof.authorization).contains(TOKEN));
    }
}
