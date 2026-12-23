//! How loudly a refused sign-in is logged. In a test binary of its own, which
//! has the whole process's log to itself.

use tracing::Level;

mod common;

use common::log::Log;
use common::provider::{Fault, Provider};
use common::sign_in::{service, Browser};

/// The warnings since the last call.
fn new_warnings(log: &Log) -> Vec<String> {
    let text = log.take();
    let warnings = text.lines().filter(|line| line.contains(" WARN "));
    warnings.map(str::to_owned).collect()
}

#[tokio::test]
async fn strangers_cannot_drown_a_wrong_client_secret() {
    let log = Log::capture(Level::INFO);
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;

    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    let callback = browser.start(&provider, "/auth/sign-in").await;
    let (_, state) = callback.split_once('&').unwrap();
    browser
        .get(&format!("/auth/callback?code=made-up&{state}"))
        .await;
    assert_eq!(new_warnings(&log), Vec::<String>::new());

    let wrong = [("TCW_OIDC_CLIENT_SECRET", "not-the-secret")];
    Browser::new(&service(&pool, &provider, &wrong))
        .sign_in(&provider)
        .await;
    let warnings = new_warnings(&log);
    assert!(
        warnings.iter().any(|line| line.contains("invalid_client")),
        "{warnings:?}"
    );

    provider.behaviour().fault = Some(("token", Fault::Error));
    Browser::new(&service(&pool, &provider, &[]))
        .sign_in(&provider)
        .await;
    let warnings = new_warnings(&log);
    assert!(
        warnings.iter().any(|line| line.contains("sign-in refused")),
        "{warnings:?}"
    );

    common::drop_test_db(pool).await;
}
