//! The files of a system through the service, with the real program on real folders. What the
//! program itself does with links, rights and odd names is tested in `web/files/tests`.

use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, StatusCode};
use futures_util::future::join_all;
use serde_json::{json, Value};
use triple_c_web::agent::ExecSpec;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{Leaf, Shut};
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::files::Tree;
use common::machine::{until, Machine};
use common::terminals::Setup;
use common::{add_user, Client, Reply, ALL_AREAS};

/// Ann's connected system, with files.
struct World {
    setup: Setup,
    tree: Tree,
    ann: Client,
    system: SystemId,
    machine: Option<Machine>,
}

impl World {
    async fn new() -> World {
        let setup = Setup::empty(|_| {}).await;
        let tree = Tree::new();
        let (system, machine) = connect(&setup, setup.ann, "box", &tree).await;
        World {
            ann: setup.ann().await,
            machine: Some(machine),
            system,
            tree,
            setup,
        }
    }

    async fn ask(&self, client: &Client, what: &str, body: Value) -> Reply {
        let path = format!("/api/systems/{}/files/{what}", self.system.0);
        client.send(Method::POST, &path, Some(body)).await
    }

    async fn list(&self, below: &str) -> Reply {
        self.ask(&self.ann, "list", json!({ "path": self.at(below) }))
            .await
    }

    async fn rename(&self, folder: &str, name: &str, new: &str) -> Reply {
        let body = json!({ "folder": self.at(folder), "name": name, "new": new });
        self.ask(&self.ann, "rename", body).await
    }

    async fn make(&self, folder: &str, name: &str) -> Reply {
        let body = json!({ "folder": self.at(folder), "name": name });
        self.ask(&self.ann, "folders", body).await
    }

    fn at(&self, below: &str) -> String {
        self.tree.path(below).to_str().unwrap().into()
    }

    fn says(&self, said: &str, code: i64) {
        self.tree.knobs().says = Some((said.into(), code));
    }

    fn asked(&self) -> usize {
        self.tree.knobs().asked.len()
    }

    async fn unset(&self) {
        let query = sqlx::query("DELETE FROM settings");
        query.execute(&self.setup.pool).await.unwrap();
    }

    /// Sets `files` at one of the levels, directly.
    async fn set(&self, scope: &str, value: &str, enforced: bool) {
        let (user, system) = match scope {
            "user" => (Some(self.setup.ann), None),
            "system" => (None, Some(self.system.0)),
            _ => (None, None),
        };
        let enforced = if enforced {
            json!(["files"])
        } else {
            json!([])
        };
        sqlx::query(
            "INSERT INTO settings (scope, user_id, system_id, chosen, enforced, version)
             VALUES ($1, $2, $3, $4, $5, 1)",
        )
        .bind(scope)
        .bind(user)
        .bind(system)
        .bind(json!({ "files": value }))
        .bind(enforced)
        .execute(&self.setup.pool)
        .await
        .unwrap();
    }

    async fn activity(&self) -> Vec<(Option<Uuid>, String, Value)> {
        let rows = triple_c_web::activity::list(&self.setup.pool, None, 200).await;
        // But for how the system came to be there.
        let rows = rows.unwrap().into_iter();
        let rows = rows.filter(|row| row.action != "enrol");
        rows.map(|row| (row.target_id, row.action, row.detail))
            .collect()
    }

    async fn finish(self) {
        self.setup.finish().await;
    }
}

async fn connect(setup: &Setup, owner: Uuid, name: &str, tree: &Tree) -> (SystemId, Machine) {
    let system = add_system(&setup.pool, owner, name).await;
    let (credential, ..) = enrol(&setup.pool, system).await;
    let to = with_credential(&credential);
    (
        system,
        Machine::connect(setup.address, &to, tree.agent()).await,
    )
}

fn done(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

fn refused(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.text());
    assert_eq!(reply.json()["code"], code, "{}", reply.text());
}

