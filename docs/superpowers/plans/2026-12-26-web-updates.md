# Updates: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Systems update themselves in windows, at start and in emergencies, an admin sees how they are, and Triple-C Web updates itself to signed releases.

**Architecture:** One Python file, the kit, does the work inside a VM and is sent there by the service through the agent and the VM's Docker socket. `updates/` holds rules, facts and the worker that finds what is due; `machines/update.rs` holds the steps of one new kind of job. `Hub::agent` is the one door. The updater is a separate Python program on the server's host.

**Spec:** `docs/superpowers/specs/2026-12-26-web-updates-design.md`. It decides everything that is not said here.

## Three pull requests

| | What it brings | Tasks | Migration |
|---|---|---|---|
| **A. See and update** | The page, "Update now", windows, putting off. The most useful one: without it nobody knows what is old | 1–3, 6–11 | "updates" |
| **B. Enforce** | The door, updates at start and of new systems, emergencies, notifications | 12–15 | "emergencies" |
| **C. Triple-C itself** | Releases, the updater, the restart of its host | 4, 5, 16, 17 | "service_update" |

C needs nothing from A or B. **Migrations are numbered in the order of merging**, from 0023 on; 0024 is also planned for something else. The numbers below are examples.

## What can be built now, beside snapshots

| Task | Now? | Shared files |
|---|---|---|
| 1. The kit | **yes** | `web.yml`, one step |
| 2. Windows | **yes** | `lib.rs`, one line |
| 3. Facts | **yes**, after 1 and 2 | none |
| 4. Releases | **yes**, dry runs only | `web.yml`, one step |
| 5. The updater | **yes**, after the format in 4 | none |
| 6–15 | **no**: `jobs.rs`, `machines.rs`, `machines/{work,create,rebuild,snapshot}.rs`, `routes/{mod,systems}.rs`, the pages, the constraint `jobs_kind_check` | many |
| 16 | **no**: migration, `main.rs`, `routes/mod.rs`, README | few |

One agent can do 1, another 2 and then 3, another 4 and then 5.

**After task 1 the controller tries the kit on a real VM (task 1b), before anybody starts with 6.** All of A and B rests on it.

**Nothing waits for the user's answer about the signing key.** The public key is a line in the updater's configuration, and tests make their own. Only the first real release needs the real one. That release comes after task 16, so that every release knows how to start held.

## Global constraints

- **The kit gets no secret**, and nothing of a request gets into a script. Values are arguments of their own.
- **What a system says is untrusted:** at most 8 KiB, closed fields, words from our lists. Never in a log, an error or an activity entry.
- **A VM is started only by `MachineWork::runs`.** The kit's restart comes from inside the VM and starts nothing at the platform.
- No update of a system with `restore_unfinished`, of a blocked owner, or beside another job. One job for each system, as the engine has it.
- `machines.wanted` does not change during an update.
- **Installing begins within the time given, or never; and once it has begun, nothing of ours interrupts it.** The door opens, and a job ends, only after the kit has ended or was called off, or after the VM was switched off.
- **Docker and containerd are updated by the kit, last of all, and then the VM restarts.** No live restore anywhere. `apt.conf` stays as it is.
- No package names in the admin's list, in logs or in activity, except those that an admin named in an emergency.
- Nothing is rebuilt and no snapshot is taken by itself.
- Nothing of Proxmox outside `MachineWork`. No new right there, and no change in the connector, the agent, the image, the template or `app/`. No new dependency.
- Time comes from the database's clock, and tests set it. No test waits for a real window. No test gives a slow machine less than two seconds for something that has to happen; tests wait for things and do not assume them.
- Tests first, named as sentences. Each new check is taken out once in a scratch copy, and the report names the test that fails then. Own Postgres container (`postgres:18-alpine`, `TCW_TEST_DATABASE_URL`), `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`. The jobs' tests once more under `ulimit -Sn 1024`.
- Pages: light and dark, phone, keyboard, screen reader; no redesign. In shared files add, do not move or reformat.
- Public repository: no real addresses, names, VMIDs or accounts. `192.0.2.x`. Test keys are made in the test and never committed.
- Docker for tests: names `tcw-upd-<task>-*`, memory limits, no port on the shared bridge, removed afterwards, no prune.

## Interfaces

### The kit

`web/server/src/updates/triple-c-update`, Python 3 with its standard library only. `updates::kit()` gives it as it is sent, without comments and docstrings, at most 48 KiB. A test compares both as Python understands them. Verbs:

| | |
|---|---|
| `check [--need NAME[=VERSION]]…` | everything below; takes some seconds |
| `state` | without `vm`, `workspace`, `old_runs`, `still_old`, `works`, `free_mib`, `boot_free_mib`, `needs` |
| `prepare [--need …]` | starts a unit and returns; over when `preparing` is false. With `--need` the lists are fetched if they are older than an hour, otherwise than 20 |
| `run ID BOOT SECONDS` | begins before `clock` is SECONDS in the start with the id BOOT, or never |
| `cancel ID` | `run.step` is then `cancelled` or `installing`, or it had ended already. An unknown ID is remembered |
| `_prepare`, `_run ID`, `_restart`, `_repair`, `_mend`, `_kernel` | only its own units call them |

It gets there with `send.py`, which `python3 -I -c` runs with the kit in the variable `KIT`.

Exactly one line of JSON on stdout:

```json
{"kit": 1, "boot": "<boot id>", "clock": 5120, "at": 1798250000, "preparing": false,
 "vm":        {"release": "26.04", "kernel": "7.0.0-48", "kernel_new": "7.0.0-56", "kernel_failed": null,
               "docker": "29.1.3-0ubuntu4.1", "docker_ce": false,
               "waiting": 12, "security": 3, "kept_back": 1, "held": 0, "lists_at": 1798240000},
 "workspace": {"release": "26.04", "claude": "2.1.0",
               "waiting": 40, "security": 9, "kept_back": 0, "held": 1, "lists_at": 1798240000},
 "old_runs": true, "still_old": false, "works": false, "free_mib": 9000, "boot_free_mib": 700,
 "prepared_at": 1798249000, "prepare_failed": null,
 "needs": [{"name": "openssl", "is": "met"}],
 "run": {"id": "<uuid>", "step": "installing", "count": 12, "repairs": 0, "stayed": null, "result": null}}
```

