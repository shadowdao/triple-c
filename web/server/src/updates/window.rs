//! When updates are installed.
//!
//! PostgreSQL calculates with its own table of time zones, so there is none here.

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use sqlx::PgPool;

/// How long somebody who works can put an update off.
const PUT_OFF: TimeDelta = TimeDelta::days(7);
/// How long a turn is that nobody has chosen.
const LAST_TURN: TimeDelta = TimeDelta::hours(2);

/// At least one day of the week. Monday is 1, Tuesday 2, Wednesday 4, and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Days(i32);

impl Days {
    pub fn new(days: i32) -> Option<Days> {
        (1..=127).contains(&days).then_some(Days(days))
    }

    /// Of numbers from 1, which is Monday, to 7.
    pub fn of_week(days: &[u8]) -> Option<Days> {
        let bits = days.iter().try_fold(0, |bits, day| match day {
            1..=7 => Some(bits | 1 << (day - 1)),
            _ => None,
        });
        Days::new(bits?)
    }

    /// The same numbers, in order.
    pub fn week(self) -> Vec<u8> {
        (1..=7).filter(|day| self.0 >> (day - 1) & 1 == 1).collect()
    }

    pub(super) fn bits(self) -> i32 {
        self.0
    }
}

/// A time zone that the database knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone(String);

impl Zone {
    /// `None` if there is no such place. The database would also calculate with `UTC+5` or
    /// `Etc/GMT+5`, which are five hours west, and with abbreviations, whose clock never changes.
    pub async fn known(db: &PgPool, name: &str) -> Result<Option<Zone>> {
        if name.contains('\0') {
            return Ok(None);
        }
        let is_known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_timezone_names WHERE name = $1)
                AND ($1 = 'UTC' OR $1 ~ '^[A-Z][A-Za-z]+/' AND $1 NOT LIKE 'Etc/%')",
        )
        .bind(name)
        .fetch_one(db)
        .await
        .context("cannot look for a time zone")?;
        Ok(is_known.then(|| Zone(name.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// One that was [`Self::known`] when it was saved.
    pub(super) fn saved(name: String) -> Zone {
        Zone(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub days: Days,
    /// By the clock on the wall in `zone`.
    pub starts: NaiveTime,
    /// Real time, also in a night in which the clock changes.
    pub minutes: u16,
    pub zone: Zone,
}

/// What somebody has set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub window: Window,
    /// People cannot choose their own.
    pub enforced: bool,
    /// Whether a system is updated before somebody gets in after a start. Only that of
    /// everybody counts.
    pub at_start: bool,
}

/// Whose rule it is that counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum From {
    Enforced,
    Own,
    Everybody,
}

/// What counts for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub windows: Vec<Window>,
    pub at_start: bool,
    pub from: From,
}

pub fn which(everybody: &Row, own: Option<&Row>) -> Rule {
    let (row, from) = match own {
        _ if everybody.enforced => (everybody, From::Enforced),
        Some(own) => (own, From::Own),
        None => (everybody, From::Everybody),
    };
    Rule {
        windows: vec![row.window.clone()],
        // People choose the time, and not whether.
        at_start: everybody.at_start,
        from,
    }
}

/// One time that a window is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct Turn {
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
}

impl Turn {
    /// As it is saved.
    pub fn of(from: Option<DateTime<Utc>>, until: Option<DateTime<Utc>>) -> Option<Turn> {
        Some(Turn {
            starts_at: from?,
            ends_at: until?,
        })
    }
}

/// The turns that are not over at `from` and begin before `until`, the first one first.
///
/// There is one for each day, and it belongs to the day on which it begins. A time that
/// the clock leaves out becomes the one after the jump, and of one that comes twice it is
/// the second.
pub async fn turns(
    db: &PgPool,
    windows: &[Window],
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<Turn>> {
    let days: Vec<i32> = windows.iter().map(|window| window.days.0).collect();
    let starts: Vec<NaiveTime> = windows.iter().map(|window| window.starts).collect();
    let minutes: Vec<i32> = windows.iter().map(|window| window.minutes.into()).collect();
    let zones: Vec<&str> = windows
        .iter()
        .map(|window| window.zone.0.as_str())
        .collect();
    // DISTINCT: where a whole day is left out, its turn is that of the next one.
    sqlx::query_as(
        "SELECT DISTINCT starts_at, starts_at + length AS ends_at
         FROM unnest($1::int[], $2::time[], $3::int[], $4::text[])
                  AS w (days, starts, minutes, zone)
         CROSS JOIN LATERAL (SELECT minutes * interval '1 minute' AS length) AS l
         CROSS JOIN LATERAL (
             SELECT (($5 - length) AT TIME ZONE zone)::date - 1 AS first,
                    ($6 AT TIME ZONE zone)::date AS last
         ) AS b
         CROSS JOIN LATERAL generate_series(0, last - first) AS n
         CROSS JOIN LATERAL (
             SELECT first + n AS day, (first + n + starts) AT TIME ZONE zone AS starts_at
         ) AS d
         WHERE days >> (extract(isodow FROM day)::int - 1) & 1 = 1
           AND starts_at + length > $5
           AND starts_at < $6
         ORDER BY starts_at, ends_at",
    )
    .bind(days)
    .bind(starts)
    .bind(minutes)
    .bind(zones)
    .bind(from)
    .bind(until)
    .fetch_all(db)
    .await
    .context("cannot calculate the turns of a window")
}

/// The turn that is used whatever runs: the last that begins within seven days after it was
/// put off for the first time, and never the one in which it is put off.
///
/// There may be none left in that time. In days that an admin has enforced it is then the
/// next turn, whenever that is: only the admin can move it. Otherwise it is the end of the
/// seven days itself, and then the same hour of each day, since people can move their
/// window. It is an hour that they had chosen: they were put off in it.
///
/// It never begins before `not_before`.
pub async fn last_turn(
    db: &PgPool,
    rule: &Rule,
    put_off_since: DateTime<Utc>,
    now: DateTime<Utc>,
    not_before: Option<DateTime<Utc>>,
) -> Result<Turn> {
    let is_late_enough = |turn: &Turn| not_before.is_none_or(|at| turn.starts_at >= at);
    let latest = put_off_since + PUT_OFF;
    // Each window has a turn in a week, and one may be over soon.
    let until = latest.max(now) + TimeDelta::days(9);
    let mut turns = turns(db, &rule.windows, now, until).await?;
    turns.retain(|turn| turn.starts_at > put_off_since && is_late_enough(turn));
    if let Some(turn) = turns.iter().rfind(|turn| turn.starts_at <= latest) {
        return Ok(*turn);
    }
    if rule.from == From::Enforced {
        return turns.first().copied().context("a window without a turn");
    }
    // The first of these hours that is not over, and not too early.
    let days_until = |over: TimeDelta| match over < TimeDelta::zero() {
        true => 0,
        false => over.num_days() + 1,
    };
    let days = days_until(now - (latest + LAST_TURN));
    let mut starts_at = latest + TimeDelta::days(days);
    if let Some(at) = not_before.filter(|at| *at > starts_at) {
        let days = days_until(at - starts_at - TimeDelta::microseconds(1));
        starts_at += TimeDelta::days(days);
    }
    Ok(Turn {
        starts_at,
        ends_at: starts_at + LAST_TURN,
    })
}
