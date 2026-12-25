# Variables and secrets: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** People manage their environment variables and secrets on the page.

**Spec:** `docs/superpowers/specs/2026-12-25-web-variables-design.md`. It decides everything that is not said here.

## Global constraints

- Scripts and styles only from files of the service; names and values go into the page as text, never as markup.
- Fields for hidden values follow what the pages do with keys already: not filled in by the browser, emptied after saving, on going away and on signing out.
- Everything works with the keyboard, on a phone, in light and dark.

## Review focus

1. Hidden values: every answer, log, error, the activity, the browser's memory of the form.
2. Rights: own, team's member, team's manager, admin, API token, somebody who left the team less than 7 days ago.
3. Pasted lines: quotes, `export `, comments, `=` in the value, empty values, lines ends of Windows, the same name twice, 200 lines, a name that is not allowed.
4. Two people who change the same one; a limit that is reached in the middle of several.
5. "On all my systems": new, rebuilt, unassigned and handed-over systems; no secret of the old owner reaches the new one.

## Tasks

1. [ ] The service: visible values, own ones for all systems, which systems have one. Tests first.
2. [ ] The page: own ones, several at once, the links from the systems' pages.
3. [ ] The page: teams' and everybody's.
4. [ ] README, browser tests.