- `step`: `waiting`, `installing`, `restarting`, `cancelled`, `ended`.
- `result` and `prepare_failed`: `ok`, `no_network`, `no_room`, `locked`, `source`, `dpkg`, `cut_off`, `failed`, `interrupted`, `workspace`, `no_restart`. With `source` the rest was updated. `interrupted`: a cut has left `dpkg` in the middle; only a `run` finishes that. `workspace`: the VM was updated, and Docker did not say what is with the workspace, or it does not run. `no_restart`: all is installed, and the VM did not restart within 20 minutes.
- `stayed`: how many of the planned packages are not there in the planned version. `null` if nobody could ask the workspace. **For a window, a start and "Update now" a system is updated only if `result` is `ok` or `source` and `stayed` is the number 0. For an emergency for all updates only with `ok`**, since nobody knows what a source has that does not answer.
- `old_runs`: something old runs, and a restart would help. `still_old`: it was restarted for that, and it looks old again.
- `works`: a process `claude` without a controlling terminal runs in the workspace.
- `needs[].is`: `met`, `absent`, `held`, `not_offered`, `old`. The worse one of VM and workspace.
- `lists_at`: when **all** package sources answered the last time; `null` as soon as one did not. The kit then asks them again each time.
- `kept_back` counts what is newer and would not be installed, those on hold (`held`) among them. A run says `ok` all the same.
- `waiting` counts what `apt-get -s upgrade --with-new-pkgs` would install.
- A part that cannot be read is `null` and never a guess.
- Its files, root only, each written to a new name and renamed: `/usr/local/lib/triple-c/triple-c-update`; `/var/lib/triple-c-update/{state.json,lock,archives/}`; `triple-c-update-repair.service`, enabled only while a run is not finished; `triple-c-update-kernel.service`, enabled only while a new kernel is being tried; `/etc/default/grub.d/90-triple-c.cfg`.
- Beginning, `cancel` and the end of the time take `lock` (`flock`). Whoever has it first decides.

### Tables

```sql
-- 0023_updates.sql
-- When updates are installed. Of a user, of a group, or of everybody if both are null.
CREATE TABLE update_windows (
    id         uuid PRIMARY KEY,
    user_id    uuid UNIQUE REFERENCES users ON DELETE CASCADE,
    oidc_group text UNIQUE,
    -- People cannot choose their own.
    enforced   boolean NOT NULL DEFAULT false,
    at_start   boolean NOT NULL DEFAULT true,
    -- Monday is 1, Tuesday 2, Wednesday 4, and so on.
    days       integer NOT NULL CHECK (days BETWEEN 1 AND 127),
    starts     time NOT NULL,
    minutes    integer NOT NULL CHECK (minutes BETWEEN 60 AND 720),
    zone       text NOT NULL,
    CHECK (user_id IS NULL OR oidc_group IS NULL),
    CHECK (user_id IS NULL OR NOT enforced)
);
CREATE UNIQUE INDEX update_windows_everybody ON update_windows ((true))
    WHERE user_id IS NULL AND oidc_group IS NULL;
INSERT INTO update_windows (id, days, starts, minutes, zone)
    VALUES (gen_random_uuid(), 127, '03:00', 120, 'UTC');

CREATE TABLE system_updates (
    system_id     uuid PRIMARY KEY REFERENCES systems ON DELETE CASCADE,
    -- As the system said it, after our check.
    facts         jsonb,
    checked_at    timestamptz,
    -- The last run that ended well.
    updated_at    timestamptz,
    -- Look at it before anybody gets in: it was off since, or its disk is another one.
    off_since     timestamptz,
    put_off_since timestamptz,
    -- The start of the last window in which it was due and had no turn.
    no_turn_at    timestamptz,
    failure       text,
    failed_at     timestamptz,
    try_again_at  timestamptz,
    terminals_ended integer
);
ALTER TABLE platforms ADD COLUMN updates_stopped_at timestamptz;

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot', 'update'));

-- 0024_emergencies.sql
CREATE TABLE emergencies (
    id         uuid PRIMARY KEY,
    -- [{"name", "version"}], or null for all updates.
    packages   jsonb,
    -- Null for everybody.
    oidc_group text,
    reason     text NOT NULL,
    created_by uuid REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    deadline   timestamptz NOT NULL,
    ended_at   timestamptz
);
CREATE TABLE emergency_systems (
    emergency_id   uuid REFERENCES emergencies ON DELETE CASCADE,
    system_id      uuid REFERENCES systems ON DELETE CASCADE,
    done_at        timestamptz,
    let_through_at timestamptz,
    PRIMARY KEY (emergency_id, system_id)
);

-- 0025_service_update.sql
-- What admins wish. The updater on the host reads this row and trusts nothing in it.
CREATE TABLE service_update (
    id               integer PRIMARY KEY CHECK (id = 1),
    enabled          boolean NOT NULL DEFAULT false,
    critical_at_once boolean NOT NULL DEFAULT false,
    -- The server itself, in the same window, if it asks for it.
    restart_host     boolean NOT NULL DEFAULT false,
    -- Before the systems' window, so as not to stop the service in the middle of that.
    days    integer NOT NULL DEFAULT 127 CHECK (days BETWEEN 1 AND 127),
    starts  time NOT NULL DEFAULT '02:00',
    minutes integer NOT NULL DEFAULT 60 CHECK (minutes BETWEEN 60 AND 720),
    zone    text NOT NULL DEFAULT 'UTC',
    asked_at timestamptz,
    -- The updater writes this: its version, when it last looked with success, what there
    -- is, what came of it, and since when the server needs a restart.
    status   jsonb
);
INSERT INTO service_update (id) VALUES (1);
```

`jobs_kind_check` takes in what is there at the merge: if `0022` or a later one adds a kind, it goes into this list too. A test reads the constraint and compares it with `JobKind`.

Each migration gets its SQL for going back in the README, "only while no later migration was applied":

```sql
-- 0023, with the service stopped
DELETE FROM jobs WHERE kind = 'update';
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot'));
ALTER TABLE platforms DROP COLUMN updates_stopped_at;
DROP TABLE system_updates, update_windows;
DELETE FROM _sqlx_migrations WHERE version = 23;
-- 0024
DROP TABLE emergency_systems, emergencies;
DELETE FROM _sqlx_migrations WHERE version = 24;
-- 0025
DROP TABLE service_update;
DELETE FROM _sqlx_migrations WHERE version = 25;
```

### Rust

```rust
// updates/window.rs. No table: works on values, and on the database only for its time zones.
pub struct Window { pub days: Days, pub starts: NaiveTime, pub minutes: u16, pub zone: Zone }
pub struct Row { pub window: Window, pub enforced: bool, pub at_start: bool }
pub struct Rule { pub windows: Vec<Window>, pub at_start: bool, pub from: From } // From: Enforced | Own | Everybody; Group with task 11
pub struct Turn { pub starts_at: DateTime<Utc>, pub ends_at: DateTime<Utc> }
pub fn which(everybody: &Row, own: Option<&Row>) -> Rule;   // task 11 adds groups, and From::Group
/// Those that are not over at `from` and begin before `until`.
pub async fn turns(db, windows: &[Window], from: DateTime<Utc>, until: DateTime<Utc>) -> Result<Vec<Turn>>;
/// The last turn that begins within seven days of the first putting-off.
/// Never the turn in which it is put off. If none is left in that time: the next turn, if an
/// admin has enforced the days; otherwise the end of the seven days itself, for 2 hours, then
/// the same hour of each day. Nobody but the admin can move it.
pub async fn last_turn(db, rule: &Rule, put_off_since: DateTime<Utc>, now: DateTime<Utc>) -> Result<Turn>;

// updates/facts.rs
pub fn read(said: &[u8]) -> Result<Said, Unreadable>;   // Unreadable says nothing of what was in it

// updates/send.rs
pub async fn ask(agent: &AgentClient, verb: Verb) -> Result<Said, NotAsked>; // in the background, not a use

// updates.rs
pub async fn is_in_use(state: &AppState, system: SystemId) -> InUse;    // Yes | No | Unknown, which counts as yes
pub async fn ask_update(tx, system: &System, why: Why, actor: &Actor) -> Result<JobId, ApiError>;
pub enum Why { Asked, Window { last: bool, ends_at: DateTime<Utc> }, Start, Emergency }

// hub.rs (B)
/// Refuses while the door is closed. What it gives out belongs to this opening of the door:
/// `close` ends its streams and commands, and it opens no new ones.
pub fn agent(&self, system) -> Result<AgentClient, ApiError>;
pub(crate) fn agent_behind(&self, system) -> Result<AgentClient, ApiError>; // for jobs and looks of the service
/// Nothing new is opened; what is open goes on.
pub fn bar(&self, system: SystemId, why: Closed);
/// The same, and ends what is open.
pub fn close(&self, system: SystemId, why: Closed);
pub fn open(&self, system: SystemId);
```

