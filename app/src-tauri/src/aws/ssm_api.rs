//! The five SSM calls the app makes, without `aws-sdk-ssm`.
//!
//! The generated SSM SDK covers 100+ operations, and compiling it is the
//! single largest rustc job in the build: about 2.7 GB of memory whatever the
//! debug-info setting (measured 2.79 GB at `debuginfo=2`, 2.64 GB at `0`).
//! That is what CI's 3.9 GB home runner kept getting OOM-killed on. The app
//! uses five of those operations, so this is a small signed client instead.
//!
//! It keeps what the SDK clients built from a connection's `SdkConfig` did:
//!
//! - **The real regional endpoint only** (`ssm_endpoint`). No environment
//!   proxy and no endpoint override: nothing outside the saved connection may
//!   redirect its signed requests (`connection.rs`).
//! - **The connection's credentials provider**, behind a per-client cache that
//!   refreshes ahead of expiry, like the SDK's identity cache. Without it a
//!   `credential_process` (an MFA or biometric prompt) would run on every call.
//! - **Standard retries and the connection's timeouts**: 3 attempts with
//!   jittered exponential backoff, on throttling, transient codes, 5xx and
//!   transport failures; [`ATTEMPT_TIMEOUT`] per try, [`OPERATION_TIMEOUT`]
//!   overall. Like the SDK, the server's `Date` on every answer corrects the
//!   signing clock, and a signature refused while the clock was measurably
//!   off is retried with the correction.
//! - **Errors that classify the same.** A service error carries an
//!   [`ErrorMetadata`] in its source chain and its code in its `Display`, so
//!   `classify_sdk_error` finds the service's message and the
//!   access-denied / bad-credential codes exactly as before; a credentials
//!   failure keeps the provider's error (and its profile) as the source.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aws_config::SdkConfig;
use aws_credential_types::provider::error::CredentialsError;
use aws_credential_types::provider::{ProvideCredentials, SharedCredentialsProvider};
use aws_credential_types::Credentials;
use aws_sdk_sts::error::ErrorMetadata;
use aws_sigv4::http_request::{sign, SignableBody, SignableRequest, SigningSettings};
use aws_sigv4::sign::v4;
use serde::Deserialize;
use serde_json::{json, Value};

use super::connection::{ATTEMPT_TIMEOUT, OPERATION_TIMEOUT};

/// SSM's JSON protocol version and target prefix.
const CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const TARGET_PREFIX: &str = "AmazonSSM.";
const SIGNING_NAME: &str = "ssm";
/// Standard retry mode's attempt count, initial backoff and cap.
const MAX_ATTEMPTS: u32 = 3;
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(20);
/// Refresh cached credentials this long before they expire (the SDK's
/// identity cache uses the same buffer).
const CREDENTIALS_BUFFER: Duration = Duration::from_secs(5 * 60);
/// Credentials with no expiry are reloaded after this long, as the SDK's
/// identity cache does: a rotated key in a profile is picked up.
const NO_EXPIRY_LIFETIME: Duration = Duration::from_secs(15 * 60);
/// A signature refused while the server's clock differed from ours by more
/// than this is a clock problem, worth one retry with the correction.
const SKEW_WORTH_RETRYING: Duration = Duration::from_secs(60);
/// Every answer here is small; a body past this is not SSM's.
const MAX_BODY: usize = 1024 * 1024;

/// Error codes the standard retry mode treats as throttling or transient.
const RETRYABLE_CODES: &[&str] = &[
    "Throttling",
    "ThrottlingException",
    "ThrottledException",
    "RequestThrottledException",
    "TooManyRequestsException",
    "ProvisionedThroughputExceededException",
    "TransactionInProgressException",
    "RequestLimitExceeded",
    "BandwidthLimitExceeded",
    "LimitExceededException",
    "RequestThrottled",
    "SlowDown",
    "PriorRequestNotComplete",
    "EC2ThrottledException",
    "RequestTimeout",
    "RequestTimeoutException",
    "IDPCommunicationError",
];
const RETRYABLE_STATUS: &[u16] = &[500, 502, 503, 504];
/// What a request signed with a wrong clock is refused with.
const CLOCK_SKEW_CODES: &[&str] = &[
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "RequestExpired",
    "RequestTimeTooSkewed",
    "RequestInTheFuture",
    "AuthFailure",
];

