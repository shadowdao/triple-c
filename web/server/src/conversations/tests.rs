use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use super::*;

/// A home of Claude Code, and a workspace.
struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Home {
        let home = Home(tempfile::tempdir().unwrap());
        for folder in [
            "claude/projects",
            "claude/sessions",
            "workspace/app",
            "elsewhere",
        ] {
            fs::create_dir_all(home.at(folder)).unwrap();
        }
        home
    }

    /// Where links lead to nowhere else: the script follows them.
    fn at(&self, path: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(path)
    }

    fn folder(&self, path: &str) -> String {
        self.at(path).to_str().unwrap().into()
    }

    /// A conversation that was begun in `folder`, with these lines, which are as old.
    fn add(&self, n: u128, folder: &str, lines: &[Value], days: u64) -> PathBuf {
        let lines: String = lines.iter().map(|line| format!("{line}\n")).collect();
        self.write(n, &named(folder), lines.as_bytes(), days)
    }

    fn write(&self, n: u128, project: &str, bytes: &[u8], days: u64) -> PathBuf {
        let project = self.at("claude/projects").join(project);
        fs::create_dir_all(&project).unwrap();
        let path = project.join(format!("{}.jsonl", Uuid::from_u128(n)));
        fs::write(&path, bytes).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        let then = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        file.set_modified(then).unwrap();
        path
    }

    fn run(&self, what: &[&str]) -> (Vec<u8>, bool) {
        let roots = r#"("/workspace", "/home/claude")"#;
        assert!(SCRIPT.contains(roots));
        let ours = format!("({:?},)", self.folder("workspace"));
        let done = Command::new("/usr/bin/python3")
            .args(["-I", "-c", &SCRIPT.replace(roots, &ours)])
            .args(what)
            .env("CLAUDE_CONFIG_DIR", self.at("claude"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stderr), "");
        (done.stdout, done.status.success())
    }

    fn list(&self) -> Value {
        serde_json::from_slice(&self.run(&["list"]).0).unwrap()
    }

    fn titles(&self) -> Vec<Value> {
        let listed = self.list();
        let all = listed["conversations"].as_array().unwrap();
        all.iter().map(|one| one["title"].clone()).collect()
    }
}

/// As Claude Code calls it.
fn named(folder: &str) -> String {
    let is_kept = |c: char| c.is_ascii_alphanumeric();
    folder
        .chars()
        .map(|c| if is_kept(c) { c } else { '-' })
        .collect()
}

fn says(text: &str, folder: &str) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": text }, "cwd": folder,
            "entrypoint": "cli" })
}

#[test]
fn a_conversation_has_the_name_that_a_person_gave_it_or_how_it_begins() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let adds = |mut line: Value, name: &str, value: Value| {
        line[name] = value;
        line
    };
    let begins = says("Fix\n the \u{1b}[1m login", &app);
    let by_claude = json!({ "type": "ai-title", "aiTitle": "Login repair" });
    let by_person = json!({ "type": "custom-title", "customTitle": "My login" });
    for (n, lines) in [
        // What Claude Code writes itself is no word of a person.
        vec![
            adds(says("meta", &app), "isMeta", json!(true)),
            adds(says("helper", &app), "isSidechain", json!(true)),
            says("<command-name>/clear</command-name>", &app),
            says("<local-command-stdout></local-command-stdout>", &app),
            begins.clone(),
            says("second", &app),
        ],
        vec![begins.clone(), by_claude.clone()],
        vec![by_person.clone(), begins, by_claude],
        // In parts, as with a picture.
        vec![json!({ "type": "user", "cwd": app, "message": { "content":
            [{ "type": "image" }, { "type": "text", "text": "What is this?" }] } })],
        // Only opened.
        vec![json!({ "type": "mode", "mode": "normal" })],
    ]
    .into_iter()
    .enumerate()
    {
        home.add(n as u128, &app, &lines, n as u64);
    }
    let expected = [
        "Fix the \u{1b}[1m login",
        "Login repair",
        "My login",
        "What is this?",
    ];
    assert_eq!(home.titles(), expected);

    // The name can also be in a file beside it.
    let beside = home.at(&format!(
        "claude/projects/{}/{}",
        named(&app),
        Uuid::from_u128(1)
    ));
    fs::create_dir_all(&beside).unwrap();
    fs::write(
        beside.join("custom-title.json"),
        r#"{"customTitle":"Beside"}"#,
    )
    .unwrap();
    assert_eq!(home.titles()[1], "Beside");
}