The types for time are chrono's, which the crate has already, without `chrono-tz`.

### The job `update`

| Step | What it does | If it does not work |
|---|---|---|
| `look` | Connected? Allowed (constraints above)? `Window`: is the turn still open for 20 minutes? | not connected: end, nothing changed |
| `prepare` | `prepare`, unless that is less than 2 hours old. Nothing waits and nothing old runs: done | `interrupted`: go on, only `run` can repair that. `workspace`, for example because it is stopped: go on too, `run` updates the VM all the same and says `workspace`, which is not ok. Otherwise saves the failure, end. **No terminal was ended, no door closed** (except at start) |
| `close` | `Window`: waits for one of its places. Who works? B: `bar`, so nothing new is opened. Looks once more who works, unless `last`, `Asked`, `Start` or `Emergency`. **Only then** counts and ends terminals; B: `close` | in use: save `put_off_since`, open, end. No terminal was ended |
| `run` | `run <id> <boot> <clock + 300>`, with `boot` and `clock` from the last `state`; at `Start` what is left of the 5 minutes. The kit's ID is the job's, so a second call starts nothing new | |
| `wait` | Asks every 5 s. No answer is no failure: it may be restarting. Over if `step` is `ended` or `cancelled` and, if it restarted, `boot` is another one than before. Not begun when the time is over: `cancel`, and what that answers counts; no answer after a `run` was sent is like "begun". With `cut_off`: **once more from `run`**, with an ID of its own that is saved first; only `ok` or `source` of that one counts as updated | the VM does not answer for 10 minutes, answers and is not connected for 40, is connected and the kit does not answer for 10, or installs for 90: `back` |
| `back` | Off: `Gently` for 2 minutes, then the plug. Then `runs`. **Once** | the kit says `ended`: go on. 40 more minutes: switched off, and only then failed, "did not come back"; counts for the platform, admins are told |
| `check` | `check`, saves facts, `updated_at`, clears `put_off_since`, `off_since` and `failure` | saves what is known |
| `open` | B: opens the door, or leaves it closed for an emergency | |

**No answer.** What is not one line that `facts::read` can read is *no answer*, whatever the reason: Docker's 125 while systemd executes itself anew, a connection that is gone, a command that took too long. It never means "failed" or "nothing is going on". It is asked again every 5 seconds, for each verb:

| Verb | Asked again until | Then |
|---|---|---|
| `check`, `state` | 10 minutes with a connected VM | in `look` and `prepare`: end, nothing changed, "could not be asked". Later: `back` |
| `prepare` | 2 minutes; a second one joins the first | end, nothing changed |
| `run` | its own time is over, with the same ID, boot id and moment: a second one starts nothing new | `cancel` |
| `cancel` | it answers, or `state` says `cancelled` or `ended`: after its time a run that has not begun never begins | 10 minutes: `back`, with the door closed |

**At `Start` the door's 5 minutes win over all of these.** They count from the connection, for `look` and `prepare` together, and `run` gets what is left. If `run` was not sent by then, the door opens with the warning, and the job ends; a `prepare` that is still at work goes on and is joined by the next one. Only an emergency whose deadline is over keeps the door closed.

If `state` answers and does not know the ID of a `run` that was sent, `run` did not arrive: it is sent again.

**`restarting`** has a limit too: the kit gives up after 20 minutes and says `ended`. If the VM answers with the same boot id after 30: `back`. **`ended` with `no_restart` is not `back`**: somebody may be installing packages, and switching the VM off would cut that. The system is shown as "needs a restart", and the next run restarts it, also if there is nothing to install.

`Asked` begins at once: the person has confirmed that their terminals end. All steps go forward only; an update has no way back. Whether a VM answers is a new `MachineWork::answers`: at Proxmox the ping of the guest agent, which the client has already.

**Preparing for windows** begins an hour before each turn, by the worker of task 6 and not in a job, so that nobody's Stop waits for a download.

**In new and rebuilt systems** the same steps run inside the jobs `create` and `rebuild`, between their `activate` and `set_up`, as `Start`. Whatever comes of them, the job goes on: they never make a creation fail.

### Routes

| Route | Who | |
|---|---|---|
| `GET /api/systems/{id}/updates` | owner | facts, next turn, rule |
| `POST /api/systems/{id}/update` | owner | 202 with the job |
| `GET`, `PUT`, `DELETE /api/update-window` | signed in | their own; 409 if enforced |
| `GET /api/admin/updates` | admin | the list |
| `POST /api/admin/systems/{id}/update` | admin | acts like a window: refused with 409 while in use, unless `even_if_in_use` |
| `PUT`, `DELETE /api/admin/update-windows/…` | admin | everybody, or a group |
| `POST /api/admin/platforms/{id}/updates-go-on` | admin | |
| B: `GET`, `POST /api/admin/emergencies`, `POST …/{id}/end`, `POST …/{id}/systems/{id}/let-through` | admin | |
| B: `GET /api/emergencies` | signed in | only those that concern them: reason, deadline, their systems |
| C: `GET`, `PUT /api/admin/service-update`, `POST …/now` | admin | |

No API token reaches any of them. The names follow the table that is in `routes/mod.rs` at the time.

## Review focus

1. Can anybody get into a system between "connected" and "closed"?
2. Can two updates, or an update and another job, be at work on one VM? Also after a restart of the service, at every step?
3. Can a system stay closed for good without an emergency?
4. Can something that a system or a person wrote end up in a script, a log or another person's page?
5. Is an update that did nothing ever shown as done?
6. Can the service, or its database, make the updater do anything but what the spec's section 11 says?
7. Is there a moment in the updater after which neither the old nor the new version can start?
8. **Can the kit begin after it was called off, or after the door was opened?** In each order, and across a restart.
9. Does anything at all change between the backup and "go", except the migration?
10. Can a system be restarted again and again by something that its owner runs?

---

# Tasks

## Now, beside snapshots

### 1. [x] The kit — *now*

**Files:** `web/server/src/updates/{triple-c-update,send.py}` (new), `web/updates/trial.py` (new), `web/updates/tests/{run.sh,Dockerfile,test_kit.py,test_apt.py}` (new), `.gitea/workflows/web.yml` (one step).

`trial.py` is task 1b. It packs what is installed again under a higher version into a local package source, because a fresh template may have nothing to update.

