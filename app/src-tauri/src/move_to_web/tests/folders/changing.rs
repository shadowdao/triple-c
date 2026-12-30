//! A repository that somebody works in while it is looked at, or between two looks.

use super::super::super::folders::again::{compare, Was};
use super::super::super::folders::ask;
use super::super::super::folders::choose::File;
use super::super::super::folders::repositories::Obstacle;
use super::*;

/// Runs this in `shop` whenever git was asked and before it is looked at again.
pub(in super::super) fn meanwhile(world: &World, what: &str) {
    let script = ask::ASK.replace(
        "  part after seen\n",
        &format!("  (unset GIT_DIR GIT_WORK_TREE GIT_CONFIG_COUNT GIT_OPTIONAL_LOCKS; cd '{}/shop' && {what}) >/dev/null 2>&1\n  part after seen\n", world.workspace.display()),
    );
    assert_ne!(script, ask::ASK);
    world.instead("diff-tree", &script);
}

const COMMIT: &str =
    "git -c user.name=G -c user.email=g@example.invalid commit -q --allow-empty -m meanwhile";

#[tokio::test]
async fn other_rights_alone_are_a_reason_to_send_a_file_again() {
    let world = World::new();
    world.work("shed/a.txt", "a\n");
    let chosen = world.chosen(&only(&["shed"])).await;
    let file = &chosen.files[0];
    for (run, private, is_new) in [
        (file.run, file.private, false),
        (!file.run, file.private, true),
        (file.run, !file.private, true),
    ] {
        let was = crate::move_to_web::folders::again::Was {
            seen: Some(file.seen),
            size: file.size,
            run,
            private,
        };
        let sent = [(file.path.clone(), was)].into_iter().collect();
        assert_eq!(
            !crate::move_to_web::folders::again::compare(&sent, &chosen)
                .anew
                .is_empty(),
            is_new
        );
    }
}

#[tokio::test]
async fn one_that_changes_meanwhile_is_looked_at_again() {
    let world = World::new();
    world.repository("shop");
    let before = world.git("shop", &["rev-parse", "HEAD"]);
    let flag = world.home.join("done");
    meanwhile(
        &world,
        &format!("test ! -e '{0}' && touch '{0}' && {COMMIT}", flag.display()),
    );
    let folders = world.folders().await;
    let one = &folders.repositories[0];
    assert!(one.obstacles.is_empty(), "{:?}", one.obstacles);
    let head = world.git("shop", &["rev-parse", "HEAD"]);
    assert_ne!(head, before);
    assert_eq!(
        one.known.as_ref().unwrap().head.as_deref(),
        Some(head.trim())
    );
    world.arrives(&only(&["shop"])).await;
}

#[tokio::test]
async fn one_that_never_rests_comes_without_its_history() {
    let world = World::new();
    world.repository("shop");
    meanwhile(&world, COMMIT);
    let shown = world.folders().await.shown();
    let obstacles = &repository(&shown, "shop").obstacles;
    assert_eq!(Vec::from_iter(obstacles.iter()), [&Obstacle::Busy]);
    let chosen = world.chosen(&only(&["shop"])).await;
    assert!(chosen.repositories.is_empty() && files_of(&chosen).contains(&"shop/a.txt"));
}

fn seen(chosen: &Chosen) -> BTreeMap<String, Was> {
    let was = |file: &File| Was {
        seen: Some(file.seen),
        size: file.size,
        run: file.run,
        private: file.private,
    };
    let files = chosen.files.iter();
    files.map(|file| (file.path.clone(), was(file))).collect()
}

/// What was sent before and what the second look adds are together what is there now.
#[tokio::test]
async fn work_and_a_new_pack_between_two_looks_are_seen() {
    let world = World::new();
    world.repository("shop");
    world.git("shop", &["repack", "-q", "-a", "-d"]);
    let first = world.chosen(&agreed(&["shop"], &["shop"])).await;
    let again = world.chosen(&agreed(&["shop"], &["shop"])).await;
    assert!(compare(&seen(&first), &again).is_nothing());

    world.work("shop/a.txt", "another\n");
    world.commit("shop", "third");
    world.git("shop", &["repack", "-q", "-a", "-d"]);
    std::fs::remove_file(world.workspace.join("shop/new file.txt")).unwrap();
    let now = world.chosen(&agreed(&["shop"], &["shop"])).await;
    let found = compare(&seen(&first), &now);
    assert_eq!(found.repacked, strings(&["shop/.git"]));
    assert!(found.gone.contains("shop/new file.txt"));
    let has = |part: &str| found.anew.iter().any(|path| path.contains(part));
    assert!(has("shop/a.txt") && has("/pack-") && has("/index") && has("refs/heads/main"));
    assert!(!has("dir/run.sh"), "{:?}", found.anew);
    let mut there: BTreeSet<String> = seen(&first).into_keys().collect();
    there.retain(|path| !found.gone.contains(path));
    there.extend(found.anew.iter().cloned());
    assert_eq!(there, seen(&now).into_keys().collect());
    world.arrives(&agreed(&["shop"], &["shop"])).await;
}

/// All that names an object is read before the objects.
#[tokio::test]
async fn names_are_read_before_objects_and_both_before_the_files() {
    let world = World::new();
    world.repository("shop");
    world.repository("shop/inner");
    let chosen = world
        .chosen(&agreed(&["shop"], &["shop", "shop/inner"]))
        .await;
    let stage = |path: &str| match path.split_once("/.git/") {
        // It names no object.
        None | Some((_, "info/exclude")) => 2,
        Some((_, rest)) => usize::from(rest.starts_with("objects/")),
    };
    let stages: Vec<usize> = chosen.files.iter().map(|file| stage(&file.path)).collect();
    assert!(
        stages.is_sorted() && stages.contains(&1) && stages.contains(&2),
        "{stages:?}"
    );
}
