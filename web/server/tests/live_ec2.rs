//! A system from nothing on the real AWS: creates one, works in its terminal, stops and starts
//! it, deletes it, and proves that its machine has ended. **It costs money**, some cents, and
//! runs only when asked for, and only with leave of whoever pays for the account:
//!
//! ```sh
//! export TCW_LIVE_EC2_REGION=us-west-2 TCW_LIVE_EC2_SUBNET=subnet-1234567890abcdef0 \
//!     TCW_LIVE_EC2_GROUP=sg-1234567890abcdef0 TCW_LIVE_EC2_IMAGE=ami-1234567890abcdef0 \
//!     TCW_LIVE_EC2_INSTALLATION=11111111-2222-4333-8444-555555555555 \
//!     TCW_LIVE_EC2_CONNECT=wss://tcw-test.example.com/connect TCW_LIVE_EC2_LISTEN=127.0.0.1:8099
//! read -rs TCW_LIVE_EC2_KEY && export TCW_LIVE_EC2_KEY
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=3221225472 -- timeout 2h" \
//!     cargo test --locked --test live_ec2 a_machine_from_nothing -- --ignored --exact --nocapture
//! ```
//!
//! None of these is ever shown.
//!
//! - `..._INSTALLATION`: **an ID that no service has**, such as from `uuidgen`. The test begins
//!   only if nothing at AWS carries it, and whatever carries it afterwards is the test's to end.
//!   The key may do nothing to any other machine.
//! - `..._KEY`: `ID:SECRET` of the user that `web/aws/setup.sh access` has made for that very ID.
//!   Never that of a service that runs, and never the root user's.
//! - `..._REGION`, `..._SUBNET`, `..._GROUP`, `..._IMAGE`: what `setup.sh network` and
//!   `build-image.sh` have made. A service that runs may use the same.
//! - `..._CONNECT`: how a machine on the internet reaches this test: a name with a certificate of a
//!   public authority, at a proxy as in the README, or a tunnel.
//! - `..._LISTEN`: the address on this machine to which that leads. The test listens there, and
//!   asks for itself by way of the internet before it makes anything.
//! - `..._TYPE`: one of the four machines that the policy allows, if it is not to be
//!   `m7i-flex.large`. `..._WORKSPACE`: another workspace image than the usual one.
//!
//! It also needs the database of the other tests.
//!
//! **One machine at once, and an hour at most.** Mostly it needs ten minutes. After 45 minutes it
//! gives up, and then it cleans up for up to 15: it ends whatever it has made, and says so if
//! something may be left, also if AWS has not shown the end of a machine that it knows of. A shorter limit from outside kills it before that.
//!
//! If it is killed, the machine **goes on running and costs money**. The test says the machine's
//! ID as soon as it is known. In the console its tag `triple-c-installation` is the ID above.
//! Run the test again only once that machine has ended: it refuses to begin before.
//!
//! What it says holds no secret, but the ID of the machine: that does not belong in the repository.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use futures_util::FutureExt;
use serde_json::{json, Value};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::aws::ec2::{
    AccountId, Ec2, ExpectedInstance, Instance, InstanceId, InstanceState, NotOurs, SYSTEM_TAG,
};
use triple_c_web::aws::Sts;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::{self, MachineTiming, MachineWork};
use triple_c_web::platforms;
use triple_c_web::systems::SystemId;
use url::Url;
use uuid::Uuid;

mod common;

use common::aws::{Aws, ID, SECRET};
use common::cloud::run_instances;
use common::creation::patient;
use common::ec2::{FakeEc2, ACCOUNT, GROUP, IMAGE, LONG, REGION, SUBNET};
use common::jobs::{quick, Worker};
use common::terminals::Setup;
use common::{add_user, Client};

const WORKSPACE: &str = "ghcr.io/shadowdao/triple-c-sandbox:latest";
const NAME: &str = "live";

/// How long things may take.
#[derive(Clone, Copy)]
struct Limits {
    /// Everything but the clean-up.
    test: Duration,
    clean_up: Duration,
    /// For so long AWS must show nothing of the test's after a launch: it shows things late.
    quiet: Duration,
    /// The same, if a launch was sent and nobody knows what it made.
    unsure: Duration,
    poll: Duration,
}

