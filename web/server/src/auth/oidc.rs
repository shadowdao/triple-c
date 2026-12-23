//! The conversation with the OpenID Connect provider: authorization code with
//! PKCE, state and nonce.
//!
//! Errors of the libraries used here can quote tokens or whole responses, so
//! none of them is passed on. What went wrong is always one of a fixed set of
//! texts, a [`Refusal`].

use std::future::Future;
use std::io;
use std::ops::Deref;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::http::StatusCode;
use openidconnect::core::{
    CoreAuthDisplay, CoreAuthPrompt, CoreAuthenticationFlow, CoreClientAuthMethod,
    CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreRevocableToken, CoreRevocationErrorResponse,
    CoreTokenIntrospectionResponse, CoreTokenType,
};
use openidconnect::{
    AccessToken, AdditionalClaims, AsyncHttpClient, AuthType, AuthorizationCode,
    ClaimsVerificationError, ClientId, ClientSecret, CsrfToken, DiscoveryError,
    EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest,
    HttpResponse, IdTokenFields, IdTokenVerifier, IssuerUrl, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope,
    SignatureVerificationError, StandardErrorResponse, StandardTokenResponse, SubjectIdentifier,
    UserInfoClaims, UserInfoError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::session::random_token;
use crate::activity::Outcome;
use crate::config::{Config, OidcConfig};
use crate::users::Identity;

/// The path the provider sends the browser back to.
pub const CALLBACK: &str = "/auth/callback";

const TIMEOUT: Duration = Duration::from_secs(10);
/// How long the provider's endpoints and keys are remembered.
const REMEMBERED: Duration = Duration::from_secs(60 * 60);
/// How long a failure to get them is remembered.
const FAILURE_REMEMBERED: Duration = Duration::from_secs(5);
/// The most bytes read of one answer from the provider.
const MAX_ANSWER: usize = 1024 * 1024;

/// Signatures only the provider can make. The symmetric kinds are left out:
/// anyone who has the client secret can make those.
const ALGORITHMS: [CoreJwsSigningAlgorithm; 9] = [
    CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
    CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha384,
    CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha512,
    CoreJwsSigningAlgorithm::RsaSsaPssSha256,
    CoreJwsSigningAlgorithm::RsaSsaPssSha384,
    CoreJwsSigningAlgorithm::RsaSsaPssSha512,
    CoreJwsSigningAlgorithm::EcdsaP256Sha256,
    CoreJwsSigningAlgorithm::EcdsaP384Sha384,
    CoreJwsSigningAlgorithm::EdDsa,
];

/// Why somebody was not signed in.
#[derive(Debug, Clone, Copy)]
pub struct Refusal {
    pub status: StatusCode,
    /// For the visitor.
    pub message: &'static str,
    /// For the operator: the log and the activity log.
    pub reason: &'static str,
    pub outcome: Outcome,
}

impl Refusal {
    fn unreachable(reason: &'static str) -> Refusal {
        Refusal {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "sign-in provider unreachable",
            reason,
            outcome: Outcome::Failed,
        }
    }

    /// The provider's answer, or the callback, is not to be believed.
    pub fn invalid(reason: &'static str) -> Refusal {
        Refusal {
            status: StatusCode::BAD_REQUEST,
            message: "The sign-in could not be completed.",
            reason,
            outcome: Outcome::Refused,
        }
    }

    pub fn too_many_groups() -> Refusal {
        Refusal {
            status: StatusCode::FORBIDDEN,
            message: "your provider sent too many groups to list; ask your admin to limit the \
                      groups sent to this application or use app roles",
            reason: "the provider sent too many groups to list",
            outcome: Outcome::Refused,
        }
    }
}

/// Why a callback did not give a person.
pub enum Denied {
    /// The provider refused the code, which anyone can make up.
    BadCode(Refusal),
    /// The provider returned no token, so anyone could have caused this.
    WithoutToken(Refusal),
    /// The provider had accepted the code.
    WithToken(Refusal),
}

/// Every claim the library has no type for, among them the groups.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct Claims(Map<String, Value>);

impl AdditionalClaims for Claims {}

/// The token endpoint's answer to a code.
type Tokens = StandardTokenResponse<
    IdTokenFields<
        Claims,
        EmptyExtraTokenFields,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >,
    CoreTokenType,
>;

type Client = openidconnect::Client<
    Claims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    Tokens,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// A sign-in to send to the provider. Without `Debug`: all of it is secret.
pub struct Started {
    /// Where the browser goes.
    pub url: String,
    pub state: String,
    pub nonce: String,
    pub pkce_verifier: String,
}

/// Someone the provider vouches for.
pub struct Person {
    /// Its `groups` are empty: they are below.
    pub identity: Identity,
    pub groups: Groups,
}

/// What the provider says about someone's groups. Only the first can mean
/// that there are none.
pub enum Groups {
    Known(Vec<String>),
    /// So many that the provider left them out.
    TooMany,
    /// It says nothing that can be used, for this reason.
    Unknown(Refusal),
}

/// The provider's endpoints and keys, or why there are none.
type Discovered = Result<Arc<CoreProviderMetadata>, Refusal>;

pub struct Provider {
    http: Http,
    needs_https: bool,
    failure_remembered: Duration,
    /// Held by the one request that asks the provider for its endpoints.
    discovering: tokio::sync::Mutex<()>,
    /// The last answer, and when it came.
    remembered: Mutex<Option<(Instant, Discovered)>>,
}

impl Provider {
    /// Nothing is asked of the provider until somebody signs in, so the
    /// service starts without it.
    pub fn new(cfg: &OidcConfig) -> Result<Provider> {
        Provider::with_timeout(cfg, TIMEOUT)
    }

    /// As [`Provider::new`], waiting at most `timeout` for each answer.
    pub fn with_timeout(cfg: &OidcConfig, timeout: Duration) -> Result<Provider> {
        // The provider names its other endpoints itself, and the client secret
        // goes to one of them.
        let needs_https = !cfg.issuer.starts_with("http:");
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .https_only(needs_https)
            .build()
            .context("cannot set up the connection to the sign-in provider")?;
        Ok(Provider {
            http: Http(http),
            needs_https,
            failure_remembered: FAILURE_REMEMBERED,
            discovering: tokio::sync::Mutex::new(()),
            remembered: Mutex::new(None),
        })
    }

    /// Remembers for `duration` that the provider could not be asked.
    pub fn remembering_failures_for(self, duration: Duration) -> Provider {
        Provider {
            failure_remembered: duration,
            ..self
        }
    }

    /// Prepares a sign-in.
    pub async fn start(&self, config: &Config) -> Result<Result<Started, Refusal>> {
        let metadata = match self.metadata(&config.oidc).await {
            Ok(metadata) => metadata,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let state = CsrfToken::new(random_token()?);
        let nonce = Nonce::new(random_token()?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client(config, &metadata)
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                || state,
                || nonce,
            )
            .add_scope(Scope::new("profile".into()))
            .add_scope(Scope::new("email".into()))
            .set_pkce_challenge(challenge)
            .url();
        Ok(Ok(Started {
            url: url.into(),
            state: state.into_secret(),
            nonce: nonce.secret().clone(),
            pkce_verifier: verifier.into_secret(),
        }))
    }

    /// Trades the code of a callback for the person who signed in.
    pub async fn finish(
        &self,
        config: &Config,
        code: String,
        nonce: String,
        pkce_verifier: String,
    ) -> Result<Person, Denied> {
        let metadata = self
            .metadata(&config.oidc)
            .await
            .map_err(Denied::WithoutToken)?;
        let client = client(config, &metadata);
        let answer = self.redeem(&client, code, pkce_verifier).await?;
        self.person(config, &metadata, &client, answer, nonce)
            .await
            .map_err(Denied::WithToken)
    }

    async fn redeem(
        &self,
        client: &Client,
        code: String,
        pkce_verifier: String,
    ) -> Result<Tokens, Denied> {
        let without = Denied::WithoutToken;
        client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|_| without(Refusal::unreachable("the provider names no token endpoint")))?
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request_async(&self.http)
            .await
            .map_err(|error| match error {
                RequestTokenError::Request(_) => without(Refusal::unreachable(
                    "the provider's token endpoint cannot be reached",
                )),
                RequestTokenError::ServerResponse(answer) => {
                    let refusal = refused_code(answer.error());
                    match answer.error() {
                        CoreErrorResponseType::InvalidGrant => Denied::BadCode(refusal),
                        _ => without(refusal),
                    }
                }
                error => {
                    let refusal = Refusal::invalid("the provider's token response cannot be read");
                    match error {
                        // For instance a token whose claims cannot be read.
                        RequestTokenError::Parse(_, body) if holds_token(&body) => {
                            Denied::WithToken(refusal)
                        }
                        _ => without(refusal),
                    }
                }
            })
    }

    /// Who the provider says the tokens of a code are for.
    async fn person(
        &self,
        config: &Config,
        metadata: &CoreProviderMetadata,
        client: &Client,
        answer: Tokens,
        nonce: String,
    ) -> Result<Person, Refusal> {
        let id_token = answer
            .extra_fields()
            .id_token()
            .ok_or(Refusal::invalid("the provider sent no ID token"))?;
        // As a public client, because a confidential one accepts symmetric
        // signatures if they are ever added to the list.
        let verifier = IdTokenVerifier::new_public_client(
            ClientId::new(config.oidc.client_id.clone()),
            metadata.issuer().clone(),
            metadata.jwks().clone(),
        )
        .set_allowed_algs(ALGORITHMS);
        let claims = id_token
            .claims(&verifier, &Nonce::new(nonce))
            .map_err(|error| {
                if matches!(error, ClaimsVerificationError::SignatureVerification(_)) {
                    // The provider may have new keys. The next sign-in asks.
                    self.forget();
                }
                invalid_token(&error)
            })?;

        let subject = claims.subject().clone();
        let name = claims.name().and_then(|name| name.get(None));
        let mut identity = Identity {
            issuer: config.oidc.issuer.clone(),
            subject: subject.to_string(),
            email: text(claims.email()),
            display_name: text(name).or_else(|| text(claims.preferred_username())),
            groups: Vec::new(),
        };
        let claim = &config.oidc.groups_claim;
        let groups = match groups(claims.additional_claims(), claim) {
            Some(groups) => groups,
            None => match self
                .user_info(client, answer.access_token().clone(), subject)
                .await
            {
                Ok(None) => Groups::Known(Vec::new()),
                Ok(Some(info)) => {
                    // A provider that leaves groups out of the ID token leaves
                    // these out too.
                    let name = info.name().and_then(|name| name.get(None));
                    identity.email = identity.email.or_else(|| text(info.email()));
                    identity.display_name = identity
                        .display_name
                        .or_else(|| text(name))
                        .or_else(|| text(info.preferred_username()));
                    groups(info.additional_claims(), claim).unwrap_or(Groups::Known(Vec::new()))
                }
                Err(refusal) => Groups::Unknown(refusal),
            },
        };
        let stored = [&identity.email, &identity.display_name];
        if has_nul(&identity.subject) || stored.into_iter().flatten().any(|text| has_nul(text)) {
            return Err(Refusal::invalid(NUL));
        }
        Ok(Person { identity, groups })
    }

    /// What the userinfo endpoint says about `subject`, if there is one.
    async fn user_info(
        &self,
        client: &Client,
        token: AccessToken,
        subject: SubjectIdentifier,
    ) -> Result<Option<UserInfoClaims<Claims, CoreGenderClaim>>, Refusal> {
        let Ok(request) = client.user_info(token, Some(subject)) else {
            return Ok(None);
        };
        match request.request_async(&self.http).await {
            Ok(claims) => Ok(Some(claims)),
            Err(UserInfoError::Request(_)) => Err(Refusal::unreachable(
                "the provider's userinfo endpoint cannot be reached",
            )),
            Err(_) => Err(Refusal::invalid(
                "the provider's userinfo response is not valid",
            )),
        }
    }

    /// The provider's endpoints and keys. Anyone can cause this to be called,
    /// so the provider is asked by one request at a time, and the others take
    /// its answer, a failure too.
    async fn metadata(&self, cfg: &OidcConfig) -> Discovered {
        if let Some(recent) = self.recent() {
            return recent;
        }
        let _turn = self.discovering.lock().await;
        // Another request may have asked while this one waited.
        if let Some(recent) = self.recent() {
            return recent;
        }
        let discovered = self.discover(cfg).await;
        let discovered = discovered.and_then(|metadata| self.check_endpoints(metadata));
        *self.remembered() = Some((Instant::now(), discovered.clone()));
        discovered
    }

    fn recent(&self) -> Option<Discovered> {
        let remembered = self.remembered();
        let (since, discovered) = remembered.as_ref()?;
        let kept = match discovered {
            Ok(_) => REMEMBERED,
            Err(_) => self.failure_remembered,
        };
        (since.elapsed() < kept).then(|| discovered.clone())
    }

    fn check_endpoints(&self, metadata: Arc<CoreProviderMetadata>) -> Discovered {
        if self.needs_https && !is_all_https(&metadata) {
            return Err(Refusal::unreachable(
                "the provider names an endpoint without https (behind a proxy, check that it \
                 knows its public address)",
            ));
        }
        Ok(metadata)
    }

    async fn discover(&self, cfg: &OidcConfig) -> Discovered {
        let issuer = IssuerUrl::new(cfg.issuer.clone())
            .map_err(|_| Refusal::unreachable("the issuer is not a URL"))?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|error| {
                Refusal::unreachable(match error {
                    DiscoveryError::Request(_) => "the provider cannot be reached",
                    DiscoveryError::Response(..) => "the provider's discovery request failed",
                    DiscoveryError::Validation(_) => {
                        "the provider's own issuer differs from TCW_OIDC_ISSUER"
                    }
                    _ => {
                        "the provider's discovery document or keys cannot be read (in Authentik, \
                         check that the provider has a signing key)"
                    }
                })
            })?;
        Ok(Arc::new(metadata))
    }

    fn remembered(&self) -> MutexGuard<'_, Option<(Instant, Discovered)>> {
        self.remembered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn forget(&self) {
        *self.remembered() = None;
    }
}

