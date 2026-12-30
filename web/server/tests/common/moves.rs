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

/// That the answer says of a pass or a code that it is good for nothing, and no more: not
/// whether there ever was one, or why it ended.
pub fn is_over(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.text());
    let expected = serde_json::json!({ "error": "not signed in", "code": "copy_pass_ended" });
    assert_eq!(reply.json(), expected);
}

#[derive(Clone)]
pub struct App {
    pub router: Router,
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
        let reply = self.show().await;
        match reply.status {
            StatusCode::OK => true,
            StatusCode::UNAUTHORIZED => {
                is_over(&reply);
                false
            }
            other => panic!("{other}"),
        }
    }
}

/// The SHA-256 of something, in small hexadecimal digits.
pub fn sum(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digits = sha2::Sha256::digest(bytes);
    digits.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the app does with its pass.
impl App {
    pub async fn send_json(&self, method: Method, path: &str, body: Value) -> Reply {
        let mut request = self.request(method, path);
        let kind = "application/json".parse().unwrap();
        request.headers_mut().insert(header::CONTENT_TYPE, kind);
        *request.body_mut() = Body::from(body.to_string());
        send(&self.router, request).await
    }

    pub async fn plan(&self) -> Reply {
        let plan = serde_json::json!({
            "format": 1, "project": "Mein Gärtchen", "files": 1000, "bytes": 1 << 20,
            "memory": "beside",
        });
        self.send_json(Method::PUT, "/api/move/plan", plan).await
    }

    pub async fn announce(&self, number: u32, bundle: &[u8]) -> Reply {
        let about = serde_json::json!({ "size": bundle.len(), "sha256": sum(bundle) });
        let path = format!("/api/move/bundles/{number}");
        self.send_json(Method::POST, &path, about).await
    }

    /// The same with files of the project.
    pub async fn plan_files(&self) -> Reply {
        let plan = serde_json::json!({
            "format": 2, "project": "Mein Gärtchen", "files": 1000, "bytes": 1 << 20,
            "memory": "beside", "workspace_files": 900, "workspace_bytes": 1 << 19,
            "largest": 1 << 20,
        });
        self.send_json(Method::PUT, "/api/move/plan", plan).await
    }

    /// `piece` of `bundle`, from this offset on.
    pub async fn piece(&self, number: u32, bundle: &[u8], offset: usize, piece: &[u8]) -> Reply {
        self.piece_of(number, bundle, offset, piece, "").await
    }

    /// The same while the one in front of it is still on its way.
    pub async fn ahead(&self, number: u32, bundle: &[u8], offset: usize, piece: &[u8]) -> Reply {
        self.piece_of(number, bundle, offset, piece, "&ahead=yes")
            .await
    }

    async fn piece_of(
        &self,
        number: u32,
        bundle: &[u8],
        offset: usize,
        piece: &[u8],
        more: &str,
    ) -> Reply {
        let (whole, own) = (sum(bundle), sum(piece));
        let path = format!("/api/move/bundles/{number}/{offset}?bundle={whole}&sha256={own}{more}");
        let mut request = self.request(Method::PUT, &path);
        *request.body_mut() = Body::from(piece.to_vec());
        send(&self.router, request).await
    }

    /// Announces a bundle and sends what is missing, in pieces of `size`.
    pub async fn send_bundle(&self, number: u32, bundle: &[u8], size: usize) {
        let reply = self.announce(number, bundle).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let mut there = reply.json()["received"].as_u64().unwrap() as usize;
        while there < bundle.len() {
            let end = bundle.len().min(there + size);
            let reply = self.piece(number, bundle, there, &bundle[there..end]).await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
            assert_eq!(reply.json()["received"], end);
            there = end;
        }
    }

    pub async fn unpack(&self, number: u32) -> Reply {
        let path = format!("/api/move/bundles/{number}/unpack");
        self.send(Method::POST, &path).await
    }

    pub async fn place(&self, bundles: u32) -> Reply {
        let whole = serde_json::json!({ "bundles": bundles });
        self.send_json(Method::POST, "/api/move/place", whole).await
    }

    /// Asks how far it is until nothing is to be done any more.
    pub async fn rest(&self) -> Value {
        super::machine::soon(async {
            loop {
                let shown = self.show().await;
                assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
                let shown = shown.json();
                if shown["work"].is_null() {
                    return shown;
                }
                // A pass can ask 600 times a minute, and a slow machine may need all of it.
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        })
        .await
    }
}
