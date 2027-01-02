//! Platforms and sizes: who sees what of them, what is refused, and what a
//! check finds.

use std::sync::Mutex;
use std::time::Duration;

use axum::http::{Method, Response, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::crypto::check_key;
use triple_c_web::machines;
use triple_c_web::platforms::{
    self, Size, FOR_SNAPSHOTS, REQUIRED_ON_BRIDGE, REQUIRED_ON_POOL, REQUIRED_ON_STORAGE,
};
use triple_c_web::routes::router;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::add_system;
use common::machine::{soon, until};
use common::proxmox::{
    FakeProxmox, How, Statistics, API_TOKEN, BRIDGE, FIRST, NODE, POOL, STORAGE, TEMPLATE,
    TEMPLATE_HAS,
};
use common::sign_in::count;
use common::{add_user, Client, Reply};

const OTHER_TOKEN: &str = "tcw@pve!web=0ddba11d-0000-4000-8000-000000000000";

struct Setup {
    pool: PgPool,
    state: AppState,
    router: Router,
    admin: Client,
    fake: FakeProxmox,
}

impl Setup {
    async fn new() -> Setup {
        let pool = common::test_db().await;
        let mut state = common::state(pool.clone());
        state.installation = platforms::installation(&pool).await.unwrap();
        let router = router(state.clone());
        let admin = add_user(&pool, "root", true, &[]).await;
        Setup {
            admin: Client::signed_in(&router, &pool, admin).await,
            fake: FakeProxmox::start().await,
            pool,
            state,
            router,
        }
    }

    async fn create(&self, fields: Value) -> Uuid {
        let reply = self
            .admin
            .send(Method::POST, "/api/platforms", Some(fields))
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        id_of(&reply)
    }

    async fn put(&self, id: Uuid, fields: Value) -> Reply {
        let path = format!("/api/platforms/{id}");
        self.admin.send(Method::PUT, &path, Some(fields)).await
    }

    async fn delete(&self, path: String) -> Reply {
        self.admin.send(Method::DELETE, &path, None).await
    }

    async fn add_size(&self, platform: Uuid, name: &str) -> Reply {
        let path = format!("/api/platforms/{platform}/sizes");
        let size = json!({ "name": name, "cores": 2, "memory_mib": 4096, "data_gib": 20 });
        self.admin.send(Method::POST, &path, Some(size)).await
    }

    /// The texts of what a check finds, with its level before each.
    async fn check(&self, id: Uuid) -> Vec<String> {
        let path = format!("/api/platforms/{id}/check");
        // Another admin each time: one may not ask so often in a minute.
        let name = Uuid::new_v4().to_string();
        let admin = add_user(&self.pool, &name, true, &[]).await;
        let admin = Client::signed_in(&self.router, &self.pool, admin).await;
        let reply = admin.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let findings = reply.json();
        let findings = findings.as_array().unwrap().iter();
        findings
            .map(|f| format!("{}: {}", text(&f["level"]), text(&f["text"])))
            .collect()
    }

    async fn actions(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT action FROM activity ORDER BY id")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

fn id_of(reply: &Reply) -> Uuid {
    reply.json()["id"].as_str().unwrap().parse().unwrap()
}

fn with(mut fields: Value, field: &str, value: Value) -> Value {
    fields[field] = value;
    fields
}

fn without(mut fields: Value, field: &str) -> Value {
    fields.as_object_mut().unwrap().remove(field);
    fields
}

/// The errors and warnings.
fn problems(findings: &[String]) -> Vec<&str> {
    let findings = findings.iter().map(String::as_str);
    findings.filter(|text| !text.starts_with("ok: ")).collect()
}

#[tokio::test]
async fn a_platform_never_shows_its_token() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");

    let created = setup
        .admin
        .send(Method::POST, "/api/platforms", Some(fields.clone()))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let id = id_of(&created);
    let renamed = with(fields, "name", json!("House"));
    assert_eq!(setup.put(id, renamed).await.status, StatusCode::NO_CONTENT);
    setup.check(id).await;
    let listed = setup.admin.get("/api/platforms").await;
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    assert_eq!(listed.json()[0]["has_token"], true);
    assert_eq!(listed.json()[0]["name"], "House");
    let row: String = sqlx::query_scalar("SELECT to_jsonb(platforms)::text FROM platforms")
        .fetch_one(&setup.pool)
        .await
        .unwrap();
    let activity: Vec<String> = sqlx::query_scalar("SELECT to_jsonb(activity)::text FROM activity")
        .fetch_all(&setup.pool)
        .await
        .unwrap();
    assert_eq!(activity.len(), 2);

    let secret = API_TOKEN.split_once('=').unwrap().1;
    let debug = format!("{platform:?}");
    for text in [
        created.text(),
        listed.text(),
        &row,
        &debug,
        &activity.join(""),
    ] {
        assert!(!text.contains(secret), "{text}");
    }
    // It is there all the same.
    let proxmox = platforms::client(&setup.state, &platform.on_proxmox().unwrap()).unwrap();
    assert!(proxmox.version().await.is_ok());
    setup.finish().await;
}

#[tokio::test]
async fn a_token_in_the_wrong_place_is_not_repeated() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let secret = API_TOKEN.split_once('=').unwrap().1;
    for field in [
        "url",
        "ca",
        "token",
        "node",
        "pool",
        "storage",
        "bridge",
        "image",
        "connect_url",
        "connect_ca",
        "network",
        "vmid_first",
        "nmae",
    ] {
        let bad = with(fields.clone(), field, json!(format!("({secret})")));
        let reply = setup
            .admin
            .send(Method::POST, "/api/platforms", Some(bad))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}");
        assert!(!reply.text().contains(secret), "{field}: {}", reply.text());
    }
    assert_eq!(count(&setup.pool, "platforms").await, 0);
    setup.finish().await;
}

#[tokio::test]
async fn a_sealed_token_opens_for_its_own_platform_only() {
    let setup = Setup::new().await;
    let first = setup.create(setup.fake.platform("A")).await;
    let second = setup.create(setup.fake.platform("B")).await;
    sqlx::query(
        "UPDATE platforms SET sealed = (SELECT sealed FROM platforms WHERE id = $1) WHERE id = $2",
    )
    .bind(first)
    .bind(second)
    .execute(&setup.pool)
    .await
    .unwrap();

    for (id, opens) in [(first, true), (second, false)] {
        let platform = platforms::find(&setup.pool, id).await.unwrap();
        assert_eq!(
            platforms::client(&setup.state, &platform.on_proxmox().unwrap()).is_ok(),
            opens
        );
    }
    setup.finish().await;
}

