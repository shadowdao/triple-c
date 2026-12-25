//! Browsers that are told, and a push service inside the test process.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes128Gcm;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::sync::watch;
use triple_c_web::auth::session;
use triple_c_web::push::hosts::Finder;
use triple_c_web::push::{Push, PushTiming};
use triple_c_web::routes::router;
use triple_c_web::AppState;
use uuid::Uuid;

use super::https::Https;
use super::Client;

/// One that finds no host.
pub fn to_nobody() -> Arc<Push> {
    let finder = Finder::new(
        |_| false,
        |_| Box::pin(async { Err(std::io::Error::other("no host is asked for in a test")) }),
    );
    Arc::new(Push::with(Vec::new(), finder, None, PushTiming::default()).unwrap())
}

/// A new device of `user`, which nothing is sent to. It does not count as one of
/// their changes, nor is it in the log.
pub async fn add(state: &AppState, user: Uuid) -> Uuid {
    let mut state = state.clone();
    state.activity_limit = Arc::default();
    let url = format!("https://fcm.googleapis.com/{}", Uuid::new_v4());
    let token = session::create(&state.pool, user, chrono::Utc::now())
        .await
        .unwrap();
    let mut client = Client::anonymous(&router(state.clone()));
    client.token = Some(token.expose().into());
    let id = Device::new(&url).add(&client, true, true).await;
    sqlx::query("DELETE FROM activity WHERE target_id = $1")
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
    id
}

/// What a browser has once it lets a service send to it.
pub struct Device {
    pub url: String,
    secret: SecretKey,
    auth: [u8; 16],
}

