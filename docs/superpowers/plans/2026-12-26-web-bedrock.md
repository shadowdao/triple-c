# Amazon Bedrock as a backend: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A backend of the kind `bedrock` can be chosen wherever the others can, and Claude Code in the terminal works with AWS credentials that last an hour and that it renews itself.

**Architecture:** `backends.rs` gets one more kind. A new module `aws/` signs and sends two calls of STS, finds the service's own identity, and writes the session policy. `bedrock.rs` joins the two: who may have credentials now, and which. A new route gives them to a terminal that proves itself with a credential of its own. `injection.rs` and `settings.rs` give the terminal what it needs to ask.

**Spec:** `docs/superpowers/specs/2026-12-26-web-bedrock-design.md`. It decides everything that is not said here.

## Global constraints

- **The key of a backend, and the service's own identity, never leave the service.** Terminals get only what STS gave out for them.
- **No credentials without a session policy** made from the backend's row as it is at that moment. If the policy cannot be made, there are none.
- **Nothing takes the place of a Bedrock backend that cannot be used**: no other AWS login, no Claude.
- Each request for credentials asks the database anew, with `backends::usable_by`. Credentials that were given out are not kept anywhere.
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
```

**Going back to the version before**, as long as no later migration was applied. Stop the service, and with `psql -v ON_ERROR_STOP=1`:

```sql
BEGIN;
DELETE FROM terminal_credentials WHERE backend_id IS NOT NULL;
ALTER TABLE terminal_credentials DROP COLUMN backend_id;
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
pub struct Model { … }                              // parse(&str, &Region): the three forms, `[1m]` cut off for the policy
/// At most 2,048 characters for all that `Model::parse` lets through.
pub fn session_policy(region: &Region, models: &[Model]) -> String;

// aws/sign.rs
pub(super) fn authorization(request: &ToSign<'_>, by: Signer<'_>, at: DateTime<Utc>) -> String;

