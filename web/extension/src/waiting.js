// Waiting for a sign-in, in two ways. After a press on the extension's button it
// is for the next page on localhost: that it waits is a rule of the browser's, and
// until when is an alarm of the browser's. After "Open" in the service it is for
// that one sign-in, and there can be several: each has a rule, and
// `storage.session` has until when, without what the rule is for. For which service
// something waits is said by its rule alone: that is where it leads. All of it
// outlives this extension's background, and is gone when the browser ends.
//
// If two services open sign-ins that the browser cannot tell apart, neither is caught: for as
// long as one of them may be under way, nothing at all is caught where they end. So it is too if
// the button waits for one service, and what another has opened could be anybody's. That is on
// the disk, as a sign-in can outlast the browser. A page can open one without a press: so none is
// trusted to name what is its own.
//
// The popup, the set-up page and the background all do this, at any time. What
// changes something does it under a lock that they share, one after the other.

import { getServices, isAllowed, LOCAL_HOSTS, MOST_SERVICES, noteLast } from "./service.js";

const MOST = 5 * 60_000;
const ALARM = "stop-waiting";
// Every minute, for an end that did not come: the alarm of a browser may not
// count the time that a computer slept.
const LOOK = "look";
// Any address here, and nothing in front of the host.
const LOCAL = "^http://(localhost|127\\.0\\.0\\.1)(:[0-9]+)?/.*$";
const CATCH = 1;
// One for each service. The first is the only one that version 1.1 had.
const LEAVE_SERVICES = [2, ...Array.from({ length: MOST_SERVICES - 1 }, (_, at) => 100 + at)];
const RULES = [CATCH, ...LEAVE_SERVICES];

// Longer than above: somebody may have to look for a second factor.
const MOST_EXPECTING = 10 * 60_000;
const EXPECTING_ALARM = "stop-expecting";
// So many for each service: none can push out what waits for another.
const MOST_EXPECTED = 5;
// The numbers of their rules.
const EXPECTED = Array.from({ length: MOST_EXPECTED * MOST_SERVICES }, (_, at) => 10 + at);
// The numbers of the rules for ends at which nothing is caught. The last is for all others.
const BLOCKED = Array.from({ length: 20 }, (_, at) => 200 + at);
const ALL_ENDS = "*";
const UNBLOCK = "unblock";
// Of the rules. What is known exactly comes before the next page, and what is left alone before all.
const [NEXT_FIRST, EXACT_FIRST, LEAVE_FIRST] = [1, 2, 3];
// More than any program uses. The browser limits what an expression may need.
const LONGEST_END = 1024;
const LONGEST_STATE = 4096;
// How much of a `state` is compared, as much as the browser takes: Chromium takes less of one
// with characters that can be written in several ways. The page compares the whole of it.
const COMPARED_STATES = [256, 128, 96, 80, 64, 48, 32, 24, 16];
// One that is shorter somebody could guess: as in the service's pages.
const LEAST_STATE = 16;
// How long the window of a sign-in may take to ask for its end.
const MOST_CLOSING = 60_000;
const FORGET = "forget";

const redirectTo = (service) => ({ type: "redirect", redirect: { regexSubstitution: `${service}/finish#\\0` } });
const serviceOf = ({ action }) => new URL(action.redirect.regexSubstitution).origin;

// The browser itself changes the address, before it sends a request.
const rulesFor = (service, services) => [
  {
    id: CATCH,
    priority: NEXT_FIRST,
    condition: {
      regexFilter: LOCAL,
      resourceTypes: ["main_frame"],
      // Never another: the browser would send the body of a form, with the
      // code in it, on to the service.
      requestMethods: ["get"],
    },
    // `\0` is the whole address as it is. After the `#` no server gets it.
    action: redirectTo(service),
  },
  ...leaving(services),
];
// The pages of the services themselves, whichever one it waits for.
const leaving = (services) =>
  services.map((service, at) => ({
    id: LEAVE_SERVICES[at],
    priority: LEAVE_FIRST,
    condition: { regexFilter: `^${service.replaceAll(".", "\\.")}/`, resourceTypes: ["main_frame"] },
    action: { type: "allow" },
  }));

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

// Where a sign-in ends, or null if that is nowhere that this ever looks at.
function endOf(end, services) {
  if (typeof end !== "string") return null;
  let url;
  try {
    url = new URL(end);
  } catch {
    return null;
  }
  const isLocal = url.protocol === "http:" && LOCAL_HOSTS.includes(url.hostname);
  return isLocal && !services.includes(url.origin) ? url : null;
}

