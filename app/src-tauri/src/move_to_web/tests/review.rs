//! What a safety review found, and ways that no test had gone: services and
//! proxies that say wrong things, and people who close the dialog.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::sending::{code_of, memory, open, App};
use super::service::{Instead, Service, CODE};
use super::{unit, FIRST};
use crate::move_to_web::copies::{Keep, View};
use crate::move_to_web::run::{Notes, Stage};

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

// ── a dialog that is opened again ────────────────────────────────────────────

/// Closed while the service holds back this answer, and opened again.
async fn opened_again_during(at: &'static str) -> (Service, App) {
    let service = Service::start().await;
    let app = App::new();
    let choice = app.choice().await;
    service.inner().hold = Some((at, ms(1500)));
    let line = service.line();
    let signing = app
        .copies
        .sign_in(&app.project, app.source(), &line, &choice, None);
    let again = async {
        app.copies.stop_looking(&app.project);
        let at = at.replacen("/api/move", "/", 1).replace("//", "/");
        service.until(&at).await;
        app.copies.look(&app.project, app.source()).await
    };
    let (signed, looked) = tokio::join!(signing, again);
    assert!(looked.unwrap_err().contains("under way"));
    assert!(matches!(signed, Ok(View::SignedIn { .. })), "{signed:?}");
    (service, app)
}

#[tokio::test]
async fn a_dialog_that_is_opened_again_does_not_lose_the_pass() {
    let (service, app) = opened_again_during("POST /api/move").await;
    assert!(app.copies.kept_text(&app.project).unwrap().len() > 100);
    app.start().await;
    app.done().await;
    assert!(service.inner().is_finished);
}

#[tokio::test]
async fn the_page_hears_of_the_sign_in_before_the_system_has_answered() {
    let (_service, app) = opened_again_during("GET /api/move/system").await;
    let seen = app.seen.lock().unwrap().clone();
    assert!(
        matches!(seen.first(), Some(View::SignedIn { free: None, .. })),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_second_line_does_not_end_the_first_sign_in() {
    let (service, other) = (Service::start().await, Service::start().await);
    let app = App::new();
    let choice = app.choice().await;
    service.inner().hold = Some(("POST /api/move", ms(700)));
    let (line, second) = (service.line(), other.line());
    let sign_in = |line| {
        let source = app.source();
        app.copies
            .sign_in(&app.project, source, line, &choice, None)
    };
    let later = async {
        service.until("POST /").await;
        sign_in(&second).await
    };
    let (first, second) = tokio::join!(sign_in(&line), later);
    assert!(matches!(first, Ok(View::SignedIn { .. })), "{first:?}");
    assert!(second.unwrap_err().contains("not finished"));
    assert_eq!(other.count(""), 0);
}

#[tokio::test]
async fn a_project_that_is_removed_while_it_signs_in_leaves_nothing_at_the_service() {
    let service = Service::start().await;
    let app = App::new();
    let choice = app.choice().await;
    service.inner().hold = Some(("POST /api/move", ms(700)));
    let line = service.line();
    let signing = app
        .copies
        .sign_in(&app.project, app.source(), &line, &choice, None);
    let removing = async {
        service.until("POST /").await;
        app.copies.remove(&app.project).await;
    };
    let (signed, ()) = tokio::join!(signing, removing);
    assert!(signed.is_err());
    service.until("DELETE /").await;
    assert!(service.inner().is_cancelled);
    assert!(app.copies.kept_text(&app.project).is_none() && app.folder_is_empty());
}

// ── something that was agreed is missing ─────────────────────────────────────

/// One bundle is there when the project gets an empty home.
async fn reset_in_the_middle() -> (Service, App) {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", u32::MAX, 503, json!({"code": "absent"}));
    app.sign_in(&service.line()).await.unwrap();
    app.divide(None);
    app.start().await;
    service.until("PUT /bundles/2").await;
    app.copies.kill_for_tests(&app.project).await;
    let app = app.again();
    std::fs::rename(&app.world.claude, app.world.home.join("before")).unwrap();
    std::fs::create_dir_all(&app.world.claude).unwrap();
    service.inner().instead.clear();
    app.resume().await;
    (service, app)
}

#[tokio::test]
async fn it_is_not_done_when_something_that_was_agreed_is_missing() {
    let (service, app) = reset_in_the_middle().await;
    assert_eq!(
        app.stopped().await,
        ("missing".to_string(), [true, true, false])
    );
    assert_eq!(service.count("POST /place"), 0);
    // Whoever only presses Continue is asked again.
    app.resume().await;
    assert_eq!(app.stopped().await.0, "missing");
    assert_eq!(app.cancel().await, View::None);
    assert!(service.inner().is_cancelled);
}

#[tokio::test]
async fn whoever_has_seen_what_is_missing_can_have_the_rest() {
    let (service, app) = reset_in_the_middle().await;
    let View::Stopped { missing, .. } = app.ended().await else {
        panic!("{:?}", app.view());
    };
    let lack = missing.unwrap();
    assert_eq!(lack.count.files, lack.names.len() as u64);
    assert!(lack.count.files > 5 && lack.count.files < lack.count.of_files);
    let count = (lack.count.conversations, lack.count.of_conversations);
    assert_eq!(count, (2, 2));
    // Another number than what is missing now is no yes.
    app.go_on(Some(lack.count.files - 1)).await;
    assert_eq!(app.stopped().await.0, "missing");
    app.go_on(Some(lack.count.files)).await;
    assert_eq!(app.done().await.stayed, lack.names);
    assert!(service.inner().is_finished);
}

#[tokio::test]
async fn a_conversation_that_was_emptied_since_is_missing() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    // The work of a subagent, too: it had whole lines when it was chosen.
    let main = format!("{}.jsonl", unit(FIRST));
    let work = format!("{}/subagents/agent-a1.jsonl", unit(FIRST));
    for path in [&main, &work] {
        let path = app.world.claude.join(path);
        assert!(std::fs::read(&path).unwrap().contains(&b'\n'));
        std::fs::write(path, "").unwrap();
    }
    app.start().await;
    let View::Stopped {
        problem, missing, ..
    } = app.ended().await
    else {
        panic!("{:?}", app.view());
    };
    assert_eq!(problem.code, "missing");
    assert_eq!(service.count("POST /place"), 0);
    let lack = missing.unwrap();
    assert_eq!((lack.count.files, lack.count.conversations), (2, 1));
    let names: BTreeSet<&str> = lack.names.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from([main.as_str(), work.as_str()]));
    app.go_on(Some(2)).await;
    assert_eq!(app.done().await.stayed, lack.names);
}

