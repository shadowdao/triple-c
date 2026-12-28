//! Asks AWS for temporary credentials (Security Token Service, STS).
//!
//! **There are none without a policy**, which a role would otherwise hand out with all that it
//! may do. What AWS says goes to the log, without what is secret; a person reads a
//! [`Refusal::sentence`].

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::http::{header, HeaderValue, StatusCode};
use chrono::{DateTime, Utc};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Certificate};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::form_urlencoded::Serializer;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::own::{EcsPath, Own};
use super::sign::{self, Signer, ToSign};
use super::{is_made_of, AccessKey, Region, RoleArn};
use crate::memory::Each;

pub(super) mod identity;

/// How many requests there are at once.
pub const MOST_CALLS: usize = 4;
/// How many of them can be for one person, and how many for one backend.
const MOST_FOR_ONE: usize = 2;
/// What each takes beside its socket: TLS, the headers of the answer, of which 400 KiB are read
/// at most, and [`MOST_READ`]. It is counted with the request that needs the credentials.
pub const CALL: usize = 512 * 1024;
/// How much of an answer is read. One has about 2 KiB.
const MOST_READ: usize = 64 * 1024;
/// How long AWS may take for each request.
const LIMIT: Duration = Duration::from_secs(5);
/// In seconds. With a role it is also the most for credentials that are made with those of
/// another role, as the service has in AWS.
const LASTS: &str = "3600";
pub(super) const FORM: &str = "application/x-www-form-urlencoded; charset=utf-8";
/// How much of what AWS says is in the log.
const MOST_SAID: usize = 400;

/// Temporary credentials.
pub struct Session {
    /// No secret: AWS writes it into its logs.
    pub id: String,
    pub secret: Zeroizing<String>,
    pub token: Zeroizing<String>,
    pub ends: DateTime<Utc>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Session");
        shown.field("id", &self.id).field("ends", &self.ends);
        shown.finish_non_exhaustive()
    }
}

/// As what credentials are asked for.
#[derive(Debug, Clone, Copy)]
pub enum Way<'a> {
    /// As the user whose key it is.
    Key(&'a AccessKey),
    /// As a role that this user may take on.
    KeyAndRole(&'a AccessKey, &'a RoleArn),
    /// As a role that this service may take on, with what it is itself at AWS.
    OwnAndRole(&'a RoleArn),
}

impl Way<'_> {
    /// What AWS is asked.
    fn form(&self, policy: &str, name: &str) -> String {
        let mut form = Serializer::new(String::new());
        form.append_pair("Version", "2011-06-15")
            .append_pair("DurationSeconds", LASTS)
            .append_pair("Policy", policy);
        match self {
            Way::Key(_) => form
                .append_pair("Action", "GetFederationToken")
                .append_pair("Name", name),
            Way::KeyAndRole(_, role) | Way::OwnAndRole(role) => form
                .append_pair("Action", "AssumeRole")
                .append_pair("RoleArn", role.as_str())
                .append_pair("RoleSessionName", name),
        };
        form.finish()
    }
}

/// For whom credentials are, so that one cannot take the places of all.
#[derive(Debug, Clone, Copy)]
pub struct For {
    /// Also what AWS's logs have.
    pub person: Uuid,
    pub backend: Uuid,
}

/// Instead of a person's ID, which none has: what voice services do is for nobody that AWS
/// is told of.
const VOICES: Uuid = Uuid::nil();

impl For {
    /// For a voice service. All of them together have the places of one person.
    pub fn voices(service: Uuid) -> For {
        For {
            person: VOICES,
            backend: service,
        }
    }

    /// 32 letters and digits at most: AWS takes no more.
    fn name(self) -> String {
        match self.person {
            VOICES => "TripleCVoice".into(),
            person => person.simple().to_string(),
        }
    }
}

/// Why there are no credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    KeyUnknown,
    RoleRefused,
    NotAllowed,
    RegionOff,
    Clock,
    PolicyTooLarge,
    NoIdentity,
    Unreachable,
    Other,
}

