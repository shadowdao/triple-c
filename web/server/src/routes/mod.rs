//! Every route the service answers, in one table with who may use it.

use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderName, HeaderValue, Method};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put, MethodRouter};
use axum::{Json, Router};
use sqlx::{Postgres, Transaction};

use crate::auth::session::is_secure;
use crate::auth::{guard, Access, Area, Rule};
use crate::client_address;
use crate::dictation::MOST_BYTES;
use crate::error::ApiError;
use crate::hosts;
use crate::memory::MOVE_PIECE;
use crate::serve::Peer;
use crate::AppState;

mod activity;
mod admin_updates;
mod agents;
mod aws;
mod backend_rules;
mod backends;
mod calls;
pub(crate) mod connect;
mod devices;
mod editor;
mod emergencies;
mod extract;
mod files;
mod finish;
mod groups;
mod limit;
mod limits;
mod mcp;
mod me;
mod message;
mod moves;
mod notes;
mod open_editor;
mod page;
mod platforms;
mod ports;
mod preferences;
mod reading;
mod receive;
mod secrets;
mod settings;
mod sign_in;
mod snapshots;
mod speaking;
mod systems;
mod teams;
mod terminals;
mod tokens;
mod update_window;
mod updates;
mod users;
mod voice;
mod voice_services;
mod waking;

pub use connect::{report_refused as report_refused_connections, ConnectTiming};
pub use limit::{
    ActivityLimit, AgentLimit, AwsLimit, ConnectLimit, MoveLimit, NotesLimit, SignInLimit,
    TokenLimit,
};
pub(crate) use limit::{AWS_LIMIT, MOVE_LIMIT, REQUESTS_OF_MOVE};
pub use sign_in::{prune as prune_sign_ins, report_turned_away};
pub use terminals::TerminalTiming;

/// The body limit of a route that takes no body: enough for what a client may
/// send anyway, such as `{}`.
pub const NO_BODY: usize = 1024;

/// The body limit of a route that reads JSON. The largest is a platform, with
/// two certificates of 16 KiB and little else.
pub const JSON_BODY: usize = 64 * 1024;

/// The body limit of a route about files: the longest path and two names, of which each odd
/// byte takes three. Their bodies stay until the system has answered.
pub const FILES_BODY: usize = 16 * 1024;
/// The same with a piece of an upload behind it.
pub const UPLOAD_BODY: usize = FILES_BODY + crate::files::MOST_PIECE;
const _: () = assert!(UPLOAD_BODY <= 1 << 20, "nginx takes no more by itself");
const _: () = assert!(
    crate::files::MOST_UPLOADS * UPLOAD_BODY + 2 * crate::memory::MOST_OF_BODIES_PER_USER
        <= crate::memory::MOST_OF_BODIES,
    "uploads take the room of all other bodies"
);

/// The body limit of a route that reads a secret. The store takes values of 64
/// KiB, of which JSON can make six times that: a control character becomes
/// `\u0001`. The rest is for the other fields.
pub const SECRET_BODY: usize = (6 * 64 + 16) * 1024;

/// The body limit of a route that reads a set-up script, of up to 32 KiB before
/// JSON makes six times that of it, and up to 20 repositories. Also of one that
/// reads settings, with instructions of the same length, or a note, which has half of it.
pub const SET_UP_BODY: usize = (6 * 32 + 64) * 1024;

/// The body limit of the route that takes a picture as it is.
pub const PICTURE_BODY: usize = crate::pictures::MOST;

/// Where systems dial in.
const CONNECT: &str = "/connect";

/// What `Strict-Transport-Security` says: a year.
pub(crate) const ONLY_HTTPS: &str = "max-age=31536000";

/// Whether systems and what runs on them ask for `path`, and never a browser.
pub(crate) fn is_for_machines(path: &str) -> bool {
    path == CONNECT || is_for_agents(path)
}

/// Whether the agents in terminals ask for `path`, or Claude Code for them.
fn is_for_agents(path: &str) -> bool {
    path == mcp::PATH || path == aws::PATH
}

/// One method on one path.
pub struct Route {
    /// The only method served, whatever else `handler` answers. GET includes
    /// HEAD.
    pub method: Method,
    pub path: &'static str,
    pub access: Access,
    /// What the route is about, if it is something that admins manage. An API token
    /// for that area may use it: GET if it may read, and all else only if it may
    /// change. Without an area no token may.
    pub area: Option<Area>,
    /// Whether the path names an object someone can own. `tests/access.rs`
    /// checks that such a route hides it from everybody else.
    pub object: bool,
    /// The most bytes of a request's body that are taken; a longer one is
    /// refused. [`NO_BODY`] unless the handler reads one.
    pub body_limit: usize,
    /// Whether the handler gets the body as it arrives, and looks itself at how long it
    /// is and how long it takes. All others get it whole.
    pub is_streamed: bool,
    /// Whether the body is a piece of an upload, which has room of its own.
    pub is_upload: bool,
    /// Whether requests count towards [`SignInLimit`] and are refused when
    /// there are too many: for what anybody can call and costs work in the
    /// database or at the provider.
    pub sign_in_limit: bool,
    /// Whether a request is a use of the session, which keeps it from running
    /// out. Not so for what the page sends by itself, with nobody there.
    pub is_use: bool,
    pub handler: MethodRouter<AppState>,
}

