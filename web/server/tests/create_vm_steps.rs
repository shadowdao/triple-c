//! Single steps of a creation where the VM, the platform or an answer is not as
//! usual.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use triple_c_web::jobs::{unfinished_of, JobTiming, Work};
use triple_c_web::machines::{self, MachineTiming, MachineWork, Needs};
use triple_c_web::systems::SystemId;

mod common;

use common::cases::*;
use common::creation::{patient, with_addresses, Site, ENROL_FILE};
use common::jobs::{age, ended, quick, HOUR};
use common::machine::{soon, until};
use common::proxmox::{How, FIRST, POOL, TEMPLATE};

fn count(site: &Site, of: &str) -> usize {
    let calls = site.proxmox.calls();
    calls.iter().filter(|call| kind(call) == of).count()
}

/// The first clone fails after a while, and the second is under way as long.
/// What is known of the first says nothing about the second.
#[tokio::test]
async fn a_second_clone_is_waited_for_like_the_first() {
    let site = Site::with(|_| {}, |t| t.clone = Duration::from_millis(2800)).await;
    const TIME: Duration = Duration::from_secs(2);
    site.proxmox.tasks_take(TIME);
    let system = site.create("box").await;
    let before = site.proxmox.calls().len();
    At::First(FORWARD[0]).when(&site, before, |p, n| p.fail(n, How::FailTask));
    let worker = site.worker();
    until(|| count(&site, FORWARD[0]) == 1).await;
    site.proxmox.lose_answer_to("/clone ", TIME);
    until(|| count(&site, FORWARD[0]) == 2).await;
    until(|| site.proxmox.config(FIRST).contains_key("scsi0")).await;
    site.proxmox.tasks_take(Duration::from_millis(1));
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(count(&site, FORWARD[0]), 2);
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_clone_that_fails_each_time_is_given_up() {
    let site = Site::with(with_addresses, |_| {}).await;
    let system = site.create("box").await;
    let before = site.proxmox.calls().len();
    At::First(FORWARD[0]).when(&site, before, |p, n| p.fail_from(n, How::FailTask));
    let error = fails(&site, system).await;
    assert_eq!(error, "copying the template failed at Proxmox");
    assert_eq!(count(&site, FORWARD[0]), 4);
    site.assert_nothing(system, "").await;
    site.finish().await;
}

/// It is in sight before it has its disks.
#[tokio::test]
async fn a_clone_that_is_locked_is_not_looked_into() {
    let (site, system, before) = about_to("clone").await;
    site.proxmox.power_off(FIRST);
    let disk = site.proxmox.config(FIRST)["scsi0"].clone();
    site.proxmox.set(FIRST, "lock", "clone");
    site.proxmox.unset(FIRST, "scsi0");
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before + 40).await;
    assert_eq!(site.place(system).await, ("clone".into(), "forward".into()));
    site.proxmox.set(FIRST, "scsi0", &disk);
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.finish().await;
}

/// A restore, for example, puts other disks there for a while.
#[tokio::test]
async fn a_vm_that_is_locked_is_not_given_up_for_its_disks() {
    let (site, system, before) = about_to_go_back().await;
    site.proxmox.set(FIRST, "lock", "restore");
    site.proxmox.set(FIRST, "scsi2", "local-zfs:vm-8200-disk-7");
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before + 60).await;
    assert_eq!(ended_already(&site, system).await, None);
    site.proxmox.unset(FIRST, "scsi2");
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(guests(&site), [0; 0]);
    assert_eq!(site.row(system).await.vmid, None);
    site.finish().await;
}

/// Somebody else is at work on it, so nothing more is done to it.
#[tokio::test]
async fn a_vm_with_an_odd_disk_is_not_set_up() {
    for step in ["configure", "data_disk"] {
        let (site, system, _) = about_to(step).await;
        site.proxmox.power_off(FIRST);
        site.proxmox.set(FIRST, "sata0", "local-zfs:vm-8200-disk-7");
        let changes = site.proxmox.changes().len();
        let error = fails(&site, system).await;
        assert!(error.contains("it has a disk in sata0"), "{step}: {error}");
        assert_eq!(site.proxmox.changes().len(), changes, "{step}");
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

const MOVED: &str = r#"{"addressing": {"first": "198.51.100.10", "last": "198.51.100.12",
    "prefix": 24, "gateway": "198.51.100.1", "dns": ["198.51.100.1"]}}"#;
