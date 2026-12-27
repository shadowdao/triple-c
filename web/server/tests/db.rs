use serde_json::{json, Value};
use sqlx::PgPool;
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

/// Nothing is there, not even migrations.
async fn empty(pool: &sqlx::PgPool) {
    let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    for again in ["DROP SCHEMA {} CASCADE", "CREATE SCHEMA {}"] {
        let again = again.replace("{}", &schema);
        sqlx::query(sqlx::AssertSqlSafe(again))
            .execute(pool)
            .await
            .unwrap();
    }
}

/// An installation from before the last two, with what it has, and an empty one: see
/// `test_db`, which all other tests use. The two came from different branches, so either
/// can have been there first.
#[tokio::test]
async fn the_last_migrations_keep_what_there_is_in_either_order() {
    for order in [&[16, 17, 18][..], &[16, 18], &[17], &[16]] {
        let pool = common::test_db().await;
        empty(&pool).await;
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

/// The SQL of the README: back to the version before, and forward again.
#[tokio::test]
async fn the_way_back_from_snapshots() {
    let sql = &common::before_snapshots();
    let all = sqlx::migrate!();
    let own = all.iter().find(|one| one.description == "snapshots");
    assert!(sql.contains(&format!("version = {};", own.unwrap().version)));

    let pool = common::test_db().await;
    let run = async |sql: &str| {
        // On one connection, which may be left in a transaction that has failed.
        let mut connection = pool.acquire().await.unwrap().detach();
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()));
        done.execute(&mut connection).await.map(drop)
    };
    run(
        "INSERT INTO users (id, issuer, subject) VALUES (gen_random_uuid(), 'i', 's');
         INSERT INTO systems (id, owner_id, name) SELECT gen_random_uuid(), id, 'box' FROM users;
         INSERT INTO limits (user_id, max_systems, max_cores, max_memory_mib, max_data_gib, sizes)
             SELECT id, 1, 2, 3, 4, ARRAY[id] FROM users;
         INSERT INTO group_limits VALUES ('g', 'G', 5, 6, 7, 8, NULL);
         INSERT INTO platforms (id, name, url, sealed, node, pool, storage, bridge, template_vmid,
                 vmid_first, vmid_last, network, image, max_running_cores,
                 max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'p', 'u', 'x', 'n', 'p', 's', 'b', 1, 2, 3, '{}', 'i', 1, 1,
                 true);
         INSERT INTO machines (system_id, platform_id, cores, memory_mib, data_gib, image, wanted)
             SELECT s.id, p.id, 1, 1, 1, 'i', 'stopped' FROM systems s, platforms p;
         INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label, state,
                 finished_at)
             SELECT gen_random_uuid(), id, name, kind, '{}', 'a', state,
                 CASE state WHEN 'done' THEN now() END FROM systems,
                 unnest(ARRAY['create', 'setup']) kind, unnest(ARRAY['waiting', 'done']) state
             WHERE kind = 'create' OR state = 'done';",
    )
    .await
    .unwrap();
    let rows = async || {
        let rows = "SELECT concat_ws('|',
            (SELECT string_agg(l::text, ';' ORDER BY l::text) FROM (SELECT user_id, max_systems,
                 max_cores, max_memory_mib, max_data_gib, sizes FROM limits) l),
            (SELECT string_agg(g::text, ';') FROM (SELECT oidc_group, name, max_systems, max_cores,
                 max_memory_mib, max_data_gib, sizes FROM group_limits) g),
            (SELECT string_agg(j::text, ';' ORDER BY j::text) FROM jobs j),
            (SELECT string_agg(concat(system_id, platform_id, wanted), ';') FROM machines))";
        let rows = sqlx::query_scalar::<_, String>(rows);
        rows.fetch_one(&pool).await.unwrap()
    };
    let before = rows().await;

    // Not while there is something that the older version could not go on with.
    for (add, take_away) in [
        (
            "INSERT INTO snapshots (id, system_id) SELECT id, id FROM systems",
            "DELETE FROM snapshots",
        ),
        (
            "UPDATE machines SET restore_unfinished = true",
            "UPDATE machines SET restore_unfinished = false",
        ),
        (
            "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
             SELECT id, gen_random_uuid(), name, 'restore', '{}', 'a' FROM systems",
            "UPDATE jobs SET state = 'done', finished_at = now() WHERE kind = 'restore'",
        ),
    ] {
        run(add).await.unwrap();
        let error = run(sql).await.unwrap_err().to_string();
        assert!(error.contains("there are still snapshots"), "{error}");
        let there = "SELECT (SELECT count(*) FROM snapshots) + (SELECT count(*) FROM jobs
            WHERE kind = 'restore') + (SELECT count(*) FROM machines WHERE restore_unfinished)";
        let there: i64 = sqlx::query_scalar(there).fetch_one(&pool).await.unwrap();
        assert_eq!(there, 1);
        run(take_away).await.unwrap();
    }

    run(sql).await.unwrap();

    assert_eq!(rows().await, before);
    let columns = "SELECT count(*) FROM information_schema.columns
         WHERE table_schema = current_schema() AND (table_name = 'snapshots'
             OR column_name IN ('max_snapshots', 'restore_unfinished', 'seen_lock'))";
    let left = || sqlx::query_scalar::<_, i64>(columns).fetch_one(&pool);
    assert_eq!(left().await.unwrap(), 0);
    let new = "UPDATE jobs SET kind = 'snapshot'";
    assert!(run(new).await.is_err(), "the older version has no such job");

    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(rows().await, before);
    assert_ne!(left().await.unwrap(), 0);
    let numbers = "SELECT array_agg(max_snapshots) FROM (SELECT max_snapshots FROM limits
        UNION ALL SELECT max_snapshots FROM group_limits) every";
    let numbers: Vec<i32> = sqlx::query_scalar(numbers).fetch_one(&pool).await.unwrap();
    assert_eq!(numbers, [2, 2, 2]);
    common::drop_test_db(pool).await;
}

