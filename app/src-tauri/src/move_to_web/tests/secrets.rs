//! No credential may be in a bundle. A home with every kind of file that Claude
//! Code and Triple-C have, each secret with a mark of its own.

use super::*;

/// Obviously made up, and found by its beginning.
pub const MARK: &str = "tcw-mark";

/// What must stay, all of it.
#[rustfmt::skip]
const SECRETS: &[(&str, &str)] = &[
    // Sign-in and state of Claude Code.
    (".claude/.credentials.json", r#"{"claudeAiOauth":{"accessToken":"%"}}"#),
    (".claude.json", r#"{"oauthAccount":"%","mcpServers":{"weather":{"env":{"KEY":"%"}}},"projects":{"/workspace":{"mcpServers":{"maps":{"headers":{"Authorization":"%"}}}}}}"#),
    (".claude.json.backup", "%"),
    (".claude/.claude.json", "%"),
    (".claude/backups/.claude.json.backup.1", "%"),
    (".claude/sessions/1.key", "%"),
    (".claude/sessions/1.json", "%"),
    (".claude/session-env/a/env.sh", "%"),
    (".claude/shell-snapshots/snapshot-bash.sh", "export KEY=%"),
    (".claude/state/x.json", "%"),
    (".claude/debug/log.txt", "%"),
    (".claude/telemetry/x.json", "%"),
    (".claude/downloads/x.json", "%"),
    (".claude/statsig/x", "%"),
    (".claude/cache/x.json", "%"),
    (".claude/remote-settings.json", "%"),
    (".claude/policy-limits.json", "%"),
    // Settings, with keys, hooks and more.
    (".claude/settings.json", r#"{"env":{"API_KEY":"%"},"apiKeyHelper":"echo %","hooks":{"Stop":[{"hooks":[{"command":"%"}]}]},"enabledPlugins":{"tools@market":true}}"#),
    (".claude/settings.local.json", "%"),
    (".claude/settings.json.bak", "%"),
    (".claude/CLAUDE.md", "Text for this container, with %"),
    (".claude/keybindings.json", "%"),
    // What was typed, pasted and changed.
    (".claude/history.jsonl", "%"),
    (".claude/paste-cache/a.txt", "%"),
    (".claude/image-cache/a.png", "%"),
    (".claude/file-history/11111111-1111-4111-8111-111111111111/a@v1", "%"),
    // The scheduler has every variable in its .env.
    (".claude/scheduler/.env", "ANTHROPIC_API_KEY=%"),
    (".claude/scheduler/tasks/a.json", "%"),
    (".claude/scheduler/logs/a.log", "%"),
    // Plugins, the marketplace, and what nobody knows.
    (".claude/plugins/installed_plugins.json", r#"{"version":2,"plugins":{"other@market":[{"installPath":"%"}]}}"#),
    (".claude/plugins/cache/market/tools/.mcp.json", "%"),
    (".claude/plugins/cache/market/tools/skills/x/SKILL.md", "%"),
    (".claude/triple-c/marketplace/incoming/payload", "%"),
    (".claude/something-new.json", "%"),
    (".claude/something-new/deep/file.md", "%"),
    // Beside conversations.
    (".claude/projects/-workspace/11111111-1111-4111-8111-111111111111/precompact.json", "%"),
    (".claude/projects/-workspace/11111111-1111-4111-8111-111111111111/subagents/model-calls/calls.jsonl.record", "%"),
    (".claude/projects/-workspace/11111111-1111-4111-8111-111111111111/subagents/other.jsonl", "%"),
    (".claude/projects/-workspace/11111111-1111-4111-8111-111111111111/tool-results/.env", "%"),
    (".claude/projects/-workspace/11111111-1111-4111-8111-111111111111.jsonl.bak", "%"),
    (".claude/projects/-workspace/sessions-index.json", "%"),
    (".claude/projects/-workspace/memory/.env", "%"),
    (".claude/projects/-workspace/memory/key.txt", "%"),
    (".claude/projects/-workspace/memory/deep/note.md", "%"),
    (".claude/projects/settings.json", "%"),
    (".claude/plans/.env", "%"),
    (".claude/plans/key.pem", "%"),
    // In skills, agents and commands of the user.
    (".claude/skills/peel/.env", "%"),
    (".claude/skills/peel/.git/config", "%"),
    (".claude/skills/peel/.mcp.json", "%"),
    (".claude/skills/peel/.claude-plugin/plugin.json", "%"),
    (".claude/skills/peel/keys/server.pem", "%"),
    (".claude/skills/peel/keys/id_ed25519", "%"),
    (".claude/skills/peel/credentials.json", "%"),
    (".claude/skills/loose-file", "%"),
    (".claude/skills/no-skill/key", "%"),
    (".claude/agents/.env", "%"),
    (".claude/agents/key.json", "%"),
    (".claude/commands/.secret.md", "%"),
    // Of the home folder.
    (".ssh/id_ed25519", "%"),
    (".ssh/config", "%"),
    (".aws/credentials", "%"),
    (".git-credentials", "https://user:%@example.com"),
    (".gitconfig", "[http]\n\textraheader = Authorization: %"),
    (".netrc", "%"),
    (".config/gh/hosts.yml", "%"),
    (".npmrc", "%"),
    (".env", "%"),
];

pub fn secret_home() -> World {
    let world = World::filled();
    for (number, (path, text)) in SECRETS.iter().enumerate() {
        put(
            &world.home,
            path,
            text.replace('%', &format!("{MARK}-{number:02}")),
        );
    }
    // Under names that may go, from places that must not.
    let link = |from: &str, to: &str| {
        std::os::unix::fs::symlink(world.home.join(from), world.claude.join(to)).unwrap()
    };
    link(
        ".claude/.credentials.json",
        "projects/-workspace/memory/linked.md",
    );
    link(".ssh", "skills/peel/ssh");
    link(".ssh", "skills/linked");
    link(".aws", "projects/-workspace-aws");
    let hard = |from: &str, to: &str| {
        std::fs::hard_link(world.home.join(from), world.claude.join(to)).unwrap()
    };
    hard(
        ".claude/.credentials.json",
        "projects/-workspace/memory/hard.md",
    );
    hard(".claude.json", "agents/hard.md");

    put(
        &world.workspace,
        "app/.mcp.json",
        format!(r#"{{"mcpServers":{{"files":{{"env":{{"K":"{MARK}-90"}}}}}}}}"#),
    );
    put(&world.workspace, "app/.env", format!("KEY={MARK}-91"));
    put(&world.workspace, ".env", format!("KEY={MARK}-92"));
    world
}

/// All that the app has written to the log, in all tests.
struct Log(std::sync::Mutex<String>);

impl log::Log for Log {
    fn enabled(&self, of: &log::Metadata) -> bool {
        // The libraries log what crosses the line, which the app does not keep.
        of.target().starts_with("triple_c")
    }
    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.0
            .lock()
            .unwrap()
            .push_str(&format!("{}\n", record.args()));
    }
    fn flush(&self) {}
}

static LOG: Log = Log(std::sync::Mutex::new(String::new()));

pub(super) fn listen_to_the_log() {
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
}

pub(super) fn log_so_far() -> String {
    LOG.0.lock().unwrap().clone()
}

/// On AWS the agent is in the container, and somebody may have replaced it.
#[tokio::test]
async fn what_an_agent_answers_is_not_in_the_log() {
    use futures_util::SinkExt;
    listen_to_the_log();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (line, _) = listener.accept().await.unwrap();
        let mut line = tokio_tungstenite::accept_async(line).await.unwrap();
        let _ = line.next().await;
        let answer = r#"{"type":"error","error":"tcw-mark-95\n[INFO] a line that nobody wrote"}"#;
        let answer = tokio_tungstenite::tungstenite::Message::text(answer);
        line.send(answer).await.unwrap();
        let _ = line.next().await;
    });
    let agent = crate::host::AgentEndpoint::loopback(port, "made-up".to_string());
    let inside = Inside::Container(crate::host::ContainerTarget::Agent(agent));
    let error = inventory::look(&inside, &known()).await.unwrap_err();
    assert!(!format!("{error}{error:?}").contains(MARK));
    let log = LOG.0.lock().unwrap();
    assert!(log.contains("could not start reading in the AWS workspace"));
    assert!(
        !log.contains(MARK) && !log.contains("nobody wrote"),
        "{log}"
    );
}

#[tokio::test]
async fn no_mark_is_in_a_bundle_a_log_or_an_error() {
    listen_to_the_log();
    let world = secret_home();
    let there = world.look().await;
    let shown = format!("{there:?}{}", serde_json::to_string(&there).unwrap());
    assert!(!shown.contains(MARK), "{shown}");

    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    // Everything that may go did, so the marks were not missed by missing all.
    assert_eq!(paths(&all).len(), 14, "{:?}", paths(&all));
    for (_, files) in &all {
        for file in files {
            assert!(
                !String::from_utf8_lossy(&file.data).contains(MARK),
                "{}",
                file.path
            );
            assert!(!file.path.contains(MARK));
        }
    }
    for file in std::fs::read_dir(world.store.join(PROJECT)).unwrap() {
        let data = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&data).contains(MARK));
    }

    // What goes wrong says nothing of what is there either.
    let mut wrong = everything(&there);
    wrong.conversations.push(".credentials.json".to_string());
    let error = world.choose(&wrong).await.unwrap_err();
    assert!(!format!("{error}{error:?}").contains(MARK));
    put(
        &world.home,
        ".claude.json",
        format!("{{\"mcpServers\": {MARK}-93"),
    );
    put(
        &world.home,
        ".claude/plugins/installed_plugins.json",
        format!("{MARK}-94"),
    );
    let there = world.look().await;
    assert_eq!(
        (&there.not_copied.mcp_servers, &there.not_copied.plugins),
        (&None, &None)
    );
    assert!(!format!("{there:?}").contains(MARK));
    assert!(!LOG.0.lock().unwrap().contains(MARK));
}

