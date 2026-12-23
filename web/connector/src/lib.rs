//! The connector: it runs on a system, dials out to the Triple-C web service,
//! and joins what the service opens on that connection to the agent on the
//! system's loopback address.
//!
//! The network between the two can do anything, and the service may be away
//! for days. So whatever happens after the start, the connector tries again.

use tracing::level_filters::LevelFilter;
use tracing::Subscriber;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

pub mod backoff;
pub mod config;
pub mod join;
pub mod link;
pub mod store;
pub mod tls;

/// The connector's log, written to `writer`. `setting` is `RUST_LOG`: one level
/// for the connector's own messages, or `info` if it is none.
///
/// Everything else logs nothing below `warn`, whatever the setting: at `trace`,
/// the WebSocket library logs the credential and yamux what is in the streams.
pub fn log<W>(setting: Option<&str>, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let level = setting.and_then(|setting| setting.parse().ok());
    let own = level.unwrap_or(LevelFilter::INFO);
    let targets = Targets::new()
        .with_target("triple_c_connector", own)
        .with_default(own.min(LevelFilter::WARN));
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::TRACE)
        .with_ansi(false)
        .with_writer(writer)
        // It would say so on standard error, and panic if that is gone.
        .log_internal_errors(false)
        .finish()
        .with(targets)
}
