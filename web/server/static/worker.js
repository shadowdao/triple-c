"use strict";

// Shows what the service sends to this browser, and opens what a notification is
// about. It has no part in how pages are loaded and keeps nothing: so no page is
// ever an old one because of it.

// How long pages that are open have to say what they show. One that is busy, or
// that the system has put to sleep, does not. Firefox lets a press do something
// for one second only.
let longestWait = 400;
const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

// At once, and not only when the last page is closed.
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("push", (event) => {
  // Something has to be shown each time, or browsers take the permission away.
  let said = null;
  try {
    said = event.data.json();
  } catch {
    // From another version of the service, perhaps.
  }
  const { title, body, tag, open } = said ?? {};
  const options = {
    body: String(body ?? ""),
    // It takes the place of one about the same, and is heard all the same.
    tag: String(tag || "several"),
    renotify: true,
    icon: "/icon-192.png",
    badge: "/badge.png",
    data: open ?? null,
  };
  event.waitUntil(self.registration.showNotification(String(title || "Something is new in Triple-C"), options));
});

// Where on the page it is: only ever a terminal, or the list.
function partOf(open) {
  const isPlace = ID.test(open?.system) && ID.test(open?.terminal);
  return isPlace ? `terminal=${open.system}/${open.terminal}` : "";
}

// Null if it does not say.
function whatShows(page) {
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = ({ data }) => resolve(data);
    setTimeout(resolve, longestWait, null);
    page.postMessage({ type: "what-do-you-show" }, [port2]);
  });
}

async function open(part) {
  // Also those that were loaded past every worker (Ctrl+Shift+R).
  const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  const pages = all.filter((page) => new URL(page.url).pathname === "/terminal");
  const said = pages.map(whatShows);
  // The first that says so will do: no other has to be waited for.
  const shows = (one) => one && (part ? one.part === part : one.isList);
  const isIt = said.map(async (one, index) => (shows(await one) ? pages[index] : Promise.reject()));
  const there = await Promise.any(isIt).catch(() => null);
  if (there) return there.focus();
  // Others keep what they show, unless there is only one window for all: the one
  // that somebody used last is the first. Browsers allow only one of both for each
  // press, so it is known by now that the page will do.
  const answers = await Promise.all(said);
  const only = pages.find((_, index) => answers[index] && !answers[index].hasTabs);
  if (!only) return self.clients.openWindow(part ? `/terminal#${part}` : "/terminal");
  only.postMessage({ type: "open", part });
  return only.focus();
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(open(partOf(event.notification.data)));
});
