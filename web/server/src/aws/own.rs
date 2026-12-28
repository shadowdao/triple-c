//! Who this service is at AWS: the role of its ECS task, or of the EC2 instance that it runs on.
//!
//! It is asked for only by what has no key, and never leaves this service. For a backend others
//! are asked for with it, which can do less; machines on EC2 are made with it directly.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::http::Method;
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::redirect;
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::sts::{read_all, Elsewhere, Session};
use super::{is_made_of, Refusal};

/// On ECS, for every task.
const ECS: &str = "169.254.170.2";
/// On EC2, for every instance.
const EC2: &str = "169.254.169.254";
const EC2_ROLES: &str = "/latest/meta-data/iam/security-credentials/";
/// How long each question may take. The answer is on the same machine.
const LIMIT: Duration = Duration::from_secs(2);
const MOST_READ: usize = 16 * 1024;
/// How long it is not asked again after it did not answer: long enough that whoever waits is
/// told at once, and short enough for an admin who tries again.
const REMEMBERS: Duration = Duration::from_secs(10);
/// It is not used in its last minutes, if there is another.
const SPARE: TimeDelta = TimeDelta::minutes(5);

/// `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`, which ECS sets for a task with a role. Whoever
/// knows it on the machine can ask for the role.
#[derive(Clone)]
pub struct EcsPath(String);

impl EcsPath {
    /// It is a path and leads to no other host.
    pub fn parse(given: &str) -> Option<EcsPath> {
        let rest = given.strip_prefix('/')?;
        let is_good = given.len() <= 500 && !rest.starts_with('/') && is_made_of(rest, "/_.-");
        is_good.then(|| EcsPath(given.into()))
    }
}

impl fmt::Debug for EcsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EcsPath(<redacted>)")
    }
}

pub(super) struct Own {
    http: reqwest::Client,
    ecs: Option<EcsPath>,
    /// Instead of [`ECS`] and [`EC2`], in tests.
    elsewhere: Option<SocketAddr>,
    remembers: Duration,
    /// Stays locked while it is asked for, so that several at once ask once.
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    session: Option<Arc<Session>>,
    /// Until when it is not asked again, since nobody answered.
    not_before: Option<Instant>,
}

/// As both services write it.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Identity {
    access_key_id: String,
    secret_access_key: Zeroizing<String>,
    token: Zeroizing<String>,
    expiration: DateTime<Utc>,
}

impl Own {
    pub(super) fn new(ecs: Option<EcsPath>, elsewhere: Option<&Elsewhere>) -> Result<Own> {
        let limit = elsewhere.map_or(LIMIT, |to| to.metadata_limit);
        let http = reqwest::Client::builder()
            .timeout(limit)
            // Another machine would answer with its own.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            .pool_max_idle_per_host(0)
            .build();
        Ok(Own {
            http: http.context("cannot set up questions to the metadata of AWS")?,
            ecs,
            elsewhere: elsewhere.map(|to| to.metadata),
            remembers: elsewhere.map_or(REMEMBERS, |to| to.remembers),
            kept: Mutex::default(),
        })
    }

    pub(super) async fn get(&self) -> Result<Arc<Session>, Refusal> {
        let mut kept = self.kept.lock().await;
        let lasts = |session: &Arc<Session>, spare| session.ends - Utc::now() > spare;
        let session = kept.session.as_ref();
        if let Some(session) = session.filter(|session| lasts(session, SPARE)) {
            return Ok(session.clone());
        }
        if kept.not_before.is_none_or(|at| Instant::now() >= at) {
            match self.ask().await {
                Ok(session) => {
                    kept.session = Some(Arc::new(session));
                    kept.not_before = None;
                }
                Err(why) => {
                    tracing::warn!("this service finds no role of its own at AWS: {why}");
                    kept.not_before = Some(Instant::now() + self.remembers);
                }
            }
        }
        let session = kept.session.as_ref();
        let good = session.filter(|session| lasts(session, TimeDelta::zero()));
        good.cloned().ok_or(Refusal::NoIdentity)
    }

    /// AWS does not take this one any more.
    pub(super) async fn forget(&self, id: &str) {
        let mut kept = self.kept.lock().await;
        kept.session.take_if(|session| session.id == id);
    }

    async fn ask(&self) -> Result<Session, &'static str> {
        let answer = match &self.ecs {
            Some(path) => {
                let answer = self.send(Method::GET, ECS, &path.0, None).await;
                answer.map_err(|()| "ECS does not say which")?
            }
            None => {
                let token = self.send(Method::PUT, EC2, "/latest/api/token", None).await;
                let token = token.map_err(|()| {
                    "it is not on ECS, and EC2 does not answer. In a container, the instance needs \
                     a hop limit of 2 for its metadata"
                })?;
                let token = Some(token.as_str());
                let role = self.send(Method::GET, EC2, EC2_ROLES, token).await;
                let role = role.map_err(|()| "the EC2 instance has none")?;
                let role = role.lines().next().unwrap_or_default().trim();
                if !is_made_of(role, "+=,.@_-") {
                    return Err("the EC2 instance has none");
                }
                let path = format!("{EC2_ROLES}{role}");
                let answer = self.send(Method::GET, EC2, &path, token).await;
                answer.map_err(|()| "EC2 gives no credentials for the instance's")?
            }
        };
        // Without what is wrong with it, which can quote it.
        let identity: Identity =
            serde_json::from_str(&answer).map_err(|_| "the answer cannot be read")?;
        Ok(Session {
            id: identity.access_key_id,
            secret: identity.secret_access_key,
            token: identity.token,
            ends: identity.expiration,
        })
    }

    async fn send(
        &self,
        method: Method,
        host: &str,
        path: &str,
        token: Option<&str>,
    ) -> Result<Zeroizing<String>, ()> {
        let host = self
            .elsewhere
            .map_or_else(|| host.to_owned(), |address| address.to_string());
        let is_first = method == Method::PUT;
        let mut request = self.http.request(method, format!("http://{host}{path}"));
        if is_first {
            // As long as the questions after it take.
            request = request.header("x-aws-ec2-metadata-token-ttl-seconds", "60");
        }
        if let Some(token) = token {
            request = request.header("x-aws-ec2-metadata-token", token);
        }
        let mut answer = request.send().await.map_err(|_| ())?;
        if !answer.status().is_success() {
            return Err(());
        }
        read_all(&mut answer, MOST_READ).await.map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another request may have been refused with the one before, when there is a new one.
    #[tokio::test]
    async fn only_the_one_that_was_refused_is_forgotten() {
        let own = Own::new(None, None).unwrap();
        let session = Session {
            id: "new".into(),
            secret: Zeroizing::default(),
            token: Zeroizing::default(),
            ends: Utc::now() + TimeDelta::hours(6),
        };
        own.kept.lock().await.session = Some(Arc::new(session));
        own.forget("old").await;
        assert_eq!(own.get().await.unwrap().id, "new");
        own.forget("new").await;
        assert!(own.kept.lock().await.session.is_none());
    }
}
