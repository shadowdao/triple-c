//! The Triple-C multi-user web service.

use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use sqlx::PgPool;

pub mod activity;
pub mod auth;
pub mod config;
pub mod crypto;
pub mod db;
pub mod error;
pub mod routes;
pub mod users;

/// What every handler can reach.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<config::Config>,
    pub provider: Arc<auth::oidc::Provider>,
}

impl AppState {
    pub fn new(pool: PgPool, config: config::Config) -> Result<AppState> {
        Ok(AppState {
            pool,
            provider: Arc::new(auth::oidc::Provider::new(&config.oidc)?),
            config: Arc::new(config),
        })
    }
}

/// The application: the routes of [`routes::table`] and nothing else.
pub fn app(state: AppState) -> Router {
    routes::router(state)
}