#[tokio::test]
async fn another_url_needs_the_token_again() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    let elsewhere = FakeProxmox::start().await;
    let kept = without(fields.clone(), "token");

    let mut port = setup.fake.url.clone();
    port.set_port(Some(1)).unwrap();
    for (field, value) in [
        ("url", json!(elsewhere.url)),
        ("url", json!(port)),
        ("ca", json!(elsewhere.ca)),
        ("ca", Value::Null),
    ] {
        let reply = setup
            .put(id, with(kept.clone(), field, value.clone()))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}: {value}");
        assert!(
            reply.text().contains("token must be given again"),
            "{}",
            reply.text()
        );
    }
    // Anything else does not.
    let reply = setup
        .put(id, with(kept.clone(), "image", json!("image:2")))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    assert_eq!(platform.image, "image:2");
    let proxmox = platforms::client(&setup.state, &platform.on_proxmox().unwrap()).unwrap();
    assert!(proxmox.version().await.is_ok());

    let mut moved = with(fields, "url", json!(elsewhere.url));
    moved["ca"] = json!(elsewhere.ca);
    assert_eq!(setup.put(id, moved).await.status, StatusCode::NO_CONTENT);
    let another = with(kept, "token", json!(OTHER_TOKEN));
    assert_eq!(setup.put(id, another).await.status, StatusCode::NO_CONTENT);
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    let proxmox = platforms::client(&setup.state, &platform.on_proxmox().unwrap()).unwrap();
    assert!(
        proxmox.version().await.is_err(),
        "the old token is still used"
    );
    setup.finish().await;
}

/// The version of a platform, as an admin sees it.
async fn version_of(setup: &Setup, id: Uuid) -> Value {
    let shown = setup.admin.get("/api/platforms").await.json();
    let shown = shown.as_array().unwrap().iter();
    let mut shown = shown.filter(|platform| platform["id"] == json!(id));
    let version = shown.next().unwrap()["version"].clone();
    assert!(version.is_string(), "{version}");
    version
}

#[tokio::test]
async fn a_change_can_say_which_settings_it_was_made_from() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let reply = setup
        .admin
        .send(Method::POST, "/api/platforms", Some(fields.clone()))
        .await;
    let id = id_of(&reply);
    let first = version_of(&setup, id).await;
    assert_eq!(reply.json()["version"], first);
    // Neither of these is a setting.
    setup.check(id).await;
    let size = setup.add_size(id, "Small").await;
    assert_eq!(size.status, StatusCode::CREATED);
    assert_eq!(version_of(&setup, id).await, first);

    let kept = without(fields.clone(), "token");
    let from = |fields: &Value, version: &Value| with(fields.clone(), "version", version.clone());
    let more = with(kept.clone(), "max_running_cores", json!(9));
    let reply = setup.put(id, from(&more, &first)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let second = version_of(&setup, id).await;
    assert_ne!(second, first);

    // Whoever has seen only the first would undo that.
    for stale in [first, json!("nonsense")] {
        let reply = setup.put(id, from(&kept, &stale)).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(
            reply.text().contains("changed meanwhile"),
            "{}",
            reply.text()
        );
    }
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    assert_eq!(platform.max_running_cores, 9);

    // Another token is another state, though nobody is shown one.
    let reply = setup
        .put(id, with(more.clone(), "token", json!(OTHER_TOKEN)))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_ne!(version_of(&setup, id).await, second);
    let reply = setup.put(id, from(&fields, &second)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    // So are other certificates.
    let before = version_of(&setup, id).await;
    let with_ca = with(more, "connect_ca", fields["ca"].clone());
    assert_eq!(setup.put(id, with_ca).await.status, StatusCode::NO_CONTENT);
    assert_ne!(version_of(&setup, id).await, before);

    // Who does not say it replaces what there is.
    assert_eq!(setup.put(id, kept).await.status, StatusCode::NO_CONTENT);
    // Nothing is there that a new one could have been made from.
    let another = with(setup.fake.platform("Second"), "version", json!("x"));
    let reply = setup
        .admin
        .send(Method::POST, "/api/platforms", Some(another))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    setup.finish().await;
}

#[tokio::test]
async fn what_cannot_be_a_platform_is_refused() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let key = "-----BEGIN PRIVATE";
    let key = format!("{key} KEY-----\nAAAA\n-----END PRIVATE KEY-----\n");
    for (field, value) in [
        ("name", json!("")),
        ("url", json!("http://pve.example.com:8006")),
        ("url", json!("https://pve.example.com/api2")),
        ("url", json!("https://user:word@pve.example.com")),
        ("ca", json!("nothing")),
        ("ca", json!(format!("{}{key}", setup.fake.ca))),
        (
            "ca",
            json!(format!("{}{}", setup.fake.ca, "\n".repeat(16 * 1024))),
        ),
        ("connect_ca", json!(key)),
        ("token", Value::Null),
        ("node", json!("../pve")),
        ("pool", json!("a//b")),
        ("pool", json!("..")),
        ("storage", json!("a:b")),
        ("bridge", json!("vmbr0,tag=5")),
        ("template_vmid", json!(99)),
        ("template_vmid", json!(FIRST)),
        ("vmid_first", json!(9999)),
        ("network", json!({ "addressing": "static" })),
        ("image", json!("image with spaces")),
        ("image", json!("--privileged")),
        ("connect_url", json!("ws://203.0.113.10/connect")),
        ("connect_url", json!("wss://203.0.113.10/connect?token=a")),
        ("max_running_cores", json!(0)),
        ("max_running_memory_mib", json!(-1)),
        ("max_data_gib", json!(0)),
        ("unknown", json!(1)),
    ] {
        let bad = with(fields.clone(), field, value.clone());
        let reply = setup
            .admin
            .send(Method::POST, "/api/platforms", Some(bad))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}: {value}");
    }
    assert_eq!(count(&setup.pool, "platforms").await, 0);

    setup.create(fields.clone()).await;
    let reply = setup
        .admin
        .send(Method::POST, "/api/platforms", Some(fields))
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(setup.actions().await, ["create_platform"]);
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_nothing_wrong_where_nothing_is() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;

    let findings = setup.check(id).await;

    assert_eq!(problems(&findings), [""; 0]);
    assert!(findings.len() >= 6, "{findings:?}");
    assert_eq!(setup.fake.changes(), [""; 0]);
    let shown = &setup.admin.get("/api/platforms").await.json()[0];
    assert_eq!(shown["findings"].as_array().unwrap().len(), findings.len());
    assert!(shown["checked_at"].is_string());
    // It was about other settings.
    let fields = with(setup.fake.platform("Home"), "bridge", json!("vmbr1"));
    setup.put(id, fields).await;
    let shown = &setup.admin.get("/api/platforms").await.json()[0];
    assert_eq!(shown["findings"], json!([]));
    assert!(shown["checked_at"].is_null());
    setup.finish().await;
}

