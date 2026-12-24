//! Which machine a connection comes from, and how it came to be that.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{TimeDelta, Utc};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use triple_c_web::routes::{router, ConnectLimit};
use triple_c_web::serve::serve;
use triple_c_web::systems::{self, CredentialId, Presented, State, SystemId};
use triple_c_web::AppState;

mod common;

use common::enrol::{
    add_system, authenticate, authenticate_at, connect, connect_with, enrol, new_credential,
    new_token, upgrade_headers, with_credential, with_token, ADMITTED,
};
use common::sign_in::{count, entries};
use common::{add_user, process_id, send, wait_for_blocked, Reply, COOKIE, ORIGIN};

const HOME: &str = "192.0.2.7";

/// The states of a system's credentials, oldest first.
async fn states(pool: &PgPool, system: SystemId) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM credentials WHERE system_id = $1 ORDER BY created_at")
        .bind(system.0)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn activate(pool: &PgPool, credential: CredentialId) -> bool {
    let mut tx = pool.begin().await.unwrap();
    let activated = systems::activate(&mut tx, credential).await.unwrap();
    tx.commit().await.unwrap();
    activated
}

async fn revoke_all(pool: &PgPool, system: SystemId) {
    let mut tx = pool.begin().await.unwrap();
    systems::revoke_all(&mut tx, system).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn token_works_once() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let token = new_token(&pool, system).await;
    let credential = new_credential();
    // Before the token is used, the credential is nothing.
    assert_eq!(
        authenticate(&pool, &with_credential(&credential)).await,
        None
    );

    let router = router(common::state(pool.clone()));
    let reply = connect(&router, HOME, &with_token(&token, &credential)).await;

    assert_eq!(reply.status, ADMITTED);
    let found = authenticate(&pool, &with_credential(&credential)).await;
    let (found, _, state) = found.unwrap();
    assert_eq!((found, state), (system, State::Active));
    // Not for a second machine.
    let second = new_credential();
    let refused = authenticate(&pool, &with_token(&token, &second)).await;
    assert_eq!(refused, None);
    assert_eq!(authenticate(&pool, &with_credential(&second)).await, None);
    assert_eq!(states(&pool, system).await, ["active"]);
    assert!(states(&pool, other).await.is_empty());

    let entries = entries(&pool).await;
    let [entry] = &entries[..] else {
        panic!("{entries:?}")
    };
    assert_eq!((&*entry.action, &*entry.result), ("enrol", "ok"));
    assert_eq!((entry.actor_id, &*entry.actor_label), (None, "connector"));
    assert_eq!(entry.address.as_deref(), Some(HOME));
    assert_eq!(entry.target_kind.as_deref(), Some("system"));
    assert_eq!(entry.target_id, Some(system.0));
    assert_eq!(entry.target_label.as_deref(), Some("box"));
    assert_eq!(entry.detail, json!({ "credential": "active" }));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn lost_answer_can_be_repeated_with_the_same_credential() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let authorization = with_token(&new_token(&pool, system).await, &new_credential());

    let first = authenticate(&pool, &authorization).await;
    let again = authenticate(&pool, &authorization).await;

    assert!(first.is_some());
    assert_eq!(first, again);
    assert_eq!(count(&pool, "credentials").await, 1);
    assert_eq!(count(&pool, "activity").await, 1);
    // Until it expires; the credential itself does not.
    let later = Utc::now() + TimeDelta::minutes(31);
    assert_eq!(authenticate_at(&pool, &authorization, later).await, None);
    let (_, credential) = authorization.split_once('.').unwrap();
    let found = authenticate_at(&pool, &with_credential(credential), later).await;
    assert_eq!(found, first);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn spent_token_with_another_credential_is_refused() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let token = new_token(&pool, system).await;
    let credential = new_credential();
    let first = authenticate(&pool, &with_token(&token, &credential)).await;
    let (others, ..) = enrol(&pool, other).await;

    // Also not with one that another system has.
    for wrong in [&new_credential(), &others] {
        assert_eq!(authenticate(&pool, &with_token(&token, wrong)).await, None);
    }

    // The first one still works.
    let again = authenticate(&pool, &with_token(&token, &credential)).await;
    assert_eq!(again, first);
    assert_eq!(states(&pool, system).await, ["active"]);

    common::drop_test_db(pool).await;
}

