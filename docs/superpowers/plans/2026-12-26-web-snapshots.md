# Snapshots of a system: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** An owner takes a snapshot of their system, and later goes back to it.

**Architecture:** `proxmox/client.rs` gets the calls. `snapshots.rs` holds the rows and every rule of who may ask for what. `machines/snapshot.rs` holds the steps of three new kinds of job, in the job engine that is there. Limits get one more number. The page gets one more part in a system's settings.

**Spec:** `docs/superpowers/specs/2026-12-26-web-snapshots-design.md`. It decides everything that is not said here.

## Global constraints

- `vmstate=0` in every call that takes one. No option, parameter or setting for it.
- A name for Proxmox comes only from `SnapshotId::name()`. No name from a listing or a request ever gets into a path. So a foreign snapshot cannot be changed.
- No call to Proxmox without `Owned`, and none after `PROOF_VALID`.
- **A machine with `restore_unfinished` is never started.** The one place that starts a VM, `MachineWork::runs`, reads the column from the database right before the call. It is committed before the first rollback is asked for, and cleared only as `machines/snapshot.rs` says in task 4.
- A call to Proxmox is made again only once the noted task has ended badly or is unknown to Proxmox. A task may take hours.
- No job waits for an admin. It ends, and the next step is a new request. No use of `needs_admin`, `going_back` or `To::StepForGood`.
- `force=1` only as in task 3.
- `machines.wanted` stays `running` while a running system goes back. Never `power::save(Stopped)` on the way: it gives the room away.
- What Proxmox says goes to the log. A person reads only sentences of ours.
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
    -- `broken`: it was cut off, and can only be deleted. `undeletable`: that has failed too,
    -- and left Proxmox's lock, so the next time it is forced.
    state text NOT NULL DEFAULT 'taking' CHECK (state IN ('taking', 'ready', 'broken', 'undeletable')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX snapshots_system ON snapshots (system_id, created_at);

ALTER TABLE limits       ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);
ALTER TABLE group_limits ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);

-- A rollback was asked for, and it is not certain that both disks are of the same moment.
ALTER TABLE machines ADD COLUMN restore_unfinished boolean NOT NULL DEFAULT false;

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot'));
```

The migration changes only the schema and no data: one new table, one column with a default in each of three tables, and three more allowed words, as `0009` did for `setup`.

**Going back to the version before** (README, "Backups"), as long as no later migration was applied. First delete all snapshots on the page: the older version cannot, and refuses to rebuild those systems. Then stop the service, and:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM snapshots)
        OR EXISTS (SELECT FROM machines WHERE restore_unfinished)
        OR EXISTS (SELECT FROM jobs WHERE state = 'waiting'
                   AND kind IN ('snapshot', 'restore', 'drop_snapshot'))
    THEN RAISE EXCEPTION 'there are still snapshots, or work on them: finish that first';
    END IF;
END $$;
DELETE FROM jobs WHERE kind IN ('snapshot', 'restore', 'drop_snapshot');
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup'));
ALTER TABLE machines DROP COLUMN restore_unfinished;
ALTER TABLE limits DROP COLUMN max_snapshots;
ALTER TABLE group_limits DROP COLUMN max_snapshots;
DROP TABLE snapshots;
DELETE FROM _sqlx_migrations WHERE version = 21;
COMMIT;
```

With `psql -v ON_ERROR_STOP=1`. It ends by itself, and changes nothing, if a snapshot, a system between two moments or unfinished work is there. The right `VM.Snapshot` may stay.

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
/// A VM's settings as text, by name. `Debug` shows the names only.
pub struct Settings(BTreeMap<String, String>);
impl Settings {
    /// The names of those that differ, are only in one, or have a change pending. Without what
    /// Proxmox writes by itself (`digest`, `description`, `lock`, `meta`, `parent`, `snapstate`,
    /// `snaptime`, `vmgenid`, `running…`, `unusedN`) and without `cores`, `memory`, `protection`.
    pub fn differences(&self, now: &Settings) -> BTreeSet<String>;
}
// TaskState::Failed { transient: bool } becomes Failed { why: Why }, with `is_transient()` as today
pub enum Why { Locked, Busy, NotNewest, Gone, NoSpace, Replication, Other }   // by known texts
impl Why {
    /// `Locked`, `NotNewest`, `Gone`: a rollback says these before it locks or touches anything.
    pub fn is_before_the_first_change(self) -> bool;
    pub fn sentence(self) -> &'static str;         // ours, for a person
}
// StorageState gets: pub free: Option<u64>, pub total: Option<u64>   (`avail` and `total`, in bytes)