It follows `web/proxmox/guest/triple-c-guest` in form. Commands are lists, never a shell. `test_kit.py` uses a made-up directory of programs (`docker`, `systemd-run`, `systemctl`, `grub-reboot`) that note their calls and can fail or hang on demand. **`test_apt.py` uses real `apt` and `dpkg`** in a container of `ubuntu:26.04`, against a small repository of `file:` packages made in the test: made-up ones cannot show what locks and broken packages do.

Calling off (H1):
- `it_begins_in_time_or_never`: a lock that is held past the time: `cancelled`, `dpkg` was never called, also when the lock becomes free afterwards.
- `beginning_and_calling_off`: 200 times at the same moment: always exactly one of the two, and `dpkg` was called only after `begun`.
- `a_run_that_comes_after_it_was_called_off_never_begins`, `a_run_that_comes_too_late_never_begins`.
- `a_run_that_had_not_begun_is_over_after_a_start`. `the_second_run_with_the_same_id_starts_nothing`.

Locks, room, preparing (M1, M3, M4):
- `it_waits_for_each_lock`, real apt: the lock of dpkg, its front end and the lists, each held by another process for 20 seconds: all goes well. The lock of `/var/cache/apt/archives` does not concern it.
- `preparing_changes_nothing`; `without_a_network_nothing_is_changed`; `lists_are_fetched_once_in_20_hours`.
- `no_room`, on `/` and on a `/boot` of its own. `old_kernels_go`: five kernels, the running, the newest and the default one stay; no other package is ever removed.
- `a_broken_source_does_not_stop_the_rest`.

Installing and repairing (H2, M2):
- `docker_comes_last`, and after it nothing is run in the workspace. `the_workspace_is_asked_nothing`: closed input, a package with a question and one with a changed configuration.
- `a_half_installed_package_is_not_ok`, real dpkg: status `install reinstreq half-installed`, its file gone, at the version on offer: afterwards it is there and `dpkg --audit` is empty. Without that check this test fails, since `--configure -a` and `--fix-broken` both end with 0.
- `it_repairs_itself_without_docker`: killed at every step after "begun"; then only `repair` is called, with no network, no package sources, no lists and no Docker: all packages are there, `ended`, the unit is off.
- `the_repair_finds_the_order`, `the_repair_installs_nothing_older`, `after_a_repair_the_vm_restarts_once`; its result is `cut_off`.
- `after_three_tries_it_says_so`: `failed`. `a_well_vm_does_not_wait_for_it`: the unit has no `Before=` for the workspace.

Restart and kernel (H5, M10):
- `it_restarts_only_if_something_old_runs`, `the_result_is_on_the_disk_before_the_restart`.
- `other_containers_do_not_count`: a process with a deleted program in another container's control group; in one of the VM with a mount namespace of its own it does count.
- `it_restarts_once`: a program that looks old after each start: one restart, then `still_old`; the next run without new packages restarts nothing.
- `a_new_kernel_is_tried_once`: the default is the running one until the workspace runs with the new one. `one_that_does_not_start_is_not_tried_again`, `one_that_was_cut_off_gets_one_more_try`.

The rest:
- `a_need_is_met_only_if_both_have_it`: each of the five words, with real `dpkg --compare-versions`. `docker_ce_is_told`.
- `held_and_kept_back_are_not_waiting`: also a package that Ubuntu gives out in phases.
- `a_claude_without_a_terminal_works`, and one with a terminal does not.
- What is not known is not `ok`: `no_workspace_is_only_what_docker_says`, `a_workspace_whose_plan_cannot_be_read_is_not_ok`, `lists_are_fresh_only_if_each_source_has_answered`.
- `it_does_not_restart_while_somebody_installs`, in the VM or in a container, each lock of `dpkg` and `apt`; `it_is_not_over_while_our_command_in_the_workspace_goes_on`; `preparing_runs_no_script_of_a_package`.
- `a_missing_workspace_is_null`; `its_answer_is_small`: 5000 waiting packages, less than 2 KiB; `a_state_of_a_later_kit_is_not_an_error`; `docker_host_changes_nothing`.

### 1b. [ ] On a real VM — *the controller, after 1*

On a VM made for this from today's template, with nothing of anybody's in it. `python3 web/updates/trial.py pack >FILE` makes one file that carries the kit. In the workspace, as root: `python3 FILE start --this-vm-may-be-destroyed`, then `python3 FILE next` again and again, also after each lost connection. Each step ends with YES or NO, and `show` lists them. It cuts the power itself (`/proc/sysrq-trigger`). Only the last step may need somebody at Proxmox, to switch the VM off and on. The VM is deleted at the end.

| Step | It has to show |
|---|---|
| `way` | the way in; one line of JSON about the VM, also with a wrong `DOCKER_HOST`; a `claude` without a terminal is seen; whether `/boot` is a disk of its own |
| `prepare` | right after a start: it waits for Ubuntu's timers, downloads, and installs nothing |
| `late` | dpkg's lock is held past the time: it does not begin, also not when the lock is free |
| `cancel` | called off while it waits; a `run` that arrives after `cancel` does not begin |
| `update` | the connector is off for 25 seconds; Docker comes last; one restart; `ok`, nothing old runs; workspace, connector and another container are back; the tools work |
| `again` | `ok`, no restart |
| `kernel` | an older kernel runs and a newer one lies unused, as `unattended-upgrades` leaves it: it is used, becomes the default, and stays after a second restart |
| `cut-containerd`, `cut-docker`, `cut-kernel` | power cut in the middle of each: repaired, `dpkg --audit` empty, `ok` after once more. `cut-docker` without a network until it is repaired |
| `cut-workspace` | the same during the workspace's packages |
| `self` | a program that always looks old: one restart, then `still_old`, then none |
| `refuses` | a package in the VM and one in the workspace whose script refuses: `dpkg`, 2 stayed old, the others are new; afterwards `ok` |
| `refused-restart` | systemd refuses the restart: the kit uses force after 5 minutes |
| `others-vm`, `others-workspace` | somebody else's `dpkg` runs when the restart is due, or force is: the kit waits until it has ended |
| `killed`, `killed-stopped` | the kit alone is killed while the workspace installs: `cut_off` only when that has ended, also if the VM is restarted meanwhile; then `ok` |
| `broken-kernel` | the newest one with an initrd of zeros: the old one comes back by switching off and on; the kit names the other and does not try it again |

`python3 FILE only NAME...` tries single steps.

First time, 26 December 2026: all YES but `cut-workspace` and `self`, both faults of the kit. The second time, the same day, on a new VM with the mended kit: `update`, `again`, `cut-workspace`, `self`, `refuses` and `refused-restart` YES. After the last changes, on another new VM: all 19 steps YES.

**`way` to `again` decide about everything: if one of them fails, 6–15 stop and the design is looked at again.** If a cut fails, the kit goes back to its builder. If `kernel` or `broken-kernel` fails, the part about kernels is taken out, and the spec says "rebuild". Times go into the spec; addresses and names go nowhere.

### 2. [x] Windows — *now*

**Files:** `web/server/src/updates.rs`, `src/updates/window.rs` (new), `src/lib.rs` (one line), `tests/update_window.rs` (new).

