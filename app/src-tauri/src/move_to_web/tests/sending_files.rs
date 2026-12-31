//! The way of a copy with files of the project, with the small service: two pieces at once,
//! breaks at each piece, a service that cannot take files, and what the page hears.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::json;

use super::folders::{agreed, only, strings};
use super::project::{a_key, choice, is_there, project, there, Sent};
use super::secrets::{listen_to_the_log, log_so_far};
use super::sending::{memory, open_with, App, FAST};
use super::service::{Service, CODE};
use super::*;
use crate::move_to_web::copies::View;
use crate::move_to_web::folders::choose::Choice as FolderChoice;
use crate::move_to_web::run::{Notes, Outcome, Timing};

/// What does not get smaller by packing.
fn noise(kilobytes: usize) -> String {
    (0..kilobytes << 5)
        .map(|_| uuid::Uuid::new_v4().simple().to_string())
        .collect()
}

/// Conversations and all that, if there are any, and these folders.
fn world_with(kilobytes: usize) -> World {
    let world = project();
    for name in ["one", "two"] {
        world.work(&format!("shed/{name}.txt"), noise(kilobytes / 2));
    }
    world
}

impl App {
    pub(super) async fn sign_in_files(
        &self,
        line: &str,
        files: &FolderChoice,
    ) -> Result<View, String> {
        let home = self.choice().await;
        let has_more = !home.conversations.is_empty();
        let home = if has_more { home } else { Choice::default() };
        let shown = self.copies.look_files(&self.project, self.source());
        assert!(!shown.await.unwrap().folders.is_empty());
        let copies = &self.copies;
        copies
            .sign_in(&self.project, self.source(), line, &home, Some(files))
            .await
    }

    /// As far as "Start".
    async fn begun_with(&self, service: &Service, files: &FolderChoice) {
        let view = self.sign_in_files(&service.line(), files).await.unwrap();
        assert!(matches!(view, View::SignedIn { files: Some(_), .. }));
        self.start().await;
    }

    fn timed(world: World, timing: Timing) -> App {
        let mut app = App::of(world, memory());
        app.copies = open_with(&app.world, memory(), &app.seen, timing);
        app
    }

    pub(super) async fn without_files(&self) -> Result<View, String> {
        let source = self.source();
        self.copies.without_files(&self.project, source).await
    }
}

/// What came is put into its place by the real program.
fn arrives(service: &Service) -> Option<tempfile::TempDir> {
    let inner = service.inner();
    let plan = inner.plan.clone().unwrap();
    assert_eq!(plan["format"], 2);
    assert!(inner.too_early.is_empty(), "{:?}", inner.too_early);
    Sent(inner.raw.clone()).arrives_well(&plan)
}

// ── the whole way ────────────────────────────────────────────────────────────

#[tokio::test]
async fn files_of_the_project_go_the_whole_way_and_nothing_stays_here() {
    let service = Service::start().await;
    service.takes_files();
    {
        let mut inner = service.inner();
        inner.places.insert("shop".into(), Some(1));
        inner.places.insert("shed".into(), Some(3));
        inner.places.insert("list.txt".into(), Some(1));
        inner.items.extend([
            json!({"kind": "folder", "name": "shop", "status": "placed", "to": "shop-desktop", "why": "taken", "files": 9,
                "bytes": 90, "links": 1, "repositories": 1, "filtered": 2, "differs": [{"repository": "shop", "what": ["changed"]}],
                "differs_more": 1}),
            json!({"kind": "folder", "name": "shed", "status": "placed", "files": 2, "bytes": 4, "history": {"repository": "shed", "why": "index"}}),
            json!({"kind": "file", "name": format!("list-{}.txt", a_key()), "status": "kept", "why": "other"}),
        ]);
    }
    let app = App::of(project(), memory());
    let view = app.sign_in_files(&service.line(), &choice()).await.unwrap();
    let View::SignedIn {
        files: Some(files),
        trouble: None,
        ..
    } = &view
    else {
        panic!("{view:?}");
    };
    assert_eq!(files.is_possible, Some(true));
    assert_eq!(files.free, Some(50_000_000_000));
    assert!(files.needed > 512 << 20 && !files.has_more);
    let taken = files.taken.iter();
    let taken: Vec<_> = taken
        .map(|one| (one.name.as_str(), one.is_folder, one.to.as_deref()))
        .collect();
    let asked = [
        ("shed", true, Some("shed-desktop-3")),
        ("shop", true, Some("shop-desktop")),
        ("list.txt", false, None),
    ];
    assert_eq!(taken, asked);

    app.start().await;
    let outcome = app.done().await;
    assert!(outcome.stayed.is_empty() && outcome.failed.is_empty());
    let names: Vec<_> = outcome
        .folders
        .iter()
        .map(|one| one.name.as_str())
        .collect();
    assert_eq!(&names[..2], ["shop", "shed"]);
    assert!(!names[2].contains(&a_key()), "{names:?}");
    let shop = &outcome.folders[0];
    assert_eq!(shop.to.as_deref(), Some("shop-desktop"));
    assert_eq!((shop.differs_more, shop.filtered), (1, 2));
    let changed = ("shop".to_string(), vec!["changed".to_string()]);
    assert_eq!(shop.differs, [changed]);
    let lost = outcome.folders[1].history.as_ref().unwrap();
    assert_eq!(
        (lost.repository.as_str(), lost.why.as_str()),
        ("shed", "index")
    );
    assert_eq!(app.files(), ["done.json", "lock"]);
    let plan = service.inner().plan.clone().unwrap();
    assert_eq!(plan["files"], plan["workspace_files"]);
    if let Some(root) = arrives(&service) {
        assert_eq!(there(&root, "shop/a.txt"), "changed\n");
        assert!(is_there(&root, "list.txt"));
    }
}

