//! An OpenID Connect provider that runs inside the test, and can misbehave.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::Utc;
use openidconnect::core::{CoreHmacKey, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{JsonWebKeyId, PrivateSigningKey};
use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpSocket};
use url::Url;
use uuid::Uuid;

use super::{CLIENT_ID, CLIENT_SECRET, ORIGIN};

pub const TENANT: &str = "11111111-2222-3333-4444-555555555555";
/// The object IDs of two groups at Entra.
pub const STAFF_ID: &str = "0760b6cf-170e-4a14-91b3-4b78e0739963";
pub const ADMINS_ID: &str = "3b2b0c93-acd8-4208-8eba-7a48db1cd4c0";

#[derive(Clone, Copy, PartialEq)]
pub enum Key {
    Main,
    Other,
}

impl Key {
    /// Made anew for each run, so that no private key is kept in the
    /// repository.
    fn load(self, id: &str) -> CoreRsaPrivateSigningKey {
        static KEYS: LazyLock<[String; 2]> = LazyLock::new(|| {
            [(); 2].map(|()| {
                let key = RsaPrivateKey::new(&mut rand::thread_rng(), 2048).unwrap();
                key.to_pkcs1_pem(LineEnding::LF).unwrap().to_string()
            })
        });
        let pem = &KEYS[self as usize];
        CoreRsaPrivateSigningKey::from_pem(pem, Some(JsonWebKeyId::new(id.into()))).unwrap()
    }
}

/// What an endpoint does instead of its work.
#[derive(Clone, Copy, PartialEq)]
pub enum Fault {
    Error,
    TooLong,
    /// Never answers.
    Hang,
    /// Sends the client on to a place that works.
    Redirect,
}