impl Refusal {
    /// By which a page chooses its words.
    pub fn as_str(self) -> &'static str {
        match self {
            Refusal::KeyUnknown => "key",
            Refusal::RoleRefused => "role",
            Refusal::NotAllowed => "temporary",
            Refusal::RegionOff => "region",
            Refusal::Clock => "clock",
            Refusal::NoIdentity => "identity",
            Refusal::Unreachable => "unreachable",
            Refusal::PolicyTooLarge | Refusal::Other => "other",
        }
    }

    pub fn sentence(self) -> &'static str {
        match self {
            Refusal::KeyUnknown => {
                "AWS does not accept the key of the backend: it was removed or turned off, or is \
                 mistyped, or the account has not turned on this region"
            }
            Refusal::RoleRefused => {
                "AWS does not let the backend take on its role: the role has to trust the user of \
                 the key, or else this service, which has to be allowed sts:AssumeRole for it"
            }
            Refusal::NotAllowed => {
                "the user of the backend's key may not make temporary credentials: it needs \
                 sts:GetFederationToken"
            }
            Refusal::RegionOff => "the AWS account has not turned on the region of the backend",
            Refusal::Clock => {
                "AWS does not accept requests of this service, because its clock is wrong: an \
                 admin has to set it"
            }
            Refusal::PolicyTooLarge => {
                "the names of the backend's models are too long for AWS together"
            }
            Refusal::NoIdentity => {
                "this service has no AWS role of its own: the backend needs a key"
            }
            Refusal::Unreachable => "AWS cannot be reached at the moment: try again later",
            Refusal::Other => {
                "AWS refuses access for the backend: an admin finds the reason in the log of this \
                 service"
            }
        }
    }

    /// What it means that AWS answered with this, if that is the same whatever was asked.
    fn of_any(status: StatusCode, code: &str, message: &str) -> Option<Refusal> {
        // AWS says so by the code of a wrong signature, and an admin would replace a good key.
        let is_late = |message: &str| {
            message.starts_with("Signature expired")
                || message.starts_with("Signature not yet current")
        };
        Some(match code {
            _ if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
                Refusal::Unreachable
            }
            "Throttling" | "ThrottlingException" | "RequestLimitExceeded" => Refusal::Unreachable,
            "RequestExpired" | "RequestTimeTooSkewed" => Refusal::Clock,
            "SignatureDoesNotMatch" | "InvalidSignatureException" if is_late(message) => {
                Refusal::Clock
            }
            "RegionDisabledException" | "RegionDisabled" => Refusal::RegionOff,
            _ => return None,
        })
    }

    /// The same for temporary credentials.
    fn of(status: StatusCode, code: &str, message: &str, way: &Way<'_>) -> Refusal {
        Refusal::of_any(status, code, message).unwrap_or(match code {
            "InvalidClientTokenId"
            | "SignatureDoesNotMatch"
            | "InvalidSignatureException"
            | "UnrecognizedClientException" => match way {
                Way::Key(_) | Way::KeyAndRole(..) => Refusal::KeyUnknown,
                Way::OwnAndRole(_) => Refusal::Other,
            },
            "AccessDenied" | "AccessDeniedException" => match way {
                Way::Key(_) => Refusal::NotAllowed,
                Way::KeyAndRole(..) | Way::OwnAndRole(_) => Refusal::RoleRefused,
            },
            "PackedPolicyTooLarge" | "PackedPolicyTooLargeException" => Refusal::PolicyTooLarge,
            _ => Refusal::Other,
        })
    }
}

/// Leads every request to one place, whatever its host is, for how long. Only for tests.
#[derive(Clone)]
pub struct Elsewhere {
    pub address: SocketAddr,
    /// The same for whoever says who this service is, without TLS.
    pub metadata: SocketAddr,
    /// The authority of its certificates.
    pub ca: String,
    /// How long it may take for each request.
    pub limit: Duration,
    /// How long whoever says who this service is may take for each request.
    pub metadata_limit: Duration,
    /// How long it is remembered that they say nothing.
    pub remembers: Duration,
}

