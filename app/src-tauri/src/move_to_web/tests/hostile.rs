//! Somebody in the container who means harm, and what is only strange.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;

use super::packing::set_mode;
use super::*;
use crate::move_to_web::about;
use crate::move_to_web::inside::{self, read_archive, Head};
use crate::move_to_web::listing::Listing;

#[tokio::test]
async fn links_pipes_and_strange_names_stay_and_keep_nobody_waiting() {
    let world = World::filled();
    let memory = world.claude.join(FOLDER).join("memory");
    let pipe = |path: &Path| {
        assert!(std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap()
            .success())
    };
    pipe(&memory.join("pipe.md"));
    pipe(&world.claude.join("skills/peel/pipe"));
    pipe(&world.claude.join(format!(
        "{FOLDER}/33333333-3333-4333-8333-333333333333.jsonl"
    )));
    let _socket = UnixListener::bind(world.claude.join("agents/s.md")).unwrap();
    // Round in a circle.
    std::os::unix::fs::symlink(&world.claude, world.claude.join("skills/peel/all")).unwrap();
    std::fs::create_dir(memory.join("folder.md")).unwrap();
    let odd = [
        &b"new\nline.md"[..],
        b"tab\there.md",
        b"\xff\xfe.md",
        b"-rf.md",
        b"--checkpoint-action=exec=x.md",
        b" space.md",
        b"back\\slash.md",
        "turned\u{202e}dm.md".as_bytes(),
    ];
    for name in odd {
        std::fs::write(memory.join(std::ffi::OsStr::from_bytes(name)), "odd").unwrap();
    }
    let good = ["日本.md", "it's \"good\" $(id) `id` *?[a].md", "🌱.md"];
    for name in good {
        std::fs::write(memory.join(name), name).unwrap();
    }
    let deep = format!("skills/peel/{}/x", ["d"; 7].join("/"));
    world.write(&deep, "deep");
    let long = format!("skills/peel/{0}/{0}/{0}/{0}/{0}/x", "l".repeat(199));
    world.write(&long, "long");

    let there = world.look().await;
    assert_eq!(left(&there, Why::Special).len(), 4);
    assert_eq!(left(&there, Why::Link), ["skills/peel/all"]);
    let names = left(&there, Why::Name);
    assert_eq!(
        there.not_copied.left[&Why::Name].files as usize,
        odd.len() + 2
    );
    // Five of the notes, their folder, and two of the skill.
    assert_eq!(names.len(), 5 + 1 + 2, "{names:?}");
    assert!(names
        .iter()
        .all(|name| !name.contains(['\n', '\t', '\u{202e}'])));

    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    assert_eq!(paths(&all).len(), 14 + good.len(), "{:?}", paths(&all));
    for name in good {
        assert_eq!(
            content(&all, &format!("{FOLDER}/memory/{name}")),
            name.as_bytes()
        );
    }
}

#[tokio::test]
async fn what_becomes_a_link_or_a_pipe_after_the_choice_stays() {
    let world = World::filled();
    let mut copying = world.begin().await;
    let secret = put(&world.home, ".ssh/id", "tcw-mark");
    for name in ["agents/gardener.md", "skills/peel/scripts/peel.sh"] {
        std::fs::rename(world.claude.join(name), world.home.join("old")).unwrap();
        std::os::unix::fs::symlink(&secret, world.claude.join(name)).unwrap();
    }
    std::fs::rename(
        world.claude.join("commands/garden"),
        world.home.join("garden"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        world.home.join("garden"),
        world.claude.join("commands/garden"),
    )
    .unwrap();
    let beans = world.claude.join(format!("{FOLDER}/memory/beans.md"));
    std::fs::rename(&beans, world.home.join("beans")).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(&beans)
        .status()
        .unwrap()
        .success());
    let all = world.all(&mut copying).await;
    // The skill goes as a whole or not at all.
    assert_eq!(paths(&all).len(), 14 - 5);
    let changed: Vec<&str> = copying
        .stayed()
        .filter(|one| one.why != StayedWhy::Gone)
        .map(|one| one.path.as_str())
        .collect();
    assert_eq!(changed, ["skills/peel/SKILL.md"]);
}

