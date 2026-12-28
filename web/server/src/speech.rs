//! What of an agent's answer is spoken, as text in pieces.
//!
//! Code, tables and addresses say little when they are read, and what may be a secret is not
//! for everybody in the room, nor for a voice service. **In doubt it is not read**: it can be
//! seen on the screen, and what was sent cannot be taken back. So a sentence that names a
//! password or the like is left out, with the one after it. One that is an ordinary word,
//! where nothing says what it is, cannot be found.

mod secrets;
#[cfg(test)]
mod tests;

use self::secrets::About;
use crate::backends::is_unseen;
use crate::reports::excerpt::{clean, is_item, parts, without_links, Part, ITEMS};
use crate::reports::State;

/// The longest piece, in characters.
pub const PIECE: usize = 900;
/// The same for a voice that takes a while for each: the first one, and any. It is by how long
/// they are to say, in letters: see [`length`].
const FIRST_SHORT: usize = 60;
const SHORT_PIECE: usize = 250;
/// As long as so many letters a digit is, as measured with dates, sizes and times.
const OF_DIGIT: usize = 7;
/// No less is cut off before a comma.
const LEAST: usize = 20;
/// The longest name in an announcement, in characters.
const MAX_NAME: usize = 60;
const CODE_IS_HERE: &str = "Here is code.";
const TABLE_IS_HERE: &str = "Here is a table.";
const SECRET_WAS_HERE: &str = "Something is left out that may be a secret.";
/// Instead of a word that may be one.
const HIDDEN: &str = "something left out";
/// Around code within a line: signs that no answer has when it gets here.
const OPEN: char = '\u{e000}';
const CLOSE: char = '\u{e001}';
/// The longest code that is read, in characters, and which signs it may have.
const MAX_CODE: usize = 40;
const SIGNS_IN_CODE: &str = "_-./";
/// What a sentence ends with, if a blank follows, and what ends one by itself.
const ENDS: &str = ".!?\u{2026}";
const ENDS_ALONE: &str = "\u{3002}\u{ff01}\u{ff1f}\u{964}";
/// What can come after that and still belongs to it.
const CLOSERS: &str = ")]\"'\u{201c}\u{201d}\u{2019}\u{bb}";
/// Those that end no sentence, without their last sign.
const SHORT: [&str; 18] = [
    "e.g", "i.e", "etc", "vs", "cf", "approx", "bzw", "ca", "usw", "inkl", "ggf", "evtl", "dr",
    "mr", "mrs", "nr", "u.a", "z.b",
];

/// A part of an answer that is spoken as one.
enum Block {
    /// With whether it is of a list.
    Text(String, bool),
    Code,
    Table,
    /// A private key.
    Key,
}

/// What of `answer` is spoken: pieces that end with a sentence, if one is not longer. Empty
/// if there is nothing but code and tables.
pub fn of(answer: &str) -> Vec<String> {
    let mut spoken = Spoken::default();
    let mut hides = Hides::Nothing;
    let mut was_of_list = false;
    for block in blocks(answer) {
        let (text, is_of_list) = match block {
            Block::Text(text, is_of_list) => (text, is_of_list),
            // What was to come is that.
            Block::Code => {
                (hides, was_of_list) = (Hides::Nothing, false);
                spoken.note(CODE_IS_HERE);
                continue;
            }
            Block::Table => {
                (hides, was_of_list) = (Hides::Nothing, false);
                spoken.note(TABLE_IS_HERE);
                continue;
            }
            Block::Key => {
                spoken.note(SECRET_WAS_HERE);
                continue;
            }
        };
        hides = match hides {
            Hides::Block if is_of_list => Hides::List,
            Hides::Sentence if is_of_list && !was_of_list => Hides::List,
            Hides::List if !is_of_list => Hides::Nothing,
            other => other,
        };
        was_of_list = is_of_list;
        let is_whole_list = hides == Hides::List;
        // What the last sentence hides of the next block.
        let mut next = hides;
        let text = marked(&text);
        let mut sentences = sentences(&text).into_iter().peekable();
        while let Some(sentence) = sentences.next() {
            let about = secrets::about(sentence);
            match about.speaks || hides != Hides::Nothing {
                true => spoken.note(SECRET_WAS_HERE),
                false => spoken.say(&words(sentence), sentences.peek().is_none()),
            }
            // A line, or a sign alone, is not what was to come.
            if !sentence.contains(char::is_alphanumeric) {
                continue;
            }
            next = match about {
                About {
                    announces: true, ..
                } => Hides::Block,
                About { speaks: true, .. } => Hides::Sentence,
                _ => Hides::Nothing,
            };
            hides = match hides {
                Hides::Block | Hides::List => hides,
                Hides::Sentence | Hides::Nothing => next,
            };
        }
        hides = match is_whole_list {
            true => Hides::List,
            false => next,
        };
    }
    spoken.pieces()
}