const REAL: Limits = Limits {
    test: Duration::from_secs(45 * 60),
    clean_up: Duration::from_secs(15 * 60),
    quiet: Duration::from_secs(90),
    unsure: Duration::from_secs(10 * 60),
    poll: Duration::from_secs(3),
};

/// What the test is given, checked. It has no `Debug`: it holds the key.
struct Given {
    installation: Uuid,
    connect: Url,
    listen: SocketAddr,
    instance_type: String,
    platform: Value,
}

impl Given {
    /// Asks nothing of AWS. No error quotes a value.
    fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Given, String> {
        let optional = |name: &str| get(&format!("TCW_LIVE_EC2_{name}"));
        let need = |name: &str| optional(name).ok_or(format!("TCW_LIVE_EC2_{name} is not set"));
        let wrong = |name: &str| format!("TCW_LIVE_EC2_{name} is not what it should be");
        let connect: Url = need("CONNECT")?.parse().map_err(|_| wrong("CONNECT"))?;
        if connect.scheme() != "wss" || connect.path() != "/connect" {
            return Err(wrong("CONNECT"));
        }
        let installation: Uuid = need("INSTALLATION")?
            .parse()
            .map_err(|_| wrong("INSTALLATION"))?;
        if installation.is_nil() {
            return Err(wrong("INSTALLATION"));
        }
        Ok(Given {
            installation,
            listen: need("LISTEN")?.parse().map_err(|_| wrong("LISTEN"))?,
            instance_type: optional("TYPE").unwrap_or("m7i-flex.large".into()),
            platform: json!({
                "kind": "aws",
                "name": "Live",
                "region": need("REGION")?,
                "key": need("KEY")?,
                "image_id": need("IMAGE")?,
                "subnets": [need("SUBNET")?],
                "security_group": need("GROUP")?,
                // One machine at once.
                "max_systems": 1,
                "admins_only": false,
                "image": optional("WORKSPACE").unwrap_or(WORKSPACE.into()),
                "connect_url": connect.as_str(),
                "max_data_gib": 10,
            }),
            connect,
        })
    }
}

struct Live {
    setup: Setup,
    ec2: Ec2,
    account: AccountId,
    size: Uuid,
    limits: Limits,
    timing: JobTiming,
    /// The one system that the test asks for.
    system: OnceLock<SystemId>,
    /// Its machine, also after the service has forgotten both.
    machine: OnceLock<InstanceId>,
    start: Instant,
}

impl Live {
    /// Makes nothing at AWS.
    async fn new(setup: Setup, given: &Given, limits: Limits, timing: JobTiming) -> Live {
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let admin = setup.client(root).await;
        let id = add(&admin, "/api/platforms", given.platform.clone()).await;
        let size = json!({
            "name": "Live", "instance_type": given.instance_type, "data_gib": 5,
        });
        let size = add(&admin, &format!("/api/platforms/{id}/sizes"), size).await;
        let path = format!("/api/platforms/{id}");
        let found = admin
            .send(Method::POST, &format!("{path}/check"), None)
            .await;
        assert_eq!(found.status, StatusCode::OK, "{}", found.text());
        // The rest names what must not be shown.
        let found = found.json();
        let levels = found.as_array().unwrap().iter().map(|one| &one["level"]);
        let errors = levels.filter(|level| **level == "error").count();
        assert_eq!(errors, 0, "the check has found errors: look at the page");
        let mut open = given.platform.clone();
        open.as_object_mut().unwrap().remove("key");
        open["enabled"] = true.into();
        let reply = admin.send(Method::PUT, &path, Some(open)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());

        let platform = platforms::find(&setup.pool, id).await.unwrap();
        let platform = platform.on_aws().unwrap();
        let who = platforms::aws::who(&setup.state, &platform).ok().unwrap();
        let ec2 = platforms::aws::ec2(&setup.state, &platform.place.region, who);
        let live = Live {
            ec2: ec2.ok().unwrap(),
            account: platform.place.account.unwrap(),
            setup,
            size,
            limits,
            timing,
            system: OnceLock::new(),
            machine: OnceLock::new(),
            start: Instant::now(),
        };
        let there = live.there().await.expect("AWS does not list machines");
        assert!(
            there.is_empty(),
            "refused: something with this installation's tag is there already"
        );
        live
    }

    fn says(&self, what: &str) {
        println!("{:>6.1} s  {what}", self.start.elapsed().as_secs_f64());
    }

