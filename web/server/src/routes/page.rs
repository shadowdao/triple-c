//! The pages: signing in, and the user's systems with their terminals. They are
//! part of the binary, so the container needs no files of its own.

use axum::http::header;
use axum::response::IntoResponse;

/// Where the terminal page is. It alone may have inline styles.
pub const TERMINAL: &str = "/terminal";

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLE: &str = "text/css; charset=utf-8";
const IMAGE: &str = "image/svg+xml";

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

/// The look of every page, also of the one that says a sign-in failed.
pub async fn style() -> impl IntoResponse {
    file(STYLE, include_str!("../../static/app.css"))
}

pub async fn logo() -> impl IntoResponse {
    file(IMAGE, include_str!("../../static/logo.svg"))
}

/// The top of the pages for signed-in users.
pub async fn shell_script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/shell.js"))
}

pub async fn terminal() -> impl IntoResponse {
    file(HTML, include_str!("../../static/terminal.html"))
}

pub async fn terminal_script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/terminal.js"))
}

/// Creating a system, and the settings of one.
pub async fn manage_script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/manage.js"))
}

/// The list of systems, and which part of the page is shown.
pub async fn systems_script() -> impl IntoResponse {
    file(SCRIPT, include_str!("../../static/systems.js"))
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
