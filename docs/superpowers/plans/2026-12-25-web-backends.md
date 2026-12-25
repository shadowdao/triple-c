# Backends: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Claude Code on a system can use Ollama Cloud, Ollama or LiteLLM, offered to everybody, a team or one user, and chosen for each system and each terminal.

**Architecture:** A table `backends` beside `secrets`, with the same three scopes and the same sealing of the key. `src/injection.rs` stays the one place that decides what a terminal is given; it now also gets the backend. Pages for shared and own backends, and a choice at systems and at "New terminal".

**Tech stack:** as the service: Rust, axum, sqlx, Postgres, plain JavaScript under the strict CSP.

**Spec:** `docs/superpowers/specs/2026-12-25-web-backends-design.md`

## Global constraints

- A key leaves the service only in the environment of the request that starts a terminal, and only together with its own backend's address. It is in no response, log, activity entry or command.
- With another backend than Claude, a terminal gets no secret that signs Claude in and none that sets a variable in `RESERVED_BY_BACKEND` (Task 1), whoever owns it. They count as withheld, with the reason.
- A backend that cannot be used is never replaced by another one or by Claude.
- Ollama Cloud's address is `https://ollama.com` and is not accepted from a request.
- Shared servers' addresses: admins only. A team's managers: Ollama Cloud only.
- A changed address or type without a key in the same request is refused if there is a key.
- Teams are OIDC groups, read as for secrets: `teams`, and the 7 days of `secrets::usable_by`.
- The service itself never contacts a backend.
- Without backends everything is as before. One migration, `0013_backends.sql`.

## Review focus

1. An own secret that sets `ANTHROPIC_BASE_URL`, `anthropic_base_url` or `CLAUDE_CODE_OAUTH_TOKEN`, with a shared backend chosen: withheld, and the shared key goes nowhere else.
2. An address with user name, password, query, fragment, spaces, line ends or another scheme; one that only looks like ollama.com: refused, or taken for exactly what it is.
3. The backend is changed, removed or withdrawn while a terminal is being opened: the terminal never gets a new address with an old key or the reverse.
4. Somebody chooses the ID of a backend that is not theirs, for a system or a terminal: the same answer as for one that does not exist.
5. A system whose backend is gone: its set-up, start, update and shells still work.

## Task 1: storage, API and what a terminal is given

**Files:** create `migrations/0013_backends.sql`, `src/backends.rs`, `src/routes/backends.rs`, `tests/backends.rs`; modify `src/injection.rs`, `src/terminals.rs`, `src/machines/set_up.rs`, `src/routes/{mod,systems,terminals}.rs`, `web/README.md`, and the tests that list routes, tables or access.

**Interfaces (produced, binding for Task 2):**

- `backends(id, scope, team_id, user_id, kind, name, address, model, small_model, sealed, version, updated_at)`; scope, owner and unique name as in `secrets`; `sealed` is null without a key. `systems.backend_id uuid`, null for Claude. **No foreign key**: a removed backend stays the system's choice and is said to be gone.
- `kind`: `ollama_cloud`, `ollama`, `compatible`.
- `GET /api/backends`: those the caller can use or manage: `{id, scope, team_id, kind, name, address, model, small_model, has_key, can_manage, is_private, is_plain}`. `is_private`: the host is `localhost`, a private, loopback or link-local address, or a name without a dot or ending in `.local`, `.lan`, `.internal` or `.home.arpa`. `is_plain`: `http`.
- `POST /api/backends`, `PUT /api/backends/{id}`, `DELETE /api/backends/{id}`: rights and answers as for secrets. In `PUT`, an absent `key` keeps the old one, `null` removes it. `ollama_cloud` needs one.
- `model` is required, `small_model` optional: 1 to 200 printable characters without spaces.
- `backend_id` (UUID or null) in creating a system and `PUT /api/systems/{id}/backend`; systems show `backend: null | {id, name}`, with `name: null` if it cannot be used.
- `POST /api/systems/{id}/terminals` takes `"backend"`: absent for the system's, `"claude"`, or a UUID. A `claude` terminal whose backend cannot be used: 409, code `backend_unavailable`. A `bash` or set-up terminal opens without, and the answer has `backend_problem`.
- Terminals show `backend: string | null`: its name as it was when opened, kept as their name is.
- Limits: 50 for each user, 100 for each team, 100 for everybody.
- Activity: `create_backend`, `update_backend`, `delete_backend`, `set_system_backend`, with kind and address.
- Environment: `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL` and the aliases exactly as `app/src-tauri/src/docker/workspace_env.rs` sets them for these backends. The placeholder without a key is `ollama` or `none`. `RESERVED_BY_BACKEND` is every variable a backend sets, and `ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `ANTHROPIC_CUSTOM_HEADERS`; compared without regard to case.

- [ ] Failing tests in `tests/backends.rs`:
  - `a_terminal_talks_to_its_backend`: each kind, with and without key; the exact environment
  - `two_terminals_of_a_system_use_different_backends`
  - `a_key_goes_nowhere_but_to_its_own_server`: review focus 1 and 3, and a change of address without the key
  - `claude_is_not_opened_with_a_backend_that_is_gone`: removed, left the team, 7 days over, blocked; and focus 5
  - `who_may_add_a_backend_for_whom`: the table of the spec, and focus 4
  - `an_address_is_taken_for_what_it_is`: focus 2
  - `no_answer_and_no_entry_has_a_key`
  - `without_backends_a_terminal_gets_what_it_got_before`
- [ ] See them fail; implement; see them pass. README with the calls. Commit.

## Task 2: the pages

**Files:** modify `static/` (admin, account, systems and terminal pages), `web/README.md`; tests `web/e2e/page/tests.mjs`, `tests/browser.rs`.

**Consumes:** the API of Task 1.

- [ ] Failing browser tests:
  - `a shared backend is added, changed and removed`: also for a team, and by a manager only Ollama Cloud
  - `an own backend is added and used for a new terminal`
  - `a system's backend is chosen, and another for one terminal`
  - `a backend that is gone says so, and another can be chosen`
- [ ] Admin > Backends (everybody and teams) and Account > Backends (one's own, and those of the caller's teams that they manage). Forms and lists as the pages have them; the check against clicks that come too soon.
- [ ] A system's page and form: "Backend", with Claude first. "New terminal" with Claude Code: the same choice, with the system's selected. Without any backend neither is shown.
- [ ] Texts, where they apply: "Everybody who can use this can read its key on their systems. A LiteLLM key with a budget is safer to share." / "The key and all prompts travel unencrypted to this address." / "This address looks private. Systems reach it only if an admin allows it for the platform." / "Enter the key again, because the address is another one."
- [ ] By keyboard, on a phone, light and dark; `SLOW=0`, `80` and `200`. Screenshots. README. Commit.

## Execution

One implementer does both tasks. One independent review after Task 1, because of the keys, and one of the whole branch.