/// It was shown and chosen, so nobody may be left to think that it came.
#[tokio::test]
async fn a_conversation_that_never_had_a_whole_line_is_missing() {
    let service = Service::start().await;
    let app = App::new();
    let main = format!("{}.jsonl", unit(FIRST));
    std::fs::write(app.world.claude.join(&main), "{\"no line\"").unwrap();
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    assert_eq!(app.stopped().await.0, "missing");
    assert_eq!(service.count("POST /place"), 0);
}

/// It was nothing when it was chosen, too.
#[tokio::test]
async fn work_without_one_whole_line_is_not_missing() {
    let service = Service::start().await;
    let app = App::new();
    let work = format!("{}/subagents/agent-a1.jsonl", unit(FIRST));
    std::fs::write(app.world.claude.join(&work), "{\"no line\"").unwrap();
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    let stayed = app.done().await.stayed;
    let names: Vec<&str> = stayed.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, [work.as_str()]);
}

// ── others on the way ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_401_of_somebody_else_ends_nothing() {
    let service = Service::start().await;
    let app = App::new();
    service.instead("PUT /bundles/2", 1, 401, json!("<html>sign in here</html>"));
    // Nor one that speaks JSON, too.
    service.instead("POST /bundles/3", 1, 401, json!({"message": "sign in"}));
    // Nor in the usual form of such errors, or with a word that is nearly ours.
    for code in ["invalid_token", "copy_pass_ended ", "Copy_pass_ended"] {
        let error = json!({"error": "invalid_token", "code": code});
        service.instead("PUT /bundles/3", 1, 401, error);
    }
    let error = json!({"error": "invalid_token"});
    service.instead("POST /place", 1, 401, error.clone());
    // Ours, but not with a 401.
    let other = json!({"error": "x", "code": "copy_pass_ended"});
    service.instead("POST /bundles/1/unpack", 1, 503, other);
    app.begun(&service).await;
    assert_eq!(app.stopped().await.0, "copy_pass_ended");
    assert!(app.copies.kept_text(&app.project).is_some());
    app.resume().await;
    app.done().await;
    assert_eq!(app.waited_for(), ["refused"]);
    let seen = app.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|view| matches!(view, View::Going { progress, .. }
        if progress.waiting.as_ref().is_some_and(|waiting| waiting.text.contains("such as a proxy")))));

    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    service.instead("DELETE /", 1, 401, json!("<html>sign in here</html>"));
    service.instead("DELETE /", 1, 401, error);
    // Nobody has cancelled anything.
    for _ in 0..2 {
        assert_eq!(code_of(&app.cancel().await), "not-cancelled");
        assert!(app.copies.kept_text(&app.project).is_some());
    }
    assert_eq!(app.cancel().await, View::None);
    assert!(service.inner().is_cancelled);
}

