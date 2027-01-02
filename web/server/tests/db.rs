use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::db;
use triple_c_web::jobs::JobKind;

mod common;

/// All that came before systems at AWS. That one changes what emergencies have made, so it comes
/// after them in each order, and is taken back first.
fn before_aws_systems() -> sqlx::migrate::Migrator {
    let mut all = sqlx::migrate!();
    let older = all.migrations.iter().filter(|one| one.version < 34);
    all.migrations = older.cloned().collect::<Vec<_>>().into();
    all
}

/// The commands are those of the README. They leave the version before as it was, and are refused
/// while a machine at AWS would be left that it does not know.
#[tokio::test]
async fn systems_at_aws_can_be_taken_back_once_there_are_none() {
    let pool = common::test_db().await;
    empty(&pool).await;
    before_aws_systems().run(&pool).await.unwrap();
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query(
        "INSERT INTO platforms (id, name, kind, region, image_id, subnets, security_group, max_systems,
                 admins_only, image, sealed, max_running_cores, max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'Cloud', 'aws', 'us-west-2', 'ami-1', '{subnet-1}', 'sg-1', 1,
                 false, 'i', 'x', 9, 9, true)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let there = async || -> (String, i64) {
        sqlx::query_as(
            "SELECT pg_get_viewdef('open_emergencies'::regclass),
                 (SELECT count(*) FROM information_schema.columns
                  WHERE table_schema = current_schema() AND table_name = 'machines')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let run = async |sql: String| {
        // On one connection, which may be left in a transaction that has failed.
        let mut connection = pool.acquire().await.unwrap().detach();
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql));
        done.execute(&mut connection).await.map(drop)
    };
    let before = there().await;
    sqlx::migrate!().run(&pool).await.unwrap();
    assert_ne!(there().await, before);
    let system = common::enrol::add_system(&pool, user, "box").await;
    sqlx::query(
        "INSERT INTO machines (system_id, platform_id, cores, memory_mib, data_gib, image, wanted, launch_job)
             SELECT $1, id, 2, 4096, 30, 'i', 'running', gen_random_uuid() FROM platforms",
    )
    .bind(system)
    .execute(&pool)
    .await
    .unwrap();
    // SSH keys, waking and copies from the desktop app came later, and their files last.
    go_back(&pool, KNOWN_BACK, &["known warnings"]).await;
    go_back(&pool, CALLS_BACK, &["known warnings", "voice calls"]).await;
    go_back(
        &pool,
        MOVE_FILES_BACK,
        &["known warnings", "voice calls", "move files"],
    )
    .await;
    go_back(
        &pool,
        SSH_KEYS_BACK,
        &["known warnings", "voice calls", "move files", "ssh keys"],
    )
    .await;
    go_back(
        &pool,
        WAKING_BACK,
        &[
            "known warnings",
            "voice calls",
            "move files",
            "ssh keys",
            "waking",
        ],
    )
    .await;
    go_back(
        &pool,
        PROGRESS_BACK,
        &[
            "known warnings",
            "voice calls",
            "move files",
            "ssh keys",
            "waking",
            "move progress",
        ],
    )
    .await;
    go_back(
        &pool,
        MOVES_BACK,
        &[
            "known warnings",
            "voice calls",
            "move files",
            "ssh keys",
            "waking",
            "moves",
            "move progress",
        ],
    )
    .await;
    let error = run(common::before_aws_systems()).await.unwrap_err();
    let error = error.to_string();
    assert!(error.contains("delete all systems at AWS first"), "{error}");
    sqlx::query("DELETE FROM systems")
        .execute(&pool)
        .await
        .unwrap();
    run(common::before_aws_systems()).await.unwrap();
    assert_eq!(there().await, before);
    let open = sqlx::query_scalar::<_, bool>("SELECT enabled FROM platforms");
    assert!(!open.fetch_one(&pool).await.unwrap());
    // The version before starts, and the newer one again.
    before_aws_systems().run(&pool).await.unwrap();
    sqlx::migrate!().run(&pool).await.unwrap();
    common::drop_test_db(pool).await;
}

/// The service that runs gets it on top of what it has, and can go back and forth again.
#[tokio::test]
async fn ssh_keys_come_to_secrets_in_use_and_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = sqlx::migrate!();
    let others = older.migrations.iter().filter(|one| one.version < 38);
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let user = common::add_user(&pool, "ann", false, &[]).await;
    let system = common::enrol::add_system(&pool, user, "box").await;
    let add = async |kind: &str| {
        let row = format!(
            "INSERT INTO secrets (id, scope, kind, name, sealed)
                 VALUES (gen_random_uuid(), 'global', '{kind}', '{kind}', '\\x01');
             INSERT INTO system_secrets (system_id, secret_id)
                 SELECT '{}', id FROM secrets WHERE kind = '{kind}'",
            system.0
        );
        run(&pool, &row).await.map_err(|error| error.to_string())
    };
    for kind in ["anthropic_api_key", "bedrock", "git", "env"] {
        add(kind).await.unwrap();
    }
    let before = shape(&pool).await;
    let rows = async || -> String {
        let rows = "SELECT concat((SELECT string_agg(s::text, ';' ORDER BY s.id) FROM secrets s),
            (SELECT string_agg(concat(c.system_id, c.secret_id), ';' ORDER BY c.secret_id)
                FROM system_secrets c))";
        sqlx::query_scalar(rows).fetch_one(&pool).await.unwrap()
    };
    let kept = rows().await;
    let refused = add("ssh_key").await.unwrap_err();
    assert!(refused.contains("secrets_kind_check"), "{refused}");
    for _ in 0..2 {
        sqlx::migrate!().run(&pool).await.unwrap();
        assert_ne!(shape(&pool).await, before);
        assert_eq!(rows().await, kept);
        add("ssh_key").await.unwrap();
        assert!(add("ssh").await.is_err());
        go_back(&pool, KNOWN_BACK, &["known warnings"]).await;
        go_back(&pool, CALLS_BACK, &["known warnings", "voice calls"]).await;
        go_back(
            &pool,
            MOVE_FILES_BACK,
            &["known warnings", "voice calls", "move files"],
        )
        .await;
        go_back(
            &pool,
            SSH_KEYS_BACK,
            &["known warnings", "voice calls", "move files", "ssh keys"],
        )
        .await;
        assert_eq!(shape(&pool).await, before);
        assert_eq!(rows().await, kept);
    }
    sqlx::migrate!().run(&pool).await.unwrap();
    common::drop_test_db(pool).await;
}

/// The service that runs gets it on top of what it has, and can go back and forth again.
#[tokio::test]
async fn waking_comes_to_backends_in_use_and_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = sqlx::migrate!();
    let others = older.migrations.iter().filter(|one| one.version < 37);
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let add = async |name: &str, kind: &str| {
        let address = match kind {
            "ollama_cloud" => "https://ollama.com",
            _ => "http://192.0.2.7:11434",
        };
        let row = format!(
            "INSERT INTO backends (id, scope, kind, name, address, model, sealed)
             VALUES (gen_random_uuid(), 'global', '{kind}', '{name}', '{address}', 'm', '\\x01')"
        );
        run(&pool, &row).await.unwrap();
    };
    add("ollama", "ollama").await;
    let before = shape(&pool).await;
    let row = async || -> String {
        let row = "SELECT b::text FROM backends b";
        sqlx::query_scalar(row).fetch_one(&pool).await.unwrap()
    };
    let kept = row().await;
    for _ in 0..2 {
        sqlx::migrate!().run(&pool).await.unwrap();
        assert_ne!(shape(&pool).await, before);
        let wake = "UPDATE backends SET mac_address = '00:00:5e:00:53:01'";
        run(&pool, wake).await.unwrap();
        go_back(&pool, KNOWN_BACK, &["known warnings"]).await;
        go_back(&pool, CALLS_BACK, &["known warnings", "voice calls"]).await;
        go_back(
            &pool,
            MOVE_FILES_BACK,
            &["known warnings", "voice calls", "move files"],
        )
        .await;
        go_back(
            &pool,
            SSH_KEYS_BACK,
            &["known warnings", "voice calls", "move files", "ssh keys"],
        )
        .await;
        go_back(
            &pool,
            WAKING_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
            ],
        )
        .await;
        assert_eq!(shape(&pool).await, before);
        assert_eq!(row().await, kept);
    }
    sqlx::migrate!().run(&pool).await.unwrap();
    add("compatible", "compatible").await;
    add("cloud", "ollama_cloud").await;
    let set = async |name: &str, mac: &str| {
        let query = format!("UPDATE backends SET mac_address = '{mac}' WHERE name = '{name}'");
        run(&pool, &query).await.map_err(|error| error.to_string())
    };
    set("compatible", "00:00:5e:00:53:01").await.unwrap();
    for (name, wrong) in [
        ("cloud", "00:00:5e:00:53:01"),
        ("ollama", "00:00:5E:00:53:01"),
        ("ollama", "00-00-5e-00-53-01"),
        ("ollama", "00:00:5e:00:53"),
        ("ollama", ""),
    ] {
        let error = set(name, wrong).await.unwrap_err();
        assert!(error.contains("backends_mac_address"), "{error}");
    }
    common::drop_test_db(pool).await;
}

