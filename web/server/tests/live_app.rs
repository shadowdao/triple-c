//! A service for the desktop app's own test (`app/src-tauri/src/move_to_web/tests/whole.rs`),
//! which starts this program and talks to it: a word on a line of the input, an answer on a
//! line that begins with `>> `. It is the service as it runs, on a port of this machine, with
//! one system: the container `TCW_LIVE_CONTAINER`, whose agent is reached through
//! `docker exec`. It does nothing unless it is asked for.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use triple_c_web::jobs::JobTiming;
use triple_c_web::{moves, routes};

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{Agent, Machine, agent, reach};
use common::moves::new_code;
use common::service::{Place, Service};
use common::{Client, add_user, drop_test_db, state, test_db};

/// Each stream is one line into the container, where the real agent listens.
fn in_container(name: String) -> Agent {
    agent(move |stream| {
        let name = name.clone();
        async move {
            let mut line = tokio::process::Command::new("docker")
                .args(["exec", "-i", &name, "socat", "-", "TCP:127.0.0.1:47900"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (mut to, mut from) = (line.stdin.take().unwrap(), line.stdout.take().unwrap());
            let (mut read, mut write) = tokio::io::split(stream);
            let there = async {
                let _ = tokio::io::copy(&mut read, &mut to).await;
                // Its answer may still come.
                std::future::pending::<()>().await;
            };
            let back = async {
                let _ = tokio::io::copy(&mut from, &mut write).await;
                let _ = write.shutdown().await;
            };
            tokio::select! { () = there => {}, () = back => {} }
        }
    })
}

async fn started(place: &Place, like: &triple_c_web::AppState) -> Service {
    let service = Service::start(place, like, JobTiming::default()).await;
    let state = service.state.clone();
    tokio::spawn(moves::run(state.clone(), state.stopping.clone()));
    service
}

async fn connected(place: &Place, credential: &str, container: &str) -> Machine {
    let authorization = with_credential(credential);
    loop {
        if let Ok(socket) = reach(place.address, &authorization).await {
            if let Some(machine) = Machine::try_on(socket, in_container(container.into())).await {
                return machine;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "only the test of the desktop app starts it"]
async fn a_service_for_the_app() {
    let container = std::env::var("TCW_LIVE_CONTAINER").expect("which container is the system");
    let pool = test_db().await;
    let like = state(pool.clone());
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = free.local_addr().unwrap();
    drop(free);
    let place = Place::hold(address);

    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "garden").await;
    let (credential, ..) = enrol(&pool, system).await;
    let mut service = Some(started(&place, &like).await);
    let mut machine = Some(connected(&place, &credential, &container).await);
    println!(">> {address}");

    let (say, mut words) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if say.send(line).is_err() {
                return;
            }
        }
    });
    // Whoever has started it may be gone.
    let next = Duration::from_secs(600);
    while let Ok(Some(word)) = tokio::time::timeout(next, words.recv()).await {
        let answer = match word.as_str() {
            "code" => {
                let router = routes::router(service.as_ref().unwrap().state.clone());
                let page = Client::signed_in(&router, &pool, ann).await;
                new_code(&page, system).await
            }
            "line off" => {
                machine = None;
                "off".into()
            }
            "line on" => {
                machine = Some(connected(&place, &credential, &container).await);
                "on".into()
            }
            "stop" => {
                machine = None;
                service.take().unwrap().stop().await;
                "stopped".into()
            }
            "start" => {
                service = Some(started(&place, &like).await);
                machine = Some(connected(&place, &credential, &container).await);
                "started".into()
            }
            "state" => sqlx::query_scalar::<_, String>(
                "SELECT string_agg(state || ' ' || COALESCE(work, '-'), ', ' ORDER BY created_at)
                 FROM moves",
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            _ => break,
        };
        println!(">> {answer}");
    }
    drop(machine);
    if let Some(mut service) = service {
        service.stop().await;
    }
    drop_test_db(pool).await;
}
