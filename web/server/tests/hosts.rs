//! Which name leads where: the service, a port of a system, or nowhere.

use std::net::SocketAddr;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use axum::{Extension, Router};
use sqlx::PgPool;
use triple_c_web::config::Config;
use triple_c_web::hosts::{called, Called, PortName};
use triple_c_web::routes::table;
use triple_c_web::serve::Peer;
use uuid::Uuid;

mod common;

use common::ports::leads_to;
use common::{add_user, config_with, send, Client, Reply, COOKIE, ORIGIN};

/// That of a port, as far as its form goes.
const NAME: &str = "abcdefghijklmnopqrstuvw234";
const AT_A_PORT: &str = "abcdefghijklmnopqrstuvw234.example.com";
/// Of the service in tests, which is `tcw.example.com`.
const BASE: (&str, &str) = ("TCW_PORTS_DOMAIN", "example.com");

/// What the service says for `domain` if it does not start with it.
fn refusal(public_url: &str, domain: &str) -> String {
    let settings = [("TCW_PUBLIC_URL", public_url), ("TCW_PORTS_DOMAIN", domain)];
    match config_with(&settings) {
        Ok(_) => panic!("{domain:?} was taken for {public_url}"),
        Err(refusal) => refusal,
    }
}

#[test]
fn the_domain_of_ports_is_a_plain_name() {
    let long = format!("{}.example.com", ["a"; 110].join("."));
    let long_label = format!("{}.example.com", "a".repeat(64));
    for wrong in [
        "https://a.example.com",
        "*.example.com",
        "example",
        "192.0.2.1",
        "[2001:db8::1]",
        // Browsers take these for addresses too.
        "0x7f.1",
        "a.example.7",
        "a.example.com.",
        ".example.com",
        "a..example.com",
        "a.example.com:8443",
        "a.example.com/x",
        "ann@example.com",
        "a b.example.com",
        "a_b.example.com",
        "-a.example.com",
        "a-.example.com",
        "b\u{fc}cher.example.com",
        "xn--a.example.com",
        // Nobody else's machine is reached in the clear, and nothing is secret there.
        "localhost",
        &long,
        &long_label,
    ] {
        let said = refusal(ORIGIN, wrong);
        assert!(said.starts_with("TCW_PORTS_DOMAIN "), "{wrong}: {said}");
        // It may be a secret put in the wrong variable.
        let ours = "such as triple-c.example.com";
        assert!(!said.replace(ours, "").contains(wrong), "{said}");
    }

    let name = PortName::parse(NAME).unwrap();
    for (public_url, given, origin) in [
        (ORIGIN, "Dev.Example.com", "https://NAME.dev.example.com"),
        (
            ORIGIN,
            "xn--bcher-kva.example",
            "https://NAME.xn--bcher-kva.example",
        ),
        (
            "https://tcw.example.com:8443",
            "tcw.example.com",
            "https://NAME.tcw.example.com:8443",
        ),
        (
            "http://localhost:8080",
            "localhost",
            "http://NAME.localhost:8080",
        ),
    ] {
        let settings = [("TCW_PUBLIC_URL", public_url), ("TCW_PORTS_DOMAIN", given)];
        let domain = config_with(&settings).unwrap().ports_domain.unwrap();
        assert_eq!(domain.origin(&name), origin.replace("NAME", NAME));
    }
    // Their cookies would cross the network in the clear, or belong to nobody.
    refusal("http://localhost:8080", "example.com");
    refusal("http://127.0.0.1:8080", "localhost");

    for unset in ["", " "] {
        let config = config_with(&[("TCW_PORTS_DOMAIN", unset)]);
        match unset {
            "" => assert!(config.unwrap().ports_domain.is_none()),
            _ => assert!(config.is_err()),
        }
    }
    assert!(config_with(&[]).unwrap().ports_domain.is_none());
}

#[test]
fn a_public_url_that_looks_like_a_port_is_refused() {
    let said = refusal(&format!("https://{AT_A_PORT}"), "example.com");
    assert!(said.starts_with("TCW_PORTS_DOMAIN "), "{said}");
    // Also as one writes it with a dot at the end, which is the same host.
    refusal(&format!("https://{AT_A_PORT}."), "example.com");
    // It is one only directly below the base, and only with such a name.
    for (public_url, domain) in [
        (format!("https://{AT_A_PORT}"), AT_A_PORT),
        (format!("https://a.{AT_A_PORT}"), "example.com"),
        (format!("https://a{AT_A_PORT}"), "example.com"),
    ] {
        let settings = [
            ("TCW_PUBLIC_URL", &*public_url),
            ("TCW_PORTS_DOMAIN", domain),
        ];
        assert!(config_with(&settings).is_ok(), "{public_url} {domain}");
    }
}

