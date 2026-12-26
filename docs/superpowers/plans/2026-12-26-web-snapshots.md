# Snapshots of a system: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** An owner takes a snapshot of their system, and later goes back to it.

**Architecture:** `proxmox/client.rs` gets the calls. `snapshots.rs` holds the rows and every rule of who may ask for what. `machines/snapshot.rs` holds the steps of three new kinds of job, in the job engine that is there. Limits get one more number. The page gets one more part in a system's settings.

**Spec:** `docs/superpowers/specs/2026-12-26-web-snapshots-design.md`. It decides everything that is not said here.

## Global constraints

- `vmstate=0` in every call that takes one. No option, parameter or setting for it.
- A name for Proxmox comes only from `SnapshotId::name()`. No name from a listing or a request ever gets into a path. So a foreign snapshot cannot be changed.
- No call to Proxmox without `Owned`, and none after `PROOF_VALID`.
- The VM is started after a rollback only from the step `check` on, which is saved first (`To::StepForGood`). Until then, going back once more must be safe.
- `machines.wanted` stays `running` while a running system goes back. Never `power::save(Stopped)` on the way: it gives the room away.
- A label is in no log, no activity entry, no job's `data` and nowhere at Proxmox.
- No change in the connector, the agent, the image, the template or `app/`. No new dependency.
- Migration `0021_snapshots.sql`; if another branch takes the number first, this one is renumbered at the merge.
- Tests first. Each check that is new is taken out once in a scratch copy, and the report names the test that fails then. No test gives a slow machine less than two seconds. Own Postgres container, `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`, and the tests of `create_vm`, `rebuild` and `snapshots` once more under `ulimit -Sn 1024`.
- Public repository: no real addresses, names, VMIDs or accounts. `192.0.2.x`, and VMIDs as in the tests that are there.

## Interfaces

```sql
-- 0021_snapshots.sql
CREATE TABLE snapshots (
    id uuid PRIMARY KEY,
    system_id uuid NOT NULL REFERENCES systems (id) ON DELETE CASCADE,
    label text,
    -- `broken`: it was cut off, and can only be deleted.
    state text NOT NULL DEFAULT 'taking' CHECK (state IN ('taking', 'ready', 'broken')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX snapshots_system ON snapshots (system_id, created_at);

ALTER TABLE limits       ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);
ALTER TABLE group_limits ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot'));
```

The migration changes only the schema and no data: one new table, one column with a default in each of two tables, and three more allowed words, as `0009` did for `setup`.

**Going back to the version before** (README, "Backups"), as long as no later migration was applied. First delete all snapshots on the page: the older version cannot, and refuses to rebuild those systems. Then stop the service, and:

```sql
BEGIN;
DELETE FROM jobs WHERE kind IN ('snapshot', 'restore', 'drop_snapshot');
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup'));
ALTER TABLE limits DROP COLUMN max_snapshots;
ALTER TABLE group_limits DROP COLUMN max_snapshots;
DROP TABLE snapshots;
DELETE FROM _sqlx_migrations WHERE version = 21;
COMMIT;
```

Not while such a job is unfinished (`SELECT count(*) FROM jobs WHERE state = 'waiting' AND kind IN (…)` must be 0): a VM could stay switched off. The right `VM.Snapshot` may stay.

