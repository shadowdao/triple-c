//! What is shown, chosen and packed.

use std::time::{Duration, SystemTime};

use super::*;
use crate::move_to_web::plan::{divided, Planned, BUNDLE_BYTES, GROWTH};
use crate::move_to_web::rules::Kind;
use crate::move_to_web::store;

#[tokio::test]
async fn what_is_there_is_shown() {
    let world = World::filled();
    let there = world.look().await;
    let first = there
        .conversations
        .iter()
        .find(|one| one.name == unit(FIRST))
        .unwrap();
    assert_eq!(first.title.as_deref(), Some("How do beans grow?"));
    assert_eq!(first.last.as_deref(), Some("2026-12-01T10:00:05.000Z"));
    assert_eq!(first.cwd.as_deref(), Some("/workspace"));
    assert_eq!(
        (first.work.files, first.plans.as_slice()),
        (3, &["plans/green-beans.md".to_string()][..])
    );
    assert!(!first.scripted);
    assert_eq!(there.conversations.len(), 2);
    assert_eq!(
        (
            there.memory[0].folder.as_str(),
            there.memory[0].amount.files
        ),
        ("-workspace", 2)
    );
    let names = |own: &[inventory::Own]| own.iter().map(|one| one.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&there.skills), ["skills/peel"]);
    assert_eq!(names(&there.agents), ["agents/gardener.md"]);
    assert_eq!(names(&there.commands), ["commands/garden/water.md"]);
    assert_eq!(there.instructions, Some(28));
    assert_eq!(there.not_copied.other_plans, ["plans/forgotten.md"]);
    assert_eq!(there.not_copied.environment, ["GARDEN_KEY"]);
    assert_eq!(there.not_copied.repositories, Some(vec![]));
    assert!(
        there.not_copied.left.is_empty(),
        "{:?}",
        there.not_copied.left
    );
    assert!(!there.not_copied.is_incomplete);
}

/// Such a conversation is there, and only too much for the page.
#[tokio::test]
async fn the_plans_of_a_conversation_that_is_not_listed_belong_to_one() {
    let world = World::new();
    let slug = |n: usize| format!("{n:03}-{}", "x".repeat(190));
    let mut slugs = String::new();
    for n in 0..100 {
        world.write(&format!("plans/{}.md", slug(n)), "A plan.");
        slugs += &format!("{{\"slug\":\"{}\"}}\n", slug(n));
    }
    for n in 0..600 {
        let id = format!("{n:08}-1111-4111-8111-111111111111");
        world.write(
            &format!("{FOLDER}/{id}.jsonl"),
            conversation("Peas?", None) + &slugs,
        );
    }
    world.write("plans/peas.md", "A plan.");
    world.write("plans/peas-agent-a1.md", "A plan.");
    world.write("plans/forgotten.md", "A plan.");
    let oldest = world.write(
        &format!("{FOLDER}/{FIRST}.jsonl"),
        conversation("Peas?", Some("peas")),
    );
    std::fs::File::options()
        .write(true)
        .open(oldest)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(9000))
        .unwrap();
    let there = world.look().await;
    assert!(there.unlisted.conversations > 0);
    assert!(!there
        .conversations
        .iter()
        .any(|one| one.name.contains(FIRST)));
    assert_eq!(there.not_copied.other_plans, ["plans/forgotten.md"]);
}

