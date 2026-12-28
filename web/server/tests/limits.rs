//! What each user may have, and what fits on a platform in all.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use triple_c_web::error::ApiError;
use triple_c_web::limits;
use triple_c_web::machines::{self, Needs};
use triple_c_web::routes::router;
use triple_c_web::systems::SystemId;
use triple_c_web::users;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::enrol::add_system;
use common::sign_in::count;
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

/// What the migration makes the default.
fn usual() -> Value {
    json!({ "max_systems": 3, "max_cores": 8, "max_memory_mib": 16384, "max_data_gib": 200,
            "max_snapshots": 2, "sizes": null })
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

/// What `/api/limits` answers, without what names each state.
async fn all(admin: &Client) -> Value {
    fn without_versions(shown: &mut Value) {
        match shown {
            Value::Object(fields) => {
                fields.remove("version");
                fields.remove("version_of_none");
                fields.values_mut().for_each(without_versions);
            }
            Value::Array(each) => each.iter_mut().for_each(without_versions),
            _ => {}
        }
    }
    let mut shown = admin.get("/api/limits").await.json();
    without_versions(&mut shown);
    shown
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
        json!({ "limits": usual(), "from": from("everybody", &[]), "use": nothing })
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
        all(&admin).await,
        json!({ "default": lower, "groups": [], "known_groups": [], "users": [expected] })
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

/// So that of two who give a group its first limits, one is told.
#[tokio::test]
async fn first_limits_replace_none_that_somebody_else_set_meanwhile() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let none = admin.get("/api/limits").await.json()["version_of_none"].clone();
    assert!(none.is_string());
    let group = of_group("developers");
    for (path, first, second) in [
        (&group, unnamed(usual()), with(usual(), "name", "Other")),
        (&of(root), usual(), with(usual(), "max_systems", 1)),
    ] {
        put(&admin, path, with(first, "version", none.clone())).await;
        let second = with(second, "version", none.clone());
        let reply = admin.send(Method::PUT, path, Some(second)).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
    }
    let shown = all(&admin).await;
    assert_eq!(shown["groups"][0]["name"], Value::Null);
    assert_eq!(shown["users"][0]["max_systems"], 3);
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
                       "max_data_gib": 0, "max_snapshots": 0, "sizes": [] });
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
                       "max_data_gib": 0, "max_snapshots": 0, "sizes": [] });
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
                            "max_data_gib": 0, "max_snapshots": 0, "sizes": [] });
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

/// Where the limits for groups are, and those of one.
const GROUPS: &str = "/api/limits/groups";

fn of_group(group: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("group", group)
        .finish();
    format!("{GROUPS}?{query}")
}

/// Limits without a name for the group.
fn unnamed(limits: Value) -> Value {
    with(limits, "name", Value::Null)
}

/// Where a user's limits come from, as the API says it.
fn from(kind: &str, groups: &[&str]) -> Value {
    json!({ "kind": kind, "groups": groups })
}

/// As if they had signed in with these groups.
async fn is_in(pool: &PgPool, user: Uuid, groups: &[&str]) {
    sqlx::query("UPDATE users SET groups = $2 WHERE id = $1")
        .bind(user)
        .bind(groups)
        .execute(pool)
        .await
        .unwrap();
}

/// The limits of groups, as an admin sees them.
async fn groups(admin: &Client) -> Value {
    all(admin).await["groups"].clone()
}

