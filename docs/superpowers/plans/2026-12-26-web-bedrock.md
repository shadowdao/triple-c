# Amazon Bedrock as a backend: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A backend of the kind `bedrock` can be chosen wherever the others can, and Claude Code in the terminal works with AWS credentials that last an hour and that it renews itself.

**Architecture:** `backends.rs` gets one more kind. A new module `aws/` signs and sends two calls of STS, finds the service's own identity, and writes the session policy. `bedrock.rs` joins the two: who may have credentials now, and which. A new route gives them to a terminal that proves itself with a credential of its own. `injection.rs` and `settings.rs` give the terminal what it needs to ask.

**Spec:** `docs/superpowers/specs/2026-12-26-web-bedrock-design.md`. It decides everything that is not said here.

## Global constraints

- **The key of a backend, and the service's own identity, never leave the service.** Terminals get only what STS gave out for them.
- **No credentials without a session policy** made from the backend's row as it is at that moment. If the policy cannot be made, there are none.
- **Nothing takes the place of a Bedrock backend that cannot be used**: no other AWS login, no Claude, and no server that a settings file names.
- Each request for credentials asks the database anew, with `backends::usable_by`. Credentials that were given out are kept only in memory, for the terminal that got them and for the `version` of the backend they were made from, and are given again only after that question.
- No secret in arguments, `--settings`, logs, errors, the activity log or `Debug`. An `AccessKeyId` of temporary credentials may be in the log, and in nothing else.
- What AWS says goes to the log. A person reads only sentences of ours.
- No database connection is held while STS or the metadata service is asked.
- Hosts are built from a checked region or are constants. No request, row or variable names a host. Only tests can lead them elsewhere, in code.
- The other three kinds, and Bedrock secrets, do what they do today. Tests that exist for them are not changed, but for lists of all kinds or routes.
- One new direct dependency, `hmac = "0.13"`, which the lock file has already. No other. `web/server/Cargo.lock`, `web/connector/Cargo.lock` and `web/e2e/Cargo.lock` are updated together, and no version in them changes.
- No change in the connector, the agent, the image, the template, `app/` or `container/`.
- Migration `0022_bedrock.sql`; if another branch takes the number first, this one is renumbered at the merge.
- Tests first. Each check that is new is taken out once in a scratch copy, and the report names the test that fails then. No test gives a slow machine less than two seconds. Own Postgres container, `cargo -j 4 --locked`, never `prlimit --as`, `cargo fmt --check`, `clippy -D warnings`, and the tests of `backends`, `bedrock` and `injection` once more under `ulimit -Sn 1024`.
- **No test and no implementer contacts AWS.** Fakes listen on this machine.
- Public repository: invented keys that say so (`AKIAFAKE…`), the account `123456789012` of AWS's own examples, `192.0.2.x`.

## Built at the same time as snapshots

Snapshots has migration 0021 and is merged first; then this branch takes `main` in. In files that both touch: add, do not move or reformat.

| File | Snapshots | Here | Task |
| --- | --- | --- | --- |
| `src/lib.rs` | A field, modules | Fields, modules | 2, 4 |
| `src/platforms.rs` | One line | `memory_url` becomes a use of one function for both paths | 4 |
| `src/memory.rs`, `src/config.rs` | Perhaps | One more use in the sum; one variable | 2, 3, 4 |
| `src/routes/mod.rs` | Routes in the table | One route, one kind of access | 4 |
| `tests/db.rs` | `the_newest_migration_can_be_taken_back` | The same test for 0022 | 1 |
| `tests/access.rs`, `tests/tokens.rs` | Lists of routes | One route more; a backend's body | 1, 4 |
| `web/terraform/internal/service/things.go` | Limits | `Backend` | 7 |
| `web/e2e/page/tests.mjs` | Its page | The form of a backend | 6 |
| `static/app.css` | Its page | Only if nothing there fits | 6 |
| `web/README.md`, `web/terraform/README.md`, `web/proxmox/README.md` | Its sections | Its sections | 7, 8 |

