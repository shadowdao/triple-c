// What a person does with the page, and what has to come of it. One of these is
// done for each start, with a service of its own: see
// ../../server/tests/browser.rs.

import { button, check, dialog, focused, pause, sees, setHidden, start, state, until } from "./browser.mjs";

const MOST = 60_000;

const settingsOf = (id) => `#system=${id}`;
const nameField = (page) => page.getByLabel("Name", { exact: true });
const script = (page) => page.getByLabel("Set-up script (optional)");
const isAt = (page, title) => until(`the title is "${title}"`, async () => (await page.locator("#title").textContent()) === title);
const isIn = (page, wanted) => until(`the state is "${wanted}"`, async () => (await state(page)) === wanted);
const hasFocus = (page, ...wanted) =>
  until(`the focus is on "${wanted.join('" or "')}"`, async () => wanted.includes(await focused(page)));
// How often something was asked.
const count = (way, method, path) => way.asked.filter((asked) => asked.method === method && asked.path === path).length;

const TESTS = {
  async a_system_from_its_creation_to_its_end({ open, way }) {
    const page = await open();
    await page.getByRole("link", { name: "Create your first system" }).click();
    await nameField(page).fill("box");
    // The size cannot be changed later, so only the button creates it.
    await page.keyboard.press("Enter");
    await pause(200);
    check(count(way, "POST", "/api/systems") === 0, "Enter in the name created the system");
    await button(page, "Create system").click();
    await isAt(page, "Systems");
    await hasFocus(page, "title");
    await isIn(page, "Being created");
    await page.getByRole("link", { name: "Settings of box" }).click();
    await isAt(page, "box");
    await sees(page, "Possible once it is created.");
    check(!(await button(page, "Delete this system").isVisible()), "it can be deleted while it is created");
    await isIn(page, "Running");
    await button(page, "Delete this system").waitFor();
    await page.goBack();
    await isAt(page, "Systems");

    await button(page, "Stop").click();
    await hasFocus(page, "Cancel");
    await button(dialog(page), "Stop it").click();
    await isIn(page, "Stopped");
    await dialog(page).waitFor({ state: "detached" });
    // The button is gone, and the focus on what is beside it at that moment.
    await hasFocus(page, "Settings", "Start");
    await button(page, "Start").focus();
    await page.keyboard.press("Enter");
    await isIn(page, "Running");
    await hasFocus(page, "Settings", "Stop");

    await page.getByRole("link", { name: "Settings of box" }).click();
    await button(page, "Delete this system").click();
    await dialog(page).getByRole("textbox").fill("box");
    await page.keyboard.press("Enter");
    await isAt(page, "Systems");
    await hasFocus(page, "title");
    await sees(page, "You have no systems yet");
  },

  async a_deletion_needs_the_name_and_is_sent_once({ open, way, create, api }) {
    const id = await create("box");
    const path = `/api/systems/${id}`;
    const page = await open(settingsOf(id));
    await button(page, "Delete this system").click();
    await dialog(page).getByRole("textbox").fill("bo");
    await button(dialog(page), "Delete for good").click();
    await sees(page, "That is not its name.");
    await hasFocus(page, "INPUT");
    check(count(way, "DELETE", path) === 0, "a wrong name was sent");

    way.meddle = ({ method }) => (method === "DELETE" ? 1500 : undefined);
    await dialog(page).getByRole("textbox").fill("box");
    // Both clicks before the page can do anything else.
    await dialog(page).evaluate((shown) => {
      const submit = shown.querySelector(".danger");
      submit.click();
      submit.click();
    });
    await until("it is sent", () => count(way, "DELETE", path) > 0);
    // It cannot be taken back, so nothing may look as if it were.
    await button(dialog(page), "Cancel").click({ force: true });
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    check(await dialog(page).isVisible(), "the question went away while the deletion was sent");

    // Somebody who has gone on is left where they are.
    await page.evaluate(() => (location.hash = "#new"));
    await nameField(page).fill("next");
    await until("it is gone", async () => (await api("GET", "/api/systems")).length === 0);
    await pause(300);
    check((await nameField(page).inputValue()) === "next", "the answer took away what was typed");
    check(count(way, "DELETE", path) === 1, "it was sent twice");
  },

  async a_session_that_ends_takes_nothing_that_was_typed({ open, way, create, api, context }) {
    const id = await create("box");
    const list = await open("", true);
    await isIn(list, "Running");
    const settings = await open(settingsOf(id));
    const form = await open("#new");
    await nameField(form).fill("next");
    await script(form).fill("make");
    await button(settings, "Delete this system").click();
    await dialog(settings).getByRole("textbox").fill("box");
    await api("POST", "/api/sign-out");

    // It is said where the user is.
    await button(dialog(settings), "Delete for good").click();
    const inDialog = dialog(settings).getByRole("link", { name: "Sign in in a new tab" });
    await inDialog.waitFor();
    check((await inDialog.getAttribute("target")) === "_blank", "signing in leaves the page");
    await button(form, "Create system").click();
    const signIn = form.locator(".end").getByRole("link", { name: "Sign in in a new tab" });
    await signIn.waitFor();
    const [tab] = await Promise.all([context.waitForEvent("page"), signIn.click()]);
    await tab.close();
    const notice = form.locator("#sign-in");
    const [other] = await Promise.all([context.waitForEvent("page"), notice.click()]);
    await other.close();

    // The list finds out by itself. From then on nothing is asked, until
    // somebody comes back.
    await list.clock.runFor(40_000);
    await list.locator("#sign-in").waitFor();
    const before = way.asked.length;
    for (let at = 0; at < 5; at += 1) {
      await list.clock.runFor(40_000);
      await pause(100);
    }
    check(way.asked.length === before, `asked after the end: ${JSON.stringify(way.asked.slice(before))}`);

    way.session = process.env.NEXT_SESSION;
    check((await nameField(form).inputValue()) === "next", "the name is gone");
    await button(form, "Create system").click();
    await isAt(form, "Systems");
    const systems = await api("GET", "/api/systems");
    check(systems.some(({ name }) => name === "next"), "it was not created");
    await button(dialog(settings), "Cancel").click();
    await setHidden(settings, false);
    await until("the page goes on", async () => !(await settings.locator("#sign-in").isVisible()));
    await setHidden(list, false);
    await sees(list, "next");
    check(!(await list.locator("#sign-in").isVisible()), "the list still says that nobody is signed in");
  },

  async the_page_asks_no_more_than_it_has_to({ open, way, create, api }) {
    const id = await create("box");
    const path = `/api/systems/${id}`;
    // These do not count as use of the session, and nothing else may be asked
    // by itself: it would never end while the page is open.
    const allowed = ["/api/me", "/api/systems", path, `${path}/setup`, `${path}/terminals`];
    // Lets a minute pass, and says what was asked in it.
    const minute = async (page) => {
      const from = way.asked.length;
      for (let at = 0; at < 60; at += 1) {
        await page.clock.runFor(1000);
        await pause(15);
      }
      const asked = way.asked.slice(from);
      const others = asked.filter((one) => one.method !== "GET" || !allowed.includes(one.path));
      check(others.length === 0, `asked by itself: ${JSON.stringify(others)}`);
      return asked.length;
    };
    const between = (value, least, most, what) =>
      check(value >= least && value <= most, `${what}: ${value} questions in a minute`);

    const list = await open("", true);
    await isIn(list, "Running");
    await until("the terminals are there", () => button(list, "New terminal").isVisible());
    between(await minute(list), 1, 3, "a quiet list");
    await setHidden(list, true);
    between(await minute(list), 0, 0, "a hidden list");
    await list.close();

    const page = await open(settingsOf(id), true);
    await script(page).waitFor();
    between(await minute(page), 1, 3, "quiet settings");
    // Something is under way for long. One question for each look.
    way.meddle = (asked) =>
      asked.path === path ? (body) => JSON.stringify({ ...JSON.parse(body), state: "stopping", step: "x" }) : undefined;
    await setHidden(page, false);
    await isIn(page, "Stopping");
    between(await minute(page), 12, 30, "settings with something under way");

    // While the service is away: less and less, and it is said once.
    await page.evaluate(() => {
      globalThis.said = 0;
      new MutationObserver(() => (globalThis.said += 1)).observe(document.getElementById("status"), { childList: true });
    });
    way.meddle = (asked) => (asked.path === path ? { status: 503, body: { error: "away" } } : undefined);
    between(await minute(page), 3, 9, "a service that is away");
    check((await page.evaluate(() => globalThis.said)) === 1, "it was said more than once");
    way.meddle = () => undefined;
    await setHidden(page, false);
    await until("the notice is gone", async () => (await page.locator("#status").textContent()) === "");
    await page.close();

    // A look that never ends holds up neither a change nor the next look.
    const stuck = await open();
    await isIn(stuck, "Running");
    let hung = 0;
    way.meddle = (asked) => (asked.path === "/api/systems" && asked.method === "GET" && ++hung === 1 ? "hang" : undefined);
    await setHidden(stuck, false);
    await until("a look hangs", () => hung === 1);
    await button(stuck, "Stop").click();
    await button(dialog(stuck), "Stop it").click();
    await dialog(stuck).waitFor({ state: "detached", timeout: 5000 });
    await until("the list goes on", async () => (await state(stuck)) === "Stopped", 20_000);
    way.meddle = () => undefined;
    await stuck.close();

    // One that another tab has deleted is not asked for again.
    const gone = await open(settingsOf(id), true);
    await isIn(gone, "Stopped");
    await api("DELETE", path, { name: "box" });
    await until("it is deleted", async () => (await api("GET", "/api/systems")).length === 0);
    await setHidden(gone, false);
    await isAt(gone, "This system is gone");
    check((await gone.locator("#status").textContent()) === "", "it still says something else");
    between(await minute(gone), 0, 0, "a system that is gone");
    await gone.getByRole("link", { name: "Show my systems" }).click();
    await sees(gone, "You have no systems yet");
  },

  async two_tabs_do_not_overwrite_each_other({ open, create, api }) {
    const id = await create("box", { script: "echo original" });
    const path = `/api/systems/${id}`;
    const one = await open(settingsOf(id));
    const other = await open(settingsOf(id));
    const box = (page, name) => page.getByRole("checkbox", { name });
    const chosen = async () => (await api("GET", `${path}/secrets`)).secrets.map(({ name }) => name).join();
    await box(one, "First").check();
    await box(other, "Second").check();
    await button(one, "Save secrets").click();
    await sees(one, "Saved.");
    await button(other, "Save secrets").click();
    await sees(other, "This was changed meanwhile");
    check((await chosen()) === "First", "the first choice was overwritten");
    check(await box(other, "Second").isChecked(), "what was chosen is gone");
    await button(other, "Load what is saved").click();
    await until("the other choice is seen", () => box(other, "First").isChecked());
    check(!(await box(other, "Second").isChecked()), "the choices are mixed");
    await box(other, "Second").check();
    await button(other, "Save secrets").click();
    await sees(other, "Saved.");
    check((await chosen()) === "First,Second", "the second choice was not saved");

    const saved = async () => (await api("GET", `${path}/setup`)).script;
    // What is on the screen would not be what runs.
    const run = button(one, "Run set-up again");
    await until("it can run", () => run.isEnabled());
    await script(one).fill("echo one");
    check(await run.isDisabled(), "the script from before can still be started");
    await sees(one, "Save first");
    await button(one, "Save set-up").click();
    await until("it can run again", () => run.isEnabled());
    await script(one).fill("echo one more");
    await button(one, "Save set-up").click();
    await until("it is saved twice in a row", async () => (await saved()) === "echo one more");
    await script(other).fill("echo other");
    await button(other, "Save set-up").click();
    await sees(other, "This was changed meanwhile");
    check((await saved()) === "echo one more", "the script was overwritten");
    check((await script(other).inputValue()) === "echo other", "what was typed is gone");
    await button(other, "Load what is saved").click();
    await until("the other script is seen", async () => (await script(other).inputValue()) === "echo one more");
  },

  async a_name_is_only_text({ open, create }) {
    const name = `<img src=x onerror="document.title='run'"><b>box</b>`;
    const id = await create(name);
    const page = await open();
    const isText = async (what) => {
      await sees(page, name);
      const made = await page.evaluate(() => document.querySelectorAll("main b, main img, dialog b, dialog img").length);
      check(made === 0, `the name made elements in ${what}`);
      check((await page.title()) !== "run", `the name ran in ${what}`);
    };
    await isText("the list");
    await button(page, "Stop").click();
    await isText("a question");
    await button(dialog(page), "Cancel").click();
    await page.getByRole("link", { name: "Settings of" }).click();
    await isAt(page, name);
    await isText("the settings");
    await button(page, "Delete this system").click();
    await isText("the label of a field");
    for (const part of [`#system=${encodeURIComponent(name)}`, "#system=%", "#javascript:document.title='run'"]) {
      const other = await open(part);
      await until("something is said", async () => (await other.locator("#title").textContent()) !== "");
      check((await other.title()) !== "run", `${part} ran`);
      await other.close();
    }
    check(id, "it has an ID");
  },

  async what_was_typed_stays_until_somebody_gives_it_up({ open, way, create }) {
    const id = await create("box");
    const page = await open("#new");
    await nameField(page).fill("next");
    const list = page.locator("#list");
    await list.click();
    await sees(page, "Leave without saving?");
    await button(dialog(page), "Cancel").click();
    check((await nameField(page).inputValue()) === "next", "the name is gone");
    // The same for an address that somebody chooses.
    await page.evaluate((hash) => (location.hash = hash), settingsOf(id));
    await sees(page, "Leave without saving?");
    check(page.url().endsWith("#new"), "the address is of what is not shown");
    await button(dialog(page), "Leave").click();
    await isAt(page, "box");
    check(page.url().endsWith(settingsOf(id)), "the address is not of what is shown");
    // Nothing is typed there, so nothing is asked.
    await script(page).waitFor();
    await list.click();
    await isAt(page, "Systems");

    // The browser asks before the whole page is left.
    await page.getByRole("link", { name: "New system" }).click();
    await nameField(page).fill("next");
    const asked = page.waitForEvent("dialog");
    page.reload().catch(() => {});
    const question = await asked;
    check(question.type() === "beforeunload", "the browser did not ask");
    await question.dismiss();
    check((await nameField(page).inputValue()) === "next", "the name is gone after a reload");
    await list.click();
    await button(dialog(page), "Leave").click();
    await isAt(page, "Systems");

    // A connection that is lost for a moment, as at each restart of the service.
    await button(page, "New terminal").click();
    const terminal = nameField(page);
    await terminal.fill("work");
    way.meddle = ({ path }) =>
      path === "/api/systems" ? (body) => body.replace('"running"', '"unreachable"') : undefined;
    await setHidden(page, false);
    await isIn(page, "Not connected");
    check((await terminal.inputValue()) === "work", "the name of the terminal is gone");
    check((await focused(page)) === "INPUT", "the focus is gone");
    way.meddle = () => undefined;
    await setHidden(page, false);
    await isIn(page, "Running");
    check((await terminal.inputValue()) === "work", "the name of the terminal is gone later");
  },

  async a_lost_answer_is_not_taken_for_a_no({ open, way, api, create }) {
    const page = await open("#new");
    await nameField(page).fill("box");
    way.meddle = ({ method, path }) => (method === "POST" && path === "/api/systems" ? "lose" : undefined);
    await button(page, "Create system").click();
    await sees(page, "It has been created.");
    check(!(await button(page, "Create system").isVisible()), "it can be sent again");
    // It never arrived.
    await nameField(page).fill("other");
    way.meddle = ({ method, path }) => (method === "POST" && path === "/api/systems" ? { status: 502 } : undefined);
    await button(page, "Create system").click();
    await sees(page, "It is not known whether the system was created");
    await sees(page, "There is no system of this name yet.");
    way.meddle = () => undefined;
    await button(page, "Create system").click();
    await isAt(page, "Systems");
    check((await api("GET", "/api/systems")).length === 2, "there are not two systems");

    const id = await create("last");
    await page.evaluate((hash) => (location.hash = hash), settingsOf(id));
    await isAt(page, "last");
    way.meddle = ({ method }) => (method === "DELETE" ? "lose" : undefined);
    await button(page, "Delete this system").click();
    await dialog(page).getByRole("textbox").fill("last");
    await button(dialog(page), "Delete for good").click();
    // By then the look behind the question may have seen that it is gone.
    await until("it is not called undone", async () => {
      const text = await page.evaluate(() => document.body.innerText);
      check(!text.includes("This was not done"), "it says that nothing was done");
      return text.includes("It is not known whether this was done") || text.includes("This system is gone");
    });

    // A secret that is gone meanwhile.
    await page.goto(`${way.origin}/terminal`);
    way.meddle = () => undefined;
    const kept = await create("kept");
    await page.evaluate((hash) => (location.hash = hash), settingsOf(kept));
    await page.getByRole("checkbox", { name: "First" }).check();
    const [first] = (await api("GET", "/api/secrets")).filter(({ name }) => name === "First");
    await api("DELETE", `/api/secrets/${first.id}`);
    await button(page, "Save secrets").click();
    await sees(page, 'you cannot use "First" any more. Untick');
  },

  async a_system_that_is_shut_out_or_lost_gets_honest_advice({ open, way, create, api }) {
    const id = await create("box");
    const path = `/api/systems/${id}`;
    await api("POST", `${path}/stop`);
    await until("it is stopped", async () => (await api("GET", path)).state === "stopped");
    await api("POST", `${path}/disconnect`);
    const page = await open();
    await sees(page, "Starting it does not change that.");
    check(!(await button(page, "Start").isVisible()), "it can be started, which does not help");
    await page.close();

    const as = async (part, change) => {
      way.meddle = (asked) =>
        asked.path === path ? (body) => JSON.stringify({ ...JSON.parse(body), ...change }) : undefined;
      const shown = await open(part);
      await isAt(shown, "box");
      return shown;
    };
    // Its machine is gone, and may still be brought back.
    const lost = await as(settingsOf(id), { state: "failed", is_lost: true, is_shut_out: false });
    await sees(lost, "Ask an administrator before you delete it");
    await button(lost, "Delete this system").click();
    await dialog(lost).getByText("Ask an administrator before you delete it").waitFor();
    await lost.close();
    // Nothing to say about the way back while it goes, and nothing to press.
    const warning = { rebuild_warning: "What is lost." };
    for (const change of [
      { state: "deleting", step: "off" },
      { state: "rebuilding", step: "prepare" },
      { state: "creating", step: "clone" },
    ]) {
      const passing = await as(settingsOf(id), { ...warning, ...change, is_shut_out: true });
      check(!(await passing.getByText("It is shut out.").isVisible()), `${change.state}: it is said to be shut out`);
      for (const name of ["Rebuild", "Delete this system"]) {
        check(!(await button(passing, name).isVisible()), `${change.state}: ${name} can be pressed`);
      }
      await passing.close();
    }
    // It will never connect, and must not stay for ever.
    const ready = await as(settingsOf(id), { ...warning, state: "starting", step: null, is_shut_out: true });
    await button(ready, "Rebuild").waitFor();
    await button(ready, "Delete this system").waitFor();
    await ready.close();
    // One that somebody enrolled by hand has no Stop, and is only forgotten.
    const byHand = await as(settingsOf(id), { size: null, state: "running" });
    await sees(byHand, "The machine was not made by the service");
    check(!(await byHand.getByText("This is not Stop").isVisible()), "it tells of a Stop that there is not");
    check(!(await byHand.getByText("Destroys the system").isVisible()), "it says that files are destroyed");
  },

  async a_page_that_is_old_or_incomplete_says_so({ open, way, problems }) {
    const page = await open("#new");
    await nameField(page).fill("next");
    check(!(await page.locator("#old").isVisible()), "a new page is called old");
    way.meddle = ({ path }) =>
      path === "/api/systems"
        ? (body, headers) => {
            headers["x-page-version"] = "another";
            return body;
          }
        : undefined;
    const list = await open();
    await sees(list, "Triple-C was updated");
    await button(list, "Reload the page").waitFor();
    way.meddle = ({ method, path }) =>
      method === "POST" && path === "/api/systems"
        ? { status: 409, body: { error: "no" }, headers: { "x-page-version": "another" } }
        : undefined;
    await button(page, "Create system").click();
    await sees(page, "Triple-C was updated");
    check((await nameField(page).inputValue()) === "next", "the page was reloaded by itself");

    // Each of them can be missing.
    for (const name of ["/xterm.js", "/xterm-addon-fit.js", "/shell.js", "/terminal.js", "/manage.js", "/systems.js"]) {
      way.meddle = ({ path }) => (path === name ? { status: 503 } : undefined);
      const broken = await open();
      await broken.waitForLoadState();
      check((await broken.locator("#broken").count()) === 1, `${name} is missing, and nothing says so`);
      await broken.close();
    }
    // The others may miss it.
    problems.length = 0;
    way.meddle = ({ path }) => (path === "/manage.js" ? { status: 503 } : undefined);
    const broken = await open();
    await until("it says so", () => broken.getByText("This page did not load completely").isVisible(), 12_000);
    way.meddle = () => undefined;
    await broken.getByRole("link", { name: "Reload the page" }).click();
    await sees(broken, "You have no systems yet");
    check((await broken.locator("#broken").count()) === 0, "it is still said");
  },
};

const name = process.argv[2];
const run = TESTS[name];
check(run, `there is no test "${name}"`);
// Whatever waits for something that never comes.
setTimeout(() => {
  console.error(`${name} did not end in time`);
  process.exit(1);
}, MOST).unref();
const world = await start();
try {
  await run(world);
  check(world.problems.length === 0, world.problems.join("\n"));
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
} finally {
  await world.stop();
}
