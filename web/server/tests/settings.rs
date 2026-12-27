//! Settings for Claude Code: who may change them, what of them reaches a
//! terminal, and that nothing opens beside a rule that is not in place.

use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use triple_c_web::error::ApiError;
use triple_c_web::injection::{self, Choice};
use triple_c_web::settings::{self, Values};
use triple_c_web::systems::SystemId;
use triple_c_web::terminals::Kind;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::sign_in::entries;
use common::terminals::Setup;
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

const MARKER: &str = "marker-5c0e";

/// Ann's connected system, and an admin.
struct World {
    setup: Setup,
    ann: Client,
    root: Client,
}

/// Each setting, of which these are set.
fn own(set: Value) -> Value {
    let mut all = json!(Values::default());
    for (name, value) in set.as_object().unwrap() {
        all[name] = value.clone();
    }
    json!({ "settings": all })
}

/// The same for everybody. Those in `enforced` are.
fn rules(set: Value, enforced: &[&str], most: Option<&str>) -> Value {
    let mut all = own(set);
    for (name, value) in all["settings"].as_object_mut().unwrap() {
        if !value.is_null() {
            let is_enforced = enforced.contains(&&**name);
            let mode = if is_enforced { "enforced" } else { "default" };
            *value = json!({ "value": value.take(), "mode": mode });
        }
    }
    all["max_permission_mode"] = json!(most);
    all
}

/// Takes out of the arguments what tells how an agent is doing, and what is for the
/// shared memory: both are always there.
fn without_hooks(arguments: &mut Vec<String>) {
    let text = arguments.pop().unwrap();
    let mut settings: Value = serde_json::from_str(&text).unwrap();
    let hooks = settings.as_object_mut().unwrap().remove("hooks").unwrap();
    assert_eq!(hooks.as_object().unwrap().len(), 4);
    let rules = settings.as_object_mut().unwrap().remove("permissions");
    let at = arguments.iter().position(|one| one == "--mcp-config");
    let at = at.expect("without the shared memory");
    arguments.drain(at..at + 2);
    assert!(rules.unwrap()["allow"].is_array());
    match settings.as_object().unwrap().is_empty() {
        true => assert_eq!(arguments.pop().unwrap(), "--settings"),
        false => arguments.push(settings.to_string()),
    }
}

