# Limits for groups

Status: approved by the user on 2026-12-24. A small change to the web service.

## Why

An admin can limit everybody and single users. With many users that is either too coarse or a lot
of work. Whole groups should get limits that fit them.

## Goals

- An admin sets, on **Admin > Limits**, what **each member** of a group may have.
- Groups come from the sign-in provider, as they do for teams. No member lists here.

**Not now:** a budget that a group shares. It belongs to the AWS phase, where it limits cost.

## Approaches

| | Trade-off |
|---|---|
| **For each member (picked by the user)** | Small, and works like today's limits. It does not cap what a group uses together |
| One budget for the group | Caps cost, but one member can use it up, so a limit for each member is needed as well |
| Both at once | Most work, and nothing needs the budget before AWS |

## What holds for a user

1. The user's own limits, if an admin set some.
2. Otherwise those of their groups. With several, the highest of each value counts, and all sizes
   that any of them allows. "All sizes" in one of them means all.
3. Otherwise the limits for everybody.

A group's limits **replace** the ones for everybody, so they can also be lower. As before, a lower
limit stops nothing: it refuses the next system or start.

Groups are those of the user's last sign-in. Who is added to a group has its limits after signing
in again.

## The page

Between "For everybody" and "For one user":

    For groups     What each member may have, instead of the limits for everybody.
                   Developers    5 systems, 16 cores, 32 GB, 400 GB    [Change] [Remove]
                   Interns       1 system, 2 cores, 4 GB, 50 GB        [Change] [Remove]
                   Group [ developers        v ]   Name [ Developers ]   [Set limits]

- The field suggests the groups that users had at their last sign-in. Another can be typed.
- The name is optional and only for reading: Entra sends IDs. Without one the group itself is shown.
- A user's page says where their limits come from: their own, which groups, or everybody.

## Left to the builder

- Storage (a table of its own or rows in `limits`), and the API beside `/api/limits`. Group names
  can hold any character, so they do not go into a path unencoded.
- As for the other limits: admins only, recorded in the activity log, a change made meanwhile by
  somebody else is noticed, and old limits stay as they are when the service is updated.
- One place decides what holds for a user, for new systems, starts, sizes and the user's own page.