/// The regional SSM endpoint: the one the session-manager plugin is also
/// given, so the two can never disagree.
pub fn ssm_endpoint(region: &str) -> String {
    let suffix = if region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
    format!("https://ssm.{region}.{suffix}")
}

/// What an SSM call can fail with.
#[derive(Debug)]
pub enum SsmError {
    /// The service answered with an error.
    Service {
        /// `None` when the answer named none (an empty or non-JSON body):
        /// the lookups then go by `status` alone, as with the SDK.
        code: Option<String>,
        status: u16,
        meta: ErrorMetadata,
        /// The answer showed our clock off by more than [`SKEW_WORTH_RETRYING`].
        clock_skewed: bool,
    },
    /// No credentials: the provider's own error is the source.
    Credentials(CredentialsError),
    /// No answer: connection failure, a timeout, an unreadable response.
    Transport(String),
    /// The request could not be built or signed.
    Build(String),
}

impl SsmError {
    /// The service's error code (`ParameterNotFound`, `AccessDeniedException`, ...).
    pub fn code(&self) -> Option<&str> {
        match self {
            SsmError::Service { code, .. } => code.as_deref(),
            _ => None,
        }
    }

    /// The HTTP status of a service error.
    pub fn status(&self) -> Option<u16> {
        match self {
            SsmError::Service { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_parameter_not_found(&self) -> bool {
        self.code() == Some("ParameterNotFound")
    }

    fn retryable(&self) -> bool {
        match self {
            SsmError::Service { code, status, clock_skewed, .. } => {
                let code = code.as_deref().unwrap_or_default();
                RETRYABLE_CODES.contains(&code)
                    || RETRYABLE_STATUS.contains(status)
                    || (*clock_skewed && CLOCK_SKEW_CODES.contains(&code))
            }
            SsmError::Transport(_) => true,
            SsmError::Credentials(_) | SsmError::Build(_) => false,
        }
    }
}

impl std::fmt::Display for SsmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The code is in the text: `classify_sdk_error` matches on it.
            SsmError::Service { code: Some(code), status, .. } => write!(f, "service error {code} (HTTP {status})"),
            SsmError::Service { code: None, status, .. } => write!(f, "service error (HTTP {status})"),
            SsmError::Credentials(_) => write!(f, "failed to load credentials"),
            SsmError::Transport(m) => write!(f, "no response from SSM: {m}"),
            SsmError::Build(m) => write!(f, "could not build the SSM request: {m}"),
        }
    }
}

impl std::error::Error for SsmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SsmError::Service { meta, .. } => Some(meta),
            SsmError::Credentials(e) => Some(e),
            _ => None,
        }
    }
}

/// `StartSession`'s answer. `token_value` is a secret: hand it on, never log it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct StartedSession {
    pub session_id: String,
    pub stream_url: String,
    pub token_value: String,
}

impl std::fmt::Debug for StartedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartedSession")
            .field("session_id", &self.session_id)
            .field("stream_url", &self.stream_url)
            .finish_non_exhaustive()
    }
}

/// One Parameter Store parameter.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Parameter {
    pub name: Option<String>,
    pub value: Option<String>,
}

