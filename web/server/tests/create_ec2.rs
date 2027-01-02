//! A person gets a system at AWS, or is told why not. **One order makes one machine**, and
//! whatever goes wrong, no machine is left that nobody knows of.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{json, Value};
use triple_c_web::machines::Power;

mod common;

use common::cloud::{fields, Cloud};
use common::creation::NO_IMAGE;
use common::ec2::{How, ACCOUNT, OTHER_ACCOUNT, OTHER_SUBNET, SUBNET};
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::{soon, until};
use common::sign_in::count;

const MINUTE: Duration = Duration::from_secs(60);

fn run(cloud: &Cloud) -> Vec<common::ec2::Call> {
    let mut calls = cloud.ec2.calls();
    calls.retain(|call| call.action == "RunInstances" && !call.parameters.contains_key("DryRun"));
    calls
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_gets_a_system() {
    let cloud = Cloud::new().await;
    let (system, instance) = cloud.created("box").await;
    cloud.assert_whole(system, "").await;

    let runs = run(&cloud);
    assert_eq!(runs.len(), 1);
    let sent = &runs[0].parameters;
    let row = cloud.row(system).await;
    let token = row.launch_job.unwrap().to_string();
    assert_eq!(sent["ClientToken"], token);
    assert_eq!(sent["NetworkInterface.1.SubnetId"], SUBNET);
    assert_eq!(sent["InstanceType"], "t3.medium");
    let tags = cloud.ec2.tags(&instance);
    assert_eq!(tags["triple-c-system"], system.0.to_string());

    // What is in the user data, and nothing more: it can be read on the machine.
    let files = cloud.inside.lock().unwrap().files.clone();
    assert_eq!(files.len(), 1);
    let mut file = files[0].clone();
    let token = file["token"].take();
    assert_eq!(
        file,
        json!({
            "version": 1,
            "system": system.0,
            "token": null,
            "connector": {
                "url": "wss://192.0.2.10/connect", "ca": null, "agent": "127.0.0.1:47900",
            },
            "workspace": { "image": "image:1" },
            "data": { "new": true },
        })
    );
    // Nor is the token anywhere in the database.
    let token = token.as_str().unwrap();
    let jobs: Vec<String> = sqlx::query_scalar("SELECT to_jsonb(j)::text FROM jobs j")
        .fetch_all(cloud.pool())
        .await
        .unwrap();
    assert!(jobs.iter().all(|job| !job.contains(token)));

    let shown = cloud.shown(system).await;
    assert_eq!(shown["state"], "running");
    assert_eq!(
        shown["can"],
        json!({ "rebuild": false, "snapshots": false, "updates": false })
    );
    assert!(shown.get("rebuild_warning").is_none());
    assert_eq!(shown["updates"], Value::Null);
    assert_eq!(shown["snapshots"], Value::Null);
    assert_eq!(shown["is_billed"], true);
    let platform = cloud.platform().await;
    assert_eq!(platform["in_use"]["systems"], 1);
    assert_eq!(platform["unknown_instances"], json!([]));
    cloud.finish().await;
}

/// While AWS makes it, the token is in the job, but nobody can read it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_token_waits_sealed() {
    let cloud = Cloud::new().await;
    cloud.inside.lock().unwrap().waits = true;
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.in_step(system, "enrol").await;
    until(|| !cloud.inside.lock().unwrap().files.is_empty()).await;
    let token = cloud.inside.lock().unwrap().files[0]["token"].clone();
    let (_, _, data) = cloud.job(system).await;
    assert!(data["user_data"].is_string());
    assert!(!data.to_string().contains(token.as_str().unwrap()));
    // It counts while it is made: cores, memory and disk.
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
    cloud.inside.lock().unwrap().waits = false;
    assert_eq!(ended(cloud.pool(), system).await.0, "done");
    worker.stop().await;
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_aws_shows_late_is_waited_for() {
    let cloud = Cloud::new().await;
    cloud.ec2.unseen_for(5);
    cloud.ec2.untagged_for(5);
    cloud.ec2.changes_take(Duration::from_millis(50));
    let (system, _) = cloud.created("box").await;
    cloud.assert_whole(system, "").await;
    assert_eq!(run(&cloud).len(), 1);
    cloud.finish().await;
}

/// It is over before it ran: such as when its disks cannot be made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_ends_right_after_pending_is_told() {
    let cloud = Cloud::new().await;
    cloud.ec2.end_at_once(Some("Client.VolumeLimitExceeded"));
    let system = cloud.create("box").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    let error = error.unwrap();
    assert!(error.contains("Client.VolumeLimitExceeded"), "{error}");
    cloud.assert_nothing(system, "").await;
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 0);
    cloud.finish().await;
}

