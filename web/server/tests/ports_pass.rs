//! What passes between a browser at the address of a port and the program there.

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message as Sent, WebSocketUpgrade};
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::Router;
use bytes::Bytes;
use futures_util::future::join_all;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async, WebSocketStream};
use tower::ServiceExt;
use triple_c_mux::{drive_connector, drive_service, Timing};
use triple_c_web::hosts::PortName;
use triple_c_web::hub::Registration;
use triple_c_web::ports::rules::{self, Asker, Refused};
use triple_c_web::ports::used::Use;
use triple_c_web::ports::{HeldBack, Kind};
use triple_c_web::routes::table;
use triple_c_web::serve::Peer;
use triple_c_web::updates::in_use::{self, Work};
use url::Url;
use uuid::Uuid;

mod common;

use common::machine::{soon, until};
use common::ports::*;
use common::terminals::{Fake, Program};
use common::Reply;

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
const ORIGIN: &str = "https://abcdefghijklmnopqrstuvw234.example.com";
const SAME: (&str, &str) = ("sec-fetch-site", "same-origin");

/// Ann's system with a connected machine, a port with an address, and her browser there.
struct Site {
    world: World,
    fake: Fake,
    machine: Option<Registration>,
    name: String,
    browser: Browser,
}

impl Site {
    async fn new() -> Site {
        let world = World::new().await;
        let fake = Fake::default();
        let machine = Some(world.connects(&fake));
        let name = world.open(3000).await;
        let browser = world.let_in(&name).await;
        Site {
            world,
            fake,
            machine,
            name,
            browser,
        }
    }

    async fn with(router: Router) -> Site {
        let site = Site::new().await;
        runs(&site.fake, 3000, app(router));
        site
    }

    async fn gets(&self, path: &str) -> Reply {
        self.browser.asks(&self.name, path, "empty").await
    }

    /// An answer whose body is still on its way.
    async fn streams(&self, method: Method, path: &str, body: Body) -> Response {
        let router = self.world.router.clone();
        let request = self.request(method, path, body);
        router.oneshot(request).await.unwrap()
    }

    fn request(&self, method: Method, path: &str, body: Body) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, format!("{}.example.com", self.name))
            .header(SAME.0, SAME.1)
            .header(
                header::COOKIE,
                format!("__Host-tcw-port={}", self.browser.token()),
            )
            .extension(Peer(self.browser.address))
            .body(body)
            .unwrap()
    }

    /// The last request that the program was sent.
    fn called(&self) -> String {
        self.fake.tmux().called.last().unwrap().clone()
    }

    /// Lets time pass, in steps in which whatever looks at who may see a port can do so:
    /// they are much shorter than any question to the database may take.
    async fn passes(&self, time: Duration) {
        const STEP: Duration = Duration::from_secs(1);
        let mut left = time;
        while !left.is_zero() {
            let step = left.min(STEP);
            tokio::time::pause();
            tokio::time::advance(step).await;
            tokio::time::resume();
            left -= step;
            for _ in 0..3 {
                sqlx::query("SELECT 1")
                    .execute(&self.world.pool)
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }

    async fn finish(self) {
        drop(self.machine);
        self.world.finish().await;
    }
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let pairs = pairs.iter().map(|(name, value)| {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        (name, HeaderValue::from_str(value).unwrap())
    });
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(name, value);
    }
    headers
}

fn held_back(names: &[&str]) -> HeldBack {
    let cookies: Vec<_> = names.iter().map(|name| format!("{name}=1")).collect();
    let headers = headers(&[("cookie", &cookies.join("; "))]);
    let url = Url::parse(common::ORIGIN).unwrap();
    HeldBack::of(&headers, &url).unwrap()
}

/// All values of `name`, as they are.
fn values(headers: &HeaderMap, name: &str) -> Vec<String> {
    let values = headers.get_all(name).iter();
    values.map(|v| v.to_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn the_program_sees_localhost() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let own = format!("https://{}.example.com", site.name);
    let referrer = format!("{own}/a?b=c");
    let sent = [
        SAME,
        ("origin", &*own),
        ("referer", &*referrer),
        ("forwarded", "for=192.0.2.7"),
        ("x-forwarded-for", "192.0.2.7"),
        ("x-forwarded-host", "tcw.example.com"),
        ("x-forwarded-proto", "https"),
        ("x_forwarded_for", "192.0.2.7"),
        ("x-real-ip", "192.0.2.7"),
        ("via", "1.1 proxy"),
        ("te", "trailers"),
        ("keep-alive", "timeout=5"),
        ("connection", "keep-alive, x-secret-hop"),
        ("x-secret-hop", "1"),
        ("proxy-authorization", "Basic abc"),
        ("x-own", "kept"),
    ];
    let reply = site
        .browser
        .sends(Method::POST, &site.name, "/p?q=1", &sent, "body");
    assert_eq!(reply.await.status, StatusCode::OK);
    let called = site.called().to_ascii_lowercase();
    let (called, body) = called.split_once("\r\n\r\n").unwrap();
    assert_eq!(body, "body");
    assert!(called.starts_with("post /p?q=1 http/1.1\r\n"), "{called}");
    let mut lines: Vec<&str> = called.lines().skip(1).collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "connection: close",
            "content-length: 4",
            "host: localhost:3000",
            "origin: http://localhost:3000",
            "referer: http://localhost:3000/a?b=c",
            "sec-fetch-site: same-origin",
            "x-own: kept",
        ]
    );
    site.finish().await;

    // As a browser writes it on port 80. What is not its own stays.
    let given = headers(&[("origin", "null"), ("referer", "https://tcw.example.com/")]);
    let seen = rules::to_program(given, ORIGIN, 80, &held_back(&[])).unwrap();
    assert_eq!(values(&seen, "host"), ["localhost"]);
    assert_eq!(values(&seen, "origin"), ["null"]);
    assert_eq!(values(&seen, "referer"), ["https://tcw.example.com/"]);
    // Another name that begins with the same letters.
    let longer = format!("{ORIGIN}.evil.example/");
    let given = headers(&[("referer", &longer)]);
    let seen = rules::to_program(given, ORIGIN, 80, &held_back(&[])).unwrap();
    assert_eq!(values(&seen, "referer"), [longer]);
}

#[test]
fn no_program_gets_what_is_the_services() {
    let held = held_back(&["sso", "other_app"]);
    let port = "__Host-tcw-port=s3cret";
    for (given, expected) in [
        (vec!["__Host-tcw-port=s3cret; a=1; b=2"], Some("a=1; b=2")),
        (vec!["a=1; __Host-tcw-port=s3cret; b=2"], Some("a=1; b=2")),
        (vec!["a=1; b=2; __Host-tcw-port=s3cret"], Some("a=1; b=2")),
        (vec!["a=1;__Host-tcw-port=s3cret;b=2"], Some("a=1; b=2")),
        (
            vec!["__Host-tcw-port=s3cret; a=1; __Host-tcw-port=s3cret"],
            Some("a=1"),
        ),
        (vec![port, "a=1", port], Some("a=1")),
        (vec!["a=1", "b=2"], Some("a=1; b=2")),
        (vec![port], None),
        (vec!["__Host-tcw=s3cret"], None),
        (vec!["__HOST-TCW-Port=s3cret"], None),
        (vec!["  __Host-tcw-port = s3cret"], None),
        (vec!["\t__Host-tcw-port=s3cret"], None),
        (vec!["__Host-tcw-ask-abcd2345=s3cret; a=1"], Some("a=1")),
        // Without HTTPS, on one's own machine.
        (
            vec!["tcw=s3cret; tcw-port=s3cret; tcw-ask-abcd2345=s3cret; tcwx=1"],
            Some("tcwx=1"),
        ),
        // Without a name nobody knows what it is.
        (vec!["s3cret; =s3cret; a=1; ;"], Some("a=1")),
        (
            vec!["sso=s3cret; a=1; other_app=s3cret; ssox=2"],
            Some("a=1; ssox=2"),
        ),
        (vec!["sso =s3cret; a=1"], Some("a=1")),
        (vec!["a=b=c; d=\"e f\"; g="], Some("a=b=c; d=\"e f\"; g=")),
    ] {
        let pairs: Vec<_> = given.iter().map(|value| ("cookie", *value)).collect();
        let seen = rules::to_program(headers(&pairs), ORIGIN, 3000, &held).unwrap();
        let expected: Vec<_> = expected.into_iter().collect();
        assert_eq!(values(&seen, "cookie"), expected, "{given:?}");
    }
    let permits = |permit: &str| {
        let given = headers(&[("authorization", permit)]);
        rules::to_program(given, ORIGIN, 3000, &held)
    };
    for own in [
        "Bearer tcwt_s3cret",
        "Bearer tcwm_s3cret",
        "bearer   TCWT_s3cret",
        "tcwt_s3cret",
    ] {
        assert_eq!(permits(own).err(), Some(Refused::OwnToken), "{own}");
    }
    // Also as the second.
    let two = headers(&[
        ("authorization", "Basic abc"),
        ("authorization", "Bearer tcwt_s3cret"),
    ]);
    assert!(rules::to_program(two, ORIGIN, 3000, &held).is_err());
    let seen = permits("Basic YW5uOnB3").unwrap();
    assert_eq!(values(&seen, "authorization"), ["Basic YW5uOnB3"]);
}