#[test]
fn those_of_scheduled_tasks_and_of_other_programs_are_left_out() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let by = |way: &str| {
        let mut line = says(way, &app);
        line["entrypoint"] = way.into();
        line
    };
    home.add(1, &app, &[by("sdk-cli"), by("sdk-cli")], 1);
    home.add(2, &app, &[by("sdk-py")], 1);
    // A person has gone on with it.
    home.add(3, &app, &[by("sdk-cli"), by("cli")], 2);
    home.add(4, &app, &[by("claude-vscode")], 3);
    // However many newer ones there are.
    for n in 10..700 {
        home.add(n, &app, &[by("sdk-cli")], 0);
    }
    assert_eq!(home.titles(), ["sdk-cli", "claude-vscode"]);
    let found = home.run(&["find", &Uuid::from_u128(1).to_string()]).0;
    assert!(read(&found, Utc::now()).unwrap().conversations.is_empty());
}

#[test]
fn the_newest_come_first_by_what_is_in_them() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    // One that was copied here has a newer file than what is in it.
    let mut old = says("copied", &app);
    let then = Utc::now() - TimeDelta::days(9);
    old["timestamp"] = then
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        .into();
    home.add(1, &app, &[old], 0);
    home.add(2, &app, &[says("older", &app)], 5);
    home.add(3, &app, &[says("newer", &app)], 2);
    // A clock that was wrong.
    let mut later = says("later", &app);
    later["timestamp"] = "2099-01-01T00:00:00.000Z".into();
    home.add(4, &app, &[later], 7);
    assert_eq!(home.titles(), ["later", "newer", "older", "copied"]);
    let ago = home.list()["conversations"][3]["ago"].as_i64().unwrap();
    assert!((ago - 9 * 24 * 3600).abs() < 60, "{ago}");
}

/// One odd line does not hide all the others.
#[test]
fn a_date_that_cannot_be_is_no_harm_to_the_list() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    for (n, at) in [(1, "0001-01-02T00:00:00Z"), (2, "9999-01-01T00:00:00Z")] {
        let mut line = says("dated", &app);
        line["timestamp"] = json!(at);
        home.add(n, &app, &[line], 0);
    }
    let found = read(&home.run(&["list"]).0, Utc::now()).unwrap();
    assert_eq!(found.conversations.len(), 2);
}

#[test]
fn the_folder_is_the_one_in_which_it_was_begun() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let gone = home.folder("workspace/gone_é");
    let elsewhere = home.folder("elsewhere");
    let link = home.folder("workspace/link");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let up = format!("{}/../elsewhere", home.folder("workspace"));
    let long = format!("{}/{}", home.folder("workspace"), "x".repeat(230));
    fs::create_dir(&long).unwrap();
    let cut = format!("{}-uik8wr", &named(&long)[..200]);
    let heart = home.folder("workspace/\u{2764}\u{fe0f} app");
    fs::create_dir(&heart).unwrap();
    // A byte that is no text: what is said of it would be the name of another folder.
    let byte = std::ffi::OsString::from_vec(b"workspace/\xff".to_vec());
    fs::create_dir(home.at("").join(byte)).unwrap();
    for (n, folder) in [&app, &gone, &elsewhere, &link, &up]
        .into_iter()
        .enumerate()
    {
        // It was somewhere else before and after.
        let lines = ["/tmp", folder, "/"].map(|folder| says("x", folder));
        home.add(n as u128, folder, &lines, n as u64);
    }
    let lines = ["/tmp", &long].map(|folder| format!("{}\n", says("x", folder)));
    home.write(5, &cut, lines.concat().as_bytes(), 5);
    home.add(6, "/nowhere", &[says("x", "relative")], 6);
    home.add(7, &heart, &[says("x", &heart)], 7);
    let odd = says("x", &home.folder("workspace/BYTE")).to_string();
    let odd = odd.replace("BYTE", "\\udcff");
    home.write(8, "odd", odd.as_bytes(), 8);

    let listed = home.list();
    let folders: Vec<_> = listed["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (one["folder"].clone(), one["folder_is"].clone()))
        .collect();
    let expected = [
        (json!(app), json!("there")),
        (json!(gone), json!("gone")),
        (json!(elsewhere), json!("unusable")),
        (json!(link), json!("unusable")),
        (json!(up), json!("unusable")),
        (json!(long), json!("there")),
        (json!(null), json!("unusable")),
        (json!(heart), json!("there")),
        (json!(null), json!("unusable")),
    ];
    assert_eq!(folders, expected);
}

