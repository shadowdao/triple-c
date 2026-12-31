//! The pages: signing in, and the user's systems with their terminals. They are
//! part of the binary, so the container needs no files of its own.

use std::sync::LazyLock;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderName, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use super::in_hex;
use crate::error::ApiError;
use crate::secrets;
use crate::AppState;

/// Where the terminal page is. It alone may have inline styles.
pub const TERMINAL: &str = "/terminal";

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLE: &str = "text/css; charset=utf-8";
const IMAGE: &str = "image/svg+xml";
const PICTURE: &str = "image/png";
const MANIFEST: &str = "application/manifest+json";

const INDEX: &str = include_str!("../../static/index.html");
const APP: &str = include_str!("../../static/app.js");
const LOOK: &str = include_str!("../../static/app.css");
const LOGO: &str = include_str!("../../static/logo.svg");
const SHELL: &str = include_str!("../../static/shell.js");
const PAGE: &str = include_str!("../../static/terminal.html");
const TERMINALS: &str = include_str!("../../static/terminal.js");
const WRITE: &str = include_str!("../../static/write.js");
const TOUCH: &str = include_str!("../../static/touch.js");
const DICTATE: &str = include_str!("../../static/dictate.js");
const ALOUD: &str = include_str!("../../static/aloud.js");
const CALL: &str = include_str!("../../static/call.js");
const CALL_SOUND: &str = include_str!("../../static/call-sound.js");
const CAPTURE: &str = include_str!("../../static/capture.js");
const MANAGE: &str = include_str!("../../static/manage.js");
const UPDATES: &str = include_str!("../../static/updates.js");
const BACKENDS: &str = include_str!("../../static/backends.js");
const WAKING: &str = include_str!("../../static/waking.js");
const BACKEND_RULES: &str = include_str!("../../static/backend-rules.js");
const TEAMS: &str = include_str!("../../static/teams.js");
const SETTINGS: &str = include_str!("../../static/settings.js");
/// With the names that not everybody may set.
static VARIABLES: LazyLock<String> = LazyLock::new(|| {
    let file = include_str!("../../static/variables.js");
    format!("{file}\nconst VARIABLE_RULES = {};\n", secrets::rules())
});
const MEMORY: &str = include_str!("../../static/memory.js");
const AGENTS: &str = include_str!("../../static/agents.js");
const DEVICE: &str = include_str!("../../static/device.js");
const WORKER: &str = include_str!("../../static/worker.js");
const APP_MANIFEST: &str = include_str!("../../static/manifest.webmanifest");
const SYSTEMS: &str = include_str!("../../static/systems.js");
const SIGN_IN: &str = include_str!("../../static/sign-in.js");
const FINISH_PAGE: &str = include_str!("../../static/finish.html");
const FINISH: &str = include_str!("../../static/finish.js");
const OPEN_PAGE: &str = include_str!("../../static/open-page.js");
const PORTS: &str = include_str!("../../static/ports.js");
const FILES: &str = include_str!("../../static/files.js");
const UPLOADS: &str = include_str!("../../static/uploads.js");
const PORT_PAGE: &str = include_str!("../../static/port.html");
const PORT: &str = include_str!("../../static/port.js");
const COPIES: &str = include_str!("../../static/copies.js");
const MOVE_PAGE: &str = include_str!("../../static/move.html");
const MOVE: &str = include_str!("../../static/move.js");
const EDITOR: &str = include_str!("../../static/editor.js");
const OPEN_EDITOR_PAGE: &str = include_str!("../../static/open-editor.html");
const OPEN_EDITOR: &str = include_str!("../../static/open-editor.js");
const EDITOR_ADMIN: &str = include_str!("../../static/editor-admin.js");
const EXTENSION_PRIVACY: &str = include_str!("../../static/extension-privacy.html");
const ADMIN_PAGE: &str = include_str!("../../static/admin.html");
const ADMIN: &str = include_str!("../../static/admin.js");
const VOICE_ADMIN: &str = include_str!("../../static/voice-admin.js");
const PLATFORM_AWS: &str = include_str!("../../static/platform-aws.js");
const XTERM: &str = include_str!("../../static/vendor/xterm/xterm.js");
const XTERM_LOOK: &str = include_str!("../../static/vendor/xterm/xterm.css");
const XTERM_FIT: &str = include_str!("../../static/vendor/addon-fit/addon-fit.js");

/// For whoever installs the page as an app, and for notifications.
const PICTURES: [(&str, &[u8]); 5] = [
    ("/icon-192.png", include_bytes!("../../static/icon-192.png")),
    ("/icon-512.png", include_bytes!("../../static/icon-512.png")),
    (
        "/icon-maskable.png",
        include_bytes!("../../static/icon-maskable.png"),
    ),
    (
        "/icon-apple.png",
        include_bytes!("../../static/icon-apple.png"),
    ),
    ("/badge.png", include_bytes!("../../static/badge.png")),
];