    /// What there is of this installation and has not ended.
    async fn there(&self) -> Result<Vec<Instance>, String> {
        let all = self.ec2.instances_of(self.setup.state.installation).await;
        let mut all = all.map_err(|error| error.to_string())?;
        all.retain(|one| one.state != InstanceState::Terminated);
        Ok(all)
    }

    async fn until(&self, what: &str, mut condition: impl AsyncFnMut() -> bool) {
        while !condition().await {
            sleep(self.limits.poll).await;
        }
        self.says(what);
    }

    async fn shown(&self, ann: &Client) -> Value {
        let path = format!("/api/systems/{}", self.system.get().unwrap().0);
        let reply = ann.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// Waits for this state. Nothing may fail on the way.
    async fn until_it_is(&self, ann: &Client, wanted: &str) {
        let mut last = String::new();
        loop {
            let shown = self.shown(ann).await;
            assert_ne!(shown["state"], "failed", "{}", shown["error"]);
            let now = format!("{} {} {}", shown["state"], shown["step"], shown["error"]);
            if now != last {
                self.says(&now);
                last = now;
            }
            if shown["state"] == wanted && shown["step"].is_null() {
                assert!(shown["error"].is_null(), "{}", shown["error"]);
                return;
            }
            sleep(self.limits.poll).await;
        }
    }

    async fn create(&self, ann: &Client) {
        let new = json!({ "name": NAME, "size_id": self.size });
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let system = serde_json::from_value(reply.json()["id"].clone()).unwrap();
        self.system.set(SystemId(system)).unwrap();
        let machine = async || self.machine().await;
        self.until("AWS has made the machine", async || {
            // Or it says why not.
            let is_there = machine().await.instance.is_some();
            is_there || self.shown(ann).await["state"] != "creating"
        })
        .await;
        if let Some(id) = machine().await.instance {
            let _ = self.machine.set(id.clone());
            self.says(&format!(
                "it is {id}: end it by hand if this test is killed"
            ));
        }
        self.until_it_is(ann, "running").await;
    }

    async fn machine(&self) -> machines::Machine {
        let machine = machines::find(&self.setup.pool, *self.system.get().unwrap()).await;
        machine.unwrap().unwrap()
    }

    async fn ask(&self, ann: &Client, method: Method, rest: &str, body: Option<Value>) {
        let path = format!("/api/systems/{}{rest}", self.system.get().unwrap().0);
        let reply = ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    }

    /// Types a command in a new terminal, and waits for `answer`.
    async fn work(&self, ann: &Client, command: &str, answer: &str) {
        let path = format!("/api/systems/{}/terminals", self.system.get().unwrap().0);
        let is_up = async || ann.get(&path).await.status == StatusCode::OK;
        self.until("its workspace is up", is_up).await;
        let body = json!({ "kind": "bash", "name": "live" });
        let made = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let id = made.json()["id"].as_str().unwrap().to_owned();
        let path = format!("{path}/{id}/attach?cols=100&rows=30");
        let mut browser = self.setup.open(ann, &path).await.unwrap();
        browser.types(&format!("{command}\r")).await;
        let mut shown = String::new();
        while !shown.contains(answer) {
            match browser.next().await {
                Some(Message::Binary(bytes)) => shown += &String::from_utf8_lossy(&bytes),
                other => panic!("{other:?} after {shown:?}"),
            }
        }
        self.says("a terminal works");
    }

    /// `echoes`: there is no shell in the terminal, so what is typed is all that is shown.
    async fn all_of_it(&self, echoes: bool) {
        let ann = self.setup.ann().await;
        self.create(&ann).await;
        let hub = &self.setup.state.hub;
        let system = *self.system.get().unwrap();
        let answers = |command: &'static str, answer: &'static str| {
            (command, if echoes { command } else { answer })
        };
        let (command, answer) = answers("echo live-$((40+2)) | tee /workspace/kept", "live-42");
        self.work(&ann, command, answer).await;

        self.ask(&ann, Method::POST, "/stop", None).await;
        self.until_it_is(&ann, "stopped").await;
        let there = self.there().await.unwrap();
        assert_eq!(there.len(), 1);
        assert_eq!(there[0].state, InstanceState::Stopped);
        self.ask(&ann, Method::POST, "/start", None).await;
        self.until_it_is(&ann, "running").await;
        assert!(hub.is_connected(system));
        let (command, answer) = answers("echo again-$(cat /workspace/kept)", "again-live-42");
        self.work(&ann, command, answer).await;
        self.says("and still has its files");

        let id = self.machine().await.instance.unwrap();
        let name = json!({ "name": NAME });
        self.ask(&ann, Method::DELETE, "", Some(name)).await;
        let path = format!("/api/systems/{}", system.0);
        self.until("it is deleted", async || {
            let shown = ann.get(&path).await;
            if shown.status == StatusCode::NOT_FOUND {
                return true;
            }
            assert_eq!(shown.json()["state"], "deleting", "{}", shown.text());
            false
        })
        .await;
        // The service has seen the end of it before it forgot the system.
        let left = self.ec2.instance(&id).await.unwrap();
        assert!(left.is_none_or(|left| left.state == InstanceState::Terminated));
    }

    /// The one that the test has asked for, also if it never got the answer.
    async fn asked_for(&self) -> Option<SystemId> {
        if let Some(system) = self.system.get() {
            return Some(*system);
        }
        let system = sqlx::query_scalar("SELECT id FROM systems");
        let system = system.fetch_optional(&self.setup.pool).await;
        system.expect("cannot look for the system")
    }

    /// Ends whatever the test has made, and says what may be left. A machine that is known has
    /// to be seen `terminated`: that AWS does not show it proves nothing.
    async fn clean_up(&self) -> Vec<String> {
        let Some(system) = self.asked_for().await else {
            return Vec::new();
        };
        let end = Instant::now() + self.limits.clean_up;
        let mut quiet_since = Instant::now();
        let mut known: BTreeSet<String> = BTreeSet::new();
        let mut ended: BTreeSet<String> = BTreeSet::new();
        loop {
            let mut left = BTreeSet::new();
            let row = machines::find(&self.setup.pool, system).await;
            let row = row.expect("cannot look for the machine");
            let launch = row.as_ref().and_then(|row| row.launch_job);
            let ids = row.and_then(|row| row.instance);
            let ids = ids.iter().chain(self.machine.get());
            known.extend(ids.map(|id| id.to_string()));
            match self.of_the_test(launch, &known).await {
                Ok(there) => {
                    for one in &there {
                        let id = one.id.to_string();
                        known.insert(id.clone());
                        if one.state == InstanceState::Terminated {
                            ended.insert(id);
                            continue;
                        }
                        left.insert(match self.end(one, system).await {
                            Ok(()) => format!("{id} is ending"),
                            Err(why) => format!("{id}: {why}"),
                        });
                    }
                }
                Err(why) => {
                    left.insert(why);
                }
            }
            let is_shown = |id: &String| left.iter().any(|one| one.starts_with(id.as_str()));
            let unseen: Vec<String> = known.difference(&ended).cloned().collect();
            let unseen: Vec<String> = unseen.into_iter().filter(|id| !is_shown(id)).collect();
            left.extend(unseen.iter().map(|id| format!("{id} was not seen to end")));
            let is_unsure = known.is_empty() && launch.is_some();
            let quiet = match is_unsure {
                true => self.limits.unsure,
                false => self.limits.quiet,
            };
            if !left.is_empty() {
                quiet_since = Instant::now();
            } else if quiet_since.elapsed() >= quiet {
                return Vec::new();
            }
            if Instant::now() >= end {
                left.insert("AWS was not quiet for long enough".into());
                return left.into_iter().collect();
            }
            sleep(self.limits.poll).await;
        }
    }

    /// All that AWS shows of the test, by its tag, its launch and its ID, also what has ended.
    async fn of_the_test(
        &self,
        launch: Option<Uuid>,
        known: &BTreeSet<String>,
    ) -> Result<Vec<Instance>, String> {
        let text = |error: triple_c_web::aws::ec2::Ec2Error| error.to_string();
        let tagged = self.ec2.instances_of(self.setup.state.installation).await;
        let mut all = tagged.map_err(text)?;
        if let Some(launch) = launch {
            all.extend(self.ec2.instances_of_job(launch).await.map_err(text)?);
        }
        for id in known {
            let id = InstanceId::parse(id).expect("it is an ID");
            all.extend(self.ec2.instance(&id).await.map_err(text)?);
        }
        all.sort_by_key(|one| one.id.to_string());
        all.dedup_by_key(|one| one.id.to_string());
        Ok(all)
    }

    /// Only what is proven to be this system's right before.
    async fn end(&self, one: &Instance, system: SystemId) -> Result<(), NotOurs> {
        if one.tags.get(SYSTEM_TAG) != Some(&system.0.to_string()) {
            return Err(NotOurs::Foreign("it is another system's"));
        }
        let expected = ExpectedInstance {
            account: self.account.clone(),
            instance: one.id.clone(),
            installation: self.setup.state.installation,
            system,
        };
        let owned = self.ec2.prove(&expected).await?;
        self.ec2.terminate(&owned).await?;
        Ok(())
    }

    /// The whole test. However it goes, nothing is left, and only then it says how it went.
    async fn run(self, echoes: bool) {
        let work = Arc::new(MachineWork(self.setup.state.clone()));
        let worker = Worker::start(&self.setup.pool, work, self.timing);
        let test = tokio::time::timeout(self.limits.test, self.all_of_it(echoes));
        let done = AssertUnwindSafe(test).catch_unwind().await;
        // As in a crash. What it has sent, the clean-up waits for.
        worker.kill().await;
        let left = AssertUnwindSafe(self.clean_up()).catch_unwind().await;
        let left = left.unwrap_or_else(|_| vec!["the clean-up failed".into()]);
        if !left.is_empty() {
            println!("LOOK AT AWS, a machine may be left and cost money: {left:?}");
        }
        match done {
            Ok(done) => done.expect("it took too long"),
            Err(panic) => std::panic::resume_unwind(panic),
        }
        assert!(left.is_empty());
        self.says("nothing is left at AWS");
        self.setup.finish().await;
    }
}

async fn add(admin: &Client, path: &str, fields: Value) -> Uuid {
    let reply = admin.send(Method::POST, path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

/// Leads whoever comes to `listen` to the service, which listens elsewhere.
async fn lead(listen: SocketAddr, service: SocketAddr) {
    let listener = TcpListener::bind(listen).await;
    let listener = listener.expect("cannot listen on TCW_LIVE_EC2_LISTEN");
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(mut to) = TcpStream::connect(service).await {
                    let _ = copy_bidirectional(&mut from, &mut to).await;
                }
            });
        }
    });
}