#[tokio::test]
async fn the_check_names_each_missing_privilege() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let required = [
        (format!("/pool/{POOL}"), &REQUIRED_ON_POOL[..]),
        (format!("/storage/{STORAGE}"), &REQUIRED_ON_STORAGE[..]),
        (
            format!("/sdn/zones/localnetwork/{BRIDGE}"),
            &REQUIRED_ON_BRIDGE[..],
        ),
    ];
    let mut looked_at = 0;
    for (path, privileges) in &required {
        for privilege in *privileges {
            setup.fake.revoke(path, privilege);
            let findings = setup.check(id).await;
            let expected = format!("error: the token lacks the privilege {privilege} on {path}");
            assert!(findings.contains(&expected), "{expected}: {findings:?}");
            let lacking = findings.iter().filter(|text| text.contains("lacks"));
            assert_eq!(lacking.count(), 1, "{findings:?}");
            setup.fake.grant(path, privilege);
            looked_at += 1;
        }
    }
    assert_eq!(looked_at, 16);
    setup.finish().await;
}

/// An error would call a platform broken that is as good as before.
#[tokio::test]
async fn the_check_warns_without_the_right() {
    let setup = Setup::new().await;
    let pool = format!("/pool/{POOL}");
    // One with only the privileges that were enough before is added as ever.
    setup.fake.revoke(&pool, FOR_SNAPSHOTS);
    let id = setup.create(setup.fake.platform("Home")).await;

    let findings = setup.check(id).await;

    let problems = problems(&findings);
    assert_eq!(problems.len(), 1, "{findings:?}");
    let expected = format!(
        "warning: the token lacks the privilege VM.Snapshot on {pool}, so nobody can take \
         snapshots; everything else works"
    );
    assert!(problems[0].starts_with(&expected), "{}", problems[0]);
    let command = "pveum role modify TripleCVMs --append 1 --privs \"VM.Snapshot\"";
    assert!(problems[0].contains(command), "{}", problems[0]);
    assert!(!REQUIRED_ON_POOL.contains(&FOR_SNAPSHOTS));

    setup.fake.grant(&pool, FOR_SNAPSHOTS);
    let findings = setup.check(id).await;
    assert!(!findings.iter().any(|text| text.contains("napshot")));
    setup.finish().await;
}

#[tokio::test]
async fn the_check_warns_about_other_guests_in_the_pool() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let ours = format!("tci-{}", setup.state.installation);
    // Ours, in the range of our VMIDs, too.
    setup.fake.add_guest(FIRST, Some(POOL), &[("tags", &ours)]);
    assert_eq!(problems(&setup.check(id).await), [""; 0]);

    setup
        .fake
        .add_guest(500, Some(POOL), &[("tags", "tci-other")]);
    setup.fake.add_container(501, Some(POOL), "");
    // Not in the pool, and not seen.
    setup.fake.add_guest(502, None, &[]);

    let findings = setup.check(id).await;
    let problems = problems(&findings);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("warning: "), "{problems:?}");
    assert!(
        problems[0].contains("this token can delete them: 500, 501"),
        "{problems:?}"
    );
    setup.finish().await;
}

/// Two platforms of one cluster are in the same pool, each with a template of its own.
#[tokio::test]
async fn the_check_knows_the_templates_of_the_other_platforms() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    setup.fake.add_guest(TEMPLATE + 1, Some(POOL), &[]);
    let stranger = format!("can delete them: {}", TEMPLATE + 1);
    let is_named = |findings: &[String]| problems(findings).iter().any(|p| p.contains(&stranger));
    assert!(is_named(&setup.check(id).await));

    let mut other = setup.fake.platform("Fast");
    for (field, value) in [
        ("template_vmid", json!(TEMPLATE + 1)),
        ("vmid_first", json!(8600)),
        ("vmid_last", json!(8609)),
    ] {
        other = with(other, field, value);
    }
    let other = setup.create(other).await;

    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    // With another pool, or of a cluster that is neither at this address nor has this node,
    // the number says nothing.
    for (change, is_stranger) in [
        ("UPDATE platforms SET pool = 'other' WHERE id = $1", true),
        ("UPDATE platforms SET pool = 'tcw' WHERE id = $1", false),
        (
            "UPDATE platforms SET url = 'https://192.0.2.1:8006/' WHERE id = $1",
            false,
        ),
        ("UPDATE platforms SET node = 'node9' WHERE id = $1", true),
    ] {
        sqlx::query(change)
            .bind(other)
            .execute(&setup.pool)
            .await
            .unwrap();
        assert_eq!(is_named(&setup.check(id).await), is_stranger, "{change}");
    }
    setup.finish().await;
}

const REACHES: &str = "reach the Proxmox API";

/// The warning that a system could reach the API, as the page gets it.
async fn reaches(setup: &Setup) -> Value {
    let shown = &setup.admin.get("/api/platforms").await.json()[0];
    let findings = shown["findings"].as_array().unwrap();
    let is_it = |one: &&Value| one["text"].as_str().unwrap().contains(REACHES);
    findings.iter().find(is_it).unwrap().clone()
}

async fn reachable(setup: &Setup, is_reachable: bool) {
    sqlx::query("UPDATE platforms SET api_reachable = $1")
        .bind(is_reachable)
        .execute(&setup.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_warning_can_be_acknowledged_until_it_goes() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let path = format!("/api/platforms/{id}/known-warnings");
    let say = |text: &Value, known: bool| {
        let body = json!({ "text": text, "known": known });
        setup.admin.send(Method::PUT, &path, Some(body))
    };
    reachable(&setup, true).await;
    setup.check(id).await;
    let text = reaches(&setup).await["text"].clone();
    assert!(reaches(&setup).await["known"].is_null());

    // Twice is as good as once.
    for _ in 0..2 {
        assert_eq!(say(&text, true).await.status, StatusCode::NO_CONTENT);
    }
    let known = reaches(&setup).await;
    assert_eq!(known["level"], "warning");
    assert_eq!(known["known"]["by"], "root@example.com");
    assert!(known["known"]["at"].is_string());

    // It stays so after a check, and when that did not get as far.
    setup.check(id).await;
    assert!(reaches(&setup).await["known"].is_object());
    setup
        .fake
        .fail(setup.fake.calls().len() + 1, How::Refuse(500));
    assert!(setup
        .check(id)
        .await
        .iter()
        .any(|f| f.starts_with("error: ")));
    setup.check(id).await;
    assert!(reaches(&setup).await["known"].is_object());

    // Nor is it forgotten if only some of it could not be looked at.
    reachable(&setup, false).await;
    setup.fake.refuse("/access/permissions", 1);
    let found = setup.check(id).await;
    let has = |text: &str| found.iter().any(|one| one.contains(text));
    assert!(has("privileges cannot be listed"), "{found:?}");
    assert!(!has("error: "), "{found:?}");
    setup.fake.recover();
    reachable(&setup, true).await;
    setup.check(id).await;
    assert!(reaches(&setup).await["known"].is_object());

    // Once it was gone, it is news again.
    reachable(&setup, false).await;
    setup.check(id).await;
    assert!(reaches(&setup).await["known"].is_null());
    reachable(&setup, true).await;
    setup.check(id).await;
    assert!(reaches(&setup).await["known"].is_null());

    // And it can be taken back.
    assert_eq!(say(&text, true).await.status, StatusCode::NO_CONTENT);
    for _ in 0..2 {
        assert_eq!(say(&text, false).await.status, StatusCode::NO_CONTENT);
    }
    assert!(reaches(&setup).await["known"].is_null());
    let actions = setup.actions().await;
    let about = actions
        .iter()
        .filter(|a| a.ends_with("acknowledge_warning"));
    assert_eq!(
        about.collect::<Vec<_>>(),
        [
            "acknowledge_warning",
            "acknowledge_warning",
            "unacknowledge_warning"
        ]
    );
    setup.finish().await;
}

/// The text names the first ten and how many more: another one among those is news.
#[tokio::test]
async fn an_acknowledged_list_is_all_that_is_on_it() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    for vmid in 7000..7012 {
        setup.fake.add_guest(vmid, Some(POOL), &[]);
    }
    let strangers = async || {
        setup.check(id).await;
        let shown = setup.admin.get("/api/platforms").await.json()[0]["findings"].clone();
        let all = shown.as_array().unwrap();
        let is_it = |one: &&Value| one["text"].as_str().unwrap().contains("7000, 7001");
        all.iter().find(is_it).unwrap().clone()
    };
    let before = strangers().await;
    let text = before["text"].as_str().unwrap();
    assert!(text.ends_with("7009 and 2 more"), "{text}");
    let path = format!("/api/platforms/{id}/known-warnings");
    let body = json!({ "text": text, "known": true });
    let done = setup.admin.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(done.status, StatusCode::NO_CONTENT, "{}", done.text());
    assert!(strangers().await["known"].is_object());

    // It goes to another pool.
    setup.fake.add_guest(7011, None, &[]);
    setup.fake.add_guest(7012, Some(POOL), &[]);
    let after = strangers().await;
    assert_eq!(after["text"], before["text"]);
    assert!(after["known"].is_null(), "{after}");
    setup.finish().await;
}

