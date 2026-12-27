//! What an update does, and what comes of all that can go wrong in it.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{json, Value};
use triple_c_web::machines::Wanted;
use triple_c_web::updates::Failure;
use uuid::Uuid;

mod common;

use common::add_user;
use common::jobs::ended;
use common::kit::{Stage, Trouble, WELL};
use common::machine::until;
use common::managed::{asks, does, done, until_shown, Does};
use common::proxmox::{How, FIRST};
use common::snapshots::{
    asks_to_take, entries, failed, restore_as, run, take_as, taken, to_the_end,
};
use common::updates::{
    asks_to_update, goes_to, known, page, passes, plays, site, site_with, stays_a_while, switched,
    until_waits_for, update_as, updated,
};

const INSTALLING: &[Stage] = &[Stage::Installing];
const CUT_OFF: &[Stage] = &[Stage::Installing, Stage::Ended("cut_off", None)];

#[tokio::test]
async fn a_system_is_updated_and_restarted() {
    let (site, system) = site().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    let boot = site.setup.fake.tmux().kit.boot;
    asks_to_update(&site, system).await;
    let before = page(&site, system).await;
    assert_eq!(before["job"]["step"], "looking");
    // Until the terminals end, Ann goes on working.
    assert_eq!(site.shown(system).await["state"], "running");

    let last = Stage::Ended("ok", Some(0));
    plays(&site, &[INSTALLING]);
    let worker = site.worker();
    until(|| site.setup.fake.tmux().kit.installed == 1).await;
    until_shown(&site, system, "updating").await;
    until_waits_for(&site, system, "wait", "the installation").await;
    let shown = page(&site, system).await["job"].clone();
    assert_eq!(
        (&shown["step"], &shown["count"]),
        (&json!("installing"), &json!(12))
    );
    assert_eq!(site.setup.fake.tmux().sessions.len(), 0);
    goes_to(&site, Stage::Restarting);
    until_waits_for(&site, system, "wait", "the restart").await;
    assert_eq!(page(&site, system).await["job"]["step"], "restarting");
    // The connection is there, and the kit says that it has not started anew yet.
    stays_a_while(&site, system, "wait").await;
    goes_to(&site, last);
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;

    assert_ne!(site.setup.fake.tmux().kit.boot, boot);
    let now = known(&site, system).await;
    assert!(now.updated_at.is_some());
    assert_eq!((now.failure, now.terminals_ended), (None, Some(1)));
    let shown = page(&site, system).await;
    assert_eq!(shown["is_up_to_date"], true);
    assert_eq!(
        (&shown["job"], &shown["failure"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    assert_eq!(switched(&site), (0, 0));
    assert_eq!(site.shown(system).await["state"], "running");
    let log = entries(&site, "update_system").await;
    assert_eq!(log, [("ok".to_owned(), json!({}))]);
    let log = entries(&site, "update_finished").await;
    assert_eq!(log.len(), 1);
    // The kit was asked to begin before this moment of the VM's clock.
    {
        let tmux = site.setup.fake.tmux();
        let sent = tmux.kit.asked.iter().find(|call| call[0] == "run").unwrap();
        let until: u64 = sent[3].parse().unwrap();
        assert!((5300..5900).contains(&until), "{until}");
    }
    site.finish().await;
}

#[tokio::test]
async fn nothing_to_do_ends_soon() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.waits(0);
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    assert_eq!(updated(&site, system).await, done());
    {
        let tmux = site.setup.fake.tmux();
        assert_eq!((tmux.sessions.len(), tmux.kit.count("run")), (1, 0));
    }
    let now = known(&site, system).await;
    assert!(now.updated_at.is_some());
    assert_eq!(now.terminals_ended, None);
    site.finish().await;
}

#[tokio::test]
async fn what_was_downloaded_just_now_is_not_downloaded_again() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.prepared_at = Some(chrono::Utc::now().timestamp() - 600);
    assert_eq!(updated(&site, system).await, done());
    {
        let tmux = site.setup.fake.tmux();
        assert_eq!((tmux.kit.count("prepare"), tmux.kit.installed), (0, 1));
    }
    site.finish().await;
}

/// Nothing was installed yet, so nobody has to notice it.
#[tokio::test]
async fn a_failed_download_ends_no_terminal() {
    for (word, failure) in [
        ("no_network", Failure::NoNetwork),
        ("no_room", Failure::NoRoom),
        ("locked", Failure::Locked),
        // Nothing was changed, and that is what counts.
        ("failed", Failure::NotBegun),
    ] {
        let (site, system) = site().await;
        site.setup.fake.add(Uuid::new_v4());
        site.setup.fake.tmux().kit.prepare_failed = Some(word);
        let reason = failed(updated(&site, system).await);
        assert_eq!(reason, failure.sentence());
        {
            let tmux = site.setup.fake.tmux();
            assert_eq!((tmux.sessions.len(), tmux.kit.count("run")), (1, 0));
        }
        let now = known(&site, system).await;
        assert_eq!((now.failure, now.updated_at), (Some(failure), None));
        assert_eq!(page(&site, system).await["failure"]["text"], reason);
        assert_eq!(site.shown(system).await["state"], "running");
        site.finish().await;
    }
}

/// The run repairs the one, and leaves the other out.
#[tokio::test]
async fn what_is_interrupted_is_repaired_by_the_run() {
    for word in ["interrupted", "workspace", "source"] {
        let (site, system) = site().await;
        site.setup.fake.tmux().kit.prepare_failed = Some(word);
        assert_eq!(updated(&site, system).await, done(), "{word}");
        assert_eq!(site.setup.fake.tmux().kit.installed, 1, "{word}");
        site.finish().await;
    }
}

#[tokio::test]
async fn a_failure_says_which() {
    let good = |stayed| Stage::Ended("ok", stayed);
    for (stage, failure, text) in [
        (Stage::Ended("no_room", None), Failure::NoRoom, "2 GB"),
        (Stage::Ended("failed", None), Failure::Failed, "rebuild"),
        (
            Stage::Ended("dpkg", Some(2)),
            Failure::Dpkg,
            "2 updates could not",
        ),
        (good(Some(1)), Failure::Dpkg, "One update could not"),
        (good(None), Failure::Workspace, "workspace"),
        (
            Stage::Ended("workspace", None),
            Failure::Workspace,
            "workspace",
        ),
        (
            Stage::Ended("no_restart", Some(0)),
            Failure::NoRestart,
            "Stop it and start it",
        ),
    ] {
        let (site, system) = site().await;
        plays(&site, &[&[Stage::Installing, stage]]);
        let reason = failed(updated(&site, system).await);
        assert!(reason.contains(text), "{stage:?}: {reason}");
        let now = known(&site, system).await;
        assert_eq!((now.failure, now.updated_at), (Some(failure), None));
        assert_eq!(switched(&site), (0, 0), "{stage:?}");
        assert_eq!(site.shown(system).await["state"], "running");
        site.finish().await;
    }
}

/// All that could be installed is.
#[tokio::test]
async fn a_place_that_does_not_answer_is_a_hint() {
    let (site, system) = site().await;
    let end = Stage::Ended("source", Some(0));
    plays(&site, &[&[Stage::Installing, Stage::Restarting, end]]);
    assert_eq!(updated(&site, system).await, done());
    let now = known(&site, system).await;
    assert!(now.updated_at.is_some());
    assert_eq!(now.failure, Some(Failure::Source));
    site.finish().await;
}

#[tokio::test]
async fn one_that_was_cut_off_runs_once_more() {
    let (site, system) = site().await;
    plays(&site, &[CUT_OFF, &WELL]);
    assert_eq!(updated(&site, system).await, done());
    let runs = site.setup.fake.tmux().kit.runs.clone();
    assert_eq!(runs.len(), 2);
    assert_ne!(runs[0], runs[1]);
    assert_eq!(known(&site, system).await.failure, None);
    site.finish().await;
}

#[tokio::test]
async fn but_not_for_ever() {
    let (site, system) = site().await;
    plays(&site, &[CUT_OFF, CUT_OFF]);
    let reason = failed(updated(&site, system).await);
    assert_eq!(reason, Failure::CutOff.sentence());
    assert_eq!(site.setup.fake.tmux().kit.runs.len(), 2);
    site.finish().await;
}

/// The page may be told that the kit still installs, and nothing of ours comes between.
#[tokio::test]
async fn it_ends_only_when_the_kit_has_ended() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 80).await;
    stays_a_while(&site, system, "wait").await;
    let ann = site.setup.ann().await;
    let refused = [
        take_as(&ann, system, json!({})).await,
        Does::Stop.ask(&ann, system).await,
        Does::Delete.ask(&ann, system).await,
        common::rebuild::ask(&site, system).await,
        update_as(&ann, system).await,
    ];
    for reply in refused {
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(reply.text().contains("being updated"), "{}", reply.text());
    }
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    taken(&site, system).await;
    site.finish().await;
}

