//! An EC2 inside the test process, over HTTPS. Where money or data is at stake it does what
//! AWS's documentation says: what the same request does a second time, what goes when an
//! instance is terminated, what is not seen at first. It checks each signature with
//! `aws_signature.rs`, and refuses what `tests/fixtures/ec2-policy.json` does not allow, which
//! is the policy that people give their key.
//!
//! What it does not do: capacity, quotas and plans (use [`How::Refuse`] and
//! [`FakeEc2::end_at_once`]), networks, and more than one region. Where the documentation leaves something open, a comment says so.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, Response};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{NaiveDateTime, TimeDelta, Utc};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use triple_c_web::aws::ec2::{
    marks, AccountId, AsWhom, Ec2, ExpectedInstance, GroupId, ImageId, InstanceId, InstanceType,
    Launch, RootDevice, SubnetId,
};
use triple_c_web::aws::{AccessKey, Elsewhere, Region};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

use super::aws::{fits, key, region, Aws, ID, SECRET};
use super::aws_signature::authorization_of;
use super::https::Https;

pub const REGION: &str = "us-west-2";
/// Both are from AWS's documentation.
pub const ACCOUNT: &str = "123456789012";
pub const OTHER_ACCOUNT: &str = "210987654321";
pub const IMAGE: &str = "ami-1234567890abcdef0";
pub const SUBNET: &str = "subnet-1234567890abcdef0";
/// In another zone.
pub const OTHER_SUBNET: &str = "subnet-1234567890abcdef1";
pub const GROUP: &str = "sg-1234567890abcdef0";
/// Whose systems the policy is for.
pub const INSTALLATION: Uuid = Uuid::from_u128(0x1111);
/// Long enough for a slow machine.
pub const LONG: Duration = Duration::from_secs(20);

const VPC: &str = "vpc-1234567890abcdef0";
/// Each subnet with its zone.
const ZONES: [(&str, &str); 2] = [(SUBNET, "us-west-2a"), (OTHER_SUBNET, "us-west-2b")];
const NAMESPACE: &str = "http://ec2.amazonaws.com/doc/2016-11-15/";
/// A copy of `web/aws/policy.json`: a test compares them.
pub const POLICY: &str = include_str!("../fixtures/ec2-policy.json");

/// How `build-image.sh` describes an image.
const DESCRIPTION: &str = "Triple-C template version 1";

