//! Going on with an earlier conversation in a new terminal, through the service. What
//! the system itself does for it is tested in `src/conversations/tests.rs`.

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use triple_c_web::updates::door::{Leaf, Shut};
use uuid::Uuid;

mod common;

use common::add_user;
use common::terminals::Setup;
use common::{Client, Reply};

fn path(setup: &Setup) -> String {
    format!("/api/systems/{}/conversations", setup.system.0)
}

fn conversation(id: Uuid, folder: &str) -> Value {
    json!({ "id": id, "title": "Fix the login", "folder": folder, "folder_is": "there",
            "ago": 3600 })
}

async fn continues(setup: &Setup, client: &Client, conversation: Value) -> Reply {
    let body = json!({ "kind": "claude", "name": "work", "conversation": conversation });
    client.send(Method::POST, &setup.path(), Some(body)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_is_listed_and_goes_on_in_its_folder() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let nothing = json!({ "conversations": [], "are_all": true });
    assert_eq!(ann.get(&path(&setup)).await.json(), nothing);
    let (id, other, terminal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut open = conversation(other, "/etc");
    open["open"] = json!({ "terminal": terminal });
    open["title"] = Value::Null;
    let folder = "/workspace/a $(id)' ;";
    setup.fake.tmux().conversations = vec![conversation(id, folder), open];

    let mut listed = ann.get(&path(&setup)).await.json();

    for one in listed["conversations"].as_array_mut().unwrap() {
        let at = one.as_object_mut().unwrap().remove("at").unwrap();
        let at: DateTime<Utc> = serde_json::from_value(at).unwrap();
        let ago = (Utc::now() - at).num_seconds();
        assert!((3600..3660).contains(&ago), "{ago}");
    }
    let expected = json!([
        { "id": id, "title": "Fix the login", "folder": folder, "folder_is": "there",
          "open": null },
        // It is there, and nobody goes there from here.
        { "id": other, "title": null, "folder": "/etc", "folder_is": "unusable",
          "open": { "terminal": terminal } },
    ]);
    assert_eq!(listed["conversations"], expected);

    let reply = continues(&setup, &ann, json!(id)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let made = reply.json()["id"].as_str().unwrap().to_owned();
    // As a new one, but for what is different.
    let body = json!({ "kind": "claude", "name": "new" });
    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
    let new = reply.json()["id"].as_str().unwrap().to_owned();
    {
        let tmux = setup.fake.tmux();
        let (made, new) = (&tmux.sessions[&made], &tmux.sessions[&new]);
        assert_eq!((&*made.kind, &*made.name), ("claude", "work"));
        let id = id.to_string();
        let with_end = format!("{folder}/");
        assert_eq!(made.inner[..2], new.inner[..2]);
        assert_eq!(made.inner[3..7], ["claude", &with_end, "--resume", &id]);
        assert_eq!(made.inner[7], new.inner[4]);
        let update = new.inner[2].strip_suffix("exec claude \"$@\"\n").unwrap();
        assert!(
            made.inner[2].starts_with(update) && made.inner[2].ends_with("exec claude \"$@\"\n")
        );
        assert_eq!(made.inner[2].matches("claude update").count(), 1);
        assert!(!made.inner[2].contains("$(id)") && !made.inner[2].contains(&id));
        assert!(!made
            .inner
            .iter()
            .any(|word| word.contains("allow-account-switch")));
        // The environment too.
        assert_eq!(made.given(), new.given());
    }
    // The log says no more of it than of any other.
    let detail = json!({ "terminal": made, "kind": "claude" });
    let (action, result, said) = setup.activity().await.swap_remove(0);
    assert_eq!(
        (&*action, &*result, said),
        ("create_terminal", "ok", detail)
    );
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_whose_folder_is_gone_goes_on_in_the_workspace() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let (gone, outside) = (Uuid::new_v4(), Uuid::new_v4());
    let mut first = conversation(gone, "/workspace/gone");
    first["folder_is"] = "gone".into();
    setup.fake.tmux().conversations = vec![first, conversation(outside, "/workspace/../etc")];

    for id in [gone, outside] {
        let reply = continues(&setup, &ann, json!(id)).await;
        assert_eq!(reply.status, StatusCode::CREATED);
        let made = reply.json()["id"].as_str().unwrap().to_owned();
        assert_eq!(setup.fake.tmux().sessions[&made].inner[4], "/workspace/");
    }
    setup.finish().await;
}

/// What is taken out of what the page shows is part of the name on the system.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_an_emoji_is_the_one_on_the_system() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let (id, folder) = (Uuid::new_v4(), "/workspace/\u{2764}\u{fe0f} app");
    setup.fake.tmux().conversations = vec![conversation(id, folder)];
    let path = format!("/api/systems/{}/conversations", setup.system.0);
    let listed = ann.get(&path).await.json();
    let one = &listed["conversations"][0];
    assert_eq!(one["folder"], "/workspace/\u{2764} app");
    assert_eq!(one["folder_is"], "there");
    // And nobody is told of the other one.
    assert_eq!(one.as_object().unwrap().len(), 6, "{one}");
    let reply = continues(&setup, &ann, json!(id)).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let made = reply.json()["id"].as_str().unwrap().to_owned();
    let used = setup.fake.tmux().sessions[&made].inner[4].clone();
    assert_eq!(used, format!("{folder}/"));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_is_open_or_gone_is_not_opened() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let ids = [(); 3].map(|()| Uuid::new_v4());
    let open_in = |id: Uuid, terminal: Value| {
        let mut one = conversation(id, "/workspace");
        one["open"] = json!({ "terminal": terminal });
        one
    };
    let ours = open_in(ids[0], json!(Uuid::new_v4()));
    setup.fake.tmux().conversations = vec![ours, open_in(ids[1], Value::Null)];

    let open = "this conversation is open already on this system";
    let gone = "this conversation is not there any more";
    for (id, error) in ids.into_iter().zip([open, open, gone]) {
        let reply = continues(&setup, &ann, json!(id)).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert_eq!(reply.json(), json!({ "error": error }));
    }
    // Another than was asked for.
    let odd = json!({ "conversations": [conversation(ids[0], "/workspace")], "are_all": true });
    setup.fake.tmux().no_conversations = Some((0, odd.to_string()));
    let reply = continues(&setup, &ann, json!(ids[2])).await;
    assert_eq!(reply.json(), json!({ "error": gone }));
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_id_is_taken_and_only_for_claude() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let id = Uuid::new_v4();
    setup.fake.tmux().conversations = vec![conversation(id, "/workspace")];
    let commands = setup.fake.tmux().commands.len();

    for odd in [
        "",
        "x",
        "--help",
        "$(id)",
        &format!("{id};"),
        &format!("{id} --x"),
    ] {
        let reply = continues(&setup, &ann, json!(odd)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{odd}");
    }
    for body in [
        json!({ "kind": "bash", "name": "x", "conversation": id }),
        // The folder is for the system to say.
        json!({ "kind": "claude", "name": "x", "conversation": id, "folder": "/etc" }),
    ] {
        let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(setup.fake.tmux().commands.len(), commands);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_sees_them_or_goes_on_with_one() {
    let setup = Setup::new().await;
    let id = Uuid::new_v4();
    setup.fake.tmux().conversations = vec![conversation(id, "/workspace")];
    let commands = setup.fake.tmux().commands.len();
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let root = add_user(&setup.pool, "root", true, &["admins"]).await;

    for user in [bob, root] {
        let client = setup.client(user).await;
        let listed = client.get(&path(&setup)).await;
        for reply in [listed, continues(&setup, &client, json!(id)).await] {
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
            assert_eq!(reply.json(), json!({ "error": "not found" }));
        }
    }
    let nobody = Client::anonymous(&setup.router);
    let refused = nobody.get(&path(&setup)).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    // The machine never heard of any of this.
    assert_eq!(setup.fake.tmux().commands.len(), commands);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_is_away_or_shut_says_so_as_elsewhere() {
    let mut setup = Setup::new().await;
    let ann = setup.ann().await;
    let id = Uuid::new_v4();
    setup.fake.tmux().conversations = vec![conversation(id, "/workspace")];

    // Whatever goes wrong there, nothing starts.
    for (code, said) in [(1, ""), (127, ""), (0, "[]"), (0, "")] {
        setup.fake.tmux().no_conversations = Some((code, said.into()));
        for reply in [
            ann.get(&path(&setup)).await,
            continues(&setup, &ann, json!(id)).await,
        ] {
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            let error = json!({ "error": "the system did not answer as expected" });
            assert_eq!(reply.json(), error);
        }
    }
    setup.fake.tmux().no_conversations = Some((124, String::new()));
    let late = ann.get(&path(&setup)).await.json();
    assert_eq!(
        late,
        json!({ "error": "the system did not answer in time" })
    );
    setup.fake.tmux().no_conversations = None;

    let hub = &setup.state.hub;
    hub.move_door(setup.system, Leaf::Closed(Shut::Update));
    let is_like_the_terminals = async |setup: &Setup| {
        let expected = ann.get(&setup.path()).await;
        for reply in [
            ann.get(&path(setup)).await,
            continues(setup, &ann, json!(id)).await,
        ] {
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(reply.json(), expected.json());
        }
        expected.json()
    };
    assert_eq!(is_like_the_terminals(&setup).await["code"], "shut");
    hub.move_door(setup.system, Leaf::Open);
    assert_eq!(ann.get(&path(&setup)).await.status, StatusCode::OK);
    setup.machine = None;
    let away = json!({ "error": "the system is not connected" });
    common::machine::until(|| setup.state.hub.agent(setup.system).is_err()).await;
    assert_eq!(is_like_the_terminals(&setup).await, away);
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}
