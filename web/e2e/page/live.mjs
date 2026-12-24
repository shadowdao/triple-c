// What a person does with one system from its creation to its end, with a real
// machine behind the page. Started by ../../server/tests/live_proxmox.rs, which
// says how to run it.
//
// Nothing here says how long something may take: WORK does, as JSON, with what
// else depends on the machine. SHOTS is a directory for pictures of the page. A
// line that begins with "ask: " asks the test for what nobody at the page can
// do, and the test answers with one line of JSON.

import { createInterface } from "node:readline";
import { button, check, dialog, pause, start } from "./browser.mjs";

const { name, repository, script, clone, files, limits } = JSON.parse(process.env.WORK);
const SHOTS = process.env.SHOTS;
// How often the page is looked at.
const LOOK = 100;
// Claude Code's first questions, whichever comes first, without the spaces:
// it moves the cursor instead of writing them.
const FIRST_QUESTION = /WelcometoClaude|Choosethetextstyle|Selectloginmethod/i;

const say = (text) => console.log(text);

// Asking the test

const waiting = [];
const answers = createInterface({ input: process.stdin });
answers.on("line", (line) => waiting.shift()?.(JSON.parse(line)));
// Without the test nobody would end this, or the browser.
answers.on("close", () => process.exit(1));

async function ask(what) {
  const answer = await new Promise((resolve) => {
    waiting.push(resolve);
    console.log(`ask: ${what}`);
  });
  if (answer.error) throw new Error(`${what}: ${answer.error}`);
}

// The page

async function until(what, isSo, most = limits.usual) {
  const end = Date.now() + most;
  while (!(await isSo())) {
    if (Date.now() > end) throw new Error(`not within ${most / 1000} s: ${what}`);
    await pause(LOOK);
  }
}

const textOf = (page, where) =>
  page.evaluate((selector) => document.querySelector(selector)?.textContent ?? "", where);
const sees = (page, text) => until(`"${text}" is seen`, () => page.getByText(text).first().isVisible());
const isAt = (page, title) => until(`the title is "${title}"`, async () => (await textOf(page, "#title")) === title);

