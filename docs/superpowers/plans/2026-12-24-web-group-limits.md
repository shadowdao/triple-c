# Limits for groups: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** An admin sets what each member of a sign-in provider's group may have.

**Architecture:** A table `group_limits` beside `limits`. `limits::of` stays the one place that decides what holds for a user; everything that enforces limits calls it already. The API and Admin > Limits get a part for groups.

**Tech stack:** as the service: Rust, axum, sqlx, Postgres, plain JavaScript under the strict CSP.

**Spec:** `docs/superpowers/specs/2026-12-24-web-group-limits-design.md`

## Global constraints

- Order: the user's own limits; else those of their groups; else those for everybody. Nothing is mixed between these three.
- Several groups: the highest of each value; all sizes that any allows; "all sizes" (`null`) in one means all.
- A group's limits can be lower than those for everybody.
- Groups are those of the last sign-in (`users.groups`), compared exactly, as teams do.
- Admins only; recorded in the activity log; the same as before is no change and no entry.
- Nothing changes for an installation without group limits.
- One migration, `0012_group_limits.sql`. Those before it are live and are not touched.

## Review focus

1. A group's name with `/`, `%`, `&`, `#`, spaces or letters beyond ASCII: set, shown, changed and removed like any other.
2. Two groups, one with `sizes: null` and one with a list, or with a size that is gone: all sizes; and the one that is gone allows nothing.
3. A user whose groups were taken away (`users.rs`, blocked or no longer allowed): the limits for everybody.
4. Two admins: one has the page open while the other changes or removes the same group's limits: nothing is overwritten without a word, as for users.
5. A group that nobody has at the moment: its limits stay, and can be changed and removed.

## Task 1: what holds for a user, and the API

**Files:** create `migrations/0012_group_limits.sql`; modify `src/limits.rs`, `src/routes/limits.rs`, `src/routes/mod.rs`, `web/README.md`; tests `tests/limits.rs`, `tests/access.rs` and whatever lists routes or tables.

**Interfaces (produced, binding for Task 2):**

- `group_limits(oidc_group text PRIMARY KEY, name text, max_systems, max_cores, max_memory_mib, max_data_gib, sizes)`, with the checks of `limits`.
- `limits::of(db, user) -> Result<Limits>`: signature as now. `limits::of_with_source(db, user) -> Result<(Limits, Source)>` with `enum Source { User, Groups(Vec<String>), Everybody }`; `of` uses it.
- `GET /api/limits`: as now, and `"groups": [{"group", "name": string or null, the five limits}]`, sorted by what is shown, and `"known_groups": [string]`: those that users have, sorted, each once.
- `PUT /api/limits/groups?group=G` with the five limits and `"name"` (string or null, required like the others; blank is null; the same length limit as a team's name). 204. `G` has the rules of a team's `oidc_group`. 400 if it breaks them.
- `DELETE /api/limits/groups?group=G`: 204, also if there are none.
- `GET /api/users/{id}/limits` (admin): `{"limits", "from": {"kind": "user" | "groups" | "everybody", "groups": [as shown]}}`. `GET /api/me/limits` gets the same `from`.
- Activity: action `set_limits`, target kind `group`, no ID, label the name or the group; the detail has the group, `old` and `new`.

- [ ] Failing tests in `tests/limits.rs`:
  - `a_member_has_the_limits_of_their_group`: also lower than for everybody, and enforced on creating, starting, data and sizes
  - `of_several_groups_the_highest_of_each_counts`: `{5 systems, 4 cores}` and `{2 systems, 16 cores}` give 5 and 16; sizes joined; `null` wins
  - `a_users_own_limits_come_before_those_of_a_group`
  - `without_a_group_that_has_limits_those_for_everybody_hold`: also after the groups were taken away
  - `a_groups_name_can_hold_any_character`: review focus 1, through the API
  - `limits_of_a_group_are_recorded_and_the_same_again_is_no_change`
  - `only_admins_see_and_set_limits_of_groups` (or the lines in `tests/access.rs`)
- [ ] See them fail; implement; see them pass.
- [ ] README: "What each user may have" says the order and has the calls with `tcw`.
- [ ] Commit.

## Task 2: the page

**Files:** modify `static/admin.js`, `static/app.css` only if needed, `web/README.md`; tests `web/e2e/page/tests.mjs`, `tests/browser.rs`.

**Consumes:** the API of Task 1.

- [ ] Failing browser tests:
  - `limits of a group are set, changed and removed`
  - `a group can be typed that nobody has yet, with any character`
  - `limits of a group that somebody else changed are not overwritten`
  - `a user's page says where the limits come from`
- [ ] "For groups" between "For everybody" and "For one user", as in the spec: rows with Change and Remove; a field for the group with suggestions (`datalist` of `known_groups` without those that have limits), a field for the name, "Set limits for this group". A group is edited at `#limits-group=ENCODED` with the form that users have, and the name.
- [ ] Texts: "What each member may have, instead of the limits for everybody. Of several groups the highest of each counts. Who is added to a group has them after signing in again." On a user's page: "The user has none of their own: these come from the groups Developers and QA." or "… these are the ones for everybody."
- [ ] Buttons that change something use the check against clicks that come too soon, as the others do.
- [ ] By keyboard, on a phone, light and dark; `SLOW=0`, `80` and `200`. Screenshots.
- [ ] README: Admin > Limits. Commit.

## Execution

One implementer does both tasks, since the page follows from the API; one independent review of the whole branch.
