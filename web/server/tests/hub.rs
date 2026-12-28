//! Live connections to systems: who has one, whose it is, and when it ends.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use axum::Router;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::SinkExt;
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use triple_c_mux::{Timing, MAX_HELLO};
use triple_c_web::agent::{AgentClient, AgentError, AgentToken, ExecSpec, Output};
use triple_c_web::error::ApiError;
use triple_c_web::hub::{
    Hub, Registration, MOST_PER_USER, MOST_WAITING, MOST_WAITING_PER_CREDENTIAL,
    MOST_WAITING_PER_USER,
};
use triple_c_web::routes::{router, ConnectTiming};
use triple_c_web::serve::serve;
use triple_c_web::systems::{self, Caller, CredentialId, State, SystemId};
use triple_c_web::updates::door::Shut;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, connect, enrol, new_credential, with_credential, with_token};
use common::machine::{
    closed, dial, hello, soon, stand_in, try_dial, until, wire, Machine, Socket, AGENT_TOKEN,
};
use common::{add_user, Client};

/// Ended by the service, for a reason that is none of the machine's business.
const ENDED: Option<(u16, &str)> = Some((1000, ""));
const FULL: Option<(u16, &str)> = Some((1013, "too many connections"));
const STOPPING: Option<(u16, &str)> = Some((1001, "the service is stopping"));

fn shown(end: &Option<(u16, String)>) -> Option<(u16, &str)> {
    end.as_ref().map(|(code, reason)| (*code, reason.as_str()))
}

/// The running service, and its user Ann.
struct Setup {
    pool: PgPool,
    state: AppState,
    router: Router,
    address: SocketAddr,
    ann: Uuid,
    stop: Option<oneshot::Sender<()>>,
    server: JoinHandle<()>,
}

impl Setup {
    async fn new() -> Setup {
        Setup::with(ConnectTiming::default()).await
    }

    async fn with(timing: ConnectTiming) -> Setup {
        let pool = common::test_db().await;
        let mut state = common::state(pool.clone());
        state.connect_timing = timing;
        let router = router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let closing = {
            let state = state.clone();
            async move { state.close_sockets().await }
        };
        let server = tokio::spawn(serve(
            listener,
            router.clone(),
            async move {
                let _ = stopped.await;
            },
            closing,
            Duration::from_secs(60),
            Duration::from_secs(60),
        ));
        let ann = add_user(&pool, "ann", false, &[]).await;
        Setup {
            pool,
            state,
            router,
            address,
            ann,
            stop: Some(stop),
            server,
        }
    }

    /// A system of Ann's, and what its machine sends as `Authorization`.
    async fn system(&self, name: &str) -> (SystemId, String) {
        let system = add_system(&self.pool, self.ann, name).await;
        let (credential, _, state) = enrol(&self.pool, system).await;
        assert_eq!(state, State::Active);
        (system, with_credential(&credential))
    }

    /// The same for a machine that is to replace the one `system` has.
    async fn pending(&self, system: SystemId) -> (CredentialId, String) {
        let (credential, id, state) = enrol(&self.pool, system).await;
        assert_eq!(state, State::Pending);
        (id, with_credential(&credential))
    }

    async fn machine(&self, authorization: &str, name: &str) -> Machine {
        Machine::connect(self.address, authorization, stand_in(name)).await
    }

    async fn ann(&self) -> Client {
        Client::signed_in(&self.router, &self.pool, self.ann).await
    }

