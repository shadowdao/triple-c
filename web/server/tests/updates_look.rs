//! Systems are asked for updates in the background, once a day and before their windows.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use triple_c_web::machines::Wanted;
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::facts::{self, Facts, Outcome};
use triple_c_web::updates::{self, look, Failure, Known};

mod common;

use common::creation::Site;
use common::kit::Trouble;
use common::machine::until;
use common::managed::{does, done, Does};
use common::proxmox::FIRST;
use common::snapshots::{goes_back, run, taken, to_the_end};
use common::updates::{known, site, window_in};

fn waiting(known: &Known) -> Option<u64> {
    known.facts.as_ref()?.sum(|place| place.waiting)
}

fn verbs(site: &Site) -> Vec<String> {
    let tmux = site.setup.fake.tmux();
    tmux.kit.verbs().into_iter().map(String::from).collect()
}

/// So much time passes since it was looked at.
async fn age(site: &Site, time: TimeDelta) {
    sqlx::query("UPDATE system_updates SET checked_at = checked_at - $1")
        .bind(time)
        .execute(site.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_system_is_asked_once_and_again_a_day_later() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    let first = known(&site, system).await;
    assert_eq!(waiting(&first), Some(1));
    assert_eq!((first.updated_at, first.failure), (None, None));
    // Its lists are fresh, so nothing was fetched.
    assert_eq!(verbs(&site), ["check"]);

    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"]);
    age(&site, TimeDelta::hours(25)).await;
    site.setup.fake.tmux().kit.waits(0);
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"; 2]);
    let second = known(&site, system).await;
    assert_eq!(waiting(&second), Some(0));
    assert!(second.updated_at.is_some());
    site.finish().await;
}

/// The one of the service, which finds what is due by itself, and stops at once.
#[tokio::test]
async fn the_worker_looks_by_itself() {
    let (site, system) = site().await;
    let stopping = tokio_util::sync::CancellationToken::new();
    let worker = tokio::spawn(look::run(site.state().clone(), stopping.clone()));
    until(|| site.setup.fake.tmux().kit.asked.len() == 1).await;
    common::machine::soon(async {
        while updates::known(site.pool(), system).await.unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    stopping.cancel();
    common::machine::soon(worker).await.unwrap();
    site.finish().await;
}

/// Without them, `waiting` says nothing.
#[tokio::test]
async fn old_lists_are_fetched() {
    let (site, system) = site().await;
    {
        let kit = &mut site.setup.fake.tmux().kit;
        kit.facts["workspace"]["lists_at"] = serde_json::Value::Null;
        kit.prepare_takes = 3;
    }
    look::once(site.state()).await.unwrap();
    let asked = ["check", "prepare", "state", "state", "state", "check"];
    assert_eq!(verbs(&site), asked);
    let known = known(&site, system).await;
    let facts = known.facts.unwrap();
    assert!(facts.is_prepared(Utc::now()));
    // One waits, and that is enough to know.
    assert_eq!(facts.is_up_to_date(Utc::now()), Some(false));
    site.finish().await;
}

#[tokio::test]
async fn it_prepares_an_hour_before() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"]);
    window_in(&site, TimeDelta::minutes(70)).await;
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"]);

    window_in(&site, TimeDelta::minutes(50)).await;
    // Meanwhile Ann can do what she likes.
    let worker = site.worker();
    let stops = async {
        until(|| site.setup.fake.tmux().kit.count("prepare") == 1).await;
        does(&site, Does::Stop, system).await
    };
    site.setup.fake.tmux().kit.prepare_takes = usize::MAX;
    let (looked, stopped) = tokio::join!(look::once(site.state()), stops);
    looked.unwrap();
    assert_eq!(stopped, done());
    assert!(!site.proxmox.is_running(FIRST));
    worker.stop().await;

    // It is off, so it waits. Once it is on, it is prepared at once.
    look::once(site.state()).await.unwrap();
    assert_eq!(site.setup.fake.tmux().kit.count("prepare"), 1);
    site.setup.fake.tmux().kit.prepare_takes = 1;
    assert_eq!(does(&site, Does::Start, system).await, done());
    until(|| site.state().hub.is_connected(system)).await;
    let mut later = site.state().clone();
    later.looks = Default::default();
    look::once(&later).await.unwrap();
    assert_eq!(site.setup.fake.tmux().kit.count("prepare"), 2);
    // And only once for this window.
    look::once(&later).await.unwrap();
    assert_eq!(site.setup.fake.tmux().kit.count("prepare"), 2);
    site.finish().await;
}

#[tokio::test]
async fn a_system_that_is_off_is_not_started() {
    let (site, system) = site().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = site.proxmox.calls().len();
    look::once(site.state()).await.unwrap();
    assert_eq!(site.proxmox.calls().len(), before);
    assert_eq!(verbs(&site), [""; 0]);
    assert_eq!(site.row(system).await.wanted, Wanted::Stopped);
    // Only since when it is off.
    let known = updates::known(site.pool(), system).await.unwrap();
    assert!(known.is_none_or(|known| known.facts.is_none() && known.checked_at.is_none()));
    site.finish().await;
}

/// `x-triple-c-background` keeps a look from counting: the made-up agent demands it.
#[tokio::test]
async fn a_look_is_no_use_and_nothing_is_written_about_it() {
    let (site, _) = site().await;
    let entries = "SELECT count(*) FROM activity";
    let entries = || sqlx::query_scalar::<_, i64>(entries).fetch_one(site.pool());
    let before = (entries().await.unwrap(), site.setup.fake.tmux().looks.1);
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"]);
    let after = (entries().await.unwrap(), site.setup.fake.tmux().looks.1);
    assert_eq!(after, before);
    let jobs = "SELECT count(*) FROM jobs WHERE kind = 'update'";
    let jobs: i64 = sqlx::query_scalar(jobs)
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(jobs, 0);
    site.finish().await;
}

#[tokio::test]
async fn no_answer_keeps_what_was_known() {
    let (mut site, system) = site().await;
    look::once(site.state()).await.unwrap();
    age(&site, TimeDelta::hours(25)).await;
    let before = known(&site, system).await;
    site.setup.fake.tmux().kit.is_silent = true;
    site.setup.state.update_timing.answer = Duration::from_millis(50);
    look::once(site.state()).await.unwrap();
    assert!(verbs(&site).len() > 2, "it was asked only once");
    assert_eq!(known(&site, system).await, before);
    // It is left alone for a while.
    let count = verbs(&site).len();
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site).len(), count);
    site.finish().await;
}