**The test in `tests/db.rs`** goes back from "the newest" migration. Whoever merges second makes it one test for each number, where that for 0021 first goes back from 0022, and the README says the same: 0022 first, then 0021. Everything else here is in files that snapshots does not touch.

## Interfaces

```sql
-- 0022_bedrock.sql
ALTER TABLE backends ADD COLUMN region text, ADD COLUMN role_arn text;
ALTER TABLE backends DROP CONSTRAINT backends_kind_check;
ALTER TABLE backends ADD CONSTRAINT backends_kind_check
    CHECK (kind IN ('ollama_cloud', 'ollama', 'compatible', 'bedrock'));
ALTER TABLE backends ADD CONSTRAINT backends_bedrock CHECK (
    (kind = 'bedrock') = (region IS NOT NULL)
    AND (role_arn IS NULL OR kind = 'bedrock')
    -- Without a key the service uses its own identity, which is for no user's own backend.
    AND (kind <> 'bedrock' OR sealed IS NOT NULL OR (role_arn IS NOT NULL AND scope <> 'user'))
);

-- The backend for which a terminal may ask for AWS credentials. Null for one of the shared
-- memory. No foreign key: if the backend is gone, there is nothing to ask for.
ALTER TABLE terminal_credentials ADD COLUMN backend_id uuid;
-- One for the memory and one for each backend. As it was, a terminal could not have both.
ALTER TABLE terminal_credentials DROP CONSTRAINT terminal_credentials_one_each;
ALTER TABLE terminal_credentials ADD CONSTRAINT terminal_credentials_one_each
    UNIQUE NULLS NOT DISTINCT (system_id, terminal, backend_id);
```

What else counts on one row for each terminal: nothing in `src/`. `withdraw`, `ended`, `withdraw_all`, `withdraw_others` and `prune` delete by system, terminal or age, so they take both. `find` asks by hash. In the tests, `tests/notes.rs` reads one owner for a terminal as a single value and `web/e2e/memory/service.py` counts rows; both have only terminals without Bedrock, and get `AND backend_id IS NULL` in task 4 so that this stays true. The way back of 0019 in the README drops the whole table.

**Going back to the version before**, as long as no later migration was applied. Stop the service, and with `psql -v ON_ERROR_STOP=1`:

```sql
BEGIN;
DELETE FROM terminal_credentials WHERE backend_id IS NOT NULL;
ALTER TABLE terminal_credentials DROP CONSTRAINT terminal_credentials_one_each;
ALTER TABLE terminal_credentials DROP COLUMN backend_id;
ALTER TABLE terminal_credentials ADD CONSTRAINT terminal_credentials_one_each
    UNIQUE (system_id, terminal);
DELETE FROM backends WHERE kind = 'bedrock';
ALTER TABLE backends DROP CONSTRAINT backends_bedrock, DROP COLUMN region, DROP COLUMN role_arn;
ALTER TABLE backends DROP CONSTRAINT backends_kind_check;
ALTER TABLE backends ADD CONSTRAINT backends_kind_check
    CHECK (kind IN ('ollama_cloud', 'ollama', 'compatible'));
DELETE FROM _sqlx_migrations WHERE version = 22;
COMMIT;
```

Bedrock backends are lost with it, and their keys. Systems that had one say that it is gone.

