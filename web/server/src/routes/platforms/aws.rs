//! What only a platform at AWS has of all this: its settings, and what an admin can choose
//! them from.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::Json;
use chrono::{SubsecRound, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{check_image, connect_url, invalid};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::aws::ec2::{AccountId, AsWhom, Ec2Error, GroupId, ImageId, SubnetId};
use crate::aws::{AccessKey, NoKey, Partition, Region};
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::platforms::aws::check::{all_refused, sign_in};
use crate::platforms::aws::{
    self, AwsPlace, SealedKey, IMAGE, MOST_DATA_GIB, MOST_SUBNETS, MOST_SYSTEMS, NETWORK, TAG,
    TYPES,
};
use crate::platforms::{self, AwsPlatform, OfKind, Platform};
use crate::routes::extract::{name, present, ApiJson};
use crate::AppState;

/// So many systems at a time, if nobody says how many: each costs money by the hour.
const SYSTEMS: i32 = 4;

/// As those of a Proxmox, unknown ones are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    /// Which has led here.
    #[serde(rename = "kind")]
    _kind: String,
    name: String,
    region: String,
    /// `ACCESS_KEY_ID:SECRET_ACCESS_KEY`, which is only ever received, or `null` for the role
    /// of this service. Left out in a change, what there is stays.
    #[serde(default, deserialize_with = "present")]
    key: Option<Option<Zeroizing<String>>>,
    image_id: String,
    subnets: Vec<String>,
    security_group: String,
    #[serde(default = "systems")]
    max_systems: i32,
    #[serde(default = "yes")]
    admins_only: bool,
    image: String,
    connect_url: Option<String>,
    /// As that of a Proxmox: `null` for no limit, and it has to be there.
    #[serde(deserialize_with = "Option::deserialize")]
    max_data_gib: Option<i32>,
    #[serde(default)]
    enabled: bool,
    pub(super) version: Option<String>,
}

fn systems() -> i32 {
    SYSTEMS
}

fn yes() -> bool {
    true
}

impl Fields {
    /// No error quotes a field: it may be the key, put in the wrong place. `old` is what it was.
    pub(super) fn into_platform(
        self,
        sealer: &Sealer,
        id: Uuid,
        old: Option<&AwsPlatform>,
    ) -> Result<AwsPlatform, ApiError> {
        let region = region(&self.region)?;
        if old.is_some_and(|old| old.place.region != region) {
            return Err(invalid(
                "region cannot change: add another platform for another region",
            ));
        }
        let key = match (self.key, old) {
            (Some(Some(given)), _) => {
                parse_key(&given)?;
                Some(SealedKey::seal(sealer, id, &given))
            }
            (Some(None), _) => None,
            (None, Some(old)) => old.place.key.clone(),
            (None, None) => {
                return Err(invalid(
                    "key is missing: an access key, or null for the role of this service",
                ))
            }
        };
        let mut subnets = Vec::new();
        for given in &self.subnets {
            let one =
                SubnetId::parse(given).ok_or(invalid("subnets are not all IDs of subnets"))?;
            if !subnets.contains(&one) {
                subnets.push(one);
            }
        }
        if subnets.is_empty() || subnets.len() > MOST_SUBNETS {
            return Err(ApiError::Invalid(format!(
                "subnets must be from 1 to {MOST_SUBNETS}"
            )));
        }
        if !(1..=MOST_SYSTEMS).contains(&self.max_systems) {
            return Err(ApiError::Invalid(format!(
                "max_systems must be from 1 to {MOST_SYSTEMS}"
            )));
        }
        if self.max_data_gib.is_some_and(|most| most < 1) {
            return Err(invalid("max_data_gib must be at least 1, or null"));
        }
        check_image(&self.image)?;
        let (max_running_cores, max_running_memory_mib) = aws::running(self.max_systems);
        let mut platform = Platform {
            id,
            name: name(&self.name)?,
            place: AwsPlace {
                region,
                account: old.and_then(|old| old.place.account.clone()),
                key,
                image_id: ImageId::parse(&self.image_id)
                    .ok_or(invalid("image_id is not the ID of an image, such as ami-…"))?,
                subnets,
                group: GroupId::parse(&self.security_group).ok_or(invalid(
                    "security_group is not the ID of a security group, such as sg-…",
                ))?,
                max_systems: self.max_systems,
                admins_only: self.admins_only,
            },
            image: self.image,
            connect_url: self.connect_url.as_deref().map(connect_url).transpose()?,
            connect_ca: None,
            max_running_cores,
            max_running_memory_mib,
            max_data_gib: self.max_data_gib,
            enabled: self.enabled,
            checked_at: None,
            findings: Vec::new(),
            api_reachable: None,
            created_at: old.map_or_else(|| Utc::now().trunc_subsecs(6), |old| old.created_at),
        };
        let was_open = old.is_some_and(|old| old.enabled);
        if let Some(old) = old.filter(|old| is_only_opened(old, &platform)) {
            // What the check has found is about these settings still.
            platform.checked_at = old.checked_at;
            platform.findings = old.findings.clone();
            platform.api_reachable = old.api_reachable;
        }
        if platform.enabled && !was_open && !aws::is_in_order(&platform) {
            return Err(ApiError::Conflict(
                "a platform at AWS can be opened only when a check of its settings, as they are \
                 saved, has found no error: check it first"
                    .into(),
            ));
        }
        Ok(platform)
    }
}

/// Or closed: whether nothing else has changed.
fn is_only_opened(old: &AwsPlatform, new: &AwsPlatform) -> bool {
    let without = |platform: &AwsPlatform| {
        let mut settings = settings(platform);
        settings["enabled"] = Value::Null;
        settings
    };
    old.place.key == new.place.key && without(old) == without(new)
}

