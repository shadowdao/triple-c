//! As `creation.rs`, but the systems are made at AWS: the running service, an EC2 whose
//! instances do what the image's programs do, and workers for the jobs.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::aws::ec2::InstanceId;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::{self, Machine as Row, MachineTiming, MachineWork, Wanted};
use triple_c_web::systems::SystemId;
use triple_c_web::AppState;
use uuid::Uuid;

use super::aws::{Aws, ID, SECRET};
use super::creation::{connect, patient, Refused, ENROL_FILE, NO_IMAGE};
use super::ec2::{FakeEc2, Started, ACCOUNT, GROUP, IMAGE, LONG, REGION, SUBNET};
use super::enrol::{new_credential, with_credential, with_token};
use super::jobs::{ended, last_of, quick, Worker};
use super::machine::{serving, soon, Agent, Machine, HANGS};
use super::terminals::Setup;
use super::{add_user, Client, Reply};

/// What the instances have, and what is wrong with them.
#[derive(Default)]
pub struct Inside {
    /// By instance, what it keeps on its disk.
    pub credentials: BTreeMap<String, String>,
    /// Every `enrol.json` that came with user data.
    pub files: Vec<Value>,
    /// They do not enrol yet.
    pub waits: bool,
}

pub struct Cloud {
    pub setup: Setup,
    pub aws: Aws,
    pub ec2: FakeEc2,
    pub inside: Arc<Mutex<Inside>>,
    pub platform: Uuid,
    pub size: Uuid,
    pub admin: Client,
}

/// A platform at AWS as an admin sends it. It is open to all.
pub fn fields() -> Value {
    json!({
        "kind": "aws",
        "name": "Cloud",
        "region": REGION,
        "key": format!("{ID}:{SECRET}"),
        "image_id": IMAGE,
        "subnets": [SUBNET],
        "security_group": GROUP,
        "max_systems": 4,
        "admins_only": false,
        "image": "image:1",
        "connect_url": "wss://192.0.2.10/connect",
        "max_data_gib": null,
    })
}

impl Cloud {
    pub async fn new() -> Cloud {
        Cloud::with(|_| {}, |_| {}).await
    }

    /// `platform` and `timing` change what is usual.
    pub async fn with(
        platform: impl FnOnce(&mut Value),
        timing: impl FnOnce(&mut MachineTiming),
    ) -> Cloud {
        let mut quickly = patient();
        timing(&mut quickly);
        let aws = Aws::start_as(&[REGION], &["sts"]).await;
        let ec2 = FakeEc2::start().await;
        let (sts, elsewhere) = (Arc::new(aws.sts(LONG)), ec2.elsewhere(LONG));
        let setup = Setup::empty(|state| {
            state.machine_timing = quickly;
            state.sts = sts;
            state.ec2_elsewhere = Some(elsewhere);
        })
        .await;
        ec2.set_installation(setup.state.installation);
        ec2.knows_role(&aws, ACCOUNT);
        ec2.add_subnet();
        sqlx::query(
            "UPDATE limits SET max_systems = 50, max_cores = 9999, max_memory_mib = 9999999",
        )
        .execute(&setup.pool)
        .await
        .unwrap();
        let inside = run_instances(&ec2, &setup);
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let admin = setup.client(root).await;
        let mut cloud = Cloud {
            setup,
            aws,
            ec2,
            inside,
            platform: Uuid::nil(),
            size: Uuid::nil(),
            admin,
        };
        let mut fields = fields();
        platform(&mut fields);
        cloud.platform = cloud.add("/api/platforms", fields.clone()).await;
        cloud.size = cloud.add_size("Small", "t3.medium", 30).await;
        cloud.check().await;
        cloud.open(fields).await;
        cloud
    }

