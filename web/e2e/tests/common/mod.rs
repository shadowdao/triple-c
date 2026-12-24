//! The service's way to a real agent.

use std::path::PathBuf;

use tokio::net::{TcpListener, TcpStream};
use triple_c_agent::Config;
use triple_c_web::agent::{AgentClient, AgentToken};
use triple_c_web::hub::{Hub, Registration};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

#[path = "../../../server/tests/common/machine.rs"]
pub mod machine;

use machine::{agent, wire, AGENT_TOKEN};

/// The agent on a port of its own, and the service's way to it: a stream of the
/// connection, which a connector joins to that port. The connection is there
/// until the registration is dropped.
pub async fn connect(agent_token: &str) -> (AgentClient, Registration) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Config {
        token: AGENT_TOKEN.into(),
        default_cwd: PathBuf::from("/"),
        // The image has a UTF-8 locale too. Without one tmux prints no tabs.
        base_env: vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("LANG".into(), "C.UTF-8".into()),
        ],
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