/// Somebody ends it in the console while it is waited for. Nobody waits for ever then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_is_ended_before_it_enrols_is_noticed() {
    let cloud = Cloud::new().await;
    cloud.inside.lock().unwrap().waits = true;
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.in_step(system, "enrol").await;
    let id = cloud.row(system).await.instance.unwrap();
    cloud.by_hand("TerminateInstances", &id);
    let (state, error) = ended(cloud.pool(), system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("did not keep"));
    worker.stop().await;
    cloud.assert_nothing(system, "").await;
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_room_in_one_zone_the_next_order_takes_another() {
    let cloud = Cloud::with(
        |platform| platform["subnets"] = json!([SUBNET, OTHER_SUBNET]),
        |_| {},
    )
    .await;
    let before = cloud.ec2.calls().len();
    // The launch comes after the subnet and the image.
    cloud
        .ec2
        .fail(before + 3, How::Refuse("InsufficientInstanceCapacity"));
    let first = cloud.create("first").await;
    let (state, error) = cloud.run(first).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("create it again"));
    // It is certain that there is none, so nothing was looked for or ended.
    assert_eq!(cloud.count("TerminateInstances"), 0);
    cloud.assert_nothing(first, "").await;
    let (second, _) = cloud.created("second").await;
    cloud.assert_whole(second, "").await;
    let runs = run(&cloud);
    let subnets: Vec<&str> = runs
        .iter()
        .map(|run| &*run.parameters["NetworkInterface.1.SubnetId"])
        .collect();
    assert_eq!(subnets, [SUBNET, OTHER_SUBNET]);
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limits_of_the_account_are_told() {
    let cloud = Cloud::new().await;
    for (code, told) in [
        ("VcpuLimitExceeded", "ask an administrator"),
        ("InstanceLimitExceeded", "ask an administrator"),
        ("UnauthorizedOperation", ""),
    ] {
        cloud.ec2.fail_each("RunInstances", How::Refuse(code));
        let system = cloud.create(code).await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "failed", "{code}");
        assert!(error.unwrap().contains(told), "{code}");
        cloud.ec2.recover();
        cloud.assert_nothing(system, code).await;
    }
    cloud.finish().await;
}

/// AWS takes only a few launches a second for the whole account. That is no failure: the same
/// is sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_that_comes_too_soon_is_sent_again() {
    let cloud = Cloud::new().await;
    // The first ones are too many, and later there is room.
    cloud.ec2.takes_launches(0.0, 0.0);
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    // More often than anything that counts as a failure is tried.
    cloud.asked("RunInstances", 12).await;
    cloud.ec2.recover();
    assert_eq!(ended(cloud.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    cloud.assert_whole(system, "").await;
    let runs = run(&cloud);
    assert!(runs.iter().all(|run| run.body == runs[0].body));
    cloud.finish().await;
}

/// Whatever becomes of a call that the job makes, there is one machine at the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_go_wrong_once() {
    let inputs = common::cases::pairs(
        (1..=6).collect(),
        &[
            How::LoseAnswer,
            How::LoseRequest,
            How::Garble,
            How::Refuse("InternalError"),
            How::Refuse("RequestLimitExceeded"),
            How::Refuse("Unavailable"),
        ],
    );
    common::cases::all(inputs, |(call, how)| async move {
        let cloud = Cloud::new().await;
        let case = format!("{call} {how:?}");
        cloud.ec2.fail(cloud.ec2.calls().len() + call, how);
        let system = cloud.create("box").await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "done", "{case}: {error:?}");
        cloud.assert_whole(system, &case).await;
        // What was sent twice was the same to the letter.
        let runs = run(&cloud);
        assert!(runs.iter().all(|run| run.body == runs[0].body), "{case}");
        cloud.finish().await;
        None
    })
    .await;
}

