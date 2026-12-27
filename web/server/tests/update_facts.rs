//! Reading what the kit says. The examples are written by its own tests, in
//! `web/updates/tests/test_kit.py`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use chrono::DateTime;
use serde_json::{json, Value};
use triple_c_web::updates::facts::{read, Is, Outcome, Said, Step};
use uuid::Uuid;

fn examples() -> impl Iterator<Item = (String, Vec<u8>)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kit");
    std::fs::read_dir(path).unwrap().map(|entry| {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        (name, std::fs::read(path).unwrap())
    })
}

fn example(name: &str) -> Value {
    let (_, said) = examples().find(|(found, _)| found == name).expect(name);
    serde_json::from_slice(&said).unwrap()
}

fn line(said: &Value) -> Vec<u8> {
    format!("{said}\n").into_bytes()
}

fn read_example(name: &str) -> Said {
    read(&line(&example(name))).expect(name)
}

/// The example `check` with one value exchanged, by its JSON pointer.
fn with(pointer: &str, value: Value) -> Vec<u8> {
    let mut said = example("check");
    *said.pointer_mut(pointer).expect(pointer) = value;
    line(&said)
}

#[track_caller]
fn assert_unreadable(said: &[u8]) {
    let error = read(said).expect_err(&String::from_utf8_lossy(&said[..said.len().min(300)]));
    // Nothing of it gets into a log or a page.
    assert_eq!(
        error.to_string(),
        "what the system said about its updates cannot be read"
    );
    assert_eq!(format!("{error:?}"), "Unreadable");
}

#[test]
fn what_the_kit_says_is_read() {
    let mut count = 0;
    for (name, said) in examples() {
        let said = read(&said).expect(&name);
        assert_eq!(said.kit, 1);
        assert_eq!(said.boot, Uuid::from_u128(1));
        assert_eq!(said.clock, 5120);
        assert_eq!(said.at, DateTime::from_timestamp(1_798_250_000, 0).unwrap());
        assert!(!said.preparing);
        count += 1;
    }
    assert_eq!(count, 19);

    let said = read_example("check");
    assert_eq!(said.prepared_at, DateTime::from_timestamp(1_798_249_000, 0));
    let vm = said.vm.unwrap();
    assert_eq!(vm.state.release.unwrap().as_str(), "26.04");
    assert_eq!(vm.kernel.unwrap().as_str(), "7.0.0-9-generic");
    assert_eq!(vm.kernel_new.unwrap().as_str(), "7.0.0-10-generic");
    assert!(vm.kernel_failed.is_none());
    assert_eq!(vm.docker.unwrap().as_str(), "29.1.3-0ubuntu4.1");
    assert_eq!(vm.docker_ce, Some(false));
    assert_eq!(vm.state.waiting, Some(1));
    assert_eq!(vm.state.security, Some(1));
    assert_eq!(vm.state.held, Some(1));
    assert_eq!(vm.state.kept_back, Some(0));
    assert_eq!(
        vm.state.lists_at,
        DateTime::from_timestamp(1_798_240_000, 0)
    );
    let workspace = said.workspace.unwrap();
    assert_eq!(workspace.claude.unwrap().as_str(), "2.1.0");
    assert_eq!(workspace.state.waiting, Some(1));
    assert_eq!(said.old_runs, Some(true));
    assert_eq!(said.still_old, Some(false));
    assert_eq!(said.works, Some(false));
    assert_eq!(said.free_mib, Some(9000));
    assert_eq!(said.boot_free_mib, None);
    let needs: Vec<_> = said
        .needs
        .iter()
        .map(|need| (need.name.as_str(), need.is))
        .collect();
    assert_eq!(
        needs,
        [
            ("old", Is::Old),
            ("met", Is::Met),
            ("absent", Is::Absent),
            ("held", Is::Held),
            ("away", Is::NotOffered),
        ]
    );
}

