//! What the steps of all jobs of machines share, where creating a system does not
//! need all of it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::json;
use triple_c_web::jobs::{enqueue, Job, JobKind, Next, Phase, Running, StepError, To, Work};
use triple_c_web::machines::work::{waited, Off};
use triple_c_web::machines::MachineWork;
use triple_c_web::platforms;
use triple_c_web::proxmox::{Change, Marks, Vmid, VolumeId};
use triple_c_web::systems::SystemId;

mod common;

use common::creation::Site;
use common::jobs::{actor, ended, quick, Worker};
use common::machine::until;
use common::proxmox::{FakeProxmox, How, FIRST, TEMPLATE};

type Step = dyn for<'a> Fn(&'a MachineWork, &'a mut Running) -> BoxFuture<'a, Result<To, StepError>>
    + Send
    + Sync;

/// A job with one step.
struct One {
    work: MachineWork,
    step: Box<Step>,
}

impl Work for One {
    fn first(&self, _: JobKind, _: Phase) -> &'static str {
        "one"
    }

    fn limit(&self, _: &Job) -> Option<Duration> {
        None
    }

    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Result<Next, StepError>> {
        Box::pin(async move {
            // There is nothing to undo.
            if job.phase == Phase::Back {
                return Ok(To::Done.into());
            }
            Ok((self.step)(&self.work, job).await?.into())
        })
    }
}