```rust
// proxmox/types.rs
pub struct SnapshotName(String);             // `tcw` + 32 hex digits; made only by SnapshotId::name()
pub struct Listed { pub name: String, pub is_unfinished: bool, pub taken_at: i64 }
pub struct Snapshots { pub all: Vec<Listed>, pub parent: Option<String> }  // `parent` is that of `current`
impl Snapshots {
    pub fn find(&self, name: &SnapshotName) -> Option<&Listed>;
    /// Nothing was taken after it: `parent` is it, and none has a later `taken_at`.
    pub fn is_newest(&self, name: &SnapshotName) -> bool;
}
// StorageState gets: pub free: Option<u64>, pub total: Option<u64>   (`avail` and `total`, in bytes)

// proxmox/client.rs: `has_snapshots` becomes `!snapshots(..)?.all.is_empty()`, so that there is one reader
pub async fn snapshots(&self, owned: &Owned) -> Result<Snapshots, PveError>;
pub async fn can_snapshot(&self, owned: &Owned) -> Result<bool, PveError>;      // GET feature?feature=snapshot
pub async fn take_snapshot(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs>;
pub async fn roll_back(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs>;   // without `start`
pub async fn drop_snapshot(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs>; // no `force`

// platforms/check.rs
pub const FOR_SNAPSHOTS: &str = "VM.Snapshot";     // not in REQUIRED_ON_POOL

// limits.rs
pub const DEFAULT_SNAPSHOTS: i32 = 2;
pub const MOST_SNAPSHOTS: i32 = 10;
// Limits gets: pub max_snapshots: i32

// snapshots.rs
pub struct SnapshotId(pub Uuid);  impl SnapshotId { pub fn name(self) -> SnapshotName }
pub enum SnapshotState { Taking, Ready, Broken }
pub struct Snapshot { pub id: SnapshotId, pub system: SystemId, pub label: Option<String>,
                      pub state: SnapshotState, pub created_at: DateTime<Utc> }   // Debug without `label`
pub async fn list(db: impl PgExecutor<'_>, system: SystemId) -> Result<Vec<Snapshot>>;   // newest first
pub async fn count(db: impl PgExecutor<'_>, system: SystemId) -> Result<i64>;
pub async fn ask_take(tx: &mut Tx<'_>, system: &System, label: Option<String>, actor: Actor) -> Result<SnapshotId, ApiError>;
pub async fn ask_restore(tx: &mut Tx<'_>, system: &System, id: SnapshotId, actor: Actor) -> Result<(), ApiError>;
pub async fn ask_drop(tx: &mut Tx<'_>, system: &System, id: SnapshotId, actor: Actor) -> Result<(), ApiError>;

// jobs.rs: JobKind::{Snapshot, Restore, DropSnapshot} -> "snapshot_finished", "restore_finished", "drop_snapshot_finished"
// machines.rs: SystemState::Restoring -> "restoring"
```

`Tx` stands for `Transaction<'_, Postgres>`. The three `ask_…` follow `rebuild::ask`: find the machine, lock the platform, lock the system, `set_up::go_ahead`, read again, then decide. A job's `data` has `{"snapshot": id}`, and for `restore` also `"was_stopped"`.

| Job | Steps forward | Back |
|---|---|---|
| `snapshot` | `prepare` → `take` → end | `tidy` |
| `restore` | `prepare` → `off` → `roll_back` → `check` (for good) → `start` → end | `restart` |
| `drop_snapshot` | `prepare` → `drop` → end | `tidy` |

`prepare` has a limit of 5 minutes and `off` of 10. `take`, `roll_back` and `drop` have none: how long they take is up to the storage.

| Route | Access | Answers |
|---|---|---|
| `GET /api/systems/{id}/snapshots` | SignedIn, `object`, `is_use: false` | 200 |
| `POST /api/systems/{id}/snapshots` | SignedIn, `object` | 202, 400, 404, 409 |
| `POST /api/systems/{id}/snapshots/{snapshot}/restore` | SignedIn, `object` | 202, 400, 404, 409 |
| `DELETE /api/systems/{id}/snapshots/{snapshot}` | SignedIn, `object` | 202, 404, 409 |
| `DELETE /api/admin/systems/{id}/snapshots/{snapshot}` | Admin | 202, 404, 409 |

## Review focus

1. **Is the VM ever started between a rollback that is not known to be complete and the next one?** Every crash point of `restore`.
2. **What proves that nothing has changed?** Only a failed task *and* no lock. Anything else waits.
3. **Does the room stay?** `wanted` through the whole of `restore`, also with a crash, a refusal and a blocked owner.
4. **Can any path touch a foreign snapshot**, or a VM that is not ours after its settings became those of the past?
5. **Does a waiting job end?** When the lock goes, when the snapshot is gone, when the platform comes back.
6. **Do the older things still hold?** Rebuild, leftovers and deletion with and without snapshots, the texts, and limits that are set without the new field.
7. **Does anybody but the owner see a label?** Admin list, activity, logs, errors, Proxmox.

## Tasks

1 comes first, then 2. 3 needs both, 4 needs 3. 5 needs 3 and can run beside 4. 6 needs 3 to 5. 7 needs 2 and can run beside anything after it. 8 is the last.