#[tokio::test]
async fn no_word_of_the_service_gets_into_a_code() {
    let word = format!("x\n[INFO] nobody wrote this {}", "y".repeat(100_000));
    let trouble = json!({"files": 9, "unpacked": 0, "work": "unpack", "trouble": {"code": word}});
    let failure = json!({"files": 9, "unpacked": 0, "failure": {"work": "unpack", "error": word}});
    for (last, status) in [
        (failure, 200),
        (json!({"code": word, "error": "x"}), 409),
        (json!({"code": "failed", "reason": word, "error": "x"}), 409),
    ] {
        let service = Service::start().await;
        let app = App::new();
        app.sign_in(&service.line()).await.unwrap();
        service.instead("GET /", 1, 200, json!({"files": 9, "unpacked": 0}));
        service.instead("POST /bundles/1/unpack", 1, 202, json!({"files": 9}));
        service.instead("GET /", 1, 200, trouble.clone());
        service.instead("GET /", 20, status, last);
        app.start().await;
        let code = app.stopped().await.0;
        for code in app.waited_for().iter().chain([&code]) {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            assert!(code.len() <= 40 && code.chars().all(is_plain), "{code:.60}");
        }
    }
}

// ── a service that never comes to an end ─────────────────────────────────────

#[tokio::test]
async fn a_service_that_says_something_else_each_time_is_not_asked_for_ever() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    service.inner().circle = 1;
    let no = json!({"code": "wrong_bundle"});
    service.instead("POST /bundles/1/unpack", u32::MAX, 409, no);
    app.start().await;
    assert_eq!(app.stopped().await.0, "strange");
    assert!(service.count("GET /") < 40);
}

#[tokio::test]
async fn a_service_that_goes_back_and_forth_is_not_asked_for_ever() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let at = |unpacked: u32| json!({"files": 9, "unpacked": unpacked});
    service.inner().plan = Some(json!({"files": 9, "bytes": 9}));
    for _ in 0..200 {
        service.instead("GET /", 1, 200, at(0));
        service.instead("GET /", 1, 200, at(1));
    }
    service.instead("POST /bundles/1/unpack", u32::MAX, 202, at(0));
    service.instead("POST /place", u32::MAX, 409, json!({"code": "not_placed"}));
    app.start().await;
    assert_eq!(app.stopped().await.0, "strange");
    assert!(service.count("GET /") < 40);
}

#[tokio::test]
async fn a_service_that_loses_what_was_sent_does_not_get_it_for_ever() {
    let service = Service::start().await;
    let app = App::new();
    // Some of it arrives, then all is gone, and so on.
    let some = |received| json!({"code": "wrong_offset", "received": received});
    for _ in 0..200 {
        service.instead("PUT /bundles/1/0", 1, 200, json!({"received": 10}));
        service.instead("PUT /bundles/1/10", 1, 409, some(0));
    }
    app.sign_in(&service.line()).await.unwrap();
    app.start().await;
    assert_eq!(app.stopped().await.0, "strange");
    assert!(service.count("PUT /bundles/1") < 40);
}

#[tokio::test]
async fn a_list_without_an_end_ends() {
    let service = Service::start().await;
    let app = App::new();
    service.inner().is_endless = true;
    app.begun(&service).await;
    app.done().await;
    assert_eq!(service.count("GET /items"), 1);
}

#[tokio::test]
async fn a_list_that_goes_backwards_ends() {
    let service = Service::start().await;
    let app = App::new();
    let one = json!({"kind": "skill", "name": "a", "status": "kept"});
    service.instead("GET /items", 1, 200, json!({"items": [one], "next": 7}));
    service.instead(
        "GET /items",
        u32::MAX,
        200,
        json!({"items": [one], "next": 7}),
    );
    app.begun(&service).await;
    assert_eq!(app.done().await.kept.len(), 2);
}

