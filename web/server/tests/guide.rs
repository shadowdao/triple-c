//! Takes the pictures of `web/docs/user-guide.md` anew, from the real page with made-up
//! people and projects. It tests nothing, so it runs only when it is called, after
//! `web/e2e/page/run.sh` has fetched the browser once:
//!
//! ```text
//! PICTURES=/path/to/web/docs/pictures CHROMIUM=/path/to/chrome-headless-shell \
//!     cargo test --locked --test guide -- --ignored
//! ```

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use uuid::Uuid;

mod common;

use common::browser::in_browser;
use common::creation::Site;
use common::ports::BASE;
use common::stt::Stt;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes the pictures of the user guide: see above"]
async fn pictures() {
    let stt = Stt::start().await;
    let settings = [("TCW_DICTATION_URL", stt.url.as_str()), BASE];
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, &settings).await;
    let pool = site.pool();
    for change in [
        "UPDATE voice_rules SET dictation = true WHERE oidc_group IS NULL",
        "UPDATE users SET groups = '{developers}' WHERE NOT is_admin",
        // In these tests nobody has limits. A reader of the guide sees the usual ones.
        "UPDATE limits SET max_systems = 3, max_cores = 8, max_memory_mib = 16384",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }
    for (who, group) in [
        ("bob", "developers"),
        ("cleo", "developers"),
        ("dora", "leads"),
    ] {
        common::add_user(pool, who, false, &[group]).await;
    }
    let large = json!({ "name": "Large", "cores": 4, "memory_mib": 8192, "data_gib": 60 });
    let sizes = format!("/api/platforms/{}/sizes", site.platform);
    let reply = site.admin.send(Method::POST, &sizes, Some(large)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());

    let fake = &site.setup.fake;
    let done = json!({ "event": "Stop", "ago": 1500,
        "message": "All 14 links in the handbook work now. Two were wrong." });
    for (name, says) in [
        (
            "checkout",
            json!({ "status": "waiting", "waitingFor": "permission prompt" }),
        ),
        ("handbook", json!({ "status": "idle", "hook": done })),
        ("tests", json!({ "status": "busy" })),
    ] {
        fake.add_agent(Uuid::new_v4(), name, says);
    }
    fake.listen(false, 3000, "HTTP/1.1 200 OK\r\n\r\n");
    fake.listen(false, 5432, "");
    let talked = |title: &str, folder: &str, hours: u32| {
        json!({ "id": Uuid::new_v4(), "title": title, "folder": folder, "folder_is": "there",
                "ago": hours * 3600 + 60 })
    };
    fake.tmux().conversations = vec![
        talked("Fix the total in the shopping cart", "/workspace/shop", 3),
        talked("Why is the search slow?", "/workspace/shop", 26),
        talked(
            "Write the handbook for new people",
            "/workspace/handbook",
            74,
        ),
    ];
    in_browser(&site, "e2e/page/guide.mjs", &[]).await;
    site.finish().await;
}
