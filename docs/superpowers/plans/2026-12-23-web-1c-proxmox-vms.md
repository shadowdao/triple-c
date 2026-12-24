# Web Service 1c: Proxmox VMs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin sets up a Proxmox platform; a user creates a VM on it, which enrols by itself, and opens a Claude or bash terminal on it in the browser; they start, stop, rebuild (home and workspace kept) and delete it, and no crash of the service leaves a mess or loses data.

**Architecture:** A small typed client for the Proxmox API, whose changing calls need a proof that the guest is ours. Everything slow is a job in PostgreSQL: named steps under a lease, each of which looks at the world before it acts. A VM is a linked clone of a template with a throwaway OS disk and a data disk; the service hands it a one-time token through the QEMU guest agent, and from then on it is an ordinary 1b system.

**Tech Stack:** as 1b. No new runtime dependency: `reqwest`, `url`, `ipnet` and `aes-gcm` are there already. Guest programs are bash and Python 3 from stock Ubuntu.

**Spec:** `docs/superpowers/specs/2026-12-22-web-service-design.md`, "Admin: platforms / Proxmox", "What is kept", "How the service reaches a system", "Shared secrets", "Git access", "Using a system", "Testing", "Spike results".

**Not here:** Proxmox containers (phase 2), AWS and idle stop (phase 3), the real interface (1d). See [Put off](#put-off).

## Global Constraints

**Code**
- `app/` and `container/` are not changed. The workspace image and `triple-c-agent` are used as they are.
- All constraints of plans 1a and 1b still hold: routes only through `routes::table()`; 404 for what is not yours; `authorize_change` first in every change; no secret in a response, log, error, activity entry or `Debug` text; `--locked`; database tests fail without `TCW_TEST_DATABASE_URL`.
- A new route also needs: a fixture in `tests/access.rs` if it names somebody's object, a line in `tests/bodies.rs` if it reads a body, a line in `tests/authority.rs` if it changes something, and one in `exactly_these_routes_are_no_use_of_a_session` if pages ask it by themselves.
- Lock order in a transaction: users, platform, system, job. No transaction is open while anything waits for Proxmox or a system.
- The service changes a guest only if it is in the database **and** in the platform's pool **and** carries our tags. The Proxmox token never leaves `proxmox::client`: not to a user, an admin, a log, an error or a guest.
- What Proxmox says goes to the server log only, shortened to 500 characters without control characters. Of a call that carries a token nothing but the status is logged. Users and admins see texts written in this service.

**Data**
- The data disk is `scsi1` of its VM from creation to deletion. **No step detaches, moves, resizes, replaces or formats it**, except the delete job, which destroys the VM. A rebuild never calls "delete guest".
- Only a data disk that the service calls new **and** that is blank is formatted.

**The test cluster (live tests only, opt-in)**
- It also runs its owner's own services. Only one pool, only one node, only through an API token whose file is outside the repository. Tests take the path and never print, copy or log what is in it. No root SSH.
- **The live service's own VM is never touched**, and must not be in the pool, or the token could delete it. Live code refuses its VMID before any request.
- VMIDs, addresses, what is forbidden and at most how many VMs: `live-rules.json` beside the token, and never in this repository. Tests remove what they made, through the service's own guarded delete, and list what is left.
- Implementers do not run live tests. The controller does, after the user has agreed (see [Needs the user](#needs-the-user)).

**Testing safety**
- RULE: mutations (removing a check to see a test fail) only in a copy outside the worktree, with tests under `prlimit --data` (3 to 6 GB; `--as` breaks thread creation) and `timeout`. Never in the real tree.
- RULE: mutation runs and load loops use their own database container (`tcw-1c-<task>-pg`, tmpfs and memory capped, removed afterwards), not `tcw-test-pg`. Tasks that run at the same time have one each as well.
- `cargo -j 4`; no `docker builder prune` by subagents, since it clears the host's shared cache (once at the end, by the controller); no push, merge or `git stash`; no file `rm` that would ask the user something. Test containers have random names and are removed by the ID Docker gave.

## Review Focus

1. **The service dies after Proxmox accepted a call and before that was saved.** Nothing is made twice and nothing is left behind. (Tasks 4, 5, 6: `every_call_may_be_the_last`)
2. **An admin attached another disk to a VM, or moved it out of the pool.** Delete refuses and says why; it destroys nothing. (Task 5)
3. **Somebody runs `sudo poweroff` inside.** The system shows as stopped, no longer counts as running, and starts again. (Task 5)
4. **Proxmox is away for an hour in the middle of a rebuild.** The job waits, then finishes or goes back; the data disk is where it was. (Task 6)
5. **The new image cannot be pulled, or its container does not start.** The old machine comes back with its credential and data. (Task 6)

## File Structure

| File | Responsibility |
|---|---|
| `web/server/src/proxmox/{mod,client,types,proof}.rs` | The API client; `proof.rs` decides whether a guest is ours |
| `web/server/src/platforms.rs`, `routes/platforms.rs` | Platforms, their check, sizes |
| `web/server/src/jobs.rs` | Jobs: queue, lease, steps, going back. Knows nothing of Proxmox |
| `web/server/src/machines.rs` | The VM behind a system: table, state, limits, addresses |
| `web/server/src/machines/{work,create,power,delete,rebuild}.rs` | The steps of each job |
| `web/server/src/reconcile.rs` | Compares the database with Proxmox every minute |
| `web/server/src/injection.rs`, `git_access.rs` | What a terminal is given; git credentials and first set-up |
| `web/server/src/limits.rs` | Limits per user |
| `web/server/tests/common/proxmox.rs` | The fake Proxmox |
| `web/proxmox/{build-template.sh,README.md,guest/*,tests/*}` | Template script, programs in the VM, setup guide |

Migrations have fixed numbers, so that parallel tasks do not collide: `0006_platforms` (Task 1), `0007_jobs` (3), `0008_machines` (4), `0009_system_secrets` (7), `0010_limits` (8).

## Order

```
1 client+platforms ─┐
2 template+guest ───┼─► 4 create: FIRST USABLE VM ─┬─► 5 start/stop/delete ─┐
3 jobs ─────────────┘                              ├─► 6 rebuild            ├─► 9 page, live, docs
                                                   ├─► 7 secrets, git       │
                                                   └─► 8 limits, memory ────┘
```

1, 2 and 3 can run at the same time, and then 5, 6, 7 and 8, each in a worktree of its own from the merge of what it depends on. They all add rows to `routes/mod.rs` and to the four route tests: merge in the order of their numbers. The service is not deployed for others before Task 8 is in.

---

### Task 1: Proxmox client and platforms

**Files:** Create `src/proxmox/{mod,client,types,proof}.rs`, `src/platforms.rs`, `src/routes/platforms.rs`, `migrations/0006_platforms.sql`, `tests/{proxmox,platforms}.rs`, `tests/common/proxmox.rs`. Modify `src/lib.rs`, `src/crypto.rs`, `src/routes/mod.rs`, the route tests.

**Tables:** `installation(id uuid)`, one row, made by the migration with `gen_random_uuid()`. `platforms(id, name UNIQUE, url, ca, sealed, node, pool, storage, bridge, template_vmid, vmid_first, vmid_last, network jsonb, image, connect_url, connect_ca, max_running_cores, max_running_memory_mib, enabled, checked_at, findings jsonb, api_reachable boolean NULL, created_at)`. `sizes(id, platform_id ON DELETE CASCADE, name, cores, memory_mib, data_gib)`, name unique per platform.

**Interfaces — Produces:**
- `Vmid(u32)` (100 to 999999999), `NodeName`, `VolumeId`, `Upid`, `Digest`: checked when made, since they become parts of paths. `ApiToken::parse("user@realm!name=uuid")`, `Zeroizing`, `Debug` redacted.
- `Proxmox::new(url: &Url, ca: Option<&str>, token: &ApiToken) -> anyhow::Result<Proxmox>`, cloneable. Reading, all `-> Result<_, PveError>`: `version()`, `permissions()`, `guests() -> Vec<Listed>` (`GET /cluster/resources?type=vm`: `vmid, node, name, power: Power, tags, pool, is_template`), `is_free(Vmid) -> bool` (`/cluster/nextid?vmid=`), `config(&NodeName, Vmid) -> VmConfig` (`digest, description, tags, lock, is_protected, disks: BTreeMap<String, Disk>, unused: BTreeMap<String, VolumeId>, net0`), `task(&NodeName, &Upid) -> TaskState` (`Running | Ok | Failed`), `running_tasks(&NodeName, Vmid) -> Vec<Upid>`.
- `enum PveError { Unreachable, TimedOut, Unauthorized, Denied, Refused(u16), Broken }`, `is_transient()` for the first two, 5xx with "can't lock file" or "got timeout", and 595 to 599.
- `struct Expected { installation: Uuid, system: SystemId, vmid: Vmid, node: NodeName, pool: String }`; `Proxmox::prove(&Expected, Marks) -> Result<Owned, NotOurs>` with `enum Marks { Tags, TagsOrDescription }` and `enum NotOurs { Gone, Foreign(&'static str), Pve(PveError) }`. **`Owned` can be made only there.** It holds the config that was read and when.
- Changing calls take `&Owned`, and fail as `Foreign` if that is older than 10 seconds: `configure(&Owned, &[Change]) -> Option<Upid>`, `start`, `shutdown(timeout)`, `stop`, `destroy`, `agent_ping`, `agent_write(path, Zeroizing<String>)`, `set_firewall(&Firewall)`. `configure` always sends the `digest`. `enum Change` lists exactly what later tasks need, never a free name: `Tags, Cores, MemoryMib, Net0, IpConfig, NameServer, OnBoot(false), Protection(bool), NewDataDisk{storage, gib}, OsFromTemplate{storage, template: VolumeId}, OsVolume(VolumeId), DropUnused{slot, volume: VolumeId}`. No change names `scsi1` but `NewDataDisk`, which is refused if `scsi1` or any `unused` is there; `DropUnused` is refused if that slot does not hold that volume.
- `Proxmox::clone_template(template: Vmid, new: Vmid, name, description, pool) -> Upid`: the only change without a proof, as there is no guest yet.
- `platforms::client(&AppState, &Platform) -> Result<Proxmox, ApiError>`; `platforms::find(db, id) -> Result<Platform, ApiError>`; `AppState.sealer: Arc<Sealer>`; `AppState.installation: Uuid`, read in `main::start`, and settable in tests.
- Admin: `GET, POST /api/platforms`, `PUT, DELETE /api/platforms/{id}`, `POST /api/platforms/{id}/check`, `POST /api/platforms/{id}/sizes`, `DELETE /api/sizes/{id}`. `SignedIn`: `GET /api/sizes` → `[{id, platform, name, cores, memory_mib, data_gib}]` of enabled platforms, and nothing else about these.

**Marks on a guest.** Tags `triple-c`, `tci-<installation>` and `tcs-<system>`. A clone cannot be given tags, so its description, which is set in the same call, is `Triple-C system <system> of installation <installation>`; only steps before tagging accept that instead.

**Rules:**
- TLS as in the design: always checked. With a `ca` only that is trusted. No proxy from the environment, no redirects, 10 seconds to connect, 20 for a call, at most 4 MiB of answer, parameters in the body and never in the URL of a changing call.
- `network` is `{addressing: "dhcp" | {first, last, prefix, gateway, dns: [..], except: [..]}, blocked: [CIDR], allowed: [{net, port}]}`. `blocked` is 10/8, 172.16/12, 192.168/16, 100.64/10 and 169.254/16 unless given.
- `ca` and `connect_ca` are PEM of at most 16 KiB each, because `enrol.json` must fit into the guest agent's 60 KiB.
- The token is write-only: `GET` says `has_token: true`. `PUT` without one keeps it, **unless the URL or `ca` changes**: then it must be given again, or whoever becomes an admin could have it sent to a host of theirs. It is sealed with the context `platform:<id>`.
- `crypto::check_key` must also refuse to make a new `key_check` if there are platforms.
- With systems on it, a platform can be neither deleted nor given another URL host, node, pool or storage (409).
- **The check** answers `[{level: "error"|"warning"|"ok", text}]`: version 9 or later; the pool, storage and bridge can be used; the template exists in the pool on the node, is a template, has `agent` on, `scsi0`, no `scsi1`, and version 1 in its description; the VMID range is not used by others; and the agent URL's host, looked up by the service, and the DNS servers are not in `blocked` without being in `allowed`: at home the proxy often has a private address, and the VMs would never connect. Each missing privilege is an error by name and path: on `/pool/<pool>` `Pool.Audit VM.Allocate VM.Audit VM.Clone VM.Config.CPU VM.Config.Cloudinit VM.Config.Disk VM.Config.Memory VM.Config.Network VM.Config.Options VM.PowerMgmt VM.GuestAgent.Audit VM.GuestAgent.FileWrite`; on `/storage/<s>` `Datastore.Audit Datastore.AllocateSpace`; on `/sdn/zones/localnetwork/<bridge>` `SDN.Use`. Warnings: any of `VM.*` outside the pool; guests in the pool that are not ours ("this token can delete them"); `api_reachable`.

**The fake** (`FakeProxmox`) is an HTTPS server with a certificate made by `rcgen`, on a loopback port. It behaves like Proxmox where data is at stake: replacing a disk makes the old one `unusedN`; `destroy` and `DropUnused` really remove volumes, and `destroyed() -> Vec<String>` says which; `protection` refuses `destroy`; a wrong digest, a lock or a taken VMID is an error; clone, start and disk changes are tasks that finish later; it refuses any parameter it does not know. `fail(call: usize, How)` with `How::{Refuse(u16), LoseAnswer, FailTask, Away(Duration)}`, `calls() -> Vec<String>`, `on_start(hook)`.

- [ ] **Step 1: Write failing tests.** `tests/proxmox.rs`: `a_wrong_certificate_is_refused`; `redirects_are_not_followed` (the second host sees no request); `a_guest_without_our_tags_is_not_ours`, `…_of_another_installation_…`, `…_of_another_system_…`, `…_outside_the_pool_…`; `an_old_proof_is_no_proof`; `the_data_disk_cannot_be_replaced`; `only_the_named_unused_volume_is_dropped`; `a_changed_config_is_not_overwritten` (digest); `the_token_is_in_no_text` (all of `Debug`, errors and the captured log at `trace`, for each kind of failure, with a fake that repeats the request in its answer). `tests/platforms.rs`: `a_platform_never_shows_its_token`; `another_url_needs_the_token_again`; `the_check_names_each_missing_privilege`; `the_check_warns_about_other_guests_in_the_pool`; `the_check_finds_an_agent_url_that_is_blocked`; `users_see_sizes_and_nothing_else`; `a_platform_in_use_stays`; `the_key_check_counts_platforms`.
- [ ] **Step 2: Run** `cargo test --test proxmox --test platforms` — expect failure.
- [ ] **Step 3: Implement.** Changes to platforms and sizes are recorded (`create_platform`, `update_platform`, `delete_platform`, `create_size`, `delete_size`), without URL parameters or token.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Commit** `feat(web): Proxmox platforms and a client that proves what is ours`

### Task 2: Template and the programs in the VM

**Files:** Create `web/proxmox/build-template.sh`, `web/proxmox/README.md`, `web/proxmox/guest/{triple-c-guest,triple-c-data.service,triple-c-enrol.path,triple-c-enrol.service,triple-c-workspace.service,docker.conf,connect.conf,tmpfiles.conf,apt.conf}`, `web/proxmox/tests/{test_guest.py,run.sh}`. Modify `.gitea/workflows/web.yml`.

Start from the spike, `/home/claude/triple-c-web-spikes/template/`, which worked; copy what is needed, since that directory is not in the repository. Leave out `home-merge.py`.

**Interfaces — Produces:** the file the service writes, `/run/triple-c/enrol/enrol.json`:

```json
{"version": 1, "system": "<uuid>", "token": "<43 characters>",
 "connector": {"url": "wss://…/connect", "ca": null, "agent": "127.0.0.1:47900"},
 "workspace": {"image": "ghcr.io/…"}, "data": {"new": true}}
```

`triple-c-guest enrol | data | up`, Python 3 without packages. The template carries the tag `triple-c-template` and the description `Triple-C template version 1`.

**`build-template.sh VMID --connector FILE [--storage S] [--bridge B] [--pool P]`**, as root on the node: the verified Ubuntu 26.04 cloud image, `docker.io`, `qemu-guest-agent`, the static connector of `web/connector/Dockerfile`, `net.ifnames=0`, `ciupgrade=0`, SSH masked, no user with a password, machine identity removed, converted to a template. A failure removes only the VMID that this run made. `docker.io` and `containerd` are kept out of unattended upgrades, because restarting them ends all terminals; a rebuild from a newer template brings them.

**Rules in the VM:**
- `enrol` runs when the file appears. The guest agent's file arrives world-readable and in pieces, so its directory is root-only on tmpfs, and reading is repeated for 10 seconds until it is whole JSON. It writes, each to a temporary file that is renamed, 0600: `/var/lib/triple-c/config.json` (the connector's part), `/var/lib/triple-c/workspace.json`, `/var/lib/triple-c/agent-token` if there is none, a second copy of that in `/var/lib/triple-c-agent/token` (the state directory is the connector's alone), `/var/lib/triple-c/machine` (`/sys/class/dmi/id/product_uuid`), and last `/run/triple-c/token`. Then it removes the file. It never touches `credential`. The same for a second file: that is how a machine that restarted before its first welcome gets another token.
- Only if `data.new`, it makes `/run/triple-c/may-format`, which is on tmpfs: a later start can never format.
- `data` finds the disk at `/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1`. An ext4 labelled `tc-data` is mounted at `/data`. Anything else is an error, but for a disk that `blkid` does not recognise, whose first 64 MiB and last MiB are zero, **and** `may-format`: that is formatted. `/data/.triple-c/system` holds the system's ID, is written after formatting, and must match `workspace.json`, or nothing starts.
- Docker is not enabled. `triple-c-workspace.service` starts it, after `triple-c-data.service`; `docker.conf` makes Docker require the data disk.
- `up` pulls the image if it is not there, fills `/data/home` from it if there is none (in `/data/.triple-c/seed`, then renamed), and runs one container, `workspace`: `--init --restart unless-stopped`, `/data/home` on `/home/claude`, `/data/workspace` on `/workspace`, the Docker socket, port 47900 on 127.0.0.1 only, and the token **as a file**: `/var/lib/triple-c-agent/token` mounted read-only at `/run/triple-c-agent-token` with `TRIPLEC_AGENT_TOKEN_FILE` naming it, so it is not in `docker inspect`. A failed `up` is tried again every 15 seconds.
- `connect.conf` is a drop-in for the unchanged `triple-c-connect.service`: it starts only with a `config.json`, and `ExecStartPre` refuses if `product_uuid` is not that in `machine`. So a VM that an admin cloned does not call with the original's credential.
- Nothing prints a token.

- [ ] **Step 1: Write failing tests** in `test_guest.py`, with paths replaced and `blkid`, `mkfs.ext4`, `mount` and `docker` as recording stand-ins, and with image files as disks: `a_file_in_pieces_is_waited_for`; `the_token_file_is_whole_or_absent`; `a_second_token_replaces_the_first`; `an_existing_credential_is_left_alone`; `a_disk_not_called_new_is_never_formatted` (blank, ext4, random bytes, a partition table); `a_new_disk_with_data_is_not_formatted`; `may_format_does_not_survive_a_restart`; `a_disk_of_another_system_is_refused`; `an_interrupted_seed_starts_again`; `the_home_is_seeded_once`; `the_agent_token_is_no_argument_and_no_variable`; `no_output_has_a_token`.
- [ ] **Step 2: Run** `web/proxmox/tests/run.sh` — expect failure.
- [ ] **Step 3: Implement**, with `python3 -I`, `bash -n` and `shellcheck` in the same script.
- [ ] **Step 4: README**, the setup guide: the exact commands for role, user, token (`--privsep 1`) and ACLs with the privileges of Task 1; a pool that holds nothing else, **above all not the service itself**; building the connector and the template; that storage must give zeroed volumes (ZFS, LVM-thin, Ceph, qcow2); taking static addresses out of DHCP; and the firewall: what the service sets for each VM (Task 4), that it does nothing until the datacenter's firewall is on, what turning that on means for other guests, and a separate VLAN or an isolated VNet as the other way.
- [ ] **Step 5: CI** runs `run.sh`; needs neither KVM nor Proxmox.
- [ ] **Step 6: Run** — expect pass.
- [ ] **Step 7: Commit** `feat(web): VM template that enrols by itself`

### Task 3: Jobs

**Files:** Create `src/jobs.rs`, `migrations/0007_jobs.sql`, `tests/jobs.rs`. Modify `src/lib.rs`, `src/main.rs`.

**Table:** `jobs(id, system_id, kind, phase 'forward'|'back', step, step_since, data jsonb, state 'waiting'|'done'|'failed', error, tries, not_before, lease uuid NULL, lease_until, actor_id, actor_label, address, created_at, finished_at)`, with a partial unique index that allows one `waiting` job per system. (A running job is a waiting one with a lease.) `system_id` is no foreign key: the last step of a deletion removes the system, and its job must still be there to be finished.

**Interfaces — Produces:**

```rust
pub enum JobKind { Create, Start, Stop, Rebuild, Delete }
pub struct Job { pub id: JobId, pub system: SystemId, pub kind: JobKind, pub phase: Phase,
                 pub step: String, pub data: Value, pub error: Option<String>, pub actor: Actor }
/// `Conflict("something else is being done with this system; wait until it is finished")`
pub async fn enqueue(tx: &mut Transaction<'_, Postgres>, system: SystemId, kind: JobKind,
                     data: Value, actor: Actor) -> Result<JobId, ApiError>;
pub async fn unfinished(db: impl PgExecutor<'_>, system: SystemId) -> anyhow::Result<Option<Job>>;

pub trait Work: Send + Sync + 'static {
    fn first(&self, kind: JobKind, phase: Phase) -> &'static str;
    /// `None`: tried for ever.
    fn limit(&self, job: &Job) -> Option<Duration>;
    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Result<Next, StepError>>;
}
pub struct Next { pub to: To, pub tx: Option<Transaction<'static, Postgres>>, pub after: Option<Box<dyn FnOnce() + Send>> }
pub enum To { Step(&'static str), Again(Duration), Done }
/// Both texts are for the user, and written in this service.
pub enum StepError { Retry(String), Fail(String) }
impl Running { pub async fn save(&mut self) -> Result<(), StepError>; pub fn may_act(&self) -> Result<(), StepError>; }
pub async fn work(pool: PgPool, work: Arc<dyn Work>, wake: Arc<Notify>, timing: JobTiming, stopping: CancellationToken);
```

`JobTiming`: lease 60 s, renewed every 15 s, polling every 1 s, waits after `Retry` 2 s doubling to 60 s, at most 8 jobs at once. `AppState.wake_jobs: Arc<Notify>`.

**Rules:**
- A job is claimed with `FOR UPDATE SKIP LOCKED`, if it is due and has no lease or one that has run out, and gets a new random `lease`. **Every write of a job names its lease** and fails if that is no longer the job's, so a copy of the service that was suspended changes nothing in the database. A renewal that fails drops the step at once.
- Calls to Proxmox cannot be fenced that way. So `may_act`, which every step calls right before each changing call, fails unless the lease has more than 30 seconds left; a call takes at most 20.
- The next step, `data` and what the step did to other tables are saved together: in `Next.tx` if there is one. `after` runs only if that commit succeeded, which is what `Hub::activate` needs.
- `Fail`, or a step over its limit, in phase `forward` starts phase `back`; the first error stays the job's. When `back` is done the job is `failed`. In `back`, `Fail` is retried like `Retry`, with an error in the server log: giving up would leave an orphan.
- The end of every job is an activity entry in the same commit, by the job's actor: `create_finished`, `start_finished` and so on, with `Ok` or `Failed`. What a request writes says only that it was asked for.
- A step that panics counts as `Retry("internal error")`.
- When the service stops, no job is claimed, running steps are dropped and their leases given back. A dropped step is the same as a crash, and must be able to start again.
- `data` never holds a secret: it is readable in the database and in backups.
- Finished jobs are removed after 30 days, in `prune_daily`.

- [ ] **Step 1: Write failing tests** with a scripted `Work`: `steps_run_in_order_and_are_saved`; `a_second_job_is_a_conflict` (two at once); `a_killed_worker_is_continued_by_another` at each step; `two_workers_never_run_one_job_together` (100 jobs, 4 workers); `a_suspended_worker_changes_nothing` (its lease is taken meanwhile); `no_action_with_a_lease_about_to_end`; `what_a_step_changed_is_saved_with_it_or_not_at_all`; `after_runs_only_after_the_commit`; `a_failure_goes_back_and_keeps_its_reason`; `a_step_over_its_limit_goes_back`; `going_back_never_gives_up`; `a_panic_is_tried_again`; `stopping_gives_leases_back`.
- [ ] **Step 2: Run** `cargo test --test jobs` — expect failure.
- [ ] **Step 3: Implement.** Until Task 4, `main` starts no worker.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Commit** `feat(web): jobs that survive a restart`

### Task 4: Create a VM

**Files:** Create `src/machines.rs`, `src/machines/{work,create}.rs`, `migrations/0008_machines.sql`, `tests/{machines,create_vm}.rs`, `tests/live_proxmox.rs` (`#[ignore]`). Modify `src/{lib,main,systems}.rs`, `src/routes/{mod,systems}.rs`, the route tests, `tests/common/proxmox.rs`.

**Depends on:** 1, 2 (the format of `enrol.json`), 3.

**Table:** `machines(system_id PRIMARY KEY ON DELETE CASCADE, platform_id ON DELETE RESTRICT, cores, memory_mib, data_gib, image, vmid NULL, address text NULL, os_volume, data_volume, data_ready boolean DEFAULT false, wanted 'running'|'stopped', power 'running'|'stopped'|'missing'|NULL, power_since, failure text NULL)`, unique `(platform_id, vmid)` and `(platform_id, address)`.

**Interfaces — Produces:**
- `machines::find(db, SystemId) -> anyhow::Result<Option<Machine>>`: call it only after `systems::find`.
- `machines::admit(tx, platform: Uuid, owner: Uuid, needs: Needs) -> Result<(), ApiError>`, `struct Needs { new_system: bool, cores: i32, memory_mib: i32 }`: locks the platform's row, and refuses (409) what exceeds the platform's `max_running_*`. All with `wanted = 'running'` count. Task 8 adds the user's limits here.
- `machines::state(&Machine, job: Option<&Job>, connected: bool, now) -> SystemState`, a pure function: `creating, starting, running, unreachable, stopping, stopped, rebuilding, deleting, failed`. Running without a connection is `starting` for 5 minutes from `power_since`, then `unreachable`. `failure`, which a failed creation or deletion sets and the next job that is done clears, makes it `failed`; after another failed job the state is what the machine does, and `error` says what went wrong.
- `struct MachineWork(AppState)`, which implements `jobs::Work` and passes each kind to its module. Shared helpers for the steps, in `work.rs`: `prove(&Machine, Marks) -> Result<(Proxmox, Owned), StepError>`; `act(&mut Running, name, call)`, which first waits for `running_tasks` of this VMID, since the answer to an earlier call may have been lost, then calls `may_act`, saves the `Upid` in `data` and waits for the task; `power_off(&mut Running)`; `deliver(&mut Running, new_data: bool)`; `healthy(&AgentClient)`.
- `systems::enrolled(db, SystemId, except: Option<CredentialId>) -> anyhow::Result<Option<(CredentialId, State)>>`: the newest credential that is not revoked and is not `except`, which is the old machine's in a rebuild and `None` here.
- `POST /api/systems` (`SignedIn`) `{name, size_id}` → 202 `{id}`. `GET /api/systems` and the new `GET /api/systems/{id}` (object) give `id, name, state, connected, last_seen, size, platform, created_at, step, error`; both are no use of a session, since pages poll them.

**The request**, in one transaction: `authorize_change`, the size of an enabled platform, `admit`, `systems::create`, the machine's row with a free static address (the lowest; none left is 409), the job, and the entry `create_system`.

| Step | Looks first | Then |
|---|---|---|
| `reserve` | a VMID is saved | the lowest in the platform's range that no row has and `is_free` |
| `clone` | the VMID in the pool with our description: goes on once its `lock` is gone. Taken by something else: back to `reserve` | `clone_template`, named `tc-` and 8 characters of the system's ID |
| `configure` | tags are there | first tags, then cores, memory, `onboot` 0, `protection` 1, `net0` with the MAC it has, bridge and `firewall=1`, `ipconfig0`, name server |
| `data_disk` | `scsi1` is there: its volume is saved | `NewDataDisk`; saves `data_volume` and `os_volume` |
| `firewall` | | incoming dropped; outgoing: DNS and `allowed` accepted, `blocked` and all of IPv6 dropped, the rest accepted; `macfilter` on, and `ipfilter` with a static address, `dhcp` without one. It is set whole each time, before the first start |
| `start` | it runs | `start`, waits for the guest agent (5 minutes) |
| `enrol` | `enrolled`: its ID is saved | `deliver`; waits; after 3 minutes without an enrolment, again with a new token |
| `verify` | | `health`, `id -u` is 1000 as `claude`, `/workspace` and `/home/claude` can be written; the probe below; then `data_ready`, `power` and the job are saved together |

`verify` has 20 minutes, since the image is pulled then; the others have 10.

**The token.** `deliver` makes it with `systems::new_enrolment`, commits, and writes `enrol.json` with `agent_write`. It exists in memory for that moment, and after a crash another is made, which cancels it. `connect_url` is the platform's, otherwise `/connect` at `TCW_PUBLIC_URL` with `wss`. `data.new` is `!data_ready`.

**The probe** asks from inside the workspace whether the Proxmox API's address and port accept a connection within 3 seconds, and saves the answer as the platform's `api_reachable`. The owner could falsify it, so it only informs the admin.

**Going back** (`remove`): `prove` with `TagsOrDescription`; stop; `Protection(false)`; `destroy` with `purge=1` and `destroy-unreferenced-disks=0`; wait until it is gone; `revoke_all`, and in `after` `Hub::disconnect_system`; then `failure` is the job's error, `wanted` is `stopped`, and `vmid` and `address` are free. The system stays in the list until its owner deletes it. This is allowed **only while `data_ready` is false**, that is before the owner could use it. If `NotOurs::Foreign`, nothing is destroyed and the VMID stays with the row, for an admin to look at.

- [ ] **Step 1: Write failing tests** with `FakeProxmox`, whose started VM reads the written file and connects a `common::machine::Machine`: `a_user_creates_a_vm_and_types_in_its_terminal` (through the API and `/attach`); `every_call_may_be_the_last` (for each n: the worker is killed right after the n-th call to Proxmox, with and without its answer; another finishes; there is one VM with one data disk, and nothing was destroyed); `every_failure_leaves_nothing` (for each n: the n-th call is refused until going back begins; no guest, volume, address or good credential is left); `a_vmid_taken_meanwhile_is_not_ours`; `a_guest_of_somebody_else_survives_going_back`; `two_users_get_different_vmids_and_addresses`; `a_lost_token_is_replaced`; `a_verified_vm_is_never_removed_by_going_back`; `the_platform_can_be_full` (two at once for the last place); `a_blocked_owner_gets_no_machine`; `the_token_is_only_in_the_file` (calls, tables, log and activity are searched for it); `states_are_told_apart` (the pure function, as a table).
- [ ] **Step 2: Run** `cargo test --test machines --test create_vm` — expect failure.
- [ ] **Step 3: Implement**, and start the worker in `main`.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Live test** `a_vm_from_nothing`, to be run by the controller: it needs `TCW_LIVE_PROXMOX` (the directory with token and CA) and `TCW_LIVE_ADDRESS` (an address of this machine that the VMs reach), and enforces the rules above in code. The service runs behind HAProxy with a test certificate that goes in as `connect_ca`. First it checks the [facts](#not-yet-proven-on-proxmox), then it creates, types in a terminal, restarts the VM, types again, and removes everything. Record the times.
- [ ] **Step 6: Commit** `feat(web): a system that is a Proxmox VM`

### Task 5: Start, stop, delete, and what Proxmox says

**Files:** Create `src/machines/{power,delete}.rs`, `src/reconcile.rs`, `tests/{power,delete_vm,reconcile}.rs`. Modify `src/main.rs`, `src/routes/{mod,systems,users,platforms}.rs`, the route tests, `tests/live_proxmox.rs`.

**Depends on:** 4.

**Interfaces — Produces:**
- Object routes, 202: `POST /api/systems/{id}/start`, `POST /api/systems/{id}/stop`, `DELETE /api/systems/{id}` `{name}`. A system without a machine answers 409 to the first two.
- Admin: `GET /api/admin/systems` (`id, name, owner, state, size, platform`), `POST /api/admin/systems/{id}/stop`, `DELETE /api/admin/systems/{id}` `{name}`; through `systems::find_for_admin(tx, &CurrentUser, SystemId)`, which only these three use. Never terminals or secrets.
- `reconcile::run(state, stopping)`, every minute and at the start, and at once through `AppState.wake_reconcile: Arc<Notify>`. `GET /api/platforms` shows its last result: `unreachable_since`, and `unknown_guests`, those with our installation's tag and no row. They are never deleted.

**Start:** `admit`, `wanted = 'running'`, job. Steps `prove`, `start`; done when Proxmox says that it runs. The connection follows by itself with the saved credential. **Stop:** `wanted = 'stopped'` once it is off. `shutdown` with 90 seconds, then `stop`. A stopped system keeps its address and disks.

For these two, and for a deletion that fails, going back is one step that changes nothing at Proxmox: it saves `failure` for a deletion, and nothing for the others.

**Delete.** The name must be exactly the system's, otherwise 400. In the request's transaction: `revoke_all`, the job, the entry `delete_system`; after the commit `Hub::disconnect_system`.

| Step | |
|---|---|
| `check` | `prove` with `Tags`. **Every disk of the VM must be known**: `scsi0` is `os_volume`, `scsi1` is `data_volume`, and there is one cloud-init drive. Anything else, also an `unused` one (a rebuild removes its own before it is finished): the job fails, nothing is destroyed, the error names the slot |
| `off` | `stop` |
| `destroy` | proves again and compares the disks again; `Protection(false)`, then `destroy` with `purge=1` and `destroy-unreferenced-disks=0` |
| `forget` | the system's row is removed |

`check` failing leaves the system shut out, with its data, and `failed`; delete can be asked for again, and a rebuild lets it back in. From `destroy` on it is tried for ever, unless the proof or the disks no longer agree: then it fails like `check`. A guest that is not in the listing counts as gone only if `is_free(vmid)` agrees; otherwise somebody took it out of the pool, and the job fails and says so. A system without a VMID is only removed from the database.

**Reconcile.** One listing for each platform. A listing says nothing about a system that has a job, or whose job finished after the listing was begun. Otherwise `power` follows it, and `wanted` follows `power`, so somebody who runs `poweroff` frees their quota. A guest that is not listed is `missing`, which shows as `failed` with "its machine is no longer in Proxmox"; **no row is ever deleted for that**. A platform that does not answer changes nothing but `unreachable_since`.

**Blocked users.** Reconcile stops the running systems of blocked owners (entry by `the service`), and `set_blocked` wakes it. The data stays. Unblocking starts nothing.

- [ ] **Step 1: Write failing tests:** `stop_and_start_keep_the_terminal_route_working`; `a_vm_that_does_not_shut_down_is_stopped`; `delete_needs_the_exact_name`; `delete_destroys_the_vm_and_its_two_disks_only`; `delete_refuses_a_disk_it_does_not_know`; `delete_refuses_a_vm_outside_the_pool_or_without_our_tags`; `delete_of_a_failed_system_needs_no_proxmox`; `every_call_may_be_the_last` for each of the three jobs; `deleting_closes_terminals_with_4404_and_the_connector_is_refused`; `poweroff_inside_shows_as_stopped_and_frees_the_quota`; `an_old_listing_does_not_undo_a_start`; `an_unreachable_platform_changes_no_state`; `unknown_guests_are_listed_and_left_alone`; `blocking_stops_the_machines_and_keeps_the_disks`; `an_admin_stops_and_deletes_but_sees_no_terminal`.
- [ ] **Step 2: Run** them — expect failure.
- [ ] **Step 3: Implement.** Then, in a copy, remove the comparison of disks, the proof and the name in turn; a test must fail each time.
- [ ] **Step 4: Run** all tests — expect pass. Extend the live test by stop, start and delete.
- [ ] **Step 5: Commit** `feat(web): start, stop and delete systems`

### Task 6: Rebuild, with home and workspace kept

**Files:** Create `src/machines/rebuild.rs`, `tests/rebuild.rs`. Modify `src/systems.rs`, `src/machines/work.rs`, `src/routes/{mod,systems}.rs`, the route tests, `tests/live_proxmox.rs`.

**Depends on:** 4. Uses `power_off` from there, not Task 5.

**Interfaces — Produces:** `POST /api/systems/{id}/rebuild` (object, 202); `systems::revoke_pending(tx, SystemId) -> anyhow::Result<Vec<CredentialId>>`; `systems::revoke(tx, CredentialId) -> anyhow::Result<()>`. Both lock the system's row first, as everything there does.

**The request**, in one transaction: 409 if there is no machine or `data_ready` is false; `admit`, if the system is stopped, and `wanted = 'running'`, since a rebuilt machine is left running; the job and the entry `rebuild_system`.

**What it does.** The VM stays the same guest: same VMID, address and **data disk, which stays in its slot**. Only the OS disk is replaced by a new copy of the current template, and the machine enrols afresh and runs the platform's current image. That brings a new image, Docker, connector and kernel alike. Installed packages and running processes are lost; the API's documentation and the page say so before.

| Step | |
|---|---|
| `prepare` | `revoke_pending`, and in `after` `Hub::disconnect` for each: what an earlier rebuild left must not be taken for this one. `prove`; `scsi1` must be `data_volume` and `data_ready` true. Saves the old OS volume, the old image and the ID of the active credential, if there is one, in `data` |
| `off` | `power_off` |
| `replace` | done if `scsi0` is another volume than the saved one. `Protection(false)`, then `OsFromTemplate`: Proxmox makes the new disk and puts the old one under `unusedN`. Then reads the config: `scsi1` as before, the old volume still there, otherwise `Fail` |
| `start`, `enrol` | as in Task 4, with `data.new` **always false**, and `except` the saved credential: the old machine's must not pass for the new one's |
| `verify` | as in Task 4, through `Hub::pending_agent`, or `Hub::agent` if there was no active credential when it began: then the new one is active at once |
| `activate` | done if this job's credential is active already; otherwise `systems::activate` in `Next.tx`, `Hub::activate` in `after`. `false`: `Fail` |
| `clean` | `DropUnused` with the slot **and** the saved old volume; done if no slot has that volume any more; `os_volume` and `image` are the new ones; `Protection(true)` |

**`activate` is the point of no return.** Before it, any failure goes back, each part only as far as it is needed: off; `OsVolume(<old>)`, unless `scsi0` is that already; drop the new volume; `revoke` the credential this job enrolled, if any, and in `after` `Hub::disconnect`; `revoke_pending`; `Protection(true)`; start, unless the system was stopped before. The old machine has its credential, which was never revoked, and connects by itself. After it, `clean` is tried for ever and never goes back; the system can be used meanwhile. A repeated `activate` finds the credential active and goes on: a new rebuild cannot have begun, because this job is unfinished.

Going back restores the machine, not the data: what the new container wrote to the home folder stays.

`POST …/disconnect` works during a rebuild, as it is there for emergencies. Both credentials are then revoked, the job goes back, and the system shows as `unreachable` until it is rebuilt: the new OS disk has no `credential` file, so it can enrol again.

- [ ] **Step 1: Write failing tests:** `a_rebuild_keeps_what_was_written` (the fake keeps bytes for each volume); `the_data_disk_is_in_its_slot_after_every_call` (checked after every single call of every test here); `every_call_may_be_the_last`, and once more with each call refused until going back begins: the result is the new machine, or the old one connected again, and never a third; `nothing_but_the_old_os_disk_is_ever_destroyed`, and when going back nothing but the new one; `an_image_that_does_not_start_goes_back`; `proxmox_away_for_an_hour_loses_nothing` (paused clock); `a_leftover_pending_machine_is_not_activated`; `the_old_credential_does_not_pass_for_the_new`; `disconnect_during_a_rebuild_shuts_both_out`; `a_shut_out_system_enrols_again_by_rebuilding`; `a_disk_never_verified_is_not_rebuilt`.
- [ ] **Step 2: Run** `cargo test --test rebuild` — expect failure.
- [ ] **Step 3: Implement.** Then, in a copy, send `data.new: true`, drop the check of `scsi1`, and drop the first `unused` instead of the saved one: a test must fail each time.
- [ ] **Step 4: Run** all tests — expect pass. Live: write files, rebuild, compare checksums; then rebuild with an image that does not exist, and compare again.
- [ ] **Step 5: Commit** `feat(web): rebuild a system and keep its data`

### Task 7: What a terminal is given; git; set-up script

**Files:** Create `src/{injection,git_access}.rs`, `migrations/0009_system_secrets.sql`, `tests/{injection,git_access}.rs`. Modify `src/{terminals,secrets}.rs`, `src/machines/{create,rebuild}.rs`, `src/routes/{terminals,systems,secrets,mod}.rs`, `tests/common/terminals.rs`, the route tests.

**Depends on:** 4. If Task 6 is not merged yet, its last step gets the set-up when it is.

**Tables:** `system_secrets(system_id, secret_id)`, both `ON DELETE CASCADE`; `secrets.set_by_admin boolean NOT NULL DEFAULT false`, written with every new value; `systems.repos jsonb NOT NULL DEFAULT '[]'`, `systems.setup_script text`.

**Interfaces — Produces:**
- `injection::for_terminal(&AppState, owner: Uuid, SystemId, now) -> Result<Injected, ApiError>`; `struct Injected { env: Vec<Zeroizing<String>>, git: Vec<GitLogin>, withheld: Vec<Withheld> }`, `Debug` without values; `struct Withheld { secret: Uuid, reason: &'static str }`.
- `terminals::create(agent, id, kind, name, env: &Injected)`; `Kind::Setup`, which no request can ask for.
- `GET, PUT /api/systems/{id}/secrets` (object): `PUT {secret_ids}` replaces the choice. `GET` lists chosen and required ones with `scope`, `variable`, `value_set_by` and why one is withheld. `PUT /api/systems/{id}/setup` (object) `{repos: [{url, branch, folder}], script}`; `POST /api/systems` takes `secret_ids`, `repos` and `script` as well.

**Which secrets.** Those chosen, and all that are `required`, as far as `secrets::usable_by` gives them **at this moment**: so leaving a team, being blocked, or 7 days without a sign-in withholds a secret from the next terminal on. `variable_rule` is applied again: `Nobody` never; `AdminIfShared` in a team's secret only if `set_by_admin`.

| Kind | Becomes |
|---|---|
| `anthropic_api_key` | `ANTHROPIC_API_KEY` |
| `bedrock` | `CLAUDE_CODE_USE_BEDROCK=1`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`. Only the user's own; a shared one is refused ([Put off](#put-off)) |
| `env` | its variable |
| `git` | an entry for git, below |

None chosen means `claude login` in the terminal; that login is on the data disk. At most one of the first two can be chosen (409). Two chosen secrets that set the same variable, whatever the case of its letters, are a 409 that names both. If that comes about later, through a changed or required secret, own comes before global and global before team, the first by name among equals, and the others are `withheld`.

**How they get there.** As `env` of the agent's request, over the system's connection. `tmux new-session` runs with that environment, and since each terminal has its own tmux server, that server and the shell inherit it. **Never `tmux -e`, `export` in a script or any argument**: those are in the process list. Attaching gets nothing. All values of a terminal together are at most 256 KiB (409). In the system the owner's own processes can read them, which the design accepts.

A changed value reaches the next terminal. No restart is needed, and those already open keep the old one; `GET …/secrets` says so.

**Git.** Before a terminal starts, `git_access::sync(&AgentClient, &[GitLogin])` writes `/dev/shm/triple-c-git/credentials` (0600, in a 0700 directory, as `claude`, by renaming; the text goes in as an environment variable of a `sh` whose `printf` is built in) and sets that file as one `credential.helper` in the user's git config, beside their own. On tmpfs a token is in no disk, backup or template, and one that was withdrawn is gone with the next sync. HTTPS only. If it fails, the terminal is not created (503).

**Set-up.** After `verify` of a creation, and after `activate` of a rebuild and before `clean`, the step `set_up` starts one terminal of `Kind::Setup` named `Setup`, if there are repositories or a script: it runs the image's own `clone_repos` (`/usr/local/lib/triple-c/entrypoint-lib.sh`), which skips a folder that is there, then the script, written to a file, with `bash -e` in `/workspace`, and then stays as a shell. The owner sees it work and can type. The list and the script go in as variables. If it cannot be started in three tries the job goes on without it. The step lists the terminals first: one that answered 503 may be there all the same. Repository URLs must be `https://` without user or password; the script is at most 32 KiB, is stored in the clear, and the API says not to put secrets in it.

- [ ] **Step 1: Write failing tests:** `an_api_key_reaches_claude_and_no_argument` (all commands of the fake agent are searched); `values_are_in_no_log_error_or_debug_text`; `attaching_carries_no_value`; `a_shared_secret_ends_with_the_membership`; `seven_days_without_a_sign_in_withhold_shared_ones`; `reserved_variables_are_never_set`; `a_managers_variable_that_needs_an_admin_is_withheld`; `a_clash_is_refused_and_names_both`; `a_later_clash_goes_own_global_team`; `required_ones_are_always_there`; `another_users_secret_cannot_be_chosen` (404); `a_shared_bedrock_credential_is_refused`; `git_tokens_are_in_no_argument`; `a_withdrawn_git_token_is_removed`; `set_up_runs_once_for_each_machine`. In `web/e2e`, with the real agent and tmux: `the_shell_has_the_variable_and_ps_does_not_show_it`.
- [ ] **Step 2: Run** them — expect failure.
- [ ] **Step 3: Implement.** The activity log has who chose which secret for which system, by ID; a user's own secrets only by kind, as in `routes/secrets.rs`.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Commit** `feat(web): credentials, git access and set-up for systems`

### Task 8: Limits for each user, and memory for everybody

**Files:** Create `src/limits.rs`, `src/routes/limits.rs`, `migrations/0010_limits.sql`, `tests/limits.rs`, `tests/memory.rs`. Modify `web/mux/src/{lib,guard}.rs`, `web/mux/tests/{mux,memory}.rs`, `src/{hub,agent,machines}.rs`, `src/routes/{mod,secrets,teams,platforms,users,systems,limit}.rs`, the route tests, `web/README.md`.

**Depends on:** 4. The part about memory needs nothing and can begin with Task 1.

**Interfaces — Produces:**
- `limits(user_id NULL → users ON DELETE CASCADE, max_systems, max_cores, max_memory_mib, sizes uuid[] NULL)`, unique with `NULLS NOT DISTINCT`. The row without a user is the default, made by the migration: 3 systems, 8 cores, 16384 MiB, all sizes.
- `limits::of(tx, user: Uuid) -> anyhow::Result<Limits>`; `machines::admit` applies it. `authorize_change` has locked the owner's row by then, so two requests at once cannot both take the last place.
- Admin: `GET /api/limits`, `PUT /api/limits` (the default), `PUT, DELETE /api/users/{id}/limits`. `SignedIn`: `GET /api/me/limits` → limits and use.
- `Opener::open_with(Kind, impl Send + Sync + 'static) -> io::Result<MuxStream>`: the permit is given back when yamux has forgotten the stream, not when it is dropped.

**Rules:**
- Stopped systems count as systems and not as cores or memory. A lower limit stops nothing; it refuses the next start. A size that is no longer allowed can still be started and rebuilt by who has it.
- **Memory of the service.** `memory.rs` has the sum of all that users and machines can make the service hold, and it does not compile above the 2 GiB of `compose.example.yml`. At most 490 open or ending streams over all users and 80 for one; of these 400 and 60 for terminals, the rest is kept for short calls. 300 connections in all, 50 for one user. Of connections for other requests, 128 in all and 32 for one address or one /56 of IPv6; whoever has not said hello at `/connect` is one of them, 2 for each credential, 8 for each user, 64 in all. Each counts until its socket is closed on both sides. Request bodies: 8 MiB in all, 1 MiB for one user; a new route that reads JSON gets 64 KiB. Without room for the user `AgentClient` answers `Busy`, without room for anybody `Full`. (This plan first said 1000, 128 and 500, which came to more than 2 GiB.)
- **The activity log.** All routes that write an entry spend `ActivityLimit::change` (30 a minute for each user), also those for secrets, teams, platforms, sizes, limits, users and systems.

- [ ] **Step 1: Write failing tests:** `the_last_place_is_given_once` (creating and starting, at the same time); `stopped_systems_free_cores_and_memory`; `a_lower_limit_stops_nothing`; `a_size_can_be_kept_from_a_user`; `the_default_applies_until_a_user_has_their_own`; `every_change_is_limited` (walks the table: every `SignedIn` or `Admin` route that is not `GET`, but for `/api/sign-out`, answers 429 after 30); in `web/mux`, `a_permit_is_held_until_the_stream_is_forgotten`; in `tests/memory.rs`, a binary of its own with a counting allocator as in `web/mux/tests/memory.rs`, `hostile_systems_of_many_users_stay_within_the_budget`; `one_user_cannot_use_up_the_streams_of_all`.
- [ ] **Step 2: Run** them — expect failure. The memory test runs under `prlimit --data=6442450944`, always.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** all tests in `web/server`, `web/mux`, `web/connector` and `web/e2e` — expect pass.
- [ ] **Step 5: Commit** `feat(web): limits for users and for the service's memory`

### Task 9: A page, the whole path, and how to set it up

**Files:** Create `web/server/static/{systems.html,systems.js}`, `web/compose.tls.example.yml`, `web/tls/haproxy.cfg`. Modify `src/routes/{mod,page}.rs`, `tests/page.rs`, `tests/{live_proxmox,live_authentik}.rs`, `web/README.md`, `CLAUDE.md`, the design's "Still unproven" list.

**Depends on:** 5 to 8.

- **Page** `/systems` (Public row, as `/terminal`): the list with state, step and error, polled every 3 seconds while something is under way and every 30 otherwise; a form with name, size and secrets; start, stop, rebuild, and delete, which asks for the name and says that all data is destroyed; a link to `/terminal`. No framework, no inline script or style, names as text only. It is a test page until 1d. Platforms, sizes and limits are set through the API, with `curl` examples in the README as for blocking.
- **The connection between proxy and service.** So far it is plain HTTP on a network that systems now share. `compose.tls.example.yml` adds HAProxy beside the service, which takes TLS on the published port **and demands a client certificate of the outer proxy**, so nobody else can pass for it; the service's own port is no longer published. The README has the commands for the two certificates, what the outer proxy needs, `TCW_TRUSTED_PROXIES`, and WireGuard as the other way. It says that one of these, or a network of their own for the systems, is needed before anybody but the operator gets a system.
- **README:** platforms and sizes; that systems do not start by themselves after their node restarts; what is kept and what is lost; what delete does; backups (the data disks are not in the database's dump); that a database restored beside a running service makes two services that believe the same VMs are theirs; that an older dump can lack systems, whose VMs then show as unknown.
- `live_authentik.rs` names its containers at random and removes them by ID.

- [ ] **Step 1: Write failing tests** in `page.rs`: `the_systems_page_has_no_inline_script_and_needs_nothing_from_elsewhere`; and one without Proxmox that starts the compose overlay's HAProxy: `only_the_proxys_certificate_gets_through` (ignored by default, needs Docker).
- [ ] **Step 2: Run** — expect failure. **Implement. Run** — expect pass.
- [ ] **Step 3: Live test** `a_system_from_first_to_last`, by the controller: create through the page (Playwright), a bash and a Claude terminal (as far as the question about signing in, without credentials), clone a public repository, stop, start, restart the service in the middle of a rebuild, compare the data, let a rebuild fail, delete; then the pool holds what it held before.
- [ ] **Step 4: Clean up:** test containers and images by ID, then `docker builder prune -f` once.
- [ ] **Step 5: Commit** `feat(web): a page for systems, and setting up Proxmox`

## Not yet proven on Proxmox

From documentation or memory; the fake is built on them. `a_vm_from_nothing` checks them first. Task 6 can be built on the fake before that, but is not merged until the first two rows are proven: they decide how it replaces the disk.

| Fact | If it is not so |
|---|---|
| A pool token may set `scsi0` with `import-from` the template's disk (it has `VM.Clone` there) | Rebuild clones a second VM and moves its OS disk over with `move_disk`; the empty VM is then removed. The data disk still never moves |
| Replacing `scsi0` puts the old volume under `unusedN`, and `protection` refuses `destroy` and `DropUnused` | Only the order of `Protection` changes |
| The list of privileges, and that `/access/permissions` shows them for a token | The check and the setup guide change |
| `ipfilter` with a static address stops a VM from answering for other addresses | The README asks for a network of their own |
| A clone gets a new `product_uuid` | The guard against cloned VMs moves to the VM's generation ID |
| A token sees its own running tasks in `/nodes/<node>/tasks?vmid=` | After a lost answer the step waits until the config's digest has been the same for 5 minutes |
| The connector's unit works in a real VM, and a first boot with it in the template | Task 2 is corrected |

## Decisions

| | Decision | Cost if wrong |
|---|---|---|
| D1 | Rebuild replaces the OS disk of the same VM; the design would replace only the container inside it. One way for every update, tested at each step, and going back is the old disk | A minute or two longer, about 3 GB more until it is done, and packages installed on the VM itself are lost. Replacing the container alone can be added later |
| D2 | Going back does not bring back the data. A snapshot of all disks would block removing the old one | A new image that damages files in the home folder has damaged them. Backups are the admin's |
| D3 | Delete is at once, after the name was typed | No way back from a mistake. A waiting period could be added |
| D4 | One node for each platform; a second node is a second platform | An admin types some fields twice |
| D5 | Only a CA certificate, no fingerprint. The cluster's is `/etc/pve/pve-root-ca.pem` | An admin copies a file |
| D6 | The service sets firewall rules for each VM, but nothing refuses a platform without a working firewall: the admin is warned, as the design says. The service asks through the agent, not the connector as the design has it, which needs no change to the connector | Systems on such a platform reach the home network and the Proxmox login page |
| D7 | Systems have no IPv6 | No IPv6-only services from a system |
| D8 | Values are given to each new terminal, not to the container | Scheduled tasks inside a system have no API key; they work with `claude login` |
| D9 | Git tokens are on tmpfs | After a restart git has them only once a terminal was created |
| D10 | `claude` starts without permission flags, as in 1b | The user answers its questions |
| D11 | Blocking a user stops their systems | Work that ran there is interrupted |
| D12 | Limits: 3 systems, 8 cores, 16 GiB for each user; 490 streams and 300 connections of systems in all | An admin raises the first; the others need a new build |
| D13 | Tools in the home folder are not updated by a rebuild; only Claude Code updates itself. The design wants them moved out of it, in a pull request of its own | Old systems have old Rust and npm tools |
| D14 | A VM does not start by itself when its node restarts (`onboot` 0): the service decides what runs, and the limits count it | After a power cut people press start |
| D15 | An owner waits until a job is finished: there is no cancelling, also not of a creation | Up to an hour and a half, if each step of a creation only just stays within its limit |

## Put off

| What | Why |
|---|---|
| Shared Bedrock credentials | The design allows only short-lived ones made from them, which needs AWS STS: phase 3 brings the AWS code. An own credential works now |
| Restricting which Claude sign-ins are offered; marking systems that use a changed secret | Choices of the interface: 1d. A user can always type a key of their own, so the first is no barrier; the second matters less since new terminals have the new value |
| Progress of the image download, reported by the connector | Needs a new kind of message in the 1b protocol. The step's name is shown |
| Removing a platform that is gone for good, with systems on it | Rare, and forgetting where data lies should not be easy. The rows stay; so does the refusal |
| Idle stop, maximum run time | Off for Proxmox by default; phase 3 |
| An automated test of the pages' behaviour, replaying scrolled-away output, a heartbeat | 1d replaces the pages |
| The PostgreSQL deadlock once seen while a test schema was dropped | Harness only, not in 14 later runs. To be looked at if it comes back |

**Carry-overs of 1b, and where they are:** connector on a VM, the agent's copy of its token, the token written once by renaming, cloned VMs: Task 2. `Hub::activate` only after a successful commit: Task 3. Restart before the first welcome, delivering the token: Task 4. Blocked users, terminals of deleted systems: Task 5. Revoking and disconnecting old pending credentials, activating once, enrolling again without the credential file: Task 6. Claude credentials, `variable_rule`, who set a variable, the order of clashes, listing before creating again: Task 7. Memory over all users, limits on what writes to the log: Task 8. The connection between proxy and service, names in `live_authentik`: Task 9. Permission mode: D10. A 401 that a proxy caused: the connector stays as it is and never discards its credential.

## Needs the user

Nothing here holds up building Tasks 1 to 8 with the fake. The first live test (end of Task 4) needs 1 to 3, and merging Task 6 needs that test.

1. **Move the VM of the live service out of the pool for systems**, if it is there: the token of this pool could delete it. The service would not, but a stolen token could.
2. **Run `build-template.sh` as root on the node** and extend the token's role by the privileges of Task 1. The token cannot do either.
3. **Agree to live tests** as described above, name an address of the test machine that VMs on the home network can reach, and say which VMIDs may be used.
4. **Choose how systems are kept apart from the home network:** turn on the datacenter's firewall, which can concern the cluster's other guests and nodes, or give them a VLAN or VNet. Until then the admin page warns, and only the user should have systems.
5. **Before deploying:** TLS or a tunnel between the proxy and the service, a dump of the database, and a look at `TCW_PUBLIC_URL` in the VM's `.env`, which must have no path.
