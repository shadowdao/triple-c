# Copy to Triple-C Web: format 2, with the files of the project

Date: 2026-12-29
Status: version 2. The program and the service know it. The service offers it to nobody yet, see
[Whether a service offers it](#whether-a-service-offers-it).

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
| `files`, `bytes` | the most that will come in all bundles, of everything. **Every line of a list but the first counts as a file**: links, repositories and `gone` too. What is sent twice counts twice, and so do the lines at the end if they are said again; leave some room for the second look |
| `workspace_files`, `workspace_bytes` | how much of that belongs to `/workspace`. All lines that are no files belong there |
| `largest` | the most bytes that one bundle will have, packed |

**Room.** For `/workspace`: `workspace_bytes` and 10 % more, `largest`, 4 KiB for each file, and 256 MiB that stay free. For
the home folder: the same for the rest, without `largest`. If both are on one disk, the two are added, with the 256 MiB
only once. `no-room` has `disk`: `home` or `workspace`. Before it places, the program asks once more for 4 KiB for each folder
and link; the move is still `sending` then, and can go on.

**`too-much`** is the answer to a bundle that goes over one of the four numbers, as soon as its first line says so.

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
| `branches_sha256`, `stashes_sha256` | which ones, as a sum. See "The check" |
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
- **No loose file is called `HEAD` or `commondir`**, in any case of letters: with others that somebody has there, it would make
  `/workspace` a repository, and git would read its config in every folder below.
- All folders together, those inside of folders too, are at most 400,000, and their paths 64 MiB.

### Links

**All links come but those that are refused**: a link that leads out of its folder at any point of its way, also over another
one and also if it comes back. A link that leads to nothing or in a circle does come. Often it leads into a folder that git
ignores, such as `latest -> build/out`; without it git would call it removed. It leads to nothing in the system too, until somebody
makes what it names.

For the app this means:

- A link that is refused is left out by the app and named. If git tracks it, it counts in `changed`.
- An absolute link that stays inside of its folder is turned into a relative one. For git its content is then another one: if
  git tracks it, it counts in `changed`, once, and it is named.
- `links` of the folder counts what is sent, and each is a line that counts in `files` and `workspace_files` of the plan.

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

**`refs/replace/…` does not come**, also not in `packed-refs`. Git would show other content for a commit that has the right number. As
a file it is refused. If `packed-refs` has one, the program lets the folder come without its history, with `why` `replace`. So the app
takes these lines out of `packed-refs` before it sends it, and names them.

**A branch, tag or remote branch whose name does not fit** (git allows `fix/-x`, for example) is left out alone, and named: its file, its log,
its line in `packed-refs`, and what it `follows`. The history of all others comes. `branches` and `branches_sha256` are then those of what
the call prints **without the lines of the branches that were left out**. If it is the current branch, the history stays.

Whoever takes a line out of `packed-refs` also takes the one behind it that begins with `^`, if there is one. All else stays as it is.

The program looks into none of these files but `packed-refs`, only git does. **`logs` can hold an address with a password**, which an older git wrote there when
it cloned. **The search for keys is a help and no promise**: it knows the names and forms of many, and nobody knows all. The
app does not say that there are none, only that it found none. In a history it looks at names alone: not at a key in an older version of a harmless
file, nor at objects that nothing points to any more, such as a dropped stash. A page has to say both. **The app asks about a history unless it knows that
it is clean**: also if the search did not come to its end, commits are hidden (`info/grafts`, `shallow`), the index of a worktree was not read, or a file that git has was not looked at. The app searches the logs and leaves such a log out; if it is that of the stashes, the history stays too.

**Everything else stays**, also what git makes again by itself: `commit-graph`, `multi-pack-index`, bitmaps, `.rev`, `.keep`,
`ORIG_HEAD`, `FETCH_HEAD`. A repository cannot come with its history, and its files are offered alone, if

- a merge, rebase, cherry-pick, revert or bisect is under way
- its objects are borrowed from another one (`objects/info/alternates`), or fetched when needed (`.promisor`)
- its branches are in another form (`reftable`)
- it is a worktree whose repository does not come, or one of a submodule
- it is a submodule in another folder than its `.git`
- the folders would need each other in a circle: a worktree in A of a repository in B, and one in B of one in A
- something that it needs is over 8 GiB, has a path that is too long, or may not be read
- the name of a branch or tag is no UTF-8
- its index is in two files (`sharedindex.…`, `git update-index --split-index`). Such a repository could come, but git renews the
  time of the second file whenever it only reads it, and the app changes nothing in a container. So it does not ask git there

**Whatever does not come is said, with its reason and its folder.** Besides what has a line, a key or an obstacle of its own, that is: a
submodule without a folder, whose commits are still in `.git/modules`; a worktree outside of the project or gone, whose index and
detached commits have no name there; other things in a `.git`, such as `annex`; empty folders; and links that become
relative ones. That a repository is with a remote as a whole, so that to clone it is quicker, is only said if all refs were compared with a
remote that comes, and git was told of no file not to look at it.

A folder without a line `repository` is placed as files, and nothing is checked in it. A move has at most 1,000 folders and
1,000 repositories.

### Config

**No config comes.** The program writes it from the values above, and nothing else is in it: `repositoryformatversion`, `bare`,
`logallrefupdates`, `filemode`, `ignorecase`, `autocrlf`, `objectformat`, `worktree` of a submodule, remotes, what branches
follow, and submodules. It writes the ties too: `.git` of a submodule or worktree, `commondir` and `gitdir`.

`filemode`, `ignorecase` and `autocrlf` are **the values that are in effect**, as `git config --get` says them in the repository
with the person's own settings, not only those of its config: with `autocrlf` in `~/.gitconfig` alone, every file with such
line ends would else be changed in the system. The numbers of "The check" are asked with these values too: `-c core.autocrlf=…`.
A config can say the same in other words (`1`, `yes`, `True`). **Only `true`, `false`, `input` and null may come:** the app sends `input` if the
value is that, in any case of letters, null if there is none, and else what `git config --type=bool --get core.autocrlf` prints.
`filemode` and `ignorecase` are asked with `--type=bool` too.

**What is lost of a config has to be named by the app, before sending**, if it is there:

| In the config | What it means in the system |
|---|---|
| `user.name`, `user.email`, `user.signingkey` | commits get the author of the system |
| `core.symlinks`, `core.eol`, `core.precomposeunicode` | git goes by what is usual in Linux |
| `core.sparseCheckout`, and `info/sparse-checkout` | the files are the same, but git no longer knows that the others are left out on purpose: the next checkout can bring them |
| `extensions.worktreeConfig`, and `config.worktree` | settings of one worktree alone are gone |
| `locked` of a worktree | `git worktree prune` may remove it if its folder is gone |
| hooks, `filter`, `alias`, `include`, `credential`, `url.….insteadOf` and anything else | not there |

**Addresses** have 1 to 1,000 printable ASCII characters, without spaces, quotes, `` ` ``, `<`, `>`, `\`, `?`, `#`, and `%` with `00`, `0a` or `0d`. They are

- `https://HOST/…` or `http://HOST/…`, or `git://HOST/…`, without a user or a password
- `ssh://USER@HOST/…` or `USER@HOST:PATH`, where a user may stand but no password. The path does not begin with `-`. That
  of `HOST:PATH` does not begin with `:` or `//` either, and has no `@`

`HOST` begins with a letter, a digit or `[`, and may have a port. All else stays, named: paths on the computer, and `ext::` and
its like, which are programs. **One address that is not so is enough for the whole bundle to be refused**, so the app checks
each of them by these rules and leaves out and names what does not fit. The user of `ssh` is needed (`git@…`) and is no secret; that of `https` is often a token.

A rule in `fetch` is `refs/…` or `refs/…:refs/…`, with or without `+` before it, whose parts are as above or `*`. The right side never begins
with `refs/replace` or `refs/*`: what is fetched there would stand in the place of other commits. The app leaves such a rule out and
names it, and the list may be empty.

## The order of reading

A repository changes while it is read: somebody commits, or git packs its objects anew. What is sent must fit together all the
same. For each repository the app does this:

1. **`HEAD`, `packed-refs`, `refs`, `logs` and `index` first, then the objects**, and the other files last. Git writes
   an object before anything names it. So whatever the refs and the index name is there when the objects are read.
2. At the end it **looks again** at everything that it sent, by size, time and number of the file, and at what is new. In
   this second look the order is the same. What is different comes again in a further bundle; what is not there any more is `gone`.
   **Not known is not gone**: files in a folder that could not be listed stay as they were sent, and the app names the folder. Only
   a history does not stay so, since the check needs what git says of it here.
3. **A repack** (a pack that was read is gone) means that the repository begins anew from step 1: a new pack comes whole, the
   old one is `gone`.
4. **The numbers for the line `repository` are asked in the second look**, after the refs and the index were read for the last
   time, and then those are looked at once more. If they are another time different, steps 2 to 4 are done again, at most three
   times. After that the app says that somebody is working in there, and offers the files alone.

If a repository is torn all the same, the check finds it: the folder goes beside, named.

## The check

Before a folder gets its place, git looks at each of its repositories. **The app finds the numbers with the same calls**,
and says what they will be in the system:

```sh
git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.excludesFile=/dev/null -c core.attributesFile=/dev/null \
    -c core.untrackedCache=false status --porcelain=v1 -z --untracked-files=all --no-renames --ignore-submodules=all
```

with the environment `GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1 GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1
GIT_NO_REPLACE_OBJECTS=1`. Without the last one, the numbers of a repository with `refs/replace` would be those of other commits, and differ.

- `new`: lines that begin with `??`, less the files that are left out. A repository in it is one line if it comes with its
  `.git`; otherwise each of its files is one.
- `changed`: all other lines, and one for each file that git tracks and that is left out, if it has none yet. Not counted
  are files with an attribute `filter` (`git check-attr filter`), such as those of LFS: the system has no such program, and
  git would call all of them changed.
- `head`: `git rev-parse --verify HEAD^{commit}`. `branch`: `git symbolic-ref --short HEAD`.
- `branches`: lines of `git for-each-ref '--format=%(objectname) %(refname)' refs/heads`. `stashes`: lines of
  `git stash list --format=%H`. Without `refs/stash` that is nothing, 0 lines.
- `branches_sha256`, `stashes_sha256`: the SHA-256, as 64 small digits, **of exactly what these two calls print**, with the end of each
  line. For no lines it is that of nothing (`e3b0c442…b855`). So the end page may say "the same branches and stashes", and not only
  "as many".
- `git fsck --connectivity-only` has to be good, for `own` and `module`.

If something differs, the folder is placed all the same, but as `NAME-desktop`, and `differs` says what it is.

**What it does not say:** that every object has the content that its number stands for. `fsck --connectivity-only` looks whether
everything is there, not whether it is right, and `head` is no proof of content. The files themselves were compared byte by
byte with what was sent. Do not write "the history was checked"; "the history is complete" is true.

### When the history does not come

Before any of this, and before a folder gets its name, git reads out **the index of every repository whose `.git` is in the
folder**, also of worktrees that lie in other folders. Git looks at a name when it adds it to an index, and not when it reads the
file: an entry `.git/hooks/post-checkout` would be written, and run, by the next `git checkout -- .`, and one that begins with
`../` outside of the folder. Refused are paths that are absolute, or have an empty part, `.`, `..`, or a form of `.git`; a link that
is called like `.gitmodules`; and entries that are no file, link or submodule. (The trees of commits need no such look: the ordinary
commands of git refuse such paths themselves when they check them out, merge, or put them into an index. That was tried with each of
them. Somebody who takes a patch out of a foreign commit and gives it to `git apply --unsafe-paths` or to `patch` is not protected.)

If there is one, or git cannot read an index, or there is no git, **the files of the folder come without any `.git`**, also without that
of its submodules, as `NAME-desktop` with `why` `differs`. `history` says so: `{"repository", "why"}`, the first repository for
which it is so and one of these words. The worktrees of its repositories in other folders come in the same way.

| `why` in `history` | |
|---|---|
| `index` | there is a path in it that git would never have written there |
| `replace` | its `packed-refs` has a `refs/replace/…` |
| `git` | there is no git, or it cannot read the index |
| `memory` | git needed more than there is for it |
| `time` | git needed more than 30 minutes for this one alone |
| `no-repository` | it is a worktree, and the history of its repository did not come |

**Memory and time.** Each git may take 2 GiB of memory. All that git is asked in one call of `place` or `take-back` has 30
minutes together; what the program does itself does not count. Nothing is ever called good that git did not look at.

**If the time runs out in `place`, the call ends without deciding anything**: `failed` with `error` `failed` and `why` `time`, and the state
stays `placing`. What git said of each repository until then is noted, so the next call goes on behind it, with fresh time.
Only a repository that uses up a whole call alone is given up, and named: its folder comes without history (`why` `time`), or, if its index was
read and the rest took too long, with its history as `NAME-desktop` and `time` in `differs`.

**What the service does then:** it calls `place` again, at once and without asking anybody. `steps` has grown after each such call, so it is
no "call without progress". (A program that says `time` without more `steps` is called three times more,
as with any other end.) People see that it is still at work, and not an error. A move with
many large repositories can take hours in this way. After 200 calls in all it is an error like any other, see "What the service does by
itself": with half an hour of git in each of them, that is more than four days.

In `take-back` nothing is lost if the time runs out: what could not be looked at stays, `unsure`, and another call looks again.

**Not found by the check:** a folder in `.git/refs` that is itself made like a repository, `refs/x/HEAD`, `refs/x/config` and so on. These are
allowed names of refs. `fsck` is in `differs` then, and only a git that is called in that very folder would follow its config. Nobody
works there, so this stays as it is.

## What the program does

**Where things wait.** Pieces, and files of the project, wait in `/workspace/.triple-c-moves/MOVE`, since nothing can be
renamed from the home folder to there. **The service puts the pieces of a move of format 2 into
`/workspace/.triple-c-moves/MOVE/pieces`.** Files for `~/.claude`, the lists and the state are where they are in format 1.

**`place`** compares all lists first. If something is wrong, it is `refused`, nothing was placed, and only `cancel` is left.
Then come the things for `~/.claude`, as in format 1, then loose files, and then the folders, one after another. A
repository comes before its worktrees in other folders. For each folder:

1. Each file is checked once more and moved from its number to its path in a tree beside, below
   `.triple-c-moves`. Folders are opened one from another, without following links.
2. Links are made, after all files, so that nothing is written over one.
3. Config and ties are written, and git looks. **For each submodule in the index that is not there, its empty folder is made.** No
   empty folder comes, and without this one git would call the submodule removed, and `git commit -a` would do it.
4. The tree gets its name with one `rename`. This takes the place of nothing or of an empty folder, and fails if there is
   anything else.

At the end of every call the ties between worktrees and repositories are compared with what is on the disk, for all folders: a
worktree can have got another name after its repository had its place, and a program that was killed in between has not told it. A
tie that is wrong and still as the program wrote it is written anew. If somebody else changed it, it stays, and `differs` has
`tie`.

So there is never a part of a folder. Files have the mode 644, or 755 if they can be run, 600 or 700 if they are `private`;
folders have 755. Files keep their time, but not one in the future.

**If the name is taken**, the folder goes beside as `NAME-desktop`, then `NAME-desktop-2` and so on up to 99. Nobody is
asked then: the app has asked before sending. A loose file whose name is taken stays out: `same` or `kept`.

**`/workspace` never becomes a repository.** If somebody has a `HEAD` there, then no name that git would read beside it is given:
`objects`, `refs`, `config`, `config.worktree`, `hooks`, `info`, `modules`, `worktrees`, `packed-refs`, `shallow`, `index` and `logs`. A
folder that is called so goes beside, and `look` says so before; a loose file is `kept` with `why` `repository`.

**How long, and what is progress.** `place` can be called again after any end. What has its place is not done again; a folder that
was cut off is checked from its beginning. `steps` in the answer to `state` grows with everything that is done, while `place` or
`take-back` is still at work too. A `take-back` that comes to its end adds one even if there was nothing left to do, so
that its answer can be told from that of the time before. **A call without progress is one after which `steps` is as before**, and only those count for "not
more than three times" of format 1. One repository can take as long as git needs for it, at most the 30 minutes, without a new step.

**The way out of `placing`**, if `place` was called three times without progress:

1. `cancel` is `wrong-state` here. Call **`take-back`**. It removes what was placed, and all that waits. Then it has ended.
2. If that fails three times without progress, call **`cancel`**, which is allowed from `taking-back` on.

Only one thing stops both: a link in place of `/workspace/.triple-c-moves` or of a folder in there. Then `place` and `take-back` say `failed`
with `why` `our own folder is a link`, and no other move can begin. The program does not touch it, since it is not ours. Only somebody
who works in the system can have made it. Say so, with the path; when it is removed, the same call works.

### Taking back

**`take-back` may refuse, but it never loses anything.** For each folder, together with those that are tied to it by a worktree
(**they go together or stay together**):

1. Whoever has moved or removed it, keeps it so: `gone`. It is not counted, as removed or as stayed.
2. Is a process at work in it, with its current folder, an open file, or a file in its memory? Then it stays: `in-use`. The program sees only
   the processes that it may ask, those of its own user.
3. Is everything as it was placed? Any file or folder that was added, changed or removed keeps all of it, also another right
   (any of the mode), and what git adds by itself, such as `FETCH_HEAD`: `changed`. Only `index` may be another
   file, because `git status` writes it anew, but git has to read the same in it.
4. Does another repository in `/workspace` or in the home folder read in it: `objects/info/alternates` (`git clone -s`), or a `.git` or `objects`
   that leads there? Then it stays: `borrowed`. This look is done once in a call, for all folders, and has one minute; if that is not
   enough, or git cannot say what is in an index, it stays too: `unsure`. A repository elsewhere, such as on another disk, or one that
   is cloned after the look, is not found.
5. It is moved away with one `rename`, and 2 and 3 are looked at again. If somebody came at that moment, it goes back.
6. Then it is removed **one thing after another, and only what the program placed and what is still that at this moment**:
   each one is taken out of its place first, compared, and only then removed. A folder is only removed when it is empty. **What is
   left goes back to a visible place** in `/workspace`: `back` is `stayed`, `back_why` `left`, `left` says how many files, and `to` has the name if it
   is another one.

Loose files are looked at in the same way, without 4.

The words of `back_why`: `in-use`, `changed`, `borrowed`, `unsure`, `left`, and `given-up` after a `cancel`.

**Called again** in the state `taken-back`, it looks again at everything in `/workspace` that stayed, also of a move that was only half
placed, and after `given-up`. What the program had removed itself before it was given up is then no change; what somebody has changed or added
since still keeps the rest. So "close the terminal and try again" works. What stayed in `~/.claude` is not looked at again, as in format 1, but after
`given-up`.

**If it fails**, the state stays `taking-back`, and no other move can begin, of either format. The folder that it was at may lie in
`/workspace/.triple-c-moves/MOVE/back/`, which nobody clears by himself. Call it again, at most three times without progress. Then call **`cancel`,
which ends it in every case** in which the home folder can still be written: everything that was moved away gets a visible place, nothing more is looked at or removed, and the
state is `taken-back`. If even that is impossible, for instance because `/workspace` cannot be written, the move
ends all the same, and `to` is where it lies, below `.triple-c-moves`, with `why` `in-the-way`; `rest` is the same for single files that could not go back into their folder. Tell people the path; it is
theirs, and stays there. With `given-up` a part of the folder may be removed already: then `left` says how many files are still there. In format 1 `cancel` is `wrong-state` here, as before.

**`cancel` waits for nobody.** While `take-back` is still at work it is `busy`, after 10 seconds. Whoever wants to end it then ends that process
first, or waits for it. It can be killed at any moment.

**If our own record is damaged**, by a disk or by somebody, nothing of it is guessed and nobody is blocked. Each line of `folders`, each list of a
folder and `state.json` have a sum, so a wrong one is noticed.

- A folder whose list is damaged is `unsure` and stays. If some of it was removed already, the rest comes back, and a file that was out
  of its place gets the name `left-over-NUMBER` in that folder.
- What lies in our own folder, and nobody knows any more whose it is, goes together into **`/workspace/left-over`** (or `left-over-2` and so
  on). It is an item of its own: `kind` `folder`, `status` `failed`, `why` `unknown`, `back` `stayed`, `left`. Tell people its name.
  If something could not come out, `rest` says where it lies and `left` counts it too. The next `take-back`, `cancel` or `begin` tries that again.
- A damaged `state.json` counts as no move, as in format 1. If something had been moved away, the next `begin`, `cancel` or `state` without a
  move brings it back, and the move is there again as `taken-back`, with its items. What was not moved away stays where it is and
  cannot be taken back.

**Older programs.** A program that knows format 1 only leaves such a move alone, but can cancel it while it is `sending`, or do that
after seven silent days. It answers `other-format` otherwise. To a plan of format 2 it says `usage` if a key is one that it does
not know, as it looks at the keys first; so ask `formats` in `state`, and do not try.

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
those with `counts` also count the kinds `folder` and `file`. From `placing` on they have `steps`, see "How long, and what is progress".

Items come as in format 1, first those of `~/.claude`. Those of the project have

| Key | |
|---|---|
| `kind` | `folder`, or `file` for a loose one |
| `name` | its name |
| `status` | `placed`, `same`, `kept`, `failed`; a folder is never `same` or `kept` |
| `files`, `bytes` | of a folder without links |
| `to` | the name that it got, if it is another one |
| `why` | with `to`: `taken`, or `differs`. With `kept`: `other`, or `repository`. With `failed`: `damaged`, `in-the-way` (no name was free), `no-repository` (that of its worktree failed), `lost` (it waited in `.triple-c-moves`, and somebody cleared that away), `unknown` (our record of it is damaged; it may have its place already), or the name of an error of the system |
| `links` | how many were made |
| `repositories` | how many are in it |
| `git` | of the repository that is the folder itself, if there is one: what git found, `head`, `branch`, `branches`, `stashes`, `changed`, `new` |
| `filtered` | how many changed files were not counted because of a `filter`. If there are any, say that LFS is not installed |
| `differs` | of at most 5 repositories: `{"repository", "what"}`, with the words `head`, `branch`, `branches`, `stashes`, `changed`, `new`, `fsck`, `tie`, or why it could not look: `git`, `memory`, `time` |
| `differs_more` | in how many more repositories something differs, if there are any. They are not named, but have to be said |
| `history` | the files came, but no `.git`, and why. See "When the history does not come" |
| `runs` | what can run something by itself, see below |
| `back`, `back_why`, `left`, `rest` | after `take-back`: `removed`, `stayed` or `gone`, see "Taking back" |

**`runs`** has these words. The app shows the files by name and gets a yes for them **before anything is sent**. It has to find the
same ones, so this is the definition, for both:

- What counts is the folder **as it will be, with links followed**. `PATH` is there if a file or link has it. If a link leads to a
  folder, at once or over others, then `settings.json`, `settings.local.json` and `tasks.json` of that folder are there under
  the name of the link too: with `.claude -> cfg` and `cfg/settings.json` there is a `.claude/settings.json`.
- **A repository is every folder that has something called `HEAD`, and something called `commondir`, or both `objects` and `refs`.** It does
  not matter whether these are files, folders or links, or where they lead. Not counted is what is in a `.git` of a
  repository that comes as one. This is more than git takes for one, never less.
- `git clone --bare` puts all refs into `packed-refs` and leaves `refs` empty, so that it does not come. **If a folder outside of a `.git` has
  `HEAD`, `packed-refs` and `objects`, and no `refs`, the program makes `refs`**, and for `runs` it is there.

| Word | |
|---|---|
| `claude-settings` | `.claude/settings.json` or `.claude/settings.local.json`, in any folder |
| `mcp` | `.mcp.json` |
| `vscode-tasks` | `.vscode/tasks.json` |
| `envrc` | `.envrc` |
| `mise` | `mise.toml` or `.mise.toml` |
| `code-workspace` | a file whose name ends in `.code-workspace`: VS Code takes tasks and settings from it |
| `bare-repository` | a repository as said above. Git takes it for a repository if it is called in there, with all that its config says |
| `claude-skill` | in a folder `skills` of a folder `.claude`: a file with `run`, or a `SKILL.md` (in any case of letters) in which something is found by the rules for `brings` of format 1, `unclear` too |
| `claude-agent`, `claude-command` | the same in `agents` and `commands`, for each file that ends in `.md`, in any case of letters |

A path in a `.git` never counts: there it is only a branch that is called so.

For the last three a folder is called `.claude`, or `skills` in it, also if that is the name of a link that leads to it. All that is in such
a folder counts, at any depth, and all that its links lead to, one after another. A link to a file counts under its own name, with the content
and `run` of that file.

As with `brings`, nothing there does not mean harmless: a `Makefile` or a `package.json` can run anything when it is used.

## Whether a service offers it

**It does not, until all parts are there.** `TCW_COPY_FILES=true` in the environment of the service switches it on. It is off by default,
in no guide and on no page, and is there for tests only. When the app and the page can do their part, it goes away, and every service offers
format 2.

While it is off, the service is as it was: it sends the program without its second part, so `formats` is `[1]`, a plan of format 2 and
`look` are `409` `other_format`, pieces come one after another, and no answer has a key that it did not have. A move of format 2 that has
begun is brought to its end all the same, and can be taken back. Its app is still offered both formats, and can send its plan again. One that is not in the
database (it may be older than the system) is in nobody's way either.

**An app asks `GET /api/move/system` and reads `formats`.** The version of the service says nothing. An app that knows format 1 only notices
nothing in either case: it finds the 1 in `formats`, does not look at keys that it does not know, and sends its pieces one after another.

### What the app calls

As for format 1, with the pass of the move. New or different:

| Call | |
|---|---|
| `GET /api/move/system` | also `workspace_free`, in bytes |
| `POST /api/move/look` | `{"names": [...]}`, 1 to 200 names of folders and loose files, 4,096 characters together as JSON. The answer has `places`, as in [`look`](#calling-the-program). `400` if one is no possible name. It changes nothing, and can be asked before the plan |
| `PUT /api/move/plan` | `format` 2, and `workspace_files`, `workspace_bytes` and `largest`. The project's name comes as it is. A bundle over `largest` is `413` `too_much` |
| `PUT /api/move/bundles/N/OFFSET` | also `&ahead=yes`, see below |
| `507` `no_room`, and `failure` with `no-room` | also `disk`: `home` or `workspace` |
| `GET /api/move` | also `steps`, see below |
| `POST /api/systems/ID/moves/MOVE/take-back` | for the owner on the page: allowed again as long as something has `stayed`, also if the move was only half placed |

**While it is placed.** From the moment that the system begins with `place`, nobody can cancel the move or take it back (`409` `placing`), until everything
has its place or it has failed. Mostly that is seconds. Git may need up to half an hour for each time that it is begun, and it is begun
at most 200 times, so in the worst case it is days. There is no limit for one that is at work without an end: then only a
restart of the system helps, after which it is begun again and counted. Once it has failed, the owner can have it placed again or taken back, on the
page.

Meanwhile, `steps` in `GET /api/move`, and in the list of the page, says how much the system has done: a number that grows, as long as `work` is
`place` or `take-back` and once the system has said it. Nobody knows how large it will get, so show no share of a whole, but that it goes on.
One large repository can take long without a new step. It is not there in format 1.

### Two pieces at once

The answer to announcing a bundle and to each piece has `at_once`: how many pieces may be on their way, 2, or 1 while somebody types in the
system. If the key is not there, it is 1.

- The piece behind the one that is on its way is sent with **`&ahead=yes`**. Without that, everything but the next piece is `wrong_offset`, as before.
- **`received` is always how far the bundle is there without a gap.** After the second piece it may be as before, and grows by both when the first has
  come. So the app goes on from the largest `received` that it has heard of this bundle since it announced it.
- Only one piece can wait behind a gap, and the gap is at most one piece (524,288 bytes). A second one is `wrong_offset`; the app fills the gap first.
- A piece that is there already is answered at once and not passed on.
- After a break the app announces the bundle again and goes on from `received`. What waits behind the gap is still counted. If the system
  has lost it, `unpack` ends with `incomplete`, and announcing the bundle again says what is there.
- **While two pieces are on their way, everything else has to wait:** a third is `429`, and so can be a question with a body, since a copy has room for
  1 MiB. Other questions wait until both are done.

**Two at once ends with each bundle.** Nothing of the next one is taken before this one is unpacked (`unpacked` in `GET /api/move`) and the next is
announced. So a few large bundles are faster than many small ones.

The service keeps no piece. It notes from where to where the one behind the gap goes, so a restart loses nothing.

### What it answers if it does not do it

Every answer that is no success has `error`, a sentence for people, and mostly `code`. With `Retry-After` the same may be sent again after so many seconds. These
are the codes of both formats:

| | `code` | What it means, and what the app does |
|---|---|---|
| 400 | `wrong_plan` | more files or bytes than one move can have (`most_files`, `most_bytes`), or no name of a project |
| 400 | `wrong_checksum` | the piece came damaged: send it again |
| 401 | `copy_pass_ended` | the move has ended, or was cancelled on the page |
| 409 | `other_format` | not offered, see `formats` |
| 409 | `other_plan` | the system has this move with another plan, or in another state |
| 409 | `begin_again` | the system does not know the move any more: send the plan, and everything from bundle 1 on |
| 409 | `wrong_bundle` | another one comes next, or this one was not announced. `unpacked` says how many are unpacked, `bundle` which one is announced |
| 409 | `wrong_offset` | go on at `received` |
| 409 | `incomplete` | not all of the bundle has come: go on at `received` |
| 409 | `at_work` | the system is at `work`: ask `GET /api/move` until it is done |
| 409 | `placing`, `placed` | it is too late for that: it is being placed, or is in its place |
| 409 | `not_placed` | on the page: there is nothing to place again or to take back |
| 409 | `other_copy_failed` | an earlier move cannot be brought to its end, `reason` and `why` say why. Its owner has to do something on the page. If the service does not know it, it is tried again with each plan |
| 413 | `too_much` | the bundle is larger than all that was announced can be, or than `largest`; or the piece goes over its end |
| 502 | `failed` | the program says no, `reason` and `why` say why |
| 502, 504 | `unexpected`, `no_answer` | the system answers wrongly, or not in time |
| 503 | `not_connected`, `starting`, `absent`, `shut` | the system is not there now |
| 503 | `busy`, `full` | too much is going on in the system or in the service |
| 503 | `one_at_a_time` | another request of the same copy is not answered yet |
| 503 | `other_copy` | an earlier move is brought to its end first |
| 507 | `no_room` | `needed` and `free`, in bytes, and `disk` |

`400`, `409` and `429` can also come without a code: the call itself is wrong, something was changed at the same moment (look again), or there were too many
calls.

**`failure`** in `GET /api/move` and in the list has `work` and `error`, and maybe `why`, `needed`, `free` and `disk`. `error` is a word of the program, or one of these, which
only the service says:

| `error` | |
|---|---|
| `cut-off` | it ended before its end each time: four times without progress, or 200 times in all |
| `gone` | the system knows nothing of the move any more. It is at bundle 0, and the app sends the plan again |
| `went-back` | the system has another number of bundles than before, such as after going back to a snapshot. `unpacked` is right again: the app goes on from there |
| `unexpected` | the system did not answer in a way that can be understood, four times |

### What the service does by itself

- `place` that ended because the time ran out is begun again at once, and is no failure for anybody.
- What was cut off is begun again. It counts as one of the three times only if `steps` is not larger than it ever was before.
- **Nothing is begun more than 200 times in all**, however often `steps` grows: only the system says that it got further. After that `place` has failed, and
  `take-back` goes on with `cancel`. If the owner asks for it once more, this is counted anew. So it is each hour for a copy that has ended and
  cannot come to its place, for instance because the disk is full: it is tried once an hour until it can, and the reason can be seen all the time.
- `take-back` that fails is begun again after a pause, three times. After that it calls `cancel`, also up to three times, which ends it.
- A second `take-back` counts as done when `steps` has grown since it was begun. The state is `taken-back` before too.
- What the program says of its end counts when it is not `working` any more: it removes the bundles after it has said so.
- It never calls `cancel` for a move that is `taking-back` for any other reason, for instance to make way for a new one. It calls `take-back` for
  it. Only for a move that is not in its database, whose `take-back` keeps failing, does it call `cancel` in the end.

The samples are in `web/moves/samples-2`, as in format 1. `web/moves/tests/archives_2.py` makes them.
