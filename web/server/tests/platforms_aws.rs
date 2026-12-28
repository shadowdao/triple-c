//! Platforms at AWS: what is taken and shown of them, what a check finds, and that nothing is
//! made on one yet.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::TimeDelta;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::jobs::{enqueue, JobKind};
use triple_c_web::machines::MachineWork;
use triple_c_web::platforms::aws::NOT_YET;
use triple_c_web::platforms::{self, Kind, OfKind};
use triple_c_web::routes::router;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::aws::{Aws, Metadata, ID, SECRET};
use common::ec2::{FakeEc2, How, ACCOUNT, GROUP, IMAGE, LONG, OTHER_ACCOUNT, REGION};
use common::ec2::{OTHER_SUBNET, SUBNET};
use common::jobs::{actor, ended, quick, Worker};
use common::sign_in::count;
use common::{add_user, Client, Reply};

struct Setup {
    pool: PgPool,
    state: AppState,
    router: Router,
    admin: Client,
    admin_id: Uuid,
    aws: Aws,
    ec2: FakeEc2,
}

impl Setup {
    async fn new() -> Setup {
        let pool = common::test_db().await;
        let mut state = common::state(pool.clone());
        state.installation = platforms::installation(&pool).await.unwrap();
        let aws = Aws::start_as(&[REGION], &["sts"]).await;
        let ec2 = FakeEc2::start().await;
        ec2.set_installation(state.installation);
        ec2.knows_role(&aws, ACCOUNT);
        state.sts = Arc::new(aws.sts(LONG));
        state.ec2_elsewhere = Some(ec2.elsewhere(LONG));
        let router = router(state.clone());
        let admin = add_user(&pool, "root", true, &[]).await;
        Setup {
            admin: Client::signed_in(&router, &pool, admin).await,
            admin_id: admin,
            pool,
            state,
            router,
            aws,
            ec2,
        }
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.admin.send(Method::POST, path, Some(body)).await
    }

    async fn create(&self, fields: Value) -> Uuid {
        let reply = self.post("/api/platforms", fields).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        reply.json()["id"].as_str().unwrap().parse().unwrap()
    }

    async fn put(&self, id: Uuid, fields: Value) -> Reply {
        let path = format!("/api/platforms/{id}");
        self.admin.send(Method::PUT, &path, Some(fields)).await
    }

    async fn add_size(&self, platform: Uuid, size: Value) -> Reply {
        self.post(&format!("/api/platforms/{platform}/sizes"), size)
            .await
    }

    /// The texts of what a check finds, with its level before each.
    async fn check(&self, id: Uuid) -> Vec<String> {
        // Another admin each time: one may not ask so often in a minute.
        let name = Uuid::new_v4().to_string();
        let admin = add_user(&self.pool, &name, true, &[]).await;
        let admin = Client::signed_in(&self.router, &self.pool, admin).await;
        let path = format!("/api/platforms/{id}/check");
        let reply = admin.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let findings = reply.json();
        let findings = findings.as_array().unwrap().iter();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        findings
            .map(|f| format!("{}: {}", text(&f["level"]), text(&f["text"])))
            .collect()
    }

    /// The platform as admins see it.
    async fn shown(&self, id: Uuid) -> Value {
        let all = self.admin.get("/api/platforms").await.json();
        let mut all = all.as_array().unwrap().iter();
        all.find(|one| one["id"] == json!(id)).unwrap().clone()
    }