#[tokio::test]
async fn what_cannot_be_read_is_left_out() {
    // Root can read everything.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let world = World::filled();
    set_mode(&world.claude.join(format!("{FOLDER}/memory/beans.md")), 0);
    set_mode(&world.claude.join("commands/garden"), 0);
    let there = world.look().await;
    assert!(there.not_copied.is_incomplete);
    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    set_mode(&world.claude.join("commands/garden"), 0o700);
    assert_eq!(paths(&all).len(), 12);
    assert_eq!(
        stayed(&copying),
        [(format!("{FOLDER}/memory/beans.md"), StayedWhy::Gone)]
    );
}

// ── answers that are none ────────────────────────────────────────────────────

/// What comes of a script that prints this, as `PACK` would.
async fn answer(script: &str) -> Result<Vec<(String, Vec<u8>)>, MoveError> {
    let world = World::new();
    let read = |from: &mut dyn Read| {
        let mut found = Vec::new();
        read_archive(from, 10, |Head { path, .. }, content| {
            let mut data = Vec::new();
            content.take(100).read_to_end(&mut data).unwrap();
            found.push((path, data));
            Ok(())
        })?;
        Ok(found)
    };
    world
        .inside()
        .run(script, &[], Vec::new(), read)
        .await
        .map(|(found, _)| found)
}

#[tokio::test]
async fn whatever_the_container_answers_the_app_is_not_harmed() {
    let nothing: Result<Vec<(String, Vec<u8>)>, _> = Ok(Vec::new());
    assert_eq!(answer("head -c 10240 /dev/zero | gzip -1").await, nothing);
    for (script, error) in [
        // No tools, nothing at all, cut off, not packed.
        ("exit 3", MoveError::Tools),
        ("exit 127", MoveError::Tools),
        ("exit 1", MoveError::Interrupted),
        (
            "head -c 10240 /dev/zero | gzip -1 | head -c 20",
            MoveError::Interrupted,
        ),
        ("head -c 700 /dev/zero | gzip -1", MoveError::Interrupted),
        ("head -c 512 /dev/zero | gzip -1", MoveError::Interrupted),
        ("echo tcw-mark tcw-mark tcw-mark", MoveError::Unexpected),
        // Without an end.
        ("yes tcw-mark", MoveError::Unexpected),
        ("yes tcw-mark | gzip -1", MoveError::Unexpected),
        ("gzip -1 < /dev/zero", MoveError::Unexpected),
        (
            "cat /dev/zero >&2 & sleep 0.2; kill $!; exit 3",
            MoveError::Tools,
        ),
        // Pipes for ever, and warnings behind a good answer.
        (
            r#"h=$(mktemp -d); mkfifo $h/x; cd $h; tar -cf - x | head -c 512 > one; for n in $(seq 1 2000); do cat one; done > all; while cat all; do :; done | gzip -1"#,
            MoveError::Unexpected,
        ),
        (
            "head -c 10240 /dev/zero | gzip -1; while echo x >&2; do sleep 0.1; done",
            MoveError::Unexpected,
        ),
        // More behind the end.
        (
            "{ head -c 10240 /dev/zero; echo x; } | gzip -1",
            MoveError::Unexpected,
        ),
    ] {
        let found = tokio::time::timeout(std::time::Duration::from_secs(50), answer(script)).await;
        assert_eq!(found.expect(script), Err(error), "{script}");
    }
}

#[test]
fn an_answer_is_read_only_so_far() {
    let read = |size: u64| inside::read_all(&mut std::io::repeat(b'x').take(size), 1000);
    assert_eq!(read(1000).map(|found| found.len()), Ok(1000));
    // Not cut off in silence.
    assert_eq!(read(1001), Err(MoveError::TooMuch));
    assert_eq!(read(u64::MAX), Err(MoveError::TooMuch));
}

