//! Deleting a system at AWS ends its machine for sure, and touches nobody else's. A deletion
//! that AWS refuses is told, and does not go on for ever without anybody seeing it.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::reconcile;

mod common;

use common::cloud::Cloud;
use common::creation::NEVER;
use common::ec2::{How, ACCOUNT, OTHER_ACCOUNT};
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::soon;

const MINUTE: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_machine_ends_and_then_the_system_is_forgotten() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    // Those of others stay, also with a tag that looks like ours.
    let others = [
        cloud.ec2.add(ACCOUNT, &[("Name", "database")]),
        cloud
            .ec2
            .add(ACCOUNT, &[("triple-c-system", &system.0.to_string())]),
    ];
    cloud.ec2.changes_take(Duration::from_millis(100));
    cloud.ec2.stale_for(3);
    cloud.ask_to_delete(system, "box").await;
    // The disks go with the instance, and not before AWS says so.
    let worker = cloud.worker();
    cloud.asked("TerminateInstances", 1).await;
    assert!(cloud.found(system).await.is_some());
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    let states = cloud.ec2.states();
    assert_eq!(states[id.as_str()], "terminated");
    for other in &others {
        assert_eq!(states[other.as_str()], "running");
    }
    let (_, disks) = cloud.ec2.costs();
    assert!(!disks.values().any(|of| of == id.as_str()));
    cloud.finish().await;
}

/// The job goes with the system.
async fn ended_without_a_trace(cloud: &Cloud, system: triple_c_web::systems::SystemId) {
    soon(async {
        while cloud.found(system).await.is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Somebody has protected it in the console. The person and the admin are told what to do, and
/// after that it can be deleted again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_that_aws_refuses_is_told() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    for (code, told) in [
        ("OperationNotPermitted", "termination protection"),
        ("UnauthorizedOperation", "setup.sh access"),
    ] {
        cloud.ec2.fail_each("TerminateInstances", How::Refuse(code));
        cloud.ask_to_delete(system, "box").await;
        let (state, _) = cloud.run(system).await;
        assert_eq!(state, "failed", "{code}");
        let person = cloud.shown(system).await;
        let admin = cloud.admin.get("/api/admin/systems").await.json()[0].clone();
        for shown in [&person, &admin] {
            let error = shown["error"].as_str().unwrap();
            for part in [told, "costs money", "administrator"] {
                assert!(error.contains(part), "{code}: {error}");
            }
        }
        assert_eq!(admin["instance_id"], id.as_str());
        // It runs, so it counts.
        assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
        assert_eq!(cloud.ec2.states()[id.as_str()], "running");
        cloud.ec2.recover();
    }
    cloud.ask_to_delete(system, "box").await;
    cloud.run(system).await;
    assert!(cloud.found(system).await.is_none());
    assert_eq!(cloud.ec2.states()[id.as_str()], "terminated");
    cloud.finish().await;
}

/// AWS is away, for as long as it likes. The person sees why nothing ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_waits_for_aws_and_says_so() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    cloud.ec2.fail_each("TerminateInstances", How::LoseRequest);
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    cloud.asked("TerminateInstances", 2).await;
    let shown = cloud.shown(system).await;
    assert_eq!(shown["state"], "deleting");
    assert!(shown["error"]
        .as_str()
        .unwrap()
        .contains("goes on by itself"));
    // While AWS answers, it is not given up.
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let name = serde_json::json!({ "name": "box" });
    let reply = cloud.admin.send(Method::POST, &path, Some(name)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply
        .text()
        .contains("if AWS does not answer for 10 minutes"));
    age(cloud.pool(), system, 11 * MINUTE).await;
    let before = cloud.count("TerminateInstances");
    // One may have begun before that, and the next has not yet said how it ended.
    cloud.asked("TerminateInstances", before + 3).await;
    let error = cloud.shown(system).await["error"].to_string();
    assert!(
        error.contains("an administrator has to look at AWS"),
        "{error}"
    );
    cloud.ec2.recover();
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    assert!(cloud.ec2.costs().0.is_empty());
    cloud.finish().await;
}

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
    let inputs = common::cases::pairs((1..=5).collect(), &hows);
    common::cases::all(inputs, |(call, how)| async move {
        let cloud = Cloud::new().await;
        let (system, id) = cloud.created("box").await;
        let case = format!("{call} {how:?}");
        let number = cloud.ec2.calls().len() + call;
        cloud.ec2.fail(number, how);
        cloud.ask_to_delete(system, "box").await;
        let worker = cloud.worker();
        cloud.called(system, number).await;
        worker.kill().await;
        expire_leases(cloud.pool()).await;
        let worker = cloud.worker();
        ended_without_a_trace(&cloud, system).await;
        worker.stop().await;
        assert_eq!(cloud.ec2.states()[id.as_str()], "terminated", "{case}");
        assert!(cloud.ec2.costs().1.is_empty(), "{case}");
        cloud.finish().await;
        None
    })
    .await;
}

