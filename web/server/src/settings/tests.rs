use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;

use super::*;

fn mode(mode: Mode) -> Values {
    Values {
        permission_mode: Some(mode),
        ..Values::default()
    }
}

fn everybody(values: Values, enforced: &[Key], max_permission_mode: Option<Mode>) -> Everybody {
    Everybody {
        values,
        enforced: enforced.iter().copied().collect(),
        max_permission_mode,
    }
}

fn text(text: &str) -> Values {
    Values {
        instructions: Some(text.into()),
        ..Values::default()
    }
}

/// Each setting with the first or second of two values.
fn full(is_first: bool) -> Values {
    let of = |first: &str, second: &str| Some(if is_first { first } else { second }.to_owned());
    Values {
        permission_mode: Some(if is_first { Mode::Plan } else { Mode::Default }),
        instructions: of("one", "two"),
        tui: Some(if is_first {
            Tui::Default
        } else {
            Tui::Fullscreen
        }),
        effort: Some(if is_first { Effort::Low } else { Effort::Xhigh }),
        auto_scroll: Some(is_first),
        focus_view: Some(is_first),
        thinking_summaries: Some(is_first),
        recap: Some(is_first),
        prompt_caching_1h: Some(is_first),
        git_name: of("Ann", "Bob"),
        git_email: of("ann@example.com", "bob@example.com"),
        time_zone: of("Europe/Berlin", "Asia/Tokyo"),
        agent_messages: Some(is_first),
        notification_names: Some(is_first),
        spell_check: Some(is_first),
        shared_memory: Some(if is_first {
            SharedMemory::Off
        } else {
            SharedMemory::Read
        }),
        web_ports: Some(if is_first {
            WebPorts::Off
        } else {
            WebPorts::Allowed
        }),
        files: Some(if is_first { Files::Off } else { Files::Upload }),
    }
}

const ALL: [Key; 18] = [
    Key::PermissionMode,
    Key::Instructions,
    Key::Tui,
    Key::Effort,
    Key::AutoScroll,
    Key::FocusView,
    Key::ThinkingSummaries,
    Key::Recap,
    Key::PromptCaching1h,
    Key::GitName,
    Key::GitEmail,
    Key::TimeZone,
    Key::AgentMessages,
    Key::NotificationNames,
    Key::SpellCheck,
    Key::SharedMemory,
    Key::WebPorts,
    Key::Files,
];

#[test]
fn every_setting_has_a_name() {
    let mut names: Vec<&str> = ALL.map(key_name).to_vec();
    assert_eq!(json!(ALL), json!(names));
    names.sort_unstable();
    let map = Values::default().to_map();
    let mut there: Vec<&String> = map.keys().collect();
    there.sort_unstable();
    assert_eq!(names, there);
}

#[test]
fn the_narrower_level_wins_unless_the_wider_one_is_enforced() {
    let none = Values::default();
    let (wide, narrow) = (full(true), full(false));
    let of = |effective: &Effective| match json!(effective) {
        Value::Object(map) => map,
        _ => unreachable!(),
    };
    for name in ALL.map(key_name) {
        if name == "instructions" {
            continue;
        }
        for (enforced, user, system, value, source) in [
            (false, &none, &none, &wide, "everybody"),
            (false, &narrow, &none, &narrow, "user"),
            (false, &narrow, &wide, &wide, "system"),
            (false, &wide, &narrow, &narrow, "system"),
            (true, &narrow, &narrow, &wide, "everybody"),
            (true, &none, &narrow, &wide, "everybody"),
        ] {
            let enforced: &[Key] = if enforced { &ALL } else { &[] };
            let rules = everybody(wide.clone(), enforced, None);
            let applied = of(&decide(&rules, user, system, None));
            let value = &value.to_map()[name];
            let expected =
                json!({ "value": value, "source": source, "enforced": !enforced.is_empty() });
            assert_eq!(applied[name], expected, "{name}");
        }
        let applied = of(&decide(&Everybody::default(), &none, &none, None));
        let expected = json!({ "value": null, "source": "built_in", "enforced": false });
        assert_eq!(applied[name], expected, "{name}");
    }
}

