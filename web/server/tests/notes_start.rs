//! How a new terminal of Claude comes to the shared memory, when it goes without, and
//! that its credential ends with it.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use triple_c_web::machines::Power;
use triple_c_web::reconcile;
use triple_c_web::reports::{self, ReportTiming};
use triple_c_web::settings::Values;
use triple_c_web::systems::SystemId;
use triple_c_web::terminals::TerminalId;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::machine::soon;
use common::managed::{does, done, until_shown, Does};
use common::notes::Agent;
use common::terminals::{Fake, Setup};
use common::{add_user, Client};

const VARIABLE: &str = "TRIPLE_C_MEMORY_TOKEN=";

/// Opens a terminal of this kind on a system of Ann's.
async fn open(setup: &Setup, system: SystemId, kind: &str) -> Value {
    let path = format!("/api/systems/{}/terminals", system.0);
    let body = json!({ "kind": kind, "name": "work" });
    let reply = setup
        .ann()
        .await
        .send(Method::POST, &path, Some(body))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    reply.json()
}

fn id_of(opened: &Value) -> Uuid {
    opened["id"].as_str().unwrap().parse().unwrap()
}

/// The credential in the environment of a terminal, if it has one.
fn credential(fake: &Fake, terminal: Uuid) -> Option<String> {
    let tmux = fake.tmux();
    let env = &tmux.sessions[&terminal.to_string()].env;
    let mut all = env.iter().filter_map(|pair| pair.strip_prefix(VARIABLE));
    let credential = all.next().map(String::from);
    assert_eq!(all.next(), None, "more than one");
    credential
}

/// The value of an argument of `claude` in a terminal, which is JSON.
fn argument(fake: &Fake, terminal: Uuid, name: &str) -> Option<Value> {
    let tmux = fake.tmux();
    let inner = &tmux.sessions[&terminal.to_string()].inner;
    let mut at = inner.iter().enumerate().filter(|(_, word)| *word == name);
    let found = at.next().map(|(at, _)| inner[at + 1].clone());
    assert_eq!(at.next(), None, "{name} twice");
    found.map(|text| serde_json::from_str(&text).unwrap())
}

fn agent(setup: &Setup, fake: &Fake, system: SystemId, terminal: Uuid) -> Agent {
    let credential = credential(fake, terminal).expect("it has no credential");
    let terminal = TerminalId(terminal);
    Agent::started(&setup.router, setup.ann, system, terminal, &credential)
}

/// The terminals that have a credential, the oldest first.
async fn with_credentials(pool: &PgPool) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT terminal FROM terminal_credentials ORDER BY made_at")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn until_with_credentials(pool: &PgPool, expected: &[Uuid]) {
    let mut last = Vec::new();
    for _ in 0..1000 {
        last = with_credentials(pool).await;
        if last == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{last:?}, and not {expected:?}");
}

