//! A machine that only waits for its set-up terminal can be stopped, deleted
//! and forgotten at once. The set-up ends then, and changes nothing more.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::jobs::JobTiming;
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::Site;
use common::jobs::{ended, quick};
use common::machine::soon;
use common::managed::*;
use common::proxmox::{FIRST, POOL};
use common::{process_id, wait_for_blocked, Reply};

async fn run(site: &Site, sql: &str) {
    let sql = sqlx::AssertSqlSafe(sql.to_owned());
    sqlx::query(sql).execute(site.pool()).await.unwrap();
}

async fn count(site: &Site, what: &str) -> i64 {
    let sql = sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {what}"));
    sqlx::query_scalar(sql)
        .fetch_one(site.pool())
        .await
        .unwrap()
}

/// What starts the set-up terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// The last step of making the system.
    Creation,
    /// Its owner asked for it again.
    Owner,
}

impl By {
    /// The kind of the job, and the entry at its end.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            By::Creation => ("create", "create_finished"),
            By::Owner => ("setup", "set_up_finished"),
        }
    }

    /// Ann's running system "box", for which nobody has begun this yet.
    async fn waits(self) -> (Site, SystemId) {
        let site = Site::new().await;
        let system = site.created("box").await;
        run(&site, "UPDATE systems SET setup_script = 'make'").await;
        match self {
            By::Creation => {
                run(
                    &site,
                    "UPDATE jobs SET state = 'waiting', step = 'set_up', finished_at = NULL",
                )
                .await;
                run(
                    &site,
                    "DELETE FROM activity WHERE action = 'create_finished'",
                )
                .await;
            }
            By::Owner => {
                let path = format!("/api/systems/{}/setup/run", system.0);
                let reply = post(&site.setup.ann().await, &path).await;
                assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
            }
        }
        (site, system)
    }

    async fn job(self, site: &Site) -> Value {
        sqlx::query_scalar("SELECT to_jsonb(jobs) FROM jobs WHERE kind = $1")
            .bind(self.names().0)
            .fetch_one(site.pool())
            .await
            .unwrap()
    }

    /// The job is done, with one entry that says so, and is nobody's.
    async fn assert_ended(self, site: &Site, case: &str) -> Value {
        let job = self.job(site).await;
        assert_eq!(job["state"], "done", "{case}");
        for key in ["lease", "lease_until", "error"] {
            assert_eq!(job[key], Value::Null, "{case}: {key}");
        }
        let entries: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT result, actor_label, target_label FROM activity WHERE action = $1",
        )
        .bind(self.names().1)
        .fetch_all(site.pool())
        .await
        .unwrap();
        let entry = ("ok".into(), "ann@example.com".into(), "box".into());
        assert_eq!(entries, [entry], "{case}");
        job
    }
}

/// The commands with this word that the machine was asked to run.
fn asked_for(site: &Site, word: &str) -> usize {
    let tmux = site.setup.fake.tmux();
    let has_it = |(_, command): &&(String, Vec<String>)| command.iter().any(|of| of == word);
    tmux.commands.iter().filter(has_it).count()
}

/// The worker hears of it in the middle of a try, before it sends the tokens
/// or starts the terminal.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_and_a_deletion_go_ahead_of_a_set_up_that_runs() {
    for by in [By::Creation, By::Owner] {
        for does in [Does::Stop, Does::Delete] {
            for (before, git) in [("the tokens", 0), ("the terminal", 1)] {
                let case = format!("{by:?} {does:?} {before}");
                let (site, system) = by.waits().await;
                site.setup.fake.tmux().commands.clear();
                let (mut is_asked, mut go_on) = site.setup.fake.hold();
                // One job at a time: the next begins once this try is over.
                let worker = site.worker_with(JobTiming {
                    at_once: 1,
                    ..quick()
                });
                soon(is_asked).await.unwrap();
                if before == "the terminal" {
                    let next = site.setup.fake.hold();
                    go_on.send(()).unwrap();
                    (is_asked, go_on) = next;
                    soon(is_asked).await.unwrap();
                }
                assert_ne!(by.job(&site).await["lease"], Value::Null, "{case}");

                asks(&site, does, system).await;
                let job = by.assert_ended(&site, &case).await;
                // Its connection may be gone.
                let _ = go_on.send(());
                assert_eq!(ended(site.pool(), system).await, done(), "{case}");
                // Time to do what it must not.
                tokio::time::sleep(Duration::from_millis(100)).await;
                worker.stop().await;

                assert_eq!(asked_for(&site, "triple-c-git"), git, "{case}");
                assert_eq!(asked_for(&site, "new-session"), 0, "{case}");
                let entries = "activity WHERE action = 'create_terminal'";
                assert_eq!(count(&site, entries).await, 0, "{case}");
                let mut now = by.assert_ended(&site, &case).await;
                now["system_id"] = job["system_id"].clone();
                assert_eq!(now, job, "{case}");
                match does {
                    Does::Delete => assert_deleted(&site, system, &case).await,
                    _ => {
                        let last = "systems WHERE setup_last IS NOT NULL";
                        assert_eq!(count(&site, last).await, 0, "{case}");
                        assert!(!site.proxmox.is_running(FIRST), "{case}");
                        assert_eq!(site.shown(system).await["state"], "stopped", "{case}");
                    }
                }
                site.finish().await;
            }
        }
    }
}