/// What goes wrong with one call.
#[derive(Debug, Clone, Copy)]
pub enum How {
    /// It is refused with this code, and nothing is done.
    Refuse(&'static str),
    /// It is done, and the connection ends before the answer.
    LoseAnswer,
    /// The connection ends, and nothing is done.
    LoseRequest,
    /// It is done, and the answer is not that of AWS.
    Garble,
    /// It is done, and answered so much later.
    Late(Duration),
    /// It is done, and answered only after [`FakeEc2::recover`].
    Held,
    /// AWS does not answer from this call on, for so long. Calls meanwhile are neither counted
    /// nor done.
    Away(Duration),
}

/// What it was asked for.
#[derive(Debug, Clone)]
pub struct Call {
    pub action: String,
    pub signed_by: String,
    pub parameters: Parameters,
    /// To the letter.
    pub body: String,
}

pub type Parameters = BTreeMap<String, String>;

/// An instance that was started, as [`FakeEc2::on_start`] sees it.
#[derive(Clone)]
pub struct Started {
    pub id: String,
    /// As it was before it was encoded.
    pub user_data: String,
    /// Whether it is the first time. cloud-init uses the user data only then.
    pub is_first: bool,
    pub ec2: FakeEc2,
    /// Cancelled when it is asked to stop, or is terminated.
    pub off: CancellationToken,
}

type Hook = Arc<dyn Fn(Started) + Send + Sync>;
type Answer = Arc<dyn Fn(&Call) -> Response<Body> + Send + Sync>;

#[derive(Clone)]
pub struct FakeEc2 {
    pub port: u16,
    /// The CA of its certificate.
    pub ca: String,
    state: Arc<Mutex<State>>,
    is_held: watch::Sender<bool>,
}

struct Known {
    secret: String,
    account: String,
}

struct State {
    keys: BTreeMap<String, Known>,
    /// Who knows the credentials of a role, and the account of that.
    role: Option<(Aws, String)>,
    installation: Uuid,
    /// See [`FakeEc2::set_policy`].
    policy: String,
    image: Image,
    group_lets_in: bool,
    /// Of the subnets and the group.
    network_tags: Parameters,
    group_vpc: &'static str,
    /// Whether the second is listed too. It can be used anyway.
    shows_other_subnet: bool,
    /// Types with the zones that do not have them.
    not_offered: Vec<(&'static str, &'static str)>,
    machines: BTreeMap<String, Machine>,
    /// With what each `ClientToken` was used, and which instance it made. With a subnet it
    /// counts for the zone of that: account, zone and token.
    tokens: BTreeMap<(String, &'static str, String), (Parameters, String)>,
    /// The instance of each disk that there is.
    disks: BTreeMap<String, String>,
    cards: BTreeMap<String, String>,
    made: u32,
    /// How long an instance takes to start, stop and end.
    takes: Duration,
    unseen_for: usize,
    untagged_for: usize,
    ends_at_once: Option<&'static str>,
    stale_for: usize,
    page: usize,
    empty_pages: usize,
    /// By how much its clock is ahead.
    ahead: TimeDelta,
    calls: Vec<Call>,
    failures: BTreeMap<usize, How>,
    fail_each: Vec<(&'static str, How)>,
    /// How many launches it takes now, how many at most, how many more each second, and when
    /// that was so.
    launches: Option<(f64, f64, f64, Instant)>,
    away_until: Option<Instant>,
    hook: Option<Hook>,
    answer: Option<Answer>,
}

struct Image {
    state: &'static str,
    architecture: &'static str,
    description: &'static str,
    gib: u32,
    tags: Parameters,
    /// Its disks beside the first: device and `DeleteOnTermination`.
    more: Vec<(&'static str, bool)>,
}

struct Disk {
    device: String,
    volume: String,
    goes: bool,
}

struct Machine {
    account: String,
    kind: String,
    tags: Parameters,
    token: String,
    user_data: String,
    disks: Vec<Disk>,
    card: String,
    card_goes: bool,
    state: &'static str,
    /// What it will be, and when.
    next: Option<(&'static str, Instant)>,
    /// So many descriptions do not show it yet.
    unseen: usize,
    /// So many descriptions show it without its tags.
    untagged: usize,
    /// Why it ended by itself.
    reason: Option<&'static str>,
    subnet: &'static str,
    /// So many descriptions show this instead of its state.
    stale: (usize, &'static str),
    starts: usize,
    off: CancellationToken,
}

/// Why a call is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct No {
    pub status: u16,
    pub code: &'static str,
    message: String,
}

fn no<T>(code: &'static str, message: impl Into<String>) -> Result<T, No> {
    let status = match code {
        "InsufficientInstanceCapacity" | "InternalError" => 500,
        "RequestLimitExceeded" | "Unavailable" => 503,
        "AuthFailure" => 401,
        "UnauthorizedOperation" | "SignatureDoesNotMatch" => 403,
        "DryRunOperation" => 412,
        _ => 400,
    };
    Err(No {
        status,
        code,
        message: message.into(),
    })
}

impl FakeEc2 {
    /// With an image, a subnet and a security group, and a key with the policy that people give it.
    pub async fn start() -> FakeEc2 {
        let https = Https::listen_as(&[&region(REGION).ec2_host()]).await;
        let known = Known {
            secret: SECRET.into(),
            account: ACCOUNT.into(),
        };
        let fake = FakeEc2 {
            port: https.url.port().unwrap(),
            ca: https.ca.clone(),
            is_held: watch::Sender::default(),
            state: Arc::new(Mutex::new(State {
                keys: BTreeMap::from([(ID.into(), known)]),
                role: None,
                installation: INSTALLATION,
                policy: POLICY.into(),
                image: Image {
                    state: "available",
                    architecture: "x86_64",
                    description: DESCRIPTION,
                    gib: 20,
                    tags: BTreeMap::from([("triple-c".into(), "image".into())]),
                    more: Vec::new(),
                },
                group_lets_in: false,
                network_tags: BTreeMap::from([("triple-c".into(), "network".into())]),
                group_vpc: VPC,
                shows_other_subnet: false,
                not_offered: Vec::new(),
                machines: BTreeMap::new(),
                tokens: BTreeMap::new(),
                disks: BTreeMap::new(),
                cards: BTreeMap::new(),
                made: 0,
                takes: Duration::ZERO,
                unseen_for: 0,
                untagged_for: 0,
                ends_at_once: None,
                stale_for: 0,
                page: 1000,
                empty_pages: 0,
                ahead: TimeDelta::zero(),
                calls: Vec::new(),
                failures: BTreeMap::new(),
                fail_each: Vec::new(),
                launches: None,
                away_until: None,
                hook: None,
                answer: None,
            })),
        };
        let (this, away) = (fake.clone(), fake.clone());
        https.serve(
            move || away.is_away(),
            move |request: Request<_>| {
                let this = this.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = to_bytes(Body::new(body), 1 << 20).await.unwrap();
                    let body = String::from_utf8(body.to_vec()).unwrap();
                    assert_eq!((&parts.method, parts.uri.path()), (&Method::POST, "/"));
                    assert_eq!(parts.uri.query(), None);
                    this.serve(&parts.headers, body).await
                }
            },
        );
        fake
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn is_away(&self) -> bool {
        let until = self.lock().away_until;
        until.is_some_and(|until| Instant::now() < until)
    }

    // Who asks it.

    pub fn client(&self) -> Ec2 {
        self.client_with(&key(), LONG)
    }

    pub fn client_with(&self, key: &AccessKey, limit: Duration) -> Ec2 {
        self.client_in(&region(REGION), key, limit)
    }

    pub fn client_in(&self, region: &Region, key: &AccessKey, limit: Duration) -> Ec2 {
        let who = AsWhom::Key(key.clone());
        Ec2::new(region, who, Some(self.elsewhere(limit))).unwrap()
    }

    /// As a service that runs in AWS, with the role that `aws` tells it of, in this account.
    pub fn client_with_role(&self, aws: &Aws, account: &str, limit: Duration) -> Ec2 {
        self.knows_role(aws, account);
        let who = AsWhom::Service(Arc::new(aws.sts(LONG)));
        Ec2::new(&region(REGION), who, Some(self.elsewhere(limit))).unwrap()
    }

    /// Takes the credentials that `aws` gives to a role in this account.
    pub fn knows_role(&self, aws: &Aws, account: &str) {
        self.lock().role = Some((aws.clone(), account.into()));
    }

    pub fn elsewhere(&self, limit: Duration) -> Elsewhere {
        let address = ([127, 0, 0, 1], self.port).into();
        Elsewhere {
            address,
            metadata: address,
            ca: self.ca.clone(),
            limit,
            metadata_limit: limit,
            remembers: LONG,
        }
    }

    /// A key of a user in this account.
    pub fn key_in(&self, account: &str) -> AccessKey {
        let id = format!("AKIAFAKE{account}");
        self.knows_key(&id, SECRET, account);
        AccessKey::parse(&format!("{id}:{SECRET}")).unwrap()
    }

    pub fn knows_key(&self, id: &str, secret: &str, account: &str) {
        let known = Known {
            secret: secret.into(),
            account: account.into(),
        };
        self.lock().keys.insert(id.into(), known);
    }

    // What it is asked for.

    /// The instance of this job for this system, in the installation of the policy.
    pub fn launch(&self, job: Uuid, system: SystemId) -> Launch {
        Launch {
            job,
            installation: self.lock().installation,
            system: system.0,
            image: ImageId::parse(IMAGE).unwrap(),
            root_device: RootDevice::parse("/dev/sda1").unwrap(),
            instance_type: InstanceType::parse("m7i-flex.large").unwrap(),
            subnet: SubnetId::parse(SUBNET).unwrap(),
            group: GroupId::parse(GROUP).unwrap(),
            system_gib: 20,
            data_gib: 20,
        }
    }

    pub fn expected(&self, id: &InstanceId, system: SystemId) -> ExpectedInstance {
        ExpectedInstance {
            account: AccountId::parse(ACCOUNT).unwrap(),
            instance: id.clone(),
            installation: self.lock().installation,
            system,
        }
    }

    // What goes wrong.

    /// The `call`-th call goes wrong, counted from 1 since the start.
    pub fn fail(&self, call: usize, how: How) {
        self.lock().failures.insert(call, how);
    }

    /// Every call of this action goes wrong like this.
    pub fn fail_each(&self, action: &'static str, how: How) {
        self.lock().fail_each.push((action, how));
    }

    /// It takes no more launches than so many at once and so many more each second, tried out
    /// or not. AWS says of itself that it is 5 and 2.
    pub fn takes_launches(&self, at_once: f64, each_second: f64) {
        self.lock().launches = Some((at_once, at_once, each_second, Instant::now()));
    }

    /// Nothing goes wrong any more, and whatever was held is answered.
    pub fn recover(&self) {
        let mut state = self.lock();
        state.failures.clear();
        state.fail_each.clear();
        state.launches = None;
        state.away_until = None;
        state.answer = None;
        drop(state);
        self.is_held.send_replace(false);
    }

    /// The next `descriptions` do not show an instance that is made from now on, and nothing
    /// can be done with it.
    pub fn unseen_for(&self, descriptions: usize) {
        self.lock().unseen_for = descriptions;
    }

    /// The next `descriptions` show an instance that is made from now on without its tags, once
    /// they show it. AWS promises nothing on when they are there.
    pub fn untagged_for(&self, descriptions: usize) {
        self.lock().untagged_for = descriptions;
    }

    /// An instance that is made from now on never runs: after `pending` it ends by itself for
    /// this reason, such as `Client.VolumeLimitExceeded`.
    pub fn end_at_once(&self, reason: Option<&'static str>) {
        self.lock().ends_at_once = reason;
    }

    /// After each change from now on the next `descriptions` show the state before it.
    pub fn stale_for(&self, descriptions: usize) {
        self.lock().stale_for = descriptions;
    }

    /// Answers everything from now on with what `answer` makes, until [`Self::recover`].
    pub fn answer(&self, answer: impl Fn(&Call) -> Response<Body> + Send + Sync + 'static) {
        self.lock().answer = Some(Arc::new(answer));
    }

    pub fn set_ahead(&self, by: TimeDelta) {
        self.lock().ahead = by;
    }

    // What there is.

    /// The installation that the policy names.
    pub fn set_installation(&self, installation: Uuid) {
        self.lock().installation = installation;
    }

    /// Another policy than [`POLICY`], with the same words to fill in.
    pub fn set_policy(&self, policy: Value) {
        self.lock().policy = policy.to_string();
    }

    pub fn policy() -> Value {
        serde_json::from_str(POLICY).unwrap()
    }

    pub fn set_image_tags(&self, tags: &[(&str, &str)]) {
        self.lock().image.tags = owned(tags);
    }

    /// The image has another disk, which goes with an instance or not.
    pub fn add_image_disk(&self, device: &'static str, goes: bool) {
        self.lock().image.more.push((device, goes));
    }

    /// Its state, what it is made for, its description and the size of its first disk.
    pub fn set_image(
        &self,
        (state, architecture): (&'static str, &'static str),
        (description, gib): (&'static str, u32),
    ) {
        let image = &mut self.lock().image;
        (image.state, image.architecture) = (state, architecture);
        (image.description, image.gib) = (description, gib);
    }

    /// Of the subnets and the security group.
    pub fn set_network_tags(&self, tags: &[(&str, &str)]) {
        self.lock().network_tags = owned(tags);
    }

    /// The security group is somewhere else than the subnets.
    pub fn move_group(&self) {
        self.lock().group_vpc = "vpc-2234567890abcdef0";
    }

    pub fn add_subnet(&self) {
        self.lock().shows_other_subnet = true;
    }

    pub fn does_not_offer(&self, kind: &'static str, zone: &'static str) {
        self.lock().not_offered.push((kind, zone));
    }

    pub fn let_in(&self, lets_in: bool) {
        self.lock().group_lets_in = lets_in;
    }

    /// How many entries there are on a page at most, and how many empty pages come first.
    pub fn set_pages(&self, size: usize, empty: usize) {
        let mut state = self.lock();
        (state.page, state.empty_pages) = (size, empty);
    }

    /// How long an instance takes from now on to start, stop or end.
    pub fn changes_take(&self, time: Duration) {
        self.lock().takes = time;
    }

    /// Whatever is starting, stopping or ending is done with it.
    pub fn settle(&self) {
        let mut state = self.lock();
        for machine in state.machines.values_mut() {
            if let Some((_, at)) = &mut machine.next {
                *at = Instant::now();
            }
        }
        state.advance();
    }

    /// An instance that runs, and was not made through this service.
    pub fn add(&self, account: &str, tags: &[(&str, &str)]) -> InstanceId {
        let mut state = self.lock();
        let disks = vec![("/dev/sda1".to_owned(), true)];
        let id = state.make(account, "t3.large", owned(tags), disks, true);
        let machine = state.machines.get_mut(&id).unwrap();
        (machine.state, machine.unseen, machine.untagged) = ("running", 0, 0);
        InstanceId::parse(&id).unwrap()
    }

    /// Somebody else changes them.
    pub fn set_tags(&self, id: &InstanceId, tags: &[(&str, &str)]) {
        self.lock().machine(id).tags = owned(tags);
    }

    /// Time goes by for a terminated instance: its tags go first.
    pub fn lose_tags(&self, id: &InstanceId) {
        let mut state = self.lock();
        state.advance();
        let machine = state.machine(id);
        assert_eq!(machine.state, "terminated");
        machine.tags.clear();
    }

    /// The next `descriptions` do not show an instance that is there, and nothing can be done
    /// with it meanwhile.
    pub fn hide(&self, id: &str, descriptions: usize) {
        let mut state = self.lock();
        state.machines.get_mut(id).unwrap().unseen = descriptions;
    }

    /// And then all of it.
    pub fn vanish(&self, id: &InstanceId) {
        let mut state = self.lock();
        state.advance();
        assert_eq!(state.machine(id).state, "terminated");
        state.machines.remove(id.as_str());
    }

    /// The instances that are listed, with their states.
    pub fn states(&self) -> BTreeMap<String, &'static str> {
        let mut state = self.lock();
        state.advance();
        let all = state.machines.iter();
        all.map(|(id, one)| (id.clone(), one.state)).collect()
    }

    /// What there is that costs money: the instances that have not ended, and every disk with
    /// the instance that it was made for.
    pub fn costs(&self) -> (Vec<String>, BTreeMap<String, String>) {
        let ended = ["shutting-down", "terminated"];
        let mut left = self.states();
        left.retain(|_, state| !ended.contains(state));
        (left.into_keys().collect(), self.lock().disks.clone())
    }

    /// Every network card, with its instance.
    pub fn cards(&self) -> BTreeMap<String, String> {
        self.lock().cards.clone()
    }

    pub fn tags(&self, id: &InstanceId) -> Parameters {
        self.lock().machine(id).tags.clone()
    }

    /// Every call that was counted.
    pub fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    /// Those calls that change something, or try to.
    pub fn changes(&self) -> Vec<Call> {
        let mut calls = self.calls();
        calls.retain(|call| !call.action.starts_with("Describe"));
        calls
    }

    /// Called for each instance that is started, in a task of its own.
    pub fn on_start<F>(&self, hook: impl Fn(Started) -> F + Send + Sync + 'static)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let hook = move |started| drop(tokio::spawn(hook(started)));
        self.lock().hook = Some(Arc::new(hook));
    }

    // How it answers.

    async fn serve(&self, headers: &HeaderMap, body: String) -> io::Result<Response<Body>> {
        let lost = || io::Error::other("lost");
        let parameters: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        let count = parameters.len();
        let parameters: Parameters = parameters.into_iter().collect();
        assert_eq!(parameters.len(), count, "a parameter came twice");
        let signer = self.lock().signer(headers, &body);
        let call = Call {
            action: parameters.get("Action").cloned().unwrap_or_default(),
            signed_by: signer.as_ref().map_or("", |(id, _)| id).to_owned(),
            parameters,
            body,
        };
        let (how, answer) = {
            let mut state = self.lock();
            state.calls.push(call.clone());
            let number = state.calls.len();
            let each = state.fail_each.iter();
            let each = each.filter(|(action, _)| *action == call.action);
            let each = each.map(|(_, how)| *how).next();
            let how = state.failures.remove(&number).or(each);
            if let Some(How::Away(time)) = how {
                state.away_until = Some(Instant::now() + time);
            }
            if matches!(how, Some(How::Held)) {
                self.is_held.send_replace(true);
            }
            (how, state.answer.clone())
        };
        if matches!(how, Some(How::LoseRequest | How::Away(_))) {
            return Err(lost());
        }
        if let Some(answer) = answer {
            return Ok(answer(&call));
        }
        let done = match (signer, how) {
            (Err(no), _) => Err(no),
            (_, Some(How::Refuse(code))) => no(code, "The test says so."),
            (Ok((_, account)), _) => self.ask(&account, &call.parameters),
        };
        match how {
            Some(How::LoseAnswer) => return Err(lost()),
            Some(How::Garble) => return Ok(Response::new("<html>not AWS</html>".into())),
            Some(How::Late(time)) => tokio::time::sleep(time).await,
            Some(How::Held) => {
                let _ = self.is_held.subscribe().wait_for(|held| !held).await;
            }
            _ => {}
        }
        let (status, text) = match done {
            Ok(text) => (200, text),
            Err(no) => (no.status, refusal(no.code, &no.message)),
        };
        let answer = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "text/xml;charset=UTF-8");
        Ok(answer.body(text.into()).unwrap())
    }

    /// What it does for whoever has shown that they are of this account.
    pub fn ask(&self, account: &str, asked: &Parameters) -> Result<String, No> {
        let mut state = self.lock();
        state.advance();
        let done = state.decide(account, asked);
        let hook = state.hook.clone();
        drop(state);
        let (text, started) = done?;
        if let (Some(hook), Some((id, user_data, is_first, off))) = (hook, started) {
            let ec2 = self.clone();
            hook(Started {
                id,
                user_data,
                is_first,
                ec2,
                off,
            });
        }
        Ok(text)
    }
}

/// How AWS says no.
pub fn refusal(code: &str, message: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Response><Errors><Error><Code>{}</Code>\
         <Message>{}</Message></Error></Errors><RequestID>fake</RequestID></Response>",
        escaped(code),
        escaped(message)
    )
}

fn owned(tags: &[(&str, &str)]) -> Parameters {
    let tags = tags.iter();
    tags.map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// The tags of a system, as [`FakeEc2::add`] takes them.
pub fn tags_of(installation: Uuid, system: SystemId) -> Vec<(&'static str, String)> {
    marks(installation, system).into()
}

fn escaped(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;")
}

type Did = (String, Option<(String, String, bool, CancellationToken)>);

/// Every parameter that is taken, with `N` for each number.
const KNOWN: [&str; 44] = [
    "Action",
    "Version",
    "DryRun",
    "MaxResults",
    "NextToken",
    "Filter.N.Name",
    "Filter.N.Value.N",
    "InstanceId.N",
    "ImageId.N",
    "Owner.N",
    "LocationType",
    "ClientToken",
    "MinCount",
    "MaxCount",
    "ImageId",
    "InstanceType",
    "UserData",
    "InstanceInitiatedShutdownBehavior",
    "MetadataOptions.HttpTokens",
    "MetadataOptions.HttpPutResponseHopLimit",
    "MetadataOptions.HttpEndpoint",
    "MetadataOptions.InstanceMetadataTags",
    "Placement.Tenancy",
    "CapacityReservationSpecification.CapacityReservationPreference",
    "NetworkInterface.N.DeviceIndex",
    "NetworkInterface.N.SubnetId",
    "NetworkInterface.N.SecurityGroupId.N",
    "NetworkInterface.N.AssociatePublicIpAddress",
    "NetworkInterface.N.DeleteOnTermination",
    "BlockDeviceMapping.N.DeviceName",
    "BlockDeviceMapping.N.Ebs.VolumeSize",
    "BlockDeviceMapping.N.Ebs.VolumeType",
    "BlockDeviceMapping.N.Ebs.Iops",
    "BlockDeviceMapping.N.Ebs.Throughput",
    "BlockDeviceMapping.N.Ebs.Encrypted",
    "BlockDeviceMapping.N.Ebs.DeleteOnTermination",
    "CreditSpecification.CpuCredits",
    "TagSpecification.N.ResourceType",
    "TagSpecification.N.Tag.N.Key",
    "TagSpecification.N.Tag.N.Value",
    // Known, so that the policy and not the spelling refuses them.
    "KeyName",
    "IamInstanceProfile.Name",
    "SubnetId",
    "SecurityGroupId.N",
];

fn is_known(name: &str) -> bool {
    let parts = name.split('.').map(|part| match part.parse::<u32>() {
        Ok(_) => "N",
        Err(_) => part,
    });
    KNOWN.contains(&&*parts.collect::<Vec<_>>().join("."))
}

/// The tags for what is made of this kind.
fn tags_for(asked: &Parameters, kind: &str) -> Parameters {
    let mut tags = Parameters::new();
    for n in 1..=9 {
        let of = format!("TagSpecification.{n}");
        if asked.get(&format!("{of}.ResourceType")).map(|kind| &**kind) != Some(kind) {
            continue;
        }
        for m in 1..=50 {
            let of = |what| asked.get(&format!("{of}.Tag.{m}.{what}")).cloned();
            if let (Some(key), Some(value)) = (of("Key"), of("Value")) {
                tags.insert(key, value);
            }
        }
    }
    tags
}

/// A disk that is to be made: what the request says of it, or else the image.
#[derive(Default)]
struct Wanted {
    size: Option<String>,
    kind: Option<String>,
    iops: Option<String>,
    throughput: Option<String>,
    encrypted: Option<String>,
    goes: bool,
}

impl State {
    fn machine(&mut self, id: &InstanceId) -> &mut Machine {
        let machine = self.machines.get_mut(id.as_str());
        machine.expect("there is no such instance")
    }

    /// Whose key it is signed with, and of which account they are.
    fn signer(&self, headers: &HeaderMap, body: &str) -> Result<(String, String), No> {
        let of = |name: &str| headers.get(name).map(|value| value.to_str().unwrap());
        let not_known = "AWS was not able to validate the provided access credentials";
        let Some(authorization) = of("authorization") else {
            return no("MissingAuthenticationToken", "Request is missing it");
        };
        let id = authorization.split_once("Credential=");
        let id = id.and_then(|(_, rest)| rest.split('/').next()).unwrap();
        let of_role = self.role.as_ref().and_then(|(aws, account)| {
            let (secret, token, is_expired) = aws.known(id)?;
            Some((secret, token?, is_expired, account))
        });
        // A session token has to be there with the credentials of a role, and with no others.
        let (secret, account) = match (self.keys.get(id), &of_role, of("x-amz-security-token")) {
            (Some(known), _, None) => (&known.secret, &known.account),
            (None, Some((secret, token, is_expired, account)), Some(sent)) if sent == token => {
                if *is_expired {
                    return no("RequestExpired", "Request has expired.");
                }
                (secret, *account)
            }
            _ => return no("AuthFailure", not_known),
        };
        let form = "%Y%m%dT%H%M%SZ";
        let sent = NaiveDateTime::parse_from_str(of("x-amz-date").unwrap(), form);
        let late = (Utc::now() + self.ahead) - sent.unwrap().and_utc();
        if late.abs() > TimeDelta::minutes(15) {
            return no("RequestExpired", "Request has expired.");
        }
        let expected =
            authorization_of(("ec2", "POST\n/", true), headers, body, id, secret, REGION);
        if authorization != expected || of("host") != Some(&region(REGION).ec2_host()) {
            return no(
                "SignatureDoesNotMatch",
                "The request signature we calculated does not match the signature you provided. \
                 Check your AWS Secret Access Key and signing method.",
            );
        }
        Ok((id.into(), account.clone()))
    }

    /// What was to happen until now has happened.
    fn advance(&mut self) {
        let State {
            machines,
            disks,
            cards,
            ..
        } = self;
        for machine in machines.values_mut() {
            let due = machine.next.take_if(|(_, at)| *at <= Instant::now());
            let Some((state, _)) = due else {
                continue;
            };
            machine.state = state;
            if state == "terminated" {
                for disk in machine.disks.drain(..).filter(|disk| disk.goes) {
                    disks.remove(&disk.volume);
                }
                if machine.card_goes {
                    cards.remove(&machine.card);
                }
            }
        }
    }

    fn decide(&mut self, account: &str, asked: &Parameters) -> Result<Did, No> {
        let of = |name: &str| asked.get(name).map(String::as_str);
        if of("Version") != Some("2016-11-15") {
            return no("InvalidParameterValue", "another version");
        }
        if let Some(name) = asked.keys().find(|name| !is_known(name)) {
            return no(
                "UnknownParameter",
                format!("The parameter {name} is not recognized"),
            );
        }
        match of("Action").unwrap_or_default() {
            action if action.starts_with("Describe") => {
                self.may(action, "*", &Parameters::new(), account)?;
                self.describe(action, account, asked)
                    .map(|text| (text, None))
            }
            "RunInstances" => {
                if let Some((left, most, each_second, at)) = &mut self.launches {
                    let more = at.elapsed().as_secs_f64() * *each_second;
                    (*left, *at) = ((*left + more).min(*most), Instant::now());
                    if *left < 1.0 {
                        return no("RequestLimitExceeded", "Request limit exceeded.");
                    }
                    *left -= 1.0;
                }
                self.run(account, asked)
            }
            action @ ("StartInstances" | "StopInstances" | "TerminateInstances") => {
                self.change(action, account, asked)
            }
            action => no("InvalidAction", action),
        }
    }

    /// Whether the policy of the key lets it do this. A key of another account has the same.
    fn may(
        &self,
        action: &str,
        resource: &str,
        context: &Parameters,
        account: &str,
    ) -> Result<(), No> {
        let policy = self
            .policy
            .replace("INSTALLATION", &self.installation.to_string());
        // One word stands for a list, as `web/aws/setup.sh` fills it in.
        let arn = |(subnet, _)| format!("\"arn:aws:ec2:{REGION}:{account}:subnet/{subnet}\"");
        let policy = policy.replace("\"SUBNETS\"", &ZONES.map(arn).join(", "));
        let policy = policy.replace("REGION", REGION);
        let policy = policy.replace("security-group/GROUP", &format!("security-group/{GROUP}"));
        let policy = policy.replace("ACCOUNT", account);
        let mut context = context.clone();
        context.insert("aws:RequestedRegion".into(), REGION.into());
        let policy = serde_json::from_str(&policy).unwrap();
        match allows(&policy, &format!("ec2:{action}"), resource, &context) {
            true => Ok(()),
            false => no(
                "UnauthorizedOperation",
                format!("You are not authorized to perform this operation: {action} on {resource}"),
            ),
        }
    }

    // Describing.

    fn describe(&mut self, action: &str, account: &str, asked: &Parameters) -> Result<String, No> {
        let numbered = |name: &str| -> Vec<&String> {
            let all = (1..=200).map_while(|n| asked.get(&format!("{name}.{n}")));
            all.collect()
        };
        let mut filters = Vec::new();
        for n in 1..=10 {
            if let Some(name) = asked.get(&format!("Filter.{n}.Name")) {
                filters.push((name.as_str(), numbered(&format!("Filter.{n}.Value"))));
            }
        }
        let ids = numbered("InstanceId");
        let most: Option<usize> = asked.get("MaxResults").map(|most| most.parse().unwrap());
        if most.is_some_and(|most| !(5..=1000).contains(&most)) {
            return no("InvalidParameterValue", "MaxResults is not from 5 to 1000");
        }
        if most.is_some() && !ids.is_empty() {
            return no("InvalidParameterCombination", "MaxResults and instance IDs");
        }
        let (set, mut entries) = match action {
            "DescribeInstances" => {
                let unknown = |id: &&&String| {
                    let machine = self.machines.get(**id);
                    machine.is_none_or(|one| one.unseen > 0 || one.account != account)
                };
                if let Some(id) = ids.iter().find(unknown) {
                    let message = format!("The instance ID '{id}' does not exist");
                    return no("InvalidInstanceID.NotFound", message);
                }
                let mut entries = Vec::new();
                for (id, machine) in &mut self.machines {
                    if machine.unseen > 0 {
                        machine.unseen -= 1;
                        continue;
                    }
                    let is_asked = ids.is_empty() || ids.contains(&id);
                    if machine.account != account || !is_asked {
                        continue;
                    }
                    // A filter by tag does not find them either.
                    let mut hidden = Parameters::new();
                    let is_late = machine.untagged > 0;
                    if is_late {
                        machine.untagged -= 1;
                        std::mem::swap(&mut hidden, &mut machine.tags);
                    }
                    let fits = machine.fits(id, &filters);
                    if matches!(fits, Ok(true)) {
                        entries.push(machine.shown(id));
                    }
                    if is_late {
                        machine.tags = hidden;
                    }
                    fits?;
                }
                ("reservationSet", entries)
            }
            "DescribeSubnets" => {
                let mut entries = Vec::new();
                for (id, zone) in self.subnets() {
                    let tags = &self.network_tags;
                    if account != ACCOUNT || !is_only(&filters, "subnet-id", id, tags)? {
                        continue;
                    }
                    entries.push(format!(
                        "<item><subnetId>{id}</subnetId><state>available</state>\
                     <ownerId>{ACCOUNT}</ownerId><vpcId>{VPC}</vpcId>\
                     <cidrBlock>192.0.2.0/24</cidrBlock><ipv6CidrBlockAssociationSet/>\
                     <availableIpAddressCount>251</availableIpAddressCount>\
                     <availabilityZone>{zone}</availabilityZone>{}</item>",
                        tag_set(tags)
                    ));
                }
                ("subnetSet", entries)
            }
            "DescribeSecurityGroups" => {
                let is_it =
                    account == ACCOUNT && is_only(&filters, "group-id", GROUP, &self.network_tags)?;
                let any = "<item><ipProtocol>-1</ipProtocol><groups/><ipRanges><item>\
                           <cidrIp>0.0.0.0/0</cidrIp></item></ipRanges><prefixListIds/></item>";
                let entry = format!(
                    "<item><ownerId>{ACCOUNT}</ownerId><groupId>{GROUP}</groupId>\
                     <groupName>fake</groupName><groupDescription>fake</groupDescription>\
                     <vpcId>{}</vpcId><ipPermissions>{}</ipPermissions>\
                     <ipPermissionsEgress>{any}</ipPermissionsEgress>{}</item>",
                    self.group_vpc,
                    if self.group_lets_in { any } else { "" },
                    tag_set(&self.network_tags)
                );
                let entry = is_it.then_some(entry);
                ("securityGroupInfo", entry.into_iter().collect())
            }
            "DescribeImages" => {
                // Another account does not see a private image.
                let ids = numbered("ImageId");
                if ids.is_empty() {
                    assert_eq!(numbered("Owner"), ["self"], "anybody's images");
                    let is_it = is_only(&filters, "image-id", IMAGE, &self.image.tags)?;
                    let entry = (is_it && account == ACCOUNT).then(|| self.image.shown());
                    return Ok(described(
                        action,
                        "imagesSet",
                        entry.as_deref().unwrap_or(""),
                    ));
                }
                if ids != [IMAGE] || account != ACCOUNT {
                    let message = format!("The image id '{ids:?}' does not exist");
                    return no("InvalidAMIID.NotFound", message);
                }
                ("imagesSet", vec![self.image.shown()])
            }
            "DescribeInstanceTypeOfferings" => {
                let [("instance-type", types)] = &filters[..] else {
                    return no("InvalidParameterValue", "The filter is invalid");
                };
                assert_eq!(asked["LocationType"], "availability-zone");
                let mut entries = Vec::new();
                for kind in types {
                    for (_, zone) in ZONES {
                        if !self.not_offered.contains(&(kind.as_str(), zone)) {
                            entries.push(format!(
                                "<item><instanceType>{kind}</instanceType>\
                                 <location>{zone}</location>\
                                 <locationType>availability-zone</locationType></item>"
                            ));
                        }
                    }
                }
                ("instanceTypeOfferingSet", entries)
            }
            _ => return no("InvalidAction", action),
        };
        // A page may be empty though there are more.
        let mut next = String::new();
        if let Some(most) = most {
            let at = asked.get("NextToken").map(|token| {
                let token = token.strip_prefix("fake+page/").unwrap();
                token.parse::<usize>().unwrap()
            });
            let (at, empty) = (at.unwrap_or(0), self.empty_pages);
            let size = most.min(self.page);
            let from = at.saturating_sub(empty) * size;
            let is_last = at >= empty && from + size >= entries.len();
            if !is_last {
                next = format!("<nextToken>fake+page/{}</nextToken>", at + 1);
            }
            let taken = if at < empty { 0 } else { size };
            entries = entries.into_iter().skip(from).take(taken).collect();
        }
        let entries = entries.concat();
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{action}Response xmlns=\"{NAMESPACE}\">\
             <requestId>fake</requestId><{set}>{entries}</{set}>{next}</{action}Response>"
        ))
    }

    /// The subnets that are listed, with their zones.
    fn subnets(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        ZONES
            .into_iter()
            .take(1 + usize::from(self.shows_other_subnet))
    }

    // Making.

    fn run(&mut self, account: &str, asked: &Parameters) -> Result<Did, No> {
        let of = |name: &str| asked.get(name).map(String::as_str);
        let must = |name: &str| match of(name) {
            Some(value) => Ok(value),
            None => no(
                "MissingParameter",
                format!("The request must contain {name}"),
            ),
        };
        if (must("MinCount")?, must("MaxCount")?) != ("1", "1") {
            return no("InvalidParameterValue", "this service makes one at a time");
        }
        let kind = must("InstanceType")?;
        let token = of("ClientToken").unwrap_or_default();
        if token.len() > 64 || !token.is_ascii() {
            return no("InvalidParameterValue", "ClientToken");
        }
        let user_data = STANDARD.decode(of("UserData").unwrap_or_default());
        let Ok(user_data) = user_data else {
            return no(
                "InvalidUserData.Malformed",
                "Invalid BASE64 encoding of user data.",
            );
        };
        if user_data.len() > 16 * 1024 {
            return no(
                "InvalidParameterValue",
                "User data is limited to 16384 bytes",
            );
        }
        // The documentation knows them for T types alone.
        if of("CreditSpecification.CpuCredits").is_some() && !kind.starts_with('t') {
            return no("InvalidParameterCombination", "CpuCredits");
        }
        if must("ImageId")? != IMAGE || account != ACCOUNT {
            return no("InvalidAMIID.NotFound", "The image id does not exist");
        }
        let card = "NetworkInterface.1";
        let subnet = must(&format!("{card}.SubnetId"))?;
        let group = must(&format!("{card}.SecurityGroupId.1"))?;

        // The disks of the image, as far as the request does not say otherwise, and its own.
        let mut disks = BTreeMap::from([("/dev/sda1".to_owned(), Wanted::default())]);
        disks.get_mut("/dev/sda1").unwrap().goes = true;
        for (device, goes) in &self.image.more {
            let goes = *goes;
            let wanted = Wanted {
                goes,
                ..Wanted::default()
            };
            disks.insert(device.to_string(), wanted);
        }
        for n in 1..=9 {
            let disk = format!("BlockDeviceMapping.{n}");
            let Some(device) = of(&format!("{disk}.DeviceName")) else {
                continue;
            };
            let of = |what: &str| asked.get(&format!("{disk}.Ebs.{what}")).cloned();
            let is_of_image = disks.get(device).is_some_and(|disk| disk.goes);
            let goes = of("DeleteOnTermination").map(|goes| goes == "true");
            let wanted = Wanted {
                size: of("VolumeSize"),
                kind: of("VolumeType"),
                iops: of("Iops"),
                throughput: of("Throughput"),
                encrypted: of("Encrypted"),
                // Those beside the first stay, unless the request says otherwise.
                goes: goes.unwrap_or(is_of_image),
            };
            disks.insert(device.into(), wanted);
        }

        self.may_run(account, asked, &disks, (subnet, group))?;
        let Some((subnet, zone)) = ZONES.into_iter().find(|(id, _)| *id == subnet) else {
            return no("InvalidSubnetID.NotFound", "The subnet ID does not exist");
        };
        if group != GROUP {
            return no("InvalidGroup.NotFound", "The security group does not exist");
        }
        if of("DryRun") == Some("true") {
            let message = "Request would have succeeded, but DryRun flag is set.";
            return no("DryRunOperation", message);
        }

        let used = (account.to_owned(), zone, token.to_owned());
        if let Some((before, id)) = self.tokens.get(&used) {
            if before != asked {
                return no(
                    "IdempotentParameterMismatch",
                    "Arguments on this idempotent request are inconsistent with arguments used in \
                     previous request(s).",
                );
            }
            let ended = ["shutting-down", "terminated"];
            return match self.machines.get(id) {
                Some(machine) if !ended.contains(&machine.state) => Ok((self.ran(id), None)),
                _ => no("IdempotentInstanceTerminated", "The instance is terminated"),
            };
        }
        let disks = disks.into_iter().map(|(device, disk)| (device, disk.goes));
        let card_goes = of(&format!("{card}.DeleteOnTermination")) == Some("true");
        let tags = tags_for(asked, "instance");
        let id = self.make(account, kind, tags, disks.collect(), card_goes);
        let takes = self.takes;
        let machine = self.machines.get_mut(&id).unwrap();
        machine.token = token.into();
        machine.user_data = String::from_utf8(user_data).unwrap();
        machine.subnet = subnet;
        machine.reason = self.ends_at_once;
        let then = match machine.reason {
            Some(_) => "terminated",
            None => "running",
        };
        machine.next = Some((then, Instant::now() + takes));
        machine.starts = 1;
        // Nothing runs on one that never does.
        let started = machine.reason.is_none().then(|| {
            let (data, off) = (machine.user_data.clone(), machine.off.clone());
            (id.clone(), data, true, off)
        });
        if !token.is_empty() {
            self.tokens.insert(used, (asked.clone(), id.clone()));
        }
        Ok((self.ran(&id), started))
    }

    /// Whether the policy allows everything that this makes, uses and tags. AWS asks it for
    /// each by itself.
    fn may_run(
        &self,
        account: &str,
        asked: &Parameters,
        disks: &BTreeMap<String, Wanted>,
        (subnet, group): (&str, &str),
    ) -> Result<(), No> {
        let arn = |kind: &str, id: &str| {
            let account = if kind == "image" { "" } else { account };
            format!("arn:aws:ec2:{REGION}:{account}:{kind}/{id}")
        };
        let requested = |kind: &str| -> Parameters {
            let tags = tags_for(asked, kind).into_iter();
            tags.map(|(key, value)| (format!("aws:RequestTag/{key}"), value))
                .collect()
        };
        // Only what the request says: what it leaves out is not there to be compared.
        let add = |context: &mut Parameters, key: &str, value: Option<&String>| {
            context.extend(value.map(|value| (key.to_owned(), value.clone())));
        };
        let may = |kind: &str, id: &str, context: &Parameters| {
            self.may("RunInstances", &arn(kind, id), context, account)
        };
        let mut instance = requested("instance");
        for (key, name) in [
            ("ec2:InstanceType", "InstanceType"),
            ("ec2:MetadataHttpTokens", "MetadataOptions.HttpTokens"),
            ("ec2:Tenancy", "Placement.Tenancy"),
            (
                "ec2:MetadataHttpPutResponseHopLimit",
                "MetadataOptions.HttpPutResponseHopLimit",
            ),
        ] {
            add(&mut instance, key, asked.get(name));
        }
        may("instance", "*", &instance)?;
        for disk in disks.values() {
            let mut volume = requested("volume");
            add(&mut volume, "ec2:VolumeType", disk.kind.as_ref());
            add(&mut volume, "ec2:VolumeSize", disk.size.as_ref());
            add(&mut volume, "ec2:VolumeIops", disk.iops.as_ref());
            add(
                &mut volume,
                "ec2:VolumeThroughput",
                disk.throughput.as_ref(),
            );
            let encrypted = disk.encrypted.clone().unwrap_or("false".into());
            add(&mut volume, "ec2:Encrypted", Some(&encrypted));
            may("volume", "*", &volume)?;
        }
        let image = self.image.tags.iter();
        let image = image.map(|(key, value)| (format!("aws:ResourceTag/{key}"), value.clone()));
        may("image", IMAGE, &image.collect())?;
        may("subnet", subnet, &Parameters::new())?;
        may("security-group", group, &Parameters::new())?;
        may("network-interface", "*", &requested("network-interface"))?;
        for used in ["KeyName", "IamInstanceProfile.Name"] {
            // Neither is in the policy: `key-pair/*`, and `iam:PassRole`.
            if let Some(name) = asked.get(used) {
                may("key-pair", name, &Parameters::new())?;
            }
        }
        let created = Parameters::from([("ec2:CreateAction".into(), "RunInstances".into())]);
        for kind in ["instance", "volume", "network-interface"] {
            if !tags_for(asked, kind).is_empty() {
                self.may("CreateTags", &arn(kind, "*"), &created, account)?;
            }
        }
        Ok(())
    }

    /// An instance that is starting, with its disks and card.
    fn make(
        &mut self,
        account: &str,
        kind: &str,
        tags: Parameters,
        disks: Vec<(String, bool)>,
        card_goes: bool,
    ) -> String {
        self.made += 1;
        let number = self.made;
        let id = format!("i-{number:017x}");
        let disks = disks.into_iter().enumerate();
        let disks = disks.map(|(at, (device, goes))| Disk {
            device,
            volume: format!("vol-{number:015x}{at:02x}"),
            goes,
        });
        let disks: Vec<Disk> = disks.collect();
        let volumes = disks.iter().map(|disk| (disk.volume.clone(), id.clone()));
        self.disks.extend(volumes);
        let card = format!("eni-{number:017x}");
        self.cards.insert(card.clone(), id.clone());
        let machine = Machine {
            account: account.into(),
            kind: kind.into(),
            tags,
            token: String::new(),
            user_data: String::new(),
            disks,
            card,
            card_goes,
            state: "pending",
            next: None,
            unseen: self.unseen_for,
            untagged: self.untagged_for,
            reason: None,
            subnet: SUBNET,
            stale: (0, "pending"),
            starts: 0,
            off: CancellationToken::new(),
        };
        self.machines.insert(id.clone(), machine);
        id
    }

    fn ran(&self, id: &str) -> String {
        let reservation = self.machines[id].reservation(id, self.machines[id].state);
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<RunInstancesResponse \
             xmlns=\"{NAMESPACE}\"><requestId>fake</requestId>{reservation}</RunInstancesResponse>"
        )
    }

