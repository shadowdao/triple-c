//! The second search, for the few files whose name is one of keys and which may
//! go all the same, or that people write passwords into ([`keys::is_doubtful`]).
//! They only go if there is no value at all behind the name of a secret, but one
//! that is plainly a placeholder. Elsewhere that would find something in every
//! manual.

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

/// For a program about keys, in which [`is_clear`] always finds something: the name of a
/// secret, and a fixed text in quotes that belongs to it. Between them is a sign, as in
/// `password = "VALUE"`, `"password": "VALUE"` and `char password[] = "VALUE"`, or nothing
/// but spaces or a comma, as in `#define PASSWORD "VALUE"` and `setenv("PASSWORD", "VALUE", 1)`.
/// [`keys::in_text`] only finds one that is made by chance.
pub fn has_fixed_value(text: &str) -> bool {
    let names = Names::of(text);
    let has_sign = text.match_indices([':', '=']).any(|(at, sign)| {
        if !names.is_near(at) {
            return false;
        }
        // No further than this, or a file of nothing but signs would take for ever.
        let between: usize = text[at + 1..]
            .chars()
            .take(LONGEST)
            .take_while(|c| c.is_whitespace() || "=>".contains(*c))
            .map(char::len_utf8)
            .sum();
        let behind = &text[at + 1 + between..];
        // The names of PHP's own quotes for more than one line.
        if sign == "=" && behind.starts_with("<<<") {
            return is_named(&names, text, at);
        }
        let start = behind.chars().take(3).take_while(|c| is_mark(*c)).count();
        behind[start..].starts_with(is_quote)
            && !is_harmless(quoted(&behind[start..]))
            && (is_named(&names, text, at) || (sign == "=" && is_assigned(&names, text, at)))
    });
    has_sign
        || text.match_indices(is_quote).any(|(at, _)| {
            if !names.is_near(at) {
                return false;
            }
            let value = quoted(&text[at..]);
            is_beside(&names, text, at, value) && !is_harmless(value)
        })
}

/// Where the names of secrets end in a text. All of them are found once, in one go, and not
/// anew for each sign: a text of nothing but signs would take minutes else.
struct Names {
    /// With what is before a `-` in them.
    whole: Vec<usize>,
    /// Each part between two `-` by itself.
    parts: Vec<usize>,
}