/// Preferences have the higher number and came first where the service runs already.
#[tokio::test]
async fn snapshots_come_after_preferences_and_go_without_them() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = sqlx::migrate!();
    let others = older.migrations.iter();
    let others = others.filter(|one| one.description != "snapshots");
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query("INSERT INTO preferences (user_id, writing_box) VALUES ($1, true)")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    // Whether there are snapshots, and what was chosen.
    let there = async || {
        sqlx::query_as::<_, (bool, bool)>(
            "SELECT to_regclass('snapshots') IS NOT NULL, (SELECT writing_box FROM preferences)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(there().await, (false, true));
    for _ in 0..2 {
        sqlx::migrate!().run(&pool).await.unwrap();
        assert_eq!(there().await, (true, true));
        sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_snapshots()))
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(there().await, (false, true));
        // The version before starts.
        older.run(&pool).await.unwrap();
    }
    common::drop_test_db(pool).await;
}

/// Goes back from the migration that the README names in a command which begins with
/// `start`, and says which are left. By names: a number is given when a branch is merged.
async fn go_back(pool: &PgPool, start: &str, gone: &[&str]) {
    let readme = include_str!("../../README.md");
    let back = readme.split('`').find(|code| code.starts_with(start));
    let back = back.expect("the README says how to go back");
    sqlx::raw_sql(back).execute(pool).await.unwrap();
    let mut before = sqlx::migrate!();
    let others = before.migrations.iter();
    let others = others.filter(|one| !gone.contains(&&*one.description));
    before.migrations = others.cloned().collect::<Vec<_>>().into();
    // The version before starts.
    before.run(pool).await.unwrap();
}

