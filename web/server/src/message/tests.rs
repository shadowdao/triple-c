use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use uuid::Uuid;

use super::*;

#[test]
fn text_is_cleaned() {
    let cleaned = |text: &str| clean(text).map(|text| text.to_string());
    for (given, expected) in [
        ("hello", "hello"),
        ("a\r\nb\rc\n\nd", "a\nb\nc\n\nd"),
        ("a\u{2028}b\u{2029}c", "a\nb\nc"),
        ("\u{1b}[201~x", "[201~x"),
        ("a\u{85}b\u{9b}c\u{7f}d\0e\u{3}", "abcde"),
        ("\tif x:\n\t\ty", "\tif x:\n\t\ty"),
        ("  x \t\n\u{a0} ", "  x"),
        ("C:\\", "C:\\ "),
        ("run /mod", "run /mod "),
        ("see\n:smi", "see\n:smi "),
        ("look at @src", "look at @src "),
        ("either/or", "either/or"),
        ("/clear", "/clear"),
        (":q", ":q"),
        // Of several characters, one of them without a width.
        (
            "👨\u{200d}👩\u{200d}👧 ❤\u{fe0f}",
            "👨\u{200d}👩\u{200d}👧 ❤\u{fe0f}",
        ),
        ("می\u{200c}خواهم", "می\u{200c}خواهم"),
        ("ก\u{200b}ข a\u{2060}b", "ก\u{200b}ข a\u{2060}b"),
        // Claude Code takes them out by itself, and does not take Enter then.
        ("abc \u{200e}(def)\u{200f}", "abc (def)"),
        ("\u{202e}a\u{202c} \u{2066}b\u{2069}\u{61c}", "a b"),
        ("\u{202a}\u{202b}\u{202d}x\u{2067}\u{2068}", "x"),
        // They would hide what Enter does.
        ("run \u{200b}/mod", "run \u{200b}/mod "),
        ("C:\\\u{200b}", "C:\\\u{200b} "),
    ] {
        assert_eq!(cleaned(given).as_deref(), Some(expected), "{given:?}");
    }
    for nothing in [
        "",
        " \t\n",
        "\u{1b}\u{3}",
        "\r",
        "\u{200b}",
        "\u{200e}\n\u{feff}",
        " \u{200d}\u{2060}\u{ad}\u{fe0f} ",
    ] {
        assert_eq!(cleaned(nothing), None, "{nothing:?}");
    }
}

#[test]
fn what_acts_at_once_is_a_command() {
    for command in [
        "/clear",
        "!ls",
        " /clear",
        "\n!ls",
        "/etc/hosts is wrong",
        "exit",
        "quit",
        ":q",
        ":q!",
        ":wq",
        ":wq!",
        " exit\n",
        "\u{200b}/clear",
        "\u{2060}!ls",
        "ex\u{200d}it\u{200b}",
    ] {
        assert!(is_command(command), "{command:?}");
    }
    for text in [
        "exit now",
        "Exit",
        "one\nexit",
        ":x",
        "logout",
        "see /clear",
        "x!",
    ] {
        assert!(!is_command(text), "{text:?}");
    }
}

#[test]
fn only_one_word_is_an_answer() {
    for word in [
        "",
        "sent",
        "SENT\n",
        "sent\nleft\n",
        " sent\n",
        "sent\n\n",
        "no\n",
    ] {
        assert_eq!(Said::parse(word.as_bytes()), None, "{word:?}");
    }
    for word in [
        "sent",
        "put",
        "left",
        "draft",
        "asks",
        "elsewhere",
        "gone",
        "unknown",
        "no-picture",
        "busy",
        "own",
        "cannot",
    ] {
        let said = Said::parse(format!("{word}\n").as_bytes()).unwrap();
        assert_eq!(serde_json::json!(said), word);
    }
}

