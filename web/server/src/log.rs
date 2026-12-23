//! What the service logs.

use tracing::level_filters::LevelFilter;
use tracing::Subscriber;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

/// yamux carries the terminals, and at `trace` it logs what is in them.
const YAMUX: &str = "yamux";
const YAMUX_MOST: LevelFilter = LevelFilter::WARN;

/// The service's log, written to `writer`. `setting` is `RUST_LOG`: levels by
/// target, such as `info,triple_c_web=debug`, or `info` if there is none.
/// Whatever it says, yamux logs nothing below `warn`.
pub fn subscriber<W>(setting: Option<&str>, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::TRACE)
        .with_writer(writer)
        .finish()
        .with(targets(setting))
}

fn targets(setting: Option<&str>) -> Targets {
    let asked = match setting.map(str::parse::<Targets>) {
        None => Targets::new().with_default(LevelFilter::INFO),
        Some(Ok(targets)) => targets,
        Some(Err(error)) => {
            eprintln!("RUST_LOG is ignored: {error}");
            Targets::new().with_default(LevelFilter::INFO)
        }
    };
    // What yamux as a whole would get, by its own name or a shorter one.
    let yamux = [tracing::Level::WARN, tracing::Level::ERROR]
        .into_iter()
        .find(|level| asked.would_enable(YAMUX, level))
        .map_or(LevelFilter::OFF, LevelFilter::from_level);
    // Its modules can be named too, and the longest name counts.
    let capped = asked.iter().map(|(target, level)| {
        let is_yamux = target.starts_with(YAMUX);
        (
            target,
            if is_yamux {
                level.min(YAMUX_MOST)
            } else {
                level
            },
        )
    });
    Targets::new()
        .with_default(asked.default_level().unwrap_or(LevelFilter::OFF))
        .with_targets(capped)
        .with_target(YAMUX, yamux)
}
