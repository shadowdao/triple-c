//! How long a key in a terminal takes to show while files are downloaded or uploaded, with the real agent
//! and the real program, over lines that are far or narrow: between the service and the system,
//! or between the browser and the service. What it finds is printed, and the goal is checked:
//! 99 of 100 keys at most 50 ms slower at 40 ms and 20 Mbit a second. It is not checked in front
//! of the browser: what waits there when somebody begins to type is out of the service's reach. It runs only when asked
//! for, in a release build, as `claude` beside an agent:
//!
//! ```sh
//! TRIPLEC_AGENT_TOKEN=stand-in-agent-token-0123456789abcdef triple-c-agent   # port 47900
//! # LIVE_FILES_ONLY="20 Mbit" measures only the lines with that in their names.
//! TCW_LIVE_AGENT=127.0.0.1:47900 cargo test --release --test live_files -- --ignored --nocapture
//! ```

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::{sleep, Instant};
use triple_c_web::agent::ExecSpec;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{agent, Machine};
use common::slow_line::{at, dial, download, echo, upload, Line, Typist};
use common::terminals::Setup;

/// What goes on while somebody types.
#[derive(Clone, Copy)]
enum Load {
    Nothing,
    Downloads(usize),
    /// In pieces of so many KiB, and of so many while the person types.
    Upload(u64, u64),
}