impl Names {
    fn of(text: &str) -> Names {
        let ends = |is_part: fn(u8) -> bool| {
            let bytes = text.as_bytes();
            let mut found = Vec::new();
            let mut start = 0;
            for end in 0..=bytes.len() {
                if bytes.get(end).is_some_and(|byte| is_part(*byte)) {
                    continue;
                }
                if start < end && is_name(&text[start..end]) {
                    found.push(end);
                }
                start = end + 1;
            }
            found
        };
        Names {
            whole: ends(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
            parts: ends(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        }
    }

    /// Whether one is as near before this as anything here looks for it.
    fn is_near(&self, at: usize) -> bool {
        let is_in = |ends: &[usize]| {
            let next = ends.partition_point(|end| *end <= at);
            next > 0 && at - ends[next - 1] <= LONGEST
        };
        is_in(&self.whole) || is_in(&self.parts)
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

/// What can stand right before a quote: `b"VALUE"`, `L"VALUE"`, `u8"VALUE"`, `r#"VALUE"#`,
/// `@"VALUE"`, `$"VALUE"`.
fn is_mark(c: char) -> bool {
    "bcfrluBCFRLU8#@$".contains(c)
}

/// The text before this, no longer than [`LONGEST`].
fn window(text: &str, at: usize) -> &str {
    let from = (at.saturating_sub(LONGEST)..=at)
        .find(|from| text.is_char_boundary(*from))
        .unwrap_or(at);
    &text[from..at]
}

/// What is in the quotes that this begins with.
fn quoted(text: &str) -> &str {
    let (quote, value) = text.split_at(1);
    // Of `""` nothing is left, and `"""` begins a longer one.
    let value = value.strip_prefix(&quote.repeat(2)).unwrap_or(value);
    value
        .split(|c| c == '\n' || quote.starts_with(c))
        .next()
        .unwrap_or("")
}

/// Whether the name of a secret is right before this, bare, in quotes, or in brackets.
fn is_named(names: &Names, text: &str, at: usize) -> bool {
    let before = window(text, at);
    let bare = before.trim_end_matches(|c: char| c.is_whitespace() || is_quote(c) || c == ']');
    let end = at - before.len() + bare.len();
    !bare.is_empty() && names.whole.binary_search(&end).is_ok()
}

/// Whether the left side of an assignment names a secret anywhere, as in
/// `const PASSWORD: &str`, `var Password string`, `char password[32]` and
/// `string Password { get; set; }`.
fn is_assigned(names: &Names, text: &str, at: usize) -> bool {
    let from = at - window(text, at).len();
    let before = text[from..at].trim_end();
    // `a.token != "b"` and the like.
    if before.ends_with(['!', '<', '>', '=']) {
        return false;
    }
    let before = match before.strip_suffix('}') {
        Some(inner) => inner.rsplit_once('{').map_or(inner, |(before, _)| before),
        None => before,
    };
    let start = before
        .rfind(['\n', ';', ',', '(', '{'])
        .map_or(0, |at| at + 1);
    let line = &before[start..];
    let from = from + start;
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let first = names.parts.partition_point(|end| *end <= from);
    let ends = names.parts[first..].iter().map(|end| end - from);
    ends.take_while(|end| *end <= line.len()).any(|end| {
        let left = line[..end].trim_end_matches(is_part);
        let right = &line[end..];
        // What has the value is a part of it; and `<Password label="VALUE">`, `type="password"`.
        let is_other = right.starts_with(['.', '-'])
            || right.starts_with("::")
            || left.ends_with(['<', '/'])
            || (left.ends_with(is_quote) && !left.trim_end_matches(is_quote).ends_with('['));
        !is_other
    })
}

/// Whether what is before a quote ends with the name of a secret and then only with spaces
/// or a comma. So do Kotlin's `to` and the `<-` of R.
fn is_beside(names: &Names, text: &str, at: usize, value: &str) -> bool {
    let (before, quote) = (window(text, at), &text[at..at + 1]);
    let from = at - before.len();
    let end = before.len()
        - before
            .chars()
            .rev()
            .take(3)
            .take_while(|c| is_mark(*c))
            .count();
    let before = &before[..end];
    let name = before.trim_end();
    let (name, has_comma) = match name.strip_suffix(',').or_else(|| name.strip_suffix("<-")) {
        Some(name) => (name.trim_end(), true),
        None => {
            let is_to = |name: &&str| name.ends_with(|c: char| c.is_whitespace() || is_quote(c));
            match name.strip_suffix("to").filter(is_to) {
                Some(name) => (name.trim_end(), true),
                None => (name, false),
            }
        }
    };
    if !has_comma {
        let between = &before[name.len()..];
        // The line can go on below behind a `\`.
        let name = name.trim_end_matches('\\');
        let is_below = between.contains('\n') && name.len() + between.len() == before.len();
        // In a comment names are in backticks: the key `id`.
        if between.is_empty() || is_below || quote == "`" {
            return false;
        }
    }
    let name = name.trim_end_matches(['\\', ' ', '\t']);
    let bare = name.trim_end_matches(|c: char| is_quote(c) || c == ']');
    // `"token", "token was not set"` is a message about it.
    let is_message = value
        .split_once(' ')
        .is_some_and(|(first, _)| bare.ends_with(first) && first.len() > 3 && is_name(first));
    if is_message || bare.is_empty() || names.whole.binary_search(&(from + bare.len())).is_err() {
        return false;
    }
    // In `"The password "` this quote is the end of a text that the name is in.
    let line = before.rsplit_once('\n').map(|(_, line)| line);
    let is_inside =
        bare.len() == name.len() && line.is_some_and(|line| line.matches(quote).count() % 2 == 1);
    !is_inside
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
            let below = &lines[at + 1..];
            has_word(line)
                || has_login(line)
                || in_line(line, below)
                || has_argument(line, below)
                || has_pair(line, below)
        })
}

/// Only with a space behind its sign: a password can begin with any of them, also
/// with those of other kinds of comment, which are therefore never taken for one.
fn is_comment(line: &str) -> bool {
    let line = line.trim();
    let rest = match line.strip_prefix("//") {
        Some(rest) => rest,
        None if line.starts_with('#') => line.trim_start_matches('#'),
        None => return false,
    };
    rest.is_empty() || rest.starts_with(char::is_whitespace)
}

/// `--port` and `-p`, but not `-Sommer2024`.
fn is_flag(word: &str) -> bool {
    let name = word.split('=').next().unwrap_or(word);
    word.starts_with('-') && keys::is_only_words(name)
}

/// The next line that is no comment.
fn next_of<'a>(below: &[&'a str]) -> Option<&'a str> {
    below.iter().copied().find(|line| !is_comment(line))
}