#[tokio::test]
async fn the_page_gets_no_more_than_it_can_show_and_hears_of_the_rest() {
    let world = World::new();
    let long = "x".repeat(150);
    for n in 0..10_020 {
        let id = format!("{n:08}-1111-4111-8111-111111111111");
        let path = world.write(&format!("{FOLDER}/{id}.jsonl"), conversation("Peas?", None));
        if n < 20 {
            let old = SystemTime::now() - Duration::from_secs(9000);
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
    for n in 0..1_030 {
        world.write(&format!("agents/{n:04}.md"), "An agent.");
        world.write(&format!("commands/{n:04}.md"), "A command.");
        world.write(&format!("skills/small-{n:04}/SKILL.md"), "A skill.");
        world.write(&format!("odd-{n:04}"), "Of no known kind.");
        world.write(&format!("plans/{n:04}.md"), "A plan.");
        world.write(&format!("projects/-{n:04}/memory/one.md"), "A note.");
    }
    // Together more names than a page should have.
    for skill in 0..20 {
        world.write(&format!("skills/{skill:02}/SKILL.md"), "A skill.");
        for n in 0..900 {
            world.write(&format!("skills/{skill:02}/{long}{n:04}.md"), "");
        }
    }
    let there = world.look().await;
    assert_eq!(there.conversations.len(), 10_000);
    assert_eq!(there.unlisted.conversations, 20);
    assert_eq!(there.without_titles, 7_000);
    // The oldest are left out.
    assert!(there
        .conversations
        .iter()
        .all(|one| !one.name.contains("/0000000") && !one.name.contains("/0000001")));
    assert_eq!((there.agents.len(), there.unlisted.agents), (1_000, 30));
    assert_eq!(there.memory.len(), 500);
    assert_eq!(there.unlisted.memory.files, 530);
    assert_eq!(
        (
            there.not_copied.other_plans.len(),
            there.unlisted.other_plans
        ),
        (500, 530)
    );
    assert_eq!((there.commands.len(), there.unlisted.commands), (1_000, 30));
    assert_eq!((there.skills.len(), there.unlisted.skills), (1_000, 50));
    let odd = &there.not_copied.left[&Why::Unknown];
    assert_eq!((odd.names.len(), odd.unnamed), (500, 530));
    assert!(there.skills[..20].iter().all(|one| one.amount.files == 901));
    assert!(there.skills[19].files.is_empty());
    let size = serde_json::to_string(&there).unwrap().len();
    assert!(size < 8 << 20, "{size}");
}

#[test]
fn a_list_ends_at_a_number_or_at_a_size() {
    let cut = |most| {
        let mut list = vec!["12345678"; 10];
        let others = inventory::cut(&mut list, most);
        (list.len(), others.len())
    };
    // Eleven bytes each, with quotes and comma.
    assert_eq!(cut((4, 1000)), (4, 6));
    assert_eq!(cut((100, 43)), (3, 7));
    assert_eq!(cut((100, 1000)), (10, 0));
}

#[tokio::test]
async fn a_home_without_claude_code_has_nothing() {
    let mut world = World::new();
    world.home = world.home.join("nobody");
    let there = world.look().await;
    assert!(
        there.conversations.is_empty()
            && there.memory.is_empty()
            && there.not_copied.left.is_empty()
    );
    let nothing = Choice {
        knows: true,
        ..Choice::default()
    };
    assert_eq!(world.choose(&nothing).await, Err(MoveError::NothingChosen));
}

#[tokio::test]
async fn on_aws_the_folder_of_claude_code_is_a_link() {
    let world = World::filled();
    let real = world.home.join("elsewhere");
    std::fs::rename(&world.claude, &real).unwrap();
    std::os::unix::fs::symlink(&real, &world.claude).unwrap();
    let mut copying = world.begin().await;
    assert_eq!(paths(&world.all(&mut copying).await).len(), 14);
}

#[tokio::test]
async fn all_that_was_chosen_is_packed_and_nothing_else() {
    let world = World::filled();
    let script = world.claude.join("skills/peel/scripts/peel.sh");
    set_mode(&script, 0o755);
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .append(true)
        .open(&script)
        .unwrap()
        .set_modified(time)
        .unwrap();

    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    let first = unit(FIRST);
    let mut expected = vec![
        "CLAUDE.md".to_string(),
        "agents/gardener.md".to_string(),
        "commands/garden/water.md".to_string(),
        "plans/green-beans.md".to_string(),
        format!("{first}.jsonl"),
        format!("{first}/custom-title.json"),
        format!("{first}/subagents/agent-a1.jsonl"),
        format!("{first}/subagents/agent-a1.meta.json"),
        format!("{first}/tool-results/toolu_01.txt"),
        format!("{}.jsonl", unit(SECOND)),
        format!("{FOLDER}/memory/MEMORY.md"),
        format!("{FOLDER}/memory/beans.md"),
        "skills/peel/SKILL.md".to_string(),
        "skills/peel/scripts/peel.sh".to_string(),
    ];
    expected.sort();
    // The instructions of the app make 14.
    assert_eq!(paths(&all), expected);
    assert_eq!(content(&all, "CLAUDE.md"), b"Always water in the morning.");
    for path in expected.iter().filter(|path| *path != "CLAUDE.md") {
        assert_eq!(
            content(&all, path),
            std::fs::read(world.claude.join(path)).unwrap(),
            "{path}"
        );
    }
    let files: Vec<&Packed> = all.iter().flat_map(|(_, files)| files).collect();
    let runs: Vec<&&Packed> = files.iter().filter(|file| file.run).collect();
    assert_eq!(
        (runs.len(), runs[0].path.as_str(), runs[0].time),
        (1, "skills/peel/scripts/peel.sh", 1_700_000_000)
    );
    assert!(copying.stayed().next().is_none());
    assert_eq!(copying.bundles(), Some(1));
    let bytes: u64 = all.iter().map(|(bundle, _)| bundle.bytes).sum();
    assert!(copying.plan().files == 14 && copying.plan().bytes >= bytes);
}

#[tokio::test]
async fn only_what_is_ticked_goes() {
    let world = World::filled();
    let there = world.look().await;
    let one = Choice {
        conversations: vec![unit(FIRST)],
        knows: true,
        ..Choice::default()
    };
    let packed = |choice: Choice| {
        let world = &world;
        async move {
            let plan = world.choose(&choice).await.unwrap();
            plan.batches
                .into_iter()
                .flatten()
                .map(|file| file.path)
                .collect::<Vec<_>>()
        }
    };
    let (main, title) = (
        format!("{}.jsonl", unit(FIRST)),
        format!("{}/custom-title.json", unit(FIRST)),
    );
    assert_eq!(packed(one.clone()).await, [main.clone(), title.clone()]);
    // Plans of the other conversation, and of none, do not come along.
    let second = Choice {
        conversations: vec![unit(SECOND)],
        plans: true,
        knows: true,
        ..Choice::default()
    };
    assert_eq!(packed(second).await, [format!("{}.jsonl", unit(SECOND))]);
    assert_eq!(
        packed(Choice {
            plans: true,
            ..one.clone()
        })
        .await,
        ["plans/green-beans.md".to_string(), main, title]
    );
    assert_eq!(
        packed(Choice {
            work: true,
            ..one.clone()
        })
        .await
        .len(),
        5
    );
    let yes = everything(&there)
        .own
        .into_iter()
        .filter(|yes| yes.name.starts_with("agents/"))
        .collect();
    assert_eq!(
        packed(Choice {
            own: yes,
            ..Choice::default()
        })
        .await,
        ["agents/gardener.md"]
    );

    assert_eq!(
        world
            .choose(&Choice {
                knows: false,
                ..one.clone()
            })
            .await,
        Err(MoveError::NotAgreed)
    );
    assert_eq!(
        world
            .choose(&Choice {
                memory: true,
                ..Choice::default()
            })
            .await,
        Err(MoveError::NotAgreed)
    );
    for name in [
        "projects/-workspace/33333333-3333-4333-8333-333333333333",
        ".credentials.json",
        "../x",
        "plans/forgotten.md",
    ] {
        let wrong = Choice {
            conversations: vec![name.to_string()],
            knows: true,
            ..Choice::default()
        };
        assert!(
            matches!(world.choose(&wrong).await, Err(MoveError::Changed { .. })),
            "{name}"
        );
        let own = vec![Yes {
            name: name.to_string(),
            brings: Words::new(),
        }];
        let wrong = Choice {
            own,
            ..Choice::default()
        };
        assert!(
            matches!(world.choose(&wrong).await, Err(MoveError::Changed { .. })),
            "{name}"
        );
    }
}

#[tokio::test]
async fn what_somebody_did_not_see_is_not_agreed_to() {
    let world = World::filled();
    let there = world.look().await;
    assert_eq!(there.skills[0].brings, words(&[]));
    world.write(
        "skills/peel/SKILL.md",
        "---\nname: peel\nhooks: {}\n---\nNow !`id`\n",
    );
    set_mode(&world.claude.join("skills/peel/scripts/peel.sh"), 0o755);
    let refused = world.choose(&everything(&there)).await;
    assert_eq!(
        refused,
        Err(MoveError::Changed {
            name: "skills/peel".to_string()
        })
    );

    let there = world.look().await;
    assert_eq!(
        there.skills[0].brings,
        words(&[Word::Hooks, Word::Commands, Word::Programs])
    );
    let mut copying = world.begin().await;
    // And once more, after the yes, by the bytes that would go.
    world.write(
        "skills/peel/SKILL.md",
        "---\nname: peel\nmcpServers: {}\n---\n",
    );
    world.write(
        "agents/gardener.md",
        "---\nname: gardener\npermissionMode: bypassPermissions\n---\n",
    );
    let all = world.all(&mut copying).await;
    assert!(!paths(&all)
        .iter()
        .any(|path| path.starts_with("skills/") || path.starts_with("agents/")));
    assert_eq!(
        stayed(&copying),
        [
            ("agents/gardener.md".to_string(), StayedWhy::Changed),
            ("skills/peel/SKILL.md".to_string(), StayedWhy::Changed),
            (
                "skills/peel/scripts/peel.sh".to_string(),
                StayedWhy::Changed
            ),
        ]
    );
}

#[tokio::test]
async fn a_skill_without_its_main_file_stays_as_a_whole() {
    let world = World::filled();
    let mut copying = world.begin().await;
    std::fs::rename(
        world.claude.join("skills/peel/SKILL.md"),
        world.home.join("gone"),
    )
    .unwrap();
    let all = world.all(&mut copying).await;
    assert!(!paths(&all).iter().any(|path| path.starts_with("skills/")));
}

#[tokio::test]
async fn a_conversation_goes_up_to_its_last_whole_line_and_no_further_than_announced() {
    let world = World::filled();
    let path = world.claude.join(format!("{}.jsonl", unit(FIRST)));
    let before = std::fs::read(&path).unwrap();
    append(&path, b"{\"half\":");
    let work = world
        .claude
        .join(format!("{}/subagents/agent-a1.jsonl", unit(FIRST)));
    std::fs::write(&work, "{\"no line\"").unwrap();
    let mut copying = world.begin().await;
    append(&path, b"1}\n{\"later\":1}\n");
    let all = world.all(&mut copying).await;
    assert_eq!(content(&all, &format!("{}.jsonl", unit(FIRST))), before);
    assert_eq!(
        stayed(&copying),
        [(
            format!("{}/subagents/agent-a1.jsonl", unit(FIRST)),
            StayedWhy::Empty
        )]
    );
}

#[tokio::test]
async fn while_somebody_writes_all_the_time_only_whole_lines_come() {
    let world = World::filled();
    let path = world.claude.join(format!("{}.jsonl", unit(FIRST)));
    let line = format!("{{\"text\":\"{}\"}}\n", "bean ".repeat(5_000));
    append(&path, line.repeat(200).as_bytes());
    let is_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = std::thread::spawn({
        let (path, line, is_done) = (path.clone(), line.clone(), is_done.clone());
        move || {
            // Bounded, whatever becomes of the test.
            for _ in 0..4_000 {
                if is_done.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let (one, other) = line.split_at(line.len() / 2);
                append(&path, one.as_bytes());
                append(&path, other.as_bytes());
            }
        }
    });
    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    is_done.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
    let found = content(&all, &format!("{}.jsonl", unit(FIRST)));
    assert!(found.ends_with(b"\"}\n") && std::fs::read(&path).unwrap().starts_with(found));
    assert!(found.len() > line.len() * 200);
}

#[tokio::test]
async fn what_changes_or_vanishes_meanwhile_does_no_harm() {
    let world = World::filled();
    world.write(&format!("{FOLDER}/memory/peas.md"), "Short.\n");
    world.write(
        &format!("{FOLDER}/memory/roots.md"),
        "A long note about roots.\n",
    );
    let mut copying = world.begin().await;
    std::fs::rename(
        world.claude.join(format!("{}.jsonl", unit(SECOND))),
        world.home.join("gone"),
    )
    .unwrap();
    world.write(
        &format!("{FOLDER}/memory/beans.md"),
        "They climb, and they need a pole.\n",
    );
    world.write(
        &format!("{FOLDER}/memory/peas.md"),
        vec![b'x'; GROWTH as usize + 100],
    );
    world.write(&format!("{FOLDER}/memory/roots.md"), "Shorter.\n");
    let all = world.all(&mut copying).await;
    assert_eq!(
        content(&all, &format!("{FOLDER}/memory/beans.md")),
        b"They climb, and they need a pole.\n"
    );
    assert_eq!(
        content(&all, &format!("{FOLDER}/memory/roots.md")),
        b"Shorter.\n"
    );
    let mut stayed = stayed(&copying);
    stayed.sort_by(|one, other| one.0.cmp(&other.0));
    assert_eq!(
        stayed,
        [
            (format!("{}.jsonl", unit(SECOND)), StayedWhy::Gone),
            (format!("{FOLDER}/memory/peas.md"), StayedWhy::Grown)
        ]
    );
    let bytes: u64 = all.iter().map(|(bundle, _)| bundle.bytes).sum();
    assert!(bytes <= copying.plan().bytes);
}

#[tokio::test]
async fn nothing_goes_of_a_conversation_whose_main_file_is_gone() {
    let world = World::filled();
    let mut copying = world.begin().await;
    let main = world.claude.join(format!("{}.jsonl", unit(FIRST)));
    std::fs::rename(main, world.home.join("gone")).unwrap();
    let there = world.look().await;
    assert_eq!(left(&there, Why::NoConversation).len(), 4);
    let all = world.all(&mut copying).await;
    assert!(!paths(&all).iter().any(|path| path.contains(FIRST)));
}

#[tokio::test]
async fn a_note_that_is_written_anew_meanwhile_is_not_filled_up_with_zeros() {
    let world = World::filled();
    let note = world.write(&format!("{FOLDER}/memory/large.md"), vec![b'x'; 8 << 20]);
    let mut copying = world.begin().await;
    let is_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = std::thread::spawn({
        let is_done = is_done.clone();
        move || {
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while !is_done.load(std::sync::atomic::Ordering::Relaxed)
                && std::time::Instant::now() < end
            {
                std::fs::write(&note, vec![b'x'; 8 << 20]).unwrap();
                std::thread::sleep(Duration::from_millis(3));
                std::fs::write(&note, "x").unwrap();
            }
        }
    });
    for _ in 0..12 {
        // It may give up, and be asked again.
        match copying.bundle(&world.inside(), 1).await {
            Ok(Some(bundle)) => {
                let files = unpacked(&whole(&copying, &bundle).await, 1);
                assert!(files.iter().all(|file| !file.data.contains(&0)));
                put(&world.store, &format!("{PROJECT}/bundle-1.tar.gz"), "lost");
            }
            other => assert_eq!(other, Err(MoveError::Unexpected)),
        }
    }
    is_done.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
}

/// The plan as if a bundle had room for one file only.
fn one_by_one(mut plan: Plan) -> Plan {
    plan.batches = plan
        .batches
        .into_iter()
        .flatten()
        .map(|file| vec![file])
        .collect();
    plan
}

#[tokio::test]
async fn after_a_restart_it_goes_on_with_the_same_division() {
    let world = World::filled();
    let choice = Choice {
        own: Vec::new(),
        ..everything(&world.look().await)
    };
    let plan = one_by_one(world.choose(&choice).await.unwrap());
    let parts = plan.batches.len() as u32;
    let mut copying = Copying::begin(&world.store, PROJECT, MOVE, plan.clone()).unwrap();
    let first = copying.bundle(&world.inside(), 1).await.unwrap().unwrap();
    assert_eq!(
        copying.bundle(&world.inside(), 3).await,
        Err(MoveError::WrongBundle)
    );
    assert_eq!(
        copying.bundle(&world.inside(), 0).await,
        Err(MoveError::WrongBundle)
    );
    let data = whole(&copying, &first).await;
    drop(copying);

    // The same bundle, from the disk, although the container has changed.
    let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
    assert_eq!((copying.move_id(), copying.plan()), (MOVE, &plan));
    world.write(&format!("{FOLDER}/memory/new.md"), "Later.\n");
    assert_eq!(
        copying.bundle(&world.inside(), 1).await.unwrap(),
        Some(first.clone())
    );
    // If it was lost or damaged it is made again, and is the same if the files are.
    for damage in [&b""[..], b"not a bundle"] {
        put(&world.store, &format!("{PROJECT}/bundle-1.tar.gz"), damage);
        let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
        assert_eq!(
            copying.bundle(&world.inside(), 1).await.unwrap(),
            Some(first.clone())
        );
        assert_eq!(whole(&copying, &first).await, data);
    }

    copying.has_arrived(1).unwrap();
    copying.has_arrived(1).unwrap();
    // One of which nothing is left takes no number.
    let gone = plan.batches[1][0].path.clone();
    std::fs::rename(world.claude.join(&gone), world.home.join("gone")).unwrap();
    let mut seen: Vec<String> = unpacked(&data, 1)
        .into_iter()
        .map(|file| file.path)
        .collect();
    for number in 2.. {
        // Each time after a restart.
        let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
        let Some(bundle) = copying.bundle(&world.inside(), number).await.unwrap() else {
            assert_eq!(copying.bundles(), Some(number - 1));
            break;
        };
        seen.extend(
            unpacked(&whole(&copying, &bundle).await, number)
                .into_iter()
                .map(|file| file.path),
        );
        assert_eq!(
            copying.bundle(&world.inside(), number - 1).await,
            Err(MoveError::WrongBundle)
        );
        copying.has_arrived(number).unwrap();
    }
    let mut expected: Vec<String> = plan
        .batches
        .iter()
        .flatten()
        .map(|file| file.path.clone())
        .collect();
    expected.retain(|path| *path != gone);
    expected.push("CLAUDE.md".to_string());
    expected.sort();
    seen.sort();
    assert_eq!(seen, expected);
    let mut copying = Copying::open(&world.store, PROJECT).unwrap().unwrap();
    assert_eq!(copying.bundles(), Some(parts - 1));
    assert_eq!(copying.bundle(&world.inside(), parts).await.unwrap(), None);
    assert_eq!(stayed(&copying), [(gone, StayedWhy::Gone)]);
    copying.end().unwrap();
    assert!(Copying::open(&world.store, PROJECT).unwrap().is_none());
}

#[tokio::test]
async fn one_that_was_interrupted_is_made_again() {
    let world = World::filled();
    let mut copying = world.begin().await;
    let inside = world.inside();
    for wait in [0, 5, 20, 60] {
        let making = copying.bundle(&inside, 1);
        let _ = tokio::time::timeout(Duration::from_millis(wait), making).await;
    }
    assert_eq!(world.all(&mut copying).await.len(), 1);
}

#[tokio::test]
async fn another_copy_has_to_be_ended_first() {
    let world = World::filled();
    let copying = world.begin().await;
    let other = MOVE.replace('1', "2");
    let plan = copying.plan().clone();
    assert!(matches!(
        Copying::begin(&world.store, PROJECT, &other, plan.clone()),
        Err(MoveError::Busy { .. })
    ));
    assert_eq!(
        Copying::begin(&world.store, PROJECT, MOVE, plan.clone())
            .unwrap()
            .created(),
        copying.created()
    );
    copying.end().unwrap();
    assert!(Copying::begin(&world.store, PROJECT, &other, plan.clone()).is_ok());
    let elsewhere = PROJECT.replace('a', "b");
    for wrong in ["../x", "", &MOVE.replace('1', "A")] {
        assert!(Copying::begin(&world.store, &elsewhere, wrong, plan.clone()).is_err());
    }
    for id in ["", "..", "a/b", "a\\b", "C:"] {
        assert!(
            Copying::begin(&world.store, id, MOVE, plan.clone()).is_err(),
            "{id}"
        );
    }
}

#[tokio::test]
async fn a_copy_whose_notes_are_damaged_is_none() {
    let world = World::filled();
    let mut copying = world.begin().await;
    world.all(&mut copying).await;
    // Without it, a file could come in two bundles.
    put(&world.store, &format!("{PROJECT}/made.json"), "{");
    assert!(Copying::open(&world.store, PROJECT).unwrap().is_none());
}

#[tokio::test]
async fn only_the_user_can_read_what_lies_on_the_computer() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::filled();
    let mut copying = world.begin().await;
    world.all(&mut copying).await;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let folder = world.store.join(PROJECT);
    assert_eq!((mode(&world.store), mode(&folder)), (0o700, 0o700));
    let mut names = Vec::new();
    for file in std::fs::read_dir(&folder).unwrap() {
        let path = file.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{path:?}");
        names.push(path.file_name().unwrap().to_str().unwrap().to_string());
    }
    names.sort();
    // No raw file is left.
    assert_eq!(names, ["bundle-1.tar.gz", "made.json", "plan.json"]);
}

#[test]
fn what_nobody_comes_back_for_goes() {
    let root = tempfile::tempdir().unwrap();
    let day = Duration::from_secs(24 * 3600);
    put(root.path(), "a/plan.json", "{}");
    put(root.path(), "a/half.part", "x");
    put(root.path(), "loose", "x");
    let there = |name: &str| root.path().join(name).exists();
    let now = SystemTime::now();
    assert_eq!(store::sweep(root.path(), now), 0);
    assert_eq!(store::sweep(root.path(), now + 2 * day), 1);
    assert!(there("a/plan.json") && !there("a/half.part"));
    assert_eq!(store::sweep(root.path(), now + 9 * day), 1);
    assert!(!there("a") && there("loose"));
    assert_eq!(store::sweep(&root.path().join("nowhere"), now), 0);
}

fn planned(path: &str, kind: Kind, unit: &str, size: u64) -> Planned {
    Planned {
        path: path.to_string(),
        kind,
        unit: unit.to_string(),
        size,
    }
}

#[test]
fn a_bundle_is_never_larger_than_it_may_be() {
    let half = BUNDLE_BYTES / 2 + 1;
    let files = vec![
        planned(
            "projects/a/1.jsonl",
            Kind::Conversation,
            "projects/a/1",
            half,
        ),
        planned(
            "projects/a/2.jsonl",
            Kind::Conversation,
            "projects/a/2",
            3 * BUNDLE_BYTES,
        ),
        planned("projects/a/3.jsonl", Kind::Conversation, "projects/a/3", 1),
        planned("skills/x/SKILL.md", Kind::Skill, "skills/x", half),
        planned("skills/y/SKILL.md", Kind::Skill, "skills/y", 1),
        planned("skills/y/more", Kind::Skill, "skills/y", half),
    ];
    let plan = divided(files, Some("text".to_string())).unwrap();
    let names: Vec<Vec<&str>> = plan
        .batches
        .iter()
        .map(|batch| batch.iter().map(|file| file.path.as_str()).collect())
        .collect();
    assert_eq!(
        names,
        [
            vec!["skills/x/SKILL.md"],
            // Not divided.
            vec!["skills/y/SKILL.md", "skills/y/more"],
            vec!["projects/a/1.jsonl"],
            vec!["projects/a/2.jsonl"],
            vec!["projects/a/3.jsonl"],
        ]
    );
    assert_eq!(
        (plan.files, plan.bytes),
        (7, 3 * half + 3 * BUNDLE_BYTES + 2 + 4 + GROWTH)
    );

    let many = |count: usize| {
        (0..count)
            .map(|n| planned(&format!("projects/a/{n}.jsonl"), Kind::Conversation, "u", 1))
            .collect()
    };
    let plan = divided(many(45_000), None).unwrap();
    assert_eq!(
        plan.batches.iter().map(Vec::len).collect::<Vec<_>>(),
        [20_000, 20_000, 5_000]
    );
    // Conversations do not grow beyond what was seen.
    assert_eq!(plan.bytes, 45_000);
    assert_eq!(divided(many(200_001), None), Err(MoveError::TooMuch));
}

fn append(path: &Path, data: &[u8]) {
    use std::io::Write;
    std::fs::File::options()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(data)
        .unwrap();
}

pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// `tar` fills up with zeros what it could not read, warns, and ends as if all were well.
#[tokio::test]
async fn what_cannot_be_read_to_its_end_never_counts_as_copied() {
    let note = format!("{FOLDER}/memory/beans.md");
    let part = "skills/peel/scripts/peel.sh".to_string();
    let conversation = format!("{FOLDER}/{FIRST}.jsonl");
    for words in [
        "tar: Warning: Read error at byte 0, while reading 9 bytes: Input/output error",
        "tar: something new",
        "",
    ] {
        for path in [&note, &part, &conversation] {
            let world = World::filled();
            let mut copying = world.begin().await;
            let from = "input \"$3\"\n";
            let own = super::super::inside::PACK.replacen(
                from,
                &format!(
                    "{from}S=$(mktemp -d \"$H/half.XXXXXX\"); cp -a . \"$S\"; s=$(stat -c %s '{path}')
                     truncate -s 0 \"$S/{path}\"; truncate -s \"$s\" \"$S/{path}\"
                     touch -r '{path}' \"$S/{path}\"; cd \"$S\"; echo '{words}' >&2\n"
                ),
                1,
            );
            assert_ne!(own, super::super::inside::PACK);
            world.instead("--hard-dereference", &own);
            let all = world.all(&mut copying).await;
            let files = all.iter().flat_map(|(_, files)| files);
            let files: Vec<&Packed> = files.collect();
            assert!(!files.is_empty(), "{path}");
            let zeros = files.iter().filter(|file| file.data.contains(&0));
            assert_eq!(zeros.count(), 0, "{path} {words}");
            assert!(!files.iter().any(|file| file.path.ends_with(path.as_str())));
            // A skill comes as a whole or not at all.
            let of_skill = files.iter().any(|file| file.path.contains("skills/peel"));
            assert_eq!(of_skill, *path != part);
            assert!(
                copying
                    .lacking()
                    .any(|one| one.path.ends_with(path.as_str())),
                "{path}: {:?}",
                copying.stayed().collect::<Vec<_>>()
            );
        }
    }
}
