//! That no line of the service's log holds what is copied, or what a system says about it.
//! In a test binary of its own, which has the whole process's log to itself.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use tracing::Level;
use triple_c_web::moves;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::log::Log;
use common::machine::{soon, until, Machine};
use common::mover::Mover;
use common::moves::App;
use common::terminals::Setup;

const FIRST: &[u8] = include_bytes!("../../moves/samples-2/good-1.tar.gz");

#[tokio::test]
async fn the_log_holds_nothing_of_what_is_copied_or_said_about_it() {
    let log = Log::capture(Level::DEBUG);
    let setup = Setup::empty(|state| {
        state.copies_files = true;
        state.move_timing.look = Duration::from_millis(20);
        state.move_timing.look_later = Duration::from_millis(20);
        state.move_timing.again = Duration::from_millis(20);
    })
    .await;
    let mover = Mover::new();
    let system = add_system(&setup.pool, setup.ann, "box").await;
    let (credential, ..) = enrol(&setup.pool, system).await;
    let authorization = with_credential(&credential);
    let _machine = Machine::connect(setup.address, &authorization, mover.agent()).await;
    soon(async {
        while setup.state.hub.agent(system).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let app = App::started(&setup.router, &setup.ann().await, system).await;
    for (names, status) in [
        (["a-name-of-a-folder"], StatusCode::OK),
        (["../a-name-of-a-folder"], StatusCode::BAD_REQUEST),
    ] {
        let names = serde_json::json!({ "names": names });
        let reply = app.send_json(Method::POST, "/api/move/look", names).await;
        assert_eq!(reply.status, status, "{}", reply.text());
    }
    assert_eq!(app.plan_files().await.status, StatusCode::OK);
    app.send_bundle(1, FIRST, 1 << 19).await;
    // What is no answer of the program, and failures with a name in them.
    let worker = tokio::spawn(moves::run(
        setup.state.clone(),
        setup.state.stopping.clone(),
    ));
    for said in [
        "a-word-of-the-system",
        r#"{"v":1,"ok":false,"error":"a-word-of-the-system","why":"a-word-of-the-system"}"#,
        r#"{"v":1,"ok":false,"error":"damaged","why":"a-word-of-the-system"}"#,
    ] {
        mover.knobs().says = Some(Box::new(move |_| Some(said.into())));
        assert!(!app.announce(1, FIRST).await.status.is_success(), "{said}");
    }
    // The worker hears the last of them.
    let _ = app.unpack(1).await;
    let before = mover.knobs().asked.len();
    until(|| mover.knobs().asked.len() >= before + 2).await;
    worker.abort();
    mover.knobs().says = None;

    let text = log.take();
    assert!(text.contains("UPDATE moves"), "nothing was logged");
    let pass = &app.secret["tcwp_".len()..];
    for not_there in [
        pass,
        "Mein G",
        "rtchen",
        "a-word-of-the-system",
        "a-name-of-a-folder",
    ] {
        assert!(!text.contains(not_there), "{not_there}: {text}");
    }
    setup.finish().await;
}
