//! What looks like a key, a password or a token, by its name or by what is in
//! it. In a skill people keep such files beside the others, and copies of them
//! that an editor made. **When in doubt it stays**, and is named.
//!
//! It is a help and no promise: a password in the middle of a text looks like
//! any other word.

/// So much of a file is looked at.
pub const MOST_READ: usize = 1 << 20;
/// A file that only goes because nothing was found in it is a small text.
pub const MOST_DOUBTED: u64 = 64 << 10;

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
    "dotenv", "keystore", "keychain", "keyring", "oauth", "privkey", "privkeys", "s3cfg",
    "databrickscfg", "terraformrc",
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
    "keys.csv", "key.yaml", "keys.yaml", "key.yml", "keys.yml", "pass", "pass.txt", "pwd.txt",
    "pw.txt", "logins.json", "key4.db", "my.cnf", "rclone.conf",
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

/// Files that show what the real one looks like.
const SAMPLES: &[&str] = &[
    "example", "examples", "sample", "samples", "template", "tmpl", "tpl",
];

/// In design, a token is a colour or a size.
#[rustfmt::skip]
const DESIGN: &[&str] = &[
    "design", "color", "colors", "colour", "colours", "palette", "typography", "font", "fonts",
    "spacing", "size", "sizes", "sizing", "radius", "radii", "border", "borders", "shadow",
    "shadows", "theme", "themes", "light", "dark", "semantic", "primitive", "primitives",
    "motion", "elevation", "opacity", "breakpoints",
];

/// Which part of a path, from its beginning, looks like a key, or is a folder
/// of such.
pub fn in_path(parts: &[&str]) -> Option<usize> {
    if parts.iter().any(|part| in_text(part.as_bytes())) {
        return parts.iter().position(|part| in_text(part.as_bytes()));
    }
    like_a_key(parts).filter(|_| !is_doubtful(parts))
}

/// Its name is one of keys, but most likely it has none: an example, a
/// `Dockerfile`, the colours of a design. It goes if it was looked into and
/// nothing was found.
pub fn is_doubtful(parts: &[&str]) -> bool {
    let Some((file, folders)) = parts.split_last() else {
        return false;
    };
    let folder_of = |name: &&str| words(&without_copy(&name.to_lowercase())).concat();
    let file = without_copy(&file.to_lowercase());
    let all = words(&file);
    let mut of_folders = folders
        .iter()
        .map(folder_of)
        .filter(|name| FOLDERS.contains(&name.as_str()))
        .peekable();
    let is_design = all.iter().any(|word| DESIGN.contains(&word.as_str()));
    if of_folders.peek().is_some() {
        let is_tokens = of_folders.all(|name| matches!(name.as_str(), "token" | "tokens"));
        return is_tokens && is_design && !is_a_key(&file);
    }
    let pieces: Vec<&str> = file.split('.').collect();
    let is_sample = pieces.iter().enumerate().any(|(at, piece)| {
        let is_outer = at == 0 || at + 2 >= pieces.len();
        let words = words(piece);
        let is_one = |word: Option<&String>| word.is_some_and(|w| SAMPLES.contains(&w.as_str()));
        is_outer && (is_one(words.first()) || is_one(words.last()))
    });
    let is_docker = folders.last().map(folder_of).as_deref() == Some("docker")
        && (pieces.contains(&"dockerfile") || all.iter().any(|word| word == "compose"));
    let without_tokens: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|word| !matches!(*word, "token" | "tokens"))
        .collect();
    let is_design = is_design
        && file.ends_with(".json")
        && !is_a_key(&(without_tokens[..without_tokens.len() - 1].join("-") + ".json"));
    like_a_key(parts).is_some() && (is_sample || is_docker || is_design)
}

fn like_a_key(parts: &[&str]) -> Option<usize> {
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
        "backup", "copy", "new", "prev", "disabled", "lock", "gz", "bz2", "xz", "zst", "zip",
        "tar", "tgz", "7z",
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
            let is_copy = COPIES.contains(&end)
                || COPIES.contains(&end.trim_end_matches(|c: char| c.is_ascii_digit()));
            if at > 0 && (is_copy || (is_number && name[at..].starts_with('.'))) {
                name = name[..at].trim_end_matches(['-', '_', ' ', '.']);
            }
        }
        name = without_date(name);
        if name == before {
            return name;
        }
    }
}

/// `auth.json` of `auth.json.2026-12-28` or `auth.json-20261228T1200`.
fn without_date(name: &str) -> &str {
    let is_of_date = |c: char| c.is_ascii_digit() || "-_.:t".contains(c);
    let rest = name.trim_end_matches('z').trim_end_matches(is_of_date);
    let date = &name[rest.len()..];
    let digits = date.chars().filter(char::is_ascii_digit).count();
    match date.find(['.', '-', '_']) {
        Some(at) if digits >= 6 && !rest.is_empty() && date[at + 1..].starts_with("20") => {
            &name[..rest.len() + at]
        }
        _ => name,
    }
}