#[tokio::test]
async fn a_member_has_the_limits_of_their_group() {
    // Lower than for everybody, and each of them is what refuses.
    for (field, most, about) in [
        ("max_systems", 1, "1 system"),
        ("max_cores", 2, "2 processor cores"),
        ("max_memory_mib", 4096, "4 GB of memory"),
        ("max_data_gib", 39, "39 GB of data disks"),
    ] {
        let (site, admin) = site().await;
        let limits = unnamed(with(usual(), field, most));
        put(&admin, &of_group("developers"), limits).await;
        is_in(site.pool(), site.setup.ann, &["staff", "developers"]).await;
        let bob = add_user(site.pool(), "bob", false, &["Developers"]).await;
        let (ann, bob) = (site.setup.ann().await, site.setup.client(bob).await);
        let first = site.create_as(&ann, "first").await;
        assert_refused(&site.ask(&ann, "second").await, about);
        // Groups are compared exactly.
        for name in ["first", "second"] {
            site.create_as(&bob, name).await;
        }
        assert_eq!(mine(&bob).await["from"], from("everybody", &[]));

        if ["max_cores", "max_memory_mib"].contains(&field) {
            set(&site, first, "wanted = 'stopped', power = 'stopped'").await;
            put(
                &admin,
                &of_group("developers"),
                unnamed(with(usual(), field, 1)),
            )
            .await;
            let mut tx = site.pool().begin().await.unwrap();
            let started = start(&mut tx, site.platform, site.setup.ann, first).await;
            assert!(matches!(started, Err(ApiError::Conflict(_))), "{started:?}");
        }
        site.finish().await;
    }

    // Higher works too, and so do sizes.
    let (site, admin) = site().await;
    let large = site.add_size("Large", 4, 8192).await;
    put(&admin, "/api/limits", with(usual(), "max_systems", 0)).await;
    let limits = with(usual(), "sizes", json!([large]));
    let named = with(limits.clone(), "name", "Developers");
    put(&admin, &of_group("developers"), named).await;
    is_in(site.pool(), site.setup.ann, &["developers"]).await;
    let ann = site.setup.ann().await;
    let shown = mine(&ann).await;
    assert_eq!(shown["limits"], limits);
    assert_eq!(shown["from"], from("groups", &["Developers"]));
    let sizes = ann.get("/api/sizes").await.json();
    assert_eq!(sizes.as_array().unwrap().len(), 1, "{sizes}");
    assert_eq!(sizes[0]["name"], "Large");
    let refused = ask(&ann, "small", site.size).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(ask(&ann, "box", large).await.status, StatusCode::ACCEPTED);
    site.finish().await;
}

#[tokio::test]
async fn of_several_groups_the_highest_of_each_counts() {
    let (site, admin) = site().await;
    let pool = site.pool();
    let large = site.add_size("Large", 4, 8192).await;
    let limits = |systems: i32, cores: i32, memory: i32, data: i32, sizes: Value| {
        json!({ "max_systems": systems, "max_cores": cores, "max_memory_mib": memory,
                "max_data_gib": data, "max_snapshots": 2, "sizes": sizes })
    };
    let set = async |group: &str, name: Value, limits: Value| {
        put(&admin, &of_group(group), with(limits, "name", name)).await;
    };
    set("a", json!("zoo"), limits(5, 4, 2048, 10, json!([large]))).await;
    set(
        "b",
        Value::Null,
        limits(2, 16, 1024, 20, json!([site.size])),
    )
    .await;
    set("c", Value::Null, limits(0, 0, 0, 0, Value::Null)).await;
    set("other", Value::Null, limits(9, 99, 9999, 99, Value::Null)).await;
    let ann = site.setup.ann().await;

    // A group twice is one group.
    is_in(pool, site.setup.ann, &["a", "none", "b", "a"]).await;
    let mut both = [large, site.size];
    both.sort_unstable();
    let shown = mine(&ann).await;
    assert_eq!(shown["limits"], limits(5, 16, 2048, 20, json!(both)));
    // As shown, and sorted as such.
    assert_eq!(shown["from"], from("groups", &["b", "zoo"]));
    is_in(pool, site.setup.ann, &["a", "b", "c"]).await;
    let all = limits(5, 16, 2048, 20, Value::Null);
    assert_eq!(mine(&ann).await["limits"], all);

    // One that is gone allows nothing, and least of all everything.
    let path = format!("/api/sizes/{large}");
    let reply = admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(mine(&ann).await["limits"], all);
    is_in(pool, site.setup.ann, &["a"]).await;
    let none = limits(5, 4, 2048, 10, json!([]));
    assert_eq!(mine(&ann).await["limits"], none);
    is_in(pool, site.setup.ann, &["a", "b"]).await;
    assert_eq!(mine(&ann).await["limits"]["sizes"], json!([site.size]));
    site.finish().await;
}

