//! The door of a system: who is refused while it is closed, and what ends with it.

use axum::http::{Method, StatusCode};
use bytes::Bytes;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use triple_c_web::agent::{AgentError, ChannelEnd, ExecSpec, Loopback, Output};
use triple_c_web::error::ApiError;
use triple_c_web::updates::door::{self, Leaf, Shut};
use uuid::Uuid;

mod common;

use common::calls::allow;
use common::machine::{soon, until};
use common::terminals::Setup;

const UPDATE: Leaf = Leaf::Closed(Shut::Update);

fn spec(command: &[&str]) -> ExecSpec {
    ExecSpec {
        cmd: command.iter().map(|part| part.to_string()).collect(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_in_while_it_is_closed() {
    let setup = Setup::new().await;
    allow(&setup, true).await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let of = format!("/api/systems/{}", setup.system.0);
    let calls = [
        (Method::GET, format!("{of}/terminals"), None),
        (
            Method::POST,
            format!("{of}/terminals"),
            Some(json!({ "kind": "bash", "name": "more" })),
        ),
        (Method::DELETE, format!("{of}/terminals/{terminal}"), None),
        (
            Method::POST,
            format!("{of}/terminals/{terminal}/message"),
            Some(json!({ "text": "hi", "pictures": [], "send": true })),
        ),
        (
            Method::POST,
            format!("{of}/terminals/{terminal}/call"),
            None,
        ),
        (
            Method::POST,
            format!("{of}/sign-in"),
            Some(json!({ "address": "http://localhost:8250/callback?code=not-a-secret" })),
        ),
    ];
    for why in [Shut::Start, Shut::Update, Shut::Emergency] {
        setup.state.hub.move_door(setup.system, Leaf::Closed(why));
        for (method, path, body) in &calls {
            let reply = ann.send(method.clone(), path, body.clone()).await;
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert_eq!(reply.json()["code"], "shut", "{path}");
            assert_eq!(reply.json()["error"], why.sentence(), "{path}");
        }
        // Whoever attaches is told, and may try again.
        let mut browser = setup
            .open(&ann, &setup.attach_path(terminal))
            .await
            .unwrap();
        assert_eq!(browser.closed().await, 4423);
        let listed: Value = ann.get("/api/systems").await.json();
        assert_eq!(listed[0]["shut"], json!(why));
        assert_eq!(listed[0]["connected"], true);
    }
    // Nothing was done to it.
    setup.state.hub.move_door(setup.system, Leaf::Open);
    let there = ann.get(&setup.path()).await.json();
    assert_eq!(there.as_array().unwrap().len(), 1);
    assert_eq!(ann.get("/api/systems").await.json()[0]["shut"], Value::Null);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_in_is_out_and_told_why() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    browser.types("before").await;
    until(|| setup.fake.typed(terminal).contains("before")).await;

    setup.state.hub.move_door(setup.system, UPDATE);

    assert_eq!(browser.closed().await, 4423);
    until(|| setup.fake.clients(terminal) == Some(0)).await;
    setup.finish().await;
}

/// Until it is known whether somebody works, those who are in are not disturbed.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_in_stays_while_it_is_only_barred() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;

    setup
        .state
        .hub
        .move_door(setup.system, Leaf::Barred(Shut::Update));

    browser.types("after").await;
    until(|| setup.fake.typed(terminal).contains("after")).await;
    let reply = setup.ann().await.get(&setup.path()).await;
    assert_eq!(reply.json()["code"], "shut");
    // And nobody was put out when it opens again.
    setup.state.hub.move_door(setup.system, Leaf::Open);
    browser.types("later").await;
    until(|| setup.fake.typed(terminal).contains("later")).await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_copy_opens_nothing_and_what_it_opened_ends() {
    let setup = Setup::new().await;
    setup.fake.listen(false, 8080, "");
    let terminal = Uuid::new_v4();
    setup.fake.add(terminal);
    let hub = &setup.state.hub;
    let old = hub.agent(setup.system).unwrap();
    let name = format!("triple-c-{terminal}");
    let session = spec(&["tmux", "-L", &name, "attach-session"]);
    let mut attached = soon(old.attach(&session, 80, 24)).await.unwrap();
    let channel = soon(old.dial(8080, Loopback::V4)).await.unwrap();
    let (mut near, far) = tokio::io::duplex(1024);
    let joined = tokio::spawn(channel.join(far));

    hub.move_door(setup.system, UPDATE);

    let shown = soon(async {
        loop {
            match attached.output.next().await {
                Ok(Output::Data(_)) => {}
                other => return other,
            }
        }
    });
    assert_eq!(shown.await, Err(AgentError::Broken));
    let sent = soon(attached.input.send(Bytes::from("typed"))).await;
    assert_eq!(sent, Err(AgentError::Broken));
    assert_eq!(soon(joined).await.unwrap(), ChannelEnd::BrokenOff);
    let mut rest = Vec::new();
    soon(near.read_to_end(&mut rest)).await.unwrap();
    let shut = Err(AgentError::Shut(Shut::Update));
    assert_eq!(soon(old.health()).await.map(|_| ()), shut);
    assert_eq!(soon(old.exec(&spec(&["ls"]), 100)).await.map(|_| ()), shut);
    // Not even after it was opened again: that is for whoever asks then.
    hub.move_door(setup.system, Leaf::Open);
    assert_eq!(soon(old.health()).await.map(|_| ()), shut);
    assert!(soon(hub.agent(setup.system).unwrap().health())
        .await
        .is_ok());
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_runs_is_cut_off_and_the_services_own_goes_on() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let own = hub.agent_behind(setup.system).unwrap();
    let theirs = hub.agent(setup.system).unwrap();
    let (reached, go_on) = setup.fake.hold();
    let list = triple_c_web::terminals::list(&theirs);
    let closes = async {
        reached.await.unwrap();
        hub.move_door(setup.system, UPDATE);
    };
    let (listed, ()) = soon(async { tokio::join!(list, closes) }).await;
    assert_eq!(listed.map(|_| ()), Err(AgentError::Shut(Shut::Update)));
    drop(go_on);
    assert!(soon(triple_c_web::terminals::list(&own)).await.is_ok());
    assert!(hub.agent_behind(setup.system).is_ok());
    setup.finish().await;
}

/// What somebody else has done to it since it was seen counts more.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_look_moves_nothing() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let seen = hub.doors()[0];
    hub.move_door(setup.system, UPDATE);
    hub.settle(seen, Leaf::Open);
    assert_eq!(hub.shut(setup.system), Some(Shut::Update));
    hub.settle(hub.doors()[0], Leaf::Open);
    assert_eq!(hub.shut(setup.system), None);
    setup.finish().await;
}

/// One that somebody connected by hand is theirs to update.
#[tokio::test(flavor = "multi_thread")]
async fn one_that_was_connected_by_hand_is_open() {
    let setup = Setup::new().await;
    assert_eq!(setup.state.hub.shut(setup.system), None);
    door::once(&setup.state).await.unwrap();
    assert_eq!(setup.state.hub.shut(setup.system), None);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_answer_of_the_database_nobody_gets_in() {
    let setup = Setup::new().await;
    let run = async |sql: &'static str| sqlx::query(sql).execute(&setup.pool).await.unwrap();
    run("ALTER TABLE system_updates RENAME TO away").await;
    let fake = common::terminals::Fake::default();
    let system = common::enrol::add_system(&setup.pool, setup.ann, "other").await;
    let (credential, ..) = common::enrol::enrol(&setup.pool, system).await;
    let authorization = common::enrol::with_credential(&credential);
    let mut socket = common::machine::dial(setup.address, &authorization).await;
    let hello = common::machine::hello(common::machine::AGENT_TOKEN);
    futures_util::SinkExt::send(&mut socket, hello)
        .await
        .unwrap();
    let end = common::machine::closed(&mut socket).await;
    assert_eq!(end.map(|(code, _)| code), Some(1011));
    assert!(!setup.state.hub.is_connected(system));
    // Doors that are there stay as they are.
    setup.state.hub.move_door(setup.system, UPDATE);
    assert!(door::once(&setup.state).await.is_err());
    assert_eq!(setup.state.hub.shut(setup.system), Some(Shut::Update));
    run("ALTER TABLE away RENAME TO system_updates").await;
    let machine = common::machine::Machine::connect(setup.address, &authorization, fake.agent());
    let _machine = machine.await;
    assert_eq!(setup.state.hub.shut(system), None);
    setup.finish().await;
}

/// While it is not known yet, that is all that is said.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_is_closed_at_first() {
    let setup = Setup::new().await;
    let hub = triple_c_web::hub::Hub::default();
    let caller = triple_c_web::systems::Caller {
        owner: setup.ann,
        system: setup.system,
        credential: triple_c_web::systems::CredentialId(Uuid::new_v4()),
        state: triple_c_web::systems::State::Active,
    };
    let token = triple_c_web::agent::AgentToken::new(common::machine::AGENT_TOKEN).unwrap();
    let opener = common::machine::wire(setup.fake.agent());
    let _live = hub.register(caller, opener, token).unwrap();
    assert!(!hub.is_connected(setup.system));
    let Err(ApiError::Shut(said)) = hub.agent(setup.system) else {
        panic!("somebody got in")
    };
    assert_eq!(said, Shut::Unknown.sentence());
    setup.finish().await;
}

/// A route that is added later goes through the door without a thought, unless it is named
/// here.
#[test]
fn only_the_services_own_work_goes_behind_it() {
    const OWN: &[&str] = &[
        "hub.rs",
        "machines/on_ec2/create.rs",
        "machines/on_proxmox/create.rs",
        "machines/on_proxmox/rebuild.rs",
        "machines/set_up.rs",
        "machines/update.rs",
        "reports.rs",
        "updates/in_use.rs",
        "updates/look.rs",
    ];
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    let mut folders = vec![source.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path.extension().is_none_or(|end| end != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            if ["agent_behind(", "agent_with(", "pending_agent("]
                .iter()
                .any(|call| text.contains(call))
            {
                let name = path.strip_prefix(&source).unwrap();
                found.push(name.to_str().unwrap().to_owned());
            }
        }
    }
    found.sort();
    assert_eq!(found, OWN);
}
