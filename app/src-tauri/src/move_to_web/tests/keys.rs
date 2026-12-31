//! Keys in skills, agents and commands, by their names and by what is in them.

use super::*;
use crate::move_to_web::doubt::is_clear;
use crate::move_to_web::keys::{blanked, in_path, in_text, is_doubtful, is_opaque, is_packed};

/// Letters as if made by chance, the same each time.
fn chance(count: usize) -> String {
    let letters = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut state = 20_261_229_u64;
    let next = |_| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        char::from(letters[(state >> 33) as usize % letters.len()])
    };
    (0..count).map(next).collect()
}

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
        format!("-----BEGIN {} KEY-----\\n{}", "PRIVATE", chance(64)),
        format!(
            "-----BEGIN OPENSSH {} KEY-----\n  {}\n",
            "PRIVATE",
            chance(64)
        ),
        format!(
            "---- BEGIN SSH2 ENCRYPTED {} KEY ----\nComment: x\n{}",
            "PRIVATE",
            chance(64)
        ),
        format!(
            "PuTTY-User-Key-File-3: ssh-ed25519\nPublic-Lines: 2\n{}",
            chance(64)
        ),
        // The head of a JWT can begin with anything.
        format!("eyJ0eXAiOi{}.eyJ{}.{}", chance(30), chance(60), chance(40)),
        format!("eyJraWQiOi{}.eyJ{}.{}", chance(30), chance(60), chance(40)),
        long("GOCSPX-", 7),
        long("gsk_", 13),
        long("hvs.", 20),
        long("xai-", 20),
        long("xoxe-", 9),
        long("xoxd-", 9),
        long("1//0", 15),
        long("glsa_", 9),
        long("ntn_", 11),
        long("lin_api_", 10),
        long("shpat_", 8),
        long("ATATT3x", 20),
        format!("dapi{}", "0a1b2c3d".repeat(4)),
        format!("aws_secret_access_key = {}", chance(40)),
        format!("AWS_SECRET_ACCESS_KEY={}", chance(40)),
        format!("DefaultEndpoint=x;AccountKey={}==", chance(86)),
        format!("\"password\": \"{}\"", chance(24)),
        format!("password: {}", chance(16)),
        format!("client-secret = '{}'", "0a1b2c3d".repeat(4)),
        format!("postgres://app:{}@db.example.com/x", chance(24)),
    ]
}

