# Backends for the web service

Status: approved by the user on 2026-12-25.

## Why

Systems of the web service can only use Claude: with a subscription login, an API key, or a user's
own Bedrock credentials. People should be able to run Claude Code on Ollama Cloud, Ollama or LiteLLM
as well. Admins offer these to everybody or to a team, users add their own, and each agent can use a
different one.

This is the first of two steps. In the second, Triple-C itself creates machines with Ollama or
LiteLLM and adds them to the same list. It gets a design of its own.

## What there will be

**A backend** has a name, a type, an address, a key and models:

| Type | Address | Key |
|---|---|---|
| Ollama Cloud | always `https://ollama.com` | required |
| Ollama | the server's | optional |
| LiteLLM, or another server that speaks the Anthropic API | the server's | optional |

- Each has a main model and, optionally, a small one for background work. They are typed in.
- **Claude** is always in the list and needs no entry. It works as today: login, API key or Bedrock.

**Who has it:** everybody, a team, or one user. These are the three levels secrets have. A team is an
OIDC group of the sign-in provider, as it is for secrets and limits; Triple-C keeps no list of members.

| Level | Who adds and changes |
|---|---|
| Everybody | admins |
| Team | admins; the team's managers for Ollama Cloud only |
| One user | that user |

A server's address for others is for admins alone, because all prompts and code of those who choose it
go there. The same rule holds today for the variable `ANTHROPIC_BASE_URL` in shared secrets.

**Where it is chosen**

- **Each system** has a backend for its terminals. It is Claude until somebody chooses another.
- **Each agent:** "New terminal" with Claude Code offers the system's backend, and the others to
  choose from. Two agents on one system can use different ones at the same time.
- A shell has the system's backend, for a `claude` that is started in it.
- Agents that work by themselves, a later feature, choose in the same way.

A terminal's name and list entry say which backend it was opened with.

## How it behaves

- **The system talks to the backend itself.** The service hands address, key and models to that one
  terminal, as it does with secrets.
- **Whoever can use a backend on their system can read its key.** The page says so where a shared
  one is added. A LiteLLM key with a budget is the better choice for sharing.
- **A key only goes to its own server.** Whoever changes the address must enter the key again. With
  another backend, the terminal gets neither the user's Claude API key nor their Bedrock credentials.
- **Never another backend without a word.** If the chosen one was removed, or the user has left the
  team, a Claude terminal does not open: it says why, and another can be chosen. A shell opens, with
  no backend at all, and says so.
- Changes reach terminals that are opened afterwards. Open ones keep what they have.
- Keys are stored encrypted, and never shown, logged or put in the activity log. The log has who
  added, changed or removed a backend, and its address.
- A server's address may be `http://`, which is usual on a private network. The page then says that
  key and prompts travel unencrypted.
- **Private addresses:** systems on Proxmox cannot reach the private network unless an admin allows
  an address for the platform. The page says so when a backend has such an address. Nothing is opened
  by itself.

Added on 2026-12-28: a backend on a computer that sleeps can be woken, by a packet that a small helper
sends. Whether it answers is asked from the system. See "Waking the computer of a backend" in `web/README.md`.

## Not in this step

- Creating Ollama or LiteLLM machines
- Bedrock as a shared backend: this belongs to the AWS phase, with roles
- Budgets, usage, and a LiteLLM key for each user
- A backend that new systems get by default, or that users are forced to use
- Different backends for the subagents inside one Claude session. LiteLLM can already send different
  models to different providers.
- Asking a server which models it has, or checking the address from the service

**It would be a failure if** a key reached a server it is not for, or somebody's code went to a
provider they had not chosen.

## Approaches

| | For | Against |
|---|---|---|
| **A. The system talks to the backend (chosen)** | Simple; running agents do not depend on the service | A key can be read on the systems that use it |
| B. All traffic through the service | Keys stay in the service; usage in one place | The service carries every request and sees every prompt; its restart cuts agents off |
| C. Everything through one LiteLLM | Budgets built in | Needs a LiteLLM even for Ollama Cloud; does not suit subscription logins |

## Left to the builder

- Storage and API, following secrets. One place decides what a terminal gets.
- The variables Claude Code needs, as the desktop app sets them (`docker/workspace_env.rs`): address,
  key, both models and the aliases, and the placeholder for a server without a key.
- Where the pages go. Suggested: Admin > Backends for shared ones, Account > Backends for one's own.
- One pull request after the limits for groups.
