//! The service's way to a real agent.

use std::path::PathBuf;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use tokio::net::{TcpListener, TcpStream};
use triple_c_agent::Config;
use triple_c_web::agent::{AgentClient, AgentToken, Attached, Output};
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
    // Nothing here is updated first.
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), registration)
}

/// The addresses that programs hand to the page whose terminal this is, with all
/// that it shows until there are `most`, or nothing more comes for `quiet`. Of what
/// comes before the first only the end is kept.
#[allow(dead_code)]
pub async fn pages(page: &mut Attached, most: usize, quiet: Duration) -> (Vec<String>, Vec<u8>) {
    let (mut found, mut all) = (Vec::new(), Vec::new());
    while found.len() < most {
        let Ok(Ok(Output::Data(piece))) = tokio::time::timeout(quiet, page.output.next()).await
        else {
            break;
        };
        all.extend_from_slice(&piece);
        let text = String::from_utf8_lossy(&all);
        if !text.contains("\x1b]7777;") {
            // Or a terminal that prints without end would be read again and again.
            all.drain(..all.len().saturating_sub(1 << 16));
            continue;
        }
        let asked = text.split("\x1b]7777;open;").skip(1);
        let whole = asked.filter_map(|one| one.split_once(";end\x07"));
        let addresses = whole.map(|(address, _)| STANDARD.decode(address).unwrap());
        found = addresses
            .map(|one| String::from_utf8(one).unwrap())
            .collect();
    }
    (found, all)
}
