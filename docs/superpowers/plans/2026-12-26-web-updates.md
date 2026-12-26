# Updates: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Systems update themselves in windows, at start and in emergencies, an admin sees how they are, and Triple-C Web updates itself to signed releases.

**Architecture:** One Python file, the kit, does the work inside a VM and is sent there by the service through the agent and the VM's Docker socket. `updates/` holds rules, facts and the worker that finds what is due; `machines/update.rs` holds the steps of one new kind of job. `Hub::agent` is the one door. The updater is a separate Python program on the server's host.

**Spec:** `docs/superpowers/specs/2026-12-26-web-updates-design.md`. It decides everything that is not said here.

## Three pull requests

| | What it brings | Tasks | Migration |
|---|---|---|---|
| **A. See and update** | The page, "Update now", windows, putting off. The most useful one: without it nobody knows what is old | 1–3, 6–10 | `0023_updates.sql` |
| **B. Enforce** | The door, updates at start, emergencies, notifications | 11–14 | `0024_emergencies.sql` |
| **C. Triple-C itself** | Releases and the updater | 4, 5, 15, 16 | `0025_service_update.sql` |

C needs nothing from A or B. Numbers follow the order of merging: whoever comes later renumbers.

## What can be built now, beside snapshots

| Task | Now? | Files it shares with snapshots |
|---|---|---|
| 1. The kit | **yes** | none |
| 2. Windows and rules | **yes** | `lib.rs`, one line |
| 3. Facts | **yes**, after 2 | none |
| 4. Releases | **yes**; dry runs only, until question 1 is answered | none |
| 5. The updater | **yes**, after the format in 4 | none |
| 6–14 | **no**: `jobs.rs`, `machines.rs`, `machines/work.rs`, `routes/{mod,systems}.rs`, the pages, the constraint `jobs_kind_check` | many |
| 15 | **no**: migration, `routes/mod.rs`, README | few |

One agent can do 1, another 2 and 3, another 4 and 5. They share no file.

**After task 1 the controller tries the kit on a real VM (task 1b), before anybody starts with 6.** All of A and B rests on it.

## Global constraints

- **The kit gets no secret**, and nothing of a request gets into a script. Values are arguments of their own.
- **What a system says is untrusted:** at most 8 KiB, closed fields, words from our lists. Never in a log, an error or an activity entry.
- **A VM is started only by `MachineWork::runs`.** The kit's restart comes from inside the VM and starts nothing at the platform.
- No update of a system with `restore_unfinished`, of a blocked owner, or beside another job. One job for each system, as the engine has it.
- `machines.wanted` does not change during an update.
- Once installing has begun, nothing of ours interrupts it.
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

`web/server/src/updates/triple-c-update`, at most 48 KiB, Python 3 with its standard library only. Verbs `check [--fetch] [--download]`, `run ID [--need NAME[=VERSION]]…`, `state`. Exactly one line of JSON on stdout:

```json
{"kit": 1, "boot": "<boot id>", "at": 1798250000,
 "vm":        {"release": "26.04", "kernel": "7.0.0-48", "kernel_new": "7.0.0-56",
               "docker": "29.1.3-0ubuntu4.1", "waiting": 12, "security": 3, "held": 0, "lists_at": 1798240000},
 "workspace": {"release": "26.04", "claude": "2.1.0", "waiting": 40, "security": 9, "held": 1, "lists_at": 1798240000},
 "old_runs": true, "free_mib": 9000,
 "needs": [{"name": "openssl", "is": "met"}],
 "run": {"id": "<uuid>", "step": "installing", "count": 12, "ended": null, "result": null}}
```

