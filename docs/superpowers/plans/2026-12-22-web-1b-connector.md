# Web Service 1b: Connector Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A machine that can only dial out enrols once with the service, stays connected through network cuts and restarts, and its owner, and nobody else, opens terminals on it from a browser.

**Architecture:** `triple-c-connector`, a small static binary, opens one WebSocket over TLS to the service and carries yamux inside it. The service opens every stream; the connector joins each to the unmodified `triple-c-agent` on loopback. A browser terminal is a second WebSocket, which the service joins to the agent's `/v1/attach` through such a stream. The framing is one crate used by both ends.

**Tech Stack:** as 1a, plus yamux 0.13, tokio-tungstenite 0.29, tokio-util, rustls with `ring`, rustls-native-certs.

**Spec:** `docs/superpowers/specs/2026-12-22-web-service-design.md`, "How the service reaches a system", "Ownership checks", "Web security".

**Not here:** creating machines, installing the connector on them, attaching secrets, end-user screens (1c, 1d). A system in 1b is a database row that tests make through `systems::create`. Bulk file transfer is not here either, so nothing yet competes with terminals for the connection.

## Global Constraints

- `app/` and `container/` are not changed. `triple-c-agent` is used as it is; its protocol is `docs/superpowers/specs/2026-11-13-triple-c-agent-protocol.md`.
- All constraints of plan 1a still hold: the route table is the only way to add a route, 404 for what is not yours, `authorize_change` first in every change, no secret in any response, log, error, activity entry or `Debug` output, database tests fail when `TCW_TEST_DATABASE_URL` is unset, CI uses `--locked`.
- Everything is tested without Proxmox: a process or local container stands in for the machine.
- Tokens and credentials are 256 random bits; the service stores only their SHA-256.
- An enrolment token is single-use and expires after 30 minutes.
- The connector refuses any URL that is not `wss://` (except `ws://127.0.0.1` in builds with the `insecure-test` feature) and always verifies the certificate.
- A credential names one system. The service never acts on another system because of anything a connector sent.
- Nothing in a system listens on the network. The connector may not open streams to the service.
- Admins get no way into another user's terminal: it is 404 for them too.
- One running copy of the service; live connections are kept in memory.

## Review Focus

1. **The answer to an enrolment is lost.** The token is spent but the connector does not know: it must get in with the credential it already saved. (Tasks 3, 5)
2. **A half-dead connection.** The machine is back, but the service still holds the old connection: the new one replaces it at once. (Task 4)
3. **A browser that stops reading** (a sleeping laptop) while a build prints megabytes: memory stays bounded and other terminals keep working. (Task 6)
4. **Terminal output that looks like a control message.** Output is only ever binary, control only ever text. (Task 6)
5. **The service restarts with many systems connected.** They come back spread out and are not locked out by the limit on attempts. (Tasks 3, 5)

## File Structure

| File | Responsibility |
|---|---|
| `web/mux/` (crate `triple-c-mux`) | Byte stream over WebSocket messages, yamux settings, stream kinds, keepalive, the hello messages |
| `web/connector/` (crate `triple-c-connector`) | The program on the machine |
| `web/server/src/client_address.rs` | Peer and forwarded address, plain-HTTP redirect |
| `web/server/src/systems.rs` | Systems, enrolment tokens, credentials; the ownership function |
| `web/server/src/hub.rs` | Live connections: register, replace, open a stream, drop |
| `web/server/src/agent.rs` | HTTP and WebSocket client for the agent over a stream |
| `web/server/src/terminals.rs` | tmux commands and their output |
| `web/server/src/routes/{connect,systems,terminals,limit}.rs` | Handlers; `limit.rs` gains the connector's limit |

Each crate has its own `Cargo.lock`. `web/mux` is a path dependency of the other two, so `web/Dockerfile`, `.dockerignore` and `web.yml` must include it.

---

### Task 1: Client address, plain HTTP, firewall unit

