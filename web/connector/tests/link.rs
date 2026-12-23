//! The connector against the real service, over a network that fails.

use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use triple_c_web::systems;

mod common;

use common::{millis, quick, setup, soon, until, Machine, Mode, Relay, AGENT_TOKEN};

const PROGRAM: &str = env!("CARGO_BIN_EXE_triple-c-connector");

#[tokio::test(flavor = "multi_thread")]
async fn enrols_and_keeps_only_the_credential() {
    let s = setup().await;
    let connector = s.machine.start(quick());
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);
    until(|| !s.machine.token().exists()).await;
    let credential = s.machine.credential();
    let enrol = format!("Triple-C-Enrol {}.{credential}", s.token);
    assert_eq!(s.relay.seen(), [enrol]);

    // The same connector, and one that was started anew.
    let alone = format!("Triple-C {credential}");
    s.relay.cut();
    s.relay.attempts(2).await;
    s.service.connected().await;
    drop(connector);
    until(|| !s.service.is_connected()).await;
    let _connector = s.machine.start(quick());
    s.service.connected().await;
    assert_eq!(s.relay.seen()[1..], [alone.clone(), alone]);
    assert_eq!(s.machine.credential(), credential);
    assert_eq!(s.service.credentials().await, 1);
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_lost_during_enrolment() {
    let s = setup().await;
    s.relay.set(Mode::LoseTheAnswer);
    let connector = s.machine.start(quick());
    s.relay.attempts(3).await;
    assert_eq!(s.service.credentials().await, 1);
    // Nobody was welcome yet.
    assert!(s.machine.token().exists());
    let credential = s.machine.credential();

    // Not even a new start makes another credential.
    drop(connector);
    s.relay.set(Mode::Pass);
    let _connector = s.machine.start(quick());
    s.service.connected().await;
    until(|| !s.machine.token().exists()).await;
    assert_eq!(s.machine.credential(), credential);
    let enrol = format!("Triple-C-Enrol {}.{credential}", s.token);
    assert!(s.relay.seen().iter().all(|seen| *seen == enrol));
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_lost_until_the_token_has_expired() {
    let s = setup().await;
    s.relay.set(Mode::LoseTheAnswer);
    let _connector = s.machine.start(quick());
    s.relay.attempts(1).await;
    until(|| s.machine.state().join("credential").exists()).await;
    soon(async {
        while s.service.credentials().await == 0 {
            tokio::time::sleep(millis(5)).await;
        }
    })
    .await;
    sqlx::query("UPDATE enrolments SET expires_at = now() - interval '1 minute'")
        .execute(&s.service.pool)
        .await
        .unwrap();
    s.relay.set(Mode::Pass);

    // The credential alone is still good.
    s.service.connected().await;
    let alone = format!("Triple-C {}", s.machine.credential());
    assert_eq!(s.relay.seen().last(), Some(&alone));
    s.service.remove().await;
}

/// A proxy that drops `Upgrade` makes the service answer 401 to everybody.
#[tokio::test(flavor = "multi_thread")]
async fn a_401_costs_neither_token_nor_credential() {
    let s = setup().await;
    s.relay.answer(401, "");
    let _connector = s.machine.start(quick());
    s.relay.attempts(4).await;
    let credential = s.machine.credential();
    assert!(s.machine.token().exists());
    // They take turns.
    let enrol = format!("Triple-C-Enrol {}.{credential}", s.token);
    let alone = format!("Triple-C {credential}");
    let both = [enrol.clone(), alone.clone(), enrol, alone.clone()];
    assert_eq!(s.relay.seen()[..4], both);

    s.relay.set(Mode::Pass);
    s.service.connected().await;
    until(|| !s.machine.token().exists()).await;
    let before = s.relay.seen().len();

    s.relay.answer(401, "");
    s.relay.cut();
    s.relay.attempts(before + 3).await;
    assert_eq!(s.machine.credential(), credential);
    s.relay.set(Mode::Pass);
    s.service.connected().await;
    assert!(s.relay.seen()[before..].iter().all(|seen| *seen == alone));
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_cut() {
    let s = setup().await;
    let connector = s.machine.start(quick());
    for count in 1..=5 {
        s.relay.attempts(count).await;
        s.service.connected().await;
        soon(async { while !s.service.reaches_the_agent().await {} }).await;
        s.relay.cut();
    }
    s.relay.attempts(6).await;
    assert!(connector.is_running());
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_stall_without_a_close() {
    let s = setup().await;
    let mux = triple_c_mux::Timing {
        ping_every: millis(100),
        dead_after: millis(1000),
    };
    s.service.stop().await;
    // The service takes longer to notice: the new connection replaces the old.
    let service = triple_c_mux::Timing {
        dead_after: Duration::from_secs(60),
        ..mux
    };
    s.service.run(service).await;
    s.relay.lead_to(s.service.address());
    let _connector = s.machine.start(common::Timing { mux, ..quick() });
    s.service.connected().await;

    // As long as nothing stalls, it stays.
    tokio::time::sleep(millis(1500)).await;
    assert_eq!(s.relay.seen().len(), 1);
    let stalled = Instant::now();
    s.relay.stall();
    s.relay.attempts(2).await;
    assert!(stalled.elapsed() < Duration::from_secs(5));
    soon(async { while !s.service.reaches_the_agent().await {} }).await;
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_service_restart() {
    let s = setup().await;
    let mut timing = quick();
    // Far too long, unless the close with 1001 begins the series again.
    timing.delays.lost = (millis(50), Duration::from_secs(3600));
    let connector = s.machine.start(timing);
    s.service.connected().await;
    for count in 2..=7 {
        s.relay.cut();
        s.relay.attempts(count).await;
        s.service.connected().await;
    }

    let stopped = Instant::now();
    s.service.stop().await;
    s.relay.attempts(8).await;
    // Otherwise the next wait is 1.6 seconds at least.
    assert!(stopped.elapsed() < millis(1500), "{:?}", stopped.elapsed());
    s.service.run(Default::default()).await;
    s.relay.lead_to(s.service.address());
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);
    assert!(connector.is_running());
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn backs_off_after_401() {
    let s = setup().await;
    let mut timing = quick();
    timing.delays.lost = (millis(1), millis(1));
    timing.delays.refused = (millis(200), millis(800));
    let connector = s.machine.start(timing);
    s.service.connected().await;
    until(|| !s.machine.token().exists()).await;
    let credential = s.machine.credential();

    let mut tx = s.service.pool.begin().await.unwrap();
    systems::revoke_all(&mut tx, s.service.system)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.service.state().hub.disconnect_system(s.service.system);

    // The one that was let in, then those that were refused.
    s.relay.attempts(6).await;
    let gaps = s.relay.gaps();
    for (gap, least) in gaps[1..].iter().zip([100, 200, 400, 400]) {
        assert!(*gap >= millis(least), "{gaps:?}");
    }
    assert!(connector.is_running());
    assert_eq!(s.machine.credential(), credential);
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_as_long_as_a_429_says() {
    let s = setup().await;
    s.relay.answer(429, "Retry-After: 2\r\n");
    let _connector = s.machine.start(quick());
    s.relay.attempts(2).await;
    assert!(s.relay.gaps()[0] >= millis(2000), "{:?}", s.relay.gaps());
    s.relay.set(Mode::Pass);
    s.service.connected().await;
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_file_left_empty_does_not_lock_the_system_out() {
    let s = setup().await;
    let first = s.machine.start(quick());
    s.service.connected().await;
    until(|| !s.machine.token().exists()).await;
    drop(first);
    s.relay.cut();
    until(|| !s.service.is_connected()).await;
    std::fs::write(s.machine.token(), "").unwrap();

    let _again = s.machine.start(quick());

    s.service.connected().await;
    s.service.remove().await;
}

/// How the program ends that was started for this machine. Nobody reads what it
/// writes, which must not matter.
async fn exit_code(machine: &Machine) -> Option<i32> {
    let mut program = program(machine);
    soon(program.status()).await.unwrap().code()
}

fn program(machine: &Machine) -> Command {
    let mut program = Command::new(PROGRAM);
    program
        .arg("--state-dir")
        .arg(machine.state())
        .arg("--run-dir")
        .arg(machine.run_directory())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    program
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_plain_http_and_a_wrong_certificate() {
    let s = setup().await;
    let (agent, port) = (s.agent.address, s.relay.port);
    for url in ["http", "ws"].map(|scheme| format!("{scheme}://localhost:{port}/connect")) {
        let machine = Machine::new(&url, Some(&s.relay.ca), agent, &s.token);
        assert_eq!(exit_code(&machine).await, Some(2), "{url}");
    }
    assert_eq!(s.relay.accepted(), 0);

    let url = format!("wss://localhost:{port}/connect");
    let ip = format!("wss://127.0.0.1:{port}/connect");
    let other = Relay::named(s.service.address(), "other.example").await;
    let others = format!("wss://localhost:{}/connect", other.port);
    for (relay, url, ca) in [
        // From a CA nobody trusts.
        (&s.relay, &url, None),
        (&s.relay, &url, Some(other.ca.as_str())),
        // For another name.
        (&other, &others, Some(other.ca.as_str())),
        (&s.relay, &ip, Some(s.relay.ca.as_str())),
    ] {
        let machine = Machine::new(url, ca, agent, &s.token);
        let before = relay.accepted();
        let connector = machine.start(quick());
        until(|| relay.accepted() >= before + 3).await;
        assert!(connector.is_running());
        // Nobody was shown anything.
        assert!(relay.seen().is_empty());
    }
    s.service.remove().await;
}

#[cfg(feature = "insecure-test")]
#[tokio::test(flavor = "multi_thread")]
async fn a_test_can_do_without_tls() {
    let s = setup().await;
    let url = format!("ws://{}/connect", s.service.address());
    let machine = Machine::new(&url, None, s.agent.address, &s.token);
    let _connector = machine.start(quick());
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accepts_a_private_ca() {
    let s = setup().await;
    // Among others, as in a bundle.
    let other = Relay::start(s.service.address()).await;
    let ca = format!("Our CAs\n{}{}", other.ca, s.relay.ca);
    let url = format!("wss://localhost:{}/connect", s.relay.port);
    let machine = Machine::new(&url, Some(&ca), s.agent.address, &s.token);
    let _connector = machine.start(quick());
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_restart_does_not_end_the_connection() {
    let s = setup().await;
    let _connector = s.machine.start(quick());
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);

    let address = s.agent.address;
    s.agent.stop().await;
    for _ in 0..200 {
        assert!(!s.service.reaches_the_agent().await);
    }
    assert!(s.service.is_connected());
    let _agent = common::Agent::at(address).await;
    assert!(s.service.reaches_the_agent().await);
    assert_eq!(s.relay.seen().len(), 1);
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_step_can_take_for_ever() {
    let s = setup().await;
    let mut timing = quick();
    timing.step = millis(300);
    let _connector = s.machine.start(timing);
    s.service.connected().await;
    let welcome_never = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                         Upgrade: websocket\r\nSec-WebSocket-Accept: wrong\r\n";
    for mode in [
        Mode::Silent,
        Mode::Answer(String::new()),
        // Headers that never end.
        Mode::Answer(welcome_never.into()),
    ] {
        s.relay.set(mode);
        s.relay.cut();
        let before = s.relay.accepted();
        until(|| s.relay.accepted() >= before + 3).await;
    }
    s.relay.set(Mode::Pass);
    s.service.connected().await;
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_configuration_that_cannot_work_ends_it_with_2() {
    let s = setup().await;
    let url = format!("wss://localhost:{}/connect", s.relay.port);
    let elsewhere = "192.0.2.1:47900".parse().unwrap();
    let machine = Machine::new(&url, None, elsewhere, &s.token);
    assert_eq!(exit_code(&machine).await, Some(2));
    let machine = Machine::new(&url, Some("no PEM"), s.agent.address, &s.token);
    assert_eq!(exit_code(&machine).await, Some(2));
    fs::remove_file(machine.state().join("config.json")).unwrap();
    assert_eq!(exit_code(&machine).await, Some(2));
    let unknown = Command::new(PROGRAM).arg("--help").output();
    assert_eq!(soon(unknown).await.unwrap().status.code(), Some(2));
    s.service.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_are_in_no_output() {
    let s = setup().await;
    let mut program = program(&s.machine);
    let mut program = program.env("RUST_LOG", "trace").spawn().unwrap();
    s.service.connected().await;
    assert!(s.service.reaches_the_agent().await);
    until(|| !s.machine.token().exists()).await;
    let credential = s.machine.credential();

    // Answers that repeat what was sent.
    let secrets = [s.token.as_str(), credential.as_str(), AGENT_TOKEN];
    let echo = secrets.join(" ");
    let answers = [
        format!("HTTP/1.1 400 {echo}\r\nX-Echo: {echo}\r\n\r\n{echo}"),
        format!("{echo}\r\n\r\n"),
        format!("HTTP/1.1 429 {echo}\r\nRetry-After: {echo}\r\n\r\n"),
    ];
    for (answer, attempts) in answers.into_iter().zip(2..) {
        s.relay.set(Mode::Answer(answer));
        if attempts == 2 {
            s.relay.cut();
        }
        // The waits are the real ones.
        s.relay.attempts(attempts).await;
    }
    tokio::time::sleep(millis(300)).await;
    program.start_kill().unwrap();
    let mut output = String::new();
    let (mut stdout, mut stderr) = (program.stdout.take(), program.stderr.take());
    let (stdout, stderr) = (stdout.as_mut().unwrap(), stderr.as_mut().unwrap());
    soon(stdout.read_to_string(&mut output)).await.unwrap();
    soon(stderr.read_to_string(&mut output)).await.unwrap();

    for said in [
        "connected to localhost",
        "the service answered 400",
        "refused (429)",
    ] {
        assert!(output.contains(said), "{output}");
    }
    for secret in secrets {
        assert!(!output.contains(secret), "{output}");
    }
    s.service.remove().await;
}
