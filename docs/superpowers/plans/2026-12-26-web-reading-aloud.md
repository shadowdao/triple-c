# Reading aloud: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** The page says when Claude is done or needs somebody, and reads Claude's last answer on request.

**Architecture:** `src/speech.rs` makes text to be spoken and cuts it into pieces. `src/voice.rs` gets voice services, the other parts of the rules, and counts. `src/voice/speak.rs` is the one interface for turning text into sound: a `match` on the kind, with one file for each. `src/readings.rs` keeps pieces for some minutes and knows which device speaks. `static/aloud.js` plays.

**Spec:** `docs/superpowers/specs/2026-12-26-web-reading-aloud-design.md`. It decides everything that is not said here.

## Global constraints

- **No route takes text to be spoken.** The page names a terminal, and a voice from a list.
- Nothing goes to a voice service or a voice of the device that has not been through `speech::of`, but the service's own sentences.
- Keys only in `voice_services.sealed`: never in an answer, a log, an error or `Debug`. Hosts are constants or made of a checked region. No redirects, no proxy, time limits, bounded answers. What a voice service says goes to the log as kind and status only.
- Characters are counted before a piece is asked for, in one statement with the rule.
- Text and sound are in no file of the service, no database, no log, no error and no `Debug`. In the system only in `/dev/shm`, mode 0600.
- With `agent_messages` off, no answer is written, read or kept, from that moment on.
- Announcements have nothing of what Claude said.
- Stop ends the sound within a quarter of a second, and no further piece is asked for.
- Only what one owns: a reading belongs to a person, a terminal to its owner. 404 for all others, also for admins.
- `Content-Security-Policy` stays as it is.
- The hook stays as quick as it is: it ends within its 2 s, and a failure of the new part does not harm the report.
- No test and no implementer contacts ElevenLabs or AWS. Fakes listen on this machine.
- No new dependency. No change in the connector, the agent, the image, the template, `app/` or `container/`.
- Migration `0026_reading.sql`; renumbered at the merge if another took the number.
- Tests first, taken out once in a scratch copy, as in the plans before; no test gives a slow machine less than two seconds; own Postgres container, `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`, and the tests of `reports`, `voice` and `readings` once more under `ulimit -Sn 1024`.
- Pages: light and dark, phone, keyboard, screen reader; no redesign. Public repository: invented names and keys, `192.0.2.x`.

## What has to be there first

