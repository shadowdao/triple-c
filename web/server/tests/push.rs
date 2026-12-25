//! Notifications: from an agent to the push service of a browser, which is one
//! inside the test here. Who is told, of what, and when nobody is any more.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, Method, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use triple_c_web::auth::session;
use triple_c_web::push::{self, hosts, PushTiming};
use triple_c_web::reports::{self, ReportTiming};
use triple_c_web::settings::Values;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::machine::soon;
use common::push::{status, Device, PushService};
use common::push::{ADDED, APPLE, GOOGLE, MICROSOFT, MOZILLA};
use common::terminals::{Fake, Setup};
use common::{add_user, Client};

const SECRET: &str = "marker-77ab";

fn waiting() -> Value {
    json!({ "status": "waiting", "waitingFor": SECRET })
}

fn done() -> Value {
    json!({ "status": "idle", "hook": { "event": "Stop", "message": SECRET, "ago": 0 } })
}

fn busy() -> Value {
    json!({ "status": "busy" })
}

struct Site {
    setup: Setup,
    service: PushService,
    runs: Vec<JoinHandle<()>>,
}

fn quick() -> PushTiming {
    PushTiming {
        tick: Duration::from_millis(20),
        again: [Duration::from_millis(100); 2],
        // Some tests hold one for as long as something else takes.
        limit: Duration::from_secs(120),
    }
}

async fn site() -> Site {
    site_with(|_| true, quick()).await
}

async fn site_with(may: fn(std::net::IpAddr) -> bool, timing: PushTiming) -> Site {
    let service = PushService::start().await;
    let push = service.push(may, timing);
    let mut setup = Setup::empty(|state| {
        state.push = push;
        state.report_timing = ReportTiming {
            often: Duration::from_millis(50),
            seldom: Duration::from_millis(50),
            longest: Duration::from_millis(100),
            tick: Duration::from_millis(20),
            hold: Duration::from_millis(50),
            rest: Duration::from_millis(50),
            ..ReportTiming::default()
        };
    })
    .await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    let (state, stopping) = (&setup.state, &setup.state.stopping);
    let runs = vec![
        tokio::spawn(reports::run(state.clone(), stopping.clone())),
        tokio::spawn(push::run(state.clone(), stopping.clone())),
    ];
    Site {
        setup,
        service,
        runs,
    }
}

impl Site {
    async fn finish(self) {
        self.setup.state.stopping.cancel();
        self.service.hold(&[]);
        for run in self.runs {
            soon(run).await.unwrap();
        }
        self.setup.finish().await;
    }

    async fn devices(&self, client: &Client) -> Vec<Value> {
        let told = client.get("/api/me/devices").await;
        assert_eq!(told.status, StatusCode::OK, "{}", told.text());
        told.json()["devices"].as_array().unwrap().clone()
    }

    /// A user with a system and an agent of their own.
    async fn other(&self, name: &str) -> (Client, Fake, common::machine::Machine) {
        let user = add_user(&self.setup.pool, name, false, &[]).await;
        let fake = Fake::default();
        let (_, machine) = self.setup.system(user, name, &fake).await;
        (self.setup.client(user).await, fake, machine)
    }
}

/// Adds an agent that soon waits for its owner.
async fn wait(fake: &Fake, terminal: Uuid, name: &str) {
    fake.add_agent(terminal, name, busy());
    looked(fake).await;
    fake.says(terminal, waiting());
}

