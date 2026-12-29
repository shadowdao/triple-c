//! The rules of the EC2 that the other tests use. If it did not keep to them, those tests
//! would show nothing.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use triple_c_web::aws::ec2::{
    Ec2Error, InstanceId, InstanceState, SoFar, UserData, INSTALLATION_TAG, SERVICE_TAG,
};
use triple_c_web::systems::SystemId;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::aws::Aws;
use common::ec2::{
    FakeEc2, How, Parameters, Started, ACCOUNT, INSTALLATION, LONG, OTHER_ACCOUNT, OTHER_SUBNET,
    POLICY, SUBNET,
};

const SYSTEM: SystemId = SystemId(Uuid::from_u128(2));

fn data() -> UserData {
    UserData::new(Zeroizing::new("fake".into())).unwrap()
}

/// The request of the service, which is good.
async fn good(fake: &FakeEc2, job: u128) -> Parameters {
    let launch = fake.launch(Uuid::from_u128(job), SYSTEM);
    let before = fake.calls().len();
    fake.fail(before + 1, How::LoseRequest);
    assert!(fake
        .client()
        .run(&launch, &data(), SoFar::NothingMade)
        .await
        .is_err());
    fake.calls()[before].parameters.clone()
}

fn with(asked: &Parameters, name: &str, value: Option<&str>) -> Parameters {
    let mut asked = asked.clone();
    match value {
        Some(value) => drop(asked.insert(name.into(), value.into())),
        None => drop(asked.remove(name).expect(name)),
    }
    asked
}

fn code(fake: &FakeEc2, asked: &Parameters) -> &'static str {
    match fake.ask(ACCOUNT, asked) {
        Ok(_) => "",
        Err(no) => no.code,
    }
}