pub(super) struct Only(pub(super) SocketAddr);

impl Resolve for Only {
    fn resolve(&self, _: Name) -> Resolving {
        let found: Addrs = Box::new(std::iter::once(self.0));
        Box::pin(async move { Ok(found) })
    }
}

/// What came back: how it went, and the text.
type Answer = (StatusCode, Zeroizing<String>);

pub struct Sts {
    http: reqwest::Client,
    places: Places,
    limit: Duration,
    own: Own,
}

/// Why AWS gave none, and whether it does not know what the request was signed with: that
/// has ended, or its role was replaced.
struct No {
    why: Refusal,
    is_unknown: bool,
}

/// Places for what waits for AWS. A region that does not answer holds each for some seconds, so
/// nobody gets all of them: neither one backend nor one person, and of a person's not all for
/// one backend.
pub(crate) struct Places {
    of_both: Each<(Uuid, Uuid)>,
    of_people: Each<Uuid>,
    of_backends: Each<Uuid>,
    of_all: Arc<Semaphore>,
}

impl Places {
    /// `for_both` is for one person and one backend, `for_one` for either of them.
    pub(crate) fn new(for_both: usize, for_one: usize, all: usize) -> Places {
        Places {
            of_both: Each::new(for_both),
            of_people: Each::new(for_one),
            of_backends: Each::new(for_one),
            of_all: Arc::new(Semaphore::new(all)),
        }
    }

    /// What is everybody's comes last, so that nobody holds it who waits for their own.
    pub(crate) async fn wait(&self, whose: For) -> Vec<OwnedSemaphorePermit> {
        let mut taken = Vec::with_capacity(4);
        for places in [
            self.of_both.of((whose.person, whose.backend)),
            self.of_people.of(whose.person),
            self.of_backends.of(whose.backend),
            self.of_all.clone(),
        ] {
            // None of them is ever closed.
            taken.extend(places.acquire_owned().await);
        }
        taken
    }
}

impl From<Refusal> for No {
    fn from(why: Refusal) -> No {
        No {
            why,
            is_unknown: false,
        }
    }
}

impl Sts {
    pub fn new(ecs: Option<EcsPath>, elsewhere: Option<Elsewhere>) -> Result<Sts> {
        let own = Own::new(ecs, elsewhere.as_ref())?;
        let limit = elsewhere.as_ref().map_or(LIMIT, |to| to.limit);
        let mut http = reqwest::Client::builder()
            .timeout(limit)
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // There is little to ask, and whatever is kept takes memory.
            .pool_max_idle_per_host(0);
        if let Some(to) = elsewhere {
            http = http
                .dns_resolver(Arc::new(Only(to.address)))
                .tls_certs_only([Certificate::from_pem(to.ca.as_bytes())?]);
        }
        Ok(Sts {
            http: http.build().context("cannot set up requests to AWS")?,
            places: Places::new(1, MOST_FOR_ONE, MOST_CALLS),
            limit,
            own,
        })
    }

    /// What this service is itself at AWS, for as long as that lasts. Whoever keeps it for later
    /// may find that it has ended.
    pub(super) async fn own(&self) -> Result<Arc<Session>, Refusal> {
        self.own.get().await
    }

    /// AWS does not take these any more: whoever asks next gets others.
    pub(super) async fn forget_own(&self, id: &str) {
        self.own.forget(id).await;
    }

    /// Credentials for an hour, which can do no more than `policy` says. It knows nothing of
    /// what that is.
    pub async fn issue(
        &self,
        region: &Region,
        way: Way<'_>,
        policy: &str,
        whose: For,
    ) -> Result<Session, Refusal> {
        // All of it, also until there is a place: whoever waits for it has little time.
        let whole = tokio::time::timeout(3 * self.limit, self.ask(region, way, policy, whose));
        whole.await.unwrap_or_else(|_| {
            tracing::warn!("AWS took too long to give temporary credentials");
            Err(Refusal::Unreachable)
        })
    }

