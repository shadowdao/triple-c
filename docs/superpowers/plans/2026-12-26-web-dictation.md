# Dictation: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A person speaks, and the words stand in the writing box.

**Architecture:** `static/dictate.js` records. `routes/voice.rs` passes a recording on as it arrives. `src/dictation.rs` has the queue and speaks with the one container. The container is `stt-container/`, which the desktop app uses too. `voice_rules` says who may; the next plan (reading aloud) adds columns to it.

**Spec:** `docs/superpowers/specs/2026-12-26-web-dictation-design.md`. It decides everything that is not said here.

**As built** differs in some points: section 10 of the spec. The interfaces below are those of the plan; `web/server/src/{dictation,voice}.rs`, `routes/voice.rs` and the migration have the real ones: rules at `/api/admin/voice/everybody` and `/api/admin/voice/groups?group=`, versions as hashes.

## Global constraints

- **A recording is never collected** in the service, and never in a file, the database or a log. The same for its text. `Debug` shows neither.
- **Nothing is sent to Claude by this.** `dictate.js` does not know the box's Send.
- **The desktop app must not notice** the changes in `stt-container/`. Nothing in `app/` changes, nor in the connector, the agent, `container/` or the template.
- One engine. No trait, no settings and no table for others.
- No database connection is held while a recording is under way.
- No test contacts Hugging Face; the fake listens on this machine. Only the controller's trial uses the real container.
- One migration, `NNNN_dictation.sql`. Its number is given at the merge and is nowhere but in the file's name and the way back. No new dependency.
- **No work without somebody who waits for it**, in the service and in the container.
- Tests first. Each check that is new is taken out once in a scratch copy, and the report names the test that fails then. No test gives a slow machine less than two seconds. Own Postgres container, `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`, the tests of `voice` once more under `ulimit -Sn 1024`.
- Pages: light and dark, phone, keyboard, screen reader; no redesign. Public repository: `192.0.2.x`.

**What has to be there first:** the writing box, tasks 1 to 4, for task 4 only. Bedrock is not needed.

Shared files, where one only adds: `src/lib.rs`, `src/config.rs`, `src/routes/{mod,page}.rs`, `src/memory.rs`, `static/{admin.html,admin.js,terminal.html,write.js,app.css}`, `tests/{access,bodies,db,memory}.rs`, `web/e2e/page/tests.mjs`, `web/README.md`. **`src/memory.rs`** is the one to look at with care: Bedrock adds to the same sum.

## Interfaces

```sql
-- NNNN_dictation.sql
-- One for everybody, where `oidc_group` is null, and one for each group that has one.
CREATE TABLE voice_rules (
    oidc_group text,
    dictation  boolean NOT NULL DEFAULT true,
    version    integer NOT NULL DEFAULT 1,
    UNIQUE NULLS NOT DISTINCT (oidc_group)
);
INSERT INTO voice_rules DEFAULT VALUES;

-- Null for "as spoken".
ALTER TABLE preferences ADD COLUMN dictation_language text;
```

**Going back to the version before**, as long as no later migration was applied, with the service stopped and `psql -v ON_ERROR_STOP=1`:

```sql
BEGIN;
ALTER TABLE preferences DROP COLUMN dictation_language;
DROP TABLE voice_rules;
DELETE FROM _sqlx_migrations WHERE version = NNNN;
COMMIT;
```

```rust
// config.rs: TCW_DICTATION_URL, optional: https, or http if `is_private` (the rule of backends.rs, moved so
// that both use it). No user, password, query or path.

// dictation.rs
pub struct Dictation(…);        // the client, the address, 4 places at the container, 8 that wait
/// Samples as they come: 16 kHz, one channel, 16 bits. The number of bytes is known.
pub struct Recording { bytes: u64, pieces: mpsc::Receiver<Bytes> }
impl Dictation {
    pub async fn text_of(&self, place: Place, recording: Recording, language: Option<Language>)
        -> Result<Zeroizing<String>, Trouble>;
    /// The model, if the container says one: those from before do not.
    pub async fn health(&self) -> Result<Option<String>, Trouble>;
}
pub enum Trouble { Busy, TooSlow, NotReached, Refused(StatusCode), Broken }
pub struct Language(&'static str);                  // only from Whisper's list: another one is a 500 there

// voice.rs: the rules
pub async fn may_dictate(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool>;
```

| Route | Access | Body, answer |
|---|---|---|
| `GET /api/me/voice` | signed in | `{"dictation": bool, "language"}`; false also without `TCW_DICTATION_URL` |
| `PUT /api/me/voice` | signed in | `{"language"}` |
| `POST /api/voice/transcriptions` | session only, **streamed body**, at most 3,840,000 | samples → 400 for no, an odd or too small length; 403; 409 one is under way; 413; 429, each after a bounded rest was read. Else 200 after the last byte, a blank every 15 s, then `{"text"}` or `{"trouble": "busy" \| "slow" \| "gone"}` |
| `GET /api/admin/voice` | admin | `{"is_set_up", "answers", "model", "is_old", "rules": [...]}` |
| `PUT /api/admin/voice/rules/everybody`, `PUT`, `DELETE …/groups/{group}` | admin | `{"dictation", "version"}` |

