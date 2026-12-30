//! Repositories as people have them. `arrives` means that git in the system sees
//! what the app has said, and that the real program calls nothing different.

use super::super::super::folders::config::Lost;
use super::super::super::folders::links::Word;
use super::super::super::folders::repositories::Obstacle;
use super::super::super::folders::sort::Why;
use super::*;

fn there(root: &tempfile::TempDir) -> PathBuf {
    root.path().join("there/workspace")
}

#[tokio::test]
async fn a_repository_comes_with_all_that_is_not_committed() {
    let world = World::new();
    world.repository("shop");
    world.git(
        "shop",
        &[
            "remote",
            "add",
            "origin",
            "https://git.example.com/shop.git",
        ],
    );
    world.work("docs/über uns 🍐.md", "pears");
    world.work("docs/empty", "");
    world.work("READ ME.txt", "read");
    let shown = world.folders().await.shown();
    let names: Vec<&str> = shown.folders.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(names, ["docs", "shop"]);
    assert_eq!(shown.loose[0].thing.path, "READ ME.txt");
    let shop = folder(&shown, "shop");
    assert!(
        shop.is_on && shop.keys.is_empty() && shop.stays.is_empty(),
        "{shop:?}"
    );
    // What git ignores is off, a whole folder as one line, the largest first.
    let lines: Vec<_> = shop
        .lines
        .iter()
        .map(|one| {
            (
                one.thing.path.as_str(),
                one.why,
                one.amount.files,
                one.amount.bytes,
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("shop/dir/some.log", Why::Ignored, 1, 3),
            ("shop/ignored", Why::Ignored, 2, 3)
        ]
    );
    let git = repository(&shown, "shop");
    assert_eq!(git.branch.as_deref(), Some("main"));
    // Two on `main`, and `side` is in it. A stash is no branch.
    assert_eq!(
        (git.ahead, git.changed, git.stashes),
        (Some(2), Some(4), Some(1))
    );
    assert!(
        git.obstacles.is_empty()
            && git.pushed == super::super::super::folders::shown::Pushed::NotAll
            && git.history.open == [Open::Gone].into()
    );

    let choice = Choice {
        loose: strings(&["READ ME.txt"]),
        ..agreed(&["shop", "docs"], &["shop"])
    };
    let Some(root) = world.arrives(&choice).await else {
        return;
    };
    let shop = there(&root).join("shop");
    assert_eq!(
        git_says(&shop, &["status", "--porcelain"]),
        git_says(&world.workspace.join("shop"), &["status", "--porcelain"])
    );
    for ask in [
        &["log", "--all", "--oneline"][..],
        &["stash", "list"],
        &["reflog"],
        &["tag", "-n"],
        &["remote", "-v"],
    ] {
        assert_eq!(
            git_says(&shop, ask),
            git_says(&world.workspace.join("shop"), ask),
            "{ask:?}"
        );
    }
    assert!(!shop.join("ignored").exists());
    assert_eq!(
        std::fs::read(there(&root).join("docs/über uns 🍐.md")).unwrap(),
        b"pears"
    );
}

fn git_says(place: &Path, arguments: &[&str]) -> String {
    git(place, arguments)
}

#[tokio::test]
async fn what_is_ticked_besides_comes_too_and_changes_the_numbers() {
    let world = World::new();
    world.repository("shop");
    let choice = Choice {
        more: strings(&["shop/ignored"]),
        ..agreed(&["shop"], &["shop"])
    };
    let chosen = world.chosen(&choice).await;
    assert!(files_of(&chosen).contains(&"shop/ignored/deep/one"));
    assert!(!files_of(&chosen).contains(&"shop/dir/some.log"));
    // Git ignores it there too.
    assert_eq!(
        (chosen.repositories[0].changed, chosen.repositories[0].new),
        (3, 1)
    );
    world.arrives(&choice).await;
    // Only lines that were shown can be ticked.
    for path in [
        "shop/a.txt",
        "shop/ignored/two",
        "shop",
        "nothing",
        "shop/../shop",
    ] {
        let choice = Choice {
            more: strings(&[path]),
            ..agreed(&["shop"], &["shop"])
        };
        let mut folders = world.folders().await;
        let answer = folders.choose(&world.inside(), &choice).await;
        assert!(matches!(answer, Err(MoveError::Changed { .. })), "{path}");
    }
}

/// The settings of the person say what is ignored here. In the system there are none.
#[tokio::test]
async fn what_the_person_ignores_everywhere_is_off_too() {
    let world = World::new();
    world.repository("shop");
    put(&world.home, ".config/git/ignore", "*.mine\n");
    world.work("shop/notes.mine", "mine");
    let shown = world.folders().await.shown();
    let lines = &folder(&shown, "shop").lines;
    assert!(lines.iter().any(|one| one.thing.path == "shop/notes.mine"));
    world.arrives(&agreed(&["shop"], &["shop"])).await;
    let choice = Choice {
        more: strings(&["shop/notes.mine"]),
        ..agreed(&["shop"], &["shop"])
    };
    let chosen = world.chosen(&choice).await;
    assert_eq!(chosen.repositories[0].new, 2);
    world.arrives(&choice).await;
}

#[tokio::test]
async fn worktrees_and_submodules_come_with_what_they_belong_to() {
    let world = World::new();
    world.repository("shop");
    world.git("shop", &["worktree", "add", "-q", "../fix", "-b", "fix"]);
    world.git(
        "shop",
        &["worktree", "add", "-q", ".claude/worktrees/in", "-b", "in"],
    );
    for place in ["fix", "shop/.claude/worktrees/in"] {
        world.work(&format!("{place}/a.txt"), "fixed\n");
        world.work(&format!("{place}/more"), "more\n");
    }
    world.repository("lib");
    world.init("main");
    let from = world.workspace.join("lib");
    let from = from.to_str().unwrap();
    let add = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        from,
        "sub/lib",
    ];
    world.git("main", &add);
    world.commit("main", "with a submodule");
    world.work("main/sub/lib/a.txt", "changed there\n");
    let shown = world.folders().await.shown();
    let fix = repository(&shown, "fix");
    assert!(
        fix.is_worktree && fix.of.as_deref() == Some("shop"),
        "{fix:?}"
    );
    // It waits for the yes to its main repository, and that can be given.
    assert!(repository(&shown, "shop").history.needs_yes && fix.obstacles.is_empty());
    let sub = repository(&shown, "main/sub/lib");
    assert!(
        !sub.is_worktree && sub.of.as_deref() == Some("main"),
        "{sub:?}"
    );
    // Its address is a path here, so it stays.
    assert!(repository(&shown, "main").lost.contains(&Lost::Submodule));

    let all = agreed(
        &["shop", "fix", "main", "lib"],
        &["shop", "lib", "main", "main/sub/lib"],
    );
    let chosen = world.chosen(&all).await;
    let kinds: BTreeMap<&str, &str> = chosen
        .repositories
        .iter()
        .map(|one| (one.repository.as_str(), one.kind))
        .collect();
    let wanted = [
        ("fix", "worktree"),
        ("lib", "own"),
        ("main", "own"),
        ("main/sub/lib", "module"),
        ("shop", "own"),
        ("shop/.claude/worktrees/in", "worktree"),
    ];
    assert_eq!(kinds, wanted.into());
    world.arrives(&all).await;
    // Without its main repository, a worktree is a folder with files.
    let alone = world.chosen(&only(&["fix"])).await;
    assert!(alone.repositories.is_empty());
    assert_eq!(files_of(&alone).len(), alone.files.len());
    assert!(!files_of(&alone).contains(&"fix/.git"));
    world.arrives(&only(&["fix"])).await;
    world.arrives(&agreed(&["shop"], &["shop"])).await;
}

