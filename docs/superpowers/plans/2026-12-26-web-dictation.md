# Dictation: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A person speaks, and the words stand in the writing box.

**Architecture:** `voice.rs` has voice services, rules and counting, and knows no provider. `voice/listen.rs` is the one interface for turning sound into text, with one file for each kind. `routes/voice.rs` passes a recording on as it arrives. `static/dictate.js` records. The next plan (reading aloud) adds `voice/speak.rs` to the same services, rules and counts.

**Spec:** `docs/superpowers/specs/2026-12-26-web-dictation-design.md`. It decides everything that is not said here.

## Global constraints

- **A recording is never collected** in the service, and never in a file, the database or a log. The same for its text. `Debug` of all types here shows neither.
- **Nothing is sent to Claude by this.** `dictate.js` has no request but `/api/voice/…` and does not know the box's Send.
- No request to a voice service before the rule was asked and the seconds were counted, in one statement.
- Keys only in `voice_services.sealed`, sealed for ID, kind and address together. Never in an answer, a log, an error or `Debug`.
- Hosts are constants, are made of a checked region, or are the admin's address of a Whisper container. No redirects, no proxy, bounded answers, time limits on all.
- What a voice service says goes to the log as kind and status only, since it may repeat what was said.
- No database connection is held while a recording is under way.
- No test and no implementer contacts ElevenLabs, AWS or Hugging Face. Fakes listen on this machine. The trials of the spec's section 12 are the controller's, with a key of the user's.
- Migration `0025_voice.sql`; renumbered at the merge if another took the number.
- Dependencies: none for tasks 1 to 5. Task 6 makes `tokio-rustls` a normal one; it is in the lock file, and all three lock files are checked with `cargo metadata --locked`.
- No change in the connector, the agent, the image, the template, `app/`, `container/` or `stt-container/`.
- Tests first. Each check that is new is taken out once in a scratch copy, and the report names the test that fails then. No test gives a slow machine less than two seconds. Own Postgres container, `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`, the tests of `voice` once more under `ulimit -Sn 1024`.
- Pages: light and dark, phone, keyboard, screen reader; no redesign. Public repository: `192.0.2.x`, keys that say that they are invented.

## What has to be there first

| | |
|---|---|
| The writing box, tasks 1 to 4 | for tasks 4 and 5. Tasks 1 to 3 need nothing of it |
| Bedrock, its tasks 2 and 3 (`aws.rs`, `aws/{sign,sts,own}.rs`) | only for task 6 |

Shared files, where one only adds: `src/lib.rs`, `src/routes/mod.rs` (routes, a new kind of body, the header), `src/memory.rs`, `src/crypto.rs` (`check_key`), `src/routes/page.rs`, `static/{admin.html,admin.js,terminal.html,write.js,app.css}`, `tests/{access,bodies,db,memory,crypto}.rs`, `web/e2e/page/tests.mjs`, `web/README.md`. **`src/memory.rs`** is the one to look at with care: Bedrock adds to the same sum.

## Interfaces

