// The extension with the service itself: from an address on `localhost` to the
// answer of the program on a system, after its button and by itself. Usage:
// service.mjs DIRECTORY BROWSER, started by web/server/tests/extension.rs for run.sh.

import { randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import { asked, check, elsewhere, pause, startProxy, until } from "../../e2e/page/browser.mjs";
import { startChromium } from "./chromium.mjs";
import { startFirefox } from "./firefox.mjs";

const MOST = 400_000;
const SLOWEST = 120_000;
const WAITS = "LONGEST_ANSWER = 2000";
const ADDRESS = "http://localhost:8250/callback?code=s3cret%2Fa+b&state=x==";

// What a program in a terminal writes: the machine of the test shows everybody what
// is typed there. This is one more page that is attached, and gives what types.
const attached = (way, path) =>
  new Promise((resolve, reject) => {
    const headers = {
      connection: "Upgrade",
      upgrade: "websocket",
      origin: way.origin,
      "sec-websocket-version": "13",
      "sec-websocket-key": randomBytes(16).toString("base64"),
    };
    const request = http.get(`${way.origin}${path}/attach?cols=80&rows=24`, { headers });
    request.on("error", reject);
    request.on("response", ({ statusCode }) => reject(new Error(`the terminal answered ${statusCode}`)));
    request.on("upgrade", (_, socket) => {
      socket.on("error", () => {});
      // What comes is not looked at, but has to go somewhere.
      socket.resume();
      const type = (text) => {
        const mask = randomBytes(4);
        const bytes = Buffer.from(text).map((byte, at) => byte ^ mask[at % 4]);
        const head = Buffer.from([0x82, 0x80 | (bytes.length < 126 ? bytes.length : 126)]);
        const length = bytes.length < 126 ? [] : [bytes.length >> 8, bytes.length & 255];
        socket.write(Buffer.concat([head, Buffer.from(length), mask, bytes]));
      };
      resolve({ type, leave: () => socket.destroy() });
    });
  });

const [directory, which] = process.argv.slice(2);
setTimeout(() => {
  console.error("it did not end in time");
  process.exit(1);
}, MOST).unref();

const own = fs.mkdtempSync(`${directory}/service-${which}-`);
const file = fs.readdirSync(`${directory}/packages`).find((name) => name.includes(`-${which}.`));
const way = await startProxy(process.env.SESSION);
// The page waits 2 s for the extension and then goes on without it, as with one that was
// removed. That is tested elsewhere. Here the extension has to answer, however slowly this
// machine starts it.
way.meddle = ({ path, headers }) => {
  if (path !== "/sign-in.js") return undefined;
  // All of it, and not compressed, nor only that it is as it was.
  for (const name of ["accept-encoding", "if-none-match", "if-modified-since"]) delete headers[name];
  return (text) => {
    check(text.includes(WAITS), "the page waits in another way");
    return text.replace(WAITS, `LONGEST_ANSWER = ${SLOWEST}`);
  };
};
// The browser is told that the service is on this computer, as it is.
const service = way.origin.replace("127.0.0.1", "localhost");
// Signs in after a press, as a provider does.
const provider = await elsewhere("provider.example", () => `<button>Sign in</button><script>
  document.querySelector("button").onclick = () => {
    const given = new URLSearchParams(location.search);
    location.href = given.get("redirect_uri") + "?code=s3cret%2Fby-itself&state=" + encodeURIComponent(given.get("state"));
  };</script>`);
let browser;
let writer;
try {
  const { api, create } = asked(way);
  const id = await create("box");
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
  await tab.close();

  // The same from "Open" in the terminal, without any other press for it.
  const { id: work } = await api("POST", `/api/systems/${id}/terminals`, { kind: "bash", name: "work" });
  const windows = () => setUp.evaluate(async () => (await chrome.windows.getAll()).length);
  const before = await windows();
  const terminal = await browser.open();
  await terminal.go(`${service}/terminal#terminal=${id}/${work}`);
  writer = await attached(way, `/api/systems/${id}/terminals/${work}`);
  // It is there once something was written to it.
  await until("the terminal is attached", async () => {
    writer.type("x");
    await pause(500);
    return (await terminal.text()).includes("Attached.");
  }, SLOWEST);
  const state = "made-up-0123456789.~abc";
  const end = "http://localhost:8250/callback";
  const page = `${provider.origin}/authorize?redirect_uri=${encodeURIComponent(end)}&state=${encodeURIComponent(state)}`;
  // As the stand-in for a browser says it if the program waits there itself.
  writer.type(["waits", "open"].map((kind) => `\x1b]7777;${kind};${Buffer.from(page).toString("base64")};end\x07`).join(""));
  await has(terminal, "Your browser extension brings it there.");
  // A press that counts makes the button wait for the extension, and then takes it away: a
  // second one would wait for a button that never comes back.
  const canOpen = () =>
    terminal.evaluate(() => [...document.querySelectorAll("button")].some((one) => one.textContent === "Open" && one.ariaDisabled !== "true"));
  await until("it is opened", async () => {
    // A press can come too soon, as above.
    await pause(1000);
    if (await canOpen()) await terminal.click("Open");
    const text = await terminal.text();
    check(!text.includes("It was opened in a new tab"), "the page went on without the extension");
    return text.includes("Sign in in the window");
  }, SLOWEST);
  await until("a window has come", async () => (await windows()) === before + 1, SLOWEST);
  await browser.inWindow("/authorize", (there) => there.click("Sign in"));
  await has(terminal, "Handed to the program on box.");
  await until("the window is closed", async () => (await windows()) === before, SLOWEST);
  const all = way.asked.filter(({ path }) => path.endsWith("/sign-in"));
  const handed = `${end}?code=s3cret%2Fby-itself&state=${encodeURIComponent(state)}`;
  check(all.length === 2 && JSON.parse(all[1].body).address === handed, "it was changed on its way, or sent twice");
  check(!way.asked.some(({ path }) => path.includes("s3cret")), "the address was asked for");
  await until("nothing waits", () => setUp.evaluate(async () => (await chrome.declarativeNetRequest.getSessionRules()).length === 0), SLOWEST);
  console.log(`ok: ${browser.name} ${browser.version()}`);
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
} finally {
  writer?.leave();
  await browser?.stop().catch(() => {});
  provider.stop();
  way.stop();
}