/// One page of `GetParametersByPath`.
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct ParameterPage {
    pub parameters: Vec<Parameter>,
    pub next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GetParameterOutput {
    parameter: Option<Parameter>,
}

/// A signed SSM client for one connection. Cheap to clone: clones share the
/// HTTP pool and the credentials cache.
#[derive(Clone)]
pub struct SsmClient {
    inner: Arc<Inner>,
}

struct Inner {
    /// `Err` if the locked-down client could not be built: every call then
    /// fails, rather than falling back to one that honours a proxy.
    http: Result<reqwest::Client, String>,
    endpoint: String,
    region: Option<String>,
    provider: Option<SharedCredentialsProvider>,
    cached: tokio::sync::Mutex<Option<(Credentials, std::time::Instant)>>,
    /// Server time minus ours, in milliseconds, from the last answer's `Date`.
    skew_ms: std::sync::atomic::AtomicI64,
    backoff_base: Duration,
}

impl SsmClient {
    /// A client for `cfg`'s region and credentials.
    pub fn new(cfg: &SdkConfig) -> Self {
        let region = cfg.region().map(|r| r.to_string());
        let endpoint = ssm_endpoint(region.as_deref().unwrap_or_default());
        Self::build(endpoint, region, cfg.credentials_provider(), BACKOFF_BASE)
    }

    fn build(
        endpoint: String,
        region: Option<String>,
        provider: Option<SharedCredentialsProvider>,
        backoff_base: Duration,
    ) -> Self {
        let http = reqwest::Client::builder()
            // Like the SDK's client: an `HTTPS_PROXY` in the app's environment
            // must not redirect a connection's signed requests.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(ATTEMPT_TIMEOUT)
            .build()
            .map_err(|e| e.to_string());
        SsmClient {
            inner: Arc::new(Inner {
                http,
                endpoint,
                region,
                provider,
                cached: Default::default(),
                skew_ms: Default::default(),
                backoff_base,
            }),
        }
    }

    /// A client for a test server: plain HTTP, no backoff to speak of.
    #[cfg(test)]
    pub(crate) fn for_test(endpoint: String, creds: Credentials) -> Self {
        Self::with_credentials(endpoint, "us-west-2", creds)
    }

    /// Fixed credentials against `endpoint` (the live test's wrong-secret check).
    #[cfg(test)]
    pub(crate) fn with_credentials(endpoint: String, region: &str, creds: Credentials) -> Self {
        Self::build(
            endpoint,
            Some(region.into()),
            Some(SharedCredentialsProvider::new(creds)),
            Duration::from_millis(1),
        )
    }

    /// The connection's credentials, from the cache while they have more
    /// than [`CREDENTIALS_BUFFER`] left.
    pub async fn credentials(&self) -> Result<Credentials, SsmError> {
        let mut cached = self.inner.cached.lock().await;
        if let Some((c, _)) = cached.as_ref().filter(|(c, at)| fresh(c, *at, CREDENTIALS_BUFFER)) {
            return Ok(c.clone());
        }
        let provider = self.inner.provider.as_ref().ok_or_else(|| {
            SsmError::Credentials(CredentialsError::not_loaded(
                "no credentials provider is configured for this connection",
            ))
        })?;
        let c = provider.provide_credentials().await.map_err(SsmError::Credentials)?;
        *cached = Some((c.clone(), std::time::Instant::now()));
        Ok(c)
    }

    /// `ssm:StartSession` with a document and its parameters.
    pub async fn start_session(
        &self,
        target: &str,
        document_name: &str,
        parameters: &[(&str, Vec<String>)],
    ) -> Result<StartedSession, SsmError> {
        let params: serde_json::Map<String, Value> =
            parameters.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        let body = json!({ "Target": target, "DocumentName": document_name, "Parameters": params });
        self.call("StartSession", body).await
    }

    /// `ssm:TerminateSession`.
    pub async fn terminate_session(&self, session_id: &str) -> Result<(), SsmError> {
        self.call::<Value>("TerminateSession", json!({ "SessionId": session_id }))
            .await
            .map(drop)
    }

    /// `ssm:GetParameter`, without decryption. `Ok(None)` when it has no value.
    pub async fn get_parameter(&self, name: &str) -> Result<Option<Parameter>, SsmError> {
        let out: GetParameterOutput =
            self.call("GetParameter", json!({ "Name": name, "WithDecryption": false })).await?;
        Ok(out.parameter)
    }

    /// One page of `ssm:GetParametersByPath`, without decryption.
    pub async fn get_parameters_by_path(
        &self,
        path: &str,
        recursive: bool,
        max_results: Option<i32>,
        next_token: Option<&str>,
    ) -> Result<ParameterPage, SsmError> {
        let mut body = json!({ "Path": path, "Recursive": recursive, "WithDecryption": false });
        if let Some(n) = max_results {
            body["MaxResults"] = json!(n);
        }
        if let Some(t) = next_token {
            body["NextToken"] = json!(t);
        }
        self.call("GetParametersByPath", body).await
    }

    /// `ssm:DeleteParameter`.
    pub async fn delete_parameter(&self, name: &str) -> Result<(), SsmError> {
        self.call::<Value>("DeleteParameter", json!({ "Name": name })).await.map(drop)
    }

    /// One operation: every attempt inside [`OPERATION_TIMEOUT`].
    async fn call<T: serde::de::DeserializeOwned>(&self, op: &str, body: Value) -> Result<T, SsmError> {
        let body = serde_json::to_vec(&body).map_err(|e| SsmError::Build(e.to_string()))?;
        let attempts = async {
            let mut attempt = 0;
            loop {
                attempt += 1;
                let res = match tokio::time::timeout(ATTEMPT_TIMEOUT, self.attempt(op, &body)).await {
                    Ok(r) => r,
                    Err(_) => Err(SsmError::Transport(format!("{op} timed out after {ATTEMPT_TIMEOUT:?}"))),
                };
                match res {
                    Err(e) if e.retryable() && attempt < MAX_ATTEMPTS => {
                        tokio::time::sleep(backoff(self.inner.backoff_base, attempt)).await;
                    }
                    other => return other,
                }
            }
        };
        let bytes = tokio::time::timeout(OPERATION_TIMEOUT, attempts)
            .await
            .map_err(|_| SsmError::Transport(format!("{op} timed out after {OPERATION_TIMEOUT:?}")))??;
        // TerminateSession and DeleteParameter answer `{}`; tolerate an empty body.
        let bytes: &[u8] = if bytes.is_empty() { b"{}" } else { &bytes };
        serde_json::from_slice(bytes).map_err(|e| SsmError::Transport(format!("unreadable {op} response: {e}")))
    }

    /// One signed request. `Ok` is the body of a 2xx answer.
    async fn attempt(&self, op: &str, body: &[u8]) -> Result<Vec<u8>, SsmError> {
        let region = self
            .inner
            .region
            .as_deref()
            .ok_or_else(|| SsmError::Build("no AWS region is configured for this connection".into()))?;
        let creds = self.credentials().await?;
        let url = format!("{}/", self.inner.endpoint);
        let target = format!("{TARGET_PREFIX}{op}");
        let host = reqwest::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(|h| match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_string(),
            }))
            .ok_or_else(|| SsmError::Build(format!("bad endpoint {url}")))?;
        let unsigned = [
            ("content-type", CONTENT_TYPE),
            ("host", host.as_str()),
            ("x-amz-target", target.as_str()),
        ];
        let identity = creds.into();
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region(region)
            .name(SIGNING_NAME)
            .time(self.now())
            .settings(SigningSettings::default())
            .build()
            .map_err(|e| SsmError::Build(e.to_string()))?
            .into();
        let signable = SignableRequest::new("POST", &url, unsigned.iter().copied(), SignableBody::Bytes(body))
            .map_err(|e| SsmError::Build(e.to_string()))?;
        let (instructions, _signature) = sign(signable, &params)
            .map_err(|e| SsmError::Build(e.to_string()))?
            .into_parts();

        let http = self.inner.http.as_ref().map_err(|e| SsmError::Build(format!("HTTP client: {e}")))?;
        let mut req = http.post(&url).body(body.to_vec());
        for (k, v) in unsigned.iter().filter(|(k, _)| *k != "host") {
            req = req.header(*k, *v);
        }
        for (k, v) in instructions.headers() {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| SsmError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        let header_type = resp
            .headers()
            .get("x-amzn-errortype")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let clock_skewed = self.record_skew(resp.headers().get("date").and_then(|v| v.to_str().ok()));
        let request_id = resp
            .headers()
            .get("x-amzn-requestid")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = read_capped(resp).await?;
        if (200..300).contains(&status) {
            return Ok(bytes);
        }
        Err(service_error(status, header_type.as_deref(), request_id.as_deref(), &bytes, clock_skewed))
    }

    /// Our clock, corrected by the last measured skew.
    fn now(&self) -> SystemTime {
        let ms = self.inner.skew_ms.load(std::sync::atomic::Ordering::Relaxed);
        let now = SystemTime::now();
        if ms >= 0 {
            now + Duration::from_millis(ms as u64)
        } else {
            now - Duration::from_millis(ms.unsigned_abs())
        }
    }

    /// Records the skew an answer's `Date` header shows; whether it is large.
    fn record_skew(&self, date: Option<&str>) -> bool {
        let Some(server) = date.and_then(|d| chrono::DateTime::parse_from_rfc2822(d).ok()) else {
            return false;
        };
        let ms = server.timestamp_millis() - chrono::Utc::now().timestamp_millis();
        self.inner.skew_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
        ms.unsigned_abs() > SKEW_WORTH_RETRYING.as_millis() as u64
    }
}

