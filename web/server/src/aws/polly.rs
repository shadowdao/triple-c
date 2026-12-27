//! Requests to Amazon Polly, which turns text into sound: how they are signed, and what they
//! may be. What is asked and what the answers mean is known to `voice/speak/polly.rs`.

use axum::http::{header, HeaderMap, HeaderValue};
use chrono::Utc;
use serde_json::json;

use super::sign::{self, Signer, ToSign};
use super::{Region, Session};

const JSON: &str = "application/json";

/// What temporary credentials may do for voices, and nothing else. No list and no speech can
/// be tied to one voice: the first names none, and the second is for all of the account.
///
/// `rightsForPolly` in static/voice-admin.js writes the same rights for people to copy to AWS.
pub fn speech_policy() -> String {
    json!({
        "Version": "2012-10-17",
        "Statement": [{
            "Effect": "Allow",
            "Action": ["polly:SynthesizeSpeech", "polly:DescribeVoices"],
            "Resource": "*",
        }],
    })
    .to_string()
}

/// What Polly is asked. It has no `Debug`, which would show the text.
pub(crate) enum Asked<'a> {
    /// All voices, on one page or the first of several.
    Voices,
    /// `SynthesizeSpeech`, as JSON.
    Speech(&'a [u8]),
}

/// A signed request, or `None` if it cannot be sent. Its secrets are marked as such.
pub(crate) fn request(
    http: &reqwest::Client,
    region: &Region,
    by: &Session,
    asked: &Asked<'_>,
) -> Option<reqwest::RequestBuilder> {
    let (host, at) = (region.polly_host(), Utc::now());
    let (method, path, body) = match asked {
        Asked::Voices => ("GET", "/v1/voices", &[][..]),
        Asked::Speech(body) => ("POST", "/v1/speech", *body),
    };
    let headers = match asked {
        Asked::Voices => &[][..],
        Asked::Speech(_) => &[("content-type", JSON)][..],
    };
    let signed = ToSign {
        method,
        service: "polly",
        region: region.as_str(),
        host: &host,
        path,
        headers,
        body,
    };
    let signer = Signer {
        id: &by.id,
        secret: &by.secret,
        token: Some(&by.token),
    };
    let secret = |text: &str| {
        let mut value = HeaderValue::try_from(text).ok()?;
        value.set_sensitive(true);
        Some(value)
    };
    let url = format!("https://{host}{path}");
    let request = match asked {
        Asked::Voices => http.get(url),
        Asked::Speech(body) => http
            .post(url)
            .header(header::CONTENT_TYPE, JSON)
            .body(body.to_vec()),
    };
    let authorization = secret(&sign::authorization(&signed, &signer, at))?;
    Some(
        request
            .header("x-amz-date", sign::time(at))
            .header("x-amz-security-token", secret(&by.token)?)
            .header(header::AUTHORIZATION, authorization),
    )
}

/// What AWS calls the reason of a refusal, such as `ThrottlingException`. It says that in a
/// header, with an address or a name before or after it at times.
pub(crate) fn reason(headers: &HeaderMap) -> &str {
    let said = headers.get("x-amzn-errortype");
    let said = said.and_then(|said| said.to_str().ok()).unwrap_or_default();
    let said = said.split(':').next().unwrap_or_default();
    said.rsplit('#').next().unwrap_or_default().trim()
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    #[test]
    fn a_request_is_encrypted_and_its_secrets_are_marked() {
        let by = Session {
            id: "ASIAFAKE".into(),
            secret: Zeroizing::new("marker-secret".into()),
            token: Zeroizing::new("marker-token".into()),
            ends: Utc::now(),
        };
        let region = Region::parse("us-west-2").unwrap();
        let http = reqwest::Client::new();
        for asked in [Asked::Voices, Asked::Speech(b"{}")] {
            let request = request(&http, &region, &by, &asked).unwrap();
            let request = request.build().unwrap();
            assert!(request
                .url()
                .as_str()
                .starts_with("https://polly.us-west-2.amazonaws.com/v1/"));
            for name in ["authorization", "x-amz-security-token"] {
                assert!(request.headers()[name].is_sensitive(), "{name}");
            }
            assert!(!format!("{request:?}").contains("marker"));
        }
    }

    #[test]
    fn a_reason_is_found_in_each_of_its_forms() {
        for said in [
            "ThrottlingException",
            "ThrottlingException:http://internal.amazon.com/coral/com.amazon.coral.availability/",
            "com.amazon.coral.availability#ThrottlingException",
        ] {
            let headers = [("x-amzn-errortype".parse().unwrap(), said.parse().unwrap())];
            let headers = HeaderMap::from_iter(headers);
            assert_eq!(reason(&headers), "ThrottlingException");
        }
        assert_eq!(reason(&HeaderMap::new()), "");
    }
}