- `step`: `waiting`, `downloading`, `installing`, `restarting`.
- `result`: `ok`, `no_network`, `no_room`, `locked`, `source`, `dpkg`, `cut_off`, `failed`. With `source` the rest was updated.
- `needs[].is`: `met`, `absent`, `held`, `not_offered`, `old`. The worse one of VM and workspace.
- A part that cannot be read is `null` and never a guess.
- Its own files: `/usr/local/lib/triple-c/triple-c-update` and `/var/lib/triple-c-update/state.json`, root only, written to a new name and renamed.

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
    -- It was seen to be off since: look at it before anybody gets in.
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
    days    integer NOT NULL DEFAULT 127 CHECK (days BETWEEN 1 AND 127),
    starts  time NOT NULL DEFAULT '03:00',
    minutes integer NOT NULL DEFAULT 120 CHECK (minutes BETWEEN 60 AND 720),
    zone    text NOT NULL DEFAULT 'UTC',
    asked_at timestamptz,
    -- The updater writes this.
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
pub struct Rule { pub windows: Vec<Window>, pub at_start: bool, pub from: From } // From: Enforced | Own | Group | Everybody
pub struct Turn { pub starts_at: DateTime<Utc>, pub ends_at: DateTime<Utc> }
pub fn which(everybody: &Row, groups: &[Row], own: Option<&Row>) -> Rule;
pub async fn turns(db, windows: &[Window], from: DateTime<Utc>, until: DateTime<Utc>) -> Result<Vec<Turn>>;
/// The last turn that begins within seven days of the first putting-off.
pub fn last_turn(put_off_since: DateTime<Utc>, turns: &[Turn]) -> Option<&Turn>;

// updates/facts.rs
pub fn read(said: &[u8]) -> Result<Said, Unreadable>;   // Unreadable says nothing of what was in it

// updates/send.rs
pub async fn ask(agent: &AgentClient, verb: Verb) -> Result<Said, NotAsked>; // in the background, not a use

// updates.rs
pub async fn is_in_use(state: &AppState, system: SystemId) -> InUse;    // Yes | No | Unknown, which counts as yes
pub async fn ask_update(tx, system: &System, why: Why, actor: &Actor) -> Result<JobId, ApiError>;
pub enum Why { Asked, Window { last: bool, ends_at: DateTime<Utc> }, Start, Emergency }