#[test]
fn a_terminal_gets_one_message_at_a_time() {
    let speaking = Arc::new(Speaking::default());
    let [one, other] = [1, 2].map(|id| TerminalId(Uuid::from_u128(id)));
    let turn = speaking.take(one).unwrap();
    assert!(speaking.take(one).is_none());
    assert!(speaking.take(other).is_some());
    drop(turn);
    assert!(speaking.take(one).is_some());
}

/// A folder with programs in the place of tmux, Claude Code and others. The screen has
/// nothing but the prompt with its frame.
struct Machine(PathBuf);

/// What is typed, and what the prompt looks like.
const TMUX: &str = r#"
shift 2
fires() { [ ! -e "$D/timer" ] || { mv "$D/timer" "$D/timer-fired"; echo open > "$D/input"; }; }
# Each command of an order, in one go, and only what tmux would do.
does() {
    printf '%s\n' "$1" | sed 's/ ; /\n/g' | while read -r name rest; do
        case $name in
run-shell) [ "$rest" = "-b -d 5 -C 'select-pane -e -t %0'" ] && : > "$D/timer" || echo "what is $rest" ;;
select-pane)
    case $rest in
    '-e -t %0') echo open > "$D/input" ;;
    '-d -t %0') echo shut > "$D/input" ;;
    *) echo "what is $rest" ;;
    esac
    ;;
display-message) echo "${rest#-p }" ;;
paste-buffer)
    [ "$(cat "$D/input")" = open ] || continue
    # Of paths, Claude Code makes pictures.
    sed "s|^$D/.*png$|[Image #1]|" "$D/buffer" > "$D/shown"
    [ -e "$D/deaf" ] || { cat "$D/shown" && echo; } >> "$D/prompt"
    [ ! -e "$D/also" ] || cat "$D/also" >> "$D/prompt"
    [ ! -e "$D/late" ] || echo 9999999999 > "$D/clock"
    ;;
send-keys)
    [ "$(cat "$D/input")" = open ] || continue
    [ -e "$D/stays" ] || : > "$D/prompt"
    [ ! -e "$D/ends" ] || touch "$D/gone"
    [ ! -e "$D/answer" ] || cat "$D/answer" >> "$D/above"
    [ ! -e "$D/types-on" ] || echo xx > "$D/prompt"
    ;;
*) echo "what is $name" ;;
        esac
    done
}
case $1 in
load-buffer | paste-buffer | if-shell | select-pane | send-keys)
    echo >> "$D/orders"
    number=$(grep -c '' "$D/orders")
    # The 5 s are over before this one.
    [ "$number" != "$(cat "$D/over-at" 2> /dev/null)" ] || fires
    # The script is not there any more: this one and all after it are never given.
    [ "$number" -lt "$(cat "$D/dies-at" 2> /dev/null || echo 99)" ] || exit 9
    ;;
esac
case $1 in
list-panes) cat "$D/panes" ;;
display-message)
    case "$*" in *pane_current_path*) cat "$D/folder"; exit ;; esac
    [ ! -e "$D/hangs" ] || sleep 10
    rows=$(grep -c '' "$D/prompt")
    [ ! -e "$D/high" ] || rows=$((rows - 1))
    [ -s "$D/prompt" ] && echo "7 $rows" || echo "$(cat "$D/column" 2> /dev/null || echo 2) 1"
    ;;
capture-pane)
    if [ -e "$D/high" ] && [ -s "$D/prompt" ]; then
        # Its first row is above the screen.
        sed 's/^/  /' "$D/prompt"
    else
        [ -e "$D/no-frame" ] || cat "$D/above" 2> /dev/null || echo ──────────
        [ -s "$D/prompt" ] || cat "$D/hint" 2> /dev/null || echo '❯ '
        sed '1s/^/❯ /; 2,$s/^/  /' "$D/prompt"
    fi
    [ -e "$D/more-below" ] && echo '  2. No' || echo ──────────
    # What stands under it changes with what is typed: hints go, or a list comes.
    # Whoever asks for the rows up to the prompt does not get it.
    case "$*" in *' -E '*) exit 0 ;; esac
    if [ -s "$D/prompt" ]; then cat "$D/below-typed" 2> /dev/null; else cat "$D/below" 2> /dev/null; fi
    ;;