fn error(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

fn done(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

impl World {
    async fn new() -> World {
        let setup = Setup::new().await;
        let root = add_user(&setup.pool, "root", true, &[]).await;
        World {
            ann: setup.ann().await,
            root: setup.client(root).await,
            setup,
        }
    }

    async fn enforce(&self, body: Value) {
        done(
            &self
                .root
                .send(Method::PUT, "/api/settings", Some(body))
                .await,
        );
    }

    async fn set_mine(&self, set: Value) -> Reply {
        let body = Some(own(set));
        self.ann.send(Method::PUT, "/api/me/settings", body).await
    }

    fn system(&self) -> String {
        format!("/api/systems/{}/settings", self.setup.system.0)
    }

    async fn set_system(&self, set: Value) -> Reply {
        let body = Some(own(set));
        self.ann.send(Method::PUT, &self.system(), body).await
    }

    async fn open(&self, more: Value) -> Reply {
        let mut body = json!({ "kind": "claude", "name": "work" });
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        let path = self.setup.path();
        self.ann.send(Method::POST, &path, Some(body)).await
    }

    /// The arguments of `claude` in a new terminal, and its variables.
    async fn opened(&self, more: Value) -> (Vec<String>, Vec<String>) {
        let reply = self.open(more).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        assert_eq!(reply.json()["settings_problem"], Value::Null);
        self.given_to(&reply)
    }

    fn given_to(&self, opened: &Reply) -> (Vec<String>, Vec<String>) {
        let opened = opened.json();
        let tmux = self.setup.fake.tmux();
        let session = &tmux.sessions[opened["id"].as_str().unwrap()];
        let after = if session.kind == "claude" { 4 } else { 2 };
        let mut arguments = session.inner[after..].to_vec();
        if session.kind == "claude" {
            without_hooks(&mut arguments);
        }
        (arguments, session.given())
    }

    /// What root's file on the system holds.
    fn file(&self) -> Value {
        let tmux = self.setup.fake.tmux();
        let file = tmux.settings.as_ref();
        file.map_or(Value::Null, |file| serde_json::from_str(file).unwrap())
    }

    /// A secret of Ann's that is chosen for the system.
    async fn secret(&self, variable: &str) -> Uuid {
        let value = json!({ "env": { "variable": variable, "value": "x" } });
        let body = json!({ "scope": "user", "name": variable, "value": value });
        let reply = self
            .ann
            .send(Method::POST, "/api/secrets", Some(body))
            .await;
        let id: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
        sqlx::query("INSERT INTO system_secrets VALUES ($1, $2)")
            .bind(self.setup.system)
            .bind(id)
            .execute(&self.setup.pool)
            .await
            .unwrap();
        id
    }

    fn terminals(&self) -> usize {
        self.setup.fake.tmux().sessions.len()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_level_reaches_a_terminal() {
    let world = World::new().await;
    let nothing = world.opened(json!({})).await;
    assert_eq!(nothing, (vec![], vec![]));
    assert_eq!(world.file(), Value::Null);

    let text = "it's \"wide\" $(id) `id`;\n\\";
    let set = json!({ "effort": "low", "permission_mode": "plan", "instructions": text,
        "git_name": "House", "time_zone": "Europe/Berlin" });
    world.enforce(rules(set, &[], None)).await;
    done(
        &world
            .set_mine(json!({ "effort": "high", "git_name": "Ann" }))
            .await,
    );
    let set = json!({ "permission_mode": "acceptEdits", "instructions": MARKER });
    done(&world.set_system(set).await);

    let shown = world.ann.get(&world.system()).await.json();
    let applied =
        |value: Value, source: &str| json!({ "value": value, "source": source, "enforced": false });
    let effective = &shown["effective"];
    assert_eq!(effective["effort"], applied(json!("high"), "user"));
    let mode = applied(json!("acceptEdits"), "system");
    assert_eq!(effective["permission_mode"], mode);
    assert_eq!(effective["max_permission_mode"], "bypassPermissions");
    let zone = applied(json!("Europe/Berlin"), "everybody");
    assert_eq!(effective["time_zone"], zone);
    assert_eq!(effective["tui"], applied(Value::Null, "built_in"));
    let parts = [
        applied(json!(text), "everybody"),
        applied(json!(MARKER), "system"),
    ];
    assert_eq!(effective["instructions"], json!(parts));
    let settings = &shown["settings"];
    assert_eq!(settings["permission_mode"], "acceptEdits");
    assert_eq!(settings["effort"], Value::Null);
    // What there is without what is set here.
    let inherited = &shown["inherited"];
    assert_eq!(inherited["effort"], applied(json!("high"), "user"));
    let mode = applied(json!("plan"), "everybody");
    assert_eq!(inherited["permission_mode"], mode);
    let parts = [applied(json!(text), "everybody")];
    assert_eq!(inherited["instructions"], json!(parts));
    // Without the system.
    let mine = world.ann.get("/api/me/settings").await.json();
    assert_eq!(mine["settings"]["effort"], "high");
    assert_eq!(mine["effective"]["permission_mode"]["value"], "plan");
    let effort = applied(json!("low"), "everybody");
    assert_eq!(mine["inherited"]["effort"], effort);
    let all = world.root.get("/api/settings").await.json();
    assert_eq!(
        all["settings"]["effort"],
        json!({ "value": "low", "mode": "default" })
    );
    assert_eq!(all["effective"]["effort"]["value"], "low");

    let env: Vec<String> = [
        "GIT_AUTHOR_NAME=Ann",
        "GIT_COMMITTER_NAME=Ann",
        "TZ=Europe/Berlin",
    ]
    .map(String::from)
    .to_vec();
    let arguments = |mode: &str| {
        let each = [
            "--permission-mode",
            mode,
            "--settings",
            r#"{"effortLevel":"high"}"#,
        ];
        each.map(String::from).to_vec()
    };
    let given = world.opened(json!({})).await;
    assert_eq!(given, (arguments("acceptEdits"), env.clone()));
    let given = world.opened(json!({ "permission_mode": "default" })).await;
    assert_eq!(given, (arguments("default"), env.clone()));
    let given = world.opened(json!({ "kind": "bash" })).await;
    assert_eq!(given, (vec![], env));
    assert_eq!(world.file()["claudeMd"], format!("{text}\n\n{MARKER}"));

    // Nobody can read a text in the list of processes or in the log.
    for (_, command) in &world.setup.fake.tmux().commands {
        let command = command.join(" ");
        assert!(
            !command.contains(MARKER) && !command.contains("wide"),
            "{command}"
        );
    }
    let logged = entries(&world.setup.pool).await;
    let logged: Vec<_> = logged
        .iter()
        .filter(|e| e.action == "set_settings")
        .collect();
    assert_eq!(logged.len(), 3);
    assert_eq!(logged[0].target_label.as_deref(), Some("everybody"));
    let new = &logged[0].detail["new"]["settings"];
    assert_eq!(new["effort"], json!({ "value": "low", "mode": "default" }));
    assert_eq!(new["instructions"]["value"], "25 characters");
    let changed = json!({ "changed": ["effort", "git_name"], "permission_mode": null });
    assert_eq!(logged[1].detail, changed);
    assert_eq!(logged[2].target_label.as_deref(), Some("box"));
    assert_eq!(logged[2].detail["permission_mode"], "acceptEdits");
    let logged = json!(logged).to_string();
    assert!(
        !logged.contains(MARKER) && !logged.contains("wide"),
        "{logged}"
    );

    // With the last instructions the file goes too.
    world.enforce(rules(json!({}), &[], None)).await;
    done(&world.set_system(json!({})).await);
    world.opened(json!({})).await;
    assert_eq!(world.file(), Value::Null);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_around_what_is_enforced() {
    let world = World::new().await;
    // From before the rules.
    let set = json!({ "permission_mode": "bypassPermissions", "effort": "low" });
    done(&world.set_mine(set.clone()).await);
    let secrets = [
        world.secret("CLAUDE_CODE_EFFORT_LEVEL").await,
        world.secret("tz").await,
        world.secret("GIT_AUTHOR_NAME").await,
        world.secret("CLAUDE_CODE_DISABLE_CLAUDE_MDS").await,
        world.secret("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB").await,
    ];
    let harmless = world.secret("NOTE").await;
    let enforced = [
        "permission_mode",
        "effort",
        "instructions",
        "git_name",
        "time_zone",
    ];
    let rule = json!({ "permission_mode": "acceptEdits", "effort": "high",
        "instructions": "the rule", "git_name": "House", "time_zone": "UTC" });
    world.enforce(rules(rule, &enforced, None)).await;

    // What was there may stay, and has no effect.
    let mut more = set.clone();
    more["instructions"] = json!("mine");
    done(&world.set_mine(more).await);
    for (name, value) in [
        ("effort", json!("low")),
        ("git_name", json!("Ann")),
        ("time_zone", json!("Asia/Tokyo")),
        ("permission_mode", json!("plan")),
    ] {
        let reply = world.set_system(json!({ name: value })).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
        assert!(error(&reply).contains(name), "{}", reply.text());
    }
    for mode in ["bypassPermissions", "plan"] {
        let reply = world.open(json!({ "permission_mode": mode })).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{mode}");
        assert!(
            error(&reply).contains("set by an admin"),
            "{}",
            reply.text()
        );
    }
    assert_eq!(world.terminals(), 0);

    let expected = json!({
        "claudeMd": "the rule\n\nmine",
        "disableAutoMode": "disable",
        "effortLevel": "high",
        "permissions": {
            "defaultMode": "acceptEdits", "disableBypassPermissionsMode": "disable",
        },
        "env": {
            "CLAUDE_CODE_DISABLE_CLAUDE_MDS": "0",
            "CLAUDE_CODE_SAFE_MODE": "0",
            "CLAUDE_CODE_SIMPLE": "0",
            "CLAUDE_CODE_EFFORT_LEVEL": "high",
            "GIT_AUTHOR_NAME": "House",
            "GIT_COMMITTER_NAME": "House",
            "TZ": "UTC",
        },
    });
    for kind in ["claude", "bash"] {
        world.setup.fake.tmux().settings = None;
        let (arguments, env) = world.opened(json!({ "kind": kind })).await;
        assert_eq!(world.file(), expected, "{kind}");
        let expected = ["--permission-mode", "acceptEdits"];
        assert_eq!(arguments, &expected[..if kind == "claude" { 2 } else { 0 }]);
        let expected = [
            "NOTE=x",
            "GIT_AUTHOR_NAME=House",
            "GIT_COMMITTER_NAME=House",
            "TZ=UTC",
        ];
        assert_eq!(env, expected);
    }
    // And the list of secrets says so.
    let path = format!("/api/systems/{}/secrets", world.setup.system.0);
    let listed = world.ann.get(&path).await.json();
    for one in listed["secrets"].as_array().unwrap() {
        let is_withheld = secrets.iter().any(|id| one["id"] == json!(id));
        assert_eq!(one["withheld"].is_string(), is_withheld, "{one}");
        assert!(is_withheld || one["id"] == json!(harmless));
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_is_kept_within_the_most() {
    let world = World::new().await;
    done(
        &world
            .set_mine(json!({ "permission_mode": "bypassPermissions" }))
            .await,
    );
    world
        .enforce(rules(json!({}), &[], Some("acceptEdits")))
        .await;
    for mode in ["bypassPermissions", "auto"] {
        let reply = world.open(json!({ "permission_mode": mode })).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{mode}");
        assert!(
            error(&reply).contains("the most is Accept edits"),
            "{}",
            reply.text()
        );
        let reply = world.set_system(json!({ "permission_mode": mode })).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{mode}");
    }
    let mode = async |more| world.opened(more).await.0[1].clone();
    assert_eq!(mode(json!({})).await, "acceptEdits");
    assert_eq!(mode(json!({ "permission_mode": "plan" })).await, "plan");
    done(
        &world
            .set_system(json!({ "permission_mode": "default" }))
            .await,
    );
    assert_eq!(mode(json!({})).await, "default");
    // Only Claude Code has one.
    let reply = world
        .open(json!({ "kind": "bash", "permission_mode": "plan" }))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_terminal_opens_without_what_is_enforced() {
    let world = World::new().await;
    let set = json!({ "instructions": "x", "time_zone": "UTC" });
    let broken = |exit, is_not_root| {
        let mut tmux = world.setup.fake.tmux();
        (tmux.settings_exit, tmux.is_not_root) = (exit, is_not_root);
    };
    for (enforced, most) in [
        (&["instructions"][..], None),
        (&["time_zone"], None),
        (&[], Some("auto")),
    ] {
        world.enforce(rules(set.clone(), enforced, most)).await;
        let is_of_zone = enforced == ["time_zone"];
        for (exit, is_not_root, why) in [
            (Some(3), false, "/etc/claude-code"),
            (Some(4), false, "time zone"),
            (Some(1), false, "/etc/claude-code"),
            (None, true, "as root"),
        ] {
            broken(exit, is_not_root);
            // Then all but the zone is there: see below.
            if exit == Some(4) && !is_of_zone {
                continue;
            }
            for kind in ["claude", "bash"] {
                let reply = world.open(json!({ "kind": kind })).await;
                assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
                assert!(error(&reply).contains(why), "{}", reply.text());
            }
        }
    }
    assert_eq!(world.terminals(), 0);

    // A default is no reason to keep a terminal from opening, which says so.
    world.enforce(rules(set, &[], None)).await;
    for (exit, is_not_root, has_zone) in [
        (Some(3), false, true),
        (Some(4), false, false),
        (None, true, false),
    ] {
        broken(exit, is_not_root);
        let reply = world.open(json!({})).await;
        assert_eq!(reply.status, StatusCode::CREATED);
        let problem = reply.json()["settings_problem"].clone();
        assert!(problem.is_string() && !problem.to_string().contains("it is broken"));
        // One that the system does not know would be read as UTC.
        let (_, env) = world.given_to(&reply);
        assert_eq!(env.contains(&"TZ=UTC".into()), has_zone, "{problem}");
    }
    // A system without root goes on as before if nothing is set.
    world.enforce(rules(json!({}), &[], None)).await;
    broken(None, true);
    world.opened(json!({})).await;
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_comes_while_a_terminal_opens_counts() {
    let world = World::new().await;
    // It is held up at each of its commands: the list, git, the
    // settings, what the shared memory needs to know, tmux.
    for at in 0..5 {
        world.enforce(rules(json!({}), &[], None)).await;
        let (mut asked, mut go_on) = world.setup.fake.hold();
        let change = async {
            for _ in 0..at {
                asked.await.unwrap();
                let next = world.setup.fake.hold();
                go_on.send(()).unwrap();
                (asked, go_on) = next;
            }
            asked.await.unwrap();
            world.enforce(rules(json!({}), &[], Some("plan"))).await;
            go_on.send(()).unwrap();
        };
        let choice = json!({ "permission_mode": "bypassPermissions" });
        let (reply, ()) = tokio::join!(world.open(choice), change);
        // Only the list comes before the rules are read.
        match at {
            0 => assert_eq!(reply.status, StatusCode::FORBIDDEN),
            _ => {
                assert_eq!(reply.status, StatusCode::CONFLICT, "{at}: {}", reply.text());
                assert!(error(&reply).contains("changed the settings meanwhile"));
            }
        }
        assert_eq!(world.terminals(), 0, "{at}");
    }
    let created = entries(&world.setup.pool).await;
    let results = created.iter().filter(|e| e.action == "create_terminal");
    let results: Vec<&str> = results.map(|entry| &*entry.result).collect();
    assert_eq!(results, ["failed"; 4]);
    let credentials = "SELECT count(*) FROM terminal_credentials";
    let credentials: i64 = sqlx::query_scalar(credentials)
        .fetch_one(&world.setup.pool)
        .await
        .unwrap();
    assert_eq!(credentials, 0);
    world.setup.finish().await;
}

/// They are held in memory until the system has them, as many secrets are.
#[tokio::test(flavor = "multi_thread")]
async fn long_instructions_take_one_of_the_few_places() {
    let world = World::new().await;
    let (state, ann, system) = (&world.setup.state, world.setup.ann, world.setup.system);
    let given = || {
        let choice = Choice::OfSystem;
        injection::for_terminal(state, ann, system, Kind::Bash, choice, None, Utc::now())
    };
    let long = json!({ "instructions": "x".repeat(17 * 1024) });
    done(&world.set_mine(long).await);
    let first = given().await.unwrap();
    let second = given().await;
    assert!(matches!(second, Err(ApiError::Busy(_))), "{second:?}");
    drop(first);
    assert!(given().await.is_ok());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_and_settings_go_together() {
    let world = World::new().await;
    let new = json!({ "scope": "user", "kind": "ollama_cloud", "name": "a", "model": "m",
        "key": MARKER });
    let reply = world
        .ann
        .send(Method::POST, "/api/backends", Some(new))
        .await;
    let backend = reply.json()["id"].clone();
    let set = json!({ "prompt_caching_1h": true, "effort": "low", "git_email": "a@example.com" });
    world.enforce(rules(set, &["effort"], None)).await;
    let (arguments, env) = world.opened(json!({ "backend": backend })).await;
    let expected = r#"{"env":{"ENABLE_PROMPT_CACHING_1H":"1"}}"#;
    assert_eq!(arguments, ["--settings", expected]);
    assert!(env.contains(&format!("ANTHROPIC_AUTH_TOKEN={MARKER}")));
    assert!(env.contains(&"GIT_AUTHOR_EMAIL=a@example.com".into()));
    assert_eq!(env.len(), 9, "{env:?}");
    let file = json!({ "effortLevel": "low", "env": { "CLAUDE_CODE_EFFORT_LEVEL": "low" } });
    assert_eq!(world.file(), file);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_makes_no_sense_is_refused_with_a_reason() {
    let world = World::new().await;
    let long = "x".repeat(100_000);
    for (set, why) in [
        (json!({ "permission_mode": "yolo" }), "permission_mode"),
        (json!({ "effort": "low; id" }), "effort"),
        (json!({ "recap": "yes" }), "recap"),
        (json!({ "instructions": long }), "too long"),
        (json!({ "instructions": "a\nb\u{200b}" }), "line 2"),
        (json!({ "git_name": "Ann\nGIT_SSH_COMMAND=x" }), "git_name"),
        (json!({ "time_zone": "../../etc/passwd" }), "time_zone"),
        (json!({ "model": "x" }), "does not exist"),
    ] {
        let of_all = rules(set.clone(), &[], None);
        let replies = [
            world.set_mine(set.clone()).await,
            world.set_system(set).await,
            world
                .root
                .send(Method::PUT, "/api/settings", Some(of_all))
                .await,
        ];
        for reply in replies {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
            assert!(error(&reply).contains(why), "{}", reply.text());
        }
    }
    let mut forgotten = own(json!({}));
    forgotten["settings"]
        .as_object_mut()
        .unwrap()
        .remove("effort");
    let path = "/api/me/settings";
    let reply = world.ann.send(Method::PUT, path, Some(forgotten)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(error(&reply).contains("effort"), "{}", reply.text());
    // A rule that no terminal could follow.
    let more_than_most = rules(json!({ "permission_mode": "auto" }), &[], Some("plan"));
    let mut without_value = rules(json!({}), &[], None);
    without_value["settings"]["effort"] = json!({ "value": null, "mode": "enforced" });
    for (body, status) in [
        (more_than_most, StatusCode::BAD_REQUEST),
        (without_value, StatusCode::BAD_REQUEST),
    ] {
        let reply = world
            .root
            .send(Method::PUT, "/api/settings", Some(body))
            .await;
        assert_eq!(reply.status, status, "{}", reply.text());
    }
    assert_eq!(world.file(), Value::Null);

    // One that was saved under other rules is not used without a word.
    for (scope, whose) in [
        ("user", "your account"),
        ("system", "of the system"),
        ("everybody", "for everybody"),
    ] {
        done(&world.set_system(json!({ "effort": "low" })).await);
        done(&world.set_mine(json!({ "effort": "low" })).await);
        let query = "UPDATE settings SET chosen = '{\"time_zone\": \"../x\"}' WHERE scope = $1";
        let change = sqlx::query(query).bind(scope);
        change.execute(&world.setup.pool).await.unwrap();
        let reply = world.open(json!({})).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(error(&reply).contains(whose), "{}", reply.text());
        done(&world.set_mine(json!({})).await);
        done(&world.set_system(json!({})).await);
    }
    assert_eq!(world.terminals(), 0);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_not_saved_over_another() {
    let world = World::new().await;
    for (client, path, body) in [
        (
            &world.ann,
            "/api/me/settings",
            own(json!({ "effort": "low" })),
        ),
        (
            &world.ann,
            &*world.system(),
            own(json!({ "effort": "low" })),
        ),
        (
            &world.root,
            "/api/settings",
            rules(json!({ "effort": "low" }), &[], None),
        ),
    ] {
        let version = client.get(path).await.json()["version"].clone();
        let mut change = body.clone();
        change["version"] = version.clone();
        done(&client.send(Method::PUT, path, Some(change.clone())).await);
        let reply = client.send(Method::PUT, path, Some(change)).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
        let now = client.get(path).await.json()["version"].clone();
        assert_ne!(now, version);
        // The same again is no change.
        done(&client.send(Method::PUT, path, Some(body)).await);
        assert_eq!(client.get(path).await.json()["version"], now);
    }
    let logged = entries(&world.setup.pool).await;
    let changes = logged.iter().filter(|e| e.action == "set_settings");
    assert_eq!(changes.count(), 3);
    // Two admins at once: the second waits, and sees what the first did.
    let mut tx = world.setup.pool.begin().await.unwrap();
    let change = "UPDATE settings SET version = version + 1 WHERE scope = 'everybody'";
    sqlx::query(change).execute(&mut *tx).await.unwrap();
    let holder = process_id(&mut tx).await;
    let mut late = rules(json!({}), &[], None);
    late["version"] = world.root.get("/api/settings").await.json()["version"].clone();
    let saved = world.root.send(Method::PUT, "/api/settings", Some(late));
    let first = async {
        wait_for_blocked(&world.setup.pool, holder, 1).await;
        tx.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(saved, first);
    assert_eq!(reply.status, StatusCode::CONFLICT);
    // Nobody else has any of it.
    let bob = add_user(&world.setup.pool, "bob", false, &[]).await;
    let bob = world.setup.client(bob).await;
    let theirs = bob.get("/api/me/settings").await.json();
    assert_eq!(theirs["settings"], own(json!({}))["settings"]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_terminal_follows_the_rules_too() {
    for (enforced, exit) in [
        (&["time_zone"][..], None),
        (&["time_zone"], Some(3)),
        (&[], Some(4)),
    ] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        let root = add_user(site.pool(), "boss", true, &[]).await;
        let root = site.setup.client(root).await;
        let body = rules(
            json!({ "time_zone": "UTC", "effort": "low" }),
            enforced,
            None,
        );
        done(&root.send(Method::PUT, "/api/settings", Some(body)).await);
        site.setup.fake.tmux().settings_exit = exit;
        let new = json!({ "name": "box", "size_id": site.size, "script": "make" });
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let system: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
        let worker = site.worker();
        let system = SystemId(system);
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;

        let last = ann.get(&format!("/api/systems/{}/setup", system.0)).await;
        let last = last.json()["last"].clone();
        let is_enforced = !enforced.is_empty();
        let is_open = exit.is_none() || !is_enforced;
        assert_eq!(last["terminal"].is_string(), is_open, "{last}");
        assert_eq!(last["problem"].is_string(), !is_open, "{last}");
        let is_without = exit.is_some() && is_open;
        assert_eq!(last["settings_problem"].is_string(), is_without, "{last}");
        {
            let tmux = site.setup.fake.tmux();
            assert_eq!(tmux.sessions.len(), usize::from(is_open));
            assert_eq!(tmux.browser.is_some(), is_open);
            for session in tmux.sessions.values() {
                assert_eq!(session.env.contains(&"TZ=UTC".into()), is_enforced);
                assert_eq!(session.inner.len(), 3);
            }
        }
        site.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_terminal_has_a_stand_in_for_a_browser() {
    let world = World::new().await;
    let put = || {
        let mut tmux = world.setup.fake.tmux();
        let commands = std::mem::take(&mut tmux.commands);
        let at = |word: &str| {
            commands
                .iter()
                .position(|(_, command)| command.iter().any(|one| one == word))
        };
        // First, for a program that asks for a page at once.
        assert!(at("triple-c-pages").unwrap() < at("new-session").unwrap());
        tmux.browser.take()
    };
    for kind in ["claude", "bash"] {
        world.opened(json!({ "kind": kind })).await;
        let text = put().unwrap();
        assert!(text.starts_with("#!/bin/bash\n# triple-c-open:"), "{text}");
    }
    // A terminal opens without it all the same, and says nothing of it.
    world.setup.fake.tmux().browser_exit = Some(3);
    world.opened(json!({})).await;
    assert_eq!(put(), None);
    world.setup.finish().await;
}

/// Whatever else is enforced: that is in place.
#[tokio::test(flavor = "multi_thread")]
async fn a_users_own_unknown_zone_keeps_no_terminal_from_opening() {
    let world = World::new().await;
    world.enforce(rules(json!({}), &[], Some("auto"))).await;
    let zone = json!({ "time_zone": "Asia/Calcutta" });
    done(&world.set_mine(zone).await);
    world.setup.fake.tmux().settings_exit = Some(4);
    for kind in ["claude", "bash"] {
        let reply = world.open(json!({ "kind": kind })).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let problem = reply.json()["settings_problem"].to_string();
        assert!(problem.contains("time zone"), "{problem}");
        let (_, env) = world.given_to(&reply);
        assert!(!env.iter().any(|pair| pair.starts_with("TZ=")), "{env:?}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_does_not_get_around_the_hook() {
    let world = World::new().await;
    world.secret("CLAUDE_CODE_SHELL_PREFIX").await;
    let is_given = |env: Vec<String>| {
        env.iter()
            .any(|pair| pair.starts_with("CLAUDE_CODE_SHELL_PREFIX="))
    };
    // Without a hook it is the user's own affair.
    world.enforce(rules(json!({}), &[], Some("auto"))).await;
    assert!(is_given(world.opened(json!({})).await.1));
    world.enforce(rules(json!({}), &[], Some("default"))).await;
    assert!(!is_given(world.opened(json!({})).await.1));
    world.setup.finish().await;
}

/// So that the service can be taken back to a version that did not have them yet.
#[tokio::test(flavor = "multi_thread")]
async fn settings_of_a_later_version_are_ignored_when_read_and_refused_in_requests() {
    let world = World::new().await;
    let set = rules(json!({ "effort": "low" }), &["effort"], None);
    world.enforce(set).await;
    done(&world.set_mine(json!({ "git_name": "Ann" })).await);
    done(&world.set_system(json!({ "tui": "fullscreen" })).await);
    let later = "UPDATE settings SET chosen = chosen || '{\"later\": {\"a\": [1]}, \"other\": null}',
                 enforced = CASE scope WHEN 'everybody' THEN enforced || '[\"later\"]' ELSE enforced END";
    sqlx::query(later).execute(&world.setup.pool).await.unwrap();
    let (arguments, env) = world.opened(json!({})).await;
    assert!(arguments.join(" ").contains("fullscreen"), "{arguments:?}");
    assert!(env.contains(&"GIT_AUTHOR_NAME=Ann".to_owned()), "{env:?}");
    assert!(world.file().to_string().contains("low"));
    // Also for the overview, which reads them in another way.
    let system = world.setup.system;
    let (pool, ann) = (&world.setup.pool, world.setup.ann);
    let showing = settings::showing_messages(pool, ann, &[system]).await;
    assert!(showing.unwrap().contains(&system));
    for path in ["/api/settings", "/api/me/settings", &world.system()] {
        let client = if path == "/api/settings" {
            &world.root
        } else {
            &world.ann
        };
        let reply = client.get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        assert!(!reply.text().contains("later"), "{}", reply.text());
    }
    let mut body = own(json!({}));
    body["settings"]["later"] = Value::Null;
    let refused = world
        .ann
        .send(Method::PUT, "/api/me/settings", Some(body))
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(error(&refused).contains("does not exist"));
}
