//! When a history may go without a yes. Asking is the default: each point that is not settled
//! has to ask by itself, whatever the others say.

use std::time::{Duration, Instant};

use super::super::super::folders::ask;
use super::super::super::folders::budget::Budget;
use super::super::super::folders::history::{weigh, Against};
use super::super::super::folders::repositories::Obstacle;
use super::super::super::folders::sort::Why;
use super::super::super::folders::tree::mark;
use super::random::sh;
use super::*;

/// A repository `shop` of which everything is known, and nothing is held against it.
const CLEAN: &str =
    "git init -q -b main shop; cd shop; echo a >a; ln -s a l; git add .; git commit -qm one\n";

fn key() -> String {
    format!("ghp{}{}", '_', "a1B2".repeat(9))
}

/// What came is not told apart by names only: the content itself is not in it.
fn sends_history(chosen: &Chosen, place: &str) -> bool {
    let objects = format!("{place}/.git/objects/");
    chosen
        .files
        .iter()
        .any(|file| file.path.starts_with(&objects))
}

async fn is_asked(world: &World, open: &[Open], reasons: &[(Why, &str)]) -> Result<(), String> {
    let mut folders = world.folders().await;
    let shown = folders.shown();
    let history = &repository(&shown, "shop").history;
    let found: Vec<(Why, &str)> = history
        .reasons
        .iter()
        .map(|one| (one.why, one.name.as_str()))
        .collect();
    let is_open = history.open.iter().eq(open);
    if !is_open || found != reasons || !history.needs_yes {
        return Err(format!("{history:?}"));
    }
    let chosen = ready(folders.choose(&world.inside(), &only(&["shop"])).await);
    if sends_history(&chosen, "shop") || chosen.without_yes != strings(&["shop"]) {
        return Err(format!("comes all the same: {:?}", chosen.without_yes));
    }
    let agreed = agreed(&["shop"], &["shop"]);
    let chosen = ready(folders.choose(&world.inside(), &agreed).await);
    match sends_history(&chosen, "shop") && chosen.without_yes.is_empty() {
        true => Ok(()),
        false => Err("does not come with a yes".to_string()),
    }
}

#[tokio::test]
async fn a_history_of_which_all_is_known_goes_without_a_yes() {
    let world = World::new();
    sh(&world, CLEAN);
    // A picture was read, and found to be none; and so was a long text, to its end.
    sh(&world, "cd shop; printf 'P\\0NG' >picture; yes line | head -c 3000000 >long; git add .; git commit -qm two; git tag -a v1 -m one; git tag v2 v1; git worktree add -q ../fix");
    // Nothing is staged in one whose folder and index are gone.
    sh(&world, "mkdir -p shop/.git/worktrees/old; echo /nowhere/.git >shop/.git/worktrees/old/gitdir; : >shop/.git/info/grafts");
    // The files of a submodule are not of this one, so nothing is missing without its folder.
    sh(&world, "cd shop; git update-index --add --cacheinfo 160000,$(git rev-parse HEAD),lib; git commit -qm lib");
    let mut folders = world.folders().await;
    let shown = folders.shown();
    let history = &repository(&shown, "shop").history;
    assert!(!history.needs_yes && history.open.is_empty(), "{history:?}");
    let chosen = ready(
        folders
            .choose(&world.inside(), &only(&["shop", "fix"]))
            .await,
    );
    assert!(sends_history(&chosen, "shop") && chosen.without_yes.is_empty());
    assert_eq!(chosen.repositories.len(), 2);
    world.arrives(&only(&["shop", "fix"])).await;
}

