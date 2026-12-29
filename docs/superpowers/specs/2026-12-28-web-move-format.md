# Copy to Triple-C Web: the format, and the program in the system

Date: 2026-12-28
Status: version 1

"Copy to Triple-C Web" takes the conversations of a project of the desktop app, Claude's memory, plans and own skills,
agents and commands into a system of the web service. The project on the computer stays as it is. In code, and here, one
such copy is called a **move**.

Three parts take part. The **app** collects and packs. The **service** receives pieces and passes them on; it never
opens them. A **program in the system**, `web/server/src/moves/triple-c-move`, checks, unpacks and places. This document
is what they agree on: what the app sends, and how the service calls the program.

The program treats everything that it is given as an attack. A bundle with one thing in it that is not described here is
refused as a whole. **So the app has to leave out, and count, what does not fit**, by the same rules.

## A bundle

A move has one or more bundles, numbered from 1. A bundle is a `.tar.gz` of whole files, up to about 256 MiB packed; one
larger file is a bundle of its own. The app makes, sends and forgets one after another.

**gzip:** one member, nothing behind it.

**tar:** `ustar` (magic `ustar`, NUL, `00`), ordinary files only (type `0`). No links, folders, PAX or GNU members, and an
empty link name and prefix. Sizes are eleven octal digits and a NUL. Mode, owner, time and names of owners are ignored.
Padding is zeros, and after the last file come two blocks of zeros and at most 1 MiB more of them.

1. The first member is called `list`.
2. The files follow, in the order of the list, called `0`, `1`, `2` and so on. A tar name is thus never a path.

**The list** is JSON in UTF-8, one object per line, each line shorter than 4,096 bytes and ended by a line feed. Each
object has exactly these keys, none twice; numbers are whole ones without a point.

The first line:

| Key | |
|---|---|
| `format` | 1 |
| `move` | ID of the move: a UUID in small letters |
| `bundle` | number of this bundle |
| `files`, `bytes` | number of files in it, and the sum of their sizes |

Each following line, one per file:

| Key | |
|---|---|
| `path` | where it belongs, below `~/.claude`; see below |
| `size` | bytes |
| `time` | when it was last changed, in seconds since 1970 |
| `run` | `true` if it can be executed. Only in skills |
| `sha256` | of its content, 64 small hexadecimal digits |

```json
{"format":1,"move":"00000000-0000-4000-8000-000000000001","bundle":1,"files":1,"bytes":7}
{"path":"projects/-workspace/memory/note.md","size":7,"time":1796083200,"run":false,"sha256":"…"}
```

### Paths

| Path | Kind |
|---|---|
| `projects/FOLDER/UUID.jsonl` | `conversation` |
| `projects/FOLDER/UUID/subagents/agent-ID.jsonl`, `….meta.json` | the same |
| `projects/FOLDER/UUID/tool-results/RESULT` | the same |
| `projects/FOLDER/UUID/custom-title.json` | the same |
| `projects/FOLDER/memory/NAME.md` | `memory` |
| `plans/NAME.md` | `plan` |
| `skills/NAME/…/NAME`, up to 8 parts below `skills` | `skill` |
| `agents/…/NAME.md`, up to 6 parts below `agents` | `agent` |
| `commands/…/NAME.md`, up to 6 parts below `commands` | `command` |
| `CLAUDE.md` | `instructions`: those of the project in the app, not the file in the container |

- `FOLDER`: 1 to 208 of `A-Z a-z 0-9 -`. It is taken as it is on the desktop and never worked out from a path: Claude Code
  cuts long ones and adds a suffix.