    // Changing.

    fn change(&mut self, action: &str, account: &str, asked: &Parameters) -> Result<Did, No> {
        let id = match (asked.get("InstanceId.1"), asked.get("InstanceId.2")) {
            (Some(id), None) => id.clone(),
            _ => return no("InvalidParameterCombination", "one instance at a time"),
        };
        let found = self.machines.get(&id);
        let found = found.filter(|one| one.unseen == 0 && one.account == account);
        let Some(machine) = found else {
            let message = format!("The instance ID '{id}' does not exist");
            return no("InvalidInstanceID.NotFound", message);
        };
        // Whether the policy sees tags that are not shown yet is not documented.
        let tags = machine.tags.iter().filter(|_| machine.untagged == 0);
        let tags = tags.map(|(key, value)| (format!("aws:ResourceTag/{key}"), value.clone()));
        let arn = format!("arn:aws:ec2:{REGION}:{account}:instance/{id}");
        self.may(action, &arn, &tags.collect(), account)?;

        let (takes, stale_for) = (self.takes, self.stale_for);
        let machine = self.machines.get_mut(&id).unwrap();
        let before = machine.state;
        let (now, then) = match (action, before) {
            ("StartInstances", "stopped") => ("pending", "running"),
            ("StopInstances", "running") => ("stopping", "stopped"),
            ("TerminateInstances", "pending" | "running" | "stopping" | "stopped") => {
                ("shutting-down", "terminated")
            }
            // It is so already, or will be.
            ("StartInstances", "pending" | "running")
            | ("StopInstances", "stopping" | "stopped")
            | ("TerminateInstances", _) => (before, before),
            _ => {
                let message = format!("The instance '{id}' is not in a state for this");
                return no("IncorrectInstanceState", message);
            }
        };
        let mut started = None;
        if now != before {
            machine.state = now;
            machine.next = Some((then, Instant::now() + takes));
            machine.stale = (stale_for, before);
            if action == "StartInstances" {
                machine.starts += 1;
                machine.off = CancellationToken::new();
                let is_first = machine.starts == 1;
                let user_data = machine.user_data.clone();
                started = Some((id.clone(), user_data, is_first, machine.off.clone()));
            } else {
                machine.off.cancel();
            }
        }
        let state = |name: &str, state: &str| {
            let code = code_of(state);
            format!("<{name}><code>{code}</code><name>{state}</name></{name}>")
        };
        let text = format!(
            "<{action}Response xmlns=\"{NAMESPACE}\"><requestId>fake</requestId><instancesSet>\
             <item><instanceId>{id}</instanceId>{}{}</item></instancesSet></{action}Response>",
            state("currentState", now),
            state("previousState", before)
        );
        Ok((text, started))
    }
}

/// An answer of one page.
fn described(action: &str, set: &str, entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{action}Response xmlns=\"{NAMESPACE}\">\
         <requestId>fake</requestId><{set}>{entries}</{set}></{action}Response>"
    )
}

