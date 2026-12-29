//! The second search, for the few files whose name is one of keys and which may
//! go all the same ([`keys::is_doubtful`]). They only go if there is no value
//! at all behind the name of a secret, but one that is plainly a placeholder.
//! Elsewhere that would find something in every manual.

use super::keys;

/// More than this behind a name is no placeholder.
const LONGEST: usize = 300;

/// A text in which neither of the searches finds anything.
pub fn is_clear(data: &[u8]) -> bool {
    is_text(data)
        && !keys::in_text(data)
        && std::str::from_utf8(data).is_ok_and(|text| !has_value(text))
}

/// In anything else, such as a store of keys, a search finds nothing.
pub fn is_text(data: &[u8]) -> bool {
    std::str::from_utf8(data).is_ok_and(|text| {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    })
}

fn has_value(text: &str) -> bool {
    let lines: Vec<&str> = text
        .split(['\n', '\r'])
        .filter(|line| !line.trim().is_empty())
        .collect();
    // However it is broken into lines, or only its beginning.
    text.contains("PRIVATE KEY")
        || has_chance(text)
        || lines.iter().enumerate().any(|(at, line)| {
            let next = lines.get(at + 1).copied();
            has_word(line) || has_login(line) || in_line(line, next)
        })
}

/// Something made by chance, whatever stands before it.
fn has_chance(text: &str) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let mut before = "";
    text.split(|c| !is_part(c)).any(|run| {
        // The sum of an image.
        let is_sum = before == "sha256" && run.len() == 64;
        before = run;
        run.len() >= 16 && !is_sum && keys::is_by_chance(run)
    })
}

/// `password VALUE` as in a `.netrc`, `ENV API_KEY VALUE`, `--password VALUE`.
fn has_word(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let first = words[0].to_ascii_lowercase();
    let is_netrc = words.len() == 2 || matches!(first.as_str(), "machine" | "default" | "login");
    let is_env = first == "env" && words.len() > 2 && is_name(words[1]);
    (is_env && !words[1].contains('=') && !is_harmless(&words[2..].join(" ")))
        || words.windows(2).enumerate().any(|(at, two)| {
            let is_it = (is_netrc && (at == 0 || words.len() > 2) && two[0] == "password")
                || (two[0].starts_with("--") && !two[1].starts_with('-') && is_name(two[0]));
            is_it && !is_harmless(two[1].trim_matches(['"', '\'']))
        })
}

/// `scheme://name:password@host`
fn has_login(line: &str) -> bool {
    line.split("://").skip(1).any(|rest| {
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
            .unwrap_or(rest.len());
        rest[..end]
            .rsplit_once('@')
            .and_then(|(user, _)| user.split_once(':'))
            .is_some_and(|(_, password)| !is_harmless(password))
    })
}

fn in_line(line: &str, next: Option<&str>) -> bool {
    line.match_indices([':', '=']).any(|(at, sign)| {
        let before = &line[..at];
        if !is_name(before.trim_end_matches([' ', '\t', '"', '\'', '`', '\\', ']'])) {
            return false;
        }
        let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if before.trim_end_matches(is_part).ends_with("${") {
            // `${PASSWORD:-VALUE}`, also in the middle of something.
            let inner = line[at + 1..].split('}').next().unwrap_or("");
            return !inner.starts_with('?')
                && !is_harmless(inner.trim_start_matches(['-', '+', '=']));
        }
        let behind = line[at + 1..].trim_start_matches([':', '=']);
        let behind = match sign {
            "=" => behind.strip_prefix('>').unwrap_or(behind),
            _ => behind,
        };
        let is_comment = line.trim_start().starts_with(['#', '/']);
        !is_harmless_behind(behind, is_comment)
            || (sign == ":" && behind.trim().is_empty() && is_in_next(line, next))
    })
}

/// In YAML and JSON the value can be in the line below.
fn is_in_next(line: &str, next: Option<&str>) -> bool {
    let depth = |line: &str| line.len() - line.trim_start().len();
    let Some(next) = next else {
        return false;
    };
    let value = next.trim();
    let is_below = depth(next) > depth(line) || value.starts_with(['"', '\'', '-']);
    // Another name, or the end of this.
    let is_other = value.ends_with(':')
        || value.contains(": ")
        || value.contains("\":")
        || value.starts_with(['#', '{', '}', ']']);
    is_below && !is_other && !is_harmless_behind(value.strip_prefix("- ").unwrap_or(value), false)
}

