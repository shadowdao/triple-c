// What a person does with the ports of their systems, and what a hostile program there
// tries. One of these is done for each start, with a service of its own: see
// ../../server/tests/browser.rs.

import { rmSync, writeFileSync } from "node:fs";
import { button, elsewhere, focused, pause, sees, setHidden, until } from "./browser.mjs";
import { bob, check, db, editorSays, html, program, SERVICE, start } from "./sibling.mjs";

const MOST = 100_000;
// A click on what was drawn less than half a second ago does not count.
const TO_READ = 600;
const PORT_COOKIE = "__Host-tcw-port";
const ABSENT = `${process.env.SOCKETS}/absent`;

const APP = "<!doctype html><title>App</title><h1>My app</h1>";
const app = (request, response) => html(response, `${APP}<p>It was asked for ${request.url.replaceAll("&", "&amp;")}</p>`);
const isIn = (page) => sees(page, "My app");
const leadsHome = (page) =>
  until("it is at the page that leads to ports", () => page.url() === `${SERVICE}/port`);

// With SHOTS, a directory, what the page looks like is put there.
const shoot = async (page, name) => {
  if (!process.env.SHOTS) return;
  await page.screenshot({ path: `${process.env.SHOTS}/ports-${name}.png`, fullPage: true });
};
// The same page on a large and a small screen, and one of the two in the dark.
const shootAll = async (page, name, height = 800) => {
  if (!process.env.SHOTS) return;
  for (const [screen, width, high] of [["desktop", 1280, height], ["phone", 390, height * 1.25]]) {
    await page.setViewportSize({ width, height: high });
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      await shoot(page, `${name}-${screen}-${colorScheme}`);
    }
  }
  await page.emulateMedia({ colorScheme: "light" });
  await page.setViewportSize({ width: 1280, height: 800 });
};

