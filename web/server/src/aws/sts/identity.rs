//! Asks AWS whose credentials are. That needs no permission, so that it works also when a
//! policy refuses all else: then it is known that the credentials are good.

use axum::http::StatusCode;

use super::super::ec2::{AccountId, AsWhom};
use super::super::Region;
use super::Signer;
use super::{between, for_log, For, Refusal, Sts};

const ASKED: &str = "Action=GetCallerIdentity&Version=2011-06-15";

/// Who somebody is at AWS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub account: AccountId,
    /// The end of their name (ARN): `user/NAME`, `assumed-role/ROLE/SESSION` or `root`.
    pub name: String,
}

impl Identity {
    /// Nobody can limit what that may do.
    pub fn is_root(&self) -> bool {
        self.name == "root"
    }

    fn read(text: &str) -> Option<Identity> {
        let account = AccountId::parse(between(text, "Account")?)?;
        // arn:PARTITION:iam::ACCOUNT:NAME
        let mut parts = between(text, "Arn")?.splitn(6, ':');
        let name = parts.nth(5)?;
        // A path in it may have any sign, and it is shown to people.
        let name = name.chars().filter(|c| !c.is_control()).take(300);
        Some(Identity {
            account,
            name: name.collect(),
        })
    }
}

impl Sts {
    /// Whose the credentials are. [`Refusal::KeyUnknown`] is said also of the service's own.
    pub async fn identity(
        &self,
        region: &Region,
        who: &AsWhom,
        whose: For,
    ) -> Result<Identity, Refusal> {
        let whole = tokio::time::timeout(3 * self.limit, async {
            match who {
                AsWhom::Key(key) => {
                    let by = Signer {
                        id: &key.id,
                        secret: &key.secret,
                        token: None,
                    };
                    self.identity_of(region, &by, whose).await
                }
                AsWhom::Service(sts) => {
                    let own = sts.own().await?;
                    let by = Signer {
                        id: &own.id,
                        secret: &own.secret,
                        token: Some(&own.token),
                    };
                    let known = self.identity_of(region, &by, whose).await;
                    if known == Err(Refusal::KeyUnknown) {
                        // They have ended: whoever asks next gets others.
                        sts.forget_own(&own.id).await;
                    }
                    known
                }
            }
        });
        whole.await.unwrap_or_else(|_| {
            tracing::warn!("AWS took too long to say whose credentials are");
            Err(Refusal::Unreachable)
        })
    }

    async fn identity_of(
        &self,
        region: &Region,
        by: &Signer<'_>,
        whose: For,
    ) -> Result<Identity, Refusal> {
        let place = self.places.wait(whose).await;
        let answer = self.send(region, ASKED, by).await;
        drop(place);
        let (status, text) = answer?;
        if status == StatusCode::OK {
            return Identity::read(&text).ok_or_else(|| {
                tracing::warn!("AWS said whose credentials are in a way that cannot be read");
                Refusal::Other
            });
        }
        let code = between(&text, "Code").unwrap_or_default();
        let message = between(&text, "Message").unwrap_or_default();
        tracing::warn!(
            "AWS did not say whose credentials are ({}, {}): {}",
            status.as_u16(),
            for_log(code, by),
            for_log(message, by)
        );
        Err(
            Refusal::of_any(status, code, message).unwrap_or(match code {
                "InvalidClientTokenId"
                | "SignatureDoesNotMatch"
                | "InvalidSignatureException"
                | "UnrecognizedClientException"
                | "ExpiredToken"
                | "ExpiredTokenException" => Refusal::KeyUnknown,
                _ => Refusal::Other,
            }),
        )
    }
}