/// Which counts, and which numbers there are.
#[tokio::test]
async fn limits_have_a_number_of_snapshots() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let ann = add_user(&pool, "ann", false, &["one", "five"]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let ann_there = Client::signed_in(&router, &pool, ann).await;
    let has = async || mine(&ann_there).await["limits"]["max_snapshots"].clone();
    // What the migration has made of the limits from before.
    assert_eq!(limits::DEFAULT_SNAPSHOTS, 2);
    assert_eq!(has().await, limits::DEFAULT_SNAPSHOTS);
    let with_so_many = |number: i32| with(usual(), "max_snapshots", number);
    put(&admin, "/api/limits", with_so_many(3)).await;
    assert_eq!(has().await, 3);
    for (group, number) in [("five", 5), ("one", 1)] {
        put(&admin, &of_group(group), unnamed(with_so_many(number))).await;
    }
    assert_eq!(has().await, 5);
    for number in [0, limits::MOST_SNAPSHOTS] {
        put(&admin, &of(ann), with_so_many(number)).await;
        assert_eq!(has().await, number);
    }

    let entries = count(&pool, "activity").await;
    for bad in [json!(-1), json!(11), Value::Null, json!("1"), json!(1.5)] {
        let bad = with(usual(), "max_snapshots", bad);
        for (path, fields) in [
            ("/api/limits".to_owned(), bad.clone()),
            (of(ann), bad.clone()),
            (of_group("one"), unnamed(bad.clone())),
        ] {
            let reply = admin.send(Method::PUT, &path, Some(fields)).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}: {bad}");
        }
    }
    assert_eq!(count(&pool, "activity").await, entries);
    assert_eq!(has().await, limits::MOST_SNAPSHOTS);
    common::drop_test_db(pool).await;
}