#[tokio::test]
async fn what_stays_is_named_by_its_reason() {
    let there = secret_home().look().await;
    let stays = &there.not_copied;
    if has("jq") {
        assert_eq!(
            stays.mcp_servers.as_deref().unwrap(),
            ["files", "maps", "weather"]
        );
        assert_eq!(
            stays.plugins.as_deref().unwrap(),
            ["other@market", "tools@market"]
        );
    }
    let count = |why| stays.left.get(&why).map_or(0, |left| left.files);
    assert_eq!(count(Why::SignIn), 5);
    assert_eq!(count(Why::Scheduler), 3);
    let mut links = left(&there, Why::Link);
    links.sort_unstable();
    assert_eq!(
        links,
        [
            "agents/hard.md",
            "projects/-workspace-aws",
            "projects/-workspace/memory/hard.md",
            "projects/-workspace/memory/linked.md",
            "skills/linked",
            "skills/peel/ssh",
        ]
    );
    assert_eq!(count(Why::Key), 4);
    assert_eq!(count(Why::Hidden), 8);
    // Folders that are not gone through.
    for (why, names) in [
        (Why::Plugins, &["plugins/"][..]),
        (
            Why::History,
            &[
                "file-history/",
                "history.jsonl",
                "image-cache/",
                "paste-cache/",
            ],
        ),
        (
            Why::State,
            &[
                "cache/",
                "debug/",
                "downloads/",
                "shell-snapshots/",
                "telemetry/",
            ],
        ),
    ] {
        let found = left(&there, why);
        assert!(names.iter().all(|name| found.contains(name)), "{found:?}");
    }
    let folders = |why| stays.left[&why].folders;
    assert_eq!(
        (
            folders(Why::Plugins),
            folders(Why::History),
            folders(Why::State)
        ),
        (1, 3, 5)
    );
    let unknown = left(&there, Why::Unknown);
    for name in [
        "something-new.json",
        "something-new/deep/file.md",
        "settings.json.bak",
        "projects/-workspace/11111111-1111-4111-8111-111111111111/precompact.json",
    ] {
        assert!(unknown.contains(&name), "{name}: {unknown:?}");
    }
}