/// The words of `answer` that say in which language it is: without code, paths, names and
/// numbers, which are the same in all of them.
pub fn plain_words(answer: &str) -> Vec<String> {
    let mut words = Vec::new();
    for block in blocks(answer) {
        let Block::Text(text, _) = block else {
            continue;
        };
        for sentence in sentences(&marked(&text)) {
            let mut is_code = false;
            let parts = sentence.split_inclusive([OPEN, CLOSE]).map(|part| {
                let was_code = is_code;
                is_code = part.ends_with(OPEN);
                // So that what is around it stays apart.
                if was_code {
                    " "
                } else {
                    part
                }
            });
            let plain: String = parts.collect();
            for (at, word) in plain.split_whitespace().enumerate() {
                let word = word.trim_matches(|c: char| !c.is_alphanumeric());
                // What begins with a capital within a sentence is a name.
                let small = word.chars().skip(usize::from(at == 0));
                let is_small = !small.clone().any(char::is_uppercase);
                let is_letters =
                    |c: char| !c.is_ascii_punctuation() && !c.is_numeric() || c == '\'';
                if !word.is_empty() && is_small && word.chars().all(is_letters) {
                    words.push(word.to_lowercase());
                }
            }
        }
    }
    words
}

/// The pieces of [`of`] made shorter, for the voice of our own server. It needs up to half of the
/// time that a piece is heard to make it. So the first is short, to be heard soon, and none is
/// much longer than the one before, while which it is made.
pub fn shorter(pieces: &[String]) -> Vec<String> {
    let mut shorter = Vec::new();
    let mut most = FIRST_SHORT;
    let mut piece = String::new();
    let mut close = |piece: &mut String, most: &mut usize| {
        let length = length(piece);
        *most = (length * 3 / 2).clamp(FIRST_SHORT, SHORT_PIECE);
        shorter.push(std::mem::take(piece));
    };
    for sentence in pieces.iter().flat_map(|piece| sentences(piece)) {
        let mut rest = sentence;
        while !rest.is_empty() {
            let used = length(&piece);
            if used > 0 {
                if used + 1 + length(rest) <= most {
                    piece.push(' ');
                    piece.push_str(rest);
                    break;
                }
                close(&mut piece, &mut most);
                continue;
            }
            let at = clause(rest, most);
            piece.push_str(rest[..at].trim_end());
            rest = rest[at..].trim_start();
        }
    }
    if !piece.is_empty() {
        close(&mut piece, &mut most);
    }
    shorter
}

/// How long it takes to say this, in letters.
fn length(text: &str) -> usize {
    text.chars().map(length_of_one).sum()
}

fn length_of_one(c: char) -> usize {
    if c.is_numeric() {
        OF_DIGIT
    } else {
        1
    }
}

/// Where `text` gets longer than `most`, if it does.
fn end_of(text: &str, most: usize) -> Option<usize> {
    let mut length = 0;
    let mut characters = text.char_indices();
    let over = characters.find(|(_, c)| {
        length += length_of_one(*c);
        length > most
    });
    over.map(|(at, _)| at)
}

/// Where to cut a sentence that is alone in its piece: after a comma or the like, so that it
/// still sounds right. Rather a bit later than between two words.
fn clause(sentence: &str, most: usize) -> usize {
    let Some(most) = end_of(sentence, most) else {
        return sentence.len();
    };
    let end = end_of(sentence, SHORT_PIECE).unwrap_or(sentence.len());
    let least = sentence.char_indices().nth(LEAST);
    let least = least.map_or(0, |(least, _)| least);
    let commas = sentence[..end].match_indices([',', ';', ':']);
    let ends = commas.map(|(at, sign)| at + sign.len());
    let ends = ends.filter(|at| *at >= least && sentence[*at..].starts_with(' '));
    let (before, after): (Vec<usize>, Vec<usize>) = ends.partition(|at| *at <= most);
    let blank = || sentence[..end].rfind(' ').filter(|at| *at > 0);
    match (before.last(), after.first()) {
        (Some(at), _) | (None, Some(at)) => *at,
        (None, None) if end == sentence.len() => end,
        (None, None) => blank().unwrap_or(end),
    }
}

