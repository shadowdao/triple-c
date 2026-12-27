//! How a terminal comes to a backend on Amazon Bedrock: what it is given and what it is not,
//! and when it does not open.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::TimeDelta;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::time::timeout;
use triple_c_web::bedrock::COMMAND;
use triple_c_web::injection::{RESERVED_BY_BACKEND, RESERVED_BY_BEDROCK};
use triple_c_web::settings::Values;
use triple_c_web::{injection, reconcile};
use uuid::Uuid;

mod common;

use common::aws::{Answer, Aws, GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET};
use common::creation::Site;
use common::jobs::ended;
use common::sign_in::entries;
use common::terminals::Setup;
use common::{add_user, Client, Reply};

const PROFILE: &str = "eu.anthropic.claude-fake-v1";
const SMALL: &str = "eu.anthropic.small-fake-v1";
const PROOF: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN=";
/// What a terminal gets, as the trial in `web/e2e/bedrock` starts the real Claude Code with.
const START: &str = include_str!("../../e2e/bedrock/start.json");

struct World {
    aws: Aws,
    setup: Setup,
    ann: Client,
    root: Client,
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

fn bedrock(name: &str) -> Value {
    json!({ "scope": "user", "kind": "bedrock", "name": name, "region": "eu-central-1",
        "model": PROFILE, "small_model": SMALL, "key": format!("{ID}:{SECRET}") })
}

/// The value of an argument, which is JSON.
fn argument(arguments: &[String], name: &str) -> Option<Value> {
    let mut at = arguments
        .iter()
        .enumerate()
        .filter(|(_, word)| *word == name);
    let found = at.next().map(|(at, _)| arguments[at + 1].clone());
    assert_eq!(at.next(), None, "{name} twice");
    found.map(|text| serde_json::from_str(&text).unwrap())
}

impl World {
    async fn new() -> World {
        let aws = Aws::start().await;
        let sts = aws.sts(Duration::from_secs(5));
        let mut setup = Setup::empty(|state| state.sts = sts.into()).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let ann = setup.ann().await;
        let root = add_user(&setup.pool, "root", true, &[]).await;
        World {
            aws,
            root: setup.client(root).await,
            setup,
            ann,
        }
    }

    async fn added(&self, body: Value) -> Uuid {
        id(&self
            .ann
            .send(Method::POST, "/api/backends", Some(body))
            .await)
    }

