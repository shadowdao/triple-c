//! The page in a real browser: the service and a Proxmox that is not real are
//! here, and what a person does is in `web/e2e/page`, whose `run.sh` fetches the
//! browser and starts this.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::machines::MachineTiming;
use triple_c_web::moves;
use triple_c_web::routes::router;
use triple_c_web::systems::SystemId;
use triple_c_web::voice::own::Own;
use triple_c_web::voice::speak::{Clients, SpeakTiming};
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::aws::{self, Aws};
use common::browser::{at_ports, in_browser, in_browser_at_aws, programs, with_files};
use common::calls::{says, Voice};
use common::cloud::Cloud;
use common::creation::{Site, NO_IMAGE};
use common::ec2::{self, FakeEc2, ACCOUNT, LONG, REGION};
use common::elevenlabs::{self, ElevenLabs};
use common::kit::Stage;
use common::machine::until;
use common::mover::Mover;
use common::notes::{add_team, add_team_note, id_of, Agent};
use common::provider::Provider;
use common::proxmox::{FIRST, STORAGE};
use common::rebuild::{in_use, set_image, WORK};
use common::restore::{both, bytes, write, DISKS, SINCE, THEN};
use common::snapshots::{failed, goes_back, taken};
use common::stt::Stt;
use common::terminals::ANY;
use common::tts::Tts;
use common::updates::{plays, quick, Doors};
use triple_c_web::updates::look;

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
        timing.workspace = Duration::from_secs(3);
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
    in_browser(site, "e2e/page/tests.mjs", &[name]).await;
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
    without_a_helper_the_page_says_that_waking_is_not_set_up
    a_neighbour_cannot_ask_with_the_session
    a_page_is_offered_and_opened_by_a_press
    only_pages_are_offered_and_said_as_they_are
    an_address_of_the_system_itself_leads_to_its_ports
    a_flood_of_pages_is_a_few_offers
    a_press_that_comes_too_soon_opens_no_page
    a_press_that_comes_too_soon_answers_no_offer
    what_a_terminal_only_prints_is_no_sequence
    an_offer_with_the_focus_stays_and_gives_it_back
    an_offer_belongs_to_its_terminal
    no_more_is_read_or_kept_of_offers_than_needed
    a_link_to_a_sign_in_in_a_terminal_is_offered
    each_page_that_is_attached_offers_it_once
    a_system_from_its_creation_to_its_end
    a_deletion_needs_the_name_and_is_sent_once
    a_session_that_ends_ends_the_questions_about_emergencies
    a_session_that_ends_takes_nothing_that_was_typed
    the_page_asks_no_more_than_it_has_to
    two_tabs_do_not_overwrite_each_other
    a_name_is_only_text
    a_click_that_comes_too_soon_changes_nothing
    a_run_of_quick_clicks_answers_no_question
    a_run_of_quick_clicks_starts_nothing
    what_is_said_about_a_click_goes_by_itself
    a_click_that_comes_too_soon_changes_nothing_for_admins
    a_click_from_another_window_counts_if_the_mouse_was_here
    what_was_typed_stays_until_somebody_gives_it_up
    a_lost_answer_is_not_taken_for_a_no
    a_system_that_is_shut_out_or_lost_gets_honest_advice
    a_page_that_is_old_or_incomplete_says_so
    an_admin_is_told_what_needs_a_look
    an_admin_adds_a_platform_and_opens_it
    a_platform_keeps_what_an_admin_does_not_change
    closing_and_deleting_a_platform_ask_first
    an_admin_sees_what_a_platform_has_and_needs
    an_admin_acknowledges_a_warning
    an_admin_says_what_users_may_have
    the_number_of_snapshots_is_set_without_a_mouse_on_a_small_screen
    an_admin_stops_deletes_and_forgets_systems
    the_page_says_what_a_snapshot_is_not
    only_the_newest_can_be_gone_back_to
    at_the_limit_the_page_says_so
    a_broken_one_can_only_be_deleted
    loading_anew_in_the_middle_shows_the_step
    a_system_with_snapshots_says_what_becomes_of_them
    an_admin_is_told_of_a_lock_that_was_left
    who_is_no_admin_is_told_so
    the_admin_page_asks_no_more_than_it_has_to
    a_platform_with_a_range_is_made_as_it_was_entered
    each_field_of_a_platform_can_be_changed
    the_buttons_of_a_platform_do_not_stand_in_the_way_of_its_form
    a_token_that_was_not_taken_is_not_forgotten
    what_is_shown_after_saving_is_what_was_saved
    a_change_during_a_check_is_checked_too
    the_form_asks_before_it_opens_a_platform_or_blocks_nothing
    a_bedrock_backend_of_ones_own_is_added_and_changed
    a_shared_bedrock_backend_has_a_key_or_a_role
    somebody_new_to_bedrock_is_told_what_to_do_in_aws
    the_page_and_the_service_give_the_same_rights
    only_these_backends_are_allowed
    who_may_not_use_a_backend_is_told
    a_bedrock_form_is_not_left_without_a_question
    a_bedrock_secret_leads_to_a_backend
    a_secret_is_typed_where_no_browser_keeps_it
    the_menu_for_admins_fits_a_small_screen
    an_admin_sets_and_enforces_settings
    own_settings_say_where_each_value_comes_from
    a_systems_page_does_not_move_when_its_settings_come
    a_setting_is_saved_when_it_is_changed
    a_choice_that_is_not_saved_goes_back_and_text_stays
    saves_of_settings_go_one_after_the_other
    a_setting_that_was_changed_elsewhere_is_not_overwritten
    settings_are_saved_before_somebody_leaves
    keys_in_a_list_save_only_the_last_one
    settings_follow_what_an_admin_decides_meanwhile
    settings_that_save_themselves_fit_a_small_screen
    two_changes_of_which_one_is_refused_are_told_apart
    what_was_refused_once_can_be_tried_again
    what_is_entered_goes_only_to_the_account_it_was_entered_in
    a_new_terminal_waits_for_a_setting_that_is_being_saved
    the_way_back_is_no_longer_after_settings_were_saved
    somebody_who_leaves_goes_where_they_wanted_last
    the_question_about_leaving_is_over_once_all_is_saved
    nobody_waits_long_to_leave_after_many_changes
    what_is_not_saved_yet_stays_whatever_else_happens
    the_secrets_of_a_system_are_shown_anew_after_its_settings_were_saved
    a_permission_mode_is_chosen_for_one_terminal
    an_api_token_is_made_shown_once_and_revoked
    an_api_token_is_made_once_whatever_becomes_of_the_answer
    the_list_of_api_tokens_says_how_long_each_works
    a_request_that_is_sent_again_makes_no_second_api_token
    an_api_token_that_is_made_after_its_form_was_left_is_in_the_list
    the_overview_does_not_move_under_a_pointer
    a_press_opens_what_was_under_it_or_nothing
    only_what_is_new_and_needs_somebody_is_read_out
    an_overview_that_cannot_be_had_says_so
    the_overview_fits_and_is_only_text
    a_terminal_that_nobody_looks_at_stays_unseen
    a_variable_is_added_seen_changed_and_deleted
    credentials_of_each_kind_are_entered_and_kept
    a_hidden_value_is_typed_where_no_browser_keeps_it
    signing_out_in_one_tab_empties_what_is_hidden_in_the_others
    pasted_lines_are_shown_as_they_are_understood
    several_variables_are_pasted_and_none_is_lost_without_a_word
    a_variable_that_somebody_else_changed_is_not_overwritten
    systems_say_what_they_are_given_and_lead_to_the_variables
    variables_fit_a_small_screen_and_are_only_text
    an_ssh_key_is_made_let_in_changed_replaced_and_deleted
    a_private_key_is_in_the_page_only_until_it_is_sent
    a_private_key_that_was_taken_out_does_not_come_back
    a_file_that_nobody_wants_any_more_lands_in_no_field
    ssh_keys_fit_a_small_screen_and_are_only_text
    notifications_are_turned_on_tried_changed_and_turned_off
    the_menu_of_the_account_says_nothing_of_ones_rights
    signing_out_ends_the_notifications_of_a_browser
    a_browser_that_cannot_be_told_is_said_why
    a_browser_that_the_service_does_not_know_gives_up_its_address
    a_middle_click_in_a_moving_overview_opens_no_other_tab
    a_press_in_a_list_of_terminals_is_for_the_one_that_was_under_it
    a_terminal_of_claude_is_ended_from_the_overview
    a_shell_is_ended_from_its_system
    no_terminal_is_ended_without_a_yes
    a_terminal_that_is_over_already_counts_as_ended
    a_terminal_that_could_not_be_ended_stays
    an_end_whose_answer_comes_too_late_is_not_said_to_have_failed
    terminals_of_the_same_name_are_told_apart_by_their_system
    only_the_terminal_that_was_pressed_is_ended
    terminals_are_ended_by_keyboard
    the_buttons_that_end_terminals_fit_every_screen
    ending_the_set_up_says_what_that_means
    a_new_terminal_gets_the_tab_that_was_opened_for_it
    without_tabs_a_terminal_is_shown_in_the_page
    a_tab_comes_back_to_its_terminal_after_signing_in
    an_answer_from_before_the_sign_in_does_not_leave_the_page_signed_out
    a_terminal_of_a_system_that_is_away_gets_its_name_later
    a_system_that_is_starting_is_asked_seldom_and_not_for_ever
    a_passing_failure_does_not_end_the_wait_for_a_start
    trying_again_leaves_the_focus_where_something_is
    a_tab_asks_for_its_name_again_when_somebody_comes_to_it
    a_wrong_address_is_said_also_after_an_answer_that_said_nothing
    a_tab_with_a_terminal_asks_only_while_somebody_is_there
    a_box_to_write_in_is_there_only_for_claude
    shift_enter_makes_a_line_in_a_terminal_of_claude
    a_finger_scrolls_a_terminal_as_the_wheel_does
    the_keys_under_a_terminal_send_what_a_keyboard_would
    a_terminal_on_a_phone_keeps_enough_lines
    a_menu_is_worked_with_the_keys_on_a_phone
    a_word_from_a_phone_is_sent_once_and_only_to_its_terminal
    a_swipe_ends_with_what_somebody_does_next
    what_is_copied_in_a_terminal_is_in_the_clipboard
    enter_makes_a_line_and_only_ctrl_enter_sends
    the_box_empties_only_when_a_message_was_sent_or_put
    the_box_is_there_on_the_next_page
    who_is_faster_than_the_preferences_has_chosen
    what_is_written_is_not_lost_by_leaving
    keys_lead_from_the_terminal_to_the_box_and_back
    spell_check_follows_the_setting
    the_box_leaves_room_for_the_terminal
    a_pasted_picture_gets_into_the_message
    text_wins_over_a_picture
    a_large_picture_gets_small_and_a_photo_loses_where_it_was_taken
    what_is_no_picture_or_one_too_many_is_refused
    a_picture_that_did_not_arrive_is_tried_again_or_removed
    without_dictation_there_is_no_button
    it_is_off_until_somebody_switches_it_on
    done_needs_you_and_failed_are_said_once
    a_voice_that_never_begins_is_given_up
    news_wait_until_another_tab_has_read
    one_tab_speaks
    signing_out_or_leaving_the_page_is_a_stop
    what_comes_while_a_voice_is_tried_is_said_after_it
    without_locks_the_tab_in_front_speaks
    a_browser_that_keeps_nothing_is_not_switched_on
    one_device_speaks
    stop_is_at_once
    stopped_before_there_are_voices_it_stays_silent
    after_loading_again_it_asks_for_a_press
    the_answer_is_read_in_pieces
    a_tab_that_sleeps_loses_the_lock
    there_is_no_speed_and_no_voice_for_a_terminal
    voices_that_are_not_of_the_device_are_not_offered
    without_voices_the_page_says_so
    reading_aloud_works_by_keys_and_says_how_it_is
    the_part_about_reading_aloud_fits
    switching_it_off_for_everybody_makes_it_silent
    a_project_is_copied_in_with_a_line_that_is_shown_once
    the_line_of_a_copy_is_gone_when_its_page_is_left
    a_code_that_is_not_used_ends_and_is_not_shown_any_longer
    a_copy_that_is_in_the_way_is_said_and_can_be_ended
    getting_a_code_that_does_not_work_is_said
    a_code_that_cannot_be_had_after_a_copy_was_ended_is_said_rightly
    a_line_goes_with_the_session_of_whoever_asked_for_it
    copies_of_a_system_that_is_away_are_still_looked_at
    a_copy_that_is_over_can_be_hidden
    each_state_of_a_copy_is_said_in_words
    files_of_a_project_that_come_with_a_copy_are_said_in_words
    cancelling_and_taking_back_ask_first_and_say_what_goes
    what_a_copy_has_brought_is_listed_as_text
    copies_are_looked_at_gently
}

