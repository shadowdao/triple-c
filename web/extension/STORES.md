# Uploading the extension for the first time

For the owner of a service: what to enter in the Chrome Web Store and at Mozilla so that your users can install the
extension from a link, and nobody finds it in a catalogue. [README.md](README.md#give-it-to-your-users) says what the
accounts cost and how long a review takes.

The forms were read in the stores' documentation on 2026-12-24, with the pictures in it. Nobody has opened the real forms
for this text or uploaded anything. If a field has another name, go by what it asks. The sources are
[at the end](#sources).

Replace `your-domain.example` and `triple-c.your-domain.example` everywhere. Texts to copy are in boxes. They are true for
the extension as it is here: if you change it, read them again.

- [Before you start](#before-you-start)
- [Chrome Web Store](#chrome-web-store)
- [Mozilla](#mozilla)
- [Tell your users](#tell-your-users)
- [An update](#an-update)
- [Privacy statement](#privacy-statement)

## Before you start

1. **Open `https://triple-c.your-domain.example/extension/privacy`.** Your service shows the
   [privacy statement](#privacy-statement) there to anybody, and Chrome asks for its address. If your service cannot be
   reached from the internet, or you want your name in it, put the text on a page of yours that can, and use that
   address below.
2. **Make the packages**, from a clean checkout:

   ```bash
   mkdir /tmp/packages
   web/extension/package.py /tmp/packages --firefox-id sign-in@your-domain.example \
       --firefox-update-url https://your-domain.example/extension/updates.json
   ```

   Keep the ID for ever: Firefox knows the extension by it.
3. **Make the pictures.** This fetches a Chromium into the directory, which you can delete afterwards:

   ```bash
   mkdir /tmp/pictures
   web/extension/tests/run.sh /tmp/pictures --screenshots
   ```

   They are in `/tmp/pictures/screenshots`, 1280 x 800, with a made-up address.
4. **Try the package** as in [README.md](README.md#try-it-by-hand) with your own service.

## Chrome Web Store

Open the [developer dashboard](https://chrome.google.com/webstore/devconsole). On the **Account** page enter a publisher
name, which users see, and a contact e-mail address, and confirm it with the link that is sent there. Without that nothing can be
published.

Then **Add new item**, choose `triple-c-sign-in-VERSION-chromium.zip`, and **Upload**. Go through the tabs on the left.

### Store listing

| Field | What to enter |
| --- | --- |
| Name | Comes from the package: `Triple-C Sign-in` |
| Summary (at most 132 characters) | Comes from the package: `Hands a sign-in that you open in your Triple-C service, and that ends at localhost, back to that service.` |
| Description | The text below |
| Category | **Tools**, which is for what fits nowhere else. "Developer Tools" is for people who make web pages. |
| Language | English |
| Store icon, 128 x 128 | `web/extension/src/icons/128.png` |
| Screenshots, 1280 x 800, one to five | `1-set-up-light.png`, `2-ready-light.png`, `3-waiting-light.png`, `4-several-light.png`. One is required. The `-dark` ones are the same in dark colours. |
| Small promo tile 440 x 280, marquee 1400 x 560, video | Leave empty. They are for being shown in the store. |
| Homepage URL, support URL | Optional: a page of yours that says whom to ask |
| Mature content | Off |

```text
For people who use a Triple-C service. Without one this extension does nothing.

Some programs end a sign-in at an address on "localhost". If the program runs in a system of your Triple-C service, and not on the computer you sit at, your browser finds nobody there. This extension hands that address to your service instead.

How it works:
- Enter the address of your service once. If you use several, add each.
- When a program in a terminal of your service asks you to sign in, press Open there, and sign in in the window that opens.
- The end of that sign-in goes to the service in which you opened it, and never to another. It gives it to the program. The window closes itself.
- For a sign-in that you have opened in another way, press the extension's button first. Then the next page that opens on localhost goes to your service, where you confirm it with one click. With several services you choose there which one.

What it does not do:
- It takes nothing unless you have opened a sign-in in your service or pressed its button. It waits for ten minutes at most, or five after the button.
- After Open it takes only that sign-in. After the button it takes the next page on localhost, whichever program it is for, also one on your own computer.
- On your disk it stores the addresses of your services and for which one you pressed its button last. It also stores for ten minutes at which port a sign-in ends that you open, and for which service. If two services open one at the same port in that time, it takes neither. With several services it looks at the address of the tab in front when you press its icon, to suggest that service. In memory, while it waits, it has where the sign-in ends, its state value, and for a minute more which windows were open.
- It does not read pages, and sends nothing to whoever made it.

The address that it hands over contains the code of that sign-in. Only enter a service that you trust.
```

### Privacy

**Single purpose description** (each of these fields takes 1,000 characters):

```text
Hands a sign-in that ends at an address on localhost to one of the Triple-C services whose addresses the user entered, after the user opened that sign-in in this service or pressed the extension's button for it.
```

**Permission justification**, one field for each. The form may have a single field for all hosts: then enter the last two
together.

`declarativeNetRequestWithHostAccess`

```text
When the user opens a sign-in in one of their own Triple-C services, one session rule redirects the end of that sign-in, a page on http://localhost or http://127.0.0.1 with its port, path and state value, to that service. It is removed after that sign-in or after ten minutes. When the user presses the extension's button, one session rule does the same for the next page on these two hosts, for five minutes at most. The only other rules leave pages alone: those of the services, and for ten minutes a port at which two services have opened sign-ins.
```

`alarms`

```text
Ends the waiting after five or ten minutes, also if the browser has stopped the extension's service worker meanwhile. A second alarm checks every minute, only while it waits, that the end was not missed. A third one, a minute after a sign-in has come, forgets which window belonged to it. A fourth one forgets, after ten minutes, which service had a sign-in at which port.
```

`storage`

```text
Stores the addresses of the Triple-C services that the user entered (ten at most), and with several for which one the button was pressed last. For ten minutes it stores the port at which a sign-in of a service ends, that service and the time, and nothing else of the sign-in: if two services have the same port in that time, nothing is redirected there. Nothing else is stored on disk. In storage.session, which is in memory, it keeps for each sign-in that the user has opened: the number of its rule, the localhost host and port where it ends, until when it waits, the ID of the tab of the service's page, and the IDs of the windows that were open before. For up to a minute after the sign-in has come it keeps those window IDs, the ID of its tab and the address of its service, so that it closes only the window of that sign-in.
```

`scripting`

```text
Registers one small script for the pages of the user's own Triple-C services, and for no other site. It passes on what the service's page says when the user opens a sign-in: at which address on localhost it ends, and its state value. It reads and changes nothing in the page. All of its code is in the package.
```

`webRequest`

```text
Tells the extension that a tab is opening a page on http://localhost or http://127.0.0.1, so that it stops waiting after one sign-in. It listens for top-level pages on those two hosts only. It does not block or change requests, and does not keep or send what it is told.
```

Host permissions `http://localhost/*` and `http://127.0.0.1/*`

```text
Programs end a sign-in at one of these two addresses, on a port that differs from program to program. A redirect rule needs the permission for the address that is redirected.
```

Optional host permission `https://*/*`

```text
Optional, and never requested as a whole. Every user has a service at an address of their own, or several, which cannot be known in advance. When the user adds an address, the extension requests that one origin. It asks for its page /finish once, without cookies, to check that the service itself answers and does not redirect (a redirect would take the sign-in code to another site). It then has one script in the pages of that origin, which hears which sign-in the user opens there. With several services the popup looks at the address of the tab in front, to preselect that service if it is one of them. The permission is removed when the user removes the service, unless another one on the list is on the same host.
```

**Remote code:** "No, I am not using remote code". All code is in the package.

**Data usage.** Under "What personal and sensitive data do you plan to collect from users now or in the future?" tick
only:

- **Authentication information.** The address that is handed over contains the code of a sign-in. It goes only to a
  service that the user entered, but the store counts that as handling it.

Leave **Web history** empty. The extension is told of pages opened on `localhost`, keeps no list of them, and hands on
only the one that ends the sign-in.

Then tick all three below "I certify that the following disclosures are true". They are:

- it does not sell user data to third parties,
- it does not use or transfer user data for purposes that are unrelated to its single purpose,
- it does not use or transfer user data to determine creditworthiness or for lending purposes.

This is your statement, under your account. It holds for the extension. If your service does something else with the
sign-ins, it does not hold.

**Privacy policy URL:** `https://triple-c.your-domain.example/extension/privacy`, or your own page.

### Distribution

- Payment: free.
- **Visibility: Unlisted.** Whoever has the link can install it, and it does not appear in the store. "Private" would be for
  the e-mail addresses or groups that you name.
- Regions: all, or those of your users.

### Test instructions

Optional, but without a service nobody can see it work. If your service can be reached from the internet:

```text
No account is needed: the page /finish of the service is public.
1. Install the extension, press its icon, then "Set it up". Enter https://triple-c.your-domain.example and press Add. Allow that site when the browser asks.
2. Press the icon, then "Wait for a sign-in". The icon shows ON. (The other way, a sign-in opened in a terminal of the service, needs an account.)
3. Open http://localhost:8250/test?code=1 in a tab. No program has to run there.
4. The tab arrives at https://triple-c.your-domain.example/finish and the icon no longer shows ON. Open the address of step 3 again: it is no longer redirected.
Without an account of the service the page /finish cannot do more than this.
```

If it can only be reached from inside, say so there, and that a reviewer can see steps 1 to 4 with any `https` site whose
page `/finish` answers with 200.

### Submit

**Submit for review.** In the window that follows you can untick publishing right after the review; then you have 30 days to do it
yourself. When it is published, copy its link from the store and give it to your users.

## Mozilla

Open [the submission page](https://addons.mozilla.org/developers/addon/submit/) with your account.

1. **How to distribute:** "On your own". That is Mozilla's unlisted: it is signed and does not appear in the catalogue.
2. **Upload** `triple-c-sign-in-VERSION-firefox.xpi`. Mozilla's own `addons-linter --self-hosted` has no
   errors or warnings for it. For the catalogue it would be refused, because of its own update address.
3. **Compatible platforms:** Firefox only. Firefox for Android was not tried.
4. **Source code:** choose **Yes** and upload the archive below. The code in the package is the source, unchanged and not
   minified. But `package.py` writes the manifest, and Mozilla asks for the source whenever a tool of one's own makes a file.
5. When the e-mail comes, open the add-on, then the version, and save the signed `.xpi`.
6. Put it on your server, with the list of versions, as [README.md](README.md#firefox-signed-and-hosted-by-you) says.

On this way the form asks for **no** name, description, category, screenshots or privacy policy. Name, summary, icon and the kind
of data (`authenticationInfo`) come from the package. If a field asks for a summary or description anyway, take the texts above.
Your users can read the privacy statement all the same: the service has a link to it beside the one to the extension.

**The source,** from the same commit as the package:

```bash
cat > /tmp/BUILD.txt <<'TEXT'
This extension has no dependencies and no build tools. Python 3.8 or newer is
enough, on any system, without the network. In this directory:

    mkdir out
    python3 package.py out --firefox-id sign-in@your-domain.example \
        --firefox-update-url https://your-domain.example/extension/updates.json

makes out/triple-c-sign-in-VERSION-firefox.xpi, byte for byte the uploaded file.
All files are those of src/, unchanged, except manifest.json: package.py removes
what is for Chromium and sets the ID and the update address.
TEXT
git archive --format=zip --add-file=/tmp/BUILD.txt -o /tmp/triple-c-sign-in-source.zip HEAD:web/extension
```

**Notes for the reviewer.** The documentation shows this field only for add-ons in the catalogue. A person may still
review yours later, and ask. Then, or if there is such a field:

```text
What it does: some programs end an OAuth or OIDC sign-in at http://localhost:PORT/... If the program runs on a server (a Triple-C service), the browser finds nobody there. When the user opens a sign-in in the service, its page tells the content script where that ends (host, port, path, state), and one declarativeNetRequest session rule redirects exactly that top-level GET to https://SERVICE/finish#ADDRESS. Nothing is redirected at a port where two services have opened sign-ins within ten minutes. SERVICE is one of the origins that the user entered: the one whose page opened the sign-in, by the sender that the browser gives, never by what the message says. The rule is removed after that sign-in or ten minutes. When the user presses the extension's button, a rule does the same for the next top-level GET to localhost or 127.0.0.1, for five minutes at most.

Data: authenticationInfo, because ADDRESS contains the code of the sign-in. It goes to the user's own service, behind a "#", and only to its page. Nothing goes to the developer. On disk are the services' addresses, for which one the button was pressed last, and for ten minutes the port at which a sign-in ends, with its service: if two services have the same port, nothing is redirected there; storage.session has what it waits for.

scripting: registers page.js for the hosts of the services on the list only. It takes messages of that page's own window and passes them to the background, which checks the sender's origin and frame again. It reads nothing of the page.

webRequest: only observes top-level requests to the two local hosts, to know that a sign-in was caught. Nothing is blocked.

https://*/* is optional and never requested as a whole: only the origin of a service, when it is added, for page.js and to check that /finish does not redirect. It is removed with the service, unless another one on the list is on the same host.

To try it: enter https://triple-c.your-domain.example in the settings and press Add, then press "Wait for a sign-in", and open http://localhost:8250/test?code=1. No account is needed.

Source: attached, with BUILD.txt.
```

## Tell your users

Put the address of the store's page, or of the signed `.xpi`, in the settings `TCW_EXTENSION_CHROMIUM_URL` and
`TCW_EXTENSION_FIREFOX_URL` of [the service](../README.md#the-browser-extension). It then offers the extension to
those whose browser can use it.

## An update

1. Raise `version` in `src/manifest.json`. Neither store takes the same number twice.
2. Run the tests, and make the packages again **with the same ID and update address**.
3. If the permissions or what happens to data changed, change the texts here, the privacy statement and the forms.
4. **Chrome:** open the item, **Package**, **Upload new package**, then **Submit for review**. Installed copies update by
   themselves after the review. If the update asks for more permissions, Chrome may switch the extension off until the person agrees.
   That from 1.0 to 1.2, or to 1.1, does not: `scripting` [has no warning](https://developer.chrome.com/docs/extensions/reference/permissions-list).
5. **Mozilla:** open **your add-on** and upload a new version there, not as a new add-on, with its source. Put the signed file
   beside the old one, and add it to `updates.json`. Firefox looks there by itself.
6. **From 1.0 to 1.2**, also without 1.1 in between: the service that was set up is on the list, and the update asks for nothing.
   Tell your users: press the icon, then "Let it take sign-ins by itself", then "Allow" at the service. Until then it works as
   before, with its button. Change the listing's description, single purpose, permissions and pictures with the upload: they
   are above as they are for 1.2.
7. **From 1.1 to 1.2** nobody has to do anything. New is that people can add more services. Change the same in the listing.

## Privacy statement

Every service shows this text at `/extension/privacy`, without a sign-in and without a name in it. A test of the service
keeps the two the same: change `web/server/static/extension-privacy.html` too.

```text
Triple-C Sign-in
What this browser extension does with your data.

What it is for
It hands a sign-in that ends at an address on your own computer (localhost) to your Triple-C service. You enter its address, or those of several services.

What it stores
The addresses of the services that you entered, in your browser, and with several for which one you pressed the extension's button last. They are not sent to anybody. Each is gone when you remove it from the list, and all when you remove the extension. While it waits for a sign-in that you have opened, your browser also keeps in memory where that sign-in ends, a value called state by which it is known again, until when it waits, and the numbers of the windows that were open before. For up to a minute after the sign-in has come it keeps the numbers of those windows and of its tab, and for which service it was, so that it closes no other window. Then all of that is gone. For ten minutes it also stores at which port of localhost a sign-in ends that is opened in one of your services, for which service, and the time, and nothing else of the sign-in. If another of your services opens one at the same port in that time, it hands over neither.

What it hands over
When you open a sign-in in a terminal of your service, the address at which that sign-in ends, on localhost or 127.0.0.1, once. When you press the extension's button, the address of the next page that opens on one of these two, once. That address usually contains the code of the sign-in. It goes to one service only: the one in which you opened the sign-in, or the one that you chose at the button. Your browser opens the page /finish of that service with it. The extension waits for ten minutes at most, or five after its button, and then stops. Like every page you open, that one can be in your browser's history.

What it asks your service
When you add an address, or allow it again, it opens the page /finish of that service once, without cookies, to check that the service itself answers there. As with every request, the service sees the network address that you come from.

What else it is told
The pages of your services tell it which sign-in you open there. It has a small script in them for this, and in no other site. When you press its icon with several services, it looks at the address of the tab in front, to suggest that service if it is one of them, and does not keep it. Your browser also tells it about every page that opens on localhost or 127.0.0.1, also when it is not waiting. It does not keep or send this.

How it is updated
Your browser looks for new versions by itself, at the store or at the address that the publisher of your copy has set for it. As with every request, whoever runs that place sees the network address that you come from.

What it does not do
It does not read what is in pages, does not count or track anything, has no advertising, and sends nothing to the people who made or published it. No data is sold, or used for anything but what is said here. The use of data complies with the Chrome Web Store User Data Policy, including the Limited Use requirements.

What your service does
What happens to the sign-in after that is up to the service. Ask whoever runs it.
```

## Sources

Chrome: [listing](https://developer.chrome.com/docs/webstore/cws-dashboard-listing),
[pictures](https://developer.chrome.com/docs/webstore/images),
[categories](https://developer.chrome.com/docs/webstore/best-practices),
[privacy](https://developer.chrome.com/docs/webstore/cws-dashboard-privacy),
[limited use](https://developer.chrome.com/docs/webstore/program-policies/limited-use),
[distribution](https://developer.chrome.com/docs/webstore/cws-dashboard-distribution),
[test instructions](https://developer.chrome.com/docs/webstore/cws-dashboard-test-instructions),
[account](https://developer.chrome.com/docs/webstore/set-up-account),
[publishing](https://developer.chrome.com/docs/webstore/publish),
[updates](https://developer.chrome.com/docs/webstore/update).
The documentation does not show the question about remote code; its words are from
[a thread in Chromium's extensions group](https://groups.google.com/a/chromium.org/g/chromium-extensions/c/nn7NhHbqgIw).

Mozilla: [submitting](https://extensionworkshop.com/documentation/publish/submitting-an-add-on/),
[source code](https://extensionworkshop.com/documentation/publish/source-code-submission/),
[policies](https://extensionworkshop.com/documentation/publish/add-on-policies/).