/// Opens one through the service, which then knows its name, and it soon waits.
async fn open(site: &Site, client: &Client, name: &str) -> Uuid {
    let body = json!({ "kind": "claude", "name": name });
    let path = site.setup.path();
    let made = client.send(Method::POST, &path, Some(body)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let terminal = serde_json::from_value(made.json()["id"].clone()).unwrap();
    let fake = &site.setup.fake;
    fake.says(terminal, busy());
    looked(fake).await;
    fake.says(terminal, waiting());
    terminal
}

async fn looked(fake: &Fake) {
    let before = fake.tmux().looks.0;
    common::machine::until(|| fake.tmux().looks.0 >= before + 3).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_needed_is_told_on_each_device_and_nobody_else() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let key = ann.get("/api/me/devices").await.json()["key"].clone();
    let (bob, ..) = site.other("bob").await;
    let bobs = Device::new(&format!("{GOOGLE}/bob"));
    bobs.add(&bob, true, true).await;
    let all: Vec<Device> = [GOOGLE, MOZILLA, APPLE, MICROSOFT, ADDED]
        .map(|url| Device::new(&format!("{url}/ann?token=x")))
        .into();
    for device in &all {
        device.add(&ann, true, false).await;
    }
    let ended = Device::new(&format!("{GOOGLE}/ended"));
    ended.add(&ann, false, true).await;

    let fake = &site.setup.fake;
    let terminal = open(&site, &ann, "review").await;
    let mut topics = Vec::new();
    for device in &all {
        let (said, headers) = site.service.sent(device, 0).await;
        assert_eq!(
            said,
            json!({ "title": "An agent needs you", "body": "\"review\" on box", "tag": terminal,
                    "open": { "system": site.setup.system.0, "terminal": terminal } })
        );
        let of = |name: &str| headers[name].to_str().unwrap().to_owned();
        assert_eq!(of("content-encoding"), "aes128gcm");
        assert_eq!((of("ttl"), of("urgency")), ("600".into(), "high".into()));
        // As long as may be, and nothing that says what it is about.
        assert_eq!(of("topic").len(), 32);
        topics.push(of("topic"));
        let origin = url::Url::parse(&device.url).unwrap().origin();
        let proof = of("authorization");
        let (token, public) = proof
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        assert_eq!(public, key);
        let claims = token.split('.').nth(1).unwrap();
        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
        assert_eq!(claims["aud"], origin.ascii_serialization());
        assert!(!headers.contains_key(header::REFERER) && !headers.contains_key(header::COOKIE));
    }
    topics.dedup();
    assert_eq!(topics.len(), all.len());

    fake.says(terminal, done());
    let (said, headers) = site.service.sent(&ended, 0).await;
    assert_eq!(said["title"], "An agent is done");
    assert_eq!(headers["urgency"], "normal");
    looked(fake).await;
    // Each thing once, and nothing that a device did not ask for.
    assert_eq!(site.service.all(), all.len() + 1);
    assert_eq!(site.service.count(&bobs), 0);
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn names_are_left_out_if_an_admin_wants_that() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let device = Device::new(&format!("{GOOGLE}/ann"));
    device.add(&ann, true, true).await;
    let root = add_user(&site.setup.pool, "root", true, &[]).await;
    let mut settings = json!(Values::default());
    settings["notification_names"] = json!({ "value": false, "mode": "enforced" });
    let body = json!({ "settings": settings, "max_permission_mode": null });
    let root = site.setup.client(root).await;
    let set = root.send(Method::PUT, "/api/settings", Some(body)).await;
    assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.text());
    let fake = &site.setup.fake;
    looked(fake).await;
    open(&site, &ann, "review").await;
    let (said, _) = site.service.sent(&device, 0).await;
    assert_eq!(said["title"], "An agent needs you");
    assert_eq!(said["body"], "");
    assert!(!said.to_string().contains("box"));
    site.finish().await;
}