#[tokio::test]
async fn ticks_are_added_up_and_ask_for_a_yes() {
    let world = project();
    world.work("shed/.envrc", "x\n");
    world.work("shop/id_ed25519", "x\n");
    world.commit("shop", "a key");
    let app = App::of(world, memory());
    let check = |choice: FolderChoice| {
        let app = &app;
        async move {
            let copies = &app.copies;
            let checked = copies.check_files(&app.project, app.source(), &choice);
            checked.await
        }
    };
    let error = check(only(&["shed"])).await.unwrap_err();
    assert!(error.contains("Look through"), "{error}");
    let looked = app.copies.look_files(&app.project, app.source()).await;
    assert_eq!(looked.unwrap().folders.len(), 2);
    let open = check(only(&["shed"])).await.unwrap();
    let runs: Vec<_> = open
        .runs
        .iter()
        .map(|one| one.thing.path.as_str())
        .collect();
    // The rest of the folder comes without it.
    assert_eq!((runs, open.files), (vec!["shed/.envrc"], 2));
    assert_eq!(open.here.files.names, ["shed/.envrc"]);
    let yes = FolderChoice {
        runs: strings(&["shed/.envrc"]),
        ..only(&["shed"])
    };
    let checked = check(yes).await.unwrap();
    assert!(checked.runs.is_empty());
    assert_eq!((checked.files, checked.bytes), (3, 6));
    assert_eq!(checked.folders[0].path, "shed");
    assert_eq!(check(FolderChoice::default()).await.unwrap().files, 0);
    // Without a yes to its history the files come, and that is said.
    let without = check(only(&["shop"])).await.unwrap().without_yes;
    assert_eq!(without.len(), 1);
    assert_eq!(without[0].path, "shop");
    let with = check(agreed(&["shop"], &["shop"])).await.unwrap();
    assert!(with.without_yes.is_empty() && with.files > 0);
    // Nobody can name something that was not found, or is somewhere else.
    for odd in ["../home", "/etc", "shed/..", "nowhere"] {
        assert!(check(only(&[odd])).await.is_err(), "{odd}");
    }
    // The page is closed: then nothing of it is kept.
    app.copies.stop_looking(&app.project);
    assert!(check(only(&["shed"])).await.is_err());
}