#[test]
fn each_step_and_result_is_read() {
    for (name, step, result) in [
        ("state-waiting", Step::Waiting, None),
        ("state-installing", Step::Installing, None),
        ("state-cancelled", Step::Cancelled, None),
        ("state-restarting", Step::Restarting, Some(Outcome::Ok)),
        ("state-ended-ok", Step::Ended, Some(Outcome::Ok)),
        (
            "state-ended-no_network",
            Step::Ended,
            Some(Outcome::NoNetwork),
        ),
        ("state-ended-no_room", Step::Ended, Some(Outcome::NoRoom)),
        ("state-ended-locked", Step::Ended, Some(Outcome::Locked)),
        ("state-ended-source", Step::Ended, Some(Outcome::Source)),
        ("state-ended-dpkg", Step::Ended, Some(Outcome::Dpkg)),
        ("state-ended-cut_off", Step::Ended, Some(Outcome::CutOff)),
        ("state-ended-failed", Step::Ended, Some(Outcome::Failed)),
        (
            "state-ended-interrupted",
            Step::Ended,
            Some(Outcome::Interrupted),
        ),
        (
            "state-ended-workspace",
            Step::Ended,
            Some(Outcome::Workspace),
        ),
        (
            "state-ended-no_restart",
            Step::Ended,
            Some(Outcome::NoRestart),
        ),
    ] {
        let run = read_example(name).run.expect(name);
        assert_eq!(run.id, Uuid::from_u128(2));
        assert_eq!((run.step, run.result), (step, result), "{name}");
        assert_eq!(run.count, Some(12));
        let stayed = match result {
            Some(Outcome::Dpkg) => Some(3),
            Some(Outcome::Workspace) => None,
            _ => Some(0),
        };
        assert_eq!(run.stayed, stayed);
        assert_eq!(run.repairs, u32::from(result == Some(Outcome::CutOff)));
    }
    let failed = read_example("state-prepare-failed");
    assert_eq!(failed.prepare_failed, Some(Outcome::NoRoom));
}

#[test]
fn a_missing_part_is_not_known() {
    let said = read_example("state-new");
    assert!(said.run.is_none() && said.vm.is_none() && said.workspace.is_none());
    assert!(said.old_runs.is_none() && said.still_old.is_none() && said.works.is_none());
    assert!(said.free_mib.is_none() && said.needs.is_empty());

    let said = read_example("check-without-workspace");
    assert!(said.workspace.is_none());
    // Nobody can say, which is not the same as "nobody works".
    assert_eq!(said.works, None);
    let vm = said.vm.unwrap();
    assert!(vm.state.release.is_none() && vm.docker.is_none());

    // Without these nobody could tell whether something is going on.
    for part in ["kit", "boot", "clock", "at", "preparing", "run"] {
        let mut said = example("state-waiting");
        said.as_object_mut().unwrap().remove(part).unwrap();
        assert_unreadable(&line(&said));
    }
    for part in ["id", "step", "repairs"] {
        let mut said = example("state-waiting");
        said["run"].as_object_mut().unwrap().remove(part).unwrap();
        assert_unreadable(&line(&said));
    }
    // It has ended, and does not say how.
    let mut said = example("state-ended-ok");
    said["run"]["result"] = Value::Null;
    assert_unreadable(&line(&said));
}

#[test]
fn a_field_more_is_ignored() {
    let mut said = example("check");
    said["later"] = json!({"a": ["<script>", {"b": 1.5}]});
    said["vm"]["later"] = json!("\u{202e}");
    said["needs"][0]["later"] = json!(null);
    assert_eq!(read(&line(&said)).unwrap(), read_example("check"));
}

#[test]
fn an_unknown_word_is_unreadable() {
    let mut said = example("state-ended-ok");
    said["run"]["step"] = json!("sleeping");
    assert_unreadable(&line(&said));
    said["run"]["step"] = json!("ended");
    said["run"]["result"] = json!("fine");
    assert_unreadable(&line(&said));
    assert_unreadable(&with("/needs/0/is", json!("nearly")));
    assert_unreadable(&with("/prepare_failed", json!("tired")));
}