#[tokio::test]
async fn if_the_end_cannot_be_told_it_is_not_said_that_it_was_heard() {
    // The last two are a proxy's.
    for status in [500, 503, 401, 404] {
        let service = Service::start().await;
        let app = App::new();
        service.instead("POST /finish", u32::MAX, status, json!({"error": "x"}));
        app.begun(&service).await;
        app.ended_unseen().await;
        assert!(!service.inner().is_finished);
        assert!(app.copies.kept_text(&app.project).is_none());
        app.again().ended_unseen().await;
    }
}

#[tokio::test]
async fn nor_is_it_after_cancel() {
    for status in [503, 401, 404] {
        let service = Service::start().await;
        let app = App::new();
        // It is under way when somebody cancels, and then there is another answer.
        service.inner().hold = Some(("POST /api/move/finish", ms(2500)));
        service.instead("POST /finish", u32::MAX, status, json!({"error": "x"}));
        app.begun(&service).await;
        service.until("POST /finish").await;
        service.inner().hold = None;
        app.cancel().await;
        app.ended_unseen().await;
        assert!(!service.inner().is_finished);
        app.again().ended_unseen().await;
    }
}

#[tokio::test]
async fn there_is_a_way_out_while_it_is_put_into_its_place() {
    let service = Service::start().await;
    let app = App::new();
    let placing = json!({"files": 9, "unpacked": 3, "is_placing": true, "work": "place"});
    app.begun(&service).await;
    service.until("POST /bundles/3/unpack").await;
    service.instead("GET /", u32::MAX, 200, placing);
    service.instead("DELETE /", u32::MAX, 409, json!({"code": "placing"}));
    let is_placing =
        |view| matches!(view, View::Going { progress, .. } if progress.stage == Stage::Placing);
    while !is_placing(app.view()) {
        tokio::time::sleep(ms(20)).await;
    }
    let view = app.cancel().await;
    assert_eq!(code_of(&view), "too-late");
    assert_eq!(app.stopped().await.1, [true, false, true]);
    assert_eq!(app.copies.forget(&app.project).await.unwrap(), View::None);
    assert!(app.folder_is_empty());
}

/// All is in its place, and the service is about to hear that it can end it.
async fn at_the_end(status: u16) -> (Service, App) {
    let service = Service::start().await;
    let app = App::new();
    service.instead("POST /finish", u32::MAX, status, json!("<html></html>"));
    app.begun(&service).await;
    service.until("POST /finish").await;
    (service, app)
}

#[tokio::test]
async fn a_copy_that_has_ended_before_the_service_said_so_shows_what_came_of_it() {
    // The answer is lost, or the copy was taken back meanwhile: the pass says the same.
    for is_lost in [true, false] {
        let service = Service::start().await;
        let app = App::new();
        service.inner().instead.push(Instead {
            at: "POST /finish",
            times: 1,
            status: 502,
            body: String::new(),
            headers: Vec::new(),
            is_done: is_lost,
        });
        if !is_lost {
            let ended = json!({"error": "not signed in", "code": "copy_pass_ended"});
            service.instead("POST /finish", 1, 401, ended);
        }
        app.begun(&service).await;
        let there = app.ended_unseen().await;
        assert!(there.placed.files > 0);
        assert!(app.copies.kept_text(&app.project).is_none());
        assert_eq!(app.files(), ["done.json", "lock"]);
        // After a restart, too, until somebody has read it.
        let app = app.again();
        assert_eq!(app.ended_unseen().await, there);
        assert_eq!(app.copies.forget(&app.project).await.unwrap(), View::None);
        assert!(app.folder_is_empty());
    }
}

#[tokio::test]
async fn cancel_while_the_end_is_told_does_not_say_that_it_is_done() {
    let service = Service::start().await;
    let app = App::new();
    // It is done there at once, and nobody here knows yet.
    service.inner().hold = Some(("POST /api/move/finish", ms(2500)));
    app.begun(&service).await;
    service.until("POST /finish").await;
    service.inner().hold = None;
    assert!(service.inner().is_finished);
    assert!(matches!(
        app.cancel().await,
        View::Done {
            is_unseen: true,
            ..
        }
    ));
    assert!(app.ended_unseen().await.placed.files > 0);
    assert!(app.copies.kept_text(&app.project).is_none());
}

