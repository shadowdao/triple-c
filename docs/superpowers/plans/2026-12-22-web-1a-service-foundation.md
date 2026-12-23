# Web Service 1a: Service Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A container you can sign in to through OIDC, where admins manage users, teams and shared secrets and users manage their own secrets, with every action logged. It creates no systems yet.

**Architecture:** A standalone Rust crate, `web/server`, serving a JSON API over axum with PostgreSQL behind it. Every route is declared in one table with its access rule, and the router is built from that table, so the authorization test covers every route by construction. Stored secrets are sealed with AES-256-GCM and bound to their row.

**Tech Stack:** Rust 1.98, axum 0.8, tokio, sqlx 0.9 (PostgreSQL, runtime queries), openidconnect 4, aes-gcm, tower-http.

**Spec:** `docs/superpowers/specs/2026-12-22-web-service-design.md`

**Later plans:** 1b connector, 1c Proxmox VMs (adds systems, attaching secrets, limits), 1d web interface. This plan's only page is a plain sign-in/status page.

## Global Constraints

- The desktop app (`app/`) and workspace image (`container/`) are not changed.
- `web/server` has its own `Cargo.toml` and `Cargo.lock`, as `container/triple-c-agent` does. CI runs `cargo test --locked`.
- Identity is `(issuer, subject)`. Email is display only and never used to match a user.
- If no allowed group is set, sign-in is refused unless `TCW_ALLOW_ALL_USERS=true`.
- Session cookie: `Secure`, `HttpOnly`, `SameSite=Lax`; 12 hours idle, 7 days maximum. Only a SHA-256 hash of the session token is stored.
- Encryption is AES-256-GCM; the key comes from a file or environment variable, never the database; the service refuses to start without it.
- Secret values are write-only: no response, log line or activity entry contains one, for any role.
- Someone who may not see an object gets **404**, never 403. A route their role may not use returns 403.
- Admins cannot read or list users' own secrets.
- The service refuses a non-HTTPS public URL except on `localhost` and `127.0.0.1`.
- One running copy; no code for several replicas.
- Database tests use `TCW_TEST_DATABASE_URL`, each in its own schema. If it is unset they **fail** with a message, never skip.

## Review Focus

1. **Groups claim is a single string, or only in the userinfo response.** Providers differ; both must work. (Task 5)
2. **Two sign-in tabs open at once.** The second must not break the first. (Task 5)
3. **The provider is down when the service starts.** The service starts, `/healthz` answers, sign-in shows a clear error and recovers without a restart. (Task 5)
4. **The wrong master key is supplied after a restore.** Startup stops with a clear message rather than failing later on each secret. (Task 3)
5. **An admin removes a team that still has secrets.** Refused, with the count, rather than silently deleting or orphaning them. (Task 7)

## File Structure

| File | Responsibility |
|---|---|
| `web/server/src/main.rs` | Load config, connect, migrate, serve |
| `src/config.rs` | Environment parsing and validation |
| `src/db.rs`, `migrations/*.sql` | Pool, migrations, test schema helper |
| `src/error.rs` | `ApiError` and its HTTP form |
| `src/crypto.rs` | Sealing and opening secret values |
| `src/activity.rs` | Append-only log: write, list, prune |
| `src/auth/oidc.rs` | Provider discovery, sign-in, callback |
| `src/auth/session.rs` | Session create, look up, end |
| `src/auth/policy.rs` | Pure rules: who may sign in, who is admin |
| `src/routes/mod.rs` | The route table, access enforcement, origin check |
| `src/routes/{me,users,teams,secrets,activity}.rs` | Handlers |
| `src/users.rs`, `src/teams.rs`, `src/secrets.rs` | Data access and rules |
| `tests/common/mod.rs` | Test server, fake OIDC provider, signed-in clients |
| `web/Dockerfile`, `web/compose.example.yml`, `web/README.md` | Deployment |
| `.gitea/workflows/web.yml` | CI for `web/**` |

---

### Task 1: Crate, configuration, health check and CI

