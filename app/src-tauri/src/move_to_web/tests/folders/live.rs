//! The same in real containers of the workspace image, over Docker and over the agent.
//!
//! ```sh
//! cargo test move_to_web::tests::folders::live -- --ignored --nocapture --test-threads=1
//! ```

use std::time::Instant;

use super::super::super::folders::repositories::Obstacle;
use super::super::live::{image, Machine};
use super::*;

/// What is asked there, by whoever works there.
fn there(machine: &Machine, script: &str) {
    machine.exec("claude", &["bash", "-ec", script], b"");
}

const MAKE: &str = r#"
export GIT_CONFIG_GLOBAL=/dev/null GIT_AUTHOR_NAME=G GIT_AUTHOR_EMAIL=g@example.invalid
export GIT_COMMITTER_NAME=G GIT_COMMITTER_EMAIL=g@example.invalid
cd /workspace/shop
git worktree add -q ../fix -b fix
echo more > ../fix/more
ln -s /workspace/shop/dir turned
mkdir -p node_modules && cd node_modules
for p in $(seq 1 1000); do mkdir -p p$p/lib; (cd p$p/lib && seq -f '%g.js' 1 100 | xargs touch); done
cd ..
touch ~/ran-control
printf '#!/bin/sh\ntouch ~/ran\ncat\n' > ~/trap.sh
chmod +x ~/trap.sh
git config core.fsmonitor ~/trap.sh
git config filter.odd.clean ~/trap.sh
echo '*.odd filter=odd' > .git/info/attributes
echo odd > x.odd
"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the image"]
async fn docker_and_the_agent_say_the_same_of_a_large_project() {
    let world = World::new();
    world.repository("shop");
    world.work("docs/über uns.md", "x");
    let machine = Machine::start(&image(), &world);
    there(&machine, MAKE);
    let choice = Choice {
        more: strings(&["shop/node_modules"]),
        ..only(&["shop", "fix", "docs"])
    };
    let mut all = Vec::new();
    for (name, inside) in [
        ("docker", machine.inside()),
        ("agent", machine.agent().await),
    ] {
        let started = Instant::now();
        let mut folders = look(&inside).await.unwrap();
        println!("{name}: look {:?}", started.elapsed());
        let shown = folders.shown();
        for place in ["shop", "fix"] {
            let one = repository(&shown, place);
            assert!(
                one.obstacles.is_empty() && !one.history.needs_yes,
                "{one:?}"
            );
        }
        let lines = &folder(&shown, "shop").lines;
        assert!(lines.iter().any(|one| one.amount.files == 100_000));
        let started = Instant::now();
        let chosen = ready(folders.choose(&inside, &choice).await);
        println!("{name}: choose all {:?}", started.elapsed());
        assert_eq!(chosen.links["shop/turned"], "dir");
        assert!(chosen.files.len() > 100_000);
        all.push((json!(shown), chosen.lines(), chosen.files));
    }
    assert!(all[0] == all[1]);
    // Nothing of the repository ran, and with git alone it does.
    there(&machine, "test -e ~/ran-control && test ! -e ~/ran");
    there(
        &machine,
        "cd /workspace/shop && git status >/dev/null && test -e ~/ran",
    );
}

/// Own images may have no git. Then the files come, and the history says why not.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the images"]
async fn without_git_the_files_come_and_without_gnu_nothing_does() {
    let world = World::new();
    world.repository("shop");
    world.work("shop/.env", "A=b");
    for image in ["ubuntu:24.04", "ubuntu:22.04", "debian:12-slim"] {
        let machine = Machine::start(image, &world);
        let mut folders = look(&machine.inside()).await.unwrap();
        let shown = folders.shown();
        let one = repository(&shown, "shop");
        assert_eq!(one.obstacles, BTreeSet::from([Obstacle::Git]), "{image}");
        assert_eq!(folder(&shown, "shop").keys.len(), 1, "{image}");
        let choice = only(&["shop"]);
        let chosen = ready(folders.choose(&machine.inside(), &choice).await);
        assert!(files_of(&chosen).contains(&"shop/a.txt"), "{image}");
        assert!(chosen.repositories.is_empty(), "{image}");
    }
    let machine = Machine::start("alpine:3.20", &world);
    let found = look(&machine.inside()).await.unwrap_err();
    assert_eq!(found, MoveError::Tools);
}
