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
  return state.rules === 0 && state.badge === "" && Object.keys(state.alarms).length === 0;
};
const idle = (own) => until("it no longer waits", () => isIdle(own));

// Presses Save, and lets the browser use the address if it asks. It asks each
// time, as the permission is given back.
async function save(browser, own, address) {
  if (address) await own.fill("Address of the service", address);
  await own.click("Save");
  if (browser.answer && !address?.startsWith("http://localhost")) await browser.answer(true);
}

async function setUp(browser, servers, address = servers.service) {
  const own = await browser.openOwn("setup.html");
  await save(browser, own, address);
  await until("it is saved", async () => (await own.text()).includes("Saved."));
  // It asked whether the service is there.
  servers.asked.service.length = 0;
  return own;
}

async function wait(browser) {
  const popup = await browser.openOwn("popup.html");
  await until("the button is there", async () => (await popup.text()).includes("Wait for a sign-in"));
  await popup.click("Wait for a sign-in");
  await until("it waits", async () => (await stateOf(popup)).badge === "ON");
  return popup;
}

const isGiven = (tab, address) =>
  until(`the service was given ${address.slice(0, 100)}`, async () => (await tab.given()) === address);

const TESTS = {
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
    await own.evaluate((service) => chrome.storage.local.set({ service }), servers.other);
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
    // It is given back after the check, whatever came of it.
    await setUp(browser, servers);
    await isOnlyLocal("after it was saved");
    servers.way.finish = "redirect";
    await save(browser, own, servers.other);
    await until("it is refused", async () => (await own.text()).includes("another address"));
    await isOnlyLocal("after a refusal");
    servers.way.finish = "page";
    // Another service, while it waits, is asked for again.
    await wait(browser);
    await setUp(browser, servers, servers.other);
    await isOnlyLocal("after a change");
    await idle(own);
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
      return test({ browser, servers, address: `http://localhost:${servers.localPort}${QUERY}` });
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
