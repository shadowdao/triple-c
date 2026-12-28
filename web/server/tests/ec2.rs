//! Machines on EC2: what AWS is asked, what counts as proof that an instance is this
//! service's, and what is made of an answer. The EC2 of these tests is in this process, and
//! checks each signature; its own rules are tested in `fake_ec2.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Response;
use chrono::TimeDelta;
use serde_json::json;
use triple_c_web::aws::ec2::{
    DryRun, Ec2, Ec2Error, ImageId, Instance, InstanceId, InstanceState, Launch, NotMade, NotOurs,
    SoFar, SubnetId, Tagged, UserData, INSTALLATION_TAG, MOST_USER_DATA, PROOF_VALID, SERVICE_TAG,
    SYSTEM_TAG,
};
use triple_c_web::aws::AccessKey;
use triple_c_web::systems::SystemId;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::aws::{key, region, Aws, Metadata};
use common::ec2::{
    refusal, tags_of, FakeEc2, How, ACCOUNT, GROUP, IMAGE, INSTALLATION, LONG, OTHER_ACCOUNT,
    REGION, SUBNET,
};
use common::machine::until;

const JOB: Uuid = Uuid::from_u128(0x10b);
const SYSTEM: SystemId = SystemId(Uuid::from_u128(0xabcdef01_0000_4000_8000_000000000002));
/// How long a client waits that is to give up.
const SHORT: Duration = Duration::from_secs(2);

fn data() -> UserData {
    user_data("#cloud-config\ntoken: \"a+b/c=d&e\"\n")
}

fn user_data(text: &str) -> UserData {
    UserData::new(Zeroizing::new(text.into())).unwrap()
}

async fn run(fake: &FakeEc2, ec2: &Ec2) -> Instance {
    let launch = fake.launch(JOB, SYSTEM);
    send(ec2, &launch, &data()).await.unwrap()
}

/// Whatever is known of it. [`SoFar`] has a test of its own.
async fn send(ec2: &Ec2, launch: &Launch, data: &UserData) -> Result<Instance, Ec2Error> {
    let made = ec2.run(launch, data, SoFar::NothingMade).await;
    made.map_err(|no| no.error)
}

fn answer(status: u16, text: impl Into<Body>) -> Response<Body> {
    let answer = Response::builder().status(status);
    answer.body(text.into()).unwrap()
}

