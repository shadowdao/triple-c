//! What a large project costs. The numbers are printed (`--nocapture`), and only the
//! limits are tested: how long something takes is a matter of the computer.

use std::time::Instant;

use super::super::super::folders::sort::Why;
use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_thousand_files_that_can_be_made_again_are_one_line() {
    let world = World::new();
    world.repository("shop");
    let make =
        "mkdir -p node_modules && cd node_modules && for p in $(seq 1 1000); do mkdir -p p$p/lib; \
        (cd p$p/lib && seq -f '%g.js' 1 100 | xargs touch); done";
    let done = Command::new("sh")
        .args(["-c", make])
        .current_dir(world.workspace.join("shop"))
        .status();
    assert!(done.unwrap().success());
    let started = Instant::now();
    let mut folders = world.folders().await;
    println!("look: {:?}", started.elapsed());
    let shown = folders.shown();
    let mut lines = folder(&shown, "shop").lines.iter();
    let line = lines.find(|one| one.why == Why::Remade).unwrap();
    assert_eq!(
        (line.thing.path.as_str(), line.amount.files),
        ("shop/node_modules", 100_000)
    );
    assert!(json!(shown).to_string().len() < 5_000);
    let started = Instant::now();
    let choice = Choice {
        more: strings(&["shop/node_modules"]),
        ..only(&["shop"])
    };
    let chosen = ready(folders.choose(&world.inside(), &choice).await);
    println!("choose all: {:?}", started.elapsed());
    assert!(chosen.files.len() > 100_000);
    let started = Instant::now();
    let chosen = ready(folders.choose(&world.inside(), &only(&["shop"])).await);
    println!("choose: {:?}", started.elapsed());
    assert!(chosen.files.len() < 100);
}