/// Each point by itself, as if just that one had not been found out.
#[tokio::test]
async fn each_single_thing_that_is_not_known_asks() {
    use super::super::super::folders::repositories::Repository as One;
    use super::super::super::folders::tree;
    type Change = fn(&mut Folders, usize);
    fn one(folders: &mut Folders, number: usize) -> &mut ask::Known {
        let one: &mut One = &mut folders.repositories[number];
        one.known.as_mut().unwrap()
    }
    let cases: &[(&str, Change, &[Open])] = &[
        (
            "names",
            |all, at| one(all, at).names.has_history = false,
            &[Open::Names],
        ),
        (
            "index",
            |all, at| one(all, at).names.has_index = false,
            &[Open::Index],
        ),
        (
            "kinds",
            |all, at| one(all, at).points_to_commits = false,
            &[Open::Hidden],
        ),
        (
            "not there",
            |all, at| one(all, at).not_there = 1,
            &[Open::Gone],
        ),
        (
            "not seen",
            |all, at| one(all, at).not_seen = 1,
            &[Open::Files],
        ),
        ("more", |all, at| one(all, at).names.more = 1, &[]),
        (
            "key",
            |all, at| {
                let keys = &mut one(all, at).names.keys;
                keys.insert((Why::Doubtful, "x".to_string()));
            },
            &[],
        ),
        (
            "not searched",
            |all, _| {
                let id = all.tree.find(0, "shop/a").unwrap();
                all.tree[id].marks |= mark::NOT_SEARCHED;
            },
            &[Open::Files],
        ),
        (
            "another kind of thing",
            |all, _| {
                let id = all.tree.find(0, "shop/a").unwrap();
                all.tree[id].kind = tree::Kind::Other;
            },
            &[Open::Files],
        ),
        (
            "git",
            |all, at| all.repositories[at].known = None,
            &[
                Open::Git,
                Open::Names,
                Open::Index,
                Open::Hidden,
                Open::Files,
                Open::Gone,
            ],
        ),
        (
            "unreadable",
            |all, at| {
                let obstacles = &mut all.repositories[at].obstacles;
                obstacles.insert(Obstacle::Unreadable);
            },
            &[Open::Git],
        ),
    ];
    let world = World::new();
    sh(&world, &format!("{CLEAN} git worktree add -q ../fix"));
    for (what, change, open) in cases {
        for place in ["shop", "fix"] {
            let mut folders = world.folders().await;
            assert!(folders.against.iter().all(|one| one.is_clean()));
            let at = |place: &str| {
                let is_it = |one: &One| folders.tree.path(one.place) == place;
                folders.repositories.iter().position(is_it).unwrap()
            };
            let (shop, number) = (at("shop"), at(place));
            change(&mut folders, number);
            let against = weigh(&folders.tree, &folders.repositories);
            // What only a main repository has.
            let of_main = [Open::Names, Open::Hidden];
            let mut wanted: BTreeSet<Open> = open.iter().copied().collect();
            if place == "fix" {
                wanted.retain(|one| !of_main.contains(one));
                if *what == "git" {
                    wanted.insert(Open::Worktree);
                }
                if ["names", "kinds"].contains(what) {
                    continue;
                }
            }
            assert_eq!(against[shop].open, wanted, "{what} {place}");
            assert!(!against[shop].is_clean(), "{what} {place}");
            // And what is chosen follows that, and nothing else.
            let chosen = ready(folders.choose(&world.inside(), &only(&["shop"])).await);
            assert!(!sends_history(&chosen, "shop"), "{what} {place}");
        }
    }
}

/// Git knows that it is there, and we do not.
#[tokio::test]
async fn a_file_in_a_folder_that_cannot_be_listed_is_not_taken_for_gone() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let world = World::new();
    sh(&world, &format!("{CLEAN} mkdir closed; echo x >closed/x; git add .; git commit -qm two; chmod 311 closed"));
    let shown = world.folders().await.shown();
    sh(&world, "chmod 755 shop/closed");
    let history = &repository(&shown, "shop").history;
    assert_eq!(history.open, [Open::Files].into());
}

