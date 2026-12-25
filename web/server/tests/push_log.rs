//! That no line of the service's log holds the address, the keys or the name of a
//! device, or a word of an agent. In a test binary of its own, which has the whole
//! process's log to itself.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use tracing::Level;
use triple_c_web::push::{self, PushTiming};
use triple_c_web::reports::{self, ReportTiming};
use uuid::Uuid;

mod common;

use common::log::Log;
use common::push::{status, Device, PushService, APPLE, GOOGLE, MICROSOFT};
use common::terminals::Setup;

#[tokio::test(flavor = "multi_thread")]
async fn the_log_holds_nothing_of_a_device_or_of_what_it_is_told() {
    let log = Log::capture(Level::TRACE);
    let service = PushService::start().await;
    let timing = PushTiming {
        tick: Duration::from_millis(20),
        ..PushTiming::default()
    };
    let push = service.push(|_| true, timing);
    let mut setup = Setup::empty(|state| {
        state.push = push;
        state.report_timing = ReportTiming {
            often: Duration::from_millis(50),
            seldom: Duration::from_millis(50),
            tick: Duration::from_millis(20),
            hold: Duration::ZERO,
            ..ReportTiming::default()
        };
    })
    .await;
    let (system, _machine) = setup.system(setup.ann, "box", &setup.fake).await;
    setup.system = system;
    let ann = setup.ann().await;
    let taken = Device::new(&format!("{GOOGLE}/marker-address"));
    let refused = Device::new(&format!("{APPLE}/marker-address"));
    service.answers(&refused, vec![status(StatusCode::FORBIDDEN)]);
    for device in [&taken, &refused] {
        device.add(&ann, true, true).await;
    }
    let stopping = setup.state.stopping.clone();
    tokio::spawn(reports::run(setup.state.clone(), stopping.clone()));
    let run = tokio::spawn(push::run(setup.state.clone(), stopping.clone()));
    let said = json!({ "status": "waiting", "waitingFor": "marker-words" });
    let terminal = Uuid::new_v4();
    let busy = json!({ "status": "busy" });
    setup.fake.add_agent(terminal, "marker-terminal", busy);
    let looks = setup.fake.tmux().looks.0;
    common::machine::until(|| setup.fake.tmux().looks.0 > looks + 2).await;
    setup.fake.says(terminal, said);
    service.sent(&taken, 0).await;
    service.sent(&refused, 0).await;
    let mut text = String::new();
    for _ in 0..1500 {
        text += &log.take();
        if text.contains("did not take a notification") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let expected = "the push service of Apple did not take a notification: it answered 403";
    assert!(text.contains(expected), "it was not logged");
    let wrong = json!({ "subscription": { "endpoint": "https://marker-address.example.org",
        "p256dh": "x", "auth": "x" }, "needs_you": true, "ended": true });
    let reply = ann.send(Method::POST, "/api/me/devices", Some(wrong)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    // One that never answers is given up, and the error of that has its address.
    let hanging = Device::new(&format!("{MICROSOFT}/marker-address"));
    let id = hanging.add(&ann, true, true).await;
    service.hold(&[MICROSOFT]);
    let path = format!("/api/me/devices/{id}/test");
    let test = ann.send(Method::POST, &path, None);
    let test = tokio::time::timeout(Duration::from_secs(60), test).await;
    let test = test.expect("it waits for ever");
    assert_eq!(test.status, StatusCode::CONFLICT);
    assert!(test.text().contains("could not be reached"));
    service.hold(&[]);
    stopping.cancel();
    run.await.unwrap();
    // Its own lines, and at most `debug` of others: below that the fake terminals of
    // this test are in it too.
    text += &log.take();
    let keys = [&taken, &refused, &hanging].map(|device| device.subscription());
    for line in text.lines() {
        assert!(!line.contains("marker-address"), "{line}");
        for key in &keys {
            assert!(!line.contains(key["auth"].as_str().unwrap()), "{line}");
            assert!(!line.contains(key["p256dh"].as_str().unwrap()), "{line}");
        }
        let is_ours = line.contains("triple_c_web") || line.contains("WARN");
        assert!(!is_ours || !line.contains("marker-"), "{line}");
    }
    setup.finish().await;
}