/// The service that runs gets it on top of what it has, and can go back and forth again.
#[tokio::test]
async fn moves_come_to_a_database_in_use_and_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = sqlx::migrate!();
    let others = older.migrations.iter().filter(|one| one.version < 35);
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let user = common::add_user(&pool, "ann", false, &[]).await;
    let system = common::enrol::add_system(&pool, user, "box").await;
    let before = shape(&pool).await;
    let rows = async || -> String {
        let rows = "SELECT concat((SELECT string_agg(u::text, ';') FROM users u),
            (SELECT string_agg(s::text, ';') FROM systems s))";
        sqlx::query_scalar(rows).fetch_one(&pool).await.unwrap()
    };
    let kept = rows().await;
    for _ in 0..2 {
        sqlx::migrate!().run(&pool).await.unwrap();
        assert_ne!(shape(&pool).await, before);
        sqlx::query(
            "INSERT INTO moves (id, system_id, owner_id, state, code_hash, created_at)
             VALUES (gen_random_uuid(), $1, $2, 'waiting', 'x', now())",
        )
        .bind(system)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
        go_back(&pool, KNOWN_BACK, &["known warnings"]).await;
        go_back(&pool, CALLS_BACK, &["known warnings", "voice calls"]).await;
        go_back(
            &pool,
            MOVE_FILES_BACK,
            &["known warnings", "voice calls", "move files"],
        )
        .await;
        go_back(
            &pool,
            SSH_KEYS_BACK,
            &["known warnings", "voice calls", "move files", "ssh keys"],
        )
        .await;
        go_back(
            &pool,
            WAKING_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
            ],
        )
        .await;
        go_back(
            &pool,
            PROGRESS_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
                "move progress",
            ],
        )
        .await;
        go_back(
            &pool,
            MOVES_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
                "moves",
                "move progress",
            ],
        )
        .await;
        assert_eq!(shape(&pool).await, before);
        assert_eq!(rows().await, kept);
    }
    sqlx::migrate!().run(&pool).await.unwrap();
    common::drop_test_db(pool).await;
}

/// A code that was made and a pass that was given out go on, in both directions.
#[tokio::test]
async fn how_far_moves_are_comes_to_those_there_are_and_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = sqlx::migrate!();
    let others = older.migrations.iter().filter(|one| one.version < 36);
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let user = common::add_user(&pool, "ann", false, &[]).await;
    let system = common::enrol::add_system(&pool, user, "box").await;
    sqlx::query(
        "INSERT INTO moves (id, system_id, owner_id, state, pass_hash, created_at, started_at,
             used_at)
         VALUES (gen_random_uuid(), $1, $2, 'open', 'x', now(), now(), now())",
    )
    .bind(system)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    let before = shape(&pool).await;
    let row = async || -> String {
        let row = "SELECT m::text FROM moves m";
        sqlx::query_scalar(row).fetch_one(&pool).await.unwrap()
    };
    let kept = row().await;
    for _ in 0..2 {
        sqlx::migrate!().run(&pool).await.unwrap();
        assert_ne!(shape(&pool).await, before);
        run(
            &pool,
            "UPDATE moves SET plan_files = 1, plan_bytes = 1, unpacked = 1, work = 'place'",
        )
        .await
        .unwrap();
        go_back(&pool, KNOWN_BACK, &["known warnings"]).await;
        go_back(&pool, CALLS_BACK, &["known warnings", "voice calls"]).await;
        go_back(
            &pool,
            MOVE_FILES_BACK,
            &["known warnings", "voice calls", "move files"],
        )
        .await;
        go_back(
            &pool,
            SSH_KEYS_BACK,
            &["known warnings", "voice calls", "move files", "ssh keys"],
        )
        .await;
        go_back(
            &pool,
            WAKING_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
            ],
        )
        .await;
        go_back(
            &pool,
            PROGRESS_BACK,
            &[
                "known warnings",
                "voice calls",
                "move files",
                "ssh keys",
                "waking",
                "move progress",
            ],
        )
        .await;
        assert_eq!(shape(&pool).await, before);
        assert_eq!(row().await, kept);
    }
    sqlx::migrate!().run(&pool).await.unwrap();
    for wrong in [
        "work = 'format'",
        "bundle_sha256 = repeat('A', 64), bundle_size = 1",
        "bundle_size = 1",
        "received = 1",
        "bundle_sha256 = repeat('a', 64), bundle_size = 1, received = 2",
        "plan_files = NULL, plan_bytes = 1",
        // Only a piece of a bundle can be ahead, behind what is there, and not outside of it.
        "ahead_from = 3, ahead_to = 5",
        "bundle_sha256 = repeat('a', 64), bundle_size = 9, received = 3, ahead_from = 4",
        "bundle_sha256 = repeat('a', 64), bundle_size = 9, received = 3, ahead_to = 5",
        "bundle_sha256 = repeat('a', 64), bundle_size = 9, received = 3, ahead_from = 3, ahead_to = 5",
        "bundle_sha256 = repeat('a', 64), bundle_size = 9, received = 3, ahead_from = 5, ahead_to = 5",
        "bundle_sha256 = repeat('a', 64), bundle_size = 9, received = 3, ahead_from = 5, ahead_to = 10",
    ] {
        let refused = run(&pool, &format!("UPDATE moves SET {wrong}")).await;
        assert!(refused.is_err(), "{wrong}");
    }
    common::drop_test_db(pool).await;
}

/// Else a secret could be left that opens something, or two copies go into one system.
#[tokio::test]
async fn the_database_refuses_a_move_that_makes_no_sense() {
    let pool = common::test_db().await;
    let user = common::add_user(&pool, "ann", false, &[]).await;
    let system = common::enrol::add_system(&pool, user, "box").await;
    let add = async |state: &str, code: bool, pass: bool, started: bool, ended: bool| {
        let or_null = |is_there, value| if is_there { value } else { "NULL" };
        let row = format!(
            "INSERT INTO moves (id, system_id, owner_id, state, code_hash, pass_hash, created_at,
                 started_at, used_at, ended_at)
             VALUES (gen_random_uuid(), '{}', '{user}', '{state}', {}, {}, now(), {started},
                 {started}, {})",
            system.0,
            or_null(code, "gen_random_uuid()::text::bytea"),
            or_null(pass, "gen_random_uuid()::text::bytea"),
            or_null(ended, "now()"),
            started = or_null(started, "now()"),
        );
        let done = run(&pool, &row).await;
        done.map_err(|error| error.to_string())
    };
    for (state, code, pass, started, ended, broken) in [
        ("finished", false, false, true, true, ""),
        ("cancelled", false, false, true, true, ""),
        ("ended", false, false, true, true, ""),
        ("paused", false, false, true, true, "moves_state_check"),
        ("waiting", false, false, false, false, "moves_code"),
        ("finished", true, false, true, true, "moves_code"),
        ("open", false, false, true, false, "moves_pass"),
        ("cancelled", false, true, true, true, "moves_pass"),
        ("open", false, true, false, false, "moves_started"),
        ("open", false, true, true, true, "moves_ended"),
        ("finished", false, false, true, false, "moves_ended"),
        ("waiting", true, false, false, false, ""),
        ("open", false, true, true, false, "moves_one_open"),
    ] {
        match add(state, code, pass, started, ended).await {
            Ok(()) => assert_eq!(broken, "", "{state}"),
            Err(error) => assert!(!broken.is_empty() && error.contains(broken), "{error}"),
        }
    }
    common::drop_test_db(pool).await;
}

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

/// On one connection, which may be left in a transaction that has failed.
async fn run(pool: &sqlx::PgPool, sql: &str) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await.unwrap().detach();
    let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()));
    done.execute(&mut connection).await.map(drop)
}