/// Whether a system reaches the API is known again only after the next new system.
#[tokio::test]
async fn what_is_acknowledged_outlasts_other_settings_but_not_another_place() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    reachable(&setup, true).await;
    setup.check(id).await;
    let text = reaches(&setup).await["text"].clone();
    let path = format!("/api/platforms/{id}/known-warnings");
    let body = json!({ "text": text, "known": true });
    let done = setup.admin.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(done.status, StatusCode::NO_CONTENT, "{}", done.text());

    for (field, value, stays) in [
        ("enabled", json!(true), true),
        ("storage", json!("other"), false),
    ] {
        let changed = setup.put(id, with(fields.clone(), field, value)).await;
        assert_eq!(changed.status, StatusCode::NO_CONTENT, "{}", changed.text());
        // Nobody knows now, and this check has no error.
        let back = with(fields.clone(), "enabled", json!(true));
        setup.put(id, back).await;
        let found = setup.check(id).await;
        assert!(!found.iter().any(|one| one.contains(REACHES)), "{found:?}");
        assert!(
            !found.iter().any(|one| one.starts_with("error: ")),
            "{found:?}"
        );
        reachable(&setup, true).await;
        setup.check(id).await;
        assert_eq!(reaches(&setup).await["known"].is_object(), stays, "{field}");
    }
    setup.finish().await;
}

#[tokio::test]
async fn only_a_warning_that_is_there_can_be_acknowledged() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let fields = with(setup.fake.platform("Other"), "storage", json!("none"));
    let other = with(fields, "vmid_first", json!(8600));
    let other = setup.create(with(other, "vmid_last", json!(8609))).await;
    reachable(&setup, true).await;
    setup.check(id).await;
    let findings = setup.check(other).await;
    let text = |begin: &str| {
        let found = findings.iter().find_map(|one| one.strip_prefix(begin));
        found.unwrap().to_owned()
    };
    let warning = findings.iter().find(|one| one.contains(REACHES)).unwrap();
    let warning = warning.strip_prefix("warning: ").unwrap().to_owned();
    let send = |id: Uuid, text: String| {
        let path = format!("/api/platforms/{id}/known-warnings");
        let body = json!({ "text": text, "known": true });
        let admin = &setup.admin;
        async move { admin.send(Method::PUT, &path, Some(body)).await.status }
    };
    for text in [text("error: "), text("ok: "), "another".into()] {
        assert_eq!(
            send(other, text.clone()).await,
            StatusCode::CONFLICT,
            "{text}"
        );
    }
    assert_eq!(
        send(Uuid::new_v4(), warning.clone()).await,
        StatusCode::NOT_FOUND
    );
    // It is known of this platform only, and goes with it.
    assert_eq!(send(other, warning).await, StatusCode::NO_CONTENT);
    let platforms = setup.admin.get("/api/platforms").await.json();
    for platform in platforms.as_array().unwrap() {
        let findings = platform["findings"].as_array().unwrap();
        let is_any = findings.iter().any(|one| one["known"].is_object());
        assert_eq!(is_any, platform["id"] == json!(other));
    }
    let gone = setup.delete(format!("/api/platforms/{other}")).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.text());
    setup.finish().await;
}