    /// Another key, which AWS says is of this account.
    fn key_in(&self, account: &str) -> String {
        let id = self.ec2.key_in(account).id;
        self.aws.knows(&id, SECRET, None);
        format!("{id}:{SECRET}")
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

fn key() -> String {
    format!("{ID}:{SECRET}")
}

fn fields() -> Value {
    json!({
        "kind": "aws",
        "name": "Cloud",
        "region": REGION,
        "key": key(),
        "image_id": IMAGE,
        "subnets": [SUBNET],
        "security_group": GROUP,
        "image": "image:1",
        "connect_url": "wss://192.0.2.10/connect",
        "max_data_gib": null,
    })
}

fn with(mut fields: Value, field: &str, value: Value) -> Value {
    fields[field] = value;
    fields
}

fn without(mut fields: Value, field: &str) -> Value {
    fields.as_object_mut().unwrap().remove(field);
    fields
}

fn small() -> Value {
    json!({ "name": "Small", "instance_type": "t3.medium", "data_gib": 30 })
}

/// The errors and warnings.
fn problems(findings: &[String]) -> Vec<&str> {
    let findings = findings.iter().map(String::as_str);
    findings.filter(|text| !text.starts_with("ok: ")).collect()
}

/// That it finds nothing wrong but this.
fn only(findings: &[String], wanted: &str) {
    let problems = problems(findings);
    assert_eq!(problems.len(), 1, "{findings:#?}");
    assert!(problems[0].contains(wanted), "{wanted}: {findings:#?}");
}

#[tokio::test]
async fn a_platform_at_aws_is_added_checked_changed_and_removed() {
    let setup = Setup::new().await;
    let id = setup.create(fields()).await;
    let shown = setup.shown(id).await;
    for (field, value) in [
        ("kind", json!("aws")),
        ("region", json!(REGION)),
        ("signs_in_with", json!("key")),
        ("account", Value::Null),
        ("subnets", json!([SUBNET])),
        // What nobody has said.
        ("max_systems", json!(4)),
        ("max_running_cores", json!(8)),
        ("max_running_memory_mib", json!(32768)),
        ("admins_only", json!(true)),
        ("enabled", json!(false)),
    ] {
        assert_eq!(shown[field], value, "{field}");
    }
    let added = setup.add_size(id, small()).await;
    assert_eq!(added.status, StatusCode::CREATED, "{}", added.text());
    let size = added.json();
    assert_eq!(size["cores"], 2);
    assert_eq!(size["memory_mib"], 4096);
    assert_eq!(size["instance_type"], "t3.medium");

    let findings = setup.check(id).await;
    assert!(problems(&findings).is_empty(), "{findings:#?}");
    assert!(findings[0].contains(&format!("account {ACCOUNT} as user/triple-c-web")));
    let after = setup.shown(id).await;
    assert_eq!(after["account"], ACCOUNT);
    assert_eq!(after["findings"].as_array().unwrap().len(), findings.len());
    // It is no setting, so that a form that is open can still be saved.
    assert_eq!(after["version"], shown["version"]);
    // Nothing was made: each try was only that.
    let tried = setup.ec2.changes();
    assert_eq!(tried.len(), 2);
    assert!(tried.iter().all(|call| call.parameters["DryRun"] == "true"));
    assert_eq!(setup.ec2.costs().0.len(), 0);

    let mut more = without(fields(), "key");
    more["max_systems"] = json!(2);
    more["version"] = shown["version"].clone();
    let reply = setup.put(id, more.clone()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let reply = setup.put(id, more).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let shown = setup.shown(id).await;
    assert_eq!(shown["max_running_cores"], 4);
    assert_eq!(shown["account"], ACCOUNT);
    assert_eq!(shown["checked_at"], Value::Null);
    // The key is there still.
    assert!(problems(&setup.check(id).await).is_empty());

    let path = format!("/api/platforms/{id}");
    let reply = setup.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&setup.pool, "platforms").await, 0);
    setup.finish().await;
}

#[tokio::test]
async fn a_key_in_the_wrong_place_is_not_repeated() {
    let setup = Setup::new().await;
    for field in [
        "kind",
        "name",
        "region",
        "key",
        "image_id",
        "subnets",
        "security_group",
        "image",
        "connect_url",
        "max_systems",
        "admins_only",
        "nmae",
    ] {
        // Too long for a name, and wrong everywhere else.
        let bad = with(fields(), field, json!(format!("({SECRET})").repeat(9)));
        let reply = setup.post("/api/platforms", bad).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}");
        assert!(!reply.text().contains(SECRET), "{field}: {}", reply.text());
    }
    assert_eq!(count(&setup.pool, "platforms").await, 0);
    setup.finish().await;
}