/// Begins a job of the system that does `step`.
async fn begin(site: &Site, system: SystemId, step: Box<Step>) -> Worker {
    let mut tx = site.pool().begin().await.unwrap();
    enqueue(&mut tx, system, JobKind::Stop, json!({}), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let work = MachineWork(site.state().clone());
    Worker::start(site.pool(), Arc::new(One { work, step }), quick())
}

fn turns_off(time: Duration) -> Box<Step> {
    Box::new(move |work, job| {
        Box::pin(async move {
            let machine = work.machine(job.system).await?;
            work.power_off(job, &machine, Marks::Tags, Off::Gently(time))
                .await?;
            Ok(To::Done)
        })
    })
}

/// How often the machine was asked to shut down, and how often its plug was
/// pulled.
fn asked_and_pulled(site: &Site, before: usize) -> (usize, usize) {
    let changes = site.proxmox.changes().split_off(before);
    let count = |what: &str| changes.iter().filter(|call| call.contains(what)).count();
    (count("/status/shutdown"), count("/status/stop"))
}

/// Somebody has the VM's lock file, or the task fails at once: that is not the
/// machine's time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_gets_the_time_to_shut_down() {
    const LONG: Duration = Duration::from_secs(90);
    for how in ["as usual", "locked", "fails"] {
        let site = Site::new().await;
        let system = site.created("box").await;
        let before = site.proxmox.changes().len();
        let shutdown = |call: &str| call.contains("/status/shutdown");
        match how {
            "locked" => site.proxmox.hold_lock(FIRST, true),
            "fails" => site
                .proxmox
                .on_first(shutdown, |proxmox, n| proxmox.fail(n, How::FailTask)),
            _ => {}
        }
        let worker = begin(&site, system, turns_off(LONG)).await;
        if how == "locked" {
            until(|| asked_and_pulled(&site, before).0 > 2).await;
            assert!(site.proxmox.is_running(FIRST));
            site.proxmox.hold_lock(FIRST, false);
        }
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        let (asked, pulled) = asked_and_pulled(&site, before);
        assert_eq!(pulled, 0, "{how}");
        match how {
            "as usual" => assert_eq!(asked, 1),
            "fails" => assert_eq!(asked, 2),
            _ => assert!(asked > 2),
        }
        assert!(!site.proxmox.is_running(FIRST), "{how}");
        site.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_does_not_shut_down_is_turned_off_in_the_end() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.ignore_shutdown(true);
    let before = site.proxmox.changes().len();
    const TIME: Duration = Duration::from_secs(1);
    let begun = Instant::now();
    let worker = begin(&site, system, turns_off(TIME)).await;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    assert!(begun.elapsed() >= TIME);
    worker.stop().await;
    assert_eq!(asked_and_pulled(&site, before).1, 1);
    assert!(!site.proxmox.is_running(FIRST));
    site.finish().await;
}

/// The state while a system gets a new OS: the new disk is in its slot, and the
/// old one in none. The database has the old one still.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_starts_with_the_disks_that_its_job_expects() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.power_off(FIRST);
    let old = site.row(system).await.os_volume.unwrap();
    let template = site.proxmox.volume(TEMPLATE, "scsi0").unwrap();
    let template = VolumeId::new(template).unwrap();
    let storage = platforms::find(site.pool(), site.platform)
        .await
        .unwrap()
        .on_proxmox()
        .unwrap()
        .storage
        .clone();
    let replaces: Box<Step> = Box::new(move |work, job| {
        let change = Change::OsFromTemplate {
            storage: storage.clone(),
            template: template.clone(),
        };
        Box::pin(async move {
            let machine = work.machine(job.system).await?;
            let proven = work.look(job, &machine, Marks::Tags).await?;
            let changes = [change];
            let call = proven.proxmox.configure(&proven.owned, &changes);
            work.act(job, "replacing the OS", &proven, call).await?;
            Ok(To::Done)
        })
    });
    let worker = begin(&site, system, replaces).await;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    let new = VolumeId::new(site.proxmox.volume(FIRST, "scsi0").unwrap()).unwrap();
    assert_ne!(new, old);
    assert_eq!(
        site.proxmox.volume(FIRST, "unused0").as_deref(),
        Some(old.as_str())
    );
    let other = VolumeId::new(format!("local-zfs:vm-{FIRST}-disk-9")).unwrap();
    assert!(Vmid::new(FIRST.into()).is_ok());

    let nothing: fn(&FakeProxmox) = |_| {};
    let own = site.proxmox.config(FIRST);
    for (os, unused, change, is_good) in [
        (&old, Some(&old), nothing, false),
        (&old, None, nothing, false),
        (&new, None, nothing, false),
        (&new, Some(&other), nothing, false),
        (&new, Some(&old), |vm| vm.unset(FIRST, "scsi0"), false),
        (&new, Some(&old), |vm| vm.unset(FIRST, "scsi1"), false),
        (
            &new,
            Some(&old),
            |vm| vm.set(FIRST, "scsi1", &format!("local-zfs:vm-{FIRST}-disk-9")),
            false,
        ),
        (&new, Some(&old), nothing, true),
    ] {
        change(&site.proxmox);
        let case = format!("{os:?} {unused:?} {:?}", site.proxmox.config(FIRST));
        let before = site.proxmox.changes().len();
        let (os, unused) = (os.clone(), unused.cloned());
        let last = Arc::new(Mutex::new(false));
        let answers = last.clone();
        let boots: Box<Step> = Box::new(move |work, job| {
            let (os, unused, answers) = (os.clone(), unused.clone(), answers.clone());
            Box::pin(async move {
                let machine = work.machine(job.system).await?;
                let is_up = work.boot(job, &machine, &os, unused.as_ref()).await?;
                *answers.lock().unwrap() = is_up;
                Ok(match is_up {
                    true => To::Done,
                    false => To::Again(Duration::from_millis(2)),
                })
            })
        });
        let worker = begin(&site, system, boots).await;
        let (state, error) = ended(site.pool(), system).await;
        worker.stop().await;
        assert_eq!(
            state,
            if is_good { "done" } else { "failed" },
            "{case}: {error:?}"
        );
        assert_eq!(*last.lock().unwrap(), is_good, "{case}");
        assert_eq!(site.proxmox.is_running(FIRST), is_good, "{case}");
        let changes = site.proxmox.changes().len() - before;
        assert!(is_good || changes == 0, "{case}");
        for slot in ["scsi0", "scsi1"] {
            site.proxmox.set(FIRST, slot, &own[slot]);
        }
    }
    site.finish().await;
}

/// Two steps may wait for the same, one after the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_step_waits_for_a_thing_anew() {
    let site = Site::new().await;
    let system = site.created("box").await;
    const TIME: Duration = Duration::from_millis(300);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let times = seen.clone();
    let steps: Box<Step> = Box::new(move |_, job| {
        let times = times.clone();
        Box::pin(async move {
            // The first step is older than the second will ever be.
            let pause = if job.step == "one" { 4 * TIME } else { TIME };
            tokio::time::sleep(pause).await;
            let first = waited(job, "a thing");
            tokio::time::sleep(TIME).await;
            times.lock().unwrap().push((first, waited(job, "a thing")));
            Ok(match job.step == "one" {
                true => To::Step("two"),
                false => To::Done,
            })
        })
    });
    let worker = begin(&site, system, steps).await;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    for (first, later) in seen {
        assert_eq!(first, Duration::ZERO);
        assert!(later >= TIME && later < 3 * TIME, "{later:?}");
    }
    site.finish().await;
}
