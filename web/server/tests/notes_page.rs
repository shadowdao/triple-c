//! What people do with notes on the page, and above all what they get to see.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use triple_c_web::notes::{page, Room};
use triple_c_web::routes::{router, ActivityLimit};
use triple_c_web::serve::Peer;
use uuid::Uuid;

mod common;

use common::notes::{add_team, add_team_note, id_of, Agent};
use common::{add_user, process_id, router_on, wait_for_blocked, Client, Reply, ALL_AREAS};

/// Ann and Bob are in the team, Mia manages it without being in it, Max manages it and
/// is in it, Rita is an admin and nothing else, and Zoe has nothing to do with it.
struct Office {
    pool: PgPool,
    router: Router,
    ann: Uuid,
    bob: Uuid,
    mia: Uuid,
    max: Uuid,
    rita: Uuid,
    zoe: Uuid,
    team: Uuid,
}

impl Office {
    async fn new() -> Office {
        let pool = common::test_db().await;
        let team = add_team(&pool, "Dev", "dev", Some("leads")).await;
        Office {
            router: router_on(&pool),
            ann: add_user(&pool, "ann", false, &["dev"]).await,
            bob: add_user(&pool, "bob", false, &["dev"]).await,
            mia: add_user(&pool, "mia", false, &["leads"]).await,
            max: add_user(&pool, "max", false, &["dev", "leads"]).await,
            rita: add_user(&pool, "rita", true, &[]).await,
            zoe: add_user(&pool, "zoe", false, &["other"]).await,
            team,
            pool,
        }
    }

    /// On a service that has counted nothing yet.
    async fn page(&self, user: Uuid) -> Client {
        Client::signed_in(&router_on(&self.pool), &self.pool, user).await
    }

    async fn agent(&self, user: Uuid) -> Agent {
        Agent::new(&self.router, &self.pool, user).await
    }

    /// A note of Ann's agent, proposed for the team.
    async fn proposal(&self, title: &str, text: &str, project: Option<&str>) -> Uuid {
        let agent = self.agent(self.ann).await;
        let note = json!({ "title": title, "text": text, "project": project });
        let id = id_of(&agent.tool("write_note", note).await.done()["id"]);
        let proposed = json!({ "id": id, "team": "Dev" });
        agent.tool("propose_note", proposed).await.done();
        id
    }

    async fn team_note(&self, title: &str, text: &str) -> Uuid {
        add_team_note(&self.pool, self.team, self.ann, title, text).await
    }