    async fn disconnect(&self, system: SystemId) {
        let path = format!("/api/systems/{}/disconnect", system.0);
        let reply = self.ann().await.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    /// What 1c does once a new machine has proved to work.
    async fn activate(&self, system: SystemId, credential: CredentialId) {
        let mut tx = self.pool.begin().await.unwrap();
        assert!(systems::activate(&mut tx, credential).await.unwrap());
        tx.commit().await.unwrap();
        self.state.hub.activate(system, credential);
    }

    async fn finish(self) {
        self.server.abort();
        let _ = self.server.await;
        common::drop_test_db(self.pool).await;
    }
}

/// The name of the machine behind `client`.
async fn name(client: Result<AgentClient, ApiError>) -> String {
    let client = client.unwrap_or_else(|error| panic!("{error:?}"));
    soon(client.health()).await.unwrap().version
}

fn assert_not_connected(client: Result<AgentClient, ApiError>) {
    let Err(ApiError::Unavailable(message)) = client else {
        panic!("connected, or another error")
    };
    assert_eq!(message, "the system is not connected");
}

fn spec(command: &[&str]) -> ExecSpec {
    ExecSpec {
        cmd: command.iter().map(|part| part.to_string()).collect(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_answers_through_the_connection() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, authorization) = setup.system("box").await;
    let (other, _) = setup.system("other").await;
    let ann = setup.ann().await;
    let connected = async || {
        let shown = ann.get("/api/systems").await.json();
        [0, 1].map(|i| shown[i]["connected"].as_bool().unwrap())
    };
    assert_eq!(connected().await, [false, false]);
    assert_not_connected(hub.agent(system));

    let machine = setup.machine(&authorization, "one").await;

    assert_eq!(connected().await, [true, false]);
    let agent = hub.agent(system).unwrap();
    assert_eq!(soon(agent.health()).await.unwrap().version, "one");
    let done = soon(agent.exec(&spec(&["echo", "hi"]), 1000)).await;
    assert_eq!(done.unwrap().stdout, br#"["echo","hi"]"#);
    let mut terminal = soon(agent.attach(&spec(&["bash"]), 80, 24)).await.unwrap();
    soon(terminal.input.send(Bytes::from("typed")))
        .await
        .unwrap();
    let shown = soon(terminal.output.next()).await.unwrap();
    assert_eq!(shown, Output::Data(Bytes::from("typed")));
    assert_not_connected(hub.agent(other));
    assert_not_connected(hub.pending_agent(system));

    drop(machine);
    until(|| !hub.is_connected(system)).await;
    assert_eq!(connected().await, [false, false]);
    assert_not_connected(hub.agent(system));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn newer_connection_replaces_the_older() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    let mut old = setup.machine(&authorization, "old").await;

    let new = setup.machine(&authorization, "new").await;

    // The new one counts from its welcome on, whatever has become of the old.
    assert_eq!(name(setup.state.hub.agent(system)).await, "new");
    assert_eq!(shown(&old.closed().await), ENDED);
    assert!(new.is_connected());
    assert_eq!(name(setup.state.hub.agent(system)).await, "new");

    setup.finish().await;
}

/// Registers a connection that is not a WebSocket.
fn register(hub: &Hub, caller: Caller, name: &str) -> Option<Registration> {
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let live = hub.register(caller, wire(stand_in(name)), token).ok()?;
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    Some(live)
}

/// A machine of a new system of `owner`.
fn caller(owner: Uuid, state: State) -> Caller {
    Caller {
        owner,
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state,
    }
}

#[tokio::test]
async fn old_registration_ending_late_does_not_remove_the_new() {
    let hub = Hub::default();
    let machine = caller(Uuid::new_v4(), State::Active);
    let old = register(&hub, machine, "old").unwrap();
    let new = register(&hub, machine, "new").unwrap();
    soon(old.ended()).await;

    drop(old);

    assert_eq!(name(hub.agent(machine.system)).await, "new");
    drop(new);
    assert!(!hub.is_connected(machine.system));
    assert_not_connected(hub.agent(machine.system));
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_closes_the_connection_within_a_second() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, authorization) = setup.system("box").await;
    let (other, others) = setup.system("other").await;
    let (_, pending) = setup.pending(system).await;
    let mut machine = setup.machine(&authorization, "one").await;
    let mut waiting = setup.machine(&pending, "waiting").await;
    let bystander = setup.machine(&others, "other").await;
    let agent = hub.agent(system).unwrap();
    let mut terminal = soon(agent.attach(&spec(&["bash"]), 80, 24)).await.unwrap();

    setup.disconnect(system).await;

    let revoked = Instant::now();
    assert!(!hub.is_connected(system));
    assert_not_connected(hub.agent(system));
    assert_not_connected(hub.pending_agent(system));
    // Nor for who asked before.
    assert_eq!(soon(agent.health()).await, Err(AgentError::NotConnected));
    assert!(soon(terminal.output.next()).await.is_err());
    assert_eq!(shown(&machine.closed().await), ENDED);
    assert_eq!(shown(&waiting.closed().await), ENDED);
    assert!(revoked.elapsed() < Duration::from_secs(1));
    let again = try_dial(setup.address, &authorization).await;
    assert_eq!(again.err(), Some(401));
    assert!(bystander.is_connected());
    assert_eq!(name(hub.agent(other)).await, "other");

    setup.finish().await;
}

/// The client hangs up just when its change is being saved.
#[tokio::test(flavor = "multi_thread")]
async fn revoking_closes_the_connection_even_if_nobody_waits_for_the_answer() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    let mut machine = setup.machine(&authorization, "one").await;
    // The commit waits for a lock that the test holds.
    for sql in [
        "CREATE FUNCTION wait() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM 1 FROM gate FOR UPDATE; RETURN NULL; END $$",
        "CREATE TABLE gate AS SELECT 1 AS one",
        "CREATE CONSTRAINT TRIGGER slow_commit AFTER UPDATE ON credentials
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION wait()",
    ] {
        sqlx::query(sql).execute(&setup.pool).await.unwrap();
    }
    let mut gate = setup.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM gate FOR UPDATE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let holder = common::process_id(&mut gate).await;
    let ann = setup.ann().await;
    let path = format!("/api/systems/{}/disconnect", system.0);

    tokio::select! {
        _ = ann.send(Method::POST, &path, None) => panic!("it did not wait"),
        () = common::wait_for_blocked(&setup.pool, holder, 1) => {}
    }
    assert!(setup.state.hub.is_connected(system));
    gate.rollback().await.unwrap();

    assert_eq!(shown(&machine.closed().await), ENDED);
    assert!(!setup.state.hub.is_connected(system));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revocation_during_the_handshake_wins() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    let mut socket = dial(setup.address, &authorization).await;
    // It is let in, and says nothing yet.
    setup.disconnect(system).await;

    socket.send(hello(AGENT_TOKEN)).await.unwrap();

    let first = soon(futures_util::StreamExt::next(&mut socket)).await;
    let Some(Ok(Message::Close(Some(frame)))) = first else {
        panic!("{first:?}")
    };
    assert_eq!(u16::from(frame.code), 1000);
    until(|| !setup.state.hub.is_connected(system)).await;

    setup.finish().await;
}

/// The state is read again only once the hub has the connection. Otherwise a
/// revocation between the two would be seen by neither.
#[tokio::test(flavor = "multi_thread")]
async fn the_state_is_read_again_after_registering() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    let mut socket = dial(setup.address, &authorization).await;
    let mut hold = setup.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credentials IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = common::process_id(&mut hold).await;