- `UUID`: in small letters. `ID` of an agent: 1 to 100 of `A-Z a-z 0-9 _ -`.
- `RESULT`: 1 to 200 of `A-Z a-z 0-9 _ . -`, the first being a letter, a digit or `_`.
- `NAME`: 1 to 200 bytes of UTF-8. Not beginning with `.`, `-` or a space, not ending with a space, without `/`, `\` and
  characters of the Unicode categories Cc, Cf, Cs, Co, Zl and Zp. This leaves out `.git`, `.env` and everything hidden.
- A path has at most 1,000 bytes. None may be there twice in a move, or be a file here and a folder there.

The work of subagents and the long outputs can be left out. The conversation goes on without them; an old helper cannot
be continued then, and long outputs cannot be read again. Without its `UUID.jsonl` nothing of a conversation is placed.
A conversation that is still being written goes up to its last whole line, and no further than what was announced.

### Limits

| | |
|---|---|
| Files in a move | 200,000 |
| Files in a bundle | 20,000 |
| Bundles in a move | 4,096 |
| A file | 8,589,934,591 bytes, the most that `ustar` can say |
| A list | 64 MiB |
| A piece | 1,048,576 bytes; the service takes 512 KiB |

Files and bytes of all bundles together may not be more than the plan announced. Fewer are fine.

The samples are in `web/moves/samples`: `good-1.tar.gz` and `good-2.tar.gz` are one move, and each in `hostile` has to be
refused. `web/moves/tests/archives.py` makes them.

## Calling the program

As the user `claude` (never as root), with the Python of the system, 3.9 or later. Nothing has to be installed: its text
goes in the variable `MOVE`, and Python's `-c` gets this:

```python
import os; exec(compile(os.environ.pop("MOVE"), "triple-c-move", "exec"))
```

So the command is `/usr/bin/python3 -I -c THAT VERB ARGUMENTS…`. It reads nothing from its input, and takes its
arguments apart itself: they need no shell.

**Answer:** one line of JSON in ASCII, below 64 KiB, with `"ok": true` or `"ok": false` and `"error"`. Nothing on the
error output. No answer has a name or a text from a bundle in it, except for `state MOVE items`, whose names fit the
patterns above and whose texts are without control characters. They are still a stranger's texts: show them as text.

**Exit code:** 0 it is so, 1 it is not (see `error`), 2 it was called wrongly. With anything else, or without an answer,
it was ended from outside: call the same again.

**Every call can be repeated**, also after it was killed or the power failed at any point, and says or does the same.

| Call | What it does | How long |
|---|---|---|
| `state` | Which moves there are, and what the system has already. Removes what nobody came back for | moments |
| `begin MOVE PLAN` | Opens a move | moments |
| `state MOVE` | How far it is. It also answers while another call works | moments |
| `state MOVE BUNDLE SHA256` | The same, and how much of this bundle is here | moments |
| `state MOVE items FROM` | What became of each thing, from the one with the number `FROM`, at first 0 | moments |
| `unpack MOVE BUNDLE SIZE SHA256` | Checks a bundle that has come whole, and unpacks it beside its place | **minutes** |
| `place MOVE BUNDLES` | Puts everything into its place, if there are this many bundles | **minutes** |
| `cancel MOVE` | Ends it and removes what came, before anything was placed | up to 10 s, and removing |
| `take-back MOVE` | Removes again what has not been changed since | **minutes** |

A command of the service has a minute. So `unpack`, `place` and `take-back` are started detached (`POST
/v1/exec/detached`), where nobody reads their answer, and `state MOVE` is asked every second or two: `working` says
whether somebody works, and what went wrong is in `failed` until one of them is started again. **If neither `working` nor `failed` is there
and the step is not done, it was killed: start it again.** Directly after the start `working` may not be true yet.

### Pieces

After `begin` there is the folder `/home/claude/.claude/.triple-c-moves/MOVE/pieces`. The service puts each piece there as
a file (`PUT /v1/files`, owner 1000:1000, mode 600) called

    BUNDLE.SHA256.OFFSET.LENGTH

with the SHA-256 of the whole bundle, and offset and length of the piece in bytes, all numbers without zeros in front.
The service checks the SHA-256 of the piece itself before. A file that is shorter than its name says was cut off and does
not count. The same piece can come twice, and pieces may overlap, so the app can go on with smaller ones.

`state MOVE BUNDLE SHA256` has `received`: how many bytes are here from the beginning without a gap. The next piece has
this offset. Of a bundle that is unpacked nothing is here any more: ask `unpacked` first. If the app has made a bundle anew, it is another one with another SHA-256; this call then removes the pieces
of the first. The program does not limit what lies in `pieces`: that nobody sends more than a bundle is up to the service.

### `begin`

`PLAN` is one JSON object with exactly these keys, at most 4,096 characters:

| Key | |
|---|---|
| `format` | 1. The answer to `state` has the known ones in `formats` |
| `from` | `desktop`. `web` is kept free for the way back |
| `project` | name of the project, at most 200 characters. Of it only `a-z 0-9 -` are used, for names beside |
| `files`, `bytes` | the most that will come in all bundles |
| `memory` | `beside`: if the system has a memory in the same folder, put this one beside. `leave`: leave it out |

It needs room for the files and 10% more, one bundle, 4 KiB for each file, and 256 MiB that stay free. One move at a time
can be open in a system.

### What is in an answer

`state`: `version` (1), `formats`, `free` (bytes), `conversations` (how many the system has), `memory` (whether it has any)
and `moves`, a list of `{"move", "state"}`.

`state MOVE`, and all calls that change something:

| Key | |
|---|---|
| `move`, `files`, `bytes`, `memory` | as in the plan |
| `state` | `sending`, `placing`, `done`, `cancelled`, `taking-back` or `taken-back` |
| `unpacked` | `bundles`, `files`, `bytes` that are here, checked |
| `failed` | null, or the last failure: `verb`, `error`, `bundle` with `unpack`, and often `why` |
| `free` | bytes |
| `counts` | from `done` on: for each kind, how many `placed`, `same`, `kept`, `failed` |
| `placed` | from `done` on: `files`, `bytes` |
| `back` | from `taken-back` on: files `removed`, and things that `stayed` |
| `working` | only `state`: whether a call is at work in this system, for any move |

`state MOVE items FROM`: `items`, and `next`, the number to go on with, or null. Items come while it is placed. Each has

| Key | |
|---|---|
| `kind`, `name` | the name is the path; without `.jsonl` for a conversation, the folder for a memory or a skill |
| `status` | `placed`; `same`: was there already; `kept`: the system's own stays; `failed` |
| `why` | `other` (there is another one), `left-out` (`memory` is `leave`), `in-the-way` (a link or a file where a folder has to be), `no-conversation`, `damaged`, or the name of an error of the system |
| `files`, `bytes` | that belong to it |
| `to` | where it went, if beside |
| `about` | of a placed conversation: `cwd` where it goes on, `title`, `last` (its last time), and `scripted`: made by `claude -p`, as scheduled tasks are. Claude Code does not list those. The first three can be null |
| `back` | after `take-back`: `removed` or `stayed` |

### Errors

| `error` | What it means | What to do |
|---|---|---|
| `usage` | called wrongly | a mistake in the service |
| `old-python`, `wrong-user` | see above | the same |
| `other-format` | this program does not know the format; `formats` | the service or the app is too old |
| `no-move` | there is none with this ID | |
| `other-move` | another one is open; `move` | continue or cancel that one |
| `wrong-state` | not now; `state` | ask for the state |
| `busy` | another call works, for more than 10 s | later again |
| `cancelled` | `cancel` was called meanwhile | call `cancel` again, which ends it |
| `no-room` | `needed` and `free` where they are known | make room, then the same again. Nothing has to be sent again |
| `incomplete` | pieces or bundles are missing; `received` | send the rest |
| `damaged` | the bundle has another SHA-256. Its pieces are gone | send it again |
| `refused` | not as described here; `why` in words. Its pieces are gone | a mistake in the app, or an attack. Cancel |
| `too-much` | more than announced. Its pieces are gone | the same |
| `failed` | something else; `why` | once again, then look into it |

`cancel` that finds `unpack` at work tells it to stop, and answers `busy` if that takes longer than 10 seconds.

## What the program does

**Nothing outside of `.triple-c-moves` changes before `place`.** Unpacked files lie there under their numbers. No name
from a list touches the disk earlier.

**Placing:** first all lists are compared with each other, then the state becomes `placing`, and from there it can only go
on. Each file is checked once more and then gets its place by a hard link, which fails if there is anything. Folders are
opened one from another without following links. Of what belongs together, the file by which Claude Code finds it comes
last. Files belong to `claude` with the mode 600, or 700 if they can be run; folders have 700.

**What is there stays:**

| There already | What happens |
|---|---|
| The same conversation | `same`. If its subagents or long outputs are missing here, they are added |
| Another state of it | `kept`, with everything that belongs to it |
| A memory in the same folder | `same` if it has the same files. Otherwise beside, in `memory/from-PROJECT/` (or `-2`, `-3` …), with one line at the end of `MEMORY.md`, or `left-out` |
| A skill, agent, command or plan of this name | `same` or `kept`, a skill as a whole |
| Instructions | Always beside, as `CLAUDE.from-PROJECT.md`. Claude does not read that by itself |

The line in `MEMORY.md` is the only change to a file that was there:

    - [Memory of PROJECT](from-PROJECT/MEMORY.md): copied from Triple-C on a computer

**File times:** Claude Code removes conversations and plans whose *file* was not changed for 30 days, seconds after it
starts to work. So a time of the last 7 days stays as it was, and older ones come into the hour before that, in their
order. If somebody has set `cleanupPeriodDays` in the system to 7 or less, old ones are still removed. Show `last`, not
the time of the file.

**Taking back** removes, of what this move has placed, only what is unchanged as a whole: a conversation with its
subagents, a skill, a memory. If one file of it differs, or one was added, all of it stays. Claude Code changes a
conversation already when it is opened. One also stays if a conversation that was written to since names its ID: with
another account Claude Code goes on in a copy, which still reads the long outputs of the first.

**Cleaning up**, at each `state` without a move and each `begin`: a move that was sending, and has had no sign for 7 days,
is cancelled. 30 days after a move has ended, its record goes too, and then it cannot be taken back.
