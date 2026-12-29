//! Starts and stops systems at AWS. What AWS refuses or shows late is told apart from what is
//! so, and a system that did not start does not count as running.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use triple_c_web::machines::{Power, Wanted};

mod common;

use common::cloud::Cloud;
use common::creation::NEVER;
use common::ec2::How;
use common::jobs::{ended, expire_leases, HOUR};
use common::machine::until;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_system_is_stopped_and_started_again() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.changes_take(Duration::from_secs(1));
    cloud.ask_for(system, "stop").await;
    assert_eq!(cloud.run(system).await, ("done".into(), None));
    assert_eq!(cloud.ec2.states()[id.as_str()], "stopped");
    assert_eq!(cloud.row(system).await.power, Some(Power::Stopped));
    assert_eq!(cloud.shown(system).await["state"], "stopped");
    let hub = cloud.state().hub.clone();
    until(|| !hub.is_connected(system)).await;
    // Its disks are there, and count, while its cores do not.
    let in_use = &cloud.platform().await["in_use"];
    assert_eq!(
        (&in_use["running_cores"], &in_use["data_gib"]),
        (&0.into(), &30.into())
    );
    assert_eq!(cloud.ec2.costs().1.len(), 2);

    cloud.ask_for(system, "start").await;
    assert_eq!(cloud.run(system).await, ("done".into(), None));
    until(|| hub.is_connected(system)).await;
    cloud.assert_whole(system, "").await;
    // It came with the credential that it had, and enrolled only once.
    assert_eq!(cloud.inside.lock().unwrap().files.len(), 1);
    assert_eq!(cloud.count("StartInstances"), 1);
    cloud.finish().await;
}

/// The job sees what was so before its change, for a while.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_state_from_before_the_change_is_not_believed() {
    let cloud = Cloud::with(|_| {}, |timing| timing.settles = NEVER).await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.stale_for(4);
    for (what, state) in [("stop", "stopped"), ("start", "running")] {
        cloud.ask_for(system, what).await;
        assert_eq!(cloud.run(system).await, ("done".into(), None), "{what}");
        assert_eq!(cloud.ec2.states()[id.as_str()], state);
    }
    assert_eq!(cloud.count("StopInstances"), 1);
    assert_eq!(cloud.count("StartInstances"), 1);
    cloud.finish().await;
}

/// It stays off with its files, does not count as running, and can be started later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_that_aws_has_no_room_for_is_told() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    cloud.ask_for(system, "stop").await;
    cloud.run(system).await;
    for (code, told) in [
        ("InsufficientInstanceCapacity", "try again later"),
        ("VcpuLimitExceeded", "ask an administrator"),
        ("UnauthorizedOperation", "AWS did not start the machine"),
    ] {
        cloud.ec2.fail_each("StartInstances", How::Refuse(code));
        cloud.ask_for(system, "start").await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "failed", "{code}");
        assert!(error.as_ref().unwrap().contains(told), "{code}: {error:?}");
        let row = cloud.row(system).await;
        assert_eq!(
            (row.wanted, row.power),
            (Wanted::Stopped, Some(Power::Stopped))
        );
        assert_eq!(
            cloud.platform().await["in_use"]["running_cores"],
            0,
            "{code}"
        );
        cloud.ec2.recover();
    }
    cloud.ask_for(system, "start").await;
    assert_eq!(cloud.run(system).await.0, "done");
    cloud.finish().await;
}

/// The first call may have started it, whatever AWS says of the next one. So it counts as
/// running until a look says otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_after_a_lost_start_does_not_say_that_it_is_off() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    cloud.ask_for(system, "stop").await;
    cloud.run(system).await;
    // Two looks, and then the call.
    let number = cloud.ec2.calls().len() + 3;
    cloud.ec2.fail(number, How::LoseRequest);
    cloud
        .ec2
        .fail_each("StartInstances", How::Refuse("UnauthorizedOperation"));
    cloud.ask_for(system, "start").await;
    assert_eq!(cloud.run(system).await.0, "failed");
    assert!(cloud.count("StartInstances") > 1);
    assert_eq!(cloud.row(system).await.wanted, Wanted::Running);
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_that_aws_refuses_says_that_it_costs_money() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    cloud
        .ec2
        .fail_each("StopInstances", How::Refuse("OperationNotPermitted"));
    cloud.ask_for(system, "stop").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("costs money still"));
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_was_ended_in_the_console_is_not_started() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.ask_for(system, "stop").await;
    cloud.run(system).await;
    cloud.by_hand("TerminateInstances", &id);
    cloud.ask_for(system, "start").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("ended at AWS"));
    assert_eq!(cloud.count("StartInstances"), 0);
    cloud.finish().await;
}

