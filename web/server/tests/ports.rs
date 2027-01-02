//! Ports of systems with addresses of their own: who gets one, and who is let in there.

use std::cell::Cell;
use std::collections::HashSet;
use std::time::Duration;

use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use futures_util::future::join_all;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgPool};
use triple_c_web::hosts::PortName;
use triple_c_web::ports::{Admitted, AskedHash, Code, HeldBack, NotAdmitted};
use triple_c_web::systems;
use url::Url;
use uuid::Uuid;

mod common;

use common::machine::soon;
use common::ports::*;
use common::{add_user, process_id, wait_for_blocked, Client, Reply, ORIGIN};

/// What somebody who was let in gets, as long as nothing is passed on.
const IN: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const OUT: StatusCode = StatusCode::UNAUTHORIZED;
const DONE: StatusCode = StatusCode::NO_CONTENT;
const LIMITED: StatusCode = StatusCode::TOO_MANY_REQUESTS;
/// The name of no port.
const NOWHERE: &str = "abcdefghijklmnopqrstuvw234";
const TOKEN: &str = "not-a-real-token-00000000000000000000000000";

/// A wrong cookie or code, another one for each `number`.
fn wrong(number: usize) -> String {
    format!("{number:0>43}")
}

/// Lets time pass for what the service remembers.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

const TEN_SECONDS: Duration = Duration::from_secs(10);

async fn run(pool: &PgPool, sql: &'static str) {
    sqlx::query(sql).execute(pool).await.unwrap();
}

/// That it is not just the database that did not answer.
fn is_let_in(reply: &Reply) -> bool {
    reply.status == IN && reply.text().contains("not connected")
}

#[tokio::test]
async fn a_port_gets_an_address_once() {
    let world = World::new().await;
    let made = world.try_open(3000).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let shown = made.json();
    let name = shown["name"].as_str().unwrap().to_owned();
    assert!(PortName::parse(&name).is_some());
    let address = format!("https://{name}.example.com");
    let since = shown["since"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(since).is_ok());
    let expected = json!({ "port": 3000, "address": address, "name": name, "since": since });
    assert_eq!(shown, expected);

    let again = world.try_open(3000).await;
    assert_eq!((again.status, again.json()), (StatusCode::OK, shown));
    assert_ne!(world.open(3001).await, name);
    let browser = world.let_in(&name).await;
    assert!(is_let_in(&browser.asks(&name, "/", "document").await));

    world.close(3000).await;
    assert_eq!(browser.file(&name).await, OUT);
    let path = format!("{}/3000", world.path());
    let reply = world.client.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let anew = world.open(3000).await;
    assert_ne!(anew, name);
    assert_eq!(browser.file(&name).await, OUT);
    assert_eq!(browser.file(&anew).await, OUT);
    world.finish().await;
}

#[tokio::test]
async fn a_system_has_20_ports_at_most() {
    let world = World::new().await;
    // Those of another system count for that one.
    let other = common::enrol::add_system(&world.pool, world.ann, "other").await;
    add_used_port(&world.pool, world.ann, other).await;
    // More bodies at once than this are too many for one person.
    let mut all = join_all((0..12).map(|number| world.try_open(3000 + number))).await;
    all.extend(join_all((12..25).map(|number| world.try_open(3000 + number))).await);
    let of = |status| all.iter().filter(|reply| reply.status == status).count();
    let counts = (of(StatusCode::CREATED), of(StatusCode::CONFLICT));
    let others = all
        .iter()
        .find(|reply| ![201, 409].contains(&reply.status.as_u16()));
    assert_eq!(others.map(|reply| reply.text().to_owned()), None);
    assert_eq!(counts, (20, 5));
    let refused = all
        .iter()
        .find(|reply| reply.status == StatusCode::CONFLICT);
    assert!(refused.unwrap().text().contains("remove one of them first"));
    // What is there already is still found, and one that goes makes room.
    let open = (3000..3025).find(|port| all[usize::from(port - 3000)].status.is_success());
    let open = open.unwrap();
    assert_eq!(world.try_open(open).await.status, StatusCode::OK);
    assert_eq!(world.try_open(4000).await.status, StatusCode::CONFLICT);
    world.finish().await;
}

#[tokio::test]
async fn a_closed_port_makes_room() {
    let world = World::new().await;
    sqlx::query(
        "INSERT INTO ports (id, name, system_id, owner_id, port)
         SELECT gen_random_uuid(), 'aaaaaaaaaaaaaaaaaaaaaaaa' || chr(96 + n) || 'a', $1, $2, 3000 + n
         FROM generate_series(1, 20) n",
    )
    .bind(world.system)
    .bind(world.ann)
    .execute(&world.pool)
    .await
    .unwrap();
    assert_eq!(world.try_open(4000).await.status, StatusCode::CONFLICT);
    world.close(3001).await;
    assert_eq!(world.try_open(4000).await.status, StatusCode::CREATED);
    world.finish().await;
}

#[tokio::test]
async fn the_agents_port_is_never_opened() {
    let world = World::new().await;
    for port in [json!(0), json!(47900), json!(65536), json!(-1), json!("80")] {
        let body = Some(json!({ "port": port }));
        let reply = world.client.send(Method::POST, &world.path(), body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{port}");
    }
    for port in [1, 65535] {
        assert_eq!(world.try_open(port).await.status, StatusCode::CREATED);
    }
    world.finish().await;
}

#[tokio::test]
async fn a_system_that_is_being_deleted_gets_no_address() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    sqlx::query(
        "INSERT INTO jobs (id, system_id, system_label, kind, actor_label, data)
         VALUES (gen_random_uuid(), $1, 'box', 'delete', 'x', '{}')",
    )
    .bind(world.system)
    .execute(&world.pool)
    .await
    .unwrap();
    assert_eq!(world.try_open(3001).await.status, StatusCode::CONFLICT);
    let reply = ask_to_enter(&world.client, &name, &hash, "/").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    world.finish().await;
}

#[tokio::test]
async fn a_code_is_good_once_for_a_minute_and_at_its_own_address() {
    let world = World::new().await;
    let (name, other) = (world.open(3000).await, world.open(3001).await);
    let mut browser = world.browser();
    let hash = browser.begins(&name).await;
    let new_code = async || code(&world.client, &name, &hash).await;
    let is_refused = |reply: &Reply, case: &str| {
        assert_eq!(reply.status, OUT, "{case}");
        assert!(!reply.headers.contains_key(header::SET_COOKIE), "{case}");
    };

    let once = new_code().await;
    assert_eq!(browser.enters(&name, &once).await.status, DONE);
    is_refused(&browser.enters(&name, &once).await, "a second time");

    let late = new_code().await;
    let old = "UPDATE port_codes SET created_at = now() - interval '61 seconds'";
    run(&world.pool, old).await;
    is_refused(&browser.enters(&name, &late).await, "after 61 seconds");

    let elsewhere = new_code().await;
    is_refused(&browser.enters(&other, &elsewhere).await, "elsewhere");
    is_refused(&browser.enters(&name, &elsewhere).await, "after elsewhere");

    let kept = new_code().await;
    for origins in [
        vec![],
        vec![ORIGIN.to_owned()],
        vec![format!("https://{other}.example.com")],
        vec![format!("http://{name}.example.com")],
        vec!["null".into()],
        vec![format!("https://{name}.example.com"); 2],
    ] {
        let headers: Vec<_> = origins.iter().map(|one| ("origin", &**one)).collect();
        let to = "/.triple-c/enter";
        let reply = browser
            .sends(Method::POST, &name, to, &headers, &kept)
            .await;
        is_refused(&reply, &format!("{origins:?}"));
    }
    let two = new_code().await;
    for wrong in ["", "x", &format!("{two}a"), &two[1..], &format!("{two}\n")] {
        is_refused(&browser.enters(&name, wrong).await, wrong);
    }

    let all = join_all((0..10).map(|_| browser.enters(&name, &two))).await;
    let is_in = |reply: &&Reply| reply.status == DONE;
    assert_eq!(all.iter().filter(is_in).count(), 1);
    for reply in all.iter().filter(|reply| !is_in(reply)) {
        is_refused(reply, "of ten at once");
    }
    world.finish().await;
}