/// Whoever has two tokens cannot make one credential stand for two systems.
#[tokio::test]
async fn a_credential_names_one_system() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let (credential, id, _) = enrol(&pool, system).await;
    let token = new_token(&pool, other).await;

    let refused = authenticate(&pool, &with_token(&token, &credential)).await;

    assert_eq!(refused, None);
    let found = authenticate(&pool, &with_credential(&credential)).await;
    assert_eq!(found, Some((system, id, State::Active)));
    // The token was not spent on it.
    let found = authenticate(&pool, &with_token(&token, &new_credential())).await;
    assert_eq!(found.unwrap().0, other);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn token_expires_after_30_minutes() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let before = Utc::now();
    let token = new_token(&pool, system).await;
    let after = Utc::now();
    let authorization = with_token(&token, &new_credential());

    let late = after + TimeDelta::minutes(30);
    assert_eq!(authenticate_at(&pool, &authorization, late).await, None);
    assert_eq!(count(&pool, "credentials").await, 0);
    let in_time = before + TimeDelta::minutes(30) - TimeDelta::milliseconds(1);
    let found = authenticate_at(&pool, &authorization, in_time).await;
    assert!(found.is_some());

    common::drop_test_db(pool).await;
}

/// Nor does an expired token make anybody wait.
#[tokio::test]
async fn an_expired_token_locks_nothing() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let authorization = with_token(&new_token(&pool, system).await, &new_credential());
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users FOR UPDATE")
        .execute(&mut *hold)
        .await
        .unwrap();

    let late = Utc::now() + TimeDelta::minutes(31);
    let found = authenticate_at(&pool, &authorization, late);
    let found = tokio::time::timeout(Duration::from_secs(20), found).await;

    assert_eq!(found.expect("it waited for a lock"), None);
    drop(hold);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn new_token_cancels_the_old() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let old = new_token(&pool, system).await;
    let others = new_token(&pool, other).await;

    let new = new_token(&pool, system).await;

    let refused = authenticate(&pool, &with_token(&old, &new_credential())).await;
    assert_eq!(refused, None);
    let spent = with_token(&new, &new_credential());
    assert!(authenticate(&pool, &spent).await.is_some());
    let found = authenticate(&pool, &with_token(&others, &new_credential())).await;
    assert_eq!(found.unwrap().0, other);
    // A spent one is left, for a machine whose answer was lost.
    new_token(&pool, system).await;
    assert!(authenticate(&pool, &spent).await.is_some());

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn second_credential_waits_for_activation() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (first, first_id, state) = enrol(&pool, system).await;
    assert_eq!(state, State::Active);

    let (second, second_id, state) = enrol(&pool, system).await;

    assert_eq!(state, State::Pending);
    let found = authenticate(&pool, &with_credential(&second)).await;
    assert_eq!(found, Some((system, second_id, State::Pending)));
    let found = authenticate(&pool, &with_credential(&first)).await;
    assert_eq!(found, Some((system, first_id, State::Active)));
    let entries = entries(&pool).await;
    assert_eq!(entries[1].detail, json!({ "credential": "pending" }));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn activation_revokes_the_previous_and_all_others() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let (first, first_id, _) = enrol(&pool, system).await;
    let (second, second_id, _) = enrol(&pool, system).await;
    // Left over from other attempts to replace the machine.
    let (third, third_id, _) = enrol(&pool, system).await;
    let unused = with_token(&new_token(&pool, system).await, &new_credential());
    let (others, ..) = enrol(&pool, other).await;
    let others_unused = with_token(&new_token(&pool, other).await, &new_credential());

    assert!(activate(&pool, second_id).await);

    for refused in [&with_credential(&first), &with_credential(&third), &unused] {
        assert_eq!(authenticate(&pool, refused).await, None);
    }
    assert!(authenticate(&pool, &others_unused).await.is_some());
    let found = authenticate(&pool, &with_credential(&second)).await;
    assert_eq!(found, Some((system, second_id, State::Active)));
    let found = authenticate(&pool, &with_credential(&others)).await;
    assert_eq!(found.unwrap().2, State::Active);
    // Again changes nothing, and what was revoked does not come back.
    assert!(activate(&pool, second_id).await);
    assert!(!activate(&pool, first_id).await);
    assert!(!activate(&pool, third_id).await);
    let states = states(&pool, system).await;
    assert_eq!(states, ["revoked", "active", "revoked"]);

    common::drop_test_db(pool).await;
}

