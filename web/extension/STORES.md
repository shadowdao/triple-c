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
| Summary (at most 132 characters) | Comes from the package: `Hands a sign-in that ends at localhost to your Triple-C service, once and only when you ask for it.` |
| Description | The text below |
| Category | **Tools**, which is for what fits nowhere else. "Developer Tools" is for people who make web pages. |
| Language | English |
| Store icon, 128 x 128 | `web/extension/src/icons/128.png` |
| Screenshots, 1280 x 800, one to five | `1-set-up-light.png`, `2-ready-light.png`, `3-waiting-light.png`. One is required. The `-dark` ones are the same in dark colours. |
| Small promo tile 440 x 280, marquee 1400 x 560, video | Leave empty. They are for being shown in the store. |
| Homepage URL, support URL | Optional: a page of yours that says whom to ask |
| Mature content | Off |

```text
For people who use a Triple-C service. Without one this extension does nothing.

Some programs end a sign-in at an address on "localhost". If the program runs in a system of your Triple-C service, and not on the computer you sit at, your browser finds nobody there. This extension hands that address to your service instead, where you confirm it with one click.

How it works:
- Enter the address of your service once.
- When a program asks you to sign in, press the extension's button, then sign in.
- The next page that opens on localhost goes to your service. Then the extension stops.

What it does not do:
- It does nothing until you press its button, and waits for five minutes at most.
- It stores the address of your service and nothing else.
- It does not read pages, and sends nothing to whoever made it.

The address that it hands over contains the code of that sign-in. Only enter a service that you trust.
```

### Privacy

**Single purpose description** (each of these fields takes 1,000 characters):

```text
Hands one sign-in that ends at an address on localhost to the Triple-C service whose address the user entered, after the user pressed the button.
```

**Permission justification**, one field for each. The form may have a single field for all hosts: then enter the last two
together.

`declarativeNetRequestWithHostAccess`

```text
After the user presses the button, one session rule redirects the next page that a tab opens on http://localhost or http://127.0.0.1 to the user's own Triple-C service. The rule is removed after one sign-in or after five minutes. The extension has no other rules, apart from one that leaves the service's own pages alone.
```

`alarms`

```text
Ends the waiting after five minutes, also if the browser has stopped the extension's service worker meanwhile. A second alarm checks every minute, only while it waits, that the end was not missed.
```

`storage`

```text
Stores the address of the Triple-C service that the user entered. Nothing else is stored.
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
Optional, and never requested as a whole. Every user has a service at an address of their own, which cannot be known in advance. When the user saves that address, the extension requests that one origin, asks for its page /finish once, without cookies, to check that the service itself answers and does not redirect (a redirect would take the sign-in code to another site), and then removes the permission again.
```

**Remote code:** "No, I am not using remote code". All code is in the package.

**Data usage.** Under "What personal and sensitive data do you plan to collect from users now or in the future?" tick
only:

- **Authentication information.** The address that is handed over contains the code of a sign-in. It goes only to the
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
1. Install the extension, press its icon, then "Set it up". Enter https://triple-c.your-domain.example and press Save. Allow that site when the browser asks.
2. Press the icon, then "Wait for a sign-in". The icon shows ON.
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
What it does: some programs end an OAuth or OIDC sign-in at http://localhost:PORT/... If the program runs on a server (a Triple-C service), the browser finds nobody there. After the user presses the button, one declarativeNetRequest session rule redirects the next top-level GET to localhost or 127.0.0.1 to https://SERVICE/finish#ADDRESS. SERVICE is what the user entered. The rule is removed after one sign-in or five minutes.

Data: authenticationInfo, because ADDRESS contains the code of the sign-in. It goes to the user's own service, behind a "#", and only to its page. Nothing goes to the developer. Only the service's address is stored.

webRequest: only observes top-level requests to the two local hosts, to know that a sign-in was caught. Nothing is blocked.

https://*/* is optional and never requested as a whole: only the origin of the service, when it is saved, to check that /finish does not redirect. It is removed right after.

To try it: enter https://triple-c.your-domain.example in the settings and save, press "Wait for a sign-in", and open http://localhost:8250/test?code=1. No account is needed.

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
5. **Mozilla:** open **your add-on** and upload a new version there, not as a new add-on, with its source. Put the signed file
   beside the old one, and add it to `updates.json`. Firefox looks there by itself.

## Privacy statement

Every service shows this text at `/extension/privacy`, without a sign-in and without a name in it. A test of the service
keeps the two the same: change `web/server/static/extension-privacy.html` too.

```text
Triple-C Sign-in
What this browser extension does with your data.

What it is for
It hands a sign-in that ends at an address on your own computer (localhost) to the Triple-C service whose address you entered.

What it stores
The address of your service, in your browser. It is not sent to anybody, and is gone when you remove the extension.

What it hands over
After you press its button, the address of the next page that opens on localhost or 127.0.0.1, once. That address usually contains the code of the sign-in. It goes to your service only: your browser opens the service's page /finish with it. The extension waits for five minutes at most and then stops. Like every page you open, that one can be in your browser's history.

What it asks your service
When you save the address, it opens the service's page /finish once, without cookies, to check that the service itself answers there. As with every request, the service sees the network address that you come from.

What else it is told
Your browser tells it about every page that opens on localhost or 127.0.0.1, also when it is not waiting. It does not keep or send this.

How it is updated
Your browser looks for new versions by itself, at the store or at the address that the publisher of your copy has set for it. As with every request, whoever runs that place sees the network address that you come from.

What it does not do
It does not read pages, does not count or track anything, has no advertising, and sends nothing to the people who made or published it. No data is sold, or used for anything but what is said here. The use of data complies with the Chrome Web Store User Data Policy, including the Limited Use requirements.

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