/// The whole way, with what a browser has.
#[tokio::test]
async fn no_secret_reaches_the_program() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let mut browser = site.browser.clone();
    let session = site.world.client.token.clone().unwrap();
    for (name, value) in [
        ("__Host-tcw", &*session),
        ("app", "mine"),
        ("theme", "dark"),
    ] {
        browser.cookies.push((name.into(), value.into()));
    }
    assert_eq!(browser.file(&site.name).await, StatusCode::OK);
    let called = site.called();
    assert!(
        called.contains("cookie: app=mine; theme=dark\r\n"),
        "{called}"
    );
    for secret in browser.cookies.iter().take(3).map(|(_, value)| value) {
        assert!(!called.contains(secret), "{called}");
    }
    assert!(!called.contains("tcw") && !called.contains(&site.name));

    let sent = [SAME, ("authorization", "Bearer tcwt_not-a-real-token")];
    let reply = browser.sends(Method::GET, &site.name, "/", &sent, "").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(site.fake.tmux().called.len(), 1);
    site.finish().await;
}

#[test]
fn cookies_of_a_program_stay_at_its_address() {
    for (given, expected) in [
        ("a=1", Some("a=1")),
        ("a=1; Path=/; HttpOnly", Some("a=1; Path=/; HttpOnly")),
        ("a=1; Domain=example.com; Path=/", Some("a=1; Path=/")),
        ("a=1; domain = example.com", Some("a=1")),
        ("a=1;Domain", Some("a=1")),
        ("a=1;\tDOMAIN=.example.com;Secure", Some("a=1;Secure")),
        ("a=1; Domain=a.example; Domain=example.com", Some("a=1")),
        ("a=1; Domain=\"x;Domain=example.com\"", Some("a=1")),
        ("a=domain=x; Path=/", Some("a=domain=x; Path=/")),
        (
            "__Host-app=1; Path=/; Secure",
            Some("__Host-app=1; Path=/; Secure"),
        ),
        ("value", None),
        ("=value", None),
        (" =value", None),
        ("=__Host-tcw=x", None),
        ("__Host-tcw=x", None),
        ("__host-TCW-port=x", None),
        (" __Host-tcw-port =x", None),
        ("__Host-tcw-ask-abcd2345=x", None),
        ("tcw-port=x", None),
        ("", None),
        ("; Domain=example.com", None),
    ] {
        let answer = headers(&[("set-cookie", given), ("set-cookie", "b=2")]);
        let seen = rules::to_browser(answer, ORIGIN, 3000, None);
        let mut all: Vec<_> = expected.into_iter().collect();
        all.push("b=2");
        assert_eq!(values(&seen, "set-cookie"), all, "{given}");
    }
}

#[test]
fn a_program_cannot_clear_or_bind_the_site() {
    let bad = [
        ("clear-site-data", "\"cookies\""),
        ("strict-transport-security", "max-age=1; includeSubDomains"),
        ("alt-svc", "h3=\":443\""),
        ("service-worker-allowed", "/"),
        ("nel", "{}"),
        ("report-to", "{}"),
        ("keep-alive", "timeout=5"),
        ("proxy-authenticate", "Basic"),
        ("trailer", "x"),
        ("upgrade", "h2c"),
    ];
    for connection in ["close", "x-one, X-Two", "clear-site-data", "set-cookie"] {
        let mut answer = bad.to_vec();
        answer.extend([
            ("connection", connection),
            ("x-one", "1"),
            ("x-two", "2"),
            ("content-security-policy", "default-src *"),
        ]);
        let seen = rules::to_browser(headers(&answer), ORIGIN, 3000, None);
        let mut names: Vec<&str> = seen.keys().map(HeaderName::as_str).collect();
        names.sort_unstable();
        let named = connection.contains("x-one");
        let expected: &[&str] = match named {
            true => &["cache-control", "content-security-policy"],
            false => &["cache-control", "content-security-policy", "x-one", "x-two"],
        };
        assert_eq!(names, expected, "{connection}");
    }
}

#[test]
fn a_program_gives_no_orders_to_a_proxy() {
    for name in [
        "X-Accel-Redirect",
        "x-accel-buffering",
        "X-ACCEL-EXPIRES",
        "X_Accel_Redirect",
        "X_Lighttpd_Send_File",
        "X_Send_File",
        "CF_Order",
        "X-Sendfile",
        "X-Sendfile-Type",
        "X-LIGHTTPD-send-file",
        "X-LiteSpeed-Location",
        "X-LiteSpeed-Cache-Control",
        "X-Reproxy-URL",
        "X-Mod-Pagespeed",
        "Surrogate-Control",
        "Surrogate-Key",
        "CDN-Cache-Control",
        "Cloudflare-CDN-Cache-Control",
        "X-Envoy-Upstream-Service-Time",
        "X-New-Accel-Thing",
        "X-Forwarded-Host",
        "X-Varnish",
        "X-HAProxy-Order",
        "Edge-Control",
        "X-Akamai-Order",
        "Fastly-Order",
        "CF-Order",
        "x-amz-order",
    ] {
        let header = HeaderName::from_bytes(name.as_bytes()).unwrap();
        assert!(rules::is_order_to_a_proxy(&header), "{name}");
        let seen = rules::to_browser(headers(&[(name, "/x")]), ORIGIN, 3000, None);
        assert_eq!(seen.len(), 1, "{name}: {seen:?}");
    }
    for name in [
        "X-Total-Count",
        "HX-Redirect",
        "x-action-redirect",
        "x-middleware-cache",
        "ETag",
        "Last-Modified",
        "Content-Type",
        "Access-Control-Allow-Origin",
    ] {
        let seen = rules::to_browser(headers(&[(name, "x")]), ORIGIN, 3000, None);
        assert_eq!(values(&seen, name), ["x"], "{name}");
    }
}

#[tokio::test]
async fn no_cache_keeps_a_page() {
    for (said, kind, expected) in [
        (
            vec!["public, max-age=31536000, immutable"],
            "document",
            "no-store",
        ),
        (
            vec!["public, max-age=31536000, immutable"],
            "iframe",
            "no-store",
        ),
        (vec![], "frame", "no-store"),
        (vec!["public, immutable"], "script", "private, no-cache"),
        (vec![], "image", "private, no-cache"),
        (vec!["max-age=0, No-Store"], "script", "no-store"),
        (vec!["public", "no-store"], "empty", "no-store"),
    ] {
        let mut answer = vec![
            ("expires", "Thu, 01 Jan 2099 00:00:00 GMT"),
            ("pragma", "x"),
        ];
        answer.extend(said.iter().map(|said| ("cache-control", *said)));
        let seen = rules::to_browser(headers(&answer), ORIGIN, 3000, Some(kind));
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(
            values(&seen, "cache-control"),
            [expected],
            "{said:?} {kind}"
        );
    }
    let old = "HTTP/1.1 304 Not Modified\r\nETag: \"1\"\r\nContent-Length: 7\r\n\r\n";
    let site = Site::new().await;
    site.fake.listen(false, 3000, old);
    let sent = [
        SAME,
        ("sec-fetch-dest", "script"),
        ("if-none-match", "\"1\""),
    ];
    let reply = site
        .browser
        .sends(Method::GET, &site.name, "/a.js", &sent, "");
    let reply = reply.await;
    assert_eq!(reply.status, StatusCode::NOT_MODIFIED);
    assert_eq!(reply.headers[header::ETAG], "\"1\"");
    assert_eq!(reply.headers[header::CACHE_CONTROL], "private, no-cache");
    assert_eq!(
        reply.headers[header::STRICT_TRANSPORT_SECURITY],
        "max-age=31536000"
    );
    assert!(site.called().contains("if-none-match: \"1\""));
    // The service's own ones there.
    site.world.close(3000).await;
    let own = site.gets("/a.js").await;
    assert_eq!(own.status, StatusCode::UNAUTHORIZED);
    assert_eq!(own.headers[header::CACHE_CONTROL], "no-store");
    site.finish().await;
}