/// The same with systems that have these conversations.
async fn browse_with_conversations(name: &'static str) {
    browse_with_conversations_and(name, &[]).await;
}

async fn browse_with_conversations_and(name: &'static str, settings: &[(&str, &str)]) {
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, settings).await;
    let of = |n: u32, title: Option<String>, folder: &str, is: &str, hours: u32| {
        let id = n.to_string().repeat(32);
        let mut id: Vec<char> = id.chars().collect();
        // As Claude Code makes them.
        (id[12], id[16]) = ('4', '8');
        let id = Uuid::parse_str(&id.into_iter().collect::<String>()).unwrap();
        json!({ "id": id, "title": title, "folder": folder, "folder_is": is,
                "ago": hours * 3600 + 60 })
    };
    let fixes = Some("<b>Fix</b> the login".into());
    site.setup.fake.tmux().conversations = vec![
        of(1, fixes, "/workspace/a <i>b</i>", "there", 5),
        of(2, Some("😀".repeat(150)), "/workspace/gone", "gone", 72),
        of(3, None, "/workspace", "there", 200),
    ];
    browse_on(&site, name).await;
    site.finish().await;
}

/// And with a backend that could be woken, as in [`browse_waking`].
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sleeping_backend_is_woken_before_a_conversation_goes_on() {
    let settings = [("TCW_WAKE_SOCKET", "/nowhere/wake.sock")];
    let name = "a_sleeping_backend_is_woken_before_a_conversation_goes_on";
    browse_with_conversations_and(name, &settings).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sleeping_backend_is_woken_before_a_copied_conversation_goes_on() {
    let settings = [("TCW_WAKE_SOCKET", "/nowhere/wake.sock")];
    let name = "a_sleeping_backend_is_woken_before_a_copied_conversation_goes_on";
    browse_with_conversations_and(name, &settings).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn claude_starts_also_if_it_is_not_known_whether_waking_is_set_up() {
    let settings = [("TCW_WAKE_SOCKET", "/nowhere/wake.sock")];
    let name = "claude_starts_also_if_it_is_not_known_whether_waking_is_set_up";
    browse_with_conversations_and(name, &settings).await;
}

macro_rules! with_conversations {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse_with_conversations(stringify!($name)).await;
        }
    )*};
}