/// A user with a system, and a backend of each older kind.
const BEFORE_BEDROCK: &str = "
    INSERT INTO users (id, issuer, subject) VALUES (gen_random_uuid(), 'i', 's');
    INSERT INTO systems (id, owner_id, name) SELECT gen_random_uuid(), id, 'box' FROM users;
    INSERT INTO backends (id, scope, user_id, kind, name, address, model, sealed)
        SELECT gen_random_uuid(), 'user', id, kind, kind,
            CASE kind WHEN 'ollama_cloud' THEN 'https://ollama.com' ELSE 'http://a' END, 'm', 'x'
        FROM users, unnest(ARRAY['ollama_cloud', 'ollama', 'compatible']) kind;
    INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at)
        SELECT 'memory', id, id, owner_id, now() FROM systems;";

const FOR_BEDROCK: &str = "
    INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at, backend_id)
        SELECT 'bedrock', id, id, owner_id, now(), id FROM systems;";

#[tokio::test]
async fn bedrock_can_be_taken_back() {
    let sql = &common::before_bedrock();
    assert!(sql.contains("version = 22;"));
    let pool = common::test_db().await;
    run(&pool, BEFORE_BEDROCK).await.unwrap();
    let rows = async || {
        let rows = "SELECT concat_ws('|',
            (SELECT string_agg(b::text, ';' ORDER BY b.kind) FROM (SELECT id, scope, team_id,
                 user_id, kind, name, address, model, small_model, sealed, version, updated_at
                 FROM backends) b),
            (SELECT string_agg(c::text, ';') FROM (SELECT hash, system_id, terminal, owner_id,
                 made_at FROM terminal_credentials) c),
            (SELECT string_agg(s::text, ';') FROM systems s))";
        let rows = sqlx::query_scalar::<_, String>(rows);
        rows.fetch_one(&pool).await.unwrap()
    };
    let before = rows().await;
    run(&pool, FOR_BEDROCK).await.unwrap();
    let new = "INSERT INTO backends (id, scope, kind, name, address, model, sealed, region)
        VALUES (gen_random_uuid(), 'global', 'bedrock', 'b', 'a', 'm', 'x', 'eu-central-1')";
    run(&pool, new).await.unwrap();

    // That of updates came later, and the older version would not know it.
    let error = run(&pool, sql).await.unwrap_err().to_string();
    assert!(error.contains("before-updates.sql"), "{error}");
    run(&pool, &common::before_emergencies()).await.unwrap();
    run(&pool, &common::before_updates()).await.unwrap();
    run(&pool, sql).await.unwrap();

    assert_eq!(rows().await, before);
    let columns = "SELECT count(*) FROM information_schema.columns
        WHERE table_schema = current_schema() AND (table_name = 'backends' AND column_name IN ('region', 'role_arn')
            OR table_name = 'terminal_credentials' AND column_name = 'backend_id')";
    let left: i64 = sqlx::query_scalar(columns).fetch_one(&pool).await.unwrap();
    assert_eq!(left, 0);
    // The older version is as strict as it was.
    for (wrong, constraint) in [
        (
            "UPDATE backends SET kind = 'bedrock' WHERE kind = 'ollama'",
            "backends_kind_check",
        ),
        (
            "INSERT INTO terminal_credentials SELECT 'second', system_id, terminal, owner_id,
                 made_at FROM terminal_credentials",
            "terminal_credentials_one_each",
        ),
    ] {
        let error = run(&pool, wrong).await.unwrap_err().to_string();
        assert!(error.contains(constraint), "{error}");
    }

    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(rows().await, before);
    run(&pool, new).await.unwrap();
    common::drop_test_db(pool).await;
}

/// The shared memory's, and one to ask for access to AWS with.
#[tokio::test]
async fn a_terminal_can_have_a_credential_of_each_sort() {
    let pool = common::test_db().await;
    run(&pool, BEFORE_BEDROCK).await.unwrap();
    run(&pool, FOR_BEDROCK).await.unwrap();
    for first in ["memory", "bedrock"] {
        let second = format!(
            "INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at,
                 backend_id)
             SELECT 'second', system_id, terminal, owner_id, made_at, backend_id
             FROM terminal_credentials WHERE hash = '{first}'"
        );
        let error = run(&pool, &second).await.unwrap_err().to_string();
        assert!(error.contains("terminal_credentials_one_each"), "{error}");
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_database_refuses_half_a_bedrock_backend() {
    let pool = common::test_db().await;
    run(&pool, BEFORE_BEDROCK).await.unwrap();
    for (scope, kind, sealed, region, role, is_good) in [
        ("global", "bedrock", "'x'", "'r'", "NULL", true),
        ("global", "bedrock", "NULL", "'r'", "'a'", true),
        ("user", "bedrock", "'x'", "'r'", "'a'", true),
        ("global", "bedrock", "'x'", "NULL", "NULL", false),
        ("global", "bedrock", "NULL", "'r'", "NULL", false),
        ("user", "bedrock", "NULL", "'r'", "'a'", false),
        ("global", "ollama", "'x'", "'r'", "NULL", false),
        ("global", "ollama", "'x'", "NULL", "'a'", false),
    ] {
        let row = format!(
            "INSERT INTO backends (id, scope, user_id, kind, name, address, model, sealed, region,
                 role_arn)
             SELECT gen_random_uuid(), '{scope}', CASE '{scope}' WHEN 'user' THEN id END, '{kind}',
                 gen_random_uuid()::text, 'a', 'm', {sealed}, {region}, {role} FROM users"
        );
        match run(&pool, &row).await {
            Ok(()) => assert!(is_good, "{row}"),
            Err(error) => {
                assert!(
                    !is_good && error.to_string().contains("backends_bedrock"),
                    "{error}"
                );
            }
        }
    }
    common::drop_test_db(pool).await;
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

    // Those came later, and the older version would not know them.
    let done = "UPDATE jobs SET state = 'done', finished_at = now() WHERE state = 'waiting'";
    let error = run(&common::before_emergencies()).await.unwrap_err();
    assert!(error.to_string().contains("made or rebuilt"), "{error}");
    run(done).await.unwrap();
    let before = rows().await;
    let error = run(&common::before_updates()).await.unwrap_err();
    assert!(
        error.to_string().contains("first before-emergencies.sql"),
        "{error}"
    );
    run(&common::before_emergencies()).await.unwrap();
    for later in [common::before_updates(), common::before_bedrock()] {
        let error = run(sql).await.unwrap_err().to_string();
        assert!(error.contains("first before-updates.sql"), "{error}");
        run(&later).await.unwrap();
    }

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
    let mut older = before_aws_systems();
    let others = older.migrations.iter();
    // Emergencies are newer than both, and look at what snapshots have added.
    let others = others.filter(|one| !["snapshots", "emergencies"].contains(&&*one.description));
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
        before_aws_systems().run(&pool).await.unwrap();
        assert_eq!(there().await, (true, true));
        for newer in [
            common::before_emergencies(),
            common::before_updates(),
            common::before_bedrock(),
            common::before_snapshots(),
        ] {
            let newer = sqlx::AssertSqlSafe(newer);
            sqlx::raw_sql(newer).execute(&pool).await.unwrap();
        }
        assert_eq!(there().await, (false, true));
        // The version before starts.
        older.run(&pool).await.unwrap();
    }
    common::drop_test_db(pool).await;
}