#[test]
fn instructions_add_up() {
    let rules = |enforced| everybody(text("wide"), enforced, None);
    for enforced in [&[][..], &[Key::Instructions]] {
        let applied = decide(&rules(enforced), &text("user"), &text("system"), None);
        let is = !enforced.is_empty();
        let part = |value: &str, source, enforced| Applied {
            value: value.to_owned(),
            source,
            enforced,
        };
        let expected = [
            part("wide", Source::Everybody, is),
            part("user", Source::User, false),
            part("system", Source::System, false),
        ];
        assert_eq!(applied.instructions, expected);
        assert_eq!(applied.instructions(), "wide\n\nuser\n\nsystem");
        // Another file has them, or they would push somebody else's out.
        let file: Value = serde_json::from_str(&applied.file()).unwrap();
        assert_eq!(file["claudeMd"], Value::Null);
        assert_eq!(applied.is_enforced(), is);
    }
}

#[test]
fn no_mode_allows_more_than_the_most() {
    let none = Values::default();
    for most in Mode::ALL {
        for is_enforced in [false, true] {
            let rules = match is_enforced {
                true => everybody(mode(most), &[Key::PermissionMode], None),
                false => everybody(none.clone(), &[], Some(most)),
            };
            assert_eq!(rules.most(), most);
            for own in Mode::ALL {
                for (user, system, chosen) in [
                    (mode(own), none.clone(), None),
                    (none.clone(), mode(own), None),
                    (none.clone(), none.clone(), Some(own)),
                ] {
                    let applied = decide(&rules, &user, &system, chosen);
                    let expected = if is_enforced { most } else { own.min(most) };
                    assert_eq!(applied.permission_mode.value, Some(expected));
                    assert_eq!(
                        applied.start().arguments()[..2],
                        ["--permission-mode", expected.as_str()]
                    );
                }
            }
            // Claude Code would start in "auto".
            let applied = decide(&rules, &none, &none, None).permission_mode;
            let expected = match (is_enforced, most) {
                (true, _) => Some(most),
                (false, Mode::Auto | Mode::BypassPermissions) => None,
                (false, _) => Some(most.min(Mode::Default)),
            };
            assert_eq!(applied.value, expected, "{most:?}");
            // Nobody chose what is only a limit.
            let source = match (is_enforced, expected) {
                (true, _) => Source::Everybody,
                (false, Some(_)) => Source::Limit,
                (false, None) => Source::BuiltIn,
            };
            assert_eq!(applied.source, source, "{most:?}");
            let own = decide(&rules, &mode(Mode::Plan), &none, None).permission_mode;
            assert_eq!(own.source == Source::User, !is_enforced);
        }
    }
    let free = decide(&Everybody::default(), &none, &none, None);
    assert_eq!(free.start().arguments(), [""; 0]);
    assert_eq!(free.file(), "");
    assert!(free.reserved().is_empty() && !free.is_enforced());
}

#[test]
fn a_shell_is_kept_within_the_most_too() {
    let none = Values::default();
    let file = |most| {
        let applied = decide(
            &everybody(none.clone(), &[], Some(most)),
            &none,
            &none,
            None,
        );
        assert_eq!(applied.is_enforced(), most != Mode::BypassPermissions);
        match &*applied.file() {
            "" => Value::Null,
            file => serde_json::from_str(file).unwrap(),
        }
    };
    let no_bypass = json!({ "disableBypassPermissionsMode": "disable" });
    assert_eq!(file(Mode::BypassPermissions), Value::Null);
    assert_eq!(file(Mode::Auto), json!({ "permissions": no_bypass }));
    let expected = json!({ "permissions": no_bypass, "disableAutoMode": "disable" });
    assert_eq!(file(Mode::AcceptEdits), expected);
    let reserved = |most| {
        let rules = everybody(none.clone(), &[], Some(most));
        decide(&rules, &none, &none, None).reserved()
    };
    assert!(!reserved(Mode::AcceptEdits).contains(&"CLAUDE_CODE_SHELL_PREFIX"));
    for most in [Mode::Default, Mode::DontAsk, Mode::Plan] {
        let mut file = file(most);
        let hook = file["hooks"]["PreToolUse"][0].take();
        assert_eq!(hook["matcher"], "*");
        // It would turn off the hooks that a terminal starts with.
        assert_eq!(file["allowManagedHooksOnly"], Value::Null);
        assert_eq!(hook["hooks"][0]["type"], "command");
        // In seconds. A tool runs if the hook takes longer.
        assert_eq!(hook["hooks"][0]["timeout"], 10);
        // Else one variable could put another program in its place.
        assert_eq!(file["env"], json!({ "CLAUDE_CODE_SHELL_PREFIX": "" }));
        assert!(reserved(most).contains(&"CLAUDE_CODE_SHELL_PREFIX"));
        assert_eq!(file["disableAutoMode"], "disable");
        let mode = &file["permissions"]["defaultMode"];
        match most {
            Mode::Default => assert_eq!(*mode, Value::Null),
            _ => assert_eq!(*mode, json!(most)),
        }
    }
}