/// Nobody runs it, since its system does not answer.
#[tokio::test]
async fn an_admin_and_the_service_go_ahead_too() {
    for by in [By::Creation, By::Owner] {
        for how in ["stop", "delete", "block"] {
            let case = format!("{by:?} {how}");
            let (site, system) = by.waits().await;
            // Of its last try.
            let error = "UPDATE jobs SET error = 'marker' WHERE state = 'waiting'";
            run(&site, error).await;
            let path = format!("/api/admin/systems/{}", system.0);
            let reply = match how {
                "stop" => post(&site.admin, &format!("{path}/stop")).await,
                "delete" => delete(&site.admin, &path, "box").await,
                _ => {
                    let path = format!("/api/users/{}/blocked", site.setup.ann);
                    let body = Some(json!({ "blocked": true }));
                    let reply = site.admin.send(Method::PUT, &path, body).await;
                    reconcile::once(site.state()).await;
                    reply
                }
            };
            assert!(reply.status.is_success(), "{case}: {}", reply.text());
            by.assert_ended(&site, &case).await;
            let kind = if how == "delete" { "delete" } else { "stop" };
            let next = format!("jobs WHERE state = 'waiting' AND kind = '{kind}'");
            assert_eq!(count(&site, &next).await, 1, "{case}");
            site.finish().await;
        }
    }
}

/// Before the last step the machine is not ready yet.
#[tokio::test]
async fn a_creation_that_is_not_that_far_is_not_ended() {
    let site = Site::new().await;
    let system = site.created("box").await;
    run(
        &site,
        "UPDATE jobs SET state = 'waiting', step = 'verify', finished_at = NULL",
    )
    .await;
    let before = By::Creation.job(&site).await;
    let ann = site.setup.ann().await;
    for does in [Does::Stop, Does::Delete] {
        let reply = does.ask(&ann, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{does:?}");
    }
    assert_eq!(By::Creation.job(&site).await, before);
    site.finish().await;
}

/// What is read of the job may be old by the time it is to be ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_goes_on_at_that_moment_is_not_ended() {
    for (change, status) in [
        (
            "state = 'done', finished_at = now(), error = 'marker'",
            StatusCode::ACCEPTED,
        ),
        ("step = 'verify'", StatusCode::CONFLICT),
    ] {
        let (site, system) = By::Creation.waits().await;
        let mut tx = site.pool().begin().await.unwrap();
        let sql = format!("UPDATE jobs SET {change} WHERE kind = 'create'");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .unwrap();
        let holder = process_id(&mut tx).await;
        let ann = site.setup.ann().await;
        let asks = tokio::spawn(async move { Does::Stop.ask(&ann, system).await });
        wait_for_blocked(site.pool(), holder, 1).await;
        tx.commit().await.unwrap();
        let reply: Reply = soon(asks).await.unwrap();
        assert_eq!(reply.status, status, "{change}: {}", reply.text());
        let entries = "activity WHERE action = 'create_finished'";
        assert_eq!(count(&site, entries).await, 0, "{change}");
        let job = By::Creation.job(&site).await;
        assert_eq!(job["state"] == "done", status == StatusCode::ACCEPTED);
        assert_eq!(job["error"] == "marker", status == StatusCode::ACCEPTED);
        site.finish().await;
    }
}

/// Its owner enrolled the machine again after the deletion had failed.
#[tokio::test]
async fn a_set_up_does_not_keep_a_system_from_being_forgotten() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let forget = async || {
        let path = format!("/api/admin/systems/{}/forget", system.0);
        let body = Some(json!({ "name": "box" }));
        site.admin.send(Method::POST, &path, body).await
    };
    // It is ready, so it can only be deleted.
    let to_set_up = "UPDATE jobs SET state = 'waiting', step = 'set_up', finished_at = NULL";
    run(&site, to_set_up).await;
    assert_eq!(forget().await.status, StatusCode::CONFLICT);
    assert_eq!(By::Creation.job(&site).await["state"], "waiting");

    site.proxmox.move_to_pool(FIRST, None);
    assert_eq!(does(&site, Does::Delete, system).await.0, "failed");
    site.proxmox.move_to_pool(FIRST, Some(POOL));
    let waiting = "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
                   VALUES (gen_random_uuid(), (SELECT id FROM systems), 'box', 'setup', '{}',
                           'ann@example.com')";
    run(&site, waiting).await;
    let reply = forget().await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    By::Owner.assert_ended(&site, "forgotten").await;
    assert!(!is_there(&site, system).await);
    site.finish().await;
}
