# Areas and API tokens: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A program can manage teams, limits, backends, secrets, platforms and users with a token that a full admin made for just those areas.

**Architecture:** The route table says for each admin route which area it belongs to and whether it changes something. `auth::guard` is the one place that turns a request into a caller, either a user's session or a token. `authorize_change` checks again inside each change's transaction, as it does for users.

**Spec:** `docs/superpowers/specs/2026-12-25-web-terraform-design.md`, part 1.

## Global constraints

- A route without an area refuses tokens. A test goes through the whole table and holds that, so that a new route is closed by default.
- A token never counts as a user: a handler that needs a person's own things cannot be reached with one, by type and not only by a check.
- `Authorization` on a route together with the session cookie: refused, whichever is valid.
- Tokens need no `Origin`; sessions still do.
- Tokens: `tcwt_` and 32 random bytes; only SHA-256 stored; compared by looking up the hash. In no log, error or activity entry.
- One migration, with the next free number.

## Interfaces (binding for the page and the provider)

- `Area`: `teams limits backends secrets platforms users activity`; a grant is `{"area": A, "change": bool}`.
- `GET /api/tokens`, `POST /api/tokens` (`{name, areas, days}` with days 1 to 365; the answer has `token` once), `DELETE /api/tokens/{id}`: full admins with a session only.
- `GET /api/token`: what a token is asked about itself: `{name, areas, ends_at}`.
- Without the area: 403, code `not_in_area`. Ended, revoked or unknown: 401, all alike.
- Activity: actor kind `token`, label the token's name, and who made it. `create_token`, `revoke_token`, and the last use: time and address, written at most once a minute.
- For Terraform every managed thing has a stable ID and a `GET` of its own or in a list, and `PUT` with the same content changes nothing and logs nothing.

## Review focus

1. A token for `limits` on every other route, with every method, HEAD and OPTIONS too, and on WebSockets.
2. The token is revoked, ends, or its maker loses admin rights during a change.
3. Listings for tokens: `/api/secrets` and `/api/backends` show shared ones only, never those of the maker.
4. Rules that ask "is an admin", such as reserved variables and addresses of servers, with a token.
5. Many wrong tokens; a very long header; two headers; another scheme.

## Tasks

1. [ ] Areas in the route table, tokens, guard, API, README. Tests first in `tests/tokens.rs` and `tests/access.rs`.
2. [ ] The page: Admin > API tokens: list with last use and end, make one (areas with read or change, end), the value shown once with Copy, revoke. As the other admin pages do it.

One implementer; an independent security review after task 1 and one of the whole.
