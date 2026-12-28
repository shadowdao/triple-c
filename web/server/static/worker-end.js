"use strict";

// Takes the place of a service worker that somebody left who was signed in here before. It
// removes what that kept, then itself, and loads the pages anew that it still had.
self.addEventListener("install", () => self.skipWaiting());

self.addEventListener("activate", (event) => {
  async function end() {
    try {
      for (const name of await caches.keys()) await caches.delete(name);
    } finally {
      await self.registration.unregister();
    }
    // A page that is just closed cannot be led anywhere.
    const pages = await self.clients.matchAll({ type: "window" });
    await Promise.allSettled(pages.map((page) => page.navigate(page.url)));
  }
  event.waitUntil(end());
});