/// Whether the way from the internet leads here: a machine that cannot enrol costs money too.
async fn is_reached(connect: &Url) {
    let mut url = connect.clone();
    url.set_scheme("https").unwrap();
    url.set_path("/healthz");
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20));
    let answer = client.build().unwrap().get(url).send().await;
    // Without the URL, which must not be shown.
    let answer = answer.map_err(|error| error.without_url().to_string());
    let answer = answer.expect("TCW_LIVE_EC2_CONNECT does not answer");
    assert!(
        answer.status().is_success(),
        "TCW_LIVE_EC2_CONNECT does not lead to this test: {}",
        answer.status()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "makes a machine at the real AWS, which costs money: see the top of this file"]
async fn a_machine_from_nothing() {
    if std::env::var_os("TCW_LIVE_EC2_REGION").is_none() {
        println!("skipped: TCW_LIVE_EC2_REGION is not set");
        return;
    }
    let given = Given::from_vars(|name| std::env::var(name).ok());
    let given = given.unwrap_or_else(|why| panic!("refused: {why}"));
    let setup = Setup::empty(|state| {
        state.machine_timing = MachineTiming::default();
        state.installation = given.installation;
        state.sts = Arc::new(Sts::new(None, None).unwrap());
    })
    .await;
    lead(given.listen, setup.address).await;
    is_reached(&given.connect).await;
    let live = Live::new(setup, &given, REAL, JobTiming::default()).await;
    live.run(false).await;
}