/// How the library reaches the provider.
struct Http(reqwest::Client);

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<HttpResponse>> + Send + 'c>>;

    /// Failures are logged here, where their cause is known; it names the URL
    /// and no other part of the request.
    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            self.fetch(request).await.map_err(|error| {
                tracing::warn!("sign-in provider: {error:#}");
                io::Error::other("the request failed")
            })
        })
    }
}

impl Http {
    async fn fetch(&self, request: HttpRequest) -> Result<HttpResponse> {
        let request = reqwest::Request::try_from(request)?;
        let mut response = self.0.execute(request).await?;
        // The provider has broken down, whatever the body says.
        let status = response.status();
        anyhow::ensure!(
            !status.is_server_error(),
            "{} answered {status}",
            response.url()
        );
        let mut answer = HttpResponse::default();
        *answer.status_mut() = status;
        *answer.headers_mut() = response.headers().clone();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                answer.body().len() + chunk.len() <= MAX_ANSWER,
                "the answer is too long"
            );
            answer.body_mut().extend_from_slice(&chunk);
        }
        Ok(answer)
    }
}

/// Whether a token endpoint's answer, however odd, hands out a token.
fn holds_token(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|answer| {
        ["access_token", "id_token"]
            .iter()
            .any(|name| answer[name].is_string())
    })
}

