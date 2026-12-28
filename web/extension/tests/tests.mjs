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
  // One alarm may be left, by which it forgets which window it may close.
  const alarms = Object.keys(state.alarms).filter((name) => name !== "forget");
  return state.rules === 0 && state.badge === "" && alarms.length === 0;
};
const idle = (own) => until("it no longer waits", () => isIdle(own));

const isGranted = (own, address) =>
  own.evaluate((origin) => chrome.permissions.contains({ origins: [origin] }), `https://${new URL(address).hostname}/*`);

// Presses the button of the set-up page, and lets the browser use the address if
// it asks, which it does unless it has the permission.
async function save(browser, own, address, name = "Save") {
  if (address) await own.fill("Address of the service", address);
  const now = address?.trim() ?? (await own.evaluate(() => document.getElementById("address").value));
  const asks = browser.answer && !now.startsWith("http://localhost") && !(await isGranted(own, now));
  await own.click(name);
  if (asks) await browser.answer(true);
}

async function setUp(browser, servers, address = servers.service) {
  const own = await browser.openOwn("setup.html");
  await save(browser, own, address);
  await until("it is saved", async () => (await own.text()).includes("Saved."));
  // It asked whether the service is there.
  servers.asked.service.length = 0;
  return own;
}

// Leaves this address as if it had been saved before. The first thing that Firefox stores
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
    check((await says(terminal, { kind: "hello" }, "here")).version === "1.1.0", "it does not say its version");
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
      await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).wait());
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
    await own.evaluate(async () => (await import(chrome.runtime.getURL("waiting.js"))).wait());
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

  async it_expects_five_at_most_and_ten_minutes_at_most({ browser, servers, local }) {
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
        await chrome.storage.session.set({ closing: [{ tab: 5, windows: [], until: Date.now() + 60_000 }] });
        await closeWindow(5);
        seen.push(`after ${many}`);
      }
      return seen.join();
    });
    check(closed === "after 2,7,after 1", `it closed: ${closed}`);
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
    await own.evaluate((service) => chrome.storage.local.set({ service }), servers.localService);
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
    await save(browser, own, undefined, "Allow");
    await until("it is saved", async () => (await own.text()).includes("Saved."));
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
    check((await own.evaluate(async () => Object.keys(await chrome.storage.local.get()))).join() === "service", "it stored more");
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
      const seen = [];
      for (let round = 0; round < 40; round += 1) {
        await Promise.all([wait(), settle()]);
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
      check(JSON.stringify(stored) === JSON.stringify({ service: servers.service }), `${when}: ${JSON.stringify(stored)}`);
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
      await own.click("Save");
      await until(`"${text}" is refused`, async () => (await own.text()).includes("That is not an address"));
      check(!(await own.text()).includes("Saved."), `"${text}" was saved`);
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
      await save(browser, own, address);
      await until(`it says "${why}"`, async () => (await own.text()).includes(why));
      const { stored, badge } = await stateOf(own);
      check(stored.service === servers.service, `${stored.service} was stored`);
      check(badge === "ON", "it stopped waiting for the service it has");
    };
    servers.way.finish = "redirect";
    await refused(servers.service, "sends the browser on to another address");
    servers.way.finish = "missing";
    await refused(servers.service, "has no page to finish a sign-in");
    servers.way.finish = "denied";
    await refused(servers.service, "Something in front of it asks for a sign-in");
    // Nothing listens there.
    await refused("https://service.example:1023", "does not answer");
    servers.way.finish = "hang";
    await refused(servers.service, "does not answer");
    servers.way.finish = "page";
    await save(browser, own);
    await until("it is saved", async () => (await own.text()).includes("Saved."));
    await idle(popup);
  },

  async while_one_address_is_checked_no_other_is_saved({ browser, servers }) {
    const own = await setUp(browser, servers);
    // The page itself looks, in the moment that the check begins: nothing here
    // has to be quicker than the check.
    await own.evaluate(() => {
      const message = document.getElementById("message");
      window.form = () => ({
        isOff: document.querySelector("button").disabled,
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
    await save(browser, own);
    // The button is on again last of all.
    await until("it gives up", () => own.evaluate(() => window.during && !window.form().isOff));
    const { isOff, isFixed } = await own.evaluate(() => window.during);
    check(isOff && isFixed, "the form can still be used");
    check(servers.asked.service.length === 1, "the service was asked twice");
    check((await own.text()).includes("Not saved."), "it does not say so");
    await until("the focus is on the button again", () => own.evaluate(() => window.form().focus === "Save"));
    check(!(await own.evaluate(() => window.form().isFixed)), "the field stays off");
    servers.way.finish = "page";
    await save(browser, own);
    await until("it is saved", async () => (await own.text()).includes("Saved."));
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
      window.waits = wait();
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
    check(said >= 0 && said < text.indexOf("Save"), "it is below the button");
  },

  async the_browser_asks_for_the_one_origin_and_no_is_an_answer({ browser, servers }) {
    // In Chromium nothing can answer the question.
    if (!browser.answer) return "skipped";
    const origins = (own) => own.evaluate(async () => (await chrome.permissions.getAll()).origins.sort());
    const own = await browser.openOwn("setup.html");
    const local = ["http://127.0.0.1/*", "http://localhost/*"];
    check(JSON.stringify(await origins(own)) === JSON.stringify(local), `at first it has ${await origins(own)}`);
    await own.fill("Address of the service", servers.service);
    await own.click("Save");
    const question = await browser.answer(false);
    check(question.includes("service.example"), "the question does not name the service");
    await until("it says so", async () => (await own.text()).includes("Not saved"));
    check(Object.keys((await stateOf(own)).stored).length === 0, "it was stored without the permission");

    const isOnlyLocal = async (when) => {
      const has = await origins(own);
      check(JSON.stringify(has) === JSON.stringify(local), `${when} it has ${has}`);
    };
    // It is given back if that is not the service.
    servers.way.finish = "redirect";
    await save(browser, own, servers.other);
    await until("it is refused", async () => (await own.text()).includes("another address"));
    await isOnlyLocal("after a refusal");
    servers.way.finish = "page";
    // And kept for the one service that it is, also if a later look at it fails.
    const isFor = async (name, when) => {
      const has = await origins(own);
      check(has.join() === [...local, `https://${name}/*`].join(), `${when} it has ${has}`);
    };
    await setUp(browser, servers);
    await isFor("service.example", "after it was saved");
    servers.way.finish = "redirect";
    await save(browser, own, servers.service);
    await until("it is refused", async () => (await own.text()).includes("another address"));
    await isFor("service.example", "after the same was refused");
    servers.way.finish = "page";
    // Another service, while it waits, takes its place.
    await wait(browser);
    await setUp(browser, servers, servers.other);
    await isFor("other.example", "after a change");
    await idle(own);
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
  },
};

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
    const run = async () => {
      browser = await (which === "firefox" ? startFirefox : startChromium)({ extension: source, package: file, directory: own });
      if (done + failed + skipped === 0) console.log(`${browser.name} ${browser.version()}`);
      const local = `http://localhost:${servers.localPort}`;
      return test({ browser, servers, local, address: `${local}${QUERY}` });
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
