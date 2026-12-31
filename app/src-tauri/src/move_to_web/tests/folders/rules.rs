//! What is worked out without a container.

use super::super::super::doubt::has_fixed_value;
use super::super::super::folders::again::{compare, packed_refs, Was};
use super::super::super::folders::choose::File;
use super::super::super::folders::config::{values, Lost, Setting};
use super::super::super::folders::links::relative;
use super::super::super::folders::search::{has_login, named, Named};
use super::super::super::folders::secrets;
use super::super::super::folders::tree::Seen;
use super::*;

fn local(text: &str) -> Setting {
    Setting::parse("local", text).unwrap()
}

#[test]
fn an_absolute_link_into_its_own_folder_becomes_a_relative_one() {
    for (link, to, wanted) in [
        ("shop/a", "b", Some("b")),
        ("shop/a", "../../b", Some("../../b")),
        ("shop/a", "/workspace/shop/b/c", Some("b/c")),
        ("shop/d/e/a", "/workspace/shop/b", Some("../../b")),
        ("shop/d/a", "/workspace//./shop/", Some("..")),
        ("shop/a", "/workspace/shop", Some(".")),
        ("shop/a", "/workspace/shopping/b", None),
        ("shop/a", "/workspace/docs/b", None),
        ("shop/a", "/etc/passwd", None),
        ("shop/a", "/workspace", None),
        // Whatever `..` does there, it is not worked out here.
        ("shop/a", "/workspace/../etc", None),
    ] {
        let found = relative(link, to, "/workspace");
        assert_eq!(found.as_deref(), wanted, "{link} -> {to}");
    }
}

#[test]
fn refs_that_may_not_come_are_not_in_packed_refs() {
    let one = "1".repeat(40);
    let two = "2".repeat(40);
    let text = format!(
        "# pack-refs with: peeled fully-peeled sorted \n{one} refs/heads/main\n{one} refs/replace/{two}\n\
         {two} refs/tags/a b\n^{one}\n{two} refs/tags/v1\n^{one}\n{two} refs/heads/last"
    );
    let wanted = format!(
        "# pack-refs with: peeled fully-peeled sorted \n{one} refs/heads/main\n\
         {two} refs/tags/v1\n^{one}\n{two} refs/heads/last"
    );
    let found = String::from_utf8(packed_refs(text.as_bytes())).unwrap();
    assert_eq!(found, wanted);
    let odd = [
        b"x refs/heads/\xff\n".as_slice(),
        b"y HEAD\n",
        b"nothing\n",
        b"^z\n",
        b"\n",
    ]
    .concat();
    assert_eq!(packed_refs(&odd), b"");
}

#[test]
fn a_password_in_a_log_is_seen_and_the_user_of_ssh_is_none() {
    for (text, is_so) in [
        (
            "clone: from https://gardener:made-up@git.example.com/a",
            true,
        ),
        ("pull: from http://made-up@git.example.com/a", true),
        ("x ssh://git@git.example.com/a then https://a@b", true),
        ("ssh://gardener:made-up@git.example.com/a", true),
        ("clone: from ssh://git@git.example.com/a", false),
        ("clone: from https://git.example.com/@a/b", false),
        ("see https://git.example.com?mail=a@example.com", false),
        ("git@git.example.com:a", false),
        ("://", false),
        (
            "clone: from gardener:made-up@git.example.com:shop.git",
            true,
        ),
        (
            "Gardener <gardener@example.invalid> 1700000000 +0100",
            false,
        ),
        ("clone: from git@git.example.com:shop.git", false),
        (
            "clone: from https://git.example.com/shop.git?private_token=made-up",
            true,
        ),
        (
            "clone: from https://git.example.com/shop.git?a=b&X-Auth=made-up",
            true,
        ),
        ("see https://git.example.com/issues?page=2&token=", false),
        ("is it a=b&key=c?", false),
        ("", false),
    ] {
        assert_eq!(has_login(text.as_bytes()), is_so, "{text}");
    }
}

