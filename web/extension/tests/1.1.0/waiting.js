// Waiting for a sign-in, in two ways. After a press on the extension's button it
// is for the next page on localhost: that it waits is a rule of the browser's, and
// until when is an alarm of the browser's. After "Open" in the service it is for
// that one sign-in, and there can be several: each has a rule, and
// `storage.session` has until when, without what the rule is for. All of it
// outlives this extension's background, and is gone when the browser ends.
//
// The popup, the set-up page and the background all do this, at any time. What
// changes something does it under a lock that they share, one after the other.

import { getService, isAllowed, LOCAL_HOSTS } from "./service.js";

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

// Longer than above: somebody may have to look for a second factor.
const MOST_EXPECTING = 10 * 60_000;
const EXPECTING_ALARM = "stop-expecting";
// The numbers of their rules, and so how many there are at most.
const EXPECTED = [10, 11, 12, 13, 14];
// More than any program uses. The browser limits what an expression may need.
const LONGEST_END = 1024;
const LONGEST_STATE = 4096;
// How much of a `state` is compared, as much as the browser takes: Chromium takes less of one
// with characters that can be written in several ways. The page compares the whole of it.
const COMPARED_STATES = [256, 128, 96, 80, 64, 48, 32, 24, 16];
// How long the window of a sign-in may take to ask for its end.
const MOST_CLOSING = 60_000;
const FORGET = "forget";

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

const escaped = (text) => text.replace(/[^A-Za-z0-9_/-]/g, "\\$&");

// As it is, or in any way that a provider may encode it.
function anyWay(character) {
  if (/[A-Za-z0-9_-]/.test(character)) return character;
  const bytes = [...new TextEncoder().encode(character)];
  const encoded = bytes.map((byte) => {
    const digits = [...byte.toString(16).padStart(2, "0")];
    return `%${digits.map((digit) => (/[a-f]/.test(digit) ? `[${digit}${digit.toUpperCase()}]` : digit)).join("")}`;
  });
  const isPlain = character >= "!" && character <= "~";
  const others = character === " " ? ["\\+"] : isPlain ? [escaped(character)] : [];
  return `(?:${[encoded.join(""), ...others].join("|")})`;
}

// Where a sign-in ends, or null if that cannot be one. Without a `state` it could be that of any
// program on this computer.
function endOf(end, state, service) {
  if (typeof end !== "string" || end.length > LONGEST_END) return null;
  if (typeof state !== "string" || !state || state.length > LONGEST_STATE) return null;
  let url;
  try {
    url = new URL(end);
  } catch {
    return null;
  }
  const isLocal = url.protocol === "http:" && LOCAL_HOSTS.includes(url.hostname);
  return isLocal && url.origin !== service && !url.username && !url.password ? url : null;
}

// What the browser looks for: this host, port and path, and this `state`. Null if it takes none
// of these.
async function expressionFor({ origin, pathname }, state) {
  const characters = [...state];
  for (const most of COMPARED_STATES) {
    const compared = characters.slice(0, most).map(anyWay).join("");
    // Both browsers compare what is after a "#" too, and some providers add it.
    // To its end in any case: Firefox hands over only what was compared.
    const rest = characters.length > most ? ".*$" : "(?:[&#].*)?$";
    const regex = `^${escaped(origin + pathname)}\\?(?:.*&)?state=${compared}${rest}`;
    const can = { regex, isCaseSensitive: true, requireCapturing: true };
    if ((await chrome.declarativeNetRequest.isRegexSupported(can)).isSupported) return regex;
  }
  return null;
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
  if (isWaiting) {
    await chrome.action.setBadgeBackgroundColor({ color: "#1a66dd" });
    await chrome.action.setBadgeTextColor({ color: "#ffffff" });
  }
  await chrome.action.setBadgeText({ text: isWaiting ? "ON" : "" });
  await chrome.action.setTitle({ title: isWaiting ? "Triple-C Sign-in: waiting for a sign-in" : "Triple-C Sign-in" });
}

async function read(name) {
  const { [name]: list } = await chrome.storage.session.get(name);
  return list ?? [];
}
// Nothing is left behind once nothing waits.
const write = (name, list) =>
  list.length > 0 ? chrome.storage.session.set({ [name]: list }) : chrome.storage.session.remove(name);

// Leaves only these, of `{ rule, until, at, windows }`, and `added`, the rule of one
// that is new.
async function expectOnly(list, added = []) {
  const left = new Set(list.map(({ rule }) => rule));
  // First what ends them.
  await write("expected", list);
  if (list.length > 0) await chrome.alarms.create(EXPECTING_ALARM, { when: Math.min(...list.map(({ until }) => until)) });
  else await chrome.alarms.clear(EXPECTING_ALARM);
  const replaced = added.map(({ id }) => id);
  const removeRuleIds = [...EXPECTED.filter((id) => !left.has(id)), ...replaced];
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds, addRules: added });
}

// Those that still count. One that ends further away than it ever could is from
// before the clock was changed.
async function readExpected() {
  const now = Date.now();
  const rules = new Set((await chrome.declarativeNetRequest.getSessionRules()).map(({ id }) => id));
  const list = await read("expected");
  return list.filter(({ rule, until }) => rules.has(rule) && until > now && until <= now + MOST_EXPECTING + 1000);
}

