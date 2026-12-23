//! The Triple-C multi-user web service.

use axum::routing::get;
use axum::{Json, Router};

pub mod config;
pub mod error;

/// The application: every route the service answers.
pub fn app() -> Router {
    Router::new().route("/healthz", get(healthz))
}

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}
