//! What a secret holds, which values will do, and how one is written down to
//! be sealed.

use std::fmt;
use std::net::Ipv6Addr;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::variable::{variable_rule, VariableRule};
use crate::error::ApiError;
use crate::ssh_keys::SshKey;

const MAX_BYTES: usize = 64 * 1024;
const MAX_USERNAME: usize = 256;
/// Those of the known hosts have less than 1 KiB.
const MAX_TOKEN: usize = 4 * 1024;
pub const MAX_VARIABLE: usize = 128;

/// A secret's value. In JSON, both in requests and sealed, it is
/// `{"<kind>": {<fields>}}`. An SSH key is never one in a request: it has to be read
/// first, see [`crate::ssh_keys::Given`].
///
/// It has no `Serialize`, so that no response can hold one, and its `Debug`
/// shows the kind alone. What is secret is cleared from memory when dropped.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SecretValue {
    AnthropicApiKey {
        key: Zeroizing<String>,
    },
    Bedrock {
        access_key_id: Zeroizing<String>,
        secret_access_key: Zeroizing<String>,
        region: String,
    },
    Git {
        host: String,
        username: String,
        token: Zeroizing<String>,
    },
    Env {
        variable: String,
        value: Zeroizing<String>,
    },
    #[serde(skip_deserializing)]
    SshKey(Box<SshKey>),
}

/// [`SecretValue::SshKey`] as it was sealed.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Sealed {
    SshKey {
        key: Zeroizing<String>,
        hosts: Vec<String>,
        host_keys: Vec<String>,
        made_here: bool,
    },
}

/// [`SecretValue`] on its way to be sealed.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Plain<'a> {
    AnthropicApiKey {
        key: &'a str,
    },
    Bedrock {
        access_key_id: &'a str,
        secret_access_key: &'a str,
        region: &'a str,
    },
    Git {
        host: &'a str,
        username: &'a str,
        token: &'a str,
    },
    Env {
        variable: &'a str,
        value: &'a str,
    },
    SshKey {
        key: &'a str,
        hosts: &'a [String],
        host_keys: &'a [String],
        made_here: bool,
    },
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretValue({}, <redacted>)", self.kind())
    }
}

