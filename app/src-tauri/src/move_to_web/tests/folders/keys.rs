//! Keys in the names, the contents and the history of a project.

use super::super::super::folders::shown::{History, Key};
use super::super::super::folders::sort::Why;
use super::*;

/// Made up, and never as a whole in the source: others search this file too.
fn token() -> String {
    ["ghp¦_", &"a1B2".repeat(9)].concat().replace('¦', "")
}

fn keys_of(shown: &Shown, name: &str) -> Vec<(String, Why, bool)> {
    listed(&folder(shown, name).keys)
}

fn listed(keys: &[Key]) -> Vec<(String, Why, bool)> {
    let mut all: Vec<_> = keys
        .iter()
        .map(|key| (key.thing.path.clone(), key.why, key.is_tracked))
        .collect();
    all.sort();
    all
}

fn reasons_of(history: &History) -> Vec<(&str, Why)> {
    let all = history.reasons.iter();
    all.map(|one| (one.name.as_str(), one.why)).collect()
}

#[tokio::test]
async fn what_looks_like_a_key_is_never_ticked_also_if_git_tracks_it() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/deploy.key", "tracked");
    world.work("shop/src/client.rs", format!("let a = \"{}\";\n", token()));
    world.commit("shop", "keys");
    world.work("shop/.env", "A=b");
    world.work("shop/new.txt", token());
    world.work("shop/ignored/id_rsa", "x");
    world.work("shop/src/keys/mod.rs", "pub mod tests;\n");
    world.work(
        "shop/src/tokens/list.rs",
        format!("let password = \"{}\";\n", "a1B2c3D4".repeat(3)),
    );
    world.work("shop/.env.example", "PASSWORD=\n");
    world.work("shop/.vscode/settings.json", "{\"editor.tabSize\": 2}\n");
    // Nobody looks into what can be made again.
    world.work("shop/node_modules/a/key.pem", "x");
    world.work(".npmrc", "x");
    let mut folders = world.folders().await;
    let shown = folders.shown();
    let wanted = [
        ("shop/.env", Why::Key, false),
        ("shop/deploy.key", Why::Key, true),
        ("shop/ignored/id_rsa", Why::Key, false),
        ("shop/new.txt", Why::HasKey, false),
        ("shop/src/client.rs", Why::HasKey, true),
        ("shop/src/tokens/list.rs", Why::HasKey, false),
    ]
    .map(|(path, why, is_tracked)| (path.to_string(), why, is_tracked));
    assert_eq!(keys_of(&shown, "shop"), wanted);
    assert!(!json!(shown).to_string().contains(&token()));

    // The history has the name of the one, so it needs a yes too.
    let history = &repository(&shown, "shop").history;
    assert!(history.needs_yes && history.open.is_empty(), "{history:?}");
    let reasons = [
        ("deploy.key", Why::Key),
        // Its name says nothing, but git has the file.
        ("src/client.rs", Why::HasKey),
    ];
    assert_eq!(reasons_of(history), reasons);
    let mut choice = Choice {
        history: strings(&["shop"]),
        ..only(&["shop"])
    };
    let chosen = world.chosen(&choice).await;
    let sent = files_of(&chosen);
    assert!(
        wanted
            .iter()
            .all(|(path, ..)| !sent.contains(&path.as_str())),
        "{sent:?}"
    );
    assert!(sent.contains(&"shop/src/keys/mod.rs") && sent.contains(&"shop/.env.example"));
    assert!(sent.contains(&"shop/.vscode/settings.json"));
    world.arrives(&choice).await;

    // Each comes with its own tick, for nobody but its owner.
    choice.keys = strings(&["shop/.env", "shop/deploy.key", "shop/src/client.rs"]);
    let chosen = world.chosen(&choice).await;
    for file in &chosen.files {
        assert_eq!(
            file.private,
            choice.keys.contains(&file.path),
            "{}",
            file.path
        );
    }
    let sent = files_of(&chosen);
    assert!(choice.keys.iter().all(|path| sent.contains(&path.as_str())));
    world.arrives(&choice).await;
    // One that is no key, or is in something that is not ticked, cannot be ticked as one.
    for path in ["shop/a.txt", "shop/node_modules/a/key.pem"] {
        let wrong = Choice {
            keys: strings(&[path]),
            ..only(&["shop"])
        };
        let answer = folders.choose(&world.inside(), &wrong).await;
        assert!(matches!(answer, Err(MoveError::Changed { .. })), "{path}");
    }
    let both = Choice {
        more: strings(&["shop/node_modules"]),
        keys: strings(&["shop/node_modules/a/key.pem"]),
        ..choice.clone()
    };
    let chosen = world.chosen(&both).await;
    assert!(files_of(&chosen).contains(&"shop/node_modules/a/key.pem"));
}