**Files:** Create `web/server/{Cargo.toml,src/main.rs,src/lib.rs,src/config.rs,src/error.rs}`, `.gitea/workflows/web.yml`. Modify `.gitignore` (add `web/server/target/`). Tests in `src/config.rs`.

**Interfaces — Produces:**
- `struct Config { public_url: Url, listen: SocketAddr, database_url: String, oidc: OidcConfig, master_key: Zeroizing<[u8; 32]>, trusted_proxies: Vec<IpNet> }`
- `struct OidcConfig { issuer: String, client_id: String, client_secret: String, groups_claim: String, allowed_group: Option<String>, admin_group: Option<String>, admin_subject: Option<String>, allow_all_users: bool }`
- `Config::from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Config, String>`. Neither struct's `Debug` prints secrets.
- `enum ApiError { NotFound, Forbidden, Unauthenticated, Invalid(String), Conflict(String), Internal(anyhow::Error) }`, rendered as `{"error": "<message>"}`. `Internal` logs its cause and returns only `internal error`.

| Variable | Default |
|---|---|
| `TCW_PUBLIC_URL`, `TCW_DATABASE_URL`, `TCW_OIDC_ISSUER`, `TCW_OIDC_CLIENT_ID`, `TCW_OIDC_CLIENT_SECRET`, `TCW_MASTER_KEY` (base64, 32 bytes) | required |
| `TCW_LISTEN` | `0.0.0.0:8080` |
| `TCW_OIDC_GROUPS_CLAIM` | `groups` |
| `TCW_ALLOWED_GROUP`, `TCW_ADMIN_GROUP`, `TCW_ADMIN_SUBJECT` | unset |
| `TCW_ALLOW_ALL_USERS` | `false` |
| `TCW_TRUSTED_PROXIES` (comma-separated CIDRs) | empty |

Any variable may instead be given as `<NAME>_FILE`; setting both is an error.

- [ ] **Step 1: Write failing tests**
  - `rejects_http_public_url`: `http://example.com` → `Err` containing `https`; `http://localhost:8080` → `Ok`.
  - `master_key_must_be_32_bytes`: a 31-byte key → `Err` containing `32 bytes` and not the key.
  - `file_variant_is_read_and_trimmed`: `TCW_OIDC_CLIENT_SECRET_FILE` → contents without the trailing newline.
  - `both_plain_and_file_is_an_error`: message names both variables.
  - `requires_an_admin`: neither admin variable set → `Err` naming both.
  - `debug_hides_secrets`: `format!("{:?}", config)` contains neither the client secret nor the database password.
- [ ] **Step 2: Run** `cd web/server && cargo test config` — expect failure.
- [ ] **Step 3: Implement** `config.rs`, `error.rs`, and `main.rs` serving `GET /healthz` → `200 {"status":"ok"}`.
- [ ] **Step 4: Add `web.yml`**: on pull requests touching `web/**` or itself. One `ubuntu-latest` job starts `postgres:18-alpine` with `docker run` under a run-specific name and random port, exports `TCW_TEST_DATABASE_URL`, runs `cargo fmt --check`, `cargo clippy --locked -- -D warnings`, `cargo test --locked`, and removes the container in an `always()` step. Copy the Rust setup and `NEEDRESTART_*` environment from `build-app-preview.yml`.
- [ ] **Step 5: Run** `cargo test --locked` — expect pass.
- [ ] **Step 6: Commit** `feat(web): service crate with configuration and health check`

### Task 2: Database, schema and activity log

**Files:** Create `src/db.rs`, `src/activity.rs`, `migrations/0001_init.sql`, `tests/common/mod.rs`, `tests/activity.rs`.

**Schema** (all ids `uuid`, all times `timestamptz`):
- `users(id, issuer, subject, email null, display_name null, is_admin, groups text[], blocked, last_sign_in, created_at)`, unique `(issuer, subject)`
- `sessions(token_hash bytea primary key, user_id → users on delete cascade, created_at, last_seen_at)`
- `teams(id, name unique, oidc_group unique, manager_group null, created_at)`
- `secrets(id, scope check in ('global','team','user'), team_id null → teams on delete restrict, user_id null → users on delete cascade, kind check in ('anthropic_api_key','bedrock','git','env'), name, meta jsonb, sealed bytea, required bool, version int, updated_at)`, with a check that `team_id` is set only for team scope and `user_id` only for user scope, and `name` unique within its scope owner
- `activity(id bigserial, at, actor_id null, actor_label, action, target_kind null, target_id null, target_label null, result, detail jsonb)`
- `key_check(id int primary key check (id = 1), sealed bytea)`

