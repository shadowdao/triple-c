//! A service with one system in which the real `triple-c-move` puts copied projects: see
//! `mover.rs`. And what the tests of that ask of both.

use std::time::Duration;

use axum::http::{header, StatusCode};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use triple_c_web::activity;
use triple_c_web::moves::{self, MoveTiming};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

use super::enrol::{add_system, enrol, with_credential};
use super::machine::{soon, stand_in_router, Machine};
use super::mover::Mover;
use super::moves::App;
use super::terminals::Setup;
use super::{Client, Reply};

pub const FIRST: &[u8] = include_bytes!("../../../moves/samples/good-1.tar.gz");
pub const SECOND: &[u8] = include_bytes!("../../../moves/samples/good-2.tar.gz");
/// The move that the samples belong to.
pub const MOVE: &str = "00000000-0000-4000-8000-000000000001";
pub const PIECE: usize = 512 * 1024;

pub fn quick() -> MoveTiming {
    MoveTiming {
        look: Duration::from_millis(20),
        look_later: Duration::from_millis(20),
        // Long enough for Python to start on a slow machine.
        grace: Duration::from_secs(5),
        answer: Duration::from_secs(30),
        again: Duration::from_millis(20),
    }
}

pub struct World {
    pub setup: Setup,
    pub mover: Mover,
    pub system: SystemId,
    pub machine: Option<Machine>,
    pub client: Client,
    pub worker: Option<JoinHandle<()>>,
}

impl World {
    pub async fn new() -> World {
        World::with(quick()).await
    }

    pub async fn with(timing: MoveTiming) -> World {
        World::of(timing, false).await
    }

    /// Where the files of a project can come too, or cannot.
    pub async fn of(timing: MoveTiming, copies_files: bool) -> World {
        let setup = Setup::empty(|state| {
            state.move_timing = timing;
            state.copies_files = copies_files;
        })
        .await;
        let mover = Mover::new();
        let (system, machine) = connected(&setup, setup.ann, &mover).await;
        let client = setup.ann().await;
        let mut world = World {
            setup,
            mover,
            system,
            machine: Some(machine),
            client,
            worker: None,
        };
        world.work();
        world
    }

    /// Looks after moves from now on.
    pub fn work(&mut self) {
        let state = self.setup.state.clone();
        let stopping = state.stopping.clone();
        self.worker = Some(tokio::spawn(moves::run(state, stopping)));
    }

    pub async fn stop_working(&mut self) {
        let worker = self.worker.take().unwrap();
        worker.abort();
        let _ = worker.await;
    }

    /// How many bytes have come, as the owner sees it.
    pub async fn arrived(&self) -> usize {
        let list = ok(self.client.get(&self.path("")).await);
        list["moves"][0]["arrived"].as_u64().unwrap() as usize
    }

    /// The app of a new move, which gets the ID of the samples.
    pub async fn app(&self) -> App {
        let app = App::started(&self.setup.router, &self.client, self.system).await;
        let of = self.system.0;
        self.run(&format!(
            "UPDATE moves SET id = '{MOVE}' WHERE state = 'open' AND system_id = '{of}'"
        ))
        .await;
        app
    }

    /// The same, with its plan in the system.
    pub async fn begun(&self) -> App {
        let app = self.app().await;
        ok(app.plan().await);
        app
    }

    /// The same, with both bundles unpacked.
    pub async fn unpacked(&self) -> App {
        let app = self.begun().await;
        for (number, bundle) in [(1, FIRST), (2, SECOND)] {
            app.send_bundle(number, bundle, PIECE).await;
            accepted(app.unpack(number).await);
            let shown = app.rest().await;
            assert_eq!(shown["unpacked"], number, "{shown}");
        }
        app
    }

    pub async fn run(&self, sql: &str) {
        let sql = sqlx::AssertSqlSafe(sql.to_owned());
        sqlx::raw_sql(sql).execute(&self.setup.pool).await.unwrap();
    }

    pub async fn one(&self, what: &str) -> Value {
        let query = format!("SELECT to_jsonb({what}) FROM moves WHERE id = '{MOVE}'");
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(query));
        let found: Option<Value> = found.fetch_one(&self.setup.pool).await.unwrap();
        found.unwrap_or_default()
    }

    /// Waits until this holds for the move in the database.
    pub async fn until(&self, what: &str) {
        soon(async {
            while self.one(what).await != true {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    }

    pub fn path(&self, rest: &str) -> String {
        format!("/api/systems/{}/moves{rest}", self.system.0)
    }

    pub async fn log(&self) -> Vec<(String, String, Value)> {
        let rows = activity::list(&self.setup.pool, None, 200).await.unwrap();
        let rows = rows.into_iter().rev();
        rows.map(|row| (row.action, row.result, row.detail))
            .collect()
    }

    pub async fn finish(mut self) {
        self.stop_working().await;
        self.setup.finish().await;
    }
}

pub async fn connected(setup: &Setup, owner: Uuid, mover: &Mover) -> (SystemId, Machine) {
    let system = add_system(&setup.pool, owner, "box").await;
    let machine = connect(setup, system, mover).await;
    (system, machine)
}

pub async fn connect(setup: &Setup, system: SystemId, mover: &Mover) -> Machine {
    let (credential, ..) = enrol(&setup.pool, system).await;
    connect_with(setup, system, mover, &with_credential(&credential)).await
}

/// With what it had before, as after a restart.
pub async fn connect_with(
    setup: &Setup,
    system: SystemId,
    mover: &Mover,
    authorization: &str,
) -> Machine {
    let machine = Machine::connect(
        setup.address,
        authorization,
        mover.beside(stand_in_router("stand-in")),
    )
    .await;
    soon(async {
        while setup.state.hub.agent(system).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    machine
}

pub fn ok(reply: Reply) -> Value {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

pub fn accepted(reply: Reply) -> Value {
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    reply.json()
}

/// Refused with this status and code. Says when to try again, or 0.
pub fn refused(reply: &Reply, status: u16, code: &str) -> u64 {
    let text = reply.text();
    assert_eq!(
        (reply.status.as_u16(), &reply.json()["code"]),
        (status, &json!(code)),
        "{text}"
    );
    assert!(reply.json()["error"].as_str().unwrap().len() > 10, "{text}");
    let wait = reply.headers.get(header::RETRY_AFTER);
    wait.map_or(0, |wait| wait.to_str().unwrap().parse().unwrap())
}
