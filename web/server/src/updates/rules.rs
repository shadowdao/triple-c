//! Which windows count for whom, as they are saved.

use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::NaiveTime;
use sqlx::PgPool;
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

/// What counts for each of these people.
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
    let everybody = everybody.context("there is no window for everybody")?;
    let rule = |user: &Uuid| (*user, window::which(&everybody, own.get(user)));
    Ok(people.iter().map(rule).collect())
}
