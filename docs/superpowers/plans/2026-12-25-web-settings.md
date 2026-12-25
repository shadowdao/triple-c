# Settings: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Terminals start with the settings of everybody, user and system, and admins can enforce them.

**Architecture:** One table of settings by scope, one pure function that turns the levels into what applies and where each value comes from, and one place that hands the result to a terminal when it opens, beside secrets and backends.

**Spec:** `docs/superpowers/specs/2026-12-25-web-settings-design.md`

## Global constraints

- Values are checked against a closed list or a strict format, on saving and again when used. Text reaches Claude Code as data: in a file or variable, never inside a command line that a shell reads.
- The pure function decides everything: pages and terminals show and use its answer.
- Nothing in the user's home is written. Files of the service are its own, root's where they enforce, and replaced as a whole.
- Every claim about Claude Code (options, ranks, file places) is tried with the real program in the workspace image's version, against a stand-in server, and written down in the report.
- One migration with the next free number after 0013; another branch (API tokens) may take 0014, then this one is renumbered at the merge.
- `version` on changes, as backends have it. Changes are in the activity log, without the text of instructions.

## Interfaces

- `GET/PUT /api/settings` (admin: everybody, with `mode: "default" | "enforced"` for each), `GET/PUT /api/me/settings`, `GET/PUT /api/systems/{id}/settings`.
- Each GET also returns `effective`: the value, its source (`everybody | user | system | built_in`) and `enforced`.
- `POST` of a terminal takes `permission_mode`, optional; refused with a text if it is more than allowed.

## Review focus

1. Every way around an enforced value: a system's setting, the terminal's choice, secrets or variables of the user that do the same, a shell, an older terminal.
2. Instructions with quotes, line breaks, `$()`, 100 kB, invisible characters; git names with line breaks; time zones like `../../etc/passwd`.
3. A backend and settings together in one start.
4. An admin tightens a rule while a terminal opens.
5. A system whose agent is old, or cannot write the file.

## Tasks

1. [ ] Server, API, README, with the trials of the real Claude Code first. If enforcing cannot work as designed, stop and report before building.
2. [ ] Pages: Admin > Settings, Settings in the account menu, at a system, and the choice at "New terminal"; phone, light and dark.

One implementer; an independent review after each task.