/// Whether `c` (loaded at `loaded`) has more than `buffer` left. Credentials
/// with no expiry count as [`NO_EXPIRY_LIFETIME`] from when they were loaded.
fn fresh(c: &Credentials, loaded: std::time::Instant, buffer: Duration) -> bool {
    match c.expiry() {
        None => loaded.elapsed() + buffer < NO_EXPIRY_LIFETIME,
        Some(exp) => exp
            .duration_since(SystemTime::now())
            .map(|left| left > buffer)
            .unwrap_or(false),
    }
}

/// Full-jitter exponential backoff for retry `attempt` (1-based).
fn backoff(base: Duration, attempt: u32) -> Duration {
    let max = base.saturating_mul(1 << (attempt - 1).min(16)).min(BACKOFF_CAP);
    max.mul_f64(rand::random::<f64>())
}

async fn read_capped(mut resp: reqwest::Response) -> Result<Vec<u8>, SsmError> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| SsmError::Transport(e.to_string()))? {
        if out.len() + chunk.len() > MAX_BODY {
            return Err(SsmError::Transport(format!("response larger than {MAX_BODY} bytes")));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// A JSON-protocol error: the code from `__type` (or the `x-amzn-ErrorType`
/// header), the message from `message` / `Message`.
fn service_error(
    status: u16,
    header_type: Option<&str>,
    request_id: Option<&str>,
    body: &[u8],
    clock_skewed: bool,
) -> SsmError {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let raw = v
        .get("__type")
        .and_then(Value::as_str)
        .or(v.get("code").and_then(Value::as_str))
        .or(header_type)
        .unwrap_or("");
    let code = sanitize_code(raw);
    let code = (!code.is_empty()).then_some(code);
    let message = v
        .get("message")
        .or(v.get("Message"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut meta = ErrorMetadata::builder();
    if let Some(c) = &code {
        meta = meta.code(c.clone());
    }
    if let Some(m) = message {
        meta = meta.message(m);
    }
    if let Some(id) = request_id {
        meta = meta.custom("request_id", id.to_string());
    }
    SsmError::Service { code, status, meta: meta.build(), clock_skewed }
}

/// `com.amazonaws.ssm#ParameterNotFound:http://...` → `ParameterNotFound`.
fn sanitize_code(raw: &str) -> String {
    let s = raw.rsplit('#').next().unwrap_or(raw);
    s.split(':').next().unwrap_or(s).trim().to_string()
}

#[cfg(test)]
#[path = "ssm_api/tests.rs"]
mod tests;