// aws/sts.rs
pub struct Sts { … }                                // one client, 8 places
pub enum Way<'a> {
    Key(&'a AccessKey),                             // GetFederationToken
    KeyAndRole(&'a AccessKey, &'a RoleArn),
    OwnAndRole(&'a RoleArn),
}
pub enum Refusal { KeyUnknown, RoleRefused, NotAllowed, RegionOff, Clock, NoIdentity, Unreachable, Other }
impl Refusal { pub fn sentence(self) -> &'static str; }
impl Sts {
    /// `name`: the owner's ID, 32 hex digits. Always for 3600 seconds.
    pub async fn issue(&self, region: &Region, way: Way<'_>, policy: &str, name: &str) -> Result<Session, Refusal>;
}

// aws/own.rs
pub(super) struct Own { … }                         // ECS, then EC2 with IMDSv2; kept until 5 minutes before its end

// bedrock.rs
/// What `owner` may have from this backend at `now`. Not found, blocked and late are told apart only
/// for the start of a terminal, as with other backends.
pub async fn issue(state: &AppState, owner: Uuid, backend: Uuid, now: DateTime<Utc>) -> Result<Session, Problem>;
/// Right before a terminal starts, as `notes::give`: asks once, and adds the credential of the terminal.
pub(crate) async fn give(state: &AppState, system: &System, terminal: TerminalId, kind: Kind, given: &mut Injected)
    -> Result<Option<&'static str>, ApiError>;

// backends.rs
pub enum Kind { OllamaCloud, Ollama, Compatible, Bedrock }
// Fields and Backend get `region: Option<String>, role_arn: Option<String>`.
// `address` of a Bedrock backend is made of the region. The key is sealed for `backend:{id}:bedrock:{partition}`.

// injection.rs
// Injected gets `pub bedrock: Option<Uuid>`.
pub const RESERVED_BY_BEDROCK: [&str; 12];          // in addition to RESERVED_BY_BACKEND: the spec, section 6

// settings.rs
// Start gets `pub aws: bool`: arguments() then puts `awsCredentialExport` into the one `--settings`.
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
4. Is there a path where Claude Code falls back to another login?
5. Is a key, a session or a proof in a log, argument, error or `Debug`?
6. Do terminals with other backends or a Bedrock secret get exactly what they got before?

## Tasks

1 and 2 do not need each other. 3 needs 2. 4 needs 1 and 2. 5 needs 4. 6 and 7 need 1. 8 comes after them, 9 is the last.

### 1. [ ] The kind, its fields and its key

**Files:** `migrations/0022_bedrock.sql`, `src/backends.rs`, `src/routes/backends.rs`, `src/aws.rs` (only `Region`, `Partition`, `RoleArn`, `AccessKey::parse`, `Model::parse`), `src/lib.rs` (the module), `tests/{backends,db,tokens}.rs`.

Until task 5 a terminal with such a backend gets `Backend::Gone` with "Bedrock is not ready yet", so that no half of it is merged into use.

- `a_bedrock_backend_is_saved_and_shown`: each scope; the address is made of the region; the key is nowhere in the answer or the activity log; of a user's own the log has kind and address only.
- `what_a_region_can_be`: `us-east-1`, `eu-central-2`, `us-gov-west-1` are good. `cn-north-1`, `eusc-de-east-1`, `us-iso-east-1`, `US-EAST-1`, `us-east-1.example.com`, `us-east-1/`, an empty one: 400 with the sentence for it.
- `what_a_model_can_be`: the three forms, each with and without `[1m]`. Refused: `claude-opus-5-6` (the sentence says how Bedrock calls it), an ARN of another region, partition or service, `*`, `?`, `$`, `"`, a provisioned model.
- `what_a_key_can_be`: `AKIA…:…`. Refused with their own sentences: `ASIA…`, a Bedrock API key, one without a colon.
- `a_role_alone_is_only_for_shared_backends`: 400 for a user's own, also for an admin's; and removing the key of one's own with a role. Neither key nor role: 400.
- `managers_of_a_team_cannot_add_or_change_one`: 403 as for `ollama`; the same through a token with the area `backends`, which may.
- `another_region_keeps_the_key_and_another_partition_does_not`: and from `compatible` to `bedrock` and back the key must be entered again. The key does not open for the other partition.
- `a_change_without_the_role_field_is_refused`, and for the other kinds a body as version 0021 sent it works as before.
- `tests/db.rs`: the way back above, on a database with backends of each kind and credentials of both sorts; the others are as before; the migration can be applied again. The constraint refuses each wrong row by itself.

### 2. [ ] STS and the session policy

**Files:** `src/aws/{sign,sts,policy}.rs` (new), `src/aws.rs`, `src/lib.rs` (`AppState.sts`), `src/memory.rs`, `Cargo.toml`, the three lock files, `tests/common/aws.rs` (new), `tests/aws.rs` (new).

One `reqwest` client like that of `push/client.rs`: https only, no proxy, no redirects, no pool. 5 seconds each, a second try after no answer or a 5xx, never after a 4xx. Answers up to 64 KiB. Of the XML only the text between known tags is taken; a missing one is `Other`. `ends` comes from the answer. `memory.rs` counts the 8 places.

The fake STS checks the signature **by computing it itself**, in code of its own that shares nothing with `sign.rs`. It keeps each call's parameters, and can answer with each error code, slowly, not at all, with a cut or too long body.

- `the_signature_is_that_of_the_documentation`: the canonical request, text to sign and key of AWS's published example, with its values as constants.
- `a_key_alone_asks_for_a_federation_token`: the action, 3600 seconds, a name of 32 characters, a policy; with a role it is `AssumeRole`, the ARN and the same name.
- `every_call_has_a_policy`: `Way` in each form.
- `the_policy_allows_only_what_was_chosen`: read as JSON and judged by a small matcher in the test: the chosen profile, its models in another region only with the condition; not another profile, the same model without a profile, another action, another account's application profile. For the three forms, one model and two.
- `the_longest_policy_fits`: both models as long as `Model::parse` allows, in GovCloud.
- `each_refusal_has_its_sentence`: the table of the spec, section 9. An unknown code gives `Other`.
- `a_second_try_only_without_an_answer`, `an_answer_that_is_too_long_is_none`, `no_more_than_eight_at_a_time`.
- `nothing_of_it_is_in_a_log`: key, secret, token and `Authorization` for each refusal, also in `Debug` of every type.

### 3. [ ] The service's own identity

**Files:** `src/aws/own.rs` (new), `src/aws/sts.rs`, `src/config.rs` (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`), `tests/aws.rs`, `tests/common/aws.rs`.

Asked for only by `Way::OwnAndRole`. With the ECS variable only ECS is asked, otherwise only EC2: `PUT /latest/api/token`, the role's name, its credentials. 2 seconds each, answers up to 64 KiB. The variable must be a path that begins with one `/`. Two that ask at once lead to one request. A refusal of `ExpiredToken` drops what is kept, and one more try follows.

- `ecs_is_asked_at_its_address`, `ec2_is_asked_with_a_token`: without the token the fake answers 401.
- `it_is_kept_until_five_minutes_before_its_end`.
- `without_an_identity_the_backend_needs_a_key`: nobody answers, 404, an empty name: `NoIdentity` within 5 seconds.
- `nobody_is_asked_for_a_backend_with_a_key`.
- `the_variable_cannot_name_another_host`: `//192.0.2.1/x`, `http://…`, `@192.0.2.1`.

### 4. [ ] Credentials for a terminal

**Files:** `src/auth/{mod,terminal}.rs`, `src/bedrock.rs` (new: `issue`), `src/routes/{mod,limit}.rs`, `src/routes/aws.rs` (new), `src/platforms.rs` (`memory_url` becomes a use of one function for both paths), `src/lib.rs`, `tests/bedrock.rs` (new), `tests/{access,mcp,notes_start}.rs`.

`terminal::create` takes the backend, and the prefix follows from it. The one query of `find` stays; for the memory it adds `backend_id IS NULL`, for this route `IS NOT NULL`. All `withdraw…` and `prune` stay as they are and cover both. The new route has an `AgentLimit` of its own, does not go through `mcp::enter`, and counts among `is_for_machines`. 60 issues a minute for one person. The log line: terminal, system, `AccessKeyId`, end.

- `a_terminal_gets_credentials_for_its_backend`: both `Token` and `SessionToken`, `no-store`, and the policy that the fake STS got is that of the backend.
- `the_two_credentials_do_not_open_each_others_route`, and no session, API token or connector opens this one. `Origin` or `Cookie`: 403.
- `it_ends_at_once`, one case each: terminal ended, system off, system given away, owner blocked, backend removed, out of the team, 8 days after the last sign-in (and good again after a new one), 30 days old. In each STS is **not** asked.
- `a_new_key_counts_for_a_terminal_that_is_open`; a changed model is in the next policy.
- `who_asks_too_often_waits`: for one person over two systems; another person does not wait.
- `no_connection_to_the_database_is_held_meanwhile`: 8 requests wait at a slow STS, and `/api/me` answers.
- `aws_does_not_answer`: 503 with `Retry-After`; `wrong_key_at_aws`: 403; neither body says more than the other refusals here.

### 5. [ ] The terminal

**Files:** `src/injection.rs`, `src/bedrock.rs` (`give`), `src/backends.rs` (`variables`), `src/settings.rs`, `src/routes/terminals.rs`, `tests/{injection,terminals,injection_log,bedrock}.rs`.

`give` runs right before `terminals::create`, for shells too. It calls `issue` once and drops the result. A refusal: `BackendUnavailable` for Claude, `backend_problem` for a shell, which then gets none of the backend's variables. A platform with `connect_ca` is such a refusal. The credential is withdrawn if the terminal does not start, by the code that is there. The two variables count in the size of all values.

- `what_a_terminal_with_bedrock_has`: exactly the variables of the spec, section 3, and for Claude the command in the one `--settings`, together with the memory's permissions. A shell has no arguments.
- `nothing_secret_is_in_the_arguments`.
- `the_command_prints_what_the_service_answers`: the real text in the real `sh` against the running service, with a `HOME` whose `.curlrc` names another host. `jq` reads the result.
- `the_command_never_fails`: 401, 403, 503, no such host, an empty variable, a cut answer: exit code 0 and the credentials that AWS does not know.
- `a_wrong_key_is_known_before_claude_opens`: 409 with the sentence, no terminal and no credential left; the shell opens and says it.
- `secrets_beside_bedrock`: the 12 names are withheld with a reason; `AWS_ACCESS_KEY_ID` and `AWS_PROFILE` are not; the Bedrock secret and an API key are.
- `the_other_backends_are_as_before`: `AWS_REGION` as a secret reaches a terminal with Ollama. `a_bedrock_secret_is_as_before`, with Claude as backend.
- `one_terminal_with_bedrock_and_one_with_claude`, by the choice for a single terminal.

### 6. [ ] The page

**Files:** `static/backends.js`, `static/variables.js` (the sentence at a Bedrock secret), `web/e2e/page/tests.mjs`, `static/app.css` only if needed.

"Amazon Bedrock" as fourth type, for whoever may choose types. Fields: Region; the two models with a hint how Bedrock calls them, such as `us.anthropic.…`; "How this service signs in to AWS" with "With an access key" and, only for shared ones, "With the AWS role of this service"; the key's two fields, joined with a colon; the role's ARN, optional with a key. `seenOf`, `entered`, the asking for the key again and the warnings know the new fields.

Texts: "Systems get temporary access that ends after an hour and is only for these models." At a change: "Terminals that are open lose access within an hour if region or model change." At a removal, instead of the sentence that they keep the key: "Terminals that are open lose access within an hour." For shared ones: "Claude Code stops for whoever has not signed in here for 7 days."

- Adding with a key, with a key and a role, with a role; changing without entering the key; another partition asks for it; the errors of task 1 stand at their form.
- 320 px, keyboard, names for a screen reader, light and dark, as the tests for the other types do.
- `variables.js`: at a Bedrock secret "It is in the terminal as it is. A backend keeps it here instead", with a link. No other change.

### 7. [ ] Terraform

**Files:** `web/terraform/internal/provider/backend.go`, `internal/service/things.go`, their tests, the example and `web/terraform/README.md`.

`region` and `role_arn`, both optional, needed or refused by kind as in the service. `key` stays one text, with `ACCESS_KEY_ID:SECRET_ACCESS_KEY` in its description. `isElsewhere` compares the partition for Bedrock. `Read` drops the address, as for Ollama Cloud. An older service that does not know the kind gives its own error.

- Create, change of model, region and role, import, removal; `key_version` is asked for from the commercial partition to GovCloud and not between two regions; a role without a key makes no plan with a key; a second plan is empty.

### 8. [ ] README

**Files:** `web/README.md`, `web/proxmox/README.md`.

A section "Amazon Bedrock": what is needed once in the account (form, subscription, data retention); three ready policies and trust policies, for the key alone, the key and a role, and the role on EC2 or ECS, each with the smallest rights and with `123456789012`; the hop limit of 2; that a key of the account's root user must not be used; what root in a system can do; the table of how fast access ends, and the `Deny` for "now"; who it was, from the ID to the person and from the `AccessKeyId` to the terminal; Claude Code's messages; `claude` in a shell, `~/.aws` and `claude --bg`; ways out through a firewall, and `/aws-credentials` beside `/mcp` at every place that speaks of proxies; that GovCloud was never tried. The way back from 0022. The sentence "Bedrock credentials work only as a user's own" points here.

- Every policy in it is read by a test and is JSON; the variables in it are those of the code.

### 9. [ ] Live, by the controller

Only after the user has agreed and given what is listed; never by an implementer. Costs are a few short answers.

**From the user:** an AWS account in which Anthropic's form was sent in; a region; a `us.` or `eu.` and a `global.` profile and, if wanted, an application inference profile; an IAM user made with the README's policy, and a role that trusts it; the key, entered by the user on the page. For the role alone: an EC2 instance or ECS task on which a test of the service can run.

1. A key alone: open a terminal, ask something. Then a key and a role. Then `global.` and the application profile.
2. With the credentials that a terminal got: another model, another region, `s3 ls`, `iam get-user`. All must be refused.
3. An interactive session for 70 minutes: its next answer comes without a word, and the log shows a second issue.
4. Remove the backend: a new terminal does not open; the open one ends within the hour. The time is noted.
5. A wrong secret, a role that does not trust, a region that is off, a model without access: the words are compared with the README and its table corrected.
6. CloudTrail and the next day's cost report show the person's ID.
7. The role on EC2 or ECS, when there is one. Until then the README says that it was not tried.

Afterwards the user removes the key in AWS.
