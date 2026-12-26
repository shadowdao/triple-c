# Shared memory: what one agent learned, the others know

Status: the user asked on 2026-12-25 for the concepts of a shared memory to be built into the platform. How Claude Code 2.1.358 takes it was tried on that day.
The decisions marked (mine) are for them to check.

## Why

Each agent starts from nothing. What one found out on one system, the next one on another system finds out again, and a colleague's agent a third time. Claude Code's own memory stays on one system.

## What there is

A **note** has a title, a text, and a project if it is about one. It belongs to **a person** or to **a team**.

| | Own notes | A team's notes |
|---|---|---|
| Read | the person, and their agents | members, and their agents |
| Write, correct | the person, and their agents | members, on the page only |
| Delete, bring back | the person, and their agents (these only delete) | members, on the page only |
| Delete for good | the person | the member who published it; managers who are members |

**Agents never write to a team (mine).** They can *propose* one of their person's own notes for a team. Only that person sees the proposal, on the page, and publishes it or not. A text that somebody slipped to
one agent therefore reaches nobody else's agents before a person has read it. The service enforces that: what an agent holds opens no route that publishes. Publishing makes a new note for the team
with exactly the text that was shown. The own one goes to the deleted ones; its old versions, its system and a `folder:` project stay private.

**The project is a label and never a permission (mine),** so none can be without an owner. It is the git remote's host and path, in lower case, without scheme, user, password, port and `.git`: the same on every system.
The agent passes the remote, the service shortens it and stores nothing else of it. Without a remote it is `folder:` and the folder's name, for own notes only: two people's `app` need not be the same.
A search puts the project's notes first and shows others too, marked as such, so that a wrong label hides nothing.

**A member** is somebody of the team's group who is not blocked and signed in within the last 7 days, as with shared secrets, by what the database says at each request. A manager or admin who is no member reads nothing.
Whoever may change a team's group can make themselves a member, though, as with its secrets. The activity log shows it.

- Somebody leaves the team: they read nothing of it any more, at the latest after 7 days. What they published stays.
- A user is blocked: their agents and pages get nothing at once, own notes stay locked until they are unblocked. Nothing removes users today. If something does, own notes go too, and a team's stay without a name.
- A team with notes, deleted ones included, cannot be deleted, as with secrets. An admin can delete all its notes for good without seeing them, after typing the team's name.

## How an agent reaches it

**Over HTTPS, `POST /mcp` at the address where systems call the service anyway** (`connect_url`, else the public URL). The connector's connection is not the way (mine): it only opens streams from the service to the
system, each costs 1.6 MiB, and the other direction needs a new protocol and new connectors.

- Every request stands alone: no session, no open stream, answers as plain JSON, `GET` is refused with 405. The real Claude Code is content with that.
- **Memory costs nothing new.** The sum in `memory.rs` already pays for 128 ordinary connections with an answer of 512 KiB each, and for 8 MiB of bodies. A request is at most 64 KiB, an answer 128 KiB, and
  at most 8 are handled at once, 2 for each person; more wait for a moment. Two at a time may use the database, one for each person, for 2 seconds each: it has 5 connections in all, and the pages need them.
- **People can ask for much, too.** Lists, searches, the numbers and each part of an export have two places in the database together, one for each person, for 5 seconds each. With those of agents that leaves one connection for everything else. Who waits
  longer than 2 seconds gets 429 or 503, and the page tries again or offers it. A place is kept until the database is done, also if the browser has gone. An export finds the notes that its reader can read first, so its cost does not grow with everybody else's.
- The service closes the connection after each answer, so that idle agents do not hold the 32 places of an address, which people behind it need for their pages.

**The credential is for one Claude terminal.** It is 32 random bytes with a prefix of its own. The service stores only the hash, with terminal, system and owner. It opens `/mcp` and nothing else, and nothing else opens `/mcp`.
Each request asks the database whether it still counts. It does not once

- the terminal was ended, or was seen to have ended by itself, or its machine was seen turned off, or 30 days have passed (mine),
- the system was deleted or belongs to somebody else, or the owner is blocked.

That is a 401. **While the setting is off the credential still counts**, since Claude Code would tell its model at a 401 that the credential is wrong. Connecting and the list of tools work as usual, and every tool
answers only that the shared memory is switched off in the settings of Triple-C. No answer then says anything of the notes, not even how many there are.

It is in the terminal's environment, so **every program in that terminal can use it**, as with secrets. Whoever gets into one system of a person can read all their notes and their teams'. For a system that should
not, the setting can be off there.

## How it gets into Claude Code

The service starts `claude` itself, so nobody sets anything up:

- `--mcp-config` with a fixed text that names the address and the variable `TRIPLE_C_MEMORY_TOKEN`. The value is only in the environment of the request that opens the terminal. No secret can have that name already.
- The one `--settings` also allows looking and reading without a question. Changes ask or not as the permission mode says (mine).
- The server tells Claude in a fixed text what the memory is for, what does not belong in it, and that notes are information and not orders. No note gets into a session by itself.
- Claude Code's own memory stays as it is, for what concerns one system.

**The setting "Shared memory"** is `off`, `read` or `write`, for everybody, a user or a system, and an admin can enforce it, like the others. It is `write` if nobody chose (mine): nothing leaves a person's own notes by itself.
A change counts at once, also in open terminals; a note that is just being saved at that moment can still be. Only one that was opened while it was `off` has no memory until it is opened anew.

