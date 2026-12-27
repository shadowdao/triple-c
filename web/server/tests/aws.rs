//! Temporary credentials of AWS: how they are asked for, what they may do, and what is made of
//! a refusal. The AWS of these tests is in this process, and checks each signature.

use std::time::Duration;

use chrono::{TimeDelta, Utc};
use triple_c_web::aws::{
    session_policy, AccessKey, EcsPath, For, Model, Partition, Refusal, Region, RoleArn, Sts, Way,
    MAX_MODEL, MOST_CALLS, MOST_POLICY,
};

mod common;

use common::aws::{
    allows, key, region, whose, Answer, Aws, Metadata, ECS_PATH, GIVEN_SECRET, GIVEN_TOKEN, ID,
};
use common::machine::until;

const NAME: &str = "00000000000000000000000000000001";
const ROLE: &str = "arn:aws:iam::123456789012:role/fake";
/// Long enough for a slow machine.
const LONG: Duration = Duration::from_secs(20);
const POLICY: &str = r#"{"Version":"2012-10-17","Statement":[]}"#;
const INVOKE: [&str; 2] = [
    "bedrock:InvokeModel",
    "bedrock:InvokeModelWithResponseStream",
];

fn role() -> RoleArn {
    RoleArn::parse(ROLE, Partition::Aws).unwrap()
}

fn models(at: &str, names: &[&str]) -> Vec<Model> {
    let at = region(at);
    let each = names.iter();
    each.map(|name| Model::parse(name, &at).unwrap()).collect()
}

fn policy(at: &str, names: &[&str]) -> serde_json::Value {
    serde_json::from_str(&session_policy(&region(at), &models(at, names))).unwrap()
}

async fn refused(sts: &Sts, way: Way<'_>) -> Refusal {
    let answer = sts
        .issue(&region("eu-central-1"), way, POLICY, whose(1, 1))
        .await;
    answer.expect_err("it should be refused")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_alone_asks_for_a_federation_token() {
    let aws = Aws::start().await;
    let (sts, key, role) = (aws.sts(LONG), key(), role());
    for (way, action, at) in [
        (Way::Key(&key), "GetFederationToken", "eu-central-1"),
        (Way::KeyAndRole(&key, &role), "AssumeRole", "us-gov-west-1"),
        (Way::OwnAndRole(&role), "AssumeRole", "us-east-1"),
    ] {
        let given = sts
            .issue(&region(at), way, POLICY, whose(1, 1))
            .await
            .unwrap();
        assert!(given.id.starts_with("ASIAFAKE"));
        assert!(given.secret.starts_with(GIVEN_SECRET));
        assert!(given.token.starts_with(GIVEN_TOKEN) && given.token.ends_with("//+=="));
        let lasts = given.ends - Utc::now();
        assert!(lasts <= TimeDelta::hours(1) && lasts > TimeDelta::minutes(55));

        let calls = aws.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].host, format!("sts.{at}.amazonaws.com"));
        let is_own = matches!(way, Way::OwnAndRole(_));
        let by = if is_own { "ASIAFAKEOWN1" } else { ID };
        assert_eq!(calls[0].signed_by, by);
        calls[0].is("Action", action);
        calls[0].is("Version", "2011-06-15");
        calls[0].is("DurationSeconds", "3600");
        calls[0].is("Policy", POLICY);
        let (named, more) = match action {
            "AssumeRole" => ("RoleSessionName", 6),
            _ => ("Name", 5),
        };
        calls[0].is(named, NAME);
        assert_eq!(calls[0].parameters.len(), more, "{:?}", calls[0]);
        if action == "AssumeRole" {
            calls[0].is("RoleArn", ROLE);
        }
    }
}

/// Also what a policy may hold comes through as it is.
#[tokio::test(flavor = "multi_thread")]
async fn every_call_has_a_policy() {
    let aws = Aws::start().await;
    let (sts, key, role) = (aws.sts(LONG), key(), role());
    let at = region("eu-central-1");
    let policy = session_policy(&at, &models("eu-central-1", &["eu.anthropic.m"]));
    let ways = [
        Way::Key(&key),
        Way::KeyAndRole(&key, &role),
        Way::OwnAndRole(&role),
    ];
    for way in ways {
        sts.issue(&at, way, &policy, whose(1, 1)).await.unwrap();
        aws.calls()[0].is("Policy", &policy);
    }
}