/// Else somebody could let another's browser in at a program of theirs.
#[tokio::test]
async fn a_code_is_good_in_the_browser_that_asked_alone() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let mut right = world.browser();
    let hash = right.begins(&name).await;
    let (ask, value) = right.ask_cookies()[0].clone();
    let short = ask.strip_prefix("__Host-").unwrap().to_owned();
    let id = short.strip_prefix("tcw-ask-").unwrap().to_owned();
    let mut another = world.browser();
    another.begins(&name).await;
    let with = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
    for (case, cookies) in [
        ("none", vec![]),
        ("another browser's", another.cookies.clone()),
        ("without __Host-", with(&short, &value)),
        ("with more before it", with(&format!("X{ask}"), &value)),
        ("in capitals", with(&ask.to_uppercase(), &value)),
        ("a longer name", with(&format!("{ask}a"), &value)),
        ("without its own name", with("__Host-tcw-ask-", &value)),
        (
            "odd characters",
            with(&ask.replace(&id, "ABCDEF01"), &value),
        ),
        ("as the port's cookie", with("__Host-tcw-port", &value)),
        ("the hash itself", with(&ask, &hash)),
        ("a longer value", with(&ask, &format!("{value}a"))),
        ("in quotes", with(&ask, &format!("\"{value}\""))),
    ] {
        // Not so many from one address that the limit has its say.
        let mut browser = world.browser().at("192.0.2.2");
        browser.cookies = cookies;
        let code = code(&world.client, &name, &hash).await;
        let reply = browser.enters(&name, &code).await;
        assert_eq!(reply.status, OUT, "{case}");
        assert!(!reply.headers.contains_key(header::SET_COOKIE), "{case}");
        let reply = right.enters(&name, &code).await;
        assert_eq!(reply.status, OUT, "{case}: it was not used up");
    }
    let code = code(&world.client, &name, &hash).await;
    assert_eq!(right.enters(&name, &code).await.status, DONE);
    world.finish().await;
}

#[tokio::test]
async fn the_same_way_for_names_that_do_not_exist() {
    let world = World::new().await;
    let name = world.open(3000).await;
    world.pool.close().await;
    let mut seen = HashSet::new();
    for name in [&*name, NOWHERE] {
        for path in ["/.triple-c/open", "/", "/a?b=c"] {
            let reply = world.browser().asks(name, path, "document").await;
            let (to, hash, there) = leads_to(&reply);
            assert_eq!(to, name);
            assert_eq!(there, if path == "/a?b=c" { path } else { "/" });
            let set = reply.headers[header::SET_COOKIE].to_str().unwrap();
            let rest = set.strip_prefix("__Host-tcw-ask-").unwrap();
            let (id, rest) = rest.split_at(8);
            assert!(id
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7')));
            let (value, rest) = rest.strip_prefix('=').unwrap().split_at(43);
            let form = "; Path=/; HttpOnly; SameSite=Lax; Max-Age=600; Secure";
            assert_eq!(rest, form);
            // It is the hash of this very cookie, and each is another.
            use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
            assert_eq!(hash, URL_SAFE_NO_PAD.encode(Sha256::digest(value)));
            assert!(seen.insert(id.to_owned()) && seen.insert(value.to_owned()));
        }
    }
    // An older browser does not say what it wants the answer for.
    let browser = world.browser();
    let reply = browser
        .sends(Method::GET, NOWHERE, "/.triple-c/open", &[], "")
        .await;
    leads_to(&reply);
    // What does ask the database cannot be told now.
    let browser = world.browser().with_token(TOKEN);
    let reply = browser.asks(&name, "/", "document").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!is_let_in(&reply));
    world.finish().await;
}

/// As when a browser opens again what it had open.
#[tokio::test]
async fn ten_tabs_get_in_at_once() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let nobody = world.browser();
    let mut browser = world.browser();
    let mut hashes = Vec::new();
    for reply in join_all((0..10).map(|_| nobody.asks(&name, "/", "document"))).await {
        hashes.push(leads_to(&reply).1);
        browser.keep(&reply);
    }
    assert_eq!(browser.ask_cookies().len(), 10);
    let codes = join_all(hashes.iter().map(|hash| code(&world.client, &name, hash))).await;
    let entered = join_all(codes.iter().map(|code| browser.enters(&name, code))).await;
    let mut tabs = Vec::new();
    for reply in &entered {
        assert_eq!(reply.status, DONE);
        let mut tab = world.browser();
        tab.keep(reply);
        tabs.push(tab);
    }
    let all = join_all(tabs.iter().map(|tab| tab.asks(&name, "/", "document"))).await;
    assert!(all.iter().all(is_let_in));

    // The 20 newest stay.
    for _ in 0..10 {
        tabs.push(world.let_in(&name).await);
    }
    assert_eq!(count(&world.pool, world.system).await, (1, 0, 20));
    let first: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM port_sessions ORDER BY created_at LIMIT 1")
            .fetch_one(&world.pool)
            .await
            .unwrap();
    // Those of another session are not among them.
    let session = Client::signed_in(&world.router, &world.pool, world.ann).await;
    let mut another = world.browser();
    assert_eq!(another.goes_in(&session, &name).await.status, DONE);
    assert_eq!(count(&world.pool, world.system).await.2, 21);
    tabs.push(world.let_in(&name).await);
    assert_eq!(count(&world.pool, world.system).await.2, 21);
    pass(TEN_SECONDS).await;
    for tab in &tabs {
        let is_first = Sha256::digest(tab.token())[..] == first[..];
        let expected = if is_first { OUT } else { IN };
        assert_eq!(tab.file(&name).await, expected);
    }
    assert_eq!(another.file(&name).await, IN);
    world.finish().await;
}

#[tokio::test]
async fn an_ask_cookie_is_used_again() {
    let world = World::new().await;
    let mut browser = world.browser();
    let hash = browser.begins(NOWHERE).await;
    let first = browser.ask_cookies();
    let reply = browser.asks(NOWHERE, "/a", "document").await;
    assert_eq!(leads_to(&reply).1, hash);
    let set = reply.headers[header::SET_COOKIE].to_str().unwrap();
    let (name, value) = &first[0];
    let again = format!("{name}={value}; ");
    assert!(set.starts_with(&again) && set.contains("Max-Age=600"));

    for (name, value) in [
        (format!("{name}a"), value.clone()),
        (name[1..].to_owned(), value.clone()),
        (name.to_uppercase(), value.clone()),
        (name.clone(), format!("{value}a")),
        (name.clone(), value[1..].to_owned()),
        (name.clone(), format!("{}%", &value[1..])),
        (name.clone(), String::new()),
    ] {
        let mut other = world.browser();
        other.cookies = vec![(name.clone(), value.clone())];
        let reply = other.asks(NOWHERE, "/", "document").await;
        assert_ne!(leads_to(&reply).1, hash);
        let set = reply.headers[header::SET_COOKIE].to_str().unwrap();
        assert!(!set.starts_with(&format!("{name}=")), "{name}");
        assert!(value.is_empty() || !set.contains(&value));
    }
    world.finish().await;
}

/// Else a page beside it could fill the browser with them.
#[tokio::test]
async fn only_a_whole_page_gets_an_ask_cookie() {
    let world = World::new().await;
    for kind in [
        "image", "empty", "iframe", "frame", "script", "Document", "",
    ] {
        let reply = world.browser().asks(NOWHERE, "/.triple-c/open", kind).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{kind}");
        assert!(!reply.headers.contains_key(header::SET_COOKIE), "{kind}");
    }
    let two = [("sec-fetch-dest", "document"), ("sec-fetch-dest", "empty")];
    let browser = world.browser();
    let reply = browser
        .sends(Method::GET, NOWHERE, "/.triple-c/open", &two, "")
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    world.finish().await;
}

