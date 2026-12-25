# Triple-C on the phone: an app and notifications

Status: written on 2026-12-25. The user approved the idea (a web app that can be installed, notifications "needs you" and "done").
The decisions marked (mine) are for them to check.

## Why

An agent that waits for an answer waits until somebody looks at the page. A phone in the pocket can say so.

## What a person gets

- **An app:** "Add to Home Screen" or "Install" makes Triple-C a window of its own with its icon, on phones and computers. It opens at the overview.
- **Notifications, for each device by itself:** Settings > This device: "Notify me here", with two choices: when an agent needs me (on), when one is done or has failed (on).
  A button sends a test. The list shows one's other devices and removes them.
- **A press on a notification** goes to the tab that shows the terminal it is about. Without one it opens a tab; the installed app and phones use the window that is there.
- If somebody has the overview or that terminal in front of them, nothing is sent (mine).

## What a notification says

It goes through the browser maker's service (Google, Apple, Mozilla, Microsoft), encrypted for the one browser. A phone also shows it while it is locked. So it says only (mine):

    An agent needs you
    "review" on notebook

The names of the terminal and the system, never a word of the agent, never why. The name of a terminal is the one that the service opened it with. What tmux says could be from the agent, so after a restart of the service it is only "A terminal on notebook". A switch leaves the names out too; admins can enforce that, like other settings. When the switch is off, not even these companies' encrypted data holds a name.

## How it works

1. **The place that sees every change of state** (`reports`) tells a sender. A state must hold for 10 seconds before it counts (mine), so that a question that was answered at once notifies nobody.
2. **Several at once become one:** at most one notification in 30 seconds for each person; the next says "3 agents need you". One for the same terminal replaces the older one, and one about several the older one about several: so it counts all that wait and were not seen, not only the new ones. A single new one is told alone.
3. **Standards only:** Web Push with VAPID and `aes128gcm`, made by the service itself. The key pair is made at the first start and is stored sealed like other secrets. No account at a push company, no program of theirs on the page.
4. **A small service worker** shows notifications and opens the terminal. It stores nothing and answers no requests: Triple-C without a connection is of no use, and an old page from a store is worse than none (mine).
5. **iPhone and iPad** allow notifications only for an app on the Home Screen and only after a press on a button. The page says so there instead of offering what does not work. A notification that arrives is always shown, because Safari takes the permission away otherwise.

## Security

- **The address to send to comes from the browser,** so it could be any. Only `https`, port 443, and hosts of the known push services, compared after parsing the address, never as text; no redirects; short time limits; the answer is not read or shown. Admins can add a host.
- A subscription belongs to a session of a user. Signing out on that device, also with a session that has run out, "Sign out everywhere", blocking and removing a user end it. It ends too when the push service says that it is gone, and after 60 days without a visit from that device (mine).
- At most 10 devices for each user. API tokens do not reach any of it. The activity log names adding and removing a device, without its address, and says of whoever loses one to another user of the browser that they did.
- The address and keys of a device are sealed in the database.
- The Content Security Policy stays as it is: its `default-src 'self'` covers the worker and the manifest.

## It would be a failure if

- somebody else's agent, or one after signing out, still notifies a device,
- an agent's words or a customer's name from a message reach a push company or a locked screen,
- the phone rings for something that is answered already, or ten times for one thing,
- a slow push service holds up looks at agents or anything else,
- the service worker shows an old page after an update.

## Terminals in tabs of their own

Wish of the user, 2026-12-25: Claude and a shell side by side.

- A press on a terminal, in a system's list or the overview, opens a tab; the list stays. The address is `#terminal=SYSTEM/TERMINAL`, for shells too. What the title and the line say is looked up in the system's list of terminals, and later if the system is away.
- The rows are links: middle click, Ctrl+click and "copy address" are the browser's. A press in the overview still counts only for the row that was under it when it began, and not right after rows have moved.
- **One tab for each terminal,** by a window name made of the IDs. No `noopener`: with it the browser would never find the tab again. Instead each tab gives up its `opener` itself, so nothing that it leads to later, such as the provider, gets at the list. No header is changed. A browser does not find a tab that it opened by itself (middle click, notification) or that has been at the provider; then a second one is attached, which does no harm.
- "Create terminal" opens the tab in the press itself, or it would be blocked as a pop-up, and sends it on once there is an ID. It is closed if creation fails, if there is something to read first, or if the page that waits is left.
- Installed app, narrow window (as the page's other rules, 40rem) or blocked tab: in the same window as before, but with the address, so that reloading and going back work.
- **The number of agents that need somebody is only in the title of the list and the other parts,** not in that of a terminal: the same number before each name would say nothing about the tab, and hide the name.
- So a tab with a terminal needs nothing of the overview. It asks for the agents only while somebody has it before them, which keeps notifications of it away; hidden or left alone it asks nothing. Its version is compared with the same answers.
- After signing in again the tab returns to what it showed: the part of the address is kept in the tab's `sessionStorage` meanwhile, since the provider drops it. Another tab that was signed out goes on once somebody comes to it.

## Not now

Quiet hours (phones have them), email, answering from the notification, the page without a connection.