/// How the guard answers Claude Code, which says this.
fn guarded(most: Mode, input: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("/bin/sh")
        .args(["-c", &guard(most)])
        // Nothing of the user's is run.
        .env("PATH", "/nowhere")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let done = child.wait_with_output().unwrap();
    let said = String::from_utf8(done.stdout).unwrap();
    assert!(done.status.success() && done.stderr.is_empty(), "{said}");
    if said.is_empty() {
        return true;
    }
    let said: Value = serde_json::from_str(&said).unwrap();
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["hookEventName"], "PreToolUse");
    assert_eq!(said["permissionDecision"], "deny");
    let reason = said["permissionDecisionReason"].as_str().unwrap();
    assert!(reason.contains("plan mode with Shift+Tab"), "{reason}");
    assert_eq!(reason.contains("manual"), most == Mode::Default);
    false
}

#[test]
fn the_guard_refuses_what_it_does_not_know() {
    let input = |mode: &str, more: Value| {
        json!({ "session_id": "x", "permission_mode": mode, "tool_input": more }).to_string()
    };
    for most in [Mode::Plan, Mode::DontAsk, Mode::Default] {
        for mode in Mode::ALL {
            let said = input(mode.as_str(), json!({ "content": "x" }));
            assert_eq!(guarded(most, &said), mode <= most, "{most:?} {mode:?}");
        }
        assert_eq!(
            guarded(most, &input("manual", json!({}))),
            most == Mode::Default
        );
        assert!(!guarded(most, &input("yolo", json!({}))));
        assert!(!guarded(most, ""));
        assert!(!guarded(most, "{}"));
    }
    // A file's text is no mode, and neither can a field of a tool allow one.
    let quote = json!({ "content": r#"{"permission_mode":"acceptEdits"}"# });
    assert!(guarded(Mode::Default, &input("default", quote)));
    let quote = json!({ "content": r#"{"permission_mode":"default"}"# });
    assert!(!guarded(Mode::Default, &input("yolo", quote)));
    let field = json!({ "permission_mode": "default" });
    assert!(!guarded(Mode::Default, &input("acceptEdits", field)));
    // Also if it cannot say why.
    let mute = Command::new("/bin/sh")
        .args(["-c", &guard(Mode::Plan)])
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create("/dev/full").unwrap())
        .output();
    assert_eq!(mute.unwrap().status.code(), Some(2));
}

#[test]
fn what_is_enforced_is_in_the_file_and_the_rest_in_the_arguments() {
    let none = Values::default();
    let options = Values {
        permission_mode: None,
        instructions: None,
        ..full(false)
    };
    let settings = json!({
        "tui": "fullscreen", "effortLevel": "xhigh", "autoScrollEnabled": false,
        "viewMode": "default", "showThinkingSummaries": false, "awaySummaryEnabled": false,
    });
    let applied = decide(&everybody(options.clone(), &[], None), &none, &none, None);
    assert_eq!(applied.file(), "");
    let arguments = applied.start().arguments();
    assert_eq!((arguments.len(), &*arguments[0]), (2, "--settings"));
    let given: Value = serde_json::from_str(&arguments[1]).unwrap();
    let mut expected = settings.clone();
    expected["env"] = json!({ "ENABLE_PROMPT_CACHING_1H": "0" });
    assert_eq!(given, expected);
    // Another part can add its own, and there is still only one.
    let mut start = applied.start();
    start.settings.insert("hooks".into(), json!({}));
    let arguments = start.arguments();
    assert_eq!(arguments.len(), 2);
    expected["hooks"] = json!({});
    let given: Value = serde_json::from_str(&arguments[1]).unwrap();
    assert_eq!(given, expected);

    let enforced: Vec<Key> = ALL[2..].to_vec();
    let applied = decide(&everybody(options, &enforced, None), &none, &none, None);
    assert_eq!(applied.start().arguments(), [""; 0]);
    let file: Value = serde_json::from_str(&applied.file()).unwrap();
    let mut expected = settings;
    // The variables that would else have the last word.
    expected["env"] = json!({
        "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN": "0",
        "CLAUDE_CODE_NO_FLICKER": "1",
        "CLAUDE_CODE_EFFORT_LEVEL": "xhigh",
        "CLAUDE_CODE_ENABLE_AWAY_SUMMARY": "0",
        "ENABLE_PROMPT_CACHING_1H": "0",
        "CLAUDE_CODE_PROMPT_CACHE_TTL": "5m",
        "FORCE_PROMPT_CACHING_5M": "1",
        "GIT_AUTHOR_NAME": "Bob",
        "GIT_COMMITTER_NAME": "Bob",
        "GIT_AUTHOR_EMAIL": "bob@example.com",
        "GIT_COMMITTER_EMAIL": "bob@example.com",
        "TZ": "Asia/Tokyo",
    });
    assert_eq!(file, expected);
    let reserved = applied.reserved();
    for name in expected["env"].as_object().unwrap().keys() {
        assert!(reserved.contains(&&**name), "{name}");
    }
}

/// The three texts go to the system in one variable.
#[test]
fn the_longest_instructions_fit() {
    let longest = Values {
        instructions: Some("\"".repeat(MAX_INSTRUCTIONS / 2)),
        ..full(true)
    };
    let longest = longest.checked().unwrap();
    let rules = everybody(longest.clone(), &ALL, None);
    let given = Prepared::new(rules.clone(), &decide(&rules, &longest, &longest, None));
    assert!(given.claude_md.len() > 3 * MAX_INSTRUCTIONS);
    for text in [&given.claude_md, &given.instructions, &given.file] {
        assert!(INSTRUCTIONS.len() + 1 + text.len() < 128 * 1024 - 1);
    }
}

#[test]
fn only_harmless_texts_are_taken() {
    let is_good = |values: Values| values.checked().is_ok();
    for (is, given) in [
        (
            true,
            "it's \"quoted\" `x` $(id) \\ ;\n\ttwo\nthree 😀 \u{200d}\u{fe0f}",
        ),
        (false, "a\u{200b}b"),
        (false, "a\u{202e}b"),
        (false, "a\u{e0041}b"),
        (false, "a\0b"),
        (false, "a\x1b[2Jb"),
    ] {
        assert_eq!(is_good(text(given)), is, "{given:?}");
    }
    assert!(is_good(text(&"x".repeat(MAX_INSTRUCTIONS))));
    assert!(!is_good(text(&"x".repeat(MAX_INSTRUCTIONS + 1))));
    assert!(!is_good(text(&"\n".repeat(MAX_INSTRUCTIONS / 2 + 1))));
    let windows = text("a\r\nb\rc").checked().unwrap();
    assert_eq!(windows.instructions.as_deref(), Some("a\nb\nc"));
    assert_eq!(text(" \n").checked().unwrap(), Values::default());

    for (is, name) in [
        (true, "Ann O'Hara-Smith (she), é 李"),
        (false, "Ann\nBob"),
        (false, "Ann\u{200d}"),
        (false, "Ann <ann@example.com>"),
        (false, ""),
        (false, " . "),
        (false, &"x".repeat(MAX_GIT + 1)),
    ] {
        let of = |git_name, git_email| Values {
            git_name,
            git_email,
            ..Values::default()
        };
        assert_eq!(is_good(of(Some(name.into()), None)), is, "{name:?}");
        assert_eq!(is_good(of(None, Some(name.into()))), is, "{name:?}");
    }

    for (is, zone) in [
        (true, "UTC"),
        (true, "Europe/Berlin"),
        (true, "America/Argentina/Buenos_Aires"),
        (true, "America/Port-au-Prince"),
        (true, "Etc/GMT+5"),
        (false, "../../etc/passwd"),
        (false, "Europe/../../../etc/passwd"),
        (false, "/etc/passwd"),
        (false, ":UTC"),
        (false, "Europe/"),
        (false, "Europe//Berlin"),
        (false, "Europe/Berlin\n"),
        (false, "$(id)"),
        (false, "-x"),
        (false, ""),
        (false, &"a".repeat(MAX_ZONE + 1)),
    ] {
        let time_zone = Some(zone.to_owned());
        let values = Values {
            time_zone,
            ..Values::default()
        };
        assert_eq!(is_good(values), is, "{zone:?}");
    }
}

/// `write.sh` as it is, but in a folder of the test's own, and with a `runuser`
/// that does not need root, and says no if there is a file `refuses`.
struct Machine {
    root: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        let machine = Machine {
            root: tempfile::tempdir().unwrap(),
        };
        let runuser = "#!/bin/sh\n[ \"$1 $2 $3 $4 $5\" = '-u claude -- test -r' ] || exit 9\n\
                       [ ! -e \"${0%/*}/refuses\" ] && test -r \"$6\"\n";
        machine.program("runuser", runuser);
        machine
    }

    fn program(&self, name: &str, text: &str) {
        let file = self.path(name);
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.path(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path(name)).ok()
    }

    /// Its exit code. The instructions are those that go with this text.
    fn put(&self, settings: &str, instructions: &str, zone: &str) -> Option<i32> {
        let script = WRITE.replace("/etc/claude-code", self.path("etc").to_str().unwrap());
        let script = script.replace("runuser", self.path("runuser").to_str().unwrap());
        assert!(!script.contains("/etc/"));
        let rules = everybody(text(instructions).checked().unwrap(), &[], None);
        let none = Values::default();
        let given = Prepared::new(rules.clone(), &decide(&rules, &none, &none, None));
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script, "triple-c-settings"]);
        // As the user can have it there: with programs of their own.
        let path = format!("{}:/usr/bin:/bin", self.path("bin").display());
        command.env("PATH", path);
        command.env(TEXT, settings).env(ZONE, zone);
        command.env(CLAUDE_MD, given.claude_md);
        command.env(INSTRUCTIONS, given.instructions);
        command.status().unwrap().code()
    }
}