/// The service dies at each call, and another goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_be_the_last() {
    #[derive(Debug, Clone, Copy)]
    enum Dies {
        WithoutAnswer,
        Before,
        WithAnswer,
    }
    let deaths = [Dies::WithoutAnswer, Dies::Before, Dies::WithAnswer];
    let inputs = common::cases::pairs((1..=6).collect(), &deaths);
    common::cases::all(inputs, |(call, dies)| async move {
        let cloud = Cloud::new().await;
        let case = format!("{call} {dies:?}");
        let number = cloud.ec2.calls().len() + call;
        match dies {
            Dies::WithoutAnswer => cloud.ec2.fail(number, How::Late(HOUR)),
            Dies::Before => cloud.ec2.fail(number, How::Away(Duration::from_millis(1))),
            Dies::WithAnswer => {}
        }
        let system = cloud.create("box").await;
        let worker = cloud.worker();
        cloud.called(system, number).await;
        worker.kill().await;
        expire_leases(cloud.pool()).await;
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "done", "{case}: {error:?}");
        cloud.assert_whole(system, &case).await;
        let runs = run(&cloud);
        // One that got no connection may have asked again before it was ended.
        let most = if matches!(dies, Dies::Before) { 3 } else { 2 };
        assert!(runs.len() <= most, "{case}: {}", runs.len());
        assert!(runs.iter().all(|run| run.body == runs[0].body), "{case}");
        cloud.finish().await;
        None
    })
    .await;
}

/// The first is only slow, and its lease is over. Both send the same, which makes one machine,
/// and the slow one changes nothing any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_make_one_machine() {
    let cloud = Cloud::new().await;
    let number = cloud.ec2.calls().len() + 3;
    cloud.ec2.fail(number, How::Late(Duration::from_secs(2)));
    let system = cloud.create("box").await;
    let slow = cloud.worker();
    cloud.asked("RunInstances", 1).await;
    expire_leases(cloud.pool()).await;
    let other = cloud.worker();
    assert_eq!(ended(cloud.pool(), system).await.0, "done");
    let row = cloud.row(system).await;
    cloud.assert_whole(system, "").await;
    slow.stop().await;
    other.stop().await;
    let after = cloud.row(system).await;
    assert_eq!(
        (after.instance, after.power),
        (row.instance, Some(Power::Running))
    );
    assert_eq!(cloud.ec2.states().len(), 1);
    cloud.finish().await;
}

/// What was noted is sent, whatever the platform says by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_noted_launch_does_not_change() {
    let cloud = Cloud::new().await;
    cloud.ec2.fail_each("RunInstances", How::LoseAnswer);
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.asked("RunInstances", 1).await;
    let mut other = fields();
    other["subnets"] = json!([OTHER_SUBNET]);
    other["enabled"] = json!(true);
    let reply = cloud.put(other).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let sent = cloud.count("RunInstances");
    cloud.asked("RunInstances", sent + 2).await;
    cloud.ec2.recover();
    assert_eq!(ended(cloud.pool(), system).await.0, "done");
    worker.stop().await;
    cloud.assert_whole(system, "").await;
    let runs = run(&cloud);
    assert!(runs.iter().all(|run| run.body == runs[0].body));
    cloud.finish().await;
}