/// It gives no sign at all, so nothing else can help it.
#[tokio::test]
async fn one_that_does_not_answer_is_switched_on_once_more() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING, &WELL]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    site.setup.fake.tmux().kit.is_silent = true;
    site.proxmox.mute_agents(true);
    until_waits_for(&site, system, "wait", "the machine").await;
    passes(&site, system, 9).await;
    stays_a_while(&site, system, "wait").await;
    assert_eq!(switched(&site), (0, 0));
    passes(&site, system, 2).await;
    until(|| switched(&site).1 == 1).await;
    // Its start has repaired what was cut off.
    goes_to(&site, Stage::Ended("cut_off", None));
    site.proxmox.mute_agents(false);
    site.setup.fake.tmux().kit.is_silent = false;
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(switched(&site).1, 1);
    assert!(site.proxmox.is_running(FIRST));
    assert_eq!(site.setup.fake.tmux().kit.runs.len(), 2);
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    site.finish().await;
}

/// It repairs itself, which takes its time, and must not be cut off again.
#[tokio::test]
async fn one_that_answers_is_given_time_to_repair() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    // As when only the VM's own programs run: it does not connect.
    run(&site, "UPDATE credentials SET state = 'revoked'").await;
    site.state().hub.disconnect_system(system);
    until_waits_for(&site, system, "wait", "a connection").await;
    let place = || site.proxmox.calls().len();
    passes(&site, system, 38).await;
    let before = place();
    until(|| place() > before + 20).await;
    assert_eq!(switched(&site), (0, 0));
    passes(&site, system, 3).await;
    until(|| switched(&site).0 >= 1).await;
    worker.stop().await;
    site.finish().await;
}

