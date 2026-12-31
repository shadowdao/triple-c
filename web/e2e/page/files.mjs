// What a person does with the files of a system. Its folders are real, below ROOT, and so is
// the program that works on them. One of these is done for each start, with a service of its
// own: see ../../server/tests/browser.rs.

import { randomBytes } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, statSync, symlinkSync, truncateSync, utimesSync, writeFileSync } from "node:fs";

import { devices } from "playwright-core";

import { button, check, dialog, focused, LONGEST, pause, sees, start, until } from "./browser.mjs";

const MOST = 240_000;
const KIB = 1024;
// How long a question has to be there before an answer counts, and a little more.
const TOO_SOON = 600;
const at = (path) => `${process.env.ROOT.replace(/\/$/, "")}/${path}`;
const put = (path, content = "x") => writeFileSync(at(path), content);
const read = (path) => readFileSync(at(path));

const title = (page, text) => until(`the title is "${text}"`, async () => (await page.locator("#title").textContent()) === text);
const names = (page) => page.locator(".entries .entry bdi").allTextContents();
const shows = (page, ...wanted) =>
  until(`the folder has ${wanted.join(", ")}`, async () => JSON.stringify(await names(page)) === JSON.stringify(wanted));
const crumb = (page) => page.locator(".crumb[aria-current]").textContent();
const isIn = (page, name) => until(`it is in ${name}`, async () => (await crumb(page)) === name);
const entry = (page, name) => page.locator(".entry").filter({ has: page.getByText(name, { exact: true }) });
// A click soon after a list was drawn does not count.
const canClick = (page) =>
  until("the list has been there for a while", () => page.evaluate(() => performance.now() - filesDrawnAt >= DRAWN));
const press = async (page, name) => {
  await entry(page, name).waitFor();
  await canClick(page);
  await entry(page, name).click();
};
const menu = async (page, name) => {
  await entry(page, name).waitFor();
  await canClick(page);
  await page.getByRole("button", { name: `More for ${name}`, exact: true }).click();
  return dialog(page);
};
// A program that is not real draws nothing by itself.
const attach = async (page) => {
  await until("the connection is there", () => page.evaluate(() => isOpen(shown?.socket)));
  await page.evaluate(() => shown.socket.send(encoder.encode("x")));
  await sees(page, "Attached.");
};
const hasFocus = (page, text) => until(`the focus is on "${text}"`, async () => (await focused(page)) === text);
const closed = (page) => until("no question is open", async () => (await dialog(page).count()) === 0);

const upload = (page, name) => page.locator(".upload").filter({ has: page.getByText(name, { exact: true }) });
const says = (page, name, text) =>
  until(`"${text}" is said of ${name}`, async () => (await upload(page, name).locator(".seen").textContent()).includes(text));
// `isRead` in `button` is for what is new on the whole page. A question among the uploads has a time of its own.
const answer = async (page, name, text) => {
  const asked = upload(page, name).getByRole("button", { name: `${text}: ${name}`, exact: true });
  await asked.waitFor();
  await until("somebody has read it", async () => {
    const wasThere = await asked.isVisible();
    if (wasThere) await asked.click();
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(done)));
    if (!(await page.locator(".too-soon").isVisible())) return true;
    // One that comes too soon begins the wait again.
    await pause(TOO_SOON);
    return false;
  });
};
const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer });
const choose = async (page, files) => {
  const chooser = page.waitForEvent("filechooser");
  await button(page, "Upload files").click();
  await (await chooser).setFiles(files);
};
// Files that have the times they are given, unlike those of `setFiles`. Each has a name, a
// content of so many `x`, and maybe a size that only the page believes. One with `later` has that in
// it once `hasChanged` is set, as in a browser that does not say when a file changes.
const drop = (page, files) =>
  page.evaluate((all) => {
    const dataTransfer = new DataTransfer();
    for (const { name, text = "x", time = 1_790_000_000_000 } of all) dataTransfer.items.add(new File([text], name, { lastModified: time }));
    // What a browser makes of it would have the real sizes.
    const items = all.map(({ size, later }, at) => {
      const item = dataTransfer.items[at];
      const file = item.getAsFile();
      const before = file.slice.bind(file);
      if (later !== undefined) file.slice = (from, to) => (globalThis.hasChanged ? new Blob([later]).slice(from, to) : before(from, to));
      if (size) Object.defineProperty(file, "size", { value: size });
      return { kind: "file", getAsFile: () => file, webkitGetAsEntry: () => ({ isDirectory: all[at].isFolder ?? false }) };
    });
    const event = new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true });
    Object.defineProperty(event.dataTransfer, "items", { value: items });
    document.body.dispatchEvent(event);
  }, files);

const isPiece = ({ method, path }) => method === "PUT" && path.endsWith("/files/uploads");
// The pieces that were sent: where each began, and how long it was.
const pieces = (way) =>
  way.asked.filter(isPiece).map(({ bytes }) => {
    const end = bytes.indexOf(10);
    const head = JSON.parse(bytes.subarray(0, end));
    return { from: head.from, length: bytes.length - end - 1, name: head.upload.name };
  });
const asks = (way, what) => way.asked.filter(({ method, path }) => method === "POST" && path.endsWith(`/files/${what}`)).length;

const SCREENS = [["desktop", 1280, 800], ["phone", 390, 844]];
// With SHOTS, a directory, what the page looks like is put there.
const shoot = async (page, name, screens = SCREENS) => {
  if (!process.env.SHOTS) return;
  const before = page.viewportSize();
  for (const [screen, width, height] of screens) {
    await page.setViewportSize({ width, height });
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      await page.screenshot({ path: `${process.env.SHOTS}/files-${name}-${screen}-${colorScheme}.png` });
    }
  }
  await page.emulateMedia({ colorScheme: null });
  await page.setViewportSize(before);
};

const begin = async (world, before = () => {}) => {
  const id = await world.create("box");
  before();
  const page = await world.open(`#files=${id}`);
  await title(page, "Files of box");
  await page.locator(".crumb").first().waitFor();
  return { id, page };
};

// With the files beside the terminal.
const besideTerminal = async (world, kind = "bash") => {
  const id = await world.create("box");
  const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "work", kind });
  const page = await world.open(`#terminal=${id}/${terminal.id}`);
  await attach(page);
  await button(page, "Files of box").click();
  await page.locator("#beside .crumb").first().waitFor();
  return { id, page };
};

