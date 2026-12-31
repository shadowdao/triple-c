// Firefox with the extension, driven through geckodriver. The extension is
// loaded as a temporary one, as nothing unsigned can be installed, and is gone
// after a restart of the browser.

import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { NAMES } from "./servers.mjs";

// Any will do: it is what the extension's own pages are at.
const UUID = "11111111-2222-4333-8444-555555555555";
const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const freePort = () =>
  new Promise((resolve) => {
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });

// Firefox does not always come up, on a busy computer: it hangs before any test has begun. So it is
// started once more then. Whatever goes wrong later is a fault.
class NotUp extends Error {}
export async function startFirefox(given) {
  try {
    return await startOnce(given, "firefox-profile");
  } catch (error) {
    if (!(error instanceof NotUp)) throw error;
    console.log(`    ${error.message}, once more`);
    return startOnce(given, "firefox-profile-2");
  }
}

async function startOnce({ package: file, directory, before }, profile) {
  const { FIREFOX, GECKODRIVER } = process.env;
  const id = JSON.parse(fs.readFileSync(new URL("../src/manifest.json", import.meta.url))).browser_specific_settings.gecko.id;
  const port = await freePort();
  fs.mkdirSync(`${directory}/${profile}`);
  const driver = spawn(
    GECKODRIVER,
    ["--port", port, "--binary", FIREFOX, "--profile-root", `${directory}/${profile}`, "--allow-system-access"],
    // Its own libraries, before those of the system.
    { env: { ...process.env, LD_LIBRARY_PATH: path.dirname(FIREFOX) }, stdio: "ignore", detached: true },
  );
  const kill = () => {
    try {
      process.kill(-driver.pid, "SIGKILL");
    } catch {
      // It is gone already.
    }
  };
  process.on("exit", kill);

  const call = async (method, where, body, most = 120_000) => {
    const answer = await fetch(`http://127.0.0.1:${port}${where}`, {
      method,
      headers: { "content-type": "application/json" },
      body: body && JSON.stringify(body),
      signal: AbortSignal.timeout(most),
    });
    const { value } = await answer.json();
    if (value?.error) throw new Error(`${value.error}: ${value.message}`);
    return value;
  };
  for (const end = Date.now() + 120_000; ; await pause(50)) {
    if (await call("GET", "/status").then(() => true, () => false)) break;
    if (Date.now() > end) throw new Error("geckodriver does not start");
  }
  const prefs = {
    "network.dns.localDomains": NAMES.join(","),
    // A click on a question counts at once, though nobody can have read it.
    "security.notification_enable_delay": 0,
    "extensions.webextensions.uuids": JSON.stringify({ [id]: UUID }),
  };
  const wanted = {
    capabilities: {
      alwaysMatch: { acceptInsecureCerts: true, "moz:firefoxOptions": { args: ["-headless"], prefs } },
    },
  };
  const { sessionId, capabilities } = await call("POST", "/session", wanted, 60_000).catch((error) => {
    kill();
    throw new NotUp(`Firefox did not start (${error.message})`);
  });
  const session = (method, where, body) => call(method, `/session/${sessionId}${where}`, body);
  const execute = async (run, argument) => {
    const script = `const done = arguments[arguments.length - 1];
      Promise.resolve().then(() => (${run})(arguments[0])).then((value) => done({ value }), (error) => done({ error: String(error) }));`;
    const result = await session("POST", "/execute/async", { script, args: [argument ?? null] });
    if (result.error) throw new Error(result.error);
    return result.value ?? undefined;
  };
  // In the browser itself, which sees and does what a page cannot.
  const inBrowser = async (run, argument) => {
    await session("POST", "/moz/context", { context: "chrome" });
    try {
      return await execute(run, argument);
    } finally {
      await session("POST", "/moz/context", { context: "content" });
    }
  };
  const install = (path) => session("POST", "/moz/addon/install", { path, temporary: true });
  const update = () => install(file);
  await install(before ?? file);

  // One tab is driven at a time, so each step first goes to its own.
  const open = async () => tabOf((await session("POST", "/window/new", { type: "tab" })).handle);
  const tabOf = (handle) => {
    const inTab =
      (step) =>
      async (...given) => {
        await session("POST", "/window", { handle });
        return step(...given);
      };
    const go = inTab((url) => session("POST", "/url", { url }).catch((error) => error));
    const find = (xpath) => session("POST", "/element", { using: "xpath", value: xpath }).then((found) => found[ELEMENT]);
    return {
      go,
      reload: inTab(() => session("POST", "/refresh", {}).catch((error) => error)),
      click: inTab(async (name) => session("POST", `/element/${await find(`//button[(normalize-space()="${name}" and not(@aria-label)) or @aria-label="${name}"]`)}/click`, {})),
      fill: inTab(async (label, text) => {
        const field = await find(`//input[@id=//label[normalize-space()="${label}"]/@for]`);
        await session("POST", `/element/${field}/clear`, {});
        await session("POST", `/element/${field}/value`, { text });
      }),
      text: inTab(() => execute(() => document.body.innerText)),
      title: inTab(() => session("GET", "/title")),
      url: inTab(() => session("GET", "/url")),
      given: inTab(() => execute(() => (window.wrappedJSObject ?? window).given)),
      evaluate: inTab(execute),
      close: inTab(async () => {
        const [left] = await session("DELETE", "/window");
        await session("POST", "/window", { handle: left });
      }),
    };
  };
  return {
    name: "Firefox",
    version: () => capabilities.browserVersion,
    open,
    async openOwn(where) {
      const own = await open();
      const error = await own.go(`moz-extension://${UUID}/${where}`);
      if (error) throw error;
      return own;
    },
    inBrowser,
    // The same package again, which is an update for Firefox.
    async update() {
      await update();
      // It has closed the extension's own pages, maybe the one that was driven last.
      const [handle] = await session("GET", "/window/handles");
      await session("POST", "/window", { handle });
    },
    // From the version of `before` to the one that is tested, while pages are open. Returns
    // what the browser would ask for before it installs that.
    async updateFrom() {
      const permissions = () =>
        inBrowser(async (name) => {
          const { AddonManager } = ChromeUtils.importESModule("resource://gre/modules/AddonManager.sys.mjs");
          return JSON.parse(JSON.stringify((await AddonManager.getAddonByID(name)).userPermissions));
        }, id);
      const had = await permissions();
      await this.update();
      return inBrowser(([one, other]) => {
        const { ExtensionData } = ChromeUtils.importESModule("resource://gre/modules/Extension.sys.mjs");
        const more = ExtensionData.comparePermissions(one, other);
        return ExtensionData.formatPermissionStrings({ permissions: more, appName: "Firefox" }).msgs;
      }, [had, await permissions()]);
    },
    // Does something with the page at `path`, which something else has opened.
    async inWindow(path, run) {
      for (const end = Date.now() + 120_000; ; await pause(50)) {
        let found = 0;
        for (const handle of await session("GET", "/window/handles")) {
          const tab = tabOf(handle);
          if (new URL(await tab.url().catch(() => "about:blank")).pathname !== path) continue;
          await run(tab);
          found += 1;
        }
        if (found) return;
        if (Date.now() > end) throw new Error(`there is no page at ${path}`);
      }
    },
    // Answers the browser's question for a permission, as a click on its button
    // does, and gives what it asked for.
    answer: (isYes) =>
      inBrowser(async (yes) => {
        const { PopupNotifications, setTimeout } = Services.wm.getMostRecentWindow("navigator:browser");
        for (let tries = 0; tries < 2400; tries += 1) {
          const element = PopupNotifications.panel.firstElementChild;
          if (PopupNotifications.panel.state === "open" && element?.button) {
            const text = element.textContent + element.outerHTML;
            (yes ? element.button : element.secondaryButton).click();
            return text;
          }
          await new Promise((resolve) => setTimeout(resolve, 50));
        }
        throw new Error("the browser asks for nothing");
      }, isYes),
    // Types it into the address bar of the newest tab, key by key.
    type: async (address) =>
      inBrowser(async (text) => {
        const window = Services.wm.getMostRecentWindow("navigator:browser");
        window.gBrowser.selectedTab = window.gBrowser.tabs.at(-1);
        window.gURLBar.focus();
        window.gURLBar.value = "";
        const keys = Cc["@mozilla.org/text-input-processor;1"].createInstance(Ci.nsITextInputProcessor);
        keys.beginInputTransactionForTests(window);
        const press = (init) => {
          const event = new window.KeyboardEvent("", init);
          keys.keydown(event);
          keys.keyup(event);
        };
        for (const key of text) press({ key });
        // What Enter opens is the first of what the bar has found so far.
        await window.gURLBar.lastQueryContextPromise;
        if (window.gURLBar.value !== text) throw new Error(`the address bar has ${window.gURLBar.value}`);
        press({ key: "Enter", keyCode: 13 });
      }, address),
    stopBackground: () =>
      inBrowser(async (extension) => {
        const { extension: own } = WebExtensionPolicy.getByID(extension);
        await own.terminateBackground();
        if (own.backgroundState !== "stopped") throw new Error(`the background is ${own.backgroundState}`);
      }, id),
    async stop() {
      await session("DELETE", "").catch(() => {});
      kill();
      process.off("exit", kill);
    },
  };
}