#[test]
fn no_head_of_an_archive_is_believed() {
    let member = |kind: u8, name: &str, size: u64, content: &[u8]| {
        let mut head = tar::Header::new_gnu();
        head.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        head.set_size(size);
        head.as_mut_bytes()[156] = kind;
        head.set_cksum();
        let mut data = head.as_bytes().to_vec();
        data.extend_from_slice(content);
        data.resize(data.len().div_ceil(512) * 512, 0);
        data
    };
    let read = |parts: &[Vec<u8>]| {
        let mut data = parts.concat();
        data.extend([0; 1024]);
        let mut found = Vec::new();
        read_archive(&mut &data[..], 9, |head, content| {
            let mut data = Vec::new();
            content.take(1000).read_to_end(&mut data).unwrap();
            found.push((head.path, head.size, data.len()));
            Ok(())
        })
        .map(|()| found)
    };
    assert_eq!(
        read(&[member(b'0', "a", 3, b"abc")]),
        Ok(vec![("a".to_string(), 3, 3)])
    );
    // A name behind which gigabytes should come, two of them, and one that is no text.
    let long = "l".repeat(300);
    let name = member(b'L', "././@LongLink", 301, format!("{long}\0").as_bytes());
    assert_eq!(
        read(&[name.clone(), member(b'0', "l", 1, b"x")]),
        Ok(vec![(long, 1, 1)])
    );
    assert_eq!(read(&[name.clone(), name]), Err(MoveError::Unexpected));
    assert_eq!(
        read(&[member(b'L', "x", 1 << 40, b"")]),
        Err(MoveError::Unexpected)
    );
    assert_eq!(
        read(&[member(b'0', "x", 1 << 60, b"abc")]),
        Err(MoveError::Interrupted)
    );
    assert_eq!(
        read(&[member(b'L', "x", 2, b"\xff\0"), member(b'0', "x", 0, b"")]),
        Err(MoveError::Unexpected)
    );
    // Neither links nor devices nor extensions count as files.
    let others: Vec<Vec<u8>> = b"123456xgKS"
        .iter()
        .map(|kind| member(*kind, "x", 0, b""))
        .collect();
    assert_eq!(read(&others), Ok(Vec::new()));
    // A long link, but nothing else, says more than its name.
    let link = member(b'K', "././@LongLink", 300, &[b'l'; 300]);
    assert_eq!(
        read(&[link.clone(), member(b'2', "x", 0, b"")]),
        Ok(Vec::new())
    );
    assert_eq!(read(&[link.clone(), link]), Err(MoveError::Unexpected));
    for (kind, size) in [(b'K', 5000), (b'5', 1 << 62), (b'1', 1), (b'x', 3)] {
        let odd = member(kind, "x", size, b"abc");
        assert_eq!(read(&[odd]), Err(MoveError::Unexpected), "{kind}");
    }
    // Nine were asked for.
    let many = |count| vec![member(b'6', "x", 0, b""); count];
    assert_eq!(read(&many(9)), Ok(Vec::new()));
    assert_eq!(read(&many(10)), Err(MoveError::Unexpected));
    let mut damaged = member(b'0', "a", 3, b"abc");
    damaged[0] = b'b';
    assert_eq!(read(&[damaged]), Err(MoveError::Unexpected));
}

#[tokio::test]
async fn a_file_that_was_not_asked_for_is_refused() {
    let gardener = "agents/gardener.md";
    for (names, refused) in [
        (&[gardener][..], false),
        (&["../../x"], true),
        (&[".credentials.json"], true),
        (&[gardener, gardener], true),
    ] {
        let world = World::filled();
        let mut copying = world.begin().await;
        let shown = world.look().await;
        let mut members = Vec::new();
        for name in names {
            let mut head = tar::Header::new_gnu();
            head.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            head.set_size(3);
            head.set_mode(0o600);
            head.set_cksum();
            members.extend_from_slice(head.as_bytes());
            members.extend_from_slice(b"abc");
            members.resize(members.len().div_ceil(512) * 512, 0);
        }
        members.resize(members.len() + 10_240, 0);
        let archive = put(&world.home, "archive", members);
        world.instead(
            "--hard-dereference",
            &format!("gzip -1 < '{}'", archive.display()),
        );
        let made = copying.bundle(&world.inside(), 1).await;
        let chosen = world.choose(&everything(&shown)).await;
        if refused {
            assert_eq!(made, Err(MoveError::Unexpected), "{names:?}");
            assert_eq!(chosen, Err(MoveError::Unexpected), "{names:?}");
        } else {
            let files = unpacked(&whole(&copying, &made.unwrap().unwrap()).await, 1);
            let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
            assert_eq!(paths, [gardener, "CLAUDE.md"]);
        }
    }
}

// ── answers without measure ──────────────────────────────────────────────────

