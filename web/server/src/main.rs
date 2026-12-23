use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use triple_c_web::auth::session;
use triple_c_web::config::Config;
use triple_c_web::crypto::{self, Sealer};
use triple_c_web::{activity, db, AppState};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long activity entries are kept.
const ACTIVITY_KEPT: Duration = Duration::from_secs(365 * 24 * 60 * 60);

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt::init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let config = Config::from_os_vars(|name| std::env::var_os(name))?;
    let pool = db::connect(&config.database_url)
        .await
        .map_err(|e| format!("{e:#}"))?;
    crypto::check_key(&pool, &Sealer::new(&config.master_key))
        .await
        .map_err(|e| format!("{e:#}"))?;
    tokio::spawn(prune_daily(pool.clone()));
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", config.listen))?;
    tracing::info!("listening on {}", config.listen);
    let state = AppState {
        pool,
        config: Arc::new(config),
    };
    axum::serve(listener, triple_c_web::app(state))
        .await
        .map_err(|e| format!("server stopped: {e}"))
}

/// Prunes the activity log and expired sessions at start, then once a day.
/// A failure is logged and tried again the next day.
async fn prune_daily(pool: PgPool) {
    let mut every_day = tokio::time::interval(DAY);
    loop {
        every_day.tick().await;
        match activity::prune(&pool, ACTIVITY_KEPT).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} old activity entries"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match session::prune(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} expired sessions"),
            Err(e) => tracing::error!("{e:#}"),
        }
    }
}
