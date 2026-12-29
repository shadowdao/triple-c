//! The app and the program in the system have the same rules, each in its own
//! language. Here they are asked the same. Without a Python that is new enough
//! for the program these tests say nothing; CI has one.

use std::io::Write;

use base64::Engine;
use serde_json::{json, Value};

use super::*;
use crate::move_to_web::brings;
use crate::move_to_web::rules::{is_invisible, place_of, Kind};

fn ask(arguments: &[&str], given: &Value) -> Option<Value> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let is_new = "import sys; sys.exit(sys.version_info < (3, 9))";
    if !std::process::Command::new("python3")
        .args(["-I", "-c", is_new])
        .status()
        .is_ok_and(|status| status.success())
    {
        return None;
    }
    let mut child = std::process::Command::new("python3")
        .args(["-I", "-B"])
        .arg(here.join("src/move_to_web/tests/kit.py"))
        .arg(here.join("../../web/server/src/moves/triple-c-move"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(given.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    Some(serde_json::from_slice(&done.stdout).unwrap())
}

#[test]
#[rustfmt::skip]
fn both_take_the_same_names() {
    let id = FIRST;
    let mut paths: Vec<String> = [
        "", "/", "CLAUDE.md", "settings.json", "projects", "projects/a", "projects/a/b", "plans", "plans/a.md", "plans/a", "plans/a/b.md",
        "plans/.a.md", "plans/.md", "plans/-a.md", "plans/ a.md", "plans/a .md", "plans/a.md ", "plans/日本.md", "plans/a\nb.md",
        "plans/a\\b.md", "plans/a\u{200d}b.md", "plans//a.md", "agents/a.md", "agents/a/b/c/d/e/f.md", "agents/a/b/c/d/e/f/g.md",
        "agents/../a.md", "commands/a.txt", "commands/a/b.md", "commands", "skills/a", "skills/a/b", "skills/a/b/c/d/e/f/g/h",
        "skills/a/b/c/d/e/f/g", "skills/a/.git/x", "skills/a/.env.example", "skills/a/b/.env.sample", "skills/a/.env.template", "skills/a/.env",
        "skills/a/.env.example/b", "skills/.env.example", "skills/.env.example/a", "agents/.env.example", "skills/a/.env.example.md", ".env.example", "skills//b", "skills/a/", "Skills/a/b", "plugins/a.md", "history.jsonl",
        "projects/a/memory/a.md", "projects/a/memory/a.txt", "projects/a/memory/b/a.md", "projects/a.b/memory/a.md",
    ]
    .map(String::from)
    .to_vec();
    paths.push(format!("projects/{}/memory/a.md", "x".repeat(208)));
    paths.push(format!("projects/{}/memory/a.md", "x".repeat(209)));
    paths.push(format!("plans/{}.md", "é".repeat(98)));
    paths.push(format!("plans/{}.md", "é".repeat(99)));
    for length in [195, 196] {
        paths.push(format!("skills/{}/{}", ["d".repeat(198), "d".repeat(198), "d".repeat(198), "d".repeat(198)].join("/"), "e".repeat(length)));
    }
    for id in [id.to_string(), id.replace('1', "A"), id.replace('1', "g"), format!("{id}1"), id[1..].to_string(), format!("{id}\n")] {
        for rest in [
            ".jsonl", ".jsonl.bak", "", "/custom-title.json", "/precompact.json", "/subagents/agent-a.jsonl", "/subagents/agent-a.meta.json",
            "/subagents/agent-.jsonl", "/subagents/agent-a.json", "/subagents/agent-a b.jsonl", "/subagents/a.jsonl", "/subagents/agent-a.jsonl/b",
            "/subagents/model-calls/a", "/tool-results/a", "/tool-results/a.txt", "/tool-results/.a", "/tool-results/-a", "/tool-results/_a",
            "/tool-results/é", "/tool-results/a/b", "/other/a",
        ] {
            paths.push(format!("projects/-workspace/{id}{rest}"));
        }
    }
    let Some(theirs) = ask(&["where"], &json!(paths)) else { return };
    for (path, theirs) in paths.iter().zip(theirs.as_array().unwrap()) {
        let ours = place_of(path).ok().map(|place| {
            let kind = match place.kind {
                Kind::Work => "conversation".to_string(),
                kind => serde_json::to_value(kind).unwrap().as_str().unwrap().to_string(),
            };
            json!([kind, place.unit])
        });
        // The instructions come from the app.
        let theirs = (path != "CLAUDE.md" && !theirs.is_null()).then_some(theirs);
        assert_eq!(ours.as_ref(), theirs, "{path:?}");
    }
}

#[test]
fn both_find_the_same_signs_that_nobody_sees() {
    let Some(theirs) = ask(&["invisible"], &json!(null)) else {
        return;
    };
    let set = |at: usize| -> std::collections::HashSet<u64> {
        theirs[at]
            .as_array()
            .unwrap()
            .iter()
            .map(|code| code.as_u64().unwrap())
            .collect()
    };
    let (odd, known) = (set(0), set(1));
    for c in '\0'..=char::MAX {
        let code = u64::from(u32::from(c));
        // An older Python does not know all of them.
        if known.contains(&code) {
            assert_eq!(is_invisible(c), odd.contains(&code), "{code:x}");
        }
    }
}

/// Pieces of which the heads of skills are made, and of which they are not.
#[rustfmt::skip]
const PIECES: &[&str] = &[
    "---", "---\n", "---\n", "\n---\n", "\n", "\n", "\n", " ", "  ", "- ", "-", "name: a", "name:", "description: ", "metadata:\n  ", "tools: ",
    "hooks", "hooks:", "Hooks :", "\"hooks\":", "'hooks' :", "mcpServers: {}", "mcp_servers:", "mcp-servers:", "MCPSERVERS:", "permissionMode: x",
    "permission-mode:", "initial_prompt\t:", "allowed-tools: Bash", "allowedTools:", "disallowed-tools: x", "hook\u{17f}:", "ho\u{212a}s:",
    "in\u{131}tialprompt:", "\u{130}nitialprompt:", "[", "]", "[a, b]", "[\"a\", 'b']", "[]", "{}", "{", "}", ",", ", ", "\"", "'", "''", "\"a\"",
    "'a'", "\"\\x61\"", "\"\\u0061\"", "\"\\n\"", "\\", "|", ">", "|-", ">+", "|2", "#", " # c", ":", ": ", "?", "? ", "*a", "&a ", "!", "!`id`",
    "```!", "```", "%", "@", "`", "a", "b.c", "x/y: z", "\u{a0}", "\u{2028}", "\u{3000}", "\u{feff}", "\t", "\r", "\r\n", "\0", "...", "(x)", "<x>",
];

#[test]
fn both_say_the_same_of_what_a_skill_brings() {
    let mut texts: Vec<Vec<u8>> = cases();
    // The same each time: a text that is found has to be found again.
    let mut state: u64 = 20_261_228;
    let mut next = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) as usize) % below
    };
    for number in 0..30_000 {
        let mut text = String::new();
        if number % 4 != 0 {
            text.push_str("---\n");
        }
        for _ in 0..next(12) {
            text.push_str(PIECES[next(PIECES.len())]);
        }
        if number % 4 > 1 {
            text.push_str("\n---\n");
        }
        texts.push(text.into_bytes());
    }
    texts.push(b"\xff\xfe".to_vec());
    texts.push(vec![b'a'; brings::MOST_READ + 1]);
    let given: Vec<Value> = texts
        .iter()
        .enumerate()
        .map(|(number, text)| {
            json!([
                number % 3 == 0,
                base64::engine::general_purpose::STANDARD.encode(text)
            ])
        })
        .collect();
    let Some(theirs) = ask(&["brings"], &json!(given)) else {
        return;
    };
    for (number, (text, theirs)) in texts.iter().zip(theirs.as_array().unwrap()).enumerate() {
        let ours = brings::in_file(text, text.len() as u64, number % 3 == 0);
        let theirs: Words = serde_json::from_value(theirs.clone()).unwrap();
        assert_eq!(
            ours,
            theirs,
            "{:?}",
            String::from_utf8_lossy(&text[..text.len().min(300)])
        );
    }
}