/// `awk` that prints records of a listing, `%c` is a NUL.
fn records(count: usize, format: &str) -> String {
    format!(
        "{{ awk 'BEGIN {{ for (i = 0; i < {count}; i++) printf \"{format}\", i, 0 }}'; printf 'end\\t0\\0'; }} | gzip -1"
    )
}

#[tokio::test]
async fn what_is_kept_of_a_listing_has_a_limit() {
    let world = World::new();
    let few = records(3, "f\\t1\\t1\\t644\\t1\\t1:2\\tagents/%d.md%c");
    world.instead("-ignore_readdir_race", &few);
    assert_eq!(world.look().await.agents.len(), 3);
    // What it is on the disk is two numbers.
    let long = "d".repeat(6000);
    for disk in ["1", "x:y", "1:2:3", &long] {
        let odd = records(1, &format!("f\\t1\\t1\\t644\\t2\\t{disk}\\tagents/%d.md%c"));
        world.instead("-ignore_readdir_race", &odd);
        let listing = Listing::read(&world.inside()).await;
        assert_eq!(listing.err(), Some(MoveError::Unexpected));
    }
    // Long names, of which the number alone would be allowed.
    let folders = ["a"; 5].map(|name| name.repeat(180)).join("/");
    let long = format!("f\\t1\\t1\\t644\\t2\\t1:%d\\tagents/{folders}/%d.md%c");
    let script = format!(
        "{{ awk 'BEGIN {{ for (i = 0; i < 400000; i++) printf \"{long}\", i, i, 0 }}'; printf 'end\\t0\\0'; }} | gzip -1"
    );
    world.instead("-ignore_readdir_race", &script);
    let refused = inventory::look(&world.inside(), &known()).await;
    assert_eq!(refused.err(), Some(MoveError::TooManyFiles));
    // Skills with many things that stay.
    let long = format!(
        "f\\t1\\t1\\t644\\t1\\t1:2\\tskills/%d/.{}%c",
        "a".repeat(190)
    );
    world.instead("-ignore_readdir_race", &records(400_000, &long));
    let refused = Listing::read(&world.inside()).await;
    assert_eq!(refused.err(), Some(MoveError::TooManyFiles));
}

#[tokio::test]
async fn what_is_kept_of_a_conversation_has_a_limit() {
    let world = World::filled();
    let plans = |count: usize, length: usize| {
        format!(
            "{{ printf '{}.jsonl\\t\\t'; awk 'BEGIN {{ for (i = 0; i < {count}; i++) printf \"\\\"slug\\\":\\\"%0{length}d\\\" \", i }}'; \
             echo; echo end; }} | gzip -1",
            unit(FIRST)
        )
    };
    let ask = || {
        let inside = world.inside();
        async move { about::conversations(&inside, vec![unit(FIRST)]).await }
    };
    for (count, more) in [(100, false), (101, true)] {
        world.instead("base64 -w0", &plans(count, 9));
        let told = ask().await.unwrap().remove(&unit(FIRST)).unwrap();
        assert_eq!((told.plans.len(), told.has_more_plans), (100, more));
    }
    for (count, length) in [(102, 9), (70_000, 9), (1, 201)] {
        world.instead("base64 -w0", &plans(count, length));
        assert_eq!(ask().await, Err(MoveError::Unexpected), "{count}");
    }
    // The same one again and again.
    world.instead(
        "base64 -w0",
        &format!(
            "while printf '{}.jsonl\\t\\t\\n'; do :; done | gzip -1",
            unit(FIRST)
        ),
    );
    assert_eq!(ask().await, Err(MoveError::Unexpected));

    // Each of them within its limit, and too much together.
    let units: Vec<String> = (0..4_000)
        .map(|n| format!("{FOLDER}/{n:08}-1111-4111-8111-111111111111"))
        .collect();
    world.instead(
        "base64 -w0",
        &format!(
            "{{ awk 'BEGIN {{ for (j = 0; j < 100; j++) p = p sprintf(\"\\\"slug\\\":\\\"%0200d\\\" \", j); \
             for (i = 0; i < 4000; i++) printf \"{FOLDER}/%08d-1111-4111-8111-111111111111.jsonl\\t\\t%s\\n\", i, p }}'; echo end; }} | gzip -1"
        ),
    );
    let told = about::conversations(&world.inside(), units).await;
    assert_eq!(told, Err(MoveError::TooManyFiles));
}

