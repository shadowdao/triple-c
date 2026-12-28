//! That no line of the service's log and no error holds the access key, the enrolment token or
//! any other part of the user data, whatever AWS says. In a test binary of its own, which has
//! the whole process's log to itself.

use std::time::Duration;

use axum::response::Response;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use tracing::Level;
use triple_c_web::aws::ec2::{SoFar, Tagged, UserData};
use triple_c_web::systems::SystemId;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::aws::{key, Aws, SECRET};
use common::ec2::{refusal, FakeEc2, How, ACCOUNT, LONG};
use common::log::Log;

/// Not one that this service has given out.
const TOKEN: &str = "markerenrolmenttoken0123456789";

#[tokio::test(flavor = "multi_thread")]
async fn nothing_secret_is_in_a_log_or_an_error() {
    let log = Log::capture(Level::TRACE);
    let fake = FakeEc2::start().await;
    let (ec2, system) = (fake.client(), SystemId(Uuid::from_u128(2)));
    let launch = fake.launch(Uuid::from_u128(1), system);
    let text = format!("#cloud-config\nwrite_files:\n- content: '{{\"token\":\"{TOKEN}\"}}'\n");
    let encoded = STANDARD.encode(&text);
    let data = UserData::new(Zeroizing::new(text.clone())).unwrap();
    let mut shown = format!("{:?} {data:?} {launch:?} {ec2:?}", key());

    // As it goes, and with every fault.
    let made = ec2.run(&launch, &data, SoFar::NothingMade).await.unwrap();
    let expected = fake.expected(&made.id, system);
    let proof = ec2.prove(&expected).await.unwrap();
    shown += &format!("{made:?} {proof:?}");
    shown += &format!("{:?}", ec2.stop(&proof).await);
    shown += &format!("{:?}", ec2.dry_run(&launch, Tagged::No).await);
    let hurried = fake.client_with(&key(), Duration::from_secs(2));
    for how in [
        How::LoseAnswer,
        How::Garble,
        How::Held,
        How::Refuse("InvalidParameterValue"),
    ] {
        fake.fail(fake.calls().len() + 1, how);
        let error = hurried
            .run(&launch, &data, SoFar::NothingMade)
            .await
            .unwrap_err();
        shown += &format!("{error:?} {error} {:#}", anyhow::Error::new(error.clone()));
        fake.recover();
    }

    // AWS repeats what it was sent, whole, in part or in its other form, in every place.
    let encoded_part = &encoded[encoded.len() / 2..][..24];
    let long = format!("{}{TOKEN}", "x".repeat(380));
    for said in [
        SECRET,
        &SECRET[3..20],
        TOKEN,
        &TOKEN[..14],
        &text,
        &encoded,
        encoded_part,
        &format!("Invalid value '{encoded}' for UserData"),
        &format!("first line\n{TOKEN}"),
        &long,
    ] {
        let code: String = said.chars().filter(char::is_ascii_alphanumeric).collect();
        for (status, text) in [
            (400, refusal("InvalidParameterValue", said)),
            (400, refusal(&code, "fake")),
            (500, refusal("InternalError", said)),
            (400, said.to_owned()),
            (200, said.to_owned()),
            (
                200,
                format!("<RunInstancesResponse><ownerId>{code}</ownerId></RunInstancesResponse>"),
            ),
        ] {
            fake.answer(move |_| {
                let answer = Response::builder().status(status);
                answer.body(text.clone().into()).unwrap()
            });
            let error = ec2
                .run(&launch, &data, SoFar::NothingMade)
                .await
                .unwrap_err();
            shown += &format!("{error:?} {error}\n");
        }
    }
    // The credentials of the service's own role, repeated to it.
    fake.recover();
    let aws = Aws::start().await;
    let ec2 = fake.client_with_role(&aws, ACCOUNT, LONG);
    let expected = fake.expected(&made.id, system);
    shown += &format!("{ec2:?} {:?}", ec2.prove(&expected).await);
    let (secret, token, _) = aws.known("ASIAFAKEOWN1").unwrap();
    for said in [secret, token.unwrap()] {
        for text in [refusal("InvalidParameterValue", &said), refusal(&said, "")] {
            fake.answer(move |_| {
                let answer = Response::builder().status(400);
                answer.body(text.clone().into()).unwrap()
            });
            shown += &format!("{:?}", ec2.run(&launch, &data, SoFar::NothingMade).await);
            shown += &format!("{:?}", ec2.prove(&expected).await);
        }
    }

    let said = "You are not authorized to perform this operation.";
    fake.answer(move |_| {
        let answer = Response::builder().status(403);
        let text = refusal("UnauthorizedOperation", said);
        answer.body(text.into()).unwrap()
    });
    ec2.run(&launch, &data, SoFar::NothingMade)
        .await
        .unwrap_err();

    let log = log.take();
    // What helps an admin is there.
    let line = format!("(403, UnauthorizedOperation): {said}");
    assert!(log.contains(&line), "{log}");
    assert!(log.contains("repeats what is secret"), "{log}");
    for text in [&log, &shown] {
        for secret in [
            "marker",
            encoded_part,
            &encoded[..16],
            "write_files",
            "Signature=",
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        // Nor the part of the secret key that was said.
        assert!(!text.contains(&SECRET[3..20]), "{text}");
    }
}