**Files:** Create `src/client_address.rs`, `migrations/0004_activity_address.sql`, `tests/client_address.rs`. Modify `src/serve.rs`, `src/routes/mod.rs`, `src/activity.rs`, `src/auth/mod.rs`, `src/routes/sign_in.rs`, `web/README.md`.

**Interfaces — Produces:**
- `serve` puts the connection's `Peer(SocketAddr)` in each request's extensions.
- `client_address::of(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr`: the peer, unless it is trusted; then the rightmost `X-Forwarded-For` address that is not itself trusted, over all such headers. An unreadable entry ends the search at the last good address.
- `ClientAddress(IpAddr)`, an extractor; `Actor.address: Option<IpAddr>`, filled wherever a request caused the entry; `activity.address text`, shown by `GET /api/activity`.

**Rules:** if a **trusted** peer sends `X-Forwarded-Proto: http` and the public URL is https, `GET` and `HEAD` answer 308 to the public URL plus the request's own path and query, never the request's `Host`; other methods answer 403, because what they carried has already crossed the network in the clear. `/healthz` is exempt. The header is ignored from any other peer.

- [ ] **Step 1: Write failing tests:** `untrusted_peer_cannot_set_its_address`; `rightmost_untrusted_address_wins` (`X-Forwarded-For: 1.1.1.1, 2.2.2.2, 10.0.0.5`, with 10.0.0.0/8 trusted, gives `2.2.2.2`); `garbage_does_not_become_an_address`; `plain_http_get_goes_to_the_public_url` (with a forged `Host`; `//evil.example/x` stays on our host); `plain_http_post_is_refused` (nothing changed in the database); `untrusted_proto_header_is_ignored`; `activity_records_the_address`.
- [ ] **Step 2: Run** `cargo test --test client_address` — expect failure.
- [ ] **Step 3: Implement.** The redirect runs outside the guard, inside the security headers.
- [ ] **Step 4: README.** In the firewall unit, `WantedBy=multi-user.target docker.service` becomes `WantedBy=multi-user.target` and `RequiredBy=docker.service`; say that Docker then does not start if the rule cannot be loaded, and that an existing installation needs `systemctl reenable`. Say that `TCW_TRUSTED_PROXIES` now matters, that the proxy must set rather than pass on `X-Forwarded-Proto`, and that the log holds addresses for a year.
- [ ] **Step 5: Run** all tests — expect pass.
- [ ] **Step 6: Commit** `feat(web): real client addresses, and no plain HTTP`

### Task 2: The shared connection crate

**Files:** Create `web/mux/{Cargo.toml,src/lib.rs,tests/mux.rs}`. Modify `web/Dockerfile`, `web/.dockerignore`, `.gitea/workflows/web.yml`.

**Interfaces — Produces:**
- `MessageIo<T>`: `AsyncRead + AsyncWrite` over any `Stream<Item = io::Result<Bytes>> + Sink<Bytes>`, writing messages of at most 64 KiB. Each end adapts its own WebSocket type to that.
- `enum Kind { Agent = b'a', Ping = b'p' }`, the first byte of each stream.
- `struct Hello { version: u32, agent_token: String, connector_version: String }` from the connector, `struct Welcome { version: u32 }` back, each one text message of at most 16 KiB, sent before yamux starts. `VERSION = 1`. `Hello`'s `Debug` hides the token.
- `Opener::open(Kind) -> io::Result<MuxStream>`, cloneable; `drive_service(io, Timing) -> (Opener, impl Future<Output = io::Error>)`; `drive_connector(io, Timing, on_stream)`.
- `struct Timing { ping_every: 10 s, dead_after: 30 s }` as defaults, shorter in tests.

At most 64 streams per connection. The service pings through a stream, which proves that both event loops run and keeps every proxy's idle timer from firing. Either side ends the connection after `dead_after` without a completed ping. A stream opened by the connector is reset.