#[tokio::test]
async fn the_right_ask_cookie_is_found_among_many() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let mut browser = world.browser();
    let hash = browser.begins(&name).await;
    let right = browser.cookies.remove(0);
    for number in 0..119 {
        // `a` for 0, and so on.
        let id: String = format!("{number:0>8}")
            .bytes()
            .map(|b| char::from(b + 49))
            .collect();
        browser
            .cookies
            .push((format!("__Host-tcw-ask-{id}"), wrong(number)));
    }
    browser.cookies.push(right);
    assert_eq!(browser.cookies.len(), 120);
    let code = code(&world.client, &name, &hash).await;
    assert_eq!(browser.enters(&name, &code).await.status, DONE);
    world.finish().await;
}

#[tokio::test]
async fn a_path_stays_at_its_address() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    let long = format!("/{}", "a".repeat(2047));
    let too_long = format!("{long}a");
    for (path, is_kept) in [
        ("/", true),
        ("/a/b?c=d&e=%2F", true),
        (&long, true),
        (&too_long, false),
        ("/\\evil.example/", false),
        ("/\t/evil.example/", false),
        ("//evil.example", false),
        ("https://evil.example/", false),
        ("", false),
        ("/.triple-c/enter", false),
        ("/%2etriple-c/enter", false),
        ("/a/../.triple-c/enter", false),
        ("/a b", false),
        ("/a\r\nb", false),
    ] {
        let reply = ask_to_enter(&world.client, &name, &hash, path).await;
        assert_eq!(reply.status, StatusCode::OK);
        let to = reply.json()["to"].as_str().unwrap().to_owned();
        let start = format!("https://{name}.example.com/.triple-c/enter#");
        let rest = to.strip_prefix(&start).unwrap().split_at(43).1.to_owned();
        assert_eq!(rest, if is_kept { path } else { "/" }, "{path:?}");
    }
    // The same on the way there, of what a request can have.
    for (path, expected) in [(&*long, &*long), (&too_long, "/"), ("//evil.example", "/")] {
        let reply = world.browser().asks(&name, path, "document").await;
        assert_eq!(leads_to(&reply).2, expected);
    }
    world.finish().await;
}

#[tokio::test]
async fn the_cookie_is_for_one_address_alone() {
    let world = World::new().await;
    let (name, other) = (world.open(3000).await, world.open(3001).await);
    let mut browser = world.browser();
    let entered = browser.goes_in(&world.client, &name).await;
    let set: Vec<_> = entered.headers.get_all(header::SET_COOKIE).iter().collect();
    assert_eq!(set.len(), 1);
    let week = world.state.config.session_max_age.num_seconds();
    let value = browser.token().to_owned();
    assert_eq!(value.len(), 43);
    let expected =
        format!("__Host-tcw-port={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={week}; Secure");
    assert_eq!(set[0], &expected);
    assert_eq!(browser.file(&name).await, IN);
    assert_eq!(browser.file(&other).await, OUT);
    assert_eq!(browser.file(NOWHERE).await, OUT);
    // That it was tried there does not make it worse here.
    assert_eq!(browser.file(&name).await, IN);
    // Neither is it good for anything else, nor anything else good for this.
    let mut thief = Client::anonymous(&world.router);
    thief.token = Some(value.clone());
    assert_eq!(thief.get("/api/me").await.status, OUT);
    let session = world.client.token.as_deref().unwrap();
    let reply = world.browser().with_token(session).file(&name).await;
    assert_eq!(reply, OUT);
    // Two of them are as good as none, as for the service.
    let mut twice = browser.clone();
    twice.cookies.push(("__Host-tcw-port".into(), TOKEN.into()));
    assert_eq!(twice.file(&name).await, OUT);
    // Only its hash is there.
    let row: String = sqlx::query_scalar("SELECT s::text FROM port_sessions s LIMIT 1")
        .fetch_one(&world.pool)
        .await
        .unwrap();
    assert!(!row.contains(&value));
    world.finish().await;
}

