# Triple-C web service — design

Date: 2026-12-22
Status: **direction approved by the user 2026-12-22**, with shared secrets added at their request. Items marked **(user)** are the user's decisions. Items marked
**(proposed)** are the author's calls and can be overruled.

## Intent

Triple-C today is a desktop app for one person at one machine. The user wants to run it as a
**web service**: open a browser, sign in through OIDC, and create, use and manage systems running
Claude Code on Proxmox or AWS. It runs at the user's home first and may then be adopted by their
team at work (user).

## Goals

1. Sign in with an OIDC provider. Triple-C stores no passwords.
2. Each user has their own systems: containers or VMs on Proxmox, ECS or EC2 on AWS (user).
3. An admin sets the platform credentials. Users never need a Proxmox or AWS login (user).
4. Deployed in AWS, the service uses its attached role to create instances and ECS tasks (user).
5. Users choose how Claude signs in **per system**: Enterprise, personal subscription, Bedrock or
   API key (user).
6. The service ships as its own container (user).
7. Terminals and running work survive closing the browser and restarting the service.
8. Once the base works, desktop screens are carried across to the web (user).

## Non-goals (v1)

- Sharing a system between users, or live collaboration.
- Replacing the desktop app, or sharing projects between it and the web service.
- Mounting folders from the user's PC. A system starts empty or from git repositories.
- Kubernetes, other clouds, or plain remote Docker hosts.
- More than one running copy of the service (no high availability).
- Hosting mutually hostile customers. Users are a household or one organisation's staff.

## Failure even if it works

- One user can reach another user's system, secrets or terminal.
- Code in a workspace can obtain the service's platform credentials.
- The desktop app regresses because code was shared with it.
- A user's data is lost by an update or rebuild they were told was safe.

## Terms

| Term | Meaning |
|---|---|
| **Platform** | A configured place to run systems: one Proxmox cluster, or one AWS account and region |
| **System** | One user's workspace, of a kind: Proxmox VM, Proxmox container, ECS Fargate, or EC2 |
| **Size** | An admin-defined choice of CPU, memory and disk, offered per platform and kind |
| **Workspace image** | The existing `triple-c-sandbox` image, containing Claude Code and `triple-c-agent` |

## Approaches considered

- **A. Run the desktop backend headless and serve its UI.** Every feature eventually, but
  single-user assumptions (one project list, one settings file, desktop keychain) run throughout,
  and a missed one leaks data between users.
- **B. A new multi-user service in the same repo that shares code with the desktop app.**
  Multi-user from the start; fewer features at first and two front ends to maintain.
- **C. One headless instance per user behind a sign-in proxy.** Strong separation, but needs most
  of A plus an instance to run and update for each user.

**Chosen: B (user).**

## Architecture

```
browser ──HTTPS/WSS──► reverse proxy ──► triple-c-web (container) ──► PostgreSQL
                                          │   ▲
                      Proxmox / AWS APIs ◄┘   │ WSS, dialled out by the connector
                                              │
                                   system: connector + workspace image
```

### Components

- **`triple-c-web`**: Rust (axum, already used by the desktop app). Serves the React UI, a JSON
  API, and WebSockets for terminals and events.
- **PostgreSQL (proposed).** Shipped in the example compose file; RDS or similar on AWS. Chosen
  over SQLite because a container on ECS has no safe local disk for it.
- **Shared Rust crates.** Extracted from `app/src-tauri/src` as each phase needs them, not all at
  once: the agent client and exec types from `host/`, then the AWS code. Direct Tauri use there is
  small, but `host/` also depends on the desktop's commands, keychain, settings and project stores
  and Docker module (e.g. `host/aws_host.rs:58,291,999,1086`, `host/agent.rs:37`), so those need
  interfaces first. Each extraction is its own PR that changes no desktop behaviour and passes the
  desktop tests.
- **Shared React UI.** Nearly all backend calls go through `app/src/lib/tauri-commands.ts`; about
  17 event subscriptions and a few dialogs do not. A transport interface gets a desktop and a web
  implementation. Screens are then carried across individually.

