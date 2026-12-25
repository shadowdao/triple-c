//! Sends a notification to a push service (RFC 8030). The address came from a
//! browser: `super::hosts` says where it may lead.

use std::time::Duration;

use anyhow::{Context, Result};
use axum::http::{header, HeaderName, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{redirect, Certificate};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::devices::Target;
use super::hosts::Finder;
use super::words::Message;

/// How long a push service keeps it for a browser that it cannot reach. Later
/// nobody wants to hear of it.
const GOOD_FOR: Duration = Duration::from_secs(10 * 60);
/// The longest that a push service can have it wait. What is new meanwhile waits
/// too.
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);

const TTL: HeaderName = HeaderName::from_static("ttl");
const URGENCY: HeaderName = HeaderName::from_static("urgency");
const TOPIC: HeaderName = HeaderName::from_static("topic");

/// What a push service did with a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Taken,
    /// There is no such browser any more.
    Gone,
    /// It may work later, and not before this time is over if it said one.
    Later(Option<StatusCode>, Duration),
    Refused(StatusCode),
}

pub(super) struct Client(reqwest::Client);

impl Client {
    /// `limit` is how long the whole of one may take. `ca` is only for tests.
    pub(super) fn new(finder: Finder, ca: Option<&str>, limit: Duration) -> Result<Client> {
        let mut http = reqwest::Client::builder()
            .timeout(limit)
            .https_only(true)
            // It would look up the address itself, and could be any.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // There is little to send, and whatever is kept takes memory.
            .pool_max_idle_per_host(0)
            .dns_resolver(finder);
        if let Some(ca) = ca {
            http = http.tls_certs_only([Certificate::from_pem(ca.as_bytes())?]);
        }
        Ok(Client(http.build().context("cannot set up notifications")?))
    }

    pub(super) async fn send(
        &self,
        target: &Target,
        device: Uuid,
        message: &Message,
        proof: String,
    ) -> Result<Answer> {
        let body = target.receiver.encrypt(&message.text)?;
        let urgency = if message.is_urgent { "high" } else { "normal" };
        let request = self
            .0
            .post(target.url.clone())
            .header(header::AUTHORIZATION, proof)
            .header(header::CONTENT_ENCODING, "aes128gcm")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(TTL, GOOD_FOR.as_secs())
            .header(URGENCY, urgency)
            .header(TOPIC, topic(device, &message.tag))
            .body(body);
        // Its error would have the address in it. The answer is dropped unread.
        let Ok(answer) = request.send().await else {
            return Ok(Answer::Later(None, Duration::ZERO));
        };
        let status = answer.status();
        Ok(match status {
            _ if status.is_success() => Answer::Taken,
            StatusCode::NOT_FOUND | StatusCode::GONE => Answer::Gone,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Answer::Later(
                Some(status),
                wait(answer.headers().get(header::RETRY_AFTER)),
            ),
            _ if status.is_server_error() => Answer::Later(
                Some(status),
                wait(answer.headers().get(header::RETRY_AFTER)),
            ),
            _ => Answer::Refused(status),
        })
    }
}

/// How long to wait, if it was said in seconds.
fn wait(header: Option<&header::HeaderValue>) -> Duration {
    let seconds = header.and_then(|value| value.to_str().ok()?.parse::<u32>().ok());
    Duration::from_secs(seconds.unwrap_or(0).into()).min(LONGEST_PAUSE)
}

/// What makes the push service replace one that has not arrived yet. It can be
/// read there, so it says nothing.
fn topic(device: Uuid, tag: &str) -> String {
    let hash = Sha256::digest(format!("{device}:{tag}"));
    URL_SAFE_NO_PAD.encode(&hash[..24])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_service_can_have_it_wait_for_an_hour_at_most() {
        for (said, expected) in [
            ("0", 0),
            ("120", 120),
            ("3600", 3600),
            ("3601", 3600),
            ("4294967295", 3600),
            ("99999999999", 0),
            ("Fri, 25 Dec 2026 00:00:00 GMT", 0),
        ] {
            let header = header::HeaderValue::from_static(said);
            assert_eq!(wait(Some(&header)).as_secs(), expected, "{said}");
        }
        assert_eq!(wait(None), Duration::ZERO);
    }
}