#[tokio::test]
async fn the_check_warns_about_privileges_outside_the_pool() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    for (path, privilege) in [
        ("/", "VM.Audit"),
        ("/vms", "VM.PowerMgmt"),
        ("/vms/501", "VM.Config.Disk"),
        ("/pool/other", "VM.Allocate"),
    ] {
        setup.fake.grant(path, privilege);
        let findings = setup.check(id).await;
        let found = problems(&findings);
        let warned = found.iter().any(|text| {
            text.starts_with("warning: the token has privileges")
                && text.contains(&format!("on {path}:"))
        });
        assert!(warned, "{path}: {found:?}");
        setup.fake.revoke(path, privilege);
    }
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_vmids_that_others_use() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    // Of which only the first can be seen.
    setup.fake.add_guest(FIRST + 1, Some(POOL), &[]);
    setup.fake.add_guest(FIRST + 3, None, &[]);

    let findings = setup.check(id).await;

    let expected = format!("others use {}, {}", FIRST + 1, FIRST + 3);
    let found = findings
        .iter()
        .any(|text| text.starts_with("error: ") && text.ends_with(&expected));
    assert!(found, "{findings:?}");
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_a_template_that_will_not_do() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let good = setup.fake.config(TEMPLATE);
    let fake = &setup.fake;
    let has: Vec<&str> = good.keys().map(String::as_str).collect();
    assert_eq!(has, TEMPLATE_HAS);
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    let changes: [(&str, &dyn Fn()); 10] = [
        ("build-template.sh", &|| {
            fake.set(TEMPLATE, "description", "Triple-C template version 10")
        }),
        ("guest agent", &|| fake.set(TEMPLATE, "agent", "0")),
        ("no OS disk", &|| fake.unset(TEMPLATE, "scsi0")),
        ("a disk at scsi1", &|| {
            fake.set(TEMPLATE, "scsi1", "local-zfs:vm-9000-disk-1")
        }),
        ("a disk at scsi1", &|| {
            fake.set_pending(TEMPLATE, "scsi1", "local-zfs:vm-9000-disk-1")
        }),
        ("a disk at sata0", &|| {
            fake.set(TEMPLATE, "sata0", "local-zfs:base-9000-disk-1,size=4M")
        }),
        ("a disk at efidisk0", &|| {
            fake.set(TEMPLATE, "efidisk0", "local-zfs:base-9000-disk-1,size=1M")
        }),
        ("a disk at ide3", &|| {
            fake.set(TEMPLATE, "ide3", "other:vm-9000-cloudinit,media=cdrom")
        }),
        ("not a template", &|| fake.unset(TEMPLATE, "template")),
        ("has no guest", &|| fake.move_to_pool(TEMPLATE, None)),
    ];
    for (expected, change) in changes {
        change();
        let findings = setup.check(id).await;
        let found = problems(&findings);
        let is_found = found
            .iter()
            .any(|t| t.starts_with("error: ") && t.contains(expected));
        assert!(is_found, "{expected}: {found:?}");
        let good: Vec<(&str, &str)> = good.iter().map(|(k, v)| (&**k, &**v)).collect();
        fake.add_guest(TEMPLATE, Some(POOL), &good);
    }
    for (name, value) in [
        ("net1", "virtio=BC:24:11:00:00:01,bridge=vmbr0"),
        ("net12", "virtio=BC:24:11:00:00:01,bridge=vmbr0"),
        ("hostpci0", "0000:01:00.0"),
        ("usb0", "host=1234:5678"),
        ("usb3", "spice"),
        ("serial0", "/dev/ttyS0"),
        ("parallel0", "/dev/parport0"),
        ("virtiofs0", "dirid=home"),
        ("ivshmem", "size=32"),
        ("args", "-snapshot"),
        ("hookscript", "local:snippets/x"),
        ("cicustom", "network=local:snippets/x"),
        ("onboot", "1"),
    ] {
        for is_pending in [false, true] {
            match is_pending {
                true => fake.set_pending(TEMPLATE, name, value),
                false => fake.set(TEMPLATE, name, value),
            }
            let findings = setup.check(id).await;
            let expected = format!("error: the template 9000 has {name} set");
            let found = problems(&findings);
            assert!(found.iter().any(|t| t.starts_with(&expected)), "{found:?}");
            let good: Vec<(&str, &str)> = good.iter().map(|(k, v)| (&**k, &**v)).collect();
            fake.add_guest(TEMPLATE, Some(POOL), &good);
        }
    }
    fake.set(TEMPLATE, "onboot", "0");
    // Neither is copied.
    fake.set(TEMPLATE, "sata0", "none,media=cdrom");
    fake.set(TEMPLATE, "unused0", "local-zfs:vm-9000-disk-1");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.finish().await;
}

/// Two platforms for one bridge would give one address to two systems.
#[tokio::test]
async fn an_address_is_given_out_by_one_platform() {
    let setup = Setup::new().await;
    let range = |first: u8, last: u8| {
        json!({ "addressing": {
            "first": format!("192.0.2.{first}"), "last": format!("192.0.2.{last}"),
            "prefix": 24, "gateway": "192.0.2.1", "dns": ["192.0.2.1"],
        } })
    };
    let fields = |name: &str, network: Value| with(setup.fake.platform(name), "network", network);
    let post = async |fields: Value| {
        setup
            .admin
            .send(Method::POST, "/api/platforms", Some(fields))
            .await
    };
    let first = post(fields("Home", range(10, 20))).await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());

    let mut port = setup.fake.url.clone();
    port.set_port(Some(1)).unwrap();
    for url in [&setup.fake.url, &port] {
        let again = with(fields("Again", range(20, 30)), "url", json!(url));
        let again = post(again).await;
        assert_eq!(again.status, StatusCode::CONFLICT);
        assert!(again.text().contains("Home"), "{}", again.text());
    }
    // Another bridge or node may be another network, and other addresses are
    // others.
    let mut elsewhere = fields("Bridge", range(10, 20));
    elsewhere["bridge"] = json!("vmbr7");
    for good in [
        elsewhere,
        fields("Next", range(21, 30)),
        fields("Dhcp", json!({ "addressing": "dhcp" })),
    ] {
        let reply = post(good).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    // Nor by a change, while a platform is no other to itself.
    let path = format!("/api/platforms/{}", id_of(&first));
    let put = async |fields: Value| setup.admin.send(Method::PUT, &path, Some(fields)).await;
    assert_eq!(
        put(fields("Home", range(10, 21))).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        put(fields("Home", range(10, 19))).await.status,
        StatusCode::NO_CONTENT
    );
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_a_place_that_cannot_be_used() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    let found = async |expected: &str| {
        let findings = setup.check(id).await;
        let found = problems(&findings);
        let is_found = found
            .iter()
            .any(|t| t.starts_with("error: ") && t.contains(expected));
        assert!(is_found, "{expected}: {found:?}");
    };
    setup.fake.set_version("8.4.1");
    found("version 9 or later is needed").await;
    setup.fake.set_version("9.0.3");
    setup.fake.set_storage_active(false);
    found("not active").await;
    setup.fake.set_storage_active(true);
    for (field, value, expected) in [
        ("storage", "other", "the storage other cannot be used"),
        (
            "bridge",
            "vmbr7",
            "has no bridge vmbr7 that the token may see",
        ),
        ("pool", "other", "the pool other has no guest"),
        ("node", "pve2", "is not on the node pve2"),
    ] {
        let changed = with(fields.clone(), field, json!(value));
        assert_eq!(setup.put(id, changed).await.status, StatusCode::NO_CONTENT);
        found(expected).await;
    }
    setup.put(id, fields).await;
    setup.fake.fail_from(1, How::Refuse(401));
    found("does not accept the API token").await;
    setup.fake.fail_from(1, How::LoseAnswer);
    found("cannot be reached").await;
    setup.fake.recover();
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_an_agent_url_that_is_blocked() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    let check = async |url: &str, network: Value| {
        let mut fields = with(fields.clone(), "connect_url", json!(url));
        fields["network"] = network;
        let reply = setup.put(id, fields).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        let findings = setup.check(id).await;
        problems(&findings)
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let allowing = |port: u16| {
        let allowed = [json!({ "net": "192.168.7.20/32", "port": port })];
        json!({ "addressing": "dhcp", "dns": ["203.0.113.53"], "allowed": allowed })
    };

    let found = check(
        "wss://192.168.7.20/connect",
        json!({ "addressing": "dhcp", "dns": ["203.0.113.53"] }),
    )
    .await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("error: "), "{found:?}");
    assert!(
        found[0].contains("allow 192.168.7.20/32 with port 443"),
        "{found:?}"
    );
    assert_eq!(
        check("wss://192.168.7.20/connect", allowing(443)).await,
        [""; 0]
    );
    // Another port is another matter.
    assert_eq!(
        check("wss://192.168.7.20:8443/connect", allowing(443))
            .await
            .len(),
        1
    );
    assert_eq!(
        check("wss://192.168.7.20:8443/connect", allowing(8443)).await,
        [""; 0]
    );
    let found = check("wss://[2001:db8::1]/connect", allowing(443)).await;
    assert!(found[0].contains("only IPv6"), "{found:?}");
    // A name is looked up.
    let blocked = json!({ "addressing": "dhcp", "blocked": ["127.0.0.0/8"] });
    let found = check("wss://localhost/connect", blocked).await;
    assert!(found[0].contains("localhost is 127.0.0.1"), "{found:?}");

    // A DNS server can be asked all the same, so that is no error.
    let addressing = json!({ "first": "192.168.7.200", "last": "192.168.7.210", "prefix": 24,
                             "gateway": "192.168.7.1", "dns": ["192.168.7.1"] });
    let found = check(
        "wss://203.0.113.10/connect",
        json!({ "addressing": addressing }),
    )
    .await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("warning: the DNS server 192.168.7.1"),
        "{found:?}"
    );
    setup.finish().await;
}