/// As a program from before snapshots sets them.
#[tokio::test]
async fn limits_without_the_new_number_keep_it() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let ann = add_user(&pool, "ann", false, &["five"]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let old = |cores: i32| {
        let mut fields = with(usual(), "max_cores", cores);
        fields.as_object_mut().unwrap().remove("max_snapshots");
        fields
    };
    let five = with(usual(), "max_snapshots", 5);
    let (of_ann, of_five) = (of(ann), of_group("five"));
    let numbers = async || {
        let shown = all(&admin).await;
        let number = |of: &Value| of["max_snapshots"].as_i64();
        let first = |of: &str| number(&shown[of][0]);
        (number(&shown["default"]), first("groups"), first("users"))
    };

    put(&admin, &of_five, unnamed(five.clone())).await;
    // Without a row it is what applies: that of the group, and not the default.
    put(&admin, &of_ann, old(1)).await;
    assert_eq!(numbers().await, (Some(2), Some(5), Some(5)));
    // And for a group that of the default.
    put(&admin, "/api/limits", with(usual(), "max_snapshots", 4)).await;
    let reply = admin.send(Method::DELETE, &of_five, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    put(&admin, &of_five, unnamed(old(1))).await;
    assert_eq!(numbers().await, (Some(4), Some(4), Some(5)));

    // With a row it is its own.
    put(&admin, "/api/limits", with(usual(), "max_snapshots", 1)).await;
    put(&admin, &of_five, unnamed(with(usual(), "max_snapshots", 0))).await;
    for (path, fields) in [
        ("/api/limits", old(3)),
        (&of_five, unnamed(old(3))),
        (&of_ann, old(3)),
    ] {
        put(&admin, path, fields).await;
    }
    assert_eq!(numbers().await, (Some(1), Some(0), Some(5)));
    let shown = all(&admin).await;
    for cores in [&shown["default"], &shown["groups"][0], &shown["users"][0]] {
        assert_eq!(cores["max_cores"], 3, "{shown}");
    }
    // The same once more is no change.
    let entries = count(&pool, "activity").await;
    put(&admin, &of_ann, old(3)).await;
    assert_eq!(count(&pool, "activity").await, entries);
    common::drop_test_db(pool).await;
}

/// Whoever has seen another number has seen another state.
#[tokio::test]
async fn a_changed_number_of_snapshots_is_a_change() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let seen = admin.get("/api/limits").await.json()["default"]["version"].clone();
    put(&admin, "/api/limits", with(usual(), "max_snapshots", 7)).await;
    let late = with(usual(), "version", seen);
    let reply = admin.send(Method::PUT, "/api/limits", Some(late)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(all(&admin).await["default"]["max_snapshots"], 7);
    common::drop_test_db(pool).await;
}

/// Both have seen the same state, and would replace it at the same moment.
#[tokio::test]
async fn of_two_changes_at_once_to_everybodys_limits_one_gets_through() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut admins = Vec::new();
    // Of one admin, each request waits for the one before anyway.
    for name in ["root", "other"] {
        let admin = add_user(&pool, name, true, &[]).await;
        admins.push(Client::signed_in(&router, &pool, admin).await);
    }
    let seen = admins[0].get("/api/limits").await.json()["default"]["version"].clone();
    let mut meanwhile = pool.begin().await.unwrap();
    let holder = process_id(&mut meanwhile).await;
    sqlx::query("SELECT 1 FROM limits WHERE user_id IS NULL FOR UPDATE")
        .execute(&mut *meanwhile)
        .await
        .unwrap();
    let mut both = Vec::new();
    for (admin, systems) in admins.into_iter().zip([4, 5]) {
        let limits = with(usual(), "max_systems", systems);
        let limits = with(limits, "version", seen.clone());
        both.push(tokio::spawn(async move {
            let reply = admin.send(Method::PUT, "/api/limits", Some(limits)).await;
            (reply.status, systems)
        }));
    }
    wait_for_blocked(&pool, holder, 2).await;
    meanwhile.commit().await.unwrap();
    let mut ended = Vec::new();
    for one in both {
        ended.push(one.await.unwrap());
    }
    ended.sort();
    let statuses = ended.iter().map(|(status, _)| *status);
    let expected = [StatusCode::NO_CONTENT, StatusCode::CONFLICT];
    assert_eq!(statuses.collect::<Vec<_>>(), expected);
    let kept = limits::of_everybody(&pool).await.unwrap();
    assert_eq!(kept.max_systems, ended[0].1);
    assert_eq!(count(&pool, "activity").await, 1);
    common::drop_test_db(pool).await;
}

/// Nobody stops two groups from having one name, or that of another group.
#[tokio::test]
async fn groups_with_the_same_name_are_told_apart() {
    let (site, admin) = site().await;
    for (group, name) in [
        ("8f14", json!("QA")),
        ("0b5c", json!("QA")),
        ("QA", Value::Null),
        ("developers", json!("Developers")),
        ("other", json!("Developers")),
    ] {
        let limits = with(usual(), "name", name);
        put(&admin, &of_group(group), limits).await;
    }
    let ann = site.setup.ann().await;
    for (groups, shown) in [
        // Only as far as it takes, and of the user's own groups.
        (
            &["8f14", "0b5c", "QA", "developers"][..],
            &["Developers", "QA", "QA (0b5c)", "QA (8f14)"][..],
        ),
        (&["8f14", "developers"], &["Developers", "QA"]),
    ] {
        is_in(site.pool(), site.setup.ann, groups).await;
        let expected = from("groups", shown);
        assert_eq!(mine(&ann).await["from"], expected);
        let for_admin = admin.get(&of(site.setup.ann)).await.json();
        assert_eq!(for_admin["from"], expected);
    }
    site.finish().await;
}