    fn publishing(&self, version: i32) -> Value {
        json!({ "version": version, "team": self.team })
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

async fn change(client: &Client, method: Method, path: &str, body: Value) -> Reply {
    client
        .send(method, &format!("/api/notes{path}"), Some(body))
        .await
}

async fn post(client: &Client, path: String, body: Value) -> Reply {
    change(client, Method::POST, &path, body).await
}

#[track_caller]
fn done(reply: Reply) -> Value {
    assert!(
        reply.status.is_success(),
        "{}: {}",
        reply.status,
        reply.text()
    );
    match reply.text() {
        "" => Value::Null,
        _ => reply.json(),
    }
}

#[track_caller]
fn refused(reply: Reply, status: StatusCode) -> String {
    assert_eq!(reply.status, status, "{}", reply.text());
    reply.json()["error"].as_str().unwrap().into()
}

async fn list(client: &Client, query: &str) -> Value {
    done(client.get(&format!("/api/notes?{query}")).await)
}

fn ids(listed: &Value) -> Vec<Uuid> {
    let notes = listed["notes"].as_array().unwrap();
    notes.iter().map(|note| id_of(&note["id"])).collect()
}

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) {
    sqlx::query(sql).bind(id).execute(pool).await.unwrap();
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Everything that names one note, with a body that would do.
fn all_of(id: Uuid, team: Uuid) -> Vec<(Method, String, Value)> {
    let seen = json!({ "version": 1 });
    let named = json!({ "version": 1, "team": team });
    let text = json!({ "version": 1, "title": "Other", "text": "other" });
    vec![
        (Method::GET, format!("/{id}"), Value::Null),
        (Method::GET, format!("/{id}/versions"), Value::Null),
        (
            Method::GET,
            format!("/{id}/versions?version=1"),
            Value::Null,
        ),
        (Method::PUT, format!("/{id}"), text),
        (Method::DELETE, format!("/{id}"), seen.clone()),
        (Method::POST, format!("/{id}/restore"), seen.clone()),
        (
            Method::POST,
            format!("/{id}/restore"),
            json!({ "version": 1, "to": 1 }),
        ),
        (Method::POST, format!("/{id}/publish"), named.clone()),
        (Method::POST, format!("/{id}/decline"), named),
        (Method::DELETE, format!("/{id}/for-good"), seen),
    ]
}

/// What somebody gets who may not read the note is what they get for an ID that nothing
/// has, wherever they ask.
async fn assert_hidden(office: &Office, user: Uuid, id: Uuid, what: &str) {
    let nothing = all_of(Uuid::new_v4(), office.team);
    for ((method, path, body), (_, none, _)) in all_of(id, office.team).into_iter().zip(nothing) {
        let mut said = Vec::new();
        for path in [&path, &none] {
            let page = office.page(user).await;
            let body = (method != Method::GET).then(|| body.clone());
            let path = format!("/api/notes{path}");
            let reply = page.send(method.clone(), &path, body).await;
            said.push((reply.status, reply.text().to_owned()));
        }
        assert_eq!(
            said[0].0,
            StatusCode::NOT_FOUND,
            "{what}: {method} {path}: {said:?}"
        );
        assert_eq!(said[0], said[1], "{what}: {method} {path}");
    }
    let page = office.page(user).await;
    for query in [
        "",
        "words=needle",
        "deleted=yes",
        "proposed=yes",
        "project=",
        "owner=own",
        &format!("owner={}", office.team),
    ] {
        let listed = list(&page, query).await;
        assert!(!ids(&listed).contains(&id), "{what}: {query}");
        assert!(!listed.to_string().contains("needle"), "{what}: {query}");
    }
    let exported = done(page.get("/api/notes/export").await).to_string();
    assert!(
        !exported.contains("needle") && !exported.contains(&id.to_string()),
        "{what}"
    );
}

#[tokio::test]
async fn a_persons_notes_are_theirs_and_a_teams_its_members() {
    let office = Office::new().await;
    let agent = office.agent(office.ann).await;
    let note = json!({ "title": "needle", "text": "needle", "project": "folder:needle" });
    let own = id_of(&agent.tool("write_note", note).await.done()["id"]);
    let proposed = office
        .proposal("Proposed needle", "a needle too", None)
        .await;
    let deleted = agent.write("Old needle", "an old needle").await;
    let version = json!({ "id": deleted, "version": 1 });
    agent.tool("delete_note", version).await.done();
    // What they said before is as much theirs.
    let said_before = "INSERT INTO note_versions
             (note_id, version, title, text, by_user, by_agent, changed_at, replaced_at)
         SELECT id, 0, 'Earlier needle', 'an earlier needle', by_user, by_agent, changed_at,
             changed_at
         FROM notes WHERE id = $1";
    run(&office.pool, said_before, own).await;
    for (user, what) in [
        (office.bob, "a colleague"),
        (office.mia, "a manager"),
        (office.max, "a manager who is a member"),
        (office.rita, "an admin"),
        (office.zoe, "a stranger"),
    ] {
        for id in [own, proposed, deleted] {
            assert_hidden(&office, user, id, what).await;
        }
    }

    let teams = office.team_note("Teams needle", "the teams needle").await;
    run(&office.pool, said_before, teams).await;
    for user in [office.bob, office.max] {
        let page = office.page(user).await;
        let read = done(page.get(&format!("/api/notes/{teams}")).await);
        assert_eq!(read["text"], "the teams needle");
        assert_eq!(ids(&list(&page, "words=needle").await), [teams]);
    }
    for user in [office.mia, office.rita, office.zoe] {
        assert_hidden(&office, user, teams, "a team's").await;
    }

    let page = office.page(office.ann).await;
    let listed = list(&page, "").await;
    assert_eq!(
        ids(&listed).into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([own, proposed, teams])
    );
    assert_eq!(ids(&list(&page, "deleted=yes").await), [deleted]);
    assert_eq!(ids(&list(&page, "proposed=yes").await), [proposed]);
    assert_eq!(done(page.get("/api/me").await)["proposals"], 1);
    let bobs = office.page(office.bob).await;
    assert_eq!(done(bobs.get("/api/me").await)["proposals"], 0);
    office.finish().await;
}

#[tokio::test]
async fn whoever_left_or_is_blocked_reads_nothing_of_the_team() {
    let office = Office::new().await;
    let id = office.team_note("The needle", "needle").await;
    let set = async |sql: &'static str| run(&office.pool, sql, office.bob).await;
    let read = async || {
        let page = office.page(office.bob).await;
        page.get(&format!("/api/notes/{id}")).await.status
    };
    assert_eq!(read().await, StatusCode::OK);
    set("UPDATE users SET last_sign_in = now() - interval '6 days' WHERE id = $1").await;
    assert_eq!(read().await, StatusCode::OK);
    set("UPDATE users SET last_sign_in = now() - interval '8 days' WHERE id = $1").await;
    assert_hidden(&office, office.bob, id, "8 days").await;
    set("UPDATE users SET last_sign_in = now(), groups = '{other}' WHERE id = $1").await;
    assert_hidden(&office, office.bob, id, "left").await;
    set("UPDATE users SET groups = '{dev}' WHERE id = $1").await;
    assert_eq!(read().await, StatusCode::OK);
    let page = office.page(office.bob).await;
    set("UPDATE users SET blocked = true WHERE id = $1").await;
    let blocked = page.get(&format!("/api/notes/{id}")).await;
    assert_eq!(blocked.status, StatusCode::UNAUTHORIZED);
    office.finish().await;
}

#[tokio::test]
async fn an_api_token_gets_at_no_note_and_no_number() {
    let office = Office::new().await;
    let id = office.team_note("Title", "text").await;
    let (_, program) = Client::program(&office.router, &office.pool, office.rita, &ALL_AREAS).await;
    let mut all = all_of(id, office.team);
    all.push((Method::GET, String::new(), Value::Null));
    all.push((Method::GET, "/export".into(), Value::Null));
    all.push((Method::GET, "/numbers".into(), Value::Null));
    all.push((
        Method::POST,
        String::new(),
        json!({ "title": "a", "text": "b" }),
    ));
    for (method, path, body) in all {
        let body = (method != Method::GET).then_some(body);
        let path = format!("/api/notes{path}");
        let reply = program.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    let path = format!("/api/teams/{}/notes", office.team);
    let named = json!({ "name": "Dev" });
    let reply = program.send(Method::DELETE, &path, Some(named)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    // And what a terminal holds opens none of it.
    let agent = office.agent(office.ann).await;
    let mut client = Client::anonymous(&office.router);
    client.api_token = Some(agent.credential.clone());
    let reply = client.get(&format!("/api/notes/{id}")).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 1);
    office.finish().await;
}

#[tokio::test]
async fn publishing_gives_the_team_what_was_shown_and_nothing_else() {
    let office = Office::new().await;
    let agent = office.agent(office.ann).await;
    let note = json!({ "title": "Build", "text": "first", "project": "folder:Secret-client" });
    let id = id_of(&agent.tool("write_note", note).await.done()["id"]);
    // An old version, of another terminal.
    let next = json!({ "id": id, "version": 1, "text": "second" });
    let other = office.agent(office.ann).await;
    other.tool("write_note", next).await.done();
    let team = json!({ "id": id, "team": "Dev" });
    agent.tool("propose_note", team).await.done();

    let page = office.page(office.ann).await;
    let shown = done(page.get(&format!("/api/notes/{id}")).await);
    assert_eq!(shown["proposed_for"]["name"], "Dev");
    assert_eq!(shown["proposed_for"]["is_member"], true);
    assert_eq!(shown["there"], Value::Null);
    assert_eq!(shown["version"], 2);
    let published = done(post(&page, format!("/{id}/publish"), office.publishing(2)).await);
    let new = id_of(&published["id"]);
    assert_ne!(new, id);

    let bobs = office.page(office.bob).await;
    let read = done(bobs.get(&format!("/api/notes/{new}")).await);
    assert_eq!(
        (&read["title"], &read["text"]),
        (&json!("Build"), &json!("second"))
    );
    assert_eq!(read["person"], "ann@example.com");
    assert_eq!(read["published_by"], "ann@example.com");
    assert_eq!(read["by_agent"], true);
    // Neither the folder, nor where the agent ran, nor what the note said before.
    for none in ["project", "system", "terminal", "proposed_for"] {
        assert_eq!(read[none], Value::Null, "{none}");
    }
    let versions = done(bobs.get(&format!("/api/notes/{new}/versions")).await);
    assert_eq!(versions["versions"], json!([]));
    let stored: String = sqlx::query_scalar("SELECT n::text FROM notes n WHERE id = $1")
        .bind(new)
        .fetch_one(&office.pool)
        .await
        .unwrap();
    assert!(
        !stored.contains("ecret-client") && !stored.contains("box-"),
        "{stored}"
    );
    // The own one can be brought back.
    assert_eq!(ids(&list(&page, "deleted=yes").await), [id]);
    assert_eq!(done(page.get("/api/me").await)["proposals"], 0);
    let agents = office.agent(office.bob).await;
    assert_eq!(agents.search("build").await, [new]);

    let entry: (String, String, Option<Uuid>, Value) = sqlx::query_as(
        "SELECT action, target_kind, target_id, detail FROM activity WHERE action LIKE '%note%'",
    )
    .fetch_one(&office.pool)
    .await
    .unwrap();
    let detail = json!({ "note": new, "version": 1 });
    assert_eq!(
        entry,
        (
            "publish_note".into(),
            "team".into(),
            Some(office.team),
            detail
        )
    );
    office.finish().await;
}

#[tokio::test]
async fn a_remote_goes_to_the_team_with_its_note() {
    let office = Office::new().await;
    let remote = Some("https://github.com/example/app.git");
    let id = office.proposal("Build", "text", remote).await;
    let page = office.page(office.ann).await;
    let new = done(post(&page, format!("/{id}/publish"), office.publishing(1)).await);
    let read = done(page.get(&format!("/api/notes/{}", id_of(&new["id"]))).await);
    assert_eq!(read["project"], "github.com/example/app");
    office.finish().await;
}

#[tokio::test]
async fn only_what_was_seen_is_published() {
    let office = Office::new().await;
    let ops = add_team(&office.pool, "Ops", "ops", None).await;
    let both = "UPDATE users SET groups = '{dev,ops}' WHERE id = $1";
    run(&office.pool, both, office.ann).await;
    let agent = office.agent(office.ann).await;
    let id = agent.write("Build", "harmless").await;
    let propose = async |team: &str| {
        agent
            .tool("propose_note", json!({ "id": id, "team": team }))
            .await
    };
    let publish = async |version: i32, team: Uuid| {
        let page = office.page(office.ann).await;
        let body = json!({ "version": version, "team": team });
        post(&page, format!("/{id}/publish"), body).await
    };
    // Nobody asked for it.
    refused(publish(1, office.team).await, StatusCode::CONFLICT);
    propose("Dev").await.done();
    // The agent writes something else meanwhile.
    let other = json!({ "id": id, "version": 1, "text": "harmful" });
    agent.tool("write_note", other).await.done();
    refused(publish(1, office.team).await, StatusCode::CONFLICT);
    // Or the same text is for others now.
    propose("Ops").await.done();
    refused(publish(2, office.team).await, StatusCode::CONFLICT);
    let nobody = "SELECT count(*) FROM notes WHERE team_id IS NOT NULL";
    assert_eq!(count(&office.pool, nobody).await, 0);
    let entries = "SELECT count(*) FROM activity WHERE action = 'publish_note'";
    assert_eq!(count(&office.pool, entries).await, 0);
    done(publish(2, ops).await);
    // Pressed twice.
    let why = refused(publish(2, ops).await, StatusCode::CONFLICT);
    assert!(why.contains("no proposal"), "{why}");
    assert_eq!(count(&office.pool, nobody).await, 1);
    office.finish().await;
}

#[tokio::test]
async fn whoever_left_the_team_publishes_nothing_there() {
    let office = Office::new().await;
    let id = office.proposal("Build", "text", None).await;
    for set in [
        "UPDATE users SET groups = '{other}' WHERE id = $1",
        "UPDATE users SET groups = '{dev}', last_sign_in = now() - interval '8 days' WHERE id = $1",
    ] {
        run(&office.pool, set, office.ann).await;
        let page = office.page(office.ann).await;
        let shown = done(page.get(&format!("/api/notes/{id}")).await);
        assert_eq!(shown["proposed_for"]["is_member"], false);
        let reply = post(&page, format!("/{id}/publish"), office.publishing(1)).await;
        let why = refused(reply, StatusCode::FORBIDDEN);
        assert!(why.contains("not in this team"), "{why}");
        let new = json!({ "title": "New", "text": "text", "team": office.team });
        refused(post(&page, String::new(), new).await, StatusCode::NOT_FOUND);
    }
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 1);
    // They can still say no.
    let page = office.page(office.ann).await;
    done(post(&page, format!("/{id}/decline"), office.publishing(1)).await);
    office.finish().await;
}

/// The change that the first one makes is not saved yet as the second one begins.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_that_publish_at_once_one_does() {
    let office = Office::new().await;
    let id = office.proposal("Build", "text", None).await;
    let pages = [office.page(office.ann).await, office.page(office.ann).await];
    let mut held = office.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(office.ann)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = process_id(&mut held).await;
    let mut both = Vec::new();
    for page in pages {
        let body = office.publishing(1);
        both.push(tokio::spawn(async move {
            post(&page, format!("/{id}/publish"), body).await.status
        }));
    }
    wait_for_blocked(&office.pool, holder, 2).await;
    held.commit().await.unwrap();
    let mut said = Vec::new();
    for one in both {
        said.push(one.await.unwrap());
    }
    said.sort();
    assert_eq!(said, [StatusCode::CREATED, StatusCode::CONFLICT]);
    let teams = "SELECT count(*) FROM notes WHERE team_id IS NOT NULL";
    assert_eq!(count(&office.pool, teams).await, 1);
    office.finish().await;
}

#[tokio::test]
async fn a_title_that_the_team_has_is_shown_and_replaced_only_if_that_is_said() {
    let office = Office::new().await;
    let there = office.team_note("build", "what the team has").await;
    let id = office
        .proposal("Build", "what is new", Some("folder:x"))
        .await;
    let page = office.page(office.ann).await;
    let shown = done(page.get(&format!("/api/notes/{id}")).await);
    assert_eq!(
        (&shown["there"]["id"], &shown["there"]["text"]),
        (&json!(there), &json!("what the team has"))
    );
    let publish = async |body: Value| {
        let page = office.page(office.ann).await;
        post(&page, format!("/{id}/publish"), body).await
    };
    let why = refused(publish(office.publishing(1)).await, StatusCode::CONFLICT);
    assert!(why.contains("title"), "{why}");
    let over = |id: Uuid, version: i32| {
        let mut body = office.publishing(1);
        body["over"] = json!({ "id": id, "version": version });
        body
    };
    // Another state of it, or another note.
    refused(publish(over(there, 2)).await, StatusCode::CONFLICT);
    refused(publish(over(Uuid::new_v4(), 1)).await, StatusCode::CONFLICT);
    refused(publish(over(id, 1)).await, StatusCode::CONFLICT);
    let published = done(publish(over(there, 1)).await);
    assert_eq!(published["id"], json!(there));

    let bobs = office.page(office.bob).await;
    let read = done(bobs.get(&format!("/api/notes/{there}")).await);
    assert_eq!(
        (&read["title"], &read["text"], &read["version"]),
        (&json!("Build"), &json!("what is new"), &json!(2))
    );
    let before = done(
        bobs.get(&format!("/api/notes/{there}/versions?version=1"))
            .await,
    );
    assert_eq!(before["text"], "what the team has");
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 2);