pub fn table() -> Vec<Route> {
    let route = |method, path, access, handler| Route {
        method,
        path,
        access,
        area: None,
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler,
    };
    vec![
        route(Method::GET, "/healthz", Access::Public, get(healthz)),
        route(Method::GET, "/", Access::Public, get(page::index)),
        route(Method::GET, "/app.js", Access::Public, get(page::script)),
        route(Method::GET, "/app.css", Access::Public, get(page::style)),
        route(Method::GET, "/logo.svg", Access::Public, get(page::logo)),
        route(
            Method::GET,
            "/shell.js",
            Access::Public,
            get(page::shell_script),
        ),
        route(
            Method::GET,
            page::TERMINAL,
            Access::Public,
            get(page::terminal),
        ),
        route(
            Method::GET,
            "/terminal.js",
            Access::Public,
            get(page::terminal_script),
        ),
        route(
            Method::GET,
            "/write.js",
            Access::Public,
            get(page::write_script),
        ),
        route(
            Method::GET,
            "/touch.js",
            Access::Public,
            get(page::touch_script),
        ),
        route(
            Method::GET,
            "/dictate.js",
            Access::Public,
            get(page::dictate_script),
        ),
        route(
            Method::GET,
            "/aloud.js",
            Access::Public,
            get(page::aloud_script),
        ),
        route(
            Method::GET,
            "/capture.js",
            Access::Public,
            get(page::capture_script),
        ),
        route(
            Method::GET,
            "/call.js",
            Access::Public,
            get(page::call_script),
        ),
        route(
            Method::GET,
            "/call-sound.js",
            Access::Public,
            get(page::call_sound_script),
        ),
        route(
            Method::GET,
            "/voice-admin.js",
            Access::Public,
            get(page::voice_admin_script),
        ),
        route(
            Method::GET,
            "/platform-aws.js",
            Access::Public,
            get(page::platform_aws_script),
        ),
        route(
            Method::GET,
            "/manage.js",
            Access::Public,
            get(page::manage_script),
        ),
        route(
            Method::GET,
            "/updates.js",
            Access::Public,
            get(page::updates_script),
        ),
        route(
            Method::GET,
            "/backends.js",
            Access::Public,
            get(page::backends_script),
        ),
        route(
            Method::GET,
            "/waking.js",
            Access::Public,
            get(page::waking_script),
        ),
        route(
            Method::GET,
            "/backend-rules.js",
            Access::Public,
            get(page::backend_rules_script),
        ),
        route(
            Method::GET,
            "/teams.js",
            Access::Public,
            get(page::teams_script),
        ),
        route(
            Method::GET,
            "/settings.js",
            Access::Public,
            get(page::settings_script),
        ),
        route(
            Method::GET,
            "/variables.js",
            Access::Public,
            get(page::variables_script),
        ),
        route(
            Method::GET,
            "/memory.js",
            Access::Public,
            get(page::memory_script),
        ),
        route(
            Method::GET,
            "/agents.js",
            Access::Public,
            get(page::agents_script),
        ),
        route(
            Method::GET,
            "/device.js",
            Access::Public,
            get(page::device_script),
        ),
        route(Method::GET, "/worker.js", Access::Public, get(page::worker)),
        route(
            Method::GET,
            "/manifest.webmanifest",
            Access::Public,
            get(page::manifest),
        ),
        route(
            Method::GET,
            "/icon-192.png",
            Access::Public,
            get(page::picture),
        ),
        route(
            Method::GET,
            "/icon-512.png",
            Access::Public,
            get(page::picture),
        ),
        route(
            Method::GET,
            "/icon-maskable.png",
            Access::Public,
            get(page::picture),
        ),
        route(
            Method::GET,
            "/icon-apple.png",
            Access::Public,
            get(page::picture),
        ),
        route(
            Method::GET,
            "/badge.png",
            Access::Public,
            get(page::picture),
        ),
        route(
            Method::GET,
            "/systems.js",
            Access::Public,
            get(page::systems_script),
        ),
        route(
            Method::GET,
            "/sign-in.js",
            Access::Public,
            get(page::sign_in_script),
        ),
        route(Method::GET, "/finish", Access::Public, get(page::finish)),
        route(
            Method::GET,
            "/finish.js",
            Access::Public,
            get(page::finish_script),
        ),
        route(
            Method::GET,
            "/ports.js",
            Access::Public,
            get(page::ports_script),
        ),
        route(
            Method::GET,
            "/files.js",
            Access::Public,
            get(page::files_script),
        ),
        route(
            Method::GET,
            "/uploads.js",
            Access::Public,
            get(page::uploads_script),
        ),
        route(
            Method::GET,
            "/copies.js",
            Access::Public,
            get(page::copies_script),
        ),
        route(Method::GET, "/move", Access::Public, get(page::move_page)),
        route(
            Method::GET,
            "/move.js",
            Access::Public,
            get(page::move_script),
        ),
        route(
            Method::GET,
            "/open-page.js",
            Access::Public,
            get(page::open_page_script),
        ),
        route(Method::GET, "/port", Access::Public, get(page::port)),
        route(
            Method::GET,
            "/port.js",
            Access::Public,
            get(page::port_script),
        ),
        route(
            Method::GET,
            "/editor.js",
            Access::Public,
            get(page::editor_script),
        ),
        route(
            Method::GET,
            "/editor",
            Access::Public,
            get(page::open_editor),
        ),
        route(
            Method::GET,
            "/open-editor.js",
            Access::Public,
            get(page::open_editor_script),
        ),
        route(
            Method::GET,
            "/editor-admin.js",
            Access::Public,
            get(page::editor_admin_script),
        ),
        route(
            Method::GET,
            "/extension/privacy",
            Access::Public,
            get(page::extension_privacy),
        ),
        route(Method::GET, "/admin", Access::Public, get(page::admin)),
        route(
            Method::GET,
            "/admin.js",
            Access::Public,
            get(page::admin_script),
        ),
        route(Method::GET, "/xterm.js", Access::Public, get(page::xterm)),
        route(
            Method::GET,
            "/xterm.css",
            Access::Public,
            get(page::xterm_style),
        ),
        route(
            Method::GET,
            "/xterm-addon-fit.js",
            Access::Public,
            get(page::xterm_fit),
        ),
        // The page asks this by itself when a terminal's connection is lost.
        Route {
            is_use: false,
            ..route(Method::GET, "/api/me", Access::SignedIn, get(me::show))
        },
        // The page asks this again and again by itself.
        Route {
            is_use: false,
            ..route(
                Method::GET,
                "/api/agents",
                Access::SignedIn,
                get(agents::list),
            )
        },
        route(
            Method::GET,
            "/api/me/devices",
            Access::SignedIn,
            get(devices::list),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/me/devices",
                Access::SignedIn,
                post(devices::add),
            )
        },
        // Each page sends this by itself.
        Route {
            body_limit: JSON_BODY,
            is_use: false,
            ..route(
                Method::POST,
                "/api/me/devices/visit",
                Access::SignedIn,
                post(devices::visit),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/me/devices/{id}",
                Access::SignedIn,
                put(devices::choose),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/me/devices/{id}",
                Access::SignedIn,
                delete(devices::remove),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/me/devices/{id}/test",
                Access::SignedIn,
                post(devices::test),
            )
        },
        // Also for whoever has a session that is over.
        route(
            Method::POST,
            "/api/sign-out",
            Access::Public,
            post(me::sign_out),
        ),
        Route {
            sign_in_limit: true,
            ..route(
                Method::GET,
                "/auth/sign-in",
                Access::Public,
                get(sign_in::start),
            )
        },
        Route {
            sign_in_limit: true,
            ..route(
                Method::GET,
                "/auth/callback",
                Access::Public,
                get(sign_in::finish),
            )
        },
        Route {
            area: Some(Area::Users),
            ..route(Method::GET, "/api/users", Access::Admin, get(users::list))
        },
        Route {
            area: Some(Area::Users),
            ..route(
                Method::POST,
                "/api/users/{id}/end-sessions",
                Access::Admin,
                post(users::end_sessions),
            )
        },
        Route {
            area: Some(Area::Users),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/users/{id}/blocked",
                Access::Admin,
                put(users::set_blocked),
            )
        },
        Route {
            area: Some(Area::Teams),
            ..route(
                Method::GET,
                "/api/teams",
                Access::SignedIn,
                get(teams::list),
            )
        },
        Route {
            area: Some(Area::Teams),
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/teams",
                Access::Admin,
                post(teams::create),
            )
        },
        Route {
            area: Some(Area::Teams),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/teams/{id}",
                Access::Admin,
                put(teams::update),
            )
        },
        Route {
            body_limit: JSON_BODY,
            area: Some(Area::Teams),
            ..route(
                Method::DELETE,
                "/api/teams/{id}",
                Access::Admin,
                delete(teams::delete),
            )
        },
        route(
            Method::GET,
            "/api/notes",
            Access::SignedIn,
            get(notes::list),
        ),
        Route {
            body_limit: SET_UP_BODY,
            ..route(
                Method::POST,
                "/api/notes",
                Access::SignedIn,
                post(notes::create),
            )
        },
        route(
            Method::GET,
            "/api/notes/export",
            Access::SignedIn,
            get(notes::export),
        ),
        route(
            Method::GET,
            "/api/notes/numbers",
            Access::SignedIn,
            get(notes::numbers),
        ),
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/notes/{id}",
                Access::SignedIn,
                get(notes::show),
            )
        },
        Route {
            object: true,
            body_limit: SET_UP_BODY,
            ..route(
                Method::PUT,
                "/api/notes/{id}",
                Access::SignedIn,
                put(notes::update),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/notes/{id}",
                Access::SignedIn,
                delete(notes::delete),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/notes/{id}/versions",
                Access::SignedIn,
                get(notes::versions),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/notes/{id}/restore",
                Access::SignedIn,
                post(notes::restore),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/notes/{id}/publish",
                Access::SignedIn,
                post(notes::publish),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/notes/{id}/decline",
                Access::SignedIn,
                post(notes::decline),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/notes/{id}/for-good",
                Access::SignedIn,
                delete(notes::delete_for_good),
            )
        },
        // In no area: a token that manages teams must not delete what people wrote.
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/teams/{id}/notes",
                Access::Admin,
                delete(notes::delete_all),
            )
        },
        Route {
            area: Some(Area::Secrets),
            ..route(
                Method::GET,
                "/api/secrets",
                Access::SignedIn,
                get(secrets::list),
            )
        },
        Route {
            area: Some(Area::Secrets),
            body_limit: SECRET_BODY,
            ..route(
                Method::POST,
                "/api/secrets",
                Access::SignedIn,
                post(secrets::create),
            )
        },
        Route {
            area: Some(Area::Secrets),
            body_limit: SECRET_BODY,
            ..route(
                Method::POST,
                "/api/secrets/several",
                Access::SignedIn,
                post(secrets::create_several),
            )
        },
        Route {
            area: Some(Area::Secrets),
            object: true,
            body_limit: SECRET_BODY,
            ..route(
                Method::PUT,
                "/api/secrets/{id}",
                Access::SignedIn,
                put(secrets::update),
            )
        },
        Route {
            body_limit: JSON_BODY,
            area: Some(Area::Secrets),
            object: true,
            ..route(
                Method::DELETE,
                "/api/secrets/{id}",
                Access::SignedIn,
                delete(secrets::delete),
            )
        },
        Route {
            area: Some(Area::Backends),
            ..route(
                Method::GET,
                "/api/backends",
                Access::SignedIn,
                get(backends::list),
            )
        },
        Route {
            area: Some(Area::Backends),
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/backends",
                Access::SignedIn,
                post(backends::create),
            )
        },
        Route {
            area: Some(Area::Backends),
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/backends/{id}",
                Access::SignedIn,
                put(backends::update),
            )
        },
        Route {
            area: Some(Area::Backends),
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/backends/{id}",
                Access::SignedIn,
                delete(backends::delete),
            )
        },
        route(
            Method::GET,
            "/api/settings",
            Access::Admin,
            get(settings::of_everybody),
        ),
        Route {
            body_limit: SET_UP_BODY,
            ..route(
                Method::PUT,
                "/api/settings",
                Access::Admin,
                put(settings::set_for_everybody),
            )
        },
        route(
            Method::GET,
            "/api/me/settings",
            Access::SignedIn,
            get(settings::mine),
        ),
        Route {
            body_limit: SET_UP_BODY,
            ..route(
                Method::PUT,
                "/api/me/settings",
                Access::SignedIn,
                put(settings::set_mine),
            )
        },
        route(
            Method::GET,
            "/api/me/preferences",
            Access::SignedIn,
            get(preferences::show),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/me/preferences",
                Access::SignedIn,
                put(preferences::change),
            )
        },
        route(
            Method::GET,
            "/api/me/voice",
            Access::SignedIn,
            get(voice::mine),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/me/voice",
                Access::SignedIn,
                put(voice::choose),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/me/voice/speaker",
                Access::SignedIn,
                put(reading::set_speaker),
            )
        },
        // The page that speaks asks this by itself.
        Route {
            is_use: false,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/voice/announcements",
                Access::SignedIn,
                post(reading::announce),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/terminals/{terminal}/reading",
                Access::SignedIn,
                post(reading::answer),
            )
        },
        Route {
            body_limit: MOST_BYTES as usize,
            is_streamed: true,
            ..route(
                Method::POST,
                "/api/voice/transcriptions",
                Access::SignedIn,
                post(voice::transcribe),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/me/voice/told",
                Access::SignedIn,
                put(speaking::confirm),
            )
        },
        route(
            Method::GET,
            "/api/voice/services/{id}/voices",
            Access::SignedIn,
            get(speaking::voices),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/voice/try",
                Access::SignedIn,
                post(speaking::try_out),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/voice/readings/{reading}/{piece}",
                Access::SignedIn,
                post(speaking::sound),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/voice/readings/{reading}/{piece}/texts",
                Access::SignedIn,
                post(speaking::texts),
            )
        },
        route(
            Method::GET,
            "/api/admin/voice/services",
            Access::Admin,
            get(voice_services::list),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/admin/voice/services",
                Access::Admin,
                post(voice_services::create),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/voice/services/{id}",
                Access::Admin,
                put(voice_services::update),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/admin/voice/services/{id}",
                Access::Admin,
                delete(voice_services::delete),
            )
        },
        route(
            Method::POST,
            "/api/admin/voice/services/{id}/test",
            Access::Admin,
            post(voice_services::test),
        ),
        route(
            Method::GET,
            "/api/admin/backends/{id}/users",
            Access::Admin,
            get(backends::users),
        ),
        route(
            Method::GET,
            "/api/admin/groups",
            Access::Admin,
            get(groups::list),
        ),
        route(
            Method::GET,
            "/api/admin/voice/use",
            Access::Admin,
            get(voice_services::used),
        ),
        route(
            Method::GET,
            "/api/admin/voice",
            Access::Admin,
            get(voice::show),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/voice/everybody",
                Access::Admin,
                put(voice::set_everybody),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/voice/groups",
                Access::Admin,
                put(voice::set_group),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/admin/voice/groups",
                Access::Admin,
                delete(voice::remove_group),
            )
        },
        route(
            Method::GET,
            "/api/admin/editor",
            Access::Admin,
            get(editor::rules),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/editor/everybody",
                Access::Admin,
                put(editor::set_everybody),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/editor/groups",
                Access::Admin,
                put(editor::set_group),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/admin/editor/groups",
                Access::Admin,
                delete(editor::remove_group),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/settings",
                Access::SignedIn,
                get(settings::of_system),
            )
        },
        Route {
            object: true,
            body_limit: SET_UP_BODY,
            ..route(
                Method::PUT,
                "/api/systems/{id}/settings",
                Access::SignedIn,
                put(settings::set_for_system),
            )
        },
        // The page asks these two by itself, to show what has changed.
        Route {
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems",
                Access::SignedIn,
                get(systems::list),
            )
        },
        Route {
            body_limit: SET_UP_BODY,
            ..route(
                Method::POST,
                "/api/systems",
                Access::SignedIn,
                post(systems::create),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}",
                Access::SignedIn,
                get(systems::show),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/systems/{id}",
                Access::SignedIn,
                delete(systems::delete),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/start",
                Access::SignedIn,
                post(systems::start),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/stop",
                Access::SignedIn,
                post(systems::stop),
            )
        },
        route(
            Method::GET,
            "/api/admin/systems",
            Access::Admin,
            get(systems::list_all),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/admin/systems/{id}/stop",
                Access::Admin,
                post(systems::stop_any),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/admin/systems/{id}",
                Access::Admin,
                delete(systems::delete_any),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/admin/systems/{id}/forget",
                Access::Admin,
                post(systems::forget),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/disconnect",
                Access::SignedIn,
                post(systems::disconnect),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/rebuild",
                Access::SignedIn,
                post(systems::rebuild),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/snapshots",
                Access::SignedIn,
                get(snapshots::list),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/snapshots",
                Access::SignedIn,
                post(snapshots::take),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/snapshots/{snapshot}/restore",
                Access::SignedIn,
                post(snapshots::restore),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/systems/{id}/snapshots/{snapshot}",
                Access::SignedIn,
                delete(snapshots::delete),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/updates",
                Access::SignedIn,
                get(updates::show),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/update",
                Access::SignedIn,
                post(updates::update),
            )
        },
        route(
            Method::GET,
            "/api/update-window",
            Access::SignedIn,
            get(update_window::show),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/update-window",
                Access::SignedIn,
                put(update_window::choose),
            )
        },
        route(
            Method::DELETE,
            "/api/update-window",
            Access::SignedIn,
            delete(update_window::remove),
        ),
        route(
            Method::GET,
            "/api/admin/updates",
            Access::Admin,
            get(admin_updates::list),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/admin/systems/{id}/update",
                Access::Admin,
                post(admin_updates::update_any),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/admin/update-windows/everybody",
                Access::Admin,
                put(update_window::choose_for_everybody),
            )
        },
        route(
            Method::DELETE,
            "/api/admin/update-windows/everybody",
            Access::Admin,
            delete(update_window::switch_off),
        ),
        route(
            Method::POST,
            "/api/admin/platforms/{id}/updates-go-on",
            Access::Admin,
            post(admin_updates::go_on),
        ),
        Route {
            is_use: false,
            ..route(
                Method::GET,
                "/api/emergencies",
                Access::SignedIn,
                get(emergencies::show),
            )
        },
        route(
            Method::GET,
            "/api/admin/emergencies",
            Access::Admin,
            get(emergencies::list),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/admin/emergencies",
                Access::Admin,
                post(emergencies::declare),
            )
        },
        route(
            Method::POST,
            "/api/admin/emergencies/{id}/end",
            Access::Admin,
            post(emergencies::end),
        ),
        route(
            Method::POST,
            "/api/admin/emergencies/{id}/systems/{system}/let-in",
            Access::Admin,
            post(emergencies::let_in),
        ),
        route(
            Method::DELETE,
            "/api/admin/systems/{id}/snapshots/{snapshot}",
            Access::Admin,
            delete(snapshots::delete_any),
        ),
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/setup",
                Access::SignedIn,
                get(systems::set_up),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/setup/run",
                Access::SignedIn,
                post(systems::run_set_up),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/secrets",
                Access::SignedIn,
                get(systems::secrets),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/systems/{id}/secrets",
                Access::SignedIn,
                put(systems::choose_secrets),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/systems/{id}/backend",
                Access::SignedIn,
                put(systems::choose_backend),
            )
        },
        // The page asks again and again until the backend answers.
        Route {
            object: true,
            body_limit: JSON_BODY,
            is_use: false,
            ..route(
                Method::POST,
                "/api/systems/{id}/backend/wake",
                Access::SignedIn,
                post(waking::wake),
            )
        },
        Route {
            object: true,
            body_limit: SET_UP_BODY,
            ..route(
                Method::PUT,
                "/api/systems/{id}/setup",
                Access::SignedIn,
                put(systems::change_set_up),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/terminals",
                Access::SignedIn,
                get(terminals::list),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/terminals",
                Access::SignedIn,
                post(terminals::create),
            )
        },
        // Somebody asks for it: it is a use, and more work than the list of terminals.
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/conversations",
                Access::SignedIn,
                get(terminals::conversations),
            )
        },
        // Each has its path in the body, so that it is in nobody's log of addresses.
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/list",
                Access::SignedIn,
                post(files::list),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/rename",
                Access::SignedIn,
                post(files::rename),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/folders",
                Access::SignedIn,
                post(files::make_folder),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/download",
                Access::SignedIn,
                post(files::prepare),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/uploads",
                Access::SignedIn,
                post(files::begin_upload),
            )
        },
        Route {
            object: true,
            body_limit: UPLOAD_BODY,
            is_upload: true,
            ..route(
                Method::PUT,
                "/api/systems/{id}/files/uploads",
                Access::SignedIn,
                put(files::add_piece),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/uploads/give-up",
                Access::SignedIn,
                post(files::give_up_upload),
            )
        },
        Route {
            object: true,
            body_limit: FILES_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/files/zip",
                Access::SignedIn,
                post(files::weigh),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/files/zip",
                Access::SignedIn,
                get(files::zip),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/files/content",
                Access::SignedIn,
                get(files::content),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/systems/{id}/terminals/{terminal}",
                Access::SignedIn,
                delete(terminals::end),
            )
        },
        Route {
            object: true,
            body_limit: SET_UP_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/terminals/{terminal}/message",
                Access::SignedIn,
                post(message::say),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/terminals/{terminal}/call",
                Access::SignedIn,
                post(message::call),
            )
        },
        Route {
            object: true,
            body_limit: PICTURE_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/terminals/{terminal}/pictures",
                Access::SignedIn,
                post(message::add_picture),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/terminals/{terminal}/attach",
                Access::SignedIn,
                get(terminals::attach),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/terminals/{terminal}/sound",
                Access::SignedIn,
                get(calls::sound),
            )
        },
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/sound",
                Access::SignedIn,
                get(calls::show),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/sound",
                Access::SignedIn,
                post(calls::open),
            )
        },
        // The page asks this by itself when it is opened with an address.
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/ports",
                Access::SignedIn,
                get(ports::list),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/ports",
                Access::SignedIn,
                post(ports::open),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/systems/{id}/ports/{port}",
                Access::SignedIn,
                delete(ports::close),
            )
        },
        // The page asks this again and again while something is copied.
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/moves",
                Access::SignedIn,
                get(moves::list),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/moves",
                Access::SignedIn,
                post(moves::create),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/systems/{id}/moves/{move}",
                Access::SignedIn,
                delete(moves::cancel),
            )
        },
        Route {
            object: true,
            ..route(
                Method::GET,
                "/api/systems/{id}/moves/{move}/items",
                Access::SignedIn,
                get(moves::items_of),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/moves/{move}/place",
                Access::SignedIn,
                post(moves::place_again),
            )
        },
        Route {
            object: true,
            ..route(
                Method::POST,
                "/api/systems/{id}/moves/{move}/take-back",
                Access::SignedIn,
                post(moves::take_back),
            )
        },
        // The page asks this again and again while the editor is installed.
        Route {
            object: true,
            is_use: false,
            ..route(
                Method::GET,
                "/api/systems/{id}/editor",
                Access::SignedIn,
                get(open_editor::show),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/editor",
                Access::SignedIn,
                post(open_editor::open),
            )
        },
        Route {
            object: true,
            ..route(
                Method::DELETE,
                "/api/systems/{id}/editor",
                Access::SignedIn,
                delete(open_editor::stop),
            )
        },
        // The page that leads to a port asks this by itself, for whatever page there
        // polls and lost its cookie.
        Route {
            object: true,
            body_limit: JSON_BODY,
            is_use: false,
            ..route(
                Method::POST,
                "/api/ports/{name}/enter",
                Access::SignedIn,
                post(ports::enter),
            )
        },
        Route {
            object: true,
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/systems/{id}/sign-in",
                Access::SignedIn,
                post(finish::finish),
            )
        },
        Route {
            area: Some(Area::Platforms),
            ..route(
                Method::GET,
                "/api/platforms",
                Access::Admin,
                get(platforms::list),
            )
        },
        Route {
            area: Some(Area::Platforms),
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/platforms",
                Access::Admin,
                post(platforms::create),
            )
        },
        // Both are for the form of the page: no program needs them, so no token has them.
        route(
            Method::GET,
            "/api/platforms/aws",
            Access::Admin,
            get(platforms::aws::about),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/platforms/aws/offers",
                Access::Admin,
                post(platforms::aws::offers),
            )
        },
        Route {
            area: Some(Area::Platforms),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/platforms/{id}",
                Access::Admin,
                put(platforms::update),
            )
        },
        Route {
            area: Some(Area::Platforms),
            ..route(
                Method::DELETE,
                "/api/platforms/{id}",
                Access::Admin,
                delete(platforms::delete),
            )
        },
        Route {
            area: Some(Area::Platforms),
            ..route(
                Method::POST,
                "/api/platforms/{id}/check",
                Access::Admin,
                post(platforms::check),
            )
        },
        // Only a person can say that they know of something, so no token has it.
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/platforms/{id}/known-warnings",
                Access::Admin,
                put(platforms::acknowledge),
            )
        },
        Route {
            area: Some(Area::Platforms),
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/platforms/{id}/sizes",
                Access::Admin,
                post(platforms::create_size),
            )
        },
        Route {
            area: Some(Area::Platforms),
            ..route(
                Method::GET,
                "/api/sizes",
                Access::SignedIn,
                get(platforms::sizes),
            )
        },
        Route {
            area: Some(Area::Platforms),
            ..route(
                Method::DELETE,
                "/api/sizes/{id}",
                Access::Admin,
                delete(platforms::delete_size),
            )
        },
        route(
            Method::GET,
            "/api/me/backend-rule",
            Access::SignedIn,
            get(backend_rules::mine),
        ),
        Route {
            area: Some(Area::BackendRules),
            ..route(
                Method::GET,
                "/api/backend-rules",
                Access::Admin,
                get(backend_rules::list),
            )
        },
        Route {
            area: Some(Area::BackendRules),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/backend-rules",
                Access::Admin,
                put(backend_rules::set),
            )
        },
        Route {
            area: Some(Area::BackendRules),
            body_limit: JSON_BODY,
            ..route(
                Method::DELETE,
                "/api/backend-rules",
                Access::Admin,
                delete(backend_rules::remove),
            )
        },
        route(
            Method::GET,
            "/api/me/limits",
            Access::SignedIn,
            get(limits::mine),
        ),
        Route {
            area: Some(Area::Limits),
            ..route(Method::GET, "/api/limits", Access::Admin, get(limits::list))
        },
        Route {
            area: Some(Area::Limits),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/limits",
                Access::Admin,
                put(limits::set_default),
            )
        },
        Route {
            area: Some(Area::Limits),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/limits/groups",
                Access::Admin,
                put(limits::set_group),
            )
        },
        Route {
            body_limit: JSON_BODY,
            area: Some(Area::Limits),
            ..route(
                Method::DELETE,
                "/api/limits/groups",
                Access::Admin,
                delete(limits::remove_group),
            )
        },
        Route {
            area: Some(Area::Limits),
            ..route(
                Method::GET,
                "/api/users/{id}/limits",
                Access::Admin,
                get(limits::of_one),
            )
        },
        Route {
            area: Some(Area::Limits),
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/users/{id}/limits",
                Access::Admin,
                put(limits::set),
            )
        },
        Route {
            body_limit: JSON_BODY,
            area: Some(Area::Limits),
            ..route(
                Method::DELETE,
                "/api/users/{id}/limits",
                Access::Admin,
                delete(limits::remove),
            )
        },
        route(
            Method::GET,
            CONNECT,
            Access::Connector,
            get(connect::connect),
        ),
        // The agents in terminals ask for notes here.
        Route {
            body_limit: JSON_BODY,
            ..route(Method::POST, mcp::PATH, Access::Terminal, post(mcp::answer))
        },
        // And Claude Code for credentials of AWS.
        route(
            Method::GET,
            aws::PATH,
            Access::AwsCredentials,
            get(aws::credentials),
        ),
        // The desktop app copies a project into a system with these.
        route(
            Method::POST,
            "/api/move",
            Access::MoveCode,
            post(moves::start),
        ),
        route(Method::GET, "/api/move", Access::Move, get(moves::show)),
        route(
            Method::DELETE,
            "/api/move",
            Access::Move,
            delete(moves::give_up),
        ),
        route(
            Method::POST,
            "/api/move/finish",
            Access::Move,
            post(moves::finish),
        ),
        route(
            Method::GET,
            "/api/move/system",
            Access::Move,
            get(moves::system),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::PUT,
                "/api/move/plan",
                Access::Move,
                put(moves::plan),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/move/look",
                Access::Move,
                post(moves::look),
            )
        },
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/move/bundles/{bundle}",
                Access::Move,
                post(moves::announce),
            )
        },
        Route {
            body_limit: MOVE_PIECE,
            ..route(
                Method::PUT,
                "/api/move/bundles/{bundle}/{offset}",
                Access::Move,
                put(moves::piece),
            )
        },
        route(
            Method::POST,
            "/api/move/bundles/{bundle}/unpack",
            Access::Move,
            post(moves::unpack),
        ),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/move/place",
                Access::Move,
                post(moves::place),
            )
        },
        route(
            Method::GET,
            "/api/move/items",
            Access::Move,
            get(moves::items),
        ),
        Route {
            area: Some(Area::Activity),
            ..route(
                Method::GET,
                "/api/activity",
                Access::Admin,
                get(activity::list),
            )
        },
        route(Method::GET, "/api/tokens", Access::Admin, get(tokens::list)),
        Route {
            body_limit: JSON_BODY,
            ..route(
                Method::POST,
                "/api/tokens",
                Access::Admin,
                post(tokens::create),
            )
        },
        route(
            Method::DELETE,
            "/api/tokens/{id}",
            Access::Admin,
            delete(tokens::revoke),
        ),
        route(Method::GET, "/api/token", Access::Token, get(tokens::show)),
    ]
}