- `a_window_begins_once_on_the_night_the_clock_jumps`: Berlin, spring, start 2:30: one turn, at 3:30 local. Autumn, 2:30: one turn, the second 2:30.
- `a_window_across_midnight_belongs_to_the_day_it_begins`.
- `an_unknown_zone_is_refused`; `utc_and_half_hours_work`.
- `an_enforced_one_wins`: everybody's and one's own, enforced and not. Groups come with task 11.
- `the_last_turn_is_within_seven_days`: nightly, weekly, and one a day later than allowed. `with_no_turn_left_the_next_one_is_the_last`: put off, then off for 10 days. `enforced_days_are_never_left`.

### 3. [x] Facts — *now, after 1 and 2*

**Files:** `src/updates/facts.rs`, `tests/update_facts.rs` (new). The kit's tests get one that writes an example of each answer to `web/server/tests/fixtures/kit/`; this task reads them, so the two cannot drift apart.

- `what_the_kit_says_is_read`: each example.
- `nothing_but_versions_and_numbers_gets_through`: line breaks, HTML, control characters, right-to-left marks, a version of 65 characters, negative and huge numbers, more than 8 KiB, two lines, deep nesting. All `Unreadable`, whose text holds nothing of it.
- `an_unknown_word_is_unreadable`, `a_field_more_is_ignored`, `a_missing_part_is_not_known`.

### 4. [x] Releases — *now, dry runs only*

**Files:** `.gitea/workflows/{web,cleanup-releases,backfill-releases}.yml`, `web/Dockerfile`, `web/release/{make-manifest.py,forge.py,sign.sh,README.md,tests/…}` (new).

**No workflow makes a release.** The maintainer runs `sign.sh release` on their own machine. It wants a clean tree, shows the commit, builds the image from it with base images and a BuildKit that are named by digest, pushes it, and signs the digest of what it has pushed. `web.yml` only tests; its Actions are named by commit. `forge.py` is all that talks to the forge, and never takes a missing, half or uncounted answer for "there is none".

```json
{"format": 1, "version": "1.2.3", "commit": "…", "image": "<registry>/triple-c-web@sha256:…",
 "from": "1.0.0", "updater": 1, "critical": false, "by_hand": false, "notes": "https://…"}
```

Beside it lies `newest-2026-12-26.txt`: one line, `{"format": 1, "newest": "1.2.3", "signed": "2026-12-26", "until": "2027-03-26"}`, and its signature, namespace `triple-c-web-newest`. `sign.sh renew` makes a new one without a release.

- `a_manifest_without_a_digest_is_not_made`, `a_lower_version_is_refused`, `the_signature_holds_for_this_namespace_only`, `a_changed_byte_is_noticed`.
- Nothing is built from a tree with changes, from another commit than the tag's, or without the version typed. What the forge or the registry answers never gets into what is signed.
- `the_tag_is_not_one_of_the_app`: `web-v…` does not match the patterns in `build.yml`, `build-stt.yml` and `cleanup-releases.yml`. **`cleanup-releases.yml` today deletes every release whose tag does not begin with `v` and a digit, with its tag, as "legacy". It would delete all of ours. This task makes it leave out `web-v*`, before there is a first release. `backfill-releases.yml` copies every release to GitHub, where ours could become "latest": it leaves them out as well.** `neither_touches_ours`: both filters, taken out of the workflows, over a list with releases of the app, old ones and `web-v1.2.3`.

- `no_answer_publishes_nothing`: the forge answers with an error, half a page or not at all: it asks again a few times and then stops, with a draft at most. "Not found" counts only if it was said.

**Tried once by hand:** `sign.sh release` with a real build, pushed to a registry in a container, against the tests' forge. **Not tried:** the real forge and its registry.

**Not in this task:** the first real release and the key. That release comes after task 16 and the user's answer.

### 5. [x] The updater — *now, after the format in 4*

**Files:** `web/updater/{triple-c-web-updater,updater.conf.example,triple-c-web-updater.service,triple-c-web-updater.timer,install.sh}`, `web/updater/tests/…` (new).

It reads and writes the database only through `docker compose exec -T db psql` with fixed statements. Until task 16 the tests make the table themselves. The image's digest is in a file of its own that Compose reads (`compose.release.yml`, written whole and renamed), never in the operator's `compose.yml`. The same file mounts, read-only, the directory with the file `go` and sets `TCW_GO_FILE`.

`updater.conf`: address of the releases, name of the image, **one or two public keys**, `updates = yes|no`, `restart_host = yes|no`, directories. No key: it only says so, and does nothing.

Its state is on disk before each step (`trying`, `stopping`, `starting`, `opened`, `going_back`, `back`), so it can go on after a cut at any point. `back` is on the disk before the old version starts again: from then on people work with it, and the backup must not be put back a second time. Tests use real Compose with `postgres:18-alpine` and three small images made in the test: good, "migration fails", "starts and is not well". They know `TCW_GO_FILE`, and write a row whenever they do something for people or jobs.

**Decided while building it:**

- `triple-c-web-updater first`, once by hand, puts the newest release in the place of an image that was built there. The timer never does that. If it goes back, the operator's image is theirs again.
- `compose_files` in the configuration: with `-f`, Compose does not read `COMPOSE_FILE` from `.env`, which the README uses. After the first update the operator adds `compose.release.yml` to `COMPOSE_FILE`, or their own `docker compose up` starts the image of before.
- If the new version does not even start, or Docker gives no answer about it for 2 minutes, it goes back at once instead of waiting for the next run, since nobody can use the service. Then the version may be tried again, 3 times in all, trials and stops counted apart. So may one that was cut off.
- A release that is one version behind the newest one is taken if the newest one cannot be. A critical one counts for each release after it.
- **A slow version is not a bad one.** The trial gets 30 minutes. The start gets three times what the trial has measured, and at least 3 minutes. That is the same measure, but not the full 30 minutes, since nobody can get in meanwhile. A version that was too slow, or whose trial has failed, gets one more try with four times as long. One that ran and fell over does not. "Update now" and `first` forget all of that.
- **A full disk.** Before the trial, and again right before the stop, each disk must have room for two more databases, two backups and 2 GiB. Then the updater takes a reserve on both disks, and gives it up as the first thing on the way back. What is already right on the disk is not written again.
- **A backup counts** if `pg_dump` ended with 0, `pg_restore -f /dev/null` has read all of it, and its size, hash and the number of rows of each table lie beside it. On the way back it goes into `tcw_back`. Only if that has all rows do the two change names, in one transaction. The other one, `tcw_away`, goes when the old version is well.
- **On the way back nothing is replaced that was not changed.** With the backup the applied migrations are noted. If the database still has those and as many rows, the old version goes on with it, whatever the backup is like. This relies on each migration being done as a whole, which a test of the service checks.
- **If a migration was done and the backup is damaged, a person decides.** The step stays `going_back`, `off` in the state says why, and the status has the result `off`. Each run prints what happened and three ways with their commands: `go-on` (the new version once more, held until it is well), `restore NAME` (an older backup), or a backup of the server. `web/README.md` has the same.
- **A look has short limits:** 20 seconds for a file, 60 for a page of the list, 4 minutes for all. Only links to the forge itself count (`elsewhere`). First comes the release that the signed statement names, then those known to be critical, then the highest. Of the statements the last one counts, at whatever release it is.
- **The window is looked at again right before the stop**, with the time that the trial has taken. If it is too late, the result is `waits`, and the trial counts for 7 days. If no window is long enough, it stops in the first 15 minutes of one.
- **What is installed was looked at in the same run**, with the keys of now. A changed key makes it look at once, and forgets what the old one had signed.
- The image from two updates ago is removed.
- Each run removes what a trial has left, also if no step tells of one: Docker may finish a container only after the updater was killed. What somebody has started with `docker compose run` does not count as the service.

