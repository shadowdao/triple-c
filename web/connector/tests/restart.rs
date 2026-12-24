//! All the systems that a service can have, when it is started again.

use std::time::{Duration, Instant};

use sqlx::PgPool;
use triple_c_web::hub::{MOST_CONNECTIONS, MOST_PER_USER};
use triple_c_web::systems::{self, SystemId};
use uuid::Uuid;

mod common;

use common::{setup, Machine, Timing};

/// A system of a new user's or of `owner`, and the token to enrol it.
async fn add_system(pool: &PgPool, owner: Uuid, name: &str) -> (SystemId, String) {
    let mut tx = pool.begin().await.unwrap();
    let system = systems::create(&mut tx, owner, name).await.unwrap().id;
    let token = systems::new_enrolment(&mut tx, system).await.unwrap();
    tx.commit().await.unwrap();
    (system, token.expose().into())
}

async fn add_user(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO users (id, issuer, subject, email, is_admin, groups)
         VALUES ($1, 'https://id.example.com', $2, $2 || '@example.com', false, '{}')",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// They all come at once, and all from one address. There is room for only a
/// few that have not said hello, and a limit on how many come in a second: they
/// are told to come again soon, and do.
#[tokio::test(flavor = "multi_thread")]
async fn all_systems_are_back_soon_after_a_restart() {
    let s = setup().await;
    let url = format!("wss://localhost:{}/connect", s.relay.port);
    let mut systems = Vec::new();
    let mut machines = Vec::new();
    for user in 0..MOST_CONNECTIONS / MOST_PER_USER {
        let owner = add_user(&s.service.pool, &format!("user {user}")).await;
        for n in 0..MOST_PER_USER {
            let (system, token) = add_system(&s.service.pool, owner, &format!("box {n}")).await;
            systems.push(system);
            machines.push(Machine::new(
                &url,
                Some(&s.relay.ca),
                s.agent.address,
                &token,
            ));
        }
    }
    assert_eq!(systems.len(), MOST_CONNECTIONS);
    // How long until all of them are there, and until all but one in twenty.
    let all_connected = async || {
        let start = Instant::now();
        let mut most = None;
        loop {
            let hub = s.service.state().hub;
            let count = systems.iter().filter(|s| hub.is_connected(**s)).count();
            if count >= systems.len() * 95 / 100 {
                most.get_or_insert(start.elapsed());
            }
            if count == systems.len() {
                return (most.unwrap(), start.elapsed());
            }
            assert!(
                start.elapsed() < Duration::from_secs(90),
                "only {count} are back"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    // As the program has it, with its real waits.
    let start = |machine: &Machine| machine.start(Timing::default());
    let _connectors: Vec<_> = machines.iter().map(start).collect();
    let first = all_connected().await;
    let before = s.relay.accepted();
    s.service.stop().await;
    s.service.run(triple_c_mux::Timing::default()).await;
    s.relay.lead_to(s.service.address());
    let again = all_connected().await;

    let attempts = s.relay.accepted() - before;
    eprintln!("95 % and all: {first:?}, after a restart {again:?} with {attempts} attempts");
    assert!(again.0 < Duration::from_secs(20), "{again:?}");
    assert!(again.1 < Duration::from_secs(45), "{again:?}");
    s.service.remove().await;
}
