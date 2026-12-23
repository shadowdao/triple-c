use std::process::ExitCode;

use triple_c_web::config::Config;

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
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", config.listen))?;
    tracing::info!("listening on {}", config.listen);
    axum::serve(listener, triple_c_web::app())
        .await
        .map_err(|e| format!("server stopped: {e}"))
}