/// The service's router, built only from [`table`].
pub fn router(state: AppState) -> Router {
    router_from(state, table())
}

/// A router of `routes`, with the access check, the limits on a request's body
/// and on sign-ins, the refusal of plain HTTP and the security headers.
/// Public so that tests can add routes of their own.
pub fn router_from(state: AppState, routes: Vec<Route>) -> Router {
    let mut router = Router::new();
    for route in routes {
        let rule = Rule {
            state: state.clone(),
            method: route.method,
            access: route.access,
            area: route.area,
            is_use: route.is_use,
        };
        let mut handler = route.handler;
        if route.sign_in_limit {
            // Inside the others: a body that is slow to arrive must not take
            // up one of the few places.
            handler = handler.layer::<_, Infallible>(middleware::from_fn_with_state(
                state.sign_in_limit.clone(),
                limit::sign_ins,
            ));
        }
        // `layer`, unlike `route_layer`, also covers a handler's fallback.
        // The last one added runs first: a body is read only after the access
        // check. That lets anybody through on a public route, so each route
        // also says how much of a body it takes.
        let is_for_agents = route.access == Access::Terminal;
        let time = match is_for_agents {
            true => state.body_timeout.min(mcp::BODY_TIME),
            false => state.body_timeout,
        };
        let mut handler = match route.is_streamed {
            true => handler,
            false => handler.layer::<_, Infallible>(middleware::from_fn_with_state(
                receive::Limits {
                    most: route.body_limit,
                    is_upload: route.is_upload,
                    time,
                    room: state.bodies.clone(),
                    full: state.hub.full(),
                },
                receive::body,
            )),
        };
        if is_for_agents {
            // Between the two: who has no place yet sends no body.
            handler = handler.layer(middleware::from_fn_with_state(state.clone(), mcp::enter));
        }
        let handler = handler.layer(middleware::from_fn_with_state(rule, guard));
        router = router.route(route.path, handler);
    }
    let is_https = is_secure(&state.config.public_url);
    router
        .fallback(|| async { ApiError::NotFound })
        // Outside the access check: nothing is done with a request that
        // crossed the network in the clear.
        .layer(middleware::from_fn_with_state(state.clone(), https_only))
        // Every path, also pages and what needs no session: a page that is shown later would
        // else have asked for its data too early, and been refused that.
        .layer(middleware::from_fn(not_ahead_of_a_click))
        // Last, so that it covers the fallback and refused requests too.
        .layer(middleware::from_fn_with_state(is_https, security_headers))
        .with_state(state)
}

