use triple_c_web::db;

mod common;

#[tokio::test]
async fn a_refused_password_is_not_quoted() {
    const PASSWORD: &str = "s3cret-db-password";
    let mut url = url::Url::parse(&common::database_url()).unwrap();
    url.set_password(Some(PASSWORD)).unwrap();

    let error = db::connect(url.as_str())
        .await
        .expect_err("a wrong password should be refused");
    let error = format!("{error:#} {error:?}");

    assert!(error.contains("cannot connect"), "{error}");
    assert!(!error.contains(PASSWORD), "{error}");
}
