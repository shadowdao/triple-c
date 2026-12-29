//! Machines on Amazon EC2, as far as this service needs them.
//!
//! - A call that changes an instance takes a proof that it is this service's, an
//!   [`OwnedInstance`], which only [`Ec2::prove`] makes. The one exception is [`Ec2::run`],
//!   when there is no instance yet.
//! - **Nothing is ever sent twice here**, whatever comes back. Whoever asks for a change knows
//!   whether it may be asked for again. For a launch [`SoFar`] says what is certain.
//! - What AWS says goes to the log, without what is secret. People read an [`Ec2Error`].

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::http::{header, HeaderValue, StatusCode};
use bytes::Bytes;
use chrono::Utc;
use reqwest::{redirect, retry, Certificate};
use tokio::time::Instant;
use url::form_urlencoded::Serializer;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::sign::{self, Signer, ToSign};
use super::sts::{Only, FORM};
use super::{is_made_of, AccessKey, Elsewhere, Region, Session, Sts};

mod launch;
mod ours;
mod proof;
mod types;
mod xml;

pub use launch::{Launch, NotMade, SoFar, Tagged, UserData, DATA_DEVICE, MOST_USER_DATA};
pub use ours::NamedImage;
pub use proof::{
    marks, ExpectedInstance, NotOurs, OwnedInstance, INSTALLATION_TAG, OF_SYSTEM, PROOF_VALID,
    SERVICE_TAG, SYSTEM_TAG,
};
pub use types::{
    AccountId, Attached, GroupId, Image, ImageDisk, ImageId, Instance, InstanceId, InstanceState,
    InstanceType, RootDevice, SecurityGroup, Subnet, SubnetId,
};

use xml::{Answer, Odd, Part};

const VERSION: &str = "2016-11-15";
/// How long a call may take, with everything, and a question with all its pages. It has to be
/// over before a job counts it as lost.
const LIMIT: Duration = Duration::from_secs(15);
const MOST_READ: usize = 4 * 1024 * 1024;
/// How many instances there are on a page at most: they have some KiB each.
const PAGE: &str = "200";
/// A page can be empty though more follow.
const MOST_PAGES: usize = 50;
/// How much of what AWS says is in the log.
const MOST_SAID: usize = 400;
/// So many letters and digits in a row that are also in a secret are not by chance.
const GIVEN_AWAY: usize = 12;

/// Why a call gave no result. What AWS said is only in the server's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ec2Error {
    /// No connection, or it ended before the answer.
    Unreachable,
    TimedOut,
    /// AWS does not take the credentials. Those of the service's own role may have ended: the
    /// next call asks for others, so that it is worth another try. AWS's help pages name a
    /// wrong clock among the causes too.
    Unauthorized,
    /// This service has no role of its own at AWS, or cannot find out which. Nothing was sent.
    NoIdentity,
    /// The clock of this service is wrong.
    Clock,
    /// The policy of the key or the role does not allow it.
    Denied,
    /// The account may not have more of something.
    Quota,
    /// AWS has no machine of this type left at the moment.
    NoCapacity,
    /// The account is on the free plan, which does not have this type.
    NotOnThisPlan,
    /// This account asks too often.
    Throttled,
    /// The [`Launch::job`] was used for another request. **There may be an instance of that.**
    OtherRequest,
    /// The [`Launch::job`] has made an instance, which was terminated since.
    EndedSince,
    /// AWS refuses it with this code.
    Refused(String),
    /// AWS had a fault.
    Fault,
    /// The answer makes no sense.
    Broken,
}

impl Ec2Error {
    /// Whether AWS has decided on the call: then it has no effect later than now.
    pub fn is_answer(&self) -> bool {
        !matches!(
            self,
            Ec2Error::Unreachable | Ec2Error::TimedOut | Ec2Error::Fault | Ec2Error::Broken
        )
    }

