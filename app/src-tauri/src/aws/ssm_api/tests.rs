use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// A server answering each request with the next canned response (status,
/// body), and reporting every raw request it saw.
async fn server(responses: Vec<(u16, &'static str)>) -> (String, mpsc::UnboundedReceiver<String>) {
    server_dated(responses.into_iter().map(|(s, b)| (s, b, None)).collect()).await
}

/// [`server`], with a `Date` header on the answers that name one.
async fn server_dated(
    responses: Vec<(u16, &'static str, Option<String>)>,
) -> (String, mpsc::UnboundedReceiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (status, body, date) in responses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_request(&mut sock).await;
            let _ = tx.send(req);
            let date = date.map(|d| format!("Date: {d}\r\n")).unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/x-amz-json-1.1\r\nx-amzn-RequestId: req-1\r\n{date}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        }
    });
    (format!("http://127.0.0.1:{port}"), rx)
}

/// Headers plus a `Content-Length` body.
async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
    let mut req = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = sock.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        req.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&req).to_string();
        if let Some(end) = text.find("\r\n\r\n") {
            let len = text[..end]
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            if req.len() >= end + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&req).into_owned()
}

fn creds() -> Credentials {
    Credentials::new("AKIDTEST", "secret", Some("session-token".into()), None, "test")
}

fn body_of(req: &str) -> Value {
    serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap()
}

