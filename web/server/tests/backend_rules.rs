//! Only these backends: whom a rule is for, and what no terminal gets because of one.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::injection::{RESERVED_BY_BACKEND, RESERVED_BY_BEDROCK};
use uuid::Uuid;

mod common;

use common::sign_in::{count, entries};
use common::terminals::Setup;
use common::{add_user, Client, Reply};

const PATH: &str = "/api/backend-rules";
const ELSEWHERE: &str = "http://192.0.2.7:11434";
const NOT_ALLOWED: &str = "an admin does not allow you the backend that was chosen: choose another";
const NO_LOGIN: &str = "an admin does not allow Claude with a login of your own: choose a backend";
const NO_KEYS: &str = "an admin allows Claude Code only keys that an admin has shared";
const IS_NAMED: &str = "a rule names this backend: only an admin may change more than its name";

/// Ann's connected system, who is in the group "dev" and the team "Dev", its manager Lea,
/// and an admin.
struct World {
    setup: Setup,
    ann: Client,
    lea: Client,
    root: Client,
    team: Uuid,
}

fn id(reply: &Reply) -> Uuid {
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

fn error(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

fn env(variable: &str, value: &str) -> Value {
    json!({ "env": { "variable": variable, "value": value } })
}

/// A rule that allows these backends, and all else if `rest`.
fn rule(backends: &[Uuid], rest: bool) -> Value {
    json!({ "backends": backends, "own_backends": rest, "own_keys": rest, "claude_login": rest })
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

impl World {
    async fn new() -> World {
        let setup = Setup::new().await;
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let root = setup.client(root).await;
        let lea = add_user(&setup.pool, "lea", false, &["leads"]).await;
        let lea = setup.client(lea).await;
        let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
        let team = id(&root.send(Method::POST, "/api/teams", Some(team)).await);
        let world = World {
            ann: setup.ann().await,
            lea,
            root,
            setup,
            team,
        };
        world.groups(&["dev"]).await;
        world
    }

    async fn groups(&self, groups: &[&str]) {
        sqlx::query("UPDATE users SET groups = $2 WHERE id = $1")
            .bind(self.setup.ann)
            .bind(groups)
            .execute(&self.setup.pool)
            .await
            .unwrap();
    }

    async fn backend(&self, scope: &str, name: &str) -> Uuid {
        let mut body = json!({ "scope": scope, "kind": "ollama", "name": name,
            "address": ELSEWHERE, "model": "m" });
        if scope == "team" {
            body["team_id"] = json!(self.team);
        }
        let by = match scope {
            "user" => &self.ann,
            _ => &self.root,
        };
        id(&by.send(Method::POST, "/api/backends", Some(body)).await)
    }

    async fn try_set(&self, whom: &str, body: Value) -> Reply {
        let path = format!("{PATH}?{whom}");
        self.root.send(Method::PUT, &path, Some(body)).await
    }

    async fn set(&self, whom: &str, body: Value) {
        let body = match whom.starts_with("group=") && body["name"].is_null() {
            true => with(body, "name", Value::Null),
            false => body,
        };
        let reply = self.try_set(whom, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    async fn unset(&self, whom: &str) {
        let path = format!("{PATH}?{whom}");
        let reply = self.root.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    async fn rules(&self) -> Vec<Value> {
        let reply = self.root.get(PATH).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()["rules"].as_array().unwrap().clone()
    }

    fn of_ann(&self) -> String {
        format!("user={}", self.setup.ann)
    }

    /// Which backends Ann can use, by name.
    async fn usable(&self) -> Vec<String> {
        let listed = self.ann.get("/api/backends").await.json();
        let each = listed.as_array().unwrap().iter();
        let usable = each.filter(|one| one["can_use"] == true);
        usable
            .map(|one| one["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What holds for Ann: whether there is a rule, own backends, own keys, her login.
    async fn holds(&self) -> [bool; 4] {
        let shown = self.ann.get("/api/me/backend-rule").await.json();
        ["is_limited", "own_backends", "own_keys", "claude_login"]
            .map(|name| shown[name].as_bool().unwrap())
    }

    async fn choose(&self, backend: impl Into<Option<Uuid>>) -> StatusCode {
        let path = format!("/api/systems/{}/backend", self.setup.system.0);
        let body = json!({ "backend_id": backend.into() });
        self.ann.send(Method::PUT, &path, Some(body)).await.status
    }

    /// A secret that is chosen for the system.
    async fn secret(&self, by: &Client, scope: &str, name: &str, value: Value) -> Uuid {
        let mut body = json!({ "scope": scope, "name": name, "value": value });
        if scope == "team" {
            body["team_id"] = json!(self.team);
        }
        let secret = id(&by.send(Method::POST, "/api/secrets", Some(body)).await);
        sqlx::query("INSERT INTO system_secrets VALUES ($1, $2)")
            .bind(self.setup.system)
            .bind(secret)
            .execute(&self.setup.pool)
            .await
            .unwrap();
        secret
    }

    /// A new terminal, which is ended again: a system has only so many.
    async fn open(&self, kind: &str, backend: Option<Value>) -> (Reply, Vec<String>) {
        let mut body = json!({ "kind": kind, "name": "work" });
        if let Some(backend) = backend {
            body["backend"] = backend;
        }
        let path = self.setup.path();
        let reply = self.ann.send(Method::POST, &path, Some(body)).await;
        if reply.status != StatusCode::CREATED {
            return (reply, Vec::new());
        }
        let terminal = id(&reply);
        let given = self.setup.fake.tmux().sessions[&terminal.to_string()].given();
        let path = format!("{path}/{terminal}");
        self.ann.send(Method::DELETE, &path, None).await;
        (reply, given)
    }

    /// Why no terminal gets this secret, if none does.
    async fn withheld(&self, secret: Uuid) -> Value {
        let path = format!("/api/systems/{}/secrets", self.setup.system.0);
        let listed = self.ann.get(&path).await.json();
        let secrets = listed.as_array().or(listed["secrets"].as_array()).unwrap();
        let one = secrets.iter().find(|one| one["id"] == json!(secret));
        one.unwrap()["withheld"].clone()
    }

    async fn is_refused(&self, backend: Option<Value>, why: &str) {
        let (reply, _) = self.open("claude", backend).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert_eq!(error(&reply), why);
        assert_eq!(reply.json()["code"], "backend_unavailable");
    }

    async fn opens(&self, backend: Option<Value>) -> Vec<String> {
        let (reply, given) = self.open("claude", backend).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        given
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_is_for_everybody_a_group_or_a_user() {
    let world = World::new().await;
    let shared = world.backend("global", "a shared").await;
    let team = world.backend("team", "b team").await;
    world.backend("user", "c own").await;
    let all = ["a shared", "b team", "c own"];
    let nobody = [false, true, true, true];
    assert_eq!(world.usable().await, all);
    assert_eq!(world.holds().await, nobody);

    // For others.
    world.set("group=other", rule(&[], false)).await;
    let other = add_user(&world.setup.pool, "other", false, &[]).await;
    world.set(&format!("user={other}"), rule(&[], false)).await;
    assert_eq!(world.usable().await, all);
    assert_eq!(world.holds().await, nobody);

    // An empty list allows none, and not every one.
    world.set("everybody", rule(&[], false)).await;
    assert_eq!(world.usable().await, [""; 0]);
    assert_eq!(world.holds().await, [true, false, false, false]);

    // Each may allow a backend, and all have to allow the rest.
    world.set("group=dev", rule(&[team], true)).await;
    assert_eq!(world.usable().await, ["b team"]);
    assert_eq!(world.holds().await, [true, false, false, false]);
    world
        .set(
            "everybody",
            with(rule(&[shared], true), "own_keys", json!(false)),
        )
        .await;
    assert_eq!(world.usable().await, all);
    assert_eq!(world.holds().await, [true, true, false, true]);
    world
        .set(
            "group=dev",
            with(rule(&[], true), "own_backends", json!(false)),
        )
        .await;
    assert_eq!(world.usable().await, ["a shared"]);
    assert_eq!(world.holds().await, [true, false, false, true]);

    // Who is in the other group too.
    world.set("group=other", rule(&[team], true)).await;
    world.groups(&["dev", "other"]).await;
    assert_eq!(world.usable().await, ["a shared", "b team"]);

    // A user's own takes the place of all.
    world.set(&world.of_ann(), rule(&[team], true)).await;
    assert_eq!(world.usable().await, ["b team", "c own"]);
    assert_eq!(world.holds().await, [true, true, true, true]);
    world.unset(&world.of_ann()).await;
    assert_eq!(world.usable().await, ["a shared", "b team"]);

    // A rule gives nobody what is not for them.
    world.set("everybody", rule(&[shared, team], false)).await;
    world.groups(&[]).await;
    assert_eq!(world.usable().await, ["a shared"]);

    for whom in ["everybody", "group=dev", "group=other"] {
        world.unset(whom).await;
    }
    world.groups(&["dev"]).await;
    assert_eq!(world.usable().await, all);
    assert_eq!(world.holds().await, nobody);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_that_is_not_allowed_opens_nothing() {
    let world = World::new().await;
    let shared = world.backend("global", "a shared").await;
    let own = world.backend("user", "own").await;
    assert_eq!(world.choose(own).await, StatusCode::NO_CONTENT);
    assert!(!world.opens(None).await.is_empty());

    world.set("everybody", rule(&[shared], false)).await;
    // Nothing takes its place, not even in the choice.
    world.is_refused(None, NOT_ALLOWED).await;
    world.is_refused(Some(json!(own)), NOT_ALLOWED).await;
    assert_eq!(world.choose(own).await, StatusCode::NOT_FOUND);
    let path = format!("/api/systems/{}", world.setup.system.0);
    let system = world.ann.get(&path).await.json();
    assert_eq!(system["backend"], json!({ "id": own, "name": null }));
    // A shell opens without it, and says so.
    let (reply, given) = world.open("bash", None).await;
    assert_eq!(reply.json()["backend_problem"], NOT_ALLOWED);
    assert_eq!(given, [""; 0]);
    // She keeps what she has saved.
    let listed = world.ann.get("/api/backends").await.json();
    let listed = listed.as_array().unwrap();
    let shown = |id: Uuid| listed.iter().find(|one| one["id"] == json!(id)).unwrap();
    for (id, is_allowed, can_manage) in [(shared, true, false), (own, false, true)] {
        assert_eq!(shown(id)["is_allowed"], is_allowed);
        assert_eq!(shown(id)["can_use"], is_allowed);
        assert_eq!(shown(id)["can_manage"], can_manage);
    }

    let from = format!("ANTHROPIC_BASE_URL={ELSEWHERE}");
    assert!(world.opens(Some(json!(shared))).await.contains(&from));
    assert_eq!(world.choose(shared).await, StatusCode::NO_CONTENT);
    assert!(world.opens(None).await.contains(&from));

    // One that is not for her at all is not said to be there.
    let theirs = {
        let team = json!({ "name": "Ops", "oidc_group": "ops" });
        let team = id(&world
            .root
            .send(Method::POST, "/api/teams", Some(team))
            .await);
        let body = json!({ "scope": "team", "team_id": team, "kind": "ollama", "name": "ops",
            "address": ELSEWHERE, "model": "m" });
        id(&world
            .root
            .send(Method::POST, "/api/backends", Some(body))
            .await)
    };
    let (of_theirs, _) = world.open("claude", Some(json!(theirs))).await;
    let (of_none, _) = world.open("claude", Some(json!(Uuid::new_v4()))).await;
    assert_eq!(error(&of_theirs), error(&of_none));
    assert_ne!(error(&of_theirs), NOT_ALLOWED);

    // Who adds one that they may not use is told.
    let body = json!({ "scope": "user", "kind": "ollama", "name": "new", "address": ELSEWHERE,
        "model": "m" });
    let made = world
        .ann
        .send(Method::POST, "/api/backends", Some(body))
        .await;
    id(&made);
    assert_eq!(made.json()["can_use"], false);
    assert_eq!(made.json()["is_allowed"], false);

    world.unset("everybody").await;
    assert!(world.opens(Some(json!(own))).await.contains(&from));
    world.setup.finish().await;
}

/// Claude with a login of one's own is what is left when no key is given.
#[tokio::test(flavor = "multi_thread")]
async fn claude_opens_only_with_a_key_if_no_login_is_allowed() {
    let world = World::new().await;
    let only = |field: &str| with(rule(&[], true), field, json!(false));
    world.set("everybody", only("claude_login")).await;
    world.is_refused(None, NO_LOGIN).await;
    world.is_refused(Some(json!("claude")), NO_LOGIN).await;
    // A shell is no Claude.
    let (reply, _) = world.open("bash", None).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    assert_eq!(reply.json()["backend_problem"], Value::Null);
    // What does not sign in is no key, nor is one in other letters.
    let note = env("NOTE", "x");
    let note = world.secret(&world.root, "global", "note", note).await;
    let small = env("anthropic_api_key", "x");
    world.secret(&world.root, "global", "small", small).await;
    world.is_refused(None, NO_LOGIN).await;

    let own = json!({ "anthropic_api_key": { "key": "own" } });
    let own = world.secret(&world.ann, "user", "own", own).await;
    assert!(world
        .opens(None)
        .await
        .contains(&"ANTHROPIC_API_KEY=own".into()));
    // With neither, only a shared one is left.
    world.set("everybody", rule(&[], false)).await;
    world.is_refused(None, NO_LOGIN).await;
    let shared = json!({ "anthropic_api_key": { "key": "shared" } });
    world.secret(&world.root, "global", "shared", shared).await;
    let given = world.opens(None).await;
    assert!(given.contains(&"ANTHROPIC_API_KEY=shared".into()));
    assert!(!given.contains(&"ANTHROPIC_API_KEY=own".into()));

    // The page says of her system what a terminal does.
    assert_eq!(world.withheld(own).await, NO_KEYS);
    assert_eq!(world.withheld(note).await, Value::Null);
    world.setup.finish().await;
}

/// Of each variable that signs Claude Code in or leads it elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn keys_of_ones_own_are_kept_out() {
    let world = World::new().await;
    let only = with(rule(&[], true), "own_keys", json!(false));
    let harmless = [
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION",
        "AWS_REGION",
        "AWS_ACCESS_KEY_ID",
        "HTTPS_PROXY",
        "CLAUDE_CONFIG_DIR",
        "NOTE",
    ];
    let mut names: Vec<&str> = RESERVED_BY_BACKEND.to_vec();
    names.extend(RESERVED_BY_BEDROCK);
    names.extend([
        "AWS_ACCESS_KEY_ID",
        "HTTPS_PROXY",
        "CLAUDE_CONFIG_DIR",
        "NOTE",
    ]);
    // Written out here, so that none leaves the list without a word.
    names.extend([
        "ANTHROPIC_AWS_API_KEY",
        "ANTHROPIC_AWS_BASE_URL",
        "ANTHROPIC_FEDERATION_RULE_ID",
        "ANTHROPIC_FOUNDRY_API_KEY",
        "ANTHROPIC_FOUNDRY_AUTH_TOKEN",
        "ANTHROPIC_FOUNDRY_BASE_URL",
        "ANTHROPIC_FOUNDRY_RESOURCE",
        "ANTHROPIC_GOOGLE_CLOUD_BASE_URL",
        "ANTHROPIC_IDENTITY_TOKEN",
        "ANTHROPIC_IDENTITY_TOKEN_FILE",
        "ANTHROPIC_PROFILE",
        "ANTHROPIC_VERTEX_BASE_URL",
        "CLAUDE_CODE_CUSTOM_OAUTH_URL",
        "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    ]);
    // In small letters, which are the same.
    let variables = names.iter().map(|name| name.to_lowercase());
    let variables = variables.map(|name| json!({ "variable": name, "value": "x" }));
    let body = json!({ "scope": "user", "variables": variables.collect::<Vec<_>>() });
    let path = "/api/secrets/several";
    let made = world.ann.send(Method::POST, path, Some(body)).await;
    assert!(made.status.is_success(), "{}", made.text());
    sqlx::query("INSERT INTO system_secrets SELECT $1, id FROM secrets")
        .bind(world.setup.system)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    for is_limited in [false, true] {
        if is_limited {
            world.set("everybody", only.clone()).await;
        }
        for kind in ["claude", "bash"] {
            let (reply, given) = world.open(kind, None).await;
            assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
            for name in &names {
                let is_given = given.contains(&format!("{}=x", name.to_lowercase()));
                let is_kept_out = is_limited && !harmless.contains(name);
                assert_eq!(is_given, !is_kept_out, "{name} in {kind}, {is_limited}");
            }
        }
    }
    sqlx::query("DELETE FROM secrets")
        .execute(&world.setup.pool)
        .await
        .unwrap();
    world.unset("everybody").await;

    let bedrock = json!({ "bedrock": { "access_key_id": "AKIAFAKEFAKE1234",
        "secret_access_key": "fake+secret/of+nobody", "region": "eu-central-1" } });
    world.secret(&world.ann, "user", "aws", bedrock).await;
    assert!(world
        .opens(None)
        .await
        .contains(&"CLAUDE_CODE_USE_BEDROCK=1".into()));
    world.set("everybody", only).await;
    assert_eq!(world.opens(None).await, [""; 0]);
    world.setup.finish().await;
}

/// A team's manager is no admin: what they save for the team would get everybody round the
/// rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_no_admin_has_saved_is_kept_out() {
    let world = World::new().await;
    let key = |key: &str| json!({ "anthropic_api_key": { "key": key } });
    let of_team = world.secret(&world.lea, "team", "ours", key("lea")).await;
    let note = world
        .secret(&world.lea, "team", "note", env("HOUSE_TOKEN", "x"))
        .await;
    assert!(world
        .opens(None)
        .await
        .contains(&"ANTHROPIC_API_KEY=lea".into()));

    world.set("everybody", rule(&[], false)).await;
    world.is_refused(None, NO_LOGIN).await;
    assert_eq!(world.withheld(of_team).await, NO_KEYS);
    // Other secrets of the team still come.
    assert_eq!(world.withheld(note).await, Value::Null);
    assert_eq!(world.open("bash", None).await.1, ["HOUSE_TOKEN=x"]);

    // It counts who saved the value, and not who changed something else of it.
    let path = format!("/api/secrets/{of_team}");
    let change = async |by: &Client, name: &str, value: Option<&str>| {
        let mut body = json!({ "name": name });
        if let Some(value) = value {
            body["value"] = key(value);
        }
        let reply = by.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    change(&world.root, "renamed", None).await;
    world.is_refused(None, NO_LOGIN).await;
    change(&world.root, "renamed", Some("root")).await;
    change(&world.lea, "ours", None).await;
    let given = world.opens(None).await;
    assert!(given.contains(&"ANTHROPIC_API_KEY=root".into()));
    change(&world.lea, "ours", Some("lea")).await;
    world.is_refused(None, NO_LOGIN).await;

    // One's own is none that was shared, also if one is an admin.
    let own = world.secret(&world.ann, "user", "own", key("own")).await;
    sqlx::query("UPDATE secrets SET set_by_admin = true WHERE id = $1")
        .bind(own)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    world.is_refused(None, NO_LOGIN).await;
    assert_eq!(world.withheld(own).await, NO_KEYS);
    world.setup.finish().await;
}

/// Else a team's manager would lead all whom the rule is for elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn only_admins_change_a_backend_that_a_rule_names() {
    let world = World::new().await;
    let body = json!({ "scope": "team", "team_id": world.team, "kind": "ollama_cloud",
        "name": "cloud", "model": "m", "small_model": "s", "key": "k" });
    let named = id(&world
        .lea
        .send(Method::POST, "/api/backends", Some(body))
        .await);
    let path = format!("/api/backends/{named}");
    let body = json!({ "kind": "ollama_cloud", "name": "cloud", "model": "m", "small_model": "s" });
    let put = async |by: &Client, body: Value| by.send(Method::PUT, &path, Some(body)).await;
    let is_named = async |by: &Client| {
        let listed = by.get("/api/backends").await.json();
        let mut each = listed.as_array().unwrap().iter();
        each.find(|one| one["id"] == json!(named)).unwrap()["is_in_a_rule"].clone()
    };
    let changes = [
        ("model", json!("other")),
        ("small_model", Value::Null),
        ("key", json!("other")),
    ];
    assert_eq!(is_named(&world.lea).await, false);

    // Whomever the rule is for.
    world.set("group=other", rule(&[named], false)).await;
    assert_eq!(is_named(&world.lea).await, true);
    // Who cannot change it does not learn of rules for others.
    assert_eq!(is_named(&world.ann).await, false);
    for (field, value) in &changes {
        let reply = put(&world.lea, with(body.clone(), field, value.clone())).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{field}");
        assert_eq!(error(&reply), IS_NAMED);
    }
    let renamed = with(body.clone(), "name", json!("renamed"));
    let reply = put(&world.lea, renamed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());

    // An admin may, and a token that counts as one here.
    let areas = [("backends", true)];
    let (router, pool) = (&world.setup.router, &world.setup.pool);
    let maker = add_user(pool, "boss", true, &[]).await;
    let program = Client::program(router, pool, maker, &areas).await.1;
    for by in [&world.root, &program] {
        for (field, value) in &changes {
            for body in [
                with(body.clone(), field, value.clone()),
                with(body.clone(), "key", json!("k")),
            ] {
                let reply = put(by, body).await;
                assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
            }
        }
    }

    world.unset("group=other").await;
    let changed = with(body.clone(), "model", json!("other"));
    let reply = put(&world.lea, changed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());

    // A rule that is made while somebody changes it counts too.
    let mut making = pool.begin().await.unwrap();
    sqlx::query(
        "WITH rule AS (INSERT INTO backend_rules (own_backends, own_keys, claude_login)
             VALUES (false, false, false) RETURNING id)
         INSERT INTO backend_rule_backends SELECT id, $1 FROM rule",
    )
    .bind(named)
    .execute(&mut *making)
    .await
    .unwrap();
    let holder = common::process_id(&mut making).await;
    let (reply, ()) = tokio::join!(put(&world.lea, body), async {
        common::wait_for_blocked(pool, holder, 1).await;
        making.commit().await.unwrap();
    });
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());

    // The manager may take it away, which gives nobody more.
    let reply = world.lea.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(world.rules().await[0]["backends"], json!([]));
    world.setup.finish().await;
}

/// Neither replaces the other's unseen, and neither is told of an error.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_who_make_the_same_rule_one_is_told() {
    let world = World::new().await;
    let pool = &world.setup.pool;
    let none = world.root.get(PATH).await.json()["version_of_none"].clone();
    let mut other = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO backend_rules (own_backends, own_keys, claude_login)
         VALUES (false, false, false)",
    )
    .execute(&mut *other)
    .await
    .unwrap();
    let holder = common::process_id(&mut other).await;
    let mine = with(rule(&[], true), "version", none);
    let (reply, ()) = tokio::join!(world.try_set("everybody", mine), async {
        common::wait_for_blocked(pool, holder, 1).await;
        other.commit().await.unwrap();
    });
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(world.rules().await[0]["own_keys"], false);
    world.setup.finish().await;
}

#[tokio::test]
async fn only_admins_make_rules_and_each_change_is_in_the_log() {
    let world = World::new().await;
    let shared = world.backend("global", "shared").await;
    let team = world.backend("team", "team").await;
    let own = world.backend("user", "own").await;
    let before = count(&world.setup.pool, "activity").await;
    for (method, body) in [
        (Method::GET, None),
        (Method::PUT, Some(rule(&[], true))),
        (Method::DELETE, None),
    ] {
        let path = format!("{PATH}?everybody");
        let reply = world.ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }

    let all = rule(&[], true);
    for (whom, body, why) in [
        // Whoever misspells whom it is for must not make it for everybody.
        ("", all.clone(), "must end with ?everybody"),
        ("grup=dev", all.clone(), "must end with ?everybody"),
        ("everybody=no", all.clone(), "must end with ?everybody"),
        (
            "everybody&group=dev",
            all.clone(),
            "must end with ?everybody",
        ),
        ("everybody&x=1", all.clone(), "must end with ?everybody"),
        ("user=ann", all.clone(), "user must be an ID"),
        ("group=%20", all.clone(), "group"),
        ("group=dev", all.clone(), "name must be given for a group"),
        (
            "everybody",
            with(all.clone(), "name", json!("a")),
            "name is only for a group",
        ),
        ("everybody", rule(&[own], true), "somebody's own"),
        ("everybody", rule(&[Uuid::new_v4()], true), "does not exist"),
        (
            "everybody",
            rule(&vec![shared; 501], true),
            "", // The same one, which counts once.
        ),
        (
            "everybody",
            rule(&(0..501).map(Uuid::from_u128).collect::<Vec<_>>(), true),
            "500 at most",
        ),
        (
            "everybody",
            json!({ "backends": [], "own_backends": true, "own_keys": true }),
            "a field of the body is missing",
        ),
    ] {
        let reply = world.try_set(whom, body).await;
        if why.is_empty() {
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
            world.unset("everybody").await;
            continue;
        }
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{whom}");
        assert!(error(&reply).contains(why), "{whom}: {}", error(&reply));
    }
    let nobody = format!("user={}", Uuid::new_v4());
    let reply = world.try_set(&nobody, all.clone()).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(world.rules().await, [Value::Null; 0]);

    let named = with(
        rule(&[team, shared, team], false),
        "name",
        json!(" Developers "),
    );
    world.set("group=a%20%26b", named).await;
    world.set(&world.of_ann(), all.clone()).await;
    world.set("everybody", all.clone()).await;
    let rules = world.rules().await;
    let whom = |n: usize| ["group", "user", "label", "name"].map(|field| rules[n][field].clone());
    let null = Value::Null;
    assert_eq!(
        whom(0),
        [null.clone(), null.clone(), null.clone(), null.clone()]
    );
    let developers = json!("Developers");
    assert_eq!(
        whom(1),
        [json!("a &b"), null.clone(), null.clone(), developers]
    );
    assert_eq!(
        whom(2),
        [
            null.clone(),
            json!(world.setup.ann),
            json!("ann@example.com"),
            null
        ]
    );
    let mut both = [shared, team];
    both.sort();
    assert_eq!(rules[1]["backends"], json!(both));

    // The same again is no change, and nobody undoes what they have not seen.
    let entries_now = count(&world.setup.pool, "activity").await;
    assert_eq!(entries_now, before + 5);
    world.set("everybody", all.clone()).await;
    let seen = rules[0]["version"].clone();
    world
        .set("everybody", with(rule(&[], false), "version", seen.clone()))
        .await;
    let reply = world
        .try_set("everybody", with(all.clone(), "version", seen.clone()))
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let path = format!("{PATH}?everybody");
    let body = json!({ "version": seen });
    let reply = world.root.send(Method::DELETE, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let none = world.root.get(PATH).await.json()["version_of_none"].clone();
    let reply = world
        .try_set("everybody", with(all.clone(), "version", none.clone()))
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    world.unset("everybody").await;
    world.unset("everybody").await;
    world
        .set("everybody", with(all.clone(), "version", none))
        .await;
    assert_eq!(count(&world.setup.pool, "activity").await, entries_now + 3);
    let logged = entries(&world.setup.pool).await;
    let logged: Vec<_> = logged
        .iter()
        .filter(|row| row.action == "set_backend_rule")
        .collect();
    assert_eq!(logged.len(), 8);
    let of_group = logged.iter().find(|row| row.detail["group"] == "a &b");
    let of_group = &of_group.unwrap().detail;
    assert_eq!(of_group["old"], Value::Null);
    assert_eq!(of_group["new"]["backends"], json!(both));

    // A backend that is removed leaves the rules, and what is left allows no other.
    let gone = format!("/api/backends/{team}");
    let reply = world.root.send(Method::DELETE, &gone, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let gone = format!("/api/backends/{shared}");
    let reply = world.root.send(Method::DELETE, &gone, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(world.rules().await[1]["backends"], json!([]));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_does_not_learn_who_users_are_and_changes_count() {
    let world = World::new().await;
    world.set(&world.of_ann(), rule(&[], true)).await;
    let (router, pool) = (&world.setup.router, &world.setup.pool);
    let maker = add_user(pool, "boss", true, &["bosses"]).await;
    for (areas, label, known) in [
        (vec![("backend_rules", false)], Value::Null, json!([])),
        (
            vec![("backend_rules", false), ("users", false)],
            json!("ann@example.com"),
            json!(["bosses", "dev", "leads"]),
        ),
    ] {
        let program = Client::program(router, pool, maker, &areas).await.1;
        let shown = program.get(PATH).await.json();
        assert_eq!(shown["rules"][0]["label"], label);
        assert_eq!(shown["known_groups"], known);
    }

    // To change backends is no right to limit people. No rule is for a token itself.
    let areas = [("backends", true)];
    let program = Client::program(router, pool, maker, &areas).await.1;
    world.backend("global", "shared").await;
    let reply = program.get(PATH).await;
    assert_eq!(reply.json()["code"], "not_in_area", "{}", reply.text());
    let path = format!("{PATH}?everybody");
    let reply = program
        .send(Method::PUT, &path, Some(rule(&[], true)))
        .await;
    assert_eq!(reply.json()["code"], "not_in_area", "{}", reply.text());
    world.set("everybody", rule(&[], false)).await;
    let listed = program.get("/api/backends").await.json();
    assert_eq!(listed[0]["is_allowed"], true);
    assert_eq!(listed[0]["can_use"], false);

    // Four were made so far: the team, two rules and the backend.
    for n in 4..30 {
        world.set("everybody", rule(&[], n % 2 == 0)).await;
    }
    let reply = world.try_set("everybody", rule(&[], true)).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    // The same as before is no change.
    world.set("everybody", rule(&[], false)).await;
    world.setup.finish().await;
}

/// Who can use a shared backend, as an admin is told: by the SQL that decides it.
#[tokio::test(flavor = "multi_thread")]
async fn an_admin_is_told_who_can_really_use_a_backend() {
    let world = World::new().await;
    let pool = &world.setup.pool;
    let of_team = world.backend("team", "b team").await;
    let of_all = world.backend("global", "a shared").await;
    let own = world.backend("user", "c own").await;
    add_user(pool, "blocked", false, &["dev"]).await;
    add_user(pool, "late", false, &["dev"]).await;
    let eve = add_user(pool, "eve", false, &["others"]).await;
    let by_eve = world.setup.client(eve).await;
    for change in [
        "UPDATE users SET blocked = true WHERE subject = 'blocked'",
        "UPDATE users SET last_sign_in = now() - interval '8 days' WHERE subject = 'late'",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }
    let users = async |backend: Uuid| {
        let path = format!("/api/admin/backends/{backend}/users");
        world.root.get(&path).await
    };
    let is = async |backend: Uuid, can: &[&str], kept_out: &[&str], late: &[&str]| {
        let reply = users(backend).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let some = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|n| format!("{n}@example.com")).collect();
            json!({ "count": names.len(), "names": names })
        };
        let wanted = json!({ "can": some(can), "kept_out": some(kept_out), "late": some(late) });
        assert_eq!(reply.json(), wanted);
        // What each of them is told is the same.
        for (name, client) in [("ann", &world.ann), ("eve", &by_eve)] {
            let listed = client.get("/api/backends").await.json();
            let mut each = listed.as_array().unwrap().iter();
            let can_use = each.any(|one| one["id"] == json!(backend) && one["can_use"] == true);
            assert_eq!(can_use, can.contains(&name), "{name}");
        }
    };
    let everybody = ["ann", "eve", "lea", "root"];
    is(of_all, &everybody, &[], &["late"]).await;
    is(of_team, &["ann"], &[], &["late"]).await;
    // A rule that names it only for somebody who is not in the team.
    world.set("everybody", rule(&[of_all], false)).await;
    let to_eve = format!("user={eve}");
    world.set(&to_eve, rule(&[of_team], false)).await;
    is(of_team, &[], &["ann"], &[]).await;
    is(of_all, &["ann", "lea", "root"], &["eve"], &["late"]).await;
    world.set("group=dev", rule(&[of_team], false)).await;
    is(of_team, &["ann"], &[], &["late"]).await;

    // No more names than somebody reads, and how many there are.
    for n in 10..40 {
        add_user(pool, &format!("n{n}"), false, &["dev"]).await;
    }
    let shown = users(of_team).await.json();
    assert_eq!(shown["can"]["count"], 31);
    assert_eq!(shown["can"]["names"].as_array().unwrap().len(), 20);

    // Somebody's own is nobody's business, and all of this is for admins.
    for id in [own, Uuid::new_v4()] {
        assert_eq!(users(id).await.status, StatusCode::NOT_FOUND);
    }
    let path = format!("/api/admin/backends/{of_all}/users");
    for client in [&world.ann, &world.lea] {
        assert_eq!(client.get(&path).await.status, StatusCode::FORBIDDEN);
    }
    world.setup.finish().await;
}