fn names(listed: &Value) -> Vec<&str> {
    let entries = listed["entries"].as_array().unwrap().iter();
    entries
        .map(|entry| entry["name"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_walks_through_their_folders() {
    let world = World::new().await;
    fs::create_dir(world.tree.path("workspace/a%\nb")).unwrap();
    fs::write(world.tree.path("workspace/a%\nb/report.pdf"), "four").unwrap();
    symlink("/dev/null", world.tree.path("workspace/link")).unwrap();

    let reply = world.list("workspace").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let listed = reply.json();
    let at = world.at("workspace");
    assert_eq!(
        (&listed["path"], &listed["shown"]),
        (&json!(at), &json!(at))
    );
    assert_eq!(names(&listed), ["a%25%0Ab", "link"]);
    let folder = &listed["entries"][0];
    assert_eq!(
        (&folder["kind"], &folder["shown"]),
        (&json!("folder"), &json!("a%\u{fffd}b"))
    );
    let link = &listed["entries"][1];
    assert_eq!(
        (&link["to"], &link["leads_to"]),
        (&json!("/dev/null"), &json!("other"))
    );
    for (what, is) in [
        ("next", Value::Null),
        ("are_all", true.into()),
        ("can_change", true.into()),
    ] {
        assert_eq!(listed[what], is, "{what}");
    }

    // What was written in the answer leads on.
    let path = format!("{at}/{}", folder["name"].as_str().unwrap());
    let inner = world
        .ask(&world.ann, "list", json!({ "path": path }))
        .await
        .json();
    assert_eq!(
        (&inner["path"], names(&inner)),
        (&json!(path), vec!["report.pdf"])
    );
    assert_eq!(inner["entries"][0]["size"], 4);
    let changed = inner["entries"][0]["changed"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(changed).is_ok());

    let outside = world.list("outside").await.json();
    assert_eq!(outside["can_change"], false);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_folder_comes_in_parts() {
    let world = World::new().await;
    for number in 0..620 {
        fs::write(world.tree.path(&format!("workspace/{number:03}")), "").unwrap();
    }
    let path = world.at("workspace");
    let part = async |from: u64| {
        let body = json!({ "path": path, "from": from });
        world.ask(&world.ann, "list", body).await.json()
    };
    let (first, second) = (part(0).await, part(500).await);
    assert_eq!((names(&first).len(), &first["next"]), (500, &json!(500)));
    assert_eq!((names(&second)[0], names(&second).len()), ("500", 120));
    assert_eq!(
        (&second["next"], &second["version"]),
        (&Value::Null, &first["version"])
    );
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_made_and_things_get_other_names() {
    let world = World::new().await;
    done(&world.make("workspace", "100% \u{2764}\u{fe0f}").await);
    let made = world.tree.path("workspace/100% \u{2764}\u{fe0f}");
    assert!(made.is_dir());
    fs::write(made.join("a\nb"), "mine").unwrap();
    fs::write(made.join("there"), "theirs").unwrap();
    let folder = "workspace/100%25 \u{2764}\u{fe0f}";
    let below = |name: &str| fs::read_to_string(made.join(name)).unwrap();

    refused(&world.rename(folder, "a%0Ab", "there").await, 409, "exists");
    refused(&world.make(folder, "there").await, 409, "exists");
    assert_eq!((&*below("a\nb"), &*below("there")), ("mine", "theirs"));
    done(&world.rename(folder, "a%0Ab", "a b.txt").await);
    assert_eq!(below("a b.txt"), "mine");
    refused(&world.rename(folder, "a%0Ab", "other").await, 409, "gone");

    refused(&world.make("outside", "new").await, 403, "outside");
    symlink(world.tree.path("outside"), world.tree.path("workspace/out")).unwrap();
    refused(&world.make("workspace/out", "new").await, 403, "outside");
    refused(&world.rename("", "workspace", "new").await, 403, "outside");
    assert_eq!(fs::read_dir(world.tree.path("outside")).unwrap().count(), 0);
    refused(&world.list("workspace/none").await, 409, "gone");
    refused(
        &world.list(&format!("{folder}/there")).await,
        409,
        "no_folder",
    );
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_makes_no_sense_never_reaches_the_system() {
    let world = World::new().await;
    let long = "x".repeat(256);
    for name in ["", ".", "..", "a/b", "a\nb", "a\u{202e}b", "\0", " "] {
        for reply in [
            world.make("workspace", name).await,
            world.rename("workspace", "a", name).await,
        ] {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name:?}");
        }
    }
    refused(&world.make("workspace", &long).await, 400, "too_long");
    for name in ["", "..", "a/b", "%2e%2e", "a%2Fb", "%", "%00"] {
        let reply = world.rename("workspace", name, "new").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name:?}");
    }
    for body in [
        json!({ "path": "workspace" }),
        json!({ "path": "" }),
        json!({ "path": "/%0" }),
        json!({ "path": "/", "from": -1 }),
        json!({ "path": "/", "other": 1 }),
        json!({}),
    ] {
        let reply = world.ask(&world.ann, "list", body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let path = format!("/{}", "x".repeat(4095));
    refused(
        &world.ask(&world.ann, "list", json!({ "path": path })).await,
        400,
        "too_long",
    );
    assert_eq!(world.asked(), 0);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_gets_to_the_files_of_a_system() {
    let world = World::new().await;
    let pool = &world.setup.pool;
    let bob = add_user(pool, "bob", false, &[]).await;
    let root = add_user(pool, "root", true, &["admins"]).await;
    let (_, token) = Client::program(&world.setup.router, pool, root, &ALL_AREAS).await;
    let bobs = Tree::new();
    let (_, _machine) = connect(&world.setup, bob, "other", &bobs).await;
    let at = world.at("workspace");
    let all = [
        ("list", json!({ "path": at })),
        ("rename", json!({ "folder": at, "name": "a", "new": "b" })),
        ("folders", json!({ "folder": at, "name": "new" })),
    ];
    for (what, body) in &all {
        for user in [bob, root] {
            let client = world.setup.client(user).await;
            let reply = world.ask(&client, what, body.clone()).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{what}");
            assert_eq!(reply.json(), json!({ "error": "not found" }));
        }
        let nobody = Client::anonymous(&world.setup.router);
        let reply = world.ask(&nobody, what, body.clone()).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{what}");
        let reply = world.ask(&token, what, body.clone()).await;
        assert!(
            [401, 403].contains(&reply.status.as_u16()),
            "{what}: {}",
            reply.status
        );

        // Another page in Ann's own browser.
        let path = format!("/api/systems/{}/files/{what}", world.system.0);
        let mut request = world.ann.request(Method::POST, &path);
        let headers = request.headers_mut().unwrap();
        headers.insert(header::ORIGIN, "https://evil.example.com".parse().unwrap());
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        let request = request.body(Body::from(body.to_string())).unwrap();
        let reply = common::send(&world.setup.router, request).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{what}");
    }
    assert_eq!((world.asked(), bobs.knobs().asked.len()), (0, 0));
    assert_eq!(world.activity().await, []);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_value_of_the_setting_holds_at_once() {
    let world = World::new().await;
    let mut number = 0;
    for (scope, enforced) in [
        ("system", false),
        ("user", false),
        ("everybody", false),
        ("everybody", true),
    ] {
        for (value, can_look, can_change) in [
            ("off", false, false),
            ("upload", true, true),
            ("download", true, false),
            ("allowed", true, true),
        ] {
            world.unset().await;
            world.set(scope, value, enforced).await;
            let before = world.asked();
            number += 1;
            let (old, new) = (format!("n{number}"), format!("m{number}"));
            fs::write(world.tree.path(&format!("workspace/{old}")), "").unwrap();
            let look = world.list("workspace").await;
            let rename = world.rename("workspace", &old, &new).await;
            let make = world.make("workspace", &old).await;
            let case = format!("{scope} {value} {enforced}");
            assert_eq!(look.status.is_success(), can_look, "{case}");
            if can_look {
                assert_eq!(look.json()["allowed"], value, "{case}");
            }
            assert_eq!(rename.status.is_success(), can_change, "{case}");
            assert_eq!(make.status.is_success(), can_change, "{case}");
            let refusals =
                [&look, &rename, &make].map(|reply| usize::from(!reply.status.is_success()));
            for reply in [&look, &rename, &make] {
                if !reply.status.is_success() {
                    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{case}");
                    let whose = match scope {
                        "system" => "this system",
                        "user" => "your account",
                        _ => "an admin",
                    };
                    assert!(reply.text().contains(whose), "{case}: {}", reply.text());
                }
            }
            // The system never hears of what is refused.
            assert_eq!(
                world.asked() - before,
                3 - refusals.iter().sum::<usize>(),
                "{case}"
            );
        }
    }
    // What an admin enforces wins, whatever is set for the system.
    world.unset().await;
    world.set("everybody", "off", true).await;
    world.set("system", "allowed", false).await;
    assert_eq!(world.list("workspace").await.status, StatusCode::FORBIDDEN);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn using_files_is_recorded_once_and_names_nothing() {
    let world = World::new().await;
    // What is refused is nothing that somebody has seen.
    world.set("user", "off", false).await;
    world.list("workspace").await;
    assert_eq!(world.activity().await, []);
    world.unset().await;

    for _ in 0..3 {
        assert_eq!(world.list("workspace").await.status, StatusCode::OK);
    }
    done(&world.make("workspace", "s3cret").await);
    done(&world.rename("workspace", "s3cret", "s3cret-2").await);
    let once = vec![(Some(world.system.0), "open_files".to_owned(), json!({}))];
    assert_eq!(world.activity().await, once);

    // Whoever only changes something is seen as well, and each system counts for itself.
    let tree = Tree::new();
    let (other, _machine) = connect(&world.setup, world.setup.ann, "other", &tree).await;
    let path = format!("/api/systems/{}/files/folders", other.0);
    let body = json!({ "folder": tree.path("workspace"), "name": "new" });
    done(&world.ann.send(Method::POST, &path, Some(body)).await);
    let all = world.activity().await;
    assert_eq!((all.len(), all[0].0), (2, Some(other.0)));
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_asks_more_than_120_times_in_a_minute() {
    let world = World::new().await;
    let empty = json!({ "ok": true, "path": "2f", "rows": [], "next": null, "are_all": true,
        "version": "0", "can_change": false });
    world.says(&empty.to_string(), 0);
    let ask = || world.list("workspace");
    let mut all = Vec::new();
    // More at once would be too many for one person.
    for _ in 0..13 {
        all.extend(join_all((0..10).map(|_| ask())).await);
    }
    let of = |status| all.iter().filter(|reply| reply.status == status).count();
    assert_eq!(
        (of(StatusCode::OK), of(StatusCode::TOO_MANY_REQUESTS)),
        (120, 10)
    );
    let refused = all.iter().find(|reply| reply.status == 429).unwrap();
    let wait: u64 = refused.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    // Changes are among them.
    assert_eq!(
        world.make("workspace", "new").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Another person has their own.
    let bob = add_user(&world.setup.pool, "bob", false, &[]).await;
    let bob = world.setup.client(bob).await;
    let reply = world.ask(&bob, "list", json!({ "path": "/" })).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_learns_why_something_was_not_done() {
    let world = World::new().await;
    let says = async |said: &str, code: i64| {
        world.says(said, code);
        (
            world.list("workspace").await,
            world.make("workspace", "new").await,
        )
    };
    for (word, looked, changed) in [
        ("not-allowed", (403, "may_not_read"), (403, "may_not_write")),
        ("outside", (403, "outside"), (403, "outside")),
        ("gone", (409, "gone"), (409, "gone")),
        ("no-folder", (409, "no_folder"), (409, "no_folder")),
        ("circle", (409, "circle"), (409, "circle")),
        ("exists", (409, "exists"), (409, "exists")),
        ("in-use", (409, "in_use"), (409, "in_use")),
        ("cannot-here", (409, "cannot_here"), (409, "cannot_here")),
        ("too-long", (400, "too_long"), (400, "too_long")),
        ("no-room", (507, "no_room"), (507, "no_room")),
        ("too-old", (503, "too_old"), (503, "too_old")),
        ("failed", (503, "failed"), (503, "failed")),
    ] {
        let said = json!({ "ok": false, "error": word }).to_string();
        let (look, change) = says(&said, 1).await;
        refused(&look, looked.0, looked.1);
        refused(&change, changed.0, changed.1);
    }
    // No Python at all.
    let (look, change) = says("", 127).await;
    refused(&look, 503, "too_old");
    refused(&change, 503, "too_old");
    // What makes no sense. Of a change nobody knows then whether it was done.
    for (said, code) in [
        ("", 0),
        ("{}", 0),
        ("[]", 0),
        (r#"{"ok":true,"error":"gone"}"#, 0),
        (r#"{"ok":false}"#, 1),
        (r#"{"ok":false,"error":"<b>s3cret</b>"}"#, 1),
        (r#"{"ok":false,"error":"usage"}"#, 1),
        (r#"{"ok":true}"#, 2),
    ] {
        let (look, change) = says(said, code).await;
        assert_eq!(
            look.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{said} {code}"
        );
        assert_eq!(change.status, StatusCode::BAD_GATEWAY, "{said} {code}");
        assert!(!look.text().contains("s3cret") && !change.text().contains("s3cret"));
    }
    let (look, change) = says("", 124).await;
    assert_eq!(look.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(change.status, StatusCode::GATEWAY_TIMEOUT);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_hangs_is_ended_in_the_system() {
    let world = World::new().await;
    world.tree.knobs().hangs = true;
    let reply = world.list("workspace").await;
    let late = json!({ "error": "the system did not answer in time" });
    assert_eq!(
        (reply.status, reply.json()),
        (StatusCode::SERVICE_UNAVAILABLE, late)
    );
    world.tree.knobs().hangs = false;
    assert_eq!(world.list("workspace").await.status, StatusCode::OK);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_is_away_or_being_updated_says_so() {
    let mut world = World::new().await;
    let hub = world.setup.state.hub.clone();
    hub.move_door(world.system, Leaf::Closed(Shut::Update));
    for reply in [
        world.list("workspace").await,
        world.make("workspace", "new").await,
    ] {
        refused(&reply, 503, "shut");
    }
    hub.move_door(world.system, Leaf::Open);
    done(&world.make("workspace", "new").await);
    world.machine = None;
    let system = world.system;
    until(|| hub.agent(system).is_err()).await;
    for reply in [
        world.list("workspace").await,
        world.make("workspace", "newer").await,
    ] {
        let away = json!({ "error": "the system is not connected", "code": "not_connected" });
        assert_eq!(
            (reply.status, reply.json()),
            (StatusCode::SERVICE_UNAVAILABLE, away)
        );
    }
    assert!(!world.tree.path("workspace/newer").exists());
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_told_that_a_change_was_not_done_if_it_may_have_been() {
    let mut world = World::new().await;
    let hub = world.setup.state.hub.clone();
    let system = world.system;
    for how in ["too much", "shut", "gone"] {
        world.tree.knobs().holds = true;
        let new = world.tree.path("workspace").join(how);
        let machine = (how == "gone").then(|| world.machine.take());
        let ends = async {
            until(|| new.exists()).await;
            match how {
                "shut" => hub.move_door(system, Leaf::Closed(Shut::Update)),
                "gone" => drop(machine),
                _ => {
                    world.tree.knobs().is_too_much = true;
                    world.tree.knobs().holds = false;
                }
            }
        };
        let (reply, ()) = tokio::join!(world.make("workspace", how), ends);
        assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{how}");
        assert!(reply.text().contains("look whether it was done"), "{how}");
        world.tree.knobs().is_too_much = false;
        world.tree.knobs().holds = false;
        hub.move_door(system, Leaf::Open);
    }
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn questions_about_files_that_hang_leave_room_for_others() {
    let world = World::new().await;
    world.tree.knobs().holds = true;
    let lists = join_all((0..6).map(|_| world.list("workspace")));
    let others = async {
        until(|| world.asked() == 2).await;
        let command = ExecSpec {
            cmd: vec!["true".into()],
            user: "claude".into(),
            working_dir: None,
            env: Vec::new(),
        };
        let agent = world.setup.state.hub.agent(world.system).unwrap();
        for _ in 0..3 {
            let run = tokio::time::timeout(Duration::from_secs(5), agent.exec(&command, 100));
            assert_eq!(run.await.expect("no room").unwrap().exit_code, 0);
        }
        assert_eq!(world.asked(), 2);
        world.tree.knobs().holds = false;
    };
    let (lists, ()) = tokio::join!(lists, others);
    assert!(lists.iter().all(|reply| reply.status == StatusCode::OK));
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_asks_too_often_does_not_reach_the_database() {
    let world = World::new().await;
    world.says("", 124);
    for _ in 0..12 {
        join_all((0..10).map(|_| world.list("workspace"))).await;
    }
    // Whoever changes something of hers has to wait for this.
    let mut tx = world.setup.pool.begin().await.unwrap();
    let lock = sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE").bind(world.setup.ann);
    lock.execute(&mut *tx).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(10), world.list("workspace")).await;
    let reply = reply.expect("it waits for the database");
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    tx.rollback().await.unwrap();
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_longest_path_and_names_fit() {
    let world = World::new().await;
    let odd = |bytes| "%FF".repeat(bytes);
    // 4,095 bytes.
    let folder = format!("{}/{}", format!("/{}", odd(254)).repeat(16), odd(14));
    let body = json!({ "folder": folder, "name": odd(255), "new": "\u{e9}".repeat(127) });
    // It is not there, which only the system can say.
    refused(&world.ask(&world.ann, "rename", body).await, 409, "gone");
    assert_eq!(world.asked(), 1);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_a_time_that_no_calendar_has_is_listed() {
    let world = World::new().await;
    let far = 100_000_000_000_000_i64;
    let said = json!({ "ok": true, "path": "2f", "next": null, "are_all": true, "can_change": false,
        "rows": [{ "kind": "folder", "name": "a", "at": far }], "version": format!("{far}000000000") });
    world.says(&said.to_string(), 0);
    let listed = world.list("workspace").await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
    assert_eq!(listed.json()["entries"][0]["changed"], Value::Null);
    world.finish().await;
}
