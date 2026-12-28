//! Whether something may be a secret, or tells one. Whoever changes this may make it find
//! more, and not less.

use super::{CLOSE, OPEN};

/// What speaks of a secret, also within a longer word, as [`fold`] leaves it.
const TERMS: [&str; 37] = [
    "password",
    "passwd",
    "pwd",
    "passphrase",
    "passcode",
    "passkey",
    "passwort",
    "kennwort",
    "token",
    "secret",
    "credential",
    "login",
    "apikey",
    "schlussel",
    "geheimnis",
    "zugangsdaten",
    "anmeldedaten",
    "zugang",
    "privatekey",
    "accesskey",
    "creds",
    "geheimzahl",
    "geheimwort",
    "losungswort",
    "one time code",
    "one time pass",
    "onetime code",
    "onetime pass",
    "einmalcode",
    "einmaliger code",
    "bestatigungscode",
    "sicherheitscode",
    "zugangscode",
    "wiederherstellungscode",
    "recovery code",
    "backup code",
    "verification code",
];
/// Only as whole words or as parts of a name: they are in "keyboard" and "spinning" too.
const WORDS: [&str; 12] = [
    "pin",
    "pins",
    "key",
    "keys",
    "pw",
    "otp",
    "totp",
    "tan",
    "tans",
    "codeword",
    "codewords",
    "codewort",
];
/// Before "pass" these say that it is something that tests do.
const DOES: [&str; 34] = [
    "test", "tests", "check", "checks", "suite", "suites", "case", "cases", "build", "builds",
    "all", "both", "they", "you", "we", "i", "must", "should", "can", "could", "will", "would",
    "may", "might", "to", "not", "now", "still", "again", "do", "does", "and", "then", "that",
];
/// "Log in as somebody with" one of these tells no secret: ways to do it, and words that begin
/// a description.
const WAYS: [&str; 34] = [
    "the",
    "a",
    "an",
    "this",
    "that",
    "these",
    "those",
    "your",
    "my",
    "our",
    "their",
    "his",
    "her",
    "its",
    "no",
    "any",
    "both",
    "two",
    "der",
    "die",
    "das",
    "dem",
    "den",
    "einem",
    "einer",
    "ssh",
    "sso",
    "oidc",
    "saml",
    "google",
    "github",
    "gitlab",
    "microsoft",
    "webauthn",
];
/// How far "with" can be from "log in as".
const NAMED_WITHIN: usize = 4;
/// For a password in other languages.
const ELSEWHERE: [&str; 19] = [
    "mot de passe",
    "mots de passe",
    "motdepasse",
    "contrasena",
    "clave",
    "senha",
    "palavra passe",
    "palavrapasse",
    "parola d'ordine",
    "parola chiave",
    "wachtwoord",
    "haslo",
    "hasla",
    "парол",
    "パスワード",
    "暗証番号",
    "密码",
    "密碼",
    "口令",
];
/// A sentence that ends with one of these goes on in the next.
const SAYS: [&str; 34] = [
    "is", "are", "was", "were", "be", "been", "being", "becomes", "now", "to", "as", "with",
    "equals", "reads", "says", "use", "uses", "using", "try", "ist", "sind", "war", "waren",
    "wird", "wurde", "wurden", "lautet", "lauten", "heisst", "auf", "als", "mit", "jetzt", "nun",
];
const SIGNS: &str = ":=/\"<@\u{201c}\u{201d}\u{201e}\u{ab}\u{bb}\u{2018}\u{201a}\u{300c}";
/// What says that it comes next.
const COMES: [&str; 14] = [
    "below",
    "following",
    "follows",
    "folgt",
    "folgende",
    "folgender",
    "folgendes",
    "folgenden",
    "folgendem",
    "nachstehend",
    "nachstehende",
    "nachfolgend",
    "darunter",
    "unten",
];
/// How keys of vendors begin: see `scripts/scan-secrets.sh`.
const VENDORS: [&str; 30] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxa-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "sk-",
    "sk_",
    "pk_",
    "rk_",
    "AKIA",
    "ASIA",
    "ya29.",
    "AIza",
    "npm_",
    "dckr_pat_",
    "eyJ",
    "hvs.",
    "hf_",
    "pypi-",
    "tcw_",
    "tcwe_",
    "whsec_",
    "AGE-SECRET-KEY-",
];
const UNITS: [&str; 24] = [
    "ms", "s", "m", "h", "d", "b", "k", "kb", "mb", "gb", "tb", "kib", "mib", "gib", "tib", "px",
    "em", "rem", "pt", "x", "%", "hz", "mhz", "ghz",
];

pub(super) struct About {
    /// Whether it names a secret. The secret may be in it, or in the sentence after it.
    pub speaks: bool,
    /// Whether it says that one comes, perhaps later than that.
    pub announces: bool,
}