## Review focus

1. **Is the recording never whole in the service?** Also with a container that reads slowly, a browser that sends slowly, and one without `Content-Length`.
2. **Is every place given back** on each way out, and only then? A browser that leaves while it waits, while it sends, while the container works. **Does the container stop then?**
3. **Does the desktop app notice anything?** Compare the old and the new `server.py` with its two fields.
4. **Could sound or text appear somewhere?** Logs, errors, `Debug`, activity.
5. **Does the microphone always go off?** Each way out of a recording, also while the browser still asks for permission.
6. **Is the text ever put into the wrong box, or sent?**
7. **Does the sum in `memory.rs` hold**, and is it said to operators whose file says `2g`?

## Tasks

1 stands alone, **as a pull request of its own**: task 5 needs the digest of the image that is published after it is on `main`. 2, 3 in this order; 4 can begin after 3's routes are fixed; 5 the last.

### 1. [x] The container

**Files:** `stt-container/{server.py,Dockerfile}`, `stt-container/test_server.py` (new), `.gitea/workflows/build-stt.yml` (a step that runs it).

As in the spec's section 6: `transcribe` takes an `asyncio.Lock` and works in `run_in_threadpool`; field `vad: bool = Form(False)`; `/health` with `model`; `faster-whisper` and `ctranslate2` with `==`. `WhisperModel` is replaced in the tests, so no model is fetched. The commit says that `:latest` moves with the next release only, and that whoever built the image on their own computer has to build it again after the next update of the desktop app.

**Ending the work:** while it waits for the lock and while it works, a task asks `request.is_disconnected()` every half second and sets a `threading.Event`. The thread looks at that before `transcribe` and after each segment, and stops taking segments. The lock is given back only when the thread has ended, or two would work at once. `transcribe` finds out the language before its first segment, which nothing can interrupt: that is part of one segment's time.

- `the_desktop_request_is_answered_as_before`: `file` and `language`, and `file` alone: the model is called without VAD, the answer has exactly `text` and `language`.
- `without_a_name_the_model_is_tiny`.
- `health_answers_while_it_works`; `two_are_worked_on_one_after_the_other`.
- `nobody_waits_so_the_work_ends`: over a real connection to `uvicorn` with a model of the test's that gives 100 segments and counts them. The caller leaves after the second: at most two more, and the next caller has an answer. One that leaves while it waits for the lock: its recording never reaches the model.
- `a_caller_that_stays_gets_all_of_it`.
- `vad_is_passed_on`; `the_file_is_gone_afterwards`, also after an error.

### 2. [x] A body that is passed on, and the queue

**Files:** `migrations/NNNN_dictation.sql`, `src/{dictation,voice,config,backends,memory,lib}.rs`, `src/routes/{mod,receive,voice}.rs`, `tests/{voice,access,bodies,db,memory}.rs`, `tests/common/stt.rs` (new).

`Route` gets `is_streamed: bool`, false for all others; `receive::body` leaves such a request alone. A test counts these routes: exactly one. The handler needs `Content-Length`, asks the rule, takes the person's place and one of 4, for which 8 wait up to 30 s, and only then reads. A task puts pieces of at most 64 KiB into a channel for one piece. Too many or too few bytes end the channel with an error, never like a good end. All of it ends after 115 s. If the browser leaves or the time is over, the request to the container is dropped, which closes its connection; only then is the place given back.

**A refusal** goes through one function, `refuse(body, answer)`: it reads and drops at most 3,840,000 bytes for at most 10 s, with one of 4 places of its own, and without a free one answers at once. Without a session nothing is read, as today. The 200 begins when the last byte has been passed on.

axum's body is not `Sync`, and `reqwest::Body::wrap` wants that and a known length: a small type over the channel's receiver, with an exact `size_hint`. `wrap` needs no feature of `reqwest`. The form is written by hand: `vad`, `language` if one is chosen, `file` with the 44 bytes of a WAV header and the samples, exact length, random boundary. The client: no proxy, no redirects, answers of at most 64 KiB.

`memory.rs`: a new `OF_VOICE` for 4 at once: `PLAIN` is counted for the browser's side; add a piece in the channel, one on its way, the buffers and a `SOCKET` towards the container, and its reserve. `WITHOUT_PORTS + OF_PORTS + OF_VOICE <= LIMIT` must hold; if Bedrock took what was left, 4 becomes 2, and the report says so. `LIMIT_WITHOUT_PORTS` stays without voice.

**The fake** (`tests/common/stt.rs`) takes the form apart strictly and fails the test at anything that is not as `server.py` reads it, writes down what it heard, and can be slow, refuse, redirect, answer with 10 MB or HTML, and close at each point.

