//! Keys in skills, agents and commands, by their names and by what is in them.

use super::*;
use crate::move_to_web::keys::{in_path, in_text, is_opaque};

/// Put together here, or the secret scan would take them for real ones.
fn tokens() -> Vec<String> {
    let long = |start: &str, count: usize| format!("{start}{}", "a1B2".repeat(count));
    vec![
        long("ghp_", 9),
        long("github_pat_", 9),
        long("glpat-", 5),
        long("xoxb-", 4),
        long("sk-ant-", 9),
        long("sk-proj-", 9),
        long("sk-", 8),
        format!("AKIA{}", "MADEUP00".repeat(2)),
        long("AIza", 9),
        long("npm_", 9),
        long("hf_", 9),
        long("sk_live_", 5),
        long("tcwp_", 9),
        format!("{}.{}.x", long("eyJhbGciOi", 9), long("eyJ", 9)),
        format!("-----BEGIN {} KEY-----", "PRIVATE"),
        format!("-----BEGIN OPENSSH {} KEY-----", "PRIVATE"),
        "PuTTY-User-Key-File-3: ssh-ed25519".to_string(),
    ]
}

#[test]
fn files_of_keys_and_their_copies_are_known_by_name() {
    #[rustfmt::skip]
    let keys = [
        "credentials.json", "credentials.json.bak", "credentials.json~", "credentials.bak.json", "credentials.json.tmp.4711",
        "credentials (1).json", "credentials-old.json", "#credentials.json#", "Copy of credentials.json", "credentials", "aws_credentials",
        "id_rsa", "id_rsa.bak", "id_rsa.old", "id_ed25519~", "id_ed25519_sk", "id_ecdsa_sk", "my_id_rsa", "id_rsa.bak.old~",
        "server.key", "server.key.bak", "server.pem.old", "key.pem~", "server.pem.1", "env", "env~", "env.local", "env.production", "prod.env", "prod.env.bak",
        "dotenv", "credentials.csv", "accessKeys.csv", "rootkey.csv", "tokens.json", "token.pickle", "auth.json", "auth.json.bak", "api_key", "apikey.txt",
        "api-key.txt", "api_keys.txt", "APIKey.txt", "client_secret.json", "client_secret_123.apps.example.com.json", "service-account.json",
        "serviceAccountKey.json", "git-credentials", "npmrc", "pypirc", "pgpass", "htpasswd", "kubeconfig", "mcp.json", "mcp (2).json", "mcp-old.json",
        "claude.json", "settings.json", "settings.local.json.bak", "cookies.txt", "storageState.json", "storage_state.json", "wg0.conf", "private.asc", "secret.gpg",
        "session.key", "secrets.env", "secrets.py", "secrets.py.bak", "passwords.csv", "passwords.md", "SECRETS.YAML", "hosts.yml", "key", "keys.json", "a.p12", "vault.kdbx",
        // Folders, and copies of them.
        "secrets/a.txt", "Secrets.bak/a.md", "credentials/a", "keys/a", "a/private/b", "secrets-old/x.md", "aws/config", "a/ssh/config", "aws.bak/config",
    ];
    for name in keys {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert!(in_path(&parts).is_some(), "{name}");
    }
    // What skills are made of.
    #[rustfmt::skip]
    let others = [
        "SKILL.md", "LICENSE.txt", "scripts/peel.sh", "scripts/tokenizer.py", "token_counter.py", "tokens.css", "token.py", "tokenizer.json", "reset-password.md",
        "authentication.md", "secrets-management.md", "api-key-rotation.md", "environment.md", "env.py", "keyboard.json", "monkey.png", "keynote.pdf",
        "package.json", "config.json", "config.yaml", "requirements.txt", "data.csv", "turkey.txt", "aws/setup.md", "docker/build.sh", "docs/aws.md", "images/a.png",
        "template.docx", "schema.xsd", "newsletter.txt", "old", "copy.txt", "v1.2/notes.txt", "wgpu.conf", "id.txt", "a.b.c",
    ];
    for name in others {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert_eq!(in_path(&parts), None, "{name}");
    }
}

