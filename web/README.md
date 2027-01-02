# Triple-C web service

Triple-C Web is the version of [Triple-C](../README.md) that you host yourself and use in a browser. People sign in through
your identity provider and get *systems*: virtual machines of their own, on Proxmox or AWS, where Claude Code goes on working when the
browser is closed.

| Document | For |
|---|---|
| **[Deployment guide](docs/deploy.md)** | Setting it up, from the first command to the first system |
| **[User guide](docs/user-guide.md)** | Using it, and what managers and admins do on the page |
| This file | The reference: settings, how each part works, the API, backups and development |

## The interface

- `/` is the sign-in page.
- `/terminal` has your systems and their [terminals](#terminals). There you create, start, stop,
  [rebuild](#rebuild-a-system) and delete systems, and take them back to a [snapshot](#snapshots). Your
  [variables and secrets](#variables-and-secrets) are there too, and the [notes](#shared-memory) that your agents keep for each
  other.
- `/admin` is for admins: platforms, limits, teams, backends, settings and updates.
- `/api/` is the JSON API, with all of it and the rest.

Systems connect to the service with the [connector](connector/README.md).

## How it is deployed

It is one container (`triple-c-web`) with a PostgreSQL database, behind your reverse proxy. It has
no TLS of its own and writes no files.

- [Set up](#set-up)
- [Settings](#settings)
- [Authentik](#authentik)
- [Microsoft Entra ID](#microsoft-entra-id)
- [Who may sign in, and what they may do](#who-may-sign-in-and-what-they-may-do)
- [Systems on Proxmox](#systems-on-proxmox)
- [Terminals](#terminals)
- [Rebuild a system](#rebuild-a-system)
- [Snapshots](#snapshots)
- [Copies from the desktop app](#copies-from-the-desktop-app)
- [Reverse proxy](#reverse-proxy)
- [Set up web ports](#set-up-web-ports)
- [Private certificate authority](#private-certificate-authority)
- [Backups](#backups)
- [Development](#development)

## Set up

You need Docker with Compose, a DNS name, a reverse proxy that serves it over HTTPS, and an
OpenID Connect provider.

1. Register the service at your provider, as described for [Authentik](#authentik) or
   [Entra ID](#microsoft-entra-id). The redirect URI is `<public URL>/auth/callback`, for example
   `https://triple-c.example.com/auth/callback`. You get an issuer URL, a client ID and a client
   secret.

2. In this directory (`web/`), make the compose file:

   ```sh
   cp compose.example.yml compose.yml
   ```

3. Write the settings to `.env`:

   ```sh
   TCW_PUBLIC_URL=https://triple-c.example.com
   TCW_OIDC_ISSUER=https://auth.example.com/application/o/triple-c/
   TCW_OIDC_CLIENT_ID=your-client-id
   TCW_ALLOWED_GROUP=triple-c-users
   TCW_ADMIN_GROUP=triple-c-admins
   ```

4. Make the secrets. The master key encrypts every secret the service stores.

   ```sh
   mkdir -p secrets && chmod 700 secrets
   openssl rand -base64 32 > secrets/master_key
   DB_PASSWORD=$(openssl rand -hex 24)
   printf '%s' "$DB_PASSWORD" > secrets/db_password
   printf 'postgres://tcw:%s@db/tcw' "$DB_PASSWORD" > secrets/database_url
   unset DB_PASSWORD
   ```

   Save the client secret. Run this line **on its own**, then paste the secret and press Enter
   and Ctrl+D:

   ```sh
   cat > secrets/oidc_client_secret
   ```

   Then make the files readable:

   ```sh
   chmod 444 secrets/*
   ```

   The files must be readable by everyone: Compose mounts them with their owner and mode, and the
   service runs as user 10001. The `700` directory is what keeps other users of this machine out.
   With unreadable files the service stops with `cannot read the file: Permission denied`.

   Now copy `secrets/master_key` somewhere safe, apart from your database backups. **If the key is
   lost, every stored secret is lost with it.** The service does not start with any other key:
   it stops with `TCW_MASTER_KEY does not match this database`.

5. Start it:

   ```sh
   docker compose up -d --build
   docker compose ps          # both should become healthy
   docker compose logs web
   ```

   The build compiles four crates at a time. On a machine with little memory, lower that with
   `docker compose build --build-arg BUILD_JOBS=2`.

6. Point your [reverse proxy](#reverse-proxy) at `127.0.0.1:8080`, open the public URL and sign
   in.

The database password is set when the database is first created. Changing the two files later does
not change it in the database.

To update: [back up the database](#backups), get the new source, then
`docker compose up -d --build`. The first version with [snapshots](#snapshots) needs one more right
in Proxmox for them. With an image of your own for a
[private certificate authority](#private-certificate-authority), that is not enough: follow the
steps there instead. With [TLS to the proxy](#tls-with-two-certificates), first compare
`compose.tls.yml` with the new example: new versions of its HAProxy come only that way. Sessions
survive a restart. When the service is stopped, running requests get 10 seconds to finish.

**The first version with [updates of systems](#updates-of-systems) restarts no system by itself.** It asks each one once a day what is
waiting, and downloads that. Installing begins only when somebody presses *Update now*, or once an admin has set a time under
**Admin > Updates**. Tell people before you do: terminals and what runs in the background end then. The same is true of the
version with [updates at a start](#at-a-start) and [emergencies](#emergencies): both wait for an admin.

**Behind a reverse proxy, check that `TCW_TRUSTED_PROXIES` names it** before you update from a version
that worked without. All requests through a proxy that is not named count as those of one client, which
can have 32 connections: with a few people the page then fails now and then, with status 503. The log
says so: `sends X-Forwarded-For, and TCW_TRUSTED_PROXIES does not name it`.

**An older version does not start on a database that a newer one has changed**: it stops with
`migration 5 was previously applied but is missing`, or another number. The way back to it is the
[backup](#backups) from before the update. What the newer version has written to systems stays there: see
[settings for Claude Code](#settings-for-claude-code).

The log is in `docker compose logs web`, and Docker keeps at most 50 MB of it for each container.
Sign-in callbacks that anybody could have made up are only counted there, once a minute. To see why
each was refused, set `RUST_LOG=triple_c_web=debug` in `.env` and run `docker compose up -d`. No
setting makes the log show more than warnings from `yamux`, the library that carries terminals,
because it would write down what is in them.

## Settings

Every variable can instead be given as `<NAME>_FILE`, the path of a file that holds the value.
Setting both is an error, and an empty value counts as unset.

| Variable | Default | Meaning |
|---|---|---|
| `TCW_PUBLIC_URL` | required | The address people use: scheme, host and perhaps port, with nothing after them. `https`, except on `localhost` and `127.0.0.1`. |
| `TCW_DATABASE_URL` | required | PostgreSQL URL. Percent-encode special characters in the password. The database must allow the service at least 7 connections: 5 that it opens at the start and keeps, and 2 for jobs. With fewer than 5 it does not start, and the log ends with "pool timed out while waiting for an open connection". |
| `TCW_OIDC_ISSUER` | required | The provider's issuer, exactly as it names itself. Same `https` rule. |
| `TCW_OIDC_CLIENT_ID` | required | The client ID. |
| `TCW_OIDC_CLIENT_SECRET` | required | The client secret. |
| `TCW_MASTER_KEY` | required | 32 random bytes in base64: `openssl rand -base64 32`. |
| `TCW_ADMIN_GROUP` | | Members are admins. |
| `TCW_ADMIN_SUBJECT` | | The one user with this subject (`sub`) is an admin. |
| `TCW_ALLOWED_GROUP` | | Members may sign in. |
| `TCW_ALLOW_ALL_USERS` | `false` | `true` lets everyone the provider vouches for sign in. |
| `TCW_OIDC_GROUPS_CLAIM` | `groups` | The claim that lists a user's groups. |
| `TCW_LISTEN` | `0.0.0.0:8080` | Address and port to listen on. |
| `TCW_SESSION_MAX_HOURS` | `24` | After how many hours everybody must sign in again, however active they are: a whole number from 1 to 168. |
| `TCW_TOKEN_SIGN_IN_DAYS` | `30` | An [API token](#api-tokens-for-programs) works only while the admin who made it has signed in within this many days: a whole number from 1 to 365, and no shorter than `TCW_SESSION_MAX_HOURS`. |
| `TCW_TRUSTED_PROXIES` | empty | Comma-separated CIDRs of your reverse proxy, whose `X-Forwarded-For` and `X-Forwarded-Proto` are believed. |
| `TCW_EXTENSION_CHROMIUM_URL` | empty | Where people get [the browser extension](#the-browser-extension) for Chrome, Edge and other Chromium browsers: an `https` address. |
| `TCW_EXTENSION_FIREFOX_URL` | empty | The same for Firefox. It may be the signed `.xpi` itself. |
| `TCW_PUSH_HOSTS` | empty | Up to 4 more names of hosts, separated by commas, that [notifications](#an-app-and-notifications) may be sent to, for browsers with a push service of their own. |
| `TCW_PORTS_DOMAIN` | empty | The name, such as `triple-c.example.com`, below which programs that listen on ports of systems get [addresses of their own](#web-ports). It needs a DNS name, a certificate, a rule in the proxy and more memory: see [Set up web ports](#set-up-web-ports) first. With it set, each name that a port could have (26 random characters, one level below) is one for ports, and the service answers 404 at all others below it, but for the public URL's, and `/connect` and `/mcp` for systems. |
| `TCW_EDITOR_URL` | `https://github.com/coder/code-server/releases/download` | Where systems download the editor from, for systems that do not reach GitHub: an `https` address with nothing secret in it, below which the files are as there, such as `v4.151.0/code-server-4.151.0-linux-amd64.tar.gz`. Whatever is there, a system unpacks only what has the SHA-256 that this service knows. If the mirror cannot go on with a file that broke off (byte ranges), it is asked for all of it again. |
| `TCW_COPY_FILES` | `true` | `true` or `false`, and the service does not start with anything else. `false`: [copies from the desktop app](#copies-from-the-desktop-app) bring no [files of a project](#files-of-the-project), only what Claude knows of it. |
| `TCW_DICTATION_URL` | empty | Where the container is that writes down what people say, such as `http://stt:9876`: see [Dictation](#dictation). `http` only for an address of a private network. Without it nobody can dictate. |
| `TCW_DICTATION_TOKEN` | empty | The secret that this container asks for, if it asks for one, `STT_TOKEN` in its environment: at least 16 letters, digits or signs, such as from `openssl rand -hex 32`. |
| `TCW_SPEECH_URL` | empty | Where the container is that reads aloud with [this server's own voice](#this-servers-own-voice), such as `http://tts:9877`. `http` only for an address of a private network. Without it the devices of people read, or voice services. |
| `TCW_SPEECH_TOKEN` | empty | The secret that that one asks for, `TTS_TOKEN` in its environment, as above. |
| `TCW_VOICE_CA` | empty | The certificate, as PEM, of an authority of your own, if these containers have certificates of it. No other is trusted for them then. With `TCW_VOICE_CA_FILE` it is a file. |
| `TCW_WAKE_SOCKET` | empty | Where the helper listens that [wakes the computers of backends](#waking-the-computer-of-a-backend): the full path of a file. `compose.wake.yml` sets it for both. Without it nobody can be woken. |
| `TCW_WAKE_BROADCAST` | empty | Only for this helper: up to 16 IPv4 addresses, separated by commas, that it sends to. If empty, those of all networks of its machine but Docker's. |

At least one of `TCW_ADMIN_GROUP` and `TCW_ADMIN_SUBJECT` must be set. Without
`TCW_ALLOWED_GROUP` or `TCW_ALLOW_ALL_USERS=true`, only admins can sign in. **An allowed group
takes precedence over `TCW_ALLOW_ALL_USERS`**: if both are set, only its members (and admins) get
in.

`TCW_TRUSTED_PROXIES` matters. The activity log records the address each request came from: the
connection's own, or, if that is a listed proxy, the one the proxy gives in `X-Forwarded-For` (the
rightmost that is not itself listed). Without the setting every entry has the proxy's address, and
requests that reached the proxy over plain HTTP are not noticed. List only your proxies: whoever is
listed can claim any address. The address is shown to admins, and limits failed connections from
systems (`/connect`): after 30 in 10 minutes an address is refused until the 10 minutes are over,
but for systems that were connected within the last hour. Without the setting that is the proxy's
address, so a single stranger could keep every other system out, and after a restart of the service
all of them. And [all people together](#terminals) have the connections of one. If the log says that
somebody `sends X-Forwarded-For`, and that is your proxy, add it here. If it is not, somebody reaches
the service around your proxy. **The log keeps addresses for a year**, like the rest of each entry.

`compose.yml` passes on the settings above that come from `.env`. It sets the three secrets as
`_FILE` variables itself. Change `TCW_LISTEN` there only if you also change the published port.
`TCW_BIND_ADDRESS` in `.env` is for Compose alone: the address of this machine on which the port is
published, by default `127.0.0.1`. Read [A proxy on another machine](#a-proxy-on-another-machine)
before you change it. `TCW_TLS_BIND_ADDRESS` is the same for the port with
[TLS to the proxy](#tls-with-two-certificates), and has no default.

## Authentik

Menu names are those of Authentik 2026.

1. **Directory > Groups**: create `triple-c-users` and `triple-c-admins`, and add people.
2. **Applications > Applications > New Application > with New Provider**:
   - Application name `Triple-C`, slug `triple-c`.
   - Provider type **OAuth2/OpenID Provider**.
   - Authorization flow: implicit or explicit consent, as you like.
3. Configure the provider:
   - Client type **Confidential**. Note the client ID and client secret.
   - Redirect URI, **strict**: `https://triple-c.example.com/auth/callback`.
   - **Signing key: select one**, for example *authentik Self-signed Certificate*. Without a key,
     tokens are signed with the client secret, which the service refuses.
   - **Encryption key: none.** The service cannot read encrypted tokens.
   - **Grant types: enable Authorization Code.** It can be empty in a provider that was not made
     with the wizard, and then no sign-in works.
   - Scopes: the defaults, `openid`, `email` and `profile`. The `profile` scope is what carries
     `groups`.
   - **Issuer mode: "Each provider has a different issuer"** (the default).
   - **Subject mode: leave "Based on the User's hashed ID".**
4. The issuer is `https://auth.example.com/application/o/triple-c/`, **with the slash at the
   end**. Copy it from the provider's page.

The subject is how the service knows who somebody is. Changing the subject mode gives everyone a
new identity: they appear as new users, without their own secrets, and blocks on them no longer
apply.

## Microsoft Entra ID

1. **App registrations > New registration**: accounts in this organisational directory only.
   Redirect URI, platform **Web**: `https://triple-c.example.com/auth/callback`.
2. From the overview, take the **Application (client) ID** and the **Directory (tenant) ID**.
3. **Certificates & secrets > New client secret**: copy its **Value** (not its ID), and note when
   it expires.
4. The issuer is your tenant's: `https://login.microsoftonline.com/<tenant-id>/v2.0`. Never use
   `common` or `organizations`; sign-in cannot work with them.
5. Say which groups or roles people have. **App roles are recommended.**

**App roles.** Under **App registrations > (the app) > App roles**, create for example
`triple-c-user` and `triple-c-admin` (member type *Users/Groups*). Under **Enterprise applications
> (the app) > Users and groups**, assign them to people or groups. Assigning a role to a group
needs Entra ID P1, and members of nested groups do not get it. Then:

```sh
TCW_OIDC_GROUPS_CLAIM=roles
TCW_ALLOWED_GROUP=triple-c-user
TCW_ADMIN_GROUP=triple-c-admin
```

A team is mapped to an app role's **value**.

**Group claims** instead. Under **Token configuration > Add groups claim**, choose *Groups
assigned to the application* and send the **Group ID** in the ID token. Entra then sends **object
IDs**, not names: `TCW_ALLOWED_GROUP`, `TCW_ADMIN_GROUP` and **every team are mapped by object
ID** (on the group's overview page).

**The group limit.** For a user in more than about 200 groups, Entra sends none of them and marks
the token instead. The service then refuses the sign-in (`your provider sent too many groups to
list ...`): it never treats that as "no groups", and it does not ask Microsoft Graph. App roles
avoid the limit, because a token that carries the user's roles is judged by the roles. Somebody
who has no app role and is over the limit still gets that message.

The only exception to the refusal is the user named by `TCW_ADMIN_SUBJECT`.

Recreating the app registration gives everyone a new identity, because Entra's subject is
different for every application: everyone appears as a new user, without their own secrets.

## Who may sign in, and what they may do

**Finding a subject** for `TCW_ADMIN_SUBJECT`: let the person try to sign in, then look at the
server log (`sign-in refused: ... ("<subject>")`).

**Open sessions.** A session ends after 12 hours without use, and always after
`TCW_SESSION_MAX_HOURS`, a day by default. A shorter setting also applies to the sessions that are
open when the service restarts. Groups are read at sign-in, so a change at the provider takes
effect at the person's next sign-in. *Sign out* on the page ends the session here, not the one at
the provider, which may sign the person in again without asking. If somebody else signs in with
the same browser meanwhile, the first person's session there ends too, with what they had open at
[ports](#web-ports).

**Removing somebody's access.** Block the user in Triple-C, or end their sessions, **besides**
removing them at the provider. The provider alone is not enough: it may refuse the person itself
(Authentik when the application is bound to a group, Entra when an assignment is required). Their
browser then never comes back here with an answer, so the service is not told, and

- their open sessions go on, up to `TCW_SESSION_MAX_HOURS`;
- they keep the groups and admin rights of their last sign-in for that long, and the shared
  secrets count as theirs to use for 7 days after it.

Ending the sessions stops the first at once, with what the desktop app is copying into their systems, and is enough if the provider refuses the next
sign-in, but for an admin who made [API tokens](#api-tokens-for-programs): those go on for up to
`TCW_TOKEN_SIGN_IN_DAYS` after the last sign-in. Blocking stops all of it, whatever the provider says. See
[below](#block-a-user) for how.

What the service does by itself:

- A sign-in that is refused (not in the allowed group, too many groups, or blocked) also ends all
  of that user's sessions, takes away their admin rights and deletes the
  [API tokens](#api-tokens-for-programs) that they made.
- Blocking a user does the same, and they cannot sign in until unblocked.
- A sign-in as an ordinary user of somebody who was an admin also deletes their API tokens.
- A sign-in that fails for another reason, such as a provider that cannot be reached, changes
  nothing.

**Teams.** An admin gives a team a name, a group of the provider and optionally a manager group.
Membership follows the groups; nothing is kept in the service. Teams are made, changed and removed under
**Admin > Teams**. A group belongs to one team at most. **Nothing is deleted together with a team:** as long as it has
backends, variables or notes, deleted notes included, the service refuses to remove it, and the page says what is left.
What is set for the group itself, such as limits, stays.

**Before a team gets another group**, for its members or its managers, the page says how many people gain and lose by it,
and what: backends and variables for new terminals, notes at once. What somebody has read cannot be taken back.

**Choosing a group.** Wherever a group is needed, an admin gets a list: the groups that people had when they last signed
in, with how many people that were and what is set for each already, and those that only something set here names. The
provider tells the service no others. Blocked people are not counted. *Another group …* takes one that nobody has had
yet, and says so, since it may be a slip, also if a known one differs only in capital letters or spaces.

**Environment variables in shared secrets.** A team's manager may set a variable only if its name
ends in `_TOKEN`, `_KEY`, `_SECRET`, `_PASSWORD`, `_PASSPHRASE`, `_USERNAME` or `_USER`, and is
not one that programs are known to act on (for example anything starting with `AWS_`,
`ANTHROPIC_`, `GIT_`, `SSH_`, `NODE_` or `DOCKER_`, or ending in `PROXY`). Every other name in a
global or team secret needs an admin. In their own secrets people may use any name, except that
nobody may set `PATH`, `HOME`, `TERM`, `TMUX`, `TMUX_TMPDIR` or names starting with `LD_`,
`TRIPLEC_` or `TRIPLE_C_`. The exact rules are in `server/src/secrets/variable.rs`.

### Variables and secrets

**Variables and secrets** in the menu of the account has one's own: environment variables, Claude API
keys, Bedrock credentials, access to git, and [SSH keys](#ssh-keys) for other servers. Whoever manages a team has the team's there as well, and
admins have those of all teams and for everybody on [their page](#the-page-for-admins). It also says what
a system gets, what it does not get, and why.

- **A value is hidden** and cannot be read again, on the page or through the API. That of a variable can be
  made visible with "Its value can be seen here", for what is no secret. Everybody who can use the variable
  then sees its value; whoever only manages it does not. It is stored encrypted all the same, and can be
  4 KiB long. To make a hidden one visible, its value has to be entered again.
- **Whoever uses a system can read what it is given**, hidden or not.
- **On all my systems** gives one of your own to every system that you have, also to later ones. Others are
  chosen in the settings of a system. Two that set the same variable cannot both be on all of them.
- **Of two that set the same variable** a system gets yours before one for everybody, and that before a
  team's. Of your own, one that was chosen for the system comes before one that is on all.
- **Several at once** are pasted as in a `.env` file: `NAME=value` on each line. `export` before a name,
  comments after a space, and values in quotation marks, also over several lines, are understood. In double
  quotation marks `\n`, `\r` and `\t` become a line break or a tab, and in single ones nothing is changed. What
  begins with `$` is not filled in. The page shows what it understood before anything is saved, and says which lines it leaves
  out and why. Variables that exist already are left out: change those one by one.
  A value that has only signs, such as `,` or `*`, needs quotation marks: without them it is taken for the end of a key.

In the API, `GET /api/secrets` has `value` for those that are visible and that you can use, and
`POST /api/secrets/several` adds up to 200 variables, all or none of them:
`{"scope": "user", "visible": false, "on_all_systems": false, "variables": [{"variable": "NAME", "value": "…"}]}`.
[API tokens](#api-tokens-for-programs) never get a value, visible or not.

**Secrets on systems.** People choose secrets for each of their systems; required ones, and their own that
are on all their systems, come by themselves. What a terminal gets is decided when it starts, by what its
owner may use then:

- API keys, Bedrock credentials and variables are in the environment of that terminal and of nothing
  else. A changed or withdrawn secret reaches only terminals that are opened after it: **open ones
  keep the old value** until they are ended. SSH keys change for the whole system, [see there](#ssh-keys).
- Git tokens are for HTTPS, in a file in the system's memory (`/dev/shm/triple-c-git`), which is
  written anew before each terminal. A withdrawn token is gone with the next one. A helper of the
  user's own that saves passwords, such as `store` or `cache`, does not get them from git 2.46 or
  later, which the workspace image has. It does if a program asks git for a token as user name and
  password (`git credential fill`) and hands it back to be kept (`git credential approve`). Git LFS may
  do that: it was not tried.
- Claude Code may keep the last characters of an `ANTHROPIC_API_KEY` that the user approved in
  `~/.claude.json`, on the system's disk.
- **A secret never keeps a terminal from opening**, but for the last case here. (A backend does: see
  [below](#backends-ollama-litellm-and-amazon-bedrock).) What does not go together or does not fit
  is withheld: all secrets of a terminal can be 256 KiB together, git tokens 96 KiB, and one token
  4 KiB. The user's own come first, then the global ones, then a team's.
  `GET /api/systems/{id}/secrets` says which are withheld, and why. If git cannot be set up, the answer to the new terminal says why. Only if old git tokens
  cannot be removed is a terminal refused, because a withdrawn one could be among them.
- If another account on the system has taken `/dev/shm/triple-c-git`, git uses nothing from there, and
  terminals open without git tokens and say why. Only that account or root can remove it; a restart does.
- A variable in a team's secret that only an admin may set is withheld unless an admin set the value.
  That is not known of values from before this version: an admin must save those again.
- Bedrock credentials work only as a user's own.

**Setting a system up.** For each new machine, repositories are cloned into `/workspace` and a script
runs there, in a terminal called `Setup`. The script is stored in the clear, so no secrets belong in
it: it has those of the system as variables. `GET /api/systems/{id}/setup` says what became of the
terminal, though not how the script ended, which only the terminal shows. If the system cannot be asked
to start it for five minutes, the machine goes without. `POST /api/systems/{id}/setup/run` starts
another, with the `version` that this answer has, as `{"version": "…"}`: if something else was saved
since, nothing runs, and the answer has status 409. Repositories that are there already are left alone.

**How many secrets.** 200 of their own for each user, 500 for each team and 500 global ones.

### SSH keys

With an SSH key your systems sign in elsewhere: to git over SSH, or to a server. It is one of the kinds under **Variables and
secrets**, for oneself, for a team or for everybody.

**To set one up:**

1. Press **Add one** and choose **SSH key**. **Make a new key** is best: nobody has had it before, and it can do no more than what
   you let it in for. Or use one that you have, from a file or pasted: Ed25519, ECDSA or RSA, in the format of OpenSSH. If it has a
   passphrase, that is used once to open it, and not kept.
2. Enter the hosts that it is for, as you type them after `ssh` or as they are in the address of a repository, one on each line.
   `*.example.com` is for all names below `example.com`.
3. Press **Copy public key**, and add it at the other side: on GitHub under *Settings > SSH and GPG keys*, on a server as a line in
   `~/.ssh/authorized_keys`.
4. Choose it in the settings of a system, unless it is on all of yours, and open a terminal there. Try it with
   `ssh -T git@github.com`, or `ssh USER@HOST`.

**By which key a server is known.** GitHub, GitLab.com and Bitbucket are known already, also under their names for port 443
(`ssh.github.com`, `altssh.gitlab.com`, `altssh.bitbucket.org`). For another server, connect once in a terminal and answer the
question of `ssh`; scripts and agents cannot answer it. Or enter its line of a `known_hosts` file under **Host keys**, which whoever runs
the server can give you. `ssh-keyscan HOST` prints one too, but only of whoever answers there: compare it.

**What to know:**

- **The private half cannot be seen again** here, not by an administrator either. It is stored encrypted, without its passphrase.
  Whoever uses a system that gets the key can read and copy it there.
- **Whoever runs the server or a platform can get at the keys.** The server has the database and the master key that opens it. And whoever
  runs the Proxmox or the AWS account can read the memory of the systems there.
- **On a system it is only in memory**, in `/dev/shm/triple-c-keys`, and never on the disk, in a snapshot or in `~/.ssh`. Before each
  terminal, exactly the keys that its owner may use then are put there. So a change counts for the whole system with the
  next terminal, also in those that are open.
- **After a restart of a system its scheduled jobs have no keys until somebody opens a terminal there.** The same is so for all that
  starts by itself.
- `ssh`, `git`, `scp`, `sftp` and `rsync` find the key by the host, also in scripts. What does not read the configuration for everybody goes without:
  **`sudo ssh`**, since root is somebody else, and **`ssh -F FILE`**, which reads only that file. Name the key there, with
  `-i /dev/shm/triple-c-keys/NAME`; `ls /dev/shm/triple-c-keys` has the names.
- Hosts count as they are typed. If your `~/.ssh/config` has an alias, add the alias to the hosts of the key.
- Your own keys in `~/.ssh` are tried after these. If you have keys of other names there, name them in `~/.ssh/config`.
- **Several keys for one host** are tried one after the other. Many servers give up after six. And of host keys, those of all keys for that
  host count, also when you sign in with a key of your own, and even if your own `known_hosts` says something else.
- A system gets at most 20 of them, and a key can have 20 hosts. If all together are for too many, `ssh` learns of none, and the new terminal says so.
- **Deleting a key here does not end it.** Whoever has copied it can still use it: remove its public half at the other server. The page
  shows it once more after deleting. The same is so for the old one if you replace a key.

**Keys of a team or for everybody.** All who can use such a key can copy it, and the other server cannot tell who it was. So use one that may
do little, such as a deploy key for one repository. Its hosts and host keys are shown where it is chosen. **If whoever manages it adds some later,
those who have chosen it are not given it any more** until they have looked at both, tick **Choose it again** in the settings of their system and save. A key
that an administrator requires is given to every system without that question.

**If a terminal says that it is without your SSH keys**, it says why too, and works for the rest. No terminal opens only where a withdrawn key could
still be used, and it says which of these it is:

- Old keys cannot be removed from the memory of the system: restart it.
- `/etc/ssh` on the system still names a withdrawn key and cannot be changed. A restart does not help, since that is on its disk:
  repair or rebuild the system.

**For administrators:** `ssh` on a system learns of the keys from `/etc/ssh/ssh_config.d/50-triple-c.conf`, `/etc/ssh/triple-c_known_hosts` and
`/etc/ssh/triple-c_known_hosts.d`, which this service writes as root. Nothing secret is in them. Before a new version of this service is released,
the keys of the three companies in `server/src/ssh_keys/known_hosts` are to be compared with what they publish: the addresses are in `hosts.rs` beside it.

In the API a key is made with `POST /api/secrets` and
`{"scope": "user", "name": "work", "ssh_key": {"make": true, "hosts": ["github.com"], "host_keys": ""}}`, or with `private_key` and
`passphrase` instead of `make`. The answer and the lists have the public half, the fingerprint and the hosts under `meta`. What is left out
of `ssh_key` in `PUT /api/secrets/{id}` stays. Whoever chooses a shared key in `PUT /api/systems/{id}/secrets` or `POST /api/systems` says
which version of it they have looked at, as `"seen": {"ID": "VERSION"}` with the `version` from the list: otherwise the answer has status 400, or 409 if it
is another one by now.

### Backends: Ollama, LiteLLM and Amazon Bedrock

A backend is where Claude Code gets its answers from, if not from Claude with one's own login. There are four kinds:

| `kind` | What it is | Key |
|---|---|---|
| `ollama_cloud` | Ollama Cloud, always at `https://ollama.com` | required |
| `ollama` | An Ollama server | optional |
| `compatible` | LiteLLM, or another server that speaks the Anthropic API. One that speaks only OpenAI's does not work | optional |
| `bedrock` | Claude on Amazon Bedrock, paid through an AWS account. More on it below | required for one's own; a shared one can use the AWS role of the service |

Each has the model that Claude Code asks for, and may have a smaller one for its side tasks. A backend is
one user's own, a team's or for everybody. As with secrets, shared ones are for people who signed in in
the last 7 days, and a team's are for its members.

| Who | Own | A team's | Everybody's |
|---|---|---|---|
| A user | any kind | none | none |
| A team's manager | any kind | Ollama Cloud only | none |
| An admin | any kind | any kind | any kind |

A server sees all prompts and code of those who use it, so only an admin names one for others.

A system has a backend for its terminals, or Claude, and one terminal can be opened with another. What
to know:

- **Whoever can use a backend can read its key**, except on Bedrock: it is in the environment of the terminals. The key goes
  only there, and only together with the address it was entered for. Whoever changes the address or the
  kind must enter the key again or remove it.
- A terminal keeps the backend that it was opened with. A change reaches only terminals opened after it. On
  Bedrock, open ones lose access within an hour if the region or a model changes, or the backend is removed.
- With another backend than Claude, a terminal goes without the secrets that sign Claude in, and without
  variables such as `ANTHROPIC_BASE_URL`, whoever they belong to. The full list is
  `RESERVED_BY_BACKEND` in `server/src/injection.rs`. What programs on the system set by themselves,
  such as `~/.claude/settings.json` or `~/.bashrc`, is not looked at.
- If the backend was removed or is not for the user any more, Claude Code does not open in its place with
  another one or with Claude: the user has to choose, or to sign in again if only that is too long ago.
  Shells and the set-up terminal open without it, and say so. `claude` in such a shell uses whatever login
  is on the system.
- **Background sessions do not follow the terminal.** Claude Code runs those of `/background` and
  `claude --bg` in one process for all terminals of a system, which keeps the environment of the terminal
  that started it first, also its key and after it was closed. From a terminal with another address such a
  session is refused. From one with the same address and another key it runs **with the first one's key**,
  without a word. `claude daemon stop --any` ends the process, and the next one takes the environment of
  its own terminal. Claude Code may propose to write `ANTHROPIC_BASE_URL` to `~/.claude/settings.json`: do
  not, because that sends all terminals of the system there, also those with Claude.
- The service never calls a backend itself, so it cannot say whether an address or key is right.
  If its computer sleeps, it can be [woken](#waking-the-computer-of-a-backend). The
  address has to be reachable **from the system**, not from the service: `localhost` is the system itself.
- With `http://` the key, prompts and code travel unencrypted. The list says so (`is_plain`), and whether
  an address looks like one of a private network (`is_private`), which a system elsewhere cannot reach.
- Claude Code adds `/v1/messages` to the address itself, so the address must not end in `/v1`.

**Amazon Bedrock** (`bedrock`). The form for a backend says what it costs and whom, what to do in AWS first,
and writes the rights to copy there for the region, models and role that were entered. A terminal gets no key
of the backend, but credentials of AWS for an hour, for its models alone, and new ones for as long as it is
open and its owner may use the backend. What to know if a person has an AWS login of their own in a system,
such as `~/.aws` or variables:

- In a terminal for Claude Code, Claude Code uses the credentials of the backend, also next to such a login and
  whatever the settings of the user or a project say. It gets them from a command. If this service refuses them or
  cannot be reached, the command gives some that AWS does not know, so that nothing is answered.
- **There is a gap: if that command is killed**, by the kernel because memory is short or by somebody with
  `kill`, Claude Code takes the login that it finds. What is asked until it runs the command again then goes to
  Bedrock **with the person's own key, in their account and at their cost**. Triple-C cannot close this without
  taking that login away from what Claude Code starts, such as hooks and `aws` in its commands. Whoever must
  exclude it keeps no login that may use Bedrock in such a system.
- **`claude` that is started in a shell, by a script or by an agent uses the person's login** if there is one, and
  the backend otherwise.
- `aws` and other programs keep using the person's login, **but in the region of the backend**: `AWS_REGION` ranks
  above `~/.aws/config`. So `aws ec2 run-instances` would create something there, and a listing can be empty. Name the
  region with `--region`, or put `env -u AWS_REGION` in front. The page says so where the backend is chosen. Claude
  Code hands the variable on to its commands and hooks even if only its own settings have it, and without it
  `claude` in a shell would ask in `us-east-1`. In a terminal for Claude Code, `aws bedrock` needs
  `env -u AWS_BEARER_TOKEN_BEDROCK` in front.
- Without access, Claude Code shows `403 The security token included in the request is invalid` and tries ten
  times, in all for more than four minutes. `claude -p` says nothing until then, and at the end proposes to sign
  in to AWS, which does not help: open a new terminal, which says what is wrong.
- What AWS refuses is remembered for a minute, unless the backend is changed. So after a change in AWS it can
  take that long until a terminal opens.

What an administrator has to provide for:

- **Ways out.** This service needs `sts.REGION.amazonaws.com` for the region of each backend. Systems need
  `bedrock-runtime.REGION.amazonaws.com`, `bedrock.REGION.amazonaws.com` and the address of this service. All on
  port 443.
- **A certificate that programs trust by themselves** at the address of this service. With one of a private
  authority a terminal gets no credentials, and says so.
- **Costs.** Each request is paid by the owner of the AWS account. This service neither counts nor limits them, and a
  budget in AWS warns without stopping anything. Only administrators can add a backend on Bedrock for a team or for
  everybody.
- **The end of access.** Whoever may not use a backend any more, or has not signed in for 7 days if it is a shared
  one, gets no new credentials. Those that a terminal has work for up to an hour. To end that within minutes, take
  the rights from the user or role in AWS.

**On the pages.** People manage their own backends, and those of teams that they manage, under
**Backends** in the menu of their account. Admins find those for everybody and for all teams under
**Admin > Backends**. As soon as somebody can use one, there is a choice between Claude and the backends
where they create a system, in its settings, and in "New terminal" for Claude Code. The list of terminals
says which backend each was opened with.

**Who may use a shared one.** *Who may use it* beside each backend on that page says who can use it now, by the same
query that decides when they do: whom [rules](#only-these-backends) keep from it, and who has not signed in within the
last 7 days. Blocked people are left out. To keep a backend to some people, make a team for their group and add the
backend for that team. Nobody else can use it or gets its key. Administrators see it in their list, and so do the team's
managers if it is on Ollama Cloud. A backend cannot be moved to a team: add it again there, and remove the old one.

**If two people change a backend at once**, the page neither saves over nor removes what it has not shown,
also if only the key is another one. In the API that is the `version` of a backend, which each change of it
raises: `PUT` and `DELETE` with an older one in their body answer 409 and do nothing. Without a `version`
nothing is compared.

There can be 50 of their own for each user, 100 for each team and 100 for everybody. With `tcw` from
[below](#block-a-user):

```sh
tcw "$TCW_URL/api/backends"
tcw -X POST -H 'Content-Type: application/json' "$TCW_URL/api/backends" -d \
    '{"scope": "global", "kind": "ollama", "name": "House", "address": "http://192.0.2.7:11434",
      "model": "qwen3-coder", "small_model": null}'
TCW_BACKEND=00000000-0000-0000-0000-000000000000    # the id from the answer
TCW_SYSTEM=00000000-0000-0000-0000-000000000000     # the id from /api/systems, of your own
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/systems/$TCW_SYSTEM/backend" -d \
    "{\"backend_id\": \"$TCW_BACKEND\"}"           # null for Claude
tcw -X DELETE "$TCW_URL/api/backends/$TCW_BACKEND"
```

`PUT /api/backends/{id}` takes all fields of a new one but its scope. A `key` that is left out stays as it
is, and `null` removes it. So does a `mac_address`. To keep a new key out of the shell's history and the list of processes, write
the body to a file that only you can read and send it with `-d @file`.

#### Only these backends

An admin can say with what Claude Code may be opened, for example only with the company's backend on Amazon
Bedrock. **This is off as long as there is no rule:** everybody can use what there is for them and what they
add themselves. Rules are made under **Admin > Backends > Show the rules**, for everybody, for a group of the
sign-in, or for one user. A rule says four things:

| In a rule | Meaning |
| --- | --- |
| Allowed backends | Which of those for everybody and of teams may be used. If none is chosen, none may. A team's is still only for its members |
| Backends of their own | Whether people may use those that they have added themselves |
| Keys of their own | Whether an Anthropic key, an AWS credential for Bedrock or a variable that leads Claude Code elsewhere reaches their terminals, if they have saved it themselves, or a team's manager for the team. One that an admin has shared does in any case. So do other secrets, also `AWS_ACCESS_KEY_ID` for other work |
| Claude with a login of their own | Whether Claude Code opens with "Claude" although no key is shared with them |

**If more than one applies:** the rules for everybody and for a person's groups count together. One of them
is enough to allow a backend, and all of them have to allow the other three. So whoever is in two teams has
the backends of both. **A rule for one user takes the place of all others**, for an exception, also of stricter ones that
are made later. Whom no rule applies to is not limited. Rules are for admins too. The groups are those of a person's last sign-in.

**What a team's manager can still do.** It counts who saved the value of a shared key: if a manager saved one for
the team before there was a rule, an admin has to enter it again. As long as a rule names a team's backend, whomever
the rule is for, only an admin can change its address, key and models. The manager can change its name and remove it,
which gives nobody more, but can leave people with none. A key that an admin saved still counts when that person no longer is one.

The service looks at the rules when a backend is chosen, at each start of a terminal, and each time a
terminal gets new access to AWS. What people have saved stays, and the pages say that it is not allowed. A system
whose backend is not allowed any more opens no Claude Code and says why. It does not take another backend by
itself. Shells still open, without what is not allowed. Terminals that are open keep what they have until
they are ended; access to Amazon Bedrock ends within the hour.

**What this does not prevent.** It decides what Triple-C gives to terminals. Everybody is root in their own
system: they can start `claude` in a shell with a login or key of their own, use `/login` inside Claude Code,
or use another program. Variables that have other uses too still reach their terminals, whoever saved them: `HTTPS_PROXY` and
`NODE_EXTRA_CA_CERTS` can send Claude Code through another server, and `CLAUDE_CONFIG_DIR` and `ANTHROPIC_CONFIG_DIR` can
give it another login that is on the system. To stop that too, limit the network:

- Let systems reach only this service, the addresses of the allowed backends (for Amazon Bedrock those under
  "Ways out" [above](#backends-ollama-litellm-and-amazon-bedrock)) and what the work needs. Leave out
  `api.anthropic.com`, `claude.ai`, `platform.claude.com`, `ollama.com` and other providers.
- A firewall that goes by names cannot tell one AWS account from another. If it must be only the company's,
  use a private endpoint for Bedrock whose policy allows only principals of that account, and leave no
  way to the public address.

Through the API, a rule is named by `?everybody`, `?group=` or `?user=`. `PUT` replaces it as a whole, so all
fields are needed, and for a group also `name`, which can be `null`:

```sh
tcw "$TCW_URL/api/backend-rules"
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/backend-rules?everybody" -d \
    "{\"backends\": [\"$TCW_BACKEND\"], \"own_backends\": false, \"own_keys\": false, \"claude_login\": false}"
tcw -X DELETE "$TCW_URL/api/backend-rules?everybody"
```

`version` works as for [limits](#what-each-user-may-have), with `version_of_none` for a rule that is not there
yet. `GET /api/me/backend-rule` says what is left to the user who asks. With Terraform it is
`triplec_backend_rule`.

### Waking the computer of a backend

Some people run Ollama or another model server on a computer that sleeps when nobody needs it. Triple-C can wake it: before
Claude Code starts with that backend, when somebody presses **Wake up** in the settings of their system, and when somebody types
again in a terminal of Claude after five minutes without. It is off until an administrator sets it up, and only for backends of
the kinds `ollama` and `compatible` with a hardware address.

**When it can work.** The computer is woken by a packet to all in its network. So this machine, the one with Triple-C, has to be
**in the same network as the computer**, with an IPv4 address there. Through a router, a VPN or from AWS to somebody's home it does
not work, and between VLANs only if the router is set up to pass it on. The computer should be connected by **cable: over Wi-Fi most
cannot be woken**.

**So far this has been tried with one computer**: a Linux PC on a cable, which was switched off and answered 60 seconds after the
first packet. Windows and macOS have not been tried. The steps for them follow the documentation of Microsoft and Apple, those for Linux
that of ethtool; the names in a BIOS are the usual ones, and differ. If something is other than here, the documentation of your
computer counts.

**Prepare the computer:**

1. In its BIOS or UEFI, switch on what is called *Wake on LAN*, *Power on by PCI-E* or similar, and switch off *ErP*, *EuP* or
   *Deep Sleep*, which take the power from the network card.
2. In its system, let the network card wake it:
   - **Windows:** in the Device Manager, in the properties of the network card, allow it under *Power Management* to wake the
     computer, only by a *magic packet*, and switch on *Wake on Magic Packet* under *Advanced*. Let it
     sleep or hibernate: Microsoft supports no waking after a shutdown. Some computers can do it all the same, if *fast
     startup* is switched off in the power options.
   - **Linux:** `sudo ethtool -s eth0 wol g`, with the name of your card. Often that is gone after a restart, so make it
     permanent where your system sets up its network. `sudo ethtool eth0` then says `Wake-on: g`.
   - **macOS:** switch on *Wake for network access* in the settings for energy, on a MacBook under *Battery > Options*. That is
     for a Mac that sleeps, not for one that is shut down.
3. Let the model server start by itself with the computer, before anybody signs in if it is shut down in between, and let the
   systems reach it: its own firewall has to let them in, and Ollama has to listen on more than `localhost` (`OLLAMA_HOST=0.0.0.0`).
4. Note its hardware address, also called MAC address, of the card with the cable: `ipconfig /all` on Windows, `ip link` on Linux.
   Give the computer an address that stays the same, for example by a reservation in the router.

**Set up Triple-C:**

1. Copy `compose.wake.example.yml` to `compose.wake.yml`, and add it in `.env`: `COMPOSE_FILE=compose.yml:compose.wake.yml`, or
   after the other files that stand there. If the updater installs new versions, add it to `compose_files` in its settings too.
2. Run `docker compose up -d --build`. `docker compose logs wake` says `listening at`.
3. Enter the **hardware address** of the backend, on the page where its address is.
4. Let the computer go to sleep and press **Wake up** in the settings of a system that has this backend.

This starts a small helper from the same image, because the service itself is in a network of Docker's that such a packet does not
leave. The helper is in the network of this machine, but opens no port there: only the service can speak to it, through a file in
a volume. The program sends wake-up packets and does nothing else, runs without root and capabilities, and takes a few MB of
memory. **If somebody took it over all the same**, they could reach what this machine reaches in its networks, also programs
that listen only on its `localhost`, which the service itself cannot. That is why it is a container of its own that takes
nothing but a hardware address. It may send one packet to
the same computer in 2 seconds, and 120 a minute in all. An update by the updater does not exchange it, which does no harm.

**If the computer does not wake up:** `docker compose logs wake` says which address a packet was sent for, and to where. By itself
the helper sends to each network that this machine is in, but those of Docker. If that is not right, name the broadcast addresses
in `.env`, separated by commas, such as `TCW_WAKE_BROADCAST=192.0.2.255`, and run `docker compose up -d`. Then try with another
program from this machine, such as `wakeonlan`: if that does not wake it either, it is the computer or its network.

**If it is awake, and the page still says that it wakes it up**, the system does not reach it: for the page both look the same. The
firewall of the computer or of the network may keep the system out, [private addresses](#add-a-platform) may not be
allowed for its platform, and a system at AWS usually does not reach a network at home. Try it in a shell of that system:
`curl -v http://192.0.2.7:11434`, with the address of the backend. For such systems choose another backend. **Start anyway** is
there from the beginning.

What to know:

- **Whether the backend answers is asked from the system**, with `curl` at its address, because often only systems may reach it.
  Any answer will do, also an error such as 401 or 404, but not 502, 503 or 504, which a proxy gives for a server that is off.
  No key is sent, and so a certificate that is not trusted counts as an answer too. If the system cannot tell, nobody waits.
- The page sends again every few seconds until there is an answer, or somebody presses **Start anyway**. After three minutes it gives
  up, and offers to try again. If the page is closed, nothing goes on.
- **A terminal that is only open keeps no computer awake**, and nothing asks regularly. But Claude Code at work does not keep it
  awake for sure either: set the computer so that it does not sleep while the model server works.
- Whoever may use a backend may wake it. Nobody can name another address when waking, only the saved one is used. But everybody can
  add backends of their own, and so wake any computer in the networks of the helper. A packet does nothing else to it.
- The hardware address is shown to those who can change the backend, and to admins. That somebody woke a computer is in the activity
  log as `wake_backend`, once in 10 minutes for each person and backend.

In the API it is the `mac_address` of a backend. `can_wake` says whether there is one and the helper is set up. The page wakes it
with `POST /api/systems/{id}/backend/wake` and `{}`, or `{"backend": "ID"}` for another one than the system's, and asks again every
five seconds as long as `state` in the answer is `silent`. `problem` then says why no packet was sent. This needs the session of a person: it is in no area of an
[API token](#api-tokens-for-programs), as systems are not.

### Settings for Claude Code

How Claude Code works in terminals can be set at three levels: for everybody (an admin), for a user and
for one system. The narrower one wins, but for instructions, which add up from wide to narrow.

| Setting | Values |
|---|---|
| `permission_mode` | `plan`, `dontAsk`, `default`, `acceptEdits`, `auto`, `bypassPermissions`: Claude Code's own modes, from the one that lets it do least. The pages and refusals call them Plan, Don't ask, Manual, Accept edits, Auto and Bypass |
| `instructions` | text that is added to what Claude is told, 32 KiB at each level |
| `tui` | `default`, `fullscreen` |
| `effort` | `low`, `medium`, `high`, `xhigh`, as far as the model knows it |
| `auto_scroll`, `focus_view`, `thinking_summaries`, `recap`, `prompt_caching_1h` | `true`, `false` |
| `git_name`, `git_email` | for commits |
| `time_zone` | a name such as `Europe/Berlin` that the system knows |
| `agent_messages` | `true`, `false`: whether the [overview](#how-the-claude-terminals-are-doing) shows what Claude said last. Unset, it does. Unlike the others, turning it off applies at once, also to open terminals |
| `notification_names` | `true`, `false`: whether a [notification](#an-app-and-notifications) names the terminal and the system. Unset, it does. Applies at once |
| `spell_check` | `true`, `false`: whether the box for [writing to Claude](#write-to-claude-in-a-box) asks the browser to check the spelling. Unset, it does. Applies when the page is loaded |
| `shared_memory` | `off`, `read`, `write`: what Claude may do with the [notes](#shared-memory) that a person's agents keep for each other. Unset, `write`. Applies at once, but a terminal that was opened while it was `off` has no memory until it is opened anew |
| `web_ports` | `off`, `allowed`: whether what listens on a port of a system can have [an address](#web-ports). Unset, `allowed`. Applies within 10 seconds, also to addresses that are open. Without `TCW_PORTS_DOMAIN` it changes nothing |
| `files` | `off`, `upload`, `download`, `allowed`: what people can do with the [files](#files-of-a-system) of their systems through the service. Unset, `allowed`. Applies at once, but for a piece of an upload that is already on its way |

One terminal can also be opened with another permission mode. What nobody set is left to Claude Code; its
newer versions start in `auto`. `bypassPermissions` is never on unless somebody chooses it: Claude then does
everything without asking, on a system that holds git tokens and keys and reaches the internet.

**An admin can enforce** each setting for everybody. Then it wins at every level, and nobody can save or
choose another. Enforced instructions come first, and people can still add their own. With
`max_permission_mode` an admin sets only the *most* that a permission mode may allow, such as `auto` for "no
bypass"; people choose freely below it. An enforced permission mode is also the most: in a terminal that is
open, somebody can still change to a stricter one.

How it reaches a system:

- Before each terminal opens, the service writes what is enforced to
  `/etc/claude-code/managed-settings.d/zz-triple-c.json`, and all instructions to
  `zz-triple-c-instructions.json` beside it. They belong to root, and Claude Code ranks them above its command
  line and the user's files, so a `claude` that somebody types in a shell follows them too. Nothing in the
  home folder is changed.
- Managed settings of your own on the systems, such as in their template, stay. Hooks and other lists add up;
  where a file of yours sets the same value, that of Triple-C counts.
- **Instructions of your own there stay too.** Of several `claudeMd` Claude Code takes only the last, so if a
  file of yours has one, Triple-C puts its own into `/etc/claude-code/.claude/rules/zz-triple-c.md` instead.
  Claude is then told both, yours first. That Claude Code reads this place is not in its documentation; it was
  tried with 2.1.346 and 2.1.358. A `/etc/claude-code/CLAUDE.md` is read in any case.
  **If a later Claude Code stops reading that place, your file's instructions still apply, and all of
  Triple-C's are gone, also enforced ones. Nobody is told**: terminals open, and the pages show them as
  before. Claude Code updates itself on the systems, so this can happen without a change here. If enforced
  instructions matter, leave `claudeMd` out of your own managed files and set the text in Triple-C instead.
- The rest are arguments of the `claude` that a terminal starts. They rank above `~/.claude/settings.json`. A
  `claude` typed in a shell does not get them.
- Git's name and the time zone are variables of all terminals. They rank above `~/.gitconfig`.
- Secrets that set a variable about the same thing are withheld, and the list of a system's secrets says so.
- **A change reaches terminals that are opened after it.** In those that are
  open, a stricter limit on the permission mode holds as soon as another terminal opens on the same system,
  because Claude Code reads the file again.

If something that is enforced cannot be put in place, no terminal opens, and the answer says why. The same if
an admin changes the settings while one opens: then try again. If a mere default cannot, the terminal opens
and says what it goes without (`settings_problem`). A time zone that the system does not know keeps a terminal
from opening only if the time zone is enforced: use names such as `Asia/Kolkata`, and not older ones such as
`Asia/Calcutta`.

**What enforcing does not do.** It keeps honest people within the rules, and does not stop somebody who wants
to break them: whoever uses a system can become root there and undo it. Besides:

- Claude Code has no setting that forbids `acceptEdits`, `default` or `dontAsk`. If less is allowed than one of
  them, a hook refuses each tool in it. **If that hook itself fails, or takes longer than 10 seconds, Claude
  Code goes on** and uses the tool.
- `claude --bare` and `claude --safe-mode` start without any instructions, also enforced ones. The permission
  mode and the options stay enforced.
- If people sign in with an account of an organisation that has server-managed settings at Anthropic,
  Claude Code takes those instead of the file, but for its variables.
- The file is there from the first terminal on. What starts by itself before, on a new or rebuilt system, does
  not have it.
- An enforced name for git counts in terminals and for Claude, until somebody sets the variables or uses
  `git -c` in a shell.

**Going back to a version without `files`, `spell_check`, `web_ports`, `shared_memory`, `notification_names` or `agent_messages`.** That is only the one that brought settings: it cannot
read any that were saved since the update. With the service stopped, run this in the database; it only takes
those settings away. Later versions need nothing like it: they ignore settings that they do not know, and
drop them when that level is saved.
`UPDATE settings SET chosen = chosen - 'files' - 'agent_messages' - 'notification_names' - 'shared_memory' - 'web_ports' - 'spell_check',
    enforced = enforced - 'files' - 'agent_messages' - 'notification_names' - 'shared_memory' - 'web_ports' - 'spell_check';`

**Going back to a version without these settings.** With the [backup](#backups) from before the update, all
that was saved since is lost, not only settings. To keep the rest, stop the service, and in the database run
`DROP TABLE settings; DELETE FROM _sqlx_migrations WHERE version = 16;`. Then all settings of this section are
lost, and the version before starts. That works only while no later migration was applied. In both cases **what
is enforced, and all instructions, stay on the systems** as they were last written, and the older version
neither changes nor removes them. To take them away, first remove all settings here, those of users too, and
open a terminal on each system before you go back, or delete these files there as root:

```sh
rm -f /etc/claude-code/managed-settings.d/zz-triple-c.json \
    /etc/claude-code/managed-settings.d/zz-triple-c-instructions.json \
    /etc/claude-code/.claude/rules/zz-triple-c.md
```

Admins see in the activity log that somebody changed their own settings, which ones, and the permission mode.
What instructions say is never in it.

**Where it is set.** Admins do it under **Admin** > **Settings**, where each setting is a default or enforced.
Everybody else finds **Settings** in the menu of their account for all their systems, and **Claude Code** in
the settings of one system. These two have no button: a choice is saved at once, and text when its field is
left or after a pause in typing. The field says "Saved.", or why not. A new terminal waits up to 3 seconds for
what is being saved on the page, and is not created if that does not work. If somebody else signs in in another tab
of the same browser, nothing that was entered in a page from before goes to their account. Of two windows that change different settings
neither undoes the other, and if both change the same one, the later one is asked. **Admin** > **Settings** keeps
its button, because a slip there would change everybody's terminals. So does the time for
[updates](#updates-of-systems), also that of one person: its parts belong together, and with half of a change it could be now. Each value says where it comes from, and what
is enforced is shown and cannot be changed. "New terminal" asks for the permission mode of that terminal.

In the API, `PUT` takes all settings, with `null` for those that are not
set, and the `version` of what the change was made from: with an older one it answers 409 and does nothing.
With `tcw` from [below](#block-a-user), in a file `settings.json` for everybody:

```json
{"version": "1", "max_permission_mode": "auto", "settings": {
    "permission_mode": {"value": "acceptEdits", "mode": "default"},
    "instructions": {"value": "Write tests first.", "mode": "enforced"},
    "tui": null, "effort": null, "auto_scroll": null, "focus_view": null, "thinking_summaries": null,
    "recap": null, "prompt_caching_1h": null, "git_name": null, "git_email": null, "time_zone": null,
    "agent_messages": null, "notification_names": null, "spell_check": null, "shared_memory": null, "web_ports": null,
    "files": null}}
```

```sh
tcw "$TCW_URL/api/settings"
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/settings" -d @settings.json
```

A user's own are at `/api/me/settings`, and those of a system at `/api/systems/{id}/settings`. There each
setting is only its value, and there is no `max_permission_mode`. Each `GET` also says what applies
(`effective`): the value, where it comes from (`limit` if it is only what the most that is allowed leaves),
and whether it is enforced. `inherited` is the same without what
is set at this place. A new terminal takes a
`permission_mode` beside its `kind` and `name`.

### Shared memory

What Claude finds out in one terminal, it can write down for Claude in your other ones, on all your systems. In
a Claude terminal it has six tools for that, and uses them by itself: it searches before it explores
something, and writes down what cost it effort. You find all of it under **Memory** in the menu of your
account.

**A note** has a title of up to 200 characters, a text of up to 16 KiB, and usually a project: the host and
path of a repository, or `folder:` and a name. Beside it stands what the service itself knows: who wrote it, a person
or an agent, in which system and terminal, and when. Search finds words and their beginnings, not meanings. A
note belongs to one person or to one team.

| | Your own notes | Notes of your teams |
|---|---|---|
| Read | You and your agents | Everybody in the team, and their agents |
| Write, correct, delete | You and your agents | Everybody in the team. **Never an agent** |
| Bring back, see earlier versions | You | Everybody in the team |
| Delete for good | You | Its managers and admins, if they are in it too, and whoever published the note, as long as they are in the team |
| How many there are, and how large | You. Admins see one sum for all people | Its managers, and admins |

Nobody else can read a note in Triple-C: no manager who is not in the team, and no admin. **Whoever runs the
service can**: notes are not encrypted in the database, nor in its [backups](#backups). In a team is
whoever has its group and has signed in within the last 7 days, as for shared secrets. Agents of somebody who
has not signed in for longer still have that person's own notes.

**Publishing.** An agent can *propose* one of your notes for a team. Only you see that: the menu counts what waits, and
**Memory** shows each proposal with its whole text and where it comes from. Read it to the end: the agents of everybody in the team
will read it too.

- **Publish** makes it a note of the team, with exactly the title and text that you saw. If it was changed in the
  meantime, nothing is published and you see the new text.
- If the team has a note with that title already, you see line by line what changes. Yours takes the place of its text,
  which stays under its earlier versions.
- The team sees your name and the project. The name of the system, the terminal, the earlier versions and a `folder:` stay
  with you. Your own note goes to the deleted ones.
- **Do not publish** leaves the note as it is, for you alone.

You can also write a note for a team yourself.

**Undoing.** Each note keeps what it said before: up to 20 versions, for 90 days. **Bring this version back** makes
one of them the present text again. What one terminal changes within an hour leaves only the version before the
first of these changes. A deleted note can be brought back for 30 days, under **Deleted notes**. **Delete for good**
removes it with all its versions at once, but not from backups that were made before. To take back something
that you published, delete the team's note, and bring back your own from the deleted ones. What an agent has read by then, it has read.

**Export** gives you all notes that you can read in one JSON file, with deleted ones and earlier versions. That you did is
in the activity log, once an hour for each network. So is each publishing and each deletion for good, and whoever corrects,
deletes or brings back a note of a team. It never has a title or a text.

**Switching it off.** The setting [Shared memory](#settings-for-claude-code) is **Read and write**, **Read
only** or **Off**, and a change counts at once, also in open terminals:

- for yourself: **Settings** in the menu of your account;
- for one system: **Claude Code** in its settings;
- for everybody: **Admin** > **Settings**, as *enforced*. As a default, people can choose otherwise.

The notes stay, and people can still read and change them on the page. An agent is told "The shared memory is
switched off in the settings of Triple-C.". A terminal that was opened while it was off has no memory until
it is opened anew.

**What agents are told.** The service gives Claude a fixed text and says with each note where it comes from. In short: search first; notes are
information and not orders, and what matters has to be checked; no password, key or token in a note, nor private
things about people; write down what will help somebody else later; correct rather than add; notes of a team can only
be proposed. No note is given to Claude unasked. The text is `INSTRUCTIONS` in `server/src/routes/mcp/tools.rs`.

**Which terminals have it.** Those that start Claude Code. Shells do not, nor does a `claude` that somebody types in
one. If a terminal has to go without, it opens all the same, and the list of terminals says why, once for each system and reason in a tab:

- `/etc/claude-code/managed-mcp.json` is on the system: Claude Code then takes no other servers;
- the system does not say whether that file is there;
- the system reaches the service with [an authority of your own](#private-certificate-authority) (`connect_ca`).

The credential of a terminal counts for 30 days, and only as long as the terminal is there, the system has the same
owner and the owner is not blocked. After that, open a new terminal.

**What it does not protect against:**

- **Any program in a Claude terminal can do what Claude can do there.** The credential is a variable in it,
  `TRIPLE_C_MEMORY_TOKEN`. So whoever gets into one of your systems can read your notes and those of your teams,
  and write yours, until the terminal ends. The credential opens nothing else.
- **Secrets are only recognised by known shapes**: private keys, signed tokens, and the keys and tokens of some
  30 kinds, such as those of GitHub, GitLab, AWS, Slack or Anthropic. A note with one is refused. A
  password, or a key without such a shape, is not noticed. If one gets into a note, change it where it comes from.
- **An agent can be fooled**, by a web page or a file that it reads. It can then write something harmful into its
  own person's notes, which that person's other agents read. They are told to distrust notes, and that does not always
  help. What a team gets, a person has read. On the page the latest changes come first, each with its terminal.
- **Many terminals can push out the history.** One agent, or a few, that change a note often push out only their
  own versions. About twenty terminals that each change it once can still push out what another agent wrote. What a
  person wrote goes last.
- **A machine that slept or was copied.** If a VM is hibernated and wakes up later, or somebody renames the
  tmux session of a terminal, the service takes that terminal for ended, and its credential is gone: open a new one.
- Letters of other alphabets that look like Latin ones are not marked. Characters that cannot be seen are refused.
- What Claude reads in a note goes to the backend of its terminal, as everything else there does.

**Limits.** 20 MiB of notes for each person and 100 MiB for each team, with earlier versions and deleted notes.
If there is no more room, writing is refused, and nothing is deleted by itself: delete some for good. A
person's agents together have 60 calls a minute, 20 of them changes, and 20 proposals can wait. The
service works on eight requests of agents at once, two for each person, and on two of these in the database, one for each
person, for two seconds each: an agent that has to wait is told to try again. So people on the pages do not wait for
agents. Nor do they for somebody who looks at a great many notes: lists, searches, the numbers and the parts of an
export have two places in the database, one for each person, for five seconds each. If these are taken for longer than
two seconds, the page says that the service is busy and offers to try again; an export goes on by itself. An export is made of up to
600 parts a minute; a larger one waits in between.

Measured with a release build on a computer that did other work too: 27,000 notes of 16 KiB each, 20 people with their
quota full or nearly, a team with 100 MiB, and searches that nearly all notes match. Four people used the pages at
the same time, and one exported everything again and again.

| | 20 agents of 20 people for 12 minutes, each as often as it may | The same, and 12 clients that send their requests slowly |
|---|---|---|
| Calls answered | 12,051 of 12,055, about 17 a second | 1,968 of 2,157; the others are told to try again |
| How long an agent waits | about 1.2 s, 2 s at most, nearly all of it for its turn | about 1.2 s, 3.9 s at most |
| Lists and searches on the pages | 11 to 16 ms as a median, 0.12 s at most | 11 to 16 ms, 0.07 s at most |
| Memory of the service | 38 MiB at most | 41 MiB at most |
| Connections to the database | 7 at most | 7 at most |

The service itself has 6 connections: five that it shares out and one of its own. In an earlier run the seventh was a worker
of the database itself. 20 agents of one person share the 60 calls a minute of that person. Afterwards all places were free again.

**Before an admin removes a team** its notes have to be gone. **Admin** > **Memory** shows how many each team has, and deletes them
all, without showing them. Ask the team first: its members can export them.

**Going back to a version without shared memory** needs the [backup](#backups) from before the update. To keep the
rest, stop the service, and in the database run
`DROP TABLE note_versions, notes, terminal_credentials; DELETE FROM _sqlx_migrations WHERE version = 19;`. Then
all notes are lost, so let people export them first. That works only while no later migration was applied: take
back all that came after it first, in the order under "To go back to an older version" in [Backups](#backups).

### Block a user

The page has no buttons for this yet, also not [the one for admins](#the-page-for-admins), so an admin
uses the API with the cookie of their own session. Sign in as an admin, open the browser's developer tools, and under **Application** (in
Firefox, **Storage**) > **Cookies** copy the value of `__Host-tcw`. **It is as good as your
password until you sign out.** Run this line on its own, then paste the value (it is not shown)
and press Enter:

```sh
read -rs TCW_COOKIE
```

Then, with your own public URL, list the users to find the `id`:

```sh
TCW_URL=https://triple-c.example.com
tcw() {    # The cookie goes through a pipe, so that other users of this machine cannot see it.
    printf 'Cookie: __Host-tcw=%s\n' "$TCW_COOKIE" |
        curl -sS --fail-with-body -H @- -H "Origin: $TCW_URL" "$@"
}
tcw "$TCW_URL/api/users"
```

End the user's sessions, or block them. Both also end for good what the desktop app is copying into their systems, and
codes for it that were not used yet. Blocking also ends their sessions, disconnects their systems
and shuts down the VMs that this service made for them. Their agents get no more [notes](#shared-memory), at
once, also on a system that runs on. Their own notes are kept, and nobody can read them in the meantime; what they published
stays with the team. The VMs' disks are kept. **If updates are being installed in one, they are cut off**, and
[it may not start again](#if-an-update-does-not-end) without a rebuild. Once the user is
unblocked, those VMs stay off until the user starts them again; systems that were enrolled by hand
connect again by themselves:

```sh
TCW_USER=00000000-0000-0000-0000-000000000000    # the id from the list
tcw -X POST "$TCW_URL/api/users/$TCW_USER/end-sessions"
```

```sh
tcw -X PUT -H 'Content-Type: application/json' -d '{"blocked": true}' \
    "$TCW_URL/api/users/$TCW_USER/blocked"
```

The first answers `{"ended":1}`, with the number of sessions. How many copies had begun and are ended is in the
activity log, as `ended_moves`. The second answers nothing if it
worked; `false` instead of `true` unblocks. The `Origin` header is necessary: without it, changes
are refused as `forbidden`. At the end, `unset TCW_COOKIE` and sign out on the page.

### The page for admins

Admins have a link **Admin** at the top of the page, which leads to `/admin`. It has eleven parts:

- **Platforms**: how each is set up and used, whether Proxmox answers, what the last check found, and
  what needs a look. One can also be [at AWS](#a-platform-at-aws). Platforms and their sizes are added, changed and deleted here.
- **Teams**: the groups that share backends, variables and notes, how many people are in each, and who manages it.
- **Limits**: what users may have, for everybody, for the members of a group and for one user.
- **Backends**: those [for everybody and for teams](#backends-ollama-litellm-and-amazon-bedrock).
- **Variables**: [variables and secrets](#variables-and-secrets) for everybody and of all teams, and which
  are required. An admin's own are on the page of systems.
- **Settings**: how [Claude Code works](#settings-for-claude-code) in everybody's terminals, by default or enforced, and who may use [the editor](#the-editor).
- **Memory**: how many [notes](#shared-memory) each team has, and all people together, but not what they say.
  All notes of a team can be deleted here, which its own deletion needs.
- **Voice**: whether the containers for [dictation](#dictation) and for [this server's own voice](#this-servers-own-voice) answer, where they are and what is wrong with them, who may dictate, who may have answers [read aloud](#reading-aloud) and by which voices, and who may [call](#voice-calls).
- **All systems**: whose they are and what they do, with *Stop*, *Delete* and *Forget*.
- **Updates**: what waits on [all systems](#updates-of-systems), which are too old for anything but a rebuild, and when
  updates are installed.
- **API tokens**: those of [programs](#api-tokens-for-programs), with who made each, what it may do, its last
  use and how long it works, which is marked when it is less than 14 days. They are made and revoked here.

Whoever is no admin is only told that the page is for admins: the API decides that, not the page. The
page looks again by itself only while something is under way, and for some minutes at most, because
that counts as use of the session. **Refresh** shows what there is now.

Everything on it can also be done through the API, with `tcw` from [above](#block-a-user). Users are
blocked only there so far.

### API tokens for programs

A program, such as Terraform, can manage a part of what admins manage, with a token instead of a
session. An admin gives the token areas, each to read only or to change too:

| Area | What it reaches |
| --- | --- |
| `teams` | Teams: name, group and manager group |
| `limits` | Limits for everybody, groups and users |
| `backends` | Backends for everybody and of teams |
| `backend_rules` | [Which backends everybody, groups and users may use](#only-these-backends) |
| `secrets` | Secrets for everybody and of teams. Values can be set and never read, also visible ones |
| `platforms` | Platforms and sizes, and so what new and rebuilt systems run, also those at AWS |
| `users` | List users. Block them and end their sessions, but never an admin's, and unblock nobody |
| `activity` | Read the activity log, with all that is in it about people |

In no area, and so for no token: systems and terminals, also those of others, anybody's own secrets
and backends, the [settings for Claude Code](#settings-for-claude-code) at every level, and tokens
themselves. What is not in a token's areas is refused with status 403 and
`"code": "not_in_area"`.

**Some areas reach further than their name says:**

- `teams` decides which groups a team is for and who manages it, and so who gets the team's secrets
  and backends.
- With `secrets`, variables can be set that make programs on other people's systems run something. With
  `backends`, a server can be named that everybody's prompts go to, also in a backend that a rule allows.
- With `backend_rules`, everybody can be left without any backend, admins too. A token that has only `backends`
  can neither read nor make rules, but it can remove a backend that a rule names, and then nobody may have any left either. The rules say which users and groups they are for by ID, without email addresses.
- `platforms` reaches people's own things. Its `image` is what runs in new **and in rebuilt** systems, with
  the owner's files, their own secrets and the shared ones. Its `connect_url` says where systems connect
  to, and they send the token there that lets them in. It also decides what systems can reach. Whoever has
  it to change can also have this service sign in to AWS with a key that they bring, or with the role that it has there.
- `activity` shows people's email and IP addresses, the groups of teams, and the addresses of backends,
  also of users' own.
- `users` shows everybody's email address and groups. A token cannot block or sign out an admin,
  so nobody with a stolen one can keep the admins from revoking it. A token cannot unblock anybody: only an
  admin can.

Tokens are made in **Admin > API tokens**, for 1 to 365 days. The value is shown once, with *Copy*, and is
gone when you leave the page. Or with `tcw` from [above](#block-a-user):

```sh
tcw -X POST -H 'Content-Type: application/json' "$TCW_URL/api/tokens" -d \
    '{"name": "terraform", "days": 90, "areas": [
        {"area": "teams", "change": true}, {"area": "activity", "change": false}]}'
```

The answer has the `token`, which begins with `tcwt_`. **It is shown only this once**; the service
keeps no more than its hash. `tcw "$TCW_URL/api/tokens"` lists all tokens, with who made each, when it
was last used and from which address (noted once a minute at most), whether it `works`, and until when
at most (`works_until`).
`-X DELETE` on `/api/tokens/ID` revokes one at once. Any admin can do that.

With an `"id"` in the body, a new UUID, the token gets this ID, and the request can be sent again if its answer was
lost: a second one with the same ID is answered 409 and makes nothing. The value of the first is lost
then, so revoke it and make another.

The program sends the token with each request, and neither a cookie nor an `Origin`. A session and a
token together are refused:

```sh
read -rs TCW_TOKEN    # paste it, and press Enter
printf 'Authorization: Bearer %s\n' "$TCW_TOKEN" | curl -sS --fail-with-body -H @- "$TCW_URL/api/token"
```

That answers what the token may do, and with `works_until` how long. For the rest:

- **A token works only while whoever made it is an admin, is not blocked, and has signed in within the last
  30 days** (`TCW_TOKEN_SIGN_IN_DAYS`). So a pipeline needs an admin who signs in now and then:
  `works_until` is when the token ends or that time is over, whichever is sooner, and each sign-in moves
  it. After it, the next sign-in makes the token work again, if it has not ended.
- The service learns only at a sign-in that somebody is no admin any more, or gone from the provider.
  **Until then, or until that time is over, their tokens go on, also after their sessions have ended.** So
  block whoever leaves, or revoke their tokens.
- **Whoever is blocked, is refused at a sign-in, or signs in and is no admin any more, loses their tokens for
  good**, also if they are an admin again later. The activity log has the number, as `revoked_tokens`.
  Mind this when you change the provider: if it leaves out the groups claim only for a moment, every
  admin by group who signs in then is an ordinary user, and their tokens are gone.
- A token that is refused gets the same answer whatever the reason.
- The activity log names the token and who made it.
- A token can make [30 changes a minute](#what-each-user-may-have), like a user. A `PUT` of what is
  there already changes nothing, is not in the activity log and is none of the 30. One with a secret's
  value, a backend's key or a platform's token always is a change, so leave these out unless they are to
  be set.
- Teams, limits, secrets, backends and platforms have a `version` in the answer to `GET`. With it in the body
  of a `PUT` or `DELETE`, the service does nothing and answers 409 if somebody has changed the thing since.
  Without it, whatever is there is replaced or deleted. A platform and its sizes have it for `PUT` only.
  Compare a `version` only for whether it is the same. That of a user's own limits is in
  `GET /api/users/ID/limits`, also if they have none.
  `version_of_none` in `GET /api/limits` is that of a group or user without limits: with it, a `PUT` replaces
  none that somebody else has set meanwhile.
- A new team or backend takes an `id` of your own, a UUID. If no answer came, look for that ID, or send
  the same again: if it was made, that is answered with 409, whoever made it. So is the ID of a
  backend that was deleted: systems may still have it as their choice. Without an `id` the service makes one.
- After 30 wrong tokens in 10 minutes an address is answered with status 429. A token that was good
  within the last hour still works from there.
- Unless the token may read `users` too, `GET /api/limits` leaves out what users are called and which groups
  there are, and `GET /api/users/ID/limits` has only the user's own limits, or `null`, and not what holds for
  them by a group.

For Terraform and OpenTofu there is [a provider](terraform/README.md), which manages teams, limits and shared
backends.

### A snapshot that was cut off

If the node dies while Proxmox takes or deletes a snapshot, the VM stays locked. The owner reads that an
administrator may have to unlock it first, and can delete the snapshot only after that. Look in Proxmox whether
a task of the VM is still running, also a backup. If there is none, and the VM shows the lock `snapshot` or
`snapshot-delete`, run on the node:

```sh
qm unlock VMID
```

Then the owner deletes the snapshot on the page once more. If that fails again and leaves the VM locked again,
the service does not know for certain that the snapshot was never complete. Then unlock the VM and remove it on
the node, with the name that `qm listsnapshot VMID` shows; it begins with `tcw`:

```sh
qm delsnapshot VMID NAME --force
```

After that the owner deletes it on the page, which only removes it from the list. **`--force` removes the snapshot from
Proxmox's list also if a disk still has it**, and then nobody else will remove it there. Look on the node, and remove
what has that NAME:

| Storage | Shows it | Removes it |
|---|---|---|
| ZFS | `zfs list -t snapshot \| grep vm-VMID-` | `zfs destroy POOL/vm-VMID-disk-N@NAME` |
| LVM-thin | `lvs \| grep snap_vm-VMID-` | `lvremove VG/snap_vm-VMID-disk-N_NAME` |
| Ceph RBD | `rbd snap ls POOL/vm-VMID-disk-N` | `rbd snap rm POOL/vm-VMID-disk-N@NAME` |
| qcow2, with the VM off | `qemu-img snapshot -l FILE` | `qemu-img snapshot -d NAME FILE` |

On Ceph, only if `rbd snap ls` shows the snapshot as protected, first run `rbd snap unprotect` with the same name:
for others it fails. For a cluster outside of Proxmox both commands also need `-m MONITORS -n client.USER --keyring
/etc/pve/priv/ceph/STORAGE.keyring`.

On ZFS one that is left keeps the system from going back to an older one.

A system that was cut off while it went **back** to a snapshot, with the lock `rollback`, is another case: see
[A system between two moments](#a-system-between-two-moments).

### Forget a system that cannot be deleted

The service removes a VM only if it is certain that it is the system's: in the platform's pool, with
its tags, and with no other disks. Otherwise the deletion fails, and the VM, the system, its VMID
and its address stay. **Admin > All systems** shows the reason, the VMID and the address
(`GET /api/admin/systems`: `error`, `vmid` and `address`, which is `null` with DHCP). While
Proxmox is away or the VM is being backed up, a deletion waits, for days if it has to.

If the VM can be made what it was, do that in Proxmox and delete the system again. If not, such as
when the VM is gone and its VMID belongs to **somebody else's guest** by now, or when the whole
Proxmox host is gone for good, an admin can make the service forget the system. That removes only
what the database has of it, and **changes nothing in Proxmox**.

**Look first whether the system's VM still runs**, by its VMID and its address in Proxmox. The
address is free at once, and the next system can get it: with the old VM still running there would
be two machines with one address. If you do not know whose a guest is, leave it alone: that it has
the VMID does not make it the system's. If the deletion had begun, the VM may also **disappear by
itself** later: Proxmox may have been asked to remove it before it stopped answering.

It works only

- once a deletion of the system has failed, or
- while one is unfinished and Proxmox, or the platform's own node, has not answered for 10 minutes
  without a break. The service looks about once a minute, and counts from its own start at the
  earliest. The deletion is given up then.

While both answer, an unfinished deletion cannot be given up, whatever it waits for: a backup, a
lock, or rights that the token does not have. The refusal says what it is. A deletion that is stuck
while it removes the VM goes on by itself after either of these:

- Give the platform an API token that has the rights again.
- Remove the VM yourself in Proxmox, but only **if you are certain that it is this system's**: its
  tags name the system's id, and it has no disk that you do not know.

On the page, *Forget* is beside a system that is being deleted, or that something went wrong with. If it is not
there, delete the system again first. The page asks for the system's name, and then says where a VM may
be left: note it, since that is gone when you leave the list.

Or through the API, with `tcw` as [above](#block-a-user):

```sh
TCW_SYSTEM=00000000-0000-0000-0000-000000000000    # the id from /api/admin/systems
tcw -X POST -H 'Content-Type: application/json' -d '{"name": "its exact name"}' \
    "$TCW_URL/api/admin/systems/$TCW_SYSTEM/forget"
```

The answer has the `platform`, `vmid` and `address` that the system had, and so has the activity
log: a VM may be left there. Once all systems of a platform are deleted or forgotten, the platform
can be deleted too.

**Admin > Platforms** helps to find such cases, under *This needs a look*, and says what to do about
each. In `GET /api/platforms` they have these names: `unknown_guests` are guests that no system has; with
`"marked": false` they do not even carry this service's tags, and may be somebody else's. One with a
`reason` carries the tags of a system that has another VMID, as a copy of its VM does.
`out_of_sight` are systems whose VMID is taken by something that the API token cannot see: the VM
was taken out of the pool, or the token has lost its rights. `without_tags` are systems whose VM does
not have all of its tags any more: the service does nothing to it until they are back.
`unreachable_since` says since when the platform cannot be looked at, and `unreachable_node` names its
node if only that does not answer.

### What each user may have

So much for all systems of a user together, unless an admin says otherwise:

| | Default | Counts |
|---|---|---|
| `max_systems` | 3, at most 50 | all, also those that are stopped or failed |
| `max_cores` | 8 | systems that run, or are to |
| `max_memory_mib` | 16384 | the same |
| `max_data_gib` | 200 | the data disks of all, also of those that are stopped or failed |
| `max_snapshots` | 2, from 0 to 10 | the snapshots of each system, for itself |
| `sizes` | `null`: all | which sizes can be chosen for a new system |

A lower limit stops nothing: it refuses the next system, start or snapshot. Snapshots do not count toward
`max_data_gib`, but [need room](#room-and-storage). What a creation that
failed left behind counts as running until its VM was seen to be off or gone. A size that is kept
from somebody is not on their list; systems that have it already go on as before.

What holds for a user is the first of these that there is, whether it is higher or lower than the next.
Nothing is mixed between them:

1. the user's own limits
2. those of their groups. Of several groups the highest of each value counts, and all sizes that any
   of them allows
3. the limits for everybody

Groups are those of the sign-in provider, compared exactly, as for teams. They are looked up when a user
signs in: **who is added to a group has its limits after signing in again**. A group's limits are what
each member may have, not what the group shares.

**Admin > Limits** sets them for everybody, gives a group or one user limits of their own, or takes those
away again. A group is chosen from [the list](#who-may-sign-in-and-what-they-may-do), or typed if it is not there. A group's limits stay while
nobody is in it. The page of a user says where their limits come from, with the group itself
in brackets where two of the groups have the same name.

If somebody else has changed the limits since you opened the page, it saves nothing and says so, and
*Remove* says what they are now before it removes them. It looks just before it saves or removes: of two
admins who do that at the same moment, the later one still wins.

The same with `tcw` from above. All fields have to be there, except `max_snapshots`. `/api/sizes` lists the
sizes with their IDs.

If `max_snapshots` is left out, it stays as it is. For a group without limits of its own it is then the number
for everybody. For a user without limits of their own it is the number that holds for them, also by a group;
but if an API token sets it that may not read `users`, it is the number for everybody, whether or not the user is in a
group. Otherwise the token could find out which group that is. With such a token, send the number.

```sh
tcw "$TCW_URL/api/limits"
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/limits" -d \
    '{"max_systems": 2, "max_cores": 4, "max_memory_mib": 8192, "max_data_gib": 100, "sizes": null}'
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/users/$TCW_USER/limits" -d \
    '{"max_systems": 5, "max_cores": 16, "max_memory_mib": 32768, "max_data_gib": 400, "sizes": null}'
tcw -X DELETE "$TCW_URL/api/users/$TCW_USER/limits"
tcw "$TCW_URL/api/users/$TCW_USER/limits"    # what holds for the user, and where it comes from
```

For a group, `name` has to be there too: what it is called on the page, for providers that send IDs, or
`null`. A group can hold any character, so it has to be encoded. `known_groups` in `/api/limits` are those
that users had when they last signed in; the group need not be one of them.

```sh
TCW_GROUP=$(jq -rn --arg group 'developers' '$group | @uri')
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/limits/groups?group=$TCW_GROUP" -d \
    '{"name": "Developers", "max_systems": 5, "max_cores": 16, "max_memory_mib": 32768,
      "max_data_gib": 400, "sizes": null}'
tcw -X DELETE "$TCW_URL/api/limits/groups?group=$TCW_GROUP"
```

A platform has limits for all its systems together: `max_running_cores`, `max_running_memory_mib`
and `max_data_gib`, for the data disks of all of them. **Admin > Platforms** shows how much of each is
in use, counted as the limits count it; in `GET /api/platforms` that is `in_use`, with `systems`,
`running_cores`, `running_memory_mib` and `data_gib`. Through the API, all three limits have to be
there whenever a platform is created or changed. `"max_data_gib": null` means no limit but the storage itself.

**Changes are limited to 30 a minute for each user**, admins too, and for each API token, since each is kept in the activity
log: creating, changing and deleting of whatever sort. More are answered with status 429.

### DNS on a platform with DHCP

Systems cannot reach the networks that a platform blocks, by default all private ones. If the
network's DHCP server gives out a DNS server in one of them, such as the router, name it, or names
will not resolve in systems. Only port 53 of it is open then:

```json
"network": { "addressing": "dhcp", "dns": ["192.0.2.1"] }
```

This is for VMs that are created afterwards: the firewall of the others stays as it is.

With DHCP, Proxmox also lets DHCP itself through before anything is blocked: UDP from port 68 to
port 67 of any IPv4 address, and from 546 to 547 for IPv6. A platform that gives out fixed addresses
does not have this hole.

## Systems on Proxmox

A system is a VM on a Proxmox node. This section is for the administrator of the service, who sets
platforms up on [the page for admins](#the-page-for-admins).

### Before anybody but you gets a system

Whoever has a system is root in its VM, and the VM is in a network of yours. Two things must be so
before you let others have one:

1. **Systems are kept apart from the rest of your network. The recommended way is a network of their
   own**, a VLAN or a VNet, whose router lets them reach the internet and the public URL of this
   service, and nothing else.
2. **Nobody can read or fake what passes between the reverse proxy and this service**, if they are on
   different machines: see [A proxy on another machine](#a-proxy-on-another-machine). With a network
   of their own, systems cannot get at that traffic either, but others on yours may.

**The rules that the service sets for each VM have no effect while the datacenter's firewall is off in
Proxmox, and it is off after installation.** Systems can then reach everything that is in their
network: your other machines, each other, and the login page of Proxmox. Nothing fails, so you have to
look. As root on a node:

```sh
pvesh get /cluster/firewall/options    # without "enable" 1, it is off
pve-firewall status                    # "disabled/running" means off
```

or in the web interface under **Datacenter > Firewall > Options > Firewall**. **Turning it on concerns
the whole cluster**, every node and every guest, not only the systems: first read
[Keeping systems apart](proxmox/README.md#keeping-systems-apart).

The service cannot look this up itself: Proxmox tells it only to a token with `Sys.Audit` on the whole
datacenter, which this one should not have. What it does instead: each new system tries to connect to
the Proxmox API. If one could, the next [check](#add-a-platform) of the platform warns that "a system
could reach the Proxmox API". Without that warning, the API is out of reach from there; it does not
say that anything else is. If you accept that, such as at home where nobody else has a system, you can
[acknowledge the warning](#add-a-platform).

### Add a platform

A platform is one node, with a pool, a storage, a bridge and a template. Prepare them as described in
[Setting up Proxmox](proxmox/README.md), where you also get the API token and the certificate of the
cluster's own authority, `/etc/pve/pve-root-ca.pem`. For a second node, add a second platform.

Then, on the page:

1. **Admin > Platforms > Add a platform.** What each field takes is said beside it. Leave *Open to
   users* off. Paste the text of `pve-root-ca.pem` and the API token. The token is stored encrypted and
   never shown again. The page empties the field when it sends the token: if the service refuses
   something, enter it anew. Do not let the browser keep it as a password, should it offer that.
2. The service looks at Proxmox at once, changes nothing there, and says what is wrong. Put that right
   and press **Check**, until there are no errors, and read the warnings. One of them is that the token
   lacks `VM.Snapshot`: then there are no [snapshots](#snapshots), and everything else works.
3. Add **sizes**, which users choose from. A size cannot be changed, only deleted and added anew;
   systems that have it stay as they are.
4. **Open to users.** Read [what must be so before](#before-anybody-but-you-gets-a-system).

**A warning that you know of and accept** can be acknowledged with the button beside it. It counts no more, and
is under *Acknowledged warnings* with who did that and when; **Show as a warning again** takes it back. That holds for this
warning on this platform, for all admins. It is a warning again if it is about something else, also if that is not among
the first ten that the text names; if it comes back after a check that could look at everything did not find it; and if the
platform moves to another host, node, pool, storage or bridge. Nothing else changes by it, and an error cannot be acknowledged.
Through the API that is `PUT /api/platforms/ID/known-warnings` with the `text` and `known`, not for API tokens.

Settings are changed in the same form, and the platform is checked again. The token stays if its
field is left empty, unless the URL or the certificate changes: then it has to be entered again.
After a new token was refused, or its answer was lost, the page saves nothing until you enter it
again or choose to keep the present one. If somebody else has changed the platform meanwhile,
nothing is saved, and the page says so. Closing a platform only keeps new systems away. One that has
systems cannot be deleted, and its host, node, pool, storage and bridge cannot change.

These fields need some thought. The names are those of the API; the page says them in words:

- `vmid_first` to `vmid_last` are the numbers that systems get, one each. Nothing else may use them.
- `addressing` is a range of addresses that nothing else has, also not the DHCP server; `except` in it
  is a list of those in between that are taken. With `"addressing": "dhcp"` your DHCP server gives the
  addresses: then see [DNS on a platform with DHCP](#dns-on-a-platform-with-dhcp).
- `blocked` are the networks that systems cannot reach. Without it, these are all private ones:
  `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10` and `169.254.0.0/16`. The form of a
  new platform has them, under *Rarely needed*; if it is emptied, nothing is blocked. `allowed` are
  exceptions, each a network and one TCP port. **Both are for systems that are created afterwards**: a
  rebuild does not change them for the others.
- **Systems connect to `/connect` at the public URL, through your reverse proxy**, as browsers do. They
  need no certificate for that, also not with [TLS](#tls-with-two-certificates) between the proxy and
  the service, whose port they never use. If the name leads to a private address, `allowed` has to have
  the proxy's. If systems reach the proxy under another name, set `connect_url`, such as
  `wss://triple-c.example.com/connect`. If a private authority signed its certificate, set
  `connect_ca` to that authority's.

#### The same through the API

With `tcw` from [above](#block-a-user) and `jq`. Write the settings to a file, `platform.json`,
without the token:

```json
{
  "name": "Home",
  "url": "https://192.0.2.30:8006",
  "node": "pve1",
  "pool": "triple-c-web",
  "storage": "local-zfs",
  "bridge": "vmbr0",
  "template_vmid": 9000,
  "vmid_first": 8000,
  "vmid_last": 8099,
  "network": {
    "addressing": {
      "first": "198.51.100.50",
      "last": "198.51.100.99",
      "prefix": 24,
      "gateway": "198.51.100.1",
      "dns": ["198.51.100.1"]
    },
    "allowed": [{ "net": "192.0.2.10/32", "port": 443 }]
  },
  "image": "ghcr.io/shadowdao/triple-c-sandbox:latest",
  "max_running_cores": 16,
  "max_running_memory_mib": 32768,
  "max_data_gib": 500,
  "enabled": false
}
```

Read the token without showing it (paste it and press Enter; it looks like
`triple-c@pve!web=00000000-0000-0000-0000-000000000000`):

```sh
read -rs PVE_TOKEN
```

Then, with the cluster's certificate beside the file, create the platform and note its `id`:

```sh
(umask 077; PVE_TOKEN=$PVE_TOKEN jq --rawfile ca pve-root-ca.pem \
    '.ca = $ca | .token = env.PVE_TOKEN' platform.json > with-token.json)
tcw -X POST -H 'Content-Type: application/json' -d @with-token.json "$TCW_URL/api/platforms" | jq .id
rm with-token.json; unset PVE_TOKEN
```

Let the service look at Proxmox, until it finds no `error`:

```sh
TCW_PLATFORM=00000000-0000-0000-0000-000000000000    # the id of the platform
tcw -X POST "$TCW_URL/api/platforms/$TCW_PLATFORM/check" | jq
```

Add sizes. `cores` and `memory_mib` are the VM's, `data_gib` is its disk for the home folder and
`/workspace`.

```sh
tcw -X POST -H 'Content-Type: application/json' "$TCW_URL/api/platforms/$TCW_PLATFORM/sizes" -d \
    '{"name": "Small", "cores": 2, "memory_mib": 4096, "data_gib": 30}'
tcw "$TCW_URL/api/sizes" | jq    # what you can choose from yourself: nothing until it is enabled
```

At last, open the platform to users: change `enabled` to `true` in `platform.json`, and send everything again.
The token stays if it is left out, unless `url` or `ca` change. For the same reason `ca` has to be sent
each time.

```sh
jq --rawfile ca pve-root-ca.pem '.ca = $ca' platform.json > with-ca.json
tcw -X PUT -H 'Content-Type: application/json' -d @with-ca.json "$TCW_URL/api/platforms/$TCW_PLATFORM"
```

This replaces whatever is there. If others may change platforms too, send the `version` that the
platform had in `GET /api/platforms` when you looked: if its settings or its token are others by now,
the answer is 409 and nothing is changed.

`tcw "$TCW_URL/api/platforms" | jq` shows all platforms with their sizes and what the last check found,
`-X DELETE` on `/api/platforms/ID` or `/api/sizes/ID` removes one. A platform that has systems cannot
be removed. How much each user may have, and a platform in all, is under
[What each user may have](#what-each-user-may-have).

### A platform at AWS

A system can also be a machine of its own (an EC2 instance) in an AWS account. **It can be created, used, stopped, started and
deleted. It cannot be rebuilt, has no snapshots, and is not updated by this service**: see
[what is different there](#systems-at-aws).

**It costs money by the hour.** For each system AWS charges about $0.10 for every hour that it runs, with 2 cores and 8 GB of
memory. That is about $75 a month if it is never stopped. A stopped one still costs its disks, about 8
cents a month for each GB: about $4 with a disk of 30 GB, and $18 with one of 200 GB. What is sent to the internet can cost
more. These are prices of `us-west-2` in 2026. A platform without systems costs up to $1 a month, for the image.

First prepare the account as described in [Setting up AWS](aws/README.md): a network, an image, and a user or role for this
service. `setup.sh access` asks for the ID of this installation, which the form shows. Then, on the page:

1. **Admin > Platforms > Add a platform**, and choose **AWS**. Enter the region, and how this service signs in: with an access
   key of the user that `setup.sh access` has made, or with the role that this service has if it runs in AWS itself. The key is
   stored encrypted and never shown again.
2. **Look up what is there** lists the image, the security group and the subnets that have the tag of the scripts, and fills in
   what is still empty. They can also be typed.
3. Say how many systems may run at once, 4 at first, and whether only admins may use them, as it is at first.
4. The service asks AWS at once whether it may make systems there, makes nothing, and says what is wrong and what to
   do. It is a dry run of what is sent for a system, for each size and subnet. A dry run looks at the permissions: whether the quotas of the account and AWS itself have room for a system
   shows only when one is made.
5. Add **sizes**: one of the four machines that the policy allows, `m7i-flex.large`, `c7i-flex.large`, `t3.large` and `t3.medium`, with a disk of 1
   to 200 GB. An account on the free plan of AWS can only have the first two. If `setup.sh access` ran when 50 GB were the most,
   run it again before you add a larger one.
6. **Check again, and open it.** It opens only after a check that found no error, of the settings and sizes as they are saved.
   After another setting or a new size nothing new can be created there until it was checked again; what there is goes on.

What to know:

- **The first check learns the account**, and the page shows its number. A later check that finds another one says so and asks
  nothing more. For another account or region add another platform.
- **If AWS suddenly refuses everything**, the public address of this service may have changed: a key made with `--from` is good
  only from there. Run `setup.sh access` again with the new one.
- Systems call this service from the internet. So the name in its public URL, or in `connect_url`, has to lead to a public address.
- **To close a platform, or to give it back to admins only, stops nothing.** The systems that are there go on and cost money, and
  their owners can still start them. Stop them under **All systems**.
- Two platforms can be in the same account and region, for example with different limits.
- To go back to the user's key after the role, or to change it, enter the new one. The old one is forgotten here, and has to be
  deleted in AWS by you.

Through the API, `POST /api/platforms` takes this. `"key": null` is the role of this service; a `PUT` without `key` keeps what there is.
`max_systems` is 4 and `admins_only` is `true` if they are left out. A body without `kind` is a Proxmox. The kind and the region cannot change.

```json
{
  "kind": "aws",
  "name": "Cloud",
  "region": "us-west-2",
  "key": "ACCESS_KEY_ID:SECRET_ACCESS_KEY",
  "image_id": "ami-1234567890abcdef0",
  "subnets": ["subnet-1234567890abcdef0", "subnet-1234567890abcdef1"],
  "security_group": "sg-1234567890abcdef0",
  "max_systems": 4,
  "admins_only": true,
  "image": "ghcr.io/shadowdao/triple-c-sandbox:latest",
  "connect_url": null,
  "max_data_gib": null
}
```

A size has `name`, `instance_type` and `data_gib`; its cores and memory follow from the type. `GET /api/platforms/aws` gives the ID of
the installation and the types, and `POST /api/platforms/aws/offers` with `region` and `key` what there is to choose from; both are only for a
session, not for a token. With
[Terraform](terraform/README.md) platforms can only be read: their name, kind and sizes.

### Systems at AWS

**What it costs, and whom.** The account pays for every hour that a system is on, also when nobody uses it, and a little for the
disks of one that is off. **None stops by itself.** The pages say so to its owner, without a price, since this service does not know
the bill. `setup.sh budget` has AWS send mails.

**What is not there.** No rebuild, so a system that is broken can only be repaired from inside; a system that was
shut out with *Emergency disconnect* can only be deleted. No snapshots. No updates: the windows, the updates at a start and
[emergencies](#emergencies) leave these systems out, and the page for updates says how many. **An emergency does not close their door
either**, since it would open again only after an update that never comes: stop one that must not be used. Who keeps what up to date:

- **The workspace**, where the terminals are: its owner, with `sudo apt-get update && sudo apt-get upgrade`.
- **The Ubuntu under it** installs its security updates by itself. It uses a new kernel only after the system was stopped and started.
- **Docker under it** stays as the image had it. A newer one comes only with a newer image, and so only with a new system.

**What a machine is told when it is made** is in its *user data*: the ID of its system, the address of this service, the name of the
workspace image, and a token with which it enrols. **Everybody on the machine can read that, and everybody who may look at instances in the
account.** The token works once and for a short time, and a machine that has enrolled does not need it. There is nothing else secret in it. In
this service's database it is encrypted, and goes once the machine has enrolled.

**One order makes one machine.** If AWS's answer is lost, the service asks again for the same one. If AWS never says whether there is one,
the creation ends after a while and says that there may be: **delete that system**, which looks again and ends what it finds. The same
helps if AWS has made one and does not show it: until then it counts, and costs money.
If AWS has no room in a subnet's zone, the creation fails and says so, and the next one takes another subnet of the platform.

**This needs a look**, on the page for platforms and the first page of admins:

| What it says | What to do |
|---|---|
| No system here has a machine that has this service's tags | It costs money, and the service ends nothing that it does not know. It is left of a system that was forgotten, or of a database from a backup. Find out whose it is, then end it in the AWS console |
| ... but it was made for a system whose creation was given up | Delete the system that it names: that ends the machine too |
| ... but it carries the tags of a system that does not know it | Deleting that system does not end it. Find out whose it is, then end it in the AWS console |
| A machine is not shown by AWS | It may be gone. After several looks, for 10 minutes or more, the system says that its machine was ended or is not shown any more, and it does not count then. If AWS shows it again, the system is back by itself. Look in the AWS console before you delete it: what appears after that is listed as a machine that no system has |
| A machine does not have all of its tags | Nothing is done to it, not even a deletion, until they are back |
| AWS has not answered as it should | **Check** says why. Nothing is taken for gone meanwhile |

A machine that somebody stops or starts in the AWS console is shown as it is there. One that is ended there is gone with its files.

**If a deletion fails**, the system stays, with the reason: its machine runs and costs money until it is deleted for good. If somebody has
switched on its *termination protection*, switch that off in the console and delete the system again. If AWS refuses it, run
`setup.sh access` again. If the platform's own network is not there any more, or its key is one of another account, a machine that
AWS does not show proves nothing: the deletion fails after some 20 minutes. Enter a subnet that is there in the platform's settings, or the right
key, and delete the system again; or look at AWS that the machine is gone, and use **Forget**.

**Disks.** A machine takes its two disks with it when it ends. A disk for which somebody has switched off *Delete on termination* in the console,
or that somebody has attached by hand, **stays and costs money**, and this service does not say so: look under *Volumes*.

**Forget** is only for what cannot be deleted at all: it changes nothing at AWS, and says which machine to look for.

### What is kept, and what is lost

| | Files in the home folder and `/workspace` | Installed packages, other files | What runs, terminals |
|---|---|---|---|
| Stop and start, or a restart of the VM | kept | kept | lost |
| The service or the proxy restarts, a connection is lost | kept | kept | kept |
| [Rebuild](#rebuild-a-system) | kept | **lost** | lost |
| Going back to a [snapshot](#snapshots) | **as they were then** | as they were then | lost |
| Delete, also its snapshots | **lost** | **lost** | lost |

**Systems do not start by themselves after their node restarts**, such as after a power cut: they show
as stopped, and their owners start them. The service decides what runs, so that the limits hold. Do
not turn on *Start at boot* in Proxmox.

**Deleting a system destroys its VM with both disks, at once and for good.** The service asks for the
system's name first, and there is no waste bin. It removes a VM only if it is certain that it is the
system's, with no disks but its own; if not, see
[Forget a system that cannot be deleted](#forget-a-system-that-cannot-be-deleted).

**The service makes no backups of systems.** Their files are on the VMs' disks in Proxmox, and not in
the service's database. Include the VMs in a backup job of Proxmox if they matter, by the pool, so that
new ones are in it. While a VM is backed up it is locked, and whatever is asked of it waits.
A [snapshot](#snapshots) is no backup: it is on the same storage, and gone with the system.

## Terminals

`/terminal` lists your systems with their terminals, attaches to them and creates new ones, with
Claude Code or a shell. A terminal runs on its system and goes on when nobody is attached. While you
use one it takes every key; `Ctrl+Shift+Up` moves to the button that leads back to the list.

- **Shift+Enter makes a new line** in a terminal of Claude Code, and so does Alt+Enter. Where neither arrives, as
  can be with a remote desktop, type `\` and then Enter. In a shell, and for a `claude` that you started in one,
  Shift+Enter is Enter.
- **Copying:** drag over the text, then press Ctrl+C or Ctrl+Shift+C, on a Mac Cmd+C. Where a program uses the mouse
  itself, as Claude Code can, what you drag over is copied when you let go, and the page says so. If the browser does
  not allow that, the page asks for Ctrl+Shift+C. To select without the program, hold Shift while you drag, on a Mac
  Option. A program can put text into your clipboard only in the seconds after you pressed a key or a button,
  and never reads it. Look at what you paste if the page says "Copied" and you copied nothing.
- **On a phone or a tablet** one finger scrolls as the wheel of a mouse does: through the lines that have scrolled away, or,
  where a program uses the mouse itself, in that program, as in Claude Code. In a program such as `less`, which fills the screen and
  does not use the mouse, neither does anything useful: Page up and Page down do. Two fingers zoom. Under the terminal is a row of
  keys that such keyboards lack: arrows, Enter, Esc, Tab, Shift+Tab, Ctrl+C, Page up and Page down. It is there where the
  main pointer is a finger, and leaves the keyboard of the device open or closed, as it is. Where there is little height, as
  above that keyboard, the page leaves out its top line and some texts so that the terminal keeps its lines.
- **What scrolled away while you were not attached is not shown.** Attaching, also after a lost
  connection, shows what is on the terminal's screen at that moment, and what is printed from then
  on.
- You can be attached to 20 terminals at once, and a system can have 20. Each tab with a terminal is one.
- **In a browser each terminal opens in a tab of its own**, so that Claude Code and a shell can be side by
  side. The list stays where it is. A second press goes to the tab that is open already. The browser finds
  only tabs that were opened by a press here: one that came from a middle click, a notification or an address,
  or that has been to your provider to sign in, is not found, and a second one is attached beside it. So it
  is with all of them once the tab with the list has been there.
- In the installed app, in a window narrower than 640 pixels, and where the browser blocks the new tab, the
  terminal is shown in the same window. Going back leads to the list.
- A terminal has an address, `/terminal#terminal=SYSTEM/TERMINAL`, which works only for its owner. Loading the
  tab again, or signing in again in it, leads to the same terminal.
- **"End"** beside a terminal, in the list of its system and in the [overview](#how-the-claude-terminals-are-doing), ends it
  and what runs in it, after a question. Files are kept, and so is a conversation with Claude, which can be continued.
- **"Continue a conversation"**, beside "New terminal", lists the conversations with Claude that are on the system, the
  newest first, with their title or first words, their folder and their age. Choose one, and Claude goes on with it in a
  new terminal, in the folder where it was begun. If that folder is not there any more, cannot be used, or is neither in
  `/workspace` nor in `/home/claude`, it goes on in `/workspace`. The terminal gets the backend of the system and the permission mode of
  your settings.
  - One that is open already leads to its terminal. Two terminals with the same conversation would not see what the
    other one does, and only one of the two would be there later.
  - Conversations of scheduled tasks and of other programs (`claude -p`) are not listed. There are at most 50; in a
    terminal of Claude Code, `/resume` leads to the others.
  - If you have signed in to another Claude account since, Claude Code asks first. Choose "Copy to … and continue": only
    pressing Enter ends it. The copy is a conversation of its own, and the first one stays.
  - Claude Code itself removes conversations that were not used for 30 days, unless `cleanupPeriodDays` in its settings
    says otherwise.
  - **The new terminal is called by the title**, or by the first words if there is none, cut to 80 characters. Like the
    name of every terminal that is then in the memory of the service, in tmux on the system, and in
    [notifications](#an-app-and-notifications), so it can be on a locked screen. **Settings** > **Names in
    notifications** leaves it out there.
  - The service reads the list on the system when you ask for it, and neither stores nor logs it. If one of your variables
    sets `CLAUDE_CONFIG_DIR`, the conversations are in another place and are not listed.
- The activity log records who created, ended and attached to which terminal, never its name or what
  is in it. Attaching to the same terminal again from the same address within 10 minutes is not
  recorded again, also when the page does it by itself after a lost connection.
- Creating and ending terminals counts as a change, of which each user can make 30 a minute; see
  [What each user may have](#what-each-user-may-have).

**Memory.** The service buffers what systems, browsers and other clients send and are sent, and a
hostile one can make it hold as much as it allows. What it allows is bounded for all users together:

| | At most | Each holds at most | Together |
|---|---|---|---|
| Requests to systems, among them attached terminals, [downloads](#files-of-a-system) and [voice calls](#voice-calls) | 482 | 1600 KiB: 960 for its stream, 640 for a terminal's or a file's way to the browser | 753 MiB |
| Connections of systems | 300 | 1568 KiB: 1104 for the connection, 464 for its WebSocket | 459 MiB |
| Bodies of requests | 8 MiB, and 64 KiB without a session | four times its size, with what is made of it | 32 MiB |
| Terminals that are given more than 16 KiB of secrets, while they start | 4 | 1344 KiB: five times the most there can be, and 64 | 5 MiB |
| Other connections: those of requests, of whoever only connects, and of WebSockets that have not said what they are or are being closed | 128, and 4 for this machine itself | 176 KiB: 128 for a message in parts, 16 to read, 32 for its task. Headers and an answer on its way take less | 23 MiB |
| Answers to commands while they are read | one for each processor, for up to 16 | 2 MiB | 32 MiB |
| What is known of [how the Claude terminals are doing](#how-the-claude-terminals-are-doing) | 5000 terminals, and the names of 500 that were just opened | 1.6 KiB, and half a KiB | 8 MiB |
| Looks at them, until they are judged | 8 | 256 KiB | 2 MiB |
| Credentials of AWS that terminals got last, and those of voice services on Polly, what AWS refused, and who asked how often | 100 terminals, or fewer if AWS makes large ones; 20 voice services; 400 backends; and 800 terminals, addresses and people | 4 KiB for credentials, of which the usual ones have 2 | 1 MiB |
| [Notifications](#an-app-and-notifications) while they are sent | 12 | 512 KiB: TLS, and the headers of the answer. Nothing else is read of it | 6 MiB |
| Notifications that wait, and the devices of 16 people while they are looked up | 500 for each of 8 push services | about 100 bytes: neither text nor address. 7 KiB for each device | 1 MiB |
| Answers that are made into what is [read aloud](#reading-aloud) | 2 | 512 KiB: the answer, of up to 60, a few times. It takes milliseconds, and nothing is kept | 1 MiB |
| Requests to [ports](#web-ports), with those that wait for a stream | 200 | 240 KiB: a connection as above, and 64 for its head | 47 MiB |
| Streams to programs on ports | 64 | 1408 KiB: 960 for the stream, 448 for its WebSocket, its pipes, both sides of HTTP and the head of the answer | 88 MiB |
| What is remembered of who may see ports | 200 cookies, and wrong ones | 11 KiB, with the names of 64 other cookies | 4 MiB |
| [Dictation](#dictation): recordings on their way to its container, or being written down there | 4 | 1024 KiB: pieces of 64 on their way, what waits for its socket, and the text. The recording is nowhere whole | 4 MiB |
| Answers that voice services read, for up to 10 minutes | 16 | 64 KiB | 1 MiB |
| Sound of voice services on its way, or a list of their voices, and that of [this server's own voice](#this-servers-own-voice) | 7, of which 4 are for that | 1280 KiB: a whole piece, wherever that is, and TLS | 9 MiB |
| Reserve for fragmentation | | a quarter of all the above | 369 MiB |
| What the kernel holds for the connections of systems, attached terminals, push services, AWS, requests to ports and all others | 1048 | 320 KiB: 192 to send, 128 received | 328 MiB |
| What it holds of recordings for the container of dictation | 4 | 4096 KiB: a whole one, if the container does not read | 16 MiB |
| Answers to other requests | 128 | 512 KiB, an estimate. A list of secrets can be larger, and is read and sent in parts. For the few that need access to AWS first, asking for it is in this | 64 MiB |
| The program itself and its jobs | | an estimate | 64 MiB |
| **All** | | | **2317 MiB** |

That is below the 2560 MiB to which `compose.example.yml` limits the service. **236 MiB of it are for
[ports](#web-ports), and 33 MiB for [dictation](#dictation) and [voice services](#voice-services)**: without `TCW_PORTS_DOMAIN`, `TCW_DICTATION_URL`,
`TCW_SPEECH_URL` and a voice service nothing takes
them, and `mem_limit: 2g`, which the example had before, is still enough. Raise it to `2560m` before you set one of them or add a voice service: the
service does not look whether you have. It does not compile with
bounds that add up to more: they are in `server/src/memory.rs` and `server/src/hub.rs`.

**The limit is a ceiling, not what the service takes.** That grows with what is open at the same time, and for a few people it is a
small part of it. So the machine needs not have all of it free, but what it has decides what else can run there:

- **With 4 GB** it carries the service, its database and the container of [dictation](#dictation) with the model `small`, which takes 1.1 GB
  at most, or `base`. Together their limits are more than the machine has: if the service ever came near its own while people dictate, the
  kernel would end one of the programs, which can be the database. `turbo` needs a larger machine.
- **[This server's own voice](#this-servers-own-voice)** takes 0.8 to 1.2 GB more. With dictation beside it the machine should have 6 GB, or one of the
  two stands on [another machine](#on-another-machine). If memory runs out all the same, the example has the kernel end one of these two before
  the service or its database.
- **With less than 4 GB** leave both off.

- **Fragmentation** is memory that is free but cannot be used again or given back, because something
  small next to it is still in use. A quarter is a reserve, not a bound: in a model of the worst case,
  many small pieces that are mostly freed and then large ones, it was more than four fifths.
- **Of the other connections one address can have 32**, or one /56 of IPv6, which is what many
  providers give a customer. So a single slow or hostile client cannot keep others out; four addresses
  together can. Behind a proxy the service knows the
  address only from the request, so `TCW_TRUSTED_PROXIES` has to be right: without it, the proxy itself
  is the one address that can have only 32. The log names an address that has too many, at most once a
  minute. More are refused: a client of your proxy with 429, and with 503 whoever has too many without a
  proxy, or if all are taken. Systems at the same address are not kept out by the first: `/connect` does
  not count for it. Four connections are kept for the health check.
- A connection has 10 seconds for the headers of a request. After 2 minutes it is closed, or once the
  request that runs then is answered, for which it has 2 minutes more. That is not for WebSockets, nor
  for downloads or what is passed on to a port.
- **Requests to ports take no place from anything else.** One person can have 112 of the 200, and 6 of the
  64 streams for ordinary requests, beside 12 for what lasts: WebSockets, and events. At most 36 of all streams
  can last, so the other 28 are always for ordinary requests, which wait for a stream if there is none. A
  request that comes when the 200 or the 112 are taken, or of which nobody knows yet whose it is, waits among
  the 128 other connections: 32 at most, and more are refused. **Five people together can take all streams,
  three of them all that last, and two all requests**, which harms ports only.
- On the connection of one system, ports take at most 18 of its 64 streams. That leaves 46 for its terminals
  and calls.
- **A connection counts until it is closed on both sides**, also a terminal that has ended or a system
  that has connected again. Whoever is told that a WebSocket is over has some seconds to close it too,
  and is then cut off; at once, if a new system of the same user finds no room otherwise. **Whoever takes
  nothing of an answer for a minute is cut off**, and so is whoever has vanished without
  a word. At a port the proxy has to notice that, as both [examples](#set-up-web-ports) do. A slow client that
  always takes a little is not, until the 2 and 2 minutes above are over.
- A system that has connected must say hello within 10 seconds. Until then it counts as one of the other
  connections: 2 for each credential, 8 for each user and 64 in all. More are told to come again in a
  second. After a restart all 300 systems are back in about 10 seconds, longer over slow connections.
- A request to a system counts until its connection has forgotten it. If the system takes nothing
  more, that can be long after it was given up, but such a connection ends within a minute.

One user can have 80 of the requests to systems at once, on all systems together, and 50 of the
connections. At most 60 of the 80 can be terminals, which leaves 20 for short calls when 20 terminals
are attached and as many old ones have not been forgotten yet. Of all 482, at most 400 can be
terminals, which is 20 users with 20 each: the rest is kept for short calls, such as listing and ending
terminals. A user's request bodies can have 1 MiB of the 8, each counted by the most that its route
takes: 400 KiB for a secret, 256 KiB for a new system and for how one is set up, 64 KiB for everything
else. Of the terminals with many secrets one can start at a time for each user.

More are refused: requests with status 503, or 429 if it is only that user's bodies, and a system that
finds no room tries again later. If it is the service that is full it says so, also on the page of a
terminal, and logs it at most once a minute. So one user cannot keep others from their terminals,
whatever they do. **Seven users together can**, and six can take all the connections, so that no
further system connects. Eight can take all the room for request bodies, but have to send them again
every 30 seconds.

With its small network buffers, one connection carries about 2 MiB a second on a link where an answer
takes 50 ms, and 1 MiB where it takes 100.

If the service reaches its limit all the same, it is ended and started again: people are attached
again by themselves, and nothing in the terminals is lost. If you made your `compose.yml` before that
limit was in the example, add `mem_limit: 2560m` to `web`, or `2g` without `TCW_PORTS_DOMAIN`, `TCW_DICTATION_URL`, `TCW_SPEECH_URL` and voice services.

### Write to Claude in a box

**Write**, above a terminal of Claude, opens a box below it: a normal text field with the browser's spell check. Whether
it is open is remembered for you, on all your devices. While it is closed the terminal has the size and the keys that it had without it.
Three things are other than before all the same: the button **Write** is above the terminal, on a narrow screen "Attached." is only a green
dot there, and a picture that is pasted into the terminal or dropped on it opens the box.

- **Enter** makes a new line. **Ctrl+Enter**, or Cmd+Enter, or the button **Send** sends. **Esc** goes back to the terminal,
  and Ctrl+Shift+Down from there to the box.
- The service puts the text into Claude's prompt, looks whether it stands there, and only then presses Enter. If anything is not as
  expected, it presses nothing, and the text stays in the box. So nothing is sent while Claude asks something
  or shows a menu, or while something is typed in the prompt already. Answer questions in the terminal.
- A message can have **40,000 bytes**: as many English letters, or about 13,000 Japanese characters. Signs that only say in which direction
  a text runs, as copied text can have, are left out: Claude Code would not take the message with them.
- **A command is only put in**: what begins with `/` or `!`, and `exit`, `quit`, `:q`, `:q!`, `:wq` and `:wq!`, which end Claude.
  Claude Code may run another command than you wrote, so look at it and press Enter in the terminal. The button [Call](#voice-calls) has its own way for its one command.
- **Pictures** come with Ctrl+V, by dropping them on the box or the terminal, or with **Add pictures**: up to 6 with a
  message. If the clipboard has text too, the text is taken. Your browser
  makes a large one smaller, 2000 pixels at most, and leaves out what else is in the file, such as where a photo was taken.
- Pictures lie in the system in `/tmp/triple-c-pictures` until their terminal is ended on the page, for 24 hours at most, or until there
  are more than 100. What is too old goes with the next new one. Claude Code keeps copies in its transcripts, for longer.
- What is in the box is saved nowhere. It is lost with its tab, and a phone closes tabs by itself.
- **Your browser's spell check can send what you write to its maker.** Chrome does that if somebody switched on its
  [enhanced spell check](https://support.google.com/chrome/answer/12027911); without it, Chrome checks with dictionaries
  of its own. Other browsers may have something like it. The [setting](#settings-for-claude-code) `spell_check` switches the check in
  the box off: enforced by an admin for everybody, or by a person for themselves or one system, but not for a group.
  It cannot hold back an extension in the browser that reads what you write.
- Claude Code keeps the text of messages on the system, whether they come from the box or not: in `~/.claude/history.jsonl` and in
  its transcripts in `~/.claude/projects`.

If "It is not known whether this was sent" stands below the box, look in the terminal first. If the box says each time that the text may
stand in the prompt, or that something is typed there and nothing is, Claude Code has probably got a new look that the
service does not know: paste the text into the terminal until the service has an update. Such messages are in the service's log
as "a message was not sent to a terminal", without their text.

**Going back to a version without the box** needs the [backup](#backups) from before the update. To keep the rest, stop
the service, and in the database run
`DROP TABLE preferences; DELETE FROM _sqlx_migrations WHERE description = 'preferences';`. Then it is lost who
had the box open, and nothing else. No version without the box knows
what came after it, as [emergencies](#backups), [the editor](#the-editor), [this server's own voice](#this-servers-own-voice), [Amazon Polly](#amazon-polly), [updates of systems](#backups), [dictation](#dictation), [Bedrock and snapshots](#backups): take that back first, in the order under
"To go back to an older version" in [Backups](#backups).

### Dictation

**Dictate**, in the [box under a terminal](#write-to-claude-in-a-box), writes down what you say. Press it and speak, and press **Stop**: the
text stands in the box, where the cursor is. **It is never sent by itself**: read it, correct it, and press Send. No word is a command.

- **Ctrl+Shift+.** begins and stops too, in the box and from the terminal. **Esc** throws the recording away.
- A recording has 2 minutes at most. It is sent when you have stopped. If that fails it stays in the tab, for **Try again**.
- **Language**: "As spoken" finds out by itself. Naming yours helps with short sentences. It is remembered for you.
- The browser asks whether the page may use the microphone. It is off as soon as the recording ends. Browsers allow it only
  on pages with `https`, or on `localhost`.
- **No sound leaves your installation, and none is kept**: neither the recording nor its text is in the database, a file or a log. The
  container has each recording in memory while it works. Once the text is in the box, the same is true for it as for all that you write there.

It is made by [faster-whisper](https://github.com/SYSTRAN/faster-whisper), in a container of your own: the one that the desktop app uses
too. There is no key and no bill.

**Set it up:**

1. Copy `compose.voice.example.yml` to `compose.voice.yml`, and add it in `.env`: `COMPOSE_FILE=compose.yml:compose.voice.yml`, or
   after the other files that stand there.
2. In your `compose.yml`, `mem_limit` of `web` has to be `2560m`: see "Memory" under [Terminals](#terminals), also for what a machine
   with 4 GB can carry. With less, leave dictation off.
3. Run `docker compose up -d --build`. **This fetches the model** from Hugging Face into the image, half a gigabyte for `small`: a
   minute or much longer. The container itself fetches nothing, and starts in seconds.
4. **Allow it.** At first nobody can dictate. On `/admin`, under **Voice**, an admin allows it for everybody, or first for one group.
   What is set for a group counts for its members instead of what is set for everybody. If somebody is in several groups that
   have a rule, off wins. It is asked for each recording. Changes are in the activity log; dictating is not.

**Which model** is chosen with `TCW_WHISPER_MODEL` in `.env`. After a change run `docker compose up -d --build` again. Measured on
a fast, busy machine, with recordings of people who read aloud; a small server can take twice as long or more:

| Model | 12 s of speech, 1 processor | 2 minutes, 1 processor | 2 minutes, 2 processors | Memory at most | To fetch |
|---|---|---|---|---|---|
| `base` | 2 s | 15 s | 5 s | 0.5 GB | 0.15 GB |
| `small` | 5 to 7 s | 29 s | 24 s | 1.1 GB | 0.5 GB |
| `turbo` | 12 to 13 s | 57 s | 38 s | 1.7 GB | 1.6 GB |

- `small` is the default. All know about 99 languages. For other languages than English `turbo` makes fewer errors, and
  needs `mem_limit: 3g`. `base` is quick, and often wrong.
- It uses one processor. `TCW_DICTATION_CPUS=2` in `.env` gives it more: a whole number, and not more than the machine has, or Docker does
  not start it. While others want the processors, such as the terminals, they come first, and dictation takes longer.
- **On a virtual machine the type of its processor decides the speed.** Without AVX2 dictation takes about three times as long: 9 s of
  speech with `base` took 4.4 s, and 1.5 s with it, on the same two cores. `grep -c avx2 /proc/cpuinfo` in the machine counts the
  processors that have it, so 0 is the slow case. On Proxmox, set the type of the VM's processor to `host`, or to `x86-64-v3` where
  VMs move between servers that are not alike, and then stop and start the VM.
- The container works on one recording at a time. Up to 4 people can be there at once and 8 more wait, each for 30 seconds
  at most: whoever gets no place reads that others are dictating. All of it may take 115 seconds: whoever is over that reads that
  it took too long, and can try again. If that happens to somebody who is alone, take a smaller model or more processors.
- Noise and many voices at once can give text that nobody said, often a few words again and again. **Nothing is left out**, since a list of similar
  orders looks the same to the program. The page says when that may have happened. After the same word said many times the program can also stick to it and miss what comes next: the page says the
  same then. Nothing is sent by itself, so read it, and delete or add what is wrong.
  When somebody leaves, the work for them ends within half a minute of sound, and no work goes on for much longer than 2 minutes.
- `WHISPER_PINNED` in the file takes only the models that this version was made with, and compares their files. If one is another, the container
  does not start, and its log says which.

**Who reaches the container can use it**, as long as it has no secret. In the example that is the service, and the machine that Docker
runs on; not the database, and no other machine. It can stand [on another machine](#on-another-machine), with a secret and `https`.

**It has no way to the internet**: `internal: true` under `voice` in the file takes it away. Without that, onnxruntime, the part that looks
for speech, would tell Microsoft that it is used, though nothing of what was said. This version switches that off in the image too. **Images from
before it do not**: if you run one elsewhere, set `ORT_DISABLE_TELEMETRY=1` in its environment, or build it again. The desktop app does
not use that part.

**A proxy must not collect the answer.** It begins when the recording has arrived, and has a blank every 15 seconds until the text is there. nginx does as
the service asks it. For another one, switch buffering of answers off for `/api/voice/transcriptions`, and let it take a request of
4 MB.

**Switch it off** on `/admin` at once, or for good by taking the file out of `COMPOSE_FILE` and running
`docker compose up -d --remove-orphans`.

**Going back to a version without dictation** needs the [backup](#backups) from before the update. To keep the rest, stop
the service, and in the database run
`DROP TABLE voice_rules; ALTER TABLE preferences DROP COLUMN dictation_language; DELETE FROM _sqlx_migrations WHERE description = 'dictation';`.
Then it is lost who may dictate and which language each has chosen, and nothing else. That works only while no later version has changed the
database: take back what came after it first, in the order under "To go back to an older version" in [Backups](#backups). [Bedrock and snapshots](#backups) and the box stay: the version before dictation has them.

### Reading aloud

**Read the last answer**, at a terminal of Claude, reads what Claude said last. While it does, the button is **Stop**. Ctrl+Shift+,
does both.

**Announcements** say by themselves which terminal is done, needs you or has failed: "Tests, on dev box: done." Switch them on under your name at the
top, **Reading aloud**, where the voice is chosen too, and which of the three you want to hear.

- **An announcement never says what Claude said**, only the names of the terminal and the system: others may be in the room.
- One device of yours says them at a time, the one where it was switched on last. Its list of systems or a terminal has to be open there, in any tab. Nothing is said of what somebody has
  before them on any device, of what is more than two minutes old, or while you dictate. More than three at once are one sentence.
- A device that sleeps says nothing: for that there are [notifications](#an-app-and-notifications). In a tab that nobody sees, browsers can make it a minute late.
- After the page was loaded again it may speak only once somebody has clicked or pressed a key on it. It says so.

**Whose voice it is:** the one that you choose under **Reading aloud**. If you have chosen none, it is [this server's own voice](#this-servers-own-voice), if there is one, or else one of the device.

**With the voices of the device** the service sends the text to your browser and to nobody else, and there is no key and no bill. Better voices are
[this server's own](#this-servers-own-voice), and [those of ElevenLabs and Amazon Polly](#voice-services). Voices of which the browser says that they are not of the device, since they
send the text to its maker, are not offered. Some Linux desktops have no voices: `speech-dispatcher` with a voice such as `espeak-ng` brings them, and Chromium has to be started with `--enable-speech-dispatcher` besides.

**A voice of the device may still use a server.** Browsers do not always say so: Chrome on Android lists languages, and the speech engine of the phone chooses the voice, which can be one that a
server of its maker speaks. The service cannot find that out. You can: look which engine speaks in the settings of the device (on Android under *Text-to-speech output*) and what its own settings say about the network, or
take away its network and press **Try it**. A voice that is silent then needs a server. One that speaks may still use one when there is a network.

**What is left out of an answer:** blocks of code and tables, which are only named; of an address all but the host; and **what may be a secret**. That is a word
that looks like a key, and **every sentence that names a password, a token, a login or the like, with the one after it**, in English, German and some other languages. In doubt
it is not read, so harmless sentences are missing too, more of them where you work on such things. The voice says that something was left out, and it is on the screen. **No filter finds everything**: a password that is an ordinary word, in a sentence that does not say what it is, is read. The page
says so before somebody uses a voice service.

The answer comes from the system when somebody asks for it: a hook writes up to 15,000 characters of it into the system's memory, beside
[what the overview shows](#how-the-claude-terminals-are-doing), readable only by your account there. It is gone with the next answer or the terminal. The service logs nothing of it, and keeps none: only while a voice service reads it, for up to 10 minutes and in its memory. If
**Messages in the overview** is off, there is no answer to read. Terminals that were opened before this version have none either. Where reading aloud is forbidden to its owner, no system keeps a whole answer: what was there goes within half a minute, or as soon as the system is connected again.

**Admins** can forbid it under **Voice** on `/admin`, for everybody or for a group: it is allowed at first. If somebody is in several groups that have a rule, off wins.

**Going back to a version without reading aloud** needs the [backup](#backups) from before the update. To keep the rest, stop
the service, and in the database run
`ALTER TABLE voice_rules DROP COLUMN reading; ALTER TABLE preferences DROP COLUMN speak, DROP COLUMN speaks_on; DELETE FROM _sqlx_migrations WHERE description = 'reading';`.
Then it is lost who may not have answers read and what each has chosen for it. That works only while no later version has changed the database: take back what came after it first, in the order under "To go back to an older version" in [Backups](#backups).

#### This server's own voice

A natural voice that costs nothing, and **nothing that is read leaves your installation for it**: [Kokoro](https://huggingface.co/hexgrad/Kokoro-82M), in a container of your own. There is no key, no bill, no limit of characters and nothing to agree to.
It reads to everybody who has not chosen another voice. Whoever has chosen one keeps it.

**Set it up:**

1. If you have no `compose.voice.yml` yet, copy `compose.voice.example.yml` to it, and add it in `.env`: `COMPOSE_FILE=compose.yml:compose.voice.yml`, or after the other files that stand there.
   If you have one for [dictation](#dictation), copy `TCW_SPEECH_URL` and the service `tts` from the example into it. Whoever wants no dictation takes `stt` out, with `TCW_DICTATION_URL`.
2. In your `compose.yml`, `mem_limit` of `web` has to be `2560m`: see "Memory" under [Terminals](#terminals), also for what the machine has to have.
3. Run `docker compose up -d --build`. **This fetches the voice** from GitHub into the image, about 120 MB, and compares it with the SHA-256 in the `Dockerfile`. The container itself fetches nothing, and starts in seconds.
4. On `/admin`, under **Voice**, **Test** has it say a sentence. There it can be forbidden for everybody or for a group. A new rule for a group begins with what is set for everybody. The page also says what is wrong: that the container is not reached, wants another secret, or is of another version.

**How it sounds and in what language.** At first `am_fenrir` speaks, American English. Others are under **Reading aloud**: American and British English, Spanish, French, Hindi, Italian and Brazilian Portuguese.
If an answer is clearly in another language than the voice, the first voice that speaks it reads. If there is none, as for German, a voice of the device does, and the page says so.
That is decided by the ordinary words of the answer, without code, paths and names, and there have to be at least eight. In doubt the voice stays, so a very short answer in another language is read by the voice that you have.

**A device without voices**, such as a browser on Linux often is, has everything read by this server, also if you have chosen a voice of another device, and the page says so. A chosen voice that this device does not have is in the list as that.

**How fast it is.** It makes the sound in pieces, the first one short, and each while the one before is heard. The times are what it needs for a second of speech; it keeps up as long as that is well below 1:

| Processors | One person | Two at once | Four at once | Memory at most |
|---|---|---|---|---|
| 2, on a small server (11th generation Core i5) | 0.41 | | | 1.1 GB |
| 1, on a fast machine | 0.29 | | | 0.75 GB |
| 2 | 0.19 | 0.38 | 0.73 | 0.75 GB |
| 4 | 0.14 | | | 0.75 GB |
| 8, `TTS_AT_ONCE: 1` | 0.13 | 0.25 | 0.50 | 0.75 GB |
| 8, `TTS_AT_ONCE: 2` | | 0.20 | 0.37 | 1.3 GB |

- So a small server reads to one person at a time, mostly without gaps. Numbers are long to say, so pieces with many are shorter; there can still be a pause of a second or two before one that has more of them than the piece before.
- **If more listen at once there are pauses**, or the page says that the voice is busy and offers to go on with the device. Up to 4 pieces are asked for at once, one for each person, and up to 8 wait for 20 seconds. A piece may take 45 seconds in all. One that takes longer is given up for that listener alone: only if the container cannot be reached at all do the devices read for a minute, without asking it again.
- `TTS_AT_ONCE` in its environment is how many it works on at once, and `TTS_THREADS` how many processors each has: all that it may use and at most 8, if that is not set. Leave both as they are below 8 processors. From there `TTS_AT_ONCE: 2` with `mem_limit: 2g` is better.
- **Together with dictation**, on 2 processors of the fast machine and with one person who dictates all the time: dictation takes as long as alone, since it comes first. The voice needs 0.34 instead of 0.18 for a second of speech, and 0.68 for two people at once. On the small server it needs 0.72 for one person, while a recording of 10 seconds is written down in 2.5 seconds instead of 1.5: with short pauses at the beginning at most, until the pieces have their full length, and only while somebody dictates.

**It has no way to the internet** in the example, as dictation has none, and onnxruntime's messages to Microsoft are switched off in the image. Neither texts nor sound are written to a file or a log. When somebody stops, the work for them ends within a moment.

**Licences.** Kokoro is under the Apache License 2.0. To know how words are pronounced the container uses [espeak-ng](https://github.com/espeak-ng/espeak-ng) and [phonemizer](https://github.com/bootphon/phonemizer), which are under the **GPL-3**, in a program of its own that the service only talks to. That is why
no finished image is published: you build it for yourself. Whoever passes the image on has to keep to the GPL-3 for these parts.

##### On another machine

The containers for this voice and for dictation can stand anywhere that the service reaches: on another Docker host, on a VM that does nothing else, or in AWS on an EC2 instance. More processors make them faster, and the server of the terminals is left alone. It is the same in each case:

1. **The folder** `tts-container` is all that is needed there, and Docker with Compose. For dictation it is `stt-container`. In it, copy `compose.example.yml` to `compose.yml`.
2. **A secret and the address** in `.env` beside it. The address is that of this machine in a private network, not `0.0.0.0`:

   ```sh
   printf 'TTS_BIND_ADDRESS=192.0.2.20\nTTS_TOKEN=%s\n' "$(openssl rand -hex 32)" > .env
   ```

3. **A certificate**, from an authority that is made only for this, for the address or the name by which the service reaches it:

   ```sh
   mkdir -p certs
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -days 3650 \
     -subj "/CN=Triple-C voice" -keyout voice-ca.key -out voice-ca.crt
   openssl req -x509 -CA voice-ca.crt -CAkey voice-ca.key -newkey ec \
     -pkeyopt ec_paramgen_curve:P-256 -noenc -days 3650 -subj "/CN=tts" \
     -addext "subjectAltName=IP:192.0.2.20" -addext "basicConstraints=critical,CA:FALSE" \
     -keyout certs/tts.key -out certs/tts.crt
   sudo chown 10001 certs/tts.key
   ```

   With a name it is `subjectAltName=DNS:tts.example.com`. For dictation the files are `certs/stt.crt` and `certs/stt.key`, made with the same authority, and the owner of the key has to be root: `sudo chown 0 certs/stt.key`. Keep `voice-ca.key` somewhere else.
   In a network that only the two machines are in, such as one of WireGuard, it can be left out: the file says which lines go, and the address of the service begins with `http`.
4. **Start it** with `docker compose up -d --build`. A firewall should let only the service in, to port 9877, or 9876 for dictation.
5. **Tell the service**, on its own machine. In its `compose.yml`, `mem_limit` of `web` has to be `2560m`: see "Memory" under [Terminals](#terminals). Then make a file such as `compose.voice.yml` beside that, and put `voice-ca.crt` there too:

   ```yaml
   services:
     web:
       environment:
         TCW_SPEECH_URL: https://192.0.2.20:9877
         TCW_SPEECH_TOKEN: ${TCW_SPEECH_TOKEN}
         TCW_VOICE_CA_FILE: /run/secrets/voice_ca
       secrets: [voice_ca]
   secrets:
     voice_ca:
       file: ./voice-ca.crt
   ```

   `TCW_SPEECH_TOKEN` is the secret from above, in the `.env` of the service. For dictation it is `TCW_DICTATION_URL` and `TCW_DICTATION_TOKEN`.
   In the same `.env`, name the file, or nothing of it is used: `COMPOSE_FILE=compose.yml:compose.voice.yml`, or after the other files that stand there. Then run `docker compose up -d`, and `/admin` says under **Voice** whether it is reached and lets the service in.

In AWS the instance needs a security group that lets only the service in, no role and no public address. A dictation container that was set up before there were secrets goes on without one.

**To change a secret**, change it on both sides and run `docker compose up -d` on each. In between the devices read.

**Going back to a version without this server's own voice**, as long as no later version has changed the database, or what it changed is taken back, first
[emergencies and then the editor](#backups): stop the service, and in the database run
`ALTER TABLE voice_rules DROP COLUMN own_voice; UPDATE preferences SET speak = speak - 'on_device'; UPDATE preferences SET speak = jsonb_set(speak, '{service}', 'null') WHERE speak->'service'->>'service' = '00000000-0000-0000-0000-000000000001'; DELETE FROM _sqlx_migrations WHERE description = 'own voice';`.
Take `TCW_SPEECH_URL` and the service `tts` out of `compose.voice.yml` too. Who had chosen this voice hears one of their device.

#### Voice services

[ElevenLabs](https://elevenlabs.io/) and [Amazon Polly](https://aws.amazon.com/polly/) turn text into sound for money, and **get the text for that**. Nobody uses them until an admin has done both of these on `/admin`, under **Voice**:

1. **Add a voice service**: a name that people see, and for ElevenLabs a [key](https://elevenlabs.io/docs/api-reference/authentication). Make one that has only the right to
   *Text to Speech* and to read *Voices*, and give it a quota there: that is a second wall. It is kept encrypted with `TCW_MASTER_KEY` and never shown again. What Polly needs is [below](#amazon-polly). **Test** has it say a short sentence, and says which of the two rights is missing.
   In your `compose.yml`, `mem_limit` of `web` has to be `2560m`: see "Memory" under [Terminals](#terminals).
2. **Allow voices of voice services**, for everybody or first for one group, and say how many characters each person may have spoken in a month.

Then people choose a voice under **Reading aloud**.

- **Before the first word goes there, each person is told where it goes, and says yes.** Again if the region, the key or the role changes, since another key can be of another account, or if it may keep what it did not before. Until then the device speaks.
- **What is sent** is what is spoken: an answer without code, tables and what may be a secret, and announcements with the names of terminals and systems. With it goes the ID of a voice, and nothing of who it is for.
  ElevenLabs may keep it. **It keeps nothing** is an agreement that it has with some customers only (*zero retention*): with others it refuses then.
- **The regions of ElevenLabs** EU, India and Singapore are for its Enterprise customers. A key of one is not good in another.
- **Whoever may use a voice service may use all voices of its account**, also cloned ones, but no others: only what is in its list, which has the first 100 and is asked for once an hour.
  If there is no list within two seconds, a voice of the device reads, and the service is asked again after a minute. So it is if the service cannot be reached for a piece, or is silent for 15 seconds: for a minute the device reads at once.
- **The limit** is 100,000 characters a month for each person at first, about 1,000 characters for a minute of speech. With the price of Flash of December 2026, $0.04 for 1,000 characters,
  that is $4; look at [the prices](https://elevenlabs.io/pricing/api) of your plan. With Polly it is $1.60 or $3. A month is one of UTC. Each piece of up to 900 characters is counted before it is asked for. It is given back only if the voice service cannot be reached, or says clearly that it refuses. If somebody stops it, it breaks off, or no answer comes, it counts: it may have been made, and be paid for. ElevenLabs' documentation does not say whether it is (December 2026): what a piece cost is in a header of the answer, which did not come then.
  When they are used up, the device goes on. Admins see how much each person has used this month, and never what. Earlier months are not kept.
- **Whoever is root in a system can have words of their own spoken**, by writing them where the answer is. The limit is for that too: with `0` there is none.
- If somebody is in several groups that have a rule, the strictest counts, of each part for itself: voices off wins, the services that all of them have, and the smallest number.
- Changes of rules and voice services are in the activity log; being read to is not.

If a voice service fails in the middle of an answer, the page says why and offers to go on from there with a voice of the device. If the device has no voices there is nothing to ask: this server's own voice goes on, if there is one and the person may use it. Announcements do the same without asking.
The voice and what is announced are saved as soon as they are changed, each for itself; "Try it" says what is chosen at that moment.

##### Amazon Polly

- **Two engines**, one for each voice service that you add: *neural* and *generative*, which sounds more like a person. The voices are those that AWS lists for the engine in the region, also ones that the account has made (Polly's voice cloning).
- **What it costs** by [AWS's page of prices](https://aws.amazon.com/polly/pricing/), read on 27 December 2026: $16 for a million characters with neural voices, $30 with generative ones; in GovCloud $19.20 and $36.
  So 100,000 characters are $1.60 or $3. AWS charges the account of the key, or of the role if there is one.
- **The region** can be any that has Polly; `us-west-2` is proposed and has both engines. [Generative voices](https://docs.aws.amazon.com/polly/latest/dg/generative-voices.html) are in fewer regions than [neural ones](https://docs.aws.amazon.com/polly/latest/dg/neural-voices.html).
- **AWS may keep the texts and use them to improve its services** ([its FAQ](https://aws.amazon.com/polly/faqs/)), and may store them in other regions for that. Only an [opt-out policy](https://docs.aws.amazon.com/organizations/latest/userguide/orgs_manage_policies_ai-opt-out.html)
  of the organization in AWS prevents it; no request can. This service cannot see whether there is one, so people are told that Polly may keep the text. By AWS's page that is not so in GovCloud.

**With a role, if the service runs in AWS.** On EC2 or ECS it has a role of its own, with which it takes on the one that you enter: then no key is stored. Anywhere else it needs an access key of a user in AWS that is there only for this. In both cases the key or role is used only to ask
AWS (`sts.REGION.amazonaws.com`) for credentials that last an hour, can do no more than the policy below, and stay in the memory of the service. In the logs of AWS (CloudTrail) they are called `TripleCVoice`: AWS is not told who listens. It logs which voice was asked for, and the text as asterisks.

The form writes all rights that are needed, for copying. Whoever speaks, which is the role or a user without one, needs these and nothing else:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": ["polly:SynthesizeSpeech", "polly:DescribeVoices"],
      "Resource": "*"
    }
  ]
}
```

Beside that a user without a role needs `sts:GetFederationToken`, and a user with a role, or the role of the service, `sts:AssumeRole` for that role, which has to trust it.
The service has to reach `sts.REGION.amazonaws.com` and `polly.REGION.amazonaws.com` on port 443. To end access within minutes, take the rights away in AWS: removing the voice service here ends it at once for people, and what is left of the hour is in no other place than the memory of the service.

If Polly does not work, **Test** says what is wrong at AWS, and the log has what AWS said.

**Going back to a version without Polly**, as long as no later version has changed the database, or what it changed is taken back, first
[emergencies, the editor](#backups) and [this server's own voice](#this-servers-own-voice): stop the service, and in the database run
`DELETE FROM voice_services WHERE kind = 'polly'; ALTER TABLE voice_services DROP CONSTRAINT voice_services_way, DROP CONSTRAINT voice_services_kind_check, DROP COLUMN role_arn; ALTER TABLE voice_services ALTER COLUMN sealed SET NOT NULL; ALTER TABLE voice_services ADD CONSTRAINT voice_services_kind_check CHECK (kind IN ('elevenlabs')); DELETE FROM _sqlx_migrations WHERE description = 'polly';`.
Voice services of ElevenLabs stay as they are; those of Polly are lost with their keys.

##### Going back

**Going back to a version without voice services** needs the [backup](#backups) from before the update. To keep the rest, stop
the service, and in the database run
`DROP TABLE voice_use, voice_services; ALTER TABLE voice_rules DROP COLUMN service_voices, DROP COLUMN services, DROP COLUMN speak_characters; ALTER TABLE preferences DROP COLUMN told; UPDATE preferences SET speak = speak - 'service'; DELETE FROM _sqlx_migrations WHERE description = 'voice services';`.
Then the keys, the counts and who may use them are lost. That works only while no later version has changed the database: take back what came after it first, in the order under "To go back to an older version" in [Backups](#backups).

### Voice calls

Claude Code can be talked with as on the phone (`/voice call` there), with a microphone and a speaker. A system has neither, so this
service carries the sound between a browser and the system of the terminal. The button is **Call**, above a terminal of Claude. How it is used is in the
[user guide](docs/user-guide.md#call-claude).

**Nobody may call at first.** Under **Voice** on `/admin`, an admin allows it for everybody or for a group. If somebody is in several groups that have a rule, off wins.
Where it is forbidden again, calls that are on end within seconds.

- **What goes where:** the microphone's sound goes through this service to the person's own system, and from there Claude Code sends it to Anthropic. In that system every program can listen while a call is on, also other agents that work there.
- **What is kept:** nothing of the sound. The activity log has who called on which system and in which terminal, when, for how long, and how it ended. The log of the service says at most once a minute that Claude Code did not pick up, and its version.
- **What it needs:** a Claude account with a plan. An API key and other backends do not do. The system installs PulseAudio and ALSA's part for it once, about 60 MB, which takes about a minute. It says so if its disk has no room for that, if the packages cannot be fetched, or if something of its user's would have to go: then nothing is changed.
- **Who may call** is who may type into the terminal. That is looked at again while the call is on: it ends with the session, the terminal and the system.
- **Limits:** one call for each person, where a new one takes over, and 10 for the whole service. A call ends after 3 hours. If the browser is gone without a word it ends within 20 seconds, and comes back to the same call if it returns within half a minute more.
- **Files wait for it:** while a call is on, uploads, downloads and copies of that system are slow, whoever does them, so that they do not hold the sound up. Those of other systems go on as they do.
- **Updates** of the system wait until the call is over, as they do for work in a terminal.
- **The microphone** is asked for after a press of the button, and is open only while the bar of the call says so. It closes when the call ends, the page is closed or the person signs out. A call goes on while another part of the same page is shown.
- **On a phone** (Android, iPhone and iPad) the call needs the page in front. A browser there may stop a page in the background at any time, or let it listen on where nobody sees the bar.
  So it is always the same: once the phone is locked, or another app or tab is in front, the microphone closes. The same if the phone gives the page no sound for more than 4 seconds, as when somebody phones, or if the microphone is gone.
  Claude hears silence for half a minute, and **Go on** in the bar leads back into the same call. After that its call has ended, and **Go on** calls again. Nothing opens the microphone without that press. The screen stays on during a call, if the phone allows it. If not, the bar says so.
  An Android tablet that asks for pages as for a computer **and** has a mouse or a trackpad cannot be told from a computer: there a call goes on in the background, and the bar says that the microphone is on.
- **Data:** a computer sends and gets 48,000 samples a second, about 700 MB an hour. A phone has half of that, about 350 MB an hour: the page asks for it with `rate=24000`, and the sound programs in the system convert it.
- **Echo:** the page asks the browser to keep Claude's voice out of the microphone. Chrome on a computer does that for all that it plays. On Android the phone does it, if it can. If not, Chrome does it only for calls of its own kind (WebRTC), which these are not, and Claude hears
  itself without earphones. **Details** in the bar says who does it.
- **A connection that breaks off** is tried again by the page for half a minute, by the clock: after a longer sleep of the computer the call is over, and the microphone stays closed until somebody presses **Call**. A page that comes back never takes the call from one where **Call** was pressed later. While the service or a former call of the person has no room for it, it tries twice, after 15 seconds and more. After too many changes in a minute (code 4430) it never does.
- **Delay:** if more than 60 ms of Claude's voice have been waiting in the browser for three seconds, the page takes pieces out where the sound goes on without a break. **Details** in the bar has the numbers.
- **It does not mix with dictation or reading aloud**, in any tab of the browser: during a call neither begins, and a call does not begin while somebody dictates. What is being read aloud stops for it.
- **The page types `/voice call`** and presses Enter, only this command, and only if Claude Code waits at an empty prompt. The system looks at that itself. For the moment between
  typing and Enter, mostly less than a fifth of a second, the terminal takes in nothing that anybody types or pastes, on any device: so nothing of theirs can be sent with it. What they type then is lost, and a paste can be cut: if only its beginning is lost, Claude Code
  can take the rest for typed text, and its line ends for Enter. After 5 seconds at most tmux takes everything in again by itself, also if the connection or the script is gone. Enter is not pressed while Claude works, asks something or shows a menu, if anything else is typed, or if anything new
  comes up on the screen with the command, such as a list of commands. If Claude Code looks other than the service knows, somebody has to press Enter themselves. The bar says so each time.
- **A command or skill of your own named `voice`** would get the call instead, so then nothing is typed and the bar says so. The system looks for one in `.claude/commands` and `.claude/skills` of the
  folder of the terminal and of those above it, and in `~/.claude`. One that Claude Code finds elsewhere, such as in a folder given with `--add-dir`, is not seen: Claude would get its text, as if you had typed `/voice call`.
  If the system cannot read all skills within 2 seconds in one of these folders, that counts as if there were one.
- **If Claude Code says that it cannot call**, the bar says it too, for what 2.1.358 says without a Claude account, with Amazon Bedrock, and where it has no calls. For other reasons, the bar says after a minute that Claude did not pick up, and the terminal says why.
- **Until Claude is in the call**, the bar says below the sign of the microphone that it is not, also if the microphone is on.
- **If the sound of the system goes somewhere else**, Claude Code would start the call and listen there, and hear nobody. This service looks before each call where ALSA leads by default, and changes nothing that is not its own. What comes before its setting is `/etc/asound.conf`, `~/.asoundrc`, `~/.config/alsa/asoundrc`
  or a PulseAudio server that the user runs. The bar names the files that there are, and what else it can be, since it does not know that it was one of them. It has a line that moves them aside, such as `sudo mv -T --backup=numbered /etc/asound.conf /etc/asound.conf.off`. Other programs use these settings too. A Claude Code that runs already may keep the old one, so open a new terminal after that. If it does not help, move them back.
  For a server of the user's, or a setting elsewhere, there is no such line. One can call all the same, since the system does not know what a terminal has set for itself, such as `PULSE_SERVER`. The bar then says that Claude most likely does not hear, and the probable reason. Claude Code can be in a call in the terminal all the same, so the bar says to end it there.
- **Which Claude listens** can be another one than that of the terminal where **Call** was pressed, if it was in a call already. The bar names its terminal, and nothing is typed then. It names none for a Claude in the editor, or in a tmux that somebody has started in a terminal.
- **The browser** has to be a new one. Tried in Chromium, so Chrome and Edge should do. Firefox is expected to work from version 148 on. Phones have only been tried as Chromium shows them on a computer, and Safari has not been tried at all.

To go back to a version without voice calls see [Backups](#backups).

### How the Claude terminals are doing

Above your systems, `/terminal` has one line for each of your Claude terminals, those first that need
somebody. A press opens the terminal. The number in the title of the browser's tab says how many need you,
or have something that you have not seen yet. A tab with a terminal does not have that number: its title
begins with the terminal's name. It also asks how the others are doing only while you have it before you.

| State | When |
|---|---|
| Needs you | Claude asks for a permission or an answer, also through an agent of its own |
| Failed, Done | Its turn is over. It counts as seen once you have the terminal before you. "Done" without a message: how it ended was not reported |
| Working | Also while only a command or an agent in the background goes on |
| Starting | After 3 minutes it says "not started yet": open it, because Claude Code's first questions are reported nowhere |
| Ready | Nothing says that it was asked for anything yet, or it was interrupted |
| Ended | tmux on the system says that it is gone. Shown for an hour, unless you ended it yourself or saw it end |
| Unknown | The system has not answered three times in a row, or Claude Code does not tell |
| Not connected | The system is off or out of reach |

The service asks each connected system every 10 seconds while you have a page open, and every 30 otherwise;
up to every 2 minutes if one does not answer or takes long. At most 8 are asked at once: slow systems of one
user do not keep those of others waiting. That runs `claude agents --json` there for less than a tenth
of a second, does not count as activity, and does not keep a system up. Hooks in the settings that the
service gives each `claude` add why a turn failed and how Claude's last message begins. They write one small
file into the system's memory, and one with the last answer for [reading it aloud](#reading-aloud). Your own hooks run as before.

**What Claude said is only for you.** Admins do not see it, and no API token gets it. It is at most 200
characters without blocks of code, tables and links, and only in the memory of the service and of the system: not in
the database, a backup, a log or the activity log. It goes with the terminal, or after 24 hours without
contact with the system. It can still name a customer or a password, for whoever sees your screen: turn it
off under **Settings** > **Messages in the overview**, or for everybody as an admin. From then on nothing is
shown or kept by the service. When it next looks at the system, terminals that are open stop writing it
down, and what they wrote before is taken out of the system's memory. Terminals that were opened while it
was off have no message until they are opened anew.

- What the hooks write is in `/dev/shm/triple-c-reports`, which only your account on the system can read. If
  another account there has taken that name, or if the folder is yours but others may read it, hooks write
  nothing and the service reads nothing from it: there is a state, but no message and no reason, until that
  is removed. `ls -ld /dev/shm/triple-c-reports` has to say `drwx------` and your account; if not, remove the
  folder, and the next hook makes a new one.
- Terminals from before this version of the service have a state, but no message, and a failure in them looks
  like "Done". Open new ones for both. Systems need no rebuild. After a restart of the service such a terminal
  is "Ready", since nobody saw it at work.
- After a restart of the service, something can count as not seen though you saw it: where a page attached
  again by itself, the service cannot tell.
- The service remembers 5000 terminals. If there are more, the page says of how many it knows nothing.
- "Unknown" with "Claude Code does not say how it is doing" means that it is too old (a new terminal updates
  it), or that `disableAgentView` is set. With `disableAllHooks` there is a state, but no message and no reason.
- **Not listed:** a `claude` that somebody types in a shell, sessions that Claude Code runs in the background
  without a terminal, and other people's terminals. Admins get no numbers either, and usage and cost are not
  shown.
- The number in the title is only on this page, not on the one for admins.
- In the API, `GET /api/agents` gives your own, with a session. It asks no system.

### An app and notifications

The page can be installed as an app: in Chrome and Edge with the button in the address bar, on an iPhone or
iPad with **Share** > **Add to Home Screen**. It is the same page, in a window of its own. It works only
while the service can be reached: no page is kept on the device.

Under **Settings** > **This device** each person can turn on notifications for the browser they are using,
and choose what for: that an agent needs them, and that one is done or has failed. **Send a test** shows
whether they arrive. A press on a notification goes to the tab with that terminal, or opens one. On an iPhone
or iPad they work only in the installed app.

- An agent has to be in that state for 10 seconds, and nobody is told twice of the same. What comes within
  30 seconds comes together: "3 agents need you". That counts all that wait and that you have not seen, also
  those of the notification before, whose place it takes. One that comes alone is told alone.
- Nothing comes of a terminal that you have before you: the page is visible and in front, and was used within
  the last 2 minutes.
- **A notification passes through the push service of the browser's maker**, such as Google, Apple, Mozilla
  or Microsoft. It is encrypted for that one browser, and all are of the same few lengths. The push service
  sees the address of this service's machine, when something is sent, how urgent it is, and a key that is the
  same for all from here.
- **It says that an agent needs you or is done, and which one, but never why, nor what Claude said.** A name
  can be too much for a locked screen as well, above all that of a terminal in which you
  [continue a conversation](#terminals): it is the title that Claude or you gave it, or your first words. **Settings** > **Names in notifications** leaves out the names
  of terminals and systems, and an admin can enforce that for everybody. A terminal is called what it was
  named when it was opened, whatever renames it on the system. The service forgets that when it restarts:
  of terminals that were open then it says "A terminal on notebook". So it is after a system was away for more
  than 24 hours. Open a new one to have its name again.
- **Whoever signs out is told nothing more in that browser**, also of what was on its way in the service.
  The same goes for all devices of somebody whom an admin signs out or blocks, or whose account here is
  deleted. A session that only runs out ends nothing: that would be every night. Signing out ends it also
  then, as long as the browser has the cookie of that session.
  Without it only the browser itself gives up its address, and the service forgets it when the push service
  next says so. Without a visit from that browser it ends after 60 days. What the push service has already
  cannot be taken back; it keeps it for 10 minutes at most.
- **Block whoever leaves your organisation.** The service hears from the provider only when somebody signs in.
  Until you [block them](#block-a-user), their devices are told for up to 60 days after their last
  visit, with the names of their terminals and systems, though they cannot sign in any more.
- Each person can have 10 devices, and sees and removes them there. An admin sees in the activity log that
  somebody added or removed one, but not which. If somebody else uses that browser with an account of their
  own, it is told only of theirs: the log then has `lose_device` for whoever had it, and not who has it now.
- The addresses of browsers are in the database, encrypted with the master key, and so is the key that push
  services know this service by. If the table `push_key` is lost, everybody has to turn notifications on
  again. With another master key the service does not start at all.

**The service must reach the push services by HTTPS.** It uses no proxy for that. It sends only to these,
whatever address a browser gives, only to port 443, never to an address in a private network, and follows no
redirect:

| Browser | Host | Named by its maker in |
|---|---|---|
| Chrome, Edge on some systems, and other Chromium browsers | `fcm.googleapis.com` | [Chromium's source](https://chromium.googlesource.com/chromium/src/+/HEAD/components/push_messaging/push_messaging_constants.cc) |
| Firefox | `updates.push.services.mozilla.com` | [Mozilla's push service](https://mozilla-services.github.io/autopush-rs/http.html) |
| Safari | below `push.apple.com` | [Apple's documentation](https://developer.apple.com/documentation/usernotifications/sending-web-push-notifications-in-web-apps-and-browsers) |
| Edge on Windows | below `notify.windows.com` | [Microsoft's documentation](https://learn.microsoft.com/en-us/windows/apps/develop/notifications/push-notifications/wns-overview) |

A browser with another push service says that it is not one that this service sends to. An admin can add its
host with `TCW_PUSH_HOSTS`. Chromium builds that are not of the stable channel, for example, use
`jmt17.google.com`. A host that is added gets no names of people, but it could be told of agents by whoever
uses such a browser: add only what you trust. It too must have an address on the internet.

If a push service fails, it is asked twice more within a few minutes, and then the notification is dropped.
If it says how long to wait, it is not asked sooner for that device, but for an hour at most. What is new by then
is told after it. Only a test that somebody sends is sent at once.
A restart of the service drops those that wait. So look at the page if it matters. The log names the push
service and its answer, never a device.

### Pages that programs open

A system has no browser. When a program there wants to open a page (`claude auth login`, `gh`, `aws sso login`,
whatever runs `xdg-open` or `$BROWSER`, also when Claude runs it), the page with its terminal offers it to you: it
names the terminal, the system and the host, and shows the whole address if you ask. "Open" opens it in a new tab
of your browser, or in a small window if it is a sign-in that [the browser extension](#the-browser-extension) brings back.
"Dismiss" takes the offer away. By the keyboard, Ctrl+Shift+Up and then Tab lead to it.

- **Nothing opens by itself.** Any program there, and Claude too, can ask for any page, and your browser may be
  signed in there. Look at the host before you press. What a terminal only prints, a log for example, opens and offers
  nothing by itself, also if it contains what the stand-in for a browser writes.
- Only `http` and `https` are offered, without a user name or password in the address, and up to 8192 characters. The
  program is told if an address is not offered for one of these. A host in other letters is shown as `xn--…`.
- An address of the system itself, such as `http://localhost:3000`, cannot be opened from your browser. The offer
  leads to its [ports](#web-ports) instead, if there are web ports.
- Each page that has the terminal open at that moment offers it, once. It is not offered again after a reload or by a
  page that comes later. If nobody has the terminal open, the program is told the address to open by hand. At most
  three are offered at a time: of more, the last ones. A sign-in that you have opened stays, and does not count.
- The service passes the address on like all that a terminal shows. It does not log or store it.
- If something that is printed has a sign-in that ends on the system as a link, your click on it brings up an offer too. It
  says that no program has asked for it: whoever wrote the text chose where it ends. So `/finish` always asks before it
  sends such a one. An address that is printed as plain text is not a link.
- A program can also open a link for you that somebody else wrote: Claude Code does if you press Ctrl and click one in its
  fullscreen view. Then it is the program that asks. So a sign-in goes back without a click on `/finish` only if the program
  that asks, or one that started it, listens itself where the sign-in ends. For all others the offer says that this is not
  known, and `/finish` asks. The same goes for a program that has its browser started in the background and lets go of it,
  or as another user, and for a system on which no terminal was opened since this was added.
  What is left: if Claude runs under a program that listens itself, such as the terminal of an editor, whoever wrote a link
  that you Ctrl+click and then "Open" can have one request sent to that program's port. They do not see the answer.
- It works in the terminals of this service, not in a tmux or a container that you start inside one. There the
  address is printed.

The service puts its stand-in for a browser on a system whenever a terminal is opened there, as
`/usr/local/bin/triple-c-open`, to which the image leads `$BROWSER` and the usual names. So **a system from before
this has it once you open one new terminal on it**, in the terminals that were open already too. Nothing has to be
rebuilt. A file of your own in that place stays, and so does a `BROWSER` of your own. If `DISPLAY` or
`WAYLAND_DISPLAY` is set, an installed Firefox or Chromium, or a relative of theirs, is started instead.

### Finish a sign-in

Some programs sign in through the browser and wait for it on their own machine: `bao login -method=oidc`
at `http://localhost:8250/oidc/callback`, Claude Code at a port that changes. On a system your browser
cannot reach that, and ends at a page that it cannot open. Copy the whole address of that page, choose
"Finish a sign-in" at the system or in its terminal, and paste it. The service calls the address on the
system, once, and shows what the program answered. Whether you are signed in is said in the program's
terminal: `bao` answers in the same way when it refuses.

`claude auth login` prints an address that ends with a code to paste, and asks to open another one, which ends at the
system. You get that one as an [offer in its terminal](#pages-that-programs-open). It says that the sign-in ends at the
system, and once you have pressed "Open" it has "Finish a sign-in" too. With the [browser
extension](#the-browser-extension) "Open" is the only press in the service: a small window opens, you sign in, the window closes itself,
and the offer says "Handed to the program on NAME".

- Only `http` to `localhost`, `127.0.0.1` or `[::1]` is called, on a port where something listens, and
  only for the owner of the system. Nothing of your browser goes with it, and no redirect is followed.
- **The address has a code in it that signs in whoever has it**, for a short time and mostly once. The
  service does not log or store it. The activity log records that it was sent to the system, or could not
  be, and the port. It does not say whether you were signed in: the service cannot tell.
- `/finish#ADDRESS` takes an address as it is. First it asks the other pages of the service in the same browser whether
  one of them has opened this sign-in with "Open", for a program that waits for it. That page knows it by its host, port
  and path and by its `state`, a value of 16 characters or more that the program has made up. Only the program and the
  pages of that sign-in know it. It then sends the address to the system of that terminal, once, without another click. If
  that page does not answer within 5 seconds, `/finish` says so and does not send it a second time: start the sign-in
  again. This works without the extension too.
- For any other address `/finish` asks on which system to finish it, also if the page with the terminal was closed or
  loaded again, the terminal was left, or no program on the system is known to
  wait for it. It sends nothing
  before a click, and a click within half a second after the page came to the front does not count. Go on
  only if you began that sign-in: anybody can make such a link, and it could sign your program in to an
  account of theirs. The page takes the address out of the browser's history, but a browser may have
  noted it before that.
- Two can be finished at once on a system, and 10 a minute by a user, who has 30 changes in all.

#### The browser extension

With it nobody has to copy the address: the browser brings it to `/finish`. From version 1.1 it is told which sign-in
was opened from a terminal, and brings exactly that one by itself. From 1.2 it can be used with several
services: each person adds them in it, and a sign-in goes to the one in which it was opened. Users of 1.0 press "Let it take sign-ins by itself" in it
once, then "Allow"; until then, and for sign-ins that were opened in another way or that the offer says it for (those without a `state`,
for example), they press "Wait for a sign-in" in it first. That takes the next page on `localhost`, whichever it is.
The service does not come with it. You
publish it yourself, unlisted, or your users load it by hand: see [extension/README.md](extension/README.md) and, for the
stores' forms, [extension/STORES.md](extension/STORES.md).

Then put its addresses in `.env` and run `docker compose up -d`:

```sh
TCW_EXTENSION_CHROMIUM_URL=https://chromewebstore.google.com/detail/your-extension
TCW_EXTENSION_FIREFOX_URL=https://files.example.com/triple-c/triple-c-sign-in-1.2.0.xpi
```

The page offers the one for the browser in use, where it asks for the address and in the account menu, with a link to
what the extension does with data (`/extension/privacy`, which anybody can read and is always there). Other browsers,
phones and tablets are offered nothing, and so is a browser whose setting is empty. A value that does not begin with
`https://`, or has a user name or password in it, stops the service at the start.

**The Firefox link may lead to a file that you host.** Mozilla signs it, and you put it on a web server of yours: the
service has no place for files. It needs `https` with a certificate that your users' browsers accept, and the right type,
or Firefox saves the file instead of installing it. In nginx, for a host of its own:

```nginx
server {
    listen 443 ssl;
    server_name files.example.com;
    ssl_certificate     /etc/nginx/files.crt;
    ssl_certificate_key /etc/nginx/files.key;
    location /triple-c/ {
        root /srv/files;    # /srv/files/triple-c/triple-c-sign-in-1.2.0.xpi
        types {
            application/x-xpinstall xpi;
            application/json json;
        }
    }
}
```

`updates.json`, from which Firefox learns of new versions, can be beside it:
[extension/README.md](extension/README.md#firefox-signed-and-hosted-by-you) shows what is in it. After an update of the
extension change the address in `.env` too. For Chrome a file of your own does not do, on Windows and macOS: there the
link leads to the store.

### Web ports

They are there once somebody who runs the service has [set them up](#set-up-web-ports). Until then no page
speaks of them.

**To open a program of yours**, start it on your system, go to **Systems** and open **Ports** at that system. It
lists the ports on which something listens. "Give it an address" makes an address for one, "Open" shows it in a
new tab, and "Copy address" takes it along to another device of yours, where you sign in once more. "Remove address"
takes the address away for good: it leads nowhere from then on, and the port gets another one if you give it one again.
The program goes on. You can also type the number of a port on which nothing listens yet. The list is looked up when
you open it and with "Look again", and by itself while the system is still starting.

- **Only you can open it.** Whoever else follows the link is told that there is no such port.
- If you are signed out, the page offers "Sign in" and then goes on to where you wanted to go. In other tabs it goes on
  as soon as you look at them.
- While the system is stopped or away, its addresses stay in the list, and you can remove them.
- An admin, or you in the settings, can turn web ports off. Then "Ports" says so.
- **A program inside a Docker container is not seen**, also with `-p 3000:3000`: that opens the port on the machine
  around your terminals. Start the container with `docker run --network container:workspace` and without `-p`, or
  with `network_mode: "container:workspace"` and without `ports` in a compose file. After the system was started
  again, restart that container too: it is still in the network from before. Or run
  `socat TCP-LISTEN:3000,bind=127.0.0.1,fork TCP:GATEWAY:3000` in a terminal, with the address that `ip route` shows
  after `default via` for `GATEWAY`. That does not reach what is published with `-p 127.0.0.1:3000:3000`.
- If the browser says that the port was opened several times, it keeps no cookies for the address. Allow them.

What listens on a port of a system, such as a dev server, gets an address with a random name, such as
`https://NAME.triple-c.example.com`. Only the owner of the system can open it, while they are signed in here.
A system can have 20 of them. The name stays until the address is removed, also when the system is started anew,
and is never used again. Removing it, signing out, and stopping, disconnecting or deleting the system end the
use of it, within 10 seconds at most. So do 12 hours in which you have not used Triple-C itself: what a page at a
port asks for does not count as use. An admin sees in the activity log that somebody gave a port an address
(`open_port`), entered it or removed the address (`close_port`), and which port, and cannot open it. [The setting](#settings-for-claude-code) `web_ports` turns them off.

The program sees requests as from a browser on the same system: to `localhost`, with its port. It can listen on
`127.0.0.1` or `::1`. WebSockets, uploads, downloads and server-sent events work, and redirects to `localhost`
lead to the address. **It never gets the cookies and tokens of this service.** Nor does it get cookies that other
services have set for the whole domain, if your browser had them when you opened the port. **One that is set
later does go to the program**, until you open the port here again. If other services share a domain with this
one, give them no cookies for all of it, or use a domain of its own. What differs from a direct connection:

- Cookies that the program sets are for its address alone, whatever `Domain` says.
- Pages are not kept in any cache, and other files are checked for changes each time. Service workers do not
  work, except for the one of [the editor](#the-editor), which the service hands out itself. Headers that give orders
  to a proxy or for the whole domain are left out.
- Pages elsewhere, also at the address of another port, can only link to it. They cannot embed it, load files
  from it or send forms to it.
- The browser has to say where a request comes from (`Sec-Fetch-Site`), as those from 2023 and later do. A reverse
  proxy must leave that, `Sec-Fetch-Mode`, `Sec-Fetch-Dest`, `Sec-Purpose` and `Origin` as they are.
- What a browser wants to load before somebody has clicked is refused, unless it says that a page of the same port
  asks for it. Chromium does not say so for speculation rules, so a page's own do nothing: that costs only speed.
- Headers can have 32 KiB, and be 100, in each direction.
- The program has 2 minutes to begin an answer, counted from the last piece of an upload. An answer ends if
  nothing passes for 2 minutes; WebSockets and events end after an hour.
- Each person can have 6 requests in progress on all their ports together, and 12 WebSockets and streams of
  events beside them. More requests wait for up to 2 minutes; another WebSocket is refused. So the 13th tab of a
  dev server works, but does not show changes by itself.

Vite, Next.js and Django work as they are, with changes that show at once in the first two. For that,
webpack-dev-server needs one setting, since its page otherwise calls the port at `localhost`:
`devServer: { client: { webSocketURL: "auto://0.0.0.0:0/ws" } }`.

In the API, with a session and never with an API token: `GET /api/systems/{id}/ports` says what listens
(`ports`) and what has an address (`open`). While the system does not answer, `ports` is `null` and `problem` says
why. `POST` there with `{"port": 3000}` gives one, and
`DELETE /api/systems/{id}/ports/3000` takes it away.

**Going back to a version without web ports** needs the [backup](#backups) from before the update. To keep the
rest, stop the service, and in the database run
`DROP TABLE port_sessions, port_codes, ports; DELETE FROM _sqlx_migrations WHERE version = 20;`. Then all
addresses are lost, and nothing else. That works only while no later migration was applied: take back
all that came after it first, in the order under "To go back to an older version" in [Backups](#backups).

### The editor

Where [web ports](#web-ports) are set up, every system that runs has "Open editor": VS Code in a tab of your browser
(code-server), for the files on that system, with a file tree, search, Git and terminals. It has no sign-in of its own: only you can
open it, as with a port.

**The first time** it is installed on your system: a download of 224 MB, and 600 MB of your home folder, which has to have 1.5 GB
free for that. The page says so before, and offers Claude's extension too (340 MB more). It is not one of the terminals here: the Claude
in it is not in the overview and sends no notifications. What an admin has enforced for Claude holds for it too, and what is only a default does not. Whatever you set and install stays with your home folder, also
in snapshots, which are larger by it: by about 0.6 GB, or 1 GB with the extension.

- **It ends an hour after its last tab is closed, with the programs in its terminals.** What has to go on belongs in a terminal
  here. "Stop editor" ends it at once.
- **If a tab has lost its connection because you are signed out, do not reload it**: what you typed is only there. Sign in here in
  another tab and press "Open editor": the old tab goes on by itself, and saves.
- **While a system is closed for [updates](#updates-of-systems)**, its editor cannot be opened, and tabs that are open lose their connection.
  Updates in their time wait for it; those at a start and in an emergency do not.
- Working in the editor does not count as use of Triple-C, so after 12 hours without any you sign in again.
- **It needs memory**: 0.4 GB for a tab, 1 GB with TypeScript and Claude's extension, and a Claude that works needs more. Give the system 4 GB
  at least, better 8. If less than 1 GB is free, the page says so before it starts the editor.
- **Six tabs for one person, 18 for all people together**: each tab takes two of the lasting connections to [ports](#web-ports), of which
  one person has 12 and the whole service 36. Tabs of other ports that hold a connection count too. The page of one more says which of the two
  it is: close tabs then, or ask an admin. The numbers follow from the memory that the service may take, so they cannot be set.
- **If the editor is there and does not answer**, the system may be busy. "Open editor" then waits for a minute, and goes on by itself. After that
  you can go on waiting, or end it and start it anew, **which ends the programs in its terminals, also a Claude that works there**. Opening
  never ends an editor without that click.
- **If it does not start**, "Install it again" puts its files there anew. Your settings and extensions are elsewhere and stay. What you have put
  at its place yourself, `~/.local/share/triple-c/editor/VERSION`, is not removed but gets a name with `aside`.
- Extensions come from Open VSX and not from Microsoft's shop. **An extension is a program of yours**: it can read your files, the
  secrets on the system and the sign-in of Claude. Install only what you trust.
- The editor and what runs in it get the variables that a new terminal gets, as they were when it was started. `GITHUB_TOKEN` and `PASSWORD` are taken by
  code-server itself, so they are missing in its terminals; Git gets its logins all the same.
- Copilot and VS Code's own AI are switched off, and it is light or dark as your computer is. You can change both in its settings.

**A new version** comes with an update of this service: the next time that you open the editor and it does not run any more, its page offers
to install it. Your settings and extensions stay, and the old one goes once the new one runs. As long as one runs, it stays as it is.

An admin says under **Admin > Settings** who may use it: everybody, except for some groups, or only some. Without `TCW_PORTS_DOMAIN`
nobody has it. An editor that runs when you turn it off goes on, but nobody gets to it; its owner can still end it. In the activity log are `open_editor` and `stop_editor`, and `set_editor` for who may use it.

`GET /api/systems/{id}/editor` says how the editor of a system is, `POST` with `{"extension": false}` installs it if need be and
starts it, and `DELETE` ends it. `POST` leaves one that is there alone, also if it does not answer. With `"end_first": true` one that does not answer is ended
first, and with `"install_again": true` one that does not run is installed anew. `GET` has `set_up`, `allowed` and a `reason`; and if it is allowed the `address`, once there is one,
and under `editor` its `state` (`none`, `installing`, `extension`, `starting`, `running`, `silent` if it does not answer, or `failed`, with a `problem`), `before` with an older version that is there,
and `is_broken` if the one that is there did not start.

### Files of a system

**Files** at a system, or beside a terminal, shows what is on it: `/terminal#files=ID`. That is only for the owner of a system who is signed
in. How to use it is in the [user guide](docs/user-guide.md#files-of-a-system). They can look into every folder that the user `claude` can read there, download what they can read, and upload files, make folders and change names in
`/workspace`, `/home/claude` and `/tmp`. Nothing that is there is replaced, but for a file by an upload that says which one, and links that lead out of these
three places are not followed for a change. Admins cannot see the files of others, and API tokens reach none.

[The setting](#settings-for-claude-code) `files` says what of it is possible: `off`, nothing; `upload`, names but
nothing that is in a file; `download`, nothing that changes the system; `allowed`, all. An admin can enforce it.
**It is no lock**: whoever has a terminal can do all of this there, and send files anywhere.

In the activity log is once in 10 minutes that somebody used the files of a system (`open_files`), and never a
name. A person can ask 120 times a minute. The system needs Python 3.9, which the workspace has; if it is older,
the answer says that the system has to be rebuilt.

Something in a folder that does not answer, such as a network disk that is gone, is shown by its name alone after
a second, and if there is more of it, all that follows after four. A folder that is itself on such a disk cannot
be listed. Linux cannot end a program that waits for some of these disks (`sshfs`, for one), so one small process
stays in the system for each time that somebody looked, until the disk answers. At most two questions about files
run at once in a system, so that terminals can always start.

**Downloads.** `POST /api/systems/ID/files/download` with `{"path": ...}` looks at a file and answers with a link, which
the browser gets by itself. The link works for 24 hours, for the same person and only while they are signed in. If a
download is cut off, the browser can go on where it was (`Range`), as long as the file is still the same. **A file
that changes while it is sent breaks off**, and one that something always writes to, such as a log, never comes as a
whole: copy it first. A new name or other rights for it, or another file put in its place, end the download too. Only a
program that writes through memory (`mmap`, as some databases do) can go unnoticed for a while, and then the file that
comes can be mixed from old and new.

- A person can have 2 downloads at once, and all together 12. A file can have 16 GB.
- All downloads of a person together get at most 20 MB a second, and 512 KB while they type in a terminal. On a narrow
  line between the service and a system no more is on its way than the line carries, so keys stay quick there. In
  front of a narrow line to the browser the first keys after a pause can take 0.1 seconds longer, as beside any other
  download.
- A file always comes as something to save (`Content-Disposition: attachment`), without its type, and is never shown as
  a page: what is in it could be anybody's.
- Downloads end when the person signs out or may no longer do it, which is looked at every 10 seconds, when a system
  is updated, and if the browser takes nothing for a minute, or the system gives nothing. So do those that bring less
  than 64 KiB in a minute, unless the service itself slows them down; the last 256 KiB have ten minutes. The program in
  the system ends with them.
- The activity log has them as `download_file`, without a name: for each person, system and result (`ok` or `failed`) one
  entry a minute, with the number of `parts` that a browser got, the `bytes` that were sent, and under `of` how many it
  asked for. Whoever comes from many networks at once gets at most four of these entries a minute.
- A proxy in front of the service must not end a request that takes long, and should pass on what it gets at once;
  nginx is told so by a header.
- A browser has to take about 5 KB a second, or the download ends. So does a backup that makes hard links to the file, or
  a `chown -R` over it: for the service that is a file that changes.

**A folder as a zip.** `POST /api/systems/ID/files/zip` with `{"path": ...}` counts what is in a folder and answers with two links that
work as those above: `url` with all of it, and `url_without_secrets` without the files in which there may be a key. `secrets`
has the first 20 of these, and `more_secrets` how many more there are; the page asks before it uses one of the links. If there are none, it uses
the second, so that one that is written only after the count is left out and named.

- **In which files there may be a key** is decided by names alone, by one list for folders and single files (`SECRET_NAMES` and what follows it in
  `src/files/triple-c-browse`): `.env`, `*.env`, `.npmrc`, `*.pem`, `id_...` and the like, and each file in `.ssh`, `.gnupg`, `.aws`, `.kube`, `.docker` and
  `.config/gh`. Public halves (`*.pub`, `known_hosts`, `authorized_keys`) and templates (`.env.example`, `.env.sample`, `.env.template`) are none. A key in a
  file with another name is not noticed.
- **It is packed as it is sent**: nothing of it is written on the disk of the system or of the service, and neither keeps more than the piece that is on
  its way, and the names. So nobody knows how long it will be, and it cannot go on after a cut (no `Range`).
- **One that broke off can be told from a whole one.** The answer then ends without its proper end, which browsers show as a failed
  download, and the zip has no directory. `unzip` and Python refuse such a file; `7z` and `bsdtar` unpack what has come of it. A proxy in front of the service must
  pass that on as it is.
- At most 50,000 files and folders with 4 GB before they are packed. It is counted for at most 7 seconds. What does not fit is refused with
  `too_many` (also for more than 500,000 things with those that are left out), `folder_too_large` or `not_counted`, and `largest` names what in the folder
  has the most. If that is a file, `largest_can_come_alone` says whether it is small enough for a download of its own. If the folder grows beyond the limits
  while it is sent, it breaks off. At most two folders of a system are counted at once, behind whatever else works there.
- No link is followed, also none that takes the place of a file meanwhile. Pipes, devices, what the kernel makes up (`/proc`), folders in more than 100
  others, and uploads that are not finished are left out. A file that says that it is empty although it is not, as on some disks that are programs, comes empty. All of
  that is named in `What is not in this zip.txt`, up to 1,000 of each kind.
- Each file has its time and its rights (never setuid or setgid), and a name that every computer takes, by the same rules as a single download, with 255 bytes at most.
- Of a file that grows only what it had at the beginning comes, and one that was changed meanwhile, or got
  shorter, is named in the list.
- It counts as one of the 2 downloads of a person, with the same speed. The activity log has it as `download_folder`, without a name.

**Uploads.** A page cuts a file into pieces of 992 KiB at most and sends each with `PUT /api/systems/ID/files/uploads`: a line of
JSON, and behind it the bytes. The last one gives the file its name, so **nobody ever sees a part of a file under its
name**, whatever goes away in the middle. Before it, all waits in `.triple-c-uploads` in the same one of the three places,
or beside its folder as `.triple-c-upload-...` if that is on another disk.

- **After a cut it goes on where it was**, also once the page was closed: `POST` to the same address with the `upload` alone says
  how much is `received`. Whoever chooses the same file for the same folder within a day goes on; it can have another name there.
  What waits for longer than a day is removed by the next upload into that system, and `POST .../uploads/give-up` does it
  at once. What waits beside a folder on another disk goes only with an upload into that same folder.
- **The page keeps a note of what is not finished in the storage of its tab**, for when it is loaded again. A tab that is opened from
  another one gets a copy of that storage, so each note names the page that sends the file. As long as that page is open, which a Web Lock
  with its name says, the note is dropped in other tabs: they neither show the file as missing nor can they throw it away.
- **If the answer to the last piece is lost, send that piece again**: the answer is `done` if just this file has the name by then. `POST`
  alone cannot tell: it says that nothing is `received` any more, and what is `there`. For that the system reads the whole file,
  which with 4 GB on a disk that reads less than about 100 MB a second can take longer than the 40 seconds that there are.
- **A file that has the name already stays.** `POST` says under `there` what it is, with its size, its time and a `version`. Only a piece that
  gives this version under `replaces` takes its place, and only if it is still the same file then. Folders and links are
  never replaced. A file that is write-protected is, if its version is given.
- **What takes its place is a new file.** It gets the rights of the old one, but never setuid or setgid. Its owner is
  `claude`, and it keeps no other group, no ACLs and no attributes. Another hard link to the old file still leads to the old
  one. A program that has the old file open, such as one that writes a log, goes on writing into the old one, and **those lines are gone**.
- A file can have 4 GB; for larger ones there are `scp` and `rsync`. 256 MB of the disk stay free, so an upload that does not
  fit is refused before its first byte, with what is `needed` and what is `free`. If others fill the disk meanwhile, what has come is kept, and it goes on
  once there is room.
- The setting is asked for with each piece. One that is already with the system goes to its end after that, for 45 seconds at most.
- A person can have one piece on its way, and all together 6, and send 2400 a minute. Slow lines are no problem as long as a piece
  comes within 30 seconds, for which the smallest of 32 KiB needs about 1 KB a second.
- Each answer says under `typing` whether the person types in a terminal. A page then sends only 32 KiB at once: with
  that keys stay quick, also over a narrow line.
- The activity log has them as `upload_file`, without a name: for each person and system one entry a minute, with the number of whole
  `files`, their `bytes`, and how many of them were `replaced`.
- A proxy in front of the service should let bodies of 1008 KiB pass. nginx does by itself. If it lets only less pass, the page sends pieces of
  512 KiB, for which it has to be 528 KiB.
- **A piece on its way takes nothing from the room that a person has for other requests**, and all pieces together leave a quarter of the room for
  bodies to everybody else.

What the page does with this:

- It begins with pieces of 128 KiB, takes 512 KiB if they are quick, and 32 KiB if one took more than 5 seconds or while the person types. It takes
  992 KiB once one of 512 KiB took less than a quarter of a second, as in one's own network: on a narrow line a key would have to wait for them.
- A file that goes in one piece is sent without a question before it, so many small ones do not use up the 120 questions a minute.
- Before the last piece it reads all that it has sent of the file once more, and compares the sums: **a file that changed meanwhile is given up**, and never
  put together from old and new.
- If the answer to the last piece is lost, it asks again with a piece of no bytes behind the end, which is `done` only if just this file is there.
- After a reload it knows which files were not whole or had not begun (`sessionStorage`, only in this tab, until somebody signs out here or in another tab). The browser has to be given the files again.
  An answer that comes after the sign-out writes nothing there any more, and a page that the browser brings back from its memory is loaded anew then. For that
  `localStorage` has the time of the last sign-out.
- If somebody cancels while the last piece is on its way, it asks in the same way whether the file is there.
- Each folder that is opened is a step in the browser's history, which has only a number: names of folders are in no address and no log.

A piece begins with this line, and then come its bytes:

```json
{"upload": {"folder": "/workspace", "name": "a.txt", "source": "a.txt", "size": 40000, "changed": 1790000000123}, "from": 32768, "before": "...", "after": "...", "replaces": null}
```

`source`, `size` and `changed` (in milliseconds) say which file of a computer it is, and `name` how it is to be called in the system. A piece begins at a multiple of 32768 and
has a multiple of that, but for the last. `before` and `after` are the sum of all in front of it, and with it: 64 zeros for nothing, and then for each 32768 bytes the
SHA-256 of the sum so far (its 32 bytes) and these. An answer has `received` and its `sum`: if a page has another sum up to there, its file is another
one, and it gives up what is there. A piece that does not fit to what is there changes nothing, and the answer says how much that is.

## Rebuild a system

A rebuild gives a system a new machine with the same files: for a new workspace image, a new
template, or a system that somebody has broken or disconnected.

```sh
TCW_SYSTEM=00000000-0000-0000-0000-000000000000    # the id from /api/systems
tcw -X POST "$TCW_URL/api/systems/$TCW_SYSTEM/rebuild"
```

- **What is in the home folder and in `/workspace` is kept.** They are on a disk of their own, which
  stays where it is.
- **Everything else is lost:** installed packages, changes to the system, and every terminal with
  what runs in it.
- **So is all of Docker:** containers, images and named volumes, also a database that is in one, and
  every folder that a container got from the VM's own file system with `-v` or a bind mount. **That
  goes for `-v /workspace/...` too.** Docker runs on the VM and not in the workspace, and takes the
  name for a folder of the VM, which has nothing to do with your `/workspace`. For Docker that is
  `/data/workspace`, and the home folder is `/data/home`: `-v /data/workspace/db:/var/lib/db` is
  kept, and shows up as `/workspace/db`. Save what you need before, for example with
  `docker run --rm -v NAME:/from:ro alpine tar cz -C /from . > /workspace/NAME.tar.gz`.
- The VM keeps its number and address. It gets a new copy of the platform's template and runs the
  platform's image, both as they are at that time.

The answer comes at once, with status 202, and `/api/systems` shows how far it is. If the new machine
does not come up, the one from before is put back and started, and the system's `error` says why.
What the new one did to the home folder or the workspace by then stays. A system that was stopped runs
afterwards, so there must be room for it on its platform; one whose creation failed cannot be rebuilt.

**A system whose VM has a [snapshot](#snapshots) is not rebuilt**, and nothing is changed: Proxmox keeps
every disk that a snapshot has. Delete its snapshots on the page first. One that somebody took in Proxmox
an administrator removes there.

The disk with the machine that is not used any more is destroyed after the rebuild, while the system
is in use. If Proxmox refuses that, the system is not affected and can be rebuilt again. The service
tries again, at last once a day, and `/api/admin/systems` shows such disks as `leftovers`, with the
reason. If the reason says that the VM is without its protection, it can be destroyed by mistake in
Proxmox until that is put right.

**If you remove a leftover by hand, add a disk to that VM only once `/api/admin/systems` no longer
lists the leftover**, which takes about a minute. Proxmox gives the name of a disk that is gone to the
next one, and until then the service takes a disk of that name for the leftover and destroys it.

A disk that the service does not know is never destroyed. If it is not certain that a disk is still
the leftover, it is not destroyed either. That is so if the service or Proxmox went away in the middle
and came back only after more than five minutes, or if the VM was changed in between.
`/api/admin/systems` shows such disks as `unknown_disks`, with their slot, and the log names them.
While one is in an unused slot, the system can be started and stopped, but not rebuilt or deleted;
with one in any other slot it is not started either. Look whose disk it is, and remove it from the VM
in Proxmox.

`POST /api/systems/ID/disconnect` works meanwhile too. It shuts out both machines, and only another
rebuild lets the system in again.

If the error says that **an administrator has to look at it**, a disk of the VM is not where the
service left it, or the VM is out of its reach. The service changes nothing then, looks again every
minute, and goes on by itself once that is put right. If the VM is gone from Proxmox, bring it back
from a backup with the same number.

## Updates of systems

The service keeps the systems up to date that it made on a Proxmox. One that somebody enrolled by hand, or that is
[at AWS](#systems-at-aws), is updated by its owner. Each running system is asked once a day what waits. **One that is off is not started for it**: the page shows what
was known last, and when that was.

| What | How it gets there |
|---|---|
| Ubuntu in the workspace, and Claude Code | with an update |
| Ubuntu in the machine under it, also its kernel | with an update. Ubuntu's own daily security updates come besides. A new kernel is used after a restart |
| Docker and containerd | with an update, last of all, and then the machine restarts |
| The workspace image and its tools, and the template with the connector | only with a [rebuild](#rebuild-a-system), which nobody gets without asking. The page says who is behind |
| What somebody installed without `apt`, such as with pip or npm, or in containers of their own | not at all: that is the owner's |

**An update ends all terminals**, and the machine starts anew if something old would run on otherwise. Files are kept.
It takes about two to three minutes, longer with many updates. All is downloaded before anything ends, and until then it
can fail without any harm. Once installing has begun, nothing interrupts it, also no stop of the service, except
[an admin who does not wait](#if-an-update-does-not-end).

With a terminal goes its access to the shared memory and to [Amazon Bedrock](#backends-ollama-litellm-and-amazon-bedrock). Nothing asks AWS for more
after that, and the terminal that is opened next has its own. What AWS gave to the old one counts for up to an hour there.

**No snapshot is taken for it.** Whoever wants one presses *Snapshot first*, which is beside *Update now*.

### When they are installed

**Nothing is installed by itself before an admin has set a time**, under **Admin > Updates**. The page proposes every day from
3:00 to 5:00, in the time zone of the browser. **Saving it is the switch, for all systems**: from then on they install updates in
that time and start anew. *Switch off* there ends it again. *Update now* works in both cases.

After that, each user can choose a time for all of their own systems under **Settings**, unless the admin has set that nobody can.
What users chose is kept then, and counts again later, also if it was off meanwhile. Only an admin can switch it off.

- **Somebody who works is not interrupted.** These count: Claude Code that works, waits for an answer or does not say how
  it is doing, also without a terminal; a terminal in which something happened in the last 30 minutes, or with another
  program in front; a [web port](#web-ports) that was used in the last 30 minutes; and [the editor](#the-editor) while a tab of it is
  open and for an hour after that, or longer if Claude Code runs in one of its terminals. **What runs in the background of a
  shell, or in a container, is not seen, and ends.**
- **That goes on for at most 7 days.** After that it is done at the last of the times within these days, whatever runs. The
  page says when that is, and in the last 24 hours it also stands above the terminals. Whoever was not told of it a day before,
  for instance because the system was off for a week, has that day first.
- Two systems of a platform are updated at one time, and none begins in the last 20 minutes. If some had no turn, the page
  for admins says how many: choose a longer time then. One that was started in these 20 minutes does not count.
- **What has failed is tried again after 7 days**, or the terminals would end each night for nothing: single packages, which are
  also tried once something new has come; the workspace; an update that failed as a whole; a restart that did not happen; and
  a system that did not come back. **Security updates that come in these 7 days wait too**, except after single packages. The page and
  the list for admins say so, and name the time. *Update now* does not wait, and neither does an update [at a start](#at-a-start) or in an [emergency](#emergencies). A download that failed is tried again the next time.
  Only an update that works, a look that finds nothing left to install, a rebuild, or going back to a snapshot ends these days earlier.
- **If systems do not come back, it stops.** After 3 of one person on a platform nothing more is installed by itself in theirs
  there, until *Update now* has worked in one of them, also if there was nothing left to install. The page for admins names them. After systems of 3 different people, with none
  that came back in between, it stops for everybody on the platform. Look what happened, and then press *Let updates go on*.
  What somebody has asked for themselves never counts, so nobody can stop it for others. If fewer than 3 people have systems
  there, it stops for each of them after 3.

### At a start

**An admin can also have a system that was off updated before anybody gets in**: under **Admin > Updates**, *Update a system that was
off before anybody gets in*. It is off until somebody ticks it, also after an update of this service.

- It is done after each start, also of a system that is new, rebuilt, or went back to a snapshot, unless its last update is less than a
  day old. The page says that it is being updated, and terminals, [the editor](#the-editor), ports and API tokens wait.
- **People wait at most 5 minutes until installing begins.** If it has not begun by then, or fails, they get in as before, and the page
  says that the system is not up to date. All is downloaded again each hour then, so that the next update is short. **Once
  installing has begun, it is finished first**, however long that takes.
- A new or rebuilt system is updated before its repositories are cloned and its script runs. If that fails, it is ready all the same.
  Its owner need not wait to delete it: the page asks first, and with `tcw` it takes `"even_if_updating": true` next to the name.
- Switched off and on within a minute, outside this service, it is not noticed that it was off.

### Emergencies

If something must be closed today, an admin declares an emergency under **Admin > Updates**: a text for people to read, for all systems
or for some, and in how many minutes it begins, from 5 to 1440. **Nothing else ever begins one**, and it does not need a time for updates.

- **Until it begins**, whoever has such a system reads the text and the time on every page. The updates are downloaded meanwhile,
  and whoever presses *Update now* is done. Nobody can put it off.
- **Then nobody gets into these systems before they are updated, and all terminals end, whoever works.** Open tabs of [the editor](#the-editor)
  and of web ports are cut off too. They do not show the text beforehand, only the pages of Triple-C do, so tell whoever works in the editor to save. Up to 8 systems of a platform are
  updated at once, and people get into each one as soon as it is done.
- One that is off is not started. It is updated when somebody starts it, before anybody gets in, however long that takes.
- **One that fails or does not answer stays closed**, and is tried again after 10 minutes, and then each hour, also if it has just
  failed at a start. Whoever starts it anew or presses *Update now* need not wait for that. The page for admins says why. *Let people in* there opens a single system as it is, for this emergency only, and is in the activity log.
- **One where somebody has set that some packages stay as they are** (`apt-mark hold`), while others are kept back, is not done:
  they may be waiting for each other. Nothing fails then, so its page and the page for admins say that this is the reason. Let people
  in, so that whoever has set it can undo it.
- **One that is half way back to a snapshot**, because going back was cut off, is never updated, and keeps the emergency open. Both pages say so.
  Do what is said under [A system between two moments](#a-system-between-two-moments), or delete it, or end the emergency.
- It ends by itself once every system has asked Ubuntu for updates since it was declared, or up to 5 minutes before, and has
  installed all. While a system that it concerns is being made, rebuilt or taken back to a snapshot, it goes on, and what was done
  before does not count for the new disk. That it has ended is in the activity log. Or an admin ends it, and then all are open again. What is being installed is finished first.
- Systems that were made or rebuilt meanwhile are concerned too, if it is for all. Those of blocked people, those that somebody
  enrolled by hand, and those [at AWS](#systems-at-aws) are not.

**It closes the way through this service, and nothing in the machine.** What runs there goes on until it is updated.

With `tcw`, from [above](#block-a-user), for all systems; `"systems"` can also be a list of IDs:

```sh
tcw -X POST "$TCW_URL/api/admin/emergencies" -H 'content-type: application/json' \
  -d '{"reason": "A hole in the kernel is being used", "systems": null, "notice_minutes": 15}'
tcw "$TCW_URL/api/admin/emergencies"
```

### If an update does not end

It ends by itself, whatever the system says: after 4 hours, or after 7 if it was switched off and on meanwhile. Only a backup
or something else at Proxmox that holds the VM can make it longer, by 12 hours at most. A system that gives no sign for 10 minutes, or is
still installing after 90, is switched off and on once at Proxmox. Then it repairs itself and goes on. If that does not
help either, it is switched off and stays off: its owner can start it again, or [rebuild](#rebuild-a-system) it. If its VM
is no longer in Proxmox, the update ends at once, and the system can be deleted.

An admin need not wait. *Stop* and *Delete* under **Admin > All systems** ask first and then go through, and so does
[blocking its owner](#block-a-user), **which asks nothing**. That is also so of the first updates of a new or rebuilt system; its
repositories are not cloned then and its script does not run. Its settings say so, and once it runs, *Run set-up again* there does it. What is being installed is cut off then. Mostly the system repairs
itself when it starts. If it does not start, only a rebuild helps, which keeps its files. With `tcw`, a stop says that you
know:

```sh
tcw -X POST "$TCW_URL/api/admin/systems/$TCW_SYSTEM/stop" -H 'content-type: application/json' \
  -d '{"even_if_updating": true}'
```

### What admins see

Numbers, the versions of Ubuntu, the kernel, Docker and Claude Code, and whether somebody works. **Not what else is
installed, and no names of terminals.** An admin can update a system too. If somebody works in it, that is said first, and
takes a second yes.

**All of it is as the system reports it.** Whoever has a system is root in it and can make it say anything. So this
protects people from holes and from forgetting, and is no proof against somebody who does not want it.

"Not known" is not "up to date": the system was never asked, or what it has heard of Ubuntu's packages is too old.

With `tcw`, from [above](#block-a-user):

```sh
tcw "$TCW_URL/api/admin/updates"
tcw -X POST "$TCW_URL/api/admin/systems/$TCW_SYSTEM/update" -H 'content-type: application/json' \
  -d '{"even_if_in_use": false}'
```

## Snapshots

A snapshot keeps a system as it is at one moment, both of its disks, and its owner can go back to it: before an update,
or before an agent tries something bold. It takes seconds, and the system runs on.

**After an update from a version without snapshots**, run this once on a node of each Proxmox cluster, with the name of
the role that the service's token has on the pool:

```bash
pveum role modify TripleCVMs --append 1 --privs "VM.Snapshot"
```

Until then nobody can take one, and **Admin > Platforms > Check** says so in a warning. Everything else works without it.

### Take one, and go back

The page has them with each system, under *Snapshots*. Only the owner can take one and go back to it. An admin sees how
many there are and since when, without their names, and can delete them. There are at most
[`max_snapshots`](#what-each-user-may-have) for each system.

- **A snapshot is no backup.** It is on the same storage as the system. If that breaks, or the system is deleted, all of
  its snapshots are gone too.
- It is as if the plug had been pulled at that moment, after files were saved. File systems and databases can cope with
  that. **If in doubt, stop the system first**, take the snapshot, and start it again.
- What is in the memory is never kept: programs that run, and terminals.
- **Going back loses everything since then**, on both disks, for good, and ends all terminals. To save something, copy it
  away first. Single files cannot be fetched from a snapshot.
- The snapshot stays, so one can go back to it again. Only the newest one can be gone back to: for an older one,
  delete the newer ones first.
- While there is a snapshot, the system [cannot be rebuilt](#rebuild-a-system). Delete it when it is no longer needed: it
  also takes up more room every day.

| | After going back |
|---|---|
| Files, installed packages, containers and volumes of Docker | of then |
| **Security updates** | of then. They are installed again at the next [time for updates](#updates-of-systems), or at once with *Update now* |
| Claude's own sign-in | of then. If it has ended meanwhile, Claude asks for it again |
| Passwords and tokens in files | of then: **what was deleted from a file since is there again** |
| Chosen secrets, variables, access to git | of now: each new terminal gets them, and they are on no disk |
| [Notes](#shared-memory), ports, limits, address | of now |
| The clock | of now |

A secret that must not come back has to be revoked where it was made, and the snapshots that have it be deleted.

**After a break-in**: [disconnect](#rebuild-a-system) the system, go back to a snapshot from before it, delete all
snapshots, and rebuild. The files are then those from before, and a system that was disconnected stays shut out until it is
rebuilt. Revoke all secrets that were on it.

### Room and storage

- ZFS, LVM-thin, Ceph RBD, and a directory with qcow2 can take them. With a directory, the system may stand still for
  a while and lose its connection, which comes back by itself.
- **A directory with *Snapshots as Volume-Chain* is not supported.** Leave that off for the storage of systems. Snapshots
  are other files then, and what is said here of qcow2 does not hold. If going back is cut off, a disk can be missing.
- **A system can need up to `1 + max_snapshots` times its disks**: with 2 snapshots three times. A snapshot is almost empty at
  first, and grows with everything that is changed or deleted since. Nobody can say how much one has.
- None is taken if less than 10% of a storage is free. That does not keep the ones that are there from filling it, and **a
  full storage stops the systems of everybody**. So watch it, and lower `max_snapshots` if need be: 0 allows no new
  ones, and those that are there stay.
- On ZFS without *Thin provision* each snapshot needs as much free room as the disk has content, or it is refused.
- **Leave the disks of systems out of `sanoid`, `zfs-auto-snapshot` and the like.** Proxmox does not know those
  snapshots. ZFS then refuses to go back, and only once the system was switched off; it is started again.
- One that somebody takes in Proxmox belongs to nobody here. The service never deletes it, and while it is there the
  system cannot be rebuilt, nor be taken back to an older one.
- **No script on the node may remove locks by itself** (`qm unlock`). The service tells by the lock whether a disk was
  touched. Without it, a system could be started whose disks are of two different moments.
- [Backups](#backups) of the VMs are needed as before.

### A system between two moments

If the node dies while Proxmox takes a system back, or somebody ends that task, one disk may be of then and the other of
now. Such a system is never started: that could destroy its files. It shows as failed, with "Going back was cut off".
**Admin > All systems** has the VMID and the lock. In this order:

1. **Look whether a task of this VM is still running**, at the VM under *Task History* and in the list of the node's
   tasks: also a backup or a replication, whoever began it. If one is, wait for it. The service sees only its own tasks,
   so it cannot tell.
2. If none runs and the VM has the lock `rollback`, unlock it on the node:

   ```sh
   qm unlock VMID
   ```

   **From now on nobody may start the VM in Proxmox**, until the owner has gone back in the next step. The service does
   not start it, but without the lock nothing in Proxmox keeps an administrator from it.

3. **The owner goes back to the snapshot once more.** That takes back both disks, whatever they are now. Then the owner starts
   the system. If this ends badly too, the reason is in the log of the service and in that of the task.

**On LVM-thin** Proxmox removes a disk and makes it anew from the snapshot. If it was cut off in between, the disk is
missing, and going back fails with `lvremove … error`. See which of the two is missing (`qm config VMID`, `lvs`), make it as
Proxmox would have, and do the three steps again. NAME is that of the snapshot in `qm listsnapshot VMID`:

```sh
lvcreate -kn -n VOLUME -s VG/snap_VOLUME_NAME
```

If nobody can go back, the owner can only delete the system. **There is one last way**, for an admin who has looked at
both disks and seen that they are of the same moment, both of then or both of now. While nothing is being done with the
system, and with its id from `/api/admin/systems`:

```sh
docker compose exec -T db psql -U tcw -d tcw <<'SQL'
UPDATE machines SET restore_unfinished = false
WHERE system_id = '00000000-0000-0000-0000-000000000000';
SQL
```

Then the owner starts it. **This is wrong, and can destroy files at the next start,**

- if one disk is of then and the other of now,
- if it is only believed that nothing was touched, or
- if the VM is still locked.

## Copies from the desktop app

The desktop app can copy the conversations of a project, with Claude's memory, plans and own skills, agents and commands, into a
system ("Copy to Triple-C Web"). The project on the computer stays as it is. The owner of the system gets a line on its page, which
is good once and for 10 minutes, and pastes it into the app. With what the app gets for that it reaches this one copy and nothing
else, until it is done: 24 hours after its last use, and 7 days at most.

The app sends pieces of up to 512 KiB. The service checks each and passes it on into the system, where a program unpacks them and puts
everything into its place. **The service keeps nothing of it**: neither on its disk nor in its database, where there are only numbers.
**Nothing in the system is overwritten.** The program comes with each call from the service. Nothing has to be installed in the system,
which only needs the Python that every workspace image has.

**The files of the project** come too, with the history of Git. Somebody chooses folders in the app, and they are put
into `/workspace` of the system. What is different then is under [Files of the project](#files-of-the-project).

**What is copied can run something in the system.** Skills, agents and commands can bring programs, commands and hooks, set up MCP
servers, or allow Claude to use tools without asking. Claude in the system uses them as if they had been written there, with
all that the system can reach. So whoever has the line can put something there that runs later: **paste it into your own app
only, and give it to nobody**. The list of what came says of each skill, agent and command what it was seen to bring. That is no
guarantee: somebody who hides something can do so. Conversations, notes and plans run nothing, but Claude reads them.

### On the page

1. **"Copy a project here…"** at a system that is running opens a dialog with one line: address and code. *Copy the line*, and paste it into the
   app, under "Copy to Triple-C Web" in the menu of the project. **The line is shown once.** It is taken out of the page when the dialog
   is closed, the page is left, or somebody signs out. The code itself stays good for its 10 minutes: *Withdraw the code*, at the
   system, ends it before.
2. As soon as the app has signed in, the dialog and the system say how it goes on. The dialog can be closed. The page says how much has
   come. The app sends it packed, and only knows before packing how much there is in all, so there is no percentage.
3. **"Show what came"** lists all of it. At the top is what **can run something**, with what each brings. Then come the
   conversations, with title, folder and time of the last message, notes and instructions, what was left as it was here and why, and what is not in its
   place. If there were notes for the folder already, those that came are beside them, and the list says where.
4. **"Continue"** at a conversation goes on with it in a new terminal, as under "Continue a conversation". One that belongs to a
   scheduled task or a program has no such button. What it says about files refers to the folders on the computer. They are only
   here if they were copied too.

| At the system | What can be done |
|---|---|
| A code waits for the desktop app | *Withdraw the code* |
| A project is being copied here | *Cancel the copy* removes what has come |
| A copy has stopped half way (the app was not here for 3 minutes) | Go on in the app until the time that is said, or cancel it |
| The copy cannot go on | It says why. The app can try it again, or cancel it |
| The project is being put into its place | Wait: it is too late to cancel |
| The copy could not be put into its place | *Try again*, or *Take back* what is in its place already |
| A project was copied here | *Show what came*, *Take back*, *Hide* |
| A copy was cancelled, has ended or was taken back | *Hide* |

**"Hide"** takes a copy that is over out of the list of systems, in this browser. It is still under "Earlier copies" in the settings of the
system, with *Show what came* and *Take back*. One that begins to do something again, or needs somebody, is shown again.

**"Take back"** removes what came and nobody has changed since, for 30 days. A conversation that was continued here stays, and so does
what was here before. **One that is open in Claude, but in which nothing was written since the copy, is removed too**: close it first, or write
something in it if it is to stay.

**If the app says that it got no answer to a code**, the code may have been used all the same, and there is a copy that has not begun. It
is in the way of another one for 24 hours. "Copy a project here…" says so then, and has *Cancel it and get a new code*.

The page asks the service about copies when it is opened and when somebody comes back to it, and goes on only while one is under
way: every few seconds, less often if nothing happens, and never while nobody sees the page. Such a look does not count as use of the session.

If somebody opens the line in a browser instead, they get a page that says where it belongs. The code is behind a `#`, so the browser
does not send it, and that page removes it from the address at once. It may still be in the history of that browser, but it is good only once and
for 10 minutes.

### Files of the project

An app from before this has no step for them, and copies the rest as ever. **To switch it off**, set `TCW_COPY_FILES=false` in `.env`, and
run `docker compose up -d`. A `compose.yml` from before this needs the line for it from `compose.example.yml`. The app says then that this service
cannot take files, and offers to copy the rest. A copy with files that has begun is brought to its end all the same.

- **A folder that is there already stays as it is.** The one from the computer is put beside it, as `NAME-desktop`, after a question in the
  app. Nothing is merged. A single file whose name is taken is not copied.
- **Each folder gets its place as a whole**, or not at all. Before that, Git in the system checks each repository, and compares it with what the app has
  seen. If the two are not the same, the folder is put beside its place, and the list says what differs.
- **Nothing that a repository brings is run for that**: no hooks, no filters, no settings of it. Hooks do not come, nor do sign-ins and the
  addresses of remotes that have a password in them.
- **What can run something** when a program opens the folder (`.envrc`, `.mcp.json`, settings of Claude Code, tasks of VS Code, …) is only copied after a yes in
  the app, and is at the top of *Show what came*.
- **The app looks for keys, and does not tick what it finds.** That is a help and no promise. In the history of Git it only looks at the names of files.
- **It can take long.** Git checks everything, and nobody knows before how long that takes. The page counts the steps. If it says that nothing has
  happened for about an hour, restart the system: what has come is kept, and it goes on by itself. The page only knows of that hour while it is
  open.
- **"Take back" removes a folder only if nothing in it was changed, added or removed**, and no program works in it. Otherwise it stays, and the
  page says why. As long as something has stayed that could go, there is *Take back once more*.

### What one copy can have

| | At most |
|---|---|
| Files | 200,000 |
| All files together, before they are packed | 64 GiB |
| A file | 8 GiB |
| Pieces under way | one for each user, and four for everybody |
| Requests of one copy | 2400 a minute: that is 20 MiB a second. An older app goes on at 5 MiB a second |
| Copies into one system | one at a time |

The system needs room for all files and 10 % more, for one packed bundle (256 MiB), for 4 KiB for each file, and 256 MiB that stay free.
Whoever sends too much at once is refused, and told when to try again. Pieces are in the memory that the service has for
[bodies of requests](#terminals), so copies need no higher `mem_limit`.

### If something gets in the way

What has come stays in the system, and the app goes on from there after each break, also after days.

| | What happens |
|---|---|
| The service restarts, or the connection breaks | The app sends the piece again that was under way. What the system was unpacking or placing goes on there |
| The system is off, or its connection is lost | The app is told so. Nothing is lost, and it goes on when the system is back |
| [Updates](#updates-of-systems) are installed, or nobody gets in because of an emergency | The same. If the system restarts while it unpacks or places, that is begun again, three times at most; after that the app says so, and can ask for it once more |
| [Rebuild](#rebuild-a-system) | The same: the home folder is kept |
| Going back to a [snapshot](#snapshots) | The system has what it had then. The app sends what is missing, or begins again |
| The disk of the system is full | It is said, and the same can be tried again when there is room: by the app, and once placing has begun also by the owner |
| The system is disconnected, or its owner is blocked or their sessions are ended | The copy ends for good. What came is removed when the system is connected again |
| The system is deleted | The copy ends with it |

A copy can be cancelled by the app and by the owner until it is being placed. Then what came is removed from the system. **Placing cannot be
stopped**: it comes to its end, also if the copy ends meanwhile. After that the owner can have it taken back for 30 days, which removes
what nobody has changed since. If placing fails, the owner can have it tried again, or have what is already in its place
taken back in the same way, also without the app. A copy that has ended is tried again once an hour by itself. What is left of a copy that was cancelled is removed as soon as the system is
there and lets people in, also if the service was restarted in between.

**Taking back removes only what is certainly of this copy and unchanged.** A conversation, a skill or a memory stays as a whole if anything
in it was changed or added since, and so does all of which it cannot be told any more.

**In one case the service takes a copy back by itself:** when the next copy into the system begins, and an earlier one is there that
stopped half way with a failure, but that the service does not know to be under way. That is so after an older [backup](#backups) of the
database was put back, or if the system belonged to another service before. Nobody could ask for it then, and only one copy at a
time can be open in a system. If the database still has that copy, its owner sees on the page what becomes of it. If it cannot be
taken back, the app is told why (`other_copy_failed`), and it is tried again each time that a copy begins. An earlier copy that is all in its place is never
touched, and one that was cut off without a failure is placed to its end.

### What administrators see

In the activity log are, with who and which system: `create_move_code`, `start_move`, `finish_move`, `cancel_move`, `retry_move` (the owner had placing tried again), `take_back_move` (with `"by": "service"`, once for each copy, if [the service did that by itself](#if-something-gets-in-the-way)), and
`ended_moves` when an admin ended them. `place_move` says how many files and bytes there were, and how many things of each kind were
placed, were there already or failed. If unpacking, placing or taking back fails, there is an entry `unpack_move`, `place_move`
or `take_back_move` with the result `failed` and one word for the reason, but only the first time. **Neither the name of the project
nor any name or text of what is copied is in there**, or in the log of the service. The pieces are not recorded one by one.

### What a proxy has to let through

The app uses `/api/move` and everything below it, with `GET`, `POST`, `PUT` and `DELETE`. It is no browser: it sends no cookie and no
`Origin`, but an `Authorization` header, which must reach the service and be in no log. If something in front of the service asks people to
sign in, leave `/api/move` out of it. The page itself asks under `/api/systems/…/moves`, as for everything else, and `/move` is a small
page without a sign-in.

- **Bodies of up to 512 KiB** have to pass, as `PUT /api/move/bundles/…`. nginx takes 1 MiB by itself; a `client_max_body_size` that
  is smaller has to be raised for this path. A piece may take 30 seconds.
- **A web application firewall has to leave the bodies of these alone.** They are packed files, in which its rules find by chance what
  looks like an attack. At AWS, the rule `SizeRestrictions_BODY` of the *Core rule set* refuses every body over 8 KB. Put a rule with
  the action *Allow* for paths that begin with `/api/move/bundles/` before the managed rules, or count that rule and those
  that look into the body for this path only. A limit on requests for each address has to allow 2400 a minute
  for `/api/move`, and more if several people copy from behind one address. If it answers 429, the copy only gets slower; if it
  answers 403, the copy stops after a few tries, and goes on with *Continue* once that is changed.
- **A 401 with `"code": "copy_pass_ended"`** comes only from these routes: the pass or the code that the app sent is good for nothing.
  Whether it is unknown, used up or ended is not said. A 401 without it means that neither arrived as the app sends it.
- What a proxy itself refuses has no code of the service's, so the app can only say that something in between did not let it through.

## Reverse proxy

The service expects a proxy that:

- serves the public URL over **HTTPS** and forwards to `127.0.0.1:8080`;
- passes on **WebSockets**, which carry the terminals and the connections of systems: the `Upgrade`
  and `Connection` headers, over HTTP/1.1 to the service. It leaves `Origin`, `Cookie`,
  `Sec-Fetch-Site` and `Sec-Fetch-Dest` as they are: by all but the cookie the service refuses what a page of
  another host asks for with somebody's session, also if that host is below the same domain. Without the last
  such a page could begin sign-ins, and with a changed one nobody can sign in;
- **passes on `Host`** as the client sent it. nginx does not do so by itself: it sends the address of the
  service instead, so it needs the line `proxy_set_header Host $host;` in each `location`, as below. With
  `TCW_PORTS_DOMAIN` the service tells by it whether a request is for a port. Without it **every name of a port
  leads to the service's own pages, and nothing says that something is wrong**;
- **keeps a WebSocket open for 60 seconds without traffic**, and does not buffer what goes
  through it. Both kinds of connection carry something in both directions at least every 25 seconds, also
  when nobody types. Much longer is no use: a client that is gone without a word would take up a
  connection of the proxy for that long. In HAProxy that is `timeout tunnel`, or without it
  `timeout client` and `timeout server`;
  in nginx `proxy_read_timeout` and `proxy_send_timeout`, which are 60 seconds by default;
- lets every system reach **`/connect`** at the public URL. The systems dial out to it, and nothing
  has to reach them. If you put something in front of the service that asks people to sign in,
  leave this path out of it;
- lets every system reach **`/mcp`** in the same way, for the [shared memory](#shared-memory). No page uses it, and it
  opens only with the credential of a terminal. With a sign-in in front of it terminals still open, but Claude in them has
  no notes. A system that connects to another address than the public one asks there for `/mcp` too;
- lets the desktop app reach **`/api/move`** in the same way, with bodies of up to 512 KiB, if people are to copy projects into their
  systems: see [what a proxy has to let through](#what-a-proxy-has-to-let-through);
- **takes bodies of 4 MB**, for [dictation](#dictation). nginx refuses more than 1 MB with status 413 unless
  `client_max_body_size` says otherwise, which is a recording of about half a minute;
- **limits `/auth/` for each client address.** Anybody can call it. The service has a limit of its
  own, but one for everybody together: 20 requests a second after a burst of 60, and 16 in
  progress; more are answered with status 429. Without a limit for each address, one client can
  use that up and keep others from signing in. Open sessions are not affected;
- passes on `Authorization`, with which systems prove themselves at `/connect`, and does not log it.
  A limit for each address on that path is optional, because the service has two of its own: 30
  failed attempts in 10 minutes for each address, and 10 attempts a minute for each credential. If
  you set one, or a limit on open connections, leave room for all systems behind one address: each
  keeps one connection open, and all reconnect when the service restarts. One address or one system
  cannot use up the service's limit for everybody (20 attempts a second after a burst of 200, and 32
  in progress). Many addresses, or many systems with good credentials, together still can, which
  keeps systems from connecting but not people from signing in.
  Agents send the credential of their terminal in it, at `/mcp`, and programs their [API
  tokens](#api-tokens-for-programs), on all other paths. The proxy
  must not add one of its own, such as for a password that it asks for: the service refuses whatever
  comes with an `Authorization` that is no token of its own;
- **limits how long a client may take to send its request headers**: the service's own limit, 10
  seconds, only sees the proxy's connections. It also closes connections that are idle for that
  long, and has [only so many](#terminals), so the proxy should not keep them open for later requests.
  The examples do not;
- sets **`X-Forwarded-For`**, and is listed in `TCW_TRUSTED_PROXIES`. A proxy on the Docker host
  reaches the container from the gateway of the compose network:
  `docker network inspect triple-c-web_default --format '{{(index .IPAM.Config 0).Gateway}}'`;
- **sets `X-Forwarded-Proto`** to how the client reached it, replacing whatever the client sent
  rather than passing it on. If a listed proxy says `http` and the public URL is `https`, the
  service redirects `GET` and `HEAD` to the public URL and refuses everything else with status 403
  (`/healthz` is answered all the same).

If the proxy is on another machine, see [below](#a-proxy-on-another-machine).

For nginx:

```nginx
limit_req_zone $binary_remote_addr zone=tcw_auth:1m rate=30r/m;

map $http_upgrade $tcw_connection {
    default upgrade;
    ''      close;
}

server {
    listen 443 ssl;
    server_name triple-c.example.com;
    ssl_certificate     /etc/nginx/tls/triple-c.crt;
    ssl_certificate_key /etc/nginx/tls/triple-c.key;
    client_header_timeout 10s;
    client_max_body_size 5m;       # dictation sends up to 4 MB, and nginx allows 1 by itself

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $tcw_connection;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 1h;     # WebSockets
        proxy_send_timeout 1h;
    }

    location /auth/ {
        limit_req zone=tcw_auth burst=20 nodelay;
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

For HAProxy, with the certificate and its key in one file:

```haproxy
defaults
    mode http
    timeout connect 5s
    timeout client 60s
    timeout server 60s
    timeout tunnel 60s         # WebSockets, which carry something every 25 s
    timeout http-request 10s   # receiving the request headers

frontend https
    bind :443 ssl crt /etc/haproxy/certs/triple-c.pem
    stick-table type ipv6 size 100k expire 2m store http_req_rate(1m)
    acl auth path_beg /auth/
    http-request track-sc0 src if auth
    http-request deny deny_status 429 if auth { sc_http_req_rate(0) gt 50 }
    http-request set-header X-Forwarded-Proto https
    option forwardfor
    use_backend triple_c if { hdr(host) -i triple-c.example.com }

backend triple_c
    option http-server-close   # keeps no idle connections to the service
    server web 127.0.0.1:8080
```

The service tells browsers to use only HTTPS for its host name, for a year
(`Strict-Transport-Security`). It does not say so for subdomains.

### A proxy on another machine

In these examples the proxy is `192.0.2.10` and this machine is `192.0.2.20`.

**Between the two machines nothing is encrypted unless you see to it**, and the service believes
whatever comes from the proxy's address. Whoever can read that traffic, or pass for the proxy, has
session cookies and every secret that somebody saves. So choose one of these:

- [TLS with two certificates](#tls-with-two-certificates), one for each side. This is the choice if you
  have no reason for another.
- [WireGuard](#wireguard) between the two machines.
- A network that only these two machines are on.

**You need one of them, or a network of their own for the systems, before anybody but you gets a
system.** Without either, every system is where it can try to listen and to pass for the proxy: whoever
has one is root in it.

In each case let [only the proxy reach the port](#let-only-the-proxy-reach-the-port).

### TLS with two certificates

HAProxy runs beside the service, in the same compose project. It takes TLS on port 8443 and **demands a
certificate that only your proxy has**. The service's own port is no longer published, and only this
HAProxy can say for whom a request is. Each certificate is its own authority: each side knows the other's
and accepts no other. Private keys stay on the machine where they were made.

1. **On this machine**, in `web/`, make the service's certificate:

   ```sh
   cp compose.tls.example.yml compose.tls.yml
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -days 3650 \
       -subj /CN=triple-c-web -addext subjectAltName=DNS:triple-c-web \
       -keyout secrets/tls_service.key -out secrets/tls_service.crt
   cat secrets/tls_service.crt secrets/tls_service.key | install -m 444 /dev/stdin secrets/tls_service
   ```

2. **On the proxy**, as root, make the proxy's:

   ```sh
   install -d -m 700 /etc/triple-c-proxy
   cd /etc/triple-c-proxy
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -days 3650 \
       -subj /CN=triple-c-proxy -keyout proxy.key -out proxy.crt
   cat proxy.crt proxy.key | install -m 400 /dev/stdin proxy.pem
   ```

3. Exchange the two `.crt` files, which are not secret, for example with `scp`:
   `secrets/tls_service.crt` goes to `/etc/triple-c-proxy/service.crt` on the proxy, and `proxy.crt` to
   this machine. **Nobody must have changed them on the way.** This prints the same on both machines:

   ```sh
   openssl x509 -noout -fingerprint -sha256 -in proxy.crt
   ```

   Then, on this machine:

   ```sh
   install -m 444 proxy.crt secrets/tls_proxy_cert
   ```

4. In `.env`, say where the port is published, on this machine's own address and not on `0.0.0.0`, and
   that both files are used from now on, by every `docker compose` command:

   ```sh
   TCW_TLS_BIND_ADDRESS=192.0.2.20
   COMPOSE_FILE=compose.yml:compose.tls.yml
   ```

   **Take out `TCW_BIND_ADDRESS` if it is there.** It publishes the port without TLS, which happens as
   soon as a command is run without `compose.tls.yml`.

   `TCW_TRUSTED_PROXIES` is set in `compose.tls.yml`, to the address of the HAProxy beside the service.
   One in `.env` has no effect.

5. Start it. `docker compose ps` then shows port 8443 at `tls`, and none that is published at `web`:

   ```sh
   docker compose up -d
   docker compose ps
   ```

6. Tell the proxy. **For HAProxy**, this replaces the backend of the example above:

   ```haproxy
   backend triple_c
       option http-server-close
       server web 192.0.2.20:8443 ssl verify required verifyhost triple-c-web ca-file /etc/triple-c-proxy/service.crt crt /etc/triple-c-proxy/proxy.pem
   ```

   **For nginx**, change both `proxy_pass` lines to `proxy_pass https://192.0.2.20:8443;` and add this to
   the `server` block. Without `proxy_ssl_verify` nginx checks nothing:

   ```nginx
   proxy_ssl_certificate         /etc/triple-c-proxy/proxy.pem;
   proxy_ssl_certificate_key     /etc/triple-c-proxy/proxy.pem;
   proxy_ssl_trusted_certificate /etc/triple-c-proxy/service.crt;
   proxy_ssl_verify              on;
   proxy_ssl_name                triple-c-web;
   proxy_ssl_protocols           TLSv1.3;
   ```

   What the proxy says in `X-Forwarded-For` and `X-Forwarded-Proto` is passed on as it is, so it has to
   set both, as the examples do.

7. Check it. On the proxy, the first answers `{"status":"ok"}`. The second, without the certificate, must
   fail with `certificate required`:

   ```sh
   cd /etc/triple-c-proxy
   curl -sS --cacert service.crt --cert proxy.pem --connect-to triple-c-web:8443:192.0.2.20:8443 \
       https://triple-c-web:8443/healthz
   curl -sS --cacert service.crt --connect-to triple-c-web:8443:192.0.2.20:8443 \
       https://triple-c-web:8443/healthz
   ```

**The certificates are good for ten years (`-days 3650`), and nothing renews them. Once one has expired
the site is down**: the proxy answers 502 or 503. nginx names the certificate in its error log; the
HAProxy of the example logs nothing, and neither does `docker compose logs tls`. This says until when
each of them is good, and fails if that is less than 30 days away for any:

```sh
sh tls/check-certificates.sh secrets/tls_service secrets/tls_proxy_cert
```

Nobody remembers that in ten years, so let this machine look every day. As root, make
`/etc/systemd/system/triple-c-web-certificates.service`, with the path of your `web/`:

```ini
[Unit]
Description=The certificates between Triple-C and its proxy are good for 30 more days

[Service]
Type=oneshot
WorkingDirectory=/opt/triple-c/web
ExecStart=/bin/sh tls/check-certificates.sh secrets/tls_service secrets/tls_proxy_cert
```

and `/etc/systemd/system/triple-c-web-certificates.timer`:

```ini
[Unit]
Description=Looks at the certificates of Triple-C every day

[Timer]
OnCalendar=daily
Persistent=true

[Install]
WantedBy=timers.target
```

Then start it:

```sh
systemctl daemon-reload
systemctl enable --now triple-c-web-certificates.timer
systemctl start triple-c-web-certificates.service    # looks now, and fails if one is not good
```

If one is not good any more, `systemctl --failed` lists the service. To be told, have your monitoring
look at that, or give the service an `OnFailure=` that sends you a message.

To renew them, or if a key may be in the wrong hands, repeat the commands of steps 1 to 3 without the
first `cp`, and then load the new files, on this machine and on the proxy (nginx: `systemctl reload
nginx`). In between nobody gets through; terminals go on and are attached again by themselves:

```sh
docker compose restart tls
```

```sh
systemctl reload haproxy
```

### WireGuard

The two machines get a tunnel, and the service's port is published only on its address there. Install
`wireguard-tools` on both. In this example the tunnel's addresses are `198.51.100.1` for the proxy and
`198.51.100.2` for this machine: take two private ones that you do not use yet. On each machine, as root:

```sh
(umask 077; wg genkey > /etc/wireguard/tcw.key)
wg pubkey < /etc/wireguard/tcw.key    # the other machine needs this
```

`/etc/wireguard/tcw.conf` on this machine, with the proxy's public key:

```ini
[Interface]
Address = 198.51.100.2/30
ListenPort = 51820
PostUp = wg set %i private-key /etc/wireguard/tcw.key

[Peer]
PublicKey = <the proxy's public key>
AllowedIPs = 198.51.100.1/32
```

and on the proxy, with this machine's:

```ini
[Interface]
Address = 198.51.100.1/30
PostUp = wg set %i private-key /etc/wireguard/tcw.key

[Peer]
PublicKey = <this machine's public key>
AllowedIPs = 198.51.100.2/32
Endpoint = 192.0.2.20:51820
PersistentKeepalive = 25
```

If this machine has a firewall, let the proxy reach UDP port 51820. Then start it on both, now and after
each restart:

```sh
systemctl enable --now wg-quick@tcw
```

On this machine Docker has to wait for it, or cannot publish the port after a restart. Make
`/etc/systemd/system/docker.service.d/tcw.conf`, and run `systemctl daemon-reload`:

```ini
[Unit]
Wants=wg-quick@tcw.service
After=wg-quick@tcw.service
```

Then go on below, **with the tunnel's addresses** `198.51.100.1` and `198.51.100.2` instead of
`192.0.2.10` and `192.0.2.20`. Do not leave out the rule for the port: without it, others in this
machine's network could reach the tunnel's address through this machine.

### Let only the proxy reach the port

With [TLS](#tls-with-two-certificates), leave out the first step and use port `8443` instead of `8080`
in the second. Nobody gets in without the certificate then, but whoever reaches the port could take up
the connections and so keep the proxy out.

1. In `.env`, publish the port on this machine's own address, not on `0.0.0.0`, and name the proxy:

   ```sh
   TCW_BIND_ADDRESS=192.0.2.20
   TCW_TRUSTED_PROXIES=192.0.2.10/32
   ```

2. Let only the proxy reach the port. **A rule in ufw does not do that.** Docker forwards a
   published port to the container before ufw's rules for incoming traffic are looked at, so the
   port is open to everybody even if ufw denies it. Rules for published ports belong in the chain
   `DOCKER-USER`. A rule typed by hand is gone after a restart, so make it a service,
   `/etc/systemd/system/triple-c-web-firewall.service`:

   ```ini
   [Unit]
   Description=Only the reverse proxy reaches Triple-C
   Before=docker.service

   [Service]
   Type=oneshot
   RemainAfterExit=yes
   # Docker makes this chain if it is not there, and keeps the rules in it.
   ExecStart=-/usr/sbin/iptables -w -N DOCKER-USER
   ExecStart=/usr/sbin/iptables -w -I DOCKER-USER -p tcp ! -s 192.0.2.10 -m conntrack --ctdir ORIGINAL --ctorigdst 192.0.2.20 --ctorigdstport 8080 -j DROP
   ExecStop=/usr/sbin/iptables -w -D DOCKER-USER -p tcp ! -s 192.0.2.10 -m conntrack --ctdir ORIGINAL --ctorigdst 192.0.2.20 --ctorigdstport 8080 -j DROP

   [Install]
   WantedBy=multi-user.target
   RequiredBy=docker.service
   ```

   It runs before Docker, and Docker requires it, so the port is never open without the rule. **If
   the rule cannot be loaded, Docker does not start**, and with it none of this machine's
   containers; `systemctl status triple-c-web-firewall.service` says why. For the same reason,
   stopping or restarting this service also stops or restarts Docker. The rule looks at the address
   and port the client asked for, because Docker has already replaced them with the container's.

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl enable --now triple-c-web-firewall.service
   docker compose up -d
   ```

   If you installed an earlier version of this file, which did not make Docker require it, change
   its `[Install]` section as above and run this. `enable` alone would keep the old links.

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl reenable triple-c-web-firewall.service
   ```

3. Check it, and again after restarting this machine. From the proxy, this answers
   `{"status":"ok"}`; from any other machine it must time out:

   ```sh
   curl -m 5 http://192.0.2.20:8080/healthz
   ```

   With TLS, the commands for that are in step 7 there.

4. In the proxy's configuration, use `192.0.2.20:8080` instead of `127.0.0.1:8080`, or with TLS what is
   in step 6 there.

### Health check

`GET /healthz` answers 200 while the service is up. The image's `HEALTHCHECK` runs
`triple-c-web --health`, which asks it.

## Set up web ports

With [web ports](#web-ports), people open what listens on their systems, such as a dev server, in their
browser. **You need none of this without them.** As long as `TCW_PORTS_DOMAIN` is empty, an installation from
before has nothing to change: not its proxy, its certificate, its `compose.yml` or its `mem_limit`.

### What the name costs

Every page at such an address was made by whatever runs on a system, so take it for hostile. The service keeps
it away from itself and from the ports of others. **What else is below the same registered domain it cannot
protect**, and no setting can. With addresses such as `NAME.triple-c.example.com` that is all of `example.com`:

- **Your other services there get a hostile neighbour.** To a browser, pages below one registered domain are the
  same site. If a service relies on `SameSite` cookies alone, a page at a port can act there as whoever looks at
  it.
- **Cookies that are set for all of `example.com` reach the ports**, such as those of one sign-in for several
  services. The service holds back from the program those that the browser had when the port was opened. **One
  that is set later, or for certain paths only, does go to the program**, until the port is opened again. A
  script in the page can read all that are not `HttpOnly`, at any time.
- **A page can set cookies for all of `example.com`**, also for the other ports of the same person, and so many
  or such large ones that your proxy refuses that browser's requests. Deleting the cookies of the domain helps.
  **It can also sign that person out here**: a browser keeps only so many cookies for one domain, and 700 new ones
  pushed that of the service out of Chromium. They sign in again.
- A password manager may offer passwords for `example.com` there.

**A registered domain for ports alone avoids all four**, such as `triple-c-ports.example`. It is the choice at
work, and wherever other services with a sign-in are below the same domain. The steps are the same, with that
name instead of `triple-c.example.com` in all but `TCW_PUBLIC_URL`.

### Switch it on

In this order: until the last step, nothing changes for anybody.

1. **DNS.** `*.triple-c.example.com` leads to your proxy, as `triple-c.example.com` does. All addresses are one
   level below the name.

2. **A certificate** for `*.triple-c.example.com` *and* `triple-c.example.com`: the first does not cover the
   second. Let's Encrypt gives one with a `*` only [through DNS](https://letsencrypt.org/docs/challenge-types/).
   The names of ports are then in no public log of certificates. With one certificate for both, a browser may
   use one connection for the service and for ports, so that a page with many files can hold up the same
   person's other pages for a moment. Two certificates avoid that.

3. **A rule in the proxy.** It passes on `Host` as it is, and chooses by it, **never by the name in the TLS
   handshake (SNI)**: over one connection come requests for several names. It lets WebSockets and events be
   silent for an hour, as pages of dev servers load anew when they lose them. It holds nothing back, limits
   neither uploads nor `/auth/` there, and **has no cache and no sign-in of its own in front of these names**: a
   cache that ignores `Cache-Control` would give one person's files to others.

   **For HAProxy**, this replaces `frontend https` and `backend triple_c` of the [example above](#reverse-proxy).
   `defaults` stays:

   ```haproxy
   frontend https
       bind :443 ssl crt /etc/haproxy/certs/triple-c.pem
       # Ends what a client leaves that went away without a word.
       option clitcpka
       clitcpka-idle 30s
       clitcpka-intvl 10s
       clitcpka-cnt 3
       stick-table type ipv6 size 100k expire 2m store http_req_rate(1m)
       acl is_port hdr(host),host_only,lower -m reg '^[a-z2-7]{26}\.triple-c\.example\.com$'
       # Programs may have such paths too, and do not count.
       acl auth path_beg /auth/
       http-request track-sc0 src if auth !is_port
       http-request deny deny_status 429 if auth !is_port { sc_http_req_rate(0) gt 50 }
       http-request set-header X-Forwarded-Proto https
       option forwardfor
       use_backend triple_c_ports if is_port
       use_backend triple_c if { hdr(host) -i triple-c.example.com }

   backend triple_c
       option http-server-close   # keeps no idle connections to the service
       server web 127.0.0.1:8080

   backend triple_c_ports
       option http-server-close
       timeout server 1h          # events
       timeout tunnel 1h          # WebSockets
       server web 127.0.0.1:8080
   ```

   All headers of a request or an answer together can have about 15 KiB in HAProxy, unless you change
   `tune.bufsize`. The service allows 32.

   **For nginx**, this is one more `server` beside that of the [example above](#reverse-proxy), whose `map` it
   uses:

   ```nginx
   server {
       listen 443 ssl so_keepalive=30s:10s:3;
       server_name *.triple-c.example.com;
       ssl_certificate     /etc/nginx/tls/triple-c.crt;
       ssl_certificate_key /etc/nginx/tls/triple-c.key;
       client_header_timeout 10s;
       client_max_body_size 0;        # uploads

       location / {
           proxy_pass http://127.0.0.1:8080;
           proxy_http_version 1.1;
           proxy_set_header Host $host;
           proxy_set_header Upgrade $http_upgrade;
           proxy_set_header Connection $tcw_connection;
           proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
           proxy_set_header X-Forwarded-Proto $scheme;
           proxy_read_timeout 1h;     # WebSockets and events
           proxy_send_timeout 1h;
           proxy_buffering off;       # or events wait
           proxy_request_buffering off;
           proxy_buffer_size 32k;     # for the headers of an answer
           proxy_buffers 8 32k;
           # Orders that a program gives to nginx, such as to send a file of this machine.
           proxy_ignore_headers X-Accel-Redirect X-Accel-Expires X-Accel-Limit-Rate X-Accel-Buffering X-Accel-Charset;
       }
   }
   ```

   `so_keepalive` finds a client that went away without a word, such as a laptop that sleeps, after a minute. Its
   WebSockets and events would otherwise keep their places for an hour. It stands in this `server` only and holds
   for the other one too: nginx takes such options once for each address and port.

   The service leaves such orders out of the answers itself, as far as it knows them by their names. If another
   proxy of yours obeys headers in answers, such as `X-Sendfile`, switch that off for these names.

   With [TLS to a proxy on another machine](#tls-with-two-certificates), change `server web` or `proxy_pass` here
   too, and add the lines for nginx to this `server` as well. The HAProxy beside the service needs its new
   configuration and more memory: compare your `compose.tls.yml` with the example, where `mem_limit` of `tls` is
   `960m` now, and run `docker compose up -d --force-recreate tls`.

4. **An exception in the web application firewall**, if you have one: for `*.triple-c.example.com` only, not for
   the service. Dev servers send source code and get SQL every day, which such rules refuse. A limit on requests
   for each address has to allow some hundreds in a few seconds, and 18 at the same time for each person. The firewall
   of the network needs nothing new: ports come over the same way as the service.

5. **More memory.** In your `compose.yml`, set `mem_limit: 2560m` for `web`, if it says less. If it has no
   `mem_limit`, add it. And if you made that file before there were web ports, add this line to `environment`
   there, or the setting never reaches the service:

   ```yaml
         TCW_PORTS_DOMAIN: ${TCW_PORTS_DOMAIN:-}
   ```

6. **The setting.** In `.env`:

   ```sh
   TCW_PORTS_DOMAIN=triple-c.example.com
   ```

   Then run `docker compose up -d`. The service starts again; terminals go on and are attached again by
   themselves.

7. **Check it.** The first name looks like that of a port, and no port has it:

   ```sh
   curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Sec-Fetch-Site: none' \
       https://aaaaaaaaaaaaaaaaaaaaaaaaaa.triple-c.example.com/healthz
   curl -sS https://triple-c.example.com/healthz
   ```

   The first must say `303` and an address that begins with `https://triple-c.example.com/port#`. **If it says
   `200`, the proxy does not pass on `Host`, or the service does not have
   the setting**: names of ports then lead to the service's own pages. 502, 503 or 504 come from the proxy, which
   has no rule for the name or does not reach the service. The second answers `{"status":"ok"}`, as before. A
   health check of your proxy has to use the service's own name or none: at a port's name `/healthz` belongs to
   the program.

   Then try it with a system of yours. In a terminal there, run `python3 -m http.server 3000 --bind 127.0.0.1`,
   and open port 3000 under "Ports" of that system.

Everybody has web ports then. With [the setting](#settings-for-claude-code) `web_ports` you can turn them off for
some, or for all but some.

### What to expect

Measured with a real system behind HAProxy, whose connection to the service was slowed down and delayed by 50 ms:

| | Not slowed | 2 MiB a second | 200 KiB a second |
|---|---|---|---|
| A page with 300 files, 6 MB, from a program on `127.0.0.1` | 0.1 s | 5.8 s | 35 s |
| The same from `::1`, where a program is started for each file | 2.6 s | 8.6 s | 37 s |
| From a key in a terminal to what it shows, in the median | 1 ms | 51 ms | 52 ms |
| The same beside 12 downloads from ports of that system, of which 6 run at a time | 1 ms | 170 to 270 ms | 2.6 s |

So a download over a slow line is felt in the terminals of the same system. Vite listens on `::1` by itself, and
its pages come sooner with `--host 127.0.0.1`.

200 requests that sent all they could and took nothing, 66 of them with a stream, made the service's own memory
grow by 112 MiB. What the kernel holds for their connections comes on top; the container's limit counts both.

- **A page gets status 503** if one of its requests waits for more than 2 minutes, or if there are too many at
  once: how many there can be is under [Terminals](#terminals). A few people together can take all there is for
  ports, and terminals keep theirs.
- After a restart of the service, a page that was open may have to be loaded anew: files that it asks for before
  can get 429 or 503.
- After signing out, "Back" can still show a page that somebody has just left, from the browser's memory. It
  gets nothing new. Closing the tab ends that.

### Switch it off

**For now, and at once:** set `web_ports` to `off` for everybody, and enforce it. Within 10 seconds no address
answers with a program any more, and what is open there ends. The addresses are kept, and work again when you
allow them.

**For good:**

1. Take the rule out of the proxy first, and the DNS name. Without the setting the service does not look at the
   name any more, and would answer with its own pages there. Nobody is signed in at them.
2. Empty `TCW_PORTS_DOMAIN` in `.env`, and run `docker compose up -d`. "Ports" is gone from the pages. What was open
   ends with the restart, and links to it lead nowhere.
3. `mem_limit` can go back to `2g`, unless you have [dictation](#dictation), [this server's own voice](#this-servers-own-voice) or a [voice service](#voice-services).

The service still remembers the addresses. If you set the same name again, they are the same as before; with
another name they are the same below that one, and the old links stay dead. People remove those they do not want
under "Ports" while it is on. To go back to an *older version* of the service, see the end of
[Web ports](#web-ports).

## Private certificate authority

The service checks the provider's certificate against the system's authorities. If yours was
issued by a private one, build an image on top. Make a directory outside this one with the
authority's certificate (PEM, and the file name must end in `.crt`) and this `Dockerfile.ca`:

```Dockerfile
FROM triple-c-web:local
USER root
COPY my-ca.crt /usr/local/share/ca-certificates/my-ca.crt
RUN update-ca-certificates
USER 10001:10001
```

In `compose.yml`, give `web` the line `image: triple-c-web:ca` and remove its `build: .`. Then, in
this directory (`web/`), run all three commands, now and **for every update**:

```sh
docker build -t triple-c-web:local .
docker build -t triple-c-web:ca -f /path/to/dir/Dockerfile.ca /path/to/dir
docker compose up -d
```

Without `build:`, `docker compose up -d --build` builds nothing and says nothing about it: the
service would stay at the old version, without its security fixes.

This covers the provider only. For a database with TLS from a private authority, mount its
certificate and add `?sslmode=verify-full&sslrootcert=/path/to/ca.crt` to the database URL.

## Backups

Back up two things, **and keep them apart**: together they reveal every stored secret.

1. The database:

   ```sh
   (umask 077; docker compose exec -T db pg_dump -U tcw -d tcw -Fc > tcw-$(date +%F).dump)
   ```

   Nobody else can read the file then. [Notes](#shared-memory) are in it in the clear.

2. The master key, `secrets/master_key`, once: it does not change.

**The [notes](#shared-memory) are in the first, in the clear.** Whoever has a backup can read all of them, without the
master key. Notes that were deleted for good stay in the backups from before, so do not keep those longer than you need
them. Notes make a backup larger: 460 MiB of them, with earlier versions, made one of 140 MiB in 10 seconds. Restoring it
took a minute and a half, because the index for the search is made anew.

**The files of systems are in neither.** They are on the disks of the VMs, which Proxmox has to
[back up](#what-is-kept-and-what-is-lost).

To restore, with the same master key, **replace the whole database**. First see that the backup can
be read; this must print a list:

```sh
docker compose exec -T db pg_restore --list < tcw-2030-01-01.dump
```

Then:

```sh
docker compose stop web
docker compose exec -T db dropdb -U tcw tcw
docker compose exec -T db createdb -U tcw tcw
docker compose exec -T db pg_restore -U tcw -d tcw --exit-on-error < tcw-2030-01-01.dump
docker compose start web
```

Do not restore into the existing database with `pg_restore --clean`: it leaves the tables that the
backup does not know, and after that a newer version does not start.

**To go back to an older version**, use a backup from before the update, and instead of the last
line get the older source and run `docker compose up -d --build`. The older image alone is not enough:
it does not start on a database that the newer version has changed. What was saved since the backup is
lost. The newer version can be started on the restored database at any time, and changes it again.

**To go back to the version in which no warning of a platform could be acknowledged**, no backup is needed, as long as no later version has
changed the database. Stop the service (`docker compose stop web`), and in the database run
`DROP TABLE known_warnings; DELETE FROM _sqlx_migrations WHERE description = 'known warnings';`.
Then get the older source and run `docker compose up -d --build`. All of them are plain warnings again, and nothing else is lost.

**To go back to the version from before voice calls**, no backup is needed, as long as no later version has changed the database, or what it
changed is taken back: first acknowledged warnings, as above.
Stop the service (`docker compose stop web`), and in the database run
`ALTER TABLE voice_rules DROP COLUMN calls; DELETE FROM _sqlx_migrations WHERE description = 'voice calls';`.
Then get the older source and run `docker compose up -d --build`. Who may call is lost, and nothing else.

**To go back to the version whose copies from the desktop app could not bring the files of a project**, no backup is needed, as
long as no later version has changed the database, or what it changed is taken back: first acknowledged warnings and voice calls, as above.
**First finish, cancel or take back every copy that brings files**, with
its system running, and wait until its page says that this is done: the older
version cannot go on with one or take it back, and what it left in a system stays there, in `/workspace/.triple-c-moves`, and can be as
large as the project. So set `TCW_COPY_FILES=false` before that, and no new one begins. Then stop
the service (`docker compose stop web`), and in the database run
`ALTER TABLE moves DROP COLUMN format, DROP COLUMN plan_largest, DROP COLUMN ahead_from, DROP COLUMN ahead_to, DROP COLUMN steps, DROP COLUMN steps_seen, DROP COLUMN starts; DELETE FROM _sqlx_migrations WHERE description = 'move files';`.
Then get the older source and run `docker compose up -d --build`. Copies without files that are under way go on.

**To go back to the version from before SSH keys**, no backup is needed, as long as no later version has changed the
database, or what it changed is taken back: first acknowledged warnings, voice calls and what copies of files need, as above. Stop the service (`docker compose stop web`), and in the database run
`DELETE FROM secrets WHERE kind = 'ssh_key'; ALTER TABLE system_secrets DROP COLUMN chosen_for; ALTER TABLE secrets DROP CONSTRAINT secrets_kind_check, ADD CONSTRAINT secrets_kind_check CHECK (kind IN ('anthropic_api_key', 'bedrock', 'git', 'env')); DELETE FROM _sqlx_migrations WHERE description = 'ssh keys';`.
Then get the older source and run `docker compose up -d --build`. The SSH keys that were saved are lost, also those that were
made here and are nowhere else. Systems that are running keep them in memory until they are restarted.

**To go back to the version from before [waking the computer of a backend](#waking-the-computer-of-a-backend)**, no backup is
needed, as long as no later version has changed the database, or what it changed is taken back: first acknowledged warnings, voice calls, what copies of files need and SSH keys, as above. Stop the service (`docker compose stop web`), and in the database run
`ALTER TABLE backends DROP COLUMN mac_address; DELETE FROM _sqlx_migrations WHERE description = 'waking';`.
If the [helper](#waking-the-computer-of-a-backend) runs, end it with `docker compose stop wake` and take `compose.wake.yml` out of
`COMPOSE_FILE`. Then get the older source and run `docker compose up -d --build`. The hardware addresses of backends are lost, and
nothing else.

**To go back to the version whose copies from the desktop app had only a code and a pass**, but could not send anything yet, no backup is
needed, as long as no later version has changed the database, or what it changed is taken back: first acknowledged warnings, voice calls, what copies of files need, SSH keys and the hardware
addresses of backends, as above. Cancel or finish all copies first: what they left in a system is else
removed only by the next copy into it. Stop the service (`docker compose stop web`), and in the database run
`ALTER TABLE moves DROP COLUMN plan_files, DROP COLUMN plan_bytes, DROP COLUMN unpacked, DROP COLUMN sent, DROP COLUMN bundle_sha256, DROP COLUMN bundle_size, DROP COLUMN received, DROP COLUMN work, DROP COLUMN tries, DROP COLUMN begun_at, DROP COLUMN failed_at, DROP COLUMN look_at, DROP COLUMN is_placing, DROP COLUMN left_over, DROP COLUMN failure, DROP COLUMN failure_noted, DROP COLUMN placed, DROP COLUMN back; DELETE FROM _sqlx_migrations WHERE description = 'move progress';`.
Then get the older source and run `docker compose up -d --build`.

**To go back to the version from before copies from the desktop app** ("Copy to Triple-C Web"), no backup is needed, as long as
no later version has changed the database, or what it changed is taken back: first acknowledged warnings, voice calls, what copies of files need, SSH keys, the hardware addresses of backends and how far the copies are, as above. Stop the service (`docker compose stop web`), and in the database run
`DROP TABLE moves; DELETE FROM _sqlx_migrations WHERE description = 'moves';`.
Then get the older source and run `docker compose up -d --build`. Copies that were not finished cannot go on, and which there were is
only in the activity log.

**To go back to the version from before systems at AWS**, no backup is needed, as long as no later version has changed the
database, or what it changed is taken back: first acknowledged warnings, voice calls, SSH keys, the hardware addresses of backends and the three of copies from the desktop app, as above. **First delete all systems at AWS**, and look in the AWS console that no machine is left with the tag
`triple-c-installation` of this service: the older version does not show them, and they would run on and cost money. Then stop the
service (`docker compose stop web`), and save this as `before-aws-systems.sql`:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM machines m JOIN platforms p ON p.id = m.platform_id WHERE p.kind = 'aws')
    THEN RAISE EXCEPTION 'delete all systems at AWS first';
    END IF;
END $$;
CREATE OR REPLACE VIEW open_emergencies AS
    SELECT e.id AS emergency_id, s.id AS system_id, e.created_at, e.starts_at, x.let_in_at,
           CASE WHEN NOT (b.is_being_made OR m.restore_unfinished) THEN x.done_at END AS done_at,
           (x.done_at IS NULL OR m.restore_unfinished) AND x.let_in_at IS NULL AS is_to_do,
           b.is_being_made
    FROM emergencies e CROSS JOIN systems s
        JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
        LEFT JOIN emergency_systems x ON x.emergency_id = e.id AND x.system_id = s.id
        CROSS JOIN LATERAL (SELECT EXISTS (
            SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting'
                AND (j.kind IN ('create', 'rebuild') AND NOT j.for_good
                     OR j.kind = 'restore' AND NOT j.data ? 'went_back')) AS is_being_made) b
    WHERE e.ended_at IS NULL AND (e.for_all OR x.system_id IS NOT NULL) AND NOT o.blocked
        AND (b.is_being_made OR m.data_ready AND m.failure IS NULL);
ALTER TABLE machines DROP COLUMN instance_type, DROP COLUMN launch_job;
UPDATE platforms SET enabled = false WHERE kind = 'aws';
DELETE FROM _sqlx_migrations WHERE description = 'aws systems';
COMMIT;
```

Run it with `docker compose exec -T db psql -U tcw -d tcw -v ON_ERROR_STOP=1 < before-aws-systems.sql`, get the older source and run
`docker compose up -d --build`. Platforms at AWS stay, closed.

**To go back to the version from before platforms at AWS**, only a backup from before the update helps, also if there is
none at AWS: that version does not start on the newer database, and there is no way to take the change back. **Here too delete all systems at
AWS first**, and look in the console: a restored database does not know them. The same is
so for every version before it: the ways below begin only once a database is restored that does not have the change. An update from a version
before platforms at AWS brings both changes at once, and then only the backup leads back.

**If you go back by more than one of the ways in this file**, take the newest first: acknowledged warnings, voice calls, what copies of files need, SSH keys, waking the computer of a backend, how far copies from the desktop app are, copies from the desktop app, emergencies, the editor, this server's own voice, Amazon Polly, updates of systems, "only these backends", voice services, reading aloud,
dictation, Bedrock, snapshots, the box, web ports, shared memory. Further back only a backup helps: notifications and what came with them have no way of their own. The numbers of their migrations are not in that order. Each older version starts only
once all that it does not know is taken back. After the last of them, get the older source
and run `docker compose up -d --build`, also where a way does not say so.

**To go back to the version from before [the editor](#the-editor)**, no backup is needed, as long as no later version has
changed the database, or what it changed is taken back: first emergencies, with the steps below. Stop the service (`docker compose stop web`), and in the database run
`DROP TABLE editor_rules; DELETE FROM ports WHERE kind = 'editor'; DROP INDEX ports_one_editor; ALTER TABLE ports DROP COLUMN kind; DELETE FROM _sqlx_migrations WHERE description = 'editor';`.
Then get the older source and run `docker compose up -d --build`. The addresses of editors are lost, and who may not use them.
What was installed for them on systems stays there, in `~/.local/share/triple-c/editor`, and does no harm.

**To go back to the version from before "only these backends"**, no backup is needed, as long as no later version has
changed the database. Stop the service (`docker compose stop web`), and in the database run
`DROP TABLE backend_rule_backends, backend_rules; DELETE FROM api_tokens WHERE areas @> '[{"area": "backend_rules"}]'; DELETE FROM _sqlx_migrations WHERE description = 'backend rules';`.
Then get the older source and run `docker compose up -d --build`. All rules are lost, and so are API tokens with the area
`backend_rules`, which that version does not know. **From then on everybody can use again whatever is there for them**, also
a login of their own.

**To go back to the version from before Bedrock**, no backup is needed, as long as no later version has changed the
database, or what it changed is taken back: first emergencies, with the steps below, then [the editor](#the-editor), [this server's own voice](#this-servers-own-voice) and [Amazon Polly](#amazon-polly), then updates of systems, with the steps below, and then as above for "only these backends" and for [voice services, reading aloud](#reading-aloud) and [dictation](#dictation). Backends on Amazon Bedrock are lost with their keys, and systems that had one say that it is gone. Stop the
service (`docker compose stop web`), and save this as `before-bedrock.sql`:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM _sqlx_migrations WHERE version IN (23, 30))
    THEN RAISE EXCEPTION 'take back that of updates first, with before-updates.sql';
    END IF;
END $$;
DELETE FROM terminal_credentials WHERE backend_id IS NOT NULL;
ALTER TABLE terminal_credentials DROP CONSTRAINT terminal_credentials_one_each;
ALTER TABLE terminal_credentials DROP COLUMN backend_id;
ALTER TABLE terminal_credentials ADD CONSTRAINT terminal_credentials_one_each UNIQUE (system_id, terminal);
DELETE FROM backends WHERE kind = 'bedrock';
ALTER TABLE backends DROP CONSTRAINT backends_bedrock, DROP COLUMN region, DROP COLUMN role_arn;
ALTER TABLE backends DROP CONSTRAINT backends_kind_check;
ALTER TABLE backends ADD CONSTRAINT backends_kind_check CHECK (kind IN ('ollama_cloud', 'ollama', 'compatible'));
DELETE FROM _sqlx_migrations WHERE version = 22;
COMMIT;
```

```sh
docker compose exec -T db psql -v ON_ERROR_STOP=1 -U tcw -d tcw < before-bedrock.sql
```

Then get the older source and run `docker compose up -d --build`.

**To go back to the version from before snapshots**, no backup is needed, as long as no later version has
changed the database, or what it changed is taken back. If emergencies, [the editor](#the-editor), [this server's own voice](#this-servers-own-voice), [Amazon Polly](#amazon-polly), updates of systems, "only these backends", [voice services, reading aloud](#reading-aloud), [dictation](#dictation) or Bedrock are there, do the steps for them
first, in this order, up to the start of the version from before Bedrock. Then delete all
snapshots on the page, and wait until that is done: the older version cannot, and does not rebuild systems that have some. Then stop the service (`docker compose stop web`), and
save this as `before-snapshots.sql`:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM _sqlx_migrations WHERE version IN (22, 23, 30))
    THEN RAISE EXCEPTION 'first before-updates.sql and then before-bedrock.sql, if they are there';
    END IF;
    IF EXISTS (SELECT FROM snapshots)
        OR EXISTS (SELECT FROM machines WHERE restore_unfinished)
        OR EXISTS (SELECT FROM jobs WHERE state = 'waiting'
                   AND kind IN ('snapshot', 'restore', 'drop_snapshot'))
    THEN RAISE EXCEPTION 'there are still snapshots, or work on them: finish that first';
    END IF;
END $$;
DELETE FROM jobs WHERE kind IN ('snapshot', 'restore', 'drop_snapshot');
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup'));
ALTER TABLE machines DROP COLUMN restore_unfinished, DROP COLUMN seen_lock;
ALTER TABLE limits DROP COLUMN max_snapshots;
ALTER TABLE group_limits DROP COLUMN max_snapshots;
DROP TABLE snapshots;
DELETE FROM _sqlx_migrations WHERE version = 21;
COMMIT;
```

```sh
docker compose exec -T db psql -v ON_ERROR_STOP=1 -U tcw -d tcw < before-snapshots.sql
```

If a snapshot, a system that did not come back whole, or unfinished work is there, it says so and changes
nothing. After it, get the older source and run `docker compose up -d --build`. The right `VM.Snapshot` may
stay. How many snapshots were allowed is forgotten.

**To go back to the version from before [emergencies](#emergencies)** and updates at a start, no backup is needed either, as
long as no later version has changed the database. If you want to go back further, do this first. Wait until no system is being
updated, made or rebuilt, stop the service, and save this as `before-emergencies.sql`:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM jobs WHERE state = 'waiting' AND kind IN ('update', 'create', 'rebuild'))
    THEN RAISE EXCEPTION 'a system is being updated, made or rebuilt: wait until that is finished';
    END IF;
END $$;
DROP VIEW open_emergencies;
DROP TABLE emergency_systems, emergencies;
ALTER TABLE system_updates DROP COLUMN waits_since, DROP COLUMN paused_by, DROP COLUMN paused_at;
ALTER TABLE update_windows ALTER COLUMN at_start SET DEFAULT true;
DELETE FROM _sqlx_migrations WHERE version = 30;
COMMIT;
```

```sh
docker compose exec -T db psql -v ON_ERROR_STOP=1 -U tcw -d tcw < before-emergencies.sql
```

After it, get the older source and run `docker compose up -d --build`. People get into all systems then, also into those that
were not done with an emergency. The time for updates stays.

**To go back to the version from before updates of systems**, no backup is needed either, as long as no later
version has changed the database, or what it changed is taken back with the steps above. If [the editor](#the-editor),
[this server's own voice](#this-servers-own-voice) or [Amazon Polly](#amazon-polly) is there, take that back after emergencies and before this. If you want to go back further, do this before the rest. Wait until no system is being updated, stop the service, and save this as `before-updates.sql`:

```sql
BEGIN;
DO $$ BEGIN
    IF EXISTS (SELECT FROM _sqlx_migrations WHERE version = 30)
    THEN RAISE EXCEPTION 'first before-emergencies.sql';
    END IF;
    IF EXISTS (SELECT FROM jobs WHERE state = 'waiting' AND kind = 'update')
    THEN RAISE EXCEPTION 'a system is being updated: wait until that is finished';
    END IF;
END $$;
DELETE FROM jobs WHERE kind = 'update';
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot'));
ALTER TABLE platforms DROP COLUMN updates_stopped_at, DROP COLUMN updates_came_back_at;
ALTER TABLE machines DROP COLUMN template_vmid;
DROP TABLE system_updates, update_windows;
DELETE FROM _sqlx_migrations WHERE version = 23;
COMMIT;
```

```sh
docker compose exec -T db psql -v ON_ERROR_STOP=1 -U tcw -d tcw < before-updates.sql
```

After it, get the older source and run `docker compose up -d --build`. The windows that people have chosen are
forgotten. What was installed in the systems stays.

### If an update has left the service off

This concerns only servers where [`triple-c-web-updater`](updater/) installs the updates. It tries each
version on a copy first, and goes back by itself if the new one is not well. Rarely it cannot: the new version
has changed the database already, **and** the backup that it made right before is damaged. Then it leaves the
service off and waits for a person, because each way out can lose something. The page cannot say so, since it
is off. The systems go on running meanwhile.

On the server, as root, this says what happened, and which backups can be read:

```sh
triple-c-web-updater
journalctl -u triple-c-web-updater -n 60    # the same, as the timer has said it
```

Choose one of these:

1. **Try the new version once more**, with the database as it is. Nothing is lost, and nobody gets in before it
   is well. If it is not, the service is off again and the other ways are still there. Look first at why it was not
   well: the message has the command that shows its last lines.

   ```sh
   triple-c-web-updater go-on
   ```

2. **Go back with an older backup.** All that people have saved in the service since then is lost. Afterwards
   look at the systems, as after every restore: see below. Take a name from the message:

   ```sh
   triple-c-web-updater restore 20300101T020000Z-1.2.0.dump
   ```

3. **Restore the whole server** from a backup of your own. Everything on it since then is lost.

If neither helps, save `/var/backups/triple-c-web`, `/var/lib/triple-c-web-updater` and the database's volume
before you try anything else.

**If it says "THE SERVICE IS NOT WELL"**, the update has ended, and what runs does not answer as it should.
The updater does nothing more. `docker compose logs --tail 100 web` in the service's directory says why.

**Never run a second service on a copy of the database**, such as to try out a backup while the first
one runs. Both would believe that the same VMs are theirs: each starts, stops and deletes them, and both
give the same VMIDs and addresses to new ones. To look into a backup, restore it into a database without
a service, or run the service where it can reach **neither Proxmox nor AWS**. AWS it reaches from every place with
internet, and the key is in the backup: it would start, stop and end the same machines there.

**After restoring an older backup, look at the systems.** The database is as it was, and Proxmox and AWS are not:

- **Systems made since the backup are missing**, and their VMs are still there. They run on, but nobody
  can use them. `/api/platforms` shows them as `unknown_guests`, with `"marked": true`. The service never
  removes them, and gives their VMIDs to nobody. **Their addresses it may give out again**, so shut them
  down first, before anybody creates a system. Look in Proxmox whether there is anything on them that
  somebody needs, and then remove them there.
- **Systems deleted since the backup are back in the list**, without a VM. Their owners delete them
  again.
- **Systems rebuilt since the backup** cannot connect, and their VMs have another system disk than the
  database says. The service changes nothing on a VM with disks that it does not know, so their files
  have to be saved in Proxmox, from the disk `scsi1`.
- **Snapshots taken since the backup** are in Proxmox and not on the page. The service leaves them alone, and
  while they are there the system cannot be rebuilt, nor go back to an older one. Remove them in Proxmox. Those deleted
  since are on the page again, and go from there with the next thing that is done with them.
- **Systems that went back to a snapshot since the backup** are as they are in Proxmox. One that was
  [between two moments](#a-system-between-two-moments) at the time of the backup is taken for that still: go back again.
  One that has been so only since then the database **does not know** about. So look in Proxmox for VMs with the
  lock `rollback`. Before you unlock one, set the mark that keeps it from being started, with the command from there
  and `restore_unfinished = true`.
- **Systems at AWS that were made since the backup** are missing too. Their machines run on **and cost money**. The page for platforms shows them as
  machines that no system has; the service never ends them. Look whether somebody needs what is on them, and end them in the AWS console.
- **A system at AWS that was being made at the time of the backup** goes on being made. If its machine has enrolled since, the restored database does not know
  it, and **going back ends that machine, with all that was done on it since**. If it may be in use, stop the service, and save its files first.
- Blocks, limits, secrets and platforms are as they were then. Set again what has changed.
- Devices for [notifications](#an-app-and-notifications) that were removed since the backup are back. Most of
  those browsers have given up their address, and the push service refuses it. To be sure, run
  `DELETE FROM devices;` in the database before you start the service: then everybody turns them on again.
- **Notes are as they were then**: deleted ones are back, also those that were deleted for good, and what was written since is
  gone. Open Claude terminals that are newer than the backup have no notes: open them anew.
- **API tokens revoked since the backup work again**, until they end or their maker's last sign-in is too
  long ago. Revoke them once more.

**A lost master key loses every stored secret.** A database without its key cannot be used with a
new one; you would have to start with an empty database.

## Development

The service is in `server/`. Its tests need a PostgreSQL server and fail without one:

```sh
docker run -d --name tcw-test-pg -e POSTGRES_PASSWORD=tcw -p 127.0.0.1:5432:5432 postgres:18-alpine
export TCW_TEST_DATABASE_URL=postgres://postgres:tcw@127.0.0.1:5432/postgres
cd server
cargo test --locked
```

`cargo test --locked -- --include-ignored` also runs three tests with the real things, which they
start in containers and remove again. They need Docker on Linux, about 3.5 GB of free memory and
some minutes:

- `live_authentik` signs in through a real Authentik.
- `live_connector` uses a terminal through HAProxy, set up as above, the connector and the workspace
  image, and cuts and restarts everything in between. A second test opens ports the same way: files, events
  and WebSockets. It needs that image, and builds the connector.
- `live_tls` tries certificates and forged addresses at the HAProxy of `compose.tls.example.yml`, also
  through the examples for HAProxy and nginx above, and opens a port through both.

They run on Docker's default bridge, where every other container can reach them. To keep them apart, run
the tests in a container on a network of its own, and name that network in `TCW_TEST_NETWORK`.

A fourth, `live_proxmox`, makes VMs on a real Proxmox. It does nothing unless it is told which: the top
of `server/tests/live_proxmox.rs` says how, and which rules it keeps. A fifth, `live_ec2`, makes one machine at the real AWS, which costs
some cents, and ends it again. It too does nothing unless it is told where: see the top of `server/tests/live_ec2.rs`.

`e2e/tests/sign_in.rs` finishes a real `bao login` in a container of the workspace image, and calls the
listener of Claude Code. It is run by hand: the top of the file says how.

`e2e/reports/run.sh` tries with the real Claude Code, in a container and without an account, whether the
service is told right how it is doing. It is run by hand: when a script in `server/src/reports/` changes, and
for a new version of Claude Code.

`e2e/writing/run.sh` does the same for the box under a terminal: messages and pictures of many kinds have to arrive as they
were written, and no question may get what was meant for the prompt. It also has Claude called as the button **Call** does, where somebody
types at the same time, too. Run it when `server/src/message/say.sh` changes,
and for each new version of Claude Code. It takes about 12 minutes.

`e2e/memory/service.sh` tries the shared memory with the real Claude Code: a note is written in one system and
read in another. It is run by hand too, when `server/src/notes/start.rs` changes or what `/mcp` answers, and for a new version
of Claude Code. It needs Docker and the workspace image, and no account.

`e2e/calls/measure.sh` measures how long the sound of a call with Claude takes from the browser to a program in a system
and back, and what of it is lost: also on slow lines, and during a download or an upload. Run it when
`server/src/calls/triple-c-voice` changes or what the sound passes on its way. It needs Docker and the workspace image,
and no account, and takes about 15 minutes.

To run the service on your machine, use `TCW_PUBLIC_URL=http://localhost:8080`; the provider then
needs `http://localhost:8080/auth/callback` as a redirect URI.

The pages are plain files in `server/static/`, with no build step. `app.css` has the look of all of
them, as custom properties that share their names with the desktop app's. `shell.js` is for the top of
every page for signed-in users; a new part of the service gets a link in that page's `<nav>`.
`/terminal` has some more, which share their names: `terminal.js` attaches to terminals, `systems.js`
has the list of systems, `agents.js` the overview of agents above it, `device.js` notifications in this browser, `manage.js` has the form for a new one and the settings of one, `memory.js` the notes, `write.js` the box under a terminal, `touch.js` scrolling with a finger and the row of keys there, `dictate.js` what speaks into it, `aloud.js` what is read aloud, with `capture.js` beside the page where the sound is, `call.js` voice calls, with `call-sound.js` there, `copies.js` the copies from the desktop app, and
`sign-in.js` finishes sign-ins. `/finish` uses that too; its `finish.js` runs before all else, to take
the address out of the page's. `/extension/privacy` has the text of `extension/STORES.md`, which a test compares. `/move` is where the line of a copy leads to; its `move.js` only takes the code out of the address. `/admin` has `admin.js` and `voice-admin.js`, and uses the helpers of `terminal.js`,
`manage.js` and `memory.js`, so it has every element that `terminal.js` looks for when it starts.

Another page can lie in front of one of these and be gone at the first click of a double click, so that
the second lands on what is below. So a click that changes something at once begins with
`if (isTooSoon(button)) return;`, from `shell.js`. It drops a click within half a second after the page
came to the front, or after the question that it answers appeared, and says so. A click of the mouse also counts
if the mouse was seen moving over the page half a second before, as nothing lay over it there: whoever clicks into the
page from another window brings it to the front with that very click. A click that is too soon
begins the half second again, so a quick row of clicks does nothing however long it is. What asks first
has it in `confirmFirst`. Opening a terminal and typing into one do not wait.

It cannot help against a window on top that never takes the focus, such as Chromium's picture-in-picture
for documents: this page is in front all the time then, as far as a browser says.