/// Its Proxmox has a bad hour. That says nothing about the VM.
#[tokio::test]
async fn an_error_of_proxmox_is_no_silence() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    site.proxmox.fail_each("/agent/ping", How::Refuse(596));
    run(&site, "UPDATE credentials SET state = 'revoked'").await;
    site.state().hub.disconnect_system(system);
    until_waits_for(&site, system, "wait", "a connection").await;
    passes(&site, system, 30).await;
    let before = site.proxmox.calls().len();
    until(|| site.proxmox.calls().len() > before + 20).await;
    assert_eq!(switched(&site), (0, 0));
    assert_eq!(site.place(system).await.0, "wait");
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn installing_for_90_minutes() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 91).await;
    until(|| switched(&site).1 == 1).await;
    // It installs again, and as long as it says so the job is not over.
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 60).await;
    stays_a_while(&site, system, "wait").await;
    assert_eq!(switched(&site).1, 1);
    passes(&site, system, 31).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::NotBack.sentence());
    // Only then is it certain that nothing goes on.
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(switched(&site).1, 1);
    assert_eq!(known(&site, system).await.failure, Some(Failure::NotBack));
    // Ann can do with it what she likes.
    asks(&site, Does::Start, system).await;
    site.finish().await;
}

#[tokio::test]
async fn a_restart_that_does_not_come() {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Installing, Stage::Restarting]]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the restart").await;
    passes(&site, system, 29).await;
    stays_a_while(&site, system, "wait").await;
    assert_eq!(switched(&site), (0, 0));
    passes(&site, system, 2).await;
    until(|| switched(&site).1 == 1).await;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