/// The same with real git: whatever keeps somebody from knowing is a reason to ask.
#[tokio::test]
async fn whatever_git_or_a_folder_hides_asks() {
    let env = "printf x >.env; git add -f .env";
    let not_asked = [
        Open::Git,
        Open::Index,
        Open::Worktree,
        Open::Files,
        Open::Gone,
    ];
    let cases: Vec<(&str, String, Vec<Open>)> = vec![
        (
            "a graft hides older commits",
            format!("{env}; git commit -qm key; git rm -q .env; git commit -qm gone; git reflog expire --expire=now --all; git rev-parse HEAD >.git/info/grafts"),
            vec![Open::Hidden],
        ),
        (
            "a history that is cut off",
            "echo c >c; git add c; git commit -qm two; git rev-parse HEAD >.git/shallow".into(),
            vec![Open::Hidden],
        ),
        (
            "a branch with a name that git passes over",
            format!("git checkout -qb x; {env}; git commit -qm key; git checkout -q main; mv .git/refs/heads/x .git/refs/heads/x.lock; mv .git/logs $HOME/logs"),
            vec![Open::Hidden],
        ),
        (
            "a folder of refs of a worktree that nobody can list",
            "git worktree add -q ../fix; mkdir -p .git/worktrees/fix/refs/closed; chmod 311 .git/worktrees/fix/refs/closed".into(),
            vec![Open::Hidden],
        ),
        (
            "a ref that only a worktree knows",
            "git worktree add -q ../fix; cd ../fix; git update-ref refs/worktree/keep HEAD".into(),
            vec![Open::Hidden],
        ),
        (
            "a tag of a file",
            "git tag loose $(echo x | git hash-object -w --stdin)".into(),
            vec![Open::Hidden],
        ),
        (
            "a tag of a tag of a folder",
            "git tag -a one -m one HEAD^{tree}; git tag -a two -m two one; git tag -d one".into(),
            vec![Open::Hidden],
        ),
        ("a file that is gone", "mv a $HOME/a".into(), vec![Open::Gone]),
        (
            "a file whose place another thing has",
            "mv a $HOME/a; mkdir a; echo x >a/x".into(),
            vec![Open::Files],
        ),
        (
            "a file that is gone, whose name is no text and looks like another one",
            "echo x >$(printf 'b\\377'); echo x >$(printf 'b\\357\\277\\275'); git add .; git commit -qm two; mv $(printf 'b\\377') $HOME/".into(),
            vec![Open::Files],
        ),
        (
            "a file so deep that nobody goes there",
            "p=$(printf 'd/%.0s' $(seq 700)); mkdir -p $p; echo x >$p/x; git add .; git commit -qm two".into(),
            vec![Open::Files],
        ),
        (
            "a file of which only the beginning can be seen",
            "yes line | head -c 17000000 >long; git add .; git commit -qm long".into(),
            vec![Open::Files],
        ),
        (
            "a file in the folder of another repository",
            "mkdir in; echo x >in/x; git add .; git commit -qm in; git init -q in".into(),
            vec![Open::Files],
        ),
        (
            "a worktree with an index in two files",
            format!("git worktree add -q ../fix; cd ../fix; {env}; git update-index --split-index"),
            not_asked.to_vec(),
        ),
        (
            "a worktree with a pipe",
            format!("git worktree add -q ../fix; cd ../fix; {env}; mkfifo .gitattributes"),
            not_asked.to_vec(),
        ),
        (
            "a worktree outside",
            format!("git worktree add -q $HOME/fix; cd $HOME/fix; {env}"),
            vec![Open::Worktree],
        ),
        (
            "a worktree whose folder is gone",
            format!("git worktree add -q ../fix; cd ../fix; {env}; cd ..; mv fix $HOME/fix"),
            vec![Open::Worktree],
        ),
    ];
    for (what, script, open) in cases {
        // Root can list every folder.
        if what.contains("nobody can list") && unsafe { libc::geteuid() } == 0 {
            continue;
        }
        let world = World::new();
        sh(&world, &format!("{CLEAN} {script}"));
        let asked = is_asked(&world, &open, &[]).await;
        let reasons = (Why::Key, ".env");
        // Of a graft, git tells the older commits all the same.
        let asked = match what.contains("graft") {
            true => is_asked(&world, &open, &[reasons]).await,
            false => asked,
        };
        asked.unwrap_or_else(|error| panic!("{what}: {error}"));
    }
}

#[tokio::test]
async fn where_a_link_that_git_has_leads_is_looked_at_too() {
    let world = World::new();
    sh(
        &world,
        &format!("{CLEAN} ln -s 'x?{}' to; git add .", key()),
    );
    is_asked(&world, &[], &[(Why::HasKey, "to")]).await.unwrap();
}

/// In `node_modules` nobody looks until somebody has ticked it. Then it counts what was found.
#[tokio::test]
async fn a_repository_that_is_ticked_later_is_weighed_then() {
    for (text, is_clean) in [(key(), false), ("water: often".into(), true)] {
        let world = World::new();
        sh(&world, &format!("{CLEAN} git init -q node_modules/x; cd node_modules/x; echo 'token: {text}' >deploy.yml; git add .; git commit -qm x"));
        let mut folders = world.folders().await;
        let place = "shop/node_modules/x";
        let history = repository(&folders.shown(), place).history.clone();
        assert!(history.needs_yes && history.open == [Open::Files].into());
        let choice = Choice {
            more: strings(&[place]),
            ..only(&["shop"])
        };
        let chosen = ready(folders.choose(&world.inside(), &choice).await);
        assert_eq!(sends_history(&chosen, place), is_clean);
        assert_eq!(chosen.without_yes.contains(place), !is_clean);
        // And from then on it is said so.
        let history = repository(&folders.shown(), place).history.clone();
        assert_eq!(history.needs_yes, !is_clean);
        assert_eq!(history.reasons.len(), usize::from(!is_clean));
        let choice = Choice {
            history: strings(&[place]),
            ..choice
        };
        let chosen = ready(folders.choose(&world.inside(), &choice).await);
        assert!(sends_history(&chosen, place) && chosen.without_yes.is_empty());
    }
}