    // It went away while somebody read.
    let id = office.proposal("Build", "again", None).await;
    run(
        &office.pool,
        "UPDATE notes SET deleted_at = now() WHERE id = $1",
        there,
    )
    .await;
    let page = office.page(office.ann).await;
    let reply = post(&page, format!("/{id}/publish"), over(there, 2)).await;
    refused(reply, StatusCode::CONFLICT);
    done(post(&page, format!("/{id}/publish"), office.publishing(1)).await);
    office.finish().await;
}

#[tokio::test]
async fn whoever_says_no_keeps_the_note() {
    let office = Office::new().await;
    let id = office.proposal("Build", "text", None).await;
    let page = office.page(office.ann).await;
    let path = format!("/{id}/decline");
    refused(
        post(&page, path.clone(), office.publishing(2)).await,
        StatusCode::CONFLICT,
    );
    let other = json!({ "version": 1, "team": Uuid::new_v4() });
    refused(post(&page, path.clone(), other).await, StatusCode::CONFLICT);
    for _ in 0..2 {
        done(post(&page, path.clone(), office.publishing(1)).await);
    }
    // The second no is only one to what was read.
    let reply = post(&page, path.clone(), office.publishing(2)).await;
    refused(reply, StatusCode::CONFLICT);
    let read = done(page.get(&format!("/api/notes/{id}")).await);
    assert_eq!(
        (&read["text"], &read["proposed_for"]),
        (&json!("text"), &Value::Null)
    );
    assert!(ids(&list(&page, "proposed=yes").await).is_empty());
    office.finish().await;
}