#[tokio::test]
async fn a_users_own_limits_come_before_those_of_a_group() {
    let (site, admin) = site().await;
    is_in(site.pool(), site.setup.ann, &["developers"]).await;
    let of_ann = of(site.setup.ann);
    let of_them = with(usual(), "max_systems", 9);
    put(&admin, &of_group("developers"), unnamed(of_them.clone())).await;
    // Also where the group's are higher: nothing is mixed.
    let own = with(usual(), "max_systems", 1);
    put(&admin, &of_ann, own.clone()).await;
    let ann = site.setup.ann().await;
    let for_admin = async || {
        let reply = admin.get(&of_ann).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let shown = reply.json();
        json!({ "limits": shown["limits"], "from": shown["from"] })
    };
    for (limits, from) in [
        (own, from("user", &[])),
        (of_them, from("groups", &["developers"])),
        (usual(), from("everybody", &[])),
    ] {
        let expected = json!({ "limits": limits, "from": from });
        assert_eq!(for_admin().await, expected);
        let shown = mine(&ann).await;
        assert_eq!(
            json!({ "limits": shown["limits"], "from": shown["from"] }),
            expected
        );
        let path = match from["kind"].as_str().unwrap() {
            "user" => of_ann.clone(),
            _ => of_group("developers"),
        };
        let reply = admin.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    let nobody = admin.get(&of(Uuid::new_v4())).await;
    assert_eq!(nobody.status, StatusCode::NOT_FOUND);
    site.finish().await;
}

#[tokio::test]
async fn without_a_group_that_has_limits_those_for_everybody_hold() {
    let (site, admin) = site().await;
    let limits = unnamed(with(usual(), "max_systems", 9));
    put(&admin, &of_group("developers"), limits.clone()).await;
    let ann = site.setup.ann().await;
    let everybody = |shown: Value| {
        assert_eq!(shown["limits"], usual());
        assert_eq!(shown["from"], from("everybody", &[]));
    };
    is_in(site.pool(), site.setup.ann, &["staff"]).await;
    everybody(mine(&ann).await);
    is_in(site.pool(), site.setup.ann, &["developers"]).await;
    assert_eq!(mine(&ann).await["limits"]["max_systems"], 9);

    // What a sign-in that was refused does.
    let mut tx = site.pool().begin().await.unwrap();
    users::withdraw(&mut tx, site.setup.ann, &[]).await.unwrap();
    tx.commit().await.unwrap();
    everybody(mine(&site.setup.ann().await).await);
    // Nobody is in it now. It keeps its limits, which can still be changed.
    let shown = all(&admin).await;
    assert_eq!(shown["known_groups"], json!([]));
    assert_eq!(
        shown["groups"],
        json!([with(limits.clone(), "group", "developers")])
    );
    let other = with(limits, "max_cores", 1);
    put(&admin, &of_group("developers"), other.clone()).await;
    assert_eq!(
        groups(&admin).await,
        json!([with(other, "group", "developers")])
    );
    site.finish().await;
}

#[tokio::test]
async fn a_groups_name_can_hold_any_character() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let longest = "\u{fc}".repeat(256);
    let names = [
        " a b ",
        "#top",
        "/realm/a%2Fb?x=1&group=other",
        "100%",
        "a+b",
        "a=b;c",
        "Entwickler*innen \u{fc}\u{4e2d}\u{1f600}",
        "\"<b>'\\",
        &longest,
    ];
    let everybody = [&names[..], &["a b", "/realm"]].concat();
    is_in(&pool, root, &everybody).await;
    let bob = add_user(&pool, "bob", false, &["#top", "Zebra"]).await;
    let bob = Client::signed_in(&router, &pool, bob).await;
    for (cores, name) in (1..).zip(names) {
        put(
            &admin,
            &of_group(name),
            unnamed(with(usual(), "max_cores", cores)),
        )
        .await;
    }
    let shown = all(&admin).await;
    let mut sorted = names;
    sorted.sort_unstable();
    let listed: Vec<&Value> = shown["groups"].as_array().unwrap().iter().collect();
    let listed: Vec<&str> = listed
        .iter()
        .map(|one| one["group"].as_str().unwrap())
        .collect();
    assert_eq!(listed, sorted);
    let mut known = [&everybody[..], &["Zebra"]].concat();
    known.sort_unstable();
    assert_eq!(shown["known_groups"], json!(known));
    assert_eq!(mine(&bob).await["limits"]["max_cores"], 2);
    assert_eq!(mine(&bob).await["from"], from("groups", &["#top"]));
    for (left, name) in (0..names.len()).rev().zip(names) {
        for _ in 0..2 {
            let reply = admin.send(Method::DELETE, &of_group(name), None).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{name}");
            assert_eq!(
                groups(&admin).await.as_array().unwrap().len(),
                left,
                "{name}"
            );
        }
    }

    // The rules of a team's group, for both ways to name one.
    let recorded = count(&pool, "activity").await;
    let another = add_user(&pool, "another", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, another).await;
    let bad = ["", " ", "a\nb", "a\0", &"x".repeat(257)].map(of_group);
    for path in bad.iter().map(String::as_str).chain([GROUPS]) {
        for (method, body) in [
            (Method::PUT, Some(unnamed(usual()))),
            (Method::DELETE, None),
        ] {
            let reply = admin.send(method.clone(), path, body).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{method} {path}");
            assert!(reply.text().contains("group must be"), "{}", reply.text());
        }
    }
    assert_eq!(count(&pool, "activity").await, recorded);
    common::drop_test_db(pool).await;
}