#[tokio::test]
async fn a_repository_in_another_one_is_new_to_it() {
    let world = World::new();
    world.repository("shop");
    world.repository("shop/inner");
    world.repository("shop/ignored/hidden");
    let shown = world.folders().await.shown();
    assert_eq!(folder(&shown, "shop").repositories.len(), 3);
    let chosen = world
        .chosen(&agreed(
            &["shop"],
            &["shop", "shop/inner", "shop/ignored/hidden"],
        ))
        .await;
    let places: Vec<&str> = chosen
        .repositories
        .iter()
        .map(|one| one.repository.as_str())
        .collect();
    assert_eq!(places, ["shop", "shop/inner"]);
    assert!(!files_of(&chosen).iter().any(|path| path.contains("hidden")));
    world
        .arrives(&agreed(
            &["shop"],
            &["shop", "shop/inner", "shop/ignored/hidden"],
        ))
        .await;
    let choice = Choice {
        more: strings(&["shop/ignored/hidden"]),
        ..agreed(&["shop"], &["shop", "shop/inner", "shop/ignored/hidden"])
    };
    let chosen = world.chosen(&choice).await;
    assert_eq!(chosen.repositories.len(), 3);
    world.arrives(&choice).await;
}

/// Each with the one reason that is told, and the files come all the same.
#[tokio::test]
async fn what_stands_in_the_way_of_a_history_is_named_and_the_files_come() {
    let world = World::new();
    for place in [
        "merging", "partial", "borrows", "tables", "linked", "replaced", "outside", "broken",
        "tree", "odd", "logged", "bisects",
    ] {
        world.repository(place);
    }
    world.git("merging", &["checkout", "-q", "-f", "main"]);
    let side = world.git("merging", &["rev-parse", "side"]);
    world.work("merging/.git/MERGE_HEAD", side);
    world.work("bisects/.git/BISECT_LOG", "x");
    world.git("partial", &["config", "extensions.partialClone", "origin"]);
    world.work(
        "borrows/.git/objects/info/alternates",
        "/workspace/merging/.git/objects\n",
    );
    world.work("tables/.git/reftable/tables.list", "");
    let refs = world.workspace.join("linked/.git/refs");
    std::fs::rename(&refs, world.workspace.join("linked/.git/elsewhere")).unwrap();
    world.link("linked/.git/refs", "elsewhere");
    // With what is shown in its place, git would call this one new.
    world.work("replaced/later", "x");
    world.commit("replaced", "third");
    let main = world.git("replaced", &["rev-parse", "main"]);
    let side = world.git("replaced", &["rev-parse", "side"]);
    world.git("replaced", &["replace", main.trim(), side.trim()]);
    let git = world.workspace.join("outside/.git");
    std::fs::rename(&git, world.home.join("outside.git")).unwrap();
    std::fs::write(
        &git,
        format!("gitdir: {}\n", world.home.join("outside.git").display()),
    )
    .unwrap();
    world.work("broken/.git/index", "no index");
    // A log of the stashes with a password in it.
    let log = world.workspace.join("logged/.git/logs/refs/stash");
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(
        &log,
        text.replace("WIP", "https://gardener:made-up@git.example.com WIP"),
    )
    .unwrap();
    // A path that git does not write.
    let blob = world.git("tree", &["hash-object", "-w", "a.txt"]);
    let entry = format!("100644 {}\tdir/.git./x", blob.trim());
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s\\n' \"$1\" | git -c core.protectNTFS=false update-index --index-info",
            "sh",
            &entry,
        ])
        .current_dir(world.workspace.join("tree"))
        .status();
    assert!(made.unwrap().success());
    world.git("odd", &["checkout", "-q", "-f", "-b", "a/-b"]);

    let mut folders = world.folders().await;
    let shown = folders.shown();
    let mut all = Vec::new();
    for (place, wanted) in [
        ("merging", Some(Obstacle::UnderWay)),
        ("bisects", Some(Obstacle::UnderWay)),
        ("partial", Some(Obstacle::Partial)),
        ("borrows", Some(Obstacle::Borrowed)),
        ("tables", Some(Obstacle::Form)),
        ("linked", Some(Obstacle::Link)),
        ("replaced", None),
        ("outside", Some(Obstacle::Elsewhere)),
        ("broken", Some(Obstacle::Git)),
        ("tree", Some(Obstacle::Index)),
        ("odd", Some(Obstacle::Branch)),
        ("logged", Some(Obstacle::StashLog)),
    ] {
        let found: Vec<Obstacle> = repository(&shown, place)
            .obstacles
            .iter()
            .copied()
            .collect();
        assert_eq!(found, Vec::from_iter(wanted), "{place}");
        let chosen = ready(folders.choose(&world.inside(), &only(&[place])).await);
        assert_eq!(
            chosen.repositories.len(),
            usize::from(wanted.is_none()),
            "{place}"
        );
        assert!(files_of(&chosen).contains(&&*format!("{place}/a.txt")));
        if wanted.is_some() {
            assert!(
                chosen
                    .files
                    .iter()
                    .all(|file| !file.path.contains("/.git/")),
                "{place}"
            );
        }
        all.push(place);
    }
    world.arrives(&only(&all)).await;
    assert_eq!(repository(&shown, "replaced").left_refs.count, 1);
}