| | |
|---|---|
| Dictation, task 2 (`voice_rules`, `voice.rs`, `OF_VOICE` in `memory.rs`) | for task 3 |
| Dictation, task 3 (the admin's part **Voice**) | for task 5 |
| Bedrock, its tasks 2 and 3 | for task 6 |

**Tasks 1 and 2 need neither** and can be built at once. The rest waits for dictation's rules, also with voices of the device alone, since the rule and the reading are there.

Shared files, where one only adds: `src/{lib,memory,reports}.rs`, `src/reports/{hook.sh,look.sh}`, `src/routes/{mod,page}.rs`, `src/routes/terminals.rs`, `static/{agents.js,terminal.html,terminal.js,write.js,dictate.js,voice-admin.js,app.css}`, `tests/{access,agents,db,memory}.rs`, `web/e2e/reports/check.py`, `web/e2e/page/tests.mjs`, `web/README.md`.

## Interfaces

```sql
-- 0026_reading.sql
CREATE TABLE voice_services (
    id         uuid PRIMARY KEY,
    kind       text NOT NULL CHECK (kind IN ('elevenlabs', 'aws')),
    name       text NOT NULL UNIQUE,
    -- ElevenLabs: 'global', 'eu', 'in', 'sg'. AWS: a region.
    region     text NOT NULL,
    role_arn   text,
    sealed     bytea,
    -- ElevenLabs: a model; AWS: an engine.
    model      text NOT NULL,
    -- ElevenLabs: asks not to keep anything. Only for Enterprise plans.
    no_logging boolean NOT NULL DEFAULT false,
    version    integer NOT NULL DEFAULT 1,
    -- Changes with kind and region: people are told anew where the text goes.
    told       uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT voice_services_key CHECK (
        CASE kind WHEN 'aws' THEN sealed IS NOT NULL OR role_arn IS NOT NULL
                  ELSE sealed IS NOT NULL AND role_arn IS NULL END
    )
);

ALTER TABLE voice_rules
    ADD COLUMN reading          boolean NOT NULL DEFAULT true,
    -- Voices of voice services, and not only those of the device.
    ADD COLUMN service_voices   boolean NOT NULL DEFAULT false,
    -- Null for all, and some may be gone.
    ADD COLUMN services         uuid[],
    -- For each person and month. 0 for no limit.
    ADD COLUMN speak_characters integer NOT NULL DEFAULT 100000 CHECK (speak_characters >= 0);

CREATE TABLE voice_use (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- The first of the month, UTC.
    month      date NOT NULL,
    -- No foreign key: the numbers stay when a voice service goes.
    service_id uuid NOT NULL,
    characters bigint NOT NULL DEFAULT 0 CHECK (characters >= 0),
    requests   bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, month, service_id)
);
CREATE INDEX voice_use_month ON voice_use (month);

ALTER TABLE preferences
    -- {"service": id or null for the device, "voice": its ID, "rate": 1.0, "states": [...]}
    ADD COLUMN speak     jsonb,
    -- The device that says announcements.
    ADD COLUMN speaks_on uuid,
    -- `voice_services.told` of those that the person was told about.
    ADD COLUMN told      uuid[] NOT NULL DEFAULT '{}';

-- Another voice for one terminal, until it ends.
CREATE TABLE terminal_voices (
    terminal_id uuid PRIMARY KEY,
    system_id   uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    speak       jsonb NOT NULL
);
CREATE INDEX terminal_voices_system ON terminal_voices (system_id);
```

**Going back to the version before**, as long as no later migration was applied, with the service stopped and `psql -v ON_ERROR_STOP=1`. Voice services, their keys and the numbers are lost:

```sql
BEGIN;
DROP TABLE terminal_voices;
ALTER TABLE preferences DROP COLUMN speak, DROP COLUMN speaks_on, DROP COLUMN told;
ALTER TABLE voice_rules DROP COLUMN reading, DROP COLUMN service_voices, DROP COLUMN services, DROP COLUMN speak_characters;
DROP TABLE voice_use, voice_services;
DELETE FROM _sqlx_migrations WHERE version = 26;
COMMIT;
```

```rust
// speech.rs: pure
pub const PIECE: usize = 900;                       // characters
/// What of an answer is spoken. Empty if nothing is left.
pub fn of(answer: &str) -> Vec<String>;
pub fn announcement(terminal: &str, system: &str, state: State, reason: Option<&str>) -> Option<String>;
pub fn summary(count: usize) -> String;
fn looks_secret(word: &str) -> bool;

// readings.rs
pub struct Readings(…);                             // one for each person, 32 in all, 10 minutes, 64 KiB each
impl Readings {
    /// Takes the place of the person's last one.
    pub fn add(&self, owner: Uuid, voice: Voice, pieces: Vec<Zeroizing<String>>) -> Result<Uuid, Full>;
    /// Each piece twice at most: once more if the network failed.
    pub fn piece(&self, owner: Uuid, reading: Uuid, number: usize) -> Option<(Voice, Zeroizing<String>)>;
}

// voice.rs
pub enum Kind { Elevenlabs, Aws }
/// What applies to a person now: their groups' rules, or everybody's, each part the strictest.
pub struct Rule { pub dictation: bool, pub reading: bool, pub services: Option<BTreeSet<Uuid>>, pub speak_characters: u32, … }
/// Asks the rule and counts, in one statement. Nothing is counted if it says no.
pub async fn begin(pool: &PgPool, user: Uuid, service: Uuid, characters: u32, now: DateTime<Utc>) -> Result<Begun, No>;
pub enum No { NotAllowed, NoSuchService, UsedUp { limit: u32 } }
impl Begun { pub async fn give_back(self); }        // to the month that it was counted for

// voice/speak.rs
pub enum Trouble { NotReached, Refused(StatusCode), KeyRefused, Busy, TooSlow, NotUnderstood, Broken }
pub enum Voice { Device(String), Of { service: Uuid, id: VoiceId } }
/// Sound as it comes: MP3, 2 MiB at most.
pub async fn speak(service: &Service, how: &Clients, voice: &VoiceId, text: &str) -> Result<Sound, Trouble>;
pub async fn voices(service: &Service, how: &Clients) -> Result<Arc<[Named]>, Trouble>;    // kept for an hour

// reports.rs
/// The last answer, from the system: 15,000 characters at most.
pub async fn answer(agent: &AgentClient, terminal: TerminalId) -> Result<Option<Zeroizing<String>>, AgentError>;
```

| Route | Access | Body, answer |
|---|---|---|
| `GET`, `PUT /api/me/voice` | signed in | also `reading`, `speak`, `characters: {used, limit}`, `speaks_on_this` (asked with `?device=`) |
| `PUT /api/me/voice/speaker` | signed in | `{"device": uuid}` claims, `{"device": null}` ends it |
| `GET /api/voice/services/{id}/voices` | signed in, may use it | `[{id, name, language}]` |
| `POST /api/voice/announcements` | signed in | `{"device", "of": [{system, terminal, change}]}` → a reading. 409 if another device speaks; 204 if nothing is left to say |
| `POST /api/systems/{id}/terminals/{terminal}/reading` | owner, `object` | → a reading. 404 without an answer, with why |
| `POST /api/voice/readings/{id}/{piece}` | signed in, its owner | `audio/mpeg`. 402 the month is used up; 403; 404; 502, 503, 504 |
| `PUT /api/systems/{id}/terminals/{terminal}/voice` | owner, `object` | `speak` or `null` |
| `POST /api/voice/try` | signed in | `{"speak"}` → a reading of one sentence of ours |

A reading is `{"id", "pieces": 5}`, and with a voice of the device `{"pieces": 5, "texts": [...], "voice"}`, of which nothing is kept.

Admins: `GET`, `POST /api/admin/voice/services`, `PUT`, `DELETE …/{id}`, `POST …/{id}/test`, `GET /api/admin/voice/use?month=2027-01`; keys never come back, only `has_key`. The rules' routes get the new fields. `is_use` is false for announcements: they come by themselves and must not keep a session alive.

## Review focus

1. **Can text that was not filtered get out?** Every way to `speak`, and to `texts`.
2. **Can somebody have something of their own spoken** at the installation's cost: names of terminals (length!), many requests, pieces again and again?
3. **Is `agent_messages` obeyed** by the hook, by a file that is there already, by a reading that is in memory?
4. **What does the hook do** with an answer of 1 MB, a full `/dev/shm`, two turns that end at once, a link in place of its file? Is the report still written?
5. **Do two devices or two tabs ever speak**, or none, though one is on? A tab that crashes, a claim that moves during a sentence.
6. **Is it silent after Stop**, sign-out, leaving, dictation, an admin's "off"?
7. **Do the counts hold** at two pieces at once, at a cut, at a refusal?
8. **`memory.rs`:** sound that is passed on, and readings, within `OF_VOICE`.

## Tasks

1, 2, 3a, 3b, then 4; 5 after 3a; 6 after Bedrock and 3b; 7 the last. Useful after 4 with voices of the device, after 5 with ElevenLabs.

### 1. [ ] What is spoken

**Files:** `src/speech.rs`, `src/reports/excerpt.rs` (its functions for lines become `pub(crate)`; what it does stays), `src/lib.rs`.

No I/O, tests in the file. Names in an announcement: control and unseen characters out, 60 characters at most.

- `code_tables_and_addresses_are_named_and_not_read`: a table with each row of the spec's section 4.
- `what_looks_like_a_secret_is_not_read`: each beginning of a vendor's, made up so that `scan-secrets.sh` lets it through (put together from two parts); a private key; 20 letters and digits; "the password is …", "token: …", "API_KEY=…"; a commit ID. Not: "internationalization", "2026-12-26", "run_tests_and_build", a German word of 30 letters.
- `pieces_end_with_a_sentence`: none longer than 900 characters, nothing lost or doubled when put together, "e.g." and "3.14" do not end one, Japanese, 5,000 letters without a blank.
- `an_unclosed_block_of_code_stays_code`.
- `any_text_ends`: 15,000 random characters of `` `|*#[( `` and line ends, some hundred times, in time that grows with the length.
- `each_state_has_its_sentence`; `more_than_three_are_one_sentence`.

### 2. [ ] The last answer

**Files:** `src/reports.rs`, `src/reports/{hook.sh,look.sh}`, `tests/agents.rs`, `src/reports/tests.rs`, `web/e2e/reports/check.py`.

The hook gets `ANSWER`, 15000 or 0 as `LENGTH` is. After the report, on `Stop`, it writes `./TERMINAL.said` in the same way: a file of its own, then `mv -fT`. `UserPromptSubmit` leaves it: one may still listen while Claude goes on. One `jq` reads the input once and both come from that; the input is kept in a variable only if it is at most 1 MB.

`look.sh` takes `.said` away with the terminal, and with `off` all of them. It must not take it for a report: the listing that makes `R` lines sees only names that are an ID. `answer()` runs a small script as `claude` that goes into the folder with the same checks as the hook and prints the file, at most 60,000 bytes.

- `the_answer_is_there_after_the_turn`: 15,000 characters of 20,000; report as before.
- `off_leaves_no_answer`: at the next hook; at the next look, for one that is there; the page's reading is gone too (`drop_unwanted`).
- `a_link_is_not_followed`; `a_full_memory_does_not_harm_the_report`.
- `an_ended_terminal_leaves_none`.
- `look_is_as_quick_and_short_as_before` with 20 answers there.
- `check.py`, with the real Claude Code: `DO:long` and `DO:code`: the file has the whole answer; the hook's time is within its 2 s.

### 3a. [ ] Voice services, rules and counts

**Files:** `migrations/0026_reading.sql`, `src/voice.rs`, `src/routes/{voice,mod}.rs`, `src/crypto.rs`, where old rows of others are deleted today, `tests/{voice,access,crypto,db}.rs`.

As `backends.rs` does it: `version` against two admins, `None` for a key keeps it, another kind or region needs a new one. Sealed for ID, kind and region together; `check_key` learns the new table. Kind `aws` is refused with 400 until task 6.

- `the_strictest_of_several_groups_counts`: a table: none, one, two groups; `null`, `{a,b}`, `{b,c}` → `{b}`; 0 (no limit) and 600 → 600.
- `two_at_once_do_not_pass_the_limit`: 60 characters left, two of 40: one `UsedUp`.
- `what_was_given_back_goes_to_its_month`: begun in one month, given back in the next.
- `a_service_that_is_not_in_the_rule_is_not_told_apart_from_none`.
- `a_key_never_comes_back`; `a_new_region_needs_a_new_key`; `a_key_opens_only_in_its_row`.
- `old_numbers_go_after_13_months`; `a_deleted_person_leaves_none`; `only_admins`.
- `db.rs`: the way back from 0026.

### 3b. [ ] Readings, and ElevenLabs

**Files:** `src/readings.rs`, `src/voice.rs`, `src/voice/{speak,elevenlabs}.rs`, `src/routes/{voice,terminals,mod}.rs`, `src/memory.rs`, `src/lib.rs`, `tests/{voice_speak,readings,access,memory}.rs`, `tests/common/voice.rs`, `tests/voice_log.rs`.

ElevenLabs: `POST /v1/text-to-speech/{voice}/stream?output_format=mp3_44100_64`, and `enable_logging=false` if so set; body `text`, `model_id`. Speed is made in the browser (`playbackRate`), so it costs nothing to change. `VoiceId` is made only from the list. The answer must be `audio/mpeg`.

Sound is passed on by a body over a channel of one piece of 64 KiB, as dictation does the other way. 4 at a time, one for each person. If the browser goes away, the request to the voice service is dropped.

The fake speaks MP3: a file of a second's silence that the test makes, repeated. It checks path, query, header and body strictly, refuses what the documentation does not have, names its pages in a comment, and can refuse, redirect and break off in the middle.

- `the_page_cannot_say_what_is_spoken`: all routes with a `text` field: 400, and the fake saw nothing.
- `a_piece_is_counted_before_it_is_asked_for`: characters, not bytes; at the limit 402, the fake saw nothing; two at once pass it once.
- `a_refusal_is_given_back_and_a_cut_is_not`.
- `a_reading_is_its_owners`: another person, an admin: 404. After 10 minutes, and after a new one: 404. A third time the same piece: 404.
- `only_the_device_that_speaks_gets_announcements`: 409, and after claiming the other one.
- `an_announcement_is_made_of_what_the_service_knows`: a `change` that is over is left out; a system of another person: as if it were not there; 200 in one request: one sentence.
- `voices_come_from_the_list`: `../x`, one that is not in it: 400. The list is asked for once in an hour, and anew after the key was changed.
- `without_the_rule_there_are_only_voices_of_the_device`.
- `sound_is_passed_on_and_not_kept`: the browser has the first bytes before the fake has sent the last; `tests/memory.rs` with 4 at once.
- `what_is_read_is_nowhere`: a word of the test's own, in success and trouble: not in the log at `trace`, the database or the activity.
- `each_trouble_has_its_answer`; `a_redirect_is_not_followed`: the second server saw no key.
- `ending_a_terminal_forgets_its_voice`.

### 4. [ ] The page speaks

**Files:** `static/aloud.js`, `static/{agents.js,terminal.html,terminal.js,dictate.js,app.css}`, `src/routes/page.rs`, `tests/page.rs`, `web/e2e/page/tests.mjs`.

`aloud.js` has one queue and two mouths: `speechSynthesis`, and one `AudioContext`. `agents.js` calls it with what is new after each look, by `change`, as it does for the overview; `needsAgents()` is also true for the tab that speaks, and its time is `AGENTS_SOON` also when hidden. `x-in-front` stays true: hidden is not in front.

`hush()` is the one function that makes it silent: `cancel()`, `stop()` of the source, `abort()` of the fetch, the queue empty, a number raised so that what still comes is thrown away. It is called by Stop, sign-out, `leave()`, `pagehide`, the start of a recording, a message from another tab, a 403 or 409.

An utterance of the device is at most one sentence group of about 200 characters: Chrome is said to stop long ones.

In the test Chromium has no voices, so `speechSynthesis` is replaced before the page's scripts by one that writes down; `AudioContext` is the real one, with an `AnalyserNode` of the test's to see that there is sound.

- `it_is_off_until_somebody_switches_it_on`, and then says that it is on.
- `done_needs_you_and_failed_are_said_once`; not what was so when the page opened; not what is in front; not what is a minute old.
- `one_tab_speaks`: three tabs: one sentence; the one that speaks is closed: the next one does.
- `one_device_speaks`: two contexts of the browser.
- `stop_is_at_once`: silent within 250 ms by the `AnalyserNode`; the fake got no further request.
- `dictating_makes_it_silent`, and an announcement that comes meanwhile is dropped.
- `after_loading_again_it_asks_for_a_press`: with Chromium's autoplay policy on.
- `the_answer_is_read_in_pieces`: the next is asked for when the one before begins, not all at once.
- `a_voice_that_fails_offers_the_device`; `the_month_is_used_up`.
- `voices_that_are_not_of_the_device_are_not_offered`.
- `keys_and_status`: Ctrl+Shift+, ; focus goes to Stop and back; the status has no text of the answer; axe; 320 px.
- `no_policy_is_broken`.

### 5. [ ] For admins

**Files:** `static/{admin.html,voice-admin.js,app.css}`, `src/routes/voice.rs`, `web/e2e/page/tests.mjs`, `tests/voice.rs`.

The form of a voice service with **Test**; the new parts of a rule; the table of use. What is said before saving: where text goes and what the provider keeps, that names of terminals are in announcements, that all voices of the account can be used, and what the number costs at most: number × people × price, as an estimate with the prices' date in one constant.

- `a_group_can_be_kept_to_the_voices_of_the_device`; `one_service_is_enforced_by_being_the_only_one`.
- `the_strictest_counts_here_too`: all parts, on the page and in the answers.
- `switching_it_off_makes_it_silent`: at the next piece and the next announcement.
- `the_estimate_says_that_it_is_one`.

### 6. [ ] Amazon Polly

**Files:** `src/voice/polly.rs`, `src/voice.rs`, `src/aws/sts.rs` (a policy for voice), `static/voice-admin.js`, `tests/voice_polly.rs`, `tests/common/voice.rs`.

Credentials: `Sts::issue` with `polly:SynthesizeSpeech` and `polly:DescribeVoices`, the name `triple-c-voice`, kept until 5 minutes before its end, and kind `aws` is let through.

`POST /v1/speech`: `Engine`, `OutputFormat: mp3`, `Text`, `TextType: text`, `VoiceId`, and `LanguageCode` for a voice with several. `DescribeVoices` with the engine, all pages up to 10. The number that is counted becomes that of `x-amzn-RequestCharacters` if it is there and smaller.

400 with `ThrottlingException` is `Busy`; `TextLengthExceededException` cannot happen with 900 characters and is `NotUnderstood`; `EngineNotSupportedException` drops the list of voices.

- `the_request_is_signed_for_polly`: the fake checks it with the key it knows, and the session token.
- `the_policy_allows_two_things`.
- `only_voices_of_the_engine_are_offered`; custom ones only if `active`.
- `each_error_of_polly`: a table.
- `govcloud_has_its_hosts`.

### 7. [ ] README, and a look with real voices

**Files:** `web/README.md`.

A section "Reading aloud": voices, what is left out and that this is no promise, one device, what a browser allows, notifications for all else, costs and rules, the rights for Polly as a policy to copy, the way back from 0026.

By hand, by the controller: the trials of the spec's section 12 as far as there are keys, phones and browsers; first the filter with 50 real answers, as text. What could not be done is said in the pull request.
