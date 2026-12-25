//! What handlers read from a request. Every rejection is an [`ApiError`].

use std::collections::HashMap;

use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequest, Path, Request};
use axum::http::request::Parts;
use axum::Json;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use uuid::Uuid;

use crate::error::ApiError;

/// The `{id}` of the path. One that is not an id names nothing.
pub struct Id(pub Uuid);

impl<S: Send + Sync> FromRequestParts<S> for Id {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let Path(id) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::NotFound)?;
        Uuid::parse_str(&id).map(Id).map_err(|_| ApiError::NotFound)
    }
}

/// A JSON body. Why it was refused is not passed on: that can quote the body,
/// and a body can hold a secret.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match <Json<T> as FromRequest<S>>::from_request(request, state).await {
            Ok(Json(body)) => Ok(ApiJson(body)),
            Err(rejection) => Err(refused(&rejection)),
        }
    }
}

/// Only a request with an empty body has none: one that cannot be read is refused,
/// or what it asks for would be left out unnoticed.
impl<S: Send + Sync, T: DeserializeOwned> OptionalFromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, ApiError> {
        let (parts, body) = request.into_parts();
        let whole = Request::from_parts(parts.clone(), body);
        let body = Bytes::from_request(whole, state)
            .await
            .map_err(|_| ApiError::Invalid("the body cannot be read".into()))?;
        if body.is_empty() {
            return Ok(None);
        }
        let request = Request::from_parts(parts, Body::from(body));
        <Self as FromRequest<S>>::from_request(request, state)
            .await
            .map(Some)
    }
}

/// What may be said of something that is to be deleted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    version: Option<String>,
}

impl Seen {
    /// Which state of it was seen. Without that it is deleted whatever it is now.
    pub fn version(seen: Option<ApiJson<Seen>>) -> Option<String> {
        seen.and_then(|ApiJson(seen)| seen.version)
    }
}

fn refused(rejection: &JsonRejection) -> ApiError {
    ApiError::Invalid(
        match rejection {
            JsonRejection::MissingJsonContentType(_) => "the content type is not application/json",
            JsonRejection::JsonSyntaxError(_) => "the body is not JSON",
            JsonRejection::JsonDataError(_) => {
                "a field of the body is missing, unknown or of the wrong type"
            }
            _ => "the body cannot be read",
        }
        .into(),
    )
}

/// For a field that may be `null` or left out, which are not the same: with
/// `default` beside it, `None` is one that was left out.
pub fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    field: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(field).map(Some)
}

/// The parameters of a query string. Of two with one name, the last counts.
pub fn parameters(query: Option<String>) -> HashMap<String, String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

const MAX_NAME: usize = 100;

/// The name of a team or a backend, without the spaces around it, so that two
/// names that look the same are the same.
pub fn name(given: &str) -> Result<String, ApiError> {
    name_of(given, MAX_NAME)
}

/// The same with at most `max` characters.
pub fn name_of(given: &str, max: usize) -> Result<String, ApiError> {
    // Control characters stay, to be refused.
    let name = given.trim_matches(|c: char| c.is_whitespace() && !c.is_control());
    check_text("name", name, max)?;
    Ok(name.to_owned())
}

/// Whether a text of any sort will do. The error names the field and does not
/// quote the value.
pub fn check_text(field: &str, value: &str, max: usize) -> Result<(), ApiError> {
    let blank = value.trim().is_empty();
    if blank || value.chars().any(char::is_control) || value.chars().count() > max {
        return Err(ApiError::Invalid(format!(
            "{field} must be 1 to {max} characters, not blank and without control characters"
        )));
    }
    Ok(())
}
