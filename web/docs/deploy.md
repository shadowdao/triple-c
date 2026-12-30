# Deploying the Triple-C web service

This guide is for whoever sets the service up, at home or at work. You should know Docker and Linux a little. Follow it from
top to bottom: each step says how you see that it worked. The [README](../README.md) is the reference, and this guide links to
it where there is more to know.

In all examples the service is `triple-c.example.com`, the sign-in provider `auth.example.com`, and addresses such as
`192.0.2.10` stand for yours.

1. [What it is and what you need](#1-what-it-is-and-what-you-need)
2. [The service](#2-the-service)
3. [Sign-in](#3-sign-in)
4. [The reverse proxy](#4-the-reverse-proxy)
5. [The first platform and the first system](#5-the-first-platform-and-the-first-system)
6. [What else can be switched on](#6-what-else-can-be-switched-on)
7. [Running it](#7-running-it)
8. [Before other people get in](#8-before-other-people-get-in)

## 1. What it is and what you need

People open a web page, sign in, and get machines of their own with Claude Code in the browser. Such a machine is called a
**system**. The parts:

| Part | What it does | Where it runs |
|---|---|---|
| The service, `triple-c-web` | The pages, the API and the terminals. It creates and deletes systems | A container on your server |
| Its database, PostgreSQL | Users, settings, encrypted secrets, notes, the activity log | A container beside it |
| A reverse proxy | HTTPS. The service has none of its own | On the same server or another one. You provide it |
| A sign-in provider with OpenID Connect | Says who somebody is and in which groups | Authentik, Microsoft Entra ID or another one. You provide it |
| A platform | Where systems run: each is a VM on **Proxmox** or an instance at **AWS** | You prepare it |

Browsers and systems both connect to the public address, through the proxy. Each system dials **out** to
`/connect` there and keeps that connection open. Nothing has to reach a system from outside.

**The server** needs:

- Linux with Docker and the Compose plugin, `git` and `openssl`. `docker compose version` must print a version.
  Your user has to be in the group `docker`, or put `sudo` in front of each `docker` command.
- 4 GB of memory for the service, its database and dictation, 6 GB for this server's own voice too. The service is limited to
  2.5 GB and usually takes far less: see "Memory" under [Terminals](../README.md#terminals).
- Some GB of disk for building the image, which is about 180 MB in the end. The files of systems are not on this server.
- Ways out: to your provider, and to Proxmox (port 8006) or AWS (port 443).

This guide runs the service on a server of yours, also if the systems are at AWS. **Running the service itself in AWS has not
been tried.** It can take on the role of an ECS task, but nothing here sets up the rest.

**In DNS** you need one name for the service, such as `triple-c.example.com`, that leads to the proxy.
People, systems and the service itself have to be able to look it up.

**Decide before you begin:**

- **Proxmox or AWS?** Proxmox has all functions. At AWS each system costs money for every hour that it is on, and there are no
  rebuilds, snapshots or managed updates. You can have both, and add the second one later.
- **Is the name reachable from the internet?** For Proxmox it need not be. For systems at AWS it must be, with a certificate
  that everybody trusts.
- **In which network do systems run?** Whoever has a system is root in it. The recommended way is a network of their own, which
  reaches the internet and the service, and nothing else of yours.
- **Which groups may sign in, and which are admins?** This guide uses `triple-c-users` and `triple-c-admins`.
- **Does the proxy run on the same server?** That is simpler. If not, the way between the two has to be protected: see
  [step 4](#a-proxy-on-another-machine).

## 2. The service

Do the part of [step 3](#3-sign-in) at your provider first, if you like: you need the issuer, the client ID and the client
secret from there. The service also starts without a provider that works, but nobody can sign in.

**Get the source.** There is no published image: you build it from the source of this repository. In this guide it is in
`/opt/triple-c`; take the address of the repository from the page where you read this.

```sh
sudo install -d -o "$USER" /opt/triple-c
git clone REPOSITORY_ADDRESS /opt/triple-c
cd /opt/triple-c/web
cp compose.example.yml compose.yml
```

**All commands from here on are run in `/opt/triple-c/web`**, unless something else is said. `compose.yml`, `.env` and
`secrets/` are ignored by git, so an update of the source does not touch them.

**Write the settings** to a file `.env`:

```sh
TCW_PUBLIC_URL=https://triple-c.example.com
TCW_OIDC_ISSUER=https://auth.example.com/application/o/triple-c/
TCW_OIDC_CLIENT_ID=your-client-id
TCW_ALLOWED_GROUP=triple-c-users
TCW_ADMIN_GROUP=triple-c-admins
```

`TCW_PUBLIC_URL` is only scheme and name, with no path. `TCW_ALLOWED_GROUP` may sign in, and `TCW_ADMIN_GROUP` may sign in and
is admin. All other settings are optional: see [Settings](../README.md#settings).

**Make the secrets:**

```sh
mkdir -p secrets && chmod 700 secrets
openssl rand -base64 32 > secrets/master_key
DB_PASSWORD=$(openssl rand -hex 24)
printf '%s' "$DB_PASSWORD" > secrets/db_password
printf 'postgres://tcw:%s@db/tcw' "$DB_PASSWORD" > secrets/database_url
unset DB_PASSWORD
```

Run the next line on its own. Then paste the client secret of your provider, and press Enter and Ctrl+D:

```sh
cat > secrets/oidc_client_secret
```

```sh
chmod 444 secrets/*
```

The files have to be readable by everyone, because the service runs as a user of its own. The directory with `700` keeps other
users of the server out.

To enter a new client secret later, run `chmod u+w secrets/oidc_client_secret`, then the last two commands again, and
`docker compose restart web`.

> **Copy `secrets/master_key` to a safe place now**, such as your password manager, and not to where the backups of the
> database are. It encrypts all stored secrets. If it is lost, they are lost, and nothing can bring them back.

**Build and start it:**

```sh
docker compose up -d --build
```

The first build takes some minutes, longer on a small server. If memory runs out, build with fewer jobs first:
`docker compose build --build-arg BUILD_JOBS=2`.

**You see that it worked** when both say `healthy` after some seconds, and the log ends with `listening on 0.0.0.0:8080`:

```sh
docker compose ps
docker compose logs web
curl http://127.0.0.1:8080/healthz     # {"status":"ok"}
```

If `web` says `Restarting`, the last line of its log says why, and names the setting. The [table](#when-something-does-not-work)
below has the usual reasons. After a change in `.env` run `docker compose up -d`.

The port is published on `127.0.0.1` only, so nobody else reaches it yet. That is right.

## 3. Sign-in

The service takes any provider with OpenID Connect that signs its tokens with a key (not with the client secret) and sends the
groups of a person. For all of them the **redirect URI** is the public URL and `/auth/callback`:
`https://triple-c.example.com/auth/callback`.

### Authentik

1. Create the groups `triple-c-users` and `triple-c-admins` under **Directory > Groups**, and add people.
2. Create an application with an OAuth2/OpenID provider: **Applications > Applications > New Application > with New Provider**.
   Take the name `Triple-C` and the slug `triple-c`.
3. Set in the provider: client type *Confidential*, the redirect URI as *strict*, a **signing key**, **no encryption key**,
   and the grant type *Authorization Code*. The reasons are under [Authentik](../README.md#authentik).
4. Copy the client ID and the client secret, and the issuer: `https://auth.example.com/application/o/triple-c/`, **with the
   slash at the end**.

Leave the *subject mode* as it is, for good: changing it later makes everybody a new user without their secrets.

### Microsoft Entra ID

1. **App registrations > New registration**, for this directory only, with the redirect URI for the platform *Web*.
2. **Certificates & secrets > New client secret**: copy its *Value*. Note when it expires: nobody can sign in from then on.
3. Under **App roles** create `triple-c-user` and `triple-c-admin`, and assign them to people or groups under
   **Enterprise applications > (the app) > Users and groups**.
4. The settings in `.env` are then:

   ```sh
   TCW_OIDC_ISSUER=https://login.microsoftonline.com/TENANT_ID/v2.0
   TCW_OIDC_CLIENT_ID=APPLICATION_ID
   TCW_OIDC_GROUPS_CLAIM=roles
   TCW_ALLOWED_GROUP=triple-c-user
   TCW_ADMIN_GROUP=triple-c-admin
   ```

Groups instead of roles work too, but Entra sends their IDs and not their names, and none at all for people in very many
groups: see [Microsoft Entra ID](../README.md#microsoft-entra-id). The tests of this service imitate Entra's answers. A try with
a real tenant is not documented here, so try it with one user and one admin before you invite others.

### Without groups

For a trial, or if your provider sends no groups, name one admin by their subject (`TCW_ADMIN_SUBJECT`). Let the person try to
sign in, and read the subject in the log: `sign-in refused: ... ("SUBJECT")`. More is under
[Who may sign in](../README.md#who-may-sign-in-and-what-they-may-do).

### If the provider has a certificate of a private authority

The service refuses it, and the page says `sign-in provider unreachable`. Build a small image with the authority's certificate
on top: see [Private certificate authority](../README.md#private-certificate-authority). **Updates need other commands then**,
which are there too.

Apply the settings with `docker compose up -d`. You can test the sign-in once the proxy stands.

## 4. The reverse proxy

Take a complete example for **nginx** or **HAProxy** from [Reverse proxy](../README.md#reverse-proxy), and change the name and the
paths of the certificate. If you have another proxy, it has to do this:

| What | Why |
|---|---|
| Serve the public name with HTTPS, and forward to `127.0.0.1:8080` | The service has no TLS |
| Pass on WebSockets (`Upgrade`, `Connection`, HTTP/1.1), and keep them open for 60 seconds without traffic | They carry terminals and the connections of systems |
| Pass on `Host`, `Origin`, `Cookie`, `Authorization`, `Sec-Fetch-Site` and `Sec-Fetch-Dest` unchanged | The service tells by them who asks, and refuses what comes from other pages |
| Set `X-Forwarded-For` and `X-Forwarded-Proto` itself | For the activity log and the limits for each address |
| Let bodies of 4 MB through | Copies from the desktop app need 512 KB, pictures 700 KB, files that are uploaded 1 MB, and a recording for dictation up to 4 MB. **nginx allows 1 MB** if `client_max_body_size` is not set |
| Wait 60 seconds for an answer, and do not collect answers first | The text of a dictation can take 2 minutes. Something is sent every 15 seconds until it is there |
| Limit requests to `/auth/` for each address | Or one client can keep others from signing in |
| Ask for no sign-in of its own at `/connect`, `/mcp` and `/api/move` | Systems, their agents and the desktop app come there without a browser |

**Tell the service who the proxy is.** For a proxy that runs on the same server, outside Docker, that is the gateway of the
service's network:

```sh
docker network inspect triple-c-web_default --format '{{(index .IPAM.Config 0).Gateway}}'
```

Add the address to `.env`, with `/32`, and run `docker compose up -d`:

```sh
TCW_TRUSTED_PROXIES=172.18.0.1/32
```

Without it everybody counts as one client, and with a few people the page fails now and then. The log then says
`sends X-Forwarded-For, and TCW_TRUSTED_PROXIES does not name it`. Name only your proxy: whoever is named can claim any
address. Look again if you ever remove the network (`docker compose down`), since it can get another address.

**You see that it worked** in this order:

1. `curl https://triple-c.example.com/healthz` answers `{"status":"ok"}`, from another computer too.
2. `curl -o /dev/null -w '%{http_code}\n' https://triple-c.example.com/connect` prints `401`. The service answers, and wants the
   credential of a system. A `302` or a page comes from a sign-in in front of it: leave the path out there.
3. Open `https://triple-c.example.com` and press **Sign in**. You come back to a page that says *You have no systems yet*. As an
   admin you have a link **Admin** at the top.
4. Sign in with somebody who is in neither group. The page says *Your account may not use this service*.

### A proxy on another machine

**Nothing between the proxy and the service is encrypted by itself.** Whoever can read there has the sessions and every
secret that somebody saves. Choose one of these, and do it before you publish the port:

- [TLS with two certificates](../README.md#tls-with-two-certificates), the usual choice. A second compose file,
  `compose.tls.yml`, puts a small HAProxy beside the service. It demands a certificate that only your proxy has.
- [WireGuard](../README.md#wireguard) between the two machines, or a network that only these two are on.

Then [let only the proxy reach the port](../README.md#let-only-the-proxy-reach-the-port). **A rule in `ufw` does not do that**:
Docker's published ports go around it.

## 5. The first platform and the first system

A platform is where systems are made. Admins add them under **Admin > Platforms**. As long as one is
closed, nobody can create a system on it, admins neither.

### Proxmox

You need Proxmox VE 9 or later and root on a node. The steps are in [Setting up Proxmox](../proxmox/README.md), with all commands.

1. **Storage and network.** The storage has to be ZFS, LVM-thin, Ceph RBD, or a directory with qcow2. Plain LVM does not do.
   Choose the bridge or VNet, best one of a network for systems alone, and either DHCP or a range of addresses that nothing
   else uses, also not the DHCP server.
2. **[Pool, role and token](../proxmox/README.md#the-pool-and-the-token).** The pool is for systems and their template only,
   because the token can delete everything in it. **The VM of this service must not be in it.** Keep the token's secret: Proxmox
   shows it once. This shows that the rights are there:

   ```sh
   pveum user token permissions triple-c@pve web
   ```

3. **[The template](../proxmox/README.md#the-template).** You build the connector on a machine with Docker, copy some files to the
   node, and run `proxmox/build-template.sh` there. On the node this then prints `template: 1`:

   ```sh
   qm config 9000 | grep template
   ```

4. **[Keep systems apart](../proxmox/README.md#keeping-systems-apart)** from the rest of your network. The service sets firewall rules
   for each VM, but **they do nothing while the firewall of the datacenter is off, and it is off after an installation**. Nothing
   warns you at that moment. Turning it on concerns all nodes and guests, so read that section first.

Then add it on the page, under **Admin > Platforms > Add a platform**, *Proxmox*:

| Field | What to enter |
|---|---|
| URL of Proxmox | `https://192.0.2.30:8006`, the node or cluster |
| API token | `triple-c@pve!web=SECRET` |
| Certificate of its authority (CA) | The text of `/etc/pve/pve-root-ca.pem` from the node |
| Node, Pool, Storage, Bridge or VNet | The names from above |
| VMID of the template | `9000` |
| First VMID, Last VMID | A range that nothing else uses |
| Addresses | *A range of its own*, or *DHCP*. With DHCP name its DNS server if that has a private address, or names do not resolve in systems |
| Exceptions | `192.0.2.10/32 443`, the address of your reverse proxy, **if it is private**. Private networks are blocked for systems otherwise |
| Limits | What all systems together may take |
| Open to users | Leave it off |

If a private authority signed the certificate of your reverse proxy, enter that authority under *Rarely needed*, *Certificate for
that address*. What each setting does is under [Add a platform](../README.md#add-a-platform).

### AWS

**Each system costs money by the hour**: about $0.10 with 2 cores and 8 GB, so about $75 a month if it is never stopped. A stopped
one still costs its disks, about 8 cents a month for each GB. These are prices of `us-west-2` in 2026. No system stops by itself.

You need an AWS account in which you are administrator, best one for this alone. The steps are in
[Setting up AWS](../aws/README.md). The scripts run in AWS CloudShell, in the region of the systems. **Each one only shows what it
would do. Add `--make` to do it.**

1. [Bring the files there](../aws/README.md#bring-the-files-there): build the connector on a machine with Docker, pack the files and
   upload them.
2. `aws/setup.sh network --region us-west-2` makes a network of its own, free of charge. It names two subnets and a security group:
   note them.
3. `aws/build-image.sh --region us-west-2 --subnet subnet-… --group sg-… --connector connector/dist/triple-c-connector` makes the
   image, in about a quarter of an hour. Press a key in CloudShell now and then, or AWS ends it.
4. `aws/setup.sh access --region us-west-2 --installation ID --from 203.0.113.7` makes a user with a [policy](../aws/policy.json) that
   allows only what the service needs. The ID is on the page, under **Admin > Platforms > Add a platform > AWS**. The address is
   the public one from which your server reaches AWS. **When it changes, AWS refuses everything** until you run this again.
5. Make the access key yourself, in the console: *IAM*, *Users*, `triple-c-web`, *Security credentials*, *Create access key*.
6. A day later, `aws/setup.sh budget --mail admin@example.com` has AWS send mails when it costs more than $50 a month. **It warns and
   stops nothing.**

Each script takes `--list` too: that shows what is there, and the commands that remove it.

Then add it on the page, under **Admin > Platforms > Add a platform**, *AWS*: the region, the key, and **Look up what is there**, which
fills in image, security group and subnets. *Systems that run at once* is 4 and *Only for admins* is on at first. More is under
[A platform at AWS](../README.md#a-platform-at-aws), and what is missing there under [Systems at AWS](../README.md#systems-at-aws).

### Check it, and give it sizes

1. The service checks the platform when you save it, and changes nothing there. Read what it found, put it right, and press
   **Check** until there is no *Error*. Read each *Warning* too. "a system could reach the Proxmox API" means that systems are
   not kept apart. It can only come once the first system has tried, so check again then.
2. Add a size under **Settings and sizes**, such as `Small` with 2 cores, 4096 MiB and 30 GB. At AWS you choose the machine instead
   of cores and memory. A size cannot be changed, only deleted and added anew.
3. At AWS check once more: it can only be opened after a check of what is saved now.
4. Press **Open to users**. That is for everybody who may sign in, unless it is at AWS and *Only for admins* is on. **On Proxmox there is
   no such switch.** If others can sign in already, first go to **Admin > Limits**: set *Systems* to 0 for everybody, and give the group
   `triple-c-admins` limits of its own. Undo that after the [checklist](#8-before-other-people-get-in).

### The first system

1. Open **Systems > New system**, enter a name, choose the size, and press **Create system**. The list says how far it is.
   The first one takes longest: it downloads the workspace image, which has several GB.
2. When it says *Running*, press **New terminal** and choose *Shell*. Try this in it:

   ```sh
   curl -sS https://triple-c.example.com/healthz     # {"status":"ok"}
   curl -m 5 -k https://192.0.2.30:8006              # your Proxmox: this must time out
   ```

3. Open another terminal with *Claude Code*. It asks you to sign in to Claude. A system can also use a stored key or a
   [backend](#6-what-else-can-be-switched-on).
4. Stop the system and start it again. Files in `/workspace` and in the home folder are still there.
   [What is kept, and what is lost](../README.md#what-is-kept-and-what-is-lost) has the other cases.

If the creation fails, the system says why, and can only be deleted. On Proxmox this shows on the node what a VM says itself:

```sh
qm guest exec VMID -- journalctl -b --no-pager -n 50 -u 'triple-c*' -u docker
```

## 6. What else can be switched on

None of this is needed for the beginning.

**Limits and groups.** At first each user may have 3 systems, and in all systems that run 8 cores and 16 GB of memory, with 200 GB
of disks. Change that for everybody, a group or one user under **Admin > Limits**: see
[What each user may have](../README.md#what-each-user-may-have). A *team* is a group that shares backends, variables and notes. Make
one under **Admin > Teams**.

**Backends.** Claude Code uses each person's own Claude login at first. Under **Admin > Backends** you can add Amazon Bedrock, Ollama,
Ollama Cloud, or LiteLLM, for everybody or for a team, and with rules allow [only these](../README.md#only-these-backends). Systems call
Ollama and LiteLLM directly, so on Proxmox a private address needs an exception on the platform. See
[Backends](../README.md#backends-ollama-litellm-and-amazon-bedrock).

**Waking a computer.** If Ollama runs on a computer that sleeps, the service can wake it by Wake-on-LAN. This needs a small helper,
`compose.wake.yml`, and works only within one network. It has been tried with one Linux computer. See
[Waking the computer of a backend](../README.md#waking-the-computer-of-a-backend).

**Web ports and the editor.** People can open what listens on their system, such as a dev server, and VS Code, in the browser. This needs
a wildcard name in DNS, a certificate for it, a rule in the proxy and `TCW_PORTS_DOMAIN`. **Read what the name costs first**: at work a
domain of its own is the right choice. See [Set up web ports](../README.md#set-up-web-ports).

**Dictation.** A container with Whisper writes down what people say. No sound leaves your server. It comes with `compose.voice.yml`, and
nobody can use it until you allow it under **Admin > Voice**. See [Dictation](../README.md#dictation).

**Reading aloud.** At first the voices of each person's device read answers. A container of yours with
[a better voice](../README.md#this-servers-own-voice) comes with the same `compose.voice.yml`. [Voice services](../README.md#voice-services)
such as ElevenLabs and Amazon Polly cost money and get the text.

**Shared memory.** Agents keep notes for each other, for one person or a team. It is on from the beginning. Its texts are **not encrypted**
in the database and its backups. See [Shared memory](../README.md#shared-memory).

**Browser extension.** It finishes sign-ins of programs that wait on `localhost` of a system. Without it people paste the address by hand.
You publish it yourself: see [The browser extension](../README.md#the-browser-extension).

**Copies from the desktop app.** The Triple-C desktop app can copy the conversations of a project into a system. The service needs no
setting for it, only a proxy that lets `/api/move` through. See [Copies from the desktop app](../README.md#copies-from-the-desktop-app).

**Settings for Claude Code.** Set defaults for everybody, or enforce them, under **Admin > Settings**: see
[Settings for Claude Code](../README.md#settings-for-claude-code).

**Terraform.** A [provider](../terraform/README.md) manages teams, limits, shared backends and their rules. It needs an
[API token](../README.md#api-tokens-for-programs) from **Admin > API tokens**, and you build it yourself.

## 7. Running it

### Backups

Two things belong together, **and must be kept apart**, because together they reveal every stored secret: the database, and
`secrets/master_key`. You have saved the key in [step 2](#2-the-service), and it never changes. Back up the database every day:

```sh
install -d -m 700 ~/triple-c-backups
(umask 077; docker compose exec -T db pg_dump -U tcw -d tcw -Fc > ~/triple-c-backups/tcw-$(date +%F).dump)
```

This must print a list, or the backup is not good:

```sh
docker compose exec -T db pg_restore --list < ~/triple-c-backups/tcw-$(date +%F).dump
```

Copy it to another machine. Save `.env`, `compose.yml` and the other files in `secrets/` once as well, with the key: they are
not in the source.

**The files of systems are not in it.** On Proxmox add the pool to a backup job there. At AWS there is no backup unless you make
snapshots of the disks yourself. A snapshot of a system in Triple-C is no backup either: it is on the same storage.

### Going back to a backup

With the same master key, replace the whole database:

```sh
docker compose stop web
docker compose exec -T db dropdb -U tcw tcw
docker compose exec -T db createdb -U tcw tcw
docker compose exec -T db pg_restore -U tcw -d tcw --exit-on-error < ~/triple-c-backups/tcw-2030-01-01.dump
docker compose start web
```

What was saved in the service since the backup is lost. **Then look at the systems**: those that were made since are still at Proxmox or
AWS, and the service does not know them. At AWS they go on costing money. The end of
[If an update has left the service off](../README.md#if-an-update-has-left-the-service-off) says what to look for.

**Never start a second service on a copy of the database** where it can reach your Proxmox or AWS. Both would manage the same machines.

Try all this once before you need it.

### Updating the service

Make a backup first, as above. Note the version that you have: `git rev-parse HEAD`. Then:

```sh
git pull
diff compose.example.yml compose.yml       # what is new in the example? take over what you need
docker compose up -d --build
docker compose ps
docker compose logs --tail 20 web
```

It worked when `web` is `healthy` again and the page opens. Sessions and terminals survive: terminals are attached again by
themselves. With a [private authority](../README.md#private-certificate-authority) use the three commands from there instead, or
nothing is updated.

**If the new version is no good**, the older image alone does not help if the database was changed: it stops with
`migration … was previously applied but is missing`. Go back like this, with the backup from before the update:

1. Do the steps of [Going back to a backup](#going-back-to-a-backup) up to `pg_restore`, and leave out `docker compose start web`.
2. `git checkout VERSION`, with the version that you noted.
3. `docker compose up -d --build`.

For a later update, `git checkout main` comes before `git pull`.

If somebody publishes signed releases for you, the [updater](../updater/) can install them by itself, and
[release/README.md](../release/README.md) says how they are made. It is not needed.

### Updates of systems

The service can keep systems on Proxmox up to date: Ubuntu, Docker and Claude Code. **Nothing is installed until an admin sets a time**
under **Admin > Updates**, since an update ends all terminals of a system. Who works is not interrupted, for up to 7 days. See
[Updates of systems](../README.md#updates-of-systems).

The workspace image and the template only change with a [rebuild](../README.md#rebuild-a-system), which keeps the home folder and
`/workspace`, and loses all else. From time to time build a new template under a new VMID, and enter it in the platform.

Systems at AWS are updated by their owners.

### Health check

`GET /healthz` answers 200 and `{"status":"ok"}` while the service is up. Let your monitoring ask it at the public address. Docker asks
it too: `docker compose ps` shows `healthy`. It says nothing about the platforms: their state is under **Admin > Platforms**, with
*This needs a look* where there is something to do.

Besides that, watch:

- the free room of the storage on Proxmox: a full one stops the systems of everybody;
- the day on which the certificate of the proxy, the client secret of Entra ID and, with
  [TLS to the proxy](../README.md#tls-with-two-certificates), the two certificates there expire.

### When something does not work

Look at `docker compose ps` and `docker compose logs --tail 50 web` first. For more about refused sign-ins set
`RUST_LOG=triple_c_web=debug` in `.env`, and run `docker compose up -d`.

| Symptom | Cause | What to do |
|---|---|---|
| Log: `cannot read the file: Permission denied` | The files in `secrets/` are not readable by the service | `chmod 444 secrets/*` |
| Log: `TCW_MASTER_KEY does not match this database` | Another master key than the one with which the database began | Put the right key back. No new one works with this database |
| Log: `set TCW_ADMIN_GROUP or TCW_ADMIN_SUBJECT` | Neither is set | Set one in `.env` |
| Log: `cannot connect to the database` | The database does not run, or `secrets/database_url` has another password than it was created with | `docker compose logs db`. Changing the files later does not change the password in the database |
| Log: `migration … was previously applied but is missing` | An older version on a newer database | Start the newer version again, or [go back](#updating-the-service) with the backup |
| Page: *sign-in provider unreachable* | See the log. `invalid peer certificate`: a private authority. `issuer differs from TCW_OIDC_ISSUER`: often the slash at the end is missing | [Private authority](../README.md#private-certificate-authority), or copy the issuer exactly |
| Page: *The sign-in could not be completed* | See the log. `the provider refused the client ID or secret`: one of them is wrong, or the secret has expired. It can also be that the provider signs with the client secret instead of a key | Enter the secret anew as in [step 2](#2-the-service), or set the provider as in [step 3](#3-sign-in) |
| Page: *This sign-in has expired, was already used, or was started in another browser* | The page was loaded again, or it took too long | Sign in once more |
| Page: *Your account may not use this service*; log: `not in TCW_ALLOWED_GROUP` | The person is not in the group, or the provider sends no groups | Look at the group, its exact name, and `TCW_OIDC_GROUPS_CLAIM`. It counts after the next sign-in |
| Page: *your provider sent too many groups to list* | Entra ID leaves groups out above about 200 | [App roles](../README.md#microsoft-entra-id) |
| The page opens, but terminals do not, or break off every minute | The proxy does not pass on WebSockets, or cuts them off too early | See the table in [step 4](#4-the-reverse-proxy) |
| 503 now and then with a few people; log: `sends X-Forwarded-For, and TCW_TRUSTED_PROXIES does not name it` | All count as one client, with 32 connections | Set [`TCW_TRUSTED_PROXIES`](#4-the-reverse-proxy) |
| 413 when somebody dictates for more than half a minute | The proxy takes only small bodies | Allow 4 MB, in nginx `client_max_body_size 5m;` |
| 429 or 503 from the proxy at `/auth/` | Its limit for each address, such as for an office behind one address | Raise the limit there |
| Check: `the token lacks the privilege …` | A role is missing for the user or for the token. Both need it | [The pool and the token](../proxmox/README.md#the-pool-and-the-token) |
| Check: `systems could not connect to this service: … is in the blocked network` | The proxy has a private address | Add the exception that the check names, for port 443 |
| `the machine was started, but did not connect to this service` | The system does not reach `/connect`: DNS, firewall, a sign-in in front of it, or a certificate of a private authority | Look into the VM as in [The first system](#the-first-system) |
| Names do not resolve in systems | With DHCP, the DNS server is in a blocked network | [DNS on a platform with DHCP](../README.md#dns-on-a-platform-with-dhcp). Only systems that are created afterwards get it |
| A system on Proxmox is off after a power cut | The service does not start systems by itself | Its owner starts it. Do not use *Start at boot* |
| AWS suddenly refuses everything | The public address of your server has changed | `aws/setup.sh access` again, with the new `--from` |
| A machine that no system has, under *This needs a look* | It is left from a backup or a system that was forgotten. At AWS it costs money | [Systems at AWS](../README.md#systems-at-aws), or look in Proxmox. The service does not remove it |

## 8. Before other people get in

- [ ] The master key is saved outside the server, and not beside the backups.
- [ ] A backup runs every day, is copied to another machine, and you have [gone back](#going-back-to-a-backup) to one once.
- [ ] The backups of the database are readable only by you: notes are in them in the clear.
- [ ] The page opens only over HTTPS, and `http://SERVER:8080` answers from no other machine.
- [ ] If the proxy is on another machine, the way there is [protected](#a-proxy-on-another-machine).
- [ ] The activity log has the real addresses of people, so `TCW_TRUSTED_PROXIES` is right. There is no page for the log yet: an admin
      who is signed in opens `https://triple-c.example.com/api/activity`.
- [ ] Somebody in neither group cannot sign in. Somebody in `triple-c-users` sees no **Admin**.
- [ ] A system reaches neither your other machines nor Proxmox. You tried it from a [terminal](#the-first-system), and **Check** has no
      warning about the Proxmox API.
- [ ] Two systems do not reach each other.
- [ ] The [limits](../README.md#what-each-user-may-have) for everybody and those of the platform fit your hardware, or your budget.
- [ ] At AWS: the budget sends mails, and people know that a system costs money until they stop it.
- [ ] On Proxmox: a time for [updates](../README.md#updates-of-systems) is set, and the VMs are in a backup job if their files matter.
- [ ] You know how to remove somebody: block them in Triple-C, **besides** removing them at the provider. That goes through the
      [API](../README.md#block-a-user) only.
- [ ] People know that whoever runs the service can read their notes, and that a deleted system is gone for good.

Then add people to the group, and give them the address and the [guide for users](user-guide.md).