const GATEWAY: &str = r#"{"addressing": {"first": "192.0.2.20", "last": "192.0.2.22",
    "prefix": 24, "gateway": "192.0.2.10", "dns": ["192.0.2.1"]}}"#;

/// The check says so, but nobody has to ask for one.
#[tokio::test]
async fn what_only_a_bad_template_has_is_not_copied() {
    let card = "virtio=BC:24:11:00:00:00,bridge=vmbr1";
    for (name, value) in [("net1", card), ("onboot", "1")] {
        let site = Site::with(with_addresses, |_| {}).await;
        site.proxmox.set(TEMPLATE, name, value);
        let system = site.create("box").await;
        let error = fails(&site, system).await;
        let expected = format!("template has {name} set");
        assert!(error.contains(&expected), "{error}");
        assert_eq!(count(&site, FORWARD[8]), 0);
        site.assert_nothing(system, "").await;
        site.finish().await;
    }
}

#[tokio::test]
async fn a_network_that_was_changed_meanwhile_is_not_guessed() {
    for (network, address) in [
        (
            Some("{\"addressing\": \"dhcp\", \"blocked\": [], \"allowed\": []}"),
            None,
        ),
        (None, Some("UPDATE machines SET address = NULL")),
        // Its gateway cannot be reached from the address that the VM would get.
        (Some(MOVED), None),
        // The address is the gateway's now.
        (Some(GATEWAY), None),
    ] {
        let (site, system, _) = about_to("configure").await;
        site.proxmox.power_off(FIRST);
        if let Some(network) = network {
            sqlx::query("UPDATE platforms SET network = $1::jsonb")
                .bind(network)
                .execute(site.pool())
                .await
                .unwrap();
        }
        if let Some(address) = address {
            sqlx::query(address).execute(site.pool()).await.unwrap();
        }
        let error = fails(&site, system).await;
        assert!(error.contains("network was changed meanwhile"), "{error}");
        assert_eq!(count(&site, FORWARD[2]), 1, "only the first time");
        site.finish().await;
    }
}

/// So that it can say what is wrong, and not only that it took too long.
#[tokio::test]
async fn each_step_has_more_time_than_what_it_waits_for() {
    let usual = MachineTiming::default();
    for (step, waits) in [
        ("clone", usual.clone),
        ("start", usual.agent),
        ("enrol", usual.enrol),
        ("verify", usual.workspace),
    ] {
        let (site, system, _) = about_to(step).await;
        let jobs = unfinished_of(site.pool(), &[system]).await.unwrap();
        let limit = MachineWork(site.state().clone()).limit(&jobs[&system]);
        assert!(limit.unwrap() > waits, "{step}");
        site.finish().await;
    }
}

#[tokio::test]
async fn a_machine_that_is_ready_has_not_failed() {
    let (site, system, _) = about_to("verify").await;
    sqlx::query("UPDATE machines SET failure = 'an old reason'")
        .execute(site.pool())
        .await
        .unwrap();
    succeeds(&site, system).await;
    assert_eq!(site.row(system).await.failure, None);
    site.finish().await;
}

/// The row is what tells an admin about a VM that is left.
#[tokio::test]
async fn disks_are_saved_before_anything_is_undone() {
    let (site, system, _) = about_to_go_back().await;
    let (os, data) = {
        let row = site.row(system).await;
        (row.os_volume, row.data_volume)
    };
    sqlx::query("UPDATE machines SET os_volume = NULL, data_volume = NULL")
        .execute(site.pool())
        .await
        .unwrap();
    site.proxmox.refuse("/status/stop", usize::MAX);
    let worker = site.worker();
    until(|| count(&site, BACK[0]) > 0).await;
    worker.kill().await;
    let row = site.row(system).await;
    assert!(os.is_some() && data.is_some());
    assert_eq!((row.os_volume, row.data_volume), (os, data));
    site.finish().await;
}

