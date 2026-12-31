//! The page the service shows in a browser.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use triple_c_web::routes::router;

mod common;

use common::ports::BASE;
use common::{send, Reply};

/// Without a database: the page is the same for everybody.
async fn get(path: &str) -> Reply {
    ask(Request::get(path).body(Body::empty()).unwrap()).await
}

/// Of a service that has addresses for ports, or there would be no page that leads to one.
async fn ask(request: Request<Body>) -> Reply {
    ask_with(&[BASE], request).await
}

async fn ask_with(settings: &[(&str, &str)], request: Request<Body>) -> Reply {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1/unused")
        .unwrap();
    send(&router(common::state_with(pool, settings)), request).await
}

#[tokio::test]
async fn the_page_and_its_script_are_served_with_their_types() {
    for (path, kind) in [
        ("/", "text/html; charset=utf-8"),
        ("/app.js", "text/javascript; charset=utf-8"),
        ("/app.css", "text/css; charset=utf-8"),
        ("/logo.svg", "image/svg+xml"),
        ("/shell.js", "text/javascript; charset=utf-8"),
        ("/terminal", "text/html; charset=utf-8"),
        ("/terminal.js", "text/javascript; charset=utf-8"),
        ("/write.js", "text/javascript; charset=utf-8"),
        ("/touch.js", "text/javascript; charset=utf-8"),
        ("/dictate.js", "text/javascript; charset=utf-8"),
        ("/aloud.js", "text/javascript; charset=utf-8"),
        ("/capture.js", "text/javascript; charset=utf-8"),
        ("/call.js", "text/javascript; charset=utf-8"),
        ("/call-sound.js", "text/javascript; charset=utf-8"),
        ("/voice-admin.js", "text/javascript; charset=utf-8"),
        ("/platform-aws.js", "text/javascript; charset=utf-8"),
        ("/manage.js", "text/javascript; charset=utf-8"),
        ("/updates.js", "text/javascript; charset=utf-8"),
        ("/backends.js", "text/javascript; charset=utf-8"),
        ("/waking.js", "text/javascript; charset=utf-8"),
        ("/backend-rules.js", "text/javascript; charset=utf-8"),
        ("/teams.js", "text/javascript; charset=utf-8"),
        ("/settings.js", "text/javascript; charset=utf-8"),
        ("/memory.js", "text/javascript; charset=utf-8"),
        ("/agents.js", "text/javascript; charset=utf-8"),
        ("/device.js", "text/javascript; charset=utf-8"),
        ("/worker.js", "text/javascript; charset=utf-8"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon-192.png", "image/png"),
        ("/icon-512.png", "image/png"),
        ("/icon-maskable.png", "image/png"),
        ("/icon-apple.png", "image/png"),
        ("/badge.png", "image/png"),
        ("/systems.js", "text/javascript; charset=utf-8"),
        ("/sign-in.js", "text/javascript; charset=utf-8"),
        ("/finish", "text/html; charset=utf-8"),
        ("/finish.js", "text/javascript; charset=utf-8"),
        ("/ports.js", "text/javascript; charset=utf-8"),
        ("/files.js", "text/javascript; charset=utf-8"),
        ("/uploads.js", "text/javascript; charset=utf-8"),
        ("/open-page.js", "text/javascript; charset=utf-8"),
        ("/editor.js", "text/javascript; charset=utf-8"),
        ("/copies.js", "text/javascript; charset=utf-8"),
        ("/move", "text/html; charset=utf-8"),
        ("/move.js", "text/javascript; charset=utf-8"),
        ("/editor-admin.js", "text/javascript; charset=utf-8"),
        ("/extension/privacy", "text/html; charset=utf-8"),
        ("/admin", "text/html; charset=utf-8"),
        ("/admin.js", "text/javascript; charset=utf-8"),
        ("/xterm.js", "text/javascript; charset=utf-8"),
        ("/xterm-addon-fit.js", "text/javascript; charset=utf-8"),
        ("/xterm.css", "text/css; charset=utf-8"),
    ] {
        let reply = get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert_eq!(reply.headers[header::CONTENT_TYPE], kind, "{path}");
        let policy = &reply.headers[header::CONTENT_SECURITY_POLICY];
        assert!(policy.to_str().unwrap().contains("default-src 'self'"));
    }
}

/// Or a page that somebody opens after an update could run with a script of
/// before it.
#[tokio::test]
async fn a_browser_asks_each_time_whether_its_copy_is_still_right() {
    let mut tags = Vec::new();
    for path in [
        "/",
        "/app.css",
        "/terminal",
        "/systems.js",
        "/xterm.js",
        "/worker.js",
        "/manifest.webmanifest",
        "/badge.png",
    ] {
        let reply = get(path).await;
        assert_eq!(reply.headers[header::CACHE_CONTROL], "no-cache", "{path}");
        let tag = reply.headers[header::ETAG].to_str().unwrap().to_owned();
        for (known, status) in [
            (tag.clone(), StatusCode::NOT_MODIFIED),
            (format!("\"x\", W/{tag}"), StatusCode::NOT_MODIFIED),
            ("\"x\"".into(), StatusCode::OK),
        ] {
            let request = Request::get(path).header(header::IF_NONE_MATCH, &known);
            let reply = ask(request.body(Body::empty()).unwrap()).await;
            assert_eq!(reply.status, status, "{path}: {known}");
            assert_eq!(reply.body.is_empty(), status != StatusCode::OK);
            assert_eq!(reply.headers[header::ETAG], tag);
        }
        tags.push(tag);
    }
    // Each answer of the API says the version that the page has.
    let reply = get("/api/me").await;
    let version = reply.headers["x-page-version"].to_str().unwrap();
    assert_eq!(tags[0], format!("\"{version}\""));
    let page = get("/terminal").await;
    let meta = format!("<meta name=\"version\" content=\"{version}\">");
    assert!(page.text().contains(&meta));
}

/// The ways to make HTML of a text, or to run it.
const UNSAFE_WAYS: [&str; 7] = [
    "innerHTML",
    "outerHTML",
    "insertAdjacentHTML",
    "document.write",
    "eval(",
    "Function(",
    "setAttribute",
];

/// The policy would block them.
fn has_nothing_inline(page: &str) -> bool {
    !page.contains("<style") && !page.contains("style=") && !page.contains("<script>")
}

#[tokio::test]
async fn the_sign_in_page_has_nothing_inline() {
    let page = get("/").await;
    let page = page.text();
    assert!(has_nothing_inline(page));
    assert_eq!(page.matches("<script").count(), 1, "{page}");
    assert!(page.contains(r#"<script src="/app.js" defer></script>"#));
    assert!(page.contains(r#"href="/auth/sign-in""#));
    let script = get("/app.js").await;
    let script = script.text();
    assert!(script.contains("textContent") && script.contains("/api/me"));
}

/// Somebody who comes back from the provider in vain sees it. Without a state
/// in its address nothing is looked up.
#[tokio::test]
async fn a_failed_sign_in_has_a_page_with_the_reason_and_nothing_inline() {
    let reply = get("/auth/callback").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let page = reply.text();
    assert!(has_nothing_inline(page) && !page.contains("<script"));
    assert!(page.contains("<h1>Sign-in failed</h1>"));
    assert!(page.contains("<p>This sign-in has expired, was already used, or was started"));
    assert!(!page.contains("{message}"));
    assert!(page.contains(r#"href="/app.css""#) && page.contains(r#"href="/auth/sign-in""#));
}

#[tokio::test]
async fn the_pages_need_nothing_from_elsewhere() {
    for path in [
        "/",
        "/app.js",
        "/app.css",
        "/shell.js",
        "/terminal",
        "/terminal.js",
        "/write.js",
        "/touch.js",
        "/dictate.js",
        "/aloud.js",
        "/capture.js",
        "/call.js",
        "/call-sound.js",
        "/voice-admin.js",
        "/platform-aws.js",
        "/manage.js",
        "/updates.js",
        "/backends.js",
        "/waking.js",
        "/settings.js",
        "/variables.js",
        "/memory.js",
        "/agents.js",
        "/device.js",
        "/worker.js",
        "/systems.js",
        "/sign-in.js",
        "/finish",
        "/finish.js",
        "/ports.js",
        "/files.js",
        "/uploads.js",
        "/open-page.js",
        "/port",
        "/editor",
        "/port.js",
        "/editor.js",
        "/copies.js",
        "/move.js",
        "/move",
        "/open-editor.js",
        "/editor-admin.js",
        "/extension/privacy",
        "/admin",
        "/backend-rules.js",
        "/teams.js",
        "/admin.js",
        "/auth/callback",
    ] {
        let reply = get(path).await;
        let mut text = reply.text().to_owned();
        // Where somebody can go by a click. No page asks for them itself.
        for link in [
            "https://aws.amazon.com/bedrock/pricing/",
            "https://docs.aws.amazon.com/bedrock/latest/userguide/inference-profiles-support.html",
        ] {
            text = text.replace(&format!("\", \"{link}\"]"), "");
        }
        for elsewhere in ["http://", "https://", "url(", "@import"] {
            assert!(!text.contains(elsewhere), "{path}: {elsewhere}");
        }
    }
}

/// What the provider, the service and a system say is only ever text.
#[tokio::test]
async fn the_scripts_make_no_html() {
    for path in [
        "/app.js",
        "/shell.js",
        "/terminal.js",
        "/write.js",
        "/touch.js",
        "/dictate.js",
        "/aloud.js",
        "/capture.js",
        "/call.js",
        "/call-sound.js",
        "/voice-admin.js",
        "/manage.js",
        "/updates.js",
        "/backends.js",
        "/waking.js",
        "/settings.js",
        "/variables.js",
        "/memory.js",
        "/agents.js",
        "/device.js",
        "/worker.js",
        "/systems.js",
        "/sign-in.js",
        "/finish.js",
        "/ports.js",
        "/files.js",
        "/uploads.js",
        "/open-page.js",
        "/port.js",
        "/editor.js",
        "/copies.js",
        "/move.js",
        "/open-editor.js",
        "/editor-admin.js",
        "/backend-rules.js",
        "/teams.js",
        "/admin.js",
    ] {
        let script = get(path).await;
        for unsafe_way in UNSAFE_WAYS {
            assert!(!script.text().contains(unsafe_way), "{path}: {unsafe_way}");
        }
    }
}

/// Or it would say that the connection is lost, and ask whether the session is
/// over.
#[tokio::test]
async fn the_page_says_why_it_is_not_attached() {
    let script = get("/terminal.js").await;
    for (code, text) in [
        (4429, "Too much is going on on your systems."),
        (4503, "The system is not connected."),
        (4513, "The service is full."),
    ] {
        let case = format!("case {code}:\n      attachLater(mine, \"{text}\");");
        assert!(script.text().contains(&case), "{code}");
    }
}

/// An owner is told of a state in words, not in the API's.
#[tokio::test]
async fn the_page_has_words_for_every_state_and_step() {
    use triple_c_web::machines::SystemState::*;
    let script = get("/systems.js").await;
    let has = |name: &str| script.text().contains(&format!("\n  [\"{name}\", "));
    for state in [
        Creating,
        Starting,
        Running,
        Unreachable,
        Stopping,
        Stopped,
        Rebuilding,
        Restoring,
        Updating,
        Deleting,
        Failed,
    ] {
        assert!(has(state.as_str()), "{}", state.as_str());
    }
    let noted = "// What is noted";
    let steps = [
        steps(include_str!("../src/machines/create.rs"), "impl "),
        steps(include_str!("../src/machines/on_proxmox/create.rs"), noted),
        steps(include_str!("../src/machines/on_ec2/create.rs"), noted),
    ]
    .concat();
    assert_eq!(steps.len(), 10, "{steps:?}");
    for step in steps {
        assert!(has(step), "{step}");
    }
    // It says which step of how many this is, so these are in their order.
    let steps = self::steps(include_str!("../src/machines/on_proxmox/rebuild.rs"), noted);
    let named = |map: &str| -> Vec<&str> {
        let (_, map) = script
            .text()
            .split_once(&format!("const {map} = new Map([\n"))
            .unwrap();
        let (map, _) = map.split_once("\n]);").unwrap();
        map.lines()
            .map(|line| line.split('"').nth(1).unwrap())
            .collect()
    };
    assert_eq!([named("REBUILD"), named("GOING_BACK")].concat(), steps);
    assert_eq!(named("GOING_BACK")[0], "shut_out");
}

/// How far an update is, in the words of the API.
#[tokio::test]
async fn the_page_has_words_for_every_step_of_an_update() {
    let source = include_str!("../src/machines/update.rs");
    let (_, progress) = source.split_once("fn progress(").unwrap();
    let (progress, _) = progress.split_once("json!(").unwrap();
    let words: Vec<&str> = progress
        .lines()
        .filter_map(|line| line.split_once("=> \""))
        .map(|(_, word)| word.split('"').next().unwrap())
        .collect();
    assert_eq!(words.len(), 8, "{words:?}");
    let script = get("/updates.js").await;
    for word in words {
        let entry = format!("\n  [\"{word}\", ");
        assert!(script.text().contains(&entry), "{word}");
    }
}

/// Those that a job's source names, up to `end`: what follows is what it notes.
fn steps(source: &'static str, end: &str) -> Vec<&'static str> {
    let (names, _) = source.split_once(end).unwrap();
    names
        .lines()
        .map(|line| line.strip_prefix("pub(super) ").unwrap_or(line))
        .filter_map(|line| line.strip_prefix("const ")?.split('"').nth(1))
        .collect()
}

/// Everything else counts as use of the session, which would then not end while
/// the page is open.
#[tokio::test]
async fn the_page_asks_by_itself_only_for_what_is_no_use_of_the_session() {
    let script = get("/systems.js").await;
    let looks: Vec<&str> = script
        .text()
        .split("async function look")
        .skip(1)
        .map(|rest| rest.split_once("\n}\n").unwrap().0)
        .collect();
    assert_eq!(looks.len(), 2);
    for call in looks.iter().flat_map(|look| look.split("ask(").skip(1)) {
        let (path, _) = call.split_once(')').unwrap();
        let paths = [r#""/api/systems""#, "path"];
        assert!(paths.contains(&path), "{path}");
    }
}

/// The same for what is asked about the agents, on whichever part of the page.
#[tokio::test]
async fn the_overview_asks_for_nothing_else_and_has_words_for_every_state() {
    use triple_c_web::reports::State::*;
    let script = get("/agents.js").await;
    let script = script.text();
    let calls: Vec<&str> = script.split("fetch(").skip(1).collect();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with(r#""/api/agents", { cache: "no-store","#));
    for other_way in [" ask(", "change(", "XMLHttpRequest", "sendBeacon"] {
        assert!(!script.contains(other_way), "{other_way}");
    }
    for state in [
        Starting,
        Working,
        NeedsYou,
        Done,
        Failed,
        Ready,
        Ended,
        Unknown,
        NotConnected,
    ] {
        let name = serde_json::to_string(&state).unwrap();
        assert!(script.contains(&format!("\n  [{name}, ")), "{name}");
    }
}

/// Whoever installs it gets the page, with pictures that are there.
#[tokio::test]
async fn the_page_can_be_installed() {
    let manifest = get("/manifest.webmanifest").await.json();
    assert_eq!(manifest["start_url"], "/terminal");
    assert_eq!(manifest["display"], "standalone");
    let icons = manifest["icons"].as_array().unwrap();
    assert_eq!(icons.len(), 3);
    for icon in icons {
        let picture = get(icon["src"].as_str().unwrap()).await;
        let part = |at: usize| u32::from_be_bytes(picture.body[at..at + 4].try_into().unwrap());
        assert_eq!(icon["sizes"], format!("{}x{}", part(16), part(20)));
    }
    for page in ["/", "/terminal", "/admin"] {
        let page = get(page).await;
        assert!(page
            .text()
            .contains(r#"<link rel="manifest" href="/manifest.webmanifest">"#));
        assert!(page.text().contains(r#"href="/icon-apple.png""#));
    }
}

/// It could give somebody a page of before an update, or of whoever was signed in
/// before.
#[tokio::test]
async fn the_worker_has_no_part_in_how_pages_are_loaded_and_keeps_nothing() {
    let worker = get("/worker.js").await;
    for part in [
        "\"fetch\"",
        "caches",
        "indexedDB",
        "importScripts",
        "fetch(",
    ] {
        assert!(!worker.text().contains(part), "{part}");
    }
    assert!(worker.text().contains("skipWaiting()"));
    let script = get("/device.js").await;
    assert!(script.text().contains(r#"updateViaCache: "none""#));
}

/// xterm.js puts its colours and sizes into style elements of its own.
#[tokio::test]
async fn only_the_terminal_page_allows_inline_styles_and_none_inline_scripts() {
    for path in [
        "/",
        "/app.js",
        "/app.css",
        "/logo.svg",
        "/shell.js",
        "/auth/callback",
        "/terminal",
        "/terminal.js",
        "/write.js",
        "/touch.js",
        "/dictate.js",
        "/aloud.js",
        "/capture.js",
        "/call.js",
        "/call-sound.js",
        "/voice-admin.js",
        "/manage.js",
        "/updates.js",
        "/backends.js",
        "/waking.js",
        "/settings.js",
        "/variables.js",
        "/memory.js",
        "/agents.js",
        "/device.js",
        "/worker.js",
        "/systems.js",
        "/sign-in.js",
        "/finish",
        "/finish.js",
        "/ports.js",
        "/files.js",
        "/uploads.js",
        "/open-page.js",
        "/port",
        "/editor",
        "/port.js",
        "/editor.js",
        "/copies.js",
        "/move.js",
        "/move",
        "/open-editor.js",
        "/editor-admin.js",
        "/extension/privacy",
        "/admin",
        "/backend-rules.js",
        "/teams.js",
        "/admin.js",
        "/terminal/",
        "/x",
    ] {
        let reply = get(path).await;
        let policy = reply.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let styles = policy.contains("style-src 'self' 'unsafe-inline'");
        assert_eq!(styles, path == "/terminal", "{path}");
        let unsafe_parts = policy.matches("unsafe").count();
        assert_eq!(unsafe_parts, usize::from(styles), "{path}: {policy}");
        for part in [
            "default-src 'self'",
            "form-action 'self'",
            "frame-ancestors 'none'",
            "base-uri 'none'",
            "object-src 'none'",
        ] {
            assert!(policy.split("; ").any(|p| p == part), "{path}: {policy}");
        }
        assert!(!policy.contains("script-src"), "{path}: {policy}");
    }
}

#[tokio::test]
async fn the_terminal_page_has_its_scripts_and_nothing_inline() {
    let page = get("/terminal").await;
    let page = page.text();
    assert!(has_nothing_inline(page));
    let scripts = [
        "/xterm.js",
        "/xterm-addon-fit.js",
        "/shell.js",
        "/terminal.js",
        "/write.js",
        "/touch.js",
        "/dictate.js",
        "/aloud.js",
        "/call.js",
        "/manage.js",
        "/updates.js",
        "/sign-in.js",
        "/ports.js",
        "/files.js",
        "/uploads.js",
        "/editor.js",
        "/copies.js",
        "/open-page.js",
        "/backends.js",
        "/waking.js",
        "/settings.js",
        "/variables.js",
        "/memory.js",
        "/agents.js",
        "/device.js",
        "/systems.js",
    ];
    assert_eq!(page.matches("<script").count(), scripts.len());
    for script in scripts {
        let tag = format!(r#"<script src="{script}" defer></script>"#);
        assert!(page.contains(&tag), "{script}");
    }
    assert!(page.contains(r#"<button id="sign-out" type="button">"#));
    let script = get("/shell.js").await;
    let script = script.text();
    assert!(script.contains(r#"fetch("/api/sign-out", { method: "POST" })"#));
}

/// Nothing on the page may run before the address is out of the browser's own.
#[tokio::test]
async fn the_page_that_finishes_a_sign_in_takes_the_address_first() {
    let page = get("/finish").await;
    // So that whoever opened the tab cannot lead it on.
    assert_eq!(page.headers["cross-origin-opener-policy"], "same-origin");
    // The browser extension waits for exactly this, also without a session.
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(has_nothing_inline(page));
    let (before, _) = page
        .split_once(r#"<script src="/finish.js"></script>"#)
        .unwrap();
    assert!(!before.contains("src=") && !before.contains("href="));
    assert_eq!(page.matches("<script").count(), 3);
    let script = get("/finish.js").await;
    assert!(script.text().contains("history.replaceState(null"));
    // Nothing keeps it.
    for script in ["/finish.js", "/sign-in.js"] {
        let script = get(script).await;
        for place in ["Storage", "cookie", "console", "indexedDB", "caches"] {
            assert!(!script.text().contains(place), "{place}");
        }
    }
}

/// What people paste into the app has a code in it. Whoever opens it in a browser instead has
/// it in no history.
#[tokio::test]
async fn the_page_that_a_code_leads_to_takes_it_away_first() {
    let page = get("/move").await;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(has_nothing_inline(page));
    let script = r#"<script src="/move.js"></script>"#;
    let (before, _) = page.split_once(script).unwrap();
    assert!(!before.contains("src=") && !before.contains("href="));
    let script = get("/move.js").await;
    assert!(script.text().contains("history.replaceState(null"));
    // It is read by nobody, and so kept nowhere.
    for word in ["hash", "fetch", "Storage", "cookie", "console"] {
        assert!(!script.text().contains(word), "{word}");
    }
}

/// What can go wrong with a copy is said in words, and not in those of the program.
#[tokio::test]
async fn the_page_has_words_for_whatever_can_go_wrong_with_a_copy() {
    let script = get("/copies.js").await;
    let program = include_str!("../src/moves/program.rs");
    let (_, faults) = program.split_once("enum Fault {").unwrap();
    let (faults, _) = faults.split_once("\n}").unwrap();
    let mut words = Vec::new();
    for line in faults.lines().map(str::trim) {
        let Some(name) = line.strip_suffix(',') else {
            continue;
        };
        let mut word = String::new();
        for c in name.chars() {
            if c.is_uppercase() && !word.is_empty() {
                word.push('-');
            }
            word.extend(c.to_lowercase());
        }
        words.push(word);
    }
    assert!(words.len() > 15 && words.contains(&"went-back".into()));
    let (_, brings) = program.split_once("enum Brings {").unwrap();
    let (brings, _) = brings.split_once("\n}").unwrap();
    let brings = brings.split('"').skip(1).step_by(2);
    words.extend(brings.map(String::from));
    for word in words {
        let has = script.text().contains(&format!("\n  [\"{word}\", "));
        assert!(has, "{word}");
    }
}

/// The same for the page that leads to a port. What it keeps is for its own tab.
#[tokio::test]
async fn the_page_that_leads_to_a_port_takes_what_it_got_first() {
    let page = get("/port").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers["cross-origin-opener-policy"], "same-origin");
    let page = page.text();
    assert!(has_nothing_inline(page));
    let script = r#"<script src="/port.js"></script>"#;
    let (before, _) = page.split_once(script).unwrap();
    assert!(!before.contains("src=") && !before.contains("href="));
    assert_eq!(page.matches("<script").count(), 2);
    let script = get("/port.js").await;
    assert!(script.text().contains("history.replaceState(null"));
    for place in ["localStorage", "cookie =", "console", "indexedDB", "caches"] {
        assert!(!script.text().contains(place), "{place}");
    }
}

#[tokio::test]
async fn without_addresses_for_ports_no_page_leads_to_one() {
    for path in ["/port", "/port.js", "/editor", "/open-editor.js"] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let reply = ask_with(&[], request).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(reply.json()["error"], "not found", "{path}");
    }
}

#[tokio::test]
async fn the_page_that_leads_to_an_editor_has_its_scripts_and_nothing_inline() {
    let page = get("/editor").await;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(has_nothing_inline(page));
    assert_eq!(page.matches("<script").count(), 2);
    for script in ["/shell.js", "/open-editor.js"] {
        let tag = format!(r#"<script src="{script}" defer></script>"#);
        assert!(page.contains(&tag), "{script}");
    }
}

/// The list of ports is asked for only when somebody opens it or asks.
#[tokio::test]
async fn the_ports_are_not_looked_up_by_the_page_itself() {
    let script = get("/ports.js").await;
    for way in ["setTimeout", "setInterval", "follow(", "visibilitychange"] {
        assert!(!script.text().contains(way), "{way}");
    }
}

/// The stores' forms ask for its address, and people read it before they install
/// the extension.
#[tokio::test]
async fn the_privacy_statement_of_the_extension_is_the_one_in_stores_md() {
    let page = get("/extension/privacy").await;
    let page = page.text();
    assert!(has_nothing_inline(page) && !page.contains("<script"));
    // The same for every operator, whose name is not in it.
    assert!(!page.contains('{') && !page.contains(common::ORIGIN));

    let (_, main) = page.split_once("<main").unwrap();
    let (main, _) = main.split_once("</main>").unwrap();
    // One line for each heading and paragraph.
    let shown: Vec<&str> = main
        .lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (_, text) = line.split_once('>').unwrap();
            text.rsplit_once("</").unwrap().0
        })
        .collect();
    assert!(!shown.iter().any(|line| line.contains(['<', '&'])));

    let stores = concat!(env!("CARGO_MANIFEST_DIR"), "/../extension/STORES.md");
    let stores = std::fs::read_to_string(stores).unwrap();
    let (_, statement) = stores.split_once("\n## Privacy statement\n").unwrap();
    let (_, statement) = statement.split_once("\n```text\n").unwrap();
    let (statement, _) = statement.split_once("\n```\n").unwrap();
    let written: Vec<&str> = statement.lines().filter(|line| !line.is_empty()).collect();
    assert!(written.len() > 10);
    assert_eq!(shown, written);
}

/// It has the helpers of the terminal page, and no terminals.
#[tokio::test]
async fn the_admin_page_has_its_scripts_and_nothing_inline() {
    let page = get("/admin").await;
    let page = page.text();
    assert!(has_nothing_inline(page));
    let scripts = [
        "/shell.js",
        "/terminal.js",
        "/manage.js",
        "/backends.js",
        "/settings.js",
        "/variables.js",
        "/memory.js",
        "/updates.js",
        "/backend-rules.js",
        "/teams.js",
        "/voice-admin.js",
        "/editor-admin.js",
        "/platform-aws.js",
        "/admin.js",
    ];
    assert_eq!(page.matches("<script").count(), scripts.len());
    for script in scripts {
        let tag = format!(r#"<script src="{script}" defer></script>"#);
        assert!(page.contains(&tag), "{script}");
    }
    let version = get("/api/me").await;
    let version = version.headers["x-page-version"].to_str().unwrap();
    assert!(page.contains(&format!("<meta name=\"version\" content=\"{version}\">")));
}

#[tokio::test]
async fn the_admin_page_has_words_for_every_state() {
    use triple_c_web::machines::SystemState::*;
    let script = get("/admin.js").await;
    for state in [
        Creating,
        Starting,
        Running,
        Unreachable,
        Stopping,
        Stopped,
        Rebuilding,
        Restoring,
        Updating,
        Deleting,
        Failed,
    ] {
        let name = format!("\n  [\"{}\", ", state.as_str());
        assert!(script.text().contains(&name), "{}", state.as_str());
    }
}

#[tokio::test]
async fn the_pages_have_words_for_every_setting_and_mode() {
    use triple_c_web::settings::{Mode, Values};
    let script = get("/settings.js").await;
    let part = |start: &str| {
        let (_, rest) = script.text().split_once(start).unwrap();
        rest.split_once("\n]);").unwrap().0
    };
    let names = Values::default().to_map();
    let settings = part("const SETTINGS = new Map([");
    for name in names.keys() {
        assert!(settings.contains(&format!("\"{name}\"")), "{name}");
    }
    // From the one that lets Claude do least, as the service has them.
    let named = part("const MODES = new Map([\n").lines();
    // Refusals of the service call them the same.
    let named: Vec<(&str, &str)> = named
        .map(|line| {
            let mut texts = line.split('"').skip(1).step_by(2);
            (texts.next().unwrap(), texts.next().unwrap())
        })
        .collect();
    let modes = [
        Mode::Plan,
        Mode::DontAsk,
        Mode::Default,
        Mode::AcceptEdits,
        Mode::Auto,
        Mode::BypassPermissions,
    ];
    assert!(modes.is_sorted());
    assert_eq!(named, modes.map(|mode| (mode.as_str(), mode.title())));
}

/// The page knows by it that a voice is that of this server.
#[tokio::test]
async fn the_page_calls_the_own_voice_as_the_service_does() {
    let script = get("/aloud.js").await;
    let name = format!("const OWN_NAME = \"{}\";", triple_c_web::voice::own::NAME);
    assert!(script.text().contains(&name), "{name}");
}

#[tokio::test]
async fn the_admin_page_has_words_for_every_area_of_a_token() {
    use triple_c_web::auth::Area::*;
    let script = get("/admin.js").await;
    for area in [
        Teams,
        Limits,
        Backends,
        BackendRules,
        Secrets,
        Platforms,
        Users,
        Activity,
    ] {
        // Whoever adds one has to say here what it reaches.
        match area {
            Teams | Limits | Backends | BackendRules | Secrets | Platforms | Users | Activity => {}
        }
        let name = serde_json::to_value(area).unwrap();
        let entry = format!("\n  [{name}, [");
        assert!(script.text().contains(&entry), "{name}");
    }
}

/// The form of a new platform is filled with what the service would block. An
/// empty one blocks nothing.
#[tokio::test]
async fn the_admin_page_blocks_what_the_service_does() {
    use triple_c_web::platforms::NetworkFields;
    let fields: NetworkFields = serde_json::from_str(r#"{"addressing": "dhcp"}"#).unwrap();
    assert!(!fields.blocked.is_empty());
    let script = get("/admin.js").await;
    let blocked = format!("const BLOCKED = {:?};", fields.blocked);
    assert!(script.text().contains(&blocked), "{blocked}");
}

/// They are as they came: see static/vendor/README.md.
#[tokio::test]
async fn the_files_of_others_are_unchanged() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/static/vendor");
    let sums = std::fs::read_to_string(format!("{directory}/SHA256SUMS")).unwrap();
    let hash = |bytes: &[u8]| -> String {
        let digest = Sha256::digest(bytes);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    };
    let served = [
        ("xterm/xterm.js", "/xterm.js"),
        ("xterm/xterm.css", "/xterm.css"),
        ("addon-fit/addon-fit.js", "/xterm-addon-fit.js"),
    ];
    let mut checked = 0;
    for line in sums.lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        let bytes = std::fs::read(format!("{directory}/{name}")).unwrap();
        assert_eq!(hash(&bytes), sum, "{name}");
        if let Some((_, path)) = served.iter().find(|(file, _)| *file == name) {
            assert_eq!(hash(&get(path).await.body), sum, "{path}");
            checked += 1;
        }
    }
    assert_eq!(checked, served.len());
}

/// What the page says of a pasted line before anything is sent. The names are only in
/// `src/secrets/variable.rs`.
#[tokio::test]
async fn the_page_has_the_rules_for_variables_from_the_service() {
    use triple_c_web::secrets::{rules, MAX_OWN};
    let script = get("/variables.js").await;
    let given = format!("const VARIABLE_RULES = {};", rules());
    assert_eq!(script.text().matches(&given).count(), 1, "{given}");
    let most = format!("const MOST_AT_ONCE = {MAX_OWN};");
    assert!(script.text().contains(&most), "{most}");
    let file = include_str!("../static/variables.js");
    for name in ["TMUX", "TRIPLEC_", "_PASSPHRASE", "AWS_"] {
        assert!(rules().to_string().contains(name));
        assert!(!file.contains(name), "{name} is in two places");
    }
}

/// The scripts of a page share their names, and a function takes the place of one of
/// before it without a word.
#[tokio::test]
async fn no_two_scripts_of_a_page_have_a_function_of_the_same_name() {
    for page in ["/terminal", "/admin"] {
        let whole = get(page).await;
        let mut known = std::collections::HashMap::new();
        for part in whole.text().split("<script src=\"").skip(1) {
            let path = part.split('"').next().unwrap();
            if path.starts_with("/xterm") {
                continue;
            }
            let script = get(path).await;
            for line in script.text().lines() {
                let line = line.strip_prefix("async ").unwrap_or(line);
                let Some(rest) = line.strip_prefix("function ") else {
                    continue;
                };
                let name = rest.split('(').next().unwrap().to_owned();
                if let Some(other) = known.insert(name.clone(), path.to_owned()) {
                    panic!("{page}: {name} is in {other} and in {path}");
                }
            }
        }
        assert!(known.len() > 50, "{page}: {}", known.len());
    }
}