/// Holds the system's row, so that `count` things that need it are surely
/// under way at once, and lets go of it.
macro_rules! at_once {
    ($pool:expr, $system:expr, $($task:expr),+) => {{
        let mut hold = $pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM systems WHERE id = $1 FOR UPDATE")
            .bind($system.0)
            .execute(&mut *hold)
            .await
            .unwrap();
        let holder = process_id(&mut hold).await;
        let mut waiting = 0;
        let tasks = ($({
            let task = tokio::spawn($task);
            waiting += 1;
            wait_for_blocked($pool, holder, waiting).await;
            task
        }),+);
        hold.commit().await.unwrap();
        tasks
    }};
}

#[tokio::test]
async fn two_simultaneous_enrolments_give_one_credential() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let token = new_token(&pool, system).await;
    let attempt = |credential: String| {
        let (pool, authorization) = (pool.clone(), with_token(&token, &credential));
        async move { authenticate(&pool, &authorization).await }
    };

    let (one, two) = at_once!(
        &pool,
        system,
        attempt(new_credential()),
        attempt(new_credential())
    );

    let found = [one.await.unwrap(), two.await.unwrap()];
    assert_eq!(found.iter().flatten().count(), 1, "{found:?}");
    assert_eq!(states(&pool, system).await, ["active"]);

    // One machine that tries twice at once gets the same answer twice.
    revoke_all(&pool, system).await;
    let token = new_token(&pool, system).await;
    let credential = new_credential();
    let attempt = || {
        let (pool, authorization) = (pool.clone(), with_token(&token, &credential));
        async move { authenticate(&pool, &authorization).await }
    };
    let (one, two) = at_once!(&pool, system, attempt(), attempt());
    let one = one.await.unwrap();
    assert!(one.is_some());
    assert_eq!(two.await.unwrap(), one);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn two_simultaneous_activations_leave_one_active() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    enrol(&pool, system).await;
    let (_, second, _) = enrol(&pool, system).await;
    let (_, third, _) = enrol(&pool, system).await;
    let attempt = |credential| {
        let pool = pool.clone();
        async move { activate(&pool, credential).await }
    };

    let (one, two) = at_once!(&pool, system, attempt(second), attempt(third));

    // The first one revoked the second's.
    assert!(one.await.unwrap() && !two.await.unwrap());
    let mut states = states(&pool, system).await;
    states.sort();
    assert_eq!(states, ["active", "revoked", "revoked"]);

    common::drop_test_db(pool).await;
}

/// In whichever order they come.
#[tokio::test]
async fn revocation_wins_over_an_enrolment_or_activation_at_the_same_time() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;

    for revoke_first in [true, false] {
        enrol(&pool, system).await;
        let (_, pending, _) = enrol(&pool, system).await;
        let credential = new_credential();
        let authorization = with_token(&new_token(&pool, system).await, &credential);
        let revoke = {
            let pool = pool.clone();
            async move { revoke_all(&pool, system).await }
        };
        let change = {
            let (pool, authorization) = (pool.clone(), authorization.clone());
            async move {
                authenticate(&pool, &authorization).await;
                activate(&pool, pending).await;
            }
        };
        if revoke_first {
            let (one, two) = at_once!(&pool, system, revoke, change);
            one.await.unwrap();
            two.await.unwrap();
        } else {
            let (one, two) = at_once!(&pool, system, change, revoke);
            two.await.unwrap();
            one.await.unwrap();
        }
        for authorization in [&authorization, &with_credential(&credential)] {
            assert_eq!(authenticate(&pool, authorization).await, None);
        }
        let states = states(&pool, system).await;
        assert!(states.iter().all(|state| state == "revoked"), "{states:?}");
    }

    common::drop_test_db(pool).await;
}