/// Port 53 of a blocked network is open only for the servers that are named, so
/// an admin has to name the ones that the DHCP server gives out.
#[tokio::test]
async fn the_check_asks_for_the_dns_servers_of_a_network_with_dhcp() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    for (network, expected) in [
        (
            json!({ "addressing": "dhcp" }),
            Some("warning: no DNS server is named"),
        ),
        (
            json!({ "addressing": "dhcp", "dns": ["192.168.7.1"] }),
            Some("warning: the DNS server 192.168.7.1 is in the blocked network 192.168.0.0/16"),
        ),
        (
            json!({ "addressing": "dhcp", "dns": ["203.0.113.53"] }),
            None,
        ),
        // Every server can be reached.
        (json!({ "addressing": "dhcp", "blocked": [] }), None),
    ] {
        let reply = setup
            .put(id, with(fields.clone(), "network", network.clone()))
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        let shown = &setup.admin.get("/api/platforms").await.json()[0]["network"];
        assert_eq!(shown.get("dns"), network.get("dns"));
        let findings = setup.check(id).await;
        let found = problems(&findings);
        assert_eq!(found.len(), usize::from(expected.is_some()), "{found:?}");
        if let Some(expected) = expected {
            assert!(found[0].starts_with(expected), "{found:?}");
        }
    }
    setup.finish().await;
}

#[tokio::test]
async fn the_check_tells_what_a_system_could_reach() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    for (reachable, level) in [(true, "warning"), (false, "ok")] {
        sqlx::query("UPDATE platforms SET api_reachable = $1")
            .bind(reachable)
            .execute(&setup.pool)
            .await
            .unwrap();
        let findings = setup.check(id).await;
        let found = findings
            .iter()
            .find(|text| text.contains("reach the Proxmox API"))
            .unwrap();
        assert!(found.starts_with(level), "{found}");
    }
    setup.finish().await;
}

/// A range of a hundred, as at home, and one of far more.
#[tokio::test]
async fn the_check_says_which_vmids_it_looked_at() {
    let setup = Setup::new().await;
    let of = |last: u32| with(setup.fake.platform("Home"), "vmid_last", json!(last));
    let id = setup.create(of(8299)).await;
    let vmids = |findings: Vec<String>| {
        let mut found = findings.into_iter().filter(|f| f.contains("VMIDs"));
        let text = found.next().unwrap();
        assert_eq!(found.next(), None);
        text
    };
    let asked = || {
        let calls = setup.fake.calls();
        calls.iter().filter(|c| c.contains("/nextid")).count()
    };
    assert_eq!(
        vmids(setup.check(id).await),
        "ok: the VMIDs from 8200 to 8299 are free or ours"
    );
    assert_eq!(asked(), 100);
    // The last one, too.
    setup.fake.add_guest(8299, None, &[]);
    assert_eq!(
        vmids(setup.check(id).await),
        "error: of the VMIDs from 8200 to 8299, others use 8299"
    );
    setup.fake.remove(8299);

    setup.put(id, of(9000 - 1)).await;
    setup.fake.add_guest(8300, None, &[]);
    let before = asked();
    assert_eq!(
        vmids(setup.check(id).await),
        "ok: the VMIDs from 8200 to 8299 are free or ours; of those from 8300 to 8999, only \
         guests that the token sees were looked for"
    );
    assert_eq!(asked() - before, 100);
    // One that is seen needs no question.
    setup.fake.add_guest(8700, Some(POOL), &[]);
    let found = vmids(setup.check(id).await);
    assert!(found.starts_with("error: "), "{found}");
    assert!(found.contains("others use 8700;"), "{found}");
    setup.finish().await;
}

#[tokio::test]
async fn vmids_that_were_used_before_are_nobody_s() {
    let setup = Setup::new().await;
    let fields = with(setup.fake.platform("Home"), "vmid_last", json!(FIRST + 1));
    let id = setup.create(fields).await;
    setup.fake.enforce_unique_vmids();
    setup.fake.use_vmid(FIRST);
    let findings = setup.check(id).await;
    let found = problems(&findings);
    assert_eq!(found.len(), 1, "{found:?}");
    let expected = format!("warning: Proxmox gives out no more the VMIDs {FIRST}");
    assert!(found[0].starts_with(&expected), "{found:?}");
    // With none left, no system can be made.
    setup.fake.use_vmid(FIRST + 1);
    let findings = setup.check(id).await;
    assert!(
        problems(&findings)[0].starts_with("error: "),
        "{findings:?}"
    );
    assert!(problems(&findings)[0].contains("next-id"), "{findings:?}");
    // The same for a range that is not ours.
    setup.fake.enforce_vmid_range(100..FIRST);
    let findings = setup.check(id).await;
    assert!(
        problems(&findings)[0].starts_with("error: "),
        "{findings:?}"
    );
    setup.finish().await;
}

#[tokio::test]
async fn a_vnet_is_a_bridge_with_a_path_of_its_own() {
    let setup = Setup::new().await;
    let fields = with(setup.fake.platform("Home"), "bridge", json!("tcnet"));
    let id = setup.create(fields).await;
    let path = "/sdn/zones/lab/tcnet";
    setup.fake.add_vnet("lab", "tcnet");

    // Not seen, so neither is that it is one.
    let findings = setup.check(id).await;
    let found = problems(&findings);
    let hint = |text: &&str| {
        text.contains("has no bridge tcnet") && text.contains("/sdn/zones/<its zone>/tcnet")
    };
    assert!(found.iter().any(hint), "{found:?}");
    // Seen, but not to be used.
    setup.fake.grant(path, "SDN.Audit");
    let lacking = format!("error: the token lacks the privilege SDN.Use on {path}");
    assert_eq!(problems(&setup.check(id).await), [&*lacking]);
    // Used, whether its zone can be read or not.
    setup.fake.grant(path, "SDN.Use");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.fake.revoke(path, "SDN.Audit");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.finish().await;
}