#[test]
fn a_name_of_a_port_is_random_and_not_in_logs() {
    let names = [(); 200].map(|()| PortName::random().unwrap());
    let mut seen = std::collections::HashSet::new();
    let mut characters = std::collections::HashSet::new();
    for name in &names {
        assert_eq!(PortName::parse(name.as_str()).as_ref(), Some(name));
        assert!(seen.insert(name.as_str()));
        characters.extend(name.as_str().bytes());
    }
    // All of them, and so 5 bits for each.
    assert_eq!(characters.len(), 32);
    let shown = format!("{:?}", Called::Port(names[0].clone()));
    assert!(!shown.contains(names[0].as_str()), "{shown}");

    for wrong in [&NAME[1..], &format!("{NAME}a"), &NAME.to_uppercase(), ""] {
        assert!(PortName::parse(wrong).is_none(), "{wrong}");
    }
}

fn headers(hosts: &[&[u8]]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for host in hosts {
        headers.append(header::HOST, HeaderValue::from_bytes(host).unwrap());
    }
    // Whoever sends a request could say anything here.
    for name in ["x-forwarded-host", "x-original-host"] {
        headers.insert(name, HeaderValue::from_static(AT_A_PORT));
    }
    headers
}

/// Where a request to `/` with this `Host` leads.
fn leads(config: &Config, host: &str) -> Called {
    called(config, &Uri::from_static("/"), &headers(&[host.as_bytes()]))
}

fn port() -> Called {
    Called::Port(PortName::parse(NAME).unwrap())
}

#[test]
fn each_host_leads_to_one_place() {
    let config = config_with(&[BASE]).unwrap();
    let upper = AT_A_PORT.to_uppercase();
    for (host, place) in [
        ("tcw.example.com", Called::Service),
        ("TCW.Example.COM", Called::Service),
        ("tcw.example.com:443", Called::Service),
        ("tcw.example.com:8443", Called::Service),
        ("tcw.example.com:", Called::Service),
        (AT_A_PORT, port()),
        (&upper, port()),
        (&format!("{AT_A_PORT}:443"), port()),
        (&format!("{AT_A_PORT}:8080"), port()),
        // 25 and 27 characters, and some that are in no name.
        (&AT_A_PORT[1..], Called::Nobody),
        (&format!("a{AT_A_PORT}"), Called::Nobody),
        ("abcdefghijklmnopqrstuvw231.example.com", Called::Nobody),
        ("abcdefghijklmnopqrstuvw23-.example.com", Called::Nobody),
        ("abcdefghijklmnopqrstuvw23_.example.com", Called::Nobody),
        (&format!("a.{AT_A_PORT}"), Called::Nobody),
        (&format!("{NAME}.a.example.com"), Called::Nobody),
        ("other.example.com", Called::Nobody),
        ("a.tcw.example.com", Called::Nobody),
        (".example.com", Called::Nobody),
        // The same host for DNS, and another one for a browser.
        (&format!("{AT_A_PORT}."), Called::Nobody),
        (&format!("{AT_A_PORT}.:443"), Called::Nobody),
        (&format!("{AT_A_PORT}.."), Called::Nobody),
        ("tcw.example.com.", Called::Nobody),
        // Not below the base.
        ("example.com", Called::Service),
        ("example.com.", Called::Service),
        (&format!("{NAME}example.com"), Called::Service),
        (&format!("{AT_A_PORT}.test"), Called::Service),
        ("localhost", Called::Service),
        ("localhost:8080", Called::Service),
        ("127.0.0.1:8080", Called::Service),
        ("[::1]", Called::Service),
        ("[::1]:8080", Called::Service),
        ("web_1:8080", Called::Service),
        ("", Called::Service),
    ] {
        assert_eq!(leads(&config, host), place, "{host}");
    }

    // An address without `Host`, as HTTP/1.0 may send it, and with the same one.
    let address =
        |uri: &str, hosts: &[&[u8]]| called(&config, &uri.parse().unwrap(), &headers(hosts));
    let to_a_port = format!("http://{AT_A_PORT}:80/healthz");
    for hosts in [&[][..], &[&b""[..]], &[upper.as_bytes()]] {
        assert_eq!(address(&to_a_port, hosts), port());
    }
    assert_eq!(address(AT_A_PORT, &[]), port(), "of CONNECT");
    let to_nobody = "https://other.example.com/";
    assert_eq!(address(to_nobody, &[]), Called::Nobody);
    let to_the_service = "https://tcw.example.com/";
    assert_eq!(address(to_the_service, &[]), Called::Service);
    assert_eq!(address("/", &[]), Called::Service);
    assert_eq!(address("*", &[]), Called::Service);

    // With the service's own name as the base, what is beside it stays as it is.
    let config = config_with(&[("TCW_PORTS_DOMAIN", "tcw.example.com")]).unwrap();
    for (host, place) in [
        ("tcw.example.com", Called::Service),
        ("tcw.example.com.", Called::Service),
        (&format!("{NAME}.tcw.example.com"), port()),
        (AT_A_PORT, Called::Service),
        ("other.example.com", Called::Service),
        ("other.tcw.example.com", Called::Nobody),
    ] {
        assert_eq!(leads(&config, host), place, "{host}");
    }
    let local = [
        ("TCW_PUBLIC_URL", "http://localhost:8080"),
        ("TCW_PORTS_DOMAIN", "localhost"),
    ];
    let config = config_with(&local).unwrap();
    for (host, place) in [
        ("localhost:8080", Called::Service),
        ("127.0.0.1:8080", Called::Service),
        (&format!("{NAME}.localhost:8080"), port()),
        ("a.localhost:8080", Called::Nobody),
    ] {
        assert_eq!(leads(&config, host), place, "{host}");
    }
}