/// `"--password", "VALUE"`, `[--password, VALUE]`, or one below the other.
fn has_argument(line: &str, below: &[&str]) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let is_quote = |c: char| matches!(c, '"' | '\'');
    let mut start = 0;
    line.split(|c| !is_part(c)).any(|run| {
        let (from, end) = (start, start + run.len());
        // What is between them is ASCII or not, but never without a length.
        start = end + line[end..].chars().next().map_or(0, char::len_utf8);
        let is_first =
            !line[..from].ends_with(|c: char| c.is_alphanumeric() || ".:/=$".contains(c));
        if !is_first || !run.starts_with('-') || !is_name(run) {
            return false;
        }
        let rest = line[end..].trim_start_matches(is_quote).trim();
        let value = match rest.strip_prefix(',') {
            Some(more) if !more.trim().is_empty() => more.trim_start(),
            // With spaces between it is `has_word`'s.
            None if !matches!(rest, "" | "\\") => return false,
            _ => {
                let is_open = !rest.is_empty();
                let next = next_of(below).unwrap_or("").trim();
                match next.strip_prefix("- ") {
                    Some(item) => item.trim_start(),
                    None if is_open => next,
                    None => return false,
                }
            }
        };
        let value = match value.chars().next().filter(|c| is_quote(*c)) {
            Some(quote) => value[1..].split(quote).next().unwrap_or(""),
            None => value
                .split([',', ']'])
                .next()
                .unwrap_or("")
                .trim_end_matches([' ', '\\']),
        };
        !is_flag(value) && !is_harmless(value)
    })
}

/// `name: SMTP_PASS` with `value: VALUE` beside it.
fn has_pair(line: &str, below: &[&str]) -> bool {
    let Some(next) = next_of(below) else {
        return pair_in(line);
    };
    // Those of two items are no pair.
    let is_other = next.trim_start().starts_with(['-', '{']);
    pair_in(line) || (!is_other && pair_in(&format!("{line}\n{next}")))
}

fn pair_in(text: &str) -> bool {
    let behind = |names: &[&str]| {
        text.match_indices([':', '=']).find_map(|(at, _)| {
            let before = text[..at].trim_end_matches([' ', '"', '\'']);
            let start = before
                .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .map_or(0, |at| at + 1);
            let name = before.get(start..)?.to_ascii_lowercase();
            let rest = text[at + 1..].split('\n').next()?;
            names.contains(&name.as_str()).then_some(rest)
        })
    };
    let Some(name) = behind(&["name", "key", "variable"]) else {
        return false;
    };
    let name = name.trim_start_matches([' ', '"', '\'']);
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let name = &name[..name.find(|c| !is_part(c)).unwrap_or(name.len())];
    is_name(name)
        && behind(&["value"]).is_some_and(|value| {
            let value = value.trim_end_matches([' ', ',']);
            // That of the pair, not that of a `${NAME}`.
            let is_closed = value.matches('}').count() > value.matches('{').count();
            let value = value
                .strip_suffix('}')
                .filter(|_| is_closed)
                .unwrap_or(value);
            !is_harmless_behind(value, false)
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
                || (two[0].starts_with("--")
                    && !is_flag(two[1])
                    && two[1] != "\\"
                    && is_name(two[0]));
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

fn in_line(line: &str, below: &[&str]) -> bool {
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
        let value = behind.trim();
        !is_harmless_behind(behind, is_comment(line))
            || (sign == ":" && (value.is_empty() || is_comment(value)) && is_below(line, below))
            || (value == "\\" && next_of(below).is_some_and(goes_on))
    })
}

/// The line behind a `\`, unless it has a name of its own.
fn goes_on(next: &str) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let next = next.trim();
    let is_other = next.split_once('=').is_some_and(|(name, value)| {
        // What only ends with it is no name, but base64.
        !name.is_empty()
            && name.chars().all(is_part)
            && !value.trim_matches(['=', ' ', '\\']).is_empty()
    });
    !is_other && !is_harmless_behind(next, false)
}

