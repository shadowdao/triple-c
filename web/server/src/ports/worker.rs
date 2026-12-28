//! The one service worker that there is at addresses of ports: that of VS Code, which shows
//! Markdown, pictures and panels of extensions with it.
//!
//! A service worker stays in the browser and sees all requests below its folder, also those of
//! the next person at that browser. So none comes from a program: at an editor's address the
//! service hands out **its own copy**, at exactly the path that VS Code asks for, and does not
//! ask what listens there. With `?vscode-resource-base-authority=` of the domain of ports that
//! copy also answers for its own address, but only what a page that is open in its folder says
//! to that page itself: another one gets "Not Found". Whoever is not let in gets one that ends
//! the worker that is there and what it kept, whatever the address is. Everywhere else there is
//! none: see [`super::rules::is_service_worker`].

use axum::http::{Method, Uri};

use crate::editor::pinned::RELEASES;

/// What browsers get for the worker's address who are not let in there.
pub const END: &str = include_str!("../../static/worker-end.js");

/// Within the files of a VS Code, whose folder is named after its commit.
const PLACE: &str = "/static/out/vs/workbench/contrib/webview/browser/pre/service-worker.js";

/// The service's copy of the worker for which `uri` is the address, letter by letter. What
/// VS Code puts behind the path is for the worker, which reads it from its own address.
pub fn copy_for(method: &Method, uri: &Uri) -> Option<&'static str> {
    let commit = uri
        .path()
        .strip_prefix("/stable-")?
        .strip_suffix(PLACE)
        .filter(|_| *method == Method::GET)?;
    let release = RELEASES.iter().find(|release| release.commit == commit);
    release.map(|release| release.worker)
}