/// The page leaves these out by itself. If it does not, nothing goes: nobody has seen a tick.
#[tokio::test]
async fn a_choice_with_something_that_the_page_did_not_show_as_ticked_is_refused() {
    let service = Service::start().await;
    service.takes_files();
    let world = project();
    world.work("shop/ignored/id_rsa", "x\n");
    world.work("shop/.env", "x\n");
    world.work("shop/.envrc", "x\n");
    world.work("shed/.envrc", "x\n");
    world.repository("shop/node_modules/tool");
    world.work("shop/node_modules/index.js", "x\n");
    world.work("id_rsa", "x\n");
    let app = App::of(world, memory());
    let look = app.copies.look_files(&app.project, app.source());
    look.await.unwrap();
    let check = |choice: FolderChoice| {
        let app = &app;
        async move {
            let check = app.copies.check_files(&app.project, app.source(), &choice);
            check.await
        }
    };
    let with = |change: &dyn Fn(&mut FolderChoice)| {
        let mut choice = only(&["shop"]);
        change(&mut choice);
        choice
    };
    type Change = Box<dyn Fn(&mut FolderChoice)>;
    let odd: Vec<(&str, Change)> = vec![
        // Its line is off, so the page says nothing of it.
        (
            "shop/ignored/id_rsa",
            Box::new(|one| one.keys = strings(&["shop/ignored/id_rsa"])),
        ),
        (
            "shop/node_modules/tool",
            Box::new(|one| one.history = strings(&["shop/node_modules/tool"])),
        ),
        (
            "shop/node_modules/tool",
            Box::new(|one| {
                one.more = strings(&["shop/node_modules"]);
                one.history = strings(&["shop/node_modules/tool"]);
            }),
        ),
        // Its folder is off.
        (
            "shop/.env",
            Box::new(|one| {
                one.folders = strings(&["shed"]);
                one.keys = strings(&["shop/.env"]);
            }),
        ),
        (
            "shop/ignored",
            Box::new(|one| {
                one.folders = strings(&["shed"]);
                one.more = strings(&["shop/ignored"]);
            }),
        ),
        ("id_rsa", Box::new(|one| one.keys = strings(&["id_rsa"]))),
        // Nobody was asked about it, or only with other ticks.
        (
            "shop/.envrc",
            Box::new(|one| one.runs = strings(&["shop/.envrc"])),
        ),
    ];
    for (name, change) in &odd {
        let choice = with(change);
        let error = check(choice.clone()).await.unwrap_err();
        assert!(
            error.starts_with(&format!("{name} would come too")),
            "{error}"
        );
        let home = Choice::default();
        let line = service.line();
        let sign_in = app
            .copies
            .sign_in(&app.project, app.source(), &line, &home, Some(&choice));
        let error = sign_in.await.unwrap_err();
        assert!(
            error.starts_with(&format!("{name} would come too")),
            "{error}"
        );
    }
    let yes = |one: &mut FolderChoice| one.runs = strings(&["shop/.envrc"]);
    assert_eq!(check(with(&|_| {})).await.unwrap().runs.len(), 1);
    assert!(check(with(&yes)).await.unwrap().runs.is_empty());
    // Nobody was asked about the second one.
    let unasked = |one: &mut FolderChoice| one.runs = strings(&["shop/.envrc", "shop/.mcp.json"]);
    let error = check(with(&unasked)).await.unwrap_err();
    assert!(
        error.starts_with("shop/.mcp.json would come too"),
        "{error}"
    );
    // The yes was for these ticks. With one more it is asked anew.
    let more = |one: &mut FolderChoice| one.keys = strings(&["shop/.env"]);
    let both = |one: &mut FolderChoice| {
        yes(one);
        more(one);
    };
    assert!(check(with(&both)).await.is_err());
    assert_eq!(check(with(&more)).await.unwrap().runs.len(), 1);
    assert!(check(with(&both)).await.is_ok());
    assert!(check(with(&yes)).await.is_err());
    // As soon as the line is ticked, all that is in it can be.
    let all = |one: &mut FolderChoice| {
        // The repository has a line of its own in the other one, and that is what counts.
        one.more = strings(&["shop/ignored", "shop/node_modules/tool"]);
        one.keys = strings(&["shop/ignored/id_rsa"]);
        one.history = strings(&["shop", "shop/node_modules/tool"]);
    };
    check(with(&all)).await.unwrap();
    assert_eq!(service.count("POST /"), 0);
}