// ── by what is in it ─────────────────────────────────────────────────────────

/// How a token begins, and how many letters, digits, `_`, `-` and `.` have to
/// follow at least.
#[rustfmt::skip]
const TOKENS: &[(&str, usize)] = &[
    ("ghp_", 20), ("gho_", 20), ("ghu_", 20), ("ghs_", 20), ("ghr_", 20), ("github_pat_", 20),
    ("glpat-", 20), ("gldt-", 20), ("glrt-", 20), ("xoxa-", 10), ("xoxb-", 10), ("xoxp-", 10),
    ("xoxr-", 10), ("xoxs-", 10), ("xoxe-", 10), ("xapp-", 10), ("sk-ant-", 20),
    ("sk-proj-", 20), ("sk-svcacct-", 20), ("sk-or-", 20), ("sk_live_", 16), ("rk_live_", 16),
    ("sk_test_", 16), ("whsec_", 20), ("ya29.", 20), ("AIza", 35), ("npm_", 36), ("pypi-", 40),
    ("dckr_pat_", 20), ("hf_", 30), ("SG.", 40), ("dop_v1_", 40), ("tskey-", 20), ("tcwp_", 20),
    ("AGE-SECRET-KEY-1", 40), ("eyJhbGciOi", 60), ("GOCSPX-", 20), ("gsk_", 30), ("glsa_", 30),
    ("ntn_", 30), ("lin_api_", 30), ("shpat_", 30), ("shpss_", 30), ("shpca_", 30),
];

/// These could also begin a word or a name: a digit has to follow somewhere.
#[rustfmt::skip]
const LIKELY: &[(&str, usize)] = &[
    ("hvs.", 20), ("hvb.", 20), ("xai-", 40), ("xoxd-", 20), ("ATATT", 40), ("1//0", 30),
];

/// Letters and digits without a break behind it, and as many of them.
const UNBROKEN: &[(&str, usize)] = &[("sk-", 32), ("dapi", 32), ("AKIA", 16), ("ASIA", 16)];

/// What the name of a secret ends with, without `_` and `-`.
#[rustfmt::skip]
const SECRETS: &[&str] = &[
    "password", "passwd", "passphrase", "secret", "secretkey", "secretaccesskey", "apikey",
    "accesskey", "accountkey", "privatekey", "authkey", "token", "credential", "credentials",
];
/// Such tokens open nothing.
const NO_SECRETS: &[&str] = &["nexttoken", "pagetoken", "continuationtoken", "synctoken"];

/// A private key, a token that begins as those of the usual services do, or a
/// value that looks made by chance behind the name of a secret. What is
/// plainly there as an example does not count.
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
    (0..text.len()).any(|at| match text[at] {
        b'-' => is_private_key(&text[at..]),
        b':' | b'=' => is_secret_value(text, at) || has_password(&text[at..]),
        b'a' | b'A' | b'd' | b'e' | b'g' | b'G' | b'h' | b'l' | b'n' | b'p' | b'P' | b'r'
        | b's' | b'S' | b't' | b'w' | b'x' | b'y' | b'1' => {
            // `\n` in a text in JSON is no letter.
            let is_inside = at > 0
                && text[at - 1].is_ascii_alphanumeric()
                && !(at > 1 && text[at - 2] == b'\\' && b"nrt".contains(&text[at - 1]));
            !is_inside && is_token(&text[at..])
        }
        _ => false,
    })
}

fn start_of(text: &[u8], most: usize, is_part: impl Fn(u8) -> bool) -> &str {
    let text = &text[..text.len().min(most)];
    let end = text
        .iter()
        .position(|byte| !byte.is_ascii() || !is_part(*byte));
    std::str::from_utf8(&text[..end.unwrap_or(text.len())]).unwrap_or("")
}

fn is_token(text: &[u8]) -> bool {
    if text.starts_with(b"PuTTY-User-Key-File-") {
        return has_key_behind(text);
    }
    let run = |from: usize| {
        start_of(&text[from..], 200, |byte| {
            byte.is_ascii_alphanumeric() || b"_-.".contains(&byte)
        })
    };
    let of = |all: &[(&str, usize)], is_it: &dyn Fn(&str, usize) -> bool| {
        all.iter()
            .any(|(start, least)| text.starts_with(start.as_bytes()) && is_it(start, *least))
    };
    let has_digit = |value: &str| value.contains(|c: char| c.is_ascii_digit());
    of(TOKENS, &|start, least| {
        let value = run(start.len());
        value.len() >= least && !is_made_up(value)
    }) || of(LIKELY, &|start, least| {
        let value = run(start.len());
        value.len() >= least && has_digit(value) && !is_made_up(value)
    }) || of(UNBROKEN, &|start, least| {
        let value = start_of(&text[start.len()..], least + 1, |b| {
            b.is_ascii_alphanumeric()
        });
        // Those of AWS have neither more nor small letters.
        let is_of_aws =
            least == 16 && value.len() == 16 && !value.contains(|c: char| c.is_ascii_lowercase());
        let is_other = least == 32 && value.len() >= 32 && (start == "sk-" || has_digit(value));
        (is_of_aws || is_other) && !is_made_up(value)
    }) || (text.starts_with(b"eyJ") && is_signed(text))
}