// ── time ─────────────────────────────────────────────────────────────────────

/// Whether somebody still waits at this pipe.
fn has_reader(pipe: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    let mut open = std::fs::File::options();
    open.write(true).custom_flags(libc::O_NONBLOCK);
    open.open(pipe).is_ok()
}

/// Whoever is ended is gone a moment later.
async fn until_left(pipe: &Path) {
    let start = Instant::now();
    while has_reader(pipe) {
        assert!(start.elapsed().as_secs() < 60, "it still waits");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn with_pipe() -> (World, PathBuf) {
    let world = World::new();
    sh(&world, &format!("{CLEAN} git config mailmap.file $HOME/pipe; mkfifo $HOME/pipe; echo b >a; git stash -q; cd ..; cp -a shop yard; git -C yard config --unset mailmap.file"));
    let pipe = world.home.join("pipe");
    (world, pipe)
}

/// Behind this the time of one repository runs.
const LIMIT: &str = "  END=$(($(date +%s) + T))\n";
const SLOW: (&str, &str) = ("log.mailmap false", "log.mailmap true");

/// `git stash list` starts `git log`, and that would open the names of people.
#[tokio::test]
async fn nobody_waits_for_a_pipe_that_the_settings_name() {
    let (world, _) = with_pipe();
    let looked = tokio::time::timeout(Duration::from_secs(60), world.folders());
    let shown = looked.await.unwrap().shown();
    assert!(repository(&shown, "shop").obstacles.is_empty());
}

/// Whatever git starts is ended with it: else it keeps the output, and all folders wait.
#[tokio::test]
async fn the_time_of_a_repository_ends_what_git_has_started_too() {
    its_time_ends(true, false).await;
}

#[tokio::test]
async fn the_time_ends_it_also_with_a_timeout_that_has_no_groups() {
    its_time_ends(false, false).await;
}

#[tokio::test]
async fn the_time_ends_it_also_if_git_does_not_hear_it() {
    its_time_ends(true, true).await;
}

async fn its_time_ends(has_groups: bool, is_deaf: bool) {
    let (world, pipe) = with_pipe();
    let mut script = ask::ASK.replace(SLOW.0, SLOW.1).replace(
        LIMIT,
        &format!("  case $1 in shop*) T=4 L=4 ;; esac\n{LIMIT}"),
    );
    if !has_groups {
        // As that of BusyBox is.
        script = script.replace("\nF=--foreground\n", "\nF=--no-such-word\n");
        assert!(script.contains("no-such-word"));
    }
    if is_deaf {
        let runs = "\n  \"$@\" 3<&-";
        assert_eq!(script.matches(runs).count(), 1);
        script = script.replace(runs, &runs.replacen("  ", "  trap \"\" TERM; ", 1));
    }
    world.instead("diff-tree", &script);
    let start = Instant::now();
    let looked = tokio::time::timeout(Duration::from_secs(90), world.folders());
    let shown = looked.await.unwrap().shown();
    // Its clock knows whole seconds only.
    assert!(start.elapsed().as_secs() >= 3, "nobody waited");
    assert_eq!(repository(&shown, "shop").obstacles, [Obstacle::Git].into());
    assert!(repository(&shown, "yard").obstacles.is_empty());
    until_left(&pipe).await;
}

#[tokio::test]
async fn all_repositories_have_one_time_together() {
    let (world, _) = with_pipe();
    let script = ask::ASK
        .replace(SLOW.0, SLOW.1)
        .replace("LAST=$(($(date +%s) + $6))", "LAST=$(($(date +%s) + 4))");
    assert_eq!(script.matches("+ 4))").count(), 1);
    world.instead("diff-tree", &script);
    let looked = tokio::time::timeout(Duration::from_secs(90), world.folders());
    let shown = looked.await.unwrap().shown();
    for place in ["shop", "yard"] {
        let one = repository(&shown, place);
        assert_eq!(one.obstacles, [Obstacle::Git].into(), "{place}");
    }
}

/// The app is closed while git is at work.
#[tokio::test]
async fn git_and_all_that_it_has_started_end_when_nobody_listens() {
    let (world, pipe) = with_pipe();
    world.instead("diff-tree", &ask::ASK.replace(SLOW.0, SLOW.1));
    {
        let looking = world.folders();
        tokio::pin!(looking);
        let start = Instant::now();
        while !has_reader(&pipe) {
            assert!(start.elapsed().as_secs() < 60, "git never came to it");
            let _ = tokio::time::timeout(Duration::from_millis(50), &mut looking).await;
        }
    }
    until_left(&pipe).await;
}

// ── room ─────────────────────────────────────────────────────────────────────

/// Each is less than what one look may hold, and all together are more.
#[tokio::test]
async fn what_is_held_of_all_repositories_is_counted_together() {
    const COUNT: usize = 12;
    for (part, front, back) in [
        ("before", "1\\t1.0\\t1:1\\trefs/heads/", ""),
        ("after", "1\\t1.0\\t1:1\\trefs/heads/", ""),
        ("config", "", ""),
        ("filtered", "", ""),
        ("tracked", "H 100644 0 0\\t", "/.env"),
        ("history", "", "/.env"),
        ("refs", "refs/other/", ""),
    ] {
        let world = World::new();
        for number in 0..COUNT {
            sh(&world, &format!("git init -q r{number}"));
        }
        // Half a megabyte for each repository. Longer than this, no branch comes.
        let (count, long) = match part {
            "before" | "after" => (2_000, 150),
            _ => (550, 900),
        };
        world.instead("diff-tree", &format!(
            "x=$(head -c {long} /dev/zero | tr '\\0' a); {{ for n in $(seq {COUNT}); do printf '=repository\\0=part {part}\\0'; seq 1 {count} | sed \"s|.*|{front}&$x{back}|\" | tr '\\n' '{}'; printf '\\0\\0=end 0\\0'; done; printf '=all\\0'; }} | gzip -1",
            if part == "refs" { "\\n" } else { "\\0" },
        ));
        let within = |bytes: usize| {
            let world = &world;
            async move {
                let budget = move || Budget::of(bytes, 1 << 30);
                look_within(&world.inside(), budget).await
            }
        };
        let few = within(5 << 19).await;
        if part == "filtered" {
            // That is only held as long as one repository is read.
            few.unwrap();
            let less = within(350 << 10).await;
            assert!(
                matches!(less, Err(MoveError::TooMuchOfGit { .. })),
                "{less:?}"
            );
            continue;
        }
        assert!(
            matches!(few, Err(MoveError::TooMuchOfGit { .. })),
            "{part}: {:?}",
            few.map(drop)
        );
        within(20 << 20)
            .await
            .unwrap_or_else(|error| panic!("{part}: {error:?}"));
    }
}

/// Of a line without end, only so much is held as a name may be long.
#[tokio::test]
async fn a_long_line_from_git_takes_no_memory_without_end() {
    let world = World::new();
    sh(&world, "git init -q shop");
    world.instead(
        "diff-tree",
        "{ printf '=repository\\0=part refs\\0refs/other/'; head -c 3000000 /dev/zero | tr '\\0' a; printf '\\n\\0\\0=end 0\\0=all\\0'; } | gzip -1",
    );
    let budget = || Budget::of(1 << 20, 1 << 30);
    look_within(&world.inside(), budget).await.unwrap();
}

#[test]
fn what_was_only_lent_goes_back() {
    let budget = Budget::of(1_000, 0);
    {
        let mut lent = budget.lend();
        lent.take(400).unwrap();
        lent.keep(100).unwrap();
        assert!(lent.take(400).is_err());
        lent.give_back(100);
        assert_eq!(budget.left(), 600);
        assert!(budget.take(601).is_err());
    }
    assert_eq!(budget.left(), 1_000);
    let mut lent = budget.lend();
    lent.take(400).unwrap();
    lent.stay();
    assert_eq!(budget.left(), 600);
}

/// It leads nowhere once the main branch there has another name, and hides nothing.
#[tokio::test]
async fn the_main_branch_of_a_remote_that_is_gone_is_no_reason_to_ask() {
    let world = World::new();
    sh(&world, &format!("{CLEAN} git remote add origin https://example.com/a.git; git update-ref refs/remotes/origin/main HEAD; git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/old"));
    let history = repository(&world.folders().await.shown(), "shop")
        .history
        .clone();
    assert!(history.open.is_empty(), "{:?}", history.open);
}

/// Beyond a thousand only their number is kept, so one more is one that nobody has seen.
#[test]
fn a_yes_covers_no_more_reasons_than_there_were() {
    let of = |more| Against {
        more,
        ..Against::default()
    };
    assert!(of(3).is_within(&of(3).shown()) && of(2).is_within(&of(3).shown()));
    assert!(!of(4).is_within(&of(3).shown()));
}
