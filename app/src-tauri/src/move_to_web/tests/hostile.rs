//! Somebody in the container who means harm, and what is only strange.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;

use super::packing::set_mode;
use super::*;
use crate::move_to_web::inside::{self, read_archive, Head};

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
    assert_eq!(names.len(), odd.len() + 2, "{names:?}");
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
    assert_eq!(paths(&all).len(), 14 - 4);
    assert!(copying.stayed().all(|one| one.why == StayedWhy::Gone));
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
        read_archive(from, |Head { path, .. }, content| {
            let mut data = Vec::new();
            content.take(100).read_to_end(&mut data).unwrap();
            found.push((path, data));
            if found.len() > 10 {
                return Err(MoveError::Unexpected);
            }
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
        read_archive(&mut &data[..], |head, content| {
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
        .map(|kind| member(*kind, "x", 3, b"abc"))
        .collect();
    assert_eq!(read(&others), Ok(Vec::new()));
    let mut damaged = member(b'0', "a", 3, b"abc");
    damaged[0] = b'b';
    assert_eq!(read(&[damaged]), Err(MoveError::Unexpected));
}

#[tokio::test]
async fn a_file_that_was_not_asked_for_is_refused() {
    let world = World::filled();
    // As if `tar` were another program.
    let (input, arguments) = inside::names(["agents/gardener.md"]);
    let read = |from: &mut dyn Read| {
        let mut found = Vec::new();
        read_archive(from, |head, _| {
            found.push(head.path);
            Ok(())
        })?;
        Ok(found)
    };
    let (found, _) = world
        .inside()
        .run(inside::PACK, &arguments, input, read)
        .await
        .unwrap();
    assert_eq!(found, ["agents/gardener.md"]);
}
