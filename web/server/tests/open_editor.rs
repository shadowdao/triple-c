//! Opening and ending the editor of a system, and how it is said to be.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::editor::on_system::{command, Do, How};
use triple_c_web::editor::pinned::RELEASES;
use triple_c_web::hub::Registration;
use triple_c_web::settings::Values;
use triple_c_web::updates::door::{Leaf, Shut};
use url::Url;

mod common;

use common::machine::soon;
use common::ports::World;
use common::terminals::Fake;
use common::{add_user, Client, Reply};

const OPEN: Method = Method::POST;
const STOP: Method = Method::DELETE;

struct Editor {
    world: World,
    fake: Fake,
    _machine: Registration,
}

impl Editor {
    async fn new() -> Editor {
        let world = World::new().await;
        let fake = Fake::default();
        let _machine = world.connects(&fake);
        Editor {
            world,
            fake,
            _machine,
        }
    }

    fn path(&self) -> String {
        format!("/api/systems/{}/editor", self.world.system.0)
    }

    async fn does(&self, method: Method, body: Option<Value>) -> Reply {
        self.world.client.send(method, &self.path(), body).await
    }

    async fn shows(&self) -> Value {
        let reply = self.does(Method::GET, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    fn prints(&self, text: &str) {
        self.fake.tmux().editor.0 = text.into();
    }

    /// What the script was asked to do.
    fn asked(&self) -> Vec<String> {
        self.fake.tmux().editor.2.clone()
    }

    async fn activity(&self) -> Vec<(String, String)> {
        let rows = triple_c_web::activity::list(&self.world.pool, None, 200).await;
        let rows = rows.unwrap().into_iter().rev();
        rows.filter(|row| row.action.ends_with("_editor"))
            .map(|row| (row.action, row.result))
            .collect()
    }
}

#[tokio::test]
async fn the_editor_is_opened_at_an_address_that_it_keeps() {
    let editor = Editor::new().await;
    editor.prints("state none\nmemory 700\n");
    let before = editor.shows().await;
    assert_eq!(before["set_up"], true);
    assert_eq!(before["allowed"], true);
    assert_eq!(before["address"], Value::Null);
    assert_eq!(before["editor"]["state"], "none");
    assert_eq!(before["editor"]["memory"], 700);

    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let address = reply.json()["address"].clone();
    let name = editor.world.open_editor().await;
    assert_eq!(address, format!("https://{name}.example.com"));

    editor.prints("state installing\nbytes 5\nmemory 700\n");
    let look = editor.shows().await;
    assert_eq!(look["address"], address);
    assert_eq!(look["editor"]["state"], "installing");
    assert_eq!(look["editor"]["bytes"], 5);
    assert_eq!(look["editor"]["size"], RELEASES[0].amd64.size);
    editor.prints("state failed space\n");
    let look = editor.shows().await;
    let problem = look["editor"]["problem"].as_str().unwrap();
    assert!(problem.contains("1.5 GB"), "{problem}");

    let again = editor.does(OPEN, Some(json!({ "extension": true }))).await;
    assert_eq!(again.json()["address"], address);
    assert_eq!(editor.does(STOP, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        editor.asked(),
        [
            "look",
            "open",
            "look",
            "look",
            "open Anthropic.claude-code",
            "stop"
        ]
    );
    let done = |action: &str| (action.to_owned(), "ok".to_owned());
    assert_eq!(
        editor.activity().await,
        [
            done("open_editor"),
            done("open_editor"),
            done("stop_editor")
        ]
    );
    editor.world.finish().await;
}

/// Asking how it is must not keep a system from being stopped, nor say what is typed there.
#[tokio::test]
async fn it_is_given_what_a_shell_is_and_only_when_it_is_opened() {
    let editor = Editor::new().await;
    let value = json!({ "env": { "variable": "GREETING", "value": "hello-from-a-test" } });
    let secret = json!({ "scope": "user", "name": "greeting", "value": value });
    let reply = editor
        .world
        .client
        .send(OPEN, "/api/secrets", Some(secret))
        .await;
    assert!(reply.status.is_success(), "{}", reply.text());
    let path = format!("/api/systems/{}/secrets", editor.world.system.0);
    let version = common::version(&editor.world.client, &path).await;
    let chosen = json!({ "secret_ids": [reply.json()["id"]], "version": version });
    let reply = editor
        .world
        .client
        .send(Method::PUT, &path, Some(chosen))
        .await;
    assert!(reply.status.is_success(), "{}", reply.text());
    editor.shows().await;
    assert_eq!(editor.fake.tmux().looks.1, 1);
    editor.does(OPEN, Some(json!({}))).await;
    editor.does(STOP, None).await;
    {
        let tmux = editor.fake.tmux();
        let words = tmux.commands.iter().map(|(_, command)| command);
        let of = |word: &str| {
            let is_it = |command: &&Vec<String>| {
                command.get(3).is_some_and(|name| name == "triple-c-editor") && command[4] == word
            };
            let at = words.clone().position(|command| is_it(&command)).unwrap();
            (tmux.commands[at].1.clone(), tmux.environments[at].clone())
        };
        let is_there = |env: &[String]| env.iter().any(|pair| pair == "GREETING=hello-from-a-test");
        let (opens, env) = of("open");
        assert!(is_there(&env), "{env:?}");
        assert!(!opens.iter().any(|word| word.contains("hello-from-a-test")));
        assert!(!is_there(&of("look").1) && !is_there(&of("stop").1));
        // git has its logins, ssh its keys, and the settings of Claude Code are there.
        let before = [
            "triple-c-git",
            "triple-c-keys",
            "triple-c-settings",
            "triple-c-pages",
        ];
        for name in before {
            let mut commands = words.clone().flatten();
            assert!(commands.any(|word| word == name), "{name}");
        }
        let from = Url::parse("https://github.com/coder/code-server/releases/download").unwrap();
        let expected = command(Do::Open(How::default()), &RELEASES[0], &from, 27901);
        assert_eq!(opens, expected);
    }
    // It opens without them too, and says so.
    editor.fake.tmux().ssh_keys_exit = Some(6);
    let opened = editor.does(OPEN, Some(json!({}))).await.json();
    let problem = opened["ssh_key_problem"].as_str().unwrap();
    assert!(problem.contains("another account"), "{problem}");
    editor.world.finish().await;
}

#[tokio::test]
async fn whoever_may_not_have_it_is_told_why_and_can_still_end_it() {
    let editor = Editor::new().await;
    editor.world.editor_is(None, false).await;
    let look = editor.shows().await;
    assert_eq!(look["allowed"], false);
    assert_eq!(look["reason"], "the editor is turned off by an admin");
    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    assert!(reply.text().contains("turned off by an admin"));
    assert_eq!(editor.asked(), [""; 0]);
    assert_eq!(editor.does(STOP, None).await.status, StatusCode::NO_CONTENT);
    editor.world.editor_is(None, true).await;

    let mut off = json!({ "settings": Values::default() });
    off["settings"]["web_ports"] = "off".into();
    let path = "/api/me/settings";
    let reply = editor.world.client.send(Method::PUT, path, Some(off)).await;
    assert!(reply.status.is_success(), "{}", reply.text());
    let look = editor.shows().await;
    assert_eq!(look["allowed"], false);
    assert!(look["reason"].as_str().unwrap().contains("port"), "{look}");
    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert!(reply.status.is_client_error());
    assert_eq!(editor.asked(), ["stop"]);
    editor.world.finish().await;
}

/// Opened before that: it goes on for up to an hour, and only its owner can end it.
#[tokio::test]
async fn one_that_still_runs_is_said_to_whoever_may_not_have_it_any_more() {
    let editor = Editor::new().await;
    editor.world.open_editor().await;
    editor.prints("state running\nversion 4.151.0\n");
    editor.world.editor_is(None, false).await;
    let look = editor.shows().await;
    assert_eq!(look["allowed"], false);
    assert_eq!(look["editor"], json!({ "state": "running" }));
    assert_eq!(look["address"], Value::Null);
    // The reason is said also if the system says nothing.
    editor.fake.tmux().editor.1 = 3;
    let look = editor.shows().await;
    assert_eq!(look["reason"], "the editor is turned off by an admin");
    assert_eq!(look["editor"], Value::Null);
    editor.world.finish().await;
}

/// An editor can have a Claude in its terminals.
#[tokio::test]
async fn one_that_does_not_answer_is_ended_only_with_a_word_for_that() {
    let editor = Editor::new().await;
    editor.prints("state silent\ninstalled\nbefore 4.150.0\n");
    let look = editor.shows().await;
    assert_eq!(look["editor"]["state"], "silent");
    assert_eq!(look["editor"]["before"], "4.150.0");
    for body in [
        json!({}),
        json!({ "end_first": true }),
        json!({ "install_again": true, "extension": true }),
    ] {
        let reply = editor.does(OPEN, Some(body)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    }
    assert_eq!(
        editor.asked(),
        [
            "look",
            "open",
            "open end-first",
            "open Anthropic.claude-code install-again"
        ]
    );
    editor.world.finish().await;
}

#[tokio::test]
async fn whoever_else_holds_its_folder_is_said() {
    let editor = Editor::new().await;
    editor.fake.tmux().editor.1 = 4;
    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("still runs"), "{}", reply.text());
    let failed = ("open_editor".to_owned(), "failed".to_owned());
    assert_eq!(editor.activity().await, [failed]);
    editor.world.finish().await;
}

/// The log must know of every one that somebody has started. But one that was there before is in
/// it, and somebody may work in it.
#[tokio::test]
async fn only_what_was_just_begun_ends_if_the_log_cannot_be_written() {
    let editor = Editor::new().await;
    sqlx::query("ALTER TABLE activity ADD CHECK (action <> 'open_editor') NOT VALID")
        .execute(&editor.world.pool)
        .await
        .unwrap();
    for (printed, asked) in [
        ("", vec!["open"]),
        ("begun\n", vec!["open", "open", "stop"]),
    ] {
        editor.prints(printed);
        let reply = editor.does(OPEN, Some(json!({}))).await;
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(editor.asked(), asked);
    }
    editor.world.finish().await;
}

#[tokio::test]
async fn an_editor_of_somebody_else_is_not_there() {
    let editor = Editor::new().await;
    let world = &editor.world;
    let bob = add_user(&world.pool, "bob", true, &[]).await;
    let bob = Client::signed_in(&world.router, &world.pool, bob).await;
    for method in [Method::GET, OPEN, STOP] {
        let body = (method == OPEN).then(|| json!({}));
        let reply = bob.send(method, &editor.path(), body).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(editor.asked(), [""; 0]);
    editor.world.finish().await;
}

#[tokio::test]
async fn without_web_ports_the_editor_is_not_set_up() {
    let setup = common::terminals::Setup::new().await;
    let path = format!("/api/systems/{}/editor", setup.system.0);
    let ann = setup.ann().await;
    let look = ann.get(&path).await.json();
    assert_eq!(
        (&look["set_up"], &look["allowed"]),
        (&json!(false), &json!(false))
    );
    let reply = ann.send(OPEN, &path, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(setup.fake.tmux().editor.2, [""; 0]);
    setup.finish().await;
}

#[tokio::test]
async fn one_that_did_not_start_is_said_and_recorded() {
    let editor = Editor::new().await;
    editor.fake.tmux().editor.1 = 3;
    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert!(reply.status.is_server_error(), "{}", reply.text());
    assert!(editor
        .does(Method::GET, None)
        .await
        .status
        .is_server_error());
    assert!(editor.does(STOP, None).await.status.is_server_error());
    let failed = |action: &str| (action.to_owned(), "failed".to_owned());
    assert_eq!(
        editor.activity().await,
        [failed("open_editor"), failed("stop_editor")]
    );
    editor.world.finish().await;
}

/// What is installed on a disk that may still be destroyed would be lost.
#[tokio::test]
async fn a_system_that_is_still_being_made_has_no_editor() {
    let editor = Editor::new().await;
    sqlx::query(
        "WITH platform AS (
             INSERT INTO platforms
                 (id, name, url, sealed, node, pool, storage, bridge, template_vmid, vmid_first,
                  vmid_last, network, image, max_running_cores, max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'p', 'https://127.0.0.1:1/', 'x', 'n', 'p', 's', 'b', 1, 2,
                     3, '{}', 'i', 1, 1, true)
             RETURNING id)
         INSERT INTO machines
             (system_id, platform_id, cores, memory_mib, data_gib, image, data_ready, wanted)
         SELECT $1, id, 1, 1, 1, 'i', false, 'running' FROM platform",
    )
    .bind(editor.world.system)
    .execute(&editor.world.pool)
    .await
    .unwrap();
    let opens = || editor.does(OPEN, Some(json!({})));
    assert_eq!(opens().await.status, StatusCode::CONFLICT);
    assert_eq!(editor.asked(), [""; 0]);

    sqlx::query("UPDATE machines SET data_ready = true")
        .execute(&editor.world.pool)
        .await
        .unwrap();
    assert_eq!(opens().await.status, StatusCode::ACCEPTED);
    editor.world.finish().await;
}

/// It is not that the system does not answer, and nothing is done there or kept of it.
#[tokio::test]
async fn while_the_system_is_closed_nobody_opens_its_editor() {
    let editor = Editor::new().await;
    editor.prints("state running\nversion 4.151.0\n");
    let hub = &editor.world.state.hub;
    for why in [Shut::Start, Shut::Update, Shut::Emergency] {
        for leaf in [Leaf::Barred(why), Leaf::Closed(why)] {
            hub.move_door(editor.world.system, leaf);
            for method in [Method::GET, OPEN, STOP] {
                let body = (method == OPEN).then(|| json!({}));
                let reply = editor.does(method, body).await;
                assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(reply.json()["code"], "shut");
                assert_eq!(reply.json()["error"], why.sentence());
            }
        }
    }
    // Who may not have it is told that, and no more.
    editor.world.editor_is(None, false).await;
    assert_eq!(
        editor.shows().await["reason"],
        "the editor is turned off by an admin"
    );
    editor.world.editor_is(None, true).await;
    assert_eq!(editor.asked(), [""; 0]);
    assert_eq!(editor.activity().await, []);
    let ports = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ports");
    assert_eq!(ports.fetch_one(&editor.world.pool).await.unwrap(), 0);

    hub.move_door(editor.world.system, Leaf::Open);
    let reply = editor.does(OPEN, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    editor.world.finish().await;
}

#[tokio::test]
async fn one_that_is_just_being_opened_is_cut_off_with_the_reason() {
    let editor = Editor::new().await;
    let (reached, go_on) = editor.fake.hold();
    let closes = async {
        reached.await.unwrap();
        let hub = &editor.world.state.hub;
        hub.move_door(editor.world.system, Leaf::Closed(Shut::Emergency));
    };
    let opens = editor.does(OPEN, Some(json!({})));
    let (reply, ()) = soon(async { tokio::join!(opens, closes) }).await;
    drop(go_on);
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.json()["error"], Shut::Emergency.sentence());
    assert_eq!(editor.asked(), [""; 0]);
    editor.world.finish().await;
}

/// Two that write the keys at once would each remove what the other is about to rename.
#[tokio::test]
async fn it_waits_for_a_terminal_that_is_being_created() {
    let editor = Editor::new().await;
    let (is_asked, go_on) = editor.fake.hold();
    let path = format!("/api/systems/{}/terminals", editor.world.system.0);
    let body = json!({ "kind": "bash", "name": "work" });
    let client = &editor.world.client;
    let creates = client.send(Method::POST, &path, Some(body));
    let opens = async {
        is_asked.await.unwrap();
        let opens = editor.does(OPEN, Some(json!({})));
        let mut opens = std::pin::pin!(opens);
        // Time to do what it must not.
        let early = tokio::time::timeout(Duration::from_millis(300), &mut opens).await;
        assert!(early.is_err());
        let asks = |name: &str| {
            let tmux = editor.fake.tmux();
            let mut words = tmux.commands.iter().flat_map(|(_, command)| command);
            words.any(|word| word == name)
        };
        assert!(!asks("triple-c-git") && !asks("triple-c-keys"));
        go_on.send(()).unwrap();
        opens.await
    };
    let (created, opened) = tokio::join!(creates, opens);
    assert_eq!(created.status, StatusCode::CREATED);
    assert!(opened.status.is_success(), "{}", opened.text());
    editor.world.finish().await;
}
