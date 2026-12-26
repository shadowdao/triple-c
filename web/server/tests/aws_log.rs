//! That no line of the service's log holds a key, a secret or a session token, whatever AWS
//! says. In a test binary of its own, which has the whole process's log to itself.

use std::time::Duration;

use chrono::TimeDelta;
use tracing::Level;
use triple_c_web::aws::{Partition, RoleArn, Way};

mod common;

use common::aws::{key, region, whose, Answer, Aws, Metadata, SECRET};
use common::log::Log;

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_it_is_in_a_log() {
    let log = Log::capture(Level::TRACE);
    let aws = Aws::start().await;
    let long = Duration::from_secs(20);
    let sts = aws.sts(long);
    let (key, at) = (key(), region("eu-central-1"));
    let role = RoleArn::parse("arn:aws:iam::123456789012:role/fake", Partition::Aws).unwrap();
    let mut debug = format!("{key:?} {role:?}");
    let no = |status, code, message: &str| Answer::No(status, code, message.into());
    // With the secret that signs, which AWS may repeat.
    for (way, secret) in [
        (Way::Key(&key), SECRET),
        (Way::KeyAndRole(&key, &role), SECRET),
        (Way::OwnAndRole(&role), "markerownsecret1"),
    ] {
        debug += &format!("{way:?}");
        let given = sts.issue(&at, way, "{}", whose(1, 1)).await.unwrap();
        debug += &format!("{given:?}");
        for answer in [
            no(403, "AccessDenied", "User: fake\nis not authorized"),
            no(
                403,
                "SignatureDoesNotMatch",
                &format!("It was:\n'POST {secret}'"),
            ),
            no(403, secret, "fake"),
            Answer::Text(200, format!("<SessionToken>{secret}</SessionToken>")),
            Answer::Cut,
        ] {
            aws.next([answer]);
            debug += &format!("{:?}", sts.issue(&at, way, "{}", whose(1, 1)).await.is_ok());
        }
    }
    // The token of the service's own role, repeated to it.
    aws.next([no(403, "SignatureDoesNotMatch", "token markerowntoken1==")]);
    let refused = sts
        .issue(&at, Way::OwnAndRole(&role), "{}", whose(1, 1))
        .await;
    debug += &format!("{refused:?}");
    for (metadata, sts) in [
        (Metadata::Good, aws.sts_on_ecs(long)),
        (Metadata::Odd, aws.sts_on_ecs(long)),
        (Metadata::NoName, aws.sts(long)),
    ] {
        aws.set_metadata(metadata, TimeDelta::hours(6));
        let given = sts
            .issue(&at, Way::OwnAndRole(&role), "{}", whose(1, 1))
            .await;
        assert_eq!(given.is_ok(), metadata == Metadata::Good);
    }
    let log = log.take();
    assert!(log.contains("AccessDenied): User: fake"), "{log}");
    // Nor more than the first line, which could have parts of the request.
    assert!(!log.contains("is not authorized"), "{log}");
    assert!(log.contains("repeats what is secret"), "{log}");
    for text in [&log, &debug] {
        assert!(!text.contains("marker"), "{text}");
        assert!(!text.contains("Signature="), "{text}");
    }
    assert!(debug.contains("ASIAFAKE1"), "{debug}");
}