#[test]
#[rustfmt::skip]
fn files_of_keys_and_their_copies_are_known_by_name() {
    #[rustfmt::skip]
    let keys = [
        "credentials.json", "credentials.json.bak", "credentials.json~", "credentials.bak.json", "credentials.json.tmp.4711",
        "credentials (1).json", "credentials-old.json", "#credentials.json#", "Copy of credentials.json", "credentials", "aws_credentials",
        "id_rsa", "id_rsa.bak", "id_rsa.old", "id_ed25519~", "id_ed25519_sk", "id_ecdsa_sk", "my_id_rsa", "id_rsa.bak.old~",
        "server.key", "server.key.bak", "server.pem.old", "key.pem~", "server.pem.1", "env",
        "mcp.json.2026-12-28", "auth.json.2026-12-28", "auth.json-20261228", "id_rsa_2026-12-28T10:00:00Z", "settings.json.disabled", "auth.json.1.gz",
        "privkey.txt", "pass.txt", "rclone.conf", "my.cnf", "s3cfg", "logins.json", "key4.db", "env~", "env.local", "env.production", "prod.env", "prod.env.bak",
        "dotenv", "credentials.csv", "accessKeys.csv", "rootkey.csv", "tokens.json", "token.pickle", "auth.json", "auth.json.bak", "api_key", "apikey.txt",
        "api-key.txt", "api_keys.txt", "APIKey.txt", "client_secret.json", "client_secret_123.apps.example.com.json", "service-account.json",
        "serviceAccountKey.json", "git-credentials", "npmrc", "pypirc", "pgpass", "htpasswd", "kubeconfig", "mcp.json", "mcp (2).json", "mcp-old.json",
        "claude.json", "settings.json", "settings.local.json.bak", "cookies.txt", "storageState.json", "storage_state.json", "wg0.conf", "private.asc", "secret.gpg",
        "session.key", "secrets.env", "secrets.py", "secrets.py.bak", "passwords.csv", "passwords.md", "SECRETS.YAML", "hosts.yml", "key", "keys.json", "a.p12", "vault.kdbx",
        // Folders, and copies of them.
        "secrets/a.txt", "Secrets.bak/a.md", "credentials/a", "keys/a", "a/private/b", "secrets-old/x.md", "aws/config", "a/ssh/config", "aws.bak/config",
        // Not every example, and not every file of a design.
        "secrets/example.json", "tokens/alice.json", "tokens/theme-secret.json", "oauth-tokens.json", "design-secrets.json", "docker/config.json",
        "tokens/colors/credentials.json",
        // Stores of keys, whatever else their name says.
        "example.p12", "example.com.pfx", "sample-keystore.jks", "example.kdbx", "template.der", "template.jceks", "sample.bks", "example.pk8",
        "docker/Dockerfile.p12", "docker/compose.key.yml", "tokens/dark.p12", "tokens/dark.jks.json", "design-tokens.key.json",
        // In `docker` these are the real ones.
        "docker/compose.env", "docker/docker-compose.env", "docker/.env.compose", "docker/compose.secrets.yml", "docker/Dockerfile.env",
        "docker/.env.example", "docker/compose.env.yml", "docker/compose-environment.yaml", "docker/compose.passwords.yml", "docker/compose-pwd.yml",
        "docker/composeApiKey.yml", "docker/compose.yml.env", "docker/compose.json", "docker/compose", "docker/Dockerfile.secret", "docker/Dockerfile-token",
        "docker/config.example.json", "secrets/docker/Dockerfile", "docker.bak/Dockerfile", "docker/mydockerfile", "docker/compose-mykey.yml", "docker/compose-pem.yml",
        "docker/compose.kubeconfig.yml", "docker/dockerfiles.csv",
        // What is no more on the short list.
        "example.env", "prod.env.example", ".env.example.bak", "env.example.json", "credentials.json.example", "credentials.example.json", "secrets.yaml.template",
        "id_rsa.sample", "aws/template.yaml", "aws/.env.example", "aws/dark-tokens.json", "tokens/light", "tokens/font.yaml", "tokens/dark.json.bak", "design-tokens-pass.json",
    ];
    for name in keys {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert!(in_path(&parts).is_some() && !is_doubtful(&parts), "{name}");
    }
    // What skills are made of.
    #[rustfmt::skip]
    let others = [
        "SKILL.md", "LICENSE.txt", "scripts/peel.sh", "scripts/tokenizer.py", "token_counter.py", "tokens.css", "token.py", "tokenizer.json", "reset-password.md",
        "authentication.md", "secrets-management.md", "api-key-rotation.md", "environment.md", "env.py", "keyboard.json", "monkey.png", "keynote.pdf",
        "package.json", "config.json", "config.yaml", "requirements.txt", "data.csv", "turkey.txt", "aws/setup.md", "docker/build.sh", "docs/aws.md", "images/a.png",
        "template.docx", "compose.md", "schema.xsd", "newsletter.txt", "old", "copy.txt", "v1.2/notes.txt", "wgpu.conf", "id.txt", "a.b.c",
    ];
    for name in others {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert_eq!(in_path(&parts), None, "{name}");
        assert!(!is_doubtful(&parts), "{name}");
    }
    // These go if nothing is found in them.
    for name in [
        ".env.example", ".env.sample", ".env.template", "env.example", "env.sample", "env.template", "a/b/.env.example", "docker/Dockerfile", "docker/Dockerfile.dev",
        "a/docker/dockerfile-slim", "docker/docker-compose.yml", "docker/compose.yaml", "docker/compose.override.yml", "docker/dev-compose.yml",
        "tokens/colors.json", "tokens/dark/theme.json", "tokens/dark.json", "design-tokens.json", "color.tokens.json",
    ] {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert!(in_path(&parts).is_none() && is_doubtful(&parts), "{name}");
    }
    // Nothing in their name is one of keys, but people write passwords into them.
    for name in [
        "compose.yml", "docker-compose.yaml", "a/compose.override.yml", "Dockerfile", "a/Dockerfile.dev", "compose.auth.yml", "deploy/docker-compose.prod.yml",
    ] {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert!(in_path(&parts).is_none() && is_doubtful(&parts), "{name}");
    }
    // Beside keys, or if it says that it has some, it stays in any case.
    for name in ["secrets/compose.yml", "aws/compose.yml", "compose.secrets.yml", "Dockerfile.env"] {
        let parts: Vec<&str> = ["peel"].into_iter().chain(name.split('/')).collect();
        assert!(in_path(&parts).is_some() && !is_doubtful(&parts), "{name}");
    }
    // A name that is a token itself.
    let name = format!("{}.txt", tokens()[0]);
    assert_eq!(in_path(&["peel", "a", &name]), Some(2));
}

