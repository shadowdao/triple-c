//! Voice services: whoever turns text into sound for this installation, as an admin has set
//! it up, with a key. All of them are for everybody whose rule allows them.
//!
//! **A key goes only to the hosts of the kind and region it was entered for.** It is sealed
//! together with both, and no request says a host.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::backends;
use crate::crypto::Sealer;
use crate::error::ApiError;

/// The most there can be: a list is asked of each.
const MOST: i64 = 20;

/// Amazon Polly is to be the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Kind {
    Elevenlabs,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Elevenlabs => "elevenlabs",
        }
    }

    /// The host of a region, or `None` if it has none of that name.
    pub fn host(self, region: &str) -> Option<&'static str> {
        match (self, region) {
            (Kind::Elevenlabs, "global") => Some("api.elevenlabs.io"),
            // Only for whoever has a plan for enterprises.
            (Kind::Elevenlabs, "eu") => Some("api.eu.residency.elevenlabs.io"),
            (Kind::Elevenlabs, "in") => Some("api.in.residency.elevenlabs.io"),
            (Kind::Elevenlabs, "sg") => Some("api.sg.residency.elevenlabs.io"),
            _ => None,
        }
    }
}

/// What a request says about one, checked, but for its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fields {
    pub kind: Kind,
    pub name: String,
    pub region: String,
    pub model: String,
    pub no_logging: bool,
}

impl Fields {
    /// `name` has been checked, but for what nobody sees.
    pub fn check(&self) -> Result<(), ApiError> {
        if self.name.contains(backends::is_unseen) {
            return invalid("name must not have invisible characters");
        }
        if self.kind.host(&self.region).is_none() {
            return invalid("region is not one of this kind");
        }
        backends::check_model("model", &self.model)
    }
}

fn invalid<T>(message: &str) -> Result<T, ApiError> {
    Err(ApiError::Invalid(message.into()))
}

/// One without its key.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Service {
    pub id: Uuid,
    pub kind: Kind,
    pub name: String,
    pub region: String,
    pub model: String,
    pub no_logging: bool,
    /// Another one after each change, also of the key.
    pub version: i32,
    /// Another one after a change of what people were told: where their text goes, also by
    /// another key, and that it may be kept there.
    pub told: Uuid,
}

macro_rules! columns {
    () => {
        "id, kind, name, region, model, no_logging, version, told"
    };
}

impl Service {
    pub fn fields(&self) -> Fields {
        Fields {
            kind: self.kind,
            name: self.name.clone(),
            region: self.region.clone(),
            model: self.model.clone(),
            no_logging: self.no_logging,
        }
    }

    /// What a person has to know before anything of theirs goes there.
    pub fn telling(&self) -> Telling {
        Telling {
            service: self.id,
            name: self.name.clone(),
            kind: self.kind,
            region: self.region.clone(),
            may_keep: !self.no_logging,
            told: self.told,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Telling {
    pub service: Uuid,
    pub name: String,
    pub kind: Kind,
    pub region: String,
    /// Whether it may keep the text and the sound.
    pub may_keep: bool,
    /// What the person says that they have read.
    pub told: Uuid,
}

/// One with its key, to ask it for something. It has no `Debug`.
#[derive(Clone, sqlx::FromRow)]
pub struct Open {
    #[sqlx(flatten)]
    pub service: Service,
    sealed: Vec<u8>,
}

impl Open {
    /// An error names the service by its id alone.
    pub fn key(&self, sealer: &Sealer) -> Result<Zeroizing<String>> {
        let Service {
            id, kind, region, ..
        } = &self.service;
        let opened = sealer.open(&context(*id, *kind, region), &self.sealed);
        let mut opened = opened.with_context(|| format!("cannot open voice service {id}"))?;
        // Without what it says, which can quote the key.
        String::from_utf8(std::mem::take(&mut *opened))
            .map(Zeroizing::new)
            .map_err(|_| anyhow::anyhow!("the key of voice service {id} is no text"))
    }
}

/// What a key is sealed for.
fn context(id: Uuid, kind: Kind, region: &str) -> String {
    format!("voice_service:{id}:{}:{region}", kind.as_str())
}

/// All of them, by name.
pub async fn list(db: impl PgExecutor<'_>) -> Result<Vec<Service>> {
    sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM voice_services ORDER BY name, id"
    ))
    .fetch_all(db)
    .await
    .context("cannot list voice services")
}

/// One as it is at this moment, with its key.
pub async fn open(db: impl PgExecutor<'_>, id: Uuid) -> Result<Option<Open>> {
    sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", sealed FROM voice_services WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .context("cannot look up a voice service")
}

/// One that is to be changed, whose row stays locked until `tx` ends.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Service, ApiError> {
    let found: Option<Service> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM voice_services WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a voice service")?;
    found.ok_or(ApiError::NotFound)
}

pub async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    fields: &Fields,
    key: &str,
) -> Result<Service, ApiError> {
    backends::check_key(key)?;
    // Until `tx` ends nobody else adds one.
    sqlx::query("LOCK TABLE voice_services IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock the voice services")?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM voice_services")
        .fetch_one(&mut **tx)
        .await
        .context("cannot count voice services")?;
    if count >= MOST {
        return Err(ApiError::Conflict(format!(
            "there are already {MOST} voice services, the most there can be; delete one first"
        )));
    }
    let id = Uuid::new_v4();
    sqlx::query_as(concat!(
        "INSERT INTO voice_services (id, kind, name, region, model, no_logging, sealed, told)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.region)
    .bind(&fields.model)
    .bind(fields.no_logging)
    .bind(sealer.seal(&context(id, fields.kind, &fields.region), key.as_bytes()))
    .bind(Uuid::new_v4())
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot create a voice service"))
}

/// Changes the one that [`find_for_update`] found. Without a key it keeps the one it has,
/// but not for another host.
pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    old: &Service,
    fields: &Fields,
    key: Option<&str>,
) -> Result<(), ApiError> {
    let is_elsewhere = (fields.kind, &fields.region) != (old.kind, &old.region);
    match key {
        Some(key) => backends::check_key(key)?,
        None if is_elsewhere => {
            return Err(ApiError::Conflict(
                "the kind or region is another one, so the key must be entered again".into(),
            ))
        }
        None => {}
    }
    // Another key can be of another account, whose owner gets the texts then. Nobody has to
    // be told again that less is kept.
    let is_news = is_elsewhere || key.is_some() || (old.no_logging && !fields.no_logging);
    let context = context(old.id, fields.kind, &fields.region);
    sqlx::query(
        "UPDATE voice_services SET kind = $2, name = $3, region = $4, model = $5,
             no_logging = $6, sealed = coalesce($7, sealed), told = $8, version = version + 1
         WHERE id = $1",
    )
    .bind(old.id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.region)
    .bind(&fields.model)
    .bind(fields.no_logging)
    .bind(key.map(|key| sealer.seal(&context, key.as_bytes())))
    .bind(if is_news { Uuid::new_v4() } else { old.told })
    .execute(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot change a voice service"))?;
    Ok(())
}

/// What was used of it still counts for its people this month.
pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM voice_services WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot delete a voice service")?;
    Ok(())
}

fn refused(error: sqlx::Error, context: &'static str) -> ApiError {
    let constraint = error.as_database_error().and_then(|e| e.constraint());
    match constraint {
        Some("voice_services_name") => {
            ApiError::Conflict("there is already a voice service with this name".into())
        }
        _ => anyhow::Error::new(error).context(context).into(),
    }
}
