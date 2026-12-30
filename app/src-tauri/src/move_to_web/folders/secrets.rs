//! What else looks like a key in a project, besides what `keys.rs` finds in a skill:
//! more names of files, and values that stand somewhere else or are written in
//! another way. **A help and no promise**, as all of this is.

use base64::{engine::general_purpose::STANDARD, Engine};

use crate::move_to_web::keys;

/// Of a value, and of what stands before one.
const LONGEST: usize = 300;

// ── by its name ──────────────────────────────────────────────────────────────

/// `.bash_history` and its like have every password that was typed on a line.
pub fn is_name_of_key(file: &str) -> bool {
    #[rustfmt::skip]
    const NAMES: &[&str] = &[".vault_pass", ".vault-pass", "vault_pass", ".my.cnf", ".mylogin.cnf"];
    let small = keys::without_copy(&file.to_lowercase());
    let stem = small.strip_suffix(".txt").unwrap_or(&small);
    NAMES.contains(&stem)
        || small == ".dev.vars"
        || small.starts_with(".dev.vars.")
        || (stem.ends_with("_history") && (stem.starts_with('.') || stem == "fish_history"))
}

// ── by what is in it ─────────────────────────────────────────────────────────

/// The same of more than is looked at in one go. The pieces lie over each other, so that a key
/// is as a whole in one of them.
pub fn in_long_text(data: &[u8]) -> bool {
    const OVER: usize = 16 << 10;
    let starts = (0..data.len()).step_by(keys::MOST_READ - OVER);
    starts
        .map(|start| &data[start..data.len().min(start + keys::MOST_READ)])
        .any(in_text)
}

/// Everything that `keys.rs` finds, and more.
pub fn in_text(data: &[u8]) -> bool {
    if keys::in_text(data) {
        return true;
    }
    let data = &data[..data.len().min(keys::MOST_READ)];
    let is_wide = data.starts_with(b"\xff\xfe") || data.starts_with(b"\xfe\xff");
    if is_wide {
        let plain: Vec<u8> = data[2..]
            .iter()
            .copied()
            .filter(|byte| *byte != 0)
            .collect();
        return in_plain(&plain);
    }
    in_plain(data)
}

/// Each look has an end after [`LONGEST`], so it stays linear for any text.
fn in_plain(text: &[u8]) -> bool {
    (0..text.len()).any(|at| {
        let behind = &text[at..];
        match text[at] {
            b':' | b'=' => is_value(text, at) || is_of_bot(text, at),
            b'b' | b'B' => is_head(text, at),
            b'h' | b'd' => is_begun(text, at) && is_webhook(behind),
            b'@' => is_of_database(text, at),
            b' ' => is_argument(text, at),
            _ => false,
        }
    })
}

/// It begins here, and is no part of a longer word.
fn is_begun(text: &[u8], at: usize) -> bool {
    at == 0 || !text[at - 1].is_ascii_alphanumeric()
}

/// As far as all are such, but no further than [`LONGEST`].
fn run(text: &[u8], is_part: impl Fn(u8) -> bool) -> &str {
    let text = &text[..text.len().min(LONGEST)];
    let end = text
        .iter()
        .position(|byte| !byte.is_ascii() || !is_part(*byte));
    std::str::from_utf8(&text[..end.unwrap_or(text.len())]).unwrap_or("")
}

fn is_of_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_-.=+/~".contains(&byte)
}

/// Besides those of `keys.rs`, without `_` and `-`.
#[rustfmt::skip]
const SECRETS: &[&str] = &[
    "pass", "pwd", "passwort", "kennwort", "passcode", "psk", "auth", "secretkeybase",
    "encryptionkey", "encryptkey", "jwtkey", "signingkey", "masterkey", "clientkeydata",
];