/// In a file whose name is one of keys, more is a finding than elsewhere.
#[test]
fn a_file_with_a_doubtful_name_is_only_clear_without_any_value() {
    let long = chance(32);
    let found = [
        "POSTGRES_PASSWORD=Sommer2024!",
        "SMTP_PASS=Sommer2024",
        "db_pwd: Sommer2024",
        "DB_PWD=x",
        "STRIPE_KEY=abc",
        "ENCRYPTION_KEY=\"correct horse\"",
        "signingKey: 'abc'",
        "\"encryption-key\" : \"abc\"",
        "export API_KEY = abc",
        "# API_KEY=abc",
        "API_KEY_2=abc",
        "DB_PASSWORD_PROD=abc",
        "PASSWORD=12345678",
        "PASSWORD=postgres",
        "PASSWORD=#Sommer2024",
        "PASSWORD=$2y$05$abcdefgh",
        "PASSWORD=$ommer",
        "PASSWORD=${PASSWORD:-Sommer2024}",
        "PASSWORD=${A}Sommer",
        "PASSWORD=${PASSWORD-Sommer2024}",
        "command: run ${PASSWORD:-Sommer2024} now",
        "PASSWORD=пароль",
        "PASSWORD=your-пароль",
        "PASSWORD=yourSommer2024",
        "PASSWORD=example-Sommer2024",
        "PASSWORD=<Sommer2024>",
        "PASSWORD=changeme Sommer2024",
        "PASSWORD=!!??",
        "PASSWORD=\"\n",
        "password:\n  Sommer2024\n",
        "password: |\n  Sommer2024\n",
        "passwords:\n  - Sommer2024\n",
        "{\"password\":\n\"Sommer2024\"}",
        "keys: [\"your-key\", \"abc\"]",
        "keys: [\n\"abc\"]",
        "{\\\"password\\\":\\\"Sommer2024\\\"}",
        "A=1\r\nPASSWORD=Sommer2024\r\n",
        "# a\rENV API_KEY abc",
        "keys: [\"your-key\", \"Sommer\"]",
        "ENV API_KEY abc",
        "RUN login --password Sommer2024",
        "machine git.example.org login me password Sommer2024",
        "machine git.example.org\n  login me\n  password Sommer2024",
        "Authorization: Basic c29tbWVy",
        "curl -H \"Authorization: Bearer abc\"",
        "URL=redis://:Sommer2024@db:6379",
        "URL=postgres://app:Sommer@db/x",
        "SECRET_KEY_BASE=abc",
    ];
    for text in found.map(String::from).into_iter().chain([
        format!("{{\"t\": \"{long}\"}}"),
        format!(".example.org\tTRUE\t/\tTRUE\t1900000000\tid\t{long}"),
        format!("admin:$2y$05${long}"),
        format!("anything {}", "0a1b2c3d".repeat(4)),
        // In short lines, which count for nothing elsewhere.
        format!("-----BEGIN {} KEY-----\nabc\ndef", "PRIVATE"),
    ]) {
        assert!(!is_clear(text.as_bytes()), "{text}");
    }
    for data in [
        &b"\xff\xfeA\0=\0"[..],
        b"A=\xe9t\xe9",
        b"A=1\0",
        b"PK\x03\x04",
        b"\x30\x82\x04\xa4",
    ] {
        assert!(!is_clear(data), "{data:?}");
    }

    for text in [
        "",
        "PASSWORD=\nAPI_KEY=\n",
        "API_KEY=\"\"",
        "API_KEY=   # from the console",
        "API_KEY=your-key-here",
        "API_KEY=your_github_token  # forty letters",
        "API_KEY=\"YOUR API KEY\"",
        "API_KEY=<your-key>",
        "API_KEY=<password>",
        "API_KEY=changeme",
        "API_KEY=change-me",
        "API_KEY=xxxxxxxxxxxx",
        "API_KEY=s¦k-xxxxxxxx",
        "API_KEY=s¦k-ant-api03-your-key-goes-here",
        "API_KEY=...",
        "API_KEY=********",
        "DB_PASSWORD=password",
        "PASSWORD=${POSTGRES_PASSWORD}",
        "PASSWORD=${POSTGRES_PASSWORD:?is missing}",
        "PASSWORD=${POSTGRES_PASSWORD:-}",
        "PASSWORD=${POSTGRES_PASSWORD:-changeme}",
        "PASSWORD=$POSTGRES_PASSWORD",
        "RUN TOKEN=$TOKEN npm ci",
        "token: {{ .Values.token }}",
        "usePassword: false",
        "Authorization: Bearer <token>",
        "curl -H \"Authorization: Bearer $TOKEN\"",
        "URL=postgres://user:password@localhost:5432/app",
        "URL=postgres://localhost:5432/app",
        "PORT=5432\nLOG_LEVEL=debug\nPUBLIC_URL=https://example.com",
        "secrets:\n  - db_password\n",
        "secrets:\n  db_password:\n    file: ./db.txt\n",
        "FROM node:22-slim@sha256:0a1b2c3d0a1b2c3d0a1b2c3d0a1b2c3d0a1b2c3d0a1b2c3d0a1b2c3d0a1b2c3d\nARG API_KEY\nENV PATH=/usr/local/bin:$PATH",
        "{\"color\": {\"key\": {\"value\": \"#1A2b3C\"}, \"dark\": \"{color.red.500}\"}}",
        "# Get your API key: https://console.vendor.io/settings/keys",
    ] {
        // No scanner is to find a whole one in the source, not even one that is made up.
        let text = text.replace('¦', "");
        assert!(is_clear(text.as_bytes()), "{text}");
    }
    // Each of the words by which a value is known as a token elsewhere.
    for token in tokens() {
        assert!(!is_clear(token.as_bytes()), "{token}");
    }
}