if-shell)
    [ "$2 $3 $4" = '-F -t %0' ] || exit 9
    is_so=$(cat "$D/input")
    case $5 in
    '#{pane_input_off}') ;;
    # Without a look, so that a test notices it.
    '') is_so=open ;;
    1) is_so=shut ;;
    *) [ ! -e "$D/moves" ] || is_so=moved ;;
    esac
    if [ "$is_so" = shut ]; then does "$6"; else does "$7"; fi
    ;;
load-buffer) cat > "$D/buffer" ;;
paste-buffer | select-pane | send-keys) does "$*" ;;
has-session) [ ! -e "$D/gone" ] ;;
*) exit 9 ;;
esac
"#;
/// Says one line of `states` each time, and the last one again and again.
const CLAUDE: &str = r#"
state=$(head -n 1 "$D/states")
[ "$(grep -c '' "$D/states")" -lt 2 ] || sed -i 1d "$D/states"
echo "[{\"pid\":1,\"status\":\"other\"},{\"pid\":4242,\"status\":\"$state\"}]"
"#;

impl Machine {
    /// `None` without the programs that the image has.
    fn new(states: &str) -> Option<Machine> {
        if !Path::new("/usr/bin/jq").exists() {
            assert!(std::env::var_os("CI").is_none(), "CI has no jq");
            return None;
        }
        let folder = std::env::temp_dir().join(format!("tcw-message-{}", Uuid::new_v4()));
        fs::create_dir_all(folder.join("bin")).unwrap();
        let machine = Machine(folder);
        for (name, what) in [
            ("tmux", TMUX),
            ("claude", CLAUDE),
            ("jq", "exec /usr/bin/jq \"$@\"\n"),
            (
                "date",
                "cat \"$D/clock\" 2> /dev/null || exec /usr/bin/date \"$@\"\n",
            ),
        ] {
            let path = machine.0.join("bin").join(name);
            // What it was started with, and what everybody could read of it.
            let log = format!("printf '%s|' {name} \"$@\" >> \"$D/calls\"; echo >> \"$D/calls\"");
            let env = "[ -z \"$TRIPLE_C_TEXT$TRIPLE_C_PICTURES\" ] || touch \"$D/passed-on\"";
            fs::write(&path, format!("#!/bin/sh\n{log}\n{env}\n{what}")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        machine.write("panes", "%0 4242 claude claude\n%1 4243 claude bash\n");
        machine.write("states", states);
        machine.write("prompt", "");
        machine.write("input", "open\n");
        let folder = machine.0.join("work/project");
        fs::create_dir_all(&folder).unwrap();
        machine.write("folder", folder.to_str().unwrap());
        Some(machine)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    fn say(&self, text: &str, how: &str) -> String {
        self.say_with("", text, how)
    }

    fn say_with(&self, picture: &str, text: &str, how: &str) -> String {
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let done = Command::new("sh")
            .args(["-c", SCRIPT, "say", "an-id", how])
            .env("PATH", path)
            .env("D", &self.0)
            .env("HOME", self.0.join("home"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("TRIPLE_C_TEXT", text)
            .env("TRIPLE_C_PICTURES", picture)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stderr), "");
        assert!(done.status.success());
        assert!(!self.0.join("passed-on").exists());
        String::from_utf8(done.stdout).unwrap()
    }

    /// The calls of tmux that change something, in their order.
    fn done(&self) -> Vec<String> {
        let calls = self.read("calls");
        let calls = calls.lines().filter_map(|call| call.strip_prefix("tmux|"));
        let calls = calls.map(|call| {
            // What an order that looks first is for.
            let order = [
                ("run-shell", "shut"),
                ("paste-buffer -p -r -d", "paste"),
                ("send-keys -t %0", "press"),
            ];
            let of = |(part, name): &(&str, &str)| call.contains(part).then(|| name.to_string());
            match call.split('|').nth(2).unwrap() {
                "if-shell" => order.iter().find_map(of).unwrap(),
                other => other.to_owned(),
            }
        });
        let looks = [
            "list-panes",
            "display-message",
            "capture-pane",
            "has-session",
        ];
        calls
            .filter(|call| !looks.contains(&call.as_str()))
            .collect()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PUT_IN: [&str; 2] = ["load-buffer", "paste-buffer"];
const SENT: [&str; 3] = ["load-buffer", "paste-buffer", "send-keys"];

#[test]
fn enter_is_pressed_once_and_last() {
    for text in [
        "SECRET words",
        "Schöne Grüße SECRET\n\n  日本語",
        "SECRET \\ \"$(id)\" 'x",
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        assert_eq!(machine.say(text, "send"), "sent\n", "{text}");
        assert_eq!(machine.done(), SENT, "{text}");
        assert_eq!(machine.read("buffer"), text);
        let calls = machine.read("calls");
        assert!(calls.contains("|send-keys|-t|%0|Enter|"), "{calls}");
        // As something that is pasted, or a tab would press a key; and its lines stay lines.
        assert!(calls.contains("|paste-buffer|-p|-r|"), "{calls}");
        // Everybody on the system can read arguments.
        assert!(!calls.contains("SECRET"), "{calls}");
    }
}

#[test]
fn what_is_only_put_in_gets_no_enter() {
    let Some(machine) = Machine::new("busy\n") else {
        return;
    };
    assert_eq!(machine.say("/clear", "put"), "put\n");
    assert_eq!(machine.done(), PUT_IN);
    assert_eq!(machine.read("prompt"), "/clear\n");
}

#[test]
fn nothing_is_done_where_no_message_can_go() {
    for (file, text, states, word) in [
        ("panes", "", "idle\n", "gone\n"),
        ("panes", "%0 4242 claude bash\n", "idle\n", "elsewhere\n"),
        ("panes", "%0 4242 bash claude\n", "idle\n", "elsewhere\n"),
        ("panes", "%0 7 claude claude\n", "idle\n", "unknown\n"),
        ("clock", "", "waiting\n", "asks\n"),
        ("clock", "", "strange\n", "unknown\n"),
        ("prompt", "mine\n", "idle\n", "draft\n"),
        ("no-frame", "", "idle\n", "draft\n"),
        ("more-below", "", "idle\n", "draft\n"),
        // The cursor is not where an empty prompt has it: something is typed that cannot be seen.
        ("column", "5\n", "idle\n", "draft\n"),
        ("above", "  Do you want this?\n", "idle\n", "draft\n"),
        ("hint", "❯ typed\n", "idle\n", "draft\n"),
    ] {
        let Some(machine) = Machine::new(states) else {
            return;
        };
        if file == "clock" {
            machine.write(file, "1000\n");
        } else {
            machine.write(file, text);
        }
        assert_eq!(machine.say("words", "send"), word, "{file} {text}");
        assert_eq!(machine.done(), [""; 0], "{file} {text}");
    }
}

/// Claude Code says it before the text is put in, or only after.
#[test]
fn a_question_that_comes_meanwhile_gets_no_enter() {
    for (states, done) in [
        ("idle\nwaiting\n", &[][..]),
        ("idle\nidle\nwaiting\n", &PUT_IN),
    ] {
        let Some(machine) = Machine::new(states) else {
            return;
        };
        assert_eq!(machine.say("words", "send"), "left\n");
        assert_eq!(machine.done(), done);
    }
}

#[test]
fn what_does_not_look_like_the_message_gets_no_enter() {
    for typed in ["", "other words\n", "日本\n", "words\nand more\n"] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("deaf", "");
        // After the first look, as somebody at another device.
        let tmux = machine.read("bin/tmux");
        machine.write("typed", typed);
        let types = "paste-buffer)\n    cat \"$D/typed\" > \"$D/prompt\"";
        machine.write("bin/tmux", &tmux.replace("paste-buffer)", types));
        assert_eq!(machine.say("words 日本語", "send"), "left\n", "{typed:?}");
        assert_eq!(machine.done(), PUT_IN, "{typed:?}");
    }
}

#[test]
fn enter_does_not_come_late() {
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    machine.write("late", "");
    assert_eq!(machine.say("words", "send"), "left\n");
    assert_eq!(machine.done(), PUT_IN);
}

#[test]
fn a_tmux_that_hangs_gets_no_enter() {
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    let tmux = machine.read("bin/tmux");
    let hangs = "paste-buffer)\n    touch \"$D/hangs\"";
    machine.write("bin/tmux", &tmux.replace("paste-buffer)", hangs));
    let began = std::time::Instant::now();
    assert_eq!(machine.say("words", "send"), "left\n");
    assert_eq!(machine.done(), PUT_IN);
    // `sleep` was to last longer, each time.
    assert!(began.elapsed() < Duration::from_secs(25));
}

#[test]
fn what_enter_did_is_told_as_it_is() {
    for (file, word) in [("stays", "left\n"), ("ends", "gone\n")] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write(file, "");
        assert_eq!(machine.say("words", "send"), word);
        assert_eq!(machine.done(), SENT);
    }
    // It asks something at once: so it has taken the message.
    let Some(machine) = Machine::new("idle\nidle\nidle\nwaiting\n") else {
        return;
    };
    machine.write("stays", "");
    assert_eq!(machine.say("words", "send"), "sent\n");
    assert_eq!(machine.done(), SENT);
}

#[test]
fn a_faint_hint_is_nothing_that_was_typed() {
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    machine.write("hint", "❯ \u{1b}[2mTry this\u{1b}[0m\n");
    assert_eq!(machine.say("words", "send"), "sent\n");
    assert_eq!(machine.done(), SENT);
}

/// The first rows of a high prompt are not on the screen.
#[test]
fn the_end_of_a_high_prompt_has_to_be_the_end_of_the_message() {
    let text = "one\ntwo\nthree";
    for (also, word, done) in [
        (None, "sent\n", &SENT[..]),
        (Some("mine\n"), "left\n", &PUT_IN),
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("high", "");
        if let Some(also) = also {
            machine.write("also", also);
        }
        assert_eq!(machine.say(text, "send"), word, "{also:?}");
        assert_eq!(machine.done(), done, "{also:?}");
    }
}

/// The text comes only after them, and only if there is nothing else.
#[test]
fn pictures_have_to_stand_in_the_prompt_alone() {
    for (also, word, done) in [
        (None, "sent\n", &SENT[..]),
        (Some("mine\n"), "left\n", &PUT_IN),
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("one.png", "");
        if let Some(also) = also {
            machine.write("also", also);
        }
        let picture = machine.0.join("one.png");
        let said = machine.say_with(picture.to_str().unwrap(), "", "send");
        assert_eq!(said, word, "{also:?}");
        assert_eq!(machine.done(), done, "{also:?}");
    }
}

const SHUT: [&str; 4] = ["shut", "load-buffer", "paste", "press"];
/// Everybody is let in again, and nothing is pressed.
const LEFT: [&str; 4] = ["shut", "load-buffer", "paste", "select-pane"];

/// For a call. Whatever is given, it is this one command.
#[test]
fn a_call_presses_enter_for_its_own_command_alone() {
    for given in ["", "/voice call", "/clear", "rm -r x"] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write(
            "below",
            "  manual mode on \u{b7} ? for shortcuts    medium\n",
        );
        machine.write("below-typed", "  manual mode on       medium\n");
        assert_eq!(
            machine.say_with("/x.png", given, "call"),
            "sent\n",
            "{given}"
        );
        assert_eq!(machine.done(), SHUT, "{given}");
        assert_eq!(machine.read("buffer"), "/voice call");
        assert_eq!(machine.read("input"), "open\n");
        let calls = machine.read("calls");
        // tmux looks once more, and presses in the same moment.
        for part in [
            "#{&&:#{pane_input_off},#{==:#{cursor_x}.#{cursor_y},7.1}}",
            "|select-pane -e -t %0 ; send-keys -t %0 Enter ; display-message -p pressed|",
        ] {
            assert!(calls.contains(part), "{calls}");
        }
    }
}

#[test]
fn nothing_is_typed_for_a_call_where_claude_does_not_wait_at_an_empty_prompt() {
    for (file, text, states, word) in [
        ("panes", "", "idle\n", "gone\n"),
        ("panes", "%0 4242 claude bash\n", "idle\n", "elsewhere\n"),
        ("panes", "%0 7 claude claude\n", "idle\n", "unknown\n"),
        ("none", "", "waiting\n", "asks\n"),
        ("none", "", "strange\n", "unknown\n"),
        ("prompt", "mine\n", "idle\n", "draft\n"),
        ("prompt", "/voice call\n", "idle\n", "draft\n"),
        ("prompt", "mine\n", "busy\n", "draft\n"),
        ("no-frame", "", "idle\n", "draft\n"),
        ("more-below", "", "idle\n", "draft\n"),
        ("hint", "! \n", "idle\n", "draft\n"),
    ] {
        let Some(machine) = Machine::new(states) else {
            return;
        };
        machine.write(file, text);
        assert_eq!(machine.say("", "call"), word, "{file} {text} {states}");
        assert_eq!(machine.done(), [""; 0], "{file} {text} {states}");
    }
}

/// Changes what the stand-in for tmux does at one of its orders.
fn at(machine: &Machine, order: &str, also: &str) {
    let tmux = machine.read("bin/tmux");
    assert_eq!(tmux.matches(&format!("\n{order})")).count(), 1, "{order}");
    let changed = tmux.replace(&format!("\n{order})"), &format!("\n{order})\n{also}\n"));
    machine.write("bin/tmux", &changed);
}

#[test]
fn what_somebody_types_at_the_same_time_is_never_sent_with_a_call() {
    // Before the prompt is shut, and nothing is put in then.
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    at(&machine, "run-shell", "echo mine > \"$D/prompt\"");
    assert_eq!(machine.say("", "call"), "draft\n");
    assert_eq!(machine.done(), ["shut", "select-pane"]);
    assert_eq!(machine.read("prompt"), "mine\n");
    assert_eq!(machine.read("input"), "open\n");
    // On its way since before, and drawn together with the command.
    for typed in [
        "x/voice call\n",
        "/voice callx\n",
        "/voice call\nx\n",
        "/voice  call\n",
        "",
    ] {
        let machine = Machine::new("idle\n").unwrap();
        machine.write("typed", typed);
        machine.write("deaf", "");
        at(&machine, "paste-buffer", "cat \"$D/typed\" > \"$D/prompt\"");
        assert_eq!(machine.say("", "call"), "left\n", "{typed:?}");
        assert_eq!(machine.done(), LEFT, "{typed:?}");
        assert_eq!(machine.read("input"), "open\n", "{typed:?}");
    }
    // tmux finds it open again, or the cursor elsewhere, in the moment before Enter.
    let machine = Machine::new("idle\n").unwrap();
    machine.write("moves", "");
    assert_eq!(machine.say("", "call"), "put\n");
    assert_eq!(machine.done(), SHUT);
    assert_eq!(machine.read("prompt"), "/voice call\n");
    // After Enter it is theirs, and the command was sent.
    let machine = Machine::new("idle\n").unwrap();
    machine.write("types-on", "");
    assert_eq!(machine.say("", "call"), "sent\n");
    assert_eq!(machine.read("prompt"), "xx\n");
}

/// Enter could take another command from a list, whatever a list looks like.
#[test]
fn a_call_gets_no_enter_if_anything_new_comes_up_with_it() {
    let below = "  manual mode on \u{b7} ? for shortcuts    medium\n";
    for new in [
        "  /voice call    Talk with Claude\n",
        "  manual mode on    medium    medium\n",
        "  manual mode on \u{b7} [hold|tap|off]\n",
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("below", below);
        machine.write("below-typed", new);
        assert_eq!(machine.say("", "call"), "left\n", "{new}");
        assert_eq!(machine.done(), LEFT, "{new}");
        assert_eq!(machine.read("input"), "open\n", "{new}");
    }
}

/// While it works, Enter would put the command behind that, and a question can come.
#[test]
fn a_call_gets_no_enter_unless_claude_waits_for_nothing_but_words() {
    for (states, word) in [
        ("busy\n", "busy\n"),
        ("idle\nbusy\n", "busy\n"),
        ("idle\nwaiting\n", "left\n"),
        ("idle\nnone\n", "left\n"),
    ] {
        let Some(machine) = Machine::new(states) else {
            return;
        };
        assert_eq!(machine.say("", "call"), word, "{states}");
        assert_eq!(machine.done(), LEFT, "{states}");
        assert_eq!(machine.read("prompt"), "/voice call\n", "{states}");
        assert_eq!(machine.read("input"), "open\n", "{states}");
    }
}

#[test]
fn enter_for_a_call_does_not_come_late() {
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    machine.write("late", "");
    assert_eq!(machine.say("", "call"), "left\n");
    assert_eq!(machine.done(), LEFT);
}

#[test]
fn claude_says_itself_that_it_cannot_call() {
    let frame = "──────────\n";
    for (before, answer, word) in [
        (
            "",
            "\u{2237} /voice needs a Claude\n  subscription. This\n",
            "cannot\n",
        ),
        (
            "",
            "\u{2237} /voice isn't available with Amazon Bedrock.\n",
            "cannot\n",
        ),
        (
            "",
            "  uses X.\n\u{2237} Args from /voice: call\n",
            "cannot\n",
        ),
        (
            "",
            "  \u{23bf}  Unknown mode: \"call\". Use hold, tap, or off.\n",
            "cannot\n",
        ),
        // Something else, and what it had said before this call.
        (
            "",
            "\u{25cf} The docs say: /voice needs a subscription.\n",
            "sent\n",
        ),
        (
            "\u{2237} /voice needs a Claude\n",
            "\u{2237} Hello\n",
            "sent\n",
        ),
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("above", &format!("{before}{frame}"));
        machine.write("answer", &format!("{answer}{frame}"));
        // The prompt is further down then.
        let tmux = machine.read("bin/tmux").replace(
            "[ -s \"$D/prompt\" ] && echo \"7 $rows\" || echo \"$(cat \"$D/column\" 2> /dev/null || echo 2) 1\"",
            "above=$(grep -c '' \"$D/above\"); [ -s \"$D/prompt\" ] && echo \"7 $above\" || echo \"2 $above\"",
        );
        assert!(tmux.contains("above=$("));
        machine.write("bin/tmux", &tmux);
        assert_eq!(machine.say("", "call"), word, "{before}{answer}");
        assert_eq!(machine.done(), SHUT);
    }
}

/// Nobody can work in a terminal that stays shut. So tmux has to have the order to open it
/// whenever it is, wherever the script ends, and however long it took until there.
#[test]
fn a_terminal_never_stays_shut() {
    for over in 1..=5 {
        for dies in 1..=6 {
            let Some(machine) = Machine::new("idle\n") else {
                return;
            };
            machine.write("over-at", &over.to_string());
            machine.write("dies-at", &dies.to_string());
            let said = machine.say("", "call");
            let about = format!("over before {over}, gone at {dies}: {said}");
            let is_shut = machine.read("input") == "shut\n";
            assert!(!is_shut || machine.0.join("timer").exists(), "{about}");
            // Not one that lived until the end, either.
            assert!(!is_shut || dies < 5, "{about}");
            if dies < 5 {
                continue;
            }
            // Nothing is put in, or it stands there and nobody pressed Enter.
            let (word, prompt) = match over {
                2 | 3 => ("left\n", ""),
                4 => ("put\n", "/voice call\n"),
                _ => ("sent\n", ""),
            };
            assert_eq!(
                (said.as_str(), machine.read("prompt").as_str()),
                (word, prompt),
                "{about}"
            );
        }
    }
}

/// Somebody can have done that on purpose, or it is that of another call.
#[test]
fn a_terminal_that_is_shut_already_is_left_so() {
    let Some(machine) = Machine::new("idle\n") else {
        return;
    };
    machine.write("input", "shut\n");
    assert_eq!(machine.say("", "call"), "unknown\n");
    assert_eq!(machine.done(), ["shut"]);
    assert_eq!(machine.read("input"), "shut\n");
    assert!(!machine.0.join("timer").exists());
}

/// It would get the text of the call, and a project can bring one along.
#[test]
fn a_command_of_that_name_does_not_get_the_call() {
    let skill = |name| format!("---\ndescription: x\nname: {name}\n---\nDo it.\n");
    for (path, text, word) in [
        (
            "work/project/.claude/commands/voice.md",
            "x".into(),
            "own\n",
        ),
        ("work/.claude/commands/voice.md", "x".into(), "own\n"),
        ("home/.claude/commands/voice.md", "x".into(), "own\n"),
        (
            "work/project/.claude/skills/voice/SKILL.md",
            "x".into(),
            "own\n",
        ),
        (
            "work/project/.claude/skills/other/SKILL.md",
            skill("voice"),
            "own\n",
        ),
        (
            "home/.claude/skills/other/SKILL.md",
            skill("\"voice\""),
            "own\n",
        ),
        (
            "work/project/.claude/skills/other/SKILL.md",
            skill("voices"),
            "sent\n",
        ),
        (
            "work/project/.claude/commands/other.md",
            "x".into(),
            "sent\n",
        ),
        ("work/else/.claude/commands/voice.md", "x".into(), "sent\n"),
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        let file = machine.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
        assert_eq!(machine.say("", "call"), word, "{path}");
        assert_eq!(machine.done().is_empty(), word == "own\n", "{path}");
    }
    // As YAML can have the name, and names that are others.
    for (named, word) in [
        ("name: voice # a remark", "own\n"),
        ("name:   'voice'\t# a remark", "own\n"),
        ("\"name\" : voice  ", "own\n"),
        ("  name: voice\r", "own\n"),
        ("name:\n  voice", "own\n"),
        ("name: >-\n  voice", "own\n"),
        ("{name: voice, description: x}", "own\n"),
        ("name: voice#1", "sent\n"),
        ("name: my voice", "sent\n"),
        ("nickname: voice", "sent\n"),
        ("description: say its name: voice", "sent\n"),
    ] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        let folder = machine.0.join("work/project/.claude/skills/other");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("SKILL.md"), format!("---\n{named}\n---\nx\n")).unwrap();
        assert_eq!(machine.say("", "call"), word, "{named:?}");
    }
    // Nobody knows where to look.
    for folder in ["", "project"] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        machine.write("folder", folder);
        assert_eq!(machine.say("", "call"), "unknown\n");
        assert_eq!(machine.done(), [""; 0]);
    }
}

/// Only a look that has seen all of them can say that there is none.
#[test]
fn a_look_for_that_command_that_fails_does_not_make_the_call() {
    for (what, word) in [("slow", "own\n"), ("fault", "own\n"), ("nowhere", "sent\n")] {
        let Some(machine) = Machine::new("idle\n") else {
            return;
        };
        let skills = machine.0.join("work/project/.claude/skills");
        for name in ["one", "other"] {
            fs::create_dir_all(skills.join(name)).unwrap();
        }
        fs::write(skills.join("one/SKILL.md"), "name: one\n").unwrap();
        let other = skills.join("other/SKILL.md");
        match what {
            // As a folder of the network that does not answer.
            "slow" => {
                let made = std::process::Command::new("mkfifo").arg(&other).status();
                assert!(made.unwrap().success());
            }
            "fault" => fs::create_dir(&other).unwrap(),
            _ => std::os::unix::fs::symlink("nothing", &other).unwrap(),
        }
        assert_eq!(machine.say("", "call"), word, "{what}");
        assert_eq!(machine.done().is_empty(), word == "own\n", "{what}");
    }
}
