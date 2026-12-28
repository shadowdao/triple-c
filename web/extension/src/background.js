// Hears of the sign-ins that are opened in the service, and ends the waiting: when
// a sign-in was caught, when the time is over, and when a permission is taken
// away. The browser starts this for each of them.

import { getService, isAllowed, isLinked, link, LOCAL_ORIGINS } from "./service.js";
import { caught, closeWindow, expect, isCaught, settle, stop } from "./waiting.js";

chrome.alarms.onAlarm.addListener(settle);
// The rules are gone when the browser ends, and the scripts in the service's pages
// when this is updated. The alarms and the icon may not be.
for (const happened of [chrome.runtime.onStartup, chrome.runtime.onInstalled]) {
  happened.addListener(() => Promise.all([settle(), link()]));
}

chrome.permissions.onAdded.addListener(link);
chrome.permissions.onRemoved.addListener(async () => {
  const service = await getService();
  if (!(await isAllowed()) || (service && !(await isLinked(service)))) await stop();
  await link();
});

// From `page.js`, which looks at this too: but a page that was taken over could
// speak in its place, and only the browser says who it is.
async function answer({ kind, end, state }, { id, origin, frameId, tab }) {
  if (id !== chrome.runtime.id || !tab || frameId !== 0 || origin !== (await getService())) return false;
  // A page that was open when the permission was taken away still speaks.
  if (!(await isLinked(origin))) return false;
  if (kind === "expect") return expect(end, state);
  if (kind === "close") await closeWindow(tab.id);
  return false;
}
chrome.runtime.onMessage.addListener((message, sender, respond) => {
  answer(message, sender).then(respond, () => respond(false));
  // The answer comes later.
  return true;
});

// A tab is on its way to localhost. The browser applies the rule in the same step
// as it tells this, so the waiting can end now: whether the service answers, and
// what, makes no difference.
chrome.webRequest.onBeforeRequest.addListener(
  async (request) => {
    if (isCaught(request, await getService())) await caught(request);
  },
  { urls: LOCAL_ORIGINS, types: ["main_frame"] },
);