#[tokio::test]
async fn refs_that_the_system_would_not_take_stay_also_when_they_are_packed() {
    let world = World::new();
    world.repository("shop");
    for name in [
        "heads/feature/ok",
        "heads/x/-y",
        "heads/with,comma",
        "tags/ü",
        "heads/(x)",
    ] {
        world.git("shop", &["update-ref", &format!("refs/{name}"), "main"]);
    }
    let one = world.git("shop", &["rev-parse", "main"]);
    let two = world.git("shop", &["rev-parse", "side"]);
    world.git("shop", &["replace", one.trim(), two.trim()]);
    for is_packed in [false, true] {
        if is_packed {
            world.git("shop", &["pack-refs", "--all"]);
        }
        let left = repository(&world.folders().await.shown(), "shop")
            .left_refs
            .clone();
        assert!(
            left.names
                .iter()
                .any(|name| name.starts_with("refs/replace/")),
            "{left:?}"
        );
        let Some(root) = world.arrives(&agreed(&["shop"], &["shop"])).await else {
            return;
        };
        let refs = git(
            &there(&root).join("shop"),
            &["for-each-ref", "--format=%(refname)"],
        );
        assert!(
            refs.contains("refs/heads/feature/ok") && !refs.contains("replace"),
            "{refs}"
        );
        let all = world.git("shop", &["for-each-ref", "--format=%(refname)"]);
        assert_eq!(
            all.lines().count(),
            refs.lines().count() + left.count as usize
        );
    }
}

