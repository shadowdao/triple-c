//! Signature Version 4 with code of its own, for whoever plays AWS in these tests: with that of
//! the service both would make the same mistake.

use axum::http::HeaderMap;
use sha2::{Digest, Sha256};

fn hash(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// HMAC as RFC 2104 writes it down.
fn mac(key: &[u8], text: &[u8]) -> Vec<u8> {
    let mut block = [0; 64];
    match key.len() > 64 {
        true => block[..32].copy_from_slice(&Sha256::digest(key)),
        false => block[..key.len()].copy_from_slice(key),
    }
    let inner = Sha256::digest([&block.map(|byte| byte ^ 0x36)[..], text].concat());
    Sha256::digest([&block.map(|byte| byte ^ 0x5c)[..], &inner].concat()).to_vec()
}

/// The header that a request must have that was signed right. The headers that AWS needs are
/// signed, whatever the request says was.
pub fn authorization_of(
    (service, begins, has_type): (&str, &str, bool),
    headers: &HeaderMap,
    body: &str,
    id: &str,
    secret: &str,
    region: &str,
) -> String {
    let of = |name: &str| headers[name].to_str().unwrap();
    let mut names = vec!["content-type", "host", "x-amz-date"];
    if !has_type {
        names.remove(0);
    }
    if headers.contains_key("x-amz-security-token") {
        names.push("x-amz-security-token");
    }
    let lines: String = names
        .iter()
        .map(|name| format!("{name}:{}\n", of(name)))
        .collect();
    let names = names.join(";");
    let request = format!("{begins}\n\n{lines}\n{names}\n{}", hash(body.as_bytes()));
    let time = of("x-amz-date");
    let day = &time[..8];
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let text = format!(
        "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
        hash(request.as_bytes())
    );
    let key = mac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    let key = mac(&key, region.as_bytes());
    let key = mac(&mac(&key, service.as_bytes()), b"aws4_request");
    let signature = mac(&key, text.as_bytes());
    let signature: String = signature.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "AWS4-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={names}, Signature={signature}"
    )
}