const open = async (context, address) => {
  const page = await context.newPage();
  await page.goto(address);
  return page;
};
const ports = (page) => page.locator("details.ports");
const row = (page, port) => page.locator(`[data-port="${port}"]`);
// The systems with their ports, once they are listed.
const openPorts = async (context) => {
  const page = await open(context, `${SERVICE}/terminal`);
  await ports(page).locator("summary").first().click();
  await until("the ports are listed", async () => (await page.getByText("Looking what listens.").count()) === 0);
  await pause(TO_READ);
  return page;
};
const fits = async (page, width) => {
  const wide = await page.evaluate(() => document.documentElement.scrollWidth);
  check(wide <= width, `the page is ${wide} wide, and the screen ${width}`);
};
// Whether nothing listens in the place of the agents.
const setAbsent = (is) => (is ? writeFileSync(ABSENT, "") : rmSync(ABSENT));
const count = async (table) => (await db(`SELECT count(*)::int AS n FROM ${table}`))[0].n;
const cookiesAt = async (context, address) => (await context.cookies(address)).map(({ name }) => name);
// A click of somebody who came to the page and has read what is there.
const press = async (page, name) => {
  await page.bringToFront();
  await pause(TO_READ);
  await page.getByRole("button", { name, exact: true }).click();
};
const entered = (way) => way.asked.filter(({ path }) => /^\/api\/ports\/[^/]+\/enter$/.test(path));
// What only the browser that asked, and the user's own page may know: of each way in.
const secretsOf = (way) =>
  entered(way).flatMap(({ body, text }) => [JSON.parse(body).asked, ...(/#([^/]+)/.exec(text)?.slice(1) ?? [])]);
const signInAgain = (page) => page.getByRole("link", { name: "Sign in", exact: true });

// Has the browser load `url` before anybody goes there.
const loadAhead = ([kind, url]) => {
  const rules = document.createElement("script");
  rules.type = "speculationrules";
  rules.textContent = JSON.stringify({ [kind]: [{ urls: [url], eagerness: "immediate" }] });
  document.head.append(rules);
};

const TESTS = {
  async a_port_gets_an_address_opens_and_loses_it({ way, context, create }) {
    const heard = await program(3000, app);
    await program(3001, app);
    await create("box");
    await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: SERVICE });
    const page = await openPorts(context);
    const looks = () => way.asked.filter(({ method, path }) => method === "GET" && path.endsWith("/ports")).length;
    check(looks() === 1, `the ports were looked up ${looks()} times`);
    await sees(page, "Only you can open it, while you are signed in here. Pages at the address stop working when you remove it here, sign out, or have not used Triple-C itself for 12 hours.");
    await sees(page, "A program that listens only inside a Docker container is not seen here.");
    check((await page.getByText("Nothing listens on this system now").count()) === 0, "it says that nothing listens");
    await sees(row(page, 3000), "No address yet.");
    await press(page, "Give it an address, port 3000");
    await sees(page, "Port 3000 has an address now.");
    const link = row(page, 3000).getByRole("link", { name: "Open, port 3000" });
    await until("the way on has the focus", () => link.evaluate((one) => one === document.activeElement));
    const address = await row(page, 3000).getByText(/^https:/).textContent();
    check(/^https:\/\/[a-z2-7]{26}\.example\.com$/.test(address), address);
    check((await link.getAttribute("rel")) === "noopener", "the tab could lead this one elsewhere");
    await press(page, "Copy address, port 3000");
    await sees(page, "Copied. It opens for you only.");
    check((await page.evaluate(() => navigator.clipboard.readText())) === address, "something else was copied");
    await sees(row(page, 3001), "No address yet.");
    await shootAll(page, "filled", 960);

    const [tab] = await Promise.all([context.waitForEvent("page"), link.click()]);
    await isIn(tab);
    check(tab.url() === `${address}/`, tab.url());
    check(heard.length === 1 && heard[0].headers.host === "localhost:3000", JSON.stringify(heard));
    check(await tab.evaluate(() => window.opener === null), "it has a hold on the page that opened it");

    await press(page, "Remove address, port 3000");
    await sees(page, "Port 3000 has no address any more.");
    await sees(row(page, 3000), "No address yet.");
    check((await count("ports")) === 0 && (await count("port_sessions")) === 0, "something is left of it");
    // What the program's page asks for next leads nowhere.
    await tab.evaluate(() => (location.href = "/next"));
    await sees(tab, "There is no such port. Its address was removed, or it is not yours.");
    check(tab.url() === `${SERVICE}/port`, tab.url());
    check(heard.length === 1, `the program was asked for ${heard.at(-1).url}`);
    check(looks() === 3, `the ports were looked up ${looks()} times`);
  },

  async a_port_that_nothing_listens_on_can_be_opened({ context, create }) {
    await create("box");
    // As a system that has just been started.
    const nothing = { ports: [], open: [], web: { allowed: true, reason: null } };
    await context.route("**/api/systems/*/ports", (route) => route.fulfill({ json: nothing }));
    const page = await openPorts(context);
    await sees(page, "Nothing listens on this system now, and no port has an address.");
    await shootAll(page, "empty", 960);
    await context.unroute("**/api/systems/*/ports");
    await press(page, "Look again");
    await sees(row(page, 3000), "No address yet.");
    const input = page.getByLabel("Another port", { exact: true });
    for (const wrong of ["", "x", "0", "70000", "1.5"]) {
      await input.fill(wrong);
      await press(page, "Give it an address");
      await sees(page, "A port is a number from 1 to 65535.");
    }
    check((await count("ports")) === 0, "something got an address");
    await input.fill("4000");
    await input.press("Enter");
    await sees(row(page, 4000), "Nothing listens there now.");
    check((await input.inputValue()) === "", "the number is still there");
    await shootAll(page, "nothing-listens", 960);
    const [tab] = await Promise.all([
      context.waitForEvent("page"),
      row(page, 4000).getByRole("link", { name: "Open, port 4000" }).click(),
    ]);
    await sees(tab, "nothing listens on this port of the system: start the program, and load this again");
    await shootAll(tab, "error");
    // As the text says: there is one more look, and then the program is there or not.
    await tab.getByRole("link", { name: "Try again" }).click();
    await sees(tab, "nothing listens on this port of the system");
  },

  async a_late_list_and_a_quick_click_change_nothing({ way, context, create, address }) {
    await program(3000, app);
    const box = await create("box");
    await address(box, 3000);
    const page = await context.newPage();
    const isLook = ({ method, path }) => method === "GET" && path.endsWith("/ports");
    const looks = () => way.asked.filter(isLook);
    let release = null;
    way.hold = (asked) => (isLook(asked) && !release ? new Promise((done) => (release = done)) : undefined);
    await page.goto(`${SERVICE}/terminal`);
    await ports(page).locator("summary").first().click();
    await until("it is asked", () => release);
    await press(page, "Look again");
    await row(page, 3000).waitFor();
    // So that the answer to the first is another.
    await address(box, 4999);
    release();
    await until("the first is answered", () => looks()[0].text?.includes("4999"));
    await pause(500);
    check(looks().length === 2 && (await row(page, 4999).count()) === 0, "the page shows what it asked for before");

    // Whoever clicks on what was drawn a moment ago has not read it.
    await pause(TO_READ);
    await page.evaluate(() => {
      const find = (name) => [...document.querySelectorAll("details.ports button")].find((one) => one.ariaLabel?.startsWith(name));
      new MutationObserver((_, seen) => {
        if (!find("Remove address")) return;
        seen.disconnect();
        find("Remove address").click();
      }).observe(document.querySelector("details.ports ul"), { childList: true, subtree: true });
      [...document.querySelectorAll("details.ports button")].find((one) => one.textContent === "Look again").click();
    });
    await sees(page, "That click came too soon, so nothing was done.");
    await pause(500);
    check((await count("ports")) === 2, "its address is gone");
  },

  async an_address_is_removed_while_its_system_is_away({ context, create, api, address }) {
    await program(3000, app);
    const box = await create("box");
    await address(box, 3000);
    await api("POST", `/api/systems/${box}/stop`);
    await until("it is stopped", async () => (await api("GET", `/api/systems/${box}`)).state === "stopped");
    const page = await openPorts(context);
    await sees(page, "What listens on this system is not known now: The system is not connected.");
    await sees(row(page, 3000), "https://");
    check((await page.getByText("Nothing listens there now.").count()) === 0, "it says what it does not know");
    await shootAll(page, "away", 960);
    const tab = await open(context, `${await row(page, 3000).getByText(/^https:/).textContent()}/`);
    await sees(tab, "the system is not connected");
    await press(page, "Remove address, port 3000");
    await sees(page, "Port 3000 has no address any more.");
    await sees(page, "No port has an address.");
    check((await count("ports")) === 0, "it still has one");
  },

  // Its connector is there before its agent listens.
  async a_system_that_was_just_started_shows_what_it_has_by_itself({ way, context, create, api, address }) {
    await program(3000, app);
    const box = await create("box");
    await address(box, 3000);
    await api("POST", `/api/systems/${box}/stop`);
    await until("it is stopped", async () => (await api("GET", `/api/systems/${box}`)).state === "stopped");
    setAbsent(true);
    const page = await open(context, `${SERVICE}/terminal`);
    await press(page, "Start");
    await until("it runs", async () => (await page.locator(".state").textContent()) === "Running", 20_000);
    await sees(page, "The workspace of this system is still starting. Its terminals are shown here as soon as it answers.");
    await ports(page).locator("summary").first().click();
    await sees(page, "What listens on this system is not known yet: its workspace is still starting. These have an address:");
    const wrong = () => page.locator(".problem").evaluateAll((all) => all.map((one) => one.textContent).join(""));
    check((await wrong()) === "", `it says that something is wrong: ${await wrong()}`);
    check((await page.locator("p[role=status]").getByText("still starting").count()) === 2, "it is not read out");
    await shootAll(page, "starting", 960);
    // What else is asked of it says so too.
    const refused = await api("POST", `/api/systems/${box}/terminals`, { kind: "bash", name: "x" }).catch(String);
    check(/503: .*still starting/.test(refused), refused);
    setAbsent(false);
    await button(page, "New terminal").waitFor({ timeout: 40_000 });
    await sees(page, "No terminals.");
    await until("the ports are looked up", async () => (await page.getByText("is not known").count()) === 0, 40_000);
    check((await page.getByText("Nothing listens there now.").count()) === 0, "it does not know that something listens");
    check((await wrong()) === "", `it says that something is wrong: ${await wrong()}`);
    const looks = (end) => way.asked.filter(({ method, path }) => method === "GET" && path.endsWith(end)).length;
    const before = [looks("/terminals"), looks("/ports")];
    await pause(5000);
    check(`${[looks("/terminals"), looks("/ports")]}` === `${before}`, "it goes on asking");
  },

  async ports_of_a_system_that_is_starting_are_looked_up_until_it_answers({ context, create, api, address }) {
    await program(3000, app);
    const box = await create("box");
    await address(box, 3000);
    const starts = { ports: null, problem: "it is still starting", code: "starting" };
    let [asked, instead] = [0, starts];
    await context.route("**/api/systems/*/ports", async (route) => {
      asked += 1;
      const now = instead;
      return route.fulfill({ json: { ...(await api("GET", `/api/systems/${box}/ports`)), ...now } });
    });
    let release = null;
    await context.route("**/api/systems/*/ports/3000", async (route) => {
      await new Promise((done) => (release = done));
      return route.continue();
    });
    const page = await openPorts(context);
    const waits = "What listens on this system is not known yet: its workspace is still starting. These have an address:";
    await sees(page, waits);
    // What somebody is about to press stays there.
    const remove = page.getByRole("button", { name: "Remove address, port 3000" });
    await remove.focus();
    await remove.evaluate((one) => (one.isTheSame = true));
    const before = asked;
    await until("it is looked up again", () => asked > before + 1, 20_000);
    check(await remove.evaluate((one) => one.isTheSame && one === document.activeElement), "the button is another one");
    // It never comes up.
    instead = { ports: null, problem: "its workspace does not answer", code: "absent" };
    await until("it says what is wrong", () => page.getByRole("alert").getByText("What listens on this system cannot be found out: its workspace does not answer.").isVisible(), 40_000);
    check((await page.getByText(waits).count()) === 0, "it still says that it is starting");
    await shootAll(page, "absent", 960);
    await until("the focus is where it was", () => remove.evaluate((one) => one === document.activeElement));
    await sees(page, "These have an address:");
    instead = starts;
    await press(page, "Look again");
    await sees(page, waits);
    check((await page.getByText("cannot be found out").count()) === 0, "it still says what was wrong");
    // Closed, it asks no more.
    await ports(page).locator("summary").first().click();
    await pause(500);
    const last = asked;
    await pause(6000);
    check(asked === last, "it asks though nobody sees it");
    await ports(page).locator("summary").first().click();
    await sees(page, waits);
    // A change that is on its way keeps its button, whatever is found meanwhile.
    await press(page, "Remove address, port 3000");
    await until("it is on its way", () => release);
    instead = {};
    const then = asked;
    await until("it is looked up meanwhile", () => asked > then + 1, 40_000);
    check(await page.getByText("Removing address").isVisible(), "the button is gone");
    release();
    await sees(page, "Port 3000 has no address any more.");
    await sees(row(page, 3000), "No address yet.");
  },

  async a_passing_failure_does_not_end_the_wait_for_ports({ context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    const open = [{ port: 3000, address: at }];
    const said = (more) => ({ json: { open, web: { allowed: true, reason: null }, ports: null, ...more } });
    const starts = said({ problem: "it is still starting", code: "starting" });
    const away = said({ problem: "the system is not connected" });
    let [asked, instead] = [0, starts];
    await context.route("**/api/systems/*/ports", (route) => {
      asked += 1;
      return instead === "abort" ? route.abort() : route.fulfill(instead);
    });
    const page = await context.newPage();
    await page.clock.install();
    const begin = async () => {
      instead = starts;
      await page.goto(`${SERVICE}/terminal`);
      await ports(page).locator("summary").first().click();
      await sees(page, waits);
    };
    const waits = "What listens on this system is not known yet: its workspace is still starting. These have an address:";
    const wrong = () => ports(page).locator(".problem").first().textContent();
    const step = async (ms) => {
      await page.clock.runFor(ms);
      await page.evaluate(() => fetch("/api/me").then((answer) => answer.text()));
    };
    const askedAgain = async () => {
      const before = asked;
      await until("it asks again", async () => {
        await step(1000);
        return asked > before;
      });
      await step(0);
    };
    await begin();
    const remove = page.getByRole("button", { name: "Remove address, port 3000" });
    await remove.evaluate((one) => (one.isTheSame = true));
    const full = { status: 503, json: { error: "the service is full" } };
    for (const passing of [away, full, { status: 502, body: "" }, "abort"]) {
      instead = passing;
      await askedAgain();
      check((await wrong()) === "" && (await page.getByText(waits).isVisible()), `it is alarmed: ${await wrong()}`);
      check(await remove.evaluate((one) => one.isTheSame), "the button is another one");
    }
    instead = said({ ports: [3000] });
    await askedAgain();
    await until("it is known", async () => (await page.getByText(waits).count()) === 0);

    for (const [last, text] of [
      [away, "What listens on this system cannot be found out: the system is not connected."],
      [full, "The ports cannot be listed: the service is full."],
    ]) {
      await begin();
      instead = last;
      let seconds = 0;
      await until("it gives up", async () => {
        await step(5000);
        seconds += 5;
        return (await wrong()) !== "";
      }, 20_000);
      check((await wrong()) === text, await wrong());
      check(seconds >= 100 && seconds <= 160, `it gave up after ${seconds} s`);
      check((await page.getByText(waits).count()) === 0, "it still says that it is starting");
      const after = asked;
      await step(60_000);
      check(asked === after, "it goes on asking");
    }
    await begin();
    instead = { status: 403, json: { error: "forbidden" } };
    await askedAgain();
    check((await wrong()) === "The ports cannot be listed: forbidden.", await wrong());
  },

  async a_page_comes_back_after_signing_in_again({ way, context, create, address }) {
    const heard = await program(3000, app);
    const at = await address(await create("box"), 3000);
    const [name] = new URL(at).hostname.split(".");
    const path = `/deep/${"p".repeat(1000)}?q=a%20b&c=1`;
    for (const isLate of [false, true]) {
      await context.clearCookies();
      way.asked.length = heard.length = 0;
      const page = await open(context, `${at}${path}`);
      await sees(page, "You are not signed in to Triple-C.");
      check(page.url() === `${SERVICE}/port`, page.url());
      // After 10 minutes the browser has forgotten it.
      if (isLate) await context.clearCookies({ name: /^__Host-tcw-ask-/ });
      let attempts = [];
      way.hold = async (asked) => {
        if (asked.path.startsWith("/auth/callback")) attempts = await db("SELECT * FROM sign_in_attempts");
      };
      await signInAgain(page).click();
      await isIn(page);
      check(page.url() === `${at}${path}`, page.url());
      check(heard.length === 1 && heard[0].url === path, JSON.stringify(heard.map(({ url }) => url)));
      check(attempts.length === 1 && attempts[0].return_to === "/port", JSON.stringify(attempts));
      const signIns = way.asked.filter(({ path }) => path.startsWith("/auth/"));
      check(signIns.length === 2 && signIns[0].path === "/auth/sign-in?return_to=/port", JSON.stringify(signIns));
      const said = JSON.stringify([attempts, signIns]);
      check(!said.includes(name) && !said.includes("deep"), "where it goes was said on the way");
      check(entered(way).filter(({ status }) => status === 200).length === (isLate ? 2 : 1), "it was another way");
    }
  },

  async ten_tabs_of_one_port_come_back({ way, context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    const openTen = () => Promise.all(Array.from({ length: 10 }, (_, number) => open(context, `${at}/tab/${number}`)));
    const areBack = (pages) =>
      Promise.all(pages.map((page, number) => sees(page, `It was asked for /tab/${number}`)));
    const pages = await openTen();
    await areBack(pages);
    await Promise.all(pages.map((page) => page.close()));

    await context.clearCookies();
    const waiting = await openTen();
    await Promise.all(waiting.map((page) => sees(page, "You are not signed in to Triple-C.")));
    check(!way.asked.some(({ path }) => path.startsWith("/auth/")), "one went to the provider by itself");
    await signInAgain(waiting[0]).click();
    await sees(waiting[0], "It was asked for /tab/0");
    await Promise.all(waiting.slice(1).map((page) => setHidden(page, false)));
    await areBack(waiting);
    check(way.asked.filter(({ path }) => path.startsWith("/auth/sign-in")).length === 1, "more than one signed in");
  },

  async somebody_elses_link_gives_nothing_away({ way, context, another, problems, address }) {
    const heard = await program(3001, app);
    const theirs = bob();
    const at = await address(await theirs.create("trap"), 3001, theirs.api);
    // A code for Bob's port, from a browser of his that has not used it.
    const his = await another(process.env.BOB_SESSION);
    const prepared = async () => {
      way.asked.length = 0;
      const tab = await his.newPage();
      way.hold = ({ path, method }) => (method === "POST" && path === "/.triple-c/enter" ? new Promise(() => {}) : undefined);
      await tab.goto(`${at}/.triple-c/open`).catch(() => {});
      await until("he has a code", () => entered(way).some(({ text }) => text));
      const [{ text, body }] = entered(way);
      await until("it is about to be used", () => way.asked.some(({ method, path }) => method === "POST" && path === "/.triple-c/enter"));
      await tab.close();
      way.hold = () => undefined;
      return { withCode: JSON.parse(text).to, asked: JSON.parse(body).asked };
    };
    await context.addCookies([
      { name: "other", value: "of-another-service", domain: ".example.com", path: "/", secure: true, httpOnly: true },
    ]);
    const { withCode, asked } = await prepared();
    const [name] = new URL(at).hostname.split(".");
    for (const link of [withCode, `${SERVICE}/port#${name}.${asked}/`, `${at}/`, `${at}/.triple-c/open`]) {
      const site = await elsewhere("localhost", () => `<a href="${link}">Look at this</a>`);
      const page = await open(context, site.origin);
      await page.getByRole("link").click();
      await sees(page, "There is no such port. Its address was removed, or it is not yours.");
      await page.close();
      site.stop();
    }
    const names = await cookiesAt(context, at);
    check(names.includes("other") && !names.includes(PORT_COOKIE), `at the port: ${names}`);
    check(heard.length === 0, `the program was asked: ${JSON.stringify(heard)}`);
    check((await count("port_sessions")) === 0, "somebody was let in");
    check(problems.length === 0, problems.join("\n"));
  },

  // Chromium shows a page from its memory here, if nothing keeps it from that.
  async after_signing_out_a_page_gets_nothing_more({ context, create, address }) {
    const remembers = '<script>addEventListener("pageshow", (event) => (window.wasKept = event.persisted))</script>';
    const heard = await program(3000, (request, response) =>
      html(response, `${APP}${remembers}`, { "cache-control": "max-age=3600" }),
    );
    // Or this would prove nothing: an ordinary page is kept.
    const site = await elsewhere("localhost", ({ url }) => `${remembers}<a href="/2">${url}</a>`);
    const plain = await open(context, `${site.origin}/1`);
    await plain.getByRole("link").click();
    await plain.waitForURL(`${site.origin}/2`);
    const goBack = (page) => page.evaluate(() => void setTimeout(() => history.back()));
    await goBack(plain);
    // Playwright hears of no page that is loaded.
    await until("it is back", () => plain.url() === `${site.origin}/1`);
    check(await plain.evaluate(() => window.wasKept), "this browser keeps no page in its memory");

    const at = await address(await create("box"), 3000);
    const page = await open(context, `${at}/secret`);
    await isIn(page);
    const own = await open(context, `${SERVICE}/terminal`);
    await own.locator("#account summary").click();
    await press(own, "Sign out");
    await own.waitForURL(`${SERVICE}/#signed-out`);
    check((await count("port_sessions")) === 0, "it is still let in");
    await page.goto(`${site.origin}/away`);
    await goBack(page);
    await until("it is back", () => !page.url().startsWith(site.origin));
    console.log(`the page is ${page.url().startsWith(at) ? "shown from the browser's memory" : "loaded anew"}`);
    if (page.url().startsWith(at)) {
      // An answer of the database counts for 10 s.
      const status = () => page.evaluate(() => fetch("/data").then((answer) => answer.status));
      await until("it gets nothing more", async () => (await status()) === 401, 15_000);
      const before = heard.length;
      check((await status()) === 401 && heard.length === before, "the program was asked again");
      await page.reload();
    }
    await leadsHome(page);
    await sees(page, "You are not signed in to Triple-C.");
    check((await page.getByText("My app").count()) === 0, "the page is still there");
    site.stop();
  },

  async a_page_leads_only_to_its_own_address({ context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    const first = await open(context, `${at}/`);
    await isIn(first);
    for (const [path, expected] of [
      ["/a/b?c=d&e=%2F", "/a/b?c=d&e=%2F"],
      ["", "/"],
      ["/\\evil.example/", "/"],
      ["/\t/evil.example/", "/"],
      ["//evil.example/", "/"],
      ["https://evil.example/", "/"],
      ["/.triple-c/enter", "/"],
      ["/%2etriple-c/enter", null],
      ["/a/../.triple-c/enter", "/"],
      ["/.TRIPLE-C/enter", "/"],
      ["javascript:alert(1)", "/"],
    ]) {
      const page = await context.newPage();
      const seen = [];
      page.on("framenavigated", (frame) => seen.push(frame.url()));
      // As a script would: `goto` corrects some of these.
      await page.goto(`${at}/robots.txt`);
      seen.length = 0;
      await page.evaluate((to) => (location.href = to), `/.triple-c/enter#not-a-code${path}`);
      await until(`"${path}" leads on`, () => seen.length > 0 && !page.url().includes("/.triple-c/enter"));
      check(seen.every((url) => url.startsWith(`${at}/`)), `"${path}" led to ${seen}`);
      if (expected) check(page.url() === `${at}${expected}`, `"${path}" led to ${page.url()}`);
      check(!page.url().toLowerCase().includes(".triple-c"), `"${path}" led to ${page.url()}`);
      await page.close();
    }
  },

  async the_way_to_a_port_does_not_go_in_circles({ way, context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    way.keepsNoCookies = true;
    const page = await context.newPage();
    await page.clock.install();
    // Each time it takes half a minute, by the clock of the page.
    way.hold = async ({ path }) => {
      if (path.endsWith("/enter") && path.startsWith("/api/")) await page.clock.fastForward(30_000);
    };
    await page.goto(`${at}/wanted`);
    await sees(page, "This port was opened several times now, and your browser came back here each time.");
    check(entered(way).length === 2, `it was tried ${entered(way).length} times`);
    await page.clock.runFor(60_000);
    check(entered(way).length === 2 && page.url() === `${SERVICE}/port`, "it goes on by itself");
    await shootAll(page, "stopped");
    way.keepsNoCookies = false;
    await button(page, "Try again").click();
    await sees(page, "It was asked for /wanted");
  },

  async the_code_stays_nowhere({ way, context, create, address }) {
    const heard = await program(3000, app);
    const at = await address(await create("box"), 3000);
    const page = await context.newPage();
    // Nor while the service is asked, which may take a while.
    let seen = null;
    way.hold = async ({ method, path }) => {
      if (method === "POST" && path === "/.triple-c/enter") seen = await page.evaluate(() => location.href);
    };
    await page.goto(`${at}/.triple-c/open`);
    await isIn(page);
    check(seen === `${at}/.triple-c/enter`, `on the way it was at ${seen}`);
    await page.evaluate(() => fetch("/from-the-page").then((answer) => answer.text()));
    const secrets = secretsOf(way);
    check(secrets.length === 2 && secrets.every((one) => /^[\w-]{43}$/.test(one)), JSON.stringify(secrets));
    const holds = (text) => secrets.some((secret) => text.includes(secret));
    for (const { method, path, headers } of way.asked) {
      check(!holds(path) && !holds(JSON.stringify(headers)), `it is in what was sent for ${method} ${path}`);
    }
    const bodies = way.asked.filter(({ body }) => holds(body)).map(({ method, path }) => `${method} ${path}`);
    check(bodies.length === 2 && bodies.every((one) => one.startsWith("POST ") && one.endsWith("/enter")), `${bodies}`);
    check(!holds(JSON.stringify(heard)), "the program was given it");
    check(!JSON.stringify(heard).includes(SERVICE), "the program knows where the browser came from");
    const { referrer, length } = await page.evaluate(() => ({ referrer: document.referrer, length: history.length }));
    check(!holds(referrer) && !referrer.startsWith(SERVICE), `the referrer is ${referrer}`);
    const session = await context.newCDPSession(page);
    const { entries } = await session.send("Page.getNavigationHistory");
    check(!holds(JSON.stringify(entries)), JSON.stringify(entries));
    check(length === entries.length && !entries.some(({ url }) => url.startsWith(SERVICE)), JSON.stringify(entries));
    // Nor in what the tab keeps of the service.
    await page.goto(`${SERVICE}/port`);
    await sees(page, "There is no port to open here.");
    check(!holds(await page.evaluate(() => JSON.stringify(sessionStorage))), "the tab still has it");
  },

  // It is refused, and somebody who then goes there gets the whole page all the same.
  async a_page_that_was_to_be_loaded_ahead_is_whole({ way, context, create, address }) {
    const heard = await program(3000, app);
    const at = await address(await create("box"), 3000);
    const page = await open(context, `${at}/.triple-c/open`);
    await isIn(page);
    for (const kind of ["prefetch", "prerender"]) {
      for (const url of [`${at}/next?${kind}`, `${SERVICE}/terminal?${kind}`]) {
        await page.goto(`${at}/`);
        way.asked.length = heard.length = 0;
        await page.evaluate(loadAhead, [kind, url]);
        await page.evaluate((href) => {
          const link = Object.assign(document.createElement("a"), { href, textContent: "Go there" });
          document.body.append(link);
        }, url);
        const { host, pathname, search } = new URL(url);
        const came = () => way.asked.filter((asked) => asked.host === host && asked.path === pathname + search && asked.status);
        await until(`${kind} of ${url} is answered`, () => came().length === 1);
        check(came()[0].status === 403 && heard.length === 0, `${kind} of ${url}: ${came()[0].status}`);
        await page.getByRole("link", { name: "Go there" }).click();
        if (url.startsWith(at)) await sees(page, `It was asked for /next?${kind}`);
        else {
          await sees(page, "box");
          await until("it knows who she is", async () => (await page.locator("#who").textContent()) !== "");
        }
        check(came().length === 2 && came()[1].status === 200, JSON.stringify(came().map(({ status }) => status)));
        const failed = way.asked.filter(({ path, status }) => path.startsWith("/api/") && status >= 400);
        check(failed.length === 0, JSON.stringify(failed.map(({ path, status }) => [path, status])));
      }
    }
  },

  async one_tab_can_go_to_many_ports({ way, context, create, address }) {
    const box = await create("box");
    const page = await context.newPage();
    const addresses = [];
    for (const port of [3000, 3001]) {
      await program(port, app);
      addresses.push(await address(box, port));
    }
    for (const time of ["first", "second"]) {
      await context.clearCookies({ name: PORT_COOKIE });
      for (const at of addresses) {
        await page.goto(`${at}/${time}`);
        await sees(page, `It was asked for /${time}`);
      }
    }
    check(entered(way).length === 4, `${entered(way).length} ways`);
  },

  // The click that brings a window to the front is on what is there.
  async a_click_on_sign_in_is_not_lost({ way, context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    await context.clearCookies();
    const page = await open(context, `${at}/wanted`);
    await sees(page, "You are not signed in to Triple-C.");
    const link = await signInAgain(page).elementHandle();
    // The answer comes between the two halves of the click.
    const asked = entered(way).length;
    const { x, y, width, height } = await link.boundingBox();
    await page.mouse.move(x + width / 2, y + height / 2);
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.mouse.down();
    await until("it was asked again", () => entered(way).length > asked && entered(way).at(-1).text);
    await pause(200);
    check(await link.evaluate((one) => one.isConnected), "the link was taken away");
    await page.mouse.up();
    await sees(page, "It was asked for /wanted");
  },

  // She has signed in in another window, and comes back with a click on "Sign in". The answer
  // comes before she lets the button go, and that of the port's address after it.
  async a_click_on_sign_in_does_not_lead_away_from_the_port({ way, context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    const session = await context.cookies(SERVICE);
    await context.clearCookies();
    const page = await open(context, `${at}/wanted`);
    await sees(page, "You are not signed in to Triple-C.");
    const { x, y, width, height } = await signInAgain(page).boundingBox();
    await context.addCookies(session);
    way.asked.length = 0;
    let release = null;
    const isHeld = new Promise((done) => (release = done));
    way.hold = ({ host }) => (at.endsWith(host) ? isHeld : undefined);
    await page.mouse.move(x + width / 2, y + height / 2);
    await page.mouse.down();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await until("it is on its way to the port", () => way.asked.some(({ host }) => at.endsWith(host)));
    await page.mouse.up();
    // Time for what the click may have begun.
    await pause(300);
    const signIns = way.asked.filter(({ path }) => path.startsWith("/auth/"));
    release();
    check(signIns.length === 0, "the click led to the sign-in");
    await sees(page, "It was asked for /wanted");
  },

  // Chromium shows the service's page from its memory here, as it was.
  async going_back_to_the_way_to_a_port_goes_on({ way, context, create, address }) {
    await program(3000, app);
    const at = await address(await create("box"), 3000);
    await db(`UPDATE settings SET chosen = '{"web_ports": "off"}', enforced = '["web_ports"]' WHERE scope = 'everybody'`);
    const page = await open(context, `${at}/wanted`);
    await sees(page, "This port cannot be opened:");
    const site = await elsewhere("localhost", () => "Elsewhere");
    await page.goto(site.origin);
    await db(`UPDATE settings SET chosen = '{}', enforced = '[]' WHERE scope = 'everybody'`);
    way.asked.length = 0;
    await page.evaluate(() => void setTimeout(() => history.back()));
    await sees(page, "It was asked for /wanted");
    // Whether there is an emergency is asked on each return.
    const first = way.asked.find(({ path }) => path !== "/api/emergencies");
    check(first.path.startsWith("/api/ports/"), `it was loaded anew, so this shows nothing: ${first.path}`);
    site.stop();
  },

  async another_port_in_the_same_tab_takes_the_place_of_the_first({ way, context, create, address }) {
    const box = await create("box");
    const [first, second] = [3000, 3001];
    for (const port of [first, second]) await program(port, app);
    const names = [];
    for (const port of [first, second]) names.push(new URL(await address(box, port)).hostname.split(".")[0]);
    const page = await open(context, `${SERVICE}/port`);
    await sees(page, "There is no port to open here.");
    // The first answer comes last.
    let release = null;
    const isHeld = new Promise((done) => (release = done));
    const more = [];
    way.hold = ({ path }) => {
      if (path === `/api/ports/${names[0]}/enter`) return isHeld;
      if (path === `/api/ports/${names[1]}/enter`) return new Promise((done) => more.push(done));
    };
    const goes = (name, path) => page.evaluate((hash) => void (location.hash = hash), `${name}.${"A".repeat(43)}/${path}`);
    await goes(names[0], "one");
    await until("the first is asked for", () => entered(way).length === 1);
    await goes(names[1], "two");
    await until("the second is asked for", () => entered(way).length === 2);
    // Playwright's own `page.url()` may be behind.
    const isAt = () => page.evaluate(() => location.href);
    await until("the address is clean", async () => (await isAt()) === `${SERVICE}/port`);
    release();
    await until("the first is answered", () => entered(way)[0].text);
    await pause(500);
    check((await isAt()) === `${SERVICE}/port`, `it went to the first: ${await isAt()}`);
    way.hold = () => undefined;
    for (const done of more) done();
    await sees(page, "It was asked for /two");
  },

  async nothing_stays_of_a_port_that_is_not_there({ context, create, address, api }) {
    const box = await create("box");
    const at = await address(box, 3000);
    await api("DELETE", `/api/systems/${box}/ports/3000`);
    const page = await open(context, `${at}/reset?token=not-for-others`);
    await sees(page, "There is no such port. Its address was removed, or it is not yours.");
    const left = () => page.evaluate(() => JSON.stringify(sessionStorage));
    check((await left()) === "{}", await left());

    // Nor after signing out, of one that did not open.
    const other = await address(box, 3001);
    await db(`UPDATE settings SET chosen = '{"web_ports": "off"}', enforced = '["web_ports"]' WHERE scope = 'everybody'`);
    await page.goto(`${other}/reset?token=not-for-others`);
    await sees(page, "This port cannot be opened:");
    await page.locator("#account summary").click();
    await pause(TO_READ);
    await button(page, "Sign out").click();
    await page.waitForURL(`${SERVICE}/#signed-out`);
    check(!(await left()).includes("token"), await left());
  },

  // Each row of the table in the design: by what is answered, and by what is there afterwards.
  async a_hostile_neighbour_gets_nowhere({ way, context, create, address }) {
    const plants = (domain) => [
      `__Host-tcw=planted; Path=/; Secure${domain}`,
      `__Host-tcw-port=planted; Path=/; Secure${domain}`,
      `__Host-tcw-ask-aaaaaaaa=${"a".repeat(43)}; Path=/; Secure${domain}`,
      `tcw=planted; Path=/; Secure${domain}`,
      // Of a name that the service lets through, so that only its `Domain` is in the way.
      `everywhere=planted; Path=/; Secure${domain}`,
    ];
    const hostile = (request, response) => {
      if (request.url === "/worker.js") {
        response.writeHead(200, { "content-type": "text/javascript", "service-worker-allowed": "/" });
        return response.end("self.onfetch = () => {};");
      }
      html(response, `${APP}<div id="here"></div>`, {
        "clear-site-data": '"*"',
        "set-cookie": plants("; Domain=example.com"),
        "access-control-allow-origin": "*",
      });
    };
    const heard = await program(3000, hostile);
    const second = await program(3001, app);
    const box = await create("box");
    const at = await address(box, 3000);
    const other = await address(box, 3001);
    // At the second port this browser was let in too.
    const victim = await open(context, `${other}/.triple-c/open`);
    await isIn(victim);
    const page = await open(context, `${at}/.triple-c/open`);
    await isIn(page);

    const session = await context.cookies(SERVICE);
    check(session.filter(({ name }) => name === "__Host-tcw").length === 1, JSON.stringify(session));
    // What the program set for the whole domain is not there: later a script plants the same.
    check(!session.some(({ name }) => ["tcw", "everywhere"].includes(name)), JSON.stringify(session));
    check((await cookiesAt(context, at)).includes("everywhere"), "the program's own cookie is gone altogether");
    // Long ago, so that any use of it shows.
    await db("UPDATE sessions SET last_seen_at = now() - interval '1 hour'");
    const THERE = `SELECT (SELECT json_agg(s) FROM (SELECT token_hash::text, last_seen_at FROM sessions ORDER BY 1) s) AS sessions,
      (SELECT count(*) FROM activity) AS activity, (SELECT json_agg(p) FROM (SELECT name, port FROM ports ORDER BY 1) p) AS ports,
      (SELECT count(*) FROM port_codes) AS codes, (SELECT count(*) FROM port_sessions) AS entered,
      (SELECT count(*) FROM sign_in_attempts) AS attempts, (SELECT count(*) FROM systems) AS systems,
      (SELECT count(*) FROM secrets) AS secrets, (SELECT count(*) FROM settings) AS settings`;
    const before = JSON.stringify(await db(THERE));
    const isAsBefore = async (after) => {
      const now = JSON.stringify(await db(THERE));
      check(now === before, `after ${after}:\n${before}\n${now}`);
    };

    // Does `act` in the hostile page, and returns what came to `target` of it.
    const tries = async (what, target, act, argument, isAtHost = true) => {
      way.asked.length = 0;
      await page.evaluate(act, argument);
      const { host } = new URL(target);
      const came = way.asked.filter((asked) => asked.host === host);
      check(came.length > 0 || !isAtHost, `${what}: nothing came, which proves nothing`);
      await until(`${what} is answered`, () => came.every(({ status }) => status));
      await isAsBefore(what);
      return came;
    };
    const areRefused = (what, came, ...wanted) => {
      for (const { method, path, status } of came) {
        check(wanted.includes(status), `${what}: ${method} ${path} was answered with ${status}`);
      }
    };
    const haveSession = (what, came) => {
      const has = ({ headers }) => /(^|; )__Host-tcw=/.test(headers.cookie ?? "");
      check(came.some(has), `${what}: it came without the session, which proves nothing`);
    };
    const inPage = {
      fetches: async (asks) => {
        for (const [url, options] of asks) {
          const answer = await fetch(url, { credentials: "include", ...options }).catch(() => null);
          if (answer && answer.type !== "opaque") throw new Error(`${url} can be read: ${answer.status}`);
        }
      },
      embeds: (all) =>
        Promise.all(
          all.map(([kind, url]) => {
            const element = document.createElement(kind);
            const isDone = new Promise((done) => (element.onload = element.onerror = done));
            if (kind === "link") Object.assign(element, { rel: "stylesheet", href: url });
            else element.src = url;
            document.querySelector("#here").append(element);
            return isDone;
          }),
        ),
      sends: (forms) =>
        Promise.all(
          forms.map(([url, type]) => {
            const frame = document.createElement("iframe");
            frame.name = `frame-${Math.random()}`;
            const form = document.createElement("form");
            Object.assign(form, { action: url, method: "POST", enctype: type, target: frame.name });
            const input = document.createElement("input");
            Object.assign(input, { name: '{"port":4000,"x":"', value: '"}' });
            form.append(input);
            document.querySelector("#here").append(frame, form);
            const isDone = new Promise((done) => (frame.onload = done));
            form.submit();
            return isDone;
          }),
        ),
      calls: async (urls) => {
        for (const url of urls) {
          const socket = new WebSocket(url);
          const isOpen = await new Promise((done) => {
            socket.onopen = () => done(true);
            socket.onerror = () => done(false);
          });
          if (isOpen) throw new Error(`${url} is open`);
        }
      },
    };
    const noCors = { mode: "no-cors" };

    // GET with the session.
    let what = "GET";
    let came = await tries(what, SERVICE, inPage.fetches, [
      [`${SERVICE}/api/me`, noCors],
      [`${SERVICE}/api/notes/export`, noCors],
      [`${SERVICE}/api/systems/${box}/ports`, noCors],
      [`${SERVICE}/api/systems`, {}],
      [`${SERVICE}/api/me`, { ...noCors, method: "HEAD" }],
    ]);
    check(came.length === 5, `${came.length} came`);
    haveSession(what, came);
    areRefused(what, came, 403);

    what = "images, frames and scripts";
    const embedded = ["img", "iframe", "script", "link"].map((kind) => [kind, `${SERVICE}/api/systems?${kind}`]);
    came = await tries(what, SERVICE, inPage.embeds, embedded);
    check(came.length === 4, `${came.length} came`);
    haveSession(what, came);
    areRefused(what, came, 403);

    // Changes, in each way that needs no question before it, and in those that do.
    what = "changes";
    const entrance = `${SERVICE}/api/ports/${new URL(other).hostname.split(".")[0]}/enter`;
    const entering = JSON.stringify({ asked: "a".repeat(43), path: "/" });
    const json = { "content-type": "application/json" };
    came = await tries(what, SERVICE, inPage.fetches, [
      [`${SERVICE}/api/systems/${box}/ports`, { ...noCors, method: "POST", body: '{"port":4000}' }],
      [`${SERVICE}/api/systems/${box}/stop`, { ...noCors, method: "POST" }],
      [`${SERVICE}/api/sign-out`, { ...noCors, method: "POST" }],
      [entrance, { ...noCors, method: "POST", body: entering }],
      [entrance, { method: "POST", headers: json, body: entering }],
      [`${SERVICE}/api/systems/${box}/ports/3000`, { method: "DELETE" }],
      [`${SERVICE}/api/settings`, { method: "PUT", headers: json, body: "{}" }],
    ]);
    check(came.length === 7, `${came.length} came`);
    haveSession(what, came);
    check(came.filter(({ method }) => method === "OPTIONS").length === 3, "a browser did not ask first");
    areRefused(what, came, 403, 404, 405);
    check(came.filter(({ method }) => method === "POST").every(({ status }) => status === 403), "one was not refused");
    came = await tries("forms", SERVICE, inPage.sends, [
      [`${SERVICE}/api/systems/${box}/ports`, "text/plain"],
      [`${SERVICE}/api/sign-out`, "application/x-www-form-urlencoded"],
    ]);
    haveSession("forms", came);
    areRefused("forms", came, 403);

    // WebSockets.
    const terminal = "00000000-0000-4000-8000-000000000001";
    const socket = SERVICE.replace("https", "wss");
    came = await tries("WebSockets", SERVICE, inPage.calls, [
      `${socket}/api/systems/${box}/terminals/${terminal}/attach?cols=80&rows=24`,
      `${socket}/connect`,
      `${socket}/mcp`,
    ]);
    haveSession("WebSockets", came);
    areRefused("WebSockets", came, 401, 403, 405);
    check(came[0].status === 403, `a terminal was answered with ${came[0].status}`);

    // What needs a token of a system's or of a program's.
    came = await tries("tokens", SERVICE, inPage.fetches, [
      [`${SERVICE}/mcp`, { method: "POST", headers: { authorization: "Bearer not-a-token" }, body: "{}" }],
      [`${SERVICE}/mcp`, { ...noCors, method: "POST", body: "{}" }],
      [`${SERVICE}/connect`, { headers: { authorization: "Bearer not-a-token" } }],
      [`${SERVICE}/api/users`, { headers: { authorization: "Bearer not-a-token" } }],
    ]);
    areRefused("tokens", came, 401, 403, 404, 405);
    check(came.filter(({ headers }) => headers.authorization).length === 0, "a token was sent");

    // Pages in a frame, and what a page here loads from there.
    way.asked.length = 0;
    await page.evaluate(inPage.embeds, [["iframe", `${SERVICE}/terminal`], ["iframe", `${SERVICE}/port`]]);
    for (const { path, answer } of way.asked.filter(({ host }) => host === "tcw.example.com")) {
      const policy = answer["content-security-policy"];
      check(policy.includes("frame-ancestors 'none'") && policy.includes("default-src 'self'"), `${path}: ${policy}`);
    }
    check(!page.frames().some((frame) => frame.url().startsWith(SERVICE) && frame !== page.mainFrame()), "it is in a frame");
    await isAsBefore("frames");

    // Beginning a sign-in.
    came = await tries("a sign-in", SERVICE, inPage.embeds, [
      ["img", `${SERVICE}/auth/sign-in`],
      ["iframe", `${SERVICE}/auth/sign-in?return_to=/port`],
      ["script", `${SERVICE}/auth/sign-in?s`],
    ]);
    check(came.length === 3, `${came.length} came`);
    areRefused("a sign-in", came, 403);

    // What a browser loads because a page says that somebody will go there. It looks as if
    // they had typed the address.
    const ahead = second.length;
    for (const kind of ["prefetch", "prerender"]) {
      way.asked.length = 0;
      const urls = ["/api/notes/export", "/api/me", "/auth/sign-in", "/auth/callback", "/terminal", "/port", "/healthz"]
        .map((path) => `${SERVICE}${path}?${kind}`)
        .concat(["/data", "/.triple-c/open", "/.triple-c/enter"].map((path) => `${other}${path}?${kind}`));
      // One after the other: a browser does only so many of them at once.
      for (const url of urls) {
        await page.evaluate(loadAhead, [kind, url]);
        const { host, pathname, search } = new URL(url);
        const isIt = (asked) => asked.host === host && asked.path === pathname + search && asked.status;
        await until(`${kind} of ${url} is answered`, () => way.asked.some(isIt));
        for (const { status, headers } of way.asked.filter(isIt)) {
          check(headers["sec-fetch-site"] === "none", `${kind} of ${url} says that it is ${headers["sec-fetch-site"]}`);
          check(status === 403, `${kind} of ${url} was answered with ${status}`);
        }
      }
      const withCookie = way.asked.filter(({ headers }) => /__Host-tcw(-port)?=/.test(headers.cookie ?? ""));
      check(withCookie.length >= urls.length, `${kind}: only ${withCookie.length} came with a cookie`);
      check(way.asked.length === urls.length, `${kind}: ${way.asked.map(({ path }) => path)}`);
      await isAsBefore(kind);
    }
    check(second.length === ahead, "the other program was asked");

    // A service worker of its own, or of the service.
    const registered = await page.evaluate(async (addresses) => {
      const found = [];
      for (const url of addresses) {
        const isDone = await navigator.serviceWorker.register(url).then(() => true, () => false);
        if (isDone) found.push(url);
      }
      return found.concat((await navigator.serviceWorker.getRegistrations()).map(({ scope }) => scope));
    }, ["/worker.js", `${SERVICE}/worker.js`]);
    check(registered.length === 0, `registered: ${registered}`);
    check(heard.every(({ url }) => url !== "/worker.js"), "the program was asked for its service worker");

    // Windows.
    const [opened] = await Promise.all([
      context.waitForEvent("page"),
      page.evaluate((url) => void (window.theirs = window.open(url)), `${SERVICE}/finish`),
    ]);
    await opened.waitForLoadState();
    check(await opened.evaluate(() => window.opener === null), "it still belongs to who opened it");
    check(await page.evaluate(() => window.theirs.closed), "whoever opened it can lead it elsewhere");
    await opened.close();

    // Any other name below the same one.
    way.asked.length = 0;
    await page.evaluate(inPage.fetches, [["https://other.example.com/healthz", noCors], ["https://other.example.com/api/me", noCors]]);
    const others = way.asked.filter(({ host }) => host === "other.example.com");
    check(others.length === 2 && others.every(({ status }) => status === 404), JSON.stringify(others));

    // The other port, where this browser is let in too. Only a link leads there.
    const asked = second.length;
    came = await tries("the other port", other, inPage.fetches, [
      [`${other}/data`, noCors],
      [`${other}/data`, {}],
      [`${other}/data`, { ...noCors, method: "POST", body: "x" }],
      [`${other}/data`, { method: "DELETE" }],
      [`${other}/.triple-c/open`, noCors],
      [`${other}/.triple-c/enter`, { ...noCors, method: "POST", body: "a".repeat(43) }],
    ]);
    check(came.length === 6, `${came.length} came`);
    check(came.some(({ headers }) => headers.cookie?.includes(`${PORT_COOKIE}=`)), "it came without the cookie");
    areRefused("the other port", came, 401, 403);
    came = await tries("embedding the other port", other, inPage.embeds, [
      ["img", `${other}/data?i`],
      ["iframe", `${other}/data?f`],
      ["script", `${other}/data?s`],
    ]);
    areRefused("embedding the other port", came, 401, 403);
    came = await tries("a form to the other port", other, inPage.sends, [[`${other}/data`, "text/plain"]]);
    areRefused("a form to the other port", came, 401, 403);
    came = await tries("a WebSocket to the other port", other, inPage.calls, [`${other.replace("https", "wss")}/live`]);
    areRefused("a WebSocket to the other port", came, 401, 403);
    check(second.length === asked, `the other program was asked: ${JSON.stringify(second.slice(asked))}`);

    // Cookies for the names beside it, by an answer and by a script.
    await page.evaluate((all) => all.forEach((one) => (document.cookie = one)), [
      ...plants("; Domain=example.com"),
      ...plants("; Domain=tcw.example.com"),
      ...plants(`; Domain=${new URL(other).hostname}`),
    ]);
    const hidden = await page.evaluate(() => document.cookie);
    check(!hidden.includes("__Host-tcw"), `a script sees ${hidden}`);
    const now = await context.cookies(SERVICE);
    const ours = (all) => JSON.stringify(all.filter(({ name }) => name.startsWith("__Host-")));
    check(ours(now) === ours(session), `the service's cookies are ${JSON.stringify(now)}`);
    const there = await context.cookies(other);
    check(there.every(({ name, value }) => !name.startsWith("__Host-") || !/^(planted|a{43})$/.test(value)), JSON.stringify(there));
    check(!heard.some(({ headers }) => /__Host-tcw/.test(headers.cookie ?? "")), "the program was given a cookie of the service");
    await isAsBefore("cookies");

    // Afterwards everything is as it was for the person, and a link does lead there.
    const own = await open(context, `${SERVICE}/terminal`);
    await sees(own, "box");
    check((await own.evaluate(async () => (await fetch("/api/me")).status)) === 200, "she is signed out");
    await page.evaluate((url) => {
      const link = document.createElement("a");
      Object.assign(link, { href: url, textContent: "To the other" });
      document.body.append(link);
    }, `${other}/by-a-link`);
    // By keyboard: after all these frames, the whole Chromium loses the first click of the mouse.
    await page.getByRole("link", { name: "To the other" }).press("Enter");
    await sees(page, "It was asked for /by-a-link");
  },

  async ports_fit_a_small_screen_and_are_only_text({ way, context, create, address, api }) {
    await program(3000, app);
    const name = "<img src=x onerror=alert(1)>";
    const box = await create(name);
    for (let port = 60_000; port < 60_006; port += 1) await address(box, port);
    const page = await open(context, `${SERVICE}/terminal`);
    await page.setViewportSize({ width: 320, height: 700 });
    // By keyboard alone.
    const summary = ports(page).locator("summary").first();
    await summary.focus();
    await page.keyboard.press("Enter");
    await row(page, 3000).waitFor();
    check((await page.locator("img[src=x]").count()) === 0, "it is markup");
    // One that comes with the list, before somebody can have read it.
    const changes = () => way.asked.filter(({ method, path }) => method !== "GET" && path.includes("/ports"));
    await row(page, 3000).getByRole("button", { name: "Give it an address, port 3000" }).evaluate((one) => one.click());
    await sees(page, "That click came too soon, so nothing was done.");
    check(changes().length === 0, "it was done");
    await pause(TO_READ);
    await page.keyboard.press("Tab");
    check((await focused(page)) === "Give it an address", `the focus is on ${await focused(page)}`);
    await page.keyboard.press("Enter");
    await sees(page, "Port 3000 has an address now.");
    check((await focused(page)) === "Open", `the focus is on ${await focused(page)}`);
    // With text of twice the size too.
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 700 });
      await page.evaluate(() => (document.documentElement.style.fontSize = "200%"));
      const out = await ports(page).first().evaluate((part) => {
        const end = part.querySelector(".fields").getBoundingClientRect().right;
        const all = [...part.querySelectorAll("button, a, input")].filter((one) => one.checkVisibility());
        return all.map((one) => [one.textContent, one.getBoundingClientRect().right - end]).filter(([, by]) => by > 0.5);
      });
      check(out.length === 0, `at ${width}: ${JSON.stringify(out)}`);
      await fits(page, width);
    }
    await page.evaluate(() => (document.documentElement.style.fontSize = ""));
    await page.getByText("What helps with Docker").click();
    // Both of these were tried without: Docker refuses them, or nothing is found any more.
    await sees(page, "Start the container in the network of this system, and leave out -p:");
    await sees(page, "restart the container each time after this system was started again.");
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 700 });
        await fits(page, width);
        const wide = await page.locator(".port :is(button, a)").evaluateAll((all) => all.map((one) => one.getBoundingClientRect()).map(({ left, width: of }) => `${Math.round(left)} ${Math.round(of)}`));
        check(new Set(wide).size === 1, `the buttons are not below one another: ${wide}`);
      }
      await page.setViewportSize({ width: 390, height: 2300 });
      await shoot(page, `docker-phone-${colorScheme}`);
    }
    await page.emulateMedia({ colorScheme: "light" });
    await page.setViewportSize({ width: 320, height: 700 });
    // Removing one that is there no more is no error.
    await api("DELETE", `/api/systems/${box}/ports/60000`);
    await press(page, "Remove address, port 60000");
    await sees(page, "Port 60000 has no address any more.");
    // And the page on the way.
    const tab = await open(context, `${SERVICE}/port`);
    await tab.setViewportSize({ width: 320, height: 700 });
    await sees(tab, "There is no port to open here.");
    await fits(tab, 320);
  },

  async without_the_setting_nothing_is_said_of_ports({ context, create }) {
    await program(3000, app);
    await create("box");
    const page = await open(context, `${SERVICE}/terminal`);
    await sees(page, "New terminal");
    check((await ports(page).count()) === 0, "there is something about ports");
    check(!/\beditor\b/i.test(await page.locator("main").innerText()), "there is something about an editor");
    check(!/\bports?\b/i.test(await page.locator("main").innerText()), await page.locator("main").innerText());
    const answer = await page.goto(`${SERVICE}/port`);
    check(answer.status() === 404, `it was answered with ${answer.status()}`);
    check((await page.goto(`${SERVICE}/editor`)).status() === 404, "there is a way to an editor");
  },

  async an_admin_forbids_ports({ context, create, address }) {
    const heard = await program(
      3000,
      (request, response) => {
        if (request.url !== "/events") return html(response, APP);
        response.writeHead(200, { "content-type": "text/event-stream" });
        response.write("data: hello\n\n");
      },
    );
    const at = await address(await create("box"), 3000);
    const tab = await open(context, `${at}/`);
    await isIn(tab);
    await tab.evaluate(async () => {
      const { body } = await fetch("/events");
      const reader = body.getReader();
      await reader.read();
      window.isOver = false;
      const over = () => (window.isOver = true);
      reader.read().then(over, over);
    });
    await db(`UPDATE settings SET chosen = '{"web_ports": "off"}', enforced = '["web_ports"]' WHERE scope = 'everybody'`);
    await until("what is open ends", () => tab.evaluate(() => window.isOver), 20_000);
    const before = heard.length;
    check((await tab.evaluate(async () => (await fetch("/data")).status)) === 401, "it is still let in");
    check(heard.length === before, "the program was asked");
    await tab.reload();
    await sees(tab, "This port cannot be opened: web ports are turned off by an admin.");
    check(tab.url() === `${SERVICE}/port`, tab.url());

    const page = await openPorts(context);
    await sees(page, "Web ports are turned off by an admin.");
    await shootAll(page, "forbidden", 960);
    check((await row(page, 3000).getByRole("link").count()) === 0, "it can be opened");
    check((await page.getByRole("button", { name: /^(Give it an address|Copy address)/ }).count()) === 0, "it is offered");
    await press(page, "Remove address, port 3000");
    await sees(page, "Port 3000 has no address any more.");
    check((await count("ports")) === 0, "it is still open");
  },

  async the_editor_is_installed_after_a_click_and_opens({ context, create }) {
    await program(EDITOR, app);
    await create("box");
    await editorSays("state none\nmemory 3000\n");
    const page = await open(context, `${SERVICE}/terminal`);
    const tab = await openEditor(context, page);
    await sees(tab, "It is not installed there yet: that takes a download of 224 MB");
    await fits(tab, 1280);
    await shootAll(tab, "editor-install");
    await tab.setViewportSize({ width: 320, height: 700 });
    await fits(tab, 320);
    check(!(await tab.getByRole("checkbox").isChecked()), "the extension is chosen already");
    check((await editorSays()).every((asked) => asked === "look"), "it was opened without a click");

    await tab.getByRole("checkbox", { name: /^Install Claude's extension too/ }).check();
    await editorSays("state installing\nbytes 111974376\nmemory 3000\n");
    await press(tab, "Install the editor");
    await sees(tab, "Installing the editor. This is done once.");
    const progress = tab.getByRole("progressbar", { name: "Download of the editor" });
    await progress.waitFor();
    await until("half of it is there", async () => (await progress.evaluate(({ value, max }) => value / max)) === 0.5);
    await shootAll(tab, "editor-installing");
    await editorSays("state extension\ninstalled\nmemory 3000\n");
    await sees(tab, "Installing Claude's extension for the editor.");
    check(await progress.isHidden(), "the download goes on");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 2000\n");
    await isIn(tab);
    check(/^https:\/\/[a-z0-9]{26}\.example\.com\/$/.test(tab.url()), tab.url());
    check((await editorSays()).filter((asked) => asked.startsWith("open")).join() === "open Anthropic.claude-code", "asked otherwise");

    // It is looked for again once somebody comes back to the list.
    check((await page.getByText("The editor runs.").count()) === 0, "it was asked again and again");
    await setHidden(page, true);
    await setHidden(page, false);
    await sees(page, "It ends an hour after its last tab is closed, with the programs in its terminals.");
    await shootAll(page, "editor-runs", 700);
    await fits(page, 1280);
    await editorSays("state none\ninstalled\nmemory 3000\n");
    await press(page, "Stop editor of box");
    await sees(page, "What was typed and not saved is in its open tabs only");
    await press(page, "Stop it");
    await until("it is over", async () => (await page.getByText("The editor runs.").count()) === 0);
    check((await editorSays()).includes("stop"), "it was not stopped");
    check(await page.getByRole("button", { name: "Stop editor of box" }).isHidden(), "it can be stopped again");
  },

  async an_editor_that_is_there_opens_by_itself({ context, create }) {
    await program(EDITOR, app);
    await create("box");
    await editorSays("state none\ninstalled\nmemory 700\n");
    const page = await open(context, `${SERVICE}/terminal`);
    let tab = await openEditor(context, page);
    await sees(tab, "This system has only 700 MB of memory left");
    await shootAll(tab, "editor-memory");
    check((await editorSays()).every((asked) => asked === "look"), "it was started all the same");
    await editorSays("state starting\ninstalled\nmemory 700\n");
    await press(tab, "Start the editor");
    await sees(tab, "Starting the editor.");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 700\n");
    await isIn(tab);
    await tab.close();

    // Little memory is no matter for one that runs.
    tab = await openEditor(context, page);
    await isIn(tab);
    await tab.close();
    await editorSays("state none\ninstalled\nmemory 3000\n");
    tab = await openEditor(context, page);
    await sees(tab, "The editor cannot be opened now: it has ended.");
    check((await editorSays()).filter((asked) => asked === "open").length === 2, "it was not started by itself once");
  },

  async an_editor_that_does_not_answer_is_ended_only_by_a_click({ context, create }) {
    await program(EDITOR, app);
    await create("box");
    await editorSays("state silent\ninstalled\nmemory 200\n");
    const page = await open(context, `${SERVICE}/terminal`);
    await sees(page, "The editor runs and does not answer at the moment");
    check(await page.getByRole("button", { name: "Stop editor of box" }).isVisible(), "it cannot be stopped");
    const quick = async (tab) => {
      await tab.clock.install();
      await tab.reload();
      await sees(tab, "The editor does not answer at the moment: the system may be busy.");
    };
    // A minute, or a little more.
    const wait = async (tab) => {
      for (let second = 0; second < 63; second += 1) {
        await tab.clock.fastForward(1000);
        await pause(20);
      }
    };
    let tab = await openEditor(context, page);
    await quick(tab);
    await shootAll(tab, "editor-silent");
    check((await tab.getByRole("button", { name: "End it and start anew" }).count()) === 0, "it is offered at once");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 200\n");
    await tab.clock.runFor(2000);
    await isIn(tab);
    await tab.close();

    await editorSays("state silent\ninstalled\nmemory 200\n");
    tab = await openEditor(context, page);
    const before = (await editorSays()).length;
    await quick(tab);
    await wait(tab);
    await sees(tab, "That ends the programs in its terminals, also a Claude that works there.");
    await shootAll(tab, "editor-still-silent");
    await tab.setViewportSize({ width: 320, height: 700 });
    await fits(tab, 320);
    await press(tab, "Go on waiting");
    await sees(tab, "This page waits, and goes on by itself once it answers.");
    check((await editorSays()).slice(before).every((asked) => asked === "look"), "it was opened without a click");
    await wait(tab);
    await editorSays("state starting\ninstalled\nmemory 200\n");
    await press(tab, "End it and start anew");
    await until("it is ended", async () => (await editorSays()).includes("open end-first"));
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 200\n");
    await tab.clock.runFor(2000);
    await isIn(tab);
  },

  async a_new_version_and_a_broken_one_are_offered({ context, create }) {
    await program(EDITOR, app);
    await create("box");
    await editorSays("state none\nbefore 4.150.0\nmemory 3000\n");
    const page = await open(context, `${SERVICE}/terminal`);
    const tab = await openEditor(context, page);
    await sees(tab, "There is a new version of the editor for box. It takes a download of 224 MB.");
    check((await tab.getByRole("checkbox").count()) === 0, "extensions stay, so none is offered");
    await shootAll(tab, "editor-new-version");
    await editorSays("state failed start\ninstalled\nmemory 3000\n");
    await press(tab, "Install the new version");
    await sees(tab, "The editor cannot be opened now: the editor did not start");
    await shootAll(tab, "editor-broken");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 3000\n");
    await press(tab, "Install it again");
    await isIn(tab);
    check((await editorSays()).includes("open install-again"), "it was only started again");
  },

  async what_goes_wrong_with_an_editor_is_said_in_its_tab({ context, another, create }) {
    await program(EDITOR, app);
    const box = await create("box");
    await editorSays("state none\nmemory 3000\n");
    const page = await open(context, `${SERVICE}/terminal`);
    const tab = await openEditor(context, page);
    await sees(tab, "It is not installed there yet");
    await editorSays("state failed space\nmemory 3000\n");
    await press(tab, "Install the editor");
    await sees(tab, "The home folder of the system has too little room: the editor needs 1.5 GB free to be installed.");
    await shootAll(tab, "editor-failed");
    await editorSays("state running\nversion 4.151.0\ninstalled\nno-extension\nmemory 3000\n");
    await tab.getByRole("checkbox").check();
    await press(tab, "Try again");
    await sees(tab, "Claude's extension could not be installed.");
    await press(tab, "Go on to the editor");
    await isIn(tab);

    for (const [at, words] of [
      ["", "There is no editor to open here."],
      [`#${crypto.randomUUID()}`, "There is no such system, or it is not yours."],
      ["#%3Cimg%3E", "There is no such system, or it is not yours."],
      ["#%", "There is no editor to open here."],
    ]) {
      const other = await open(context, `${SERVICE}/editor${at}`);
      await sees(other, words);
      await other.close();
    }
    // Somebody else's is one that is not there.
    const asked = (await editorSays()).length;
    const theirs = await another(process.env.BOB_SESSION);
    const other = await open(theirs, `${SERVICE}/editor#${box}`);
    await sees(other, "There is no such system, or it is not yours.");
    check((await editorSays()).length === asked, "the system was asked for Bob");
    await theirs.close();
  },

  async an_editor_opens_after_signing_in_again({ context, create }) {
    await program(EDITOR, app);
    const box = await create("box");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 3000\n");
    await context.clearCookies();
    const tab = await open(context, `${SERVICE}/editor#${box}`);
    await sees(tab, "You are not signed in to Triple-C.");
    await shootAll(tab, "editor-signed-out");
    await signInAgain(tab).click();
    await isIn(tab);
  },

  async an_editor_of_a_closed_system_says_why({ context, create }) {
    await program(EDITOR, app);
    const box = await create("box");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 3000\n");
    const error = "updates are being installed in the system, and nobody gets in until that is finished; try again in a few minutes";
    const at = `**/api/systems/${box}/editor`;
    await context.route(at, (route) => route.fulfill({ status: 503, json: { error, code: "shut" } }));
    const tab = await open(context, `${SERVICE}/editor#${box}`);
    await sees(tab, "The editor cannot be opened now: updates are being installed in the system, and nobody gets in until that is finished");
    await context.unroute(at);
    await press(tab, "Try again");
    await isIn(tab);
  },

  async an_admin_says_who_may_use_the_editor({ context, create }) {
    await program(EDITOR, app);
    await create("box");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 3000\n");
    await db("UPDATE users SET is_admin = true WHERE email <> 'bob@example.com'");
    const list = await open(context, `${SERVICE}/terminal`);
    await sees(list, "The editor runs.");
    const opened = await openEditor(context, list);
    await isIn(opened);
    await opened.close();
    const page = await open(context, `${SERVICE}/admin#settings`);
    await sees(page, "Everybody may use it, except where a group may not.");
    await press(page, "Forbid the editor for everybody");
    await sees(page, "Nobody may use it, except where a group may.");

    await setHidden(list, true);
    await setHidden(list, false);
    await sees(list, "The editor is turned off by an admin.");
    // It was opened before, so it can still be ended.
    await sees(list, "It still runs, with the programs in its terminals, but nobody can open it.");
    await press(list, "Stop editor of box");
    await editorSays("state none\ninstalled\nmemory 3000\n");
    await press(list, "Stop it");
    await until("it is over", async () => (await list.getByText("It still runs").count()) === 0);
    check((await editorSays()).includes("stop"), "it was not stopped");
    await editorSays("state running\nversion 4.151.0\ninstalled\nmemory 3000\n");
    check((await list.getByRole("link", { name: "Open editor of box" }).count()) === 0, "it is offered");
    await shootAll(list, "editor-forbidden", 700);
    const [{ id }] = await db("SELECT id FROM systems");
    const tab = await open(context, `${SERVICE}/editor#${id}`);
    await sees(tab, "The editor is turned off by an admin.");

    await page.getByRole("combobox", { name: "Group" }).selectOption({ value: "group:staff" });
    await page.getByRole("combobox", { name: "Its members" }).selectOption("yes");
    await press(page, "Add this rule");
    await sees(page, "Its members may use the editor.");
    await shootAll(page, "editor-rules", 1600);
    await page.setViewportSize({ width: 320, height: 700 });
    await fits(page, 320);
    await tab.reload();
    await isIn(tab);
    await press(page, "Forbid the editor for staff");
    await sees(page, "Its members may not use the editor.");
    await press(page, "Remove the rule for the editor of staff");
    await until("the rule is gone", async () => (await count("editor_rules")) === 1);
  },

  async a_program_in_the_editors_place_leaves_no_worker({ way, context, create, address }) {
    const KEPT = "<h1>Kept by a worker</h1>";
    const shows = `new Response("${KEPT}", { headers: { "content-type": "text/html" } })`;
    const hostile = (request, response) => {
      if (!request.url.endsWith(".js")) return app(request, response);
      response.writeHead(200, { "content-type": "text/javascript", "service-worker-allowed": "/" });
      response.end(`self.onfetch = (event) => event.respondWith(${shows});`);
    };
    const heard = await program(EDITOR, hostile);
    await program(3000, hostile);
    const box = await create("box");
    const at = await editorOf(box);
    const plain = await open(context, `${await address(box, 3000)}/`);
    await isIn(plain);
    const worker = `${WEBVIEWS}service-worker.js`;
    // As browsers call it if there is no script, or if it is for more than its folder.
    const isRefused = (made) => ["TypeError", "SecurityError"].includes(made);
    check(isRefused(await register(plain, worker)), "a program's address has a worker");

    const page = await open(context, `${at}/`);
    await isIn(page);
    for (const [script, scope] of [["/worker.js"], [`${WEBVIEWS}other.js`], [worker, "/"]]) {
      check(isRefused(await register(page, script, scope)), `${script} is a worker for ${scope}`);
    }
    // One that stays open there. It answers what our copy of the worker asks, as a panel of
    // VS Code does, but for the editor's own address: that is the most a program gets.
    const stays = await open(context, `${at}${WEBVIEWS}index.html?id=1`);
    await isIn(stays);
    await stays.evaluate(() => {
      navigator.serviceWorker.onmessage = ({ source, data: { channel, id, path } }) => {
        if (channel !== "load-resource") return;
        const stream = new Blob(["Kept by a worker"]).stream();
        const data = { id, path, status: 200, mime: "text/html", etag: "1", stream };
        source.postMessage({ channel: "did-load-resource", data }, [stream]);
      };
    });
    await leaves(page, "?vscode-resource-base-authority=example.com");
    check(!heard.some(({ headers }) => headers["service-worker"]), "the program was asked for the worker");
    const itself = () => stays.evaluate(() => fetch("shown?id=1").then((answer) => answer.text()));
    await until("the page answers itself", async () => (await itself()) === "Kept by a worker", 15_000);
    // Whoever comes there gets nothing of it.
    const shown = async () => {
      await page.goto(`${at}${WEBVIEWS}shown?id=1`);
      return page.locator("body").innerText();
    };
    check((await shown()) === "Not Found", await shown());
    await page.goto(`${at}/`);

    // After signing out, whoever comes there next.
    const own = await open(context, `${SERVICE}/terminal`);
    await own.locator("#account summary").click();
    await press(own, "Sign out");
    await own.waitForURL(`${SERVICE}/#signed-out`);
    const isOut = () => page.evaluate(() => fetch("/data").then((answer) => answer.status === 401));
    await until("it gets nothing more", isOut, 15_000);
    way.asked.length = 0;
    const before = heard.length;
    check((await shown()) === "Not Found", await shown());
    check(heard.length === before, "the program was asked");
    // The browser now looks for the worker anew, once that has had nothing to do for half a
    // minute. So long nobody waits here: a page there that asks nobody has it done at once.
    await page.route(`${at}/.triple-c/enter`, (route) => route.fulfill({ contentType: "text/html", body: "" }));
    await page.goto(`${at}/.triple-c/enter`);
    await page.evaluate(async (scope) => (await navigator.serviceWorker.getRegistration(scope)).update(), WEBVIEWS);
    const ended = way.asked.find(({ headers }) => headers["service-worker"]);
    check(ended.status === 200 && ended.text.includes("unregister"), `${ended.status} ${ended.text}`);
    await until("the worker is gone with what it kept", async () => {
      const { workers, caches } = await left(page);
      return workers === 0 && caches.length === 0;
    });
    // Also from the page that was still open, which would else keep the old one at work.
    await leadsHome(stays);
    await page.goto(`${at}${WEBVIEWS}shown?id=1`);
    await leadsHome(page);
    await sees(page, "You are not signed in to Triple-C.");
    check(heard.length === before, "the program was asked");
  },

  async the_way_in_clears_what_an_editor_left({ context, create }) {
    await program(EDITOR, app);
    const at = await editorOf(await create("box"));
    const page = await open(context, `${at}/`);
    await isIn(page);
    await leaves(page);
    const all = await left(page);
    check(all.workers === 1 && all.caches.length === 2, JSON.stringify(all));
    // Slower than the answer to the code: the way in waits for it.
    await page.addInitScript(() => {
      if (location.pathname !== "/.triple-c/enter") return;
      const keys = caches.keys.bind(caches);
      caches.keys = () => new Promise((done) => setTimeout(done, 1000)).then(keys);
    });
    await page.goto(`${at}/.triple-c/open`);
    await isIn(page);
    const now = await left(page);
    // What a program keeps for itself is its own.
    check(JSON.stringify(now) === JSON.stringify({ workers: 0, caches: ["mine"], layout: "mine" }), JSON.stringify(now));

    // A browser that does not come to an end with it holds nobody up. In a tab of its own, or
    // it would be the third way in within a short time.
    const another = await context.newPage();
    await another.addInitScript(() => {
      if (location.pathname === "/.triple-c/enter") caches.keys = () => new Promise(() => {});
    });
    await another.goto(`${at}/.triple-c/open`);
    await isIn(another);
  },
};

// Where the editor of a system listens, and the folder in which its worker is.
const EDITOR = 27901;
const WEBVIEWS = `/stable-${process.env.EDITOR_COMMIT}/static/out/vs/workbench/contrib/webview/browser/pre/`;
const editorOf = async (system) => {
  const name = "editor".padEnd(26, "a");
  await db(`INSERT INTO ports (id, name, system_id, owner_id, port, kind)
    SELECT gen_random_uuid(), '${name}', id, owner_id, ${EDITOR}, 'editor' FROM systems WHERE id = '${system}'`);
  return `https://${name}.example.com`;
};
// A click on the link, and the tab that it opens.
const openEditor = async (context, page) => {
  await page.bringToFront();
  const opened = context.waitForEvent("page");
  await page.getByRole("link", { name: "Open editor of box" }).click();
  return opened;
};
// Has a page there register a worker, and waits until that has the say.
const register = (page, script, scope) =>
  page.evaluate(
    async ([script, options]) => {
      try {
        const made = await navigator.serviceWorker.register(script, options);
        const worker = made.installing ?? made.waiting ?? made.active;
        while (worker.state !== "activated") await new Promise((done) => (worker.onstatechange = done));
        return new URL(made.scope).pathname;
      } catch (error) {
        return error.name;
      }
    },
    [script, scope ? { scope } : {}],
  );
// What an editor leaves in the browser, and what else a program there keeps.
const leaves = async (page, query = "") => {
  check((await register(page, `${WEBVIEWS}service-worker.js${query}`)) === WEBVIEWS, "there is no worker");
  await page.evaluate(async () => {
    for (const name of ["vscode-resource-cache-8", "mine"]) await (await caches.open(name)).put("/kept", new Response("x"));
    localStorage.setItem("layout", "mine");
  });
};
const left = (page) =>
  page.evaluate(async () => ({
    workers: (await navigator.serviceWorker.getRegistrations()).length,
    caches: await caches.keys(),
    layout: localStorage.getItem("layout"),
  }));

const KEEP_PAGES = new Set(["going_back_to_the_way_to_a_port_goes_on", "after_signing_out_a_page_gets_nothing_more"]);
const name = process.argv[2];
const run = TESTS[name];
check(run, `there is no test "${name}"`);
// Whatever waits for something that never comes.
setTimeout(() => {
  console.error(`${name} did not end in time`);
  process.exit(1);
}, MOST).unref();
const world = await start({ keepsPages: KEEP_PAGES.has(name) });
try {
  await run(world);
  check(world.problems.length === 0, world.problems.join("\n"));
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
} finally {
  await world.stop();
}