pub(super) fn about(sentence: &str) -> About {
    let folded = fold(sentence);
    // Signs within a word hide nothing.
    let is_left = |c: char| !"_-\\[]{}|".contains(c) && c != OPEN && c != CLOSE;
    let joined: String = folded.chars().filter(|c| is_left(*c)).collect();
    let texts = [without_tags(&joined), joined];
    let has = |terms: &[&str]| {
        terms
            .iter()
            .any(|term| texts.iter().any(|t| t.contains(term)))
    };
    let speaks = has(&ELSEWHERE)
        || has(&TERMS)
        || names(sentence).any(|n| WORDS.contains(&&*n))
        || is_of_a_pass(sentence)
        || is_sign_in(&folded)
        || is_code(&folded);
    let all: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .collect();
    // Nothing but the word itself, with "the" or "your new".
    let is_other = |word: &&str| {
        let about = [&TERMS[..], &ELSEWHERE, &WORDS, &["pass"]];
        let mut about = about.into_iter().flatten();
        word.chars().count() > 4 && !about.any(|term| word.contains(term) || term.contains(*word))
    };
    let is_only_that = all.len() <= 6 && !all.iter().any(is_other);
    let end = folded.trim_end();
    let announces = speaks
        && (is_only_that
            || end.ends_with([':', '?', '\u{ff1a}', '\u{ff1f}'])
            || all.iter().any(|word| COMES.contains(word))
            // Such as "The password is now", and nothing after it.
            || all.last().is_some_and(|word| SAYS.contains(word)));
    About { speaks, announces }
}

/// Whether "pass" is in it as a name for a password, and not as what tests do.
fn is_of_a_pass(sentence: &str) -> bool {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    let is_plain = |c: char| c.is_alphanumeric() || SIGNS.contains(c);
    words.iter().enumerate().any(|(at, word)| {
        let parts: Vec<String> = names(word).filter(|part| !part.is_empty()).collect();
        if !parts.iter().any(|part| part == "pass") {
            return false;
        }
        // A part of `DB_PASS` or `user/pass`.
        if parts.len() > 1 {
            return !parts.iter().any(|part| part == "fail");
        }
        let before = at.checked_sub(1).and_then(|at| names(words[at]).last());
        let does = before.as_ref().is_some_and(|word| DOES.contains(&&**word));
        let next = words.get(at + 1).map(|next| fold(next)).unwrap_or_default();
        let is_said = ["is", "was", "ist", "war", "lautet"].contains(&&*next)
            || word
                .trim_end_matches(|c| !is_plain(c))
                .ends_with([':', '='])
            || next.starts_with([':', '=']);
        match before {
            // "Pass the name", or "Pass: ".
            None => is_said,
            Some(_) => !does,
        }
    })
}

/// Whether it says as whom to sign in and with what, as in "Log in as admin with letmein".
fn is_sign_in(folded: &str) -> bool {
    let words = folded.split(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let is_in = |at: usize| match (words[at], words.get(at + 1)) {
        ("log" | "logs" | "logged" | "logging" | "sign" | "signs" | "signed" | "signing", next) => {
            next == Some(&"in")
        }
        // "Melde dich als", "angemeldet als".
        (word, _) => word.starts_with("meld") || word.ends_with("gemeldet"),
    };
    (0..words.len()).filter(|at| is_in(*at)).any(|at| {
        let after = &words[at + 1..];
        let Some(at) = after.iter().take(3).position(|w| ["as", "als"].contains(w)) else {
            return false;
        };
        let after = &after[at + 1..];
        let mut named = after.iter().take(NAMED_WITHIN);
        let with = named.position(|w| ["with", "using", "mit"].contains(w));
        with.is_some_and(|at| after.get(at + 1).is_none_or(|word| !WAYS.contains(word)))
    })
}

/// Whether it has a number to type in, as "482 913": beside the word, or alone.
fn is_code(folded: &str) -> bool {
    let is_between = |c: char| " -.\u{a0}\u{202f}".contains(c);
    let mut digits = 0;
    let mut longest = 0;
    let mut gap = 0;
    for character in folded.chars() {
        match character {
            c if c.is_numeric() => (digits, gap) = (digits + 1, 0),
            c if is_between(c) && gap == 0 => gap = 1,
            _ => (digits, gap) = (0, 0),
        }
        longest = longest.max(digits);
    }
    let mut words = folded.split(|c: char| !c.is_alphanumeric());
    let is_alone = !folded.contains(char::is_alphabetic);
    (4..=10).contains(&longest)
        && (is_alone || words.any(|word| word.ends_with("code") || word.ends_with("codes")))
}

/// In small letters, without accents and what else makes the same word look different.
fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for character in text.chars() {
        let character = match character {
            '\u{ff01}'..='\u{ff5e}' if character != '\u{ff1a}' && character != '\u{ff1f}' => {
                char::from_u32(character as u32 - 0xfee0).unwrap_or(character)
            }
            '\u{300}'..='\u{36f}' => continue,
            '\u{2019}' => '\'',
            other => other,
        };
        for small in character.to_lowercase() {
            match small {
                'à'..='å' | 'ā' | 'ă' | 'ą' => folded.push('a'),
                'ç' | 'ć' | 'č' => folded.push('c'),
                'è'..='ë' | 'ē' | 'ę' | 'ě' => folded.push('e'),
                'ì'..='ï' | 'ī' => folded.push('i'),
                'ł' => folded.push('l'),
                'ñ' | 'ń' => folded.push('n'),
                'ò'..='ö' | 'ø' | 'ō' => folded.push('o'),
                'ś' | 'š' => folded.push('s'),
                'ß' => folded.push_str("ss"),
                'ù'..='ü' | 'ū' => folded.push('u'),
                // What `to_lowercase` makes of a capital with a point.
                '\u{300}'..='\u{36f}' => {}
                other => folded.push(other),
            }
        }
    }
    folded
}

