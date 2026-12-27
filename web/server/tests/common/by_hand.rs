//! What somebody who is root on the node does for the test of snapshots in
//! `live_proxmox.rs`: a script for each, for one VM and one run of the test. See `by_hand.sh`.

use triple_c_web::proxmox::{self, SnapshotName, Vmid};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

/// The name of each script, and what it calls in `by_hand.sh`.
pub const ALL: [(&str, &str); 7] = [
    ("hidden-snapshot", "hide_snapshot"),
    ("no-hidden-snapshot", "remove_hidden_snapshot"),
    ("backup-of-one-that-is-off", "back_up_one_that_is_off"),
    ("backup-once-it-is-off", "back_up_once_it_is_off"),
    ("unlock-to-go-back", "unlock"),
    ("unlock-to-delete", "unlock"),
    ("look-whether-nothing-is-left", "look_for_rest"),
];

/// For the VM of this system, with this snapshot of it.
pub fn script(
    name: &str,
    vmid: Vmid,
    installation: Uuid,
    system: SystemId,
    snapshot: &SnapshotName,
) -> String {
    let (_, function) = ALL.iter().find(|(one, _)| *one == name).unwrap();
    let of = proxmox::description(installation, system);
    let rest = include_str!("by_hand.sh");
    // Read as a whole before it begins, and without input: it may itself come through a pipe.
    format!(
        "#!/bin/bash\nvmid={vmid} name={name} snapshot={}\nof='{of}'\n{rest}\n\
         {{ {function} < /dev/null; echo \"DONE: $name\"; exit; }}\n",
        snapshot.as_str()
    )
}