#[tokio::test]
async fn no_route_of_the_service_answers_with_a_program_there() {
    let site = Site::with(
        Router::new()
            .fallback(|| async { ([("x-from", "the program")], "the program").into_response() }),
    )
    .await;
    let id = Uuid::new_v4().to_string();
    let mut walked = 0;
    let own = format!("https://{}.example.com", site.name);
    for route in table() {
        let parts = route
            .path
            .split('/')
            .map(|part| match part.starts_with('{') {
                true => &*id,
                false => part,
            });
        let path = parts.collect::<Vec<_>>().join("/");
        let sent = [SAME, ("origin", &*own), ("sec-fetch-dest", "empty")];
        let method = route.method.clone();
        let reply = site
            .browser
            .sends(method, &site.name, &path, &sent, "")
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert_eq!(reply.headers["x-from"], "the program", "{path}");
        assert!(!reply.headers.contains_key(header::CONTENT_SECURITY_POLICY));
        walked += 1;
    }
    assert!(walked > 90, "{walked}");
    site.finish().await;
}

#[test]
fn a_redirect_to_localhost_stays_at_the_port() {
    let led = |to: &str, port| {
        let seen = rules::to_browser(headers(&[("location", to)]), ORIGIN, port, None);
        let all = values(&seen, "location");
        assert_eq!(all.len(), 1);
        all[0].clone()
    };
    for host in ["localhost", "127.0.0.1", "[::1]", "LOCALHOST"] {
        for scheme in ["http", "https"] {
            let to = format!("{scheme}://{host}:3000/a?b=c#d");
            assert_eq!(led(&to, 3000), format!("{ORIGIN}/a?b=c#d"));
        }
        assert_eq!(
            led(&format!("//{host}:3000/a"), 3000),
            format!("{ORIGIN}/a")
        );
    }
    assert_eq!(led("http://localhost:3000", 3000), format!("{ORIGIN}/"));
    assert_eq!(led("http://localhost/a", 80), format!("{ORIGIN}/a"));
    assert_eq!(led("https://localhost/a", 443), format!("{ORIGIN}/a"));
    for other in [
        "http://localhost:3001/a",
        "http://localhost/a",
        "http://example.org:3000/a",
        "http://localhost.example.org:3000/a",
        "http://localhost:3000@example.org/",
        "//example.org/a",
        "/a",
        "a?b",
        "../a",
        "",
        "ftp://localhost:3000/",
    ] {
        assert_eq!(led(other, 3000), other);
    }
}

#[test]
fn only_a_click_leads_in_from_elsewhere() {
    use Asker::{Allowed, Elsewhere, Unknown};
    let other = "https://zyxwvutsrqponmlkjihgfedcba.example.com";
    let (get, post) = (Method::GET, Method::POST);
    // Site, mode, dest and Origin.
    for (method, site, mode, dest, origin, expected) in [
        (&get, "same-origin", "cors", "empty", "", Allowed),
        (&post, "same-origin", "cors", "empty", ORIGIN, Allowed),
        (
            &post,
            "same-origin",
            "navigate",
            "document",
            "null",
            Allowed,
        ),
        (&post, "same-origin", "cors", "empty", other, Elsewhere),
        (&get, "none", "navigate", "document", "", Allowed),
        (&post, "none", "navigate", "document", "", Elsewhere),
        (&get, "none", "navigate", "document", other, Elsewhere),
        (&get, "same-site", "navigate", "document", "", Allowed),
        (&get, "cross-site", "navigate", "document", "", Allowed),
        (&post, "same-site", "navigate", "document", other, Elsewhere),
        (&post, "cross-site", "navigate", "document", "", Elsewhere),
        (
            &Method::HEAD,
            "same-site",
            "navigate",
            "document",
            "",
            Elsewhere,
        ),
        (&get, "same-site", "navigate", "iframe", "", Elsewhere),
        (&get, "same-site", "no-cors", "image", "", Elsewhere),
        (&get, "same-site", "no-cors", "document", "", Elsewhere),
        (&get, "same-site", "cors", "empty", other, Elsewhere),
        (&get, "cross-site", "", "", "", Elsewhere),
        (&get, "something", "navigate", "document", "", Elsewhere),
        (&get, "", "", "", "", Unknown),
        (&get, "", "navigate", "document", "", Unknown),
        (&post, "", "", "", ORIGIN, Unknown),
    ] {
        let pairs = [
            ("sec-fetch-site", site),
            ("sec-fetch-mode", mode),
            ("sec-fetch-dest", dest),
            ("origin", origin),
        ];
        let pairs: Vec<_> = pairs.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        let asker = rules::is_allowed_from(method, &headers(&pairs), ORIGIN);
        assert_eq!(asker, expected, "{method} {pairs:?}");
    }
    // Before anybody has clicked. The first is what a browser sends for a page elsewhere.
    for (site, expected) in [
        ("none", Elsewhere),
        ("same-site", Elsewhere),
        ("", Elsewhere),
        ("same-origin", Allowed),
    ] {
        for purpose in ["prefetch", "prefetch;prerender"] {
            let mut pairs = vec![
                ("sec-purpose", purpose),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ];
            pairs.extend((!site.is_empty()).then_some(("sec-fetch-site", site)));
            let asker = rules::is_allowed_from(&get, &headers(&pairs), ORIGIN);
            assert_eq!(asker, expected, "{pairs:?}");
        }
    }
    let two = headers(&[SAME, ("sec-fetch-site", "cross-site")]);
    assert_eq!(rules::is_allowed_from(&get, &two, ORIGIN), Elsewhere);
    // For a WebSocket nothing but the origin counts: Chromium says nothing else.
    for (site, origin, expected) in [
        ("", ORIGIN, Allowed),
        ("same-origin", ORIGIN, Allowed),
        ("same-origin", other, Elsewhere),
        ("same-origin", "", Elsewhere),
        ("", "null", Elsewhere),
        ("", common::ORIGIN, Elsewhere),
    ] {
        let pairs = [
            ("upgrade", "WebSocket"),
            ("sec-fetch-site", site),
            ("origin", origin),
        ];
        let pairs: Vec<_> = pairs.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        let asker = rules::is_allowed_from(&get, &headers(&pairs), ORIGIN);
        assert_eq!(asker, expected, "{pairs:?}");
    }
    let two = headers(&[
        ("upgrade", "websocket"),
        ("origin", ORIGIN),
        ("origin", ORIGIN),
    ]);
    assert_eq!(rules::is_allowed_from(&get, &two, ORIGIN), Elsewhere);
}

/// The way in changes something too: it hands out cookies.
#[tokio::test]
async fn nobody_is_led_in_ahead_of_a_click() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let ahead = [
        ("sec-purpose", "prefetch;prerender"),
        ("sec-fetch-site", "none"),
        ("sec-fetch-dest", "document"),
    ];
    let stranger = site.world.browser();
    for path in ["/", "/.triple-c/open", "/.triple-c/enter"] {
        for browser in [&site.browser, &stranger] {
            let sent = browser.sends(Method::GET, &site.name, path, &ahead, "");
            let reply = soon(sent).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
            assert!(!reply.headers.contains_key(header::SET_COOKIE), "{path}");
            assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
        }
    }
    assert!(site
        .fake
        .tmux()
        .called
        .iter()
        .all(|call| !call.contains("GET")));
    site.finish().await;
}

#[tokio::test]
async fn no_service_worker_is_handed_out() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    for sent in [
        [
            SAME,
            ("service-worker", "script"),
            ("sec-fetch-dest", "serviceworker"),
        ],
        [
            SAME,
            ("service-worker", "script"),
            ("sec-fetch-dest", "script"),
        ],
        [SAME, ("x-other", "a"), ("sec-fetch-dest", "serviceworker")],
    ] {
        let reply = site
            .browser
            .sends(Method::GET, &site.name, "/sw.js", &sent, "");
        assert_eq!(reply.await.status, StatusCode::FORBIDDEN);
    }
    // Nor is anything from another port.
    let elsewhere = [("sec-fetch-site", "same-site"), ("sec-fetch-dest", "image")];
    let reply = site
        .browser
        .sends(Method::GET, &site.name, "/", &elsewhere, "");
    assert_eq!(reply.await.status, StatusCode::FORBIDDEN);
    assert!(site.fake.tmux().called.is_empty());
    site.finish().await;
}