/// Whether the only filter is this one or one by a tag, and lets `ours` through.
fn is_only(
    filters: &[(&str, Vec<&String>)],
    name: &str,
    ours: &str,
    tags: &Parameters,
) -> Result<bool, No> {
    match filters {
        [(filter, values)] if filter.starts_with("tag:") => Ok(tags
            .get(&filter[4..])
            .is_some_and(|has| values.contains(&has))),
        [(filter, values)] if *filter == name => Ok(values.iter().any(|value| *value == ours)),
        _ => no("InvalidParameterValue", "The filter is invalid"),
    }
}

fn code_of(state: &str) -> u8 {
    match state {
        "pending" => 0,
        "running" => 16,
        "shutting-down" => 32,
        "terminated" => 48,
        "stopping" => 64,
        "stopped" => 80,
        _ => panic!("AWS has no state {state}"),
    }
}

fn tag_set(tags: &Parameters) -> String {
    let tags = tags.iter().map(|(key, value)| {
        let (key, value) = (escaped(key), escaped(value));
        format!("<item><key>{key}</key><value>{value}</value></item>")
    });
    match tags.len() {
        0 => String::new(),
        _ => format!("<tagSet>{}</tagSet>", tags.collect::<String>()),
    }
}

impl Image {
    fn shown(&self) -> String {
        let gib = self.gib;
        let disk = |device: &str, goes: bool| {
            format!(
                "<item><deviceName>{device}</deviceName><ebs><snapshotId>snap-1234567890abcdef0\
                 </snapshotId><volumeSize>{gib}</volumeSize><deleteOnTermination>{goes}\
                 </deleteOnTermination><volumeType>gp3</volumeType><encrypted>false</encrypted>\
                 </ebs></item>"
            )
        };
        let more = self.more.iter().map(|(device, goes)| disk(device, *goes));
        // Images of Ubuntu name these too. They cost nothing, and most types have none.
        let none = "<item><deviceName>/dev/sdb</deviceName><virtualName>ephemeral0</virtualName>\
                    </item>";
        format!(
            "<item><imageId>{IMAGE}</imageId><imageState>{}</imageState>\
             <imageOwnerId>{ACCOUNT}</imageOwnerId><isPublic>false</isPublic>\
             <architecture>{}</architecture><imageType>machine</imageType><name>fake</name>\
             <description>{}</description>\
             <rootDeviceType>ebs</rootDeviceType><rootDeviceName>/dev/sda1</rootDeviceName>\
             <blockDeviceMapping>{}{}{none}</blockDeviceMapping>{}</item>",
            self.state,
            self.architecture,
            escaped(self.description),
            disk("/dev/sda1", true),
            more.collect::<String>(),
            tag_set(&self.tags)
        )
    }
}