/// `secrets.rs` is most often a part of a program. If git tracks it and nothing was found in
/// all of it, it is listed apart. **It is not ticked either.**
#[tokio::test]
async fn a_program_about_keys_is_doubtful_if_nothing_is_found_in_all_of_it() {
    let world = World::new();
    world.repository("shop");
    let harmless = "pub fn read(name: &str) -> String { std::env::var(name).unwrap() }\n";
    world.work("shop/src/secrets.rs", harmless);
    world.work("shop/src/ssh_keys.rs", harmless);
    world.work(
        "shop/credentials.py",
        "import os\npassword = os.environ['A']\n",
    );
    // Each of these stays marked.
    world.work("shop/secrets.py", format!("TOKEN = \"{}\"\n", token()));
    world.work(
        "shop/late/secrets.py",
        format!("{}T = \"{}\"\n", "# a line\n".repeat(50_000), token()),
    );
    world.work(
        "shop/wifi/secrets.py",
        "secrets = {\"password\": \"sommerwiese\"}\n",
    );
    world.work("shop/large/secrets.py", "# a line\n".repeat(200_000));
    world.work("shop/binary/secrets.py", b"a = 1\n\0\0");
    world.work("shop/data/credentials.json", "{}\n");
    world.work("shop/ssh/id_rsa.py", harmless);
    world.commit("shop", "a program about keys");
    world.work("shop/new/secrets.rs", harmless);
    world.work("shop/ignored/secrets.rs", harmless);
    world.work("docs/secrets.rs", harmless);
    let shown = world.folders().await.shown();
    let doubtful = [
        "shop/credentials.py",
        "shop/src/secrets.rs",
        "shop/src/ssh_keys.rs",
    ];
    let wanted_doubtful = doubtful.map(|path| (path.to_string(), Why::Doubtful, true));
    assert_eq!(listed(&folder(&shown, "shop").doubtful), wanted_doubtful);
    let wanted = [
        ("shop/binary/secrets.py", Why::HasKey, true),
        ("shop/data/credentials.json", Why::Key, true),
        ("shop/ignored/secrets.rs", Why::Key, false),
        ("shop/large/secrets.py", Why::HasKey, true),
        ("shop/late/secrets.py", Why::HasKey, true),
        ("shop/new/secrets.rs", Why::Key, false),
        ("shop/secrets.py", Why::HasKey, true),
        ("shop/ssh/id_rsa.py", Why::Key, true),
        ("shop/wifi/secrets.py", Why::HasKey, true),
    ]
    .map(|(path, why, is_tracked)| (path.to_string(), why, is_tracked));
    assert_eq!(keys_of(&shown, "shop"), wanted);
    let of_docs = [("docs/secrets.rs".to_string(), Why::Key, false)];
    assert_eq!(keys_of(&shown, "docs"), of_docs);

    let mut choice = Choice {
        history: strings(&["shop"]),
        ..only(&["shop", "docs"])
    };
    let chosen = world.chosen(&choice).await;
    let sent = files_of(&chosen);
    assert!(doubtful.iter().all(|path| !sent.contains(path)), "{sent:?}");
    world.arrives(&choice).await;
    // One yes for all of them.
    choice.keys = strings(&doubtful);
    let chosen = world.chosen(&choice).await;
    let sent = files_of(&chosen);
    for path in doubtful {
        let one = chosen.files.iter().find(|file| file.path == path);
        assert!(!one.unwrap().private, "{path}");
    }
    let kept = wanted.iter().chain(&of_docs);
    let kept = kept.filter(|(path, ..)| sent.contains(&path.as_str()));
    assert_eq!(kept.count(), 0, "{sent:?}");
    world.arrives(&choice).await;

    // Of the history only the names are known, so it needs a yes for each of them. Those of
    // keys themselves come first.
    let history = &repository(&shown, "shop").history;
    assert!(history.needs_yes);
    assert_eq!(
        reasons_of(history),
        [
            ("data/credentials.json", Why::Key),
            ("ssh/id_rsa.py", Why::Key),
            ("binary/secrets.py", Why::HasKey),
            ("large/secrets.py", Why::HasKey),
            ("late/secrets.py", Why::HasKey),
            ("secrets.py", Why::HasKey),
            ("wifi/secrets.py", Why::HasKey),
            ("credentials.py", Why::Doubtful),
            ("src/secrets.rs", Why::Doubtful),
            ("src/ssh_keys.rs", Why::Doubtful),
        ]
    );
}