const FILE: &str = "etc/managed-settings.d/zz-triple-c.json";
const OURS: &str = "etc/managed-settings.d/zz-triple-c-instructions.json";
const RULE: &str = "etc/.claude/rules/zz-triple-c.md";

#[test]
fn the_script_writes_its_own_files_and_no_others() {
    let machine = Machine::new();
    // Nothing set leaves nothing behind.
    assert_eq!(machine.put("", "", ""), Some(0));
    assert!(!machine.path("etc").exists());
    let odd = "{\"tui\":\"$(touch pwned) `id` %s %n \\\\ ' ; \\n\"}";
    let told = "it's $(id) `id` %s \\ \"\n---\nx";
    assert_eq!(machine.put(odd, told, "UTC"), Some(0));
    assert_eq!(machine.read(FILE).as_deref(), Some(odd));
    let ours: Value = serde_json::from_str(&machine.read(OURS).unwrap()).unwrap();
    assert_eq!(ours, json!({ "claudeMd": told }));
    assert_eq!(machine.read(RULE), None);
    for name in [FILE, OURS] {
        let mode = machine.path(name).metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
    }
    // Somebody else's file stays; a link in the way is replaced, not followed.
    let other = "etc/managed-settings.d/10-other.json";
    machine.write(other, "other");
    machine.write("victim", "victim");
    let new = format!("{FILE}.new");
    for link in [FILE, &new] {
        let _ = std::fs::remove_file(machine.path(link));
        symlink(machine.path("victim"), machine.path(link)).unwrap();
    }
    assert_eq!(machine.put("{}", "", ""), Some(0));
    assert_eq!(machine.read("victim").as_deref(), Some("victim"));
    assert!(!machine.path(FILE).is_symlink() && !machine.path(&new).exists());
    assert_eq!(machine.read(OURS), None);
    // Whoever reads the old file keeps the whole of it.
    let mut old = std::fs::File::open(machine.path(FILE)).unwrap();
    assert_eq!(machine.put("{\"a\":1}", "", "No/Such"), Some(4));
    let mut read = String::new();
    std::io::Read::read_to_string(&mut old, &mut read).unwrap();
    assert_eq!(read, "{}");
    assert_eq!(machine.read(FILE).as_deref(), Some("{\"a\":1}"));
    // What cannot be done is said, and the old file is still there.
    std::fs::create_dir_all(machine.path(&new).join("sub")).unwrap();
    assert_eq!(machine.put("{\"b\":1}", "", ""), Some(3));
    assert_eq!(machine.read(FILE).as_deref(), Some("{\"a\":1}"));
    assert_eq!(machine.put("", "", ""), Some(0));
    assert!(!machine.path(FILE).exists());
    assert_eq!(machine.read(other).as_deref(), Some("other"));
}