#[tokio::test]
async fn reserved_paths_never_reach_a_program() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let served = site.world.serves(|_| ()).await;
    for path in [
        "/.triple-c/",
        "/.triple-c/enter",
        "/.triple-c/anything",
        "/.TRIPLE-c/enter",
        "/%2etriple-c/enter",
        "/.triple-c%2fenter",
        "//.triple-c/enter",
        "/a/../.triple-c/enter",
        "/a/%2e%2e/.triple-c/enter",
        "/.triple-c\\enter",
    ] {
        let head = site.browser.head(&site.name, &format!("GET {path}"), "");
        let answer = served.tells(head.as_bytes()).await;
        assert!(answer.starts_with("HTTP/1.1 "), "{path}: {answer}");
        assert!(!answer.ends_with("ok"), "{path}: {answer}");
    }
    assert!(site.fake.tmux().called.is_empty());
    let head = site.browser.head(&site.name, "GET /a/.triple-c/enter", "");
    assert!(served.tells(head.as_bytes()).await.ends_with("ok"));
    site.finish().await;
}

/// A body of `count` pieces, and how many of them were taken.
fn pieces(count: usize) -> (Body, Arc<AtomicUsize>) {
    let taken = Arc::new(AtomicUsize::new(0));
    let of = taken.clone();
    let piece = Bytes::from(vec![b'x'; 16 * 1024]);
    let pieces = futures_util::stream::iter(0..count).map(move |_| {
        of.fetch_add(1, SeqCst);
        Ok::<_, Infallible>(piece.clone())
    });
    (Body::from_stream(pieces), taken)
}

/// That no more is on its way than fits: the memory is measured in `tests/ports_memory.rs`.
#[tokio::test]
async fn bodies_stream_both_ways() {
    const COUNT: usize = 200 * 64;
    const SIZE: usize = COUNT * 16 * 1024;
    /// What may be on its way, in pieces.
    const MOST: usize = 128;
    let (made, received) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (of_made, of_received) = (made.clone(), received.clone());
    let go_on = Arc::new(Notify::new());
    let may_go_on = go_on.clone();
    let site = Site::with(
        Router::new()
            .route(
                "/down",
                get(async move || {
                    let (body, taken) = pieces(COUNT);
                    let made = of_made.clone();
                    let body = body.into_data_stream().inspect(move |_| {
                        made.store(taken.load(SeqCst), SeqCst);
                    });
                    Body::from_stream(body)
                }),
            )
            .route(
                "/up",
                any(async move |request: Request| {
                    may_go_on.notified().await;
                    let mut body = request.into_body().into_data_stream();
                    while let Some(Ok(piece)) = body.next().await {
                        of_received.fetch_add(piece.len(), SeqCst);
                    }
                    "done"
                }),
            ),
    )
    .await;
    let answer = site.streams(Method::GET, "/down", Body::empty()).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let mut body = answer.into_body();
    // It is there before the last one is sent, which cannot be until somebody takes them.
    let mut size = 0;
    while size < 1024 * 1024 {
        let piece = soon(body.frame()).await.unwrap().unwrap();
        size += piece.into_data().unwrap().len();
        let ahead = made.load(SeqCst) - size / (16 * 1024);
        assert!(ahead < MOST, "{ahead} pieces ahead");
    }
    while let Some(piece) = soon(body.frame()).await {
        size += piece.unwrap().into_data().unwrap().len();
    }
    assert_eq!(size, SIZE);

    let (body, taken) = pieces(COUNT);
    let sending = site.streams(Method::POST, "/up", body);
    let looks = async {
        until(|| taken.load(SeqCst) > 0).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(taken.load(SeqCst) < MOST, "{taken:?}");
        go_on.notify_one();
    };
    let (answer, ()) = soon(async { tokio::join!(sending, looks) }).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(received.load(SeqCst), SIZE);
    site.finish().await;
}

#[tokio::test]
async fn a_long_upload_is_not_cut_off() {
    let site = Site::with(
        Router::new()
            .route(
                "/up",
                any(async |request: Request| {
                    let body = request.into_body().collect().await.unwrap();
                    format!("{} bytes", body.to_bytes().len())
                }),
            )
            .route(
                "/silent",
                any(async |request: Request| {
                    let _ = request.into_body().collect().await;
                    std::future::pending::<()>().await;
                }),
            ),
    )
    .await;
    let up = |path: &'static str| {
        let (sender, pieces) = mpsc::channel::<Bytes>(1);
        let body = futures_util::stream::unfold(pieces, |mut pieces| async {
            let piece = pieces.recv().await?;
            Some((Ok::<_, Infallible>(piece), pieces))
        });
        (
            sender,
            site.streams(Method::POST, path, Body::from_stream(body)),
        )
    };
    let (sender, sending) = up("/up");
    let slowly = async {
        for _ in 0..5 {
            sender.send(Bytes::from_static(b"piece")).await.unwrap();
            // It has to be on its way before a minute is over.
            sender.reserve().await.unwrap();
            site.passes(Duration::from_secs(60)).await;
        }
        drop(sender);
    };
    let (answer, ()) = tokio::join!(sending, slowly);
    assert_eq!(answer.status(), StatusCode::OK);
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, "25 bytes");

    let (sender, sending) = up("/silent");
    sender.send(Bytes::from_static(b"piece")).await.unwrap();
    let mut sending = Box::pin(sending);
    let begins = async {
        sender.reserve().await.unwrap();
        // Only once the program has it all.
        site.passes(Duration::from_secs(110)).await;
        drop(sender);
        site.passes(Duration::from_secs(1)).await;
    };
    tokio::select! {
        _ = &mut sending => panic!("too early"),
        () = begins => {}
    }
    tokio::select! {
        _ = &mut sending => panic!("too early"),
        () = site.passes(Duration::from_secs(110)) => {}
    }
    let (answer, ()) = tokio::join!(sending, site.passes(Duration::from_secs(15)));
    assert_eq!(answer.status(), StatusCode::GATEWAY_TIMEOUT);
    site.finish().await;
}

/// A connected WebSocket at the port.
async fn websocket(
    served: &Served,
    browser: &Browser,
    name: &str,
    path: &str,
) -> Result<WebSocketStream<TcpStream>, StatusCode> {
    let mut request = format!("ws://{name}.example.com{path}")
        .into_client_request()
        .unwrap();
    let cookie = format!("__Host-tcw-port={}", browser.token());
    let origin = format!("https://{name}.example.com");
    let headers = request.headers_mut();
    headers.insert("cookie", cookie.parse().unwrap());
    headers.insert("origin", origin.parse().unwrap());
    let stream = TcpStream::connect(served.address).await.unwrap();
    match soon(client_async(request, stream)).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(answer)) => Err(answer.status()),
        Err(error) => panic!("{error}"),
    }
}

/// Repeats what it gets, once it has sent a ping, and says when it has ended.
fn repeats(ended: Arc<AtomicUsize>) -> axum::routing::MethodRouter {
    any(async move |upgrade: WebSocketUpgrade| {
        upgrade.on_upgrade(async move |mut socket| {
            let _ = socket.send(Sent::Ping("are you there".into())).await;
            while let Some(Ok(message)) = socket.recv().await {
                if matches!(message, Sent::Text(_) | Sent::Binary(_)) {
                    let _ = socket.send(message).await;
                }
            }
            ended.fetch_add(1, SeqCst);
        })
    })
}

/// An update must not end what somebody looks at.
#[tokio::test]
async fn it_is_known_when_a_port_was_used_last() {
    let router = Router::new()
        .route("/", get(async || "hello"))
        .route("/ws", repeats(Arc::default()));
    let site = Site::with(router).await;
    let system = site.world.system;
    let lately = |seconds| {
        let used = &site.world.state.ports_used;
        used.within(system, Kind::Program, Duration::from_secs(seconds))
    };
    // The service has not been there for so long.
    assert_eq!(lately(60), Use::Unknown);
    let work = in_use::look(&site.world.state, system).await.unwrap();
    assert_eq!(work, [Work::MaybePort]);
    site.passes(Duration::from_secs(60)).await;
    assert_eq!(lately(60), Use::No);
    assert_eq!(site.gets("/").await.status, StatusCode::OK);
    assert_eq!(lately(60), Use::Yes);
    let work = in_use::look(&site.world.state, system).await.unwrap();
    assert_eq!(work, [Work::Port]);

    // One that is open counts when something passes, and not while it is silent.
    let served = site.world.serves(|_| ()).await;
    let mut socket = websocket(&served, &site.browser, &site.name, "/ws")
        .await
        .unwrap();
    assert!(soon(socket.next()).await.unwrap().unwrap().is_ping());
    site.passes(Duration::from_secs(60)).await;
    assert_eq!(lately(60), Use::No);
    socket.send(Message::text("still there")).await.unwrap();
    while soon(socket.next()).await.unwrap().unwrap() != Message::text("still there") {}
    assert_eq!(lately(60), Use::Yes);
    site.finish().await;
}

