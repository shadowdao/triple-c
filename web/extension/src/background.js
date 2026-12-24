// Ends the waiting: when a sign-in was caught, when the time is over, and when
// the permission is taken away. The browser starts this for each of them.

import { getService, isAllowed } from "./service.js";
import { settle, stop, waitsUntil } from "./waiting.js";

chrome.alarms.onAlarm.addListener(settle);
// The rule is gone when the browser ends. The alarm and the icon may not be.
chrome.runtime.onStartup.addListener(settle);
chrome.runtime.onInstalled.addListener(settle);

chrome.permissions.onRemoved.addListener(async () => {
  const service = await getService();
  if (service && !(await isAllowed(service))) await stop();
});

// A tab arrived at the service's page for it. The browser tells the address of a
// tab only for the origins this extension has a permission for.
chrome.tabs.onUpdated.addListener(async (_tab, change) => {
  if (!change.url) return;
  const { origin, pathname } = new URL(change.url);
  if (pathname !== "/finish" || (await waitsUntil()) === null) return;
  if (origin === (await getService())) await stop();
});