/// After a while AWS may have forgotten the launch, and would make a second machine of the same
/// request. So it is only looked for then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_sent_again_after_a_while() {
    let cloud = Cloud::with(|_| {}, |timing| timing.resend = Duration::ZERO).await;
    cloud.ec2.fail_each("RunInstances", How::LoseAnswer);
    let system = cloud.create("box").await;
    assert_eq!(cloud.run(system).await, ("done".into(), None));
    cloud.assert_whole(system, "").await;
    assert_eq!(run(&cloud).len(), 1);
    cloud.finish().await;
}

/// Somebody has sent something else under this job. Whatever it made, it is not sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_another_request_with_its_token_the_instance_is_looked_for() {
    let cloud = Cloud::new().await;
    cloud.ec2.fail_each("RunInstances", How::LoseAnswer);
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.asked("RunInstances", 1).await;
    cloud.ec2.recover();
    cloud
        .ec2
        .fail_each("RunInstances", How::Refuse("IdempotentParameterMismatch"));
    let (state, error) = ended(cloud.pool(), system).await;
    assert_eq!(state, "done", "{error:?}");
    worker.stop().await;
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}

/// The first sending has made a machine, and nobody has heard of it. What AWS refuses
/// afterwards says nothing about that one: it is looked for, and found.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_after_a_lost_answer_does_not_say_that_there_is_none() {
    for dies in [false, true] {
        let resend = Duration::from_secs(5);
        let cloud = Cloud::with(|_| {}, |timing| timing.resend = resend).await;
        let number = cloud.ec2.calls().len() + 3;
        let first = match dies {
            true => How::Late(HOUR),
            false => How::LoseAnswer,
        };
        cloud.ec2.fail(number, first);
        cloud
            .ec2
            .fail_each("RunInstances", How::Refuse("UnauthorizedOperation"));
        let system = cloud.create("box").await;
        if dies {
            let worker = cloud.worker();
            cloud.asked("RunInstances", 1).await;
            worker.kill().await;
            expire_leases(cloud.pool()).await;
        }
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "done", "{dies}: {error:?}");
        cloud.assert_whole(system, "").await;
        assert!(run(&cloud).len() > 1, "it was not sent again");
        cloud.finish().await;
    }
}

/// The time for sending again counts from the first sending of which nobody knows what it did.
/// Before that AWS has nothing to forget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_certain_refusal_the_time_begins_anew() {
    let cloud = Cloud::new().await;
    cloud
        .ec2
        .fail_each("RunInstances", How::Refuse("UnauthorizedOperation"));
    let system = cloud.create("box").await;
    assert_eq!(cloud.run(system).await.0, "failed");
    assert!(cloud.count("RunInstances") > 0);
    let data = cloud.job(system).await.2;
    assert_eq!(data["so_far"], "NothingMade");
    assert_eq!(data["sent_at"], Value::Null);
    cloud.assert_nothing(system, "").await;
    cloud.finish().await;
}

/// A job that is about to send its launch for the first time, and nobody works on it.
async fn about_to_launch(cloud: &Cloud, name: &str) -> triple_c_web::systems::SystemId {
    let number = cloud.ec2.calls().len() + 3;
    cloud.ec2.fail(number, How::Away(Duration::from_millis(1)));
    let system = cloud.create(name).await;
    let worker = cloud.worker();
    cloud.called(system, number).await;
    worker.kill().await;
    expire_leases(cloud.pool()).await;
    assert_eq!(cloud.job(system).await.0, "launch");
    system
}

