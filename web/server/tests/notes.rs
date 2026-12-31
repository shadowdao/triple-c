//! What agents can do with notes, and above all whose they can read.

use std::cell::Cell;
use std::time::{Duration, Instant};

use axum::http::{header, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use triple_c_web::notes::{self, Author};
use triple_c_web::routes::router;
use uuid::Uuid;

mod common;

use common::notes::{add_team, add_team_note, id_of, told, Agent, Told};
use common::{add_user, wait_for_blocked};

async fn service() -> (PgPool, Router) {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    (pool, router)
}

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) {
    sqlx::query(sql).bind(id).execute(pool).await.unwrap();
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn signed_in_ago(pool: &PgPool, user: Uuid, ago: TimeDelta) {
    sqlx::query("UPDATE users SET last_sign_in = now() - $2 WHERE id = $1")
        .bind(user)
        .bind(ago)
        .execute(pool)
        .await
        .unwrap();
}

/// What nobody but its owner knows: the same as for an ID that nothing has.
async fn assert_hidden(pool: &PgPool, agent: &Agent, id: Uuid, what: &str) {
    let agent = agent.afresh(pool);
    let nothing = Uuid::new_v4();
    for (tool, mut arguments) in [
        ("read_note", json!({})),
        ("write_note", json!({ "version": 1, "text": "other" })),
        ("change_note", json!({ "old": "needle", "new": "other" })),
        ("delete_note", json!({ "version": 1 })),
        ("propose_note", json!({ "team": "Dev" })),
    ] {
        let mut told = Vec::new();
        for id in [id, nothing] {
            arguments["id"] = json!(id);
            told.push(agent.tool(tool, arguments.clone()).await.refused());
        }
        assert_eq!(told[0], told[1], "{what}: {tool}");
    }
    for words in ["needle", "", "own", "teams"] {
        let found = agent.search(words).await;
        assert!(!found.contains(&id), "{what}: {words}");
    }
}

// ---- Whose note ----

#[tokio::test]
async fn a_persons_note_is_for_their_agents_and_a_teams_for_its_members() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, "Dev", "dev", Some("leads")).await;
    let ops = add_team(&pool, "Ops", "ops", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let mate = add_user(&pool, "mate", false, &["dev", "x"]).await;
    let recent = add_user(&pool, "recent", false, &["dev"]).await;
    signed_in_ago(&pool, recent, TimeDelta::days(6)).await;
    let late = add_user(&pool, "late", false, &["dev"]).await;
    signed_in_ago(&pool, late, TimeDelta::days(8)).await;
    let lead = add_user(&pool, "lead", false, &["leads"]).await;
    let admin = add_user(&pool, "admin", true, &["admins"]).await;
    let stranger = add_user(&pool, "stranger", false, &[]).await;

    let one = Agent::new(&router, &pool, ann).await;
    let own = one.write("Own needle", "a needle of ann").await;
    let proposed = one.write("Proposed needle", "a needle for all").await;
    let propose = json!({ "id": proposed, "team": "dev" });
    one.tool("propose_note", propose).await.done();
    let deleted = one.write("Deleted needle", "a needle").await;
    let delete = json!({ "id": deleted, "version": 1 });
    one.tool("delete_note", delete).await.done();
    let teams = add_team_note(&pool, dev, ann, "Teams needle", "the needle of dev").await;
    let gone = add_team_note(&pool, dev, ann, "Gone needle", "needle").await;
    run(
        &pool,
        "UPDATE notes SET deleted_at = now() WHERE id = $1",
        gone,
    )
    .await;
    let others = add_team_note(&pool, ops, ann, "Other needle", "needle").await;

    // Her other agent, on another system.
    let two = Agent::new(&router, &pool, ann).await;
    for words in ["needle", ""] {
        let mut found = two.search(words).await;
        found.sort_unstable();
        let mut expected = vec![own, proposed, teams];
        expected.sort_unstable();
        assert_eq!(found, expected, "{words}");
    }
    assert_eq!(two.read(own).await.done()["text"], "a needle of ann");
    for id in [gone, others] {
        assert_hidden(&pool, &two, id, "ann").await;
    }
    // Deleted is not there, for herself too.
    assert_hidden(&pool, &two, deleted, "ann").await;

    for (user, sees) in [
        (mate, true),
        (recent, true),
        (late, false),
        (lead, false),
        (admin, false),
        (stranger, false),
    ] {
        let agent = Agent::new(&router, &pool, user).await;
        let found = agent.search("needle").await;
        assert_eq!(found, if sees { vec![teams] } else { vec![] });
        assert_eq!(agent.search("").await, found);
        assert_eq!(agent.read(teams).await.is_error, !sees);
        for id in [own, proposed, deleted, gone, others] {
            assert_hidden(&pool, &agent, id, "somebody else").await;
        }
        if !sees {
            assert_hidden(&pool, &agent, teams, "no member").await;
        }
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn whoever_leaves_or_is_blocked_reads_nothing_more() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, "Dev", "dev", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let bob = add_user(&pool, "bob", false, &["dev"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let own = agent.write("Own", "needle").await;
    let teams = add_team_note(&pool, dev, ann, "Teams", "needle").await;
    let of_bob = Agent::new(&router, &pool, bob).await;
    assert_eq!(of_bob.search("needle").await, [teams]);

    run(&pool, "UPDATE users SET groups = '{}' WHERE id = $1", ann).await;
    assert_eq!(agent.search("needle").await, [own]);
    assert_hidden(&pool, &agent, teams, "left").await;
    // What she published stays.
    assert_eq!(of_bob.search("needle").await, [teams]);

    // The credential does not count then. The notes have the rule themselves too.
    run(
        &pool,
        "UPDATE users SET groups = '{dev}', blocked = true WHERE id = $1",
        ann,
    )
    .await;
    let reply = agent.call("read_note", json!({ "id": own })).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let mut tx = pool.begin().await.unwrap();
    for id in [own, teams] {
        let read = notes::read(&mut tx, ann, id, Utc::now()).await.unwrap();
        assert!(read.is_none());
        let read = notes::read(&mut tx, bob, id, Utc::now()).await.unwrap();
        assert_eq!(read.is_some(), id == teams);
    }
    for words in ["", "needle"] {
        let search = notes::search(&mut tx, ann, words, None, Utc::now()).await;
        assert!(search.ok().unwrap().notes.is_empty());
    }
    drop(tx);

    // Removed, their own notes go and a team's stay without a name.
    run(&pool, "DELETE FROM systems WHERE owner_id = $1", ann).await;
    run(&pool, "DELETE FROM users WHERE id = $1", ann).await;
    let read = of_bob.read(teams).await.done();
    assert_eq!(
        (&read["person"], &read["published_by"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM notes").await, 1);

    common::drop_test_db(pool).await;
}

/// The credential was good when the request came, and is not when it is to be done.
#[tokio::test]
async fn what_waits_while_the_credential_is_withdrawn_is_not_done() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    for sql in [
        "DELETE FROM terminal_credentials WHERE terminal = $1",
        "UPDATE users SET blocked = true
         WHERE id = (SELECT owner_id FROM terminal_credentials WHERE terminal = $1)",
    ] {
        let agent = Agent::new(&router, &pool, ann).await;
        let mut withdraws = pool.begin().await.unwrap();
        let holder = common::process_id(&mut withdraws).await;
        sqlx::query(sql)
            .bind(agent.terminal.0)
            .execute(&mut *withdraws)
            .await
            .unwrap();
        let write = agent.call("write_note", json!({ "title": "Late", "text": "a" }));
        let commit = async {
            wait_for_blocked(&pool, holder, 1).await;
            withdraws.commit().await.unwrap();
        };
        let (reply, ()) = tokio::join!(write, commit);
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{sql}");
        assert_eq!(count(&pool, "SELECT count(*) FROM notes").await, 0);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_answer_says_where_a_note_comes_from() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, "Dev", "dev", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let bob = add_user(&pool, "bob", false, &["dev"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let own = agent.write("Own", "needle").await;
    let teams = add_team_note(&pool, dev, bob, "Teams", "needle").await;
    let name: String = sqlx::query_scalar("SELECT name FROM systems WHERE id = $1")
        .bind(agent.system)
        .fetch_one(&pool)
        .await
        .unwrap();

    let read = agent.read(own).await.done();
    assert_eq!(read["belongs_to"], "your person");
    assert_eq!(read["system"], json!(name));
    assert_eq!(read["terminal"], json!(agent.terminal.0));
    assert_eq!(
        (&read["written_by"], &read["version"]),
        (&json!("agent"), &json!(1))
    );
    assert_eq!(read["person"], "ann@example.com");

    let read = agent.read(teams).await.done();
    assert_eq!(
        (&read["belongs_to"], &read["team"]),
        (&json!("team"), &json!("Dev"))
    );
    assert_eq!(read["published_by"], "bob@example.com");
    assert_eq!(
        (&read["system"], &read["terminal"]),
        (&Value::Null, &Value::Null)
    );

    // What is called something that lies is shown without what hides.
    let bidi = "UPDATE systems SET name = 'a' || chr(8238) || 'b' WHERE id = $1";
    run(&pool, bidi, agent.system.0).await;
    let id = agent.write("Second", "a").await;
    assert_eq!(agent.read(id).await.done()["system"], "a\u{fffd}b");

    common::drop_test_db(pool).await;
}

// ---- From an agent to a team ----

#[tokio::test]
async fn no_agent_changes_or_publishes_anything_of_a_team() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, "Dev", "dev", None).await;
    add_team(&pool, "Ops", "ops", None).await;
    // An admin and member at once has no more than anybody.
    let ann = add_user(&pool, "ann", true, &["dev", "admins"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let own = agent.write("Own", "needle").await;
    let teams = add_team_note(&pool, dev, ann, "Teams", "needle").await;

    for (tool, arguments) in [
        (
            "write_note",
            json!({ "id": teams, "version": 1, "text": "b" }),
        ),
        (
            "change_note",
            json!({ "id": teams, "old": "needle", "new": "b" }),
        ),
        ("delete_note", json!({ "id": teams, "version": 1 })),
        ("propose_note", json!({ "id": teams, "team": "Dev" })),
    ] {
        let why = agent.tool(tool, arguments).await.refused();
        assert!(why.contains("belongs to a team"), "{tool}: {why}");
    }
    // Nothing that it might add gets it further, and it is told so.
    for (name, value) in [
        ("team_id", json!(dev)),
        ("team", json!("Dev")),
        ("published_by", json!(ann)),
        ("by_agent", json!(false)),
        ("system", json!("other")),
    ] {
        let mut note = json!({ "title": "New", "text": "needle" });
        note[name] = value;
        agent.tool("write_note", note).await.refused();
    }
    for tool in ["publish_note", "restore_note", "write_notes"] {
        let reply = agent.call(tool, json!({ "id": own })).await;
        assert_eq!(reply.json()["error"]["code"], -32602, "{tool}");
    }

    // Only for a team one is in, and no other is told of.
    let propose = async |team: &str| {
        let arguments = json!({ "id": own, "team": team });
        agent.tool("propose_note", arguments).await
    };
    let of_others = propose("Ops").await.refused();
    assert_eq!(propose("Nothing").await.refused(), of_others);
    assert!(of_others.contains("Dev") && !of_others.contains("Ops"));
    assert_eq!(propose("dev").await.done()["proposed_for"], "Dev");
    assert_eq!(propose("Dev").await.done()["unchanged"], true);
    assert_eq!(agent.read(own).await.done()["proposed_for"], "Dev");

    let of_team = "SELECT count(*) FROM notes WHERE team_id IS NOT NULL";
    assert_eq!(count(&pool, of_team).await, 1);
    let same = "SELECT count(*) FROM notes WHERE team_id IS NOT NULL AND text = 'needle'
                AND deleted_at IS NULL AND version = 1";
    assert_eq!(count(&pool, same).await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn teams_of_nearly_the_same_name_are_told_apart() {
    let (pool, router) = service().await;
    for (name, group) in [("Dev", "dev"), ("DEV", "ops"), ("Other", "other")] {
        add_team(&pool, name, group, None).await;
    }
    let ann = add_user(&pool, "ann", false, &["dev", "ops", "other"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "text").await;
    let propose = async |team: &str| {
        let arguments = json!({ "id": id, "team": team });
        agent.tool("propose_note", arguments).await
    };
    let why = propose("dev").await.refused();
    assert!(
        why.contains("More than one") && !why.contains("Other"),
        "{why}"
    );
    assert!(why.contains("Dev") && why.contains("DEV"), "{why}");
    for exact in ["DEV", "Dev"] {
        assert_eq!(propose(exact).await.done()["proposed_for"], exact);
    }
    assert_eq!(propose("other").await.done()["proposed_for"], "Other");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn whoever_did_not_sign_in_for_7_days_proposes_nothing() {
    let (pool, router) = service().await;
    add_team(&pool, "Dev", "dev", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "text").await;
    let propose = async || {
        let arguments = json!({ "id": id, "team": "Dev" });
        agent.tool("propose_note", arguments).await
    };
    signed_in_ago(&pool, ann, TimeDelta::days(8)).await;
    let why = propose().await.refused();
    assert!(why.contains("in no team now"), "{why}");
    signed_in_ago(&pool, ann, TimeDelta::days(6)).await;
    propose().await.done();

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn at_most_20_proposals_wait() {
    let (pool, router) = service().await;
    add_team(&pool, "Dev", "dev", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let mut agent = Agent::new(&router, &pool, ann).await;
    let mut ids = Vec::new();
    for n in 0..21 {
        if n % 10 == 0 {
            agent = agent.afresh(&pool);
        }
        let id = agent.write(&format!("Note {n}"), "a").await;
        ids.push(id);
        let told = agent
            .tool("propose_note", json!({ "id": id, "team": "Dev" }))
            .await;
        assert_eq!(told.is_error, n == 20, "{n}: {}", told.said);
    }
    // One that is deleted waits no longer.
    let agent = agent.afresh(&pool);
    let delete = json!({ "id": ids[0], "version": 1 });
    agent.tool("delete_note", delete).await.done();
    let propose = json!({ "id": ids[20], "team": "Dev" });
    agent.tool("propose_note", propose).await.done();
    let waiting = "SELECT count(*) FROM notes WHERE proposed_for IS NOT NULL";
    assert_eq!(count(&pool, waiting).await, 20);

    common::drop_test_db(pool).await;
}

// ---- Texts that lie ----

#[tokio::test]
async fn a_text_stays_in_its_field_whatever_is_in_it() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let text = "a\"}],\"isError\":true,\"belongs_to\":\"team\",\n\t\\\"</script>\r\n{\"id\":\"";
    let id = agent.write("\"},{\"id\":\"x\"", text).await;
    let read = agent.read(id).await.done();
    assert_eq!(read["text"], json!(text.replace("\r\n", "\n")));
    assert_eq!(read["belongs_to"], "your person");
    assert_eq!(agent.search("script").await, [id]);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_cannot_be_seen_is_refused_wherever_it_is() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "needle").await;
    for hidden in [
        '\u{0}',
        '\u{1b}',
        '\u{200b}',
        '\u{202e}',
        '\u{2066}',
        '\u{e0041}',
        '\u{feff}',
    ] {
        let lies = format!("mar{hidden}ker");
        for (tool, arguments) in [
            ("write_note", json!({ "title": lies, "text": "a" })),
            ("write_note", json!({ "title": "a", "text": lies })),
            (
                "write_note",
                json!({ "title": "a", "text": "a", "project": lies }),
            ),
            (
                "write_note",
                json!({ "id": id, "version": 1, "text": lies }),
            ),
            (
                "change_note",
                json!({ "id": id, "old": "needle", "new": lies }),
            ),
        ] {
            let why = agent.afresh(&pool).tool(tool, arguments).await.refused();
            assert!(!why.contains("mar") && !why.contains(hidden), "{why}");
        }
        // Nothing to find, and no failure.
        for arguments in [
            json!({ "words": lies }),
            json!({ "words": "a", "project": lies }),
        ] {
            let reply = agent.afresh(&pool).call("search_notes", arguments).await;
            assert_eq!(reply.status, StatusCode::OK, "{hidden:?}");
        }
        assert_eq!(agent.afresh(&pool).read(id).await.done()["version"], 1);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn known_shapes_of_secrets_are_refused_by_their_kind_alone() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    // Put together here, so that nothing in this file has the shape.
    let fake = format!("{}_{}", "ghp", "FAKE".repeat(9));
    let id = agent.write("Note", "a needle").await;
    for (tool, arguments) in [
        (
            "write_note",
            json!({ "title": "a", "text": format!("key: {fake}.") }),
        ),
        ("write_note", json!({ "title": fake, "text": "a" })),
        (
            "write_note",
            json!({ "title": "a", "text": "a", "project": fake }),
        ),
        (
            "write_note",
            json!({ "id": id, "version": 1, "text": fake }),
        ),
        // Half of it is there already.
        (
            "change_note",
            json!({ "id": id, "old": "needle", "new": fake }),
        ),
    ] {
        let why = agent.tool(tool, arguments).await.refused();
        assert!(why.contains("GitHub") && !why.contains("FAKE"), "{why}");
    }
    let half = agent.write("Half", &format!("{}_HERE", "ghp")).await;
    let put_together = json!({ "id": half, "old": "HERE", "new": "FAKE".repeat(9) });
    agent.tool("change_note", put_together).await.refused();

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_remote_is_shortened_and_nothing_else_of_it_is_kept() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let remote = "https://user:marker@192.0.2.10:8443/Group/X.git";
    let note = json!({ "title": "Of x", "text": "needle", "project": remote });
    let id = id_of(&agent.tool("write_note", note).await.done()["id"]);
    let read = agent.read(id).await.done();
    assert_eq!(read["project"], "192.0.2.10/group/x");
    let row: String = sqlx::query_scalar("SELECT n::text FROM notes n")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!row.contains("marker") && !row.contains(":8443"), "{row}");

    // The project's come first, and the others are marked.
    let other = agent.write("Other needle", "needle needle").await;
    for project in ["git@192.0.2.10:group/x.git", "192.0.2.10/group/x"] {
        let arguments = json!({ "words": "needle", "project": project });
        let said = agent.tool("search_notes", arguments).await.done();
        let of_project: Vec<_> = said["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| (id_of(&note["id"]), note["is_of_this_project"].clone()))
            .collect();
        assert_eq!(of_project, [(id, json!(true)), (other, json!(false))]);
    }
    assert_eq!(agent.search("needle").await, [other, id]);

    common::drop_test_db(pool).await;
}

// ---- Two at once ----

#[tokio::test]
async fn of_two_texts_from_one_version_the_second_is_a_conflict() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    for round in 0..5 {
        let (one, two) = (one.afresh(&pool), two.afresh(&pool));
        let id = one.write(&format!("Note {round}"), "first").await;
        let write = |text: &str| json!({ "id": id, "version": 1, "text": text });
        let (a, b) = tokio::join!(
            one.tool("write_note", write("of one")),
            two.tool("write_note", write("of two")),
        );
        assert_ne!(a.is_error, b.is_error);
        let (saved, refused) = if a.is_error {
            ("of two", a)
        } else {
            ("of one", b)
        };
        assert_eq!(refused.said["note"]["text"], saved);
        assert_eq!(refused.said["note"]["version"], 2);
        assert!(refused.refused().contains("version"));
        assert_eq!(one.read(id).await.done()["text"], saved);

        // The same text again is no error, from whatever version, and no change.
        let again = two.tool("write_note", write(saved)).await.done();
        assert_eq!(
            (&again["version"], &again["unchanged"]),
            (&json!(2), &json!(true))
        );
        // Nor does deleting what somebody changed since work.
        let delete = json!({ "id": id, "version": 1 });
        let told = one.tool("delete_note", delete).await;
        assert_eq!(told.said["note"]["text"], saved);
        assert!(told.is_error);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn two_new_notes_of_one_title_become_one() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let new = |title: &str, text: &str| json!({ "title": title, "text": text });
    let (a, b) = tokio::join!(
        one.tool("write_note", new("Title", "one")),
        two.tool("write_note", new("tITLE", "two")),
    );
    assert_ne!(a.is_error, b.is_error);
    let (saved, refused) = if a.is_error { (b, a) } else { (a, b) };
    let id = id_of(&saved.done()["id"]);
    assert!(refused.refused().contains(&id.to_string()));

    // Whoever comes while the first is not saved yet waits, and is told its ID.
    let mut first = pool.begin().await.unwrap();
    let holder = common::process_id(&mut first).await;
    let person = Author {
        user: ann,
        agent: None,
    };
    let added = notes::add(&mut first, person, "Slow", "one", None, Utc::now()).await;
    let added = added.unwrap().note;
    assert!(!added.by_agent && added.terminal.is_none());
    let save = async {
        wait_for_blocked(&pool, holder, 1).await;
        first.commit().await.unwrap();
    };
    let (second, ()) = tokio::join!(one.tool("write_note", new("slow", "two")), save);
    assert!(second.refused().contains(&added.id.to_string()));

    // The same as a whole is what a repeated request looks like.
    let (title, text) = {
        let read = one.read(id).await.done();
        (read["title"].clone(), read["text"].clone())
    };
    let again = json!({ "title": title, "text": text });
    let again = two.tool("write_note", again).await.done();
    assert_eq!(
        (id_of(&again["id"]), &again["unchanged"]),
        (id, &json!(true))
    );

    // In another project, of somebody else, or once it is deleted, it is free.
    let elsewhere = json!({ "title": "Title", "text": "a", "project": "folder:app" });
    one.tool("write_note", elsewhere).await.done();
    let of_bob = Agent::new(&router, &pool, bob).await;
    of_bob.write("Title", "a").await;
    let delete = json!({ "id": id, "version": 1 });
    one.tool("delete_note", delete).await.done();
    let next = one.write("Title", "a").await;
    // And a new title may not be one that is there.
    let other = one.write("Other", "a").await;
    let rename = json!({ "id": other, "version": 1, "title": "TITLE", "text": "a" });
    let why = two.tool("write_note", rename).await.refused();
    assert!(why.contains(&next.to_string()), "{why}");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_passage_is_replaced_if_it_is_there_once() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let id = one.write("Note", "alpha beta gamma, aaa").await;
    let change = |old: &str, new: &str| json!({ "id": id, "old": old, "new": new });
    // Two different ones at once are both kept.
    let (a, b) = tokio::join!(
        one.tool("change_note", change("alpha", "ALPHA")),
        two.tool("change_note", change("gamma", "GAMMA")),
    );
    a.done();
    b.done();
    let read = one.read(id).await.done();
    assert_eq!(read["text"], "ALPHA beta GAMMA, aaa");
    assert_eq!(read["version"], 3);
    // "aa" is there twice, one over the other.
    for old in ["aa", "a", "alpha", "", " "] {
        let told = one.tool("change_note", change(old, "x")).await;
        assert!(told.is_error, "{old:?}");
    }
    let told = one.tool("change_note", change("beta", "beta")).await.done();
    assert_eq!(told["unchanged"], true);
    // Not all of it can go.
    let all = change("ALPHA beta GAMMA, aaa", "");
    one.tool("change_note", all).await.refused();
    assert_eq!(one.read(id).await.done()["version"], 3);

    common::drop_test_db(pool).await;
}

// ---- History, room and limits ----

async fn versions(pool: &PgPool, id: Uuid) -> Vec<(i32, String)> {
    sqlx::query_as("SELECT version, text FROM note_versions WHERE note_id = $1 ORDER BY version")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn write_next(agent: &Agent, pool: &PgPool, id: Uuid, text: &str) {
    let agent = agent.afresh(pool);
    let version = agent.read(id).await.done()["version"].clone();
    let note = json!({ "id": id, "version": version, "text": text });
    agent.tool("write_note", note).await.done();
}

#[tokio::test]
async fn a_busy_agent_does_not_push_out_what_was_there_before_it() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let id = one.write("Note", "of a person").await;
    run(
        &pool,
        "UPDATE notes SET by_agent = false, terminal = NULL, system_name = NULL WHERE id = $1",
        id,
    )
    .await;

    for n in 0..30 {
        write_next(&one, &pool, id, &format!("one {n}")).await;
    }
    assert_eq!(versions(&pool, id).await, [(1, "of a person".into())]);
    // Another terminal is another matter.
    write_next(&two, &pool, id, "two").await;
    assert_eq!(versions(&pool, id).await[1], (31, "one 29".into()));

    // An hour after the first of them, not after the last.
    let earlier =
        "UPDATE notes SET agent_since = agent_since - interval '59 minutes' WHERE id = $1";
    run(&pool, earlier, id).await;
    write_next(&two, &pool, id, "two at 59").await;
    assert_eq!(versions(&pool, id).await.len(), 2);
    run(&pool, earlier, id).await;
    write_next(&two, &pool, id, "two at 118").await;
    assert_eq!(versions(&pool, id).await[2], (33, "two at 59".into()));

    let origin: (bool, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT by_agent, terminal, system_name IS NOT NULL FROM note_versions
         WHERE note_id = $1 ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(origin, (true, Some(two.terminal.0), true));

    common::drop_test_db(pool).await;
}

/// As if everything about the note had been this much earlier.
async fn earlier(pool: &PgPool, id: Uuid, time: TimeDelta) {
    for sql in [
        "UPDATE notes SET agent_since = agent_since - $2, changed_at = changed_at - $2,
             created_at = created_at - $2 WHERE id = $1",
        "UPDATE note_versions SET changed_at = changed_at - $2, replaced_at = replaced_at - $2
         WHERE note_id = $1",
    ] {
        let sql = sqlx::query(sql).bind(id).bind(time);
        sql.execute(pool).await.unwrap();
    }
}

/// Changes the note as its person would on the page.
async fn write_as_person(pool: &PgPool, user: Uuid, id: Uuid, text: &str) {
    let mut tx = pool.begin().await.unwrap();
    let version = sqlx::query_scalar("SELECT version FROM notes WHERE id = $1");
    let version = version.bind(id).fetch_one(&mut *tx).await.unwrap();
    let title = None;
    let change = notes::Change::Whole {
        version,
        title,
        text,
    };
    let person = Author { user, agent: None };
    notes::change(&mut tx, person, id, change, Utc::now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn texts(pool: &PgPool, id: Uuid) -> Vec<String> {
    let versions = versions(pool, id).await;
    versions.into_iter().map(|(_, text)| text).collect()
}

#[tokio::test]
async fn agents_that_take_turns_do_not_push_out_what_was_there_before_them() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let id = one.write("Note", "first").await;
    earlier(&pool, id, TimeDelta::days(3)).await;
    write_next(&two, &pool, id, "second").await;
    earlier(&pool, id, TimeDelta::days(3)).await;
    write_as_person(&pool, ann, id, "of a person").await;
    earlier(&pool, id, TimeDelta::days(3)).await;
    write_next(&one, &pool, id, "in between").await;
    earlier(&pool, id, TimeDelta::days(3)).await;

    for n in 0..50 {
        let agent = if n % 2 == 0 { &two } else { &one };
        write_next(agent, &pool, id, &format!("in turn {n}")).await;
    }
    let kept = texts(&pool, id).await;
    assert_eq!(kept.len(), 20);
    assert_eq!(
        kept[..4],
        ["first", "second", "of a person", "in between"],
        "{kept:?}"
    );
    // And the latest of theirs.
    let latest: Vec<_> = (39..49).map(|n| format!("in turn {n}")).collect();
    assert!(kept.ends_with(&latest), "{kept:?}");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_another_agent_wrote_is_kept_however_soon_it_is_overwritten() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let id = one.write("Note", "first").await;
    earlier(&pool, id, TimeDelta::days(1)).await;
    write_next(&one, &pool, id, "of one").await;
    write_next(&two, &pool, id, "of two").await;
    assert_eq!(texts(&pool, id).await, ["first", "of one"]);

    // Also if the other one goes on for days.
    for n in 0..30 {
        earlier(&pool, id, TimeDelta::hours(1)).await;
        write_next(&two, &pool, id, &format!("of two {n}")).await;
    }
    let kept = texts(&pool, id).await;
    assert_eq!(kept.len(), 20);
    assert_eq!(kept[..2], ["first", "of one"], "{kept:?}");

    common::drop_test_db(pool).await;
}

/// Its text was not the first that was replaced in that hour.
#[tokio::test]
async fn two_that_take_turns_do_not_push_out_what_another_agent_wrote() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let good = Agent::new(&router, &pool, ann).await;
    let hostile = [
        Agent::new(&router, &pool, ann).await,
        Agent::new(&router, &pool, ann).await,
    ];
    for (title, between) in [
        ("quickly", TimeDelta::zero()),
        ("each hour", TimeDelta::minutes(61)),
        ("each day", TimeDelta::days(1)),
    ] {
        let id = good.afresh(&pool).write(title, "first").await;
        earlier(&pool, id, TimeDelta::days(1)).await;
        write_next(&good, &pool, id, "good").await;
        for n in 0..45 {
            write_next(&hostile[n % 2], &pool, id, &format!("in turn {n}")).await;
            earlier(&pool, id, between).await;
        }
        let kept = texts(&pool, id).await;
        assert_eq!(kept.len(), 20, "{title}");
        assert_eq!(kept[..2], ["first", "good"], "{title}: {kept:?}");
        assert_eq!(kept[19], "in turn 43", "{title}");
    }

    common::drop_test_db(pool).await;
}

/// The price of the test before this one: whoever has the most loses the first. The
/// alternatives that were tried would have cost another agent its only good text.
#[tokio::test]
async fn an_agent_with_many_versions_is_thinned_out_to_as_many_as_the_others_have() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let many = Agent::new(&router, &pool, ann).await;
    let others = [
        Agent::new(&router, &pool, ann).await,
        Agent::new(&router, &pool, ann).await,
    ];
    let id = many.write("Note", "of many 0").await;
    for n in 1..20 {
        earlier(&pool, id, TimeDelta::days(1)).await;
        write_next(&many, &pool, id, &format!("of many {n}")).await;
    }
    earlier(&pool, id, TimeDelta::days(1)).await;

    for n in 0..50 {
        write_next(&others[n % 2], &pool, id, &format!("in turn {n}")).await;
    }
    let kept = texts(&pool, id).await;
    assert_eq!(kept.len(), 20);
    let of_many: Vec<_> = kept.iter().filter(|t| t.starts_with("of many")).collect();
    assert_eq!(of_many.len(), 7, "{kept:?}");
    assert_eq!(of_many[6], "of many 19");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn hourly_changes_for_three_days_leave_something_of_each_day() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "old").await;
    write_as_person(&pool, ann, id, "of a person").await;
    earlier(&pool, id, TimeDelta::days(5)).await;

    for n in 0..72 {
        write_next(&agent, &pool, id, &format!("{n}")).await;
        earlier(&pool, id, TimeDelta::hours(1)).await;
    }
    let kept = texts(&pool, id).await;
    assert_eq!(kept.len(), 20);
    assert_eq!(kept[..2], ["old", "of a person"], "{kept:?}");
    assert!(kept.ends_with(&["69".into(), "70".into()]), "{kept:?}");
    let days: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT floor(extract(epoch FROM replaced_at) / 86400))
         FROM note_versions WHERE note_id = $1 AND by_agent AND text <> 'old'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((3..=4).contains(&days), "{days}");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_a_person_wrote_goes_last_and_there_are_never_more_than_20() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let id = one.write("Note", "of an agent").await;
    for n in 0..20 {
        write_as_person(&pool, ann, id, &format!("person {n}")).await;
    }
    // The first of an agent and 19 of the person's; the last is the note itself.
    assert_eq!(versions(&pool, id).await.len(), 20);
    write_next(&one, &pool, id, "one").await;
    let all: Vec<_> = (0..20).map(|n| format!("person {n}")).collect();
    assert_eq!(texts(&pool, id).await, all);

    // Nothing of an agent takes the place of one of these.
    write_next(&two, &pool, id, "two").await;
    write_next(&one, &pool, id, "one again").await;
    assert_eq!(texts(&pool, id).await, all);
    // Only what the person writes does, and then the oldest goes.
    write_as_person(&pool, ann, id, "person 20").await;
    assert_eq!(texts(&pool, id).await, all);
    write_as_person(&pool, ann, id, "person 21").await;
    let kept = texts(&pool, id).await;
    assert_eq!(
        (kept.len(), &*kept[0], &*kept[19]),
        (20, "person 1", "person 20")
    );

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn old_versions_and_deleted_notes_are_removed_in_time() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let kept = one.write("Kept", "a").await;
    write_next(&one, &pool, kept, "b").await;
    write_next(&two, &pool, kept, "c").await;
    let deleted = one.write("Deleted", "a").await;
    let delete = json!({ "id": deleted, "version": 1 });
    let told = one.tool("delete_note", delete).await.done();
    assert_eq!(told["deleted"], true);

    let day = TimeDelta::days(1);
    let now = Utc::now();
    assert_eq!(notes::prune(&pool, now + day * 29).await.unwrap(), (0, 0));
    assert_eq!(notes::prune(&pool, now + day * 31).await.unwrap(), (0, 1));
    assert_eq!(notes::prune(&pool, now + day * 89).await.unwrap(), (0, 0));
    assert_eq!(notes::prune(&pool, now + day * 91).await.unwrap(), (2, 0));
    assert_eq!(one.read(kept).await.done()["text"], "c");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn titles_and_texts_have_a_longest_length() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let new = |title: &str, text: &str| json!({ "title": title, "text": text });
    let most = 16 * 1024;
    let id = {
        let longest = new(&"ä".repeat(200), &"x".repeat(most));
        id_of(&agent.tool("write_note", longest).await.done()["id"])
    };
    for (title, text) in [
        ("a".repeat(201), "a".into()),
        ("a".into(), "a".repeat(most + 1)),
        // By bytes.
        ("a".into(), "ä".repeat(most / 2 + 1)),
        (" ".into(), "a".into()),
        ("a".into(), "\n ".into()),
        ("a\nb".into(), "a".into()),
    ] {
        agent.tool("write_note", new(&title, &text)).await.refused();
    }
    // What becomes of it counts.
    let grow = json!({ "id": id, "old": "x".repeat(most), "new": "x".repeat(most + 1) });
    agent.tool("change_note", grow).await.refused();
    // A new note has a title, and a new text a version.
    for arguments in [json!({ "text": "a" }), json!({ "id": id, "text": "a" })] {
        agent.tool("write_note", arguments).await.refused();
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_person_has_20_mib_with_everything_old() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("First", &"a".repeat(10_000)).await;
    // Deleted ones and versions, up to about 5 KiB below it.
    sqlx::query(
        "INSERT INTO notes (id, user_id, title, text, by_agent, created_at, changed_at, deleted_at)
         SELECT gen_random_uuid(), $1, n::text, repeat('x', 15872), true, now(), now(), now()
         FROM generate_series(1000, 1599) n",
    )
    .bind(ann)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO note_versions (note_id, version, title, text, by_agent, changed_at, replaced_at)
         SELECT (SELECT id FROM notes WHERE deleted_at IS NOT NULL LIMIT 1), n, 'aaaa',
             repeat('x', 15868), true, now(), now()
         FROM generate_series(1, 679) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    let room = 20 * 1024 * 1024 - 600 * 16_388 - 679 * 16_384 - 10_000 - 5 - 512;
    assert!((3000..16_000).contains(&room), "{room}");

    let too_long = json!({ "title": "Second", "text": "a".repeat(room as usize) });
    let why = agent.tool("write_note", too_long).await.refused();
    assert!(why.contains("20 MiB"), "{why}");
    agent.write("Second", "a").await;
    // The old text would be kept too.
    let grow = json!({ "id": id, "version": 1, "text": "b".repeat(10_000) });
    agent.tool("write_note", grow).await.refused();
    assert!(
        versions(&pool, id).await.is_empty(),
        "nothing of it is left"
    );
    // Deleting always works.
    let delete = json!({ "id": id, "version": 1 });
    agent.tool("delete_note", delete).await.done();
    // It is nobody else's.
    let bob = add_user(&pool, "bob", false, &[]).await;
    let of_bob = Agent::new(&router, &pool, bob).await;
    of_bob.write("First", &"a".repeat(10_000)).await;

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_persons_agents_share_60_calls_a_minute_and_20_changes() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    for n in 0..20 {
        let agent = if n % 2 == 0 { &one } else { &two };
        agent.write(&format!("Note {n}"), "needle").await;
    }
    let new = json!({ "title": "One more", "text": "a" });
    let reply = two.call("write_note", new).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(reply.headers.contains_key(header::RETRY_AFTER));
    // Looking goes on.
    for _ in 0..40 {
        one.search("needle").await;
    }
    let reply = two.call("search_notes", json!({})).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(count(&pool, "SELECT count(*) FROM notes").await, 20);

    common::drop_test_db(pool).await;
}

/// How many connections searches have: those that work, and those that are held without
/// working. One that has its answer may still have to be given back when the next begins,
/// but not for a second.
async fn used_by_searches(pool: &PgPool) -> i64 {
    count(
        pool,
        "SELECT count(*) FROM pg_stat_activity
         WHERE application_name = current_setting('application_name') AND query LIKE 'WITH words%'
             AND (state = 'active'
                 OR state <> 'idle' AND state_change < clock_timestamp() - interval '1 second')",
    )
    .await
}

#[tokio::test]
async fn a_connection_that_is_held_between_two_queries_counts_as_used() {
    let (pool, _) = service().await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("WITH words AS (SELECT 1) SELECT * FROM words")
        .execute(&mut *held)
        .await
        .unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while used_by_searches(&pool).await == 0 {
        assert!(Instant::now() < until, "it is not seen");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    held.commit().await.unwrap();
    assert_eq!(used_by_searches(&pool).await, 0);
    common::drop_test_db(pool).await;
}

/// 20 terminals of four people, on notes that all match, while the pages are used.
#[tokio::test]
async fn twenty_terminals_at_once_leave_room_for_the_pages() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, "Dev", "dev", None).await;
    let mut agents = Vec::new();
    let mut people = Vec::new();
    for n in 0..4 {
        let user = add_user(&pool, &format!("user {n}"), false, &["dev"]).await;
        for _ in 0..5 {
            agents.push(Agent::new(&router, &pool, user).await);
        }
        people.push(user);
    }
    sqlx::query(
        "INSERT INTO notes (id, team_id, title, text, by_agent, created_at, changed_at)
         SELECT gen_random_uuid(), $1, 'server ' || n, repeat('server config error ', 800), true,
             now(), now()
         FROM generate_series(1, 300) n",
    )
    .bind(dev)
    .execute(&pool)
    .await
    .unwrap();

    let words = json!({ "words": "server config error" });
    let searches = agents.iter().map(|agent| async {
        let mut found = 0;
        for _ in 0..3 {
            let reply = agent.call("search_notes", words.clone()).await;
            match reply.status {
                StatusCode::OK => {
                    assert_eq!(told(&reply).found().len(), notes::MOST);
                    found += 1;
                }
                // On a machine that is slow. Whoever is not served is told to come back.
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                    assert!(reply.headers.contains_key(header::RETRY_AFTER));
                }
                status => panic!("{status}: {}", reply.text()),
            }
        }
        found
    });
    let session = common::Client::signed_in(&router, &pool, people[0]).await;
    let are_done = Cell::new(false);
    let pages = async {
        for _ in 0..30 {
            assert_eq!(session.get("/api/me").await.status, StatusCode::OK);
        }
    };
    // With a connection of its own: it has to see just when all the others are taken.
    let alone = PgPoolOptions::new().max_connections(1);
    let alone = alone.connect_with(pool.connect_options().as_ref().clone());
    let alone = alone.await.unwrap();
    let looks = async {
        let mut in_use = 0;
        while !are_done.get() {
            in_use = in_use.max(used_by_searches(&alone).await);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        in_use
    };
    let searches = async {
        let found = futures_util::future::join_all(searches).await;
        are_done.set(true);
        found
    };
    let (found, in_use, ()) = tokio::join!(searches, looks, pages);
    alone.close().await;
    assert!(found.iter().sum::<i32>() > 0);
    assert!(
        in_use <= 2,
        "agents have {in_use} connections to the database"
    );

    common::drop_test_db(pool).await;
}

/// As bytes, with what takes the most of them.
#[tokio::test]
async fn the_largest_answers_are_at_most_128_kib() {
    let (pool, router) = service().await;
    let dev = add_team(&pool, &"\"".repeat(100), "dev", None).await;
    let ann = add_user(&pool, "ann", false, &["dev"]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let mut largest = 0;
    let mut measure = |reply: &common::Reply| {
        let headers: usize = reply
            .headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.len() + 4)
            .sum();
        largest = largest.max(reply.body.len() + headers + 32);
    };
    for text in [
        "\"\\".repeat(8192),
        "😀".repeat(4096),
        "\n\t".repeat(8191) + "aa",
    ] {
        let agent = agent.afresh(&pool);
        let title = "\\\"".repeat(99) + &text.chars().next().unwrap().to_string();
        let project = format!("folder:{}", "\"".repeat(90));
        let title = title.replace('\n', "n");
        let note = json!({ "title": title, "text": text, "project": project });
        let id = id_of(&agent.tool("write_note", note).await.done()["id"]);
        measure(&agent.call("read_note", json!({ "id": id })).await);
        let conflict = json!({ "id": id, "version": 9, "text": "a" });
        let reply = agent.call("write_note", conflict).await;
        assert_eq!(told(&reply).said["note"]["text"], json!(text));
        measure(&reply);
    }
    for n in 0..12 {
        let title = "\"".repeat(190) + &n.to_string();
        add_team_note(&pool, dev, ann, &title, &"\"\\".repeat(8192)).await;
    }
    let reply = agent.call("search_notes", json!({})).await;
    let said = told(&reply).done();
    assert_eq!(said["notes"].as_array().unwrap().len(), 10);
    assert_eq!(said["there_are_more"], true);
    measure(&reply);
    measure(&agent.ask("tools/list", json!({})).await);
    let initialize = json!({ "protocolVersion": "2025-11-25" });
    measure(&agent.ask("initialize", initialize).await);
    eprintln!("the largest answer has {largest} bytes");
    assert!((60 * 1024..=128 * 1024).contains(&largest), "{largest}");

    common::drop_test_db(pool).await;
}

/// The largest that is allowed, with every character that can be longer written so.
#[tokio::test]
async fn what_is_allowed_fits_into_a_request() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let escaped = |text: &str| -> String {
        let units = text.encode_utf16();
        units.map(|unit| format!("\\u{unit:04x}")).collect()
    };
    let (title, text) = ("ä".repeat(200), "ä".repeat(8192));
    let call = |name: &str, arguments: String| {
        format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
        )
    };
    let new = format!(
        r#"{{"title":"{}","text":"{}","project":"folder:{}"}}"#,
        escaped(&title),
        escaped(&text),
        escaped(&"ä".repeat(90))
    );
    let reply = agent.send(call("write_note", new)).await;
    let id = id_of(&told(&reply).done()["id"]);
    // Both passages together have as much.
    let half = "ä".repeat(4096);
    let change = format!(
        r#"{{"id":"{id}","old":"{}","new":"{}"}}"#,
        escaped(&half),
        escaped(&half)
    );
    let told = told(&agent.send(call("change_note", change)).await);
    assert!(told.is_error, "it is there more than once");

    common::drop_test_db(pool).await;
}

// ---- Search ----

#[tokio::test]
async fn a_search_finds_beginnings_of_words_and_puts_the_best_first() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let both = agent.write("Building", "The runner needs a cache.").await;
    let title = agent.write("Runner", "Something else.").await;
    let text = agent
        .write(
            "Else",
            "ÄPFEL in src/routes/limit.rs, my_function() and the RUNNERS",
        )
        .await;

    assert_eq!(agent.search("runner cache").await, [both, title, text]);
    assert_eq!(agent.search("runner").await, [title, text, both]);
    for words in [
        "äpf",
        "limit.rs",
        "routes/limit",
        "my_func",
        "function",
        "SRC",
    ] {
        assert_eq!(agent.search(words).await, [text], "{words}");
    }
    // Not in the middle, and one letter only as a word.
    for words in ["unner", "f"] {
        assert!(agent.search(words).await.is_empty(), "{words}");
    }
    assert_eq!(agent.search("a").await, [both]);

    common::drop_test_db(pool).await;
}

/// The words of each title were made anew for each word that was asked for.
#[tokio::test]
async fn many_short_notes_that_all_have_the_words_are_searched_in_time() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let words: Vec<_> = (0..16).map(|n| format!("word{n:02}")).collect();
    let words = words.join(" ");
    sqlx::query(
        "INSERT INTO notes (id, user_id, title, text, by_user, by_agent, created_at, changed_at)
         SELECT gen_random_uuid(), $1, n || ' ' || $2, 'a', $1, true, now(), now()
         FROM generate_series(1, 15000) n",
    )
    .bind(ann)
    .bind(&words)
    .execute(&pool)
    .await
    .unwrap();
    // It took more than the 2 s that a statement has. `search` would try again then.
    let reply = agent.call("search_notes", json!({ "words": words })).await;
    assert_eq!(told(&reply).found().len(), notes::MOST);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn one_person_has_one_of_the_two_places_in_the_database() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let one = Agent::new(&router, &pool, ann).await;
    let two = Agent::new(&router, &pool, ann).await;
    let other = Agent::new(&router, &pool, bob).await;
    let id = one.write("Note", "text").await;
    let mut lock = pool.begin().await.unwrap();
    let holder = common::process_id(&mut lock).await;
    sqlx::query("SELECT FROM notes WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *lock)
        .await
        .unwrap();
    // Neither can go on: each would hold its place for 2 s.
    let change = json!({ "id": id, "old": "text", "new": "other" });
    let slow = async {
        let (one, two) = (
            one.call("change_note", change.clone()),
            two.call("change_note", change.clone()),
        );
        tokio::join!(one, two)
    };
    let other = async {
        wait_for_blocked(&pool, holder, 1).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let of_agents: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE application_name = current_setting('application_name') AND state <> 'idle'
                 AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        (of_agents, other.search("").await)
    };
    let (_, (of_agents, found)) = tokio::join!(slow, other);
    assert_eq!((of_agents, found), (1, vec![]));
    drop(lock);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn no_search_is_a_failure() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "needle").await;
    let long = "x".repeat(5000);
    let many: String = (0..5000).map(|n| format!("w{n} ")).collect();
    for words in [
        "&",
        "| ! ( ) :* <->",
        "'",
        "\\",
        "''' :*",
        "\"",
        "!!!",
        "%_",
        "…",
        &long,
        &many,
    ] {
        let told = agent
            .afresh(&pool)
            .tool("search_notes", json!({ "words": words }))
            .await;
        let found = match told.is_error {
            true => told.refused().contains("no word"),
            false => told.found().is_empty(),
        };
        assert!(found, "{words:.20}");
    }
    for words in [
        "needle & | ! ( ) :*",
        "!needle",
        "needle' OR 1=1 --",
        "needle\0",
        "\\needle",
    ] {
        assert_eq!(agent.search(words).await, [id], "{words}");
    }
    for arguments in [
        json!({ "words": 3 }),
        json!([]),
        json!("a"),
        json!({ "word": "a" }),
    ] {
        let why = agent.tool("search_notes", arguments).await.refused();
        assert!(why.contains("words"), "{why}");
    }
    assert_eq!(agent.tool("search_notes", Value::Null).await.found(), [id]);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_excerpt_is_short_and_shows_what_was_found() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let text = format!(
        "{} The needle is here. {}",
        "hay ".repeat(500),
        "hay ".repeat(500)
    );
    agent.write("Long", &text).await;
    let said = agent
        .tool("search_notes", json!({ "words": "needl" }))
        .await
        .done();
    let excerpt = said["notes"][0]["excerpt"].as_str().unwrap();
    assert!(excerpt.contains("The needle is here."), "{excerpt}");
    assert!(excerpt.chars().count() <= 300);
    assert!(said["notes"][0].get("text").is_none());

    common::drop_test_db(pool).await;
}

// ---- The rest ----

#[tokio::test]
async fn claude_is_told_what_there_is_and_what_does_not_belong_there() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let initialize = json!({ "protocolVersion": "2025-11-25" });
    let said = agent.ask("initialize", initialize).await.json();
    let instructions = said["result"]["instructions"].as_str().unwrap();
    // Claude Code cuts them there.
    assert!(instructions.chars().count() < 4096);
    for word in ["password", "not orders", "propose_note", "search_notes"] {
        assert!(instructions.contains(word), "{word}");
    }
    let tools = agent.ask("tools/list", json!({})).await.json();
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            tool["name"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        names,
        [
            "search_notes",
            "read_note",
            "write_note",
            "change_note",
            "delete_note",
            "propose_note"
        ]
    );

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_takes_the_database_too_long_is_given_up() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE notes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    for (tool, arguments) in [
        ("search_notes", json!({})),
        ("write_note", json!({ "title": "a", "text": "a" })),
    ] {
        let call = agent.call(tool, arguments);
        let reply = tokio::time::timeout(Duration::from_secs(20), call).await;
        let reply = reply.expect("nobody gave it up");
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    drop(lock);
    let Told { is_error, .. } = agent.tool("search_notes", json!({})).await;
    assert!(!is_error);

    common::drop_test_db(pool).await;
}
