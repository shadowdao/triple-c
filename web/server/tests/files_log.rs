//! That no name and no path of a file is in the log, whatever is logged. In a test binary of
//! its own, which has the whole process's log to itself.

use axum::http::Method;
use serde_json::json;
use tracing::Level;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::files::Tree;
use common::log::Log;
use common::machine::Machine;
use common::terminals::Setup;

#[tokio::test(flavor = "multi_thread")]
async fn no_name_and_no_path_is_in_the_log() {
    let log = Log::capture(Level::TRACE);
    let setup = Setup::empty(|_| {}).await;
    let tree = Tree::new();
    let system = add_system(&setup.pool, setup.ann, "box").await;
    let (credential, ..) = enrol(&setup.pool, system).await;
    let to = with_credential(&credential);
    let _machine = Machine::connect(setup.address, &to, tree.agent()).await;
    let ann = setup.ann().await;
    let at = tree.path("workspace");
    std::fs::write(at.join("s3cret-there"), "").unwrap();
    let ask = async |what: &str, body| {
        let path = format!("/api/systems/{}/files/{what}", system.0);
        ann.send(Method::POST, &path, Some(body)).await.status
    };
    log.take();
    let mut statuses = Vec::new();
    // What works, what the program refuses, what the service refuses, and nonsense.
    for says in [
        None,
        Some((r#"{"s3cret":1}"#.to_owned(), 0)),
        Some(("s3cret".into(), 9)),
    ] {
        tree.knobs().says = says;
        for (what, body) in [
            ("list", json!({ "path": at })),
            ("list", json!({ "path": at.join("s3cret-none") })),
            ("list", json!({ "path": "s3cret" })),
            ("folders", json!({ "folder": at, "name": "s3cret-new" })),
            ("folders", json!({ "folder": at, "name": "s3cret/new" })),
            (
                "rename",
                json!({ "folder": at, "name": "s3cret-new", "new": "s3cret-there" }),
            ),
            (
                "rename",
                json!({ "folder": at, "name": "s3cret-new", "new": "s3cret-newer" }),
            ),
        ] {
            statuses.push(ask(what, body).await.as_u16());
        }
    }
    assert_eq!(statuses[..7], [200, 409, 400, 204, 400, 409, 204]);
    let logged = log.take();
    // The database's own queries are in it: so it is not just empty.
    assert!(!logged.is_empty());
    assert!(!logged.contains("s3cret"), "{logged}");
    let text = at.to_str().unwrap();
    assert!(!logged.contains(text), "{logged}");
    let hex: String = "s3cret".bytes().map(|byte| format!("{byte:02x}")).collect();
    assert!(!logged.contains(&hex), "{logged}");
    setup.finish().await;
}
