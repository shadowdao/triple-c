// The service and the ports of systems by the names that they have in earnest, over TLS:
// all below example.com, so on one site for the browser. What is in front of the service
// here changes nothing of what passes, unlike `startProxy`, and notes it. The programs on
// the ports are the test's own.

import http from "node:http";
import https from "node:https";
import net from "node:net";
import { chromium } from "playwright-core";
import { asked as means, check, LONGEST, noteWhatIsNew } from "./browser.mjs";

export const SERVICE = "https://tcw.example.com";
const COOKIE = "__Host-tcw";
const { SOCKETS, CERTIFICATE, KEY } = process.env;
const UPSTREAM = { host: "127.0.0.1", port: Number(process.env.SERVICE_PORT) };

// The rows of a SELECT, or null for whatever else is done in the database.
export const db = (sql) => tell("/", sql);
// Has the editor's script print this from now on, and gives what it was asked to do.
export const editorSays = (prints = "") => tell("/editor", prints);
const tell = (path, text) =>
  new Promise((resolve, reject) => {
    const request = http.request({ socketPath: `${SOCKETS}/database`, path, method: "POST" }, async (answer) => {
      const parts = [];
      for await (const part of answer) parts.push(part);
      const said = Buffer.concat(parts).toString();
      if (answer.statusCode === 200) resolve(JSON.parse(said));
      else reject(new Error(`${text}: ${answer.statusCode} ${said}`));
    });
    request.on("error", reject);
    request.end(text);
  });

// Has `answer` answer what the port is asked, and returns all that it was asked.
export async function program(port, answer, upgrade = (request, socket) => socket.destroy()) {
  const heard = [];
  const server = http.createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const { method, url, headers } = request;
    // The whole Chromium asks for it by itself, the small one does not.
    if (url === "/favicon.ico") return response.writeHead(404).end();
    heard.push({ method, url, headers, body: Buffer.concat(chunks).toString() });
    await answer(request, response);
  });
  server.on("upgrade", (request, socket) => {
    const { method, url, headers } = request;
    heard.push({ method, url, headers, body: "" });
    socket.on("error", () => {});
    upgrade(request, socket);
  });
  await new Promise((resolve) => server.listen(`${SOCKETS}/${port}`, resolve));
  programs.push(server);
  return heard;
}
const programs = [];

export const html = (response, body, headers = {}) => {
  response.writeHead(200, { "content-type": "text/html; charset=utf-8", ...headers });
  response.end(body);
};

// Each request has its `host`, `method`, `path`, `headers` and `body`, and once it is
// answered `status`, `answer` (its headers) and `text`. `way.hold` may return a promise
// that a request waits for. `way.keepsNoCookies`: as if the browser did not, of ports.
async function listen() {
  const way = { asked: [], hold: () => undefined, keepsNoCookies: false };
  const open = new Set();
  const note = ({ method, url, headers }) => {
    const asked = { host: headers.host, method, path: url, headers, body: "" };
    way.asked.push(asked);
    return asked;
  };
  const server = https.createServer({ cert: CERTIFICATE, key: KEY }, async (request, response) => {
    const asked = note(request);
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    asked.body = body.toString();
    await way.hold(asked);
    const options = { ...UPSTREAM, method: request.method, path: request.url, headers: request.rawHeaders };
    const onward = http.request(options, (answer) => {
      asked.status = answer.statusCode;
      asked.answer = answer.headers;
      asked.text = "";
      let headers = answer.rawHeaders;
      if (way.keepsNoCookies && !asked.host.startsWith("tcw.")) {
        const pairs = headers.flatMap((name, at) => (at % 2 ? [] : [[name, headers[at + 1]]]));
        headers = pairs.filter(([name]) => name.toLowerCase() !== "set-cookie").flat();
      }
      response.sendDate = false;
      response.writeHead(answer.statusCode, headers);
      answer.on("data", (part) => (asked.text += part));
      answer.pipe(response);
      answer.on("error", () => response.destroy());
    });
    onward.on("error", () => response.destroy());
    response.on("close", () => onward.destroy());
    onward.end(body);
  });
  server.on("upgrade", (request, browser, first) => {
    const asked = note(request);
    const service = net.connect(UPSTREAM);
    for (const [end, other] of [[browser, service], [service, browser]]) {
      open.add(end);
      end.on("error", () => {});
      end.on("close", () => (open.delete(end), other.destroySoon()));
    }
    const { rawHeaders } = request;
    const lines = rawHeaders.flatMap((name, at) => (at % 2 ? [] : [`${name}: ${rawHeaders[at + 1]}\r\n`]));
    service.write(`GET ${request.url} HTTP/1.1\r\n${lines.join("")}\r\n`);
    service.write(first);
    service.once("data", (data) => (asked.status = Number(data.toString("latin1").split(" ")[1])));
    browser.pipe(service);
    service.pipe(browser);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  way.port = server.address().port;
  way.stop = () => {
    server.close();
    server.closeAllConnections();
    for (const end of open) end.destroy();
  };
  return way;
}

// Whoever has the session that `context` is given.
const signIn = (context, value) =>
  context.addCookies([
    { name: COOKIE, value, domain: "tcw.example.com", path: "/", secure: true, httpOnly: true, sameSite: "Lax" },
  ]);

// Ann in a browser, with her systems. `keepsPages`: it shows a page from its memory if
// somebody goes back to it, which Playwright turns off otherwise.
export async function start({ keepsPages = false } = {}) {
  const way = await listen();
  const browser = await chromium.launch({
    executablePath: keepsPages ? undefined : process.env.CHROMIUM || undefined,
    // The small one that has no window cannot keep any.
    channel: keepsPages ? "chromium" : undefined,
    args: [
      `--host-resolver-rules=MAP *.example.com:443 127.0.0.1:${way.port}`,
      // Or it would register no service worker, whatever the address.
      "--ignore-certificate-errors",
    ],
    ignoreDefaultArgs: keepsPages ? ["--disable-back-forward-cache"] : [],
  });
  const problems = [];
  // A browser of its own, with this session or nobody's.
  const another = async (session, options = {}) => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, ...options });
    context.setDefaultTimeout(LONGEST);
    await context.addInitScript(noteWhatIsNew);
    context.on("page", (page) => {
      const isOwn = () => page.url().startsWith(SERVICE);
      page.on("pageerror", (error) => isOwn() && problems.push(`error in the page: ${error.message}`));
      page.on("console", (message) => {
        if (isOwn() && /Content Security Policy/.test(message.text())) problems.push(message.text());
      });
    });
    if (session) await signIn(context, session);
    return context;
  };
  const context = await another(process.env.SESSION);
  const { api, create } = means({ session: process.env.SESSION });
  const stop = async () => {
    await browser.close();
    way.stop();
    for (const server of programs) {
      server.close();
      server.closeAllConnections();
    }
  };
  // The address of a port of this system, made without the page.
  const address = async (system, port, asWho = api) => (await asWho("POST", `/api/systems/${system}/ports`, { port })).address;
  return { way, context, another, api, create, address, problems, stop };
}

export const bob = () => means({ session: process.env.BOB_SESSION });
export { check };
