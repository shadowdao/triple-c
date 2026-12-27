//! Since when a system gives no sign, which each answer ends, and other small things of an
//! update that nobody would notice for long.

use serde_json::{json, Value};
use triple_c_web::agent::AgentToken;
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use triple_c_web::updates::Failure;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::{ended, Worker};
use common::kit::{Stage, Trouble};
use common::machine::{until, wire, AGENT_TOKEN};
use common::managed::{done, until_it_waits};
use common::proxmox::FIRST;
use common::snapshots::{asks_to_take, failed, run, to_the_end};
use common::updates::{
    asks_to_update, goes_to, known, page, passes, plays, site, stays_a_while, switched,
    until_waits_for, until_waits_no_more_for, update_as, updated,
};

const INSTALLING: &[Stage] = &[Stage::Installing];

async fn installing() -> (Site, SystemId, Worker) {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    (site, system, worker)
}

fn is_silent(site: &Site, is_silent: bool) {
    site.setup.fake.tmux().kit.is_silent = is_silent;
}

fn is_cut_off(site: &Site, is_cut_off: bool) {
    site.inside.lock().unwrap().is_cut_off = is_cut_off;
}

async fn ends_well(site: Site, system: SystemId, worker: Worker) {
    assert_eq!(switched(&site), (0, 0));
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(switched(&site), (0, 0));
    site.finish().await;
}

/// Twice 9 minutes are no 18: it is well, and installs.
#[tokio::test]
async fn an_answer_of_the_kit_ends_its_silence() {
    let (site, system, worker) = installing().await;
    for _ in 0..2 {
        is_silent(&site, true);
        until_waits_for(&site, system, "wait", "the kit").await;
        passes(&site, system, 9).await;
        stays_a_while(&site, system, "wait").await;
        is_silent(&site, false);
        until_waits_no_more_for(&site, system, "the kit").await;
    }
    ends_well(site, system, worker).await;
}

#[tokio::test]
async fn an_answer_of_the_kit_ends_the_silence_of_the_machine() {
    let (site, system, worker) = installing().await;
    for _ in 0..2 {
        is_silent(&site, true);
        site.proxmox.mute_agents(true);
        until_waits_for(&site, system, "wait", "the machine").await;
        passes(&site, system, 9).await;
        stays_a_while(&site, system, "wait").await;
        // Its own answer is enough: Proxmox still gets none.
        is_silent(&site, false);
        until_waits_no_more_for(&site, system, "the machine").await;
        site.proxmox.mute_agents(false);
    }
    ends_well(site, system, worker).await;
}

#[tokio::test]
async fn an_answer_of_the_machine_ends_its_silence() {
    let (site, system, worker) = installing().await;
    // With no connection it has 40 minutes to repair itself, if only the VM answers.
    is_cut_off(&site, true);
    for _ in 0..2 {
        site.proxmox.mute_agents(true);
        until_waits_for(&site, system, "wait", "the machine").await;
        passes(&site, system, 9).await;
        until_waits_for(&site, system, "wait", "the machine").await;
        site.proxmox.mute_agents(false);
        until_waits_no_more_for(&site, system, "the machine").await;
    }
    is_cut_off(&site, false);
    until(|| site.state().hub.is_connected(system)).await;
    ends_well(site, system, worker).await;
}

#[tokio::test]
async fn an_answer_of_the_kit_ends_the_wait_for_a_connection() {
    let (site, system, worker) = installing().await;
    for _ in 0..2 {
        is_cut_off(&site, true);
        until_waits_for(&site, system, "wait", "a connection").await;
        passes(&site, system, 30).await;
        until_waits_for(&site, system, "wait", "a connection").await;
        is_cut_off(&site, false);
        until_waits_no_more_for(&site, system, "a connection").await;
    }
    ends_well(site, system, worker).await;
}

/// It has 10 minutes for the one and 40 for the other, and never both.
#[tokio::test]
async fn without_a_connection_nobody_waits_for_the_kit() {
    let (site, system, worker) = installing().await;
    is_silent(&site, true);
    until_waits_for(&site, system, "wait", "the kit").await;
    passes(&site, system, 9).await;
    is_cut_off(&site, true);
    until_waits_for(&site, system, "wait", "a connection").await;
    until_waits_no_more_for(&site, system, "the kit").await;
    is_cut_off(&site, false);
    until(|| site.state().hub.is_connected(system)).await;
    until_waits_for(&site, system, "wait", "the kit").await;
    until_waits_no_more_for(&site, system, "a connection").await;
    passes(&site, system, 5).await;
    stays_a_while(&site, system, "wait").await;
    is_silent(&site, false);
    ends_well(site, system, worker).await;
}

