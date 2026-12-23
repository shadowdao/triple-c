"use strict";

// Lists the user's terminals and attaches to one. A page for trying them out.
// Names, and all else that comes from the service or a system, are put into the
// page as text only, never as HTML.

// The service takes no larger message.
const MAX_MESSAGE = 64 * 1024;
const USED_EVERY = 60 * 1000;
// Waits before attaching again: doubling between these, and spread by half.
const FIRST_WAIT = 1000;
const LONGEST_WAIT = 30 * 1000;
// A connection that lasted this long begins again with the first wait.
const SETTLED = 10 * 1000;
// How often in a row attaching may fail before the page guesses why.
const MANY_FAILURES = 3;

const element = (id) => document.getElementById(id);
const encoder = new TextEncoder();
const term = new Terminal({ scrollback: 10000 });
const fit = new FitAddon.FitAddon();

// The terminal that is shown: its path, and how attaching to it goes.
let shown = null;
// The list that is being made, if there is one. An older one is dropped.
let listing = null;
let lastUsed = -Infinity;

function say(text) {
  element("status").textContent = text;
}

function isOpen() {
  return shown?.socket?.readyState === WebSocket.OPEN;
}

function sendSize() {
  const { cols, rows } = term;
  if (isOpen()) shown.socket.send(JSON.stringify({ type: "resize", cols, rows }));
}

function sendTyped(bytes) {
  // Cut between any two bytes: the terminal gets them as one stream.
  for (let at = 0; at < bytes.length && isOpen(); at += MAX_MESSAGE) {
    shown.socket.send(bytes.subarray(at, at + MAX_MESSAGE));
  }
}

// Keeps the session alive. Only for what a person does: xterm.js also sends
// answers of its own as if they were typed.
function noteUse(event) {
  const now = performance.now();
  if (!event.isTrusted || !isOpen() || now - lastUsed < USED_EVERY) return;
  lastUsed = now;
  shown.socket.send(JSON.stringify({ type: "used" }));
}

function attach() {
  const mine = shown;
  element("again").hidden = true;
  fit.fit();
  const { cols, rows } = term;
  const url = new URL(`${mine.path}/attach?cols=${cols}&rows=${rows}`, location.href);
  url.protocol = url.protocol.replace("http", "ws");
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  mine.socket = socket;
  const began = performance.now();
  // The window may have changed meanwhile.
  socket.onopen = () => shown === mine && sendSize();
  socket.onmessage = ({ data }) => {
    if (shown !== mine) return;
    if (typeof data === "string") {
      const message = JSON.parse(data);
      if (message.type === "ended") mine.exitCode = message.code;
      return;
    }
    if (!mine.works) {
      mine.works = true;
      mine.failures = 0;
      say("Attached.");
    }
    term.write(new Uint8Array(data));
  };
  socket.onclose = ({ code }) => {
    if (shown !== mine) return;
    if (mine.works && performance.now() - began >= SETTLED) mine.tries = 0;
    mine.works = false;
    afterClose(mine, code);
  };
}

function afterClose(mine, code) {
  switch (code) {
    case 4401:
      signedOut();
      break;
    case 4404:
      say(
        mine.exitCode === undefined
          ? "The terminal is gone."
          : `The terminal has ended with code ${mine.exitCode}.`,
      );
      break;
    case 4410:
      say("Detached. The terminal goes on.");
      element("again").hidden = false;
      break;
    case 1001:
      attachLater(mine, "The service is restarting.");
      break;
    case 4503:
      attachLater(mine, "The system is not connected.");
      break;
    default:
      // A page is not told why, or whether an upgrade was refused.
      checkSession(mine);
  }
}

async function checkSession(mine) {
  let text = "The connection is lost.";
  try {
    const response = await fetch("/api/me", { cache: "no-store" });
    if (shown !== mine) return;
    if (response.status === 401) return signedOut();
    if (response.ok) mine.failures += 1;
  } catch {
    if (shown !== mine) return;
    text = "The service cannot be reached.";
  }
  if (mine.failures >= MANY_FAILURES) {
    text += " You can be attached to at most 20 terminals; close some if you have more open.";
  }
  attachLater(mine, text);
}

