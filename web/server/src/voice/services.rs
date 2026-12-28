//! Voice services: whoever turns text into sound for this installation, as an admin has set
//! it up, with a key or a role at AWS. All of them are for everybody whose rule allows them.
//!
//! **A key goes only to the hosts of the kind and region it was entered for.** It is sealed
//! together with both, and no request says a host. One of AWS is good in all regions of its
//! partition, and goes to none of them: requests are signed with it.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::own;
use crate::aws::{AccessKey, Region, RoleArn, Signs};
use crate::backends::{self, KeyChange};
use crate::crypto::Sealer;
use crate::error::ApiError;

/// The most there can be: a list is asked of each.
pub(crate) const MOST: usize = 20;

/// The engines of Amazon Polly that can be chosen, as it calls them.
const ENGINES: [&str; 2] = ["neural", "generative"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Kind {
    Elevenlabs,
    /// Of Amazon Web Services.
    Polly,
    /// That of this installation, which is in no database: see [`own`].
    Own,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Elevenlabs => "elevenlabs",
            Kind::Polly => "polly",
            Kind::Own => "own",
        }
    }

    /// The host of a region, or `None` if it has none of that name.
    pub fn host(self, region: &str) -> Option<String> {
        let host = match (self, region) {
            (Kind::Polly, _) => return Region::parse(region).map(|region| region.polly_host()),
            (Kind::Elevenlabs, "global") => "api.elevenlabs.io",
            // Only for whoever has a plan for enterprises.
            (Kind::Elevenlabs, "eu") => "api.eu.residency.elevenlabs.io",
            (Kind::Elevenlabs, "in") => "api.in.residency.elevenlabs.io",
            (Kind::Elevenlabs, "sg") => "api.sg.residency.elevenlabs.io",
            (Kind::Elevenlabs, _) => return None,
            // It is where the environment says. So no request can make one.
            (Kind::Own, _) => return None,
        };
        Some(host.into())
    }

    /// Where a key is good.
    fn place(self, region: &str) -> &str {
        match (self, Region::parse(region)) {
            (Kind::Polly, Some(region)) => region.partition().as_str(),
            _ => region,
        }
    }

    fn check_key(self, key: &str) -> Result<(), ApiError> {
        backends::check_key(key)?;
        match self {
            Kind::Elevenlabs | Kind::Own => Ok(()),
            Kind::Polly => backends::check_access_key(key),
        }
    }
}

/// What a request says about one, checked, but for its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fields {
    pub kind: Kind,
    pub name: String,
    pub region: String,
    /// Of ElevenLabs, or the engine of Polly.
    pub model: String,
    pub no_logging: bool,
    /// At AWS.
    pub role_arn: Option<String>,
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
        match self.kind {
            Kind::Elevenlabs if self.role_arn.is_some() => {
                return invalid("role_arn is only for Amazon Polly")
            }
            Kind::Elevenlabs => return backends::check_model("model", &self.model),
            Kind::Polly | Kind::Own => {}
        }
        if !ENGINES.contains(&&*self.model) {
            return invalid("model must be neural or generative, the engines of Amazon Polly");
        }
        // No request can say so: it is a policy of the organization at AWS.
        if self.no_logging {
            return invalid("no_logging is only for ElevenLabs");
        }
        let role = self.role_arn.as_ref();
        if !role.is_none_or(|role| role_in(&self.region, role).is_some()) {
            return invalid(
                "role_arn must be the ARN of a role in the AWS of the region, such as \
                 arn:aws:iam::123456789012:role/voices",
            );
        }
        Ok(())
    }

    fn need_key(&self, has_key: bool) -> Result<(), ApiError> {
        match self.kind {
            _ if has_key => Ok(()),
            Kind::Elevenlabs | Kind::Own => invalid("key is required"),
            Kind::Polly if self.role_arn.is_none() => {
                invalid("key or role_arn is required for Amazon Polly")
            }
            Kind::Polly => Ok(()),
        }
    }
}

fn role_in(region: &str, role: &str) -> Option<RoleArn> {
    RoleArn::parse(role, Region::parse(region)?.partition())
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
    pub role_arn: Option<String>,
    pub has_key: bool,
    /// Another one after each change, also of the key.
    pub version: i32,
    /// Another one after a change of what people were told: where their text goes, also by
    /// another key, and that it may be kept there.
    pub told: Uuid,
}