    /// Whether it may well pass by itself.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Ec2Error::Unreachable | Ec2Error::TimedOut | Ec2Error::Fault | Ec2Error::Throttled
        )
    }

    /// Whether it is certain that **this one sending** has made nothing. An earlier one of the
    /// same request may have come through, so nobody else sees this: they see [`SoFar`].
    fn is_certain_refusal(&self) -> bool {
        match self {
            Ec2Error::Unauthorized
            | Ec2Error::NoIdentity
            | Ec2Error::Clock
            | Ec2Error::Denied
            | Ec2Error::Quota
            | Ec2Error::NoCapacity
            | Ec2Error::NotOnThisPlan
            // AWS turns it away for the rate of requests, before anything is done.
            | Ec2Error::Throttled
            | Ec2Error::Refused(_) => true,
            // The last two did nothing by themselves, but there is or was an instance.
            Ec2Error::Unreachable
            | Ec2Error::TimedOut
            | Ec2Error::Fault
            | Ec2Error::Broken
            | Ec2Error::OtherRequest
            | Ec2Error::EndedSince => false,
        }
    }

    /// What it means that AWS answered with this. Only what comes with a status of the 400
    /// kind may become a [certain refusal](Ec2Error::is_certain_refusal), and the one other code
    /// of which that is known.
    fn of(status: StatusCode, code: &str, message: &str) -> Ec2Error {
        let message = message.to_ascii_lowercase();
        // AWS says so by the code of a wrong signature, and an admin would replace a good key.
        let is_late = message.starts_with("signature expired")
            || message.starts_with("signature not yet current");
        let is_of_server = status.is_server_error() || code.starts_with("Server.");
        let code = plain(code);
        match code {
            "InsufficientInstanceCapacity" => Ec2Error::NoCapacity,
            "RequestLimitExceeded" | "Throttling" | "ThrottlingException" => Ec2Error::Throttled,
            _ if is_of_server => Ec2Error::Fault,
            _ if !status.is_client_error() => Ec2Error::Broken,
            "IdempotentParameterMismatch" => Ec2Error::OtherRequest,
            "IdempotentInstanceTerminated" => Ec2Error::EndedSince,
            "RequestExpired" | "RequestTimeTooSkewed" => Ec2Error::Clock,
            "SignatureDoesNotMatch" | "AuthFailure" if is_late => Ec2Error::Clock,
            "AuthFailure"
            | "InvalidClientTokenId"
            | "SignatureDoesNotMatch"
            | "IncompleteSignature"
            | "MissingAuthenticationToken"
            | "UnrecognizedClientException"
            | "ExpiredToken"
            | "ExpiredTokenException" => Ec2Error::Unauthorized,
            "UnauthorizedOperation" | "AccessDenied" | "AccessDeniedException" => Ec2Error::Denied,
            // The documentation does not say which code it is.
            _ if message.contains("free tier") || message.contains("free plan") => {
                Ec2Error::NotOnThisPlan
            }
            _ if code.ends_with("LimitExceeded") => Ec2Error::Quota,
            _ => Ec2Error::Refused(code.into()),
        }
    }
}

/// AWS's documentation has its codes with these in front in some places.
fn plain(code: &str) -> &str {
    let of_client = code.strip_prefix("Client.");
    of_client.or(code.strip_prefix("Server.")).unwrap_or(code)
}

impl fmt::Display for Ec2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Ec2Error::Unreachable => "AWS cannot be reached",
            Ec2Error::TimedOut => "AWS did not answer in time",
            Ec2Error::Unauthorized => "AWS does not accept the credentials",
            Ec2Error::NoIdentity => "this service has no role of its own at AWS",
            Ec2Error::Clock => "AWS does not accept requests of this service: its clock is wrong",
            Ec2Error::Denied => "the policy of the key or the role does not allow this",
            Ec2Error::Quota => "the AWS account has reached one of its quotas",
            Ec2Error::NoCapacity => "AWS has no machine of this type left at the moment",
            Ec2Error::NotOnThisPlan => "the free plan of the AWS account does not have this type",
            Ec2Error::Throttled => "AWS gets too many requests from this account",
            Ec2Error::OtherRequest => "AWS has seen another request for the same machine",
            Ec2Error::EndedSince => "the machine was made and has been terminated since",
            Ec2Error::Refused(code) => return write!(f, "AWS refused this with {code}"),
            Ec2Error::Fault => "AWS had a fault",
            Ec2Error::Broken => "AWS gave an answer that makes no sense",
        })
    }
}

impl std::error::Error for Ec2Error {}

/// What AWS says to a launch that is only tried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DryRun {
    Allowed,
    /// The key's policy refuses it.
    Denied,
}

