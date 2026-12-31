//! Containers of somebody who wants to run something with us, or to have us keep
//! more than there is room for.

use super::super::super::folders::ask;
use super::super::super::folders::budget::Budget;
use super::super::super::folders::names::{in_git, is_place};
use super::super::super::folders::repositories::Obstacle;
use super::super::super::folders::tree::{self, Tree};
use super::random::sh;
use super::*;

/// Every program that a repository can name, each of which leaves a file when it runs.
fn trap(world: &World, place: &str) -> PathBuf {
    let traps = world.home.join("traps");
    std::fs::create_dir_all(&traps).unwrap();
    let program = put(
        &world.home,
        "trap.sh",
        format!(
            "#!/bin/sh\ntouch '{}'/\"$1\"\nshift\ncat 2>/dev/null\n",
            traps.display()
        ),
    );
    runs(&program);
    let trap = |name: &str| format!("{} {name}", program.display());
    world.work(
        &format!("{place}/.gitattributes"),
        "* filter=odd diff=odd\n*.two filter=two\n",
    );
    world.work(&format!("{place}/b.two"), "two\n");
    world.commit(place, "attributes");
    let hooks = world.workspace.join(place).join(".git/own-hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for name in [
        "post-index-change",
        "reference-transaction",
        "pre-commit",
        "post-checkout",
        "fsmonitor-watchman",
    ] {
        let hook = hooks.join(name);
        std::fs::write(
            &hook,
            format!("#!/bin/sh\nexec {} </dev/null\n", trap("hook")),
        )
        .unwrap();
        runs(&hook);
    }
    // It is started without a shell, so it can have no words behind it.
    let gpg = put(
        &world.home,
        "gpg.sh",
        format!("#!/bin/sh\nexec {}\n", trap("gpg")),
    );
    runs(&gpg);
    let more = world.work(
        &format!("{place}/.git/more"),
        format!(
            "[core]\n\tfsmonitor = {}\n[filter \"three\"]\n\tclean = {}\n",
            trap("included"),
            trap("three")
        ),
    );
    for (name, value) in [
        ("core.hooksPath", hooks.to_str().unwrap().to_string()),
        ("include.path", more.to_str().unwrap().to_string()),
        ("filter.odd.clean", trap("clean")),
        ("filter.odd.smudge", trap("smudge")),
        ("filter.odd.required", "true".to_string()),
        ("filter.two.process", trap("process")),
        ("diff.external", trap("external")),
        ("diff.odd.textconv", trap("textconv")),
        ("diff.odd.command", trap("command")),
        ("gpg.program", gpg.to_str().unwrap().to_string()),
        ("log.showSignature", "true".to_string()),
        ("core.pager", trap("pager")),
        ("core.sshCommand", trap("ssh")),
        ("core.askPass", trap("ask")),
        ("credential.helper", format!("!{}", trap("credential"))),
        ("uploadpack.packObjectsHook", trap("pack")),
    ] {
        world.git(place, &["config", name, &value]);
    }
    traps
}