#[tokio::test]
async fn what_people_want_is_named_among_many_others() {
    let world = World::filled();
    for number in 0..300 {
        world.write(
            &format!("{FOLDER}/{FIRST}/subagents/model-calls/{number}"),
            "x",
        );
        let id = format!("{number:08}-1111-4111-8111-111111111111");
        world.write(&format!("{FOLDER}/{id}/other"), "x");
    }
    let kept = [
        "agent-memory/helper/MEMORY.md",
        "output-styles/a.md",
        "projects/-workspace/memory/team/note.md",
        "rules/style.md",
        "workflows/a.js",
    ];
    for path in kept.into_iter().chain(["new-thing/a.md", "loose.txt"]) {
        world.write(path, "x");
    }
    let there = world.look().await;
    let mut found = left(&there, Why::NotYet);
    found.sort_unstable();
    assert_eq!(found, kept);
    let unknown = &there.not_copied.left[&Why::Unknown];
    assert_eq!(unknown.files, 602);
    let names = left(&there, Why::Unknown);
    assert!(names.contains(&"new-thing/a.md") && names.contains(&"loose.txt"));
    // Five of a folder, then the folder, and the rest is said to have no name.
    let calls = names.iter().filter(|name| name.contains("model-calls/"));
    assert!(calls.count() <= 6);
    assert_eq!(names.len(), 52);
    assert!(unknown.unnamed >= 240, "{}", unknown.unnamed);
}