const TESTS = {
  async folders_are_looked_through(world) {
    const { id, page } = await begin(world, () => {
      mkdirSync(at("workspace/shop/src"), { recursive: true });
      mkdirSync(at("workspace/100 % of it"));
      put("workspace/report.pdf", "x".repeat(3000));
      put("workspace/shop/main.rs", "fn main() {}");
      symlinkSync("shop", at("workspace/current"));
      symlinkSync("nowhere", at("workspace/broken"));
      put("home/claude/notes.txt");
    });
    await shows(page, "100 % of it", "shop", "broken", "current", "report.pdf");
    const row = page.locator(".entries tbody tr").filter({ hasText: "report.pdf" });
    check(/3 KB/.test(await row.textContent()), "its size is not seen");
    await press(page, "100 % of it");
    await sees(page, "This folder is empty.");
    await button(page, "Go to /workspace").click();
    await press(page, "current");
    // It says where it really is.
    await isIn(page, "shop");
    await shows(page, "src", "main.rs");
    check(!page.url().includes("shop"), "the folder is in the address");

    await page.reload();
    await isIn(page, "shop");
    await shows(page, "src", "main.rs");
    const other = await world.open(`#files=${id}`);
    await isIn(other, "workspace");
    await other.close();

    // Nothing is asked for by itself, and all with Refresh.
    put("workspace/shop/new.txt");
    const before = asks(world.way, "list");
    await page.evaluate(() => lookAgain());
    check(asks(world.way, "list") === before, "it was asked for by itself");
    await button(page, "Refresh").click();
    await shows(page, "src", "main.rs", "new.txt");

    await page.locator(".crumb", { hasText: "workspace" }).click();
    await press(page, "broken");
    await sees(page, "There is nothing where the link broken leads.");
    await button(page, "Go to /home/claude").click();
    await shows(page, "notes.txt");
    await page.locator(".crumb").first().click();
    await isIn(page, "Top folder");
    await sees(page, "Here nothing can be changed: only in /workspace, /home/claude and /tmp.");
    check(!(await page.getByRole("button", { name: "Upload files" }).isVisible()), "it offers what cannot be done");

    // What does not say what it is can be opened all the same.
    const asUnknown = (kind) => (text) => JSON.stringify({ ...JSON.parse(text), entries: JSON.parse(text).entries.map((one) => (one.name === kind ? { ...one, kind: "unknown", size: null } : one)) });
    world.way.meddle = ({ path, body }) => (path.endsWith("/list") && body.includes('"/workspace"') ? asUnknown("shop") : undefined);
    await button(page, "Go to /workspace").click();
    await press(page, "shop");
    await isIn(page, "shop");
    world.way.meddle = ({ path, body }) => (path.endsWith("/list") && body.includes('"/workspace"') ? asUnknown("report.pdf") : undefined);
    await button(page, "Go to /workspace").click();
    await press(page, "report.pdf");
    await button(dialog(page), "Download").waitFor();

    // The folder of last time is gone.
    world.way.meddle = () => undefined;
    await dialog(page).getByRole("button", { name: "Close" }).click();
    await press(page, "shop");
    await isIn(page, "shop");
    renameSync(at("workspace/shop"), at("workspace/other"));
    await page.reload();
    await isIn(page, "workspace");
    await shows(page, "100 % of it", "other", "broken", "current", "report.pdf");
  },

  async the_keyboard_is_enough(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/a"));
      put("workspace/a/inner.txt");
      put("workspace/b.txt");
      put("workspace/c.txt");
    });
    await shows(page, "a", "b.txt", "c.txt");
    const key = (name) => page.keyboard.press(name);
    await entry(page, "a").focus();
    await key("ArrowDown");
    await hasFocus(page, "b.txt");
    await key("End");
    await hasFocus(page, "c.txt");
    await key("ArrowDown");
    await hasFocus(page, "c.txt");
    await key("Home");
    await key("ArrowRight");
    check((await page.evaluate(() => document.activeElement.ariaLabel)) === "More for a", "the arrow does not lead to the menu");
    await key("ArrowLeft");
    await key("Enter");
    await isIn(page, "a");
    await hasFocus(page, "inner.txt");
    // Only one row is on the way of the Tab key.
    check((await page.locator('.entries [tabindex="0"]').count()) === 2, "there are more stops");
    await page.locator(".crumb", { hasText: "workspace" }).focus();
    await key("Enter");
    await hasFocus(page, "a");

    await key("ArrowDown");
    await key("F2");
    await dialog(page).waitFor();
    check((await page.evaluate(() => getSelection().toString())) === "b", "the end of the name is chosen too");
    await page.keyboard.type("report");
    await key("Enter");
    await shows(page, "a", "c.txt", "report.txt");
    await hasFocus(page, "report.txt");
    check(existsSync(at("workspace/report.txt")), "it has no new name");

    // A name that is taken: what is there stays, and so does what was typed.
    await key("F2");
    await page.keyboard.press("Control+a");
    await page.keyboard.type("c.txt");
    await key("Enter");
    await sees(page, "something with this name is there already");
    check((await dialog(page).getByLabel("New name").inputValue()) === "c.txt", "what was typed is lost");
    await key("Escape");
    await closed(page);
    await hasFocus(page, "report.txt");

    await button(page, "New folder").focus();
    await key("Enter");
    await page.keyboard.type("plans <b>");
    await key("Enter");
    await shows(page, "a", "plans <b>", "c.txt", "report.txt");
    await hasFocus(page, "plans <b>");
    check(statSync(at("workspace/plans <b>")).isDirectory(), "there is no folder");
  },

  async a_list_that_is_being_left_takes_no_clicks(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/shop"));
      put("workspace/shop/notes.txt", "theirs");
      put("workspace/notes.txt", "mine");
    });
    let release = null;
    world.way.meddle = ({ path, body }) => (path.endsWith("/list") && body.includes("shop") ? new Promise((done) => (release = done)) : undefined);
    const isLeft = () => page.locator(".entries.is-left").count();
    await press(page, "shop");
    await until("it is asked for", () => release !== null);
    check((await isLeft()) === 1, "it does not look so");
    await entry(page, "notes.txt").click();
    await page.getByRole("button", { name: "More for notes.txt", exact: true }).click();
    await page.keyboard.press("Enter");
    await page.keyboard.press("F2");
    check((await dialog(page).count()) === 0, "something was opened");
    release();
    await isIn(page, "shop");
    check((await isLeft()) === 0, "it still looks so");
    await menu(page, "notes.txt");
    await dialog(page).getByRole("button", { name: "Close", exact: true }).click();

    // Refresh asks for the folder that is coming, and Back gives it up.
    await button(page, "Go to /workspace").click();
    await isIn(page, "workspace");
    release = null;
    await press(page, "shop");
    await until("it is asked for again", () => release !== null);
    const first = release;
    release = null;
    await button(page, "Refresh").click();
    await until("the same is asked for", () => release !== null);
    const count = () => world.way.asked.filter(({ path, body }) => path.endsWith("/list") && body.includes("shop")).length;
    const before = count();
    await page.goBack();
    await until("it is given up", async () => (await isLeft()) === 0);
    check(count() === before, "Back has led to the folder instead");
    first();
    release();
    await press(page, "notes.txt");
    await button(dialog(page), "Rename").waitFor();
    check((await crumb(page)) === "workspace", "the folder was changed all the same");
  },

  // The page behind a menu or a question may show another folder with the same names meanwhile.
  async what_is_done_stays_in_its_folder(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/shop"));
      for (const name of ["a.txt", "b.txt", "c.txt", "d.txt"]) {
        put(`workspace/${name}`, `mine ${name}`);
        put(`workspace/shop/${name}`, `theirs ${name}`);
      }
    });
    const list = (body) => JSON.parse(body).path;
    let isSlow = false;
    world.way.meddle = ({ path, body }) => (isSlow && path.endsWith("/list") && list(body) === "/workspace/shop" ? 300 : undefined);
    const home = async () => {
      await page.evaluate(() => document.querySelector(".crumb:nth-child(1), .crumb") && [...document.querySelectorAll(".crumb")][1].click());
      await isIn(page, "workspace");
    };
    // As if it had been on its way before.
    const goOnBehind = async () => {
      isSlow = true;
      await page.evaluate(() => [...document.querySelectorAll(".entry")].find((one) => one.textContent === "shop").click());
      await isIn(page, "shop");
      isSlow = false;
    };

    await menu(page, "a.txt");
    await goOnBehind();
    await button(dialog(page), "Rename").click();
    await dialog(page).getByLabel("New name").fill("a2.txt");
    await button(dialog(page), "Rename").click();
    await closed(page);
    check(existsSync(at("workspace/a2.txt")) && existsSync(at("workspace/shop/a.txt")), "another file was renamed");
    await sees(page, "This was done in /workspace.");
    check((await crumb(page)) === "shop", "the page went away");

    await home();
    await menu(page, "b.txt");
    await goOnBehind();
    await button(dialog(page), "View").click();
    await sees(page, "mine b.txt");
    await button(dialog(page), "More for b.txt").click();
    const coming = page.waitForEvent("download");
    await button(dialog(page), "Download").click();
    check(readFileSync(await (await coming).path(), "utf8") === "mine b.txt", "another file was downloaded");
    await closed(page);

    await home();
    await menu(page, "b.txt");
    await button(dialog(page), "View").click();
    await page.locator(".viewer").waitFor();
    await goOnBehind();
    await button(dialog(page), "More for b.txt").click();
    await button(dialog(page), "Rename").click();
    await dialog(page).getByLabel("New name").fill("b2.txt");
    await button(dialog(page), "Rename").click();
    await closed(page);
    check(existsSync(at("workspace/b2.txt")) && existsSync(at("workspace/shop/b.txt")), "another file was renamed after More");

    await home();
    await button(page, "New folder").click();
    await dialog(page).waitFor();
    await goOnBehind();
    await dialog(page).getByLabel("Name").fill("plans");
    await button(dialog(page), "Create").click();
    await closed(page);
    check(existsSync(at("workspace/plans")) && !existsSync(at("workspace/shop/plans")), "the folder is elsewhere");

    await home();
    const chooser = page.waitForEvent("filechooser");
    await button(page, "Upload files").click();
    await chooser;
    await goOnBehind();
    await (await chooser).setFiles([file("c.txt", Buffer.from("new")), file("e.txt", Buffer.from("new"))]);
    await until("the other one is there", () => existsSync(at("workspace/e.txt")));
    check(!existsSync(at("workspace/shop/e.txt")), "it was uploaded elsewhere");
    await answer(page, "c.txt", "Replace");
    await until("it is replaced", () => read("workspace/c.txt").toString() === "new");
    check(read("workspace/shop/c.txt").toString() === "theirs c.txt", "another file was replaced");

    // Uploads that are done do not bring back the folder that somebody is leaving.
    await home();
    let release = null;
    world.way.meddle = ({ path, body }) => (path.endsWith("/list") && list(body) === "/workspace/shop" ? new Promise((done) => (release = done)) : undefined);
    await press(page, "shop");
    await until("it is asked for", () => release !== null);
    await drop(page, [{ name: "f.txt" }]);
    await until("it is uploaded", () => existsSync(at("workspace/f.txt")));
    await sees(page, "3 files uploaded");
    release();
    await isIn(page, "shop");
  },

  async back_goes_up_the_folders_that_were_opened(world) {
    const { id } = await begin(world, () => {
      mkdirSync(at("workspace/shop/src"), { recursive: true });
      put("workspace/shop/a.txt");
      put("workspace/shop/src/main.rs");
    });
    // From the list of systems, as on a phone.
    const page = await world.open("");
    await title(page, "Systems");
    await page.evaluate((part) => (location.hash = part), `#files=${id}`);
    await isIn(page, "workspace");
    const address = page.url();
    await press(page, "shop");
    await isIn(page, "shop");
    await press(page, "src");
    await isIn(page, "src");
    await button(page, "Refresh").click();
    await canClick(page);
    check(page.url() === address, "the address is another one");
    check(!JSON.stringify(await page.evaluate(() => history.state)).includes("src"), "a name is in the history");
    await page.reload();
    await isIn(page, "src");
    await page.goBack();
    await isIn(page, "shop");
    await hasFocus(page, "src");
    await page.goForward();
    await isIn(page, "src");
    await page.goBack();
    await isIn(page, "shop");

    // What is open over the page goes first.
    await menu(page, "a.txt");
    await page.goBack();
    await closed(page);
    check((await crumb(page)) === "shop", "the folder went with the menu");
    await menu(page, "a.txt");
    await button(dialog(page), "Rename").click();
    await page.goBack();
    await closed(page);
    check((await crumb(page)) === "shop", "the folder went with the question");
    await page.goBack();
    await isIn(page, "workspace");
    await menu(page, "shop");
    await page.evaluate(() => (document.querySelector(".files").isTheSame = true));
    await page.goBack();
    await closed(page);
    await title(page, "Files of box");
    // The browser says that the address has changed a little later.
    await page.evaluate(() => new Promise((done) => setTimeout(done, 200)));
    check(await page.evaluate(() => document.querySelector(".files")?.isTheSame === true), "all of it was made anew");
    check(page.url() === address && (await crumb(page)) === "workspace", "the page was left with a menu open");

    // The way up does not ask, though something is uploaded. Leaving does.
    await press(page, "shop");
    await isIn(page, "shop");
    world.way.meddle = (asked) => (isPiece(asked) ? "hang" : undefined);
    await drop(page, [{ name: "up.txt" }]);
    await upload(page, "up.txt").waitFor();
    await page.goBack();
    await isIn(page, "workspace");
    check((await dialog(page).count()) === 0, "it asks");
    await press(page, "shop");
    await isIn(page, "shop");
    await page.evaluate(() => (location.hash = "#settings"));
    await sees(page, "Leave while files are uploaded?");
    await button(dialog(page), "Cancel").click();
    await closed(page);
    check(page.url() === address, "it has left");
    await press(page, "src");
    await isIn(page, "src");
    await page.goBack();
    await isIn(page, "shop");
    await button(page, "Cancel: up.txt").click();
    world.way.meddle = () => undefined;
    await until("nothing is on its way", async () => (await page.locator(".upload").count()) === 0);

    // An earlier visit has the folder that it had, and not the last one.
    await page.evaluate(() => (location.hash = "#settings"));
    await title(page, "Settings");
    await page.evaluate((part) => (location.hash = part), `#files=${id}`);
    await isIn(page, "shop");
    await button(page, "Go to /home/claude").click();
    await isIn(page, "claude");
    await page.evaluate(() => history.go(-2));
    await title(page, "Settings");
    await page.goBack();
    await isIn(page, "shop");
    check(id.length > 0 && !world.way.asked.some(({ path }) => path.includes("shop")), "a name of a folder is in an address");
  },

  async signing_out_elsewhere_leaves_no_names_behind(world) {
    const { id, page } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    const kept = (one) => one.evaluate(() => JSON.stringify({ ...sessionStorage }));
    // This one goes on to another part of the service, where nothing knows of files.
    const third = await page.context().newPage();
    await third.goto(page.url());
    await press(third, "secret-plans");
    await isIn(third, "secret-plans");
    await third.goto(`${world.way.origin}/admin`);
    check((await kept(third)).includes("secret-plans"), "nothing was remembered");

    let count = 0;
    world.way.meddle = (asked) => {
      if (!isPiece(asked)) return undefined;
      count += 1;
      return { status: 503, body: { error: "the service is busy with other files", code: "busy" } };
    };
    await drop(page, [{ name: "salaries.txt" }]);
    await until("it is remembered", async () => (await kept(page)).includes("salaries"));
    const other = await page.context().newPage();
    await other.goto(`${world.way.origin}/terminal`);
    await other.locator("#account summary").click();
    await button(other, "Sign out").click();
    await other.waitForURL((url) => url.pathname === "/");
    // The upload has noticed that nobody is signed in, and notes nothing any more.
    world.way.meddle = () => undefined;
    await says(page, "salaries.txt", "It goes on once you have signed in again.");
    for (const one of [page, third, other]) {
      const after = await kept(one);
      check(!/salaries|secret-plans/.test(after), `there is still ${after}`);
    }
    check(count > 0 && id.length > 0, "nothing was on its way");
  },

  // What the service has done before the sign-out is answered all the same.
  async an_answer_after_signing_out_elsewhere_brings_no_names_back(world) {
    const { page } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    const kept = () => page.evaluate(() => JSON.stringify({ ...sessionStorage }));
    const hasNone = async (when) => check(!/salaries|secret-plans|workspace/.test(await kept()), `${when}: there is ${await kept()}`);
    const held = { piece: null, list: null };
    const hold = (what) => (text) => new Promise((done) => (held[what] = () => done(text)));
    world.way.meddle = (asked) => {
      if (isPiece(asked) && !held.piece) return hold("piece");
      if (asked.path.endsWith("/list") && asked.body.includes("secret") && !held.list) return hold("list");
      return undefined;
    };
    await choose(page, file("salaries.bin", randomBytes(900 * KIB)));
    await press(page, "secret-plans");
    await until("both are on their way back", () => held.piece !== null && held.list !== null);
    check((await kept()).includes("salaries"), "nothing was remembered");
    const other = await page.context().newPage();
    await other.goto(`${world.way.origin}/terminal`);
    await other.locator("#account summary").click();
    await button(other, "Sign out").click();
    await other.waitForURL((url) => url.pathname === "/");
    await until("this tab has heard it", async () => !(await kept()).includes("salaries"));
    held.list();
    await isIn(page, "secret-plans");
    await hasNone("after the list");
    held.piece();
    await says(page, "salaries.bin", "It goes on once you have signed in again.");
    await hasNone("after the piece");
    // Nor does a file that is chosen now.
    await choose(page, file("salaries2.bin", Buffer.from("x")));
    await upload(page, "salaries2.bin").waitFor();
    await hasNone("after another choice");
  },

  async an_answer_while_signing_out_brings_no_names_back(world) {
    const { page } = await begin(world);
    let release = null;
    world.way.meddle = (asked) => (isPiece(asked) && !release ? (text) => new Promise((done) => (release = () => done(text))) : undefined);
    // Ending the notifications goes over the network.
    await page.evaluate(() => {
      navigator.serviceWorker.getRegistration = () => new Promise((done) => (globalThis.endThem = done));
    });
    await choose(page, file("salaries.bin", randomBytes(900 * KIB)));
    await until("a piece is on its way back", () => release !== null);
    // It is as long as the page takes at most.
    await page.evaluate(() => {
      const own = setTimeout;
      globalThis.setTimeout = (act, wait, ...all) => own(act, wait === 3000 ? 60_000 : wait, ...all);
    });
    await page.locator("#account summary").click();
    await button(page, "Sign out").click();
    await button(dialog(page), "Leave").click();
    await until("they are being ended", () => page.evaluate(() => typeof endThem === "function"));
    release();
    await says(page, "salaries.bin", "It goes on once you have signed in again.");
    await page.evaluate(() => endThem());
    await page.waitForURL((url) => url.pathname === "/");
    const after = await page.evaluate(() => JSON.stringify({ ...sessionStorage }));
    check(!/salaries|workspace/.test(after), `there is still ${after}`);
  },

  // The browser of these tests keeps no pages in its memory, so it is only told that it did.
  async a_page_from_the_memory_of_the_browser_shows_no_names_after_signing_out(world) {
    const { id } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    const page = await world.context.newPage();
    // Nobody can tell a page that is only kept.
    await page.addInitScript(() => (globalThis.BroadcastChannel = class { postMessage() {} }));
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    const kept = () => page.evaluate(() => JSON.stringify({ ...sessionStorage }));
    const comeBack = () =>
      page.evaluate(() => {
        globalThis.isTheSame = true;
        dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
      });
    await comeBack();
    check(await page.evaluate(() => globalThis.isTheSame === true && document.documentElement.style.visibility === ""), "it was loaded again for nothing");
    const other = await world.context.newPage();
    await other.goto(`${world.way.origin}/terminal`);
    await other.locator("#account summary").click();
    await button(other, "Sign out").click();
    await other.waitForURL((url) => url.pathname === "/");
    check((await kept()).includes("secret-plans"), "it was told");
    await comeBack().catch(() => {});
    await sees(page, "You are not signed in.");
    check(await page.evaluate(() => globalThis.isTheSame !== true), "it is the page from before");
    check(!(await page.locator("body").innerText()).includes("secret-plans"), "a name is seen");
    check(!/secret-plans|workspace/.test(await kept()), `there is still ${await kept()}`);
  },

  async signing_out_works_with_a_full_storage(world) {
    const { id, page } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    const other = await world.context.newPage();
    await other.goto(`${world.way.origin}/terminal#files=${id}`);
    await press(other, "secret-plans");
    await isIn(other, "secret-plans");
    const kept = (one) => one.evaluate(() => JSON.stringify({ ...sessionStorage }));
    check((await kept(other)).includes("secret-plans"), "nothing was remembered");
    await page.evaluate(() => {
      Storage.prototype.setItem = () => {
        throw new DOMException("it is full", "QuotaExceededError");
      };
    });
    await page.locator("#account summary").click();
    await button(page, "Sign out").click();
    await page.waitForURL((url) => url.pathname === "/");
    check(!(await kept(page)).includes("secret-plans"), `there is still ${await kept(page)}`);
    await until("the other tab has heard it", async () => !(await kept(other)).includes("secret-plans"));
    // It knows that without a time too, once it comes back from the browser's memory.
    await other.evaluate(() => {
      globalThis.isTheSame = true;
      dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
    }).catch(() => {});
    await sees(other, "You are not signed in.");
    check(await other.evaluate(() => globalThis.isTheSame !== true), "it is the page from before");
  },

  async files_and_signing_out_work_without_storage(world) {
    const { id, page: other } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    await press(other, "secret-plans");
    await isIn(other, "secret-plans");
    const page = await world.context.newPage();
    await page.addInitScript(() => {
      const refuse = () => {
        throw new Error("it is switched off");
      };
      for (const name of ["localStorage", "sessionStorage"]) Object.defineProperty(globalThis, name, { get: refuse });
    });
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    await choose(page, file("a.txt", Buffer.from("a")));
    await until("it is there", () => existsSync(at("workspace/secret-plans/a.txt")));
    await page.locator("#account summary").click();
    await button(page, "Sign out").click();
    await page.waitForURL((url) => url.pathname === "/");
    await until("the other tab has heard it", async () => !(await other.evaluate(() => JSON.stringify({ ...sessionStorage }))).includes("secret-plans"));
    await page.goto(`${world.way.origin}/terminal`);
    await page.locator("#sign-in").click();
    await page.waitForURL((url) => url.pathname !== "/terminal");
  },

  // Where not even reading works.
  async signing_out_works_without_any_storage(world) {
    await begin(world);
    const page = await world.context.newPage();
    await page.addInitScript(() => {
      const refuse = () => {
        throw new Error("it is switched off");
      };
      for (const name of ["localStorage", "sessionStorage"]) Object.defineProperty(globalThis, name, { get: refuse });
    });
    await page.goto(`${world.way.origin}/admin`);
    await page.locator("#account summary").click();
    await button(page, "Sign out").click();
    await page.waitForURL((url) => url.pathname === "/");
  },

  // Such as one that was at the page of another service meanwhile.
  async a_tab_that_was_away_forgets_names_when_it_comes_back(world) {
    const { id, page } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    await page.goto(`${world.way.origin}/logo.svg`);
    const other = await world.context.newPage();
    await other.goto(`${world.way.origin}/terminal`);
    await other.locator("#account summary").click();
    await button(other, "Sign out").click();
    await other.waitForURL((url) => url.pathname === "/");
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await sees(page, "You are not signed in.");
    const after = await page.evaluate(() => JSON.stringify({ ...sessionStorage }));
    check(!/secret-plans|workspace/.test(after), `there is still ${after}`);
  },

  async an_upload_that_is_cancelled_too_late_says_so(world) {
    const { page } = await begin(world, () => put("workspace/b.txt", "old"));
    let release = null;
    // The file is there, and its answer comes later or never.
    let count = 0;
    world.way.meddle = (asked) => {
      if (!isPiece(asked)) return undefined;
      count += 1;
      // The one that asks what became of it is held back.
      return count === 1 ? () => new Promise(() => {}) : new Promise((done) => (release = done));
    };
    await drop(page, [{ name: "a.txt", text: "a" }]);
    await until("it is there", () => existsSync(at("workspace/a.txt")));
    await button(page, "Cancel: a.txt").click();
    await says(page, "a.txt", "It is being cancelled. Its last part was on its way already");
    await until("it is asked", () => release !== null);
    release();
    await says(page, "a.txt", "It was uploaded already, before it could be cancelled.");
    check(await upload(page, "a.txt").isVisible(), "nobody sees it");
    await shoot(page, "too-late");
    await button(page, "Close the uploads").click();

    // In place of another one.
    world.way.meddle = () => undefined;
    await drop(page, [{ name: "b.txt", text: "new" }]);
    await says(page, "b.txt", "It is there already");
    count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) === 1 ? () => new Promise(() => {}) : undefined);
    await answer(page, "b.txt", "Replace");
    await until("it is replaced", () => read("workspace/b.txt").toString() === "new");
    await button(page, "Cancel: b.txt").click();
    await says(page, "b.txt", "It was uploaded already, before it could be cancelled.");
    await button(page, "Close the uploads").click();

    // One that is not there after all goes.
    count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) === 1 ? "hang" : undefined);
    await drop(page, [{ name: "c.txt", text: "c" }]);
    await until("it is on its way", () => count === 1);
    await button(page, "Cancel: c.txt").click();
    await until("it is gone", async () => (await page.locator(".upload").count()) === 0);
    check(!existsSync(at("workspace/c.txt")), "it is there");
  },

  async a_picture_that_would_need_too_much_is_not_unpacked(world) {
    const head = (width, height) => {
      const bytes = Buffer.alloc(33);
      Buffer.from("89504e470d0a1a0a0000000d49484452", "hex").copy(bytes);
      bytes.writeUInt32BE(width, 16);
      bytes.writeUInt32BE(height, 20);
      return bytes;
    };
    const { page } = await begin(world, () => put("workspace/large.png", head(23_000, 23_000)));
    await page.evaluate(() => {
      globalThis.unpacked = 0;
      const own = createImageBitmap;
      globalThis.createImageBitmap = (...all) => ((unpacked += 1), own(...all));
    });
    const asked = await menu(page, "large.png");
    await button(asked, "View").click();
    await sees(page, "It cannot be shown: it has 23,000 by 23,000 pixels. At most 50 million are shown here, since a phone may have no memory for more. Download it instead.");
    check((await page.evaluate(() => unpacked)) === 0, "it was unpacked");
    await until("only the download is offered", async () => !(await asked.getByRole("button", { name: "View" }).isVisible()));
    await hasFocus(page, "Download");
    await shoot(page, "too-many-pixels");

    // What the browser itself makes, of each kind, and a GIF whose first picture is larger than it says.
    const found = await page.evaluate(async () => {
      const canvas = new OffscreenCanvas(300, 200);
      const context = canvas.getContext("2d");
      const sides = {};
      const look = async (name, fill, options) => {
        context.clearRect(0, 0, 300, 200);
        context.fillStyle = fill;
        context.fillRect(0, 0, 200, 200);
        const blob = await canvas.convertToBlob(options);
        if (blob.type !== options.type) throw new Error(`no ${options.type}`);
        sides[name] = sidesOf(new DataView(await blob.arrayBuffer()));
      };
      await look("png", "red", { type: "image/png" });
      await look("jpeg", "red", { type: "image/jpeg", quality: 0.5 });
      await look("webp", "red", { type: "image/webp", quality: 0.5 });
      await look("clear webp", "#f008", { type: "image/webp", quality: 0.5 });
      await look("lossless webp", "red", { type: "image/webp", quality: 1 });
      const two = (number) => [number & 255, number >> 8];
      const gif = [71, 73, 70, 56, 57, 97, ...two(10), ...two(10), 0x80, 0, 0, 0, 0, 0, 1, 1, 1, 0x21, 0xf9, 4, 0, 0, 0, 0, 0, 0x2c, ...two(0), ...two(0), ...two(300), ...two(200), 0];
      sides.gif = sidesOf(new DataView(new Uint8Array(gif).buffer));
      const opaque = new OffscreenCanvas(300, 200);
      opaque.getContext("2d", { alpha: false }).fillRect(0, 0, 300, 200);
      sides["plain webp"] = sidesOf(new DataView(await (await opaque.convertToBlob({ type: "image/webp", quality: 0.5 })).arrayBuffer()));
      sides.short = sidesOf(new DataView(new Uint8Array([0xff, 0xd8, 0xff]).buffer));
      return sides;
    });
    const { short, ...kinds } = found;
    check(short === null, "one that ends too soon has sides");
    for (const [kind, sides] of Object.entries(kinds)) check(String(sides) === "300,200", `${kind}: ${sides}`);
  },

  async signing_out_leaves_no_names_behind(world) {
    const { page } = await begin(world, () => mkdirSync(at("workspace/secret-plans")));
    await press(page, "secret-plans");
    await isIn(page, "secret-plans");
    world.way.meddle = (asked) => (isPiece(asked) ? "hang" : undefined);
    await drop(page, [{ name: "salaries.txt" }, { name: "b.txt" }]);
    const kept = () => page.evaluate(() => JSON.stringify({ ...sessionStorage }));
    await until("they are remembered", async () => /salaries.*b\.txt/.test(await kept()) && (await kept()).includes("secret-plans"));
    await page.locator("#account summary").click();
    await button(page, "Sign out").click();
    await button(dialog(page), "Leave").click();
    await page.waitForURL((url) => url.pathname === "/");
    const after = await kept();
    check(!/salaries|secret-plans/.test(after), `there is still ${after}`);
  },

  async a_terminal_has_a_name_on_a_narrow_phone(world) {
    const { id } = await begin(world);
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "shop-server", kind: "bash" });
    const phone = await world.context.browser().newContext(devices["Pixel 7"]);
    const page = await phone.newPage();
    await page.setViewportSize({ width: 360, height: 740 });
    await page.goto(`${world.way.origin}/terminal#terminal=${id}/${terminal.id}`);
    await attach(page);
    const name = await page.locator("#title").evaluate((one) => [one.textContent, one.getBoundingClientRect().width]);
    check(name[0].length > 0 && name[1] >= 40, `the name has ${name}`);
    const status = await page.locator("#status").boundingBox();
    check(status.width <= 12, `"Attached." takes ${status.width}`);
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/files-terminal-360.png` });
    await phone.close();
  },

  async a_phone_on_its_side_shows_the_list(world) {
    const { id } = await begin(world, () => {
      for (let one = 10; one < 40; one += 1) put(`workspace/f${one}`);
    });
    const phone = await world.context.browser().newContext({ ...devices["Pixel 7"], viewport: { width: 740, height: 360 } });
    const page = await phone.newPage();
    await page.goto(`${world.way.origin}/terminal`);
    const link = page.getByRole("link", { name: "Files of box" });
    await link.waitFor();
    check((await link.getAttribute("target")) !== "", "there is no tab of its own on a wide screen");
    await page.setViewportSize({ width: 360, height: 740 });
    await until("it opens here", async () => (await link.getAttribute("target")) === "");
    await page.setViewportSize({ width: 740, height: 360 });
    await until("it opens in a tab again", async () => (await link.getAttribute("target")) !== "");
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await page.reload();
    await entry(page, "f10").waitFor();
    // Those that can be seen as a whole.
    const seen = () =>
      page.evaluate(() => {
        const panel = document.querySelector(".uploads");
        const end = panel.hidden ? innerHeight : panel.getBoundingClientRect().top;
        return [...document.querySelectorAll(".entry")].filter((one) => one.getBoundingClientRect().bottom <= end).length;
      });
    const shot = (name) => process.env.SHOTS && page.screenshot({ path: `${process.env.SHOTS}/files-side-${name}.png` });
    await shot("list");
    check((await seen()) >= 3, `${await seen()} entries are seen`);
    world.way.meddle = (asked) => (isPiece(asked) ? "hang" : undefined);
    await drop(page, [{ name: "a.txt" }, { name: "b.txt" }]);
    await upload(page, "a.txt").waitFor();
    await shot("uploads");
    check((await seen()) >= 1, `${await seen()} entries are seen beside the uploads`);
    // With the keyboard open there is about this much.
    await menu(page, "f10");
    await dialog(page).getByRole("button", { name: "Rename", exact: true }).tap();
    await dialog(page).getByLabel("New name").waitFor();
    await page.setViewportSize({ width: 740, height: 190 });
    await shot("rename");
    const end = await button(dialog(page), "Rename").evaluate((one) => one.getBoundingClientRect().bottom);
    check(end <= 190, `the button ends at ${end}`);
    await phone.close();
  },

  async what_goes_wrong_says_what_to_do(world) {
    const { page } = await begin(world, () => {
      put("workspace/a.txt");
      mkdirSync(at("workspace/shop"));
    });
    const fails = (what, status, body = {}) => (world.way.meddle = ({ path }) => (path.endsWith(`/files/${what}`) ? { status, body } : undefined));
    fails("list", 502);
    await button(page, "Refresh").click();
    await sees(page, "The service answered 502. Press Refresh in a moment.");
    fails("list", 500, { error: "the system could not do this; try again in a moment", code: "failed" });
    await button(page, "Refresh").click();
    await sees(page, "The system could not do this; try again in a moment.");
    world.way.meddle = () => undefined;
    fails("download", 502);
    await menu(page, "a.txt");
    await button(dialog(page), "View").click();
    await sees(page, "It cannot be shown: the service answered 502. Try again in a moment.");
    fails("rename", 503);
    await button(dialog(page), "Rename").click();
    const named = async (name, text) => {
      await dialog(page).getByLabel("New name").fill(name);
      await button(dialog(page), "Rename").click();
      await sees(page, text);
    };
    await named("b.txt", "It was not renamed: the service answered 503. Try again in a moment.");
    world.way.meddle = () => undefined;
    await named("a/b", "It was not renamed: a name cannot have a slash (/) in it.");
    await named("..", "It was not renamed: a name cannot be only one or two dots.");
    await named("a​b", "It was not renamed: this name has a character in it that nobody sees, and that is not allowed; type the name anew.");
    await dialog(page).getByRole("button", { name: "Cancel", exact: true }).click();
    await closed(page);
    check(/1 byte$/.test(await page.locator(".entries tr", { hasText: "a.txt" }).locator(".of-size").textContent()), "a small file has another size");

    // Whoever only hears the page is told that an upload waits, and that it goes on.
    await page.evaluate(() => {
      globalThis.heard = [];
      new MutationObserver(() => heard.push(document.querySelector(".uploads > .unheard").textContent)).observe(document.querySelector(".uploads > .unheard"), { childList: true });
    });
    let count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) === 2 ? { status: 503, body: { error: "the service is busy with other files", code: "all_running" } } : undefined);
    await choose(page, file("up.bin", randomBytes(900 * KIB)));
    await until("it is there", () => existsSync(at("workspace/up.bin")));
    await until("all of it was said", async () => {
      const heard = await page.evaluate(() => heard.join(" "));
      return /up\.bin: The service is busy with other files\. It goes on by itself\..*up\.bin goes on\./.test(heard);
    });
  },

  async a_double_click_opens_one_folder(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/a/b/c"), { recursive: true });
      put("workspace/a/b/c/file.txt");
    });
    await entry(page, "a").waitFor();
    await canClick(page);
    // The second click comes as soon as there is something else.
    await page.evaluate(async () => {
      const click = () => document.querySelector(".entry").dispatchEvent(new MouseEvent("click", { bubbles: true, detail: 1 }));
      const drawn = filesDrawnAt;
      click();
      while (filesDrawnAt === drawn) await new Promise((done) => new MutationObserver((_, one) => (one.disconnect(), done())).observe(document.querySelector(".entries"), { childList: true, subtree: true }));
      // As if no time had gone by, however slow this computer is.
      filesDrawnAt = performance.now();
      click();
    });
    await isIn(page, "a");
    check(asks(world.way, "list") === 2, "it opened another one");
    await press(page, "b");
    await isIn(page, "b");
  },

  async a_large_folder_comes_in_parts(world) {
    const all = Array.from({ length: 1100 }, (_, one) => `f${String(one).padStart(4, "0")}`);
    const { page } = await begin(world, () => {
      for (const one of all) put(`workspace/${one}`, "");
      for (let one = 100; one < 700; one += 1) mkdirSync(at(`home/claude/d${one}`));
    });
    const has = (count) => until(`${count} are shown`, async () => (await page.locator(".entry").count()) === count);
    await has(500);
    await sees(page, "500 are shown.");
    await button(page, "Show more").click();
    await has(1000);
    await hasFocus(page, "f0500");
    // They belong to another state of the folder: all are asked for again.
    put("workspace/f0000a", "");
    await button(page, "Show more").click();
    await has(1101);
    check((await names(page))[1] === "f0000a", "the parts do not belong together");
    check(!(await page.getByRole("button", { name: "Show more" }).isVisible()), "there is more");
    // The way back leads to the same place in it.
    await button(page, "Go to /home/claude").click();
    await has(500);
    await button(page, "Show more").click();
    await has(600);
    await press(page, "d650");
    await isIn(page, "d650");
    await page.goBack();
    await has(600);
    await hasFocus(page, "d650");
    await press(page, "d650");
    await isIn(page, "d650");
    await page.locator(".crumb", { hasText: "claude" }).click();
    await has(600);
    await hasFocus(page, "d650");
  },

  async a_file_is_shown_without_being_run(world) {
    const picture = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP8z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==", "base64");
    const { page } = await begin(world, () => {
      put("workspace/page.html", '<script>document.title = "run"</script>\n<img src=x onerror="document.title=1">');
      put("workspace/turned.txt", "a\u202eb\u0007c\u200bd\u{e0041}\n\u2764\ufe0f \u0645\u06cc\u200c\u062e\n");
      put("workspace/harmless", "x");
      symlinkSync("deep/.env", at("workspace/notes"));
      put("workspace/dot.png", picture);
      put("workspace/none.png", "no picture");
      put("workspace/data.bin", Buffer.from([0, 1, 2]));
      put("workspace/.env", "KEY=x");
      put("workspace/large.txt", "x".repeat(KIB * KIB + 1));
      put("workspace/empty.txt", "");
    });
    const view = async (name) => {
      const asked = await menu(page, name);
      await button(asked, "View").click();
      return asked;
    };
    const content = page.locator(".viewer .content");
    const close = async () => {
      await dialog(page).getByRole("button", { name: "Close", exact: true }).click();
      await closed(page);
    };
    await view("page.html");
    await until("it is seen as text", async () => (await content.textContent()).startsWith("<script>"));
    check((await page.title()).startsWith("Files of box"), "it was run");
    check((await content.locator("script, img").count()) === 0, "it is a part of the page");
    await shoot(page, "view");
    await close();
    check((await focused(page)) === "\u22ef", "the focus is lost");
    await view("turned.txt");
    await until("what nobody sees is marked", async () => (await content.textContent()) === "a\ufffdb\ufffdc\ufffdd\ufffd\n\u2764\ufe0f \u0645\u06cc\u200c\u062e\n");
    await close();
    await view("dot.png");
    await until("it is drawn", async () => (await content.locator("canvas").getAttribute("aria-label")) === "dot.png, 2 by 2 pixels");
    await close();
    for (const [name, text] of [["none.png", "It cannot be shown: it is no picture that this browser knows."], ["data.bin", "It cannot be shown: it is no text. Download it instead."]]) {
      await view(name);
      await sees(page, text);
      await close();
    }
    await view("empty.txt");
    await sees(page, "This file is empty.");
    await close();

    const large = await menu(page, "large.txt");
    await sees(page, "It is too large to be shown here, where at most 1.0 MB are.");
    check(!(await large.getByRole("button", { name: "View" }).isVisible()), "it offers to show it");
    await close();

    // One question before what may be a secret, also behind a link with another name.
    const before = asks(world.way, "download");
    await view("notes");
    await sees(page, "By its name or folder, there may be a key or a password in it.");
    check(asks(world.way, "download") === before, "it was got without a question");
    await close();
    const secret = await view(".env");
    await sees(page, "By its name or folder, there may be a key or a password in it.");
    check(asks(world.way, "download") === before, "it was got without a question");
    await until("somebody has read it", async () => {
      const again = secret.getByRole("button", { name: "View all the same" });
      if (await again.isVisible()) await again.click();
      await pause(TOO_SOON);
      return (await content.count()) === 1;
    });
    check((await content.textContent()) === "KEY=x", "it is not shown");
  },

  async a_file_is_downloaded(world) {
    const content = randomBytes(300 * KIB);
    const { page } = await begin(world, () => {
      put('workspace/a "b" \u00fc.bin', content);
      put("workspace/b.txt");
    });
    const asked = await menu(page, 'a "b" \u00fc.bin');
    const coming = page.waitForEvent("download");
    await button(asked, "Download").click();
    const download = await coming;
    check(download.suggestedFilename().endsWith("\u00fc.bin"), `it is called ${download.suggestedFilename()}`);
    check(readFileSync(await download.path()).equals(content), "it is another file");
    await sees(page, "now. You can go on here meanwhile.");
    await closed(page);

    // What is wrong is said where it was asked for, and it can be tried again.
    world.way.meddle = ({ path }) =>
      path.endsWith("/files/download") ? { status: 409, body: { error: "two downloads are running; wait for one, or cancel it", code: "two_running" } } : undefined;
    const other = await menu(page, "b.txt");
    await button(other, "Download").click();
    await sees(page, "It cannot be downloaded: two downloads are running; wait for one, or cancel it.");
    world.way.meddle = () => undefined;
    const again = page.waitForEvent("download");
    await button(other, "Download").click();
    await again;
  },

  async a_folder_is_downloaded_as_a_zip(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/shop/src"), { recursive: true });
      put("workspace/shop/a.txt", "hello");
      symlinkSync("a.txt", at("workspace/shop/link"));
      symlinkSync("shop", at("workspace/current"));
      put("workspace/file");
    });
    const packs = "Download as .zip";
    // As a download comes, without a proxy that waits for all of it.
    world.way.pipes = ({ method, url }) => method === "GET" && url.includes("/files/zip");
    const get = async (name, before = () => {}) => {
      const asked = await menu(page, name);
      const coming = page.waitForEvent("download");
      await before(asked);
      await button(asked, packs).click();
      return coming;
    };
    const download = await get("shop");
    check(download.suggestedFilename() === "shop.zip", `it is called ${download.suggestedFilename()}`);
    check((await download.failure()) === null, "it failed");
    const zip = readFileSync(await download.path());
    check(zip.includes("shop/a.txt") && zip.includes("What is not in this zip.txt") && zip.includes("PK\x05\x06"), "it is no zip of it");
    await closed(page);
    await sees(page, "Your browser downloads shop.zip now: 2 files and folders with 5 bytes, which are packed on the way.");
    await sees(page, "What is left out, such as links, is named in a list in the zip.");
    await shoot(page, "zip-comes");
    // Of a link the folder where it leads, with the name of the link.
    check((await get("current")).suggestedFilename() === "current.zip", "a link gives something else");
    const single = await menu(page, "file");
    check(!(await single.getByRole("button", { name: packs }).isVisible()), "a file can be packed");
    await button(single, "Close").click();

    // One that breaks off is shown as failed, and not as done.
    put("workspace/shop/z");
    world.way.meddle = ({ method, path }) =>
      method === "POST" && path.endsWith("/files/zip")
        ? (text) => {
            truncateSync(at("workspace/shop/z"), 5 * 1024 ** 3);
            return text;
          }
        : undefined;
    const broken = await get("shop");
    check((await broken.failure()) !== null, "nobody sees that it is not whole");
    await sees(page, "If your browser says that it failed, nothing of it can be used: download it anew.");

    // By now it is too large.
    const large = await menu(page, "shop");
    await button(large, packs).click();
    await sees(
      page,
      "It cannot be downloaded: this folder is too large: at most 4 GB can be downloaded as a zip; choose a folder inside it. The largest in it is the file z, which can be downloaded by itself.",
    );
    truncateSync(at("workspace/shop/z"), 17 * 1024 ** 3);
    await button(large, packs).click();
    await sees(page, "The largest in it is the file z, which is too large to be downloaded here.");
    world.way.meddle = ({ path }) =>
      path.endsWith("/files/zip") ? { status: 409, body: { error: "this folder has too much in it", code: "too_many", largest: "node_modules" } } : undefined;
    await button(large, packs).click();
    await sees(page, "It cannot be downloaded: this folder has too much in it. Most of it is in node_modules.");
    await shoot(page, "zip-too-large");
    await button(large, "Close").click();
  },

  async keys_in_a_folder_are_asked_about_before_it_is_packed(world) {
    const { page } = await begin(world, () => {
      mkdirSync(at("workspace/shop/certs"), { recursive: true });
      put("workspace/shop/.env", "KEY=x");
      put("workspace/shop/certs/server.pem", "x");
      put("workspace/shop/a.txt");
      mkdirSync(at("workspace/late"));
      put("workspace/late/a.txt");
      mkdirSync(at("workspace/one"));
      for (let number = 10; number < 33; number += 1) put(`workspace/one/${number}.key`);
      mkdirSync(at("workspace/single"));
      put("workspace/single/id_rsa");
    });
    const gets = () => world.way.asked.filter(({ method, path }) => method === "GET" && path.includes("/files/zip")).length;
    const got = async (asked, answer) => {
      const coming = page.waitForEvent("download");
      await until("somebody has read it", async () => {
        const one = asked.getByRole("button", { name: answer });
        if (await one.isVisible()) await one.click();
        await pause(TOO_SOON);
        return !(await asked.isVisible());
      });
      return readFileSync(await (await coming).path());
    };
    // Nobody was asked about one that is written only after the count.
    world.way.meddle = ({ method, path }) =>
      method === "POST" && path.endsWith("/files/zip")
        ? (text) => {
            put("workspace/late/.env", "KEY=x");
            return text;
          }
        : undefined;
    const late = await menu(page, "late");
    const lateComes = page.waitForEvent("download");
    await button(late, "Download as .zip").click();
    const zip = readFileSync(await (await lateComes).path());
    check(zip.includes("late/a.txt") && !zip.includes("late/.env") && zip.includes("What is not in this zip.txt"), "a key came without a question");
    world.way.meddle = () => undefined;
    await closed(page);

    const asked = await menu(page, "shop");
    // The second press of a double click comes just when the question does.
    await page.evaluate(() => {
      new MutationObserver((_, observer) => {
        const button = [...document.querySelectorAll("dialog button")].find((one) => one.textContent === "Leave them out");
        if (!button) return;
        observer.disconnect();
        button.click();
        window.wasPressed = true;
      }).observe(document.body, { childList: true, subtree: true });
    });
    await button(asked, "Download as .zip").click();
    await sees(page, "By their names or folders, 2 files in it may have a key or a password in them. A download leaves a copy on this device.");
    const names = await asked.getByRole("listitem").allTextContents();
    check(names.join() === ".env,certs/server.pem", names.join());
    await hasFocus(page, "Leave them out");
    check(await page.evaluate(() => window.wasPressed), "nothing was pressed");
    check((await asked.isVisible()) && gets() === 1, "it came without an answer");
    await shoot(page, "zip-keys");
    const without = await got(asked, "Leave them out");
    check(without.includes("shop/a.txt") && !without.includes("shop/.env") && !without.includes("server.pem"), "a key is in it");
    await sees(page, "is named in a list in the zip");
    const again = await menu(page, "shop");
    await button(again, "Download as .zip").click();
    const all = await got(again, "Download all of it");
    check(all.includes("shop/.env") && all.includes("shop/certs/server.pem"), "it is not all of it");
    check(gets() === 3, `${gets()} were asked for`);

    const many = await menu(page, "one");
    await button(many, "Download as .zip").click();
    await sees(page, "By their names or folders, 23 files");
    check((await many.getByRole("listitem").count()) === 21, "too many names are said");
    await sees(page, "and 3 more");
    await button(many, "Close").click();
    const single = await menu(page, "single");
    await button(single, "Download as .zip").click();
    await sees(page, "By its name or folder, one file in it may have a key or a password in it.");
    await button(single, "Close").click();
    check(gets() === 3, "one came although it was closed");

    world.way.meddle = ({ path }) => (path.endsWith("/files/list") ? (text) => JSON.stringify({ ...JSON.parse(text), allowed: "upload" }) : undefined);
    await button(page, "Refresh").click();
    await sees(page, "The settings let files be uploaded here, and nothing be viewed or downloaded.");
    const upload = await menu(page, "shop");
    await sees(page, "The settings do not let it be downloaded here.");
    check(!(await upload.getByRole("button", { name: "Download as .zip" }).isVisible()), "it offers what cannot be done");
  },

  async files_are_uploaded_in_pieces(world) {
    const { page } = await begin(world);
    await sees(page, "This folder is empty.");
    const large = randomBytes(2 * KIB * KIB + 12345);
    await choose(page, [file("large.bin", large), file("empty.txt", Buffer.alloc(0)), file("small.txt", Buffer.from("hello"))]);
    await shows(page, "empty.txt", "large.bin", "small.txt");
    check(read("workspace/large.bin").equals(large), "it is another file");
    check(read("workspace/small.txt").toString() === "hello" && read("workspace/empty.txt").length === 0, "the small ones are others");
    await sees(page, "3 files uploaded");
    const sent = pieces(world.way).filter(({ name }) => name === "large.bin");
    check(sent.reduce((all, { length }) => all + length, 0) === large.length, "a part of it was sent twice");
    check(sent[0].length === 128 * KIB && sent.some(({ length }) => length === 512 * KIB), JSON.stringify(sent));
    // Those that go in one piece need no question before it, once one was asked.
    check(asks(world.way, "uploads") === 1, `it asked ${asks(world.way, "uploads")} times`);
    await button(page, "Close the uploads").click();
    await until("the uploads are gone", async () => !(await page.locator(".uploads").isVisible()));
    check((await focused(page)) === "title", "the focus is lost");
  },

  async uploads_that_are_finished_are_one_line(world) {
    const { page } = await begin(world, () => {
      for (let one = 10; one < 50; one += 1) put(`workspace/old ${one}`);
      put("workspace/b.txt", "old");
    });
    await entry(page, "old 49").waitFor();
    const panel = page.locator(".uploads");
    const height = () => panel.evaluate((one) => one.getBoundingClientRect().height);
    const halves = async (what) => {
      for (const [width, height] of [[1280, 800], [390, 844], [320, 568], [844, 390]]) {
        await page.setViewportSize({ width, height });
        const most = await panel.evaluate((one) => one.getBoundingClientRect().height / innerHeight);
        check(most <= 0.51, `${what}: it covers ${most} of ${width} x ${height}`);
      }
      await page.setViewportSize({ width: 1280, height: 800 });
    };
    // It is open while something waits for an answer.
    const names = Array.from({ length: 12 }, (_, one) => `new ${one}`);
    await drop(page, ["b.txt", ...names].map((name) => ({ name, text: "newer" })));
    await until("the others are there", () => names.every((name) => existsSync(at(`workspace/${name}`))));
    await says(page, "b.txt", "It is there already");
    await until("they are done", async () => (await page.locator('.upload[data-state="done"]').count()) === 12);
    check(await upload(page, "b.txt").isVisible(), "the question is not seen");
    check(!(await button(page, "Show the uploads").isVisible()), "it can be closed over a question");
    await halves("with a question");
    // The second of two quick clicks is for nothing that was behind it.
    await canClick(page);
    await pause(TOO_SOON);
    const opened = await page.evaluate(() => {
      const click = (one) => one.dispatchEvent(new MouseEvent("click", { detail: 1, bubbles: true }));
      click([...document.querySelectorAll(".upload button")].find((one) => one.ariaLabel === "Skip: b.txt"));
      const isShort = document.querySelector(".uploads").classList.contains("is-short");
      click(document.querySelector(".entry"));
      return [isShort, document.querySelector("dialog[open]") !== null];
    });
    check(opened.join() === "true,false", `it is short, and something was opened: ${opened}`);
    await sees(page, "12 files uploaded, 1 left out");
    check(!(await upload(page, "b.txt").isVisible()) && (await height()) < 90, `it has ${await height()}`);
    check((await focused(page)) !== "BODY", "the focus is lost");
    await shoot(page, "finished");
    await page.setViewportSize({ width: 390, height: 844 });
    check((await height()) < 90, `it has ${await height()} on a phone`);
    await page.setViewportSize({ width: 1280, height: 800 });

    // Whoever wants to see them can.
    await button(page, "Show the uploads").click();
    await upload(page, "b.txt").waitFor();
    check((await button(page, "Hide the uploads").getAttribute("aria-expanded")) === "true", "it does not say that it is open");
    await halves("with all of them");
    await button(page, "Hide the uploads").click();
    await until("it is one line again", async () => !(await upload(page, "b.txt").isVisible()));

    // The next one opens it, and stays if it fails.
    world.way.meddle = (asked) => (isPiece(asked) ? { status: 403, body: { error: "you may not write here", code: "may_not_write" } } : undefined);
    await drop(page, [{ name: "c.txt" }]);
    await says(page, "c.txt", "You may not write here.");
    check(await upload(page, "c.txt").isVisible(), "the failure is not seen");
    await button(page, "Remove: c.txt").click();
    await until("it is one line once more", async () => (await page.locator(".uploads h2").textContent()) === "12 files uploaded, 1 left out");

    // What is wrong with a choice is seen too, and can be closed.
    await drop(page, Array.from({ length: 201 }, (_, one) => ({ name: `f${one}` })));
    await sees(page, "These are 201 files.");
    check((await page.locator(".uploads h2").textContent()) === "Uploads", "it is one line, though something is wrong");
    await button(page, "Close the uploads").click();
    await until("it is gone", async () => !(await panel.isVisible()));
    check((await focused(page)) === "title", "the focus is lost");
  },

  async the_path_is_short_and_says_what_is_at_the_top(world) {
    const { page } = await begin(world, () => mkdirSync(at("workspace/shop")));
    await press(page, "shop");
    await isIn(page, "shop");
    const said = await page.locator(".crumbs li").allTextContents();
    check(said.join(" / ") === "Top folder / workspace / shop", said.join());
    const room = () =>
      page.evaluate(() => {
        const [above, path, below] = ["#title", ".crumbs", ".folder > .actions"].map((one) => document.querySelector(one).getBoundingClientRect());
        return [path.top - above.bottom, path.height, below.top - path.bottom, path.right - innerWidth].map(Math.round);
      });
    for (const [width, height] of [[1280, 800], [390, 844], [320, 568]]) {
      await page.setViewportSize({ width, height });
      const [above, high, below, out] = await room();
      check(above <= 28 && high <= 44 && below <= 12 && out <= 0, `${width}: ${[above, high, below, out]}`);
    }
    await button(page, "Top folder").click();
    await isIn(page, "Top folder");
  },

  async pieces_are_small_while_somebody_types(world) {
    const { page } = await begin(world);
    // A slow computer is not to look like a slow line, on which they are small as well.
    await page.evaluate(() => {
      const [now, send] = [performance.now.bind(performance), window.fetch.bind(window)];
      let onTheWay = 0;
      performance.now = () => now() - onTheWay;
      window.fetch = async (path, options) => {
        const began = now();
        try {
          return await send(path, options);
        } finally {
          if (options?.method === "PUT") onTheWay += now() - began;
        }
      };
    });
    let isTyping = true;
    world.way.meddle = ({ path }) => (path.endsWith("/files/uploads") ? (text) => JSON.stringify({ ...JSON.parse(text), typing: isTyping }) : undefined);
    const content = randomBytes(300 * KIB);
    await choose(page, file("a.bin", content));
    await shows(page, "a.bin");
    const sent = pieces(world.way);
    check(sent.length === 10 && sent.every(({ length }) => length <= 32 * KIB), JSON.stringify(sent));
    check(read("workspace/a.bin").equals(content), "it is another file");
    isTyping = false;
    await choose(page, file("b.bin", content));
    await shows(page, "a.bin", "b.bin");
    const later = pieces(world.way).slice(10);
    check(later.length < 5, JSON.stringify(later));
  },

  async pieces_are_small_on_a_slow_line(world) {
    const id = await world.create("box");
    const page = await world.open("", true);
    // Its time goes on only when a piece is under way.
    await page.clock.pauseAt(Date.now() + 3_600_000);
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await page.reload();
    await page.locator(".crumb").first().waitFor();
    let takes = 6000;
    let refuses = false;
    world.way.meddle = async (asked) => {
      if (!isPiece(asked)) return undefined;
      if (refuses && pieces({ asked: [asked] })[0].length > 32 * KIB) {
        return { status: 408, body: { error: "the request took too long" } };
      }
      await page.clock.runFor(takes);
      return undefined;
    };
    const chooser = page.waitForEvent("filechooser");
    await page.clock.runFor(1000);
    await page.getByRole("button", { name: "Upload files" }).click();
    await (await chooser).setFiles(file("a.bin", randomBytes(1000 * KIB)));
    await until("it has come", () => existsSync(at("workspace/a.bin")));
    const sizes = pieces(world.way).map(({ length }) => length / KIB);
    check(sizes[0] === 128 && sizes.slice(1, -1).every((size) => size === 32), sizes.join());
    // Quick ones make them larger again, but not at once.
    takes = 10;
    const before = pieces(world.way).length;
    await page.locator('.upload[data-state="done"]').waitFor({ state: "attached" });
    await drop(page, [{ name: "b.bin", text: "x".repeat(900 * KIB) }]);
    await until("it has come too", () => existsSync(at("workspace/b.bin")));
    const later = pieces(world.way).slice(before).map(({ length }) => length / KIB);
    check(later.slice(0, 10).every((size) => size === 32) && later[10] === 128, later.join());
    // One that is refused for its time is sent as a smaller one. (Chromium itself sends it once
    // more as it was.)
    await until("both are there", async () => (await page.locator('.upload[data-state="done"]').count()) === 2);
    refuses = true;
    const third = pieces(world.way).length;
    await drop(page, [{ name: "c.bin", text: "x".repeat(300 * KIB) }]);
    await says(page, "c.bin", "It goes on by itself.");
    await page.clock.runFor(2000);
    await until("it has come at last", () => existsSync(at("workspace/c.bin")));
    const last = pieces(world.way).slice(third).map(({ length }) => length / KIB);
    check(last[0] === 128 && last.slice(last.lastIndexOf(128) + 1, -1).every((size) => size === 32), last.join());
  },

  async pieces_are_large_on_a_quick_line_only(world) {
    const id = await world.create("box");
    const page = await world.open("", true);
    // Its time goes on only when a piece is under way.
    await page.clock.pauseAt(Date.now() + 3_600_000);
    await page.goto(`${world.way.origin}/terminal#files=${id}`);
    await page.reload();
    await page.locator(".crumb").first().waitFor();
    let takes = 200;
    let isTyping = false;
    let most = Infinity;
    let isCut = false;
    let hasCut = false;
    world.way.meddle = async (asked) => {
      if (!isPiece(asked)) return undefined;
      const [{ length }] = pieces({ asked: [asked] });
      if (length > most && isCut) {
        hasCut = true;
        return "cut";
      }
      if (length > most) return { status: 413, body: "<html>413 Request Entity Too Large</html>" };
      await page.clock.runFor(takes);
      return (text) => JSON.stringify({ ...JSON.parse(text), typing: isTyping });
    };
    const send = async (name, size) => {
      const before = pieces(world.way).length;
      const content = randomBytes(size * KIB);
      await page.locator('.folder input[type="file"]').first().setInputFiles(file(name, content));
      await until(`${name} is there`, async () => {
        // For the rest after a fault, and only then: a piece that is under way on a slow computer
        // would seem slow to the page.
        if (hasCut && (await upload(page, name).textContent()).includes("It goes on by itself.")) await page.clock.runFor(1000);
        return existsSync(at(`workspace/${name}`));
      });
      await until("the page knows it", async () => /Uploaded|done/.test(await upload(page, name).getAttribute("data-state")));
      check(read(`workspace/${name}`).equals(content), "it is another file");
      return pieces(world.way).slice(before).map(({ length }) => length / KIB);
    };
    const first = await send("a.bin", 5000);
    check(first.slice(0, 6).join() === "128,128,512,512,992,992", first.join());
    // From the next piece on, once somebody types, and back again.
    isTyping = true;
    const typed = await send("b.bin", 1200);
    check(typed[0] === 992 && typed.slice(1, -1).every((size) => size === 32), typed.join());
    isTyping = false;
    // A key would have to wait for these.
    takes = 600;
    const slower = await send("c.bin", 3000);
    check(slower.filter((size) => size > 512).length <= 1 && slower.includes(512), slower.join());
    takes = 300;
    const middle = await send("d.bin", 3000);
    check(middle.every((size) => size <= 512) && middle.includes(512), middle.join());
    // A proxy that lets less pass.
    [takes, most] = [100, 600 * KIB];
    const refused = await send("e.bin", 4000);
    check(refused.filter((size) => size > 512).length === 1, refused.join());
    check(!(await send("f.bin", 4000)).some((size) => size > 512), "it is tried again and again");
    // One that ends the connection without a word. (Chromium itself sends it again
    // on each connection that it has.)
    isCut = true;
    await page.reload();
    await page.locator(".crumb").first().waitFor();
    let failed = 0;
    page.on("requestfailed", (request) => (failed += request.method() === "PUT" ? 1 : 0));
    const cut = await send("g.bin", 4000);
    check(failed === 1 && cut.includes(992), `${failed} failed: ${cut.join()}`);
  },

  async a_file_that_is_there_is_asked_about(world) {
    const { page } = await begin(world, () => {
      for (const name of ["a.txt", "b.txt", "c.txt"]) put(`workspace/${name}`, "old");
      utimesSync(at("workspace/a.txt"), 1_700_000_000, 1_700_000_000);
      mkdirSync(at("workspace/d.txt"));
    });
    await shows(page, "d.txt", "a.txt", "b.txt", "c.txt");
    await drop(page, ["a.txt", "b.txt", "c.txt", "d.txt"].map((name) => ({ name, text: "newer" })));
    for (const name of ["a.txt", "b.txt", "c.txt"]) await says(page, name, "It is there already");
    const words = await upload(page, "a.txt").locator(".seen").textContent();
    check(/: 3 bytes, changed .*2023.*Yours: 5 bytes, changed .*2026/.test(words), words);
    await says(page, "d.txt", "cannot be replaced: a folder.");
    check(!(await upload(page, "d.txt").getByRole("button", { name: /^Replace/ }).isVisible()), "a folder could be replaced");
    check(read("workspace/a.txt").toString() === "old", "it was replaced without a question");
    await shoot(page, "asks");

    await answer(page, "a.txt", "Replace");
    await until("it is replaced", () => read("workspace/a.txt").toString() === "newer");
    await answer(page, "b.txt", "Keep both");
    await until("both are there", () => existsSync(at("workspace/b (2).txt")));
    check(read("workspace/b.txt").toString() === "old" && read("workspace/b (2).txt").toString() === "newer", "one took the place of the other");
    await answer(page, "d.txt", "Skip");
    await says(page, "d.txt", "Left out.");
    // It is another one than the one that somebody has read about.
    put("workspace/c.txt", "somebody else's");
    await answer(page, "c.txt", "Replace");
    await until("it is asked again", async () => (await upload(page, "c.txt").locator(".seen").textContent()).includes("It is there already"));
    check(read("workspace/c.txt").toString() === "somebody else's", "what nobody has seen was replaced");
    await answer(page, "c.txt", "Replace");
    await until("now it is replaced", () => read("workspace/c.txt").toString() === "newer");
    check(statSync(at("workspace/d.txt")).isDirectory(), "the folder is gone");
    await shows(page, "d.txt", "a.txt", "b (2).txt", "b.txt", "c.txt");
  },

  async the_same_answer_goes_for_the_others(world) {
    const { page } = await begin(world, () => {
      for (const name of ["a", "b", "c"]) put(`workspace/${name}`, "old");
      mkdirSync(at("workspace/d"));
    });
    await shows(page, "d", "a", "b", "c");
    const all = ["a", "b", "c", "d", "e"].map((name) => ({ name, text: "newer" }));
    await drop(page, all);
    await says(page, "d", "cannot be replaced");
    await until("the new one is there", () => existsSync(at("workspace/e")));
    await upload(page, "a").getByLabel("Do the same with the other 3 files if they are there already").check();
    // Nobody has seen this one, so the answer does not go for it.
    const sent = () => pieces(world.way).filter(({ name }) => name === "c").length;
    const before = sent();
    put("workspace/c", "somebody else's");
    await answer(page, "a", "Replace");
    await until("the others are replaced", () => ["a", "b"].every((name) => read(`workspace/${name}`).toString() === "newer"));
    await until("it was tried", () => sent() > before);
    await upload(page, "c").getByRole("button", { name: "Replace: c" }).waitFor();
    check(read("workspace/c").toString() === "somebody else's", "what nobody has seen was replaced");
    await answer(page, "c", "Replace");
    await until("now it is replaced too", () => read("workspace/c").toString() === "newer");
    await says(page, "d", "cannot be replaced");
    await answer(page, "d", "Keep both");
    await until("it has another name", () => existsSync(at("workspace/d (2)")));
    // It goes only for those that were chosen together.
    await button(page, "Close the uploads").click();
    await drop(page, [{ name: "a", text: "again" }]);
    await says(page, "a", "It is there already");
    check(read("workspace/a").toString() === "newer", "it was replaced without a question");
  },

  async an_upload_goes_on_after_a_cut(world) {
    const { page } = await begin(world);
    const content = randomBytes(1500 * KIB);
    // What happens to each piece, one after the other. The answer to one is lost: it has arrived.
    const happens = [undefined, "lose", { status: 503, body: { error: "the system is not connected", code: "not_connected" } }, { status: 400, body: { error: "a piece did not arrive", code: "damaged" } }, { status: 429, headers: { "retry-after": "1" }, body: { error: "too many" } }, { status: 502, body: {} }];
    world.way.meddle = (asked) => (isPiece(asked) ? happens.shift() : undefined);
    await choose(page, file("a.bin", content));
    await shows(page, "a.bin");
    check(happens.length === 0, "not all of it happened");
    check(read("workspace/a.bin").equals(content), "it is another file");
    // What had come was not sent again.
    const arrived = world.way.asked.filter((asked) => isPiece(asked) && asked.status === 200);
    const all = arrived.map(({ bytes }) => bytes.length - bytes.indexOf(10) - 1).reduce((sum, one) => sum + one, 0);
    check(all === content.length, `${all} bytes arrived`);
  },

  async a_file_whose_last_answer_was_lost_is_there(world) {
    const { page } = await begin(world);
    const content = randomBytes(300 * KIB);
    const sizeOf = { "a.bin": content.length, "b.txt": 5, "c.bin": content.length };
    let isLost = () => true;
    const lost = [];
    world.way.meddle = (asked) => {
      if (!isPiece(asked)) return undefined;
      const { from, length, name } = pieces({ asked: [asked] })[0];
      if (from + length !== sizeOf[name] || !isLost(name)) return undefined;
      lost.push(name);
      return "lose";
    };
    // Chromium itself sends it once more, if it had kept the connection. So that is lost too.
    isLost = (name) => pieces(world.way).filter((piece) => piece.name === name).at(-1).length > 0;
    await choose(page, [file("a.bin", content), file("b.txt", Buffer.from("hello"))]);
    await sees(page, "2 files uploaded");
    check(new Set(lost).size === 2, "no answer was lost");
    check(read("workspace/a.bin").equals(content) && read("workspace/b.txt").toString() === "hello", "they are others");
    // What was asked then had nothing in it, and no question was before it.
    check(asks(world.way, "uploads") === 1, `it asked ${asks(world.way, "uploads")} times`);
    const empty = pieces(world.way).filter(({ length }) => length === 0);
    check(JSON.stringify(empty) === JSON.stringify([{ from: content.length, length: 0, name: "a.bin" }, { from: 5, length: 0, name: "b.txt" }]), JSON.stringify(empty));

    // The page was closed before it could ask again.
    isLost = () => true;
    await choose(page, file("c.bin", content));
    await until("it is there", () => existsSync(at("workspace/c.bin")));
    await says(page, "c.bin", "It goes on by itself.");
    page.on("dialog", (one) => one.accept());
    await page.reload();
    await says(page, "c.bin", "Choose the same file again");
    isLost = () => false;
    const chooser = page.waitForEvent("filechooser");
    await button(page, "Choose the file: c.bin").click();
    await (await chooser).setFiles(file("c.bin", content));
    await says(page, "c.bin", "Uploaded.");
    check(readdirSync(at("workspace")).length === 3, "there are more");
  },

  async a_file_that_changes_on_the_device_is_not_mixed(world) {
    const { page } = await begin(world);
    // More than two pieces, however large: the last is read after a look at those before it.
    const size = 2100 * KIB;
    let count = 0;
    world.way.meddle = async (asked) => {
      if (isPiece(asked) && (count += 1) === 2) await page.evaluate(() => void (globalThis.hasChanged = true));
      return undefined;
    };
    // It is as long as before, or it is shorter.
    const others = { "a.bin": ["y".repeat(size), "this file was changed on your device while it was uploaded"], "b.bin": ["y", "this file cannot be read any more"] };
    for (const [name, [later, why]] of Object.entries(others)) {
      count = 0;
      await page.evaluate(() => void (globalThis.hasChanged = false));
      await drop(page, [{ name, text: "x".repeat(size), later }]);
      await until(`"${why}" is said`, async () => (await upload(page, name).locator(".seen").textContent()).toLowerCase().includes(why));
      check(!existsSync(at(`workspace/${name}`)), "a mixed file is there");
      check(!(await button(page, `Try again: ${name}`).isVisible()), "the same can be tried again");
      await button(page, `Remove: ${name}`).click();
    }
    await until("nothing is left", () => readdirSync(at("workspace")).length === 0);
    await drop(page, [{ name: "a.bin", text: "y".repeat(size) }]);
    await until("the new one is there", () => existsSync(at("workspace/a.bin")));
    check(read("workspace/a.bin").toString() === "y".repeat(size), "it is another file");
  },

  async an_upload_goes_on_after_a_reload(world) {
    const { page } = await begin(world);
    const content = randomBytes(2100 * KIB);
    let count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) > 2 ? "hang" : undefined);
    await choose(page, [file("a.bin", content), file("b.bin", content)]);
    await until("the third is under way", () => count === 3);
    page.on("dialog", (one) => one.accept());
    await page.reload();
    await says(page, "a.bin", "and then the page was closed. Choose the same file again");
    await says(page, "b.bin", "It was not finished when the page was closed. Choose the same file again.");
    await sees(page, "2 files are missing, since the page was closed. Choose them again.");
    await shoot(page, "after-reload");
    world.way.meddle = () => undefined;
    const before = pieces(world.way).length;
    const again = async (one) => {
      const chooser = page.waitForEvent("filechooser");
      await button(page, "Choose the file: a.bin").click();
      await (await chooser).setFiles(one);
    };
    await again(file("other.bin", Buffer.from("x")));
    await sees(page, "This is not the same file");
    // Its time may be another one: phones do not always say the same. What is in it counts.
    await again(file("a.bin", content));
    await until("it has come", () => existsSync(at("workspace/a.bin")));
    check(read("workspace/a.bin").equals(content), "it is another file");
    check(pieces(world.way)[before].from === 256 * KIB, "it began anew");
    await sees(page, "1 file is missing, since the page was closed. Choose it again.");
    // All that are missing at once, from whatever folder is shown.
    await button(page, "Go to /home/claude").click();
    await isIn(page, "claude");
    const all = page.waitForEvent("filechooser");
    await button(page, "Choose them again").click();
    await (await all).setFiles([file("b.bin", content), file("strange.bin", content)]);
    await sees(page, "Not among the missing files: strange.bin.");
    await until("the other has come", () => existsSync(at("workspace/b.bin")));
    await until("nothing is missing", async () => !(await page.locator(".lost").isVisible()));
    await button(page, "Go to /workspace").click();
    await isIn(page, "workspace");

    // One of the same name and size with something else in it begins anew.
    count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) > 1 ? "hang" : undefined);
    await choose(page, file("c.bin", content));
    await until("a piece is there", () => count === 2);
    await page.reload();
    await says(page, "c.bin", "Choose the same file again");
    check((await page.locator(".upload").count()) === 1, "a finished one is missing");
    world.way.meddle = () => undefined;
    const other = randomBytes(content.length);
    const chooser = page.waitForEvent("filechooser");
    await button(page, "Choose the file: c.bin").click();
    await (await chooser).setFiles(file("c.bin", other));
    await until("it has come too", () => existsSync(at("workspace/c.bin")));
    check(read("workspace/c.bin").equals(other), "two files were put together");
  },

  async an_upload_waits_and_is_cancelled(world) {
    const { page } = await begin(world);
    // More than two pieces, also once the line is found to be very quick.
    const content = randomBytes(2100 * KIB);
    let release = null;
    const held = () => new Promise((done) => (release = done));
    let count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) === 2 ? held() : undefined);
    await choose(page, [file("a.bin", content), file("b.txt", Buffer.from("b"))]);
    await until("the second is under way", () => release !== null);
    await sees(page, "Keep this page open.");
    await shoot(page, "uploads");
    await button(page, "Pause: a.bin").click();
    await says(page, "a.bin", "Paused.");
    release();
    // The other one goes on.
    await until("the other is there", () => existsSync(at("workspace/b.txt")));
    check(count === 3, `${count} pieces were sent`);
    await button(page, "Go on: a.bin").click();
    await until("it is there", () => existsSync(at("workspace/a.bin")));
    check(read("workspace/a.bin").equals(content), "it is another file");

    const waiting = () => (existsSync(at("workspace/.triple-c-uploads")) ? readdirSync(at("workspace/.triple-c-uploads")).length : 0);
    check(waiting() === 0, "something waits");
    [count, release] = [0, null];
    await choose(page, file("c.bin", content));
    await until("it is under way", () => release !== null);
    check(waiting() === 1, "nothing has come");
    await button(page, "Cancel: c.bin").click();
    await until("it is gone from the page", async () => (await upload(page, "c.bin").count()) === 0);
    await until("nothing of it is left", () => waiting() === 0);
    check(!existsSync(at("workspace/c.bin")), "it is there");
    release("hang");

    // All at once, after a question.
    [count, release] = [0, null];
    await choose(page, [file("d.bin", content), file("e.bin", content), file("f.bin", content)]);
    await until("the first is under way", () => release !== null);
    await button(page, "Cancel all").click();
    await button(dialog(page), "Cancel all").click();
    await closed(page);
    await until("only what is there is left", async () => (await page.locator(".upload").count()) === 2);
    await until("nothing is left of them", () => waiting() === 0);
  },

  async leaving_ends_uploads_only_if_somebody_wants_that(world) {
    const { page } = await begin(world);
    let release = null;
    world.way.meddle = (asked) => (isPiece(asked) && !release ? new Promise((done) => (release = done)) : undefined);
    await choose(page, file("a.bin", randomBytes(900 * KIB)));
    await until("it is under way", () => release !== null);
    await button(page, "All systems").click();
    await sees(page, "Leave while files are uploaded?");
    await button(dialog(page), "Cancel").click();
    await closed(page);
    let isAsked = false;
    page.once("dialog", (one) => {
      isAsked = one.type() === "beforeunload";
      one.dismiss();
    });
    await page.reload({ timeout: 3000 }).catch(() => {});
    await until("the browser has asked", () => isAsked);
    release();
    await until("it has come all the same", () => existsSync(at("workspace/a.bin")));
    await sees(page, "1 file uploaded");
    // Now nothing is lost.
    await button(page, "All systems").click();
    await title(page, "Systems");
  },

  async what_cannot_be_uploaded_says_why(world) {
    const { page } = await begin(world, () => mkdirSync(at("workspace/locked")));
    await shows(page, "locked");
    await drop(page, [{ name: "film.mkv", size: 6 * KIB ** 3 }, { name: "a.txt" }]);
    await says(page, "film.mkv", "It has 6.0 GB. At most 4.0 GB can be uploaded here. For more, use scp or rsync in a terminal.");
    await until("the other is there", () => existsSync(at("workspace/a.txt")));
    await drop(page, Array.from({ length: 201 }, (_, one) => ({ name: `f${one}` })));
    await sees(page, "These are 201 files. Choose at most 200, or pack them into one.");
    await drop(page, [{ name: "folder", isFolder: true }]);
    await sees(page, "A folder cannot be uploaded as it is.");
    check((await page.locator(".upload").count()) === 2, "more is on its way");

    world.way.meddle = (asked) =>
      isPiece(asked) ? { status: 507, body: { error: "the disk of the system is full", code: "no_room", needed: 2 * KIB ** 3, free: 1.2 * KIB ** 3 } } : undefined;
    await drop(page, [{ name: "b.txt" }]);
    await says(page, "b.txt", "The system has 1.2 GB free, and this needs 2.0 GB.");
    await shoot(page, "failed");
    world.way.meddle = () => undefined;
    await button(page, "Try again: b.txt").click();
    await until("it is there", () => existsSync(at("workspace/b.txt")));
    // The list is drawn anew then, and a click that comes just before that is lost.
    await entry(page, "b.txt").waitFor();

    // Since it was looked at, somebody has taken the right away. From root nobody can, and one of
    // the machines that run this in CI is root.
    if (process.getuid() === 0) return;
    await press(page, "locked");
    await isIn(page, "locked");
    chmodSync(at("workspace/locked"), 0o500);
    await drop(page, [{ name: "c.txt" }]);
    await says(page, "c.txt", "You may not write here.");
    chmodSync(at("workspace/locked"), 0o700);
    await button(page, "Remove: c.txt").click();
    await until("it is gone", async () => (await upload(page, "c.txt").count()) === 0);
  },

  async a_system_that_is_off_is_started_from_there(world) {
    const id = await world.create("box");
    put("workspace/a.txt");
    await world.api("POST", `/api/systems/${id}/stop`);
    await until("it is off", async () => (await world.api("GET", `/api/systems/${id}`)).state === "stopped");
    const page = await world.open(`#files=${id}`);
    await sees(page, "Start the system to see its files.");
    check(asks(world.way, "list") === 0, "a system that is off was asked");
    check(!(await page.getByRole("button", { name: "Upload files" }).isVisible()), "it offers what cannot be done");
    await shoot(page, "off");
    await button(page, "Start").click();
    await shows(page, "a.txt");
    check(!(await page.locator(".away").isVisible()), "it is still said to be off");

    // It goes away while somebody looks at it.
    await world.api("POST", `/api/systems/${id}/stop`);
    await until("it is off again", async () => (await world.api("GET", `/api/systems/${id}`)).state === "stopped");
    await button(page, "Refresh").click();
    await sees(page, "The system is not connected");
    await sees(page, "Start the system to see its files.");
    await shows(page, "a.txt");
  },

  async only_what_the_settings_allow_is_offered(world) {
    const { id, page } = await begin(world, () => put("workspace/a.txt"));
    const set = async (value) => {
      const { version, settings } = await world.api("GET", `/api/systems/${id}/settings`);
      await world.api("PUT", `/api/systems/${id}/settings`, { version, settings: { ...settings, files: value } });
      await button(page, "Refresh").click();
    };
    const can = async (name, place = page) => place.getByRole("button", { name, exact: true }).isVisible();
    await set("download");
    await sees(page, "The settings let files be viewed and downloaded here, and nothing be changed.");
    check(!(await can("Upload files")) && !(await can("New folder")), "it offers a change");
    let asked = await menu(page, "a.txt");
    check((await can("Download", asked)) && !(await can("Rename", asked)), "it offers other things in the menu");
    await asked.getByRole("button", { name: "Close" }).click();
    await set("upload");
    await sees(page, "The settings let files be uploaded here, and nothing be viewed or downloaded.");
    asked = await menu(page, "a.txt");
    check(!(await can("Download", asked)) && !(await can("View", asked)) && (await can("Rename", asked)), "it offers to read");
    await asked.getByRole("button", { name: "Close" }).click();
    await set("off");
    await sees(page, "Files are turned off in the settings of this system.");

    // Where it is set.
    const settings = await world.open(`#system=${id}`);
    await settings.locator("summary", { hasText: /^Files$/ }).click();
    await sees(settings, "It is no lock: whoever has a terminal can still send files out and in.");
  },

  async the_files_of_a_system_are_found(world) {
    const id = await world.create("box");
    put("workspace/a.txt");
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "work", kind: "bash" });
    const page = await world.open();
    const link = page.getByRole("link", { name: "Files of box" });
    await link.waitFor();
    check((await link.getAttribute("href")) === `/terminal#files=${id}`, "it leads elsewhere");
    const [tab] = await Promise.all([world.context.waitForEvent("page"), link.click()]);
    await shows(tab, "a.txt");
    await tab.close();
    await page.goto(`${world.way.origin}/terminal#terminal=${id}/${terminal.id}`);
    await attach(page);
    await button(page, "Files of box").click();
    const [other] = await Promise.all([world.context.waitForEvent("page"), page.getByRole("link", { name: "In a tab of its own" }).click()]);
    await title(other, "Files of box");
    await shows(other, "a.txt");
    check(await page.locator("#terminal").isVisible(), "the terminal was left");
    await world.api("POST", `/api/systems/${id}/stop`);
    const list = await world.open();
    await until("it is seen as off", async () => (await list.locator(".state").first().textContent()) === "Stopped");
    check(!(await list.getByRole("link", { name: "Files of box" }).isVisible()), "it leads to the files of one that is off");
  },

  async files_are_beside_a_terminal(world) {
    const id = await world.create("box");
    mkdirSync(at("workspace/my shop"));
    put("workspace/line\nend");
    put("workspace/a.txt");
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "work", kind: "bash" });
    const page = await world.open();
    await page.getByRole("link", { name: "Files of box" }).waitFor();
    await page.goto(`${world.way.origin}/terminal#terminal=${id}/${terminal.id}`);
    await attach(page);
    // What the terminal gets from here on.
    await page.evaluate(() => {
      globalThis.typed = "";
      const { socket } = shown;
      const send = socket.send.bind(socket);
      socket.send = (what) => {
        if (typeof what !== "string") globalThis.typed += new TextDecoder().decode(what);
        send(what);
      };
    });
    const typed = async (text) => {
      await until(`"${text}" is typed`, async () => (await page.evaluate(() => globalThis.typed)) === text);
      check(await page.evaluate(() => document.querySelector("#terminal").contains(document.activeElement)), "the terminal has not got the focus");
      await page.evaluate(() => (globalThis.typed = ""));
    };
    const steps = await page.evaluate(() => history.length);
    const colsBefore = await page.evaluate(() => shown.term.cols);
    const asked = asks(world.way, "list");
    const opens = button(page, "Files of box");
    check((await opens.getAttribute("aria-expanded")) === "false" && asked === 0, "it is open already");
    await opens.click();
    await shows(page, "my shop", "a.txt", "line\ufffdend");
    check((await opens.getAttribute("aria-expanded")) === "true", "it is not said that it is open");
    check((await focused(page)) === "beside-title", `the focus is on ${await focused(page)}`);
    await until("the terminal has less room", async () => (await page.evaluate(() => shown.term.cols)) < colsBefore);
    const [left, right] = [await page.locator("#terminal").boundingBox(), await page.locator("#beside").boundingBox()];
    check(left.x + left.width <= right.x + 1 && right.x + right.width <= 1281, "one is over the other");
    check((await page.evaluate(() => shown.term.cols)) >= 80, "the terminal is too narrow");
    await shoot(page, "beside", [["desktop", 1280, 800], ["wide", 1920, 1080]]);

    // The way back does not go through the folders.
    await press(page, "my shop");
    await isIn(page, "my shop");
    await sees(page, "This folder is empty.");
    check((await page.evaluate(() => history.length)) === steps, "each folder is a step back");

    // What is dropped on the list, and not on the terminal.
    await page.evaluate(() => {
      const drop = (on) => {
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(new File(["x"], "it's.txt"));
        return document.querySelector(on).dispatchEvent(new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true }));
      };
      globalThis.wasFree = drop("#terminal");
      drop("#beside .entries");
    });
    check(!(await page.evaluate(() => globalThis.wasFree)), "the browser would show it in place of the terminal");
    await until("it is uploaded", () => existsSync(at("workspace/my shop/it's.txt")));
    const put1 = button(page, "Put the path into the terminal");
    await put1.waitFor();
    check(readdirSync(at("workspace/my shop")).length === 1, "both were uploaded");
    await shoot(page, "beside-uploaded", [["desktop", 1280, 800]]);
    await put1.click();
    await typed("'/workspace/my shop/it'\\''s.txt' ");
    await choose(page, [file("100%.txt", Buffer.from("x"))]);
    // Only what is new.
    await put1.click();
    await typed("'/workspace/my shop/100%.txt' ");
    check(!(await page.getByRole("button", { name: /^Put the path/ }).isVisible()), "it would put them there again");
    await choose(page, [file("c.txt", Buffer.from("x")), file("d.txt", Buffer.from("x"))]);
    await button(page, "Put the paths into the terminal").click();
    await typed("'/workspace/my shop/c.txt' '/workspace/my shop/d.txt' ");
    // Closed and opened again it is as it was, with its uploads.
    await button(page, "Close the files").click();
    await opens.click();
    await isIn(page, "my shop");
    check((await page.locator("#beside .upload").count()) === 4, "it began anew");
    await button(page, "Go to /workspace").click();
    await isIn(page, "workspace");
    const one = await menu(page, "a.txt");
    await button(one, "Put the path into the terminal").click();
    await typed("/workspace/a.txt ");
    // One with a line's end in it would be Enter.
    const odd = await menu(page, "line\ufffdend");
    check(!(await odd.getByRole("button", { name: "Put the path into the terminal" }).isVisible()), "it would type Enter");
    await button(odd, "Close").click();

    // Closed, uploads go on, and leaving asks.
    world.way.meddle = (asked) => (isPiece(asked) ? "hang" : undefined);
    await choose(page, [file("b.bin", randomBytes(100 * KIB))]);
    await says(page, "b.bin", "0 bytes of");
    await button(page, "Close the files").click();
    check(!(await page.locator("#beside").isVisible()), "it is not closed");
    await until("the button says so", async () => (await page.locator("#files-beside").textContent()) === "Files(uploading)");
    await button(page, "Files of box, uploading").waitFor();
    check(await page.evaluate(() => document.querySelector("#terminal").contains(document.activeElement)), "the terminal has not got the focus");
    await button(page, "All systems").click();
    await sees(page, "Leave while files are uploaded?");
    await dialog(page).getByRole("button", { name: "Cancel" }).click();
    await closed(page);
    await button(page, "Files of box, uploading").click();
    await upload(page, "b.bin").waitFor();
    check(asks(world.way, "list") > asked, "it was not asked for");
    // With little room it has all of it, and can be closed.
    await page.setViewportSize({ width: 700, height: 800 });
    const all = await page.locator("#beside").boundingBox();
    check(all.x === 0 && all.width === 700, "it does not have all of the room");
    await button(page, "Close the files").click();
    await page.getByRole("link", { name: "Files of box" }).waitFor();
    check(!(await page.locator("#files-beside").isVisible()), "there are two buttons");
    await page.setViewportSize({ width: 1280, height: 800 });
    await button(page, "All systems").click();
    await dialog(page).getByRole("button", { name: "Leave", exact: true }).waitFor();
    await until("somebody has read it", async () => {
      await pause(TOO_SOON);
      const leaves = dialog(page).getByRole("button", { name: "Leave", exact: true });
      if (await leaves.isVisible()) await leaves.click();
      return (await dialog(page).count()) === 0;
    });
    await title(page, "Systems");
    check((await page.locator("#beside").count()) === 1 && (await page.locator("#beside > *").count()) === 0, "something of it is left");
    check(!(await page.locator("#files-beside").isVisible()), "its button is left");
  },

  async a_tab_of_its_own_knows_nothing_of_the_uploads_of_another(world) {
    const { id, page } = await besideTerminal(world);
    // More than a piece can have on the quickest line.
    const content = randomBytes(1100 * KIB);
    let count = 0;
    let release = null;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) === 2 ? new Promise((done) => (release = done)) : undefined);
    await choose(page, [file("a.bin", content)]);
    await until("the second piece is under way", () => release !== null);
    // The browser gives it a copy of what this tab has stored, with the uploads.
    const coming = world.context.waitForEvent("page");
    await page.getByRole("link", { name: "In a tab of its own" }).click();
    const other = await coming;
    await title(other, "Files of box");
    await other.locator(".crumb").first().waitFor();
    const notes = (tab) => tab.evaluate((id) => sessionStorage.getItem(`uploads:${id}`), id);
    check((await notes(page)).includes("a.bin"), "the first tab has forgotten it");
    await until("it is known whose it is", async () => (await notes(other)) === null);
    check((await other.locator(".upload").count()) === 0 && !(await other.locator(".uploads").isVisible()), "it says that one is missing");
    // One of its own, while the other goes on.
    await choose(other, [file("b.txt", Buffer.from("b"))]);
    await until("it is there", () => existsSync(at("workspace/b.txt")));
    release();
    await until("the first is there too", () => existsSync(at("workspace/a.bin")));
    check(read("workspace/a.bin").equals(content), "it is another file");
    check(!world.way.asked.some(({ path }) => path.endsWith("/uploads/give-up")), "one was given up");
    await other.close();

    // Nor does a terminal that is opened from it, before anybody looks at its files.
    [count, release] = [0, null];
    await choose(page, [file("d.bin", content)]);
    await until("the second piece is under way", () => release !== null);
    const second = world.context.waitForEvent("page");
    // Any link that opens a tab gives it the copy.
    const own = page.getByRole("link", { name: "In a tab of its own" });
    await own.evaluate((link) => Object.assign(link, { href: location.href, target: "another" }));
    await own.click();
    const terminal = await second;
    await button(terminal, "Files of box").waitFor();
    await until("it has forgotten it", async () => (await notes(terminal)) === null);
    check((await terminal.locator("#files-beside").textContent()) === "Files", "it says that one is missing");
    await terminal.close();
    release();
    await until("it is there", () => existsSync(at("workspace/d.bin")));

    // The same tab, loaded again, has them.
    [count, release] = [0, null];
    await choose(page, [file("c.bin", content)]);
    await until("the second piece is under way", () => release !== null);
    page.on("dialog", (asks) => asks.accept());
    await page.reload();
    release("hang");
    await button(page, "Files of box, a file is missing").waitFor();
    // Somebody who is quicker than the answer to whose they are loses none.
    await page.evaluate(() => {
      const { locks } = navigator;
      const request = locks.request.bind(locks);
      const isFree = new Promise((done) => (globalThis.free = done));
      locks.request = async (...what) => {
        await isFree;
        return request(...what);
      };
    });
    await button(page, "Files of box, a file is missing").click();
    await choose(page, [file("e.txt", Buffer.from("e"))]);
    await until("it is there", () => existsSync(at("workspace/e.txt")));
    await says(page, "e.txt", "Uploaded");
    check((await notes(page))?.includes("c.bin"), "it is forgotten");
    await page.evaluate(() => globalThis.free());
    await says(page, "c.bin", "Choose the same file again");
    check((await page.locator("#beside .upload").count()) === 2, "others are missing too");
    const chooser = page.waitForEvent("filechooser");
    await button(page, "Choose the file: c.bin").click();
    await (await chooser).setFiles(file("c.bin", content));
    await until("it is there", () => existsSync(at("workspace/c.bin")));
    check(read("workspace/c.bin").equals(content), "it is another file");
  },

  async nobody_types_into_a_terminal_that_is_covered(world) {
    const { page } = await besideTerminal(world);
    put("workspace/a.txt");
    const isTyping = () => page.evaluate(() => document.querySelector("#terminal").contains(document.activeElement));
    const isInFiles = () => page.evaluate(() => document.querySelector("#beside").contains(document.activeElement));
    await page.locator("#terminal").click();
    await until("the focus is in the terminal", isTyping);
    await page.evaluate(() => {
      globalThis.typed = "";
      const { socket } = shown;
      const send = socket.send.bind(socket);
      socket.send = (what) => {
        if (typeof what !== "string") globalThis.typed += new TextDecoder().decode(what);
        send(what);
      };
    });
    // As a tablet that is turned, and back.
    await page.setViewportSize({ width: 800, height: 1100 });
    await until("the focus is in what covers it", isInFiles);
    await page.keyboard.type("rm x");
    await page.keyboard.press("Enter");
    // Nor does a tab lead there.
    for (let n = 0; n < 40; n += 1) {
      await page.keyboard.press("Tab");
      check(!(await isTyping()), "a tab leads under it");
    }
    check((await page.evaluate(() => globalThis.typed)) === "", "it was typed all the same");
    await page.locator("#beside-title").focus();
    await page.setViewportSize({ width: 1280, height: 800 });
    await until("the focus is back in the terminal", isTyping);
    await page.keyboard.type("ls");
    await until("it is typed", async () => (await page.evaluate(() => globalThis.typed)) === "ls");
    // Whoever is in the files stays there.
    await page.locator("#beside-title").focus();
    await page.setViewportSize({ width: 800, height: 1100 });
    await until("it covers it", () => page.evaluate(() => document.querySelector("#terminal").inert));
    await page.setViewportSize({ width: 1280, height: 800 });
    await until("it does not", () => page.evaluate(() => !document.querySelector("#terminal").inert));
    check(await isInFiles(), "the focus went away");
    // Closed while it covers it, and with a path.
    await page.setViewportSize({ width: 800, height: 1100 });
    await until("it covers it", () => page.evaluate(() => document.querySelector("#terminal").inert));
    await button(page, "Close the files").click();
    await until("the focus is in the terminal", isTyping);
    await page.setViewportSize({ width: 1280, height: 800 });
    await button(page, "Files of box").click();
    await button(page, "Refresh").click();
    await entry(page, "a.txt").waitFor();
    await page.setViewportSize({ width: 800, height: 1100 });
    await button(await menu(page, "a.txt"), "Put the path into the terminal").click();
    await until("the focus is in the terminal", isTyping);
    check(!(await page.locator("#beside").isVisible()), "nobody sees the path");
  },

  async what_becomes_of_uploads_is_said_while_their_place_is_closed(world) {
    const { page } = await besideTerminal(world);
    put("workspace/there.txt", "old");
    let release = null;
    world.way.meddle = (asked) => (isPiece(asked) && !release ? new Promise((done) => (release = done)) : undefined);
    const heard = () => page.locator("#pages-said").textContent();
    await choose(page, [file("a.txt", Buffer.from("a"))]);
    await until("it is under way", () => release !== null);
    const files = page.locator("#files-beside");
    await files.click();
    check((await heard()) === "", "it is said too early");
    release();
    await until("it is said", async () => (await heard()) === "Files of box: All uploads are finished.");
    await button(page, "Files of box, done").click();
    check((await files.textContent()) === "Files", "it is still said");
    // Not once more, as somebody has seen it.
    await files.click();
    check((await files.textContent()) === "Files", "it is said again");
    await files.click();
    release = null;
    await choose(page, [file("there.txt", Buffer.from("new"))]);
    await until("it is under way", () => release !== null);
    await files.click();
    release();
    await until("the question is said", async () => (await heard()).startsWith("Files of box: there.txt is there already."));
    await button(page, "Files of box, a question").waitFor();
  },

  async paths_go_into_a_message_that_is_open(world) {
    const { page } = await besideTerminal(world, "claude");
    put("workspace/a b.txt");
    await button(page, "Refresh").click();
    await entry(page, "a b.txt").waitFor();
    const box = page.locator("#writing textarea");
    const hasBox = () => box.evaluate((one) => one === document.activeElement);
    await page.locator("#write").click();
    await box.fill("Look at  please");
    await box.evaluate((one) => one.setSelectionRange(8, 8));
    await button(await menu(page, "a b.txt"), "Put the path into the message").click();
    await until("it is where the cursor was", async () => (await box.inputValue()) === "Look at '/workspace/a b.txt'  please");
    check(await hasBox(), "the focus is somewhere else");
    // Closed with the button: back to where somebody was.
    const files = page.locator("#files-beside");
    await files.click();
    await until("the focus is in the box again", hasBox);
    await files.click();
    await choose(page, [file("c.txt", Buffer.from("c"))]);
    await button(page, "Put the path into the message").waitFor();
    // Without the box it is the terminal.
    await page.locator("#write").click();
    await button(page, "Put the path into the terminal").waitFor();
    await page.locator("#write").click();
    await button(page, "Put the path into the message").click();
    await until("it is there too", async () => (await box.inputValue()).includes("/workspace/c.txt "));
    await page.locator("#write").click();
    await page.locator("#terminal").click();
    await files.click();
    const isTyping = () => page.evaluate(() => document.querySelector("#terminal").contains(document.activeElement));
    await until("the focus is in the terminal", isTyping);
  },

  async files_beside_a_terminal_say_what_is_wrong(world) {
    const id = await world.create("box");
    put("workspace/a.txt");
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "work", kind: "bash" });
    const page = await world.open(`#terminal=${id}/${terminal.id}`);
    await attach(page);
    const isSystem = ({ method, path }) => method === "GET" && path === `/api/systems/${id}`;
    world.way.meddle = (asked) => (isSystem(asked) ? { status: 503, body: { error: "the service is busy" } } : undefined);
    await button(page, "Files of box").click();
    await sees(page, "The files cannot be shown: the service is busy.");
    check((await page.locator("#status").textContent()) === "Attached.", "the terminal says something else");
    world.way.meddle = () => undefined;
    await button(page, "Try again").click();
    await shows(page, "a.txt");
    // Looking again says nothing of its own.
    world.way.meddle = (asked) => (isSystem(asked) ? { status: 503, body: { error: "the service is busy" } } : undefined);
    await page.evaluate(() => lookAgain());
    check((await page.locator("#status").textContent()) === "Attached.", "the terminal says something else");
    world.way.meddle = () => undefined;
    // Also not by itself again before the press.
    await page.evaluate(() => {
      shown.socket.close();
      Object.defineProperty(shown, "socket", { get: () => null, set: () => {} });
    });
    const one = await menu(page, "a.txt");
    await button(one, "Put the path into the terminal").click();
    await sees(page, "The terminal is not connected. Try again once it is.");
  },

  async a_phone_has_all_of_it(world) {
    const id = await world.create("box");
    const long = `${"a-very-long-name-without-a-space-".repeat(6)}.txt`;
    mkdirSync(at("workspace/shop"));
    put(`workspace/${long}`, "hello");
    put("workspace/small.txt", "hello");
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "shop-server", kind: "bash" });
    const phone = await world.context.browser().newContext({ ...devices["Pixel 7"], acceptDownloads: true });
    phone.setDefaultTimeout(LONGEST);
    const page = await phone.newPage();
    page.on("pageerror", (error) => world.problems.push(`error in the page: ${error.message}`));
    page.on("console", (message) => /Content Security Policy/.test(message.text()) && world.problems.push(message.text()));
    const { width, height } = page.viewportSize();
    const fits = async (where) => {
      const { wide, small } = await page.evaluate(() => {
        const seen = [...document.querySelectorAll(".files button, .uploads button, dialog button")].filter((one) => one.checkVisibility());
        return {
          wide: document.documentElement.scrollWidth,
          small: seen.filter((one) => one.getBoundingClientRect().height < 44).map((one) => one.ariaLabel ?? one.textContent),
        };
      });
      check(wide <= width, `${where}: it is ${wide} wide, and the screen ${width}`);
      check(small.length === 0, `${where}: too small for a finger: ${small}`);
    };
    const shot = async (name) => {
      if (!process.env.SHOTS) return;
      for (const colorScheme of ["light", "dark"]) {
        await page.emulateMedia({ colorScheme });
        await page.screenshot({ path: `${process.env.SHOTS}/files-${name}-pixel-${colorScheme}.png` });
      }
    };
    await page.goto(`${world.way.origin}/terminal#terminal=${id}/${terminal.id}`);
    await attach(page);
    await fits("the terminal");
    await shot("terminal");
    // The narrowest phones, with all that can be in the bar at once.
    await page.evaluate(() => {
      for (const id of ["aloud", "write", "files", "files-beside", "finish"]) document.getElementById(id).hidden = false;
      document.querySelector("#aloud .whole").textContent = "Read aloud";
    });
    await page.setViewportSize({ width: 360, height: 740 });
    const out = await page.evaluate(() => [...document.querySelectorAll(".bar > *")].filter((one) => one.checkVisibility() && one.getBoundingClientRect().right > innerWidth).map((one) => one.id));
    check(out.length === 0, `not on the screen: ${out}`);
    check((await page.evaluate(() => document.documentElement.scrollWidth)) <= 360, "the bar is too wide");
    check(await page.locator("#files").isVisible(), "its files are not offered");
    const wide = await page.locator("#title").evaluate((one) => one.getBoundingClientRect().width);
    check(wide >= 48, `the name has ${wide} beside all buttons`);
    check(await page.getByRole("button", { name: "All systems", exact: true }).isVisible(), "the way back has no name");
    await shot("terminal-full");
    await page.setViewportSize({ width, height });
    await page.getByRole("link", { name: "Files of box" }).tap();
    // In the same tab: the page has all of the screen.
    await shows(page, "shop", long, "small.txt");
    check(phone.pages().length === 1, "there is another tab");
    await fits("the folder");
    await shot("folder");
    await canClick(page);
    await entry(page, long).tap();
    await button(dialog(page), "Download").waitFor();
    await fits("the menu");
    await shot("menu");
    await until("it is shown", async () => {
      const view = dialog(page).getByRole("button", { name: "View", exact: true });
      if (await view.isVisible()) await view.tap();
      return page.locator(".viewer").isVisible();
    });
    await fits("the view");
    await dialog(page).getByRole("button", { name: "Close", exact: true }).tap();
    await closed(page);

    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Upload files" }).tap();
    check((await chooser).isMultiple(), "only one can be chosen");
    await (await chooser).setFiles([file("IMG_2026.jpg", randomBytes(700 * KIB)), file("small.txt", Buffer.from("newer"))]);
    await says(page, "small.txt", "It is there already");
    await until("the other is there", () => existsSync(at("workspace/IMG_2026.jpg")));
    await fits("the uploads");
    await shot("asks");
    await answer(page, "small.txt", "Skip");
    await says(page, "small.txt", "Left out.");

    // The line with size and time belongs to the row too.
    const size = await page.locator(".entries tr", { hasText: "IMG_2026.jpg" }).locator(".of-size").boundingBox();
    await canClick(page);
    await page.touchscreen.tap(size.x + size.width / 2, size.y + size.height / 2);
    await dialog(page).getByRole("button", { name: "Close", exact: true }).tap();
    await closed(page);

    // Back leads to the folder before, and then to the terminal.
    await press(page, "shop");
    await isIn(page, "shop");
    await page.goBack();
    await isIn(page, "workspace");
    await page.goBack();
    await attach(page);
    check(await page.locator("#terminal").isVisible(), "it does not lead to the terminal");
    await phone.close();
  },
};

const OPEN_TABS = new Set(["the_files_of_a_system_are_found"]);
const name = process.argv[2];
const run = TESTS[name];
check(run, `there is no test "${name}"`);
// Whatever waits for something that never comes.
setTimeout(() => {
  console.error(`${name} did not end in time`);
  process.exit(1);
}, MOST).unref();
const world = await start({ opensTabs: OPEN_TABS.has(name) });
try {
  await run(world);
  check(world.problems.length === 0, world.problems.join("\n"));
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
  if (process.env.SHOTS) {
    const pages = world.context.browser().contexts().flatMap((context) => context.pages());
    for (const [number, page] of pages.entries()) await page.screenshot({ path: `${process.env.SHOTS}/failed-${name}-${number}.png` }).catch(() => {});
  }
} finally {
  await world.stop();
}