// hub.rs (B)
pub fn agent(&self, system) -> Result<AgentClient, ApiError>;           // refuses while the door is closed
pub(crate) fn agent_behind(&self, system) -> Result<AgentClient, ApiError>; // for jobs and looks of the service
pub fn close(&self, system: SystemId, why: Closed);
pub fn open(&self, system: SystemId);
```

The types for time are chrono's, which the crate has already, without `chrono-tz`.

### The job `update`

| Step | What it does | If it does not work |
|---|---|---|
| `look` | Connected? Allowed (constraints above)? `Window`: is the turn still open for 20 minutes, and nobody works? | not connected: end, nothing changed. In use: save `put_off_since`, end |
| `close` | B: closes the door; terminals are told. Counts terminals. Looks once more whether anybody works, unless `last`, `Asked`, `Start` or `Emergency` | in use: open, put off, end |
| `run` | `run <job id>`: the kit's ID is the job's, so a second call starts nothing new | no answer for 5 minutes: failed |
| `wait` | Asks `state` every 5 s. No answer is no failure: it may be restarting. Done if `ended` and, if it restarts, `boot` is another one than before | 90 minutes: failed. 10 minutes without a connection after `restarting`: `back` |
| `back` | `power_off(Gently)`, then `runs`, **once** | 10 more minutes: failed, "did not come back", counts for the platform |
| `check` | `check`, saves facts, `updated_at`, clears `put_off_since`, `off_since` and `failure` | saves what is known |
| `open` | B: opens the door, or leaves it closed for an emergency | |

`Asked` begins at once: the person has confirmed that their terminals end. All steps go forward only; an update has no way back.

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

---

# Tasks

## Now, beside snapshots

### 1. [ ] The kit — *now*

**Files:** `web/server/src/updates/triple-c-update` (new), `web/updates/tests/{run.sh,test_kit.py}` (new), `.gitea/workflows/web.yml` (one step).

It follows `web/proxmox/guest/triple-c-guest` in form. Commands are lists, never a shell. Tests use a made-up directory of programs (`apt-get`, `dpkg`, `docker`, `systemd-run`, `systemctl`) that note their calls and can fail or hang on demand; and one part with real `apt` in a container of `ubuntu:26.04` against a small repository of `file:` packages made in the test.

- `a_check_installs_nothing`, `lists_are_fetched_once_in_20_hours`.
- `the_second_run_with_the_same_id_starts_nothing`; `a_run_that_was_cut_off_goes_on`: killed at each step, then run again: `dpkg --configure -a` comes first and the packages are there in the end.
- `after_three_cuts_it_says_so`: `cut_off`, and no fourth try with this ID.
- `without_a_network_nothing_is_changed`: `no_network`, no `dpkg` was called. The same for `no_room`.
- `a_broken_source_does_not_stop_the_rest`.
- `docker_comes_last`, and after it nothing is run in the workspace.
- `it_restarts_only_if_something_old_runs`, and `the_result_is_on_the_disk_before_the_restart`.
- `a_package_on_hold_stays`, `a_changed_configuration_is_kept`, `no_package_is_removed`.
- `a_need_is_met_only_if_both_have_it`: each of the five words, with real `dpkg --compare-versions`.
- `a_missing_workspace_is_null`: Docker does not answer; the VM is updated all the same.
- `its_answer_is_small`: 5000 waiting packages, less than 2 KiB.
- `a_state_of_a_later_kit_is_not_an_error`.

### 1b. [ ] On a real VM — *the controller, after 1*

By hand, on a VM made for it: the call of the spec's section 4 through the workspace, `check`, `run`, the restart, and the points 1–8 of the spec's section 14. A power cut: the VM is stopped hard while `dpkg` runs. Times go into the spec; addresses and names go nowhere.

**If the way in does not work, 6–14 stop here and the design is looked at again.**

### 2. [ ] Windows and rules — *now*

**Files:** `web/server/src/updates.rs`, `src/updates/window.rs` (new), `src/lib.rs` (one line), `tests/update_window.rs` (new).

- `a_window_begins_once_on_the_night_the_clock_jumps`: Berlin, spring, start 2:30: one turn, at 3:30 local. Autumn, 2:30: one turn, the second 2:30.
- `a_window_across_midnight_belongs_to_the_day_it_begins`.
- `an_unknown_zone_is_refused`; `utc_and_half_hours_work`.
- `an_enforced_one_wins`: a table of all combinations of everybody, group and own, enforced and not, against `which`.
- `several_groups_give_all_their_windows`.
- `the_last_turn_is_within_seven_days`: nightly, weekly, and one a day later than allowed. `with_no_turn_left_the_next_one_is_the_last`: put off, then off for 10 days.

### 3. [ ] Facts — *now, after 2*

**Files:** `src/updates/facts.rs`, `tests/update_facts.rs` (new). The kit's tests get one that writes an example of each answer to `web/server/tests/fixtures/kit/`; this task reads them, so the two cannot drift apart.

- `what_the_kit_says_is_read`: each example.
- `nothing_but_versions_and_numbers_gets_through`: line breaks, HTML, control characters, right-to-left marks, a version of 65 characters, negative and huge numbers, more than 8 KiB, two lines, deep nesting. All `Unreadable`, whose text holds nothing of it.
- `an_unknown_word_is_unreadable`, `a_field_more_is_ignored`, `a_missing_part_is_not_known`.

### 4. [ ] Releases — *now, dry runs only*

**Files:** `.gitea/workflows/{web-release,cleanup-releases}.yml`, `web/release/{make-manifest.py,sign.sh,README.md,tests/…}` (new).

The workflow is started by hand with a version. It checks: on `main`, `web.yml` was green for this commit, higher than all releases before, same version in `Cargo.toml`. It builds the image, writes `release.json`, and makes a **draft**. The maintainer runs `sign.sh` on their own machine, which shows what it signs, attaches the signature and publishes. On another branch, and until the input `publish` is set, it only builds.

```json
{"format": 1, "version": "1.2.3", "image": "<registry>/triple-c-web@sha256:…", "postgres": "postgres@sha256:…",
 "migration": 25, "from": "1.0.0", "critical": false, "by_hand": false, "notes": "https://…"}