// After a `state` of which only the beginning is compared.
const OPEN = ".*$";
// Whether one address could be what both look for: the same end, and a `state` that begins alike
// as far as it is compared. The page of a service tells its own apart, but not another's.
function isAlike(one, other) {
  const partsOf = (regex) => {
    const isOpen = regex.endsWith(OPEN);
    const rest = isOpen ? OPEN : "(?:[&#].*)?$";
    return { isOpen, compared: regex.slice(0, -rest.length) };
  };
  const [short, long] = [partsOf(one), partsOf(other)].sort((a, b) => a.compared.length - b.compared.length);
  return long.compared === short.compared || (short.isOpen && long.compared.startsWith(short.compared));
}

const beginOf = (end) => `^${escaped(end)}\\?`;
// The end in such an expression.
const placeOf = (filter) => filter.slice(1, filter.indexOf("\\?(?:.*&)?state=")).replace(/\\(.)/g, "$1");

// What the browser looks for: this host, port and path, and this `state`. Null if it takes none
// of these.
async function expressionFor(end, state) {
  if (state.length > LONGEST_STATE) return null;
  const characters = [...state];
  for (const most of COMPARED_STATES) {
    const compared = characters.slice(0, most).map(anyWay).join("");
    // Both browsers compare what is after a "#" too, and some providers add it.
    // To its end in any case: Firefox hands over only what was compared.
    const rest = characters.length > most ? OPEN : "(?:[&#].*)?$";
    const regex = `${beginOf(end)}(?:.*&)?state=${compared}${rest}`;
    const can = { regex, isCaseSensitive: true, requireCapturing: true };
    if ((await chrome.declarativeNetRequest.isRegexSupported(can)).isSupported) return regex;
  }
  return null;
}

// Whether the rule sends this request to the service. It is looked at and
// forgotten.
export function isCaught({ method, url }, services) {
  return method === "GET" && new RegExp(LOCAL).test(url) && !services.includes(new URL(url).origin);
}

const alone = (work) => navigator.locks.request("waiting", work);

// Until when it waits for the next page at the latest, and for which service. Null if it does
// not, or has no end, or the service is none any more.
async function nextOne() {
  const rules = await chrome.declarativeNetRequest.getSessionRules();
  const alarm = await chrome.alarms.get(ALARM);
  const rule = rules.find(({ id }) => id === CATCH);
  if (!rule || !alarm || !(await getServices()).includes(serviceOf(rule))) return null;
  // An alarm may ring a moment early. One further away than it was ever set is
  // from before the clock was changed.
  const left = alarm.scheduledTime - Date.now();
  return left > 500 && left <= MOST + 1000 ? { until: alarm.scheduledTime, service: serviceOf(rule) } : null;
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

// Ends at which nothing is caught, `{ end, until }`. If the clock was set back meanwhile, it is
// not for longer than it ever was.
async function readBlocked() {
  const { blocked } = await chrome.storage.local.get("blocked");
  const now = Date.now();
  return (blocked ?? []).filter(({ until }) => until > now).map(({ end, until }) => ({ end, until: Math.min(until, now + MOST_EXPECTING) }));
}
const isBlockedAt = (blocked, place) => blocked.some(({ end }) => end === place || end === ALL_ENDS);
const blocking = ({ end }, at) => ({
  id: BLOCKED[at],
  priority: LEAVE_FIRST,
  condition: { regexFilter: end === ALL_ENDS ? LOCAL : `^${escaped(end)}(?:[?#].*)?$`, isUrlFilterCaseSensitive: true, resourceTypes: ["main_frame"] },
  action: { type: "allow" },
});
// Makes their rules and their end agree with what is stored.
async function block() {
  const blocked = await readBlocked();
  if (blocked.length > 0) await chrome.alarms.create(UNBLOCK, { when: Math.min(...blocked.map(({ until }) => until)) + 1 });
  else await chrome.alarms.clear(UNBLOCK);
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: BLOCKED, addRules: blocked.map(blocking) });
  if (blocked.length > 0) await chrome.storage.local.set({ blocked });
  else await chrome.storage.local.remove("blocked");
  return blocked;
}
// From now on nothing is caught at these ends, for as long as a sign-in may take that ends there.
async function blockAt(places) {
  let blocked = await readBlocked();
  const expected = await readExpected();
  const until = Date.now() + MOST_EXPECTING;
  for (const place of places) {
    const hasRoom = blocked.length < BLOCKED.length - 1 || blocked.some(({ end }) => end === place);
    const mine = hasRoom && place.length <= LONGEST_END ? place : ALL_ENDS;
    blocked = [...blocked.filter(({ end }) => end !== mine), { end: mine, until }];
  }
  await chrome.storage.local.set({ blocked });
  await tidy();
  // The pages that opened them have said that it goes by itself.
  for (const { filter, service, tab } of expected) {
    const place = placeOf(filter);
    if (tab === undefined || !isBlockedAt(blocked, place)) continue;
    await chrome.tabs.sendMessage(tab, { kind: "blocked", service, end: place }, { frameId: 0 }).catch(() => {});
  }
}

