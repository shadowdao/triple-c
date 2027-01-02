// What the extension does in a browser, with a provider, a service and a program
// on `localhost` that are all stand-ins. Usage: tests.mjs DIRECTORY BROWSER
// SOURCE PACKAGE [TEST], started by run.sh.

import fs from "node:fs";
import { startChromium } from "./chromium.mjs";
import { startFirefox } from "./firefox.mjs";
import { startServers } from "./servers.mjs";

// Every character that something on the way could encode, decode or cut off.
const QUERY = "/oidc/callback?code=a%2Fb+c%20d%3D%26&state=x==&e=%C3%A9&u=http://y.example/?z=1&p=|&b=\\0\\1&iss=https%3A%2F%2Fop";
// Only so that nothing runs for ever: no test is about how long something takes.
const MOST = 400_000;

function check(isSo, what) {
  if (!isSo) throw new Error(what);
}

async function until(what, isSo, most = 120_000) {
  const end = Date.now() + most;
  for (;;) {
    // A page that is being left cannot be asked.
    if (await Promise.resolve(isSo()).catch(() => false)) return;
    if (Date.now() > end) throw new Error(`not within ${most / 1000} s: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

// What the browser itself has of the extension.
const stateOf = (own) =>
  own.evaluate(async () => {
    const rules = await chrome.declarativeNetRequest.getSessionRules();
    const alarms = await chrome.alarms.getAll();
    return {
      rules: rules.length,
      alarms: Object.fromEntries(alarms.map((alarm) => [alarm.name, alarm])),
      badge: await chrome.action.getBadgeText({}),
      title: await chrome.action.getTitle({}),
      stored: { ...(await chrome.storage.local.get()), ...(await chrome.storage.session.get()) },
    };
  });
const isIdle = async (own) => {
  const state = await stateOf(own);
  // Two alarms may be left: by them it forgets which window it may close, and whose a port was.
  const alarms = Object.keys(state.alarms).filter((name) => !["forget", "port-over"].includes(name));
  return state.rules === 0 && state.badge === "" && alarms.length === 0;
};
const idle = (own) => until("it no longer waits", () => isIdle(own));

const isGranted = (own, address) =>
  own.evaluate((origin) => chrome.permissions.contains({ origins: [origin] }), `https://${new URL(address).hostname}/*`);

// Adds a service on the set-up page, and lets the browser use the address if it asks, which it
// does unless it has the permission.
async function add(browser, own, address) {
  await own.fill("Address of the service", address);
  await press(browser, own, "Add", address.trim());
}
// What the button began is over, and so many rules are left.
const idleBut = (own, rules) =>
  until("the button waits no more", async () => {
    const state = await stateOf(own);
    return state.badge === "" && state.rules === rules;
  });
async function press(browser, own, name, address) {
  const asks = browser.answer && !address.startsWith("http://localhost") && !(await isGranted(own, address));
  await own.click(name);
  if (asks) await browser.answer(true);
}

async function setUp(browser, servers, ...addresses) {
  const own = await browser.openOwn("setup.html");
  for (const address of addresses.length > 0 ? addresses : [servers.service]) {
    // So that this is not said of the one before.
    await own.reload();
    await add(browser, own, address);
    await until("it is added", async () => (await own.text()).includes("Added."));
  }
  // It asked whether the service is there.
  servers.asked.service.length = 0;
  return own;
}
const servicesOf = async (own) => (await own.evaluate(() => chrome.storage.local.get())).services;

// Leaves this address as version 1.1 has stored it. The first thing that Firefox stores
// waits for the disk almost thirty times, one after the other, and a script may take 30 s:
// with a busy disk that is too little. So no script waits for it.
async function store(own, service) {
  await own.evaluate((service) => void chrome.storage.local.set({ service }), service);
  await until("it is stored", async () => (await own.evaluate(() => chrome.storage.local.get())).service === service);
}

async function wait(browser) {
  const popup = await browser.openOwn("popup.html");
  await until("the button is there", async () => (await popup.text()).includes("Wait for a sign-in"));
  await popup.click("Wait for a sign-in");
  await until("it waits", async () => (await stateOf(popup)).badge === "ON");
  // The popup says it a moment later than the icon.
  await until("the button to stop is there", async () => (await popup.text()).includes("Stop waiting"));
  return popup;
}

const isGiven = (tab, address) =>
  until(`the service was given ${address.slice(0, 100)}`, async () => (await tab.given()) === address);

// What the pages of the service say to the extension, and hear from it. Without an
// answer it is null.
const NAME = "triple-c-sign-in";
const says = async (tab, message, answer) =>
  (await tab.evaluate(
    ([to, message, answer]) =>
      new Promise((resolve) => {
        const id = Math.random();
        addEventListener("message", ({ data }) => {
          if (data?.from === to && data.kind === answer && [undefined, id].includes(data.id)) resolve({ ...data });
        });
        postMessage({ to, id, ...message }, location.origin);
        // What comes at all comes much sooner, and a test that needs it tries again.
        setTimeout(() => resolve(null), 3000);
      }),
    [NAME, message, answer],
  )) ?? null;
const isHeard = (tab) => until("the extension answers the page", async () => (await says(tab, { kind: "hello" }, "here")) !== null);
const isExpected = async (tab, end, state) => (await says(tab, { kind: "expect", end, state }, "expected"))?.isExpected;
const isBlocked = async (tab, end, state) => {
  const { isExpected, isBlocked } = (await says(tab, { kind: "expect", end, state }, "expected")) ?? {};
  return isExpected === false && isBlocked === true;
};
// As if the ten minutes were over.
const forgetPorts = (own) =>
  own.evaluate(async () => {
    const { settle, stop } = await import(chrome.runtime.getURL("waiting.js"));
    await stop();
    await chrome.storage.local.remove("ports");
    await settle();
  });
const portsOf = async (own) => ((await stateOf(own)).stored.ports ?? []).map(({ port, service }) => `${port} ${service}`).sort().join();
// As the button does it. In a page that has just come: one that was left has nothing.
const waitFor = (own, service) => own.evaluate(async (one) => (await import(chrome.runtime.getURL("waiting.js"))).wait(one), service);
// Whom these reach: neither service, but what listens on this computer.
async function reachNobody(browser, addresses) {
  for (const address of addresses) {
    const tab = await browser.open();
    await tab.go(address);
    check((await tab.title()) === "Program", `${address.slice(0, 120)} went to ${await tab.url()}`);
    await tab.close();
  }
}
const remove = async (own, service) => {
  await own.click(`Remove ${service}`);
  await until("it asks", async () => (await own.text()).includes("Remove it?"));
  await own.click(`Yes, remove ${service}`);
};

// The page of the service from which a sign-in is opened, that the extension hears.
async function openTerminal(browser, service) {
  const tab = await browser.open();
  await tab.go(`${service}/terminal`);
  await isHeard(tab);
  return tab;
}
async function expects(tab, address, state) {
  const { origin, pathname } = new URL(address);
  check((await isExpected(tab, origin + pathname, state)) === true, `it does not expect ${address}`);
}
const STATE = "Zm9v-YmFy_0123456789.~+/=";
const windowsOf = (own) => own.evaluate(async () => (await chrome.windows.getAll()).map(({ id, type }) => ({ id, type })));
// As the page opens it. A press is needed, or the browser blocks it.
async function openWindow(tab, address, features = "popup,noopener,width=600,height=700") {
  await tab.evaluate(
    ([address, features]) => {
      const button = document.createElement("button");
      button.textContent = `Open ${(window.opened = (window.opened ?? 0) + 1)}`;
      button.onclick = () => window.open(address, "_blank", features);
      document.body.replaceChildren(button);
    },
    [address, features],
  );
  await tab.click(await tab.evaluate(() => document.querySelector("button").textContent));
}

const TESTS = {
  async a_sign_in_that_the_service_has_opened_needs_no_press({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    check((await says(terminal, { kind: "hello" }, "here")).version === "1.2.0", "it does not say its version");
    const address = `${local}/oidc/callback?code=a%2Fb+c&state=${encodeURIComponent(STATE)}&iss=x`;
    await expects(terminal, address, STATE);
    check((await stateOf(own)).badge === "ON", "nobody sees that it waits");
    servers.asked.service.length = 0;
    const tab = await browser.open();
    await tab.go(servers.provider("/sign-in", address));
    await tab.click("Go");
    await isGiven(tab, address);
    check(servers.asked.local.length === 0, "the program on this computer heard of it");
    check(servers.asked.service.every(({ path }) => path === "/finish"), "the service's log has the address");
    await idle(own);
    await tab.go(address);
    check((await tab.title()) === "Program", "a second one was caught");
  },

  async only_the_sign_in_that_was_opened_is_caught({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    await expects(terminal, `${local}/callback`, STATE);
    const state = encodeURIComponent(STATE);
    const others = [
      // A program on this computer that signs in at the same port.
      "/callback?code=1&state=another-one-0123456789",
      `/callback?code=1&state=${state}x`,
      `/callback?code=1&state=${state.toLowerCase()}`,
      `/callback?code=1&xstate=${state}`,
      `/callback2?code=1&state=${state}`,
      `/x/callback?code=1&state=${state}`,
      "/callback",
      "/",
    ].map((path) => local + path);
    others.push(`${local.replace("localhost", "127.0.0.1")}/callback?state=${state}`);
    const tab = await browser.open();
    for (const address of others) {
      await tab.go(address);
      check((await tab.title()) === "Program", `it caught ${address}`);
    }
    // A form, and a frame.
    await tab.go(servers.provider("/form-post", `${local}/callback?state=${state}`));
    const before = servers.asked.local.length;
    await tab.click("Go");
    await until("the form arrived", () => servers.asked.local.length > before);
    await tab.go(servers.provider("/frame", `${local}/callback?state=${state}`));
    check((await stateOf(own)).rules === 1, "it stopped waiting");
    // However a provider writes the same, and some put something behind it.
    const written = `${local}/callback?state=${STATE.replace("+", "%2b").replace("=", "%3d").replace("~", "%7E")}#_=_`;
    await tab.go(written);
    await isGiven(tab, written);
    await idle(own);
  },

  async opening_a_sign_in_ends_what_the_button_began({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const popup = await browser.openOwn("popup.html");
    const sees = (text) => until(`the popup says "${text}"`, async () => (await popup.text()).includes(text));
    const mine = `${local}/own?code=1&state=of-this-computer-0123`;
    const address = `${local}/callback?state=${encodeURIComponent(STATE)}`;
    await sees("Wait for a sign-in");
    const tab = await browser.open();
    // As people did it with 1.0, and the other way round.
    for (const isFirst of [true, false]) {
      if (!isFirst) await expects(terminal, address, STATE);
      await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).wait((await chrome.storage.local.get()).services[0]));
      await sees("Waiting for any sign-in");
      if (isFirst) {
        await expects(terminal, address, STATE);
        await until("the popup says only the other", async () => !(await popup.text()).includes("Waiting for any sign-in"));
        await tab.go(mine);
        check((await tab.title()) === "Program", "it took one of this computer before");
      }
      await sees("Waiting for the sign-in that you have opened in Triple-C");
      await sees(`It ends at ${new URL(local).host}`);
      await tab.go(address);
      await isGiven(tab, address);
      await idle(own);
      await tab.go(mine);
      check((await tab.title()) === "Program", "it took one of this computer afterwards");
    }
  },

  async two_sign_ins_at_once_end_one_by_one({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const [one, other] = ["first", "second"].map((name) => `${local}/callback?code=1&state=${name}-0123456789abc`);
    await expects(terminal, one, "first-0123456789abc");
    await expects(terminal, other, "second-0123456789abc");
    const tab = await browser.open();
    await tab.go(other);
    await isGiven(tab, other);
    await until("one has ended", async () => (await stateOf(own)).rules === 1);
    check((await stateOf(own)).badge === "ON", "it stopped waiting for the other");
    await tab.go(one);
    await isGiven(tab, one);
    await idle(own);
  },

  async a_state_that_the_browser_refuses_is_not_expected({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    // Chromium takes no rule for it, and Firefox does. Either way the answer is true, and what
    // the button began goes on if the sign-in is not expected.
    await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).wait((await chrome.storage.local.get()).services[0]));
    const isTaken = await isExpected(terminal, `${local}/callback`, "ü".repeat(80));
    const { rules, badge } = await stateOf(own);
    check(badge === "ON" && rules === (isTaken ? 1 : 2), `${isTaken}, with ${rules} rules`);
  },

  async whatever_a_state_is_made_of_it_is_waited_for({ browser, servers, local }) {
    await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const tab = await browser.open();
    const states = [
      JSON.stringify({ from: "a program", to: "http://localhost:1/x?y=z", n: "0123456789".repeat(9) }),
      "a b+c/d=".repeat(20),
      "x".repeat(300),
      "xyz&iss=https://provider.example#50%",
    ];
    for (const state of states) {
      const address = `${local}/callback?code=1&state=${encodeURIComponent(state)}`;
      await expects(terminal, address, state);
      await tab.go(address.replace("code=1&state=", "code=1&state=z"));
      check((await tab.title()) === "Program", "it caught another");
      await tab.go(address);
      await isGiven(tab, address);
    }
    // Those that begin alike are told apart, as far as the browser compares them.
    await expects(terminal, `${local}/callback`, `${"x".repeat(42)}1`);
    await tab.go(`${local}/callback?state=${"x".repeat(42)}2`);
    check((await tab.title()) === "Program", "it caught one that begins alike");
    // What is after the `state` is not a part of it.
    await expects(terminal, `${local}/callback`, "xyz&iss=https://provider.example");
    await tab.go(`${local}/callback?state=xyz&iss=https%3A%2F%2Fprovider.example&code=1`);
    check((await tab.title()) === "Program", "it caught one with another state");
  },

  async what_is_no_end_of_a_sign_in_is_not_expected({ browser, servers, local }) {
    const own = await setUp(browser, servers, `${servers.localService}/terminal`);
    const terminal = await openTerminal(browser, servers.localService);
    const ends = [
      "", null, 5, "https://localhost:1/cb", "http://service.example/cb", "http://localhost.example/", "http://me@localhost:1/cb",
      "http://[::1]:1/cb", "javascript:alert(1)", `${servers.localService}/terminal`, `http://localhost:1/${"long".repeat(2000)}`,
    ];
    for (const end of ends) check((await isExpected(terminal, end, STATE)) === false, `it expects ${end}`);
    // Without a `state` it could be any program's of this computer.
    for (const state of [null, undefined, "", 5, {}, "long".repeat(2000)]) {
      check((await isExpected(terminal, `${local}/callback`, state)) === false, `it expects the state ${state}`);
    }
    check(await isIdle(own), "it waits");
    // What the expression has to take as it is.
    const strange = `${local}/a.b(c)*[d]$/%7Bx%7D`;
    await expects(terminal, strange, "a.b*c(d)[e]{f}^$|\\é0123456789");
    const tab = await browser.open();
    await tab.go(`${local}/aXb(c)*[d]$/%7Bx%7D?state=${encodeURIComponent("a.b*c(d)[e]{f}^$|\\é0123456789")}`);
    check((await tab.title()) === "Program", "a dot is any letter");
    const address = `${strange}?state=${encodeURIComponent("a.b*c(d)[e]{f}^$|\\é0123456789")}`;
    await tab.go(address);
    await isGiven(tab, address);
  },

  async it_expects_five_of_a_service_at_most_and_ten_minutes_at_most({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const state = (n) => `number-${n}-0123456789`;
    const before = Date.now();
    for (let n = 0; n < 6; n += 1) await expects(terminal, `${local}/callback`, state(n));
    // The same again is the same.
    await expects(terminal, `${local}/callback`, state(5));
    check((await stateOf(own)).rules === 5, "it expects another number");
    const tab = await browser.open();
    await tab.go(`${local}/callback?state=${state(0)}`);
    check((await tab.title()) === "Program", "the oldest did not go");
    const { alarms, stored } = await stateOf(own);
    const least = Math.min(...stored.expected.map(({ until }) => until));
    check(least >= before + 10 * 60_000 && least <= Date.now() + 10 * 60_000, `it waits until ${least}`);
    check(Math.abs(alarms["stop-expecting"].scheduledTime - least) < 1000, "no alarm ends it");
    check(alarms.look?.periodInMinutes === 1, "it does not look");
    // The time of two is over, while the background is ended.
    await terminal.close();
    await own.go("about:blank");
    const page = await browser.openOwn("manifest.json");
    await browser.stopBackground();
    await page.evaluate(async () => {
      const { expected } = await chrome.storage.session.get("expected");
      for (const one of expected.slice(0, 2)) one.until = Date.now() - 1;
      await chrome.storage.session.set({ expected });
      await chrome.alarms.create("stop-expecting", { when: Date.now() });
    });
    await until("two have ended", async () => (await stateOf(page)).rules === 3);
    // One whose end is too far away, as after a clock was set back, and rules of which nothing is known.
    await page.evaluate(async () => {
      const { expected } = await chrome.storage.session.get("expected");
      await chrome.storage.session.set({ expected: [{ ...expected[0], until: Date.now() + 60 * 60_000 }] });
      await chrome.alarms.create("look", { when: Date.now(), periodInMinutes: 1 });
    });
    await idle(page);
  },

  async only_the_window_of_the_sign_in_is_closed({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const closes = () => browser.inWindow("/finish", (page) => page.evaluate(() => {
      postMessage({ to: "triple-c-sign-in", kind: "close" }, location.origin);
    }));
    const windows = async (many) => until(`there are ${many} windows`, async () => (await windowsOf(own)).length === many);
    const first = (await windowsOf(own)).length;
    // One that was there before.
    await openWindow(terminal, `${servers.service}/old`);
    await windows(first + 1);
    const address = `${local}/callback?code=1&state=${encodeURIComponent(STATE)}`;
    await expects(terminal, address, STATE);
    await browser.inWindow("/old", (page) => page.evaluate((to) => void setTimeout(() => (location.href = to)), address));
    await idle(own);
    await closes();
    await terminal.evaluate(() => new Promise((resolve) => setTimeout(resolve, 2000)));
    check((await windowsOf(own)).length === first + 1, "it closed a window that was there before");
    // One that nobody was sent to by the rule.
    await openWindow(terminal, `${servers.service}/finish`);
    await windows(first + 2);
    // The one that was opened for it.
    await expects(terminal, address, STATE);
    await openWindow(terminal, servers.provider("/redirect", address));
    await windows(first + 3);
    await idle(own);
    // All pages of the service ask for it now, and only one gets it.
    await closes();
    await windows(first + 2);
    await terminal.evaluate(() => new Promise((resolve) => setTimeout(resolve, 2000)));
    check((await windowsOf(own)).length === first + 2, "it closed another window too");
    // Nor one like all that somebody has opened meanwhile, and gone on in.
    await expects(terminal, address, STATE);
    await own.evaluate((url) => chrome.windows.create({ url }), address);
    await windows(first + 3);
    await idle(own);
    await closes();
    await terminal.evaluate(() => new Promise((resolve) => setTimeout(resolve, 2000)));
    check((await windowsOf(own)).length === first + 3, "it closed a window that is no popup");
    // In a tab beside others nothing is closed.
    await expects(terminal, address, STATE);
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
    await tab.evaluate(() => postMessage({ to: "triple-c-sign-in", kind: "close" }, location.origin));
    await terminal.evaluate(() => new Promise((resolve) => setTimeout(resolve, 2000)));
    check((await tab.title()) === "Finish", "it closed a tab");
  },

  async a_window_with_something_else_in_it_stays({ browser, servers }) {
    const own = await setUp(browser, servers);
    // No browser here lets a pop-up have two tabs, so this says that it has.
    const closed = await own.evaluate(async () => {
      const { closeWindow } = await import(chrome.runtime.getURL("waiting.js"));
      const seen = [];
      chrome.tabs.get = async () => ({ windowId: 7 });
      chrome.windows.remove = async (id) => void seen.push(id);
      for (const many of [2, 1]) {
        chrome.windows.get = async () => ({ type: "popup", tabs: Array(many).fill({}) });
        await chrome.storage.session.set({ closing: [{ tab: 5, service: "https://a.example", windows: [], until: Date.now() + 60_000 }] });
        // Nor for another service.
        await closeWindow(5, "https://b.example");
        seen.push("not yet");
        await closeWindow(5, "https://a.example");
        seen.push(`after ${many}`);
      }
      return seen.join();
    });
    check(closed === "not yet,after 2,not yet,7,after 1", `it closed: ${closed}`);
  },

  async which_windows_there_were_is_forgotten({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const address = `${local}/callback?state=${encodeURIComponent(STATE)}`;
    const tab = await browser.open();
    const kept = async () => Object.keys(await own.evaluate(() => chrome.storage.session.get())).join();
    await expects(terminal, address, STATE);
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
    check((await kept()) === "closing", `it has ${await kept()}`);
    // Its page never asks. The same end, only sooner.
    await own.evaluate(async () => {
      const { closing } = await chrome.storage.session.get("closing");
      await chrome.storage.session.set({ closing: closing.map((one) => ({ ...one, until: Date.now() - 1 })) });
      await chrome.alarms.create((await chrome.alarms.getAll())[0]?.name ?? "none", { when: Date.now() });
    });
    await until("nothing is kept", async () => (await kept()) === "");
  },

  async nobody_but_the_page_of_the_service_is_heard({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const [end, state] = [`${local}/callback`, STATE];
    // Other sites, one of them on the same host at another port.
    for (const site of [servers.provider("/", ""), servers.other, servers.neighbour]) {
      const tab = await browser.open();
      await tab.go(site);
      check((await says(tab, { kind: "hello" }, "here")) === null, `it speaks to ${site}`);
      check((await isExpected(tab, end, state)) === undefined, `it hears ${site}`);
      await tab.close();
    }
    // A frame of another site in the page of the service, and one of the service in
    // another site: neither speaks for the page.
    const terminal = await openTerminal(browser, servers.service);
    await terminal.evaluate(([src, end, state]) => new Promise((resolve) => {
      const frame = document.createElement("iframe");
      frame.onload = resolve;
      frame.src = src;
      document.body.append(frame);
    }), [`${servers.provider("/speaker", "")}&end=${encodeURIComponent(end)}&state=${encodeURIComponent(state)}`]);
    await until("the frame has spoken", () => servers.asked.spoken > 0);
    const outside = await browser.open();
    await outside.go(servers.provider("/frame", `${servers.service}/speaker?end=${encodeURIComponent(end)}&state=${encodeURIComponent(state)}`));
    await until("that frame has spoken too", () => servers.asked.spoken > 1);
    // One of the service's own in its page, that speaks to the page.
    await terminal.evaluate((src) => new Promise((resolve) => {
      const frame = document.createElement("iframe");
      frame.onload = resolve;
      frame.src = src;
      document.body.append(frame);
    }), `${servers.service}/speaker?end=${encodeURIComponent(end)}&state=${encodeURIComponent(state)}`);
    await until("the third has spoken", () => servers.asked.spoken > 2);
    await outside.evaluate(() => new Promise((resolve) => setTimeout(resolve, 2000)));
    check(await isIdle(own), "it listened to a frame");
    // Nor one of the service's own, should the script ever get into it.
    await terminal.evaluate((src) => new Promise((resolve) => {
      const frame = document.createElement("iframe");
      frame.name = "own";
      frame.onload = resolve;
      frame.src = src;
      document.body.append(frame);
    }), `${servers.service}/framed`);
    await own.evaluate(async (origin) => {
      const [{ id }] = await chrome.tabs.query({ url: `${origin.replace(/:\d+$/, "")}/terminal` });
      await chrome.scripting.executeScript({ target: { tabId: id, allFrames: true }, files: ["page.js"] });
    }, servers.service);
    const heard = await terminal.evaluate(([end, state]) => new Promise((resolve) => {
      const inside = document.querySelector("[name=own]").contentDocument;
      const script = inside.createElement("script");
      script.textContent = `addEventListener("message", ({ data }) => data?.kind === "expected" && (document.title = String(data.isExpected)));
        postMessage(${JSON.stringify({ to: "triple-c-sign-in", kind: "expect", id: 1, end, state })}, location.origin);`;
      inside.body.append(script);
      const look = setInterval(() => {
        if (!["true", "false"].includes(inside.title)) return;
        clearInterval(look);
        resolve(inside.title);
      }, 50);
    }), [end, state]);
    check(heard === "false", "a frame of the service was heard");
    check(await isIdle(own), "it listened to a frame of the service");
    // The page itself is still heard.
    await isHeard(terminal);
    await expects(terminal, end, state);
  },

  async pages_that_are_open_hear_of_it_and_of_its_end({ browser, servers }) {
    const tab = await browser.open();
    await tab.go(`${servers.service}/terminal`);
    check((await says(tab, { kind: "hello" }, "here")) === null, "it is there before it was set up");
    const own = await setUp(browser, servers);
    // Not loaded again.
    await isHeard(tab);
    // Another service is set up: this one is none any more. What is there does not wait for the rest.
    await own.evaluate((service) => chrome.storage.local.set({ services: [service] }), servers.localService);
    check((await isExpected(tab, "http://localhost:1/cb", STATE)) !== true, "it hears the service from before");
  },

  async after_an_update_the_pages_are_heard_again({ browser, servers, local }) {
    await setUp(browser, servers);
    const old = await openTerminal(browser, servers.service);
    // The browser forgets what was registered when an extension is updated.
    const own = await browser.openOwn("manifest.json");
    await own.evaluate(() => chrome.scripting.unregisterContentScripts());
    if (browser.restart) await browser.restart();
    else await browser.update();
    const page = await browser.open();
    await until("a new page is heard", async () => {
      await page.go(`${servers.service}/terminal`);
      return (await says(page, { kind: "hello" }, "here")) !== null;
    });
    await expects(page, `${local}/callback`, STATE);
    if (browser.restart) return;
    // The page that was open before has the new one, and only one.
    await isHeard(old);
    await expects(old, `${local}/callback`, STATE);
  },

  async a_set_up_of_before_goes_on_and_leads_to_the_permission({ browser, servers, address }) {
    // As 1.0 has left it: an address, and no permission for it.
    const own = await browser.openOwn("setup.html");
    await store(own, servers.other);
    const popup = await browser.openOwn("popup.html");
    await until("it says what is new", async () => (await popup.text()).includes("Let it take sign-ins by itself"));
    await popup.click("Wait for a sign-in");
    const tab = await browser.open();
    await until("it waits", async () => (await stateOf(popup)).badge === "ON");
    await tab.go(address);
    await isGiven(tab, address);
    await idle(popup);
    await own.reload();
    await until("one press is enough", async () => (await own.text()).includes("Allow"));
    // In Chromium nothing can answer the question.
    if (!browser.answer) return;
    await press(browser, own, `Allow ${servers.other}`, servers.other);
    await until("it is allowed", async () => (await own.text()).includes("Allowed."));
    await openTerminal(browser, servers.other);
    await until("the popup asks no more", async () => !(await popup.text()).includes("Let it take sign-ins by itself"));
  },

  async the_popup_says_what_it_expects_and_ends_it({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    await expects(terminal, `${local}/callback`, STATE);
    const popup = await browser.openOwn("popup.html");
    await until("it says so", async () => (await popup.text()).includes("Waiting for the sign-in that you have opened in Triple-C"));
    await popup.click("Stop waiting");
    await idle(own);
    const tab = await browser.open();
    await tab.go(`${local}/callback?state=${encodeURIComponent(STATE)}`);
    check((await tab.title()) === "Program", "it still catches");
  },

  async nothing_of_a_sign_in_is_kept({ browser, servers, local }) {
    const own = await setUp(browser, servers);
    const terminal = await openTerminal(browser, servers.service);
    const address = `${local}/callback?code=not-a-real-code&state=${encodeURIComponent(STATE)}`;
    await expects(terminal, address, STATE);
    const isClean = async (when) => {
      const { stored } = await stateOf(own);
      const text = JSON.stringify(stored);
      check(!text.includes("Zm9v") && !text.includes("not-a-real-code") && !text.includes("callback"), `${when}: ${text}`);
    };
    await isClean("waiting");
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
    await isClean("caught");
    const { stored } = await stateOf(own);
    check(Object.keys(stored).sort().join() === "closing,ports,services", `it stored more: ${Object.keys(stored)}`);
    check(stored.ports.length === 1 && Object.keys(stored.ports[0]).sort().join() === "port,service,until", "more than the port is noted");
  },

  async a_sign_in_that_a_provider_ends_at_localhost_goes_to_the_service({ browser, servers, address }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const tab = await browser.open();
    // As most do: the form is a POST, and its answer sends the browser on.
    await tab.go(servers.provider("/sign-in", address));
    await tab.click("Go");
    await isGiven(tab, address);
    check(servers.asked.local.length === 0, "the program on this computer heard of it");
    const [asked, ...more] = servers.asked.service;
    check(asked.path === "/finish" && asked.method === "GET" && more.length === 0, "the service's log has the address");
    await idle(popup);
    await until("the popup says so", async () => (await popup.text()).includes("Wait for a sign-in"));
  },

  async only_one_sign_in_is_caught({ browser, servers, address }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const tab = await browser.open();
    await tab.go(servers.provider("/redirect", address));
    await isGiven(tab, address);
    await idle(popup);
    await tab.go(address);
    check((await tab.title()) === "Program", "a second one was caught");
    check(servers.asked.service.length === 1, "the service was asked twice");
  },

  async an_address_that_is_opened_or_reloaded_is_caught_on_both_names({ browser, servers, address }) {
    await setUp(browser, servers);
    const other = address.replace("localhost", "127.0.0.1");
    for (const opened of [`${address}#a=b`, other, "http://localhost/callback?code=1"]) {
      const popup = await wait(browser);
      const tab = await browser.open();
      await tab.go(opened);
      await isGiven(tab, opened);
      await idle(popup);
      await popup.close();
      await tab.close();
    }
    check(servers.asked.local.length === 0, "the program on this computer heard of it");
    // Nothing listens there, and the person presses the button only afterwards.
    const late = "http://localhost:1023/callback?code=late";
    const tab = await browser.open();
    await tab.go(late);
    await wait(browser);
    await tab.reload();
    await isGiven(tab, late);
  },

  async a_typed_address_is_caught({ browser, servers, address }) {
    // Playwright cannot type into the address bar of Chromium.
    if (!browser.type) return "skipped";
    await setUp(browser, servers);
    await wait(browser);
    const tab = await browser.open();
    await tab.go("about:blank");
    await browser.type(address);
    await isGiven(tab, address);
    check(servers.asked.local.length === 0, "the program on this computer heard of it");
  },

  async nothing_changes_unless_it_waits({ browser, servers, address }) {
    const own = await setUp(browser, servers);
    const tab = await browser.open();
    await tab.go(address);
    check((await tab.title()) === "Program", "it was caught without having been told to");
    const popup = await wait(browser);
    await popup.click("Stop waiting");
    await idle(own);
    await tab.go(address);
    check((await tab.title()) === "Program", "it was caught after it was told to stop");
    check(servers.asked.service.length === 0, "the service was asked");
  },

  async a_submitted_form_is_left_alone({ browser, servers, address }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const tab = await browser.open();
    await tab.go(servers.provider("/form-post", address));
    await tab.click("Go");
    await until("it arrived", () => servers.asked.local.length > 0);
    check(servers.asked.local[0].body === "code=not-a-real-code", "it did not arrive as it was sent");
    check(servers.asked.service.length === 0, "the body of the form was sent to the service");
    check((await stateOf(popup)).badge === "ON", "it stopped waiting");
  },

  async what_a_page_loads_from_localhost_is_left_alone({ browser, servers, address }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const tab = await browser.open();
    await tab.go(servers.provider("/frame", address));
    await tab.go(servers.service);
    check(servers.asked.service.every((asked) => asked.path !== "/finish"), "a frame was caught");
    check((await stateOf(popup)).badge === "ON", "it stopped waiting");
  },

  async a_service_on_localhost_can_be_used_while_it_waits({ browser, servers, address }) {
    const own = await setUp(browser, servers, `${servers.localService}/terminal`);
    const popup = await wait(browser);
    const tab = await browser.open();
    await tab.go(`${servers.localService}/terminal`);
    check((await tab.title()) === "Service", "the service itself was caught");
    check((await stateOf(popup)).badge === "ON", "it stopped waiting");
    await tab.go(servers.provider("/redirect", address));
    await isGiven(tab, address);
    check((await tab.url()) === `${servers.localService}/finish`, "it went elsewhere");
    await idle(own);
  },

  async it_stops_by_itself_even_if_its_background_was_ended({ browser, servers, address }) {
    await setUp(browser, servers);
    const before = Date.now();
    const popup = await wait(browser);
    const after = Date.now();
    const { scheduledTime } = (await stateOf(popup)).alarms["stop-waiting"];
    const isFive = scheduledTime >= before + 5 * 60_000 && scheduledTime <= after + 5 * 60_000;
    check(isFive, `it stops ${(scheduledTime - before) / 60_000} minutes after the click`);
    // The popup would do it too. This page does nothing.
    const own = await browser.openOwn("manifest.json");
    await popup.close();
    await browser.stopBackground();
    check((await stateOf(own)).rules > 0, "it stopped with its background");
    // The same end, only sooner.
    await own.evaluate(() => chrome.alarms.create("stop-waiting", { when: Date.now() }));
    await idle(own);
    const tab = await browser.open();
    await tab.go(address);
    check((await tab.title()) === "Program", "it was caught after the time was over");
  },

  async its_background_looks_every_minute_and_ends_what_has_no_end({ browser, servers }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const own = await browser.openOwn("manifest.json");
    await popup.close();
    const { alarms } = await stateOf(own);
    check(alarms.look?.periodInMinutes === 1, `it has ${JSON.stringify(alarms)}`);
    await browser.stopBackground();
    // A rule without its end, and the next look, only sooner.
    await own.evaluate(async () => {
      await chrome.alarms.clear("stop-waiting");
      await chrome.alarms.create("look", { when: Date.now(), periodInMinutes: 1 });
    });
    await idle(own);
  },

  async the_popup_ends_what_has_no_end_or_one_too_far_away({ browser, servers }) {
    const own = await setUp(browser, servers);
    for (const spoil of [
      () => chrome.alarms.clear("stop-waiting"),
      // As after a clock was set back.
      () => chrome.alarms.create("stop-waiting", { when: Date.now() + 60 * 60_000 }),
    ]) {
      const popup = await wait(browser);
      await popup.close();
      await own.evaluate(spoil);
      const again = await browser.openOwn("popup.html");
      await idle(own);
      await again.close();
    }
  },

  async a_click_and_a_look_at_the_same_time_do_not_disturb_each_other({ browser, servers }) {
    const own = await setUp(browser, servers);
    // Another page of the extension, as the popup and the background are two.
    const other = await browser.openOwn("manifest.json");
    await other.evaluate(async () => {
      const { settle } = await import(chrome.runtime.getURL("waiting.js"));
      (async () => {
        while (!(await chrome.storage.session.get("enough")).enough) await settle();
      })();
    });
    const wrong = await own.evaluate(async () => {
      const { settle, stop, wait } = await import(chrome.runtime.getURL("waiting.js"));
      const [service] = (await chrome.storage.local.get()).services;
      const seen = [];
      for (let round = 0; round < 40; round += 1) {
        await Promise.all([wait(service), settle()]);
        const rules = (await chrome.declarativeNetRequest.getSessionRules()).length;
        const alarms = (await chrome.alarms.getAll()).length;
        const badge = await chrome.action.getBadgeText({});
        if (rules !== 2 || alarms !== 2 || badge !== "ON") seen.push(`${rules} rules, ${alarms} alarms, "${badge}"`);
        await stop();
      }
      await chrome.storage.session.set({ enough: true });
      return seen;
    });
    check(wrong.length === 0, `${wrong.length} of 40 clicks went wrong: ${wrong[0]}`);
  },

  async waiting_ends_when_a_tab_was_sent_whatever_the_service_does({ browser, servers, address }) {
    await setUp(browser, servers);
    for (const finish of ["redirect", "hang", "missing"]) {
      const popup = await wait(browser);
      servers.way.finish = finish;
      const tab = await browser.open();
      await tab.go(servers.provider("/", ""));
      // Nobody waits for the page: it may never come.
      await tab.evaluate((to) => void setTimeout(() => (location.href = to)), address);
      await until("somebody was asked", () => servers.asked.service.length + servers.asked.local.length > 0);
      check(servers.asked.local.length === 0, `it went to the program on this computer (${finish})`);
      await idle(popup);
      await popup.close();
      servers.asked.service.length = 0;
    }
  },

  async an_address_that_is_like_localhost_does_not_end_the_waiting({ browser, servers }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    const tab = await browser.open();
    // The name and the password are in front of the host, and the rule is not for that.
    await tab.go(`http://me:secret@localhost:${servers.localPort}/`);
    check(servers.asked.local.length === 1, "it was caught");
    check((await stateOf(popup)).rules === 2, "it stopped waiting");
    // If that was too early to tell, this is not caught.
    await tab.go(`http://localhost:${servers.localPort}/callback?code=1`);
    await isGiven(tab, `http://localhost:${servers.localPort}/callback?code=1`);
  },

  async a_sign_in_is_caught_and_counted_after_its_background_was_ended({ browser, servers, address }) {
    await setUp(browser, servers);
    const popup = await wait(browser);
    await browser.stopBackground();
    const tab = await browser.open();
    await tab.go(servers.provider("/redirect", address));
    await isGiven(tab, address);
    await idle(popup);
  },

  async a_restart_of_the_browser_ends_the_waiting({ browser, servers, address }) {
    // A temporary extension is gone when Firefox starts again.
    if (!browser.restart) return "skipped";
    await setUp(browser, servers);
    await wait(browser);
    await browser.restart();
    const tab = await browser.open();
    await tab.go(address);
    check((await tab.title()) === "Program", "it still catches");
    // On a page that does nothing itself.
    await idle(await browser.openOwn("manifest.json"));
    const popup = await browser.openOwn("popup.html");
    await until("the service is still known", async () => (await popup.text()).includes("Wait for a sign-in"));
  },

  async it_keeps_nothing_but_the_address_of_the_service({ browser, servers, address }) {
    const own = await setUp(browser, servers, ` ${servers.service}/terminal?x=1#y `);
    const isOnly = async (when) => {
      const { stored } = await stateOf(own);
      check(JSON.stringify(stored) === JSON.stringify({ services: [servers.service] }), `${when}: ${JSON.stringify(stored)}`);
    };
    await isOnly("set up");
    await wait(browser);
    await isOnly("waiting");
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
    await isOnly("caught");
  },

  async what_was_typed_before_the_page_was_ready_stays({ browser, servers }) {
    // Only Playwright can make the storage slow.
    if (!browser.openSlow) return "skipped";
    await setUp(browser, servers);
    const own = await browser.openSlow("setup.html");
    await own.fill("Address of the service", "typed");
    await own.evaluate(async () => {
      window.letStorageAnswer();
      await chrome.storage.local.get();
      // Whoever asked first was answered first. This lets them go on.
      await new Promise((resolve) => setTimeout(resolve));
    });
    const value = await own.evaluate(() => document.getElementById("address").value);
    check(value === "typed", `it became ${value}`);
  },

  async an_address_that_cannot_be_the_service_is_refused({ browser }) {
    const own = await browser.openOwn("setup.html");
    const refused = [
      "", "http://service.example", "ftp://service.example", "https://*/", "https://*.example",
      "https://me:secret@service.example", "http://localhost.example:8080", "javascript:alert(1)",
    ];
    for (const text of refused) {
      await own.fill("Address of the service", text);
      await own.click("Add");
      await until(`"${text}" is refused`, async () => (await own.text()).includes("That is not an address"));
      check(!(await own.text()).includes("Added."), `"${text}" was added`);
      // So that the next refusal is not this one.
      await own.reload();
    }
    check(Object.keys((await stateOf(own)).stored).length === 0, "something was stored");
    const popup = await browser.openOwn("popup.html");
    await until("the popup leads there", async () => (await popup.text()).includes("Set it up"));
    check(!(await popup.text()).includes("Wait for a sign-in"), "it can wait without a service");
  },

  async an_address_whose_finish_is_not_there_is_refused({ browser, servers }) {
    const own = await setUp(browser, servers);
    const popup = await wait(browser);
    const refused = async (address, why) => {
      await add(browser, own, address);
      await until(`it says "${why}"`, async () => (await own.text()).includes(why));
      const { stored, badge } = await stateOf(own);
      check(stored.services.join() === servers.service, `${stored.services} was stored`);
      check(badge === "ON", "it stopped waiting for the service it has");
    };
    servers.way.finish = "redirect";
    await refused(servers.twin, "sends the browser on to another address");
    servers.way.finish = "missing";
    await refused(servers.twin, "has no page to finish a sign-in");
    servers.way.finish = "denied";
    await refused(servers.twin, "Something in front of it asks for a sign-in");
    // Nothing listens there.
    await refused("https://service.example:1023", "does not answer");
    servers.way.finish = "hang";
    await refused(servers.twin, "does not answer");
    servers.way.finish = "page";
    await add(browser, own, servers.twin);
    await until("it is added", async () => (await own.text()).includes("Added."));
    check((await stateOf(popup)).badge === "ON", "it stopped waiting for the one that was there");
  },

  async while_one_address_is_checked_no_other_is_saved({ browser, servers }) {
    const own = await browser.openOwn("setup.html");
    // The page itself looks, in the moment that the check begins: nothing here
    // has to be quicker than the check.
    await own.evaluate(() => {
      const message = document.getElementById("message");
      window.form = () => ({
        isOff: document.querySelector("form button").disabled,
        isFixed: document.getElementById("address").readOnly,
        focus: document.activeElement.textContent,
      });
      new MutationObserver(() => {
        if (window.during || !message.textContent.startsWith("Asking")) return;
        window.during = window.form();
        // Neither the button nor Enter in the field does this now. A page still can.
        document.querySelector("form").requestSubmit();
      }).observe(message, { childList: true });
    });
    servers.way.finish = "hang";
    await add(browser, own, servers.service);
    // The button is on again last of all.
    await until("it gives up", () => own.evaluate(() => window.during && !window.form().isOff));
    const { isOff, isFixed } = await own.evaluate(() => window.during);
    check(isOff && isFixed, "the form can still be used");
    check(servers.asked.service.length === 1, "the service was asked twice");
    check((await own.text()).includes("Not added."), "it does not say so");
    await until("the focus is on the button again", () => own.evaluate(() => window.form().focus === "Add"));
    check(!(await own.evaluate(() => window.form().isFixed)), "the field stays off");
    servers.way.finish = "page";
    await add(browser, own, servers.service);
    await until("it is added", async () => (await own.text()).includes("Added."));
  },

  async a_service_needs_no_permission_when_a_sign_in_is_caught({ browser, servers, address }) {
    const own = await browser.openOwn("setup.html");
    // Saved, and nothing granted for it: the copy for Chromium has another one.
    await store(own, servers.other);
    const isGranted = await own.evaluate(() => chrome.permissions.contains({ origins: ["https://other.example/*"] }));
    check(!isGranted, "there is a permission");
    const popup = await wait(browser);
    const tab = await browser.open();
    await tab.go(servers.provider("/sign-in", address));
    await tab.click("Go");
    await isGiven(tab, address);
    check(new URL(await tab.url()).host === new URL(servers.other).host, "it went elsewhere");
    check(servers.asked.local.length === 0, "the program on this computer heard of it");
    await idle(popup);
  },

  async a_page_opened_before_the_click_does_not_undo_it({ browser, servers, address }) {
    const own = await setUp(browser, servers);
    const queued = (many) =>
      until(`${many} wait for the lock`, () => own.evaluate(async (n) => (await navigator.locks.query()).pending.length >= n, many));
    // The lock is held, as by a slow machine. The click comes, then a page on
    // localhost, and only then is the lock free and the waiting begins.
    await own.evaluate(async () => {
      const { wait } = await import(chrome.runtime.getURL("waiting.js"));
      await new Promise((resolve) => {
        navigator.locks.request("waiting", () => new Promise((free) => {
          window.free = free;
          resolve();
        }));
      });
      window.waits = wait((await chrome.storage.local.get()).services[0]);
    });
    await queued(1);
    const tab = await browser.open();
    await tab.go(address);
    check((await tab.title()) === "Program", "it was caught before it waited");
    await queued(2);
    await own.evaluate(async () => {
      window.free();
      await window.waits;
      // Whoever comes last has the lock when all others are done.
      await navigator.locks.request("waiting", () => {});
    });
    check((await stateOf(own)).rules === 2, "the click was undone");
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
  },

  async what_is_handed_over_is_said_before_the_button({ browser }) {
    const own = await browser.openOwn("setup.html");
    const text = await own.text();
    const said = text.indexOf("contains the code");
    check(said >= 0 && said < text.lastIndexOf("Add"), "it is below the button");
  },

  async the_browser_asks_for_the_one_origin_and_no_is_an_answer({ browser, servers }) {
    // In Chromium nothing can answer the question.
    if (!browser.answer) return "skipped";
    const origins = (own) => own.evaluate(async () => (await chrome.permissions.getAll()).origins.sort());
    const own = await browser.openOwn("setup.html");
    const local = ["http://127.0.0.1/*", "http://localhost/*"];
    check(JSON.stringify(await origins(own)) === JSON.stringify(local), `at first it has ${await origins(own)}`);
    await own.fill("Address of the service", servers.service);
    await own.click("Add");
    const question = await browser.answer(false);
    check(question.includes("service.example"), "the question does not name the service");
    await until("it says so", async () => (await own.text()).includes("Not added"));
    check(Object.keys((await stateOf(own)).stored).length === 0, "it was stored without the permission");

    const isFor = async (names, when) => {
      const has = await origins(own);
      const all = [...local, ...names.map((name) => `https://${name}/*`)];
      check(has.join() === all.join(), `${when} it has ${has}`);
    };
    // It is given back if that is not a service.
    servers.way.finish = "redirect";
    await add(browser, own, servers.other);
    await until("it is refused", async () => (await own.text()).includes("another address"));
    await isFor([], "after a refusal");
    servers.way.finish = "page";
    await setUp(browser, servers);
    await isFor(["service.example"], "after it was added");
    // And kept for the one that is there, if another one on the same host is refused.
    servers.way.finish = "redirect";
    await add(browser, own, servers.twin);
    await until("it is refused", async () => (await own.text()).includes("another address"));
    await isFor(["service.example"], "after a neighbour was refused");
    servers.way.finish = "page";
    await setUp(browser, servers, servers.other);
    await isFor(["other.example", "service.example"], "with two");
    await remove(own, servers.service);
    await until("it is removed", async () => (await own.text()).includes("Removed: "));
    await isFor(["other.example"], "after one was removed");
    // Taken away in the browser's settings: the button is still good, the rest is not.
    const terminal = await openTerminal(browser, servers.other);
    await expects(terminal, "http://localhost:1/callback", STATE);
    await own.evaluate(() => chrome.permissions.remove({ origins: ["https://other.example/*"] }));
    await idle(own);
    check((await own.evaluate(async () => (await chrome.scripting.getRegisteredContentScripts()).length)) === 0, "the script stays");
    check((await isExpected(terminal, "http://localhost:1/callback", STATE)) !== true, "the page is still heard");
    // Taken away in the browser's settings, while it waits.
    const popup = await wait(browser);
    await own.evaluate(() => chrome.permissions.remove({ origins: ["http://localhost/*"] }));
    await idle(own);
    await popup.evaluate(() => location.reload());
    await until("the popup leads there", async () => (await popup.text()).includes("Set it up"));
    // From there it can be given back.
    await own.click(`Allow ${servers.other}`);
    await browser.answer(true);
    await until("it is allowed", async () => (await own.text()).includes("Allowed."));
    await until("the popup is there again", async () => (await popup.text()).includes("Wait for a sign-in"));
  },

  // Several services

  async the_service_of_version_1_1_is_taken_over({ browser, servers, local, address }) {
    // Set up with 1.1 itself, which then waits for a sign-in in a page that stays open.
    const old = await browser.openOwn("setup.html");
    await old.fill("Address of the service", servers.service);
    await old.click("Save");
    if (browser.answer) await browser.answer(true);
    await until("it is saved", async () => (await old.text()).includes("Saved."));
    const terminal = await openTerminal(browser, servers.service);
    check((await says(terminal, { kind: "hello" }, "here")).version === "1.1.0", "this is not 1.1");
    await expects(terminal, `${local}/callback`, STATE);
    check((await stateOf(old)).stored.service === servers.service, "it is not stored as 1.1 does it");
    const asks = await browser.updateFrom();
    check(asks.length === 0, `the update asks for something: ${asks}`);
    await until("the open page has the new one", async () => (await says(terminal, { kind: "hello" }, "here"))?.version === "1.2.0");
    const own = await browser.openOwn("manifest.json");
    await until("it is taken over", async () => {
      const kept = await own.evaluate(() => chrome.storage.local.get());
      return JSON.stringify(kept) === JSON.stringify({ services: [servers.service] });
    });
    // Whether a browser forgets at an update what it waited for or not, nothing is left half.
    const agrees = async () => {
      const { rules, badge, alarms, stored } = await stateOf(own);
      const isOn = badge === "ON" && rules === 1 && "stop-expecting" in alarms && stored.expected?.length === 1;
      return isOn || (await isIdle(own));
    };
    await until("the rules, their end and the icon agree", agrees);
    // Without a question, and without loading the page again.
    await expects(terminal, `${local}/callback`, STATE);
    const tab = await browser.open();
    const end = `${local}/callback?code=1&state=${encodeURIComponent(STATE)}`;
    await tab.go(end);
    await isGiven(tab, end);
    await idle(own);
    await wait(browser);
    await tab.go(address);
    await isGiven(tab, address);
  },

  async the_service_of_version_1_0_is_taken_over_and_one_press_gives_the_rest({ browser, servers, local, address }) {
    const old = await browser.openOwn("setup.html");
    if (browser.answer) {
      await old.fill("Address of the service", servers.service);
      await old.click("Save");
      await browser.answer(true);
      await until("it is saved", async () => (await old.text()).includes("Saved."));
    } else {
      // Nothing can answer the question in Chromium: so this is what 1.0 stores after it.
      await store(old, servers.service);
    }
    check(!(await isGranted(old, servers.service)), "1.0 has kept the permission");
    const terminal = await browser.open();
    await terminal.go(`${servers.service}/terminal`);
    // It waits while the update comes.
    const oldPopup = await browser.openOwn("popup.html");
    await until("the button is there", async () => (await oldPopup.text()).includes("Wait for a sign-in"));
    await oldPopup.click("Wait for a sign-in");
    await until("it waits", async () => (await stateOf(old)).badge === "ON");
    const asks = await browser.updateFrom();
    check(asks.length === 0, `the update asks for something: ${asks}`);
    const own = await browser.openOwn("manifest.json");
    check((await own.evaluate(() => chrome.runtime.getManifest().version)) === "1.2.0", "it is not updated");
    await until("it is taken over", async () => {
      const kept = await own.evaluate(() => chrome.storage.local.get());
      return JSON.stringify(kept) === JSON.stringify({ services: [servers.service] });
    });
    await until("the rules, their end and the icon agree", async () => {
      const { rules, badge, alarms } = await stateOf(own);
      return (badge === "ON" && rules > 0 && "stop-waiting" in alarms) || (await isIdle(own));
    });
    // Until somebody has allowed the rest, the button works as before, and the popup says what is new.
    check((await says(terminal, { kind: "hello" }, "here")) === null, "it is in the page without the permission");
    const popup = await browser.openOwn("popup.html");
    await until("it says what is new", async () => (await popup.text()).includes("Let it take sign-ins by itself"));
    if (!(await popup.text()).includes("Stop waiting")) await popup.click("Wait for a sign-in");
    await until("it waits", async () => (await stateOf(own)).badge === "ON");
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
    await idle(own);
    const setup = await browser.openOwn("setup.html");
    await until("one press is enough", async () => (await setup.text()).includes("Press Allow."));
    if (browser.answer) {
      await press(browser, setup, `Allow ${servers.service}`, servers.service);
      await until("it is allowed", async () => (await setup.text()).includes("Allowed."));
    } else {
      await browser.updateFrom([new URL(servers.service).hostname]);
    }
    // In the page that was open all the time.
    await until("the page has it", async () => (await says(terminal, { kind: "hello" }, "here"))?.version === "1.2.0");
    await expects(terminal, `${local}/callback`, STATE);
    const end = `${local}/callback?code=1&state=${encodeURIComponent(STATE)}`;
    await tab.go(end);
    await isGiven(tab, end);
    const last = await browser.openOwn("popup.html");
    await until("the popup is there", async () => (await last.text()).includes("Wait for a sign-in"));
    check(!(await last.text()).includes("Let it take sign-ins by itself"), "it still asks");
  },

  async two_services_wait_at_two_ports_and_each_gets_its_own({ browser, servers, local, more }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const of = (place) => `${place}/callback?code=1&state=${encodeURIComponent(STATE)}`;
    await expects(one, of(local), STATE);
    // Its own may share a port.
    await expects(one, of(local), "another");
    await expects(other, of(more), STATE);
    check((await stateOf(own)).rules === 3, "not all are waited for");
    const tab = await browser.open();
    const arrives = async (address, service) => {
      await tab.go(address);
      await isGiven(tab, address);
      check((await tab.url()) === `${service}/finish`, `it went to ${await tab.url()}`);
    };
    await arrives(of(more), servers.other);
    await until("the first two still wait", async () => (await stateOf(own)).rules === 2);
    await arrives(of(local), servers.service);
    await arrives(of(local).replace(encodeURIComponent(STATE), "another"), servers.service);
    await idle(own);
    // What the page says of a service changes nothing: the browser knows whose page it is.
    const message = { kind: "expect", end: `${more}/callback`, state: STATE, service: servers.service, origin: servers.service };
    check((await says(other, message, "expected")).isExpected === true, "it does not wait");
    await arrives(of(more), servers.other);
    await idle(own);
  },

  // Whatever a page says of its sign-in, and whatever became of the one before.
  async at_a_port_that_two_services_have_nothing_is_caught({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const end = `${local}/callback`;
    const form = (state) => `${end}?code=SECRET&${new URLSearchParams({ state })}`;
    const pad = "example-tool/callback/".repeat(14);
    const json = (n) => JSON.stringify({ app: "example-tool", redirect: "/callback", nonce: n });
    const spaced = (n) => `{"app": "example-tool", "about": "${"sign in to the example tool ".repeat(11)}", "nonce": "${n}"}`;
    const round = (n) => `${"example(tool)/callback/".repeat(14)}${n}`;
    const known = "state=xyz&iss=https%3A%2F%2Fprovider.example&code=SECRET";
    const usesUp = (state) => async () => {
      const tab = await browser.open();
      await tab.go(form(state));
      await until("it was brought", async () => (await tab.url()) === `${servers.service}/finish`);
      await tab.close();
    };
    const inOwn = (work) => () => own.evaluate(work, servers.service);
    const all = [
      // The address at which the first one's ends, the `state` of the first and of the other, and
      // what happens in between.
      ["the same", form(STATE), STATE, STATE],
      ["nothing alike", form(STATE), STATE, "something-else-0123"],
      ["long ones that begin alike", form(`${pad}a`), `${pad}a`, `${pad}b`],
      ["more parameters in it", `${end}?${known}`, "xyz", "xyz&iss=https://provider.example"],
      ["only more parameters", `${end}?${known.replace("xyz", "")}`, "", "&iss=https://provider.example"],
      ["a plus for a space", form(spaced("a")), spaced("a"), spaced("b").replaceAll(" ", "+")],
      ["encoded", form(round("a")), round("a"), round("b").replaceAll("(", "%28").replaceAll(")", "%29")],
      ["too long to wait for", form(`${pad}${"x".repeat(4096)}`), `${pad}${"x".repeat(4096)}`, `${pad}b`],
      ["none", form(STATE), null, STATE],
      ["another host and path", form(STATE).replace("localhost", "127.0.0.1"), STATE, STATE, null, end.replace("localhost", "127.0.0.1").replace("callback", "other")],
      ["used up", form(json("a")), json("a"), json("b"), usesUp(json("a"))],
      ["used up, long", form(`${pad}a`), `${pad}a`, `${pad}b`, usesUp(`${pad}junk`)],
      ["stopped", form(STATE), STATE, STATE, inOwn(async () => (await import(chrome.runtime.getURL("waiting.js"))).stop())],
      ["pushed out", form(STATE), STATE, STATE, async () => {
        for (let n = 0; n < 5; n += 1) await expects(one, end.replace(servers.localPort, servers.morePort), `more-${n}`);
      }],
      ["removed and added", form(STATE), STATE, STATE, inOwn(async (service) => {
        const [{ addService, removeService }, { settle }] = await Promise.all(["service.js", "waiting.js"].map((name) => import(chrome.runtime.getURL(name))));
        await removeService(service);
        await settle();
        await addService(service);
        await settle();
      })],
      ...(browser.stopBackground ? [["its background was ended", form(STATE), STATE, STATE, async () => {
        const home = await own.url();
        await own.go("about:blank");
        await browser.stopBackground();
        await own.go(home);
      }]] : []),
    ];
    for (const [name, address, first, second, between, otherEnd = end] of all) {
      for (const [a, b] of [[one, other], [other, one]]) {
        await forgetPorts(own);
        const isFirst = a === one;
        // In the other order nothing happens in between.
        if (!isFirst && between) continue;
        const [of_a, of_b] = isFirst ? [[end, first], [otherEnd, second]] : [[otherEnd, second], [end, first]];
        await isExpected(a, ...of_a);
        await between?.();
        check(await isBlocked(b, ...of_b), `${name}: the ${isFirst ? "other" : "first"} one is waited for`);
        await reachNobody(browser, [address]);
        // Nor for whoever tries again.
        for (const tab of [a, b]) check(await isBlocked(tab, end, STATE), `${name}: it is waited for later`);
        await reachNobody(browser, [address, form(STATE)]);
        // The five at another port go on.
        check((await stateOf(own)).rules === (name === "pushed out" ? 6 : 1), `${name}: something is left`);
      }
    }
  },

  async two_at_the_same_moment_go_to_neither({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    for (let round = 0; round < 5; round += 1) {
      await forgetPorts(own);
      // Each page asks by itself at the same time: the driver of Firefox does one thing at a time.
      const at = Date.now() + 2000;
      for (const tab of [one, other]) {
        await tab.evaluate(
          ([to, end, state, at]) => {
            window.said = null;
            const id = Math.random();
            addEventListener("message", ({ data }) => {
              if (data?.from === to && data.id === id) window.said = data.isExpected;
            });
            setTimeout(() => postMessage({ to, id, kind: "expect", end, state }, location.origin), at - Date.now());
          },
          [NAME, `${local}/callback`, STATE, at],
        );
      }
      const both = [];
      for (const tab of [one, other]) {
        await until("it is answered", () => tab.evaluate(() => window.said !== null));
        both.push(await tab.evaluate(() => window.said));
      }
      check(both.filter((is) => is === true).length <= 1, "both are waited for");
      check((await portsOf(own)).split(",").length === 2 && (await stateOf(own)).rules === 1, "one still waits");
      await reachNobody(browser, [`${local}/callback?code=1&state=${encodeURIComponent(STATE)}`]);
    }
  },

  async both_pages_and_the_popup_say_that_a_port_is_left_alone({ browser, servers, local, more }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    for (const tab of [one, other]) {
      await tab.evaluate(() => {
        window.told = [];
        addEventListener("message", ({ data }) => data?.kind === "blocked" && data.from && window.told.push(data.port));
      });
    }
    const told = (tab) => tab.evaluate(() => window.told.join());
    await expects(one, `${local}/callback`, STATE);
    await expects(one, `${more}/callback`, STATE);
    check(await isBlocked(other, `${local}/other`, STATE), "both are waited for");
    await until("the first page hears of it", async () => (await told(one)) === String(servers.localPort));
    check((await told(other)) === "", "the other page hears what it knows");
    const popup = await browser.openOwn("popup.html");
    await until("the popup says it", async () => (await popup.text()).includes(`nothing is taken at port ${servers.localPort}, as two services have a sign-in there.`));
    // Other ports are not touched.
    const tab = await browser.open();
    const address = `${more}/callback?state=${encodeURIComponent(STATE)}`;
    await tab.go(address);
    await isGiven(tab, address);
    // By the button nothing is brought from there either, for one or the other, and it goes on.
    for (const service of [servers.service, servers.other]) {
      await own.reload();
      await waitFor(own, service);
      await reachNobody(browser, [`${local}/callback?state=1`, `http://127.0.0.1:${servers.localPort}/`]);
      check((await stateOf(own)).badge === "ON", "one that was left alone has ended it");
    }
  },

  async the_button_counts_as_every_port({ browser, servers, local, more }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const of = (place) => `${place}/callback?state=${encodeURIComponent(STATE)}`;
    const goesOn = async () => {
      const { badge, alarms } = await stateOf(own);
      return badge === "ON" && "stop-waiting" in alarms;
    };
    const tab = await browser.open();
    // First the button: whatever another service opens could be what it waits for.
    await own.reload();
    await waitFor(own, servers.service);
    for (const state of [STATE, null]) check(await isBlocked(other, `${local}/callback`, state), "it waits for the other one");
    await reachNobody(browser, [of(local)]);
    check(await goesOn(), "the page ended what the button began");
    await tab.go(of(more));
    await until("the button takes one from another port", async () => (await tab.url()) === `${servers.service}/finish`);
    // It stays so once the button waits no more.
    await idleBut(own, 1);
    check(await isBlocked(other, `${local}/callback`, STATE), "it is over too early");

    // First the page, also if that is caught already. Its own are no matter.
    await forgetPorts(own);
    await expects(one, `${more}/callback`, STATE);
    await expects(other, `${local}/callback`, STATE);
    await tab.go(of(local));
    await until("it has come", async () => (await tab.url()) === `${servers.other}/finish`);
    await expects(other, `${local}/callback`, STATE);
    const mine = async () => (await stateOf(own)).stored.ports.find(({ port }) => port === String(servers.morePort)).until;
    const before = await mine();
    await own.reload();
    await waitFor(own, servers.service);
    check((await mine()) === before, "it has its own port for longer");
    await reachNobody(browser, [of(local), `${local}/any`]);
    check(await goesOn(), "one that was left alone has ended it");
    await tab.go(of(more));
    await until("its own has come", async () => (await tab.url()) === `${servers.service}/finish`);
  },

  async a_port_stays_noted_until_its_time_is_over({ browser, servers, local }) {
    let own = await setUp(browser, servers, servers.service, servers.other);
    const end = `${local}/callback`;
    const address = `${end}?state=${encodeURIComponent(STATE)}`;
    let [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const times = async () => (await stateOf(own)).stored.ports.map(({ until }) => until);
    const before = Date.now();
    await expects(one, end, STATE);
    const [first] = await times();
    check(first >= before + 10 * 60_000 && first <= Date.now() + 10 * 60_000, `it is until ${first}`);
    if (browser.restart) {
      await browser.restart();
      own = await browser.openOwn("setup.html");
      other = await openTerminal(browser, servers.other);
      check((await times()).join() === String(first), "it is another time");
    }
    await until("time goes on", () => Date.now() > first - 10 * 60_000);
    check(await isBlocked(other, end, STATE), "it is forgotten");
    const both = await times();
    check(both.length === 2 && both[0] === first && both[1] > first, "the first one is noted for longer");
    if (browser.restart) {
      await browser.restart();
      own = await browser.openOwn("setup.html");
      await until("its rule is back", async () => (await stateOf(own)).rules === 1);
      check((await times()).join() === both.join(), "it is another time");
      await waitFor(own, servers.other);
      await reachNobody(browser, [address]);
      await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).stop());
    }
    const store = (until) =>
      own.evaluate(async (until) => {
        await navigator.locks.request("waiting", async () => {
          const { ports } = await chrome.storage.local.get("ports");
          await chrome.storage.local.set({ ports: ports.map((one) => ({ ...one, until })) });
        });
        // The browser rings this whenever it wakes up.
        await chrome.alarms.create("port-over", { when: Date.now() });
      }, until);
    // The clock was set back by a day: no longer than ten minutes from now.
    await store(Date.now() + 24 * 60 * 60_000);
    await until("it is no longer than that", async () => (await times()).every((until) => until <= Date.now() + 10 * 60_000));
    check((await stateOf(own)).rules === 1, "it is not blocked any more");
    // The time was over while nothing ran.
    await store(Date.now() - 60_000);
    await idle(own);
    check(!("ports" in (await stateOf(own)).stored), "it is still stored");
    other = await openTerminal(browser, servers.other);
    await expects(other, end, STATE);
    // Without the alarm too, whoever looks first.
    await own.evaluate((service) => chrome.storage.local.set({ ports: [{ port: "1", service, until: Date.now() - 1 }] }), servers.service);
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
  },

  // As with a program that has one port, and is used in two services.
  async whoever_tries_again_is_not_blocked_for_longer({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const end = `${local}/callback`;
    const at = (state) => `${end}?code=1&state=${state}`;
    const blocked = () => own.evaluate(async () => (await (await import(chrome.runtime.getURL("waiting.js"))).settle()).blocked);
    await expects(other, end, "of-the-other-one-01");
    check(await isBlocked(one, end, "of-the-first-one-01"), "both are waited for");
    await reachNobody(browser, [at("of-the-first-one-01"), at("of-the-other-one-01")]);
    // Most of its ten minutes are over, and it is removed.
    await remove(own, servers.other);
    await until("it is removed", async () => (await servicesOf(own)).length === 1);
    const over = Date.now() + 20_000;
    await own.evaluate(
      async ([service, until]) => {
        // Under the lock of the extension, which would otherwise write back what it has just read.
        await navigator.locks.request("waiting", async () => {
          const { ports } = await chrome.storage.local.get("ports");
          await chrome.storage.local.set({ ports: ports.map((all) => (all.service === service ? { ...all, until } : all)) });
        });
      },
      [servers.other, over],
    );
    let tries = 0;
    while (!(await isExpected(one, end, `of-the-first-one-${10 + tries}`))) {
      check(Date.now() < over + 60_000, "it is blocked still");
      const [{ until } = {}] = await blocked();
      check(until === undefined || until === over, "it is blocked for longer than the other one has it");
      if (Date.now() < over) await reachNobody(browser, [at(`of-the-first-one-${10 + tries}`)]);
      tries += 1;
    }
    check(Date.now() >= over && tries > 1, `after ${tries} tries, ${over - Date.now()} ms too early`);
    // What the other one opened before is not brought to this one.
    await reachNobody(browser, [at("of-the-other-one-01"), at("of-the-first-one-10")]);
    const tab = await browser.open();
    await tab.go(at(`of-the-first-one-${10 + tries}`));
    await isGiven(tab, at(`of-the-first-one-${10 + tries}`));
    check((await tab.url()) === `${servers.service}/finish`, "it went elsewhere");
  },

  async a_service_with_many_ports_has_all_of_them({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    for (let port = 1; port <= 20; port += 1) await expects(other, `http://localhost:${port}/callback`, STATE);
    // One of them once more needs no other place.
    await expects(other, "http://localhost:1/callback", STATE);
    await expects(one, `${local}/callback`, STATE);
    check((await portsOf(own)).split(",").length === 21, await portsOf(own));
    await expects(other, "http://localhost:21/callback", STATE);
    check((await portsOf(own)) === [`* ${servers.other}`, `${servers.localPort} ${servers.service}`].sort().join(), await portsOf(own));
    await reachNobody(browser, [`${local}/callback?state=${encodeURIComponent(STATE)}`]);
    check(await isBlocked(one, "http://localhost:22/callback", STATE), "it is waited for at a port that the other may have");
    // The button too.
    await own.reload();
    await waitFor(own, servers.service);
    await reachNobody(browser, [`${local}/any`]);
    const popup = await browser.openOwn("popup.html");
    await until("the popup says it", async () => (await popup.text()).includes("nothing is taken on localhost"));
  },

  async nothing_is_caught_if_the_disk_does_not_answer({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const other = await openTerminal(browser, servers.other);
    const state = encodeURIComponent(STATE);
    for (const what of ["get", "set"]) {
      await forgetPorts(own);
      await expects(other, `${local}/callback`, STATE);
      const said = await own.evaluate(
        async ([what, end, service]) => {
          const { expect } = await import(chrome.runtime.getURL("waiting.js"));
          const real = chrome.storage.local[what];
          chrome.storage.local[what] = () => Promise.reject(new Error("no disk"));
          try {
            return await expect(end, "x", service, undefined).then(() => "it answers", (error) => error.message);
          } finally {
            chrome.storage.local[what] = real;
          }
        },
        [what, `${local}/callback`, servers.service],
      );
      check(said === "no disk", `${what}: ${said}`);
      check((await stateOf(own)).rules === 0, `${what}: something is still waited for`);
      await reachNobody(browser, [`${local}/callback?state=${state}`]);
    }
  },

  async a_page_without_the_permission_is_noted_and_not_waited_for({ browser, servers, local }) {
    const own = await setUp(browser, servers, servers.service);
    const [third, none] = ["https://third.example", "https://removed.example"];
    // The permission for its host is there, as another one has it.
    const removed = `${new URL(servers.service).protocol}//${new URL(servers.service).hostname}:1`;
    const said = await own.evaluate(
      async ([end, state, third, none, removed]) => {
        const { services } = await chrome.storage.local.get("services");
        await chrome.storage.local.set({ services: [...services, third] });
        const { expect } = await import(chrome.runtime.getURL("waiting.js"));
        return [await expect(`${end}/1`, state, third), await expect(`${end}/2`, state, none), await expect("http://localhost:1/", state, removed)];
      },
      [local, STATE, third, none, removed],
    );
    check(said[0].isExpected === false && !said[0].isBlocked, "it is waited for");
    check(said[1].isBlocked === true, "it was not noted");
    check(said[2].isExpected === false && !said[2].isBlocked, "one that was removed is waited for");
  },

  async each_service_has_five_of_its_own({ browser, servers, local, more }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const state = (n) => `number-${n}-0123456789`;
    await expects(one, `${local}/one`, STATE);
    for (let n = 0; n < 7; n += 1) await expects(other, `${more}/other`, state(n));
    check((await stateOf(own)).rules === 6, "it expects another number");
    const tab = await browser.open();
    await tab.go(`${more}/other?state=${state(1)}`);
    check((await tab.title()) === "Program", "the oldest did not go");
    await tab.go(`${local}/one?state=${encodeURIComponent(STATE)}`);
    await until("it has come", async () => (await tab.url()) === `${servers.service}/finish`);
  },

  async a_permission_that_is_taken_away_ends_only_what_is_its_own({ browser, servers }) {
    // In Chromium it is in the manifest of the copy, as nothing can answer the question.
    if (!browser.answer) return "skipped";
    const own = await setUp(browser, servers, servers.service, servers.other);
    await own.reload();
    await waitFor(own, servers.service);
    const take = (service) => own.evaluate((host) => chrome.permissions.remove({ origins: [`https://${host}/*`] }), new URL(service).hostname);
    const scripts = () => own.evaluate(async () => (await chrome.scripting.getRegisteredContentScripts()).flatMap(({ matches }) => matches).length);
    await take(servers.other);
    await until("its script is gone", async () => (await scripts()) === 1);
    check((await stateOf(own)).badge === "ON", "the button's waiting for the other ended");
    // The button works without the permission, and only its own service's may end it.
    await waitFor(own, servers.other);
    await take(servers.service);
    await until("no script is left", async () => (await scripts()) === 0);
    check((await stateOf(own)).badge === "ON", "the button's waiting for one without the permission ended");
    await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).stop());
    await add(browser, own, servers.other);
    await until("it is allowed again", async () => (await scripts()) === 1);
    await until("it is said", async () => (await own.text()).includes("Allowed."));
    await waitFor(own, servers.other);
    await take(servers.other);
    await idle(own);
  },

  async one_that_is_removed_ends_only_what_is_its_own({ browser, servers, local, more, address }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.other)];
    const of = (name) => `${name === "one" ? local : more}/callback?code=1&state=${name}-0123456789abc`;
    await expects(one, of("one"), "one-0123456789abc");
    await expects(other, of("other"), "other-0123456789abc");
    await remove(own, servers.service);
    await until("it is removed", async () => (await own.text()).includes("Removed: "));
    check((await servicesOf(own)).join() === servers.other, "it is still there");
    const { rules, badge } = await stateOf(own);
    check(rules === 1 && badge === "ON", `${rules} wait, "${badge}"`);
    // Its page is still open, and has the script.
    check((await says(one, { kind: "hello" }, "here")) === null, "its page is still answered");
    check((await isExpected(one, of("one"), "one-0123456789abc")) !== true, "its page is still heard");
    const tab = await browser.open();
    await tab.go(of("one"));
    check((await tab.title()) === "Program", "what it waited for is still caught");
    await tab.go(of("other"));
    await isGiven(tab, of("other"));
    check((await tab.url()) === `${servers.other}/finish`, "it went elsewhere");
    await idle(own);
    // The same for the button: what it began for the other goes on, and its own ends.
    await forgetPorts(own);
    await setUp(browser, servers, servers.service);
    const wait = (service) => own.evaluate(async (one) => (await import(chrome.runtime.getURL("waiting.js"))).wait(one), service);
    await own.reload();
    await wait(servers.other);
    await remove(own, servers.service);
    await until("it is removed", async () => (await own.text()).includes("Removed: "));
    check((await stateOf(own)).badge === "ON", "the button's waiting for the other ended");
    await remove(own, servers.other);
    await idle(own);
    check((await servicesOf(own)).length === 0, "one is left");
    await tab.go(address);
    check((await tab.title()) === "Program", "it is caught for a service that is gone");
  },

  async two_services_on_one_host_are_told_apart_by_their_ports({ browser, servers, local, more }) {
    const own = await setUp(browser, servers, servers.service, servers.twin);
    const [one, twin] = [await openTerminal(browser, servers.service), await openTerminal(browser, servers.twin)];
    const of = (name) => `${name === "one" ? local : more}/callback?state=${name}-0123456789abc`;
    await expects(one, of("one"), "one-0123456789abc");
    await expects(twin, of("twin"), "twin-0123456789abc");
    await remove(own, servers.twin);
    await until("it is removed", async () => (await own.text()).includes("Removed: "));
    // The one permission is for both, and stays.
    check(await isGranted(own, servers.service), "the permission of the other is gone");
    check((await says(twin, { kind: "hello" }, "here")) === null, "the removed one is answered");
    await isHeard(one);
    // Should the script be taken over in a page that is not on the list: the background asks who it is.
    const answers = async (service) =>
      own.evaluate(async ([start, end]) => {
        const all = await chrome.tabs.query({ url: "https://service.example/*" });
        const { id } = all.find(({ url }) => url.startsWith(start));
        const func = (end) => chrome.runtime.sendMessage({ kind: "expect", end, state: "asked-0123456789abc" });
        const [{ result }] = await chrome.scripting.executeScript({ target: { tabId: id }, func, args: [end] });
        return result;
      }, [service, `${local}/asked`]);
    check((await answers(servers.twin)).isExpected !== true, "a page that is not on the list is heard");
    check((await answers(servers.service)).isExpected === true, "one that is there is not");
    const tab = await browser.open();
    await tab.go(of("twin"));
    check((await tab.title()) === "Program", "the removed one still catches");
    await tab.go(of("one"));
    await isGiven(tab, of("one"));
    check((await tab.url()) === `${servers.service}/finish`, "it went elsewhere");
  },

  async the_pages_of_no_service_are_caught({ browser, servers, local, address }) {
    const own = await setUp(browser, servers, servers.service);
    const terminal = await openTerminal(browser, servers.service);
    const tab = await browser.open();
    // Something waits at an address that becomes a service.
    await expects(terminal, `${servers.localService}/terminal`, STATE);
    await expects(terminal, `${local}/callback`, STATE);
    await setUp(browser, servers, servers.localService);
    check((await stateOf(own)).rules === 1, "it still waits at the service");
    const page = `${servers.localService}/terminal?state=${encodeURIComponent(STATE)}`;
    check((await isExpected(terminal, `${servers.localService}/terminal`, STATE)) === false, "it waits for the page of another service");
    await tab.go(page);
    check((await tab.url()) === page, "the page was caught");
    // Nor by the button, whichever service it is for.
    await own.reload();
    await own.evaluate(async (one) => (await import(chrome.runtime.getURL("waiting.js"))).wait(one), servers.service);
    await tab.go(page);
    check((await tab.url()) === page, "the page was caught after the button");
    check((await stateOf(own)).badge === "ON", "it stopped waiting");
    await tab.go(address);
    await isGiven(tab, address);
    check((await tab.url()) === `${servers.service}/finish`, "it went elsewhere");
  },

  async the_popup_says_for_which_service_and_can_be_told({ browser, servers, local, address }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    const [one, other] = [servers.service, servers.other].map((service) => service.slice("https://".length));
    const popup = await browser.openOwn("popup.html");
    const chosen = () => popup.evaluate(() => (document.getElementById("which").hidden ? "" : document.getElementById("for").value));
    await until("the first is chosen", async () => (await chosen()) === servers.service);
    // What a page opens is not what somebody used.
    const terminal = await openTerminal(browser, servers.other);
    await expects(terminal, `${local}/callback`, STATE);
    await until("it names it", async () => (await popup.text()).includes(`opened in ${other}`));
    await until("it asks nothing while it waits", async () => (await chosen()) === "");
    await popup.click("Stop waiting");
    await idle(own);
    const isThere = async () => (await chosen()) !== "";
    // Firefox brings a tab to the front as soon as it is driven.
    const toFront = (tab) => (tab.page ? tab.page.bringToFront() : tab.title());
    await toFront(popup);
    await popup.reload();
    await until("it is there", isThere);
    check((await chosen()) === servers.service && !("last" in (await stateOf(own)).stored), "a page has chosen it");
    // The one that somebody presses the button for.
    await forgetPorts(own);
    await waitFor(own, servers.other);
    await until("it names it", async () => (await popup.text()).includes(`for ${other}`));
    await popup.click("Stop waiting");
    await idle(own);
    await toFront(popup);
    await popup.reload();
    await until("it is there", isThere);
    check((await chosen()) === servers.other, "not the one that was used last");
    // Another one.
    await popup.evaluate((service) => {
      const choice = document.getElementById("for");
      choice.value = service;
      choice.dispatchEvent(new Event("change"));
    }, servers.service);
    await popup.click("Wait for a sign-in");
    await until("it names that", async () => (await popup.text()).includes(`Waiting for any sign-in, for ${one}`));
    const tab = await browser.open();
    await tab.go(address);
    await isGiven(tab, address);
    check((await tab.url()) === `${servers.service}/finish`, "it went elsewhere");
    await idle(own);
    // That of the tab in front, before the one that was used last.
    check((await stateOf(own)).stored.last === servers.service, "it is not noted");
    // As it is not a popup here, it is drawn while the other is in front: until the browser has done both.
    for (let round = 0; (await chosen()) !== servers.other; round += 1) {
      check(round < 20, "not the one of the tab in front");
      await popup.evaluate(() => void setTimeout(() => location.reload(), 1000));
      await toFront(terminal);
      await terminal.evaluate(() => new Promise((resolve) => setTimeout(resolve, 3000)));
      await until("it is there again", isThere);
    }
    await popup.click("Wait for a sign-in");
    await until("it names this one", async () => (await popup.text()).includes(`Waiting for any sign-in, for ${other}`));
    await popup.click("Stop waiting");
    await idle(own);
    // With one there is nothing to choose, and nothing more is kept.
    await own.reload();
    await until("the list is there", async () => (await own.text()).includes(servers.other));
    await remove(own, servers.other);
    await until("it asks no more", async () => (await chosen()) === "" && (await popup.text()).includes(`Service: ${servers.service}`));
    check((await own.evaluate(async () => Object.keys(await chrome.storage.local.get()))).join() === "services", "it keeps more");
  },

  async what_is_said_of_a_service_is_at_its_row({ browser, servers }) {
    const own = await setUp(browser, servers, servers.service, servers.other);
    // What is there, and where the focus is.
    const rowOf = (service) =>
      own.evaluate((service) => {
        const row = [...document.querySelectorAll("#services li")].find((one) => one.dataset.service === service);
        const { activeElement } = document;
        return {
          said: row?.querySelector(".said")?.textContent ?? "",
          buttons: [...(row?.querySelectorAll("button") ?? [])].map((one) => one.textContent).join(),
          focus: row?.contains(activeElement) ? activeElement.textContent : activeElement.id,
          heard: document.getElementById("heard").textContent,
          message: document.getElementById("message").textContent,
        };
      }, service);
    const isSo = (what, service, wanted) =>
      until(what, async () => {
        const row = await rowOf(service);
        return Object.entries(wanted).every(([name, text]) => (text instanceof RegExp ? text.test(row[name]) : row[name] === text));
      });
    // To remove one takes two buttons, and the first press leads to the one that does nothing.
    await own.click(`Remove ${servers.other}`);
    await isSo("it asks there", servers.other, { said: /^Remove it\?/, heard: /^Remove it\?/, buttons: "Keep,Yes, remove", focus: "Keep", message: "" });
    check((await rowOf(servers.service)).buttons === "Remove", "it asks at the other one too");
    await own.click(`Keep ${servers.other}`);
    await isSo("it is as before", servers.other, { said: "", buttons: "Remove", focus: "Remove" });
    check((await servicesOf(own)).length === 2, "it is removed");
    await remove(own, servers.other);
    // The focus is on what is said, not on the button of the next one.
    await isSo("it is removed", servers.service, { buttons: "Remove", focus: "removed", heard: `Removed: ${servers.other}` });
    check((await own.text()).includes(`Removed: ${servers.other}`), "nobody sees it");
    check((await servicesOf(own)).join() === servers.service, "another one is left");
    if (browser.answer) {
      // Allowing one again, with a service that is not well, then one that is.
      await own.evaluate(() => chrome.permissions.remove({ origins: ["https://service.example/*"] }));
      await isSo("it can be allowed", servers.service, { buttons: "Allow,Remove" });
      servers.way.finish = "missing";
      await press(browser, own, `Allow ${servers.service}`, servers.service);
      await isSo("it is not", servers.service, { said: /^Not allowed\. .*no page to finish/, buttons: "Allow,Remove", focus: "Allow", message: "" });
      servers.way.finish = "page";
      await press(browser, own, `Allow ${servers.service}`, servers.service);
      await isSo("it is", servers.service, { said: /^Allowed\./, buttons: "Remove", focus: servers.service, message: "" });
      check((await own.text()).split("Allowed.").length <= 3, "it is said in several places");
      await own.evaluate(() => chrome.permissions.remove({ origins: ["https://service.example/*"] }));
      await isSo("it can be allowed", servers.service, { buttons: "Allow,Remove" });
      await own.click(`Allow ${servers.service}`);
      await browser.answer(false);
      await isSo("no is an answer", servers.service, { said: /^Not allowed, because/, focus: "Allow" });
    }
    // The last one takes the list along.
    await remove(own, servers.service);
    await isSo("it is said below", servers.service, { message: `Removed: ${servers.service}`, focus: "address" });
  },

  async a_long_address_can_be_told_from_one_that_begins_alike({ browser }) {
    const own = await browser.openOwn("setup.html");
    const services = ["one", "two"].map((name) => `https://triple-c.a-long-name-of-a-department.${name}.example`);
    await own.evaluate((services) => void chrome.storage.local.set({ services }), services);
    const popup = await browser.openOwn("popup.html");
    const seen = () =>
      popup.evaluate(() => {
        const choice = document.getElementById("for");
        return { names: [...choice.options].map(({ textContent }) => textContent), whole: document.getElementById("whole").textContent };
      });
    // The list comes first, the rest once the extension has answered.
    await until("both are there", async () => (await seen()).names.length === 2 && (await seen()).whole !== "");
    const { names, whole } = await seen();
    check(names.every((name, at) => name.length <= 30 && name.endsWith(services[at].slice(-12))), `they are ${names}`);
    check(whole === services[0].slice("https://".length), `the whole one is ${whole}`);
    await popup.evaluate((service) => {
      const choice = document.getElementById("for");
      choice.value = service;
      choice.dispatchEvent(new Event("change"));
    }, services[1]);
    await until("it says the other one", async () => (await seen()).whole === services[1].slice("https://".length));
  },

  async a_service_is_on_the_list_once_and_there_are_ten_at_most({ browser, servers }) {
    const own = await setUp(browser, servers);
    await add(browser, own, `${servers.service.toUpperCase()}/terminal#x`);
    await until("it says so", async () => (await own.text()).includes("on the list already"));
    check(servers.asked.service.length === 0, "it was asked again");
    check((await servicesOf(own)).join() === servers.service, "it is there twice");
    // Nor if two pages add it at the same moment.
    const many = Array.from({ length: 12 }, (_, at) => `https://service.example:${at + 1}`);
    const refused = await own.evaluate(async ([service, many]) => {
      const { addService } = await import(chrome.runtime.getURL("service.js"));
      const all = await Promise.allSettled([service, ...many, ...many].map(addService));
      return all.filter(({ status }) => status === "rejected").length;
    }, [servers.service, many]);
    const list = await servicesOf(own);
    check(list.length === 10 && new Set(list).size === 10 && refused === 6, `${list.length} are there, ${refused} were refused`);
    await own.reload();
    // It says so at once: the browser does not ask first.
    await own.fill("Address of the service", servers.other);
    await own.click("Add");
    await until("it says so", async () => (await own.text()).includes("there can be 10 services"));
    if (browser.answer) check(!(await isGranted(own, servers.other)), "it has the permission");
    check(servers.asked.service.length === 0, "the service was asked");
    // All of them have a rule while the button waits.
    await own.evaluate(async (one) => (await import(chrome.runtime.getURL("waiting.js"))).wait(one), servers.service);
    check((await stateOf(own)).rules === 11, "one of them could be caught");
  },
};

// What a test needs besides: hosts that the copy for Chromium may use, or the version before.
const TWO = { allowed: ["service.example", "other.example"] };
const NEEDS = {
  the_service_of_version_1_1_is_taken_over: { before: "1.1.0" },
  the_service_of_version_1_0_is_taken_over_and_one_press_gives_the_rest: { before: "1.0.0", ...(process.argv[3] === "firefox" ? {} : { allowed: [] }) },
  two_services_wait_at_two_ports_and_each_gets_its_own: TWO,
  at_a_port_that_two_services_have_nothing_is_caught: TWO,
  two_at_the_same_moment_go_to_neither: TWO,
  both_pages_and_the_popup_say_that_a_port_is_left_alone: TWO,
  the_button_counts_as_every_port: TWO,
  a_port_stays_noted_until_its_time_is_over: TWO,
  whoever_tries_again_is_not_blocked_for_longer: TWO,
  a_service_with_many_ports_has_all_of_them: TWO,
  nothing_is_caught_if_the_disk_does_not_answer: TWO,
  each_service_has_five_of_its_own: TWO,
  a_permission_that_is_taken_away_ends_only_what_is_its_own: TWO,
  what_is_said_of_a_service_is_at_its_row: TWO,
  one_that_is_removed_ends_only_what_is_its_own: TWO,
  the_popup_says_for_which_service_and_can_be_told: TWO,
};
// A version as people have it: its files, and the icons, which are the same.
function versionBefore(version, target) {
  const here = new URL(".", import.meta.url).pathname;
  fs.cpSync(`${here}${version}`, target, { recursive: true });
  fs.cpSync(`${here}../src/icons`, `${target}/icons`, { recursive: true });
  return target;
}

const [directory, which, source, file, only] = process.argv.slice(2);
let failed = 0;
let done = 0;
let skipped = 0;
for (const [name, test] of Object.entries(TESTS)) {
  if (only && !name.includes(only)) continue;
  const own = fs.mkdtempSync(`${directory}/${which}-`);
  const servers = await startServers(directory);
  let browser;
  let timer;
  try {
    const late = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("it takes too long")), MOST);
    });
    const { before, ...rest } = NEEDS[name] ?? {};
    const needs = { ...rest, ...(before ? { before: versionBefore(before, `${own}/before`) } : {}) };
    const run = async () => {
      browser = await (which === "firefox" ? startFirefox : startChromium)({ extension: source, package: file, directory: own, ...needs });
      if (done + failed + skipped === 0) console.log(`${browser.name} ${browser.version()}`);
      const local = `http://localhost:${servers.localPort}`;
      return test({ browser, servers, local, more: `http://localhost:${servers.morePort}`, address: `${local}${QUERY}` });
    };
    const result = await Promise.race([run(), late]);
    if (result) skipped += 1;
    else done += 1;
    console.log(`${result ?? "ok"}: ${name}`);
  } catch (error) {
    failed += 1;
    console.log(`FAILED: ${name}\n    ${error.stack}`);
  } finally {
    clearTimeout(timer);
    await browser?.stop().catch(() => {});
    servers.stop();
  }
}
console.log(`${which}: ${done} done, ${skipped} skipped, ${failed} failed`);
process.exit(failed || !(done + skipped) ? 1 : 0);