#[test]
fn a_long_one_is_read_at_both_ends_only() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let path = home.add(1, &app, &[says("begins", &app)], 0);
    // As large as they get, and with a line in the middle that is no JSON at all.
    let mut file = fs::File::options().append(true).open(&path).unwrap();
    use std::io::{Seek, SeekFrom, Write};
    file.write_all(&[b'x'; 200 * 1024]).unwrap();
    let title = json!({ "type": "ai-title", "aiTitle": "In the middle" });
    file.write_all(format!("\n{title}\n").as_bytes()).unwrap();
    file.set_len(700 * 1024 * 1024).unwrap();
    file.seek(SeekFrom::End(0)).unwrap();
    let last = json!({ "type": "last-prompt", "lastPrompt": "ends" });
    file.write_all(format!("\n{last}\n").as_bytes()).unwrap();

    let begun = Instant::now();
    assert_eq!(home.titles(), ["begins"]);
    assert!(begun.elapsed() < Duration::from_secs(20));
    // Nothing at its ends says what it is about.
    let mut lines = vec![b'x'; 300 * 1024];
    lines.push(b'\n');
    home.write(2, &named(&app), &lines, 1);
    assert_eq!(home.titles(), [json!("begins"), json!(null)]);
}

#[test]
fn what_is_no_conversation_does_no_harm() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let project = home.at("claude/projects").join(named(&app));
    home.add(1, &app, &[says("good", &app)], 0);
    home.write(2, &named(&app), b"", 0);
    home.write(
        3,
        &named(&app),
        b"\xff\xfe{[\n[1]\n{\"type\":\"user\",\"message\":7}\n",
        0,
    );
    home.write(4, &named(&app), &[b'['; 60 * 1024], 0);
    let odd = json!({ "type": "user", "message": { "content": [7, { "type": "text", "text": 7 }] },
                      "cwd": 7, "entrypoint": [], "timestamp": {}, "aiTitle": {} });
    home.add(5, &app, &[odd], 0);
    // Half of a character, which is no UTF-8.
    let half = br#"{"type":"user","message":{"content":"half \ud83d"},"cwd":"/\ud83d"}"#;
    home.write(6, &named(&app), half, 1);
    let of = |n: u128| project.join(format!("{}.jsonl", Uuid::from_u128(n)));
    std::os::unix::fs::symlink(of(1), of(7)).unwrap();
    // It would wait for ever for somebody who writes.
    let made = Command::new("mkfifo").arg(of(8)).status().unwrap();
    assert!(made.success());
    fs::create_dir(of(9)).unwrap();
    fs::write(project.join("notes.jsonl"), "{}").unwrap();
    assert_eq!(home.titles(), ["good", "half ?"]);

    // None at all.
    let empty = Home::new();
    fs::remove_dir(empty.at("claude/projects")).unwrap();
    assert_eq!(
        empty.list(),
        json!({ "conversations": [], "are_all": true })
    );
}

#[test]
fn there_are_no_more_than_can_be_shown() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    for n in 0..70 {
        home.add(n, &app, &[says(&n.to_string(), &app)], n as u64);
    }
    let listed = home.list();
    assert_eq!(listed["are_all"], false);
    let expected: Vec<Value> = (0..50).map(|n| n.to_string().into()).collect();
    assert_eq!(home.titles(), expected);

    // However long all of it is, the answer fits, and is whole.
    let long = format!("/{}", "é".repeat(900));
    for n in 0..50 {
        home.write(
            n,
            "long",
            format!("{}\n", says(&"語".repeat(900), &long)).as_bytes(),
            0,
        );
    }
    let (said, _) = home.run(&["list"]);
    assert!(said.len() < MAX_OUTPUT, "{}", said.len());
    let said = read(&said, Utc::now()).unwrap();
    assert!(!said.are_all && said.conversations.len() > 10);
}