/// Somebody has given its tags to something else, or its ID is of no use any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_not_proven_is_neither_started_nor_stopped() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud
        .ec2
        .set_tags(&id, &[("triple-c", "somebody-else"), ("Name", "database")]);
    cloud.ask_for(system, "stop").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("left alone"));
    assert_eq!(cloud.count("StopInstances"), 0);
    assert_eq!(cloud.ec2.states()[id.as_str()], "running");
    cloud.finish().await;
}

/// Each call of a start and a stop goes wrong, or is the last that a worker makes.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_go_wrong_or_be_the_last() {
    let hows = [
        How::Late(HOUR),
        How::Away(Duration::from_millis(1)),
        How::LoseAnswer,
        How::Garble,
        How::Refuse("InternalError"),
        How::Refuse("RequestLimitExceeded"),
    ];
    let inputs = common::cases::pairs((1..=3).collect(), &hows);
    common::cases::all(inputs, |(call, how)| async move {
        let cloud = Cloud::new().await;
        let (system, id) = cloud.created("box").await;
        for (what, state) in [("stop", "stopped"), ("start", "running")] {
            let case = format!("{what} {call} {how:?}");
            let number = cloud.ec2.calls().len() + call;
            cloud.ec2.fail(number, how);
            cloud.ask_for(system, what).await;
            let worker = cloud.worker();
            cloud.called(system, number).await;
            worker.kill().await;
            expire_leases(cloud.pool()).await;
            let ended = cloud.run(system).await;
            assert_eq!(ended, ("done".into(), None), "{case}");
            assert_eq!(cloud.ec2.states()[id.as_str()], state, "{case}");
            cloud.ec2.recover();
        }
        cloud.finish().await;
        None
    })
    .await;
}

/// The other one was only slow. It starts nothing a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_start_it_once() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    cloud.ask_for(system, "stop").await;
    cloud.run(system).await;
    cloud
        .ec2
        .fail_each("StartInstances", How::Late(Duration::from_secs(2)));
    cloud.ask_for(system, "start").await;
    let slow = cloud.worker();
    cloud.asked("StartInstances", 1).await;
    expire_leases(cloud.pool()).await;
    let other = cloud.worker();
    assert_eq!(ended(cloud.pool(), system).await.0, "done");
    slow.stop().await;
    other.stop().await;
    assert_eq!(cloud.count("StartInstances"), 1);
    // The start does not wait for its connector, which calls by itself.
    until(|| cloud.state().hub.is_connected(system)).await;
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}

/// An admin blocks its owner, and it stops by itself, as at a Proxmox.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_system_of_a_blocked_user_is_stopped() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    let path = format!("/api/users/{}/blocked", cloud.setup.ann);
    let blocked = serde_json::json!({ "blocked": true });
    let reply = cloud.admin.send(Method::PUT, &path, Some(blocked)).await;
    assert!(reply.status.is_success(), "{}", reply.text());
    triple_c_web::reconcile::once(cloud.state()).await;
    assert_eq!(cloud.run(system).await, ("done".into(), None));
    assert_eq!(cloud.ec2.states()[id.as_str()], "stopped");
    cloud.finish().await;
}

/// What this service does not do there is refused before anything is begun.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_there_is_not_is_refused_clearly() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    let ann = cloud.setup.ann().await;
    for (what, body) in [
        ("rebuild", None),
        ("update", None),
        ("snapshots", Some(serde_json::json!({ "label": "before" }))),
    ] {
        let path = format!("/api/systems/{}/{what}", system.0);
        let reply = ann.send(Method::POST, &path, body).await;
        assert_eq!(
            reply.status,
            StatusCode::CONFLICT,
            "{what}: {}",
            reply.text()
        );
        assert!(
            reply.text().contains("this platform"),
            "{what}: {}",
            reply.text()
        );
    }
    assert_eq!(common::sign_in::count(cloud.pool(), "jobs").await, 1);
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}