    async fn ask(
        &self,
        region: &Region,
        way: Way<'_>,
        policy: &str,
        whose: For,
    ) -> Result<Session, Refusal> {
        let form = way.form(policy, &whose.name());
        let mut is_again = false;
        loop {
            // Before there is a place: it can take some seconds.
            let own = match way {
                Way::Key(_) | Way::KeyAndRole(..) => None,
                Way::OwnAndRole(_) => Some(self.own.get().await?),
            };
            let by = match (&way, &own) {
                (Way::Key(key) | Way::KeyAndRole(key, _), _) => Signer {
                    id: &key.id,
                    secret: &key.secret,
                    token: None,
                },
                (Way::OwnAndRole(_), Some(own)) => Signer {
                    id: &own.id,
                    secret: &own.secret,
                    token: Some(&own.token),
                },
                (Way::OwnAndRole(_), None) => return Err(Refusal::NoIdentity),
            };
            let place = self.places.wait(whose).await;
            let answer = self.ask_as(region, &way, &form, &by).await;
            drop(place);
            match (answer, own) {
                (Err(no), Some(own)) if no.is_unknown && !is_again => {
                    self.own.forget(&own.id).await;
                    is_again = true;
                }
                (answer, _) => return answer.map_err(|no| no.why),
            }
        }
    }

    async fn ask_as(
        &self,
        region: &Region,
        way: &Way<'_>,
        form: &str,
        by: &Signer<'_>,
    ) -> Result<Session, No> {
        let (status, text) = self.send(region, form, by).await?;
        if status.is_success() {
            return read(&text).ok_or_else(|| {
                tracing::warn!("AWS gave temporary credentials that cannot be read");
                Refusal::Other.into()
            });
        }
        let code = between(&text, "Code").unwrap_or_default();
        let message = between(&text, "Message").unwrap_or_default();
        tracing::warn!(
            "AWS gave no temporary credentials ({}, {}): {}",
            status.as_u16(),
            for_log(code, by),
            for_log(message, by)
        );
        Err(No {
            why: Refusal::of(status, code, message, way),
            is_unknown: matches!(
                code,
                "ExpiredToken"
                    | "ExpiredTokenException"
                    | "InvalidClientTokenId"
                    | "UnrecognizedClientException"
            ),
        })
    }

    /// Once more if nothing came back, or AWS had a fault. Whatever it refuses, it would refuse
    /// again.
    async fn send(&self, region: &Region, body: &str, by: &Signer<'_>) -> Result<Answer, Refusal> {
        let mut answer = self.send_once(region, body, by).await;
        if !matches!(&answer, Ok((status, _)) if !status.is_server_error()) {
            answer = self.send_once(region, body, by).await;
        }
        answer.map_err(|why| {
            tracing::warn!("AWS gave no answer for temporary credentials: {why}");
            Refusal::Unreachable
        })
    }

    /// The error has no part of the request.
    fn request(
        &self,
        region: &Region,
        body: &str,
        by: &Signer<'_>,
    ) -> Result<reqwest::Request, &'static str> {
        const ODD: &str = "it cannot be sent";
        let (host, at) = (region.sts_host(), Utc::now());
        let request = ToSign {
            method: "POST",
            service: "sts",
            region: region.as_str(),
            host: &host,
            path: "/",
            headers: &[("content-type", FORM)],
            body: body.as_bytes(),
        };
        let secret = |text: &str| {
            let mut value = HeaderValue::try_from(text).map_err(|_| ODD)?;
            value.set_sensitive(true);
            Ok::<_, &str>(value)
        };
        let mut sent = self
            .http
            .post(format!("https://{host}/"))
            .header(header::CONTENT_TYPE, FORM)
            .header("x-amz-date", sign::time(at))
            .header(
                header::AUTHORIZATION,
                secret(&sign::authorization(&request, by, at))?,
            );
        if let Some(token) = by.token {
            sent = sent.header("x-amz-security-token", secret(token)?);
        }
        sent.body(body.to_owned()).build().map_err(|_| ODD)
    }

    async fn send_once(
        &self,
        region: &Region,
        body: &str,
        by: &Signer<'_>,
    ) -> Result<Answer, &'static str> {
        let request = self.request(region, body, by)?;
        let why = |error: reqwest::Error| match (error.is_timeout(), error.is_connect()) {
            (true, _) => "it took too long",
            (_, true) => "it cannot be connected to",
            _ => "the connection broke",
        };
        let mut answer = self.http.execute(request).await.map_err(why)?;
        let status = answer.status();
        let text = read_all(&mut answer, MOST_READ).await.map_err(why)?;
        Ok((status, text))
    }
}