/// The enrolment has done all but commit when the revocation arrives.
#[tokio::test]
async fn revocation_catches_an_enrolment_that_is_almost_done() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let credential = new_credential();
    let authorization = with_token(&new_token(&pool, system).await, &credential);
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE activity IN EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let enrolment = {
        let pool = pool.clone();
        tokio::spawn(async move { authenticate(&pool, &authorization).await })
    };
    wait_for_blocked(&pool, holder, 1).await;
    let revocation = {
        let pool = pool.clone();
        tokio::spawn(async move { revoke_all(&pool, system).await })
    };
    wait_for_blocked(&pool, holder, 2).await;
    hold.commit().await.unwrap();

    assert!(enrolment.await.unwrap().is_some());
    revocation.await.unwrap();
    assert_eq!(states(&pool, system).await, ["revoked"]);
    let refused = authenticate(&pool, &with_credential(&credential)).await;
    assert_eq!(refused, None);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn revoked_credential_is_refused() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let token = new_token(&pool, system).await;
    let first = new_credential();
    authenticate(&pool, &with_token(&token, &first)).await;
    let (second, second_id, _) = enrol(&pool, system).await;
    let unused = new_token(&pool, system).await;
    let (others, ..) = enrol(&pool, other).await;

    revoke_all(&pool, system).await;

    for refused in [
        with_credential(&first),
        with_credential(&second),
        // The token it was made with does not bring it back.
        with_token(&token, &first),
        with_token(&unused, &new_credential()),
    ] {
        assert_eq!(authenticate(&pool, &refused).await, None);
    }
    assert!(!activate(&pool, second_id).await);
    assert!(authenticate(&pool, &with_credential(&others))
        .await
        .is_some());
    // A new token starts afresh.
    assert_eq!(enrol(&pool, system).await.2, State::Active);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn blocked_owner_keeps_their_machines_out() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let used = with_credential(&credential);
    let spent = with_token(&new_token(&pool, system).await, &new_credential());
    assert!(authenticate(&pool, &spent).await.is_some());
    let unused = with_token(&new_token(&pool, system).await, &new_credential());
    let set_blocked = async |blocked: bool| {
        sqlx::query("UPDATE users SET blocked = $1")
            .bind(blocked)
            .execute(&pool)
            .await
            .unwrap();
    };

    set_blocked(true).await;
    for authorization in [&used, &spent, &unused] {
        assert_eq!(authenticate(&pool, authorization).await, None);
    }
    assert_eq!(states(&pool, system).await, ["active", "pending"]);

    set_blocked(false).await;
    for authorization in [&used, &spent, &unused] {
        assert!(authenticate(&pool, authorization).await.is_some());
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn refusals_look_alike() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let bobs = add_system(&pool, bob, "box").await;
    let gone = add_system(&pool, ann, "gone").await;

    let spent = new_token(&pool, system).await;
    let (credential, revoked) = (new_credential(), enrol(&pool, gone).await.0);
    let first = authenticate(&pool, &with_token(&spent, &credential)).await;
    assert!(first.is_some());
    revoke_all(&pool, gone).await;
    let expired = new_token(&pool, gone).await;
    sqlx::query("UPDATE enrolments SET expires_at = now() WHERE system_id = $1")
        .bind(gone.0)
        .execute(&pool)
        .await
        .unwrap();
    let blocked = enrol(&pool, bobs).await.0;
    let blocked_token = new_token(&pool, bobs).await;
    sqlx::query("UPDATE users SET blocked = true WHERE id = $1")
        .bind(bob)
        .execute(&pool)
        .await
        .unwrap();

    let (unknown, short) = (new_credential(), &credential[1..]);
    let one = |value: String| vec![(header::AUTHORIZATION, value)];
    let good = with_credential(&credential);
    let mut replies: Vec<(String, Reply)> = Vec::new();
    for headers in [
        vec![],
        one(String::new()),
        one("Triple-C".into()),
        one(credential.clone()),
        one(format!("Bearer {credential}")),
        one(format!("Triple-C  {credential}")),
        one(with_credential(short)),
        one(with_credential(&format!("{credential}="))),
        one(with_credential(&unknown)),
        one(with_credential(&spent)),
        one(with_credential(&format!("{spent}.{credential}"))),
        one(format!("Triple-C-Enrol {credential}")),
        one(with_token(&unknown, &credential)),
        one(with_token(&spent, &unknown)),
        one(with_token(&spent, short)),
        one(with_token(&expired, &unknown)),
        one(with_credential(&revoked)),
        one(with_credential(&blocked)),
        one(with_token(&blocked_token, &unknown)),
        vec![
            (header::AUTHORIZATION, good.clone()),
            (header::AUTHORIZATION, good.clone()),
        ],
        vec![
            (header::AUTHORIZATION, good.clone()),
            (header::ORIGIN, ORIGIN.into()),
        ],
        vec![
            (header::AUTHORIZATION, good.clone()),
            (header::COOKIE, "a=1".into()),
        ],
    ] {
        let case = format!("{headers:?}");
        let mut map = upgrade_headers();
        for (name, value) in headers {
            map.append(name, value.parse().unwrap());
        }
        replies.push((case, connect_with(&router, HOME, map).await));
    }

    let (_, expected) = &replies[0];
    assert_eq!(expected.status, StatusCode::UNAUTHORIZED);
    for (case, reply) in &replies {
        assert_eq!(reply.status, expected.status, "{case}");
        assert_eq!(reply.headers, expected.headers, "{case}");
        assert_eq!(reply.body, expected.body, "{case}");
    }
    assert_eq!(connect(&router, HOME, &good).await.status, ADMITTED);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn browser_requests_are_refused() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let cookie = format!("{COOKIE}=x");
    let mut requests = 0;

    // More often than an address may fail: any page can make a visitor's
    // browser do this, which must not keep out the machines beside it.
    for _ in 0..10 {
        for (name, value) in [
            ("origin", ORIGIN),
            ("origin", "null"),
            ("origin", ""),
            ("cookie", &*cookie),
            ("cookie", ""),
        ] {
            let mut headers = upgrade_headers();
            headers.insert(
                "authorization",
                with_credential(&credential).parse().unwrap(),
            );
            headers.insert(name, value.parse().unwrap());
            let reply = connect_with(&router, HOME, headers).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{name}: {value}");
            requests += 1;
        }
        // An image on such a page has neither header.
        let reply = connect_with(&router, HOME, HeaderMap::new()).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }
    assert!(requests > 30);
    let reply = connect(&router, HOME, &with_credential(&credential)).await;
    assert_eq!(reply.status, ADMITTED);

    common::drop_test_db(pool).await;
}

