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
    }
}

const ALL: [Key; 12] = [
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
        let file: Value = serde_json::from_str(&applied.file()).unwrap();
        assert_eq!(file["claudeMd"], "wide\n\nuser\n\nsystem");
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
    for most in [Mode::Default, Mode::DontAsk, Mode::Plan] {
        let mut file = file(most);
        let hook = file["hooks"]["PreToolUse"][0].take();
        assert_eq!(hook["matcher"], "*");
        // It would turn off the hooks that a terminal starts with.
        assert_eq!(file["allowManagedHooksOnly"], Value::Null);
        assert_eq!(hook["hooks"][0]["type"], "command");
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
    let mut child = Command::new("sh")
        .args(["-c", &guard(most)])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let done = child.wait_with_output().unwrap();
    let said = String::from_utf8(done.stderr).unwrap();
    match done.status.code() {
        Some(0) => true,
        Some(2) => {
            assert!(said.contains(most.as_str()), "{said}");
            false
        }
        code => panic!("{code:?}: {said}"),
    }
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
    let file = decide(&rules, &longest, &longest, None).file();
    assert!(file.len() > 3 * MAX_INSTRUCTIONS);
    assert!(TEXT.len() + 1 + file.len() < 128 * 1024 - 1);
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