impl Machine {
    fn fits(&self, id: &str, filters: &[(&str, Vec<&String>)]) -> Result<bool, No> {
        for (name, values) in filters {
            let has = match *name {
                "instance-id" => Some(id),
                "client-token" => Some(self.token.as_str()),
                _ => match name.strip_prefix("tag:") {
                    Some(key) => self.tags.get(key).map(String::as_str),
                    None => return no("InvalidParameterValue", "The filter is invalid"),
                },
            };
            if !has.is_some_and(|has| values.iter().any(|value| *value == has)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// In a list, where it may look as it was before.
    fn shown(&mut self, id: &str) -> String {
        let state = match &mut self.stale {
            (0, _) => self.state,
            (left, state) => {
                *left -= 1;
                state
            }
        };
        format!("<item>{}</item>", self.reservation(id, state))
    }

    /// With the parts of AWS's own examples that have an `item`, an `ownerId` or a name that
    /// is also somewhere else.
    fn reservation(&self, id: &str, state: &str) -> String {
        let Machine {
            account,
            kind,
            token,
            card,
            card_goes,
            subnet,
            ..
        } = self;
        let reason = match state {
            "terminated" => self.reason.unwrap_or(state),
            _ => state,
        };
        let disks = self.disks.iter().map(|disk| {
            format!(
                "<item><deviceName>{}</deviceName><ebs><volumeId>{}</volumeId>\
                 <status>attached</status><deleteOnTermination>{}</deleteOnTermination></ebs>\
                 </item>",
                disk.device, disk.volume, disk.goes
            )
        });
        // There are none yet when it is made.
        let disks: String = match state {
            "pending" if self.starts == 1 => String::new(),
            _ => disks.collect(),
        };
        let groups = format!(
            "<groupSet><item><groupId>{GROUP}</groupId><groupName>fake</groupName></item></groupSet>"
        );
        format!(
            "<reservationId>r-{}</reservationId><ownerId>{account}</ownerId><groupSet/>\
             <instancesSet><item><instanceId>{id}</instanceId><imageId>{IMAGE}</imageId>\
             <instanceState><code>{}</code><name>{state}</name></instanceState><reason/>\
             <instanceType>{kind}</instanceType><launchTime>2026-01-07T12:19:54.000Z</launchTime>\
             <subnetId>{subnet}</subnetId><vpcId>{VPC}</vpcId>{groups}\
             <stateReason><code>{reason}</code><message>{reason}</message></stateReason>\
             <blockDeviceMapping>{disks}</blockDeviceMapping><clientToken>{}</clientToken>{}\
             <networkInterfaceSet><item><networkInterfaceId>{card}</networkInterfaceId>\
             <ownerId>amazon</ownerId>{groups}<attachment><deviceIndex>0</deviceIndex>\
             <deleteOnTermination>{card_goes}</deleteOnTermination></attachment></item>\
             </networkInterfaceSet></item></instancesSet>",
            &id[2..],
            code_of(state),
            escaped(token),
            tag_set(&self.tags),
        )
    }
}

/// Whether a policy allows this, by the rules of AWS as far as [`POLICY`] uses them: a
/// value in a list is enough, all conditions have to hold, and one does not hold for what is
/// not there.
fn allows(policy: &Value, action: &str, resource: &str, context: &Parameters) -> bool {
    let list = |value: &Value| -> Vec<String> {
        match value {
            Value::String(one) => vec![one.clone()],
            _ => serde_json::from_value(value.clone()).unwrap(),
        }
    };
    let known = BTreeSet::from(["Sid", "Effect", "Action", "Resource", "Condition"]);
    let statements = policy["Statement"].as_array().unwrap();
    statements.iter().any(|one| {
        let one = one.as_object().unwrap();
        assert!(one.keys().all(|key| known.contains(&**key)), "{one:?}");
        assert_eq!(one["Effect"], "Allow");
        let any = |value: &Value, wanted: &str| list(value).iter().any(|one| fits(one, wanted));
        any(&one["Action"], action)
            && any(&one["Resource"], resource)
            && one.get("Condition").is_none_or(|conditions| {
                let conditions = conditions.as_object().unwrap().iter();
                let mut each = conditions.flat_map(|(operator, keys)| {
                    let keys = keys.as_object().unwrap().iter();
                    keys.map(move |(key, wanted)| (operator, key, wanted))
                });
                each.all(|(operator, key, wanted)| {
                    let Some(has) = context.get(key) else {
                        return false;
                    };
                    let number = |text: &str| text.parse::<u64>().unwrap();
                    list(wanted).iter().any(|wanted| match &**operator {
                        "StringEquals" | "Bool" => has == wanted,
                        "NumericEquals" => number(has) == number(wanted),
                        "NumericLessThanEquals" => number(has) <= number(wanted),
                        _ => panic!("{operator} is not known here"),
                    })
                })
            })
    })
}
