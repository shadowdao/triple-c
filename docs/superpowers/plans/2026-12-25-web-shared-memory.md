# Shared memory: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** What one agent of a person learned, their other agents find, and a team's agents too once the person has published it.

**Architecture:** Notes are in Postgres. One module, `notes.rs`, holds every rule of who may do what; the MCP route and the page's routes both go through it. `memory.rs` is taken by the memory calculation, so nothing new is called that.

**Spec:** `docs/superpowers/specs/2026-12-25-web-shared-memory-design.md`. It decides everything that is not said here.

## Global constraints

- The sum in `memory.rs` stays as it is: no new line, no larger body or answer, no stream. A test measures the largest answer of `/mcp` as bytes sent (at most 128 KiB), with a text of quotes and backslashes.
- Who may read is part of the SQL query, by `users` and `teams` as they are now, and never of a check afterwards. The rule for members is the one of `secrets.rs` (`may_use!`, `SHARED_FOR`), taken from one place.
- No title, text, project, search word or credential in a log, an error to the log, the activity log or `Debug`. A remote that comes with a password is shortened before anything else sees it.
- Only the service makes the fields about origin. Nothing in a request can set them.
- No existing terminal, system or setting changes until a terminal is opened anew. No new connector, no rebuild.

## Interfaces

Migration `0019_notes.sql`:

- `notes`: `id`; `user_id` or `team_id`, exactly one (`CASCADE` for the user, `RESTRICT` for the team); `project` or null; `title`, `text`; `version`, rising by 1; `by_user` (`SET NULL`), `by_agent`, `terminal` and `system_name`, never for a team's;
  `published_by` (`SET NULL`), only for a team's; `proposed_for`, only for own ones (team, `SET NULL`); `created_at`, `changed_at`, `deleted_at`; a generated `tsvector` with an index. Title unique in lower case for owner and project
  (none counts as one too), among those that are not deleted.
- `note_versions`: note, version, title, text, by whom, when; `CASCADE` with the note.
- `terminal_credentials`: hash, terminal, system (`CASCADE`), owner, made at. Unique for system and terminal.

`POST /mcp`: a new `Access::Terminal` in the route table; `tcwm_` and 32 random bytes as `Authorization: Bearer`. Any other route refuses that prefix. `/mcp` refuses API tokens, cookies and `Origin`.

- `initialize` (`2025-11-25`, or `2025-06-18` if asked for), `notifications/*` (202), `ping`, `tools/list`, `tools/call`. Everything else is JSON-RPC error -32601, `server/discover` too: Claude Code 2.1.358 asks for that first and then falls
  back to `initialize`. Lists of requests are refused. No `Mcp-Session-Id`. `Cache-Control: no-store`, `Connection: close`.
- What a tool refuses is a result with `isError` and a sentence that says what to do. HTTP 401 only for the credential, also not while the setting is off: then each tool refuses with that reason and nothing of the notes, 429 and 503 with `Retry-After`.
- Order: credential, place for the owner (2), place in all (8), rate, body (within 5 seconds), work. Each place is waited for up to 2 seconds. Every use of the database, the credential's too, takes one of 2 places there and has a
  `statement_timeout` of 2 seconds. A person has at most one of the 2; only looking up a credential, before it is known whose it is, does not count there.
- Work that began goes on to its end if the client goes away, and holds its places until then: the database works on in any case. So a change can be saved without its agent knowing, and sending it again does no harm.
- Credentials have a limit of their own, apart from that on API tokens, so that neither shuts out the other: looked up 300 times a minute each, and for those not good within the hour 20 a second, 60 at once and 16 in progress.
  A wrong one counts once in 10 minutes for its address, however often it comes, and 30 different ones shut out others that are new there. It is refused itself after 10 times a minute. What has not the form of a credential is refused without
  counting. Of 2,000 credentials and addresses at most is anything remembered.
- Whether the agent may write is asked in the transaction of the change, not when the request came.
- Title, project and text of a call together, or both passages of `change_note`, are at most 16 KiB and a little, so that they fit into 64 KiB also when every character is escaped.