/// What is not read because of what was said before it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hides {
    Nothing,
    Sentence,
    /// The rest of this block, or the next one.
    Block,
    /// The whole list.
    List,
}

#[derive(Default)]
struct Spoken {
    sentences: Vec<String>,
    has_words: bool,
}

impl Spoken {
    /// A sentence of ours, once if it comes several times in a row.
    fn note(&mut self, sentence: &str) {
        if self.sentences.last().is_none_or(|last| last != sentence) {
            self.sentences.push(sentence.into());
        }
        self.has_words |= sentence == SECRET_WAS_HERE;
    }

    fn say(&mut self, sentence: &str, is_last: bool) {
        if !sentence.contains(char::is_alphanumeric) {
            return;
        }
        let mut sentence = sentence.to_owned();
        let is_over = |c: char| ENDS.contains(c) || ENDS_ALONE.contains(c) || ":;,".contains(c);
        let end = sentence.trim_end_matches(|c| CLOSERS.contains(c));
        // So that there is a pause after a heading.
        if is_last && !end.ends_with(is_over) {
            sentence.push('.');
        }
        self.sentences.push(sentence);
        self.has_words = true;
    }

    fn pieces(self) -> Vec<String> {
        let mut pieces: Vec<String> = Vec::new();
        if !self.has_words {
            return pieces;
        }
        let mut length = PIECE;
        for sentence in &self.sentences {
            for part in cut(sentence) {
                let more = part.chars().count();
                match pieces.last_mut() {
                    Some(piece) if length + 1 + more <= PIECE => {
                        piece.push(' ');
                        piece.push_str(part);
                        length += 1 + more;
                    }
                    _ => {
                        pieces.push(part.into());
                        length = more;
                    }
                }
            }
        }
        pieces
    }
}