```sql
-- 0025_voice.sql
CREATE TABLE voice_services (
    id         uuid PRIMARY KEY,
    kind       text NOT NULL CHECK (kind IN ('whisper', 'elevenlabs', 'aws')),
    name       text NOT NULL UNIQUE,
    -- Of a Whisper container. Others are where `region` says.
    address    text,
    -- ElevenLabs: 'global', 'eu', 'in', 'sg'. AWS: a region.
    region     text,
    role_arn   text,
    sealed     bytea,
    -- ElevenLabs: asks not to keep anything. Only for Enterprise plans.
    no_logging boolean NOT NULL DEFAULT false,
    version    integer NOT NULL DEFAULT 1,
    -- Changes with kind and address: people are told anew where their voice goes.
    told       uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT voice_services_kind CHECK (
        (kind = 'whisper') = (address IS NOT NULL)
        AND (kind = 'whisper') = (region IS NULL)
        AND (role_arn IS NULL OR kind = 'aws')
        AND (kind <> 'elevenlabs' OR sealed IS NOT NULL)
        AND (kind <> 'aws' OR sealed IS NOT NULL OR role_arn IS NOT NULL)
    )
);

-- One for everybody, where `oidc_group` is null, and one for each group that has one.
CREATE TABLE voice_rules (
    oidc_group     text,
    dictation      boolean NOT NULL DEFAULT false,
    -- Null for all.
    services       uuid[],
    -- For each person and month. 0 for no limit.
    listen_seconds integer NOT NULL DEFAULT 18000 CHECK (listen_seconds >= 0),
    version        integer NOT NULL DEFAULT 1,
    UNIQUE NULLS NOT DISTINCT (oidc_group)
);
-- Always there, so that two admins can wait for each other.
INSERT INTO voice_rules DEFAULT VALUES;

CREATE TABLE voice_use (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- The first of the month, UTC.
    month      date NOT NULL,
    -- No foreign key: the numbers stay when a voice service goes.
    service_id uuid NOT NULL,
    direction  text NOT NULL CHECK (direction IN ('listen')),
    -- Seconds.
    amount     bigint NOT NULL DEFAULT 0 CHECK (amount >= 0),
    requests   bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, month, direction, service_id)
);
CREATE INDEX voice_use_month ON voice_use (month);

ALTER TABLE preferences
    ADD COLUMN listen_service  uuid REFERENCES voice_services ON DELETE SET NULL,
    ADD COLUMN listen_language text,
    -- `voice_services.told` of those that the person was told about.
    ADD COLUMN told            uuid[] NOT NULL DEFAULT '{}';
```

**Going back to the version before**, as long as no later migration was applied, with the service stopped and `psql -v ON_ERROR_STOP=1`. Voice services, rules and numbers are lost:

```sql
BEGIN;
ALTER TABLE preferences DROP COLUMN listen_service, DROP COLUMN listen_language, DROP COLUMN told;
DROP TABLE voice_use, voice_rules, voice_services;
DELETE FROM _sqlx_migrations WHERE version = 25;
COMMIT;
```

```rust
// voice.rs
pub enum Kind { Whisper, Elevenlabs, Aws }
pub struct Service { pub id: Uuid, pub kind: Kind, pub name: String, …, key: Option<Zeroizing<String>> }
/// What applies to a person now: their groups' rules, or everybody's, each part the strictest.
pub struct Rule { pub dictation: bool, pub services: Option<BTreeSet<Uuid>>, pub listen_seconds: u32 }
pub async fn rule_of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Rule>;
/// Asks the rule and counts, in one statement. Nothing is counted if it says no.
pub async fn begin(pool: &PgPool, user: Uuid, service: Uuid, amount: u32, now: DateTime<Utc>) -> Result<Begun, No>;
pub enum No { NotAllowed, NoSuchService, UsedUp { limit: u32 } }
impl Begun { pub async fn give_back(self); }        // to the month that it was counted for

// voice/listen.rs
/// Samples as they come: 16 kHz, one channel, 16 bits. The number of bytes is known.
pub struct Recording { pub seconds: u32, bytes: u64, pieces: mpsc::Receiver<Bytes> }
pub async fn listen(service: &Service, how: &Clients, recording: Recording, language: Option<Language>)
    -> Result<Zeroizing<String>, Trouble>;
pub enum Trouble {
    /// It never got there, or was refused: nothing is counted.
    NotReached, Refused(StatusCode), KeyRefused, Busy,
    /// It may have been worked on.
    TooSlow, NotUnderstood,
    /// The browser went away or sent too little.
    Broken,
}
pub struct Language(…);                              // parse(): two letters, or as Transcribe has them; a closed list
```

`match` on `Kind` in `listen` is the interface; a trait for three kinds that live in one crate would only hide it.