#[tokio::test]
async fn a_system_without_docker_says_so() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    let before = known(&site, system).await;
    age(&site, TimeDelta::hours(25)).await;
    let trouble = ("check", Trouble::Code(96));
    site.setup.fake.tmux().kit.trouble.push_back(trouble);
    look::once(site.state()).await.unwrap();
    let now = known(&site, system).await;
    assert_eq!(now.failure, Some(Failure::NoDocker));
    assert_eq!(now.facts, before.facts);

    let mut later = site.state().clone();
    later.looks = Default::default();
    look::once(&later).await.unwrap();
    assert_eq!(known(&site, system).await.failure, None);
    site.finish().await;
}

#[tokio::test]
async fn an_answer_that_cannot_be_read_is_asked_again() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    age(&site, TimeDelta::hours(25)).await;
    let bad = [
        Trouble::Code(125),
        Trouble::Code(0),
        Trouble::Says("{\"kit\":1,\"boot\":\"0000"),
        Trouble::Says("[]\n"),
        Trouble::Lost,
        Trouble::Code(124),
    ];
    let trouble = bad.map(|bad| ("check", bad));
    site.setup.fake.tmux().kit.trouble.extend(trouble);
    site.setup.fake.tmux().kit.waits(3);
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"; 8]);
    let now = known(&site, system).await;
    assert_eq!((waiting(&now), now.failure), (Some(3), None));
    site.finish().await;
}

/// What it says may be of before that, such as a rebuild.
#[tokio::test]
async fn what_is_said_beside_a_job_is_not_kept() {
    let (site, system) = site().await;
    {
        let kit = &mut site.setup.fake.tmux().kit;
        kit.facts["vm"]["lists_at"] = serde_json::Value::Null;
        kit.prepare_takes = usize::MAX;
    }
    let does = async {
        until(|| site.setup.fake.tmux().kit.count("state") > 0).await;
        // A job that has come and gone meanwhile.
        run(
            &site,
            "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
             SELECT gen_random_uuid(), system_id, 'box', 'snapshot', '{}', 'a' FROM machines",
        )
        .await;
        run(
            &site,
            "UPDATE jobs SET state = 'done', finished_at = clock_timestamp()
             WHERE state = 'waiting'",
        )
        .await;
        let kit = &mut site.setup.fake.tmux().kit;
        kit.waits(7);
        kit.preparing = 1;
    };
    let (looked, ()) = tokio::join!(look::once(site.state()), does);
    looked.unwrap();
    assert_eq!(waiting(&known(&site, system).await), Some(1));
    site.finish().await;
}

