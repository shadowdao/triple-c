# Agents report in: one place for all sessions

Status: revised on 2026-12-25 after a check against the real Claude Code (2.1.346 and 2.1.358). The user approved the idea, and that managers and admins see numbers only.
The decisions marked (mine) are for them to check.

## Why

With several agents at work, a person has to open every terminal to see who is done and who waits for an answer. The time an agent waits unseen is lost.

## First version: a person's own overview

It stands above the systems on the page after signing in, with one line for each Claude terminal. Those that need somebody come first:

    Needs you   review     on notebook   asks for permission              4 min
    Failed      nightly    on build-1    usage limit reached             20 min
    Done        docs       on notebook   "All links checked, 3 fixed."    1 h
    Working     agent      on notebook                                    2 min

A press opens the terminal. The browser's tab shows how many need somebody or have something unseen. "Done" and "Failed" count as seen once the owner opens the terminal.

| State | When |
|---|---|
| Starting | Opened, and Claude Code is not listed yet. After 3 minutes: "Not started yet: open it", because its first questions are not reported |
| Working | `busy`, also while only background work goes on (mine) |
| Needs you | `waiting`, except for a dialog that the person opened |
| Done, Failed, Ready | `idle`; which of them, the last hook says. If it says nothing of an end, but there was a prompt or the service saw it at work: Done, without a message. Ready: nothing speaks for work, or it was interrupted |
| Ended | tmux says clearly that the terminal is gone, or its Claude is. A tmux that is slow or fails is a look without an answer |
| Unknown | Three looks in a row had no answer, or Claude Code does not tell |
| Not connected | The system is off or out of reach |

## How it works

1. **The state comes from `claude agents --json`,** which Claude Code offers for this. Hooks alone are wrong: when a subagent asks for permission, the main turn's end arrives milliseconds later
   and would hide the question behind "Done", and nothing is reported when a question was answered.
2. **Hooks add only** the reason of a failure (its kind, never the server's text) and the beginning of the last message. The command stands in the settings that the service passes, holds the terminal's
   ID, writes one small file in the system's memory, prints nothing, always ends well, and has 2 seconds.
3. **One function builds the one `--settings`** from settings and hooks: given twice, the last replaces the first without a word.
4. **The service looks at intervals (mine):** every 10 seconds while the owner has a page open, otherwise every 30; spread out, at most 8 looks at once and one for each system. A look has 6 seconds inside the system
   and 8 in all. Looks do not count as activity. Pages read what the service knows and never cause a look.
5. **All of it stays in the service's memory.** No word of an agent is in the database, a backup or a log. After a restart it is read again. A message goes when its terminal or system does,
   or after 24 hours without contact.

### Whose turn it is

An owner is "quick" once a look at a system of theirs took at most 2 seconds, and until one takes longer. After that they are not for 10 minutes.

- Of the 8 places, owners who are not quick, or of whom nothing is known yet, get 3 at most, and each of them 1. Quick owners get all others, and each of them 2.
- Among those who wait, the owner whose last turn is longest ago comes first, however many systems anybody has.
- A system that took longer than 2 seconds is left alone for ten times as long as it took, beside the usual pause, up to 2 minutes. One that does not answer is asked at half the rate each time.

So for a quick owner, at least 5 places are free of whatever slow owners do, and at least 3 of those whatever one owner does who was quick until now. That one can take 2 places for 8 seconds, once in 10
minutes. What remains: several owners who turn slow at the same moment can take all places for 8 seconds each time, and more than about 400 systems with open pages, at 0.2 seconds a look, are asked less often than
every 10 seconds, all owners alike. `reports/tests.rs` plays this through with a clock of its own.

**The message:** code, tables and links are dropped, then at most 200 characters are kept, cleaned of control, invisible and direction-changing characters. Only its owner sees it. A switch turns messages off,
at once and for terminals that are open, whose hooks are told with the next look; it says that a message can name a customer or a password.

## A system is not trusted

A report can only speak for the terminals of its own system. Size and rate are limited, it is shown as text and never as markup, its time is never in the future nor before the terminal's, and nothing but the display
depends on it.

## It would be a failure if

- an agent waits and the page says anything else,
- a hook slows Claude down, shows an error, stops a prompt or causes paid turns,
- somebody else sees an agent's words, or they reach an API token,
- looking keeps a system from counting as idle.

## Made ready for later

Each terminal has a number that rises with each change of state, and one place in the service sees every change. Notifications, voice and the manager agent build on that. The report file has a version, and unknown fields are ignored.

## Not now

- Numbers for managers and admins. They need a history, a time limit for it, and an answer to two questions: totals or numbers for each person, and what a member does outside the team. At work
  such numbers can need the consent of the staff's representatives.
- Usage and cost: Claude Code's hooks do not tell. A design of its own.
- Background sessions without a terminal, and a `claude` typed in a shell. The README says so.