/// As whom AWS is asked. The account that they belong to is not believed of either: it is
/// proven with each instance, by what AWS says of that.
#[derive(Clone)]
pub enum AsWhom {
    /// As the user whose key it is.
    Key(AccessKey),
    /// As this service is itself at AWS, when it runs there. These credentials end after some
    /// hours, so they are asked for before each call.
    Service(Arc<Sts>),
}

impl fmt::Debug for AsWhom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AsWhom::Key(_) => "Key(<redacted>)",
            AsWhom::Service(_) => "Service",
        })
    }
}

/// What one call is signed with.
enum Credentials {
    Key(AccessKey),
    Own(Arc<Session>),
}

impl Credentials {
    fn signer(&self) -> Signer<'_> {
        match self {
            Credentials::Key(key) => Signer {
                id: &key.id,
                secret: &key.secret,
                token: None,
            },
            Credentials::Own(own) => Signer {
                id: &own.id,
                secret: &own.secret,
                token: Some(&own.token),
            },
        }
    }
}

/// Where instances are looked at, and as whom: the ID of a key, or nothing for the service
/// itself, whose credentials change.
type Place = (Region, Option<String>);

/// EC2 in one region, as somebody may use it.
#[derive(Clone)]
pub struct Ec2(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    region: Region,
    host: String,
    who: AsWhom,
    /// For a call with the credentials for it, and for all pages of a question.
    limit: Duration,
}

impl fmt::Debug for Ec2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ec2({})", self.0.region.as_str())
    }
}

/// A refusal in AWS's own words, which may hold anything: it has no `Debug`.
struct Failure {
    error: Ec2Error,
    code: String,
}

impl Ec2 {
    /// Nothing is asked of AWS yet.
    pub fn new(region: &Region, who: AsWhom, elsewhere: Option<Elsewhere>) -> Result<Ec2> {
        let limit = elsewhere.as_ref().map_or(LIMIT, |to| to.limit);
        let mut http = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // Neither of its own accord, nor after a kept connection turned out to be closed.
            .retry(retry::never())
            .pool_max_idle_per_host(0);
        if let Some(to) = elsewhere {
            http = http
                .dns_resolver(Arc::new(Only(to.address)))
                .tls_certs_only([Certificate::from_pem(to.ca.as_bytes())?]);
        }
        Ok(Ec2(Arc::new(Inner {
            http: http.build().context("cannot set up requests to AWS")?,
            region: region.clone(),
            host: region.ec2_host(),
            who,
            limit,
        })))
    }

    /// What a proof is good for.
    fn place(&self) -> Place {
        let who = match &self.0.who {
            AsWhom::Key(key) => Some(key.id.clone()),
            AsWhom::Service(_) => None,
        };
        (self.0.region.clone(), who)
    }

    /// Until when what is begun now has to be over.
    fn end(&self) -> Instant {
        Instant::now() + self.0.limit
    }

    /// What the next call is signed with, and until when that has to be over.
    async fn begin(&self, end: Instant) -> Result<(Credentials, Instant), Ec2Error> {
        let by = match &self.0.who {
            AsWhom::Key(key) => Credentials::Key(key.clone()),
            AsWhom::Service(sts) => match tokio::time::timeout_at(end, sts.own()).await {
                Ok(Ok(own)) => Credentials::Own(own),
                // The log says why.
                Ok(Err(_)) | Err(_) => return Err(Ec2Error::NoIdentity),
            },
        };
        Ok((by, end))
    }

    // Reading.

    /// The instance, if AWS shows it. `None` does not say that it is gone: see
    /// [`NotOurs::Unseen`].
    pub async fn instance(&self, id: &InstanceId) -> Result<Option<Instance>, Ec2Error> {
        // By a filter: asked for by its ID, one that is not known is an error.
        let found = self.instances(("instance-id", id.as_str())).await?;
        only("DescribeInstances", found, |found| found.id == *id)
    }

    /// What [`Launch::job`] has made, if AWS shows it.
    pub async fn instances_of_job(&self, job: Uuid) -> Result<Vec<Instance>, Ec2Error> {
        let job = job.to_string();
        let found = self.instances(("client-token", &job)).await?;
        all(found, |one| one.client_token.as_ref() == Some(&job))
    }