- [ ] **Step 1: Write failing tests:** `bytes_arrive_in_order_across_message_sizes` (1 byte to 1 MiB, both directions at once); `a_stream_nobody_reads_does_not_block_the_others`; `silence_ends_the_connection_on_both_sides`; `streams_from_the_connector_are_reset`; `an_oversized_hello_is_refused`; `sixty_fifth_stream_is_an_error_not_a_hang`; `debug_hides_the_agent_token`.
- [ ] **Step 2: Run** `cargo test` in `web/mux` — expect failure.
- [ ] **Step 3: Implement**, starting from `WsIo` and the select loops in the spike (`/home/claude/triple-c-web-spikes/dial/src/main.rs`). The loop must keep polling for inbound while an outbound stream waits, or the connection stalls.
- [ ] **Step 4: CI and image:** format, lint, test and audit `web/mux`; the Docker build copies it.
- [ ] **Step 5: Run** — expect pass, and `docker build` still works.
- [ ] **Step 6: Commit** `feat(web): multiplexed connection shared by both ends`

### Task 3: Systems, enrolment and credentials

**Files:** Create `src/systems.rs`, `migrations/0005_systems.sql`, `src/routes/{connect,systems}.rs`, `tests/{systems,enrolment}.rs`. Modify `src/auth/mod.rs`, `src/routes/{mod,limit}.rs`, `tests/{access,authority,bodies}.rs`.

**Tables:** `systems(id, owner_id → users ON DELETE RESTRICT, name, created_at)`, name unique per owner; `enrolments(token_hash PRIMARY KEY, system_id ON DELETE CASCADE, expires_at, credential_id NULL)`; `credentials(id, system_id ON DELETE CASCADE, hash UNIQUE, state 'pending'|'active'|'revoked', created_at, last_seen_at)`, with at most one active credential per system by a partial unique index.

**Interfaces — Produces:**
- `systems::find(db, user: &CurrentUser, id) -> Result<System, ApiError>`: **the only way to load a system for a request**; `NotFound` unless the user owns it, also for admins.
- `systems::create(tx, owner, name) -> System`; `systems::new_enrolment(tx, system_id) -> EnrolmentToken` (cancels earlier unused ones).
- `systems::authenticate(pool, Presented, now) -> Result<Option<(SystemId, CredentialId, State)>>` with `enum Presented { Credential(..), Enrol { token, credential } }`
- `systems::activate(tx, credential_id)`: makes a pending credential active and revokes the previous one. `systems::revoke_all(tx, system_id)`.
- `Access::Connector`; `GET /connect` (`Connector`, WebSocket); `GET /api/systems` (`SignedIn`: `id, name, connected, last_seen`); `POST /api/systems/{id}/disconnect` (`SignedIn`, object): revokes every credential and unused token and records it.

**Enrolment.** The connector **makes its own credential and saves it before connecting**, then sends `Authorization: Triple-C-Enrol <token>.<credential>`; afterwards `Authorization: Triple-C <credential>`. The first use of a token stores the credential's hash. The same token with the same credential is accepted again until it expires; with a different one it is refused and logged at warn. If the system has no active credential the new one becomes active, otherwise it stays pending until `activate`, so that 1c can verify a rebuilt machine first and fall back if it fails.

**Access and limits.** `Access::Connector` needs no session, and refuses any request with an `Origin` or `Cookie` header: a browser has no business here. Every refusal is the same 401, whatever the reason. Before any database work: 20 attempts a second with a burst of 200, 32 in progress, and 30 **failed** attempts per client address in 10 minutes (an IPv6 address counts by its /64; at most 10,000 addresses are remembered, oldest dropped); beyond that 429 with `Retry-After`. Successful attempts do not count per address, because one home or office has many systems behind it. Failures go to the server log through a per-minute count, like refused sign-ins.