/// Says with each answer of the API which version of the pages goes with it.
pub const VERSION_HEADER: HeaderName = HeaderName::from_static("x-page-version");

/// Changes when any of the files does.
pub fn version() -> &'static str {
    static VERSION: LazyLock<String> = LazyLock::new(|| {
        let files = [
            INDEX,
            APP,
            LOOK,
            LOGO,
            SHELL,
            PAGE,
            TERMINALS,
            WRITE,
            TOUCH,
            DICTATE,
            ALOUD,
            CAPTURE,
            CALL,
            CALL_SOUND,
            MANAGE,
            BACKENDS,
            WAKING,
            BACKEND_RULES,
            TEAMS,
            SETTINGS,
            &VARIABLES,
            MEMORY,
            AGENTS,
            DEVICE,
            WORKER,
            APP_MANIFEST,
            SYSTEMS,
            ADMIN_PAGE,
            ADMIN,
            VOICE_ADMIN,
            PLATFORM_AWS,
            XTERM,
            XTERM_LOOK,
            XTERM_FIT,
            SIGN_IN,
            FINISH_PAGE,
            FINISH,
            OPEN_PAGE,
            PORTS,
            FILES,
            UPLOADS,
            UPDATES,
            PORT_PAGE,
            PORT,
            COPIES,
            MOVE_PAGE,
            MOVE,
            EDITOR,
            OPEN_EDITOR_PAGE,
            OPEN_EDITOR,
            EDITOR_ADMIN,
            EXTENSION_PRIVACY,
        ];
        let mut hash = Sha256::new();
        for file in files {
            hash.update(Sha256::digest(file));
        }
        for (_, picture) in PICTURES {
            hash.update(Sha256::digest(picture));
        }
        in_hex(&hash.finalize()[..16])
    });
    &VERSION
}

/// A browser may keep it, but asks each time whether it is still right. If not,
/// a page could get a script of another version.
fn file(headers: &HeaderMap, kind: &'static str, content: impl IntoResponse) -> Response {
    let tag = format!("\"{}\"", version());
    // A proxy that compresses makes a weak tag of it.
    let has_it = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|tags| tags.to_str().ok())
        .flat_map(|tags| tags.split(','))
        .map(|given| given.trim().trim_start_matches("W/"))
        .any(|given| given == tag || given == "*");
    let caching = [
        (header::CACHE_CONTROL, "no-cache".to_owned()),
        (header::ETAG, tag),
    ];
    match has_it {
        true => (StatusCode::NOT_MODIFIED, caching).into_response(),
        false => (caching, [(header::CONTENT_TYPE, kind)], content).into_response(),
    }
}

pub async fn index(headers: HeaderMap) -> Response {
    file(&headers, HTML, INDEX)
}

/// A file of its own: the content security policy allows no inline script.
pub async fn script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, APP)
}

/// The look of every page, also of the one that says a sign-in failed.
pub async fn style(headers: HeaderMap) -> Response {
    file(&headers, STYLE, LOOK)
}

pub async fn logo(headers: HeaderMap) -> Response {
    file(&headers, IMAGE, LOGO)
}

/// The top of the pages for signed-in users.
pub async fn shell_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, SHELL)
}

pub async fn terminal(headers: HeaderMap) -> Response {
    // So that its scripts know which version they are of.
    static PAGE_NOW: LazyLock<String> = LazyLock::new(|| PAGE.replace("{version}", version()));
    file(&headers, HTML, PAGE_NOW.as_str())
}

pub async fn terminal_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, TERMINALS)
}

/// The box under a terminal of Claude.
pub async fn write_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, WRITE)
}

/// Scrolling with a finger, and the keys under a terminal.
pub async fn touch_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, TOUCH)
}

/// Speaking into that box.
pub async fn dictate_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, DICTATE)
}

/// The part of it that runs where the sound is.
pub async fn capture_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, CAPTURE)
}

/// Voice calls with Claude.
pub async fn call_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, CALL)
}

/// The part of them that runs where the sound is.
pub async fn call_sound_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, CALL_SOUND)
}

/// Reading answers aloud, and saying which terminal is done.
pub async fn aloud_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, ALOUD)
}

/// The part of the page for admins that is about platforms at AWS.
pub async fn platform_aws_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, PLATFORM_AWS)
}

/// The part of the page for admins that is about dictation and reading aloud.
pub async fn voice_admin_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, VOICE_ADMIN)
}

/// Creating a system, and the settings of one.
pub async fn manage_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, MANAGE)
}

/// The lists, forms and choices of backends, for both pages that have them.
pub async fn backends_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, BACKENDS)
}

/// Waking the computers of backends, for the page of systems and terminals.
pub async fn waking_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, WAKING)
}

pub async fn teams_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, TEAMS)
}

pub async fn backend_rules_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, BACKEND_RULES)
}

pub async fn settings_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, SETTINGS)
}

/// Variables and secrets, for both pages that have them.
pub async fn variables_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, VARIABLES.as_str())
}