fn region(given: &str) -> Result<Region, ApiError> {
    let region =
        Region::parse(given).ok_or(invalid("region is not one of AWS, such as us-west-2"))?;
    // The policy and the scripts in `web/aws` are for the others.
    if region.partition() != Partition::Aws {
        return Err(invalid("there cannot be systems in GovCloud"));
    }
    Ok(region)
}

fn parse_key(given: &str) -> Result<AccessKey, ApiError> {
    AccessKey::parse(given).map_err(|why| {
        invalid(match why {
            NoKey::Temporary => {
                "this access key ends by itself, as each does that begins with ASIA: take one of a \
                 user, which begins with AKIA"
            }
            NoKey::ForBedrock => "this key is for Bedrock alone: take an access key of a user",
            NoKey::Malformed => {
                "key is no access key: both parts are needed, the ID, which begins with AKIA, and \
                 the secret"
            }
        })
    })
}

/// The settings alone: without the account, which a check learns.
pub(super) fn settings(platform: &AwsPlatform) -> Value {
    let place = &platform.place;
    json!({
        "kind": "aws",
        "name": platform.name,
        "region": place.region.as_str(),
        "signs_in_with": if place.key.is_some() { "key" } else { "role" },
        "image_id": place.image_id.as_str(),
        "subnets": place.subnets.iter().map(SubnetId::as_str).collect::<Vec<_>>(),
        "security_group": place.group.as_str(),
        "max_systems": place.max_systems,
        "admins_only": place.admins_only,
        "image": platform.image,
        "connect_url": platform.connect_url,
        "max_running_cores": platform.max_running_cores,
        "max_running_memory_mib": platform.max_running_memory_mib,
        "max_data_gib": platform.max_data_gib,
        "enabled": platform.enabled,
    })
}

/// What an activity entry says it was.
pub(super) fn values(platform: &AwsPlatform) -> Value {
    let mut values = settings(platform);
    values["account"] = json!(platform.place.account.as_ref().map(AccountId::as_str));
    values
}

/// What the form for such a platform says, and does not know by itself.
pub async fn about(State(state): State<AppState>) -> Json<Value> {
    let types = TYPES.map(|one| {
        json!({
            "name": one.name,
            "cores": one.cores,
            "memory_mib": one.memory_mib,
        })
    });
    Json(json!({
        // For `setup.sh access`.
        "installation": state.installation,
        "types": types,
        "most_data_gib": MOST_DATA_GIB,
        "max_systems": SYSTEMS,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    region: String,
    /// As in [`Fields`]. Left out, it is that of `platform`.
    #[serde(default, deserialize_with = "present")]
    key: Option<Option<Zeroizing<String>>>,
    platform: Option<Uuid>,
}

/// What the scripts in `web/aws` have made there, to choose from. Nothing is kept.
pub async fn offers(
    State(state): State<AppState>,
    admin: Principal,
    ApiJson(asked): ApiJson<Asked>,
) -> Result<Json<Value>, ApiError> {
    let context = "cannot look up what there is at AWS";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let platform = match asked.platform {
        Some(id) => match platforms::find(&mut *tx, id).await?.of_kind() {
            OfKind::Aws(platform) => Some(platform),
            OfKind::Proxmox(_) => return Err(invalid("this platform is not at AWS")),
        },
        None => None,
    };
    tx.commit().await.context(context)?;
    let region = region(&asked.region)?;
    let who = match (asked.key, &platform) {
        (Some(Some(key)), _) => AsWhom::Key(parse_key(&key)?),
        (Some(None), _) => AsWhom::Service(state.sts.clone()),
        (None, Some(platform)) => aws::who(&state, platform)?,
        (None, None) => return Err(invalid("key or platform is missing")),
    };
    let refused = |why: String| ApiError::Conflict(why);
    let identity = sign_in(&state.sts, &region, &who, admin.id()).await;
    let identity = identity.map_err(refused)?;
    let ec2 = aws::ec2(&state, &region, who.clone())?;
    let (images, subnets, groups) = tokio::join!(
        ec2.images_tagged((TAG, IMAGE)),
        ec2.subnets_tagged((TAG, NETWORK)),
        ec2.security_groups_tagged((TAG, NETWORK)),
    );
    let failed = |error: Ec2Error| {
        refused(match error {
            Ec2Error::Denied => all_refused(&who),
            error => format!("AWS does not list what there is: {error}"),
        })
    };
    let mut images = images.map_err(failed)?;
    // The names that build-image.sh gives have the time in them: the newest first.
    images.sort_by(|one, other| other.name.cmp(&one.name));
    let images = images.iter().map(|one| {
        json!({
            "id": one.id,
            "name": one.name,
            "is_ready": one.image.is_available,
        })
    });
    let subnets = subnets.map_err(failed)?;
    let subnets = subnets.iter().map(|(id, one)| {
        json!({
            "id": id,
            "zone": one.zone,
            "network": one.vpc,
        })
    });
    let groups = groups.map_err(failed)?;
    let groups = groups.iter().map(|(id, one)| {
        json!({
            "id": id,
            "name": one.tags.get("Name"),
            "network": one.vpc,
        })
    });
    Ok(Json(json!({
        "account": identity.account.as_str(),
        "signed_in_as": identity.name,
        "images": images.collect::<Vec<_>>(),
        "subnets": subnets.collect::<Vec<_>>(),
        "security_groups": groups.collect::<Vec<_>>(),
    })))
}

/// Of a size of such a platform: what follows from its type.
pub(super) fn checked_type(given: &str) -> Result<aws::Type, ApiError> {
    aws::type_of(given).ok_or_else(|| {
        let known = TYPES.map(|one| one.name).join(", ");
        ApiError::Invalid(format!("instance_type must be one of {known}"))
    })
}