    socket.send(hello(AGENT_TOKEN)).await.unwrap();
    common::wait_for_blocked(&setup.pool, holder, 1).await;

    // Its door is still closed, so for others it is not there yet.
    assert_eq!(setup.state.hub.shut(system), Some(Shut::Unknown));
    assert!(!setup.state.hub.is_connected(system));
    hold.rollback().await.unwrap();

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_closes_every_connection_of_the_user() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let admin = Client::signed_in(&setup.router, &setup.pool, root).await;
    let path = format!("/api/users/{}/blocked", setup.ann);
    let block = async |blocked: bool| {
        let body = json!({ "blocked": blocked });
        let reply = admin.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    };
    let (one, first) = setup.system("one").await;
    let (_, second) = setup.system("two").await;
    let (_, waiting) = setup.pending(one).await;
    let (_, third) = setup.system("three").await;
    let bobs = add_system(&setup.pool, bob, "box").await;
    let (credential, ..) = enrol(&setup.pool, bobs).await;
    let bobs_machine = setup.machine(&with_credential(&credential), "bob").await;
    let mut machines = Vec::new();
    for authorization in [&first, &second, &waiting] {
        machines.push(setup.machine(authorization, "ann").await);
    }
    let mut in_between = dial(setup.address, &third).await;

    block(true).await;