/// Updates have the lower number, and come later where the service runs already.
#[tokio::test]
async fn updates_come_after_preferences_and_the_newest_migration_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = before_aws_systems();
    let others = older.migrations.iter();
    let others = others.filter(|one| !["updates", "emergencies"].contains(&&*one.description));
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let run = async |sql: &str| {
        // On one connection, which may be left in a transaction that has failed.
        let mut connection = pool.acquire().await.unwrap().detach();
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()));
        done.execute(&mut connection).await.map(drop)
    };
    common::add_user(&pool, "ann", false, &[]).await;
    run(
        "INSERT INTO preferences (user_id, writing_box) SELECT id, true FROM users;
         INSERT INTO systems (id, owner_id, name) SELECT gen_random_uuid(), id, 'box' FROM users;
         INSERT INTO platforms (id, name, url, sealed, node, pool, storage, bridge, template_vmid,
                 vmid_first, vmid_last, network, image, max_running_cores,
                 max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'p', 'u', 'x', 'n', 'p', 's', 'b', 1, 2, 3, '{}', 'i', 1, 1,
                 true);
         INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label, state, finished_at)
             SELECT gen_random_uuid(), id, name, kind, '{}', 'a', 'done', now() FROM systems,
                 unnest(ARRAY['create', 'snapshot', 'restore', 'drop_snapshot']) kind",
    )
    .await
    .unwrap();
    let rows = async || {
        let rows =
            "SELECT concat_ws('|', (SELECT string_agg(j::text, ';' ORDER BY j::text) FROM jobs j),
            (SELECT string_agg(p::text, ';') FROM preferences p),
            (SELECT string_agg(concat(id, name, enabled), ';') FROM platforms),
            (SELECT string_agg(s::text, ';') FROM systems s))";
        let rows = sqlx::query_scalar::<_, String>(rows);
        rows.fetch_one(&pool).await.unwrap()
    };
    let there = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM information_schema.columns
             WHERE table_schema = current_schema()
                 AND (table_name IN ('update_windows', 'system_updates')
                      OR column_name IN ('updates_stopped_at', 'updates_came_back_at')
                      OR (table_name, column_name) = ('machines', 'template_vmid'))",
        )
        .fetch_one(&pool)
    };
    let windows = "SELECT count(*) FROM update_windows";
    let windows = || sqlx::query_scalar::<_, i64>(windows).fetch_one(&pool);
    let before = rows().await;
    for _ in 0..2 {
        before_aws_systems().run(&pool).await.unwrap();
        assert_ne!(there().await.unwrap(), 0);
        assert_eq!(rows().await, before);
        run(&common::before_emergencies()).await.unwrap();
        // Nothing is installed by itself before an admin wants it.
        assert_eq!(windows().await.unwrap(), 0);
        run(
            "INSERT INTO system_updates (system_id, checked_at) SELECT id, now() FROM systems;
             INSERT INTO update_windows (id, user_id, days, starts, minutes, zone)
                 SELECT id, id, 1, '01:00', 60, 'Europe/Berlin' FROM users;
             INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
                 SELECT id, id, name, 'update', '{}', 'a' FROM systems",
        )
        .await
        .unwrap();

        // Not while the older version would find a job that it does not know.
        let error = run(&common::before_updates()).await.unwrap_err();
        assert!(error.to_string().contains("being updated"), "{error}");
        run("UPDATE jobs SET state = 'done', finished_at = now() WHERE kind = 'update'")
            .await
            .unwrap();
        run(&common::before_updates()).await.unwrap();

        assert_eq!(there().await.unwrap(), 0);
        assert_eq!(rows().await, before);
        let new = "UPDATE jobs SET kind = 'update'";
        assert!(run(new).await.is_err(), "the older version has no such job");
        // The version before starts.
        older.run(&pool).await.unwrap();
    }
    // Also in one go, on top of everything that is there.
    before_aws_systems().run(&pool).await.unwrap();
    assert_eq!(windows().await.unwrap(), 0);
    run(
        "INSERT INTO update_windows (id, days, starts, minutes, zone)
             VALUES (gen_random_uuid(), 127, '03:00', 120, 'UTC')",
    )
    .await
    .unwrap();
    for wrong in [
        // There is one for everybody, and one for each person.
        "INSERT INTO update_windows (id, days, starts, minutes, zone)
             VALUES (gen_random_uuid(), 1, '01:00', 60, 'UTC')",
        // Only an admin's can be enforced.
        "INSERT INTO update_windows (id, user_id, enforced, days, starts, minutes, zone)
             SELECT id, id, true, 1, '01:00', 60, 'UTC' FROM users",
        "UPDATE update_windows SET days = 0",
        "UPDATE update_windows SET minutes = 59",
    ] {
        assert!(run(wrong).await.is_err(), "{wrong}");
    }
    let of_ann = "INSERT INTO update_windows (id, user_id, days, starts, minutes, zone)
         SELECT id, id, 1, '01:00', 60, 'UTC' FROM users";
    run(of_ann).await.unwrap();
    assert!(run(of_ann).await.is_err());
    run("DELETE FROM jobs; DELETE FROM systems; DELETE FROM users")
        .await
        .unwrap();
    assert_eq!(windows().await.unwrap(), 1);
    common::drop_test_db(pool).await;
}

/// Else a job of a new kind could not be saved, or one that nobody knows would be.
#[tokio::test]
async fn the_database_knows_exactly_the_kinds_of_jobs_that_there_are() {
    let pool = common::test_db().await;
    let rule: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint
         WHERE conname = 'jobs_kind_check' AND conrelid = 'jobs'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let words = rule.split('\'').skip(1).step_by(2);
    let mut there: Vec<String> = words.map(String::from).collect();
    there.sort();
    let mut known = Vec::new();
    for kind in JobKind::ALL {
        let word = sqlx::query_scalar::<_, String>("SELECT $1::text").bind(kind);
        known.push(word.fetch_one(&pool).await.unwrap());
    }
    known.sort();
    assert_eq!(there, known);
    common::drop_test_db(pool).await;
}

/// What a database has, but for what is in it.
async fn shape(pool: &sqlx::PgPool) -> Vec<String> {
    let shape = "SELECT concat_ws(' ', table_name, column_name, data_type, is_nullable,
             column_default) FROM information_schema.columns
             WHERE table_schema = current_schema()
         UNION ALL SELECT concat_ws(' ', conrelid::regclass, conname, pg_get_constraintdef(oid))
             FROM pg_constraint WHERE connamespace = current_schema()::regnamespace
         UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname = current_schema()
         UNION ALL SELECT concat(version, success, encode(checksum, 'hex')) FROM _sqlx_migrations
         ORDER BY 1";
    let shape = sqlx::query_scalar::<_, String>(shape);
    let shape = shape.fetch_all(pool).await.unwrap();
    let schema = sqlx::query_scalar::<_, String>("SELECT current_schema()::text");
    let schema = schema.fetch_one(pool).await.unwrap();
    let without = |line: &String| line.replace(&schema, "");
    let mut shape: Vec<_> = shape.iter().map(without).collect();
    shape.sort();
    shape
}

