//! The browser extension with the service itself, and not with a stand-in as in
//! its own tests. `web/extension/tests/run.sh` fetches the browsers, makes the
//! packages and starts this.

use std::time::Duration;

mod common;

use common::browser::{in_browser, programs};
use common::creation::Site;

/// `EXTENSION_DIR` is the directory that `run.sh` was given.
async fn bring_a_sign_in(browser: &str) {
    let directory = std::env::var("EXTENSION_DIR").expect("run web/extension/tests/run.sh");
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    programs(&site);
    let script = "extension/tests/service.mjs";
    in_browser(&site, script, &[&directory, browser]).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/extension/tests/run.sh"]
async fn chromium_brings_a_sign_in_to_the_service() {
    bring_a_sign_in("chromium").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/extension/tests/run.sh"]
async fn firefox_brings_a_sign_in_to_the_service() {
    bring_a_sign_in("firefox").await;
}