/// Each later one goes first, and then what was before that is as it was.
#[tokio::test]
async fn the_way_back_from_voice_services_to_preferences() {
    let pool = common::test_db().await;
    let there = async || -> (i64, i64, bool, bool, bool) {
        sqlx::query_as(
            "SELECT (SELECT count(*) FROM information_schema.columns
                     WHERE table_schema = current_schema()
                         AND (table_name IN ('voice_services', 'voice_use') OR column_name IN
                             ('service_voices', 'services', 'speak_characters', 'told'))),
                 (SELECT count(*) FROM information_schema.columns
                     WHERE table_schema = current_schema()
                         AND column_name IN ('reading', 'speak', 'speaks_on')),
                 to_regclass('voice_rules') IS NOT NULL,
                 EXISTS (SELECT 1 FROM information_schema.columns
                     WHERE table_schema = current_schema() AND column_name = 'dictation_language'),
                 to_regclass('preferences') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query(
        "INSERT INTO preferences (user_id, writing_box, dictation_language, speak)
         VALUES ($1, true, 'de', $2)",
    )
    .bind(user)
    .bind(
        json!({ "voice": null, "states": ["done"], "service": { "service": user, "voice": "x" } }),
    )
    .execute(&pool)
    .await
    .unwrap();
    let all = there().await;
    assert!(all.0 > 10, "{all:?}");
    assert_eq!(all, (all.0, 3, true, true, true));

    let services = "voice services";
    go_back(&pool, "DROP TABLE voice_use, voice_services;", &[services]).await;
    assert_eq!(there().await, (0, 3, true, true, true));
    // The version before knows of no services, and refuses what it does not know.
    let speak: Value = sqlx::query_scalar("SELECT speak FROM preferences")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(speak, json!({ "voice": null, "states": ["done"] }));
    let back = "ALTER TABLE voice_rules DROP COLUMN reading;";
    go_back(&pool, back, &[services, "reading"]).await;
    assert_eq!(there().await, (0, 0, true, true, true));
    let gone = [services, "reading", "dictation"];
    go_back(&pool, "DROP TABLE voice_rules;", &gone).await;
    assert_eq!(there().await, (0, 0, false, false, true));
    let is_open: bool = sqlx::query_scalar("SELECT writing_box FROM preferences")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(is_open);
    let gone = [services, "reading", "dictation", "preferences"];
    go_back(&pool, "DROP TABLE preferences;", &gone).await;
    assert_eq!(there().await, (0, 0, false, false, false));

    // The next one has it all again.
    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(there().await, all);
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

/// The order in which they came where the service runs already, and the way back from all
/// of them that the README gives.
#[tokio::test]
async fn voice_comes_after_snapshots_and_the_newest_goes_first() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let without = async |gone: &[&str]| {
        let mut some = sqlx::migrate!();
        let others = some.migrations.iter();
        let others = others.filter(|one| !gone.contains(&&*one.description));
        some.migrations = others.cloned().collect::<Vec<_>>().into();
        some.run(&pool).await.unwrap();
    };
    let voice = ["dictation", "reading", "voice services"];
    without(&[&voice[..], &["snapshots"]].concat()).await;
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query("INSERT INTO preferences (user_id, writing_box) VALUES ($1, true)")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    without(&voice).await;
    sqlx::query(
        "INSERT INTO limits (user_id, max_systems, max_cores, max_memory_mib, max_data_gib,
             max_snapshots)
         VALUES ($1, 1, 2, 3, 4, 7)",
    )
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    // What was set before.
    let kept = async |sql: &str| {
        let sql = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()));
        sql.fetch_one(&pool).await.unwrap()
    };
    let is_open = "SELECT count(*) FROM preferences WHERE writing_box";
    let allowed = "SELECT max_snapshots::bigint FROM limits WHERE user_id IS NOT NULL";
    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!((kept(is_open).await, kept(allowed).await), (1, 7));
    assert_eq!(kept("SELECT count(*) FROM voice_rules").await, 1);

    let mut gone = Vec::new();
    for (name, back) in [
        ("voice services", "DROP TABLE voice_use, voice_services;"),
        ("reading", "ALTER TABLE voice_rules DROP COLUMN reading;"),
        ("dictation", "DROP TABLE voice_rules;"),
    ] {
        gone.push(name);
        go_back(&pool, back, &gone).await;
    }
    assert_eq!((kept(is_open).await, kept(allowed).await), (1, 7));
    sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_snapshots()))
        .execute(&pool)
        .await
        .unwrap();
    gone.push("snapshots");
    without(&gone).await;
    assert_eq!(kept(is_open).await, 1);
    gone.push("preferences");
    go_back(&pool, "DROP TABLE preferences;", &gone).await;

    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(kept(is_open).await, 0);
    common::drop_test_db(pool).await;
}