// The test itself, with an AWS that is not real.

const QUICK: Limits = Limits {
    test: Duration::from_secs(60),
    clean_up: Duration::from_secs(10),
    quiet: Duration::from_millis(100),
    unsure: Duration::from_secs(5),
    poll: Duration::from_millis(5),
};

fn given(leave_out: &str) -> Result<Given, String> {
    Given::from_vars(|name| {
        let value = match name.strip_prefix("TCW_LIVE_EC2_").unwrap() {
            name if name == leave_out => return None,
            "REGION" => REGION.into(),
            "SUBNET" => SUBNET.into(),
            "GROUP" => GROUP.into(),
            "IMAGE" => IMAGE.into(),
            "KEY" => format!("{ID}:{SECRET}"),
            "CONNECT" => "wss://192.0.2.10/connect".into(),
            "LISTEN" => "127.0.0.1:0".into(),
            "INSTALLATION" => "11111111-2222-4333-8444-555555555555".into(),
            _ => return None,
        };
        Some(value)
    })
}

/// The test, and the AWS that is not real.
async fn with_a_fake(limits: Limits) -> (Live, FakeEc2) {
    let aws = Aws::start_as(&[REGION], &["sts"]).await;
    let ec2 = FakeEc2::start().await;
    let given = given("").ok().unwrap();
    let setup = Setup::empty(|state| {
        state.machine_timing = patient();
        state.installation = given.installation;
        state.sts = Arc::new(aws.sts(LONG));
        state.ec2_elsewhere = Some(ec2.elsewhere(LONG));
    })
    .await;
    ec2.set_installation(given.installation);
    ec2.knows_role(&aws, ACCOUNT);
    run_instances(&ec2, &setup);
    let live = Live::new(setup, &given, limits, quick()).await;
    (live, ec2)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_live_test_goes_through_and_leaves_nothing() {
    let (live, ec2) = with_a_fake(QUICK).await;
    // This service and AWS show things late.
    ec2.unseen_for(3);
    ec2.changes_take(Duration::from_millis(30));
    live.run(true).await;
    assert!(ec2.costs().0.is_empty() && ec2.costs().1.is_empty());
    assert_eq!(ec2.states().len(), 1);
}

/// It cannot go on, and is over its time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_test_that_fails_leaves_nothing_either() {
    let limits = Limits {
        test: Duration::from_secs(3),
        ..QUICK
    };
    let (live, ec2) = with_a_fake(limits).await;
    ec2.fail_each("StopInstances", common::ec2::How::LoseRequest);
    let test = AssertUnwindSafe(live.run(true)).catch_unwind().await;
    let why = test.unwrap_err();
    assert!(why
        .downcast_ref::<String>()
        .unwrap()
        .contains("it took too long"));
    assert!(ec2.costs().0.is_empty(), "{:?}", ec2.states());
    assert_eq!(ec2.states().len(), 1);
}