with_conversations! {
    an_earlier_conversation_goes_on_in_a_new_terminal
    a_conversation_that_is_open_leads_to_where_it_is
    conversations_that_cannot_be_listed_or_are_not_there_are_said
    a_conversation_gets_a_tab_of_its_own
    a_long_list_of_conversations_can_always_be_closed
    without_waking_nothing_is_asked_before_claude_starts
    a_copied_conversation_goes_on_from_the_list_of_what_came
}

/// The same with systems that have the real `triple-c-move`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_real_copy_comes_in_is_listed_and_taken_back() {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    site.setup.fake.tmux().mover = Some(Mover::new());
    // The samples belong to the move that has this ID.
    sqlx::raw_sql(
        "CREATE FUNCTION of_the_samples() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN NEW.id = '00000000-0000-4000-8000-000000000001'; RETURN NEW; END $$;
         CREATE TRIGGER of_the_samples BEFORE INSERT ON moves
         FOR EACH ROW EXECUTE FUNCTION of_the_samples()",
    )
    .execute(site.pool())
    .await
    .unwrap();
    let state = site.state().clone();
    let stopping = state.stopping.clone();
    let worker = tokio::spawn(moves::run(state, stopping));
    browse_on(&site, "a_real_copy_comes_in_is_listed_and_taken_back").await;
    worker.abort();
    site.finish().await;
}

/// The same with an AWS that is not real, where everything is that `web/aws` makes. This
/// service has a role there, and somebody a key.
async fn browse_at_aws(name: &'static str) {
    let (aws, ec2) = (
        Aws::start_as(&[REGION], &["sts"]).await,
        FakeEc2::start().await,
    );
    // What the page enters.
    let (id, secret) = (aws::ID, "fake+secret/of+nobody");
    aws.knows(id, secret, None);
    ec2.knows_key(id, secret, ACCOUNT);
    ec2.knows_role(&aws, ACCOUNT);
    ec2.add_subnet();
    let look = Duration::from_millis(20);
    let change = |state: &mut AppState| {
        state.sts = Arc::new(aws.sts(LONG));
        state.ec2_elsewhere = Some(ec2.elsewhere(LONG));
    };
    let site = Site::with_state(|_| {}, |timing| timing.look = look, &[], change).await;
    ec2.set_installation(site.state().installation);
    browse_on(&site, name).await;
    assert!(ec2.states().is_empty(), "something was made at AWS");
    site.finish().await;
}

macro_rules! at_aws {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse_at_aws(stringify!($name)).await;
        }
    )*};
}

at_aws! {
    a_platform_at_aws_is_added_from_what_is_there
    a_platform_at_aws_keeps_what_an_admin_does_not_change
    a_platform_at_aws_needs_no_key_where_this_service_has_a_role
    beside_a_proxmox_nobody_pays_by_accident
}