/// They come from branches that were merged one after the other. A service that runs already
/// had preferences first; a new one begins with all of them. Dictation, reading aloud and
/// voice services need preferences, updates need snapshots, Polly needs voice services, the
/// own voice needs dictation, and emergencies need updates. The editor needs none of them.
#[tokio::test]
async fn the_newest_migrations_give_the_same_in_each_order() {
    // Systems at AWS change what emergencies have made, and voice calls what dictation has. Both
    // come after all of these.
    const NEWEST: [i64; 14] = [21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 34, 40];
    const ORDERS: &[&[&[i64]]] = &[
        // Most likely that of the service that runs.
        &[
            &[24],
            &[21, 22],
            &[25],
            &[23, 26, 27, 28],
            &[29],
            &[31],
            &[32],
            &[30],
        ],
        &[&[24], &[21, 22], &[25], &[23, 26, 27, 28], &[29]],
        &[&[21, 22, 24, 25], &[23, 26, 27, 28], &[29]],
        // A service that runs with preferences, and takes the others one by one, or together.
        &[
            &[24],
            &[21],
            &[22],
            &[25],
            &[26],
            &[27],
            &[28],
            &[23],
            &[29],
            &[30],
        ],
        &[
            &[24],
            &[21, 22],
            &[25],
            &[26, 27],
            &[28],
            &[23],
            &[29],
            &[30],
        ],
        &[&[24], &[21, 22], &[25], &[26, 27, 28], &[23, 29], &[30]],
        &[&[24], &[21, 22, 25], &[23, 26, 27, 28, 29], &[30]],
        &[&[24], &[21, 22, 23, 25, 26, 27, 28, 29], &[30]],
        &[&[24, 25], &[21, 22, 23], &[26, 27, 28], &[29], &[30]],
        // Polly needs nothing but voice services.
        &[&[24, 25, 26, 27], &[29], &[21, 22], &[23, 28], &[30]],
        &[&[24, 25, 26, 27, 29], &[21, 22, 23, 28], &[30]],
        // A new one, also of a version without the last ones.
        &[&[21, 22, 23, 24, 25, 26, 27, 28, 29], &[30]],
        &[&[21, 22, 24], &[23, 25, 26, 27, 28, 29], &[30]],
        &[&[21, 22, 24, 25], &[23], &[26, 27, 28], &[29], &[30]],
        &[&[21, 22, 24, 25, 26, 27, 28], &[23], &[29], &[30]],
        &[&[21, 22, 24, 25, 26, 27, 29], &[28], &[23], &[30]],
        // Emergencies need nothing of Polly.
        &[&[24], &[21, 22], &[25], &[23, 26, 27, 28], &[30], &[29]],
        &[&[21, 22, 23, 24, 25], &[30], &[26, 27, 28, 29]],
        // Both together, on the service that runs and on a new one.
        &[&[24], &[21, 22], &[25], &[23, 26, 27, 28], &[29, 30]],
        &[&[21, 22, 24, 25], &[23, 26, 27, 28], &[29, 30]],
        &[&[24], &[21, 22, 23, 25, 26, 27, 28, 29, 30]],
        &[&[21, 22, 24, 25, 26, 27, 28], &[23, 29, 30]],
        &[&[21, 22, 23, 24, 25, 26, 27, 28, 29, 30]],
        // The own voice needs nothing but dictation.
        &[&[24, 25, 31], &[21, 22, 23], &[26, 27, 28, 29]],
        // The editor needs web ports, which were there before all of these.
        &[&[32], &[21, 22, 24, 25, 31], &[23, 26, 27, 28, 29]],
        // With the own voice and the editor, and then emergencies, or all at once.
        &[&[21, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32], &[30]],
        &[
            &[24],
            &[21, 22],
            &[25],
            &[23, 26, 27, 28],
            &[29],
            &[31],
            &[30, 32],
        ],
        &[
            &[24],
            &[21, 22],
            &[25],
            &[23, 26, 27, 28],
            &[29],
            &[30, 31, 32],
        ],
        &[
            &[24],
            &[21, 22],
            &[25],
            &[23, 26, 27, 28],
            &[29],
            &[30],
            &[31, 32],
        ],
        &[
            &[24],
            &[21],
            &[22],
            &[25],
            &[26],
            &[27],
            &[28],
            &[23],
            &[29],
            &[31],
            &[32],
        ],
        &[&[21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32]],
        // And others.
        &[
            &[21],
            &[22],
            &[23],
            &[24],
            &[25],
            &[26],
            &[27],
            &[28],
            &[29],
            &[30],
        ],
        &[
            &[21],
            &[23],
            &[24],
            &[25],
            &[22],
            &[28],
            &[26, 27, 29],
            &[30],
        ],
        &[&[21], &[24], &[23], &[22], &[25, 26, 27, 28, 29], &[30]],
        &[&[22], &[21], &[24], &[23], &[25, 26, 27, 28, 29], &[30]],
        &[
            &[22],
            &[24],
            &[28],
            &[25],
            &[21],
            &[23],
            &[26, 27],
            &[29],
            &[30],
        ],
        &[&[24], &[22], &[21], &[28], &[23], &[25, 26, 27, 29], &[30]],
    ];
    let mut shapes = Vec::new();
    for steps in ORDERS {
        let pool = common::test_db().await;
        empty(&pool).await;
        let with = |some: &[i64]| {
            let mut migrator = sqlx::migrate!();
            let wanted = |version| !NEWEST.contains(&version) || some.contains(&version);
            let all = migrator.migrations.iter();
            let some: Vec<_> = all.filter(|one| wanted(one.version)).cloned().collect();
            migrator.migrations = some.into();
            migrator
        };
        with(&[]).run(&pool).await.unwrap();
        run(&pool, BEFORE_BEDROCK).await.unwrap();
        let mut there = Vec::new();
        for step in *steps {
            there.extend(*step);
            with(&there).run(&pool).await.unwrap();
            let kept = "SELECT (SELECT count(*) FROM backends), (SELECT count(*) FROM systems),
                 (SELECT count(*) FROM terminal_credentials)";
            let kept = sqlx::query_as::<_, (i64, i64, i64)>(kept);
            assert_eq!(kept.fetch_one(&pool).await.unwrap(), (3, 1, 1), "{steps:?}");
        }
        // The service starts on it.
        sqlx::migrate!().run(&pool).await.unwrap();
        shapes.push((steps, shape(&pool).await));
        common::drop_test_db(pool).await;
    }
    assert!(shapes[0].1.len() > 100);
    for (steps, shape) in &shapes {
        assert_eq!(shape, &shapes[0].1, "{steps:?}");
    }
}

/// Goes back from the migration that the README names in a command which begins with
/// `start`, and says which are left. By names: a number is given when a branch is merged.
async fn go_back(pool: &PgPool, start: &str, gone: &[&str]) {
    let readme = include_str!("../../README.md");
    let back = readme.split('`').find(|code| code.starts_with(start));
    let back = back.expect("the README says how to go back");
    sqlx::raw_sql(back).execute(pool).await.unwrap();
    let mut before = match gone.contains(&"emergencies") {
        true => before_aws_systems(),
        false => sqlx::migrate!(),
    };
    let others = before.migrations.iter();
    let others = others.filter(|one| !gone.contains(&&*one.description));
    before.migrations = others.cloned().collect::<Vec<_>>().into();
    // The version before starts.
    before.run(pool).await.unwrap();
}

const KNOWN_BACK: &str = "DROP TABLE known_warnings;";
const CALLS_BACK: &str = "ALTER TABLE voice_rules DROP COLUMN calls;";
const MOVE_FILES_BACK: &str = "ALTER TABLE moves DROP COLUMN format";
const SSH_KEYS_BACK: &str = "DELETE FROM secrets WHERE kind = 'ssh_key';";
const WAKING_BACK: &str = "ALTER TABLE backends DROP COLUMN mac_address;";
const PROGRESS_BACK: &str = "ALTER TABLE moves DROP COLUMN plan_files";
const MOVES_BACK: &str = "DROP TABLE moves;";
const EDITOR_BACK: &str = "DROP TABLE editor_rules;";
const OWN_BACK: &str = "ALTER TABLE voice_rules DROP COLUMN own_voice;";
const POLLY_BACK: &str = "DELETE FROM voice_services WHERE kind = 'polly';";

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

    // Of two services only the one that the version before knows stays.
    let add = "INSERT INTO voice_services
             (id, kind, name, region, model, no_logging, sealed, role_arn, told)
         VALUES (gen_random_uuid(), 'polly', 'one', 'us-west-2', 'neural', false, NULL, 'x',
                 gen_random_uuid()),
             (gen_random_uuid(), 'elevenlabs', 'two', 'global', 'm', false, '\\x01', NULL,
                 gen_random_uuid())";
    sqlx::query(add).execute(&pool).await.unwrap();
    go_back(&pool, OWN_BACK, &["own voice"]).await;
    go_back(&pool, POLLY_BACK, &["own voice", "polly"]).await;
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM voice_services")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left, ["two"]);
    let refused = sqlx::query("UPDATE voice_services SET kind = 'polly'");
    assert!(refused.execute(&pool).await.is_err());
    let refused = sqlx::query("UPDATE voice_services SET sealed = NULL");
    assert!(refused.execute(&pool).await.is_err());
    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(there().await, all);

    let (known, calls, own) = ("known warnings", "voice calls", "own voice");
    go_back(&pool, KNOWN_BACK, &[known]).await;
    go_back(&pool, CALLS_BACK, &[known, calls]).await;
    go_back(&pool, OWN_BACK, &[known, calls, own]).await;
    go_back(&pool, POLLY_BACK, &[known, calls, own, "polly"]).await;
    let services = "voice services";
    let gone = [known, calls, own, "polly", services];
    go_back(&pool, "DROP TABLE voice_use, voice_services;", &gone).await;
    assert_eq!(there().await, (0, 3, true, true, true));
    // The version before knows of no services, and refuses what it does not know.
    let speak: Value = sqlx::query_scalar("SELECT speak FROM preferences")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(speak, json!({ "voice": null, "states": ["done"] }));
    let back = "ALTER TABLE voice_rules DROP COLUMN reading;";
    go_back(
        &pool,
        back,
        &[known, calls, own, "polly", services, "reading"],
    )
    .await;
    assert_eq!(there().await, (0, 0, true, true, true));
    let gone = [known, calls, own, "polly", services, "reading", "dictation"];
    go_back(&pool, "DROP TABLE voice_rules;", &gone).await;
    assert_eq!(there().await, (0, 0, false, false, true));
    let is_open: bool = sqlx::query_scalar("SELECT writing_box FROM preferences")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(is_open);
    let gone = [
        known,
        calls,
        own,
        "polly",
        services,
        "reading",
        "dictation",
        "preferences",
    ];
    go_back(&pool, "DROP TABLE preferences;", &gone).await;
    assert_eq!(there().await, (0, 0, false, false, false));

    // The next one has it all again.
    sqlx::migrate!().run(&pool).await.unwrap();
    assert_eq!(there().await, all);
    common::drop_test_db(pool).await;
}

