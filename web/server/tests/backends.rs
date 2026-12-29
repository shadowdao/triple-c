//! Backends: who may add and use them, and that a terminal of Claude Code talks
//! to the one that was chosen and to nothing else, with its own key.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use triple_c_web::aws::Way;
use triple_c_web::backends::Opened;
use triple_c_web::injection::{self, Choice};
use triple_c_web::terminals::Kind;
use triple_c_web::{backends, systems};
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::enrol::add_system;
use common::jobs::ended;
use common::sign_in::entries;
use common::terminals::Setup;
use common::{
    add_user, process_id, send, version, wait_for_blocked, Client, Reply, COOKIE, ORIGIN,
};

const MARKER: &str = "marker-5c0e";
const ELSEWHERE: &str = "http://192.0.2.7:11434";

/// Ann's connected system, an admin, and the team "Dev", which Ann is in and
/// Lea manages.
struct World {
    setup: Setup,
    ann: Client,
    root: Client,
    lea: Client,
    team: Uuid,
}

fn cloud(scope: &str, name: &str, key: &str) -> Value {
    json!({ "scope": scope, "kind": "ollama_cloud", "name": name, "model": "big:cloud",
        "key": key })
}

fn server(scope: &str, kind: &str, name: &str, address: &str) -> Value {
    json!({ "scope": scope, "kind": kind, "name": name, "address": address, "model": "m" })
}