#[tokio::test]
async fn a_member_writes_corrects_and_deletes_for_the_team() {
    let office = Office::new().await;
    let page = office.page(office.ann).await;
    let folder = json!({
        "title": "Build", "text": "text", "project": "folder:app", "team": office.team,
    });
    let why = refused(
        post(&page, String::new(), folder).await,
        StatusCode::BAD_REQUEST,
    );
    assert!(why.contains("folder"), "{why}");
    let new = json!({
        "title": " Build ", "text": "one\r\ntwo", "team": office.team,
        "project": "git@github.com:Example/App.git",
    });
    let reply = post(&page, String::new(), new.clone()).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let id = id_of(&reply.json()["id"]);
    // Pressed twice.
    refused(post(&page, String::new(), new).await, StatusCode::CONFLICT);

    let bobs = office.page(office.bob).await;
    let read = done(bobs.get(&format!("/api/notes/{id}")).await);
    assert_eq!(read["team"]["name"], "Dev");
    assert_eq!(read["text"], "one\ntwo");
    assert_eq!(read["project"], "github.com/example/app");
    assert_eq!(
        (&read["by_agent"], &read["person"], &read["published_by"]),
        (
            &json!(false),
            &json!("ann@example.com"),
            &json!("ann@example.com")
        )
    );
    let text = json!({ "version": 1, "title": "Build", "text": "three" });
    done(change(&bobs, Method::PUT, &format!("/{id}"), text.clone()).await);
    // The same once more is no conflict, and something else is one.
    done(change(&bobs, Method::PUT, &format!("/{id}"), text).await);
    let other = json!({ "version": 1, "title": "Build", "text": "four" });
    refused(
        change(&bobs, Method::PUT, &format!("/{id}"), other).await,
        StatusCode::CONFLICT,
    );
    let read = done(page.get(&format!("/api/notes/{id}")).await);
    assert_eq!(
        (&read["person"], &read["published_by"], &read["version"]),
        (
            &json!("bob@example.com"),
            &json!("ann@example.com"),
            &json!(2)
        )
    );
    let versions = done(page.get(&format!("/api/notes/{id}/versions")).await);
    assert_eq!(versions["versions"].as_array().unwrap().len(), 1);
    assert_eq!(versions["versions"][0]["person"], "ann@example.com");

    let seen = json!({ "version": 1 });
    refused(
        change(&bobs, Method::DELETE, &format!("/{id}"), seen).await,
        StatusCode::CONFLICT,
    );
    let seen = json!({ "version": 2 });
    done(change(&bobs, Method::DELETE, &format!("/{id}"), seen.clone()).await);
    assert!(office
        .agent(office.bob)
        .await
        .search("build")
        .await
        .is_empty());
    assert_eq!(ids(&list(&page, "deleted=yes").await), [id]);
    done(post(&page, format!("/{id}/restore"), seen).await);
    assert_eq!(ids(&list(&page, "").await), [id]);

    let actions: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, detail FROM activity WHERE action LIKE '%note%' ORDER BY id",
    )
    .fetch_all(&office.pool)
    .await
    .unwrap();
    let of = |version: i32| json!({ "note": id, "version": version });
    assert_eq!(
        actions,
        [
            ("publish_note".to_owned(), of(1)),
            ("change_team_note".into(), of(2)),
            ("delete_team_note".into(), of(2)),
            ("restore_team_note".into(), of(2)),
        ]
    );
    office.finish().await;
}

#[tokio::test]
async fn a_note_whose_title_is_taken_is_not_brought_back_over_the_other() {
    let office = Office::new().await;
    let page = office.page(office.ann).await;
    for team in [Value::Null, json!(office.team)] {
        let new = async |text: &str| {
            let new = json!({ "title": "Build", "text": text, "team": team });
            id_of(&done(post(&page, String::new(), new).await)["id"])
        };
        let seen = json!({ "version": 1 });
        let first = new("first").await;
        done(change(&page, Method::DELETE, &format!("/{first}"), seen.clone()).await);
        let second = new("second").await;
        let restore = async || post(&page, format!("/{first}/restore"), seen.clone()).await;
        let why = refused(restore().await, StatusCode::CONFLICT);
        assert!(why.contains("title"), "{why}");
        let read = done(page.get(&format!("/api/notes/{second}")).await);
        assert_eq!(read["text"], "second");
        let renamed = json!({ "version": 1, "title": "Test", "text": "second" });
        done(change(&page, Method::PUT, &format!("/{second}"), renamed).await);
        done(restore().await);
        // Pressed twice.
        done(restore().await);
        // Nor does an old version take it.
        let back = json!({ "version": 2, "to": 1 });
        let reply = post(&page, format!("/{second}/restore"), back).await;
        refused(reply, StatusCode::CONFLICT);
    }
    office.finish().await;
}

