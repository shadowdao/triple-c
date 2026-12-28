//! What the database says of systems at AWS follows what is so there. An answer that fails or
//! is cut short never means that nothing is there, and nothing is ended by itself.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;

mod common;

use common::cloud::Cloud;
use common::creation::NEVER;
use common::ec2::{tags_of, How, ACCOUNT, OTHER_ACCOUNT};
use common::machine::soon;

const SOON: Duration = Duration::from_millis(200);

async fn look(cloud: &Cloud) {
    reconcile::once(cloud.state()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_and_a_start_in_the_console_are_followed() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("StopInstances", &id);
    look(&cloud).await;
    let row = cloud.row(system).await;
    assert_eq!(
        (row.power, row.wanted),
        (Some(Power::Stopped), Wanted::Stopped)
    );
    assert_eq!(cloud.shown(system).await["state"], "stopped");
    cloud.by_hand("StartInstances", &id);
    look(&cloud).await;
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    // While it is on its way nothing is certain.
    cloud.ec2.changes_take(NEVER);
    cloud.by_hand("StopInstances", &id);
    look(&cloud).await;
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    cloud.finish().await;
}

/// Also a spot interruption and an account that is closed look like this.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_was_ended_is_said_to_be_gone() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    look(&cloud).await;
    assert_eq!(cloud.row(system).await.power, Some(Power::Missing));
    let shown = cloud.shown(system).await;
    assert!(shown["error"].as_str().unwrap().contains("ended at AWS"));
    // Not one whose files somebody may still find.
    assert_eq!(
        (&shown["is_lost"], &shown["is_gone"]),
        (&json!(false), &json!(true))
    );
    let all = cloud.admin.get("/api/admin/systems").await.json();
    assert_eq!(all[0]["is_gone"], true);
    let platform = cloud.platform().await;
    assert_eq!(platform["unknown_instances"], json!([]));
    assert_eq!(platform["in_use"]["running_cores"], 0);
    cloud.finish().await;
}

/// Not listed is not gone: only after several looks over a while, of the right account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_is_not_shown_is_missing_only_after_a_while() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = SOON).await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    cloud.ec2.lose_tags(&id);
    cloud.ec2.vanish(&id);
    look(&cloud).await;
    assert_eq!(cloud.platform().await["unseen_instances"], json!([]));
    look(&cloud).await;
    let shown = cloud.platform().await["unseen_instances"].clone();
    assert_eq!(
        shown,
        json!([{ "system": system.0, "instance": id.as_str() }])
    );
    assert_eq!(cloud.shown(system).await["is_lost"], true);
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    tokio::time::sleep(2 * SOON).await;
    look(&cloud).await;
    assert_eq!(cloud.row(system).await.power, Some(Power::Missing));
    cloud.finish().await;
}

/// Neither the looks nor the time is enough alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neither_a_few_looks_nor_a_long_time_prove_that_one_is_gone() {
    for (unproven, missing_after) in [(Duration::ZERO, Some(3)), (NEVER, None)] {
        let cloud = Cloud::with(|_| {}, |timing| timing.unproven = unproven).await;
        let (system, id) = cloud.created("box").await;
        cloud.by_hand("TerminateInstances", &id);
        cloud.ec2.vanish(&id);
        for looks in 1..=5 {
            look(&cloud).await;
            let is_missing = cloud.row(system).await.power == Some(Power::Missing);
            let expected = missing_after.is_some_and(|enough| looks >= enough);
            assert_eq!(is_missing, expected, "{unproven:?} {looks}");
        }
        cloud.finish().await;
    }
}

/// After an outage AWS may show what is old, so the looks from before it do not count, however
/// long ago they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn looks_from_before_an_outage_do_not_count() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.hide(id.as_str(), 1_000_000_000);
    let power = async || cloud.row(system).await.power;
    look(&cloud).await;
    look(&cloud).await;
    cloud.ec2.fail_each("DescribeInstances", How::LoseAnswer);
    look(&cloud).await;
    cloud.ec2.recover();
    for _ in 0..2 {
        look(&cloud).await;
        assert_eq!(power().await, Some(Power::Running));
    }
    look(&cloud).await;
    assert_eq!(power().await, Some(Power::Missing));
    // Nobody has seen it end, and it is back once it is shown.
    let error = cloud.shown(system).await["error"].to_string();
    assert!(error.contains("or AWS does not show it"), "{error}");
    cloud.ec2.hide(id.as_str(), 0);
    look(&cloud).await;
    assert_eq!(power().await, Some(Power::Running));
    cloud.finish().await;
}

