// A browser on the page, and what is between it and the service: there answers
// can be late, lost or others.

import http from "node:http";
import net from "node:net";
import { chromium } from "playwright-core";

const ORIGIN = "https://tcw.example.com";
const COOKIE = "__Host-tcw";
// Added to each answer, in ms: what holds only on a fast machine shows with it.
const SLOW = Number(process.env.SLOW ?? 0);
const SERVICE = { host: process.env.SERVICE_HOST ?? "127.0.0.1", port: Number(process.env.SERVICE_PORT) };

export function check(isSo, what) {
  if (!isSo) throw new Error(what);
}

// How long to wait for what has to come: the disk of a busy machine may stall for many seconds.
export const LONGEST = 60_000;

// Waits until it is so. A page changes a moment after what is done to it.
export async function until(what, isSo, most = LONGEST) {
  const end = Date.now() + most;
  for (;;) {
    if (await isSo()) return;
    if (Date.now() > end) throw new Error(`not within ${most / 1000} s: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}

export const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The browser speaks to this in the clear, and it speaks to the service as a
// proxy with a certificate would. `way.session` is whose cookie is sent. `way.asked`
// has each request, with the `status` that the service answered.
// `way.meddle` may return, for a request: "hang" (it never arrives), "cut" (nor does
// that, and the connection ends), "lose" (it
// arrives, and its answer does not), a wait in ms, an answer `{ status, body }`,
// or a function that changes the service's answer, or holds it back; or a promise of one of
// these. What `way.pipes` is
// true for goes through as it comes, and is not noted.
export async function startProxy(session) {
  const way = { session, asked: [], meddle: () => undefined, pipes: () => false };
  const attached = new Set();
  const asTheProxy = (given) => {
    const headers = { ...given, host: new URL(ORIGIN).host };
    // `null`: the browser's own.
    if (way.session !== null) headers.cookie = `${COOKIE}=${way.session}`;
    if (headers.origin) headers.origin = ORIGIN;
    return headers;
  };
  const server = http.createServer(async (request, response) => {
    if (way.pipes(request)) {
      const options = { ...SERVICE, method: request.method, path: request.url, headers: asTheProxy(request.headers) };
      const onward = http.request(options, (answer) => {
        response.writeHead(answer.statusCode, answer.headers);
        // One that breaks off does so here too.
        answer.on("aborted", () => response.destroy());
        answer.pipe(response);
      });
      onward.on("error", () => response.destroy());
      // Whoever leaves here leaves there too.
      response.on("close", () => onward.destroy());
      return request.pipe(onward);
    }
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    const asked = { method: request.method, path: request.url, body: body.toString(), bytes: body, headers: request.headers };
    way.asked.push(asked);
    const instead = await way.meddle(asked);
    if (instead === "hang") return;
    if (instead === "cut") return response.destroy();
    const wait = SLOW + (typeof instead === "number" ? instead : 0);
    if (wait > 0) await pause(wait);
    if (instead?.status) {
      response.writeHead(instead.status, { "content-type": "application/json", ...instead.headers });
      return response.end(JSON.stringify(instead.body ?? {}));
    }
    const headers = asTheProxy(request.headers);
    const options = { ...SERVICE, method: request.method, path: request.url };
    const onward = http.request({ ...options, headers }, async (answer) => {
      asked.status = answer.statusCode;
      const parts = [];
      for await (const part of answer) parts.push(part);
      let whole = Buffer.concat(parts);
      if (instead === "lose") return response.destroy();
      const theirs = { ...answer.headers };
      if (typeof instead === "function") {
        whole = Buffer.from(await instead(whole.toString(), theirs));
        delete theirs["content-length"];
      }
      response.writeHead(answer.statusCode, theirs);
      response.end(whole);
    });
    onward.on("error", () => response.destroy());
    onward.end(body);
  });
  // A terminal: the two ends are put together, and whatever they say goes through.
  server.on("upgrade", (request, browser, first) => {
    const service = net.connect(SERVICE);
    const ends = [browser, service];
    for (const end of ends) {
      attached.add(end);
      end.on("error", () => {});
      end.on("close", () => {
        attached.delete(end);
        for (const other of ends) other.destroySoon();
      });
    }
    const headers = Object.entries(asTheProxy(request.headers)).map(([name, value]) => `${name}: ${value}\r\n`);
    service.write(`GET ${request.url} HTTP/1.1\r\n${headers.join("")}\r\n`);
    service.write(first);
    browser.pipe(service);
    service.pipe(browser);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  way.origin = `http://127.0.0.1:${server.address().port}`;
  way.stop = () => {
    server.close();
    server.closeAllConnections();
    for (const end of attached) end.destroy();
  };
  return way;
}

// A site of its own at `host`, with the page that `body` makes of a request.
export async function elsewhere(host, body) {
  const server = http.createServer(async (request, response) => {
    if (request.url === "/favicon.ico") return response.writeHead(404).end();
    response.writeHead(200, { "content-type": "text/html" });
    response.end(await body(request));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const stop = () => {
    server.close();
    server.closeAllConnections();
  };
  return { origin: `http://${host}:${server.address().port}`, stop };
}

// In the page: when something last came before the user, by the page's own clock.
export function noteWhatIsNew() {
  globalThis.newSince = Infinity;
  const note = () => (globalThis.newSince = performance.now());
  // The scripts have run by then.
  for (const kind of ["DOMContentLoaded", "visibilitychange"]) document.addEventListener(kind, note);
  window.addEventListener("focus", note);
  const { showModal } = HTMLDialogElement.prototype;
  HTMLDialogElement.prototype.showModal = function () {
    showModal.call(this);
    note();
  };
  // One that does not count is the beginning of the next wait.
  document.addEventListener("click", () => performance.now() - globalThis.newSince < 500 && note(), true);
}

// Until a click counts: a page drops one that comes within half a second. Where
// the clock stands still, the test has to let it go on.
export const isRead = (page) =>
  until("somebody has had time to read it", () => page.evaluate(() => performance.now() - globalThis.newSince >= 500));

// What can be done without the page.
export function asked(way) {
  // As a program of the user's would ask.
  const api = async (method, path, body) => {
    const answer = await fetch(`http://${SERVICE.host}:${SERVICE.port}${path}`, {
      method,
      headers: { origin: ORIGIN, cookie: `${COOKIE}=${way.session}`, "content-type": "application/json" },
      body: body && JSON.stringify(body),
    });
    const text = await answer.text();
    check(answer.ok, `${method} ${path} answered ${answer.status}: ${text}`);
    return text ? JSON.parse(text) : null;
  };
  // A system that is ready, made without the page.
  const create = async (name, more = {}) => {
    const [size] = await api("GET", "/api/sizes");
    const { id } = await api("POST", "/api/systems", { name, size_id: size.id, ...more });
    await until(`${name} is ready`, async () => {
      const system = await api("GET", `/api/systems/${id}`);
      return system.state === "running" && system.step === null;
    });
    return id;
  };
  return { api, create };
}

// With `opensTabs` the page may open tabs. Otherwise a blocker is in the browser,
// and terminals are shown in the page itself, where most tests look at them.
// The microphone is one of the browser's own, a tone that beeps. Without
// `allowsMicrophone` nobody lets the page use it.
export async function start({ opensTabs = false, allowsMicrophone = false } = {}) {
  const way = await startProxy(process.env.SESSION);
  const args = ["--use-fake-device-for-media-stream", `--use-fake-ui-for-media-stream${allowsMicrophone ? "" : "=deny"}`];
  // Sounds of a real person, for a try by hand.
  if (process.env.SOUND) args.push(`--use-file-for-fake-audio-capture=${process.env.SOUND}`);
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined, args });
  const context = await browser.newContext();
  context.setDefaultTimeout(LONGEST);
  await context.addInitScript(noteWhatIsNew);
  if (!opensTabs) await context.addInitScript(() => (window.open = () => null));
  const problems = [];
  // A new tab, on the list or on a part of the page. With `hasClock` its time
  // only goes on when it is told to.
  context.on("page", (page) => {
    page.on("pageerror", (error) => problems.push(`error in the page: ${error.message}`));
    page.on("console", (message) => {
      if (/Content Security Policy/.test(message.text())) problems.push(message.text());
    });
  });
  const open = async (part = "", hasClock = false, path = "/terminal") => {
    const page = await context.newPage();
    if (hasClock) await page.clock.install();
    await page.goto(`${way.origin}${path}${part}`);
    return page;
  };
  const { api, create } = asked(way);
  const stop = async () => {
    await browser.close();
    way.stop();
  };
  return { way, context, open, api, create, problems, stop };
}

// What people see and use.
// A click on it is that of somebody who has read what there is, unless it
// `isAtOnce`.
export const button = (place, name) => {
  const found = place.getByRole("button", { name, exact: true });
  const click = found.click.bind(found);
  found.click = async ({ isAtOnce = false, ...options } = {}) => {
    await found.waitFor();
    if (!isAtOnce) await isRead(found.page());
    return click(options);
  };
  return found;
};
export const dialog = (page) => page.getByRole("dialog");
export const state = (page) => page.locator(".state").textContent();
export const sees = (page, text) =>
  until(`"${text}" is seen`, () => page.getByText(text).first().isVisible());
// The text of what has the focus, or its ID.
export const focused = (page) =>
  page.evaluate(() => {
    const { activeElement } = document;
    return activeElement.id || activeElement.textContent || activeElement.tagName;
  });
// As if the tab were in the background, or in front again.
export const setHidden = (page, isHidden) =>
  page.evaluate((value) => {
    Object.defineProperty(document, "hidden", { value, configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  }, isHidden);