impl SecretValue {
    /// As the database and the API write it.
    pub fn kind(&self) -> &'static str {
        match self {
            SecretValue::AnthropicApiKey { .. } => "anthropic_api_key",
            SecretValue::Bedrock { .. } => "bedrock",
            SecretValue::Git { .. } => "git",
            SecretValue::Env { .. } => "env",
            SecretValue::SshKey(_) => "ssh_key",
        }
    }

    /// The part that is not secret, and is shown.
    pub fn meta(&self) -> Value {
        match self {
            SecretValue::AnthropicApiKey { .. } => json!({}),
            SecretValue::Bedrock { region, .. } => json!({ "region": region }),
            SecretValue::Git { host, username, .. } => {
                json!({ "host": host, "username": username })
            }
            SecretValue::Env { variable, .. } => json!({ "variable": variable }),
            SecretValue::SshKey(key) => key.meta(),
        }
    }

    /// Whether every field will do. An error names the field and does not
    /// quote it, except for a reserved variable's name. Whether a variable is
    /// for admins depends on more than the value, and is not checked here.
    pub fn check(&self) -> Result<(), ApiError> {
        match self {
            SecretValue::AnthropicApiKey { key } => check_word("key", key),
            SecretValue::Bedrock {
                access_key_id,
                secret_access_key,
                region,
            } => {
                check_word("access_key_id", access_key_id)?;
                check_word("secret_access_key", secret_access_key)?;
                check_region(region)
            }
            SecretValue::Git {
                host,
                username,
                token,
            } => {
                if !is_host(host) {
                    return invalid("host must be a host name or address, with or without a port");
                }
                check_word("username", username)?;
                if username.chars().count() > MAX_USERNAME {
                    return invalid(format!(
                        "username must be at most {MAX_USERNAME} characters"
                    ));
                }
                check_word("token", token)?;
                if token.len() > MAX_TOKEN {
                    return invalid(format!("token must be at most {} KiB", MAX_TOKEN / 1024));
                }
                Ok(())
            }
            SecretValue::Env { variable, value } => {
                // First: without a value the name may be the end of another one, which no
                // error may name.
                check_size("value", value)?;
                check_variable(variable)?;
                if value.contains('\0') {
                    return invalid("value must not contain a NUL character");
                }
                Ok(())
            }
            // There is none that was not checked.
            SecretValue::SshKey(_) => Ok(()),
        }
    }

    pub(crate) fn to_json(&self) -> Zeroizing<Vec<u8>> {
        let ssh_key;
        let (plain, length) = match self {
            SecretValue::AnthropicApiKey { key } => (Plain::AnthropicApiKey { key }, key.len()),
            SecretValue::Bedrock {
                access_key_id,
                secret_access_key,
                region,
            } => (
                Plain::Bedrock {
                    access_key_id,
                    secret_access_key,
                    region,
                },
                access_key_id.len() + secret_access_key.len() + region.len(),
            ),
            SecretValue::Git {
                host,
                username,
                token,
            } => (
                Plain::Git {
                    host,
                    username,
                    token,
                },
                host.len() + username.len() + token.len(),
            ),
            SecretValue::Env { variable, value } => {
                (Plain::Env { variable, value }, variable.len() + value.len())
            }
            SecretValue::SshKey(key) => {
                let (hosts, host_keys) = (key.hosts().names(), key.hosts().keys());
                ssh_key = key.sealed_form();
                let (key, made_here) = (&*ssh_key.0, ssh_key.1);
                let plain = Plain::SshKey {
                    key,
                    hosts,
                    host_keys,
                    made_here,
                };
                let others = hosts.iter().chain(host_keys).map(String::len);
                (plain, key.len() + others.sum::<usize>())
            }
        };
        // Enough for the names, and for six characters to escape each byte: a
        // buffer that grew would leave a copy behind.
        let mut json = Zeroizing::new(Vec::with_capacity(256 + 6 * length));
        serde_json::to_writer(&mut *json, &plain).expect("cannot write JSON to memory");
        json
    }

    /// `None` if this is not what [`SecretValue::to_json`] wrote. Why not is
    /// left out, because it can quote the value.
    pub(crate) fn from_json(json: &[u8]) -> Option<SecretValue> {
        if let Ok(value) = serde_json::from_slice(json) {
            return Some(value);
        }
        let Sealed::SshKey {
            key,
            hosts,
            host_keys,
            made_here,
        } = serde_json::from_slice(json).ok()?;
        let key = SshKey::from_sealed(&key, hosts, host_keys, made_here)?;
        Some(SecretValue::SshKey(Box::new(key)))
    }
}

fn invalid(message: impl Into<String>) -> Result<(), ApiError> {
    Err(ApiError::Invalid(message.into()))
}

fn check_size(field: &str, value: &str) -> Result<(), ApiError> {
    if value.is_empty() || value.len() > MAX_BYTES {
        return invalid(format!("{field} must be 1 byte to 64 KiB"));
    }
    Ok(())
}

fn check_word(field: &str, value: &str) -> Result<(), ApiError> {
    check_size(field, value)?;
    if value.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return invalid(format!(
            "{field} must not contain whitespace or control characters"
        ));
    }
    Ok(())
}

fn check_region(region: &str) -> Result<(), ApiError> {
    let known = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-');
    if !(1..=32).contains(&region.len()) || !region.bytes().all(known) {
        return invalid("region must be 1 to 32 lowercase letters, digits and hyphens");
    }
    Ok(())
}

fn check_variable(variable: &str) -> Result<(), ApiError> {
    let known = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    if !(1..=MAX_VARIABLE).contains(&variable.len())
        || variable.starts_with(|c: char| c.is_ascii_digit())
        || !variable.bytes().all(known)
    {
        return invalid(format!(
            "variable must be 1 to {MAX_VARIABLE} letters, digits and underscores, \
             and not start with a digit"
        ));
    }
    if variable_rule(variable) == VariableRule::Nobody {
        return invalid(format!("variable {variable} is reserved"));
    }
    Ok(())
}