| Route | Access | Body, answer |
|---|---|---|
| `GET /api/me/voice` | signed in | `{"dictation": bool, "services": [{id, name, kind, told, is_away}], "service", "language", "seconds": {used, limit}}`. `services` are only those that the person may use; no address, no region |
| `PUT /api/me/voice` | signed in | `service`, `language`, `told` |
| `POST /api/voice/transcriptions?service=…&language=…` | signed in, **streamed body**, at most 3,840,000 | samples → `{"text"}`. 400 for an odd or too small length or none; 403 not allowed; 409 one is under way; 413; 429 with `Retry-After`; 402 the month is used up; 502, 503, 504 |
| `GET`, `POST /api/admin/voice/services`, `PUT`, `DELETE …/{id}`, `POST …/{id}/test` | admin | without the key; `has_key` |
| `GET /api/admin/voice/rules`, `PUT …/everybody`, `PUT`, `DELETE …/groups/{group}` | admin | all fields, and `version` |
| `GET /api/admin/voice/use?month=2027-01` | admin | person, voice service, seconds, requests |

Admin changes are in the activity log with the name of the voice service and the group. A transcription is not in it.

## Review focus

1. **Is the recording really never whole in the service?** Follow the bytes; also with a voice service that reads slowly, a browser that sends slowly, and one that sends without `Content-Length`.
2. **Can more be used than allowed?** Two at once, the turn of the month, a rule that changes meanwhile, a voice service that is not in the rule, counts that are given back twice.
3. **Which rule wins?** All combinations of none, one and two groups; a group whose rule lists a voice service that is gone.
4. **Can the service be led somewhere?** Address, redirect, name that resolves elsewhere, region.
5. **Where could sound, text or a key appear?** Logs, errors of `reqwest` (they have the URL), `Debug`, activity.
6. **Does the microphone always go off?** Each way out of a recording.
7. **Is the text ever put into the wrong box, or sent?**
8. **Does the sum in `memory.rs` hold**, and is it said to operators whose file says `2g`?

## Tasks

1, 2, 3 in this order; 4 can begin after 1 (with a fake of `/api/me/voice`); 5 after 1; 6 after Bedrock and the trial; 7 the last. Useful after 5.

### 1. [ ] Voice services, rules and counts

**Files:** `migrations/0025_voice.sql`, `src/voice.rs`, `src/routes/voice.rs`, `src/routes/mod.rs`, `src/crypto.rs`, `src/lib.rs`, where old rows of others are deleted today, `tests/voice.rs`, `tests/{access,crypto,db}.rs`.

As `backends.rs` does it: one statement for reading and writing, `version` against two admins, `None` for a key keeps it, a new address or kind needs a new one. `check_key` learns the new table. A key that is sealed for another row does not open. Kind `aws` is refused with 400 until task 6.

- `dictation_is_off_until_an_admin_allows_it`.
- `the_strictest_of_several_groups_counts`: a table: none, one, two groups; off and allowed; `null`, `{a,b}`, `{b,c}` → `{b}`; 0 (no limit) and 600 → 600.
- `a_groups_rule_takes_the_place_of_everybodys`, in both directions.
- `two_at_once_do_not_pass_the_limit`: 60 s left, two of 40 s: one `UsedUp`.
- `what_was_given_back_goes_to_its_month`: begun in one month, given back in the next.
- `a_service_that_is_not_in_the_rule_is_not_told_apart_from_none`.
- `a_key_never_comes_back`; `a_new_address_needs_a_new_key`; `a_key_opens_only_in_its_row`.
- `an_address_may_be_unencrypted_only_if_it_is_private`: the table of `backends`.
- `old_numbers_go_after_13_months`; `a_deleted_person_leaves_none`.
- `only_admins`: all admin routes; an API token gets 403.

### 2. [ ] A body that is passed on

**Files:** `src/routes/{mod,receive,voice}.rs`, `src/memory.rs`, `tests/{bodies,memory,voice}.rs`.

`Route` gets `is_streamed: bool`, false for all others; `receive::body` leaves such a request alone. Then the handler alone is responsible, so a test counts these routes: exactly one. It needs `Content-Length`, takes a place (1 for each user, `MOST_LISTENING` = 4 for all), and starts a task that reads frames and puts pieces of at most 64 KiB into a channel for one piece. Too many or too few bytes, or 120 s: the channel ends with an error, never like a good end.