#[tokio::test]
async fn other_forms_of_repositories_come_too() {
    let world = World::new();
    world.repository("detached");
    world.git("detached", &["stash", "-q", "-u"]);
    world.git("detached", &["checkout", "-q", "--detach", "HEAD~1"]);
    // Without a commit.
    world.init("new");
    world.work("new/a", "a");
    world.git("new", &["add", "a"]);
    std::fs::create_dir_all(world.workspace.join("long")).unwrap();
    world.git(
        "long",
        &["init", "-q", "-b", "main", "--object-format=sha256"],
    );
    world.work("long/a", "a");
    world.commit("long", "one");
    world.repository("packed");
    world.git("packed", &["gc", "-q"]);
    world.repository("flagged");
    world.git("flagged", &["reset", "-q", "--hard"]);
    world.git("flagged", &["update-index", "--assume-unchanged", "a.txt"]);
    world.work("flagged/a.txt", "nobody sees that\n");
    world.repository("lines");
    world.git("lines", &["config", "core.autocrlf", "input"]);
    world.repository("rights");
    world.git("rights", &["config", "core.fileMode", "false"]);
    world.runs("rights/a.txt");
    let shallow = world.workspace.join("packed");
    let from = format!("file://{}", shallow.display());
    git(
        &world.workspace,
        &["clone", "-q", "--depth", "1", &from, "shallow"],
    );
    let all = [
        "detached", "new", "long", "packed", "flagged", "lines", "rights", "shallow",
    ];
    let all = agreed(&all, &all);
    let chosen = world.chosen(&all).await;
    let places: BTreeSet<String> = chosen
        .repositories
        .iter()
        .map(|one| one.repository.clone())
        .collect();
    assert_eq!(places, all.folders);
    // Where the rights say nothing, it is as the index says.
    let runs = |path: &str| {
        chosen
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap()
            .run
    };
    assert!(!runs("rights/a.txt") && runs("rights/dir/run.sh"));
    world.arrives(&all).await;
}