    async fn chooses(&self, backend: impl Into<Option<Uuid>>) {
        let path = format!("/api/systems/{}/backend", self.setup.system.0);
        let body = json!({ "backend_id": backend.into() });
        let reply = self.ann.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    /// With a backend on Bedrock that is chosen for the system.
    async fn on_bedrock() -> (World, Uuid) {
        let world = World::new().await;
        let backend = world.added(bedrock("aws")).await;
        world.chooses(backend).await;
        (world, backend)
    }

    /// A secret of Ann's that is chosen for the system.
    async fn secret(&self, name: &str, value: Value) -> Uuid {
        let body = json!({ "scope": "user", "name": name, "value": value });
        let secret = id(&self
            .ann
            .send(Method::POST, "/api/secrets", Some(body))
            .await);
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

    /// The environment of this new terminal, but for `TERM` and what every Claude has, and
    /// the arguments of its `claude`.
    fn start_of(&self, opened: &Reply) -> (Vec<String>, Vec<String>) {
        let terminal = id(opened).to_string();
        let tmux = self.setup.fake.tmux();
        let session = &tmux.sessions[&terminal];
        let arguments = match &*session.kind {
            "claude" => session.inner[4..].to_vec(),
            _ => Vec::new(),
        };
        (session.given(), arguments)
    }

    async fn credentials(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM terminal_credentials")
            .fetch_one(&self.setup.pool)
            .await
            .unwrap()
    }

    async fn sql(&self, query: &str) {
        let query = sqlx::AssertSqlSafe(query.to_owned());
        let done = sqlx::raw_sql(query).execute(&self.setup.pool).await;
        done.unwrap();
    }

    /// Sets these for everybody, as an admin does.
    async fn everybody(&self, set: &Value, mode: &str, most: Value) {
        let mut settings = json!(Values::default());
        for (name, value) in settings.as_object_mut().unwrap() {
            *value = match &set[name] {
                Value::Null => json!({ "value": null, "mode": "default" }),
                set => json!({ "value": set, "mode": mode }),
            };
        }
        let body = json!({ "settings": settings, "max_permission_mode": most });
        let reply = self
            .root
            .send(Method::PUT, "/api/settings", Some(body))
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }
}

/// Without what nobody may see.
fn without_proof(environment: &[String]) -> Vec<String> {
    let each = environment
        .iter()
        .map(|pair| match pair.strip_prefix(PROOF) {
            Some(proof) => {
                let secret = proof
                    .strip_prefix("Bearer tcwb_")
                    .expect("it is no proof for this");
                assert_eq!(secret.len(), 43, "{proof}");
                format!("{PROOF}Bearer tcwb_PROOF")
            }
            None => pair.clone(),
        });
    each.collect()
}

fn expected() -> Vec<String> {
    let pairs = [
        "CLAUDE_CODE_USE_BEDROCK=1",
        "AWS_REGION=eu-central-1",
        &format!("ANTHROPIC_MODEL={PROFILE}"),
        &format!("ANTHROPIC_DEFAULT_OPUS_MODEL={PROFILE}"),
        &format!("ANTHROPIC_DEFAULT_SONNET_MODEL={PROFILE}"),
        &format!("ANTHROPIC_DEFAULT_HAIKU_MODEL={SMALL}"),
        &format!("ANTHROPIC_DEFAULT_FABLE_MODEL={PROFILE}"),
        "AWS_CONTAINER_CREDENTIALS_FULL_URI=https://tcw.example.com/aws-credentials",
        "AWS_CONTAINER_AUTHORIZATION_TOKEN=Bearer tcwb_PROOF",
    ];
    pairs.map(String::from).to_vec()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_terminal_with_bedrock_has() {
    let (world, _) = World::on_bedrock().await;
    let opened = world.open("claude", None).await;
    assert_eq!(opened.json()["backend_problem"], Value::Null);
    let (environment, arguments) = world.start_of(&opened);
    assert_eq!(without_proof(&environment), expected());
    let settings = argument(&arguments, "--settings").unwrap();
    assert_eq!(settings["awsCredentialExport"], json!(COMMAND));
    // Beside the shared memory's, in the same one.
    assert_eq!(
        settings["permissions"]["allow"][0],
        "mcp__triple-c-memory__search_notes"
    );
    assert!(settings["hooks"].is_object());

    // The trial with the real Claude Code starts it with this. The hooks have one of their own.
    let mut settings = settings;
    settings.as_object_mut().unwrap().remove("hooks");
    let made = json!({ "environment": without_proof(&environment), "settings": settings,
        "mcp_config": argument(&arguments, "--mcp-config") });
    let noted: Value = serde_json::from_str(START).unwrap();
    let text = serde_json::to_string_pretty(&made).unwrap();
    assert!(made == noted, "start.json should be:\n{text}");

    // The listing says what it is called, and AWS was asked once, before Claude Code was.
    let listed = world.ann.get(&world.setup.path()).await.json();
    assert_eq!(listed[0]["backend"], "aws");
    assert_eq!(world.aws.calls().len(), 1);

    let shell = world.open("bash", None).await;
    assert_eq!(shell.json()["backend_problem"], Value::Null);
    let (environment, _) = world.start_of(&shell);
    assert_eq!(without_proof(&environment), expected());
    let kind_of = |environment: &[String]| environment.last().unwrap().clone();
    let first = world.start_of(&opened).0;
    assert_ne!(kind_of(&environment), kind_of(&first), "one proof for two");
    let count = "SELECT count(*) FROM terminal_credentials WHERE backend_id IS NOT NULL";
    let count: i64 = sqlx::query_scalar(count)
        .fetch_one(&world.setup.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_secret_is_in_the_arguments() {
    let (world, _) = World::on_bedrock().await;
    let mut proofs = Vec::new();
    for kind in ["claude", "bash"] {
        let opened = world.open(kind, None).await;
        let (environment, _) = world.start_of(&opened);
        let proof = environment.iter().find_map(|pair| pair.strip_prefix(PROOF));
        proofs.push(proof.unwrap()["Bearer tcwb_".len()..].to_owned());
        assert!(!opened.text().contains(&proofs[proofs.len() - 1]));
    }
    let secrets = [GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET, "ASIA"];
    {
        let tmux = world.setup.fake.tmux();
        for (_, command) in &tmux.commands {
            let command = command.join(" ");
            for secret in proofs.iter().map(String::as_str).chain(secrets) {
                assert!(!command.contains(secret), "{command}");
            }
        }
        // The proof is in what starts its terminal alone, and the rest never gets there.
        for proof in &proofs {
            let has_it = |env: &&Vec<String>| env.concat().contains(proof);
            assert_eq!(tmux.environments.iter().filter(has_it).count(), 1);
        }
        let all = tmux.environments.concat().concat();
        assert!(secrets.iter().all(|secret| !all.contains(secret)));
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_settings_file_leads_elsewhere() {
    let (world, _) = World::on_bedrock().await;
    // All that can become a variable, and nothing of it enforced.
    let set = json!({ "prompt_caching_1h": true, "effort": "high", "recap": true,
        "tui": "fullscreen", "git_name": "Ann", "time_zone": "Europe/Berlin",
        "instructions": "Be kind" });
    world.everybody(&set, "default", Value::Null).await;
    let opened = world.open("claude", None).await;
    let (environment, arguments) = world.start_of(&opened);
    let settings = argument(&arguments, "--settings").unwrap();
    let given = settings["env"].as_object().unwrap();

    // What the terminal has, but for the proof.
    let mut left = given.clone();
    assert_eq!(left.remove("ENABLE_PROMPT_CACHING_1H"), Some(json!("1")));
    for pair in expected() {
        let (name, value) = pair.split_once('=').unwrap();
        if name != "AWS_CONTAINER_AUTHORIZATION_TOKEN" {
            assert_eq!(left.remove(name), Some(json!(value)), "{name}");
        }
    }
    // Whatever `~/.aws/config` says: Claude Code asks there which profiles there are.
    let host = |name: &str| format!("https://{name}.eu-central-1.amazonaws.com");
    for (name, address) in [
        ("AWS_ENDPOINT_URL_BEDROCK", host("bedrock")),
        ("AWS_ENDPOINT_URL_BEDROCK_RUNTIME", host("bedrock-runtime")),
    ] {
        assert_eq!(left.remove(name), Some(json!(address)), "{name}");
    }
    // It would run this, and ask AWS first who the person is, with their own key.
    assert_eq!(settings["awsAuthRefresh"], "");
    // And nothing under each other name that leads somewhere.
    assert!(left.values().all(|value| value == ""), "{left:?}");
    let mut names: Vec<&str> = left.keys().map(String::as_str).collect();
    let mut wanted: Vec<&str> = [
        &RESERVED_BY_BACKEND[..],
        &RESERVED_BY_BEDROCK,
        &["AWS_ENDPOINT_URL"],
    ]
    .concat();
    wanted.retain(|name| {
        // The AWS CLI finds nothing if there is an empty one of the first two.
        let is_left_out = [
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
        ];
        let is_set = |pair: &String| pair.starts_with(&format!("{name}="));
        !is_left_out.contains(name) && !environment.iter().any(is_set)
    });
    names.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(names, wanted);
    for name in ["AWS_ENDPOINT_URL", "AWS_BEARER_TOKEN_BEDROCK"] {
        assert!(names.contains(&name), "{name}");
    }

    // What is enforced is in another file, which ranks above this: it says nothing of them.
    world.everybody(&set, "enforced", json!("default")).await;
    id(&world.open("claude", None).await);
    let file = world.setup.fake.tmux().settings.clone().unwrap();
    let file: Value = serde_json::from_str(&file).unwrap();
    let enforced = file["env"].as_object().unwrap();
    assert!(enforced.contains_key("ENABLE_PROMPT_CACHING_1H"));
    let both: Vec<&String> = enforced
        .keys()
        .filter(|name| given.contains_key(*name) && *name != "ENABLE_PROMPT_CACHING_1H")
        .collect();
    assert_eq!(both, Vec::<&String>::new());
    assert_eq!(file["awsCredentialExport"], Value::Null);
    world.setup.finish().await;
}

/// The text that Claude Code is given, with the environment that it is given, in the real
/// `sh`. `tests/aws_command.rs` has what it does if the service answers badly.
#[tokio::test(flavor = "multi_thread")]
async fn the_command_prints_what_the_service_answers() {
    let (world, _) = World::on_bedrock().await;
    let opened = world.open("claude", None).await;
    let (environment, arguments) = world.start_of(&opened);
    let settings = argument(&arguments, "--settings").unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join(".curlrc"),
        "url = \"http://127.0.0.1:9/\"\n",
    )
    .unwrap();
    let here = format!("http://{}", world.setup.address);
    let printed = async |environment: &[String]| {
        let pairs = environment.iter().map(|pair| {
            let (name, value) = pair.split_once('=').unwrap();
            (
                name.to_owned(),
                value.replace("https://tcw.example.com", &here),
            )
        });
        let mut command = Command::new("sh");
        command
            .args(["-c", settings["awsCredentialExport"].as_str().unwrap()])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", home.path())
            .envs(pairs)
            .kill_on_drop(true);
        let done = timeout(Duration::from_secs(50), command.output()).await;
        let done = done.unwrap().unwrap();
        assert!(done.status.success());
        serde_json::from_slice::<Value>(&done.stdout).unwrap()
    };
    let given = printed(&environment).await;
    // Those of the test before it opened.
    assert_eq!(given["AccessKeyId"], "ASIAFAKE1");
    assert_eq!(given["SecretAccessKey"], format!("{GIVEN_SECRET}1"));
    assert_eq!(given["SessionToken"], format!("{GIVEN_TOKEN}1//+=="));
    assert_eq!(world.aws.calls().len(), 1);

    let path = format!("{}/{}", world.setup.path(), id(&opened));
    let gone = world.ann.send(Method::DELETE, &path, None).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    let given = printed(&environment).await;
    assert_eq!(given["AccessKeyId"], "NOACCESSNOACCESS");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_key_is_known_before_claude_opens() {
    let (world, backend) = World::on_bedrock().await;
    let no = |code| Answer::No(403, code, "The security token is invalid".into());
    for (answer, why) in [
        (no("InvalidClientTokenId"), "AWS does not accept the key"),
        (no("AccessDenied"), "sts:GetFederationToken"),
    ] {
        // What AWS said last is remembered for a minute.
        world.setup.state.sessions.age(TimeDelta::minutes(2));
        world.aws.next([answer]);
        let reply = world.open("claude", None).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert_eq!(reply.json()["code"], "backend_unavailable");
        assert!(error(&reply).contains(why), "{}", reply.text());
        assert!(world.setup.fake.tmux().sessions.is_empty());
        assert_eq!(world.credentials().await, 0);
    }

    // A shell opens, says it, and has nothing of the backend.
    world.setup.state.sessions.age(TimeDelta::minutes(2));
    world.aws.next([no("InvalidClientTokenId")]);
    let shell = world.open("bash", None).await;
    let problem = shell.json()["backend_problem"].clone();
    assert!(problem
        .as_str()
        .unwrap()
        .contains("does not accept the key"));
    assert_eq!(world.start_of(&shell).0, Vec::<String>::new());
    let listed = world.ann.get(&world.setup.path()).await.json();
    assert_eq!(listed[0]["backend"], Value::Null);
    assert_eq!(world.credentials().await, 0);

    // The same if what is stored cannot be opened, for which AWS is not asked.
    world.aws.calls();
    world.sql("UPDATE backends SET sealed = 'x'").await;
    let reply = world.open("claude", None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(error(&reply).contains("cannot be read"), "{}", reply.text());
    // Or if it is gone.
    world
        .sql(&format!("DELETE FROM backends WHERE id = '{backend}'"))
        .await;
    let reply = world.open("claude", Some(json!(backend))).await;
    assert!(error(&reply).contains("was removed"), "{}", reply.text());
    assert_eq!(world.aws.calls().len(), 0);
    world.setup.finish().await;
}

/// While the rest is put in place, which can take as long as the system likes.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_backend_is_counts_when_the_terminal_starts() {
    let (world, backend) = World::on_bedrock().await;
    let meanwhile = async |change: &str| {
        let (asked, go_on) = world.setup.fake.hold();
        let opens = world.open("claude", None);
        let changes = async {
            // The listing. What the terminal is to have is looked up after it.
            asked.await.unwrap();
            let (asked, last) = world.setup.fake.hold();
            go_on.send(()).unwrap();
            asked.await.unwrap();
            world.sql(change).await;
            last.send(()).unwrap();
        };
        tokio::join!(opens, changes).0
    };
    let to = "UPDATE backends SET region = 'us-east-1', model = 'us.anthropic.new',
        small_model = NULL, version = version + 1, address = replace(address, 'eu-central-1',
        'us-east-1')";
    let opened = meanwhile(to).await;
    let (environment, arguments) = world.start_of(&opened);
    assert!(environment.contains(&"AWS_REGION=us-east-1".into()));
    assert!(environment.contains(&"ANTHROPIC_DEFAULT_HAIKU_MODEL=us.anthropic.new".into()));
    let settings = argument(&arguments, "--settings").unwrap();
    assert_eq!(settings["env"]["ANTHROPIC_MODEL"], "us.anthropic.new");
    assert!(world.aws.calls()[0].host.contains("us-east-1"));

    let before = world.credentials().await;
    assert_eq!(before, 2);
    let gone = meanwhile(&format!("DELETE FROM backends WHERE id = '{backend}'")).await;
    assert_eq!(gone.status, StatusCode::CONFLICT, "{}", gone.text());
    assert_eq!(world.credentials().await, before);
    world.setup.finish().await;
}

/// Neither its own nor that of the shared memory.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_does_not_start_has_no_proof_left() {
    let (world, _) = World::on_bedrock().await;
    for (broken, status) in [
        ("new-session", StatusCode::SERVICE_UNAVAILABLE),
        // Asked for the shared memory, after the proof was made.
        ("/etc/claude-code/managed-mcp.json", StatusCode::CREATED),
    ] {
        world.setup.fake.tmux().broken = Some(broken);
        let reply = world.open("claude", None).await;
        assert_eq!(reply.status, status, "{broken}: {}", reply.text());
        if status != StatusCode::CREATED {
            assert_eq!(world.credentials().await, 0, "{broken}");
        }
    }
    world.sql("DELETE FROM terminal_credentials").await;
    world.setup.fake.tmux().broken = None;
    world.setup.fake.tmux().lost = Some("/etc/claude-code/managed-mcp.json");
    let reply = world.open("claude", None).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(world.credentials().await, 0);
    world.setup.finish().await;
}

/// Written out here, so that none leaves the list without a word.
#[tokio::test(flavor = "multi_thread")]
async fn secrets_beside_bedrock() {
    let (world, _) = World::on_bedrock().await;
    let names = [
        "AWS_REGION",
        "AWS_BEARER_TOKEN_BEDROCK",
        "AWS_CONTAINER_AUTHORIZATION_TOKEN",
        "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
        "ANTHROPIC_BEDROCK_BASE_URL",
        "ANTHROPIC_BEDROCK_MANTLE_BASE_URL",
        "ANTHROPIC_BEDROCK_REGION_PREFIX",
        "ANTHROPIC_SMALL_FAST_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION",
        "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
    ];
    assert_eq!(names, RESERVED_BY_BEDROCK);
    let mut withheld = Vec::new();
    for (index, name) in names.into_iter().enumerate() {
        let written = match index % 2 {
            0 => name.to_owned(),
            _ => name.to_ascii_lowercase(),
        };
        withheld.push(world.secret(name, env(&written, "x")).await);
    }
    withheld.push(world.secret("model", env("ANTHROPIC_MODEL", "x")).await);
    let own = json!({ "bedrock": { "access_key_id": "AKIAFAKEUSER", "secret_access_key": "x",
        "region": "us-east-1" } });
    withheld.push(world.secret("own", own).await);
    let key = json!({ "anthropic_api_key": { "key": "x" } });
    withheld.push(world.secret("key", key).await);
    // For other work: an agent that deploys to AWS needs them.
    let mut given = Vec::new();
    for name in ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_PROFILE"] {
        given.push(world.secret(name, env(name, "mine")).await);
    }

    for kind in ["claude", "bash"] {
        let opened = world.open(kind, None).await;
        let mut wanted = [
            "AWS_ACCESS_KEY_ID=mine",
            "AWS_PROFILE=mine",
            "AWS_SECRET_ACCESS_KEY=mine",
        ]
        .map(String::from)
        .to_vec();
        wanted.extend(expected());
        assert_eq!(without_proof(&world.start_of(&opened).0), wanted, "{kind}");
    }
    let path = format!("/api/systems/{}/secrets", world.setup.system.0);
    let listed = world.ann.get(&path).await.json();
    let listed = listed["secrets"].as_array().unwrap();
    assert_eq!(listed.len(), withheld.len() + given.len());
    for one in listed {
        let id: Uuid = serde_json::from_value(one["id"].clone()).unwrap();
        let why = &one["withheld"];
        assert_eq!(why.is_string(), withheld.contains(&id), "{one}");
        assert_eq!(why.is_null(), given.contains(&id), "{one}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_other_backends_are_as_before() {
    let world = World::new().await;
    let mut secrets = Vec::new();
    for name in RESERVED_BY_BEDROCK {
        world.secret(name, env(name, "mine")).await;
        secrets.push(format!("{name}=mine"));
    }
    secrets.sort_unstable();
    let ollama = json!({ "scope": "user", "kind": "ollama", "name": "o",
        "address": "http://192.0.2.7:11434", "model": "m" });
    let ollama = world.added(ollama).await;
    for backend in [None, Some(ollama)] {
        world.chooses(backend).await;
        for kind in ["claude", "bash"] {
            let opened = world.open(kind, None).await;
            let (environment, arguments) = world.start_of(&opened);
            let (mut others, of_backend): (Vec<_>, Vec<_>) = environment
                .into_iter()
                .partition(|pair| secrets.contains(pair));
            others.sort_unstable();
            assert_eq!(others, secrets);
            assert_eq!(of_backend.len(), if backend.is_some() { 7 } else { 0 });
            if kind == "claude" {
                let settings = argument(&arguments, "--settings").unwrap();
                let mut names: Vec<_> = settings.as_object().unwrap().keys().collect();
                names.sort_unstable();
                assert_eq!(names, ["hooks", "permissions"]);
            }
        }
    }
    assert_eq!(world.aws.calls().len(), 0);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bedrock_secret_is_as_before() {
    let world = World::new().await;
    let own = json!({ "bedrock": { "access_key_id": "AKIAFAKEUSER", "secret_access_key": "x",
        "region": "us-east-1" } });
    world.secret("own", own).await;
    for kind in ["claude", "bash"] {
        let (environment, arguments) = world.start_of(&world.open(kind, None).await);
        let wanted = [
            "CLAUDE_CODE_USE_BEDROCK=1",
            "AWS_ACCESS_KEY_ID=AKIAFAKEUSER",
            "AWS_SECRET_ACCESS_KEY=x",
            "AWS_REGION=us-east-1",
        ];
        assert_eq!(environment, wanted);
        assert!(!arguments.concat().contains("awsCredentialExport"));
    }
    assert_eq!(world.aws.calls().len(), 0);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_terminal_with_bedrock_and_one_with_claude() {
    let (world, backend) = World::on_bedrock().await;
    let key = json!({ "anthropic_api_key": { "key": "x" } });
    world.secret("key", key).await;
    let of_system = world.open("claude", None).await;
    let claude = world.open("claude", Some(json!("claude"))).await;
    let is_on_aws = |opened: &Reply| {
        let (environment, arguments) = world.start_of(opened);
        let settings = argument(&arguments, "--settings").unwrap();
        let has_command = settings["awsCredentialExport"].is_string();
        assert_eq!(settings["env"].is_object(), has_command);
        match has_command {
            true => assert_eq!(without_proof(&environment), expected()),
            false => assert_eq!(environment, ["ANTHROPIC_API_KEY=x"]),
        }
        has_command
    };
    assert!(is_on_aws(&of_system) && !is_on_aws(&claude));
    // And the other way round.
    world.chooses(None).await;
    let of_system = world.open("claude", None).await;
    let chosen = world.open("claude", Some(json!(backend))).await;
    assert!(!is_on_aws(&of_system) && is_on_aws(&chosen));
    world.setup.finish().await;
}

/// The two variables that no backend has count as well.
#[tokio::test(flavor = "multi_thread")]
async fn it_fits_in_whatever_the_secrets_leave() {
    let (world, _) = World::on_bedrock().await;
    let opened = world.open("bash", None).await;
    let of_backend = world.start_of(&opened).0;
    let size: usize = of_backend.iter().map(String::len).sum();
    let largest = |name: &str, room: usize| "a".repeat(room - name.len() - 1);
    // As much as fits, and one more.
    let mut left = injection::MOST - size;
    let mut index = 0;
    while left > 0 {
        let name = format!("MINE_{index:02}");
        let room = match left {
            0..=60_000 => left,
            _ => 50_000,
        };
        world.secret(&name, env(&name, &largest(&name, room))).await;
        left -= room;
        index += 1;
    }
    let opened = world.open("bash", None).await;
    let environment = world.start_of(&opened).0;
    assert_eq!(environment.len(), index + of_backend.len());
    let all: usize = environment.iter().map(String::len).sum();
    assert_eq!(all, injection::MOST);
    world.secret("ZZ", env("ZZ", "x")).await;
    let opened = world.open("bash", None).await;
    assert_eq!(world.start_of(&opened).0.len(), index + of_backend.len());
    world.setup.finish().await;
}

/// A new machine's own address, and its set-up terminal, which is a shell.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_finds_the_service_where_it_calls_itself() {
    let aws = Aws::start().await;
    let sts = aws.sts(Duration::from_secs(5));
    let mut site = Site::with_state(|_| {}, |_| {}, &[], |state| state.sts = sts.into()).await;
    let ann = site.setup.ann().await;
    let reply = ann
        .send(Method::POST, "/api/backends", Some(bedrock("aws")))
        .await;
    let backend = id(&reply);
    sqlx::query("UPDATE platforms SET connect_url = 'wss://inside.example.com:8443/connect'")
        .execute(site.pool())
        .await
        .unwrap();
    let new = json!({ "name": "box", "size_id": site.size, "script": "make",
        "backend_id": backend });
    let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let system = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    let system = triple_c_web::systems::SystemId(system);
    // A second try is one for the same terminal, which has a new proof.
    site.setup.fake.tmux().fails_to_start = 1;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "done");
    worker.stop().await;
    let url = "AWS_CONTAINER_CREDENTIALS_FULL_URI=https://inside.example.com:8443/aws-credentials";
    {
        let tmux = site.setup.fake.tmux();
        let session = tmux.sessions.values().next().unwrap();
        assert_eq!((tmux.sessions.len(), &*session.kind), (1, "setup"));
        assert!(session.env.iter().any(|pair| pair == url));
        assert!(session.env.iter().any(|pair| pair.starts_with(PROOF)));
        let starts = tmux.commands.iter();
        let starts = starts.filter(|(_, command)| command.contains(&"new-session".into()));
        assert_eq!(starts.count(), 2);
    }
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM terminal_credentials")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(made, 1);
    let last = ann.get(&format!("/api/systems/{}/setup", system.0)).await;
    assert!(
        !last.text().contains("backend_problem\":\""),
        "{}",
        last.text()
    );

    // A certificate that nothing there knows: neither `curl` nor Claude Code would get any.
    sqlx::query("UPDATE platforms SET connect_ca = 'a private authority'")
        .execute(site.pool())
        .await
        .unwrap();
    aws.calls();
    site.setup.system = system;
    let path = site.setup.path();
    let claude = json!({ "kind": "claude", "name": "work" });
    let reply = ann.send(Method::POST, &path, Some(claude)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(
        error(&reply).contains("private authority"),
        "{}",
        reply.text()
    );
    let shell = json!({ "kind": "bash", "name": "work" });
    let reply = ann.send(Method::POST, &path, Some(shell)).await;
    let problem = reply.json()["backend_problem"].clone();
    assert!(problem.as_str().unwrap().contains("private authority"));
    assert_eq!(aws.calls().len(), 0);
    reconcile::once(site.state()).await;
    let logged = entries(site.pool()).await;
    assert!(logged.iter().any(|row| row.action == "create_terminal"));
    site.finish().await;
}