axum's body is `Send` and not `Sync`, and `reqwest::Body::wrap` wants a body with a known length: a small type of ours over the channel's receiver, whose `size_hint` is exact. `wrap` needs no feature of `reqwest`.

`memory.rs`: `LISTENING` is what one takes: `PLAIN` is counted for the browser's side; add one piece in the channel, one on its way, hyper's buffer and TLS towards the voice service, and a `SOCKET`. A new `OF_VOICE = MOST_LISTENING * …` with its reserve. `WITHOUT_PORTS + OF_PORTS + OF_VOICE <= LIMIT` must hold. If it does not, because Bedrock took what was left, `MOST_LISTENING` becomes 2, and that is said in the report. `LIMIT_WITHOUT_PORTS` stays as it is, **without** voice in it.

- `a_recording_is_passed_on_while_it_arrives`: the fake has the first piece before the browser has sent the last.
- `a_slow_listener_holds_the_browser_back`: the fake reads nothing: the service has taken at most 256 KiB of 3.8 MB from the socket's buffers on.
- `too_much_too_little_and_no_length`; `a_browser_that_leaves_ends_it`: the fake sees a broken body, not a short good one.
- `a_fifth_waits_for_nothing`: 503 at once; another request of the same person: 409.
- `tests/memory.rs`: 4 at once with the largest, as the others there measure.

### 3. [ ] Whisper and ElevenLabs

**Files:** `src/voice/listen.rs`, `src/voice/{whisper,elevenlabs}.rs`, `src/routes/voice.rs`, `tests/voice_listen.rs`, `tests/common/voice.rs` (new), `tests/voice_log.rs` (new).

The form is written by hand: a few lines before, the recording, a line after, with an exact length and a random boundary. Whisper gets the 44 bytes of a WAV header first; `language` only if one is chosen. ElevenLabs: `model_id=scribe_v2`, `file_format=pcm_s16le_16`, `tag_audio_events=false`, `timestamps_granularity` left out, `language_code`, and `enable_logging=false` in the query if the voice service says so. Header `xi-api-key`, marked as sensitive.

The queue of a Whisper container is a `Semaphore` with one place for each voice service, and a count of those who wait. A place is given back only when the answer is there or the connection is closed: the server works on after that, so the next one waits there. That is known and bounded by its time limit.

401 and 403 are `KeyRefused`; 402 and 429 `Busy`; other 4xx `NotUnderstood`; these and 5xx are given back, `TooSlow` is not.

**The fake** (`tests/common/voice.rs`): one server that plays both. It takes the form apart strictly and fails the test if anything is not as the documentation has it: names, header, boundary, exact length, the 44 bytes, an even number of bytes. It writes down what it heard, and can be slow, refuse, redirect, answer with 10 MB, with HTML, with text that has control characters, and close at each point. Its comment names the pages of the documentation and the day.

- `whisper_gets_a_wav_that_a_wav_reader_takes`; `elevenlabs_gets_samples_and_no_header`.
- `no_logging_is_asked_for_only_if_an_admin_said_so`.
- `the_second_waits_for_the_first`: two persons, one container; the ninth that waits gets 503; one that leaves the queue is not passed on, and is not counted.
- `each_trouble_has_its_answer_and_its_count`: a table of status, answer, given back or not.
- `a_redirect_is_not_followed`: the second server saw nothing, and no key.
- `a_large_answer_is_cut`: 10 MB: 502; the text is at most 32 KiB.
- `what_was_said_is_nowhere`: a recording and a text with a word of the test's own, in all of success and trouble: not in the log at `trace`, not in the database, not in the activity.
- The admin's **Test**, for both, with a wrong key too.

### 4. [ ] Recording, and the text in the box

**Files:** `static/dictate.js`, `static/capture.js` (the worklet), `static/{write.js,terminal.html,app.css}`, `src/routes/{mod,page}.rs`, `tests/page.rs`, `web/e2e/page/tests.mjs`.

`dictate.js` gets from `write.js` only `insert(text)`, `focus()` and `box` as a place for its button. One function `stop(why)` ends each recording: it stops all tracks, closes the context and takes away the listeners. It is called on each way out, also `pagehide`.

