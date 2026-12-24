//! The page in a real browser: the service and a Proxmox that is not real are
//! here, and what a person does is in `web/e2e/page`, whose `run.sh` fetches the
//! browser and starts this.

use std::process::{Command, Stdio};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::reconcile;

mod common;

use common::creation::{Site, NO_IMAGE};
use common::proxmox::FIRST;
use common::rebuild::{in_use, set_image, WORK};

/// Does what is called `name` in `tests.mjs`, which has to end well.
async fn browse(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    browse_on(&site, name).await;
    site.finish().await;
}

/// The same with a system called `box` that has work on its disk, which has to be
/// there afterwards. `before` makes the rebuild go as it should.
async fn browse_in_use(name: &'static str, before: impl AsyncFnOnce(&Site)) {
    let (site, _) = in_use(|timing| {
        timing.look = Duration::from_millis(20);
        timing.workspace = Duration::from_millis(500);
    })
    .await;
    let data = site.proxmox.volume(FIRST, "scsi1").unwrap();
    before(&site).await;
    browse_on(&site, name).await;
    assert_eq!(site.proxmox.not_kept(), [""; 0]);
    assert_eq!(site.proxmox.volume(FIRST, "scsi1").as_ref(), Some(&data));
    assert_eq!(site.proxmox.read(&data).as_deref(), Some(WORK));
    site.finish().await;
}

async fn browse_on(site: &Site, name: &'static str) {
    // Long enough for the page to show the steps, and no longer.
    site.proxmox.tasks_take(Duration::from_millis(150));
    let ann = site.setup.ann().await;
    for name in ["First", "Second"] {
        let value = json!({ "env": { "variable": name, "value": "x" } });
        let secret = json!({ "scope": "user", "name": name, "value": value });
        let reply = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    let state = site.state().clone();
    let looks = tokio::spawn(async move {
        loop {
            reconcile::once(&state).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let worker = site.worker();

    let again = site.setup.ann().await;
    let mut node = Command::new("node");
    node.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../e2e/page/tests.mjs"
    ))
    .arg(name)
    .env("SERVICE_PORT", site.setup.address.port().to_string())
    .env("SESSION", ann.token.unwrap())
    .env("NEXT_SESSION", again.token.unwrap())
    .env("ADMIN_SESSION", site.admin.token.clone().unwrap())
    // What an admin would enter for the Proxmox that is not real.
    .env("PLATFORM", site.proxmox.platform("Second").to_string())
    .stdin(Stdio::null());
    // It ends by itself after a minute at the most.
    let done = tokio::task::spawn_blocking(move || node.output()).await;
    let done = done.unwrap().expect("cannot start node");
    let said = [done.stdout, done.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(done.status.success(), "{name}:\n{said}");
    println!("{said}");

    looks.abort();
    worker.stop().await;
}

macro_rules! in_a_browser {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse(stringify!($name)).await;
        }
    )*};
}

in_a_browser! {
    a_system_from_its_creation_to_its_end
    a_deletion_needs_the_name_and_is_sent_once
    a_session_that_ends_takes_nothing_that_was_typed
    the_page_asks_no_more_than_it_has_to
    two_tabs_do_not_overwrite_each_other
    a_name_is_only_text
    a_click_that_comes_too_soon_changes_nothing
    a_click_that_comes_too_soon_changes_nothing_for_admins
    what_was_typed_stays_until_somebody_gives_it_up
    a_lost_answer_is_not_taken_for_a_no
    a_system_that_is_shut_out_or_lost_gets_honest_advice
    a_page_that_is_old_or_incomplete_says_so
    an_admin_is_told_what_needs_a_look
    an_admin_adds_a_platform_and_opens_it
    a_platform_keeps_what_an_admin_does_not_change
    closing_and_deleting_a_platform_ask_first
    an_admin_sees_what_a_platform_has_and_needs
    an_admin_says_what_users_may_have
    an_admin_stops_deletes_and_forgets_systems
    who_is_no_admin_is_told_so
    the_admin_page_asks_no_more_than_it_has_to
    a_platform_with_a_range_is_made_as_it_was_entered
    each_field_of_a_platform_can_be_changed
    the_buttons_of_a_platform_do_not_stand_in_the_way_of_its_form
    a_token_that_was_not_taken_is_not_forgotten
    what_is_shown_after_saving_is_what_was_saved
    a_change_during_a_check_is_checked_too
    the_form_asks_before_it_opens_a_platform_or_blocks_nothing
}

/// The same with programs on the systems that wait for a sign-in to be finished.
async fn browse_with_programs(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Fake</title>\
                <p>Signed in &lt;img src=x onerror=alert(1)&gt;";
    site.setup.fake.listen(false, 8250, page);
    site.setup.fake.listen(false, 8300, "garbage\r\n\r\n");
    let refusal = "HTTP/1.1 400 Bad Request\r\n\r\nInvalid state parameter";
    site.setup.fake.listen(true, 41369, refusal);
    browse_on(&site, name).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_address_that_is_brought_waits_for_a_click() {
    browse_with_programs("an_address_that_is_brought_waits_for_a_click").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_address_that_leads_nowhere_is_not_sent() {
    browse_with_programs("an_address_that_leads_nowhere_is_not_sent").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sign_in_is_finished_where_the_program_runs() {
    browse_with_programs("a_sign_in_is_finished_where_the_program_runs").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_rebuild_keeps_the_files_and_lets_a_system_back_in() {
    browse_in_use(
        "a_rebuild_keeps_the_files_and_lets_a_system_back_in",
        async |_| {},
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_rebuild_that_goes_back_says_so() {
    browse_in_use("a_rebuild_that_goes_back_says_so", async |site| {
        set_image(site, &format!("registry.example.com/{NO_IMAGE}:1")).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_snapshot_keeps_a_system_from_being_rebuilt() {
    browse_in_use(
        "a_snapshot_keeps_a_system_from_being_rebuilt",
        async |site| site.proxmox.take_snapshot(FIRST, "before"),
    )
    .await;
}