/// Those of `web/moves/tests/test_move.py` that are hard to come upon.
#[rustfmt::skip]
fn cases() -> Vec<Vec<u8>> {
    let mut found: Vec<String> = [
        "---\u{a0}\nname: a\n---\n", "--- \nname: a\n---\n", "\u{feff}---\nname: a\n---\n", "\u{200b}---\nname: a\n---\n", "----\nname: a\n---\n",
        "---\nname: a\n----\n", "---\ndescription: a --- b\n---\n", "---\nname: a\n --- \n---\n", "# Title\n\n---\nhooks: {}\n---\n", "日本\n---\n",
        "---\n  hidden: a\n  name: a\n---\n", "KEY=!`id`\n", "Great! `id`\n", "x\u{feff}!`id`\n",
    ]
    .map(String::from)
    .to_vec();
    for head in [
        "\"\\x68ooks\": {}", "? \"\\x68ooks\" # c\n: {}", "description: &k hooks\n*k : {}", "!!str hooks2 : {}", "<<: *a", "tools: {a: b}", "tools: [a",
        "tools: [\"\\x68ooks\": a]", "tools: [&a b]", "tools: [a #]", "description: \"a\n  b\"", "description: \"a\" b", "description:a", "description : a",
        "unknown: a", "name: a\r\"\\x68ooks\": {}", "metadata:\n  ?", "metadata:\n  - ?", "description: ?", "metadata:\n  a: &b c", "metadata:\n  aé: a",
        "description: |\n  a\nmetadata:\n  \"\\x68ooks\": a", "metadata:\n  - a: |\n    \"\\x68ooks\": a", "description: |2\n  a", "description: | # a\n  a",
        "argument-hint: [name] [--all]", "argument-hint: [\"a, b\", 'c''d', e f]", "argument-hint: [ - a]", "tools: 'it''s'", "tools: 'it's'",
        "description: |\n  hooks: a\n\n  b", "description: >-\n   any \"thing\" [\n", "metadata:\n  a.b/c-d: 1\n  - x: |\n      y\n    z: 1", "hooks", "é hooks: a",
    ] {
        found.push(format!("---\nname: a\n{head}\n---\nText\n"));
    }
    found.into_iter().map(String::into_bytes).collect()
}