/// The page asks again as soon as a tick is changed, and does not wait for the answer.
#[tokio::test]
async fn a_new_question_ends_the_one_before_and_gets_its_answer() {
    let world = project();
    world.work("shed/node_modules/x/a.js", "1\n");
    let (begun, go) = (world.home.join("begun"), world.home.join("go"));
    let app = App::of(world, memory());
    let look = app.copies.look_files(&app.project, app.source());
    look.await.unwrap();
    // Only the first has something to read, and waits for longer than the test may take.
    let wait = format!(
        ": > '{}'; n=0; while [ ! -e '{}' ] && [ $n -lt 1200 ]; do sleep 0.1; n=$((n + 1)); done\nprintf '%s",
        begun.display(),
        go.display()
    );
    let script = super::super::inside::PACK_PROJECT;
    let script = script.replacen("printf '%s", &wait, 1);
    app.world.instead("--hard-dereference", &script);
    let first = FolderChoice {
        more: strings(&["shed/node_modules"]),
        ..only(&["shed"])
    };
    let choice = only(&["shed"]);
    let first = app.copies.check_files(&app.project, app.source(), &first);
    let second = async {
        while !begun.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let check = app.copies.check_files(&app.project, app.source(), &choice);
        check.await
    };
    let both = async { tokio::join!(first, second) };
    let both = tokio::time::timeout(Duration::from_secs(60), both).await;
    std::fs::write(&go, "").unwrap();
    let (first, second) = both.unwrap();
    assert!(first.is_err());
    assert_eq!(second.unwrap().folders[0].path, "shed");
}

#[tokio::test]
async fn if_nothing_is_left_without_a_yes_no_code_is_used() {
    let service = Service::start().await;
    service.takes_files();
    let world = project();
    world.work("odd/.envrc", "x\n");
    let app = App::of(world, memory());
    let error = app.sign_in_files(&service.line(), &only(&["odd"])).await;
    assert!(error.is_err());
    assert_eq!(service.count("POST /"), 0);
}

/// Nobody said yes to it, and that holds until the end, also for what is new in it by then.
#[tokio::test]
async fn what_can_run_something_stays_without_a_yes_and_is_named_at_the_end() {
    let service = Service::start().await;
    service.takes_files();
    let world = project();
    let runs = "---\nname: x\nhooks:\n  Stop: []\n---\n";
    world.work("shop/.claude/skills/one/SKILL.md", runs);
    world.work("shop/.claude/skills/one/help.txt", "help\n");
    world.work("shop/.mcp.json", "{}\n");
    world.work("shop/.env", "x\n");
    world.commit("shop", "more");
    world.work("shop/node_modules/x/index.js", "1\n");
    let app = App::of(world, memory());
    let choice = FolderChoice {
        runs: BTreeSet::new(),
        ..choice()
    };
    app.sign_in_files(&service.line(), &choice).await.unwrap();
    // It is no such skill any more, and has another file.
    app.world
        .work("shop/.claude/skills/one/SKILL.md", "Waters the garden\n");
    app.world.work("shop/.claude/skills/one/new.txt", "new\n");
    app.start().await;
    let outcome = app.done().await;
    assert_eq!(outcome.stayed, []);
    let files = ["shop/.env", "shop/.claude/skills/one", "shop/.mcp.json"];
    assert_eq!(outcome.here.files.names[..3], files);
    assert_eq!(outcome.here.again.names, ["shop/node_modules"]);
    let Some(root) = arrives(&service) else {
        return;
    };
    assert!(is_there(&root, "shop/a.txt"));
    for path in [".claude", ".mcp.json", "node_modules", ".env"] {
        assert!(!is_there(&root, &format!("shop/{path}")), "{path}");
    }
}

// ── two at once ──────────────────────────────────────────────────────────────

/// A line on which each piece takes long, however many there are.
fn over_a_long_line(service: &Service) {
    let mut inner = service.inner();
    inner.takes = Duration::from_millis(300);
    inner.says = Some((20, 0));
}

const SOON: Timing = Timing {
    measure: 1 << 20,
    ..FAST
};

#[tokio::test]
async fn two_pieces_go_at_once_and_the_second_may_come_first() {
    let service = Service::start().await;
    service.takes_files();
    over_a_long_line(&service);
    service.inner().late = Duration::from_millis(150);
    let app = App::timed(world_with(12 << 10), SOON);
    app.begun_with(&service, &choice()).await;
    app.done().await;
    assert_eq!(service.most_under_way(), 2);
    assert!(service.inner().aheads >= 5, "{}", service.inner().aheads);
    // Nothing was sent twice.
    let inner = service.inner();
    let all: usize = inner.raw.iter().map(Vec::len).sum();
    assert_eq!(inner.bytes, all);
    drop(inner);
    arrives(&service);
}

