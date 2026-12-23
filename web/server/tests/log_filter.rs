//! That no setting makes the service log what connections to systems carry. In a test binary
//! of its own, because the `log` crate has one logger for the whole process.

use log::Level;
use tracing_subscriber::util::SubscriberInitExt;
use triple_c_web::log::subscriber;

mod common;

use common::log::Log;

/// What the log shows with `setting` of one line at each level from `target`.
fn shown(setting: Option<&str>, target: &str) -> Vec<Level> {
    let log = Log::default();
    let writer = log.clone();
    let _guard = subscriber(setting, move || writer.clone()).set_default();
    for level in Level::iter() {
        log::log!(target: target, level, "marker-{level}");
    }
    let text = log.take();
    Level::iter()
        .filter(|level| text.contains(&format!("marker-{level}")))
        .collect()
}

#[test]
fn no_setting_raises_what_carries_connections_above_warn() {
    let all: Vec<Level> = Level::iter().collect();
    let warn = [Level::Error, Level::Warn];
    for setting in [
        None,
        Some("trace"),
        Some("yamux=trace"),
        Some("yamux::connection=trace,info"),
        Some("yamux::connection::stream=debug,yamux=info,trace"),
        Some("yam=trace"),
        Some("trace,yamux::frame::io=trace"),
    ] {
        for target in [
            "yamux",
            "yamux::connection",
            "yamux::connection::stream",
            "yamux::frame::io",
        ] {
            assert_eq!(shown(setting, target), warn, "{setting:?} {target}");
        }
    }
    // They log the token of a system's agent.
    for target in ["tungstenite", "tokio_tungstenite"] {
        let module = format!("{target}::handshake");
        let settings = ["trace", "TARGET=trace", "TARGET::handshake=trace,info"];
        for setting in settings.map(|setting| setting.replace("TARGET", target)) {
            for target in [target, &module] {
                assert_eq!(shown(Some(&setting), target), warn, "{setting} {target}");
            }
        }
    }
    // It is capped, not set: less can be asked for.
    assert_eq!(shown(Some("error"), "yamux::connection"), [Level::Error]);
    assert!(shown(Some("yamux=off,trace"), "yamux::connection").is_empty());
    assert!(shown(Some("triple_c_web=debug"), "yamux::connection").is_empty());

    // Nothing else changes.
    assert_eq!(shown(None, "hyper"), all[..3]);
    assert_eq!(shown(Some("trace"), "hyper"), all);
    assert_eq!(
        shown(Some("info,triple_c_web=debug"), "triple_c_web"),
        all[..4]
    );
    assert_eq!(shown(Some("not a level=="), "triple_c_web"), all[..3]);
}
