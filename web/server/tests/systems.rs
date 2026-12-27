//! Whose systems are whose, and what their owner sees and does.

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use triple_c_web::auth::session;
use triple_c_web::error::ApiError;
use triple_c_web::routes::router;
use triple_c_web::systems::{self, State, SystemId};
use uuid::Uuid;

mod common;

use common::enrol::{
    add_system, authenticate, authenticate_at, enrol, new_credential, new_token, with_credential,
    with_token,
};
use common::sign_in::{count, entries};
use common::{add_user, process_id, wait_for_blocked, Client};

#[tokio::test]
async fn others_systems_are_404_also_for_admins() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &["staff"]).await;
    let bob = add_user(&pool, "bob", false, &["staff"]).await;
    let root = add_user(&pool, "root", true, &["staff"]).await;
    let system = add_system(&pool, ann, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let path = format!("/api/systems/{}/disconnect", system.0);

    for (other, name) in [(bob, "another user"), (root, "an admin")] {
        let client = Client::signed_in(&router, &pool, other).await;
        assert_eq!(client.get("/api/systems").await.json(), json!([]), "{name}");
        let theirs = client.send(Method::POST, &path, None).await;
        let missing = format!("/api/systems/{}/disconnect", Uuid::new_v4());
        let missing = client.send(Method::POST, &missing, None).await;
        assert_eq!(theirs.status, StatusCode::NOT_FOUND, "{name}");
        assert_eq!(theirs.body, missing.body, "{name}");

        let token = session::create(&pool, other, Utc::now()).await.unwrap();
        let user = session::lookup(&pool, &token, TimeDelta::hours(24), Utc::now())
            .await
            .unwrap()
            .unwrap();
        let found = systems::find(&pool, &user, system).await;
        assert!(matches!(found, Err(ApiError::NotFound)), "{name}");
    }
    let found = authenticate(&pool, &with_credential(&credential)).await;
    assert!(found.is_some());
    // Nothing but the enrolment.
    assert_eq!(count(&pool, "activity").await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn owners_see_their_systems_by_name() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let new = add_system(&pool, ann, "new").await;
    let old = add_system(&pool, ann, "box").await;
    add_system(&pool, bob, "box").await;
    let (credential, ..) = enrol(&pool, old).await;
    let client = Client::signed_in(&router, &pool, ann).await;
    let last_seen = async || {
        let seen = client.get("/api/systems").await.json()[0]["last_seen"].clone();
        let seen = DateTime::parse_from_rfc3339(seen.as_str().unwrap()).unwrap();
        seen.to_utc()
    };

    let first = last_seen().await;
    assert!((Utc::now() - first).abs() < TimeDelta::seconds(30));
    // Without a machine of the service's there is nothing to say about one.
    let system = |id: SystemId, name: &str, last_seen: Value| {
        json!({
            "id": id.0, "name": name, "state": "unreachable", "connected": false, "shut": null,
            "last_seen": last_seen, "is_shut_out": false, "is_lost": false, "size": null, "backend": null,
            "platform": null, "created_at": null, "step": null, "error": null,
            "error_of": null, "doing": null, "is_between": false,
        })
    };
    let expected = json!([
        system(old, "box", json!(first.to_rfc3339())),
        system(new, "new", Value::Null),
    ]);
    let mut shown: Value = client.get("/api/systems").await.json();
    let mut one = client.get(&format!("/api/systems/{}", new.0)).await.json();
    assert!(one.as_object_mut().unwrap().remove("setup").is_some());
    let snapshots = one.as_object_mut().unwrap().remove("snapshots").unwrap();
    assert_eq!(snapshots, json!({ "max": 2, "snapshots": [] }));
    // Its owner has set it up, and updates it.
    let updates = one.as_object_mut().unwrap().remove("updates");
    assert_eq!(updates, Some(Value::Null));
    assert_eq!(one, shown[1]);
    shown[0]["last_seen"] = json!(first.to_rfc3339());
    for system in shown.as_array_mut().unwrap() {
        let created = system["created_at"].take();
        let created = DateTime::parse_from_rfc3339(created.as_str().unwrap()).unwrap();
        assert!((Utc::now() - created.to_utc()).abs() < TimeDelta::seconds(30));
    }
    assert_eq!(shown, expected);

    // Noted at most once a minute.
    for (seconds, noted) in [(59, 0), (60, 60)] {
        let at = first + TimeDelta::seconds(seconds);
        let found = authenticate_at(&pool, &with_credential(&credential), at).await;
        assert!(found.is_some());
        assert_eq!(last_seen().await - first, TimeDelta::seconds(noted));
    }

    common::drop_test_db(pool).await;
}

/// Its job and its machine are gone then, and it would look like one that is
/// not connected.
#[tokio::test]
async fn a_system_that_is_deleted_while_it_is_looked_up_is_gone() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let client = Client::signed_in(&router, &pool, root).await;
    add_system(&pool, root, "stays").await;
    for (path, status) in [
        ("/api/systems", StatusCode::OK),
        ("/api/systems/{id}", StatusCode::NOT_FOUND),
        ("/api/admin/systems", StatusCode::OK),
    ] {
        let system = add_system(&pool, root, "goes").await;
        let path = path.replace("{id}", &system.0.to_string());
        let mut tx = pool.begin().await.unwrap();
        // It has found the system by then.
        sqlx::query("LOCK TABLE jobs IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let holder = process_id(&mut tx).await;
        let (reply, ()) = tokio::join!(client.get(&path), async {
            wait_for_blocked(&pool, holder, 1).await;
            sqlx::query("DELETE FROM systems WHERE id = $1")
                .bind(system)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        });
        assert_eq!(reply.status, status, "{path}: {}", reply.text());
        if status == StatusCode::OK {
            let shown = reply.json();
            assert_eq!(shown.as_array().unwrap().len(), 1, "{path}: {shown}");
            assert_eq!(shown[0]["name"], "stays", "{path}");
        }
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_name_is_unique_per_owner() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    add_system(&pool, ann, "box").await;
    add_system(&pool, bob, "box").await;

    let mut tx = pool.begin().await.unwrap();
    let again = systems::create(&mut tx, ann, "box").await;
    drop(tx);

    let Err(ApiError::Conflict(message)) = again else {
        panic!("{again:?}")
    };
    assert_eq!(message, "there is already a system with this name");

    common::drop_test_db(pool).await;
}

/// Two people, or two tabs, that change the same. The second reads of the first
/// instead of undoing it.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_from_an_older_state_is_refused() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let value = json!({ "env": { "variable": "A_TOKEN", "value": "x" } });
    let secret = json!({ "scope": "user", "name": "a", "value": value });
    let secret = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
    let secret = secret.json()["id"].clone();
    for (what, one, other) in [
        (
            "secrets",
            json!({ "secret_ids": [secret] }),
            json!({ "secret_ids": [] }),
        ),
        (
            "setup",
            json!({ "repos": [], "script": "one" }),
            json!({ "repos": [], "script": "other" }),
        ),
    ] {
        let path = format!("/api/systems/{}/{what}", system.0);
        let put = async |mut body: Value, version: Value| {
            body["version"] = version;
            ann.send(Method::PUT, &path, Some(body)).await
        };
        let first = common::version(&ann, &path).await;
        let reply = put(one.clone(), first.clone()).await;
        assert!(reply.status.is_success(), "{}", reply.text());
        let state = ann.get(&path).await.json();
        assert_ne!(state["version"], first, "{what}");

        let reply = put(other.clone(), first.clone()).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{what}");
        let error = reply.json()["error"].as_str().unwrap().to_owned();
        assert!(error.contains("changed meanwhile"), "{what}: {error}");
        assert_eq!(ann.get(&path).await.json(), state, "{what}");
        let reply = ann.send(Method::PUT, &path, Some(other.clone())).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{what}");
        assert_eq!(ann.get(&path).await.json(), state, "{what}");

        // Of two at the same moment one wins.
        let version = state["version"].clone();
        let (a, b) = tokio::join!(put(other.clone(), version.clone()), put(other, version));
        let is_refused = |reply: &common::Reply| reply.status == StatusCode::CONFLICT;
        assert!(is_refused(&a) != is_refused(&b), "{what}");
    }
    common::drop_test_db(pool).await;
}

/// So that the page needs one question to follow a system.
#[tokio::test]
async fn one_system_is_shown_with_how_its_set_up_goes() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let path = format!("/api/systems/{}", system.0);
    let shown = ann.get(&path).await.json();
    let expected = json!({ "is_starting": false, "last": null });
    assert_eq!(shown["setup"], expected);
    common::drop_test_db(pool).await;
}

