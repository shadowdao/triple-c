//! The way to the containers that hear and speak for this service: `stt-container/` and
//! `tts-container/`. They can stand beside it, or on another machine, where a shared secret
//! keeps others out.

use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::{header, redirect, Certificate, Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use url::Url;
use zeroize::Zeroizing;

/// The most that is read of an answer that is no sound.
const MOST_ANSWER: usize = 64 * 1024;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Container {
    client: reqwest::Client,
    url: Url,
    /// What it is asked with, if it has a secret.
    token: Option<header::HeaderValue>,
}

/// What a container thinks of the secret that it was asked with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Secret {
    /// There is none on either side.
    None,
    Good,
    /// It asks for another one, or for one at all.
    Wrong,
    /// It asks for none, though this service has one: everybody who reaches it can use it.
    NotAsked,
}

/// What a container says of itself, which has nothing secret.
#[derive(Debug, Deserialize)]
pub(crate) struct Health {
    status: String,
    model: Option<String>,
    /// What of its requests is as this service knows them.
    pub api: Option<u32>,
    token: Option<String>,
    pub at_once: Option<u32>,
    pub threads: Option<u32>,
}

/// Why there was no whole answer.
pub(crate) enum NotWhole {
    BrokeOff,
    TooLong,
}

impl Container {
    /// Whoever speaks to it waits at most 5 seconds for a connection. With `ca` only a
    /// container with a certificate of that authority is spoken to.
    pub(crate) fn new(
        url: &Url,
        token: Option<&Zeroizing<String>>,
        ca: Option<&str>,
    ) -> Result<Container> {
        let mut client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            // What is said goes there and nowhere else.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // Each has a connection of its own, which ends with it.
            .pool_max_idle_per_host(0);
        if let Some(ca) = ca {
            let known = Certificate::from_pem_bundle(ca.as_bytes())?;
            client = client.tls_certs_only(known);
        }
        let client = client
            .build()
            .context("cannot set up the way to a container")?;
        let token = token.map(|token| {
            let bearer = Zeroizing::new(format!("Bearer {}", token.as_str()));
            header::HeaderValue::from_str(&bearer).map(|mut value| {
                value.set_sensitive(true);
                value
            })
        });
        // Its error does not quote it.
        let token = token.transpose().context("a secret is no header")?;
        Ok(Container {
            client,
            url: url.clone(),
            token,
        })
    }

    /// Where it is, for admins: an address without anything secret in it.
    pub(crate) fn address(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    pub(crate) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let mut url = self.url.clone();
        url.set_path(path);
        let request = self.client.request(method, url);
        match &self.token {
            Some(token) => request.header(header::AUTHORIZATION, token.clone()),
            None => request,
        }
    }

    pub(crate) async fn health(&self) -> Option<Health> {
        let answer = async {
            let answer = self.request(Method::GET, "/health").send().await.ok()?;
            whole(answer.error_for_status().ok()?).await.ok()
        };
        let answer = timeout(HEALTH_TIMEOUT, answer).await.ok()??;
        let health: Health = serde_json::from_slice(&answer).ok()?;
        (health.status == "ok").then_some(health)
    }

    pub(crate) fn secret(&self, health: &Health) -> Secret {
        match (health.token.as_deref(), &self.token) {
            (Some("good"), _) => Secret::Good,
            (Some("wrong"), _) => Secret::Wrong,
            (_, Some(_)) => Secret::NotAsked,
            (_, None) => Secret::None,
        }
    }
}

impl Health {
    /// Its model, if that looks like a name.
    pub(crate) fn model(&self) -> Option<&str> {
        let is_name = |name: &&str| name.len() <= 100 && !name.contains(char::is_control);
        self.model.as_deref().filter(is_name)
    }

    pub(crate) fn names_a_model(&self) -> bool {
        self.model.is_some()
    }
}

/// An answer, if it is not too long.
pub(crate) async fn whole(mut answer: reqwest::Response) -> Result<Zeroizing<Vec<u8>>, NotWhole> {
    let mut whole = Zeroizing::new(Vec::with_capacity(MOST_ANSWER));
    while let Some(piece) = answer.chunk().await.map_err(|_| NotWhole::BrokeOff)? {
        if whole.len() + piece.len() > MOST_ANSWER {
            return Err(NotWhole::TooLong);
        }
        whole.extend_from_slice(&piece);
    }
    Ok(whole)
}