- [ ] **Step 1: Write failing tests:** `token_works_once`; `lost_answer_can_be_repeated_with_the_same_credential`; `spent_token_with_another_credential_is_refused`; `token_expires_after_30_minutes`; `new_token_cancels_the_old`; `second_credential_waits_for_activation`; `activation_revokes_the_previous`; `two_simultaneous_enrolments_give_one_credential`; `revoked_credential_is_refused`; `refusals_look_alike`; `browser_requests_are_refused`; `failures_are_limited_per_address_and_successes_are_not`; `only_hashes_are_stored`; `others_systems_are_404_also_for_admins`. Extend the access, authority and body walks and `fixture_for`.
- [ ] **Step 2: Run** `cargo test --test systems --test enrolment` — expect failure.
- [ ] **Step 3: Implement.** Until Task 4, `/connect` authenticates and then closes the socket.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Commit** `feat(web): systems and their enrolment`

### Task 4: The hub

**Files:** Create `src/hub.rs`, `src/agent.rs`, `tests/hub.rs`, `tests/common/machine.rs` (a stand-in connector and agent inside the test process). Modify `src/routes/{connect,systems}.rs`, `src/serve.rs`, `src/main.rs`, `src/lib.rs`.

**Interfaces — Produces:**
- `Hub::register(system, credential, state, Opener, agent_token) -> Registration`, removed on drop; `Hub::is_connected(system)`; `Hub::disconnect(credential_id)`; `Hub::disconnect_system(system)`.
- `Hub::agent(system) -> Result<AgentClient, ApiError>`: 503 `the system is not connected` when there is none. It only ever returns the **active** credential's connection; `Hub::pending_agent(system)` is for 1c.
- `AgentClient::{health, exec(ExecSpec, limit) -> ExecResult, attach(ExecSpec, cols, rows) -> Attached, resize(exec_id, cols, rows)}`. The agent token lives in memory only.
- `AppState.stopping: CancellationToken`.

**Rules:** a new connection with the same credential replaces the old one at once. The hello must arrive within 10 seconds. A version the service does not know closes with code 4001 and the reason `update the connector`. After registering, the credential's state is read again, so a revocation during the handshake cannot be missed; revoking and activating call the hub **after** commit. On shutdown every WebSocket is closed with 1001 before the grace period starts, because upgraded connections are not among those `serve` waits for. `last_seen_at` is written at most once a minute.

