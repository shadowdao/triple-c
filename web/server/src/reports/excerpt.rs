//! The beginning of what an agent said, as one line of plain words. It can be
//! anything, also something that is made to look like a part of the page.

use crate::backends::is_unseen;

/// The longest, in characters.
pub(super) const LONGEST: usize = 200;
/// Instead of what is left out.
const LEFT_OUT: char = '\u{2026}';

/// Without code, tables and addresses, which say little in one line and are where
/// a password is most likely. `None` if nothing is left.
pub(super) fn of(message: &str) -> Option<String> {
    let message: String = message
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control() && !is_unseen(*c))
        .collect();
    let mut words = String::new();
    let mut fence: Option<&str> = None;
    let mut lines = message.lines().peekable();
    let mut is_table = false;
    while let Some(line) = lines.next() {
        let line = line.trim_start_matches([' ', '\t', '>']);
        let mark = ["```", "~~~"]
            .into_iter()
            .find(|mark| line.starts_with(mark));
        match (fence, mark) {
            (Some(open), Some(mark)) if open == mark => fence = None,
            (None, Some(mark)) => fence = Some(mark),
            _ => {}
        }
        if fence.is_some() || mark.is_some() {
            continue;
        }
        // The line under the head of a table says that it is one.
        is_table = line.contains('|') && (is_table || lines.peek().is_some_and(|l| is_rule(l)));
        if is_table || line.starts_with('|') || is_rule(line) {
            continue;
        }
        words.push_str(&plain(line));
        words.push(' ');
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

/// Such as `|---|:-:|`, or `---`.
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.contains("--") && line.chars().all(|c| "|-: ".contains(c))
}

/// A line without the signs of Markdown.
fn plain(line: &str) -> String {
    let line = line.trim_start_matches('#').trim_start();
    let item = ["- ", "* ", "+ "];
    let line = item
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
fn without_links(line: &str) -> String {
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
