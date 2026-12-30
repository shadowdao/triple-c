// What a person does with the files of a system. Its folders are real, below ROOT, and so is
// the program that works on them. One of these is done for each start, with a service of its
// own: see ../../server/tests/browser.rs.

import { randomBytes } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, statSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";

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
  },

  async a_file_is_shown_without_being_run(world) {
    const picture = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP8z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==", "base64");
    const { page } = await begin(world, () => {
      put("workspace/page.html", '<script>document.title = "run"</script>\n<img src=x onerror="document.title=1">');
      put("workspace/turned.txt", "a\u202eb\u0007c\n");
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
    await until("what nobody sees is marked", async () => (await content.textContent()) === "a\ufffdb\ufffdc\n");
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

    // One question before what may be a secret.
    const before = asks(world.way, "download");
    const secret = await view(".env");
    await sees(page, "Its name looks as if there were a key or a password in it.");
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
    check(/: 1 KB, changed .*2023.*Yours: 1 KB, changed .*2026/.test(words), words);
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
    // More than one piece, however large.
    const size = 1200 * KIB;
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
    const content = randomBytes(900 * KIB);
    let count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) > 2 ? "hang" : undefined);
    await choose(page, [file("a.bin", content), file("b.bin", content)]);
    await until("the third is under way", () => count === 3);
    page.on("dialog", (one) => one.accept());
    await page.reload();
    await says(page, "a.bin", "and then the page was closed. Choose the same file again");
    check((await page.locator(".upload").count()) === 1, "one of which nothing had come is there too");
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
    await sees(page, "1 file uploaded");

    // One of the same name and size with something else in it begins anew.
    count = 0;
    world.way.meddle = (asked) => (isPiece(asked) && (count += 1) > 1 ? "hang" : undefined);
    await choose(page, file("c.bin", content));
    await until("a piece is there", () => count === 2);
    await page.reload();
    await says(page, "c.bin", "Choose the same file again");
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
    const content = randomBytes(900 * KIB);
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

    // Since it was looked at, somebody has taken the right away.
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
    const [other] = await Promise.all([world.context.waitForEvent("page"), page.getByRole("link", { name: "Files of box" }).click()]);
    await shows(other, "a.txt");
    check(await page.locator("#terminal").isVisible(), "the terminal was left");
    await world.api("POST", `/api/systems/${id}/stop`);
    const list = await world.open();
    await until("it is seen as off", async () => (await list.locator(".state").first().textContent()) === "Stopped");
    check(!(await list.getByRole("link", { name: "Files of box" }).isVisible()), "it leads to the files of one that is off");
  },

  async a_phone_has_all_of_it(world) {
    const id = await world.create("box");
    const long = `${"a-very-long-name-without-a-space-".repeat(6)}.txt`;
    mkdirSync(at("workspace/shop"));
    put(`workspace/${long}`, "hello");
    put("workspace/small.txt", "hello");
    const terminal = await world.api("POST", `/api/systems/${id}/terminals`, { name: "work", kind: "bash" });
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
      for (const id of ["aloud", "write", "files", "finish"]) document.getElementById(id).hidden = false;
      document.querySelector("#aloud .whole").textContent = "Read aloud";
    });
    await page.setViewportSize({ width: 360, height: 740 });
    const out = await page.evaluate(() => [...document.querySelectorAll(".bar > *")].filter((one) => one.checkVisibility() && one.getBoundingClientRect().right > innerWidth).map((one) => one.id));
    check(out.length === 0, `not on the screen: ${out}`);
    check((await page.evaluate(() => document.documentElement.scrollWidth)) <= 360, "the bar is too wide");
    check(await page.locator("#files").isVisible(), "its files are not offered");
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

    // Back leads to the terminal, whatever folders were looked at.
    await press(page, "shop");
    await isIn(page, "shop");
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