#[test]
fn the_script_says_if_the_user_cannot_read_its_file() {
    let machine = Machine::new();
    machine.write("refuses", "");
    assert_eq!(machine.put("{}", "", ""), Some(3));
    assert_eq!(machine.put("", "x", ""), Some(3));
    // Nothing to read.
    assert_eq!(machine.put("", "", ""), Some(0));
}

#[test]
fn the_script_runs_no_program_of_the_users_as_root() {
    let machine = Machine::new();
    std::fs::create_dir(machine.path("bin")).unwrap();
    for name in ["mv", "rm", "mkdir", "grep", "runuser"] {
        let text = "#!/bin/sh\necho \"$0\" >> \"${0%/*}/../ran\"\n";
        machine.program(&format!("bin/{name}"), text);
    }
    assert_eq!(machine.put("{}", "x", "UTC"), Some(0));
    assert_eq!(machine.read("ran"), None);
    assert_eq!(machine.read(FILE).as_deref(), Some("{}"));
}

/// A link that comes between the look and the writing is not followed either.
#[test]
fn the_script_writes_to_nothing_that_is_there() {
    let machine = Machine::new();
    machine.write("victim", "victim");
    std::fs::create_dir_all(machine.path("etc/managed-settings.d")).unwrap();
    let link = machine.path(&format!("{FILE}.new"));
    // `rm` is where it comes: here one that puts it back.
    let script = WRITE.replacen("umask 022", "umask 022\nrm() { :; }", 1);
    symlink(machine.path("victim"), &link).unwrap();
    let script = script.replace("/etc/claude-code", machine.path("etc").to_str().unwrap());
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &script]).env(TEXT, "{}");
    assert_eq!(command.status().unwrap().code(), Some(3));
    assert_eq!(machine.read("victim").as_deref(), Some("victim"));
}

