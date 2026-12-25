# Agents report in: one place for all sessions

Status: draft of 2026-12-25. The user approved the idea: a central place that all agents report to, with dashboards for each user, team managers and the organisation, and a manager
agent later. The decisions marked (mine) are for them to check.

## Why

With several agents at work, a person has to open every terminal to see who is done and who waits for an answer. The time an agent waits unseen is lost.

## What people see

**Overview**, the first page after signing in. One line for each Claude terminal, those that need somebody first:

    Needs you   review     on notebook   asks for permission              4 min
    Failed      nightly    on build-1    usage limit reached             20 min
    Done        docs       on notebook   "All links checked, 3 fixed."    1 h
    Working     agent      on notebook                                    2 min

A press opens the terminal. The browser's tab shows how many need somebody.

**For a team's managers** and **for admins** (organisation): numbers for each member, and for the whole: systems running, agents working, waiting, failed, and how long they waited. No words of
the agents, no terminal names (mine): what somebody's agent says belongs to them. An admin who runs the service can still get at more, as today; the pages do not invite it.

## How it works

1. Claude Code runs a small command at certain moments (hooks): a turn begins, a turn ends, it waits for permission or input, a turn failed, the session ends. The service
   gives each Claude terminal these hooks when it opens, beside its settings. The user's own hooks stay.
2. The hook writes one small report to a file of that terminal in the system's memory: state, time, and at the end of a turn the beginning of Claude's last message.
3. The service fetches the reports through the connection that it already has. It keeps only the newest of each terminal, and counts for the numbers.

**The message:** code, tables and links are dropped, then at most 200 characters are kept (mine). It is kept as long as the terminal exists, and shown to its owner only. A user can switch it off;
then only states are reported.

## A system is not trusted

A report is a claim of the system, whose user has full rights in it. So: it can only speak for its own terminals, its size and rate are limited, it is text and never markup, and nothing but the
display depends on it. The manager agent, later, has to treat reports as information and never as orders.

## It would be a failure if

- an agent waits and the page says "working": a state that was not confirmed for a while is shown as unknown,
- reporting slows Claude down or stops it when the service is away,
- somebody sees another person's words.

## Later, on top of this

Push notifications (PWA), voice announcements, the manager agent, usage and cost.
