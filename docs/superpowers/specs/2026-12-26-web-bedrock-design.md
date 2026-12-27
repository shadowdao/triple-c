# Amazon Bedrock as a backend: design

Status: draft for the user, corrected after an independent check. Tasks 1 to 3 of the plan are built first. Decisions marked "(mine)" were made without asking.

## Why

Bedrock should stand in the list of backends beside Ollama and LiteLLM, for everybody, a team or one person, and be chosen for a system or a single terminal. At work the service will run on AWS, with a role instead of a stored key.

Today Bedrock is only a secret of one's own: a long-lived key and a region in the terminal's environment. Whoever is root in the system can copy that key and use it for good, so a shared one is refused.

## In short

1. **A new kind of backend, `bedrock`**, with a region, a model and a smaller model. Scopes, choice, limits, API and Terraform are those of the other kinds.
2. **The long-lived key never leaves the service.** A terminal gets temporary AWS credentials that last one hour and can only use the chosen models in the chosen region.
3. **Three ways to get them**, by what the backend holds: a key alone (`GetFederationToken`), a key and a role (`AssumeRole`), or a role alone (`AssumeRole` with the service's own identity on EC2 or ECS; only an admin, only for everybody or a team).
4. **The terminal asks for them.** Claude Code runs a small command that asks the service, at its start, 5 minutes before the end of the hour and after each refusal. So a terminal can live for days, and nothing is restarted.
5. **Taking access away counts within an hour.** Each request asks the database anew. Whoever is root can use the credentials they have, anywhere, until those end.
6. **If there are none, nothing takes their place.** Claude Code would otherwise fall back to an AWS login of the user's own, and settings of a project could lead it to another server (*tried*, section 3).
7. **AWS sees the person's ID in this service**, not a name or an email address.
8. **A small signed client of our own** for two calls of STS. No AWS SDK, no new crate in the lock file.
9. **A Bedrock secret of one's own goes on as it is.**
10. **An admin can allow only certain backends** (section 12). Off unless an admin turns it on, and a task of its own.

**These hold unless the user objects:** credentials last one hour; AWS's logs have only the person's ID; at work each team has a role of its own.

## Words

| Word | Meaning |
| --- | --- |
| STS | The AWS service that gives out temporary credentials |
| Session policy | Rights sent along with that request. The credentials can do what both it and the role or user allow |
| Role | An identity in AWS that others can take on, if it trusts them |
| Inference profile | What Bedrock calls a model with the regions it may run in, such as `us.anthropic.…` or `global.anthropic.…` |
| Partition | A separate AWS: `aws`, `aws-us-gov` (GovCloud), `aws-cn`, and others |
| Terminal credential | What one terminal proves itself with to this service, as for the shared memory |

*Read* means it is in the linked documentation. *Tried* means it was run on 2026-12-26 with Claude Code 2.1.358 or 2.1.346 against a small fake server on the same machine, with invented keys and no contact with AWS. *Assumed* means neither.

## 1. What Claude Code does

From [Claude Code on Amazon Bedrock](https://code.claude.com/docs/en/amazon-bedrock), its [variables](https://code.claude.com/docs/en/env-vars), [settings](https://code.claude.com/docs/en/settings-reference) and [errors](https://code.claude.com/docs/en/errors).

- `CLAUDE_CODE_USE_BEDROCK=1` and `AWS_REGION` turn it on. Models are fixed with `ANTHROPIC_MODEL` and `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU,FABLE}_MODEL`, each an inference profile, a model ID or an ARN. *Read.*
- Without the four `DEFAULT` variables it asks at its start for the present default models. With them it asks only for ours, as long as Bedrock answers. *Tried* with 2.1.358 and 2.1.346. So all are always set, as for the other backends.
- **After a refusal by Bedrock it tries about a dozen older models**, one short request each, to propose another one. That happens after "no access to the model", "not authorized", an unknown model and expired credentials alike. *Tried* with 2.1.358; no documented variable or setting that I tried stops it (`CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK`, `CLAUDE_CODE_DISABLE_LEGACY_MODEL_REMAP`, `availableModels`). The session policy refuses them all, so they cost nothing. They show up in CloudTrail as refused, and the README says so.
- `awsCredentialExport` is a settings key with a command that prints credentials. It runs at the start and at each renewal, even if the machine has other valid ones. Claude Code keeps the result until 5 minutes before its `Expiration`, and drops it when Bedrock refuses it. *Read.*
- `awsAuthRefresh` is for a person who signs in again in a browser. It does not fit.
- `AWS_BEARER_TOKEN_BEDROCK`, a Bedrock API key, wins over everything else. *Tried.* It cannot be renewed in a process that runs.

| Tried | Result |
| --- | --- |
| `awsCredentialExport` in `--settings` while there are keys in the environment, a `[default]` in `~/.aws/credentials`, `AWS_PROFILE`, or the same key in the user's `~/.claude/settings.json` | Ours is used each time |
| The command fails, and there is a `[default]` in `~/.aws/credentials` | **Claude Code uses that one** |
| The command prints credentials that are not valid instead of failing | They are used, Bedrock refuses them, and the command is run again at the next try |
| The command prints half an answer and then the invalid credentials, or a web page | **Claude Code uses the `[default]` in `~/.aws/credentials`** |
| The command collects the answer and looks at its form first, as below | The invalid ones sign, never the user's |
| `env` in the user's or a project's settings names another server, key or model | **It wins over the environment of the terminal**: proof and prompts go there |
| The same, but our `--settings` has these names in `env`, those that we do not use as empty texts | Ours win over both files, also with an `awsCredentialExport` in them |
| The same, beside the settings that Triple-C enforces with a file in `/etc/claude-code/managed-settings.d` | Both count. They have no name in common |
| Container endpoint (`AWS_CONTAINER_CREDENTIALS_FULL_URI`), no `~/.aws` | Works, also with `https` and another host. `http` only for the same machine |
| Container endpoint and `~/.aws/credentials` | `~/.aws` wins |
| Container endpoint that takes 2 or 5 seconds | Works, with a warning after 1 second |
| One JSON answer with both `Token` and `SessionToken` | Good for both ways |

## 2. What AWS offers

| Call | Who can make it | Longest | Our use |
| --- | --- | --- | --- |
| [`GetFederationToken`](https://docs.aws.amazon.com/STS/latest/APIReference/API_GetFederationToken.html) | An IAM user with a long-lived key | 36 h | A key without a role |
| [`AssumeRole`](https://docs.aws.amazon.com/STS/latest/APIReference/API_AssumeRole.html) | A user or a role that the role trusts | What the role allows, 1 to 12 h | A key and a role |
| The same, called with a role's credentials ("role chaining") | The service on EC2 or ECS | **1 h**; asking for more fails | A role alone |

*Read*, as is all of this:

- Credentials of `GetFederationToken` can do nothing without a session policy, and with one no more than the user can. They cannot call IAM, and hardly any of STS.
- A session policy can have 2,048 characters. The shortest session is 15 minutes.
- Rights are checked at each use. So a `Deny` on the user or role in AWS also stops credentials that are already out, [after some minutes at most](https://docs.aws.amazon.com/IAM/latest/UserGuide/id_credentials_temp_control-access_disable-perms.html).
- STS allows [600 requests a second](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_iam-quotas.html) for an account and region.

A role cannot call `GetFederationToken`, and handing out the service's own credentials would give systems all it can do. So a backend without a key always needs a role to take on.

## 3. How a terminal gets credentials

| Way | Renewal | Why (not) |
| --- | --- | --- |
| **`awsCredentialExport` that asks the service** | By Claude Code itself | Taken. Documented, wins over what the machine has, fails in a way we can control |
| **Container endpoint in the environment** | By Claude Code itself | Taken in addition, for `claude` in a shell and one that another program starts |
| Credentials in the environment | None | They end after an hour, and so does the terminal's use |
| The service writes a file into the system | By the service | Works only while the system is connected, and everybody with root reads it anyway |
| All requests to Bedrock through the service | Not needed | The credentials would never leave the service. But all prompts would pass it, with its memory and as its outage. Perhaps later, with spending limits |
| Bedrock API keys | None | See section 1 |

**The endpoint.** `GET /aws-credentials` on the address where the system finds the shared memory: beside the platform's `connect_url`, or else on the public URL. A proxy before that address has to let the path through, as with `/mcp`.

**The proof.** A terminal credential with the prefix `tcwb_`, in the same table as those for the shared memory. It has the backend's ID in its row, and each of the two kinds opens only its own route. A terminal can have one of each: the table had room for only one, which the migration changes. It counts for 30 days at most, only while the system is still its owner's and the owner is not blocked. It is withdrawn when the terminal ends, the system is turned off or goes back to a snapshot: the present code does that for all rows.

**Each request** asks the database anew whether the owner may use the backend at this moment, by the rule that opening a terminal uses. Only then it gets credentials: those that this terminal had last, or new ones from STS.

- **The last ones are kept in memory for each terminal** and given again while they are good for 30 more minutes and the backend's row is still the same (`version`). Otherwise a loop with 60 `aws` calls would use up what a person may ask for, and stop all their terminals. The ones from the test at opening are kept as well.
- **If a terminal asks again within a minute of an answer, it gets new ones**, but only if those that are kept are older than a minute: Claude Code asks at once after Bedrock has refused them, for example because they were blocked in AWS. So a terminal causes at most one request to STS a minute, however often it asks.
- **A refusal by AWS is remembered for 60 seconds**, for each backend and until it is changed, and that AWS does not answer or the service has no role for 5. Such an answer costs neither a place nor a part of the 60 requests, so a loop with a wrong key does not stop the same person's other terminals. After a change in AWS it can take a minute until it counts.
- If AWS cannot be reached then, or the person has asked too often, it gets the kept ones once more: they may still be good. If AWS says no, it does not.
- 120 requests a minute for one terminal, answered from memory or not, and 60 requests to STS a minute for one person.
- They are kept nowhere else, never written down, and gone when the service restarts. Sealing them in memory would gain nothing, since the key would lie beside them.

The answer:

```json
{"AccessKeyId": "…", "SecretAccessKey": "…", "Token": "…", "SessionToken": "…", "Expiration": "2026-12-26T13:00:00Z"}
```

**The command** is always the same text, since everybody on the system can read arguments. It takes address and proof from the environment and passes the proof to `curl` through a pipe. **Each try is collected on its own and looked at before anything is printed.** What is printed is always one whole object, and the command always ends well: if there are no credentials, it prints some that AWS does not know. `curl` is in the image. The tries again bridge a restart of the service.

```sh
for t in 0 1 2 4 8; do sleep $t; c=$(printf 'Authorization: %s' "$AWS_CONTAINER_AUTHORIZATION_TOKEN" | curl -qsf --max-time 20 -w ' %{http_code}' -H @- "$AWS_CONTAINER_CREDENTIALS_FULL_URI"); case $?$c in '0{'*'{'*) ;; '0{"AccessKeyId":"'*'"} 200') printf %s "${c% 200}"; exit;; '22 40'[13]) break;; 28*) [ $t = 0 ] || break;; esac; done; printf '{"AccessKeyId":"NOACCESSNOACCESS","SecretAccessKey":"none","SessionToken":"none"}'
```

The service writes `AccessKeyId` first, and no spaces. 401 and 403 end it at once; 429, 503 and whatever is no whole answer are tried again, 5 times in 15 seconds, and a second try that takes 20 seconds is the last. So it takes less than two minutes, whatever happens.

**Printing nothing, or a failure code, would be wrong**: Claude Code then takes whatever key it finds. *Tried* with Claude Code 2.1.346 and `curl` 8.18.0 of the image, without a network, against a stand-in for this service and for Bedrock, with an invented key of the person in `~/.aws`:

| The command | Bedrock gets requests signed with |
| --- | --- |
| Prints ours, exit 0 | ours |
| Prints nothing, exit 0 or 1 | **the person's key** |
| Prints credentials that AWS does not know, exit 1 | **the person's key** |
| Prints half an answer and then those, exit 0 | **the person's key** |
| Prints credentials that AWS does not know, exit 0 | those, so nobody's |
| The first form of this command, if a try stalls and the next is good: it printed one and a half answers | **the person's key**, then ours |
| This one in the same case, also after 503 twice | ours |
| This one, if the service cuts, stalls, sends half, two or a web page, or 401, 403, 429, 503 | credentials that AWS does not know |
| Takes 100 seconds and then prints ours | ours |

`tests/aws_command.rs` runs it in a real `sh`. It waits for 100 seconds at least (*tried*).

**What is left: if the shell of the command is killed**, for example because memory is short, Claude Code uses the person's key, also for prompts, until it runs the command again (*tried*). The command cannot prevent that. What was tried against it:

| Tried | The command is killed | What Claude Code starts |
| --- | --- | --- |
| Nothing more | **the person's key** | has the person's login |
| Fixed values that AWS does not know as `AWS_ACCESS_KEY_ID` and so on in `env` of `--settings`; the command's answer still wins | those, so nobody's | **hooks and commands get them too, so `aws` there has no login** |
| The same with `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`, which takes them away again | nobody's | also without the person's variables and the endpoint; Claude Code then ignores the permission mode of the settings |

A file for Claude Code's own commands (`CLAUDE_ENV_FILE`) could put the login back there, but not for hooks and MCP servers. So both cannot be had. A person's own login keeps working, as promised below, and the README describes the gap.

**The four minutes of tries after a 403** stay as well. A token that cannot be sent as a header ends them at once, but then Claude Code does not run the command again at the next prompt, so the terminal stays dead when access is back (*tried*). `CLAUDE_CODE_MAX_RETRIES` would count for a busy Bedrock too.

**In the terminal's environment:** `CLAUDE_CODE_USE_BEDROCK`, `AWS_REGION`, the five model variables, `AWS_CONTAINER_CREDENTIALS_FULL_URI`, `AWS_CONTAINER_AUTHORIZATION_TOKEN`. The last is the whole header, `Bearer tcwb_…`: our command and the programs of AWS send it as it is.

**In our `--settings`, for a Claude terminal:**

- `awsCredentialExport`: the command.
- `awsAuthRefresh`: an empty text. If a file of the user or a project sets it, Claude Code first asks STS who the person is, signed with their own key, and then runs it (*tried*).
- `env`, with the same as the environment but for the proof, which is secret.
- In `env` also `AWS_ENDPOINT_URL_BEDROCK` and `AWS_ENDPOINT_URL_BEDROCK_RUNTIME` with the addresses of the region. Without the first, Claude Code asks for the list of profiles at whatever `endpoint_url` in `~/.aws/config` says, signed with our credentials. `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` does not help (*tried*).
- In `env` as empty texts every other name that could lead elsewhere: `AWS_ENDPOINT_URL`, the names that all backends withhold, and the rest of those of section 6 but two. An empty text counts as not set for Claude Code (*tried*). **The two are `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` and `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`**: for the AWS CLI 2.43.7 an empty one is there, and it then finds no credentials (*tried*). They are withheld from secrets all the same, and Claude Code itself does not look at them, since it has the command.

All are merged with the options of the user that are in `env` already; no name is in both.

**Whose credentials the real Claude Code uses with all this** (*tried* with 2.1.346, `web/e2e/bedrock/run.sh`, without a network; `tests/bedrock_start.rs` checks that the service starts a terminal with what the trial uses): in 15 cases only ours, at the backend's address, for its models. They are a key in `~/.aws`, a key and a temporary key in variables, profiles with a key, a program, SSO and a role, a bearer key, other addresses in `~/.aws/config` in two forms, other files, an own login at Claude, settings of the user and of a project that name another server, key, command, model and region, and all of it together. If the service refuses, or a project replaces the proof, it is `NOACCESSNOACCESS` and not the person's key.

**What it costs:** programs that an agent starts in a Claude terminal inherit `env`. With an empty `AWS_BEARER_TOKEN_BEDROCK` the AWS CLI sends Bedrock an empty bearer key and is refused (*tried*); other AWS services are not concerned. `env -u AWS_BEARER_TOKEN_BEDROCK aws bedrock …` works. It stays, because without it a project's file could set a bearer key, which Claude Code prefers.

- The proof is not in it, so a project can replace it. Then the service refuses, and nothing goes elsewhere.
- This is against settings that a repository brings along, not against root. A repository that the user trusts can run hooks, which can read the proof.
- The other kinds of backends have the same gap today. That is not changed here, and should be looked at on its own.

**What this means for other programs there:**

- `claude` in a shell, or started by a script or an agent, works through the endpoint. If the user has an AWS login of their own in that system, it uses that one. That cannot be prevented from here, and the README says so.
- `aws`, Terraform and others use the endpoint too if they find nothing else, also before the role of an EC2 instance. They get "access denied" for everything but Bedrock.
- `AWS_REGION` counts for them as well, above `~/.aws/config`, also with the person's own key. It cannot be kept for Claude Code alone (*tried* with 2.1.346): with the region only in `--settings`, Claude Code signs right, but its hooks and commands have it all the same; with a `CLAUDE_CODE_SHELL_PREFIX` that takes it away they did not run; and without it `claude` in a shell asks in `us-east-1`. So the page and the README say it.

**Where it does not work:** on a platform with a certificate authority of its own (`connect_ca`), which the system does not know. The shared memory has the same gap. The terminal says so and does not open Claude Code. Giving the command that certificate is a later step (mine).

## 4. What the credentials can do

A session policy goes along with every request, built from the backend's row at that moment:

- `bedrock:InvokeModel` and `InvokeModelWithResponseStream` on the chosen inference profiles in the chosen region, and `GetInferenceProfile` on them.
- The same two on foundation models in any region, **only if the request came through one of these profiles** (`bedrock:InferenceProfileArn`). Bedrock [checks the model in each region](https://docs.aws.amazon.com/bedrock/latest/userguide/geographic-cross-region-inference.html) a profile may lead to. The condition saves us a list of regions, which AWS changes.
- For a plain model ID: that model in that region.
- `bedrock:ListInferenceProfiles`, which Claude Code asks at its start. It shows names only.
- `bedrock:CountTokens`, for `/context`. On all foundation models in the region, not only the chosen ones (mine): it takes a foundation model and no profile, so the condition above could never hold; it is free and answers with a number.

Not in it: subscribing to a model in the AWS Marketplace, which [Claude Code's example policy](https://code.claude.com/docs/en/amazon-bedrock#iam-configuration) has. It makes a contract for the account, and somebody with rights there does it once. Until then a new model answers "no access".

A model name is put into this policy, so its form is checked strictly: `anthropic.…`, `PREFIX.anthropic.…`, or the ARN of an inference profile or application inference profile in the backend's region, each perhaps with `[1m]`, which is cut off for the policy. No `*`, `?`, `$` or quotation marks. A model of Bedrock can have 150 characters, not 200 as elsewhere: this is checked when a backend is saved, and a test proves that the longest policy stays below 2,048 characters. AWS packs policies in a form of its own with a limit of its own. If that is reached, the person reads a sentence for it.

**What root in a system can do, said honestly.** They can read the hour's credentials and the terminal's proof. With the first they can use the chosen models from anywhere for up to an hour. With the second they get new ones as long as the terminal and their right to the backend last. That is what they may do anyway, at the same cost. They cannot reach other models, regions or AWS services, and nothing that outlives their access by more than an hour. **How much they use is not limited**: AWS has budgets and alarms, and this service gets spending limits with the autonomous agents.

## 5. How fast it ends

| What happens | New terminals | Terminals that are open |
| --- | --- | --- |
| Backend removed, person blocked, system given away, no longer in the team | At once | At the next renewal, so within an hour |
| Terminal ended, system turned off | | The proof at once, credentials within an hour |
| Key or role changed | New one at once | New one at the next renewal, without a restart |
| Region or model changed | New one at once | They keep the old names, which the new credentials do not allow: they have to be opened again |
| A shared backend, 7 days after the last sign-in | Not opened | They stop too, and go on after a sign-in |
| It must end now | | In AWS: a `Deny` on the user or role |
| This service or STS cannot be reached | Claude Code does not open | They go on for 5 to 60 minutes, then stop, and go on once it is back |

The limit of 30 minutes for kept credentials changes nothing here: what is taken away is not given again, since the database is asked first.

One hour (mine): 15 minutes would end access sooner, but each restart of the service longer than 5 minutes would stop working agents. An hour is also the most for a role on AWS, so all ways behave the same.

The rule of 7 days is new for running terminals: with other backends the key is simply there. It follows the present rule for shared things, and the page says it at the backend. Agents that work while nobody is signed in will need a rule of their own. So who may ask is decided in one place, apart from the part that issues; nothing for them is built now.

## 6. Settings of a backend

| Field | Rule |
| --- | --- |
| `region` | Needed. Commercial or GovCloud region by its form. `cn-`, `eusc-` and the isolated ones are refused with a sentence: there is no way to try them |
| `model`, `small_model` | As above. The smaller one is used for Haiku's tasks, as today |
| `key` | `ACCESS_KEY_ID:SECRET_ACCESS_KEY` in one text, so that keeping, removing and sending a key stay as they are in API and Terraform (mine). The page has two fields. Temporary keys (`ASIA…`) and Bedrock API keys are refused |
| `role_arn` | Needed without a key. In the partition of the region |
| `address` | Not sent. Shown as `https://bedrock-runtime.REGION.amazonaws.com` |

- The key is sealed for this backend and the partition. Another region in it keeps the key; another partition or kind asks for it again.
- **Who may add one** (mine): as for the other kinds. Everybody for themselves with a key; for a team or everybody only an admin, since the owner of the AWS account can turn on a log of all prompts.
- **A role alone** is only for shared ones, so only by admins. Anybody else could name any role that the service's identity may take on. An API token that has only the area for backends can add one, as it counts as an admin there. So the README says: allow the service's identity `sts:AssumeRole` only on roles by name, never on `*`.

**A Bedrock secret and a Bedrock backend.** The secret counts only while the backend is Claude, as today. Any other backend withholds it, this one too. The sentence for a shared secret now points to backends. Nothing is moved by itself.

**Variables from secrets.** With a Bedrock backend these are withheld in addition to the present list: `AWS_REGION`, `AWS_BEARER_TOKEN_BEDROCK`, the four `AWS_CONTAINER_*`, `ANTHROPIC_BEDROCK_BASE_URL`, `ANTHROPIC_BEDROCK_MANTLE_BASE_URL`, `ANTHROPIC_BEDROCK_REGION_PREFIX`, `ANTHROPIC_SMALL_FAST_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION`, `CLAUDE_CODE_SKIP_BEDROCK_AUTH`. For the other backends the list stays. A user's `AWS_ACCESS_KEY_ID` or `AWS_PROFILE` for other work is **not** withheld (mine): Claude Code in a Claude terminal does not use them (*tried*), and agents that deploy to AWS need them.

## 7. Who it was

The session name is the person's ID in this service without its dashes: 32 characters, the most that `GetFederationToken` takes.

- It is part of the caller's ARN, so it is in CloudTrail, in Bedrock's own log, and [in the cost report](https://docs.aws.amazon.com/bedrock/latest/userguide/cost-mgmt-iam-principal-tracking.html) per day. Only an admin here can tell who it is.
- For a system or terminal: the service logs each issue with the terminal, the system and the `AccessKeyId`, which CloudTrail has as well. An `AccessKeyId` is no secret. The activity log gets nothing new.
- For a team or project: a role or an application inference profile of its own.
- No session tags and no source identity: both need [more rights in the role's trust policy](https://docs.aws.amazon.com/IAM/latest/UserGuide/id_credentials_temp_control-access_monitor.html), and without them every request fails.

## 8. The service and AWS

**Own requests, no SDK** (mine). The desktop app had to drop `aws-sdk-ssm`, whose build took about 2.7 GB of the 3.9 GB in CI, and signs with `aws-sigv4`. Here it is two POST requests with fixed headers to one host. [The signature](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html) is five HMACs, checked against two examples that AWS publishes, one with a form and one with a session token. The signer takes the name of the AWS service and an optional session token, so that voice output with Polly can use it later. (Transcribe signs each part of a stream, which this does not do.) `hmac` 0.13 is in the lock file already, through `hkdf`. `aws-sigv4` would bring several crates for the same.

**The service's own identity**, only for a backend without a key, and only asked for then:

1. `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`: [ECS](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/task-iam-roles.html), at `169.254.170.2`.
2. Otherwise [EC2's metadata service](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/configuring-instance-metadata-service.html), version 2 only. In a container on Docker's own network the instance needs a hop limit of 2.

It is kept in memory until 5 minutes before its end. EKS and `AssumeRoleWithWebIdentity` are not there.

**Ways out.** The service needs `sts.REGION.amazonaws.com:443` for the region of each backend; a [private endpoint](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sts_vpc_endpoint_create.html) with private DNS works under the same name. Systems need `bedrock-runtime.REGION.amazonaws.com` and `bedrock.REGION.amazonaws.com`, both on 443, and the address of this service. The firewall on Proxmox lets public addresses through. If a private endpoint is used from there, its network has to be in the platform's `allowed`. A Bedrock endpoint under another name is not supported.

**Limits.** 4 requests to STS at a time, of which 2 can be for one person, 2 for one backend, and one for both together: a region that does not answer holds each place for some seconds. Who the service itself is, is asked before there is a place, and that there is no answer is remembered for 10 seconds, so a role alone without an identity is refused at once. If AWS does not know that identity any more, since its role was replaced, it is asked for again, once. 5 seconds each and 15 for all of it with the wait for a place, a second try only if there was no answer or a 5xx. Answers up to 64 KiB. (4 and not 8, and fewer kept ones: an installation without addresses for ports has to do with the 2 GiB it has, and of these 3.7 MiB were left. What a request to STS takes is counted with the answer of the request that needs it, which is small.) Requests of terminals have the limits of section 3, and an `AgentLimit` of their own for wrong proofs. Credentials of 100 terminals are kept at most, and 400 KiB of them; the oldest make room. (It was 400. The sum now also has the limits on who asks, 0.43 MiB for 800 of each sort, and what AWS refused. Dictation, which is not merged yet, adds 21 MiB: with it and ports the sum is 2303.7 MiB of the 2304, and without both 2046.6 of 2048. Whoever is not among the 100 asks AWS once more, about once an hour.) So large ones are kept too, of fewer terminals. 32 can wait for AWS at once: 8 for one backend, 8 for one person, 4 for both together, and one of each terminal; who gets no such place within 4 seconds is told to come later. Who gets kept credentials, or a refusal that is remembered, needs none. So a backend whose region is silent holds up no other. No database connection is held while STS is asked: there are only five.

## 9. Errors in words

Opening a terminal asks STS once and throws the result away. So a wrong key or role is known then, not in the middle of work. Claude Code does not open (409 `backend_unavailable`); a shell does, with `backend_problem`.

| STS says | The person reads |
| --- | --- |
| `SignatureDoesNotMatch` or `InvalidSignatureException` whose message begins with "Signature expired" or "Signature not yet current"; `RequestExpired` | The clock of this service is wrong |
| `InvalidClientTokenId`, any other `SignatureDoesNotMatch` | AWS does not accept the key of the backend: it was removed or turned off, or is mistyped |
| `AccessDenied` for a role | AWS does not let this backend take on its role: the role has to trust the key's user, or this service |
| `AccessDenied` otherwise | The key's user may not make temporary credentials: it needs `sts:GetFederationToken` |
| `RegionDisabledException` | The AWS account has not turned on this region |
| `PackedPolicyTooLarge` | The names of the models are too long for AWS together |
| No identity found | This service has no AWS role of its own: the backend needs a key |
| No answer, 5xx, throttled | AWS cannot be reached at the moment |

The clock has to be told from the message: [AWS lists both](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-troubleshooting.html) among failures of the signature. *Read.* Otherwise an admin would replace a good key.

What AWS wrote goes to the log, without credentials.

What Bedrock refuses is only seen in the terminal. The README explains Claude Code's messages:

| Claude Code says | What it is |
| --- | --- |
| `AWS authentication failed … 403`, everywhere and also in new terminals | The user or role lacks rights for Bedrock, or the model is not turned on in the account |
| The same, in a terminal that worked before | Access was taken away, the model or region of the backend was changed, or this service could not be reached. Open a new terminal, which says why |
| `data retention mode … is not available for this model` | [A setting in AWS](https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html) that newer models need, for each region |
| No access to the model with the specified ID | The form for Anthropic's models was not sent in, or nobody has subscribed to the model |

There is no button that tests a backend (mine). It could only test STS, which opening a terminal does.

## 10. Later, or not at all

- **Guardrails.** Claude Code takes them only through `ANTHROPIC_CUSTOM_HEADERS`, which the user could change. To force one, `bedrock:GuardrailIdentifier` in the role's policy is the right place.
- **Prompt caching** is on by itself where model and region have it. Nothing to set.
- **Mantle**, a second Bedrock endpoint with rights of its own.
- **Spending limits**: with the autonomous agents. What they will need is here: one place that issues each hour, by person and backend.
- **Binding credentials to the system's address** (`aws:SourceIp`): the service does not know from which address a system reaches AWS.
- **Different models for Opus and Sonnet**: the backends have two fields for all kinds.

## 11. Tests, and what was not tried

Tests use a fake STS that checks the signature with the invented secret, reads the session policy and can refuse with each code; a fake metadata service for EC2 and ECS; and the real command in a real `sh` with `curl`.

**Only a live test shows** (task 9 of the plan):

- that STS takes our signature and both calls;
- that the session policy lets the chosen models through, and only these: for a `us.`, a `global.` and an application inference profile. That the `*` for the region also covers the empty region of a `global.` profile is *assumed*, as is that Bedrock names the application profile itself in the condition;
- that an interactive Claude Code renews after 55 minutes without a word. *Read*, and *tried* only after a refusal;
- the role on EC2 and ECS;
- the exact words of Bedrock's refusals;
- GovCloud, which nobody here can try. The README says that.
- whether an interactive Claude Code asks for older models although Bedrock answers. The check saw some with 2.1.346; my trials with `-p` did not.

## 12. Only these backends

For work an admin has to be able to say what may be used. This is a task of its own, for all kinds of backends, and may be a pull request of its own. **Without a rule everything is as today.**

**A rule** is for everybody, for one group of the sign-in, or for one user (added when it was built, as the option was asked for users too), and says:

| Setting | Meaning |
| --- | --- |
| Backends | Which of the shared ones may be used. A team's can be named as well |
| Own backends | Whether a person may use backends of their own |
| Own keys | Whether an Anthropic key, a Bedrock secret or a variable that leads Claude Code elsewhere reaches their terminals if no admin has shared it: their own, and a team's that its manager has saved |
| Own login at Claude | Whether Claude Code may be opened with "Claude" and no shared key |

**More than one rule** (mine): a person may use each backend that any of their rules names, so whoever is in two teams has both; but each of the three permissions has to be given by all of their rules. A user's own rule takes the place of all others, as with limits. Whom no rule applies to is free.

**Where it counts:** at choosing a backend, at each start of a terminal, and at each request for AWS credentials. What a person has stored stays and is shown as not allowed. A system whose backend is not allowed any more opens no Claude Code and says why; it does not go to another one by itself. The list of a rule that has become empty allows no backend, not every one.

**A team's manager gets nobody round it.** It counts who saved a key's value. As long as a rule names a team's backend, only an admin can change its address, key and models; the manager can change its name and remove it.

**Who sets it:** admins, on the page, in the API and with Terraform. API tokens need an area of its own, `backend_rules`: one that may only change backends must not be able to leave everybody without any. Every change is in the activity log. If a backend is removed, it leaves the rules.

**What it does not do, said honestly:** it is a rule for what this service hands out. Whoever has a terminal is root in the system, can start `claude` in a shell with a key or login of their own, or use another program. Variables with other uses, such as `HTTPS_PROXY` or `CLAUDE_CONFIG_DIR`, reach terminals as before. An admin who has to prevent that needs a network that does:

- a firewall that lets systems reach only this service, the Bedrock addresses of section 8, and what the work needs, and not `api.anthropic.com`, `claude.ai`, `platform.claude.com`, `ollama.com` or other providers;
- if it must be only the company's AWS account: a private endpoint for Bedrock whose policy allows only principals of that account, and no way to the public address. A firewall by name cannot tell accounts apart.

The page says beside the rule: "This decides what Triple-C gives to terminals. To stop other ways, limit the network of the systems too."
