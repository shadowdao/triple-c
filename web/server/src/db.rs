//! The database pool and its migrations.

use std::str::FromStr;

use anyhow::{anyhow, bail, Context, Result};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;

/// All are opened at the start and kept. Opening one gives its thread away some 800 times,
/// for the password, and waits each time until everything else that is ready has run. That is 2
/// seconds if somebody keeps all processors busy, for whoever asked for something then.
const CONNECTIONS: u32 = 5;

/// Connects to the database at `url` and brings its schema up to date.
///
/// The URL carries a password, so no error from here quotes it.
pub async fn connect(url: &str) -> Result<PgPool> {
    // An unencoded `/`, `?` or `#` in a password ends the host part early, and
    // the rest of the password would then be quoted as a database name, or
    // logged by sqlx as an unknown parameter.
    // This also refuses a legitimate `@` in a query value, on purpose: write it as `%40`.
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    if let Some(end) = after_scheme.find(['/', '?', '#']) {
        if after_scheme[end..].contains('@') {
            bail!("the database URL has '@' after the host; percent-encode special characters");
        }
    }
    // The parser's error is dropped: it may quote part of the URL.
    let options = PgConnectOptions::from_str(url)
        .map_err(|_| anyhow!("the database URL is not a valid PostgreSQL URL"))?;
    let pool = PgPoolOptions::new()
        .max_connections(CONNECTIONS)
        .min_connections(CONNECTIONS)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(options)
        .await
        .context("cannot connect to the database")?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .context("cannot migrate the database")?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    const PASSWORD: &str = "s3cret-db-password";

    async fn error(url: &str) -> String {
        let error = super::connect(url).await.expect_err("should not connect");
        format!("{error:#} {error:?}")
    }

    #[tokio::test]
    async fn failures_do_not_quote_the_password() {
        for (url, message) in [
            (
                format!("postgres://tcw:{PASSWORD}@127.0.0.1:99999/tcw"),
                "not a valid",
            ),
            (
                format!("postgres://tcw:1/{PASSWORD}@127.0.0.1/tcw"),
                "percent-encode",
            ),
            (
                format!("postgres://tcw:1?{PASSWORD}@127.0.0.1/tcw"),
                "percent-encode",
            ),
            (
                format!("postgres://tcw:1#{PASSWORD}@127.0.0.1/tcw"),
                "percent-encode",
            ),
        ] {
            let error = error(&url).await;
            assert!(error.contains(message), "{error}");
            assert!(!error.contains(PASSWORD), "{error}");
        }
    }
}
