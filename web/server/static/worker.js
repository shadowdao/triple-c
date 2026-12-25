"use strict";

// Shows what the service sends to this browser, and opens what a notification is
// about. It has no part in how pages are loaded and keeps nothing: so no page is
// ever an old one because of it.

// How long pages that are open have to say that they are there. One that the
// system has put to sleep does not.
const LONGEST_WAIT = 1000;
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
  return isPlace ? `#terminal=${open.system}/${open.terminal}` : "";
}

function isThere(page) {
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => resolve(true);
    setTimeout(resolve, LONGEST_WAIT, false);
    page.postMessage({ type: "are-you-there" }, [port2]);
  });
}

async function open(part) {
  const all = await self.clients.matchAll({ type: "window" });
  const pages = all.filter((page) => new URL(page.url).pathname === "/terminal");
  const there = await Promise.all(pages.map(isThere));
  // The one that somebody used last is the first. Browsers allow only one of both
  // for each press, so it is known by now that it will do.
  const page = pages.find((_, index) => there[index]);
  if (!page) return self.clients.openWindow(`/terminal${part}`);
  page.postMessage({ type: "open", part });
  return page.focus();
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(open(partOf(event.notification.data)));
});
