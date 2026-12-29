//! What looks like a key, a password or a token, by its name or by what is in
//! it. In a skill people keep such files beside the others, and copies of them
//! that an editor made. **When in doubt it stays**, and is named.
//!
//! It is a help and no promise: a password in the middle of a text looks like
//! any other word.

/// So much of a file is looked at.
pub const MOST_READ: usize = 1 << 20;

// ── by its name ──────────────────────────────────────────────────────────────

/// Any part behind a dot: `server.key.bak` too.
#[rustfmt::skip]
const ENDINGS: &[&str] = &[
    "pem", "key", "p8", "p12", "pfx", "pkcs12", "jks", "keystore", "ppk", "kdb", "kdbx", "env",
    "netrc", "gpg", "pgp", "asc", "agekey", "keytab", "ovpn", "tfstate", "tfvars", "jwt",
];

/// A word of the name.
#[rustfmt::skip]
const WORDS: &[&str] = &[
    "credential", "credentials", "creds", "secret", "secrets", "password", "passwords", "passwd",
    "passphrase", "passphrases", "token", "tokens", "apikey", "apikeys", "accesskey",
    "accesskeys", "privatekey", "privatekeys", "secretkey", "secretkeys", "rootkey", "rootkeys",
    "sshkey", "sshkeys", "clientsecret", "clientsecrets", "serviceaccount", "storagestate",
    "htpasswd", "pgpass", "netrc", "npmrc", "pypirc", "kubeconfig", "cookies", "cookiejar",
    "dotenv", "keystore", "keychain", "keyring", "oauth",
];

/// Two words, one behind the other; `key` stands for `keys` too.
#[rustfmt::skip]
const PAIRS: &[(&str, &str)] = &[
    ("api", "key"), ("access", "key"), ("private", "key"), ("secret", "key"), ("root", "key"),
    ("ssh", "key"), ("signing", "key"), ("encryption", "key"), ("master", "key"),
    ("deploy", "key"), ("auth", "key"), ("service", "account"), ("storage", "state"),
    ("id", "rsa"), ("id", "dsa"), ("id", "ecdsa"), ("id", "ed25519"),
];

/// Exactly these, also as `NAME.json` and the like where it is written so.
#[rustfmt::skip]
const NAMES: &[&str] = &[
    "auth.json", "claude.json", "mcp.json", "settings.json", "settings.local.json", "hosts.yml",
    "hosts.yaml", "key", "keys", "key.json", "keys.json", "key.txt", "keys.txt", "key.csv",
    "keys.csv", "key.yaml", "keys.yaml", "key.yml", "keys.yml",
];

/// Texts for people and programs. A word in their name is what they are about,
/// so only a name that is nothing else counts (`secrets.py`, `api-keys.md`).
#[rustfmt::skip]
const TEXTS: &[&str] = &[
    "md", "markdown", "rst", "adoc", "tex", "html", "htm", "py", "js", "mjs", "cjs", "ts", "tsx",
    "jsx", "sh", "bash", "zsh", "fish", "ps1", "rb", "go", "rs", "java", "kt", "c", "h", "cpp",
    "hpp", "cs", "php", "pl", "lua", "swift", "r", "sql", "css", "scss", "vue", "svelte",
];

#[rustfmt::skip]
const FOLDERS: &[&str] = &[
    "secret", "secrets", "credential", "credentials", "creds", "password", "passwords", "token",
    "tokens", "keys", "sshkeys", "apikeys", "privatekeys", "accesskeys", "private",
];

/// Tools whose own folder has keys under any name.
const TOOLS: &[&str] = &[
    "aws", "ssh", "gnupg", "gpg", "kube", "docker", "azure", "gcloud",
];

/// Which part of a path, from its beginning, looks like a key, or is a folder
/// of such. The names have to be good ones already.
pub fn in_path(parts: &[&str]) -> Option<usize> {
    let (file, folders) = parts.split_last()?;
    if let Some(at) = folders.iter().position(|name| {
        let name = without_copy(&name.to_lowercase());
        FOLDERS.contains(&words(&name).concat().as_str())
    }) {
        return Some(at);
    }
    let is_tools = folders.last().is_some_and(|name| {
        let name = without_copy(&name.to_lowercase());
        TOOLS.contains(&name.as_str())
    });
    (is_a_key(file) || (is_tools && !is_text(&without_copy(&file.to_lowercase()))))
        .then_some(folders.len())
}

fn is_text(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, end)| TEXTS.contains(&end))
}

fn is_a_key(name: &str) -> bool {
    // `accessKeys` are two words.
    let mut spaced = String::new();
    let mut was_small = false;
    for c in name.chars() {
        if was_small && c.is_uppercase() {
            spaced.push('_');
        }
        was_small = c.is_lowercase();
        spaced.push(c);
    }
    let split = without_copy(&spaced.to_lowercase());
    let whole = without_copy(&name.to_lowercase());
    let mut parts = whole.split('.');
    let first = parts.next().unwrap_or("");
    if parts.any(|part| ENDINGS.contains(&part)) || NAMES.contains(&whole.as_str()) {
        return true;
    }
    let all = words(&split);
    if is_text(&whole) {
        let stem = words(split.rsplit_once('.').map_or("", |(stem, _)| stem)).concat();
        // Tokens are something else in most programs.
        return !matches!(stem.as_str(), "token" | "tokens")
            && (WORDS.contains(&stem.as_str())
                || PAIRS.iter().any(|(one, other)| {
                    let pair = format!("{one}{other}");
                    stem == pair || stem == format!("{pair}s")
                }));
    }
    let is_vpn = first
        .strip_prefix("wg")
        .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        && whole.ends_with(".conf");
    first == "env"
        || is_vpn
        || all.iter().any(|word| WORDS.contains(&word.as_str()))
        || all.windows(2).any(|two| {
            PAIRS.iter().any(|(one, other)| {
                two[0] == *one && two[1].strip_suffix('s').unwrap_or(&two[1]) == *other
            })
        })
}