/// The version before knows neither of the two that a choice can have since then.
#[tokio::test]
async fn the_way_back_from_the_own_voice() {
    let pool = common::test_db().await;
    let own = triple_c_web::voice::own::ID;
    let other = uuid::Uuid::new_v4();
    let mut expected = Vec::new();
    for (name, speak, after) in [
        (
            "ann",
            json!({ "voice": null, "states": [], "on_device": true }),
            json!({ "voice": null, "states": [] }),
        ),
        (
            "bob",
            json!({ "voice": null, "states": [], "service": { "service": own, "voice": "x" } }),
            json!({ "voice": null, "states": [], "service": null }),
        ),
        (
            "eve",
            json!({ "voice": null, "states": [], "service": { "service": other, "voice": "x" } }),
            json!({ "voice": null, "states": [], "service": { "service": other, "voice": "x" } }),
        ),
    ] {
        let user = common::add_user(&pool, name, false, &[]).await;
        sqlx::query("INSERT INTO preferences (user_id, speak) VALUES ($1, $2)")
            .bind(user)
            .bind(speak)
            .execute(&pool)
            .await
            .unwrap();
        expected.push((user, after));
    }
    go_back(&pool, OWN_BACK, &["own voice"]).await;
    let left = "SELECT user_id, speak FROM preferences";
    let mut left: Vec<(uuid::Uuid, Value)> = sqlx::query_as(left).fetch_all(&pool).await.unwrap();
    left.sort_by_key(|(user, _)| *user);
    expected.sort_by_key(|(user, _)| *user);
    assert_eq!(left, expected);
    common::drop_test_db(pool).await;
}

/// The port of the editor is a program's no more, and one for a program is what it was.
#[tokio::test]
async fn the_editor_takes_its_port_and_gives_it_back() {
    let pool = common::test_db().await;
    let user = common::add_user(&pool, "ann", false, &[]).await;
    let system = common::enrol::add_system(&pool, user, "box").await;
    go_back(&pool, EDITOR_BACK, &["editor"]).await;
    let add = "INSERT INTO ports (id, name, system_id, owner_id, port)
         SELECT gen_random_uuid(), rpad('', 26, name), $1, $2, port
         FROM (VALUES ('a', 3000), ('b', 27901)) given(name, port)";
    let add = sqlx::query(add).bind(system).bind(user);
    add.execute(&pool).await.unwrap();
    let there = async || -> Vec<(i32, String)> {
        sqlx::query_as("SELECT port, left(name, 1) FROM ports ORDER BY port")
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    sqlx::migrate!().run(&pool).await.unwrap();
    let program = [(3000, "a".to_owned())];
    assert_eq!(there().await, program);
    let kind = sqlx::query_scalar::<_, String>("SELECT kind FROM ports");
    assert_eq!(kind.fetch_one(&pool).await.unwrap(), "program");

    let editors = "INSERT INTO ports (id, name, system_id, owner_id, port, kind)
         SELECT gen_random_uuid(), rpad('', 26, 'c'), system_id, owner_id, 27901, 'editor'
         FROM ports";
    run(&pool, editors).await.unwrap();
    let another = "INSERT INTO ports (id, name, system_id, owner_id, port, kind)
         SELECT gen_random_uuid(), rpad('', 26, 'd'), system_id, owner_id, 27902, 'editor'
         FROM ports LIMIT 1";
    let error = run(&pool, another).await.unwrap_err().to_string();
    assert!(error.contains("ports_one_editor"), "{error}");
    go_back(&pool, EDITOR_BACK, &["editor"]).await;
    assert_eq!(there().await, program);
    common::drop_test_db(pool).await;
}

/// A voice service that has nothing to ask with, or a role that is for nothing.
#[tokio::test]
async fn a_voice_service_has_a_key_or_a_role() {
    let pool = common::test_db().await;
    let add = async |kind: &str, sealed: Option<&[u8]>, role: Option<&str>| {
        let add = sqlx::query(
            "INSERT INTO voice_services
                 (id, kind, name, region, model, no_logging, sealed, role_arn, told)
             VALUES (gen_random_uuid(), $1, gen_random_uuid()::text, 'any', 'm', false, $2, $3,
                     gen_random_uuid())",
        );
        let add = add.bind(kind).bind(sealed).bind(role);
        add.execute(&pool).await.is_ok()
    };
    let key: Option<&[u8]> = Some(b"x");
    for (kind, sealed, role, is_good) in [
        ("elevenlabs", key, None, true),
        ("elevenlabs", None, None, false),
        ("elevenlabs", key, Some("role"), false),
        ("elevenlabs", None, Some("role"), false),
        ("polly", key, None, true),
        ("polly", key, Some("role"), true),
        ("polly", None, Some("role"), true),
        ("polly", None, None, false),
        ("other", key, None, false),
    ] {
        assert_eq!(add(kind, sealed, role).await, is_good, "{kind} {role:?}");
    }
    common::drop_test_db(pool).await;
}

/// Right after emergencies, the own voice, Polly and updates, with the words of the README.
#[tokio::test]
async fn the_way_back_from_rules_for_backends() {
    let readme = include_str!("../../README.md");
    let back = readme
        .split('`')
        .find(|code| code.starts_with("DROP TABLE backend_rule_backends"))
        .expect("the README says how to go back");
    let pool = common::test_db().await;
    empty(&pool).await;
    before_aws_systems().run(&pool).await.unwrap();
    run(&pool, BEFORE_BEDROCK).await.unwrap();
    run(
        &pool,
        "INSERT INTO backends (id, scope, kind, name, address, model)
             VALUES (gen_random_uuid(), 'global', 'ollama', 'shared', 'http://a', 'm');
         INSERT INTO backend_rules (own_backends, own_keys, claude_login)
             VALUES (false, false, false);
         INSERT INTO backend_rule_backends
             SELECT r.id, b.id FROM backend_rules r, backends b WHERE b.scope = 'global';
         INSERT INTO api_tokens (id, token_hash, name, areas, made_by, created_at, ends_at)
             SELECT gen_random_uuid(), decode(repeat(n, 32), 'hex'), area,
                 json_build_array(json_build_object('area', area, 'change', true)), u.id,
                 now(), now() + interval '1 day'
             FROM (VALUES ('01', 'backend_rules'), ('02', 'backends')) given(n, area),
                 (SELECT id FROM users LIMIT 1) u;",
    )
    .await
    .unwrap();
    // One for everybody, one for each group and one for each user.
    for (wrong, constraint) in [
        ("SELECT NULL::uuid, NULL", "backend_rules_one_each"),
        ("SELECT id, 'dev' FROM users", "backend_rules_check"),
    ] {
        let wrong = format!(
            "INSERT INTO backend_rules (user_id, oidc_group, own_backends, own_keys, claude_login)
             SELECT w.*, true, true, true FROM ({wrong}) w"
        );
        let error = run(&pool, &wrong).await.unwrap_err().to_string();
        assert!(error.contains(constraint), "{error}");
    }

    run(&pool, &common::before_emergencies()).await.unwrap();
    go_back(&pool, OWN_BACK, &["emergencies", "own voice"]).await;
    go_back(&pool, POLLY_BACK, &["emergencies", "own voice", "polly"]).await;
    run(&pool, &common::before_updates()).await.unwrap();
    run(&pool, back).await.unwrap();
    // The version before knows no such area, and could not read a token that has it.
    let left = sqlx::query_scalar::<_, String>("SELECT name FROM api_tokens");
    assert_eq!(left.fetch_all(&pool).await.unwrap(), ["backends"]);
    // The version before starts, and the next one has the tables again.
    let mut before = before_aws_systems();
    let others = before.migrations.iter();
    let later = [
        "backend rules",
        "updates",
        "polly",
        "own voice",
        "emergencies",
    ];
    let others = others.filter(|one| !later.contains(&&*one.description));
    before.migrations = others.cloned().collect::<Vec<_>>().into();
    before.run(&pool).await.unwrap();
    run(&pool, &common::before_bedrock()).await.unwrap();
    before_aws_systems().run(&pool).await.unwrap();
    let rules = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM backend_rules");
    assert_eq!(rules.fetch_one(&pool).await.unwrap(), 0);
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

/// The updater relies on this: a version that was stopped in the middle has either done a
/// migration, and says so in `_sqlx_migrations`, or has changed nothing.
#[test]
fn each_migration_is_done_as_a_whole_or_not_at_all() {
    for one in sqlx::migrate!().iter() {
        assert!(!one.no_tx, "{} has no transaction", one.version);
    }
}

/// The order in which they came where the service runs already, and the way back from all
/// of them that the README gives.
#[tokio::test]
async fn voice_comes_after_snapshots_and_the_newest_goes_first() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let without = async |gone: &[&str]| {
        let mut some = before_aws_systems();
        let others = some.migrations.iter();
        let others = others.filter(|one| !gone.contains(&&*one.description));
        some.migrations = others.cloned().collect::<Vec<_>>().into();
        some.run(&pool).await.unwrap();
    };
    let voice = [
        "dictation",
        "reading",
        "voice services",
        "polly",
        "own voice",
        "voice calls",
    ];
    without(
        &[
            &voice[..],
            &[
                "snapshots",
                "bedrock",
                "updates",
                "backend rules",
                "emergencies",
            ],
        ]
        .concat(),
    )
    .await;
    let user = common::add_user(&pool, "ann", false, &[]).await;
    sqlx::query("INSERT INTO preferences (user_id, writing_box) VALUES ($1, true)")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    without(
        &[
            &voice[..],
            &["bedrock", "updates", "backend rules", "emergencies"],
        ]
        .concat(),
    )
    .await;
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
    without(&[&voice[..], &["updates", "backend rules", "emergencies"]].concat()).await;
    without(&["updates", "emergencies"]).await;
    without(&["emergencies"]).await;
    before_aws_systems().run(&pool).await.unwrap();
    assert_eq!((kept(is_open).await, kept(allowed).await), (1, 7));
    assert_eq!(kept("SELECT count(*) FROM voice_rules").await, 1);

    sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_emergencies()))
        .execute(&pool)
        .await
        .unwrap();
    let mut gone = vec!["emergencies"];
    without(&gone).await;
    gone.push("editor");
    go_back(&pool, EDITOR_BACK, &gone).await;
    gone.push("own voice");
    go_back(&pool, OWN_BACK, &gone).await;
    gone.push("polly");
    go_back(&pool, POLLY_BACK, &gone).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_updates()))
        .execute(&pool)
        .await
        .unwrap();
    gone.push("updates");
    without(&gone).await;
    for (name, back) in [
        ("backend rules", "DROP TABLE backend_rule_backends"),
        ("voice services", "DROP TABLE voice_use, voice_services;"),
        ("reading", "ALTER TABLE voice_rules DROP COLUMN reading;"),
        ("dictation", "DROP TABLE voice_rules;"),
    ] {
        gone.push(name);
        go_back(&pool, back, &gone).await;
    }
    assert_eq!((kept(is_open).await, kept(allowed).await), (1, 7));
    sqlx::raw_sql(sqlx::AssertSqlSafe(common::before_bedrock()))
        .execute(&pool)
        .await
        .unwrap();
    gone.push("bedrock");
    without(&gone).await;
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

    before_aws_systems().run(&pool).await.unwrap();
    assert_eq!(kept(is_open).await, 0);
    common::drop_test_db(pool).await;
}