function attachLater(mine, why) {
  const longest = Math.min(LONGEST_WAIT, FIRST_WAIT * 2 ** mine.tries);
  const wait = longest * (0.5 + Math.random());
  mine.tries += 1;
  say(`${why} Attaching again in ${Math.ceil(wait / 1000)} s.`);
  mine.timer = setTimeout(attach, wait);
}

function leave() {
  const left = shown;
  shown = null;
  clearTimeout(left?.timer);
  left?.socket?.close();
  element("again").hidden = true;
  element("terminal").hidden = true;
}

function signedOut() {
  say("You are not signed in.");
  element("sign-in").hidden = false;
}

function openTerminal(path, name) {
  leave();
  listing = null;
  element("title").textContent = name;
  element("systems").replaceChildren();
  element("terminal").hidden = false;
  say("Attaching.");
  term.reset();
  shown = { path, tries: 0, failures: 0, works: false };
  attach();
  term.focus();
}

async function ask(path) {
  const response = await fetch(path, { cache: "no-store" });
  if (response.status === 401) {
    signedOut();
    return null;
  }
  const answer = await response.json();
  if (!response.ok) throw new Error(answer.error ?? `status ${response.status}`);
  return answer;
}

function added(parent, tag, text) {
  const child = document.createElement(tag);
  child.textContent = text;
  parent.append(child);
  return child;
}

async function listTerminals(system, place) {
  const path = `/api/systems/${encodeURIComponent(system.id)}/terminals`;
  try {
    const terminals = await ask(path);
    if (terminals?.length === 0) added(place, "p", "No terminals.");
    for (const { id, kind, name, attached } of terminals ?? []) {
      const title = `${name ?? "Unnamed"} (${kind})`;
      const line = added(place, "p", "");
      const button = added(line, "button", title);
      button.type = "button";
      button.addEventListener("click", () => openTerminal(`${path}/${encodeURIComponent(id)}`, title));
      if (attached) added(line, "span", " attached");
    }
  } catch (error) {
    added(place, "p", `The terminals cannot be listed: ${error.message}`);
  }
}

async function showList() {
  leave();
  const mine = {};
  listing = mine;
  element("title").textContent = "Terminals";
  element("sign-in").hidden = true;
  say("");
  const place = element("systems");
  place.replaceChildren();
  try {
    const systems = await ask("/api/systems");
    if (listing !== mine) return;
    if (systems?.length === 0) say("You have no systems.");
    for (const system of systems ?? []) {
      const section = added(place, "section", "");
      added(section, "h2", system.name);
      if (system.connected) listTerminals(system, section);
      else added(section, "p", "Not connected.");
    }
  } catch (error) {
    if (listing === mine) say(`The systems cannot be listed: ${error.message}`);
  }
}

// Ctrl+C copies what is selected, and otherwise goes to the terminal. Ctrl+V
// pastes. The browser does both, if xterm.js leaves the key alone.
function isForTerminal(event) {
  const isControl = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
  if (event.type !== "keydown" || !isControl) return true;
  if (event.key === "c" && term.hasSelection()) {
    // After the copying, so that the next Ctrl+C interrupts.
    setTimeout(() => term.clearSelection());
    return false;
  }
  return event.key !== "v";
}

const box = element("terminal");
term.loadAddon(fit);
term.open(box);
term.attachCustomKeyEventHandler(isForTerminal);
term.onData((text) => sendTyped(encoder.encode(text)));
term.onBinary((text) => sendTyped(Uint8Array.from(text, (c) => c.charCodeAt(0))));
term.onResize(sendSize);
new ResizeObserver(() => box.hidden || fit.fit()).observe(box);
for (const kind of ["keydown", "paste", "compositionend", "pointerdown", "wheel"]) {
  box.addEventListener(kind, noteUse, { capture: true, passive: true });
}
element("list").addEventListener("click", showList);
element("again").addEventListener("click", () => {
  say("Attaching.");
  attach();
  term.focus();
});
showList();