/// Whoever sends it goes by what was noted, and not by what the platform is now.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_goes_only_where_it_was_ordered() {
    let cloud = Cloud::new().await;
    let system = about_to_launch(&cloud, "box").await;
    sqlx::query("UPDATE platforms SET account = $1")
        .bind(OTHER_ACCOUNT)
        .execute(cloud.pool())
        .await
        .unwrap();
    let sent = cloud.count("RunInstances");
    let worker = cloud.worker();
    soon(async {
        while cloud.job(system).await.0 == "launch" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_eq!(cloud.count("RunInstances"), sent);
    assert!(cloud.ec2.states().is_empty());
    cloud.finish().await;
}

/// The token that the machine would get does not count any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_launched_for_a_system_that_was_disconnected_meanwhile() {
    let cloud = Cloud::new().await;
    let system = about_to_launch(&cloud, "box").await;
    let path = format!("/api/systems/{}/disconnect", system.0);
    let ann = cloud.setup.ann().await;
    let reply = ann.send(axum::http::Method::POST, &path, None).await;
    assert!(reply.status.is_success(), "{}", reply.text());
    let sent = cloud.count("RunInstances");
    let (state, _) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert_eq!(cloud.count("RunInstances"), sent);
    assert!(cloud.ec2.states().is_empty());
    cloud.finish().await;
}

/// User data that got into another job, whichever way, would let a machine in as another system.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_data_opens_only_as_that_of_its_job() {
    let cloud = Cloud::new().await;
    let first = about_to_launch(&cloud, "first").await;
    let sealed = cloud.job(first).await.2["user_data"].clone();
    cloud.run(first).await;
    let second = about_to_launch(&cloud, "second").await;
    sqlx::query("UPDATE jobs SET data = jsonb_set(data, '{user_data}', $2) WHERE system_id = $1")
        .bind(second)
        .bind(sealed)
        .execute(cloud.pool())
        .await
        .unwrap();
    let sent = cloud.count("RunInstances");
    let worker = cloud.worker();
    soon(async {
        loop {
            let tries = "SELECT error IS NOT NULL AND lease IS NULL FROM jobs WHERE system_id = $1";
            let tries = sqlx::query_scalar::<_, bool>(tries).bind(second);
            if tries.fetch_one(cloud.pool()).await.unwrap() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_eq!(cloud.count("RunInstances"), sent);
    assert_eq!(cloud.ec2.states().len(), 1);
    cloud.finish().await;
}

/// Its ID is known, and AWS does not show it for as long as the start and going back wait. It
/// is there all the same, so it stays known and counts, and the system's deletion ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_was_made_and_is_not_shown_is_not_written_off() {
    let cloud = Cloud::new().await;
    cloud.ec2.unseen_for(1_000_000_000);
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.in_step(system, "start").await;
    age(cloud.pool(), system, 11 * MINUTE).await;
    assert_eq!(ended(cloud.pool(), system).await.0, "failed");
    worker.stop().await;
    let row = cloud.row(system).await;
    let id = row.instance.expect("its ID is forgotten");
    assert!(row.launch_job.is_some());
    let error = cloud.shown(system).await["error"].to_string();
    assert!(error.contains("AWS has made a machine"), "{error}");
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
    let all = cloud.admin.get("/api/admin/systems").await.json();
    assert_eq!(all[0]["instance_id"], json!(id.as_str()));
    assert_eq!(all[0]["launch"], json!(row.launch_job));

    cloud.ec2.hide(id.as_str(), 0);
    triple_c_web::reconcile::once(cloud.state()).await;
    let platform = cloud.platform().await;
    assert_eq!(platform["unknown_instances"], json!([]));
    cloud.ask_to_delete(system, "box").await;
    assert_eq!(cloud.run(system).await.0, "done");
    assert_eq!(cloud.count("TerminateInstances"), 1);
    assert!(cloud.ec2.costs().0.is_empty());
    cloud.finish().await;
}

/// AWS turns a sending away for the rate of requests, and did nothing. What it says to the next
/// one is as certain as if that were the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_too_many_requests_a_refusal_is_still_certain() {
    let cloud = Cloud::new().await;
    let number = cloud.ec2.calls().len() + 3;
    cloud.ec2.fail(number, How::Refuse("RequestLimitExceeded"));
    cloud
        .ec2
        .fail_each("RunInstances", How::Refuse("InsufficientInstanceCapacity"));
    let system = cloud.create("box").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("no machine of this size left"));
    assert_eq!(cloud.count("RunInstances"), 2);
    cloud.assert_nothing(system, "").await;
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 0);
    assert_eq!(cloud.job(system).await.2["no_room"]["subnet"], SUBNET);
    cloud.finish().await;
}

