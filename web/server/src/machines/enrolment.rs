//! What a new machine is told, so that it can enrol: a file, whichever way it gets there.

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Where the machine's programs look for what they need to enrol.
pub(super) const ENROL_FILE: &str = "/run/triple-c/enrol/enrol.json";
/// Where the agent listens in the machine, for its connector.
pub(super) const AGENT_ADDRESS: &str = "127.0.0.1:47900";

/// The machine's file.
#[derive(Serialize)]
pub(super) struct Enrolment<'a> {
    pub(super) version: u32,
    pub(super) system: Uuid,
    pub(super) token: &'a str,
    pub(super) connector: Value,
    pub(super) workspace: Value,
    pub(super) data: Value,
}

/// What cloud-init reads of the user data, once in the life of an instance: a later start
/// brings neither an old token nor the right to format the data disk.
#[derive(Serialize)]
struct CloudConfig<'a> {
    write_files: [File<'a>; 1],
}

#[derive(Serialize)]
struct File<'a> {
    path: &'a str,
    owner: &'a str,
    permissions: &'a str,
    content: &'a str,
}

impl Enrolment<'_> {
    /// The file, of at most so many bytes.
    pub(super) fn write(&self, most: usize) -> Result<Zeroizing<String>> {
        text("", self, most)
    }

    /// User data that puts the file in its place. JSON is YAML too. **Whoever is on the machine
    /// can read it, and so can the administrators of the account**: it holds nothing secret but
    /// the token, which is good once and not for long.
    pub(super) fn user_data(&self, most: usize) -> Result<Zeroizing<String>> {
        let content = self.write(most)?;
        let file = File {
            path: ENROL_FILE,
            owner: "root:root",
            permissions: "0600",
            content: &content,
        };
        let config = CloudConfig {
            write_files: [file],
        };
        text("#cloud-config\n", &config, most)
    }
}

/// No copy of what is secret is left in memory: the text has all its room from the start, and
/// does not move.
fn text(first: &str, value: &impl Serialize, most: usize) -> Result<Zeroizing<String>> {
    let mut text = Zeroizing::new(vec![0; most]);
    let context = "cannot write a machine's file";
    let place = text.get_mut(..first.len()).context(context)?;
    place.copy_from_slice(first.as_bytes());
    let mut rest = &mut text[first.len()..];
    serde_json::to_writer(&mut rest, value).context(context)?;
    let left = rest.len();
    text.truncate(most - left);
    let text = String::from_utf8(std::mem::take(&mut *text));
    Ok(Zeroizing::new(text.context("a machine's file is no text")?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The machine's own program is tested with the very same text.
    #[test]
    fn user_data_is_what_the_program_in_the_image_is_tested_with() {
        let file = Enrolment {
            version: 1,
            system: "11111111-2222-4333-8444-555555555555".parse().unwrap(),
            token: "not-a-real-token-not-a-real-token-not-a-rea",
            connector: json!({
                "url": "wss://tcw.example.com/connect",
                "ca": null,
                "agent": AGENT_ADDRESS,
            }),
            workspace: json!({ "image": "registry.example/workspace:1" }),
            data: json!({ "new": true }),
        };
        let tested = include_str!("../../../proxmox/tests/user-data");
        assert_eq!(&**file.user_data(4096).unwrap(), tested);
    }

    #[test]
    fn user_data_puts_the_same_file_in_its_place() {
        let file = Enrolment {
            version: 1,
            system: Uuid::from_u128(1),
            token: "fake",
            connector: json!({ "url": "wss://192.0.2.10/connect?a=\"b\"\\" }),
            workspace: json!({ "image": "image:1" }),
            data: json!({ "new": true }),
        };
        let data = file.user_data(4096).unwrap();
        let config = data.strip_prefix("#cloud-config\n").unwrap();
        let config: Value = serde_json::from_str(config).unwrap();
        let written = file.write(4096).unwrap();
        let there = json!({ "write_files": [{
            "path": "/run/triple-c/enrol/enrol.json",
            "owner": "root:root",
            "permissions": "0600",
            "content": &**written,
        }] });
        assert_eq!(config, there);
        assert!(file.user_data(200).is_err());
        assert!(file.user_data(3).is_err());
    }
}