async fn set(setup: &Setup, what: &str) {
    let mut settings = json!(Values::default());
    settings["shared_memory"] = json!(what);
    let body = json!({ "settings": settings });
    let ann = setup.ann().await;
    let reply = ann.send(Method::PUT, "/api/me/settings", Some(body)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_claude_writes_in_one_system_it_reads_in_another() {
    let setup = Setup::new().await;
    let fake = Fake::default();
    let (second, _machine) = setup.system(setup.ann, "second", &fake).await;
    let one = open(&setup, setup.system, "claude").await;
    assert_eq!(one["memory_problem"], Value::Null);
    let two = open(&setup, second, "claude").await;

    let writes = agent(&setup, &setup.fake, setup.system, id_of(&one));
    let reads = agent(&setup, &fake, second, id_of(&two));
    let note = writes.write("Build", "It needs two steps").await;
    assert_eq!(reads.search("build").await, [note]);
    let read = reads.tool("read_note", json!({ "id": note })).await.done();
    assert_eq!(
        (&read["text"], &read["system"]),
        (&json!("It needs two steps"), &json!("box"))
    );

    let given = argument(&setup.fake, id_of(&one), "--mcp-config").unwrap();
    let server = json!({
        "type": "http",
        "url": "https://tcw.example.com/mcp",
        "headers": { "Authorization": "Bearer ${TRIPLE_C_MEMORY_TOKEN}" },
    });
    assert_eq!(
        given,
        json!({ "mcpServers": { "triple-c-memory": server } })
    );
    let settings = argument(&setup.fake, id_of(&one), "--settings").unwrap();
    assert_eq!(
        settings["permissions"],
        json!({ "allow": [
            "mcp__triple-c-memory__search_notes",
            "mcp__triple-c-memory__read_note",
        ] })
    );
    assert!(settings["hooks"].is_object());

    // The credential is in the environment of the terminal and nowhere else.
    let secret = &writes.credential["tcwm_".len()..];
    {
        let tmux = setup.fake.tmux();
        let commands = tmux.commands.iter().flat_map(|(_, command)| command);
        assert!(commands.into_iter().all(|word| !word.contains(secret)));
        let has_it = |env: &&Vec<String>| env.concat().contains(secret);
        assert_eq!(tmux.environments.iter().filter(has_it).count(), 1);
        assert!(!tmux.settings.iter().any(|text| text.contains(secret)));
    }
    assert!(!one.to_string().contains(secret));
    let activity: Vec<String> = sqlx::query_scalar("SELECT a::text FROM activity a")
        .fetch_all(&setup.pool)
        .await
        .unwrap();
    assert!(activity.len() >= 2 && !activity.concat().contains(secret));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_claude_is_given_it_and_not_while_it_is_off() {
    let setup = Setup::new().await;
    let shell = open(&setup, setup.system, "bash").await;
    assert_eq!(shell["memory_problem"], Value::Null);
    assert_eq!(credential(&setup.fake, id_of(&shell)), None);

    set(&setup, "off").await;
    let without = open(&setup, setup.system, "claude").await;
    // Somebody wanted that.
    assert_eq!(without["memory_problem"], Value::Null);
    let without = id_of(&without);
    assert_eq!(credential(&setup.fake, without), None);
    assert_eq!(argument(&setup.fake, without, "--mcp-config"), None);
    let settings = argument(&setup.fake, without, "--settings").unwrap();
    assert_eq!(settings["permissions"], Value::Null);
    assert!(with_credentials(&setup.pool).await.is_empty());

    set(&setup, "read").await;
    let reads = open(&setup, setup.system, "claude").await;
    let agent = agent(&setup, &setup.fake, setup.system, id_of(&reads));
    assert!(agent.search("").await.is_empty());
    let new = json!({ "title": "New", "text": "text" });
    let refused = agent.tool("write_note", new).await.refused();
    assert!(refused.contains("reading only"), "{refused}");
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_starts_without_it_where_it_would_not_start_with_it() {
    let setup = Setup::new().await;
    for (code, why) in [(0, "does not start with another"), (127, "does not say")] {
        setup.fake.tmux().managed_servers = Some(code);
        let opened = open(&setup, setup.system, "claude").await;
        let problem = opened["memory_problem"].as_str().unwrap();
        assert!(problem.contains(why), "{problem}");
        let terminal = id_of(&opened);
        assert_eq!(credential(&setup.fake, terminal), None);
        assert_eq!(argument(&setup.fake, terminal, "--mcp-config"), None);
        assert!(argument(&setup.fake, terminal, "--settings").is_some());
    }
    assert!(with_credentials(&setup.pool).await.is_empty());
    setup.finish().await;
}

#[tokio::test]
async fn a_machine_is_given_the_address_that_it_calls_itself() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let mut terminals = Vec::new();
    for (own, url) in [
        (None, "https://tcw.example.com/mcp"),
        (
            Some("wss://inside.example.com:8443/connect"),
            "https://inside.example.com:8443/mcp",
        ),
        (
            Some("wss://inside.example.com/tools/connect"),
            "https://inside.example.com/tools/mcp",
        ),
    ] {
        sqlx::query("UPDATE platforms SET connect_url = $1")
            .bind(own)
            .execute(site.pool())
            .await
            .unwrap();
        let opened = open(&site.setup, system, "claude").await;
        let given = argument(&site.setup.fake, id_of(&opened), "--mcp-config").unwrap();
        assert_eq!(given["mcpServers"]["triple-c-memory"]["url"], url);
        terminals.push(id_of(&opened));
    }
    // Claude Code does not know this one.
    sqlx::query("UPDATE platforms SET connect_ca = 'a private authority'")
        .execute(site.pool())
        .await
        .unwrap();
    let opened = open(&site.setup, system, "claude").await;
    let problem = opened["memory_problem"].as_str().unwrap();
    assert!(problem.contains("private authority"), "{problem}");
    assert_eq!(credential(&site.setup.fake, id_of(&opened)), None);

    // What is seen running keeps them. What is turned off has no terminals; this one
    // also had one that is young.
    sqlx::query("UPDATE machines SET power = NULL")
        .execute(site.pool())
        .await
        .unwrap();
    reconcile::once(site.state()).await;
    assert_eq!(site.row(system).await.power, Some(Power::Running));
    assert_eq!(with_credentials(site.pool()).await, terminals);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert!(with_credentials(site.pool()).await.is_empty());
    assert_eq!(does(&site, Does::Start, system).await, done());
    until_shown(&site, system, "running").await;
    site.finish().await;
}

/// Another case is that an admin changes the rules meanwhile: see `tests/settings.rs`.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_does_not_start_leaves_no_credential() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let body = json!({ "kind": "claude", "name": "work" });
    // It fails, and only the answer is lost.
    for (broken, lost) in [(Some("new-session"), None), (None, Some("new-session"))] {
        {
            let mut tmux = setup.fake.tmux();
            (tmux.broken, tmux.lost) = (broken, lost);
        }
        let reply = ann
            .send(Method::POST, &setup.path(), Some(body.clone()))
            .await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        let made = setup.fake.tmux().environments.concat().join(" ");
        assert!(made.contains(VARIABLE), "none was made");
        assert!(with_credentials(&setup.pool).await.is_empty());
    }
    {
        let mut tmux = setup.fake.tmux();
        (tmux.broken, tmux.lost) = (None, None);
    }

    // It is there, and the log of what people do cannot say so.
    sqlx::query(
        "ALTER TABLE activity ADD CONSTRAINT no_more CHECK (action <> 'create_terminal') NOT VALID",
    )
    .execute(&setup.pool)
    .await
    .unwrap();
    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(with_credentials(&setup.pool).await.is_empty());
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_ends_with_its_terminal() {
    let (setup, looks) = with_looks().await;
    let ann = setup.ann().await;
    let mut all = Vec::new();
    for _ in 0..4 {
        all.push(id_of(&open(&setup, setup.system, "claude").await));
    }
    let [ended, exits, gone, stays] = all[..] else {
        unreachable!()
    };
    let agents = all.clone();
    let agents = agents
        .iter()
        .map(|id| agent(&setup, &setup.fake, setup.system, *id));
    let agents: Vec<Agent> = agents.collect();

    let path = format!("{}/{ended}", setup.path());
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(with_credentials(&setup.pool).await, [exits, gone, stays]);
    let refused = agents[0].ask("ping", json!({})).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);

    // It ends while somebody watches, and before somebody comes to do so. Then the
    // next look finds out.
    old(&setup.pool, &[exits, gone, stays]).await;
    let mut browser = setup.attached(exits).await;
    kill(&setup.fake, exits);
    browser.closed().await;
    until_with_credentials(&setup.pool, &[gone, stays]).await;
    kill(&setup.fake, gone);
    let mut browser = setup.attached_as(&ann, gone).await;
    browser.closed().await;
    until_with_credentials(&setup.pool, &[stays]).await;
    let served = agents[3].ask("ping", json!({})).await;
    assert_eq!(served.status, StatusCode::OK);
    setup.state.stopping.cancel();
    soon(looks).await.unwrap();
    setup.finish().await;
}

/// tmux can also fail for want of memory or files, while the terminal goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_cannot_be_asked_for_a_moment_keeps_its_credential() {
    let (setup, looks) = with_looks().await;
    let ann = setup.ann().await;
    let terminal = id_of(&open(&setup, setup.system, "claude").await);
    let agent = agent(&setup, &setup.fake, setup.system, terminal);
    old(&setup.pool, &[terminal]).await;
    // Once as a page attaches, and once as what it was attached to ends.
    for detaches in [false, true] {
        let mut browser = match detaches {
            false => {
                setup.fake.tmux().broken = Some("display-message");
                let path = setup.attach_path(terminal);
                setup.open(&ann, &path).await.unwrap()
            }
            true => {
                let browser = setup.attached(terminal).await;
                common::machine::until(|| setup.fake.clients(terminal) == Some(1)).await;
                setup.fake.tmux().broken = Some("display-message");
                setup.fake.detach(terminal);
                browser
            }
        };
        browser.closed().await;
        setup.fake.tmux().broken = None;
        looked(&setup.fake).await;
        let served = agent.ask("ping", json!({})).await;
        assert_eq!(served.status, StatusCode::OK, "{detaches}");
    }
    setup.state.stopping.cancel();
    soon(looks).await.unwrap();
    setup.finish().await;
}

/// Whoever has got into a system could keep it from answering.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_ends_a_terminal_withdraws_its_credential_whatever_the_system_says() {
    let mut setup = Setup::new().await;
    let (ann, bob) = (setup.ann().await, {
        let bob = add_user(&setup.pool, "bob", false, &[]).await;
        setup.client(bob).await
    });
    let mut all = Vec::new();
    for _ in 0..3 {
        all.push(id_of(&open(&setup, setup.system, "claude").await));
    }
    let end = async |client: &Client, terminal: Uuid| {
        let path = format!("{}/{terminal}", setup.path());
        client.send(Method::DELETE, &path, None).await.status
    };
    assert_eq!(end(&bob, all[0]).await, StatusCode::NOT_FOUND);
    assert_eq!(with_credentials(&setup.pool).await, all);
    for (at, broken) in ["display-message", "kill-server"].into_iter().enumerate() {
        setup.fake.tmux().broken = Some(broken);
        assert!(!end(&ann, all[at]).await.is_success(), "{broken}");
        assert_eq!(with_credentials(&setup.pool).await, all[at + 1..]);
    }
    let hub = setup.state.hub.clone();
    hub.disconnect_system(setup.system);
    common::machine::until(|| hub.agent(setup.system).is_err()).await;
    let answer = end(&ann, all[2]).await;
    assert_eq!(answer, StatusCode::SERVICE_UNAVAILABLE);
    assert!(with_credentials(&setup.pool).await.is_empty());
    setup.machine = None;
    setup.finish().await;
}