/// Somebody has changed its disks, so it is not started. That is no reason to say that the
/// update is over: once it is as it was, it goes on.
#[tokio::test]
async fn it_does_not_fail_before_it_is_over() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    site.proxmox.set_pending(FIRST, "scsi1", "local:other");
    passes(&site, system, 91).await;
    let reason = common::managed::until_it_waits(&site, system, "back").await;
    assert!(reason.contains("disks are not those"), "{reason}");
    assert_eq!(switched(&site).1, 0);
    site.proxmox.unset_pending(FIRST, "scsi1");
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

/// Proxmox is gone for good, and the system must be deletable some day.
#[tokio::test]
async fn it_does_not_try_for_ever() {
    let busy = Duration::from_secs(12 * 3600);
    let (site, system) = site_with(|timing| timing.busy = busy).await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    site.proxmox.fail_each("/qemu/", How::Refuse(500));
    passes(&site, system, 91).await;
    common::managed::until_it_waits(&site, system, "back").await;
    passes(&site, system, 11 * 60).await;
    common::managed::until_it_waits(&site, system, "back").await;
    passes(&site, system, 2 * 60).await;
    let reason = failed(ended(site.pool(), system).await);
    assert_eq!(reason, Failure::NotBack.sentence());
    worker.stop().await;
    site.finish().await;
}

/// It never says that it has begun, and is called off. The kit knows by then whether it has.
#[tokio::test]
async fn a_run_that_does_not_begin_is_called_off() {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Waiting]]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the beginning").await;
    // Whoever does not answer has not called it off.
    let lost = [("cancel", Trouble::Code(125)), ("cancel", Trouble::Lost)];
    site.setup.fake.tmux().kit.trouble.extend(lost);
    passes(&site, system, 6).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::NotBegun.sentence());
    {
        let tmux = site.setup.fake.tmux();
        assert_eq!((tmux.kit.count("cancel"), tmux.kit.installed), (3, 0));
    }
    site.finish().await;
}

/// The service comes late with its `cancel`: it installs, so the job goes on.
#[tokio::test]
async fn one_that_has_begun_is_not_called_off() {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Waiting]]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the beginning").await;
    {
        let tmux = &mut site.setup.fake.tmux();
        let run = tmux.kit.run.as_mut().unwrap();
        run.1["step"] = "installing".into();
    }
    passes(&site, system, 6).await;
    until_waits_for(&site, system, "wait", "the installation").await;
    stays_a_while(&site, system, "wait").await;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

/// It never reaches the kit, and whatever comes late must not begin.
#[tokio::test]
async fn a_run_that_never_arrives_is_called_off() {
    let (site, system) = site().await;
    let never = [("run", Trouble::Code(125)); 5];
    site.setup.fake.tmux().kit.trouble.extend(never);
    // Whoever does not answer has not called it off.
    let silent = ("cancel", Trouble::Code(125));
    site.setup.fake.tmux().kit.trouble.push_back(silent);
    let reason = failed(updated(&site, system).await);
    assert_eq!(reason, Failure::NotBegun.sentence());
    {
        let tmux = site.setup.fake.tmux();
        let asked = (tmux.kit.count("run"), tmux.kit.count("cancel"));
        assert_eq!((asked, tmux.kit.installed), ((5, 2), 0));
        // Each time it was the same one.
        let mut ids: Vec<&String> = Vec::new();
        ids.extend(tmux.kit.asked.iter().filter_map(|call| call.get(1)));
        ids.dedup();
        assert_eq!(ids.len(), 1);
    }
    site.finish().await;
}