### 1. [ ] The calls to Proxmox, and a Proxmox to try them on

**Files:** `web/server/src/proxmox/{client,types}.rs`, `src/platforms/check.rs`, `tests/common/proxmox.rs`, `tests/common/gate.rs`, `tests/{proxmox,proxmox_log,platforms,gate}.rs`.

The fake learns what the spec's section 2 says, with a comment on each point that names file and function in the source: `POST snapshot`, `POST snapshot/{name}/rollback`, `DELETE snapshot/{name}`, `GET feature`. A snapshot holds the settings **and the bytes of the disks**. New switches:

```rust
pub enum Snaps { Any, NewestOnly, None }
pub fn snapshots_can(&self, what: Snaps);              // default NewestOnly, as on ZFS
pub fn kill_next_task_after(&self, disks: usize);      // leaves the lock and `snapstate`, as when a node dies
pub fn unlock(&self, vmid: u32);                       // `qm unlock`
pub fn set_free(&self, free: u64, total: u64);
```

`take_snapshot` and `remove_snapshot` of today stay: they are the foreign ones. The fake's check of rights covers these four calls.

- `a_snapshot_is_taken_without_memory`: the call has `vmstate=0`, a name of 35 characters that begins with `tcw`, and a description without the system's name.
- `the_list_says_which_one_is_the_newest`: none, one, three, one that is unfinished, a foreign one that is later, a foreign one with the same second. `current` is never one of them; an answer without `current` is `Broken`.
- `going_back_returns_both_disks_and_the_settings`: bytes written afterwards are gone, `cores` is of then, the description and `unused0` are of now.
- `an_older_one_is_refused_and_nothing_has_changed`: with `NewestOnly` the task fails, there is no lock, and a running VM still runs. With `Any` it works.
- `a_killed_task_leaves_a_lock`: with `kill_next_task_after(1)` one disk is of then and one of now; every change is refused until `unlock`; then a second rollback makes both of then.
- `no_snapshot_call_without_a_fresh_proof`: a proof that is too old, and one for another platform, make no call.
- `the_check_warns_without_the_right`: without `VM.Snapshot` there is one *warning* with the `pveum` command and the role as `TripleCVMs`, and no error; with it, none. Platforms with only the 13 rights of today can still be added.
- `tests/gate.rs`: the gate lets the three changes through only for a VM of this run and a name of the form `tcw` + 32 hex, with exactly `snapname`, `vmstate=0` and `description`. `nightly`, `vmstate=1`, `start=1` and `force=1` stay refused.

### 2. [ ] The table and the limit

**Files:** `migrations/0021_snapshots.sql`, `src/limits.rs`, `src/routes/limits.rs`, `src/snapshots.rs` (types, `list`, `count`), `src/lib.rs`, `static/admin.js`, `tests/{db,limits,tokens,authority}.rs`, `web/e2e/page/tests.mjs`.

`Fields` and `GroupFields` get `#[serde(default)] max_snapshots: Option<i32>`. `None` keeps the row's value, read in the same transaction with the row locked, or is `DEFAULT_SNAPSHOTS` if there is no row. The version of a state includes the new number.

- `db.rs`, `the_newest_migration_can_be_taken_back`: on a database with rows in `limits`, `group_limits` and `jobs`, the README's SQL runs, the rows are as before, and the migration can be applied again.
- `limits_have_a_number_of_snapshots`: default 2; a user's own beats the groups'; of two groups with 1 and 5 it is 5; 0 and 10 are good; -1, 11 and `null` are 400.
- `limits_without_the_new_number_keep_it`: a `PUT` as version 0020 sent it leaves 5 at 5, for everybody, a group and a user; for a group without a row it is 2.
- `/api/limits` (own) has `max_snapshots`.
- Page: the field "Snapshots for each system", with the hint "0 switches them off. Each can grow to the size of the system's disks: with 2, a system may take three times its space."; 320 px, keyboard, light and dark.

### 3. [ ] Take and delete

**Files:** `src/snapshots.rs`, `src/machines/snapshot.rs` (new), `src/machines/work.rs`, `src/jobs.rs`, `src/machines.rs`, `src/routes/{mod,snapshots}.rs`, `src/routes/systems.rs`, `tests/snapshots.rs` (new), `tests/access.rs`.