#[tokio::test]
async fn a_service_that_takes_one_piece_after_another_gets_them_so() {
    for at_once in [None, Some(1)] {
        let service = Service::start().await;
        service.takes_files();
        service.inner().at_once = at_once;
        over_a_long_line(&service);
        let app = App::timed(world_with(5 << 10), SOON);
        app.begun_with(&service, &choice()).await;
        app.done().await;
        assert_eq!(service.most_under_way(), 1, "{at_once:?}");
    }
}

#[tokio::test]
async fn where_two_are_no_faster_one_goes_after_another() {
    let service = Service::start().await;
    service.takes_files();
    // The line is full: each piece waits until the one before it is through.
    {
        let mut inner = service.inner();
        inner.says = Some((20, 0));
        inner.one_line = true;
    }
    let app = App::timed(world_with(10 << 10), SOON);
    app.begun_with(&service, &choice()).await;
    app.done().await;
    let inner = service.inner();
    // Only as many as it takes to find that out.
    let asked = inner.asked_ahead;
    assert!((1..=4).contains(&asked), "{asked} ahead");
    assert!(inner.pieces.len() >= 10, "{} pieces", inner.pieces.len());
}

/// Whoever types is slowed down by each piece in front of his keys.
#[tokio::test]
async fn while_somebody_types_no_second_one_goes_beside_the_first() {
    let service = Service::start().await;
    service.takes_files();
    over_a_long_line(&service);
    service.inner().types_from = 7;
    let timing = Timing {
        felt: Duration::ZERO,
        ..SOON
    };
    let app = App::timed(world_with(12 << 10), timing);
    app.begun_with(&service, &choice()).await;
    app.done().await;
    let inner = service.inner();
    assert!(inner.asked_ahead > 0, "never two");
    // The last piece of all can be a small one.
    assert!(inner.small_ahead <= 1, "{} small ones", inner.small_ahead);
}

// ── breaks ───────────────────────────────────────────────────────────────────

/// The line breaks at each of these pieces once: before it came, or before its answer.
async fn it_breaks_at(pieces: std::ops::Range<usize>, is_done: bool, status: u16) {
    // Half of the time is waiting.
    let all = pieces.map(|at| it_breaks_at_one(at, is_done, status));
    futures_util::future::join_all(all).await;
}

async fn it_breaks_at_one(at: usize, is_done: bool, status: u16) {
    let service = Service::start().await;
    service.takes_files();
    over_a_long_line(&service);
    {
        let mut inner = service.inner();
        (inner.takes, inner.late) = (Duration::from_millis(60), Duration::from_millis(20));
        inner.breaks = Some((at, status, is_done));
    }
    let timing = Timing {
        measure: 512 << 10,
        ..FAST
    };
    let world = project();
    let noise = |_| uuid::Uuid::new_v4().into_bytes();
    let noise: Vec<u8> = (0..(11 << 20) / 32).flat_map(noise).collect();
    world.work("shed/one.bin", noise);
    let app = App::timed(world, timing);
    app.begun_with(&service, &choice()).await;
    app.done().await;
    assert!(service.inner().breaks.is_none(), "piece {at} never came");
    arrives(&service);
}

#[tokio::test]
async fn after_a_break_before_one_of_the_first_pieces_it_arrives_whole() {
    it_breaks_at(0..5, false, 502).await;
}

#[tokio::test]
async fn after_a_break_before_a_later_piece_it_arrives_whole() {
    it_breaks_at(5..10, false, 502).await;
}

#[tokio::test]
async fn after_a_break_before_the_answer_to_one_of_the_first_pieces_it_arrives_whole() {
    it_breaks_at(0..5, true, 502).await;
}

#[tokio::test]
async fn after_a_break_before_the_answer_to_a_later_piece_it_arrives_whole() {
    it_breaks_at(5..10, true, 502).await;
}

#[tokio::test]
async fn if_one_of_the_first_pieces_has_to_wait_it_arrives_whole() {
    it_breaks_at(0..5, false, 429).await;
}

#[tokio::test]
async fn if_a_later_piece_has_to_wait_it_arrives_whole() {
    it_breaks_at(5..10, false, 429).await;
}