#[tokio::test]
async fn silent_answers_give_their_places_back() {
    let begun = Arc::new(AtomicUsize::new(0));
    let count = begun.clone();
    let site = Site::with(
        Router::new()
            .route(
                "/stops",
                get(async move || {
                    count.fetch_add(1, SeqCst);
                    let first = futures_util::stream::iter([Ok::<_, Infallible>("first")]);
                    Body::from_stream(first.chain(futures_util::stream::pending()))
                }),
            )
            .route("/ws", repeats(Arc::default())),
    )
    .await;
    let served = site.world.serves(|_| ()).await;
    let mut socket = websocket(&served, &site.browser, &site.name, "/ws")
        .await
        .unwrap();
    let mut open = Vec::new();
    for _ in 0..6 {
        let answer = site.streams(Method::GET, "/stops", Body::empty()).await;
        let mut body = answer.into_body();
        let first = soon(body.frame()).await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), "first");
        open.push(body);
    }
    // So that they are not over at the same time.
    site.passes(Duration::from_secs(20)).await;
    let mut next = Box::pin(site.streams(Method::GET, "/stops", Body::empty()));
    tokio::select! {
        _ = &mut next => panic!("there is no stream for it"),
        () = site.passes(Duration::from_secs(90)) => {}
    }
    assert_eq!(begun.load(SeqCst), 6);
    let (answer, ()) =
        soon(async { tokio::join!(next, site.passes(Duration::from_secs(12))) }).await;
    assert_eq!(answer.status(), StatusCode::OK);
    // Nobody takes it for the whole answer.
    for body in &mut open {
        assert!(soon(body.frame()).await.unwrap().is_err());
    }
    socket.send(Message::text("still there")).await.unwrap();
    let mut said = soon(socket.next()).await.unwrap().unwrap();
    if said.is_ping() {
        said = soon(socket.next()).await.unwrap().unwrap();
    }
    assert_eq!(said, Message::text("still there"));
    site.finish().await;
}

#[tokio::test]
async fn events_come_as_they_are_sent() {
    let (sender, events) = mpsc::channel::<&str>(1);
    let events = Arc::new(tokio::sync::Mutex::new(events));
    let site = Site::with(Router::new().route(
        "/events",
        get(async move || {
            let body = futures_util::stream::unfold(events.clone(), |events| async move {
                let event = events.lock().await.recv().await?;
                Some((Ok::<_, Infallible>(event), events))
            });
            let kind = [("content-type", "Text/Event-Stream; charset=utf-8")];
            (kind, Body::from_stream(body))
        }),
    ))
    .await;
    let answer = site.streams(Method::GET, "/events", Body::empty()).await;
    let mut body = answer.into_body();
    let mut comes = async |event: &'static str| {
        sender.send(event).await.unwrap();
        let piece = soon(body.frame()).await.unwrap().unwrap();
        assert_eq!(piece.into_data().unwrap(), event);
    };
    comes("data: 1\n\n").await;
    comes("data: 2\n\n").await;
    site.passes(Duration::from_secs(300)).await;
    comes("data: 3\n\n").await;
    // They have places of their own, and leave the others.
    let rooms = site.world.state.hub.ports();
    let mut free = Vec::new();
    for _ in 0..6 {
        let room = rooms.stream(site.world.ann, false, Duration::ZERO).await;
        free.push(room.unwrap());
    }
    drop(free);
    // Without room for another, it is refused.
    let mut lasting = Vec::new();
    while let Ok(room) = rooms.stream(site.world.ann, true, Duration::ZERO).await {
        lasting.push(room);
    }
    assert_eq!(lasting.len(), 11);
    let refused = site.gets("/events").await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
    site.finish().await;
}

#[tokio::test]
async fn a_websocket_goes_through_and_ends_with_the_right() {
    let ended = Arc::new(AtomicUsize::new(0));
    let site = Site::with(
        Router::new()
            .route("/ws", repeats(ended.clone()))
            .route("/no", any(async || (StatusCode::FORBIDDEN, "not you"))),
    )
    .await;
    let served = site.world.serves(|_| ()).await;
    let opens = |path: &'static str| websocket(&served, &site.browser, &site.name, path);
    assert_eq!(opens("/no").await.err(), Some(StatusCode::FORBIDDEN));

    let mut socket = opens("/ws").await.unwrap();
    let ping = soon(socket.next()).await.unwrap().unwrap();
    assert_eq!(ping, Message::Ping("are you there".into()));
    let large = Message::binary(vec![7; 300 * 1024]);
    for message in [
        Message::text("text"),
        Message::binary(vec![0, 1, 255]),
        large,
    ] {
        socket.send(message.clone()).await.unwrap();
        assert_eq!(soon(socket.next()).await.unwrap().unwrap(), message);
    }
    // The browser closes it.
    socket.close(None).await.unwrap();
    while let Some(Ok(_)) = soon(socket.next()).await {}
    until(|| ended.load(SeqCst) == 1).await;
    // Or just goes away.
    drop(opens("/ws").await.unwrap());
    until(|| ended.load(SeqCst) == 2).await;

    // Long after it began, and with nothing passing.
    let mut socket = opens("/ws").await.unwrap();
    site.passes(Duration::from_secs(300)).await;
    assert_eq!(ended.load(SeqCst), 2);
    // Closing the port ends it at once.
    let start = Instant::now();
    site.world.close(3000).await;
    while let Some(Ok(_)) = soon(socket.next()).await {}
    until(|| ended.load(SeqCst) == 3).await;
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "{:?}",
        start.elapsed()
    );

    let name = site.world.open(3000).await;
    let browser = site.world.let_in(&name).await;
    let mut socket = websocket(&served, &browser, &name, "/ws").await.unwrap();
    let mut download = std::pin::pin!(async { while let Some(Ok(_)) = socket.next().await {} });
    let out = site.world.client.send(Method::POST, "/api/sign-out", None);
    assert!(out.await.status.is_success());
    let (_, ()) = tokio::join!(soon(&mut download), site.passes(Duration::from_secs(11)));
    until(|| ended.load(SeqCst) == 4).await;
    site.finish().await;
}

/// A proxy uses its connections again. What is passed on is cut off neither then, nor by how
/// long the connection has been there.
#[tokio::test]
async fn a_request_on_an_old_connection_has_as_long_as_it_needs() {
    let longest = Duration::from_secs(3);
    let site = Site::with(Router::new().fallback(async move || {
        tokio::time::sleep(longest * 3).await;
        "at last"
    }))
    .await;
    // So that the wait is before the answer has begun, and before there is a stream.
    let rooms = site.world.state.hub.ports();
    let mut taken = Vec::new();
    while let Ok(room) = rooms.stream(site.world.ann, false, Duration::ZERO).await {
        taken.push(room);
    }
    tokio::spawn(async move {
        tokio::time::sleep(longest * 3).await;
        drop(taken);
    });
    let served = site.world.serves(|limits| limits.longest = longest).await;
    let mut stream = TcpStream::connect(served.address).await.unwrap();
    let asks = "GET /healthz HTTP/1.1\r\nHost: tcw.example.com\r\n\r\n";
    stream.write_all(asks.as_bytes()).await.unwrap();
    assert!(soon(head(&mut stream)).await.starts_with("HTTP/1.1 200 "));
    tokio::time::sleep(longest / 3).await;
    let asks = site.browser.head(&site.name, "GET /", "");
    stream.write_all(asks.as_bytes()).await.unwrap();
    let mut answer = String::new();
    soon(stream.read_to_string(&mut answer)).await.unwrap();
    assert!(answer.ends_with("at last"), "{answer}");
    site.finish().await;
}