/// What stands behind `:` or `=`, to the end of the line.
fn is_harmless_behind(behind: &str, is_comment: bool) -> bool {
    let value = behind.trim();
    if value.is_empty() || (value.starts_with('#') && behind.starts_with([' ', '\t'])) {
        return true;
    }
    if value.chars().nth(LONGEST).is_some() && !value.starts_with(['"', '\'', '`', '\\', '{']) {
        return false;
    }
    if let Some(list) = value.strip_prefix('[') {
        // One that goes on in the next line is not followed.
        return list.split_once(']').is_some_and(|(list, _)| {
            list.split(',')
                .all(|one| is_harmless(one.trim().trim_matches(['"', '\'', '\\'])))
        });
    }
    let opened = value.trim_start_matches('\\');
    if let Some(quote) = opened.chars().next().filter(|c| "\"'`".contains(*c)) {
        let is_escaped = opened.len() < value.len();
        let inner = &opened[1..];
        let mut before = ' ';
        let end = inner
            .char_indices()
            .take(LONGEST + 1)
            .find(|(_, c)| (*c == quote && (before == '\\') == is_escaped, before = *c).0);
        return end.is_some_and(|(end, _)| is_harmless(inner[..end].trim_end_matches('\\')));
    }
    // The names in it are looked at by themselves.
    if value == "{"
        || ["{\"", "{ ", "{}", "{'"]
            .iter()
            .any(|s| value.starts_with(s))
    {
        return true;
    }
    let value = value.split(" #").next().unwrap_or(value);
    let value = value.trim_end_matches([' ', ',', ';', ')', ']', '"', '\'', '`', '\\']);
    let first = value.split_whitespace().next().unwrap_or("");
    let is_page = is_comment
        && first.starts_with("https://")
        && !first.contains(['@', '?', '='])
        && !keys::is_opaque(first);
    is_page || is_reference(first) || is_harmless(value)
}

fn is_harmless(value: &str) -> bool {
    let value = value.trim();
    let start = value.split_whitespace().next().unwrap_or("");
    let value = match start.to_ascii_lowercase().as_str() {
        "bearer" | "basic" => value[start.len()..].trim(),
        _ => value,
    };
    let small = value.to_ascii_lowercase();
    matches!(
        small.as_str(),
        "" | "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "none" | "~"
    ) || is_reference(value)
        || value
            .strip_prefix('<')
            .and_then(|value| value.strip_suffix('>'))
            .is_some_and(keys::is_only_words)
        || keys::is_placeholder(value)
}

/// The value is somewhere else: `${NAME}`, `$NAME`, `{{ .name }}`, `{color.red}`.
fn is_reference(value: &str) -> bool {
    let within = |start: &str, end: &str| {
        value
            .strip_prefix(start)
            .and_then(|value| value.strip_suffix(end))
            .filter(|inner| !inner.contains(['{', '}', '"', '\'']))
    };
    let is_large = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    };
    if within("${{", "}}").or_else(|| within("{{", "}}")).is_some() {
        return true;
    }
    if let Some(inner) = within("${", "}") {
        let end = inner
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(inner.len());
        let rest = inner[end..].strip_prefix(':').unwrap_or(&inner[end..]);
        // Behind `-` is what it is if nobody says otherwise.
        return end > 0
            && match rest.chars().next() {
                None | Some('?') => true,
                Some('-' | '+' | '=') => is_harmless(&rest[1..]),
                _ => false,
            };
    }
    if let Some(inner) = within("{", "}") {
        return inner.contains('.')
            && inner.split('.').all(|part| {
                let is_number = part.len() <= 4 && part.chars().all(|c| c.is_ascii_digit());
                !part.is_empty() && (is_number || keys::is_only_words(part))
            });
    }
    value.strip_prefix('$').is_some_and(is_large)
}

/// What the name of a secret ends with, besides those that count everywhere.
#[rustfmt::skip]
const ENDS: &[&str] = &[
    "pass", "pwd", "pw", "key", "keys", "passwords", "secrets", "tokens", "keybase", "auth",
    "authorization", "cookie", "cookies", "salt", "passwort", "kennwort",
];

/// `API_KEY_2` and `DB_PASSWORD_PROD` are such names, too.
#[rustfmt::skip]
const VARIANTS: &[&str] = &[
    "prod", "production", "dev", "development", "staging", "stage", "test", "live", "old", "new",
    "local", "backup", "main",
];

/// Whether the text ends with the name of a secret.
fn is_name(text: &str) -> bool {
    let start = text
        .char_indices()
        .rev()
        .take(70)
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .last();
    let Some((start, _)) = start else {
        return false;
    };
    let mut words = keys::words_of(&text[start..]);
    while words.len() > 1
        && words.last().is_some_and(|word| {
            VARIANTS.contains(&word.as_str()) || word.chars().all(|c| c.is_ascii_digit())
        })
    {
        words.pop();
    }
    let name = words.concat();
    ENDS.iter().any(|end| name.ends_with(end)) || keys::is_name_of_secret(&name)
}
