# Copy to Triple-C Web: format 2, with the files of the project

Date: 2026-12-29
Status: version 2. The program knows it; no service offers it yet.

Format 2 brings everything that [format 1](2026-12-28-web-move-format.md) brings, and the files of the project in
`/workspace`. This document says what is different. **All that it does not name is as in format 1**, word for word: pieces,
gzip, tar, how the program answers, that every call can be repeated, limits, and what is done with conversations, memory,
plans, skills, agents, commands and instructions.

A move without files of the project is still sent as format 1. A move keeps its format to its end.

Words used here: a **folder** is one directly in `/workspace`, such as `shop`. A **loose file** lies in `/workspace` itself.
A **repository** is anything with a `.git`, also a submodule or a worktree. Its **place** is the path of its working files
below `/workspace`, such as `shop` or `shop/vendor/lib`.

## The plan

`begin MOVE PLAN` takes these keys, all of them and no others:

| Key | |
|---|---|
| `format` | 2 |
| `from`, `project`, `memory` | as in format 1 |
| `files`, `bytes` | the most that will come in all bundles, of everything. A link counts as a file. What is sent twice counts twice, so leave some room for the second look |
| `workspace_files`, `workspace_bytes` | how much of that belongs to `/workspace` |
| `largest` | the most bytes that one bundle will have, packed |

**Room.** For `/workspace`: `workspace_bytes` and 10 % more, `largest`, 4 KiB for each file, and 256 MiB that stay free. For
the home folder: the same for the rest, without `largest`. If both are on one disk, the two are added, with the 256 MiB
only once. `no-room` has `at`: `home` or `workspace`.

## A bundle

As in format 1, with two differences: `files` may be 0, and the list has more kinds of lines.

The first line has the keys `format` (2), `move`, `bundle`, `files`, `bytes`, and `more`: how many lines follow those of
the files. First come the lines of all files, then the others, in any order. `files` and `bytes` count files only.

Which kind a line is, is said by its keys. Each has exactly those of its kind.

### Files

The line of a file has the keys of format 1 and one more:

| Key | |
|---|---|
| `private` | `true` if nobody but its owner may read it: it was so on the desktop, or it looks like a key. `ssh` takes no other keys |

A file for `~/.claude` has a path as in format 1, `private` is `false`, and `run` is only for skills. **A file of the project
has `workspace/` before its path**, which is the path below `/workspace`: `workspace/shop/src/main.rs`. There `run` is for
everything but what is in `.git`.

**A file of the project may come again** in a later bundle. The later one counts. So the app can look once more at the end
and send what was changed. For `~/.claude` a path is there once, as in format 1.

### What is said at the end

All kinds but `gone` **count only in the last bundle**, the one whose number `place` gets. They are complete there, also
if an earlier bundle had some. So the app can still add a bundle after what it took for the last, and says all of it anew.
Paths in them are below `/workspace`, without `workspace/`.

**A folder**, one for each that comes:

| Key | |
|---|---|
| `folder` | its name |
| `files`, `bytes`, `links` | how many come into it, after everything that came again or is gone. If it is not so, the move is refused |

A folder without files does not come: a list has no line for one. Git knows none either. The program makes those itself that
git needs in a `.git`.

**A link**:

| Key | |
|---|---|
| `link` | its path, in a folder |
| `to` | where it leads, as text, 1 to 1,000 bytes and never absolute. The app turns absolute ones that stay inside of the folder into relative ones |

**Gone**: a file that came in an earlier bundle and is not there any more. It counts in every bundle, for those before it.
What is not there may be named too.

| Key | |
|---|---|
| `gone` | its path |

**A repository**, one for each:

| Key | |
|---|---|
| `repository` | its place |
| `kind` | `own`: it has a folder `.git`. `module`: a submodule, whose `.git` is in the repository above. `worktree`: a further worktree of a repository |
| `of` | null for `own`, or the place of the repository that it belongs to. For a `worktree` that is always one of kind `own` |
| `name` | null for `own`, or its name below `modules/` or `worktrees/` |
| `objects` | `sha1` or `sha256` |
| `filemode`, `ignorecase` | `true` or `false`, as in its config |
| `autocrlf` | null, `true`, `false` or `input`, as text |
| `head` | the current commit, 40 or 64 digits, or null if there is none yet |
| `branch` | the current branch without `refs/heads/`, or null |
| `branches`, `stashes` | how many it has |
| `changed`, `new` | how many files git will say are changed, and new. See "The check" |

The three settings of a `worktree` and its `objects` are those of the repository it belongs to; they are not used.

**A remote**, of a repository of kind `own` or `module`:

| Key | |
|---|---|
| `remote` | its name |
| `of` | the place of the repository |
| `url` | its address |
| `push` | another address to push to, or null |
| `fetch` | a list of at most 8 rules, usually `["+refs/heads/*:refs/remotes/NAME/*"]` |

**What a branch follows**:

| Key | |
|---|---|
| `follows` | the name of the branch |
| `of` | the place of the repository |
| `remote` | the name of a remote, or `.` |
| `merge` | the branch there, beginning with `refs/` |
| `rebase` | null, `true` or `false` |

**A submodule that git knows as active**, also if it is not there:

| Key | |
|---|---|
| `module` | its name in `.gitmodules` |
| `of` | the place of the repository that has it |
| `url` | its address |

## Paths of the project

A path has at most 1,000 bytes, with `workspace/`. Each of its parts has 1 to 255 bytes of UTF-8, is not `.` or `..`, and has
no character of the categories Cc, Cs, Zl and Zp. Spaces, dots at the beginning, signs and emoji are fine. **A name can
turn the text around it (`U+202E`): show such characters escaped.**

- The first part of a path in a folder is its name, of at most 200 bytes. No name in `/workspace` may begin with
  `.triple-c`, in any case of letters, or be `lost+found`.