**Not tried:** the mount of `go`, since the tests' Docker cannot mount a directory of the machine that they run on (they use a volume, and look at the file's rights), pulling by digest from a registry, the units of systemd, and a full disk below Docker itself. Task 17 does.

- `only_a_signed_release_is_taken`: no signature, another key, another namespace, a changed file, an image that is not the signed digest. `either_of_two_keys_is_good`, `without_a_key_it_only_says_so`.
- `an_older_or_equal_version_is_never_installed`, `a_release_that_is_too_far_is_only_announced`, and the same for `by_hand`, for one that needs a later `updater`, and for an image of the operator's.
- `the_row_cannot_say_what`: SQL, paths, line breaks, 1 MiB and wrong types in each field: nothing but the switches, the window and "now" has any effect. `the_host_says_no`: both lines of the file win over the row.
- `the_trial_touches_nothing`: a failing migration: the old version ran without a gap, `tcw_trial` is gone. `the_trial_does_not_fill_the_disk` (M6): a database that fits once but not twice: no trial, the running one still writes. `a_left_over_trial_is_removed`.
- `the_backup_is_made_after_the_stop`: a row written in the last moment is in it.
- `nothing_happens_before_go` (H4): a job was waiting: the new version did nothing for people or jobs before `go`.
- `one_that_is_not_well_goes_back`: old digest, and the whole database equal to the one of before (two dumps compared). 
- **`opened` is on the disk before `go` is written** (N8). After a cut between the two, `go` is written again. When going back, `go` names the old version before that one is started. `cut_between_opened_and_go`: the new version runs, open, and no backup was put back.
- `once_open_it_never_goes_back`: not well one minute after `go`: it says so, and changes nothing.
- `no_answer_is_no_answer`: Docker, Compose or the database do not answer for a moment, or say something that cannot be read, at each step: it asks again for 2 minutes, and only then goes the way of a failure. It never takes that for "not well" or for "nothing is installing".
- `cut_off_at_every_step`: killed after each, then run again: the old or the new version runs, open, with all rows. **This is question 7.**
- The last three backups are kept, and the one from before the version that runs; `only_root_reads_them`, `two_at_once`: the second one ends at once.
- `a_window_is_kept`; `critical_goes_at_once_only_if_allowed`.
- `it_says_when_it_last_looked_with_success` (M7): without a network the old time stays.
- **The host:** `it_is_restarted_only_if_all_agree`: switch, file, `/run/reboot-required`, window. `not_while_apt_runs` (N9): somebody holds dpkg's lock: it looks again later. `not_in_the_middle_of_an_update`, `not_while_a_system_installs`, `once_a_day`: a made-up `systemctl` notes the calls, and one host asks again after each start. Whether a system installs is a fixed query on `jobs`, which finds nothing as long as A is not there. `after_the_start_it_looks_whether_the_service_is_well`.

## A. See and update — *after snapshots is merged*

### 6. [x] Migration, the way in, and looking

**Files:** `migrations/0023_updates.sql`, `src/updates/{send,look}.rs`, `src/updates.rs`, `src/main.rs`, `tests/updates_look.rs` (new), `tests/common/kit.rs` (new: an agent that plays the kit), `tests/db.rs`.

*As built:* `check` fetches no lists, so a look also asks for `prepare` if they are older than 20 hours. A system that gave no answer, or could not download, is left alone for 30 minutes.

A worker as in `reconcile.rs`: each minute, whichever system is due for its daily look or for preparing, at most 4 at once.

- `each_system_is_looked_at_once_a_day`, `they_are_spread_over_the_day`, `a_system_that_is_off_is_not_started`.
- `a_look_is_no_use`: it does not count as activity.
- `it_prepares_an_hour_before`, and nobody's Stop is refused meanwhile.
- `no_answer_keeps_what_was_known`; `a_system_without_docker_says_so`.
- `an_answer_that_cannot_be_read_is_asked_again`: the made-up agent answers with 125, with nothing, with half a line and not at all, then well. Facts and dates that were known stay meanwhile.
- **What a system says may be wrong**, `facts::read` checks only its form: `a_date_in_the_future_is_not_recent` (`prepared_at` and `lists_at` in 2099 count as never), `sums_do_not_overflow` (`waiting` of 4294967295 on a hundred systems: sums are `u64`). Dates that count, like `updated_at`, are the service's own.
- `Said` becomes the column `facts`: only the fields of the page, and reading it back is tested with each example.
- `the_newest_migration_can_be_taken_back`, and the test that compares the constraint with `JobKind`.

### 7. [x] The job

**Files:** `src/machines/update.rs` (new), `src/{jobs,machines}.rs`, `src/machines/work.rs`, `src/routes/{mod,updates}.rs`, `tests/{update,update_crash}.rs` (new), `tests/access.rs`.

*As built:* the job has a step `count` after `prepare`, a second `check` that says whether there is anything to do, and `leave` for a VM that `back` did not help: it is switched off, and only then has the update failed. A run that never arrives is sent 5 times and then called off. "Update now" and what is known are on the page of a system already (`static/updates.js`), and also in `GET /api/systems/{id}`, so that the page needs no second question. The button is called "Snapshot first", since the longer name does not fit a small screen with large text.

In this pull request the steps `close` and `open` only count and end terminals; the door itself comes with task 12.

- `a_system_is_updated_and_restarted`: each step is seen; `wanted` never changes; no start at the platform.
- `nothing_to_do_ends_soon`; `a_failure_says_which`: each `result` has a sentence.
- `it_waits_for_the_other_boot`: the connection comes back with the same boot id: not done yet.
- `a_failed_download_ends_no_terminal` (M3), also in the last window; the next window is the last again.
- `it_ends_only_when_the_kit_has_ended` (H1): the lock is held past the time; `cancel` answers `installing`: the job goes on. A snapshot, a stop and a rebuild that are asked for meanwhile are refused, and possible right after.
- `one_that_does_not_answer_is_switched_on_once_more`: 10 minutes; exactly one `stop` and one `start` at the fake. `one_that_answers_is_given_time_to_repair` (H2): the ping works, no connection: 40 minutes. `installing_for_90_minutes`: off and on, and only then failed.
- `the_service_stops_at_every_step`: starts again, and the kit has run once.
- `one_that_was_cut_off_runs_once_more` (N4): `cut_off`, then `ok`; the door opens only after the second. `a_cancel_without_an_answer_opens_nothing` (N1).
- `no_answer_is_asked_again`, for `check`, `prepare`, `run`, `state` and `cancel` each: 125, half a line, a connection that ends after the command was sent. The kit has run once, and the door stays as it was. `an_answer_that_was_lost_begins_nothing_twice`.
- `what_is_interrupted_is_repaired_by_the_run`: `prepare` says `interrupted`, and the job goes on. `a_stopped_workspace_does_not_keep_the_vm_old`: `prepare` says `workspace`, `run` is sent, the VM is new, and the page names the workspace. `one_without_a_restart_is_not_switched_off`: `no_restart`.
- `the_doors_time_wins`: at a start, a kit that never answers `check`, one that never answers `prepare`, one that prepares for ever: open after 5 minutes each.
- `one_that_stayed_old_is_not_updated`: `ok` with `stayed` 2, `ok` and `workspace` with `stayed` null, and `dpkg`: `updated_at` stays, the page names the number. `a_restart_that_does_not_come`: `restarting` with the same boot id for 30 minutes: `back`.
- `it_does_not_fail_while_something_installs` (N7): after `back` the kit answers `installing` for an hour: the job is not over.
- `not_beside_another_job`, `not_with_an_unfinished_restore`, `not_of_a_blocked_owner`; with snapshots it works.
- `only_the_owner`: another person gets the same answer as for a system that does not exist.