/// An answer of `DescribeInstances` with these reservations.
fn described(reservations: &str) -> String {
    format!(
        "<DescribeInstancesResponse xmlns=\"http://ec2.amazonaws.com/doc/2016-11-15/\">\
         <requestId>fake</requestId><reservationSet>{reservations}</reservationSet>\
         </DescribeInstancesResponse>"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_is_asked_for_with_all_that_it_needs_and_nothing_else() {
    let fake = FakeEc2::start().await;
    let made = run(&fake, &fake.client()).await;
    assert_eq!(made.account.as_str(), ACCOUNT);
    assert_eq!(made.state, InstanceState::Pending);
    assert_eq!(made.client_token, Some(JOB.to_string()));

    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    // Every parameter, so that neither a role nor a key pair can come in unseen.
    let mut expected = json!({
        "Action": "RunInstances",
        "Version": "2016-11-15",
        "MinCount": "1",
        "MaxCount": "1",
        "ClientToken": JOB.to_string(),
        "ImageId": IMAGE,
        "InstanceType": "m7i-flex.large",
        "InstanceInitiatedShutdownBehavior": "stop",
        "MetadataOptions.HttpTokens": "required",
        "MetadataOptions.HttpPutResponseHopLimit": "1",
        "MetadataOptions.HttpEndpoint": "enabled",
        "MetadataOptions.InstanceMetadataTags": "disabled",
        "Placement.Tenancy": "default",
        "CapacityReservationSpecification.CapacityReservationPreference": "none",
        "NetworkInterface.1.DeviceIndex": "0",
        "NetworkInterface.1.SubnetId": SUBNET,
        "NetworkInterface.1.SecurityGroupId.1": GROUP,
        "NetworkInterface.1.AssociatePublicIpAddress": "true",
        "NetworkInterface.1.DeleteOnTermination": "true",
        "BlockDeviceMapping.1.DeviceName": "/dev/sda1",
        "BlockDeviceMapping.2.DeviceName": "/dev/sdf",
        "UserData": "I2Nsb3VkLWNvbmZpZwp0b2tlbjogImErYi9jPWQmZSIK",
    });
    for n in 1..=2 {
        for (name, value) in [
            ("VolumeSize", "20"),
            ("VolumeType", "gp3"),
            ("Iops", "3000"),
            ("Throughput", "125"),
            ("Encrypted", "true"),
            ("DeleteOnTermination", "true"),
        ] {
            expected[format!("BlockDeviceMapping.{n}.Ebs.{name}")] = value.into();
        }
    }
    for (n, kind) in ["instance", "volume", "network-interface"]
        .iter()
        .enumerate()
    {
        let of = format!("TagSpecification.{}", n + 1);
        expected[format!("{of}.ResourceType")] = (*kind).into();
        for (m, (key, value)) in [
            ("triple-c", "system".to_owned()),
            ("triple-c-installation", INSTALLATION.to_string()),
            ("triple-c-system", SYSTEM.0.to_string()),
            ("Name", "tc-abcdef01".to_owned()),
        ]
        .into_iter()
        .enumerate()
        {
            expected[format!("{of}.Tag.{}.Key", m + 1)] = key.into();
            expected[format!("{of}.Tag.{}.Value", m + 1)] = value.into();
        }
    }
    assert_eq!(json!(calls[0].parameters), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_type_with_credits_does_not_cost_extra() {
    let fake = FakeEc2::start().await;
    let mut launch = fake.launch(JOB, SYSTEM);
    launch.instance_type = "t3.medium".to_owned().try_into().unwrap();
    send(&fake.client(), &launch, &data()).await.unwrap();
    let asked = &fake.calls()[0].parameters;
    assert_eq!(asked["CreditSpecification.CpuCredits"], "standard");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_noted_gives_the_same_request_to_the_letter() {
    let fake = FakeEc2::start().await;
    let launch = fake.launch(JOB, SYSTEM);
    let first = send(&fake.client(), &launch, &data()).await.unwrap();
    // As after a restart of the service.
    let noted = serde_json::to_string(&launch).unwrap();
    let launch: Launch = serde_json::from_str(&noted).unwrap();
    let data = user_data(data().expose());
    let second = send(&fake.client(), &launch, &data).await.unwrap();
    assert_eq!(first.id, second.id);
    let calls = fake.calls();
    assert_eq!(calls[0].body, calls[1].body);
    assert_eq!(fake.states().len(), 1);

    // Whoever changes the form or the order of it changes what jobs have begun already.
    let begins = "Action=RunInstances&Version=2016-11-15&MinCount=1&MaxCount=1\
                  &ImageId=ami-1234567890abcdef0&InstanceType=m7i-flex.large\
                  &InstanceInitiatedShutdownBehavior=stop&MetadataOptions.HttpTokens=required&";
    assert!(calls[0].body.starts_with(begins), "{}", calls[0].body);
    let ends = "&TagSpecification.3.Tag.4.Key=Name&TagSpecification.3.Tag.4.Value=tc-abcdef01\
                &ClientToken=00000000-0000-0000-0000-00000000010b\
                &UserData=I2Nsb3VkLWNvbmZpZwp0b2tlbjogImErYi9jPWQmZSIK";
    assert!(calls[0].body.ends_with(ends), "{}", calls[0].body);
}

#[test]
fn a_note_that_was_tampered_with_or_is_of_another_kind_is_not_read() {
    let launch = json!({
        "job": JOB, "installation": INSTALLATION, "system": SYSTEM.0, "image": IMAGE,
        "root_device": "/dev/sda1", "instance_type": "t3.large", "subnet": SUBNET,
        "group": GROUP, "system_gib": 20, "data_gib": 20,
    });
    let is_read = |launch: serde_json::Value| serde_json::from_value::<Launch>(launch).is_ok();
    assert!(is_read(launch.clone()));
    for (name, odd) in [
        ("image", json!("ami-*")),
        ("root_device", json!("/dev/sdf")),
        ("subnet", json!(GROUP)),
        ("data_gib", json!(-1)),
        ("role", json!("admin")),
    ] {
        let mut launch = launch.clone();
        launch[name] = odd;
        assert!(!is_read(launch), "{name}");
    }
}

#[test]
fn user_data_is_as_long_as_aws_takes_it_and_not_in_debug() {
    let of = |length: usize| UserData::new(Zeroizing::new("x".repeat(length)));
    assert!(of(MOST_USER_DATA).is_some());
    assert!(of(MOST_USER_DATA + 1).is_none());
    assert_eq!(format!("{:?}", data()), "UserData(<redacted>)");
}

/// The rule on which it rests that nobody pays for a machine that nobody knows.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_that_changes_something_is_sent_twice() {
    let each = [
        (How::LoseAnswer, Ec2Error::Unreachable),
        (How::LoseRequest, Ec2Error::Unreachable),
        (How::Away(Duration::from_secs(1)), Ec2Error::Unreachable),
        (How::Held, Ec2Error::TimedOut),
        (How::Garble, Ec2Error::Broken),
        (How::Refuse("InternalError"), Ec2Error::Fault),
        (How::Refuse("RequestLimitExceeded"), Ec2Error::Throttled),
    ];
    // Each with an EC2 of its own, at the same time.
    let each = each.map(|(how, says)| async move {
        let fake = FakeEc2::start().await;
        let made = run(&fake, &fake.client()).await;
        let limit = if matches!(how, How::Held) {
            SHORT
        } else {
            LONG
        };
        let (ec2, patient) = (fake.client_with(&key(), limit), fake.client());
        for action in [
            "RunInstances",
            "StopInstances",
            "StartInstances",
            "TerminateInstances",
        ] {
            fake.recover();
            fake.settle();
            let expected = fake.expected(&made.id, SYSTEM);
            let proof = patient.prove(&expected).await.unwrap();
            let before = fake.calls().len();
            fake.fail(before + 1, how);
            let error = match action {
                "RunInstances" => {
                    let launch = fake.launch(Uuid::new_v4(), SYSTEM);
                    send(&ec2, &launch, &data()).await.unwrap_err().into()
                }
                "StopInstances" => ec2.stop(&proof).await.unwrap_err(),
                "StartInstances" => ec2.start(&proof).await.unwrap_err(),
                _ => ec2.terminate(&proof).await.unwrap_err(),
            };
            assert_eq!(error, NotOurs::Ec2(says.clone()), "{action} {how:?}");
            // Longer than it is away, so that a second one would be counted.
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let calls = fake.calls().split_off(before);
            let calls: Vec<_> = calls.iter().map(|call| &*call.action).collect();
            assert_eq!(calls, [action], "{how:?}");
        }
    });
    futures_util::future::join_all(each).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_lost_answer_the_same_request_finds_the_instance() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    fake.unseen_for(3);
    let mut so_far = SoFar::NothingMade;
    for (call, how) in [
        (1, How::LoseRequest),
        (2, How::LoseAnswer),
        (3, How::Refuse("Unavailable")),
        (4, How::LoseAnswer),
    ] {
        fake.fail(call, how);
        let no = ec2.run(&launch, &data(), so_far).await.unwrap_err();
        assert_eq!(no.so_far, SoFar::MaybeMade, "{how:?}");
        so_far = no.so_far;
    }
    let made = ec2.run(&launch, &data(), so_far).await.unwrap();
    assert_eq!(fake.costs().0, [made.id.to_string()]);
    // It is not seen by its token at first, and then it is.
    for _ in 0..3 {
        assert_eq!(ec2.instances_of_job(JOB).await, Ok(Vec::new()));
    }
    let found = ec2.instances_of_job(JOB).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, made.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_was_used_already_is_told_from_a_refusal() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    let made = run(&fake, &ec2).await;
    let other = send(&ec2, &launch, &user_data("another token")).await;
    assert_eq!(other, Err(Ec2Error::OtherRequest));
    let proof = ec2.prove(&fake.expected(&made.id, SYSTEM)).await.unwrap();
    ec2.terminate(&proof).await.unwrap();
    let again = send(&ec2, &launch, &data()).await;
    assert_eq!(again, Err(Ec2Error::EndedSince));
    assert_eq!(fake.states().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_that_is_certain_says_so() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    for (code, error) in [
        ("InsufficientInstanceCapacity", Ec2Error::NoCapacity),
        ("VcpuLimitExceeded", Ec2Error::Quota),
        ("UnauthorizedOperation", Ec2Error::Denied),
        ("AuthFailure", Ec2Error::Unauthorized),
        ("Unsupported", Ec2Error::Refused("Unsupported".into())),
    ] {
        fake.fail(fake.calls().len() + 1, How::Refuse(code));
        let said = ec2.run(&launch, &data(), SoFar::NothingMade).await;
        let so_far = SoFar::NothingMade;
        assert_eq!(said, Err(NotMade { error, so_far }), "{code}");
        assert!(fake.states().is_empty());
    }
    let refused = Ec2Error::Refused("Unsupported".into());
    assert_eq!(refused.to_string(), "AWS refused this with Unsupported");
}

/// Whoever forgets the first one because of the second pays for a machine that nobody knows.
#[tokio::test(flavor = "multi_thread")]
async fn a_certain_refusal_says_nothing_of_the_sendings_before() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    let mut so_far = SoFar::NothingMade;
    for (how, error, then) in [
        (
            How::Refuse("AuthFailure"),
            Ec2Error::Unauthorized,
            SoFar::NothingMade,
        ),
        (How::LoseAnswer, Ec2Error::Unreachable, SoFar::MaybeMade),
        (
            How::Refuse("AuthFailure"),
            Ec2Error::Unauthorized,
            SoFar::MaybeMade,
        ),
        (
            How::Refuse("VcpuLimitExceeded"),
            Ec2Error::Quota,
            SoFar::MaybeMade,
        ),
    ] {
        fake.fail(fake.calls().len() + 1, how);
        let no = ec2.run(&launch, &data(), so_far).await.unwrap_err();
        assert_eq!((&no.error, no.so_far), (&error, then), "{how:?}");
        // As a job notes it.
        let noted = serde_json::to_string(&no.so_far).unwrap();
        so_far = serde_json::from_str(&noted).unwrap();
    }
    assert_eq!(fake.costs().0.len(), 1);
}

/// AWS takes some launches and ends them at once, for example if there may be no more disks.
#[tokio::test(flavor = "multi_thread")]
async fn an_instance_that_ends_at_once_says_why() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    fake.end_at_once(Some("Client.VolumeLimitExceeded"));
    fake.changes_take(Duration::from_secs(3600));
    let starts = Arc::new(AtomicUsize::new(0));
    let counted = starts.clone();
    fake.on_start(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        async {}
    });
    let made = run(&fake, &ec2).await;
    assert_eq!(made.state, InstanceState::Pending);
    let expected = fake.expected(&made.id, SYSTEM);
    let proof = ec2.prove(&expected).await.unwrap();
    assert_eq!(proof.instance().state, InstanceState::Pending);
    fake.settle();
    let proof = ec2.prove(&expected).await.unwrap();
    assert_eq!(proof.instance().state, InstanceState::Terminated);
    let reason = proof.instance().reason.as_deref();
    assert_eq!(reason, Some("Client.VolumeLimitExceeded"));
    assert_eq!(fake.costs(), Default::default());
    assert!(fake.cards().is_empty());
    assert_eq!(starts.load(Ordering::SeqCst), 0, "nothing runs on it");
    // The job is used up by that.
    let again = ec2.run(&launch, &data(), SoFar::NothingMade).await;
    let (error, so_far) = (Ec2Error::EndedSince, SoFar::MaybeMade);
    assert_eq!(again, Err(NotMade { error, so_far }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_and_a_clock_that_are_wrong_are_told_apart() {
    let fake = FakeEc2::start().await;
    for wrong in [
        "AKIAFAKEFAKE1234:marker+another/fake/one=",
        "AKIAFAKEFAKE9999:marker+not/a/real/secret=",
    ] {
        let ec2 = fake.client_with(&AccessKey::parse(wrong).unwrap(), LONG);
        let said = ec2.instances_of(INSTALLATION).await;
        assert_eq!(said, Err(Ec2Error::Unauthorized), "{wrong}");
    }
    for minutes in [-20, 20] {
        fake.set_ahead(TimeDelta::minutes(minutes));
        let said = fake.client().instances_of(INSTALLATION).await;
        assert_eq!(said, Err(Ec2Error::Clock), "{minutes}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_is_stopped_started_and_ended_with_a_proof() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    fake.changes_take(Duration::from_secs(3600));
    let made = run(&fake, &ec2).await;
    fake.settle();
    let expected = fake.expected(&made.id, SYSTEM);
    let prove = async || ec2.prove(&expected).await.unwrap();

    let proof = prove().await;
    assert_eq!(proof.expected(), &expected);
    assert_eq!(proof.instance().state, InstanceState::Running);
    assert!(proof.instance().launched.is_some());
    let disks = &proof.instance().disks;
    let names: Vec<_> = disks.iter().map(|disk| &*disk.device).collect();
    assert_eq!(names, ["/dev/sda1", "/dev/sdf"]);
    assert!(disks.iter().all(|disk| disk.goes_with_it));

    assert_eq!(ec2.stop(&proof).await, Ok(InstanceState::Stopping));
    assert_eq!(prove().await.instance().state, InstanceState::Stopping);
    fake.settle();
    let proof = prove().await;
    assert_eq!(proof.instance().state, InstanceState::Stopped);
    assert_eq!(ec2.start(&proof).await, Ok(InstanceState::Pending));
    fake.settle();
    let proof = prove().await;
    assert_eq!(ec2.terminate(&proof).await, Ok(InstanceState::ShuttingDown));
    // Once more does no harm, and says the same.
    assert_eq!(ec2.terminate(&proof).await, Ok(InstanceState::ShuttingDown));
    fake.settle();
    let state = prove().await.instance().state;
    assert_eq!(state, InstanceState::Terminated);
    assert!(state.is_ended());
    assert_eq!(fake.costs(), Default::default());
    for call in fake.changes().iter().skip(1) {
        let names: Vec<_> = call.parameters.keys().map(String::as_str).collect();
        assert_eq!(names, ["Action", "InstanceId.1", "Version"]);
        assert_eq!(call.parameters["InstanceId.1"], made.id.as_str());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_proof_is_made_for_what_is_not_ours() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let ours = tags_of(INSTALLATION, SYSTEM);
    let with = |key: &str, value: Option<&str>| {
        let mut tags = ours.clone();
        match value {
            Some(value) => tags.iter_mut().find(|(name, _)| *name == key).unwrap().1 = value.into(),
            None => tags.retain(|(name, _)| *name != key),
        }
        tags
    };
    let other = Uuid::from_u128(9).to_string();
    let database = vec![("Name", "database".to_owned())];
    for (tags, says) in [
        (
            with(SERVICE_TAG, Some("image")),
            "it does not carry this service's tags",
        ),
        (
            with(INSTALLATION_TAG, Some(&other)),
            "its tags name another installation",
        ),
        (
            with(SYSTEM_TAG, Some(&other)),
            "its tags name another system",
        ),
    ] {
        let tags: Vec<_> = tags.iter().map(|(key, value)| (*key, &**value)).collect();
        let id = fake.add(ACCOUNT, &tags);
        let refused = ec2.prove(&fake.expected(&id, SYSTEM)).await.unwrap_err();
        assert_eq!(refused, NotOurs::Foreign(says), "{tags:?}");
    }
    // Where nothing speaks against it, it is to be looked at again, and is no proof either.
    // Whatever else it carries may only have come first.
    for tags in [
        Vec::new(),
        database,
        with(SERVICE_TAG, None),
        with(INSTALLATION_TAG, None),
        with(SYSTEM_TAG, None),
    ] {
        let tags: Vec<_> = tags.iter().map(|(key, value)| (*key, &**value)).collect();
        let id = fake.add(ACCOUNT, &tags);
        let refused = ec2.prove(&fake.expected(&id, SYSTEM)).await.unwrap_err();
        let untagged = NotOurs::Untagged(InstanceState::Running);
        assert_eq!(refused, untagged, "{tags:?}");
    }

    let tags: Vec<_> = ours.iter().map(|(key, value)| (*key, &**value)).collect();
    let id = fake.add(ACCOUNT, &tags);
    let mut expected = fake.expected(&id, SYSTEM);
    assert!(ec2.prove(&expected).await.is_ok());
    // The tags alone are not enough: somebody has moved the service to another account.
    expected.account = OTHER_ACCOUNT.to_owned().try_into().unwrap();
    let refused = ec2.prove(&expected).await.unwrap_err();
    assert_eq!(refused, NotOurs::Foreign("it is in another account"));
    assert!(fake.changes().is_empty());
}

/// Or a new machine would be left running, and an ended one never be done with.
#[tokio::test(flavor = "multi_thread")]
async fn an_instance_without_its_tags_is_not_said_to_be_somebody_elses() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    fake.untagged_for(2);
    fake.changes_take(Duration::from_secs(3600));
    let made = run(&fake, &ec2).await;
    let expected = fake.expected(&made.id, SYSTEM);
    for _ in 0..2 {
        let refused = ec2.prove(&expected).await.unwrap_err();
        assert_eq!(refused, NotOurs::Untagged(InstanceState::Pending));
    }
    let proof = ec2.prove(&expected).await.unwrap();
    ec2.terminate(&proof).await.unwrap();
    fake.settle();
    fake.lose_tags(&made.id);
    let refused = ec2.prove(&expected).await.unwrap_err();
    assert_eq!(refused, NotOurs::Untagged(InstanceState::Terminated));
}

/// Or a wrong key would make every system look deleted.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_shown_is_not_said_to_be_gone() {
    let fake = FakeEc2::start().await;
    fake.unseen_for(1);
    let made = run(&fake, &fake.client()).await;
    let expected = fake.expected(&made.id, SYSTEM);
    let ec2 = fake.client();
    assert_eq!(ec2.prove(&expected).await.unwrap_err(), NotOurs::Unseen);
    assert!(ec2.prove(&expected).await.is_ok());

    let other = fake.client_with(&fake.key_in(OTHER_ACCOUNT), LONG);
    assert_eq!(other.prove(&expected).await.unwrap_err(), NotOurs::Unseen);
    // By this it is seen that the key is one of another account.
    let subnet = SubnetId::parse(SUBNET).unwrap();
    assert_eq!(other.subnet(&subnet).await, Ok(None));
    let subnet = ec2.subnet(&subnet).await.unwrap().unwrap();
    assert_eq!(subnet.account.as_str(), ACCOUNT);
}

#[tokio::test]
async fn a_proof_is_good_for_a_short_time() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let made = run(&fake, &ec2).await;
    let expected = fake.expected(&made.id, SYSTEM);
    let proof = ec2.prove(&expected).await.unwrap();
    let before = fake.calls().len();
    tokio::time::pause();
    tokio::time::advance(PROOF_VALID + Duration::from_millis(1)).await;
    tokio::time::resume();
    assert_eq!(ec2.start(&proof).await, Err(NotOurs::TooOld));
    assert_eq!(ec2.stop(&proof).await, Err(NotOurs::TooOld));
    assert_eq!(ec2.terminate(&proof).await, Err(NotOurs::TooOld));
    assert_eq!(fake.calls().len(), before);

    // It counts from before the question: the answer may be older than it seems, and then is
    // no proof from the start.
    fake.fail(before + 1, How::Held);
    let held = {
        let (ec2, expected) = (fake.client_with(&key(), LONG * 3), expected.clone());
        tokio::spawn(async move { ec2.prove(&expected).await })
    };
    until(|| fake.calls().len() > before).await;
    tokio::time::pause();
    tokio::time::advance(PROOF_VALID + Duration::from_millis(1)).await;
    tokio::time::resume();
    fake.recover();
    assert_eq!(held.await.unwrap().unwrap_err(), NotOurs::TooOld);
    assert!(fake.changes().len() == 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_is_good_only_where_it_was_made() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let made = run(&fake, &ec2).await;
    let proof = ec2.prove(&fake.expected(&made.id, SYSTEM)).await.unwrap();
    let other_key = fake.client_with(&fake.key_in(OTHER_ACCOUNT), LONG);
    let other_region = fake.client_in(&region("eu-central-1"), &key(), LONG);
    for other in [other_key, other_region] {
        let refused = other.terminate(&proof).await;
        let elsewhere = NotOurs::Foreign("it was looked at on another platform");
        assert_eq!(refused, Err(elsewhere));
    }
    assert_eq!(fake.changes().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_only_believed_of_the_instance_that_was_meant() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let made = run(&fake, &ec2).await;
    let proof = ec2.prove(&fake.expected(&made.id, SYSTEM)).await.unwrap();
    let item = |id: &str| {
        format!(
            "<item><instanceId>{id}</instanceId><currentState><code>32</code>\
             <name>shutting-down</name></currentState></item>"
        )
    };
    let (ours, other) = (item(made.id.as_str()), item("i-1a2b3c4d"));
    for (items, is_good) in [
        (ours.clone(), true),
        (other.clone(), false),
        (format!("{ours}{other}"), false),
        (String::new(), false),
    ] {
        let text = format!(
            "<TerminateInstancesResponse><instancesSet>{items}</instancesSet>\
             </TerminateInstancesResponse>"
        );
        fake.answer(move |_| answer(200, text.clone()));
        let said = ec2.terminate(&proof).await;
        let expected = match is_good {
            true => Ok(InstanceState::ShuttingDown),
            false => Err(NotOurs::Ec2(Ec2Error::Broken)),
        };
        assert_eq!(said, expected, "{items}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn all_pages_are_read_also_empty_ones() {
    let fake = FakeEc2::start().await;
    let ours = tags_of(INSTALLATION, SYSTEM);
    let ours: Vec<_> = ours.iter().map(|(key, value)| (*key, &**value)).collect();
    let mut ids: Vec<InstanceId> = (0..7).map(|_| fake.add(ACCOUNT, &ours)).collect();
    fake.add(ACCOUNT, &[(INSTALLATION_TAG, "another")]);
    fake.add(ACCOUNT, &[]);
    fake.set_pages(3, 2);
    let ec2 = fake.client();
    let found = ec2.instances_of(INSTALLATION).await.unwrap();
    let mut found: Vec<_> = found.into_iter().map(|one| one.id).collect();
    ids.sort();
    found.sort();
    assert_eq!(found, ids);
    let calls = fake.calls();
    assert_eq!(calls.len(), 5);
    assert!(calls
        .iter()
        .all(|call| call.parameters["MaxResults"] == "200"));
    // Also when one is asked for: on the first page there is none.
    assert!(ec2.instance(&ids[6]).await.unwrap().is_some());

    // One that cannot be read does not end the list, nor do pages without an end.
    fake.fail(fake.calls().len() + 2, How::Refuse("Unavailable"));
    assert_eq!(ec2.instances_of(INSTALLATION).await, Err(Ec2Error::Fault));
    fake.set_pages(3, 1000);
    let before = fake.calls().len();
    assert_eq!(ec2.instances_of(INSTALLATION).await, Err(Ec2Error::Broken));
    assert_eq!(fake.calls().len(), before + 50);
}

/// `<item>` is at four depths, and names such as `ownerId` are in several places.
#[tokio::test(flavor = "multi_thread")]
async fn tags_are_never_those_of_another_instance() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let (first, second, third) = ("i-1a2b3c4d", "i-2a2b3c4d", "i-3a2b3c4d");
    let marks = tags_of(INSTALLATION, SYSTEM);
    let marks = marks
        .iter()
        .map(|(key, value)| format!("<item><key>{key}</key><value>{value}</value></item>"));
    let marks: String = marks.collect();
    let one = |id: &str, more: &str| {
        format!(
            "<item><instanceId>{id}</instanceId><instanceState><code>16</code>\
             <name>running</name></instanceState><instanceType>t3.large</instanceType>{more}</item>"
        )
    };
    let tag =
        |key: &str, value: &str| format!("<item><key>{key}</key><value>{value}</value></item>");
    let installation = tag(INSTALLATION_TAG, &INSTALLATION.to_string());
    // The first has all tags. The second has one, but a card that has them all, and so has the
    // reservation of the third.
    let text = described(&format!(
        "<item><ownerId>{ACCOUNT}</ownerId><instancesSet>{}{}</instancesSet></item>\
         <item><ownerId>{OTHER_ACCOUNT}</ownerId><instancesSet>{}</instancesSet>\
         <tagSet>{marks}</tagSet></item>",
        one(first, &format!("<tagSet>{marks}</tagSet>")),
        one(
            second,
            &format!(
                "<networkInterfaceSet><item><ownerId>{OTHER_ACCOUNT}</ownerId>\
                 <tagSet>{marks}</tagSet></item></networkInterfaceSet>\
                 <tagSet>{installation}</tagSet>"
            )
        ),
        one(
            third,
            &format!("<tagSet>{installation}{}</tagSet>", tag("Name", "x"))
        ),
    ));
    fake.answer(move |_| answer(200, text.clone()));
    let found = ec2.instances_of(INSTALLATION).await.unwrap();
    let ids: Vec<_> = found.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(ids, [first, second, third]);
    assert_eq!(found[0].tags.len(), 3);
    assert_eq!(found[0].account.as_str(), ACCOUNT);
    assert_eq!(found[1].tags.len(), 1);
    assert_eq!(found[1].account.as_str(), ACCOUNT);
    assert_eq!(found[2].tags.len(), 2);
    assert_eq!(found[2].account.as_str(), OTHER_ACCOUNT);

    // One that was not asked for is no proof, whatever it carries.
    let expected = fake.expected(&InstanceId::parse(second).unwrap(), SYSTEM);
    let refused = ec2.prove(&expected).await.unwrap_err();
    assert_eq!(refused, NotOurs::Ec2(Ec2Error::Broken));
    let text = described(&format!(
        "<item><ownerId>{ACCOUNT}</ownerId><instancesSet>{}</instancesSet></item>",
        one(first, &format!("<tagSet>{marks}</tagSet>"))
    ));
    fake.answer(move |_| answer(200, text.clone()));
    assert!(ec2.prove(&expected).await.is_err());
    let expected = fake.expected(&InstanceId::parse(first).unwrap(), SYSTEM);
    assert!(ec2.prove(&expected).await.is_ok());
    // Nor is it shown for the one that was.
    let other = InstanceId::parse(second).unwrap();
    assert_eq!(ec2.instance(&other).await, Err(Ec2Error::Broken));
    // Nor is one of several believed, wherever it stands.
    for ids in [[first, second], [second, first]] {
        let both = ids.map(|id| one(id, &format!("<tagSet>{marks}</tagSet>")));
        let text = described(&format!(
            "<item><ownerId>{ACCOUNT}</ownerId><instancesSet>{}</instancesSet></item>",
            both.concat()
        ));
        fake.answer(move |_| answer(200, text.clone()));
        let refused = ec2.prove(&expected).await.unwrap_err();
        assert_eq!(refused, NotOurs::Ec2(Ec2Error::Broken), "{ids:?}");
    }
}

/// Or this service would save the ID of a machine that is not its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_has_nothing_that_was_not_asked_for() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let one = |job: &str, installation: &str| {
        format!(
            "<item><ownerId>{ACCOUNT}</ownerId><instancesSet><item>\
             <instanceId>i-1a2b3c4d</instanceId><instanceState><name>running</name>\
             </instanceState><instanceType>t3.large</instanceType>\
             <clientToken>{job}</clientToken><tagSet><item><key>{INSTALLATION_TAG}</key>\
             <value>{installation}</value></item></tagSet></item></instancesSet></item>"
        )
    };
    let (job, installation) = (JOB.to_string(), INSTALLATION.to_string());
    let ours = one(&job, &installation);
    let no_tags = ours.replace(INSTALLATION_TAG, "Name");
    for (items, is_of_job, is_of_installation) in [
        (ours.clone(), true, true),
        (one("another", &installation), false, true),
        (one("", &installation), false, true),
        (one(&job, "another"), true, false),
        (no_tags, true, false),
        (format!("{ours}{}", one("another", "another")), false, false),
        (format!("{}{ours}", one("another", "another")), false, false),
    ] {
        let text = described(&items);
        fake.answer(move |_| answer(200, text.clone()));
        for (said, is_good) in [
            (ec2.instances_of_job(JOB).await, is_of_job),
            (ec2.instances_of(INSTALLATION).await, is_of_installation),
        ] {
            assert_eq!(said.is_ok(), is_good, "{items}");
            assert!(is_good || said == Err(Ec2Error::Broken));
        }
    }
}

/// An empty list means that an instance is not there. Whatever is no list must not.
#[tokio::test(flavor = "multi_thread")]
async fn an_odd_answer_is_never_an_empty_list() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let whole = |items: &str| {
        described(&format!(
            "<item><ownerId>{ACCOUNT}</ownerId><instancesSet>{items}</instancesSet></item>"
        ))
    };
    let state = "<instanceState><name>running</name></instanceState>";
    let good = format!(
        "<item><instanceId>i-1a2b3c4d</instanceId>{state}<instanceType>t3.large</instanceType>\
         <tagSet><item><key>{INSTALLATION_TAG}</key><value>{INSTALLATION}</value></item></tagSet>\
         </item>"
    );
    let cut = whole(&good);
    let cut = cut[..cut.len() / 2].to_owned();
    let huge = whole(&format!("{good}<!--{}-->", "x".repeat(4 * 1024 * 1024)));
    let many = whole(&"<item/>".repeat(300_000));
    let tag = "<item><key>a</key><value>b</value></item>";
    for text in [
        String::new(),
        "<html><body>Welcome</body></html>".into(),
        "{}".into(),
        "<DescribeInstancesResponse/>".into(),
        described("").replace("DescribeInstances", "DescribeSubnets"),
        described("").replace("reservationSet", "reservationset"),
        described("</reservationSet><reservationSet>"),
        described("<reservation/>"),
        described("<item/>"),
        described(&format!("<item><ownerId>{ACCOUNT}</ownerId></item>")),
        described("<item><ownerId>1</ownerId><instancesSet/></item>"),
        whole("<item/>"),
        whole(&good.replace("i-1a2b3c4d", "")),
        whole(&good.replace("i-1a2b3c4d", "i-1a2b3c4d&lt;")),
        whole(&good.replace(state, "")),
        whole(&good.replace("</tagSet>", &format!("{tag}{tag}</tagSet>"))),
        format!("<!DOCTYPE a [<!ENTITY b \"c\">]>{}", described("")),
        described("&a;"),
        cut,
        huge,
        many,
    ] {
        let shown: String = text.chars().take(300).collect();
        fake.answer(move |_| answer(200, text.clone()));
        let said = ec2.instances_of(INSTALLATION).await;
        assert_eq!(said, Err(Ec2Error::Broken), "{shown}");
    }
    let unread = vec![0xff, 0xfe, 0x00];
    fake.answer(move |_| answer(200, unread.clone()));
    assert!(ec2.instances_of(INSTALLATION).await.is_err());
    // Nor is another status, whatever comes with it.
    for status in [204, 206, 302, 404, 502] {
        fake.answer(move |_| answer(status, described("")));
        let said = ec2.instances_of(INSTALLATION).await;
        assert_eq!(said, Err(Ec2Error::Broken), "{status}");
    }
    // The connection ends in the middle of an answer.
    fake.answer(|_| {
        let parts = [
            Ok(described("").split_off(1)),
            Err(std::io::Error::other("cut")),
        ];
        Response::new(Body::from_stream(futures_util::stream::iter(parts)))
    });
    let said = ec2.instances_of(INSTALLATION).await;
    assert_eq!(said, Err(Ec2Error::Unreachable));

    let text = whole(&good);
    fake.answer(move |_| answer(200, text.clone()));
    assert_eq!(ec2.instances_of(INSTALLATION).await.unwrap().len(), 1);
    fake.answer(|_| answer(200, described("")));
    assert_eq!(ec2.instances_of(INSTALLATION).await, Ok(Vec::new()));
}

/// What stands between here and AWS may say no by itself, after the request came through.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_that_is_not_of_aws_is_not_certain() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    for (status, text) in [
        (403, "<html>blocked</html>".to_owned()),
        (400, String::new()),
        (408, "Request Timeout".into()),
        (403, refusal("", "no code")),
        (403, refusal("no code <b>", "")),
        (403, refusal(&"x".repeat(101), "")),
        (200, refusal("UnauthorizedOperation", "")),
        (307, refusal("UnauthorizedOperation", "")),
    ] {
        let shown = format!("{status} {text}");
        fake.answer(move |_| {
            let mut answer = answer(status, text.clone());
            let to = format!("https://ec2.{REGION}.amazonaws.com/again");
            answer.headers_mut().insert("location", to.parse().unwrap());
            answer
        });
        let before = fake.calls().len();
        let said = ec2.run(&launch, &data(), SoFar::NothingMade).await;
        let (error, so_far) = (Ec2Error::Broken, SoFar::MaybeMade);
        assert_eq!(said, Err(NotMade { error, so_far }), "{shown}");
        // It does not go where it is sent either.
        assert_eq!(fake.calls().len(), before + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_to_a_launch_has_the_one_instance_that_it_made() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    let one = |token: &str| {
        format!(
            "<item><instanceId>i-1a2b3c4d</instanceId><instanceState><name>pending</name>\
             </instanceState><instanceType>t3.large</instanceType>{token}</item>"
        )
    };
    let ours = format!("<clientToken>{JOB}</clientToken>");
    for (items, is_good) in [
        (one(&ours), true),
        // As in an example of AWS's documentation.
        (one("<clientToken/>"), true),
        (one("<clientToken>another</clientToken>"), false),
        (one(&ours).repeat(2), false),
        (String::new(), false),
    ] {
        let text = format!(
            "<RunInstancesResponse><ownerId>{ACCOUNT}</ownerId><groupSet/><instancesSet>{items}\
             </instancesSet></RunInstancesResponse>"
        );
        fake.answer(move |_| answer(200, text.clone()));
        let made = send(&ec2, &launch, &data()).await;
        assert_eq!(made.is_ok(), is_good, "{items}");
        assert!(is_good || made == Err(Ec2Error::Broken));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_shows_whether_the_policy_is_as_it_should_be() {
    let fake = FakeEc2::start().await;
    let (ec2, launch) = (fake.client(), fake.launch(JOB, SYSTEM));
    let with = async |tagged| ec2.dry_run(&launch, tagged).await;
    assert_eq!(with(Tagged::Yes).await, Ok(DryRun::Allowed));
    assert_eq!(with(Tagged::No).await, Ok(DryRun::Denied));
    for (call, is_tagged) in fake.calls().iter().zip([true, false]) {
        assert_eq!(call.parameters["DryRun"], "true");
        let tags = call.parameters.keys();
        let tags = tags.filter(|name| name.starts_with("TagSpecification"));
        assert_eq!(tags.count() > 0, is_tagged);
        // Nothing that would be used up or is secret.
        assert!(!call.parameters.contains_key("ClientToken"));
        assert!(!call.parameters.contains_key("UserData"));
    }

    // Some pages of AWS's documentation have the codes like this.
    for (code, says) in [
        ("Client.DryRunOperation", DryRun::Allowed),
        ("Client.UnauthorizedOperation", DryRun::Denied),
    ] {
        fake.answer(move |_| answer(412, refusal(code, "")));
        assert_eq!(with(Tagged::Yes).await, Ok(says), "{code}");
    }
    fake.recover();

    fake.set_policy(json!({ "Version": "2012-10-17", "Statement": [
        { "Effect": "Allow", "Action": "ec2:*", "Resource": "*" },
    ] }));
    assert_eq!(with(Tagged::No).await, Ok(DryRun::Allowed));
    fake.set_policy(json!({ "Version": "2012-10-17", "Statement": [] }));
    assert_eq!(with(Tagged::Yes).await, Ok(DryRun::Denied));
    assert!(fake.states().is_empty());

    // Anything else says nothing about the policy, a good answer least of all.
    fake.fail(
        fake.calls().len() + 1,
        How::Refuse("InvalidSubnetID.NotFound"),
    );
    let refused = Ec2Error::Refused("InvalidSubnetID.NotFound".into());
    assert_eq!(with(Tagged::Yes).await, Err(refused));
    fake.answer(|_| answer(200, "<RunInstancesResponse/>"));
    assert_eq!(with(Tagged::Yes).await, Err(Ec2Error::Broken));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_image_the_subnet_and_the_group_are_described() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let launch = fake.launch(JOB, SYSTEM);
    let image = ec2.image(&launch.image).await.unwrap().unwrap();
    assert_eq!(image.account.as_str(), ACCOUNT);
    assert!(image.is_available);
    assert_eq!(image.architecture, "x86_64");
    assert_eq!(image.root_device, "/dev/sda1");
    assert_eq!(image.tags["triple-c"], "image");
    // What is only a name for a disk of the machine itself is none.
    let names = |disks: &[triple_c_web::aws::ec2::ImageDisk]| {
        let disks = disks.iter();
        disks
            .map(|disk| (disk.device.clone(), disk.gib))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&image.disks), [("/dev/sda1".to_owned(), Some(20))]);
    fake.add_image_disk("/dev/sdg", false);
    let image = ec2.image(&launch.image).await.unwrap().unwrap();
    assert_eq!(image.disks.len(), 2);

    let subnet = ec2.subnet(&launch.subnet).await.unwrap().unwrap();
    assert_eq!((subnet.is_available, subnet.free_addresses), (true, 251));
    assert_eq!(subnet.zone, "us-west-2a");
    let group = ec2.security_group(&launch.group).await.unwrap().unwrap();
    assert_eq!((group.lets_in, &group.vpc), (false, &subnet.vpc));
    fake.let_in(true);
    let group = ec2.security_group(&launch.group).await.unwrap().unwrap();
    assert!(group.lets_in);

    let unknown = ImageId::parse("ami-1a2b3c4d").unwrap();
    assert_eq!(ec2.image(&unknown).await, Ok(None));
    let unknown = SubnetId::parse("subnet-1a2b3c4d").unwrap();
    assert_eq!(ec2.subnet(&unknown).await, Ok(None));
    let unknown = "sg-1a2b3c4d".to_owned().try_into().unwrap();
    assert_eq!(ec2.security_group(&unknown).await, Ok(None));
    // That there is no rule has to be said.
    fake.answer(|_| {
        let text = format!(
            "<DescribeSecurityGroupsResponse><securityGroupInfo><item><ownerId>{ACCOUNT}</ownerId>\
             <groupId>{GROUP}</groupId><vpcId>vpc-1a2b3c4d</vpcId></item></securityGroupInfo>\
             </DescribeSecurityGroupsResponse>"
        );
        answer(200, text)
    });
    let said = ec2.security_group(&launch.group).await;
    assert_eq!(said, Err(Ec2Error::Broken));
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_waited_for_longer_than_the_limit() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client_with(&key(), SHORT);
    fake.fail(1, How::Held);
    let asked = tokio::time::timeout(LONG, ec2.instances_of(INSTALLATION));
    assert_eq!(asked.await.unwrap(), Err(Ec2Error::TimedOut));
    fake.recover();
    fake.fail(2, How::Late(Duration::from_millis(100)));
    assert_eq!(ec2.instances_of(INSTALLATION).await, Ok(Vec::new()));

    // Nor for all pages together: these would take six seconds.
    let ours = [(INSTALLATION_TAG, &*INSTALLATION.to_string())];
    let id = fake.add(ACCOUNT, &ours);
    fake.set_pages(3, 9);
    fake.fail_each("DescribeInstances", How::Late(Duration::from_millis(600)));
    assert_eq!(
        ec2.instances_of(INSTALLATION).await,
        Err(Ec2Error::TimedOut)
    );
    assert_eq!(ec2.instance(&id).await, Err(Ec2Error::TimedOut));
}

/// What the service is itself at AWS ends after some hours, also between two tries.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_is_the_same_request_after_the_credentials_were_renewed() {
    let (fake, aws) = (FakeEc2::start().await, Aws::start().await);
    // So short that there are others for each call.
    aws.set_metadata(Metadata::Good, TimeDelta::minutes(4));
    let ec2 = fake.client_with_role(&aws, ACCOUNT, LONG);
    let launch = fake.launch(JOB, SYSTEM);
    fake.fail(1, How::LoseAnswer);
    let lost = send(&ec2, &launch, &data()).await;
    assert_eq!(lost, Err(Ec2Error::Unreachable));
    let made = send(&ec2, &launch, &data()).await.unwrap();
    let calls = fake.calls();
    let signed_by: Vec<_> = calls.iter().map(|call| &*call.signed_by).collect();
    assert_eq!(signed_by, ["ASIAFAKEOWN1", "ASIAFAKEOWN2"]);
    assert_eq!(calls[0].body, calls[1].body);
    assert_eq!(fake.costs().0, [made.id.to_string()]);
    // Nor does it matter if a key takes over from the role.
    let again = run(&fake, &fake.client()).await;
    assert_eq!(again.id, made.id);
    assert_eq!(fake.calls()[2].body, calls[0].body);

    // A proof holds over a renewal, and the account is proven as with a key.
    let expected = fake.expected(&made.id, SYSTEM);
    let proof = ec2.prove(&expected).await.unwrap();
    assert_eq!(ec2.stop(&proof).await, Ok(InstanceState::Stopping));
    let mut other = expected.clone();
    other.account = OTHER_ACCOUNT.to_owned().try_into().unwrap();
    let refused = ec2.prove(&other).await.unwrap_err();
    assert_eq!(refused, NotOurs::Foreign("it is in another account"));
    // But not for somebody else.
    let refused = fake.client().terminate(&proof).await;
    let elsewhere = NotOurs::Foreign("it was looked at on another platform");
    assert_eq!(refused, Err(elsewhere));
    let role_of_others = fake.client_with_role(&aws, OTHER_ACCOUNT, LONG);
    let refused = role_of_others.prove(&expected).await.unwrap_err();
    assert_eq!(refused, NotOurs::Unseen);
}

#[tokio::test(flavor = "multi_thread")]
async fn credentials_are_kept_until_aws_does_not_take_them() {
    let (fake, aws) = (FakeEc2::start().await, Aws::start().await);
    let ec2 = fake.client_with_role(&aws, ACCOUNT, LONG);
    let ask = async || ec2.instances_of(INSTALLATION).await;
    let last = || fake.calls().last().unwrap().signed_by.clone();
    for _ in 0..2 {
        assert_eq!(ask().await, Ok(Vec::new()));
        assert_eq!(last(), "ASIAFAKEOWN1");
    }
    // It is not sent again by itself, but the next call has others.
    aws.expire("ASIAFAKEOWN1");
    assert_eq!(ask().await, Err(Ec2Error::Clock));
    assert_eq!(ask().await, Ok(Vec::new()));
    assert_eq!(last(), "ASIAFAKEOWN2");
    aws.unlearn("ASIAFAKEOWN2");
    assert_eq!(ask().await, Err(Ec2Error::Unauthorized));
    assert_eq!(ask().await, Ok(Vec::new()));
    assert_eq!(fake.calls().len(), 6);
    // What is only not allowed is no reason for others.
    fake.fail(7, How::Refuse("UnauthorizedOperation"));
    assert_eq!(ask().await, Err(Ec2Error::Denied));
    assert_eq!(ask().await, Ok(Vec::new()));
    assert_eq!(last(), "ASIAFAKEOWN3");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_role_nothing_is_sent() {
    let (fake, aws) = (FakeEc2::start().await, Aws::start().await);
    let launch = fake.launch(JOB, SYSTEM);
    // Nobody says who it is, at once or in the time for the whole call.
    for (metadata, limit) in [
        (Metadata::NotFound, LONG),
        (Metadata::Never, Duration::from_millis(100)),
    ] {
        aws.set_metadata(metadata, TimeDelta::hours(6));
        let ec2 = fake.client_with_role(&aws, ACCOUNT, limit);
        let asked = Instant::now();
        let said = ec2.run(&launch, &data(), SoFar::NothingMade).await;
        let (error, so_far) = (Ec2Error::NoIdentity, SoFar::NothingMade);
        assert_eq!(said, Err(NotMade { error, so_far }), "{metadata:?}");
        // The question for the credentials would take two seconds.
        assert!(asked.elapsed() < Duration::from_millis(1900));
        assert_eq!(
            ec2.instances_of(INSTALLATION).await,
            Err(Ec2Error::NoIdentity)
        );
    }
    assert!(fake.calls().is_empty());
}