/// What the app packs, the program places, and it is the same afterwards.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_is_packed_here_is_placed_there() {
    let world = World::filled();
    world.write(
        "skills/peel/SKILL.md",
        "---\nname: peel\nhooks: {}\n---\n!`id`\n",
    );
    world.write(&format!("{FOLDER}/memory/日本 \"x\".md"), "Long ago.\n");
    // Larger than a block, a buffer and a piece, and hard to pack.
    let mut state = 1u32;
    let large: Vec<u8> = (0..3_000_001)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        })
        .collect();
    world.write(&format!("{}/tool-results/large.bin", unit(FIRST)), &large);
    let shown = world.look().await;
    let plan = world.choose(&everything(&shown)).await.unwrap();
    let mut divided = plan.clone();
    // Two bundles, with a conversation and its work in both.
    divided.batches = vec![
        divided.batches[0][..8].to_vec(),
        divided.batches[0][8..].to_vec(),
    ];
    let mut copying = Copying::begin(&world.store, PROJECT, MOVE, divided).unwrap();
    let mut bundles = Vec::new();
    while let Some(bundle) = copying
        .bundle(&world.inside(), bundles.len() as u32 + 1)
        .await
        .unwrap()
    {
        let kept = world.home.join(format!("sent-{}", bundle.number));
        std::fs::write(&kept, whole(&copying, &bundle).await).unwrap();
        copying.has_arrived(bundle.number).unwrap();
        bundles.push(kept);
    }
    assert_eq!(bundles.len(), 2);

    let target = tempfile::tempdir().unwrap();
    let claude = target.path().to_str().unwrap();
    let copy = json!({"move": MOVE, "files": plan.files, "bytes": plan.bytes, "bundles": bundles});
    let Some(items) = ask(&["place", claude], &copy) else {
        return;
    };
    let items = items.as_array().unwrap();
    assert_eq!(items.len(), 8, "{items:#?}");
    assert!(
        items.iter().all(|item| item["status"] == "placed"),
        "{items:#?}"
    );
    let skill = items
        .iter()
        .find(|item| item["name"] == "skills/peel")
        .unwrap();
    assert_eq!(
        serde_json::from_value::<Words>(skill["brings"].clone()).unwrap(),
        shown.skills[0].brings
    );
    let mut count = 0;
    for path in plan.batches.iter().flatten().map(|file| &file.path) {
        assert_eq!(
            std::fs::read(target.path().join(path)).unwrap(),
            std::fs::read(world.claude.join(path)).unwrap(),
            "{path}"
        );
        count += 1;
    }
    assert_eq!(count, 15);
    assert_eq!(
        std::fs::read(target.path().join("CLAUDE.from-garden.md")).unwrap(),
        b"Always water in the morning."
    );
}