`ask_take`, in this order, each a 409 with its own text: no machine of ours; never ready; `max_snapshots` is 0; as many as allowed (broken ones count); leftovers of a rebuild. It adds the row and the job. The label: trimmed, none if empty, at most 60 characters, otherwise checked as a system's name.

`prepare` of `snapshot`: `look`, disks as saved, right on the pool, `can_snapshot`, at least 10% free (`free * 10 >= total`; unknown is good). It removes `ready` rows whose snapshot is gone.
`take`: `look`; if the list has the name without `snapstate`, save `ready` and end. If it is unfinished and unlocked, Fail. Otherwise call. **A task that ends in an error and leaves no lock is a Fail at once**, not one of four tries.
`tidy`: once unlocked, in the list and complete → `ready`; in the list and unfinished → `broken`; not there → the row goes.
`drop`: gone from the list → the row goes. Otherwise call.
`needs_admin` also holds for these kinds while they go forward: noted when the VM has been locked for 10 minutes while no task of it runs, and forgotten when the lock goes.

`state()`: for `snapshot` and `drop_snapshot` as if there were no job, like `SetUp`. `step` still shows. Look through every place that takes "has a job" for "cannot be used".

- `one_is_taken_while_the_system_runs`: 202, then `ready`; the state is `running` throughout, a terminal opened before still answers, `machines.wanted` never changes, the fake has `tcw…` and no memory.
- `one_is_taken_of_a_stopped_system`: it is not started for it.
- `no_more_than_allowed`: the third is 409 with "2"; after deleting one it works; two requests at once at the limit leave exactly one more row.
- `with_a_limit_of_0_none_is_taken_but_old_ones_can_be_deleted`.
- `without_the_right_the_page_can_say_why`: `error` has the spec's text, the row is gone, and no `POST snapshot` was made. The same for a storage that cannot, and one with 9% free.
- `a_refusal_is_not_repeated`: one `POST snapshot`, no row, `error` has the reason.
- `a_crash_at_any_point_takes_exactly_one`: for each call of the job, stop the service there and start another; one snapshot in the fake, one `ready` row. The same with the answer to the call lost.
- `one_that_was_cut_off_is_broken`: killed after one disk; after 10 minutes (test timing) `needs_admin` with `qm unlock` and the VMID in the admin's list, and no VMID in the owner's text; after `unlock` the row is `broken` and can be deleted.
- `a_deleted_one_is_gone`: rows and fake agree; one that somebody removed in Proxmox before ends well too; a foreign one with nearly the same name is still there.
- `the_label_stays_here`: a label `label-that-must-not-leak` is in no call to the fake, no activity row, no job, no line of the log and not in the admin's list; it is in the owner's.
- `tests/access.rs`: the five routes in the matrix. Another user, a manager, an admin on the owner's routes and an API token get what they get for a system. A snapshot of another system under one's own id is 404.

### 4. [ ] Go back

**Files:** `src/machines/snapshot.rs`, `src/snapshots.rs`, `src/machines/rebuild.rs` (share `is_as_saved`), `src/machines.rs`, `src/routes/snapshots.rs`, `tests/{restore,restore_crash}.rs` (new).

`ask_restore`: the exact name of the system as for deletion (400), row `ready` (409), the last row of the system (409, "Delete the newer ones first"). It does **not** ask for a credential that is let in.

- `prepare`: `look`, right, list: there, complete, `is_newest`. Not there: the row goes, "That snapshot is no longer in Proxmox". A foreign one is newer: the spec's text. It ends before anything is switched off.
- `off`: `power_off(Gently)`. Then in one transaction: `terminal::withdraw_all`, `ports::end_all`; afterwards `hub.disconnect_system`. **Not** `power::save`.
- `roll_back`: `look`. If the lock is `rollback`, or any other, `Retry`. The VM must be off, or `Fail`. Note `CALLED`, call. Good end of our own task: `To::StepForGood(CHECK)`. Error and no lock: `Fail`. End not seen: the same step again, which calls again.
- `check`: `look` with a new proof; `is_as_saved`; `extras` empty; protection on; cores and memory as in the row, put right with `Change` if not. What cannot be put right is an error that waits for an admin.
- `start`: not if `was_stopped` or the owner is blocked: `power::save(Stopped)`. Otherwise `runs`, then `power::save(Running)`.
- `restart` (back): the same as `start`. If `CALLED` is noted and its end was never seen, the text is "It is not certain whether the system went back" and not "Nothing was changed".