fn client(config: &Config, metadata: &CoreProviderMetadata) -> Client {
    let callback = config
        .public_url
        .join(CALLBACK)
        .expect("a fixed path joins any web URL");
    // Authentik and Entra take both. In the body the secret has one encoding;
    // in the header, providers disagree about it.
    let in_body = metadata
        .token_endpoint_auth_methods_supported()
        .is_some_and(|methods| methods.contains(&CoreClientAuthMethod::ClientSecretPost));
    Client::from_provider_metadata(
        metadata.clone(),
        ClientId::new(config.oidc.client_id.clone()),
        Some(ClientSecret::new(config.oidc.client_secret.clone())),
    )
    .set_redirect_uri(RedirectUrl::from_url(callback))
    .set_auth_type(if in_body {
        AuthType::RequestBody
    } else {
        AuthType::BasicAuth
    })
}

/// Whether the browser and the service would always go to the provider over
/// HTTPS. The keys have been fetched by now, so their URL is not looked at.
fn is_all_https(metadata: &CoreProviderMetadata) -> bool {
    [
        Some(metadata.authorization_endpoint().url()),
        metadata.token_endpoint().map(|endpoint| endpoint.url()),
        metadata.userinfo_endpoint().map(|endpoint| endpoint.url()),
    ]
    .into_iter()
    .flatten()
    .all(|url| url.scheme() == "https")
}