### 8. [x] Who works, and windows

**Files:** `src/updates/{in_use,due}.rs`, `src/terminals.rs` (the listing gets the program in front and the last activity), `src/ports/pass.rs` (when a port was used last), `tests/{update_due,terminals,ports}.rs`.

- `each_kind_of_work_counts`: each one of the spec's section 5, among them (M5) a scheduled `claude -p` and a WebSocket of a port. `an_open_tab_alone_does_not`, `an_idle_claude_terminal_does_not`. `what_is_not_known_counts`.
- `the_owner_is_told_which_terminal`, and the admin only "in use".
- `it_is_put_off_and_nothing_is_changed`: the kit was never called with `run`.
- `after_seven_days_it_happens_anyway`: with work going on, in the last turn; the page was warned 24 hours before.
- `moving_the_window_moves_no_deadline`: with the rule's row changed while a system is put off, also by deleting it.
- `two_at_a_time_on_a_platform`; `none_begins_at_the_end`.
- `the_last_ones_go_first` (M9): 10 systems, two turns, three in their last window: these first, then those that had no turn. `the_last_ones_may_use_the_other_places`. `a_window_that_is_too_short_is_told`.
- `work_that_begins_in_between_is_noticed`: between `prepare` and `close`, and between the two looks of `close`: put off, and every terminal and stream that was open still is.
- `three_in_a_row_stop_the_windows`, `an_admin_lets_them_go_on`; "Update now" works meanwhile.
- `a_window_while_the_service_was_away` is not made up for.

*As built:* the look is a script of its own (`updates/in_use.sh`). A system gets its place in the window when its job is made, not at `close`. A `claude` that somebody started by hand in a shell cannot say how it is doing, so it counts as work. After a run that ended terminals the 7 days begin anew. If `dpkg` failed and there is nothing new, it is not tried again each night, only after 7 days. There is no door yet, so between the second look and the end of the terminals a moment is left in which somebody can begin.

### 9. [x] The routes of the rules, and the admin's list

**Files:** `src/routes/updates.rs`, `src/updates/rules.rs`, `src/activity.rs`, `tests/{update_rules,access,authority}.rs`.

- `an_enforced_window_cannot_be_changed` (409) and `it_wins_over_an_older_choice`, which comes back when it ends.
- `the_admins_list_names_no_package`: the kit's answer has names in fields that do not exist; the list's text has none of them.
- `image_and_template_are_compared_without_asking_anybody`.
- `an_admin_does_not_interrupt_by_accident`: 409 in use, 202 with `even_if_in_use`, in the activity log.

*As built:* the routes are in `routes/update_window.rs` and `routes/admin_updates.rs`. The template of a machine was not kept anywhere: `machines.template_vmid` is new, and is null for older ones until their next rebuild. A template that was changed under the same VMID is not noticed. The version of the connector is not known to the service, so the list does not have it.

### 10. [x] The page, and the README

**Files:** `static/updates.js` (new), `static/{admin,systems,settings,app}.js`, `static/{admin,index}.html`, `static/app.css`, `web/e2e/page/tests.mjs`, `tests/browser.rs`, `web/README.md`, `web/proxmox/README.md`.

New code goes into `updates.js`; the others get as little as possible. `web/proxmox/README.md` says in one place how it is: Ubuntu's own updates bring kernels, which are used after a restart; Docker and containerd come with the kit, last of all, and then the VM restarts; connector and template come with a rebuild.

- The admin's list, sums and windows; the owner's part with "Update now", whose question names the terminals that end; their own window, and the text if it is enforced.
- `it_says_when_it_was_last_looked_at`, `not_known_is_not_up_to_date`, `each_state_has_words_and_not_only_a_colour`, `by_keyboard_alone`, `on_a_phone`, and "as the system reports it".

*As built:* the scripts are in `static/updates.js`, for both pages. The warning above a terminal is asked for when it is opened and when somebody comes back to it, at most once an hour. The menu for admins has nine parts now and takes three lines at 320 px.

### 11. [ ] Windows for groups — *the last one of A*

**Files:** `src/updates/{window,rules}.rs`, `src/routes/updates.rs`, `static/{updates,admin}.js`, `tests/{update_window,update_rules}.rs`, `web/e2e/page/tests.mjs`.

The table has the column from the start, so this needs no migration, and A works without it.

- `an_enforced_one_wins`: now a table of all combinations of everybody, group and own, enforced and not, against `which`.
- `several_groups_give_all_their_windows`; "at start" is on if one of them has it on.
- `a_person_who_leaves_the_group` has the other rule at the next look. `a_group_that_nobody_is_in` can have a window.

## B. Enforce

### 12. [ ] The door

**Files:** `src/{hub,agent}.rs`, `src/updates/door.rs` (new), `src/routes/connect.rs`, `src/{reports.rs,machines/set_up.rs,machines/update.rs}` (`agent_behind`), `src/routes/terminals.rs`, `tests/door.rs` (new).

A system is registered with its door **closed**, and it is opened by what the database says. Not the other way round.

- `nobody_gets_in`: each route and each kind of port that reaches a system's agent (today in `routes/{terminals,ports,finish}.rs` and `ports/pass.rs`), against a closed door.
- `only_the_services_own_work_goes_behind_it`: reads the source: `agent_behind` and `agent_with` are called only in the files that a short list names. So a later route cannot pass the door unnoticed.
- `there_is_no_moment_in_between`: 200 attempts to open a terminal while a system connects, each with a delay of its own: none gets in.
- **What is open ends** (H3): `a_terminal_that_is_being_made_is_not_made`: the door closes between each two steps of `create` in `routes/terminals.rs`. `a_websocket_to_a_port_ends`, `a_stream_of_events_ends`, `a_sign_in_that_is_being_finished_ends`. `an_old_copy_opens_nothing`, not even after the door was opened again.
- `terminals_are_told_why`; `the_services_own_work_goes_on`.
- `after_a_restart_of_the_service_it_is_as_before`.
- `if_the_database_does_not_answer_it_stays_closed` and is asked again.
- `one_that_was_connected_by_hand_is_open`.

### 13. [ ] At start, new, rebuilt, and gone back