fn call(action: &str, more: &[(&str, &str)]) -> Parameters {
    let all = [("Action", action), ("Version", "2016-11-15")];
    let all = all.iter().chain(more);
    all.map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn id_in(text: &str) -> InstanceId {
    let (_, rest) = text.split_once("<instanceId>").unwrap();
    InstanceId::parse(rest.split_once('<').unwrap().0).unwrap()
}

#[tokio::test]
async fn the_same_token_and_request_give_the_same_instance() {
    let fake = FakeEc2::start().await;
    let asked = good(&fake, 1).await;
    assert!(fake.states().is_empty(), "a lost request does nothing");
    let first = id_in(&fake.ask(ACCOUNT, &asked).unwrap());
    let second = id_in(&fake.ask(ACCOUNT, &asked).unwrap());
    assert_eq!(first, second);
    assert_eq!(fake.states().len(), 1);

    for (name, value) in [("UserData", "b3RoZXI="), ("InstanceType", "t3.large")] {
        let other = with(&asked, name, Some(value));
        assert_eq!(code(&fake, &other), "IdempotentParameterMismatch", "{name}");
    }
    // Another token makes another one, also with all else the same.
    let other = with(&asked, "ClientToken", Some("another"));
    assert_ne!(id_in(&fake.ask(ACCOUNT, &other).unwrap()), first);
    assert_eq!(fake.states().len(), 2);
    // And so does the same one in another zone.
    let other = with(&asked, "NetworkInterface.1.SubnetId", Some(OTHER_SUBNET));
    let second = id_in(&fake.ask(ACCOUNT, &other).unwrap());
    assert_ne!(second, first);
    assert_eq!(id_in(&fake.ask(ACCOUNT, &other).unwrap()), second);
    assert_eq!(id_in(&fake.ask(ACCOUNT, &asked).unwrap()), first);
    assert_eq!(fake.states().len(), 3);
}

#[tokio::test]
async fn a_token_of_a_terminated_instance_makes_no_other() {
    let fake = FakeEc2::start().await;
    let asked = good(&fake, 1).await;
    let id = id_in(&fake.ask(ACCOUNT, &asked).unwrap());
    let end = call("TerminateInstances", &[("InstanceId.1", id.as_str())]);
    fake.ask(ACCOUNT, &end).unwrap();
    assert_eq!(code(&fake, &asked), "IdempotentInstanceTerminated");
    fake.lose_tags(&id);
    assert_eq!(code(&fake, &asked), "IdempotentInstanceTerminated");
    fake.vanish(&id);
    assert_eq!(code(&fake, &asked), "IdempotentInstanceTerminated");
    assert!(fake.states().is_empty());
}

#[tokio::test]
async fn only_disks_and_cards_that_are_to_go_do() {
    let fake = FakeEc2::start().await;
    let goes = "Ebs.DeleteOnTermination";
    for (name, disks, cards) in [
        (None, 0, 0),
        // The first goes also if nothing is said, any other stays.
        (Some(format!("BlockDeviceMapping.1.{goes}")), 0, 0),
        (Some(format!("BlockDeviceMapping.2.{goes}")), 1, 0),
        (Some("NetworkInterface.1.DeleteOnTermination".into()), 0, 1),
    ] {
        let mut asked = good(&fake, 1).await;
        asked.insert("ClientToken".into(), Uuid::new_v4().to_string());
        if let Some(name) = &name {
            asked = with(&asked, name, None);
        }
        let (disks_before, cards_before) = (fake.costs().1.len(), fake.cards().len());
        let id = id_in(&fake.ask(ACCOUNT, &asked).unwrap());
        assert_eq!(fake.costs().1.len(), disks_before + 2);
        let id = [("InstanceId.1", id.as_str())];
        fake.settle();
        fake.ask(ACCOUNT, &call("TerminateInstances", &id)).unwrap();
        assert!(fake.costs().0.is_empty());
        assert_eq!(fake.costs().1.len(), disks_before + disks, "{name:?}");
        assert_eq!(fake.cards().len(), cards_before + cards, "{name:?}");
    }

    // A disk of the image that the request does not name comes with every instance. The
    // policy refuses it, since nothing encrypts it.
    let asked = good(&fake, 2).await;
    fake.add_image_disk("/dev/sdg", false);
    assert_eq!(code(&fake, &asked), "UnauthorizedOperation");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminated_instance_loses_its_tags_and_then_disappears() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    let launch = fake.launch(Uuid::from_u128(1), SYSTEM);
    let made = ec2.run(&launch, &data(), SoFar::NothingMade).await.unwrap();
    let proof = ec2.prove(&fake.expected(&made.id, SYSTEM)).await.unwrap();
    ec2.terminate(&proof).await.unwrap();
    let found = ec2.instance(&made.id).await.unwrap().unwrap();
    assert_eq!(found.state, InstanceState::Terminated);
    assert_eq!(found.tags.len(), 4);
    assert!(found.disks.is_empty());
    fake.lose_tags(&made.id);
    let found = ec2.instance(&made.id).await.unwrap().unwrap();
    assert!(found.tags.is_empty());
    // Then the policy does not let it be terminated again.
    let end = call("TerminateInstances", &[("InstanceId.1", made.id.as_str())]);
    assert_eq!(code(&fake, &end), "UnauthorizedOperation");
    fake.vanish(&made.id);
    assert_eq!(ec2.instance(&made.id).await, Ok(None));
    assert_eq!(code(&fake, &end), "InvalidInstanceID.NotFound");
}

/// Everything that the policy says of `RunInstances`.
#[tokio::test]
async fn what_the_policy_does_not_allow_is_refused() {
    let fake = FakeEc2::start().await;
    let asked = good(&fake, 1).await;
    let disk = |n: u8, name: &str| format!("BlockDeviceMapping.{n}.Ebs.{name}");
    let tag = |n: u8, m: u8| format!("TagSpecification.{n}.Tag.{m}.Value");
    let (tokens, hops) = (
        "MetadataOptions.HttpTokens",
        "MetadataOptions.HttpPutResponseHopLimit",
    );
    let mut wrong = vec![
        (tag(1, 1), Some("image")),
        (tag(1, 2), Some("another")),
        (tag(1, 1), None),
        (tag(1, 2), None),
        (tag(2, 1), None),
        (tag(2, 1), Some("image")),
        (tag(2, 2), None),
        (tag(3, 1), None),
        (tag(3, 1), Some("image")),
        (tag(3, 2), None),
        ("Placement.Tenancy".into(), Some("dedicated")),
        ("Placement.Tenancy".into(), Some("host")),
        ("TagSpecification.1.ResourceType".into(), None),
        ("InstanceType".into(), Some("m7i.24xlarge")),
        (tokens.into(), Some("optional")),
        (tokens.into(), None),
        (hops.into(), Some("2")),
        (hops.into(), None),
        (
            "NetworkInterface.1.SubnetId".into(),
            Some("subnet-1a2b3c4d"),
        ),
        (
            "NetworkInterface.1.SecurityGroupId.1".into(),
            Some("sg-1a2b3c4d"),
        ),
        ("KeyName".into(), Some("a-key")),
        ("IamInstanceProfile.Name".into(), Some("admin")),
    ];
    for n in [1, 2] {
        wrong.extend([
            (disk(n, "Encrypted"), Some("false")),
            (disk(n, "Encrypted"), None),
            (disk(n, "VolumeType"), Some("io2")),
            (disk(n, "VolumeType"), None),
            (disk(n, "VolumeSize"), Some("201")),
            (disk(n, "VolumeSize"), None),
            (disk(n, "Iops"), Some("3001")),
            (disk(n, "Throughput"), Some("126")),
        ]);
    }
    for (name, value) in wrong {
        let asked = with(&asked, &name, value);
        assert_eq!(
            code(&fake, &asked),
            "UnauthorizedOperation",
            "{name} {value:?}"
        );
        // It is said also if it is only tried out.
        let asked = with(&asked, "DryRun", Some("true"));
        assert_eq!(
            code(&fake, &asked),
            "UnauthorizedOperation",
            "{name} {value:?}"
        );
    }
    let tried = with(&asked, "DryRun", Some("true"));
    assert_eq!(code(&fake, &tried), "DryRunOperation");
    fake.set_image_tags(&[]);
    assert_eq!(code(&fake, &asked), "UnauthorizedOperation");
    fake.set_image_tags(&[("triple-c", "image")]);
    fake.set_installation(Uuid::from_u128(9));
    assert_eq!(code(&fake, &asked), "UnauthorizedOperation");
    fake.set_installation(INSTALLATION);
    assert!(fake.states().is_empty());
    for (n, size) in [(1, "200"), (2, "200")] {
        let asked = with(&asked, &disk(n, "VolumeSize"), Some(size));
        let asked = with(&asked, "ClientToken", Some(&format!("job{n}")));
        assert_eq!(code(&fake, &asked), "");
    }
}

/// The policy asks for these also where AWS would take the same by itself.
#[tokio::test]
async fn a_launch_says_everything_that_the_policy_asks_for() {
    let fake = FakeEc2::start().await;
    let asked = good(&fake, 1).await;
    let mut needed = vec![
        ("InstanceType".to_owned(), "m7i-flex.large"),
        ("Placement.Tenancy".into(), "default"),
        ("MetadataOptions.HttpTokens".into(), "required"),
        ("MetadataOptions.HttpPutResponseHopLimit".into(), "1"),
    ];
    for n in [1, 2] {
        needed.extend(
            [
                ("VolumeType", "gp3"),
                ("VolumeSize", "20"),
                ("Encrypted", "true"),
                ("Iops", "3000"),
                ("Throughput", "125"),
            ]
            .map(|(name, value)| (format!("BlockDeviceMapping.{n}.Ebs.{name}"), value)),
        );
    }
    let ours = INSTALLATION.to_string();
    for n in 1..=3 {
        for (m, value) in [(1, "system"), (2, &*ours)] {
            needed.push((format!("TagSpecification.{n}.Tag.{m}.Value"), value));
        }
    }
    for (name, value) in &needed {
        let said = asked.get(name).map(String::as_str);
        assert_eq!(said, Some(*value), "{name}");
        let refused = code(&fake, &with(&asked, name, None));
        assert!(
            ["UnauthorizedOperation", "MissingParameter"].contains(&refused),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(code(&fake, &asked), "");
}

/// People give their key `web/aws/policy.json`. If the fake judged by another one, a launch
/// that AWS refuses would pass all tests.
#[test]
fn the_policy_is_the_one_that_people_give_their_key() {
    let aws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../aws");
    if !aws.exists() {
        // Not with a macro, whose words are not shown for a test that passes.
        let said = "SKIPPED: there is no web/aws, so nothing was compared with its policy.json\n";
        std::io::stderr().write_all(said.as_bytes()).unwrap();
        return;
    }
    let given = std::fs::read_to_string(aws.join("policy.json"));
    let given = given.expect("web/aws is there, but its policy.json cannot be read");
    assert_eq!(
        given, POLICY,
        "copy web/aws/policy.json to web/server/tests/fixtures/ec2-policy.json"
    );
}

#[tokio::test]
async fn only_what_has_the_tag_of_the_installation_is_changed() {
    let fake = FakeEc2::start().await;
    let ours = INSTALLATION.to_string();
    for (account, tags, says) in [
        (ACCOUNT, vec![], "UnauthorizedOperation"),
        (
            ACCOUNT,
            vec![(INSTALLATION_TAG, "another")],
            "UnauthorizedOperation",
        ),
        (
            OTHER_ACCOUNT,
            vec![(INSTALLATION_TAG, &*ours)],
            "InvalidInstanceID.NotFound",
        ),
        (
            ACCOUNT,
            vec![(INSTALLATION_TAG, &*ours)],
            "UnauthorizedOperation",
        ),
        (
            ACCOUNT,
            vec![(SERVICE_TAG, "image"), (INSTALLATION_TAG, &*ours)],
            "UnauthorizedOperation",
        ),
        // By the policy this is enough. The service looks at more.
        (
            ACCOUNT,
            vec![(SERVICE_TAG, "system"), (INSTALLATION_TAG, &*ours)],
            "",
        ),
    ] {
        let id = fake.add(account, &tags);
        for action in ["StopInstances", "StartInstances", "TerminateInstances"] {
            let call = call(action, &[("InstanceId.1", id.as_str())]);
            assert_eq!(code(&fake, &call), says, "{action} {tags:?}");
        }
        let is_there = fake.costs().0.contains(&id.to_string());
        assert_eq!(is_there, !says.is_empty());
    }
}

#[tokio::test]
async fn what_aws_would_not_understand_is_refused() {
    let fake = FakeEc2::start().await;
    let asked = good(&fake, 1).await;
    let too_long = "eHh4".repeat(16 * 1024 / 3 + 1);
    for (name, value, says) in [
        ("Userdata", Some("eA=="), "UnknownParameter"),
        (
            "BlockDeviceMapping.1.VolumeSize",
            Some("20"),
            "UnknownParameter",
        ),
        ("UserData", Some("not base64"), "InvalidUserData.Malformed"),
        ("UserData", Some(&*too_long), "InvalidParameterValue"),
        (
            "CreditSpecification.CpuCredits",
            Some("standard"),
            "InvalidParameterCombination",
        ),
        ("Version", None, "InvalidParameterValue"),
        ("ImageId", None, "MissingParameter"),
        ("ImageId", Some("ami-1a2b3c4d"), "InvalidAMIID.NotFound"),
        ("MaxCount", Some("2"), "InvalidParameterValue"),
        ("Action", Some("ModifyInstanceAttribute"), "InvalidAction"),
    ] {
        assert_eq!(code(&fake, &with(&asked, name, value)), says, "{name}");
    }
    for (more, says) in [
        (&[("MaxResults", "2")][..], "InvalidParameterValue"),
        (
            &[("MaxResults", "9"), ("InstanceId.1", "i-1a2b3c4d")],
            "InvalidParameterCombination",
        ),
        (
            &[("InstanceId.1", "i-1a2b3c4d")],
            "InvalidInstanceID.NotFound",
        ),
        (&[], ""),
    ] {
        let asked = call("DescribeInstances", more);
        assert_eq!(code(&fake, &asked), says, "{more:?}");
    }
    let id = fake.add(ACCOUNT, &[]);
    let odd = [
        ("Filter.1.Name", "colour"),
        ("Filter.1.Value.1", id.as_str()),
    ];
    let asked = call("DescribeInstances", &odd);
    assert_eq!(code(&fake, &asked), "InvalidParameterValue");
    let other = call(
        "DescribeSubnets",
        &[("Filter.1.Name", "subnet-id"), ("Filter.1.Value.1", SUBNET)],
    );
    assert!(fake.ask(ACCOUNT, &other).unwrap().contains(SUBNET));
    assert!(!fake.ask(OTHER_ACCOUNT, &other).unwrap().contains(SUBNET));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_instance_is_not_seen_and_a_changed_one_looks_as_before() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    fake.unseen_for(2);
    let launch = fake.launch(Uuid::from_u128(1), SYSTEM);
    let id = ec2
        .run(&launch, &data(), SoFar::NothingMade)
        .await
        .unwrap()
        .id;
    let stop = call("StopInstances", &[("InstanceId.1", id.as_str())]);
    assert_eq!(code(&fake, &stop), "InvalidInstanceID.NotFound");
    for _ in 0..2 {
        assert_eq!(ec2.instance(&id).await, Ok(None));
    }
    let state = async || ec2.instance(&id).await.unwrap().unwrap().state;
    assert_eq!(state().await, InstanceState::Running);
    fake.stale_for(2);
    assert_eq!(code(&fake, &stop), "");
    assert_eq!(state().await, InstanceState::Running);
    assert_eq!(state().await, InstanceState::Running);
    assert_eq!(state().await, InstanceState::Stopped);
}

#[tokio::test]
async fn an_instance_changes_only_from_the_states_that_allow_it() {
    let fake = FakeEc2::start().await;
    fake.changes_take(Duration::from_secs(3600));
    let asked = good(&fake, 1).await;
    let id = id_in(&fake.ask(ACCOUNT, &asked).unwrap());
    let to = |action| code(&fake, &call(action, &[("InstanceId.1", id.as_str())]));
    let is = |state| assert_eq!(fake.states()[id.as_str()], state);
    let odd = "IncorrectInstanceState";
    is("pending");
    assert_eq!((to("StartInstances"), to("StopInstances")), ("", odd));
    fake.settle();
    is("running");
    assert_eq!((to("StartInstances"), to("StopInstances")), ("", ""));
    is("stopping");
    assert_eq!((to("StartInstances"), to("StopInstances")), (odd, ""));
    fake.settle();
    is("stopped");
    assert_eq!((to("StopInstances"), to("StartInstances")), ("", ""));
    is("pending");
    assert_eq!(to("TerminateInstances"), "");
    is("shutting-down");
    let all = ["StartInstances", "StopInstances", "TerminateInstances"];
    assert_eq!(all.map(to), [odd, odd, ""]);
    fake.settle();
    is("terminated");
    assert_eq!(all.map(to), [odd, odd, ""]);
    is("terminated");
}

#[tokio::test(flavor = "multi_thread")]
async fn who_starts_finds_the_user_data_and_hears_of_the_end() {
    let fake = FakeEc2::start().await;
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel::<Started>();
    fake.on_start(move |started| {
        let tell = tell.clone();
        async move { tell.send(started).unwrap() }
    });
    let ec2 = fake.client();
    let launch = fake.launch(Uuid::from_u128(1), SYSTEM);
    let id = ec2
        .run(&launch, &data(), SoFar::NothingMade)
        .await
        .unwrap()
        .id;
    // The same request again starts nothing.
    ec2.run(&launch, &data(), SoFar::NothingMade).await.unwrap();
    let mut next = async || {
        tokio::time::timeout(LONG, told.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let first = next().await;
    assert_eq!((&*first.id, &*first.user_data), (id.as_str(), "fake"));
    assert!(first.is_first && !first.off.is_cancelled());
    let proof = ec2.prove(&fake.expected(&id, SYSTEM)).await.unwrap();
    ec2.stop(&proof).await.unwrap();
    assert!(first.off.is_cancelled());
    ec2.start(&proof).await.unwrap();
    let second = next().await;
    assert!(!second.is_first && !second.off.is_cancelled());
    ec2.terminate(&proof).await.unwrap();
    assert!(second.off.is_cancelled());
    assert!(told.try_recv().is_err());
}

/// What the service still has is not what AWS knows.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_token_has_to_be_the_one_of_its_credentials() {
    let (fake, aws) = (FakeEc2::start().await, Aws::start().await);
    for (n, is_good) in [(1, true), (2, false), (3, false)] {
        let ec2 = fake.client_with_role(&aws, ACCOUNT, LONG);
        assert_eq!(ec2.instances_of(INSTALLATION).await, Ok(Vec::new()));
        let id = fake.calls().last().unwrap().signed_by.clone();
        let (secret, token, _) = aws.known(&id).unwrap();
        let token = match n {
            1 => token,
            2 => Some("another".into()),
            _ => None,
        };
        aws.knows(&id, &secret, token.as_deref());
        let said = ec2.instances_of(INSTALLATION).await;
        let expected = match is_good {
            true => Ok(Vec::new()),
            false => Err(Ec2Error::Unauthorized),
        };
        assert_eq!(said, expected, "{token:?}");
    }

    // Nor does one belong to the key of a user.
    let ec2 = fake.client_with_role(&aws, ACCOUNT, LONG);
    assert_eq!(ec2.instances_of(INSTALLATION).await, Ok(Vec::new()));
    let id = fake.calls().last().unwrap().signed_by.clone();
    let (secret, ..) = aws.known(&id).unwrap();
    aws.unlearn(&id);
    fake.knows_key(&id, &secret, ACCOUNT);
    let said = ec2.instances_of(INSTALLATION).await;
    assert_eq!(said, Err(Ec2Error::Unauthorized));
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_may_be_shown_later_than_the_instance() {
    let fake = FakeEc2::start().await;
    let ec2 = fake.client();
    fake.unseen_for(1);
    fake.untagged_for(3);
    let launch = fake.launch(Uuid::from_u128(1), SYSTEM);
    let made = ec2.run(&launch, &data(), SoFar::NothingMade).await.unwrap();
    let look = async || ec2.instance(&made.id).await.unwrap();
    assert_eq!(look().await, None);
    assert!(look().await.unwrap().tags.is_empty());
    // Nor is it found by them, or can be changed.
    assert_eq!(ec2.instances_of(INSTALLATION).await, Ok(Vec::new()));
    let end = call("TerminateInstances", &[("InstanceId.1", made.id.as_str())]);
    assert_eq!(code(&fake, &end), "UnauthorizedOperation");
    assert!(look().await.unwrap().tags.is_empty());
    assert_eq!(look().await.unwrap().tags.len(), 4);
    assert_eq!(ec2.instances_of(INSTALLATION).await.unwrap().len(), 1);
    assert_eq!(code(&fake, &end), "");
}