/// The body of the one that everybody has from jwt.io begins so, behind `eyJ`.
const JWT_EXAMPLE: &str = "zdWIiOiIxMjM0NTY3ODkwIi";

/// A JWT, whatever its head begins with.
fn is_signed(text: &[u8]) -> bool {
    let is_part = |byte: u8| byte.is_ascii_alphanumeric() || b"_-".contains(&byte);
    let head = start_of(text, 1000, is_part);
    let Some(rest) = text[head.len()..].strip_prefix(b".eyJ") else {
        return false;
    };
    let body = start_of(rest, 1000, is_part);
    head.len() >= 15 && body.len() >= 10 && !body.starts_with(JWT_EXAMPLE)
}

/// Only the first line of one is in many a manual.
fn is_private_key(text: &[u8]) -> bool {
    if !text.starts_with(b"-----BEGIN ") && !text.starts_with(b"---- BEGIN ") {
        return false;
    }
    let head = &text[11..];
    let head = &head[..head.len().min(60)];
    let Some(at) = head.windows(11).position(|part| part == b"PRIVATE KEY") else {
        return false;
    };
    has_key_behind(&text[11 + at + 11..])
}

fn has_key_behind(text: &[u8]) -> bool {
    let text = &text[..text.len().min(2000)];
    let end = text
        .windows(8)
        .position(|part| part == b"---- END" || part == b"-----END");
    text[..end.unwrap_or(text.len())]
        .split(|byte| !byte.is_ascii_alphanumeric() && !b"+/=".contains(byte))
        .filter(|run| run.len() >= 24)
        .filter_map(|run| std::str::from_utf8(run).ok())
        .any(|run| {
            let has = |is: fn(&char) -> bool| run.chars().any(|c| is(&c));
            has(char::is_ascii_uppercase)
                && has(char::is_ascii_lowercase)
                && has(char::is_ascii_digit)
                && !is_made_up(run)
        })
}

/// `password = …`, `"apiKey": "…"`: `at` is where the `=` or the `:` is.
fn is_secret_value(text: &[u8], at: usize) -> bool {
    let before = &text[at.saturating_sub(70)..at];
    let mut name = String::new();
    for byte in before
        .iter()
        .rev()
        .skip_while(|byte| b" \t\"'`\\]".contains(byte))
        .take_while(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(byte))
        .filter(|byte| byte.is_ascii_alphanumeric())
    {
        name.insert(0, byte.to_ascii_lowercase().into());
    }
    if !SECRETS.iter().any(|end| name.ends_with(end))
        || NO_SECRETS.iter().any(|end| name.ends_with(end))
    {
        return false;
    }
    let behind = &text[at..text.len().min(at + 30)];
    let Some(start) = behind
        .iter()
        .position(|byte| !b" \t:=>\"'`\\".contains(byte))
    else {
        return false;
    };
    let value = start_of(&text[at + start..], 300, |byte| {
        byte.is_ascii_graphic() && !b"\"'`,;\\)]}".contains(&byte)
    });
    is_by_chance(value)
}

/// `scheme://name:password@host`
fn has_password(text: &[u8]) -> bool {
    let Some(rest) = text.strip_prefix(b"://") else {
        return false;
    };
    let host = start_of(rest, 300, |byte| {
        byte.is_ascii_graphic() && !b"/\"'`\\<>".contains(&byte)
    });
    host.rsplit_once('@')
        .and_then(|(user, _)| user.split_once(':'))
        .is_some_and(|(_, password)| is_by_chance(password))
}

const EXAMPLES: &[&str] = &[
    "example",
    "placeholder",
    "changeme",
    "replace",
    "insert",
    "dummy",
    "redacted",
    "your",
];

/// All of the same, or in order, or it says itself that it is an example.
fn is_harmless(piece: &str) -> bool {
    let small = piece.to_ascii_lowercase();
    let (mut longest, mut same, mut before) = (0, 0, None);
    for c in small.chars() {
        same = if before == Some(c) { same + 1 } else { 1 };
        longest = longest.max(same);
        before = Some(c);
    }
    let is_one = longest >= 3 && longest * 2 >= small.len();
    is_one
        || EXAMPLES.iter().any(|word| small.contains(word))
        || ["12345678", "23456789", "abcdefgh"]
            .iter()
            .any(|row| small.contains(row))
}