    /// All instances with the tag of this installation, also those that have ended.
    pub async fn instances_of(&self, installation: Uuid) -> Result<Vec<Instance>, Ec2Error> {
        let name = format!("tag:{INSTALLATION_TAG}");
        let ours = installation.to_string();
        let found = self.instances((&name, &ours)).await?;
        all(found, |one| one.tags.get(INSTALLATION_TAG) == Some(&ours))
    }

    async fn instances(&self, filter: (&str, &str)) -> Result<Vec<Instance>, Ec2Error> {
        let action = "DescribeInstances";
        let reservations = self.list(action, "reservationSet", filter, Instance::read_all);
        Ok(reservations.await?.into_iter().flatten().collect())
    }

    pub async fn subnet(&self, id: &SubnetId) -> Result<Option<Subnet>, Ec2Error> {
        let (action, filter) = ("DescribeSubnets", ("subnet-id", id.as_str()));
        let found = self.list(action, "subnetSet", filter, Subnet::read).await?;
        let found = only(action, found, |(found, _)| found == id.as_str())?;
        Ok(found.map(|(_, subnet)| subnet))
    }

    pub async fn security_group(&self, id: &GroupId) -> Result<Option<SecurityGroup>, Ec2Error> {
        let (action, filter) = ("DescribeSecurityGroups", ("group-id", id.as_str()));
        let found = self
            .list(action, "securityGroupInfo", filter, SecurityGroup::read)
            .await?;
        let found = only(action, found, |(found, _)| found == id.as_str())?;
        Ok(found.map(|(_, group)| group))
    }

    pub async fn image(&self, id: &ImageId) -> Result<Option<Image>, Ec2Error> {
        let action = "DescribeImages";
        // By its ID: a filter looks through every public image, page after page.
        let asked = [("ImageId.1".into(), id.to_string())];
        let text = match self.ask(action, &asked, self.end()).await {
            Ok(text) => text,
            Err(no)
                if ["InvalidAMIID.NotFound", "InvalidAMIID.Unavailable"].contains(&&*no.code) =>
            {
                return Ok(None)
            }
            Err(no) => return Err(no.error),
        };
        let (found, _) = page(&text, action, "imagesSet", Image::read).map_err(|_| odd(action))?;
        let found = only(action, found, |(found, _)| found == id.as_str())?;
        Ok(found.map(|(_, image)| image))
    }

