//! That no line of the service's log holds a key, a secret or a session token, whatever AWS
//! says. In a test binary of its own, which has the whole process's log to itself.

use std::time::Duration;

use tracing::Level;
use triple_c_web::aws::{Partition, RoleArn, Way};

mod common;

use common::aws::{key, region, Answer, Aws, SECRET};
use common::log::Log;

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_it_is_in_a_log() {
    let log = Log::capture(Level::TRACE);
    let aws = Aws::start().await;
    let sts = aws.sts(Duration::from_secs(20));
    let (key, at) = (key(), region("eu-central-1"));
    let role = RoleArn::parse("arn:aws:iam::123456789012:role/fake", Partition::Aws).unwrap();
    let mut debug = format!("{key:?} {role:?}");
    let no = |status, code, message: &str| Answer::No(status, code, message.into());
    for way in [Way::Key(&key), Way::KeyAndRole(&key, &role)] {
        debug += &format!("{way:?}");
        let given = sts.issue(&at, way, "{}", "fake").await.unwrap();
        debug += &format!("{given:?}");
        for answer in [
            no(403, "AccessDenied", "User: fake\nis not authorized"),
            no(
                403,
                "SignatureDoesNotMatch",
                &format!("It was:\n'POST {SECRET}'"),
            ),
            no(403, SECRET, "fake"),
            Answer::Text(200, format!("<SessionToken>{SECRET}</SessionToken>")),
            Answer::Cut,
        ] {
            aws.next([answer]);
            debug += &format!("{:?}", sts.issue(&at, way, "{}", "fake").await.is_ok());
        }
    }
    let log = log.take();
    assert!(log.contains("AccessDenied): User: fake"), "{log}");
    assert!(log.contains("repeats what is secret"), "{log}");
    for text in [&log, &debug] {
        assert!(!text.contains("marker"), "{text}");
        assert!(!text.contains("Signature="), "{text}");
    }
    assert!(debug.contains("ASIAFAKE1"), "{debug}");
}