#[test]
fn keys_are_found_in_a_text() {
    for token in tokens() {
        for text in [
            token.clone(),
            format!("run it with KEY={token}\nand so on"),
            format!("{{\"a\":\"{token}\"}}"),
        ] {
            assert!(in_text(text.as_bytes()), "{text}");
        }
        let wide: Vec<u8> = token.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(in_text(&[b"\xff\xfe", &wide[..]].concat()));
    }
    for text in [
        "",
        "-----BEGIN PUBLIC KEY-----",
        "-----BEGIN CERTIFICATE-----",
        "Tokens begin with ghp_, sk-ant- or AKIA.",
        "ghp_xxxx, sk-ant-..., npm_install_everything",
        "a task-force-of-many-people-in-one-room-or-two",
        "class=\"sk-loading-spinner-of-the-large-kind\"",
        "Keep the private key in a safe.",
    ] {
        assert!(!in_text(text.as_bytes()), "{text}");
    }
    assert!(is_opaque("a1b2c3d4e5f6a7b8c9d0"));
    assert!(!is_opaque("my-garden-2026-with-many-beans") && !is_opaque("internationalization"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn keys_beside_a_skill_stay_and_are_told_with_it() {
    let world = World::filled();
    let token = tokens().remove(0);
    world.write("skills/peel/credentials.json.bak", "tcw-mark");
    world.write("skills/peel/secrets/a.md", "tcw-mark");
    world.write("skills/peel/secrets/b.md", "tcw-mark");
    world.write("skills/peel/.git/config", "tcw-mark");
    world.write("skills/peel/.git/HEAD", "tcw-mark");
    world.write("skills/peel/notes.txt", format!("tcw-mark {token}"));
    world.write("skills/peel/large.txt", vec![b'x'; (1 << 20) + 1]);
    // The main file itself, an agent and a command.
    world.write("skills/bad/SKILL.md", format!("tcw-mark {token}"));
    world.write("skills/bad/more.md", "tcw-mark");
    world.write("agents/bad.md", format!("tcw-mark {token}"));
    world.write("commands/bad.md", format!("tcw-mark {token}"));

    let there = world.look().await;
    let peel = &there.skills[0];
    assert_eq!(
        (there.skills.len(), there.agents.len(), there.commands.len()),
        (1, 1, 1)
    );
    assert_eq!(peel.files, ["SKILL.md", "large.txt", "scripts/peel.sh"]);
    assert_eq!(
        (peel.amount.files, peel.not_looked, peel.more_stay),
        (3, 1, 0)
    );
    let mut stays: Vec<(&str, Why)> = peel
        .stays
        .iter()
        .map(|one| (one.name.as_str(), one.why))
        .collect();
    stays.sort_unstable();
    assert_eq!(
        stays,
        [
            (".git/", Why::Hidden),
            ("credentials.json.bak", Why::Key),
            ("notes.txt", Why::HasKey),
            ("secrets/", Why::Key),
        ]
    );
    let mut found = left(&there, Why::HasKey);
    found.sort_unstable();
    assert_eq!(
        found,
        [
            "agents/bad.md",
            "commands/bad.md",
            "skills/bad/SKILL.md",
            "skills/bad/more.md",
            "skills/peel/notes.txt"
        ]
    );
    // Nor if somebody asks for them.
    for name in ["skills/bad", "agents/bad.md"] {
        let own = vec![Yes {
            name: name.to_string(),
            brings: Words::new(),
        }];
        let refused = world
            .choose(&Choice {
                own,
                ..Choice::default()
            })
            .await;
        assert!(matches!(refused, Err(MoveError::Changed { .. })), "{name}");
    }

    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    assert_eq!(paths(&all).len(), 15);
    assert!(all
        .iter()
        .flat_map(|(_, files)| files)
        .all(|file| !String::from_utf8_lossy(&file.data).contains("tcw-mark")));
    assert_eq!(stayed(&copying), []);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_key_that_is_written_after_the_choice_does_not_go() {
    let world = World::filled();
    let mut copying = world.begin().await;
    let token = tokens().remove(0);
    world.write("skills/peel/scripts/peel.sh", &token);
    world.write("agents/gardener.md", &token);
    let all = world.all(&mut copying).await;
    assert!(!paths(&all)
        .iter()
        .any(|path| path.starts_with("skills/") || path.starts_with("agents/")));
    assert_eq!(
        stayed(&copying),
        [
            ("agents/gardener.md".to_string(), StayedWhy::HasKey),
            ("skills/peel/SKILL.md".to_string(), StayedWhy::Changed),
            ("skills/peel/scripts/peel.sh".to_string(), StayedWhy::HasKey),
        ]
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_skill_goes_with_the_files_that_it_had_or_not_at_all() {
    // One more, and one less, although `SKILL.md` brings nothing new.
    for is_more in [true, false] {
        let world = World::filled();
        world.write("skills/other/SKILL.md", "Text\n");
        let mut copying = world.begin().await;
        if is_more {
            world.write("skills/peel/scripts/new.sh", "x");
        } else {
            let script = world.claude.join("skills/peel/scripts/peel.sh");
            std::fs::rename(script, world.home.join("gone")).unwrap();
        }
        let all = world.all(&mut copying).await;
        let skills: Vec<&str> = paths(&all)
            .into_iter()
            .filter(|path| path.starts_with("skills/"))
            .collect();
        assert_eq!(skills, ["skills/other/SKILL.md"]);
        assert!(
            stayed(&copying).contains(&("skills/peel/SKILL.md".to_string(), StayedWhy::Changed))
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn letters_that_look_like_others_are_told() {
    let world = World::new();
    for name in ["peel", "peel\u{3164}", "p\u{435}el", "two  spaces"] {
        world.write(&format!("skills/{name}/SKILL.md"), "x");
    }
    let there = world.look().await;
    let found: Vec<Vec<&str>> = there
        .skills
        .iter()
        .map(|one| one.unusual.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        found,
        [vec![], vec!["U+3164"], vec!["U+0435"], vec!["U+0020"]]
    );
}