/// A claim for the label. A blank one is as good as none.
fn text(claim: Option<&impl Deref<Target = String>>) -> Option<String> {
    claim
        .map(|text| text.to_string())
        .filter(|text| !text.trim().is_empty())
}

const NUL: &str = "a claim has a NUL character in it";

/// PostgreSQL cannot store these.
fn has_nul(text: &str) -> bool {
    text.contains('\0')
}

/// The groups in `claims`, or `None` if they say nothing about groups.
fn groups(Claims(claims): &Claims, claim: &str) -> Option<Groups> {
    let malformed = Some(Groups::Unknown(Refusal::invalid(
        "the groups claim is not a list of names",
    )));
    // Entra leaves out a list that is too long, and says so in one of these.
    let elsewhere = match claims.get("_claim_names") {
        None => None,
        Some(Value::Object(names)) => Some(names),
        Some(_) => return malformed,
    };
    let is_elsewhere = |claim| elsewhere.is_some_and(|names| names.contains_key(claim));
    let value = claims.get(claim);
    if is_elsewhere(claim)
        // Entra can be told to send groups under another name.
        || value.is_none() && (is_elsewhere("groups") || claims.contains_key("hasgroups"))
    {
        return Some(Groups::TooMany);
    }
    let names: Option<Vec<String>> = match value? {
        Value::String(group) => Some(vec![group.clone()]),
        Value::Array(groups) => groups
            .iter()
            .map(|group| group.as_str().map(String::from))
            .collect(),
        _ => None,
    };
    match names {
        Some(names) if names.iter().any(|name| has_nul(name)) => {
            Some(Groups::Unknown(Refusal::invalid(NUL)))
        }
        Some(names) => Some(Groups::Known(names)),
        None => malformed,
    }
}