    async fn add(&self, path: &str, fields: Value) -> Uuid {
        let reply = self.admin.send(Method::POST, path, Some(fields)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    }

    /// A check is needed after it: see [`Self::check`].
    pub async fn add_size(&self, name: &str, instance_type: &str, data_gib: i32) -> Uuid {
        let size = json!({ "name": name, "instance_type": instance_type, "data_gib": data_gib });
        let path = format!("/api/platforms/{}/sizes", self.platform);
        self.add(&path, size).await
    }

    /// As an admin of its own, since one may not ask so often in a minute.
    pub async fn check(&self) -> Value {
        let name = Uuid::new_v4().to_string();
        let admin = add_user(&self.setup.pool, &name, true, &[]).await;
        let admin = self.setup.client(admin).await;
        let path = format!("/api/platforms/{}/check", self.platform);
        let reply = admin.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    pub async fn put(&self, mut fields: Value) -> Reply {
        if let Some(fields) = fields.as_object_mut() {
            fields.remove("key");
        }
        let path = format!("/api/platforms/{}", self.platform);
        self.admin.send(Method::PUT, &path, Some(fields)).await
    }

    pub async fn open(&self, mut fields: Value) {
        fields["enabled"] = true.into();
        let reply = self.put(fields).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    pub fn pool(&self) -> &PgPool {
        &self.setup.pool
    }

    pub fn state(&self) -> &AppState {
        &self.setup.state
    }

    pub async fn ask(&self, client: &Client, name: &str) -> Reply {
        let new = json!({ "name": name, "size_id": self.size });
        client.send(Method::POST, "/api/systems", Some(new)).await
    }

    /// Ann asks for a system, which is not begun yet.
    pub async fn create(&self, name: &str) -> SystemId {
        let reply = self.ask(&self.setup.ann().await, name).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        SystemId(serde_json::from_value(reply.json()["id"].clone()).unwrap())
    }

    pub fn worker(&self) -> Worker {
        self.worker_with(quick())
    }

    pub fn worker_with(&self, timing: JobTiming) -> Worker {
        let work = Arc::new(MachineWork(self.state().clone()));
        Worker::start(self.pool(), work, timing)
    }

    /// Runs the system's job to its end.
    pub async fn run(&self, system: SystemId) -> (String, Option<String>) {
        let worker = self.worker();
        let ended = ended(self.pool(), system).await;
        worker.stop().await;
        ended
    }

    /// Ann's new system, which must become ready.
    pub async fn created(&self, name: &str) -> (SystemId, InstanceId) {
        let system = self.create(name).await;
        assert_eq!(self.run(system).await, ("done".into(), None));
        (system, self.row(system).await.instance.unwrap())
    }

    /// Ann asks for something: `start`, `stop`.
    pub async fn ask_for(&self, system: SystemId, what: &str) {
        let path = format!("/api/systems/{}/{what}", system.0);
        let ann = self.setup.ann().await;
        let reply = ann.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    }

    pub async fn ask_to_delete(&self, system: SystemId, name: &str) {
        let path = format!("/api/systems/{}", system.0);
        let ann = self.setup.ann().await;
        let named = json!({ "name": name });
        let reply = ann.send(Method::DELETE, &path, Some(named)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    }

    pub async fn row(&self, system: SystemId) -> Row {
        self.found(system).await.expect("the system has no machine")
    }

    pub async fn found(&self, system: SystemId) -> Option<Row> {
        machines::find(self.pool(), system).await.unwrap()
    }

    /// What Ann is shown of her system.
    pub async fn shown(&self, system: SystemId) -> Value {
        let path = format!("/api/systems/{}", system.0);
        let reply = self.setup.ann().await.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// The platform as admins see it.
    pub async fn platform(&self) -> Value {
        let all = self.admin.get("/api/platforms").await.json();
        let mut all = all.as_array().unwrap().iter();
        all.find(|one| one["id"] == json!(self.platform))
            .unwrap()
            .clone()
    }

    /// The step, phase and data of the system's last job.
    pub async fn job(&self, system: SystemId) -> (String, String, Value) {
        sqlx::query_as(
            "SELECT step, phase, data FROM jobs WHERE system_id = $1
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(system)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    /// Waits until the job is in this step.
    pub async fn in_step(&self, system: SystemId, step: &str) {
        soon(async {
            while self.job(system).await.0 != step {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    }

    /// Waits until AWS got so many calls in all, or the job has ended without them.
    pub async fn called(&self, system: SystemId, number: usize) {
        soon(async {
            while self.ec2.calls().len() < number {
                let jobs = triple_c_web::jobs::unfinished(self.pool(), system).await;
                if jobs.unwrap().is_none() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
    }

    /// Waits until AWS was asked for this so many times.
    pub async fn asked(&self, action: &str, times: usize) {
        let asks = async {
            while self.count(action) < times {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        if tokio::time::timeout(HANGS, asks).await.is_err() {
            // One that has ended asks no more, however long somebody waits.
            let job = last_of(self.pool(), None).await;
            let count = self.count(action);
            panic!("it hangs: {action} came {count} times, not {times}. The last job: {job:?}");
        }
    }

    /// Of the dry runs of a check nothing is counted.
    pub fn count(&self, action: &str) -> usize {
        let calls = self.ec2.calls();
        let calls = calls.iter().filter(|call| call.action == action);
        calls
            .filter(|call| !call.parameters.contains_key("DryRun"))
            .count()
    }

    /// Of all systems there is one instance, which is this one's, and it runs.
    pub async fn assert_whole(&self, system: SystemId, case: &str) {
        let row = self.row(system).await;
        assert!(row.data_ready, "{case}");
        assert_eq!(row.failure, None, "{case}");
        assert_eq!(row.power, Some(machines::Power::Running), "{case}");
        let instance = row.instance.unwrap();
        let states = self.ec2.states();
        let wanted = BTreeMap::from([(instance.to_string(), "running")]);
        assert_eq!(states, wanted, "{case}");
        // Its first disk and that of the data.
        assert_eq!(self.ec2.costs().1.len(), 2, "{case}");
        assert!(self.state().hub.is_connected(system), "{case}");
        let (_, _, data) = self.job(system).await;
        assert!(data["user_data"].is_null(), "{case}: {data}");
    }

    /// Nothing that costs money, and nothing but the row that says why.
    pub async fn assert_nothing(&self, system: SystemId, case: &str) {
        let row = self.row(system).await;
        assert_eq!((row.instance, row.launch_job), (None, None), "{case}");
        assert!(row.failure.is_some() && !row.data_ready, "{case}");
        assert_eq!(row.wanted, Wanted::Stopped, "{case}");
        let (instances, disks) = self.ec2.costs();
        assert!(instances.is_empty() && disks.is_empty(), "{case}");
        assert!(!self.state().hub.is_connected(system), "{case}");
    }

    /// Somebody does this in the AWS console.
    pub fn by_hand(&self, action: &str, id: &InstanceId) {
        by_hand(&self.ec2, action, id);
    }

    pub async fn finish(self) {
        self.setup.finish().await;
    }
}

/// Somebody does this in the AWS console.
pub fn by_hand(ec2: &FakeEc2, action: &str, id: &InstanceId) {
    ec2.set_policy(json!({ "Version": "2012-10-17", "Statement": [
        { "Effect": "Allow", "Action": "*", "Resource": "*" }
    ] }));
    let asked = [
        ("Action", action),
        ("Version", "2016-11-15"),
        ("InstanceId.1", id.as_str()),
    ];
    let asked = asked.map(|(name, value)| (name.to_owned(), value.to_owned()));
    ec2.ask(ACCOUNT, &asked.into()).unwrap();
    ec2.set_policy(serde_json::from_str(super::ec2::POLICY).unwrap());
}

/// From now on instances that start do what those of the image do.
pub fn run_instances(ec2: &FakeEc2, setup: &Setup) -> Arc<Mutex<Inside>> {
    let inside = Arc::<Mutex<Inside>>::default();
    let (address, agent, of_all) = (setup.address, setup.fake.agent(), inside.clone());
    let fake = setup.fake.clone();
    ec2.on_start(move |started| {
        fake.tmux().kit.starts_anew();
        run_instance(started, address, agent.clone(), of_all.clone())
    });
    inside
}

/// What cloud-init finds in user data: the one file, which only root can read.
pub fn file_in(user_data: &str) -> Value {
    let config = user_data.strip_prefix("#cloud-config\n").unwrap();
    let config: Value = serde_json::from_str(config).unwrap();
    assert_eq!(config.as_object().unwrap().len(), 1);
    let files = config["write_files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], ENROL_FILE);
    assert_eq!(files[0]["permissions"], "0600");
    assert_eq!(files[0]["owner"], "root:root");
    serde_json::from_str(files[0]["content"].as_str().unwrap()).unwrap()
}

async fn run_instance(
    started: Started,
    address: SocketAddr,
    well: Agent,
    inside: Arc<Mutex<Inside>>,
) {
    let off = started.off.clone();
    let work = async {
        let file = file_in(&started.user_data);
        // cloud-init uses it the first time only.
        if started.is_first {
            inside.lock().unwrap().files.push(file.clone());
        }
        let agent = match file.to_string().contains(NO_IMAGE) {
            true => serving(Router::new()),
            false => well,
        };
        while inside.lock().unwrap().waits {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let mut machine: Option<Machine> = None;
        loop {
            if !machine.as_ref().is_some_and(Machine::is_connected) {
                let known = inside.lock().unwrap().credentials.get(&started.id).cloned();
                let new = new_credential();
                let authorization = match &known {
                    Some(known) => with_credential(known),
                    None if started.is_first => with_token(file["token"].as_str().unwrap(), &new),
                    None => return,
                };
                match connect(address, &authorization, &agent).await {
                    Ok(connected) => {
                        if known.is_none() {
                            let mut inside = inside.lock().unwrap();
                            inside.credentials.insert(started.id.clone(), new);
                        }
                        machine = connected;
                    }
                    // It is shut out, or its token is not good any more.
                    Err(Refused) => {
                        std::future::pending::<()>().await;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::select! {
        () = off.cancelled() => {}
        () = work => {}
    }
}