/// As after a restart: then only the system says what it is called.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_the_agent_can_write_is_not_said() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let device = Device::new(&format!("{GOOGLE}/ann"));
    device.add(&ann, true, true).await;
    wait(&site.setup.fake, Uuid::new_v4(), SECRET).await;
    let (said, _) = site.service.sent(&device, 0).await;
    assert_eq!(said["body"], "A terminal on box");
    assert!(!said.to_string().contains(SECRET));
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_has_before_them_is_not_told() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let device = Device::new(&format!("{GOOGLE}/ann"));
    device.add(&ann, true, true).await;
    let (seen, other) = (Uuid::new_v4(), Uuid::new_v4());
    let ask = async || {
        let front = format!("{}/{seen}", site.setup.system.0);
        let request = ann.request(Method::GET, "/api/agents");
        let request = request.header("x-in-front", front);
        let request = request.body(axum::body::Body::empty()).unwrap();
        common::send(&site.setup.router, request).await
    };
    ask().await;
    let fake = &site.setup.fake;
    wait(fake, seen, "seen").await;
    looked(fake).await;
    ask().await;
    wait(fake, other, "other").await;
    let (said, _) = site.service.sent(&device, 0).await;
    assert_eq!(said["tag"], json!(other));
    site.finish().await;
}