/// It is connected, and the kit cannot be asked. Nothing was begun.
#[tokio::test]
async fn one_that_never_answers_is_not_begun() {
    for step in ["look", "prepare", "run"] {
        let (site, system) = site().await;
        let verb = match step {
            "look" => "check",
            "prepare" => "prepare",
            _ => "state",
        };
        let never = std::iter::repeat_n((verb, Trouble::Code(125)), 9999);
        let kit = |on: bool| {
            let kit = &mut site.setup.fake.tmux().kit;
            match on {
                true => kit.trouble.extend(never.clone()),
                false => kit.trouble.clear(),
            }
        };
        if step == "run" {
            // Not while it is asked about the download.
            site.setup.fake.tmux().kit.prepared_at = Some(chrono::Utc::now().timestamp());
        }
        kit(true);
        asks_to_update(&site, system).await;
        let worker = site.worker();
        until_waits_for(&site, system, step, "the kit").await;
        passes(&site, system, 11).await;
        let reason = failed(ended(site.pool(), system).await);
        worker.stop().await;
        kit(false);
        assert_eq!(reason, Failure::NoAnswer.sentence(), "{step}");
        assert_eq!(known(&site, system).await.failure, Some(Failure::NoAnswer));
        assert_eq!(site.setup.fake.tmux().kit.count("run"), 0);
        assert_eq!(switched(&site), (0, 0));
        site.finish().await;
    }
}

#[tokio::test]
async fn one_that_downloads_for_ever_is_given_up() {
    let (site, system) = site().await;
    site.setup.fake.tmux().kit.prepare_takes = usize::MAX;
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "prepare", "the download").await;
    // Nobody notices it, and Ann goes on working.
    assert_eq!(page(&site, system).await["job"]["step"], "downloading");
    assert_eq!(site.shown(system).await["state"], "running");
    passes(&site, system, 20).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::NoNetwork.sentence());
    site.finish().await;
}

/// The service was stopped right after it had sent it.
#[tokio::test]
async fn a_run_that_has_arrived_is_not_sent_again() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    worker.stop().await;
    common::cases::go_to(&site, "forward", "run").await;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(site.setup.fake.tmux().kit.count("run"), 1);
    site.finish().await;
}

/// The database was put back to before the job, and the kit goes on.
#[tokio::test]
async fn a_run_that_nobody_knows_is_waited_for() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    let id = Uuid::new_v4().to_string();
    let boot = site.setup.fake.tmux().kit.boot.to_string();
    {
        let kit = &mut site.setup.fake.tmux().kit;
        let run = ["-c", "triple-c-update", "", "run", &id, &boot, "9999"];
        let mut run: Vec<String> = run.map(String::from).to_vec();
        run[0] = "--entrypoint nsenter".into();
        run[2] = "os.execv".into();
        let env = [format!("KIT={}", triple_c_web::updates::kit())];
        kit.exec(&run, &env).unwrap();
    }
    site.setup.fake.add(Uuid::new_v4());
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    // It may start the VM anew. That ends them soon enough.
    assert_eq!(site.setup.fake.tmux().sessions.len(), 1);
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    {
        let tmux = site.setup.fake.tmux();
        assert_eq!((tmux.kit.count("run"), tmux.kit.installed), (1, 1));
    }
    site.finish().await;
}