**Interfaces — Produces:**
- `db::connect(url: &str) -> Result<PgPool>`, which also runs migrations; `common::test_db() -> PgPool`
- `activity::record(tx: &mut Transaction<'_, Postgres>, entry: Entry) -> Result<()>`. Callers pass the transaction making the change, so neither can be saved without the other.
- `struct Entry { actor: Actor, action: &'static str, target: Option<Target>, result: Outcome, detail: serde_json::Value }`
- `activity::list(pool, before: Option<i64>, limit: u32) -> Vec<Row>` (limit capped at 200); `activity::prune(pool, older_than: Duration) -> u64`

- [ ] **Step 1: Write failing tests:** `entry_rolls_back_with_its_change`; `list_pages_newest_first` (250 rows: 200, then 50, no overlap); `prune_removes_only_rows_older_than_365_days`; `scope_columns_are_enforced` (a team secret without `team_id` is rejected).
- [ ] **Step 2: Run** `cargo test --test activity` — expect failure.
- [ ] **Step 3: Implement.** `main.rs` runs `prune` at start and every 24 hours.
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): database schema and activity log`

### Task 3: Secret encryption

**Files:** Create `src/crypto.rs`. Modify `main.rs`.

**Interfaces — Produces:** `struct Sealer`; `Sealer::new(key: &[u8; 32])`; `seal(&self, context: &str, plain: &[u8]) -> Vec<u8>`; `open(&self, context: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError>`; `check_key(pool, &Sealer) -> Result<()>`.

Format: one version byte `1`, a 12-byte random nonce, then ciphertext and tag. `context` is the associated data; for secrets it is `secret:<id>`.

- [ ] **Step 1: Write failing tests:** `round_trips`; `same_input_seals_differently`; `wrong_context_fails` (sealed for `secret:a`, opened as `secret:b`); `any_flipped_byte_fails`, for every byte position; `unknown_version_fails`; `check_key_accepts_the_same_key_and_refuses_another`, with a message containing `TCW_MASTER_KEY does not match this database`.
- [ ] **Step 2: Run** `cargo test crypto` — expect failure.
- [ ] **Step 3: Implement.** `check_key` seals a fixed value on first start and opens it on later ones; `main.rs` exits non-zero if it fails.
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): sealed secret storage`

### Task 4: Route table, sessions and access rules

**Files:** Create `src/auth/{mod.rs,session.rs}`, `src/routes/{mod.rs,me.rs}`, `src/users.rs`, `tests/access.rs`.

**Interfaces — Produces:**
- `enum Access { Public, SignedIn, Admin }`. Object-level rules (owner, team manager) live in data functions that take `&CurrentUser` and return `NotFound`.
- `struct Route { method: Method, path: &'static str, access: Access, object: bool, handler: MethodRouter<AppState> }`; `routes::table() -> Vec<Route>`; `routes::router(state) -> Router`, built **only** from `table()`. `object` marks a path naming an object someone can own.
- `struct CurrentUser { id: Uuid, is_admin: bool, groups: Vec<String>, label: String }`, an axum extractor
- `session::create(pool, user_id) -> SessionToken` (32 random bytes, base64url), `session::lookup(pool, token, now) -> Option<CurrentUser>`, `session::end(pool, token)`, `session::end_all(pool, user_id) -> u64`
- `GET /api/me` → `{id, label, email, is_admin, groups}`; `POST /api/sign-out` → 204

Cookie `__Host-tcw`, or `tcw` without `Secure` when the public URL is HTTP on localhost. Blocked users have no valid session. `last_seen_at` is written at most once a minute.

Origin check: any method other than GET or HEAD, and any WebSocket upgrade, needs an `Origin` equal to the public URL's origin; missing or different is 403.

Every response carries `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`; `/api` responses add `Cache-Control: no-store`.

- [ ] **Step 1: Write failing tests**
  - `every_route_enforces_its_access`: walk `table()`. Anonymous on non-public → 401; user on `Admin` → 403.
  - `every_object_route_hides_other_peoples_objects`: walk routes with `object: true`. A `fixture_for(path)` in the test returns an object belonging to user A and **panics for an unknown path**; user B must get 404.
  - `session_expires_after_12_hours_idle` and `session_expires_after_7_days_even_if_active`, using the `now` argument.
  - `sign_out_ends_only_this_session`; `blocked_user_is_signed_out`.
  - `cross_origin_post_is_refused`, for a foreign origin and none.
  - `database_holds_no_usable_token`: the cookie value appears in no `sessions` row.
- [ ] **Step 2: Run** `cargo test --test access` — expect failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): route table, sessions and access checks`

### Task 5: OIDC sign-in

**Files:** Create `src/auth/{oidc.rs,policy.rs}`, `tests/oidc.rs`, `migrations/0002_sign_in_attempts.sql`. Extend `tests/common/mod.rs` with an in-process provider that serves discovery, keys, token and userinfo and can be told to misbehave.

**Interfaces — Produces:**
- `policy::decide(cfg: &OidcConfig, subject: &str, groups: &[String]) -> Decision`; `enum Decision { Refuse(&'static str), Admit { is_admin: bool } }`
- `GET /auth/sign-in?return_to=<path>`, `GET /auth/callback`, both `Public`; `users::upsert(tx, Identity, is_admin) -> User`

Each attempt is its own row in `sign_in_attempts(state_hash, nonce, pkce_verifier, return_to, browser_hash, created_at)`, valid 10 minutes, used once, and tied to a random browser cookie shared by concurrent attempts. Groups come from the ID token, or from userinfo if absent there; a string counts as a one-item list. The configured admin subject and members of the admin group are admitted even when not in the allowed group.

**Providers in use (user): Authentik at home, Microsoft Entra ID at work.** The fake provider gets a preset for each. Check these against the vendors' current documentation before relying on them:
- **Authentik:** group *names* in `groups`; the issuer is per application and ends in `/`, which must be kept exactly.
- **Entra:** group *object IDs* (GUIDs) in `groups`, and only if the app registration is set to send them; or app roles in `roles`, through `TCW_OIDC_GROUPS_CLAIM=roles`. Past about 200 groups the token carries `_claim_names`/`_claim_sources` instead of the list. `email` may be missing, so the label falls back to `name`, then `preferred_username`, then the subject.

An overage is **not** "no groups": refuse sign-in with `your provider sent too many groups to list; ask your admin to limit the groups sent to this application or use app roles`. Triple-C does not call Microsoft Graph.

- [ ] **Step 1: Write failing policy tests:** `no_allowed_group_refuses_everyone`; `allow_all_admits_as_ordinary_user`; `member_is_admitted`; `non_member_is_refused`; `admin_group_admits_and_makes_admin`; `admin_subject_works_without_groups`; `group_match_is_exact` (`Admins` does not match `admins`).
- [ ] **Step 2: Write failing flow tests**
  - `signs_in_and_returns_to_path`; `second_sign_in_updates_email_and_groups_not_identity`; `same_email_different_subject_is_a_different_user`.
  - `rejects_bad_tokens`: wrong issuer, wrong audience, wrong nonce, expired, wrong signing key, `alg: none`. Each → 400 page, no session, one `sign_in` activity entry with result `refused`.
  - `callback_state_works_once`; `callback_from_another_browser_is_refused`; `attempt_expires_after_10_minutes`.
  - `return_to_must_be_local`: `https://evil.test`, `//evil.test`, `/\evil.test` all become `/`.
  - `two_tabs_both_complete`; `groups_as_a_single_string`; `groups_only_in_userinfo`.
  - `authentik_preset_signs_in` (issuer with trailing slash, names); `entra_preset_signs_in_with_group_ids`; `entra_app_roles_through_the_roles_claim`.
  - `entra_group_overage_is_refused_with_its_own_message`: also refused for the configured admin group, but not for `TCW_ADMIN_SUBJECT`.
  - `missing_email_falls_back_for_the_label`.
  - `provider_down_at_start_then_recovers`: `/healthz` 200, sign-in 503 with `sign-in provider unreachable`, then 303 once it is up.
  - `losing_the_admin_group_takes_effect_at_next_sign_in`.
- [ ] **Step 3: Run** `cargo test policy && cargo test --test oidc` — expect failure.
- [ ] **Step 4: Implement** with `openidconnect`: authorization code, PKCE S256, scopes `openid profile email`. Discover on first use, cache for 1 hour, do not cache failures. The HTTP client follows no redirects.
- [ ] **Step 5: Run** — expect pass.
- [ ] **Step 6: Commit** `feat(web): sign in with OIDC`

### Task 6: User administration

**Files:** Create `src/routes/{users.rs,activity.rs}`, `tests/users.rs`. Modify `src/users.rs`.

**Interfaces — Produces (all `Admin`):** `GET /api/users`; `POST /api/users/{id}/end-sessions` → `{ended: n}`; `PUT /api/users/{id}/blocked` with `{blocked: bool}`; `GET /api/activity?before=<id>&limit=<n>`.

- [ ] **Step 1: Write failing tests:** `ending_sessions_signs_the_user_out_now`; `blocking_ends_sessions_and_prevents_sign_in`; `admin_cannot_block_themselves` (409 `you cannot block yourself`); `each_action_is_logged_with_actor_and_target`; `user_list_shows_no_secrets`: response keys are exactly `id, label, email, is_admin, groups, blocked, last_sign_in`.
- [ ] **Step 2: Run** `cargo test --test users` — expect failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): user administration and activity view`

### Task 7: Teams

**Files:** Create `src/teams.rs`, `src/routes/teams.rs`, `tests/teams.rs`.

**Interfaces — Produces:**
- `struct Team { id, name, oidc_group, manager_group: Option<String> }`
- `teams::for_user(pool, &CurrentUser) -> Vec<TeamView>`, where `TeamView` adds `can_manage: bool`; admins get all teams
- `teams::require_manager(pool, &CurrentUser, team_id) -> Result<Team, ApiError>`: `NotFound` if not in the team or its manager group, `Forbidden` if a member but not a manager
- `GET /api/teams` (`SignedIn`); `POST /api/teams`, `PUT /api/teams/{id}`, `DELETE /api/teams/{id}` (`Admin`)

Managers need not be members of the team's group. Being a manager alone does not let them **use** its secrets.

- [ ] **Step 1: Write failing tests:** `member_sees_only_their_teams`; `manager_flag_follows_manager_group`; `without_manager_group_only_admins_manage`; `outsider_gets_404_member_gets_403` from `require_manager`; `deleting_a_team_with_secrets_is_refused`: 409 `this team still has 2 secrets`; `duplicate_group_is_refused`: 409.
- [ ] **Step 2: Run** `cargo test --test teams` — expect failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): teams from OIDC groups`

### Task 8: Global, team and user secrets

**Files:** Create `src/secrets.rs`, `src/routes/secrets.rs`, `tests/secrets.rs`. Extend `fixture_for` in `tests/access.rs`.

**Interfaces — Produces:**
- `enum Scope { Global, Team(Uuid), User(Uuid) }`
- `enum SecretValue { AnthropicApiKey { key }, Bedrock { access_key_id, secret_access_key, region }, Git { host, username, token }, Env { variable, value } }`
- `struct SecretView { id, scope, kind, name, meta, required, version, updated_at, can_manage }`. `meta` holds only `region`, `host`, `username` or `variable`.
- `trait SecretStore { async fn put(&self, tx, id, &SecretValue); async fn get(&self, id) -> SecretValue; }`, implemented by `DbSecretStore`; this is where an external store would fit
- `secrets::usable_by(pool, user_id, now) -> Vec<SecretView>`, for 1c. Global and team secrets are left out when the user is blocked or last signed in more than 7 days ago; team secrets need membership of the team's group.
- `GET /api/secrets`; `POST /api/secrets`; `PUT /api/secrets/{id}`; `DELETE /api/secrets/{id}`, all `SignedIn`, the last two `object: true`

Who may write: global, admins; team, `require_manager`; user, that user only. `required` is settable only by an admin and only on global or team secrets. `PUT` without a value changes only name and `required`; with a value it raises `version`. A value's kind cannot change.

Validation: `variable` matches `^[A-Za-z_][A-Za-z0-9_]*$`, and is not `PATH`, `HOME`, `LD_PRELOAD`, `LD_LIBRARY_PATH` or prefixed `TRIPLEC_`; `host` is a bare host with optional port; values are 1 byte to 64 KiB.

- [ ] **Step 1: Write failing tests**
  - `no_response_contains_a_value`: create one of each kind with a marker value, call every GET route as owner, member, manager and admin; the marker appears in no body.
  - `database_and_activity_log_hold_no_value`: the marker is in no column of `secrets` or `activity`.
  - `admin_cannot_see_or_change_a_users_secret`: absent from the list; `PUT` and `DELETE` → 404.
  - `member_can_see_but_not_change_team_secret` (403); `outsider_gets_404`; `manager_can_change`.
  - `only_admin_sets_required`; `user_secret_cannot_be_required`.
  - `rename_keeps_version_and_value_change_raises_it`; `kind_cannot_change` (409).
  - `stale_sign_in_hides_shared_but_not_own_secrets`: 7 days 1 minute ago hides them; 6 days 23 hours does not.
  - `leaving_the_group_hides_team_secrets`; `manager_who_is_not_a_member_cannot_use_them`.
  - `reserved_variables_are_refused`: each name above → 400 naming it.
- [ ] **Step 2: Run** `cargo test --test secrets --test access` — expect failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expect pass.
- [ ] **Step 5: Commit** `feat(web): global, team and user secrets`

### Task 9: Container, deployment and a real provider

**Files:** Create `web/Dockerfile`, `web/.dockerignore`, `web/compose.example.yml`, `web/README.md`, `web/server/static/index.html`, `web/server/tests/live_authentik.rs`. Modify `.gitea/workflows/web.yml`, `README.md` (one linking line), `CLAUDE.md` (a short `web/` section: the route table rule, 404 rule, test database).

- **Image:** multi-stage; runs as a non-root user, needs no writable filesystem, answers a `HEALTHCHECK` through `triple-c-web --health`. CI builds it and does not publish it.
- **Compose:** service and `postgres:18-alpine`, a volume for the database, the master key and client secret as compose secrets, no published database port.
- **Page:** static, no inline script. Signed out it has a sign-in link; signed in it shows `/api/me`.
- **README:** variables; creating the OIDC client (redirect `<public URL>/auth/callback`); step-by-step setup for **Authentik** and **Entra ID** (group IDs or app roles, avoiding the group limit, and that Entra teams are mapped by object ID); that changing Authentik's subject mode or recreating the Entra app gives everyone a new identity; `openssl rand -base64 32`; reverse proxy with WebSockets; backing up the database and the master key **separately**; losing the key loses every stored secret.

- [ ] **Step 1: Write the test** `signs_in_through_authentik` (`#[ignore]`): starts Authentik and what it needs in containers named `tcw-test-authentik-<pid>-*`, memory-capped, configured by a blueprint with one user in `triple-c-users` and one in no group. The first signs in and `/api/me` shows the group; the second is refused. The containers are removed even when the test fails.
- [ ] **Step 2: Build** the image and run the compose file. Expect `/healthz` 200, and a restart to keep an existing session signed in.
- [ ] **Step 3: Check** the container runs read-only (`--read-only`) as a non-root user, and that starting with a different master key exits with Task 3's message.
- [ ] **Step 4: Run** `cargo test --locked -- --include-ignored` — expect all pass.
- [ ] **Step 5: Remove** test containers, images and volumes; run `docker builder prune -f`.
- [ ] **Step 6: Commit** `feat(web): container image, example deployment and docs`