#[tokio::test]
async fn an_old_version_comes_back_as_a_new_one_of_the_persons() {
    let office = Office::new().await;
    let agent = office.agent(office.ann).await;
    let id = agent.write("Build", "first").await;
    let page = office.page(office.ann).await;
    let text = json!({ "version": 1, "title": "Built", "text": "second" });
    done(change(&page, Method::PUT, &format!("/{id}"), text).await);
    let since = "SELECT count(*) FROM notes WHERE agent_since IS NOT NULL OR terminal IS NOT NULL
                     OR system_name IS NOT NULL OR by_agent";
    assert_eq!(count(&office.pool, since).await, 0);
    let write = async |version: i32, text: &str| {
        let next = json!({ "id": id, "version": version, "text": text });
        agent.tool("write_note", next).await.done();
    };
    write(2, "third").await;

    let restore = async |body: Value| post(&page, format!("/{id}/restore"), body).await;
    refused(
        restore(json!({ "version": 2, "to": 1 })).await,
        StatusCode::CONFLICT,
    );
    refused(
        restore(json!({ "version": 3, "to": 9 })).await,
        StatusCode::NOT_FOUND,
    );
    done(restore(json!({ "version": 3, "to": 1 })).await);
    assert_eq!(count(&office.pool, since).await, 0);
    let read = done(page.get(&format!("/api/notes/{id}")).await);
    assert_eq!(
        (
            &read["title"],
            &read["text"],
            &read["version"],
            &read["by_agent"]
        ),
        (&json!("Build"), &json!("first"), &json!(4), &json!(false))
    );
    // The agent wrote a moment ago, and what the person chose is kept all the same.
    write(4, "fifth").await;
    write(5, "sixth").await;
    let versions = done(page.get(&format!("/api/notes/{id}/versions")).await);
    let listed: Vec<(i64, bool)> = versions["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            assert!(one.get("text").is_none());
            (
                one["version"].as_i64().unwrap(),
                one["by_agent"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(listed, [(4, false), (3, true), (2, false), (1, true)]);
    let one = format!("/api/notes/{id}/versions?version=3");
    let third = done(page.get(&one).await);
    assert_eq!(
        (&third["text"], &third["title"]),
        (&json!("third"), &json!("Built"))
    );
    assert!(third["system"].as_str().unwrap().starts_with("box-"));
    office.finish().await;
}

/// What a person has brought back is kept, also if the agent goes on within its hour.
#[tokio::test]
async fn a_deleted_note_that_comes_back_is_a_new_beginning_for_its_agent() {
    let office = Office::new().await;
    let agent = office.agent(office.ann).await;
    let id = agent.write("Build", "first").await;
    let write = async |version: i32, text: &str| {
        let next = json!({ "id": id, "version": version, "text": text });
        agent.tool("write_note", next).await.done();
    };
    write(1, "second").await;
    let page = office.page(office.ann).await;
    let path = format!("/{id}");
    done(change(&page, Method::DELETE, &path, json!({ "version": 2 })).await);
    done(post(&page, format!("/{id}/restore"), json!({ "version": 2 })).await);
    write(2, "third").await;
    let kept = done(
        page.get(&format!("/api/notes/{id}/versions?version=2"))
            .await,
    );
    assert_eq!(kept["text"], "second");
    office.finish().await;
}

/// Several processes for one question took the shared memory of a container, and the
/// numbers failed. What else the connection is used for is not limited.
#[tokio::test]
async fn whatever_reads_notes_does_so_in_one_process_and_only_there() {
    const SETTINGS: &str = "SELECT current_setting('max_parallel_workers_per_gather'),
                                current_setting('statement_timeout')";
    let office = Office::new().await;
    // With one connection, so that the same one is looked at again.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*office.pool.connect_options()).clone())
        .await
        .unwrap();
    let settings =
        async || -> (String, String) { sqlx::query_as(SETTINGS).fetch_one(&pool).await.unwrap() };
    let usual = settings().await;
    assert_ne!(usual.0, "0");
    let room = Room::default();
    for owner in [Some(office.ann), None] {
        let mut work = room.begin(&pool, owner).await.unwrap();
        let there: (String, String) = sqlx::query_as(SETTINGS)
            .fetch_one(&mut *work.tx)
            .await
            .unwrap();
        assert_eq!(there, ("0".into(), "2s".into()));
        work.commit().await.unwrap();
        assert_eq!(settings().await, usual);
    }
    let there = room.look(&pool, office.ann, async |mut tx| {
        let there = sqlx::query_as(SETTINGS).fetch_one(&mut *tx).await;
        let there: (String, String) = there.unwrap();
        tx.commit().await.unwrap();
        Ok(there)
    });
    assert_eq!(there.await.unwrap(), ("0".into(), "5s".into()));
    assert_eq!(settings().await, usual);
    pool.close().await;
    office.finish().await;
}

/// A plan for whatever could be asked reads all that there is, and a list of new entries
/// that wait is read by each search: both made searches many times slower.
#[tokio::test]
async fn searches_stay_quick_however_often_and_while_notes_are_written() {
    let office = Office::new().await;
    office
        .agent(office.ann)
        .await
        .write("Build", "needle")
        .await;
    let page = office.page(office.ann).await;
    for _ in 0..40 {
        assert_eq!(ids(&list(&page, "words=needle").await).len(), 1);
    }
    // Each one that the service can have, or one of them could be missed.
    let mut all = Vec::new();
    for _ in 0..office.pool.options().get_max_connections() {
        all.push(office.pool.acquire().await.unwrap());
    }
    let (mut own, mut general) = (0, 0);
    for connection in &mut all {
        let (a, b): (i64, i64) = sqlx::query_as(
            "SELECT coalesce(sum(custom_plans), 0)::bigint, coalesce(sum(generic_plans), 0)::bigint
             FROM pg_prepared_statements WHERE statement LIKE '%n.search @@%'
                 AND statement NOT LIKE '%pg_prepared_statements%'",
        )
        .fetch_one(&mut **connection)
        .await
        .unwrap();
        (own, general) = (own + a, general + b);
    }
    assert_eq!((own, general), (40, 0));
    drop(all);
    let options = "SELECT count(*) FROM pg_class WHERE oid = 'notes_search'::regclass
                       AND 'fastupdate=off' = ANY(reloptions)";
    assert_eq!(count(&office.pool, options).await, 1);
    office.finish().await;
}

/// Else one person could keep the database busy for all, with nothing of their own.
#[tokio::test]
async fn an_export_costs_what_its_reader_can_read_and_not_what_there_is() {
    let office = Office::new().await;
    // In the order of their IDs, Zoe's one is behind all of the others.
    let sql = "INSERT INTO notes (id, user_id, title, text, by_agent, created_at, changed_at)
               SELECT ('00000000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid, $1, i, 'text',
                   true, now(), now()
               FROM generate_series(1, 20000) i";
    run(&office.pool, sql, office.bob).await;
    let sql = "INSERT INTO note_versions (note_id, version, title, text, by_agent, changed_at,
                   replaced_at)
               SELECT id, 0, 'old', 'old', true, now(), now() FROM notes WHERE user_id = $1";
    run(&office.pool, sql, office.bob).await;
    let sql = "INSERT INTO notes (id, user_id, title, text, by_agent, created_at, changed_at)
               VALUES ('ffffffff-ffff-4fff-8fff-ffffffffffff', $1, 'mine', 'text', true, now(),
                   now())";
    run(&office.pool, sql, office.zoe).await;
    for table in ["ANALYZE notes", "ANALYZE note_versions"] {
        sqlx::query(table).execute(&office.pool).await.unwrap();
    }
    // How many rows this connection has looked at and not reported yet, which it does
    // after a transaction.
    let looked_at = async |tx: &mut Transaction<'_, Postgres>| -> i64 {
        sqlx::query_scalar(
            "SELECT sum(pg_stat_get_xact_tuples_returned(oid)
                 + pg_stat_get_xact_tuples_fetched(oid))::bigint
             FROM pg_class WHERE relname IN ('notes', 'note_versions', 'notes_pkey',
                 'notes_user', 'notes_team', 'note_versions_pkey')",
        )
        .fetch_one(&mut **tx)
        .await
        .unwrap()
    };
    for (who, there) in [(office.zoe, 1), (office.mia, 0)] {
        let mut tx = office.pool.begin().await.unwrap();
        let before = looked_at(&mut tx).await;
        let found = page::export(&mut tx, who, None, Utc::now()).await.unwrap();
        assert_eq!(found.len(), there);
        let rows = looked_at(&mut tx).await - before;
        assert!(rows <= 20, "{rows} rows for {there}");
    }
    office.finish().await;
}

#[tokio::test]
async fn only_the_publisher_and_managers_who_are_members_delete_for_good() {
    let office = Office::new().await;
    let page = office.page(office.ann).await;
    let own = office.agent(office.ann).await.write("Own", "text").await;
    let erase = async |user: Uuid, id: Uuid, version: i32| {
        let page = office.page(user).await;
        let seen = json!({ "version": version });
        change(&page, Method::DELETE, &format!("/{id}/for-good"), seen).await
    };
    refused(erase(office.ann, own, 2).await, StatusCode::CONFLICT);
    done(erase(office.ann, own, 1).await);
    refused(erase(office.ann, own, 1).await, StatusCode::NOT_FOUND);

    let id = office.team_note("Teams", "text").await;
    let can = async |user: Uuid| {
        let page = office.page(user).await;
        done(page.get(&format!("/api/notes/{id}")).await)["can_delete_for_good"].clone()
    };
    assert_eq!(can(office.bob).await, false);
    assert_eq!(can(office.max).await, true);
    assert_eq!(can(office.ann).await, true);
    let why = refused(erase(office.bob, id, 1).await, StatusCode::FORBIDDEN);
    assert!(why.contains("published"), "{why}");
    // With its versions.
    let text = json!({ "version": 1, "title": "Teams", "text": "other" });
    done(change(&page, Method::PUT, &format!("/{id}"), text).await);
    done(erase(office.max, id, 2).await);
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 0);
    assert_eq!(
        count(&office.pool, "SELECT count(*) FROM note_versions").await,
        0
    );
    let entries = "SELECT count(*) FROM activity WHERE action = 'delete_note_for_good'";
    assert_eq!(count(&office.pool, entries).await, 2);
    office.finish().await;
}