#[tokio::test]
async fn some_systems_are_not_updated() {
    let (site, system) = site().await;
    let ann = site.setup.ann().await;
    let refused = async |text: &str| {
        let reply = update_as(&ann, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(reply.text().contains(text), "{}", reply.text());
    };
    run(&site, "UPDATE machines SET restore_unfinished = true").await;
    refused("Going back was cut off").await;
    run(&site, "UPDATE machines SET restore_unfinished = false").await;
    run(&site, "UPDATE machines SET data_ready = false").await;
    refused("cannot be used").await;
    run(&site, "UPDATE machines SET data_ready = true").await;
    asks_to_take(&site, system).await;
    refused("snapshot").await;
    assert_eq!(to_the_end(&site, system).await, done());

    // One that Ann has connected by hand.
    let (own, _machine) = site
        .setup
        .system(site.setup.ann, "own", &site.setup.fake)
        .await;
    let reply = update_as(&ann, own).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(page(&site, own).await, Value::Null);

    assert_eq!(does(&site, Does::Stop, system).await, done());
    refused("Start it first").await;
    let waiting = "SELECT count(*) FROM jobs WHERE kind = 'update'";
    let count: i64 = sqlx::query_scalar(waiting)
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    site.finish().await;
}

/// The job was there first, and all this came after it.
#[tokio::test]
async fn the_job_looks_again() {
    for (change, text) in [
        (
            "UPDATE machines SET restore_unfinished = true",
            "Going back was cut off",
        ),
        (
            "UPDATE users SET blocked = true WHERE subject = 'ann'",
            "blocked",
        ),
        ("UPDATE credentials SET state = 'revoked'", "not connected"),
        ("SELECT 1", "is off"),
    ] {
        let (site, system) = site().await;
        asks_to_update(&site, system).await;
        run(&site, change).await;
        match text {
            "not connected" => site.state().hub.disconnect_system(system),
            "is off" => site.proxmox.power_off(FIRST),
            _ => {}
        }
        let reason = failed(to_the_end(&site, system).await);
        assert!(reason.contains(text), "{reason}");
        assert_eq!(site.setup.fake.tmux().kit.asked.len(), 0);
        run(&site, "UPDATE machines SET restore_unfinished = false").await;
        site.finish().await;
    }
}

/// While it goes back to a snapshot or a backup is made of it.
#[tokio::test]
async fn a_locked_machine_is_not_updated() {
    let minute = Duration::from_secs(60);
    let (site, system) = site_with(|timing| timing.lock = minute).await;
    site.proxmox.set(FIRST, "lock", "backup");
    asks_to_update(&site, system).await;
    let worker = site.worker();
    common::managed::until_it_waits(&site, system, "look").await;
    passes(&site, system, 2).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert!(reason.starts_with("Nothing was changed."), "{reason}");
    assert_eq!(site.setup.fake.tmux().kit.asked.len(), 0);
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(updated(&site, system).await, done());
    site.finish().await;
}

/// It has snapshots: these are no reason to leave it old.
#[tokio::test]
async fn one_with_a_snapshot_is_updated() {
    let (site, system) = site().await;
    let snapshot = taken(&site, system).await;
    assert_eq!(updated(&site, system).await, done());
    // And back again, which says nothing about the updates.
    let ann = site.setup.ann().await;
    let reply = restore_as(&ann, system, snapshot).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    let shown = page(&site, system).await;
    assert_eq!(shown["is_up_to_date"], Value::Null);
    assert_eq!(shown["updated_at"], Value::Null);
    site.finish().await;
}

#[tokio::test]
async fn only_the_owner() {
    let (site, system) = site().await;
    let eve = add_user(site.pool(), "eve", false, &[]).await;
    let nobodys = triple_c_web::systems::SystemId(Uuid::new_v4());
    let eve = site.setup.client(eve).await;
    for client in [&eve, &site.admin] {
        for system in [system, nobodys] {
            let reply = update_as(client, system).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
            let path = format!("/api/systems/{}/updates", system.0);
            assert_eq!(client.get(&path).await.status, StatusCode::NOT_FOUND);
        }
    }
    site.finish().await;
}
