# Managing the web service with Terraform

Status: the user chose a provider of our own on 2026-12-24, to manage group assignments, permissions
and limits, and asked for the work to go on without them. The decisions marked (mine) are for them to
check.

## Why

At work, who may do what should be in code: reviewed, repeatable, and next to the configuration that
makes the groups in the sign-in provider. Today only a person in a browser can change settings.

## Three parts, each its own pull request

### 1. Areas and API tokens

**Areas** divide what admins do. Each is given to read or to change, and changing includes reading:

| Area | What |
|---|---|
| `teams` | teams, their group and their managers' group |
| `limits` | limits for everybody, groups and users |
| `backends` | shared backends |
| `secrets` | shared secrets; values can be set and never read |
| `platforms` | platforms and sizes |
| `users` | the list of users; to change: block, end sessions |
| `activity` | the activity log, only to read |

What belongs to a person, such as their systems, terminals, own secrets and own backends, is in no area.

**A token** has a name, its areas, and an end: at most a year, 90 days suggested (mine).

- Only full admins make, see and revoke tokens, in a browser. A token cannot make tokens.
- Its value is shown once. The service stores only a hash, and says when and from where it was last used.
- It is sent as `Authorization: Bearer`, never as a cookie, and works only on routes of its areas. All
  others refuse it, WebSockets among them. A request with both a cookie and a token is refused.
- It stops when it ends or is revoked, or when whoever made it is blocked or no admin any more (mine).
- The activity log names the token and who made it.
- Wrong tokens are slowed down as wrong sign-ins are.

### 2. The provider

Written in Go, in this repository. Resources: `triplec_team`, `triplec_group_limits`, `triplec_user_limits`,
`triplec_default_limits`, `triplec_backend`, `triplec_group_permission` once part 3 is there. Data sources:
teams, sizes, users. All can be imported. Keys are write-only values, so that they are not in Terraform's
state. A setting that somebody changed on the page shows in the plan, and is not overwritten without that.

Groups themselves stay in the sign-in provider, whose own Terraform provider makes them; their name or ID is
handed on. Who may sign in, and the group of full admins, stay settings of the deployment, so that no mistake
in the service or in Terraform can lock everybody out or make somebody an admin.

It is not published to a registry without the user's yes. Until then it is installed from a file.

### 3. Permissions for groups

A group of the sign-in provider gets areas, to read or to change, as a token does. Its members see those parts
of the admin page and nothing else of it. Only full admins give permissions. A change takes effect at once for
the areas, and for who is in a group at the next sign-in.

**No way up:** nobody gets more by using an area. `teams` could: whoever changes a team's group can put themselves
in it and use its secrets. So the page says that `teams` reaches the teams' secrets and backends, and a change of
shared addresses of servers stays with full admins, and tokens that a full admin gave `backends`.

## It would be a failure if

- a token could do more than its areas, or outlive its end,
- a secret value ended up in Terraform's state, a log or the activity log,
- everybody were locked out by a wrong configuration.

## Not now

- Tokens for ordinary users, or for single systems: these come with the agents that work by themselves
- Publishing in a registry
