//! Which windows count for whom, as they are saved.

use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::NaiveTime;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::window::{self, Days, Row, Rule, Window, Zone};

#[derive(sqlx::FromRow)]
struct Saved {
    user_id: Option<Uuid>,
    enforced: bool,
    at_start: bool,
    days: i32,
    starts: NaiveTime,
    minutes: i32,
    zone: String,
}

impl Saved {
    fn row(self) -> Result<Row> {
        let days = Days::new(self.days).context("a window has no days")?;
        Ok(Row {
            window: Window {
                days,
                starts: self.starts,
                minutes: self.minutes.try_into().context("a window's length")?,
                zone: Zone::saved(self.zone),
            },
            enforced: self.enforced,
            at_start: self.at_start,
        })
    }
}

/// What counts for each of these people. For nobody anything if there is no window for
/// everybody: that is the switch.
pub async fn of(db: &PgPool, people: &[Uuid]) -> Result<HashMap<Uuid, Rule>> {
    let saved: Vec<Saved> = sqlx::query_as(
        "SELECT user_id, enforced, at_start, days, starts, minutes, zone FROM update_windows
         WHERE oidc_group IS NULL AND (user_id IS NULL OR user_id = ANY($1))",
    )
    .bind(people)
    .fetch_all(db)
    .await
    .context("cannot look up when updates are installed")?;
    let mut everybody = None;
    let mut own = HashMap::new();
    for one in saved {
        match one.user_id {
            Some(user) => drop(own.insert(user, one.row()?)),
            None => everybody = Some(one.row()?),
        }
    }
    let Some(everybody) = everybody else {
        return Ok(HashMap::new());
    };
    let rule = |user: &Uuid| (*user, window::which(&everybody, own.get(user)));
    Ok(people.iter().map(rule).collect())
}

/// What is set for everybody. `None` if nothing is installed by itself.
pub async fn everybody(db: impl PgExecutor<'_>) -> Result<Option<Row>> {
    let saved: Option<Saved> = sqlx::query_as(
        "SELECT user_id, enforced, at_start, days, starts, minutes, zone FROM update_windows
         WHERE oidc_group IS NULL AND user_id IS NULL",
    )
    .fetch_optional(db)
    .await
    .context("cannot look up when updates are installed")?;
    saved.map(Saved::row).transpose()
}

/// Sets when this person's systems are updated. The caller has locked them.
pub async fn save_own(db: impl PgExecutor<'_>, user: Uuid, window: &Window) -> Result<()> {
    sqlx::query(
        "INSERT INTO update_windows (id, user_id, days, starts, minutes, zone)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (user_id) DO UPDATE SET days = excluded.days, starts = excluded.starts,
             minutes = excluded.minutes, zone = excluded.zone",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(window.days.bits())
    .bind(window.starts)
    .bind(i32::from(window.minutes))
    .bind(window.zone.as_str())
    .execute(db)
    .await
    .context("cannot save when somebody's systems are updated")?;
    Ok(())
}

/// From now on the one for everybody counts. Says whether there was one of their own.
pub async fn drop_own(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool> {
    let done = sqlx::query("DELETE FROM update_windows WHERE user_id = $1")
        .bind(user)
        .execute(db)
        .await
        .context("cannot take somebody's window away")?;
    Ok(done.rows_affected() > 0)
}

/// From now on updates are installed by themselves. Those that people chose stay, and count
/// again once this is not enforced any more.
pub async fn save_everybody(
    db: impl PgExecutor<'_>,
    window: &Window,
    enforced: bool,
    at_start: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO update_windows (id, days, starts, minutes, zone, enforced, at_start)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT ((true)) WHERE user_id IS NULL AND oidc_group IS NULL
         DO UPDATE SET days = excluded.days, starts = excluded.starts,
             minutes = excluded.minutes, zone = excluded.zone, enforced = excluded.enforced,
             at_start = excluded.at_start",
    )
    .bind(Uuid::new_v4())
    .bind(window.days.bits())
    .bind(window.starts)
    .bind(i32::from(window.minutes))
    .bind(window.zone.as_str())
    .bind(enforced)
    .bind(at_start)
    .execute(db)
    .await
    .context("cannot save when updates are installed")?;
    Ok(())
}

/// From now on nothing is installed by itself. What people chose stays, and counts again if
/// there is one for everybody again. Says whether there was one.
pub async fn drop_everybody(db: impl PgExecutor<'_>) -> Result<bool> {
    let done =
        sqlx::query("DELETE FROM update_windows WHERE user_id IS NULL AND oidc_group IS NULL")
            .execute(db)
            .await
            .context("cannot take the window for everybody away")?;
    Ok(done.rows_affected() > 0)
}
