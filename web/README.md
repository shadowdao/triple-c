# Triple-C web service

A multi-user version of Triple-C that runs in a browser. It is being built in stages. This first
stage is the foundation: sign-in through your identity provider, users, teams, stored secrets and
an activity log. It does not run containers yet. Its page shows a sign-in link and who is signed
in; everything else is in the JSON API under `/api/`.

It is one container (`triple-c-web`) with a PostgreSQL database, behind your reverse proxy. It has
no TLS of its own and writes no files.

- [Set up](#set-up)
- [Settings](#settings)
- [Authentik](#authentik)
- [Microsoft Entra ID](#microsoft-entra-id)
- [Who may sign in, and what they may do](#who-may-sign-in-and-what-they-may-do)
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
   cat > secrets/oidc_client_secret    # paste the client secret, then Enter and Ctrl+D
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

To update: get the new source, then `docker compose up -d --build`. Sessions survive a restart.
When the service is stopped, running requests get 10 seconds to finish.

## Settings

Every variable can instead be given as `<NAME>_FILE`, the path of a file that holds the value.
Setting both is an error, and an empty value counts as unset.

| Variable | Default | Meaning |
|---|---|---|
| `TCW_PUBLIC_URL` | required | The address people use. `https`, except on `localhost` and `127.0.0.1`. |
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
| `TCW_TRUSTED_PROXIES` | empty | Comma-separated CIDRs of your reverse proxy. |

At least one of `TCW_ADMIN_GROUP` and `TCW_ADMIN_SUBJECT` must be set. Without
`TCW_ALLOWED_GROUP` or `TCW_ALLOW_ALL_USERS=true`, only admins can sign in. **An allowed group
takes precedence over `TCW_ALLOW_ALL_USERS`**: if both are set, only its members (and admins) get
in.

`TCW_TRUSTED_PROXIES` is checked at start, but this version does not yet read the client address
from the proxy. Set it now so that it is right when it does.

`compose.yml` passes on the settings above that come from `.env`. It sets the three secrets as
`_FILE` variables itself. Change `TCW_LISTEN` there only if you also change the published port.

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

**Open sessions.** A session ends after 12 hours without use, and always after 7 days. Groups are
read at sign-in, so a change at the provider takes effect at the person's next sign-in, at most
7 days later. To apply it at once, an admin ends the user's sessions
(`POST /api/users/{id}/end-sessions`).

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
nobody may set `PATH`, `HOME` or names starting with `LD_`, `TRIPLEC_` or `TRIPLE_C_`. The exact
rules are in `server/src/secrets/variable.rs`.

## Reverse proxy

The service expects a proxy that:

- serves the public URL over **HTTPS** and forwards to `127.0.0.1:8080`;
- passes on **WebSockets** (the `Upgrade` and `Connection` headers) and leaves `Origin` and
  `Cookie` as they are;
- **rate-limits `/auth/`**, which anybody can call and which the service does not limit itself;
- **limits how long a client may take to send its request headers**, which the service does not
  limit either (it does limit the body);
- sets **`X-Forwarded-For`**, and is listed in `TCW_TRUSTED_PROXIES`. A proxy on the Docker host
  reaches the container from the gateway of the compose network:
  `docker network inspect triple-c-web_default --format '{{(index .IPAM.Config 0).Gateway}}'`.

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

`GET /healthz` answers 200 while the service is up. The image's `HEALTHCHECK` runs
`triple-c-web --health`, which asks it.

## Private certificate authority

The service checks the provider's certificate against the system's authorities. If yours was
issued by a private one, build an image on top, with the authority's certificate (PEM, and the
file name must end in `.crt`):

```Dockerfile
FROM triple-c-web:local
USER root
COPY my-ca.crt /usr/local/share/ca-certificates/my-ca.crt
RUN update-ca-certificates
USER 10001:10001
```

```sh
docker build -t triple-c-web:ca -f Dockerfile.ca /path/to/a/directory/with/both
```

Then in `compose.yml`, give `web` the line `image: triple-c-web:ca` and remove its `build: .`.
Rebuild this image after every update of the service.

This covers the provider only. For a database with TLS from a private authority, mount its
certificate and add `?sslmode=verify-full&sslrootcert=/path/to/ca.crt` to the database URL.

## Backups

Back up two things, **and keep them apart**: together they reveal every stored secret.

1. The database:

   ```sh
   docker compose exec -T db pg_dump -U tcw -d tcw -Fc > tcw-$(date +%F).dump
   ```

2. The master key, `secrets/master_key`, once: it does not change.

To restore, with the same master key:

```sh
docker compose stop web
docker compose exec -T db pg_restore -U tcw -d tcw --clean --if-exists < tcw-2030-01-01.dump
docker compose start web
```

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

`cargo test --locked -- --include-ignored` also signs in through a real Authentik, which it starts
in containers and removes again. It needs Docker on Linux, about 3.5 GB of free memory and some
minutes.

To run the service on your machine, use `TCW_PUBLIC_URL=http://localhost:8080`; the provider then
needs `http://localhost:8080/auth/callback` as a redirect URI.
