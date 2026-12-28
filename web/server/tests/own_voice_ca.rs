//! With an authority of one's own, those that the system trusts are nobody for the containers
//! that hear and speak. In a test binary of its own: whom the system trusts belongs to the
//! whole process.

use std::io::Write;

use axum::response::Response;
use serde_json::json;
use triple_c_web::routes::router;

mod common;

use common::https::Https;
use common::{add_user, Client};

#[tokio::test]
async fn an_authority_of_the_system_does_not_do_in_place_of_ones_own() {
    let (https, other) = (Https::listen().await, Https::listen().await);
    let mut system = tempfile::NamedTempFile::new().unwrap();
    system.write_all(https.ca.as_bytes()).unwrap();
    std::env::set_var("SSL_CERT_FILE", system.path());
    let url = https.url.to_string();
    https.serve(
        || false,
        async |_| {
            let health = json!({ "status": "ok", "model": "any", "api": 1, "token": "none" });
            Ok(Response::new(health.to_string().into()))
        },
    );
    let pool = common::test_db().await;
    let root = add_user(&pool, "root", true, &[]).await;
    for (own, is_trusted) in [(None, true), (Some(other.ca.as_str()), false)] {
        let mut vars = vec![
            ("TCW_SPEECH_URL", url.as_str()),
            ("TCW_DICTATION_URL", &url),
        ];
        vars.extend(own.map(|ca| ("TCW_VOICE_CA", ca)));
        let service = router(common::state_with(pool.clone(), &vars));
        let root = Client::signed_in(&service, &pool, root).await;
        let shown = root.get("/api/admin/voice").await.json();
        assert_eq!(shown["own"]["answers"], is_trusted, "{shown}");
        assert_eq!(shown["answers"], is_trusted, "{shown}");
    }
    common::drop_test_db(pool).await;
}
