//! The beginning of what an agent said, as one line of plain words. It can be
//! anything, also something that is made to look like a part of the page.

use crate::backends::is_unseen;

/// The longest, in characters.
pub(super) const LONGEST: usize = 200;
/// Instead of what is left out.
const LEFT_OUT: char = '\u{2026}';
pub(crate) const ITEMS: [&str; 3] = ["- ", "* ", "+ "];

/// What a message is made of.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Part<'a> {
    /// A line of text, without what quotes it.
    Line(&'a str),
    /// One that is empty, or only drawn.
    Empty,
    /// A line of a block of code, or a sign at its ends.
    Code,
    /// A line of a table.
    Table,
}

/// Without code, tables and addresses, which say little in one line and are where
/// a password is most likely. `None` if nothing is left.
pub(super) fn of(message: &str) -> Option<String> {
    let message = clean(message);
    let mut words = String::new();
    for part in parts(&message) {
        if let Part::Line(line) = part {
            words.push_str(&plain(line));
            words.push(' ');
        }
    }
    let words: Vec<&str> = words.split_whitespace().collect();
    let words = words.join(" ");
    // Nothing but what was left out, or signs.
    if !words.contains(char::is_alphanumeric) {
        return None;
    }
    let mut short: String = words.chars().take(LONGEST).collect();
    if short.len() < words.len() {
        short.pop();
        short.truncate(short.trim_end().len());
        short.push(LEFT_OUT);
    }
    Some(short)
}

/// Without what nobody sees.
pub(crate) fn clean(message: &str) -> String {
    let is_seen = |c: &char| matches!(c, '\n' | '\t') || !c.is_control() && !is_unseen(*c);
    message.chars().filter(is_seen).collect()
}

/// The lines of a message by what they are.
pub(crate) fn parts(message: &str) -> impl Iterator<Item = Part<'_>> {
    let mut fence: Option<&str> = None;
    // Lines that begin far to the right are code after an empty line, unless they
    // belong to a list.
    let mut is_after_empty = true;
    let mut is_in_list = false;
    let mut is_code = false;
    let mut lines = message.lines().peekable();
    let mut is_table = false;
    std::iter::from_fn(move || {
        let line = lines.next()?;
        let is_far = line.starts_with("    ") || line.starts_with('\t');
        let line = line.trim_start_matches([' ', '\t', '>']);
        if let Some(open) = fence {
            if closes(line, open) {
                fence = None;
            }
            return Some(Part::Code);
        }
        fence = opens(line);
        if fence.is_some() {
            return Some(Part::Code);
        }
        if line.is_empty() {
            is_after_empty = true;
            return Some(Part::Empty);
        }
        is_code = is_far && !is_in_list && (is_after_empty || is_code);
        is_after_empty = false;
        if is_code {
            return Some(Part::Code);
        }
        is_in_list = is_item(line) || is_in_list && is_far;
        // The line under the head of a table says that it is one.
        is_table = line.contains('|') && (is_table || lines.peek().is_some_and(|l| is_rule(l)));
        Some(match line {
            _ if is_table || line.starts_with('|') => Part::Table,
            _ if is_rule(line) => Part::Empty,
            _ => Part::Line(line),
        })
    })
}

/// The signs that a block of code begins with, if this line does. What comes after
/// them says what it is, and has none of them: else it is code within a line.
fn opens(line: &str) -> Option<&str> {
    let sign = line.chars().next().filter(|c| "`~".contains(*c))?;
    let rest = line.trim_start_matches(sign);
    let marks = &line[..line.len() - rest.len()];
    let is_one = marks.len() >= 3 && !(sign == '`' && rest.contains('`'));
    is_one.then_some(marks)
}

/// Whether it ends the block that began with `open`: with as many of the same
/// signs at least, and nothing after them.
fn closes(line: &str, open: &str) -> bool {
    let line = line.trim_end();
    let sign = &open[..1];
    line.len() >= open.len() && line.trim_start_matches(sign).is_empty()
}

/// Such as `- one` or `2. two`.
pub(crate) fn is_item(line: &str) -> bool {
    let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let is_numbered = number.len() < line.len() && number.starts_with([')', '.']);
    is_numbered || ITEMS.iter().any(|mark| line.starts_with(mark))
}

/// Such as `|---|:-:|`, or `---`.
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.contains("--") && line.chars().all(|c| "|-: ".contains(c))
}

/// A line without the signs of Markdown.
fn plain(line: &str) -> String {
    let line = line.trim_start_matches('#').trim_start();
    let line = ITEMS
        .iter()
        .find_map(|mark| line.strip_prefix(mark))
        .unwrap_or(line);
    let line = without_code(line);
    let line = without_links(&line);
    let words = line.split_whitespace().map(|word| {
        let is_address = word.contains("://") || word.contains("www.");
        match is_address {
            true => LEFT_OUT.to_string(),
            false => word.replace("**", "").replace("__", ""),
        }
    });
    let words: Vec<String> = words.collect();
    words.join(" ")
}

/// Code is between two runs of as many backticks, or goes to the end of the line
/// if there is no second one.
fn without_code(line: &str) -> String {
    let mut kept = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        kept.push_str(&rest[..start]);
        kept.push(LEFT_OUT);
        let marks = |text: &str| text.len() - text.trim_start_matches('`').len();
        let open = marks(&rest[start..]);
        rest = &rest[start + open..];
        loop {
            let Some(at) = rest.find('`') else {
                return kept;
            };
            let run = marks(&rest[at..]);
            rest = &rest[at + run..];
            if run == open {
                break;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// `[text](address)` becomes the text.
pub(crate) fn without_links(line: &str) -> String {
    let mut kept = String::new();
    let mut rest = line;
    while let Some(at) = rest.find("](") {
        let (before, address) = rest.split_at(at);
        // Whatever is before it was no beginning of a link.
        match before.rfind('[') {
            Some(open) => {
                kept.push_str(before[..open].trim_end_matches('!'));
                kept.push_str(&before[open + 1..]);
            }
            None => kept.push_str(before),
        }
        rest = address.split_once(')').map_or("", |(_, rest)| rest);
    }
    kept.push_str(rest);
    kept
}
