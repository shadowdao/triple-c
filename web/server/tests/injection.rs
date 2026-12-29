//! What a terminal is given of its owner's and of shared secrets, and that it
//! gets there in no other way than it should.

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use triple_c_web::error::ApiError;
use triple_c_web::injection::{self, Choice};
use triple_c_web::systems::SystemId;
use triple_c_web::terminals::Kind;
use uuid::Uuid;

mod common;

use common::enrol::add_system;
use common::sign_in::entries;
use common::terminals::Setup;
use common::{add_user, process_id, version, wait_for_blocked, Client, Reply, NO_SECRETS};

const MARKER: &str = "marker-5c0e";

/// Ann's connected system, an admin, and the team "Dev", which Ann is in and
/// Lea manages.
struct World {
    setup: Setup,
    ann: Client,
    root: Client,
    lea: Client,
    team: Uuid,
}

fn key(value: &str) -> Value {
    json!({ "anthropic_api_key": { "key": value } })
}

fn bedrock() -> Value {
    let id = format!("{MARKER}-id");
    let secret = format!("{MARKER}-secret");
    json!({ "bedrock":
        { "access_key_id": id, "secret_access_key": secret, "region": "eu-west-1" } })
}

fn env(variable: &str, value: &str) -> Value {
    json!({ "env": { "variable": variable, "value": value } })
}

