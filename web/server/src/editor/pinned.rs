//! Which code-server is put on systems. Another one comes only with another version of this
//! service.

/// One release of code-server.
pub struct Release {
    pub version: &'static str,
    /// Of the VS Code in it, which has this in the paths of its files.
    pub commit: &'static str,
    /// Its service worker for webviews, and the SHA-256 of that in the archives.
    pub worker: &'static str,
    pub worker_sha256: &'static str,
}

/// What is put on systems, and before it what may still run on some: first the newest.
pub const RELEASES: [Release; 1] = [Release {
    version: "4.151.0",
    commit: "65ea9ef6762a592e3cf1bf0d5ca810d8d86b86f4",
    worker: include_str!("../../static/vendor/vscode/service-worker.js"),
    worker_sha256: "27936cdad4ccf1ce22e20ec18d4c87a2f3be25185c9e5a8744794c1d6cfe7d60",
}];