// Ends what is over, and makes the look and the icon agree with the rest.
async function tidy() {
  const waits = await waitsUntil();
  if (waits === null) {
    await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES });
    await chrome.alarms.clear(ALARM);
  }
  const expected = await readExpected();
  await expectOnly(expected);
  const isWaiting = waits !== null || expected.length > 0;
  if (!isWaiting) await chrome.alarms.clear(LOOK);
  else if (!(await chrome.alarms.get(LOOK))) await chrome.alarms.create(LOOK, { periodInMinutes: 1 });
  await show(isWaiting);
  await forget();
  return { waits, expects: expected.map(({ until, at }) => ({ until, at })) };
}

// Which window may be closed, once that is over. `more` is added.
async function forget(more = []) {
  const now = Date.now();
  const closing = (await read("closing")).filter(({ until }) => until > now && until <= now + MOST_CLOSING + 1000).concat(more);
  await write("closing", closing);
  if (closing.length > 0) await chrome.alarms.create(FORGET, { when: Math.max(...closing.map(({ until }) => until)) + 1 });
  else await chrome.alarms.clear(FORGET);
}

// Of the waiting for the next page.
async function endNext() {
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES });
  await chrome.alarms.clear(ALARM);
}

export const wait = () =>
  alone(async () => {
    const service = await getService();
    if (!service || !(await isAllowed())) throw new Error("it is not set up");
    // The end first: a rule without one would stay.
    await chrome.alarms.create(ALARM, { when: Date.now() + MOST });
    await chrome.alarms.create(LOOK, { periodInMinutes: 1 });
    await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES, addRules: rulesFor(service) });
    await show(true);
  });

// Waits for the one sign-in that ends at `end` with this `state`, and says whether
// it does. If somebody has pressed the button before, it was for this one: what else
// opens on localhost is left alone from now on.
export const expect = (end, state) =>
  alone(async () => {
    const service = await getService();
    const url = endOf(end, state, service);
    if (!url || !(await isAllowed())) return false;
    const regexFilter = await expressionFor(url, state);
    if (!regexFilter) return false;
    const condition = { regexFilter, isUrlFilterCaseSensitive: true, resourceTypes: ["main_frame"], requestMethods: ["get"] };
    const rules = await chrome.declarativeNetRequest.getSessionRules();
    const same = rules.find(({ condition }) => condition.regexFilter === regexFilter)?.id;
    // The oldest goes when there are too many.
    const others = (await readExpected()).filter(({ rule }) => rule !== same).slice(1 - EXPECTED.length);
    const rule = EXPECTED.find((id) => !others.some((other) => other.rule === id));
    const windows = (await chrome.windows.getAll()).map(({ id }) => id);
    const action = { type: "redirect", redirect: { regexSubstitution: `${service}/finish#\\0` } };
    await expectOnly(
      [...others, { rule, until: Date.now() + MOST_EXPECTING, at: url.host, windows }],
      [{ id: rule, priority: 1, condition, action }],
    );
    await endNext();
    await tidy();
    return true;
  });

export const stop = () =>
  alone(async () => {
    await expectOnly([]);
    await endNext();
    await write("closing", []);
    await tidy();
  });

// The rule sent a request to the service. This may be told late: a request from
// before the click has nothing to do with this waiting.
export const caught = ({ timeStamp, url, tabId }) =>
  alone(async () => {
    const rules = await chrome.declarativeNetRequest.getSessionRules();
    const rule = rules.find(({ id, condition }) => EXPECTED.includes(id) && new RegExp(condition.regexFilter).test(url))?.id;
    const expected = await readExpected();
    const mine = expected.find((one) => one.rule === rule);
    if (mine && timeStamp >= mine.until - MOST_EXPECTING) {
      await forget([{ tab: tabId, windows: mine.windows, until: Date.now() + MOST_CLOSING }]);
      await expectOnly(expected.filter((one) => one !== mine));
      // Also if it was pressed after "Open": one sign-in has come.
      await endNext();
      await tidy();
      return;
    }
    const until = await waitsUntil();
    if (until === null || timeStamp >= until - MOST) await endNext();
    await tidy();
  });

// The page in this tab has handed its sign-in over. Closes the window if it is the
// one that was opened for it: it came after "Open", and has nothing else in it.
export const closeWindow = (tab) =>
  alone(async () => {
    const closing = await read("closing");
    const mine = closing.find((one) => one.tab === tab && one.until > Date.now());
    if (!mine) return;
    await write("closing", closing.filter((one) => one !== mine));
    await forget();
    const { windowId } = await chrome.tabs.get(tab);
    const { type, tabs } = await chrome.windows.get(windowId, { populate: true });
    if (type === "popup" && tabs.length === 1 && !mine.windows.includes(windowId)) await chrome.windows.remove(windowId);
  });

// Makes the rules, their ends and the icon agree, whatever happened before, and says
// what it waits for: `waits` is until when for the next page, or null, and `expects`
// has each sign-in that was opened, with where it ends and until when.
export const settle = () => alone(tidy);