/// AWS sometimes notices only after its answer that there is no room, or that the subnet has no
/// address left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_room_that_shows_in_another_way_also_leads_to_another_subnet() {
    for is_late in [true, false] {
        let cloud = Cloud::with(
            |platform| platform["subnets"] = json!([SUBNET, OTHER_SUBNET]),
            |_| {},
        )
        .await;
        match is_late {
            true => cloud
                .ec2
                .end_at_once(Some("Server.InsufficientInstanceCapacity")),
            false => cloud.ec2.fail_each(
                "RunInstances",
                How::Refuse("InsufficientFreeAddressesInSubnet"),
            ),
        }
        let first = cloud.create("first").await;
        let (state, error) = cloud.run(first).await;
        assert_eq!(state, "failed", "{is_late}");
        // Another size has no address there either.
        let is_told = error.unwrap().contains("another size does not help");
        assert_eq!(is_told, !is_late);
        cloud.ec2.end_at_once(None);
        cloud.ec2.recover();
        let second = cloud.create("second").await;
        assert_eq!(cloud.run(second).await.0, "done", "{is_late}");
        let runs = run(&cloud);
        let subnet = |run: &common::ec2::Call| {
            let is_subnet = |name: &&String| name.ends_with("SubnetId");
            let name = run.parameters.keys().find(is_subnet).unwrap();
            run.parameters[name].clone()
        };
        assert_eq!(subnet(&runs[0]), SUBNET, "{is_late}");
        assert_eq!(subnet(runs.last().unwrap()), OTHER_SUBNET, "{is_late}");
        cloud.finish().await;
    }
}

/// The service was down between the order and its first sending. The machine could not enrol
/// any more. One that may have been made is looked for all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_order_that_is_too_old_is_not_sent() {
    let old = "UPDATE jobs SET data = jsonb_set(data, '{ordered_at}',
                   to_jsonb(now() - interval '16 minutes')) WHERE system_id = $1";
    let timing = |timing: &mut triple_c_web::machines::MachineTiming| timing.order = 15 * MINUTE;
    for (was_sent, is_noted) in [(false, false), (true, true), (true, false)] {
        let case = format!("{was_sent} {is_noted}");
        let cloud = Cloud::with(|_| {}, timing).await;
        let system = match was_sent {
            true => {
                cloud.ec2.fail_each("RunInstances", How::LoseAnswer);
                let system = cloud.create("box").await;
                let worker = cloud.worker();
                cloud.asked("RunInstances", 1).await;
                worker.kill().await;
                expire_leases(cloud.pool()).await;
                cloud.ec2.recover();
                system
            }
            false => about_to_launch(&cloud, "box").await,
        };
        if !is_noted {
            // As before that try, also in a backup from then.
            let before = "UPDATE jobs SET data = data - 'so_far' - 'sent_at'
                          WHERE system_id = $1";
            let before = sqlx::query(before).bind(system);
            before.execute(cloud.pool()).await.unwrap();
        }
        let old = sqlx::query(old).bind(system).execute(cloud.pool()).await;
        assert_eq!(old.unwrap().rows_affected(), 1);
        let sent = cloud.count("RunInstances");
        let (state, error) = cloud.run(system).await;
        assert_eq!(cloud.count("RunInstances"), sent, "{case}");
        match was_sent {
            true => {
                assert_eq!(state, "done", "{case}: {error:?}");
                cloud.assert_whole(system, "").await;
            }
            false => {
                assert_eq!(state, "failed");
                assert!(error.unwrap().contains("too much time went by"));
                cloud.assert_nothing(system, "").await;
            }
        }
        cloud.finish().await;
    }
}

