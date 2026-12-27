//! That the API token is in no text, whatever Proxmox answers. In a test binary
//! of its own, which has the whole process's log to itself.

use axum::body::Body;
use axum::http::{header, Response};
use hyper::ext::ReasonPhrase;
use serde_json::json;
use tracing::Level;
use triple_c_web::proxmox::{ApiToken, Expected, Force, Marks, NotOurs, Proxmox, PveError, Upid};
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::log::Log;
use common::machine::until;
use common::proxmox::{node, vmid, FakeProxmox, Seen, API_TOKEN, POOL, STORAGE, TEMPLATE};

const FILE: &str = "marker-7d1f";

/// The token's secret, or most of it, however it is written.
fn holds_token(text: &str) -> bool {
    let plain: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
    let plain = plain.to_ascii_lowercase().replace("2d", "");
    plain.contains("feedc0d") || plain.contains("fa4efa4e")
}

/// Repeats the whole request, as a proxy or a debugging Proxmox could.
fn repeat(seen: &Seen, status: u16, written: fn(&str) -> String) -> Response<Body> {
    let headers = format!("{:?} {}", seen.headers, seen.body);
    let authorization = seen.headers[header::AUTHORIZATION].to_str().unwrap();
    let text = written(&format!("{authorization} {headers}")).replace('\n', " ");
    let body = json!({ "data": { "version": text }, "message": text, "errors": { "a": text } });
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = status.try_into().unwrap();
    let reason = written(authorization);
    let reason = ReasonPhrase::try_from(reason.into_bytes()).unwrap();
    response.extensions_mut().insert(reason);
    response
}

