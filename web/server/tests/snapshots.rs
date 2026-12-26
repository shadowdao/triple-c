//! Snapshots of a system: the rows.

use sqlx::PgPool;
use triple_c_web::snapshots::{self, SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::add_user;
use common::enrol::add_system;

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(sql).bind(id).execute(pool).await?;
    Ok(done.rows_affected())
}

#[tokio::test]
async fn a_systems_snapshots_are_listed_the_newest_first() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let (box_, other) = (
        add_system(&pool, ann, "box").await,
        add_system(&pool, ann, "other").await,
    );
    assert_eq!(snapshots::list(&pool, box_).await.unwrap(), []);
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 0);
    let add = async |number: u128, system: SystemId, label: Option<&str>, minutes: i32| {
        let id = Uuid::from_u128(number);
        sqlx::query(
            "INSERT INTO snapshots (id, system_id, label, created_at)
             VALUES ($1, $2, $3, now() - make_interval(mins => $4))",
        )
        .bind(id)
        .bind(system)
        .bind(label)
        .bind(minutes)
        .execute(&pool)
        .await
        .unwrap();
    };
    add(1, box_, Some("before the upgrade"), 5).await;
    add(2, box_, None, 9).await;
    add(3, box_, None, 1).await;
    add(4, other, None, 0).await;
    let ready = "UPDATE snapshots SET state = 'ready' WHERE id = $1";
    run(&pool, ready, Uuid::from_u128(1)).await.unwrap();

    let listed = snapshots::list(&pool, box_).await.unwrap();

    let ids: Vec<SnapshotId> = listed.iter().map(|one| one.id).collect();
    assert_eq!(ids, [3, 1, 2].map(|id| SnapshotId(Uuid::from_u128(id))));
    // Also those that are not complete.
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 3);
    assert_eq!(listed[0].state, SnapshotState::Taking);
    let named = &listed[1];
    assert_eq!(named.state, SnapshotState::Ready);
    assert_eq!(named.system, box_);
    assert_eq!(named.label.as_deref(), Some("before the upgrade"));
    // Only its owner sees the name.
    let shown = format!("{named:?} {named:#?}");
    assert!(
        shown.contains("Ready") && !shown.contains("upgrade"),
        "{shown}"
    );

    // With the system they go, and only its own.
    let delete = "DELETE FROM systems WHERE id = $1";
    assert_eq!(run(&pool, delete, box_.0).await.unwrap(), 1);
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 0);
    assert_eq!(snapshots::count(&pool, other).await.unwrap(), 1);
    common::drop_test_db(pool).await;
}

/// `force` is allowed for a row that was never complete, so no complete one may be that.
#[tokio::test]
async fn a_complete_snapshot_is_never_one_that_was_not() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let id = system.0;
    let add = "INSERT INTO snapshots (id, system_id) SELECT id, id FROM systems WHERE id = $1";
    run(&pool, add, id).await.unwrap();
    let one = async || snapshots::list(&pool, system).await.unwrap().remove(0);
    assert!(!one().await.never_complete);

    let ready = "UPDATE snapshots SET state = 'ready' WHERE id = $1";
    let never = "UPDATE snapshots SET never_complete = true WHERE id = $1";
    run(&pool, ready, id).await.unwrap();
    assert!(run(&pool, never, id).await.is_err());
    let broken = "UPDATE snapshots SET state = 'broken' WHERE id = $1";
    run(&pool, broken, id).await.unwrap();
    run(&pool, never, id).await.unwrap();
    assert!(one().await.never_complete);
    assert_eq!(one().await.state, SnapshotState::Broken);
    assert!(run(&pool, ready, id).await.is_err());
    let unknown = "UPDATE snapshots SET state = 'something' WHERE id = $1";
    assert!(run(&pool, unknown, id).await.is_err());
    common::drop_test_db(pool).await;
}