/// A sentence that is too long, cut at blanks if there are any.
fn cut(sentence: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = sentence;
    while let Some((most, _)) = rest.char_indices().nth(PIECE) {
        let at = match rest[..most].rfind(' ') {
            Some(at) if at > 0 => at,
            _ => most,
        };
        parts.push(rest[..at].trim_end());
        rest = rest[at..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts
}

fn blocks(answer: &str) -> Vec<Block> {
    let mut answer = clean(answer);
    answer.retain(|c| !matches!(c, '\u{e000}'..='\u{f8ff}'));
    let mut blocks = Vec::new();
    // Whether the next line goes on with the last block.
    let mut goes_on = false;
    let mut is_key = false;
    for part in parts(&answer) {
        let line = match part {
            Part::Line(line) if is_key => {
                is_key = !(line.contains("END") && line.contains("KEY"));
                continue;
            }
            _ if is_key => continue,
            Part::Line(line) => line,
            Part::Empty => {
                goes_on = false;
                continue;
            }
            Part::Code | Part::Table => {
                goes_on = false;
                blocks.push(match part {
                    Part::Code => Block::Code,
                    _ => Block::Table,
                });
                continue;
            }
        };
        if line.contains("BEGIN") && line.contains("PRIVATE KEY") {
            (is_key, goes_on) = (true, false);
            blocks.push(Block::Key);
            continue;
        }
        let is_heading = line.starts_with('#');
        let is_of_list = is_item(line);
        let text = line.trim_start_matches('#').trim_start();
        let text = ITEMS.iter().find_map(|mark| text.strip_prefix(mark));
        let text = text.unwrap_or(line.trim_start_matches('#').trim_start());
        match blocks.last_mut() {
            Some(Block::Text(block, _)) if goes_on && !is_heading && !is_of_list => {
                block.push(' ');
                block.push_str(text);
            }
            _ => blocks.push(Block::Text(text.into(), is_of_list)),
        }
        goes_on = !is_heading;
    }
    blocks
}

/// The text without the signs of Markdown, and with [`OPEN`] and [`CLOSE`] around code. Code
/// is between two runs of as many backticks, or goes to the end if there is no second one.
fn marked(text: &str) -> String {
    let without_signs = |text: &str| {
        without_links(text)
            .replace(['*', '~'], "")
            .replace("__", "")
    };
    // `~/x` is a place, and no sign.
    let plain = |text: &str| without_signs(&text.replace("~/", "/"));
    let marks = |text: &str| text.len() - text.trim_start_matches('`').len();
    let mut marked = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        marked.push_str(&plain(&rest[..start]));
        marked.push(OPEN);
        let open = marks(&rest[start..]);
        rest = &rest[start + open..];
        loop {
            let Some(at) = rest.find('`') else {
                marked.push_str(rest);
                marked.push(CLOSE);
                return marked;
            };
            let run = marks(&rest[at..]);
            marked.push_str(&rest[..at]);
            if run == open {
                marked.push(CLOSE);
                rest = &rest[at + run..];
                break;
            }
            marked.push_str(&rest[at..at + run]);
            rest = &rest[at + run..];
        }
    }
    marked.push_str(&plain(rest));
    marked
}

/// The sentences of a block, each with the signs that end it.
fn sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut from = 0;
    let mut is_code = false;
    let mut characters = text.char_indices().peekable();
    while let Some((at, character)) = characters.next() {
        match character {
            OPEN => is_code = true,
            CLOSE => is_code = false,
            _ => {}
        }
        let ends_alone = ENDS_ALONE.contains(character);
        if is_code || !(ends_alone || ENDS.contains(character)) {
            continue;
        }
        let is_more = |c: char| ENDS.contains(c) || ENDS_ALONE.contains(c) || CLOSERS.contains(c);
        let mut end = at + character.len_utf8();
        while let Some((at, next)) = characters.next_if(|(_, next)| is_more(*next)) {
            end = at + next.len_utf8();
        }
        let is_followed = characters
            .peek()
            .is_some_and(|(_, next)| !next.is_whitespace());
        let is_end = ends_alone || !is_followed && !(character == '.' && is_short(&text[from..at]));
        if is_end {
            sentences.push(text[from..end].trim());
            from = end;
        }
    }
    sentences.push(text[from..].trim());
    sentences.retain(|sentence| !sentence.is_empty());
    sentences
}

/// Whether a point after this ends no sentence: `z. B.`, `e.g.`, `1. one`.
fn is_short(before: &str) -> bool {
    let last = before
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default();
    let last = last.trim_start_matches(|c: char| !c.is_alphanumeric());
    let mut characters = last.chars();
    let is_one = characters.next().is_some_and(char::is_alphabetic) && characters.next().is_none();
    let is_number = !last.is_empty() && last.chars().all(|c| c.is_ascii_digit());
    // A longer number is a year, or a count.
    is_one || is_number && last.len() <= 2 || SHORT.contains(&&*last.to_lowercase())
}

/// A sentence as it is spoken.
fn words(sentence: &str) -> String {
    let mut plain = String::with_capacity(sentence.len());
    let mut rest = sentence;
    while let Some((before, code)) = rest.split_once(OPEN) {
        plain.push_str(before);
        let (code, after) = code.split_once(CLOSE).unwrap_or((code, ""));
        if before.ends_with(char::is_alphanumeric) {
            plain.push(' ');
        }
        plain.push_str(&code_in_words(code));
        if after.starts_with(char::is_alphanumeric) {
            plain.push(' ');
        }
        rest = after;
    }
    plain.push_str(rest);
    let mut words: Vec<String> = Vec::new();
    for word in plain.split_whitespace().filter_map(word) {
        // Several in a row say no more than one.
        let is_again = ["code", HIDDEN].contains(&&*word) && words.last() == Some(&word);
        if !is_again {
            words.push(word);
        }
    }
    words.join(" ")
}

fn code_in_words(code: &str) -> String {
    let code = code.trim();
    let is_word = |c: char| c.is_alphabetic() || SIGNS_IN_CODE.contains(c);
    let is_read = code.chars().count() <= MAX_CODE
        && code.chars().all(is_word)
        && code.contains(char::is_alphabetic)
        && !secrets::looks_like_one(code);
    match is_read {
        true => {
            let words = code.split(|c| SIGNS_IN_CODE.contains(c));
            let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
            words.join(" ")
        }
        false => "code".into(),
    }
}