/// The start would make it.
#[tokio::test]
async fn a_vm_with_a_pending_disk_is_not_started() {
    let (site, system, _) = about_to("start").await;
    site.proxmox.power_off(FIRST);
    let same = site.proxmox.volume(FIRST, "scsi1").unwrap();
    site.proxmox
        .set_pending(FIRST, "scsi1", &format!("{same},size=99G"));
    let started = count(&site, FORWARD[8]);
    let error = fails(&site, system).await;
    assert!(error.contains("its disks are not those"), "{error}");
    assert_eq!(count(&site, FORWARD[8]), started);
    site.assert_nothing(system, "").await;
    site.finish().await;
}

/// It may run, so it is neither started nor taken apart.
#[tokio::test]
async fn a_vm_whose_power_is_not_known_is_left_as_it_is() {
    for is_back in [false, true] {
        let (site, system, before) = match is_back {
            true => about_to_go_back().await,
            false => about_to("start").await,
        };
        site.proxmox.hide_power(true);
        let changes = site.proxmox.changes().len();
        let worker = site.worker();
        until(|| site.proxmox.calls().len() > before + 40).await;
        assert_eq!(site.proxmox.changes().len(), changes, "{is_back}");
        site.proxmox.hide_power(false);
        let expected = if is_back { "failed" } else { "done" };
        assert_eq!(ended(site.pool(), system).await.0, expected);
        worker.stop().await;
        site.finish().await;
    }
}

