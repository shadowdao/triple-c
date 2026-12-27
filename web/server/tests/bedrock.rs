//! What a terminal whose backend is Amazon Bedrock gets at `/aws-credentials`, from a fake AWS.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::request::Builder;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::future::join_all;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::auth::terminal;
use triple_c_web::platforms;
use triple_c_web::systems::SystemId;
use triple_c_web::terminals::TerminalId;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::aws::{allows, Answer, Aws, Metadata, GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET};
use common::enrol::{add_system, new_credential, with_credential};
use common::notes::Agent;
use common::{add_user, send, Client, Reply, COOKIE, ORIGIN};

const PATH: &str = "/aws-credentials";
const PROFILE: &str = "eu.anthropic.claude-fake-v1";

struct World {
    aws: Aws,
    state: AppState,
    router: Router,
    pool: PgPool,
    root: Client,
    team: Uuid,
}

/// A terminal of somebody in the team, with a backend.
#[derive(Clone)]
struct Terminal {
    owner: Uuid,
    system: SystemId,
    terminal: TerminalId,
    backend: Uuid,
    credential: String,
}

fn id(reply: &Reply) -> Uuid {
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

impl World {
    async fn new() -> World {
        World::with(Duration::from_secs(5)).await
    }

    /// AWS may take this long for a request.
    async fn with(limit: Duration) -> World {
        let pool = common::test_db().await;
        let aws = Aws::start().await;
        let mut state = common::state(pool.clone());
        state.sts = aws.sts(limit).into();
        let router = triple_c_web::routes::router(state.clone());
        let root = add_user(&pool, "root", true, &[]).await;
        let root = Client::signed_in(&router, &pool, root).await;
        let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
        let team = id(&root.send(Method::POST, "/api/teams", Some(team)).await);
        World {
            aws,
            state,
            router,
            pool,
            root,
            team,
        }
    }

    async fn person(&self, name: &str) -> Uuid {
        add_user(&self.pool, name, false, &["dev"]).await
    }

    /// A new one of the team.
    async fn backend(&self) -> Uuid {
        let body = json!({ "scope": "team", "team_id": self.team, "kind": "bedrock",
            "name": Uuid::new_v4().to_string(), "region": "eu-central-1", "model": PROFILE,
            "key": format!("{ID}:{SECRET}") });
        id(&self
            .root
            .send(Method::POST, "/api/backends", Some(body))
            .await)
    }

    /// The same in the region where the fake AWS holds whoever asks.
    async fn silent_backend(&self) -> Uuid {
        let backend = self.backend().await;
        let moved = "UPDATE backends SET region = 'us-east-1',
                     model = 'us.anthropic.claude-fake-v1' WHERE id = $1";
        self.run(moved, backend).await;
        backend
    }

    /// New terminals of a new person, all with this backend.
    async fn terminals(&self, name: &str, backend: Uuid, count: usize) -> Vec<Terminal> {
        let owner = self.person(name).await;
        let system = self.system(owner).await;
        let mut all = Vec::new();
        for _ in 0..count {
            all.push(self.on(owner, system, backend).await);
        }
        all
    }

    /// How many of those that ask at once are told within 8 seconds to come later. AWS takes
    /// 10 seconds not to answer.
    async fn sent_away(&self, all: &[Terminal]) -> usize {
        // One after the other: how many proofs are looked up at once has a limit of its own.
        let asked = all.iter().enumerate().map(|(n, one)| async move {
            tokio::time::sleep(Duration::from_millis(60 * n as u64)).await;
            let began = Instant::now();
            let status = self.ask(one).await.status;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            began.elapsed() < Duration::from_secs(8)
        });
        let soon = join_all(asked).await;
        soon.into_iter().filter(|is_soon| *is_soon).count()
    }

    async fn system(&self, owner: Uuid) -> SystemId {
        add_system(&self.pool, owner, &Uuid::new_v4().to_string()).await
    }

    async fn on(&self, owner: Uuid, system: SystemId, backend: Uuid) -> Terminal {
        self.on_since(owner, system, backend, Utc::now()).await
    }

    async fn on_since(
        &self,
        owner: Uuid,
        system: SystemId,
        backend: Uuid,
        made: DateTime<Utc>,
    ) -> Terminal {
        let terminal = TerminalId(Uuid::new_v4());
        let made = terminal::create(&self.pool, owner, system, terminal, Some(backend), made);
        Terminal {
            owner,
            system,
            terminal,
            backend,
            credential: made.await.unwrap().expose().into(),
        }
    }

    /// Of a new person, on a new system, with a new backend.
    async fn terminal(&self, name: &str) -> Terminal {
        let owner = self.person(name).await;
        let system = self.system(owner).await;
        self.on(owner, system, self.backend().await).await
    }

    async fn ask(&self, by: &Terminal) -> Reply {
        send(&self.router, by.request().body(Body::empty()).unwrap()).await
    }

    /// The ID of what it gets.
    async fn gets(&self, by: &Terminal) -> String {
        let reply = self.ask(by).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()["AccessKeyId"].as_str().unwrap().into()
    }

    /// It gets nothing, with this status.
    async fn refused(&self, by: &Terminal, status: StatusCode, why: &str) -> Reply {
        let reply = self.ask(by).await;
        assert_eq!(reply.status, status, "{why}: {}", reply.text());
        assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store", "{why}");
        for secret in [GIVEN_SECRET, GIVEN_TOKEN, "ASIA", "AKIA", "marker"] {
            assert!(!reply.text().contains(secret), "{why}: {}", reply.text());
        }
        reply
    }

    async fn run(&self, sql: &'static str, id: Uuid) {
        let done = sqlx::query(sql).bind(id).execute(&self.pool).await;
        assert!(done.unwrap().rows_affected() > 0, "{sql}");
    }

    /// Changes a backend as an admin does.
    async fn change(&self, backend: Uuid, key: Option<String>, model: &str) {
        let mut body = json!({ "kind": "bedrock", "name": Uuid::new_v4().to_string(),
            "region": "eu-central-1", "role_arn": null, "model": model, "small_model": null });
        if let Some(key) = key {
            body["key"] = key.into();
        }
        let path = format!("/api/backends/{backend}");
        let reply = self.root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    async fn finish(self) {
        self.state.close_sockets().await;
        common::drop_test_db(self.pool).await;
    }
}

impl Terminal {
    fn request(&self) -> Builder {
        with(&format!("Bearer {}", self.credential))
    }
}

fn with(authorization: &str) -> Builder {
    let request = Request::builder().uri(PATH);
    request.header(header::AUTHORIZATION, authorization)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_gets_credentials_for_its_backend() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let began = Utc::now();
    let reply = world.ask(&terminal).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
    // What the command in the terminal looks for.
    let text = reply.text();
    assert!(
        text.starts_with("{\"AccessKeyId\":\"ASIAFAKE1\","),
        "{text}"
    );
    assert!(text.ends_with("\"}"), "{text}");
    let given = reply.json();
    assert_eq!(given["SecretAccessKey"], format!("{GIVEN_SECRET}1"));
    assert_eq!(given["Token"], format!("{GIVEN_TOKEN}1//+=="));
    assert_eq!(given["SessionToken"], given["Token"]);
    let ends: DateTime<Utc> = given["Expiration"].as_str().unwrap().parse().unwrap();
    assert!(ends > began + TimeDelta::minutes(59) && ends < began + TimeDelta::minutes(61));
    assert_eq!(given.as_object().unwrap().len(), 5);

    let calls = world.aws.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].signed_by, ID);
    calls[0].is("Name", &terminal.owner.simple().to_string());
    let invoke = "bedrock:InvokeModel";
    let model = |name: &str| format!("arn:aws:bedrock:eu-central-1:1:inference-profile/{name}");
    let may = |name: &str| allows(&calls[0].policy(), invoke, &model(name), None);
    assert!(may(PROFILE));
    assert!(!may("eu.anthropic.claude-other-v1"));
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_two_credentials_do_not_open_each_others_route() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let (owner, system) = (terminal.owner, terminal.system);
    let agent = Agent::on(&world.router, &world.pool, owner, system, Utc::now()).await;
    assert!(terminal.credential.starts_with("tcwb_"));
    assert!(agent.credential.starts_with("tcwm_"));
    // Also not under the name of the other: what it is for is in the database as well.
    let renamed = |credential: &str, to: &str| format!("{to}{}", &credential[5..]);
    for (hash_of, to) in [
        (&terminal.credential, "tcwm_"),
        (&agent.credential, "tcwb_"),
    ] {
        use sha2::{Digest, Sha256};
        let hash = |text: &str| Sha256::digest(text.as_bytes()).to_vec();
        sqlx::query(
            "INSERT INTO terminal_credentials
             SELECT $2, system_id, $3, owner_id, made_at, backend_id FROM terminal_credentials
             WHERE hash = $1",
        )
        .bind(hash(hash_of))
        .bind(hash(&renamed(hash_of, to)))
        .bind(Uuid::new_v4())
        .execute(&world.pool)
        .await
        .unwrap();
    }
    let admin = add_user(&world.pool, "admin", true, &[]).await;
    let areas = [("backends", true)];
    let maker = Client::program(&world.router, &world.pool, admin, &areas).await;
    let bearer = |text: &str| format!("Bearer {text}");
    for wrong in [
        bearer(&agent.credential),
        bearer(&renamed(&agent.credential, "tcwb_")),
        with_credential(&new_credential()),
        bearer(&format!("tcwb_{}", "a".repeat(43))),
        terminal.credential.clone(),
        bearer("${AWS_CONTAINER_AUTHORIZATION_TOKEN}"),
    ] {
        let reply = send(&world.router, with(&wrong).body(Body::empty()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{wrong}");
    }
    let reply = maker.1.get(PATH).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let none = Request::builder().uri(PATH).body(Body::empty()).unwrap();
    assert_eq!(
        send(&world.router, none).await.status,
        StatusCode::UNAUTHORIZED
    );

    // A browser, whatever else it sends.
    for (name, value) in [
        (header::ORIGIN, ORIGIN.to_owned()),
        (header::COOKIE, format!("{COOKIE}=x")),
    ] {
        let request = terminal.request().header(&name, value);
        let reply = send(&world.router, request.body(Body::empty()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
    }
    assert_eq!(world.root.get(PATH).await.status, StatusCode::FORBIDDEN);
    assert!(world.aws.calls().is_empty());

    for credential in [
        terminal.credential.clone(),
        renamed(&terminal.credential, "tcwm_"),
    ] {
        let (router, of) = (&world.router, agent.terminal);
        let as_agent = Agent::started(router, owner, system, of, &credential);
        let status = as_agent.ask("ping", json!({})).await.status;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // Each is good for its own.
    world.gets(&terminal).await;
    let status = agent.ask("ping", json!({})).await.status;
    assert_eq!(status, StatusCode::OK);
    world.finish().await;
}

/// Whether this terminal has got credentials before, which are kept, or not.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_at_once() {
    let world = World::new().await;
    let bob = world.person("bob").await;
    let (gone, not_yours) = (StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN);
    let mut people = 0;
    for (what, status) in [
        ("ended", gone),
        ("off", gone),
        ("given away", gone),
        ("too old", gone),
        ("blocked", gone),
        ("removed", not_yours),
        ("another kind", not_yours),
        ("out of the team", not_yours),
        ("late", not_yours),
    ] {
        for has_some in [false, true] {
            people += 1;
            let one = world.terminal(&format!("person{people}")).await;
            let what = &format!("{what}, {has_some}");
            if has_some {
                world.gets(&one).await;
            }
            world.aws.calls();
            match what.split(',').next().unwrap() {
                "ended" => terminal::ended(&world.pool, one.system, one.terminal).await,
                "off" => terminal::withdraw_all(&world.pool, one.system)
                    .await
                    .unwrap(),
                "given away" => {
                    sqlx::query("UPDATE systems SET owner_id = $2 WHERE id = $1")
                        .bind(one.system)
                        .bind(bob)
                        .execute(&world.pool)
                        .await
                        .unwrap();
                }
                "too old" => {
                    let old = "UPDATE terminal_credentials
                               SET made_at = now() - interval '30 days' WHERE terminal = $1";
                    world.run(old, one.terminal.0).await;
                }
                "blocked" => {
                    let blocked = "UPDATE users SET blocked = true WHERE id = $1";
                    world.run(blocked, one.owner).await;
                }
                "removed" => {
                    let path = format!("/api/backends/{}", one.backend);
                    let reply = world.root.send(Method::DELETE, &path, None).await;
                    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
                }
                "another kind" => {
                    let other = "UPDATE backends SET kind = 'compatible', region = NULL,
                                 role_arn = NULL WHERE id = $1";
                    world.run(other, one.backend).await;
                }
                "out of the team" => {
                    let out = "UPDATE users SET groups = '{}' WHERE id = $1";
                    world.run(out, one.owner).await;
                }
                _ => {
                    let late = "UPDATE users SET last_sign_in = now() - interval '8 days'
                                WHERE id = $1";
                    world.run(late, one.owner).await;
                }
            }
            world.refused(&one, status, what).await;
            assert!(world.aws.calls().is_empty(), "{what}");
            if what.starts_with("late") {
                let back = "UPDATE users SET last_sign_in = now() WHERE id = $1";
                world.run(back, one.owner).await;
                world.gets(&one).await;
            }
        }
    }
    world.finish().await;
}

/// Only these backends: also for a terminal that is open, whose last credentials are kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_ends_it_too() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    world.gets(&terminal).await;
    let set = async |backends: Value| {
        let body = json!({ "backends": backends, "own_backends": false, "own_keys": false,
            "claude_login": false });
        let path = "/api/backend-rules?everybody";
        let reply = world.root.send(Method::PUT, path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    set(json!([])).await;
    assert_eq!(world.aws.calls().len(), 1);
    assert_eq!(world.ask(&terminal).await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.aws.calls().len(), 0);
    set(json!([terminal.backend])).await;
    world.gets(&terminal).await;
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_counts_for_a_terminal_that_is_open() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let first = world.gets(&terminal).await;
    let (id, secret) = ("AKIAFAKEFAKE5678", "marker/another/fake/secret");
    world.aws.knows(id, secret, None);
    let key = Some(format!("{id}:{secret}"));
    world.change(terminal.backend, key, PROFILE).await;
    assert_ne!(world.gets(&terminal).await, first);
    let other = "eu.anthropic.claude-other-v1";
    world.change(terminal.backend, None, other).await;
    world.gets(&terminal).await;

    let calls = world.aws.calls();
    let by: Vec<_> = calls.iter().map(|call| &*call.signed_by).collect();
    assert_eq!(by, [ID, id, id]);
    let has = |n: usize, name: &str| calls[n].parameters["Policy"].contains(name);
    assert!(has(1, PROFILE) && !has(1, other));
    assert!(has(2, other) && !has(2, PROFILE));
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_credentials_are_given_again() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    // Also to who asks for them at the same time.
    let first = join_all((0..8).map(|_| world.gets(&terminal))).await;
    for _ in 0..92 {
        assert_eq!(world.gets(&terminal).await, first[0]);
    }
    assert!(first.iter().all(|id| *id == first[0]));
    assert_eq!(world.aws.calls().len(), 1);

    world.state.sessions.age(TimeDelta::minutes(29));
    assert_eq!(world.gets(&terminal).await, first[0]);
    world.state.sessions.age(TimeDelta::minutes(2));
    assert_ne!(world.gets(&terminal).await, first[0]);
    assert_eq!(world.aws.calls().len(), 1);
    world.finish().await;
}

/// Claude Code does so if Bedrock has refused them.
#[tokio::test(flavor = "multi_thread")]
async fn who_asks_again_at_once_gets_new_ones() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let first = world.gets(&terminal).await;
    // Those were just made, so others would be no better.
    assert_eq!(world.gets(&terminal).await, first);
    world.state.sessions.age(TimeDelta::minutes(5));
    assert_eq!(world.gets(&terminal).await, first);
    let second = world.gets(&terminal).await;
    assert_ne!(second, first);
    assert_eq!(world.gets(&terminal).await, second);
    assert_eq!(world.aws.calls().len(), 2);

    // If there are no new ones, the old ones are better than nothing, unless AWS says no.
    world.state.sessions.age(TimeDelta::minutes(5));
    assert_eq!(world.gets(&terminal).await, second);
    world.aws.next([
        Answer::Text(503, String::new()),
        Answer::Text(503, String::new()),
    ]);
    assert_eq!(world.gets(&terminal).await, second);
    world.state.sessions.age(TimeDelta::seconds(6));
    let no = |text: &str| Answer::No(403, "InvalidClientTokenId", text.into());
    world.aws.next([no("The key is gone.")]);
    world.refused(&terminal, StatusCode::FORBIDDEN, "no").await;
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn kept_credentials_are_for_one_terminal() {
    let world = World::new().await;
    let first = world.terminal("ann").await;
    let second = world.on(first.owner, first.system, first.backend).await;
    let one = world.gets(&first).await;
    let other = world.gets(&second).await;
    assert_ne!(one, other);
    assert_eq!(world.gets(&first).await, one);
    world.finish().await;
}

/// Nothing says how long a token of AWS is.
#[tokio::test(flavor = "multi_thread")]
async fn large_ones_are_kept_too_but_fewer() {
    let world = World::new().await;
    let first = world.terminal("ann").await;
    let ends = (Utc::now() + TimeDelta::hours(1)).format("%Y-%m-%dT%H:%M:%SZ");
    let large = |n: usize| {
        let token = "a".repeat(50 * 1024);
        Answer::Text(
            200,
            format!(
                "<R><Credentials><AccessKeyId>ASIALARGE{n}</AccessKeyId>\
                 <SecretAccessKey>marker</SecretAccessKey><SessionToken>{token}</SessionToken>\
                 <Expiration>{ends}</Expiration></Credentials></R>"
            ),
        )
    };
    // 400 KiB have room for 7 of them.
    let mut terminals = vec![first.clone()];
    for _ in 0..7 {
        terminals.push(world.on(first.owner, first.system, first.backend).await);
    }
    for (n, terminal) in terminals.iter().enumerate() {
        world.aws.next([large(n)]);
        assert_eq!(world.gets(terminal).await, format!("ASIALARGE{n}"));
    }
    world.aws.calls();
    for (n, terminal) in terminals.iter().enumerate().skip(1) {
        assert_eq!(world.gets(terminal).await, format!("ASIALARGE{n}"));
    }
    assert!(world.aws.calls().is_empty());
    assert_ne!(world.gets(&first).await, "ASIALARGE0");
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn who_asks_too_often_waits() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    let beside = world.on(one.owner, one.system, one.backend).await;
    let began = Instant::now();
    for _ in 0..120 {
        world.gets(&one).await;
    }
    let is_soon = || began.elapsed() < Duration::from_secs(50);
    if is_soon() {
        let too_many = StatusCode::TOO_MANY_REQUESTS;
        let reply = world.refused(&one, too_many, "the terminal").await;
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    world.gets(&beside).await;

    // Two were for those. It counts for the person, whatever system it is.
    let elsewhere = world.system(one.owner).await;
    for n in 0..58 {
        let system = if n % 2 == 0 { one.system } else { elsewhere };
        let terminal = world.on(one.owner, system, one.backend).await;
        world.gets(&terminal).await;
    }
    world.aws.calls();
    let last = world.on(one.owner, elsewhere, one.backend).await;
    if is_soon() {
        let too_many = StatusCode::TOO_MANY_REQUESTS;
        world.refused(&last, too_many, "the person").await;
        assert!(world.aws.calls().is_empty());
        // Those that have some keep them.
        world.gets(&beside).await;
    }
    let bob = world.person("bob").await;
    let system = world.system(bob).await;
    let of_bob = world.on(bob, system, one.backend).await;
    world.gets(&of_bob).await;
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_with_memory_and_bedrock_has_both() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    let made = terminal::create(
        &world.pool,
        one.owner,
        one.system,
        one.terminal,
        None,
        Utc::now(),
    );
    let made = made.await.unwrap();
    let (router, terminal) = (&world.router, one.terminal);
    let agent = Agent::started(router, one.owner, one.system, terminal, made.expose());
    let ping = async || agent.ask("ping", json!({})).await.status;
    world.gets(&one).await;
    assert_eq!(ping().await, StatusCode::OK);
    terminal::ended(&world.pool, one.system, one.terminal).await;
    let gone = StatusCode::UNAUTHORIZED;
    world.refused(&one, gone, "ended").await;
    assert_eq!(ping().await, gone);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_connection_to_the_database_is_held_meanwhile() {
    let world = World::new().await;
    let mut terminals = Vec::new();
    for n in 0..12 {
        terminals.push(world.terminal(&format!("person{n}")).await);
    }
    world.aws.hold(true);
    let asked = join_all(terminals.iter().map(|one| world.gets(one)));
    let beside = async {
        while world.aws.at_once().0 < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        for _ in 0..20 {
            let reply = world.root.get("/api/me").await;
            assert_eq!(reply.status, StatusCode::OK);
        }
        // The pool has them all: nobody waits for AWS with one.
        let mut all = Vec::new();
        for _ in 0..world.pool.options().get_max_connections() {
            all.push(world.pool.acquire().await.unwrap());
        }
        drop(all);
        world.aws.hold(false);
    };
    let (got, ()) = tokio::join!(asked, beside);
    assert_eq!(got.len(), 12);
    world.finish().await;
}

/// It was let in, and waits for another request of the same terminal.
#[tokio::test(flavor = "multi_thread")]
async fn what_ends_while_a_request_waits_ends_it_too() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    world.aws.hold(true);
    let ended = async {
        while world.aws.at_once().0 < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Long enough for the second to be let in. If it is not, it is refused all the same.
        tokio::time::sleep(Duration::from_millis(500)).await;
        terminal::ended(&world.pool, terminal.system, terminal.terminal).await;
        world.aws.hold(false);
    };
    let both = [world.ask(&terminal), world.ask(&terminal)];
    let (both, ()) = tokio::join!(join_all(both), ended);
    let mut statuses = both.iter().map(|reply| reply.status).collect::<Vec<_>>();
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::UNAUTHORIZED]);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn aws_does_not_answer() {
    let world = World::with(Duration::from_secs(2)).await;
    let terminal = world.terminal("ann").await;
    let away = || Answer::Text(503, "<Error>marker</Error>".into());
    world.aws.next([away(), away()]);
    let later = StatusCode::SERVICE_UNAVAILABLE;
    let reply = world.refused(&terminal, later, "503").await;
    assert!(reply.headers.contains_key(header::RETRY_AFTER));
    world.state.sessions.age(TimeDelta::seconds(6));
    world.gets(&terminal).await;
    world.finish().await;
}

/// Who the service is can be missing for a moment, so the terminal tries again.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_without_a_role_says_later() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let role = "UPDATE backends SET sealed = NULL,
                role_arn = 'arn:aws:iam::123456789012:role/fake' WHERE id = $1";
    world.run(role, terminal.backend).await;
    world
        .aws
        .set_metadata(Metadata::NotFound, TimeDelta::hours(6));
    let later = StatusCode::SERVICE_UNAVAILABLE;
    world.refused(&terminal, later, "no role").await;
    assert!(world.aws.calls().is_empty());
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_key_at_aws() {
    let world = World::new().await;
    let terminal = world.terminal("ann").await;
    let key = Some("AKIAFAKEFAKE9999:marker/not/known/to/aws".into());
    world.change(terminal.backend, key, PROFILE).await;
    let no = StatusCode::FORBIDDEN;
    let reply = world.refused(&terminal, no, "wrong key").await;
    // The same as if the backend were not theirs.
    let out = "UPDATE users SET groups = '{}' WHERE id = $1";
    world.run(out, terminal.owner).await;
    let other = world.refused(&terminal, no, "out").await;
    assert_eq!(reply.body, other.body);
    assert_eq!(reply.json(), json!({ "error": "forbidden" }) as Value);
    world.finish().await;
}

#[tokio::test]
async fn it_is_where_the_connector_calls() {
    let pool = common::test_db().await;
    let state = common::state_at(pool.clone(), ORIGIN);
    let url = platforms::aws_credentials_url(&state, None);
    assert_eq!(url.as_str(), format!("{ORIGIN}{PATH}"));
    common::drop_test_db(pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_backend_does_not_hold_up_another() {
    let world = World::new().await;
    let (silent, good) = (world.silent_backend().await, world.backend().await);
    let has_some = world.terminal("ann").await;
    let kept = world.gets(&has_some).await;
    let mut waiting = Vec::new();
    for n in 0..5 {
        let name = format!("person{n}");
        waiting.extend(world.terminals(&name, silent, 8).await);
    }
    // Of somebody else, and of one of those who wait.
    let of_bob = &world.terminals("bob", good, 1).await[0];
    let (owner, system) = (waiting[0].owner, waiting[0].system);
    let beside = world.on(owner, system, good).await;
    world.aws.hold_in("us-east-1");
    let all = join_all(waiting.iter().map(|one| world.ask(one)));
    let others = async {
        while world.aws.at_once().0 < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let began = Instant::now();
        assert_eq!(world.gets(&has_some).await, kept);
        world.gets(of_bob).await;
        world.gets(&beside).await;
        assert!(began.elapsed() < Duration::from_secs(3));
        world.aws.hold(false);
    };
    tokio::join!(all, others);
    world.finish().await;
}

/// Those that AWS does not answer wait only so many at a time, or they would take all
/// connections of this service.
#[tokio::test(flavor = "multi_thread")]
async fn four_of_one_person_wait_for_one_backend() {
    let world = World::new().await;
    world.aws.hold(true);
    let all = world.terminals("ann", world.backend().await, 6).await;
    assert_eq!(world.sent_away(&all).await, 2);
    world.aws.hold(false);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn eight_wait_for_one_backend_whoever_they_are() {
    let world = World::new().await;
    world.aws.hold(true);
    let (backend, mut all) = (world.backend().await, Vec::new());
    for name in ["ann", "bob", "cem"] {
        all.extend(world.terminals(name, backend, 4).await);
    }
    assert_eq!(world.sent_away(&all).await, 4);
    world.aws.hold(false);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn eight_of_one_person_wait_whatever_backends_they_have() {
    let world = World::new().await;
    world.aws.hold(true);
    let mut all = world.terminals("ann", world.backend().await, 4).await;
    for _ in 0..2 {
        let backend = world.backend().await;
        for n in 0..4 {
            all.push(world.on(all[n].owner, all[n].system, backend).await);
        }
    }
    assert_eq!(world.sent_away(&all).await, 4);
    world.aws.hold(false);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn thirty_two_wait_in_all() {
    let world = World::new().await;
    world.aws.hold(true);
    let mut all = Vec::new();
    for n in 0..9 {
        let backend = world.backend().await;
        all.extend(world.terminals(&format!("person{n}"), backend, 4).await);
    }
    assert_eq!(world.sent_away(&all).await, 4);
    world.aws.hold(false);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_request_of_the_same_terminal_does_not_wait_for_long() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    world.aws.hold(true);
    assert_eq!(world.sent_away(&[one.clone(), one]).await, 1);
    world.aws.hold(false);
    world.finish().await;
}

/// Or a loop in one terminal with a wrong key would use up what its owner may ask for.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_remembered_for_a_minute() {
    let world = World::new().await;
    let good = world.terminal("ann").await;
    let wrong = world.backend().await;
    let one = world.on(good.owner, good.system, wrong).await;
    let key = "AKIAFAKEFAKE9999:marker/not/known/to/aws".to_owned();
    world.change(wrong, Some(key), PROFILE).await;
    let no = StatusCode::FORBIDDEN;
    for _ in 0..70 {
        world.refused(&one, no, "wrong key").await;
    }
    assert_eq!(world.aws.calls().len(), 1);
    // For whoever uses it, and for no other backend.
    let beside = world.on(good.owner, good.system, wrong).await;
    world.refused(&beside, no, "the same key").await;
    assert!(world.aws.calls().is_empty());
    world.gets(&good).await;

    world.aws.calls();
    world.state.sessions.age(TimeDelta::seconds(50));
    world.refused(&one, no, "for a minute").await;
    assert!(world.aws.calls().is_empty());
    world.state.sessions.age(TimeDelta::seconds(11));
    world.refused(&one, no, "asked again").await;
    assert_eq!(world.aws.calls().len(), 1);
    // A new key counts at once.
    world
        .change(wrong, Some(format!("{ID}:{SECRET}")), PROFILE)
        .await;
    world.gets(&one).await;
    world.finish().await;
}

/// The places of its owner are all taken by terminals that wait for other backends.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_known_already_needs_no_place() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    let key = "AKIAFAKEFAKE9999:marker/not/known/to/aws".to_owned();
    world.change(one.backend, Some(key), PROFILE).await;
    let no = StatusCode::FORBIDDEN;
    world.refused(&one, no, "wrong key").await;
    let has_some = world.on(one.owner, one.system, world.backend().await).await;
    let kept = world.gets(&has_some).await;
    let mut waiting = Vec::new();
    for _ in 0..2 {
        let backend = world.backend().await;
        for _ in 0..4 {
            waiting.push(world.on(one.owner, one.system, backend).await);
        }
    }
    world.aws.hold(true);
    let all = join_all(waiting.iter().map(|one| world.ask(one)));
    let beside = async {
        while world.aws.at_once().0 < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        world.refused(&one, no, "all places are taken").await;
        assert_eq!(world.gets(&has_some).await, kept);
        world.aws.hold(false);
    };
    tokio::join!(all, beside);
    world.finish().await;
}

/// Who asks again at once would get new ones. If nobody can ask AWS for them, what the terminal
/// has is better than nothing.
#[tokio::test(flavor = "multi_thread")]
async fn while_all_places_are_taken_the_last_ones_are_given_again() {
    let world = World::new().await;
    let has_some = world.terminal("ann").await;
    let kept = world.gets(&has_some).await;
    world.state.sessions.age(TimeDelta::minutes(2));
    assert_eq!(world.gets(&has_some).await, kept);
    let mut waiting = Vec::new();
    for _ in 0..2 {
        let backend = world.backend().await;
        for _ in 0..4 {
            waiting.push(world.on(has_some.owner, has_some.system, backend).await);
        }
    }
    world.aws.hold(true);
    let all = join_all(waiting.iter().map(|one| world.ask(one)));
    let beside = async {
        while world.aws.at_once().0 < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(world.gets(&has_some).await, kept);
        world.aws.hold(false);
    };
    tokio::join!(all, beside);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn who_waited_hears_of_a_refusal_too() {
    let world = World::new().await;
    let wrong = world.backend().await;
    let key = "AKIAFAKEFAKE9999:marker/not/known/to/aws".to_owned();
    world.change(wrong, Some(key), PROFILE).await;
    let all = world.terminals("ann", wrong, 12).await;
    world.aws.hold(true);
    let asked = join_all(
        all.iter()
            .map(|one| world.refused(one, StatusCode::FORBIDDEN, "wrong key")),
    );
    let let_go = async {
        while world.aws.at_once().0 < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        world.aws.hold(false);
    };
    tokio::join!(asked, let_go);
    assert!(world.aws.calls().len() <= 4);
    world.finish().await;
}

/// Only for some seconds, since it may be there again.
#[tokio::test(flavor = "multi_thread")]
async fn that_aws_is_away_is_remembered_for_a_moment() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    let away = || Answer::Text(503, String::new());
    world.aws.next([away(), away()]);
    for _ in 0..70 {
        let later = StatusCode::SERVICE_UNAVAILABLE;
        world.refused(&one, later, "away").await;
        // However slow this machine is.
        world.state.sessions.age(TimeDelta::seconds(-1));
    }
    assert_eq!(world.aws.calls().len(), 2);
    world.state.sessions.age(TimeDelta::seconds(76));
    world.gets(&one).await;
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_small_model_can_be_used_too() {
    let world = World::new().await;
    let one = world.terminal("ann").await;
    let small = "UPDATE backends SET small_model = 'eu.anthropic.claude-small-v1' WHERE id = $1";
    world.run(small, one.backend).await;
    world.gets(&one).await;
    let policy = world.aws.calls()[0].policy();
    for (name, may) in [
        (PROFILE, true),
        ("eu.anthropic.claude-small-v1", true),
        ("eu.anthropic.claude-other-v1", false),
    ] {
        let arn = format!("arn:aws:bedrock:eu-central-1:1:inference-profile/{name}");
        let allowed = allows(&policy, "bedrock:InvokeModel", &arn, None);
        assert_eq!(allowed, may, "{name}");
    }
    world.finish().await;
}