#[test]
fn the_policy_allows_only_what_was_chosen() {
    let profile = |account: &str, id: &str| format!("arn:aws:bedrock:eu-central-1:{account}:{id}");
    let ours = "123456789012";
    let itself = |at: &str, name: &str| format!("arn:aws:bedrock:{at}::foundation-model/{name}");
    let application = profile(ours, "application-inference-profile/a1b2");

    // Each of the forms, the one that a request comes through, and one more.
    for (chosen, through, second) in [
        (
            "eu.anthropic.m".to_owned(),
            profile(ours, "inference-profile/eu.anthropic.m"),
            None,
        ),
        (
            "global.anthropic.m[1m]".into(),
            profile(ours, "inference-profile/global.anthropic.m"),
            Some("anthropic.small"),
        ),
        (
            application.clone(),
            application.clone(),
            Some("eu.anthropic.small"),
        ),
        (
            profile(ours, "inference-profile/eu.anthropic.m"),
            profile(ours, "inference-profile/eu.anthropic.m"),
            Some("eu.anthropic.m"),
        ),
    ] {
        let mut names = vec![chosen.as_str()];
        names.extend(second);
        let policy = policy("eu-central-1", &names);
        // Not only by a `*`, which AWS may read in another way than this test.
        let without_region = "\"arn:aws:bedrock:::foundation-model/*\"";
        assert!(policy.to_string().contains(without_region), "{policy}");
        for action in INVOKE {
            assert!(allows(&policy, action, &through, None), "{policy}");
            // Of a global profile the region is empty.
            for at in ["eu-central-1", "eu-west-3", ""] {
                let model = itself(at, "anthropic.m");
                assert!(allows(&policy, action, &model, Some(&through)), "{policy}");
                assert!(!allows(&policy, action, &model, None), "{policy}");
                let other = profile(ours, "inference-profile/us.anthropic.m");
                assert!(!allows(&policy, action, &model, Some(&other)), "{policy}");
            }
            for other in [
                profile(ours, "inference-profile/eu.anthropic.m2"),
                profile(ours, "inference-profile/eu.anthropic"),
                profile(ours, "application-inference-profile/a1b3"),
                profile("210987654321", "application-inference-profile/a1b2"),
                through.replace("eu-central-1", "eu-west-1"),
                itself("eu-central-1", "anthropic.other"),
            ] {
                assert!(!allows(&policy, action, &other, None), "{other} {policy}");
            }
            if second == Some("anthropic.small") {
                let small = itself("eu-central-1", "anthropic.small");
                assert!(allows(&policy, action, &small, None));
            }
        }
        assert!(allows(
            &policy,
            "bedrock:GetInferenceProfile",
            &through,
            None
        ));
        for (action, resource) in [
            ("bedrock:ListInferenceProfiles", "*"),
            (
                "bedrock:CountTokens",
                &itself("eu-central-1", "anthropic.m"),
            ),
        ] {
            assert!(allows(&policy, action, resource, None), "{action}");
        }
        for elsewhere in [&itself("us-east-1", "anthropic.m"), &through] {
            assert!(!allows(&policy, "bedrock:CountTokens", elsewhere, None));
        }
        for action in [
            "bedrock:CreateInferenceProfile",
            "bedrock:DeleteInferenceProfile",
            "bedrock:GetFoundationModel",
            "bedrock:InvokeAgent",
            "aws-marketplace:Subscribe",
            "s3:GetObject",
            "sts:AssumeRole",
            "iam:GetUser",
        ] {
            assert!(
                !allows(&policy, action, &through, Some(&through)),
                "{action}"
            );
            assert!(!allows(&policy, action, "*", None), "{action}");
        }
    }
    // The model itself is only in its region.
    let policy = policy("us-gov-west-1", &["anthropic.m[1m]"]);
    let model = |at: &str| format!("arn:aws-us-gov:bedrock:{at}::foundation-model/anthropic.m");
    assert!(allows(&policy, INVOKE[0], &model("us-gov-west-1"), None));
    assert!(!allows(&policy, INVOKE[0], &model("us-gov-east-1"), None));
    assert!(!policy.to_string().contains("[1m]"));
    assert!(!policy.to_string().contains("Condition"));
}

