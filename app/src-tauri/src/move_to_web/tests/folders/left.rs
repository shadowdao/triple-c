//! What does not come, or only in another way: it is said, with its reason and its folder.

use std::os::unix::fs::MetadataExt;

use super::super::super::error::{Limit, OverLimit};
use super::super::super::folders::choose::{over, Amount, File};
use super::super::super::folders::config::Lost;
use super::super::super::folders::links::Word;
use super::super::super::folders::repositories::Obstacle;
use super::super::super::folders::shown::{Aside, Pushed};
use super::super::super::folders::sort::Why;
use super::super::super::folders::{ask, tree};
use super::random::{compare, sh};
use super::*;

fn aside(shown: &Shown, name: &str, why: Aside) -> Vec<String> {
    let found = folder(shown, name).aside.get(&why);
    found.map_or_else(Vec::new, |named| named.names.clone())
}

fn obstacles(shown: &Shown, place: &str) -> Vec<Obstacle> {
    repository(shown, place).obstacles.iter().copied().collect()
}

const ONE: &str =
    "git init -q -b main shop; cd shop; echo a >a; echo b >b; git add .; git commit -qm one\n";

#[tokio::test]
async fn a_bare_repository_arrives_as_one_and_asks_first() {
    let world = World::new();
    sh(&world, &format!("{ONE} git tag v1; cd ..; mkdir store; git clone -q --bare shop store/one.git; git clone -q --mirror shop store/two.git
        git init -q --bare store/new.git; git clone -q --bare -s shop store/poor.git
        git clone -q --bare shop good.git; git clone -q --bare -s shop poor.git; git init -q --bare new.git"));
    let shown = world.folders().await.shown();
    let bare = ["store/one.git/HEAD", "store/two.git/HEAD"];
    let asked: Vec<_> = shown
        .runs
        .iter()
        .map(|one| (one.word, one.thing.path.as_str()))
        .collect();
    for path in bare {
        assert!(asked.contains(&(Word::BareRepository, path)), "{asked:?}");
    }
    let broken = aside(&shown, "store", Aside::BareRepository);
    assert_eq!(broken, ["store/new.git", "store/poor.git"]);
    assert!(aside(&shown, "store", Aside::EmptyFolder).is_empty());
    // Directly in `/workspace` it is the folder itself.
    for (name, wanted) in [("good.git", 0), ("poor.git", 1), ("new.git", 1)] {
        let found = &folder(&shown, name).aside;
        let count = found.get(&Aside::BareRepository).map_or(0, |one| one.count);
        assert_eq!(count, wanted, "{name}");
        assert!(!found.contains_key(&Aside::EmptyFolder), "{name}");
    }

    let choice = Choice {
        runs: shown
            .runs
            .iter()
            .map(|one| one.thing.path.clone())
            .collect(),
        ..only(&["store", "good.git"])
    };
    let Some(root) = world.arrives(&choice).await else {
        return;
    };
    for name in ["store/one.git", "store/two.git", "good.git"] {
        compare(
            &world,
            &root,
            name,
            &[&["for-each-ref"], &["log", "--all", "--oneline"], &["fsck"]],
        );
    }
}

#[tokio::test]
async fn work_that_has_no_folder_here_is_named() {
    let world = World::new();
    sh(
        &world,
        &format!(
            "git init -q -b main lib0; (cd lib0; echo l >l; git add .; git commit -qm lib)
        {ONE} git submodule --quiet add ../lib0 lib; git commit -qm sub
        (cd lib; git checkout -q -b work; echo mine >mine; git add .; git commit -qm never-pushed)
        git submodule --quiet deinit -f lib
        git worktree add -q --detach $HOME/away"
        ),
    );
    let shown = world.folders().await.shown();
    assert_eq!(
        aside(&shown, "shop", Aside::Submodule),
        ["shop/.git/modules/lib"]
    );
    assert_eq!(
        aside(&shown, "shop", Aside::Worktree),
        ["shop/.git/worktrees/away"]
    );
    world.arrives(&only(&["shop"])).await;
}

/// Whoever cannot look into a folder of these does not know what stays with it.
#[tokio::test]
async fn folders_of_submodules_and_worktrees_that_nobody_can_read_are_named() {
    if is_root() {
        return;
    }
    let world = World::new();
    sh(&world, &format!("{ONE} cd ..; for n in 1 2 3; do cp -a shop s$n; done
        cd s1; mkdir -p .git/modules/lib .git/modules/deep/er; git init -q x; mv x/.git .git/modules/whole; mkdir .git/modules/whole/closed; chmod 000 .git/modules/lib .git/modules/deep/er .git/modules/whole/closed; cd ..
        cd s2; mkdir .git/modules; chmod 000 .git/modules; cd ..
        cd s3; mkdir .git/worktrees; chmod 000 .git/worktrees"));
    let shown = world.folders().await.shown();
    let mut modules = aside(&shown, "s1", Aside::Submodule);
    modules.sort_unstable();
    let wanted = ["deep/er", "lib", "whole"].map(|name| format!("s1/.git/modules/{name}"));
    assert_eq!(modules, wanted);
    assert_eq!(aside(&shown, "s2", Aside::Submodule), ["s2/.git/modules"]);
    assert_eq!(aside(&shown, "s3", Aside::Worktree), ["s3/.git/worktrees"]);
    // What is staged in those worktrees is not known either.
    let of = |place| &repository(&shown, place).history.open;
    assert!(of("shop").is_empty() && of("s3") == &[Open::Worktree].into());
    sh(&world, "chmod -R u+rwx s1/.git s2/.git s3/.git");
}

/// Also what a repository can do without, such as its list of ignored files.
#[tokio::test]
async fn whatever_cannot_be_read_in_a_git_keeps_its_history_and_asks() {
    if is_root() {
        return;
    }
    for path in ["info/exclude", "logs/HEAD", "refs/heads/main", "index"] {
        let world = World::new();
        sh(&world, &format!("{ONE} chmod 000 .git/{path}"));
        let mut folders = world.folders().await;
        let shown = folders.shown();
        let shop = repository(&shown, "shop");
        assert!(shop.obstacles.contains(&Obstacle::Unreadable), "{path}");
        assert!(shop.history.open.contains(&Open::Git), "{path}");
        assert!(shop.history.needs_yes, "{path}");
        let chosen = ready(folders.choose(&world.inside(), &only(&["shop"])).await);
        assert!(chosen.repositories.is_empty(), "{path}");
    }
}

/// Zero would say that there is nothing that could be lost.
#[tokio::test]
async fn where_git_was_not_asked_nobody_says_that_nothing_is_changed() {
    let world = World::new();
    sh(
        &world,
        &format!(
            "{ONE} echo c >a; git stash -q; echo d >a; git add a; git update-index --split-index"
        ),
    );
    let shown = world.folders().await.shown();
    let shop = repository(&shown, "shop");
    assert_eq!(shop.obstacles, [Obstacle::SplitIndex].into());
    assert_eq!((shop.ahead, shop.changed, shop.stashes), (None, None, None));
    assert_eq!(
        shop.pushed,
        super::super::super::folders::shown::Pushed::Unknown
    );
}

#[tokio::test]
async fn a_repository_in_a_folder_that_is_off_has_a_line_of_its_own() {
    let world = World::new();
    sh(&world, "mkdir -p py/.venv/src py/.venv/lib; echo m >py/main.py; echo x >py/.venv/lib/x.py
        git init -q -b main py/.venv/src/lib; cd py/.venv/src/lib; echo l >l.py; git add .; git commit -qm lib; echo mine >l.py; git commit -qam mine");
    let mut folders = world.folders().await;
    let shown = folders.shown();
    assert_eq!(obstacles(&shown, "py/.venv/src/lib"), [Obstacle::Off]);
    let py = folder(&shown, "py");
    let lines: Vec<_> = py
        .lines
        .iter()
        .map(|one| (one.thing.path.as_str(), one.why))
        .collect();
    assert_eq!(
        lines,
        [("py/.venv/src/lib", Why::Remade), ("py/.venv", Why::Remade)]
    );
    let of_git = &repository(&shown, "py/.venv/src/lib").history.amount;
    assert!(of_git.bytes > 500);
    assert_eq!(
        (py.lines[0].amount.files, py.lines[0].amount.bytes),
        (of_git.files + 1, of_git.bytes + 5)
    );
    assert_eq!(
        files_of(&ready(
            folders.choose(&world.inside(), &only(&["py"])).await
        )),
        ["py/main.py"]
    );

    // What a line says is what comes with it.
    let with = |lines: &[&str]| Choice {
        more: strings(lines),
        ..only(&["py"])
    };
    let chosen = ready(folders.choose(&world.inside(), &with(&["py/.venv"])).await);
    assert_eq!(files_of(&chosen), ["py/.venv/lib/x.py", "py/main.py"]);
    let choice = with(&["py/.venv/src/lib"]);
    let chosen = ready(folders.choose(&world.inside(), &choice).await);
    assert_eq!(chosen.repositories.len(), 1);
    assert_eq!(chosen.files.len() as u64, of_git.files + 2);
    world.arrives(&choice).await;
}

#[tokio::test]
async fn input_in_the_own_settings_counts_the_same_on_both_sides() {
    for word in ["input", "Input"] {
        let world = World::new();
        sh(&world, &format!("printf '[core]\\n\\tautocrlf = {word}\\n' >$HOME/.gitconfig
            {ONE} printf 'made on windows\\r\\n' >w.txt; GIT_CONFIG_GLOBAL=$HOME/.gitconfig git add .; git commit -qm two; sleep 0.05; touch w.txt"));
        assert_eq!(
            repository(&world.folders().await.shown(), "shop").changed,
            Some(0),
            "{word}"
        );
        world.arrives(&only(&["shop"])).await;
    }
}

#[tokio::test]
async fn it_is_only_pushed_if_that_is_sure() {
    let far = "git remote add origin https://git.example.com/x.git; git update-ref refs/remotes/origin/main HEAD\n";
    for (what, script, wanted, ahead) in [
        ("all of it", "", Pushed::All, Some(0)),
        ("a tag alone", "git checkout -q --detach; echo t >a; git commit -qam tagged; git tag v2; git checkout -q main", Pushed::NotAll, Some(1)),
        ("a note", "git notes add -m note", Pushed::NotAll, Some(1)),
        ("a changed file", "echo c >a", Pushed::NotAll, Some(0)),
        ("a new file", "echo c >c", Pushed::NotAll, Some(0)),
        ("a stash", "echo c >a; git stash -q", Pushed::NotAll, Some(0)),
        ("a file that nobody watches", "git update-index --assume-unchanged a; echo c >a", Pushed::Unknown, Some(0)),
        ("another one", "git update-index --skip-worktree a; echo c >a", Pushed::Unknown, Some(0)),
        ("a worktree elsewhere", "git worktree add -q --detach $HOME/away", Pushed::Unknown, Some(0)),
        ("a remote that is a path", "git remote set-url origin ../far", Pushed::Unknown, None),
        ("no remote any more", "git config --remove-section remote.origin", Pushed::Unknown, None),
        ("never a remote", "git remote remove origin", Pushed::Unknown, None),
        ("one of two is gone", "git update-ref refs/remotes/old/main HEAD", Pushed::Unknown, None),
    ] {
        let world = World::new();
        sh(&world, &format!("{ONE}{far}{script}"));
        let shown = world.folders().await.shown();
        let one = repository(&shown, "shop");
        assert_eq!((one.pushed, one.ahead), (wanted, ahead), "{what}");
    }
}

#[tokio::test]
async fn an_index_in_two_files_has_its_own_reason_and_is_not_touched() {
    let world = World::new();
    sh(&world, &format!("{ONE} git update-index --split-index; echo z >a; git add a; touch -d '3 hours ago' .git/sharedindex.*"));
    let git = world.workspace.join("shop/.git");
    let shared = || {
        let mut all = std::fs::read_dir(&git).unwrap().map(|one| one.unwrap());
        let one = all.find(|one| {
            one.file_name()
                .to_string_lossy()
                .starts_with("sharedindex.")
        });
        let about = one.unwrap().metadata().unwrap();
        (about.mtime(), about.mtime_nsec())
    };
    let before = shared();
    assert_eq!(
        obstacles(&world.folders().await.shown(), "shop"),
        [Obstacle::SplitIndex]
    );
    assert_eq!(shared(), before);

    // The second file stays there for weeks.
    world.git("shop", &["update-index", "--no-split-index"]);
    shared();
    assert!(obstacles(&world.folders().await.shown(), "shop").is_empty());
    world.arrives(&only(&["shop"])).await;
}

#[tokio::test]
async fn a_branch_whose_name_is_no_text_has_its_own_reason() {
    for more in ["", "git pack-refs --all"] {
        let world = World::new();
        sh(
            &world,
            &format!("{ONE} git branch \"$(printf 'caf\\351')\"; {more}"),
        );
        assert_eq!(
            obstacles(&world.folders().await.shown(), "shop"),
            [Obstacle::RefNotText],
            "{more}"
        );
    }
}

#[tokio::test]
async fn what_a_repository_needs_and_cannot_come_is_a_reason() {
    let world = World::new();
    sh(&world, &format!("{ONE} git repack -qad; truncate -s 8589934592 .git/objects/pack/pack-$(printf '%040d' 7).pack"));
    assert_eq!(
        obstacles(&world.folders().await.shown(), "shop"),
        [Obstacle::TooLarge]
    );
    let world = World::new();
    let deep = vec!["d".repeat(240); 4].join("/");
    sh(&world, &format!("mkdir -p deep/{deep}; cd deep/{deep}; git init -q -b main .; echo a >a; git add .; git commit -qm one"));
    let shown = world.folders().await.shown();
    assert_eq!(
        obstacles(&shown, &format!("deep/{deep}")),
        [Obstacle::LongPath]
    );
}

/// Nothing is closed to root, on CI for example.
fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[tokio::test]
async fn something_that_cannot_be_read_is_told_and_counted() {
    if is_root() {
        return;
    }
    let world = World::new();
    sh(&world, &format!("{ONE} chmod 000 .git/objects/??/*"));
    assert_eq!(
        obstacles(&world.folders().await.shown(), "shop"),
        [Obstacle::Unreadable]
    );
    let world = World::new();
    sh(&world, &format!("{ONE} mkdir no nolist; echo a >no/a; echo b >nolist/b; git add .; git commit -qm two; chmod 000 no; chmod 311 nolist"));
    let shown = world.folders().await.shown();
    let names = &folder(&shown, "shop").stays[&Why::Unreadable].names;
    assert_eq!(names, &["shop/no", "shop/nolist"]);
    world.arrives(&only(&["shop"])).await;
    sh(&world, "chmod 755 shop/no shop/nolist");
}

#[tokio::test]
async fn the_rest_that_stays_is_in_one_short_list() {
    let world = World::new();
    sh(&world, &format!("{ONE} mkdir -p data/in data/out log ignored/x .git/annex/objects .git/svn .git/rr-cache
        echo big >.git/annex/objects/x; echo ignored >.gitignore; echo i >ignored/i; ln -s $PWD/a turned; ln -s a usual; mkdir ../none"));
    let shown = world.folders().await.shown();
    assert_eq!(
        aside(&shown, "shop", Aside::EmptyFolder),
        ["shop/data", "shop/log"]
    );
    assert_eq!(
        aside(&shown, "shop", Aside::InGit),
        ["shop/.git/annex", "shop/.git/rr-cache", "shop/.git/svn"]
    );
    assert_eq!(aside(&shown, "shop", Aside::TurnedLink), ["shop/turned"]);
    assert!(!folder(&shown, "none").is_on);
    let world = World::new();
    world.repository("shop");
    assert!(folder(&world.folders().await.shown(), "shop")
        .aside
        .is_empty());
}

#[tokio::test]
async fn too_much_for_one_copy_is_said_when_looking() {
    let world = World::new();
    sh(&world, "mkdir big small; echo 1 >small/a; cd big; for n in 1 2 3 4 5 6 7 8 9; do truncate -s 8589934591 f$n; done; truncate -s 8589934592 more");
    let mut folders = world.folders().await;
    let shown = folders.shown();
    let big = folder(&shown, "big");
    let wanted = |is_alone: bool| OverLimit {
        what: Limit::Bytes,
        has: 9 * 8589934591 + if is_alone { 0 } else { 2 },
        most: 64 << 30,
        name: "big".into(),
    };
    assert_eq!((&big.over, big.is_on), (&Some(wanted(true)), false));
    assert_eq!(big.stays[&Why::TooLarge].names, ["big/more"]);
    let small = folder(&shown, "small");
    assert!(small.over.is_none() && small.is_on && shown.over.is_none());
    let error = folders
        .choose(&world.inside(), &only(&["big", "small"]))
        .await
        .unwrap_err();
    assert_eq!(error, MoveError::OverLimit(wanted(false)));
    let text = error.to_string();
    assert!(
        text.contains("77.3 GB") && text.contains("68.7 GB") && text.contains("big"),
        "{text}"
    );
    assert!(!text.contains("conversation"));
}

/// Files that are nowhere.
fn made_up(paths: impl Iterator<Item = String>) -> Chosen {
    let seen = tree::Seen {
        size: 0,
        time: (0, 0),
        file: (0, 0),
    };
    let files = paths.map(|path| File {
        id: 0,
        path,
        size: 1,
        time: 0,
        run: false,
        private: false,
        seen,
        is_rewritten: false,
    });
    Chosen {
        files: files.collect(),
        ..Chosen::default()
    }
}

#[test]
fn each_limit_of_a_copy_is_looked_at() {
    let what = |chosen: &Chosen| over(chosen).map(|over| (over.what, over.has, over.name));
    let files = |count: usize| {
        made_up((0..count).map(|n| {
            if n == 0 {
                "b/x".into()
            } else {
                format!("a/{n}")
            }
        }))
    };
    assert_eq!(what(&files(200_000)), None);
    assert_eq!(
        what(&files(200_001)),
        Some((Limit::Files, 200_001, "a".into()))
    );
    let mut some = files(200_000);
    some.links.insert("a/link".into(), "1".into());
    assert_eq!(what(&some), Some((Limit::Files, 200_001, "a".into())));
    let nested = |count: usize| made_up((0..count).map(|n| format!("a/{n}/{n}/x")));
    assert_eq!(what(&nested(199_999)), None);
    assert_eq!(
        what(&nested(200_000)),
        Some((Limit::Folders, 400_001, "a".into()))
    );
    let long = "l".repeat(250);
    let named = made_up(
        (0..100_000)
            .map(|n| format!("a/{n}-{long}/{long}/{long}/x").replace("/l", "/k"))
            .take(60_000),
    );
    assert_eq!(what(&named).unwrap().0, Limit::Names);
    let mut tops = made_up((0..1_001).map(|n| format!("t{n}/x")));
    assert_eq!(what(&tops), None);
    tops.folders = (0..1_001)
        .map(|n| (format!("t{n}"), Amount::default()))
        .collect();
    assert_eq!(what(&tops), Some((Limit::Folders, 1_001, String::new())));
}

#[tokio::test]
async fn a_history_that_was_not_looked_through_to_its_end_needs_a_yes() {
    let first = "head -c 400000000";
    let all =
        "{ T=$L g rev-list --all --reflog; echo \"$?\" >&5; } |\n        { T=$L told diff-tree";
    // However fast git is, its time is over before there is anything to read.
    let late = all.replace("{ T=$L g", "{ sleep 4; T=$L g");
    let late = late.replace("T=$L told", "T=1 told");
    for (from, to) in [(first, "head -c 3"), (all, &late)] {
        let world = World::new();
        sh(&world, ONE);
        assert!(
            !repository(&world.folders().await.shown(), "shop")
                .history
                .needs_yes
        );
        assert_eq!(ask::ASK.matches(from).count(), 1);
        world.instead("diff-tree", &ask::ASK.replace(from, to));
        let shown = world.folders().await.shown();
        let history = &repository(&shown, "shop").history;
        assert!(
            history.open.contains(&Open::Names) && history.needs_yes,
            "{to}"
        );
        assert!(
            world.chosen(&only(&["shop"])).await.repositories.is_empty(),
            "{to}"
        );
    }
}

#[tokio::test]
async fn packed_refs_are_read_after_the_loose_ones() {
    let world = World::new();
    sh(
        &world,
        &format!("{ONE} git pack-refs --all; git branch later"),
    );
    let chosen = world.chosen(&only(&["shop"])).await;
    let at = |path: &str| {
        chosen
            .files
            .iter()
            .position(|file| file.path == path)
            .unwrap()
    };
    let packed = at("shop/.git/packed-refs");
    assert!(at("shop/.git/refs/heads/later") < packed);
    assert!(chosen.files[..packed]
        .iter()
        .all(|file| !file.path.contains("/objects/")));
}

#[tokio::test]
async fn folders_that_would_need_each_other_come_without_that_history() {
    let world = World::new();
    sh(&world, "mkdir a b; for n in a b; do git init -q -b main $n/own; (cd $n/own; echo $n >f; git add .; git commit -qm one); done
        (cd a/own; git worktree add -q ../../b/of-a); (cd b/own; git worktree add -q ../../a/of-b)");
    let shown = world.folders().await.shown();
    for place in ["a/of-b", "b/of-a"] {
        assert_eq!(obstacles(&shown, place), [Obstacle::Circle], "{place}");
    }
    let chosen = world.chosen(&only(&["a", "b"])).await;
    assert_eq!(chosen.repositories.len(), 2);
}

#[tokio::test]
async fn a_lock_of_a_worktree_is_said_to_stay() {
    let world = World::new();
    sh(
        &world,
        &format!("{ONE} git worktree add -q --detach ../side; git worktree lock ../side"),
    );
    let shown = world.folders().await.shown();
    assert!(repository(&shown, "side").lost.contains(&Lost::Locked));
    assert!(!repository(&shown, "shop").lost.contains(&Lost::Locked));
}

#[tokio::test]
async fn a_file_that_nobody_watches_is_no_change_on_both_sides() {
    let world = World::new();
    sh(&world, &format!("{ONE} git update-index --assume-unchanged a; git update-index --skip-worktree b; mv a $HOME/a; mv b $HOME/b"));
    assert_eq!(
        repository(&world.folders().await.shown(), "shop").changed,
        Some(0)
    );
    world.arrives(&agreed(&["shop"], &["shop"])).await;
}

#[tokio::test]
async fn a_change_between_the_list_and_the_first_question_is_seen() {
    let world = World::new();
    world.repository("shop");
    let commit =
        "git -c user.name=G -c user.email=g@example.invalid commit -q --allow-empty -m meanwhile";
    let script = ask::ASK.replace("  part before seen\n", &format!(
        "  (unset GIT_DIR GIT_WORK_TREE GIT_OPTIONAL_LOCKS; cd '{}/shop' && {commit}) >/dev/null 2>&1\n  part before seen\n", world.workspace.display()));
    assert_ne!(script, ask::ASK);
    world.instead("diff-tree", &script);
    assert_eq!(
        obstacles(&world.folders().await.shown(), "shop"),
        [Obstacle::Busy]
    );
}

/// Whoever opens a pipe waits until somebody writes into it.
#[tokio::test]
async fn nobody_waits_for_a_pipe() {
    for pipe in [
        ".git/info/exclude",
        ".git/refs/heads/pipe",
        ".gitattributes",
        "dir/.gitignore",
        ".mailmap",
        ".git/worktrees/x/HEAD",
    ] {
        let world = World::new();
        sh(&world, &format!("{ONE} mkdir -p dir .git/worktrees/x; test ! -e {pipe} || mv {pipe} $HOME/old; mkfifo {pipe}"));
        let looked = tokio::time::timeout(std::time::Duration::from_secs(60), world.folders());
        let shown = looked.await.unwrap_or_else(|_| panic!("{pipe}")).shown();
        assert_eq!(obstacles(&shown, "shop"), [Obstacle::Unreadable], "{pipe}");
    }
}

#[tokio::test]
async fn all_questions_to_one_repository_have_one_time() {
    let world = World::new();
    world.repository("shop");
    let slow = put(
        &world.home,
        "slow/git",
        "#!/bin/sh\nPATH=${PATH#*:}\nsleep 1\nexec git \"$@\"\n",
    );
    let mode = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755);
    std::fs::set_permissions(&slow, mode).unwrap();
    let script = ask::ASK.replace("T=$4 L=$5", "T=3 L=3");
    let path = slow.parent().unwrap().display().to_string();
    world.instead("diff-tree", &format!("PATH={path}:$PATH\n{script}"));
    let start = std::time::Instant::now();
    let shown = world.folders().await.shown();
    // More than twenty questions, each of a second and more.
    assert!(start.elapsed().as_secs() < 15, "{:?}", start.elapsed());
    assert_eq!(obstacles(&shown, "shop"), [Obstacle::Git]);
}

#[tokio::test]
async fn folders_that_are_too_deep_are_named_and_not_kept() {
    let world = World::new();
    // One path is longer than the system takes in one go.
    sh(&world, "mkdir -p shop; echo a >shop/a; cd shop; for n in $(seq 12); do d=$(printf 'd/%.0s' $(seq 100)); mkdir -p $d; cd -P $d; echo x >x; done");
    let folders = world.folders().await;
    assert!(folders.tree.count() < 1_100, "{}", folders.tree.count());
    let shown = folders.shown();
    let shop = folder(&shown, "shop");
    assert_eq!(shop.stays[&Why::Name].count, 1);
    assert!(shop.stays[&Why::Name].names[0].starts_with("shop/d/d/"));
    // The paths of 100 to 400 and "a" are short enough.
    assert_eq!(shop.amount.files, 5);
}

/// They need the same yes as those of the person.
#[tokio::test]
async fn skills_agents_and_commands_of_a_project_need_a_yes_for_what_they_bring() {
    let world = World::new();
    let runs = "---\nname: x\nhooks:\n  Stop: []\n---\n";
    let harmless = "---\nname: x\ndescription: Waters the garden\n---\nOnly !`text` in an agent.\n";
    for (path, text) in [
        (".claude/skills/one/SKILL.md", runs),
        (".claude/skills/one/more.md", runs),
        (".claude/skills/two/skill.md", "Runs !`date` at once"),
        (".claude/skills/quiet/SKILL.md", "Waters the garden"),
        (".claude/skills/quiet/tool.sh", "echo"),
        (".claude/agents/one.md", runs),
        (".claude/agents/quiet.md", harmless),
        ("part/.claude/commands/deep/one.md", harmless),
        ("part/.claude/commands/quiet.md", "Water the garden"),
        ("shared/outside.md", runs),
        ("docs/commands/one.md", runs),
    ] {
        world.work(&format!("shop/{path}"), text);
    }
    world.work("shop/.claude/agents/long.md", "a".repeat((1 << 20) + 1));
    world.runs("shop/.claude/skills/quiet/tool.sh");
    world.link("shop/part/.claude/agents", "../../shared");
    world.link("shop/.claude/commands/linked.md", "../../shared/outside.md");
    let mut folders = world.folders().await;
    let wanted: BTreeSet<(Word, String)> = [
        (Word::ClaudeSkill, ".claude/skills/one/SKILL.md"),
        (Word::ClaudeSkill, ".claude/skills/two/skill.md"),
        (Word::ClaudeSkill, ".claude/skills/quiet/tool.sh"),
        (Word::ClaudeAgent, ".claude/agents/one.md"),
        (Word::ClaudeAgent, ".claude/agents/long.md"),
        (Word::ClaudeAgent, "shared/outside.md"),
        (Word::ClaudeCommand, "part/.claude/commands/deep/one.md"),
        (Word::ClaudeCommand, ".claude/commands/linked.md"),
    ]
    .map(|(word, path)| (word, format!("shop/{path}")))
    .into();
    let shown = folders.shown().runs;
    let shown: BTreeSet<_> = shown
        .into_iter()
        .map(|one| (one.word, one.thing.path))
        .collect();
    assert_eq!(shown, wanted);
    let answer = folders.choose(&world.inside(), &only(&["shop"])).await;
    assert_eq!(answer.unwrap().open_runs, wanted);
    let choice = Choice {
        runs: wanted.iter().map(|(_, path)| path.clone()).collect(),
        ..only(&["shop"])
    };
    let Some((_, items)) = world.place(&world.chosen(&choice).await) else {
        return;
    };
    assert_eq!(
        items[0]["runs"],
        json!(["claude-agent", "claude-command", "claude-skill"])
    );
}

/// Nobody has looked into what is ignored until it is ticked.
#[tokio::test]
async fn a_skill_in_something_that_is_ticked_later_needs_a_yes_too() {
    let world = World::new();
    world.work("shop/a", "a");
    world.work(
        "shop/node_modules/x/.claude/commands/run.md",
        "Runs !`date`",
    );
    let mut folders = world.folders().await;
    assert!(folders.shown().runs.is_empty());
    let choice = Choice {
        more: strings(&["shop/node_modules"]),
        ..only(&["shop"])
    };
    let answer = folders.choose(&world.inside(), &choice).await;
    let path = "shop/node_modules/x/.claude/commands/run.md".to_string();
    let open = BTreeSet::from([(Word::ClaudeCommand, path.clone())]);
    let chosen = answer.unwrap();
    assert_eq!(chosen.open_runs, open);
    assert!(!files_of(&chosen).contains(&path.as_str()));
}

#[test]
fn a_key_between_two_pieces_of_a_log_is_found() {
    use super::super::super::folders::secrets::in_long_text;
    let token = ["ghp¦_", &"a1B2".repeat(9)].concat().replace('¦', "");
    let most = super::super::super::keys::MOST_READ;
    for at in [0, most - 20, most - 1, most, 2 * most - 20, 3 * most] {
        let mut log = "word ".repeat(4 * most / 5).into_bytes();
        assert!(!in_long_text(&log));
        log[at..at + token.len()].copy_from_slice(token.as_bytes());
        log[at + token.len()] = b' ';
        if at > 0 {
            log[at - 1] = b' ';
        }
        assert!(in_long_text(&log), "{at}");
    }
}

const RUNS: &str = "---\nname: x\nhooks:\n  Stop: []\n---\n";

/// Without a yes only that stays which can run something, and git there finds what is expected.
#[tokio::test]
async fn without_a_yes_only_what_can_run_something_stays() {
    let world = World::new();
    world.repository("shop");
    for (path, text) in [
        (".claude/settings.json", "{}"),
        (".claude/notes.txt", "a"),
        (".claude/skills/one/SKILL.md", RUNS),
        (".claude/skills/one/lib/help.txt", "a"),
        (".claude/skills/quiet/SKILL.md", "Waters the garden"),
        (".claude/agents/one.md", RUNS),
        (".claude/agents/quiet.md", "Waters the garden"),
        ("shared/two/SKILL.md", RUNS),
        ("shared/two/text.txt", "a"),
        ("shared/three/SKILL.md", "Waters the garden"),
        ("cfg/tasks.json", "{}"),
        ("bare/HEAD", "ref: refs/heads/main"),
        ("bare/objects/a", "a"),
        ("bare/refs/heads/main", "a"),
        ("bare/deep/more", "a"),
        ("barely/HEAD", "a"),
        ("part/.envrc", "a"),
        ("part/other.txt", "a"),
    ] {
        world.work(&format!("shop/{path}"), text);
    }
    world.link("shop/.claude/skills/two", "../../shared/two");
    world.link("shop/.claude/skills/three", "../../shared/three");
    world.link("shop/.vscode", "cfg");
    world.commit("shop", "all of it");
    // Not in git: nobody misses it there.
    world.work("shop/new/.mcp.json", "{}");
    world.work("shop/new/with.txt", "a");
    let choice = agreed(&["shop"], &["shop"]);
    let mut folders = world.folders().await;
    let asked: BTreeSet<_> = folders
        .shown()
        .runs
        .into_iter()
        .map(|one| (one.word, one.thing.path))
        .collect();
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    // The page has shown exactly these before.
    assert_eq!(chosen.open_runs, asked);
    let kept = [
        "shop/.claude/agents/one.md",
        "shop/.claude/settings.json",
        "shop/.claude/skills/one",
        "shop/.vscode",
        "shop/bare",
        "shop/new/.mcp.json",
        "shop/part/.envrc",
        "shop/shared/two/SKILL.md",
    ];
    assert_eq!(chosen.kept_back, strings(&kept));
    assert_eq!(
        folders.here(&chosen, &choice).files.names[..kept.len()],
        kept
    );
    let sent = files_of(&chosen);
    for path in [
        ".claude/notes.txt",
        ".claude/skills/quiet/SKILL.md",
        "shared/two/text.txt",
        "cfg/tasks.json",
        "barely/HEAD",
        "part/other.txt",
        "new/with.txt",
    ] {
        assert!(
            sent.contains(&format!("shop/{path}").as_str()),
            "{path}: {sent:?}"
        );
    }
    assert!(
        !sent
            .iter()
            .any(|path| path.contains("/one/") || path.contains("/bare/")),
        "{sent:?}"
    );
    let Some((_root, items)) = world.place(&chosen) else {
        return;
    };
    assert_eq!(items[0].get("runs"), None, "{}", items[0]);
    world.arrives_as(&chosen, &choice);
    // With a yes to one of them, that one comes.
    let choice = Choice {
        runs: strings(&["shop/.claude/skills/one/SKILL.md"]),
        ..choice
    };
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    assert!(files_of(&chosen).contains(&"shop/.claude/skills/one/lib/help.txt"));
    let Some((_root, items)) = world.place(&chosen) else {
        return;
    };
    assert_eq!(items[0]["runs"], json!(["claude-skill"]));
}

/// Git there finds that they are gone, and a `git commit -a` would take them away for everybody.
/// So it is said of just those of which git says it.
#[tokio::test]
async fn what_git_will_call_deleted_there_is_named() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/.mcp.json", "{}");
    world.work("shop/.env", "x");
    world.work("shop/.claude/skills/one/SKILL.md", RUNS);
    world.commit("shop", "all of it");
    world.work("shop/new/.envrc", "a");
    world.work("shop/new/.env", "x");
    let mut folders = world.folders().await;
    let choice = agreed(&["shop"], &["shop"]);
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    let here = folders.here(&chosen, &choice);
    let missed = ["shop/.claude/skills/one", "shop/.env", "shop/.mcp.json"];
    let mut named = here.missed.names.clone();
    named.sort_unstable();
    assert_eq!(
        (named, here.missed.count),
        (missed.map(String::from).to_vec(), 3)
    );
    assert_eq!((here.history.count, here.no_history.count), (0, 0));
    let (comes, _) = folders.with_history(|name| name == "shop", &choice);
    let asked = folders.asked(chosen.open_runs.iter(), &comes);
    let asked: Vec<_> = asked
        .iter()
        .map(|one| (one.thing.path.as_str(), one.is_tracked))
        .collect();
    let wanted = [
        ("shop/.mcp.json", true),
        ("shop/new/.envrc", false),
        ("shop/.claude/skills/one/SKILL.md", true),
    ];
    assert!(
        wanted.iter().all(|one| asked.contains(one)) && asked.len() == 3,
        "{asked:?}"
    );
    if let Some((root, _)) = world.place(&chosen) {
        let said = git(
            &root.path().join("there/workspace/shop"),
            &["status", "--porcelain"],
        );
        let deleted = said
            .lines()
            .filter(|line| line.starts_with(" D ") && *line != " D gone.txt");
        let deleted: Vec<_> = deleted.collect();
        assert_eq!(
            deleted,
            [" D .claude/skills/one/SKILL.md", " D .env", " D .mcp.json"]
        );
    }

    // Without the history there is no git to say it. That it stays is said instead.
    let choice = only(&["shop"]);
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    let here = folders.here(&chosen, &choice);
    assert_eq!(here.missed.count, 0);
    assert_eq!(here.history.names, ["shop"]);
    // It is not for want of a tick.
    world.work("shop/.git/MERGE_HEAD", "0".repeat(40));
    let mut folders = world.folders().await;
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    let here = folders.here(&chosen, &choice);
    assert_eq!(
        (here.history.count, here.no_history.names),
        (0, vec!["shop".to_string()])
    );
}

/// In what is ticked with a line, and in a skill that is a repository of its own.
#[tokio::test]
async fn without_a_yes_nothing_comes_that_can_run_something_in_other_places_either() {
    let world = World::new();
    world.repository("shop");
    world.repository("shop/.claude/skills/own");
    world.work("shop/.claude/skills/own/SKILL.md", RUNS);
    world.commit("shop/.claude/skills/own", "a skill");
    world.repository("lib");
    world.work("lib/SKILL.md", RUNS);
    world.commit("lib", "a skill");
    world.git(
        "shop",
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "../lib",
            ".claude/skills/sub",
        ],
    );
    world.commit("shop", "a submodule");
    world.work("shop/node_modules/x/.envrc", "a");
    world.work("shop/node_modules/x/index.js", "a");
    world.work("top.code-workspace", "{}");
    world.work("bare/HEAD", "a");
    world.work("bare/objects/a", "a");
    world.work("bare/refs/a", "a");
    let choice = Choice {
        more: strings(&["shop/node_modules"]),
        loose: strings(&["top.code-workspace"]),
        ..agreed(
            &["shop", "bare"],
            &["shop", "shop/.claude/skills/own", "shop/.claude/skills/sub"],
        )
    };
    let mut folders = world.folders().await;
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    let kept = [
        "bare",
        "shop/.claude/skills/own",
        "shop/.claude/skills/sub",
        "shop/node_modules/x/.envrc",
        "top.code-workspace",
    ];
    assert_eq!(chosen.kept_back, strings(&kept));
    let sent = files_of(&chosen);
    assert!(sent.contains(&"shop/node_modules/x/index.js"));
    assert!(
        sent.iter()
            .all(|path| path.starts_with("shop/") && !path.contains("/skills/")),
        "{sent:?}"
    );
    let left = Choice {
        folders: strings(&["shop"]),
        loose: BTreeSet::new(),
        ..choice.clone()
    };
    world.arrives_as(&chosen, &left);
    // A line that is ticked does not stay.
    assert_eq!(folders.here(&chosen, &left).again.count, 0);
    // If nothing else is chosen, there is still the question.
    let choice = only(&["bare"]);
    let chosen = folders.choose(&world.inside(), &choice).await.unwrap();
    assert!(chosen.is_empty() && chosen.open_runs.len() == 1);
}

/// A link that leads out of its folder stays, so nobody asks about it. Without another one, on
/// its way, it does not lead out any more.
#[tokio::test]
async fn what_can_run_something_only_without_another_stays_too() {
    let world = World::new();
    world.work("shed/a/b/c.txt", "a");
    world.link("shed/a/b/.envrc", "../..");
    world.link("shed/.mcp.json", "a/b/.envrc/../x");
    let mut folders = world.folders().await;
    let chosen = folders
        .choose(&world.inside(), &only(&["shed"]))
        .await
        .unwrap();
    let kept = strings(&["shed/.mcp.json", "shed/a/b/.envrc"]);
    assert_eq!(chosen.kept_back, kept);
    assert_eq!(chosen.open_runs.len(), 2);
    assert!(chosen.links.is_empty(), "{:?}", chosen.links);
    assert_eq!(files_of(&chosen), ["shed/a/b/c.txt"]);
}

#[tokio::test]
async fn a_skill_beside_the_projects_stays_as_a_whole_too() {
    let world = World::new();
    world.work(".claude/skills/one/SKILL.md", RUNS);
    world.work(".claude/skills/one/help.txt", "a");
    world.work(".claude/skills/quiet/SKILL.md", "Waters the garden");
    let mut folders = world.folders().await;
    let chosen = folders
        .choose(&world.inside(), &only(&[".claude"]))
        .await
        .unwrap();
    assert_eq!(chosen.kept_back, strings(&[".claude/skills/one"]));
    assert_eq!(files_of(&chosen), [".claude/skills/quiet/SKILL.md"]);
}
