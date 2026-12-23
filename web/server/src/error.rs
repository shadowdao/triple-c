//! The error every API handler returns.
//!
//! An `Internal` cause is logged, so it must never be built from a secret value.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

#[derive(Debug)]
pub enum ApiError {
    NotFound,
    Forbidden,
    Unauthenticated,
    Invalid(String),
    Conflict(String),
    TooLarge,
    Timeout,
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(cause: anyhow::Error) -> ApiError {
        ApiError::Internal(cause)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found".into()),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden".into()),
            ApiError::Unauthenticated => (StatusCode::UNAUTHORIZED, "not signed in".into()),
            ApiError::Invalid(message) => (StatusCode::BAD_REQUEST, message),
            ApiError::Conflict(message) => (StatusCode::CONFLICT, message),
            ApiError::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request is too large".into(),
            ),
            ApiError::Timeout => (
                StatusCode::REQUEST_TIMEOUT,
                "the request took too long".into(),
            ),
            ApiError::Internal(cause) => {
                tracing::error!("internal error: {cause:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
            }
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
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
        ] {
            let expected = serde_json::json!({ "error": message });
            assert_eq!(render(error).await, (status, expected));
        }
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