- **What git could take for `.git` is only `.git` itself**, and only where a repository of kind `own` is. Refused are other
  cases of the letters, `git~1` and any other number, dots, spaces or a `:` behind it, characters of the category Cf in it, and
  the same behind a `\`.
- A link is not in a `.git`, no part of it or of `to` is a form of `.git`, and it is not called `.gitmodules` or a form of that.
- Nothing is there twice, or as a file here and a folder there. Links count as files.

### In `.git`

Only this comes. `DIGITS` are 38 or 62 small hexadecimal ones behind the first two, or all 40 or 64.

| | `own`, `module` | `worktree` |
|---|---|---|
| `HEAD`, `index`, `sharedindex.DIGITS`, `logs/HEAD` | yes | yes |
| `packed-refs`, `shallow`, `info/exclude` | yes | no |
| `refs/…`, `logs/refs/…` | yes | no |
| `objects/XX/DIGITS`, `objects/pack/pack-DIGITS.pack` and `.idx` | yes | no |
| `lfs/objects/XX/XX/DIGITS` | yes | no |

`HEAD` has to be there. Each part of the name of a branch, tag, remote, submodule or worktree has 1 to 200 bytes, does not
begin with `.` or `-` or end with `.` or `.lock`, and has no `..`, `@{`, space, `~ ^ : ? * [ \` or character of the categories Cc, Cf, Cs,
Co, Zl and Zp.

What belongs to a submodule lies in `.git/modules/NAME/` of the repository `of`, and what belongs to a worktree in
`.git/worktrees/NAME/`, one below the other as git does it. So for `shop/vendor/lib` a path is
`workspace/shop/.git/modules/vendor/lib/HEAD`.

The program does not look into these files. **`logs` can hold an address with a password**, which an older git wrote there when
it cloned. The app searches them and leaves such a log out; if it is that of the stashes, the history stays too.

**Everything else stays**, also what git makes again by itself: `commit-graph`, `multi-pack-index`, bitmaps, `.rev`, `.keep`,
`ORIG_HEAD`, `FETCH_HEAD`. A repository cannot come with its history, and its files are offered alone, if

- a merge, rebase, cherry-pick, revert or bisect is under way
- its objects are borrowed from another one (`objects/info/alternates`), or fetched when needed (`.promisor`)
- its branches are in another form (`reftable`)
- it is a worktree whose repository does not come, or one of a submodule
- it is a submodule in another folder than its `.git`
- the folders would need each other in a circle: a worktree in A of a repository in B, and one in B of one in A

A folder without a line `repository` is placed as files, and nothing is checked in it. A move has at most 1,000 folders and
1,000 repositories.

### Config

**No config comes.** The program writes it from the values above, and nothing else is in it: `repositoryformatversion`, `bare`,
`logallrefupdates`, `filemode`, `ignorecase`, `autocrlf`, `objectformat`, `worktree` of a submodule, remotes, what branches
follow, and submodules. It writes the ties too: `.git` of a submodule or worktree, `commondir` and `gitdir`.

**Addresses** have 1 to 1,000 printable ASCII characters, without spaces, quotes, `\`, `?`, `#`, and `%` with `00`, `0a` or `0d`. They are

- `https://HOST/…` or `http://HOST/…`, or `git://HOST/…`, without a user or a password
- `ssh://USER@HOST/…` or `USER@HOST:PATH`, where a user may stand but no password. The path does not begin with `-`

`HOST` begins with a letter, a digit or `[`, and may have a port. All else stays, named: paths on the computer, and `ext::` and
its like, which are programs. The user of `ssh` is needed (`git@…`) and is no secret; that of `https` is often a token.

A rule in `fetch` is `refs/…` or `refs/…:refs/…`, with or without `+` before it, whose parts are as above or `*`.

## The check

Before a folder gets its place, git looks at each of its repositories. **The app finds the numbers with the same calls**,
and says what they will be in the system:

```sh
git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.excludesFile=/dev/null -c core.attributesFile=/dev/null \
    status --porcelain=v1 -z --untracked-files=all --no-renames --ignore-submodules=all
```

with the environment `GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1 GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1`.

- `new`: lines that begin with `??`, less the files that are left out. A repository in it is one line if it comes with its
  `.git`; otherwise each of its files is one.
- `changed`: all other lines, and one for each file that git tracks and that is left out, if it has none yet. Not counted
  are files with an attribute `filter` (`git check-attr filter`), such as those of LFS: the system has no such program, and
  git would call all of them changed.
- `head`: `git rev-parse --verify HEAD^{commit}`. `branch`: `git symbolic-ref --short HEAD`.
- `branches`: lines of `git for-each-ref refs/heads`. `stashes`: lines of `git stash list`.
- `git fsck --connectivity-only` has to be good, for `own` and `module`.

If something differs, or git is missing or does not come to an end within half an hour, the folder is placed all the same,
but as `NAME-desktop`, and `differs` says what it is.

## What the program does

**Where things wait.** Pieces, and files of the project, wait in `/workspace/.triple-c-moves/MOVE`, since nothing can be
renamed from the home folder to there. **The service puts the pieces of a move of format 2 into
`/workspace/.triple-c-moves/MOVE/pieces`.** Files for `~/.claude`, the lists and the state are where they are in format 1.

**`place`** compares all lists first. If something is wrong, it is `refused`, nothing was placed, and only `cancel` is left.
Then come the things for `~/.claude`, as in format 1, then loose files, and then the folders, one after another. A
repository comes before its worktrees in other folders. For each folder:

1. Each file is checked once more and moved from its number to its path in a tree beside, below
   `.triple-c-moves`. Folders are opened one from another, without following links.
2. Links are made. **One that leads out of its folder at any point of its way, also over another link, was refused
   before.** One that leads to nothing, or in a circle, is not made, and counted in `links_left`.
3. Config and ties are written, and git looks.
4. The tree gets its name with one `rename`. This takes the place of nothing or of an empty folder, and fails if there is
   anything else.

So there is never a part of a folder. Files have the mode 644, or 755 if they can be run, 600 or 700 if they are `private`;
folders have 755. Files keep their time, but not one in the future.

**If the name is taken**, the folder goes beside as `NAME-desktop`, then `NAME-desktop-2` and so on up to 99. Nobody is
asked then: the app has asked before sending. A loose file whose name is taken stays out: `same` or `kept`.

**`take-back`** removes a folder only if everything in it is as it was placed. Any file or folder that was added, changed or
removed keeps all of it, also what git adds by itself, such as `FETCH_HEAD`. Only `index` may be another file, because
`git status` writes it anew, but git has to read the same in it. **Folders that are tied by a worktree go
together or stay together.** A folder is moved away with one `rename`, looked at again, and then removed; if somebody has changed it at
that very moment, it goes back.

**Older programs.** A program that knows format 1 only leaves such a move alone, but can cancel it, or do that after seven
silent days. It answers `other-format` otherwise.

## Calling the program

It has two parts, `triple-c-move` and `triple-c-files`, because the kernel takes no text over 128 KiB in one variable.
**Without the second it is the program of format 1, and offers no other.** Each part is packed with zlib and written in
base64, in the variables `MOVE` and `MOVE_FILES`, and Python's `-c` gets this:

```python
import base64, os, zlib; exec(compile(zlib.decompress(base64.b64decode(os.environ.pop("MOVE"))), "triple-c-move", "exec"))
```

One more call:

| Call | What it does | How long |
|---|---|---|
| `look NAMES` | which names in `/workspace` are taken. `NAMES` is a JSON list of 1 to 200 names, at most 4,096 characters | moments |

Its answer has `places`, a list with one number for each name: 0 if it is free, 1 if a folder would become `NAME-desktop`, 2 for
`NAME-desktop-2` and so on, and null if there is no free one. For a loose file everything but 0 means that it is taken. It
says how it is now; `place` looks again.

### What is in an answer

`state` has `formats` `[1, 2]`, and `workspace_free`: bytes. Every answer about a move of format 2 has `workspace_free` too, and
those with `counts` also count the kinds `folder` and `file`.

Items come as in format 1, first those of `~/.claude`. Those of the project have

| Key | |
|---|---|
| `kind` | `folder`, or `file` for a loose one |
| `name` | its name |
| `status` | `placed`, `same`, `kept`, `failed`; a folder is never `same` or `kept` |
| `files`, `bytes` | of a folder without links |
| `to` | the name that it got, if it is another one |
| `why` | with `to`: `taken`, or `differs`. With `kept`: `other`. With `failed`: `damaged`, `in-the-way` (no name was free), `no-repository` (that of its worktree failed), or the name of an error of the system |
| `links`, `links_left` | how many were made, and how many not |
| `repositories` | how many are in it |
| `git` | of the repository that is the folder itself, if there is one: what git found, `head`, `branch`, `branches`, `stashes`, `changed`, `new` |
| `filtered` | how many changed files were not counted because of a `filter`. If there are any, say that LFS is not installed |
| `differs` | of at most 5 repositories: `{"repository", "what"}`, with the words `head`, `branch`, `branches`, `stashes`, `changed`, `new`, `fsck`, or `git`: it could not look |
| `runs` | what can run something by itself, see below |
| `back` | after `take-back`: `removed` or `stayed` |

**`runs`** has these words. The app shows the files by name and gets a yes for them **before anything is sent**:

| Word | |
|---|---|
| `claude-settings` | `.claude/settings.json` or `.claude/settings.local.json`, in any folder |
| `mcp` | `.mcp.json` |
| `vscode-tasks` | `.vscode/tasks.json` |
| `envrc` | `.envrc` |
| `bare-repository` | a folder with `HEAD`, `objects` and `refs` that is not a `.git`. Git takes it for a repository if it is called in there, with all that its config says |

As with `brings`, nothing there does not mean harmless: a `Makefile` or a `package.json` can run anything when it is used.

The samples are in `web/moves/samples-2`, as in format 1. `web/moves/tests/archives_2.py` makes them.