/// Not everybody writes a password right behind its name.
#[test]
fn a_value_is_found_wherever_it_stands_to_its_name() {
    for text in [
        // Arguments one by one.
        "command: [\"x\", \"--password\", \"Sommer2024\"]",
        "command: ['redis-server', '--requirepass', 'Sommer2024']",
        "CMD [\"x\",\"--api-key\",\"abc\"]",
        "command: [x, --password, Sommer2024]",
        "command: [\"x\", \"-password\", \"Sommer2024\"]",
        "command:\n  - x\n  - --password\n  - Sommer2024\n",
        "command:\n  - \"--password\"\n  # the old one\n  - \"Sommer2024\"\n",
        "[\n  \"--password\",\n  \"Sommer2024\"\n]",
        "command: [\n  --password,\n  Sommer2024\n]",
        "RUN x --password \\\n  Sommer2024",
        "RUN x --password changeme --token Sommer2024",
        // On a line further down.
        "passwords:\n  - your-key\n  - Sommer2024\n",
        "passwords:\n- your-key\n\n# another\n- Sommer2024\n",
        "password:\n  # the one of the house\n  Sommer2024\n",
        "password: # the one of the house\n  Sommer2024\n",
        "PASSWORD=\\\nSommer2024",
        "ENV PASSWORD= \\\r\n  Sommer2024",
        "PASSWORD=\"\"\"\nSommer2024\n\"\"\"",
        // The name is a value itself.
        "- name: SMTP_PASS\n  value: Sommer2024",
        "- name: SMTP_PASS\n  # of the house\n  value: \"Sommer2024\"",
        "- value: Sommer2024\n  name: SMTP_PASS",
        "- {name: SMTP_PASS, value: Sommer2024}",
        "{\"name\": \"SMTP_PASS\", \"value\": \"Sommer2024\"}",
        "\"Key\": \"SMTP_PASS\",\n\"Value\": \"Sommer2024\"",
        // Other names.
        "PASSCODE=Sommer2024",
        "WIFI_PSK=Sommer2024",
        "CREDS=Sommer2024",
        "SECRET_VALUE=Sommer2024",
        "TOKEN_GITHUB=Sommer2024",
        "tokenGithub: Sommer2024",
        "API_KEY_GITHUB=Sommer2024",
        "PASSWORD_EU=Sommer2024",
        "DB_PASSWORD_1A=Sommer2024",
        "DB_PASS_EU=Sommer2024",
        "- name: PASSWORD_EU\n  value: Sommer2024",
    ] {
        assert!(!is_clear(text.as_bytes()), "{text}");
    }
    for text in [
        "command: [\"x\", \"--password\", \"$PASSWORD\", \"--port\", \"80\"]",
        "command: [\"x\", \"--password\", \"${PASSWORD:?is missing}\"]",
        "command: [\"x\", \"--no-password\", \"--port\", \"80\"]",
        "command: [\"x\", \"--no-password\"]\nports:\n  - \"80:80\"",
        "command:\n  - --password\n  - ${PASSWORD:?is missing}\n  - --port\n  - \"80\"",
        "command:\n  - --no-password\n  - --port\n",
        "passwords:\n  - your-key\n  # another\n  - changeme\nports:\n  - 80:80\n",
        "secrets:\n  - source: db\n    target: /run/db\n  - db_password\nports:\n  - 80:80\n",
        "secrets:\n  db:\n    file: ./db.txt\n  other:\n    external: true\n",
        "ENV PASSWORD=changeme \\\n  PORT=80",
        "ENV PASSWORD= \\\n  PORT=80",
        "- name: SMTP_PASS\n  value: changeme\n- name: PORT\n  value: 80",
        "- name: SMTP_PASS\n  valueFrom: x\n- name: PORT\n  value: 80",
        "- {name: SMTP_PASS, value: \"${SMTP_PASS}\"}",
        "- {name: SMTP_PASS, value: ${SMTP_PASS}}",
        "- name: PORT\n  value: 80\n- name: SMTP_PASS\n  value: ${SMTP_PASS}",
        "POSTGRES_PASSWORD_FILE=/run/secrets/db",
        "TOKEN_URL=https://example.com/token",
        "PASSWORD_MIN_LENGTH=12",
        "TOKEN_GITHUB=your-token\nPASSWORD_EU=",
        "image: example/secrets-init:1.2",
        "image: example/token-refresher:1.2",
        "RUN x --password \\\n  $PASSWORD",
        "secrets:\n  db:\n    - anything\n",
    ] {
        assert!(is_clear(text.as_bytes()), "{text}");
    }
}