/// The whole service, as its program runs it.
fn service(pool: &PgPool, settings: &[(&str, &str)]) -> Router {
    triple_c_web::app(common::state_with(pool.clone(), settings))
}

fn no_database() -> PgPool {
    PgPool::connect_lazy("postgres://127.0.0.1:1/none").unwrap()
}

/// Requests whose host nobody can be sure of.
fn unclear() -> Vec<(String, Vec<Vec<u8>>)> {
    let of = |uri: &str, hosts: &[&[u8]]| {
        let hosts = hosts.iter().map(|host| host.to_vec()).collect();
        (uri.to_owned(), hosts)
    };
    let (public, port) = (&b"tcw.example.com"[..], AT_A_PORT.as_bytes());
    let mut all = vec![
        of("/healthz", &[public, port]),
        of("/healthz", &[port, public]),
        of("/healthz", &[public, public]),
        of("/healthz", &[b"localhost", port]),
        of("/healthz", &[b"", port]),
        of("http://tcw.example.com/healthz", &[port]),
        of(&format!("http://{AT_A_PORT}/healthz"), &[public]),
        of("http://tcw.example.com/healthz", &[b"localhost"]),
        of("http://tcw.example.com/healthz", &[b"tcw.example.com."]),
        of("/healthz", &[b"tcw.example.com\xff"]),
    ];
    // What is no host at all, but may be one for whoever passed it on.
    for wrong in [
        "{}, tcw.example.com",
        "x@{}",
        "{}@x",
        "{}/",
        "{}:x",
        "{}:1:2",
        "{} ",
        "{}?",
        "%61.{}",
        "[{}",
    ] {
        let wrong = wrong.replace("{}", AT_A_PORT);
        all.push(of("/healthz", &[wrong.as_bytes()]));
    }
    all
}