    /// Everything that `filter` lets through, from all pages, within the time for one call.
    async fn list<T>(
        &self,
        action: &str,
        set: &str,
        filter: (&str, &str),
        read: impl Fn(Part<'_>) -> Result<T, Odd>,
    ) -> Result<Vec<T>, Ec2Error> {
        let asked = vec![
            ("MaxResults".to_owned(), PAGE.to_owned()),
            ("Filter.1.Name".into(), filter.0.into()),
            ("Filter.1.Value.1".into(), filter.1.into()),
        ];
        self.every(action, set, asked, read).await
    }

    /// Everything that is there for what is asked, from all pages.
    async fn every<T>(
        &self,
        action: &str,
        set: &str,
        mut asked: Vec<(String, String)>,
        read: impl Fn(Part<'_>) -> Result<T, Odd>,
    ) -> Result<Vec<T>, Ec2Error> {
        let first = asked.len();
        let (mut all, end) = (Vec::new(), self.end());
        for _ in 0..MOST_PAGES {
            let text = self.ask(action, &asked, end).await;
            let text = text.map_err(|no| no.error)?;
            let (found, next) = page(&text, action, set, &read).map_err(|_| odd(action))?;
            all.extend(found);
            let Some(next) = next else {
                return Ok(all);
            };
            asked.truncate(first);
            asked.push(("NextToken".into(), next));
        }
        // Whatever is on the others would count as gone.
        tracing::warn!("EC2: {action}: there is no end to the pages");
        Err(Ec2Error::Broken)
    }

    // Changing.

    /// Makes the instance, or gives the one that the same call has made before.
    ///
    /// Nobody may pay for a machine that nobody knows. For that a job notes:
    ///
    /// 1. Before the first sending: the [`Launch`], the [`UserData`] (sealed), the region and
    ///    the account, and the time. None of them changes afterwards. If the platform has
    ///    another region or account by then, this is not called: AWS would make a second one.
    /// 2. Before **each** sending: [`SoFar::MaybeMade`]. `so_far` is what was noted before that.
    ///    If the service ends in the middle, `MaybeMade` stands.
    /// 3. After an error: its [`NotMade::so_far`]. Only at [`SoFar::NothingMade`] may the job be
    ///    given up or a new one take its place. Otherwise this is called again with the same
    ///    values, for as long as AWS surely remembers the job (counted from the first sending),
    ///    and after that [`Ec2::instances_of_job`] is asked.
    ///    [`Ec2Error::EndedSince`] ends the job too: the one instance is terminated. After
    ///    [`Ec2Error::OtherRequest`] no sending can succeed any more, so that is asked at once.
    ///    A job that stays at `MaybeMade` while nothing is shown has to end too. It then says
    ///    that there may be a machine, and keeps [`Launch::job`], by which one is still found.
    /// 4. After an answer: the ID. The account is not compared here, [`Ec2::prove`] does that.
    pub async fn run(
        &self,
        launch: &Launch,
        data: &UserData,
        so_far: SoFar,
    ) -> Result<Instance, NotMade> {
        let made = self.send_launch(launch, data).await;
        made.map_err(|error| NotMade {
            so_far: so_far.after(&error),
            error,
        })
    }

    async fn send_launch(&self, launch: &Launch, data: &UserData) -> Result<Instance, Ec2Error> {
        let action = "RunInstances";
        let (job, encoded) = (launch.job.to_string(), data.encoded());
        let asked = launch.parameters(Tagged::Yes);
        let more = [("ClientToken", &*job), ("UserData", &encoded)];
        let secrets = [data.expose(), &encoded];
        let begun = self.begin(self.end()).await?;
        let sent = self.send(begun, action, &asked, &more, &secrets).await;
        let text = sent.map_err(|no| no.error)?;
        let made = Answer::parse(&text).and_then(|answer| {
            let made = Instance::read_all(answer.root("RunInstancesResponse")?)?;
            <[Instance; 1]>::try_from(made).map_err(|_| Odd)
        });
        match made {
            Ok([made]) if made.client_token.as_ref().is_none_or(|token| *token == job) => Ok(made),
            _ => Err(odd(action)),
        }
    }

    /// Whether the key may make this instance. None is made.
    pub async fn dry_run(&self, launch: &Launch, tagged: Tagged) -> Result<DryRun, Ec2Error> {
        let mut asked = launch.parameters(tagged);
        asked.push(("DryRun".into(), "true".into()));
        match self.ask("RunInstances", &asked, self.end()).await {
            Err(no) if no.code == "DryRunOperation" => Ok(DryRun::Allowed),
            Err(no) if no.error == Ec2Error::Denied => Ok(DryRun::Denied),
            Err(no) => Err(no.error),
            // It would have to be an error.
            Ok(_) => Err(odd("RunInstances")),
        }
    }

    pub async fn start(&self, owned: &OwnedInstance) -> Result<InstanceState, NotOurs> {
        self.change("StartInstances", owned).await
    }

    /// Asks the system to shut down. AWS cuts it off if it does not.
    pub async fn stop(&self, owned: &OwnedInstance) -> Result<InstanceState, NotOurs> {
        self.change("StopInstances", owned).await
    }

    /// Ends it for good, with its disks and all that is on them.
    pub async fn terminate(&self, owned: &OwnedInstance) -> Result<InstanceState, NotOurs> {
        self.change("TerminateInstances", owned).await
    }

    async fn change(&self, action: &str, owned: &OwnedInstance) -> Result<InstanceState, NotOurs> {
        let begun = self.begin(self.end()).await?;
        // After that, which may take some seconds: the proof is good for few.
        let id = owned.check(self)?;
        let asked = [("InstanceId.1".into(), id.to_string())];
        let sent = self.send(begun, action, &asked, &[], &[]).await;
        let text = sent.map_err(|no| no.error)?;
        Ok(types::changed(&text, action, id).map_err(|_| odd(action))?)
    }

    // Sending.

    async fn ask(
        &self,
        action: &str,
        asked: &[(String, String)],
        end: Instant,
    ) -> Result<String, Failure> {
        let begun = self.begin(end).await.map_err(|error| Failure {
            error,
            code: String::new(),
        })?;
        self.send(begun, action, asked, &[], &[]).await
    }

    /// Sends it once. Gives the text of a good answer, and logs why there is none.
    async fn send(
        &self,
        (by, end): (Credentials, Instant),
        action: &str,
        asked: &[(String, String)],
        more: &[(&str, &str)],
        secrets: &[&str],
    ) -> Result<String, Failure> {
        let failed = |error: Ec2Error, said: &str| {
            tracing::warn!("EC2: {action}: {error}: {said}");
            Failure {
                error,
                code: String::new(),
            }
        };
        let by = by.signer();
        let request = self.request(form(action, asked, more), &by);
        let mut request = request.map_err(|why| failed(Ec2Error::Broken, why))?;
        *request.timeout_mut() = Some(end.saturating_duration_since(Instant::now()));
        let unanswered = |error: reqwest::Error| {
            let kind = match error.is_timeout() {
                true => Ec2Error::TimedOut,
                false => Ec2Error::Unreachable,
            };
            let why = format!("{:#}", anyhow::Error::new(error.without_url()));
            failed(kind, &why)
        };
        let mut answer = self.0.http.execute(request).await.map_err(unanswered)?;
        let status = answer.status();
        let mut read = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(unanswered)? {
            if read.len() + part.len() > MOST_READ {
                return Err(failed(Ec2Error::Broken, "the answer is too long"));
            }
            read.extend_from_slice(&part);
        }
        let Ok(text) = String::from_utf8(read) else {
            return Err(failed(Ec2Error::Broken, "the answer is no text"));
        };
        if status == StatusCode::OK {
            return Ok(text);
        }
        // Whatever stands between here and AWS says no in other forms.
        let said = xml::refusal(&text).ok();
        let said = said.filter(|(code, _)| code.len() <= 100 && is_made_of(code, "."));
        let secrets = [&[by.secret, by.token.unwrap_or_default()], secrets].concat();
        let said = said.filter(|(code, _)| !gives_away(code, &secrets));
        let Some((code, message)) = said else {
            let why = format!("a refusal that cannot be read ({})", status.as_u16());
            return Err(failed(Ec2Error::Broken, &why));
        };
        let error = Ec2Error::of(status, &code, &message);
        if let AsWhom::Service(sts) = &self.0.who {
            // AWS says "expired" of a request and of credentials.
            if matches!(error, Ec2Error::Unauthorized | Ec2Error::Clock) {
                sts.forget_own(by.id).await;
            }
        }
        if code != "DryRunOperation" {
            let shown = for_log(&message, &secrets);
            let status = status.as_u16();
            tracing::warn!("EC2: {action}: {error} ({status}, {code}): {shown}");
        }
        let code = plain(&code).into();
        Err(Failure { error, code })
    }

    /// The error has no part of the request.
    fn request(&self, body: Bytes, by: &Signer<'_>) -> Result<reqwest::Request, &'static str> {
        const ODD: &str = "it cannot be sent";
        let Inner {
            http, region, host, ..
        } = &*self.0;
        let at = Utc::now();
        let signed = ToSign {
            method: "POST",
            service: "ec2",
            region: region.as_str(),
            host,
            path: "/",
            headers: &[("content-type", FORM)],
            body: &body,
        };
        let secret = |text: &str| {
            let mut value = HeaderValue::try_from(text).map_err(|_| ODD)?;
            value.set_sensitive(true);
            Ok::<_, &str>(value)
        };
        let mut sent = http
            .post(format!("https://{host}/"))
            .header(header::CONTENT_TYPE, FORM)
            .header("x-amz-date", sign::time(at))
            .header(
                header::AUTHORIZATION,
                secret(&sign::authorization(&signed, by, at))?,
            );
        // Beside the form and not in it: the same launch is the same request with others.
        if let Some(token) = by.token {
            sent = sent.header("x-amz-security-token", secret(token)?);
        }
        sent.body(body).build().map_err(|_| ODD)
    }
}

/// What AWS is asked, which is overwritten once it is sent. The same in the same order is the
/// same to the letter.
fn form(action: &str, asked: &[(String, String)], more: &[(&str, &str)]) -> Bytes {
    let asked = asked.iter().map(|(name, value)| (&**name, &**value));
    let all: Vec<(&str, &str)> = [("Action", action), ("Version", VERSION)]
        .into_iter()
        .chain(asked)
        .chain(more.iter().copied())
        .collect();
    // The most it can need: growing would leave a copy behind.
    let needed = all
        .iter()
        .map(|(name, value)| 3 * (name.len() + value.len()) + 2);
    let mut form = Serializer::new(String::with_capacity(needed.sum()));
    let form = form.extend_pairs(all).finish();
    Bytes::from_owner(Zeroizing::new(form.into_bytes()))
}

/// What is in the list `set` of an answer, and what the next page is asked for with.
fn page<T>(
    text: &str,
    action: &str,
    set: &str,
    read: impl Fn(Part<'_>) -> Result<T, Odd>,
) -> Result<(Vec<T>, Option<String>), Odd> {
    let answer = Answer::parse(text)?;
    let root = answer.root(&format!("{action}Response"))?;
    // It is there also if it is empty. Without it nothing is said.
    let found = root.must(set)?.items()?.into_iter().map(read);
    let found = found.collect::<Result<_, Odd>>()?;
    let next = root.text("nextToken")?.filter(|next| !next.is_empty());
    Ok((found, next))
}

/// The one that was asked for, or none. Anything else is no answer to the question.
fn only<T>(
    action: &str,
    mut found: Vec<T>,
    is_it: impl Fn(&T) -> bool,
) -> Result<Option<T>, Ec2Error> {
    match found.pop() {
        None => Ok(None),
        Some(one) if found.is_empty() && is_it(&one) => Ok(Some(one)),
        Some(_) => Err(odd(action)),
    }
}

/// All that were found, if each is what was asked for: a filter that AWS did not keep to would
/// give this service the machines of others.
fn all(found: Vec<Instance>, is_it: impl Fn(&Instance) -> bool) -> Result<Vec<Instance>, Ec2Error> {
    match found.iter().all(is_it) {
        true => Ok(found),
        false => Err(odd("DescribeInstances")),
    }
}

fn odd(action: &str) -> Ec2Error {
    tracing::warn!("EC2: {action}: the answer makes no sense");
    Ec2Error::Broken
}

/// What AWS says, on one line and without what is secret, also if it quotes only a part.
fn for_log(said: &str, secrets: &[&str]) -> String {
    let line = said.lines().next().unwrap_or_default();
    let line = line.chars().filter(|c| !c.is_control()).take(MOST_SAID);
    let line: String = line.collect();
    match gives_away(&line, secrets) {
        true => "(it repeats what is secret)".into(),
        false => line,
    }
}

/// Only letters and digits count: whatever is between them may come back as `%2F`.
fn gives_away(text: &str, secrets: &[&str]) -> bool {
    let signs = |text: &str| -> Zeroizing<String> {
        let mut signs = Zeroizing::new(String::with_capacity(text.len()));
        let mut rest = text.chars();
        while let Some(sign) = rest.next() {
            match sign {
                '%' => drop(rest.by_ref().take(2).count()),
                _ if sign.is_ascii_alphanumeric() => signs.push(sign),
                _ => {}
            }
        }
        signs
    };
    let secrets: Vec<_> = secrets.iter().map(|secret| signs(secret)).collect();
    let said = signs(text);
    let parts = said.as_bytes().windows(GIVEN_AWAY);
    let mut parts = parts.filter_map(|part| std::str::from_utf8(part).ok());
    parts.any(|part| secrets.iter().any(|secret| secret.contains(part)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ec2() -> Ec2 {
        let region = Region::parse("us-west-2").unwrap();
        let key = AccessKey::parse("AKIAFAKEFAKE1234:marker+not/a/real/secret=").unwrap();
        Ec2::new(&region, AsWhom::Key(key), None).unwrap()
    }

    #[tokio::test]
    async fn it_is_only_sent_encrypted_and_its_secrets_are_marked() {
        let ec2 = ec2();
        let by = Signer {
            id: "ASIAFAKE",
            secret: "marker-secret",
            token: Some("marker-token"),
        };
        let mut request = ec2.request(form("Any", &[], &[]), &by).unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://ec2.us-west-2.amazonaws.com/"
        );
        for name in ["authorization", "x-amz-security-token"] {
            assert!(request.headers()[name].is_sensitive(), "{name}");
        }
        assert!(!format!("{request:?} {ec2:?}").contains("marker"));

        let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let plain = format!("http://{}/", nobody.local_addr().unwrap());
        *request.url_mut() = plain.parse().unwrap();
        tokio::select! {
            _ = nobody.accept() => panic!("it was sent for everybody to read"),
            sent = ec2.0.http.execute(request) => assert!(sent.is_err()),
        }
    }

    /// The design's rule: what has a status of the 400 kind made nothing, nor did the
    /// server errors that say that there is no machine left, or that there were too many calls. Of all others that is not known.
    #[test]
    fn only_what_is_certain_counts_as_nothing_done() {
        use Ec2Error::*;
        let free = "The specified instance type is not eligible for Free Tier.";
        let late = "Signature expired: 20150830T123600Z is now earlier than 20150830T124000Z";
        let refused = |code: &str| Refused(code.into());
        for (status, code, message, error, is_certain) in [
            (500, "InsufficientInstanceCapacity", "", NoCapacity, true),
            (503, "InsufficientInstanceCapacity", "", NoCapacity, true),
            (500, "InsufficientVolumeCapacity", "", Fault, false),
            (500, "InsufficientAddressCapacity", "", Fault, false),
            (500, "InternalError", "", Fault, false),
            (503, "Unavailable", "", Fault, false),
            // Nor if they have the code of something else.
            (500, "UnauthorizedOperation", "", Fault, false),
            (500, "VcpuLimitExceeded", "", Fault, false),
            (503, "BandwidthLimitExceeded", "", Fault, false),
            (500, "InvalidParameterCombination", free, Fault, false),
            (503, "RequestLimitExceeded", "", Throttled, true),
            (400, "RequestLimitExceeded", "", Throttled, true),
            // As some pages of AWS's documentation have them.
            (400, "Client.RequestLimitExceeded", "", Throttled, true),
            (403, "Client.UnauthorizedOperation", "", Denied, true),
            (400, "Client.InstanceLimitExceeded", "", Quota, true),
            (400, "Client.Unsupported", "", refused("Unsupported"), true),
            (
                500,
                "Server.InsufficientInstanceCapacity",
                "",
                NoCapacity,
                true,
            ),
            (400, "Server.InternalError", "", Fault, false),
            (302, "UnauthorizedOperation", "", Broken, false),
            (400, "IdempotentParameterMismatch", "", OtherRequest, false),
            (400, "IdempotentInstanceTerminated", "", EndedSince, false),
            (401, "AuthFailure", "", Unauthorized, true),
            (403, "SignatureDoesNotMatch", "", Unauthorized, true),
            (403, "SignatureDoesNotMatch", late, Clock, true),
            (400, "ExpiredToken", "", Unauthorized, true),
            (400, "RequestExpired", "", Clock, true),
            (403, "UnauthorizedOperation", "", Denied, true),
            (400, "VcpuLimitExceeded", "", Quota, true),
            (400, "InstanceLimitExceeded", "", Quota, true),
            (400, "VolumeLimitExceeded", "", Quota, true),
            (
                400,
                "InvalidParameterCombination",
                free,
                NotOnThisPlan,
                true,
            ),
            (
                400,
                "InvalidParameterCombination",
                "",
                refused("InvalidParameterCombination"),
                true,
            ),
            (
                400,
                "PendingVerification",
                "",
                refused("PendingVerification"),
                true,
            ),
        ] {
            let status = StatusCode::from_u16(status).unwrap();
            let found = Ec2Error::of(status, code, message);
            assert_eq!(found, error, "{status} {code}");
            assert_eq!(found.is_certain_refusal(), is_certain, "{status} {code}");
        }
        assert!(NoIdentity.is_certain_refusal());
        for error in [Unreachable, TimedOut] {
            assert!(!error.is_certain_refusal(), "{error}");
        }
    }

    #[test]
    fn what_aws_says_cannot_change_the_log_nor_give_anything_away() {
        let secrets = ["marker/secret+key=", "token: 0123456789abcdef"];
        let shown = |said: &str| for_log(said, &secrets);
        assert_eq!(shown("a\u{1b}[2Jb\u{7}\u{9b}\nc"), "a[2Jb");
        for said in [
            "it was marker/secret+key=",
            "a part: arker/secret+k",
            "encoded: marker%2Fsecret%2Bkey",
            "or 01234\u{7}56789abcdef",
            "0123456789ab",
        ] {
            assert_eq!(shown(said), "(it repeats what is secret)", "{said}");
        }
        assert_eq!(shown("0123456789a"), "0123456789a");
        assert_eq!(shown(&"ä".repeat(500)).chars().count(), MOST_SAID);
    }
}