/// Long, and not only of one kind of letters.
fn is_mixed(piece: &str) -> bool {
    let has = |is: fn(&char) -> bool| usize::from(piece.chars().any(|c| is(&c)));
    let kinds =
        has(char::is_ascii_uppercase) + has(char::is_ascii_lowercase) + has(char::is_ascii_digit);
    piece.len() >= 12 && kinds >= 2
}

/// Something in it says so, and nothing in it could still be a real one.
fn is_made_up(value: &str) -> bool {
    // As in the manuals of AWS.
    if value.trim_end_matches('=').ends_with("EXAMPLEKEY") || value.contains(JWT_EXAMPLE) {
        return true;
    }
    let pieces = || {
        value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|piece| !piece.is_empty())
    };
    let says_so = |piece: &str| {
        let small = piece.to_ascii_lowercase();
        is_harmless(piece) || matches!(small.as_str(), "here" | "fake" | "sample" | "foo")
    };
    pieces().any(says_so) && !pieces().any(|piece| is_mixed(piece) && !is_harmless(piece))
}

/// Nobody thought of this: it changes all the time between large and small
/// letters and digits. `SecurePass123` does not.
fn is_by_chance(value: &str) -> bool {
    let is_code = value.contains(['(', ')', '[', ']', '{', '}', '<', '>'])
        || value.starts_with(['$', '%', '*', '&', '@'])
        || value.contains("://");
    // The first UUID of RFC 4122, which stands for all of them.
    if value.len() < 8 || is_code || is_made_up(value) || value.starts_with("550e8400-e29b") {
        return false;
    }
    let letters: Vec<char> = value.chars().collect();
    let kind = |c: char| match c {
        'A'..='Z' => 1,
        'a'..='z' => 2,
        '0'..='9' => 3,
        _ => 0,
    };
    let pairs = letters
        .windows(2)
        .filter(|two| kind(two[0]) > 0 && kind(two[1]) > 0);
    let changes = pairs
        .clone()
        .filter(|two| kind(two[0]) != kind(two[1]))
        .count();
    let pairs = pairs.count().max(1);
    let has = |of: i32| letters.iter().filter(|c| kind(**c) == of).count();
    let digits = has(3);
    // One long word of letters and digits, as a sum is.
    let is_long = value
        .split(|c: char| !c.is_ascii_alphanumeric() && !"+/=".contains(c))
        .any(|piece| piece.len() >= 32 && digits >= 3 && digits < piece.len());
    if is_long {
        return true;
    }
    let plain: String = value
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' | '!' => 'i',
            '3' => 'e',
            '4' | '@' => 'a',
            '5' | '$' => 's',
            c => c,
        })
        .collect();
    const WORDS_IN_IT: &[&str] = &[
        "pass", "secret", "token", "test", "demo", "admin", "user", "change", "qwerty", "welcome",
    ];
    if letters.len() < 24 && WORDS_IN_IT.iter().any(|word| plain.contains(word)) {
        return false;
    }
    if letters.len() >= 16 {
        digits >= 1 && changes * 5 >= pairs * 2
    } else {
        digits >= 2 && has(1) >= 1 && has(2) >= 1 && changes * 5 >= pairs * 3
    }
}

/// A text to be shown, without what was found in it.
pub fn blanked(text: &str) -> String {
    const BLANK: &str = "[\u{2026}]";
    if !in_text(text.as_bytes()) {
        return text.to_string();
    }
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|word| {
            if in_text(word.as_bytes()) {
                BLANK
            } else {
                word
            }
        })
        .collect();
    let blanked = words.join(" ");
    // `password = …` is more than one word.
    if in_text(blanked.as_bytes()) {
        return BLANK.to_string();
    }
    blanked
}

/// The same for a path: the folders are still seen.
pub fn blanked_path(path: &str) -> String {
    let parts: Vec<String> = path.split('/').map(blanked).collect();
    parts.join("/")
}

/// Something packed, in which nobody has looked.
pub fn is_packed(text: &[u8]) -> bool {
    const STARTS: &[&[u8]] = &[
        b"PK\x03\x04",
        b"\x1f\x8b",
        b"BZh",
        b"\xfd7zXZ\x00",
        b"\x28\xb5\x2f\xfd",
        b"7z\xbc\xaf\x27\x1c",
        b"Rar!\x1a\x07",
    ];
    STARTS.iter().any(|start| text.starts_with(start)) || text.get(257..262) == Some(b"ustar")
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
