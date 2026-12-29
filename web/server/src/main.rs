use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tracing_subscriber::util::SubscriberInitExt;
use triple_c_web::auth::{session, terminal};
use triple_c_web::config::{self, Config};
use triple_c_web::crypto::{self, Sealer};
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::{leftover, MachineWork};
use triple_c_web::{
    activity, db, hosts, jobs, log, moves, notes, platforms, ports, push, reconcile, reports,
    routes, serve, updates, AppState,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long running requests have to finish when the service is stopped.
const GRACE: Duration = Duration::from_secs(10);
/// How long the WebSockets have that opened while the service was stopping, once
/// the running requests are done. With `GRACE` and what
/// `AppState::close` takes, this must stay below the
/// `stop_grace_period` of 15 seconds.
const LAST_SOCKETS: Duration = Duration::from_secs(1);
/// How long a client has to send the headers of a request.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the log says how many sign-ins and machines were turned away.
const REPORT_EVERY: Duration = Duration::from_secs(60);
/// How long activity entries are kept.
const ACTIVITY_KEPT: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// How long finished jobs are kept.
const JOBS_KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[tokio::main]
async fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let result = match (arguments.next(), arguments.next()) {
        (None, _) => {
            let setting = std::env::var("RUST_LOG").ok();
            log::subscriber(setting.as_deref(), std::io::stdout).init();
            run().await.inspect_err(|e| tracing::error!("{e}"))
        }
        (Some(argument), None) if argument == "--health" => {
            check_health().await.inspect_err(|e| eprintln!("{e}"))
        }
        (Some(argument), None) if argument == "wake-helper" => {
            let setting = std::env::var("RUST_LOG").ok();
            log::subscriber(setting.as_deref(), std::io::stdout).init();
            help_waking().await.inspect_err(|e| tracing::error!("{e}"))
        }
        _ => Err("usage: triple-c-web [--health | wake-helper]".to_string())
            .inspect_err(|e| eprintln!("{e}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// What the container's `HEALTHCHECK` runs.
async fn check_health() -> Result<(), String> {
    let listen = config::listen_address(|name| std::env::var(name).ok())?;
    serve::health(listen).await
}

/// What the container of `compose.wake.example.yml` runs. It knows nothing of the service, and
/// needs none of its settings.
#[cfg(unix)]
async fn help_waking() -> Result<(), String> {
    let stop = serve::stop_signal().map_err(|e| format!("cannot handle signals: {e}"))?;
    let settings =
        triple_c_web::wake::helper::Settings::from_vars(|name| std::env::var(name).ok())?;
    triple_c_web::wake::helper::run(settings, stop).await
}

#[cfg(not(unix))]
async fn help_waking() -> Result<(), String> {
    Err("it needs Unix sockets".into())
}

async fn run() -> Result<(), String> {
    // Before anything that can take long: as a container's first process,
    // this one would otherwise ignore `docker stop` until it is killed.
    let signal = || serve::stop_signal().map_err(|e| format!("cannot handle signals: {e}"));
    let (stop, stop_while_starting) = (signal()?, signal()?);
    let (listener, state) = tokio::select! {
        started = start() => started?,
        () = stop_while_starting => return Ok(()),
    };
    tokio::spawn(routes::report_turned_away(
        state.turned_away.clone(),
        REPORT_EVERY,
    ));
    tokio::spawn(routes::report_refused_connections(
        state.refused_connections.clone(),
        REPORT_EVERY,
    ));
    tokio::spawn(reconcile::run(state.clone(), state.stopping.clone()));
    tokio::spawn(reports::run(state.clone(), state.stopping.clone()));
    tokio::spawn(push::run(state.clone(), state.stopping.clone()));
    tokio::spawn(updates::look::run(state.clone(), state.stopping.clone()));
    tokio::spawn(updates::due::run(state.clone(), state.stopping.clone()));
    tokio::spawn(updates::door::run(state.clone(), state.stopping.clone()));
    tokio::spawn(moves::run(state.clone(), state.stopping.clone()));
    let app = triple_c_web::app(state.clone());
    let jobs = tokio::spawn(jobs::work(
        state.pool.clone(),
        Arc::new(MachineWork(state.clone())),
        state.wake_jobs.clone(),
        JobTiming::default(),
        state.stopping.clone(),
    ));
    let clean_up = tokio::spawn(leftover::run(state.clone()));
    let both = tokio::spawn(async {
        let _ = tokio::join!(jobs, clean_up);
    });
    let limits = serve::Limits {
        trusted: state.config.trusted_proxies.clone(),
        full: state.hub.full(),
        known: hosts::known(&state),
        ..HEADER_TIMEOUT.into()
    };
    let closing = state.close(both);
    serve::serve(listener, app, stop, closing, limits, GRACE).await;
    let _ = tokio::time::timeout(LAST_SOCKETS, state.sockets.wait()).await;
    Ok(())
}

async fn start() -> Result<(TcpListener, AppState), String> {
    let config = Config::from_os_vars(|name| std::env::var_os(name))?;
    let pool = db::connect(&config.database_url)
        .await
        .map_err(|e| format!("{e:#}"))?;
    crypto::check_key(&pool, &Sealer::new(&config.master_key))
        .await
        .map_err(|e| format!("{e:#}"))?;
    let installation = platforms::installation(&pool)
        .await
        .map_err(|e| format!("{e:#}"))?;
    tokio::spawn(prune_daily(pool.clone(), config.session_max_age));
    let listen = config.listen;
    let mut state = AppState::new(pool, config).map_err(|e| format!("{e:#}"))?;
    state.installation = installation;
    // Now, so that a wrong key is no surprise later.
    let key = state.push.sender(&state.pool, &state.sealer).await;
    key.map_err(|e| format!("{e:#}"))?;
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    tracing::info!("listening on {listen}");
    Ok((listener, state))
}

/// Prunes the activity log, finished jobs, expired sessions, unused
/// devices, unfinished sign-ins, unused codes for ports, old moves, and what is old of notes and terminals' credentials at start, then once a day. A failure is logged and tried again the
/// next day.
async fn prune_daily(pool: PgPool, session_max_age: TimeDelta) {
    let mut every_day = tokio::time::interval(DAY);
    loop {
        every_day.tick().await;
        match activity::prune(&pool, ACTIVITY_KEPT).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} old activity entries"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match jobs::prune(&pool, JOBS_KEPT).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} finished jobs"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match session::prune(&pool, session_max_age, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} expired sessions"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match push::devices::prune(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} devices that nobody used for long"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match routes::prune_sign_ins(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} unfinished sign-ins"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match notes::prune(&pool, Utc::now()).await {
            Ok((0, 0)) => {}
            Ok((versions, deleted)) => tracing::info!(
                "removed {versions} old versions of notes and {deleted} deleted notes"
            ),
            Err(e) => tracing::error!("{e:#}"),
        }
        match ports::prune(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} unused codes for ports"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match moves::prune(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} old moves and unused codes for them"),
            Err(e) => tracing::error!("{e:#}"),
        }
        match terminal::prune(&pool, Utc::now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!("removed {removed} old credentials of terminals"),
            Err(e) => tracing::error!("{e:#}"),
        }
    }
}