/// What is said of a system while its job is young or goes on may be from before the job.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_with_a_young_job_is_not_even_missed() {
    let cloud = Cloud::with(
        |_| {},
        |timing| {
            timing.settles = NEVER;
            timing.unproven = Duration::ZERO;
        },
    )
    .await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("TerminateInstances", &id);
    cloud.ec2.vanish(&id);
    for _ in 0..5 {
        look(&cloud).await;
    }
    assert_eq!(cloud.platform().await["unseen_instances"], json!([]));
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    cloud.finish().await;
}

/// The list says that it is off, and that was so. It is asked for by itself before it is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_list_that_is_out_of_date_changes_nothing() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.by_hand("StopInstances", &id);
    cloud.ec2.stale_for(1);
    cloud.by_hand("StartInstances", &id);
    let before = cloud.count("DescribeInstances");
    look(&cloud).await;
    assert_eq!(cloud.count("DescribeInstances"), before + 2);
    let row = cloud.row(system).await;
    assert_eq!(
        (row.power, row.wanted),
        (Some(Power::Running), Wanted::Running)
    );
    cloud.finish().await;
}

/// Its key is of an account that has none of our machines.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_a_key_of_another_account_nothing_is_gone() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, _) = cloud.created("box").await;
    let mut fields = common::cloud::fields();
    let key = cloud.ec2.key_in(OTHER_ACCOUNT);
    fields["key"] = json!(format!("{}:{}", key.id, common::aws::SECRET));
    fields["enabled"] = json!(true);
    let path = format!("/api/platforms/{}", cloud.platform);
    let reply = cloud.admin.send(Method::PUT, &path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    for _ in 0..6 {
        look(&cloud).await;
    }
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    assert_eq!(
        cloud.platform().await["unseen_instances"][0]["system"],
        json!(system.0)
    );
    cloud.finish().await;
}

/// Nobody knows whose the account is, as if no check had ever been made. Nothing is asked,
/// nothing is started, and nothing is said to be gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_known_account_nothing_is_done() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, _) = cloud.created("box").await;
    sqlx::query("UPDATE platforms SET account = NULL")
        .execute(cloud.pool())
        .await
        .unwrap();
    let calls = cloud.ec2.calls().len();
    for _ in 0..4 {
        look(&cloud).await;
    }
    for what in ["stop", "start"] {
        cloud.ask_for(system, what).await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "failed", "{what}");
        assert!(error.unwrap().contains("check it first"), "{what}");
    }
    let reply = cloud.ask(&cloud.setup.ann().await, "more").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    assert_eq!(cloud.ec2.calls().len(), calls);
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_that_fails_or_is_cut_short_says_nothing() {
    let cloud = Cloud::with(|_| {}, |timing| timing.unproven = Duration::ZERO).await;
    let (system, _) = cloud.created("box").await;
    for how in [
        How::LoseAnswer,
        How::Garble,
        How::Refuse("UnauthorizedOperation"),
        How::Refuse("RequestLimitExceeded"),
    ] {
        cloud.ec2.fail_each("DescribeInstances", how);
        for _ in 0..4 {
            look(&cloud).await;
        }
        assert_eq!(
            cloud.row(system).await.power,
            Some(Power::Running),
            "{how:?}"
        );
        let platform = cloud.platform().await;
        assert!(platform["unreachable_since"].is_string(), "{how:?}");
        assert_eq!(platform["unseen_instances"], json!([]), "{how:?}");
        cloud.ec2.recover();
        look(&cloud).await;
        assert!(
            cloud.platform().await["unreachable_since"].is_null(),
            "{how:?}"
        );
    }
    // The first page came and the second did not.
    for _ in 0..9 {
        cloud.ec2.add(ACCOUNT, &tags(&cloud));
    }
    cloud.ec2.set_pages(5, 0);
    cloud.ec2.fail(cloud.ec2.calls().len() + 2, How::LoseAnswer);
    look(&cloud).await;
    let platform = cloud.platform().await;
    assert!(platform["unreachable_since"].is_string());
    assert_eq!(platform["unknown_instances"], json!([]));
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    cloud.finish().await;
}

/// Nothing in the system's row leads to it, so that deleting the system would not end it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_is_told_to_delete_a_system_that_does_not_know_the_machine() {
    let cloud = Cloud::new().await;
    cloud
        .ec2
        .fail_each("RunInstances", How::Refuse("UnauthorizedOperation"));
    let system = cloud.create("box").await;
    assert_eq!(cloud.run(system).await.0, "failed");
    let tags = tags_of(cloud.state().installation, system);
    let tags: Vec<_> = tags.iter().map(|(key, value)| (*key, &**value)).collect();
    cloud.ec2.add(ACCOUNT, &tags);
    look(&cloud).await;
    let unknown = cloud.platform().await["unknown_instances"][0].clone();
    assert_eq!(unknown["system"], json!(system.0));
    assert_eq!(unknown["ends_with_it"], false);
    let reason = unknown["reason"].as_str().unwrap();
    assert!(reason.contains("end it in the AWS console"), "{reason}");
    cloud.finish().await;
}