#[tokio::test]
async fn what_will_not_do_is_refused_with_its_reason() {
    let setup = Setup::new().await;
    let many: Vec<String> = (0..7).map(|n| format!("subnet-0000000{n}")).collect();
    for (field, value, reason) in [
        ("region", json!("us-gov-west-1"), "GovCloud"),
        ("region", json!("cn-north-1"), "region is not one of AWS"),
        ("key", json!("ASIAFAKE:x"), "ends by itself"),
        ("key", json!("ABSKfake"), "for Bedrock alone"),
        ("key", json!("AKIAFAKE"), "both parts"),
        ("subnets", json!([]), "from 1 to 6"),
        ("subnets", json!(many), "from 1 to 6"),
        ("subnets", json!(["sg-1234567890abcdef0"]), "not all IDs"),
        ("image_id", json!("image"), "ami-"),
        ("security_group", json!("group"), "sg-"),
        ("max_systems", json!(0), "from 1 to 100"),
        ("max_data_gib", json!(0), "at least 1"),
        ("version", json!("x"), "no version yet"),
        // Of a Proxmox.
        ("node", json!("pve1"), "unknown"),
        ("connect_ca", json!("x"), "unknown"),
        ("kind", json!("azure"), "unknown"),
    ] {
        let reply = setup
            .post("/api/platforms", with(fields(), field, value))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}");
        assert!(reply.text().contains(reason), "{field}: {}", reply.text());
    }
    for (missing, reason) in [("key", "key is missing"), ("max_data_gib", "missing")] {
        let reply = setup
            .post("/api/platforms", without(fields(), missing))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{missing}");
        assert!(reply.text().contains(reason), "{}", reply.text());
    }
    // Without its kind it would be a Proxmox.
    let reply = setup
        .post("/api/platforms", without(fields(), "kind"))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    setup.finish().await;
}

#[tokio::test]
async fn kind_and_region_never_change() {
    let setup = Setup::new().await;
    let proxmox = common::proxmox::FakeProxmox::start().await;
    let at_home = setup.create(proxmox.platform("Home")).await;
    let id = setup.create(fields()).await;
    let before = [setup.shown(at_home).await, setup.shown(id).await];

    for (of, given, reason) in [
        (at_home, with(fields(), "name", json!("Home")), "kind"),
        (
            id,
            with(proxmox.platform("Home"), "name", json!("Cloud")),
            "kind",
        ),
        (
            id,
            with(fields(), "region", json!("eu-central-1")),
            "region cannot change",
        ),
    ] {
        let reply = setup.put(of, given).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.text().contains(reason), "{}", reply.text());
    }
    assert_eq!([setup.shown(at_home).await, setup.shown(id).await], before);

    // Nor by the way past the API.
    let mut tx = setup.pool.begin().await.unwrap();
    let mut other = platforms::find_for_update(&mut tx, id).await.unwrap();
    other.id = at_home;
    other.name = "Third".into();
    let refused = platforms::save(&mut tx, &other).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("another kind"),
        "{refused:?}"
    );
    drop(tx);
    assert_eq!(setup.shown(at_home).await, before[0]);
    setup.finish().await;
}