fn words(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(String::from)
        .collect()
}

/// `mcp.json` of `mcp.json.bak~`, `mcp (1).json`, `#mcp.json#` and so on.
fn without_copy(name: &str) -> String {
    let name = without_ending(name);
    match name.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() => format!("{}.{end}", without_ending(stem)),
        _ => name.to_string(),
    }
}

fn without_ending(name: &str) -> &str {
    const COPIES: &[&str] = &[
        "bak", "old", "orig", "original", "save", "saved", "swp", "swo", "swn", "tmp", "temp",
        "backup", "copy", "new", "prev",
    ];
    let mut name = name.trim();
    loop {
        let before = name;
        name = name.strip_prefix("copy of ").unwrap_or(name);
        name = name.trim_matches('#').trim_end_matches('~').trim_end();
        if let Some((rest, number)) = name
            .strip_suffix(')')
            .and_then(|name| name.rsplit_once('('))
        {
            if !rest.is_empty() && number.chars().all(|c| c.is_ascii_digit()) {
                name = rest.trim_end();
            }
        }
        if let Some(at) = name.rfind(['.', '-', '_', ' ']) {
            let end = &name[at + 1..];
            let is_number = !end.is_empty() && end.chars().all(|c| c.is_ascii_digit());
            let is_copy = COPIES.contains(&end.trim_end_matches(|c: char| c.is_ascii_digit()));
            if at > 0 && (is_copy || (is_number && name[at..].starts_with('.'))) {
                name = name[..at].trim_end_matches(['-', '_', ' ', '.']);
            }
        }
        if name == before {
            return name;
        }
    }
}

// ── by what is in it ─────────────────────────────────────────────────────────

/// How a token begins, and how many letters, digits, `_`, `-` (and `.` where
/// it says so) have to follow at least.
#[rustfmt::skip]
const TOKENS: &[(&str, usize)] = &[
    ("ghp_", 20), ("gho_", 20), ("ghu_", 20), ("ghs_", 20), ("ghr_", 20), ("github_pat_", 20),
    ("glpat-", 20), ("gldt-", 20), ("glrt-", 20), ("xoxa-", 10), ("xoxb-", 10), ("xoxp-", 10),
    ("xoxr-", 10), ("xoxs-", 10), ("xapp-", 10), ("sk-ant-", 20), ("sk-proj-", 20),
    ("sk-svcacct-", 20), ("sk-or-", 20), ("sk_live_", 16), ("rk_live_", 16), ("sk_test_", 16),
    ("whsec_", 20), ("ya29.", 20), ("AIza", 35), ("npm_", 36), ("pypi-", 40), ("dckr_pat_", 20),
    ("hf_", 30), ("SG.", 40), ("dop_v1_", 40), ("tskey-", 20), ("tcwp_", 20),
    ("AGE-SECRET-KEY-1", 40), ("eyJhbGciOi", 60),
];

/// A private key, or a token that begins as those of the usual services do.
pub fn in_text(text: &[u8]) -> bool {
    let text = &text[..text.len().min(MOST_READ)];
    // As Windows writes it: each letter with a zero.
    if text.starts_with(b"\xff\xfe") || text.starts_with(b"\xfe\xff") {
        let plain: Vec<u8> = text[2..]
            .iter()
            .copied()
            .filter(|byte| *byte != 0)
            .collect();
        return in_plain(&plain);
    }
    in_plain(text)
}

fn in_plain(text: &[u8]) -> bool {
    let is_part = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.');
    let run = |at: usize| {
        text[at..]
            .iter()
            .take(200)
            .take_while(|byte| is_part(byte))
            .count()
    };
    for at in 0..text.len() {
        let rest = &text[at..];
        match rest[0] {
            b'-' if rest.starts_with(b"-----BEGIN ") => {
                let head = &rest[11..rest.len().min(70)];
                if head.windows(11).any(|part| part == b"PRIVATE KEY") {
                    return true;
                }
            }
            b'P' if rest.starts_with(b"PuTTY-User-Key-File-") => return true,
            b'a' | b'A' | b'd' | b'e' | b'g' | b'h' | b'n' | b'p' | b'r' | b's' | b'S' | b't'
            | b'w' | b'x' | b'y' => {
                if at > 0 && text[at - 1].is_ascii_alphanumeric() {
                    continue;
                }
                let is_token = |(start, least): &(&str, usize)| {
                    rest.starts_with(start.as_bytes()) && run(at + start.len()) >= *least
                };
                if TOKENS.iter().any(is_token) {
                    return true;
                }
                // Without a word in it, or it is a name of something.
                let plain = |from: usize, most: usize| {
                    let part = rest.get(from..).unwrap_or(&[]);
                    part.iter()
                        .take(most)
                        .take_while(|byte| byte.is_ascii_alphanumeric())
                        .count()
                };
                if rest.starts_with(b"sk-") && plain(3, 32) == 32 {
                    return true;
                }
                if (rest.starts_with(b"AKIA") || rest.starts_with(b"ASIA"))
                    && rest.len() >= 20
                    && rest[4..20]
                        .iter()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// A part of an address that is more likely a token than a name: one of the
/// known, or many letters and digits without a break.
pub fn is_opaque(name: &str) -> bool {
    in_text(name.as_bytes())
        || name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                word.len() >= 20
                    && word.contains(|c: char| c.is_ascii_digit())
                    && word.contains(|c: char| c.is_ascii_alphabetic())
            })
}