    let blocked = Instant::now();
    assert!(!hub.is_connected(one));
    for machine in &mut machines {
        assert_eq!(shown(&machine.closed().await), ENDED);
    }
    assert!(blocked.elapsed() < Duration::from_secs(1));
    in_between.send(hello(AGENT_TOKEN)).await.unwrap();
    assert_eq!(shown(&closed(&mut in_between).await), ENDED);
    let again = try_dial(setup.address, &first).await;
    assert_eq!(again.err(), Some(401));
    assert!(bobs_machine.is_connected());
    assert_eq!(name(hub.agent(bobs)).await, "bob");

    // Nothing was revoked.
    block(false).await;
    let _machine = setup.machine(&first, "back").await;
    assert_eq!(name(hub.agent(one)).await, "back");

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_connection_is_never_used_for_the_owner() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, active) = setup.system("box").await;
    let (_, pending) = setup.pending(system).await;

    let _new = setup.machine(&pending, "new").await;

    let is_shown = async || {
        let systems = setup.ann().await.get("/api/systems").await.json();
        systems[0]["connected"].as_bool().unwrap()
    };
    assert!(!hub.is_connected(system));
    assert!(!is_shown().await);
    assert_not_connected(hub.agent(system));
    assert_eq!(name(hub.pending_agent(system)).await, "new");

    // Nor does it keep the active one out.
    let _old = setup.machine(&active, "old").await;
    assert!(is_shown().await);
    assert_eq!(name(hub.agent(system)).await, "old");
    assert_eq!(name(hub.pending_agent(system)).await, "new");

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn activation_moves_the_live_connection_over() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, active) = setup.system("box").await;
    let (credential, pending) = setup.pending(system).await;
    let mut old = setup.machine(&active, "old").await;
    let new = setup.machine(&pending, "new").await;
    let agent = hub.pending_agent(system).unwrap();
    assert_eq!(name(hub.agent_with(credential)).await, "new");

    setup.activate(system, credential).await;

    assert_eq!(name(hub.agent(system)).await, "new");
    assert_eq!(name(hub.agent_with(credential)).await, "new");
    assert_not_connected(hub.pending_agent(system));
    assert_eq!(shown(&old.closed().await), ENDED);
    assert!(new.is_connected());
    assert_eq!(name(Ok(agent)).await, "new");
    let again = try_dial(setup.address, &active).await;
    assert_eq!(again.err(), Some(401));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn activation_during_the_handshake_counts() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, _) = setup.system("box").await;
    let (credential, pending) = setup.pending(system).await;
    // Let in as pending.
    let socket = dial(setup.address, &pending).await;
    setup.activate(system, credential).await;

    let _new = Machine::on(socket, stand_in("new")).await;

    assert_eq!(name(hub.agent(system)).await, "new");
    assert_not_connected(hub.pending_agent(system));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_machine_is_reported_disconnected() {
    let dead_after = Duration::from_millis(500);
    let setup = Setup::with(ConnectTiming {
        mux: Timing {
            ping_every: Duration::from_millis(50),
            dead_after,
        },
        ..ConnectTiming::default()
    })
    .await;
    let hub = &setup.state.hub;
    let (system, authorization) = setup.system("box").await;
    let (other, others) = setup.system("other").await;
    let _talking = setup.machine(&others, "other").await;
    // It stays connected but does nothing any more.
    let mut socket = dial(setup.address, &authorization).await;
    let start = Instant::now();
    socket.send(hello(AGENT_TOKEN)).await.unwrap();
    until(|| hub.is_connected(system)).await;

    until(|| !hub.is_connected(system)).await;

    assert!(start.elapsed() >= dead_after);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(hub.is_connected(other));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_connector_cannot_name_another_system() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let bobs = add_system(&setup.pool, bob, "box").await;
    let (_, bobs_credential, _) = enrol(&setup.pool, bobs).await;
    let (system, authorization) = setup.system("box").await;
    let mut socket = dial(setup.address, &authorization).await;

    // Everything it could try to say who it is.
    let claim = json!({
        "version": 1,
        "agent_token": AGENT_TOKEN,
        "connector_version": bobs.0,
        "system": bobs.0,
        "system_id": bobs.0,
        "credential": bobs_credential.0,
        "owner": bob,
        "state": "active",
    });
    socket.send(Message::text(claim.to_string())).await.unwrap();

    until(|| hub.is_connected(system)).await;
    assert!(!hub.is_connected(bobs));
    assert_not_connected(hub.agent(bobs));
    assert_not_connected(hub.pending_agent(bobs));
    let bob = Client::signed_in(&setup.router, &setup.pool, bob).await;
    let shown = bob.get("/api/systems").await.json();
    assert_eq!(shown[0]["connected"], json!(false));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_version_is_told_to_update() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    // Another version may look quite different otherwise.
    for hello in [
        json!({ "version": 2, "agent_token": AGENT_TOKEN, "connector_version": "2" }),
        json!({ "version": 0, "token": [1, 2] }),
    ] {
        let mut socket = dial(setup.address, &authorization).await;
        socket.send(Message::text(hello.to_string())).await.unwrap();
        let end = closed(&mut socket).await;
        assert_eq!(shown(&end), Some((4001, "update the connector")));
        assert!(!setup.state.hub.is_connected(system));
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_first_message_ends_the_connection() {
    let setup = Setup::new().await;
    let (system, authorization) = setup.system("box").await;
    let token = "x".repeat(MAX_HELLO);
    let hello = |token: &str| {
        let hello = json!({ "version": 1, "agent_token": token, "connector_version": "1" });
        Message::text(hello.to_string())
    };
    for first in [
        Message::text(""),
        Message::text("[]"),
        Message::text(r#"{"version":1}"#),
        Message::binary(hello("token").into_data()),
        hello(&token),
        // It would end up in a header.
        hello("token\r\nHost: elsewhere"),
    ] {
        let mut socket = dial(setup.address, &authorization).await;
        socket.send(first).await.unwrap();
        let end = closed(&mut socket).await;
        assert_eq!(shown(&end), Some((1002, "the hello is not good")));
        assert!(!setup.state.hub.is_connected(system));
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hello_must_arrive_in_time() {
    assert_eq!(ConnectTiming::default().hello, Duration::from_secs(10));
    let limit = Duration::from_millis(300);
    let setup = Setup::with(ConnectTiming {
        hello: limit,
        ..ConnectTiming::default()
    })
    .await;
    let (_, authorization) = setup.system("box").await;
    let mut quiet = dial(setup.address, &authorization).await;
    let mut chatty = dial(setup.address, &authorization).await;
    let start = Instant::now();

    let chatting = async {
        loop {
            // Other messages buy no time.
            if chatty.send(Message::Ping(Bytes::new())).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (end, ()) = tokio::join!(closed(&mut quiet), soon(chatting));

    assert_eq!(shown(&end), Some((1002, "no hello in time")));
    assert!(start.elapsed() >= limit / 2);
    assert!(start.elapsed() < Duration::from_secs(5));

    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_has_two_connections_at_most() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, active) = setup.system("box").await;
    let (_, second) = setup.pending(system).await;
    let (_, third) = setup.pending(system).await;
    let one = setup.machine(&active, "one").await;
    let two = setup.machine(&second, "two").await;

    let mut socket = dial(setup.address, &third).await;
    socket.send(hello(AGENT_TOKEN)).await.unwrap();

    assert_eq!(shown(&closed(&mut socket).await), FULL);
    assert!(one.is_connected() && two.is_connected());
    assert_eq!(name(hub.pending_agent(system)).await, "two");
    // The place is free again when its connection has ended.
    drop(two);
    until(|| hub.pending_agent(system).is_err()).await;
    let _three = setup.machine(&third, "three").await;
    assert_eq!(name(hub.pending_agent(system)).await, "three");

    setup.finish().await;
}

/// A credential that was revoked a moment ago does not push out its successor.
#[tokio::test]
async fn an_active_connection_is_replaced_only_by_its_own_credential() {
    let hub = Hub::default();
    let current = caller(Uuid::new_v4(), State::Active);
    let _current = register(&hub, current, "current").unwrap();
    let stale = Caller {
        credential: CredentialId(Uuid::new_v4()),
        ..current
    };
    assert!(register(&hub, stale, "stale").is_none());
    assert_eq!(name(hub.agent(current.system)).await, "current");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_has_fifty_connections_at_most() {
    let setup = Setup::new().await;
    let hub = &setup.state.hub;
    let (system, authorization) = setup.system("box").await;
    let callers: Vec<Caller> = (0..50).map(|_| caller(setup.ann, State::Active)).collect();
    let mut live: Vec<Registration> = callers
        .iter()
        .map(|caller| register(hub, *caller, "many").unwrap())
        .collect();

    let mut socket = dial(setup.address, &authorization).await;
    socket.send(hello(AGENT_TOKEN)).await.unwrap();
    assert_eq!(shown(&closed(&mut socket).await), FULL);
    assert!(!hub.is_connected(system));
    // Others are not affected, and replacing one is no new one.
    assert!(register(hub, caller(Uuid::new_v4(), State::Active), "bob").is_some());
    live.push(register(hub, callers[0], "again").unwrap());

    live.truncate(49);
    let _machine = setup.machine(&authorization, "one").await;
    assert_eq!(name(hub.agent(system)).await, "one");

    setup.finish().await;
}

/// Activating one credential revokes the others, pending ones too.
#[tokio::test]
async fn activation_ends_the_connection_of_another_pending_credential() {
    let hub = Hub::default();
    let pending = caller(Uuid::new_v4(), State::Pending);
    let other = caller(pending.owner, State::Pending);
    let ended = register(&hub, pending, "pending").unwrap();
    let _other = register(&hub, other, "other").unwrap();

    // Its machine is not connected.
    hub.activate(pending.system, CredentialId(Uuid::new_v4()));

    soon(ended.ended()).await;
    assert_not_connected(hub.pending_agent(pending.system));
    assert_eq!(name(hub.pending_agent(other.system)).await, "other");
}

#[tokio::test]
async fn disconnect_ends_the_connection_of_one_credential() {
    let hub = Hub::default();
    let active = caller(Uuid::new_v4(), State::Active);
    let pending = Caller {
        credential: CredentialId(Uuid::new_v4()),
        state: State::Pending,
        ..active
    };
    let _active = register(&hub, active, "active").unwrap();
    let ended = register(&hub, pending, "pending").unwrap();

    hub.disconnect(pending.credential);

    soon(ended.ended()).await;
    assert_not_connected(hub.pending_agent(active.system));
    assert_eq!(name(hub.agent(active.system)).await, "active");
}

#[tokio::test(flavor = "multi_thread")]
async fn last_seen_goes_on_while_a_machine_is_connected() {
    assert_eq!(ConnectTiming::default().seen_every, Duration::from_secs(60));
    let setup = Setup::with(ConnectTiming {
        seen_every: Duration::from_millis(30),
        ..ConnectTiming::default()
    })
    .await;
    let (_, authorization) = setup.system("box").await;
    let _machine = setup.machine(&authorization, "one").await;
    let last_seen = async || -> DateTime<Utc> {
        let seen = sqlx::query_scalar("SELECT last_seen_at FROM credentials");
        seen.fetch_one(&setup.pool).await.unwrap()
    };
    let long_ago = Utc::now() - chrono::TimeDelta::hours(1);
    sqlx::query("UPDATE credentials SET last_seen_at = $1")
        .bind(long_ago)
        .execute(&setup.pool)
        .await
        .unwrap();

    let noted = soon(async {
        loop {
            let seen = last_seen().await;
            if (Utc::now() - seen).num_minutes() < 1 {
                break seen;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;

    // But at most once a minute.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(last_seen().await, noted);

    setup.finish().await;
}

/// So it is let in again, whatever others at its address did meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_credential_stays_good_while_its_machine_is_connected() {
    let seen_every = Duration::from_millis(500);
    let setup = Setup::with(ConnectTiming {
        seen_every,
        ..ConnectTiming::default()
    })
    .await;
    let (_, authorization) = setup.system("box").await;
    let _machine = setup.machine(&authorization, "one").await;
    let home = "127.0.0.1";
    // It is taken for bad, as if the hour were over: with a token that is not.
    let credential = authorization.strip_prefix("Triple-C ").unwrap();
    let bad = with_token(&new_credential(), credential);
    let refused = connect(&setup.router, home, &bad).await.status;
    assert_eq!(refused, StatusCode::UNAUTHORIZED);
    for _ in 0..29 {
        let bad = with_credential(&new_credential());
        connect(&setup.router, home, &bad).await;
    }
    let status = async || connect(&setup.router, home, &authorization).await.status;
    assert_eq!(status().await, StatusCode::TOO_MANY_REQUESTS);

    tokio::time::sleep(2 * seen_every).await;

    assert_eq!(status().await, common::enrol::ADMITTED);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_connections_with_1001() {
    let goodbye = Duration::from_millis(300);
    let mut setup = Setup::with(ConnectTiming {
        goodbye,
        ..ConnectTiming::default()
    })
    .await;
    let (_, one) = setup.system("one").await;
    let (_, two) = setup.system("two").await;
    let (deaf_system, three) = setup.system("three").await;
    let mut machine = setup.machine(&one, "one").await;
    let mut in_between = dial(setup.address, &two).await;
    // This one never answers the goodbye.
    let mut deaf = dial(setup.address, &three).await;
    deaf.send(hello(AGENT_TOKEN)).await.unwrap();
    until(|| setup.state.hub.is_connected(deaf_system)).await;
    assert!(!setup.state.stopping.is_cancelled());

    let start = Instant::now();
    setup.stop.take().unwrap().send(()).unwrap();
    soon(&mut setup.server).await.unwrap();

    // Said before `serve` returned, and so before the process ends.
    assert!(start.elapsed() >= goodbye);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(setup.state.stopping.is_cancelled());
    assert!(!setup.state.hub.is_connected(deaf_system));
    assert_eq!(shown(&machine.closed().await), STOPPING);
    assert_eq!(shown(&closed(&mut in_between).await), STOPPING);
    assert_eq!(shown(&closed(&mut deaf).await), STOPPING);

    common::drop_test_db(setup.pool).await;
}

/// Whether the service has closed this connection, whatever it sent before.
async fn is_over(socket: &Socket) -> bool {
    let stream = socket.get_ref();
    let mut waste = [0; 1024];
    loop {
        match stream.try_read(&mut waste) {
            Ok(1..) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return false,
            _ => return true,
        }
    }
}

/// The hub forgets a connection at once, and the machine may keep it: what it
/// takes has to count until it is closed. And whoever has too many of them
/// still gets a new one in.
#[tokio::test(flavor = "multi_thread")]
async fn connections_that_were_replaced_count_until_they_are_closed() {
    let setup = Setup::new().await;
    let mut systems = Vec::new();
    for n in 0..8 {
        systems.push(setup.system(&format!("box {n}")).await);
    }
    let mut open = Vec::new();
    for _ in 0..9 {
        for (_, authorization) in &systems {
            let mut socket = dial(setup.address, authorization).await;
            socket.send(hello(AGENT_TOKEN)).await.unwrap();
            let first = soon(futures_util::StreamExt::next(&mut socket)).await;
            assert!(matches!(first, Some(Ok(Message::Text(_)))), "{first:?}");
            open.push(socket);
        }
    }
    let mut left = 0;
    for socket in &open {
        left += usize::from(!is_over(socket).await);
    }
    assert!(open.len() > MOST_PER_USER);
    assert!(left <= MOST_PER_USER, "{left}");
    for (system, _) in systems {
        assert!(setup.state.hub.is_connected(system));
    }
    setup.finish().await;
}

/// A machine calls again when it has lost its connection, which the service may
/// not know yet. That is no reason to keep it out, however many others there
/// are, as long as there is room without the lost one.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_of_a_user_with_all_connections_can_come_back() {
    let setup = Setup::new().await;
    let mut open = Vec::new();
    let mut first = None;
    for n in 0..MOST_PER_USER {
        let (system, authorization) = setup.system(&format!("box {n}")).await;
        open.push(setup.machine(&authorization, "old").await);
        first.get_or_insert((system, authorization));
    }
    let (system, authorization) = first.unwrap();
    let _back = setup.machine(&authorization, "back").await;
    assert_eq!(name(setup.state.hub.agent(system)).await, "back");
    assert!(open[1..].iter().all(Machine::is_connected));

    // One more is too many, and nobody makes room for it.
    let (_, another) = setup.system("one more").await;
    let mut socket = dial(setup.address, &another).await;
    socket.send(hello(AGENT_TOKEN)).await.unwrap();
    assert_eq!(shown(&closed(&mut socket).await), FULL);
    assert!(open[1..].iter().all(Machine::is_connected));
    setup.finish().await;
}

/// They take the places of requests, and nobody has said who is there.
#[tokio::test(flavor = "multi_thread")]
async fn only_so_many_connections_wait_for_a_hello() {
    let setup = Setup::new().await;
    let mut open = Vec::new();
    for user in 0..=MOST_WAITING / MOST_WAITING_PER_USER {
        let owner = add_user(&setup.pool, &format!("user {user}"), false, &[]).await;
        let mut let_in = 0;
        for n in 0..=MOST_WAITING_PER_USER / MOST_WAITING_PER_CREDENTIAL {
            let system = add_system(&setup.pool, owner, &format!("box {n}")).await;
            let (credential, ..) = enrol(&setup.pool, system).await;
            let authorization = with_credential(&credential);
            for attempt in 0..=MOST_WAITING_PER_CREDENTIAL {
                match try_dial(setup.address, &authorization).await {
                    Ok(socket) => {
                        assert!(attempt < MOST_WAITING_PER_CREDENTIAL);
                        open.push(socket);
                        let_in += 1;
                    }
                    Err(status) => assert_eq!(status, 429),
                }
            }
        }
        let is_full = user == MOST_WAITING / MOST_WAITING_PER_USER;
        assert_eq!(let_in, if is_full { 0 } else { MOST_WAITING_PER_USER });
    }
    assert_eq!(open.len(), MOST_WAITING);

    // Whoever says hello, or goes, makes room.
    let (_, authorization) = setup.system("box").await;
    assert_eq!(
        try_dial(setup.address, &authorization).await.err(),
        Some(429)
    );
    let mut first = open.swap_remove(0);
    first.send(hello(AGENT_TOKEN)).await.unwrap();
    soon(futures_util::StreamExt::next(&mut first))
        .await
        .unwrap()
        .unwrap();
    let another = try_dial(setup.address, &authorization).await;
    assert!(another.is_ok());
    setup.finish().await;
}
