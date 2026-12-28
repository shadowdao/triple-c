//! All the systems that a service can have, when it is started again or they
//! have lost it.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use rustix::process::{getrlimit, setrlimit, Resource};
use sqlx::PgPool;
use tokio::runtime::Runtime;
use tokio::sync::Mutex;
use triple_c_web::hub::{MOST_CONNECTIONS, MOST_PER_USER};
use triple_c_web::systems::{self, SystemId};
use uuid::Uuid;

mod common;

use common::{setup, Connector, Machine, Setup, Timing};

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

/// Every end of every connection is open in this process: more than the 1024
/// files that are usual.
fn allow_many_files() {
    let mut limit = getrlimit(Resource::Nofile);
    let enough = 8192.min(limit.maximum.unwrap_or(u64::MAX));
    if limit.current.is_some_and(|current| current < enough) {
        limit.current = Some(enough);
        setrlimit(Resource::Nofile, limit).unwrap();
    }
}

/// The two tests need much of the machine, and measure time.
static ALONE: Mutex<()> = Mutex::const_new(());

/// The threads of the systems, which have computers of their own. On those of the service
/// 300 attempts stood in line before each of its steps. With little time from the machine a
/// step of theirs then took longer than they wait, they began anew, and nobody ever got in.
static SYSTEMS: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().unwrap());

/// The service with as many systems as it can have connected.
struct All {
    s: Setup,
    systems: Vec<SystemId>,
    machines: Vec<Machine>,
}

impl All {
    async fn new() -> All {
        allow_many_files();
        let s = setup().await;
        let url = format!("wss://localhost:{}/connect", s.relay.port);
        let mut systems = Vec::new();
        let mut machines = Vec::new();
        for user in 0..MOST_CONNECTIONS / MOST_PER_USER {
            let owner = add_user(&s.service.pool, &format!("user {user}")).await;
            for n in 0..MOST_PER_USER {
                let name = format!("box {n}");
                let (system, token) = add_system(&s.service.pool, owner, &name).await;
                let ca = Some(s.relay.ca.as_str());
                systems.push(system);
                machines.push(Machine::new(&url, ca, s.agent.address, &token));
            }
        }
        assert_eq!(systems.len(), MOST_CONNECTIONS);
        All {
            s,
            systems,
            machines,
        }
    }

    fn start(&self, timing: Timing) -> Vec<Connector> {
        let _theirs = SYSTEMS.enter();
        let machines = self.machines.iter();
        machines.map(|machine| machine.start(timing)).collect()
    }

    fn connected(&self) -> usize {
        let hub = self.s.service.state().hub;
        let systems = self.systems.iter();
        systems.filter(|system| hub.is_connected(**system)).count()
    }

    /// How long until all but one in twenty are there, and until all are.
    async fn all_connected(&self) -> (Duration, Duration) {
        let start = Instant::now();
        let mut most = None;
        loop {
            let count = self.connected();
            if count >= self.systems.len() * 95 / 100 {
                most.get_or_insert(start.elapsed());
            }
            if count == self.systems.len() {
                return (most.unwrap(), start.elapsed());
            }
            assert!(
                start.elapsed() < Duration::from_secs(90),
                "only {count} are back"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// They all come at once, and all from one address. There is room for only a
/// few that have not said hello, and a limit on how many come in a second: they
/// are told to come again soon, and do.
#[tokio::test(flavor = "multi_thread")]
async fn all_systems_are_back_soon_after_a_restart() {
    let _alone = ALONE.lock().await;
    let all = All::new().await;
    let s = &all.s;

    // As the program has it, with its real waits.
    let _connectors = all.start(Timing::default());
    let first = all.all_connected().await;
    let before = s.relay.accepted();
    s.service.stop().await;
    s.service.run(triple_c_mux::Timing::default()).await;
    s.relay.lead_to(s.service.address());
    let again = all.all_connected().await;

    let attempts = s.relay.accepted() - before;
    eprintln!("95 % and all: {first:?}, after a restart {again:?} with {attempts} attempts");
    let (most, everyone) = (Duration::from_secs(20), Duration::from_secs(45));
    assert!(again.0 < most.max(2 * first.0), "{first:?} {again:?}");
    assert!(again.1 < everyone.max(2 * first.1), "{first:?} {again:?}");
    all.s.service.remove().await;
}

/// Their network goes silent, and each owner has as many as one can. What the
/// service still holds for the lost ones must not keep the same systems out.
#[tokio::test(flavor = "multi_thread")]
async fn all_systems_are_back_soon_after_a_silent_network() {
    let _alone = ALONE.lock().await;
    let all = All::new().await;
    let s = &all.s;
    // Both notice sooner than the program would. The waits are the real ones.
    // Much less, and on a machine that is short of time every connection is
    // dead before it is let in: nobody ever comes back.
    let mux = triple_c_mux::Timing {
        ping_every: Duration::from_secs(1),
        dead_after: Duration::from_secs(20),
    };
    s.service.stop().await;
    s.service.run(mux).await;
    s.relay.lead_to(s.service.address());
    let _connectors = all.start(Timing {
        mux,
        ..Timing::default()
    });
    // How long it takes on this machine when nothing is in the way.
    let first = all.all_connected().await;
    // Until all pings have been on their way once.
    tokio::time::sleep(mux.ping_every).await;

    let before = s.relay.accepted();
    s.relay.stall();
    // Those who come back sooner replace what was lost, which is as good.
    tokio::time::sleep(mux.dead_after + 2 * mux.ping_every).await;
    let again = all.all_connected().await;

    let attempts = s.relay.accepted() - before;
    assert!(attempts >= all.systems.len(), "{attempts}");
    eprintln!("95 % and all: {first:?}, after a silent network {again:?} with {attempts} attempts");
    assert!(
        again.1 < Duration::from_secs(10).max(2 * first.1),
        "{first:?} {again:?}"
    );
    all.s.service.remove().await;
}
