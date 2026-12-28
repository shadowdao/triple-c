//! What people may use of voice services, and how much they have this month.
//!
//! **[`begin`] is the only way to a [`Begun`], and nothing is asked of a voice service for a
//! person without one.** It looks at the rule and at what the person has confirmed, and
//! counts, all in one transaction that first locks the person's row: two at once count one
//! after the other.
//!
//! The voice of this installation's own server costs nothing and gets no text elsewhere: it is
//! begun by the rule alone.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::services::{self, Open, Service, Telling};
use super::{own, Rule};
use crate::error::ApiError;

/// Leave to have so many characters spoken, which are counted already, but for [`own`].
pub struct Begun {
    pool: PgPool,
    user: Uuid,
    month: NaiveDate,
    characters: i64,
    /// As it was when they were counted.
    pub open: Open,
}

pub enum No {
    /// Reading aloud is off for them.
    Off,
    /// The rule does not have it, or there is none: which is not said.
    NoSuchService,
    /// The person has not confirmed that they know where their text goes.
    NotTold(Telling),
    UsedUp,
}

/// The one that `user` may use by `rule`, as it is now.
pub async fn usable(db: impl PgExecutor<'_>, rule: &Rule, service: Uuid) -> Result<Option<Open>> {
    match rule.has(service) {
        true if service == own::ID => Ok(Some(Open::own())),
        true => services::open(db, service).await,
        false => Ok(None),
    }
}

pub async fn begin(
    pool: &PgPool,
    user: Uuid,
    service: Uuid,
    characters: usize,
    now: DateTime<Utc>,
) -> Result<Result<Begun, No>> {
    let context = "cannot count what is spoken";
    let mut tx = pool.begin().await.context(context)?;
    lock(&mut tx, user).await?;
    let rule = super::rule_of(&mut *tx, user).await?;
    if !rule.reading {
        return Ok(Err(No::Off));
    }
    let Some(open) = usable(&mut *tx, &rule, service).await? else {
        return Ok(Err(No::NoSuchService));
    };
    let month = month(now);
    let characters = i64::try_from(characters).context(context)?;
    let begun = |open| Begun {
        pool: pool.clone(),
        user,
        month,
        characters,
        open,
    };
    if open.is_own() {
        return Ok(Ok(begun(open)));
    }
    if !confirmed(&mut *tx, user)
        .await?
        .contains(&open.service.told)
    {
        return Ok(Err(No::NotTold(open.service.telling())));
    }
    let used = used(&mut *tx, user, now).await?;
    if rule.speak_characters > 0 && used + characters > i64::from(rule.speak_characters) {
        return Ok(Err(No::UsedUp));
    }
    sqlx::query("DELETE FROM voice_use WHERE month < $1")
        .bind(month)
        .execute(&mut *tx)
        .await
        .context(context)?;
    sqlx::query(
        "INSERT INTO voice_use (user_id, month, service_id, characters, requests)
         VALUES ($1, $2, $3, $4, 1)
         ON CONFLICT (user_id, month, service_id) DO UPDATE
         SET characters = voice_use.characters + $4, requests = voice_use.requests + 1",
    )
    .bind(user)
    .bind(month)
    .bind(service)
    .bind(characters)
    .execute(&mut *tx)
    .await
    .context(context)?;
    tx.commit().await.context(context)?;
    Ok(Ok(begun(open)))
}

/// Others that only refer to the person go on.
async fn lock(tx: &mut Transaction<'_, Postgres>, user: Uuid) -> Result<()> {
    sqlx::query("SELECT FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(user)
        .execute(&mut **tx)
        .await
        .context("cannot lock a user")?;
    Ok(())
}

impl Begun {
    /// Nothing was made of it, so nothing is counted. In the month that it was counted for:
    /// if that is over and gone, in none.
    pub async fn give_back(self) -> Result<()> {
        if self.open.is_own() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE voice_use SET characters = characters - $4, requests = requests - 1
             WHERE user_id = $1 AND month = $2 AND service_id = $3",
        )
        .bind(self.user)
        .bind(self.month)
        .bind(self.open.service.id)
        .bind(self.characters)
        .execute(&self.pool)
        .await
        .context("cannot take back what was counted")?;
        Ok(())
    }
}

fn month(now: DateTime<Utc>) -> NaiveDate {
    let today = now.date_naive();
    today.with_day(1).unwrap_or(today)
}

/// The characters of `user` this month, at all voice services.
pub async fn used(db: impl PgExecutor<'_>, user: Uuid, now: DateTime<Utc>) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT coalesce(sum(characters), 0)::bigint FROM voice_use
         WHERE user_id = $1 AND month = $2",
    )
    .bind(user)
    .bind(month(now))
    .fetch_one(db)
    .await
    .context("cannot look up what a user has had spoken")
}

/// What somebody has used of one voice service, which may be gone.
#[derive(sqlx::FromRow)]
pub struct Used {
    pub user_id: Uuid,
    pub service_id: Uuid,
    pub service: Option<String>,
    pub characters: i64,
    pub requests: i64,
}

/// What everybody has used this month, the most first.
pub async fn of_all(db: impl PgExecutor<'_>, now: DateTime<Utc>) -> Result<Vec<Used>> {
    sqlx::query_as(
        "SELECT u.user_id, u.service_id, s.name AS service, u.characters, u.requests
         FROM voice_use u LEFT JOIN voice_services s ON s.id = u.service_id
         WHERE u.month = $1 AND u.requests > 0
         ORDER BY u.characters DESC, u.user_id, u.service_id",
    )
    .bind(month(now))
    .fetch_all(db)
    .await
    .context("cannot list what was spoken")
}

/// The [`Service::told`] of those that `user` has confirmed.
pub async fn confirmed(db: impl PgExecutor<'_>, user: Uuid) -> Result<BTreeSet<Uuid>> {
    let told: Option<Vec<Uuid>> =
        sqlx::query_scalar("SELECT told FROM preferences WHERE user_id = $1")
            .bind(user)
            .fetch_optional(db)
            .await
            .context("cannot look up what a user has confirmed")?;
    Ok(told.unwrap_or_default().into_iter().collect())
}

/// `user` has read what `told` stands for, and wants it. If it stands for something that is
/// no more, they are told anew.
pub async fn confirm(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    service: Uuid,
    told: Uuid,
) -> Result<std::result::Result<(), Telling>, ApiError> {
    let rule = super::rule_of(&mut **tx, user).await?;
    let open = usable(&mut **tx, &rule, service).await?;
    // Of our own there is nothing to know.
    let open = open.filter(|open| !open.is_own());
    let service: Service = open.ok_or(ApiError::NotFound)?.service;
    if service.told != told {
        return Ok(Err(service.telling()));
    }
    // Those of services that are gone, or are others now, go.
    sqlx::query(
        "INSERT INTO preferences (user_id, told) VALUES ($1, ARRAY[$2])
         ON CONFLICT (user_id) DO UPDATE SET told = ARRAY(
             SELECT told FROM voice_services
             WHERE told = $2 OR told = ANY(preferences.told))",
    )
    .bind(user)
    .bind(told)
    .execute(&mut **tx)
    .await
    .context("cannot save what a user has confirmed")?;
    Ok(Ok(()))
}