#[tokio::test]
async fn one_privilege_on_the_agent_is_as_good_as_two() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let pool = format!("/pool/{POOL}");
    for privilege in ["VM.GuestAgent.Audit", "VM.GuestAgent.FileWrite"] {
        setup.fake.revoke(&pool, privilege);
    }
    assert_eq!(problems(&setup.check(id).await).len(), 2);
    setup.fake.grant(&pool, "VM.GuestAgent.Unrestricted");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    // But not as good as any other.
    setup.fake.revoke(&pool, "VM.Clone");
    assert_eq!(problems(&setup.check(id).await).len(), 1);
    setup.finish().await;
}

#[tokio::test]
async fn the_check_warns_about_a_token_that_can_delete_all_volumes() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    for path in [&*format!("/storage/{STORAGE}"), "/storage/other", "/"] {
        setup.fake.grant(path, "Datastore.Allocate");
        let findings = setup.check(id).await;
        let found = problems(&findings);
        assert_eq!(found.len(), 1, "{found:?}");
        let expected = format!("warning: the token has Datastore.Allocate on {path}:");
        assert!(found[0].starts_with(&expected), "{found:?}");
        setup.fake.revoke(path, "Datastore.Allocate");
    }
    setup.finish().await;
}

/// A clone has the disks and the network card of its template first, wherever
/// they are.
#[tokio::test]
async fn the_check_looks_at_where_the_template_is() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let base = setup.fake.config(TEMPLATE)["scsi0"].clone();
    let elsewhere = base.replace(STORAGE, "slow");
    setup.fake.set(TEMPLATE, "scsi0", &elsewhere);
    let findings = setup.check(id).await;
    let found = problems(&findings);
    let lacking = "error: the token lacks the privilege Datastore.AllocateSpace on /storage/slow";
    assert!(found.contains(&lacking), "{found:?}");
    let other = "warning: the template 9000 has disks on the storage slow";
    assert!(
        found.iter().any(|text| text.starts_with(other)),
        "{found:?}"
    );
    setup.fake.grant("/storage/slow", "Datastore.AllocateSpace");
    assert_eq!(problems(&setup.check(id).await).len(), 1);
    setup.fake.set(TEMPLATE, "scsi0", &base);

    let card = |rest: &str| format!("virtio=BC:24:11:00:00:00,bridge={rest}");
    setup.fake.set(TEMPLATE, "net0", &card("vmbr9"));
    let lacking = "error: the token lacks the privilege SDN.Use on /sdn/zones/localnetwork/vmbr9";
    let findings = setup.check(id).await;
    assert!(problems(&findings).contains(&lacking), "{findings:?}");
    // It is moved to the platform's afterwards.
    setup.fake.add_bridge("vmbr9");
    setup.fake.grant("/sdn/zones/localnetwork/vmbr9", "SDN.Use");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);

    // In a VLAN, it is the VLAN that counts.
    setup
        .fake
        .set(TEMPLATE, "net0", &card(&format!("{BRIDGE},tag=50")));
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    let bridge = format!("/sdn/zones/localnetwork/{BRIDGE}");
    setup.fake.revoke(&bridge, "SDN.Use");
    setup.fake.grant(&bridge, "SDN.Audit");
    let lacking = format!("error: the token lacks the privilege SDN.Use on {bridge}/50");
    assert_eq!(problems(&setup.check(id).await), [&*lacking]);
    setup.fake.grant(&format!("{bridge}/50"), "SDN.Use");
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.finish().await;
}

#[tokio::test]
async fn the_check_finds_a_datacenter_that_forbids_our_tags() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let about_tags = async || {
        let findings = setup.check(id).await;
        let found = problems(&findings);
        assert!(found.len() <= 1, "{found:?}");
        found.first().map(|text| text.to_string())
    };
    // Without `Sys.Audit` only that tags of guests are missing can be seen.
    setup.fake.set_tag_rules("none", &[]);
    let found = about_tags().await.unwrap();
    assert!(found.starts_with("warning: "), "{found}");
    assert!(found.contains("user-tag-access"), "{found}");
    setup.fake.set_tag_rules("existing", &[]);
    assert_eq!(about_tags().await, None);

    setup.fake.grant("/", "Sys.Audit");
    for rule in ["none", "list", "existing"] {
        setup.fake.set_tag_rules(rule, &[]);
        let found = about_tags().await.unwrap();
        assert!(found.starts_with("error: "), "{found}");
        assert!(found.contains(&format!("user-allow={rule}")), "{found}");
    }
    setup.fake.set_tag_rules("free", &["triple-c-template"]);
    assert_eq!(about_tags().await, None);
    // Who may change the rules is not held to them.
    setup.fake.set_tag_rules("none", &[]);
    setup.fake.grant("/", "Sys.Modify");
    assert_eq!(about_tags().await, None);
    setup.finish().await;
}

#[tokio::test]
async fn a_template_is_one_without_statistics_too() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    setup.fake.set_statistics(Statistics::Missing);
    assert_eq!(problems(&setup.check(id).await), [""; 0]);
    setup.finish().await;
}

#[tokio::test]
async fn who_is_no_admin_any_more_keeps_no_check() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let path = format!("/api/platforms/{id}/check");
    // What a system finds out meanwhile is no setting.
    for (change, status) in [
        ("UPDATE platforms SET api_reachable = false", StatusCode::OK),
        ("UPDATE users SET is_admin = false", StatusCode::FORBIDDEN),
    ] {
        sqlx::query("UPDATE platforms SET checked_at = NULL")
            .execute(&setup.pool)
            .await
            .unwrap();
        setup.fake.fail(
            setup.fake.calls().len() + 1,
            How::Late(Duration::from_millis(500)),
        );
        let asked = setup.fake.calls().len();
        let change = async {
            until(|| setup.fake.calls().len() > asked).await;
            sqlx::query(change).execute(&setup.pool).await.unwrap();
        };
        let (reply, ()) = tokio::join!(setup.admin.send(Method::POST, &path, None), change);
        assert_eq!(reply.status, status, "{}", reply.text());
        let platform = platforms::find(&setup.pool, id).await.unwrap();
        assert_eq!(platform.checked_at.is_some(), status == StatusCode::OK);
    }
    setup.finish().await;
}

// The answer below blocks a thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_of_settings_that_changed_is_not_kept() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
    let may_go_on = Mutex::new(may_go_on);
    // Held back until the platform is another.
    setup.fake.answer(move |_| {
        let _ = asked.send(());
        let _ = may_go_on.lock().unwrap().recv();
        Response::builder().status(500).body("".into()).unwrap()
    });
    let pool = setup.pool.clone();
    let change = tokio::spawn(async move {
        tokio::task::spawn_blocking(move || was_asked.recv())
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE platforms SET bridge = 'vmbr1'")
            .execute(&pool)
            .await
            .unwrap();
        drop(go_on);
    });

    let path = format!("/api/platforms/{id}/check");
    let reply = soon(setup.admin.send(Method::POST, &path, None)).await;

    change.await.unwrap();
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    assert_eq!(platform.checked_at, None);
    assert_eq!(platform.on_proxmox().unwrap().bridge.as_str(), "vmbr1");
    setup.finish().await;
}