// proxmox/client.rs: `has_snapshots` becomes `!snapshots(..)?.all.is_empty()`, so that there is one reader
pub async fn snapshots(&self, owned: &Owned) -> Result<Snapshots, PveError>;
pub async fn can_snapshot(&self, owned: &Owned) -> Result<bool, PveError>;      // GET feature?feature=snapshot
pub async fn take_snapshot(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs>;
pub async fn roll_back(&self, owned: &Owned, name: &SnapshotName) -> Result<Upid, NotOurs>;   // without `start`
pub async fn drop_snapshot(&self, owned: &Owned, name: &SnapshotName, force: Force) -> Result<Upid, NotOurs>;
pub async fn settings(&self, owned: &Owned) -> Result<Settings, PveError>;               // GET config, with `pending`
pub async fn settings_of(&self, owned: &Owned, name: &SnapshotName) -> Result<Settings, PveError>;
pub enum Force { No, OnlyUnfinished }
/// `None` if Proxmox knows no such task (400, "no such task").
pub async fn task_if_known(&self, node: &NodeName, task: &Upid) -> Result<Option<TaskState>, PveError>;

// platforms/check.rs
pub const FOR_SNAPSHOTS: &str = "VM.Snapshot";     // not in REQUIRED_ON_POOL

// limits.rs
pub const DEFAULT_SNAPSHOTS: i32 = 2;
pub const MOST_SNAPSHOTS: i32 = 10;
// Limits gets: pub max_snapshots: i32

// snapshots.rs
pub struct SnapshotId(pub Uuid);  impl SnapshotId { pub fn name(self) -> SnapshotName }
pub enum SnapshotState { Taking, Ready, Broken, Undeletable }   // the API says "broken" for the last two
pub struct Snapshot { pub id: SnapshotId, pub system: SystemId, pub label: Option<String>,
                      pub state: SnapshotState, pub created_at: DateTime<Utc> }   // Debug without `label`
pub async fn list(db: impl PgExecutor<'_>, system: SystemId) -> Result<Vec<Snapshot>>;   // newest first
pub async fn count(db: impl PgExecutor<'_>, system: SystemId) -> Result<i64>;
pub async fn ask_take(tx: &mut Tx<'_>, system: &System, label: Option<String>, actor: Actor) -> Result<SnapshotId, ApiError>;
pub async fn ask_restore(tx: &mut Tx<'_>, system: &System, id: SnapshotId, actor: Actor) -> Result<(), ApiError>;
pub async fn ask_drop(tx: &mut Tx<'_>, system: &System, id: SnapshotId, actor: Actor) -> Result<(), ApiError>;

// jobs.rs: JobKind::{Snapshot, Restore, DropSnapshot} -> "snapshot_finished", "restore_finished", "drop_snapshot_finished"
// DropSnapshot needs #[sqlx(rename = "drop_snapshot")], as SetUp has its own.
// machines.rs: SystemState::Restoring -> "restoring"; Machine gets restore_unfinished: bool, and state() says
//   Failed for it when no job is there; MachineTiming gets lock: Duration (10 minutes): how long a lock is waited for
// machines/power.rs: switched off for a while; `wanted` and so the room stay. Sets power and power_since.
pub(super) async fn pause(tx: &mut Tx<'_>, system: SystemId) -> anyhow::Result<()>;
// machines/snapshot.rs: one call that begins a task, used by `take`, `roll_back` and `drop` instead of `act`
/// Notes under `asked` what was asked for, saved each time: before the call one more in `calls`, and `upid` and
/// `was_refused` forgotten; after it `upid`, or `was_refused` if that is certain (`is_answer`). Does not wait.
async fn ask(&self, job: &mut Running, proven: &Proven, call: impl Future<Output = Result<Upid, NotOurs>>) -> Result<(), StepError>;
/// How the task under `asked` ended. Waits at most `task_most` in one try, and then says `Retry`.
async fn asked_end(&self, job: &mut Running, proxmox: &Proxmox, node: &NodeName) -> Result<End, StepError>;
enum End { NoneNoted, Unknown, Ok, Failed(Why) }
```

`asked` is a note of its own. The note `task` of `work.rs` also has the tasks that switch the VM off: the good end of one of those must never pass for that of a rollback.

`Tx` stands for `Transaction<'_, Postgres>`. The three `ask_…` follow `rebuild::ask`: find the machine, lock the platform, lock the system, for `ask_restore` and `ask_drop` `set_up::go_ahead`, read again, then decide. A job's `data` has `{"snapshot": id}`, and for `restore` also `"was_stopped"`.

| Job | Steps forward | Back |
|---|---|---|
| `snapshot` | `prepare` → `take` → end | `tidy` |
| `restore` | `prepare` → `off` → `roll_back` → `check` → `start` → end | `restart` |
| `drop_snapshot` | `prepare` → `drop` → end | `tidy` |

The engine's limit is 5 minutes more than `timing.lock` for `prepare`, 10 minutes for `off`, and none for the others, since only they know whether a task still runs. They count their own waits: a lock that stays for `timing.lock` and refusals (`failed`) end in `Fail`. While Proxmox is away they wait. A step of going back must never `Fail`, since that is tried for ever: it always finds an end by itself.

**A lock** that is found where no task of ours was cut off is waited for, for `timing.lock`: it may be somebody's backup. If it is `rollback`, `snapshot` or `snapshot-delete`, its name is noted in the job's `data` as `lock`, for the admin's list.

| Route | Access | Answers |
|---|---|---|
| `GET /api/systems/{id}/snapshots` | SignedIn, `object`, `is_use: false` | 200 |
| `POST /api/systems/{id}/snapshots` | SignedIn, `object` | 202, 400, 404, 409 |
| `POST /api/systems/{id}/snapshots/{snapshot}/restore` | SignedIn, `object` | 202, 400, 404, 409 |
| `DELETE /api/systems/{id}/snapshots/{snapshot}` | SignedIn, `object` | 202, 404, 409 |
| `DELETE /api/admin/systems/{id}/snapshots/{snapshot}` | Admin | 202, 404, 409 |

## Review focus

1. **Can a VM with disks of two moments start?** Every way to `restore_unfinished = false`, and every start. Also in a later job, after `qm unlock`, and after a call that was refused.
2. **What proves that nothing was touched?** Only what task 4 lists. "No lock" is no proof.
3. **Is a call made twice** while the first task runs, however long that takes?
4. **Does every job end**, with the lock left behind, with the snapshot gone, with a VM that does not start? What can the person do then?
5. **`force`:** every condition for it, and that no foreign or complete snapshot can meet them.
6. **Does the room stay?** `wanted` through the whole of `restore`, also with a crash, a refusal and a blocked owner.
7. **Do the older things still hold?** Rebuild, leftovers, deletion and forgetting, the texts, and limits that are set without the new field.
8. **Does anybody but the owner see a label, or anybody but an admin a VMID?** Admin list, activity, logs, errors, Proxmox.

## Tasks

1 comes first, then 2. 3 needs both, 4 needs 3. 5 needs 3 and can run beside 4. 6 needs 3 to 5. 7 needs 2 and can run beside anything after it. 8 is the last.

### 1. [ ] The calls to Proxmox, and a Proxmox to try them on

**Files:** `web/server/src/proxmox/{client,types}.rs`, `src/platforms/check.rs`, `tests/common/proxmox.rs`, `tests/common/gate.rs`, `tests/{proxmox,proxmox_log,platforms,gate}.rs`.

The fake learns what the spec's section 2 says, with a comment on each point that names file and function in the source: the three changes, `GET feature`, `GET snapshot/{name}/config`, `GET tasks/{upid}/status` with 400 for an unknown one. A snapshot holds the settings **and the bytes of the disks**. New switches:

```rust
pub enum Snaps { Any, NewestOnly, None }
pub fn snapshots_can(&self, what: Snaps);              // default NewestOnly, as on ZFS
pub fn volumes_are_made_anew(&self, yes: bool);        // LVM-thin: cut off, the volume is missing, and a rollback fails there
pub fn cut_next_task_after(&self, disks: usize);       // leaves the lock and `snapstate`, as when a node dies
pub fn unlock(&self, vmid: u32);                       // `qm unlock`
pub fn hide_snapshot(&self, vmid: u32, name: &str);    // on the volume, but not in Proxmox's list
pub fn others_task(&self, vmid: u32, lock: &'static str) -> impl FnOnce();  // locks the VM; the list of tasks does not show it
pub fn forget_tasks(&self);                            // their status is "no such task"
pub fn set_free(&self, storage: &str, free: u64, total: u64);
/// For each volume the moment that its content is of; a start notes them.
pub fn started_with(&self) -> Vec<BTreeMap<String, Option<String>>>;
```

Deleting does what `snapshot_delete` does: lock first, then each disk, and **an error leaves the lock**, unless `force=1`. `tasks_take` of today makes tasks slow, also longer than `task_most`. `take_snapshot` and `remove_snapshot` stay: they are the foreign ones. The fake's check of rights covers the new calls.

A test's end, for all files that start VMs with snapshots: `never_two_moments(&fake)`: in every entry of `started_with` both disks are of the same moment.

- `a_snapshot_is_taken_without_memory`: the call has `vmstate=0`, a name of 35 characters that begins with `tcw`, and a description without the system's name.
- `the_list_says_which_one_is_the_newest`: none, one, three, one that is unfinished, a foreign one that is later, a foreign one with the same second; after an admin went back to an older one, none is the newest. `current` is never one of them; an answer without `current` is `Broken`.
- `going_back_returns_both_disks_and_the_settings`: bytes written afterwards are gone, `cores` is of then, the description and `unused0` are of now.
- `an_older_one_is_refused_and_nothing_has_changed`: `Why::NotNewest`, no lock, a running VM still runs. With `Any` it works.
- `a_cut_leaves_a_lock`: one disk is of then and one of now; every change is refused until `unlock`; then a second rollback makes both of then. With `volumes_are_made_anew` it fails again and locks again.
- `an_unfinished_one_is_deleted_only_with_force`: without it the task fails and the lock `snapshot-delete` is there; after `unlock`, with it, the entry and the lock are gone.
- `why_a_task_failed`: each text of the spec's section 13.7, as the source has it, gives its `Why`; "Failed to obtain guest migration lock" is transient; a text with a VMID and a storage gives `Other`, and is in no `Debug` and no sentence.
- `settings_that_differ`: `net0` with another tag, `hostpci0` on either side, `scsi2`, a disk of another size, a change that is pending: their names. A new `vmgenid`, `meta`, `unused0`, `cores`: nothing.
- `no_snapshot_call_without_a_fresh_proof`: a proof that is too old, and one for another platform, make no call.
- `the_check_warns_without_the_right`: without `VM.Snapshot` there is one *warning* with the `pveum` command and the role as `TripleCVMs`, and no error; with it, none. Platforms with only the 13 rights of today can still be added.
- `tests/gate.rs`: the gate lets the three changes through only for a VM of this run and a name of the form `tcw` + 32 hex, with exactly `snapname`, `vmstate=0` and `description`, and `GET snapshot/{name}/config`. `force=1` only for a name whose deletion without it went through this gate before in this run, and once for each. `nightly`, `vmstate=1` and `start=1` stay refused.

### 2. [ ] The table and the limit

**Files:** `migrations/0021_snapshots.sql`, `src/limits.rs`, `src/routes/limits.rs`, `src/snapshots.rs` (types, `list`, `count`), `src/lib.rs`, `static/admin.js`, `tests/{db,limits,tokens,authority}.rs`, `web/e2e/page/tests.mjs`.

`Fields` and `GroupFields` get `#[serde(default)] max_snapshots: Option<i32>`. A deserializer of its own refuses `null`. `None` keeps the row's value, read in the same transaction with the row locked. Without a row it is what applies now: `limits::of` for a user, the default's for a group. The version of a state includes the new number.

- `db.rs`, `the_newest_migration_can_be_taken_back`: on a database with rows in `limits`, `group_limits` and `jobs`, the README's SQL runs, the rows are as before, and the migration can be applied again.
- `limits_have_a_number_of_snapshots`: default 2; a user's own beats the groups'; of two groups with 1 and 5 it is 5; 0 and 10 are good; -1, 11 and `null` are 400.
- `limits_without_the_new_number_keep_it`: a `PUT` as version 0020 sent it leaves 5 at 5, for everybody, a group and a user; a user without a row whose group allows 5 gets 5, not 2; a group without a row gets the default's.
- `/api/limits` (own) has `max_snapshots`.
- Page: the field "Snapshots for each system", with the hint "0 switches them off. Each can grow to the size of the system's disks: with 2, a system may take three times its space."; 320 px, keyboard, light and dark.

### 3. [ ] Take and delete

**Files:** `src/snapshots.rs`, `src/machines/snapshot.rs` (new), `src/machines/work.rs`, `src/jobs.rs`, `src/machines.rs`, `src/routes/{mod,snapshots}.rs`, `src/routes/systems.rs`, `tests/snapshots.rs` (new), `tests/access.rs`.

`ask_take`, in this order, each a 409 with its own text: no machine of ours; never ready; between two moments; its set-up has not begun (it does **not** call `go_ahead`, which would give up the repositories); `max_snapshots` is 0; as many as allowed (broken ones count); leftovers of a rebuild (another text if one of them has an `error`). It adds the row and the job. The label: trimmed, none if empty, at most 60 characters, otherwise checked as a system's name. `ask_drop`: 409 while the machine is between two moments.

`prepare` of `snapshot`: `look`, disks as saved, right on the pool, `can_snapshot`, at least 10% free (`free * 10 >= total`) on each storage that is named in `scsi0` and `scsi1`; one that the token may not ask counts as good. It removes `ready` rows whose snapshot is gone.

`take` and `drop`, each try:

1. `asked_end`. Still running: `Retry`, no call.
2. The list. `take`: there and complete → `ready`, end. `drop`: not there → the row goes, end.
3. If a call was made before in this job: `Fail`, with `Why::sentence` (**one task for each request**). Only if no name of a task was noted, the VM is not locked, and none of ours runs, the call never arrived or did nothing: go on, up to four calls.
4. `look`, `ask`.

`drop` uses `Force::OnlyUnfinished` if the row is `undeletable` **and** the list shows it with `snapstate` in the same try. Otherwise `Force::No`.

`tidy` never needs the lock to be gone. It reads the list with a proof, without `look`:

- not there → the row goes;
- there and complete → `ready`;
- there and unfinished → `broken`; but `undeletable` if this job's deletion without force has a noted end that is bad, and the lock is `snapshot-delete`. One that is `undeletable` stays so until it is gone.

`state()`: for `snapshot` and `drop_snapshot` as if there were no job, like `SetUp`. `step` still shows. Look through every place that takes "has a job" for "cannot be used".

- `one_is_taken_while_the_system_runs`: 202, then `ready`; the state is `running` throughout, a terminal opened before still answers, `machines.wanted` never changes, the fake has `tcw…` and no memory.
- `one_is_taken_of_a_stopped_system`: it is not started for it.
- `no_more_than_allowed`: the third is 409 with "2"; after deleting one it works; two requests at once at the limit leave exactly one more row.
- `with_a_limit_of_0_none_is_taken_but_old_ones_can_be_deleted`.
- `a_set_up_that_waits_is_not_given_up`: 409, and the repositories are cloned later.
- `without_the_right_the_page_can_say_why`: `error` has the spec's text, the row is gone, and no `POST snapshot` was made. The same for a storage that cannot, and with 9% free on the storage of `scsi0` while that of `scsi1` has room.
- `a_refusal_is_not_repeated`: one `POST snapshot`, no row, `error` has our sentence for "no space", and nothing that the fake said.
- `a_task_that_takes_longer_than_the_engine_waits`: for `take` and `drop`, tasks of three times `task_most`: exactly one call each, and a good end. With a restart of the service in the middle as well.
- `a_crash_at_any_point_takes_exactly_one`: for each call of the job, stop the service there and start another; one snapshot in the fake, one `ready` row. The same with the answer to the call lost.
- `one_that_was_cut_off_is_broken`: cut after one disk: the job has ended, the row is `broken`, the system runs. The admin's list has `lock: "snapshot"` and the VMID; the owner's text has neither. After `unlock`, Delete: it fails, the lock is back, exactly one `DELETE`, the job has ended. After a second `unlock`, Delete: `force=1`, and row, entry and lock are gone.
- `force_is_never_for_anything_else`: a complete one whose deletion is refused for replication: no lock, still `ready`, and the next try has no `force`. A row that is `undeletable` but complete in the list: no `force`. A foreign one that is unfinished: never touched.
- `a_backup_is_waited_for`: `others_task(…, "backup")`: no call while it lasts; it ends within `timing.lock`: done. It lasts longer: the job ends, the row of one that was to be taken is gone, and **nowhere is `qm unlock` or `lock`**, neither for the owner nor for the admin.
- `a_deleted_one_is_gone`: rows and fake agree; one that somebody removed in Proxmox before ends well too; a foreign one with nearly the same name is still there.
- `the_label_stays_here`: a label `label-that-must-not-leak` is in no call to the fake, no activity row, no job, no line of the log and not in the admin's list; it is in the owner's.
- `tests/access.rs`: the five routes in the matrix. Another user, a manager, an admin on the owner's routes and an API token get what they get for a system. A snapshot of another system under one's own id is 404.

### 4. [ ] Go back

**Files:** `src/machines/{snapshot,work,power,rebuild}.rs` (it shares `is_as_saved`), `src/snapshots.rs`, `src/machines.rs`, `src/routes/systems.rs` (start), `src/routes/snapshots.rs`, `tests/{restore,restore_crash}.rs` (new).

`ask_restore`: the exact name of the system as for deletion (400), row `ready` (409), the last row of the system (409, "Delete the newer ones first"). It does **not** ask for a credential that is let in.

Of a machine that is between two moments it allows the same. Starting, rebuilding and taking one are 409 then: "Going back was cut off. Go back again, or delete the system."

- `prepare`: `look`, right, list: there, complete, `is_newest`. Not there: the row goes, "That snapshot is no longer in Proxmox". Not the newest: one of the spec's two texts. `is_as_saved` for the present disks. `settings_of(name).differences(settings())` is empty; else the spec's text with their names. All of this **before** anything is switched off.
- `off`: `power_off(Gently)`. Then in **one** transaction, as `Next.tx`: `terminal::withdraw_all`, `ports::end_all`, `power::pause`, `restore_unfinished = true`. The job notes `was_unfinished`, what the column was before, and as the first thing in this step `off_begun`. Afterwards `hub.disconnect_system`.
- `roll_back`, each try:
  1. `asked_end`. Running: `Retry`. Ok: to `check`.
  2. **Give up** if the lock is `rollback` and no task of ours runs; another lock stays for `timing.lock`; the VM runs; the snapshot is gone or unfinished; four calls were made; or the only call has `was_refused` or failed with `is_before_the_first_change`.
  3. When it gives up: **nothing was touched** only if all of this holds: not `was_unfinished`; no call was made, or just one that has `was_refused` or failed with `is_before_the_first_change`; the lock is not `rollback`. Then `restore_unfinished = false` is committed, and `Fail` with "Nothing was changed: " and the sentence. Otherwise the column stays, and `Fail`, cut off.
  4. Otherwise `look`, `ask`.
- `check`: `look` with a new proof; `scsi0` and `scsi1` as saved; `differences` to the snapshot's settings is empty. Then `Change::Protection(true)`, `Cores` and `MemoryMib` as in the row, always, without asking what they are. Then `restore_unfinished = false` and the note `went_back`, in one transaction. If something is not so: `Fail`, cut off.
- `start`: not if `was_stopped` or the owner is blocked: `power::save(Stopped)`, end. Otherwise `runs`, then `power::save(Running)`. After four refusals, or 10 minutes of our own counting: `Fail`, "The system went back, but could not be started."
- `restart` (back) always ends by itself:
  - `restore_unfinished`: no question to Proxmox. `power::save(Stopped)`, end.
  - no `off_begun`: nothing was done, end.
  - `went_back`: ask what the VM does, save that, end.
  - otherwise: `runs` if it ran before and the owner is not blocked, with the same count, then save what it does, end.

`power::save` clears nothing of the column. `error()` in `routes/systems.rs` shows a machine with it the text "Going back was cut off…", whatever job was the last, and after it the sentence of the last attempt to go back, if that failed for a reason of its own. "Nothing was changed" is never said of such a machine: `prepare` leaves it out too.

Every test here ends with `never_two_moments`.

- `a_system_goes_back`: bytes on both disks written after the snapshot are gone and those before are there; it runs; the connector calls with the same credential; `state` goes `running`, `restoring`, `starting`, `running`; each step is seen; the snapshot is still there, and works a second time.
- `it_is_off_and_marked_before_proxmox_is_asked`: at the first `rollback` the shutdown has ended, the column is true in the database, and the call has no `start`.
- `switching_off_by_force_is_no_rollback`: the system does not shut down, so that its plug is pulled; the service stops before the first `rollback` and starts again: there is one `rollback`, and both disks are of then.
- `the_room_is_kept`: with a platform that is full, another start is refused at every step, and the system runs at the end.
- `a_stopped_system_stays_stopped`, `a_blocked_owners_system_is_not_started`.
- `only_the_newest`: an older one is 409. A foreign newer one, and one that an admin went back past: two texts, and the VM was never stopped.
- `settings_that_were_changed_since`: a new disk `scsi2`, `net0` with another VLAN, `net0` without `firewall=1` in the snapshot, `hostpci0` set or removed since: refused, the setting's name in the text, the VM was never stopped, and no change was made to it. With `hostpci0` in **both** it goes back and runs. With an unused disk that nobody knows it goes back as well.
- `a_refusal_changes_nothing`: `hide_snapshot`, so that only the rollback notices: the system runs again with all its bytes, `error` says "Nothing was changed", exactly one `rollback`. The same for a call that is refused with 403.
- `an_error_that_proves_nothing`: a task that fails with an unknown text and leaves no lock: four calls, then between two moments, and no "Nothing was changed".
- `unlocked_and_then_refused`: cut after one disk, the job ends; `unlock`; `hide_snapshot`; the owner goes back again: refused before anything. Still between, **not started**, no "Nothing was changed".
- `unlocked_and_then_not_allowed`: the same with the right taken away, and with the snapshot removed, instead of `hide_snapshot`.
- `unlocked_while_the_service_was_away`: the service stops while the task runs; cut; `unlock`; the service starts: it asks for the task's end, goes back again, and both disks are of then.
- `an_admin_switches_it_on_in_between`: after a cut and `unlock` the VM runs: the service neither calls nor starts, and ends.
- `a_task_that_takes_longer_than_the_engine_waits`: three times `task_most`, with and without a restart of the service: **exactly one** `rollback`.
- `a_task_that_proxmox_has_forgotten`: `forget_tasks` during a restart: it goes back once more, and ends well.
- `cut_off_between_the_disks`: the job ends, `failed` with the spec's text; start, rebuild and a new snapshot are 409; so is deleting that snapshot; the admin's list has `lock: "rollback"`. After `unlock` the owner goes back again: both disks of then, stopped; then it starts. On a storage with `volumes_are_made_anew`: the second try ends as the first, with one call; after the volume is there again it works.
- `it_can_be_deleted_then`: cut, `unlock`, delete the system: all gone.
- `it_went_back_but_does_not_start`: the fake refuses `start`: after four tries the job has ended, the state is `stopped`, the text says so, the column is false; it can be started, stopped and deleted.
- `terminals_and_ports_end`: their credentials and cookies are gone before the first `rollback`; a port keeps its address; the credential of an old terminal for shared memory is refused afterwards.
- `a_shut_out_system_goes_back_and_stays_shut_out`: its old credential is refused after going back, and still after a restart of the service.
- `the_settings_are_those_of_the_service`: cores, memory and protection in the snapshot differ: put right before the start.
- `restore_crash.rs`, `a_crash_at_any_point`: stop the service at each call and each saved step, for running and stopped systems. At the end both disks are of then, and the system does what it did before. `an_answer_that_is_lost`: the same.

### 5. [ ] Rebuild, delete, admin

**Files:** `src/machines/{rebuild,delete,leftover}.rs`, `src/routes/{systems,snapshots}.rs`, `src/reconcile.rs`, `tests/{rebuild,leftovers,delete_vm,forget_system,reconcile,browser,systems}.rs`.

`may_be_forgotten`: an unfinished job of the three kinds is given up like a deletion if Proxmox `is_away`, and only then; and the three kinds join `stop` and `setup` in the query for the last job. `list_all` gets `lock`, from the `data` of the last job if that is of the three kinds and has failed.

- `a_system_with_snapshots_is_not_rebuilt`: 409 at once with their number and what to do; no job, nothing switched off. A foreign one ends the job as today, with today's text (`tests/rebuild.rs`, `tests/browser.rs` and `tests/leftovers.rs` keep their assertions).
- `after_deleting_them_it_is_rebuilt`, and the old system disk is destroyed.
- `none_is_taken_while_a_leftover_is_there`: 409, and it works once the leftover is gone.
- `deleting_a_system_takes_its_snapshots_with_it`: with two of ours and one foreign: VM, disks, snapshots and rows gone. With a job for a snapshot under way: 409.
- `forgetting_a_system_forgets_its_snapshots`: rows gone, no call.
- `a_dead_server_with_a_snapshot_under_way`: for each of the three kinds, Proxmox away in the middle of the task: before 10 minutes 409; after them the system can be forgotten, and the job changes nothing any more when Proxmox is back.
- `a_deleted_snapshot_does_not_hide_a_failed_deletion`: the deletion of the system fails, a snapshot is deleted: it can still be forgotten.
- `an_admin_sees_how_many_and_deletes`: `snapshots: [{id, created_at}]` in the list, no label; the deletion is in the activity log with the admin as who did it. An admin cannot take one or go back, also not on their own route.
- `a_blocked_users_system_is_stopped_after_its_snapshot`: a user who is blocked while the job runs: it is stopped within the next look.

### 6. [ ] The page

**Files:** `static/{manage,systems,admin,app}.js`, `static/index.html`, `static/app.css`, `web/e2e/page/tests.mjs`, `tests/browser.rs`.

A part **Snapshots** in a system's settings, above *Rebuild*: the spec's sentence that it is no backup; "Take a snapshot" with an optional name; the list, newest first, with name, time, age, and "Go back" (only the newest that is ready) and "Delete". Not shown for a system that was enrolled by hand, nor with a limit of 0 and an empty list. A broken one says that it is not complete. A system between two moments has "Go back" and "Delete this system", and no start, rebuild or new snapshot. In `systems.js` the state `restoring` with its steps ("Checking the snapshot", "Switching it off", "Going back", "Checking the machine", "Starting it"), and lines for `snapshot` and `drop_snapshot`. The new functions go into the list in `canRun`.

The dialog for going back is dangerous, wants the system's name, and says: which one, with its time and age; that all since then is lost, in `/workspace` as well; that the snapshot stays; that terminals end; that updates are gone, and that secrets deleted from files are there again. The dialog for deleting a system names the number of snapshots. The part for *Rebuild* says that they have to go first, and its button is off meanwhile.

- `a_snapshot_from_the_first_click_to_going_back`: with the real service and the fake: take, see "Taking a snapshot", change a file, go back, the file is as before.
- `the_page_says_what_a_snapshot_is_not`: the sentence is visible without a click.
- `only_the_newest_can_be_gone_back_to`: two of them: one button, and at the other the reason as text, not only as a tooltip.
- `at_the_limit_the_page_says_so`, `a_broken_one_can_only_be_deleted`, `after_a_cut_it_can_go_back_again`.
- `loading_anew_in_the_middle_shows_the_step`; `an_error_stays_until_the_next_try`.
- A label `<img src=x onerror=…>` is text, in the list and in the dialogs.
- 320 px, light and dark, only by keyboard; the focus is on the list after a deletion; a screen reader hears the change of state once.
- Admin > All systems: number and age, "Delete" for each with a question first. With `lock`: the spec's text, which says to look for running tasks first and has `qm unlock` last. Without `lock` the words `qm unlock` are nowhere on the page.

### 7. [ ] Terraform and the README

**Files:** `web/terraform/internal/service/things.go`, `internal/provider/limits.go`, their tests, `web/terraform/README.md`, `web/README.md`, `web/proxmox/README.md`.

`LimitValues` gets `MaxSnapshots *int32` with `json:"max_snapshots,omitempty"`; in the resources `max_snapshots` is optional and computed, from 0 to 10. `Is` compares it only if it was sent.

- `program_test`: without the attribute no field is sent, and the next plan is empty with a value that the page has set; with 0, 0 is sent; 11 fails in the plan. A state from the provider before this version makes no plan. An older service, which refuses the field: the error names the version that is needed.
- README: a chapter **Snapshots** for users (what comes back and what does not, as in the spec's table; that it is no backup; to stop the system first if in doubt; to update after going back; the way out after a break-in) and for operators (the right, storages, space: up to `1 + max_snapshots` times the disks, what to look at before `qm unlock` and that the service sees only its own tasks, the repair on LVM-thin after a cut (`lvcreate -kn -n VOLUME -s VG/snap_VOLUME_NAME`, then `qm unlock`, then go back again), what `force` can leave on which storage, foreign snapshots, that `sanoid` and the like have to leave these disks out, that backups are still needed).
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
6. Kill the rollback's task worker, on the node, in the middle, with disks large enough. What is locked, and what does the task's status say? The system must be "Failed" and off. Then `qm unlock` and go back again: are both disks of then?
7. The same while one is being taken. Delete it: does it fail and lock as read? After `qm unlock` delete it again: does `force=1` work, and what does `zfs list -t snapshot` or `lvs` show then?
8. Restart the service during each of the three.
9. Delete a system with two snapshots, and look with `zfs list -t all` or `lvs`: nothing with its VMID is left, and the template is untouched.
10. Compare the exact words of each refusal with those that `Why` knows. Go back once with a system that nobody touched: `differences` must be empty.
11. Rebuild after deleting the snapshots; the old disk goes away.
12. If there is one: the same on LVM-thin, and on ZFS without thin provisioning with little room. How does it say "no room"?
13. At the end the VMs, snapshots and pool entries that the test made are gone.