#[tokio::test]
async fn cancel_before_the_end_could_be_told_tells_it() {
    let (service, app) = at_the_end(503).await;
    service.inner().instead.clear();
    assert!(matches!(
        app.cancel().await,
        View::Done {
            is_unseen: false,
            ..
        }
    ));
    assert!(service.inner().is_finished && !service.inner().is_cancelled);
}

#[tokio::test]
async fn an_app_that_is_closed_while_the_end_is_told_knows_what_came_of_it() {
    let (service, app) = at_the_end(503).await;
    app.copies.kill_for_tests(&app.project).await;
    let app = app.again();
    // Whether the service has heard it, nobody knows.
    assert!(app.ended_unseen().await.placed.files > 0);
    assert!(app.copies.kept_text(&app.project).is_none());
    assert_eq!(app.files(), ["done.json", "lock"]);
    drop(service);
}

/// Such as after going back to a snapshot in that moment.
#[tokio::test]
async fn what_is_not_in_its_place_any_more_is_not_done() {
    let (service, app) = at_the_end(503).await;
    {
        let mut inner = service.inner();
        inner.instead.clear();
        (inner.is_placing, inner.is_placed) = (false, false);
    }
    service.instead("POST /finish", 1, 409, json!({"code": "not_placed"}));
    assert_eq!(app.cancel().await, View::None);
    assert!(service.inner().is_cancelled && app.folder_is_empty());

    // The same without Cancel, and the app is closed then.
    let service = Service::start().await;
    let app = App::new();
    service.instead("POST /finish", 1, 409, json!({"code": "not_placed"}));
    app.sign_in(&service.line()).await.unwrap();
    app.divide(Some(3));
    service.inner().hold = Some(("POST /api/move/finish", ms(1500)));
    app.start().await;
    service.until("POST /finish").await;
    service.instead("GET /", u32::MAX, 503, json!({"code": "absent"}));
    while !app.waited_for().contains(&"absent".to_string()) {
        tokio::time::sleep(ms(20)).await;
    }
    app.copies.kill_for_tests(&app.project).await;
    let app = app.again();
    assert_eq!(
        app.stopped().await,
        ("app-ended".to_string(), [true, true, false])
    );
    assert!(app.copies.kept_text(&app.project).is_some());
}

// ── ways that no test had gone ───────────────────────────────────────────────

#[tokio::test]
async fn a_pass_is_only_used_for_the_copy_that_it_is_from() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let kept = app.copies.kept_text(&app.project).unwrap();
    let mut kept: Value = serde_json::from_str(&kept).unwrap();
    kept["copy"] = json!(uuid::Uuid::new_v4().to_string());
    let keep = memory();
    let Keep::Memory(all) = &keep else {
        unreachable!()
    };
    let other = kept.to_string();
    all.lock()
        .unwrap()
        .insert(app.project.clone(), other.clone());
    // After a restart.
    let copies = open(&app.world, keep, &app.seen);
    assert_eq!(code_of(&copies.view(&app.project)), "no-pass");
    // And while it is shown.
    let Keep::Memory(all) = app.copies.kept_for_tests() else {
        unreachable!()
    };
    all.lock().unwrap().insert(app.project.clone(), other);
    let before = service.count("");
    let started = app
        .copies
        .start(&app.project, app.source(), Notes::Beside)
        .await;
    assert!(started.is_err());
    assert_eq!(service.count(""), before);
}

#[tokio::test]
async fn a_service_that_does_not_know_our_form_gets_nothing() {
    let service = Service::start().await;
    let app = App::new();
    service.inner().room["formats"] = json!([2, 3]);
    let view = app.sign_in(&service.line()).await.unwrap();
    assert_eq!(code_of(&view), "other_format");
    assert_eq!(app.stopped().await.1, [false, true, false]);
    let start = app
        .copies
        .start(&app.project, app.source(), Notes::Beside)
        .await;
    assert!(start.is_err());
    assert_eq!(service.count("PUT"), 0);
}