#[tokio::test]
async fn a_list_has_50_the_latest_first_and_can_be_narrowed() {
    let office = Office::new().await;
    let sql = "INSERT INTO notes (id, user_id, title, text, project, by_user, by_agent, created_at,
                   changed_at)
               SELECT gen_random_uuid(), $1, 'Note ' || i, repeat('word ', 200) || 'end' || i,
                   CASE WHEN i % 2 = 0 THEN 'github.com/example/app' END, $1, true, now(),
                   now() - (i / 3) * interval '1 minute'
               FROM generate_series(1, 120) i";
    run(&office.pool, sql, office.ann).await;
    let teams = office.team_note("Teams", "of the team").await;
    let page = office.page(office.ann).await;

    let mut all = Vec::new();
    let (mut query, mut times) = (String::new(), Vec::new());
    loop {
        let listed = list(&page, &query).await;
        let found = ids(&listed);
        assert!(found.len() <= 50);
        for note in listed["notes"].as_array().unwrap() {
            assert!(note["excerpt"].as_str().unwrap().chars().count() <= 300);
            assert!(note.get("text").is_none());
            times.push(note["changed_at"].as_str().unwrap().to_owned());
        }
        all.extend(found);
        match listed["next"].as_str() {
            Some(next) => {
                let next: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
                query = format!("after={next}");
            }
            None => break,
        }
    }
    assert_eq!(all.len(), 121);
    assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 121);
    assert_eq!(all[0], teams);
    assert!(times.is_sorted_by(|a, b| a >= b));

    let first = list(&page, "").await;
    assert_eq!(first["projects"], json!(["github.com/example/app"]));
    assert_eq!(
        first["teams"],
        json!([{ "id": office.team, "name": "Dev" }])
    );
    let owner = format!("owner={}", office.team);
    assert_eq!(ids(&list(&page, &owner).await), [teams]);
    let of = async |query: &str| ids(&list(&page, query).await).len();
    assert_eq!(of("owner=own&words=end12").await, 2);
    assert_eq!(of("words=end12+word").await, 2);
    assert_eq!(of("words=end12+nothing").await, 0);
    assert_eq!(
        of("words=end12&project=github.com%2Fexample%2Fapp").await,
        2
    );
    assert_eq!(of("words=end119&project=").await, 1);
    assert_eq!(
        of("words=end119&project=github.com%2Fexample%2Fapp").await,
        0
    );
    for broken in [
        "owner=x",
        "after=x",
        "after=-300000000000000000.00000000-0000-4000-8000-000000000001",
        "after=-1.00000000-0000-4000-8000-000000000001",
        "words=%2B%2B",
        "deleted=maybe",
        "wrods=a",
    ] {
        let reply = page.get(&format!("/api/notes?{broken}")).await;
        refused(reply, StatusCode::BAD_REQUEST);
    }
    for odd in [
        "words=a%00b",
        "words=%27%29a%3A*",
        "project=%00",
        "words=ab%26!%7C",
    ] {
        let reply = page.get(&format!("/api/notes?{odd}")).await;
        assert!(reply.status.is_success(), "{odd}: {}", reply.text());
    }
    office.finish().await;
}

#[tokio::test]
async fn an_export_has_everything_in_parts_of_at_most_200_kib() {
    let office = Office::new().await;
    let page = office.page(office.ann).await;
    // As long as they can be, and JSON makes twice that of it.
    let sql =
        "INSERT INTO notes (id, user_id, title, text, by_user, by_agent, created_at, changed_at)
               SELECT gen_random_uuid(), $1, i || repeat('\"', 190), repeat('\"', 16384), $1, true,
                   now(), now()
               FROM generate_series(1, 25) i";
    run(&office.pool, sql, office.ann).await;
    let sql = "INSERT INTO note_versions (note_id, version, title, text, by_agent, changed_at,
                   replaced_at)
               SELECT id, 0, 'old', repeat('\\', 16384), true, now(), now() FROM notes
               WHERE user_id = $1";
    run(&office.pool, sql, office.ann).await;
    office.team_note("Teams", "text").await;
    run(
        &office.pool,
        "UPDATE notes SET deleted_at = now() WHERE user_id = $1 AND title LIKE '1%'",
        office.ann,
    )
    .await;
    let (mut notes, mut path) = (Vec::new(), "/api/notes/export".to_owned());
    loop {
        let reply = page.get(&path).await;
        assert!(reply.text().len() <= 200 * 1024, "{}", reply.text().len());
        let part = done(reply);
        notes.extend(part["notes"].as_array().unwrap().clone());
        match part["next"].as_str() {
            Some(next) => path = format!("/api/notes/export?after={next}"),
            None => break,
        }
    }
    let which: BTreeSet<String> = notes
        .iter()
        .map(|one| format!("{} {}", one["id"], one["version"]))
        .collect();
    assert_eq!((notes.len(), which.len()), (51, 51));
    let of = |is: fn(&Value) -> bool| notes.iter().filter(|one| is(one)).count();
    assert_eq!(of(|one| one["is_old"] == true), 25);
    assert_eq!(of(|one| !one["deleted_at"].is_null()), 22);
    assert_eq!(of(|one| one["team"]["name"] == "Dev"), 1);
    office.finish().await;
}