Tests:

- `a_system_goes_back`: bytes on both disks written after the snapshot are gone and those before are there; it runs; the connector calls with the same credential; `state` goes `running`, `restoring`, `starting`, `running`; each step is seen.
- `it_is_off_before_proxmox_is_asked`: in the fake's log the shutdown has ended before `rollback`, and the call has no `start`.
- `the_room_is_kept`: with a platform that is full, another start is refused at every step, and the system runs at the end.
- `a_stopped_system_stays_stopped`, `a_blocked_owners_system_is_not_started`.
- `only_the_newest`: an older one is 409 and nothing is switched off. A foreign newer one: the job ends before `off`, and the VM was never stopped.
- `a_refusal_changes_nothing`: the fake refuses in the task, the system runs again with all its bytes, `error` says "Nothing was changed", exactly one `rollback`.
- `terminals_and_ports_end`: their credentials and cookies are gone before the first `rollback`; a port keeps its address; the credential of an old terminal for shared memory is refused afterwards.
- `a_shut_out_system_goes_back_and_stays_shut_out`: its old credential is refused after going back, and still after a restart of the service.
- `the_settings_are_those_of_the_service`: cores and memory in the snapshot differ and protection is off there: put right before the start. An unknown disk or `hostpci0` in the snapshot: it is **not** started, and an admin is asked for.
- `restore_crash.rs`, `a_crash_at_any_point`: stop the service at each call and each saved step, for running and stopped systems. At the end both disks are of then. **In the fake's log no `start` lies between two `rollback`.**
- `cut_off_between_the_disks`: `kill_next_task_after(1)`; the system stays off, the owner reads that an admin has to look, `unlock`, and it goes on by itself: both disks of then, running.
- `an_answer_that_is_lost`: the call works, its answer does not come: it goes back again, and ends well.

### 5. [ ] Rebuild, delete, admin

**Files:** `src/machines/{rebuild,delete,leftover}.rs`, `src/routes/{systems,snapshots}.rs`, `src/reconcile.rs`, `tests/{rebuild,leftovers,delete_vm,forget_system,reconcile,browser,systems}.rs`.

- `a_system_with_snapshots_is_not_rebuilt`: 409 at once with their number and what to do; no job, nothing switched off. A foreign one ends the job as today, with today's text (`tests/rebuild.rs`, `tests/browser.rs` and `tests/leftovers.rs` keep their assertions).
- `after_deleting_them_it_is_rebuilt`, and the old system disk is destroyed.
- `none_is_taken_while_a_leftover_is_there`: 409, and it works once the leftover is gone.
- `deleting_a_system_takes_its_snapshots_with_it`: with two of ours and one foreign: VM, disks, snapshots and rows gone. With a job for a snapshot under way: 409.
- `forgetting_a_system_forgets_its_snapshots`: rows gone, no call.
- `an_admin_sees_how_many_and_deletes`: `snapshots: [{id, created_at}]` in the list, no label; the deletion is in the activity log with the admin as who did it. An admin cannot take one or go back, also not on their own route.
- `a_blocked_users_system_is_stopped_after_its_snapshot`: a user who is blocked while the job runs: it is stopped within the next look.

### 6. [ ] The page

**Files:** `static/{manage,systems,admin,app}.js`, `static/index.html`, `static/app.css`, `web/e2e/page/tests.mjs`, `tests/browser.rs`.

A part **Snapshots** in a system's settings, above *Rebuild*: the spec's sentence that it is no backup; "Take a snapshot" with an optional name; the list, newest first, with name, time, age, and "Go back" (only the newest that is ready) and "Delete". Not shown for a system that was enrolled by hand, nor with a limit of 0 and an empty list. In `systems.js` the state `restoring` with its steps ("Checking the snapshot", "Switching it off", "Going back", "Checking the machine", "Starting it"), and lines for `snapshot` and `drop_snapshot`. The new functions go into the list in `canRun`.

