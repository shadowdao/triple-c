// Ends the waiting: when a sign-in was caught, when the time is over, and when
// the permission is taken away. The browser starts this for each of them.

import { getService, isAllowed, LOCAL_ORIGINS } from "./service.js";
import { isCaught, settle, stop } from "./waiting.js";

chrome.alarms.onAlarm.addListener(settle);
// The rule is gone when the browser ends. The alarms and the icon may not be.
chrome.runtime.onStartup.addListener(settle);
chrome.runtime.onInstalled.addListener(settle);

chrome.permissions.onRemoved.addListener(async () => {
  const service = await getService();
  if (service && !(await isAllowed(service))) await stop();
});

// A tab is on its way to localhost. The browser applies the rule in the same step
// as it tells this, so the waiting can end now: whether the service answers, and
// what, makes no difference.
chrome.webRequest.onBeforeRequest.addListener(
  async (request) => {
    if (isCaught(request, await getService())) await stop();
  },
  { urls: LOCAL_ORIGINS, types: ["main_frame"] },
);
