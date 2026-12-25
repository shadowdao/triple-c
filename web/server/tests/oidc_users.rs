//! Who gets in through the provider, as what, and what a refusal takes away.

use axum::http::StatusCode;
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

mod common;

use common::provider::{Fault, Provider, ADMINS_ID, STAFF_ID};
use common::sign_in::{count, entries, refused, service, Browser};
use common::{add_user, process_id, wait_for_blocked, Client, COOKIE};

const OVERAGE: &str = "your provider sent too many groups to list; ask your admin to limit the \
                       groups sent to this application or use app roles";

#[tokio::test]
async fn second_sign_in_updates_email_and_groups_not_identity() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let first = browser.me().await;

    provider.claim("email", json!("ann.new@example.com"));
    provider.claim("groups", json!(["staff"]));
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let second = browser.me().await;

    assert_eq!(second["id"], first["id"]);
    assert_eq!(second["email"], "ann.new@example.com");
    assert_eq!(second["groups"], json!(["staff"]));
    assert_eq!(count(&pool, "users").await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn same_email_different_subject_is_a_different_user() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut first = Browser::new(&router);
    first.sign_in(&provider).await;

    provider.claim("sub", json!("somebody-else"));
    let mut second = Browser::new(&router);
    second.sign_in(&provider).await;

    let (first, second) = (first.me().await, second.me().await);
    assert_eq!(first["email"], second["email"]);
    assert_ne!(first["id"], second["id"]);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn groups_as_a_single_string() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    provider.claim("groups", json!("staff"));

    browser.sign_in(&provider).await;

    assert_eq!(browser.me().await["groups"], json!(["staff"]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn groups_only_in_userinfo() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    // Authentik with "Include claims in id_token" off.
    for claim in ["groups", "email", "name", "preferred_username"] {
        provider.claim(claim, Value::Null);
    }
    provider.behaviour().userinfo = json!({
        "groups": ["staff"],
        "email": "ann@example.com",
        "name": "Ann Example",
    });
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["groups"], json!(["staff"]));
    assert_eq!(me["label"], "ann@example.com");

    // About somebody else.
    provider.behaviour().userinfo = json!({ "sub": "somebody-else", "groups": ["staff"] });
    let status = StatusCode::BAD_REQUEST;
    let (_, why) = refused(&pool, &router, &provider, status).await;
    assert!(why.contains("userinfo"), "{why}");

    // No groups anywhere is no groups.
    provider.behaviour().userinfo = json!({});
    let (_, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;
    assert!(why.contains("TCW_ALLOWED_GROUP"), "{why}");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn malformed_groups_are_not_no_groups() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let subject = provider.behaviour().claims["sub"].clone();
    // Everyone is allowed, so "no groups" would get in.
    let open = [("TCW_ALLOWED_GROUP", ""), ("TCW_ALLOW_ALL_USERS", "true")];
    let router = service(&pool, &provider, &open);
    let mut for_admin = open.to_vec();
    for_admin.push(("TCW_ADMIN_SUBJECT", subject.as_str().unwrap()));
    let for_admin = service(&pool, &provider, &for_admin);

    for (claim, value) in [
        ("groups", json!(7)),
        ("groups", json!({ "staff": true })),
        ("groups", json!(["staff", 7])),
        ("groups", json!([["staff"]])),
        ("_claim_names", json!("groups")),
    ] {
        provider.claim(claim, value.clone());
        let status = StatusCode::BAD_REQUEST;
        let (_, why) = refused(&pool, &router, &provider, status).await;
        assert!(why.contains("not a list"), "{value}: {why}");

        // In userinfo likewise.
        provider.behaviour().claims["groups"] = Value::Null;
        provider.behaviour().claims["_claim_names"] = Value::Null;
        provider.behaviour().userinfo = json!({ claim: value });
        refused(&pool, &router, &provider, status).await;

        let mut admin = Browser::new(&for_admin);
        admin.sign_in(&provider).await;
        assert_eq!(admin.me().await["is_admin"], true);
        provider.behaviour().userinfo = json!({});
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn authentik_preset_signs_in() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    assert!(provider.issuer().ends_with('/'));
    provider.claim("groups", json!(["family", "admins"]));
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    browser.sign_in(&provider).await;

    assert_eq!(browser.me().await["is_admin"], true);
    let issuer: String = sqlx::query_scalar("SELECT issuer FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(issuer, provider.issuer());

    common::drop_test_db(pool).await;
}

/// Entra's groups are object IDs.
const ENTRA: [(&str, &str); 2] = [
    ("TCW_ALLOWED_GROUP", STAFF_ID),
    ("TCW_ADMIN_GROUP", ADMINS_ID),
];

#[tokio::test]
async fn entra_preset_signs_in_with_group_ids() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    assert!(!provider.issuer().ends_with('/'));
    let router = service(&pool, &provider, &ENTRA);
    let mut browser = Browser::new(&router);

    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["is_admin"], false);
    assert_eq!(me["groups"], json!([STAFF_ID]));
    assert_eq!(me["email"], Value::Null);

    // An app registration that is not set to send groups.
    provider.claim("groups", Value::Null);
    refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn entra_app_roles_through_the_roles_claim() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let settings = [
        ("TCW_OIDC_GROUPS_CLAIM", "roles"),
        ("TCW_ALLOWED_GROUP", "User"),
        ("TCW_ADMIN_GROUP", "Admin"),
    ];
    let router = service(&pool, &provider, &settings);
    provider.claim("roles", json!(["User", "Admin"]));
    // Too many groups do not matter to someone with roles.
    provider.claim("groups", Value::Null);
    provider.claim("_claim_names", json!({ "groups": "src1" }));

    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["is_admin"], true);
    assert_eq!(me["groups"], json!(["User", "Admin"]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn entra_group_overage_is_refused_with_its_own_message() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let subject = provider.behaviour().claims["sub"].clone();
    let mut with_subject = ENTRA.to_vec();
    with_subject.push(("TCW_ADMIN_SUBJECT", subject.as_str().unwrap()));
    let allow_all = [
        ("TCW_ALLOWED_GROUP", ""),
        ("TCW_ALLOW_ALL_USERS", "true"),
        ("TCW_ADMIN_GROUP", ADMINS_ID),
    ];
    // Groups sent in the `roles` claim (`emit_as_roles`).
    let as_roles = [ENTRA[0], ENTRA[1], ("TCW_OIDC_GROUPS_CLAIM", "roles")];
    let endpoint = "https://graph.microsoft.com/v1.0/users/x/getMemberObjects";
    provider.claim("groups", Value::Null);

    for (name, value) in [
        ("_claim_names", json!({ "groups": "src1" })),
        ("hasgroups", json!(true)),
    ] {
        provider.claim(name, value);
        provider.claim(
            "_claim_sources",
            json!({ "src1": { "endpoint": endpoint } }),
        );
        // Whether or not the person is in the admin group, which cannot be
        // known.
        for settings in [&ENTRA[..], &allow_all, &as_roles] {
            let router = service(&pool, &provider, settings);
            let status = StatusCode::FORBIDDEN;
            let (page, why) = refused(&pool, &router, &provider, status).await;
            assert!(page.contains(OVERAGE), "{page}");
            assert!(why.contains("too many groups"), "{why}");
        }

        let mut admin = Browser::new(&service(&pool, &provider, &with_subject));
        admin.sign_in(&provider).await;
        let me = admin.me().await;
        assert_eq!(me["is_admin"], true);
        assert_eq!(me["groups"], json!([]));
        provider.claim(name, Value::Null);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn missing_email_falls_back_for_the_label() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let router = service(&pool, &provider, &ENTRA);
    let subject = provider.behaviour().claims["sub"].clone();

    for (missing, label) in [
        ("email", json!("Ann Example")),
        ("name", json!("ann@example.com")),
        ("preferred_username", subject),
    ] {
        provider.claim(missing, Value::Null);
        let mut browser = Browser::new(&router);
        browser.sign_in(&provider).await;
        assert_eq!(browser.me().await["label"], label, "without {missing}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn losing_the_admin_group_takes_effect_at_next_sign_in() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    provider.claim("groups", json!(["staff", "admins"]));
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    assert_eq!(browser.me().await["is_admin"], true);

    provider.claim("groups", json!(["staff"]));
    assert_eq!(browser.me().await["is_admin"], true);
    browser.sign_in(&provider).await;
    assert_eq!(browser.me().await["is_admin"], false);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_outsider_is_refused_without_naming_the_group() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[("TCW_ADMIN_GROUP", "chiefs")]);
    provider.claim("groups", json!(["family"]));

    let (page, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    assert!(!page.contains("staff") && !page.contains("chiefs"));
    assert!(!page.contains("TCW_"), "{page}");
    assert_eq!(why, "not in TCW_ALLOWED_GROUP");
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!(entry.actor_label, "ann@example.com");
    assert_eq!(entry.detail["subject"], provider.behaviour().claims["sub"]);
    assert_eq!(count(&pool, "users").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_blocked_user_is_told_so() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    Browser::new(&router).sign_in(&provider).await;
    let id: Uuid = sqlx::query_scalar("UPDATE users SET blocked = true RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();

    let (page, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    assert!(page.contains("blocked"), "{page}");
    assert_eq!(why, "the user is blocked");
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!(entry.actor_id, Some(id));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn blank_claims_count_as_missing() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let router = service(&pool, &provider, &ENTRA);

    provider.claim("email", json!(""));
    provider.claim("name", json!(" \t"));
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["label"], "ann@example.com");
    assert_eq!(me["email"], Value::Null);

    provider.claim("preferred_username", json!(" "));
    browser.sign_in(&provider).await;
    let subject = provider.behaviour().claims["sub"].clone();
    assert_eq!(browser.me().await["label"], subject);

    common::drop_test_db(pool).await;
}

/// The one user's admin flag and groups.
async fn standing(pool: &PgPool) -> (bool, Vec<String>) {
    sqlx::query_as("SELECT is_admin, groups FROM users")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Signs an admin in, and returns their browser and their ID.
async fn admin(router: &Router, provider: &Provider) -> (Browser, Uuid) {
    provider.claim("groups", json!(["admins"]));
    let mut browser = Browser::new(router);
    browser.sign_in(provider).await;
    let me = browser.me().await;
    assert_eq!(me["is_admin"], true);
    (browser, me["id"].as_str().unwrap().parse().unwrap())
}

/// The admin is refused in another browser, with this text on the page.
/// That must end what they had.
async fn withdrawn(
    pool: &PgPool,
    router: &Router,
    provider: &Provider,
    (mut admin, id): (Browser, Uuid),
    message: &str,
) {
    let mut other = Browser::new(router);
    let reply = other.sign_in(provider).await;

    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.text().contains(message), "{}", reply.text());
    assert!(!other.cookies.contains_key(COOKIE));
    assert_eq!(admin.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(pool, "sessions").await, 0);
    let entry = entries(pool).await.pop().unwrap();
    assert_eq!((entry.actor_id, &*entry.result), (Some(id), "refused"));
}

#[tokio::test]
async fn a_policy_refusal_ends_what_the_user_had() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    // Somebody else's session is not touched.
    let mut bystander = Browser::new(&router);
    let subject = provider.behaviour().claims["sub"].clone();
    provider.claim("sub", json!("somebody-else"));
    bystander.sign_in(&provider).await;
    let other = bystander.me().await["id"].clone();
    provider.claim("sub", subject);
    let (mut first, id) = admin(&router, &provider).await;

    provider.claim("groups", json!(["family"]));
    let reply = Browser::new(&router).sign_in(&provider).await;

    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(first.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(bystander.me().await["id"], other);
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!((entry.actor_id, &*entry.result), (Some(id), "refused"));
    let standing: (bool, Vec<String>) =
        sqlx::query_as("SELECT is_admin, groups FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(standing, (false, vec!["family".to_owned()]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_group_overage_ends_what_the_user_had() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let signed_in = admin(&router, &provider).await;

    provider.claim("groups", Value::Null);
    provider.claim("_claim_names", json!({ "groups": "src1" }));
    withdrawn(&pool, &router, &provider, signed_in, OVERAGE).await;
    assert_eq!(standing(&pool).await, (false, vec![]));

    common::drop_test_db(pool).await;
}

/// With their admin rights their API tokens go for good, and the log says why a
/// program stopped.
#[tokio::test]
async fn whoever_is_no_admin_any_more_loses_their_tokens() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let other = add_user(&pool, "other", true, &[]).await;
    let (_, of_other) = Client::program(&router, &pool, other, &[("teams", false)]).await;
    for (groups, status, revoked) in [
        (json!(["admins", "staff"]), StatusCode::SEE_OTHER, 0),
        (json!(["staff"]), StatusCode::SEE_OTHER, 2),
        (json!(["family"]), StatusCode::FORBIDDEN, 2),
    ] {
        let (_, id) = admin(&router, &provider).await;
        let (_, first) = Client::program(&router, &pool, id, &[("teams", true)]).await;
        let (_, second) = Client::program(&router, &pool, id, &[("users", false)]).await;
        provider.claim("groups", groups.clone());

        let reply = Browser::new(&router).sign_in(&provider).await;

        assert_eq!(reply.status, status, "{groups}");
        let entry = entries(&pool).await.pop().unwrap();
        assert_eq!((entry.actor_id, &*entry.action), (Some(id), "sign_in"));
        let said = entry.detail.get("revoked_tokens").cloned();
        assert_eq!(said, (revoked > 0).then(|| json!(revoked)), "{groups}");
        // Nor do they come back when the person is an admin again.
        admin(&router, &provider).await;
        for program in [&first, &second] {
            let status = match revoked {
                0 => StatusCode::OK,
                _ => StatusCode::UNAUTHORIZED,
            };
            assert_eq!(program.get("/api/token").await.status, status, "{groups}");
        }
        sqlx::query("DELETE FROM api_tokens WHERE made_by = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(of_other.get("/api/token").await.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn unblocking_does_not_revive_an_admin() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    // Whether or not the policy would still let them in, they are told that
    // they are blocked.
    for groups in [json!(["staff"]), json!(["admins"]), json!(["family"])] {
        let signed_in = admin(&router, &provider).await;
        provider.claim("groups", groups.clone());
        let block = async |blocked: bool| {
            sqlx::query("UPDATE users SET blocked = $1")
                .bind(blocked)
                .execute(&pool)
                .await
                .unwrap();
        };
        block(true).await;
        // `withdrawn` sees no sessions at all, so none can come back.
        withdrawn(&pool, &router, &provider, signed_in, "blocked").await;
        block(false).await;
        let (is_admin, stored) = standing(&pool).await;
        assert!(!is_admin);
        assert_eq!(json!(stored), groups);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_unknown_identity_gets_no_row() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let status = StatusCode::FORBIDDEN;

    provider.claim("groups", json!(["family"]));
    refused(&pool, &router, &provider, status).await;
    provider.claim("groups", Value::Null);
    provider.claim("_claim_names", json!({ "groups": "src1" }));
    refused(&pool, &router, &provider, status).await;

    assert_eq!(count(&pool, "users").await, 0);
    for entry in entries(&pool).await {
        assert_eq!(entry.actor_id, None);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn malformed_claims_and_outages_take_nothing_away() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let (mut admin, _) = admin(&router, &provider).await;
    let good = provider.behaviour().clone();

    for (claim, value) in [("groups", json!(7)), ("name", json!("a\0b"))] {
        provider.claim(claim, value);
        refused(&pool, &router, &provider, StatusCode::BAD_REQUEST).await;
        assert_eq!(admin.me().await["is_admin"], true);
        *provider.behaviour() = good.clone();
    }
    for endpoint in ["token", "userinfo"] {
        provider.claim("groups", Value::Null);
        provider.behaviour().fault = Some((endpoint, Fault::Error));
        let reply = Browser::new(&router).sign_in(&provider).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(admin.me().await["is_admin"], true);
        *provider.behaviour() = good.clone();
    }
    assert_eq!(standing(&pool).await, (true, vec!["admins".to_owned()]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn first_sign_ins_of_one_person_take_turns() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let (mut admitted, mut refused) = (Browser::new(&router), Browser::new(&router));
    let first = admitted.start(&provider, "/auth/sign-in").await;
    let second = refused.start(&provider, "/auth/sign-in").await;
    // Holds back the entry, which is the last thing a sign-in writes.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE activity IN EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let admit = tokio::spawn(async move {
        let reply = admitted.get(&first).await;
        (admitted, reply)
    });
    wait_for_blocked(&pool, holder, 1).await;
    // The provider puts the second sign-in's groups in its own token.
    provider.claim("groups", json!(["family"]));
    let refuse = tokio::spawn(async move { refused.get(&second).await });
    wait_for_blocked(&pool, holder, 2).await;
    hold.commit().await.unwrap();

    let (mut admitted, reply) = admit.await.unwrap();
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(refuse.await.unwrap().status, StatusCode::FORBIDDEN);
    // The refusal saw the user the other one made, and took their session.
    assert_eq!(
        admitted.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&pool, "sessions").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_user_blocked_while_being_added_is_refused() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let subject = provider.behaviour().claims["sub"].clone();
    let mut browser = Browser::new(&router);
    let callback = browser.start(&provider, "/auth/sign-in").await;
    // The sign-in cannot see this row, only run into it.
    let mut hold = pool.begin().await.unwrap();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, issuer, subject, blocked) VALUES ($1, $2, $3, true)")
        .bind(id)
        .bind(provider.issuer())
        .bind(subject.as_str().unwrap())
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let sign_in = tokio::spawn(async move {
        let reply = browser.get(&callback).await;
        (browser, reply)
    });
    wait_for_blocked(&pool, holder, 1).await;
    hold.commit().await.unwrap();

    let (browser, reply) = sign_in.await.unwrap();
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.text().contains("blocked"), "{}", reply.text());
    assert!(!browser.cookies.contains_key(COOKIE));
    assert_eq!(count(&pool, "sessions").await, 0);
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!((entry.actor_id, &*entry.result), (Some(id), "refused"));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_refusal_that_cannot_be_recorded_changes_nothing() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let (mut admin, _) = admin(&router, &provider).await;
    sqlx::query("ALTER TABLE activity ADD CHECK (result <> 'refused')")
        .execute(&pool)
        .await
        .unwrap();

    provider.claim("groups", json!(["family"]));
    let reply = Browser::new(&router).sign_in(&provider).await;

    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(admin.me().await["is_admin"], true);

    common::drop_test_db(pool).await;
}
