// Chromium with the extension. Its question for a permission is a window of the
// browser's own, which nothing here can answer: the copy that is tested has the
// permission for one service from the start.

import fs from "node:fs";
import { createRequire } from "node:module";
import { NAMES } from "./servers.mjs";

const require = createRequire(new URL("../../e2e/page/", import.meta.url));

export async function startChromium({ extension, directory, options = {}, allowed = ["service.example"], before }) {
  const { chromium } = require("playwright-core");
  const copy = `${directory}/chromium-extension`;
  const put = (source) => {
    fs.cpSync(source, copy, { recursive: true });
    const manifest = JSON.parse(fs.readFileSync(`${copy}/manifest.json`));
    manifest.host_permissions.push(...allowed.map((name) => `https://${name}/*`));
    fs.writeFileSync(`${copy}/manifest.json`, JSON.stringify(manifest));
  };
  put(before ?? extension);

  let context;
  let id;
  const launch = async () => {
    context = await chromium.launchPersistentContext(`${directory}/chromium-profile`, {
      channel: "chromium",
      executablePath: process.env.CHROMIUM || undefined,
      viewport: { width: 420, height: 640 },
      ...options,
      args: [
        // Playwright's own option forgets it after a redirect by a rule.
        "--ignore-certificate-errors",
        // For the update from another version.
        "--enable-unsafe-extension-debugging",
        `--disable-extensions-except=${copy}`,
        `--load-extension=${copy}`,
        `--host-resolver-rules=${NAMES.map((name) => `MAP ${name} 127.0.0.1`).join(",")}`,
      ],
    });
    context.setDefaultTimeout(120_000);
    // The worker may have started and stopped before anybody looked.
    const worker = context.serviceWorkers()[0] ?? (await context.waitForEvent("serviceworker"));
    id = new URL(worker.url()).host;
  };
  await launch();

  const tab = (page) => ({
    page,
    go: (url) => page.goto(url).catch((error) => error),
    reload: () => page.reload().catch((error) => error),
    click: (name) => page.getByRole("button", { name, exact: true }).click(),
    fill: (label, text) => page.getByLabel(label, { exact: true }).fill(text),
    text: () => page.locator("body").innerText(),
    title: () => page.title(),
    url: () => page.url(),
    given: () => page.evaluate(() => window.given),
    evaluate: (run, argument) => page.evaluate(run, argument),
    close: () => page.close(),
  });
  const open = async () => tab(await context.newPage());
  return {
    name: "Chromium",
    version: () => context.browser()?.version() ?? "",
    open,
    async openOwn(path) {
      const own = await open();
      await own.page.goto(`chrome-extension://${id}/${path}`);
      return own;
    },
    // Does something with the page at `path`, which something else has opened.
    async inWindow(path, run) {
      const find = () => context.pages().filter((page) => new URL(page.url()).pathname === path);
      for (const end = Date.now() + 120_000; find().length === 0; ) {
        if (Date.now() > end) throw new Error(`there is no page at ${path}`);
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
      for (const page of find()) await run(tab(page));
    },
    // Its storage answers only when the page is told `letStorageAnswer()`.
    async openSlow(path) {
      const own = await open();
      await own.page.addInitScript(() => {
        const get = chrome.storage.local.get.bind(chrome.storage.local);
        const isTold = new Promise((resolve) => (window.letStorageAnswer = resolve));
        chrome.storage.local.get = async (...keys) => {
          await isTold;
          return get(...keys);
        };
      });
      await own.page.goto(`chrome-extension://${id}/${path}`, { waitUntil: "commit" });
      return own;
    },
    // As the browser does it after half a minute of nothing.
    async stopBackground() {
      const page = await context.newPage();
      await page.goto(`chrome-extension://${id}/manifest.json`);
      const session = await context.newCDPSession(page);
      const versions = new Map();
      session.on("ServiceWorker.workerVersionUpdated", (event) => {
        for (const version of event.versions) versions.set(version.versionId, version.runningStatus);
      });
      await session.send("ServiceWorker.enable");
      await session.send("ServiceWorker.stopAllWorkers");
      const end = Date.now() + 120_000;
      while (versions.size === 0 || [...versions.values()].some((status) => status !== "stopped")) {
        if (Date.now() > end) throw new Error("the worker does not stop");
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      await page.close();
    },
    // From the version of `before` to the one that is tested, while pages are open. Returns
    // what the browser would warn of that it did not before: with anything of that it
    // switches the extension off until somebody agrees. `more` are hosts that are allowed from now on.
    async updateFrom(more = []) {
      allowed = [...allowed, ...more];
      put(extension);
      const session = await context.browser().newBrowserCDPSession();
      const now = await session.send("Extensions.loadUnpacked", { path: copy });
      if (now.id !== id) throw new Error("it is another extension now");
      await session.detach();
      const page = await context.newPage();
      await page.goto(`chrome-extension://${id}/manifest.json`);
      const manifests = [before, extension].map((from) => `${fs.readFileSync(`${from}/manifest.json`)}`);
      const [had, has] = await page.evaluate((all) => Promise.all(all.map((one) => chrome.management.getPermissionWarningsByManifest(one))), manifests);
      await page.close();
      return has.filter((warning) => !had.includes(warning));
    },
    async restart() {
      await context.close();
      await launch();
    },
    stop: () => context.close(),
  };
}