/// Also if there are more than are kept.
#[tokio::test]
async fn names_of_keys_themselves_are_not_lost_among_programs_about_keys() {
    let world = World::new();
    world.repository("shop");
    for number in 0..1_500 {
        world.work(&format!("shop/a{number:04}/secrets.rs"), "");
    }
    world.work("shop/z/server.pem", "x");
    world.commit("shop", "many");
    let shown = world.folders().await.shown();
    let history = &repository(&shown, "shop").history;
    let reasons = reasons_of(history);
    assert_eq!(reasons[0], ("z/server.pem", Why::Key));
    assert_eq!(reasons[1], ("a0000/secrets.rs", Why::Doubtful));
    assert_eq!(reasons.len() as u64 + history.more_reasons, 1_501);
}

/// When a folder is ticked that can be made again, the keys in it are asked about too.
#[tokio::test]
async fn keys_in_what_is_ticked_besides_stay_until_they_are_ticked() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/node_modules/a/index.js", "1");
    world.work("shop/node_modules/a/.env", "A=b");
    world.work("shop/node_modules/a/b.js", token());
    let choice = Choice {
        more: strings(&["shop/node_modules"]),
        ..only(&["shop"])
    };
    let chosen = world.chosen(&choice).await;
    let sent: Vec<&str> = files_of(&chosen);
    let sent = sent.iter().filter(|path| path.contains("node_modules"));
    assert_eq!(sent.collect::<Vec<_>>(), [&"shop/node_modules/a/index.js"]);
}

