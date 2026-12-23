# The connector

`triple-c-connector` runs on a system and connects it to the Triple-C web service. It dials out, so
nothing on the system listens on the network. The service then opens terminals through that
connection, which the connector joins to `triple-c-agent` on the same system.

It never gives up: if the network, the service or the agent is away, it tries again. Terminals run
under the agent, so they go on while there is no connection.

## Files

| File | |
|---|---|
| `<state>/config.json` | See below. Read once, at the start. |
| `<state>/agent-token` | What the agent wants to see. Read for each connection. |
| `<state>/credential` | Proves which system this is. The connector makes it, readable for its owner only. |
| `<run>/token` | Enrols the system once, within 30 minutes. Removed when the service has let the system in. |

`<state>` is `/var/lib/triple-c`, or what `--state-dir` says; `<run>` is `/run/triple-c`, or what
`--run-dir` says.

```json
{
  "url": "wss://triple-c.example.com/connect",
  "ca": "-----BEGIN CERTIFICATE-----\n…",
  "agent": "127.0.0.1:47900"
}
```

- `url` must begin with `wss://`. The certificate is always checked.
- `ca` is optional: certificates in PEM to trust besides the system's own.
- `agent` must be a loopback address.

If the configuration can never work, the connector ends with exit code 2.

**To enrol a system again** after it was disconnected in the service, remove `credential` and put a new
token in place. A token does not work with a credential that the service
has seen before.

## When there is no connection

The log (standard error) says why, and when the next attempt is. Every wait is up to half shorter or
longer than this, but never shorter than the service says. After a connection that lasted 30 seconds
they begin again with the first:

| | Wait |
|---|---|
| Network error, or any answer not listed here | 1 second, doubling up to 30 |
| `refused (401)` | 30 seconds, doubling up to 5 minutes |
| `refused (429)` | As long as the service says |
| The service is restarting | 1 second the first time, then as after a network error |
| The connector must be updated | 5 minutes |

401 means that the token or credential is not good, **or** that a proxy in front of the service does not pass
on WebSockets. The credential is therefore never removed because of it.

`RUST_LOG` can be one level, such as `debug`, which also shows when the agent cannot be reached.
Tokens and credentials are never logged.

## Building

In `web/`:

```bash
docker build -f connector/Dockerfile --output connector/dist .
```

This makes one static file for x86_64 in `connector/dist`. `triple-c-connect.service` is a systemd
unit for it.

The tests need PostgreSQL, like the service's: set `TCW_TEST_DATABASE_URL` and run `cargo test`. The
feature `insecure-test` also allows `ws://127.0.0.1`. Never install a build that has it.
