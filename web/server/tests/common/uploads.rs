//! What a page does to upload a file.

use axum::body::Body;
use axum::http::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use triple_c_web::files::BLOCK;

use super::{send, Client, Reply};

pub struct Upload {
    pub system: uuid::Uuid,
    pub folder: String,
    pub name: String,
    pub content: Vec<u8>,
}

/// The sum of this, as the service and the system have it.
pub fn sum(content: &[u8]) -> String {
    let blocks = content.chunks(BLOCK as usize);
    let all = blocks.fold([0; 32], |sum, block| {
        Sha256::digest([&sum, block].concat()).into()
    });
    all.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Upload {
    pub fn path(&self) -> String {
        format!("/api/systems/{}/files/uploads", self.system)
    }

    pub fn about(&self) -> Value {
        json!({
            "folder": self.folder, "name": self.name, "source": "from home.txt",
            "size": self.content.len(), "changed": 1_790_000_000_123_i64,
        })
    }

    /// The body of a piece.
    pub fn body(&self, from: usize, to: usize, replaces: Option<&str>) -> Vec<u8> {
        let to = to.min(self.content.len());
        let head = json!({
            "upload": self.about(), "from": from, "replaces": replaces,
            "before": sum(&self.content[..from]), "after": sum(&self.content[..to]),
        });
        [format!("{head}\n").as_bytes(), &self.content[from..to]].concat()
    }

    pub async fn give(&self, client: &Client, body: Vec<u8>) -> Reply {
        let request = client.request(Method::PUT, &self.path());
        send(&client.router, request.body(Body::from(body)).unwrap()).await
    }

    pub async fn piece(&self, client: &Client, from: usize, to: usize) -> Reply {
        self.give(client, self.body(from, to, None)).await
    }

    pub async fn begin(&self, client: &Client) -> Reply {
        let about = Some(self.about());
        client.send(Method::POST, &self.path(), about).await
    }

    pub async fn give_up(&self, client: &Client) -> Reply {
        let path = format!("{}/give-up", self.path());
        client.send(Method::POST, &path, Some(self.about())).await
    }
}