/// It was ended in the console long ago, so that AWS does not show it any more. Only after
/// long is that believed, and only of the right account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_aws_does_not_show_is_gone_only_after_a_while() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = 10 * MINUTE).await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    cloud.ec2.lose_tags(&id);
    cloud.ec2.vanish(&id);
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    let before = cloud.count("DescribeInstances");
    cloud.asked("DescribeInstances", before + 10).await;
    assert!(cloud.found(system).await.is_some());
    assert_eq!(cloud.count("TerminateInstances"), 0);
    // The key is of another account now, which shows nothing either.
    let other = cloud.ec2.key_in(OTHER_ACCOUNT);
    let key = format!("{}:{}", other.id, common::aws::SECRET);
    set_key(&cloud, &key).await;
    age(cloud.pool(), system, 11 * MINUTE).await;
    let before = cloud.count("DescribeSubnets");
    cloud.asked("DescribeSubnets", before + 3).await;
    assert!(cloud.found(system).await.is_some());
    let error = cloud.shown(system).await["error"].to_string();
    assert!(error.contains("another account"), "{error}");
    set_key(
        &cloud,
        &format!("{}:{}", common::aws::ID, common::aws::SECRET),
    )
    .await;
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    cloud.finish().await;
}

async fn set_key(cloud: &Cloud, key: &str) {
    let mut fields = common::cloud::fields();
    fields["key"] = json!(key);
    fields["enabled"] = json!(true);
    let path = format!("/api/platforms/{}", cloud.platform);
    let reply = cloud.admin.send(Method::PUT, &path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

/// AWS shows it no more, then does not answer for long, and shows nothing right after. That is
/// when it shows what is old, so whatever was not shown before does not count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn looks_from_before_and_after_a_disturbance_prove_nothing() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = 10 * MINUTE).await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.hide(id.as_str(), 1_000_000_000);
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    let before = cloud.count("DescribeInstances");
    cloud.asked("DescribeInstances", before + 4).await;
    cloud.ec2.fail_each("DescribeInstances", How::LoseAnswer);
    let failed = cloud.count("DescribeInstances");
    cloud.asked("DescribeInstances", failed + 3).await;
    // Not while it tries: a try that began before the time has passed would take what it sees
    // after the disturbance for seen before it.
    worker.stop().await;
    age(cloud.pool(), system, 11 * MINUTE).await;
    cloud.ec2.recover();
    let worker = cloud.worker();
    let after = cloud.count("DescribeInstances");
    cloud.asked("DescribeInstances", after + 10).await;
    assert!(cloud.found(system).await.is_some(), "it is written off");
    cloud.ec2.hide(id.as_str(), 0);
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    assert!(cloud.ec2.costs().0.is_empty());
    cloud.finish().await;
}

/// Time alone proves nothing: the service may have been able to ask only once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_look_after_a_long_time_is_not_enough() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.hide(id.as_str(), 2);
    cloud.ask_to_delete(system, "box").await;
    assert_eq!(cloud.run(system).await.0, "done");
    assert_eq!(cloud.count("TerminateInstances"), 1);
    cloud.finish().await;
}