/// What the page for admins offers wherever a group is to be chosen.
#[tokio::test]
async fn an_admin_is_told_of_each_group_who_has_it_and_what_is_set() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &["staff"]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let ann = add_user(&pool, "ann", false, &["staff", "Dev"]).await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let groups = async || {
        let reply = admin.get("/api/admin/groups").await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    };
    let one = |group: &str, people: i64| {
        json!({ "group": group, "name": null, "people": people, "recent": people, "blocked": 0, "limits": false, "voice": false,
                "backend_rule": false, "editor": false, "team": null, "manages": [] })
    };
    assert_eq!(groups().await, json!([one("Dev", 1), one("staff", 2)]));

    put(
        &admin,
        &of_group("Dev"),
        with(usual(), "name", "Developers"),
    )
    .await;
    let voice = json!({ "dictation": true, "reading": true });
    put(&admin, "/api/admin/voice/groups?group=staff", voice).await;
    // Also one that nothing else names.
    for group in ["Dev", "writers"] {
        let path = format!("/api/admin/editor/groups?group={group}");
        put(&admin, &path, json!({ "allowed": false })).await;
    }
    let rule = |name: &str| {
        json!({ "name": name, "backends": [], "own_backends": false, "own_keys": false,
                "claude_login": true })
    };
    // Also one that only something set here names. What limits call a group comes first.
    put(&admin, "/api/backend-rules?group=old", rule("Former ones")).await;
    put(&admin, "/api/backend-rules?group=Dev", rule("Others")).await;
    put(
        &admin,
        "/api/backend-rules?everybody",
        with(rule("x"), "name", Value::Null),
    )
    .await;
    for (name, group, managers) in [
        ("Second", "new", Some("leads")),
        ("First", "Dev", Some("leads")),
        ("Third", "third", None),
    ] {
        let team = json!({ "name": name, "oidc_group": group, "manager_group": managers });
        let reply = admin.send(Method::POST, "/api/teams", Some(team)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    let mut dev = with(one("Dev", 1), "name", "Developers");
    for (field, value) in [
        ("limits", json!(true)),
        ("backend_rule", json!(true)),
        ("editor", json!(true)),
        ("team", json!("First")),
    ] {
        dev[field] = value;
    }
    let old = with(
        with(one("old", 0), "name", "Former ones"),
        "backend_rule",
        true,
    );
    // As people read them: by what each is called.
    assert_eq!(
        groups().await,
        json!([
            dev,
            old,
            with(one("leads", 0), "manages", json!(["First", "Second"])),
            with(one("new", 0), "team", "Second"),
            with(one("staff", 2), "voice", true),
            with(one("third", 0), "team", "Third"),
            with(one("writers", 0), "editor", true),
        ])
    );

    // Who is blocked gets nothing, and who has not signed in for a week gets nothing shared.
    // What saving would refuse is not offered.
    let unlike = ["Dev", "gone", "", " ", "a\nb", &"x".repeat(257)];
    let blocked = add_user(&pool, "blocked", false, &unlike).await;
    let late = add_user(&pool, "late", false, &["Dev"]).await;
    for (user, change) in [
        (blocked, "UPDATE users SET blocked = true WHERE id = $1"),
        (
            late,
            "UPDATE users SET last_sign_in = now() - interval '8 days' WHERE id = $1",
        ),
    ] {
        sqlx::query(change).bind(user).execute(&pool).await.unwrap();
    }
    let now = groups().await;
    let names: Vec<&str> = now
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["group"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Dev", "old", "gone", "leads", "new", "staff", "third", "writers"]
    );
    let numbers =
        |at: usize| ["people", "recent", "blocked"].map(|field| now[at][field].as_i64().unwrap());
    assert_eq!(numbers(0), [2, 1, 1]);
    assert_eq!(numbers(2), [0, 0, 1]);

    // Whoever is no admin learns of no group.
    let reply = ann.get("/api/admin/groups").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn limits_of_a_group_are_recorded_and_the_same_again_is_no_change() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let path = of_group("0b5c");
    let first = unnamed(usual());
    let named = with(first.clone(), "name", "Developers");
    let lower = with(named.clone(), "max_cores", 1);
    for limits in [
        &first,
        // No name is written in several ways.
        &with(first.clone(), "name", ""),
        &with(first.clone(), "name", "  "),
        &named,
        &with(named.clone(), "name", " Developers "),
        &lower,
    ] {
        put(&admin, &path, limits.clone()).await;
    }
    assert_eq!(
        groups(&admin).await,
        json!([with(lower.clone(), "group", "0b5c")])
    );
    for _ in 0..2 {
        let reply = admin.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    type Recorded = (String, String, Option<Uuid>, String, Value);
    let entries: Vec<Recorded> = sqlx::query_as(
        "SELECT action, target_kind, target_id, target_label, detail FROM activity ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let entry = |label: &str, old: &Value, new: &Value| {
        let detail = json!({ "group": "0b5c", "old": old, "new": new });
        (
            "set_limits".into(),
            "group".into(),
            None,
            label.into(),
            detail,
        )
    };
    let expected: [Recorded; 4] = [
        entry("0b5c", &Value::Null, &first),
        entry("Developers", &first, &named),
        entry("Developers", &named, &lower),
        entry("Developers", &lower, &Value::Null),
    ];
    assert_eq!(entries, expected);

    // Nothing that will not do is taken.
    let mut incomplete = named.clone();
    incomplete.as_object_mut().unwrap().remove("sizes");
    for bad in [
        // Whoever forgets the name would take it away.
        usual(),
        incomplete,
        with(named.clone(), "max_systems", 51),
        with(named.clone(), "max_cores", -1),
        with(named.clone(), "sizes", json!([Uuid::new_v4()])),
        with(named.clone(), "name", "x".repeat(101)),
        with(named.clone(), "group", "0b5c"),
    ] {
        let reply = admin.send(Method::PUT, &path, Some(bad.clone())).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(groups(&admin).await, json!([]));
    assert_eq!(count(&pool, "activity").await, 4);
    common::drop_test_db(pool).await;
}

/// The second says what the first has made, not that there was nothing.
#[tokio::test]
async fn two_who_set_the_first_limits_of_a_group_take_turns() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let mut first = pool.begin().await.unwrap();
    let holder = process_id(&mut first).await;
    limits::find_group_for_update(&mut first, "developers")
        .await
        .unwrap();
    sqlx::query("INSERT INTO group_limits VALUES ('developers', NULL, 1, 1, 1, 1, NULL)")
        .execute(&mut *first)
        .await
        .unwrap();
    let second = tokio::spawn(async move {
        put(&admin, &of_group("developers"), unnamed(usual())).await;
    });
    wait_for_blocked(&pool, holder, 1).await;
    first.commit().await.unwrap();
    second.await.unwrap();
    let old: Value = sqlx::query_scalar("SELECT detail -> 'old' FROM activity")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(old["max_systems"], 1, "{old}");
    common::drop_test_db(pool).await;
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