/// Something waits in the queue for a slow host, and then it must not be sent any
/// more.
async fn nothing_after(change: impl AsyncFn(&Site, &Client, Uuid, Uuid)) {
    let site = site().await;
    let (bob, bobs_fake, _bobs_machine) = site.other("bob").await;
    let bobs = Device::new(&format!("{ADDED}/bob"));
    bobs.add(&bob, true, true).await;
    site.service.hold(&[ADDED]);
    wait(&bobs_fake, Uuid::new_v4(), "bobs").await;
    // It has the only place there is for this host.
    site.service.sent(&bobs, 0).await;

    let ann = site.setup.ann().await;
    let slow = Device::new(&format!("{ADDED}/ann"));
    let id = slow.add(&ann, true, true).await;
    // Of the same person, with another session: what comes to it is in the queue
    // for the other too.
    let quick = Device::new(&format!("{GOOGLE}/ann"));
    quick.add(&site.setup.ann().await, true, true).await;
    let terminal = Uuid::new_v4();
    wait(&site.setup.fake, terminal, "anns").await;
    site.service.sent(&quick, 0).await;

    change(&site, &ann, id, terminal).await;
    site.service.hold(&[]);
    // What comes later for this host has been after hers.
    wait(&bobs_fake, Uuid::new_v4(), "more").await;
    site.service.sent(&bobs, 1).await;
    looked(&bobs_fake).await;
    assert_eq!(site.service.count(&slow), 0);
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_waits_is_sent_if_nothing_changes() {
    // Without this the tests below could not fail.
    let site = site().await;
    let ann = site.setup.ann().await;
    let first = Device::new(&format!("{ADDED}/first"));
    let second = Device::new(&format!("{ADDED}/second"));
    first.add(&ann, true, true).await;
    second.add(&ann, true, true).await;
    site.service.hold(&[ADDED]);
    wait(&site.setup.fake, Uuid::new_v4(), "review").await;
    common::machine::until(|| site.service.all() == 1).await;
    looked(&site.setup.fake).await;
    assert_eq!(site.service.all(), 1);
    site.service.hold(&[]);
    site.service.sent(&first, 0).await;
    site.service.sent(&second, 0).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_for_somebody_who_signed_out() {
    nothing_after(async |site, ann, _, _| {
        let out = ann.send(Method::POST, "/api/sign-out", None).await;
        assert!(out.status.is_success(), "{}", out.status);
        // Only that browser is told no more.
        let ann = site.setup.ann().await;
        assert_eq!(site.devices(&ann).await.len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_for_somebody_whom_an_admin_signed_out_or_blocked() {
    nothing_after(async |site, _, _, _| {
        let root = add_user(&site.setup.pool, "root", true, &[]).await;
        let root = site.setup.client(root).await;
        let path = format!("/api/users/{}/end-sessions", site.setup.ann);
        let ended = root.send(Method::POST, &path, None).await;
        assert_eq!(ended.status, StatusCode::OK, "{}", ended.text());
        assert!(site.devices(&site.setup.ann().await).await.is_empty());
    })
    .await;
    nothing_after(async |site, _, _, _| {
        let root = add_user(&site.setup.pool, "root", true, &[]).await;
        let root = site.setup.client(root).await;
        let path = format!("/api/users/{}/blocked", site.setup.ann);
        let body = json!({ "blocked": true });
        let done = root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(done.status, StatusCode::NO_CONTENT);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM devices WHERE user_id = $1")
            .bind(site.setup.ann)
            .fetch_one(&site.setup.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    })
    .await;
    // Also if only the database says so.
    nothing_after(async |site, _, _, _| {
        run(site, "UPDATE users SET blocked = true WHERE id = $1").await
    })
    .await;
}

async fn run(site: &Site, query: &'static str) {
    let done = sqlx::query(query)
        .bind(site.setup.ann)
        .execute(&site.setup.pool)
        .await
        .unwrap();
    assert!(done.rows_affected() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_for_somebody_who_is_gone_or_has_not_been_there_for_long() {
    nothing_after(async |site, _, _, _| {
        run(site, "DELETE FROM systems WHERE owner_id = $1").await;
        run(site, "DELETE FROM users WHERE id = $1").await;
    })
    .await;
    nothing_after(async |site, _, _, _| {
        let old =
            "UPDATE devices SET visited_at = visited_at - interval '61 days' WHERE user_id = $1";
        run(site, old).await;
        assert!(site.devices(&site.setup.ann().await).await.is_empty());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_of_a_system_that_is_somebody_elses_now() {
    nothing_after(async |site, _, _, _| {
        let new = add_user(&site.setup.pool, "carl", false, &[]).await;
        sqlx::query("UPDATE systems SET owner_id = $2 WHERE owner_id = $1")
            .bind(site.setup.ann)
            .bind(new)
            .execute(&site.setup.pool)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_of_an_agent_that_is_gone_or_goes_on() {
    nothing_after(async |site, _, _, terminal| {
        let path = format!("{}/{terminal}", site.setup.path());
        let ann = site.setup.ann().await;
        let ended = ann.send(Method::DELETE, &path, None).await;
        assert_eq!(ended.status, StatusCode::NO_CONTENT);
    })
    .await;
    nothing_after(async |site, _, _, terminal| {
        site.setup.fake.says(terminal, busy());
        looked(&site.setup.fake).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_for_a_device_that_is_removed_or_does_not_want_it_any_more() {
    nothing_after(async |_, ann, id, _| {
        let path = format!("/api/me/devices/{id}");
        let gone = ann.send(Method::DELETE, &path, None).await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT);
    })
    .await;
    nothing_after(async |_, ann, id, _| {
        let path = format!("/api/me/devices/{id}");
        let body = json!({ "needs_you": false, "ended": true });
        let set = ann.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(set.status, StatusCode::NO_CONTENT);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_service_that_hangs_holds_up_nobody_else() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let mut all = Vec::new();
    // More than there are places.
    for n in 0..4 {
        let device = Device::new(&format!("{MOZILLA}/{n}"));
        device.add(&ann, true, true).await;
        all.push(device);
    }
    site.service.hold(&[MOZILLA]);
    wait(&site.setup.fake, Uuid::new_v4(), "one").await;
    common::machine::until(|| site.service.all() == 2).await;
    let quick = Device::new(&format!("{APPLE}/ann"));
    quick.add(&ann, true, true).await;
    wait(&site.setup.fake, Uuid::new_v4(), "two").await;
    site.service.sent(&quick, 0).await;
    looked(&site.setup.fake).await;
    assert_eq!(ann.get("/api/agents").await.status, StatusCode::OK);
    // Of the hanging host no more were asked than there are places.
    assert_eq!(site.service.all(), 3);
    site.service.hold(&[]);
    for device in &all {
        site.service.sent(device, 0).await;
    }
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_is_tried_again_twice_and_a_browser_that_is_gone_is_forgotten() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let make = async |name: &str| {
        let device = Device::new(&format!("{GOOGLE}/{name}"));
        device.add(&ann, true, false).await;
        device
    };
    let refused = make("refused").await;
    site.service
        .answers(&refused, vec![status(StatusCode::FORBIDDEN)]);
    let gone = make("gone").await;
    site.service.answers(&gone, vec![status(StatusCode::GONE)]);
    let unknown = make("unknown").await;
    site.service
        .answers(&unknown, vec![status(StatusCode::NOT_FOUND)]);
    let later = make("later").await;
    site.service.answers(
        &later,
        vec![
            status(StatusCode::TOO_MANY_REQUESTS),
            status(StatusCode::BAD_GATEWAY),
        ],
    );
    let never = make("never").await;
    let all = (0..9).map(|_| status(StatusCode::SERVICE_UNAVAILABLE));
    site.service.answers(&never, all.collect());
    // It says how long to wait only as it is asked for the last time.
    let paused = make("paused").await;
    let mut pause = status(StatusCode::TOO_MANY_REQUESTS);
    let hour = header::HeaderValue::from_static("3600");
    pause.headers_mut().insert(header::RETRY_AFTER, hour);
    let failed = || status(StatusCode::BAD_GATEWAY);
    site.service
        .answers(&paused, vec![failed(), failed(), pause]);
    let terminal = Uuid::new_v4();
    wait(&site.setup.fake, terminal, "one").await;
    let (first, _) = site.service.sent(&later, 0).await;
    let (third, _) = site.service.sent(&later, 2).await;
    assert_eq!(first, third);
    site.service.sent(&never, 2).await;
    site.service.sent(&paused, 2).await;
    let left = async || site.devices(&ann).await.len();
    for _ in 0..1500 {
        if left().await == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(left().await, 4);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let count = |device| site.service.count(device);
    assert_eq!(
        [&refused, &gone, &unknown, &later, &never, &paused].map(count),
        [1, 1, 1, 3, 3, 3]
    );
    // There was nothing left to send it, and it is not asked for the next one either.
    wait(&site.setup.fake, Uuid::new_v4(), "two").await;
    site.service.sent(&later, 3).await;
    looked(&site.setup.fake).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(site.service.count(&paused), 3);
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_says_how_it_went_and_never_where_to() {
    let site = site().await;
    let ann = site.setup.ann().await;
    let device = Device::new(&format!("{GOOGLE}/{SECRET}"));
    let id = device.add(&ann, true, true).await;
    let path = format!("/api/me/devices/{id}/test");
    let test = async || ann.send(Method::POST, &path, None).await;
    assert_eq!(test().await.status, StatusCode::NO_CONTENT);
    let (said, _) = site.service.sent(&device, 0).await;
    assert_eq!(said["tag"], "test");
    // Nobody else can have something sent there.
    let bob = add_user(&site.setup.pool, "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    let reply = bob.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(site.service.count(&device), 1);
    // It is not followed to anywhere, and what it says is not read.
    let elsewhere = Device::new(&format!("{MOZILLA}/elsewhere"));
    let redirect = axum::http::Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, &elsewhere.url)
        .body(SECRET.into())
        .unwrap();
    let answers = vec![redirect, status(StatusCode::GONE)];
    site.service.answers(&device, answers);
    let redirected = test().await;
    assert_eq!(redirected.status, StatusCode::CONFLICT);
    assert!(redirected.text().contains("307"), "{}", redirected.text());
    assert_eq!(site.service.count(&elsewhere), 0);
    let gone = test().await;
    assert_eq!(gone.status, StatusCode::CONFLICT);
    assert!(gone.text().contains("removed"), "{}", gone.text());
    for reply in [&redirected, &gone] {
        assert!(!reply.text().contains(SECRET), "{}", reply.text());
    }
    assert_eq!(test().await.status, StatusCode::NOT_FOUND);
    assert!(site.devices(&ann).await.is_empty());
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_leads_into_a_private_network_is_not_sent_to() {
    // The names are right, and all resolve to this machine.
    let site = site_with(hosts::is_public, quick()).await;
    let ann = site.setup.ann().await;
    for url in [GOOGLE, ADDED] {
        let device = Device::new(&format!("{url}/ann"));
        let id = device.add(&ann, true, true).await;
        let path = format!("/api/me/devices/{id}/test");
        let reply = ann.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(
            reply.text().contains("could not be reached"),
            "{}",
            reply.text()
        );
    }
    wait(&site.setup.fake, Uuid::new_v4(), "one").await;
    looked(&site.setup.fake).await;
    assert_eq!(site.service.all(), 0);
    site.finish().await;
}

#[tokio::test]
async fn only_browsers_of_known_push_services_can_be_added() {
    let setup = Setup::empty(|_| {}).await;
    let ann = setup.ann().await;
    let good = Device::new(&format!("{GOOGLE}/x"));
    let add = async |subscription: Value| {
        let body = json!({ "subscription": subscription, "needs_you": true, "ended": true });
        ann.send(Method::POST, "/api/me/devices", Some(body)).await
    };
    for endpoint in [
        format!("https://{SECRET}.example.org/x"),
        format!("https://127.0.0.1/{SECRET}"),
        format!("http://fcm.googleapis.com/{SECRET}"),
        format!("https://fcm.googleapis.com:8443/{SECRET}"),
        format!("https://fcm.googleapis.com@example.net/{SECRET}"),
        // An admin of this one did not add it.
        format!("{ADDED}/{SECRET}"),
    ] {
        let mut subscription = good.subscription();
        subscription["endpoint"] = json!(endpoint);
        let reply = add(subscription).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{endpoint}");
        assert!(!reply.text().contains(SECRET), "{}", reply.text());
    }
    for (part, value) in [
        ("p256dh", SECRET.into()),
        ("auth", SECRET.into()),
        (
            "p256dh",
            good.subscription()["p256dh"].as_str().unwrap().to_owned() + "==",
        ),
        ("auth", "=".repeat(60_000)),
        // No point of the curve.
        ("p256dh", URL_SAFE_NO_PAD.encode([4; 65])),
    ] {
        let mut subscription = good.subscription();
        subscription[part] = json!(value);
        let reply = add(subscription).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{part}");
        assert!(!reply.text().contains(SECRET), "{}", reply.text());
    }
    setup.finish().await;
}

#[tokio::test]
async fn a_browser_is_one_persons_and_ends_with_its_last_session() {
    let setup = Setup::empty(|_| {}).await;
    let mut ann = setup.ann().await;
    let device = Device::new(&format!("{GOOGLE}/shared"));
    let id = device.add(&ann, true, false).await;
    let list = async |client: &Client| -> Value {
        client.get("/api/me/devices").await.json()["devices"].clone()
    };
    let visit = async |client: &Client, url: &str| {
        let body = json!({ "endpoint": url });
        let path = "/api/me/devices/visit";
        client.send(Method::POST, path, Some(body)).await.status
    };
    // Added again it is the same one, and can want something else.
    assert_eq!(device.add(&ann, true, true).await, id);
    let listed = list(&ann).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["ended"], true);
    assert_eq!(listed[0]["name"], "A browser");
    // Nothing of its address or keys.
    assert_eq!(listed[0].as_object().unwrap().len(), 6);

    // Her session is over by itself, and she signs in again.
    let old = std::mem::replace(&mut ann, setup.ann().await);
    sqlx::query("DELETE FROM sessions WHERE token_hash = sha256($1)")
        .bind(old.token.unwrap().into_bytes())
        .execute(&setup.pool)
        .await
        .unwrap();
    assert_eq!(list(&ann).await.as_array().unwrap().len(), 1);
    assert_eq!(visit(&ann, &device.url).await, StatusCode::OK);
    let unknown = format!("{GOOGLE}/other");
    assert_eq!(visit(&ann, &unknown).await, StatusCode::NOT_FOUND);
    ann.send(Method::POST, "/api/sign-out", None).await;
    let ann = setup.ann().await;
    assert_eq!(list(&ann).await, json!([]));

    // Nor is it told any more after signing out with a session that is over, however
    // that came to be. Nobody without its cookie can end anything.
    for query in [
        "DELETE FROM sessions WHERE token_hash = sha256($1)",
        "UPDATE sessions SET last_seen_at = last_seen_at - interval '13 hours'
         WHERE token_hash = sha256($1)",
    ] {
        let old = setup.ann().await;
        device.add(&old, true, true).await;
        let token = old.token.clone().unwrap().into_bytes();
        let done = sqlx::query(query).bind(token).execute(&setup.pool).await;
        assert_eq!(done.unwrap().rows_affected(), 1);
        assert_eq!(old.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
        let mut stranger = Client::anonymous(&setup.router);
        for token in [None, Some(SECRET.to_owned()), setup.ann().await.token] {
            stranger.token = token;
            let out = stranger.send(Method::POST, "/api/sign-out", None).await;
            assert_eq!(out.status, StatusCode::NO_CONTENT);
        }
        assert_eq!(list(&ann).await.as_array().unwrap().len(), 1);
        let out = old.send(Method::POST, "/api/sign-out", None).await;
        assert_eq!(out.status, StatusCode::NO_CONTENT);
        assert_eq!(list(&ann).await, json!([]));
    }

    // What cannot be a cookie of this service is not even looked for, and nothing is
    // begun for one that nobody has. The answer tells no difference.
    let old = setup.ann().await;
    device.add(&old, true, true).await;
    let mut answers = Vec::new();
    let mut stranger = Client::anonymous(&setup.router);
    let random = "A".repeat(43);
    for token in ["x", "", &random[1..], &random, &old.token.clone().unwrap()] {
        stranger.token = Some(token.to_owned());
        let out = stranger.send(Method::POST, "/api/sign-out", None).await;
        answers.push((
            out.status,
            format!("{:?}", out.headers),
            out.text().to_owned(),
        ));
    }
    // Nothing is deleted for them: that would wait here.
    let mut held = setup.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE sessions, devices IN SHARE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    for token in ["x", &random] {
        stranger.token = Some(token.to_owned());
        let out = stranger.send(Method::POST, "/api/sign-out", None);
        let out = tokio::time::timeout(Duration::from_secs(10), out).await;
        assert_eq!(out.unwrap().status, StatusCode::NO_CONTENT);
    }
    held.rollback().await.unwrap();
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0].0, StatusCode::NO_CONTENT);
    assert_eq!(list(&ann).await, json!([]));

    // It is the same one however its address is written.
    let id = device.add(&ann, true, true).await;
    let mut other = Device::new("");
    for url in [
        device.url.replace("https", "HTTPS"),
        device.url.replacen("fcm", "FCM", 1),
        device.url.replace(".com", ".com:443"),
    ] {
        assert_eq!(visit(&ann, &url).await, StatusCode::OK, "{url}");
        other.url = url;
        assert_eq!(other.add(&ann, true, true).await, id);
    }

    // Somebody else signs in with the same browser.
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let bob = setup.client(bob).await;
    device.add(&ann, true, true).await;
    assert_eq!(visit(&bob, &device.url).await, StatusCode::NOT_FOUND);
    assert_eq!(list(&ann).await, json!([]));
    device.add(&ann, true, true).await;
    device.add(&bob, true, true).await;
    assert_eq!(list(&ann).await, json!([]));
    assert_eq!(list(&bob).await.as_array().unwrap().len(), 1);

    // The log says of her that she lost it, twice, and not to whom.
    let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
    let lost: Vec<_> = rows
        .unwrap()
        .into_iter()
        .filter(|row| row.action == "lose_device")
        .collect();
    assert_eq!(lost.len(), 2);
    for row in lost {
        assert_eq!(row.actor_id, Some(setup.ann));
        assert_eq!(row.address, None);
        assert_eq!(row.target_label.as_deref(), Some("a device"));
        let text = serde_json::to_string(&row).unwrap();
        assert!(!text.contains("bob") && !text.contains("shared"), "{text}");
        assert!(row.target_id.is_some());
    }
    setup.finish().await;
}

#[tokio::test]
async fn a_user_has_ten_devices_at_most_and_the_log_says_no_name() {
    let setup = Setup::empty(|_| {}).await;
    let ann = setup.ann().await;
    for n in 0..10 {
        let device = Device::new(&format!("{GOOGLE}/{SECRET}-{n}"));
        device.add(&ann, true, true).await;
    }
    let more = Device::new(&format!("{GOOGLE}/more"));
    let body = json!({ "subscription": more.subscription(), "needs_you": true, "ended": true });
    let reply = ann.send(Method::POST, "/api/me/devices", Some(body)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    // Those that nobody uses any more make room.
    sqlx::query("UPDATE devices SET visited_at = visited_at - interval '61 days'")
        .execute(&setup.pool)
        .await
        .unwrap();
    more.add(&ann, true, true).await;
    assert_eq!(count(&setup).await, 1);
    let now = chrono::Utc::now();
    assert_eq!(push::devices::prune(&setup.pool, now).await.unwrap(), 0);
    let later = now + chrono::TimeDelta::days(61);
    assert_eq!(push::devices::prune(&setup.pool, later).await.unwrap(), 1);

    let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
    let rows: Vec<_> = rows
        .unwrap()
        .into_iter()
        .map(|row| {
            assert_eq!(row.target_label.as_deref(), Some("a device"));
            row.action
        })
        .collect();
    assert_eq!(rows, ["add_device"; 11]);
    setup.finish().await;
}

async fn count(setup: &Setup) -> i64 {
    let count = sqlx::query_scalar("SELECT count(*) FROM devices");
    count.fetch_one(&setup.pool).await.unwrap()
}

/// Whoever adds one at the moment when they are signed out does not keep it.
#[tokio::test]
async fn a_device_that_is_added_as_its_session_ends_ends_too() {
    let setup = Setup::empty(|_| {}).await;
    for _ in 0..10 {
        let ann = setup.ann().await;
        let device = Device::new(&format!("{GOOGLE}/race"));
        let body = json!({
            "subscription": device.subscription(), "needs_you": true, "ended": true,
        });
        let (added, ended) = tokio::join!(
            ann.send(Method::POST, "/api/me/devices", Some(body)),
            async {
                let mut tx = setup.pool.begin().await.unwrap();
                let ended = session::end_all(&mut tx, setup.ann).await.unwrap();
                tx.commit().await.unwrap();
                ended
            },
        );
        assert_eq!(ended, 1);
        assert!(!added.status.is_server_error(), "{}", added.status);
        assert_eq!(count(&setup).await, 0, "{}", added.status);
    }
    setup.finish().await;
}

#[tokio::test]
async fn the_key_stays_the_same_and_is_sealed() {
    let setup = Setup::empty(|_| {}).await;
    let state = &setup.state;
    let first = state.push.sender(&setup.pool, &state.sealer).await.unwrap();
    let again = common::push::to_nobody();
    let second = again.sender(&setup.pool, &state.sealer).await.unwrap();
    assert_eq!(first.public, second.public);
    let ann = setup.ann().await;
    let told = ann.get("/api/me/devices").await.json();
    assert_eq!(told["key"], json!(first.public));
    let device = Device::new(&format!("{GOOGLE}/{SECRET}"));
    let id = device.add(&ann, true, true).await;
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM devices WHERE id = $1")
        .bind(id)
        .fetch_one(&setup.pool)
        .await
        .unwrap();
    let has = |part: &[u8]| sealed.windows(part.len()).any(|bytes| bytes == part);
    assert!(!has(SECRET.as_bytes()) && !has(b"googleapis"));
    let _: (Arc<push::Push>, SystemId) = (again.clone(), setup.system);
    setup.finish().await;
}