#[test]
fn of_the_settings_only_a_few_come_and_the_rest_is_named() {
    let settings: Vec<Setting> = [
        "core.bare\nfalse",
        "core.filemode\ntrue",
        "remote.origin.url\nhttps://gardener:made-up@git.example.com/shop.git",
        "remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*",
        "remote.origin.fetch\n+refs/replace/*:refs/replace/*",
        "remote.here.url\n/home/gardener/shop",
        "remote.runs.url\next::sh -c x",
        "remote.odd.url\nhttps://gardener:made/up@git.example.com/shop.git",
        "remote.runs.url\nhttps://git.example.com/x",
        "branch.main.remote\norigin",
        "branch.main.merge\nrefs/heads/main",
        "branch.main.rebase\ntrue",
        "branch.other.remote\nhere",
        "branch.other.merge\nrefs/heads/other",
        "submodule.sub.url\nhttps://git.example.com/sub.git",
        "submodule.sub.active",
        "submodule.off.url\nhttps://git.example.com/off.git",
        "submodule.off.active\nfalse",
        "user.email\ngardener@example.invalid",
        "alias.x\n!sh",
        "filter.lfs.clean\ngit-lfs clean",
        "credential.https://git.example.com.helper\nstore",
        "url.git@git.example.com:.insteadof\nhttps://git.example.com/",
        "include.path\n../x",
        "core.sshcommand\nssh -i x",
    ]
    .map(local)
    .to_vec();
    let found = values(&settings, "shop");
    assert_eq!(
        json!(found.remotes),
        json!([{ "remote": "origin", "of": "shop", "url": "https://git.example.com/shop.git", "push": null,
            "fetch": ["+refs/heads/*:refs/remotes/origin/*"] }])
    );
    assert_eq!(
        json!(found.follows),
        json!([{ "follows": "main", "of": "shop", "remote": "origin", "merge": "refs/heads/main", "rebase": true }])
    );
    assert_eq!(
        json!(found.modules),
        json!([{ "module": "sub", "of": "shop", "url": "https://git.example.com/sub.git" }])
    );
    let wanted = [
        Lost::Author,
        Lost::Filter,
        Lost::Alias,
        Lost::Include,
        Lost::Credential,
        Lost::InsteadOf,
        Lost::Remote,
        Lost::Password,
        Lost::Follows,
        Lost::Other,
    ];
    assert_eq!(found.lost, wanted.into_iter().collect());
    // What the person has set for all repositories is no part of this one.
    let global = Setting::parse("global", "user.name\nGardener").unwrap();
    assert!(values(&[global], "shop").lost.is_empty());
}

#[test]
fn a_token_in_an_address_stays_wherever_it_is() {
    let token = ["ghp¦_", &"a1B2".repeat(9)].concat().replace('¦', "");
    for url in [
        format!("https://{token}@git.example.com/shop"),
        format!("https://x:{token}@git.example.com/shop"),
        format!("https://git.example.com/{token}/shop"),
        format!("https://git.example.com/a:{token}@b/shop"),
        format!("ssh://{token}:x@git.example.com/shop"),
    ] {
        let found = values(&[local(&format!("remote.origin.url\n{url}"))], "shop");
        assert!(!json!(found.remotes).to_string().contains(&token), "{url}");
        assert!(!found.lost.is_empty(), "{url}");
    }
}

