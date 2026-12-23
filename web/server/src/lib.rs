//! The Triple-C multi-user web service.

use std::sync::Arc;
use std::time::Duration;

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
pub mod secrets;
pub mod serve;
pub mod teams;
pub mod users;

/// How long a request's body may take to arrive.
const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// What every handler can reach.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<config::Config>,
    pub provider: Arc<auth::oidc::Provider>,
    pub secrets: secrets::DbSecretStore,
    /// [`BODY_TIMEOUT`], except in tests.
    pub body_timeout: Duration,
}

impl AppState {
    pub fn new(pool: PgPool, config: config::Config) -> Result<AppState> {
        let sealer = crypto::Sealer::new(&config.master_key);
        Ok(AppState {
            secrets: secrets::DbSecretStore::new(pool.clone(), sealer),
            pool,
            provider: Arc::new(auth::oidc::Provider::new(&config.oidc)?),
            config: Arc::new(config),
            body_timeout: BODY_TIMEOUT,
        })
    }
}

/// The application: the routes of [`routes::table`] and nothing else.
pub fn app(state: AppState) -> Router {
    routes::router(state)
}