/// `password = "…"` with anything in the quotes, and the names that `keys.rs` does
/// not know. `at` is where the `=` or the `:` is.
fn is_value(text: &[u8], at: usize) -> bool {
    let before = &text[at.saturating_sub(70)..at];
    let mut name: Vec<u8> = before
        .iter()
        .rev()
        .skip_while(|byte| b" \t\"'`\\]".contains(byte))
        .take_while(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(byte))
        .filter(|byte| byte.is_ascii_alphanumeric())
        .map(u8::to_ascii_lowercase)
        .collect();
    name.reverse();
    let name = String::from_utf8(name).unwrap_or_default();
    let is_new = SECRETS.iter().any(|end| name.ends_with(end));
    // `'key' => 'base64:…'` of Laravel. Alone the name says nothing.
    let is_key = name.ends_with("key");
    if !is_new && !is_key && !keys::is_name_of_secret(&name) {
        return false;
    }
    let behind = &text[at..text.len().min(at + 30)];
    let Some(start) = behind
        .iter()
        .position(|byte| !b" \t:=>\"'`\\".contains(byte))
    else {
        return false;
    };
    let quote = behind[..start]
        .iter()
        .rev()
        .find(|byte| **byte != b'\\')
        .filter(|byte| b"\"'`".contains(byte));
    let value = &text[at + start..];
    let value = match quote {
        Some(quote) => run(value, |byte| byte.is_ascii_graphic() && byte != *quote),
        None => run(value, |byte| {
            byte.is_ascii_graphic() && !b"\"'`,;\\)]}".contains(&byte)
        }),
    };
    let is_whole = |value: &str| match quote {
        // It goes on, or has a space in it: a text.
        Some(quote) => text.get(at + start + value.len()) == Some(quote),
        None => true,
    };
    if let Some(value) = value.strip_prefix("base64:") {
        return keys::is_by_chance(value);
    }
    if is_new && keys::is_by_chance(value) {
        return true;
    }
    (is_new || keys::is_name_of_secret(&name))
        && quote.is_some()
        && is_whole(value)
        && is_by_chance_in_quotes(value)
}

/// In quotes a bracket is no code. So the keys of Django have some, and passwords that a
/// program made.
fn is_by_chance_in_quotes(value: &str) -> bool {
    let value = value.strip_prefix("django-insecure-").unwrap_or(value);
    // A pattern, an address, or a text into which something is put.
    let is_other = ["(?", "a-z", "A-Z", "0-9", "\\", "://", "${", "{{", "<%"]
        .iter()
        .any(|part| value.contains(part));
    if is_other || (value.starts_with('<') && value.ends_with('>')) || has_place(value) {
        return false;
    }
    let is_bracket = |c: char| "()[]{}<>".contains(c);
    let plain = value.replace(is_bracket, "-");
    if keys::is_by_chance(plain.trim_start_matches(['$', '%', '*', '&', '@'])) {
        return true;
    }
    // Signs, letters and digits in turn, as nobody writes them.
    let kind = |c: char| match c {
        'a'..='z' => 1,
        'A'..='Z' => 2,
        '0'..='9' => 3,
        _ => 0,
    };
    let letters: Vec<char> = value.chars().collect();
    let changes = letters
        .windows(2)
        .filter(|two| kind(two[0]) != kind(two[1]));
    let mut signs: Vec<char> = letters
        .iter()
        .copied()
        .filter(|c| "!@#$%^&*()=+[]{}<>~|;,?".contains(*c))
        .collect();
    signs.sort_unstable();
    signs.dedup();
    let digits = letters.iter().filter(|c| c.is_ascii_digit()).count();
    letters.len() >= 16
        && digits >= 2
        && signs.len() >= 3
        && changes.count() * 5 >= letters.len() * 2
}

/// `$(cat x)`, `%(name)s`, `{token}`: something else is put there.
fn has_place(value: &str) -> bool {
    value.match_indices(['(', '{']).any(|(at, open)| {
        let close = if open == "(" { ')' } else { '}' };
        let is_place = open == "{" || value[..at].ends_with(['$', '%']);
        let inner = value[at + 1..].split(close).next().unwrap_or("");
        let is_closed = at + 1 + inner.len() < value.len();
        is_place && is_closed && inner.len() >= 2 && keys::is_only_words(inner)
    })
}