fn assert_too_many(reply: &Reply, wait: std::ops::RangeInclusive<u64>, case: &str) {
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{case}");
    let seconds = reply.headers[header::RETRY_AFTER].to_str().unwrap();
    assert!(
        wait.contains(&seconds.parse().unwrap()),
        "{case}: {seconds}"
    );
}

#[tokio::test]
async fn failures_are_limited_per_address_and_successes_are_not() {
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    state.connect_limit = Arc::new(ConnectLimit::new(1000, 1000, 32));
    let router = router(state);
    let owner = add_user(&pool, "ann", false, &[]).await;
    let mut good = Vec::new();
    for number in 0..6 {
        let system = add_system(&pool, owner, &number.to_string()).await;
        good.push(with_credential(&enrol(&pool, system).await.0));
    }
    let status = async |address: &str, authorization: &str| {
        connect(&router, address, authorization).await.status
    };

    // A home with many systems, before its failures.
    for attempt in 0..40 {
        assert_eq!(status(HOME, &good[attempt % 4]).await, ADMITTED);
    }
    for attempt in 0..30 {
        // A malformed one is a failure too.
        let wrong = match attempt % 2 {
            0 => with_credential(&new_credential()),
            _ => "Triple-C nonsense".into(),
        };
        assert_eq!(status(HOME, &wrong).await, StatusCode::UNAUTHORIZED);
    }
    // The service has not seen this one yet.
    for authorization in [&good[4], &with_credential(&new_credential())] {
        let reply = connect(&router, HOME, authorization).await;
        assert_too_many(&reply, 590..=600, "over the limit");
    }
    assert_eq!(status("192.0.2.8", &good[4]).await, ADMITTED);

    // An IPv6 address counts by its /64.
    for host in 1..=30 {
        let address = format!("2001:db8:0:1::{host:x}");
        let wrong = with_credential(&new_credential());
        assert_eq!(status(&address, &wrong).await, StatusCode::UNAUTHORIZED);
    }
    let beside = status("2001:db8:0:1:ffff::1", &good[5]).await;
    assert_eq!(beside, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(status("2001:db8:0:2::1", &good[5]).await, ADMITTED);

    common::drop_test_db(pool).await;
}

/// Its neighbours may be machines that were disconnected, which go on trying.
#[tokio::test]
async fn a_machine_that_was_let_in_does_not_pay_for_its_neighbours() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let good = with_credential(&enrol(&pool, system).await.0);
    assert_eq!(connect(&router, HOME, &good).await.status, ADMITTED);
    for _ in 0..30 {
        let wrong = with_credential(&new_credential());
        connect(&router, HOME, &wrong).await;
    }
    let wrong = with_credential(&new_credential());
    assert_too_many(&connect(&router, HOME, &wrong).await, 590..=600, "wrong");

    assert_eq!(connect(&router, HOME, &good).await.status, ADMITTED);

    // Until it is one of them.
    revoke_all(&pool, system).await;
    let reply = connect(&router, HOME, &good).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_too_many(&connect(&router, HOME, &good).await, 590..=600, "revoked");
    common::drop_test_db(pool).await;
}