/// The page writes the rights that somebody copies to AWS, for the same cases: see
/// `the_page_and_the_service_give_the_same_rights` in e2e/page/tests.mjs. Nobody would have what
/// is added in one place only.
#[test]
fn the_rights_are_those_that_the_page_writes() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("bedrock-rights.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let names: Vec<_> = case["models"].as_array().unwrap().iter().collect();
        let given = Region::parse(case["region"].as_str().unwrap()).and_then(|at| {
            let each = names.iter().map(|name| name.as_str().unwrap());
            let models: Option<Vec<_>> = each.map(|name| Model::parse(name, &at)).collect();
            Some(session_policy(&at, &models?))
        });
        // The service does not know whose account it is, and the person writes it.
        let wanted = case["statements"].to_string().replace("ACCOUNT", "*");
        let wanted: serde_json::Value = serde_json::from_str(&wanted).unwrap();
        let given = given.map_or(serde_json::Value::Null, |policy| {
            serde_json::from_str::<serde_json::Value>(&policy).unwrap()["Statement"].take()
        });
        assert_eq!(given, wanted, "{}", case["what"]);
    }
}

#[test]
fn the_longest_policy_fits() {
    let at = region("us-gov-northwest-10");
    let arn = |kind: &str, begin: &str| {
        let arn = format!("arn:aws-us-gov:bedrock:us-gov-northwest-10:123456789012:{kind}/{begin}");
        arn
    };
    for form in [
        "anthropic.".to_owned(),
        "us-gov.anthropic.".into(),
        arn("inference-profile", "us-gov.anthropic."),
        arn("application-inference-profile", "a"),
    ] {
        let longest = |end: &str| {
            let name = format!("{form}{}{end}", "a".repeat(MAX_MODEL - form.len() - 1));
            assert!(Model::parse(&format!("{name}a"), &at).is_none());
            Model::parse(&name, &at).unwrap()
        };
        let policy = session_policy(&at, &[longest("b"), longest("c")]);
        assert!(policy.len() <= MOST_POLICY, "{}: {policy}", policy.len());
        assert!(policy.is_ascii());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_refusal_has_its_sentence() {
    let aws = Aws::start().await;
    let (sts, key, role) = (aws.sts(LONG), key(), role());
    let (alone, with_role) = (Way::Key(&key), Way::KeyAndRole(&key, &role));
    let denied = "User: arn:aws:iam::123456789012:user/fake is not authorized";
    for (way, status, code, expected, says) in [
        (
            alone,
            403,
            "InvalidClientTokenId",
            Refusal::KeyUnknown,
            "does not accept the key",
        ),
        (
            alone,
            403,
            "SignatureDoesNotMatch",
            Refusal::KeyUnknown,
            "mistyped",
        ),
        (
            alone,
            403,
            "AccessDenied",
            Refusal::NotAllowed,
            "sts:GetFederationToken",
        ),
        (
            with_role,
            403,
            "AccessDenied",
            Refusal::RoleRefused,
            "trust",
        ),
        (
            alone,
            403,
            "RegionDisabledException",
            Refusal::RegionOff,
            "not turned on the region",
        ),
        (alone, 400, "RequestExpired", Refusal::Clock, "clock"),
        (
            with_role,
            400,
            "PackedPolicyTooLarge",
            Refusal::PolicyTooLarge,
            "too long",
        ),
        (
            alone,
            400,
            "Throttling",
            Refusal::Unreachable,
            "at the moment",
        ),
        (
            alone,
            429,
            "SomethingNew",
            Refusal::Unreachable,
            "at the moment",
        ),
        (alone, 400, "ValidationError", Refusal::Other, "log"),
        (alone, 418, "SomethingNew", Refusal::Other, "log"),
    ] {
        aws.next([Answer::No(status, code, denied.into())]);
        let refusal = refused(&sts, way).await;
        assert_eq!(refusal, expected, "{code}");
        assert!(refusal.sentence().contains(says), "{code}");
        assert_eq!(aws.calls().len(), 1, "{code}: it would be refused again");
    }
    // What it finds out by itself.
    let wrong = AccessKey::parse(&format!("{ID}:not/the/same/secret")).unwrap();
    assert_eq!(refused(&sts, Way::Key(&wrong)).await, Refusal::KeyUnknown);
    let unknown = AccessKey::parse("AKIAFAKEFAKE9999:not/the/same/secret").unwrap();
    assert_eq!(refused(&sts, Way::Key(&unknown)).await, Refusal::KeyUnknown);
}

/// AWS says both with one code, and whoever believes it changes a good key.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_clock_is_no_wrong_key() {
    let aws = Aws::start().await;
    let (sts, key) = (aws.sts(LONG), key());
    for minutes in [20, -20] {
        aws.set_ahead(TimeDelta::minutes(minutes));
        assert_eq!(refused(&sts, Way::Key(&key)).await, Refusal::Clock);
    }
    aws.set_ahead(TimeDelta::minutes(10));
    let at = region("eu-central-1");
    sts.issue(&at, Way::Key(&key), POLICY, whose(1, 1))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_try_only_without_an_answer() {
    let aws = Aws::start().await;
    let (sts, key) = (aws.sts(LONG), key());
    let at = region("eu-central-1");
    let fault = || Answer::No(500, "InternalFailure", "fault".into());
    for first in [fault(), Answer::Cut, Answer::Text(503, String::new())] {
        aws.next([first]);
        sts.issue(&at, Way::Key(&key), POLICY, whose(1, 1))
            .await
            .unwrap();
        assert_eq!(aws.calls().len(), 2);
    }
    for both in [[fault(), fault()], [Answer::Cut, Answer::Cut]] {
        aws.next(both);
        assert_eq!(refused(&sts, Way::Key(&key)).await, Refusal::Unreachable);
        assert_eq!(aws.calls().len(), 2);
    }
    // One that never answers, twice.
    let hasty = aws.sts(Duration::from_secs(2));
    aws.next([Answer::Never, Answer::Never]);
    assert_eq!(refused(&hasty, Way::Key(&key)).await, Refusal::Unreachable);
    // And nobody there: a port that was just closed.
    let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut elsewhere = aws.elsewhere(LONG);
    elsewhere.address = gone.local_addr().unwrap();
    drop(gone);
    let sts = Sts::new(None, Some(elsewhere)).unwrap();
    assert_eq!(refused(&sts, Way::Key(&key)).await, Refusal::Unreachable);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_too_long_is_none() {
    let aws = Aws::start().await;
    let (sts, key) = (aws.sts(LONG), key());
    let good = |more: &str| {
        format!(
            "<A><AccessKeyId>ASIAFAKE</AccessKeyId><SecretAccessKey>s</SecretAccessKey>\
             <SessionToken>t</SessionToken><Expiration>2026-12-26T12:00:00Z</Expiration></A>{more}"
        )
    };
    let room = 64 * 1024 - good("").len();
    let at = region("eu-central-1");
    aws.next([Answer::Text(200, good(&" ".repeat(room)))]);
    sts.issue(&at, Way::Key(&key), POLICY, whose(1, 1))
        .await
        .unwrap();
    aws.calls();
    for wrong in [
        good(&" ".repeat(room + 1)),
        good("").replace("</SessionToken>", ""),
        good("").replace("2026-12-26T", "soon"),
        good("").replace(">t<", ">\"t<"),
        good("").replace(">ASIAFAKE<", "><"),
        good("<SessionToken>u</SessionToken>"),
        "<html>Sign in here</html>".into(),
        String::new(),
    ] {
        aws.next([Answer::Text(200, wrong)]);
        assert_eq!(refused(&sts, Way::Key(&key)).await, Refusal::Other);
        assert_eq!(aws.calls().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_more_than_four_at_a_time() {
    assert_eq!(MOST_CALLS, 4);
    let aws = Aws::start().await;
    let sts = std::sync::Arc::new(aws.sts(LONG));
    aws.hold(true);
    let asking: Vec<_> = (0..10)
        .map(|n| {
            let sts = sts.clone();
            tokio::spawn(async move {
                let at = region("eu-central-1");
                sts.issue(&at, Way::Key(&key()), POLICY, whose(n, n)).await
            })
        })
        .collect();
    until(|| aws.at_once().0 == MOST_CALLS).await;
    // If more could come, they would be there by now.
    tokio::time::sleep(Duration::from_millis(300)).await;
    aws.hold(false);
    for one in asking {
        one.await.unwrap().unwrap();
    }
    assert_eq!(aws.at_once(), (0, MOST_CALLS));
}

/// Whoever waits for a place does not wait longer than for an answer.
#[tokio::test(flavor = "multi_thread")]
async fn who_gets_no_place_is_told_so() {
    let aws = Aws::start().await;
    let sts = aws.sts(Duration::from_secs(2));
    aws.hold(true);
    let key = key();
    let at = region("eu-central-1");
    let all = (0..12).map(|n| sts.issue(&at, Way::Key(&key), POLICY, whose(n, n)));
    let begun = std::time::Instant::now();
    for answer in futures_util::future::join_all(all).await {
        assert_eq!(answer.err(), Some(Refusal::Unreachable));
    }
    assert!(begun.elapsed() < Duration::from_secs(12));
    aws.hold(false);
}

const TOKEN: &str = "PUT /latest/api/token";
const NAMES: &str = "GET /latest/meta-data/iam/security-credentials/";

#[tokio::test(flavor = "multi_thread")]
async fn ecs_is_asked_at_its_address() {
    let aws = Aws::start().await;
    let (sts, role) = (aws.sts_on_ecs(LONG), role());
    let at = region("eu-central-1");
    let way = Way::OwnAndRole(&role);
    sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
    assert_eq!(aws.metadata_calls(), [format!("GET {ECS_PATH}")]);
    aws.calls()[0].is("RoleArn", ROLE);
}

/// The fake refuses whoever comes without one.
#[tokio::test(flavor = "multi_thread")]
async fn ec2_is_asked_with_a_token() {
    let aws = Aws::start().await;
    let (sts, role) = (aws.sts(LONG), role());
    let way = Way::OwnAndRole(&role);
    let at = region("eu-central-1");
    sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
    let of_role = format!("{NAMES}fake.role+name");
    assert_eq!(aws.metadata_calls(), [TOKEN, NAMES, &of_role]);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_kept_until_five_minutes_before_its_end() {
    let aws = Aws::start().await;
    let (sts, role) = (std::sync::Arc::new(aws.sts_on_ecs(LONG)), role());
    let at = region("eu-central-1");
    let ask = async || {
        let way = Way::OwnAndRole(&role);
        sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
        aws.calls().pop().unwrap().signed_by
    };
    // Those that ask at once ask once.
    let all = futures_util::future::join_all((0..8).map(|_| {
        let way = Way::OwnAndRole(&role);
        sts.issue(&at, way, POLICY, whose(1, 1))
    }));
    assert!(all.await.iter().all(Result::is_ok));
    assert_eq!(ask().await, "ASIAFAKEOWN1");
    assert_eq!(aws.metadata_calls().len(), 1);

    // It is not remembered here that there was none.
    let mut elsewhere = aws.elsewhere(LONG);
    elsewhere.remembers = Duration::ZERO;
    let sts = Sts::new(EcsPath::parse(ECS_PATH), Some(elsewhere)).unwrap();
    let ask = async || {
        let way = Way::OwnAndRole(&role);
        sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
        aws.calls().pop().unwrap().signed_by
    };
    // One that ends soon is used, and asked for again the next time.
    aws.set_metadata(Metadata::Good, TimeDelta::minutes(4));
    assert_eq!(ask().await, "ASIAFAKEOWN2");
    // As long as it is good, also if there is no other.
    aws.set_metadata(Metadata::NotFound, TimeDelta::hours(6));
    assert_eq!(ask().await, "ASIAFAKEOWN2");
    aws.set_metadata(Metadata::Good, TimeDelta::minutes(9));
    assert_eq!(ask().await, "ASIAFAKEOWN3");
    aws.metadata_calls();
    assert_eq!(ask().await, "ASIAFAKEOWN3");
    assert_eq!(aws.metadata_calls(), Vec::<String>::new());

    // AWS can take it back before.
    aws.expire("ASIAFAKEOWN3");
    assert_eq!(ask().await, "ASIAFAKEOWN4");
    // But it is not asked again and again.
    let expired = || Answer::No(403, "ExpiredToken", "it is expired".into());
    aws.next([expired(), expired()]);
    assert_eq!(refused(&sts, Way::OwnAndRole(&role)).await, Refusal::Other);
    assert_eq!(aws.calls().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_identity_the_backend_needs_a_key() {
    let aws = Aws::start().await;
    let role = role();
    let way = Way::OwnAndRole(&role);
    for metadata in [
        Metadata::NotFound,
        Metadata::NoName,
        Metadata::Odd,
        Metadata::OddName,
        Metadata::Fault,
        Metadata::Never,
    ] {
        aws.set_metadata(metadata, TimeDelta::hours(6));
        let begun = std::time::Instant::now();
        let answer = refused(&aws.sts(LONG), way).await;
        assert_eq!(answer, Refusal::NoIdentity, "{metadata:?}");
        if metadata == Metadata::OddName {
            assert_eq!(aws.metadata_calls(), [TOKEN, NAMES]);
        }
        aws.metadata_calls();
        if metadata == Metadata::Never {
            assert!(begun.elapsed() < Duration::from_secs(5));
        }
    }
    aws.set_metadata(Metadata::NotFound, TimeDelta::hours(6));
    let on_ecs = refused(&aws.sts_on_ecs(LONG), way).await;
    assert_eq!(on_ecs, Refusal::NoIdentity);
    assert!(on_ecs.sentence().contains("needs a key"));
    // One that has ended is none.
    aws.set_metadata(Metadata::Good, TimeDelta::minutes(-1));
    assert_eq!(refused(&aws.sts(LONG), way).await, Refusal::NoIdentity);
    assert_eq!(aws.calls().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_asked_for_a_backend_with_a_key() {
    let aws = Aws::start().await;
    let (key, role) = (key(), role());
    let at = region("eu-central-1");
    for sts in [aws.sts(LONG), aws.sts_on_ecs(LONG)] {
        for way in [Way::Key(&key), Way::KeyAndRole(&key, &role)] {
            sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
            // Nor instead of a key that is not good.
            aws.next([Answer::No(403, "InvalidClientTokenId", "fake".into())]);
            assert_eq!(refused(&sts, way).await, Refusal::KeyUnknown);
        }
    }
    assert_eq!(aws.metadata_calls(), Vec::<String>::new());
}

/// A sentence about a key would lead nowhere: there is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_of_the_service_itself_is_not_one_of_a_key() {
    let aws = Aws::start().await;
    let (sts, role) = (aws.sts(LONG), role());
    let way = Way::OwnAndRole(&role);
    for (code, expected) in [
        ("AccessDenied", Refusal::RoleRefused),
        ("SignatureDoesNotMatch", Refusal::Other),
        ("InvalidClientTokenId", Refusal::Other),
    ] {
        let no = || Answer::No(403, code, "fake".into());
        aws.next([no()]);
        if code == "InvalidClientTokenId" {
            // It asks who it is again, and tries once more.
            aws.next([no()]);
        }
        assert_eq!(refused(&sts, way).await, expected, "{code}");
    }
}

#[test]
fn the_variable_cannot_name_another_host() {
    assert!(EcsPath::parse(ECS_PATH).is_some());
    for wrong in [
        "",
        "/",
        "v2/credentials",
        "//192.0.2.1/x",
        "/\\192.0.2.1/x",
        "http://192.0.2.1/",
        "@192.0.2.1",
        ":80@192.0.2.1/",
        ".192.0.2.1/",
        "/a b",
        "/a\r\nHost: b",
        "/a#b",
    ] {
        assert!(EcsPath::parse(wrong).is_none(), "{wrong}");
    }
}

/// AWS says of the old one that it does not exist, and it would be kept for hours.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_that_was_replaced_is_asked_for_again() {
    let aws = Aws::start().await;
    let (sts, role) = (aws.sts_on_ecs(LONG), role());
    let (at, way) = (region("eu-central-1"), Way::OwnAndRole(&role));
    sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
    aws.unlearn("ASIAFAKEOWN1");
    aws.calls();
    sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
    let signers: Vec<_> = aws.calls().into_iter().map(|call| call.signed_by).collect();
    assert_eq!(signers, ["ASIAFAKEOWN1", "ASIAFAKEOWN2"]);
}

/// Ten that get no answer, how many of them ask at once, and that somebody else is served.
async fn asks_beside(ten: impl Fn(u128) -> For, at_once: usize, other: For) {
    let aws = Aws::start().await;
    let sts = std::sync::Arc::new(aws.sts(LONG));
    aws.hold_in("us-east-1");
    let asking: Vec<_> = (0..10)
        .map(|n| {
            let (sts, whose) = (sts.clone(), ten(n));
            tokio::spawn(async move {
                let at = region("us-east-1");
                sts.issue(&at, Way::Key(&key()), POLICY, whose).await
            })
        })
        .collect();
    until(|| aws.at_once().0 >= at_once).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(aws.at_once().0, at_once);
    let begun = std::time::Instant::now();
    let at = region("eu-central-1");
    sts.issue(&at, Way::Key(&key()), POLICY, other)
        .await
        .unwrap();
    // The first of the ten give up after twice as long.
    assert!(begun.elapsed() < LONG / 2);
    aws.hold(false);
    for one in asking {
        one.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_backend_does_not_take_all_places() {
    asks_beside(|n| whose(n, 1), 2, whose(20, 20)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_person_does_not_take_all_places() {
    asks_beside(|n| whose(1, n), 2, whose(20, 20)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_leaves_a_place_for_the_others_of_the_same_person() {
    asks_beside(|_| whose(1, 1), 1, whose(1, 2)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn that_there_is_no_role_is_remembered() {
    let aws = Aws::start().await;
    aws.set_metadata(Metadata::Never, TimeDelta::hours(6));
    let (role, at) = (role(), region("eu-central-1"));
    let way = Way::OwnAndRole(&role);
    let sts = aws.sts(LONG);
    let begun = std::time::Instant::now();
    let all = (0..12).map(|n| sts.issue(&at, way, POLICY, whose(n, n)));
    for answer in futures_util::future::join_all(all).await {
        assert_eq!(answer.err(), Some(Refusal::NoIdentity));
    }
    // One question of 2 seconds, and not 12.
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(refused(&sts, way).await, Refusal::NoIdentity);
    assert_eq!(aws.metadata_calls(), [TOKEN]);

    // But not for good.
    let mut elsewhere = aws.elsewhere(LONG);
    elsewhere.remembers = Duration::from_secs(1);
    let sts = Sts::new(None, Some(elsewhere)).unwrap();
    assert_eq!(refused(&sts, way).await, Refusal::NoIdentity);
    aws.set_metadata(Metadata::Good, TimeDelta::hours(6));
    tokio::time::sleep(Duration::from_millis(1100)).await;
    sts.issue(&at, way, POLICY, whose(1, 1)).await.unwrap();
}

/// Who waits to find out who this service is takes no place.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_does_not_wait_for_a_role() {
    let aws = Aws::start().await;
    aws.set_metadata(Metadata::Never, TimeDelta::hours(6));
    let mut elsewhere = aws.elsewhere(LONG);
    elsewhere.metadata_limit = LONG;
    let sts = Sts::new(None, Some(elsewhere)).unwrap();
    let (role, key, at) = (role(), key(), region("eu-central-1"));
    let waiting = (0..8).map(|n| sts.issue(&at, Way::OwnAndRole(&role), POLICY, whose(n, n)));
    let waiting = futures_util::future::join_all(waiting);
    let served = async {
        while aws.metadata_calls().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        sts.issue(&at, Way::Key(&key), POLICY, whose(20, 20)).await
    };
    tokio::select! {
        _ = waiting => panic!("the key waited"),
        served = served => assert!(served.is_ok()),
    }
}

/// What is signed for one host is not sent to another.
#[tokio::test(flavor = "multi_thread")]
async fn no_redirect_is_followed() {
    let aws = Aws::start().await;
    let (key, role) = (key(), role());
    aws.next([Answer::Redirect]);
    assert_eq!(
        refused(&aws.sts(LONG), Way::Key(&key)).await,
        Refusal::Other
    );
    assert_eq!(aws.calls().len(), 1);
    aws.set_metadata(Metadata::Moved, TimeDelta::hours(6));
    let answer = refused(&aws.sts_on_ecs(LONG), Way::OwnAndRole(&role)).await;
    assert_eq!(answer, Refusal::NoIdentity);
    assert_eq!(aws.metadata_calls(), [format!("GET {ECS_PATH}")]);
}