/// AWS never says what became of the launch. That has an end, an admin is told, and what
/// appears later is shown and can be ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_that_nobody_knows_of_ends_and_is_told() {
    let cloud = Cloud::new().await;
    cloud.ec2.fail_each("RunInstances", How::LoseRequest);
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.asked("RunInstances", 2).await;
    age(cloud.pool(), system, 11 * MINUTE).await;
    let (state, _) = ended(cloud.pool(), system).await;
    worker.stop().await;
    assert_eq!(state, "failed");
    let row = cloud.row(system).await;
    assert!(row.launch_job.is_some() && row.instance.is_none());
    let error = cloud.shown(system).await["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(error.contains("AWS may have made a machine"), "{error}");
    let all = cloud.admin.get("/api/admin/systems").await.json();
    assert_eq!(all[0]["is_made"], true);
    assert_eq!(all[0]["error"], json!(error));
    // It may cost money, so it counts.
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);

    // The request was on its way for long: AWS gets it only now.
    let sent = run(&cloud)[0].parameters.clone();
    cloud.ec2.ask(ACCOUNT, &sent).unwrap();
    triple_c_web::reconcile::once(cloud.state()).await;
    let platform = cloud.platform().await;
    let unknown = platform["unknown_instances"].as_array().unwrap();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0]["system"], json!(system.0));
    assert_eq!(unknown[0]["ends_with_it"], true);
    assert!(unknown[0]["reason"]
        .as_str()
        .unwrap()
        .contains("delete that system"));
    assert_eq!(cloud.ec2.costs().0.len(), 1);

    cloud.ask_to_delete(system, "box").await;
    cloud.run(system).await;
    assert!(cloud.found(system).await.is_none());
    assert!(cloud.ec2.costs().0.is_empty());
    cloud.finish().await;
}

/// The key stops working when the machine is there already. The job does not end before the
/// machine has, and says that somebody has to help.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_is_refused_half_way_leaves_nothing_running() {
    let cloud = Cloud::new().await;
    cloud.inside.lock().unwrap().waits = true;
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.in_step(system, "enrol").await;
    cloud
        .ec2
        .fail_each("TerminateInstances", How::Refuse("UnauthorizedOperation"));
    age(cloud.pool(), system, 11 * MINUTE).await;
    soon(async {
        loop {
            let error = cloud.shown(system).await["error"].to_string();
            if error.contains("setup.sh access") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(cloud.ec2.costs().0.len(), 1);
    // As long as it runs, it counts.
    assert_eq!(cloud.platform().await["in_use"]["running_cores"], 2);
    cloud.ec2.recover();
    assert_eq!(ended(cloud.pool(), system).await.0, "failed");
    worker.stop().await;
    cloud.assert_nothing(system, "").await;
    cloud.finish().await;
}

/// The service signs in anew with whatever the platform has by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_can_be_changed_while_a_system_is_made() {
    let cloud = Cloud::new().await;
    cloud.inside.lock().unwrap().waits = true;
    let system = cloud.create("box").await;
    let worker = cloud.worker();
    cloud.in_step(system, "enrol").await;
    let id = cloud.ec2.key_in(ACCOUNT).id;
    let sealed_with = format!("{id}:{}", common::aws::SECRET);
    let mut changed = fields();
    changed["key"] = json!(sealed_with);
    changed["enabled"] = json!(true);
    let path = format!("/api/platforms/{}", cloud.platform);
    let reply = cloud
        .admin
        .send(axum::http::Method::PUT, &path, Some(changed))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    until(|| cloud.ec2.calls().iter().any(|call| call.signed_by == id)).await;
    cloud.inside.lock().unwrap().waits = false;
    assert_eq!(ended(cloud.pool(), system).await.0, "done");
    worker.stop().await;
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}

/// The key is of somebody else's account by now. Nothing is made there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_made_in_another_account() {
    let cloud = Cloud::new().await;
    let system = cloud.create("box").await;
    let id = cloud.ec2.key_in(OTHER_ACCOUNT).id;
    let mut changed = fields();
    changed["key"] = json!(format!("{id}:{}", common::aws::SECRET));
    changed["enabled"] = json!(true);
    let path = format!("/api/platforms/{}", cloud.platform);
    let reply = cloud
        .admin
        .send(axum::http::Method::PUT, &path, Some(changed))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("another account"));
    assert_eq!(cloud.count("RunInstances"), 0);
    assert!(cloud.ec2.states().is_empty());
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_workspace_that_does_not_come_up_is_removed() {
    let cloud = Cloud::with(
        |platform| platform["image"] = json!(format!("{NO_IMAGE}:1")),
        |timing| timing.workspace = Duration::from_millis(300),
    )
    .await;
    let system = cloud.create("box").await;
    let (state, error) = cloud.run(system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("workspace did not come up"));
    cloud.assert_nothing(system, "").await;
    cloud.finish().await;
}