The header: `Permissions-Policy` in the one place that sets the others, by path as `POLICY` is.

Chromium runs with `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream` (a tone that beeps), and once without the second and with the permission denied.

- `what_was_said_lands_at_the_cursor`: at the beginning, in the middle, over a selection; blanks; Ctrl+Z takes it out.
- `it_is_never_sent`: a voice service that says "Send. Enter.\n": the text is in the box, there was no `message` request.
- `the_samples_are_right`: the body's length is 32,000 for each second, within 0.3 s; the fake's tone is there (not zeros, not cut off).
- `the_microphone_goes_off`: stop, Esc, 120 s (with a clock of the test's), leaving the terminal, signing out, an error: all tracks are `ended`.
- `silence_is_not_sent`; `less_than_half_a_second_is_not_sent`.
- `a_recording_survives_a_failure`: 502, then **Try again** works, with the same bytes.
- `the_person_is_told_where_the_voice_goes`: before the first recording; not at the second; again after an admin changed the address. **Cancel** records nothing.
- `without_permission_it_says_what_to_do`; `without_a_service_there_is_no_button`.
- `only_the_terminal_page_may_use_the_microphone`: the header on all pages of the table.
- `no_policy_is_broken`. Axe. 320 px.

### 5. [ ] The admin's page

**Files:** `static/{admin.html,admin.js,voice-admin.js}`, `src/routes/page.rs`, `static/app.css`, `web/e2e/page/tests.mjs`.

As the forms of backends and limits are. What is said at each kind, before the key is entered: where recordings go, and what the provider keeps, with links as in the spec's section 2. With the first voice service: "This needs a memory limit of 2304 MiB for the service's container."

- `an_admin_sets_up_a_service_and_a_group_can_dictate`, from the empty page to a text in the box.
- `one_service_is_no_choice`: a rule with one: the person sees which one, and nothing to choose.
- `what_is_not_saved_is_asked_about`; `two_admins`: 409, and what was entered stays.
- `the_numbers_have_no_words`: the table has name, voice service, minutes, recordings.

### 6. [ ] Amazon Transcribe

**Only if the controller's trial says that a finished recording is taken faster than it was spoken** (spec, sections 2 and 12). Otherwise this task is left out, and the README says why.

**Files:** `src/voice/transcribe.rs`, `src/aws/sign.rs`, `src/aws.rs`, `src/voice.rs`, `Cargo.toml` and the three lock files, `tests/voice_transcribe.rs`, `tests/common/voice.rs`.

`aws/sign.rs` gets `pub(crate) fn signed_query(…)` beside `authorization`, with the same inner function for the key. `Sts::issue` with `voice_policy(uses)`, and the name `triple-c-voice`; a session is kept until 5 minutes before its end, one for each voice service and its version. The connection: `tokio-rustls` with `webpki-roots` or the platform's, as `reqwest` here has it, and `tokio_tungstenite::client_async`. Pieces of 3,200 bytes (100 ms); an empty one at the end. Of the results only those with `IsPartial: false` count.

The fake checks the signature of the query with the key it knows, both CRCs, and the headers of each message, and answers in event stream encoding, also with exceptions.

- `crc_and_messages`: the check value of CRC-32 (`123456789` is `cbf43926`), and the example message of AWS's page, byte for byte.
- `the_url_is_signed`: with a session token; a changed parameter fails.
- `partial_results_are_not_doubled`.
- `the_policy_allows_nothing_else`.
- `credentials_are_asked_for_once`, for ten recordings; anew after the key was changed.

### 7. [ ] README, the example, and a look with real microphones

**Files:** `web/README.md`, `web/compose.voice.example.yml`.

A section "Dictation": what goes where, the three kinds, sizes and times of Whisper, an ElevenLabs key with only the rights and the quota it needs, the opt-out of AWS, rules, memory, the way back from 0025. CI checks the example with `docker compose config`, as for the others.

By hand, by the controller: the trials of the spec's section 12, as far as there are keys, phones and browsers. What could not be done is said in the pull request.