/// The test ends while AWS does not show the machine yet. What is known of it is enough to say
/// that it may be left, and to end it once it is shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_is_shown_late_is_not_taken_for_none() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Knows {
        Id,
        // The answer to the launch was lost, and the one to the test's own request.
        Launch,
    }
    for knows in [Knows::Id, Knows::Launch] {
        let limits = Limits {
            clean_up: Duration::from_secs(3),
            unsure: Duration::from_secs(60),
            ..QUICK
        };
        let (live, ec2) = with_a_fake(limits).await;
        ec2.unseen_for(1_000_000_000);
        if knows == Knows::Launch {
            ec2.fail_each("RunInstances", common::ec2::How::LoseAnswer);
        }
        let work = Arc::new(MachineWork(live.setup.state.clone()));
        let worker = Worker::start(&live.setup.pool, work, live.timing);
        let ann = live.setup.ann().await;
        let new = json!({ "name": NAME, "size_id": live.size });
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let system = live.asked_for().await.unwrap();
        common::machine::soon(async {
            loop {
                let row = machines::find(&live.setup.pool, system).await.unwrap();
                let row = row.unwrap();
                let is_there = !ec2.costs().0.is_empty();
                if is_there && (row.instance.is_some() || knows == Knows::Launch) {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        worker.kill().await;
        let left = live.clean_up().await;
        assert!(!left.is_empty(), "{knows:?}: nothing is said to be left");
        let id = ec2.costs().0[0].clone();
        let is_named = left.iter().any(|one| one.contains(&id));
        assert_eq!(is_named, knows == Knows::Id, "{left:?}");
        ec2.recover();
        ec2.hide(&id, 0);
        assert_eq!(live.clean_up().await, [""; 0], "{knows:?}");
        assert!(ec2.costs().0.is_empty(), "{knows:?}");
        live.setup.finish().await;
    }
}

#[test]
fn half_of_what_the_live_test_needs_is_refused() {
    assert!(given("").is_ok() && given("TYPE").is_ok());
    for name in [
        "REGION",
        "SUBNET",
        "GROUP",
        "IMAGE",
        "KEY",
        "CONNECT",
        "LISTEN",
        "INSTALLATION",
    ] {
        let why = given(name).err().unwrap();
        assert_eq!(why, format!("TCW_LIVE_EC2_{name} is not set"));
    }
}