/// What stays as a file would come in the objects all the same.
#[tokio::test]
async fn a_key_in_what_git_has_needs_a_yes_for_the_history() {
    let world = World::new();
    for place in ["content", "staged", "doubtful", "main", "fine"] {
        world.repository(place);
        world.git(place, &["reset", "-q", "--hard"]);
    }
    world.work("content/deploy.yml", format!("t: {}\n", token()));
    world.commit("content", "with a token");
    world.work("staged/.env", "PASSWORD=sommerwiese\n");
    world.git("staged", &["add", ".env"]);
    // It is gone from the folder, and git still has it.
    world.work("staged/gone.pem", "x");
    world.git("staged", &["add", "gone.pem"]);
    std::fs::remove_file(world.workspace.join("staged/gone.pem")).unwrap();
    world.work("doubtful/src/secrets.rs", "pub mod tests;\n");
    world.commit("doubtful", "a program about keys");
    // The objects of a worktree are in its main repository.
    world.git("main", &["worktree", "add", "-q", "../tree", "-b", "tree"]);
    world.work("tree/notes.txt", token());
    world.work("tree/.env", "A=b");
    world.git("tree", &["add", "notes.txt", ".env"]);
    // Not in git: the file stays, and nothing of it is in the history.
    world.work("fine/.env", "A=b");
    world.work("fine/notes.txt", token());
    let shown = world.folders().await.shown();
    for (place, wanted) in [
        ("content", &[("deploy.yml", Why::HasKey)][..]),
        ("staged", &[(".env", Why::Key), ("gone.pem", Why::Key)]),
        ("doubtful", &[("src/secrets.rs", Why::Doubtful)]),
        ("main", &[(".env", Why::Key), ("notes.txt", Why::HasKey)]),
        ("tree", &[]),
        ("fine", &[]),
    ] {
        let history = &repository(&shown, place).history;
        assert_eq!(reasons_of(history), wanted, "{place}");
        assert_eq!(history.needs_yes, !wanted.is_empty(), "{place}");
        if place == "tree" {
            continue;
        }
        let chosen = world.chosen(&only(&[place])).await;
        let comes = chosen.repositories.len();
        assert_eq!(comes, usize::from(wanted.is_empty()), "{place}");
        let choice = Choice {
            history: strings(&[place]),
            ..only(&[place])
        };
        assert_eq!(world.chosen(&choice).await.repositories.len(), 1, "{place}");
    }
}

/// A page shows everything once, and asks again with what was ticked before.
#[tokio::test]
async fn the_same_folders_can_be_chosen_from_again_and_again() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/node_modules/a/index.js", "1");
    world.work("shop/node_modules/a/.envrc", "x=1");
    // What can be made again in such a folder is a part of it.
    world.work("shop/node_modules/a/node_modules/b/index.js", "1");
    world.work("shop/.envrc", "x=1");
    let mut folders = world.folders().await;
    let mut choice = Choice {
        more: strings(&["shop/node_modules", "shop/ignored"]),
        ..only(&["shop"])
    };
    for _ in 0..2 {
        let open = folders.choose(&world.inside(), &choice).await.unwrap();
        assert_eq!(open.open_runs.len(), 2);
        assert!(!files_of(&open).iter().any(|path| path.ends_with(".envrc")));
        choice.runs = open.open_runs.into_iter().map(|(_, path)| path).collect();
        let chosen = ready(folders.choose(&world.inside(), &choice).await);
        let sent = files_of(&chosen);
        for path in [
            "shop/node_modules/a/index.js",
            "shop/node_modules/a/node_modules/b/index.js",
            "shop/ignored/two",
            "shop/.envrc",
        ] {
            assert!(sent.contains(&path), "{path}: {sent:?}");
        }
        // Less than before.
        let less = ready(
            folders
                .choose(
                    &world.inside(),
                    &Choice {
                        more: strings(&[]),
                        ..choice.clone()
                    },
                )
                .await,
        );
        assert!(!files_of(&less)
            .iter()
            .any(|path| path.contains("node_modules")));
        choice.runs.clear();
    }
}

/// The page shows no such line, so whoever asks for one has seen something else.
#[tokio::test]
async fn an_ignored_key_is_no_line_and_needs_its_own_tick() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/secret.log", "x");
    world.work("shop/plain.log", token());
    world.work("shop/ignored/id_rsa", "x");
    let mut folders = world.folders().await;
    for path in ["shop/secret.log", "shop/plain.log"] {
        let line = Choice {
            more: strings(&[path]),
            ..only(&["shop"])
        };
        let answer = folders.choose(&world.inside(), &line).await;
        assert!(matches!(answer, Err(MoveError::Changed { .. })), "{path}");
        let key = Choice {
            keys: strings(&[path]),
            ..only(&["shop"])
        };
        let chosen = ready(folders.choose(&world.inside(), &key).await);
        assert!(files_of(&chosen).contains(&path), "{path}");
    }
    let folder = Choice {
        more: strings(&["shop/ignored"]),
        ..only(&["shop"])
    };
    let chosen = ready(folders.choose(&world.inside(), &folder).await);
    let sent = files_of(&chosen);
    assert!(sent.contains(&"shop/ignored/two") && !sent.contains(&"shop/ignored/id_rsa"));
}

