# The Terraform provider: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Teams, limits, sizes and shared backends of a Triple-C service are managed with Terraform or OpenTofu.

**Architecture:** A provider in Go with HashiCorp's terraform-plugin-framework, in `web/terraform/`, that uses only the public API with an API token. Nothing in the service changes for it, unless the API turns out wrong.

**Spec:** `docs/superpowers/specs/2026-12-25-web-terraform-design.md`, part 2.

## Global constraints

- Provider settings: `url` (https only, except for localhost), `token` (sensitive; or `TRIPLEC_TOKEN`), `ca_file`. The token is sent to that origin only: no redirects are followed. It is in no log, error or state, also with `TF_LOG=trace`.
- Resources: `triplec_team`, `triplec_default_limits`, `triplec_group_limits`, `triplec_user_limits`, `triplec_backend`. Data sources: `triplec_teams`, `triplec_users`, `triplec_platforms` with sizes, `triplec_token` (its areas and until when it works).
- A backend's key is a write-only argument with `key_version`: sent only when that changes. Write-only arguments need Terraform 1.11 or OpenTofu 1.11: say so, and check both.
- `version` of the service is kept and sent. A change made on the page shows in the plan; one made between plan and apply stops the apply with a plain sentence.
- After an apply the next plan is empty, for every resource and optional field. All can be imported.
- What was deleted on the page is planned to be made again; it is no error.
- A warning if the token works for less than 14 more days. A missing area is said by its name before anything is changed, where that can be known.
- 429 and lost connections: wait and try again only what is safe to send twice.
- Dependencies pinned in go.sum, few, with licences that fit this repository.

## Review focus

1. The key or token in state, plan files, logs, crash output.
2. Two applies at once; an apply cut off in the middle; the service restarting.
3. Names with special characters, no limits (`null`) against 0, order in lists.
4. Removing a team that has secrets or backends; renaming; changing a team's group.
5. The page and Terraform changing the same thing.

## Tasks

1. [ ] The provider, unit tests, acceptance tests against a real service with its own database, with OpenTofu, and Terraform if its licence allows use in tests; README with a whole example that also makes the groups in the sign-in provider (Entra and Authentik, as text, marked as not tried); a job in the web workflow that runs them and stays below ten minutes.

Not part of it: publishing to a registry.