/// What it says, as far as it is text and not longer than `most`: otherwise nothing, which has
/// none of the tags that are looked for.
pub(super) async fn read_all(
    answer: &mut reqwest::Response,
    most: usize,
) -> Result<Zeroizing<String>, reqwest::Error> {
    // At once, or what was there before it grew would be left in memory.
    let mut read = Zeroizing::new(Vec::with_capacity(most));
    while let Some(part) = answer.chunk().await? {
        if read.len() + part.len() > most {
            return Ok(Zeroizing::default());
        }
        read.extend_from_slice(&part);
    }
    let text = std::str::from_utf8(&read).unwrap_or_default();
    Ok(Zeroizing::new(text.to_owned()))
}

/// The text of the only tag with this name.
fn between<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    let (inside, rest) = rest.split_once(&format!("</{tag}>"))?;
    let is_only = !rest.contains(&format!("<{tag}>"));
    is_only.then_some(inside)
}

fn read(text: &str) -> Option<Session> {
    let secret = |tag| between(text, tag).filter(|value| is_made_of(value, "/+="));
    Some(Session {
        id: between(text, "AccessKeyId")
            .filter(|id| is_made_of(id, ""))?
            .into(),
        secret: Zeroizing::new(secret("SecretAccessKey")?.into()),
        token: Zeroizing::new(secret("SessionToken")?.into()),
        ends: between(text, "Expiration")?.parse().ok()?,
    })
}

/// What AWS says, on one line and without what is secret: a wrong signature can be answered
/// with the whole request, as AWS has read it.
fn for_log(said: &str, by: &Signer<'_>) -> String {
    let line = said.lines().next().unwrap_or_default();
    let secrets = [Some(by.secret), by.token];
    if secrets
        .into_iter()
        .flatten()
        .any(|secret| said.contains(secret))
    {
        return "(it repeats what is secret)".into();
    }
    let is_shown = |c: &char| !c.is_control();
    line.chars().filter(is_shown).take(MOST_SAID).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BY: Signer<'_> = Signer {
        id: "fake",
        secret: "marker-secret",
        token: Some("marker-token"),
    };

    #[tokio::test]
    async fn it_is_only_sent_encrypted_and_its_secrets_are_marked() {
        let sts = Sts::new(None, None).unwrap();
        let region = Region::parse("eu-central-1").unwrap();
        let mut request = sts.request(&region, "", &BY).unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://sts.eu-central-1.amazonaws.com/"
        );
        for name in ["authorization", "x-amz-security-token"] {
            assert!(request.headers()[name].is_sensitive(), "{name}");
        }
        assert!(!format!("{request:?}").contains("marker"));

        let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let plain = format!("http://{}/", nobody.local_addr().unwrap());
        *request.url_mut() = plain.parse().unwrap();
        tokio::select! {
            _ = nobody.accept() => panic!("it was sent for everybody to read"),
            sent = sts.http.execute(request) => assert!(sent.is_err()),
        }
    }

    #[test]
    fn what_aws_says_cannot_change_the_log() {
        assert_eq!(for_log("a\u{1b}[2Jb\u{7}\u{9b}\nc", &BY), "a[2Jb");
        assert!(!for_log("it was marker-secret", &BY).contains("marker"));
        assert!(!for_log("x\nmarker-token", &BY).contains("marker"));
        assert_eq!(
            for_log(&"ä".repeat(MOST_SAID + 1), &BY).chars().count(),
            MOST_SAID
        );
    }
}