/// What has begun ends with the right too, and is not taken for whole.
#[tokio::test]
async fn an_answer_on_its_way_ends_with_the_right() {
    let site = Site::with(
        Router::new()
            .route(
                "/events",
                get(async || {
                    let first = futures_util::stream::iter([Ok::<_, Infallible>("data: 1\n\n")]);
                    let body = first.chain(futures_util::stream::pending());
                    let kind = [("content-type", "text/event-stream")];
                    (kind, Body::from_stream(body))
                }),
            )
            .route("/file", get(async || pieces(usize::MAX).0)),
    )
    .await;
    let mut open = Vec::new();
    for path in ["/events", "/file"] {
        let answer = site.streams(Method::GET, path, Body::empty()).await;
        let mut body = answer.into_body();
        assert!(soon(body.frame()).await.unwrap().is_ok());
        open.push(body);
    }
    site.world.close(3000).await;
    for body in &mut open {
        soon(async { while body.frame().await.unwrap().is_ok() {} }).await;
    }
    until(|| site.fake.gone.load(SeqCst) == 2).await;
    site.finish().await;
}

/// Only the end of the connection says that such an answer is whole.
#[tokio::test]
async fn an_answer_without_a_length_is_not_whole_if_the_system_goes_away() {
    let mut site = Site::new().await;
    let go_on = Arc::new(Notify::new());
    let may_end = go_on.clone();
    let program = talk(move |mut stream| {
        let may_end = may_end.clone();
        async move {
            head(&mut stream).await;
            let answer = b"HTTP/1.1 200 OK\r\nETag: \"1\"\r\n\r\npart";
            stream.write_all(answer).await.unwrap();
            may_end.notified().await;
        }
    });
    runs(&site.fake, 3000, program);
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (opener, driver) = drive_service(near, Timing::default());
    let driver = tokio::spawn(driver);
    let agent = site.fake.agent();
    let connector = drive_connector(far, Timing::default(), move |stream| agent(stream));
    let connector = tokio::spawn(connector);
    site.machine = None;
    site.machine = Some(site.world.connects_to(opener));
    // The program hangs up, and then the system is cut off.
    for is_whole in [true, false] {
        let answer = site.streams(Method::GET, "/", Body::empty()).await;
        assert_eq!(answer.status(), StatusCode::OK);
        let mut body = answer.into_body();
        let first = soon(body.frame()).await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), "part");
        match is_whole {
            true => go_on.notify_one(),
            false => connector.abort(),
        }
        match soon(body.frame()).await {
            None => assert!(is_whole, "it looks whole"),
            Some(end) => assert!(end.is_err() && !is_whole, "{end:?}"),
        }
    }
    let _ = soon(driver).await;
    site.finish().await;
}

#[tokio::test]
async fn a_program_may_not_put_its_answer_off_without_end() {
    const EARLY: &[u8] = b"HTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\n";
    let site = Site::new().await;
    let program = talk(|mut stream| async move {
        let few = head(&mut stream).await.starts_with("GET /few ");
        for _ in 0..20 {
            stream.write_all(EARLY).await.unwrap();
        }
        while !few && stream.write_all(EARLY).await.is_ok() {}
        let _ = stream.write_all(OK.as_bytes()).await;
    });
    runs(&site.fake, 3000, program);
    let reply = soon(site.gets("/few")).await;
    assert_eq!((reply.status, reply.text()), (StatusCode::OK, "ok"));
    let reply = soon(site.gets("/many")).await;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert!(
        reply.text().contains("no proper answer"),
        "{}",
        reply.text()
    );
    until(|| site.fake.gone.load(SeqCst) == 2).await;
    site.finish().await;
}

/// Some programs answer 411 without it.
#[tokio::test]
async fn that_a_body_is_empty_is_passed_on() {
    let site = Site::with(Router::new().fallback(async |request: Request| {
        let length = request.headers().get(header::CONTENT_LENGTH);
        format!("{length:?}")
    }))
    .await;
    for (given, seen) in [
        (vec![SAME, ("content-length", "0")], "Some(\"0\")"),
        (vec![SAME], "None"),
    ] {
        let sent = site
            .browser
            .sends(Method::POST, &site.name, "/", &given, "");
        assert_eq!(soon(sent).await.text(), seen);
    }
    site.finish().await;
}

/// Strangers can take all places for those of whom nobody knows who they are.
#[tokio::test]
async fn whoever_is_known_does_not_wait_with_strangers() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let rooms = site.world.state.hub.ports();
    let mut waiting = Vec::new();
    while let Ok(place) = rooms.waiting() {
        waiting.push(place);
    }
    let refused = site.gets("/").await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    drop(waiting);
    assert_eq!(site.gets("/").await.status, StatusCode::OK);
    let mut waiting = Vec::new();
    while let Ok(place) = rooms.waiting() {
        waiting.push(place);
    }
    assert_eq!(site.gets("/").await.status, StatusCode::OK);
    site.finish().await;
}

/// Also if something of it is left that nobody reads, and for a WebSocket whose program takes
/// nothing.
#[tokio::test]
async fn whoever_has_gone_leaves_no_place_taken() {
    let site = Site::new().await;
    let program = |answer: &'static str| {
        talk(move |mut stream| async move {
            head(&mut stream).await;
            stream.write_all(answer.as_bytes()).await.unwrap();
            // It takes nothing more.
            std::future::pending::<()>().await;
        })
    };
    let quiet = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
    let websocket = "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                   Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n";
    let served = site.world.serves(|_| ()).await;
    let rooms = site.world.state.hub.ports();
    let free = async || {
        let (mut requests, mut streams) = (Vec::new(), Vec::new());
        while let Ok(room) = rooms.request(site.world.ann) {
            requests.push(room);
        }
        while let Ok(room) = rooms.stream(site.world.ann, true, Duration::ZERO).await {
            streams.push(room);
        }
        (requests.len(), streams.len())
    };
    // More than fits anywhere on the way.
    let much = "x".repeat(4_000_000);
    for (answer, line, more, rest) in [
        (quiet, "GET /", "", "x"),
        (quiet, "GET /", "", "GET / HTTP/1.1\r\nHost: a\r\n\r\n"),
        (quiet, "POST /", "Content-Length: 9000000\r\n", &much),
        (websocket, "GET /", upgrade, &much),
    ] {
        site.fake.tmux().programs.clear();
        runs(&site.fake, 3000, program(answer));
        let asks = site.browser.head(&site.name, line, more);
        for is_reset in [false, true] {
            let mut stream = TcpStream::connect(served.address).await.unwrap();
            stream.write_all(asks.as_bytes()).await.unwrap();
            assert!(soon(head(&mut stream)).await.starts_with("HTTP/1.1 "));
            assert_eq!(free().await, (111, 11), "{line} {answer}");
            // As much as is taken.
            let sending = stream.write_all(rest.as_bytes());
            let _ = tokio::time::timeout(Duration::from_secs(1), sending).await;
            if is_reset {
                let linger = Some(Duration::ZERO);
                socket2::SockRef::from(&stream).set_linger(linger).unwrap();
            }
            drop(stream);
            if !is_reset && rest.len() == much.len() {
                // That it closed waits behind what does not fit, so nobody can know.
                site.passes(Duration::from_secs(125)).await;
            }
            soon(async {
                while free().await != (112, 12) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
        }
    }
    site.finish().await;
}

/// What is only being waited for ends with it too, and with whoever waits.
#[tokio::test]
async fn a_request_ends_with_the_right_and_with_the_browser() {
    let begun = Arc::new(AtomicUsize::new(0));
    let count = begun.clone();
    let site = Site::with(Router::new().fallback(async move || {
        count.fetch_add(1, SeqCst);
        std::future::pending::<()>().await;
    }))
    .await;
    let served = site.world.serves(|_| ()).await;
    let head = site.browser.head(&site.name, "GET /", "");
    let mut stream = TcpStream::connect(served.address).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    until(|| begun.load(SeqCst) == 1).await;
    drop(stream);
    until(|| site.fake.gone.load(SeqCst) == 1).await;

    let waits = served.tells(head.as_bytes());
    let closes = async {
        until(|| begun.load(SeqCst) == 2).await;
        site.world.close(3000).await;
    };
    let (answer, ()) = tokio::join!(waits, closes);
    assert!(answer.starts_with("HTTP/1.1 401 "), "{answer}");
    until(|| site.fake.gone.load(SeqCst) == 2).await;
    site.finish().await;
}

#[tokio::test]
async fn a_program_on_ipv6_is_reached() {
    let site = Site::new().await;
    let program = |answer: &'static str| Program {
        talks: Some(app(Router::new().fallback(
            async move |request: Request| {
                let body = request.into_body().collect().await.unwrap().to_bytes();
                format!("{answer} {}", body.len())
            },
        ))),
        ..Program::default()
    };
    site.fake.run_program(true, 3000, program("on six"));
    assert_eq!(site.gets("/").await.text(), "on six 0");
    let command = site.fake.tmux().commands.last().unwrap().1.clone();
    assert_eq!(command[..5], ["timeout", "-k", "5", "86400", "socat"]);

    // It says that it takes both, and does not.
    let both = format!(": {0}:0FA0 {0}:0000 0A\n", "0".repeat(32));
    site.fake.run_program(true, 4000, program("only six"));
    site.fake.tmux().listening += &both;
    let name = site.world.open(4000).await;
    let browser = site.world.let_in(&name).await;
    // The first one with a body may be lost on the way to the wrong one. Not the second.
    let sends = || browser.sends(Method::POST, &name, "/", &[SAME], "body");
    let first = sends().await;
    assert!([200, 502].contains(&first.status.as_u16()));
    assert_eq!(sends().await.text(), "only six 4");
    site.finish().await;
}

