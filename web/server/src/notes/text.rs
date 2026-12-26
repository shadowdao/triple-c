//! What a note may say: nothing that a reader does not see, and no secret that is
//! known by its shape. No error here quotes any of it.

/// How many characters a title can have.
const MAX_TITLE: usize = 200;
/// How many bytes a text can have.
pub const MAX_TEXT: usize = 16 * 1024;

/// A title as it is stored.
pub fn title(given: &str) -> Result<String, String> {
    let title = given.trim();
    check("title", title, false)?;
    if title.chars().count() > MAX_TITLE {
        return Err(format!(
            "The title is too long: it can have {MAX_TITLE} characters."
        ));
    }
    Ok(title.into())
}

/// A text as it is stored.
pub fn text(given: &str) -> Result<String, String> {
    let text = lines(given);
    check("text", &text, true)?;
    if text.len() > MAX_TEXT {
        return Err(format!(
            "The text is too long: it has {} bytes and can have {MAX_TEXT}. Shorten it, or write \
             a second note.",
            text.len()
        ));
    }
    Ok(text)
}

/// A text with ends of lines as they are stored.
pub fn lines(given: &str) -> String {
    given.replace("\r\n", "\n")
}

/// Whether there is something in it, all of it can be seen, and it is no secret.
pub fn check(field: &str, value: &str, has_lines: bool) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("The {field} is empty."));
    }
    let mut before = None;
    let mut rest = value.chars().peekable();
    while let Some(c) = rest.next() {
        let is_layout = has_lines && matches!(c, '\n' | '\t');
        if !is_layout && is_hidden(c) && !is_part_of_writing(before, c, rest.peek().copied()) {
            return Err(format!(
                "The {field} has a character that cannot be seen, U+{:04X}. Leave it out.",
                u32::from(c)
            ));
        }
        before = Some(c);
    }
    match secret(value) {
        Some(kind) => Err(format!(
            "The {field} has what looks like {kind}. No secret belongs in a note: say where it \
             is kept instead."
        )),
        None => Ok(()),
    }
}

/// What others are called, with a sign in place of what cannot be seen. Unlike a note
/// it cannot be refused any more.
pub fn shown(name: &str) -> String {
    let visible = |c| if is_hidden(c) { '\u{fffd}' } else { c };
    name.chars().map(visible).collect()
}

/// Controls, what has no width, and what changes the direction of the text around it.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Some scripts and emoji need a joiner, or a sign for how a character is drawn. One
/// between two such characters hides nothing.
fn is_part_of_writing(before: Option<char>, c: char, after: Option<char>) -> bool {
    let takes_one = |c: char| u32::from(c) >= 0x300 && !is_hidden(c);
    let after_one = before.is_some_and(takes_one);
    match c {
        '\u{fe0e}' | '\u{fe0f}' => {
            after_one || before.is_some_and(|c| matches!(c, '©' | '®' | '#' | '*' | '0'..='9'))
        }
        // An emoji can have that sign before the joiner.
        '\u{200d}' => (after_one || before == Some('\u{fe0f}')) && after.is_some_and(takes_one),
        '\u{200c}' => after_one && after.is_some_and(takes_one),
        _ => false,
    }
}

/// How a kind of secret begins, what follows and at least how much of that.
struct Shape {
    begins: &'static str,
    follows: fn(char) -> bool,
    least: usize,
    kind: &'static str,
}

const fn shape(
    begins: &'static str,
    follows: fn(char) -> bool,
    least: usize,
    kind: &'static str,
) -> Shape {
    Shape {
        begins,
        follows,
        least,
        kind,
    }
}