impl Device {
    pub fn new(url: &str) -> Device {
        let mut secret = [7; 32];
        secret[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        Device {
            url: url.into(),
            secret: SecretKey::from_slice(&secret).unwrap(),
            auth: *Uuid::new_v4().as_bytes(),
        }
    }

    pub fn subscription(&self) -> Value {
        let public = self.secret.public_key().to_sec1_point(false);
        json!({
            "endpoint": self.url,
            "p256dh": URL_SAFE_NO_PAD.encode(public.as_bytes()),
            "auth": URL_SAFE_NO_PAD.encode(self.auth),
        })
    }

    pub async fn add(&self, client: &Client, needs_you: bool, ended: bool) -> Uuid {
        let body = json!({
            "subscription": self.subscription(), "needs_you": needs_you, "ended": ended,
        });
        let reply = client
            .send(Method::POST, "/api/me/devices", Some(body))
            .await;
        assert!(reply.status.is_success(), "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    }

    /// What it shows, or nothing if it is not for it.
    pub fn read(&self, body: &[u8]) -> Option<Value> {
        let (salt, rest) = body.split_at(16);
        let (sender, encrypted) = rest[5..].split_at(65);
        let sender_key = PublicKey::from_sec1_bytes(sender).unwrap();
        let shared = self.secret.diffie_hellman(&sender_key);
        let own = self.secret.public_key().to_sec1_point(false);
        let info = [b"WebPush: info\0", own.as_bytes(), sender].concat();
        let (mut from, mut key, mut nonce) = ([0; 32], [0; 16], [0; 12]);
        let first = Hkdf::<Sha256>::new(Some(&self.auth), shared.raw_secret_bytes());
        first.expand(&info, &mut from).unwrap();
        let second = Hkdf::<Sha256>::new(Some(salt), &from);
        let of_key = b"Content-Encoding: aes128gcm\0";
        second.expand(of_key, &mut key).unwrap();
        let of_nonce = b"Content-Encoding: nonce\0";
        second.expand(of_nonce, &mut nonce).unwrap();
        let cipher = Aes128Gcm::new((&key).into());
        let plain = cipher.decrypt((&nonce).into(), encrypted).ok()?;
        let end = plain.iter().rposition(|byte| *byte == 2).unwrap();
        Some(serde_json::from_slice(&plain[..end]).unwrap())
    }
}

/// What the push service was sent.
pub struct Sent {
    pub url: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

#[derive(Default)]
struct Inside {
    sent: Vec<Sent>,
    /// The next answers for an address. Without any it is taken.
    answers: HashMap<String, VecDeque<Response<Body>>>,
}

pub const GOOGLE: &str = "https://fcm.googleapis.com/fcm/send";
pub const MOZILLA: &str = "https://updates.push.services.mozilla.com/wpush/v2";
pub const APPLE: &str = "https://web.push.apple.com";
pub const MICROSOFT: &str = "https://wns2-par02p.notify.windows.com/w";
/// One that an admin added.
pub const ADDED: &str = "https://push.example.org";

/// All push services in one.
#[derive(Clone)]
pub struct PushService {
    inside: Arc<Mutex<Inside>>,
    /// Hosts that do not answer while they are in it.
    held: watch::Sender<Vec<&'static str>>,
    port: u16,
    ca: String,
}

impl PushService {
    pub async fn start() -> PushService {
        let names = [GOOGLE, MOZILLA, APPLE, MICROSOFT, ADDED].map(|url| {
            let host = url["https://".len()..].split('/').next();
            host.unwrap()
        });
        let https = Https::listen_as(&names).await;
        let service = PushService {
            inside: Arc::default(),
            held: watch::Sender::new(Vec::new()),
            port: https.url.port().unwrap(),
            ca: https.ca.clone(),
        };
        let this = service.clone();
        https.serve(
            || false,
            move |request: Request<_>| {
                let this = this.clone();
                async move {
                    let host = request.headers()[header::HOST].to_str().unwrap().to_owned();
                    let url = format!("https://{host}{}", request.uri());
                    let (parts, body) = request.into_parts();
                    let body = to_bytes(Body::new(body), 1 << 20).await.unwrap().to_vec();
                    let answer = {
                        let mut inside = this.lock();
                        let sent = Sent {
                            url: url.clone(),
                            headers: parts.headers,
                            body,
                        };
                        inside.sent.push(sent);
                        let next = inside.answers.get_mut(&url);
                        next.and_then(VecDeque::pop_front)
                    };
                    let mut held = this.held.subscribe();
                    let is_free = |held: &Vec<&str>| !held.iter().any(|h| url.starts_with(h));
                    let _ = held.wait_for(is_free).await;
                    Ok(answer.unwrap_or_else(|| status(StatusCode::CREATED)))
                }
            },
        );
        service
    }

    fn lock(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap()
    }

    /// Sends to this service whatever host is meant.
    pub fn push(&self, may: fn(IpAddr) -> bool, timing: PushTiming) -> Arc<Push> {
        let address = ([127, 0, 0, 1], self.port).into();
        let find = move |_| -> futures_util::future::BoxFuture<'static, _> {
            Box::pin(async move { Ok(vec![address]) })
        };
        let added = vec!["push.example.org".to_owned()];
        let finder = Finder::new(may, find);
        Arc::new(Push::with(added, finder, Some(&self.ca), timing).unwrap())
    }

    pub fn answers(&self, device: &Device, answers: Vec<Response<Body>>) {
        let answers = answers.into();
        self.lock().answers.insert(device.url.clone(), answers);
    }

    /// From now on only the other hosts answer.
    pub fn hold(&self, hosts: &[&'static str]) {
        self.held.send_replace(hosts.to_vec());
    }

    /// How often something was sent to this device.
    pub fn count(&self, device: &Device) -> usize {
        let inside = self.lock();
        let its = inside.sent.iter().filter(|sent| sent.url == device.url);
        its.count()
    }

    pub fn all(&self) -> usize {
        self.lock().sent.len()
    }

    /// The one with this number that was sent to this device, once it is there.
    pub async fn sent(&self, device: &Device, number: usize) -> (Value, HeaderMap) {
        for _ in 0..1500 {
            {
                let inside = self.lock();
                let mut its = inside.sent.iter().filter(|sent| sent.url == device.url);
                if let Some(sent) = its.nth(number) {
                    let said = device.read(&sent.body).expect("it is not for this device");
                    return (said, sent.headers.clone());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("number {number} never came to {}", device.url);
    }
}

pub fn status(status: StatusCode) -> Response<Body> {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}
