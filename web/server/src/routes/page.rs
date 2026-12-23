//! The pages: who is signed in, and a terminal to try. They are part of the
//! binary, so the container needs no files of its own.

use axum::http::header;
use axum::response::IntoResponse;

/// Where the terminal page is. It alone may have inline styles.
pub const TERMINAL: &str = "/terminal";

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLE: &str = "text/css; charset=utf-8";

fn file(kind: &'static str, content: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], content)
}

pub async fn index() -> impl IntoResponse {
    file(HTML, include_str!("../../static/index.html"))
}

/// A file of its own: the content security policy allows no inline script.
pub async fn script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/app.js"))
}

pub async fn terminal() -> impl IntoResponse {
    file(HTML, include_str!("../../static/terminal.html"))
}

pub async fn terminal_script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/terminal.js"))
}

pub async fn xterm() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/vendor/xterm/xterm.js"))
}

pub async fn xterm_style() -> impl IntoResponse {
    file(STYLE, include_str!("../../static/vendor/xterm/xterm.css"))
}

pub async fn xterm_fit() -> impl IntoResponse {
    file(
        SCRIPT,
        include_str!("../../static/vendor/addon-fit/addon-fit.js"),
    )
}