#[tokio::test]
async fn a_copy_that_was_taken_back_on_the_page_is_over() {
    for back in [json!({"back": {}}), json!({"work": "take-back"})] {
        let service = Service::start().await;
        let app = App::new();
        app.sign_in(&service.line()).await.unwrap();
        service.instead("GET /", u32::MAX, 200, back);
        app.start().await;
        let over = ("taken-back".to_string(), [false, false, true]);
        assert_eq!(app.stopped().await, over);
        assert!(app.folder_is_empty());
        assert!(app.copies.kept_text(&app.project).is_none());
    }
}

#[tokio::test]
async fn why_nothing_goes_on_is_told() {
    let service = Service::start().await;
    let app = App::new();
    app.sign_in(&service.line()).await.unwrap();
    let shut = json!({"files": 9, "unpacked": 0, "work": "unpack", "trouble": {"code": "shut"}});
    service.instead("GET /", 3, 200, shut);
    app.start().await;
    app.done().await;
    assert_eq!(app.waited_for(), ["shut"]);
}

#[tokio::test]
async fn a_plan_that_is_not_taken_can_only_be_cancelled() {
    for code in ["other_plan", "wrong_plan", "too_much"] {
        let service = Service::start().await;
        let app = App::new();
        app.sign_in(&service.line()).await.unwrap();
        service.instead("PUT /plan", 1, 409, json!({"code": code}));
        app.start().await;
        let stuck = (code.to_string(), [false, true, false]);
        assert_eq!(app.stopped().await, stuck);
        assert_eq!(app.cancel().await, View::None);
    }
}

#[tokio::test]
async fn pieces_that_arrive_damaged_each_time_stop_it() {
    let service = Service::start().await;
    let app = App::new();
    let damaged = json!({"code": "wrong_checksum"});
    service.instead("PUT /bundles/1/", u32::MAX, 422, damaged);
    app.begun(&service).await;
    assert_eq!(
        app.stopped().await,
        ("wrong_checksum".to_string(), [true, true, false])
    );
    assert!(service.count("PUT /bundles/1/") < 20);
}

#[tokio::test]
async fn what_cannot_be_placed_cannot_be_cancelled_but_put_away() {
    let failure = json!({"work": "place", "error": "refused", "why": "bad"});
    let placing = json!({"files": 9, "unpacked": 3, "is_placing": true, "failure": failure});
    let refused = json!({"code": "failed", "reason": "wrong-user"});
    // Before it has begun it can still be cancelled.
    for (at, status, body, can) in [
        ("GET /", 200, placing, [true, false, true]),
        ("POST /place", 409, refused, [true, true, false]),
    ] {
        let service = Service::start().await;
        let app = App::new();
        app.begun(&service).await;
        service.until("POST /bundles/3/unpack").await;
        service.instead(at, u32::MAX, status, body);
        assert_eq!(app.stopped().await.1, can, "{at}");
        let end = match can[1] {
            true => app.copies.cancel(&app.project).await,
            false => app.copies.forget(&app.project).await,
        };
        assert_eq!(end.unwrap(), View::None);
    }
}

#[tokio::test]
async fn what_a_service_says_at_the_sign_in_is_looked_at() {
    let service = Service::start().await;
    let app = App::new();
    let name = "gar\u{202e}den\n".repeat(100);
    service.inner().system = json!({"id": 1, "name": name});
    let view = app.sign_in(&service.line()).await.unwrap();
    let View::SignedIn { to, .. } = view else {
        panic!("{view:?}")
    };
    assert!(to.system.starts_with("gar") && to.system.chars().count() <= 101);
    assert!(!to.system.contains(['\u{202e}', '\n']));

    let service = Service::start().await;
    let app = App::new();
    let bad = json!({"pass": super::service::PASS, "id": "../x", "system": {"name": "a"}});
    service.instead("POST /", 1, 201, bad);
    let error = app.sign_in(&service.line()).await.unwrap_err();
    assert!(error.contains("does not understand"), "{error}");
    assert!(app.copies.kept_text(&app.project).is_none());
}

#[tokio::test]
async fn a_host_is_not_taken_for_a_certificate() {
    let app = App::new();
    let line = format!("https://certificates.invalid/move#{CODE}");
    let error = app.sign_in(&line).await.unwrap_err();
    assert!(error.contains("cannot be reached"), "{error}");
}

#[tokio::test]
async fn the_whole_address_is_shown() {
    let line = format!("https://example.com/~mallory/move#{CODE}");
    let (address, _) = crate::move_to_web::client::read_line(&line).unwrap();
    assert_eq!(address.host(), "example.com/~mallory");
}