/// Each way in which a key can still be in the objects when no branch shows it any more.
#[tokio::test]
async fn names_of_keys_are_found_everywhere_in_a_history() {
    let world = World::new();
    let ways = [
        "deleted", "amended", "merged", "stashed", "unstaged", "fine",
    ];
    for place in ways {
        world.repository(place);
        world.git(place, &["reset", "-q", "--hard"]);
    }
    world.work("deleted/certs/server.pem", "x");
    world.commit("deleted", "with");
    std::fs::remove_file(world.workspace.join("deleted/certs/server.pem")).unwrap();
    world.commit("deleted", "without");
    world.work("amended/.env", "x");
    world.commit("amended", "with");
    std::fs::remove_file(world.workspace.join("amended/.env")).unwrap();
    world.git("amended", &["add", "-A"]);
    world.git(
        "amended",
        &["commit", "-q", "--amend", "--allow-empty", "-m", "without"],
    );
    // Only the merge itself brings it.
    world.git("merged", &["checkout", "-q", "side"]);
    world.work("merged/other", "x");
    world.commit("merged", "side");
    world.git("merged", &["merge", "-q", "--no-commit", "main"]);
    world.work("merged/id_ed25519", "x");
    world.commit("merged", "merge");
    world.git("merged", &["rm", "-q", "--cached", "id_ed25519"]);
    world.git("merged", &["commit", "-q", "-m", "without"]);
    std::fs::remove_file(world.workspace.join("merged/id_ed25519")).unwrap();
    world.work("stashed/.env", "x");
    world.git("stashed", &["stash", "-q", "-u"]);
    let shown = world.folders().await.shown();
    for (place, wanted) in [
        ("deleted", &["certs/server.pem"][..]),
        ("amended", &[".env"]),
        ("merged", &["id_ed25519"]),
        ("stashed", &[".env"]),
        ("fine", &[]),
    ] {
        let history = &repository(&shown, place).history;
        let names: Vec<&str> = reasons_of(history).iter().map(|(name, _)| *name).collect();
        assert_eq!(names, wanted, "{place}");
        // Also where nothing was found, a page has to say what nobody can know.
        assert!(history.is_only_by_names);
        assert_eq!(history.needs_yes, !wanted.is_empty(), "{place}");
        // Without a yes only the files come.
        let chosen = world.chosen(&only(&[place])).await;
        assert_eq!(
            chosen.repositories.len(),
            usize::from(wanted.is_empty()),
            "{place}"
        );
        let choice = Choice {
            history: strings(&[place]),
            ..only(&[place])
        };
        assert_eq!(world.chosen(&choice).await.repositories.len(), 1, "{place}");
        world.arrives(&choice).await;
    }
    // A worktree has the history of its main repository, so that one is asked about.
    world.git(
        "deleted",
        &["worktree", "add", "-q", "../tree", "-b", "tree"],
    );
    let shown = world.folders().await.shown();
    assert!(!repository(&shown, "tree").history.needs_yes);
    let chosen = world.chosen(&only(&["deleted", "tree"])).await;
    assert!(chosen.repositories.is_empty());
}

#[tokio::test]
async fn a_token_in_a_name_is_shown_nowhere() {
    let world = World::new();
    world.repository("shop");
    world.work(&format!("shop/{}.txt", token()), "x");
    world.commit("shop", "a token");
    world.git(
        "shop",
        &["rm", "-q", "--cached", &format!("{}.txt", token())],
    );
    world.git("shop", &["branch", &token()]);
    let folders = world.folders().await;
    let shown = folders.shown();
    let history = &repository(&shown, "shop").history;
    assert!(history.needs_yes);
    assert!(!json!(shown).to_string().contains(&token()), "{shown:?}");
    assert_eq!(folder(&shown, "shop").stays[&Why::TokenInName].count, 1);
}