/// Whether `text` is a host name, an IPv4 address or an IPv6 address in
/// brackets, with or without a port, and nothing else.
fn is_host(text: &str) -> bool {
    let (is_known, port) = if let Some(rest) = text.strip_prefix('[') {
        let Some((address, rest)) = rest.split_once(']') else {
            return false;
        };
        let port = match rest.strip_prefix(':') {
            Some(port) => Some(port),
            None if rest.is_empty() => None,
            None => return false,
        };
        (address.parse::<Ipv6Addr>().is_ok(), port)
    } else {
        match text.split_once(':') {
            Some((name, port)) => (is_host_name(name), Some(port)),
            None => (is_host_name(text), None),
        }
    };
    is_known && port.is_none_or(is_port)
}

fn is_host_name(name: &str) -> bool {
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    name.len() <= 253 && name.split('.').all(is_label)
}

fn is_port(port: &str) -> bool {
    // `parse` alone would take a plus sign.
    port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One of each kind, with `secret` in every secret field.
    fn each(secret: &str) -> [SecretValue; 4] {
        let secret = || Zeroizing::new(secret.to_owned());
        [
            SecretValue::AnthropicApiKey { key: secret() },
            SecretValue::Bedrock {
                access_key_id: secret(),
                secret_access_key: secret(),
                region: "eu-west-1".into(),
            },
            SecretValue::Git {
                host: "git.example.com".into(),
                username: "bot".into(),
                token: secret(),
            },
            SecretValue::Env {
                variable: "NAME".into(),
                value: secret(),
            },
        ]
    }

    fn error(value: &SecretValue) -> String {
        match value.check() {
            Err(ApiError::Invalid(message)) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn debug_and_meta_hide_the_value() {
        for value in each("marker") {
            let debug = format!("{value:?} {value:#?}");
            assert!(debug.contains(value.kind()), "{debug}");
            assert!(!debug.contains("marker"), "{debug}");
            assert!(!value.meta().to_string().contains("marker"));
        }
    }

    /// Stored values must keep opening, so this form cannot change.
    #[test]
    fn json_form_is_fixed_and_reads_back() {
        let expected = [
            r#"{"anthropic_api_key":{"key":"a\"\n\u0001é"}}"#,
            r#"{"bedrock":{"access_key_id":"a\"\n\u0001é","secret_access_key":"a\"\n\u0001é","region":"eu-west-1"}}"#,
            r#"{"git":{"host":"git.example.com","username":"bot","token":"a\"\n\u0001é"}}"#,
            r#"{"env":{"variable":"NAME","value":"a\"\n\u0001é"}}"#,
        ];
        for (value, expected) in each("a\"\n\u{1}é").iter().zip(expected) {
            let json = value.to_json();
            assert_eq!(std::str::from_utf8(&json).unwrap(), expected);
            let read = SecretValue::from_json(&json).unwrap();
            assert_eq!(*read.to_json(), *json);
        }
    }

    #[test]
    fn the_json_buffer_never_grows() {
        // The character with the longest escape, for its size.
        let secret = "\u{1}".repeat(MAX_BYTES);
        for value in each(&secret) {
            let fields = if value.kind() == "bedrock" { 2 } else { 1 };
            let json = value.to_json();
            let at_least = 256 + 6 * fields * MAX_BYTES;
            // One that grew would have doubled.
            assert!(json.capacity() >= json.len());
            assert!(json.capacity() < at_least + 256, "{}", json.capacity());
        }
        // Of an SSH key nothing is escaped, so it is the length that has to be counted.
        let given = json!({ "make": true, "hosts": ["box"] });
        let given: crate::ssh_keys::Given = serde_json::from_value(given).unwrap();
        let wanted = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async { given.read(&Default::default(), uuid::Uuid::nil()).await });
        let key = wanted.ok().unwrap().whole().unwrap();
        let length = key.sealed_form().0.len();
        let json = SecretValue::SshKey(Box::new(key)).to_json();
        assert!(json.capacity() >= 256 + 6 * length, "{}", json.capacity());
    }

    #[test]
    fn sizes_are_1_byte_to_64_kib() {
        for secret in ["a".to_owned(), "é".repeat(MAX_BYTES / 2)] {
            for value in each(&secret) {
                let is_long_token = value.kind() == "git" && secret.len() > MAX_TOKEN;
                assert_eq!(value.check().is_ok(), !is_long_token, "{value:?}");
            }
        }
        for secret in [String::new(), "a".repeat(MAX_BYTES + 1)] {
            for value in each(&secret) {
                let error = error(&value);
                assert!(error.ends_with("must be 1 byte to 64 KiB"), "{error}");
            }
        }
    }

    #[test]
    fn a_git_token_is_at_most_4_kib() {
        let git = |token: &str| each(token).into_iter().nth(2).unwrap();
        assert!(git(&"é".repeat(2 * 1024)).check().is_ok());
        let error = error(&git(&"a".repeat(4 * 1024 + 1)));
        assert_eq!(error, "token must be at most 4 KiB");
    }

    #[test]
    fn only_an_environment_value_may_hold_whitespace() {
        for bad in ["mark er", "marker\n", "mark\u{a0}er", "mark\u{7f}er", "\t"] {
            for value in each(bad) {
                if value.kind() == "env" {
                    assert!(value.check().is_ok(), "{bad:?}");
                    continue;
                }
                let error = error(&value);
                assert!(error.contains("whitespace or control"), "{error}");
                assert!(!error.contains("mark"), "{error}");
            }
        }
        let [.., env] = each("a\0b");
        assert_eq!(error(&env), "value must not contain a NUL character");
    }

    #[test]
    fn git_usernames_are_words() {
        let (longest, too_long) = ("é".repeat(256), "é".repeat(257));
        for (username, good) in [
            ("bot", true),
            ("a@b.c", true),
            (&*longest, true),
            ("", false),
            ("a b", false),
            (&*too_long, false),
        ] {
            let value = SecretValue::Git {
                host: "git.example.com".into(),
                username: username.into(),
                token: Zeroizing::new("t".into()),
            };
            assert_eq!(value.check().is_ok(), good, "{username:?}");
        }
    }

    #[test]
    fn regions() {
        for good in ["eu-west-1", "a", &"a".repeat(32)] {
            assert!(check_region(good).is_ok(), "{good}");
        }
        for bad in ["", "EU-west-1", "eu_west", "eu west", "é", &"a".repeat(33)] {
            assert!(check_region(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn variables() {
        let (longest, too_long) = ("A".repeat(128), "A".repeat(129));
        for good in ["A", "_", "a1", "PATHS", "MY_PATH", "TRIPLEC", &longest] {
            assert!(check_variable(good).is_ok(), "{good}");
        }
        for bad in ["", "1A", "A-B", "A B", "A=B", "A\n", "É", "A\0", &too_long] {
            assert!(check_variable(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hosts() {
        for good in [
            "git.example.com",
            "localhost",
            "GIT-1.example.com:3000",
            "192.0.2.1:22",
            "[2001:db8::1]",
            "[::1]:65535",
        ] {
            assert!(is_host(good), "{good}");
        }
        for bad in [
            "",
            ":3000",
            "https://git.example.com",
            "git.example.com/",
            "git.example.com/a",
            "bot@git.example.com",
            "git.example.com:",
            "git.example.com:0",
            "git.example.com:+1",
            "git.example.com:65536",
            "git.example.com:1:2",
            "git..example.com",
            ".example.com",
            "-a.example.com",
            "a-.example.com",
            "git example.com",
            "git.example.com\n",
            "gít.example.com",
            "*.example.com",
            "::1",
            "[::1",
            "[::1]3000",
            "[git.example.com]",
            &"a".repeat(64),
            &["a"; 128].join("."),
        ] {
            assert!(!is_host(bad), "{bad:?}");
        }
    }
}
