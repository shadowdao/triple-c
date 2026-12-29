//! What can be tested without any script.

use crate::move_to_web::about::told;
use crate::move_to_web::error::MoveError;
use crate::move_to_web::git::without_secrets;
use crate::move_to_web::rules::shown;
use crate::project_lock::{try_acquire, ProjectOp};

#[test]
fn an_address_is_shown_without_what_could_be_a_secret() {
    for (address, expected) in [
        (
            "https://example.com/a/b.git",
            Some("https://example.com/a/b.git"),
        ),
        (
            "https://user:pw@example.com:8443/a/b.git",
            Some("https://example.com:8443/a/b.git"),
        ),
        (
            "https://token@example.com/a.git?key=1#part",
            Some("https://example.com/a.git"),
        ),
        ("ssh://git:pw@example.com/a", Some("ssh://example.com/a")),
        ("git@example.com:a/b.git", Some("git@example.com:a/b.git")),
        ("token@example.com:a/b.git", Some("example.com:a/b.git")),
        ("user:pw@example.com:a", None),
        ("https:token@example.com/a", None),
        (
            "https://proxy.example.com/https://user:pw@example.com/a",
            None,
        ),
        ("https://example.com/a%40b", None),
        // A token as a folder.
        ("https://example.com/a1b2c3d4e5f6a7b8c9d0e1f2/a.git", None),
        ("git@example.com:a1b2c3d4e5f6a7b8c9d0e1f2/a.git", None),
        ("ext::sh -c 'echo pw'", None),
        ("/home/someone/repository", None),
        ("file:///home/someone/a", None),
        ("C:\\Users\\someone\\a", None),
        ("", None),
    ] {
        assert_eq!(without_secrets(address).as_deref(), expected, "{address}");
    }
}

#[test]
fn a_conversation_tells_its_title_and_never_breaks_anything() {
    let title = |text: &str| told(text.as_bytes()).title;
    assert_eq!(title(""), None);
    assert_eq!(title("no json\n[1]\n{\"type\":\"user\"}\n"), None);
    let asked = r#"{"type":"user","isMeta":true,"message":{"content":"meta"}}
{"type":"user","message":{"content":[{"type":"image"},{"type":"text","text":" First\n question "}]}}
{"type":"user","message":{"content":"second"}}"#;
    assert_eq!(title(asked).as_deref(), Some("First question"));
    assert_eq!(
        title(&format!(
            "{asked}\n{{\"summary\":\"Beans\"}}\n{{\"summary\":\"Peas\"}}"
        ))
        .as_deref(),
        Some("Peas")
    );
    assert_eq!(
        title("{\"customTitle\":\"Mine\"}\n{\"aiTitle\":\"Its\"}").as_deref(),
        Some("Mine")
    );
    let long = format!("{{\"summary\":\"{}\"}}", "é".repeat(500));
    assert_eq!(title(&long).unwrap().chars().count(), 120);
    let odd = told(br#"{"cwd":"relative","timestamp":"<b>","entrypoint":"sdk-cli"}"#);
    assert_eq!((odd.cwd, odd.last, odd.scripted), (None, None, true));
    assert_eq!(told("{\"cwd\":\"/a\\u202eb\"}".as_bytes()).cwd, None);
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert_eq!(title(&deep), None);
}

#[test]
fn a_strangers_text_is_one_line_without_signs_that_nobody_sees() {
    assert_eq!(shown(" a\n\tb\u{202e}c \u{200b} d\0 ", 100), "a bc d");
    assert_eq!(shown("abc def", 4), "abc");
    assert_eq!(shown("\u{1b}[31mred", 100), "[31mred");
}

#[tokio::test]
async fn a_project_that_is_being_migrated_is_refused_and_nothing_is_held() {
    let id = "tctest-move-to-web";
    let project: crate::models::Project = serde_json::from_value(serde_json::json!({
        "id": id, "name": "p", "paths": [], "container_id": null, "status": "stopped", "backend": "anthropic",
        "allow_docker_access": false, "full_permissions": false, "created_at": "now", "updated_at": "now"
    }))
    .unwrap();
    let migration = try_acquire(id, ProjectOp::Migration).unwrap();
    assert!(matches!(
        crate::move_to_web::inside(&project).await,
        Err(MoveError::Busy { .. })
    ));
    drop(migration);
    assert!(matches!(
        crate::move_to_web::inside(&project).await,
        Err(MoveError::NotRunning)
    ));

    // Stop and Reset can claim the project while it is copied.
    let claim = crate::move_to_web::claim(id).unwrap();
    assert!(matches!(
        crate::move_to_web::claim(id),
        Err(MoveError::Busy { .. })
    ));
    assert!(try_acquire(id, ProjectOp::Reset).is_ok());
    drop(claim);
    assert!(crate::move_to_web::claim(id).is_ok());
}

/// Nobody can write there what a full disk would do, so only its word is tested.
#[test]
fn errors_of_the_disk_name_no_file() {
    let full: MoveError = std::io::Error::from(std::io::ErrorKind::StorageFull).into();
    assert_eq!(full, MoveError::NoRoom);
    let other: MoveError = std::fs::File::open("/tcw-mark/nowhere").unwrap_err().into();
    assert!(!format!("{other}{other:?}").contains("tcw-mark"));
}

/// More than can be shown is counted.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_is_too_much_to_name_is_counted() {
    let world = super::World::new();
    let servers: Vec<String> = (0..502).map(|n| format!("\"s{n:03}\":{{}}")).collect();
    let text = format!("{{\"mcpServers\":{{{}}}}}", servers.join(","));
    super::put(&world.home, ".claude.json", text);
    let git = "{ for n in $(seq 1 102); do printf '/w/%s\\0000\\0000\\0000\\000end\\000' $n; done; printf 'all\\0'; } | gzip -1";
    world.instead("--no-optional-locks", git);
    let stays = world.look().await.not_copied;
    if let Some(servers) = &stays.mcp_servers {
        assert_eq!((servers.len(), stays.more_mcp_servers), (500, 2));
    }
    assert_eq!(
        (stays.repositories.unwrap().len(), stays.more_repositories),
        (100, 2)
    );
}
