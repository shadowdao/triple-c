//! That the agent's token is in no log, whatever is logged. In a test binary
//! of its own, which has the whole process's log to itself.

use std::time::Duration;

use bytes::Bytes;
use futures_util::SinkExt;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tracing_subscriber::util::SubscriberInitExt;
use triple_c_web::agent::{AgentToken, ExecSpec, Output};
use triple_c_web::log::subscriber;
use triple_c_web::routes::router;
use triple_c_web::serve::serve;

mod common;

use common::add_user;
use common::enrol::{add_system, enrol, with_credential};
use common::log::Log;
use common::machine::{closed, dial, hello, soon, stand_in, until, Machine, AGENT_TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn agent_token_is_in_no_log() {
    let log = Log::default();
    let writer = log.clone();
    // As the service does, with everything asked for.
    subscriber(Some("trace"), move || writer.clone()).init();
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let authorization = with_credential(&credential);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hour = Duration::from_secs(3600);
    let server = tokio::spawn(serve(
        listener,
        router(state.clone()),
        std::future::pending(),
        std::future::ready(()),
        hour,
        hour,
    ));

    // Refused after its token was read, then let in and used.
    let mut socket = dial(address, &authorization).await;
    let bad = format!(r#"{{"version":1,"agent_token":"{AGENT_TOKEN}"}}"#);
    socket.send(Message::text(bad)).await.unwrap();
    closed(&mut socket).await;
    drop(socket);
    let mut socket = dial(address, &authorization).await;
    let bad = hello(&format!("{AGENT_TOKEN}\n"));
    socket.send(bad).await.unwrap();
    closed(&mut socket).await;
    drop(socket);
    let machine = Machine::connect(address, &authorization, stand_in("one")).await;
    let agent = state.hub.agent(system).unwrap();
    let spec = ExecSpec {
        cmd: vec!["bash".into()],
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    soon(agent.health()).await.unwrap();
    soon(agent.exec(&spec, 1000)).await.unwrap();
    let mut terminal = soon(agent.attach(&spec, 80, 24)).await.unwrap();
    let secret = Bytes::from("typed-in-a-terminal");
    soon(terminal.input.send(secret.clone())).await.unwrap();
    let shown = soon(terminal.output.next()).await.unwrap();
    assert_eq!(shown, Output::Data(secret));
    drop(machine);
    until(|| !state.hub.is_connected(system)).await;

    let text = log.take();
    // The log works, and has something about this.
    assert!(text.contains(&format!("system {} is connected", system.0)));
    assert!(text.contains("DEBUG") && text.contains("TRACE"));
    for secret in [AGENT_TOKEN, "typed-in-a-terminal", &credential] {
        let line = text.lines().find(|line| line.contains(secret));
        assert_eq!(line, None);
    }
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    assert!(!format!("{token:?}").contains(AGENT_TOKEN));

    server.abort();
    let _ = server.await;
    common::drop_test_db(pool).await;
}