/// A platform at AWS that is open, and whether something is there that no system has. What a
/// person makes is gone in the end, and nothing else.
async fn browse_the_cloud(name: &'static str, has_unknown: bool) {
    let timing = |timing: &mut MachineTiming| timing.look = Duration::from_millis(20);
    let cloud = Cloud::with(|_| {}, timing).await;
    let mut left = Vec::new();
    if has_unknown {
        let nobodys = SystemId(Uuid::new_v4());
        let tags = ec2::tags_of(cloud.state().installation, nobodys);
        let tags: Vec<_> = tags.iter().map(|(tag, is)| (*tag, is.as_str())).collect();
        left.push(cloud.ec2.add(ACCOUNT, &tags).to_string());
    }
    in_browser_at_aws(&cloud, "e2e/page/tests.mjs", &[name]).await;
    // One that has ended is listed for a while.
    let states = cloud.ec2.states().into_iter();
    let still = states.filter(|(_, state)| *state != "terminated");
    assert_eq!(still.map(|(id, _)| id).collect::<Vec<_>>(), left);
    cloud.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_system_at_aws_says_what_it_costs_and_offers_what_there_is() {
    browse_the_cloud(
        "a_system_at_aws_says_what_it_costs_and_offers_what_there_is",
        false,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_admin_sees_what_there_is_at_aws_and_what_is_left_out() {
    browse_the_cloud(
        "an_admin_sees_what_there_is_at_aws_and_what_is_left_out",
        true,
    )
    .await;
}

/// The same with a user who is in groups.
async fn browse_in_groups(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    sqlx::query("UPDATE users SET groups = '{qa,developers}' WHERE id = $1")
        .bind(site.setup.ann)
        .execute(site.pool())
        .await
        .unwrap();
    browse_on(&site, name).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn who_may_use_a_shared_backend_is_said_in_words() {
    browse_in_groups("who_may_use_a_shared_backend_is_said_in_words").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_team_is_made_changed_and_removed() {
    browse_in_groups("a_team_is_made_changed_and_removed").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_team_with_something_is_not_removed_and_says_what_it_has() {
    browse_in_groups("a_team_with_something_is_not_removed_and_says_what_it_has").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_team_that_somebody_else_changed_is_not_overwritten() {
    browse_in_groups("a_team_that_somebody_else_changed_is_not_overwritten").await;
}

/// The same with more people: some in one group, some in two, one who is blocked and one who
/// has not signed in for long.
async fn browse_among_people(name: &'static str) {
    browse_among_people_and(name, &[]).await;
}

/// The same, with an admin who has these groups.
async fn browse_among_people_and(name: &'static str, of_admin: &[&str]) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    let pool = site.pool();
    sqlx::query("UPDATE users SET groups = '{qa,developers}' WHERE id = $1")
        .bind(site.setup.ann)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET groups = $1 WHERE is_admin")
        .bind(of_admin)
        .execute(pool)
        .await
        .unwrap();
    let long = "x".repeat(256);
    for (who, groups) in [
        ("bob", &["developers"][..]),
        ("cid", &["left"]),
        ("dan", &["developers"]),
        ("eve", &["everyone"]),
        ("fay", &["everyone", "developers"]),
        ("gil", &[&long]),
    ] {
        common::add_user(pool, who, false, groups).await;
    }
    for change in [
        "UPDATE users SET blocked = true WHERE subject = 'cid'",
        "UPDATE users SET last_sign_in = now() - interval '8 days' WHERE subject = 'dan'",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }
    browse_on(&site, name).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn who_can_use_a_backend_are_those_who_really_can() {
    browse_among_people("who_can_use_a_backend_are_those_who_really_can").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_team_gets_another_group_only_after_it_was_said_who_gains() {
    browse_among_people("a_team_gets_another_group_only_after_it_was_said_who_gains").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_question_about_a_teams_group_is_about_what_it_has_now() {
    browse_among_people_and(
        "the_question_about_a_teams_group_is_about_what_it_has_now",
        &["qa"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn limits_of_a_group_are_set_changed_and_removed() {
    browse_in_groups("limits_of_a_group_are_set_changed_and_removed").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_group_can_be_typed_that_nobody_has_yet_with_any_character() {
    browse_in_groups("a_group_can_be_typed_that_nobody_has_yet_with_any_character").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn limits_of_a_group_that_somebody_else_changed_are_not_overwritten() {
    browse_in_groups("limits_of_a_group_that_somebody_else_changed_are_not_overwritten").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn limits_that_somebody_else_changed_are_not_removed() {
    browse_in_groups("limits_that_somebody_else_changed_are_not_removed").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_long_name_stays_where_it_belongs() {
    browse_in_groups("a_long_name_stays_where_it_belongs").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_users_page_says_where_the_limits_come_from() {
    browse_in_groups("a_users_page_says_where_the_limits_come_from").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_shared_backend_is_added_changed_and_removed() {
    browse_in_groups("a_shared_backend_is_added_changed_and_removed").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_teams_manager_reads_that_a_rule_names_a_backend() {
    browse_in_groups("a_teams_manager_reads_that_a_rule_names_a_backend").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_own_backend_is_added_and_used_for_a_new_terminal() {
    browse_in_groups("an_own_backend_is_added_and_used_for_a_new_terminal").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_systems_backend_is_chosen_and_another_for_one_terminal() {
    browse_in_groups("a_systems_backend_is_chosen_and_another_for_one_terminal").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_backend_that_is_gone_says_so_and_another_can_be_chosen() {
    browse_in_groups("a_backend_that_is_gone_says_so_and_another_can_be_chosen").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn variables_of_teams_and_for_everybody_are_kept_by_whom_they_are_for() {
    browse_in_groups("variables_of_teams_and_for_everybody_are_kept_by_whom_they_are_for").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_shared_key_is_chosen_for_the_servers_that_somebody_sees() {
    browse_in_groups("a_shared_key_is_chosen_for_the_servers_that_somebody_sees").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn two_admins_do_not_undo_each_other_about_dictation() {
    browse_in_groups("two_admins_do_not_undo_each_other_about_dictation").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn two_admins_do_not_undo_each_other_about_reading_aloud() {
    browse_in_groups("two_admins_do_not_undo_each_other_about_reading_aloud").await;
}

/// The same where everybody may dictate, and a container answers that is not real.
async fn browse_dictating(name: &'static str) -> Stt {
    let stt = Stt::start().await;
    stt.says(" Send. Enter.\n");
    let settings = [("TCW_DICTATION_URL", stt.url.as_str())];
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, &settings).await;
    sqlx::query("UPDATE voice_rules SET dictation = true WHERE oidc_group IS NULL")
        .execute(site.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE users SET groups = '{qa,developers}' WHERE id = $1")
        .bind(site.setup.ann)
        .execute(site.pool())
        .await
        .unwrap();
    browse_on(&site, name).await;
    site.finish().await;
    stt
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn what_is_said_stands_in_the_box_and_is_not_sent() {
    let stt = browse_dictating("what_is_said_stands_in_the_box_and_is_not_sent").await;
    let [heard] = &stt.heard()[..] else {
        panic!("it was not asked once");
    };
    assert!(heard.sound.len() > 64_000, "{} bytes", heard.sound.len());
}

macro_rules! dictating {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse_dictating(stringify!($name)).await;
        }
    )*};
}

dictating! {
    dictation_is_switched_on_and_off_for_a_group
    an_admin_allows_and_forbids_voice_calls
    dictation_says_in_one_sentence_how_it_is
    a_recording_is_sent_as_it_was_heard
    what_may_be_noise_stands_in_the_box_too
    what_was_said_lands_at_the_cursor
    what_was_said_is_not_lost_while_a_message_is_sent
    the_microphone_goes_off_on_every_way_out
    what_is_being_written_down_ends_with_the_terminal
    a_permission_that_comes_late_records_nothing
    no_microphone_is_on_before_the_page_can_use_it
    an_answer_for_a_recording_that_was_given_up_is_not_used
    a_recording_survives_a_failure
    a_refusal_has_its_words_while_much_is_sent
    silence_is_not_sent
    without_the_microphone_it_says_what_to_do
    keys_begin_and_end_a_recording
    the_language_is_remembered
    dictation_has_room_on_a_small_screen
}

/// The same where everybody may call and have things read aloud as well.
async fn browse_calling(name: &'static str) -> Voice {
    let stt = Stt::start().await;
    let settings = [("TCW_DICTATION_URL", stt.url.as_str())];
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, &settings).await;
    sqlx::query("UPDATE voice_rules SET dictation = true, reading = true, calls = true")
        .execute(site.pool())
        .await
        .unwrap();
    let voice = site.setup.fake.tmux().voice.clone();
    let nobody = says(json!({ "type": "users", "claude": 0, "others": 0 }));
    let ready = says(json!({ "type": "ready", "claude": "2.1.300" }));
    voice.lock().begins_with = Some([ready, nobody].concat());
    let picks_up = {
        let (voice, fake) = (voice.clone(), site.setup.fake.clone());
        async move {
            while voice.lock().runs.first().is_none_or(|run| run.pieces < 100) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // The program there finds out which one it is by the name of its tmux.
            let terminals: Vec<_> = fake.tmux().sessions.keys().cloned().collect();
            voice.prints(says(
                json!({ "type": "users", "claude": 1, "others": 0, "terminals": terminals }),
            ));
            std::future::pending().await
        }
    };
    tokio::select! {
        () = browse_on(&site, name) => {}
        () = picks_up => {}
    }
    site.finish().await;
    voice
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_call_goes_through_the_service() {
    let voice = browse_calling("a_call_goes_through_the_service").await;
    assert_eq!(voice.end(), (true, true));
    let program = voice.lock();
    assert_eq!(program.runs.len(), 1);
    assert!(
        program.asked.iter().all(|what| what == "look"),
        "{:?}",
        program.asked
    );
}

macro_rules! calling {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse_calling(stringify!($name)).await;
        }
    )*};
}

calling! {
    a_call_begins_only_after_a_press_and_a_notice
    the_button_for_calls_is_only_where_one_can_call
    what_a_system_lacks_for_calls_is_installed_after_a_press
    where_the_sound_goes_somewhere_else_it_says_what_to_do
    a_call_that_is_most_likely_unheard_says_so_until_claude_is_there
    until_claude_is_in_the_call_the_bar_says_that_it_is_not
    each_end_of_a_call_has_words
    a_lost_call_comes_back_and_not_for_ever
    a_call_that_is_refused_to_nobody_says_so
    a_full_service_is_asked_again_only_after_a_while
    calls_that_break_off_at_once_are_not_begun_for_ever
    a_connection_that_says_nothing_is_lost
    a_call_never_goes_on_by_itself_after_a_sleep
    the_clock_of_a_call_runs_no_faster_for_being_asked
    a_page_that_comes_back_says_which_call_it_had
    the_bar_names_the_claude_that_listens
    a_browser_that_cannot_play_or_say_what_tabs_do_keeps_nobody_waiting
    the_focus_stays_with_a_call_that_ends
    claude_that_does_not_pick_up_or_leaves_ends_the_call
    a_claude_that_is_in_a_call_already_is_not_asked
    a_muted_microphone_sends_silence_and_says_so
    the_microphone_of_a_call_goes_off_on_every_way_out
    a_call_that_is_given_up_early_opens_nothing
    a_call_without_a_microphone_says_what_to_do
    a_microphone_that_falls_silent_is_said
    a_call_goes_on_beside_everything_else
    calls_dictation_and_reading_aloud_do_not_meet
    a_call_says_that_somebody_is_there_once_a_minute
    a_call_has_room_on_every_screen
    a_phone_calls_with_half_of_the_data
    a_phone_has_no_keyboard_where_something_is_to_be_typed
    the_notice_says_what_a_phone_does_in_the_background
    a_phone_closes_the_microphone_once_its_page_is_not_in_front
    a_phone_has_no_open_microphone_however_early_the_page_goes
    a_computer_goes_on_calling_in_the_background
    what_takes_the_microphone_of_a_phone_pauses_the_call
    a_press_meant_for_what_was_there_before_begins_no_call
    whoever_leaves_again_at_once_finds_claude_still_there
    the_screen_of_a_phone_stays_on_as_long_as_a_call
    a_call_leaves_room_for_the_terminal_on_a_phone
    a_delay_of_the_sound_that_stays_is_worked_off_unheard
    the_measurement_of_calls_takes_no_cut_click_for_another
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sign_in_that_ends_on_the_system_is_finished_from_its_offer() {
    browse_with_programs("a_sign_in_that_ends_on_the_system_is_finished_from_its_offer").await;
}

/// The same with programs on the systems that wait for a sign-in to be finished.
async fn browse_with_programs(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    programs(&site);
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
async fn a_sign_in_that_the_extension_brings_is_handed_over_by_itself() {
    browse_with_programs("a_sign_in_that_the_extension_brings_is_handed_over_by_itself").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn only_the_sign_in_that_was_opened_goes_without_a_press() {
    browse_with_programs("only_the_sign_in_that_was_opened_goes_without_a_press").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn two_sign_ins_go_each_to_its_own_program() {
    browse_with_programs("two_sign_ins_go_each_to_its_own_program").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sign_in_that_comes_for_nobody_is_not_sent() {
    browse_with_programs("a_sign_in_that_comes_for_nobody_is_not_sent").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_extension_that_does_not_answer_changes_nothing() {
    browse_with_programs("an_extension_that_does_not_answer_changes_nothing").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_link_that_a_program_opens_needs_the_press() {
    browse_with_programs("a_link_that_a_program_opens_needs_the_press").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_link_that_is_only_printed_needs_the_press() {
    browse_with_programs("a_link_that_is_only_printed_needs_the_press").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_address_is_sent_once_however_many_pages_there_are() {
    browse_with_programs("an_address_is_sent_once_however_many_pages_there_are").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sign_in_under_way_is_not_pushed_out() {
    browse_with_programs("a_sign_in_under_way_is_not_pushed_out").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn what_the_extension_cannot_bring_is_said() {
    browse_with_programs("what_the_extension_cannot_bring_is_said").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_run_of_quick_clicks_finishes_no_sign_in() {
    browse_with_programs("a_run_of_quick_clicks_finishes_no_sign_in").await;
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

/// The same with a system called `box` that is ready.
async fn browse_with_a_system(
    name: &'static str,
    before: impl AsyncFnOnce(&Site, SystemId),
) -> Site {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    let system = site.created("box").await;
    before(&site, system).await;
    browse_on(&site, name).await;
    site
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_snapshot_from_the_first_click_to_going_back() {
    let name = "a_snapshot_from_the_first_click_to_going_back";
    let site = browse_with_a_system(name, async |site, _| {
        write(site, THEN);
        // It is seen being taken, until the script has a secret with this name.
        site.proxmox.hold_next_task();
        let (proxmox, pool) = (site.proxmox.clone(), site.pool().clone());
        tokio::spawn(async move {
            let query = "SELECT EXISTS (SELECT 1 FROM secrets WHERE name = 'Go on')";
            let has_come = async || sqlx::query_scalar(query).fetch_one(&pool).await;
            // The row is there before Proxmox is asked.
            let is_asked = || {
                let calls = proxmox.calls();
                calls
                    .iter()
                    .any(|call| call.contains("/snapshot description="))
            };
            while !matches!(has_come().await, Ok(true)) || !is_asked() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            proxmox.let_task_go();
        });
        // Somebody works on until it is switched off.
        site.proxmox.on_first(
            |call| call.contains("/status/shutdown"),
            |proxmox, _| {
                for slot in DISKS {
                    let volume = proxmox.volume(FIRST, slot).unwrap();
                    proxmox.write(&volume, SINCE);
                }
            },
        );
    })
    .await;
    assert_eq!(bytes(&site), both(THEN));
    assert!(site.proxmox.is_running(FIRST));
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn after_a_cut_it_can_go_back_again() {
    let name = "after_a_cut_it_can_go_back_again";
    let site = browse_with_a_system(name, async |site, system| {
        write(site, THEN);
        let id = taken(site, system).await;
        write(site, SINCE);
        site.proxmox.cut_next_task_after(1);
        failed(goes_back(site, system, id).await);
        site.proxmox.unlock(FIRST);
        assert_ne!(bytes(site), both(THEN));
    })
    .await;
    assert_eq!(bytes(&site), both(THEN));
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_error_stays_until_the_next_try() {
    let full = async |site: &Site, _| site.proxmox.set_free(STORAGE, 5, 100);
    let site = browse_with_a_system("an_error_stays_until_the_next_try", full).await;
    site.finish().await;
}

/// The kit installs until the script has a secret with this name.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_update_from_the_first_click_to_the_end() {
    let name = "an_update_from_the_first_click_to_the_end";
    let mut site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    site.setup.state.update_timing = quick();
    let system = site.created("box").await;
    until(|| site.state().hub.is_connected(system)).await;
    site.setup.fake.add(Uuid::new_v4());
    site.setup.fake.tmux().kit.waits(12);
    look::once(site.state()).await.unwrap();
    plays(&site, &[&[Stage::Installing]]);
    let doors = Doors::of(&site);
    let (fake, pool) = (site.setup.fake.clone(), site.pool().clone());
    tokio::spawn(async move {
        let query = "SELECT EXISTS (SELECT 1 FROM secrets WHERE name = 'Go on')";
        let has_come = async || sqlx::query_scalar(query).fetch_one(&pool).await;
        while !matches!(has_come().await, Ok(true)) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut tmux = fake.tmux();
        let (_, _, script) = tmux.kit.run.as_mut().unwrap();
        script.extend([Stage::Restarting, Stage::Ended("ok", Some(0))]);
    });
    browse_on(&site, name).await;
    drop(doors);
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    site.finish().await;
}

/// It installs, and would for a long time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_admin_need_not_wait_for_an_update() {
    let name = "an_admin_need_not_wait_for_an_update";
    let mut site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    site.setup.state.update_timing = quick();
    let system = site.created("box").await;
    until(|| site.state().hub.is_connected(system)).await;
    site.setup.fake.tmux().kit.waits(12);
    plays(&site, &[&[Stage::Installing]]);
    common::updates::asks_to_update(&site, system).await;
    let worker = site.worker();
    common::updates::until_waits_for(&site, system, "wait", "the installation").await;
    worker.stop().await;
    browse_on(&site, name).await;
    site.finish().await;
}

/// A new system gets its first updates, which would take a long time.
async fn browse_at_first_updates(name: &'static str) {
    let mut site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    site.setup.state.update_timing = quick();
    common::updates::window_in(&site, chrono::TimeDelta::hours(12)).await;
    common::updates::at_start(&site, true).await;
    site.setup.fake.tmux().kit.waits(12);
    plays(&site, &[&[Stage::Installing]]);
    let system = site.create("box").await;
    let worker = site.worker();
    common::updates::until_waits_for(&site, system, "wait", "the installation").await;
    browse_on(&site, name).await;
    worker.stop().await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn first_updates_keep_nobody_from_deleting() {
    browse_at_first_updates("first_updates_keep_nobody_from_deleting").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_admin_stops_a_system_during_its_first_updates() {
    browse_at_first_updates("an_admin_stops_a_system_during_its_first_updates").await;
}

/// Somebody is in the middle of something, in a terminal whose name says something.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_admin_updates_a_system_and_not_by_accident() {
    let name = "an_admin_updates_a_system_and_not_by_accident";
    let mut site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    site.setup.state.update_timing = quick();
    let system = site.created("box").await;
    until(|| site.state().hub.is_connected(system)).await;
    let terminal = Uuid::new_v4();
    site.setup.fake.add(terminal);
    {
        let mut tmux = site.setup.fake.tmux();
        let session = tmux.sessions.get_mut(&terminal.to_string()).unwrap();
        (session.name, session.front) = ("secret-project".into(), "other");
        tmux.kit.waits(12);
    }
    look::once(site.state()).await.unwrap();
    browse_on(&site, name).await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    site.finish().await;
}

/// Nobody has set a window yet.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn an_admin_switches_updates_by_themselves_on_and_off() {
    let name = "an_admin_switches_updates_by_themselves_on_and_off";
    let site = browse_with_a_system(name, async |_, _| {}).await;
    site.finish().await;
}

macro_rules! with_a_system_in_a_browser {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            let site = browse_with_a_system(stringify!($name), async |site, _| {
                // An admin has set one.
                common::updates::window_in(site, chrono::TimeDelta::hours(12)).await;
            })
            .await;
            site.finish().await;
        }
    )*};
}

with_a_system_in_a_browser! {
    the_name_of_a_snapshot_is_only_text
    snapshots_need_no_mouse_and_fit_a_small_screen
    what_is_known_of_updates_is_said_in_words
    updates_need_no_mouse_and_fit_a_small_screen
    updates_that_were_put_off_are_announced
    people_choose_when_their_systems_are_updated
    an_admin_sets_when_all_are_updated
    what_waits_on_all_systems_is_said_in_words
    an_admin_sees_snapshots_and_deletes_them
    a_set_up_that_was_left_out_is_said
    an_emergency_is_said_on_every_page
    a_system_that_is_closed_for_updates_says_so
    an_admin_declares_an_emergency_and_ends_it
    a_page_shows_and_changes_updates_only_for_the_account_it_was_opened_in
    what_becomes_of_an_emergency_is_said_in_words
}

/// The same with agents at work in terminals that are there already.
async fn browse_with_agents(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    let failed = json!({ "event": "StopFailure", "kind": "rate_limit", "ago": 1200 });
    let done =
        json!({ "event": "Stop", "message": "All links checked, 3 <b>fixed</b>.", "ago": 3600 });
    for (name, says) in [
        ("agent", json!({ "status": "busy" })),
        ("docs", json!({ "status": "idle", "hook": done })),
        ("nightly", json!({ "status": "idle", "hook": failed })),
        (
            "review",
            json!({ "status": "waiting", "waitingFor": "permission prompt" }),
        ),
    ] {
        site.setup.fake.add_agent(Uuid::new_v4(), name, says);
    }
    browse_on(&site, name).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn agents_are_listed_with_what_they_need_and_opened() {
    browse_with_agents("agents_are_listed_with_what_they_need_and_opened").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_notification_opens_its_terminal_and_says_what_was_sent() {
    browse_with_agents("a_notification_opens_its_terminal_and_says_what_was_sent").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_page_says_what_somebody_has_before_them() {
    browse_with_agents("the_page_says_what_somebody_has_before_them").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn terminals_open_in_tabs_of_their_own() {
    browse_with_agents("terminals_open_in_tabs_of_their_own").await;
}

/// The same with notes: Ann is in one team, manages another without being in it, and an
/// agent of hers has written some and proposes three.
async fn browse_with_notes(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
    let (pool, ann) = (site.pool(), site.setup.ann);
    sqlx::query("UPDATE users SET groups = '{dev,leads}' WHERE id = $1")
        .bind(ann)
        .execute(pool)
        .await
        .unwrap();
    let bob = common::add_user(pool, "bob", false, &["dev"]).await;
    let dev = add_team(pool, "Dev", "dev", None).await;
    let ops = add_team(pool, "Ops", "ops", Some("leads")).await;
    add_team_note(
        pool,
        ops,
        bob,
        "Not for managers",
        "Only Ops can read this.",
    )
    .await;
    let old = "Run the tests first.\nThen push to staging.\nWait for the lamp.\nAsk before Friday.";
    add_team_note(pool, dev, bob, "Release", old).await;
    let agent = Agent::new(&router(site.state().clone()), pool, ann).await;
    let markup = "</script><img src=x onerror=alert(1)>\n<b>bold</b> https://example.com/";
    for (title, text, project, proposed) in [
        ("Printer", "It needs the second tray.", None, false),
        ("Flaky test", "Run it alone.", Some("https://git.example.com/dev/shop.git"), false),
        ("Database", "Migrations run by hand.", Some("folder:shop"), true),
        ("Markup", markup, None, true),
        (
            "Release",
            "Run the tests first.\nThen push to production.\nWait for the lamp.\nAsk before Friday.",
            None,
            true,
        ),
    ] {
        let note = json!({ "title": title, "text": text, "project": project });
        let id = id_of(&agent.tool("write_note", note).await.done()["id"]);
        if proposed {
            let wanted = json!({ "id": id, "team": "Dev" });
            agent.tool("propose_note", wanted).await.done();
        }
    }
    browse_on(&site, name).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_proposal_is_read_before_it_is_published_or_not() {
    browse_with_notes("a_proposal_is_read_before_it_is_published_or_not").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_proposal_that_was_changed_is_not_published_unread() {
    browse_with_notes("a_proposal_that_was_changed_is_not_published_unread").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn nothing_of_a_text_is_hidden_from_whoever_publishes_it() {
    browse_with_notes("nothing_of_a_text_is_hidden_from_whoever_publishes_it").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_proposal_that_changed_says_so_until_somebody_acts() {
    browse_with_notes("a_proposal_that_changed_says_so_until_somebody_acts").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_note_that_changed_meanwhile_is_shown_and_can_be_tried_again() {
    browse_with_notes("a_note_that_changed_meanwhile_is_shown_and_can_be_tried_again").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_page_says_what_claude_may_do_with_notes() {
    browse_with_notes("the_page_says_what_claude_may_do_with_notes").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn what_cannot_be_loaded_hides_nothing_else() {
    browse_with_notes("what_cannot_be_loaded_hides_nothing_else").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn what_was_published_goes_away_also_if_the_rest_is_busy() {
    browse_with_notes("what_was_published_goes_away_also_if_the_rest_is_busy").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn many_notes_are_shown_part_by_part() {
    browse_with_notes("many_notes_are_shown_part_by_part").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn notes_are_found_corrected_and_deleted() {
    browse_with_notes("notes_are_found_corrected_and_deleted").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn what_a_note_says_is_only_text_and_hides_nothing() {
    browse_with_notes("what_a_note_says_is_only_text_and_hides_nothing").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn all_notes_are_exported_in_one_file() {
    browse_with_notes("all_notes_are_exported_in_one_file").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn whoever_manages_sees_how_much_there_is_and_not_what() {
    browse_with_notes("whoever_manages_sees_how_much_there_is_and_not_what").await;
}

/// Of a service that says where the extension is.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_extension_is_offered_where_it_runs() {
    let links = [
        (
            "TCW_EXTENSION_CHROMIUM_URL",
            "https://store.example/chromium",
        ),
        (
            "TCW_EXTENSION_FIREFOX_URL",
            "https://files.example/sign-in.xpi",
        ),
    ];
    let site = Site::with_settings(
        |_| {},
        |timing| timing.look = Duration::from_millis(20),
        &links,
    )
    .await;
    browse_on(&site, "the_extension_is_offered_where_it_runs").await;
    site.finish().await;
}

/// Where computers could be woken, though nobody is there to do it: what it says is the test's.
async fn browse_waking(name: &'static str) {
    let settings = [("TCW_WAKE_SOCKET", "/nowhere/wake.sock")];
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, &settings).await;
    browse_on(&site, name).await;
    site.finish().await;
}

macro_rules! waking {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse_waking(stringify!($name)).await;
        }
    )*};
}

waking! {
    a_sleeping_backend_is_woken_before_claude_starts
    somebody_need_not_wait_for_a_sleeping_backend
    the_tab_of_a_new_terminal_says_that_its_backend_is_woken
    nobody_gets_a_terminal_that_they_did_not_wait_for
    a_backend_is_woken_from_the_settings_of_a_system
    typing_after_a_pause_wakes_the_backend
}

/// With a provider that people really go to.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_sign_in_leads_to_the_provider_and_back() {
    let provider = Provider::authentik().await;
    let settings = [
        ("TCW_OIDC_ISSUER", provider.issuer()),
        ("TCW_ALLOWED_GROUP", "staff"),
    ];
    let site = Site::with_settings(|_| {}, |_| {}, &settings).await;
    browse_on(&site, "a_sign_in_leads_to_the_provider_and_back").await;
    site.finish().await;
}

macro_rules! at_ports {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            at_ports(stringify!($name), true).await;
        }
    )*};
}

// With ports of systems, and what programs there do: see `e2e/page/ports.mjs`.
at_ports! {
    a_port_gets_an_address_opens_and_loses_it
    a_port_that_nothing_listens_on_can_be_opened
    a_late_list_and_a_quick_click_change_nothing
    a_page_that_was_to_be_loaded_ahead_is_whole
    one_tab_can_go_to_many_ports
    a_click_on_sign_in_is_not_lost
    a_click_on_sign_in_does_not_lead_away_from_the_port
    another_port_in_the_same_tab_takes_the_place_of_the_first
    nothing_stays_of_a_port_that_is_not_there
    going_back_to_the_way_to_a_port_goes_on
    an_address_is_removed_while_its_system_is_away
    a_system_that_was_just_started_shows_what_it_has_by_itself
    ports_of_a_system_that_is_starting_are_looked_up_until_it_answers
    a_passing_failure_does_not_end_the_wait_for_ports
    a_page_comes_back_after_signing_in_again
    ten_tabs_of_one_port_come_back
    somebody_elses_link_gives_nothing_away
    after_signing_out_a_page_gets_nothing_more
    a_page_leads_only_to_its_own_address
    the_way_to_a_port_does_not_go_in_circles
    the_code_stays_nowhere
    a_hostile_neighbour_gets_nowhere
    ports_fit_a_small_screen_and_are_only_text
    an_admin_forbids_ports
    a_program_in_the_editors_place_leaves_no_worker
    the_way_in_clears_what_an_editor_left
    the_editor_is_installed_after_a_click_and_opens
    an_editor_that_is_there_opens_by_itself
    an_editor_that_does_not_answer_is_ended_only_by_a_click
    a_new_version_and_a_broken_one_are_offered
    what_goes_wrong_with_an_editor_is_said_in_its_tab
    an_editor_opens_after_signing_in_again
    an_admin_says_who_may_use_the_editor
    an_editor_of_a_closed_system_says_why
}

macro_rules! with_files {
    ($($name:ident)*) => {
        $(
            #[tokio::test(flavor = "multi_thread")]
            #[ignore = "needs a browser: run web/e2e/page/run.sh"]
            async fn $name() {
                with_files(stringify!($name)).await;
            }
        )*

        /// Or one that somebody adds to the script alone would never run.
        #[test]
        fn all_tests_with_files_are_started() {
            let script = include_str!("../../e2e/page/files.mjs");
            let (_, tests) = script.split_once("const TESTS = {").unwrap();
            let names = tests.lines().filter_map(|line| line.strip_prefix("  async "));
            let there: Vec<_> = names.map(|line| line.split('(').next().unwrap()).collect();
            assert_eq!(there, [$(stringify!($name)),*]);
        }
    };
}

// With real folders, and the program that works on them: see `e2e/page/files.mjs`.
with_files! {
    folders_are_looked_through
    the_keyboard_is_enough
    a_list_that_is_being_left_takes_no_clicks
    what_is_done_stays_in_its_folder
    back_goes_up_the_folders_that_were_opened
    signing_out_elsewhere_leaves_no_names_behind
    an_answer_after_signing_out_elsewhere_brings_no_names_back
    an_answer_while_signing_out_brings_no_names_back
    a_page_from_the_memory_of_the_browser_shows_no_names_after_signing_out
    signing_out_works_with_a_full_storage
    files_and_signing_out_work_without_storage
    signing_out_works_without_any_storage
    a_tab_that_was_away_forgets_names_when_it_comes_back
    an_upload_that_is_cancelled_too_late_says_so
    a_picture_that_would_need_too_much_is_not_unpacked
    signing_out_leaves_no_names_behind
    a_terminal_has_a_name_on_a_narrow_phone
    a_phone_on_its_side_shows_the_list
    what_goes_wrong_says_what_to_do
    a_double_click_opens_one_folder
    a_large_folder_comes_in_parts
    a_file_is_shown_without_being_run
    a_file_is_downloaded
    a_folder_is_downloaded_as_a_zip
    keys_in_a_folder_are_asked_about_before_it_is_packed
    files_are_uploaded_in_pieces
    uploads_that_are_finished_are_one_line
    the_path_is_short_and_says_what_is_at_the_top
    pieces_are_small_while_somebody_types
    pieces_are_small_on_a_slow_line
    pieces_are_large_on_a_quick_line_only
    a_file_that_is_there_is_asked_about
    the_same_answer_goes_for_the_others
    an_upload_goes_on_after_a_cut
    a_file_whose_last_answer_was_lost_is_there
    a_file_that_changes_on_the_device_is_not_mixed
    an_upload_goes_on_after_a_reload
    an_upload_waits_and_is_cancelled
    leaving_ends_uploads_only_if_somebody_wants_that
    what_cannot_be_uploaded_says_why
    a_system_that_is_off_is_started_from_there
    only_what_the_settings_allow_is_offered
    the_files_of_a_system_are_found
    files_are_beside_a_terminal
    a_tab_of_its_own_knows_nothing_of_the_uploads_of_another
    nobody_types_into_a_terminal_that_is_covered
    what_becomes_of_uploads_is_said_while_their_place_is_closed
    paths_go_into_a_message_that_is_open
    files_beside_a_terminal_say_what_is_wrong
    a_phone_has_all_of_it
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn without_the_setting_nothing_is_said_of_ports() {
    at_ports("without_the_setting_nothing_is_said_of_ports", false).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn reading_aloud_is_switched_off_and_on_for_a_group() {
    browse_in_groups("reading_aloud_is_switched_off_and_on_for_a_group").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn dictating_makes_it_silent() {
    browse_dictating("dictating_makes_it_silent").await;
}

/// The same where Claude has given an answer of three pieces everywhere, and everybody may
/// use the voices of a service that is not real. `voices` is how it sounds.
async fn browse_with_voices(name: &'static str) -> (ElevenLabs, Aws) {
    browse_with_voices_and(name, None).await
}

/// And with a voice of this server's own, if there is one.
async fn browse_with_voices_and(name: &'static str, own: Option<Own>) -> (ElevenLabs, Aws) {
    let (eleven, aws) = (ElevenLabs::start().await, Aws::with_polly().await);
    // What the page enters.
    aws.knows(aws::ID, "fake+secret/of+nobody", None);
    let voices = aws.voices(SpeakTiming::default(), Some(eleven.elsewhere()));
    let voices = Arc::into_inner(voices).unwrap().with_own(own);
    let voices = Arc::new(voices);
    let look = Duration::from_millis(20);
    let change = |state: &mut AppState| state.voices = voices;
    let site = Site::with_state(|_| {}, |timing| timing.look = look, &[], change).await;
    let pieces = ["First", "Second", "Third"].map(|one| format!("{one} {}", "word ".repeat(170)));
    let answer = pieces.map(|one| one.trim().to_owned() + ".").join(" ");
    site.setup.fake.tmux().answers.insert(ANY.into(), answer);
    let service = json!({ "kind": "elevenlabs", "name": "Office", "region": "global",
        "model": "eleven_flash_v2_5", "no_logging": false, "key": elevenlabs::KEY });
    let path = "/api/admin/voice/services";
    let made = site.admin.send(Method::POST, path, Some(service)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let rule = json!({ "dictation": false, "service_voices": true });
    let path = "/api/admin/voice/everybody";
    site.admin.send(Method::PUT, path, Some(rule)).await;
    browse_on(&site, name).await;
    site.finish().await;
    (eleven, aws)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn a_voice_service_on_polly_is_added_and_changed() {
    let (_, aws) = browse_with_voices("a_voice_service_on_polly_is_added_and_changed").await;
    let said = aws.said();
    let said: Vec<_> = said.iter().map(|one| (&*one.host, &*one.engine)).collect();
    let expected = [
        ("polly.us-west-2.amazonaws.com", "neural"),
        ("polly.eu-central-1.amazonaws.com", "generative"),
    ];
    assert_eq!(said, expected);
}

macro_rules! with_voices {
    ($($name:ident: $spoken:expr;)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            let (eleven, _) = browse_with_voices(stringify!($name)).await;
            // What was asked for, by its first word. The rest costs somebody something.
            let texts = eleven.texts();
            let words = texts.iter().map(|one| one.split(' ').next().unwrap());
            assert_eq!(words.collect::<Vec<_>>(), $spoken as &[&str]);
        }
    )*};
}

with_voices! {
    a_voice_service_reads_after_somebody_has_agreed: &["This", "First", "Second", "Third"];
    who_does_not_agree_hears_the_device: &[];
    a_voice_service_that_fails_offers_the_device: &["First"];
    stopping_asks_for_no_more: &["First", "Second"];
    another_region_is_asked_about_in_the_middle: &["First", "Second", "Third"];
    a_voice_service_says_announcements: &["This", "This"];
    a_voice_service_is_added_tried_and_removed: &["This"];
    a_test_of_polly_says_what_is_wrong: &[];
    voice_services_are_allowed_and_limited: &[];
    a_voice_that_is_gone_says_so: &[];
    a_voice_service_that_gives_no_list_is_replaced_by_the_device: &[];
    a_question_is_not_answered_by_a_press_for_something_else: &[];
    sound_that_did_not_arrive_is_asked_for_once_more: &["First", "Second", "Third"];
    // The second is asked for while the first begins.
    where_sound_may_not_run_the_page_asks_for_a_press: &["First", "Second"];
}

/// The same where this server has a voice of its own, and nobody has chosen anything.
async fn browse_with_own_voice(name: &'static str) -> Vec<String> {
    let tts = Tts::start().await;
    let sts = common::aws::to_nobody().into();
    let voices = Clients::new(SpeakTiming::default(), sts, None).unwrap();
    let voices = Arc::new(voices.with_own(Some(tts.own(None))));
    let look = Duration::from_millis(20);
    let change = |state: &mut AppState| state.voices = voices;
    let site = Site::with_state(|_| {}, |timing| timing.look = look, &[], change).await;
    sqlx::query("UPDATE users SET groups = '{qa,developers}' WHERE id = $1")
        .bind(site.setup.ann)
        .execute(site.pool())
        .await
        .unwrap();
    let answer = "The first sentence says that all of the tests pass. The second is the last one.";
    {
        let mut tmux = site.setup.fake.tmux();
        tmux.answers.insert(ANY.into(), answer.into());
    }
    browse_on(&site, name).await;
    site.finish().await;
    tts.spoken().into_iter().map(|one| one.voice).collect()
}

macro_rules! with_own_voice {
    ($($name:ident: $voices:expr;)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            let voices = browse_with_own_voice(stringify!($name)).await;
            assert_eq!(voices, $voices as &[&str]);
        }
    )*};
}

with_own_voice! {
    the_own_voice_reads_without_a_choice: &["am_fenrir", "am_fenrir", "af_alloy"];
    without_the_own_voice_the_device_reads_and_says_why: &["am_fenrir"];
    the_own_voice_says_announcements: &["am_fenrir", "am_fenrir"];
    a_chosen_voice_that_is_not_on_this_device_is_shown_as_that: &[];
    a_voice_is_saved_when_it_is_chosen: &["ef_dora"];
    a_voice_reads_only_to_the_account_that_the_page_is_of: &[];
    what_is_announced_and_the_voice_are_saved_each_for_itself: &[];
    without_voices_on_the_device_this_server_reads: &["am_fenrir", "am_fenrir", "am_fenrir", "am_fenrir"];
    an_admin_sees_tests_and_forbids_the_own_voice: &["af_alloy"];
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn the_own_voice_stands_beside_those_of_services() {
    let tts = Tts::start().await;
    let name = "the_own_voice_stands_beside_those_of_services";
    let (eleven, aws) = browse_with_voices_and(name, Some(tts.own(None))).await;
    let voices = aws.said().into_iter().map(|one| one.voice);
    assert_eq!(voices.collect::<Vec<_>>(), ["Vicki"]);
    assert_eq!(eleven.texts().len(), 0);
    let voices = tts.spoken().into_iter().map(|one| one.voice);
    assert_eq!(voices.collect::<Vec<_>>(), ["am_fenrir"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn this_server_goes_on_where_a_service_fails_and_the_device_has_no_voices() {
    let tts = Tts::start().await;
    let name = "this_server_goes_on_where_a_service_fails_and_the_device_has_no_voices";
    let (eleven, _) = browse_with_voices_and(name, Some(tts.own(None))).await;
    // One piece there, and the rest here, nothing twice and nothing lost.
    let there = eleven.texts();
    assert_eq!(there.len(), 1);
    assert!(there[0].starts_with("First"), "{there:?}");
    let here: Vec<String> = tts.spoken().into_iter().map(|one| one.text).collect();
    let here = here.join(" ");
    assert!(here.starts_with("Second"), "{here}");
    assert_eq!(here.matches("word").count(), 340);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser: run web/e2e/page/run.sh"]
async fn this_server_says_an_announcement_that_a_service_does_not() {
    let tts = Tts::start().await;
    let name = "this_server_says_an_announcement_that_a_service_does_not";
    let (eleven, _) = browse_with_voices_and(name, Some(tts.own(None))).await;
    // Where it was switched on there, and what was announced here.
    assert_eq!(eleven.texts().len(), 1);
    assert_eq!(tts.spoken().len(), 1);
}
