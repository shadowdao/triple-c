//! Signs a request to AWS: Signature Version 4, in its header.
//!
//! It knows no service of AWS, so others than STS can use it too. It does not sign parts of a
//! stream.

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

/// A request without a query.
pub(super) struct ToSign<'a> {
    pub method: &'a str,
    /// As AWS calls it, such as `sts`.
    pub service: &'a str,
    pub region: &'a str,
    pub host: &'a str,
    /// Encoded, as it is sent.
    pub path: &'a str,
    /// Which are signed beside the host, the time and the session token. In small letters.
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

#[derive(Clone, Copy)]
pub(super) struct Signer<'a> {
    pub id: &'a str,
    pub secret: &'a str,
    /// Of temporary credentials.
    pub token: Option<&'a str>,
}

/// What has to be in `x-amz-date`.
pub(super) fn time(at: DateTime<Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

/// What has to be in `authorization`. The request must have the headers that were given,
/// `x-amz-date` with [`time`], and `x-amz-security-token` if there is a session token.
pub(super) fn authorization(request: &ToSign<'_>, by: &Signer<'_>, at: DateTime<Utc>) -> String {
    let (names, canonical) = canonical(request, by, at);
    let scope = scope(request, at);
    let text = text_to_sign(&canonical, &scope, at);
    let day = at.format("%Y%m%d").to_string();
    let key = [&day, request.region, request.service, "aws4_request"]
        .iter()
        .fold(format!("AWS4{}", by.secret).into_bytes(), |key, part| {
            mac(&key, part)
        });
    let signature = hex(&mac(&key, &text));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
        by.id
    )
}

/// The names of the headers that are signed, and the request in the one form in which AWS
/// writes it down too.
fn canonical(request: &ToSign<'_>, by: &Signer<'_>, at: DateTime<Utc>) -> (String, String) {
    let time = time(at);
    let mut headers = request.headers.to_vec();
    headers.extend([("host", request.host), ("x-amz-date", &time)]);
    headers.extend(by.token.map(|token| ("x-amz-security-token", token)));
    headers.sort_unstable();
    let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", value.trim()))
        .collect();
    let body = hex(&Sha256::digest(request.body));
    let ToSign { method, path, .. } = request;
    let canonical = format!("{method}\n{path}\n\n{headers}\n{names}\n{body}");
    (names, canonical)
}

/// For what the key is made: a day, a region and a service.
fn scope(request: &ToSign<'_>, at: DateTime<Utc>) -> String {
    let day = at.format("%Y%m%d");
    format!("{day}/{}/{}/aws4_request", request.region, request.service)
}

fn text_to_sign(canonical: &str, scope: &str, at: DateTime<Utc>) -> String {
    let hash = hex(&Sha256::digest(canonical));
    format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{hash}", time(at))
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("a key can have any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"; // pragma: allowlist secret
    const TOKEN: &str = "AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZTwdQWLWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGdQrmGdeehM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU9HFvlRd8Tx6q6fE8YQcHNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz+scqKmlzm8FDrypNC9Yjc8fPOLn9FX9KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA=="; // pragma: allowlist secret

    /// `post-x-www-form-urlencoded` and `post-sts-header-before` from the test suite in
    /// github.com/awslabs/aws-c-auth, tests/aws-signing-test-suite/v4.
    #[test]
    fn the_signature_is_that_of_aws_own_examples() {
        let at = "2015-08-30T12:36:00Z".parse().unwrap();
        let form = [
            ("content-type", "application/x-www-form-urlencoded"),
            ("content-length", "13"),
            (
                "x-amz-content-sha256",
                "9095672bbd1f56dfc5b65f3e153adc8731a4a654192329106275f4c7b24d0b6e",
            ),
        ];
        let of_form = "POST\n/\n\ncontent-length:13\n\
            content-type:application/x-www-form-urlencoded\nhost:example.amazonaws.com\n\
            x-amz-content-sha256:9095672bbd1f56dfc5b65f3e153adc8731a4a654192329106275f4c7b24d0b6e\n\
            x-amz-date:20150830T123600Z\n\n\
            content-length;content-type;host;x-amz-content-sha256;x-amz-date\n\
            9095672bbd1f56dfc5b65f3e153adc8731a4a654192329106275f4c7b24d0b6e";
        let of_token = format!(
            "POST\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\
             x-amz-security-token:{TOKEN}\n\nhost;x-amz-date;x-amz-security-token\n\
             e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        for (headers, body, token, written, hash, signature) in [
            (
                &form[..],
                "Param1=value1",
                None,
                of_form,
                "b1edd1d03544c25390e32085d55b57acc9a3961bb59415ff86c45c3d89d16cfb",
                "d3875051da38690788ef43de4db0d8f280229d82040bfac253562e56c3f20e0b",
            ),
            (
                &[],
                "",
                Some(TOKEN),
                &of_token,
                "c237e1b440d4c63c32ca95b5b99481081cb7b13c7e40434868e71567c1a882f6",
                "85d96828115b5dc0cfc3bd16ad9e210dd772bbebba041836c64533a82be05ead",
            ),
        ] {
            let request = ToSign {
                method: "POST",
                service: "service",
                region: "us-east-1",
                host: "example.amazonaws.com",
                path: "/",
                headers,
                body: body.as_bytes(),
            };
            let by = Signer {
                id: "AKIDEXAMPLE",
                secret: SECRET,
                token,
            };
            let (names, canonical) = canonical(&request, &by, at);
            assert_eq!(canonical, written);
            let scope = "20150830/us-east-1/service/aws4_request";
            assert_eq!(
                text_to_sign(&canonical, &super::scope(&request, at), at),
                format!("AWS4-HMAC-SHA256\n20150830T123600Z\n{scope}\n{hash}")
            );
            assert_eq!(
                authorization(&request, &by, at),
                format!(
                    "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/{scope}, SignedHeaders={names}, \
                     Signature={signature}"
                )
            );
        }
    }
}
