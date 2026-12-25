# Triple-C on the phone: an app and notifications

Status: written on 2026-12-25. The user approved the idea (a web app that can be installed, notifications "needs you" and "done").
The decisions marked (mine) are for them to check.

## Why

An agent that waits for an answer waits until somebody looks at the page. A phone in the pocket can say so.

## What a person gets

- **An app:** "Add to Home Screen" or "Install" makes Triple-C a window of its own with its icon, on phones and computers. It opens at the overview.
- **Notifications, for each device by itself:** Settings > This device: "Notify me here", with two choices: when an agent needs me (on), when one is done or has failed (on).
  A button sends a test. The list shows one's other devices and removes them.
- **A press on a notification** opens the terminal it is about, in the window that is open already if there is one.
- If somebody has the overview or that terminal in front of them, nothing is sent (mine).

## What a notification says

It goes through the browser maker's service (Google, Apple, Mozilla, Microsoft), encrypted for the one browser. A phone also shows it while it is locked. So it says only (mine):

    An agent needs you
    "review" on notebook

The names of the terminal and the system, never a word of the agent, never why. A switch leaves the names out too; admins can enforce that, like other settings. When the switch is off, not even these companies' encrypted data holds a name.

## How it works

1. **The place that sees every change of state** (`reports`) tells a sender. A state must hold for 10 seconds before it counts (mine), so that a question that was answered at once notifies nobody.
2. **Several at once become one:** at most one notification in 30 seconds for each person; the next says "3 agents need you". One for the same terminal replaces the older one.
3. **Standards only:** Web Push with VAPID and `aes128gcm`, made by the service itself. The key pair is made at the first start and is stored sealed like other secrets. No account at a push company, no program of theirs on the page.
4. **A small service worker** shows notifications and opens the terminal. It stores nothing and answers no requests: Triple-C without a connection is of no use, and an old page from a store is worse than none (mine).
5. **iPhone and iPad** allow notifications only for an app on the Home Screen and only after a press on a button. The page says so there instead of offering what does not work. A notification that arrives is always shown, because Safari takes the permission away otherwise.

## Security

- **The address to send to comes from the browser,** so it could be any. Only `https`, port 443, and hosts of the known push services, compared after parsing the address, never as text; no redirects; short time limits; the answer is not read or shown. Admins can add a host.
- A subscription belongs to a session of a user. Signing out on that device, "Sign out everywhere", blocking and removing a user end it. It ends too when the push service says that it is gone, and after 60 days without a visit from that device (mine).
- At most 10 devices for each user. API tokens do not reach any of it. The activity log names adding and removing a device, without its address.
- The address and keys of a device are sealed in the database.
- The Content Security Policy gets `worker-src 'self'` and `manifest-src 'self'` and nothing else.

## It would be a failure if

- somebody else's agent, or one after signing out, still notifies a device,
- an agent's words or a customer's name from a message reach a push company or a locked screen,
- the phone rings for something that is answered already, or ten times for one thing,
- a slow push service holds up looks at agents or anything else,
- the service worker shows an old page after an update.

## Not now

Quiet hours (phones have them), email, answering from the notification, the page without a connection.