/// As `tmux kill-server`, typed on the system.
fn kill(fake: &Fake, terminal: Uuid) {
    let command = ["tmux", "-L", &format!("triple-c-{terminal}"), "kill-server"];
    fake.runs(&command);
}

/// Nobody has a page open, and the service knows nothing of before it started.
#[tokio::test(flavor = "multi_thread")]
async fn each_look_at_a_system_withdraws_what_is_left_of_terminals_that_are_gone() {
    let setup = with_short_looks().await;
    let other = Fake::default();
    let (second, _machine) = setup.system(setup.ann, "second", &other).await;
    let mut all = Vec::new();
    for _ in 0..4 {
        all.push(id_of(&open(&setup, setup.system, "claude").await));
    }
    all.push(id_of(&open(&setup, second, "claude").await));
    let [there, hangs, gone, young, elsewhere] = all[..] else {
        unreachable!()
    };
    old(&setup.pool, &[there, hangs, gone, elsewhere]).await;
    // What the first look says: nothing, as if the system was too busy.
    setup.fake.tmux().look = Some((124, String::new()));
    let looks = look_on(&setup);
    looked(&setup.fake).await;
    assert_eq!(with_credentials(&setup.pool).await.len(), 5);

    kill(&setup.fake, gone);
    kill(&setup.fake, young);
    let now = chrono::Utc::now().timestamp_millis();
    let says = format!("N\t{now}\nQ\t{hangs}\nP\t{there}\t1\tthere\t1766500000\t\twork\n");
    setup.fake.tmux().look = Some((0, says));
    until_with_credentials(&setup.pool, &[there, hangs, elsewhere, young]).await;
    looked(&setup.fake).await;
    // It might only be about to start.
    let left = with_credentials(&setup.pool).await;
    assert_eq!(left, [there, hangs, elsewhere, young]);
    old(&setup.pool, &[young]).await;
    until_with_credentials(&setup.pool, &[there, hangs, elsewhere]).await;

    setup.state.stopping.cancel();
    soon(looks).await.unwrap();
    setup.finish().await;
}