/// Nothing with which a comment can begin makes a value one.
#[test]
fn a_value_that_begins_as_a_comment_does_is_found() {
    let mut seed = 7u64;
    let mut random = |many: usize| -> String {
        let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            letters[(seed >> 33) as usize % letters.len()] as char
        };
        // One digit at least, or it can be two words.
        format!(
            "{}7{}",
            next(),
            (2..many).map(|_| next()).collect::<String>()
        )
    };
    let mut values = vec!["Sommer2024".to_string()];
    for many in [12, 16, 24, 32, 44] {
        values.extend((0..200).map(|_| random(many)));
    }
    for sign in [
        "/", "//", "/*", "#", "##", ";", "*", "-", "--", "<!--", "%", "!",
    ] {
        for value in &values {
            for text in [
                format!("password:\n  {sign}{value}\n"),
                format!("password: # of the house\n  {sign}{value}\n"),
                format!("password: {sign}{value}\n"),
                format!("PASSWORD={sign}{value}\n"),
                format!("PASSWORD=\\\n{sign}{value}\n"),
                format!("PASSWORD=changeme {sign}{value}\n"),
                format!("RUN x --password \\\n  {sign}{value}\n"),
                format!("RUN x --password {sign}{value}\n"),
                format!("command: [\"x\", \"--password\", \"{sign}{value}\"]"),
                format!("command:\n  - --password\n  - {sign}{value}\n"),
                format!("passwords:\n  - your-key\n  - {sign}{value}\n"),
                format!("- name: SMTP_PASS\n  value: {sign}{value}\n"),
            ] {
                assert!(!is_clear(text.as_bytes()), "{text}");
            }
        }
    }
    for text in ["PASSWORD=\\\naB3dE5=", "password: <!--Sommer-->"] {
        assert!(!is_clear(text.as_bytes()), "{text}");
    }
    for text in [
        "password:\n  // of the house\n  changeme\n",
        "password:\n  #\n  ## of the house\n  changeme\n",
        "password: changeme # of the house\n",
        "RUN x --password \\\n  # of the house\n  changeme\n",
        "RUN x --no-password --port=80 -v",
    ] {
        assert!(is_clear(text.as_bytes()), "{text}");
    }
}