/// The provider would not trade the code. Its description is not repeated: it
/// may quote the request.
fn refused_code(error: &CoreErrorResponseType) -> Refusal {
    Refusal::invalid(match error {
        CoreErrorResponseType::InvalidClient => {
            "the provider refused the client ID or secret (invalid_client)"
        }
        CoreErrorResponseType::InvalidGrant => "the provider refused the code (invalid_grant)",
        _ => "the provider refused the token request",
    })
}

fn invalid_token(error: &ClaimsVerificationError) -> Refusal {
    use SignatureVerificationError::{DisallowedAlg, NoMatchingKey, NoSignature, UnsupportedAlg};
    Refusal::invalid(match error {
        ClaimsVerificationError::Expired(_) => "the ID token has expired",
        ClaimsVerificationError::InvalidAudience(_) => "the ID token is for another application",
        ClaimsVerificationError::InvalidIssuer(_) => "the ID token is from another issuer",
        ClaimsVerificationError::InvalidNonce(_) => "the ID token is for another sign-in",
        ClaimsVerificationError::SignatureVerification(error) => match error {
            DisallowedAlg(_) | NoSignature | UnsupportedAlg(_) => {
                "the ID token's kind of signature is not accepted (in Authentik, check that the \
                 provider has a signing key)"
            }
            NoMatchingKey => "the ID token is signed with an unknown key",
            _ => "the ID token's signature is wrong",
        },
        _ => "the ID token is not valid",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUER: &str = "https://id.example.com";

    fn config() -> Config {
        Config::from_vars(|name| {
            let value = match name {
                "TCW_PUBLIC_URL" => "https://tcw.example.com",
                "TCW_DATABASE_URL" => "postgres://unused",
                "TCW_OIDC_ISSUER" => ISSUER,
                "TCW_OIDC_CLIENT_ID" => "triple-c",
                "TCW_OIDC_CLIENT_SECRET" => "unused",
                "TCW_MASTER_KEY" => "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
                "TCW_ADMIN_GROUP" => "admins",
                _ => return None,
            };
            Some(value.into())
        })
        .unwrap()
    }

    /// A discovery document with `endpoint` at `url`.
    fn metadata(endpoint: &str, url: &str) -> Arc<CoreProviderMetadata> {
        let mut document = serde_json::json!({
            "issuer": ISSUER,
            "authorization_endpoint": format!("{ISSUER}/authorize"),
            "token_endpoint": format!("{ISSUER}/token"),
            "userinfo_endpoint": format!("{ISSUER}/userinfo"),
            "jwks_uri": format!("{ISSUER}/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        });
        document[endpoint] = url.into();
        Arc::new(serde_json::from_value(document).unwrap())
    }

    #[test]
    fn an_https_issuer_cannot_name_an_http_endpoint() {
        let provider = Provider::new(&config().oidc).unwrap();
        let good = metadata("token_endpoint", &format!("{ISSUER}/token"));
        assert!(provider.check_endpoints(good).is_ok());

        for endpoint in [
            "authorization_endpoint",
            "token_endpoint",
            "userinfo_endpoint",
        ] {
            let bad = metadata(endpoint, "http://id.example.com/x");
            let refusal = provider.check_endpoints(bad).err();
            let refusal = refusal.unwrap_or_else(|| panic!("{endpoint} was accepted"));
            assert_eq!(refusal.status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(refusal.reason.contains("https"), "{}", refusal.reason);
        }
    }

    #[tokio::test]
    async fn an_https_issuer_gets_no_http_request() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let provider = Provider::new(&config().oidc).unwrap();
        let url = format!("http://{}/keys", listener.local_addr().unwrap());
        let mut request = HttpRequest::default();
        *request.uri_mut() = url.parse().unwrap();

        assert!(provider.http.call(request).await.is_err());
        let error = listener.accept().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }
}