"Translation" holds for screens. Each command behind them still needs a web implementation that
knows who is asking. Desktop-only features (host folder mounts, local Docker cleanup, local
speech-to-text, the loopback auth bridge) have no direct equivalent.

### One workspace image on every platform

- **Proxmox VM:** a small VM runs Docker, and Docker runs the workspace image.
- **Proxmox container:** the image is imported as an OCI container.
- **EC2:** an instance per system, built like the Proxmox VM: Docker runs the workspace image.
- **ECS Fargate:** ECS runs the image directly, as the desktop app does today.

### Tools in the home folder

The image installs Claude Code, Rust and other tools under `/home/claude`, which is kept, so image
updates never reach them in an existing system. **(proposed)** Move the image's own tools to
`/opt/triple-c`, except Claude Code, which updates itself. This changes the desktop's image too, so
it is a separate PR that must keep existing desktop projects working. A new home is filled in a
staging folder and renamed, because an interrupted fill otherwise stays incomplete for good.

### What is kept (proposed)

One promise on every platform: **`/home/claude` and `/workspace` survive stop, start and update.
Everything else may not.** Packages installed with `apt` and running processes are lost at an
update, and on Fargate at every stop. Each system can have a **setup script** that runs again
whenever that part is recreated. The UI says this at creation and before an update. Updates are
started by the system's owner, never automatically.

### How the service reaches a system: the agent dials out

The desktop reaches AWS workspaces over SSM. Proxmox has no good equivalent: it has no API for
running a command or copying a file into a container, only a console. So a small **connector** runs
in each system, makes one outbound connection, and carries the service's requests to the unmodified
`triple-c-agent` beside it.

**Where it runs:** on a VM or EC2 instance, on the machine itself, outside the workspace container.
It pulls images, replaces the container, reports progress and keeps the connection during updates,
none of which something inside the container could do safely. In a Proxmox container or on Fargate
it runs inside, next to the agent.


1. At creation the service makes a one-time enrolment token, stored hashed, bound to one system
   and expiring after 30 minutes.
2. The connector makes a per-system credential, saves it, and opens a WebSocket over TLS to the
   service's **agent URL** with both. The token enrols the credential, once; the service keeps only
   hashes, and from then on the credential alone is presented. **Workspace code can read that
   credential**: `claude` has passwordless sudo, and on a VM the Docker socket gives it the whole
   machine. Its narrow scope is the protection, not where it is kept. On a VM or EC2 instance it is
   on the OS disk; on Fargate each start enrols again.
3. The connection is **yamux inside one WebSocket**. The service opens each stream, which becomes a
   plain connection to the agent on loopback, so existing agent client code works as is. Bulk
   transfers slow terminals sharing the connection (median 104 ms in the spike), so they are
   throttled or use a second connection. Nothing in the system listens on the network.
4. The connector reconnects with backoff. Reconnecting never disturbs tmux sessions.
5. Rebuilding a system issues a new token. The old credential is revoked only once the new
   container is verified, so a failed rebuild can fall back. Only one connection per system is
   active, and the service picks which.

A credential identifies its system and nothing else. The service never acts on another system
because of something a connector sent. The connector refuses plain HTTP and validates the certificate;
an admin can supply a private CA.

**Consequence:** every system must be able to reach the agent URL. A service at home managing
AWS systems therefore needs an address reachable from AWS.

## Sign-in and users

- OIDC authorization code flow with PKCE, state and nonce. One provider per deployment.
- Providers in use (user): **Authentik** at home, **Microsoft Entra ID** at work. Entra sends group
  IDs rather than names, and no list at all for people in very many groups; that case is refused
  with an explanation, never treated as "no groups".
- Identity is the pair `(issuer, subject)`. Email is for display only, because it can change or be
  reassigned.
- Configurable groups claim, an **allowed** group and an **admin** group. If the admin group is
  unset, a configured subject is the admin. **If no allowed group is set, sign-in is refused**
  unless the operator explicitly opts to admit everyone the provider authenticates.
