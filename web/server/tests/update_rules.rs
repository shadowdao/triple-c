//! Who chooses when updates are installed, and what admins see and do.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::systems::SystemId;
use triple_c_web::updates::look;
use uuid::Uuid;

mod common;

use common::add_user;
use common::creation::Site;
use common::managed::done;
use common::snapshots::{entries, failed, run, to_the_end};
use common::updates::{known, page, site};
use common::{Client, Reply};

const OWN: &str = "/api/update-window";
const ALL: &str = "/api/admin/update-windows/everybody";
const LIST: &str = "/api/admin/updates";

fn weekend() -> Value {
    json!({ "days": [6, 7], "starts": "22:30", "minutes": 180, "zone": "Europe/Berlin" })
}

fn nightly() -> Value {
    json!({ "days": [1, 2, 3, 4, 5, 6, 7], "starts": "04:00", "minutes": 60, "zone": "UTC" })
}

async fn sets(client: &Client, path: &str, body: Value) -> Reply {
    client.send(Method::PUT, path, Some(body)).await
}

async fn enforces(site: &Site, enforced: bool) {
    let body = json!({ "window": nightly(), "enforced": enforced });
    let reply = sets(&site.admin, ALL, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

async fn shown(client: &Client) -> Value {
    let reply = client.get(OWN).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

/// What an admin sees of all, and of the one system that there is.
async fn list(site: &Site) -> (Value, Value) {
    let reply = site.admin.get(LIST).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let all = reply.json();
    let one = all["systems"][0].clone();
    (all, one)
}

async fn updates_any(site: &Site, system: SystemId, even_if_in_use: bool) -> Reply {
    let path = format!("/api/admin/systems/{}/update", system.0);
    let body = json!({ "even_if_in_use": even_if_in_use });
    site.admin.send(Method::POST, &path, Some(body)).await
}

fn usual() -> Value {
    json!({ "days": [1, 2, 3, 4, 5, 6, 7], "starts": "03:00", "minutes": 120, "zone": "UTC" })
}

/// An admin has switched it on.
async fn is_set(site: &Site) {
    let body = json!({ "window": usual(), "enforced": false });
    let reply = sets(&site.admin, ALL, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

/// Nothing restarts by itself because a new version runs.
#[tokio::test]
async fn no_window_is_in_force_before_an_admin_has_saved_one() {
    let (site, system) = site().await;
    run(&site, "DELETE FROM update_windows").await;
    look::once(site.state()).await.unwrap();
    let ann = site.setup.ann().await;
    let nothing = json!({ "window": null, "from": null, "next": null });
    assert_eq!(shown(&ann).await, nothing);
    let hers = page(&site, system).await;
    assert_eq!(
        (&hers["next_window"], &hers["window_from"], &hers["waiting"]),
        (&Value::Null, &Value::Null, &json!(1))
    );
    let (all, one) = list(&site).await;
    assert_eq!(
        (&all["window"], &all["enforced"], &one["next_window"]),
        (&Value::Null, &json!(false), &Value::Null)
    );
    // Nor does somebody else switch it on.
    let reply = sets(&ann, OWN, weekend()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("no admin has set"),
        "{}",
        reply.text()
    );
    assert_eq!(shown(&ann).await, nothing);

    is_set(&site).await;
    assert_eq!(shown(&ann).await["window"], usual());
    assert_eq!(page(&site, system).await["window_from"], "everybody");
    assert_eq!(
        sets(&ann, OWN, weekend()).await.status,
        StatusCode::NO_CONTENT
    );

    // And it can be switched off again. What Ann chose waits.
    let put_off = "UPDATE system_updates SET put_off_since = now(), last_turn_from = now(),
                       last_turn_until = now() + interval '1 hour'";
    run(&site, put_off).await;
    for _ in 0..2 {
        let reply = site.admin.send(Method::DELETE, ALL, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        assert_eq!(shown(&ann).await, nothing);
    }
    let now = known(&site, system).await;
    assert_eq!((now.put_off_since, now.last_turn_from), (None, None));
    let removed = ann.send(Method::DELETE, OWN, None).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert_eq!(
        sets(&ann, OWN, weekend()).await.status,
        StatusCode::CONFLICT
    );
    is_set(&site).await;
    assert_eq!(shown(&ann).await["from"], "everybody");
    let log = entries(&site, "set_update_window").await;
    let details: Vec<_> = log.iter().map(|(_, detail)| &detail["window"]).collect();
    // The second time nothing was switched off.
    let (usual, weekend) = (usual(), weekend());
    assert_eq!(
        details,
        [&usual, &weekend, &Value::Null, &Value::Null, &usual]
    );
    site.finish().await;
}

/// They were told of a turn that is another now.
#[tokio::test]
async fn whoever_was_told_of_a_last_turn_is_told_anew_if_an_admin_moves_it() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    let told = "UPDATE system_updates SET put_off_since = now() - interval '6 days',
                    last_turn_from = now(), last_turn_until = now() + interval '1 hour'";
    run(&site, told).await;
    is_set(&site).await;
    let now = known(&site, system).await;
    assert!(now.put_off_since.is_some());
    assert_eq!((now.last_turn_from, now.last_turn_until), (None, None));
    site.finish().await;
}

#[tokio::test]
async fn people_choose_their_own_window() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    is_set(&site).await;
    let before = shown(&ann).await;
    let usual = usual();
    assert_eq!(
        (&before["window"], &before["from"]),
        (&usual, &json!("everybody"))
    );
    assert!(before["next"].is_string());

    let reply = sets(&ann, OWN, weekend()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let own = shown(&ann).await;
    assert_eq!((&own["window"], &own["from"]), (&weekend(), &json!("own")));
    // It is nobody else's.
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    assert_eq!(shown(&bob).await["window"], usual);

    let removed = ann.send(Method::DELETE, OWN, None).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert_eq!(shown(&ann).await["window"], usual);
    // There is none any more, so nothing was done.
    ann.send(Method::DELETE, OWN, None).await;
    let log = entries(&site, "set_update_window").await;
    let details: Vec<_> = log.iter().map(|(_, detail)| &detail["window"]).collect();
    assert_eq!(details, [&usual, &weekend(), &Value::Null]);
    site.finish().await;
}

#[tokio::test]
async fn an_enforced_window_cannot_be_changed_and_wins() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    is_set(&site).await;
    sets(&ann, OWN, weekend()).await;
    enforces(&site, true).await;
    let now = shown(&ann).await;
    assert_eq!(
        (&now["window"], &now["from"]),
        (&nightly(), &json!("enforced"))
    );
    let reply = sets(&ann, OWN, weekend()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("an admin has set"),
        "{}",
        reply.text()
    );
    let reply = ann.send(Method::DELETE, OWN, None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    // What she chose before counts again.
    enforces(&site, false).await;
    let again = shown(&ann).await;
    assert_eq!(
        (&again["window"], &again["from"]),
        (&weekend(), &json!("own"))
    );
    site.finish().await;
}

#[tokio::test]
async fn a_window_that_makes_no_sense_is_refused() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    is_set(&site).await;
    for (name, value, why) in [
        ("days", json!([]), "days"),
        ("days", json!([0]), "days"),
        ("days", json!([8]), "days"),
        ("starts", json!("24:00"), "starts"),
        ("starts", json!("3"), "starts"),
        ("minutes", json!(59), "minutes"),
        ("minutes", json!(721), "minutes"),
        ("zone", json!("Europe/Nowhere"), "zone"),
        ("zone", json!("UTC+5"), "zone"),
        ("more", json!(1), ""),
    ] {
        let mut window = weekend();
        window[name] = value.clone();
        let reply = sets(&ann, OWN, window.clone()).await;
        let status = reply.status;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {value}");
        assert!(reply.text().contains(why), "{}", reply.text());
        let all = json!({ "window": window, "enforced": true });
        let reply = sets(&site.admin, ALL, all).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name}: {value}");
    }
    assert_eq!(shown(&ann).await["from"], "everybody");
    site.finish().await;
}

#[tokio::test]
async fn the_admins_list_names_no_package() {
    let (site, system) = site().await;
    // Nobody has asked it yet.
    let (all, one) = list(&site).await;
    assert_eq!(one["is_up_to_date"], Value::Null);
    let sums = json!({
        "all": 1, "up_to_date": 0, "waiting": 0, "held_up": 0, "needs_restart": 0,
        "needs_rebuild": 0, "not_known": 1,
    });
    assert_eq!(all["sums"], sums);

    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    {
        let mut tmux = site.setup.fake.tmux();
        let session = tmux.sessions.get_mut(&terminal.to_string()).unwrap();
        (session.name, session.front) = ("secret-project".into(), "other");
        // It says more than it is asked for.
        tmux.kit.facts["vm"]["names"] = json!(["secret-package"]);
        tmux.kit.facts["packages"] = json!(["secret-package"]);
        tmux.kit.facts["old_runs"] = true.into();
    }
    look::once(site.state()).await.unwrap();
    let refused = updates_any(&site, system, false).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    let (all, one) = list(&site).await;
    let text = all.to_string() + refused.text();
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(one["name"], "box");
    assert_eq!(one["facts"]["vm"]["release"], "26.04");
    assert_eq!((&one["waiting"], &one["security"]), (&json!(1), &json!(1)));
    assert_eq!(one["was_in_use"], true);
    let sums = json!({
        "all": 1, "up_to_date": 0, "waiting": 1, "held_up": 0, "needs_restart": 1, "needs_rebuild": 0,
        "not_known": 0,
    });
    assert_eq!(all["sums"], sums);
    site.finish().await;
}

#[tokio::test]
async fn image_and_template_are_compared_without_asking_anybody() {
    let (site, system) = site().await;
    let asked = site.proxmox.calls().len();
    let olds = |one: &Value| (one["is_image_old"].clone(), one["is_template_old"].clone());
    let (_, one) = list(&site).await;
    assert_eq!(olds(&one), (json!(false), json!(false)));
    run(
        &site,
        "UPDATE platforms SET image = 'registry.example.com/new:2'",
    )
    .await;
    let (all, one) = list(&site).await;
    assert_eq!(olds(&one), (json!(true), json!(false)));
    assert_eq!(all["sums"]["needs_rebuild"], 1);
    run(
        &site,
        "UPDATE machines SET template_vmid = template_vmid + 1",
    )
    .await;
    assert_eq!(olds(&list(&site).await.1), (json!(true), json!(true)));
    // Of an older one nobody knows it.
    run(&site, "UPDATE machines SET template_vmid = NULL").await;
    assert_eq!(olds(&list(&site).await.1), (json!(true), Value::Null));
    assert_eq!(site.proxmox.calls().len(), asked);
    assert_eq!(site.setup.fake.tmux().kit.asked.len(), 0);

    // A rebuild brings both.
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}/rebuild", system.0);
    let reply = ann.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(olds(&list(&site).await.1), (json!(false), json!(false)));
    site.finish().await;
}

#[tokio::test]
async fn an_admin_does_not_interrupt_by_accident() {
    let (site, system) = site().await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    let front = |front: &'static str| {
        let mut tmux = site.setup.fake.tmux();
        let session = tmux.sessions.get_mut(&terminal.to_string());
        session.unwrap().front = front;
    };
    front("other");
    let refused = updates_any(&site, system, false).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert!(
        refused.text().contains("somebody works"),
        "{}",
        refused.text()
    );
    assert!(entries(&site, "update_system").await.is_empty());

    // Somebody begins right after that. The job finds it, and that is no putting-off.
    front("shell");
    let reply = updates_any(&site, system, false).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    front("other");
    let why = failed(to_the_end(&site, system).await);
    assert!(why.contains("Nothing was changed"), "{why}");
    assert_eq!(known(&site, system).await.put_off_since, None);
    assert_eq!(site.setup.fake.tmux().sessions.len(), 1);

    let reply = updates_any(&site, system, true).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(site.setup.fake.tmux().sessions.len(), 0);
    // Whoever worked has nothing to do with it any more.
    assert_eq!(list(&site).await.1["was_in_use"], false);
    let log = entries(&site, "update_system").await;
    let details: Vec<_> = log.iter().map(|(_, detail)| detail).collect();
    assert_eq!(
        details,
        [
            &json!({ "even_if_in_use": false }),
            &json!({ "even_if_in_use": true })
        ]
    );
    site.finish().await;
}

#[tokio::test]
async fn an_admin_lets_them_go_on() {
    let (site, system) = site().await;
    look::once(site.state()).await.unwrap();
    let stop = "UPDATE platforms SET updates_stopped_at = now()";
    run(&site, "UPDATE system_updates SET lost_at = now()").await;
    run(&site, stop).await;
    assert!(list(&site).await.0["platforms"][0]["stopped_at"].is_string());
    assert_eq!(
        page(&site, system).await["windows_stopped_for"],
        "everybody"
    );
    let path = |id: Uuid| format!("/api/admin/platforms/{id}/updates-go-on");
    let reply = site
        .admin
        .send(Method::POST, &path(site.platform), None)
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(
        list(&site).await.0["platforms"][0]["stopped_at"],
        Value::Null
    );
    let lost: i64 = sqlx::query_scalar("SELECT count(lost_at) FROM system_updates")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(lost, 0);
    assert_eq!(entries(&site, "let_updates_go_on").await.len(), 1);
    let nowhere = path(Uuid::new_v4());
    let nowhere = site.admin.send(Method::POST, &nowhere, None);
    assert_eq!(nowhere.await.status, StatusCode::NOT_FOUND);
    site.finish().await;
}

#[tokio::test]
async fn a_window_that_is_too_short_is_told() {
    let (site, _) = site().await;
    look::once(site.state()).await.unwrap();
    let no_turn = async || list(&site).await.0["platforms"][0]["no_turn"].clone();
    assert_eq!(no_turn().await, 0);
    run(
        &site,
        "UPDATE system_updates SET no_turn_at = now() - interval '1 day'",
    )
    .await;
    assert_eq!(no_turn().await, 1);
    run(
        &site,
        "UPDATE system_updates SET no_turn_at = now() - interval '3 days'",
    )
    .await;
    assert_eq!(no_turn().await, 0);
    site.finish().await;
}
