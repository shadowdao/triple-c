//! What admins do, divided into areas, so that a token can be given a part of it.
//! What belongs to a person is in none of them.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Teams,
    /// For everybody, groups and users.
    Limits,
    /// Shared ones only.
    Backends,
    /// Which backends everybody, groups and users may use. Not part of `Backends`: whoever
    /// may change those can take one away that a rule names, but not say who may use what.
    BackendRules,
    /// Shared ones only. Values can be set and never read.
    Secrets,
    /// And their sizes.
    Platforms,
    Users,
    /// Can only be read.
    Activity,
}

/// One area, to read, or to change too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub area: Area,
    pub change: bool,
}

/// All that a token may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Areas(Vec<Grant>);

impl Areas {
    /// These areas, if they make sense.
    pub fn checked(grants: Vec<Grant>) -> Result<Areas, ApiError> {
        let invalid = |message: &str| Err(ApiError::Invalid(message.into()));
        if grants.is_empty() {
            return invalid("areas must name at least one");
        }
        for (n, grant) in grants.iter().enumerate() {
            if grants[..n].iter().any(|other| other.area == grant.area) {
                return invalid("areas must name each only once");
            }
            if grant.area == Area::Activity && grant.change {
                return invalid("the area activity can only be read");
            }
        }
        Ok(Areas(grants))
    }

    pub fn may_read(&self, area: Area) -> bool {
        self.0.iter().any(|grant| grant.area == area)
    }

    pub fn may_change(&self, area: Area) -> bool {
        self.0
            .iter()
            .any(|grant| grant.area == area && grant.change)
    }
}
