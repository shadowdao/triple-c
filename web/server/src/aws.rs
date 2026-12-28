//! What this service has to do with Amazon Web Services: temporary credentials for models on
//! Bedrock and for Polly, requests to Polly, and machines on EC2. Nothing here knows of
//! backends, users or terminals.
//!
//! **No request, row or variable names a host**: each is made of a [`Region`], which is
//! checked, or is a constant.

pub mod ec2;
mod own;
mod policy;
pub(crate) mod polly;
mod sign;
mod sts;

use std::fmt;

use zeroize::Zeroizing;

pub use own::EcsPath;
pub use policy::{session_policy, MOST as MOST_POLICY};
pub use polly::speech_policy;
pub use sts::identity::Identity;
pub(crate) use sts::Places;
pub use sts::{Elsewhere, For, Refusal, Session, Sts, Way, CALL, MOST_CALLS};

/// The most characters of a model's name. A session policy has room for only 2,048 with two of
/// them, and says each twice.
pub const MAX_MODEL: usize = 150;
const MAX_ROLE: usize = 500;

/// A separate AWS, with keys and names of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partition {
    Aws,
    UsGov,
}

impl Partition {
    /// As names of things in AWS (ARNs) have it.
    pub fn as_str(self) -> &'static str {
        match self {
            Partition::Aws => "aws",
            Partition::UsGov => "aws-us-gov",
        }
    }
}

/// Where in AWS. It becomes a part of host names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region(String);

