// The extension with the service itself: from an address on `localhost` to the
// answer of the program on a system. Usage: service.mjs DIRECTORY BROWSER,
// started by web/server/tests/extension.rs for run.sh.

import fs from "node:fs";
import { asked, check, pause, startProxy, until } from "../../e2e/page/browser.mjs";
import { startChromium } from "./chromium.mjs";
import { startFirefox } from "./firefox.mjs";

const MOST = 400_000;
const SLOWEST = 120_000;
const ADDRESS = "http://localhost:8250/callback?code=s3cret%2Fa+b&state=x==";

const [directory, which] = process.argv.slice(2);
setTimeout(() => {
  console.error("it did not end in time");
  process.exit(1);
}, MOST).unref();

const own = fs.mkdtempSync(`${directory}/service-${which}-`);
const file = fs.readdirSync(`${directory}/packages`).find((name) => name.includes(`-${which}.`));
const way = await startProxy(process.env.SESSION);
// The browser is told that the service is on this computer, as it is.
const service = way.origin.replace("127.0.0.1", "localhost");
let browser;
try {
  await asked(way).create("box");
  browser = await (which === "firefox" ? startFirefox : startChromium)({
    extension: `${directory}/${which}-unpacked`,
    package: `${directory}/packages/${file}`,
    directory: own,
  });
  const has = (tab, text) => until(`"${text}" is seen`, async () => (await tab.text()).includes(text), SLOWEST);
  const setUp = await browser.openOwn("setup.html");
  await setUp.fill("Address of the service", service);
  await setUp.click("Save");
  await has(setUp, "Saved.");
  const popup = await browser.openOwn("popup.html");
  await has(popup, "Wait for a sign-in");
  await popup.click("Wait for a sign-in");
  await has(popup, "Stop waiting");

  const tab = await browser.open();
  await tab.go(ADDRESS);
  await has(tab, "A program on your system box waits on port 8250");
  check((await tab.url()) === `${service}/finish`, "the address is still shown");
  // A click too soon after the page came, or after another such click, does not
  // count. How long the browser takes to bring it to the front is not known.
  await until("it is finished", async () => {
    await pause(1000);
    const text = await tab.text();
    if (text.includes("waits on port 8250")) await tab.click("Finish it on box, port 8250");
    return text.includes("The program on box was given the address");
  }, SLOWEST);
  const sent = way.asked.filter(({ path }) => path.endsWith("/sign-in"));
  check(sent.length === 1 && JSON.parse(sent[0].body).address === ADDRESS, "it was changed on its way, or sent twice");
  check(!way.asked.some(({ path }) => path.includes("s3cret")), "the address was asked for");
  await has(popup, "Wait for a sign-in");
  console.log(`ok: ${browser.name} ${browser.version()}`);
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
} finally {
  await browser?.stop().catch(() => {});
  way.stop();
}