/// Chance writes `your` too.
#[test]
fn a_token_is_only_made_up_if_all_of_it_is() {
    let real = chance(24);
    for text in [
        format!("ghp_{}yOur{}", &real[..12], &real[12..]),
        format!("gh¦p_example{real}"),
        format!("glpat-{}-your-{}", &real[..8], &real[8..16]),
        format!("gl¦pat-your-{}", &real[..15]),
        format!("hf_{real}dummy{}", &real[..8]),
        format!("AK¦IA{}", "Q3YOUR7PLM2XKD5T"),
        format!("AIza{real}insert{}", &real[..8]),
        format!("s¦k-ant-api03-placeholder-{real}"),
        format!("ghp_{real}12345678"),
        format!("ghp_{real}xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
        format!(
            "-----BEGIN {} KEY-----\n{}YOUR{}\n",
            "PRIVATE",
            real,
            chance(36)
        ),
        format!("password = {}Your{}", &real[..12], &real[12..]),
    ] {
        let text = text.replace('¦', "");
        assert!(in_text(text.as_bytes()), "{text}");
    }
    for text in [
        "gh¦p_yourtokenyourtokenyourtoken",
        "gh¦p_YourGithubTokenGoesHere",
        "gh¦p_abcdefghijklmnopqrstuvwxyz1234567890",
        "s¦k-ant-api03-xxxxxxxxxxxxxxxxxxxxxxxx",
        "gl¦pat-INSERT-YOUR-TOKEN-HERE",
        "h¦f_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
    ] {
        let text = text.replace('¦', "");
        assert!(!in_text(text.as_bytes()), "{text}");
    }
}

#[test]
fn keys_are_found_in_a_text() {
    for token in tokens() {
        for text in [
            token.clone(),
            format!("run it with KEY={token}\nand so on"),
            format!("{{\"a\": {token}}}"),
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
        "gh¦p_xxxx, s¦k-ant-..., n¦pm_install_everything",
        "a task-force-of-many-people-in-one-room-or-two",
        "class=\"sk-loading-spinner-of-the-large-kind\"",
        "Keep the private key in a safe.",
        // Plainly examples.
        "AWS_ACCESS_KEY_ID=AK¦IAIOSFODNN7EXAMPLE",
        "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "aws_secret_access_key = je7MtGbClwBF/2Zp9Utk/h3yCo8nvbEXAMPLEKEY",
        "AK¦IAXXXXXXXXXXXXXXXX",
        "gh¦p_your_github_token",
        "GITHUB_TOKEN=gh¦p_<your token of forty letters and digits>",
        "gh¦p_example1234567890",
        "s¦k-ant-api03-your-key-goes-here",
        "s¦k-ant-placeholder-not-a-key",
        "OPENAI_API_KEY=s¦k-proj-your-api-key-goes-here",
        "SLACK_BOT_TOKEN=xo¦xb-your-bot-token",
        "xo¦xb-1234567890-your-token",
        "s¦k_test_your_key_goes_here",
        "t¦skey-auth-your-key-goes-here",
        "w¦hsec_your_signing_secret_here",
        "e¦yJhbGciOiJIUzI1NiJ9.e¦yJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIn0",
        // And what people write in manuals and programs.
        "\"password\": \"SecurePass123!\"",
        "\"password\": \"P@ssw0rd123!\"",
        "password: \"T3stP4ssw0rd\"",
        "token = k8sV1Api2Get3(req)",
        "password: \"correct-horse-battery-staple\"",
        "password = os.environ[\"DB_PASSWORD_2\"]",
        "const token = getUserInfoV2Ab(req)",
        "apiKey: process.env.API_KEY_V2,",
        "token: ${{ secrets.NPM_TOKEN_2A }}",
        "api_key=<YOUR_API_KEY>",
        "secret: kubernetes-dashboard-csrf",
        "\"next_token\": \"Ab3dE6gH9jK2mN5pQ8rT\"",
        "postgres://user:password@localhost:5432/app",
        "h¦vs.is_the_beginning_of_a_vault_token",
    ] {
        // For the secret scan, which would take some of them for real ones.
        let text = text.replace('¦', "");
        assert!(!in_text(text.as_bytes()), "{text}");
    }
    for text in [
        format!("ghp_{}", "x".repeat(36)),
        format!(
            "`-----BEGIN {} KEY-----` is how it begins, and /usr/share/doc says more.",
            "PRIVATE"
        ),
        format!(
            "-----BEGIN {} KEY-----\nMIIEpAIBAAKCAQEA...\n-----END",
            "PRIVATE"
        ),
    ] {
        assert!(!in_text(text.as_bytes()), "{text}");
    }
    // An example beside it, or a word in it, does not make a real one harmless.
    for text in [
        format!("AK¦IAIOSFODNN7EXAMPLE and {}", tokens()[0]),
        format!("{}-example", tokens()[4]),
        format!("{{\"text\":\"use\\n{}\"}}", tokens()[0]),
        format!("xo¦xb-123456789012-1234567890123-{}", chance(24)),
    ] {
        let text = text.replace('¦', "");
        assert!(in_text(text.as_bytes()), "{text}");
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

#[test]
fn a_text_is_shown_without_the_token_in_it() {
    let token = tokens().remove(0);
    assert_eq!(blanked("Water the  beans"), "Water the  beans");
    assert_eq!(
        blanked(&format!("use {token}, please")),
        "use [\u{2026}] please"
    );
    let several = format!("password = {} it is", chance(24));
    assert_eq!(blanked(&several), "[\u{2026}]");
}

#[test]
fn packed_files_are_known_by_their_beginning() {
    let tar = [&[0; 257][..], b"ustar\0"].concat();
    for packed in [&b"PK\x03\x04.."[..], b"\x1f\x8b\x08", b"BZh9", &tar] {
        assert!(is_packed(packed));
    }
    assert!(!is_packed(b"PK is a name") && !is_packed(b""));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_has_the_name_of_a_key_goes_if_there_is_none_in_it() {
    let world = World::filled();
    let token = tokens().remove(0);
    let clean = [
        "skills/peel/.env.example",
        "skills/peel/docker/Dockerfile",
        "skills/peel/tokens/colors.json",
    ];
    for path in clean {
        world.write(path, "KEY=your-key-here\n");
    }
    for (name, data) in [
        ("env.sample", token.clone().into_bytes()),
        ("a/.env.sample", b"DB_PWD=Sommer2024\n".to_vec()),
        (
            "docker/compose.yml",
            b"db_pwd: Sommer2024 tcw-mark\n".to_vec(),
        ),
        // Outside of `docker` too.
        ("compose.yml", b"db_pwd: Sommer2024 tcw-mark\n".to_vec()),
        (
            "tokens/dark.json",
            format!("{{\"t\":\"{}\"}}", chance(16)).into_bytes(),
        ),
        // Nobody can say that there is none in these.
        ("env.example", vec![b'x'; (64 << 10) + 1]),
        ("env.template", b"PK\x03\x04tcw-mark".to_vec()),
        ("c/env.template", b"A=\xff\xfe\n".to_vec()),
        ("example.p12", b"tcw-mark".to_vec()),
        ("docker/compose.env", b"tcw-mark".to_vec()),
        (".env.example.local", b"tcw-mark".to_vec()),
        ("tokens/alice.json", b"tcw-mark".to_vec()),
        (".env.example/a.md", b"tcw-mark".to_vec()),
    ] {
        let at = if name.starts_with(".env.example/") {
            "skills/peel/b"
        } else {
            "skills/peel"
        };
        world.write(&format!("{at}/{name}"), data);
    }
    // An archive with another name goes, and is counted.
    world.write("skills/peel/more.bin", &b"PK\x03\x04 and so on"[..]);
    let there = world.look().await;
    let peel = &there.skills[0];
    #[rustfmt::skip]
    assert_eq!(
        peel.files,
        [".env.example", "SKILL.md", "docker/Dockerfile", "more.bin", "scripts/peel.sh", "tokens/colors.json"]
    );
    assert_eq!(peel.not_looked, 1);
    let mut stays: Vec<(&str, Why)> = peel
        .stays
        .iter()
        .map(|one| (one.name.as_str(), one.why))
        .collect();
    stays.sort_unstable();
    #[rustfmt::skip]
    assert_eq!(
        stays,
        [
            (".env.example.local", Why::Hidden), ("a/.env.sample", Why::HasKey), ("b/.env.example/", Why::Hidden),
            ("c/env.template", Why::Key), ("compose.yml", Why::HasKey), ("docker/compose.env", Why::Key), ("docker/compose.yml", Why::HasKey),
            ("env.example", Why::Key), ("env.sample", Why::HasKey), ("env.template", Why::Key), ("example.p12", Why::Key),
            ("tokens/alice.json", Why::Key), ("tokens/dark.json", Why::HasKey),
        ]
    );
    let mut copying = world.begin().await;
    let all = world.all(&mut copying).await;
    assert!(clean.iter().all(|path| paths(&all).contains(path)));
    assert_eq!(stayed(&copying), []);

    // And it is looked at again.
    for data in [
        token.into_bytes(),
        vec![b'x'; (64 << 10) + 1],
        b"DB_PWD=Sommer2024\n".to_vec(),
        b"A=\xff\n".to_vec(),
    ] {
        let world = World::filled();
        world.write(clean[0], "KEY=\n");
        let mut copying = world.begin().await;
        world.write(clean[0], data);
        world.all(&mut copying).await;
        assert!(stayed(&copying).contains(&(clean[0].to_string(), StayedWhy::HasKey)));
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn tokens_outside_of_skills_are_blanked_or_told() {
    let world = World::filled();
    let token = tokens().remove(0);
    let path = format!("{FOLDER}/{SECOND}.jsonl");
    // It would be cut in the middle of the token.
    let long = format!("use {token} and {} {token}", "a".repeat(60));
    world.write(&path, conversation(&long, None));
    world.write(&format!("skills/peel/{token}.txt"), "x");
    world.write(&format!("agents/{token}.md"), "x");
    let mut known = known();
    for (text, has_key) in [
        ("Water the beans.", false),
        (&format!("Use {token}."), true),
    ] {
        known.instructions = Some(text.to_string());
        let there = inventory::look(&world.inside(), &known).await.unwrap();
        assert_eq!(there.instructions_have_key, has_key);
        let shown = serde_json::to_string(&there).unwrap();
        assert!(!shown.contains("ghp_"), "{shown}");
        assert!(shown.contains("use [\u{2026}] and aaa"), "{shown}");
        for knows in [true, false] {
            let choice = Choice {
                instructions: true,
                knows,
                ..Choice::default()
            };
            let chosen = plan::choose(&world.inside(), &known, &choice, None).await;
            let refused = (has_key && !knows).then_some(MoveError::NotAgreed);
            assert_eq!(chosen.err(), refused);
        }
    }
    // The conversation itself goes: somebody has ticked it.
    let mut copying = world.begin().await;
    assert!(paths(&world.all(&mut copying).await).contains(&path.as_str()));
}

/// Going through the whole list for each of them took minutes.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn many_files_with_a_key_take_no_longer_than_others() {
    use std::io::Write;
    const COUNT: usize = 60_000;
    let world = World::new();
    let pack = |name: &str, write: &dyn Fn(&mut dyn Write)| {
        let mut data = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        write(&mut data);
        put(&world.home, name, data.finish().unwrap())
    };
    let token = tokens().remove(0);
    let path = |n: usize| match n % 2 {
        0 => format!("agents/{n}.md"),
        _ => format!("skills/{n}/SKILL.md"),
    };
    let list = pack("list", &|to| {
        for n in 0..COUNT {
            write!(to, "f\t{}\t1\t644\t1\t1:{n}\t{}\0", token.len(), path(n)).unwrap();
        }
        to.write_all(b"end\t0\0").unwrap();
    });
    let files = pack("files", &|to| {
        for n in 0..COUNT {
            let mut head = tar::Header::new_gnu();
            head.set_path(path(n)).unwrap();
            head.set_size(token.len() as u64);
            head.set_mode(0o600);
            head.set_cksum();
            to.write_all(head.as_bytes()).unwrap();
            let mut data = token.clone().into_bytes();
            data.resize(512, 0);
            to.write_all(&data).unwrap();
        }
        to.write_all(&[0; 10_240]).unwrap();
    });
    world.instead("-ignore_readdir_race", &format!("cat '{}'", list.display()));
    world.instead(
        "--hard-dereference",
        &format!("head -c \"$3\" >/dev/null; cat '{}'", files.display()),
    );
    let inside = world.inside();
    let known = known();
    // It holds the thread, so no timeout would end it.
    let started = std::time::Instant::now();
    let there = inventory::look(&inside, &known).await.unwrap();
    let took = started.elapsed();
    println!("{took:?}");
    assert!(took < std::time::Duration::from_secs(40), "{took:?}");
    assert_eq!(there.not_copied.left[&Why::HasKey].files as usize, COUNT);
}
