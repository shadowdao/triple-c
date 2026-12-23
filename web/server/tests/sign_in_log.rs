//! How loudly a refused sign-in is logged. In a test binary of its own, which
//! has the whole process's log to itself.

use std::io;
use std::sync::{Arc, Mutex};

use tracing::Level;

mod common;

use common::provider::{Fault, Provider};
use common::sign_in::{service, Browser};

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// The warnings since the last call.
    fn warnings(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        let text = String::from_utf8(bytes).unwrap();
        let warnings = text.lines().filter(|line| line.contains(" WARN "));
        warnings.map(str::to_owned).collect()
    }
}

#[tokio::test]
async fn strangers_cannot_drown_a_wrong_client_secret() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(Level::INFO)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;

    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    let callback = browser.start(&provider, "/auth/sign-in").await;
    let (_, state) = callback.split_once('&').unwrap();
    browser
        .get(&format!("/auth/callback?code=made-up&{state}"))
        .await;
    assert_eq!(log.warnings(), Vec::<String>::new());

    let wrong = [("TCW_OIDC_CLIENT_SECRET", "not-the-secret")];
    Browser::new(&service(&pool, &provider, &wrong))
        .sign_in(&provider)
        .await;
    let warnings = log.warnings();
    assert!(
        warnings.iter().any(|line| line.contains("invalid_client")),
        "{warnings:?}"
    );

    provider.behaviour().fault = Some(("token", Fault::Error));
    Browser::new(&service(&pool, &provider, &[]))
        .sign_in(&provider)
        .await;
    let warnings = log.warnings();
    assert!(
        warnings.iter().any(|line| line.contains("sign-in refused")),
        "{warnings:?}"
    );

    common::drop_test_db(pool).await;
}