/// In YAML and JSON the value can be in the line below, or be a list there.
fn is_below(line: &str, below: &[&str]) -> bool {
    let depth = |line: &str| line.len() - line.trim_start().len();
    let mut lines = below.iter().filter(|line| !is_comment(line)).peekable();
    let first = lines.peek().map_or(0, |line| depth(line));
    // What is deeper than another name belongs to that.
    let mut was_other = false;
    lines
        .take_while(|next| depth(next) > depth(line) || next.trim().starts_with(['"', '\'', '-']))
        .any(|next| {
            if was_other && depth(next) > first {
                return false;
            }
            let value = next.trim();
            // Another name, or the end of this.
            was_other = value.ends_with(':')
                || value.contains(": ")
                || value.contains("\":")
                || value.starts_with(['{', '}', ']']);
            !was_other && !is_harmless_behind(value.strip_prefix("- ").unwrap_or(value), false)
        })
}

/// What stands behind `:` or `=`, to the end of the line.
fn is_harmless_behind(behind: &str, in_comment: bool) -> bool {
    let value = behind.trim();
    if value.is_empty()
        || (is_comment(value) && value.starts_with('#') && behind.starts_with([' ', '\t']))
    {
        return true;
    }
    // It goes on below.
    if matches!(value, "\"\"\"" | "'''") {
        return false;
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
    let value = value.split(" # ").next().unwrap_or(value);
    let value = value.trim_end_matches([' ', ',', ';', ')', ']', '"', '\'', '`', '\\']);
    let first = value.split_whitespace().next().unwrap_or("");
    let is_page = in_comment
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
            .is_some_and(|inner| !inner.starts_with('!') && keys::is_only_words(inner))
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
    "passcode", "psk", "creds",
];

/// `PASSWORD_EU` and `TOKEN_GITHUB` are such names, too, but with one of these
/// behind it, it is about something else.
#[rustfmt::skip]
const ABOUT: &[&str] = &[
    "file", "files", "path", "dir", "folder", "name", "names", "url", "uri", "endpoint", "host", "port",
    "server", "service", "provider", "store", "manager", "length", "len", "limit", "min", "max", "count",
    "size", "type", "method", "algorithm", "ttl", "expiry", "expires", "expire", "expiration", "lifetime",
    "duration", "seconds", "minutes", "hours", "days", "age", "policy", "enabled", "required", "field",
    "header", "prefix", "issuer", "audience", "version", "reset", "stdin", "env", "var", "budget", "usage",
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
    if ENDS.iter().any(|end| name.ends_with(end)) || keys::is_name_of_secret(&name) {
        return true;
    }
    // `secrets-init:1.2` is a program.
    !text[start..].contains('-')
        && !words.iter().any(|word| ABOUT.contains(&word.as_str()))
        && (1..words.len()).any(|many| {
            let is_one = matches!(
                words[many - 1].as_str(),
                "pass" | "pwd" | "pw" | "passwort" | "kennwort" | "passcode" | "psk" | "creds"
            );
            is_one || keys::is_name_of_secret(&words[..many].concat())
        })
}
