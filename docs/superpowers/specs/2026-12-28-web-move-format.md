# Copy to Triple-C Web: the format, and the program in the system

Date: 2026-12-28
Status: version 1. [Format 2](2026-12-29-web-move-format-2.md) brings the files of the project too; no service offers it yet.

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
  Only the file at the end of a path in a skill may be `.env.example`, `.env.sample` or `.env.template`.
- A path has at most 1,000 bytes. None may be there twice in a move, or be a file here and a folder there. Within a bundle
  this is seen while unpacking, between bundles only at `place`, and then only `cancel` is left. So what is in a bundle
  that is unpacked must not come in another one, also if the app works out its bundles anew after a restart.

The work of subagents and the long outputs can be left out. The conversation goes on without them; an old helper cannot
be continued then, and long outputs cannot be read again. Without its `UUID.jsonl` nothing of a conversation is placed.
A conversation that is still being written goes up to its last whole line, and no further than what was announced.

### What can run or allow something

Hooks, settings, MCP servers and plugins do not come as files. But **skills, agents and commands can bring the same**, and
they are taken as they are. So the app has to show each of them by name, with what it brings, and get a yes for them
**before anything is sent**. The page shows the same afterwards, from `brings` in `state MOVE items`. The app uses these
words too, and finds them by these rules (`app/src-tauri/src/move_to_web/brings.rs`):

| Word | Seen in | What it means |
|---|---|---|
| `hooks` | the head | commands that run by themselves at certain moments |
| `mcpServers` | the head | programs or addresses that are used as tools |
| `permissionMode` | the head | how much an agent may do without asking |
| `initialPrompt` | the head | what an agent does first when it is the main one. Commands in it run |
| `allowed-tools` | the head | tools that are not asked for, `Bash` for example |
| `commands` | the text of a skill or a command | ``!`…` `` or a block that begins with ```` ```! ````: runs before Claude reads the text |
| `programs` | the list | a file with `run` |
| `unclear` | the head | it may have any of these: it is not written in the plain way below, or the file is over 1 MiB or not UTF-8 |

It is read in the file itself for agents and commands, and in each `SKILL.md` of a skill, in any case of letters. First
`\r\n` becomes `\n`; nothing else is changed or left out, no mark at the beginning either.

**Commands** are looked for in the whole text, the head too, whatever stands before them.

**The head.** If the text begins exactly with the line `---`, it goes to the next line that begins with `---`, which has
to be exactly that too. If it does not begin so, but has `---` with only spaces, signs or invisible characters before it,
or if the end is missing, the whole text is searched as a head, and it is `unclear`. Any other text has no head.

**The keys** of the table count anywhere in the head, at any depth, in small or capital letters, quoted or not, with
`-`, `_` or nothing between their words, if a colon follows. This finds rather too much, such as a key in a comment.

**`unclear`.** There are too many ways to write a key for looking for each. So a head is only clear if it is written in
the few ways that nearly all are:

- No `---` in it, no control character, tab, or no-break space, and none that is invisible or ends a line for some
  (`ODD` in the program).
- Each line is empty, or one of these, with spaces before it only if it belongs to a key above it:
  - a key, a colon, and nothing or a space and a value. Without spaces before it, the key has to be known: those of
    skills, commands and agents, and `version`, `author`, `homepage`, `repository`, `title`, `category`, `tags`. Below
    another key it may be any of `A-Z a-z 0-9 _ . / -`.
  - `- ` and a value, or a key with a value
  - with spaces before it, a value alone: a text that goes on. It has no colon with a space or nothing behind it.
- A value is one of these, on its line:
  - text that does not begin with one of ``" ' [ ] { } , & * ! | > % @ ` #``, nor with `-`, `?` or `:` and then a
    space or nothing
  - all of it in `'…'`, with each `'` in it doubled, or in `"…"` with no other `\` than `\" \\ \/ \n \t \uXXXX`
  - `{}`, or `[…]` with such values and commas, without `#`, brackets or braces in them. A text may follow that begins with
    `[`, `<` or `(`, as in `argument-hint: [name] [--all]`.
  - `|` or `>`, also with `-` or `+`: then all lines further to the right than their key are text.

Of 470 different skills, agents and commands of public plugins, 14 are `unclear` by this (3 %), mostly for a key of their
own. Whoever changes the rules changes them here, in the program and in the app: `test_a_head_that_is_not_plain_is_unclear`
and its neighbours have the cases.

The keys are those of Claude Code 2.1.358 and its description of December 2026.

**`brings` is a help and no protection.** Nothing there does not mean harmless. Not seen are:

- what the text asks Claude to do, and programs that Claude is told to start: a script needs no `run` for that
- which hooks, servers and tools they are: only that there are some
- other files of a skill, also those that its text refers to
- a harmless looking agent or skill with the name of a built-in one, which takes its place
- what a known key means to a later Claude Code. One that is new to this list makes the head `unclear`
- an agent that names skills (`skills`) or tools (`tools`), and one that keeps a memory (`memory`)