/// Whoever asks chooses `after`, so nothing may depend on it.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_leaves_one_entry_an_hour_wherever_it_begins() {
    let office = Office::new().await;
    office.team_note("Teams", "needle").await;
    let entries = "SELECT count(*) FROM activity WHERE action = 'export_notes'";
    let made_up = format!("/api/notes/export?after={}.0", Uuid::nil());
    let page = office.page(office.ann).await;
    // Also of parts that are asked for at the same time.
    let parts = (0..5).map(|_| page.get(&made_up));
    for reply in futures_util::future::join_all(parts).await {
        assert!(done(reply).to_string().contains("needle"));
    }
    assert_eq!(count(&office.pool, entries).await, 1);

    // More parts than there can be changes in a minute.
    for _ in 0..100 {
        done(page.get(&made_up).await);
    }
    done(page.get("/api/notes/export").await);
    assert_eq!(count(&office.pool, entries).await, 1);
    // Each person has their own.
    let bobs = office.page(office.bob).await;
    done(bobs.get(&made_up).await);
    assert_eq!(count(&office.pool, entries).await, 2);

    // Somebody elsewhere may be somebody else, with a session that is not theirs. All in
    // one network are one, and so are those of whom it is not known.
    for (address, entered) in [
        ("192.0.2.7", 3),
        ("192.0.2.7", 3),
        ("192.0.2.8", 4),
        ("2001:db8:0:1::1", 5),
        ("2001:db8:0:1::2", 5),
        ("2001:db8:0:2::1", 6),
        ("192.0.2.7", 6),
    ] {
        let mut request = page.request(Method::GET, &made_up);
        let peer = Peer(SocketAddr::new(address.parse().unwrap(), 4000));
        request.extensions_mut().unwrap().insert(peer);
        let request = request.body(Body::empty()).unwrap();
        done(common::send(&office.router, request).await);
        assert_eq!(count(&office.pool, entries).await, entered, "{address:?}");
    }
    done(page.get(&made_up).await);
    assert_eq!(count(&office.pool, entries).await, 6);

    let earlier = "UPDATE activity SET at = at - interval '61 minutes' WHERE actor_id = $1";
    run(&office.pool, earlier, office.ann).await;
    done(page.get(&made_up).await);
    assert_eq!(count(&office.pool, entries).await, 7);

    // There is an end to it, which leaves the changes alone.
    let mut state = common::state(office.pool.clone());
    state.activity_limit = Arc::new(ActivityLimit::with_exports(2));
    let page = Client::signed_in(&router(state), &office.pool, office.ann).await;
    for _ in 0..2 {
        done(page.get(&made_up).await);
    }
    for path in [&*made_up, "/api/notes/export"] {
        let reply = page.get(path).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    }
    let new = json!({ "title": "New", "text": "text" });
    done(post(&page, String::new(), new).await);
    office.finish().await;
}

#[tokio::test]
async fn managers_and_admins_see_numbers_and_nothing_of_what_is_there() {
    let office = Office::new().await;
    office.team_note("title-marker", "text-marker needle").await;
    let old = office.team_note("second-marker", "text-marker").await;
    let sql = "UPDATE notes SET created_at = now() - interval '31 days', deleted_at = now()
               WHERE id = $1";
    run(&office.pool, sql, old).await;
    let empty = add_team(&office.pool, "Ops", "ops", None).await;
    let own = json!({ "title": "own-marker", "text": "x", "project": "folder:project-marker" });
    let agent = office.agent(office.zoe).await;
    agent.tool("write_note", own).await.done();

    let numbers = async |user: Uuid| {
        let page = office.page(user).await;
        let reply = page.get("/api/notes/numbers").await;
        assert!(!reply.text().contains("marker"), "{}", reply.text());
        assert!(!reply.text().contains("@example.com"), "{}", reply.text());
        done(reply)
    };
    let today = chrono::Utc::now().date_naive().to_string();
    let devs = numbers(office.mia).await;
    assert_eq!(devs["own"], Value::Null);
    let size = 2 * 512 + "title-markertext-marker needlesecond-markertext-marker".len();
    assert_eq!(
        devs["teams"],
        json!([{
            "id": office.team, "name": "Dev", "notes": 1, "deleted": 1, "bytes": size,
            "published": 1, "changed_on": today,
        }])
    );
    for user in [office.ann, office.zoe] {
        let none = numbers(user).await;
        assert_eq!(none, json!({ "teams": [], "own": null }));
    }
    let all = numbers(office.rita).await;
    assert_eq!(all["teams"].as_array().unwrap().len(), 2);
    assert_eq!(
        all["teams"][1],
        json!({
            "id": empty, "name": "Ops", "notes": 0, "deleted": 0, "bytes": 0, "published": 0,
            "changed_on": null,
        })
    );
    assert_eq!(all["own"]["notes"], 1);
    assert!(all["own"]["bytes"].as_i64().unwrap() > 512);
    office.finish().await;
}