/// Ends with its test.
struct Running(std::process::Child);

impl Running {
    /// A program that looks like this, in this tmux.
    fn new(words: &[&str], tmux: &str) -> Running {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/bash");
        command.arg0(words[0]).args(["-c", "read; true"]);
        command.args(&words[1..]).env("TMUX", tmux);
        let command = command.stdin(std::process::Stdio::piped());
        let running = Running(command.spawn().unwrap());
        // Before that it still looks like this test.
        let line = format!("/proc/{}/cmdline", running.0.id());
        let begun = Instant::now();
        while !fs::read_to_string(&line).unwrap().starts_with(words[0]) {
            assert!(begun.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn it_is_told_where_a_conversation_is_open() {
    let home = Home::new();
    let app = home.folder("workspace/app");
    let ids: Vec<String> = (0..7).map(|_| Uuid::new_v4().to_string()).collect();
    for (n, id) in ids.iter().enumerate() {
        let id = Uuid::parse_str(id).unwrap().as_u128();
        home.add(id, &app, &[says(&n.to_string(), &app)], n as u64);
    }
    let terminal = Uuid::new_v4().to_string();
    let ours = format!("/tmp/tmux-1000/triple-c-{terminal},7,0");
    let session = |process: &Running, id: &str, started: Option<&str>| {
        let pid = process.0.id();
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let started = started.unwrap_or_else(|| {
            let after = stat.rsplit_once(')').unwrap().1;
            after.split_whitespace().nth(19).unwrap()
        });
        let says = json!({ "pid": pid, "sessionId": id, "procStart": started });
        let path = home.at("claude/sessions").join(format!("{pid}.json"));
        fs::write(path, says.to_string()).unwrap();
    };
    // Claude Code says so itself, also if it was started with another one.
    let first = Running::new(&["claude", "--resume", &ids[6]], &ours);
    session(&first, &ids[0], None);
    // In an editor.
    let second = Running::new(&["claude"], "");
    session(&second, &ids[1], None);
    // Its update goes on, and nothing is said yet.
    let _third = Running::new(&["bash", "/workspace/", "--resume", &ids[2]], &ours);
    // The number of a process that has ended is another's now.
    let fourth = Running::new(&["claude"], &ours);
    session(&fourth, &ids[3], Some("1"));
    // Others may have the same words, such as the tmux of a terminal.
    let _fifth = Running::new(&["tmux", "--resume", &ids[4]], "");
    // In a tmux of somebody's own.
    let sixth = Running::new(&["claude"], "/tmp/tmux-1000/default,7,0");
    session(&sixth, &ids[5], None);

    let listed = home.list();
    let open = (0..7).map(|n| listed["conversations"][n]["open"].clone());
    let ours = json!({ "terminal": terminal });
    let other = json!({ "terminal": null });
    let none = Value::Null;
    let expected = [&ours, &other, &ours, &none, &none, &other, &none].map(Value::clone);
    assert_eq!(open.collect::<Vec<_>>(), expected);
    // And of one that is asked for.
    let (found, _) = home.run(&["find", &ids[2]]);
    let found = read(&found, Utc::now()).unwrap().conversations;
    assert_eq!(found.len(), 1);
    assert!(found[0].open.is_some() && found[0].id.to_string() == ids[2]);
}

#[test]
fn only_an_id_is_looked_for() {
    let home = Home::new();
    home.add(1, "/workspace", &[says("x", "/workspace")], 0);
    for odd in [".*", "../x", "", "00000000-0000-0000-0000-000000000001|x"] {
        let (said, is_well) = home.run(&["find", odd]);
        assert!(!is_well && said.is_empty(), "{odd}");
    }
    let (said, _) = home.run(&["find", &Uuid::from_u128(2).to_string()]);
    assert!(read(&said, Utc::now()).unwrap().conversations.is_empty());
}

fn said(change: impl FnOnce(&mut Value)) -> Option<Conversation> {
    let mut one = json!({ "id": Uuid::from_u128(1), "title": "x", "folder": "/workspace/app",
                          "folder_is": "there", "ago": 60 });
    change(&mut one);
    let said = json!({ "conversations": [one], "are_all": true });
    let read = read(said.to_string().as_bytes(), Utc::now())?;
    read.conversations.into_iter().next()
}

/// Whoever owns the system can put anything in the place of the script.
#[test]
fn what_a_system_says_is_checked() {
    for (title, expected) in [
        (" a\u{1b}[2J\u{202e}\r\nb ", Some("a[2Jb")),
        ("\u{7}\u{200b}", None),
        ("<b>é</b>", Some("<b>é</b>")),
    ] {
        let one = said(|one| one["title"] = title.into()).unwrap();
        assert_eq!(one.title.as_deref(), expected);
    }
    let long = said(|one| one["title"] = "é".repeat(300).into()).unwrap();
    assert_eq!(long.title.unwrap().chars().count(), MAX_TITLE);
    for id in [
        "",
        "x",
        "$(id)",
        "00000000000000000000000000000001",
        "--help",
    ] {
        assert!(said(|one| one["id"] = id.into()).is_none(), "{id}");
    }
    let upper = Uuid::from_u128(0xabc).to_string().to_uppercase();
    assert!(said(|one| one["id"] = upper.into()).is_none());
    assert!(said(|one| one["ago"] = (-1).into()).is_none());
    let open = said(|one| one["open"] = json!({ "terminal": "$(id)" })).unwrap();
    assert!(open.open.unwrap().terminal.is_none());

    let one = json!({ "id": Uuid::nil(), "folder_is": "gone", "ago": u32::MAX });
    let many = json!({ "conversations": vec![one; 60], "are_all": true });
    let many = read(many.to_string().as_bytes(), Utc::now()).unwrap();
    assert!(many.conversations.len() == MOST && !many.are_all);
    assert!(read(b"[]", Utc::now()).is_none() && read(b"", Utc::now()).is_none());
}

#[test]
fn it_goes_on_in_its_folder_only_if_that_is_one_of_the_users() {
    let goes_on = |folder: &str, is: &str| {
        let one = said(|one| {
            one["folder"] = folder.into();
            one["folder_is"] = is.into();
        });
        let one = one.unwrap();
        (one.to_continue().folder, one.folder_is, one.folder)
    };
    for good in [
        "/workspace",
        "/workspace/a b;$(id)'\"",
        "/home/claude",
        "/home/claude/x",
    ] {
        let expected = (good.into(), Folder::There, Some(good.into()));
        assert_eq!(goes_on(good, "there"), expected);
    }
    // It is shown without what nobody sees, and used as it is.
    for (real, shown) in [
        ("/workspace/\u{2764}\u{fe0f} app", "/workspace/\u{2764} app"),
        ("/workspace/a\u{202e}b", "/workspace/ab"),
    ] {
        let expected = (real.into(), Folder::There, Some(shown.into()));
        assert_eq!(goes_on(real, "there"), expected);
    }
    let long = format!("/workspace/{}", "x".repeat(1100));
    for (bad, shown) in [
        ("/etc", Some("/etc")),
        ("/", Some("/")),
        ("", None),
        ("workspace/app", Some("workspace/app")),
        ("/workspaces/app", Some("/workspaces/app")),
        ("/home/claude2", Some("/home/claude2")),
        ("/workspace/../etc", Some("/workspace/../etc")),
        ("/workspace/a\nb", Some("/workspace/ab")),
        (&long, None),
    ] {
        // It is there, and nobody says that it is not.
        let expected = (
            "/workspace".into(),
            Folder::Unusable,
            shown.map(String::from),
        );
        assert_eq!(goes_on(bad, "there"), expected, "{bad:?}");
    }
    for (is, expected) in [("gone", Folder::Gone), ("unusable", Folder::Unusable)] {
        let (folder, is, _) = goes_on("/workspace/x", is);
        assert_eq!((&folder[..], is), ("/workspace", expected));
    }
}