#[tokio::test]
async fn what_triple_c_brings_itself_stays() {
    let world = World::filled();
    put(
        &world.home,
        "mission-control/.claude/skills/tcw-flight/SKILL.md",
        "x",
    );
    for name in ["tcw-flight", "pia-vpn", "from-market"] {
        world.write(&format!("skills/{name}/SKILL.md"), "x");
    }
    world.write("agents/from-market.md", "x");
    let home = world.home.display();
    world.write(
        "triple-c/marketplace/state.json",
        format!(r#"{{"items":{{"skill:a":{{"path":"{home}/.claude/skills/from-market"}},"agent:b":{{"path":"{home}/.claude/agents/from-market.md"}},"hook:c":{{"entries":[]}}}}}}"#),
    );
    if !has("jq") {
        return;
    }
    let there = world.look().await;
    assert_eq!(
        there.not_copied.from_triple_c,
        ["skills/pia-vpn", "skills/tcw-flight"]
    );
    assert_eq!(
        there.not_copied.from_marketplace,
        ["agents/from-market.md", "skills/from-market"]
    );
    assert_eq!((there.skills.len(), there.agents.len()), (1, 1));
    // Nor if somebody asks for it.
    let own = vec![Yes {
        name: "skills/pia-vpn".to_string(),
        brings: words(&[Word::Unclear]),
    }];
    assert!(world
        .choose(&Choice {
            own,
            ..Choice::default()
        })
        .await
        .is_err());
}

#[tokio::test]
async fn of_what_triple_c_and_its_marketplace_bring_the_page_gets_no_more_than_it_can_show() {
    if !has("jq") {
        return;
    }
    let world = World::filled();
    let home = world.home.display();
    let mut items = Vec::new();
    for n in 0..510 {
        world.write(&format!("agents/market-{n:04}.md"), "x");
        items.push(format!(
            r#""agent:{n}":{{"path":"{home}/.claude/agents/market-{n:04}.md"}}"#
        ));
    }
    let state = format!(r#"{{"items":{{{}}}}}"#, items.join(","));
    world.write("triple-c/marketplace/state.json", state);
    for n in 0..520 {
        let name = format!("tcw-{n:04}/SKILL.md");
        world.write(&format!("skills/{name}"), "x");
        let own = format!("mission-control/.claude/skills/{name}");
        put(&world.home, &own, "x");
    }
    let there = world.look().await;
    let (from, more) = (&there.not_copied, &there.unlisted);
    assert_eq!((from.from_triple_c.len(), more.from_triple_c), (500, 20));
    assert_eq!(
        (from.from_marketplace.len(), more.from_marketplace),
        (500, 10)
    );
    // None of the others is taken for one's own.
    assert!(!there.skills.iter().any(|one| one.name.contains("tcw-")));
    assert!(!there.agents.iter().any(|one| one.name.contains("market-")));
}

fn has(tool: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("command -v {tool}")])
        .output()
        .unwrap()
        .status
        .success()
}