impl Load {
    fn name(self) -> String {
        match self {
            Load::Nothing => "nothing".into(),
            Load::Downloads(count) => format!("downloads: {count}"),
            Load::Upload(most, typing) => format!("upload: {most}, {typing} KiB"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "needs a real agent: see above"]
async fn keys_stay_quick_while_files_are_downloaded() {
    measure(&[Load::Nothing, Load::Downloads(1), Load::Downloads(2)]).await;
}

/// What a page does decides what waits in front of its own line, so the goal is checked there
/// too, but for the first keys after a pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "needs a real agent: see above"]
async fn keys_stay_quick_while_files_are_uploaded() {
    let loads = std::env::var("LIVE_FILES_PIECES").unwrap_or("512-32".into());
    let mut all = vec![Load::Nothing];
    all.extend(loads.split(',').map(|load| {
        let (most, typing) = load.split_once('-').unwrap();
        Load::Upload(most.parse().unwrap(), typing.parse().unwrap())
    }));
    measure(&all).await;
}

async fn measure(loads: &[Load]) {
    let to: SocketAddr = std::env::var("TCW_LIVE_AGENT").unwrap().parse().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("large");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(15 << 30)
        .unwrap();
    let file = file.to_str().unwrap();
    let mut missed = Vec::new();
    let only = std::env::var("LIVE_FILES_ONLY").unwrap_or_default();
    println!("| line | load | MB/s alone | while typing | key 50 % | 90 % | 99 % | longest | first key after a pause: middle, longest |");
    for (name, narrow, delay, mbit) in [
        ("same machine", "system", 0, 1e6),
        ("system 40 ms, wide", "system", 40, 1e6),
        ("system 40 ms, 100 Mbit", "system", 40, 100.0),
        ("system 40 ms, 20 Mbit", "system", 40, 20.0),
        ("browser 40 ms, 100 Mbit", "browser", 40, 100.0),
        ("browser 40 ms, 20 Mbit", "browser", 40, 20.0),
    ]
    .into_iter()
    .filter(|(name, ..)| name.contains(&*only))
    {
        let setup = Setup::empty(|_| {}).await;
        let (line, wide) = (Line::new(delay, mbit), Line::new(0, 1e6));
        let (of_system, of_browser) = match narrow {
            "system" => (&line, &wide),
            _ => (&wide, &line),
        };
        let system = add_system(&setup.pool, setup.ann, "box").await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        let connector = agent(move |mut stream| async move {
            let mut agent = TcpStream::connect(to).await.unwrap();
            agent.set_nodelay(true).unwrap();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
        });
        let service = of_system.to(setup.address).await;
        let socket = dial(service, &with_credential(&credential)).await;
        let _machine = Machine::on(socket, connector).await;
        let client = loop {
            match setup.state.hub.agent(system) {
                Ok(client) => break client,
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
        };
        let spec = ExecSpec {
            cmd: vec!["cat".into()],
            user: "claude".into(),
            working_dir: None,
            env: Vec::new(),
        };
        let near = TcpStream::connect(of_browser.to(echo().await).await)
            .await
            .unwrap();
        near.set_nodelay(true).unwrap();
        let mut typist = Typist {
            near,
            terminal: client.attach(&spec, 80, 24).await.unwrap(),
        };
        let ann = setup.ann().await;
        let through = of_browser.to(setup.address).await;
        let mut before = 0.0;
        for load in loads.iter().copied() {
            // From here on nobody has typed for a while.
            sleep(Duration::from_millis(5500)).await;
            let (come, mut tasks) = (Arc::new(AtomicU64::new(0)), Vec::new());
            if let Load::Upload(most, typing) = load {
                let to = (system, folder.path().to_str().unwrap().to_owned());
                let sizes = [most, typing];
                let client = setup.ann().await;
                tasks.push(tokio::spawn(upload(
                    client,
                    to,
                    through,
                    sizes,
                    come.clone(),
                )));
            }
            let count = match load {
                Load::Downloads(count) => count,
                _ => 0,
            };
            for _ in 0..count {
                let (mut stream, come) =
                    (download(&ann, system, file, through).await, come.clone());
                tasks.push(tokio::spawn(async move {
                    let mut piece = vec![0; 64 * 1024];
                    while let Ok(size @ 1..) = stream.read(&mut piece).await {
                        come.fetch_add(size as u64, Ordering::Relaxed);
                    }
                }));
            }
            sleep(Duration::from_secs(1)).await;
            let speed = async |time: Duration| {
                let (begin, had) = (Instant::now(), come.load(Ordering::Relaxed));
                sleep(time).await;
                (come.load(Ordering::Relaxed) - had) as f64 / begin.elapsed().as_secs_f64() / 1e6
            };
            let alone = speed(Duration::from_secs(3)).await;
            let mut firsts = Vec::new();
            for _ in 0..if matches!(load, Load::Nothing) { 0 } else { 5 } {
                firsts.push(typist.types().await);
                sleep(Duration::from_millis(5500)).await;
            }
            firsts.sort_by(f64::total_cmp);
            let (keys, meanwhile) = tokio::join!(
                typist.types_for(Duration::from_secs(25)),
                speed(Duration::from_secs(25))
            );
            let [middle, most, nearly, longest] = [0.5, 0.9, 0.99, 1.0].map(|part| at(&keys, part));
            let firsts = match load {
                Load::Nothing => String::new(),
                _ => format!("{:.0}, {:.0}", at(&firsts, 0.5), at(&firsts, 1.0)),
            };
            println!(
                    "| {name} | {} | {alone:.1} | {meanwhile:.1} | {middle:.0} | {most:.0} | {nearly:.0} | {longest:.0} | {firsts} |",
                    load.name()
                );
            if matches!(load, Load::Nothing) {
                before = nearly;
            } else if narrow == "system" && nearly > before + 50.0 {
                missed.push(format!(
                    "{name}, {}: {:.0} ms",
                    load.name(),
                    nearly - before
                ));
            }
            tasks.iter().for_each(|task| task.abort());
            if matches!(load, Load::Upload(..)) {
                // The piece that is on its way comes to its end.
                sleep(Duration::from_secs(2)).await;
                let path = format!("/api/systems/{}/files/uploads/give-up", system.0);
                let folder = folder.path().to_str().unwrap();
                let about = json!({
                    "folder": folder, "name": "up", "source": "up", "size": 4u64 << 30, "changed": 1
                });
                let reply = ann.send(Method::POST, &path, Some(about)).await;
                assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
            }
        }
        setup.finish().await;
    }
    assert!(missed.is_empty(), "keys are slower: {missed:?}");
}
