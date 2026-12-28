//! A program on a system opens a page in the browser of whoever has its terminal
//! open: `claude auth login`, `gh`, and all else that asks `xdg-open` or
//! `$BROWSER`.
//!
//! The image has a stand-in under all those names, `triple-c-open`. That one
//! writes to its controlling terminal, where tmux drops what it says. This
//! service puts its own in the same place, so that terminals that are open have it
//! too, and no system has to be rebuilt for it.
//!
//! **What it hands over is hostile**, whoever wrote it, and can have a code in it.
//! It passes through this service as any output does: nothing here reads, logs or
//! keeps it. The page checks it, and opens nothing by itself: see
//! `static/open-page.js`.

use zeroize::Zeroizing;

use crate::agent::AgentClient;
use crate::terminals;

const PUT: &str = include_str!("pages/put.sh");
const OPEN: &str = include_str!("pages/open.sh");
/// The variable with the text of the stand-in.
const TEXT: &str = "TRIPLE_C_OPEN";

/// Puts the stand-in on the system. A terminal is as good without it, but for this,
/// so nothing waits for it to work.
pub async fn put(agent: &AgentClient) {
    // With its path: the user can put another one before it.
    let command = ["/bin/sh", "-c", PUT, "triple-c-pages"].map(String::from);
    let text = Zeroizing::new(format!("{TEXT}={}", OPEN.trim_end()));
    let problem = match terminals::run_as_root(agent, command.to_vec(), &[text]).await {
        Ok(done) if done.exit_code == 0 => return,
        Ok(done) => format!("it ended with {}", done.exit_code),
        Err(error) => error.to_string(),
    };
    tracing::debug!("a system has no stand-in for a browser: {problem}");
}

#[cfg(test)]
mod tests;