#[tokio::test]
async fn this_service_signs_in_with_its_own_role() {
    let setup = Setup::new().await;
    let id = setup.create(with(fields(), "key", Value::Null)).await;
    let shown = setup.shown(id).await;
    assert_eq!(shown["signs_in_with"], "role");
    let findings = setup.check(id).await;
    only(&findings, "no size to choose from yet");
    assert!(findings[0].contains("as assumed-role/fake-service/"));
    let calls = setup.ec2.calls();
    assert!(calls
        .iter()
        .all(|call| call.signed_by.starts_with("ASIAFAKEOWN")));

    // To a key, and back.
    let reply = setup.put(id, fields()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(setup.shown(id).await["signs_in_with"], "key");
    let reply = setup.put(id, with(fields(), "key", Value::Null)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let sealed: Option<Vec<u8>> = sqlx::query_scalar("SELECT sealed FROM platforms")
        .fetch_one(&setup.pool)
        .await
        .unwrap();
    assert_eq!(sealed, None, "the key is still there");
    setup.finish().await;
}

#[tokio::test]
async fn a_service_without_a_role_says_so() {
    let setup = Setup::new().await;
    setup
        .aws
        .set_metadata(Metadata::NotFound, TimeDelta::hours(6));
    let id = setup.create(with(fields(), "key", Value::Null)).await;
    only(&setup.check(id).await, "no role of its own");
    assert!(setup.ec2.calls().is_empty(), "AWS was asked");
    setup.finish().await;
}

#[tokio::test]
async fn another_account_is_not_asked_anything() {
    let setup = Setup::new().await;
    let id = setup.create(fields()).await;
    setup.add_size(id, small()).await;
    assert!(problems(&setup.check(id).await).is_empty());
    let calls = setup.ec2.calls().len();

    let other = with(fields(), "key", json!(setup.key_in(OTHER_ACCOUNT)));
    assert_eq!(setup.put(id, other).await.status, StatusCode::NO_CONTENT);
    let findings = setup.check(id).await;
    only(&findings, OTHER_ACCOUNT);
    assert!(problems(&findings)[0].contains(ACCOUNT));
    assert_eq!(setup.ec2.calls().len(), calls, "it was asked");
    assert_eq!(setup.shown(id).await["account"], ACCOUNT);

    // The right one again.
    assert_eq!(setup.put(id, fields()).await.status, StatusCode::NO_CONTENT);
    assert!(problems(&setup.check(id).await).is_empty());
    setup.finish().await;
}

#[tokio::test]
async fn a_key_that_aws_does_not_take_is_told_from_one_that_it_refuses_everything() {
    let setup = Setup::new().await;
    let unknown = with(
        fields(),
        "key",
        json!(format!("AKIAFAKEUNKNOWNFAKE:{SECRET}")),
    );
    let id = setup.create(unknown).await;
    only(&setup.check(id).await, "does not accept the access key");
    assert!(setup.ec2.calls().is_empty());

    // As from another address than the policy names.
    assert_eq!(setup.put(id, fields()).await.status, StatusCode::NO_CONTENT);
    setup
        .ec2
        .set_policy(json!({ "Version": "2012-10-17", "Statement": [] }));
    let findings = setup.check(id).await;
    only(&findings, "public address");
    let said = problems(&findings)[0];
    assert!(
        said.contains("setup.sh access") && said.contains("--from"),
        "{said}"
    );
    assert_eq!(setup.shown(id).await["account"], ACCOUNT);

    setup.aws.is_root(ID);
    setup.ec2.set_policy(FakeEc2::policy());
    let findings = setup.check(id).await;
    assert!(
        problems(&findings)[0].contains("root user"),
        "{findings:#?}"
    );
    setup.finish().await;
}

#[tokio::test]
async fn a_check_says_what_is_wrong_with_image_and_network() {
    let setup = Setup::new().await;
    let id = setup.create(fields()).await;
    setup.add_size(id, small()).await;
    let ec2 = &setup.ec2;
    let whole = || {
        ec2.set_image(("available", "x86_64"), ("Triple-C template version 1", 20));
        ec2.set_image_tags(&[("triple-c", "image")]);
        ec2.set_network_tags(&[("triple-c", "network")]);
        ec2.let_in(false);
        ec2.recover();
    };
    let has = |findings: &[String], wanted: &str| {
        let problems = problems(findings);
        let is_there = problems
            .iter()
            .any(|text| text.starts_with("error: ") && text.contains(wanted));
        assert!(is_there, "{wanted}: {findings:#?}");
    };
    let version = "Triple-C template version 1";

    ec2.set_image(("pending", "x86_64"), (version, 20));
    only(&setup.check(id).await, "is not finished");
    ec2.set_image(("available", "arm64"), (version, 20));
    only(&setup.check(id).await, "systems are x86_64");
    ec2.set_image(
        ("available", "x86_64"),
        ("Triple-C template version 10", 20),
    );
    only(&setup.check(id).await, "is not described as");
    ec2.set_image(("available", "x86_64"), (version, 21));
    only(&setup.check(id).await, "is larger than the 20 GB");
    whole();

    ec2.set_image_tags(&[]);
    has(&setup.check(id).await, "has not the tag triple-c=image");
    whole();
    ec2.set_network_tags(&[("triple-c", "other")]);
    let findings = setup.check(id).await;
    has(&findings, &format!("the subnet {SUBNET} has not the tag"));
    has(
        &findings,
        &format!("the security group {GROUP} has not the tag"),
    );
    whole();
    ec2.let_in(true);
    only(&setup.check(id).await, "lets somebody in");
    whole();
    ec2.fail_each("DescribeSubnets", How::Refuse("InternalError"));
    has(&setup.check(id).await, "cannot be looked at");
    whole();
    assert!(problems(&setup.check(id).await).is_empty());

    // These two stay.
    ec2.add_image_disk("/dev/sdg", true);
    has(&setup.check(id).await, "more than one disk");
    ec2.move_group();
    has(&setup.check(id).await, "in another network");

    let mut gone = without(fields(), "key");
    gone["image_id"] = json!("ami-1a2b3c4d");
    gone["subnets"] = json!(["subnet-1a2b3c4d"]);
    gone["security_group"] = json!("sg-1a2b3c4d");
    assert_eq!(setup.put(id, gone).await.status, StatusCode::NO_CONTENT);
    let findings = setup.check(id).await;
    for what in ["image ami-", "subnet subnet-", "security group sg-"] {
        has(&findings, &format!("there is no {what}1a2b3c4d"));
    }
    setup.finish().await;
}

#[tokio::test]
async fn a_size_has_to_be_offered_in_a_zone_and_allowed() {
    let setup = Setup::new().await;
    setup.ec2.add_subnet();
    let id = setup
        .create(with(fields(), "subnets", json!([SUBNET, OTHER_SUBNET])))
        .await;
    setup.add_size(id, small()).await;
    let findings = setup.check(id).await;
    assert!(problems(&findings).is_empty(), "{findings:#?}");
    // In each subnet, as a system will be made, and once without the tags.
    let tried = setup.ec2.changes();
    let subnet = "NetworkInterface.1.SubnetId";
    let subnets: Vec<&str> = tried.iter().map(|call| &*call.parameters[subnet]).collect();
    assert_eq!(subnets.len(), 3);
    assert!(subnets.contains(&SUBNET) && subnets.contains(&OTHER_SUBNET));
    for call in &tried {
        assert_eq!(call.parameters["InstanceType"], "t3.medium");
        assert_eq!(call.parameters["ImageId"], IMAGE);
        assert_eq!(call.parameters["BlockDeviceMapping.2.Ebs.VolumeSize"], "30");
    }

    setup.ec2.does_not_offer("t3.medium", "us-west-2b");
    let findings = setup.check(id).await;
    only(&findings, "does not offer t3.medium in us-west-2b");
    assert!(problems(&findings)[0].starts_with("warning: "));
    setup.ec2.does_not_offer("t3.medium", "us-west-2a");
    let findings = setup.check(id).await;
    only(&findings, "us-west-2a and us-west-2b");
    assert!(problems(&findings)[0].starts_with("error: "));

    // What makes AWS refuse the launch itself.
    let one = with(fields(), "subnets", json!([SUBNET]));
    assert_eq!(setup.put(id, one).await.status, StatusCode::NO_CONTENT);
    for (code, wanted) in [
        (
            "UnauthorizedOperation",
            "the policy does not allow a system of t3.medium",
        ),
        ("VcpuLimitExceeded", "Service Quotas"),
    ] {
        setup.ec2.fail_each("RunInstances", How::Refuse(code));
        let findings = setup.check(id).await;
        let has = findings.iter().any(|text| text.contains(wanted));
        assert!(has, "{code}: {findings:#?}");
        setup.ec2.recover();
    }
    setup.finish().await;
}

/// AWS takes few launches at once, and those that are tried out count.
#[tokio::test]
async fn a_check_of_many_sizes_is_not_too_much_for_aws() {
    let setup = Setup::new().await;
    setup.ec2.add_subnet();
    let id = setup
        .create(with(fields(), "subnets", json!([SUBNET, OTHER_SUBNET])))
        .await;
    for kind in ["m7i-flex.large", "c7i-flex.large", "t3.large", "t3.medium"] {
        let size = json!({ "name": kind, "instance_type": kind, "data_gib": 30 });
        setup.add_size(id, size).await;
    }
    setup.ec2.takes_launches(5.0, 2.0);
    let findings = setup.check(id).await;
    assert!(problems(&findings).is_empty(), "{findings:#?}");
    let has = |wanted: &str| findings.iter().any(|text| text.contains(wanted));
    assert!(has("the policy allows systems of these sizes"));
    assert!(has("without the tags of this service are refused"));

    // Others in the account use it up.
    setup.ec2.takes_launches(3.0, 0.0);
    let findings = setup.check(id).await;
    only(&findings, "it is not known whether AWS would make all");
    assert!(problems(&findings)[0].starts_with("warning: "));
    setup.finish().await;
}

#[tokio::test]
async fn an_older_or_a_wider_policy_is_a_warning() {
    let setup = Setup::new().await;
    let id = setup.create(fields()).await;
    setup.add_size(id, small()).await;

    let mut older = FakeEc2::policy();
    let looks = older["Statement"][0]["Action"].as_array_mut().unwrap();
    looks.retain(|action| action != "ec2:DescribeInstanceTypeOfferings");
    setup.ec2.set_policy(older);
    let findings = setup.check(id).await;
    only(&findings, "which types a zone has");
    assert!(problems(&findings)[0].starts_with("warning: "));

    setup
        .ec2
        .set_policy(json!({ "Version": "2012-10-17", "Statement": [
        { "Effect": "Allow", "Action": "ec2:*", "Resource": "*" },
    ] }));
    let findings = setup.check(id).await;
    only(&findings, "without the tags of this service");
    assert!(problems(&findings)[0].starts_with("warning: "));
    setup.finish().await;
}

#[tokio::test]
async fn systems_have_to_reach_the_service_from_the_internet() {
    let setup = Setup::new().await;
    let id = setup
        .create(with(
            fields(),
            "connect_url",
            json!("wss://10.0.0.1/connect"),
        ))
        .await;
    setup.add_size(id, small()).await;
    only(
        &setup.check(id).await,
        "10.0.0.1 leads to a private address",
    );
    setup.finish().await;
}

#[tokio::test]
async fn what_aws_has_of_ours_is_offered() {
    let setup = Setup::new().await;
    setup.ec2.add_subnet();
    let ask = async |body: Value| {
        let name = Uuid::new_v4().to_string();
        let admin = add_user(&setup.pool, &name, true, &[]).await;
        let admin = Client::signed_in(&setup.router, &setup.pool, admin).await;
        let path = "/api/platforms/aws/offers";
        admin.send(Method::POST, path, Some(body)).await
    };
    let id = setup.create(fields()).await;
    for body in [
        json!({ "region": REGION, "key": key() }),
        json!({ "region": REGION, "key": null }),
        json!({ "region": REGION, "platform": id }),
    ] {
        let reply = ask(body.clone()).await;
        assert_eq!(reply.status, StatusCode::OK, "{body}: {}", reply.text());
        let offers = reply.json();
        assert_eq!(offers["account"], ACCOUNT);
        assert_eq!(offers["images"][0]["id"], IMAGE);
        assert_eq!(offers["images"][0]["is_ready"], true);
        let zone = |n: usize| offers["subnets"][n]["zone"].clone();
        assert_eq!([zone(0), zone(1)], ["us-west-2a", "us-west-2b"]);
        assert_eq!(offers["security_groups"][0]["id"], GROUP);
    }
    // What somebody else has in the account is not.
    setup.ec2.set_image_tags(&[]);
    setup.ec2.set_network_tags(&[("triple-c", "else")]);
    let offers = ask(json!({ "region": REGION, "key": key() })).await.json();
    for what in ["images", "subnets", "security_groups"] {
        assert_eq!(offers[what], json!([]), "{what}");
    }

    let wrong = format!("AKIAFAKEUNKNOWNFAKE:{SECRET}");
    let reply = ask(json!({ "region": REGION, "key": wrong })).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("does not accept the access key"));
    let reply = ask(json!({ "region": REGION })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    setup
        .ec2
        .set_policy(json!({ "Version": "2012-10-17", "Statement": [] }));
    let reply = ask(json!({ "region": REGION, "key": key() })).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("public address"), "{}", reply.text());

    let about = setup.admin.get("/api/platforms/aws").await.json();
    assert_eq!(about["installation"], json!(setup.state.installation));
    assert_eq!(about["not_yet"], NOT_YET);
    assert_eq!(about["types"].as_array().unwrap().len(), 4);

    let user = add_user(&setup.pool, "user", false, &[]).await;
    let user = Client::signed_in(&setup.router, &setup.pool, user).await;
    let reply = user.get("/api/platforms/aws").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let body = json!({ "region": REGION, "key": null });
    let path = "/api/platforms/aws/offers";
    let reply = user.send(Method::POST, path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    setup.finish().await;
}

#[tokio::test]
async fn a_size_is_of_its_platforms_kind() {
    let setup = Setup::new().await;
    let id = setup.create(fields()).await;
    let proxmox = common::proxmox::FakeProxmox::start().await;
    let at_home = setup.create(proxmox.platform("Home")).await;
    let plain = json!({ "name": "S", "cores": 2, "memory_mib": 4096, "data_gib": 20 });
    for (platform, size, reason) in [
        (id, plain.clone(), "instance_type instead of cores"),
        (id, with(small(), "cores", json!(2)), "follow from it"),
        (
            id,
            with(small(), "instance_type", json!("m7i.48xlarge")),
            "one of m7i-flex.large",
        ),
        (id, with(small(), "data_gib", json!(51)), "from 1 to 50"),
        (at_home, small(), "only for a platform at AWS"),
        (at_home, without(plain.clone(), "cores"), "missing"),
    ] {
        let reply = setup.add_size(platform, size).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{reason}");
        assert!(reply.text().contains(reason), "{}", reply.text());
    }
    let size = setup.add_size(at_home, plain).await;
    assert_eq!(size.status, StatusCode::CREATED);
    assert!(size.json().get("instance_type").is_none());
    setup.finish().await;
}

/// Whoever reads them by program finds what was there before, and one word more.
#[tokio::test]
async fn a_proxmox_is_shown_as_before_with_its_kind() {
    let setup = Setup::new().await;
    let proxmox = common::proxmox::FakeProxmox::start().await;
    // It is one also without a word on that.
    let plain = proxmox.platform("Home");
    assert!(plain.get("kind").is_none());
    let id = setup.create(plain).await;
    let mut named = proxmox.platform("House");
    named["kind"] = json!("proxmox");
    assert_eq!(setup.put(id, named).await.status, StatusCode::NO_CONTENT);

    let mut shown = setup.shown(id).await;
    let shown = shown.as_object_mut().unwrap();
    assert_eq!(shown.remove("kind"), Some(json!("proxmox")));
    let settings = [
        "bridge",
        "connect_url",
        "enabled",
        "image",
        "max_data_gib",
        "max_running_cores",
        "max_running_memory_mib",
        "name",
        "network",
        "node",
        "pool",
        "storage",
        "template_vmid",
        "url",
        "vmid_first",
        "vmid_last",
    ];
    let more = [
        "api_reachable",
        "ca",
        "checked_at",
        "connect_ca",
        "created_at",
        "findings",
        "has_token",
        "id",
        "in_use",
        "out_of_sight",
        "sizes",
        "unknown_guests",
        "unreachable_node",
        "unreachable_since",
        "version",
        "without_tags",
    ];
    let all: BTreeSet<&str> = settings.into_iter().chain(more).collect();
    let names: BTreeSet<&str> = shown.keys().map(String::as_str).collect();
    assert_eq!(names, all);
    let detail: Value =
        sqlx::query_scalar("SELECT detail FROM activity WHERE action = 'update_platform'")
            .fetch_one(&setup.pool)
            .await
            .unwrap();
    let old: BTreeSet<&str> = detail["old"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(old, BTreeSet::from(settings));
    assert_eq!(detail.as_object().unwrap().len(), 5, "{detail}");
    setup.finish().await;
}

/// Not through the page, and also not if the row says that it is open.
#[tokio::test]
async fn nobody_gets_a_system_on_aws_yet() {
    let setup = Setup::new().await;
    let open = with(fields(), "enabled", json!(true));
    let reply = setup.post("/api/platforms", open.clone()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains(NOT_YET), "{}", reply.text());
    let id = setup.create(fields()).await;
    let reply = setup.put(id, open).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains(NOT_YET), "{}", reply.text());
    let size = setup.add_size(id, small()).await.json()["id"].clone();
    let new = json!({ "name": "box", "size_id": size });
    let reply = setup.post("/api/systems", new.clone()).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());

    sqlx::query("UPDATE platforms SET enabled = true")
        .execute(&setup.pool)
        .await
        .unwrap();
    // It is for admins only.
    let user = add_user(&setup.pool, "user", false, &[]).await;
    let user = Client::signed_in(&setup.router, &setup.pool, user).await;
    assert_eq!(user.get("/api/sizes").await.json(), json!([]));
    let reply = user
        .send(Method::POST, "/api/systems", Some(new.clone()))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.text().contains("no such size"), "{}", reply.text());
    let sizes = setup.admin.get("/api/sizes").await.json();
    assert_eq!(sizes.as_array().unwrap().len(), 1);
    // And not yet for them either.
    let reply = setup.post("/api/systems", new).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains(NOT_YET), "{}", reply.text());
    for table in ["systems", "machines", "jobs"] {
        assert_eq!(count(&setup.pool, table).await, 0, "{table}");
    }
    assert!(setup.ec2.calls().is_empty());
    setup.finish().await;
}

