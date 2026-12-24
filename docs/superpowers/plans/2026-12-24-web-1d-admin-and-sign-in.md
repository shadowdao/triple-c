# Web Service 1d: Admin page for Proxmox, finishing a sign-in, browser extension

**Goal:** An admin sees and sets up platforms, sizes, limits and all systems in the browser. A sign-in that a program in a system started, and that ends at `http://localhost:PORT/...` in the user's browser, is finished by pasting that address, or by a browser extension without pasting.

**Tech stack:** as 1c. Pages stay plain HTML, CSS and JavaScript under the present content security policy. No new runtime dependency in the service unless there is no other way.

**Constraints:** all those of plans 1a to 1c hold (`docs/superpowers/plans/2026-12-23-web-1c-proxmox-vms.md`, "Global Constraints"): `app/` and `container/` are not changed, every route goes through `routes::table()` with its lines in `tests/access.rs`, `tests/bodies.rs` and `tests/authority.rs`, 404 for what is not yours, `authorize_change` first in every change, and what others wrote reaches a page as text only.

**Not here:** pages for secrets, teams, users and activity; opening a system's web applications; a proxy for other programs; AWS.

## Task 1: Admin page

`GET /admin`, `static/admin.html`, `static/admin.js`. The link to it is in the header of the other pages, for admins only (`/api/me` says `is_admin`). For anybody else the page says that it is for admins; the API decides, not the page.

- **Platforms:** name, node, open or closed, reachable or since when not, the last check with its errors and warnings in words, and what is in use of `max_running_cores`, `max_running_memory_mib` and `max_data_gib`. `unknown_guests`, `out_of_sight` and `without_tags`, each with what to do.
- **Current use** is added to each platform in `GET /api/platforms` as `"in_use": {"systems", "running_cores", "running_memory_mib", "data_gib"}`, counted by the same code that enforces the limits.
- **Add and change:** every field of the API, the rarely used ones folded away, with what is allowed said beside it. The token is a password field, is sent once, emptied, and never kept or shown. Leaving it empty keeps the present one. `PUT` replaces everything, so the form is filled from what the API gives, and nothing it does not know is lost silently.
- **Check** runs on request and after each change. **Delete** asks first; so does closing a platform.
- **Sizes:** add, delete. **Limits:** for everybody and for one user.
- **All systems:** owner, state, platform, VMID, address; stop, delete and forget, with the same questions as the README. Forget says that a VM may be left.

## Task 2: Finishing a sign-in

- `POST /api/systems/{id}/sign-in`, body `{"address": "http://localhost:8250/oidc/callback?code=..."}`; owner only, admins get 404 like everybody else. Answer `{"status": 200, "text": "..."}`: what the program in the system answered, as plain text of at most 4 KiB, tags removed. A redirect counts as finished; it is not followed, and only its host is given.
- `GET /api/systems/{id}/ports`, owner only: `{"ports": [8250]}`, what listens on the system's loopback or on all addresses, without the agent's.
- The address: `http` only; host `localhost`, `127.0.0.1` or `[::1]`; a port, or 80; at most 16 KiB; no user or password in it; a fragment is dropped. The port has to be among those that listen. The agent's own port is refused.
- One `GET` through the agent's `/v1/tunnel?port=N`, with the address's own host and port as `Host`, never with cookies or headers of the user. **Programs may listen on `::1` only**, which the tunnel does not reach: find out what Claude Code and OpenBao do, and find a way that does not change the agent. The address never appears in a command line, where other programs see it.
- Its place is among the streams of `hub.rs` and in the budget of `memory.rs`; at most 2 at a time for a system, and a limit on tries for a user.
- The address and the answer are in no log, no error, no `Debug` text and not in the database. The activity entry has the system and the port.
- **Page:** "Finish a sign-in" at each connected system in the list and in the terminal page, with one sentence on what to do. The field is emptied when it is sent.
- **`GET /finish`**, `static/finish.html`: takes the whole address from its fragment (`/finish#http://localhost:8250/...`, as it is and not encoded further), removes it from the browser's history at once, and looks for the user's connected systems that listen on that port. It names system and port and **asks for a click**; with several it lets one choose; with none it says so. Without a session it leads to the sign-in and loses the address, and says to start again.
- **Tried for real** in the workspace image: OpenBao's `bao login -method=oidc` against a throwaway provider, and that the listener of `claude` is found and answers, without an account.

## Task 3: Browser extension

`web/extension/`, Manifest V3, one source for Chromium and Firefox, no build step beyond a script that makes the two packages.

- **Set up once:** the address of the service (`https`, or `http` on `localhost`), with the browser's own question for permission to that origin. No address is built in. It has no other origins than that one and `localhost`.
- **Waits only when told:** a click on its button, for 5 minutes, or until one sign-in was caught. The icon shows that it waits. Otherwise it changes nothing.
- **While waiting**, a top-level navigation to `http://localhost[:PORT]/...` or `127.0.0.1` leads to `https://SERVICE/finish#ADDRESS`, preferably by a `declarativeNetRequest` session rule, so that the request never reaches a program on the user's own computer. The service's own origin is exempt.
- It reads no page, keeps no address and has no credential. What is stored is the service's address.
- **Find out:** whether that works in both browsers, what happens to a form that is submitted to `localhost` (`form_post`), and what each store asks for of an unlisted extension. Write it down in `web/extension/README.md`.
- **Links to it in the page:** settings `TCW_EXTENSION_CHROMIUM_URL` and `TCW_EXTENSION_FIREFOX_URL`, `https` only and empty by default. The page shows the one for the browser in use beside "Finish a sign-in" and in the account menu; without a setting there is no link. (Built after Task 2 is merged.)
- **Tests:** in Chromium with the real extension, against a stand-in for the service; Firefox as far as it can be driven here.

## Order

Tasks 1, 2 and 3 are built at the same time from the same commit; only `/finish#ADDRESS` is between 2 and 3. They are merged as 1, 2, 3, each after an independent review, and each is a pull request of its own.