async fn set_web_ports(world: &World, scope: &str, enforced: bool, value: &str) {
    let (user, system) = match scope {
        "user" => (Some(world.ann), None),
        "system" => (None, Some(world.system)),
        _ => (None, None),
    };
    run(&world.pool, "DELETE FROM settings").await;
    sqlx::query(
        "INSERT INTO settings (scope, user_id, system_id, chosen, enforced, version)
         VALUES ($1, $2, $3, $4, $5, 1)",
    )
    .bind(scope)
    .bind(user)
    .bind(system)
    .bind(json!({ "web_ports": value }))
    .bind(if enforced {
        json!(["web_ports"])
    } else {
        json!([])
    })
    .execute(&world.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn whoever_loses_the_right_is_out() {
    for case in [
        "sign-out",
        "end-sessions",
        "block",
        "blocked, and the session is still there",
        "disconnect",
        "delete",
        "owner",
        "row of another owner",
        "session of another",
        "expired",
        "too old",
        "off for the system",
        "off for the user",
        "off for everybody",
        "off, enforced",
        "close",
    ] {
        let world = World::new().await;
        let name = world.open(3000).await;
        let browser = world.let_in(&name).await;
        let another = world.let_in(&name).await;
        assert_eq!(browser.file(&name).await, IN, "{case}");
        let root = add_user(&world.pool, "root", true, &[]).await;
        let admin = Client::signed_in(&world.router, &world.pool, root).await;
        let bob = add_user(&world.pool, "bob", false, &[]).await;
        let system = format!("/api/systems/{}", world.system.0);
        let user = format!("/api/users/{}", world.ann);
        let does = async |client: &Client, method: Method, path: &str, body: Value| {
            let reply = client.send(method, path, Some(body)).await;
            assert!(reply.status.is_success(), "{case}: {}", reply.text());
        };
        let to_bob = |sql| sqlx::query(sql).bind(bob).execute(&world.pool);
        match case {
            "sign-out" => does(&world.client, Method::POST, "/api/sign-out", json!({})).await,
            "end-sessions" => {
                does(
                    &admin,
                    Method::POST,
                    &format!("{user}/end-sessions"),
                    json!({}),
                )
                .await
            }
            "block" => {
                let body = json!({ "blocked": true });
                does(&admin, Method::PUT, &format!("{user}/blocked"), body).await
            }
            "disconnect" => {
                does(
                    &world.client,
                    Method::POST,
                    &format!("{system}/disconnect"),
                    json!({}),
                )
                .await
            }
            "delete" => {
                does(
                    &world.client,
                    Method::DELETE,
                    &system,
                    json!({ "name": "box" }),
                )
                .await
            }
            "owner" => drop(to_bob("UPDATE systems SET owner_id = $1").await.unwrap()),
            "blocked, and the session is still there" => {
                run(&world.pool, "UPDATE users SET blocked = true").await;
            }
            "row of another owner" => drop(to_bob("UPDATE ports SET owner_id = $1").await.unwrap()),
            "session of another" => drop(to_bob("UPDATE sessions SET user_id = $1").await.unwrap()),
            "expired" => {
                let sql = "UPDATE sessions SET last_seen_at = now() - interval '12 hours'";
                run(&world.pool, sql).await;
            }
            "too old" => {
                let sql = "UPDATE sessions SET created_at = now() - interval '8 days'";
                run(&world.pool, sql).await;
            }
            "off for the system" => set_web_ports(&world, "system", false, "off").await,
            "off for the user" => set_web_ports(&world, "user", false, "off").await,
            "off for everybody" => set_web_ports(&world, "everybody", false, "off").await,
            "off, enforced" => {
                set_web_ports(&world, "everybody", true, "off").await;
                sqlx::query(
                    "INSERT INTO settings (scope, user_id, chosen, enforced, version)
                     VALUES ('user', $1, '{\"web_ports\": \"allowed\"}', '[]', 1)",
                )
                .bind(world.ann)
                .execute(&world.pool)
                .await
                .unwrap();
            }
            _ => {
                world.close(3000).await;
                // At once, and not only when what is remembered is too old.
                assert_eq!(browser.file(&name).await, OUT, "{case}");
            }
        }
        // This one is asked for only now.
        assert_eq!(another.file(&name).await, OUT, "{case}");
        pass(TEN_SECONDS).await;
        assert_eq!(browser.file(&name).await, OUT, "{case}");
        let left = count(&world.pool, world.system).await;
        let has_ended = [
            "sign-out",
            "end-sessions",
            "block",
            "disconnect",
            "delete",
            "close",
        ];
        if has_ended.contains(&case) {
            assert_eq!((left.1, left.2), (0, 0), "{case}");
            assert_eq!(left.0, if case == "close" { 0 } else { 1 }, "{case}");
        }
        world.finish().await;
    }
}

#[tokio::test]
async fn the_setting_says_who_can_open_and_enter() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    for (scope, enforced, why) in [
        ("system", false, "in the settings of this system"),
        ("user", false, "in the settings of your account"),
        ("everybody", false, "by an admin"),
        ("everybody", true, "by an admin"),
    ] {
        set_web_ports(&world, scope, enforced, "off").await;
        for port in [3000, 3001] {
            let reply = world.try_open(port).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{scope}");
            assert!(reply.text().contains(why), "{}", reply.text());
        }
        let reply = ask_to_enter(&world.client, &name, &hash, "/").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{scope}");
    }
    // Closing one goes on, and what is allowed is.
    world.close(3000).await;
    set_web_ports(&world, "system", false, "allowed").await;
    assert_eq!(world.try_open(3000).await.status, StatusCode::CREATED);
    world.finish().await;
}

/// Whether the browser with this token is let in, as the service itself asks.
async fn admit(world: &World, name: &str, token: &str) -> Result<Admitted, NotAdmitted> {
    let name = PortName::parse(name).unwrap();
    let mut headers = HeaderMap::new();
    let cookie = format!("__Host-tcw-port={token}");
    headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
    let state = &world.state;
    state.ports.admit(state, &name, &headers, None).await
}

#[tokio::test]
async fn closing_beats_an_answer_on_its_way() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let mut holder = sqlx::PgConnection::connect_with(&world.pool.connect_options())
        .await
        .unwrap();
    let held = process_id(&mut holder).await;
    // It has seen the port by then, and not yet the settings.
    let mut lock = holder.begin().await.unwrap();
    sqlx::query("LOCK TABLE settings IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let asked = admit(&world, &name, browser.token());
    let closed = async {
        wait_for_blocked(&world.pool, held, 1).await;
        world.close(3000).await;
        lock.commit().await.unwrap();
    };
    let (found, ()) = soon(async { tokio::join!(asked, closed) }).await;
    // On a slow machine nobody can say; what it must not be is good.
    assert!(found.is_err(), "{found:?}");
    assert_eq!(
        admit(&world, &name, browser.token()).await.unwrap_err(),
        NotAdmitted::No
    );
    world.finish().await;
}

#[tokio::test]
async fn what_is_open_ends_with_the_right() {
    let world = World::new().await;
    let (name, other) = (world.open(3000).await, world.open(3001).await);
    let state = world.state.clone();
    let admitted = async |name: &str| {
        let browser = world.let_in(name).await;
        admit(&world, name, browser.token()).await.unwrap()
    };
    // Closed before anybody looks: at once.
    let gone = admitted(&name).await;
    world.close(3000).await;
    soon(state.ports.ended(&state, &gone)).await;

    // Another port that is closed ends nothing, and its own does at once.
    let name = world.open(3000).await;
    let (this, that) = (admitted(&name).await, admitted(&other).await);
    let ended = {
        let state = state.clone();
        tokio::spawn(async move { state.ports.ended(&state, &this).await })
    };
    let stays = {
        let state = state.clone();
        tokio::spawn(async move { state.ports.ended(&state, &that).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!ended.is_finished());
    world.close(3000).await;
    // Well before the next look, which is 10 seconds after the last.
    let ended = tokio::time::timeout(TEN_SECONDS / 2, ended).await;
    ended.expect("it waits for the next look").unwrap();
    assert!(!stays.is_finished());

    // Whoever signs out: at the next look.
    let out = world.client.send(Method::POST, "/api/sign-out", None).await;
    assert_eq!(out.status, DONE);
    pass(TEN_SECONDS).await;
    soon(stays).await.unwrap();
    world.finish().await;
}

#[tokio::test]
async fn what_is_open_ends_if_nobody_can_say_whether_it_may() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let admitted = admit(&world, &name, browser.token()).await.unwrap();
    world.pool.close().await;
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    world.state.ports.ended(&world.state, &admitted).await;
    let after = start.elapsed();
    tokio::time::resume();
    let expected = Duration::from_secs(29)..=Duration::from_secs(31);
    assert!(expected.contains(&after), "{after:?}");
    world.finish().await;
}

#[tokio::test]
async fn a_port_of_another_owner_is_opened_anew() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let bob = add_user(&world.pool, "bob", false, &[]).await;
    let sql = "UPDATE systems SET owner_id = $1";
    sqlx::query(sql)
        .bind(bob)
        .execute(&world.pool)
        .await
        .unwrap();
    let bobs = Client::signed_in(&world.router, &world.pool, bob).await;
    let hash = world.browser().begins(&name).await;
    for client in [&bobs, &world.client] {
        let reply = ask_to_enter(client, &name, &hash, "/").await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    let path = format!("{}/3000", world.path());
    let reply = bobs.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let body = Some(json!({ "port": 3000 }));
    let reply = bobs.send(Method::POST, &world.path(), body).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let anew = reply.json()["name"].as_str().unwrap().to_owned();
    assert_ne!(anew, name);
    assert_eq!(browser.file(&name).await, OUT);
    assert_eq!(browser.file(&anew).await, OUT);
    // Also once it is Ann's again.
    let sql = "UPDATE systems SET owner_id = $1";
    sqlx::query(sql)
        .bind(world.ann)
        .execute(&world.pool)
        .await
        .unwrap();
    assert_eq!(browser.file(&name).await, OUT);
    world.finish().await;
}

#[tokio::test]
async fn a_port_is_not_opened_while_its_system_changes_hands() {
    let world = World::new().await;
    let bob = add_user(&world.pool, "bob", false, &[]).await;
    let mut holder = sqlx::PgConnection::connect_with(&world.pool.connect_options())
        .await
        .unwrap();
    let held = process_id(&mut holder).await;
    let mut handing = holder.begin().await.unwrap();
    sqlx::query("UPDATE systems SET owner_id = $1")
        .bind(bob)
        .execute(&mut *handing)
        .await
        .unwrap();
    let handed = async {
        wait_for_blocked(&world.pool, held, 1).await;
        handing.commit().await.unwrap();
    };
    let (reply, ()) = soon(async { tokio::join!(world.try_open(3000), handed) }).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(count(&world.pool, world.system).await, (0, 0, 0));
    world.finish().await;
}

/// Whoever makes a code holds the system and the port until it is there to be seen. The
/// owner's own requests wait for each other anyway, but those of a job or an admin do not.
#[tokio::test]
async fn no_code_is_left_by_who_came_in_between() {
    let world = World::new().await;
    // Whoever saves a code has to pass a gate.
    for sql in [
        "CREATE TABLE gate AS SELECT 1",
        "CREATE FUNCTION pass() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN PERFORM 1 FROM gate FOR SHARE; RETURN NEW; END $$",
        "CREATE TRIGGER gate BEFORE INSERT ON port_codes
         FOR EACH ROW EXECUTE FUNCTION pass()",
    ] {
        run(&world.pool, sql).await;
    }
    let mut holder = sqlx::PgConnection::connect_with(&world.pool.connect_options())
        .await
        .unwrap();
    let held = process_id(&mut holder).await;
    for (does, left) in [("shuts the system out", 1), ("removes the port", 0)] {
        let name = world.open(3000).await;
        let hash = world.browser().begins(&name).await;
        let mut gate = holder.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM gate FOR UPDATE")
            .execute(&mut *gate)
            .await
            .unwrap();
        let ends = async {
            let mut tx = world.pool.begin().await.unwrap();
            if left == 1 {
                systems::revoke_all(&mut tx, world.system).await.unwrap();
            } else {
                let sql = "DELETE FROM ports";
                sqlx::query(sql).execute(&mut *tx).await.unwrap();
            }
            tx.commit().await.unwrap();
        };
        let comes_between = async {
            wait_for_blocked(&world.pool, held, 1).await;
            let opens = async {
                // It waits for the code, which waits for the gate.
                wait_for_blocked(&world.pool, held, 2).await;
                gate.commit().await.unwrap();
            };
            tokio::join!(ends, opens)
        };
        let asks = ask_to_enter(&world.client, &name, &hash, "/");
        let (asked, _) = soon(async { tokio::join!(asks, comes_between) }).await;
        assert_eq!(asked.status, StatusCode::OK, "{does}: {}", asked.text());
        assert_eq!(count(&world.pool, world.system).await, (left, 0, 0));
    }
    world.finish().await;
}

/// An answer as whoever is not let in sees it, without the name that they asked for.
fn seen(reply: Reply, name: &str) -> (StatusCode, Vec<String>, String) {
    let headers = reply.headers.iter().map(|(key, value)| {
        let value = value.to_str().unwrap().replace(name, "NAME");
        format!("{key}: {value}")
    });
    let text = reply.text().replace(name, "NAME");
    (reply.status, headers.collect(), text)
}

#[tokio::test]
async fn nobody_learns_which_names_exist() {
    let world = World::new().await;
    let bob = add_user(&world.pool, "bob", false, &[]).await;
    let bobs = Client::signed_in(&world.router, &world.pool, bob).await;
    let closed = world.open(3000).await;
    let was_in = world.let_in(&closed).await;
    world.close(3000).await;
    let anns = world.open(3001).await;
    world.let_in(&anns).await;
    // The same ask cookie, so that nothing else can differ.
    let mut browser = world.browser();
    let hash = browser.begins(NOWHERE).await;
    let mut with_cookie = browser.clone();
    with_cookie
        .cookies
        .push(("__Host-tcw-port".into(), was_in.token().into()));
    let origin = |name: &str| format!("https://{name}.example.com");
    for (path, kind) in [
        ("/", "document"),
        ("/a?b=c", "document"),
        ("/a.js", "script"),
        ("/", "iframe"),
        ("/.triple-c/open", "document"),
        ("/.triple-c/open", "image"),
        ("/.triple-c/enter", "document"),
        ("/.triple-c/other", "document"),
    ] {
        for browser in [&browser, &with_cookie] {
            let mut answers = HashSet::new();
            for name in [NOWHERE, &closed, &anns] {
                answers.insert(seen(browser.asks(name, path, kind).await, name));
            }
            assert_eq!(answers.len(), 1, "{path} {kind}: {answers:?}");
        }
    }
    for path in ["/.triple-c/enter", "/a"] {
        let mut answers = HashSet::new();
        for name in [NOWHERE, &closed, &anns] {
            let origin = origin(name);
            let headers = [("origin", &*origin), ("sec-fetch-site", "same-origin")];
            let reply = browser
                .sends(Method::POST, name, path, &headers, &wrong(1))
                .await;
            answers.insert(seen(reply, name));
        }
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers.iter().next().unwrap().0, OUT);
    }

    // At the service, for somebody else and for an admin too.
    let root = add_user(&world.pool, "root", true, &[]).await;
    let admin = Client::signed_in(&world.router, &world.pool, root).await;
    let mut without_account = HashSet::new();
    for (client, account) in [(&bobs, bob), (&admin, root)] {
        let mut answers = HashSet::new();
        for name in [NOWHERE, &closed, &anns, "no-name"] {
            let reply = ask_to_enter(client, name, &hash, "/").await;
            let (status, headers, text) = seen(reply, name);
            // Each is told their own account, and never whose the name is.
            let own = format!("x-account: {account}");
            let (told, others): (Vec<_>, Vec<_>) = headers
                .iter()
                .cloned()
                .partition(|header| header.starts_with("x-account:"));
            assert_eq!(told, [own]);
            without_account.insert((status, others, text.clone()));
            answers.insert((status, headers, text));
        }
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers.iter().next().unwrap().0, StatusCode::NOT_FOUND);
    }
    // Nor does an admin get another answer.
    assert_eq!(without_account.len(), 1, "{without_account:?}");
    world.finish().await;
}