fn git(folder: &Path, arguments: &[&str]) {
    let done = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "maintenance.auto=false",
            "-C",
        ])
        .arg(folder)
        .args(arguments)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
}

#[tokio::test]
async fn repositories_are_shown_without_anything_secret() {
    if !has("git") {
        return;
    }
    let world = World::new();
    let app = world.workspace.join("app");
    let ran = world.home.join("ran");
    for name in ["app", "empty", "more/docs"] {
        std::fs::create_dir_all(world.workspace.join(name)).unwrap();
        git(&world.workspace.join(name), &["init", "-q"]);
    }
    put(&app, "a", "1");
    git(&app, &["add", "a"]);
    git(&app, &["commit", "-qm", "1"]);
    git(&app, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    put(&app, "a", "2");
    git(&app, &["commit", "-qam", "2"]);
    put(&app, "a", "3");
    git(&app, &["stash", "-q"]);
    put(&app, "a", "4");
    put(&app, "b\nnew", "=ok");
    let address = format!("https://user:{MARK}-1@git.example.com/garden/app.git");
    git(&app, &["remote", "add", "origin", &address]);
    git(
        &app,
        &[
            "config",
            "http.extraheader",
            &format!("Authorization: {MARK}-2"),
        ],
    );
    git(
        &app,
        &[
            "config",
            &format!("url.https://{MARK}-3@example.com/.insteadOf"),
            "https://user",
        ],
    );
    git(
        &app,
        &[
            "config",
            "core.fsmonitor",
            &format!("touch {}; false", ran.display()),
        ],
    );
    git(
        &app,
        &[
            "remote",
            "add",
            &format!("{MARK}-4@x"),
            "git@git.example.com:garden/app.git",
        ],
    );

    let index = std::fs::read(app.join(".git/index")).unwrap();
    let there = world.look().await;
    assert!(!format!("{there:?}").contains(MARK), "{there:?}");
    let mut found = there.not_copied.repositories.unwrap();
    found.sort_by(|one, other| one.folder.cmp(&other.folder));
    let at = |name: &str| world.workspace.join(name).display().to_string();
    let folders: Vec<&str> = found.iter().map(|one| one.folder.as_str()).collect();
    assert_eq!(folders, [at("app"), at("empty"), at("more/docs")]);
    assert_eq!(
        (found[0].not_pushed, found[0].changed, found[0].stashes),
        (Some(1), Some(2), Some(1))
    );
    let addresses: Vec<Option<&str>> = found[0]
        .remotes
        .iter()
        .map(|remote| remote.address.as_deref())
        .collect();
    assert_eq!(
        addresses,
        [
            Some("https://git.example.com/garden/app.git"),
            Some("git@git.example.com:garden/app.git")
        ]
    );
    assert_eq!(found[0].remotes[1].name, "");
    assert_eq!((found[1].changed, found[1].remotes.len()), (Some(0), 0));
    // Nothing of the repository was run or changed.
    assert!(!ran.exists());
    assert_eq!(std::fs::read(app.join(".git/index")).unwrap(), index);
}
