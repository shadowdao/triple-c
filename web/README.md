# Triple-C web service

A multi-user version of Triple-C that runs in a browser. It is being built in stages. So far there
is sign-in through your identity provider, users, teams, stored secrets, an activity log, and
terminals on systems that connect to the service with the [connector](connector/README.md). It
creates, starts, stops, [rebuilds](#rebuild-a-system) and deletes systems as VMs on Proxmox. `/` is
the sign-in page, and `/terminal` has your systems: creating and managing them, and their terminals.
Everything else, such as platforms, limits and saving secrets, is in the JSON API under `/api/`.

It is one container (`triple-c-web`) with a PostgreSQL database, behind your reverse proxy. It has
no TLS of its own and writes no files.

- [Set up](#set-up)
- [Settings](#settings)
- [Authentik](#authentik)
- [Microsoft Entra ID](#microsoft-entra-id)
- [Who may sign in, and what they may do](#who-may-sign-in-and-what-they-may-do)
- [Terminals](#terminals)
- [Rebuild a system](#rebuild-a-system)
- [Reverse proxy](#reverse-proxy)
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
`docker compose up -d --build`. With an image of your own for a
[private certificate authority](#private-certificate-authority), that is not enough: follow the
steps there instead. Sessions survive a restart. When the service is stopped, running requests get
10 seconds to finish.

**An older version does not start on a database that a newer one has changed**: it stops with
`migration 5 was previously applied but is missing`, or another number. The way back to it is the
[backup](#backups) from before the update.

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
| `TCW_DATABASE_URL` | required | PostgreSQL URL. Percent-encode special characters in the password. |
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
| `TCW_TRUSTED_PROXIES` | empty | Comma-separated CIDRs of your reverse proxy, whose `X-Forwarded-For` and `X-Forwarded-Proto` are believed. |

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
all of them. **The log keeps addresses for a year**, like the rest of each entry.

`compose.yml` passes on the settings above that come from `.env`. It sets the three secrets as
`_FILE` variables itself. Change `TCW_LISTEN` there only if you also change the published port.
`TCW_BIND_ADDRESS` in `.env` is for Compose alone: the address of this machine on which the port is
published, by default `127.0.0.1`. Read [A proxy on another machine](#a-proxy-on-another-machine)
before you change it.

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
the provider, which may sign the person in again without asking.

**Removing somebody's access.** Block the user in Triple-C, or end their sessions, **besides**
removing them at the provider. The provider alone is not enough: it may refuse the person itself
(Authentik when the application is bound to a group, Entra when an assignment is required). Their
browser then never comes back here with an answer, so the service is not told, and

- their open sessions go on, up to `TCW_SESSION_MAX_HOURS`;
- they keep the groups and admin rights of their last sign-in for that long, and the shared
  secrets count as theirs to use for 7 days after it.

Ending the sessions stops the first at once, and is enough if the provider refuses the next
sign-in. Blocking stops both, whatever the provider says. See [below](#block-a-user) for how.

What the service does by itself:

- A sign-in that is refused (not in the allowed group, too many groups, or blocked) also ends all
  of that user's sessions and takes away their admin rights.
- Blocking a user ends their sessions, and they cannot sign in until unblocked.
- A sign-in that fails for another reason, such as a provider that cannot be reached, changes
  nothing.

**Teams.** An admin gives a team a name, a group of the provider and optionally a manager group.
Membership follows the groups; nothing is kept in the service.

**Environment variables in shared secrets.** A team's manager may set a variable only if its name
ends in `_TOKEN`, `_KEY`, `_SECRET`, `_PASSWORD`, `_PASSPHRASE`, `_USERNAME` or `_USER`, and is
not one that programs are known to act on (for example anything starting with `AWS_`,
`ANTHROPIC_`, `GIT_`, `SSH_`, `NODE_` or `DOCKER_`, or ending in `PROXY`). Every other name in a
global or team secret needs an admin. In their own secrets people may use any name, except that
nobody may set `PATH`, `HOME`, `TERM`, `TMUX`, `TMUX_TMPDIR` or names starting with `LD_`,
`TRIPLEC_` or `TRIPLE_C_`. The exact rules are in `server/src/secrets/variable.rs`.

**Secrets on systems.** People choose secrets for each of their systems; required ones come by
themselves. What a terminal gets is decided when it starts, by what its owner may use then:

- API keys, Bedrock credentials and variables are in the environment of that terminal and of nothing
  else. A changed or withdrawn secret reaches only terminals that are opened after it: **open ones
  keep the old value** until they are ended.
- Git tokens are for HTTPS, in a file in the system's memory (`/dev/shm/triple-c-git`), which is
  written anew before each terminal. A withdrawn token is gone with the next one. A helper of the
  user's own that saves passwords, such as `store` or `cache`, does not get them from git 2.46 or
  later, which the workspace image has. It does if a program asks git for a token as user name and
  password (`git credential fill`) and hands it back to be kept (`git credential approve`). Git LFS may
  do that: it was not tried.
- Claude Code may keep the last characters of an `ANTHROPIC_API_KEY` that the user approved in
  `~/.claude.json`, on the system's disk.
- **A terminal always opens.** What does not go together or does not fit is withheld: all secrets of
  a terminal can be 256 KiB together, git tokens 96 KiB, and one token 4 KiB. The user's own come
  first, then the global ones, then a team's. `GET /api/systems/{id}/secrets` says which are withheld,
  and why. If git cannot be set up, the answer to the new terminal says why. Only if old git tokens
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

### Block a user

The page has no buttons for this yet, so an admin uses the API with the cookie of their own
session. Sign in as an admin, open the browser's developer tools, and under **Application** (in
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

End the user's sessions, or block them. Blocking also ends their sessions, disconnects their systems
and shuts down the VMs that this service made for them. The VMs' disks are kept. Once the user is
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

The first answers `{"ended":1}`, with the number of sessions. The second answers nothing if it
worked; `false` instead of `true` unblocks. The `Origin` header is necessary: without it, changes
are refused as `forbidden`. At the end, `unset TCW_COOKIE` and sign out on the page.

### Forget a system that cannot be deleted

The service removes a VM only if it is certain that it is the system's: in the platform's pool, with
its tags, and with no other disks. Otherwise the deletion fails, and the VM, the system, its VMID
and its address stay. `GET /api/admin/systems` shows the reason (`error`) and the `vmid`. While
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

With `tcw` as [above](#block-a-user):

```sh
TCW_SYSTEM=00000000-0000-0000-0000-000000000000    # the id from /api/admin/systems
tcw -X POST -H 'Content-Type: application/json' -d '{"name": "its exact name"}' \
    "$TCW_URL/api/admin/systems/$TCW_SYSTEM/forget"
```

The answer has the `platform`, `vmid` and `address` that the system had, and so has the activity
log: a VM may be left there. Once all systems of a platform are deleted or forgotten, the platform
can be deleted too.

`GET /api/platforms` helps to find such cases. `unknown_guests` are guests that no system has; with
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
| `sizes` | `null`: all | which sizes can be chosen for a new system |

A lower limit stops nothing: it refuses the next system, or the next start. What a creation that
failed left behind counts as running until its VM was seen to be off or gone. A size that is kept
from somebody is not on their list; systems that have it already go on as before.

With `tcw` from above, set the default for everybody, give one user limits of their own, or take
those away again. All fields have to be there. `/api/sizes` lists the sizes with their IDs.

```sh
tcw "$TCW_URL/api/limits"
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/limits" -d \
    '{"max_systems": 2, "max_cores": 4, "max_memory_mib": 8192, "max_data_gib": 100, "sizes": null}'
tcw -X PUT -H 'Content-Type: application/json' "$TCW_URL/api/users/$TCW_USER/limits" -d \
    '{"max_systems": 5, "max_cores": 16, "max_memory_mib": 32768, "max_data_gib": 400, "sizes": null}'
tcw -X DELETE "$TCW_URL/api/users/$TCW_USER/limits"
```

A platform has limits for all its systems together: `max_running_cores`, `max_running_memory_mib`
and `max_data_gib`, for the data disks of all of them. All three have to be there whenever a
platform is created or changed. `"max_data_gib": null` means no limit but the storage itself.

**Changes are limited to 30 a minute for each user**, admins too, since each is kept in the activity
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

## Terminals

`/terminal` lists your systems with their terminals, attaches to them and creates new ones, with
Claude Code or a shell. A terminal runs on its system and goes on when nobody is attached. While you
use one it takes every key; `Ctrl+Shift+Up` moves to the button that leads back to the list.

- **What scrolled away while you were not attached is not shown.** Attaching, also after a lost
  connection, shows what is on the terminal's screen at that moment, and what is printed from then
  on.
- You can be attached to 20 terminals at once, and a system can have 20.
- The activity log records who created, ended and attached to which terminal, never its name or what
  is in it. Attaching to the same terminal again from the same address within 10 minutes is not
  recorded again, also when the page does it by itself after a lost connection.
- Creating and ending terminals counts as a change, of which each user can make 30 a minute; see
  [What each user may have](#what-each-user-may-have).

**Memory.** The service buffers what systems, browsers and other clients send and are sent, and a
hostile one can make it hold as much as it allows. What it allows is bounded for all users together:

| | At most | Each holds at most | Together |
|---|---|---|---|
| Requests to systems, among them attached terminals | 540 | 1600 KiB: 960 for its stream, 640 for a terminal's way to the browser | 844 MiB |
| Connections of systems | 300 | 1568 KiB: 1104 for the connection, 464 for its WebSocket | 459 MiB |
| Bodies of requests | 8 MiB, and 64 KiB without a session | four times its size, with what is made of it | 32 MiB |
| Terminals that are given more than 16 KiB of secrets, while they start | 4 | 1344 KiB: five times the most there can be, and 64 | 5 MiB |
| Answers to commands while they are read | one for each processor, for up to 16 | 2 MiB | 32 MiB |
| Reserve for fragmentation | | a quarter of all the above | 343 MiB |
| What the kernel holds for the connections of systems and attached terminals | 720 | 320 KiB: 192 to send, 128 received | 225 MiB |
| The program itself, jobs and other requests | | | 96 MiB |
| **All** | | | **2036 MiB** |

That is below the 2 GiB to which `compose.example.yml` limits the service. It does not compile with
bounds that add up to more: they are in `server/src/memory.rs` and `server/src/hub.rs`.

- **Fragmentation** is memory that is free but cannot be used again or given back, because something
  small next to it is still in use. A quarter is a reserve, not a bound: in a model of the worst case,
  many small pieces that are mostly freed and then large ones, it was more than four fifths.
- **Other requests are not limited in number.** Each connection holds up to 128 KiB of headers and
  320 KiB in the kernel. How many one address may have is for the reverse proxy to limit.
- A request to a system counts until its connection has forgotten it. If the system takes nothing
  more, that can be long after it was given up, but such a connection ends within a minute.

One user can have 80 of the requests to systems at once, on all systems together, and 50 of the
connections. At most 60 of the 80 can be terminals, which leaves 20 for short calls when 20 terminals
are attached and as many old ones have not been forgotten yet. Of all 540, at most 420 can be
terminals, which is 21 users with 20 each: the rest is kept for short calls, such as listing and ending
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
limit was in the example, add `mem_limit: 2g` to `web`.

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

**A system whose VM has a snapshot is not rebuilt**, and nothing is changed: Proxmox keeps every
disk that a snapshot has. An administrator removes the snapshot in Proxmox first.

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

## Reverse proxy

The service expects a proxy that:

- serves the public URL over **HTTPS** and forwards to `127.0.0.1:8080`;
- passes on **WebSockets**, which carry the terminals and the connections of systems: the `Upgrade`
  and `Connection` headers, over HTTP/1.1 to the service. It leaves `Origin` and `Cookie` as they
  are;
- **keeps a WebSocket open for more than 60 seconds without traffic**, and does not buffer what goes
  through it. Both kinds of connection carry something at least every 25 seconds, also when nobody
  types. In HAProxy that is `timeout tunnel`, or without it `timeout client` and `timeout server`;
  in nginx `proxy_read_timeout` and `proxy_send_timeout`, which are 60 seconds by default;
- lets every system reach **`/connect`** at the public URL. The systems dial out to it, and nothing
  has to reach them. If you put something in front of the service that asks people to sign in,
  leave this path out of it;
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
  keeps systems from connecting but not people from signing in;
- **limits how long a client may take to send its request headers**: the service's own limit, 10
  seconds, only sees the proxy's connections. It also closes connections that are idle for that
  long, so the proxy should not keep them open for later requests. The examples do not;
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
    timeout tunnel 1h          # WebSockets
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

**The connection between the two is not encrypted.** Whoever can read the traffic there sees
session cookies and every secret that somebody saves. Use a network that only these two machines
are on, or an encrypted tunnel such as WireGuard, with the tunnel's addresses below.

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

4. In the proxy's configuration, use `192.0.2.20:8080` instead of `127.0.0.1:8080`.

### Health check

`GET /healthz` answers 200 while the service is up. The image's `HEALTHCHECK` runs
`triple-c-web --health`, which asks it.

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
   docker compose exec -T db pg_dump -U tcw -d tcw -Fc > tcw-$(date +%F).dump
   ```

2. The master key, `secrets/master_key`, once: it does not change.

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
line get the older source and run `docker compose up -d --build`. What was saved since the backup is
lost. The newer version can be started on the restored database at any time, and changes it again.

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

`cargo test --locked -- --include-ignored` also runs two tests with the real things, which they
start in containers and remove again. They need Docker on Linux, about 3.5 GB of free memory and
some minutes:

- `live_authentik` signs in through a real Authentik.
- `live_connector` uses a terminal through HAProxy, set up as above, the connector and the workspace
  image, and cuts and restarts everything in between. It needs that image, and builds the connector.

A third, `live_proxmox`, makes VMs on a real Proxmox. It does nothing unless it is told which: the top
of `server/tests/live_proxmox.rs` says how, and which rules it keeps.

To run the service on your machine, use `TCW_PUBLIC_URL=http://localhost:8080`; the provider then
needs `http://localhost:8080/auth/callback` as a redirect URI.

The pages are plain files in `server/static/`, with no build step. `app.css` has the look of all of
them, as custom properties that share their names with the desktop app's. `shell.js` is for the top of
every page for signed-in users; a new part of the service gets a link in that page's `<nav>`.
`/terminal` has three more, which share their names: `terminal.js` attaches to terminals, `systems.js`
has the list of systems, and `manage.js` has the form for a new one and the settings of one.