async fn with_short_looks() -> Setup {
    let mut setup = Setup::empty(|state| {
        state.report_timing = ReportTiming {
            often: Duration::from_millis(50),
            seldom: Duration::from_millis(50),
            longest: Duration::from_millis(100),
            tick: Duration::from_millis(20),
            ..ReportTiming::default()
        }
    })
    .await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    setup
}

fn look_on(setup: &Setup) -> JoinHandle<()> {
    let looks = reports::run(setup.state.clone(), setup.state.stopping.clone());
    tokio::spawn(looks)
}

async fn with_looks() -> (Setup, JoinHandle<()>) {
    let setup = with_short_looks().await;
    let looks = look_on(&setup);
    (setup, looks)
}

/// Makes them old enough that they are no more about to start.
async fn old(pool: &PgPool, terminals: &[Uuid]) {
    let sql = "UPDATE terminal_credentials SET made_at = made_at - interval '2 minutes'
               WHERE terminal = ANY($1)";
    let done = sqlx::query(sql).bind(terminals).execute(pool).await;
    assert_eq!(done.unwrap().rows_affected() as usize, terminals.len());
}

/// After at least one whole look more.
async fn looked(fake: &Fake) {
    let before = fake.tmux().looks.0;
    common::machine::until(|| fake.tmux().looks.0 >= before + 2).await;
}
