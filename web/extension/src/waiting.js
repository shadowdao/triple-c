// Waiting for one sign-in. That it waits is a rule of the browser's, and until
// when is an alarm of the browser's: both outlive this extension's background,
// the rules are gone when the browser ends, and nothing about it is stored.
//
// The popup, the set-up page and the background all do this, at any time. What
// changes something does it under a lock that they share, one after the other.

import { getService, isAllowed } from "./service.js";

const MOST = 5 * 60_000;
const ALARM = "stop-waiting";
// Every minute, for an end that did not come: the alarm of a browser may not
// count the time that a computer slept.
const LOOK = "look";
// Any address here, and nothing in front of the host.
const LOCAL = "^http://(localhost|127\\.0\\.0\\.1)(:[0-9]+)?/.*$";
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
        regexFilter: LOCAL,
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

// Whether the rule sends this request to the service. It is looked at and
// forgotten.
export function isCaught({ method, url }, service) {
  return method === "GET" && new RegExp(LOCAL).test(url) && new URL(url).origin !== service;
}

const alone = (work) => navigator.locks.request("waiting", work);

// When it stops at the latest, or null if it does not wait or has no end.
async function waitsUntil() {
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

async function end() {
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES });
  await chrome.alarms.clear(ALARM);
  await chrome.alarms.clear(LOOK);
  await show(false);
}

export const wait = () =>
  alone(async () => {
    const service = await getService();
    if (!service || !(await isAllowed())) throw new Error("it is not set up");
    // The end first: a rule without one would stay.
    await chrome.alarms.create(ALARM, { when: Date.now() + MOST });
    await chrome.alarms.create(LOOK, { periodInMinutes: 1 });
    await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES, addRules: rulesFor(service) });
    await chrome.action.setBadgeBackgroundColor({ color: "#1a66dd" });
    await chrome.action.setBadgeTextColor({ color: "#ffffff" });
    await show(true);
  });

export const stop = () => alone(end);

// The rule sent a request to the service. This may be told late: a request from
// before the click has nothing to do with this waiting.
export const caught = ({ timeStamp }) =>
  alone(async () => {
    const until = await waitsUntil();
    if (until === null || timeStamp >= until - MOST) await end();
  });

// Makes the rule, its end and the icon agree, whatever happened before, and says
// when it stops, or null if it does not wait.
export const settle = () =>
  alone(async () => {
    const until = await waitsUntil();
    if (until === null) await end();
    return until;
  });
