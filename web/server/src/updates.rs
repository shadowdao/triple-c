//! Updates of systems: of the VM, the workspace and Claude Code.
//!
//! The work is done in the VM by `updates/triple-c-update`.

use std::sync::LazyLock;

pub mod facts;
pub mod window;

/// The kit as it is sent, without its comments: it goes in a variable of the environment, and
/// they are a fifth of it. It stays the same program: see `tests/update_facts.rs`.
pub fn kit() -> &'static str {
    static KIT: LazyLock<String> =
        LazyLock::new(|| without_comments(include_str!("updates/triple-c-update")));
    &KIT
}

/// Only for how the kit is written: comments on lines of their own, and docstrings that
/// begin a line. Another text of several lines with a line that begins with `#` would be
/// damaged; the test would notice.
fn without_comments(program: &str) -> String {
    const QUOTES: &str = "\"\"\"";
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut lines = program.lines();
    // Which program runs it.
    let mut sent = format!("{}\n", lines.next().unwrap_or_default());
    let mut in_text = false;
    // How far a docstring was indented after which nothing has come yet.
    let mut only = None;
    while let Some(line) = lines.next() {
        let begins = line.trim_start();
        if !in_text {
            if begins.is_empty() || begins.starts_with('#') {
                continue;
            }
            if let Some(rest) = begins.strip_prefix(QUOTES) {
                if !rest.contains(QUOTES) {
                    lines.by_ref().find(|line| line.contains(QUOTES));
                }
                only = Some(indent(line));
                continue;
            }
            // It was all that there was.
            if let Some(was) = only.take().filter(|was| indent(line) < *was) {
                sent += &format!("{:was$}pass\n", "");
            }
        }
        in_text ^= line.matches(QUOTES).count() % 2 == 1;
        sent += line;
        sent.push('\n');
    }
    sent
}
