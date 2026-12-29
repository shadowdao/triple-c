//! That nothing of an SSH key or its passphrase is in the log, in an answer, in the database in
//! the clear, in the activity or on a system, whatever goes wrong. In a test binary of its own,
//! which has the whole process's log to itself.

use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use ssh_key::{Cipher, Kdf, PrivateKey};
use tracing::Level;
use triple_c_web::routes::table;
use triple_c_web::secrets::{SecretStore, SecretValue};
use triple_c_web::ssh_keys::Given;

mod common;

use common::log::Log;
use common::ssh_keys::{bytes_of, ed25519, file, keygen, with_seed};
use common::terminals::Setup;
use common::{add_user, version, Client};

const SEED: &[u8; 32] = b"marker-5c0emarker-5c0emarker-5c0";
const COMMENT: &str = "marker-comment-5c0e";
const PASSPHRASE: &str = "marker-passphrase-5c0e";
const PIECE: usize = 12;

/// How pieces of a secret would look: as they are, in base64 wherever that began, and as bytes
/// in hex or in a list.
fn traces(secret: &[u8]) -> Vec<String> {
    let mut traces = Vec::new();
    for piece in secret.windows(PIECE) {
        let base64 = STANDARD.encode(piece);
        let hex: String = piece.iter().map(|byte| format!("{byte:02x}")).collect();
        let list = piece.iter().map(u8::to_string).collect::<Vec<_>>();
        traces.extend([
            base64,
            hex.to_uppercase(),
            hex,
            list.join(", "),
            list.join(","),
        ]);
        // One of random bytes could be a piece of something else, but not of 12 of them.
        traces.extend(std::str::from_utf8(piece).ok().map(String::from));
    }
    traces
}

struct Hidden(Vec<String>);

impl Hidden {
    fn assert_not_in(&self, text: &str, place: &str) {
        let found = self.0.iter().find(|trace| text.contains(*trace));
        assert!(found.is_none(), "{found:?} is in {place}: {text}");
    }
}