/// As if there were a system on it already: nothing falls through to what is for a Proxmox.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whatever_is_not_made_for_aws_refuses() {
    let setup = Setup::new().await;
    let platform = setup.create(fields()).await;
    let owner = setup.admin_id;
    let system = triple_c_web::systems::SystemId(Uuid::new_v4());
    sqlx::query("INSERT INTO systems (id, owner_id, name) VALUES ($1, $2, 'box')")
        .bind(system)
        .bind(owner)
        .execute(&setup.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO machines (system_id, platform_id, instance_id, cores, memory_mib, data_gib,
             image, data_ready, wanted, power)
         VALUES ($1, $2, 'i-1234567890abcdef0', 2, 4096, 30, 'image:1', true, 'running',
             'running')",
    )
    .bind(system)
    .bind(platform)
    .execute(&setup.pool)
    .await
    .unwrap();
    let kind = platforms::kind_of(&setup.pool, system).await.unwrap();
    assert_eq!(kind, Some(Kind::Aws));

    let path = |what: &str| format!("/api/systems/{}/{what}", system.0);
    for (what, body) in [
        ("rebuild", None),
        ("update", None),
        ("snapshots", Some(json!({ "label": "before" }))),
    ] {
        let reply = setup.admin.send(Method::POST, &path(what), body).await;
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
    assert_eq!(count(&setup.pool, "jobs").await, 0);

    // Nor does a job, wherever it comes from: it ends, and says why.
    for kind in [
        JobKind::Create,
        JobKind::Start,
        JobKind::Stop,
        JobKind::Rebuild,
    ] {
        let mut tx = setup.pool.begin().await.unwrap();
        enqueue(&mut tx, system, kind, json!({}), actor())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let work = Arc::new(MachineWork(setup.state.clone()));
        let worker = Worker::start(&setup.pool, work, quick());
        let (state, error) = ended(&setup.pool, system).await;
        assert_eq!(state, "failed", "{kind:?}");
        assert!(error.unwrap().contains(NOT_YET), "{kind:?}");
        worker.stop().await;
    }

    triple_c_web::reconcile::once(&setup.state).await;
    let of_kind = platforms::find(&setup.pool, platform)
        .await
        .unwrap()
        .of_kind();
    assert!(matches!(of_kind, OfKind::Aws(_)));
    let power: String = sqlx::query_scalar("SELECT power FROM machines")
        .fetch_one(&setup.pool)
        .await
        .unwrap();
    assert_eq!(power, "running");
    assert!(setup.ec2.calls().is_empty());
    setup.finish().await;
}