/// `Bearer …` and `Basic …`, as in the head of a request.
fn is_head(text: &[u8], at: usize) -> bool {
    if !is_begun(text, at) || text.len() < at + 7 {
        return false;
    }
    let (word, rest) = text[at..].split_at(6);
    if word.eq_ignore_ascii_case(b"bearer") && rest[0] == b' ' {
        return is_opaque(run(&rest[1..], is_of_token));
    }
    if !word.eq_ignore_ascii_case(b"basic ") {
        return false;
    }
    // A name and a password.
    let value = run(rest, |byte| {
        byte.is_ascii_alphanumeric() || b"+/=".contains(&byte)
    });
    let Ok(plain) = STANDARD.decode(value) else {
        return false;
    };
    let plain = String::from_utf8(plain).unwrap_or_default();
    plain.split_once(':').is_some_and(|(name, password)| {
        let is_word = |text: &str| !text.is_empty() && !text.contains(char::is_control);
        is_word(name) && is_word(password) && !keys::is_placeholder(password)
    })
}

/// A long one that nobody thought of.
fn is_opaque(value: &str) -> bool {
    value.len() >= 16 && keys::is_by_chance(value)
}

/// The address is all that somebody needs to write there.
fn is_webhook(text: &[u8]) -> bool {
    let address = run(text, is_of_token);
    let last = |rest: &str, count: usize, least: usize| {
        let parts: Vec<&str> = rest.split('/').collect();
        parts.len() >= count
            && parts[count - 1].len() >= least
            && !keys::is_placeholder(parts[count - 1])
            && parts[count - 1].contains(|c: char| c.is_ascii_digit())
    };
    if let Some(rest) = address.strip_prefix("hooks.slack.com/") {
        // `services/T…/B…/…`, and longer ones of workflows.
        return last(rest, 4, 16) || last(rest, 5, 16);
    }
    ["discord.com/api/", "discordapp.com/api/"]
        .iter()
        .any(|start| {
            let rest = address.strip_prefix(start).unwrap_or("");
            let rest = rest
                .strip_prefix("webhooks/")
                .or_else(|| Some(rest.split_once("/webhooks/")?.1));
            rest.is_some_and(|rest| last(rest, 2, 40))
        })
}

/// The bot of a Telegram: its number, `:AA`, and 33 letters.
fn is_of_bot(text: &[u8], at: usize) -> bool {
    let number = text[..at]
        .iter()
        .rev()
        .take(12)
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let value = run(&text[at + 1..], |byte| {
        byte.is_ascii_alphanumeric() || b"_-".contains(&byte)
    });
    (8..=11).contains(&number) && value.len() == 35 && value.starts_with("AA") && is_opaque(value)
}

/// `name:password@tcp(…)`, as programs in Go have it.
fn is_of_database(text: &[u8], at: usize) -> bool {
    let is_it = ["@tcp(", "@unix("]
        .iter()
        .any(|kind| text[at..].starts_with(kind.as_bytes()));
    if !is_it {
        return false;
    }
    let before = &text[at.saturating_sub(LONGEST)..at];
    let start = before
        .iter()
        .rposition(|byte| !byte.is_ascii_graphic() || b"\"'`".contains(byte));
    let before = std::str::from_utf8(&before[start.map_or(0, |at| at + 1)..]).unwrap_or("");
    before
        .split_once(':')
        .is_some_and(|(_, password)| keys::is_by_chance(password))
}

/// `curl -u name:password`, `mysql -ppassword`.
fn is_argument(text: &[u8], at: usize) -> bool {
    let rest = &text[at + 1..];
    let word = |text: &[u8]| {
        let quotes = text
            .iter()
            .take_while(|byte| b"\"'".contains(byte))
            .count()
            .min(1);
        run(&text[quotes..], |byte| {
            byte.is_ascii_graphic() && !b"\"'`".contains(&byte)
        })
        .to_string()
    };
    for start in ["-u ", "--user ", "--user="] {
        if let Some(rest) = rest.strip_prefix(start.as_bytes()) {
            return word(rest)
                .split_once(':')
                .is_some_and(|(_, password)| keys::is_by_chance(password));
        }
    }
    let Some(rest) = rest.strip_prefix(b"-p") else {
        return false;
    };
    let line = &text[at.saturating_sub(LONGEST)..at];
    let line = &line[line
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1)..];
    let is_of_mysql = [&b"mysql"[..], b"mariadb"]
        .iter()
        .any(|name| line.windows(name.len()).any(|part| part == *name));
    is_of_mysql && keys::is_by_chance(&word(rest))
}