/// The tag of this installation, and nothing of a system.
fn tags(cloud: &Cloud) -> Vec<(&'static str, &'static str)> {
    let system = triple_c_web::systems::SystemId(uuid::Uuid::from_u128(7));
    let all = tags_of(cloud.state().installation, system);
    all.into_iter()
        .map(|(key, value)| (key, &*value.leak()))
        .collect()
}

/// It costs money, and nobody here knows it. Admins see it, and it is never ended by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_in_no_row_is_shown_and_left_alone() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    let stray = cloud.ec2.add(ACCOUNT, &tags(&cloud));
    let other = cloud.ec2.add(ACCOUNT, &[("Name", "database")]);
    let copy: Vec<_> = tags_of(cloud.state().installation, system);
    let copy: Vec<_> = copy.iter().map(|(key, value)| (*key, &**value)).collect();
    let copy = cloud.ec2.add(ACCOUNT, &copy);
    look(&cloud).await;
    let platform = cloud.platform().await;
    let unknown = platform["unknown_instances"].as_array().unwrap();
    let of = |id: &str| unknown.iter().find(|one| one["instance"] == id);
    assert_eq!(unknown.len(), 2, "{unknown:?}");
    assert_eq!(of(stray.as_str()).unwrap()["is_running"], true);
    assert!(of(stray.as_str()).unwrap().get("reason").is_none());
    let reason = of(copy.as_str()).unwrap()["reason"].as_str().unwrap();
    assert!(reason.contains("another machine"));
    assert_eq!(of(copy.as_str()).unwrap()["ends_with_it"], false);
    assert!(of(other.as_str()).is_none());
    assert_eq!(cloud.count("TerminateInstances"), 0);
    // One that has ended costs nothing any more.
    cloud.by_hand("TerminateInstances", &stray);
    look(&cloud).await;
    assert_eq!(
        cloud.platform().await["unknown_instances"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    cloud.finish().await;
}

/// Both see all instances of the account. None is unknown because the other has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_platforms_in_one_account_know_each_others_machines() {
    let mut cloud = Cloud::new().await;
    let first = cloud.platform;
    cloud.created("box").await;
    let mut fields = common::cloud::fields();
    fields["name"] = json!("Second");
    let reply = cloud
        .admin
        .send(Method::POST, "/api/platforms", Some(fields.clone()))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    cloud.platform = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    cloud.size = cloud.add_size("Small", "t3.medium", 30).await;
    cloud.check().await;
    cloud.open(fields).await;
    let (other, _) = cloud.created("other").await;
    look(&cloud).await;
    for platform in [cloud.platform, first] {
        cloud.platform = platform;
        let shown = cloud.platform().await;
        assert!(shown["unreachable_since"].is_null());
        assert_eq!(shown["unknown_instances"], json!([]));
        assert_eq!(shown["unseen_instances"], json!([]));
    }
    assert_eq!(cloud.row(other).await.power, Some(Power::Running));
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_without_its_tags_is_shown() {
    let cloud = Cloud::new().await;
    let (system, id) = cloud.created("box").await;
    cloud.ec2.set_tags(&id, &[("Name", "database")]);
    cloud.by_hand("StopInstances", &id);
    look(&cloud).await;
    let platform = cloud.platform().await;
    let shown = json!([{ "system": system.0, "instance": id.as_str() }]);
    assert_eq!(platform["untagged_instances"], shown);
    // It may be anybody's, so what it does says nothing.
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));
    cloud.finish().await;
}

/// The list is from before a job that has ended meanwhile, or that goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_job_does_is_not_spoilt_by_an_older_answer() {
    let cloud = Arc::new(Cloud::with(|_| {}, |timing| timing.settles = NEVER).await);
    let (system, _) = cloud.created("box").await;
    // Its job is too young: AWS may show what was before.
    cloud.by_hand("StopInstances", &cloud.row(system).await.instance.unwrap());
    look(&cloud).await;
    assert_eq!(cloud.row(system).await.power, Some(Power::Running));

    // One that is being made is not unknown.
    cloud.inside.lock().unwrap().waits = true;
    let new = cloud.create("new").await;
    let worker = cloud.worker();
    cloud.ec2.fail_each("RunInstances", How::LoseAnswer);
    cloud.asked("RunInstances", 2).await;
    look(&cloud).await;
    assert_eq!(cloud.platform().await["unknown_instances"], json!([]));
    cloud.ec2.recover();
    cloud.inside.lock().unwrap().waits = false;
    soon(async { common::jobs::ended(cloud.pool(), new).await }).await;
    worker.stop().await;
    let cloud = Arc::into_inner(cloud).unwrap();
    cloud.finish().await;
}