fn without_tags(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, tag)) = rest.split_once('<') {
        kept.push_str(before);
        match tag.split_once('>') {
            Some((_, after)) => rest = after,
            None => {
                kept.push_str(tag);
                return kept;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// The parts of all names: "api" and "key" of `API_KEY` and `apiKey`.
fn names(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).flat_map(|word| {
        let mut parts = Vec::new();
        let mut from = 0;
        let mut was_small = false;
        for (at, character) in word.char_indices() {
            if was_small && character.is_uppercase() {
                parts.push(fold(&word[from..at]));
                from = at;
            }
            was_small = character.is_lowercase();
        }
        parts.push(fold(&word[from..]));
        parts
    })
}

/// Whether a word has signs that are in no word that somebody would say.
pub(super) fn has_odd_signs(word: &str) -> bool {
    let is_size = is_size(word);
    let inner = word.trim_end_matches('+');
    !is_size
        && inner.contains(|c: char| "$%^&=@\\{}|?#*!+\"<>;,".contains(c) && !is_comma(inner, c))
}

/// One between digits, as in "1,000".
fn is_comma(word: &str, sign: char) -> bool {
    sign == ',' && word.chars().all(|c| c.is_ascii_digit() || ",.".contains(c))
}

/// Whether a word, without the signs around it, may be a secret by how it looks.
pub(super) fn looks_like_one(word: &str) -> bool {
    let has_long = |begins: &&str| word.len() >= begins.len() + 8 && word.starts_with(*begins);
    if VENDORS.iter().any(has_long) || has_odd_signs(word) || is_pair(word) {
        return true;
    }
    let is_mixed = word.chars().count() >= 8
        && word.contains(char::is_alphabetic)
        && word.contains(char::is_numeric);
    is_mixed && !is_size(word) && !is_version(word) && !is_time(word)
}

/// Such as `name:word`. Not `10:15`, `std::fmt` or `main.rs:42`.
fn is_pair(word: &str) -> bool {
    let word = word.replace("::", " ");
    let Some((name, rest)) = word.split_once(':') else {
        return false;
    };
    let is_number = |text: &str| text.chars().all(|c| c.is_ascii_digit() || c == ':');
    let is_place = (name.contains('.') || is_number(name)) && is_number(rest);
    !is_place && !is_time(&word)
}

/// Such as `120000ms`.
fn is_size(word: &str) -> bool {
    let unit = word.trim_start_matches(|c: char| c.is_ascii_digit() || ".,".contains(c));
    unit.len() < word.len() && UNITS.contains(&&*unit.to_lowercase())
}

/// Such as `v0.4.49` or `1.2.3-rc.1`.
fn is_version(word: &str) -> bool {
    let word = word.strip_prefix('v').unwrap_or(word);
    let (numbers, rest) = word.split_once('-').unwrap_or((word, ""));
    let is_number =
        |part: &str| (1..=5).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    let rest = rest.trim_end_matches(|c: char| c.is_ascii_digit());
    let is_known = ["", "alpha", "beta", "rc", "pre", "dev"].contains(&rest.trim_end_matches('.'));
    numbers.contains('.') && numbers.split('.').all(is_number) && is_known
}

/// Such as `2026-12-26T10:15:00Z`.
fn is_time(word: &str) -> bool {
    let is_like = |c: char, like: u8| match like {
        b'0' => c.is_ascii_digit(),
        _ => c == char::from(like),
    };
    let begins = word
        .chars()
        .zip(b"0000-00-00")
        .filter(|(c, like)| is_like(*c, **like));
    let rest = word.get(10..).unwrap_or_default();
    begins.count() == 10
        && rest.len() <= 20
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || "T:.Z+-".contains(c))
}
