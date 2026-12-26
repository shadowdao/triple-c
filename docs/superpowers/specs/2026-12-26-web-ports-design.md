# Web ports: a page that runs on a system, in the browser

Status: the user asked for this on 2026-12-25 and decided the addresses: one level below a base name, behind the existing reverse proxy, with a wildcard certificate. Decisions marked **(mine)** are for them to check.
*Verified* means read in the code (file and line at commit e01cd8d5) or tried on 2026-12-25; *assumed* means neither. [What was tried](#what-was-tried) says how.

## Why

Claude starts a dev server on a system, and nobody can look at it: it listens on that system's `localhost`, and nothing there is open to the network. That stays so. The service passes the page on, to its owner alone.

## In short

1. At a system, **Ports** lists what listens there. "Give it an address" makes `https://NAME.triple-c.example.com` for one port, with a random name.
2. "Open" leads to it in a new tab. The service hands the browser a one-time code, which becomes a cookie for that one address.
3. Each request there is checked (signed in, still the owner, port still open, allowed by the settings) and goes through the system's connection to the program, which believes that it was called as `localhost`.

`TCW_PORTS_DOMAIN` is the base name, normally the service's own. **Without it the feature is off**, and no answer to any host name changes.

| Term | Meaning |
|---|---|
| base | the name below which ports have theirs, such as `triple-c.example.com` |
| port address | `NAME.base`: 26 characters of a-z and 2-7, so 130 random bits |
| program | whatever listens on the port. **It is hostile**: Claude wrote it, or it came with a package |

## 1. Security

### What a hostile page on a sibling name can do to the service

All names below one registered domain are the [same site](https://developer.mozilla.org/en-US/docs/Glossary/Site), so `SameSite` protects nothing here. Other locks have to hold:

| | Finding | Change |
|---|---|---|
| Session cookie, read or replaced | **Holds.** `__Host-`, `HttpOnly`, for one host only (`auth/session.rs:316,376`). Chromium sends it to no sibling and refused three ways to plant one (*tried*). Two cookies of that name count as none (`:347`), and names are trimmed of ASCII blanks only (`:340`) | none |
| Changes (POST, PUT, DELETE) | **Holds.** Exactly one `Origin`, equal to the public URL's (`auth/mod.rs:225,239`) | none |
| WebSockets | **Holds.** The same check for whatever asks for an upgrade (`:225`) | none |
| **GET with the user's session** | **Does not hold.** `needs_origin` leaves GET out. A page on a sibling can make the browser send one *with the cookie* (*tried*: `fetch`, image, frame). It cannot read the answer, since the service sends no CORS header and forbids frames. But the request is carried out: it keeps an idle session alive (`auth/session.rs:132`), writes to the activity log (`routes/notes.rs:255`, export), takes the user's places in the database, and how long a search of the notes takes can be measured | **`guard` refuses a request with a session if `Sec-Fetch-Site` is there and is neither `same-origin` nor `none`** |
| API tokens, `/mcp`, `/connect` | **Hold.** They need an `Authorization` header, for which a browser asks first with `OPTIONS`, and that is refused. `/mcp` and `/connect` refuse any `Origin` or `Cookie` (`auth/terminal.rs:108`, `routes/connect.rs:97`) | none |
| CSP | **Holds.** `'self'` is the exact origin (`routes/mod.rs:1140`). No page has to load, frame or send a form to a port address, so it stays as strict | none |
| Service worker | **Holds.** One can be registered and spoken to from its own origin only | none |
| Windows | A page can open one of the service's and keep a handle to it, as any website can today. Chromium may also put pages of one site into one process | All pages get `Cross-Origin-Opener-Policy: same-origin` (only `/finish` has it, `routes/mod.rs:1172`) and `Origin-Agent-Cluster: ?1`; answers of `/api` get `Cross-Origin-Resource-Policy: same-origin`, for browsers that do not send `Sec-Fetch-Site` |
| Any host name | The router looks at no `Host`. With a wildcard the service would answer on every name | Host routing, section 3 |

The guard's change helps today already: any other host below the same registered domain can send such requests now. It comes first, and applies without the feature too. Links from other sites and the way back from the provider still work: all pages are public routes, and only `/api` needs a session (*verified* in `routes/mod.rs`).

### What a shared domain still costs

No code of ours can prevent these. They belong into the README, and **into the choice of the base**:

- **Other services at `*.example.com` get a same-site neighbour that is hostile.** Where one relies on `SameSite` alone, a page on a port can act there with the user's session.
- **Cookies that others set for all of `example.com` reach port addresses** (*tried*), such as those of a sign-in in front of several services. The service holds them back from the program (below). A page's script can still read those that are not `HttpOnly`.
- **A page's script can set cookies for the base**, many and large, until the proxy refuses requests to the service for their size. Only that browser is affected; clearing the cookies of the site helps. 400 small ones did not push the session cookie out of Chromium (*tried*); others were not tried.
- Password managers may offer passwords of the whole domain on a port's page.

A registered domain for ports alone avoids all four, and is the advice for work. At home the user has decided otherwise. Every hostile page is one from the user's *own* system: nobody else's leads there without a click on a link.

### How the sign-in reaches a port address

The browser must hand over something once, since the session cookie does not go there.

| | Cost |
|---|---|
| Code in the query | It is in the logs of the proxy, in the history, and perhaps in a `Referer` |
| Form that posts the code | In no log. But the service's `form-action 'self'` would have to allow all port addresses |
| **Code in the fragment (chosen)** | Needs JavaScript, as the service does anyway. A browser sends a fragment to nobody, and `/finish` uses this way already |

1. "Open" is an ordinary link, in a new tab without an opener, to the service's own page `/port#NAME`. So no pop-up blocker is in the way.
2. That page asks `POST /api/ports/{name}/enter`, with session and `Origin`. The service checks that the port is the user's, and answers with `https://NAME.base/.triple-c/enter#CODE/path`.
3. The page there is the service's, not the program's. It takes the code out of the address, posts it to its own origin, gets the cookie, and goes on to the path, which must be on the same origin.
4. The cookie is `__Host-tcw-port`: `Secure`, `HttpOnly`, `SameSite=Lax`, 256 random bits.

- **The code** is 256 random bits, stored as a hash, for one port and one session. It is good once (`DELETE ... RETURNING`), for 60 seconds, and only at its own address with that address as `Origin`.
- **The cookie's row** names the port and the *session*, with a foreign key that deletes it together with the session. So signing out, ending somebody's sessions, blocking and expiry end it without code of their own. One row for each port and session.
- **It ends too** when the port is closed, the system is stopped, disconnected, deleted or belongs to somebody else, or the setting says off.
- **How soon:** an answer of the database is used for 10 seconds, as an attached terminal is looked at every 10 (`TerminalTiming`). Closing a port forgets it at once. Blocking, stopping and deleting also cut the system's connection, and all that runs through it. If the database cannot be asked, 30 seconds.
- **No request to a port counts as use of the session.** A page that polls would keep it alive for ever. After 12 hours without the service's own pages one signs in again.
- **Without a good cookie** a page's address leads (303) to `/port#NAME/path` at the service, which hands out a new one, after a sign-in if need be, and comes back. Everything else gets 401. An unknown name gets the same two answers, so nobody can find out which exist. Twice within 10 seconds, the page stops and shows a button instead of going round in circles.
- **Accepted:** an owner can give their own code away within its minute. It opens their own port, which their system could publish in other ways too.

### Between browser and program

| From the browser | |
|---|---|
| Our cookie, and every cookie that is not the port's | Removed. **Which are foreign the service knows by itself:** a cookie that reaches the *service's* address and is not its own was set for a parent domain. Their names (up to 64) are noted when a code is handed out, and held back for that cookie's life |
| `Authorization` with `tcwt_` or `tcwm_` | 400. Any other is the program's |
| `Host`, own `Origin`, own `Referer` | Rewritten, section 4 |
| `Forwarded`, `X-Forwarded-*`, `X-Real-IP`, `Via`, `Expect`, hop-by-hop headers | Removed |
| From another origin | Only what a click on a link does: a GET of a whole page. All else 403, by `Sec-Fetch-Site`, `-Mode`, `-Dest` and `Origin`. Otherwise one hostile port could use the others of the same person. A WebSocket needs the exact `Origin`: Chromium sends no `Sec-Fetch-*` with it (*tried*). Browsers without these headers, before March 2023, get a page that says so |
| A script for a service worker (`Service-Worker: script`) | 403, see below |
| `/.triple-c/` | The service's own; never reaches a program |

| From the program | |
|---|---|
| `Set-Cookie` | `Domain` is taken out. One without a name, or whose name begins with `__Host-tcw`, is dropped |
| `Clear-Site-Data` | Dropped. `"cookies"` empties the whole registered domain: one answer from a sibling signed the user out of the service (*tried*, and [documented](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Clear-Site-Data)) |
| `Strict-Transport-Security`, `Alt-Svc`, `Service-Worker-Allowed`, hop-by-hop headers | Dropped. The service sets the first as it does for itself |
| `Location` | Section 4 |
| Everything else, its CSP too | Passed on |

**No service workers (mine).** One stays in the browser after the port was closed, could take the code on its way in, and goes on asking the service from a sibling name. The cost: offline apps, and mocks such as MSW, do not work there.

**Names are never used again.** Closing a port and opening it again makes a new one. As long as it is open it keeps its name, also over a restart of the system, so what an app stored in the browser is still there.

**Not covered:** a foreign cookie that is set later, or for certain paths only, is passed on until the next "Open".

## 2. Who may open

Only the owner. An admin sees in the activity log that ports were opened, and reaches none.

*A team, later:* a table of ports and teams; the check in `ports::admit` then asks "owner, or member of a team it is shared with", by the rule for shared secrets. The cookie's row already belongs to a session and not to the owner, so nothing else changes. It needs its own decision: a shared page runs its owner's code in a colleague's browser.

## 3. Host routing and HTTP

**Before the router, and before any other layer,** `hosts::called` puts each request into one of four classes. Only `Host` counts, never `X-Forwarded-Host`:

| Host | Goes to |
|---|---|
| the public URL's | the service |
| a port's name, one label below the base | the ports, and never the service |
| anything else below the base, also with a dot at the end | 404; only `/connect` and `/mcp` answer, which take no cookie, in case systems call there |
| anything else, or none (health check, `localhost`) | the service, as today |

Two `Host` headers, or an absolute address in the request line with another host, are a 400. The public URL's host cannot look like a port's name: the service does not start then.

- **Smuggling.** hyper reads each request and writes a new one; nothing is copied through. With both `Transfer-Encoding` and `Content-Length` it drops the second, and refuses two different lengths (*read* in hyper 1.13.1, `proto/h1/role.rs`). Each request gets a connection of its own to the program, and **each answer closes the proxy's connection**. So a program's broken answer can spoil only its own. Upgrades other than `websocket` are not passed on, `h2c` least of all; `CONNECT` and `TRACE` are refused.
- **Headers:** 32 KiB and 100 of them each way; more is 431, or 502 from the program. HAProxy's own limit is 16 KiB.
- **Bodies** stream both ways with no limit on their size. Each piece waits until the other side takes it.
- **Server-sent events and WebSockets** may be silent for an hour. The service cuts ordinary connections after 2 minutes (`serve.rs:45,485`); those of ports leave that rule once they are let in. After an upgrade bytes are copied and not looked at.
- **HTTP/1.1** towards the program. Browsers may speak HTTP/2 to the proxy.
- The service's own pages here (not connected, nothing listens, too much open) are fixed texts without a script.

## 4. Apps that insist on being localhost

**The program sees `Host: localhost:PORT`, and its own origin as `http://localhost:PORT`** in `Origin` and `Referer`. The other way, passing the real name on, was tried beside it:

| Tried, with hot reload over WebSockets | As `localhost` | With the real name |
|---|---|---|
| Vite 8.4.6 | works | 403 |
| Next.js 16.5.3, with a server action | works | page loads, no hot reload, no action |
| webpack-dev-server 6.4.1 | page works; hot reload with one setting | 403 |
| Django 6.1.4, form with CSRF token | works | 400 |

- Vite accepts [`localhost` and IP addresses](https://vite.dev/config/server-options); Next.js [checks `Origin`, or else `Referer`](https://nextjs.org/docs/app/api-reference/config/next-config-js/allowedDevOrigins); webpack [allows `localhost`](https://webpack.js.org/configuration/dev-server/); Django compares [`Origin` with `Host`](https://docs.djangoproject.com/en/6.0/ref/csrf/) and allows [`localhost` while debugging](https://docs.djangoproject.com/en/6.0/ref/settings/).
- webpack's page calls the port number of the server itself. The README gives the setting: `client: { webSocketURL: "auto://0.0.0.0:0/ws" }`.
- **`Location`** to `http(s)://localhost`, `127.0.0.1` or `[::1]` with the same port becomes the port address. Bodies are never changed.
- No `X-Forwarded-*` is added: Next.js would compare it with the rewritten `Origin` (*assumed*).
- **What does not work:** addresses that an app builds into its pages from `Host`, sign-ins that must return to `localhost`, and a page that calls another port. For the last, the dev server's own proxy helps.

**`::1` matters.** Vite listened on `[::1]` alone (*tried*). `dial` reaches that through `socat`, which it ends after 90 seconds (`agent.rs:68,557`). For ports it lives up to 24 hours. When the stream closes, its input does, and it ends.

## 5. Ports of Docker inside a system

*Read:* the workspace is a container on the VM's Docker bridge (`web/proxmox/guest/triple-c-guest:385`), and uses the VM's Docker through its socket. `docker run -p 3000:3000` therefore opens the port on the VM, and `dial` reaches the workspace's `localhost` only.

**Later, not now (mine).** There is a way without any code, which was tried with two small containers: a container that shares the workspace's network is on its `localhost`.

- `docker run --network container:workspace ...`, or `network_mode: "container:workspace"` in a compose file
- or in a terminal: `socat TCP-LISTEN:3000,bind=127.0.0.1,fork TCP:GATEWAY:3000`, with the gateway from `ip route`

| For later | Cost |
|---|---|
| `socat` to the bridge's gateway, started by the service | No new connector. Misses ports on the VM's own loopback, and one process for each request |
| **A new kind of stream in the connector (preferred then)** | Two bytes of port number and never an address; the connector connects to the VM's `127.0.0.1` only, and not to the agent's port. Needs new connectors on all systems. An old one refuses the kind already (`mux/src/lib.rs:708`) |

## 6. Limits and memory

The bounds in `memory.rs` add up to 2044.3 of 2048 MiB. One port connection, in the worst case, in KiB:

| | Heap | |
|---|---|---|
| each request that is there, also while it waits | 240 | `PLAIN` 176, and 64 for its head |
| each that has a stream, on top | 1408 | `STREAM` 960; 448 for the WebSocket to the agent, pipes, both HTTP sides and the answer's head |
| each socket, in the kernel | 320 | `SOCKET` |

A quarter for fragmentation comes on the heap, as everywhere:

- 200 requests: 200 × (240 × 1.25 + 320) KiB = **121.1 MiB**
- 64 of them with a stream: 64 × 1408 × 1.25 KiB = **110.0 MiB**
- what is known of 200 cookies, with the names held back: 2 MiB × 1.25 = **2.5 MiB**
- together **233.6 MiB**, so the sum becomes **2277.9 MiB**

**The container's limit rises by 256 MiB, from 2048 to 2304.** 26 MiB stay free. An installation without the feature uses none of it and can keep `2g`. With `TCW_PORTS_DOMAIN` the service reads its cgroup's limit at the start and warns if it is lower.

| | At most | Why |
|---|---|---|
| With a stream, in all | 64 | the memory |
| for each person | 16 | four people at their limit fill it; the fifth waits |
| for each system | 12 | leaves 52 of the 64 places on its connection (`mux`, `MAX_STREAMS`) for terminals and calls |
| There at once, with those that wait | 200, 100 for each person | a browser sends up to 100 at once over HTTP/2, and Vite's pages have hundreds of files |
| Wait for a stream | 30 seconds, then 503 | |
| Open ports for each system | 20 | |

- **Apart from everything else.** Port streams are not among the 482 and 80 of `hub.rs`, port requests leave the 128 ordinary connections once they are let in, and at most 1 question of theirs is in the database, which has 5 connections in all. So the worst that ports can do to pages and terminals is to be slow themselves.
- **The 32 connections of an address** hold for whoever is not known. Only a cookie that was good within the last minute goes past them.
- **On the shared connection** yamux takes turns: a terminal's output waits behind at most one frame of 16 KiB for each stream that sends, so 192 KiB for 12, and what the buffers hold. At 2 MiB a second that is about 0.1 s (*calculated*). Task 6 measures it. If a key's echo then takes more than 250 ms in the median, 12 becomes 6. A slow uplink stays slow: at 200 KiB/s it is a second.

## 7. Page, API, log, setting

**Ports** is a part of each system on `/terminal`: what listens, and what has an address. For each: port, address, "Open", "Copy address", "Close". A port that nothing listens on yet can be typed. It is looked up when the part is opened and on "Look again", never by itself. On a phone each port is a block with its buttons below one another; it has to fit 320 px.

Making an address and closing it are changes with a click of their own (`isTooSoon`), never something that a link can do.

| Route | |
|---|---|
| `GET /api/systems/{id}/ports` | as now, with `open` and `web` (whether, and why not) in addition |
| `POST /api/systems/{id}/ports` | `{port}`; the address, also if there is one already |
| `DELETE /api/systems/{id}/ports/{port}` | closes it |
| `POST /api/ports/{name}/enter` | `{path}`; where to go, with a code |

All need a session. **No API token (mine):** they are for what admins manage, and a port belongs to a person.

**Activity log:** `open_port`, `close_port`, `enter_port` with system and port number; the last not again within 10 minutes from the same network, as with terminals. Never a path, a name, or what was sent.

**The setting "Web ports"** is `off` or `allowed`, for everybody, a user or a system, and an admin can enforce it. `allowed` if nobody chose (mine), since the operator has switched the feature on. `off` counts for open pages too, within 10 seconds.

## 8. What an operator sets up

1. **DNS:** `*.triple-c.example.com` leads to the proxy. A wildcard covers one level, which is all that is used.
2. **A certificate** for `*.triple-c.example.com` *and* `triple-c.example.com`. Let's Encrypt gives wildcards [through DNS only](https://letsencrypt.org/docs/challenge-types/). No name of a port gets into the public certificate logs.
3. **A rule in the proxy** that passes the host on unchanged, with a backend of its own: hot reload may be silent for long, and a page that loses it often loads anew. HAProxy, to be added to the README's present example; the whole was checked with `haproxy -c` (3.2), not run:

```haproxy
frontend https
    option clitcpka            # finds clients that went away without a word
    clitcpka-idle 30s
    clitcpka-intvl 10s
    clitcpka-cnt 3
    acl is_port req.hdr(host),host_only,lower -m end .triple-c.example.com
    # The limit on /auth/ is for the service: apps have such paths too.
    http-request track-sc0 src if auth !is_port
    http-request deny deny_status 429 if auth !is_port { sc_http_req_rate(0) gt 50 }
    use_backend triple_c_ports if is_port

backend triple_c
    option httpchk
    http-check send meth GET uri /healthz ver HTTP/1.1 hdr Host triple-c.example.com

backend triple_c_ports
    option http-server-close
    timeout server 1h          # server-sent events
    timeout tunnel 1h          # WebSockets
    server web 127.0.0.1:8080
```

4. **A web application firewall** refuses what dev apps do every day: source code in answers, SQL in requests. Port addresses need an exception from its rules, not the service. The limits for each address have to allow hundreds of requests for one page.
5. **Health check:** `/healthz` with the service's own name, or without one. On a port's name it belongs to the program.
6. **No sign-in in front** of port addresses that sets cookies for the whole domain; it is not needed.
7. `mem_limit: 2304m`, then `TCW_PORTS_DOMAIN`.

## 9. How it is tested

- **Rules** as plain functions: hosts, cookies, headers, origins, with tables of cases.
- **The whole way** with the stand-in systems of `tests/common`, whose program sends what a test wants: broken lengths, cookies, silence, an upgrade.
- **A hostile sibling in a real browser.** Chromium gets `--host-resolver-rules="MAP *.example.com 127.0.0.1"` and a certificate made for the test, which it is told to ignore. So `__Host-`, `Secure`, `SameSite` and `Sec-Fetch-*` are the real ones, without DNS and without a wildcard certificate. The page tries everything in the table of section 1.
- **HAProxy** as in the README, with a certificate of its own, a silent WebSocket and silent events for 90 seconds.
- **Vite, Next.js, webpack and Django**, pinned, by hand: `web/e2e/ports/run.sh`.

## It would be a failure if

- anybody but the owner saw anything of a port, or the owner after signing out,
- a program got a cookie, code or token of the service, or ended the user's session,
- a page on a port did something at the service, or at another port, in the user's name,
- a route of the service answered on a port's name, or a program on the service's,
- a terminal hung because a page loads,
- an installation without a base name noticed anything but the stricter check and headers of section 1.

## Left out

Sharing; ports of Docker (section 5); raw TCP (the table says only which port of which system, and `dial` carries any bytes, so nothing is in its way); service workers; pages that use two ports; names that one can choose; HTTP/2 and gRPC to the program; connections to the program that are used again, which would make large pages faster; a second connection to the system for bulk; rewriting of bodies; a list of all open ports for admins.

## What was tried

In a throwaway directory, removed since: a small HTTPS proxy with the rules of sections 1 and 4 in place of the service, headless Chromium 161, and the four dev servers. A page on a sibling name sent requests, planted cookies and cleared data. Two containers of `alpine` shared a network.

**Not verified:** Firefox and Safari; the real connector and its speed; HAProxy's timeouts with silent events; whether opening terminals in tabs of their own bears the new `Cross-Origin-Opener-Policy` (a test decides: if not, `/terminal` goes without it); that every program ends when `socat` does; the 448 KiB, which task 3 measures.