- [ ] **Step 1: Write failing tests:** `agent_answers_through_the_connection` (the real `triple-c-agent` library, as a path dev-dependency); `newer_connection_replaces_the_older`; `old_registration_ending_late_does_not_remove_the_new`; `revoking_closes_the_connection_within_a_second`; `revocation_during_the_handshake_wins`; `pending_connection_is_never_used_for_the_owner`; `silent_machine_is_reported_disconnected`; `a_hostile_connector_cannot_name_another_system`; `shutdown_closes_connections_with_1001`; `agent_token_is_in_no_log`.
- [ ] **Step 2: Run** `cargo test --test hub` — expect failure.
- [ ] **Step 3: Implement.** Agent requests use hyper's client on one stream each; `attach` uses tokio-tungstenite's client on a stream.
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): live connections to systems`

### Task 5: The connector

**Files:** Create `web/connector/{Cargo.toml,Dockerfile,src/{main,config,tls,link}.rs,tests/link.rs,README.md,triple-c-connect.service}`. Modify `.gitea/workflows/web.yml`.

**Interfaces — Produces:** `triple-c-connector --state-dir /var/lib/triple-c --run-dir /run/triple-c`, reading `<state>/config.json` (`{"url": "wss://…/connect", "ca": "<PEM, optional, added to the system's>", "agent": "127.0.0.1:47900"}`), `<state>/agent-token`, `<run>/token`; writing `<state>/credential` (0600: temporary file, fsync, rename). Exit code 2 for a configuration that can never work.

**Rules:**
- It tries its credential alone if it has ever been accepted, otherwise together with the token. The token file is removed after the first `Welcome`, not before.
- The agent address must be loopback.
- Reconnecting: 1 s doubling to 30 s after a network error, 30 s doubling to 5 minutes after 401, `Retry-After` after 429, each with ±50 % jitter; back to 1 s after 30 s connected, or at once after a close with 1001. It never gives up and never touches the agent or tmux.
- Looking up, connecting, TLS and the handshake have 10 seconds each.
- A stream of `Kind::Agent` is joined to a new loopback connection; when either side ends, the other is ended. If the agent is down the stream is reset and the connection stays.
- It logs neither token nor credential, not even in a URL or header error.

- [ ] **Step 1: Write failing tests** against a real `triple-c-web` router on a loopback port, with a TCP relay between them that the test can cut, stall or close: `enrols_and_keeps_only_the_credential`; `answer_lost_during_enrolment` (the relay cuts after the upgrade request); `survives_a_cut`; `survives_a_stall_without_a_close` (`Timing` shortened); `survives_a_service_restart`; `backs_off_after_401`; `refuses_plain_http_and_a_wrong_certificate`; `accepts_a_private_ca`; `agent_restart_does_not_end_the_connection`; `secrets_are_in_no_output`.
- [ ] **Step 2: Run** `cargo test` in `web/connector` — expect failure.
- [ ] **Step 3: Implement.** The unit file restarts it always and orders it after `network-online.target`.
- [ ] **Step 4: Static binary.** `ring` needs a C compiler for the target, which is why the spike's cross build failed: build natively in a pinned `rust:…-alpine` stage, x86_64 only for now, and export the file with `docker build --output`. Check with `ldd` that it is static and record its size. arm64 waits for the AWS phase.
- [ ] **Step 5: CI:** format, lint, test, audit, build the binary; publish nothing.
- [ ] **Step 6: Run** — expect pass.
- [ ] **Step 7: Commit** `feat(web): connector that dials out from a system`

### Task 6: Terminals in the browser

**Files:** Create `src/terminals.rs`, `src/routes/terminals.rs`, `tests/{terminals,terminal_session}.rs`. Modify `src/auth/session.rs`, `src/routes/mod.rs`, `tests/{access,authority,bodies}.rs`.

**Interfaces — Produces** (all `SignedIn`, object routes through `systems::find`; `{terminal}` is a UUID the service chose, anything else is 404):
- `GET /api/systems/{id}/terminals` → `[{id, kind, name, created_at, attached}]`
- `POST /api/systems/{id}/terminals` `{kind: "bash"|"claude", name}` → `{id}`; `DELETE /api/systems/{id}/terminals/{terminal}` ends it
- `GET /api/systems/{id}/terminals/{terminal}/attach?cols&rows` (WebSocket)
- `session::still_valid(pool, &FoundSession, now) -> Result<bool>`, which does **not** count as use, and `session::touch`

**WebSocket messages.** Binary: terminal bytes, both ways. Text, to the service: `{"type":"resize","cols","rows"}` (1 to 1000 each). Text, to the browser: `{"type":"ended","code"}`. Close codes: 4401 session over, 4404 system or terminal gone, 4503 system disconnected (the browser may try again), 1001 service stopping.

**Rules:**
- The tmux commands are those of `app/src-tauri/src/host/persistent.rs` (server `triple-c-<id>`, `/etc/triple-c/tmux.conf`, `new-session -d` to create, `attach-session` to attach, so that attaching never creates), run as `claude`, copied with a comment naming their source. Names and output from the system are data: control characters are dropped, and at most 100 sessions and 64 KiB of listing are read.
- **The session is checked every 10 seconds**, and the socket closes with 4401 once it is blocked, signed out, ended by an admin or expired; also after 30 seconds in which the check could not be made. Input counts as use, at most once a minute; output alone does not, so an unattended terminal cannot keep a session alive.
- The service pings the browser every 25 seconds and closes after 60 without a pong.
- Browser messages are at most 64 KiB. Between agent and browser at most 256 KiB wait; then the service stops reading, and the pressure reaches tmux through yamux's window. A browser that takes nothing for 60 seconds is disconnected; the terminal lives on.
- At most 20 attached terminals per user and 20 terminals per system: 409.
- Closing the browser detaches only. Creating and ending a terminal are recorded in the activity log by id and kind, never contents or name; attaching is recorded too.

- [ ] **Step 1: Write failing tests** with the stand-in machine: `typing_reaches_the_terminal_and_output_returns`; `resize_reaches_the_agent`; `output_that_looks_like_control_stays_binary`; `two_browsers_share_a_terminal`; `detaching_leaves_it_running`; `attaching_to_a_missing_terminal_creates_nothing`; `another_user_and_an_admin_get_404_before_the_upgrade`; `cross_site_upgrade_is_refused`; `closes_when_blocked`, `…_signed_out`, `…_sessions_ended`, `…_expired` (each within the check interval, shortened, and with no byte delivered afterwards); `watching_does_not_extend_a_session_typing_does`; `a_browser_that_stops_reading_uses_bounded_memory_and_blocks_nobody`; `limits_answer_409`; `hostile_listing_is_cleaned`.
- [ ] **Step 2: Run** `cargo test --test terminals --test terminal_session` — expect failure.
- [ ] **Step 3: Implement.** Then remove the ownership check, the session check and the origin check in turn and confirm that a test fails each time.
- [ ] **Step 4: Run** all tests — expect pass.
- [ ] **Step 5: Commit** `feat(web): terminals through the service`

### Task 7: The whole path, for real

**Files:** Create `web/server/tests/live_connector.rs` (`#[ignore]`), `web/server/static/{terminal.html,terminal.js}`, vendored xterm.js with its licence. Modify `web/README.md`, `CLAUDE.md`, the design's "Still unproven" list.