/// How the provider behaves. Tests change it between sign-ins.
#[derive(Clone)]
pub struct Behaviour {
    /// ID token claims, besides and instead of the necessary ones. `null`
    /// removes one.
    pub claims: Value,
    /// Userinfo claims besides `sub`.
    pub userinfo: Value,
    /// The `alg` of ID tokens: `RS256`, `HS256` with the client secret, or
    /// `none`.
    pub alg: &'static str,
    pub signs_with: (Key, &'static str),
    pub publishes: (Key, &'static str),
    pub auth_methods: Value,
    /// Changes to the discovery document.
    pub metadata: Value,
    /// By the last part of the endpoint's path.
    pub fault: Option<(&'static str, Fault)>,
}

struct Grant {
    nonce: String,
    challenge: String,
}

struct Shared {
    issuer: String,
    behaviour: Mutex<Behaviour>,
    /// Codes not used yet.
    grants: Mutex<HashMap<String, Grant>>,
    access_tokens: Mutex<Vec<String>>,
    /// How often the discovery document was asked for.
    discoveries: AtomicUsize,
    /// Everything secret that was seen or made.
    secrets: Mutex<Vec<String>>,
}

pub struct Provider {
    shared: Arc<Shared>,
    /// Bound but not listening, so that connections are refused.
    closed: Mutex<Option<TcpSocket>>,
}

impl Provider {
    /// Not reachable until [`Provider::open`].
    fn closed(path: &str, claims: Value) -> Provider {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let issuer = format!("http://{}{path}", socket.local_addr().unwrap());
        let behaviour = Behaviour {
            claims,
            userinfo: json!({}),
            alg: "RS256",
            signs_with: (Key::Main, "key-1"),
            publishes: (Key::Main, "key-1"),
            auth_methods: json!(["client_secret_post", "client_secret_basic"]),
            metadata: json!({}),
            fault: None,
        };
        Provider {
            shared: Arc::new(Shared {
                issuer,
                behaviour: Mutex::new(behaviour),
                grants: Mutex::default(),
                access_tokens: Mutex::default(),
                discoveries: AtomicUsize::new(0),
                secrets: Mutex::new(vec![
                    CLIENT_SECRET.into(),
                    form_encoded(CLIENT_SECRET),
                    basic_credential(),
                ]),
            }),
            closed: Mutex::new(Some(socket)),
        }
    }

    pub fn open(&self) {
        let socket = self.closed.lock().unwrap().take().expect("already open");
        let listener: TcpListener = socket.listen(64).unwrap();
        let app = Router::new()
            .fallback(answer)
            .with_state(self.shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
    }

    /// As Authentik: the issuer is per application and ends in a slash, and
    /// groups are names.
    pub fn authentik_closed() -> Provider {
        let claims = json!({
            "sub": "5d41402abc4b2a76b9719d911017c592",
            "email": "ann@example.com",
            "email_verified": false,
            "name": "Ann Example",
            "given_name": "Ann Example",
            "preferred_username": "ann",
            "nickname": "ann",
            "groups": ["staff", "family"],
        });
        Provider::closed("/application/o/triple-c/", claims)
    }

    pub async fn authentik() -> Provider {
        let provider = Provider::authentik_closed();
        provider.open();
        provider
    }

    /// As Entra ID: the issuer is per tenant without a slash at its end,
    /// groups are object IDs, and there is no email.
    pub async fn entra() -> Provider {
        let claims = json!({
            "sub": "3OBtLXUC2ZrN_ADLNjW9X4o0lcd61py7lgHw3Skh77s",
            "oid": "aaaaaaaa-0000-1111-2222-bbbbbbbbbbbb",
            "tid": TENANT,
            "ver": "2.0",
            "name": "Ann Example",
            "preferred_username": "ann@example.com",
            "groups": [STAFF_ID],
        });
        let provider = Provider::closed(&format!("/{TENANT}/v2.0"), claims);
        provider.behaviour().auth_methods = json!([
            "client_secret_post",
            "private_key_jwt",
            "client_secret_basic"
        ]);
        provider.open();
        provider
    }

    pub fn issuer(&self) -> &str {
        &self.shared.issuer
    }

    pub fn behaviour(&self) -> MutexGuard<'_, Behaviour> {
        self.shared.behaviour.lock().unwrap()
    }

    /// Sets one ID token claim; `null` removes it.
    pub fn claim(&self, name: &str, value: Value) {
        self.behaviour().claims[name] = value;
    }

    /// How often the service has asked for the discovery document.
    pub fn discoveries(&self) -> usize {
        self.shared.discoveries.load(Ordering::SeqCst)
    }

    /// Everything that must not leak.
    pub fn secrets(&self) -> Vec<String> {
        self.shared.secrets.lock().unwrap().clone()
    }

    /// The person signs in on the page at `location`. Returns the path and
    /// query the provider sends the browser back to.
    pub fn sign_in(&self, location: &str) -> String {
        self.shared.sign_in(location)
    }
}

impl Shared {
    fn sign_in(&self, location: &str) -> String {
        let url = Url::parse(location).expect("not a URL");
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert!(location.starts_with(&format!("{}/authorize?", self.base())));
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["client_id"], CLIENT_ID);
        assert_eq!(query["redirect_uri"], format!("{ORIGIN}/auth/callback"));
        assert_eq!(query["scope"], "openid profile email");
        assert_eq!(query["code_challenge_method"], "S256");
        let code = self.secret("code");
        self.grants.lock().unwrap().insert(
            code.clone(),
            Grant {
                nonce: query["nonce"].clone(),
                challenge: query["code_challenge"].clone(),
            },
        );
        let mut secrets = self.secrets.lock().unwrap();
        secrets.push(query["nonce"].clone());
        secrets.push(query["state"].clone());
        format!("/auth/callback?code={code}&state={}", query["state"])
    }

    fn base(&self) -> &str {
        self.issuer.trim_end_matches('/')
    }

    fn secret(&self, kind: &str) -> String {
        let secret = format!("s3cret-{kind}-{}", Uuid::new_v4().simple());
        self.secrets.lock().unwrap().push(secret.clone());
        secret
    }

    fn id_token(&self, nonce: &str) -> String {
        let behaviour = self.behaviour.lock().unwrap().clone();
        let now = Utc::now().timestamp();
        let mut claims = json!({
            "iss": self.issuer,
            "aud": CLIENT_ID,
            "iat": now,
            "exp": now + 3600,
            "nonce": nonce,
        });
        merge(&mut claims, behaviour.claims);
        let (key, id) = behaviour.signs_with;
        let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let head = json!({ "alg": behaviour.alg, "typ": "JWT", "kid": id });
        let message = format!("{}.{}", part(head), part(claims));
        let signature = match behaviour.alg {
            "RS256" => key
                .load(id)
                .sign(
                    &CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
                    message.as_bytes(),
                )
                .unwrap(),
            "HS256" => CoreHmacKey::new(CLIENT_SECRET)
                .sign(&CoreJwsSigningAlgorithm::HmacSha256, message.as_bytes())
                .unwrap(),
            "none" => Vec::new(),
            alg => panic!("cannot sign with {alg}"),
        };
        let token = format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature));
        self.secrets.lock().unwrap().push(token.clone());
        token
    }