**Files:** `src/updates/due.rs`, `src/machines/{power,update,create,rebuild,snapshot}.rs`, `src/reconcile.rs`, `static/{systems,updates}.js`, `tests/update_start.rs` (new).

- `however_it_was_switched_on`: by the button, at the platform, after a host came back: closed until it was looked at.
- `less_than_a_day_ago_is_open_at_once`; `a_lost_connection_is_no_start`: the same boot id: open.
- `without_a_network_people_get_in_with_a_warning`. `not_begun_in_five_minutes_is_the_same`: slow download, held lock, no answer: called off first, then open, and `run` never begins afterwards (H1). `one_that_has_begun_is_finished_first`: 20 minutes of installing: closed until its end.
- `a_new_system_is_updated_first`, `a_rebuilt_one_too`: before the owner's script; nobody gets in before. `a_failure_does_not_make_the_creation_fail`.
- `later_only_the_download_is_tried`: each hour; nobody is shut out; then "Updates are ready".
- `after_going_back_to_a_snapshot_it_is_updated_first` (M8): in the transaction that sets `restore_unfinished = false`, the restore job sets `off_since` and clears `updated_at`. No look of `reconcile` in between, which passes over systems with a job. The same in `rebuild`'s `activate`.
- `the_switch_is_kept`; `five_places_of_their_own` while two windows' updates run.
- `it_is_never_closed_for_good`: at every step the service, the VM or the kit goes away: open after the time that the plan gives. **This is question 3.**

### 14. [ ] Emergencies

**Files:** `migrations/0024_emergencies.sql`, `src/updates/emergency.rs`, `src/machines/{rebuild,snapshot}.rs`, `src/routes/{mod,updates}.rs`, `src/activity.rs`, `tests/emergency.rs` (new).

- `for_all_updates_it_looks_at_what_was_kept_back`: done only if a run ended with `ok` and `stayed` 0 since, **and** a `check` after it has a workspace. It looks at `held` and `kept_back` of both. Something on hold **and** something kept back: not done, since the owner may hold back the very fix; the list says how many, admins are told at once, and it is not tried again each hour for that alone. Kept back with nothing on hold: done, with the number on the list, since Ubuntu gives it out in phases or it needs a removal, and nobody could do anything while locked out. `source` is not done.
- `done_needs_an_answer_for_each`: exactly one `met` or `absent` for each name that was asked for. One that is missing, there twice, or another name: not done.
- `no_program_of_the_owner_keeps_it_locked` (H5): `still_old` with all packages right is done; one restart, not one each hour.
- `admins_are_told_at_once` (M4): no room, held, not offered, did not come back: one notification each, not one each hour. `let_through_the_owner_makes_room`: gets in, removes images, updates, done.
- `at_the_deadline_whoever_works`, with what was downloaded before; `before_it_only_who_wants_to`; `one_that_was_updated_in_its_window_is_done`.
- `it_stays_locked_until_it_works`: 10 minutes, then hourly; then open by itself.
- `an_admin_lets_one_through`: that one, for this emergency only, with their name in the log.
- `each_reason_not_to_be_done`: held, not offered, old, still running, and `absent_is_done`.
- `two_at_once`: both must be done. `a_system_that_is_made_during_one` is concerned. `a_group_that_changes`: whoever joins is concerned, whoever leaves is not.
- `an_older_disk_is_not_done_any_more`: after a rebuild, and after going back to a snapshot, `done_at` is empty, by the same transactions as in task 13, and the system is looked at again.
- `limits_of_the_deadline`; `names_that_are_no_names`: spaces, `;`, a leading `-`, 65 characters: 400.
- `another_job_ends_first`: a snapshot runs at the deadline: closed at once, updated after it.
- `the_owner_can_still_stop_rebuild_and_delete`. `no_token_can`.
- `three_in_a_row_do_not_stop_an_emergency`, but the admin's list says so.

### 15. [ ] Banner, notifications, the admin's page

**Files:** `static/{updates,shell,terminal,worker}.js`, `static/app.css`, `src/push/words.rs`, `src/push.rs`, `web/README.md`, `web/e2e/page/tests.mjs`, `tests/push.rs`.

- One notification when an emergency is made, and one an hour before the deadline if it is not done; none for a system that is done. `it_names_no_system`.
- `the_banner_is_on_every_page` and is read aloud once, not each minute.
- "At once" needs the typed word. The reason is text, never HTML.
- A locked system says why, what people can still do, and since when it has been tried.

## C. Triple-C itself

### 16. [ ] The service's half

**Files:** `migrations/0025_service_update.sql`, `src/{main,serve,held}.rs` (`--check`, `--version`, held), `src/routes/{mod,service_update}.rs`, `static/updates.js`, `web/{README.md,compose.release.example.yml}`, `tests/{service_update,held}.rs` (new).

`triple-c-web --check NAME` takes the database of that name in the place of the one in its address (the updater says `tcw_trial`), brings it up to date, opens one sealed value with the master key, and ends with 0 or a sentence. `--version` prints the version. `/healthz` stays as it is.

**Held:** if `TCW_GO_FILE` is set, the service brings the database up to date, checks the key, listens, and answers `/healthz` and, to everything else, 503 with a small page. Only when the file holds exactly its own version does it make the rest: routes, workers, jobs, pruning. In `main.rs` that is one line, before the first `tokio::spawn`. Without the variable all is as today.

- `held_does_nothing` (H4): a waiting job, a job that was cut off, an old activity entry, a system that should run: after 5 seconds the database is unchanged and the fake Proxmox was not called. **All** routes of the table but `/healthz` answer 503, among them connectors, tokens, MCP and ports' names.
- `go_opens_it`: within 2 seconds, without a restart. `another_version_in_the_file_does_not`. `a_restart_with_go_is_open_at_once`.
- `it_can_be_stopped_while_held`.
- `check_opens_no_port_and_runs_no_job`, `check_notices_the_wrong_key`.
- `the_status_is_shown_as_text`: whatever is in it, with known words only.
- `not_known_is_not_up_to_date`: no updater, or no successful look for a day.
- `newest_known` in the status, each with its sentence: `ok`, `missing` (nobody has signed which one is the newest), `held_back` (a newer one is signed than the forge shows), `went_back` (the forge shows an older statement than before), `run_out` with the day from `newest_until`. Only with `ok` does the page say "up to date". `left_out`: versions that do not count, each with `no_answer`, `not_signed`, `elsewhere`, `bad_signature` or `not_understood`.
- The page: self-update, critical ones at once, **"Restart the server when it needs it"** with what else that stops, the window, "needs a restart, since …".
- The updater's tests use this migration and a real image from here on. Until then their own table is what the row must look like (`web/updater/tests/test_compose.py`), and `tell_all` in the updater is what it writes into `status`.
- The README: installing the updater, changing a key, updating the updater, the way from a self-built image to releases, restoring, what is lost, and that a backup on the same host does not help if the host is lost.

### 17. [ ] The whole of it — *the controller*

On a throwaway VM with a copy of nothing real: install by the README; update to a good release; then one whose migration fails, one that is not well (the database is as before, byte for byte in a dump), a power cut in the middle, and a restart of the host that it needs. After that the first real release, if the user has agreed.