#[tokio::test]
async fn closed_in_the_middle_it_goes_on_and_brings_what_was_changed_since() {
    let service = Service::start().await;
    service.takes_files();
    over_a_long_line(&service);
    let app = App::timed(world_with(8 << 10), SOON);
    app.begun_with(&service, &choice()).await;
    while service.inner().pieces.len() < 5 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    app.copies.kill_for_tests(&app.project).await;
    let sent = service.inner().bytes;
    let copies = open_with(&app.world, app.copies.kept_for_tests(), &app.seen, SOON);
    let app = App { copies, ..app };
    app.world.work("shed/a.txt", "since then\n");
    assert_eq!(
        app.stopped().await,
        ("app-ended".into(), [true, true, false])
    );
    app.resume().await;
    app.done().await;
    let all: usize = service.inner().raw.iter().map(Vec::len).sum();
    // Only what was on its way at that moment came twice.
    assert!(service.inner().bytes <= all + (1 << 20), "{sent} of {all}");
    if let Some(root) = arrives(&service) {
        assert_eq!(there(&root, "shed/a.txt"), "since then\n");
    }
}

// ── what passes, and what does not ───────────────────────────────────────────

#[tokio::test]
async fn it_never_says_that_more_is_done_than_there_is() {
    let service = Service::start().await;
    service.takes_files();
    let world = project();
    // It never rests, so it is sent more than once.
    let log = world.workspace.join("shed/a.txt");
    world.before_tar(&format!("echo more >> '{}'", log.display()), false);
    let app = App::of(world, memory());
    app.begun_with(&service, &choice()).await;
    app.done().await;
    let seen = app.seen.lock().unwrap();
    let steps = seen.iter().filter_map(|view| match view {
        View::Going { progress, .. } => Some((progress.done, progress.all)),
        _ => None,
    });
    let steps: Vec<(u64, u64)> = steps.collect();
    assert!(steps.iter().all(|(done, all)| done <= all), "{steps:?}");
    assert!(steps.last().unwrap().1 > steps[0].1, "{steps:?}");
}

#[tokio::test]
async fn a_full_system_is_waited_for_until_there_is_room() {
    let service = Service::start().await;
    service.takes_files();
    let full = json!({"code": "no_room", "needed": 5u64 << 30, "free": 7, "disk": "workspace"});
    service.instead("PUT /plan", 3, 507, full.clone());
    service.instead("PUT /bundles", 2, 507, full);
    let app = App::of(project(), memory());
    app.begun_with(&service, &choice()).await;
    let failed = |error: &str| {
        json!({"files": 9, "unpacked": 0,
            "failure": {"work": "unpack", "error": error, "needed": 9, "free": 7, "disk": "home"}})
    };
    service.until("POST /bundles/1").await;
    service.instead("GET /", 2, 200, failed("no-room"));
    service.instead("GET /", 2, 200, failed("time"));
    app.done().await;
    assert!(app.waited_for().iter().any(|code| code == "no-room"));
    let seen = app.seen.lock().unwrap();
    let texts: Vec<String> = seen
        .iter()
        .filter_map(|view| match view {
            View::Going { progress, .. } => Some(progress.waiting.as_ref()?.text.clone()),
            _ => None,
        })
        .collect();
    let has = |words: &str| texts.iter().any(|text| text.contains(words));
    assert!(has("5.0 GB are needed, and 7 B are free"), "{texts:?}");
    assert!(has("on the disk with the projects"), "{texts:?}");
    assert!(has("it goes on by itself"), "{texts:?}");
    assert!(!has("then continue"), "{texts:?}");
}