- **Setup:** containers named `tcw-test-connector-<pid>-*`, memory-capped and removed even on failure: the real workspace image with the unmodified agent, the connector's static binary in a plain Debian container sharing the workspace's network namespace (as on a VM, where it is outside the container), and HAProxy with a test certificate in front of the service.
- **Page:** `/terminal` (Public row; its API calls are not) lists the user's systems and terminals and attaches to one, reconnecting after 1001 and 4503. It is a test page until 1d. The content security policy allows xterm.js's inline styles on this page only, and no inline script.
- **README:** what the proxy needs for WebSockets: `timeout tunnel` (or the client and server timeouts) above 60 seconds, since both kinds of connection carry traffic at least every 25 seconds; no buffering; HTTP/1.1 upgrade to the service; that a limit on connections per address must leave room for all the systems behind one address; and that `/connect` must be reachable from the systems.

- [ ] **Step 1: Write the test** `a_terminal_through_everything`: enrol; run a command in a terminal; leave it idle for three times HAProxy's `timeout tunnel` (set to 30 s for the test) and type again; disconnect the machine's network for 45 seconds and find the same tmux session with its output; restart the service, then HAProxy, with the same result; revoke the credential and see the terminal close and the connector refused.
- [ ] **Step 2: Run** `cargo test --locked -- --include-ignored` — expect pass. Record reconnect times and the median typing delay.
- [ ] **Step 3: Try the page** in a real browser with Playwright: colours, resizing, copying, and a 10 MB `cat` while a second terminal stays usable.
- [ ] **Step 4: Remove** test containers and images by name; run `docker builder prune -f`.
- [ ] **Step 5: Commit** `test(web): connector and terminals end to end`

## Left for 1c

Installing the connector and its files on a VM, delivering the token, `activate` after a verified rebuild, passing Claude credentials and shared variables to terminals (applying `secrets::variable_rule` again), what happens to a blocked user's running systems, and encrypting or isolating the hop between proxy and service before user-controlled machines share that network.