// Leaves only these, of `{ rule, until, at, windows, tab, isOwn }`, and `added`, the rule of one
// that is new.
async function expectOnly(list, added = []) {
  const left = new Set(list.map(({ rule }) => rule));
  // First what ends them.
  await write("expected", list.map(({ rule, until, at, windows, tab, isOwn }) => ({ rule, until, at, windows, tab, isOwn })));
  if (list.length > 0) await chrome.alarms.create(EXPECTING_ALARM, { when: Math.min(...list.map(({ until }) => until)) });
  else await chrome.alarms.clear(EXPECTING_ALARM);
  const replaced = added.map(({ id }) => id);
  const removeRuleIds = [...EXPECTED.filter((id) => !left.has(id)), ...replaced];
  await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds, addRules: added });
}

// Those that still count, each with its `service` and what its rule looks for. One that ends
// further away than it ever could is from before the clock was changed. The service may have been
// removed, or be at that end itself, or nothing may be caught there any more.
async function readExpected() {
  const now = Date.now();
  const all = await chrome.declarativeNetRequest.getSessionRules();
  const rules = new Map(all.filter(({ id }) => EXPECTED.includes(id)).map((rule) => [rule.id, rule]));
  const [services, blocked] = [await getServices(), await readBlocked()];
  const list = (await read("expected")).filter(({ rule }) => rules.has(rule)).map((one) => {
    const rule = rules.get(one.rule);
    return { ...one, service: serviceOf(rule), filter: rule.condition.regexFilter };
  });
  return list.filter(
    ({ service, until, at, filter }) =>
      services.includes(service) &&
      !services.includes(`http://${at}`) &&
      !isBlockedAt(blocked, placeOf(filter)) &&
      until > now &&
      until <= now + MOST_EXPECTING + 1000,
  );
}

// Ends what is over, and makes the look and the icon agree with the rest.
async function tidy() {
  // First of all: what is left alone comes before what is caught.
  const blocked = await block();
  const waits = await nextOne();
  if (waits === null) await endNext();
  // One may have been added since.
  else await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: LEAVE_SERVICES, addRules: leaving(await getServices()) });
  const expected = await readExpected();
  await expectOnly(expected);
  const isWaiting = waits !== null || expected.length > 0;
  if (!isWaiting && blocked.length === 0) await chrome.alarms.clear(LOOK);
  else if (!(await chrome.alarms.get(LOOK))) await chrome.alarms.create(LOOK, { periodInMinutes: 1 });
  await show(isWaiting);
  await forget();
  return { waits, blocked, expects: expected.map(({ until, at, service }) => ({ until, at, service })) };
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

// What the button began for another service goes on: only a press ends that.
async function endNextOf(service) {
  if ((await nextOne())?.service === service) await endNext();
}

export const wait = (service) =>
  alone(async () => {
    const services = await getServices();
    if (!services.includes(service) || !(await isAllowed())) throw new Error("it is not set up");
    // What other pages wait for comes before this. So it has to be theirs for sure.
    const unsure = (await readExpected()).filter((one) => one.service !== service && !one.isOwn);
    if (unsure.length > 0) await blockAt(unsure.map(({ filter }) => placeOf(filter)));
    // The end first: a rule without one would stay.
    await chrome.alarms.create(ALARM, { when: Date.now() + MOST });
    await chrome.alarms.create(LOOK, { periodInMinutes: 1 });
    await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: RULES, addRules: rulesFor(service, services) });
    await show(true);
    await noteLast(service);
  });