macro_rules! columns {
    () => {
        "id, kind, name, region, model, no_logging, role_arn, sealed IS NOT NULL AS has_key,
         version, told"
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
            role_arn: self.role_arn.clone(),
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

/// With what a service is asked. It has no `Debug`.
pub enum Means {
    /// The key itself.
    Key(Zeroizing<String>),
    /// Temporary credentials that are made with this.
    Aws(OnAws),
    /// What the environment says.
    Own,
}

pub struct OnAws {
    pub region: Region,
    pub signs: Signs,
}

/// One with its key, to ask it for something. It has no `Debug`.
#[derive(Clone, sqlx::FromRow)]
pub struct Open {
    #[sqlx(flatten)]
    pub service: Service,
    sealed: Option<Vec<u8>>,
}

impl Open {
    /// That of this installation.
    pub fn own() -> Open {
        Open {
            service: Service {
                id: own::ID,
                kind: Kind::Own,
                name: own::NAME.into(),
                region: String::new(),
                model: String::new(),
                no_logging: true,
                role_arn: None,
                has_key: false,
                version: 0,
                told: own::ID,
            },
            sealed: None,
        }
    }

    pub fn is_own(&self) -> bool {
        self.service.kind == Kind::Own
    }

    /// An error names the service by its id alone.
    pub fn means(&self, sealer: &Sealer) -> Result<Means> {
        let Service {
            id,
            kind,
            region,
            role_arn,
            ..
        } = &self.service;
        if self.is_own() {
            return Ok(Means::Own);
        }
        let key = self.key(sealer)?;
        // The database keeps it from being there without what it needs.
        let odd = || format!("voice service {id} cannot be used as it is stored");
        if *kind == Kind::Elevenlabs {
            return Ok(Means::Key(key.with_context(odd)?));
        }
        let key = key.map(|key| AccessKey::parse(&key).ok().with_context(odd));
        let role = role_arn.as_ref();
        let role = role.map(|role| role_in(region, role).with_context(odd));
        let signs = Signs::of(key.transpose()?, role.transpose()?);
        Ok(Means::Aws(OnAws {
            region: Region::parse(region).with_context(odd)?,
            signs: signs.with_context(odd)?,
        }))
    }

    fn key(&self, sealer: &Sealer) -> Result<Option<Zeroizing<String>>> {
        let Service {
            id, kind, region, ..
        } = &self.service;
        let Some(sealed) = &self.sealed else {
            return Ok(None);
        };
        let opened = sealer.open(&context(*id, *kind, region), sealed);
        let mut opened = opened.with_context(|| format!("cannot open voice service {id}"))?;
        // Without what it says, which can quote the key.
        let key = String::from_utf8(std::mem::take(&mut *opened))
            .map_err(|_| anyhow::anyhow!("the key of voice service {id} is no text"))?;
        Ok(Some(Zeroizing::new(key)))
    }
}

/// What a key is sealed for.
fn context(id: Uuid, kind: Kind, region: &str) -> String {
    let place = kind.place(region);
    format!("voice_service:{id}:{}:{place}", kind.as_str())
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
    key: Option<&str>,
) -> Result<Service, ApiError> {
    if let Some(key) = key {
        fields.kind.check_key(key)?;
    }
    fields.need_key(key.is_some())?;
    // Until `tx` ends nobody else adds one.
    sqlx::query("LOCK TABLE voice_services IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock the voice services")?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM voice_services")
        .fetch_one(&mut **tx)
        .await
        .context("cannot count voice services")?;
    if count >= MOST as i64 {
        return Err(ApiError::Conflict(format!(
            "there are already {MOST} voice services, the most there can be; delete one first"
        )));
    }
    let id = Uuid::new_v4();
    sqlx::query_as(concat!(
        "INSERT INTO voice_services (id, kind, name, region, model, no_logging, sealed, told, role_arn)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.region)
    .bind(&fields.model)
    .bind(fields.no_logging)
    .bind(key.map(|key| {
        let context = context(id, fields.kind, &fields.region);
        sealer.seal(&context, key.as_bytes())
    }))
    .bind(Uuid::new_v4())
    .bind(&fields.role_arn)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| refused(error, "cannot create a voice service"))
}

/// Changes the one that [`find_for_update`] found. A key that is kept stays where it is good.
pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    sealer: &Sealer,
    old: &Service,
    fields: &Fields,
    key: &KeyChange<'_>,
) -> Result<(), ApiError> {
    let place = |kind: Kind, region: &str| (kind, kind.place(region).to_owned());
    let has_moved = place(fields.kind, &fields.region) != place(old.kind, &old.region);
    let (is_kept, key) = match key {
        KeyChange::Keep if has_moved && old.has_key => {
            return Err(ApiError::Conflict(
                "the kind or region is another one, so the key must be entered again".into(),
            ))
        }
        KeyChange::Keep => (old.has_key, None),
        KeyChange::Remove => (false, None),
        KeyChange::Set(key) => {
            fields.kind.check_key(key)?;
            (false, Some(key))
        }
    };
    fields.need_key(is_kept || key.is_some())?;
    // Another key or role can be of another account, whose owner gets the texts then. Nobody
    // has to be told again that less is kept.
    let is_news = (fields.kind, &fields.region) != (old.kind, &old.region)
        || is_kept != old.has_key
        || key.is_some()
        || fields.role_arn != old.role_arn
        || (old.no_logging && !fields.no_logging);
    let context = context(old.id, fields.kind, &fields.region);
    sqlx::query(
        "UPDATE voice_services SET kind = $2, name = $3, region = $4, model = $5,
             no_logging = $6, sealed = CASE WHEN $9 THEN sealed ELSE $7 END, told = $8,
             role_arn = $10, version = version + 1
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
    .bind(is_kept)
    .bind(&fields.role_arn)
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
