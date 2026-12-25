# Settings for Claude Code on the web service

Status: the user approved the proposal on 2026-12-25 and asked that admins can enforce settings, as an option. Marked (mine): for them to check.

## Why

Every terminal starts plain `claude`: people repeat the same choices on each system, and an organisation cannot say how Claude may work.

## What

| Setting | Values |
|---|---|
| Permission mode | Claude Code's own modes, with "bypass" among them |
| Instructions | Text, added to what Claude is told |
| Claude Code options | The short list that the desktop app has, as far as the installed version supports it |
| Git name and e-mail | For commits |
| Time zone | An IANA name; the browser suggests its own |

- **Levels:** everybody, user, system; permission mode also for one new terminal. The narrower one wins. Instructions add up instead, from wide to narrow.
- **Enforced:** for each setting of "everybody" an admin chooses *default* or *enforced*. What is enforced is shown to users with its value, cannot be changed by them, and wins at every
  level. Enforced instructions always come first and stay. For the permission mode an admin can also set only the *most* that is allowed (mine), so that "no bypass" does not force one mode on all.
- **Bypass** is off by default. Where it is chosen, one sentence says what it means: the system holds git tokens and keys, and reaches the internet.
- A change applies to terminals that are opened after it. The page says so.

## How far enforcing goes

The service opens terminals only within the rules, and puts enforced rules where Claude Code gives them the highest rank, so that a `claude` typed in a shell follows them too.
But whoever uses a system has full rights in it, and can undo this. The admin page says so in one sentence: it keeps honest people within the rules, and does not stop somebody who wants to break them.

## It would be a failure if

- an enforced setting silently did not apply: if it cannot be put in place, the terminal does not open and says why,
- a user's own files were changed or lost,
- a setting could carry a command or an option into the start of a terminal.

## Not now

Settings for a team (the storage must allow it later), marketplace, company certificates, SSH keys.