    /// The token endpoint. An error quotes the request, as some providers do.
    fn token(&self, authorization: Option<&str>, body: &str) -> Response {
        let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        let error = |error: &str| {
            let answer = json!({ "error": error, "error_description": format!("got {body}") });
            (StatusCode::BAD_REQUEST, Json(answer)).into_response()
        };
        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
        self.secrets.lock().unwrap().push(verifier.clone());
        let methods = self.behaviour.lock().unwrap().auth_methods.clone();
        let knows_client = if methods
            .as_array()
            .unwrap()
            .contains(&json!("client_secret_post"))
        {
            form.get("client_id").map(String::as_str) == Some(CLIENT_ID)
                && form.get("client_secret").map(String::as_str) == Some(CLIENT_SECRET)
        } else {
            authorization == Some(&format!("Basic {}", basic_credential()))
        };
        if !knows_client {
            return error("invalid_client");
        }
        let grant = self.grants.lock().unwrap().remove(&form["code"]);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        match grant {
            Some(grant)
                if grant.challenge == challenge
                    && form["grant_type"] == "authorization_code"
                    && form["redirect_uri"] == format!("{ORIGIN}/auth/callback") =>
            {
                let access_token = self.secret("access-token");
                self.access_tokens
                    .lock()
                    .unwrap()
                    .push(access_token.clone());
                Json(json!({
                    "access_token": access_token,
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "id_token": self.id_token(&grant.nonce),
                }))
                .into_response()
            }
            _ => error("invalid_grant"),
        }
    }

    fn userinfo(&self, authorization: Option<&str>) -> Response {
        let is_known = authorization
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| {
                self.access_tokens
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|t| t == token)
            });
        if !is_known {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let behaviour = self.behaviour.lock().unwrap();
        let mut claims = json!({ "sub": behaviour.claims["sub"] });
        merge(&mut claims, behaviour.userinfo.clone());
        Json(claims).into_response()
    }
}

fn form_encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// The client ID and secret as they follow `Basic`.
fn basic_credential() -> String {
    let (id, secret) = (form_encoded(CLIENT_ID), form_encoded(CLIENT_SECRET));
    STANDARD.encode(format!("{id}:{secret}"))
}

fn merge(claims: &mut Value, changes: Value) {
    for (name, value) in changes.as_object().unwrap() {
        match value {
            Value::Null => claims.as_object_mut().unwrap().remove(name),
            value => claims
                .as_object_mut()
                .unwrap()
                .insert(name.clone(), value.clone()),
        };
    }
}

async fn answer(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let base = shared.issuer.trim_end_matches('/');
    let base_path = Url::parse(base).unwrap().path().to_owned();
    let path = request.uri().path().to_owned();
    let (endpoint, is_moved) = match path.strip_prefix("/moved") {
        Some(rest) => (rest.strip_prefix(&base_path), true),
        None => (path.strip_prefix(&base_path), false),
    };
    let Some(endpoint) = endpoint else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if endpoint.ends_with("openid-configuration") {
        shared.discoveries.fetch_add(1, Ordering::SeqCst);
    }
    let behaviour = shared.behaviour.lock().unwrap().clone();
    if let Some((_, fault)) = behaviour
        .fault
        .filter(|(name, _)| endpoint.ends_with(name) && !is_moved)
    {
        return match fault {
            Fault::Error => StatusCode::BAD_GATEWAY.into_response(),
            Fault::TooLong => Json(json!({ "padding": "x".repeat(2 << 20) })).into_response(),
            Fault::Hang => std::future::pending().await,
            Fault::Redirect => Redirect::temporary(&format!("/moved{path}")).into_response(),
        };
    }
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .map(|value| value.to_str().unwrap().to_owned());
    match endpoint {
        "/.well-known/openid-configuration" => {
            let mut metadata = json!({
            "issuer": shared.issuer,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "userinfo_endpoint": format!("{base}/userinfo"),
            "jwks_uri": format!("{base}/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            // What a provider claims to use must not decide what is accepted.
            "id_token_signing_alg_values_supported": ["RS256", "HS256", "none"],
            "token_endpoint_auth_methods_supported": behaviour.auth_methods,
            });
            merge(&mut metadata, behaviour.metadata);
            Json(metadata).into_response()
        }
        // For a real browser, whose person says yes to everything.
        "/authorize" => {
            let query = request.uri().query().unwrap_or_default();
            let back = shared.sign_in(&format!("{base}/authorize?{query}"));
            Redirect::to(&format!("{ORIGIN}{back}")).into_response()
        }
        "/keys" => {
            let (key, id) = behaviour.publishes;
            Json(json!({ "keys": [key.load(id).as_verification_key()] })).into_response()
        }
        "/token" => {
            let body = to_bytes(request.into_body(), 1 << 16).await.unwrap();
            shared.token(
                authorization.as_deref(),
                std::str::from_utf8(&body).unwrap(),
            )
        }
        "/userinfo" => shared.userinfo(authorization.as_deref()),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