/// Whoever has set a time was not told that a start would wait too, so nothing of it begins
/// because of the new version.
#[tokio::test]
async fn emergencies_change_nothing_that_was_set_and_can_be_taken_back() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut older = before_aws_systems();
    let others = older.migrations.iter();
    let others = others.filter(|one| one.description != "emergencies");
    older.migrations = others.cloned().collect::<Vec<_>>().into();
    older.run(&pool).await.unwrap();
    let run = async |sql: &'static str| sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    run(
        "INSERT INTO update_windows (id, days, starts, minutes, zone)
             VALUES (gen_random_uuid(), 127, '03:00', 120, 'UTC');
         UPDATE update_windows SET at_start = true;
         INSERT INTO users (id, issuer, subject) VALUES (gen_random_uuid(), 'i', 's');
         INSERT INTO systems (id, owner_id, name)
             SELECT gen_random_uuid(), u.id, n FROM users u, unnest(ARRAY['one', 'two']) n;
         INSERT INTO system_updates (system_id, failure, failed_at)
             SELECT id, CASE name WHEN 'one' THEN 'workspace' ELSE 'no_network' END, now()
             FROM systems",
    )
    .await;
    let of_all = "SELECT string_agg(concat_ws('|', days, starts, minutes, at_start), ';')
                  FROM update_windows";
    let of_all = || sqlx::query_scalar::<_, String>(of_all).fetch_one(&pool);
    let older_shape = shape(&pool).await;
    for _ in 0..2 {
        before_aws_systems().run(&pool).await.unwrap();
        assert_eq!(of_all().await.unwrap(), "127|03:00:00|120|f");
        // One that has failed waits its days to the end, and one that had no network does not.
        let paused = "SELECT count(*), count(*) FILTER (WHERE paused_by = 'workspace'
                          AND paused_at = failed_at AND paused_at IS NOT NULL)
                      FROM system_updates WHERE paused_by IS NOT NULL";
        let paused = sqlx::query_as::<_, (i64, i64)>(paused).fetch_one(&pool);
        assert_eq!(paused.await.unwrap(), (1, 1));
        run(
            "INSERT INTO emergencies (id, reason, for_all, created_label, starts_at)
                 VALUES (gen_random_uuid(), 'why', true, 'a', now())",
        )
        .await;
        let back = sqlx::AssertSqlSafe(common::before_emergencies());
        sqlx::raw_sql(back).execute(&pool).await.unwrap();
        assert_eq!(shape(&pool).await, older_shape);
        // The version before starts.
        older.run(&pool).await.unwrap();
        assert_eq!(of_all().await.unwrap(), "127|03:00:00|120|f");
    }
    common::drop_test_db(pool).await;
}

/// All ways back of the README, in the order that it gives, from a database that took the
/// migrations as the service that runs has. The version before each of them starts.
#[tokio::test]
async fn the_ways_back_work_in_the_order_that_the_readme_gives() {
    let readme = include_str!("../../README.md");
    let (_, order) = readme.split_once("take the newest first: ").unwrap();
    let (order, _) = order.split_once(". ").unwrap();
    let order: Vec<_> = order.split(',').map(|name| name.trim()).collect();
    assert_eq!(order.len(), 21, "{order:?}");

    let pool = common::test_db().await;
    empty(&pool).await;
    let up_to = async |wanted: &dyn Fn(i64, &str) -> bool| {
        let mut some = sqlx::migrate!();
        let all = some.migrations.iter();
        let all = all.filter(|one| wanted(one.version, &one.description));
        some.migrations = all.cloned().collect::<Vec<_>>().into();
        some.run(&pool).await.unwrap();
    };
    up_to(&|version, _| version <= 20 || version == 24).await;
    run(&pool, BEFORE_BEDROCK).await.unwrap();
    up_to(&|version, _| version <= 22 || version == 24).await;
    up_to(&|version, _| version <= 25 && version != 23).await;
    up_to(&|version, _| version <= 28).await;
    up_to(&|version, _| version <= 29).await;
    up_to(&|version, _| version != 30 && version <= 31).await;
    // From those after 32 only a backup leads back.
    up_to(&|version, _| version != 30 && version <= 32).await;
    up_to(&|version, _| version <= 32).await;
    // These do not mind that the two of AWS between are not there.
    let has_way_back = |version: i64| version <= 32 || (35..=41).contains(&version);
    up_to(&|version, _| has_way_back(version)).await;
    // Something of each, as far as that does not have to be gone before.
    run(
        &pool,
        "INSERT INTO preferences (user_id, writing_box, dictation_language, speak)
             SELECT id, true, 'de', '{\"voice\": null, \"states\": []}' FROM users;
         INSERT INTO update_windows (id, days, starts, minutes, zone)
             VALUES (gen_random_uuid(), 1, '01:00', 60, 'UTC');
         INSERT INTO backend_rules (own_backends, own_keys, claude_login)
             VALUES (true, true, true);
         INSERT INTO voice_services (id, kind, name, region, model, no_logging, sealed, role_arn,
                 told)
             VALUES (gen_random_uuid(), 'polly', 'one', 'us-west-2', 'neural', false, NULL, 'x',
                     gen_random_uuid()),
                 (gen_random_uuid(), 'elevenlabs', 'two', 'global', 'm', false, 'x', NULL,
                     gen_random_uuid());",
    )
    .await
    .unwrap();

    let command = |start: &str| {
        let back = readme.split('`').find(|code| code.starts_with(start));
        back.expect("the README says how to go back").to_owned()
    };
    let mut gone = Vec::new();
    for name in order {
        let (migration, back) = match name {
            "acknowledged warnings" => ("known warnings", command(KNOWN_BACK)),
            "voice calls" => ("voice calls", command(CALLS_BACK)),
            "what copies of files need" => ("move files", command(MOVE_FILES_BACK)),
            "SSH keys" => ("ssh keys", command(SSH_KEYS_BACK)),
            "waking the computer of a backend" => ("waking", command(WAKING_BACK)),
            "how far copies from the desktop app are" => ("move progress", command(PROGRESS_BACK)),
            "copies from the desktop app" => ("moves", command(MOVES_BACK)),
            "emergencies" => ("emergencies", common::before_emergencies()),
            "the editor" => ("editor", command(EDITOR_BACK)),
            "this server's own voice" => ("own voice", command(OWN_BACK)),
            "Amazon Polly" => ("polly", command(POLLY_BACK)),
            "updates of systems" => ("updates", common::before_updates()),
            "\"only these backends\"" => {
                ("backend rules", command("DROP TABLE backend_rule_backends"))
            }
            "voice services" => ("voice services", command("DROP TABLE voice_use")),
            "reading aloud" => (
                "reading",
                command("ALTER TABLE voice_rules DROP COLUMN reading;"),
            ),
            "dictation" => ("dictation", command("DROP TABLE voice_rules;")),
            "Bedrock" => ("bedrock", common::before_bedrock()),
            "snapshots" => ("snapshots", common::before_snapshots()),
            "the box" => ("preferences", command("DROP TABLE preferences;")),
            "web ports" => ("ports", command("DROP TABLE port_sessions")),
            "shared memory" => ("notes", command("DROP TABLE note_versions")),
            other => panic!("no way back from {other:?} is tried"),
        };
        let done = run(&pool, &back).await;
        done.unwrap_or_else(|error| panic!("{name}: {error}"));
        gone.push(migration);
        up_to(&|version, description| has_way_back(version) && !gone.contains(&description)).await;
        let kept = "SELECT (SELECT count(*) FROM backends), (SELECT count(*) FROM systems)";
        let kept = sqlx::query_as::<_, (i64, i64)>(kept);
        assert_eq!(kept.fetch_one(&pool).await.unwrap(), (3, 1), "{name}");
    }
    let left: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 18);

    // And forth again.
    sqlx::migrate!().run(&pool).await.unwrap();
    common::drop_test_db(pool).await;
}