#[tokio::test]
async fn an_address_with_a_password_in_a_log_stays_with_its_log() {
    let world = World::new();
    world.repository("shop");
    let log = world.workspace.join("shop/.git/logs/HEAD");
    let text = std::fs::read_to_string(&log).unwrap();
    let from = "clone: from https://gardener:made-up@git.example.com/shop";
    std::fs::write(&log, text.replacen("commit (initial): first", from, 1)).unwrap();
    world.work("shop/.git/info/exclude", format!("# {}\n", token()));
    let shown = world.folders().await.shown();
    let shop = repository(&shown, "shop");
    assert_eq!(shop.left_logs, 2);
    assert!(shop.obstacles.is_empty());
    let chosen = world.chosen(&agreed(&["shop"], &["shop"])).await;
    let has = |path: &str| chosen.files.iter().any(|file| file.path == path);
    assert!(!has("shop/.git/logs/HEAD") && !has("shop/.git/info/exclude"));
    assert!(has("shop/.git/logs/refs/heads/main"));
    world.arrives(&agreed(&["shop"], &["shop"])).await;
}

/// Whoever cannot look into something says so, and does not call it a key.
#[tokio::test]
async fn what_nobody_could_look_into_is_counted() {
    let world = World::new();
    world.work("docs/picture", b"\x89PNG\0\0");
    world.work("docs/large.txt", "a line\n".repeat(2_500_000));
    world.work("docs/keys/large.rs", "// a line\n".repeat(400_000));
    world.work("docs/a", "a");
    // Longer than what is looked at in one go.
    let long = "a line\n".repeat(400_000);
    world.work("docs/long.txt", format!("{long}{}\n{long}", token()));
    let shown = world.folders().await.shown();
    let docs = folder(&shown, "docs");
    assert_eq!(docs.not_searched.count, 2, "{docs:?}");
    // Its name is one of keys, so it does not go unseen.
    assert_eq!(
        keys_of(&shown, "docs"),
        [
            ("docs/keys/large.rs".to_string(), Why::HasKey, false),
            ("docs/long.txt".to_string(), Why::HasKey, false)
        ]
    );
}

/// `tar` and the shell write some names in another way. A key in such a file would
/// not be found.
#[tokio::test]
async fn whatever_a_file_is_called_somebody_looks_into_it() {
    let world = World::new();
    let long = format!("{}/{}/über 🍐", "a".repeat(120), "b".repeat(120));
    let names = [
        "back\\slash",
        "back\\nslash",
        "-T",
        "--checkpoint-action=exec=id",
        "a b",
        "'\"$x`y`",
        "*",
        "ü",
        "\\101",
        "[a]",
        " a",
        &long,
    ];
    for name in names {
        world.work(&format!("docs/{name}"), token());
    }
    let keys = keys_of(&world.folders().await.shown(), "docs");
    let wanted: BTreeSet<String> = names.iter().map(|name| format!("docs/{name}")).collect();
    let found: BTreeSet<String> = keys.iter().map(|(path, ..)| path.clone()).collect();
    assert_eq!(found, wanted);
    assert!(keys.iter().all(|(_, why, _)| *why == Why::HasKey));
}

/// Its zeros would be a file in which nobody can write a key.
#[tokio::test]
async fn a_file_that_could_not_be_read_to_its_end_was_not_searched() {
    use super::super::project::{half_read, READ_ERROR};
    let world = World::new();
    world.init("pile");
    world.work("pile/a.txt", "only words\n");
    world.commit("pile", "one");
    let history = |shown: Shown| repository(&shown, "pile").history.clone();
    let before = history(world.folders().await.shown());
    assert!(!before.needs_yes, "{before:?}");
    world.before_tar(&half_read("pile/a.txt", 0, READ_ERROR), false);
    let shown = world.folders().await.shown();
    assert!(history(shown).needs_yes);
}