/// Somebody at a service of before, or one where it is switched off.
#[tokio::test]
async fn a_service_without_files_gets_none_and_the_rest_if_somebody_wants_that() {
    let service = Service::start().await;
    let world = World::filled();
    world.work("shed/a.txt", "a\n");
    let app = App::of(world, memory());
    let view = app.sign_in_files(&service.line(), &only(&["shed"])).await;
    let View::SignedIn {
        files: Some(files), ..
    } = view.unwrap()
    else {
        panic!("{:?}", app.view());
    };
    assert_eq!((files.is_possible, files.has_more), (Some(false), true));
    let source = app.source();
    let start = app.copies.start(&app.project, source, Notes::Beside);
    let error = start.await.unwrap_err();
    assert!(
        error.contains("cannot take files of the project"),
        "{error}"
    );
    assert_eq!(service.count("PUT /plan"), 0);
    assert_eq!(service.count("POST /look"), 0);

    let view = app.without_files().await.unwrap();
    assert!(
        matches!(
            view,
            View::SignedIn {
                files: None,
                free: Some(_),
                ..
            }
        ),
        "{view:?}"
    );
    app.start().await;
    let outcome: Outcome = app.done().await;
    assert!(outcome.stayed.is_empty());
    let inner = service.inner();
    let plan = inner.plan.clone().unwrap();
    assert_eq!(plan["format"], 1);
    assert_eq!(plan.as_object().unwrap().len(), 5, "{plan}");
    let paths = inner.files.iter().flatten().map(|file| &file.path);
    assert!(!paths.clone().any(|path| path.contains("shed")));
    assert!(paths.count() > 5);
}

/// It is switched off after it has said what it takes.
#[tokio::test]
async fn a_service_that_refuses_the_plan_with_files_has_none() {
    let service = Service::start().await;
    service.takes_files();
    service.instead("PUT /plan", 1, 409, json!({"code": "other_format"}));
    let app = App::of(project(), memory());
    app.begun_with(&service, &choice()).await;
    assert_eq!(app.stopped().await.0, "no-files");
}

/// It is switched off between the sign-in and "Start".
#[tokio::test]
async fn files_that_cannot_go_any_more_stop_it_before_anything_is_sent() {
    let service = Service::start().await;
    service.takes_files();
    let world = World::filled();
    world.work("shed/a.txt", "a\n");
    let app = App::of(world, memory());
    let line = service.line();
    app.sign_in_files(&line, &only(&["shed"])).await.unwrap();
    service.inner().room["formats"] = json!([1]);
    app.start().await;
    assert_eq!(
        app.stopped().await,
        ("no-files".into(), [true, true, false])
    );
    assert_eq!(service.count("PUT /plan"), 0);
    // An administrator has not done anything yet.
    app.resume().await;
    assert_eq!(app.stopped().await.0, "no-files");
    let going = app.without_files().await.unwrap();
    assert!(matches!(going, View::Going { .. }), "{going:?}");
    app.done().await;
    assert_eq!(service.inner().plan.clone().unwrap()["format"], 1);
}

#[tokio::test]
async fn files_alone_are_nothing_without_files() {
    let service = Service::start().await;
    let app = App::of(project(), memory());
    let view = app.sign_in_files(&service.line(), &choice()).await.unwrap();
    assert!(matches!(&view, View::SignedIn { files: Some(files), .. } if !files.has_more));
    assert!(app.without_files().await.is_err());
    assert_eq!(app.view(), view);
    assert_eq!(app.cancel().await, View::None);
}

/// Until the system has said what is there already, nobody knows what would go beside it.
#[tokio::test]
async fn nothing_begins_before_the_system_was_asked_which_names_are_taken() {
    let service = Service::start().await;
    service.takes_files();
    let app = App::of(project(), memory());
    let off = json!({"code": "not_connected"});
    service.instead("POST /look", 1, 503, off);
    let view = app.sign_in_files(&service.line(), &choice()).await.unwrap();
    let View::SignedIn {
        trouble: Some(_),
        files: Some(files),
        ..
    } = view
    else {
        panic!("{view:?}");
    };
    assert_eq!(files.is_possible, None);
    let source = app.source();
    let start = app.copies.start(&app.project, source, Notes::Beside);
    assert!(start.await.unwrap_err().contains("Ask it again"));
    app.copies.ask_room(&app.project).await.unwrap();
    app.start().await;
    app.done().await;
}

#[tokio::test]
async fn what_is_missing_is_asked_about_and_looked_for_again() {
    let service = Service::start().await;
    service.takes_files();
    let app = App::of(project(), memory());
    let line = service.line();
    app.sign_in_files(&line, &choice()).await.unwrap();
    let (here, away) = (
        app.world.workspace.join("shed"),
        app.world.home.join("shed"),
    );
    std::fs::rename(&here, &away).unwrap();
    app.start().await;
    let View::Stopped {
        missing: Some(lack),
        ..
    } = app.ended().await
    else {
        panic!("{:?}", app.view());
    };
    assert_eq!(lack.count.files, 1);
    assert_eq!(lack.names[0].name, "shed");
    assert!(lack.names[0].is_of_project);
    assert_eq!(service.count("POST /place"), 0);
    std::fs::rename(&away, &here).unwrap();
    app.resume().await;
    app.done().await;
    if let Some(root) = arrives(&service) {
        assert_eq!(there(&root, "shed/a.txt"), "a\n");
    }
}