/// Its disks may be of two moments, or it is busy, or it is nobody's to ask.
#[tokio::test]
async fn some_systems_are_not_asked() {
    let (site, system) = site().await;
    // One that Ann has connected by hand.
    let (_, _by_hand) = site
        .setup
        .system(site.setup.ann, "own", &site.setup.fake)
        .await;
    for (set, back) in [
        (
            "UPDATE machines SET restore_unfinished = true",
            "UPDATE machines SET restore_unfinished = false",
        ),
        (
            "UPDATE users SET blocked = true WHERE subject = 'ann'",
            "UPDATE users SET blocked = false",
        ),
        (
            "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
             SELECT system_id, system_id, 'box', 'snapshot', '{}', 'a' FROM machines",
            "DELETE FROM jobs WHERE state = 'waiting'",
        ),
    ] {
        run(&site, set).await;
        look::once(site.state()).await.unwrap();
        assert_eq!(verbs(&site), [""; 0], "{set}");
        run(&site, back).await;
    }
    look::once(site.state()).await.unwrap();
    assert_eq!(verbs(&site), ["check"]);
    let asked: Vec<SystemId> = sqlx::query_scalar("SELECT system_id FROM system_updates")
        .fetch_all(site.pool())
        .await
        .unwrap();
    assert_eq!(asked, [system]);
    site.finish().await;
}

/// What was known was said by another disk.
#[tokio::test]
async fn after_a_rebuild_or_going_back_nothing_is_known() {
    let (site, system) = site().await;
    let snapshot = taken(&site, system).await;
    site.setup.fake.tmux().kit.waits(0);
    look::once(site.state()).await.unwrap();
    assert!(known(&site, system).await.updated_at.is_some());
    let set = "UPDATE system_updates SET put_off_since = now(), last_turn_from = now(),
                   last_turn_until = now() + interval '1 hour'";
    run(&site, set).await;

    assert_eq!(goes_back(&site, system, snapshot).await, done());
    let assert_unknown = async || {
        let now = known(&site, system).await;
        assert_eq!(
            (now.facts, now.checked_at, now.updated_at),
            (None, None, None)
        );
    };
    assert_unknown().await;
    // Nobody gets more time by that.
    let put_off = "SELECT put_off_since IS NOT NULL FROM system_updates";
    let put_off: bool = sqlx::query_scalar(put_off)
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert!(put_off);
    until(|| site.state().hub.is_connected(system)).await;
    look::once(site.state()).await.unwrap();
    let now = known(&site, system).await;
    assert!(now.updated_at.is_some());
    // There is nothing to put off any more.
    let left = (now.put_off_since, now.last_turn_from, now.last_turn_until);
    assert_eq!(left, (None, None, None));

    assert_eq!(
        common::snapshots::drops(&site, system, snapshot).await,
        done()
    );
    common::updates::at_start(&site, true).await;
    let reply = common::rebuild::ask(&site, system).await;
    assert_eq!(
        reply.status,
        axum::http::StatusCode::ACCEPTED,
        "{}",
        reply.text()
    );
    let old: Option<DateTime<Utc>> = known(&site, system).await.checked_at;
    assert_eq!(to_the_end(&site, system).await, done());
    // The new disk was updated in the job, and has said itself what it has.
    let now = known(&site, system).await;
    assert!(now.checked_at > old && now.updated_at > old, "{now:?}");
    reconcile::once(site.state()).await;
    site.finish().await;
}

/// The script that runs in the workspace, with a made-up `docker` that notes its calls.
#[test]
fn the_way_in_names_its_docker_and_leaves_nothing() {
    let home = std::env::temp_dir().join(format!("tcw-way-in-{}", uuid::Uuid::new_v4()));
    let (bin, own) = (home.join("bin"), home.join("own"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&own).unwrap();
    let docker = r#"#!/bin/sh
printf '%s ' "$@" >> "$HOME/calls"; echo "KIT=$KIT host=$DOCKER_HOST" >> "$HOME/calls"
case "$*" in
  *"container inspect"*) cat "$HOME/said" >&2; [ -s "$HOME/said" ] && exit 1; echo sha256:abc ;;
  *) echo '{"kit":1}'; exit "$(cat "$HOME/code")" ;;