```

- `a_manifest_without_a_digest_is_not_made`, `a_lower_version_is_refused`, `the_signature_holds_for_this_namespace_only`, `a_changed_byte_is_noticed`.
- `it_publishes_nothing_off_main`: each step that publishes has the condition, checked by reading the workflow.
- `the_tag_is_not_one_of_the_app`: `web-v…` does not match the patterns in `build.yml`, `build-stt.yml` and `cleanup-releases.yml`. **`cleanup-releases.yml` today deletes every release whose tag does not begin with `v` and a digit, with its tag, as "legacy". It would delete all of ours. This task makes it leave out `web-v*`, with a test, before there is a first release.**

**Not before the user has answered question 1:** the first real release and the key.

### 5. [ ] The updater — *now, after the format in 4*

**Files:** `web/updater/{triple-c-web-updater,updater.conf.example,triple-c-web-updater.service,triple-c-web-updater.timer,install.sh}`, `web/updater/tests/…` (new).

It reads and writes the database only through `docker compose exec -T db psql` with fixed statements. Until task 15 the tests make the table themselves. The image's digest is in a file of its own that Compose reads (`compose.release.yml`, written whole and renamed), never in the operator's `compose.yml`.

Its state is on disk before each step (`trying`, `stopped`, `backed_up`, `started`, `going_back`), so it can go on after a cut at any point. Tests use real Compose with `postgres:18-alpine` and three small images made in the test: good, "migration fails", "starts and is not well".

- `only_a_signed_release_is_taken`: no signature, another key, another namespace, a changed file, an image that is not the signed digest.
- `an_older_or_equal_version_is_never_installed`, `a_release_that_is_too_far_is_only_announced`, and the same for `by_hand` and for an image of the operator's.
- `the_row_cannot_say_what`: SQL, paths, line breaks, 1 MiB and wrong types in each field: nothing but on/off, window and "now" has any effect. `the_host_says_no`: `enabled = no` wins.
- `the_trial_touches_nothing`: a failing migration: the old version ran without a gap, `tcw_trial` is gone.
- `the_backup_is_made_after_the_stop`: a row written in the last moment is in it.
- `one_that_is_not_well_goes_back`: old digest, all rows, the version is not tried again.
- `cut_off_at_every_step`: killed after each, then run again: the old or the new version runs with all rows. **This is question 7.**
- `without_room_nothing_begins`, `five_backups_are_kept`, `only_root_reads_them`.
- `two_at_once`: the second one ends at once.
- `a_window_is_kept`; `critical_goes_at_once_only_if_allowed`.

## A. See and update — *after snapshots is merged*

### 6. [ ] Migration, the way in, and looking

**Files:** `migrations/0023_updates.sql`, `src/updates/{send,look}.rs`, `src/updates.rs`, `src/main.rs`, `tests/updates_look.rs` (new), `tests/common/kit.rs` (new: an agent that plays the kit), `tests/db.rs`.

A worker as in `reconcile.rs`: each minute, whichever system is due for its daily look, at most 4 at once.

- `each_system_is_looked_at_once_a_day`, `they_are_spread_over_the_day`, `a_system_that_is_off_is_not_started`.
- `a_look_is_no_use`: it does not count as activity.
- `no_answer_keeps_what_was_known`; `a_system_without_docker_says_so`.
- `the_newest_migration_can_be_taken_back`, and the test that compares the constraint with `JobKind`.

### 7. [ ] The job

**Files:** `src/machines/update.rs` (new), `src/{jobs,machines}.rs`, `src/machines/work.rs`, `src/routes/{mod,updates}.rs`, `tests/{update,update_crash}.rs` (new), `tests/access.rs`.

In this pull request the steps `close` and `open` only count and end terminals; the door itself comes with task 11.

- `a_system_is_updated_and_restarted`: each step is seen; `wanted` never changes; no start at the platform.
- `nothing_to_do_ends_soon`; `a_failure_says_which`: each `result` has a sentence.
- `it_waits_for_the_other_boot`: the connection comes back with the same boot id: not done yet.
- `one_that_does_not_come_back_is_switched_on_once_more`: exactly one `stop` and one `start` at the fake.
- `the_service_stops_at_every_step`: starts again, and the kit has run once.
- `not_beside_another_job`, `not_with_an_unfinished_restore`, `not_of_a_blocked_owner`; with snapshots it works.
- `only_the_owner`: another person gets the same answer as for a system that does not exist.

### 8. [ ] Who works, and windows

**Files:** `src/updates/{in_use,due}.rs`, `src/terminals.rs` (the listing gets the program in front and the last activity), `tests/{update_due,terminals}.rs`.

- `each_kind_of_work_counts`: each one of the spec's section 5, and `an_open_tab_alone_does_not`. `what_is_not_known_counts`.
- `it_is_put_off_and_nothing_is_changed`: the kit was never called with `run`.
- `after_seven_days_it_happens_anyway`: with work going on, in the last turn; the page was warned 24 hours before.
- `two_at_a_time_on_a_platform`; `none_begins_at_the_end`; `who_had_no_turn_is_next`.
- `work_that_begins_in_between_is_noticed`: between `look` and `close`.
- `three_in_a_row_stop_the_windows`, `an_admin_lets_them_go_on`; "Update now" works meanwhile.
- `a_window_while_the_service_was_away` is not made up for.

### 9. [ ] The routes of the rules, and the admin's list

**Files:** `src/routes/updates.rs`, `src/updates/rules.rs`, `src/activity.rs`, `tests/{update_rules,access,authority}.rs`.

- `an_enforced_window_cannot_be_changed` (409) and `it_wins_over_an_older_choice`, which comes back when it ends.
- `the_admins_list_names_no_package`: the kit's answer has names in fields that do not exist; the list's text has none of them.
- `image_and_template_are_compared_without_asking_anybody`.
- `an_admin_does_not_interrupt_by_accident`: 409 in use, 202 with `even_if_in_use`, in the activity log.

### 10. [ ] The page, and the README

**Files:** `static/updates.js` (new), `static/{admin,systems,settings,app}.js`, `static/{admin,index}.html`, `static/app.css`, `web/e2e/page/tests.mjs`, `tests/browser.rs`, `web/README.md`, `web/proxmox/README.md`.

New code goes into `updates.js`; the others get as little as possible. The README corrects what it says about kernels.

- The admin's list, sums and windows; the owner's part with "Update now", whose question names the terminals that end; their own window, and the text if it is enforced.
- `it_says_when_it_was_last_looked_at`, `not_known_is_not_up_to_date`, `each_state_has_words_and_not_only_a_colour`, `by_keyboard_alone`, `on_a_phone`, and "as the system reports it".

## B. Enforce

### 11. [ ] The door

**Files:** `src/hub.rs`, `src/updates/door.rs` (new), `src/routes/connect.rs`, `src/{reports.rs,machines/set_up.rs,machines/update.rs}` (`agent_behind`), `src/routes/terminals.rs`, `tests/door.rs` (new).

A system is registered with its door **closed**, and it is opened by what the database says. Not the other way round.

- `nobody_gets_in`: each route and each kind of port that reaches a system's agent (today in `routes/{terminals,ports,finish}.rs` and `ports/pass.rs`), against a closed door.
- `only_the_services_own_work_goes_behind_it`: reads the source: `agent_behind` and `agent_with` are called only in the files that a short list names. So a later route cannot pass the door unnoticed.
- `there_is_no_moment_in_between`: 200 attempts to open a terminal while a system connects, each with a delay of its own: none gets in.
- `terminals_are_told_why`; `the_services_own_work_goes_on`.
- `after_a_restart_of_the_service_it_is_as_before`.
- `if_the_database_does_not_answer_it_stays_closed` and is asked again.
- `a_new_system_is_open`, `one_that_was_connected_by_hand_is_open`.

### 12. [ ] At start

**Files:** `src/updates/due.rs`, `src/machines/{power,update}.rs`, `src/reconcile.rs`, `static/{systems,updates}.js`, `tests/update_start.rs` (new).

- `however_it_was_switched_on`: by the button, at the platform, after a host came back: closed until it was looked at.
- `less_than_a_day_ago_is_open_at_once`; `a_lost_connection_is_no_start`: the same boot id: open.
- `without_a_network_people_get_in_with_a_warning`, and `no_answer_in_five_minutes_is_the_same`.
- `later_only_the_download_is_tried`: each hour; nobody is shut out; then "Updates are ready".
- `after_going_back_to_a_snapshot_it_is_updated_first`.
- `the_switch_is_kept`; `five_places_of_their_own` while two windows' updates run.
- `it_is_never_closed_for_good`: at every step the service, the VM or the kit goes away: open after the time that the plan gives. **This is question 3.**

### 13. [ ] Emergencies

**Files:** `migrations/0024_emergencies.sql`, `src/updates/emergency.rs`, `src/routes/{mod,updates}.rs`, `src/activity.rs`, `tests/emergency.rs` (new).

- `at_the_deadline_whoever_works`; `before_it_only_who_wants_to`; `one_that_was_updated_in_its_window_is_done`.
- `it_stays_locked_until_it_works`: 10 minutes, then hourly; then open by itself.
- `an_admin_lets_one_through`: that one, for this emergency only, with their name in the log.
- `each_reason_not_to_be_done`: held, not offered, old, still running, and `absent_is_done`.
- `two_at_once`: both must be done. `a_system_that_is_made_during_one` is concerned. `a_group_that_changes`: whoever joins is concerned, whoever leaves is not.
- `an_older_disk_is_not_done_any_more`: after a rebuild, and after going back to a snapshot, `done_at` is empty and the system is looked at again.
- `limits_of_the_deadline`; `names_that_are_no_names`: spaces, `;`, a leading `-`, 65 characters: 400.
- `another_job_ends_first`: a snapshot runs at the deadline: closed at once, updated after it.
- `the_owner_can_still_stop_rebuild_and_delete`. `no_token_can`.
- `three_in_a_row_do_not_stop_an_emergency`, but the admin's list says so.

### 14. [ ] Banner, notifications, the admin's page

**Files:** `static/{updates,shell,terminal,worker}.js`, `static/app.css`, `src/push/words.rs`, `src/push.rs`, `web/README.md`, `web/e2e/page/tests.mjs`, `tests/push.rs`.

- One notification when an emergency is made, and one an hour before the deadline if it is not done; none for a system that is done. `it_names_no_system`.
- `the_banner_is_on_every_page` and is read aloud once, not each minute.
- "At once" needs the typed word. The reason is text, never HTML.
- A locked system says why, what people can still do, and since when it has been tried.

## C. Triple-C itself

### 15. [ ] The service's half

**Files:** `migrations/0025_service_update.sql`, `src/{main,serve}.rs` (`--check`; `/healthz` stays as it is and says nothing about the version), `src/routes/{mod,service_update}.rs`, `static/updates.js`, `web/{README.md,compose.release.example.yml}`, `tests/service_update.rs` (new).

`triple-c-web --check` brings the database up to date, opens one sealed value with the master key, and ends with 0 or a sentence. `--version` prints the version; the updater asks that in the container.

- `check_opens_no_port_and_runs_no_job`: with jobs waiting in the database; the fake Proxmox is not called.
- `check_notices_the_wrong_key`.
- `the_status_is_shown_as_text`: whatever is in it, with known words only.
- `without_an_updater_it_says_so`: never looked, or not for an hour.
- The updater's tests use this migration from here on.
- The README: installing the updater, the way from a self-built image to releases, restoring, what is lost, and that a backup on the same host does not help if the host is lost.

### 16. [ ] The whole of it — *the controller*

On a throwaway VM with a copy of nothing real: install by the README; update to a good release; then one whose migration fails, one that is not well, and a power cut in the middle. After that the first real release, if the user has agreed.