#[tokio::test]
async fn users_see_sizes_and_nothing_else() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    let off = with(setup.fake.platform("Off"), "enabled", json!(false));
    let off = setup.create(off).await;
    let small = setup.add_size(id, "Small").await;
    assert_eq!(small.status, StatusCode::CREATED);
    assert_eq!(
        setup.add_size(off, "Hidden").await.status,
        StatusCode::CREATED
    );
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&setup.router, &setup.pool, ann).await;

    let sizes = ann.get("/api/sizes").await;

    assert_eq!(sizes.status, StatusCode::OK);
    let expected = json!([{ "id": id_of(&small), "platform": id, "name": "Small", "cores": 2,
                            "memory_mib": 4096, "data_gib": 20 }]);
    assert_eq!(sizes.json(), expected);
    assert_eq!(
        ann.get("/api/platforms").await.status,
        StatusCode::FORBIDDEN
    );
    let listed = setup.admin.get("/api/platforms").await.json();
    assert_eq!(listed[1]["sizes"][0]["name"], "Hidden");
    setup.finish().await;
}

#[tokio::test]
async fn a_platform_has_no_more_sizes_than_can_be_chosen_from() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    // One admin may not add so many in a minute.
    sqlx::query(
        "INSERT INTO sizes
         SELECT gen_random_uuid(), $1, 'Size ' || number, 2, 4096, 20
         FROM generate_series(1, 49) number",
    )
    .bind(id)
    .execute(&setup.pool)
    .await
    .unwrap();
    let last = setup.add_size(id, "The last").await;
    assert_eq!(last.status, StatusCode::CREATED);
    let more = setup.add_size(id, "One more").await;
    assert_eq!(more.status, StatusCode::CONFLICT, "{}", more.text());
    assert_eq!(count(&setup.pool, "sizes").await, 50);
    setup.finish().await;
}

#[tokio::test]
async fn sizes_are_added_and_removed() {
    let setup = Setup::new().await;
    let id = setup.create(setup.fake.platform("Home")).await;
    let small = id_of(&setup.add_size(id, "Small").await);
    assert_eq!(
        setup.add_size(id, "Small").await.status,
        StatusCode::CONFLICT
    );
    let nowhere = setup.add_size(Uuid::new_v4(), "Small").await;
    assert_eq!(nowhere.status, StatusCode::NOT_FOUND);
    let path = format!("/api/platforms/{id}/sizes");
    for (field, value) in [
        ("cores", 0),
        ("cores", 1000),
        ("memory_mib", 100),
        ("data_gib", 0),
        ("data_gib", 1 << 20),
        ("disk", 1),
    ] {
        let size = json!({ "name": "Bad", "cores": 1, "memory_mib": 2048, "data_gib": 1 });
        let bad = Some(with(size, field, json!(value)));
        let reply = setup.admin.send(Method::POST, &path, bad).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}: {value}");
    }
    let removed = setup.delete(format!("/api/sizes/{small}")).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    let again = setup.delete(format!("/api/sizes/{small}")).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    setup.add_size(id, "Small").await;
    assert_eq!(
        setup.delete(format!("/api/platforms/{id}")).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(count(&setup.pool, "sizes").await, 0);
    let expected = [
        "create_platform",
        "create_size",
        "delete_size",
        "create_size",
        "delete_platform",
    ];
    assert_eq!(setup.actions().await, expected);
    setup.finish().await;
}

#[tokio::test]
async fn a_platform_in_use_stays() {
    let setup = Setup::new().await;
    let fields = setup.fake.platform("Home");
    let id = setup.create(fields.clone()).await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let system = add_system(&setup.pool, ann, "box").await;
    let size = Size {
        id: Uuid::nil(),
        platform_id: id,
        name: "Small".into(),
        cores: 1,
        memory_mib: 2048,
        data_gib: 1,
        instance_type: None,
    };
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    let mut tx = setup.pool.begin().await.unwrap();
    machines::add(&mut tx, system, &platform, &size)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let reply = setup.delete(format!("/api/platforms/{id}")).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(
        reply.text().contains("still has 1 system"),
        "{}",
        reply.text()
    );
    for (field, value) in [
        ("url", "https://pve2.example.com"),
        ("node", "pve2"),
        ("pool", "other"),
        ("storage", "other"),
        ("bridge", "vmbr7"),
    ] {
        let reply = setup
            .put(id, with(fields.clone(), field, json!(value)))
            .await;
        assert_eq!(
            reply.status,
            StatusCode::CONFLICT,
            "{field}: {}",
            reply.text()
        );
    }
    let mut port = setup.fake.url.clone();
    port.set_port(Some(1)).unwrap();
    for (field, value) in [
        ("url", json!(port)),
        ("name", json!("New")),
        ("enabled", json!(false)),
    ] {
        let reply = setup.put(id, with(fields.clone(), field, value)).await;
        assert_eq!(
            reply.status,
            StatusCode::NO_CONTENT,
            "{field}: {}",
            reply.text()
        );
    }
    let platform = platforms::find(&setup.pool, id).await.unwrap();
    let platform = platform.on_proxmox().unwrap();
    assert_eq!((platform.node.as_str(), &*platform.pool), (NODE, POOL));

    sqlx::query("DELETE FROM machines")
        .execute(&setup.pool)
        .await
        .unwrap();
    let reply = setup.delete(format!("/api/platforms/{id}")).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    setup.finish().await;
}

#[tokio::test]
async fn the_key_check_counts_platforms() {
    let setup = Setup::new().await;
    setup.create(setup.fake.platform("Home")).await;
    assert_eq!(count(&setup.pool, "key_check").await, 0);

    let error = check_key(&setup.pool, &setup.state.sealer)
        .await
        .unwrap_err();

    assert!(format!("{error:#}").contains("no key check"), "{error:#}");
    assert_eq!(count(&setup.pool, "key_check").await, 0);
    sqlx::query("DELETE FROM platforms")
        .execute(&setup.pool)
        .await
        .unwrap();
    check_key(&setup.pool, &setup.state.sealer).await.unwrap();
    setup.finish().await;
}

#[tokio::test]
async fn an_installation_stays_the_same() {
    let setup = Setup::new().await;
    let id = platforms::installation(&setup.pool).await.unwrap();
    assert!(!id.is_nil());
    assert_eq!(platforms::installation(&setup.pool).await.unwrap(), id);
    let second = sqlx::query("INSERT INTO installation DEFAULT VALUES");
    assert!(second.execute(&setup.pool).await.is_err());
    setup.finish().await;
}