#[tokio::test]
async fn the_token_is_in_no_text() {
    // Nobody's: a proxy from the environment would be told where Proxmox is,
    // and every call below would fail.
    std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:1");
    let log = Log::capture(Level::TRACE);
    let fake = FakeProxmox::start().await;
    let token = ApiToken::parse(API_TOKEN).unwrap();
    let proxmox = fake.client();
    let mut texts = vec![format!("{token:?} {proxmox:?} {proxmox:#?}")];
    let secret = API_TOKEN.split_once('=').unwrap().1;
    for bad in [
        secret.to_owned(),
        format!("{API_TOKEN}0"),
        format!("tcw={secret}"),
    ] {
        let error = ApiToken::parse(&bad).unwrap_err();
        texts.push(format!("{error} {error:?}"));
    }
    let bad = format!("https://{secret}@pve.example.com").parse().unwrap();
    let error = Proxmox::new(&bad, None, &token).unwrap_err();
    texts.push(format!("{error:?}"));
    let error = Proxmox::new(&fake.url, Some(API_TOKEN), &token).unwrap_err();
    texts.push(format!("{error:?}"));

    // A VM to act on, while all is well.
    let expected = Expected {
        installation: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        vmid: vmid(8200),
        node: node(),
        pool: POOL.into(),
    };
    let tags = triple_c_web::proxmox::tags(expected.installation, expected.system).join(";");
    let disk = format!("{STORAGE}:vm-8200-disk-0");
    let config = [("tags", &*tags), ("agent", "1"), ("scsi0", &disk)];
    fake.add_guest(8200, Some(POOL), &config);
    let owned = proxmox.prove(&expected, Marks::Tags).await.unwrap();
    texts.push(format!("{owned:?}"));
    proxmox.start(&owned).await.unwrap();
    until(|| fake.is_running(8200)).await;

    // What is asked and done about snapshots.
    let snapshot = SnapshotId(Uuid::new_v4()).name();
    let task = Upid::new("UPID:node1:0001:0002:0003:qmrollback:8200:tcw@pve!web:").unwrap();
    for status in [200, 400, 403, 500] {
        fake.answer(move |seen| repeat(seen, status, |text| text.into()));
        let errors = [
            NotOurs::from(proxmox.snapshots(&owned).await.unwrap_err()),
            proxmox.can_snapshot(&owned).await.unwrap_err().into(),
            proxmox.settings(&owned).await.unwrap_err().into(),
            proxmox
                .settings_of(&owned, &snapshot)
                .await
                .unwrap_err()
                .into(),
            proxmox
                .task_if_known(&node(), &task)
                .await
                .unwrap_err()
                .into(),
            proxmox.take_snapshot(&owned, &snapshot).await.unwrap_err(),
            proxmox.roll_back(&owned, &snapshot).await.unwrap_err(),
            proxmox
                .drop_snapshot(&owned, &snapshot, Force::NeverComplete)
                .await
                .unwrap_err(),
        ];
        texts.push(format!("{errors:?}"));
    }

    // Every kind of failure, in several ways of writing.
    let written: [fn(&str) -> String; 5] = [
        |text| text.into(),
        |text| text.to_uppercase(),
        |text| text.replace('-', ""),
        |text| text.replace('-', "%2D"),
        // So that only the secret's first characters are left when it is cut off.
        |text| {
            format!(
                "{}{text}",
                "x".repeat(500 - "PVEAPIToken=tcw@pve!web=feedc0d".len())
            )
        },
    ];
    for write in written {
        for status in [200, 302, 400, 401, 403, 500, 501, 595] {
            fake.answer(move |seen| repeat(seen, status, write));
            let error = proxmox.version().await.unwrap_err();
            let not_ours = NotOurs::from(error);
            texts.push(format!("{error} {error:?} {not_ours} {not_ours:?}"));
            let unproven = proxmox.prove(&expected, Marks::Tags).await.unwrap_err();
            texts.push(format!("{unproven} {unproven:?}"));
            let new = vmid(8201);
            let clone = proxmox.clone_template(vmid(TEMPLATE), new, "a", "b", POOL);
            texts.push(format!("{:?}", clone.await.unwrap_err()));
            let content = Zeroizing::new(FILE.to_owned());
            let file = proxmox.agent_write(&owned, "/a", content);
            texts.push(format!("{:?}", file.await));
        }
    }
    // Where it would be taken for something that may be shown.
    let version = format!("9.{secret}");
    fake.answer(move |_| {
        let body = json!({ "data": { "version": version } });
        Response::new(Body::from(body.to_string()))
    });
    assert_eq!(proxmox.version().await, Err(PveError::Broken));
    // A file for the guest, repeated without the token.
    fake.answer(|seen| {
        let mut response = Response::new(Body::from(seen.body.clone()));
        *response.status_mut() = 500.try_into().unwrap();
        response
    });
    let content = Zeroizing::new(FILE.to_owned());
    let file = proxmox.agent_write(&owned, "/a", content).await;
    assert_eq!(file, Err(NotOurs::Pve(PveError::Refused(500))));
    // One that ends in the middle of an answer, and no answer at all.
    fake.answer(|_| {
        let mut response = Response::new(Body::from(API_TOKEN));
        let length = header::HeaderValue::from_static("9999");
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, length);
        response
    });
    assert!(proxmox.version().await.is_err());

    // Something is logged, and it is of use.
    let logged = log.take();
    assert!(logged.contains("Proxmox: GET /version: "), "{logged}");
    assert!(logged.contains("(not logged: it holds the API token)"));
    texts.push(logged);
    for text in &texts {
        for line in text.lines() {
            assert!(!holds_token(line), "{line}");
            assert!(!line.contains(FILE), "{line}");
        }
    }

    // What holds no token is logged, but not for ever, and on one line.
    fake.answer(|_| {
        let text = format!("the reason\n\u{1b}[31m{}", "y".repeat(2000));
        let mut response = Response::new(Body::from(text));
        *response.status_mut() = 500.try_into().unwrap();
        response
    });
    assert_eq!(proxmox.version().await, Err(PveError::Refused(500)));
    let logged = log.take();
    let line = logged
        .lines()
        .find(|line| line.contains("the reason"))
        .unwrap();
    assert!(!line.contains('\u{1b}') && line.contains("[31m"), "{line}");
    let shown = line.matches('y').count();
    assert!((400..=500).contains(&shown), "{shown}");
}
