//! Pictures that are put into a system for Claude.

use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::pictures::MOST;
use uuid::Uuid;

mod common;

use common::machine::until;
use common::terminals::Setup;
use common::{add_user, send, Client, Reply};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

struct World {
    setup: Setup,
    ann: Client,
    terminal: Uuid,
}

impl World {
    async fn new() -> World {
        let setup = Setup::new().await;
        let terminal = Uuid::new_v4();
        let is_idle = json!({ "status": "idle" });
        setup.fake.add_agent(terminal, "work", is_idle);
        let ann = setup.ann().await;
        World {
            setup,
            ann,
            terminal,
        }
    }

    async fn put_as(&self, who: &Client, terminal: Uuid, bytes: Vec<u8>) -> Reply {
        let path = format!("{}/{terminal}/pictures", self.setup.path());
        let request = who.request(Method::POST, &path).body(Body::from(bytes));
        send(&self.setup.router, request.unwrap()).await
    }

    async fn put(&self, bytes: impl Into<Vec<u8>>) -> Reply {
        self.put_as(&self.ann, self.terminal, bytes.into()).await
    }

    fn commands(&self) -> usize {
        self.setup.fake.tmux().commands.len()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_gets_a_name_of_ours() {
    let world = World::new().await;
    let jpeg = b"\xff\xd8\xff\xe0 more \0\n".to_vec();
    for (bytes, ending) in [([PNG, b"\0\xff\n"].concat(), ".png"), (jpeg, ".jpg")] {
        let reply = world.put(bytes.clone()).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let name = reply.json()["picture"].as_str().unwrap().to_owned();
        let id = name.strip_suffix(ending).unwrap();
        assert_eq!(Uuid::parse_str(id).unwrap().to_string(), id);
        let (asked, put) = world.setup.fake.tmux().files.pop().unwrap();
        let folder = format!("/tmp/triple-c-pictures/{}", world.terminal);
        assert_eq!((&asked["dir"], &asked["name"]), (&folder, &name));
        let owner = (asked["uid"].as_str(), asked["gid"].as_str());
        assert_eq!(owner, ("1000", "1001"));
        assert_eq!(asked["mode"], "600");
        assert_eq!(put, bytes);
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_pictures_of_a_size_are_taken() {
    let world = World::new().await;
    for other in [
        &b"GIF89a"[..],
        b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        b"<!DOCTYPE html>",
        &PNG[..7],
        b"",
    ] {
        let reply = world.put(other).await;
        assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let mut large = PNG.to_vec();
    large.resize(MOST + 1, 0);
    let reply = world.put(large.clone()).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(world.commands(), 0, "the system was asked");
    large.truncate(MOST);
    assert_eq!(world.put(large).await.status, StatusCode::CREATED);
    assert_eq!(world.setup.fake.tmux().files[0].1.len(), MOST);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_adds_one_and_only_for_claude() {
    let world = World::new().await;
    let shell = Uuid::new_v4();
    world.setup.fake.add(shell);
    for terminal in [shell, Uuid::new_v4()] {
        let reply = world.put_as(&world.ann, terminal, PNG.into()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    let admin = add_user(&world.setup.pool, "root", true, &[]).await;
    let admin = world.setup.client(admin).await;
    let before = world.commands();
    let reply = world.put_as(&admin, world.terminal, PNG.into()).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(world.commands(), before);
    assert!(world.setup.fake.tmux().files.is_empty());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_does_not_work_is_said() {
    let world = World::new().await;
    world.setup.fake.tmux().no_room = Some(3);
    let reply = world.put(PNG).await;
    assert_eq!(reply.status, StatusCode::INSUFFICIENT_STORAGE);
    world.setup.fake.tmux().no_room = Some(1);
    let reply = world.put(PNG).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(world.setup.fake.tmux().files.is_empty());
    world.setup.fake.tmux().no_room = None;
    world.setup.fake.tmux().takes_no_files = true;
    let reply = world.put(PNG).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.text().contains("too old"), "{}", reply.text());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_terminal_forgets_its_pictures() {
    let world = World::new().await;
    let shell = Uuid::new_v4();
    world.setup.fake.add(shell);
    // Ending works, whatever comes of the pictures.
    for (terminal, broken) in [(world.terminal, None), (shell, Some("rm"))] {
        world.setup.fake.tmux().broken = broken;
        let path = format!("{}/{terminal}", world.setup.path());
        let reply = world.ann.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let folder = format!("/tmp/triple-c-pictures/{terminal}");
        let expected = ["rm", "-rf", "--", &folder].map(String::from);
        until(|| {
            let tmux = world.setup.fake.tmux();
            tmux.commands
                .iter()
                .any(|(_, command)| *command == expected)
        })
        .await;
    }
    world.setup.finish().await;
}