/// Going back is cut off at each call, and goes on until the machine has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_of_going_back_may_be_the_last() {
    let hows = [
        How::Late(HOUR),
        How::Away(Duration::from_millis(1)),
        How::LoseAnswer,
        How::Refuse("InternalError"),
    ];
    let inputs = common::cases::pairs((1..=6).collect(), &hows);
    common::cases::all(inputs, |(call, how)| async move {
        let cloud = Cloud::new().await;
        let case = format!("{call} {how:?}");
        cloud.inside.lock().unwrap().waits = true;
        let system = cloud.create("box").await;
        let worker = cloud.worker();
        cloud.in_step(system, "enrol").await;
        worker.stop().await;
        let number = cloud.ec2.calls().len() + call;
        cloud.ec2.fail(number, how);
        age(cloud.pool(), system, 11 * MINUTE).await;
        let worker = cloud.worker();
        cloud.called(system, number).await;
        worker.kill().await;
        expire_leases(cloud.pool()).await;
        let (state, _) = cloud.run(system).await;
        assert_eq!(state, "failed", "{case}");
        cloud.assert_nothing(system, &case).await;
        cloud.finish().await;
        None
    })
    .await;
}

/// The platform's own limit and those of a person count what is being made too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_of_the_platform_holds() {
    let cloud = Cloud::with(|platform| platform["max_systems"] = json!(2), |_| {}).await;
    let ann = cloud.setup.ann().await;
    // At the same time, and nobody has begun with them.
    let asked = ["a", "b", "c", "d"].map(|name| cloud.ask(&ann, name));
    let replies = futures_util::future::join_all(asked).await;
    let taken = replies.iter().filter(|r| r.status == StatusCode::ACCEPTED);
    assert_eq!(taken.count(), 2);
    assert_eq!(count(cloud.pool(), "systems").await, 2);
    cloud.finish().await;
}

/// The last check knew nothing of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_size_can_be_used_only_after_a_check() {
    let mut cloud = Cloud::new().await;
    let ann = cloud.setup.ann().await;
    let old = cloud.size;
    cloud.size = cloud.add_size("Large", "t3.large", 50).await;
    assert_eq!(cloud.platform().await["checked_at"], Value::Null);
    for size in [old, cloud.size] {
        cloud.size = size;
        let reply = cloud.ask(&ann, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(reply.text().contains("check it first"), "{}", reply.text());
    }
    assert_eq!(count(cloud.pool(), "jobs").await, 0);
    // So nobody is offered one, while admins still see what there is.
    assert_eq!(ann.get("/api/sizes").await.json(), json!([]));
    let sizes = cloud.platform().await["sizes"].clone();
    assert_eq!(sizes.as_array().unwrap().len(), 2);
    cloud.check().await;
    let sizes = ann.get("/api/sizes").await.json();
    assert_eq!(sizes.as_array().unwrap().len(), 2);
    let reply = cloud.ask(&ann, "box").await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    cloud.finish().await;
}
