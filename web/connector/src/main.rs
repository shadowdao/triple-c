use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use tracing_subscriber::util::SubscriberInitExt;
use triple_c_connector::config::Config;
use triple_c_connector::link::{self, Timing};
use triple_c_connector::store::Store;

const USAGE: &str = "usage: triple-c-connector [--state-dir DIR] [--run-dir DIR] | --version";
/// It can never work as it is configured.
const HOPELESS: u8 = 2;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments == ["--version"] {
        println!("triple-c-connector {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let Some(store) = store(arguments) else {
        let _ = writeln!(std::io::stderr(), "{USAGE}");
        return ExitCode::from(HOPELESS);
    };
    let setting = std::env::var("RUST_LOG").ok();
    triple_c_connector::log(setting.as_deref(), std::io::stderr).init();
    match Config::load(&store.config()) {
        Ok(config) => match link::run(config, store, Timing::default()).await {},
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::from(HOPELESS)
        }
    }
}

/// Where the files are, or `None` if the arguments make no sense.
fn store(arguments: Vec<OsString>) -> Option<Store> {
    let mut state = PathBuf::from("/var/lib/triple-c");
    let mut run = PathBuf::from("/run/triple-c");
    let mut arguments = arguments.into_iter();
    while let Some(name) = arguments.next() {
        let directory = match name.to_str()? {
            "--state-dir" => &mut state,
            "--run-dir" => &mut run,
            _ => return None,
        };
        *directory = arguments.next()?.into();
    }
    Some(Store::new(state, run))
}
