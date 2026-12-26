//! Ports of systems with an address of their own, and browsers there.

use std::net::SocketAddr;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::auth::session;
use triple_c_web::hosts::PortName;
use triple_c_web::serve::Peer;
use triple_c_web::systems::SystemId;
use triple_c_web::AppState;
use uuid::Uuid;

use super::enrol::add_system;
use super::{add_user, send, Client, Reply, COOKIE};

/// The name below which ports have theirs in tests.
pub const BASE: (&str, &str) = ("TCW_PORTS_DOMAIN", "example.com");
const ASK: &str = "__Host-tcw-ask-";
const PORT: &str = "__Host-tcw-port";

/// The service with addresses for ports, and Ann with a system.
pub struct World {
    pub pool: PgPool,
    pub state: AppState,
    pub router: Router,
    pub ann: Uuid,
    pub system: SystemId,
    pub client: Client,
}

impl World {
    pub async fn new() -> World {
        let pool = super::test_db().await;
        let state = super::state_with(pool.clone(), &[BASE]);
        let router = triple_c_web::app(state.clone());
        let ann = add_user(&pool, "ann", false, &[]).await;
        let system = add_system(&pool, ann, "box").await;
        let client = Client::signed_in(&router, &pool, ann).await;
        World {
            pool,
            state,
            router,
            ann,
            system,
            client,
        }
    }

    pub fn path(&self) -> String {
        format!("/api/systems/{}/ports", self.system.0)
    }

    pub async fn try_open(&self, port: u16) -> Reply {
        let body = Some(json!({ "port": port }));
        self.client.send(Method::POST, &self.path(), body).await
    }

    /// The name of a port that is open from now on.
    pub async fn open(&self, port: u16) -> String {
        let reply = self.try_open(port).await;
        assert!(reply.status.is_success(), "{}", reply.text());
        reply.json()["name"].as_str().unwrap().into()
    }

    pub async fn close(&self, port: u16) {
        let path = format!("{}/{port}", self.path());
        let reply = self.client.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    pub fn browser(&self) -> Browser {
        Browser::new(&self.router)
    }

    /// A browser that Ann has let in at a port.
    pub async fn let_in(&self, name: &str) -> Browser {
        let mut browser = self.browser();
        let entered = browser.goes_in(&self.client, name).await;
        assert_eq!(entered.status, StatusCode::NO_CONTENT, "{}", entered.text());
        browser
    }

    /// Also if the test closed the pool.
    pub async fn finish(self) {
        let options = (*self.pool.connect_options()).clone();
        let pool = PgPool::connect_with(options).await.unwrap();
        super::drop_test_db(pool).await;
    }
}

/// What asks at the address of a port, with its cookies.
#[derive(Clone)]
pub struct Browser {
    router: Router,
    pub cookies: Vec<(String, String)>,
    /// Where its requests come from.
    pub address: SocketAddr,
}

impl Browser {
    pub fn new(router: &Router) -> Browser {
        Browser {
            router: router.clone(),
            cookies: Vec::new(),
            address: "192.0.2.1:40000".parse().unwrap(),
        }
    }

    pub fn at(mut self, ip: &str) -> Browser {
        self.address = format!("{ip}:40000").parse().unwrap();
        self
    }

    /// With this cookie of a port and no other.
    pub fn with_token(mut self, token: &str) -> Browser {
        self.cookies = vec![(PORT.into(), token.into())];
        self
    }

    pub fn token(&self) -> &str {
        let found = self.cookies.iter().find(|(name, _)| name == PORT);
        &found.expect("it was not let in").1
    }

    pub fn ask_cookies(&self) -> Vec<(String, String)> {
        let mut all = self.cookies.clone();
        all.retain(|(name, _)| name.starts_with(ASK));
        all
    }

    /// Keeps what an answer sets, as a browser does.
    pub fn keep(&mut self, reply: &Reply) {
        for set in reply.headers.get_all(header::SET_COOKIE) {
            let pair = set.to_str().unwrap().split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            self.cookies.retain(|(known, _)| known != name);
            self.cookies.push((name.into(), value.into()));
        }
    }

    /// Sends a request to the port called `name`, as it is.
    pub async fn sends(
        &self,
        method: Method,
        name: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, format!("{name}.example.com"))
            .extension(Peer(self.address));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if !self.cookies.is_empty() {
            let pairs = self.cookies.iter();
            let pairs: Vec<_> = pairs
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header(header::COOKIE, pairs.join("; "));
        }
        send(
            &self.router,
            request.body(Body::from(body.to_owned())).unwrap(),
        )
        .await
    }