const POLICY: &str = "default-src 'self'; form-action 'self'; frame-ancestors 'none'; \
     base-uri 'none'; object-src 'none'";
/// As [`POLICY`], and lets xterm.js make style elements of its own.
const TERMINAL_POLICY: &str = "default-src 'self'; form-action 'self'; frame-ancestors 'none'; \
     base-uri 'none'; object-src 'none'; style-src 'self' 'unsafe-inline'";

fn in_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// For what is in somebody's file, which is nothing that may run here, whatever it is.
const CONTENT_POLICY: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";

fn is_content(path: &str) -> bool {
    path.starts_with("/api/systems/")
        && (path.ends_with(files::CONTENT) || path.ends_with(files::ZIP))
}

async fn security_headers(State(is_https): State<bool>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let is_api = path == "/api" || path.starts_with("/api/");
    let is_private = is_api || path.starts_with("/auth/");
    let policy = match path {
        page::TERMINAL => TERMINAL_POLICY,
        path if is_content(path) => CONTENT_POLICY,
        _ => POLICY,
    };
    // Dictation is on that page.
    let permissions = match path {
        page::TERMINAL => "camera=(), geolocation=(), microphone=(self)",
        _ => "camera=(), geolocation=(), microphone=()",
    };
    let is_for_agents = is_for_agents(path);
    let mut response = next.run(request).await;
    let mut set = |name: HeaderName, value| {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    };
    set(header::CONTENT_SECURITY_POLICY, policy);
    set(HeaderName::from_static("permissions-policy"), permissions);
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "same-origin");
    // Whoever opened the tab could otherwise lead it elsewhere, or bring another address
    // to `/finish` at the moment of a click.
    set(
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    // Browsers may else run it together with pages of other hosts of the same domain.
    set(HeaderName::from_static("origin-agent-cluster"), "?1");
    if is_api {
        // Browsers then keep the answer from other sites' pages altogether, also those that
        // do not say where a request comes from, which `guard` looks at.
        set(
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        );
    }
    if is_https {
        set(header::STRICT_TRANSPORT_SECURITY, ONLY_HTTPS);
    }
    if is_private {
        set(header::CACHE_CONTROL, "no-store");
        // For a page that is older than the service.
        set(page::VERSION_HEADER, page::version());
    }
    if is_for_agents {
        mcp::finish(&mut response);
    }
    response
}