- `a_recording_is_passed_on_while_it_arrives`: the fake has the first piece before the browser has sent the last.
- `a_slow_container_holds_the_browser_back`: it reads nothing: the service has taken at most 256 KiB beyond the sockets' buffers.
- `the_container_gets_a_wav_that_a_wav_reader_takes`, with `vad`, and `language` only if chosen.
- `too_much_too_little_and_no_length`; `a_browser_that_leaves_ends_it`: the fake sees a broken body, not a short good one.
- `when_the_browser_leaves_the_container_is_left_too`: while the container works: the fake sees its connection closed within 2 s, and the person's place is free. The same after 115 s, with a clock of the test's.
- `a_refusal_arrives_though_the_recording_does_not_end`: 403, 409, 429 and busy, over a real connection whose client sends all 3.8 MB before it reads: it reads the answer. One that sends a byte a second: the answer after 10 s. The fifth at once: without waiting. Nothing of it reaches the fake.
- `the_fifth_waits_and_the_thirteenth_does_not`; one that leaves the queue is not passed on; `one_for_each_person`: 409.
- `the_answer_is_never_silent_for_long`: a blank after 15 s, with a clock of the test's.
- `each_trouble_has_its_answer`; `a_redirect_is_not_followed`; `a_large_answer_is_cut`.
- `what_was_said_is_nowhere`: a word of the test's own, in success and trouble: not in the log at `trace`, the database or the activity.
- `off_wins_among_groups`: a table: none, one, two groups; everybody on and off.
- `the_address_may_be_unencrypted_only_if_it_is_private`; it is not quoted if it is refused.
- `without_the_address_there_is_no_dictation`: 404, and `GET /api/me/voice` says false.
- `tests/memory.rs`: 4 at once with the largest. `db.rs`: the way back from this migration.

### 3. [x] For admins

**Files:** `static/{admin.html,admin.js,voice-admin.js,app.css}`, `src/routes/{voice,page}.rs`, `web/e2e/page/tests.mjs`, `tests/voice.rs`.

The state in one sentence: not set up (with a link to the README), does not answer, answers with `small`, or answers and is old. The rule for everybody, and those of groups, entered as with limits.

- `an_admin_switches_it_off_for_a_group`; `two_admins`: 409, and what was entered stays; `only_admins`.
- `each_state_has_its_sentence`.

### 4. [x] Recording, and the text in the box

**Files:** `static/dictate.js`, `static/capture.js` (the worklet), `static/{write.js,terminal.html,app.css}`, `src/routes/{mod,page}.rs`, `tests/page.rs`, `web/e2e/page/tests.mjs`.

`dictate.js` gets from `write.js` only `insert(text)`, `focus()` and a place for its button. One function `stop(why)` ends each recording: it stops all tracks, closes the context and takes away the listeners. It is called on each way out, also `pagehide`, `ended` and `mute` of the track, and when no samples came for two seconds.

**Attempts are numbered.** Dictate raises `attempt`, and so does `stop`. After `await getUserMedia`, and after each later `await`, the code compares: if the number is another one, it stops the tracks of the stream that it just got, and ends. There is no other place where a stream is kept. The header `Permissions-Policy` is set where the others are, by path as `POLICY` is.

Chromium runs with `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream` (a tone that beeps), and once without the second and with the permission denied.

- `what_was_said_lands_at_the_cursor`: at the beginning, in the middle, over a selection; blanks; Ctrl+Z takes it out.
- `it_is_never_sent`: a container that says "Send. Enter.\n": the text is in the box, there was no `message` request.
- `the_samples_are_right`: 32,000 bytes for each second, within 0.3 s; the fake's tone is there.
- `the_microphone_goes_off`: stop, Esc, 120 s (with a clock of the test's), leaving the terminal, signing out, an error: all tracks are `ended`.
- `a_permission_that_comes_late`: `getUserMedia` is held open by the test; the person presses again, leaves the terminal, signs out, or presses twice more: when it is allowed, all tracks of the late stream are `ended`, no recording runs but the newest, and nothing was sent.
- `a_microphone_that_falls_silent_ends_it`: `mute`, and a worklet that gives nothing more: what was said is used.
- `a_refusal_has_its_words`: 403 and busy while 3.8 MB are sent: the person reads the sentence and not "network error".
- `silence_is_not_sent`; `less_than_half_a_second_is_not_sent`; `an_empty_text_says_so`.
- `a_recording_survives_a_failure`: `gone`, then **Try again** works, with the same bytes.
- `without_permission_it_says_what_to_do`; `without_dictation_there_is_no_button`.
- `only_the_terminal_page_may_use_the_microphone`: the header on all pages of the table.
- `no_policy_is_broken`. Axe. 320 px.

### 5. [ ] The compose file, README, and a look with a real microphone

**Files:** `web/compose.voice.example.yml`, `web/README.md`.

The file of the spec's section 7, with the digest of an image that has task 1. README: "Dictation" with models, sizes and times, for how many processors they are and what fewer mean, who can reach the container (the machine itself can), the first start, `internal: true`, updates, memory, a proxy that must not collect answers, the way back from the migration.

By hand, by the controller: `docker compose config`, and a start with the real image: `healthy`, also while it works; not reachable from the database's network or from another machine. The refusals once more behind a proxy. Then the trials of the spec's section 11 with the user. What could not be done is said in the pull request.