#[tokio::test]
async fn a_program_that_moved_is_found_again() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    assert_eq!(site.gets("/").await.text(), "ok");
    {
        let mut tmux = site.fake.tmux();
        tmux.programs.clear();
        tmux.listening.clear();
    }
    let moved = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nmoved";
    site.fake.listen(true, 3000, moved);
    let asks = async { tokio::join!(site.gets("/"), site.passes(Duration::from_secs(3))) };
    assert_eq!(soon(asks).await.0.text(), "moved");
    // Then it is gone.
    {
        let mut tmux = site.fake.tmux();
        tmux.programs.clear();
        tmux.listening.clear();
    }
    let asks = async { tokio::join!(site.gets("/"), site.passes(Duration::from_secs(3))) };
    let reply = soon(asks).await.0;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert!(reply.text().contains("nothing listens"), "{}", reply.text());
    site.finish().await;
}

/// Also if each of them is for another port.
#[tokio::test]
async fn a_system_is_not_asked_again_at_once() {
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    site.fake.listen(false, 3001, OK);
    let name = site.world.open(3001).await;
    let browser = site.world.let_in(&name).await;
    let start = Instant::now();
    assert_eq!(site.gets("/").await.status, StatusCode::OK);
    assert_eq!(browser.file(&name).await, StatusCode::OK);
    assert_eq!(listings(&site.fake), 2);
    assert!(start.elapsed() >= Duration::from_secs(2));
    site.finish().await;
}

fn listings(fake: &Fake) -> usize {
    let tmux = fake.tmux();
    tmux.commands.iter().filter(|(_, c)| c[0] == "grep").count()
}

#[tokio::test]
async fn twenty_ports_ask_once_in_two_seconds() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let mut browsers = Vec::new();
    for port in 3000..3020 {
        fake.listen(false, port, OK);
        let name = world.open(port).await;
        let browser = world.let_in(&name).await;
        // Known, so that none of them waits for the database.
        browsers.push((name, browser));
    }
    let start = Instant::now();
    // Whoever comes late may need another one, 2 seconds later.
    let most = |start: Instant| 1 + start.elapsed().as_secs() as usize / 2;
    let (asked, go_on) = fake.hold();
    let all = join_all(browsers.iter().map(|(name, browser)| browser.file(name)));
    let meanwhile = async {
        asked.await.unwrap();
        // The listing is still being made, and other commands are answered.
        let terminals = format!("/api/systems/{}/terminals", world.system.0);
        let list = soon(world.client.get(&terminals)).await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.text());
        go_on.send(()).unwrap();
    };
    let (all, ()) = soon(async { tokio::join!(all, meanwhile) }).await;
    assert_eq!(all, [StatusCode::OK; 20]);
    assert!(listings(&fake) <= most(start), "{}", listings(&fake));
    // Nothing is there, and many ask.
    world.close(3019).await;
    let name = world.open(5000).await;
    let nobody = world.let_in(&name).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3)).await;
    tokio::time::resume();
    let (before, start) = (listings(&fake), Instant::now());
    let all = join_all((0..10).map(|_| nobody.file(&name))).await;
    assert_eq!(all, [StatusCode::BAD_GATEWAY; 10]);
    let made = listings(&fake) - before;
    assert!((1..=most(start)).contains(&made), "{made}");
    world.finish().await;
}

/// An address of this machine that is not the loopback: that one has more room.
fn outer_address() -> std::net::IpAddr {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip()
}