async fn not_ahead_of_a_click(request: Request, next: Next) -> Response {
    if !hosts::is_ahead_of_a_click(request.headers()) {
        return next.run(request).await;
    }
    let not_kept = [(header::CACHE_CONTROL, "no-store")];
    (not_kept, ApiError::Forbidden).into_response()
}

/// Sends what came over plain HTTP to the public URL. The health check is answered all
/// the same.
async fn https_only(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if !came_in_the_clear(&state, &request) || request.uri().path() == "/healthz" {
        return next.run(request).await;
    }
    // Never the request's Host, which is the sender's to choose.
    let base = state.config.public_url.as_str().trim_end_matches('/');
    to_https(base, &request)
}

/// Whether the public URL is https and a trusted proxy says that the request reached it
/// over plain HTTP.
pub(crate) fn came_in_the_clear(state: &AppState, request: &Request) -> bool {
    let from_proxy = request.extensions().get().is_some_and(|Peer(peer)| {
        client_address::is_trusted(peer.ip(), &state.config.trusted_proxies)
    });
    // Any of them: a client's own header must not outweigh the proxy's.
    let is_plain = request
        .headers()
        .get_all("x-forwarded-proto")
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .any(|scheme| scheme.trim_ascii().eq_ignore_ascii_case(b"http"));
    is_secure(&state.config.public_url) && from_proxy && is_plain
}