/// It is the first that can be reached only where nothing came after it.
#[tokio::test]
async fn the_way_back_from_settings() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let up_to = async |last: i64| {
        let mut some = sqlx::migrate!();
        let all = some.migrations.iter().filter(|one| one.version <= last);
        some.migrations = all.cloned().collect::<Vec<_>>().into();
        some.run(&pool).await.unwrap();
    };
    up_to(16).await;
    let readme = include_str!("../../README.md");
    let back = readme
        .split('`')
        .find(|code| code.starts_with("DROP TABLE settings;"));
    run(&pool, back.unwrap()).await.unwrap();
    up_to(15).await;
    sqlx::migrate!().run(&pool).await.unwrap();
    common::drop_test_db(pool).await;
}

/// Whatever there was is a Proxmox, and all of it is as before.
#[tokio::test]
async fn platforms_from_before_aws_stay_what_they_are() {
    let pool = common::test_db().await;
    empty(&pool).await;
    let mut before = sqlx::migrate!();
    let all = before.migrations.iter().filter(|one| one.version <= 32);
    before.migrations = all.cloned().collect::<Vec<_>>().into();
    before.run(&pool).await.unwrap();
    // As the version before writes them: without a word on their kind.
    let platform = |name: &str, first: u32| {
        format!(
            "INSERT INTO platforms (id, name, url, ca, sealed, node, pool, storage, bridge,
                 template_vmid, vmid_first, vmid_last, network, image, connect_url, connect_ca,
                 max_running_cores, max_running_memory_mib, max_data_gib, enabled, checked_at,
                 findings, api_reachable)
             VALUES (gen_random_uuid(), '{name}', 'https://192.0.2.30:8006/', 'ca', 'x', 'pve1',
                 'web', 'local-zfs', 'vmbr0', 9000, {first}, {first} + 99,
                 '{{\"addressing\": \"dhcp\"}}', 'image:1', NULL, 'other', 16, 32768, 500, true,
                 now(), '[{{\"level\": \"ok\", \"text\": \"fine\"}}]', false);"
        )
    };
    run(&pool, &platform("Home", 8000)).await.unwrap();
    run(
        &pool,
        "INSERT INTO sizes (id, platform_id, name, cores, memory_mib, data_gib)
             SELECT gen_random_uuid(), id, 'Small', 2, 4096, 30 FROM platforms;
         INSERT INTO users (id, issuer, subject) VALUES (gen_random_uuid(), 'i', 's');
         INSERT INTO systems (id, owner_id, name) SELECT gen_random_uuid(), id, 'box' FROM users;
         INSERT INTO machines (system_id, platform_id, cores, memory_mib, data_gib, image, vmid,
                 os_volume, data_volume, data_ready, wanted, power, template_vmid)
             SELECT s.id, p.id, 2, 4096, 30, 'image:1', 8001, 'os', 'data', true, 'running',
                 'running', 9000
             FROM systems s, platforms p;",
    )
    .await
    .unwrap();
    // Without what is new, which has to be empty.
    let rows = async || -> Vec<serde_json::Value> {
        let all = "SELECT to_jsonb(p) FROM platforms p UNION ALL SELECT to_jsonb(s) FROM sizes s
                   UNION ALL SELECT to_jsonb(m) FROM machines m";
        sqlx::query_scalar(all).fetch_all(&pool).await.unwrap()
    };
    let old = rows().await;
    assert_eq!(old.len(), 3);

    sqlx::migrate!().run(&pool).await.unwrap();
    let mut new = rows().await;
    assert_eq!(new[0]["kind"], "proxmox");
    assert_eq!(new[0]["admins_only"], false);
    for (row, old) in new.iter_mut().zip(&old) {
        let row = row.as_object_mut().unwrap();
        row.retain(|name, value| {
            let is_new = old.get(name).is_none();
            let is_said = ["kind", "admins_only"].contains(&name.as_str());
            assert!(!is_new || is_said || value.is_null(), "{name}: {value}");
            !is_new
        });
    }
    assert_eq!(new, old);
    let platforms = triple_c_web::platforms::list(&pool).await.unwrap();
    let place = platforms[0].clone().on_proxmox().unwrap();
    assert_eq!((place.vmid_first.get(), &*place.pool), (8000, "web"));

    // A row is wholly of one kind.
    let aws = "INSERT INTO platforms (id, kind, name, image, max_running_cores,
                   max_running_memory_mib, region, image_id, subnets, security_group, max_systems,
                   enabled)
               VALUES (gen_random_uuid(), 'aws', 'Cloud', 'image:1', 8, 32768, 'us-west-2',
                   'ami-1234567890abcdef0', '{subnet-1234567890abcdef0}',
                   'sg-1234567890abcdef0', 4, false);";
    run(&pool, aws).await.unwrap();
    for bad in [
        "UPDATE platforms SET node = NULL WHERE kind = 'proxmox'",
        "UPDATE platforms SET sealed = NULL WHERE kind = 'proxmox'",
        "UPDATE platforms SET region = 'us-west-2' WHERE kind = 'proxmox'",
        "UPDATE platforms SET admins_only = true WHERE kind = 'proxmox'",
        "UPDATE platforms SET kind = 'aws' WHERE kind = 'proxmox'",
        "UPDATE platforms SET kind = 'other'",
        "UPDATE platforms SET subnets = NULL WHERE kind = 'aws'",
        "UPDATE platforms SET subnets = '{}' WHERE kind = 'aws'",
        "UPDATE platforms SET node = 'pve1' WHERE kind = 'aws'",
        "UPDATE platforms SET max_systems = 0 WHERE kind = 'aws'",
        "UPDATE machines SET instance_id = 'i-1234567890abcdef0'",
    ] {
        let refused = run(&pool, bad).await.unwrap_err().to_string();
        assert!(refused.contains("check constraint"), "{bad}: {refused}");
    }
    common::drop_test_db(pool).await;
}