fn allow_many_files() {
    use rustix::process::{getrlimit, setrlimit, Resource};
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = Some(8192.min(limit.maximum.unwrap_or(u64::MAX)));
    setrlimit(Resource::Nofile, limit).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_of_400_files_comes_whole() {
    allow_many_files();
    let site = Site::with(Router::new().fallback(async || {
        tokio::time::sleep(Duration::from_millis(20)).await;
        "a file"
    }))
    .await;
    for is_proxied in [false, true] {
        let served = site.world.serves(|limits| {
            if is_proxied {
                limits.trusted = vec!["127.0.0.0/8".parse().unwrap()];
            }
        });
        let mut served = served.await;
        if !is_proxied {
            served.address.set_ip(outer_address());
        }
        // The page itself, which comes alone.
        let from = match is_proxied {
            true => "X-Forwarded-For: 198.51.100.1\r\n",
            false => "",
        };
        let head = site.browser.head(&site.name, "GET /file", from);
        let page = served.tells(head.as_bytes()).await;
        assert!(page.ends_with("a file"), "{page}");
        let (served, head) = (&served, &head);
        // A browser has at most 32 connections to one address without a proxy.
        let at_once = if is_proxied { 100 } else { 32 };
        let files = futures_util::stream::iter(0..400)
            .map(|_| served.tells(head.as_bytes()))
            .buffer_unordered(at_once);
        let files: Vec<String> = soon(files.collect()).await;
        for file in &files {
            assert!(file.starts_with("HTTP/1.1 200 "), "{file}");
            assert!(file.ends_with("a file"), "{file}");
        }
        assert_eq!(files.len(), 400);
    }
    assert_eq!(listings(&site.fake), 1);
    site.finish().await;
}

/// Only what takes a place of its owner's goes past the limit of its address. The rest would
/// take those that are for everybody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_known_cookie_helps_only_where_it_takes_room() {
    use triple_c_web::memory::MOST_PLAIN_PER_ADDRESS;
    let site = Site::with(Router::new().fallback(async || "a file")).await;
    assert_eq!(site.gets("/").await.status, StatusCode::OK);
    let trusted = |limits: &mut triple_c_web::serve::Limits| {
        limits.trusted = vec!["127.0.0.0/8".parse().unwrap()];
    };
    let served = site.world.serves(trusted).await;
    let from = "X-Forwarded-For: 198.51.100.1\r\n";
    // All that one address can have, with requests whose bodies do not come.
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let mut stream = TcpStream::connect(served.address).await.unwrap();
        let asks = format!(
            "POST /.triple-c/enter HTTP/1.1\r\nHost: {0}.example.com\r\n\
             Origin: https://{0}.example.com\r\nSec-Fetch-Site: same-origin\r\n{from}\
             Expect: 100-continue\r\nContent-Length: 43\r\n\r\n",
            site.name
        );
        stream.write_all(asks.as_bytes()).await.unwrap();
        // It waits for the body now.
        let begun = soon(head(&mut stream)).await;
        assert!(begun.starts_with("HTTP/1.1 100 "), "{begun}");
        open.push(stream);
    }
    let known = |line: &str| {
        let more = format!("{from}Connection: close\r\n");
        site.browser.head(&site.name, line, &more)
    };
    let status = async |asks: String| {
        let answer = served.tells(asks.as_bytes()).await;
        answer[9..12].parse::<u16>().unwrap()
    };
    assert_eq!(status(known("GET /a.js")).await, 200);
    for line in [
        "GET /.triple-c/enter",
        "GET /.triple-c/enter.js",
        "TRACE /a.js",
    ] {
        assert_eq!(status(known(line)).await, 429, "{line}");
    }
    let elsewhere = known("GET /a.js").replace("same-origin", "same-site");
    assert_eq!(status(elsewhere).await, 429);
    let of_the_service = known("GET /a.js").replace(&format!("Host: {}", site.name), "Host: tcw");
    assert_eq!(status(of_the_service).await, 429);

    // Once the session has ended, it is forgotten with the first request that is asked about.
    let out = site.world.client.send(Method::POST, "/api/sign-out", None);
    assert!(out.await.status.is_success());
    soon(async {
        while status(known("GET /a.js")).await != 429 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_tabs_at_once_all_work() {
    allow_many_files();
    let site = Site::with(
        Router::new()
            .route("/ws", repeats(Arc::default()))
            .fallback(async || "a file"),
    )
    .await;
    let served = site.world.serves(|_| ()).await;
    let opens = || websocket(&served, &site.browser, &site.name, "/ws");
    let tabs = join_all((0..10).map(|_| opens())).await;
    assert!(tabs.iter().all(Result::is_ok));
    let head = site.browser.head(&site.name, "GET /file", "");
    let files = async || {
        let files = futures_util::stream::iter(0..200)
            .map(|_| served.tells(head.as_bytes()))
            .buffer_unordered(100);
        let files: Vec<String> = soon(files.collect()).await;
        for file in files {
            assert!(file.ends_with("a file"), "{file}");
        }
    };
    files().await;
    let more = [opens().await, opens().await];
    assert!(more.iter().all(Result::is_ok));
    let last = opens().await;
    assert_eq!(last.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
    files().await;
    drop((tabs, more));
    // Their places come back.
    soon(async { while opens().await.is_err() {} }).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_database_that_hangs_shuts_nobody_else_out() {
    use sqlx::Connection;
    allow_many_files();
    let site = Site::new().await;
    site.fake.listen(false, 3000, OK);
    let served = site
        .world
        .serves(|limits| limits.trusted = vec!["127.0.0.0/8".parse().unwrap()])
        .await;
    assert_eq!(site.browser.file(&site.name).await, StatusCode::OK);
    let mut holder = sqlx::PgConnection::connect_with(&site.world.pool.connect_options())
        .await
        .unwrap();
    let held = common::process_id(&mut holder).await;
    let mut lock = holder.begin().await.unwrap();
    sqlx::query("LOCK TABLE port_sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    // What is known of the good one is old by now.
    tokio::time::sleep(Duration::from_secs(11)).await;
    let mut open = Vec::new();
    for number in 0..300 {
        let mut stream = TcpStream::connect(served.address).await.unwrap();
        let browser = match number < 200 {
            true => site.world.browser().with_token(&format!("{number:0>43}")),
            false => site.browser.clone(),
        };
        let from = format!(
            "X-Forwarded-For: 198.51.{}.{}\r\n",
            number / 200,
            number % 200
        );
        let head = browser.head(&site.name, "GET /file", &from);
        stream.write_all(head.as_bytes()).await.unwrap();
        open.push(stream);
    }
    common::wait_for_blocked(&site.world.pool, held, 1).await;
    for _ in 0..5 {
        for (path, status) in [("/", "200"), ("/healthz", "200"), ("/connect", "4")] {
            let asks = format!(
                "GET {path} HTTP/1.1\r\nHost: tcw.example.com\r\nX-Forwarded-For: 192.0.2.9\r\n\
                 Connection: close\r\n\r\n"
            );
            let answer = served.tells(asks.as_bytes()).await;
            let expected = format!("HTTP/1.1 {status}");
            assert!(answer.starts_with(&expected), "{path}: {answer}");
        }
    }
    // Each of them hears that nobody knows, or that there is no room.
    for mut stream in open {
        let mut answer = [0; 12];
        soon(stream.read_exact(&mut answer)).await.unwrap();
        let status = std::str::from_utf8(&answer[9..]).unwrap();
        assert!(["503", "429"].contains(&status), "{status}");
    }
    lock.commit().await.unwrap();
    site.finish().await;
}

#[tokio::test]
async fn what_goes_wrong_is_said() {
    let mut site = Site::new().await;
    let long = format!(
        "HTTP/1.1 200 OK\r\nX-Long: {}\r\n\r\n",
        "a".repeat(40 * 1024)
    );
    let many = format!("HTTP/1.1 200 OK\r\n{}\r\n", "X-Many: 1\r\n".repeat(101));
    let mut names = HashSet::new();
    let mut asks = async |port: u16, answer: Option<&str>| {
        if let Some(answer) = answer {
            site.fake.listen(false, port, answer);
        }
        let name = site.world.open(port).await;
        assert!(names.insert(name.clone()));
        let browser = site.world.let_in(&name).await;
        // A listing that is older says nothing of a port that nobody had asked for.
        let both = async {
            tokio::join!(
                browser.asks(&name, "/", "document"),
                browser.asks(&name, "/", "empty")
            )
        };
        let ((page, other), ()) = tokio::join!(both, site.passes(Duration::from_secs(3)));
        (page, other)
    };
    let check = |(page, other): (Reply, Reply), status: u16, says: &str| {
        for (reply, kind) in [(&page, "text/html"), (&other, "text/plain")] {
            assert_eq!(reply.status.as_u16(), status, "{}", reply.text());
            let given = reply.headers[header::CONTENT_TYPE].to_str().unwrap();
            assert!(given.starts_with(kind), "{given}");
            let text = reply.text().to_lowercase();
            assert!(text.contains(&says.to_lowercase()), "{}", reply.text());
            // On a page it is a sentence.
            let text = reply.text().split("<p>").nth(1);
            let is_sentence = text.is_some_and(|text| {
                text.starts_with(|c: char| c.is_ascii_uppercase()) && text.contains(".</p>")
            });
            assert_eq!(is_sentence, kind == "text/html", "{}", reply.text());
            assert!(!reply.text().contains("<script"));
            assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
            let policy = reply.headers[header::CONTENT_SECURITY_POLICY].to_str();
            assert!(policy.unwrap().starts_with("default-src 'none'"));
            assert_eq!(
                reply.headers.contains_key(header::RETRY_AFTER),
                status == 503
            );
        }
    };
    check(asks(4000, None).await, 502, "nothing listens");
    check(asks(4001, Some(&long)).await, 502, "longer than 32 KiB");
    check(asks(4002, Some(&many)).await, 502, "more than 100");
    check(
        asks(4003, Some("what is this\r\n\r\n")).await,
        502,
        "no proper answer",
    );
    check(asks(4004, Some("")).await, 502, "no proper answer");

    // No head within 2 minutes.
    let silent = Program {
        stays: true,
        ..Program::default()
    };
    site.fake.run_program(false, 3000, silent);
    let page = site.browser.asks(&site.name, "/", "document");
    let other = site.browser.asks(&site.name, "/", "empty");
    let ((page, other), ()) = tokio::join!(
        async { tokio::join!(page, other) },
        site.passes(Duration::from_secs(130))
    );
    check((page, other), 504, "within 2 minutes");

    // All streams are taken for as long as one waits.
    let rooms = site.world.state.hub.ports();
    let mut taken = Vec::new();
    while let Ok(room) = rooms.stream(site.world.ann, false, Duration::ZERO).await {
        taken.push(room);
    }
    let page = site.browser.asks(&site.name, "/", "document");
    let other = site.browser.asks(&site.name, "/", "empty");
    let ((page, other), ()) = tokio::join!(
        async { tokio::join!(page, other) },
        site.passes(Duration::from_secs(130))
    );
    check((page, other), 503, "too much is open");
    drop(taken);

    site.machine = None;
    let page = site.browser.asks(&site.name, "/", "document").await;
    let other = site.gets("/").await;
    check((page, other), 503, "the system is not connected");

    // An old browser hears why.
    let old = [("accept", "text/html,*/*")];
    let reply = site
        .browser
        .sends(Method::GET, &site.name, "/", &old, "")
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.text().contains("<h1>") && reply.text().contains("2023"));
    site.finish().await;
}

/// The service stops while things are open.
#[tokio::test]
async fn stopping_ends_what_is_open() {
    let ended = Arc::new(AtomicUsize::new(0));
    let site = Site::with(Router::new().route("/ws", repeats(ended.clone())).fallback(
        async || Body::from_stream(futures_util::stream::pending::<Result<Bytes, Infallible>>()),
    ))
    .await;
    let mut served = site.world.serves(|_| ()).await;
    let _socket = websocket(&served, &site.browser, &site.name, "/ws")
        .await
        .unwrap();
    let mut stream = TcpStream::connect(served.address).await.unwrap();
    let request = site.browser.head(&site.name, "GET /", "");
    stream.write_all(request.as_bytes()).await.unwrap();
    assert!(soon(head(&mut stream)).await.starts_with("HTTP/1.1 200 "));
    served.stop.take().unwrap().send(()).unwrap();
    soon(&mut served.server).await.unwrap();
    until(|| ended.load(SeqCst) == 1).await;
    until(|| site.fake.gone.load(SeqCst) == 2).await;
    let name = PortName::parse(&site.name).unwrap();
    assert_eq!(format!("{name:?}"), "PortName(<redacted>)");
    site.finish().await;
}