/// A word as it is spoken, if it is.
fn word(word: &str) -> Option<String> {
    const BEFORE: &str = "([{<\"'\u{201c}\u{201e}\u{201a}\u{2018}\u{ab}#_";
    const AFTER: &str = ")]}>\"'\u{201c}\u{201d}\u{2019}\u{bb}.,;:!?\u{2026}_";
    // Not in what is spoken.
    let is_sign = |c: char| "[]{}<>#_".contains(c);
    let core = word.trim_start_matches(|c| BEFORE.contains(c));
    let before = &word[..word.len() - core.len()];
    let is_after = |c: char| AFTER.contains(c) || ENDS_ALONE.contains(c);
    let end = core.trim_end_matches(is_after);
    let (core, after) = (end, &core[end.len()..]);
    let around = |core: &str| {
        let [before, after] = [before, after].map(|part| part.replace(is_sign, ""));
        Some(format!("{before}{core}{after}"))
    };
    if !core.contains(char::is_alphanumeric) {
        // Such as the question mark that stands alone in French.
        let is_kept = |c: char| ".,;:!?\u{2026}".contains(c) || ENDS_ALONE.contains(c);
        return (!word.is_empty() && word.chars().all(is_kept)).then(|| word.into());
    }
    if let Some(address) = address(core) {
        return around(&address);
    }
    let parts: Vec<&str> = core.split('/').filter(|part| !part.is_empty()).collect();
    let last = *parts.last()?;
    let is_path = core.starts_with(['/', '.']) || parts.len() > 2 || last.contains('.');
    if core.contains('/') && is_path {
        // Only this part of it is read, but a sign in any may say that it is none.
        return match secrets::has_odd_signs(core) || secrets::looks_like_one(last) {
            true => around(HIDDEN),
            false => around(&without_symbols(last)),
        };
    }
    if secrets::looks_like_one(core) {
        return around(HIDDEN);
    }
    around(&without_symbols(&parts.join(" ")))
}

/// Without arrows, pictures and signs that nobody says.
fn without_symbols(word: &str) -> String {
    let is_symbol = |c: char| {
        matches!(c, '\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}') || "[]{}<>\\^`".contains(c)
    };
    word.replace(is_symbol, "")
}

/// The host alone, if this is an address: the rest can be anything.
fn address(word: &str) -> Option<String> {
    let link = || Some("a link".to_owned());
    let rest = match word.split_once("://") {
        Some((_, rest)) => rest,
        None if word.starts_with("www.") => word,
        None if word.starts_with("mailto:") => return link(),
        None => return None,
    };
    // Someone's name or password is before it, or something is made to look like that.
    if word.contains('@') {
        return link();
    }
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    let is_plain = |c: char| c.is_alphanumeric() || c == '-' || c == '.';
    let is_host = host.contains(char::is_alphanumeric) && host.chars().all(is_plain);
    if !is_host || host.split('.').any(secrets::looks_like_one) {
        return link();
    }
    Some(format!("a link to {host}"))
}

/// What is said by itself of a terminal: words of ours, its name and that of its system.
/// `None` if there is nothing to say of this state. Never anything that an agent said.
pub fn announcement(
    terminal: Option<&str>,
    system: &str,
    state: State,
    reason: Option<&str>,
) -> Option<String> {
    let what = match state {
        State::Done => "done.".into(),
        State::Failed => "failed.".into(),
        State::NeedsYou => format!("Claude {}.", reason.unwrap_or("needs you")),
        _ => return None,
    };
    let terminal = terminal.and_then(name).unwrap_or("A terminal".into());
    let system = name(system).unwrap_or("a system".into());
    Some(format!("{terminal}, on {system}: {what}"))
}

/// Of so many at once.
pub fn summary(count: usize) -> String {
    format!("{count} terminals need you, or are done.")
}

/// Whoever is on a system can choose it.
fn name(name: &str) -> Option<String> {
    let is_seen = |c: &char| !(c.is_control() && !c.is_whitespace()) && !is_unseen(*c);
    let name: String = name.chars().filter(is_seen).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX_NAME).collect();
    Some(name.trim_end().to_owned()).filter(|name| !name.is_empty())
}