async fn ask(router: &Router, uri: &str, hosts: &[Vec<u8>]) -> Reply {
    let mut request = Request::get(uri);
    for host in hosts {
        request = request.header(header::HOST, host.as_slice());
    }
    send(router, request.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn two_hosts_or_another_one_in_the_address_are_refused() {
    let router = service(&no_database(), &[BASE]);
    for (uri, hosts) in unclear() {
        let reply = ask(&router, &uri, &hosts).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{uri} {hosts:?}");
        assert!(!reply.text().contains("example"), "{}", reply.text());
    }
}

fn is_sealed(reply: &Reply, case: &str) {
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("strict-transport-security", "max-age=31536000"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; \
             base-uri 'none'; form-action 'none'",
        ),
    ] {
        let found = reply.headers.get(name).map(|value| value.to_str().unwrap());
        assert_eq!(found, Some(value), "{case}: {name}");
    }
}

#[tokio::test]
async fn no_route_of_the_service_answers_at_a_ports_name() {
    let pool = common::test_db().await;
    let router = service(&pool, &[BASE]);
    let root = add_user(&pool, "root", true, &[]).await;
    let mut admin = Client::signed_in(&router, &pool, root).await;
    let (_, mut program) = Client::program(&router, &pool, root, &common::ALL_AREAS).await;
    let used = "UPDATE sessions SET last_seen_at = now() - interval '1 hour'";
    sqlx::query(used).execute(&pool).await.unwrap();
    assert_eq!(program.get("/api/token").await.status, StatusCode::OK);

    admin.host = Some(AT_A_PORT.into());
    program.host = Some(AT_A_PORT.into());
    let mut answers = std::collections::HashSet::new();
    let (mut walked, mut pages) = (0, 0);
    let id = Uuid::new_v4().to_string();
    let mut asked: Vec<_> = table()
        .iter()
        .map(|route| {
            let path = route
                .path
                .split('/')
                .map(|part| match part.starts_with('{') {
                    true => &*id,
                    false => part,
                });
            (route.method.clone(), path.collect::<Vec<_>>().join("/"))
        })
        .collect();
    asked.extend([(Method::GET, "/nowhere"), (Method::OPTIONS, "*")].map(|(m, p)| (m, p.into())));
    for (method, path) in asked {
        for client in [&admin, &program] {
            let mut request = client.request(method.clone(), &path);
            let headers = request.headers_mut().unwrap();
            // As a page there would ask, or whatever is no browser and says the same.
            headers.insert(
                header::ORIGIN,
                format!("https://{AT_A_PORT}").parse().unwrap(),
            );
            headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
            let reply = send(&router, request.body(Body::empty()).unwrap()).await;
            let case = format!("{method} {path}");
            is_sealed(&reply, &case);
            if path == "*" {
                assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{case}");
                continue;
            }
            if method == Method::GET {
                // A page could be there, for whoever is let in.
                let (name, _, there) = leads_to(&reply);
                assert_eq!((&*name, &*there), (NAME, &*path), "{case}");
                assert_eq!(reply.text(), "", "{case}");
                let set: Vec<_> = reply.headers.get_all(header::SET_COOKIE).iter().collect();
                assert_eq!(set.len(), 1, "{case}");
                let set = set[0].to_str().unwrap();
                assert!(set.starts_with("__Host-tcw-ask-"), "{case}: {set}");
                pages += 1;
                continue;
            }
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{case}");
            assert!(!reply.headers.contains_key(header::SET_COOKIE), "{case}");
            let mut headers: Vec<_> = reply.headers.iter().map(|h| format!("{h:?}")).collect();
            headers.sort();
            answers.insert((headers, reply.body));
        }
        walked += 1;
    }
    assert!(walked > 90 && pages > 90, "{walked} {pages}");
    assert_eq!(answers.len(), 1, "it says more than the 401: {answers:?}");

    // None of them did anything: signing out was among them.
    let is_unused: bool =
        sqlx::query_scalar("SELECT last_seen_at < now() - interval '50 minutes' FROM sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(is_unused);
    admin.host = Some("tcw.example.com".into());
    assert_eq!(admin.get("/api/me").await.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

/// Systems may have been told such an address. They come without a cookie.
#[tokio::test]
async fn below_the_base_only_machines_are_served() {
    let pool = common::test_db().await;
    let router = service(&pool, &[BASE]);
    let root = add_user(&pool, "root", true, &[]).await;
    let mut admin = Client::signed_in(&router, &pool, root).await;
    admin.host = Some("other.example.com".into());
    for path in [
        "/",
        "/healthz",
        "/api/me",
        "/terminal",
        "/auth/sign-in",
        "/app.js",
        "/connect/",
        "/mcp/x",
        "//connect",
        "/Connect",
        "/%63onnect",
        "/nowhere",
    ] {
        let reply = admin.get(path).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        is_sealed(&reply, path);
    }
    let out = admin.send(Method::POST, "/api/sign-out", None).await;
    assert_eq!(out.status, StatusCode::NOT_FOUND);

    for (method, path) in [
        (Method::GET, "/connect"),
        (Method::POST, "/mcp"),
        (Method::GET, "/aws-credentials"),
    ] {
        for credential in [None, Some("Bearer garbage")] {
            let ask = async |host: &str| {
                let mut request = Request::builder().method(method.clone()).uri(path);
                request = request.header(header::HOST, host);
                if let Some(credential) = credential {
                    request = request.header(header::AUTHORIZATION, credential);
                }
                send(&router, request.body(Body::empty()).unwrap()).await
            };
            let (there, here) = (ask("other.example.com").await, ask("tcw.example.com").await);
            assert_eq!(there.status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!((there.status, &there.body), (here.status, &here.body));
            // The service's own headers, so the service answered.
            assert_eq!(there.headers[header::REFERRER_POLICY], "same-origin");
        }
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn without_the_setting_every_name_is_the_services() {
    let pool = common::test_db().await;
    let router = service(&pool, &[]);
    let user = add_user(&pool, "ann", false, &[]).await;
    let mut client = Client::signed_in(&router, &pool, user).await;
    let dot = format!("{AT_A_PORT}.");
    for host in [
        AT_A_PORT,
        "other.example.com",
        "a.b.example.com",
        &dot,
        "x y",
    ] {
        client.host = Some(host.into());
        for path in ["/", "/healthz", "/api/me", "/terminal"] {
            assert_eq!(
                client.get(path).await.status,
                StatusCode::OK,
                "{host} {path}"
            );
        }
    }
    for (uri, hosts) in unclear() {
        let reply = ask(&router, &uri, &hosts).await;
        assert_eq!(reply.status, StatusCode::OK, "{uri} {hosts:?}");
    }
    let config = config_with(&[]).unwrap();
    for host in [AT_A_PORT, "other.example.com", &dot, "x y"] {
        assert_eq!(leads(&config, host), Called::Service, "{host}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn plain_http_leads_to_the_same_name() {
    let proxies = ("TCW_TRUSTED_PROXIES", "10.0.0.0/8");
    let from = |peer: &str, settings: &[(&str, &str)]| {
        let peer: SocketAddr = format!("{peer}:40000").parse().unwrap();
        service(&no_database(), settings).layer(Extension(Peer(peer)))
    };
    let ask = async |router: &Router, method: &Method, path: &str, host: &str, proto: &str| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, format!("https://{host}"))
            .header(header::COOKIE, format!("{COOKIE}=any"))
            .header("sec-fetch-site", "same-origin")
            .header("x-forwarded-proto", proto);
        send(router, request.body(Body::empty()).unwrap()).await
    };
    let router = from("10.0.0.5", &[proxies, BASE]);
    for (path, to) in [
        ("/", "/"),
        // This one belongs to the program.
        ("/healthz", "/healthz"),
        ("/a?b=c&d=%2F", "/a?b=c&d=%2F"),
        ("//evil.example/x", "//evil.example/x"),
    ] {
        for method in [Method::GET, Method::HEAD] {
            // The name's own case and port number are not taken over.
            let host = format!("{}:80", AT_A_PORT.to_uppercase());
            let reply = ask(&router, &method, path, &host, "https, HTTP").await;
            assert_eq!(reply.status, StatusCode::PERMANENT_REDIRECT, "{path}");
            let there = format!("https://{AT_A_PORT}{to}");
            assert_eq!(reply.headers[header::LOCATION], there, "{path}");
            is_sealed(&reply, path);
        }
    }
    for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
        let reply = ask(&router, &method, "/", AT_A_PORT, "http").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method}");
        assert!(!reply.headers.contains_key(header::LOCATION));
    }
    // Only if a proxy says so that is believed, and only if it was so.
    let reply = ask(&router, &Method::GET, "/", AT_A_PORT, "https").await;
    leads_to(&reply);
    let stranger = from("192.0.2.1", &[proxies, BASE]);
    let reply = ask(&stranger, &Method::GET, "/", AT_A_PORT, "http").await;
    leads_to(&reply);
    // Where there is nothing, there is nothing better either.
    let reply = ask(&router, &Method::GET, "/", "other.example.com", "http").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    // With a port number in the public address, the same one.
    let public = ("TCW_PUBLIC_URL", "https://tcw.example.com:8443");
    let router = from("10.0.0.5", &[proxies, BASE, public]);
    let reply = ask(&router, &Method::GET, "/a", AT_A_PORT, "http").await;
    let there = format!("https://{AT_A_PORT}:8443/a");
    assert_eq!(reply.headers[header::LOCATION], there);
}
