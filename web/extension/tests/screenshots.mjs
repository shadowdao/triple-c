// The pictures for the stores, 1280 by 800, of the real pages with made-up
// addresses. Usage: screenshots.mjs DIRECTORY SOURCE, started by run.sh.

import fs from "node:fs";
import { startChromium } from "./chromium.mjs";
import { startServers } from "./servers.mjs";

const SERVICE = "https://triple-c.example.com";
const OTHER = "https://triple-c.home.example.net";
const [directory, extension] = process.argv.slice(2);
const target = `${directory}/screenshots`;
fs.mkdirSync(target);
const servers = await startServers(directory);

async function take(scheme, options, work, allowed) {
  const own = fs.mkdtempSync(`${directory}/pictures-`);
  const browser = await startChromium({ extension, directory: own, options: { ...options, colorScheme: scheme }, allowed });
  const shoot = async (tab, name) => {
    const path = `${target}/${name}-${scheme}.png`;
    await tab.page.screenshot({ path });
    console.log(path);
  };
  try {
    await work(browser, shoot);
  } finally {
    await browser.stop();
  }
}

try {
  for (const scheme of ["light", "dark"]) {
    await take(scheme, { viewport: { width: 800, height: 500 }, deviceScaleFactor: 1.6 }, async (browser, shoot) => {
      const own = await browser.openOwn("setup.html");
      // Two that are there, with made-up addresses.
      await own.evaluate((services) => chrome.storage.local.set({ services }), [SERVICE, OTHER]);
      await own.page.getByText(OTHER).waitFor();
      await shoot(own, "1-set-up");
    }, [SERVICE, OTHER].map((service) => new URL(service).hostname));
    await take(scheme, { viewport: { width: 640, height: 400 }, deviceScaleFactor: 2 }, async (browser, shoot) => {
      const own = await browser.openOwn("setup.html");
      await own.evaluate((service) => chrome.storage.local.set({ services: [service] }), SERVICE);
      const popup = await browser.openOwn("popup.html");
      // In the middle of the picture, and nothing else is changed.
      await popup.page.addStyleTag({ content: "body.popup { margin: 1.5rem auto 0; }" });
      const button = popup.page.getByRole("button", { name: "Wait for a sign-in" });
      await button.waitFor();
      await shoot(popup, "2-ready");
      await button.click();
      await popup.page.getByRole("button", { name: "Stop waiting" }).waitFor();
      await shoot(popup, "3-waiting");
      await popup.page.getByRole("button", { name: "Stop waiting" }).click();
      await own.evaluate((services) => chrome.storage.local.set({ services }), [SERVICE, OTHER]);
      await popup.page.getByLabel("For which service").waitFor();
      await button.waitFor();
      await shoot(popup, "4-several");
    }, [SERVICE, OTHER].map((service) => new URL(service).hostname));
  }
} finally {
  servers.stop();
}
process.exit(0);
