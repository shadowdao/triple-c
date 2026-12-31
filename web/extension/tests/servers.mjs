// What a sign-in is made of, on this computer: a provider, the service, and a
// program that listens on `localhost` and must not hear of it.

import fs from "node:fs";
import http from "node:http";
import https from "node:https";

// Names that the browsers are told to find here.
export const NAMES = ["service.example", "other.example", "provider.example"];

const listen = (server, port, host) =>
  new Promise((resolve, reject) => {
    server.on("error", reject);
    server.listen(port, host, () => resolve(server.address().port));
  });

async function bodyOf(request) {
  let body = "";
  for await (const chunk of request) body += chunk;
  return body;
}

const escaped = (text) => text.replaceAll("&", "&amp;").replaceAll('"', "&quot;");

export async function startServers(directory) {
  const tls = { key: fs.readFileSync(`${directory}/key.pem`), cert: fs.readFileSync(`${directory}/cert.pem`) };
  const asked = { service: [], local: [], spoken: 0 };
  // What the service does with `/finish`: "page", "redirect", "missing",
  // "denied", or "hang", which never answers.
  const way = { finish: "page" };
  // A frame that says to the page around it, and to itself, what the service's page
  // says to the extension.
  const speaker = (response, url) => {
    const message = { to: "triple-c-sign-in", kind: "expect", id: 1, end: url.searchParams.get("end"), state: url.searchParams.get("state") };
    const script = `const message = ${JSON.stringify(message)};
      parent.postMessage(message, "*"); postMessage(message, "*"); fetch("/spoken");`;
    page(response, "Speaker", `<script>${script}</script>`);
  };
  const page = (response, title, body) => {
    response.setHeader("content-type", "text/html; charset=utf-8");
    response.end(`<!doctype html><title>${title}</title>${body}`);
  };
  const keep = async (list, request) => {
    const body = await bodyOf(request);
    if (request.url !== "/favicon.ico") list.push({ method: request.method, path: request.url, body });
  };

  const onLocal = async (request, response) => {
    await keep(asked.local, request);
    page(response, "Program", "A program of the user's own computer.");
  };
  // Like the page of the service: it takes the address and clears it away.
  const onService = async (request, response) => {
    if (request.url.startsWith("/speaker")) return speaker(response, new URL(request.url, "https://service.example"));
    if (request.url === "/spoken") asked.spoken += 1;
    await keep(asked.service, request);
    const isFinish = request.url === "/finish";
    if (isFinish && way.finish === "hang") return;
    if (isFinish && way.finish === "redirect") {
      // As a proxy does that asks for a sign-in of its own.
      response.writeHead(302, { location: `https://provider.example:${providerPort}/` });
      return response.end();
    }
    if (isFinish && way.finish === "denied") {
      // As a proxy does that asks for a password.
      response.writeHead(401, { "www-authenticate": 'Basic realm="proxy"' });
      return response.end();
    }
    if (isFinish && way.finish === "missing") response.statusCode = 404;
    page(
      response,
      isFinish ? "Finish" : "Service",
      isFinish ? '<script>window.given = location.hash.slice(1); history.replaceState(null, "", "/finish");</script>' : "",
    );
  };
  const onProvider = async (request, response) => {
    await bodyOf(request);
    const url = new URL(request.url, "https://provider.example");
    const to = url.searchParams.get("to");
    if (url.pathname === "/sign-in") {
      return page(response, "Provider", `<form method="post" action="/done${escaped(url.search)}"><button>Go</button></form>`);
    }
    if (url.pathname === "/form-post") {
      const field = '<input type="hidden" name="code" value="not-a-real-code">';
      return page(response, "Provider", `<form method="post" action="${escaped(to)}">${field}<button>Go</button></form>`);
    }
    if (url.pathname === "/speaker") return speaker(response, url);
    if (url.pathname === "/spoken") {
      asked.spoken += 1;
      return page(response, "Provider", "");
    }
    if (url.pathname === "/") return page(response, "Provider", "");
    if (url.pathname === "/frame") return page(response, "Provider", `<iframe src="${escaped(to)}"></iframe>`);
    response.writeHead(302, { location: to });
    response.end();
  };

  const local4 = http.createServer(onLocal);
  const local6 = http.createServer(onLocal);
  const service = https.createServer(tls, onService);
  const localService = http.createServer(onService);
  const twin = https.createServer(tls, onService);
  const provider = https.createServer(tls, onProvider);
  const [more4, more6] = [http.createServer(onLocal), http.createServer(onLocal)];
  const servers = [local4, local6, more4, more6, service, localService, twin, provider];

  const onBoth = async (four, six) => {
    const port = await listen(four, 0, "127.0.0.1");
    // `localhost` is both. A machine without IPv6 has only the first.
    await listen(six, port, "::1").catch((error) => {
      if (!["EADDRNOTAVAIL", "EAFNOSUPPORT"].includes(error.code)) throw error;
    });
    return port;
  };
  const localPort = await onBoth(local4, local6);
  // Another program of this computer.
  const morePort = await onBoth(more4, more6);
  const servicePort = await listen(service, 0, "127.0.0.1");
  const providerPort = await listen(provider, 0, "127.0.0.1");
  const twinPort = await listen(twin, 0, "127.0.0.1");
  const localServicePort = await listen(localService, 0, "127.0.0.1");
  return {
    asked,
    way,
    localPort,
    morePort,
    service: `https://service.example:${servicePort}`,
    other: `https://other.example:${servicePort}`,
    // Another service on the same host.
    twin: `https://service.example:${twinPort}`,
    // Another program on the host of the service.
    neighbour: `https://service.example:${providerPort}/`,
    localService: `http://localhost:${localServicePort}`,
    provider: (path, to) => `https://provider.example:${providerPort}${path}?to=${encodeURIComponent(to)}`,
    stop() {
      for (const server of servers) {
        server.close();
        server.closeAllConnections();
      }
    },
  };
}