    /// Asks for `path` as `kind`: `document` is a page of its own.
    pub async fn asks(&self, name: &str, path: &str, kind: &str) -> Reply {
        let headers = [("sec-fetch-dest", kind)];
        self.sends(Method::GET, name, path, &headers, "").await
    }

    /// What a script at the port gets for a file.
    pub async fn file(&self, name: &str) -> StatusCode {
        self.asks(name, "/file", "empty").await.status
    }

    /// Begins the way in, and returns the hash that it takes to the service.
    pub async fn begins(&mut self, name: &str) -> String {
        let reply = self.asks(name, "/.triple-c/open", "document").await;
        self.keep(&reply);
        let (to, hash, path) = leads_to(&reply);
        assert_eq!((&*to, &*path), (name, "/"));
        hash
    }

    /// Brings a code to the address of a port.
    pub async fn enters(&self, name: &str, code: &str) -> Reply {
        let origin = format!("https://{name}.example.com");
        let headers = [("origin", &*origin)];
        self.sends(Method::POST, name, "/.triple-c/enter", &headers, code)
            .await
    }

    /// The whole way in, with the session of `client`.
    pub async fn goes_in(&mut self, client: &Client, name: &str) -> Reply {
        let hash = self.begins(name).await;
        let code = code(client, name, &hash).await;
        let entered = self.enters(name, &code).await;
        self.keep(&entered);
        entered
    }
}

/// The name, the hash and the path that a browser is sent to the service with.
pub fn leads_to(reply: &Reply) -> (String, String, String) {
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    let to = reply.headers[header::LOCATION].to_str().unwrap();
    let fragment = to.strip_prefix("https://tcw.example.com/port#").unwrap();
    let (name, rest) = fragment.split_once('.').unwrap();
    let (hash, path) = rest.split_at(43);
    (name.into(), hash.into(), path.into())
}

pub async fn ask_to_enter(client: &Client, name: &str, hash: &str, path: &str) -> Reply {
    let body = json!({ "asked": hash, "path": path });
    let to = format!("/api/ports/{name}/enter");
    client.send(Method::POST, &to, Some(body)).await
}

/// A code that `client` gets for a browser.
pub async fn code(client: &Client, name: &str, hash: &str) -> String {
    let reply = ask_to_enter(client, name, hash, "/").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let body: Value = reply.json();
    let start = format!("https://{name}.example.com/.triple-c/enter#");
    let rest = body["to"].as_str().unwrap().strip_prefix(&*start).unwrap();
    rest.strip_suffix('/').unwrap().into()
}

/// A port of a system with a code and the cookie of a browser, put into the database.
pub async fn add_used_port(pool: &PgPool, owner: Uuid, system: SystemId) {
    let token = session::create(pool, owner, Utc::now()).await.unwrap();
    let port = Uuid::new_v4();
    let name = PortName::random().unwrap();
    sqlx::query(
        "INSERT INTO ports (id, name, system_id, owner_id, port) VALUES ($1, $2, $3, $4, 3000)",
    )
    .bind(port)
    .bind(name.as_str())
    .bind(system)
    .bind(owner)
    .execute(pool)
    .await
    .unwrap();
    for insert in [
        "INSERT INTO port_codes VALUES (sha256(convert_to($1, 'UTF8')), $2,
             sha256(convert_to($1, 'UTF8')), '\\x01', '{}', now())",
        "INSERT INTO port_sessions VALUES (sha256(convert_to($1, 'UTF8')), $2,
             sha256(convert_to($1, 'UTF8')), '{}', now())",
    ] {
        let insert = sqlx::query(insert).bind(token.expose()).bind(port);
        insert.execute(pool).await.unwrap();
    }
}

/// How many ports, codes and cookies of browsers there are for a system.
pub async fn count(pool: &PgPool, system: SystemId) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM ports WHERE system_id = $1),
             (SELECT count(*) FROM port_codes JOIN ports p ON p.id = port_id WHERE system_id = $1),
             (SELECT count(*) FROM port_sessions JOIN ports p ON p.id = port_id WHERE system_id = $1)",
    )
    .bind(system)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The service's own cookie, as a browser sends it there.
pub fn own_cookie(client: &Client) -> String {
    format!("{COOKIE}={}", client.token.as_deref().unwrap())
}