#[tokio::test]
async fn links_come_if_they_stay_in_their_folder() {
    let world = World::new();
    world.repository("shop");
    let shop = world.workspace.join("shop");
    world.link("shop/turned", &format!("{}/dir", shop.display()));
    world.link("shop/away", "../docs/a");
    world.link("shop/far", "/etc/hostname");
    world.link("shop/into-git", ".git/HEAD");
    world.link("shop/over", "dir/../../docs");
    world.link("shop/nowhere", "nothing/here");
    world.git("shop", &["add", "turned", "away"]);
    world.git("shop", &["commit", "-q", "-m", "links"]);
    world.work("docs/a", "a");
    world.link("loose", "docs/a");
    let shown = world.folders().await.shown();
    let shop = folder(&shown, "shop");
    let mut left = shop.left_links.names.clone();
    left.sort_unstable();
    assert_eq!(left, ["shop/away", "shop/far", "shop/over"]);
    assert_eq!(shop.stays[&Why::Link].names, ["shop/into-git"]);
    assert_eq!(shown.stays[&Why::Link].names, ["loose"]);
    let chosen = world.chosen(&agreed(&["shop", "docs"], &["shop"])).await;
    assert_eq!(chosen.links["shop/turned"], "dir");
    assert_eq!(chosen.links["shop/dir/up"], "../a.txt");
    assert_eq!(chosen.links["shop/nowhere"], "nothing/here");
    assert_eq!(chosen.links.len(), 3);
    // To git the one is changed and the other gone, beside two that were so before.
    assert_eq!(chosen.repositories[0].changed, 4);
    world.arrives(&agreed(&["shop", "docs"], &["shop"])).await;
}

#[tokio::test]
async fn what_can_run_something_needs_a_yes_by_name() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/.claude/settings.json", "{}");
    world.work("shop/cfg/tasks.json", "{}");
    world.link("shop/.vscode", "cfg");
    world.work("shop/bare/HEAD", "x");
    world.work("shop/bare/commondir", "x");
    world.work("shop/.envrc", "x");
    world.work("shop/dir/mise.toml", "x");
    world.work("shop/.mise.toml", "x");
    world.work("shop/garden.code-workspace", "{}");
    // Only branches that are called so, with a file and a log for each.
    world.git("shop", &["branch", "mise.toml"]);
    world.git("shop", &["branch", "x.code-workspace"]);
    let mut folders = world.folders().await;
    let runs = folders.shown().runs;
    let runs: Vec<(Word, &str)> = runs
        .iter()
        .map(|one| (one.word, one.thing.path.as_str()))
        .collect();
    let wanted = [
        (Word::ClaudeSettings, "shop/.claude/settings.json"),
        (Word::VscodeTasks, "shop/.vscode/tasks.json"),
        (Word::Envrc, "shop/.envrc"),
        (Word::Mise, "shop/.mise.toml"),
        (Word::Mise, "shop/dir/mise.toml"),
        (Word::CodeWorkspace, "shop/garden.code-workspace"),
        (Word::BareRepository, "shop/bare/HEAD"),
    ];
    assert_eq!(runs, wanted);
    let mut choice = only(&["shop"]);
    choice.runs = strings(&["shop/.envrc", "shop/bare/HEAD"]);
    let answer = folders.choose(&world.inside(), &choice).await.unwrap();
    let Answer::Ask(open) = answer else {
        panic!("{answer:?}")
    };
    let open: Vec<&str> = open.iter().map(|(_, path)| path.as_str()).collect();
    assert_eq!(
        open,
        [
            "shop/.claude/settings.json",
            "shop/.vscode/tasks.json",
            "shop/.mise.toml",
            "shop/dir/mise.toml",
            "shop/garden.code-workspace"
        ]
    );
    choice.runs.extend(open.iter().map(|path| path.to_string()));
    let chosen = ready(folders.choose(&world.inside(), &choice).await);
    let Some((_root, items)) = world.place(&chosen) else {
        return;
    };
    assert_eq!(
        items[0]["runs"],
        json!([
            "bare-repository",
            "claude-settings",
            "code-workspace",
            "envrc",
            "mise",
            "vscode-tasks"
        ])
    );
}

