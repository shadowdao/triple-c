//! Whether a guest is this service's. An [`Owned`] is made here and nowhere
//! else, and without one nothing changes a guest.

use std::collections::BTreeSet;
use std::time::Duration;

use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

use super::client::Proxmox;
use super::types::{NodeName, VmConfig, Vmid};
use super::{NotOurs, PveError};
use crate::systems::SystemId;

/// How long after it was begun a proof is good for.
pub const PROOF_VALID: Duration = Duration::from_secs(10);

const SERVICE: &str = "triple-c";
const INSTALLATION: &str = "tci-";
const SYSTEM: &str = "tcs-";

/// The tags of the guest that is `system`.
pub fn tags(installation: Uuid, system: SystemId) -> [String; 3] {
    [
        SERVICE.into(),
        format!("{INSTALLATION}{installation}"),
        format!("{SYSTEM}{}", system.0),
    ]
}

/// The tag of every guest of this installation.
pub fn installation_tag(installation: Uuid) -> String {
    let [_, tag, _] = tags(installation, SystemId(Uuid::nil()));
    tag
}

/// Whether a tag says whose the guest is.
pub fn is_mark(tag: &str) -> bool {
    tag.starts_with(INSTALLATION) || tag.starts_with(SYSTEM)
}

/// The description of that guest, which a clone gets with the call that makes
/// it. Tags come only afterwards.
pub fn description(installation: Uuid, system: SystemId) -> String {
    format!(
        "Triple-C system {} of installation {installation}",
        system.0
    )
}

/// The guest that the database says is `system`, and where it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub installation: Uuid,
    pub system: SystemId,
    pub vmid: Vmid,
    pub node: NodeName,
    pub pool: String,
}

/// What shows that a guest is ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marks {
    Tags,
    /// For the steps before the guest is given its tags.
    TagsOrDescription,
}

/// A guest that was ours a moment ago, and its configuration then.
#[derive(Debug)]
pub struct Owned {
    /// Of the Proxmox that was asked: the same VMID elsewhere is another guest.
    at: Url,
    expected: Expected,
    config: VmConfig,
    /// Before the first question was asked.
    since: Instant,
}

impl Owned {
    pub fn expected(&self) -> &Expected {
        &self.expected
    }

    pub fn config(&self) -> &VmConfig {
        &self.config
    }

    /// Whether `proxmox` may still act on it.
    pub(super) fn check(&self, proxmox: &Proxmox) -> Result<(), NotOurs> {
        if self.at != *proxmox.url() {
            return Err(NotOurs::Foreign("it was looked at on another platform"));
        }
        if self.since.elapsed() > PROOF_VALID {
            return Err(NotOurs::Foreign("it was looked at too long ago"));
        }
        Ok(())
    }
}

impl Proxmox {
    /// Looks at the guest, and says whether it is ours: whether it has the
    /// VMID, is on the node, in the pool, and carries our marks.
    pub async fn prove(&self, expected: &Expected, marks: Marks) -> Result<Owned, NotOurs> {
        let since = Instant::now();
        let foreign = |reason| Err(NotOurs::Foreign(reason));
        let guests = self.guests().await?;
        let Some(guest) = guests.iter().find(|guest| guest.vmid == expected.vmid) else {
            // The token sees only what is in its pool.
            return Err(self.unseen(expected.vmid).await?);
        };
        if guest.pool.as_ref() != Some(&expected.pool) {
            return foreign("it is not in the platform's pool");
        }
        if guest.node != expected.node {
            return foreign("it is on another node");
        }
        if guest.is_container {
            return foreign("it is a container and not a VM");
        }
        let config = match self.config(&expected.node, expected.vmid).await {
            Ok(config) => config,
            // It may have left the pool, or have gone, since it was listed.
            Err(error @ (PveError::Denied | PveError::Refused(_))) => {
                return Err(match self.unseen(expected.vmid).await? {
                    NotOurs::Hidden if error != PveError::Denied => error.into(),
                    unseen => unseen,
                })
            }
            Err(error) => return Err(error.into()),
        };
        // All that is left of a VM whose volumes are destroyed already.
        if config.lock.as_deref() == Some("destroyed") {
            return Err(NotOurs::Hidden);
        }
        if config.is_template {
            return foreign("it is a template");
        }
        if let Some(reason) = refusal(&config, expected, marks) {
            return foreign(reason);
        }
        Ok(Owned {
            at: self.url().clone(),
            expected: expected.clone(),
            config,
            since,
        })
    }

    /// What a guest is that the token cannot see.
    async fn unseen(&self, vmid: Vmid) -> Result<NotOurs, PveError> {
        Ok(match self.exists(vmid).await? {
            true => NotOurs::Hidden,
            false => NotOurs::Gone,
        })
    }
}

/// Why the marks are not those of `expected`, if they are not.
fn refusal(config: &VmConfig, expected: &Expected, marks: Marks) -> Option<&'static str> {
    let ours = tags(expected.installation, expected.system);
    // A tag that names somebody else counts, whatever else there is.
    let names_another = |kind: &str, ours: &String| {
        let mut of_kind = config.tags.iter().filter(|tag| tag.starts_with(kind));
        of_kind.any(|tag| tag != ours)
    };
    if names_another(INSTALLATION, &ours[1]) {
        return Some("its tags name another installation");
    }
    if names_another(SYSTEM, &ours[2]) {
        return Some("its tags name another system");
    }
    if BTreeSet::from(ours).is_subset(&config.tags) {
        return None;
    }
    let is_described = config.description == description(expected.installation, expected.system);
    match marks {
        Marks::TagsOrDescription if is_described => None,
        _ => Some("it does not carry this service's tags"),
    }
}