/// Sends a GET or HEAD that came over plain HTTP to the same place at `origin`, and
/// refuses anything else: what that carried has already been sent in the clear.
pub(crate) fn to_https(origin: &str, request: &Request) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return ApiError::Forbidden.into_response();
    }
    // Anything but a path could, put after the host, become part of it.
    let path = request.uri().path_and_query().map(|path| path.as_str());
    let path = path.filter(|path| path.starts_with('/')).unwrap_or("/");
    Redirect::permanent(&format!("{origin}{path}")).into_response()
}

/// Logs, once in every `period`, how many of `what` there were in it, if there
/// were any. Never returns.
async fn report(count: Arc<AtomicU64>, period: Duration, what: &str) {
    let mut periods = tokio::time::interval(period);
    loop {
        periods.tick().await;
        let count = count.swap(0, Ordering::Relaxed);
        if count > 0 {
            let seconds = period.as_secs();
            tracing::info!("{what} in the last {seconds} seconds: {count}");
        }
    }
}

/// Commits `tx` and then calls `then`, which tells the hub what has changed.
/// That happens even if the client hangs up meanwhile, and after an error too:
/// the change may have been saved, and a machine that is still welcome calls
/// again.
async fn commit_then(
    tx: Transaction<'static, Postgres>,
    then: impl FnOnce() + Send + 'static,
) -> anyhow::Result<()> {
    let committed = tokio::spawn(async move {
        let committed = tx.commit().await;
        then();
        committed
    });
    committed.await?.map_err(Into::into)
}

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}