/// The shared memory, for both pages that have it.
pub async fn memory_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, MEMORY)
}

/// How the user's agents are doing.
pub async fn agents_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, AGENTS)
}

/// Notifications in this browser.
pub async fn device_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, DEVICE)
}

/// What shows them while no page is open. It is at the top, or it could not be for
/// all pages.
pub async fn worker(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, WORKER)
}

/// What makes an app of the page.
pub async fn manifest(headers: HeaderMap) -> Response {
    file(&headers, MANIFEST, APP_MANIFEST)
}

pub async fn picture(uri: Uri, headers: HeaderMap) -> Response {
    match PICTURES.iter().find(|(path, _)| *path == uri.path()) {
        Some((_, picture)) => file(&headers, PICTURE, *picture),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The list of systems, and which part of the page is shown.
pub async fn systems_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, SYSTEMS)
}

/// Finishing a sign-in, for both pages that do it.
pub async fn sign_in_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, SIGN_IN)
}

/// Where a browser is sent with the address of a sign-in in the fragment, which
/// it does not send to the service.
pub async fn finish(headers: HeaderMap) -> Response {
    file(&headers, HTML, FINISH_PAGE)
}

pub async fn finish_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, FINISH)
}

/// The updates of a system.
pub async fn updates_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, UPDATES)
}

/// What a program on a system wants to open.
pub async fn open_page_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, OPEN_PAGE)
}

/// The addresses of a system's ports.
pub async fn ports_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, PORTS)
}

/// The files of a system.
pub async fn files_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, FILES)
}

/// Those on their way into one.
pub async fn uploads_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, UPLOADS)
}

/// Copies of projects from the desktop app, at their system.
pub async fn copies_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, COPIES)
}

/// Where the line with a code leads that belongs into the desktop app. The code is in the
/// fragment, which a browser does not send.
pub async fn move_page(headers: HeaderMap) -> Response {
    file(&headers, HTML, MOVE_PAGE)
}

pub async fn move_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, MOVE)
}

/// The editor of a system, in the list.
pub async fn editor_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, EDITOR)
}

/// Who may use the editor.
pub async fn editor_admin_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, EDITOR_ADMIN)
}

/// Where a browser is sent from the address of a port, with its name and more in the
/// fragment. There is none without such addresses.
pub async fn port(State(state): State<AppState>, headers: HeaderMap) -> Response {
    of_ports(&state, &headers, HTML, PORT_PAGE)
}

pub async fn port_script(State(state): State<AppState>, headers: HeaderMap) -> Response {
    of_ports(&state, &headers, SCRIPT, PORT)
}

/// The way to the editor of a system, which has an address as a port has.
pub async fn open_editor(State(state): State<AppState>, headers: HeaderMap) -> Response {
    of_ports(&state, &headers, HTML, OPEN_EDITOR_PAGE)
}

pub async fn open_editor_script(State(state): State<AppState>, headers: HeaderMap) -> Response {
    of_ports(&state, &headers, SCRIPT, OPEN_EDITOR)
}

fn of_ports(
    state: &AppState,
    headers: &HeaderMap,
    kind: &'static str,
    content: &'static str,
) -> Response {
    match state.config.ports_domain {
        Some(_) => file(headers, kind, content),
        None => ApiError::NotFound.into_response(),
    }
}

/// What the browser extension does with data. The stores ask for its address, so
/// it is there whether or not the service says where the extension is.
pub async fn extension_privacy(headers: HeaderMap) -> Response {
    file(&headers, HTML, EXTENSION_PRIVACY)
}

/// The page for admins. Anybody gets it: what it shows comes from the API, which
/// decides who may have it.
pub async fn admin(headers: HeaderMap) -> Response {
    static PAGE_NOW: LazyLock<String> =
        LazyLock::new(|| ADMIN_PAGE.replace("{version}", version()));
    file(&headers, HTML, PAGE_NOW.as_str())
}

pub async fn admin_script(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, ADMIN)
}

pub async fn xterm(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, XTERM)
}

pub async fn xterm_style(headers: HeaderMap) -> Response {
    file(&headers, STYLE, XTERM_LOOK)
}

pub async fn xterm_fit(headers: HeaderMap) -> Response {
    file(&headers, SCRIPT, XTERM_FIT)
}

#[cfg(test)]
mod tests {
    /// Or a browser would keep an old one of it after an update.
    #[test]
    fn each_file_counts_for_the_version() {
        let text = include_str!("page.rs");
        let (_, rest) = text.split_once("let files = [").unwrap();
        let (list, _) = rest.split_once("];").unwrap();
        let counted: Vec<_> = list
            .split(',')
            .map(|one| one.trim().trim_start_matches('&'))
            .collect();
        let files = text
            .lines()
            .filter(|line| line.starts_with("const ") && line.contains("include_str!"));
        for file in files {
            let name = file.split([' ', ':']).nth(1).unwrap();
            assert!(counted.contains(&name), "{name}");
        }
    }
}
