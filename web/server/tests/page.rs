//! The page the service shows in a browser.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use sqlx::postgres::PgPoolOptions;
use triple_c_web::routes::router;

mod common;

use common::{send, Reply};

/// Without a database: the page is the same for everybody.
async fn get(path: &str) -> Reply {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1/unused")
        .unwrap();
    let request = Request::get(path).body(Body::empty()).unwrap();
    send(&router(common::state(pool)), request).await
}

#[tokio::test]
async fn the_page_and_its_script_are_served_with_their_types() {
    for (path, kind) in [
        ("/", "text/html; charset=utf-8"),
        ("/app.js", "text/javascript; charset=utf-8"),
    ] {
        let reply = get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert_eq!(reply.headers[header::CONTENT_TYPE], kind, "{path}");
        let policy = &reply.headers[header::CONTENT_SECURITY_POLICY];
        assert!(policy.to_str().unwrap().contains("default-src 'self'"));
    }
}

#[tokio::test]
async fn the_page_has_no_inline_script_or_style_and_needs_nothing_from_elsewhere() {
    let page = get("/").await;
    let page = page.text();
    // The policy would block them.
    assert_eq!(page.matches("<script").count(), 1, "{page}");
    assert!(page.contains(r#"<script src="/app.js" defer></script>"#));
    assert!(!page.contains("<style") && !page.contains("style="));
    assert!(page.contains(r#"href="/auth/sign-in""#));
    // Shown by the script to somebody who is signed in.
    assert!(page.contains(r#"<button id="sign-out" type="button" hidden>"#));
    let script = get("/app.js").await;
    for text in [page, script.text()] {
        assert!(!text.contains("http://") && !text.contains("https://"));
    }
    // What the provider says about the user is only ever text.
    let script = script.text();
    for unsafe_way in ["innerHTML", "outerHTML", "insertAdjacentHTML", "write("] {
        assert!(!script.contains(unsafe_way), "{unsafe_way}");
    }
    assert!(script.contains("textContent") && script.contains("/api/me"));
    assert!(script.contains(r#"fetch("/api/sign-out", { method: "POST" })"#));
}
