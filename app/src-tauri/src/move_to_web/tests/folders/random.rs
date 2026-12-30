//! Repositories in which thirty things happened, as the dice fell: git has to say the same of
//! them on both sides. The dice always fall the same.

use super::*;

/// Runs this in `/workspace`, with what git needs.
pub fn sh(world: &World, script: &str) {
    let done = Command::new("bash")
        .args(["-ec", script])
        .current_dir(&world.workspace)
        .envs(WHO.iter().copied())
        .env("HOME", &world.home)
        .env("GIT_ALLOW_PROTOCOL", "file")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{script}: {said}");
}

fn says(place: &Path, arguments: &[&str]) -> String {
    let done = Command::new("git")
        .args(arguments)
        .current_dir(place)
        .envs(WHO.iter().copied())
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    let said = [done.stdout, done.stderr].concat();
    format!("{}{}", String::from_utf8_lossy(&said), done.status)
}

/// Git says the same here and there.
pub fn compare(world: &World, root: &tempfile::TempDir, place: &str, asked: &[&[&str]]) {
    let there = root.path().join("there/workspace").join(place);
    for arguments in asked {
        let here = says(&world.workspace.join(place), arguments);
        assert_eq!(here, says(&there, arguments), "{place}: git {arguments:?}");
    }
}

const STEPS: &str = r#"
git init -q -b main shop; cd shop
# `RANDOM` begins anew by chance in each subshell. All of them read on in the same pipe.
exec 9< <(awk -v x="$SEED" 'BEGIN { for (;;) { x = (x * 16807) % 2147483647; print x } }' 2>/dev/null)
r() { local n; read -r n <&9; echo $((n / 1000 % $1)); }
f() { local d=(. d d/e 'ü x' t.d); echo "${d[$(r 5)]}/f$(r 12)$( [ $(r 3) = 0 ] && echo .log)"; }
new() { p=$(f); mkdir -p "$(dirname "$p")"; [ -d "$p" ] || { [ -L "$p" ] && mv "$p" "$HOME/old$RANDOM$RANDOM"; echo "$RANDOM" >"$p"; }; }
one() { git ls-files | sort -R --random-source=<(yes "$SEED$step") | head -1; }
for i in 1 2 3 4 5; do new; done; git add -A; git commit -qm start
for step in $(seq 30); do
  case $(r 24) in
    0|1|2|3) new ;;
    4) git add -A || true ;;
    5|6) git add -A; git commit -qm "c$step" --allow-empty || true ;;
    7) git stash -q || true ;;
    8) git stash -q -u || true ;;
    9) git stash pop -q || true ;;
    10) git branch "b$RANDOM" || true ;;
    11) git checkout -q "$(git for-each-ref --format='%(refname:short)' refs/heads | sort -R --random-source=<(yes "$SEED$step") | head -1)" || true ;;
    12) p=$(one); [ -n "$p" ] && [ -f "$p" ] && mv "$p" "$HOME/gone$RANDOM$RANDOM" || true ;;
    13) p=$(one); [ -f "$p" ] && chmod +x "$p" || true ;;
    14) git rm -q --cached "$(one)" || true ;;
    15) echo '*.log' >.gitignore ;;
    16) git tag "t$RANDOM" || true ;;
    17) git checkout -q --detach || true ;;
    18) p=$(f); mkdir -p "$(dirname "$p")"; [ -e "$p" ] || ln -s "$( [ $(r 2) = 0 ] && echo $PWD/d/f1 || echo f$(r 9))" "$p" || true ;;
    19) new; git add -N "$p" || true ;;
    20) git gc -q || true ;;
    21) p=$(one); git update-index --assume-unchanged "$p" || true; [ -f "$p" ] && echo hidden >"$p" || true ;;
    22) git config core.filemode $( [ $(r 2) = 0 ] && echo false || echo true) ;;
    23) mkdir -p d; printf 'a\r\n' >d/crlf; git config core.autocrlf $( [ $(r 2) = 0 ] && echo true || echo input) ;;
  esac
done
"#;

#[tokio::test]
async fn git_says_the_same_of_whatever_happened() {
    let (mut stashes, mut changed) = (0, 0);
    for seed in 1..=16 {
        let world = World::new();
        sh(&world, &format!("SEED={seed}; RANDOM={seed}\n{STEPS}"));
        let mut folders = world.folders().await;
        let shown = folders.shown();
        let one = repository(&shown, "shop");
        assert!(one.obstacles.is_empty(), "{seed} {:?}", one.obstacles);
        let chosen = ready(
            folders
                .choose(&world.inside(), &agreed(&["shop"], &["shop"]))
                .await,
        );
        let Some((root, items)) = world.place(&chosen) else {
            return;
        };
        let item = &items[0];
        let is_good = item["status"] == "placed"
            && ["differs", "history"]
                .iter()
                .all(|key| item.get(key).is_none());
        assert!(is_good, "{seed} {item}");
        compare(
            &world,
            &root,
            "shop",
            &[
                &["for-each-ref"],
                &["stash", "list"],
                &["reflog", "--all"],
                &["symbolic-ref", "HEAD"],
                &["ls-files", "--stage", "-v"],
            ],
        );
        // A link that was turned is another one there, and that was said.
        let turned = |line: &&str| {
            !chosen
                .turned_links
                .iter()
                .any(|link| line.trim_matches('"').ends_with(&link["shop/".len()..]))
        };
        let status = |place: &Path| {
            let said = says(
                place,
                &[
                    "-c",
                    "core.quotePath=false",
                    "status",
                    "--porcelain",
                    "-uall",
                ],
            );
            said.lines()
                .filter(turned)
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let here = world.workspace.join("shop");
        assert_eq!(
            status(&here),
            status(&root.path().join("there/workspace/shop")),
            "{seed}"
        );
        // One that was removed from the index and is still there has two lines.
        let lines = git(&here, &["status", "--porcelain", "-uall", "--no-renames"]);
        let lines: BTreeSet<&str> = lines.lines().map(|line| &line[3..]).collect();
        let lines = lines.len() as u64;
        assert_eq!(one.changed, Some(lines), "{seed}");
        stashes += chosen.repositories[0].stashes;
        changed += lines;
    }
    println!("dice {stashes} {changed}");
    // Else nothing was tried.
    assert!(stashes > 2 && changed > 30, "{stashes} {changed}");
}