/// So that nobody waits for it to connect by itself.
#[tokio::test]
async fn an_owner_is_told_whether_a_system_was_shut_out() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let client = Client::signed_in(&router, &pool, ann).await;
    let shown = async || client.get("/api/systems").await.json()[0]["is_shut_out"].clone();
    assert_eq!(shown().await, false, "it was never enrolled");
    enrol(&pool, system).await;
    assert_eq!(shown().await, false, "it is enrolled");

    let path = format!("/api/systems/{}/disconnect", system.0);
    client.send(Method::POST, &path, None).await;

    assert_eq!(shown().await, true);
    new_token(&pool, system).await;
    assert_eq!(shown().await, false, "it can be enrolled again");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn disconnecting_revokes_everything_and_is_recorded() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let other = add_system(&pool, ann, "other").await;
    let (active, ..) = enrol(&pool, system).await;
    let (pending, _, state) = enrol(&pool, system).await;
    assert_eq!(state, State::Pending);
    let unused = new_token(&pool, system).await;
    let (others, ..) = enrol(&pool, other).await;
    let client = Client::signed_in(&router, &pool, ann).await;

    let path = format!("/api/systems/{}/disconnect", system.0);
    let reply = client.send(Method::POST, &path, None).await;

    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    for refused in [
        with_credential(&active),
        with_credential(&pending),
        with_token(&unused, &new_credential()),
    ] {
        assert_eq!(authenticate(&pool, &refused).await, None);
    }
    let found = authenticate(&pool, &with_credential(&others)).await;
    assert!(found.is_some());
    let entries = entries(&pool).await;
    let entry = entries.last().unwrap();
    assert_eq!(
        (&*entry.action, &*entry.result),
        ("disconnect_system", "ok")
    );
    assert_eq!(entry.actor_id, Some(ann));
    assert_eq!(entry.target_kind.as_deref(), Some("system"));
    assert_eq!(entry.target_id, Some(system.0));
    assert_eq!(entry.target_label.as_deref(), Some("box"));
    assert_eq!(entry.detail, json!({ "revoked": 2 }));
    // The system is still theirs.
    let shown = client.get("/api/systems").await.json();
    assert_eq!(shown.as_array().unwrap().len(), 2);

    common::drop_test_db(pool).await;
}