#[test]
fn nothing_but_versions_and_numbers_gets_through() {
    let texts = [
        "/vm/release",
        "/vm/kernel",
        "/vm/kernel_new",
        "/vm/kernel_failed",
        "/vm/docker",
        "/workspace/release",
        "/workspace/claude",
        "/needs/0/name",
    ];
    for pointer in texts {
        assert!(read(&with(pointer, json!("1".repeat(64)))).is_ok());
        for text in [
            json!(""),
            json!("1".repeat(65)),
            json!("1\n2"),
            json!("1 2"),
            json!("1\u{0}"),
            json!("1\u{1b}[31m"),
            json!("<b>1</b>"),
            json!("1&amp;"),
            json!("1\"2"),
            json!("1\u{202e}2"),
            json!("1\u{200f}"),
            json!("é1"),
            json!("1/2"),
            json!(1),
            json!(["1"]),
            json!({"1": 1}),
        ] {
            assert_unreadable(&with(pointer, text));
        }
    }
    for pointer in [
        "/clock",
        "/at",
        "/prepared_at",
        "/free_mib",
        "/vm/waiting",
        "/vm/security",
        "/vm/kept_back",
        "/vm/held",
        "/vm/lists_at",
        "/workspace/waiting",
    ] {
        for number in [
            json!(-1),
            json!(1.5),
            json!(u64::MAX),
            json!(1e300),
            json!("1"),
            json!(true),
        ] {
            assert_unreadable(&with(pointer, number));
        }
    }
    // A date that no page can show.
    assert_unreadable(&with("/at", json!(4_200_000_000_u32)));
    for pointer in [
        "/preparing",
        "/old_runs",
        "/still_old",
        "/works",
        "/vm/docker_ce",
    ] {
        assert_unreadable(&with(pointer, json!(1)));
        assert_unreadable(&with(pointer, json!("true")));
    }
    assert_unreadable(&with("/boot", json!("1")));
    let need = json!({"name": "a", "is": "met"});
    assert!(read(&with("/needs", json!(vec![need.clone(); 20]))).is_ok());
    assert_unreadable(&with("/needs", json!(vec![need; 21])));
}

#[test]
fn it_is_one_line_and_not_a_long_one() {
    let line = line(&example("check"));
    let without = &line[..line.len() - 1];
    // Cut off, two of them, or something else beside it.
    for said in [
        without,
        &[&line[..], &line[..]].concat(),
        &[&line[..], b"\n"].concat(),
        &[b"hello\n", &line[..]].concat(),
        &[without, b" x\n"].concat(),
        &line[..line.len() / 2],
        b"",
        b"\n",
        b"null\n",
        b"[]\n",
        b"\xff\xfe\n",
    ] {
        assert_unreadable(said);
    }
    // White space between the parts would be good JSON, but it is not one line.
    let text = String::from_utf8(line.clone()).unwrap();
    assert_unreadable(text.replacen(',', ",\n", 1).as_bytes());

    let long = |length: usize| {
        let mut said = example("check");
        said["later"] = json!("");
        let rest = length - (said.to_string().len() + 1);
        said["later"] = json!("x".repeat(rest));
        format!("{said}\n").into_bytes()
    };
    assert_eq!(long(8192).len(), 8192);
    assert!(read(&long(8192)).is_ok());
    assert_unreadable(&long(8193));
}

#[test]
fn deep_nesting_does_no_harm() {
    let deep = format!("{}{}", "[".repeat(3000), "]".repeat(3000));
    assert_unreadable(format!("{deep}\n").as_bytes());
    let text = String::from_utf8(line(&example("state-new"))).unwrap();
    assert_unreadable(
        text.replacen("\"run\":null", &format!("\"run\":{deep}"), 1)
            .as_bytes(),
    );
    // As a field that nobody knows it may be ignored or refused, but it must return.
    let _ = read(
        text.replacen('{', &format!("{{\"x\":{deep},"), 1)
            .as_bytes(),
    );
}

#[test]
fn a_field_that_comes_twice_is_unreadable() {
    let text = String::from_utf8(line(&example("state-new"))).unwrap();
    assert_unreadable(text.replacen('{', "{\"clock\":1,", 1).as_bytes());
}

/// Both as Python understands them, the first one after its docstrings were taken out.
const SAME: &str = r#"
import ast, json, sys
kept, sent = (ast.parse(text) for text in json.load(sys.stdin))
for node in ast.walk(kept):
    if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef)) and ast.get_docstring(node) is not None:
        node.body = node.body[1:] or [ast.Pass()]
sys.exit(ast.dump(kept) != ast.dump(sent))
"#;

#[test]
fn the_kit_is_sent_without_its_comments_and_is_the_same_program() {
    let kept = include_str!("../src/updates/triple-c-update");
    let sent = triple_c_web::updates::kit();
    let mut python = Command::new("python3")
        .args(["-I", "-c", SAME])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let both = serde_json::to_vec(&[kept, sent]).unwrap();
    python.stdin.take().unwrap().write_all(&both).unwrap();
    assert!(python.wait().unwrap().success());

    assert!(sent.starts_with("#!/usr/bin/python3 -I\n"));
    // One word of each.
    for (word, is_sent) in [
        ("def everybody(", true),
        ("\n    \"\"\"", false),
        ("\n#", false),
    ] {
        assert!(kept.contains(word), "{word}");
        assert_eq!(sent[1..].contains(word), is_sent, "{word}");
    }
    // It goes in a variable of the environment.
    assert!(sent.len() <= 48 * 1024, "{}", sent.len());
}