Folders such as `.claude-plugin`, which would make a plugin of a skill, are refused, as is everything that begins with a dot.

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
| `take-back MOVE` | Removes again what has not been changed since, also of a move that is only half placed | **minutes** |

A command of the service has a minute. So `unpack`, `place` and `take-back` are started detached (`POST
/v1/exec/detached`), where nobody reads their answer, and `state MOVE` is asked every second or two: `working` says
whether somebody works, and what went wrong is in `failed` until one of them is started again. **If neither `working` nor `failed` is there
and the step is not done, it was killed: start it again**, but not more than three times in a row without any progress,
as a disk may be so full that not even the failure could be written. Directly after the start `working` may not be true
yet, and an older `failed` may still be there. Each has a time in `at`: one with the same `at` as before the start is the
old one.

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

`state`: `version` (1), `formats`, `free` (bytes), `conversations` (how many the system has), `memory` (whether it has any that can be read)
and `moves`, a list of `{"move", "state"}`.

`state MOVE`, and all calls that change something:

| Key | |
|---|---|
| `move`, `files`, `bytes`, `memory` | as in the plan |
| `state` | `sending`, `placing`, `done`, `cancelled`, `taking-back` or `taken-back` |
| `unpacked` | `bundles`, `files`, `bytes` that are here, checked |
| `failed` | null, or the last failure: `verb`, `error`, `at` (seconds since 1970 by the clock of the system, with a fraction), `bundle` with `unpack`, and often `why` |
| `free` | bytes |
| `counts` | from `done` on: for each kind, how many `placed`, `same`, `kept`, `failed` |
| `placed` | from `done` on: `files`, `bytes` |
| `back` | from `taken-back` on: files `removed`, and things that `stayed`. With `unknown`, the record of the move was damaged, and nobody knows of so many things whether they came with it. They are still there |
| `working` | only `state`: whether a call is at work in this system, for any move |

`state MOVE items FROM`: `items`, and `next`, the number to go on with, or null. Items come while it is placed. Each has

| Key | |
|---|---|
| `kind`, `name` | the name is the path; without `.jsonl` for a conversation, the folder for a memory or a skill |
| `status` | `placed`; `same`: was there already; `kept`: the system's own stays; `failed` |
| `why` | `other` (there is another one), `left-out` (`memory` is `leave`), `in-the-way` (a link or a file where a folder has to be), `no-conversation`, `damaged`, or the name of an error of the system |
| `files`, `bytes` | that belong to it |
| `to` | where it went, if beside |
| `pointer` | of a memory put beside: whether its line is in `MEMORY.md`. If not, because that is a link, too large, or may not be written, the notes are there, but Claude does not know of them: say so. Also false if Claude wrote its first `MEMORY.md` at that very moment; then the notes lie beside it, without a list |
| `brings` | of a placed skill, agent or command: what it can run or allow, see above. Not there if nothing was seen |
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
| A skill, agent, command or plan of this name | `same` or `kept`, a skill as a whole. Only if somebody adds files to a skill or a memory after a part of ours is in it, because placing was cut off there, both are in one folder. Nothing is overwritten then either, and `take-back` leaves what has changed |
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
another account Claude Code goes on in a copy, which still reads the long outputs of the first. The same is so if a file
with its ID lies in the folder of another project. If the copy has this ID in several projects, all of them stay. What counts as added is everything in the folder of a conversation, a skill or a
memory that this move did not put there, also what was there before; only empty folders that it made do not count.

It also works from `placing`, if that cannot come to its end. What has its place without being noted is then found by the
unpacked files: only what is still the same file on the disk (the hard link) is ours. If somebody has put another file in the place of one of
them, or changed one, all of that thing stays. If a list or an unpacked file is gone, nobody can tell where its things went:
they stay, and are counted in `unknown`. So does a conversation of which other files are known, but not the `.jsonl` itself: that
lies beside its folder, and nobody would see that it goes on.

The state is `taking-back` before anything of that is noted. From then on `place` is refused with `wrong-state`, also if
`take-back` was killed: `take-back` can only be called again.

**Pieces** go with the bundle that they belong to and those before it, never those of the next, which may be coming
already.

**After a power failure** it goes on as after a kill. What it is about to make is noted on the disk before, and what a
file system may have lost of the rest is found out again. A `state.json` of ours that is damaged counts as no move.

**On a full disk** 64 KiB that `begin` puts aside make it possible to say so, and to take a move back.

**Cleaning up**, at each `state` without a move and each `begin`: a move that was sending, and has had no sign for 7 days,
is cancelled. 30 days after a move has ended, its record goes too, and then it cannot be taken back.