#[tokio::test]
async fn a_request_is_a_signed_json_post_to_the_operation() {
    let (url, mut seen) = server(vec![(200, r#"{"Parameter":{"Name":"/a","Value":"v"}}"#)]).await;
    let c = SsmClient::for_test(url, creds());
    let p = c.get_parameter("/a").await.unwrap().unwrap();
    assert_eq!(p.value.as_deref(), Some("v"));

    let req = seen.recv().await.unwrap();
    let lower = req.to_ascii_lowercase();
    assert!(req.starts_with("POST / HTTP/1.1\r\n"), "{req}");
    assert!(lower.contains("x-amz-target: amazonssm.getparameter\r\n"), "{req}");
    assert!(lower.contains("content-type: application/x-amz-json-1.1\r\n"), "{req}");
    assert!(lower.contains("x-amz-security-token: session-token\r\n"), "{req}");
    assert!(lower.contains("x-amz-date: "), "{req}");
    let auth = req.lines().find(|l| l.to_ascii_lowercase().starts_with("authorization:")).expect("signed");
    assert!(auth.contains("AWS4-HMAC-SHA256 Credential=AKIDTEST/"), "{auth}");
    assert!(auth.contains("/us-west-2/ssm/aws4_request"), "{auth}");
    // The target header is signed, so it cannot be swapped in transit.
    assert!(auth.contains("x-amz-target"), "{auth}");
    assert_eq!(body_of(&req), json!({ "Name": "/a", "WithDecryption": false }));
}

#[tokio::test]
async fn start_session_sends_the_document_and_reads_the_token() {
    let (url, mut seen) =
        server(vec![(200, r#"{"SessionId":"s-1","StreamUrl":"wss://x","TokenValue":"tok"}"#)]).await;
    let c = SsmClient::for_test(url, creds());
    let s = c
        .start_session("ecs:c_t_r", "AWS-StartPortForwardingSession", &[("portNumber", vec!["7681".into()])])
        .await
        .unwrap();
    assert_eq!((s.session_id.as_str(), s.stream_url.as_str(), s.token_value.as_str()), ("s-1", "wss://x", "tok"));
    assert!(!format!("{s:?}").contains("tok\""), "the token stays out of Debug");
    let req = seen.recv().await.unwrap();
    assert_eq!(
        body_of(&req),
        json!({ "Target": "ecs:c_t_r", "DocumentName": "AWS-StartPortForwardingSession",
                "Parameters": { "portNumber": ["7681"] } })
    );
}

#[tokio::test]
async fn a_page_carries_its_parameters_and_next_token() {
    let (url, mut seen) = server(vec![(
        200,
        r#"{"Parameters":[{"Name":"/e/a","Value":"1"},{"Name":"/e/b","Value":"2"}],"NextToken":"n2"}"#,
    )])
    .await;
    let c = SsmClient::for_test(url, creds());
    let page = c.get_parameters_by_path("/e", false, Some(1), Some("n1")).await.unwrap();
    assert_eq!(page.parameters.len(), 2);
    assert_eq!(page.next_token.as_deref(), Some("n2"));
    assert_eq!(
        body_of(&seen.recv().await.unwrap()),
        json!({ "Path": "/e", "Recursive": false, "WithDecryption": false, "MaxResults": 1, "NextToken": "n1" })
    );
}

#[tokio::test]
async fn terminate_and_delete_accept_an_empty_answer() {
    let (url, _seen) = server(vec![(200, ""), (200, "{}")]).await;
    let c = SsmClient::for_test(url, creds());
    c.terminate_session("s-1").await.unwrap();
    c.delete_parameter("/a").await.unwrap();
}

#[tokio::test]
async fn a_missing_parameter_is_recognised() {
    let (url, _seen) = server(vec![(400, r#"{"__type":"com.amazonaws.ssm#ParameterNotFound","message":"gone"}"#)]).await;
    let e = SsmClient::for_test(url, creds()).get_parameter("/a").await.unwrap_err();
    assert!(e.is_parameter_not_found(), "{e:?}");
    assert_eq!(e.status(), Some(400));
}

/// What the SDK error gave `classify_sdk_error`, this one must too: the code
/// in the display chain and the service's own message.
#[tokio::test]
async fn errors_classify_as_the_sdks_did() {
    use crate::aws::error::{classify_sdk_error, AwsError};
    let (url, _seen) = server(vec![
        (400, r#"{"__type":"AccessDeniedException","Message":"not allowed to ssm:GetParametersByPath"}"#),
        (400, r#"{"__type":"UnrecognizedClientException","message":"bad token"}"#),
    ])
    .await;
    let c = SsmClient::for_test(url, creds());

    let e = c.get_parameters_by_path("/e", false, None, None).await.unwrap_err();
    match classify_sdk_error("ssm:GetParametersByPath", &e) {
        AwsError::AccessDenied { action, message } => {
            assert_eq!(action, "ssm:GetParametersByPath");
            assert_eq!(message, "not allowed to ssm:GetParametersByPath");
        }
        other => panic!("{other:?}"),
    }
    let e = c.get_parameter("/a").await.unwrap_err();
    assert!(matches!(classify_sdk_error("ssm:GetParameter", &e), AwsError::InvalidCredentials { .. }), "{e:?}");
}

#[tokio::test]
async fn throttling_and_server_errors_are_retried() {
    let (url, mut seen) = server(vec![
        (400, r#"{"__type":"ThrottlingException","message":"Rate exceeded"}"#),
        (503, ""),
        (200, r#"{"Parameter":{"Value":"v"}}"#),
    ])
    .await;
    let c = SsmClient::for_test(url, creds());
    assert_eq!(c.get_parameter("/a").await.unwrap().unwrap().value.as_deref(), Some("v"));
    for _ in 0..3 {
        seen.recv().await.unwrap();
    }
}

#[tokio::test]
async fn retries_stop_after_three_attempts() {
    let (url, _seen) = server(vec![(500, ""), (500, ""), (500, ""), (200, "{}")]).await;
    let e = SsmClient::for_test(url, creds()).get_parameter("/a").await.unwrap_err();
    assert_eq!(e.status(), Some(500), "{e:?}");
}

#[tokio::test]
async fn an_ordinary_error_is_not_retried() {
    let (url, mut seen) = server(vec![
        (400, r#"{"__type":"ValidationException","message":"no"}"#),
        (200, "{}"),
    ])
    .await;
    let e = SsmClient::for_test(url, creds()).get_parameter("/a").await.unwrap_err();
    assert_eq!(e.code(), Some("ValidationException"));
    seen.recv().await.unwrap();
    assert!(seen.try_recv().is_err(), "a second request was sent");
}

#[test]
fn error_codes_are_taken_from_any_of_the_protocol_s_spellings() {
    assert_eq!(sanitize_code("com.amazonaws.ssm#ParameterNotFound"), "ParameterNotFound");
    assert_eq!(sanitize_code("ThrottlingException:http://internal.amazon.com/"), "ThrottlingException");
    assert_eq!(sanitize_code("AccessDeniedException"), "AccessDeniedException");
    // No body at all: the header carries it; neither: the status names it.
    assert_eq!(service_error(400, Some("InvalidParameters:x"), None, b"", false).code(), Some("InvalidParameters"));
    // Neither: no code at all, as with the SDK, so lookups go by status.
    let e = service_error(502, None, None, b"<html>", false);
    assert_eq!((e.code(), e.status()), (None, Some(502)));
    assert_eq!(e.to_string(), "service error (HTTP 502)");
}

/// The provider runs once for many calls (a `credential_process` can be an
/// MFA prompt), and again once the cached credentials near expiry.
#[tokio::test]
async fn credentials_are_cached_until_they_near_expiry() {
    #[derive(Debug)]
    struct Counting(Arc<AtomicUsize>, Duration);
    impl ProvideCredentials for Counting {
        fn provide_credentials<'a>(&'a self) -> aws_credential_types::provider::future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            let exp = SystemTime::now() + self.1;
            aws_credential_types::provider::future::ProvideCredentials::ready(Ok(Credentials::new(
                "AKIDTEST", "secret", None, Some(exp), "counting",
            )))
        }
    }
    for (lifetime, expected) in [(Duration::from_secs(3600), 1), (Duration::from_secs(60), 3)] {
        let n = Arc::new(AtomicUsize::new(0));
        let c = SsmClient::build(
            "http://127.0.0.1:9".into(),
            Some("us-west-2".into()),
            Some(SharedCredentialsProvider::new(Counting(n.clone(), lifetime))),
            Duration::from_millis(1),
        );
        for _ in 0..3 {
            c.credentials().await.unwrap();
        }
        assert_eq!(n.load(Ordering::SeqCst), expected, "lifetime {lifetime:?}");
    }
}

#[tokio::test]
async fn no_provider_is_a_credentials_error_not_a_panic() {
    let c = SsmClient::build("http://127.0.0.1:9".into(), Some("us-west-2".into()), None, Duration::from_millis(1));
    let e = c.get_parameter("/a").await.unwrap_err();
    assert!(matches!(e, SsmError::Credentials(_)), "{e:?}");
}

#[test]
fn the_endpoint_is_the_real_regional_one() {
    assert_eq!(ssm_endpoint("eu-west-1"), "https://ssm.eu-west-1.amazonaws.com");
    assert_eq!(ssm_endpoint("cn-north-1"), "https://ssm.cn-north-1.amazonaws.com.cn");
}

/// A bare 403 / 404 (a gateway or WAF in front, no JSON) has no code, and the
/// Parameter Store lookup reads it by status, exactly as it read the SDK's.
#[tokio::test]
async fn a_body_less_refusal_is_read_by_its_status() {
    use crate::aws::environments::{get_parameter, Param};
    let (url, _seen) = server(vec![(403, ""), (404, "")]).await;
    let c = SsmClient::for_test(url, creds());
    assert!(matches!(get_parameter(&c, "/a").await, Ok(Param::Denied)));
    assert!(matches!(get_parameter(&c, "/a").await, Ok(Param::Missing)));
}

fn http_date(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// The SDK's clock-skew correction: an answer's `Date` shows our clock is off,
/// the refused signature is retried, and the retry is signed on the server's time.
#[tokio::test]
async fn a_signature_refused_for_a_skewed_clock_is_retried_on_the_servers_time() {
    let server_time = chrono::Utc::now() + chrono::Duration::minutes(20);
    let (url, mut seen) = server_dated(vec![
        (400, r#"{"__type":"InvalidSignatureException","message":"Signature expired"}"#, Some(http_date(server_time))),
        (200, r#"{"Parameter":{"Value":"v"}}"#, Some(http_date(server_time))),
    ])
    .await;
    let c = SsmClient::for_test(url, creds());
    assert_eq!(c.get_parameter("/a").await.unwrap().unwrap().value.as_deref(), Some("v"));
    seen.recv().await.unwrap();
    let retry = seen.recv().await.unwrap();
    let stamp = retry
        .lines()
        .find_map(|l| l.to_ascii_lowercase().strip_prefix("x-amz-date: ").map(str::to_string))
        .expect("signed");
    let signed = chrono::NaiveDateTime::parse_from_str(&stamp.to_uppercase(), "%Y%m%dT%H%M%SZ").unwrap().and_utc();
    assert!((signed - server_time).num_seconds().abs() < 5, "signed at {signed}, server at {server_time}");
}

/// With the clocks in step, a refused signature is a wrong key: one request,
/// no retries, so the user hears about it at once.
#[tokio::test]
async fn a_refused_signature_with_the_clocks_in_step_is_not_retried() {
    let (url, mut seen) = server_dated(vec![
        (400, r#"{"__type":"InvalidSignatureException","message":"bad"}"#, Some(http_date(chrono::Utc::now()))),
        (200, "{}", None),
    ])
    .await;
    let e = SsmClient::for_test(url, creds()).get_parameter("/a").await.unwrap_err();
    assert_eq!(e.code(), Some("InvalidSignatureException"));
    seen.recv().await.unwrap();
    assert!(seen.try_recv().is_err(), "a second request was sent");
}

/// Credentials with no expiry are reloaded after 15 minutes, as the SDK's
/// identity cache does, so a key rotated in the profile is picked up.
#[test]
fn credentials_without_an_expiry_are_reloaded_after_fifteen_minutes() {
    let c = Credentials::new("AKIDTEST", "secret", None, None, "static");
    let now = std::time::Instant::now();
    assert!(fresh(&c, now, CREDENTIALS_BUFFER));
    let old = now.checked_sub(Duration::from_secs(16 * 60)).expect("an instant 16 minutes ago");
    assert!(!fresh(&c, old, CREDENTIALS_BUFFER));
}