#[tokio::test]
async fn a_page_without_a_cookie_leads_to_the_service() {
    let world = World::new().await;
    let name = world.open(3000).await;
    for browser in [world.browser(), world.browser().with_token(TOKEN)] {
        let reply = browser.asks(&name, "/a?b=c", "document").await;
        let (to, _, path) = leads_to(&reply);
        assert_eq!((&*to, &*path), (&*name, "/a?b=c"));
        assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(reply.headers[header::REFERRER_POLICY], "no-referrer");
        // From elsewhere too, which is a link that somebody followed.
        let link = [
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-dest", "document"),
        ];
        leads_to(&browser.sends(Method::GET, &name, "/", &link, "").await);
        let page = ("sec-fetch-dest", "document");
        let origin = format!("https://{name}.example.com");
        for (method, headers) in [
            (Method::GET, vec![("sec-fetch-dest", "iframe")]),
            (Method::GET, vec![("sec-fetch-dest", "script")]),
            (Method::GET, vec![("sec-fetch-dest", "empty")]),
            (Method::GET, vec![("upgrade", "websocket")]),
            (Method::HEAD, vec![page]),
            (Method::POST, vec![page]),
            (Method::PUT, vec![]),
            (Method::OPTIONS, vec![]),
        ] {
            let mut headers = headers;
            headers.extend([("sec-fetch-site", "same-origin"), ("origin", &origin)]);
            let reply = browser
                .sends(method.clone(), &name, "/a", &headers, "")
                .await;
            assert_eq!(reply.status, OUT, "{method} {headers:?}");
            assert!(!reply.headers.contains_key(header::SET_COOKIE));
        }
    }
    world.finish().await;
}

/// A page there that asks for something every second would keep it alive for ever.
#[tokio::test]
async fn requests_at_a_port_do_not_keep_a_session_alive() {
    let world = World::new().await;
    let name = world.open(3000).await;
    run(
        &world.pool,
        "UPDATE sessions SET last_seen_at = now() - interval '1 hour'",
    )
    .await;
    let browser = world.let_in(&name).await;
    assert!(is_let_in(&browser.asks(&name, "/", "document").await));
    let is_unused: bool =
        sqlx::query_scalar("SELECT last_seen_at < now() - interval '50 minutes' FROM sessions")
            .fetch_one(&world.pool)
            .await
            .unwrap();
    assert!(is_unused);
    world.finish().await;
}

