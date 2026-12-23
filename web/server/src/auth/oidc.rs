//! The conversation with the OpenID Connect provider: authorization code with
//! PKCE, state and nonce.
//!
//! Errors of the libraries used here can quote tokens or whole responses, so
//! none of them is passed on. What went wrong is always one of a fixed set of
//! texts, a [`Refusal`].

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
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

    fn too_many_groups() -> Refusal {
        Refusal {
            status: StatusCode::FORBIDDEN,
            message: "your provider sent too many groups to list; ask your admin to limit the \
                      groups sent to this application or use app roles",
            reason: "the provider sent too many groups to list",
            outcome: Outcome::Refused,
        }
    }
}

/// Every claim the library has no type for, among them the groups.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct Claims(Map<String, Value>);

impl AdditionalClaims for Claims {}

type Client = openidconnect::Client<
    Claims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<
        IdTokenFields<
            Claims,
            EmptyExtraTokenFields,
            CoreGenderClaim,
            CoreJweContentEncryptionAlgorithm,
            CoreJwsSigningAlgorithm,
        >,
        CoreTokenType,
    >,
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
    /// Or why they are not known, which is not the same as having none.
    pub groups: Result<Vec<String>, Refusal>,
}

pub struct Provider {
    http: Http,
    remembered: Mutex<Option<(Instant, Arc<CoreProviderMetadata>)>>,
}

impl Provider {
    /// Nothing is asked of the provider until somebody signs in, so the
    /// service starts without it.
    pub fn new(cfg: &OidcConfig) -> Result<Provider> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            // The provider names its other endpoints itself, and the client
            // secret goes to one of them.
            .https_only(!cfg.issuer.starts_with("http:"))
            .build()
            .context("cannot set up the connection to the sign-in provider")?;
        Ok(Provider {
            http: Http(http),
            remembered: Mutex::new(None),
        })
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
    ) -> Result<Person, Refusal> {
        let metadata = self.metadata(&config.oidc).await?;
        let client = client(config, &metadata);
        let answer = client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|_| Refusal::unreachable("the provider names no token endpoint"))?
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request_async(&self.http)
            .await
            .map_err(|error| match error {
                RequestTokenError::Request(_) => {
                    Refusal::unreachable("the provider's token endpoint cannot be reached")
                }
                RequestTokenError::ServerResponse(answer) => refused_code(answer.error()),
                _ => Refusal::invalid("the provider's token response cannot be read"),
            })?;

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
        let mut identity = Identity {
            issuer: config.oidc.issuer.clone(),
            subject: subject.to_string(),
            email: claims.email().map(|email| email.to_string()),
            display_name: claims
                .name()
                .and_then(|name| name.get(None))
                .map(|name| name.to_string())
                .or_else(|| claims.preferred_username().map(|name| name.to_string())),
            groups: Vec::new(),
        };
        let claim = &config.oidc.groups_claim;
        let groups = match groups(claims.additional_claims(), claim) {
            Ok(None) => match self
                .user_info(&client, answer.access_token().clone(), subject)
                .await
            {
                Ok(None) => Ok(Vec::new()),
                Ok(Some(info)) => {
                    // A provider that leaves groups out of the ID token leaves
                    // these out too.
                    let email = || info.email().map(|email| email.to_string());
                    let name = || Some(info.name()?.get(None)?.to_string());
                    let username = || info.preferred_username().map(|name| name.to_string());
                    identity.email = identity.email.or_else(email);
                    identity.display_name = identity.display_name.or_else(name).or_else(username);
                    groups(info.additional_claims(), claim).map(Option::unwrap_or_default)
                }
                Err(refusal) => Err(refusal),
            },
            Ok(Some(groups)) => Ok(groups),
            Err(refusal) => Err(refusal),
        };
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

    /// The provider's endpoints and keys. A failure is not remembered.
    async fn metadata(&self, cfg: &OidcConfig) -> Result<Arc<CoreProviderMetadata>, Refusal> {
        if let Some((since, metadata)) = &*self.remembered() {
            if since.elapsed() < REMEMBERED {
                return Ok(metadata.clone());
            }
        }
        // Not locked meanwhile: sign-ins that wait for a provider that is
        // down must not also wait for each other.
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
        let metadata = Arc::new(metadata);
        *self.remembered() = Some((Instant::now(), metadata.clone()));
        Ok(metadata)
    }

    fn remembered(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<(Instant, Arc<CoreProviderMetadata>)>> {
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
        let mut answer = HttpResponse::default();
        *answer.status_mut() = response.status();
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

/// The groups in `claims`, or `None` if they say nothing about groups.
fn groups(
    Claims(claims): &Claims,
    claim: &str,
) -> std::result::Result<Option<Vec<String>>, Refusal> {
    const MALFORMED: &str = "the groups claim is not a list of names";
    // Entra leaves out a list that is too long, and says so in one of these.
    let elsewhere = match claims.get("_claim_names") {
        None => None,
        Some(Value::Object(names)) => Some(names),
        Some(_) => return Err(Refusal::invalid(MALFORMED)),
    };
    let is_elsewhere = |claim| elsewhere.is_some_and(|names| names.contains_key(claim));
    let value = claims.get(claim);
    if is_elsewhere(claim)
        // Entra can be told to send groups under another name.
        || value.is_none() && (is_elsewhere("groups") || claims.contains_key("hasgroups"))
    {
        return Err(Refusal::too_many_groups());
    }
    match value {
        None => Ok(None),
        Some(Value::String(group)) => Ok(Some(vec![group.clone()])),
        Some(Value::Array(groups)) => groups
            .iter()
            .map(|group| group.as_str().map(String::from))
            .collect::<Option<_>>()
            .map(Some)
            .ok_or(Refusal::invalid(MALFORMED)),
        Some(_) => Err(Refusal::invalid(MALFORMED)),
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