fn error(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

impl World {
    async fn new() -> World {
        let setup = Setup::new().await;
        let pool = &setup.pool;
        let root = add_user(pool, "root", true, &[]).await;
        let lea = add_user(pool, "lea", false, &["leads"]).await;
        let root = setup.client(root).await;
        let lea = setup.client(lea).await;
        sqlx::query("UPDATE users SET groups = '{dev}' WHERE id = $1")
            .bind(setup.ann)
            .execute(pool)
            .await
            .unwrap();
        let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
        let team = root.send(Method::POST, "/api/teams", Some(team)).await;
        assert_eq!(team.status, StatusCode::CREATED, "{}", team.text());
        World {
            ann: setup.ann().await,
            team: serde_json::from_value(team.json()["id"].clone()).unwrap(),
            setup,
            root,
            lea,
        }
    }

    async fn secret(&self, by: &Client, mut body: Value) -> Uuid {
        if body["scope"] == "team" {
            body["team_id"] = json!(self.team);
        }
        let reply = by.send(Method::POST, "/api/secrets", Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    }

    async fn own(&self, name: &str, value: Value) -> Uuid {
        let body = json!({ "scope": "user", "name": name, "value": value });
        self.secret(&self.ann, body).await
    }

    async fn shared(&self, by: &Client, scope: &str, name: &str, value: Value) -> Uuid {
        let body = json!({ "scope": scope, "name": name, "value": value });
        self.secret(by, body).await
    }

    async fn required(&self, scope: &str, name: &str, value: Value) -> Uuid {
        let body = json!({ "scope": scope, "name": name, "value": value, "required": true });
        self.secret(&self.root, body).await
    }

    fn path(&self) -> String {
        format!("/api/systems/{}/secrets", self.setup.system.0)
    }

    async fn choose(&self, ids: &[Uuid]) -> Reply {
        let version = version(&self.ann, &self.path()).await;
        let body = json!({ "secret_ids": ids, "version": version });
        self.ann.send(Method::PUT, &self.path(), Some(body)).await
    }

    async fn chooses(&self, ids: &[Uuid]) {
        let reply = self.choose(ids).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    /// Why each secret of the system is withheld, if it is.
    async fn listed(&self) -> Vec<(Uuid, Option<String>)> {
        let reply = self.ann.get(&self.path()).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let reply = reply.json();
        let each = reply["secrets"].as_array().unwrap().iter().map(|secret| {
            let id = serde_json::from_value(secret["id"].clone()).unwrap();
            (id, secret["withheld"].as_str().map(String::from))
        });
        each.collect()
    }

    /// What a new terminal has in its environment, but for `TERM`.
    async fn given(&self) -> Vec<String> {
        let terminal = self.setup.terminal().await;
        let mut tmux = self.setup.fake.tmux();
        let session = tmux.sessions.remove(&terminal.to_string()).unwrap();
        assert_eq!(session.env[0], "TERM=xterm-256color");
        session.env[1..].to_vec()
    }

    async fn sql(&self, query: &str) {
        let query = sqlx::AssertSqlSafe(query.to_owned());
        sqlx::query(query).execute(&self.setup.pool).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_api_key_reaches_claude_and_no_argument() {
    let world = World::new().await;
    // Nobody is given anything that was not chosen.
    let id = world.own("mine", key(MARKER)).await;
    assert_eq!(world.given().await, [""; 0]);
    world.chooses(&[id]).await;

    let body = json!({ "kind": "claude", "name": "work" });
    let path = world.setup.path();
    let reply = world.ann.send(Method::POST, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::CREATED);

    let terminal = reply.json()["id"].as_str().unwrap().to_owned();
    let expected = format!("ANTHROPIC_API_KEY={MARKER}");
    {
        let tmux = world.setup.fake.tmux();
        let session = &tmux.sessions[&terminal];
        assert_eq!(session.kind, "claude");
        assert_eq!(session.given(), [&*expected]);
        let mut with_it = 0;
        for ((_, command), env) in tmux.commands.iter().zip(&tmux.environments) {
            assert!(!command.join(" ").contains(MARKER), "{command:?}");
            if env.join(" ").contains(MARKER) {
                assert!(command.contains(&"new-session".into()), "{command:?}");
                with_it += 1;
            }
        }
        assert_eq!(with_it, 1);
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bedrock_credential_sets_its_four_variables() {
    let world = World::new().await;
    let id = world.own("aws", bedrock()).await;
    let other = world
        .own("a variable", env("My_Setting", "a b\n\"c\""))
        .await;
    world.chooses(&[id, other]).await;
    let expected = [
        "My_Setting=a b\n\"c\"",
        "CLAUDE_CODE_USE_BEDROCK=1",
        "AWS_ACCESS_KEY_ID=marker-5c0e-id",
        "AWS_SECRET_ACCESS_KEY=marker-5c0e-secret", // pragma: allowlist secret
        "AWS_REGION=eu-west-1",
    ];
    assert_eq!(world.given().await, expected);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attaching_carries_no_value() {
    let world = World::new().await;
    let id = world.own("mine", key(MARKER)).await;
    world.chooses(&[id]).await;
    let terminal = world.setup.terminal().await;
    let before = world.setup.fake.tmux().environments.len();

    let mut browser = world.setup.attached(terminal).await;
    browser.types("x").await;
    browser.shows("x").await;

    {
        let tmux = world.setup.fake.tmux();
        assert_eq!(tmux.attached[0]["env"], json!(["TERM=xterm-256color"]));
        let after = &tmux.environments[before..];
        assert!(!format!("{after:?}").contains(MARKER));
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_secret_ends_with_the_membership() {
    let world = World::new().await;
    let id = world
        .shared(&world.lea, "team", "ours", env("APP_TOKEN", MARKER))
        .await;
    world.chooses(&[id]).await;
    let expected = format!("APP_TOKEN={MARKER}");
    assert_eq!(world.given().await, [&*expected]);

    // As the next sign-in finds it. The choice is still there.
    world.sql("UPDATE users SET groups = '{}'").await;
    assert_eq!(world.given().await, [""; 0]);
    let listed = world.ann.get(&world.path()).await;
    // Nothing that they may no longer know.
    assert!(!listed.text().contains("ours") && !listed.text().contains("APP_TOKEN"));
    let reason = "you cannot use it at the moment".to_owned();
    assert_eq!(world.listed().await, [(id, Some(reason))]);

    world.sql("UPDATE users SET groups = '{dev}'").await;
    assert_eq!(world.given().await, [&*expected]);
    // The team is given to another group.
    world.sql("UPDATE teams SET oidc_group = 'others'").await;
    assert_eq!(world.given().await, [""; 0]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn seven_days_without_a_sign_in_withhold_shared_ones() {
    let world = World::new().await;
    let own = world.own("mine", env("MINE", "1")).await;
    let global = env("APP_TOKEN", MARKER);
    let global = world.shared(&world.root, "global", "all", global).await;
    world.required("global", "must", env("MUST", "2")).await;
    world.chooses(&[own, global]).await;
    assert_eq!(world.given().await.len(), 3);
    let state = &world.setup.state;
    let last: DateTime<Utc> = sqlx::query_scalar("SELECT last_sign_in FROM users WHERE id = $1")
        .bind(world.setup.ann)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let (ann, system) = (world.setup.ann, world.setup.system);
    let week = TimeDelta::days(7);
    for (at, count) in [
        (last + week - TimeDelta::seconds(1), 3),
        (last + week + TimeDelta::seconds(1), 1),
    ] {
        let given =
            injection::for_terminal(state, ann, system, Kind::Bash, Choice::OfSystem, None, at)
                .await;
        let given = given.unwrap();
        assert_eq!(given.env.len(), count);
        let withheld: Vec<Uuid> = given.withheld.iter().map(|w| w.secret).collect();
        let expected = if count == 1 { vec![global] } else { vec![] };
        assert_eq!(withheld, expected);
    }
    // The same for the terminals of a session that is still good.
    world
        .sql("UPDATE users SET last_sign_in = now() - interval '8 days'")
        .await;
    assert_eq!(world.given().await, ["MINE=1"]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_and_no_blocked_owner_is_given_anything() {
    let world = World::new().await;
    let id = world.own("mine", key(MARKER)).await;
    world.chooses(&[id]).await;
    let (state, ann, system) = (&world.setup.state, world.setup.ann, world.setup.system);
    let bob = add_user(&state.pool, "bob", false, &[]).await;
    let now = Utc::now();
    let of_bob =
        injection::for_terminal(state, bob, system, Kind::Bash, Choice::OfSystem, None, now).await;
    assert!(matches!(of_bob, Err(ApiError::NotFound)), "{of_bob:?}");
    let nowhere = SystemId(Uuid::new_v4());
    let nowhere =
        injection::for_terminal(state, ann, nowhere, Kind::Bash, Choice::OfSystem, None, now).await;
    assert!(matches!(nowhere, Err(ApiError::NotFound)));

    world.sql("UPDATE users SET blocked = true").await;
    let blocked =
        injection::for_terminal(state, ann, system, Kind::Bash, Choice::OfSystem, None, now).await;
    assert!(matches!(blocked, Err(ApiError::Forbidden)), "{blocked:?}");
    world.setup.finish().await;
}

/// They may no longer when the machine has answered.
#[tokio::test(flavor = "multi_thread")]
async fn what_counts_is_the_moment_when_the_terminal_starts() {
    let world = World::new().await;
    let id = world
        .shared(&world.root, "team", "ours", env("APP_TOKEN", MARKER))
        .await;
    world.chooses(&[id]).await;
    let (asked, go_on) = world.setup.fake.hold();
    let (given, ()) = tokio::join!(world.given(), async {
        asked.await.unwrap();
        world.sql("UPDATE users SET groups = '{}'").await;
        go_on.send(()).unwrap();
    });
    assert_eq!(given, [""; 0]);
    world.setup.finish().await;
}

/// They were saved under an older rule.
#[tokio::test(flavor = "multi_thread")]
async fn reserved_variables_are_never_set() {
    let world = World::new().await;
    let mut chosen = Vec::new();
    for name in ["PATH", "ld_preload", "HOME", "TMUX_TMPDIR", "TRIPLE_C_GIT"] {
        let id = world.own(name, env("X", MARKER)).await;
        let store = &world.setup.state.secrets;
        let value = serde_json::from_value(env(name, MARKER)).unwrap();
        let mut tx = world.setup.pool.begin().await.unwrap();
        triple_c_web::secrets::SecretStore::put(store, &mut tx, id, &value)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        world
            .sql(&format!(
                "UPDATE secrets SET meta = '{{\"variable\": \"{name}\"}}' WHERE id = '{id}'"
            ))
            .await;
        chosen.push(id);
    }
    world.chooses(&chosen).await;
    assert_eq!(world.given().await, [""; 0]);
    let reason = Some("nobody may set its variable".to_owned());
    let listed = world.listed().await;
    assert_eq!(listed.len(), 5);
    assert!(listed.iter().all(|(_, why)| *why == reason), "{listed:?}");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_managers_variable_that_needs_an_admin_is_withheld() {
    let world = World::new().await;
    // Saved by a manager, when it still was for anybody.
    let id = world
        .shared(&world.lea, "team", "ours", env("APP_TOKEN", "x"))
        .await;
    world.chooses(&[id]).await;
    assert_eq!(world.given().await, ["APP_TOKEN=x"]);
    let change = json!({ "name": "ours", "value": env("BASH_ENV", "x") });
    let path = format!("/api/secrets/{id}");
    let by_root = world.root.send(Method::PUT, &path, Some(change)).await;
    assert_eq!(by_root.status, StatusCode::NO_CONTENT);
    // An admin may.
    assert_eq!(world.given().await, ["BASH_ENV=x"]);
    // A new name is no new value.
    let renamed = json!({ "name": "renamed" });
    let by_lea = world.lea.send(Method::PUT, &path, Some(renamed)).await;
    assert_eq!(by_lea.status, StatusCode::NO_CONTENT);
    assert_eq!(world.given().await, ["BASH_ENV=x"]);

    world.sql("UPDATE secrets SET set_by_admin = false").await;
    assert_eq!(world.given().await, [""; 0]);
    let reason = "only an admin may set its variable: an admin must save its value again";
    assert_eq!(world.listed().await, [(id, Some(reason.into()))]);
    // In a secret of their own everybody may.
    let own = world.own("mine", env("BASH_ENV", "y")).await;
    world.chooses(&[own]).await;
    assert_eq!(world.given().await, ["BASH_ENV=y"]);
    world.setup.finish().await;
}

/// What was decided was about the value that there was before.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_is_not_the_one_that_was_judged_is_not_given() {
    let world = World::new().await;
    let id = world.own("mine", env("BASH_ENV", MARKER)).await;
    world.chooses(&[id]).await;
    world
        .sql(r#"UPDATE secrets SET meta = '{"variable": "GOOD"}'"#)
        .await;
    let (state, ann, system) = (&world.setup.state, world.setup.ann, world.setup.system);
    let given = injection::for_terminal(
        state,
        ann,
        system,
        Kind::Bash,
        Choice::OfSystem,
        None,
        Utc::now(),
    )
    .await;
    let given = given.unwrap();
    assert!(given.env.is_empty(), "{given:?}");
    assert_eq!(given.withheld.len(), 1);
    assert_eq!(given.withheld[0].reason, "it was being changed");
    world.setup.finish().await;
}

/// Each time everything is looked at again, and what was given before is not
/// kept: it may be what was withdrawn.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_left_of_a_look_that_was_given_up() {
    let world = World::new().await;
    let first = world.own("a", env("FIRST", "x")).await;
    let changing = world.own("b", env("OLD", "x")).await;
    world.chooses(&[first, changing]).await;
    // Never what its value says.
    let query =
        format!("UPDATE secrets SET meta = '{{\"variable\": \"NEW\"}}' WHERE id = '{changing}'");
    world.sql(&query).await;
    assert_eq!(world.given().await, ["FIRST=x"]);
    world.setup.finish().await;
}

/// Changed between the look at what it is for and that at its value.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_that_changed_meanwhile_is_given_as_it_is_now() {
    let world = World::new().await;
    let id = world.own("mine", env("NEW", MARKER)).await;
    world.chooses(&[id]).await;
    // Only who looks first sees the old variable.
    world.sql("CREATE SEQUENCE looks").await;
    world
        .sql("ALTER TABLE secrets RENAME TO real_secrets")
        .await;
    world
        .sql(
            r#"CREATE VIEW secrets AS
               SELECT id, scope, user_id, team_id, kind, name, sealed, version, required,
                      visible, on_all_systems, set_by_admin, value_set_by, updated_at,
                      CASE WHEN nextval('looks') = 1 THEN '{"variable": "OLD"}'::jsonb
                           ELSE meta END AS meta
               FROM real_secrets"#,
        )
        .await;
    let expected = format!("NEW={MARKER}");
    assert_eq!(world.given().await, [&*expected]);
    world.setup.finish().await;
}

/// Others are given all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_cannot_be_opened_is_withheld() {
    let world = World::new().await;
    let bad = world.own("bad", env("BAD", MARKER)).await;
    let good = world.own("good", env("GOOD", "x")).await;
    world.chooses(&[bad, good]).await;
    let query = format!("UPDATE secrets SET sealed = '\\x01' WHERE id = '{bad}'");
    world.sql(&query).await;
    assert_eq!(world.given().await, ["GOOD=x"]);
    let reason = "it cannot be read: save its value again".to_owned();
    assert_eq!(world.listed().await, [(bad, Some(reason)), (good, None)]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_withheld_is_in_nobodys_way() {
    let world = World::new().await;
    let first = world.required("team", "a", env("BASH_ENV", "a")).await;
    let second = world.required("team", "b", env("BASH_ENV", "b")).await;
    world
        .sql("UPDATE secrets SET set_by_admin = false WHERE name = 'a'")
        .await;
    assert_eq!(world.given().await, ["BASH_ENV=b"]);
    let listed = world.listed().await;
    assert!(listed[0].0 == first && listed[0].1.is_some(), "{listed:?}");
    assert_eq!(listed[1], (second, None));
    world.setup.finish().await;
}

/// Two choices at once would mix.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_waits_for_another_for_the_same_system() {
    let world = World::new().await;
    let id = world.own("mine", key(MARKER)).await;
    let mut tx = world.setup.pool.begin().await.unwrap();
    // What only another of these waits for, and nothing that refers to it.
    sqlx::query("SELECT 1 FROM systems FOR NO KEY UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let holder = process_id(&mut tx).await;
    let ids = [id];
    let (reply, ()) = tokio::join!(world.choose(&ids), async {
        wait_for_blocked(&world.setup.pool, holder, 1).await;
        tx.commit().await.unwrap();
    });
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_what_a_system_gets_counts_as_a_change() {
    let world = World::new().await;
    let set_up = format!("/api/systems/{}/setup", world.setup.system.0);
    let mut none = json!({ "repos": [], "script": null });
    none["version"] = version(&world.ann, &set_up).await;
    for number in 0..30 {
        let reply = match number % 2 {
            0 => world.choose(&[]).await,
            _ => {
                let body = Some(none.clone());
                world.ann.send(Method::PUT, &set_up, body).await
            }
        };
        assert!(reply.status.is_success(), "{number}: {}", reply.text());
    }
    let reply = world.choose(&[]).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    let run = format!("{set_up}/run");
    let seen = json!({ "version": none["version"] });
    for (method, path, body) in [(Method::PUT, &set_up, none), (Method::POST, &run, seen)] {
        let reply = world.ann.send(method, path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    }
    world.setup.finish().await;
}

/// Whoever sets a value last is who counts.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_saved_whether_an_admin_set_the_value() {
    let world = World::new().await;
    let id = world
        .shared(&world.root, "team", "ours", env("APP_TOKEN", "x"))
        .await;
    let by_admin = async || {
        let row = sqlx::query_scalar("SELECT set_by_admin FROM secrets WHERE id = $1").bind(id);
        row.fetch_one(&world.setup.pool).await.unwrap()
    };
    assert!(by_admin().await);
    let change = json!({ "name": "ours", "value": env("APP_TOKEN", "y") });
    let path = format!("/api/secrets/{id}");
    for (who, expected) in [(&world.lea, false), (&world.root, true)] {
        let reply = who.send(Method::PUT, &path, Some(change.clone())).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(by_admin().await, expected);
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clash_is_refused_and_names_both() {
    let world = World::new().await;
    let one = world.own("one", env("Region", "1")).await;
    let two = world
        .shared(&world.root, "global", "two", env("REGION", "2"))
        .await;
    let key = world.own("key", key(MARKER)).await;
    let aws = world.own("aws", bedrock()).await;
    let region = world.own("region", env("aws_region", "x")).await;
    let good = world.own("good", env("GOOD", "x")).await;
    world.chooses(&[good]).await;
    for (ids, names) in [
        ([one, two], ["one", "two"]),
        ([key, aws], ["aws", "key"]),
        ([aws, region], ["aws", "region"]),
    ] {
        let reply = world.choose(&ids).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        let error = error(&reply);
        for name in names {
            assert!(error.contains(&format!("\"{name}\"")), "{error}");
        }
        assert_eq!(world.listed().await, [(good, None)]);
    }
    // The same one twice is no clash.
    world.chooses(&[one, one, aws]).await;
    assert_eq!(world.listed().await.len(), 2);
    let many = [one; 101];
    assert_eq!(world.choose(&many).await.status, StatusCode::BAD_REQUEST);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_clash_goes_own_global_team() {
    let world = World::new().await;
    let team = world.required("team", "a", env("SAME", "team")).await;
    assert_eq!(world.given().await, ["SAME=team"]);
    let second = world.required("global", "c", env("same", "second")).await;
    assert_eq!(world.given().await, ["same=second"]);
    let global = world.required("global", "b", env("SAME", "global")).await;
    assert_eq!(world.given().await, ["SAME=global"]);
    // The owner cannot do anything about those, so this is no conflict.
    let own = world.own("z", env("Same", "own")).await;
    world.chooses(&[own]).await;
    assert_eq!(world.given().await, ["Same=own"]);
    let reason = Some("another secret sets the same variable".to_owned());
    let expected = [
        (own, None),
        (global, reason.clone()),
        (second, reason.clone()),
        (team, reason),
    ];
    assert_eq!(world.listed().await, expected);

    // Nor do two ways to sign in go together.
    let everybodys = world.required("global", "key", key("everybody's")).await;
    assert_eq!(world.given().await.len(), 2);
    let aws = world.own("aws", bedrock()).await;
    world.chooses(&[aws]).await;
    let given = world.given().await;
    assert!(given.iter().all(|pair| !pair.starts_with("ANTHROPIC_")));
    assert!(given.contains(&"CLAUDE_CODE_USE_BEDROCK=1".into()));
    let reason = "another secret signs Claude in".to_owned();
    let listed = world.listed().await;
    assert!(listed.contains(&(everybodys, Some(reason))), "{listed:?}");
    // What is withheld keeps nobody else out.
    world.chooses(&[own]).await;
    let given = world.given().await;
    assert_eq!(given, ["Same=own", "ANTHROPIC_API_KEY=everybody's"]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn required_ones_are_always_there() {
    let world = World::new().await;
    let id = world.required("team", "must", env("A_TOKEN", "1")).await;
    // Not for somebody who only manages them.
    let other = world.setup.system(
        sqlx::query_scalar("SELECT id FROM users WHERE subject = 'lea'")
            .fetch_one(&world.setup.pool)
            .await
            .unwrap(),
        "other",
        &world.setup.fake,
    );
    let (other, _machine) = other.await;
    assert_eq!(world.given().await, ["A_TOKEN=1"]);
    world.chooses(&[]).await;
    assert_eq!(world.given().await, ["A_TOKEN=1"]);
    assert_eq!(world.listed().await, [(id, None)]);
    let path = format!("/api/systems/{}/secrets", other.0);
    assert_eq!(world.lea.get(&path).await.json()["secrets"], json!([]));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_users_secret_cannot_be_chosen() {
    let world = World::new().await;
    let body = json!({ "scope": "user", "name": "hers", "value": key(MARKER) });
    let of_lea = world.secret(&world.lea, body).await;
    let mine = world.own("mine", key("x")).await;
    // Lea's team does not have her in it.
    let of_team = world
        .shared(&world.lea, "team", "ours", env("A_TOKEN", "x"))
        .await;
    let system = add_system(&world.setup.pool, world.setup.ann, "second").await;
    let path = format!("/api/systems/{}/secrets", system.0);
    for ids in [vec![of_lea], vec![mine, of_lea], vec![Uuid::new_v4()]] {
        let reply = world.choose(&ids).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.json(), json!({ "error": "not found" }));
    }
    // Nor for the system of somebody else.
    let body = Some(json!({ "secret_ids": [of_lea], "version": NO_SECRETS }));
    let reply = world.lea.send(Method::PUT, &path, body.clone()).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let lea = sqlx::query_scalar("SELECT id FROM users WHERE subject = 'lea'");
    let lea: Uuid = lea.fetch_one(&world.setup.pool).await.unwrap();
    let hers = add_system(&world.setup.pool, lea, "hers").await;
    let path = format!("/api/systems/{}/secrets", hers.0);
    let body = Some(json!({ "secret_ids": [of_team], "version": NO_SECRETS }));
    let reply = world.lea.send(Method::PUT, &path, body).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(world.listed().await, []);

    // One that got there all the same is not given.
    sqlx::query("INSERT INTO system_secrets VALUES ($1, $2)")
        .bind(world.setup.system)
        .bind(of_lea)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    assert_eq!(world.given().await, [""; 0]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_bedrock_credential_is_refused() {
    let world = World::new().await;
    let shared = world.shared(&world.root, "team", "aws", bedrock()).await;
    let reply = world.choose(&[shared]).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(error(&reply).contains("\"aws\""), "{}", error(&reply));
    let required = world.required("global", "everybody's", bedrock()).await;
    assert_eq!(world.given().await, [""; 0]);
    let reason = "a shared AWS credential for Bedrock is not given to systems";
    assert_eq!(world.listed().await, [(required, Some(reason.into()))]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn all_values_together_have_a_limit() {
    let world = World::new().await;
    let mut ids = Vec::new();
    for (n, length) in [64 * 1024, 64 * 1024, 64 * 1024, 64 * 1024 - 20]
        .into_iter()
        .enumerate()
    {
        let value = env(&format!("V{n}"), &"x".repeat(length));
        ids.push(world.own(&n.to_string(), value).await);
    }
    world.chooses(&ids).await;
    // Three bytes for each name: 256 KiB but for eight.
    let given = world.given().await;
    let length: usize = given.iter().map(String::len).sum();
    assert_eq!(length, 256 * 1024 - 8);
    // The room that they took is free again.
    assert_eq!(world.given().await.len(), 4);

    // Neither fits, and the third does.
    let git = json!({ "git": { "host": "h", "username": "u", "token": "t" } });
    let git = world.own("a git token", git).await;
    let last = world.own("last", env("LAST", "1234")).await;
    let small = world.own("small", env("S", "123456")).await;
    ids.extend([git, last, small]);
    world.chooses(&ids).await;
    let given = world.given().await;
    assert_eq!((given.len(), &*given[4]), (5, "S=123456"));
    assert_eq!(world.setup.fake.tmux().git, None);
    let mut withheld = world.listed().await;
    withheld.retain(|(_, reason)| reason.is_some());
    let reason = withheld[0].1.clone().unwrap();
    assert!(reason.contains("256 KiB"), "{reason}");
    let expected = [git, last].map(|id| (id, Some(reason.clone())));
    assert_eq!(withheld, expected);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn four_terminals_with_many_secrets_start_at_a_time() {
    let world = World::new().await;
    let state = &world.setup.state;
    let mut systems = Vec::new();
    for name in ["a", "b", "c", "d", "e"] {
        let user = add_user(&state.pool, name, false, &[]).await;
        let client = world.setup.client(user).await;
        let value = env("BIG", &"x".repeat(17 * 1024));
        let body = json!({ "scope": "user", "name": "big", "value": value });
        let id = world.secret(&client, body).await;
        let system = add_system(&state.pool, user, name).await;
        sqlx::query("INSERT INTO system_secrets VALUES ($1, $2)")
            .bind(system)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        systems.push((user, system));
    }
    let given = async |(user, system)| {
        injection::for_terminal(
            state,
            user,
            system,
            Kind::Bash,
            Choice::OfSystem,
            None,
            Utc::now(),
        )
        .await
    };
    let mut held = Vec::new();
    for one in &systems[..4] {
        held.push(given(*one).await.unwrap());
    }
    let fifth = given(systems[4]).await;
    assert!(matches!(fifth, Err(ApiError::Full)), "{fifth:?}");
    held.pop();
    assert!(given(systems[4]).await.is_ok());
    drop(held);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_starts_one_terminal_with_many_secrets_at_a_time() {
    let world = World::new().await;
    let id = world.own("big", env("BIG", &"x".repeat(17 * 1024))).await;
    let small = world.own("small", env("SMALL", "x")).await;
    world.chooses(&[id]).await;
    let state = &world.setup.state;
    let given = || {
        injection::for_terminal(
            state,
            world.setup.ann,
            world.setup.system,
            Kind::Bash,
            Choice::OfSystem,
            None,
            Utc::now(),
        )
    };
    let first = given().await.unwrap();
    let second = given().await;
    assert!(matches!(second, Err(ApiError::Busy(_))), "{second:?}");
    drop(first);
    let first = given().await.unwrap();
    world.chooses(&[small]).await;
    assert!(given().await.is_ok());
    drop(first);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_shows_what_it_gets_and_who_set_it() {
    let world = World::new().await;
    let id = world
        .shared(&world.lea, "team", "ours", env("APP_TOKEN", MARKER))
        .await;
    let git = json!({ "git": { "host": "git.example.com", "username": "bot", "token": MARKER } });
    let git = world.own("git", git).await;
    world.chooses(&[id, git]).await;
    let reply = world.ann.get(&world.path()).await;
    assert!(!reply.text().contains(MARKER));
    let shown = reply.json();
    let expected = json!([
        { "id": git, "name": "git", "kind": "git", "scope": "user", "team_id": null,
          "variable": null, "value_set_by": "ann@example.com", "required": false,
          "on_all_systems": false, "chosen": true, "withheld": null, "remark": null,
          "version": "1", "servers": null, "chosen_for": null },
        { "id": id, "name": "ours", "kind": "env", "scope": "team", "team_id": world.team,
          "variable": "APP_TOKEN", "value_set_by": "lea@example.com", "required": false,
          "on_all_systems": false, "chosen": true, "withheld": null, "remark": null,
          "version": "1", "servers": null, "chosen_for": null },
    ]);
    assert_eq!(shown["secrets"], expected);
    let note = shown["note"].as_str().unwrap();
    assert!(note.contains("keep what they were given"), "{note}");

    // Admins read the log: what users call their own is not for them.
    let mut entries = entries(&world.setup.pool).await;
    entries.retain(|entry| entry.action == "choose_secrets");
    assert_eq!(entries.len(), 1);
    let text = format!("{entries:?}");
    let detail: Value = sqlx::query_scalar("SELECT detail FROM activity WHERE action = $1")
        .bind("choose_secrets")
        .fetch_one(&world.setup.pool)
        .await
        .unwrap();
    assert_eq!(detail, json!({ "own": ["git"], "shared": [id] }));
    assert!(!text.contains(&git.to_string()) && !text.contains("git.example.com"));

    // A secret that is deleted is no longer chosen.
    let path = format!("/api/secrets/{git}");
    world.ann.send(Method::DELETE, &path, None).await;
    assert_eq!(world.listed().await, [(id, None)]);
    world.setup.finish().await;
}

/// The choice waits for the deletion, and then finds nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_that_is_being_deleted_cannot_be_chosen() {
    let world = World::new().await;
    let id = world.own("mine", key(MARKER)).await;
    world.chooses(&[id]).await;
    let mut tx = world.setup.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM secrets WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let holder = process_id(&mut tx).await;
    let ids = [id];
    let (reply, ()) = tokio::join!(world.choose(&ids), async {
        wait_for_blocked(&world.setup.pool, holder, 1).await;
        tx.commit().await.unwrap();
    });
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_asks_for_a_set_up_terminal() {
    let world = World::new().await;
    let path = world.setup.path();
    let body = json!({ "kind": "setup", "name": "Setup" });
    let reply = world.ann.send(Method::POST, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(world.setup.fake.tmux().commands.is_empty());
    world.setup.finish().await;
}

impl World {
    /// One of Ann's own that is on all of her systems.
    async fn on_all(&self, name: &str, value: Value) -> Uuid {
        let body = json!({
            "scope": "user", "name": name, "value": value, "on_all_systems": true,
        });
        self.secret(&self.ann, body).await
    }

    /// The names of those that Ann's system `id` gets, as its settings say.
    async fn names_on(&self, by: &Client, id: SystemId) -> Vec<String> {
        let reply = by.get(&format!("/api/systems/{}/secrets", id.0)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let reply = reply.json();
        let each = reply["secrets"].as_array().unwrap().iter();
        each.filter(|one| one["withheld"].is_null())
            .map(|one| one["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_on_all_systems_is_on_those_made_later_too() {
    let world = World::new().await;
    let id = world.on_all("everywhere", env("ON_ALL", "1")).await;
    assert_eq!(world.given().await, ["ON_ALL=1"]);
    let listed = world.ann.get(&world.path()).await.json();
    let one = &listed["secrets"][0];
    assert_eq!(
        (&one["on_all_systems"], &one["chosen"]),
        (&json!(true), &json!(false))
    );
    // It is no part of the choice, and stays when that changes.
    world.chooses(&[]).await;
    assert_eq!(world.given().await, ["ON_ALL=1"]);
    let later = add_system(&world.setup.pool, world.setup.ann, "later").await;
    assert_eq!(world.names_on(&world.ann, later).await, ["everywhere"]);
    // Nobody else's systems have it.
    let of_root: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE subject = 'root'")
        .fetch_one(&world.setup.pool)
        .await
        .unwrap();
    let other = add_system(&world.setup.pool, of_root, "other").await;
    assert_eq!(world.names_on(&world.root, other).await, [""; 0]);

    let path = format!("/api/secrets/{id}");
    let body = json!({ "name": "everywhere", "on_all_systems": false });
    let reply = world.ann.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(world.given().await, [""; 0]);
    assert_eq!(world.names_on(&world.ann, later).await, [""; 0]);
    world.setup.finish().await;
}

/// Whoever chooses one for a system means it more than what they have everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn one_that_was_chosen_comes_before_one_on_all_systems() {
    let world = World::new().await;
    let shared = world.required("global", "0", env("SAME", "global")).await;
    let everywhere = world.on_all("a", env("SAME", "everywhere")).await;
    assert_eq!(world.given().await, ["SAME=everywhere"]);
    let chosen = world.own("z", env("SAME", "chosen")).await;
    world.chooses(&[chosen]).await;
    assert_eq!(world.given().await, ["SAME=chosen"]);
    let reason = Some("another secret sets the same variable".to_owned());
    let expected = [
        (chosen, None),
        (everywhere, reason.clone()),
        (shared, reason),
    ];
    assert_eq!(world.listed().await, expected);
    // Also if it is chosen besides.
    let later = add_system(&world.setup.pool, world.setup.ann, "later").await;
    assert_eq!(world.names_on(&world.ann, later).await, ["a"]);
    world.setup.finish().await;
}

/// The service has no way to hand a system over. If it gets one, or somebody does it
/// in the database, nothing of the old owner may come along.
#[tokio::test(flavor = "multi_thread")]
async fn a_system_with_another_owner_has_nothing_of_the_old_one() {
    let world = World::new().await;
    world.on_all("anns", env("ANNS", MARKER)).await;
    let chosen = world.own("chosen", env("CHOSEN", MARKER)).await;
    world.chooses(&[chosen]).await;
    let system = world.setup.system;
    let body = json!({
        "scope": "user", "name": "leas", "value": env("LEAS", "1"), "on_all_systems": true,
    });
    world.secret(&world.lea, body).await;
    world
        .sql("UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'lea')")
        .await;

    assert_eq!(world.names_on(&world.lea, system).await, ["leas"]);
    let lea = sqlx::query_scalar("SELECT id FROM users WHERE subject = 'lea'");
    let lea: Uuid = lea.fetch_one(&world.setup.pool).await.unwrap();
    let state = &world.setup.state;
    let given = injection::for_terminal(
        state,
        lea,
        system,
        Kind::Bash,
        Choice::OfSystem,
        None,
        Utc::now(),
    );
    let given = given.await.unwrap();
    let env: Vec<&str> = given.env.iter().map(|pair| pair.as_str()).collect();
    assert_eq!(env, ["LEAS=1"]);
    // Nor does the list of the old owner name a system that is not theirs.
    let list = world.ann.get("/api/secrets").await.json();
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|one| one["systems"] == json!([])),
        "{list}"
    );
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_says_which_of_ones_own_systems_have_it() {
    let world = World::new().await;
    let shared = world
        .shared(&world.lea, "team", "ours", env("APP_TOKEN", MARKER))
        .await;
    let own = world.own("own", env("OWN", MARKER)).await;
    let system = world.setup.system.0;
    world.chooses(&[shared, own]).await;
    let of = async |client: &Client, id: Uuid| {
        let list = client.get("/api/secrets").await.json();
        let mut list = list.as_array().unwrap().iter();
        list.find(|one| one["id"] == json!(id)).unwrap()["systems"].clone()
    };
    assert_eq!(of(&world.ann, own).await, json!([system]));
    assert_eq!(of(&world.ann, shared).await, json!([system]));
    // Whoever manages it does not learn on whose systems it is.
    assert_eq!(of(&world.lea, shared).await, json!([]));
    assert_eq!(of(&world.root, shared).await, json!([]));
    world.setup.finish().await;
}