/// Somebody has ended the machines and removed the network. Nothing can be proven any more, so
/// the deletion ends and says what helps, and the system can be forgotten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_platforms_network_a_deletion_ends_and_the_system_can_be_forgotten() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    cloud.ec2.vanish(&id);
    let other = cloud.ec2.key_in(OTHER_ACCOUNT);
    set_key(&cloud, &format!("{}:{}", other.id, common::aws::SECRET)).await;
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    let before = cloud.count("DescribeSubnets");
    cloud.asked("DescribeSubnets", before + 3).await;
    age(cloud.pool(), system, 11 * MINUTE).await;
    let (state, _) = ended(cloud.pool(), system).await;
    worker.stop().await;
    assert_eq!(state, "failed");
    let error = cloud.shown(system).await["error"].to_string();
    assert!(error.contains("Enter a subnet that is there"), "{error}");
    assert!(cloud.found(system).await.is_some());
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let named = json!({ "name": "box" });
    let reply = cloud.admin.send(Method::POST, &path, Some(named)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(cloud.found(system).await.is_none());
    cloud.finish().await;
}

/// It was proven to be gone before the key became one of another account. There it proves
/// nothing any more: a machine that was only taken for gone would run on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_counts_as_gone_is_proven_again_in_its_own_account() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = NEVER).await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    triple_c_web::reconcile::once(cloud.state()).await;
    cloud.ec2.vanish(&id);
    let other = cloud.ec2.key_in(OTHER_ACCOUNT);
    set_key(&cloud, &format!("{}:{}", other.id, common::aws::SECRET)).await;
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    let before = cloud.count("DescribeSubnets");
    cloud.asked("DescribeSubnets", before + 3).await;
    assert!(cloud.found(system).await.is_some());
    set_key(
        &cloud,
        &format!("{}:{}", common::aws::ID, common::aws::SECRET),
    )
    .await;
    // Nothing has to be waited for now.
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    cloud.finish().await;
}

/// It ended after this job has asked for it, and lost its tags before anybody looked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ended_one_without_tags_is_over_if_the_job_has_ended_it() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = NEVER).await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.changes_take(HOUR);
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    cloud.asked("TerminateInstances", 1).await;
    soon(async {
        while cloud.job(system).await.2["ended"].is_null() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    cloud.ec2.settle();
    cloud.ec2.lose_tags(&id);
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    cloud.finish().await;
}

/// Its tags were taken away. It may be anybody's, so it is left alone, and that is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_not_proven_is_never_ended() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    let foreign = [("triple-c", "x"), ("triple-c-system", "y")];
    for tags in [&[("Name", "database")][..], &foreign] {
        cloud.ec2.set_tags(&id, tags);
        cloud.ask_to_delete(system, "box").await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "failed");
        assert!(error.unwrap().contains("left alone"), "{tags:?}");
        assert_eq!(cloud.count("TerminateInstances"), 0);
        assert_eq!(cloud.ec2.states()[id.as_str()], "running");
    }
    // An admin can have it forgotten then, and is told what is left.
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let named = json!({ "name": "box" });
    let reply = cloud.admin.send(Method::POST, &path, Some(named)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let told = reply.json();
    assert_eq!(told["instance_id"], id.as_str());
    assert!(told["message"].as_str().unwrap().contains("AWS console"));
    assert_eq!(cloud.ec2.states()[id.as_str()], "running");
    cloud.finish().await;
}

/// The look at the platform has seen it end already, so nobody waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_is_known_to_be_gone_is_forgotten_at_once() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = NEVER).await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    reconcile::once(cloud.state()).await;
    cloud.ec2.lose_tags(&id);
    cloud.ec2.vanish(&id);
    cloud.ask_to_delete(system, "box").await;
    let worker = cloud.worker();
    ended_without_a_trace(&cloud, system).await;
    worker.stop().await;
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_end_one_machine() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    let other = cloud.ec2.add(ACCOUNT, &[("Name", "database")]);
    cloud.ec2.fail(
        cloud.ec2.calls().len() + 3,
        How::Late(Duration::from_secs(2)),
    );
    cloud.ask_to_delete(system, "box").await;
    let slow = cloud.worker();
    cloud.asked("TerminateInstances", 1).await;
    expire_leases(cloud.pool()).await;
    let quick = cloud.worker();
    ended_without_a_trace(&cloud, system).await;
    slow.stop().await;
    quick.stop().await;
    assert_eq!(cloud.ec2.costs().0, [other.to_string()]);

    cloud.finish().await;
}
