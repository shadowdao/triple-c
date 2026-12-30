//! The error every API handler returns.
//!
//! An `Internal` cause is logged, so it must never be built from a secret value.

use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::files::Problem;

#[derive(Debug)]
pub enum ApiError {
    NotFound,
    Forbidden,
    /// With a reason, for someone who may know that what they asked for exists.
    Refused(String),
    /// An API token asked for what is in none of its areas. With a code, so that a
    /// program can tell it from other refusals.
    NotInArea,
    Unauthenticated,
    /// The code or the pass of a desktop app is good for nothing: unknown, used up or ended,
    /// which it does not say. With a code, so that the app can tell it from what something in
    /// between refuses.
    CopyPassEnded,
    /// The page that asks was opened by somebody else than who is signed in now. With a
    /// code, so that it can say so.
    OtherAccount,
    Invalid(String),
    Conflict(String),
    /// A terminal's backend cannot be used, for this reason. With a code, so that
    /// a page can offer another.
    BackendUnavailable(&'static str),
    /// Nothing is to be heard from a voice service, for this reason. With a code, so that a
    /// page can go on with a voice of the device and say why.
    Voice(StatusCode, &'static str),
    TooLarge,
    Timeout,
    /// Over a limit that has room again after this long.
    TooMany(Duration),
    /// A system cannot do its part now. Never what the system itself said.
    Unavailable(&'static str),
    /// The same, and only because it was just started. With a code, so that a page can
    /// wait for it.
    Starting(&'static str),
    /// The same, for longer than a start takes. With a code, so that a page waits no more.
    Absent(&'static str),
    /// Nobody gets into a system now, because of its updates. With a code, so that a page
    /// can say it and wait.
    Shut(&'static str),
    /// A system was given its part, and nobody knows what came of it, for this
    /// reason. A page must not say that nothing was done.
    Unknown(&'static str),
    /// The same, because it took too long.
    TooSlow(&'static str),
    /// The disk of a system has no room for this.
    DiskFull(&'static str),
    /// A body of another kind than the route takes.
    OtherKind(&'static str),
    /// The user has too much going on on their systems, for this reason.
    Busy(&'static str),
    /// The service has no room for more, whoever asks.
    Full,
    /// Something about a file of a system. With a code, so that a page can act on it.
    File(Problem),
    /// Something of a copy from the desktop app, which goes on by the code, or of an upload.
    Copy(Box<Refusal>),
    Internal(anyhow::Error),
}

/// A refusal that a program acts on by itself.
#[derive(Debug)]
pub struct Refusal {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: &'static str,
    /// When it makes sense to try the same again. `None` if that alone changes nothing.
    pub wait: Option<Duration>,
    /// Members of the answer beside these: numbers, and words of the service.
    pub more: serde_json::Map<String, serde_json::Value>,
}

impl ApiError {
    /// By which a program can tell it from others with the same status.
    pub(crate) fn code(&self) -> Option<&'static str> {
        match self {
            ApiError::BackendUnavailable(_) => Some("backend_unavailable"),
            ApiError::NotInArea => Some("not_in_area"),
            ApiError::CopyPassEnded => Some("copy_pass_ended"),
            ApiError::OtherAccount => Some("other_account"),
            ApiError::Voice(_, code) => Some(code),
            ApiError::Starting(_) => Some("starting"),
            ApiError::Absent(_) => Some("absent"),
            ApiError::Shut(_) => Some("shut"),
            ApiError::File(problem) => Some(problem.code()),
            ApiError::Copy(refusal) => Some(refusal.code),
            _ => None,
        }
    }

    /// Somebody else was faster, and what the change was made from is no more.
    pub(crate) fn changed() -> ApiError {
        ApiError::Conflict(
            "this was changed meanwhile, in another window or by somebody else, so nothing was \
             done; look at it again first"
                .into(),
        )
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(cause: anyhow::Error) -> ApiError {
        if is_deadlock(&cause) {
            tracing::warn!("a change was given up: {cause:#}");
            return ApiError::Conflict("another change got in the way; try again".into());
        }
        ApiError::Internal(cause)
    }
}

/// Whether the database ended the transaction because it and another waited
/// for each other. Nothing of it was saved.
fn is_deadlock(cause: &anyhow::Error) -> bool {
    cause
        .chain()
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>())
        .filter_map(sqlx::Error::as_database_error)
        .any(|error| error.code().as_deref() == Some("40P01"))
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let wait = match &self {
            ApiError::TooMany(wait) => Some(*wait),
            ApiError::Copy(refusal) => refusal.wait,
            _ => None,
        };
        let wait = wait.map(|wait| wait.as_secs_f64().ceil().max(1.0) as u64);
        let code = self.code();
        let mut more = serde_json::Map::new();
        let (status, message) = match self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found".into()),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden".into()),
            ApiError::Refused(message) => (StatusCode::FORBIDDEN, message),
            ApiError::NotInArea => (
                StatusCode::FORBIDDEN,
                "this is in no area that the API token was given".into(),
            ),
            ApiError::Unauthenticated | ApiError::CopyPassEnded => {
                (StatusCode::UNAUTHORIZED, "not signed in".into())
            }
            ApiError::OtherAccount => (
                StatusCode::UNAUTHORIZED,
                "somebody else is signed in now".into(),
            ),
            ApiError::Invalid(message) => (StatusCode::BAD_REQUEST, message),
            ApiError::Conflict(message) => (StatusCode::CONFLICT, message),
            ApiError::BackendUnavailable(message) => (StatusCode::CONFLICT, message.into()),
            ApiError::Voice(status, _) => (status, "the voice service cannot read this now".into()),
            ApiError::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request is too large".into(),
            ),
            ApiError::Timeout => (
                StatusCode::REQUEST_TIMEOUT,
                "the request took too long".into(),
            ),
            ApiError::TooMany(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many attempts; try again later".into(),
            ),
            ApiError::Unavailable(message)
            | ApiError::Starting(message)
            | ApiError::Absent(message)
            | ApiError::Shut(message)
            | ApiError::Busy(message) => (StatusCode::SERVICE_UNAVAILABLE, message.into()),
            ApiError::Unknown(message) => (StatusCode::BAD_GATEWAY, message.into()),
            ApiError::TooSlow(message) => (StatusCode::GATEWAY_TIMEOUT, message.into()),
            ApiError::DiskFull(message) => (StatusCode::INSUFFICIENT_STORAGE, message.into()),
            ApiError::OtherKind(message) => (StatusCode::UNSUPPORTED_MEDIA_TYPE, message.into()),
            ApiError::Full => (
                StatusCode::SERVICE_UNAVAILABLE,
                "the service is full; try again later".into(),
            ),
            ApiError::File(problem) => (problem.status(), problem.message().into()),
            ApiError::Copy(refusal) => {
                more = refusal.more;
                (refusal.status, refusal.message.into())
            }
            ApiError::Internal(cause) => {
                tracing::error!("internal error: {cause:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
            }
        };
        let wait = wait.map(|seconds| [(header::RETRY_AFTER, seconds.to_string())]);
        let mut body = serde_json::json!({ "error": message });
        if let Some(code) = code {
            body["code"] = code.into();
        }
        for (name, value) in more {
            body[name] = value;
        }
        (status, wait, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::StatusCode;

    use super::*;

    async fn render(error: ApiError) -> (StatusCode, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn errors_render_as_json() {
        for (error, status, message) in [
            (ApiError::NotFound, StatusCode::NOT_FOUND, "not found"),
            (ApiError::Forbidden, StatusCode::FORBIDDEN, "forbidden"),
            (
                ApiError::Refused("ask an admin".into()),
                StatusCode::FORBIDDEN,
                "ask an admin",
            ),
            (
                ApiError::Unauthenticated,
                StatusCode::UNAUTHORIZED,
                "not signed in",
            ),
            (
                ApiError::Invalid("bad name".into()),
                StatusCode::BAD_REQUEST,
                "bad name",
            ),
            (
                ApiError::Conflict("name taken".into()),
                StatusCode::CONFLICT,
                "name taken",
            ),
            (
                ApiError::TooLarge,
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request is too large",
            ),
            (
                ApiError::Timeout,
                StatusCode::REQUEST_TIMEOUT,
                "the request took too long",
            ),
            (
                ApiError::TooMany(Duration::from_secs(1)),
                StatusCode::TOO_MANY_REQUESTS,
                "too many attempts; try again later",
            ),
            (
                ApiError::Unavailable("the system is not connected"),
                StatusCode::SERVICE_UNAVAILABLE,
                "the system is not connected",
            ),
            (
                ApiError::Busy("too much is going on"),
                StatusCode::SERVICE_UNAVAILABLE,
                "too much is going on",
            ),
            (
                ApiError::Unknown("no sense"),
                StatusCode::BAD_GATEWAY,
                "no sense",
            ),
            (
                ApiError::TooSlow("no answer"),
                StatusCode::GATEWAY_TIMEOUT,
                "no answer",
            ),
            (
                ApiError::Full,
                StatusCode::SERVICE_UNAVAILABLE,
                "the service is full; try again later",
            ),
        ] {
            let expected = serde_json::json!({ "error": message });
            assert_eq!(render(error).await, (status, expected));
        }
    }

    #[test]
    fn retry_after_is_whole_seconds_rounded_up() {
        for (millis, expected) in [(0, "1"), (1000, "1"), (1001, "2"), (600_000, "600")] {
            let response = ApiError::TooMany(Duration::from_millis(millis)).into_response();
            assert_eq!(response.headers()[header::RETRY_AFTER], expected);
        }
        let other = ApiError::Timeout.into_response();
        assert!(!other.headers().contains_key(header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn internal_errors_do_not_reveal_their_cause() {
        let error = ApiError::Internal(anyhow::anyhow!("password authentication failed"));
        let expected = serde_json::json!({ "error": "internal error" });
        assert_eq!(
            render(error).await,
            (StatusCode::INTERNAL_SERVER_ERROR, expected)
        );
    }
}