For the page, with a session only: `GET /api/notes` (search, filters, 50 at a time), `GET|PUT|DELETE /api/notes/{id}`, `POST /api/notes`, `GET /api/notes/{id}/versions`, `POST /api/notes/{id}/{restore,publish,decline}`,
`DELETE /api/notes/{id}/for-good`, `GET /api/notes/export` (parts of at most 200 KiB, put together by the page), `GET /api/notes/numbers`, `DELETE /api/teams/{id}/notes`. Each change carries `version`, 409 if it is no longer that.
`/versions` lists them without their texts, and `?version=N` gives one with it. `restore` with `to` brings back what that version said, as a new version of the person's. The answer of `/api/me` has the number of proposals for the menu.
If the team has a note with that title, publishing needs `over` with its ID and version, as the person saw it, and replaces what it says. Each part of an export counts towards a limit, and it is in the activity log once an hour for each network.
Publishing carries the team too, 409 if the proposal names another by now; it checks and locks membership in its own transaction, as `require_manager` does for managers.

**Start of `claude`:** `Injected` gets the variable, `Start::arguments` the option and the permission rules (`mcp__triple-c-memory__search_notes`, `…__read_note`). The credential is saved before the terminal starts, and removed if it does not start.
The answer to opening a terminal gets `memory_problem`, beside `settings_problem`.

## Review focus

1. Whose note: every query for each of own, member, former member (6 and 8 days), blocked, manager who is no member, admin, somebody else's ID, a deleted note, a version, an excerpt, a count, an error that differs between "not yours" and "not there".
2. From agent to team: every way to publish without a session; a proposal that changes between reading and pressing; old versions of the own note in the team's.
3. The credential: other routes, WebSockets, `/connect`; after end, ended by itself, deletion, handing over, blocking, setting off, 30 days; two at once while it is being withdrawn; in arguments, logs, tmux, `/proc`, reports.
4. Texts that lie: a note that imitates the service's fields, invisible characters also in title, project and system name, `</script>`, a search made of operators only, a remote such as `https://user:password@192.0.2.10/x.git`.
5. Load: 20 terminals that search at once while the pages are used; slow bodies; the largest notes that all match; history pushed out by one agent; a full quota.
6. Two at once: two texts, text and deletion, two titles, publishing twice, bringing back a note whose title is taken.
7. `claude` starts as fast and as surely as before: service gone, 401, 503, an older Claude Code, `managed-mcp.json` there.

## Tasks

One implementer; an independent review after each task.

1. [x] **The way in, with the real Claude Code first.** A small stand-in server in `web/e2e/memory/`, with fake keys and no account, as `web/e2e/reports/run.sh` does. Known from a first trial with 2.1.358: `--mcp-config` as text works, the
   variable is put in, plain JSON and 405 are enough, instructions reach the model, and an unset variable is sent as the text `${…}`. To find out: together with `--settings` and the guard hook; the workspace's image instead of this one;
   a project's or user's server of the same name, which must not win; how long a start waits for a server that hangs; what Claude is told at 401, 429 and 503; `managed-mcp.json`. **If a hanging server delays the start, stop and report.**
   Then the migration, `terminal_credentials`, `Access::Terminal`, the order above, `/mcp` with `initialize`, `ping` and an empty list of tools.
2. [x] **Notes and tools.** `notes.rs`: rules, versions, limits, cleaning, shapes of secrets, project from remote, search, the six tools, the instructions (below 4,096 characters, the most important first, since Claude Code cuts them there).
   Cleaning up of versions, deleted notes and credentials with the daily work in `main.rs`. Tests first, those of review focus 1, 2, 4 and 6 above all.
3. [x] **The start of a terminal, and the setting.** Variable, option, rules, `memory_problem`; the setting on the three levels with "enforced", at once when it is less; withdrawal at each place that ends a terminal, a system or an
   owner, and when the reports see `Ended`. Since those forget everything at a restart, each look also removes credentials of that system, older than a minute, whose terminal is not in its list. A run from a terminal of a test system to a note and back in a second system: `web/e2e/memory/service.sh`.
4. [x] **The pages.** Routes, list, note, versions, proposals, export, the numbers, a team that cannot be deleted because of notes, and an admin's deletion of these. `isTooSoon` on publishing, `confirmFirst` on deleting for good. Phone and 320 px, light and dark, keyboard,
   texts in other scripts. Browser tests.
5. [x] **README and measurement.** A section on shared memory: who reads what, what a program in a terminal can do with the credential, no encryption and the backups, shells without memory. "Reverse proxy": `/mcp` must reach the service without
   a sign-in in front, as `/connect` does. "Block a user", "Backups". A measurement for review focus 5, with the numbers in the text.