The dialog for going back is dangerous, wants the system's name, and says: which one, with its time and age; that all since then is lost, in `/workspace` as well; that terminals end; that updates are gone, and that secrets deleted from files are there again. The dialog for deleting a system names the number of snapshots. The part for *Rebuild* says that they have to go first, and its button is off meanwhile.

- `a_snapshot_from_the_first_click_to_going_back`: with the real service and the fake: take, see "Taking a snapshot", change a file, go back, the file is as before.
- `the_page_says_what_a_snapshot_is_not`: the sentence is visible without a click.
- `only_the_newest_can_be_gone_back_to`: two of them: one button, and at the other the reason as text, not only as a tooltip.
- `at_the_limit_the_page_says_so`, `an_old_one_has_a_hint` (from 14 days), `a_broken_one_can_only_be_deleted`.
- `loading_anew_in_the_middle_shows_the_step`; `an_error_stays_until_the_next_try`.
- A label `<img src=x onerror=…>` is text, in the list and in the dialogs.
- 320 px, light and dark, only by keyboard; the focus is on the list after a deletion; a screen reader hears the change of state once.
- Admin > All systems: number and age, "Delete" for each with a question first.

### 7. [ ] Terraform and the README

**Files:** `web/terraform/internal/service/things.go`, `internal/provider/limits.go`, their tests, `web/terraform/README.md`, `web/README.md`, `web/proxmox/README.md`.

`LimitValues` gets `MaxSnapshots *int32` with `json:"max_snapshots,omitempty"`; in the resources `max_snapshots` is optional and computed, from 0 to 10. `Is` compares it only if it was sent.

- `program_test`: without the attribute no field is sent, and the next plan is empty with a value that the page has set; with 0, 0 is sent; 11 fails in the plan. A state from the provider before this version makes no plan. An older service, which refuses the field: the error names the version that is needed.
- README: a chapter **Snapshots** for users (what comes back and what does not, as in the spec's table; that it is no backup; to stop the system first if in doubt; to update after going back; the way out after a break-in) and for operators (the right, storages, space: up to `1 + max_snapshots` times the disks, `qm unlock` and what to look at before, foreign snapshots, that backups are still needed).
- Changed: "Add a platform", "What each user may have", "What is kept, and what is lost", "Rebuild a system", "Backups" (snapshots newer than a restored database; the way back of migration 0021), and the role in `web/proxmox/README.md` with `VM.Snapshot`.
- **For the update, at the top of the chapter:** the `pveum` command, and that all else works without it.

### 8. [ ] On a real Proxmox (the controller)

**Files:** `web/server/tests/live_proxmox.rs`, `web/proxmox/README.md` and spec section 13 with what came out.

Builders do not do this. The controller extends the live test by one part, "a snapshot from first to last", behind the gate of task 1, and runs it with their own access on a VM that the test made. Versions, storage and times go into the report; addresses, names and VMIDs do not.

1. Before the right is granted: the check has the warning, taking one says the text, everything else works. What does Proxmox answer exactly?
2. The `pveum` command as the README has it. The check is clean, without a restart.
3. Take one while a terminal prints the time every 0.1 seconds and `dd` writes in the background. **How long is the gap?** Does the connection stay? Does the task's log show the freeze, and no warning? Above 5 seconds the page's text has to change.
4. Change and delete files in the home folder, `/workspace` and `/etc`, install a package, start a Docker container with a volume. Go back. All as before; the connector is back; the time is right; a new terminal has the secrets and settings of now. How long did it take, from click to terminal?
5. Take a second, try the first through the API: 409. Take one by hand in Proxmox with another name: going back is refused with the text, and the system was never off.
6. Kill the rollback's task worker, on the node, in the middle, with disks large enough. What is locked? Then `qm unlock`: does it go on by itself, and are both disks of then?
7. The same while one is being taken. Can the unfinished one be deleted without `force`? If not, change the text for *broken* and the README.
8. Restart the service during each of the three.
9. Delete a system with two snapshots, and look with `zfs list -t all` or `lvs`: nothing with its VMID is left, and the template is untouched.
10. Rebuild after deleting the snapshots; the old disk goes away.
11. If there is one: the same on LVM-thin, and on ZFS without thin provisioning with little room. How does it say "no room"?
12. At the end the VMs, snapshots and pool entries that the test made are gone.
