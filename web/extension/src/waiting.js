// Waiting for one sign-in. That it waits is a rule of the browser's, and until
// when is an alarm of the browser's: both outlive this extension's background,
// the rules are gone when the browser ends, and nothing about it is stored.

import { getService, isAllowed } from "./service.js";

const MOST = 5 * 60_000;
const ALARM = "stop-waiting";
const CATCH = 1;
const LEAVE_SERVICE = 2;
const RULES = [CATCH, LEAVE_SERVICE];

// The browser itself changes the address, before it sends a request.
function rulesFor(service) {
  const quoted = service.replaceAll(".", "\\.");
  return [
    {
      id: CATCH,
      priority: 1,
      condition: {
        regexFilter: "^http://(localhost|127\\.0\\.0\\.1)(:[0-9]+)?/.*$",
        resourceTypes: ["main_frame"],
        // Never another: the browser would send the body of a form, with the
        // code in it, on to the service.
        requestMethods: ["get"],
      },
      // `\0` is the whole address as it is. After the `#` no server gets it.
      action: { type: "redirect", redirect: { regexSubstitution: `${service}/finish#\\0` } },
    },
    {
      id: LEAVE_SERVICE,
      priority: 2,
      condition: { regexFilter: `^${quoted}/`, resourceTypes: ["main_frame"] },
      action: { type: "allow" },
    },
  ];
}

// When it stops at the latest, or null if it does not wait.
export async function waitsUntil() {
  // In this order: the alarm is there before the rule.
  const rules = await chrome.declarativeNetRequest.getSessionRules();
  const alarm = await chrome.alarms.get(ALARM);
  if (!rules.some((rule) => rule.id === CATCH) || !alarm) return null;
  // An alarm may ring a moment early. One further away than it was ever set is
  // from before the clock was changed.
  const left = alarm.scheduledTime - Date.now();
  return left > 500 && left <= MOST + 1000 ? alarm.scheduledTime : null;
}

async function show(isWaiting) {
  await chrome.action.setBadgeText({ text: isWaiting ? "ON" : "" });
  await chrome.action.setTitle({ title: isWaiting ? "Triple-C Sign-in: waiting for a sign-in" : "Triple-C Sign-in" });
}

export async function wait() {
  const service = await getService();
  if (!service || !(await isAllowed(service))) throw new Error("it is not set up");
  await chrome.alarms.create(ALARM, { when: Date.now() + MOST });
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES, addRules: rulesFor(service) });
  await chrome.action.setBadgeBackgroundColor({ color: "#1a66dd" });
  await chrome.action.setBadgeTextColor({ color: "#ffffff" });
  await show(true);
}

export async function stop() {
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES });
  await chrome.alarms.clear(ALARM);
  await show(false);
}

// Makes the icon and the rule agree with the time, whatever happened before, and
// says what waitsUntil() does.
export async function settle() {
  const until = await waitsUntil();
  if (until === null) await stop();
  return until;
}
