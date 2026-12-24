//! What each user may have, and what fits on a platform in all.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use triple_c_web::error::ApiError;
use triple_c_web::machines::{self, Needs};
use triple_c_web::routes::router;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::enrol::add_system;
use common::sign_in::count;
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

/// What the migration makes the default.
fn usual() -> Value {
    json!({ "max_systems": 3, "max_cores": 8, "max_memory_mib": 16384, "max_data_gib": 200,
            "sizes": null })
}

fn with(mut fields: Value, field: &str, value: impl Into<Value>) -> Value {
    fields[field] = value.into();
    fields
}

async fn root(site: &Site) -> Client {
    let root = sqlx::query_scalar("SELECT id FROM users WHERE subject = 'root'")
        .fetch_one(site.pool())
        .await
        .unwrap();
    site.setup.client(root).await
}

fn of(user: Uuid) -> String {
    format!("/api/users/{user}/limits")
}

async fn put(admin: &Client, path: &str, limits: Value) {
    let reply = admin.send(Method::PUT, path, Some(limits)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

/// A site where the usual limits are the default, unlike in other tests.
async fn site() -> (Site, Client) {
    let site = Site::new().await;
    let admin = root(&site).await;
    put(&admin, "/api/limits", usual()).await;
    (site, admin)
}

async fn mine(client: &Client) -> Value {
    let reply = client.get("/api/me/limits").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

async fn ask(client: &Client, name: &str, size: Uuid) -> Reply {
    let new = json!({ "name": name, "size_id": size });
    client.send(Method::POST, "/api/systems", Some(new)).await
}

fn assert_refused(reply: &Reply, about: &str) {
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(reply.text().contains(about), "{about}: {}", reply.text());
}

async fn set(site: &Site, system: SystemId, what: &str) {
    let update = format!("UPDATE machines SET {what} WHERE system_id = $1");
    sqlx::query(sqlx::AssertSqlSafe(update))
        .bind(system)
        .execute(site.pool())
        .await
        .unwrap();
}

/// What starting a system does before its job.
async fn start(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    owner: Uuid,
    system: SystemId,
) -> Result<(), ApiError> {
    let (cores, memory_mib) =
        sqlx::query_as("SELECT cores, memory_mib FROM machines WHERE system_id = $1")
            .bind(system)
            .fetch_one(&mut **tx)
            .await
            .unwrap();
    let needs = Needs {
        new_system: false,
        cores,
        memory_mib,
    };
    machines::admit(tx, platform, owner, needs).await?;
    sqlx::query("UPDATE machines SET wanted = 'running' WHERE system_id = $1")
        .bind(system)
        .execute(&mut **tx)
        .await
        .unwrap();
    Ok(())
}

/// Another platform of the same Proxmox, with a size as the first one's.
async fn second_platform(site: &Site, admin: &Client) -> (Uuid, Uuid) {
    let create = async |path: &str, fields: Value| -> Uuid {
        let reply = admin.send(Method::POST, path, Some(fields)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    };
    let platform = create("/api/platforms", site.proxmox.platform("Second")).await;
    let size = json!({ "name": "Small", "cores": 2, "memory_mib": 4096, "data_gib": 20 });
    let size = create(&format!("/api/platforms/{platform}/sizes"), size).await;
    (platform, size)
}

#[tokio::test]
async fn the_default_applies_until_a_user_has_their_own() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ids = [
        add_user(&pool, "ann", false, &[]).await,
        add_user(&pool, "bob", false, &[]).await,
    ];
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let ann = Client::signed_in(&router, &pool, ids[0]).await;
    let bob = Client::signed_in(&router, &pool, ids[1]).await;
    let nothing = json!({ "systems": 0, "cores": 0, "memory_mib": 0, "data_gib": 0 });
    assert_eq!(
        mine(&ann).await,
        json!({ "limits": usual(), "use": nothing })
    );

    let own = with(usual(), "max_systems", 1);
    put(&admin, &of(ids[0]), own.clone()).await;
    let lower = with(usual(), "max_cores", 4);
    put(&admin, "/api/limits", lower.clone()).await;

    assert_eq!(mine(&ann).await["limits"], own);
    assert_eq!(mine(&bob).await["limits"], lower);
    let mut expected = json!({ "user": ids[0], "label": "ann@example.com" });
    let more = own.as_object().unwrap().clone();
    expected.as_object_mut().unwrap().extend(more);
    assert_eq!(
        admin.get("/api/limits").await.json(),
        json!({ "default": lower, "users": [expected] })
    );

    // Setting the same, and taking away what is not there, changes nothing.
    put(&admin, &of(ids[0]), own.clone()).await;
    for _ in 0..2 {
        let reply = admin.send(Method::DELETE, &of(ids[0]), None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    assert_eq!(mine(&ann).await["limits"], lower);
    let entries: Vec<(String, String, String, Value)> = sqlx::query_as(
        "SELECT action, target_kind, target_label, detail FROM activity ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let entry = |kind: &str, label: &str, old: Value, new: Value| {
        let detail = json!({ "old": old, "new": new });
        (
            "set_limits".to_owned(),
            kind.to_owned(),
            label.to_owned(),
            detail,
        )
    };
    let expected = [
        entry("user", "ann@example.com", Value::Null, own.clone()),
        entry("limits", "default", usual(), lower),
        entry("user", "ann@example.com", own, Value::Null),
    ];
    assert_eq!(entries, expected);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn limits_that_make_no_sense_are_refused() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let mut incomplete = usual();
    // All sizes would be a surprise for whoever forgot them.
    incomplete.as_object_mut().unwrap().remove("sizes");
    for bad in [
        incomplete,
        with(usual(), "max_systems", -1),
        // No more of one user's can connect.
        with(usual(), "max_systems", 51),
        with(usual(), "max_cores", -1),
        with(usual(), "max_memory_mib", -1),
        with(usual(), "max_data_gib", -1),
        with(usual(), "sizes", json!([Uuid::new_v4()])),
        with(usual(), "max_sytems", 1),
    ] {
        for path in ["/api/limits", &of(root)] {
            let reply = admin.send(Method::PUT, path, Some(bad.clone())).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}: {bad}");
        }
    }
    let nobody = of(Uuid::new_v4());
    let reply = admin.send(Method::PUT, &nobody, Some(usual())).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let reply = admin.send(Method::DELETE, &nobody, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(count(&pool, "activity").await, 0);
    // Nothing at all is a limit, too.
    let none = json!({ "max_systems": 0, "max_cores": 0, "max_memory_mib": 0,
                       "max_data_gib": 0, "sizes": [] });
    put(&admin, &of(root), none.clone()).await;
    assert_eq!(mine(&admin).await["limits"], none);
    common::drop_test_db(pool).await;
}

/// Each limit just suffices for two systems and what a third would need less
/// one. Bob's systems are not Ann's.
#[tokio::test]
async fn each_limit_is_refused_by_its_name() {
    for (field, most, about) in [
        ("max_systems", 2, "2 systems"),
        ("max_cores", 5, "5 processor cores"),
        ("max_memory_mib", 3 * 4096 - 1, "12 GB of memory"),
        ("max_data_gib", 59, "59 GB of data disks"),
    ] {
        let (site, admin) = site().await;
        put(&admin, "/api/limits", with(usual(), field, most)).await;
        let bob = add_user(site.pool(), "bob", false, &[]).await;
        let (ann, bob) = (site.setup.ann().await, site.setup.client(bob).await);
        for name in ["a", "b"] {
            site.create_as(&bob, name).await;
            site.create_as(&ann, name).await;
        }
        let refused = site.ask(&ann, "c").await;
        assert_refused(&refused, about);
        if ["max_systems", "max_data_gib"].contains(&field) {
            // Which is why somebody may find nothing that takes so much.
            assert_refused(&refused, "stopped or failed");
        }
        for table in ["systems", "machines", "jobs"] {
            assert_eq!(count(site.pool(), table).await, 4, "{field}: {table}");
        }
        let taken = json!({ "systems": 2, "cores": 4, "memory_mib": 8192, "data_gib": 40 });
        assert_eq!(mine(&ann).await["use"], taken);
        // One that has room for it all.
        put(&admin, &of(site.setup.ann), usual()).await;
        site.create_as(&ann, "c").await;
        site.finish().await;
    }
}

/// One that was enrolled by hand is a system, and has nothing else.
#[tokio::test]
async fn a_system_without_a_machine_counts_as_one() {
    let (site, admin) = site().await;
    put(&admin, "/api/limits", with(usual(), "max_systems", 1)).await;
    let ann = site.setup.ann().await;
    add_system(site.pool(), site.setup.ann, "by hand").await;
    let taken = json!({ "systems": 1, "cores": 0, "memory_mib": 0, "data_gib": 0 });
    assert_eq!(mine(&ann).await["use"], taken);
    assert_refused(&site.ask(&ann, "box").await, "1 system,");
    site.finish().await;
}

#[tokio::test]
async fn stopped_systems_free_cores_and_memory() {
    for (field, most) in [("max_cores", 2), ("max_memory_mib", 4096)] {
        let (site, admin) = site().await;
        put(&admin, "/api/limits", with(usual(), field, most)).await;
        let ann = site.setup.ann().await;
        let first = site.create("first").await;
        assert_eq!(site.ask(&ann, "second").await.status, StatusCode::CONFLICT);
        set(
            &site,
            first,
            "wanted = 'stopped', power = 'stopped', data_ready = true",
        )
        .await;
        // It is still a system, and its data disk is still there.
        let taken = json!({ "systems": 1, "cores": 0, "memory_mib": 0, "data_gib": 20 });
        assert_eq!(mine(&ann).await["use"], taken);
        site.create("second").await;
        // And now it is the first that has no room.
        let mut tx = site.pool().begin().await.unwrap();
        let started = start(&mut tx, site.platform, site.setup.ann, first).await;
        assert!(matches!(started, Err(ApiError::Conflict(_))), "{started:?}");
        drop(tx);
        site.finish().await;
    }
}

/// As for the platform: it may still run.
#[tokio::test]
async fn what_a_failed_creation_left_counts_for_its_owner() {
    let (site, admin) = site().await;
    put(&admin, "/api/limits", with(usual(), "max_cores", 2)).await;
    let ann = site.setup.ann().await;
    let left = site.create("left").await;
    let taken = async || mine(&ann).await["use"].clone();
    for (power, cores, memory_mib) in [
        ("NULL", 2, 4096),
        ("'running'", 2, 4096),
        ("'missing'", 0, 0),
        ("'stopped'", 0, 0),
    ] {
        let what = format!("wanted = 'stopped', vmid = 8200, power = {power}");
        set(&site, left, &what).await;
        let expected =
            json!({ "systems": 1, "cores": cores, "memory_mib": memory_mib, "data_gib": 20 });
        assert_eq!(taken().await, expected, "{power}");
        let asked = site.ask(&ann, "next").await;
        assert_eq!(asked.status == StatusCode::CONFLICT, cores > 0, "{power}");
        sqlx::query("DELETE FROM systems WHERE name = 'next'")
            .execute(site.pool())
            .await
            .unwrap();
    }
    site.finish().await;
}

#[tokio::test]
async fn a_lower_limit_stops_nothing() {
    let (site, admin) = site().await;
    let ann = site.setup.ann().await;
    let system = site.created("box").await;
    let none = json!({ "max_systems": 0, "max_cores": 0, "max_memory_mib": 0,
                       "max_data_gib": 0, "sizes": [] });
    put(&admin, &of(site.setup.ann), none).await;
    site.assert_whole(system, common::proxmox::FIRST, "").await;
    assert_eq!(site.shown(system).await["state"], "running");
    assert_eq!(count(site.pool(), "jobs").await, 1);

    set(&site, system, "wanted = 'stopped', power = 'stopped'").await;
    let starts = async || {
        let mut tx = site.pool().begin().await.unwrap();
        start(&mut tx, site.platform, site.setup.ann, system).await
    };
    assert!(matches!(starts().await, Err(ApiError::Conflict(_))));
    // Whoever has a system may start it, as long as it fits: neither its size,
    // nor the number of systems, nor its disk is new.
    let only_runs = json!({ "max_systems": 0, "max_cores": 2, "max_memory_mib": 4096,
                            "max_data_gib": 0, "sizes": [] });
    put(&admin, &of(site.setup.ann), only_runs).await;
    starts().await.unwrap();
    assert_eq!(mine(&ann).await["use"]["systems"], 1);
    site.finish().await;
}

#[tokio::test]
async fn a_size_can_be_kept_from_a_user() {
    let (site, admin) = site().await;
    let large = site.add_size("Large", 4, 8192).await;
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let (ann, bob) = (site.setup.ann().await, site.setup.client(bob).await);
    // Twice is once, and the order says nothing: the last is no change.
    let of_ann = of(site.setup.ann);
    let entries = count(site.pool(), "activity").await;
    for (sizes, recorded) in [
        (vec![large, site.size], 1),
        (vec![site.size, large, large], 1),
        (vec![site.size, site.size], 2),
    ] {
        put(&admin, &of_ann, with(usual(), "sizes", json!(sizes))).await;
        let now = count(site.pool(), "activity").await;
        assert_eq!(now - entries, recorded, "{sizes:?}");
    }
    let shown = mine(&ann).await["limits"]["sizes"].clone();
    assert_eq!(shown, json!([site.size]));

    let names = async |client: &Client| -> Vec<String> {
        let sizes = client.get("/api/sizes").await.json();
        let sizes = sizes.as_array().unwrap().iter();
        sizes
            .map(|size| size["name"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(names(&ann).await, ["Small"]);
    assert_eq!(names(&bob).await, ["Small", "Large"]);
    // As if it did not exist.
    let refused = ask(&ann, "box", large).await;
    let unknown = ask(&ann, "box", Uuid::new_v4()).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.json(), unknown.json());
    assert_eq!(count(site.pool(), "systems").await, 0);
    assert_eq!(ask(&bob, "box", large).await.status, StatusCode::ACCEPTED);
    site.create_as(&ann, "box").await;

    // A size that is gone is on no list, and an empty list is not all sizes.
    let path = format!("/api/sizes/{}", site.size);
    let reply = admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(mine(&ann).await["limits"]["sizes"], json!([]));
    assert_eq!(names(&ann).await, [""; 0]);
    // What is shown can be sent back.
    let shown = mine(&ann).await["limits"].clone();
    put(&admin, &of(site.setup.ann), shown).await;
    site.finish().await;
}

/// A platform's disks are full for everybody, whether systems run or not.
#[tokio::test]
async fn a_platform_has_so_much_room_for_data() {
    let site = Site::with(|platform| platform["max_data_gib"] = json!(59), |_| {}).await;
    let admin = root(&site).await;
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    let stopped = site.create("a").await;
    set(
        &site,
        stopped,
        "wanted = 'stopped', power = 'stopped', data_ready = true",
    )
    .await;
    site.create("b").await;
    let refused = site.ask(&bob, "c").await;
    assert_refused(&refused, "the platform has not enough disk space");
    let (_, size) = second_platform(&site, &admin).await;
    assert_eq!(ask(&bob, "c", size).await.status, StatusCode::ACCEPTED);

    let shown = admin.get("/api/platforms").await.json();
    assert_eq!(shown[0]["max_data_gib"], 59);
    // Without a limit there is none.
    assert_eq!(shown[1]["max_data_gib"], Value::Null);
    let path = format!("/api/platforms/{}", site.platform);
    for (most, status) in [
        (json!(0), StatusCode::BAD_REQUEST),
        (json!(60), StatusCode::NO_CONTENT),
    ] {
        let fields = with(site.proxmox.platform("Home"), "max_data_gib", most);
        let reply = admin.send(Method::PUT, &path, Some(fields)).await;
        assert_eq!(reply.status, status, "{}", reply.text());
    }
    assert_eq!(site.ask(&bob, "d").await.status, StatusCode::ACCEPTED);
    assert_refused(&site.ask(&bob, "e").await, "disk space");
    // Whoever forgets it takes no limit away: that has to be said, with null.
    let mut fields = site.proxmox.platform("Home");
    fields.as_object_mut().unwrap().remove("max_data_gib");
    for (method, path) in [(Method::PUT, &*path), (Method::POST, "/api/platforms")] {
        let reply = admin.send(method, path, Some(fields.clone())).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert_refused(&site.ask(&bob, "e").await, "disk space");
    let fields = with(site.proxmox.platform("Home"), "max_data_gib", Value::Null);
    let reply = admin.send(Method::PUT, &path, Some(fields)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(site.ask(&bob, "e").await.status, StatusCode::ACCEPTED);
    site.finish().await;
}

/// What an admin sees is what the limits go by: a system that would need more
/// than is left is refused, and one that needs just that is not.
#[tokio::test]
async fn an_admin_sees_what_a_platform_has_in_use() {
    let limits = |platform: &mut Value| {
        common::creation::with_addresses(platform);
        platform["max_running_cores"] = json!(6);
        platform["max_running_memory_mib"] = json!(12288);
        platform["max_data_gib"] = json!(60);
    };
    let site = Site::with(limits, |_| {}).await;
    let admin = root(&site).await;
    let (other, _) = second_platform(&site, &admin).await;
    let in_use = async || {
        let shown = admin.get("/api/platforms").await.json();
        assert_eq!(shown[1]["id"], json!(other));
        let none = json!({ "systems": 0, "running_cores": 0, "running_memory_mib": 0,
                           "data_gib": 0 });
        assert_eq!(shown[1]["in_use"], none);
        shown[0]["in_use"].clone()
    };
    // Stopped, failed with something left behind, and one that is to run.
    let stopped = site.create("stopped").await;
    let ready = "power = 'stopped', data_ready = true";
    set(&site, stopped, &format!("wanted = 'stopped', {ready}")).await;
    let failed = site.create("failed").await;
    set(&site, failed, "wanted = 'stopped', vmid = 8250").await;
    let expected = |systems: i64, running: i64| {
        json!({ "systems": systems, "running_cores": 2 * running,
                "running_memory_mib": 4096 * running, "data_gib": 20 * systems })
    };
    assert_eq!(in_use().await, expected(2, 1));
    site.create("third").await;
    assert_eq!(in_use().await, expected(3, 2));
    assert_refused(&site.ask(&admin, "fourth").await, "disk space");
    // The 6 cores and 12288 MiB are taken to the last one with this.
    let mut tx = site.pool().begin().await.unwrap();
    start(&mut tx, site.platform, site.setup.ann, stopped)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(in_use().await, expected(3, 3));
    let systems = admin.get("/api/admin/systems").await.json();
    let mut addresses: Vec<_> = systems.as_array().unwrap().iter().collect();
    addresses.sort_by_key(|system| system["address"].as_str());
    assert_eq!(addresses[0]["address"], "192.0.2.10");
    assert_eq!(addresses[2]["address"], "192.0.2.12");
    site.finish().await;
}

/// The one that comes second waits until the first is through, and then sees
/// what that took. Also if they are on two platforms, each with a lock of its
/// own.
#[tokio::test]
async fn the_last_place_is_given_once() {
    for is_elsewhere in [false, true] {
        for (field, most) in [
            ("max_cores", 4),
            ("max_memory_mib", 8192),
            // Only what is created needs these.
            ("max_systems", 3),
            ("max_data_gib", 60),
        ] {
            let (site, admin) = site().await;
            let ann = site.setup.ann().await;
            let stopped = site.create("stopped").await;
            let stops = "wanted = 'stopped', power = 'stopped', data_ready = true";
            set(&site, stopped, stops).await;
            site.create("runs").await;
            put(&admin, "/api/limits", with(usual(), field, most)).await;
            let size = match is_elsewhere {
                true => second_platform(&site, &admin).await.1,
                false => site.size,
            };
            let case = format!("{field}, {is_elsewhere}");
            let is_about_running = ["max_cores", "max_memory_mib"].contains(&field);

            // Starting is first, and creating comes while it is not done.
            if is_about_running {
                let mut tx = site.pool().begin().await.unwrap();
                start(&mut tx, site.platform, site.setup.ann, stopped)
                    .await
                    .unwrap();
                let holder = process_id(&mut tx).await;
                let (created, ()) = tokio::join!(ask(&ann, "new", size), async {
                    wait_for_blocked(site.pool(), holder, 1).await;
                    tx.commit().await.unwrap();
                });
                assert_eq!(created.status, StatusCode::CONFLICT, "{case}");
                set(&site, stopped, stops).await;
            }

            // Creating is first, held up just before it is done.
            let mut hold = site.pool().begin().await.unwrap();
            sqlx::query("LOCK TABLE activity IN EXCLUSIVE MODE")
                .execute(&mut *hold)
                .await
                .unwrap();
            let holder = process_id(&mut hold).await;
            let second = async {
                wait_for_blocked(site.pool(), holder, 1).await;
                let release = async {
                    wait_for_blocked(site.pool(), holder, 2).await;
                    hold.commit().await.unwrap();
                };
                if is_about_running {
                    let start = async {
                        let mut tx = site.pool().begin().await.unwrap();
                        let started = start(&mut tx, site.platform, site.setup.ann, stopped).await;
                        tx.commit().await.unwrap();
                        started.is_ok()
                    };
                    tokio::join!(start, release).0
                } else {
                    let other = async { site.ask(&ann, "other").await.status };
                    tokio::join!(other, release).0 != StatusCode::CONFLICT
                }
            };
            let (created, is_second_in) = tokio::join!(ask(&ann, "new", size), second);
            assert_eq!(created.status, StatusCode::ACCEPTED, "{case}");
            assert!(!is_second_in, "{case}");
            site.finish().await;
        }
    }
}

/// Left to themselves, one of two gets it, and neither is ended by the
/// database for waiting in a circle.
#[tokio::test]
async fn creating_on_two_platforms_at_once_does_not_get_stuck() {
    let (site, admin) = site().await;
    let (_, elsewhere) = second_platform(&site, &admin).await;
    put(&admin, "/api/limits", with(usual(), "max_systems", 1)).await;
    let ann = site.setup.ann().await;
    for round in 0..10 {
        let both = tokio::join!(ask(&ann, "a", site.size), ask(&ann, "b", elsewhere));
        let mut replies = [both.0, both.1];
        replies.sort_by_key(|reply| reply.status);
        assert_eq!(replies[0].status, StatusCode::ACCEPTED, "{round}");
        assert_refused(&replies[1], "1 system,");
        for table in ["jobs", "systems"] {
            let delete = format!("DELETE FROM {table}");
            sqlx::query(sqlx::AssertSqlSafe(delete))
                .execute(site.pool())
                .await
                .unwrap();
        }
    }
    site.finish().await;
}

/// Or two admins who set each other's limits could wait for each other.
#[tokio::test]
async fn both_users_are_locked_in_the_order_of_their_ids() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut ids = [
        add_user(&pool, "one", true, &[]).await,
        add_user(&pool, "two", true, &[]).await,
    ];
    ids.sort();
    let [low, high] = ids;
    let by_high = Client::signed_in(&router, &pool, high).await;
    let lock = "SELECT id FROM users WHERE id = $1 FOR UPDATE NOWAIT";
    for (method, body) in [(Method::PUT, Some(usual())), (Method::DELETE, None)] {
        let mut hold = pool.begin().await.unwrap();
        sqlx::query(lock)
            .bind(low)
            .execute(&mut *hold)
            .await
            .unwrap();
        let holder = process_id(&mut hold).await;
        let path = of(low);
        let (reply, ()) = tokio::join!(by_high.send(method.clone(), &path, body), async {
            wait_for_blocked(&pool, holder, 1).await;
            // It waits for the lower one, and has not locked the higher.
            let is_free = sqlx::query(lock).bind(high).execute(&pool).await;
            assert!(is_free.is_ok(), "{method}: {is_free:?}");
            hold.commit().await.unwrap();
        });
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }
    common::drop_test_db(pool).await;
}