/// Of a disk of Windows, where everything can be run.
#[tokio::test]
async fn where_everything_can_be_run_the_files_themselves_say_it() {
    let world = World::new();
    for (path, data) in [
        ("docs/picture.png", &b"\x89PNG"[..]),
        ("docs/build", b"#!/bin/sh\n"),
        ("docs/tool", b"\x7fELF"),
        ("docs/notes", b"notes"),
        ("real/run", b"notes"),
        ("real/picture.png", b"\x89PNG"),
    ] {
        world.work(path, data);
        if path != "real/picture.png" {
            world.runs(path);
        }
    }
    let chosen = world.chosen(&only(&["docs", "real"])).await;
    let runs = chosen.files.iter().filter(|file| file.run);
    let runs: Vec<&str> = runs.map(|file| file.path.as_str()).collect();
    assert_eq!(runs, ["docs/build", "docs/tool", "real/run"]);
}

#[tokio::test]
async fn what_can_never_come_says_why() {
    let world = World::new();
    let token = format!("ghp_{}", "a1B2".repeat(9));
    world.work("docs/a", "a");
    world.work(&format!("docs/{token}/a"), "a");
    world.work("docs/line\nbreak", "a");
    world.work("docs/git~1/a", "a");
    world.work("docs/half/.git/HEAD", "x");
    world.work("HEAD", "x");
    world.work(".git/HEAD", "x");
    world.work(".triple-c-moves/x", "x");
    let socket = world.workspace.join("docs/socket");
    let _socket = std::os::unix::net::UnixListener::bind(socket).unwrap();
    let odd: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(b"docs/\xff");
    std::fs::write(world.workspace.join(odd), "x").unwrap();
    let shown = world.folders().await.shown();
    let docs = &folder(&shown, "docs").stays;
    let counts: Vec<(Why, u64)> = docs
        .iter()
        .map(|(why, named)| (*why, named.count))
        .collect();
    assert_eq!(
        counts,
        [
            (Why::Name, 3),
            (Why::TokenInName, 1),
            (Why::Special, 1),
            (Why::NotARepository, 1)
        ]
    );
    let counts: Vec<(Why, u64)> = shown
        .stays
        .iter()
        .map(|(why, one)| (*why, one.count))
        .collect();
    assert_eq!(
        counts,
        [
            (Why::Name, 1),
            (Why::NotARepository, 1),
            (Why::MakesRepository, 1)
        ]
    );
    let said = json!(shown).to_string();
    assert!(!said.contains(&token) && !said.contains("line\\nbreak"));
    let chosen = world.chosen(&only(&["docs"])).await;
    assert_eq!(files_of(&chosen), ["docs/a"]);
    let nothing = world
        .folders()
        .await
        .choose(&world.inside(), &only(&[]))
        .await;
    assert!(matches!(nothing, Err(MoveError::NothingChosen)));
}