- Server-side sessions in a `Secure`, `HttpOnly`, `SameSite=Lax` cookie: 12 hours idle, and
  a configurable maximum of 1 to 168 hours, 24 by default (`TCW_SESSION_MAX_HOURS`). Groups are
  re-read at each sign-in, so removal at the provider takes effect at the latest when the session
  ends; an admin can end sessions immediately. A provider that refuses somebody itself never tells
  the service, so removing access means blocking the user or ending their sessions here.
- Starting and finishing sign-ins is limited in the service for everybody together; the reverse
  proxy limits each address.
- State-changing requests and WebSocket upgrades check the origin.

### Roles

| | User | Admin |
|---|---|---|
| Own systems: create, start, stop, delete, terminal, files | yes | yes |
| Other users' systems: list, stop, delete | no | yes |
| Other users' terminals, files, secrets | no | **no** (proposed) |
| Platforms, sizes, limits, global and team secrets, activity log | no (team managers: their team's secrets) | yes |

The UI and API give an admin no way into another user's terminal. Anyone administering Proxmox or
AWS itself can still reach the disks, and the UI must not claim otherwise.

### Ownership checks

All system data is loaded through one function that takes the signed-in user and returns "not
found" for anything they do not own. Handlers cannot query by system id alone. Tests run every
route as a second user and expect 404; a route missing from that test fails the build.

## Secrets

- Platform credentials and Claude credentials are encrypted in the database with AES-256-GCM. The
  key comes from a file or environment variable, never the database, and the service refuses to
  start without it. Ciphertext is bound to its row so it cannot be moved to another record.
- Secrets are write-only in the API: the UI shows that one is set, never its value.
- They never appear in logs, the activity log, platform tags or VM descriptions.

## Claude sign-in, per system

| Choice | How it works |
|---|---|
| Enterprise or personal subscription | The user runs `claude login` in the system's terminal and pastes the code. The login stays on that system's disk |
| API key | The user enters a key; it is delivered over the agent connection |
| Bedrock | On AWS, the system's own role, limited to model invocation. On Proxmox, the user's own credentials, or a shared one |

The admin can restrict which choices are offered. API keys and Bedrock credentials may be shared
(see [Shared secrets](#shared-secrets)); a subscription login never is, because it belongs to one
person.

The desktop's loopback auth bridge cannot work here, because the browser is
not on the machine running the service, so sign-in uses the pasted code.

## Shared secrets

Secrets can be managed globally or per team, with teams based on OIDC groups (user). The rest of
this section is proposed.

| Scope | Set by | Available to |
|---|---|---|
| Global | Admin | Every user |
| Team | Admin, or members of that team's optional manager group | Users whose OIDC groups include the team's group |
| User | The user | That user |

- A **team** is a name the admin maps to one OIDC group. Triple-C keeps no membership lists.
- A secret has a type: Claude API key, Bedrock credential, git credential, or environment variable.
- **The user picks** which available secrets each system gets. Nothing is attached silently, except
  secrets the admin marks *required*. If two chosen secrets set the same variable, the UI asks which
  wins rather than applying a hidden order.
- Values are write-only for everyone, including the admin and the managers who set them.
- **Anyone who can use a secret can read it**, because their own code runs where it is delivered. The
  UI says this when a secret is shared, and recommends narrow, revocable credentials. A shared
  Bedrock credential must allow model invocation only; systems get short-lived session credentials
  made from it, never the original.
- **Leaving a team:** groups are re-read at sign-in. The secret is then withheld from the user's
  systems at once where it can be withdrawn, otherwise at next start. A start also fails to receive
  shared secrets if the owner has not signed in for 7 days. None of this un-reads a value, so
  the UI tells managers to rotate it.
- Changing a secret marks the systems using it; most need a restart to pick it up.
- The activity log records who set, changed, removed or attached a secret, never its value.
- Secrets sit behind a small interface, so an external store such as OpenBao or Infisical can be
  added later. v1 uses the built-in encrypted store.

## Git access (proposed)

Private repositories work in the first release. A user stores git credentials (host, username, token)
once, or uses a shared one, and chooses which each system gets. They are encrypted like other
secrets and delivered over the agent connection before cloning.

## Admin: platforms

Adding a platform runs a check and lists each missing permission.

### Proxmox

- Inputs: API URL, API token, CA certificate or fingerprint, resource pool, node(s), storage,
  bridge or VNet. Certificate verification cannot be turned off.
- The token uses privilege separation and is scoped to a dedicated pool, plus the chosen storage
  and network. Setup documentation gives the exact role commands.
- The service acts only on guests that are in its database **and** in the pool **and** carry its
  tag.

**VM (default for long-running work):**

- Linked clone of a template the admin builds once per node with a supplied script, run as root on
  the node with stock tools only: verified Ubuntu cloud image, Docker, QEMU guest agent, connector.
  SSH is disabled. The template sets `net.ifnames=0` (without it the first boot stalls for about two
  minutes) and `ciupgrade=0`.
- The enrolment token is delivered with the guest agent's `file-write`, into a root-only directory
  on tmpfs, because the file itself arrives world-readable. Reading retries until it is complete.
- Two disks: a disposable OS disk, and a data disk holding `/home/claude` and `/workspace`. The data
  disk is found by its slot. **It is formatted only when the service says it is new** and it also
  looks blank: looking blank alone destroyed data in the spike. (At AWS a new disk reads as noise. There
  it has to be called new, and nothing known may be on it.)
- Updating replaces only the Docker container; the disks stay. The old container is kept until the
  new one is healthy, and is restored if it is not.
- The system may use Docker freely: it is the VM's own Docker, not the host's.

**Container:**

- Unprivileged, imported from the workspace image. Requires Proxmox VE 9.1 or later, where OCI
  import is a **technology preview**, so it is off until an admin enables it and is labelled
  "preview".
- The enrolment token is passed in the container's environment, which anyone with audit rights on the
  guest can read. That is why it is single-use and short-lived. `env` is ignored at creation, so it
  is set afterwards and must be merged with the image's own list.
- The Proxmox token has root in every container it manages, through the console. Its pool must hold
  nothing else.
- **No Docker inside.** The `keyctl` flag it needs can be set only by `root@pam`.
- Weaker isolation than a VM, because it shares the host's kernel. The UI says so.
- Updating means a new container. **Deleting a Proxmox guest deletes every disk attached to it**,
  so the order is: create the new container without data volumes, stop the old, move both volumes
  across, start and verify the new one, then delete the old. Each move is a recorded job step, and a
  half-moved container is never started. Any failure before the last step moves the volumes back.
- On first creation both volumes are part of the create call, which fills them from the image.
  Attached later, an empty volume hides the image's home folder.
- The service restarts a container whose entrypoint exits, and forces a stop that times out.
- Each image version is a separate download (about 1.2 GB). Deleting old ones needs
  `Datastore.Allocate`, so images get their own storage where the token may hold it; otherwise the
  UI lists them for the admin to remove.

### AWS

- **In AWS:** the default credential chain finds the service's attached role. No stored keys.
- **Elsewhere:** the admin enters credentials, ideally ones that can only assume that same role.
- The service role can manage only `triple-c-*` resources it has tagged, and can pass only
  workspace roles carrying the existing permissions boundary.
- **Isolation moves into the service.** Today AWS separates users by `aws:userid`; with one shared
  role it sees one caller. Ownership checks are the boundary, and tags record the owner for
  audit. New policies and a new OpenTofu module are needed; the desktop's are left alone.
- **A workspace never gets the service role**, and access to instance metadata is blocked.
- **EC2 systems (proposed)** are one instance per system with an EBS data disk, sharing the bootstrap
  and update path of the Proxmox VM. This replaces the desktop's per-user ECS clusters, scaling
  groups and OpenTofu onboarding. An instance has no role unless it uses Bedrock.
- **Fargate systems** keep both kept folders on EFS, which is noticeably slower for git and builds; the
  UI says so and suggests EC2 for heavy work. Each has its own access point and its own task role,
  which is the only role allowed to use that access point.
- **IAM (proposed).** Per-system roles mean the service creates roles at runtime: only under one IAM
  path, only with the permissions boundary attached. Where an organisation forbids that, the admin
  leaves it off, and Fargate and role-based Bedrock are unavailable while EC2 still works.
- **Dictation and the server's own voice** are containers that the service finds by an address
  (`TCW_DICTATION_URL`, `TCW_SPEECH_URL`), a shared secret and an authority of their certificates. In
  AWS they are the same containers from the same folders, `stt-container/` and `tts-container/`, on an
  EC2 instance of their own: in a private subnet, with a security group that lets only the service in,
  and without a role. The module makes the instance, the secrets and the certificate, and builds the
  images there: that of the voice has parts under the GPL-3 and is published nowhere. Two processors
  read to one person at a time; from eight on `TTS_AT_ONCE=2`. Built in the phase of AWS; until then
  the steps by hand are under "On another machine" in `web/README.md`.

## Using a system

- **Create:** platform, kind, size, name, optional git repositories, Claude sign-in.
- **States:** creating, starting, running, unreachable (platform says running, agent not
  connected), stopping, stopped, failed. The platform is the source of truth and is reconciled
  every minute and at service start.
- **Long operations** are database jobs with recorded steps, so a restart resumes or cleans up
  rather than leaving orphans. Resources are tagged before they are used, and anything tagged but
  unknown is listed for the admin, never deleted automatically.
- **Terminals:** tmux sessions inside the system, several per system, reattachable from any
  device. Two browsers may attach to the same session.
- **Delete** asks for the system's name and states that its data is destroyed.

### Limits and cost

- Per-user limits with a default: number of systems, allowed sizes, total running CPU and memory.
- Optional idle stop per platform, using the agent's activity record. Off for Proxmox and four
  hours on AWS by default (proposed). A user may turn it off for a system if the admin allows.
- **What counts as busy (proposed):** a running `claude` process or scheduled job, as the desktop's
  idle watcher already does, plus any other command still running in a tmux window, such as a build.
  An idle shell does not count. The cost: a forgotten Claude session keeps a system up. An admin can
  therefore set a **maximum run time** per platform; the owner is warned first, and can extend it if
  the admin allows.

### Activity log

Append-only: who, what, which system, when, result. Covers sign-ins, system lifecycle, platform,
limit and role changes. Never terminal contents or secrets. Kept 1 year (proposed).

## Web security

- Terminal output and files are untrusted. File previews are sandboxed. Port previews (a later
  phase) are served from a separate domain, never the UI's origin.
- Strict Content-Security-Policy, no third-party scripts.
- The service expects a TLS-terminating proxy, trusts forwarded headers only from configured
  addresses, and refuses a non-HTTPS public URL except on localhost.
- **Guests can reach the Proxmox API by default** (confirmed on the test cluster). The setup guide
  gives firewall rules blocking it and guest-to-guest traffic. The connector tests whether the
  Proxmox address answers and the admin page warns if it does.

## Build order

Each phase is its own plan and PRs, and is usable at the end.

0. **Spikes.** Done 2026-12-22; see [Spike results](#spike-results).
1. **Base**, the first release for home, as four plans:
   - **1a. Service foundation:** crate, container, database, OIDC, sessions, roles, teams, encrypted
     secrets, activity log, the ownership test.
   - **1b. Connector:** enrolment, credential, multiplexed connection, terminals through it.
   - **1c. Proxmox VMs:** platform setup and check, template script, jobs, create, start, stop,
     delete, update, private git, setup scripts, limits.
   - **1d. Web interface** for all of it, sharing the desktop's components.
2. **Proxmox containers.**
3. **AWS.** Service role and module, EC2 (reusing the VM path), then Fargate, idle stop.
4. **Screens carried from the desktop**, in an order the user picks: files, scheduled tasks,
   notes, capabilities, marketplace, port previews.

## Testing

- Ownership matrix over every route and WebSocket, as described above.
- OIDC against a real provider in a container, including wrong issuer, audience, nonce, replayed
  state and missing groups.
- Proxmox and AWS behind interfaces with fakes for failures at every job step, plus opt-in live
  tests confined to a dedicated pool or account that remove what they create.
- Rebuild tests that write data, fail at each step, and check the data survives.

## Risks

- **OCI containers on Proxmox are a preview** and may change or not suit this image. VMs do not
  depend on them.
- **The service holds powerful credentials.** Scoped tokens and roles limit the damage of a
  compromise but do not remove it.
- **Two front ends can drift.** Shared components and one transport interface reduce this.
- **Losing the encryption key** makes stored secrets unrecoverable. Backup docs must cover the
  database and the key, kept apart.

## Test target

The user's homelab cluster: three nodes, all Proxmox VE 9.3.1. Guest disks are on node-local ZFS
(`local-zfs`), so linked clones stay on their template's node and a template is needed per node. The
spikes use one node, a dedicated pool, and an expiring token limited to that pool.

## Left to the builder

Table layout, crate names, the multiplexing library, API shapes and visual details that follow the
existing desktop design.

## Spike results

On Proxmox VE 9.3.1, 2026-12-22, with a pool-scoped token. All test guests were removed.

| | VM | Container |
|---|---|---|
| Verdict | Works | Works, unmodified image |
| First start | about 2 minutes (67 s pull, 30 s filling the home folder) | 66 s download once, then about 40 s |
| Start again | 18 s | about 2 s |
| Files survive update | yes | yes, also after three forced failures |
| Docker inside | yes | no; `keyctl` refused to the token |

Image fixes needed: `entrypoint.sh` must trap TERM first thing, since a stop right after start hangs,
and Ctrl-C in the Proxmox console must not stop the container. The `ring` TLS library did not build
for the static targets, so the connector's TLS library must be chosen deliberately.

Still unproven: rebuilding a system on a real node, updating to a genuinely different image version,
and guest firewalling, `ipfilter` included, which has no effect while the datacenter's firewall is off.

Proven since, on a real Proxmox node with a pool-scoped token (`web/server/tests/live_proxmox.rs`,
2026-12-24): a system from nothing, with the connector in the template, usable about two minutes after
it was asked for; a terminal in it; stop, start and delete through the API, with the files kept over a
restart and nothing left on the node after the delete; and that the token may replace a VM's disk with a
copy of the template's while the VM is off.

Proven since, with containers on one machine (`web/server/tests/live_connector.rs`, 2026-12-23): a
terminal through HAProxy, the connector and the unmodified image, 90 seconds idle with a proxy
timeout of 30, and back in the same shell after 45 seconds without a network and after restarts of
the service and the proxy. Not proven: hours without use, and a connection that is slow or loses
packets between a system and the service.

With TLS between the reverse proxy and the service (`web/server/tests/live_tls.rs`, 2026-12-24), a
system and a terminal come through HAProxy and nginx, set up as in `web/README.md`, and nobody does
without the proxy's certificate.

## Proxmox facts relied on

Researched 2026-12-22 from Proxmox documentation and source, and partly confirmed by the spikes.
[Containers](https://pve.proxmox.com/wiki/Linux_Container) ·
[API](https://pve.proxmox.com/pve-docs/api-viewer/) ·
[Release notes](https://pve.proxmox.com/wiki/Roadmap) ·
[Permissions](https://pve.proxmox.com/pve-docs/chapter-pveum.html) ·
[Snippet upload request](https://bugzilla.proxmox.com/show_bug.cgi?id=2208) ·
[Exec into containers](https://forum.proxmox.com/posts/858813/) ·
[Data disk deletion](https://forum.proxmox.com/goto/post?id=866132)