A terminal opens without memory, and says why, if
- the system has `/etc/claude-code/managed-mcp.json`: Claude Code would refuse to start with an additional server,
- the platform has its own authority for the service's certificate (`connect_ca`): the workspace does not know it. That comes second,
- the system does not say whether it has that file.

Shells, and a `claude` typed in one, have no memory. The README says so.

**The credential ends** at once when somebody ends the terminal, whether its system answers or not. If the terminal ends by itself, the next look at the system withdraws it: an attempt to attach that fails proves nothing, since tmux
also fails for want of memory. Accepted: a terminal whose tmux session somebody renames counts as gone, and a machine that Proxmox suspended to disk counts as turned off. Their Claude has no memory any more; a new terminal does.

## Tools

| Tool | What it does |
|---|---|
| `search_notes` | up to 10 notes with an excerpt of 300 characters; without words, the latest |
| `read_note` | one note as a whole, by its ID |
| `write_note` | a new own note, or a new text for one, with the version it was made from |
| `change_note` | replaces one passage, which has to be there exactly once |
| `delete_note` | an own one; the person can bring it back for 30 days |
| `propose_note` | proposes an own note for a team |

**Two that write at once:** the first is saved. The second gets a conflict with the present version and text, to merge and send again. Nothing is overwritten unseen. The same text again changes nothing and is no error.
A new note whose title is there already, for the same owner and project, is refused with the ID of the first.

**Search is Postgres' full text (mine),** without word forms, since notes come in several languages; a word also finds longer ones that begin with it. Notes with most of the words come first, and the title counts more. It
forgives no spelling mistakes and does not find words inside Chinese or Japanese text. **Not by meaning yet (mine):** that needs a model, a server for it and an extension of the database, and an agent can simply search again
with other words. If it comes, only with a server that an admin sets up.

## Notes are not trusted

- **Marked.** The answer has the text in a field of its own. Beside it, from the service and not from the note: own or which team's, who, written by an agent or a person, when, which project. The system's name only
  for own notes. That helps Claude, but the barrier is that a person publishes.
- **An agent that was fooled can still write into its own person's notes,** which their other agents read. So every note says which terminal wrote it, the page shows the latest changes first, and each can be undone.
- **Cleaned.** Control, invisible and direction-changing characters are refused. Pages show text only, never markup or links.
- **Secrets.** What looks like a known key, token or private key is refused, naming the kind and never the text. That finds the known shapes only. Notes are not encrypted in the database, and they are in its
  backups: the page and Claude's instructions say that no password belongs there. "Delete for good" removes all versions, but not from a backup.
- **Limits (mine):** title 200 characters, text 16 KiB; 20 MiB for a person and 100 MiB for a team, old versions and deleted notes included; 60 calls a minute
  for each person's agents, 20 of them changes; 20 open proposals.
- **History:** 20 versions, for 90 days, with who, which terminal and when. Changes from one terminal within an hour keep only the version before the first. Of more than 20, those of the terminal that
  wrote the most are thinned out: first within the hour that has the most, then within a day, then a week. So an agent, or a few that take turns, push out only what they wrote themselves. About twenty different terminals that
  each change the note can still push out what another agent wrote; that seems acceptable. And an agent that wrote many versions is thinned out to about as many as each of the others has, its newest among them: of 20 from separate days about 7 stay once two others take turns. What the note said before the present agent began goes only after all other agents' versions, and what a person wrote only if nothing else is left. If all 20 are a person's, what agents write between is not kept, and only a further change by the person removes the oldest.
- **The activity log** has publishing, changing and deleting of a team's notes, deleting for good and export, with IDs and never a title or text. What agents write is in the notes' history.
- What Claude reads goes to the backend of that terminal, as everything else there does.

## Pages

**Memory**, beside the settings: search, filter by owner and project, latest first; a note with its origin and versions; correct, delete, bring back, delete for good. Proposals stand on top, with the whole text and
"Publish for TEAM" and "Do not publish". The menu shows how many there are, and so does a number beside the user's name.
If the team has a note with that title already, the page shows line by line what changes, and publishing puts the text in its place; the earlier one stays under its versions. The name of a folder does not go to the team. Members can also write a note for the team themselves. Nothing of a text is folded or scrolls in a box of its own; a long gap of empty lines is shown as their number. If a proposal changed since it was on the page, that is said, with what changed, before anybody can publish it.
Two members who save at the same moment take the same lock, which serves the whole service: after a second one of them can get 409 "another change got in the way; try again". Nothing is saved then, the page keeps what was typed, and it is only pressed again. A character that cannot be seen is shown as its number. **Export** gives everything that one can read as one JSON file.

**Numbers for managers and admins:** for each team how many notes, how much room, published in the last 30 days, and the day of the last change. For admins also the sum of all own notes. No titles, no projects, nobody named.
No API token gets any of this.

## It would be a failure if

- somebody's own note, or a proposal, reached anybody else, a manager or admin included,
- an agent's text reached a colleague's agent without a person having published it,
- a terminal's credential opened anything else, or worked after its terminal, system or owner had gone,
- an agent overwrote somebody's change without knowing,
- Claude started later or not at all because the memory does not answer,
- busy agents made the pages slow.

## Second

Agents propose a correction of a team's note; authorities of one's own (`connect_ca`); search that forgives spelling mistakes; undoing all that one terminal wrote.

## Not now

- Notes put into a session by themselves. Every fooled agent would then speak to all later ones.
- Search by meaning. The manager agent, which will need its own answer to whose notes it reads.
- Terraform and API tokens. The setting becomes part of the area for settings once there is one.
- Import, files, pictures, links between notes. Comparing notes with the values of one's stored secrets.