fn runs(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn ran(traps: &Path) -> BTreeSet<String> {
    let all = std::fs::read_dir(traps).unwrap();
    all.map(|one| one.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[tokio::test]
async fn git_runs_nothing_that_a_repository_names() {
    let world = World::new();
    world.repository("shop");
    // A commit with something that looks like a signature.
    let signed = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@example.invalid> 1 +0000\n\
        committer A <a@example.invalid> 1 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n x\n -----END PGP SIGNATURE-----\n\nsigned\n";
    let file = put(&world.home, "signed", signed);
    let commit = world.git(
        "shop",
        &[
            "hash-object",
            "-w",
            "--literally",
            "-t",
            "commit",
            file.to_str().unwrap(),
        ],
    );
    world.git("shop", &["update-ref", "refs/heads/signed", commit.trim()]);
    let traps = trap(&world, "shop");
    world.work("shop/a.txt", "changed again\n");
    // Of the same size at another time: git has to compare the content.
    world.work("shop/b.two", "owt\n");
    world.work("shop/staged.txt", "STAGED\n");
    let shown = world.folders().await.shown();
    world.chosen(&only(&["shop"])).await;
    assert_eq!(ran(&traps), BTreeSet::new());
    let shop = repository(&shown, "shop");
    assert!(shop.obstacles.is_empty(), "{shop:?}");
    assert_eq!(shop.branch.as_deref(), Some("main"));

    // The traps are good: without what we do, git walks into them.
    for arguments in [
        &["status"][..],
        &["diff"],
        &["log", "--all", "-p", "--ext-diff"],
        &["log", "-1", "signed"],
        &["diff-tree", "-p", "--textconv", "--root", "main"],
    ] {
        let _ = Command::new("git")
            .args(arguments)
            .current_dir(world.workspace.join("shop"))
            .envs(WHO.iter().copied())
            .output();
    }
    let ran = ran(&traps);
    for wanted in ["included", "clean", "hook", "gpg"] {
        assert!(ran.contains(wanted), "{wanted}: {ran:?}");
    }
    assert!(
        ran.contains("external") || ran.contains("command"),
        "{ran:?}"
    );
}

/// `git status` and the like fetch what is missing, over a program that the
/// address names.
#[tokio::test]
async fn nothing_is_fetched_for_a_repository_that_has_not_all() {
    let world = World::new();
    world.repository("shop");
    let traps = world.home.join("traps");
    std::fs::create_dir_all(&traps).unwrap();
    let program = put(
        &world.home,
        "trap.sh",
        format!("#!/bin/sh\ntouch '{}'/fetch\n", traps.display()),
    );
    runs(&program);
    let url = format!("ext::{} x", program.display());
    for (name, value) in [
        ("remote.origin.url", url.as_str()),
        ("remote.origin.promisor", "true"),
        ("protocol.ext.allow", "always"),
        ("protocol.allow", "always"),
        ("extensions.partialClone", "origin"),
        ("core.repositoryFormatVersion", "1"),
    ] {
        world.git("shop", &["config", name, value]);
    }
    let tree = world.git("shop", &["rev-parse", "main^{tree}"]);
    let (start, end) = tree.trim().split_at(2);
    let object = world
        .workspace
        .join(format!("shop/.git/objects/{start}/{end}"));
    std::fs::rename(&object, world.home.join("object")).unwrap();
    let shown = world.folders().await.shown();
    assert_eq!(ran(&traps), BTreeSet::new());
    assert!(
        repository(&shown, "shop")
            .obstacles
            .contains(&Obstacle::Partial)
            || repository(&shown, "shop")
                .obstacles
                .contains(&Obstacle::Git)
    );
    let _ = Command::new("git")
        .args(["log", "--stat", "main"])
        .current_dir(world.workspace.join("shop"))
        .envs(WHO.iter().copied())
        .output();
    assert_eq!(ran(&traps), strings(&["fetch"]));
}

/// A git before 2.31 does not take settings from the environment. Then ours do not
/// hold, and nothing is asked.
#[tokio::test]
async fn a_git_that_does_not_take_our_settings_is_asked_nothing() {
    let world = World::new();
    world.repository("shop");
    let traps = trap(&world, "shop");
    world.work("shop/a.txt", "changed again\n");
    let old = ask::ASK.replace("  export GIT_CONFIG_COUNT=\"$n\"\n", "");
    assert_ne!(old, ask::ASK);
    world.instead("diff-tree", &old);
    let shown = world.folders().await.shown();
    assert_eq!(ran(&traps), BTreeSet::new());
    let shop = repository(&shown, "shop");
    assert_eq!(Vec::from_iter(shop.obstacles.iter()), [&Obstacle::Git]);
    let chosen = world.chosen(&only(&["shop"])).await;
    assert!(chosen.repositories.is_empty() && files_of(&chosen).contains(&"shop/a.txt"));
}

#[tokio::test]
async fn a_filter_changes_nothing_of_the_numbers() {
    let world = World::new();
    world.repository("shop");
    world.git("shop", &["config", "filter.up.clean", "tr a-z A-Z"]);
    world.work("shop/.gitattributes", "*.up filter=up\n");
    world.work("shop/one.up", "small\n");
    world.work("shop/two.up", "small\n");
    world.commit("shop", "filtered");
    world.work("shop/two.up", "changed\n");
    std::fs::remove_file(world.workspace.join("shop/one.up")).unwrap();
    world.arrives(&only(&["shop"])).await;
}

fn record(kind: char, size: &str, path: &str) -> Vec<u8> {
    format!("r\t{kind}\t{size}\t1.5\t644\t1:2\t{path}\0\0").into_bytes()
}

fn parsed(records: &[Vec<u8>], end: &str) -> Result<Tree, MoveError> {
    let mut data = records.concat();
    data.extend_from_slice(end.as_bytes());
    Tree::parse(&mut &data[..], &Budget::default())
}

/// With names of one letter, the limit for the names would only come after gigabytes.
#[test]
fn a_list_of_short_names_without_an_end_ends_the_look() {
    struct Endless(std::io::Cursor<Vec<u8>>);
    impl std::io::Read for Endless {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            if self.0.position() == self.0.get_ref().len() as u64 {
                self.0.set_position(0);
            }
            std::io::Read::read(&mut self.0, to)
        }
    }
    let one = b"r\tf\t3\t1.0\t644\t1:1\ta\0\0";
    let mut list = Endless(std::io::Cursor::new(one.repeat(1_000)));
    let found = tree::Tree::parse(&mut list, &Budget::default());
    let wanted = MoveError::TooManyThings { name: "a".into() };
    // Whoever has as many files of his own has nothing that could be made again.
    let help = "Move it out of them if it does not have to come.";
    assert!(wanted.to_string().contains(help));
    assert_eq!(found.unwrap_err(), wanted);
}

#[test]
fn a_list_that_is_not_as_it_has_to_be_ends_the_look() {
    let good = [
        record('d', "0", "a"),
        record('f', "3", "a/b"),
        record('f', "3", "c"),
    ];
    let tree = parsed(&good, "end\t0\0").unwrap();
    assert_eq!(tree.path(tree.find(tree::ROOT, "a/b").unwrap()), "a/b");
    assert!(parsed(&good, "end\t1\0").unwrap().is_incomplete);
    let long = "x".repeat(5_000);
    let endless = "x".repeat(70_000);
    for (what, records, end) in [
        ("cut off", vec![record('f', "3", "c")], ""),
        ("cut off in a record", vec![record('f', "3", "c")], "end\t"),
        ("no folder", vec![], "end\t2\0"),
        (
            "twice",
            vec![record('f', "3", "c"), record('f', "4", "c")],
            "end\t0\0",
        ),
        (
            "twice, one a folder",
            vec![record('d', "3", "c"), record('f', "4", "c")],
            "end\t0\0",
        ),
        ("nowhere", vec![record('f', "3", "a/b")], "end\t0\0"),
        (
            "in a file",
            vec![record('f', "3", "a"), record('f', "3", "a/b")],
            "end\t0\0",
        ),
        (
            "back again",
            vec![good[0].clone(), good[2].clone(), good[1].clone()],
            "end\t0\0",
        ),
        ("no name", vec![record('f', "3", "")], "end\t0\0"),
        (
            "no name in a folder",
            vec![good[0].clone(), record('f', "3", "a/")],
            "end\t0\0",
        ),
        ("no number", vec![record('f', "x", "a")], "end\t0\0"),
        (
            "less than nothing",
            vec![record('f', "-1", "a")],
            "end\t0\0",
        ),
        (
            "no such number",
            vec![record('f', "99999999999999999999999", "a")],
            "end\t0\0",
        ),
        ("no fields", vec![b"abc\0\0".to_vec()], "end\t0\0"),
        ("a long name", vec![record('f', "3", &long)], "end\t0\0"),
        ("a longer one", vec![record('f', "3", &endless)], "end\t0\0"),
    ] {
        assert!(parsed(&records, end).is_err(), "{what}");
    }
    // Sizes and times that no file has are taken, and add up to no error.
    let huge = parsed(
        &[
            record('f', "18446744073709551615", "a"),
            record('f', "18446744073709551615", "b"),
        ],
        "end\t0\0",
    );
    assert_eq!(huge.unwrap().count(), 3);
}

/// What it says of itself is counted before anything of it is kept, and it ends.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_an_end_is_given_up() {
    for (part, script, wanted) in [
        ("-ignore_readdir_race", "i=0; while :; do i=$((i+1)); printf 'r\\tf\\t1\\t1\\t644\\t1:2\\t%s\\0\\0' $i; done | gzip -1", None),
        ("-ignore_readdir_race", "yes | tr -d '\\n' | gzip -1", Some(MoveError::Unexpected)),
        ("-ignore_readdir_race", "yes '' | tr '\\n' '\\0' | gzip -1", Some(MoveError::Unexpected)),
        ("-ignore_readdir_race", "cat /dev/zero | head -c 100000000000 | gzip -1", Some(MoveError::Unexpected)),
        ("diff-tree", "{ printf '=repository\\0=part branches\\0'; yes; } | gzip -1", Some(MoveError::TooMuchOfGit { name: "shop".into() })),
        ("diff-tree", "{ printf '=repository\\0=part config\\0'; yes aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa | tr '\\n' '\\0'; } | gzip -1", Some(MoveError::TooMuchOfGit { name: "shop".into() })),
        ("diff-tree", "{ printf '=repository\\0'; yes '=part history' | tr '\\n' '\\0'; } | gzip -1", Some(MoveError::TooMuchOfGit { name: "shop".into() })),
        ("diff-tree", "{ printf '=repository\\0'; yes \"$(printf '=part head|||=end 0')\" | tr '\\n|' '\\0\\0'; } | gzip -1", Some(MoveError::Unexpected)),
        ("diff-tree", "printf '=repository\\0=repository\\0' | gzip -1", Some(MoveError::Unexpected)),
        ("diff-tree", "printf '=repository\\0=part other\\0x\\0\\0=end 0\\0=all\\0' | gzip -1", Some(MoveError::Unexpected)),
    ] {
        let world = World::new();
        world.repository("shop");
        // The endless names are of 2,000,000 files: a shell needs too long for them.
        let script = if wanted.is_none() {
            "seq 1 100000000 | sed 's/.*/r\\tf\\t1\\t1\\t644\\t1:2\\t&|/' | tr '|\\n' '\\0\\0' | gzip -1"
        } else {
            script
        };
        world.instead(part, script);
        // The first one has as much room as the app gives. Of git, less is enough to see the end.
        let found = match part {
            "diff-tree" => {
                look_within(&world.inside(), || Budget::of(8 << 20, 32 << 20)).await
            }
            _ => look(&world.inside()).await,
        };
        let found = found.unwrap_err();
        match wanted {
            Some(wanted) => assert_eq!(found, wanted, "{script}"),
            None => assert!(matches!(found, MoveError::TooManyThings { .. }), "{found:?}"),
        }
    }
}

/// All names together count, not each by itself, however they come: with little room, and less
/// memory than would be needed for all that is sent. And of many large indexes, none is kept.
#[tokio::test(flavor = "multi_thread")]
async fn long_names_from_git_take_no_memory_without_end() {
    const LIMITED: &str = "TRIPLE_C_TEST_HAS_A_LIMIT";
    if std::env::var_os(LIMITED).is_none() {
        let name =
            "move_to_web::tests::folders::hostile::long_names_from_git_take_no_memory_without_end";
        let done = Command::new("sh")
            .args(["-c", "ulimit -d 250000 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(LIMITED, "yes")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    // 50 to 300 MB each, of which 2 may be held, and 8 may come.
    let budget = || Budget::of(2 << 20, 8 << 20);
    for part in ["filtered", "tracked", "before", "config", "history", "refs"] {
        // Longer than this, no branch comes.
        let (count, long, front) = match part {
            "before" => (330_000, 150, "1\\t1.0\\t1:1\\trefs/heads/"),
            "tracked" => (5_000, 60_000, "H 100644 0 0\\t"),
            _ => (5_000, 60_000, ""),
        };
        let end = if part == "refs" { "\\n" } else { "\\0" };
        let world = World::new();
        world.repository("shop");
        world.instead("diff-tree", &format!(
            "x=$(head -c {long} /dev/zero | tr '\\0' a); {{ printf '=repository\\0=part {part}\\0'; seq 1 {count} | sed \"s|.*|{front}&$x|\" | tr '\\n' '{end}'; }} | gzip -1"
        ));
        let found = look_within(&world.inside(), budget).await.unwrap_err();
        assert_eq!(
            found,
            MoveError::TooMuchOfGit {
                name: "shop".into()
            },
            "{part}"
        );
    }
    let world = World::new();
    for number in 0..20 {
        let git = world.workspace.join(format!("r{number}/.git"));
        world.init(&format!("r{number}"));
        let index = std::fs::File::create(git.join("index")).unwrap();
        index.set_len(16 << 20).unwrap();
        std::fs::write(git.join(format!("sharedindex.{}", "0".repeat(40))), "").unwrap();
    }
    let budget = || Budget::of(8 << 20, 32 << 20);
    look_within(&world.inside(), budget).await.unwrap();
}

/// The room that the list of this workspace takes by itself.
async fn room_of_the_list(world: &World) -> usize {
    let budget = Budget::default();
    let before = budget.left();
    Tree::read(&world.inside(), &budget).await.unwrap();
    before - budget.left()
}

/// Each of its paths is in several lists there.
#[tokio::test]
async fn what_comes_is_worked_out_within_the_same_room() {
    const COUNT: usize = 500;
    for make in ["touch \"$n\"", "ln -s ../a.txt \"$n\""] {
        let world = World::new();
        sh(&world, &format!(
            "echo a >a.txt; x=$(head -c 200 /dev/zero | tr '\\0' a); mkdir -p big/$x/$x/$x; cd big/$x/$x/$x; \
             for n in $(seq 1 {COUNT}); do {make}; done"
        ));
        let list = room_of_the_list(&world).await;
        // Five times the path of each.
        let whole = COUNT * 5 * 600;
        let of = |room: usize| move || Budget::of(list + room, 1 << 30);
        let found = look_within(&world.inside(), of(whole)).await.unwrap_err();
        assert_eq!(found, MoveError::TooManyThings { name: "big".into() });
        // Room for one of them, but not for two at once.
        let mut folders = look_within(&world.inside(), of(whole * 3 / 2))
            .await
            .unwrap();
        for _ in 0..3 {
            ready(folders.choose(&world.inside(), &only(&["big"])).await);
        }
    }
}

/// If the list has left no room, no repository is to blame for it.
#[tokio::test]
async fn a_repository_is_not_named_if_the_files_have_taken_the_room() {
    let world = World::new();
    world.repository("shop");
    sh(
        &world,
        "mkdir data; cd data; seq -f 'a-file-%g' 1 2000 | xargs touch",
    );
    let room = room_of_the_list(&world).await + 500;
    let budget = || Budget::of(room, 1 << 30);
    let found = look_within(&world.inside(), budget).await.unwrap_err();
    assert_eq!(
        found,
        MoveError::TooManyThings {
            name: "data".into()
        }
    );
    // Both say what to do, and neither a number that may be wrong.
    for error in [
        found,
        MoveError::TooMuchOfGit {
            name: "shop".into(),
        },
    ] {
        let text = error.to_string();
        assert!(
            text.contains("node_modules, count too: remove them"),
            "{text}"
        );
        assert!(!text.contains("2,000,000"), "{text}");
    }
}

/// The same each time: what is found has to be found again.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }
}

/// Real answers with something wrong in them: whatever comes of it, nobody stumbles, and
/// no path goes on that is none.
#[tokio::test(flavor = "multi_thread")]
async fn answers_with_mistakes_do_no_harm() {
    let world = World::new();
    world.repository("shop");
    world.git("shop", &["worktree", "add", "-q", "../fix", "-b", "fix"]);
    world.link("shop/l", "dir");
    world.work("shop/.env", "x");
    let mut dice = Dice(5);
    let (mut good, mut bad) = (0, 0);
    let source = include_str!("../../folders/tree.rs");
    let list = source
        .split("r#\"")
        .nth(1)
        .unwrap()
        .split("\"#")
        .next()
        .unwrap();
    for (part, script) in [("-ignore_readdir_race", list), ("diff-tree", ask::ASK)] {
        let real = world.home.join(part.trim_start_matches('-'));
        let changed = world.home.join("changed");
        let tee = script.replace(
            "| gzip -1",
            &format!("| tee '{}' | gzip -1", real.display()),
        );
        world.instead(part, &tee);
        world.folders().await;
        let data = std::fs::read(&real).unwrap();
        assert!(data.len() > 1_000);
        world.instead(part, &format!("gzip -1 < '{}'", changed.display()));
        let records: Vec<&[u8]> = data.split_inclusive(|byte| *byte == 0).collect();
        for _ in 0..150 {
            let mut all: Vec<Vec<u8>> = records.iter().map(|one| one.to_vec()).collect();
            for _ in 0..1 + dice.throw(3) {
                let (one, other) = (dice.throw(all.len()), dice.throw(all.len()));
                match dice.throw(6) {
                    0 => all.swap(one, other),
                    1 => all[one] = all[other].clone(),
                    2 => drop(all.remove(one)),
                    3 => {
                        let more = [
                            &b"../"[..],
                            b"/",
                            b"\n",
                            b"\xff",
                            b".git",
                            b"99999999999",
                            b"\t",
                            b"\0",
                            b"=",
                        ];
                        let at = dice.throw(all[one].len());
                        all[one].splice(at..at, more[dice.throw(more.len())].iter().copied());
                    }
                    4 => {
                        let at = dice.throw(all[one].len());
                        all[one].remove(at);
                    }
                    _ => {
                        let at = dice.throw(all[one].len());
                        all[one][at] ^= 1 << dice.throw(8);
                    }
                }
                if all.is_empty() {
                    break;
                }
                all.retain(|one| !one.is_empty());
            }
            std::fs::write(&changed, all.concat()).unwrap();
            let Ok(mut folders) = look(&world.inside()).await else {
                bad += 1;
                continue;
            };
            good += 1;
            let shown = folders.shown();
            let choice = Choice {
                folders: shown.folders.iter().map(|one| one.path.clone()).collect(),
                history: shown
                    .folders
                    .iter()
                    .flat_map(|one| &one.repositories)
                    .map(|one| one.thing.path.clone())
                    .collect(),
                ..Choice::default()
            };
            let Ok(Answer::Ready(chosen)) = folders.choose(&world.inside(), &choice).await else {
                continue;
            };
            for path in chosen
                .files
                .iter()
                .map(|file| &file.path)
                .chain(chosen.links.keys())
            {
                let is_fine = match path.split_once("/.git/") {
                    None => is_place(path),
                    Some((before, rest)) => {
                        let is_of_worktree = rest.starts_with("worktrees/fix/");
                        let rest = rest.strip_prefix("worktrees/fix/").unwrap_or(rest);
                        is_place(before) && in_git(rest, is_of_worktree).is_some()
                    }
                };
                assert!(is_fine, "{path:?}");
            }
        }
        world.instead.lock().unwrap().clear();
    }
    assert!(good > 40 && bad > 40, "{good} {bad}");
}

/// More than there are of anything are counted, and not shown.
#[tokio::test]
async fn a_page_gets_no_more_than_it_can_show() {
    let world = World::new();
    world.init("shop");
    world.work("shop/.gitignore", "*.no\n");
    for number in 0..600 {
        world.work(&format!("shop/{number}.no"), "x");
        world.work(&format!("shop/{number}.pem"), "x");
        world.work(&format!("shop/git~{number}"), "x");
        world.link(&format!("shop/{number}.link"), "../out");
        std::fs::create_dir_all(world.workspace.join(format!("shop/d{number}/.vscode"))).unwrap();
        world.work(&format!("shop/d{number}/.vscode/tasks.json"), "{}");
    }
    let shown = world.folders().await.shown();
    let shop = folder(&shown, "shop");
    assert_eq!(shop.lines.len() as u64 + shop.more_lines, 600);
    assert_eq!(shop.keys.len() as u64 + shop.more_keys, 600);
    assert!(shop.more_lines > 0 && shop.more_keys > 0);
    assert_eq!(shop.left_links.count, 600);
    let text = json!(shown).to_string();
    assert!(text.len() < 300_000, "{}", text.len());
}
