//! The service's client for the agent, against the real `triple-c-agent`.

use std::path::PathBuf;

use bytes::Bytes;
use tokio::net::{TcpListener, TcpStream};
use triple_c_agent::Config;
use triple_c_web::agent::{AgentClient, AgentError, AgentToken, ExecSpec, Output, TerminalOutput};
use triple_c_web::hub::{Hub, Registration};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

#[path = "../../server/tests/common/machine.rs"]
mod machine;

use machine::{agent, soon, wire, AGENT_TOKEN};

/// The agent on a port of its own, and the service's way to it: a stream of the
/// connection, which a connector joins to that port. The connection is there
/// until the registration is dropped.
async fn connect(agent_token: &str) -> (AgentClient, Registration) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Config {
        token: AGENT_TOKEN.into(),
        default_cwd: PathBuf::from("/"),
        base_env: vec![("PATH".into(), std::env::var_os("PATH").unwrap())],
        ..Config::from_process(AGENT_TOKEN.into()).unwrap()
    };
    tokio::spawn(triple_c_agent::serve(listener, config));
    let connector = agent(move |mut stream| async move {
        let mut agent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
    });
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let hub = Hub::default();
    let token = AgentToken::new(agent_token).unwrap();
    let registration = hub.register(caller, wire(connector), token).unwrap();
    (hub.agent(caller.system).unwrap(), registration)
}

/// `script` for a shell. It runs as whoever runs the tests: the agent is not
/// root here, and then takes no other user.
fn shell(script: &str) -> ExecSpec {
    let id = std::process::Command::new("id").arg("-un").output();
    ExecSpec {
        cmd: vec!["sh".into(), "-c".into(), script.into()],
        user: String::from_utf8(id.unwrap().stdout).unwrap().trim().into(),
        working_dir: Some("/tmp".into()),
        env: vec!["GREETING=hello".into(), "TERM=dumb".into()],
    }
}

/// Reads until `text` was shown.
async fn shows(output: &mut TerminalOutput, text: &str) {
    let mut shown = String::new();
    while !shown.contains(text) {
        match soon(output.next()).await {
            Ok(Output::Data(data)) => shown += &String::from_utf8_lossy(&data),
            other => panic!("{other:?} after {shown:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_answers_through_the_connection() {
    let (client, _live) = connect(AGENT_TOKEN).await;

    let health = soon(client.health()).await.unwrap();
    assert_eq!(health.protocol, 1);

    let script = "echo $GREETING; pwd; echo oops >&2; exit 5";
    let done = soon(client.exec(&shell(script), 1000)).await.unwrap();
    assert_eq!(done.stdout, b"hello\n/tmp\n");
    assert_eq!(done.stderr, b"oops\n");
    assert_eq!(done.exit_code, 5);

    // As much as is allowed, and more.
    let print = |count: usize| shell(&format!("head -c {count} /dev/zero"));
    let done = soon(client.exec(&print(1000), 1000)).await.unwrap();
    assert_eq!(done.stdout.len(), 1000);
    let done = soon(client.exec(&print(1001), 1000)).await;
    assert_eq!(done, Err(AgentError::TooMuchOutput));

    let mut nobody = shell("true");
    nobody.cmd = vec!["no-such-program".into()];
    let done = soon(client.exec(&nobody, 1000)).await.unwrap();
    assert_eq!(done.exit_code, 127);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_works_through_the_connection() {
    let (client, _live) = connect(AGENT_TOKEN).await;
    let script = "stty size; while read line; do
        case $line in size) stty size;; end) exit 7;; *) echo \"[$line]\";; esac; done";

    let mut terminal = soon(client.attach(&shell(script), 91, 17)).await.unwrap();

    shows(&mut terminal.output, "17 91").await;
    let typed = Bytes::from("typed\n");
    soon(terminal.input.send(typed)).await.unwrap();
    shows(&mut terminal.output, "[typed]").await;
    soon(client.resize(&terminal.id, 100, 30)).await.unwrap();
    soon(terminal.input.send(Bytes::from("size\n")))
        .await
        .unwrap();
    shows(&mut terminal.output, "30 100").await;
    soon(terminal.input.send(Bytes::from("end\n")))
        .await
        .unwrap();
    let code = loop {
        match soon(terminal.output.next()).await.unwrap() {
            Output::Data(_) => {}
            Output::Ended(code) => break code,
        }
    };
    assert_eq!(code, 7);
    // There is nothing left to resize.
    let resized = soon(client.resize(&terminal.id, 100, 30)).await;
    assert!(matches!(resized, Err(AgentError::Refused(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_refuses_another_token() {
    let (client, _live) = connect("another-token-0123456789-0123456789").await;
    let refused = Err(AgentError::Refused(401));
    assert_eq!(soon(client.exec(&shell("true"), 10)).await, refused);
    let attached = soon(client.attach(&shell("true"), 80, 24)).await;
    assert_eq!(attached.err(), Some(AgentError::Refused(401)));
}
