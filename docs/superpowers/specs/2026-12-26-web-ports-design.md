# Web ports: a page that runs on a system, in the browser

Status: revised on 2026-12-26 after an independent check. The user asked for this on 2026-12-25 and decided the addresses: one level below a base name, behind the existing reverse proxy, with a wildcard certificate. Decisions marked **(mine)** are for them to check.
*Verified* means read in the code (file and line at commit e01cd8d5) or tried, by the author or in the check; *assumed* means neither. [What was tried](#what-was-tried) says how.

## Why

Claude starts a dev server on a system, and nobody can look at it: it listens on that system's `localhost`, and nothing there is open to the network. That stays so. The service passes the page on, to its owner alone.

## In short

1. At a system, **Ports** lists what listens there. "Give it an address" makes `https://NAME.triple-c.example.com` for one port, with a random name.
2. "Open" leads to it in a new tab. The service hands that browser, and no other, a one-time code, which becomes a cookie for that one address.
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
| **GET with the user's session** | **Does not hold.** `needs_origin` leaves GET out. A page on a sibling can make the browser send one *with the cookie* (*tried*: `fetch`, image, frame). It cannot read the answer, since the service sends no CORS header and forbids frames. But the request is carried out: it keeps an idle session alive (`auth/session.rs:132`), writes to the activity log (`routes/notes.rs:255`, export), takes the user's places in the database, and how long a search of the notes takes can be measured | **`guard` refuses a request with a session if `Sec-Fetch-Site` is there and is neither `same-origin` nor `none`**. It is for what needs no `Origin` (GET and HEAD): WebSockets and changes have the exact check already |
| API tokens, `/mcp`, `/connect` | **Hold.** They need an `Authorization` header, for which a browser asks first with `OPTIONS`, and that is refused. `/mcp` and `/connect` refuse any `Origin` or `Cookie` (`auth/terminal.rs:108`, `routes/connect.rs:97`) | none |
| CSP | **Holds.** `'self'` is the exact origin (`routes/mod.rs:1140`). No page has to load, frame or send a form to a port address, so it stays as strict | none |
| Service worker | **Holds.** One can be registered and spoken to from its own origin only | none |
| Starting a sign-in | `GET /auth/sign-in` is public and has a limit for everybody together. Images on any page can use it up, today too | 403 if `Sec-Fetch-Dest` is there and is not `document` |
| **What a browser loads ahead** (found by the review of task 5; this table took "none" for the address bar alone) | **Did not hold.** With [speculation rules](https://developer.mozilla.org/en-US/docs/Web/API/Speculation_Rules_API) any page makes Chromium send a GET without a click, *with the cookie* and with `Sec-Fetch-Site: none`, as if somebody had typed the address (*tried*). The export was written and the session counted as used, `/auth/sign-in` ran unseen to a new session, and the program at another port was asked | **Whatever has `Sec-Purpose` gets 403**, which Chromium sends with these and no page can leave out: at the service on every path, at a port unless the browser says `same-origin`. Chromium says "none" also for a page's own speculation rules, so those do nothing there, which costs only speed. The pages themselves too, or one that is loaded ahead would ask for its data and be refused. The browser then drops it, and loads it in the ordinary way when somebody goes there (*tried*) |
| Windows | A page can open one of the service's and keep a handle to it, as any website can today. Chromium may also put pages of one site into one process | All pages get `Cross-Origin-Opener-Policy: same-origin` (only `/finish` has it, `routes/mod.rs:1172`) and `Origin-Agent-Cluster: ?1`; answers of `/api` get `Cross-Origin-Resource-Policy: same-origin`, for browsers that do not send `Sec-Fetch-Site`. Terminals in tabs of their own bear it: an empty tab that is sent on later, and one found again by its name (*tried in Chromium* with copies of what `terminal.js` does) |
| Any host name | The router looks at no `Host`. With a wildcard the service would answer on every name | Host routing, section 3 |

The guard's change helps today already: any other host below the same registered domain can send such requests now. It comes first, and applies without the feature too. Links from other sites and the way back from the provider still work: all pages are public routes, and only `/api` needs a session (*verified* in `routes/mod.rs`).

### What a shared domain still costs

No code of ours can prevent these. They belong into the README, and **into the choice of the base**:

- **Other services at `*.example.com` get a same-site neighbour that is hostile.** Where one relies on `SameSite` alone, a page on a port can act there with the user's session.
- **Cookies that others set for all of `example.com` reach port addresses** (*tried*), such as those of a sign-in in front of several services. The service holds them back from the program (below). A page's script can still read those that are not `HttpOnly`.
- **A page's script can set cookies for the base**, many and large, until the proxy refuses requests to the service for their size. Only that browser is affected; clearing the cookies of the site helps. **It can also sign the person out of the service in this browser:** 700 cookies with `Secure` pushed the session cookie and those of other ports out of Chromium (*tried* by the review of task 5; 400 did not). Signing in again helps.
- Password managers may offer passwords of the whole domain on a port's page.

A registered domain for ports alone avoids all four, and is the advice for work. At home the user has decided otherwise. Every hostile page is one from the user's *own* system: nobody else's leads there without a click on a link.

### How the sign-in reaches a port address

The browser must hand over something once, since the session cookie does not go there.

| | Cost |
|---|---|
| Code in the query | It is in the logs of the proxy, in the history, and perhaps in a `Referer` |
| Form that posts the code | In no log. But the service's `form-action 'self'` would have to allow all port addresses |
| **Code in the fragment (chosen)** | Needs JavaScript, as the service does anyway. A browser sends a fragment to nobody, and `/finish` uses this way already |

**The code must stay in the browser that asked.** The service notes in that browser which cookies are foreign (below). Were the code good in another one, Mallory could send Bob a link with a code for *her* port, made in an empty browser: Bob's browser would then send its cookies for all of `example.com` to her program, the `HttpOnly` ones too. So the way begins and ends at the port's address, and a cookie there holds it together:

1. "Open" is an ordinary link, in a new tab without an opener, to `https://NAME.base/.triple-c/open`. So no pop-up blocker is in the way. Any page's address without a good cookie does the same.
2. The answer sets `__Host-tcw-ask-XXXXXXXX`: 256 random bits for 10 minutes, `HttpOnly`. It leads (303) to the service's page `/port#NAME.HASH/path`, with the cookie's SHA-256. This asks no database, and is the same for names that do not exist.
3. That page takes it out of the address and asks `POST /api/ports/{name}/enter`, with session and `Origin`. The service checks that the port is the user's, and answers with `https://NAME.base/.triple-c/enter#CODE/path`. The hash is saved with the code.
4. The page there is the service's, not the program's. It takes the code out of the address and posts it to its own origin. The service wants an `ask` cookie that fits the hash, and sets `__Host-tcw-port`: `Secure`, `HttpOnly`, `SameSite=Lax`, 256 random bits. The page goes on to the path if that is still on the same origin.

- **Several tabs at once:** each `ask` cookie has a name of its own (8 random characters), so none takes the place of another. If the browser brings one already, that one is used again and lengthened, so a browser has as many as tabs that began at the same moment. Only a whole page gets one (`Sec-Fetch-Dest: document`, or a browser without that header); all else at `/.triple-c/open` is 403. Otherwise a neighbour could fill the browser with them by `fetch`, 120 at once (*tried*). The code is what is good once, not the `ask` cookie.
- **After a sign-in:** `/port` keeps name, hash and path in its tab's `sessionStorage` and signs in with `return_to=/port`. Never in the query: that is 512 bytes at most (`routes/sign_in.rs:29`), and in the proxy's log. It does not go to the provider by itself but shows "Sign in", because ten tabs that do would spoil each other's sign-in, which has one cookie (`:28`). The other tabs go on by themselves when somebody looks at them. If more than 10 minutes went by, step 4 fails and the tab begins again, now signed in.
- **Can a sibling plant an `ask` cookie?** Not with `__Host-` in front: browsers refuse that with a `Domain`, and a page can set one only for its own host. A script *at that port's address* could, but it runs only in browsers that were let in there. The service takes only the whole name, compares the value's hash, and reads it as strictly as its own. On `http://localhost`, for development, there is no `__Host-`, and so no such protection.
- **The hash is a secret too,** since whoever knows it can ask for a code that fits Bob's browser. It is only ever in fragments and in that tab.
- **The code** is 256 random bits, stored as a hash, for one port, one session and one browser. It is good once (`DELETE ... RETURNING`, also when the browser does not fit), for 60 seconds, and only at its own address with that address as `Origin`.
- **The cookie's row** names the port and the *session*, with a foreign key that deletes it together with the session. So signing out, ending somebody's sessions, blocking and expiry end it without code of their own. Each browser start may make several rows at once, one for each tab; the 20 newest for each port and session stay.
- **It ends too** when the port is closed, the system is stopped, disconnected, deleted or belongs to somebody else, or the setting says off.
- **How soon:** an answer of the database is used for 10 seconds, as an attached terminal is looked at every 10 (`TerminalTiming`). Closing a port forgets it at once, throws away an answer that is still on its way, and ends open connections. The end of all cookies of a system is part of `systems::revoke_all` and of saving that it stopped (`machines/power.rs:211`), so disconnecting, deleting and an undone creation have it too. Blocking, stopping and deleting also cut the system's connection, and all that runs through it. If the database cannot be asked, 30 seconds.
- **No request to a port counts as use of the session,** nor does `enter`, which `/port` asks for by itself. A page that polls would keep it alive for ever. After 12 hours without the service's own pages one signs in again.
- **Without a good cookie** a page's address leads (303) the way above and comes back to the same path, up to 2 KiB. What an app has behind `#` is lost then. Everything else gets 401. An unknown name gets the same two answers, so nobody can find out which exist. `/port` counts its tries in the tab: at the third within 10 minutes it stops and shows a button instead of going round in circles, however slow they are.
- **Where a path may lead:** it begins with one `/`, has no `\`, blank or control character (the rule of `is_local`, `routes/sign_in.rs:336`), and does not begin with `/.triple-c/`; else it is `/`. `/\evil.example/` and `/<tab>/evil.example/` lead to another host (*tried*). `enter.js` compares the origin once more, since it also gets paths that the service never saw.
- **Guessing and noise:** what has not the form of a cookie or code asks nobody. For the rest there is a limit like that of `/mcp` (`AgentLimit`, an instance of its own): 30 wrong ones in 10 minutes for each address, and the same wrong one counts once, or a forgotten tab that polls after a sign-out would shut its owner out. One that was good within the hour, or was just handed out, is never held up. Only good answers are remembered, so strangers cannot push them out.

### Between browser and program

| From the browser | |
|---|---|
| Our cookie, and every cookie that is not the port's | Removed. **Which are foreign the service knows by itself:** a cookie that reaches the *service's* address and is not its own was set for a parent domain. Their names (up to 64) are noted when a code is handed out, and held back for the life of the cookie that comes of it. A cookie without a name (`Cookie: value`) is dropped, since it cannot be recognised |
| `Authorization` with `tcwt_` or `tcwm_` | 400. Any other is the program's |
| `Host`, own `Origin`, own `Referer` | Rewritten, section 4 |
| `Forwarded`, `X-Forwarded-*`, `X-Real-IP`, `Via`, `Expect`, hop-by-hop headers | Removed |
| From another origin | Only what a click on a link does: a GET of a whole page. All else 403, by `Sec-Fetch-Site`, `-Mode`, `-Dest` and `Origin`. Otherwise one hostile port could use the others of the same person. A WebSocket needs the exact `Origin`: Chromium sends no `Sec-Fetch-*` with it (*tried*). Browsers without these headers, before March 2023, get a page that says so |
| A script for a service worker (`Service-Worker: script`) | 403, see below |
| `/.triple-c/` | The service's own; never reaches a program |

| From the program | |
|---|---|
| `Set-Cookie` | `Domain` is taken out. One without a name, or whose name begins with `__Host-tcw`, is dropped |
| **Orders to a proxy** | Dropped, by the rule below |
| `Cache-Control`, `Expires`, `Pragma` | Replaced, see below |
| `Clear-Site-Data` | Dropped. `"cookies"` empties the whole registered domain: one answer from a sibling signed the user out of the service (*tried*, and [documented](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Clear-Site-Data)) |
| `Strict-Transport-Security`, `Alt-Svc`, `Service-Worker-Allowed`, `NEL`, `Report-To`, hop-by-hop headers, trailers | Dropped: most of them stay in the browser after the port was closed. The service sets the first as it does for itself |
| `Location` | Section 4 |
| Everything else, its CSP too | Passed on |

**Orders to a proxy.** Some headers are not for the browser: nginx answered `X-Accel-Redirect` of a stand-in program with a file from an `internal` place of its own (*tried*). There are many of them, and each proxy has others. Three ways:

| | Cost |
|---|---|
| List of the known ones | Misses the next one |
| Allow list | Misses nothing. But apps read headers of their own: `X-Total-Count`, `HX-Redirect`, `x-action-redirect` and more of each framework. They would fail without a word, and each new framework needs a new version of the service |
| **A rule on the name, and one in the proxy (chosen)** | A few harmless headers get lost, such as `X-Cache` |

A header is dropped if its name has one of these in it: `accel`, `sendfile`, `send-file`, `reproxy`, `pagespeed`, `proxy`, `forwarded`, `cache`, `surrogate`, `cdn`, `edge-`, `lighttpd`, `litespeed`, `varnish`, `haproxy`, `envoy`, `akamai`, `fastly`, `cloudflare`, or begins with `cf-` or `x-amz`. One exception by its name: `x-middleware-cache`, which the client of Next.js reads. So variants are covered that nobody listed. What no rule on names can know is covered where the order would be obeyed: nginx ignores the whole family with `proxy_ignore_headers` (*tried*: the file is not delivered), which the README's example gets, and it tells operators of other proxies to switch such orders off for port addresses.

**Caching.** `Cache-Control: public, immutable` is usual for built files. A cache in front would give them to anybody, and the browser would show them after sign-out. So the service says it itself:

- pages and frames (`Sec-Fetch-Dest` `document`, `iframe`, `frame`): **`no-store`**. it is not kept on the disk, and a page that is loaded anew after signing out is not there. `no-cache` is not enough for that: browsers may show an old page on the way back without asking.
- everything else: **`private, no-cache`**, or `no-store` if the program said so. The browser keeps the file but asks each time, and after sign-out the answer is 401. `ETag` and `Last-Modified` pass, so the answer is mostly an empty 304.

It costs dev servers one small request for each file on each reload, where Vite marks its bundled dependencies as good for a year. Vite does answer with 304 (*read* in its source). **Accepted:** a page that is open stays on the screen until its next request, and "Back" can show one that was left some minutes ago from the browser's *memory*, in spite of `no-store` (*tried in Chrome 161*). Chrome would drop it if a cookie of that address changed, but signing out happens at another one, and no header forbids it. Whatever such a page asks for gets 401. Closing the tab helps. An operator's cache that is told to ignore `Cache-Control` must not be in front of ports; the README says so.

**No service workers (mine).** One stays in the browser after the port was closed, could take the code on its way in, and goes on asking the service from a sibling name. The cost: offline apps, and mocks such as MSW, do not work there.

**Names are never used again.** Closing a port and opening it again makes a new one. As long as it is open it keeps its name, also over a restart of the system, so what an app stored in the browser is still there.

**Not covered:** a foreign cookie that is set later, or for certain paths only, is passed on until the next "Open". One port's script can set cookies for the base, and so also *for another port of the same person*, after that one's "Open": it can choose the session of an app there, though it can read nothing. Only a domain on the [public suffix list](https://publicsuffix.org) would prevent that.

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

Two `Host` headers, or an absolute address in the request line with another host, are a 400. An absolute address without `Host` (HTTP/1.0) is judged by the address. If a trusted proxy says that a request to a port came over plain HTTP, a GET leads to https at the *same* name, and all else is 403, as `https_only` does for the service. The public URL's host cannot look like a port's name: the service does not start then.

- **Smuggling.** hyper reads each request and writes a new one; nothing is copied through. With both `Transfer-Encoding` and `Content-Length` it drops the second, and refuses two different lengths (*read* in hyper 1.13.1, `proto/h1/role.rs`). Each request gets a connection of its own to the program, and **each answer closes the proxy's connection**. So a program's broken answer can spoil only its own. Upgrades other than `websocket` are not passed on, `h2c` least of all, and a 101 that nobody asked for becomes a 502 (hyper takes any for an upgrade, *read*); `CONNECT` and `TRACE` are refused.
- **Headers:** 32 KiB and 100 of them each way; more is 431, or 502 from the program. HAProxy's own limit is 16 KiB.
- **Bodies** stream both ways with no limit on their size. Each piece waits until the other side takes it.
- **Server-sent events and WebSockets** may be silent for an hour. The service cuts ordinary connections after 2 minutes (`serve.rs:45,485`); those of ports leave that rule once they are let in. After an upgrade bytes are copied and not looked at.
- **A program has 2 minutes** until its answer begins: the first page of a dev server is compiled then. They begin anew with each piece of the request's body that is passed on, or a long upload would be cut off.
- **An ordinary answer in which nothing passes for 2 minutes ends;** the hour is for lasting ones alone. Otherwise 6 long polls in one tab would shut a person out of their other ports for that hour. A hostile page can still do it with answers that drip, to its own owner's ports only, until its tab or port is closed.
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
- what is known of 200 cookies, with the names held back, and of wrong ones: 3 MiB × 1.25 = **3.75 MiB**
- together **234.8 MiB**, so the sum becomes **2279.1 MiB**

**The container's limit rises by 256 MiB, from 2048 to 2304.** 25 MiB stay free, of which the heads of the 32 that wait (section below) can take 2.5. An installation without the feature uses none of it and can keep `2g`.

| | At most | Why |
|---|---|---|
| With a stream, in all | 64 | the memory |
| of those, lasting ones: WebSockets, and events (`text/event-stream`) | 36 | the other 28 are always for ordinary requests, which are short |
| for each person | 6 ordinary (12 before it was measured) and 12 lasting | every open tab of a dev server keeps one for ever. In one pool ten tabs would leave nothing to load a page with |
| There at once, with those that wait for a stream | 200, 112 for each person | a browser sends up to 100 at once over HTTP/2, and 12 lasting |
| Not let in yet, or waiting for one of those 112 | 32, up to 30 seconds | see below |
| Wait for a stream | 2 minutes, then 503 | the first requests may wait for a compiler |
| Open ports for each system | 20 | |

A system has one owner, so no limit for each system is needed until ports are shared; 46 of the 64 places on its connection (`mux`, `MAX_STREAMS`) are left for terminals and calls.

**Two cases that have to work:**

- *A Vite page of 400 files over HTTP/2.* The browser has 100 on their way, all fit, 6 at a time have a stream. At 50 ms each that is about 3 seconds. None is refused.
- *A browser that starts again with ten tabs of one port.* Ten ways through `/port` at once, ten `ask` cookies, ten codes, ten rows; whichever cookie the browser keeps is good. Then ten WebSockets, and 6 streams for the files. A thirteenth tab works, without hot reload (*read* in Vite's client: it writes an error and goes on if the first connection fails).

**Apart from everything else:**

- Port streams are not among the 482 and 80 of `hub.rs`. The one exception: which loopback a program listens on is a short call as others are, **one at a time and one in 2 seconds for each system**, for all its ports. Of its answer only the open ports are kept.
- Each connection takes one of 128 places before a byte is read (`serve.rs`, `Door::enter`). A port's request leaves them *before* the database is asked, if its cookie was good within the hour: then it takes one of its owner's 112, which gives no right to anything. All others, at most **32 in all**, wait within the 128, and more get 503. So 96 are left for the service, also if the database hangs.
- At most 1 question of ports is in the database, which has 5 connections in all; all requests with the same cookie share its answer.
- The 32 connections of an address hold for whoever is not known by such a cookie.
- After a restart of the service, or an hour of silence, nobody is known. A page that is loaded anew does not notice, since its first request comes alone. One that is open and asks for more than 32 files at once gets 503 for the rest.
- Five people can take all 64 streams, three all lasting ones, and two all 200 requests and the 32 that wait. That harms ports only, and the README says so.

**On the shared connection** yamux takes turns: a terminal's output waits behind at most one frame of 16 KiB for each stream that sends: 192 KiB for 12 downloads, 384 KiB if all lasting ones send too, and what the buffers hold. At 2 MiB a second that is 0.1 and 0.2 s (*calculated*). The rule was: if a key's echo takes more than 250 ms in the median, 12 becomes 6.

**Measured** in task 6, with 50 ms of delay: five rounds with 12 gave 244, 252 and three times 353 ms, so it is 6 now. **Five with 6 gave 171, 244 and three times 270 ms: better, and not surely below 250.** One short round with 1, 3, 6 and 12 downloads gave 97, 146, 171 and 235 ms. The calculation left out the connector's own send buffer, 256 KiB that Linux doubles (`connector/src/link.rs`, `SEND_BUFFER`): 468 KiB were waiting on the slowed line. Less in it that is not yet sent (`TCP_NOTSENT_LOWAT`) should help more than fewer streams (*not tried*), but that is a change of the connector, which this plan leaves out. The price of 6 is a slower page over a slow line: 300 files took 5.8 s and not 4. At 200 KiB/s the echo takes 2.6 s, and 3.3 to 3.6 with 12.

## 7. Page, API, log, setting

**Ports** is a part of each system on `/terminal`: what listens, and what has an address. For each: port, address, "Open", "Copy address", "Close". A port that nothing listens on yet can be typed. It is looked up when the part is opened and on "Look again", never by itself. On a phone each port is a block with its buttons below one another; it has to fit 320 px.

Making an address and closing it are changes with a click of their own (`isTooSoon`), never something that a link can do.

| Route | |
|---|---|
| `GET /api/systems/{id}/ports` | as now, with `open` and `web` (whether, and why not) in addition |
| `POST /api/systems/{id}/ports` | `{port}`; the address, also if there is one already |
| `DELETE /api/systems/{id}/ports/{port}` | closes it |
| `POST /api/ports/{name}/enter` | `{asked, path}`; where to go, with a code |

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
5. **One connection for both:** with one certificate a browser may send requests for the service and for ports over the same HTTP/2 connection. So the proxy has to choose by `Host`, never by SNI (the example does), and a page with 100 files on their way can hold up the same person's own pages for a moment. Two certificates avoid that.
6. **No cache** in front of port addresses. In nginx also `proxy_buffering off`, or events wait, and `proxy_ignore_headers X-Accel-Redirect X-Accel-Expires X-Accel-Limit-Rate X-Accel-Buffering X-Accel-Charset`.
7. **Health check:** `/healthz` with the service's own name, or without one. On a port's name it belongs to the program.
8. **No sign-in in front** of port addresses that sets cookies for the whole domain; it is not needed.
9. `mem_limit: 2304m`, then `TCW_PORTS_DOMAIN`.
10. **The way back** to an older version needs the new tables and their migration gone; the README gets the line for it, as for the features before.

## 9. How it is tested

- **Rules** as plain functions: hosts, cookies, headers, origins, with tables of cases.
- **The whole way** with the stand-in systems of `tests/common`, whose program sends what a test wants: broken lengths, cookies, silence, an upgrade.
- **A hostile sibling in a real browser.** Chromium gets `--host-resolver-rules="MAP *.example.com 127.0.0.1"` and a certificate made for the test, which it is told to ignore. So `__Host-`, `Secure`, `SameSite` and `Sec-Fetch-*` are the real ones, without DNS and without a wildcard certificate. The page tries everything in the table of section 1.
- **HAProxy** as in the README, with a certificate of its own, a silent WebSocket and silent events for 90 seconds.
- **Vite, Next.js, webpack and Django**, once by hand through the real service.

## It would be a failure if

- anybody but the owner saw anything of a port, or the owner after signing out (but for a page that is still on the screen, or in the memory of its tab for "Back"),
- a link that somebody sends made a browser give its cookies to that person's program,
- a program got a cookie, code or token of the service, or ended the user's session,
- a page on a port did something at the service, or at another port, in the user's name (but for cookies set for the base, section 1),
- a route of the service answered on a port's name, or a program on the service's,
- a terminal hung because a page loads,
- an installation without a base name noticed anything but the stricter check and headers of section 1.

## Left out

Sharing; ports of Docker (section 5); raw TCP (the table says only which port of which system, and `dial` carries any bytes, so nothing is in its way); service workers; pages that use two ports; names that one can choose; HTTP/2 and gRPC to the program; connections to the program that are used again, which would make large pages faster; a second connection to the system for bulk; rewriting of bodies; a list of all open ports for admins; a warning if the container's limit is too low; a script that starts the four dev servers.

## What was tried

In a throwaway directory, removed since: a small HTTPS proxy with the rules of sections 1 and 4 in place of the service, headless Chromium 161, and the four dev servers. A page on a sibling name sent requests, planted cookies and cleared data. Two containers of `alpine` shared a network. For the check and after it: nginx with `X-Accel-Redirect`, with and without `proxy_ignore_headers`; paths in Node; opening tabs under the opener policy in Chromium; "Back" to a page with `no-store`; many requests at once for `ask` cookies; `Sec-Fetch-Site` in Firefox 162, which sends it with WebSockets too.

**Not verified:** Safari; the opener policy and planted cookies in Firefox; the real connector and its speed; HAProxy's timeouts with silent events; that every program ends when `socat` does; the 448 KiB, which task 4 measures (the check counted about 420).