#[test]
fn a_part_of_a_program_about_keys_is_no_key() {
    for (path, wanted) in [
        ("src/main.rs", Named::Fine),
        ("src/keys/mod.rs", Named::Doubtful),
        ("src/tokens/README.md", Named::Doubtful),
        ("private/server.pem", Named::Key),
        ("keys/id_ed25519", Named::Key),
        (".env", Named::Key),
        (".claude/settings.json", Named::Doubtful),
        (".mcp.json", Named::Doubtful),
        (".vscode/settings.json.bak", Named::Key),
        ("secrets/settings.json", Named::Key),
        (".aws/settings.json", Named::Doubtful),
        ("deploy/.env.production", Named::Key),
        // Only a word in the name of a program.
        ("src/secrets.rs", Named::AboutKeys),
        ("src/ssh_keys.rs", Named::AboutKeys),
        ("credentials.py", Named::AboutKeys),
        ("src/apiKeys.TS", Named::AboutKeys),
        // The name of a key itself, whatever is behind it.
        ("src/id_rsa.rs", Named::Key),
        ("src/id_ed25519.py", Named::Key),
        ("src/server.key.py", Named::Key),
        (".env.js", Named::Key),
        (".secrets.py", Named::Key),
        // A fixed text needs no quotes in these.
        ("secrets.rb", Named::Key),
        ("secrets.pl", Named::Key),
        ("secrets.lua", Named::Key),
        ("Password.vue", Named::Key),
        ("Password.svelte", Named::Key),
        // No program: a copy, a text, data, settings, a list for the shell.
        ("src/secrets.py.bak", Named::Key),
        ("passwords.md", Named::Key),
        ("credentials.json", Named::Key),
        ("secrets.yaml", Named::Key),
        ("secrets.toml", Named::Key),
        ("secrets.ini", Named::Key),
        ("secrets.txt", Named::Key),
        ("secrets.tfvars", Named::Key),
        ("secrets.sh", Named::Key),
        ("secrets.sql", Named::Key),
        ("secrets", Named::Key),
        // Each password that was typed on a line is in these.
        (".bash_history", Named::Key),
        ("home/.zsh_history", Named::Key),
        (".psql_history.bak", Named::Key),
        ("src/order_history.rs", Named::Fine),
        (".dev.vars", Named::Key),
        ("worker/.dev.vars.production", Named::Key),
        (".vault_pass", Named::Key),
        (".vault_pass.txt", Named::Key),
        (".my.cnf", Named::Key),
        // It runs, and people write passwords into it.
        (".envrc", Named::Doubtful),
        // The folder says it too.
        ("secrets/credentials.py", Named::Key),
    ] {
        let parts: Vec<&str> = path.split('/').collect();
        assert_eq!(named(&parts), wanted, "{path}");
    }
}

/// All made up. A `¦` is taken out: others search this file too.
#[test]
fn a_password_in_a_file_with_an_innocent_name_is_found() {
    let hits = [
        // Brackets in quotes are no code.
        "SECRET_KEY = 'django-insecure-7$k(2)x!v9#q&w3e*r5(t6^y8=u1@i0-o4_p+a'",
        "SECRET_KEY = \"q8(z3)m$1&v7^k*x5!b2#n9@c4=d6+f0_g-h\"",
        "\"password\": \"aB3(dE5)gH7[k\"",
        "password: '$aB3dE5gH7kL9'",
        // Names that a skill seldom has.
        "DB_PASS=aB3dE5gH7k",
        "MYSQL_PWD=aB3dE5gH7k",
        "passwort: aB3dE5gH7k",
        "encryption_key: \"aB3dE5gH7kM2\"",
        "jwt_key = 'aB3dE5gH7kM2'",
        "signing_key = aB3dE5gH7kM2",
        "  secret_key_base: 0a1b2c3d4e5f60718293a4b5c6d7e8f901a2b3c4",
        "'key' => 'base64:aB3dE5gH7kM2nP4qR6sT8vW0xY1zA2bC3dE4fG5hJ6k=',",
        "client-key-data: LS0taB3dE5gH7kM2nP4qR6sT8v",
        "\"auth\": \"Z2FyZGVuZXI6c29tbWVyd2llc2U=\"",
        // No name before it.
        "curl -H 'Authorization: Bearer aB3dE5gH7kM2nP4qR6sT8v' x",
        "{\"Authorization\": \"bearer aB3dE5gH7kM2nP4qR6sT8v\"}",
        "Authorization: Basic Z2FyZGVuZXI6c29tbWVyd2llc2U=",
        "curl -u gardener:aB3dE5gH7k https://git.example.com",
        "curl --user 'gardener:aB3dE5gH7k' x",
        "mysqldump -u gardener -paB3dE5gH7k shop",
        "https://hooks.slack¦.com/services/T0AB1CD2E/B0AB1CD2E/aB3dE5gH7kM2nP4qR6sT8vW0",
        "x = \"https://discord¦.com/api/webhooks/123456789012345678/aB3dE5gH7kM2nP4qR6sT8vW0aB3dE5gH7kM2nP4qR6sT8vW0-_aB3d\"",
        "bot = 123456789¦:AAaB3dE5gH7kM2nP4qR6sT8vW0aB3dE5gH7",
        "gardener:aB3dE5gH7k@tcp(192.0.2.1:3306)/shop",
    ];
    for text in hits {
        let text = text.replace('¦', "");
        assert!(secrets::in_text(text.as_bytes()), "{text}");
        // As Windows writes it.
        let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(
            secrets::in_text(&[b"\xff\xfe", &wide[..]].concat()),
            "{text}"
        );
    }
    for text in [
        "SECRET_KEY = os.environ['SECRET_KEY']",
        "SECRET_KEY = 'django-insecure-change-me'",
        "password = \"$(cat /run/secrets/password1A)\"",
        "password = \"%(DB_PASSWORD_2)s\"",
        "password = \"{password}-{number}\"",
        "password: \"${DB_PASSWORD_1a2B}\"",
        "password = get(\"aB3dE5gH7k\")",
        "password: '^(?=.*[A-Z])(?=.*[0-9]{2,})(?=.*[!@#$%]).{12,64}$'",
        "password = \"Please enter 1 Password (8 to 12 signs)!\"",
        "db_pass = db_password",
        "\"key\": \"aB3dE5gH7kM2\"",
        "Authorization: Bearer <your token>",
        "Authorization: Bearer ${TOKEN}",
        "Authorization: Bearer YOUR_TOKEN_1234567890",
        "Authorization: Basic Z2FyZGVuZXI6cGFzc3dvcmQ=",
        "a basic introduction, and the bearer of this",
        "forbearer aB3dE5gH7kM2nP4qR6sT8v",
        // In two parts: GitHub takes no push with one that is whole, not even the example of the
        // documentation.
        concat!(
            "https://hooks.slack.com/services/",
            "T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX"
        ),
        "https://discord.com/api/webhooks/ID/TOKEN",
        "curl -u gardener:password x",
        "mkdir -paB3dE5gH7k",
        "gardener:password@tcp(192.0.2.1:3306)/shop",
        "at 12:30 and 1234567890:12",
        "",
    ] {
        assert!(!secrets::in_text(text.as_bytes()), "{text}");
    }
    for text in [
        "=",
        "password=\"",
        "bearer ",
        "basic ",
        "h",
        "@tcp(",
        " -u ",
        " -p",
        "mysql -p",
        "password=\"(",
        "password=\"{a",
        "discord.com/api/",
    ] {
        let start = std::time::Instant::now();
        secrets::in_text(text.repeat((256 << 10) / text.len()).as_bytes());
        assert!(start.elapsed().as_secs() < 30, "{text}");
    }
}