/// Otherwise one machine could use up what all have together.
#[tokio::test]
async fn a_credential_may_be_tried_10_times_a_minute() {
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    // Room for one more.
    state.connect_limit = Arc::new(ConnectLimit::new(0, 11, 32));
    let router = router(state);
    let owner = add_user(&pool, "ann", false, &[]).await;
    let mut good = Vec::new();
    for name in ["busy", "other"] {
        let system = add_system(&pool, owner, name).await;
        good.push(with_credential(&enrol(&pool, system).await.0));
    }

    for _ in 0..10 {
        assert_eq!(connect(&router, HOME, &good[0]).await.status, ADMITTED);
    }
    for address in [HOME, "192.0.2.8"] {
        for _ in 0..50 {
            let reply = connect(&router, address, &good[0]).await;
            assert_too_many(&reply, 40..=60, "the eleventh");
        }
    }

    assert_eq!(connect(&router, HOME, &good[1]).await.status, ADMITTED);
    common::drop_test_db(pool).await;
}

/// Needs no database, which is the point.
#[tokio::test]
async fn a_request_over_the_limit_costs_nothing() {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap();
    let mut state = common::state(pool);
    state.connect_limit = Arc::new(ConnectLimit::new(0, 40, 32));
    let router = router(state);
    let attempt = async || connect(&router, HOME, &with_credential(&new_credential())).await;

    // The service's own trouble is not the machine's failure: more than 30.
    for _ in 0..40 {
        assert_eq!(attempt().await.status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let reply = attempt().await;
    assert_too_many(&reply, 1..=1, "after the burst");
    // People sign in all the same.
    let client = common::Client::anonymous(&router);
    let reply = client.get("/auth/callback").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn only_so_many_are_in_progress_at_once() {
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    state.connect_limit = Arc::new(ConnectLimit::new(1000, 1000, 1));
    let router = router(state);
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let good = with_credential(&enrol(&pool, system).await.0);
    let enrolment = with_token(&new_token(&pool, system).await, &new_credential());

    let attempt = {
        let router = router.clone();
        async move { connect(&router, HOME, &enrolment).await.status }
    };
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM systems FOR UPDATE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;
    let first = tokio::spawn(attempt);
    wait_for_blocked(&pool, holder, 1).await;
    let reply = connect(&router, HOME, &good).await;
    assert_too_many(&reply, 1..=1, "a second one");
    hold.commit().await.unwrap();

    assert_eq!(first.await.unwrap(), ADMITTED);
    assert_eq!(connect(&router, HOME, &good).await.status, ADMITTED);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn only_hashes_are_stored() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let token = new_token(&pool, system).await;
    let credential = new_credential();
    let authorization = with_token(&token, &credential);
    let reply = connect(&router, HOME, &authorization).await;
    assert_eq!(reply.status, ADMITTED);

    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut rows: Vec<String> = Vec::new();
    for table in ["systems", "enrolments", "credentials", "activity"] {
        let query = format!("SELECT row_to_json(t)::text FROM {table} t");
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "{table}");
        rows.extend(found);
    }
    let shown = format!(
        "{rows:?} {} {:?} {:?}",
        reply.text(),
        reply.headers,
        Presented::parse(&authorization)
    );
    for secret in [&token, &credential] {
        let bytes = URL_SAFE_NO_PAD.decode(secret).unwrap();
        assert_eq!(bytes.len(), 32);
        for form in [secret.clone(), hex(secret.as_bytes()), hex(&bytes)] {
            assert!(!shown.contains(&form), "{shown}");
        }
    }
    // What is stored does not work in place of what it was made from.
    for query in [
        "SELECT hash FROM credentials",
        "SELECT token_hash FROM enrolments",
    ] {
        let stored: Vec<u8> = sqlx::query_scalar(query).fetch_one(&pool).await.unwrap();
        assert!(shown.contains(&hex(&stored)), "hex is not how rows show");
        let stolen = URL_SAFE_NO_PAD.encode(&stored);
        for refused in [
            with_credential(&stolen),
            with_token(&stolen, &new_credential()),
        ] {
            assert_eq!(authenticate(&pool, &refused).await, None);
        }
    }

    common::drop_test_db(pool).await;
}

/// Only a WebSocket can become a connection.
#[tokio::test]
async fn a_plain_request_spends_no_token() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let authorization = with_token(&new_token(&pool, system).await, &new_credential());
    let mut whole = upgrade_headers();
    whole.insert(header::AUTHORIZATION, authorization.parse().unwrap());

    let mut head = Request::head("/connect").body(Body::empty()).unwrap();
    *head.headers_mut() = whole.clone();
    let reply = send(&router, head).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "HEAD");
    for (name, wrong) in [
        (header::UPGRADE, "h2c"),
        (header::CONNECTION, "close"),
        (header::SEC_WEBSOCKET_VERSION, "12"),
        (header::SEC_WEBSOCKET_KEY, ""),
    ] {
        let mut headers = whole.clone();
        headers.remove(&name);
        let reply = connect_with(&router, HOME, headers.clone()).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "no {name}");
        if !wrong.is_empty() {
            headers.insert(&name, wrong.parse().unwrap());
            let reply = connect_with(&router, HOME, headers).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{name}: {wrong}");
        }
    }
    assert_eq!(count(&pool, "credentials").await, 0);
    assert_eq!(count(&pool, "activity").await, 0);

    assert_eq!(connect_with(&router, HOME, whole).await.status, ADMITTED);

    common::drop_test_db(pool).await;
}