fn letters(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn words(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

fn capitals(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

const GITHUB: &str = "a token of GitHub";
const AWS: &str = "an access key of AWS";
const STRIPE: &str = "a key of Stripe";
const OURS: &str = "a credential of Triple-C";

/// Those of `scripts/scan-secrets.sh`, and some more. What has no shape of its own,
/// such as a password, is not found.
const SHAPES: [Shape; 32] = [
    shape("ghp_", letters, 20, GITHUB),
    shape("gho_", letters, 20, GITHUB),
    shape("ghu_", letters, 20, GITHUB),
    shape("ghs_", letters, 20, GITHUB),
    shape("ghr_", letters, 20, GITHUB),
    shape("github_pat_", words, 20, GITHUB),
    shape("glpat-", words, 20, "a token of GitLab"),
    shape("xoxa-", words, 10, "a token of Slack"),
    shape("xoxb-", words, 10, "a token of Slack"),
    shape("xoxp-", words, 10, "a token of Slack"),
    shape("xoxr-", words, 10, "a token of Slack"),
    shape("xoxs-", words, 10, "a token of Slack"),
    shape("xapp-", words, 10, "a token of Slack"),
    shape("sk-ant-", words, 20, "a key of Anthropic"),
    shape("sk-proj-", words, 20, "a key of OpenAI"),
    shape("sk-svcacct-", words, 20, "a key of OpenAI"),
    shape("sk-admin-", words, 20, "a key of OpenAI"),
    shape("sk-", letters, 32, "a key of a model provider"),
    shape("sk_live_", letters, 16, STRIPE),
    shape("rk_live_", letters, 16, STRIPE),
    shape("AKIA", capitals, 16, AWS),
    shape("ASIA", capitals, 16, AWS),
    shape("AIza", words, 35, "a key of Google"),
    shape("ya29.", words, 20, "a token of Google"),
    shape("npm_", letters, 36, "a token of npm"),
    shape("pypi-", words, 50, "a token of PyPI"),
    shape("dckr_pat_", words, 20, "a token of Docker"),
    shape("hf_", letters, 30, "a token of Hugging Face"),
    shape("AGE-SECRET-KEY-", capitals, 40, "a private key"),
    shape("tcwt_", words, 43, OURS),
    shape("tcwm_", words, 43, OURS),
    shape("Triple-C ", words, 43, OURS),
];

/// Which kind of secret is in it, if any is known by its shape.
fn secret(value: &str) -> Option<&'static str> {
    let is_there = |shape: &&Shape| {
        value.match_indices(shape.begins).any(|(at, begin)| {
            let rest = value[at + begin.len()..].chars();
            // Not inside a word, such as "disk-".
            !value[..at].ends_with(letters)
                && rest.take_while(|c| (shape.follows)(*c)).count() >= shape.least
        })
    };
    if let Some(shape) = SHAPES.iter().find(is_there) {
        return Some(shape.kind);
    }
    let has_private_key = value.match_indices("-----BEGIN ").any(|(at, _)| {
        let line = value[at..].lines().next().unwrap_or_default();
        line.contains("PRIVATE KEY")
    });
    if has_private_key || value.contains("PuTTY-User-Key-File-") {
        return Some("a private key");
    }
    has_json_web_token(value).then_some("a signed token (JWT)")
}

/// Three parts with dots between them, of which the first two are JSON in base64.
fn has_json_web_token(value: &str) -> bool {
    let mut tokens = value.split(|c| !words(c) && c != '.');
    tokens.any(|token| {
        let parts: Vec<&str> = token.trim_matches('.').splitn(4, '.').collect();
        matches!(parts[..], [head, body, sign] if head.starts_with("eyJ")
            && body.starts_with("eyJ") && head.len() > 10 && body.len() > 10 && sign.len() > 20)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_seen_is_named_and_refused() {
        for hidden in [
            '\0',
            '\u{7}',
            '\r',
            '\u{7f}',
            '\u{85}',
            '\u{ad}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{200e}',
            '\u{2028}',
            '\u{202e}',
            '\u{2066}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{e0001}',
            '\u{e0061}',
            '\u{e0100}',
            '\u{3164}',
        ] {
            let why = text(&format!("mar{hidden}ker")).unwrap_err();
            let named = format!("U+{:04X}", u32::from(hidden));
            assert!(why.contains(&named) && !why.contains("mar"), "{why}");
        }
        for lines in ["a\nb", "a\tb"] {
            assert_eq!(text(lines).unwrap(), lines);
            assert!(title(lines).is_err());
        }
        assert_eq!(text("a\r\nb").unwrap(), "a\nb");
        assert_eq!(shown("a\u{202e}b\nc"), "a\u{fffd}b\u{fffd}c");
    }

    #[test]
    fn texts_in_every_script_are_possible_and_hide_nothing() {
        for fine in [
            "Straße, naïve, ελληνικά, русский, 中文, 日本語, 한국어",
            "می\u{200c}خواهم",
            "क\u{94d}\u{200d}ष",
            "⚠\u{fe0f} 1\u{fe0f}\u{20e3} 👩\u{200d}💻 🏳\u{fe0f}\u{200d}🌈 ❤\u{fe0f}",
        ] {
            assert_eq!(text(fine).as_deref(), Ok(fine));
        }
        // Several in a row could carry a message.
        for hides in [
            "⚠\u{fe0f}\u{fe0e}",
            "👩\u{200d}\u{200d}💻",
            "م\u{200c}\u{200c}م",
            "👩\u{200d}",
        ] {
            assert!(text(hides).is_err(), "{hides:?}");
        }
    }

    #[test]
    fn a_secret_is_known_by_its_shape() {
        for shape in SHAPES {
            let long = |count| format!("({}{})", shape.begins, "A".repeat(count));
            assert_eq!(secret(&long(shape.least)), Some(shape.kind));
            assert_eq!(secret(&long(shape.least - 1)), None, "{}", shape.begins);
        }
        let dashes = "-".repeat(5);
        for name in ["", "RSA ", "OPENSSH ", "EC ", "ENCRYPTED "] {
            let key = format!("a\n{dashes}BEGIN {name}PRIVATE KEY{dashes}\nFAKE");
            assert_eq!(secret(&key), Some("a private key"));
        }
        let part = format!("{}{}", "eyJ", "FAKE".repeat(6));
        let token = format!("Bearer {part}.{part}.{part}.");
        assert_eq!(secret(&token), Some("a signed token (JWT)"));
        for fine in [
            &format!("{dashes}BEGIN CERTIFICATE{dashes}"),
            &format!("{dashes}BEGIN PUBLIC KEY{dashes}"),
            &format!("disk-{}", "a".repeat(40)),
            "sk-learn-is-a-library-with-a-long-name-of-many-words",
            "ghp_ and tcwm_ are prefixes",
            "web.server.src",
            "9b2f4fe0c8d1a7b3e5f60718293a4b5c6d7e8f90",
        ] {
            assert_eq!(secret(fine), None, "{fine}");
        }
    }
}
