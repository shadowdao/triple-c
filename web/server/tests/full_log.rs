//! What the log says when the service is full. In a test binary of its own,
//! which has the whole process's log to itself.

use std::time::Duration;

use tracing::Level;
use triple_c_web::agent::{AgentClient, AgentError, AgentToken};
use triple_c_web::hub::{Hub, Registration, MOST_TERMINALS, MOST_TERMINALS_PER_USER};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

mod common;

use common::log::Log;
use common::machine::{stand_in, wire, AGENT_TOKEN};

fn system(hub: &Hub) -> (AgentClient, Registration) {
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let live = hub.register(caller, wire(stand_in("one")), token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), live)
}

#[tokio::test(start_paused = true)]
async fn a_full_service_is_logged_at_most_once_a_minute() {
    let log = Log::capture(Level::INFO);
    let hub = Hub::default();
    let mut systems = Vec::new();
    let mut taken = Vec::new();
    while taken.len() < MOST_TERMINALS {
        let (agent, live) = system(&hub);
        for _ in 0..MOST_TERMINALS_PER_USER {
            taken.extend(agent.terminal_room());
        }
        // One user who has too much is no matter for the log.
        if systems.is_empty() {
            assert_eq!(agent.terminal_room().err(), Some(AgentError::Busy));
            assert_eq!(log.take(), "");
        }
        systems.push((agent, live));
    }
    log.take();
    tokio::time::sleep(Duration::from_secs(60)).await;

    let (another, _live) = system(&hub);
    let refuse = || {
        for _ in 0..10 {
            assert_eq!(another.terminal_room().err(), Some(AgentError::Full));
        }
    };
    refuse();
    tokio::time::sleep(Duration::from_secs(59)).await;
    refuse();
    let text = log.take();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("WARN"), "{text}");
    assert!(text.contains("the service is full"), "{text}");
    assert!(text.trim_end().ends_with("too many terminals"), "{text}");
    // What is short still goes through.
    another.health().await.unwrap();

    tokio::time::sleep(Duration::from_secs(1)).await;
    refuse();
    assert_eq!(log.take().lines().count(), 1);
}