#[tokio::test]
async fn neither_a_key_nor_the_name_of_a_file_gets_into_the_log() {
    listen_to_the_log();
    let service = Service::start().await;
    service.takes_files();
    let world = project();
    let odd = "shed/mark-of-a-name-97.txt";
    world.work(odd, "x\n");
    let app = App::of(world, memory());
    let line = service.line();
    app.sign_in_files(&line, &choice()).await.unwrap();
    app.world.work(odd, format!("token: {}\n", a_key()));
    app.start().await;
    let (code, _) = app.stopped().await;
    assert_eq!(code, "missing");
    app.go_on(Some(1)).await;
    let outcome = app.done().await;
    assert_eq!(outcome.stayed[0].name, "shed/mark-of-a-name-97.txt");
    for data in &service.inner().raw {
        let files = unpacked(data, 1);
        assert!(!files
            .iter()
            .any(|file| file.path.contains("mark-of-a-name")));
    }
    let log = log_so_far();
    assert!(!log.contains("mark-of-a-name") && !log.contains(&a_key()));
}

#[test]
fn names_are_asked_for_in_parts_that_the_service_takes() {
    use crate::move_to_web::copies::names_to_ask;
    let short: Vec<String> = (0..450).map(|number| format!("n{number}")).collect();
    let long: Vec<String> = (0..60)
        .map(|number| format!("{number}{}", "\"ä".repeat(90)))
        .collect();
    for all in [short, long, Vec::new()] {
        let parts = names_to_ask(all.iter());
        assert_eq!(parts.concat(), all);
        for part in parts {
            assert!(part.len() <= 200 && !part.is_empty());
            assert!(json!(part).to_string().chars().count() <= 4096);
        }
    }
}

/// Whoever counts or signs in has it in the hand just then, and must not put it back.
#[tokio::test]
async fn what_was_found_is_not_kept_when_the_page_is_closed_meanwhile() {
    for what in ["count", "sign in"] {
        let world = project();
        world.work("shed/node_modules/x/a.js", "1\n");
        let (begun, go) = (world.home.join("begun"), world.home.join("go"));
        let app = App::of(world, memory());
        app.copies
            .look_files(&app.project, app.source())
            .await
            .unwrap();
        // The next that is read is what was ticked. It waits for us, but not for ever.
        let wait = format!(
            ": > '{}'; n=0; while [ ! -e '{}' ] && [ $n -lt 300 ]; do sleep 0.1; n=$((n + 1)); done\nprintf '%s",
            begun.display(),
            go.display()
        );
        let script = super::super::inside::PACK_PROJECT;
        app.world.instead(
            "--hard-dereference",
            &script.replacen("printf '%s", &wait, 1),
        );
        let choice = FolderChoice {
            more: strings(&["shed/node_modules"]),
            ..only(&["shed"])
        };
        let act = async {
            let is_done = match what {
                "count" => {
                    let check = app.copies.check_files(&app.project, app.source(), &choice);
                    check.await.is_ok()
                }
                _ => {
                    let home = Choice::default();
                    // Nobody answers there.
                    let line = format!("http://127.0.0.1:9/move#{CODE}");
                    let sign_in =
                        app.copies
                            .sign_in(&app.project, app.source(), &line, &home, Some(&choice));
                    sign_in.await.is_ok()
                }
            };
            assert!(!is_done, "{what}");
        };
        let close = async {
            while !begun.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            app.copies.stop_looking(&app.project);
            std::fs::write(&go, "").unwrap();
        };
        let both = async { tokio::join!(act, close) };
        tokio::time::timeout(Duration::from_secs(60), both)
            .await
            .unwrap();
        let choice = only(&["shed"]);
        let check = app.copies.check_files(&app.project, app.source(), &choice);
        let error = check.await.unwrap_err();
        assert!(error.contains("Look through"), "{what}: {error}");
    }
}