let shots = 0;
async function shot(page, what) {
  shots += 1;
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${String(shots).padStart(2, "0")}-${what.replaceAll(" ", "-")}.png` });
}

// Waits until the system is as `wanted` and nothing is being done with it. Says
// each step that it sees, and returns what the page says is wrong then.
async function becomes(page, wanted, most) {
  let last = "";
  let problem = "";
  await until(
    `the system is "${wanted}"`,
    async () => {
      const [state, step] = [await textOf(page, ".state"), await textOf(page, ".step")];
      problem = await textOf(page, ".system > .terminals > .problem");
      const now = [state, step, problem].filter(Boolean).join(" | ");
      if (now !== last) say(now);
      last = now;
      check(state !== "Cannot be used", `it cannot be used: ${problem}`);
      return state === wanted && step === "";
    },
    most,
  );
  return problem;
}

async function isWell(page, most) {
  const problem = await becomes(page, "Running", most);
  check(problem === "", `it runs, but: ${problem}`);
}

async function goToList(page) {
  await page.locator("#list").click();
  await isAt(page, "Systems");
}

async function goToSettings(page) {
  await goToList(page);
  await page.getByRole("link", { name: `Settings of ${name}` }).click();
  await isAt(page, name);
  // All of its parts are there then.
  await button(page, "Save set-up").waitFor();
}

// Presses a button, and the one in the question that comes.
async function doIt(page, what, answer) {
  await button(page, what).click();
  await shot(page, `asked ${what.toLowerCase()}`);
  await button(dialog(page), answer).click();
}

// Asks for a rebuild, and the test for something in the middle of it. That is
// asked first, or it might be too late.
async function during(page, what) {
  const isDone = ask(what);
  // Whoever waits for it below hears of a failure.
  isDone.catch(() => {});
  await doIt(page, "Rebuild", "Rebuild");
  await isDone;
}

// Terminals

const screen = (page) =>
  page.evaluate(() => [...document.querySelectorAll(".xterm-rows > div")].map((row) => row.textContent.trimEnd()).join("\n"));

async function shows(page, what, isShown, most = limits.usual) {
  await until(`the terminal shows ${what}`, async () => isShown(await screen(page)), most);
}

const isAttached = (page) => until("it is attached", async () => (await textOf(page, "#status")) === "Attached.");

// Opens a new terminal from the list.
async function terminal(page, kind, title) {
  await goToList(page);
  const isThere = () => button(page, "New terminal").isVisible();
  // The workspace may need a moment after its machine is back.
  await until("there can be terminals", async () => {
    if (await isThere()) return true;
    await pause(1000);
    if (await isThere()) return true;
    if (await page.getByText("The terminals cannot be listed").isVisible()) await page.locator("#list").click();
    return false;
  });
  await button(page, "New terminal").click();
  await page.getByLabel(kind, { exact: true }).check();
  await page.locator(".new-terminal").getByLabel("Name", { exact: true }).fill(title);
  await button(page, "Create terminal").click();
  await isAt(page, title);
  await isAttached(page);
}

// Types a command in a new shell, and waits for all of `wanted`.
async function command(page, title, typed, wanted) {
  await terminal(page, "Shell", title);
  await page.keyboard.type(typed);
  await page.keyboard.press("Enter");
  await shows(page, `"${wanted.join('" and "')}"`, (shown) => wanted.every((one) => shown.includes(one)));
  await shot(page, title);
}

async function hasItsFiles(page, when) {
  await command(page, `files ${when}`, files.read, files.sums);
  say(`it has its files ${when}`);
}

// What is not as expected, but no reason to stop.
const doubts = [];

async function all(world) {
  world.context.setDefaultTimeout(limits.usual);
  const page = await world.open();

  say("1. a system with a repository and a script");
  await page.getByRole("link", { name: "Create your first system" }).click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await button(page, "Add a repository").click();
  await page.getByLabel("Address").fill(repository);
  await page.getByLabel("Set-up script (optional)").fill(script);
  await shot(page, "new system");
  await button(page, "Create system").click();
  await isAt(page, "Systems");
  await until("it is being created", async () => (await textOf(page, ".state")) !== "");
  await shot(page, "being created");
  await isWell(page, limits.creation);
  await shot(page, "created");
  await goToSettings(page);
  await button(page, "Open its terminal").click();
  await isAt(page, "Setup");
  await shows(page, "how the script ended", (shown) => shown.includes("set-up script ended with code 0"));
  await shot(page, "set up");
  await command(page, "clone and mark", clone.read, clone.shown);
  await ask("note its disks");

  say("2. terminals");
  await command(page, "write files", files.write, [files.written]);
  await hasItsFiles(page, "at first");
  await terminal(page, "Claude Code", "claude");
  try {
    const isKnown = (shown) => FIRST_QUESTION.test(shown.replaceAll(/\s/g, ""));
    await shows(page, "a first question of Claude Code that is known here", isKnown);
    say("Claude Code asks its first question");
  } catch (error) {
    // Its wording is not ours, and the rest does not need it.
    doubts.push(`${error.message}. It shows:\n${await screen(page)}`);
    say("Claude Code does not ask what was expected. Going on.");
  }
  await shot(page, "claude");

  say("3. stop and start");
  await goToSettings(page);
  await doIt(page, "Stop", "Stop it");
  await becomes(page, "Stopped", limits.usual);
  await shot(page, "stopped");
  await button(page, "Start").click();
  await isWell(page, limits.usual);
  await hasItsFiles(page, "after a start");

  say("4. a rebuild, and the service is restarted in the middle of it");
  await goToSettings(page);
  await during(page, "wait until its system disk is replaced");
  const list = await world.open();
  await until("the list is there", async () => (await textOf(list, ".state")) === "Being rebuilt");
  const both = [page, list];
  for (const one of both) await one.evaluate(() => (globalThis.isTheSame = true));
  await ask("stop the service");
  const notice = (one) => textOf(one, "#status");
  for (const one of both) await until("the page says that the service is away", async () => (await notice(one)).includes("It is tried again."));
  await shot(page, "service away");
  await ask("start the service again");
  for (const one of both) await until("the page has the service back", async () => (await notice(one)) === "");
  await shot(page, "service back");
  await isWell(page, limits.rebuild);
  await isWell(list, limits.usual);
  for (const one of both) check(await one.evaluate(() => globalThis.isTheSame === true), "the page was loaded again");
  await list.close();
  await shot(page, "rebuilt");
  await hasItsFiles(page, "after the rebuild");
  await ask("see that only its system disk is another");

  say("5. a rebuild that cannot work");
  await goToSettings(page);
  await ask("let there be no such image");
  await during(page, "let its time run out");
  const problem = await becomes(page, "Running", limits.rebuild);
  check(problem.startsWith("It was not rebuilt, and still has the machine from before: "), `it says: ${problem}`);
  check(problem.includes("workspace did not come up"), `it says: ${problem}`);
  await shot(page, "went back");
  await hasItsFiles(page, "after going back");
  await ask("see that its disks are the same");

  say("6. an emergency disconnect, and the way back in");
  await goToSettings(page);
  await doIt(page, "Disconnect now", "Disconnect now");
  await until("it is shut out", async () => (await textOf(page, ".state")) === "Not connected");
  await sees(page, "It is shut out. To use it again, rebuild it");
  await ask("see that it is shut out");
  await shot(page, "shut out");
  await during(page, "see that a new machine is on its way");
  await isWell(page, limits.rebuild);
  await shot(page, "back in");
  await hasItsFiles(page, "after the way back in");
  await ask("see that only its system disk is another");

  say("7. the end");
  await goToSettings(page);
  await button(page, "Delete this system").click();
  await dialog(page).getByRole("textbox").fill(name);
  await shot(page, "asked delete");
  await button(dialog(page), "Delete for good").click();
  await isAt(page, "Systems");
  await sees(page, "You have no systems yet");
  await shot(page, "gone");
  await ask("see that its machine is gone");
}

const world = await start();
try {
  await all(world);
  check(world.problems.length === 0, world.problems.join("\n"));
  check(doubts.length === 0, doubts.join("\n"));
  say("all is well");
} catch (error) {
  process.exitCode = 1;
  // Without what the browser has logged, which is long and about itself.
  console.log(`FAILED: ${error.message.split("\nBrowser logs:")[0]}`);
  console.log(error.stack.split("\n").filter((line) => /^ +at /.test(line)).join("\n"));
  // What was on the screen says more than what was waited for.
  for (const page of world.context.pages()) {
    const text = await page.evaluate(() => document.body.innerText).catch(() => "it cannot be read any more");
    console.log(`--- the page ${await page.title().catch(() => "")}\n${text}\n---`);
    await shot(page, "failed").catch(() => {});
  }
} finally {
  await world.stop().catch(() => {});
  process.exit();
}