esac
"#;
    let write = |name: &str, text: &str| std::fs::write(home.join(name), text).unwrap();
    write("bin/docker", docker);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(bin.join("docker"), mode).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(home.join("docker.sock")).unwrap();
    let real = include_str!("../src/updates/way_in.sh");
    let script = real
        .replace("PATH=", &format!("PATH={}:", bin.display()))
        .replace(
            "[ -S /var/run/docker.sock ]",
            &format!("[ -S {}/docker.sock ]", home.display()),
        );
    assert_eq!(script.matches(home.to_str().unwrap()).count(), 2);
    let run = |script: &str| {
        let _ = std::fs::remove_file(home.join("calls"));
        let done = std::process::Command::new("sh")
            .args([
                "-c",
                script,
                "triple-c-update",
                "import os; 'a b'",
                "run",
                "$(id)",
            ])
            .env("HOME", &home)
            .env("TMPDIR", &own)
            .env("KIT", "the kit")
            .env("DOCKER_HOST", "tcp://192.0.2.1:2375")
            .output()
            .unwrap();
        let calls = std::fs::read_to_string(home.join("calls")).unwrap_or_default();
        let left = std::fs::read_dir(&own).unwrap().count();
        assert_eq!(left, 0, "it left something");
        let printed = String::from_utf8(done.stdout).unwrap();
        (done.status.code().unwrap(), printed, calls)
    };
    write("said", "");
    write("code", "0");
    let (code, printed, calls) = run(&script);
    assert_eq!((code, &*printed), (0, "{\"kit\":1}\n"), "{calls}");
    let calls: Vec<&str> = calls.lines().collect();
    assert_eq!(calls.len(), 2);
    for call in &calls {
        assert!(
            call.contains("-H unix:///var/run/docker.sock ") && call.ends_with("host="),
            "{call}"
        );
    }
    let sent = "run --rm --pull never --privileged --pid=host --userns=host --network=none \
                --entrypoint nsenter -e KIT sha256:abc -t 1 -m -u -i -n -p -- /usr/bin/python3 -I \
                -c import os; 'a b' run $(id) KIT=the kit host=";
    assert!(calls[1].ends_with(sent), "{}", calls[1]);
    // Docker's own, while it starts anew: nobody was asked.
    write("code", "125");
    assert_eq!(run(&script).0, 125);
    write(
        "said",
        "Error response from daemon: No such container: workspace",
    );
    assert_eq!(run(&script).0, 96);
    write("said", "Cannot connect to the Docker daemon");
    assert_eq!(run(&script).0, 1);
    assert_eq!(run(&script.replace("docker.sock ]", "none ]")).0, 96);
    // Docker gives no answer, and the call is ended from outside.
    write("said", "");
    write(
        "bin/docker",
        "#!/bin/sh\n: > \"$HOME/calls\"; exec sleep 60\n",
    );
    // The call can end at any moment, also right after the directory was made.
    let slow_mktemp = "#!/bin/sh\nown=$(/usr/bin/mktemp \"$@\"); sleep 1; echo \"$own\"\n";
    write("bin/mktemp", slow_mktemp);
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(bin.join("mktemp"), mode).unwrap();
    let mut slow = std::process::Command::new("timeout")
        .args(["-k", "30", "60", "sh", "-c", &script, "triple-c-update"])
        .env("HOME", &home)
        .env("TMPDIR", &own)
        .spawn()
        .unwrap();
    let _ = std::fs::remove_file(home.join("calls"));
    let begun = std::time::Instant::now();
    while std::fs::read_dir(&own).unwrap().count() == 0 {
        assert!(begun.elapsed().as_secs() < 30, "it does not begin");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // What `timeout` does itself when the time is up.
    let pid = slow.id().to_string();
    let ended = std::process::Command::new("sh")
        .args(["-c", "kill -TERM \"$1\"", "sh", &pid])
        .status();
    assert!(ended.unwrap().success());
    slow.wait().unwrap();
    // The shell may be a moment behind.
    while std::fs::read_dir(&own).unwrap().count() > 0 {
        assert!(begun.elapsed().as_secs() < 60, "it left something");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::fs::remove_dir_all(&home).unwrap();
}

fn said(name: &str) -> facts::Said {
    let path = format!(
        "{}/tests/fixtures/kit/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    facts::read(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn what_is_kept_can_be_read_again() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/kit");
    let mut count = 0;
    for entry in std::fs::read_dir(path).unwrap() {
        let said = facts::read(&std::fs::read(entry.unwrap().path()).unwrap()).unwrap();
        let facts = Facts::of(&said, DateTime::from_timestamp(1_800_000_000, 0).unwrap());
        let saved = serde_json::to_string(&facts).unwrap();
        assert_eq!(serde_json::from_str::<Facts>(&saved).unwrap(), facts);
        count += 1;
    }
    assert_eq!(count, 19);
}

#[test]
fn a_date_in_the_future_is_not_recent() {
    let mut said = said("check");
    let now = Utc::now();
    let facts = Facts::of(&said, now);
    // By our clock, whatever the system's says.
    assert_eq!(facts.prepared_at, Some(now - TimeDelta::seconds(1000)));
    assert!(facts.is_prepared(now) && facts.are_lists_fresh(now));

    let later = "2099-01-01T00:00:00Z".parse().unwrap();
    said.prepared_at = Some(later);
    said.vm.as_mut().unwrap().state.lists_at = Some(later);
    said.vm.as_mut().unwrap().state.waiting = Some(0);
    said.workspace.as_mut().unwrap().state.waiting = Some(0);
    said.old_runs = Some(false);
    let facts = Facts::of(&said, now);
    assert!(!facts.is_prepared(now) && !facts.are_lists_fresh(now));
    assert_eq!(facts.lists_at(), None);
    assert_eq!(facts.is_up_to_date(now), None);
}

#[test]
fn not_known_is_not_up_to_date() {
    let now = Utc::now();
    let mut said = said("check");
    (said.at, said.old_runs) = (now, Some(false));
    let (vm, workspace) = (said.vm.as_mut().unwrap(), said.workspace.as_mut().unwrap());
    for place in [&mut vm.state, &mut workspace.state] {
        (place.waiting, place.lists_at) = (Some(0), Some(now));
    }
    let good = Facts::of(&said, now);
    assert_eq!(good.is_up_to_date(now), Some(true));
    assert_eq!(good.is_up_to_date(now + TimeDelta::hours(49)), None);
    let but = |change: &dyn Fn(&mut Facts)| {
        let mut facts = good.clone();
        change(&mut facts);
        facts.is_up_to_date(now)
    };
    assert_eq!(but(&|facts| facts.old_runs = Some(true)), Some(false));
    assert_eq!(but(&|facts| facts.old_runs = None), None);
    assert_eq!(but(&|facts| facts.workspace = None), None);
    let unknown = |facts: &mut Facts| facts.vm.as_mut().unwrap().state.waiting = None;
    assert_eq!(but(&unknown), None);
    // One that waits is enough, whatever is with the other.
    let one = |facts: &mut Facts| {
        facts.vm.as_mut().unwrap().state.waiting = Some(1);
        facts.workspace = None;
    };
    assert_eq!(but(&one), Some(false));
}

#[test]
fn sums_do_not_overflow() {
    let mut said = said("check");
    said.vm.as_mut().unwrap().state.waiting = Some(u32::MAX);
    said.workspace.as_mut().unwrap().state.waiting = Some(u32::MAX);
    let facts = Facts::of(&said, Utc::now());
    let sum = facts.sum(|place| place.waiting).unwrap();
    assert_eq!(sum, 2 * u64::from(u32::MAX));
    let all: u64 = std::iter::repeat_n(sum, 100).sum();
    assert_eq!(all, 200 * u64::from(u32::MAX));
}

/// Each word is one that the database gives back.
#[test]
fn every_end_has_a_sentence() {
    for outcome in [
        Outcome::NoNetwork,
        Outcome::NoRoom,
        Outcome::Locked,
        Outcome::Source,
        Outcome::Dpkg,
        Outcome::CutOff,
        Outcome::Failed,
        Outcome::Interrupted,
        Outcome::Workspace,
        Outcome::NoRestart,
    ] {
        let failure = Failure::of(outcome).unwrap();
        assert!(failure.sentence().ends_with('.'), "{failure:?}");
        assert!(!failure.sentence().contains("  "), "{failure:?}");
    }
    assert_eq!(Failure::of(Outcome::Ok), None);
}