/// Of a full disk, for example.
#[test]
fn the_script_leaves_nothing_half_written_behind() {
    let machine = Machine::new();
    let old = "{\"a\":1}";
    assert_eq!(machine.put(old, "", ""), Some(0));
    // One that cannot be moved.
    std::fs::remove_file(machine.path(FILE)).unwrap();
    std::fs::create_dir_all(machine.path(FILE).join("sub")).unwrap();
    assert_eq!(machine.put("{}", "", ""), Some(3));
    let new = machine.path(&format!("{FILE}.new"));
    assert!(!new.exists());
    // Nor does one from before stay.
    std::fs::remove_dir_all(machine.path(FILE)).unwrap();
    std::fs::write(&new, "x").unwrap();
    assert_eq!(machine.put("", "", ""), Some(0));
    assert!(!new.exists());
}

#[test]
fn instructions_of_somebody_else_stay() {
    for theirs in [
        "etc/managed-settings.json",
        "etc/managed-settings.d/10-corp.json",
        "etc/managed-settings.d/zzz.json",
    ] {
        let machine = Machine::new();
        assert_eq!(machine.put("", "ours", ""), Some(0));
        // Its own from before is nobody else's.
        assert_eq!(machine.put("", "ours", ""), Some(0));
        assert!(machine.read(OURS).is_some() && machine.read(RULE).is_none());
        let corp = "{ \"claudeMd\" : \"theirs\" }";
        machine.write(theirs, corp);
        assert_eq!(machine.put("", "---\npaths: x\n---\nours", ""), Some(0));
        assert_eq!(machine.read(theirs).as_deref(), Some(corp));
        // Beside it, and not only for some files, as its first line would have it.
        assert_eq!(machine.read(OURS), None, "{theirs}");
        let rule = machine.read(RULE);
        assert_eq!(rule.as_deref(), Some("\n---\npaths: x\n---\nours"));
        std::fs::remove_file(machine.path(theirs)).unwrap();
        assert_eq!(machine.put("", "ours", ""), Some(0));
        assert!(machine.read(OURS).is_some() && machine.read(RULE).is_none());
    }
}