#[tokio::test]
async fn the_service_knows_which_cookies_are_foreign() {
    let held = |cookies: &[&str], public_url: &str| {
        let mut headers = HeaderMap::new();
        for cookie in cookies {
            headers.append(
                header::COOKIE,
                HeaderValue::from_bytes(cookie.as_bytes()).unwrap(),
            );
        }
        let held = HeldBack::of(&headers, &Url::parse(public_url).unwrap());
        held.map(|held| held.names().to_vec())
    };
    let own = "sso=1; __Host-tcw=x; __Host-tcw-sign-in=y";
    assert_eq!(held(&[own], ORIGIN).unwrap(), ["sso"]);
    assert_eq!(
        held(&["sso=1; tcw=x; tcw-sign-in=y"], "http://localhost:8080").unwrap(),
        ["sso"]
    );
    for (cookies, expected) in [
        (&[][..], &[][..]),
        (&["a=1; b=2", "c=3; a=4"], &["a", "b", "c"]),
        // Without a name, no program gets it at all.
        (&["value; =other;; a"], &[]),
        (
            &["tcw=1; __Host-tcwx=2; __host-tcw=3"],
            &["tcw", "__Host-tcwx", "__host-tcw"],
        ),
        (&["a =1;\tb=2 ; A=x=y"], &["a", "b", "A"]),
    ] {
        assert_eq!(held(cookies, ORIGIN).unwrap(), expected, "{cookies:?}");
    }
    let many = |count| {
        let all: Vec<_> = (0..count).map(|number| format!("c{number}=1")).collect();
        all.join("; ")
    };
    assert_eq!(held(&[&many(64)], ORIGIN).unwrap().len(), 64);
    let long = "a".repeat(128);
    assert_eq!(held(&[&format!("{long}=1")], ORIGIN).unwrap(), [&*long]);
    for wrong in [many(65), format!("{long}a=1")] {
        assert!(held(&[&wrong], ORIGIN).is_err());
    }
    let mut odd = HeaderMap::new();
    odd.insert(header::COOKIE, HeaderValue::from_bytes(b"\xe4=1").unwrap());
    assert!(HeldBack::of(&odd, &Url::parse(ORIGIN).unwrap()).is_err());

    // None of what is secret shows itself.
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, HeaderValue::from_static("sso=1"));
    let url = Url::parse(ORIGIN).unwrap();
    let shown = format!(
        "{:?} {:?} {:?} {:?}",
        HeldBack::of(&headers, &url).unwrap(),
        Code::parse(TOKEN).unwrap(),
        AskedHash::parse(TOKEN).unwrap(),
        triple_c_web::ports::ask(&headers, &url).unwrap(),
    );
    let expected = "HeldBack(<redacted>) Code(<redacted>) AskedHash(<redacted>) Asked(<redacted>)";
    assert_eq!(shown, expected);

    // They are noted with the code, and known at each request.
    let world = World::new().await;
    let name = world.open(3000).await;
    let mut browser = world.browser();
    let hash = browser.begins(&name).await;
    let enter = async |cookies: &str| {
        let request = world
            .client
            .request(Method::POST, &format!("/api/ports/{name}/enter"));
        let request = request
            .header(header::COOKIE, cookies)
            .header(header::CONTENT_TYPE, "application/json");
        let body = json!({ "asked": hash, "path": "/" }).to_string();
        common::send(&world.router, request.body(body.into()).unwrap()).await
    };
    let refused = enter(&many(65)).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text().contains("delete the cookies of this domain"));
    let to = enter("sso=1").await.json()["to"]
        .as_str()
        .unwrap()
        .to_owned();
    let code = &to.split_once('#').unwrap().1[..43];
    browser.keep(&browser.enters(&name, code).await);
    let admitted = admit(&world, &name, browser.token()).await.unwrap();
    assert_eq!(admitted.held_back.names(), ["sso"]);
    assert_eq!((admitted.number, admitted.owner), (3000, world.ann));
    assert_eq!(admitted.system, world.system);
    let session = Sha256::digest(world.client.token.as_deref().unwrap());
    assert_eq!(admitted.session, session[..]);
    let shown = format!("{admitted:?}");
    for secret in ["sso", &*name, browser.token(), "session"] {
        assert!(!shown.contains(secret), "{shown}");
    }
    world.finish().await;
}

/// The limit lets a cookie be asked for 300 times in a minute.
#[tokio::test]
async fn a_hundred_requests_ask_the_database_once() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    // At once, before there is an answer, as many as can wait then, and one after the other.
    let all = join_all((0..32).map(|_| browser.asks(&name, "/file", "script"))).await;
    assert!(all.iter().all(is_let_in));
    for _ in 0..400 {
        assert_eq!(browser.file(&name).await, IN);
    }
    // For 10 seconds nobody has to be asked.
    world.pool.close().await;
    pass(Duration::from_secs(5)).await;
    assert!(is_let_in(&browser.asks(&name, "/file", "script").await));
    pass(Duration::from_secs(5)).await;
    let reply = browser.asks(&name, "/file", "script").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!is_let_in(&reply));
    world.finish().await;
}

#[tokio::test]
async fn what_is_no_cookie_asks_nobody() {
    let world = World::new().await;
    world.pool.close().await;
    let long = format!("{TOKEN}a");
    for value in ["", "x", &TOKEN[1..], &long, &TOKEN.replace("00", "0%")] {
        let browser = world.browser().with_token(value);
        assert_eq!(browser.file(NOWHERE).await, OUT, "{value}");
        assert_eq!(browser.enters(NOWHERE, value).await.status, OUT, "{value}");
    }
    let asked = world.browser().with_token(TOKEN);
    assert_eq!(asked.file(NOWHERE).await, StatusCode::SERVICE_UNAVAILABLE);
    let reply = asked.enters(NOWHERE, TOKEN).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    world.finish().await;
}

#[tokio::test]
async fn strangers_ask_little() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let good = world.let_in(&name).await;
    assert_eq!(good.file(&name).await, IN);
    let stranger = |number| world.browser().with_token(&wrong(number));
    // A forgotten tab that asks again and again after signing out counts once.
    for number in 0..1000 {
        let expected = if number < 10 { OUT } else { LIMITED };
        assert_eq!(stranger(0).file(&name).await, expected, "{number}");
    }
    for number in 1..30 {
        assert_eq!(stranger(number).file(&name).await, OUT, "{number}");
    }
    let reply = stranger(30).asks(&name, "/file", "script").await;
    assert_eq!(reply.status, LIMITED);
    assert!(reply.headers.contains_key(header::RETRY_AFTER));
    // Codes count with them.
    let reply = world.browser().enters(&name, &wrong(31)).await;
    assert_eq!(reply.status, LIMITED);
    // A page is led the usual way: that costs nothing, and its cookie is only old.
    leads_to(&stranger(32).asks(&name, "/", "document").await);
    // From elsewhere it goes on.
    let elsewhere = stranger(33).at("198.51.100.1");
    assert_eq!(elsewhere.file(&name).await, OUT);

    pass(TEN_SECONDS).await;
    assert_eq!(good.file(&name).await, IN);
    let anew = world.let_in(&name).await;
    assert_eq!(anew.file(&name).await, IN);
    world.finish().await;
}

#[tokio::test]
async fn strangers_push_nobody_out() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let good = world.let_in(&name).await;
    assert_eq!(good.file(&name).await, IN);
    let all = (0..1000).map(|number| {
        let ip = format!("198.51.{}.{}", number / 250, number % 250);
        let stranger = world.browser().at(&ip).with_token(&wrong(number));
        let name = name.clone();
        async move { stranger.file(&name).await }
    });
    for status in join_all(all).await {
        assert_ne!(status, IN);
    }
    world.pool.close().await;
    assert!(is_let_in(&good.asks(&name, "/file", "script").await));
    world.finish().await;
}

