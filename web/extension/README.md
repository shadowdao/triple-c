# Browser extension: finish a sign-in

Some programs end a sign-in at an address like `http://localhost:8250/oidc/callback?code=...`. In a system of
Triple-C Web the program is not on the computer of the person who signs in, so the browser finds nobody there. The
address can be pasted into the service's page. With this extension that is not needed: press **Open** at the sign-in in
the terminal of the service, and sign in. The window closes itself, and the program goes on.

It can be used with several services, such as one at home and one at work: a sign-in goes to the one in which it was
opened.

For a sign-in that was opened in another way, press the extension's button first. The browser then goes to the
service's `/finish` page with the address, where one click finishes the sign-in.

One source for Chromium (Chrome, Edge, Brave and others, from version 121) and Firefox (from 142, on a computer).
Nothing is published, and no address is built in.

- [What it does and does not do](#what-it-does-and-does-not-do)
- [Try it by hand](#try-it-by-hand)
- [What was found out](#what-was-found-out)
- [Permissions](#permissions)
- [Give it to your users](#give-it-to-your-users)
- [Tests](#tests)

## What it does and does not do

- **After "Open" in the service** it waits for that one sign-in, ten minutes at most: for the host, the port and the
  path at which it ends, and for its `state`, a value that the program has made up for it. Whatever else opens on
  `localhost` is left alone, also a program of your own computer that signs in at the same port. Five can be open at
  once for each service; of more, the last ones.
- Of a long `state` only the beginning is compared, as much as the browser takes: in Chromium 16 to 80 characters. A
  few it refuses altogether, for example one of umlauts. A sign-in without a `state` is not waited for either, as it
  could be that of any program. The page of the service then says that the button is needed.
- **It goes to the service whose page has opened it**, and never to another. Who that is says the browser, not the page.
- **A port belongs to one service for ten minutes.** If a second service opens a sign-in that ends at the same port in
  that time, neither is brought. Nothing else is taken there either, until only one of the two has opened one there in the
  last ten minutes. That holds after a restart of the browser too. The button waits for any port: while it waits for one
  service, or if another has opened a sign-in in the last ten minutes, that one's port is left alone too. Both pages and
  the popup say so: copy the address and finish it by hand. Most programs, Claude too, take a port by chance, so this is
  rare.
- A service on the list can bring that about on purpose, as its page can open sign-ins without a press. Then nothing
  goes to a wrong place, but nothing is taken there either: remove that service, and wait ten minutes.
- Twenty ports are noted for each service. One with more counts as having every port.
- **List only services that you trust.** One that means harm, and knows the port, the path and the beginning of the
  `state`, could still be brought a sign-in of another one. The extension notes only those that were opened with "Open" and
  say in their address where they end (`redirect_uri`), and after ten minutes it knows nothing of them any more. After its
  button it takes whatever opens next, also a page that a listed service opens.
- The page of the service that has opened it compares the whole `state`, and hands the address to the program. If that
  page was closed or loaded again, if the `state` has fewer than 16 characters, or if the program that asked does not
  itself wait for the sign-in (it may only have opened a link), `/finish` asks as it does after the button.
- It closes a window only if it came after "Open", has nothing else in it, and has brought that sign-in.
- **After its own button was pressed** it takes the next page on `localhost`, whichever program it is for, also one of
  your own computer. It waits for five minutes at most. With several services the popup says for which one, and lets
  you choose another before you press: first it is that of the tab in front, or else the one for which the button was
  pressed last. "Open" in the same service ends this: then only that sign-in is taken. "Open" in another one does not,
  and its sign-in is not brought. It also ends with any sign-in that has come.
- The icon says `ON` while it waits, and the button then ends all of it. It also ends when the browser is closed. If
  the computer sleeps meanwhile, it should end within a minute after it wakes. If its clock is set back meanwhile,
  Chromium waits longer by as much, or until the popup is opened: its alarms go by the clock.
- It ends as soon as a tab was sent to the service, whatever the service answers. Only pages that are opened in the
  very same moment can go there together.
- While it waits after its button, the next page that a tab opens on `http://localhost` or `http://127.0.0.1`, with any
  port, goes to `https://SERVICE/finish#ADDRESS`. That is **any** page there, not only a sign-in: `/finish` shows what
  it was asked to do and does nothing without a click.
- In Chromium a page can end the waiting after the button early: if it tells the browser to load a `localhost` address
  ahead (`prefetch` or `prerender`), the extension cannot tell that from a visit. The address goes to your service at
  most, never to that page. Press the button again.
- The address comes after a `#`, which a browser does not send. The service's server and its logs do not get it; the
  page `/finish` does. If `/finish` sent the browser on to another address, that one would get it. So an address is
  only saved if its `/finish` answers itself, see [below](#a-proxy-with-a-sign-in-of-its-own).
- On disk it stores the addresses of the services, ten at most, and with several for which one the button was pressed
  last. For ten minutes it stores the port at which a sign-in ends, its service and the time, and nothing else of it. It
  reads no page. With several services the popup looks at the address of the tab in front, to suggest that service.
  While it waits for a sign-in from "Open", the browser keeps in memory where that ends, its `state`, until when it
  waits, the number of the service's tab, and the numbers of the windows that were open before. For a minute after the
  sign-in has come it keeps those, the number of its tab and the address of its service, to close no other window. It
  never keeps the code.
- If the set-up page is closed while it still asks a new service, the browser keeps the permission for that address,
  and it is not on the list: add it again, or take the permission away in the browser's settings.
- A service on the list can find out whether `http://localhost:PORT` is on it too, as the extension says that it does
  not wait there.
- In the pages of the services it has a small script, which hears from the page which sign-in was opened. No other site
  gets it, and it takes nothing from frames or other windows.
- The pages of the services on the list are never caught, whichever one it waits for, also if one runs on `localhost`.
  Then a program that uses the very same host and port as the service cannot be told apart from it, and that sign-in
  has to be pasted.

It does not catch:

- **a form that is submitted to `localhost`** (`response_mode=form_post`), see [below](#a-submitted-form);
- `http://[::1]`, `https://localhost`, names under `.localhost`, `localhost.` with a dot at the end, and addresses with
  a name or password in front of the host, like `http://me@localhost`;
- anything in a private window, unless the browser's settings allow the extension there.

## Try it by hand

You need this directory on your computer: `git clone` the repository, or copy `web/extension/src`.

### Chrome, Edge and other Chromium browsers

1. Open `chrome://extensions` (in Edge `edge://extensions`).
2. Switch on **Developer mode**.
3. Press **Load unpacked** and choose the directory `web/extension/src`. Chromium may note that it does not know
   `background.scripts` or `browser_specific_settings`: those are for Firefox.
4. Press the puzzle piece in the browser's bar and pin **Triple-C Sign-in**.

It stays until you remove it. After a change in the files press the round arrow on its card.

### Firefox

1. Open `about:debugging#/runtime/this-firefox`.
2. Press **Load Temporary Add-on...** and choose the file `web/extension/src/manifest.json`.
3. Press the puzzle piece in the browser's bar. With the wheel beside **Triple-C Sign-in** it can be pinned.

It is gone when Firefox closes, and its settings with it, because it is not signed.

### Then, in both

1. Press the icon, then **Set it up**. Enter the address of your service as you use it, and press **Add**. Do the same
   for each other service.
2. The browser may ask whether the extension may use that one site. Allow it: without it the extension does not hear
   which sign-in you open. Chrome calls it reading and changing all your data on that site.
3. In a terminal of your system start a sign-in that ends at `localhost`, for example `claude auth login`.
4. Press **Open** at the offer in the terminal, and sign in in the window that opens. It closes itself, and the offer
   says that the sign-in was handed to the program.
5. By the button: press the icon, then **Wait for a sign-in**. The icon says `ON`. Open the address that a program
   shows, and sign in. You arrive at the service's `/finish` page, and the icon no longer says `ON`.

To see it without a program: press **Wait for a sign-in** and open `http://localhost:8250/test?code=1`. If the browser
said that it cannot reach `localhost` before you pressed the button, press it and reload that page.

**From version 1.0**, also straight to 1.2: the service is on the list, and the button works as before. For the rest the browser has to allow one more thing: press the icon,
then **Let it take sign-ins by itself**, then **Allow** at the service. The update itself asks for nothing.

**From version 1.1:** nothing has to be done. The service is on the list, with its permission. A sign-in that is waited for
in the moment of the update may have to be begun again, as a browser may forget at an update what an extension waits for.

## What was found out

Tried on 2026-12-24 with Chromium 161 and Firefox 162, with a real program listening on the port. Both behave the same.
The table is for the waiting after the button. After "Open" it is the same for the one address, and all others are left
alone.

| What opens `http://localhost:PORT/...` | What happens |
| --- | --- |
| The address typed into the address bar, a bookmark, a link, a reload | Goes to the service |
| A 302 from another `https` site, as OIDC does | Goes to the service |
| A 302 or 303 in answer to a login form, which is a POST | Goes to the service, as the browser then sends a GET |
| A 307 in answer to a login form | Left alone: the browser sends the POST on |
| A form that is submitted there (`form_post`) | Left alone |
| A frame, image or script in a page | Left alone |

A [`declarativeNetRequest`](https://developer.chrome.com/docs/extensions/reference/api/declarativeNetRequest) session
rule does this. The browser itself changes the address before it sends a request, and the program on the port gets
none. The address arrives exactly as it was, with every `%2F`, `+`, `=` and `|`, and with its own fragment if it has
one. A `'` or `"` typed into the address bar is encoded by the browser, as it is without the extension.

**A browser may still open a connection.** When an address is typed, both browsers sometimes connect to the port
before they know what will be sent (up to two connections were seen). Nothing is sent over them.

### How the page and the extension speak

Tried on 2026-12-27 with the same versions. A page can only speak to an extension directly
([`externally_connectable`](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/externally_connectable))
in Chromium, and only if its address is in the manifest, where that of your service cannot be. So the extension
registers a content script for the hosts of the services, with the permission that you give at the set-up. An update of the
extension [clears it](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/RegisteredContentScript),
so it is registered again after each.

The extension does not hand the address to the page itself. The browser goes to `/finish` as after the button, and
`/finish` asks the other open pages of the service whose sign-in it is. So the code goes no new way.

### A submitted form

With `response_mode=form_post` the provider's page submits a form to `localhost`, and the code is in the body of that
request. A rule could redirect it, but both browsers then send **the body, with the code in it, to the service**, where
nobody expects it. So the rule is for GET only, and the form goes where it would go without the extension: to the
person's own computer, where usually nobody listens. The extension keeps waiting. What is lost: such a sign-in can be
finished neither with the extension nor by pasting, as the address has no code. The program has to be set to
`response_mode=query`, which is the default for the code flow.

### A proxy with a sign-in of its own

A browser takes what is after the `#` along when a page sends it on. If a reverse proxy in front of the service asks
for a sign-in of its own, and sends whoever has none to a provider, that provider's page gets the address with the
code. The same happens with an address that only leads to another, like a bare domain that leads to `www`.

So the extension asks for `SERVICE/finish` when the address is added, without cookies, and refuses it if the answer is
a redirect, an error, or none within ten seconds. If it is a 401 or 403, it says that something in front of the
service asks for a sign-in. **Such a proxy has to let `/finish` through without its own sign-in.** The page itself is public and shows nothing without a session of the service. The extension does not ask
again later: whoever puts such a proxy in front of a service that is in use already has to think of it.

## Permissions

| Permission | What for |
| --- | --- |
| `declarativeNetRequestWithHostAccess` | The rule. This variant can do nothing on sites without a permission of their own. |
| `alarms` | The end of the waiting, also if the browser ended the extension's background meanwhile. |
| `storage` | The addresses of the services, and in memory what it waits for. |
| `webRequest` | To be told that a tab is on its way to `localhost`, and so that a sign-in was caught. The extension listens for those two hosts only, and this permission cannot change a request. |
| `http://localhost/*`, `http://127.0.0.1/*` | A redirect needs the permission for the address that is left. Permissions are for all ports. |
| `scripting` | To put its script into the pages of the services, and only there. |
| Each service's origin, asked for when it is added | For that script, and to ask for `/finish` once and see whether it is a redirect. Given back when the service is removed, or if the address was refused, unless another one on the list is on the same host. |

The last one is in the manifest as `optional_host_permissions: https://*/*`, because the address is not known before.
It gives nothing by itself: the browser asks for the one site when its address is added. Permissions are for a host with
all its ports; the script speaks only at the addresses on the list. Without this permission, or if you take it away in
the browser's settings, the button still works. `tabs`, `webNavigation` and `<all_urls>` are not needed.

**With `webRequest` the extension is told of every page that a tab opens on those two hosts, with its address, also
when it does not wait.** It then does nothing with it and keeps nothing. Neither browser mentions this permission
or `scripting` when the extension is installed: they only name the hosts. So the update from 1.0 asks for nothing,
and 1.2 has the same permissions as 1.1: a test compares the two.

Firefox also says, when it is installed, that the extension wants to **"Share authentication information with extension
developer"**. That is Firefox's fixed text for `authenticationInfo`. Here the sign-in goes to the service that the
person entered, and nothing goes to whoever made the extension. Tell your users before they read it.

Minimum versions, from MDN's
[compatibility data](https://github.com/mdn/browser-compat-data): session rules exist from Chrome 90 and Firefox 113,
`optional_host_permissions` from Chrome 102 and Firefox 128. Chrome refuses a manifest that has both `service_worker`
and `scripts` [before 121](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/background),
and Firefox knows `data_collection_permissions`
[from 140, on Android from 142](https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/).
Firefox for Android was not tried.

## Give it to your users

```bash
web/extension/package.py DIRECTORY --firefox-id sign-in@your-domain.example \
    --firefox-update-url https://your-domain.example/extension/updates.json
```

makes `triple-c-sign-in-VERSION-chromium.zip` and `triple-c-sign-in-VERSION-firefox.xpi` (not signed yet). Each
service's owner publishes under an account of their own. Raise `version` in `src/manifest.json` for every upload. A file that is new in `src/` has to be named in the script.
What follows was read on 2026-12-24; check it again before you pay or publish.

Tell the service where they are, and it offers them to its users:
[web/README.md](../README.md#the-browser-extension).

**[STORES.md](STORES.md) goes through both forms step by step, with the texts to enter.**

### Chrome Web Store, unlisted

On Windows and macOS Chrome installs extensions only from its store; only on Linux
[can they come from a server of your own](https://developer.chrome.com/docs/extensions/how-to/distribute/install-extensions).
Organisations can also install them by policy.

- **Account:** a [developer account](https://developer.chrome.com/docs/webstore/register) with an e-mail address that
  cannot be changed later, a one-time fee (it was [5 US dollars](https://blog.chromium.org/2020/03/new-developer-dashboard-and.html);
  the registration page names no amount), and
  [2-step verification](https://developer.chrome.com/docs/webstore/program-policies/two-step-verification).
- **Unlisted** means that whoever has the link can install it and nobody finds it in the store. It goes through
  [the same review](https://developer.chrome.com/docs/webstore/cws-dashboard-distribution) as a public one, usually
  [a few days, at times weeks](https://developer.chrome.com/docs/webstore/review-process). Patterns like `https://*/*`
  can make it longer, so say that it is optional and why.
- **Privacy:** the [privacy tab](https://developer.chrome.com/docs/webstore/cws-dashboard-privacy) asks for the single
  purpose, a reason for each permission (the table above) and the data that is handled. The address of a sign-in has
  its code in it, so choose authentication information. Handling such data
  [needs a privacy policy](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq) at an address of
  yours, also if it stays on the device, and a disclosure in the extension itself before anybody agrees, which its set-up page has above the button.
- **Updates** come from the store, each after a review.

### Firefox, signed and hosted by you

Firefox installs only what Mozilla signed. It need not be in Mozilla's catalogue.

- **Account:** one at addons.mozilla.org. The documentation that was read names no fee.
- **Signing:** upload the `.xpi` and choose to distribute it yourself. It is
  [checked by a program, which can take up to 24 hours, and can be reviewed by people at any time after](https://extensionworkshop.com/documentation/publish/signing-and-distribution-overview/).
  You get a signed `.xpi` back. [STORES.md](STORES.md#mozilla) says how to hand in the source.
- **ID:** use one of your own with `--firefox-id`, and keep it: it is what updates go by.
- **Hosting:** any `https` server, with
  [`Content-Type: application/x-xpinstall`](https://extensionworkshop.com/documentation/publish/self-distribution/).
  A click on a link to it installs it.
- **Updates:** Firefox asks the address in `--firefox-update-url` for a
  [list of versions](https://extensionworkshop.com/documentation/manage/updating-your-extension/). An installed copy
  only knows the address it was made with.

  ```json
  {
    "addons": {
      "sign-in@your-domain.example": {
        "updates": [
          { "version": "1.2.0", "update_link": "https://your-domain.example/extension/triple-c-sign-in-1.2.0.xpi" }
        ]
      }
    }
  }
  ```

- **Privacy:** new extensions have to
  [say in the manifest what data they hand on](https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/),
  and Firefox shows it when it is installed. This one says `authenticationInfo`, because it hands a sign-in to the
  service. The [policies](https://extensionworkshop.com/documentation/publish/add-on-policies/) are for self-hosted
  ones too.

## Tests

```bash
web/extension/tests/run.sh EMPTY_DIRECTORY [PART_OF_A_NAME]
```

makes the packages and tries them in a real Chromium and a real Firefox, both without a window, with stand-ins for the
provider, the service and a program on `localhost`. It needs `python3`, `openssl`, `curl`, `tar` and `xz`, and fetches the rest. The
versions of Firefox and geckodriver, with their checksums, are in the script; that of Playwright is the one of
[`web/e2e/page`](../e2e/page).

With the PostgreSQL of `TCW_TEST_DATABASE_URL` (see [web/README.md](../README.md#development)) it then starts the service
itself, and both browsers bring two sign-ins to a program on a system that is not real: one after the button, through
`/finish`, and one from "Open" in a terminal, whose window closes by itself.

What these tests cannot do:

- In Chromium nothing can answer the browser's question for the permission or type into the address bar. The tested
  copy has the permission for its services from the start, so what the question leads to is only tested in Firefox. That a
  sign-in is caught after the button without it is tested in both, with a second service.
- In Firefox an extension that is not signed is gone after a restart, so what a restart does is only tested in
  Chromium. Firefox [forgets session rules](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/declarativeNetRequest)
  when it ends too.
- In Chromium the tests load the extension anew at each start, which clears the icon by itself. That the extension
  clears it too, when it was installed for good, is not tested.
- The popup is opened in a tab, not from the icon.
- A clock that is set back was tried once by hand, in Chromium. A computer that sleeps was not tried.
- The updates from 1.0 and 1.1 are tested with these versions themselves, which are in `tests/1.0.0` and `tests/1.1.0`, as
  unsigned packages with a page that stays open. Such a package is updated without a question, so the browser is asked
  what it would warn of: nothing new. In Chromium 1.0 is not set up on its page, as nothing can answer the question there.
  Signing, the stores, and an update from there were not tried.
- Real providers were not tried.
