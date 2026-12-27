//! What a terminal whose backend is on AWS asks for its credentials, as programs ask for those
//! of a container on AWS.

use axum::extract::State;
use axum::Json;
use serde::Serialize;

use crate::auth::TerminalOnAws;
use crate::bedrock;
use crate::error::ApiError;
use crate::AppState;

pub(super) const PATH: &str = "/aws-credentials";

/// The command that Claude Code runs looks at how it begins and ends, so the order counts.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Given {
    access_key_id: String,
    secret_access_key: String,
    /// For programs of AWS.
    token: String,
    /// The same for Claude Code.
    session_token: String,
    expiration: String,
}

pub(super) async fn credentials(
    State(state): State<AppState>,
    terminal: TerminalOnAws,
) -> Result<Json<Given>, ApiError> {
    let session = bedrock::for_terminal(&state, terminal).await?;
    Ok(Json(Given {
        access_key_id: session.id.clone(),
        secret_access_key: session.secret.to_string(),
        token: session.token.to_string(),
        session_token: session.token.to_string(),
        expiration: session.ends.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    }))
}