impl Region {
    /// Regions as they are named for everybody and for GovCloud, also new ones. China, the
    /// European sovereign cloud and the isolated ones have other hosts, and nobody could try
    /// them.
    pub fn parse(given: &str) -> Option<Region> {
        let parts: Vec<&str> = given.split('-').collect();
        let (direction, number) = match parts[..] {
            ["us", "gov", direction, number] => (direction, number),
            ["cn", ..] => return None,
            [area, direction, number] if area.len() == 2 && is_lower(area) => (direction, number),
            _ => return None,
        };
        // Or `us-gov-1` would be one of everybody's.
        let is_good = is_lower(direction)
            && direction != "gov"
            && direction.len() <= 20
            && (1..=2).contains(&number.len())
            && number.bytes().all(|byte| byte.is_ascii_digit());
        is_good.then(|| Region(given.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn partition(&self) -> Partition {
        match self.0.starts_with("us-gov-") {
            true => Partition::UsGov,
            false => Partition::Aws,
        }
    }

    /// Where Claude Code finds the models.
    pub fn bedrock_address(&self) -> String {
        format!("https://bedrock-runtime.{}.amazonaws.com", self.0)
    }

    /// Where temporary credentials are.
    pub fn sts_host(&self) -> String {
        format!("sts.{}.amazonaws.com", self.0)
    }

    /// Where text becomes sound.
    pub fn polly_host(&self) -> String {
        format!("polly.{}.amazonaws.com", self.0)
    }

    /// Where machines are.
    pub fn ec2_host(&self) -> String {
        format!("ec2.{}.amazonaws.com", self.0)
    }
}

fn is_lower(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// Whether it is only made of ASCII letters, digits and `signs`, and of at least one.
fn is_made_of(text: &str, signs: &str) -> bool {
    let is_good = |c: char| c.is_ascii_alphanumeric() || signs.contains(c);
    !text.is_empty() && text.chars().all(is_good)
}

fn is_account(text: &str) -> bool {
    text.len() == 12 && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A long-lived key of a user in AWS.
#[derive(Clone)]
pub struct AccessKey {
    pub id: String,
    secret: Zeroizing<String>,
}

/// Why a text is no [`AccessKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoKey {
    /// It ends by itself, and needs a third part.
    Temporary,
    /// It is for Bedrock alone, and makes no other credentials.
    ForBedrock,
    Malformed,
}

impl AccessKey {
    /// `ACCESS_KEY_ID:SECRET_ACCESS_KEY`.
    pub fn parse(given: &str) -> Result<AccessKey, NoKey> {
        if given.starts_with("ASIA") {
            return Err(NoKey::Temporary);
        }
        if given.starts_with("ABSK") || given.starts_with("bedrock-api-key-") {
            return Err(NoKey::ForBedrock);
        }
        let (id, secret) = given.split_once(':').ok_or(NoKey::Malformed)?;
        let is_good = id.starts_with("AKIA")
            && (16..=128).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            && (16..=128).contains(&secret.len())
            && is_made_of(secret, "/+=");
        match is_good {
            true => Ok(AccessKey {
                id: id.into(),
                secret: Zeroizing::new(secret.into()),
            }),
            false => Err(NoKey::Malformed),
        }
    }
}

impl fmt::Debug for AccessKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessKey(<redacted>)")
    }
}

/// A role in AWS that others can take on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleArn(String);

impl RoleArn {
    /// `arn:PARTITION:iam::ACCOUNT:role/PATH/NAME`, in this partition.
    pub fn parse(given: &str, partition: Partition) -> Option<RoleArn> {
        let rest = given
            .strip_prefix("arn:")?
            .strip_prefix(partition.as_str())?;
        let (account, name) = rest.strip_prefix(":iam::")?.split_once(":role/")?;
        let is_good = given.len() <= MAX_ROLE
            && is_account(account)
            && name.split('/').all(|part| is_made_of(part, "+=,.@_-"));
        is_good.then(|| RoleArn(given.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What somebody has entered to get temporary credentials with.
#[derive(Debug)]
pub enum Signs {
    Key(AccessKey),
    KeyAndRole(AccessKey, RoleArn),
    /// With what this service is itself at AWS.
    Role(RoleArn),
}

impl Signs {
    pub fn of(key: Option<AccessKey>, role: Option<RoleArn>) -> Option<Signs> {
        Some(match (key, role) {
            (Some(key), None) => Signs::Key(key),
            (Some(key), Some(role)) => Signs::KeyAndRole(key, role),
            (None, Some(role)) => Signs::Role(role),
            (None, None) => return None,
        })
    }

    pub fn way(&self) -> Way<'_> {
        match self {
            Signs::Key(key) => Way::Key(key),
            Signs::KeyAndRole(key, role) => Way::KeyAndRole(key, role),
            Signs::Role(role) => Way::OwnAndRole(role),
        }
    }
}

/// A model as Bedrock calls it. **It becomes a part of a policy**, so it has no sign that
/// means something there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Model {
    /// The model itself, in the one region: `anthropic.…`.
    Itself(String),
    /// An inference profile, which leads to a model in one or more regions: the end of its
    /// name in AWS, with the account if that was given.
    Profile { account: Option<String>, id: String },
}

impl Model {
    /// `anthropic.…`, `PREFIX.anthropic.…`, or the ARN of an inference profile or an
    /// application inference profile in this region. `[1m]`, which only Claude Code
    /// understands, may follow.
    pub fn parse(given: &str, region: &Region) -> Option<Model> {
        if given.len() > MAX_MODEL {
            return None;
        }
        let name = given.strip_suffix("[1m]").unwrap_or(given);
        let Some(rest) = name.strip_prefix("arn:") else {
            return match name.split_once('.')? {
                ("anthropic", model) if is_model(model) => Some(Model::Itself(name.into())),
                _ if is_profile(name) => Some(Model::Profile {
                    account: None,
                    id: format!("inference-profile/{name}"),
                }),
                _ => None,
            };
        };
        let rest = rest.strip_prefix(region.partition().as_str())?;
        let rest = rest
            .strip_prefix(":bedrock:")?
            .strip_prefix(region.as_str())?;
        let (account, id) = rest.strip_prefix(':')?.split_once(':')?;
        let is_good = is_account(account)
            && match id.split_once('/')? {
                ("inference-profile", name) => is_profile(name),
                ("application-inference-profile", name) => is_made_of(name, ""),
                _ => false,
            };
        is_good.then(|| Model::Profile {
            account: Some(account.into()),
            id: id.into(),
        })
    }
}

/// What comes after `anthropic.`.
fn is_model(text: &str) -> bool {
    is_made_of(text, ".:_-")
}

fn is_profile(name: &str) -> bool {
    let parts = name.split_once('.');
    parts.is_some_and(|(prefix, model)| {
        prefix != "anthropic"
            && is_made_of(prefix, "-")
            && model.strip_prefix("anthropic.").is_some_and(is_model)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_not_in_debug() {
        let key = AccessKey::parse("AKIAFAKEFAKE1234:not/a+real=secret").unwrap();
        assert_eq!(*key.secret, "not/a+real=secret");
        assert_eq!(format!("{key:?}"), "AccessKey(<redacted>)");
    }

    #[test]
    fn a_profile_has_its_account_if_it_was_given() {
        let region = Region::parse("us-gov-east-1").unwrap();
        let parse = |name: &str| Model::parse(name, &region).unwrap();
        let profile = |account: Option<&str>, id: &str| Model::Profile {
            account: account.map(Into::into),
            id: id.into(),
        };
        assert_eq!(
            parse("anthropic.m[1m]"),
            Model::Itself("anthropic.m".into())
        );
        assert_eq!(
            parse("us-gov.anthropic.m"),
            profile(None, "inference-profile/us-gov.anthropic.m")
        );
        let arn = "arn:aws-us-gov:bedrock:us-gov-east-1:123456789012";
        assert_eq!(
            parse(&format!("{arn}:application-inference-profile/a1[1m]")),
            profile(Some("123456789012"), "application-inference-profile/a1")
        );
    }
}