// Waits for the one sign-in that ends at `end` with this `state`, and says whether it does:
// `isExpected`, and `isBlocked` if nothing is caught there for a while. If somebody has pressed
// the button for the same service before, it was for this one: what else opens on localhost is
// left alone from now on. `service` is whose page has opened it, in this `tab`, as the browser says.
export const expect = (end, state, service, tab) =>
  alone(async () => {
    const services = await getServices();
    const url = endOf(end, services);
    if (!url || !services.includes(service) || !(await isAllowed())) return { isExpected: false };
    const place = url.origin + url.pathname;
    const blockIt = async () => {
      await blockAt([place]);
      return { isExpected: false, isBlocked: true };
    };
    // This one is under way too, and so it is for longer.
    if (isBlockedAt(await readBlocked(), place)) return blockIt();

    // Without a `state`, or with one to be guessed, it could be that of any program on this computer.
    const hasState = typeof state === "string" && state.length >= LEAST_STATE;
    const isUsual = place.length <= LONGEST_END && !url.username && !url.password;
    const regexFilter = hasState && isUsual ? await expressionFor(place, state) : null;
    // Whether nobody else's can be taken for it: compared as a whole.
    const isOwn = regexFilter !== null && !regexFilter.endsWith(OPEN);
    const expected = await readExpected();
    // The page opens it whatever this says. So the rule of another service could take its code
    // there, or this one that of another's.
    const address = typeof state === "string" ? `${place}?state=${encodeURIComponent(state.toWellFormed())}` : place;
    const isTaken = ({ filter }) => new RegExp(filter).test(address) || (regexFilter !== null && isAlike(filter, regexFilter));
    const next = await nextOne();
    const isUnsure = next !== null && next.service !== service && !isOwn;
    if (isUnsure || expected.some((one) => one.service !== service && isTaken(one))) return blockIt();
    if (!regexFilter) return { isExpected: false };

    const condition = { regexFilter, isUrlFilterCaseSensitive: true, resourceTypes: ["main_frame"], requestMethods: ["get"] };
    // The oldest of this service goes when there are too many.
    const others = expected.filter(({ filter }) => filter !== regexFilter);
    const mine = others.filter((one) => one.service === service);
    const tooMany = mine.slice(0, Math.max(0, mine.length + 1 - MOST_EXPECTED));
    const left = others.filter((one) => !tooMany.includes(one));
    const rule = EXPECTED.find((id) => !left.some((other) => other.rule === id));
    const windows = (await chrome.windows.getAll()).map(({ id }) => id);
    await expectOnly(
      [...left, { rule, until: Date.now() + MOST_EXPECTING, at: url.host, windows, tab, isOwn }],
      [{ id: rule, priority: EXACT_FIRST, condition, action: redirectTo(service) }],
    );
    await endNextOf(service);
    await tidy();
    return { isExpected: true };
  });

export const stop = () =>
  alone(async () => {
    await expectOnly([]);
    await endNext();
    await write("closing", []);
    await tidy();
  });

// Ends only what was opened in this service, and with `isAll` also what the button began for it.
export const stopFor = (service, isAll) =>
  alone(async () => {
    await expectOnly((await readExpected()).filter((one) => one.service !== service));
    if (isAll) await endNextOf(service);
    await tidy();
  });

// The rule sent a request to the service. This may be told late: a request from
// before the click has nothing to do with this waiting.
export const caught = ({ timeStamp, url, tabId }) =>
  alone(async () => {
    // It was left alone.
    const { origin, pathname } = new URL(url);
    if (isBlockedAt(await readBlocked(), origin + pathname)) return;
    const expected = await readExpected();
    const mine = expected.find(({ filter }) => new RegExp(filter).test(url));
    if (mine && timeStamp >= mine.until - MOST_EXPECTING) {
      await forget([{ tab: tabId, windows: mine.windows, service: mine.service, until: Date.now() + MOST_CLOSING }]);
      await expectOnly(expected.filter((one) => one !== mine));
      // Also if it was pressed after "Open": one sign-in has come.
      await endNextOf(mine.service);
      await tidy();
      return;
    }
    const next = await nextOne();
    if (next === null || timeStamp >= next.until - MOST) await endNext();
    await tidy();
  });

// The page in this tab has handed its sign-in over. Closes the window if it is the
// one that was opened for it: it came after "Open", and has nothing else in it.
export const closeWindow = (tab, service) =>
  alone(async () => {
    const closing = await read("closing");
    const mine = closing.find((one) => one.tab === tab && one.service === service && one.until > Date.now());
    if (!mine) return;
    await write("closing", closing.filter((one) => one !== mine));
    await forget();
    const { windowId } = await chrome.tabs.get(tab);
    const { type, tabs } = await chrome.windows.get(windowId, { populate: true });
    if (type === "popup" && tabs.length === 1 && !mine.windows.includes(windowId)) await chrome.windows.remove(windowId);
  });

// Makes the rules, their ends and the icon agree, whatever happened before, and says
// what it waits for: `waits` is for the next page, with until when, or null, and `expects`
// has each sign-in that was opened, with where it ends and until when. Both have their service.
// `blocked` has the ends at which nothing is caught, and until when.
export const settle = () => alone(tidy);