/// The service on a port of its own, behind a proxy on this machine.
async fn served(state: AppState) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(serve(
        listener,
        router(state),
        std::future::pending(),
        std::future::ready(()),
        Duration::from_secs(60),
        Duration::ZERO,
    ));
    (address, server)
}

/// Sends a whole request for a connection, forwarded for `from`.
async fn call(service: SocketAddr, from: &str, authorization: &str) -> TcpStream {
    let mut stream = TcpStream::connect(service).await.unwrap();
    let request = format!(
        "GET /connect HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nX-Forwarded-For: {from}\r\n\
         Authorization: {authorization}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

/// The status of the answer.
async fn status_of(mut stream: TcpStream) -> String {
    let mut start = [0; 12];
    let read = stream.read_exact(&mut start);
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .expect("there was no answer")
        .unwrap();
    String::from_utf8_lossy(&start).into_owned()
}

/// Makes these attempts and hangs up on all of them before any is answered.
async fn hang_up_on(pool: &PgPool, service: SocketAddr, from: &str, attempts: &[String]) {
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credentials IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let mut streams = Vec::new();
    for authorization in attempts {
        streams.push(call(service, from, authorization).await);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(streams);
    // For the service to notice.
    tokio::time::sleep(Duration::from_millis(200)).await;
    hold.commit().await.unwrap();
}

async fn until(what: &str, mut is_so: impl AsyncFnMut() -> bool) {
    let waiting = async {
        while !is_so().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), waiting).await;
    waited.unwrap_or_else(|_| panic!("not in time: {what}"));
}

#[tokio::test]
async fn hanging_up_early_hides_no_failure() {
    let pool = common::test_db().await;
    let state = common::state_with(pool.clone(), &[("TCW_TRUSTED_PROXIES", "127.0.0.1/32")]);
    let refused = state.refused_connections.clone();
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let good = with_credential(&enrol(&pool, system).await.0);
    let (service, server) = served(state).await;

    let bad: Vec<_> = (0..31)
        .map(|_| with_credential(&new_credential()))
        .collect();
    hang_up_on(&pool, service, HOME, &bad).await;
    until("all are counted", async || {
        refused.load(Ordering::Relaxed) == 31
    })
    .await;

    let status = status_of(call(service, HOME, &good).await).await;
    assert_eq!(status, "HTTP/1.1 429");
    let status = status_of(call(service, "192.0.2.8", &good).await).await;
    assert_eq!(status, "HTTP/1.1 101");
    server.abort();

    common::drop_test_db(pool).await;
}

/// A home whose link comes and goes.
#[tokio::test]
async fn hanging_up_early_is_no_failure_of_a_good_machine() {
    let pool = common::test_db().await;
    let state = common::state_with(pool.clone(), &[("TCW_TRUSTED_PROXIES", "127.0.0.1/32")]);
    let refused = state.refused_connections.clone();
    let owner = add_user(&pool, "ann", false, &[]).await;
    let mut good = Vec::new();
    for number in 0..40 {
        let system = add_system(&pool, owner, &number.to_string()).await;
        good.push(with_credential(&enrol(&pool, system).await.0));
    }
    sqlx::query("UPDATE credentials SET last_seen_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let (service, server) = served(state).await;

    // Two rounds: 32 at once is the most.
    for (round, attempts) in good.chunks(20).enumerate() {
        hang_up_on(&pool, service, HOME, attempts).await;
        // Each was seen through to its end.
        until("all were let in", async || {
            let seen: i64 = sqlx::query_scalar("SELECT count(last_seen_at) FROM credentials")
                .fetch_one(&pool)
                .await
                .unwrap();
            seen == 20 * (round as i64 + 1)
        })
        .await;
    }

    let status = status_of(call(service, HOME, &good[0]).await).await;
    assert_eq!(status, "HTTP/1.1 101");
    assert_eq!(refused.load(Ordering::Relaxed), 0);
    server.abort();

    common::drop_test_db(pool).await;
}

/// The machine that a system has stays in, and nobody else.
#[tokio::test]
async fn pending_machines_are_shut_out_without_the_active_one() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let other = add_system(&pool, owner, "other").await;
    let (first, active, _) = enrol(&pool, system).await;
    let (second, pending, _) = enrol(&pool, system).await;
    enrol(&pool, other).await;
    enrol(&pool, other).await;
    let (unused, others) = (
        new_token(&pool, system).await,
        new_token(&pool, other).await,
    );

    let mut tx = pool.begin().await.unwrap();
    let revoked = systems::revoke_pending(&mut tx, system).await.unwrap();
    assert_eq!(revoked, [pending]);
    let revoked = systems::revoke_pending(&mut tx, system).await.unwrap();
    assert_eq!(revoked, []);
    tx.commit().await.unwrap();

    assert_eq!(states(&pool, system).await, ["active", "revoked"]);
    assert_eq!(states(&pool, other).await, ["active", "pending"]);
    let good = authenticate(&pool, &with_credential(&first)).await;
    assert_eq!(good, Some((system, active, State::Active)));
    assert_eq!(authenticate(&pool, &with_credential(&second)).await, None);
    let late = with_token(&unused, &new_credential());
    assert_eq!(authenticate(&pool, &late).await, None);
    let late = with_token(&others, &new_credential());
    assert!(authenticate(&pool, &late).await.is_some());

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn one_credential_is_revoked_without_the_others() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (_, active, _) = enrol(&pool, system).await;
    let (_, pending, _) = enrol(&pool, system).await;
    let revoke = async |credential| {
        let mut tx = pool.begin().await.unwrap();
        systems::revoke(&mut tx, credential).await.unwrap();
        tx.commit().await.unwrap();
    };
    revoke(CredentialId(uuid::Uuid::new_v4())).await;
    revoke(pending).await;
    assert_eq!(states(&pool, system).await, ["active", "revoked"]);
    // It does not come back.
    assert!(!activate(&pool, pending).await);
    revoke(active).await;
    assert_eq!(states(&pool, system).await, ["revoked", "revoked"]);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn it_is_known_whether_a_system_was_shut_out_since() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let is_let_in = async |active| {
        let is = systems::is_let_in(&pool, system, active).await;
        is.unwrap()
    };
    // Without a machine a token says so, also one that was used or replaced.
    assert!(!is_let_in(None).await);
    new_token(&pool, system).await;
    assert!(is_let_in(None).await);
    let (_, active, _) = enrol(&pool, system).await;
    assert!(is_let_in(None).await && is_let_in(Some(active)).await);
    let (_, pending, _) = enrol(&pool, system).await;
    assert!(!is_let_in(Some(pending)).await);
    revoke_all(&pool, system).await;
    assert!(!is_let_in(None).await && !is_let_in(Some(active)).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_machine_gets_a_websocket() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let authorization = with_token(&new_token(&pool, system).await, &new_credential());
    let (service, server) = served(common::state(pool.clone())).await;

    // The proxy is not trusted here.
    let status = status_of(call(service, HOME, &authorization).await).await;

    assert_eq!(status, "HTTP/1.1 101");
    assert_eq!(states(&pool, system).await, ["active"]);
    let entries = entries(&pool).await;
    assert_eq!(entries[0].address.as_deref(), Some("127.0.0.1"));
    server.abort();

    common::drop_test_db(pool).await;
}