/// Django makes such a key for each new project.
#[test]
fn a_key_of_django_is_found_whatever_signs_it_has() {
    const SIGNS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*(-_=+)";
    let mut state = 20_261_230u64;
    let mut missed = 0;
    for _ in 0..2_000 {
        let mut key = String::from("SECRET_KEY = 'django-insecure-");
        for _ in 0..50 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            key.push(SIGNS[(state >> 33) as usize % SIGNS.len()].into());
        }
        key.push('\'');
        missed += u32::from(!secrets::in_text(key.as_bytes()));
    }
    assert!(missed <= 40, "{missed}");
}

#[test]
fn a_fixed_value_behind_the_name_of_a_secret_is_found() {
    for text in [
        "password = \"sommerwiese\"",
        "secrets = {\"ssid\": \"garden\", \"password\": \"sommerwiese\"}",
        "const DB_PASSWORD: &str = \"sommerwiese\";",
        "static TOKEN: &[u8] = b\"sommerwiese\";",
        "let apiKey = `sommerwiese`;",
        "'secret' => 'sommerwiese',",
        "PASSWORD =\n    'sommerwiese'",
        "PASSWORD = \"\"\"sommerwiese\"\"\"",
        "config[\"password\"] = \"sommerwiese\"",
        "password := \"sommerwiese\"",
        "ü password = r#\"sommerwiese\"#",
        // The type or the length is between them.
        "var Password string = \"sommerwiese\"",
        "const char password[] = \"sommerwiese\";",
        "char wifi_password[32] PROGMEM = \"sommerwiese\";",
        "public string Password { get; set; } = \"sommerwiese\";",
        "$password = <<<END\nsommerwiese\nEND;",
        // Only spaces or a comma.
        "#define DB_PASSWORD \"sommerwiese\"",
        "#define DB_PASSWORD \\\n    \"sommerwiese\"",
        "#define DB_PASSWORD L\"sommerwiese\"",
        "define('DB_PASSWORD', 'sommerwiese');",
        "define( 'DB_PASSWORD' , 'sommerwiese' );",
        "setenv(\"DB_PASSWORD\", \"sommerwiese\", 1);",
        "setenv(\"DB_PASSWORD\",\n       \"sommerwiese\", 1);",
        "os.environ.setdefault(\"API_TOKEN\", \"sommerwiese\")",
        "os.environ.get(\"API_TOKEN\", b\"sommerwiese\")",
        "strcpy(password, \"sommerwiese\");",
        "f(\"garden\", password, \"sommerwiese\")",
        "mapOf(\"password\" to \"sommerwiese\")",
        "password <- \"sommerwiese\"",
        "f(\"api_token\", \"sommer wiese\")",
        "// ü\nit's; define('DB_PASSWORD', 'sommerwiese')",
    ] {
        assert!(has_fixed_value(text), "{text}");
    }
    for text in [
        "password = input()",
        "password = os.environ[\"DB_PASSWORD\"]",
        "password = \"\"",
        "password = \"\", \"garden\"",
        "password: String,\n    name: \"garden\"",
        "password = \"changeme\"",
        "fn password(name: &str) -> String { let name = \"garden\"; }",
        "let name = \"password\";",
        "get(\"password\", \"\")",
        "get(\"password\", None)",
        "get(\"password\", \"changeme\")",
        "define('DB_PASSWORD', '<your password>');",
        "#define DB_PASSWORD \"${DB_PASSWORD}\"",
        "#define DB_PASSWORD_LENGTH \"garden\"",
        "f(password: str, name: str = \"garden\")",
        "f(password: &str, \"garden\")",
        "var password string\nvar name = \"garden\"",
        "token.kind = \"garden\"",
        "token.kind != \"garden\"",
        "<Password label=\"garden\">",
        "<input type=\"password\" name=\"garden\">",
        "\nask(\"The password \", name)",
        "import secrets\n\"garden\"",
        "/// The value of the secret `garden`.",
        "field(\"api_token\", \"api_token was not specified\")",
        "",
    ] {
        assert!(!has_fixed_value(text), "{text}");
    }
    // Made to take as long as they can: with twice as much of it, twice as long.
    for text in [
        "password=\"",
        "password a =\"\"",
        "password: x = \"\", ",
        "=",
        "=\"",
        " =",
        "password: ",
        "a:\"",
        "\"",
        "password \"\"",
        "password,'' ",
        "password a b c =\"\"",
    ] {
        let start = std::time::Instant::now();
        has_fixed_value(&text.repeat((1 << 20) / text.len()));
        assert!(start.elapsed().as_secs() < 20, "{text}");
    }
}

