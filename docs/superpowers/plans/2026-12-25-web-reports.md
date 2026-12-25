# Agents report in: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Above the systems, a person sees one line for each of their Claude terminals, those that need them first.

**Architecture:** The service asks each connected system at intervals through the agent that is there already. A small program in the system answers with what `claude agents --json` says and with the files that hooks wrote. The service keeps the result in memory only, and the pages read it.

**Spec:** `docs/superpowers/specs/2026-12-25-web-reports-design.md`. It decides everything that is not said here.

## Global constraints

- The state comes from `claude agents --json`, the reason and the message from the hooks. Hooks print nothing, end with 0 whatever happens, have 2 seconds, and never stop or slow a prompt or cause a turn.
- The hooks come into the settings through the one place that builds them (`Start::arguments` and `given.settings.start.settings`). Hooks of the user, of a project and of an enforced permission mode stay and work.
- Nothing that an agent said is in the database, a log, an error, the activity log or an API token's reach. Only the owner's own requests get it, admins and managers do not.
- Looks: 10 s with a page of the owner open, else 30 s; spread; at most 8 at once, one for each system; a time limit in the service and one inside the system. No look counts as activity.
- What comes from a system is limited in size and number, speaks only for that system's terminals, and is shown with `textContent` only.
- Systems whose program or Claude Code does not know this yet show "Unknown", with a word on what helps. Existing systems must go on working without a rebuild.
- No migration, unless the switch for messages needs one; it can be a setting among the others, with default and enforced.

## Review focus

1. A question that is hidden behind another state, for whatever reason: subagents, background work, two Claude in one terminal, a clock that is wrong.
2. A system that lies, floods, answers slowly or never; many systems at once; the service restarting.
3. Words of an agent in a place where others can read them.
4. The page: order that jumps under a click, screen readers told too often, many terminals, names and messages in other scripts.
5. A `claude` that is slower or busier because of us.

## Tasks

1. [ ] In the system: the hooks and the program that answers, with tests against the real Claude Code of the image and the newest one, as far as that works without an account.
2. [ ] In the service: looks, memory, states, `GET /api/agents`, the switch for messages.
3. [ ] The page: the overview, the number in the tab's title, "seen", empty and error states, phone and 320 px, light and dark, keyboard. README.
