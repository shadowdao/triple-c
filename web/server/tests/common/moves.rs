//! The desktop app, as `/api/move` sees it.

use std::net::SocketAddr;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use serde_json::Value;
use triple_c_web::serve::Peer;
use triple_c_web::systems::SystemId;

use super::{send, Client, Reply, ORIGIN};

/// What a code and a pass look like, and no one has.
pub const NO_CODE: &str = "tcwc_not-a-real-code-000000000000000000000000000";
pub const NO_PASS: &str = "tcwp_not-a-real-pass-000000000000000000000000000";

/// A new code for the system, as the page gets it.
pub async fn new_code(client: &Client, system: SystemId) -> String {
    let path = format!("/api/systems/{}/moves", system.0);
    let reply = client.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    code_in(&reply.json())
}

/// The code in the line that people paste into the app.
pub fn code_in(answer: &Value) -> String {
    let line = answer["line"].as_str().unwrap();
    let code = line.strip_prefix(&format!("{ORIGIN}/move#"));
    code.expect("the line is not as it should be").into()
}

#[derive(Clone)]
pub struct App {
    router: Router,
    pub secret: String,
    address: SocketAddr,
}

impl App {
    /// With a code or a pass, or whatever else.
    pub fn with(router: &Router, secret: &str) -> App {
        App {
            router: router.clone(),
            secret: secret.into(),
            address: "192.0.2.7:40000".parse().unwrap(),
        }
    }

    /// With the pass that it got for a new code.
    pub async fn started(router: &Router, client: &Client, system: SystemId) -> App {
        let app = App::with(router, &new_code(client, system).await);
        let reply = app.start().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let pass = reply.json()["pass"].as_str().unwrap().to_owned();
        App::with(router, &pass)
    }

    pub fn at(&self, address: &str) -> App {
        App {
            address: SocketAddr::new(address.parse().unwrap(), 40000),
            ..self.clone()
        }
    }

    pub fn request(&self, method: Method, path: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.secret))
            .extension(Peer(self.address))
            .body(Body::empty())
            .unwrap()
    }

    pub async fn send(&self, method: Method, path: &str) -> Reply {
        send(&self.router, self.request(method, path)).await
    }

    /// Uses the code.
    pub async fn start(&self) -> Reply {
        self.send(Method::POST, "/api/move").await
    }

    pub async fn show(&self) -> Reply {
        self.send(Method::GET, "/api/move").await
    }

    pub async fn finish(&self) -> StatusCode {
        self.send(Method::POST, "/api/move/finish").await.status
    }

    pub async fn give_up(&self) -> StatusCode {
        self.send(Method::DELETE, "/api/move").await.status
    }

    /// Whether the pass is good.
    pub async fn is_let_in(&self) -> bool {
        match self.show().await.status {
            StatusCode::OK => true,
            StatusCode::UNAUTHORIZED => false,
            other => panic!("{other}"),
        }
    }
}