/// The secret numbers of a key.
fn secrets_of(key: &PrivateKey) -> Vec<Vec<u8>> {
    let data = key.key_data();
    let mut secrets = Vec::new();
    if let Some(key) = data.ed25519() {
        secrets.push(key.private.to_bytes().to_vec());
    }
    if let Some(key) = data.ecdsa() {
        secrets.push(key.private_key_bytes().to_vec());
    }
    if let Some(key) = data.rsa() {
        let key = key.private();
        secrets.extend([key.d(), key.p(), key.q(), key.iqmp()].map(|n| n.as_bytes().to_vec()));
    }
    assert!(!secrets.is_empty());
    secrets
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_a_key_is_in_a_log_an_answer_an_error_or_the_activity() {
    let log = Log::capture(Level::TRACE);
    let setup = Setup::new().await;
    let pool = &setup.pool;
    let ann = setup.ann().await;
    let root = add_user(pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    // Each may have 20 keys read in a minute.
    let bob = add_user(pool, "bob", false, &[]).await;
    let bob = setup.client(bob).await;

    let marked = with_seed(SEED, COMMENT);
    let open = file(&marked);
    let kdf = Kdf::Bcrypt {
        salt: vec![7; 16],
        rounds: 2,
    };
    let locked = marked.encrypt_with(Cipher::Aes256Ctr, kdf, 7, PASSPHRASE);
    let locked = file(&locked.unwrap());
    let others: Vec<PrivateKey> = [&["-t", "rsa", "-b", "2048"][..], &["-t", "ecdsa"]]
        .map(|arguments| PrivateKey::from_openssh(keygen(arguments, "").private).unwrap())
        .into();
    let mut hidden = traces(SEED);
    hidden.extend(traces(COMMENT.as_bytes()));
    hidden.extend(traces(PASSPHRASE.as_bytes()));
    for key in &others {
        hidden.extend(secrets_of(key).iter().flat_map(|secret| traces(secret)));
    }
    let mut hidden = Hidden(hidden);
    // It would be found, wherever it is.
    let found = |text: &str| hidden.0.iter().any(|trace| text.contains(trace));
    assert!(found(&open) && found(&format!("{SEED:?}")) && found(&file(&others[0])));

    let mut answers = Vec::new();
    let mut ids = Vec::new();
    let mut add = async |by: &Client, name: &str, ssh_key: Value| {
        let scope = if name == "all" { "global" } else { "user" };
        let body = json!({ "scope": scope, "name": name, "ssh_key": ssh_key });
        let reply = by.send(Method::POST, "/api/secrets", Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        ids.push(reply.json()["id"].clone());
        answers.push(reply.text().to_owned());
    };
    let hosts = json!(["git.example.com"]);
    let with = |file: &str| json!({ "private_key": file, "hosts": hosts });
    let mut unlocked = with(&locked);
    unlocked["passphrase"] = PASSPHRASE.into();
    let make = json!({ "make": true, "hosts": hosts });
    add(&ann, "open", with(&open)).await;
    add(&ann, "locked", unlocked.clone()).await;
    add(&ann, "rsa", with(&file(&others[0]))).await;
    add(&ann, "ecdsa", with(&file(&others[1]))).await;
    add(&ann, "made", make.clone()).await;
    add(&root, "all", with(&open)).await;

    // The one that was made here, as the store has it.
    let made = serde_json::from_value(ids[4].clone()).unwrap();
    let stored = setup.state.secrets.get(made).await.unwrap();
    let SecretValue::SshKey(key) = &stored else {
        panic!("{stored:?}");
    };
    let key = PrivateKey::from_openssh(&*key.file()).unwrap();
    hidden.0.extend(traces(&secrets_of(&key)[0]));
    tracing::info!("{stored:?} {stored:#?}");
    let given: Given = serde_json::from_value(unlocked.clone()).unwrap();
    let given = given.read(&setup.state.ssh_keys, setup.ann).await;
    let given = given.ok().unwrap().whole().unwrap();
    tracing::info!("{given:?} {given:#?}");

    // What is refused, at every step.
    let begin = open.lines().next().unwrap();
    let mut damaged = bytes_of(&open);
    // The public half behind the secret one.
    let seed = damaged.windows(32).position(|part| part == SEED);
    damaged[seed.unwrap() + 40] ^= 1;
    let mut wrong = unlocked.clone();
    wrong["passphrase"] = format!("{PASSPHRASE}!").into();
    let mut both = with(&open);
    both["make"] = true.into();
    let mut no_host = with(&open);
    no_host["hosts"] = json!([]);
    let mut in_hosts = make.clone();
    in_hosts["hosts"] = json!([open]);
    let mut in_host_keys = make.clone();
    in_host_keys["host_keys"] = open.clone().into();
    let public = format!("{} {COMMENT}", ed25519().public);
    let mut unknown = make.clone();
    unknown[&open] = open.clone().into();
    let refused = [
        with(&locked),
        wrong,
        both,
        no_host,
        in_hosts,
        in_host_keys,
        unknown,
        with(&public),
        with(PASSPHRASE),
        with(&open[..200]),
        with(&open.replace(begin, "")),
        with(&open.replace("OPENSSH", "RSA")),
        with(&open.replace("OPENSSH", COMMENT)),
        with(&common::ssh_keys::armored(&damaged)),
        with(&open.repeat(100)),
        json!({ "private_key": [open], "hosts": hosts }),
        json!({ "private_key": open, "hosts": hosts, "make": open }),
        json!({ "private_key": open, "passphrase": 7, "hosts": hosts }),
        json!(open),
    ];
    let path = |id: &Value| format!("/api/secrets/{}", id.as_str().unwrap());
    for ssh_key in refused {
        for (by, method, path) in [
            (&bob, Method::POST, "/api/secrets".to_owned()),
            (&ann, Method::PUT, path(&ids[0])),
        ] {
            let mut body = json!({ "name": "refused", "ssh_key": ssh_key });
            if method == Method::POST {
                body["scope"] = "user".into();
            }
            let reply = by.send(method, &path, Some(body)).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
            answers.push(reply.text().to_owned());
        }
    }
    let value = json!({ "scope": "user", "name": "a", "value": { "ssh_key": with(&open) } });
    let twice = json!({ "scope": "global", "name": "all", "ssh_key": with(&open) });
    for (body, status) in [
        (value, StatusCode::BAD_REQUEST),
        (twice, StatusCode::CONFLICT),
    ] {
        let reply = root.send(Method::POST, "/api/secrets", Some(body)).await;
        assert_eq!(reply.status, status, "{}", reply.text());
        answers.push(reply.text().to_owned());
    }

    // Changes, also of what others see, and a system that has it.
    let to = json!(["git.example.com", "box"]);
    for ssh_key in [json!({ "hosts": to }), with(&open)] {
        let body = json!({ "name": "all", "ssh_key": ssh_key });
        let reply = root.send(Method::PUT, &path(&ids[5]), Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }
    let of_system = format!("/api/systems/{}/secrets", setup.system.0);
    let listed = ann.get("/api/secrets").await.json();
    let listed = listed.as_array().unwrap().iter();
    let seen = listed.map(|one| {
        (
            one["id"].as_str().unwrap().to_owned(),
            one["version"].clone(),
        )
    });
    let seen: serde_json::Map<_, _> = seen.filter(|(id, _)| ids.contains(&json!(id))).collect();
    let version = version(&ann, &of_system).await;
    let body = json!({ "secret_ids": ids, "seen": seen, "version": version });
    let reply = ann.send(Method::PUT, &of_system, Some(body)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    setup.terminal().await;
    let on_system = {
        let tmux = setup.fake.tmux();
        assert_eq!(tmux.ssh_keys.len(), 6);
        // All but the one that writes the files, which has to have them.
        let each = tmux.commands.iter().zip(&tmux.environments);
        let rest = each.filter(|((_, command), _)| !command.contains(&"triple-c-keys".into()));
        let environments: Vec<_> = rest.map(|(_, environment)| environment).collect();
        assert_eq!(environments.len(), tmux.commands.len() - 1);
        format!("{:?} {environments:?} {:?}", tmux.commands, tmux.ssh)
    };
    hidden.assert_not_in(&on_system, "a system");

    let gets = table().into_iter().filter(|r| r.method == Method::GET);
    let mut count = 0;
    for route in gets {
        let path = route.path.replace("{id}", &setup.system.0.to_string());
        for client in [&ann, &root] {
            let reply = client.get(&path).await;
            answers.push(String::from_utf8_lossy(&reply.body).into_owned());
        }
        count += 1;
    }
    assert!(count > 20);
    // One that cannot be opened is reported.
    sqlx::query("UPDATE secrets SET sealed = $1 WHERE name = 'open'")
        .bind(SEED.to_vec())
        .execute(pool)
        .await
        .unwrap();
    let id = serde_json::from_value(ids[0].clone()).unwrap();
    let error = setup.state.secrets.get(id).await.unwrap_err();
    answers.push(format!("{error:?} {error:#}"));
    let body = json!({ "name": "open", "ssh_key": { "hosts": to } });
    let reply = ann.send(Method::PUT, &path(&ids[0]), Some(body)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    answers.push(reply.text().to_owned());
    sqlx::query("UPDATE secrets SET sealed = '\\x01' WHERE name = 'open'")
        .execute(pool)
        .await
        .unwrap();
    for id in &ids {
        let by = if *id == ids[5] { &root } else { &ann };
        let reply = by.send(Method::DELETE, &path(id), None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        if *id == ids[0] {
            // All tables, while there are most rows in them.
            let tables: Vec<String> = sqlx::query_scalar(
                "SELECT table_name::text FROM information_schema.tables
                 WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            assert!(tables.len() > 20);
            for table in tables {
                let rows = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM {table} t");
                let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
                    .fetch_one(pool)
                    .await
                    .unwrap();
                hidden.assert_not_in(&rows, &table);
            }
        }
    }
    let entries: String =
        sqlx::query_scalar("SELECT string_agg(a::text, ' ') FROM activity a WHERE action LIKE $1")
            .bind("%_secret%")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(entries.contains("SHA256:"), "{entries}");
    hidden.assert_not_in(&entries, "the activity");
    for answer in &answers {
        hidden.assert_not_in(answer, "an answer");
    }
    let text = log.take();
    assert!(text.contains("INSERT INTO secrets") && text.contains("SshKey"));
    hidden.assert_not_in(&text, "the log");
    setup.finish().await;
}