/// The name of a task that runs is in the job, for whoever looks.
#[tokio::test]
async fn a_job_says_which_task_it_waits_for() {
    let site = Site::new().await;
    let _system = site.create("box").await;
    site.proxmox
        .on_first(|call| kind(call) == FORWARD[8], |p, _| p.tasks_take(HOUR));
    let worker = site.worker();
    soon(async {
        let name = "SELECT data->'task'->>'name' FROM jobs";
        while sqlx::query_scalar::<_, Option<String>>(name)
            .fetch_one(site.pool())
            .await
            .unwrap()
            .as_deref()
            != Some("starting the machine")
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    worker.kill().await;
    site.finish().await;
}

/// Another copy of the service has the job by now, and its token.
#[tokio::test]
async fn whoever_lost_the_job_gives_the_vm_no_token() {
    let (site, _, before) = about_to("enrol").await;
    sqlx::query("UPDATE credentials SET state = 'revoked'")
        .execute(site.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET data = data - 'delivered'")
        .execute(site.pool())
        .await
        .unwrap();
    let writes = count(&site, FORWARD[10]);
    // The first look before the file is written.
    site.proxmox
        .fail(before + 1, How::Late(Duration::from_millis(500)));
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before).await;
    sqlx::query("UPDATE jobs SET lease = gen_random_uuid()")
        .execute(site.pool())
        .await
        .unwrap();
    // It goes as far as it can.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    until(|| site.proxmox.calls().len() > before + 2).await;
    assert_eq!(count(&site, FORWARD[10]), writes);
    worker.kill().await;
    site.finish().await;
}

/// How long it takes from the first call of this kind to the next call.
async fn next_call_after(kind: &'static str, how: Option<How>, call: Duration) -> Duration {
    let site = Site::new().await;
    let _system = site.create("box").await;
    let before = site.proxmox.calls().len();
    let first = At::First(kind);
    if let Some(how) = how {
        first.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
    }
    let worker = site.worker_with(JobTiming { call, ..quick() });
    let number = soon(async {
        loop {
            match first.number(&site, before) {
                Some(number) => return number,
                None => tokio::time::sleep(Duration::from_millis(1)).await,
            }
        }
    })
    .await;
    let made = Instant::now();
    until(|| site.proxmox.calls().len() > number).await;
    let took = made.elapsed();
    worker.kill().await;
    site.finish().await;
    took
}

/// A call without a clear answer may still have its effect a little later, so
/// nobody looks before that. After an answer there is nothing to wait for.
#[tokio::test]
async fn only_a_clear_answer_settles_a_call() {
    const CALL: Duration = Duration::from_secs(3);
    const CLONE: &str = FORWARD[0];
    let (failed, lost, garbled, refused, fine) = tokio::join!(
        // `fork_worker` can fail after it has let the task go.
        next_call_after(CLONE, Some(How::Refuse(500)), CALL),
        next_call_after(CLONE, Some(How::LoseAnswer), CALL),
        next_call_after(CLONE, Some(How::Garble), CALL),
        next_call_after(CLONE, Some(How::Refuse(403)), CALL),
        next_call_after(CLONE, None, CALL),
    );
    // Some of it was over when the test noticed the call: 0.4 s on a busy computer.
    let most = CALL / 2;
    let nearly = CALL - Duration::from_millis(300);
    assert!(failed > most, "{failed:?}");
    assert!(lost > most && garbled > most, "{lost:?} {garbled:?}");
    assert!(refused < nearly && fine < nearly, "{refused:?} {fine:?}");

    // One that begins no task has ended with any answer of Proxmox. A proxy may give these.
    const WRITE: &str = FORWARD[10];
    let (failed, proxys) = tokio::join!(
        next_call_after(WRITE, Some(How::Refuse(500)), CALL),
        next_call_after(WRITE, Some(How::Refuse(502)), CALL),
    );
    assert!(failed < nearly && proxys > most, "{failed:?} {proxys:?}");
}

/// Destroying is refused a few times, and then one look goes wrong. That is no
/// reason to forget the VM.
#[tokio::test]
async fn one_wrong_look_does_not_end_going_back() {
    const TIMES: usize = 3;
    for is_hidden in [true, false] {
        let long = |t: &mut MachineTiming| t.unproven = HOUR;
        let (site, system, _) = about_to_go_back_with(long).await;
        let is_delete = |call: &str| kind(call) == BACK[2];
        site.proxmox.refuse("DELETE", TIMES);
        let tags = site.proxmox.config(FIRST)["tags"].clone();
        let seen = AtomicUsize::new(0);
        site.proxmox.on_first(
            move |call| is_delete(call) && seen.fetch_add(1, Ordering::SeqCst) + 1 == TIMES,
            move |proxmox, _| match is_hidden {
                true => {
                    proxmox.move_to_pool(FIRST, None);
                    // What a look asks last about a guest that it does not see.
                    proxmox.on_first(
                        |call| call.contains("/cluster/nextid"),
                        |proxmox, _| proxmox.move_to_pool(FIRST, Some(POOL)),
                    );
                }
                false => {
                    proxmox.set(FIRST, "tags", "triple-c;tcs-another");
                    // The first of the next look but one.
                    let looks = AtomicUsize::new(0);
                    proxmox.on_first(
                        move |call| {
                            kind(call) == "GET cluster/resources"
                                && looks.fetch_add(1, Ordering::SeqCst) == 1
                        },
                        move |proxmox, _| proxmox.set(FIRST, "tags", &tags),
                    );
                }
            },
        );
        fails(&site, system).await;
        assert_eq!(count(&site, BACK[2]), TIMES + 1, "{is_hidden}");
        site.assert_nothing(system, "").await;
        site.finish().await;
    }
}

/// That destroying it was asked for does not say that it is gone, nor does it
/// that its disks were never seen.
#[tokio::test]
async fn a_vm_out_of_sight_keeps_its_vmid_and_address() {
    for forgotten in ["SELECT 1", "UPDATE machines SET os_volume = NULL"] {
        let (site, system, before) = about_to_go_back().await;
        site.proxmox.refuse("DELETE", 1);
        let begun = Instant::now();
        let destroy = At::First(BACK[2]);
        destroy.when(&site, before, |proxmox, _| {
            proxmox.move_to_pool(FIRST, None)
        });
        let worker = site.worker();
        until(|| destroy.number(&site, before).is_some()).await;
        sqlx::query(forgotten).execute(site.pool()).await.unwrap();
        assert_eq!(ended(site.pool(), system).await.0, "failed");
        worker.stop().await;
        assert!(begun.elapsed() >= patient().unproven);
        assert!(site.proxmox.guests().contains(&FIRST));
        assert_eq!(site.proxmox.destroyed(), [""; 0]);
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

/// How many looks go wrong does not matter, but for how long they do without a
/// good one between them.
#[tokio::test]
async fn a_good_look_ends_the_wait_for_a_proof() {
    let long = Duration::from_secs(600);
    assert_eq!(MachineTiming::default().unproven, long);
    let hide = |site: &Site, is_hidden: bool| {
        let pool = (!is_hidden).then_some(POOL);
        site.proxmox.move_to_pool(FIRST, pool);
    };
    // A lock shows as well that the VM is ours.
    for is_locked in [false, true] {
        let (site, system, _) = about_to_go_back_with(|t| t.unproven = long).await;
        site.proxmox.refuse("DELETE", usize::MAX);
        let looks = |n: usize| count(&site, "GET cluster/nextid") >= n;
        // It is stuck already for another reason, so that nothing else is noted
        // from here on.
        let worker = site.worker();
        until(|| count(&site, BACK[2]) > 0).await;
        age(site.pool(), system, HOUR).await;
        soon(async {
            let error = async || site.shown(system).await["error"].to_string();
            while !error().await.contains("administrator") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let already = count(&site, "GET cluster/nextid");
        hide(&site, true);
        until(|| looks(already + 10)).await;
        assert_eq!(ended_already(&site, system).await, None);
        // It is seen for a while, and nothing comes of it.
        if is_locked {
            site.proxmox.set(FIRST, "lock", "backup");
        }
        let calls = site.proxmox.calls().len();
        hide(&site, false);
        until(|| site.proxmox.calls().len() > calls + 60).await;
        age(site.pool(), system, HOUR).await;
        // Whatever was read of the job before is over then.
        let calls = site.proxmox.calls().len();
        until(|| site.proxmox.calls().len() > calls + 60).await;
        let already = count(&site, "GET cluster/nextid");
        hide(&site, true);
        until(|| looks(already + 10)).await;
        assert_eq!(ended_already(&site, system).await, None, "{is_locked}");
        // Out of sight for all of that time, it is left.
        age(site.pool(), system, long).await;
        assert_eq!(ended(site.pool(), system).await.0, "failed");
        worker.stop().await;
        assert_left_alone(&site, system).await;
        site.finish().await;
    }
}

/// What was left may still run, and takes what others cannot have then.
#[tokio::test]
async fn what_is_left_counts_until_it_was_seen_to_be_off() {
    for is_off in [false, true] {
        let (site, system, before) = about_to_go_back().await;
        let last = if is_off { BACK[2] } else { BACK[0] };
        site.proxmox.refuse("DELETE", usize::MAX);
        if !is_off {
            site.proxmox.refuse("/status/stop", usize::MAX);
        }
        let last = At::First(last);
        last.when(&site, before, |proxmox, _| {
            proxmox.move_to_pool(FIRST, None)
        });
        fails(&site, system).await;
        assert_eq!(site.proxmox.is_running(FIRST), !is_off);
        assert_left_alone(&site, system).await;
        let (cores, memory) = (16, 32768);
        let row = site.row(system).await;
        for (cores, memory_mib) in [(cores, 1), (1, memory)] {
            let mut tx = site.pool().begin().await.unwrap();
            let needs = Needs {
                new_system: true,
                cores,
                memory_mib,
            };
            let admitted = machines::admit(&mut tx, site.platform, site.setup.ann, needs).await;
            assert_eq!(admitted.is_ok(), is_off, "{admitted:?}");
            // The rest is there for others.
            let needs = Needs {
                new_system: true,
                cores: cores - if cores > 1 { row.cores } else { 0 },
                memory_mib: memory_mib - if memory_mib > 1 { row.memory_mib } else { 0 },
            };
            machines::admit(&mut tx, site.platform, site.setup.ann, needs)
                .await
                .unwrap();
        }
        site.finish().await;
    }
}

/// The same for a VM that is seen, and has a disk of somebody else.
#[tokio::test]
async fn a_vm_that_is_left_for_its_disks_counts_while_it_runs() {
    for is_off in [false, true] {
        let (site, system, _) = about_to_go_back().await;
        site.proxmox.set(FIRST, "sata0", "local-zfs:vm-7110-disk-0");
        if is_off {
            site.proxmox.power_off(FIRST);
        }
        fails(&site, system).await;
        assert_left_alone(&site, system).await;
        let power = site.row(system).await.power;
        assert_eq!(power, is_off.then_some(machines::Power::Stopped));
        site.finish().await;
    }
}

/// A change is made only to what was seen since the one before.
#[tokio::test]
async fn each_change_of_going_back_follows_a_look() {
    let (site, system, before) = about_to_go_back().await;
    fails(&site, system).await;
    let calls = site.proxmox.calls().split_off(before);
    let mut changes = 0;
    let mut has_looked = false;
    for call in &calls {
        let kind = kind(call);
        if BACK.contains(&&*kind) {
            assert!(has_looked, "{calls:#?}");
            (changes, has_looked) = (changes + 1, false);
        } else if kind == "GET cluster/resources" {
            has_looked = true;
        }
    }
    assert_eq!(changes, BACK.len());
    site.finish().await;
}

/// Each answer takes a second and a half, and a proof is good for ten.
#[tokio::test]
async fn a_slow_proxmox_does_not_keep_a_vm_from_being_removed() {
    let (site, system, before) = about_to_go_back().await;
    let slow = How::Late(Duration::from_millis(1500));
    site.proxmox.fail_from(before + 1, slow);
    let worker = site.worker();
    let gone = tokio::time::timeout(Duration::from_secs(50), async {
        while ended_already(&site, system).await.is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    gone.await.expect("it is still at it");
    worker.stop().await;
    site.assert_nothing(system, "").await;
    site.finish().await;
}

/// What the machine still lacks when the service goes, and how it gets it.
type Lacks = (
    &'static str,
    fn(&Site),
    fn(&Site),
    fn(&mut MachineTiming, Duration),
);

/// The time without the service does not count as the machine's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_service_may_be_away_while_a_machine_comes_up() {
    let lacks: [Lacks; 3] = [
        (
            "start",
            |site| site.proxmox.mute_agents(true),
            |site| site.proxmox.mute_agents(false),
            |timing, time| timing.agent = time,
        ),
        (
            "enrol",
            |site| site.inside.lock().unwrap().ignores = usize::MAX,
            |site| site.inside.lock().unwrap().ignores = 0,
            |timing, time| {
                timing.token = Duration::from_millis(20);
                timing.enrol = time;
            },
        ),
        (
            "verify",
            |site| site.setup.fake.tmux().read_only = true,
            |site| site.setup.fake.tmux().read_only = false,
            |timing, time| timing.workspace = time,
        ),
    ];
    const TIME: Duration = Duration::from_secs(3);
    let each = lacks.map(|(step, lack, mend, timing)| async move {
        let site = Site::with(with_addresses, |t| timing(t, TIME)).await;
        lack(&site);
        let system = site.create("box").await;
        let worker = site.worker();
        waits(&site, system, step).await;
        worker.stop().await;
        tokio::time::sleep(TIME).await;
        let given_back = next_look(&site).await;
        let worker = site.worker();
        // It is looked at once more before it is well.
        soon(async {
            while next_look(&site).await == given_back {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        mend(&site);
        let (state, error) = ended(site.pool(), system).await;
        assert_eq!((&*state, error), ("done", None), "{step}");
        worker.stop().await;
        site.finish().await;
    });
    futures_util::future::join_all(each).await;
}

/// When the only job is due. That changes at the end of each look at it.
async fn next_look(site: &Site) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT not_before FROM jobs")
        .fetch_one(site.pool())
        .await
        .unwrap()
}

async fn waits(site: &Site, system: SystemId, step: &str) {
    soon(async {
        let waits = "SELECT count(*) FROM jobs, jsonb_object_keys(data) AS key
             WHERE step = $1 AND key LIKE 'waits for %' AND key <> 'waits for clone'
               AND data->key->>0 LIKE '%' || $1";
        while sqlx::query_scalar::<_, i64>(waits)
            .bind(step)
            .fetch_one(site.pool())
            .await
            .unwrap()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert_eq!(site.place(system).await.0, step);
}

#[tokio::test]
async fn a_file_is_only_for_a_vm_that_is_ours() {
    let (site, system, _) = about_to("enrol").await;
    sqlx::query("UPDATE credentials SET state = 'revoked'")
        .execute(site.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET data = data - 'delivered'")
        .execute(site.pool())
        .await
        .unwrap();
    let file = site.proxmox.file(FIRST, ENROL_FILE);
    let another = format!("triple-c;tcs-{}", uuid::Uuid::new_v4());
    site.proxmox.set(FIRST, "tags", &another);
    fails(&site, system).await;
    assert_eq!(site.proxmox.file(FIRST, ENROL_FILE), file);
    assert_left_alone(&site, system).await;
    site.finish().await;
}