```rust
// aws.rs: no knowledge of backends, users or terminals
pub struct Region(String);                          // parse(): commercial and GovCloud only
impl Region { pub fn partition(&self) -> Partition; pub fn sts_host(&self) -> String; }
pub enum Partition { Aws, UsGov }                   // as_str(): "aws", "aws-us-gov"
pub struct AccessKey { pub id: String, secret: Zeroizing<String> }   // parse("AKIA…:…")
pub struct Session { pub id: String, pub secret: Zeroizing<String>, pub token: Zeroizing<String>, pub ends: DateTime<Utc> }
pub struct RoleArn(String);
pub struct Model { … }                              // parse(&str, &Region): the three forms, at most 150 characters, `[1m]` cut off for the policy
/// At most 2,048 characters for all that `Model::parse` lets through.
pub fn session_policy(region: &Region, models: &[Model]) -> String;

// aws/sign.rs
/// `ToSign` has the name of the AWS service, host, path, the headers and the body, and nothing of STS.
/// With a session token the header `x-amz-security-token` is signed too.
pub(super) fn authorization(request: &ToSign<'_>, by: &Signer<'_>, at: DateTime<Utc>) -> String;

// aws/sts.rs
pub struct Sts { … }                                // one client, 4 places
pub enum Way<'a> {
    Key(&'a AccessKey),                             // GetFederationToken
    KeyAndRole(&'a AccessKey, &'a RoleArn),
    OwnAndRole(&'a RoleArn),
}
pub enum Refusal { KeyUnknown, RoleRefused, NotAllowed, RegionOff, Clock, PolicyTooLarge, NoIdentity, Unreachable, Other }
impl Refusal { pub fn sentence(self) -> &'static str; }
impl Sts {
    /// `elsewhere` only in tests: one address for STS and one for the metadata, and the time for each request.
    pub fn new(ecs: Option<EcsPath>, elsewhere: Option<Elsewhere>) -> anyhow::Result<Sts>;
    /// `whose`: the owner, whose ID is the name at AWS, and the backend; no one of them gets all
    /// places. Always for 3600 seconds. `policy` is any text: it knows nothing of Bedrock.
    pub async fn issue(&self, region: &Region, way: Way<'_>, policy: &str, whose: For) -> Result<Session, Refusal>;
}
pub struct For { pub person: Uuid, pub backend: Uuid }

// aws/own.rs
pub struct EcsPath(String);                          // `Config.ecs_path`, checked at the start
pub(super) struct Own { … }                         // ECS, then EC2 with IMDSv2; kept until 5 minutes before its end

// bedrock.rs
/// The backend, if `owner` may use it at `now`: the only place that decides it. Not found, blocked and
/// late are told apart only for the start of a terminal, by `injection.rs` as with other backends. Agents that work while
/// nobody is signed in get a function of their own beside it, later.
pub async fn may_use(db: impl PgExecutor<'_>, owner: Uuid, backend: Uuid, now: DateTime<Utc>) -> anyhow::Result<Option<Usable>>;
/// The credentials for one that may: kept ones or new ones. It asks nobody's rights.
pub(crate) async fn issue(state: &AppState, by: &TerminalOnAws, backend: &Usable, now: DateTime<Utc>) -> Result<Arc<Session>, Problem>;
/// Whoever asks is `auth::TerminalOnAws { terminal, system, owner, backend, hash }`.
/// What Claude Code runs for credentials.
pub const COMMAND: &str;
/// `AppState.sessions`: at most 100 and 400 KiB, the oldest make room.
pub struct Sessions { … }
/// Right before a terminal starts, as `notes::give`: asks once, keeps what it got for
/// the first request of the terminal, and adds the terminal's credential.
pub(crate) async fn give(state: &AppState, system: &System, terminal: TerminalId, kind: Kind, given: &mut Injected)
    -> Result<(), ApiError>;                         // a shell's refusal is in `given.backend_problem`

// backends.rs
pub enum Kind { OllamaCloud, Ollama, Compatible, Bedrock }
// Fields and Backend get `region: Option<String>, role_arn: Option<String>`.
// `address` of a Bedrock backend is made of the region. The key is sealed for `backend:{id}:bedrock:{partition}`.

// injection.rs
// Injected gets `pub bedrock: Option<Uuid>`, and nothing else of the backend: `give` adds the rest.
pub const RESERVED_BY_BEDROCK: [&str; 12];          // in addition to RESERVED_BY_BACKEND: the spec, section 6

// settings.rs
// Start gets `pub aws: Option<Vec<(&'static str, String)>>`: the variables that are not secret, and where
// Bedrock is. arguments() then puts `awsCredentialExport` and an empty `awsAuthRefresh` into the one `--settings`,
// and them into its `env`, with an empty text for each name that is withheld and not set, and for
// `AWS_ENDPOINT_URL`, beside the options of the user that are there.
```

| Route | Access | Body, answer |
| --- | --- | --- |
| `POST /api/backends`, `PUT /api/backends/{id}` | as today | also `region`, `role_arn`; for `bedrock` no `address`. A `PUT` of a Bedrock backend without the field `role_arn` is 400: it may be `null`, not forgotten |
| `GET /api/backends` | as today | also `region`, `role_arn`, both `null` for other kinds |
| `GET /aws-credentials` | `Access::AwsCredentials` (new): `Authorization: Bearer tcwb_…` | the JSON of the spec, section 3, with `no-store`. 401 for a wrong proof, 403 if the owner may not have them, 429, 503 if AWS does not answer. The body of a refusal has no more than the others here |

## Review focus

1. Can a request get credentials for a backend that its owner may not use now, or for another terminal's?
2. Can any text from a row change the session policy's meaning? Is every way to credentials without a policy closed?
3. Can a person who is no admin make the service use its own identity, or a role of their choice with it?
4. Is there a path where Claude Code falls back to another login, or a settings file leads it to another server? Which key signs then?
5. Is a key, a session or a proof in a log, argument, error or `Debug`?
6. Can kept credentials be given to another terminal, after access was taken away, or for an older row of the backend?
7. Do terminals with other backends or a Bedrock secret get exactly what they got before?

## Tasks

1 and 2 do not need each other. 3 needs 2. 4 needs 1 and 2. 5 needs 4. 6 and 7 need 1. 8 comes after them, then 9. 1 to 3 can be built beside snapshots; 4 and 5 better after it is merged. 10 needs none of them but 1, and may be a pull request of its own.

### 1. [x] The kind, its fields and its key

**Files:** `migrations/0022_bedrock.sql`, `src/backends.rs`, `src/routes/backends.rs`, `src/aws.rs` (only `Region`, `Partition`, `RoleArn`, `AccessKey::parse`, `Model::parse`), `src/lib.rs` (the module), `tests/{backends,db,tokens}.rs`.

Until task 5 a terminal with such a backend gets `Backend::Gone` with "Bedrock is not ready yet", so that no half of it is merged into use.

- `a_bedrock_backend_is_saved_and_shown`: each scope; the address is made of the region; the key is nowhere in the answer or the activity log; of a user's own the log has kind and address only.
- `what_a_region_can_be`: `us-east-1`, `eu-central-2`, `us-gov-west-1` are good. `cn-north-1`, `eusc-de-east-1`, `us-iso-east-1`, `US-EAST-1`, `us-east-1.example.com`, `us-east-1/`, an empty one: 400 with the sentence for it.
- `what_a_model_can_be`: the three forms, each with and without `[1m]`. Refused: `claude-opus-5-6` (the sentence says how Bedrock calls it), an ARN of another region, partition or service, `*`, `?`, `$`, `"`, a provisioned model, more than 150 characters.
- `what_a_key_can_be`: `AKIA…:…`. Refused with their own sentences: `ASIA…`, a Bedrock API key, one without a colon.
- `a_role_alone_is_only_for_shared_backends`: 400 for a user's own, also for an admin's; and removing the key of one's own with a role. Neither key nor role: 400.
- `managers_of_a_team_cannot_add_or_change_one`: 403 as for `ollama`; the same through a token with the area `backends`, which may.
- `another_region_keeps_the_key_and_another_partition_does_not`: and from `compatible` to `bedrock` and back the key must be entered again. The key does not open for the other partition.
- `a_change_without_the_role_field_is_refused`, and for the other kinds a body as version 0021 sent it works as before.
- `tests/db.rs`: the way back above, on a database with backends of each kind and credentials of both sorts; the others are as before; the migration can be applied again. The constraint refuses each wrong row by itself.
- `a_terminal_can_have_a_credential_of_each_sort` (`tests/db.rs`): one for the memory and one for a backend; a second of either is refused; after the way back a second one of any sort is.

### 2. [x] STS and the session policy

**Files:** `src/aws/{sign,sts,policy}.rs` (new), `src/aws.rs`, `src/lib.rs` (`AppState.sts`), `src/memory.rs`, `Cargo.toml`, the three lock files, `tests/common/aws.rs` (new), `tests/aws.rs` (new), `tests/aws_log.rs` (new), `web/README.md` (the table under "Memory").

One `reqwest` client like that of `push/client.rs`: https only, no proxy, no redirects, no pool. 5 seconds each, a second try after no answer or a 5xx, never after a 4xx. Answers up to 64 KiB. Of the XML only the text between known tags is taken; a missing one is `Other`. `ends` comes from the answer. `memory.rs` counts the sockets of the 4 places, and shows that the rest of a call is no more than the answer of the request that needs it.

The fake STS checks the signature **by computing it itself**, in code of its own that shares nothing with `sign.rs`. It keeps each call's parameters, and can answer with each error code, slowly, not at all, with a cut or too long body.

- `the_signature_is_that_of_aws_own_examples`: `post-x-www-form-urlencoded` and `post-sts-header-before` (with `x-amz-security-token`) of [AWS's published suite](https://github.com/awslabs/aws-c-auth/tree/main/tests/aws-signing-test-suite/v4), with their values as constants: canonical request, text to sign, signature.
- `a_key_alone_asks_for_a_federation_token`: the action, 3600 seconds, a name of 32 characters, a policy; with a role it is `AssumeRole`, the ARN and the same name.
- `every_call_has_a_policy`: `Way` in each form.
- `the_policy_allows_only_what_was_chosen`: read as JSON and judged by a small matcher in the test: the chosen profile, its models in another region only with the condition; not another profile, the same model without a profile, another action, another account's application profile. For the three forms, one model and two.
- `the_longest_policy_fits`: both models as long as `Model::parse` allows, of each form, in GovCloud.
- `each_refusal_has_its_sentence`: the table of the spec, section 9. An unknown code gives `Other`.
- `a_wrong_clock_is_no_wrong_key`: `SignatureDoesNotMatch` with each of the two messages in AWS's own form, against the same code with its usual message.
- `a_second_try_only_without_an_answer`, `an_answer_that_is_too_long_is_none`, `no_more_than_four_at_a_time`, `who_gets_no_place_is_told_so`.
- `nothing_of_it_is_in_a_log`: key, secret, token and `Authorization` for each refusal, also in `Debug` of every type.

### 3. [x] The service's own identity

**Files:** `src/aws/own.rs` (new), `src/aws/sts.rs`, `src/config.rs` (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`), `tests/aws.rs`, `tests/common/aws.rs`.

Asked for only by `Way::OwnAndRole`. With the ECS variable only ECS is asked, otherwise only EC2: `PUT /latest/api/token`, the role's name, its credentials. 2 seconds each, answers up to 64 KiB. The variable must be a path that begins with one `/`. Two that ask at once lead to one request. A refusal of `ExpiredToken` drops what is kept, and one more try follows.

- `ecs_is_asked_at_its_address`, `ec2_is_asked_with_a_token`: without the token the fake answers 401.
- `it_is_kept_until_five_minutes_before_its_end`.
- `without_an_identity_the_backend_needs_a_key`: nobody answers, 404, an empty name: `NoIdentity` within 5 seconds.
- `nobody_is_asked_for_a_backend_with_a_key`.
- `the_variable_cannot_name_another_host`: `//192.0.2.1/x`, `http://…`, `@192.0.2.1`.

### 4. [x] Credentials for a terminal

**Files:** `src/auth/{mod,terminal}.rs`, `src/bedrock.rs` (new: `may_use`, `issue`, `Sessions`), `src/memory.rs` (100 times 4 KiB for the kept ones; see the design, section 8, for what is left), `src/routes/{mod,limit}.rs`, `src/routes/aws.rs` (new), `src/platforms.rs` (`memory_url` becomes a use of one function for both paths), `src/lib.rs`, `tests/bedrock.rs` (new), `tests/{access,mcp,notes_start}.rs`.

`terminal::create` takes the backend, and the prefix follows from it. The one query of `find` stays; for the memory it adds `backend_id IS NULL`, for this route `IS NOT NULL`. All `withdraw…` and `prune` stay as they are and cover both. The new route has an `AgentLimit` of its own, does not go through `mcp::enter`, and counts among `is_for_machines`. 120 requests a minute for one terminal, 60 requests to STS a minute for one person. The log line: terminal, system, `AccessKeyId`, end.

- `a_terminal_gets_credentials_for_its_backend`: both `Token` and `SessionToken`, `no-store`, and the policy that the fake STS got is that of the backend.
- `the_two_credentials_do_not_open_each_others_route`, and no session, API token or connector opens this one. `Origin` or `Cookie`: 403.
- `it_ends_at_once`, one case each: terminal ended, system off, system given away, owner blocked, backend removed, out of the team, 8 days after the last sign-in (and good again after a new one), 30 days old. In each STS is **not** asked.
- `a_new_key_counts_for_a_terminal_that_is_open`, at once, although the old credentials are kept; a changed model is in the next policy.
- `the_last_credentials_are_given_again`: 100 requests in a row lead to one at STS; with 29 minutes left there are new ones. **In each case of `it_ends_at_once` with kept credentials too**: none are given.
- `who_asks_again_at_once_gets_new_ones`: a second request within a minute when the kept ones are older than a minute; not when they are younger.
- `kept_credentials_are_for_one_terminal`: another terminal of the same person and backend gets its own. The 101st takes the place of the oldest. (The last is `the_oldest_make_room` in `src/bedrock.rs`: 400 new terminals at once are more than the limit on unknown proofs lets in.)
- `who_asks_too_often_waits`: one terminal after 120 requests, while another of the same person goes on; one person after 60 at STS over two systems, while another person goes on.
- `a_terminal_with_memory_and_bedrock_has_both`: opened with the usual settings, both routes answer it; ended, neither does.
- `no_connection_to_the_database_is_held_meanwhile`: 4 requests wait at a slow STS, and 8 for a place, and `/api/me` answers.
- `aws_does_not_answer`: 503 with `Retry-After`; `wrong_key_at_aws`: 403; neither body says more than the other refusals here.

### 5. [x] The terminal

**Files:** `src/injection.rs`, `src/bedrock.rs` (`give`), `src/backends.rs` (`models`), `src/settings.rs`, `src/routes/terminals.rs`, `src/machines/set_up.rs`, `tests/bedrock_start.rs` (new), `tests/{backends,injection_log}.rs`, `web/e2e/bedrock` (new).

`give` runs right before `terminals::create`, for shells and the set-up terminal too, and before that of the shared memory. All that a terminal has of the backend is looked up there again, so it is what the credentials are for. It calls `may_use` and `issue` once, and what comes is kept for the terminal. A refusal: `BackendUnavailable` for Claude, `backend_problem` for a shell, which then gets none of the backend's variables. A platform with `connect_ca` is such a refusal. The credential is withdrawn if the terminal does not start, by the code that is there. The two variables count in the size of all values.

- `what_a_terminal_with_bedrock_has`: exactly the variables of the spec, section 3, and for Claude the command in the one `--settings`, together with the memory's permissions. A shell has no arguments.
- `nothing_secret_is_in_the_arguments`.
- `no_settings_file_leads_elsewhere`: `env` of `--settings` has each value that is set and an empty text for each other name of `RESERVED_BY_BACKEND` and `RESERVED_BY_BEDROCK` and for `AWS_ENDPOINT_URL`, but not the proof; `awsAuthRefresh` is empty and the two addresses of Bedrock are the region's; a user's option that is a variable is still there; none of the names is one that `Effective::file` writes into the enforced file. `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` and `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` are not there, not even empty, or the AWS CLI finds nothing.
- `the_command_prints_what_the_service_answers`: the real text in the real `sh` against the running service, with a `HOME` whose `.curlrc` names another host. `jq` reads the result.
- `tests/aws_command.rs` has the command by itself since task 4 (`it_always_prints_one_whole_answer`). Here: that `awsCredentialExport` is `bedrock::COMMAND`, and its words in the environment are what the command reads.
- `web/e2e/bedrock/run.sh` (by hand, in the image with the real Claude Code and stand-ins for Bedrock and this service, without a network): next to 15 ways to have a login for AWS, the key ID in the `Authorization` of each request, and where it went. The same if the service refuses, in tmux, and without such a backend. It starts Claude Code with `start.json`, which `what_a_terminal_with_bedrock_has` compares with what the service makes.
- `a_wrong_key_is_known_before_claude_opens`: 409 with the sentence, no terminal and no credential left; the shell opens and says it.
- `secrets_beside_bedrock`: the 12 names are withheld with a reason; `AWS_ACCESS_KEY_ID` and `AWS_PROFILE` are not; the Bedrock secret and an API key are.
- `the_other_backends_are_as_before`: `AWS_REGION` as a secret reaches a terminal with Ollama. `a_bedrock_secret_is_as_before`, with Claude as backend.
- `one_terminal_with_bedrock_and_one_with_claude`, by the choice for a single terminal.

### 6. [x] The page

**Files:** `static/backends.js`, `static/variables.js` (the sentence at a Bedrock secret), `web/e2e/page/tests.mjs`, `static/app.css` only if needed.

"Amazon Bedrock" as fourth type, for whoever may choose types. Fields: Region; the two models with a hint how Bedrock calls them, such as `us.anthropic.…`; "How this service signs in to AWS" with "With an access key" and, only for shared ones, "With the AWS role of this service"; the key's two fields, joined with a colon; the role's ARN, optional with a key. `seenOf`, `entered`, the asking for the key again and the warnings know the new fields.

Texts: "Systems get temporary access that ends after an hour and is only for these models." At a change: "Terminals that are open lose access within an hour if region or model change." At a removal, instead of the sentence that they keep the key: "Terminals that are open lose access within an hour." For shared ones: "Claude Code stops for whoever has not signed in here for 7 days."

- Adding with a key, with a key and a role, with a role; changing without entering the key; another partition asks for it; the errors of task 1 stand at their form.
- 320 px, keyboard, names for a screen reader, light and dark, as the tests for the other types do.
- As built, also: what it costs and whom, what AWS sees with one's own ID, when access ends, and the gap with an own login, in the form before anything is entered, and the gap where a backend is chosen; steps for the AWS console, and the policies to copy, made from what is entered. They say what `session_policy` in `aws/policy.rs` does: change both.
- `variables.js`: at a Bedrock secret "It is in the terminal as it is. A backend keeps it here instead", with a link. No other change.

### 7. [x] Terraform

**Files:** `web/terraform/internal/provider/backend.go`, `internal/service/things.go`, their tests, the example and `web/terraform/README.md`.

`region` and `role_arn`, both optional, needed or refused by kind as in the service. `key` stays one text, with `ACCESS_KEY_ID:SECRET_ACCESS_KEY` in its description. `isElsewhere` compares the partition for Bedrock. `Read` drops the address, as for Ollama Cloud. An older service that does not know the kind gives its own error.

- Create, change of model, region and role, import, removal; `key_version` is asked for from the commercial partition to GovCloud and not between two regions; a role without a key makes no plan with a key; a second plan is empty.

### 8. [ ] README

**Files:** `web/README.md`, `web/proxmox/README.md`.

A section "Amazon Bedrock": what is needed once in the account (form, subscription, data retention); three ready policies and trust policies, for the key alone, the key and a role, and the role on EC2 or ECS, each with the smallest rights and with `123456789012`; the hop limit of 2; that a key of the account's root user must not be used; that the service's own identity may take on only roles by name, and why (a token for backends can add one); that systems of a person can use a backend from elsewhere for an hour; what root in a system can do; the table of how fast access ends, and the `Deny` for "now"; who it was, from the ID to the person and from the `AccessKeyId` to the terminal; Claude Code's messages, and why CloudTrail shows older models as refused; `claude` in a shell, `~/.aws` and `claude --bg`; ways out through a firewall, and `/aws-credentials` beside `/mcp` at every place that speaks of proxies; that GovCloud was never tried. The way back from 0022. The sentence "Bedrock credentials work only as a user's own" points here.

- Every policy in it is read by a test and is JSON; the variables in it are those of the code.

### 9. [ ] Live, by the controller

Only after the user has agreed and given what is listed; never by an implementer. Costs are a few short answers.

**From the user:** an AWS account in which Anthropic's form was sent in; a region; a `us.` or `eu.` and a `global.` profile and, if wanted, an application inference profile; an IAM user made with the README's policy, and a role that trusts it; the key, entered by the user on the page. For the role alone: an EC2 instance or ECS task on which a test of the service can run.

1. A key alone: open a terminal, ask something. Then a key and a role. Then `global.` and the application profile.
2. With the credentials that a terminal got: another model, another region, `s3 ls`, `iam get-user`. All must be refused.
3. An interactive session for 70 minutes: its next answer comes without a word, and the log shows a second issue. CloudTrail shows whether it asked for models that were not chosen.
4. Remove the backend: a new terminal does not open; the open one ends within the hour. The time is noted.
5. A wrong secret, a role that does not trust, a region that is off, a model without access: the words are compared with the README and its table corrected.
6. CloudTrail and the next day's cost report show the person's ID.
7. The role on EC2 or ECS, when there is one. Until then the README says that it was not tried.

Afterwards the user removes the key in AWS.

### 10. [x] Only these backends

May be a pull request of its own; the spec, section 12, decides. Its migration takes the next free number.

**Built differently:** the migration is 0028. Rules are for single users too. They are named by `?everybody`, `?group=` or `?user=` with `PUT` and `DELETE`, without `POST` and IDs, and their `version` is made from their content, as for limits, so the table has no such column. A group's rule has a `name`. `GET /api/me/backend-rule` is new. The migration and `rules.rs` are the reference, not what follows here.

**Files:** a migration, `src/backends/rules.rs` (new), `src/backends.rs` (`usable_by`, `choose`), `src/injection.rs`, `src/bedrock.rs` (`may_use`), `src/routes/backend_rules.rs` (new), `src/routes/{mod,terminals}.rs`, `static/{admin,backends}.js`, `web/terraform` (`triplec_backend_rule`), README, `tests/backend_rules.rs` (new), `tests/{access,tokens,authority}.rs`.

```sql
CREATE TABLE backend_rules (
    id           uuid PRIMARY KEY,
    -- Null: everybody.
    oidc_group   text,
    own_backends boolean NOT NULL,
    own_keys     boolean NOT NULL,
    claude_login boolean NOT NULL,
    version      bigint NOT NULL DEFAULT 1,
    CONSTRAINT backend_rules_one_each UNIQUE NULLS NOT DISTINCT (oidc_group)
);
CREATE TABLE backend_rule_backends (
    rule_id    uuid NOT NULL REFERENCES backend_rules ON DELETE CASCADE,
    backend_id uuid NOT NULL REFERENCES backends ON DELETE CASCADE,
    PRIMARY KEY (rule_id, backend_id)
);
```

```rust
/// What the rules leave to a user. `None`: no rule applies.
pub struct Allowed { pub backends: HashSet<Uuid>, pub own_backends: bool, pub own_keys: bool, pub claude_login: bool }
pub async fn of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Option<Allowed>>;
```

`GET`, `POST /api/backend-rules`, `PUT`, `DELETE /api/backend-rules/{id}`: admins only, with `version` as for limits. `GET /api/backends` says of each whether the person may use it.

- `without_a_rule_nothing_changes`: the tests that exist for backends and injection, unchanged.
- `only_what_a_rule_names_can_be_used`: choosing, opening with the system's and with a chosen backend, and `GET /aws-credentials` with kept credentials; for a person, for a group, for everybody.
- `two_teams_have_the_backends_of_both`, `each_permission_needs_all_rules`.
- `an_empty_rule_allows_none`: also after its last backend was removed.
- `own_keys_stay_out`: Anthropic key, Bedrock secret and each reserved variable of a person, with a reason; a shared key still arrives.
- `claude_without_a_login_of_ones_own`: "Claude" opens only with a shared key.
- `a_rule_counts_for_what_was_chosen_before`: no Claude Code, a sentence, no other backend; a shell opens. When the rule goes, it works again.
- `who_may_set_a_rule`: admins, tokens of an area of its own; not managers.
- The page says that it is no limit of the network, and leads to the README's section on that.
