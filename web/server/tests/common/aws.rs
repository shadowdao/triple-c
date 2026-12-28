//! AWS inside the test process: temporary credentials (STS), and what tells a program on ECS or
//! EC2 who it is. **It checks signatures by itself**: see `aws_signature.rs`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, request::Parts, HeaderMap, Method, Request, Response, StatusCode, Uri};
use axum::Router;
use chrono::{NaiveDateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;
use triple_c_web::aws::{AccessKey, EcsPath, Elsewhere, For, Region, Sts};
use uuid::Uuid;

use super::aws_signature::authorization_of;
use super::https::Https;
use super::polly::Polly;

pub const ID: &str = "AKIAFAKEFAKE1234";
pub const SECRET: &str = "marker+not/a/real/secret=";
/// What every secret that it gives out begins with, and every token.
pub const GIVEN_SECRET: &str = "markergivensecret";
pub const GIVEN_TOKEN: &str = "markergiventoken";

/// For one person and one backend.
pub fn whose(person: u128, backend: u128) -> For {
    For {
        person: Uuid::from_u128(person),
        backend: Uuid::from_u128(backend),
    }
}

pub fn key() -> AccessKey {
    AccessKey::parse(&format!("{ID}:{SECRET}")).unwrap()
}

pub fn region(name: &str) -> Region {
    Region::parse(name).unwrap()
}

/// Reaches nobody, whatever is asked: nothing listens there.
pub fn to_nobody() -> Sts {
    let nowhere = ([127, 0, 0, 1], 9).into();
    let elsewhere = Elsewhere {
        address: nowhere,
        metadata: nowhere,
        ca: String::new(),
        limit: Duration::from_secs(5),
        metadata_limit: Duration::from_secs(2),
        remembers: Duration::from_secs(60),
    };
    Sts::new(None, Some(elsewhere)).unwrap()
}

/// What it was asked for.
#[derive(Debug, Clone)]
pub struct Call {
    pub host: String,
    pub signed_by: String,
    pub parameters: BTreeMap<String, String>,
}

impl Call {
    pub fn is(&self, name: &str, value: &str) {
        assert_eq!(self.parameters[name], value, "{name}");
    }

    pub fn policy(&self) -> Value {
        serde_json::from_str(&self.parameters["Policy"]).unwrap()
    }
}

/// What the next call gets, whoever asks.
pub enum Answer {
    /// `code` and `message` as AWS writes them.
    No(u16, &'static str, String),
    Text(u16, String),
    /// The connection ends in the middle.
    Cut,
    /// Nothing, until the client gives up.
    Never,
    /// To the same place under another name, with the whole request.
    Redirect,
}

/// Who gets no answer for now.
#[derive(Default)]
enum Held {
    #[default]
    Nobody,
    All,
    In(&'static str),
}

struct Known {
    secret: String,
    token: Option<String>,
    is_expired: bool,
    /// What it may do at most, if it was given out here.
    policy: Option<Value>,
}

/// Where a program finds out who it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Metadata {
    #[default]
    Good,
    /// There is no role.
    NotFound,
    /// What names the role is empty.
    NoName,
    /// It is no answer that can be read.
    Odd,
    /// The name of the role leads to another path.
    OddName,
    /// All is there, and it says that something went wrong.
    Fault,
    /// It is said to be somewhere else.
    Moved,
    Never,
}

/// Where ECS says that a task finds its role.
pub const ECS_PATH: &str = "/v2/credentials/fake-1234";
const MOVED_PATH: &str = "/moved";
const ROLE_NAME: &str = "fake.role+name";
const EC2_PATH: &str = "/latest/meta-data/iam/security-credentials/";

#[derive(Default)]
struct Inside {
    keys: HashMap<String, Known>,
    calls: Vec<Call>,
    next: VecDeque<Answer>,
    /// By how much its clock is ahead.
    ahead: TimeDelta,
    given: usize,
    at_once: usize,
    most_at_once: usize,
    metadata: Metadata,
    metadata_calls: Vec<String>,
    identities: usize,
    /// How long an identity is good from when it is asked for.
    lasts: Option<TimeDelta>,
    /// How long what it gives is good, if not as long as asked for.
    gives_for: Option<TimeDelta>,
    /// Which access keys are of the root user.
    roots: Vec<String>,
}

#[derive(Clone)]
pub struct Aws {
    inside: Arc<Mutex<Inside>>,
    /// See `polly.rs`.
    pub polly: Arc<Mutex<Polly>>,
    pub hosts: Vec<String>,
    held: watch::Sender<Held>,
    pub port: u16,
    metadata: SocketAddr,
    pub ca: String,
}

impl Aws {
    pub async fn start() -> Aws {
        Aws::start_as(&["eu-central-1", "us-east-1", "us-gov-west-1"], &["sts"]).await
    }

    /// Some services of AWS in some regions, all at one address.
    pub async fn start_as(regions: &[&str], services: &[&str]) -> Aws {
        let hosts = regions.iter().flat_map(|region| {
            let hosts = services.iter();
            hosts.map(move |service| format!("{service}.{region}.amazonaws.com"))
        });
        let hosts: Vec<String> = hosts.collect();
        let names: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let https = Https::listen_as(&names).await;
        let plain = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let aws = Aws {
            metadata: plain.local_addr().unwrap(),
            inside: Arc::default(),
            polly: Arc::default(),
            hosts,
            held: watch::Sender::default(),
            port: https.url.port().unwrap(),
            ca: https.ca.clone(),
        };
        aws.knows(ID, SECRET, None);
        let this = aws.clone();
        let who = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
            let this = this.clone();
            async move { this.who(&method, uri.path(), &headers).await }
        });
        tokio::spawn(async move { axum::serve(plain, who).await });
        let this = aws.clone();
        https.serve(
            || false,
            move |request: Request<_>| {
                let this = this.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = to_bytes(Body::new(body), 1 << 20).await.unwrap();
                    this.answer(parts, String::from_utf8(body.to_vec()).unwrap())
                        .await
                }
            },
        );
        aws
    }

    fn lock(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap()
    }

    /// Asks this one for whatever region is meant.
    pub fn sts(&self, limit: Duration) -> Sts {
        Sts::new(None, Some(self.elsewhere(limit))).unwrap()
    }

    /// The same on ECS.
    pub fn sts_on_ecs(&self, limit: Duration) -> Sts {
        let path = EcsPath::parse(ECS_PATH).unwrap();
        Sts::new(Some(path), Some(self.elsewhere(limit))).unwrap()
    }

    pub fn elsewhere(&self, limit: Duration) -> Elsewhere {
        Elsewhere {
            address: ([127, 0, 0, 1], self.port).into(),
            metadata: self.metadata,
            ca: self.ca.clone(),
            limit,
            metadata_limit: Duration::from_secs(2),
            remembers: Duration::from_secs(60),
        }
    }

    pub fn knows(&self, id: &str, secret: &str, token: Option<&str>) {
        let known = Known {
            secret: secret.into(),
            token: token.map(Into::into),
            is_expired: false,
            policy: None,
        };
        self.lock().keys.insert(id.into(), known);
    }

    /// The secret and the session token of what it knows, and whether that has expired.
    pub fn known(&self, id: &str) -> Option<(String, Option<String>, bool)> {
        let inside = self.lock();
        let known = inside.keys.get(id)?;
        Some((known.secret.clone(), known.token.clone(), known.is_expired))
    }

    pub fn next(&self, answers: impl IntoIterator<Item = Answer>) {
        self.lock().next.extend(answers);
    }

    /// What was to come is not to come any more.
    pub fn next_as_usual(&self) {
        self.lock().next.clear();
    }

    /// Whatever the last test left is gone, and so are the calls until now.
    pub fn calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.lock().calls)
    }

    /// What tells a program who it is, and for how long.
    pub fn set_metadata(&self, metadata: Metadata, lasts: TimeDelta) {
        let mut inside = self.lock();
        (inside.metadata, inside.lasts) = (metadata, Some(lasts));
    }

    /// What it was asked since the last look.
    pub fn metadata_calls(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().metadata_calls)
    }

    pub fn gives_for(&self, time: TimeDelta) {
        self.lock().gives_for = Some(time);
    }

    pub fn expire(&self, id: &str) {
        self.lock().keys.get_mut(id).unwrap().is_expired = true;
    }

    async fn who(&self, method: &Method, path: &str, headers: &HeaderMap) -> Response<Body> {
        let status = |status: u16| {
            let answer = Response::builder().status(status);
            answer.body(Body::empty()).unwrap()
        };
        let metadata = {
            let mut inside = self.lock();
            inside.metadata_calls.push(format!("{method} {path}"));
            inside.metadata
        };
        if metadata == Metadata::Never {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        if (method, path) == (&Method::PUT, "/latest/api/token") {
            let lasts = "x-aws-ec2-metadata-token-ttl-seconds";
            return match headers.contains_key(lasts) {
                true => Response::new("marker-imds".into()),
                false => status(400),
            };
        }
        let is_ec2 = path.starts_with(EC2_PATH);
        let token = headers.get("x-aws-ec2-metadata-token");
        if is_ec2 && token.is_none_or(|token| token != "marker-imds") {
            return status(401);
        }
        if metadata == Metadata::NotFound {
            return status(404);
        }
        if path == EC2_PATH {
            return Response::new(match metadata {
                Metadata::NoName => Body::empty(),
                Metadata::OddName => "../fake".into(),
                _ => ROLE_NAME.into(),
            });
        }
        if metadata == Metadata::Moved && path == ECS_PATH {
            let to = format!("http://{}{MOVED_PATH}", self.metadata);
            let answer = Response::builder().status(302).header(header::LOCATION, to);
            return answer.body(Body::empty()).unwrap();
        }
        if path != ECS_PATH && path != MOVED_PATH && path != format!("{EC2_PATH}{ROLE_NAME}") {
            return status(404);
        }
        if metadata == Metadata::Odd {
            return Response::new(r#"{"Code":"Failed"}"#.into());
        }
        let mut inside = self.lock();
        inside.identities += 1;
        let n = inside.identities;
        let (id, secret) = (format!("ASIAFAKEOWN{n}"), format!("markerownsecret{n}"));
        let token = format!("markerowntoken{n}==");
        let ends = Utc::now() + inside.lasts.unwrap_or(TimeDelta::hours(6));
        drop(inside);
        self.knows(&id, &secret, Some(&token));
        let answer = json!({ "Code": "Success", "Type": "AWS-HMAC", "AccessKeyId": id,
            "SecretAccessKey": secret, "Token": token, "RoleArn": "fake",
            "Expiration": ends.format("%Y-%m-%dT%H:%M:%SZ").to_string() });
        let status = if metadata == Metadata::Fault {
            500
        } else {
            200
        };
        let given = Response::builder().status(status);
        given.body(answer.to_string().into()).unwrap()
    }

    pub fn set_ahead(&self, by: TimeDelta) {
        self.lock().ahead = by;
    }

    /// Answers nobody until it is let go.
    pub fn hold(&self, is_held: bool) {
        let held = if is_held { Held::All } else { Held::Nobody };
        self.held.send_replace(held);
    }

    /// The same for whoever asks in this region.
    pub fn hold_in(&self, region: &'static str) {
        self.held.send_replace(Held::In(region));
    }

    /// It is not known any more, as after its role was replaced.
    pub fn unlearn(&self, id: &str) {
        self.lock().keys.remove(id).unwrap();
    }

    /// How many ask at the moment, and the most there ever were.
    pub fn at_once(&self) -> (usize, usize) {
        let inside = self.lock();
        (inside.at_once, inside.most_at_once)
    }

    async fn answer(&self, parts: Parts, body: String) -> std::io::Result<Response<Body>> {
        {
            let mut inside = self.lock();
            inside.at_once += 1;
            inside.most_at_once = inside.most_at_once.max(inside.at_once);
        }
        let host = parts.headers[header::HOST].to_str().unwrap();
        let is_free = |held: &Held| match held {
            Held::Nobody => true,
            Held::All => false,
            Held::In(region) => !host.contains(region),
        };
        let _ = self.held.subscribe().wait_for(is_free).await;
        if host.starts_with("polly.") {
            self.lock().at_once -= 1;
            return self.speaks(&parts, &body).await;
        }
        let answer = self.decide(&parts, &body);
        if matches!(answer, Answer::Never) {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        self.lock().at_once -= 1;
        let (status, text) = match answer {
            Answer::Text(status, text) => (status, text),
            Answer::Redirect => {
                let to = "https://sts.us-east-1.amazonaws.com/";
                let answer = Response::builder().status(307).header(header::LOCATION, to);
                return Ok(answer.body(Body::empty()).unwrap());
            }
            Answer::No(status, code, message) => (
                status,
                format!(
                    "<ErrorResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\n  \
                     <Error>\n    <Type>Sender</Type>\n    <Code>{code}</Code>\n    \
                     <Message>{message}</Message>\n  </Error>\n  <RequestId>fake</RequestId>\n\
                     </ErrorResponse>\n"
                ),
            ),
            Answer::Cut | Answer::Never => {
                let parts = [
                    Ok("<GetFederationTokenResponse>".to_owned()),
                    Err(std::io::Error::other("cut")),
                ];
                let body = Body::from_stream(futures_util::stream::iter(parts));
                return Ok(Response::new(body));
            }
        };
        let answer = Response::builder().status(StatusCode::from_u16(status).unwrap());
        Ok(answer.body(text.into()).unwrap())
    }

    fn decide(&self, parts: &Parts, body: &str) -> Answer {
        let mut inside = self.lock();
        let host = parts.headers[header::HOST].to_str().unwrap().to_owned();
        let parameters: BTreeMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        let authorization = parts.headers[header::AUTHORIZATION].to_str().unwrap();
        let (_, id) = authorization.split_once("Credential=").unwrap();
        let id = id.split('/').next().unwrap().to_owned();
        inside.calls.push(Call {
            host: host.clone(),
            signed_by: id.clone(),
            parameters: parameters.clone(),
        });
        if let Some(answer) = inside.next.pop_front() {
            return answer;
        }
        let no = |status, code, message: &str| Answer::No(status, code, message.into());
        let Some(known) = inside.keys.get(&id) else {
            return no(
                403,
                "InvalidClientTokenId",
                "The security token included in the request is invalid.",
            );
        };
        let token = parts.headers.get("x-amz-security-token");
        if token.map(|token| token.to_str().unwrap()) != known.token.as_deref() {
            return no(403, "InvalidClientTokenId", "The token is another one.");
        }
        if known.is_expired {
            return no(
                403,
                "ExpiredToken",
                "The security token included in the request is expired",
            );
        }
        let sent = parts.headers["x-amz-date"].to_str().unwrap();
        let form = "%Y%m%dT%H%M%SZ";
        let sent = NaiveDateTime::parse_from_str(sent, form).unwrap().and_utc();
        let (now, most) = (Utc::now() + inside.ahead, TimeDelta::minutes(15));
        let (said, here) = (sent.format(form), now.format(form));
        // In AWS's own words: IAM User Guide, "Troubleshoot Signature Version 4".
        if sent < now - most {
            let until = (now - most).format(form);
            let message =
                format!("Signature expired: {said} is now earlier than {until} ({here} - 15 min.)");
            return Answer::No(403, "SignatureDoesNotMatch", message);
        }
        if sent > now + most {
            let from = (now + most).format(form);
            let message = format!(
                "Signature not yet current: {said} is still later than {from} ({here} + 15 min.)"
            );
            return Answer::No(403, "SignatureDoesNotMatch", message);
        }
        let region = host.split('.').nth(1).unwrap();
        let of = ("sts", "POST\n/", true);
        let expected = authorization_of(of, &parts.headers, body, &id, &known.secret, region);
        if authorization != expected {
            return no(
                403,
                "SignatureDoesNotMatch",
                "The request signature we calculated does not match the signature you provided. \
                 Check your AWS Secret Access Key and signing method.",
            );
        }
        if parameters["Action"] == "GetCallerIdentity" {
            return Answer::Text(200, who_is(&id, inside.roots.contains(&id)));
        }
        inside.given += 1;
        let given = Known {
            secret: format!("{GIVEN_SECRET}{}", inside.given),
            token: Some(format!("{GIVEN_TOKEN}{}//+==", inside.given)),
            is_expired: false,
            policy: serde_json::from_str(&parameters["Policy"]).ok(),
        };
        let given_id = format!("ASIAFAKE{}", inside.given);
        inside.keys.insert(given_id, given);
        let asked = TimeDelta::seconds(parameters["DurationSeconds"].parse().unwrap());
        let ends = Utc::now() + inside.gives_for.unwrap_or(asked);
        let action = &parameters["Action"];
        Answer::Text(
            200,
            format!(
                "<{action}Response xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\n\
                 <{action}Result>\n<Credentials>\n\
                 <SessionToken>{GIVEN_TOKEN}{n}//+==</SessionToken>\n\
                 <SecretAccessKey>{GIVEN_SECRET}{n}</SecretAccessKey>\n\
                 <Expiration>{ends}</Expiration>\n\
                 <AccessKeyId>ASIAFAKE{n}</AccessKeyId>\n\
                 </Credentials>\n</{action}Result>\n</{action}Response>\n",
                n = inside.given,
                ends = ends.format("%Y-%m-%dT%H:%M:%SZ"),
            ),
        )
    }
}

/// In AWS's own form. A key of [`FakeEc2::key_in`](super::ec2::FakeEc2::key_in) has the account
/// in its ID, and all others are of one account.
fn who_is(id: &str, is_root: bool) -> String {
    let account = id.strip_prefix("AKIAFAKE").filter(|rest| {
        let mut digits = rest.bytes();
        rest.len() == 12 && digits.all(|byte| byte.is_ascii_digit())
    });
    let account = account.unwrap_or("123456789012");
    let arn = match id {
        _ if is_root => format!("arn:aws:iam::{account}:root"),
        id if id.starts_with("ASIA") => {
            format!("arn:aws:sts::{account}:assumed-role/fake-service/i-1234567890abcdef0")
        }
        _ => format!("arn:aws:iam::{account}:user/triple-c-web"),
    };
    format!(
        "<GetCallerIdentityResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\n  \
         <GetCallerIdentityResult>\n  <Arn>{arn}</Arn>\n    <UserId>AIDAFAKE</UserId>\n    \
         <Account>{account}</Account>\n  </GetCallerIdentityResult>\n  <ResponseMetadata>\n    \
         <RequestId>fake</RequestId>\n  </ResponseMetadata>\n</GetCallerIdentityResponse>\n"
    )
}

impl Aws {
    /// This access key is of the root user of its account.
    pub fn is_root(&self, id: &str) {
        self.lock().roots.push(id.into());
    }

    /// Who signed a request without a form, and what they may do, or how AWS says no.
    pub fn signer(
        &self,
        service: &str,
        parts: &Parts,
        body: &str,
    ) -> Result<(String, Option<Value>), &'static str> {
        let inside = self.lock();
        let of = |name: &str| parts.headers.get(name).map(|value| value.to_str().unwrap());
        let authorization = of("authorization").ok_or("MissingAuthenticationTokenException")?;
        let (_, id) = authorization.split_once("Credential=").unwrap();
        let id = id.split('/').next().unwrap();
        let known = inside.keys.get(id).ok_or("UnrecognizedClientException")?;
        if of("x-amz-security-token") != known.token.as_deref() {
            return Err("UnrecognizedClientException");
        }
        if known.is_expired {
            return Err("ExpiredTokenException");
        }
        let region = of("host").unwrap().split('.').nth(1).unwrap();
        let begins = format!("{}\n{}", parts.method, parts.uri.path());
        let of = (service, &*begins, of("content-type").is_some());
        let expected = authorization_of(of, &parts.headers, body, id, &known.secret, region);
        match authorization == expected && parts.uri.query().is_none() {
            true => Ok((id.into(), known.policy.clone())),
            false => Err("InvalidSignatureException"),
        }
    }
}

/// Whether a policy allows this, by the rules of AWS as far as this service uses them.
/// `profile` is the inference profile that a request for a model comes through.
pub fn allows(policy: &Value, action: &str, resource: &str, profile: Option<&str>) -> bool {
    let list = |value: &Value| -> Vec<String> {
        match value {
            Value::String(one) => vec![one.clone()],
            _ => serde_json::from_value(value.clone()).unwrap(),
        }
    };
    let any = |value: &Value, wanted: &str| list(value).iter().any(|one| fits(one, wanted));
    policy["Statement"].as_array().unwrap().iter().any(|one| {
        let known = ["Effect", "Action", "Resource", "Condition"];
        let one = one.as_object().unwrap();
        assert!(
            one.keys().all(|key| known.contains(&key.as_str())),
            "{one:?}"
        );
        assert_eq!(one["Effect"], "Allow");
        let holds = one.get("Condition").is_none_or(|condition| {
            let profiles = &condition["ArnLike"]["bedrock:InferenceProfileArn"];
            assert_eq!(
                condition,
                &serde_json::json!({ "ArnLike": { "bedrock:InferenceProfileArn": profiles } })
            );
            profile.is_some_and(|profile| any(profiles, profile))
        });
        holds && any(&one["Action"], action) && any(&one["Resource"], resource)
    })
}

/// `*` is any text, also none.
pub fn fits(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((begin, rest)) => text.strip_prefix(begin).is_some_and(|text| {
            (0..=text.len()).any(|at| text.is_char_boundary(at) && fits(rest, &text[at..]))
        }),
    }
}