/// It cannot be started yet, and somebody does that at Proxmox.
#[tokio::test]
async fn one_that_was_switched_off_is_not_switched_off_again() {
    let (site, system, worker) = installing().await;
    // A connection that nobody has closed when the plug was pulled.
    is_cut_off(&site, true);
    until(|| !site.state().hub.is_connected(system)).await;
    let caller = Caller {
        owner: site.setup.ann,
        system,
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let opener = wire(site.setup.fake.agent());
    let _open = site.state().hub.register(caller, opener, token).unwrap();
    site.state()
        .hub
        .move_door(system, triple_c_web::updates::door::Leaf::Open);
    until_waits_no_more_for(&site, system, "a connection").await;

    site.proxmox.set_pending(FIRST, "scsi1", "local:other");
    passes(&site, system, 91).await;
    until_it_waits(&site, system, "back").await;
    assert!(!site.state().hub.is_connected(system));
    let off = switched(&site).0;
    assert!(off > 0 && !site.proxmox.is_running(FIRST));
    site.proxmox.power_on(FIRST);
    let calls = || site.proxmox.calls().len();
    let before = calls();
    until(|| calls() > before + 40).await;
    assert_eq!(switched(&site).0, off);
    site.proxmox.unset_pending(FIRST, "scsi1");
    until_waits_for(&site, system, "wait", "the end").await;
    assert_eq!(switched(&site).0, off);
    worker.stop().await;
    site.finish().await;
}

/// The second time begins anew, and is not longer because the first one was.
#[tokio::test]
async fn each_step_waits_for_itself() {
    let (site, system, worker) = installing().await;
    passes(&site, system, 60).await;
    goes_to(&site, Stage::Restarting);
    until_waits_for(&site, system, "wait", "the restart").await;
    passes(&site, system, 31).await;
    until(|| switched(&site).1 == 1).await;
    until_waits_for(&site, system, "wait", "the restart").await;
    passes(&site, system, 31).await;
    let reason = failed(ended(site.pool(), system).await);
    assert_eq!(reason, Failure::NotBack.sentence());
    worker.stop().await;
    site.finish().await;
}

/// The database was put back to before the job, and the kit goes on.
#[tokio::test]
async fn a_run_that_nobody_knows_is_waited_for_wherever_it_is() {
    for (stage, what) in [
        (Stage::Waiting, "the beginning"),
        (Stage::Restarting, "the restart"),
    ] {
        let (site, system) = site().await;
        plays(&site, &[&[stage]]);
        let id = Uuid::new_v4().to_string();
        let boot = site.setup.fake.tmux().kit.boot.to_string();
        let words = ["--entrypoint nsenter", "triple-c-update", "os.execv"];
        let call: Vec<String> = words
            .into_iter()
            .chain(["run", &id, &boot, "9999"])
            .map(String::from)
            .collect();
        let env = [format!("KIT={}", triple_c_web::updates::kit())];
        site.setup.fake.tmux().kit.exec(&call, &env).unwrap();
        asks_to_update(&site, system).await;
        let worker = site.worker();
        until_waits_for(&site, system, "wait", what).await;
        goes_to(&site, Stage::Ended("ok", Some(0)));
        assert_eq!(ended(site.pool(), system).await, done(), "{what}");
        worker.stop().await;
        let runs = site.setup.fake.tmux().kit.runs.clone();
        assert_eq!(runs, [id], "{what}");
        site.finish().await;
    }
}

/// What the first run has begun is still half done, so "nothing was installed" is wrong.
#[tokio::test]
async fn a_second_run_that_does_not_begin_leaves_it_cut_off() {
    // It says so for too long, it never arrives, or the kit is silent before it is sent.
    for case in ["waits", "never arrives", "silent"] {
        let (site, system) = site().await;
        plays(&site, &[INSTALLING, &[Stage::Waiting]]);
        asks_to_update(&site, system).await;
        let worker = site.worker();
        until_waits_for(&site, system, "wait", "the installation").await;
        {
            let kit = &mut site.setup.fake.tmux().kit;
            match case {
                "never arrives" => kit.trouble.extend([("run", Trouble::Code(125)); 9]),
                "silent" => kit.is_silent_after_cut_off = true,
                _ => {}
            }
        }
        goes_to(&site, Stage::Ended("cut_off", None));
        match case {
            "waits" => {
                until_waits_for(&site, system, "wait", "the beginning").await;
                passes(&site, system, 6).await;
            }
            "silent" => {
                until_waits_for(&site, system, "run", "the kit").await;
                passes(&site, system, 11).await;
            }
            _ => {}
        }
        let reason = failed(ended(site.pool(), system).await);
        worker.stop().await;
        assert_eq!(reason, Failure::CutOff.sentence(), "{case}");
        site.finish().await;
    }
}

/// By the second look they are gone.
#[tokio::test]
async fn all_terminals_that_ended_are_counted() {
    let (site, system) = site().await;
    site.setup.fake.add(Uuid::new_v4());
    site.setup.fake.add(Uuid::new_v4());
    // They end, and the service does not hear it.
    site.setup.fake.tmux().lost = Some("kill-server");
    assert_eq!(updated(&site, system).await, done());
    assert_eq!(known(&site, system).await.terminals_ended, Some(2));
    site.finish().await;
}

/// With it a terminal asks for access to AWS, for an hour each time, and for the shared
/// memory. One that goes on in the end would have neither for the rest of its days.
#[tokio::test]
async fn a_terminal_has_its_credential_for_as_long_as_it_is_there() {
    let (site, system) = site().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    sqlx::query(
        "INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at)
         SELECT decode(repeat('00', 32), 'hex'), id, $2, owner_id, now() FROM systems
         WHERE id = $1",
    )
    .bind(system)
    .bind(terminal)
    .execute(site.pool())
    .await
    .unwrap();
    let left = async || -> i64 {
        let left = sqlx::query_scalar("SELECT count(*) FROM terminal_credentials");
        left.fetch_one(site.pool()).await.unwrap()
    };
    site.setup.fake.tmux().stuck = Some("kill-server");
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "close", "the terminals").await;
    passes(&site, system, 3).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::NoAnswer.sentence());
    assert_eq!(site.setup.fake.tmux().sessions.len(), 1);
    assert_eq!(left().await, 1);

    site.setup.fake.tmux().stuck = None;
    assert_eq!(updated(&site, system).await, done());
    assert_eq!(site.setup.fake.tmux().sessions.len(), 0);
    assert_eq!(left().await, 0);
    site.finish().await;
}