fn seen(size: u64) -> Seen {
    Seen {
        size,
        time: (1, 2),
        file: (3, size),
    }
}

#[test]
fn the_second_look_says_what_is_new_gone_or_packed_anew() {
    let file = |path: &str, size: u64| File {
        id: 1,
        path: path.to_string(),
        size,
        time: 1,
        run: false,
        private: false,
        seen: seen(size),
        is_rewritten: false,
    };
    let pack = format!("shop/.git/objects/pack/pack-{}.pack", "a".repeat(40));
    let was = |size| Was {
        seen: Some(seen(size)),
        size,
        run: false,
        private: false,
    };
    let sent: BTreeMap<String, Was> = [("shop/a", 1), ("shop/b", 2), ("shop/gone", 3), (&pack, 4)]
        .map(|(path, size)| (path.to_string(), was(size)))
        .into();
    let now = Chosen {
        files: vec![file("shop/b", 5), file("shop/a", 1), file("shop/new", 6)],
        ..Chosen::default()
    };
    let found = compare(&sent, &now);
    assert_eq!(found.anew, ["shop/b", "shop/new"]);
    assert_eq!(found.gone, strings(&["shop/gone", &pack]));
    assert_eq!(found.repacked, strings(&["shop/.git"]));
    assert!(!found.is_nothing());
    let same = Chosen {
        files: vec![file("shop/a", 1)],
        ..Chosen::default()
    };
    let sent = BTreeMap::from([("shop/a".to_string(), was(1))]);
    assert!(compare(&sent, &same).is_nothing());
    // Read as another one than the list had said, or with other rights.
    for other in [
        Was {
            seen: None,
            ..was(1)
        },
        Was {
            run: true,
            ..was(1)
        },
        Was {
            private: true,
            ..was(1)
        },
    ] {
        let sent = BTreeMap::from([("shop/a".to_string(), other)]);
        assert_eq!(compare(&sent, &same).anew, ["shop/a"]);
    }
}
