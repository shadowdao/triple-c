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

/// An installation from before the last two, with what it has, and an empty one: see
/// `test_db`, which all other tests use. The two came from different branches, so either
/// can have been there first.
#[tokio::test]
async fn the_last_migrations_keep_what_there_is_in_either_order() {
    for order in [&[16, 17, 18][..], &[16, 18], &[17], &[16]] {
        let pool = common::test_db().await;
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(&pool)
            .await
            .unwrap();
        for again in ["DROP SCHEMA {} CASCADE", "CREATE SCHEMA {}"] {
            let again = again.replace("{}", &schema);
            sqlx::query(sqlx::AssertSqlSafe(again))
                .execute(&pool)
                .await
                .unwrap();
        }
        let up_to = |some: &[i64]| {
            let mut migrator = sqlx::migrate!();
            let wanted = |version| version <= 16 || some.contains(&version);
            let all = migrator.migrations.iter();
            let some: Vec<_> = all.filter(|one| wanted(one.version)).cloned().collect();
            migrator.migrations = some.into();
            migrator
        };
        up_to(&[]).run(&pool).await.unwrap();
        for old in [
            "INSERT INTO users (id, issuer, subject) VALUES (gen_random_uuid(), 'i', 's')",
            "INSERT INTO sessions (token_hash, user_id) SELECT 'x', id FROM users",
            "INSERT INTO teams (id, name, oidc_group) VALUES (gen_random_uuid(), 't', 'g')",
            "INSERT INTO secrets (id, scope, user_id, team_id, kind, name, sealed, required)
             SELECT gen_random_uuid(), scope, CASE scope WHEN 'user' THEN u.id END,
                 CASE scope WHEN 'team' THEN t.id END, kind, kind, 'x', scope <> 'user'
             FROM users u, teams t, unnest(ARRAY['global', 'team', 'user']) scope,
                 unnest(ARRAY['anthropic_api_key', 'bedrock', 'git', 'env']) kind",
        ] {
            sqlx::query(old).execute(&pool).await.unwrap();
        }
        let secrets = "SELECT string_agg(concat(id, scope, user_id, team_id, kind, name, sealed,
             required, version, updated_at), ',' ORDER BY id) FROM secrets";
        let secrets = || sqlx::query_scalar::<_, String>(secrets).fetch_one(&pool);
        let before = secrets().await.unwrap();

        up_to(order).run(&pool).await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();

        assert_eq!(secrets().await.unwrap(), before, "{order:?}");
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE visible OR on_all_systems),
                 (SELECT count(*) FROM sessions), (SELECT count(*) FROM devices)
             FROM secrets",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, (12, 0, 1, 0), "{order:?}");
        common::drop_test_db(pool).await;
    }
}

/// By its name: a number is given when a branch is merged.
#[tokio::test]
async fn the_way_back_from_preferences() {
    let readme = include_str!("../../README.md");
    let back = readme
        .split('`')
        .find(|code| code.starts_with("DROP TABLE preferences;"))
        .expect("the README says how to go back");
    let pool = common::test_db().await;
    let there = || {
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('preferences') IS NOT NULL")
            .fetch_one(&pool)
    };
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query("INSERT INTO preferences (user_id, writing_box) VALUES ($1, true)")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::raw_sql(back).execute(&pool).await.unwrap();
    assert!(!there().await.unwrap());
    let mut before = sqlx::migrate!();
    let others = before.migrations.iter();
    let others = others.filter(|one| one.description != "preferences");
    before.migrations = others.cloned().collect::<Vec<_>>().into();
    // The version before starts, and the next one has it again.
    before.run(&pool).await.unwrap();
    sqlx::migrate!().run(&pool).await.unwrap();
    assert!(there().await.unwrap());
    common::drop_test_db(pool).await;
}

/// Whoever finds none ready has to open one, which takes seconds on a busy machine.
#[tokio::test]
async fn all_connections_are_open_before_somebody_needs_them() {
    let pool = common::test_db().await;
    let options = pool.options();
    let most = options.get_max_connections();
    assert_eq!(pool.size(), most);
    assert_eq!(options.get_min_connections(), most);
    assert_eq!(options.get_idle_timeout(), None);
    assert_eq!(options.get_max_lifetime(), None);
    common::drop_test_db(pool).await;
}
