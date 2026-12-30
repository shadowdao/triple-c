use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use triple_c_web::activity::{self, Actor, Entry, Outcome, Target};
use uuid::Uuid;

mod common;

const YEAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);

fn entry(action: &'static str) -> Entry {
    Entry {
        actor: Actor {
            id: None,
            label: "tester".into(),
            address: None,
            token_of: None,
        },
        action,
        target: None,
        result: Outcome::Ok,
        detail: json!({}),
    }
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn entry_rolls_back_with_its_change() {
    let pool = common::test_db().await;

    for commit in [false, true] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO teams (id, name, oidc_group) VALUES ($1, 'ops', 'ops')")
            .bind(Uuid::new_v4())
            .execute(&mut *tx)
            .await
            .unwrap();
        activity::record(&mut tx, entry("team.create"))
            .await
            .unwrap();
        if commit {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
        }
        let expected = i64::from(commit);
        assert_eq!(count(&pool, "teams").await, expected);
        assert_eq!(count(&pool, "activity").await, expected);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn list_returns_what_was_recorded() {
    let pool = common::test_db().await;
    let actor = Uuid::new_v4();
    let target = Uuid::new_v4();

    let mut tx = pool.begin().await.unwrap();
    activity::record(
        &mut tx,
        Entry {
            actor: Actor {
                id: Some(actor),
                label: "Ada".into(),
                address: None,
                token_of: None,
            },
            action: "team.delete",
            target: Some(Target {
                kind: "team",
                id: Some(target),
                label: "ops".into(),
            }),
            result: Outcome::Refused,
            detail: json!({ "secrets": 2 }),
        },
    )
    .await
    .unwrap();
    activity::record(&mut tx, entry("sign_in")).await.unwrap();
    tx.commit().await.unwrap();

    let rows = activity::list(&pool, None, 10).await.unwrap();
    let [bare, full] = &rows[..] else {
        panic!("expected two rows, got {rows:?}");
    };
    assert_eq!(full.actor_id, Some(actor));
    assert_eq!(full.actor_label, "Ada");
    assert_eq!(full.action, "team.delete");
    assert_eq!(full.target_kind.as_deref(), Some("team"));
    assert_eq!(full.target_id, Some(target));
    assert_eq!(full.target_label.as_deref(), Some("ops"));
    assert_eq!(full.result, "refused");
    assert_eq!(full.detail, json!({ "secrets": 2 }));
    assert_eq!(bare.result, "ok");
    assert_eq!(bare.actor_id, None);
    assert_eq!(bare.target_kind, None);
    assert_eq!(bare.target_id, None);
    assert_eq!(bare.target_label, None);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn list_pages_newest_first() {
    let pool = common::test_db().await;
    let mut tx = pool.begin().await.unwrap();
    for _ in 0..250 {
        activity::record(&mut tx, entry("sign_in")).await.unwrap();
    }
    tx.commit().await.unwrap();

    let ids = |rows: Vec<activity::Row>| rows.iter().map(|r| r.id).collect::<Vec<_>>();
    // More than the cap is asked for.
    let first = ids(activity::list(&pool, None, 1000).await.unwrap());
    let second = ids(activity::list(&pool, first.last().copied(), 1000)
        .await
        .unwrap());

    assert_eq!(first.len(), 200);
    assert_eq!(second.len(), 50);
    let all: Vec<i64> = first.into_iter().chain(second).collect();
    assert!(all.windows(2).all(|w| w[0] > w[1]), "{all:?}");
    assert_eq!(activity::list(&pool, None, 3).await.unwrap().len(), 3);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn prune_removes_only_rows_older_than_365_days() {
    let pool = common::test_db().await;
    for (label, age) in [
        ("today", "0 days"),
        ("almost a year", "364 days 23 hours"),
        ("just over a year", "365 days 1 hour"),
        ("old", "900 days"),
    ] {
        sqlx::query(
            "INSERT INTO activity (at, actor_label, action, result, detail)
             VALUES (now() - $1::interval, $2, 'sign_in', 'ok', '{}')",
        )
        .bind(age)
        .bind(label)
        .execute(&pool)
        .await
        .unwrap();
    }

    assert_eq!(activity::prune(&pool, YEAR).await.unwrap(), 2);

    let rows = activity::list(&pool, None, 10).await.unwrap();
    let left: Vec<&str> = rows.iter().map(|r| r.actor_label.as_str()).collect();
    assert_eq!(left, ["almost a year", "today"]);

    common::drop_test_db(pool).await;
}

fn upload(actor: Uuid, system: Uuid, bytes: u64) -> Entry {
    Entry {
        actor: Actor {
            id: Some(actor),
            label: "Ada".into(),
            address: Some("192.0.2.7".parse().unwrap()),
            token_of: None,
        },
        action: "upload_file",
        target: Some(Target {
            kind: "system",
            id: Some(system),
            label: "box".into(),
        }),
        result: Outcome::Ok,
        detail: json!({ "files": 1, "bytes": bytes, "how": "by hand" }),
    }
}

async fn add_up(pool: &PgPool, entry: Entry) {
    let mut tx = pool.begin().await.unwrap();
    activity::add_up(&mut tx, entry).await.unwrap();
    tx.commit().await.unwrap();
}

/// The details in the log, the oldest first.
async fn details(pool: &PgPool) -> Vec<serde_json::Value> {
    let rows = activity::list(pool, None, 200).await.unwrap();
    rows.into_iter().rev().map(|row| row.detail).collect()
}

#[tokio::test]
async fn what_a_person_does_many_times_a_minute_is_one_entry() {
    let pool = common::test_db().await;
    let [ada, box_id] = [Uuid::new_v4(), Uuid::new_v4()];
    let all = (1..=40).map(|bytes| add_up(&pool, upload(ada, box_id, bytes)));
    futures_util::future::join_all(all).await;
    let sum = json!({ "files": 40, "bytes": 820, "how": "by hand" });
    assert_eq!(details(&pool).await, [sum]);

    // Each of these is something else.
    let other = upload(ada, box_id, 1);
    let others = [
        upload(Uuid::new_v4(), box_id, 1),
        upload(ada, Uuid::new_v4(), 1),
        Entry {
            action: "download_file",
            ..upload(ada, box_id, 1)
        },
        Entry {
            result: Outcome::Failed,
            ..upload(ada, box_id, 1)
        },
        Entry {
            actor: Actor {
                address: Some("198.51.100.7".parse().unwrap()),
                ..other.actor.clone()
            },
            ..upload(ada, box_id, 1)
        },
    ];
    for (number, entry) in others.into_iter().enumerate() {
        add_up(&pool, entry).await;
        assert_eq!(details(&pool).await.len(), number + 2);
    }

    // A minute later there is a new one.
    sqlx::query("UPDATE activity SET at = at - interval '61 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    add_up(&pool, other).await;
    let last = json!({ "files": 1, "bytes": 1, "how": "by hand" });
    assert_eq!(details(&pool).await[6..], [last]);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_new_address_for_each_time_does_not_fill_the_log() {
    let pool = common::test_db().await;
    let [ada, box_id] = [Uuid::new_v4(), Uuid::new_v4()];
    for number in 1..=20 {
        let mut entry = upload(ada, box_id, 1);
        entry.actor.address = Some([192, 0, 2, number].into());
        add_up(&pool, entry).await;
    }
    let details = details(&pool).await;
    assert_eq!(details.len(), 4);
    let files = details.iter().map(|one| one["files"].as_u64().unwrap());
    assert_eq!(files.sum::<u64>(), 20);
    common::drop_test_db(pool).await;
}

/// The constraint a statement broke, or `None` if it was accepted.
async fn broken_constraint(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> Option<String> {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    let error = query.execute(pool).await.err()?;
    let database = error.as_database_error().expect("a database error");
    Some(database.constraint().unwrap_or_default().to_string())
}

#[tokio::test]
async fn scope_columns_are_enforced() {
    let pool = common::test_db().await;
    let (team, user) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO teams (id, name, oidc_group) VALUES ($1, 'ops', 'ops')")
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, issuer, subject) VALUES ($1, 'https://id', 'ada')")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();

    macro_rules! secret {
        ($scope:literal, $team:literal, $user:literal) => {
            concat!(
                "INSERT INTO secrets (id, scope, team_id, user_id, kind, name, sealed) VALUES (",
                "gen_random_uuid(), '",
                $scope,
                "', ",
                $team,
                ", ",
                $user,
                ", 'env', 'token', '\\x01')"
            )
        };
    }

    let owner = Some("secrets_scope_owner".to_string());
    let refused: [(&str, &[Uuid]); 6] = [
        (secret!("team", "NULL", "NULL"), &[]),
        (secret!("user", "NULL", "NULL"), &[]),
        (secret!("global", "$1", "NULL"), &[team]),
        (secret!("global", "NULL", "$1"), &[user]),
        (secret!("team", "$1", "$2"), &[team, user]),
        (secret!("user", "$1", "$2"), &[team, user]),
    ];
    for (sql, ids) in refused {
        assert_eq!(broken_constraint(&pool, sql, ids).await, owner, "{sql}");
    }

    // One of each scope is accepted, and a second of the same name is not.
    let accepted: [(&str, &[Uuid]); 3] = [
        (secret!("global", "NULL", "NULL"), &[]),
        (secret!("team", "$1", "NULL"), &[team]),
        (secret!("user", "NULL", "$1"), &[user]),
    ];
    for (sql, ids) in accepted {
        assert_eq!(broken_constraint(&pool, sql, ids).await, None, "{sql}");
        assert_eq!(
            broken_constraint(&pool, sql, ids).await,
            Some("secrets_name_per_owner".to_string()),
            "{sql}"
        );
    }

    common::drop_test_db(pool).await;
}