/// There is nothing to install, but it is not known of all places.
#[tokio::test]
async fn a_place_that_does_not_answer_is_a_hint_without_a_run_too() {
    let (site, system) = site().await;
    site.setup.fake.add(Uuid::new_v4());
    {
        let mut tmux = site.setup.fake.tmux();
        tmux.kit.waits(0);
        tmux.kit.prepare_failed = Some("source");
    }
    assert_eq!(updated(&site, system).await, done());
    {
        let tmux = site.setup.fake.tmux();
        assert_eq!((tmux.sessions.len(), tmux.kit.count("run")), (1, 0));
    }
    assert_eq!(known(&site, system).await.failure, Some(Failure::Source));
    site.finish().await;
}

#[tokio::test]
async fn an_update_does_not_end_a_set_up_that_waits() {
    let (site, system) = site().await;
    run(
        &site,
        "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
         SELECT gen_random_uuid(), id, name, 'setup', '{}', 'a' FROM systems",
    )
    .await;
    let reply = update_as(&site.setup.ann().await, system).await;
    assert!(
        reply.text().contains("Its set-up has not begun yet. Try"),
        "{}",
        reply.text()
    );
    site.finish().await;
}

#[tokio::test]
async fn the_page_shows_no_other_job_as_an_update() {
    let (site, system) = site().await;
    asks_to_take(&site, system).await;
    assert_eq!(page(&site, system).await["job"], Value::Null);
    assert_eq!(to_the_end(&site, system).await, done());
    asks_to_update(&site, system).await;
    assert_eq!(page(&site, system).await["job"]["step"], json!("looking"));
    site.finish().await;
}
