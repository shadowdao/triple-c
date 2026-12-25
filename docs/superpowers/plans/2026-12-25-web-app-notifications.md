# An app and notifications: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** Triple-C can be installed, and tells a person's devices when an agent needs them.

**Spec:** `docs/superpowers/specs/2026-12-25-web-app-notifications-design.md`. It decides everything that is not said here.

**Order:** on top of `feat/web-reports`.

## Global constraints

- Migration 0017: devices, and the key pair. The names and addresses of push hosts come from the makers' documentation, checked when this is built, not from memory.
- Cryptography from crates that are there already or are widely used and maintained; the encryption is checked against the examples in RFC 8291 and RFC 8292.
- Sending has its own bounded queue and never waits in the way of looks or requests. A restart may lose a notification, and never sends an old one.
- No address, key or name of a device in a log or an error.
- The page's text about iPhones is true on them and shown only there.

## Review focus

1. Requests from the service to addresses that a user chose.
2. Notifications after signing out, blocking, a change of owner, a terminal that is gone.
3. Words of an agent in the payload, in a log, on a locked screen.
4. Floods: a system that changes its state all the time.
5. The service worker: updates, scope, a click with several windows open.

## Tasks

1. [ ] The service: devices, key pair, encryption, sender, with a push service of its own in the tests.
2. [ ] The page: manifest, icons, service worker, "This device" in the settings, README. Tried in Chromium with a real subscription where that works without an account, else with a stand-in, and said which.