#[tokio::test]
async fn a_team_with_notes_stays_until_an_admin_has_deleted_them_all() {
    let office = Office::new().await;
    let note = office.team_note("title-marker", "text-marker").await;
    run(
        &office.pool,
        "UPDATE notes SET deleted_at = now() WHERE id = $1",
        note,
    )
    .await;
    let own = office.proposal("Own", "stays", None).await;
    let team = format!("/api/teams/{}", office.team);
    let notes = format!("{team}/notes");
    let ritas = office.page(office.rita).await;
    let reply = ritas.send(Method::DELETE, &team, None).await;
    let why = refused(reply, StatusCode::CONFLICT);
    assert_eq!(why, "this team still has 1 note, deleted ones included");

    for user in [office.ann, office.max] {
        let page = office.page(user).await;
        let named = json!({ "name": "Dev" });
        let reply = page.send(Method::DELETE, &notes, Some(named)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    let erase = async |name: &str| {
        let named = json!({ "name": name });
        ritas.send(Method::DELETE, &notes, Some(named)).await
    };
    refused(erase("dev").await, StatusCode::BAD_REQUEST);
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 2);
    assert_eq!(done(erase("Dev").await), json!({ "notes": 1 }));
    let entry: (Option<Uuid>, Value) =
        sqlx::query_as("SELECT target_id, detail FROM activity WHERE action = 'delete_team_notes'")
            .fetch_one(&office.pool)
            .await
            .unwrap();
    assert_eq!(entry, (Some(office.team), json!({ "notes": 1 })));
    let reply = ritas.send(Method::DELETE, &team, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // A proposal for it is an own note again.
    let page = office.page(office.ann).await;
    let read = done(page.get(&format!("/api/notes/{own}")).await);
    assert_eq!(read["proposed_for"], Value::Null);
    assert_eq!(done(page.get("/api/me").await)["proposals"], 0);
    office.finish().await;
}

#[tokio::test]
async fn a_team_has_100_mib_and_a_person_20() {
    let office = Office::new().await;
    let fill =
        "INSERT INTO notes (id, team_id, user_id, title, text, by_agent, created_at, changed_at)
                SELECT gen_random_uuid(), CASE WHEN $2 THEN $1 END, CASE WHEN NOT $2 THEN $1 END,
                    'Note ' || i, repeat('x', 1048576), false, now(), now()
                FROM generate_series(1, $3) i";
    let page = office.page(office.ann).await;
    for (is_team, owner, mib) in [(true, office.team, 100), (false, office.ann, 20)] {
        sqlx::query(fill)
            .bind(owner)
            .bind(is_team)
            .bind(mib)
            .execute(&office.pool)
            .await
            .unwrap();
        let team = is_team.then_some(owner);
        let new = json!({ "title": "New", "text": "text", "team": team });
        let why = refused(post(&page, String::new(), new).await, StatusCode::CONFLICT);
        assert!(why.contains(&format!("{mib} MiB")), "{why}");
        if is_team {
            // It stays with its person.
            let id = office.proposal("Build", "text", None).await;
            let reply = post(&page, format!("/{id}/publish"), office.publishing(1)).await;
            let why = refused(reply, StatusCode::CONFLICT);
            assert!(why.contains("100 MiB"), "{why}");
            assert_eq!(ids(&list(&page, "proposed=yes").await), [id]);
        }
    }
    office.finish().await;
}

#[tokio::test]
async fn what_cannot_be_seen_and_secrets_are_refused_from_people_too() {
    let office = Office::new().await;
    let page = office.page(office.ann).await;
    let id = office.team_note("Title", "text").await;
    let bad = [
        ("a\u{202e}b".to_owned(), "text".to_owned()),
        ("title".into(), "a\u{200b}b".into()),
        ("title".into(), format!("AKIA{}", "ABCDEFGHIJKLMNOP")),
        ("t".repeat(201), "text".into()),
        ("title".into(), "t".repeat(16 * 1024 + 1)),
        (" ".into(), "text".into()),
    ];
    for (title, text) in bad {
        let new = json!({ "title": title, "text": text });
        let why = refused(
            post(&page, String::new(), new).await,
            StatusCode::BAD_REQUEST,
        );
        assert!(!why.contains(&title) || title == " ", "{why}");
        let changed = json!({ "version": 1, "title": title, "text": text });
        refused(
            change(&page, Method::PUT, &format!("/{id}"), changed).await,
            StatusCode::BAD_REQUEST,
        );
    }
    // What JSON makes six times as long still fits.
    let text: String = "\n".repeat(16 * 1024 - 1) + "x";
    let escaped = text.replace('\n', "\\u000a");
    let body = format!(r#"{{"title":"Long","text":"{escaped}"}}"#);
    let new: Value = serde_json::from_str(&body).unwrap();
    done(post(&page, String::new(), new).await);
    assert!(body.len() > 64 * 1024);
    let request = page
        .request(Method::POST, "/api/notes")
        .header("content-type", "application/json")
        .body(body.replace("Long", "Longer").into())
        .unwrap();
    let reply = common::send(&office.router, request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    office.finish().await;
}

/// Somebody else's change is not saved yet as an agent's or a person's comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_and_their_agent_do_not_overwrite_each_other() {
    let office = Office::new().await;
    let agent = office.agent(office.ann).await;
    let id = agent.write("Build", "first").await;
    let page = office.page(office.ann).await;
    let text = json!({ "version": 1, "title": "Build", "text": "the persons" });
    done(change(&page, Method::PUT, &format!("/{id}"), text).await);
    let late = json!({ "id": id, "version": 1, "text": "the agents" });
    agent.tool("write_note", late).await.refused();
    let next = json!({ "id": id, "version": 2, "text": "the agents" });
    agent.tool("write_note", next).await.done();
    let seen = json!({ "version": 2 });
    let reply = change(&page, Method::DELETE, &format!("/{id}"), seen).await;
    refused(reply, StatusCode::CONFLICT);
    office.finish().await;
}

/// While somebody is put out of the team, what they are about to change there waits.
#[tokio::test(flavor = "multi_thread")]
async fn membership_counts_at_the_moment_of_the_change() {
    let office = Office::new().await;
    let id = office.proposal("Build", "text", None).await;
    let mut held = office.pool.begin().await.unwrap();
    sqlx::query("UPDATE teams SET oidc_group = 'others' WHERE id = $1")
        .bind(office.team)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = process_id(&mut held).await;
    let page = office.page(office.ann).await;
    let body = office.publishing(1);
    let publishing =
        tokio::spawn(async move { post(&page, format!("/{id}/publish"), body).await.status });
    wait_for_blocked(&office.pool, holder, 1).await;
    held.commit().await.unwrap();
    assert_eq!(publishing.await.unwrap(), StatusCode::FORBIDDEN);
    let teams = "SELECT count(*) FROM notes WHERE team_id IS NOT NULL";
    assert_eq!(count(&office.pool, teams).await, 0);
    office.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_no_admin_by_then_deletes_nothing() {
    let office = Office::new().await;
    office.team_note("Build", "text").await;
    let page = office.page(office.rita).await;
    let mut held = office.pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET is_admin = false WHERE id = $1")
        .bind(office.rita)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = process_id(&mut held).await;
    let path = format!("/api/teams/{}/notes", office.team);
    let deleting = tokio::spawn(async move {
        let named = json!({ "name": "Dev" });
        page.send(Method::DELETE, &path, Some(named)).await.status
    });
    wait_for_blocked(&office.pool, holder, 1).await;
    held.commit().await.unwrap();
    assert_eq!(deleting.await.unwrap(), StatusCode::FORBIDDEN);
    assert_eq!(count(&office.pool, "SELECT count(*) FROM notes").await, 1);
    office.finish().await;
}

#[tokio::test]
async fn deleted_notes_go_with_their_time() {
    let office = Office::new().await;
    let id = office.team_note("Build", "text").await;
    let page = office.page(office.ann).await;
    let seen = json!({ "version": 1 });
    done(change(&page, Method::DELETE, &format!("/{id}"), seen.clone()).await);
    let later = chrono::Utc::now() + TimeDelta::days(31);
    let gone = triple_c_web::notes::prune(&office.pool, later).await;
    assert_eq!(gone.unwrap(), (0, 1));
    let reply = post(&page, format!("/{id}/restore"), seen).await;
    refused(reply, StatusCode::NOT_FOUND);
    office.finish().await;
}