#[tokio::test]
async fn it_ends_though_the_container_goes_on() {
    let world = World::new();
    let read = |from: &mut dyn Read| inside::read_all(from, 1 << 30);
    // So little that no other limit is reached, as output and as warnings.
    for script in [
        "while echo x; do sleep 0.1; done | gzip -1",
        "while echo x >&2; do sleep 0.1; done",
    ] {
        // `timeout` in the container cannot be relied on.
        let script = format!("trap '' TERM; {script}");
        let longest = std::time::Duration::from_secs(3);
        let inside = world.inside();
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(40),
            inside.run_for(longest, &script, &[], Vec::new(), read),
        );
        let ended = ended.await.expect("it goes on");
        assert_eq!(ended.err(), Some(MoveError::Interrupted), "{script}");
    }
}

/// Neither Docker nor the agent ends a script. `gzip` keeps back what is so
/// little, so it does not notice either that nobody listens any more.
#[tokio::test]
async fn nothing_goes_on_in_the_container_once_nobody_listens() {
    let read = |from: &mut dyn Read| inside::read_all(from, 1 << 30);
    let slowly = "echo $$ > \"$H/first\"; n=0; while [ $n -lt 1200 ]; do echo x; sleep 0.1; n=$((n + 1)); done";
    let names = b"one\0two\0".to_vec();
    let length = [names.len().to_string()];
    for (script, input) in [
        (format!("{slowly} | gzip -1"), vec![]),
        // One that takes no notice of being asked.
        (format!("trap '' TERM; {slowly} | gzip -1"), vec![]),
        (
            format!("input \"$3\"; printf '%s\\n' \"$names\" > \"$H/names\"; {slowly} | gzip -1"),
            names.clone(),
        ),
    ] {
        let world = World::new();
        let inside = world.inside();
        let first = world.home.join("first");
        let run = inside.run(&script, &length, input.clone(), read);
        let begun = async {
            while !std::fs::read_to_string(&first).is_ok_and(|id| id.ends_with('\n')) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            _ = run => panic!("{script}"),
            _ = begun => {}
        }
        // Everything that it started has the world's folder among its words.
        let home = world.home.to_str().unwrap();
        let mut waits = 0;
        while still_there(home) > 0 {
            assert!(waits < 600, "{script}");
            waits += 1;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if !input.is_empty() {
            // Nothing of it is taken away from the script.
            assert_eq!(
                std::fs::read(world.home.join("names")).unwrap(),
                b"one\ntwo\n"
            );
        }
    }
}

/// Not before the script has ended by itself, and with its own code.
#[tokio::test]
async fn a_script_ends_as_it_likes_as_long_as_somebody_listens() {
    let world = World::new();
    let read = |from: &mut dyn Read| inside::read_all(from, 1 << 20);
    let script = "sleep 1; printf late | gzip -1";
    let (said, _) = world
        .inside()
        .run(script, &[], Vec::new(), read)
        .await
        .unwrap();
    assert_eq!(said, b"late");
    let refused = world.inside().run("exit 3", &[], Vec::new(), read).await;
    assert_eq!(refused.err(), Some(MoveError::Tools));
    let names = b"one\0two\0".to_vec();
    let length = [names.len().to_string()];
    let script = "input \"$3\"; { sleep 1; printf '%s\\n' \"$names\" | tr '\\n' ,; } | gzip -1";
    let (said, _) = world
        .inside()
        .run(script, &length, names, read)
        .await
        .unwrap();
    assert_eq!(said, b"one,two,");
}

/// More of them than a pipe holds, which `head` of uutils makes 1 MiB large: they are all taken before the work begins, or
/// the end of the input would only be seen near the end of the work.
#[tokio::test]
async fn nor_does_it_with_a_long_list_of_names() {
    for is_pack in [true, false] {
        let world = World::new();
        let large = world.write(&format!("{}.jsonl", unit(FIRST)), "");
        let size = if is_pack { 200 << 30 } else { 300 << 20 };
        let file = std::fs::File::options().write(true).open(&large).unwrap();
        file.set_len(size).unwrap();
        let inside = world.inside();
        let work = async {
            if is_pack {
                let names: Vec<String> =
                    (0..20_000).map(|n| format!("{FOLDER}/{n:0150}")).collect();
                let first = [format!("{}.jsonl", unit(FIRST))];
                let all = first.iter().chain(&names).map(String::as_str);
                let (input, arguments) = inside::names(all);
                assert!(input.len() > 3 << 20);
                let read = |from: &mut dyn Read| {
                    std::io::copy(from, &mut std::io::sink()).map_err(inside::broken)
                };
                let done = inside.run(inside::PACK, &arguments, input, read).await;
                panic!("{done:?}");
            }
            let done = about::conversations(&inside, vec![unit(FIRST); 60_000]).await;
            panic!("{}", done.is_ok());
        };
        let begun = async {
            while work_in(&world.claude) == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            // Until no more names fit into the pipe.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        };
        tokio::select! {
            () = work => {}
            _ = begun => {}
        }
        let mut waits = 0;
        while work_in(&world.claude) > 0 {
            assert!(waits < 300, "packing: {is_pack}");
            waits += 1;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

#[tokio::test]
async fn all_of_a_long_list_comes_and_in_its_order() {
    let world = World::new();
    // Neither in the order of the letters nor in that of the disk.
    let names: Vec<String> = (0..4000)
        .map(|n| format!("{FOLDER}/{:050} é%s\\n", n * 7919 % 4001))
        .collect();
    for name in &names {
        world.write(name, name);
    }
    let (input, arguments) = inside::names(names.iter().map(String::as_str));
    assert!(input.len() > 3 << 16);
    let read = |from: &mut dyn Read| {
        let mut found = Vec::new();
        read_archive(from, 4000, |head: Head, _| {
            found.push(head.path);
            Ok(())
        })?;
        Ok(found)
    };
    let done = world
        .inside()
        .run(inside::PACK, &arguments, input, read)
        .await;
    assert!(done.unwrap().0 == names);

    let units: Vec<String> = (0..2000)
        .map(|n| format!("{FOLDER}/{n:08}-1111-4111-8111-111111111111"))
        .collect();
    for one in &units {
        world.write(
            &format!("{one}.jsonl"),
            conversation("Beans?", Some("peas")),
        );
    }
    let told = about::conversations(&world.inside(), units.clone()).await;
    let told = told.unwrap();
    assert!(told.len() == 2000 && units.iter().all(|one| told[one].plans.len() == 1));
}

/// How many processes work in this folder.
fn work_in(folder: &Path) -> usize {
    let place = |entry: std::fs::DirEntry| std::fs::read_link(entry.path().join("cwd")).ok();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| place(entry.ok()?))
        .filter(|place| place == folder)
        .count()
}

/// How many processes have this among their words.
fn still_there(word: &str) -> usize {
    let words = |entry: std::fs::DirEntry| std::fs::read(entry.path().join("cmdline")).ok();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| words(entry.ok()?))
        .filter(|words| String::from_utf8_lossy(words).contains(word))
        .count()
}

#[tokio::test]
async fn a_file_that_shrank_is_noticed_behind_many_warnings() {
    let world = World::new();
    let read = |from: &mut dyn Read| inside::read_all(from, 1 << 20);
    for (script, shrank) in [
        ("echo x | gzip -1; echo 'tar: a: Cannot open' >&2", false),
        (
            "head -c 300000 /dev/zero | tr '\\0' x >&2; printf 'tar: a: File shr' >&2; sleep 0.3; echo 'ank by 9 bytes; padding' >&2; echo x | gzip -1",
            true,
        ),
    ] {
        let (_, said) = world
            .inside()
            .run(script, &[], Vec::new(), read)
            .await
            .unwrap();
        assert_eq!(said.shrank, shrank, "{script}");
    }
}

#[tokio::test]
async fn a_folder_that_nobody_may_enter_is_not_an_empty_one() {
    // Root can enter everything.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let world = World::filled();
    for closed in [&world.claude, &world.home] {
        set_mode(closed, 0);
        let there = inventory::look(&world.inside(), &known()).await;
        set_mode(closed, 0o700);
        let there = there.unwrap();
        assert!(there.conversations.is_empty() && there.not_copied.is_incomplete);
    }
    // Or Claude Code has everything elsewhere.
    let mut known = known();
    known.environment.push("CLAUDE_CONFIG_DIR".to_string());
    let there = inventory::look(&world.inside(), &known).await.unwrap();
    assert!(there.not_copied.is_incomplete);
}