/// Ports use one connection to it, whatever becomes of that.
#[tokio::test]
async fn a_database_that_hangs_shuts_nobody_else_out() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let mut browser = world.browser();
    let hash = browser.begins(&name).await;
    let made = code(&world.client, &name, &hash).await;
    let mut holder = sqlx::PgConnection::connect_with(&world.pool.connect_options())
        .await
        .unwrap();
    let held = process_id(&mut holder).await;
    let mut lock = holder.begin().await.unwrap();
    sqlx::query("LOCK TABLE port_sessions, port_codes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    // They keep coming, or on a busy machine all would have given up before the end.
    let is_over = Cell::new(false);
    let is_over = &is_over;
    let strangers = (0..40).map(|number| {
        let stranger = world.browser().at(&format!("198.51.100.{number}"));
        let (stranger, name) = (stranger.with_token(&wrong(number)), name.clone());
        async move {
            let mut statuses = vec![stranger.file(&name).await];
            while !is_over.get() {
                tokio::time::sleep(Duration::from_millis(50)).await;
                statuses.push(stranger.file(&name).await);
            }
            statuses
        }
    });
    let others = async {
        // Of the page's way in too.
        let enter = join_all((0..5).map(|_| ask_to_enter(&world.client, &name, &hash, "/")));
        let redeem = join_all((0..5).map(|_| browser.enters(&name, &made)));
        tokio::join!(enter, redeem)
    };
    let meanwhile = async {
        for _ in 0..50 {
            wait_for_blocked(&world.pool, held, 1).await;
            // More at once than there are connections beside that one.
            let all = join_all((0..8).map(|_| world.client.get("/api/systems"))).await;
            assert!(all.iter().all(|reply| reply.status == StatusCode::OK));
        }
        is_over.set(true);
    };
    let waiting = async { tokio::join!(join_all(strangers), others) };
    let ((strangers, (enter, redeem)), ()) = soon(async { tokio::join!(waiting, meanwhile) }).await;
    for status in strangers.into_iter().flatten() {
        assert!(
            [StatusCode::SERVICE_UNAVAILABLE, LIMITED].contains(&status),
            "{status}"
        );
    }
    for reply in enter.iter().chain(&redeem) {
        let status = reply.status;
        assert!(
            [StatusCode::SERVICE_UNAVAILABLE, LIMITED].contains(&status),
            "{status}"
        );
        assert!(!reply.headers.contains_key(header::SET_COOKIE));
    }
    // Nor does the database go on with what nobody waits for any more.
    wait_for_blocked(&world.pool, held, 0).await;
    lock.commit().await.unwrap();
    soon(async {
        while browser.goes_in(&world.client, &name).await.status != DONE {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert_eq!(browser.file(&name).await, IN);
    world.finish().await;
}

/// It leaves room for whoever is known: neither what they may see is said by it.
#[tokio::test]
async fn whose_cookie_it_was_is_known_for_an_hour() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let knows = |token: &str, name: &str| {
        let mut headers = HeaderMap::new();
        let cookie = format!("__Host-tcw-port={token}");
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        let name = PortName::parse(name).unwrap();
        world.state.ports.knows(&world.state, &name, &headers)
    };
    assert_eq!(knows(browser.token(), &name), None);
    assert_eq!(browser.file(&name).await, IN);
    assert_eq!(knows(browser.token(), &name), Some(world.ann));
    assert_eq!(knows(browser.token(), NOWHERE), None);
    assert_eq!(knows(TOKEN, &name), None);
    pass(Duration::from_secs(3599)).await;
    assert_eq!(knows(browser.token(), &name), Some(world.ann));
    pass(Duration::from_secs(1)).await;
    assert_eq!(knows(browser.token(), &name), None);
    // Nor is one that was seen to be bad.
    assert_eq!(browser.file(&name).await, IN);
    world.close(3000).await;
    assert_eq!(knows(browser.token(), &name), None);
    world.finish().await;
}

async fn activity(pool: &PgPool) -> Vec<(String, Uuid, Value)> {
    sqlx::query_as(
        "SELECT action, target_id, detail FROM activity WHERE action LIKE '%_port' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_log_has_ports_and_no_names() {
    let world = World::new().await;
    let name = world.open(3000).await;
    world.open(3000).await;
    let other = world.open(3001).await;
    let mut browser = world.browser();
    let hash = browser.begins(&name).await;
    // Ten tabs at once are one entry.
    let all = join_all((0..10).map(|_| ask_to_enter(&world.client, &name, &hash, "/s3cret"))).await;
    assert!(all.iter().all(|reply| reply.status == StatusCode::OK));
    world.let_in(&name).await;
    world.let_in(&other).await;
    ask_to_enter(&world.client, NOWHERE, &hash, "/s3cret").await;
    world.close(3000).await;
    let entry =
        |action: &str, port: u16| (action.to_owned(), world.system.0, json!({ "port": port }));
    let expected = [
        entry("open_port", 3000),
        entry("open_port", 3001),
        entry("enter_port", 3000),
        entry("enter_port", 3001),
        entry("close_port", 3000),
    ];
    assert_eq!(activity(&world.pool).await, expected);
    let whole: String = sqlx::query_scalar("SELECT string_agg(a::text, ' ') FROM activity a")
        .fetch_one(&world.pool)
        .await
        .unwrap();
    for secret in [&*name, &other, "s3cret", &hash] {
        assert!(!whole.contains(secret), "{whole}");
    }
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_says_what_has_an_address() {
    let with = |state: &mut triple_c_web::AppState| {
        state.config = std::sync::Arc::new(common::config_with(&[BASE]).unwrap());
    };
    let mut setup = common::terminals::Setup::empty(with).await;
    let (system, _machine) = setup.system(setup.ann, "box", &setup.fake).await;
    setup.system = system;
    setup.fake.listen(false, 8250, "HTTP/1.1 200 OK\r\n\r\n");
    let ann = setup.ann().await;
    let path = format!("/api/systems/{}/ports", system.0);
    let allowed = json!({ "allowed": true, "reason": null });
    let expected = json!({ "ports": [8250], "open": [], "web": allowed });
    assert_eq!(ann.get(&path).await.json(), expected);
    let mut open = Vec::new();
    for port in [8250, 3000] {
        let body = Some(json!({ "port": port }));
        open.insert(0, ann.send(Method::POST, &path, body).await.json());
    }
    let expected = json!({ "ports": [8250], "open": open, "web": allowed });
    assert_eq!(ann.get(&path).await.json(), expected);

    sqlx::query(
        "UPDATE settings SET chosen = '{\"web_ports\": \"off\"}', enforced = '[\"web_ports\"]'
         WHERE scope = 'everybody'",
    )
    .execute(&setup.pool)
    .await
    .unwrap();
    let shown = ann.get(&path).await.json();
    let reason = "web ports are turned off by an admin";
    assert_eq!(shown["web"], json!({ "allowed": false, "reason": reason }));
    assert_eq!(shown["open"], json!(open));
    setup.finish().await;
}

/// Whoever wants to close one need not wait for the system, nor know which there are.
#[tokio::test]
async fn the_open_ports_are_listed_also_while_the_system_is_away() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let shown = world.client.get(&world.path()).await;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
    let shown = shown.json();
    assert_eq!(shown["ports"], Value::Null);
    assert_eq!(shown["problem"], "the system is not connected");
    assert_eq!(shown.get("code"), None);
    assert_eq!(shown["open"][0]["port"], 3000);
    assert_eq!(shown["open"][0]["name"], name);
    assert_eq!(shown["web"]["allowed"], true);

    // Nor from one that is there and gives no answer.
    let agent = common::machine::agent(|stream| async move { drop(stream) });
    let _connection = world.connects_to(common::machine::wire(agent));
    let shown = world.client.get(&world.path()).await.json();
    assert_eq!(shown["ports"], Value::Null);
    assert_eq!(
        shown["problem"],
        "the workspace of the system is still starting; try again in a moment"
    );
    // By which the page knows that it can wait for it.
    assert_eq!(shown["code"], "starting");
    assert_eq!(shown["open"][0]["port"], 3000);

    world.close(3000).await;
    let shown = world.client.get(&world.path()).await.json();
    assert_eq!(shown["open"], json!([]));
    // Somebody else learns nothing.
    let bob = common::add_user(&world.pool, "bob", false, &[]).await;
    let bob = Client::signed_in(&world.router, &world.pool, bob).await;
    assert_eq!(bob.get(&world.path()).await.status, StatusCode::NOT_FOUND);

    // Without the setting it is as before.
    let plain = triple_c_web::app(common::state(world.pool.clone()));
    let ann = Client::signed_in(&plain, &world.pool, world.ann).await;
    let away = ann.get(&world.path()).await;
    assert_eq!(away.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        away.json(),
        json!({ "error": "the system is not connected" })
    );
    world.finish().await;
}

/// The page shows them only then, and has to know it before it shows the system.
#[tokio::test]
async fn a_system_says_whether_its_ports_can_have_addresses() {
    let world = World::new().await;
    let plain = triple_c_web::app(common::state(world.pool.clone()));
    let ann = Client::signed_in(&plain, &world.pool, world.ann).await;
    let one = format!("/api/systems/{}", world.system.0);
    let shown = world.client.get("/api/systems").await.json();
    assert_eq!(shown[0]["has_web_ports"], true);
    assert_eq!(world.client.get(&one).await.json()["has_web_ports"], true);
    let shown = ann.get("/api/systems").await.json();
    assert_eq!(shown[0].get("has_web_ports"), None);
    assert_eq!(ann.get(&one).await.json().get("has_web_ports"), None);
    world.finish().await;
}

#[tokio::test]
async fn sixty_codes_a_minute_for_each_person() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    for number in 0..60 {
        // One for a name that nobody has costs the same look.
        let (name, expected) = match number % 2 {
            0 => (&*name, StatusCode::OK),
            _ => (NOWHERE, StatusCode::NOT_FOUND),
        };
        let reply = ask_to_enter(&world.client, name, &hash, "/").await;
        assert_eq!(reply.status, expected, "{number}");
    }
    let reply = ask_to_enter(&world.client, &name, &hash, "/").await;
    assert_eq!(reply.status, LIMITED);
    world.finish().await;
}

#[tokio::test]
async fn no_api_token_reaches_ports() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    let sql = "UPDATE users SET is_admin = true";
    run(&world.pool, sql).await;
    let areas = common::ALL_AREAS;
    let (_, program) = Client::program(&world.router, &world.pool, world.ann, &areas).await;
    let one = format!("{}/3000", world.path());
    for (method, path, body) in [
        (Method::GET, world.path(), json!({})),
        (Method::POST, world.path(), json!({ "port": 3001 })),
        (Method::DELETE, one, json!({})),
        (
            Method::POST,
            format!("/api/ports/{name}/enter"),
            json!({ "asked": hash, "path": "/" }),
        ),
    ] {
        let reply = program.send(method.clone(), &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(reply.json()["code"], "not_in_area", "{method} {path}");
    }
    assert_eq!(count(&world.pool, world.system).await, (1, 0, 0));
    world.finish().await;
}

#[tokio::test]
async fn without_the_setting_there_are_no_such_routes() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    let state = common::state(world.pool.clone());
    let router = triple_c_web::app(state);
    let client = Client::signed_in(&router, &world.pool, world.ann).await;
    let body = Some(json!({ "port": 3001 }));
    let reply = client.send(Method::POST, &world.path(), body).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let one = format!("{}/3000", world.path());
    let reply = client.send(Method::DELETE, &one, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let reply = ask_to_enter(&client, &name, &hash, "/").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(count(&world.pool, world.system).await, (1, 0, 0));
    world.finish().await;
}

#[tokio::test]
async fn codes_that_nobody_used_are_removed() {
    let world = World::new().await;
    let name = world.open(3000).await;
    let hash = world.browser().begins(&name).await;
    for _ in 0..3 {
        code(&world.client, &name, &hash).await;
    }
    let old = "UPDATE port_codes SET created_at = now() - interval '61 seconds'";
    run(&world.pool, old).await;
    code(&world.client, &name, &hash).await;
    assert_eq!(count(&world.pool, world.system).await.1, 1);
    let now = chrono::Utc::now();
    let pruned = triple_c_web::ports::prune(&world.pool, now).await.unwrap();
    assert_eq!(pruned, 0);
    run(&world.pool, old).await;
    let pruned = triple_c_web::ports::prune(&world.pool, now).await.unwrap();
    assert_eq!(pruned, 1);
    world.finish().await;
}

/// The commands are those of the README, on a database in which all of it was used.
#[tokio::test]
async fn the_way_back_keeps_the_rest() {
    let world = World::new().await;
    let name = world.open(3000).await;
    world.let_in(&name).await;
    let hash = world.browser().begins(&name).await;
    code(&world.client, &name, &hash).await;
    assert_eq!(count(&world.pool, world.system).await, (1, 1, 1));
    set_web_ports(&world, "everybody", true, "allowed").await;

    let readme = include_str!("../../README.md");
    let command = |start: &str| {
        let from = readme.find(start).expect("the README has no such command");
        let command = &readme[from..];
        let end = command.find('`').unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(command[..end].to_owned()))
    };
    // The later migrations first. That of platforms at AWS has no way back in the README, only a
    // backup.
    let known = command("DROP TABLE known_warnings;");
    known.execute(&world.pool).await.unwrap();
    let calls = command("ALTER TABLE voice_rules DROP COLUMN calls;");
    calls.execute(&world.pool).await.unwrap();
    let move_files = command("ALTER TABLE moves DROP COLUMN format");
    move_files.execute(&world.pool).await.unwrap();
    let ssh_keys = command("DELETE FROM secrets WHERE kind = 'ssh_key';");
    ssh_keys.execute(&world.pool).await.unwrap();
    let waking = command("ALTER TABLE backends DROP COLUMN mac_address;");
    waking.execute(&world.pool).await.unwrap();
    command("ALTER TABLE moves DROP COLUMN plan_files")
        .execute(&world.pool)
        .await
        .unwrap();
    command("DROP TABLE moves;")
        .execute(&world.pool)
        .await
        .unwrap();
    let systems = sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_aws_systems()));
    systems.execute(&world.pool).await.unwrap();
    let emergencies = sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_emergencies()));
    emergencies.execute(&world.pool).await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE machines DROP COLUMN instance_id;
         ALTER TABLE sizes DROP COLUMN instance_type;
         ALTER TABLE platforms DROP CONSTRAINT platforms_of_proxmox,
             DROP CONSTRAINT platforms_of_aws, DROP COLUMN kind, DROP COLUMN region,
             DROP COLUMN account, DROP COLUMN image_id, DROP COLUMN subnets,
             DROP COLUMN security_group, DROP COLUMN max_systems, DROP COLUMN admins_only;
         DELETE FROM _sqlx_migrations WHERE version = 33;",
    )
    .execute(&world.pool)
    .await
    .unwrap();
    let editor = command("DROP TABLE editor_rules;");
    editor.execute(&world.pool).await.unwrap();
    let own_voice = command("ALTER TABLE voice_rules DROP COLUMN own_voice;");
    own_voice.execute(&world.pool).await.unwrap();
    let polly = command("DELETE FROM voice_services WHERE kind = 'polly';");
    polly.execute(&world.pool).await.unwrap();
    let updates = sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_updates()));
    updates.execute(&world.pool).await.unwrap();
    let rules = command("DROP TABLE backend_rule_backends");
    rules.execute(&world.pool).await.unwrap();
    for newer in [common::before_bedrock(), common::before_snapshots()] {
        let newer = sqlx::raw_sql(sqlx::AssertSqlSafe(newer));
        newer.execute(&world.pool).await.unwrap();
    }
    for start in [
        // Of later ones, which go first.
        "DROP TABLE voice_use, voice_services;",
        "ALTER TABLE voice_rules DROP COLUMN reading;",
        "DROP TABLE voice_rules;",
        "DROP TABLE preferences;",
        "UPDATE settings SET chosen = chosen",
        "DROP TABLE port_sessions",
    ] {
        command(start).execute(&world.pool).await.unwrap();
    }
    let mut before = sqlx::migrate!();
    let older = before.migrations.iter().filter(|one| one.version < 20);
    before.migrations = older.cloned().collect::<Vec<_>>().into();
    before.run(&world.pool).await.unwrap();
    let left: (i64, i64, i64, Value, Value) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM systems),
             (SELECT count(*) FROM sessions), chosen, enforced FROM settings",
    )
    .fetch_one(&world.pool)
    .await
    .unwrap();
    assert_eq!(left, (1, 1, 1, json!({}), json!([])));

    // And forth again.
    sqlx::migrate!().run(&world.pool).await.unwrap();
    assert_eq!(count(&world.pool, world.system).await, (0, 0, 0));
    assert_eq!(world.client.get("/api/me").await.status, StatusCode::OK);
    assert_ne!(world.open(3000).await, name);
    world.finish().await;
}