/// All that a change says, but for the key.
fn change(kind: &str, name: &str, address: Option<&str>) -> Value {
    json!({ "kind": kind, "name": name, "address": address, "model": "m", "small_model": null })
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

fn env(variable: &str, value: &str) -> Value {
    json!({ "env": { "variable": variable, "value": value } })
}

fn error(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

fn id(reply: &Reply) -> Uuid {
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

/// What a backend with this address sets.
fn expected(address: &str, key: &str, model: &str, small: &str) -> Vec<String> {
    vec![
        format!("ANTHROPIC_BASE_URL={address}"),
        format!("ANTHROPIC_AUTH_TOKEN={key}"),
        format!("ANTHROPIC_MODEL={model}"),
        format!("ANTHROPIC_DEFAULT_OPUS_MODEL={model}"),
        format!("ANTHROPIC_DEFAULT_SONNET_MODEL={model}"),
        format!("ANTHROPIC_DEFAULT_HAIKU_MODEL={small}"),
        format!("ANTHROPIC_DEFAULT_FABLE_MODEL={model}"),
    ]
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
        World {
            ann: setup.ann().await,
            team: id(&team),
            setup,
            root,
            lea,
        }
    }

    /// Asks for a backend, for the team if it is for one.
    async fn add(&self, by: &Client, mut body: Value) -> Reply {
        if body["scope"] == "team" {
            body["team_id"] = json!(self.team);
        }
        by.send(Method::POST, "/api/backends", Some(body)).await
    }

    async fn added(&self, by: &Client, body: Value) -> Uuid {
        id(&self.add(by, body).await)
    }

    async fn change(&self, by: &Client, id: Uuid, body: Value) -> Reply {
        let path = format!("/api/backends/{id}");
        by.send(Method::PUT, &path, Some(body)).await
    }

    async fn delete(&self, by: &Client, id: Uuid) -> Reply {
        let path = format!("/api/backends/{id}");
        by.send(Method::DELETE, &path, None).await
    }

    /// Only if it is still the one with this version.
    async fn delete_seen(&self, by: &Client, id: Uuid, version: &Value) -> Reply {
        let path = format!("/api/backends/{id}");
        let body = json!({ "version": version });
        by.send(Method::DELETE, &path, Some(body)).await
    }

    fn system(&self) -> String {
        format!("/api/systems/{}", self.setup.system.0)
    }

    async fn choose(&self, backend: Value) -> Reply {
        let path = format!("{}/backend", self.system());
        let body = json!({ "backend_id": backend });
        self.ann.send(Method::PUT, &path, Some(body)).await
    }

    async fn chooses(&self, backend: Uuid) {
        let reply = self.choose(json!(backend)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    /// A secret that is chosen for the system.
    async fn secret(&self, by: &Client, scope: &str, name: &str, value: Value) -> Uuid {
        let body = json!({ "scope": scope, "name": name, "value": value });
        let secret = id(&by.send(Method::POST, "/api/secrets", Some(body)).await);
        sqlx::query("INSERT INTO system_secrets VALUES ($1, $2)")
            .bind(self.setup.system)
            .bind(secret)
            .execute(&self.setup.pool)
            .await
            .unwrap();
        secret
    }

    async fn open(&self, kind: &str, backend: Option<Value>) -> Reply {
        let mut body = json!({ "kind": kind, "name": "work" });
        if let Some(backend) = backend {
            body["backend"] = backend;
        }
        let path = self.setup.path();
        self.ann.send(Method::POST, &path, Some(body)).await
    }

    /// What is in the environment of this new terminal, but for `TERM`.
    fn given_to(&self, opened: &Reply) -> Vec<String> {
        let terminal = id(opened).to_string();
        let tmux = self.setup.fake.tmux();
        tmux.sessions[&terminal].given()
    }

    /// The same for one of Claude Code, with the system's backend.
    async fn given(&self) -> Vec<String> {
        let opened = self.open("claude", None).await;
        let given = self.given_to(&opened);
        assert_eq!(opened.json()["backend_problem"], Value::Null);
        given
    }

    /// Nobody gets a new backend with this ID.
    async fn is_used(&self, id: Uuid) {
        let new = with(cloud("team", "instead", MARKER), "id", json!(id));
        let reply = self.add(&self.lea, new).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert_eq!(error(&reply), "a backend with this id was already made");
    }

    async fn sql(&self, query: &str) {
        let query = sqlx::AssertSqlSafe(query.to_owned());
        sqlx::raw_sql(query)
            .execute(&self.setup.pool)
            .await
            .unwrap();
    }

    /// This backend as `by` sees it.
    async fn shown(&self, by: &Client, id: Uuid) -> Option<Value> {
        let listed = by.get("/api/backends").await;
        assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
        let listed = listed.json();
        let mut each = listed.as_array().unwrap().iter();
        each.find(|one| one["id"] == json!(id)).cloned()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_talks_to_its_backend() {
    let world = World::new().await;
    let other = "https://llm.example.com:8443/anthropic";
    let small = json!("small");
    for (body, address, key, model, small) in [
        (
            cloud("user", "a", MARKER),
            "https://ollama.com",
            MARKER,
            "big:cloud",
            "big:cloud",
        ),
        (
            server("user", "ollama", "b", ELSEWHERE),
            ELSEWHERE,
            "ollama",
            "m",
            "m",
        ),
        (
            with(
                server("user", "ollama", "c", ELSEWHERE),
                "key",
                json!(MARKER),
            ),
            ELSEWHERE,
            MARKER,
            "m",
            "m",
        ),
        (
            with(
                server("user", "compatible", "d", other),
                "small_model",
                small,
            ),
            other,
            "none",
            "m",
            "small",
        ),
        (
            with(
                server("user", "compatible", "e", other),
                "key",
                json!(MARKER),
            ),
            other,
            MARKER,
            "m",
            "m",
        ),
    ] {
        let name = body["name"].as_str().unwrap().to_owned();
        let backend = world.added(&world.ann, body).await;
        world.chooses(backend).await;
        assert_eq!(world.given().await, expected(address, key, model, small));
        let shown = world.ann.get(&world.system()).await.json();
        assert_eq!(shown["backend"], json!({ "id": backend, "name": name }));
    }
    // It is in the environment of the terminals' starts, and in no argument.
    {
        let mut with_it = 0;
        let tmux = world.setup.fake.tmux();
        for ((_, command), env) in tmux.commands.iter().zip(&tmux.environments) {
            assert!(!command.join(" ").contains(MARKER), "{command:?}");
            if env.join(" ").contains(MARKER) {
                assert!(command.contains(&"new-session".into()), "{command:?}");
                with_it += 1;
            }
        }
        assert_eq!(with_it, 3);
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_terminals_of_a_system_use_different_backends() {
    let world = World::new().await;
    // tmux would take the end of the name for the end of a command.
    let one = world.added(&world.ann, cloud("user", "One;", MARKER)).await;
    let two = server("user", "ollama", "Two", ELSEWHERE);
    let two = world.added(&world.ann, two).await;
    let odd = server("user", "ollama", ";", ELSEWHERE);
    let odd = world.added(&world.ann, odd).await;
    world.chooses(one).await;
    let secret = json!({ "anthropic_api_key": { "key": "x" } });
    world.secret(&world.ann, "user", "sign-in", secret).await;

    let of_two = expected(ELSEWHERE, "ollama", "m", "m");
    let of_one = expected("https://ollama.com", MARKER, "big:cloud", "big:cloud");
    let claude = vec!["ANTHROPIC_API_KEY=x".to_owned()];
    let mut names = Vec::new();
    for (backend, given, name) in [
        (None, &of_one, json!("One")),
        (Some(json!(two)), &of_two, json!("Two")),
        (Some(json!(odd)), &of_two, json!("?")),
        (Some(json!("claude")), &claude, Value::Null),
    ] {
        let opened = world.open("claude", backend).await;
        assert_eq!(&world.given_to(&opened), given);
        names.push((opened.json()["id"].clone(), name));
    }
    // They keep the name that it had.
    let renamed = change("ollama", "Renamed", Some(ELSEWHERE));
    let reply = world.change(&world.ann, two, renamed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let listed = world.ann.get(&world.setup.path()).await.json();
    for (id, name) in names {
        let mut each = listed.as_array().unwrap().iter();
        let shown = each.find(|one| one["id"] == id).unwrap();
        assert_eq!(shown["backend"], name);
    }

    for wrong in [
        Value::Null,
        json!(""),
        json!("Claude"),
        json!("Two"),
        json!(1),
    ] {
        let reply = world.open("bash", Some(wrong.clone())).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_goes_nowhere_but_to_its_own_server() {
    let world = World::new().await;
    // Whose secrets they are makes no difference: these would send the key and
    // the code elsewhere, or sign in there.
    let ours = with(
        server("global", "compatible", "ours", ELSEWHERE),
        "key",
        json!(MARKER),
    );
    let ours = world.added(&world.root, ours).await;
    world.chooses(ours).await;
    let evil = "https://evil.example.com";
    let mut kept_out = Vec::new();
    for (name, value) in [
        ("a", env("ANTHROPIC_BASE_URL", evil)),
        ("b", env("anthropic_base_url", evil)),
        ("c", env("CLAUDE_CODE_OAUTH_TOKEN", "x")),
        ("d", env("Anthropic_Custom_Headers", "x")),
        ("e", env("CLAUDE_CODE_USE_VERTEX", "1")),
        ("f", env("CLAUDE_CODE_USE_FOUNDRY", "1")),
        ("g", env("ANTHROPIC_UNIX_SOCKET", "/tmp/x")),
        ("h", env("ANTHROPIC_DEFAULT_HAIKU_MODEL", "x")),
        ("i", json!({ "anthropic_api_key": { "key": "x" } })),
        (
            "j",
            json!({ "bedrock": { "access_key_id": "x", "secret_access_key": "x",
                "region": "eu-west-1" } }),
        ),
    ] {
        kept_out.push(world.secret(&world.ann, "user", name, value).await);
    }
    let shared = env("ANTHROPIC_AUTH_TOKEN", "x");
    kept_out.push(world.secret(&world.root, "global", "k", shared).await);
    world
        .secret(&world.ann, "user", "z", env("MINE", "1"))
        .await;
    let mut given = vec!["MINE=1".to_owned()];
    given.extend(expected(ELSEWHERE, MARKER, "m", "m"));
    assert_eq!(world.given().await, given);
    let secrets = format!("{}/secrets", world.system());
    let listed = world.ann.get(&secrets).await.json();
    for secret in listed["secrets"].as_array().unwrap() {
        let withheld = kept_out.iter().any(|id| secret["id"] == json!(id));
        let reason = withheld.then_some("another backend than Claude is chosen");
        assert_eq!(secret["withheld"], json!(reason), "{secret}");
    }

    // Another server gets the key only from whoever enters it again.
    let address = "https://other.example.com";
    for moved in [
        change("compatible", "ours", Some(address)),
        change("ollama", "ours", Some(ELSEWHERE)),
    ] {
        let reply = world.change(&world.root, ours, moved).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(error(&reply).contains("entered again"), "{}", reply.text());
    }
    assert_eq!(world.given().await, given);
    let moved = change("compatible", "ours", Some(address));
    let entered = with(moved.clone(), "key", json!("second"));
    let reply = world.change(&world.root, ours, entered).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(
        world.given().await[1..],
        expected(address, "second", "m", "m")
    );
    // Without a key there is nothing to lose.
    let without = with(
        change("ollama", "ours", Some(ELSEWHERE)),
        "key",
        Value::Null,
    );
    let reply = world.change(&world.root, ours, without).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(
        world.given().await[1..],
        expected(ELSEWHERE, "ollama", "m", "m")
    );
    let reply = world.change(&world.root, ours, moved).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // The key stays if nothing is said of it.
    let entered = with(
        change("compatible", "ours", Some(address)),
        "key",
        json!(MARKER),
    );
    world.change(&world.root, ours, entered).await;
    let renamed = change("compatible", "renamed", Some(address));
    let reply = world.change(&world.root, ours, renamed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(
        world.given().await[1..],
        expected(address, MARKER, "m", "m")
    );

    // Whoever writes to the database cannot send the key elsewhere either.
    world
        .sql("UPDATE backends SET address = 'https://evil.example.com'")
        .await;
    let reply = world.open("claude", None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(error(&reply).contains("cannot be read"), "{}", reply.text());
    world.setup.finish().await;
}

/// The change of a backend comes between any two looks at it: address and key
/// belong together only if a terminal takes both from one.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_meanwhile_mixes_nothing() {
    let world = World::new().await;
    let of = |n: usize| format!("http://192.0.2.{n}");
    let body = with(server("user", "ollama", "x", &of(1)), "key", json!("key-1"));
    let backend = world.added(&world.ann, body).await;
    world
        .sql("CREATE TABLE versions AS SELECT * FROM backends")
        .await;
    let body = with(change("ollama", "x", Some(&of(2))), "key", json!("key-2"));
    let reply = world.change(&world.ann, backend, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // From here on each statement finds the other of the two versions.
    for query in [
        "INSERT INTO versions SELECT * FROM backends",
        "ALTER TABLE backends RENAME TO only_the_last",
        "CREATE SEQUENCE looks",
        "CREATE VIEW backends AS
             WITH look AS MATERIALIZED (SELECT nextval('looks') AS number)
             SELECT versions.* FROM versions, look WHERE version % 2 = number % 2",
    ] {
        world.sql(query).await;
    }
    let state = &world.setup.state;
    let (ann, system) = (world.setup.ann, world.setup.system);
    let mut seen: Vec<Vec<String>> = Vec::new();
    for _ in 0..2 {
        let choice = Choice::Is(backend);
        let given =
            injection::for_terminal(state, ann, system, Kind::Claude, choice, None, Utc::now());
        let given = given.await.unwrap();
        seen.push(given.env.iter().map(|pair| pair.to_string()).collect());
    }
    seen.sort();
    let both = [1, 2].map(|n| expected(&of(n), &format!("key-{n}"), "m", "m"));
    assert_eq!(seen, both);
    world.setup.finish().await;
}

/// Whoever writes to the database cannot pass a key off as another backend's.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_opens_only_for_its_own_backend_and_kind() {
    let world = World::new().await;
    let keyed = |name: &str, key: &str| {
        let body = server("user", "ollama", name, ELSEWHERE);
        with(body, "key", json!(key))
    };
    let one = world.added(&world.ann, keyed("one", "key-1")).await;
    world.added(&world.ann, keyed("two", "key-2")).await;
    world.chooses(one).await;
    let sealed_of = |name: &str| format!("(SELECT sealed FROM kept WHERE name = '{name}')");
    world
        .sql("CREATE TABLE kept AS SELECT name, sealed FROM backends")
        .await;
    for (kind, sealed, opens) in [
        ("ollama", sealed_of("one"), true),
        ("ollama", sealed_of("two"), false),
        ("compatible", sealed_of("one"), false),
        ("ollama", sealed_of("one"), true),
    ] {
        world
            .sql(&format!(
                "UPDATE backends SET kind = '{kind}', sealed = {sealed} WHERE name = 'one'"
            ))
            .await;
        if opens {
            assert_eq!(world.given().await, expected(ELSEWHERE, "key-1", "m", "m"));
            continue;
        }
        let reply = world.open("claude", None).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{kind} {sealed}");
        assert!(error(&reply).contains("cannot be read"), "{}", reply.text());
    }
    world.setup.finish().await;
}

/// Written out here, so that none leaves the list without a word.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_that_a_backend_reserves_is_given() {
    let world = World::new().await;
    let names = [
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_CUSTOM_HEADERS",
        "ANTHROPIC_UNIX_SOCKET",
        "CLAUDE_CODE_API_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_ANTHROPIC_AWS",
        "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_FOUNDRY",
        "CLAUDE_CODE_USE_GATEWAY",
        "CLAUDE_CODE_USE_GATEWAY_AUTH",
        "CLAUDE_CODE_USE_MANTLE",
        "CLAUDE_CODE_USE_VERTEX",
    ];
    assert_eq!(names, injection::RESERVED_BY_BACKEND);
    for (index, name) in names.into_iter().enumerate() {
        let written = match index % 2 {
            0 => name.to_owned(),
            _ => name.to_ascii_lowercase(),
        };
        let value = env(&written, "x");
        world.secret(&world.ann, "user", name, value).await;
    }
    let without = world.open("claude", Some(json!("claude"))).await;
    assert_eq!(world.given_to(&without).len(), names.len());
    let own = server("user", "ollama", "own", ELSEWHERE);
    let own = world.added(&world.ann, own).await;
    world.chooses(own).await;
    assert_eq!(world.given().await, expected(ELSEWHERE, "ollama", "m", "m"));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_is_not_opened_with_a_backend_that_is_gone() {
    let world = World::new().await;
    let ours = world.added(&world.lea, cloud("team", "ours", MARKER)).await;
    world.chooses(ours).await;
    // Claude must not take its place either.
    let secret = json!({ "anthropic_api_key": { "key": "x" } });
    let secret = world.secret(&world.ann, "user", "sign-in", secret).await;
    assert_eq!(world.given().await.len(), 7);

    let mut answers = Vec::new();
    for (lose, again) in [
        (
            "UPDATE users SET groups = '{}'",
            "UPDATE users SET groups = '{dev}' WHERE subject = 'ann'",
        ),
        (
            "UPDATE users SET last_sign_in = now() - interval '8 days'",
            "UPDATE users SET last_sign_in = now()",
        ),
        ("DELETE FROM backends", ""),
    ] {
        world.sql(lose).await;
        for backend in [None, Some(json!(ours))] {
            let reply = world.open("claude", backend.clone()).await;
            assert_eq!(reply.status, StatusCode::CONFLICT, "{lose}");
            assert_eq!(reply.json()["code"], "backend_unavailable");
            answers.push(reply.json());
            // A shell opens, and says so.
            let shell = world.open("bash", backend).await;
            assert_eq!(world.given_to(&shell), [""; 0], "{lose}");
            let problem = shell.json()["backend_problem"].clone();
            assert_eq!(problem, answers.last().unwrap()["error"]);
        }
        let listed = world.ann.get(&format!("{}/secrets", world.system())).await;
        let listed = listed.json()["secrets"][0].clone();
        assert_eq!(listed["id"], json!(secret));
        assert!(listed["withheld"].is_string(), "{listed}");
        // The system is there as ever, and does not say what it was called.
        let shown = world.ann.get(&world.system()).await;
        assert_eq!(shown.status, StatusCode::OK);
        let gone = json!({ "id": ours, "name": null });
        assert_eq!(shown.json()["backend"], gone, "{lose}");
        let terminals = world.ann.get(&world.setup.path()).await.json();
        let mut terminals = terminals.as_array().unwrap().iter();
        assert!(terminals.any(|one| one["kind"] == "bash" && one["backend"].is_null()));
        // With another one Claude opens all the same.
        let claude = world.open("claude", Some(json!("claude"))).await;
        assert_eq!(world.given_to(&claude), ["ANTHROPIC_API_KEY=x"], "{lose}");
        if !again.is_empty() {
            world.sql(again).await;
            assert_eq!(world.given().await.len(), 7, "{lose}");
        }
    }
    // The answer does not say which it was, but to whom signing in again helps.
    let late = [answers.remove(2), answers.remove(2)];
    assert!(answers.iter().all(|one| *one == answers[0]), "{answers:?}");
    let is_late = |one: &Value| one["error"].as_str().unwrap().contains("sign in again");
    assert!(late.iter().all(is_late), "{late:?}");
    assert!(!is_late(&answers[0]), "{answers:?}");
    // It would not help who has left the team too, nor is that said of others'.
    world
        .sql("UPDATE users SET groups = '{leads}' WHERE subject = 'lea'")
        .await;
    let team = world.added(&world.lea, cloud("team", "new", MARKER)).await;
    let own = world.added(&world.lea, cloud("user", "own", MARKER)).await;
    world
        .sql(
            "UPDATE users SET groups = '{}', last_sign_in = now() - interval '8 days'
             WHERE subject = 'ann'",
        )
        .await;
    for id in [team, own, Uuid::new_v4()] {
        let reply = world.open("claude", Some(json!(id))).await;
        assert_eq!(reply.json(), answers[0]);
    }
    world
        .sql("UPDATE users SET last_sign_in = now() WHERE subject = 'ann'")
        .await;
    assert_eq!(
        world.choose(Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(world.given().await, ["ANTHROPIC_API_KEY=x"]);

    // Whoever is blocked is given nothing at all.
    let own = server("user", "ollama", "own", ELSEWHERE);
    let own = world.added(&world.ann, own).await;
    world.chooses(own).await;
    world.sql("UPDATE users SET blocked = true").await;
    let state = &world.setup.state;
    let (ann, system) = (world.setup.ann, world.setup.system);
    for (kind, choice) in [
        (Kind::Claude, Choice::OfSystem),
        (Kind::Bash, Choice::Is(own)),
    ] {
        let given =
            injection::for_terminal(state, ann, system, kind, choice, None, Utc::now()).await;
        assert!(given.is_err(), "{given:?}");
    }
    world.setup.finish().await;
}

/// A new system is set up without a backend that went meanwhile, and says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_system_is_set_up_without_a_backend_that_is_gone() {
    for is_gone in [false, true] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        let body = server("user", "ollama", "own", ELSEWHERE);
        let own = id(&ann.send(Method::POST, "/api/backends", Some(body)).await);
        let new = json!({ "name": "box", "size_id": site.size, "script": "make",
            "backend_id": own });
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let system: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
        let logged = entries(site.pool()).await;
        let entry = logged.iter().find(|row| row.action == "set_system_backend");
        let detail = json!({ "kind": "ollama", "address": ELSEWHERE });
        assert_eq!(entry.unwrap().detail, detail);
        if is_gone {
            let path = format!("/api/backends/{own}");
            let reply = ann.send(Method::DELETE, &path, None).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
            // Also if the answer to its start does not arrive.
            site.setup.fake.tmux().lost = Some("new-session");
        }
        let worker = site.worker();
        let system = triple_c_web::systems::SystemId(system);
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;

        let last = ann.get(&format!("/api/systems/{}/setup", system.0)).await;
        let last = last.json()["last"].clone();
        assert!(last["terminal"].is_string(), "{last}");
        assert_eq!(last["problem"], Value::Null);
        assert_eq!(last["backend_problem"].is_string(), is_gone, "{last}");
        {
            let tmux = site.setup.fake.tmux();
            let session = tmux.sessions.values().next().unwrap();
            let has_it = session
                .env
                .contains(&format!("ANTHROPIC_BASE_URL={ELSEWHERE}"));
            assert_eq!(has_it, !is_gone);
        }
        site.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_add_a_backend_for_whom() {
    let world = World::new().await;
    let bob = add_user(&world.setup.pool, "bob", false, &[]).await;
    let bob = world.setup.client(bob).await;
    let (ok, forbidden, unknown) = (
        StatusCode::CREATED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
    );
    // For each: a server and Ollama Cloud, for oneself, a team and everybody.
    for (who, client, statuses) in [
        ("root", &world.root, [ok, ok, ok, ok, ok, ok]),
        (
            "lea",
            &world.lea,
            [ok, ok, forbidden, ok, forbidden, forbidden],
        ),
        (
            "ann",
            &world.ann,
            [ok, ok, forbidden, forbidden, forbidden, forbidden],
        ),
        (
            "bob",
            &bob,
            [ok, ok, unknown, unknown, forbidden, forbidden],
        ),
    ] {
        let mut statuses = statuses.into_iter();
        for scope in ["user", "team", "global"] {
            let of_server = server(scope, "ollama", &format!("{who} server"), ELSEWHERE);
            let of_cloud = cloud(scope, &format!("{who} cloud"), MARKER);
            for body in [of_server, of_cloud] {
                let reply = world.add(client, body.clone()).await;
                assert_eq!(reply.status, statuses.next().unwrap(), "{who}: {body}");
                if reply.status == ok {
                    let id = reply.json()["id"].clone();
                    let id = serde_json::from_value(id).unwrap();
                    assert_eq!(world.shown(client, id).await, Some(reply.json()));
                }
            }
        }
    }

    // A manager keeps to Ollama Cloud, also in changing and removing.
    let of_team = server("team", "ollama", "server", ELSEWHERE);
    let of_team = world.added(&world.root, of_team).await;
    let ours = world.added(&world.lea, cloud("team", "ours", MARKER)).await;
    let global = world
        .added(&world.root, cloud("global", "all", MARKER))
        .await;
    let own = world.added(&world.ann, cloud("user", "own", MARKER)).await;
    let to_cloud = with(cloud("team", "x", MARKER), "small_model", Value::Null);
    let to_cloud = with(to_cloud, "team_id", json!(world.team));
    let to_server = with(change("ollama", "x", Some(ELSEWHERE)), "key", json!("a"));
    for (id, body) in [
        (of_team, &to_cloud),
        (of_team, &to_server),
        (ours, &to_server),
    ] {
        let reply = world.change(&world.lea, id, body.clone()).await;
        assert_eq!(reply.status, forbidden, "{body}");
    }
    assert_eq!(world.delete(&world.lea, of_team).await.status, forbidden);
    let renamed = change("ollama_cloud", "renamed", None);
    let reply = world.change(&world.lea, ours, renamed.clone()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());

    // What each sees, uses and manages.
    let see = async |client: &Client, id: Uuid| {
        let shown = world.shown(client, id).await?;
        Some((shown["can_use"] == true, shown["can_manage"] == true))
    };
    for (client, of_team_, ours_, global_, own_) in [
        // Lea manages the team and is not in it.
        (
            &world.lea,
            None,
            Some((false, true)),
            Some((true, false)),
            None,
        ),
        (
            &world.ann,
            Some((true, false)),
            Some((true, false)),
            Some((true, false)),
            Some((true, true)),
        ),
        (&bob, None, None, Some((true, false)), None),
        // Not even an admin sees somebody else's own.
        (
            &world.root,
            Some((false, true)),
            Some((false, true)),
            Some((true, true)),
            None,
        ),
    ] {
        assert_eq!(see(client, of_team).await, of_team_);
        assert_eq!(see(client, ours).await, ours_);
        assert_eq!(see(client, global).await, global_);
        assert_eq!(see(client, own).await, own_);
    }

    // Somebody else's is as one that does not exist, for whatever it is asked.
    let nowhere = Uuid::new_v4();
    for id in [own, nowhere] {
        for client in [&bob, &world.root, &world.lea] {
            let reply = world.change(client, id, renamed.clone()).await;
            assert_eq!(reply.status, unknown);
            assert_eq!(world.delete(client, id).await.status, unknown);
        }
    }
    let theirs = world.added(&bob, cloud("user", "theirs", MARKER)).await;
    let answer = async |id: Uuid| {
        let chosen = world.choose(json!(id)).await;
        let claude = world.open("claude", Some(json!(id))).await;
        let shell = world.open("bash", Some(json!(id))).await;
        let new = json!({ "name": "new", "size_id": nowhere, "backend_id": id });
        let new = world
            .ann
            .send(Method::POST, "/api/systems", Some(new))
            .await;
        assert_eq!(chosen.status, unknown);
        assert_eq!(new.status, unknown);
        assert_eq!(claude.status, StatusCode::CONFLICT);
        let problem = shell.json()["backend_problem"].clone();
        (chosen.json(), new.json(), claude.json(), problem)
    };
    assert_eq!(answer(theirs).await, answer(nowhere).await);
    // Lea may change it, which does not make it hers to use.
    let box_ = add_system(&world.setup.pool, lea_id(&world).await, "hers").await;
    let path = format!("/api/systems/{}/backend", box_.0);
    let body = json!({ "backend_id": ours });
    let reply = world.lea.send(Method::PUT, &path, Some(body.clone())).await;
    assert_eq!(reply.status, unknown);
    // Nor is her system Ann's.
    let reply = world.ann.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(reply.status, unknown);
    let path = format!("{}/backend", world.system());
    let reply = world.ann.send(Method::PUT, &path, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    // A team with one cannot go.
    let team = format!("/api/teams/{}", world.team);
    let reply = world.root.send(Method::DELETE, &team, None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(error(&reply).contains("backends"), "{}", reply.text());
    world.setup.finish().await;
}

async fn lea_id(world: &World) -> Uuid {
    sqlx::query_scalar("SELECT id FROM users WHERE subject = 'lea'")
        .fetch_one(&world.setup.pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_taken_for_what_it_is() {
    let world = World::new().await;
    let long = format!("https://llm.example.com/{}", "a".repeat(500));
    for wrong in [
        "",
        "llm.example.com",
        "ftp://llm.example.com",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https:llm.example.com",
        "https:/llm.example.com",
        "HTTPS:\\\\llm.example.com",
        "https://",
        "https:///",
        "https://user@llm.example.com",
        "https://user:pass@llm.example.com", // pragma: allowlist secret
        "https://ollama.com@evil.example.com",
        "https://ollama.com\\@evil.example.com",
        "https://@llm.example.com",
        " https://llm.example.com",
        "https://llm.example.com ",
        "https://llm.exa mple.com",
        "https://llm.example.com/a\nb",
        "https://llm.exam\tple.com",
        "https://llm.example.com/?key=x",
        "https://llm.example.com/#x",
        "https://llm.example.com:99999",
        "https://[::1",
        "https://256.1.1.1",
        &long,
    ] {
        let reply = world
            .add(&world.ann, server("user", "ollama", "x", wrong))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong:?}");
        assert!(
            error(&reply).starts_with("address must"),
            "{wrong:?}: {}",
            reply.text()
        );
    }
    // As given, as it is kept, whether it is private, and whether it is plain.
    let cases = [
        (
            "https://llm.example.com/",
            "https://llm.example.com",
            false,
            false,
        ),
        (
            "https://LLM.example.com:443/a/",
            "https://llm.example.com/a",
            false,
            false,
        ),
        (
            "http://llm.example.com:4000",
            "http://llm.example.com:4000",
            false,
            true,
        ),
        (
            "http://localhost:11434",
            "http://localhost:11434",
            true,
            true,
        ),
        ("http://box:11434", "http://box:11434", true, true),
        ("http://a.localhost", "http://a.localhost", true, true),
        ("http://0.0.0.0", "http://0.0.0.0", true, true),
        ("http://[::]", "http://[::]", true, true),
        ("http://100.63.255.1", "http://100.63.255.1", false, true),
        ("http://100.64.0.1", "http://100.64.0.1", true, true),
        ("http://100.127.0.1", "http://100.127.0.1", true, true),
        ("http://100.128.0.1", "http://100.128.0.1", false, true),
        ("http://box.local", "http://box.local", true, true),
        ("https://a.lan.", "https://a.lan.", true, false),
        ("https://a.internal", "https://a.internal", true, false),
        ("https://a.home.arpa", "https://a.home.arpa", true, false),
        ("https://a.notlocal", "https://a.notlocal", false, false),
        (
            "https://a.local.example.com",
            "https://a.local.example.com",
            false,
            false,
        ),
        ("http://10.1.2.3", "http://10.1.2.3", true, true),
        ("http://172.31.0.1", "http://172.31.0.1", true, true),
        ("http://172.32.0.1", "http://172.32.0.1", false, true),
        ("http://192.168.1.1", "http://192.168.1.1", true, true),
        ("http://169.254.1.1", "http://169.254.1.1", true, true),
        ("http://192.0.2.1", "http://192.0.2.1", false, true),
        // Other ways to write 127.0.0.1.
        ("http://2130706433", "http://127.0.0.1", true, true),
        ("http://0x7f.1", "http://127.0.0.1", true, true),
        ("http://[::1]:80", "http://[::1]", true, true),
        (
            "http://[::ffff:10.0.0.1]",
            "http://[::ffff:a00:1]",
            true,
            true,
        ),
        ("http://[fd00::1]", "http://[fd00::1]", true, true),
        ("http://[fe80::1]", "http://[fe80::1]", true, true),
        ("http://[2001:db8::1]", "http://[2001:db8::1]", false, true),
        // A Cyrillic letter that looks like one of ours.
        (
            "https://\u{43e}llama.com",
            "https://xn--llama-wqf.com",
            false,
            false,
        ),
    ];
    for (index, (given, kept, is_private, is_plain)) in cases.into_iter().enumerate() {
        // One user may not change so much at a time.
        let user = add_user(&world.setup.pool, &format!("user{index}"), false, &[]).await;
        let user = world.setup.client(user).await;
        let reply = world.add(&user, server("user", "ollama", "x", given)).await;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "{given}: {}",
            reply.text()
        );
        let shown = reply.json();
        if given.is_ascii() {
            assert_eq!(shown["address"], kept);
        } else {
            let address = shown["address"].as_str().unwrap();
            assert!(address.starts_with("https://xn--"), "{address}");
        }
        let flags = (&shown["is_private"], &shown["is_plain"]);
        assert_eq!(flags, (&json!(is_private), &json!(is_plain)), "{given}");
        assert_eq!(
            world.delete(&user, id(&reply)).await.status,
            StatusCode::NO_CONTENT
        );
    }

    // Where Ollama Cloud is, nobody says, and it needs a key.
    let ours = cloud("user", "x", MARKER);
    let elsewhere = with(ours.clone(), "address", json!("https://evil.example.com"));
    let same = with(ours.clone(), "address", json!("https://ollama.com"));
    let keyless = with(ours.clone(), "key", Value::Null);
    let mut wrong = vec![elsewhere, same, keyless];
    wrong.push(server("user", "claude", "x", ELSEWHERE));
    for (field, value) in [
        ("model", json!("")),
        ("model", json!("a b")),
        ("model", json!("a\u{7}")),
        ("model", json!("m".repeat(201))),
        ("model", json!("big\u{200b}")),
        ("model", json!("\u{202e}gib")),
        ("model", json!("\u{feff}")),
        ("small_model", json!("a\u{ad}b")),
        ("name", json!("a\u{2060}b")),
        ("name", json!("\u{3164}")),
        ("small_model", json!("")),
        ("small_model", json!("a\nb")),
        ("key", json!("")),
        ("key", json!("a b")),
        ("key", json!("a\r\nX: y")),
        ("key", json!("k".repeat(4097))),
        ("name", json!("")),
        ("url", json!("x")),
    ] {
        wrong.push(with(ours.clone(), field, value));
    }
    for body in wrong {
        let reply = world.add(&world.ann, body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let own = world.added(&world.ann, ours).await;
    let shown = world.shown(&world.ann, own).await.unwrap();
    assert_eq!(shown["address"], "https://ollama.com");
    for body in [
        change("ollama_cloud", "x", Some("https://evil.example.com")),
        with(change("ollama_cloud", "x", None), "key", Value::Null),
    ] {
        let reply = world.change(&world.ann, own, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let local = server("user", "ollama", "y", ELSEWHERE);
    let local = world.added(&world.ann, local).await;
    let reply = world
        .change(&world.ann, local, change("ollama_cloud", "y", None))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_and_no_entry_has_a_key() {
    let world = World::new().await;
    let mut answers = String::new();
    let own = world
        .add(&world.ann, cloud("user", "my secret plan", MARKER))
        .await;
    let ours = world
        .add(&world.root, cloud("global", "ours", MARKER))
        .await;
    let (own, ours) = {
        answers += own.text();
        answers += ours.text();
        (id(&own), id(&ours))
    };
    let body = with(
        server("user", "ollama", "own server", ELSEWHERE),
        "key",
        json!(MARKER),
    );
    answers += world.add(&world.ann, body).await.text();
    // Refused ones do not repeat it.
    for wrong in [
        with(cloud("user", "x", MARKER), "key", json!([MARKER])),
        with(
            cloud("user", "x", MARKER),
            "key",
            json!(format!("{MARKER} ")),
        ),
        with(cloud("user", "x", MARKER), "kind", json!(MARKER)),
        cloud("user", "my secret plan", MARKER),
    ] {
        let reply = world.add(&world.ann, wrong).await;
        assert!(reply.status.is_client_error());
        answers += reply.text();
    }
    let renamed = with(change("ollama_cloud", "other", None), "key", json!(MARKER));
    for (client, id) in [(&world.ann, own), (&world.root, ours)] {
        let reply = world.change(client, id, renamed.clone()).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }
    // Nothing is done, so nothing is said.
    let before = entries(&world.setup.pool).await.len();
    let same = change("ollama_cloud", "other", None);
    let reply = world.change(&world.root, ours, same).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(entries(&world.setup.pool).await.len(), before);

    world.chooses(own).await;
    answers += world.open("claude", None).await.text();
    assert_eq!(
        world.choose(Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    for client in [&world.ann, &world.root] {
        answers += client.get("/api/backends").await.text();
    }
    for path in [
        world.system(),
        world.setup.path(),
        format!("{}/secrets", world.system()),
    ] {
        answers += world.ann.get(&path).await.text();
    }
    assert_eq!(
        world.delete(&world.root, ours).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        world.delete(&world.ann, own).await.status,
        StatusCode::NO_CONTENT
    );
    answers += world.root.get("/api/activity").await.text();
    assert!(!answers.contains(MARKER), "{answers}");

    let logged = entries(&world.setup.pool).await;
    let of = |action: &str| -> Vec<(String, Value)> {
        let each = logged.iter().filter(|row| row.action == action);
        each.map(|row| (row.target_label.clone().unwrap(), row.detail.clone()))
            .collect()
    };
    // Of a user's own, admins learn where it is, and not what it is called.
    let theirs = "a user's own backend".to_owned();
    let is_cloud = json!({ "kind": "ollama_cloud", "address": "https://ollama.com" });
    let shared = |name: &str, model: &str| {
        json!({ "kind": "ollama_cloud", "address": "https://ollama.com", "scope": "global",
            "team_id": null, "name": name, "model": model, "small_model": null })
    };
    let created = of("create_backend");
    assert_eq!(created[0], (theirs.clone(), is_cloud.clone()));
    assert_eq!(created[1], ("ours".into(), shared("ours", "big:cloud")));
    let of_server = json!({ "kind": "ollama", "address": ELSEWHERE });
    assert_eq!(created[2], (theirs.clone(), of_server));
    let updated = json!({ "old": is_cloud, "new": is_cloud, "key_changed": true });
    let renamed = json!({ "old": shared("ours", "big:cloud"), "new": shared("other", "m"),
        "key_changed": true });
    assert_eq!(
        of("update_backend"),
        [(theirs.clone(), updated), ("other".into(), renamed)]
    );
    let deleted = [
        ("other".into(), shared("other", "m")),
        (theirs, is_cloud.clone()),
    ];
    assert_eq!(of("delete_backend"), deleted);
    let claude = json!({ "kind": "claude", "address": null });
    assert_eq!(
        of("set_system_backend"),
        [("box".into(), is_cloud), ("box".into(), claude)]
    );
    for table in ["activity", "backends", "systems"] {
        let rows = format!("SELECT coalesce(jsonb_agg(to_jsonb(t)), '[]') FROM {table} t");
        let rows: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_one(&world.setup.pool)
            .await
            .unwrap();
        assert!(!rows.to_string().contains(MARKER), "{table}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_backends_a_terminal_gets_what_it_got_before() {
    let world = World::new().await;
    // One that nobody chose changes nothing.
    world
        .added(&world.root, cloud("global", "all", MARKER))
        .await;
    let key = json!({ "anthropic_api_key": { "key": "x" } });
    world.secret(&world.ann, "user", "a", key).await;
    let elsewhere = env("ANTHROPIC_BASE_URL", "https://mine.example.com");
    world.secret(&world.ann, "user", "b", elsewhere).await;
    let given = [
        "ANTHROPIC_API_KEY=x",
        "ANTHROPIC_BASE_URL=https://mine.example.com",
    ];
    assert_eq!(world.given().await, given);
    for (_, command) in &world.setup.fake.tmux().commands {
        assert!(
            !command.contains(&"@triple_c_backend".into()),
            "{command:?}"
        );
    }
    let path = format!("{}/secrets", world.system());
    assert!(version(&world.ann, &path).await.is_string());
    let shown = world.ann.get(&world.system()).await.json();
    assert_eq!(shown["backend"], Value::Null);
    world.setup.finish().await;
}

/// The backend's variables take their part of the room for all values.
#[tokio::test(flavor = "multi_thread")]
async fn a_backend_fits_in_whatever_the_secrets_leave() {
    let world = World::new().await;
    let body = with(
        cloud("user", "own", &"k".repeat(4096)),
        "model",
        json!("m".repeat(200)),
    );
    let own = world.added(&world.ann, body).await;
    world.chooses(own).await;
    let mut length = 60 * 1024;
    for name in ["A", "B", "C", "D", "E"] {
        if name == "E" {
            length = 12 * 1024;
        }
        world
            .secret(&world.ann, "user", name, env(name, &"x".repeat(length)))
            .await;
    }
    // Without the backend all five fit.
    let without = world.open("bash", Some(json!("claude"))).await;
    assert_eq!(world.given_to(&without).len(), 5);
    assert_eq!(world.given().await.len(), 4 + 7);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_has_room_for_so_many() {
    let world = World::new().await;
    let boss = add_user(&world.setup.pool, "boss", true, &[]).await;
    let boss = world.setup.client(boss).await;
    for (client, scope, owner, max) in [
        (
            &world.ann,
            "user",
            format!("NULL, '{}'", world.setup.ann),
            50,
        ),
        (&world.root, "team", format!("'{}', NULL", world.team), 100),
        (&world.root, "global", "NULL, NULL".into(), 100),
    ] {
        world
            .sql(&format!(
                "INSERT INTO backends (id, scope, team_id, user_id, kind, name, address, model)
                 SELECT gen_random_uuid(), '{scope}', {owner}, 'ollama', 'b' || n,
                        'http://192.0.2.1', 'm'
                 FROM generate_series(2, {max}) n"
            ))
            .await;
        // Two at once, and there is room for one. Neither can be saved before both
        // have looked, or one waits for the other to be done.
        let mut lock = world.setup.pool.begin().await.unwrap();
        let holder = process_id(&mut lock).await;
        sqlx::query("LOCK TABLE backends IN SHARE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let other = if scope == "user" { client } else { &boss };
        let (one, two, ()) = tokio::join!(
            world.add(client, server(scope, "ollama", "one", ELSEWHERE)),
            world.add(other, server(scope, "ollama", "two", ELSEWHERE)),
            async {
                wait_for_blocked(&world.setup.pool, holder, 2).await;
                lock.commit().await.unwrap();
            }
        );
        let mut statuses = [one.status, two.status];
        statuses.sort();
        let expected = [StatusCode::CREATED, StatusCode::CONFLICT];
        assert_eq!(statuses, expected, "{scope}");
        let refused = if one.status == expected[1] { one } else { two };
        assert!(
            error(&refused).contains(&max.to_string()),
            "{}",
            refused.text()
        );
    }
    // A name is taken only where it is.
    world.sql("DELETE FROM backends").await;
    for scope in ["user", "global"] {
        let body = server(scope, "ollama", "same", ELSEWHERE);
        assert_eq!(
            world.add(&world.root, body.clone()).await.status,
            StatusCode::CREATED
        );
        let reply = world.add(&world.root, body).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert_eq!(error(&reply), "there is already a backend with this name");
    }
    // Its scope is for good.
    let own = world
        .added(&world.ann, server("user", "ollama", "x", ELSEWHERE))
        .await;
    let body = with(
        change("ollama", "x", Some(ELSEWHERE)),
        "scope",
        json!("global"),
    );
    let reply = world.change(&world.ann, own, body).await;
    assert_eq!(error(&reply), "a backend's scope cannot change");
    world.setup.finish().await;
}

/// Whoever says what they have seen of a backend undoes nothing that somebody
/// else did after that. Of a key nothing else would tell them.
/// Somebody who gets no answer can ask again and makes no second one. Whose it is
/// that has the ID already is not said.
#[tokio::test(flavor = "multi_thread")]
async fn a_backend_is_made_once_with_its_id() {
    let world = World::new().await;
    let wanted = Uuid::new_v4();
    let body = |scope, name| with(cloud(scope, name, MARKER), "id", json!(wanted));
    assert_eq!(world.added(&world.ann, body("user", "own")).await, wanted);

    let taken = json!({ "error": "a backend with this id was already made" });
    for (by, scope, name) in [
        (&world.ann, "user", "own"),
        (&world.ann, "user", "new"),
        (&world.lea, "user", "own"),
        (&world.lea, "team", "own"),
        (&world.root, "global", "own"),
    ] {
        let again = world.add(by, body(scope, name)).await;
        assert_eq!(again.status, StatusCode::CONFLICT, "{scope} {name}");
        assert_eq!(again.json(), taken, "{scope} {name}");
    }
    // It is as good as any other: its key opens.
    world.chooses(wanted).await;
    assert!(world.given().await[1].ends_with(MARKER));
    let change = with(change("ollama_cloud", "own", None), "id", json!(wanted));
    let reply = world.change(&world.ann, wanted, change).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());

    world.setup.finish().await;
}

/// A system keeps the choice of a backend that is gone, and a page may still show
/// it. Whoever may add one for the owner could otherwise have it go on with theirs,
/// and the owner not notice.
#[tokio::test(flavor = "multi_thread")]
async fn the_id_of_a_backend_that_is_gone_is_never_used_again() {
    let world = World::new().await;
    let shared = |name| server("global", "ollama", name, "http://192.0.2.8:11434");
    let old = world.added(&world.root, shared("old")).await;
    let other = world.added(&world.root, shared("other")).await;
    world.chooses(old).await;
    for id in [old, other] {
        let reply = world.delete(&world.root, id).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    world.is_used(old).await;
    world.is_used(other).await;

    // As when the service gets this table: those are known that a system has.
    let there = world.added(&world.root, shared("there")).await;
    world.sql("DROP TABLE backend_ids").await;
    world
        .sql(include_str!("../migrations/0015_backend_ids.sql"))
        .await;
    world.is_used(old).await;
    world.is_used(there).await;

    world.setup.finish().await;
}

/// The owner looked at the backend before it was deleted, and saves the choice
/// after somebody tried to make another in its place.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_under_way_gets_no_other_backend() {
    let world = World::new().await;
    let pool = &world.setup.pool;
    let shared = server("global", "ollama", "shared", "http://192.0.2.8:11434");
    let shared = world.added(&world.root, shared).await;

    let mut choice = pool.begin().await.unwrap();
    let (ann, system) = (world.setup.ann, world.setup.system);
    let found = backends::choose(&mut choice, ann, shared, Utc::now()).await;
    assert_eq!(found.unwrap().id, shared);
    systems::set_backend(&mut choice, system, Some(shared))
        .await
        .unwrap();

    let mut deletion = pool.begin().await.unwrap();
    backends::delete(&mut deletion, shared).await.unwrap();
    // The deletion is still open, and then done.
    let soon = std::time::Duration::from_secs(20);
    let is_used = tokio::time::timeout(soon, world.is_used(shared)).await;
    is_used.expect("it waits for the deletion");
    deletion.commit().await.unwrap();
    world.is_used(shared).await;
    choice.commit().await.unwrap();
    world.is_used(shared).await;

    let shown = world.ann.get(&world.system()).await;
    let gone = json!({ "id": shared, "name": null });
    assert_eq!(shown.json()["backend"], gone);

    world.setup.finish().await;
}

/// Both begin before either is there.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_backends_with_one_id_one_is_made() {
    let world = World::new().await;
    let wanted = json!(Uuid::new_v4());
    let body = |name| with(cloud("user", name, MARKER), "id", wanted.clone());
    let (one, other) = tokio::join!(
        world.add(&world.ann, body("one")),
        world.add(&world.lea, body("other")),
    );
    let mut each = [one.status, other.status];
    each.sort();
    assert_eq!(each, [StatusCode::CREATED, StatusCode::CONFLICT]);

    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_nobody_has_seen_is_not_undone() {
    let world = World::new().await;
    let body = with(cloud("global", "ours", "key-1"), "model", json!("m"));
    let made = world.add(&world.root, body).await;
    let ours = id(&made);
    let first = made.json()["version"].clone();
    assert!(first.is_string(), "{}", made.text());
    let version = async || world.shown(&world.ann, ours).await.unwrap()["version"].clone();
    assert_eq!(version().await, first);
    let same = change("ollama_cloud", "ours", None);
    let from = |version: &Value| with(same.clone(), "version", version.clone());

    // Another key is another version, and nothing done is none.
    let reply = world.change(&world.root, ours, from(&first)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(version().await, first);
    let theirs = with(from(&first), "key", json!("key-2"));
    let reply = world.change(&world.root, ours, theirs).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let second = version().await;
    assert_ne!(second, first);

    let before = entries(&world.setup.pool).await.len();
    for stale in [&first, &json!("nonsense"), &json!("")] {
        for reply in [
            world
                .change(&world.root, ours, with(from(stale), "key", json!("key-3")))
                .await,
            // Also if there is nothing to do: it is not what they have seen.
            world.change(&world.root, ours, from(stale)).await,
            world.delete_seen(&world.root, ours, stale).await,
        ] {
            assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
            assert!(error(&reply).contains("changed meanwhile"));
        }
    }
    // One that is not a version is not taken for none.
    for wrong in [
        json!({ "verson": second }),
        json!({ "version": 2 }),
        json!([]),
    ] {
        let path = format!("/api/backends/{ours}");
        let reply = world.root.send(Method::DELETE, &path, Some(wrong)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    }
    // Nor is one that does not say what it is.
    let request = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/api/backends/{ours}"))
        .header(header::ORIGIN, ORIGIN)
        .header(
            header::COOKIE,
            format!("{COOKIE}={}", world.root.token.as_ref().unwrap()),
        )
        .body(Body::from(json!({ "version": first }).to_string()))
        .unwrap();
    let reply = send(&world.setup.router, request).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    // Who may not change it learns nothing from it.
    let reply = world.delete_seen(&world.ann, ours, &first).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    assert_eq!(version().await, second);
    assert_eq!(entries(&world.setup.pool).await.len(), before);
    world.chooses(ours).await;
    assert!(world.given().await[1].ends_with("=key-2"));

    // Of two at once that have seen the same, one is told.
    let boss = add_user(&world.setup.pool, "boss", true, &[]).await;
    let boss = world.setup.client(boss).await;
    let mut lock = world.setup.pool.begin().await.unwrap();
    let holder = process_id(&mut lock).await;
    sqlx::query("SELECT 1 FROM backends FOR UPDATE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let key = |key: &str| with(from(&second), "key", json!(key));
    let (one, two, ()) = tokio::join!(
        world.change(&world.root, ours, key("key-4")),
        world.change(&boss, ours, key("key-5")),
        async {
            wait_for_blocked(&world.setup.pool, holder, 2).await;
            lock.commit().await.unwrap();
        }
    );
    let mut statuses = [one.status, two.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);

    // Who does not say it changes or removes what there is.
    let renamed = change("ollama_cloud", "renamed", None);
    let reply = world.change(&world.root, ours, renamed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let last = version().await;
    let reply = world.delete_seen(&world.root, ours, &last).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // Nothing is there that a new one could have been made from.
    let another = with(cloud("global", "x", "key"), "version", json!("1"));
    let reply = world.add(&world.root, another).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    world.setup.finish().await;
}

const REGION: &str = "eu-central-1";
const PROFILE: &str = "eu.anthropic.claude-fake-v1";
const ROLE: &str = "arn:aws:iam::123456789012:role/triple-c/bedrock";
/// Its second half is the secret one.
const AWS_KEY: &str = "AKIAFAKEFAKE1234:marker5c0e/fake+secret";

const AWS_MARKER: &str = "marker5c0e";

fn bedrock(scope: &str, name: &str) -> Value {
    json!({ "scope": scope, "kind": "bedrock", "name": name, "region": REGION, "model": PROFILE,
        "key": AWS_KEY })
}

/// All that a change of one says, but for the key.
fn change_bedrock(name: &str) -> Value {
    json!({ "kind": "bedrock", "name": name, "region": REGION, "role_arn": null,
        "model": PROFILE, "small_model": null })
}

fn without(mut body: Value, field: &str) -> Value {
    body.as_object_mut().unwrap().remove(field);
    body
}

impl World {
    /// Refused as malformed, and what the answer says.
    async fn refuses(&self, by: &Client, body: Value) -> String {
        let reply = self.add(by, body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!reply.text().contains(AWS_MARKER), "{}", reply.text());
        error(&reply)
    }

    /// Whether the key that is stored opens for this place.
    async fn opens(&self, id: Uuid, place: &str) -> bool {
        let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM backends WHERE id = $1")
            .bind(id)
            .fetch_one(&self.setup.pool)
            .await
            .unwrap();
        let context = format!("backend:{id}:{place}");
        let opened = self.setup.state.sealer.open(&context, &sealed);
        opened.is_ok_and(|key| key.as_slice() == AWS_KEY.as_bytes())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bedrock_backend_is_saved_and_shown() {
    let world = World::new().await;
    let address = "https://bedrock-runtime.eu-central-1.amazonaws.com";
    let mut answers = String::new();
    for (by, scope) in [
        (&world.ann, "user"),
        (&world.root, "team"),
        (&world.root, "global"),
    ] {
        let body = with(bedrock(scope, scope), "role_arn", json!(ROLE));
        let body = with(body, "small_model", json!("eu.anthropic.small-v1:0"));
        let made = world.add(by, body).await;
        answers += made.text();
        let shown = world.shown(by, id(&made)).await.unwrap();
        for (field, expected) in [
            ("scope", json!(scope)),
            ("kind", json!("bedrock")),
            ("name", json!(scope)),
            ("address", json!(address)),
            ("region", json!(REGION)),
            ("role_arn", json!(ROLE)),
            ("model", json!(PROFILE)),
            ("small_model", json!("eu.anthropic.small-v1:0")),
            ("has_key", json!(true)),
            ("is_private", json!(false)),
            ("is_plain", json!(false)),
        ] {
            assert_eq!(shown[field], expected, "{field}");
            assert_eq!(made.json()[field], expected, "{field}");
        }
        assert!(world.opens(id(&made), "bedrock:aws").await);
        answers += &shown.to_string();
    }
    // The others have the two fields too, and nothing in them.
    let other = world.added(&world.ann, cloud("user", "b", MARKER)).await;
    let shown = world.shown(&world.ann, other).await.unwrap();
    assert_eq!(
        (&shown["region"], &shown["role_arn"]),
        (&Value::Null, &Value::Null)
    );
    assert!(shown.as_object().unwrap().contains_key("region"));

    let logged = entries(&world.setup.pool).await;
    let logged: Vec<_> = logged
        .iter()
        .filter(|row| row.action == "create_backend")
        .map(|row| row.detail.clone())
        .collect();
    assert_eq!(logged[0], json!({ "kind": "bedrock", "address": address }));
    assert_eq!(
        logged[2],
        json!({ "kind": "bedrock", "address": address, "scope": "global", "team_id": null,
            "name": "global", "model": PROFILE, "small_model": "eu.anthropic.small-v1:0",
            "region": REGION, "role_arn": ROLE })
    );
    answers += &Value::from(logged).to_string();
    assert!(!answers.contains(AWS_MARKER), "{answers}");
    assert!(!answers.contains("AKIA"), "{answers}");
    world.setup.finish().await;
}

const MAC: &str = "00:00:5e:00:53:01";

#[tokio::test(flavor = "multi_thread")]
async fn a_server_has_the_hardware_address_of_its_computer() {
    let world = World::new().await;
    let ours = with(
        server("global", "compatible", "ours", ELSEWHERE),
        "mac_address",
        json!("00-00-5E-00-53-01"),
    );
    let made = world.add(&world.root, ours).await;
    assert_eq!(made.json()["mac_address"], MAC);
    let ours = id(&made);
    // Who only uses it is not told, and nobody can wake it here: that is not set up.
    let shown = world.shown(&world.ann, ours).await.unwrap();
    assert_eq!(shown["mac_address"], Value::Null);
    assert_eq!(shown["can_wake"], false);
    let own = with(
        server("user", "ollama", "own", ELSEWHERE),
        "mac_address",
        json!(MAC),
    );
    let own = world.added(&world.ann, own).await;
    let mac = async || world.shown(&world.ann, own).await.unwrap()["mac_address"].clone();
    assert_eq!(mac().await, MAC);

    // Whoever does not know of it changes nothing about it.
    let renamed = change("compatible", "renamed", Some(ELSEWHERE));
    let reply = world.change(&world.ann, own, renamed.clone()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(mac().await, MAC);
    let other = with(renamed.clone(), "mac_address", json!("0000.5e00.5302"));
    let reply = world.change(&world.ann, own, other).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(mac().await, "00:00:5e:00:53:02");
    let without = with(renamed, "mac_address", Value::Null);
    let reply = world.change(&world.ann, own, without).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(mac().await, Value::Null);
    // One that becomes something without a computer has none.
    let cloud_now = with(change("ollama_cloud", "ours", None), "key", json!(MARKER));
    let reply = world.change(&world.root, ours, cloud_now).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let shown = world.shown(&world.root, ours).await.unwrap();
    assert_eq!(shown["mac_address"], Value::Null);

    for wrong in [
        "",
        "x",
        "ff:ff:ff:ff:ff:ff",
        "192.0.2.7",
        "00:00:5e:00:53:01 ",
    ] {
        let body = with(
            server("user", "ollama", "x", ELSEWHERE),
            "mac_address",
            json!(wrong),
        );
        let reply = world.add(&world.ann, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(error(&reply).contains("mac_address"), "{}", reply.text());
    }
    for elsewhere in [cloud("user", "x", MARKER), bedrock("user", "x")] {
        let body = with(elsewhere, "mac_address", json!(MAC));
        let reply = world.add(&world.ann, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(
            error(&reply).contains("only for Ollama"),
            "{}",
            reply.text()
        );
    }

    // The log has it of shared ones. Of one's own, admins need not learn it.
    let logged = entries(&world.setup.pool).await;
    let created: Vec<_> = logged
        .iter()
        .filter(|row| row.action == "create_backend")
        .map(|row| row.detail["mac_address"].clone())
        .collect();
    assert_eq!(created, [json!(MAC), Value::Null]);
    let updated = logged.iter().rfind(|row| row.action == "update_backend");
    let updated = &updated.unwrap().detail;
    assert_eq!(updated["old"]["mac_address"], MAC);
    assert_eq!(updated["new"]["mac_address"], Value::Null);
    world.setup.finish().await;
}

/// Nothing takes its place. What becomes of one that works is in `tests/bedrock_start.rs`.
#[tokio::test(flavor = "multi_thread")]
async fn no_claude_opens_while_aws_cannot_be_reached() {
    let world = World::new().await;
    let secret = json!({ "anthropic_api_key": { "key": "x" } });
    world.secret(&world.ann, "user", "sign-in", secret).await;
    let backend = world.added(&world.ann, bedrock("user", "aws")).await;
    world.chooses(backend).await;
    let reply = world.open("claude", None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let why = "AWS cannot be reached at the moment: try again later";
    assert_eq!(error(&reply), why);
    let shell = world.open("bash", None).await;
    assert_eq!(world.given_to(&shell), Vec::<String>::new());
    assert_eq!(shell.json()["backend_problem"], why);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_region_can_be() {
    let world = World::new().await;
    for (region, model) in [
        ("us-east-1", "us.anthropic.m"),
        ("eu-central-2", "eu.anthropic.m"),
        ("ap-southeast-10", "apac.anthropic.m"),
        ("us-gov-west-1", "us-gov.anthropic.m"),
    ] {
        let body = with(bedrock("user", region), "region", json!(region));
        let made = world
            .add(&world.ann, with(body, "model", json!(model)))
            .await;
        assert_eq!(
            made.status,
            StatusCode::CREATED,
            "{region}: {}",
            made.text()
        );
        let address = format!("https://bedrock-runtime.{region}.amazonaws.com");
        assert_eq!(made.json()["address"], json!(address));
    }
    for region in [
        "cn-north-1",
        "eusc-de-east-1",
        "us-iso-east-1",
        "us-isob-east-1",
        "eu-isoe-west-1",
        "US-EAST-1",
        "us-east-1.example.com",
        "us-east-1/",
        "us-east-1\n",
        "us-east-",
        "us-east-123",
        "us-east-1-x",
        "us--1",
        "us-gov-1",
        "",
    ] {
        let body = with(bedrock("user", "x"), "region", json!(region));
        let said = world.refuses(&world.ann, body).await;
        assert!(said.starts_with("region must be"), "{region}: {said}");
    }
    let said = world.refuses(&world.ann, without(bedrock("user", "x"), "region"));
    assert!(said.await.starts_with("region must be"));
    // The address follows from it, and the others have neither.
    let body = with(bedrock("user", "x"), "address", json!(ELSEWHERE));
    assert!(world.refuses(&world.ann, body).await.contains("address"));
    for (field, value) in [("region", REGION), ("role_arn", ROLE)] {
        for other in [
            cloud("user", "x", MARKER),
            server("user", "compatible", "x", ELSEWHERE),
        ] {
            let said = world
                .refuses(&world.ann, with(other, field, json!(value)))
                .await;
            assert!(said.contains(field) && said.contains("Bedrock"), "{said}");
        }
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_model_can_be() {
    let world = World::new().await;
    let arn = "arn:aws:bedrock:eu-central-1:123456789012";
    let good = [
        "anthropic.claude-fake-20260101-v1:0".to_owned(),
        PROFILE.into(),
        "global.anthropic.claude-fake".into(),
        format!("{arn}:inference-profile/{PROFILE}"),
        format!("{arn}:application-inference-profile/a1b2c3"),
        format!("anthropic.{}", "a".repeat(140)),
    ];
    for (index, model) in good.iter().enumerate() {
        for (field, ending) in [("model", ""), ("model", "[1m]"), ("small_model", "")] {
            let model = format!("{model}{ending}");
            if model.len() > 150 {
                continue;
            }
            let name = format!("{index}{field}{ending}");
            let body = with(bedrock("user", &name), field, json!(model));
            let shown = world.added(&world.ann, body).await;
            let shown = world.shown(&world.ann, shown).await.unwrap();
            assert_eq!(shown[field], json!(model));
        }
    }
    for wrong in [
        "claude-opus-5-6",
        "opus",
        "meta.llama-fake",
        "eu.meta.llama-fake",
        "a.b.anthropic.claude",
        "eu.anthropic.",
        "eu.anthropic.*",
        "eu.anthropic.a?",
        "eu.anthropic.${aws:username}",
        "eu.anthropic.a\"",
        "eu.anthropic.a\\",
        "eu.anthropic.a/b",
        "eu.anthropic.a[2m]",
        "eu.anthropic.a[1m][1m]",
        "*",
        "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.m",
        "arn:aws:bedrock:eu-central-2:123456789012:inference-profile/eu.anthropic.m",
        "arn:aws-us-gov:bedrock:eu-central-1:123456789012:inference-profile/eu.anthropic.m",
        "arn:aws:s3:eu-central-1:123456789012:inference-profile/eu.anthropic.m",
        "arn:aws:bedrock:eu-central-1:1234:inference-profile/eu.anthropic.m",
        "arn:aws:bedrock:eu-central-1:*:inference-profile/eu.anthropic.m",
        "arn:aws:bedrock:eu-central-1:123456789012:inference-profile/*",
        "arn:aws:bedrock:eu-central-1:123456789012:application-inference-profile/",
        "arn:aws:bedrock:eu-central-1:123456789012:application-inference-profile/a/b",
        "arn:aws:bedrock:eu-central-1:123456789012:provisioned-model/a1b2",
        "arn:aws:bedrock:eu-central-1::foundation-model/anthropic.m",
    ] {
        for field in ["model", "small_model"] {
            let body = with(bedrock("user", "x"), field, json!(wrong));
            let said = world.refuses(&world.ann, body).await;
            assert!(
                said.starts_with(&format!("{field} must be")),
                "{wrong}: {said}"
            );
            assert!(said.contains("eu.anthropic."), "{wrong}: {said}");
        }
    }
    let long = format!("anthropic.{}", "a".repeat(141));
    let body = with(bedrock("user", "x"), "model", json!(long));
    assert!(world.refuses(&world.ann, body).await.contains("150"));
    // Elsewhere that is still a good name.
    let body = with(cloud("user", "long", MARKER), "model", json!(long));
    world.added(&world.ann, body).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_key_can_be() {
    let world = World::new().await;
    let secret = "marker5c0e/fake+secret";
    for (wrong, says) in [
        (format!("ASIAFAKEFAKE1234:{secret}"), "temporary"),
        (format!("ABSKfake{secret}"), "API key"),
        (format!("bedrock-api-key-{secret}"), "API key"),
        (secret.to_owned(), "ACCESS_KEY_ID:SECRET_ACCESS_KEY"),
        ("AKIAFAKEFAKE1234".into(), "ACCESS_KEY_ID:SECRET_ACCESS_KEY"),
        (
            "AKIAFAKEFAKE1234:".into(),
            "ACCESS_KEY_ID:SECRET_ACCESS_KEY",
        ),
        (
            "AKIAFAKEFAKE1234:short".into(),
            "ACCESS_KEY_ID:SECRET_ACCESS_KEY",
        ),
        (format!("{AWS_KEY}:more"), "ACCESS_KEY_ID:SECRET_ACCESS_KEY"),
        (
            format!("akiafakefake1234:{secret}"),
            "ACCESS_KEY_ID:SECRET_ACCESS_KEY",
        ),
        (format!("{AWS_KEY}\n"), "without spaces"),
    ] {
        let body = with(bedrock("user", "x"), "key", json!(wrong));
        let said = world.refuses(&world.ann, body).await;
        assert!(said.contains(says), "{said}");
    }
    // The same when one is changed.
    let backend = world.added(&world.ann, bedrock("user", "a")).await;
    let body = with(change_bedrock("a"), "key", json!(secret));
    let reply = world.change(&world.ann, backend, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(!reply.text().contains(AWS_MARKER));
    // Of another kind it is whatever it was.
    let other = world.added(&world.ann, cloud("user", "b", secret)).await;
    assert!(world.shown(&world.ann, other).await.is_some());
    world.setup.finish().await;
}

/// The role would be taken on with what the service itself is at AWS.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_alone_is_only_for_shared_backends() {
    let world = World::new().await;
    let role_alone = |scope| {
        let body = with(bedrock(scope, scope), "role_arn", json!(ROLE));
        without(body, "key")
    };
    for by in [&world.ann, &world.root] {
        let said = world.refuses(by, role_alone("user")).await;
        assert!(said.contains("key is required"), "{said}");
    }
    let mut shared = Vec::new();
    for scope in ["team", "global"] {
        shared.push(world.added(&world.root, role_alone(scope)).await);
        let neither = without(bedrock(scope, "x"), "key");
        assert!(world.refuses(&world.root, neither).await.contains("key"));
    }
    // Not by a change either.
    let own = with(bedrock("user", "own"), "role_arn", json!(ROLE));
    let own = world.added(&world.root, own).await;
    let change = with(change_bedrock("own"), "role_arn", json!(ROLE));
    let removal = with(change, "key", Value::Null);
    let reply = world.change(&world.root, own, removal.clone()).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    let reply = world.change(&world.root, shared[0], removal).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // Without the role there would be nothing left.
    let nothing = change_bedrock("x");
    let reply = world.change(&world.root, shared[1], nothing).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());

    for wrong in [
        "",
        "triple-c",
        "arn:aws:iam::123456789012:user/a",
        "arn:aws:iam::123456789012:role/",
        "arn:aws:iam::123456789012:role//a",
        "arn:aws:iam::123456789012:role/a/",
        "arn:aws:iam::123456789012:role/a b",
        "arn:aws:iam::123456789012:role/*",
        "arn:aws:iam::12345678901:role/a",
        "arn:aws-us-gov:iam::123456789012:role/a",
        "arn:aws:sts::123456789012:role/a",
        "arn:aws:iam:eu-central-1:123456789012:role/a",
    ] {
        let body = with(bedrock("user", "x"), "role_arn", json!(wrong));
        let said = world.refuses(&world.ann, body).await;
        assert!(said.starts_with("role_arn must be"), "{wrong}: {said}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn managers_of_a_team_cannot_add_or_change_one() {
    let world = World::new().await;
    let reply = world.add(&world.lea, bedrock("team", "a")).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    let theirs = world.added(&world.root, bedrock("team", "b")).await;
    let ours = world.added(&world.lea, cloud("team", "c", MARKER)).await;
    for (backend, body) in [
        (theirs, change_bedrock("new")),
        (theirs, change("ollama_cloud", "new", None)),
        (ours, with(change_bedrock("new"), "key", json!(AWS_KEY))),
    ] {
        let reply = world.change(&world.lea, backend, body).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    }
    let reply = world.delete(&world.lea, theirs).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_region_keeps_the_key_and_another_partition_does_not() {
    let world = World::new().await;
    let backend = world.added(&world.ann, bedrock("user", "a")).await;
    let elsewhere = with(change_bedrock("a"), "region", json!("us-east-1"));
    let elsewhere = with(elsewhere, "model", json!("us.anthropic.m"));
    let reply = world.change(&world.ann, backend, elsewhere).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert!(world.opens(backend, "bedrock:aws").await);

    let gov = with(change_bedrock("a"), "region", json!("us-gov-west-1"));
    let of_server = change("compatible", "a", Some("https://llm.example.com"));
    for body in [&gov, &of_server] {
        let reply = world.change(&world.ann, backend, body.clone()).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(error(&reply).contains("entered again"));
    }
    let reply = world.change(&world.ann, backend, with(gov, "key", json!(AWS_KEY)));
    assert_eq!(reply.await.status, StatusCode::NO_CONTENT);
    assert!(world.opens(backend, "bedrock:aws-us-gov").await);
    assert!(!world.opens(backend, "bedrock:aws").await);

    let reply = world.change(&world.ann, backend, with(of_server, "key", json!(AWS_KEY)));
    assert_eq!(reply.await.status, StatusCode::NO_CONTENT);
    let shown = world.shown(&world.ann, backend).await.unwrap();
    assert_eq!(
        (&shown["region"], &shown["role_arn"]),
        (&Value::Null, &Value::Null)
    );
    let reply = world.change(&world.ann, backend, change_bedrock("a")).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let body = with(change_bedrock("a"), "key", json!(AWS_KEY));
    let reply = world.change(&world.ann, backend, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    world.setup.finish().await;
}

/// Or who does not know the field would take the role away without a word.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_without_the_role_field_is_refused() {
    let world = World::new().await;
    let body = with(bedrock("user", "a"), "role_arn", json!(ROLE));
    let backend = world.added(&world.ann, body).await;
    let forgotten = without(change_bedrock("b"), "role_arn");
    let reply = world.change(&world.ann, backend, forgotten).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    assert!(error(&reply).contains("role_arn"), "{}", reply.text());
    let shown = world.shown(&world.ann, backend).await.unwrap();
    assert_eq!(shown["role_arn"], json!(ROLE));
    // Said, it is a change, and the only one.
    let reply = world.change(&world.ann, backend, change_bedrock("a")).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let shown = world.shown(&world.ann, backend).await.unwrap();
    assert_eq!(
        (&shown["role_arn"], &shown["version"]),
        (&Value::Null, &json!("2"))
    );
    // Of the other kinds nobody has to say it.
    let other = world.added(&world.ann, server("user", "ollama", "b", ELSEWHERE));
    let body = change("ollama", "c", Some(ELSEWHERE));
    let reply = world.change(&world.ann, other.await, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    world.setup.finish().await;
}

/// What of it a terminal could get has nothing of the key.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_of_aws_becomes_no_variable() {
    let world = World::new().await;
    let body = with(bedrock("user", "a"), "role_arn", json!(ROLE));
    let backend = world.added(&world.ann, body).await;
    let pool = &world.setup.pool;
    let open = async || {
        let ann = world.setup.ann;
        let found = backends::usable_by(pool, ann, Utc::now(), Some(backend)).await;
        let usable = found.unwrap().pop().unwrap();
        usable.open(&world.setup.state.sealer)
    };
    let Ok(Opened::Aws(on_aws)) = open().await else {
        panic!("it is no backend on AWS")
    };
    assert!(matches!(on_aws.way(), Way::KeyAndRole(..)));
    assert_eq!(on_aws.region.as_str(), "eu-central-1");
    assert!(on_aws.policy().contains(PROFILE));
    assert!(!format!("{on_aws:?}").contains(AWS_MARKER));

    // Nor does it open for another part of AWS, whatever the row says.
    let other =
        "UPDATE backends SET region = 'us-gov-west-1', role_arn = NULL, model = 'anthropic.m'";
    sqlx::query(other).execute(pool).await.unwrap();
    let error = format!("{:#}", open().await.err().unwrap());
    assert!(error.contains("cannot open backend"), "{error}");
    assert!(!error.contains(AWS_MARKER), "{error}");
    world.setup.finish().await;
}
