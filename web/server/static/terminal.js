"use strict";

// Lists the user's terminals and attaches to one. A page for trying them out.
// Names, and all else that comes from the service or a system, are put into the
// page as text only, never as HTML.

// The service takes no larger message.
const MAX_MESSAGE = 64 * 1024;
const USED_EVERY = 60 * 1000;
// After how much more output that was drawn the service hears of it. It sends
// only 256 KiB beyond what it has heard of, so that none piles up here.
const CONFIRM_EVERY = 32 * 1024;
// How long the page waits to hear whether the session is over.
const LONGEST_CHECK = 10 * 1000;
// Waits before attaching again: doubling between these, and spread by half.
const FIRST_WAIT = 1000;
const LONGEST_WAIT = 30 * 1000;
// A connection that lasted this long begins again with the first wait.
const SETTLED = 10 * 1000;
// How often in a row attaching may fail before the page guesses why.
const MANY_FAILURES = 3;

const element = (id) => document.getElementById(id);
const box = element("terminal");
const encoder = new TextEncoder();

// The terminal that is shown: its path, its own xterm.js, and how attaching to
// it goes. What belongs to one never uses this to find its connection: it may
// be about another by then.
let shown = null;
// The list that is being made, if there is one. An older one is dropped.
let listing = null;

function say(text) {
  element("status").textContent = text;
}

function isOpen(socket) {
  return socket?.readyState === WebSocket.OPEN;
}

function sendSize({ term, socket }) {
  const { cols, rows } = term;
  if (isOpen(socket)) socket.send(JSON.stringify({ type: "resize", cols, rows }));
}

function sendTyped({ socket }, bytes) {
  // Cut between any two bytes: the terminal gets them as one stream.
  for (let at = 0; at < bytes.length && isOpen(socket); at += MAX_MESSAGE) {
    socket.send(bytes.subarray(at, at + MAX_MESSAGE));
  }
}

// Keeps the session alive. Only for what a person does: xterm.js also sends
// answers of its own as if they were typed.
function noteUse(event) {
  const now = performance.now();
  if (!event.isTrusted || !isOpen(shown?.socket) || now - shown.lastUsed < USED_EVERY) return;
  shown.lastUsed = now;
  shown.socket.send(JSON.stringify({ type: "used" }));
}

// Each opened terminal has its own: what waits to be drawn, the modes and the
// answers of one can then not get into another.
function newTerminal(path) {
  const term = new Terminal({ scrollback: 10000 });
  const fit = new FitAddon.FitAddon();
  const mine = { path, term, fit, tries: 0, failures: 0, works: false };
  term.loadAddon(fit);
  term.open(box);
  term.attachCustomKeyEventHandler((event) => isForTerminal(term, event));
  term.onData((text) => sendTyped(mine, encoder.encode(text)));
  term.onBinary((text) => sendTyped(mine, Uint8Array.from(text, (c) => c.charCodeAt(0))));
  term.onResize(() => sendSize(mine));
  return mine;
}

function attach(mine) {
  element("again").hidden = true;
  // Once everything of the last connection is drawn: xterm.js may answer it,
  // and that must not get into the new one.
  mine.term.write("", () => shown === mine && connect(mine));
}

function connect(mine) {
  mine.fit.fit();
  const { cols, rows } = mine.term;
  const url = new URL(`${mine.path}/attach?cols=${cols}&rows=${rows}`, location.href);
  url.protocol = url.protocol.replace("http", "ws");
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  mine.socket = socket;
  // The service may not have noted the last one before the connection ended.
  mine.lastUsed = -Infinity;
  const began = performance.now();
  // Bytes of this connection: not drawn yet, drawn, and confirmed.
  let waiting = 0;
  let drawn = 0;
  let confirmed = 0;
  const draw = (output) => {
    waiting += output.length;
    mine.term.write(output, () => {
      waiting -= output.length;
      drawn += output.length;
      if (waiting > 0 && drawn - confirmed < CONFIRM_EVERY) return;
      confirmed = drawn;
      if (isOpen(socket)) socket.send(JSON.stringify({ type: "shown", bytes: drawn }));
    });
  };
  // The window may have changed meanwhile.
  socket.onopen = () => shown === mine && sendSize(mine);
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
    draw(new Uint8Array(data));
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
  // First, since the answer may take long.
  say(text);
  try {
    const signal = AbortSignal.timeout(LONGEST_CHECK);
    const response = await fetch("/api/me", { cache: "no-store", signal });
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
  mine.timer = setTimeout(() => attach(mine), wait);
}

function leave() {
  const left = shown;
  shown = null;
  clearTimeout(left?.timer);
  left?.socket?.close();
  left?.term.dispose();
  element("again").hidden = true;
  box.hidden = true;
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
  box.hidden = false;
  say("Attaching.");
  shown = newTerminal(path);
  attach(shown);
  shown.term.focus();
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
function isForTerminal(term, event) {
  const isControl = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
  if (event.type !== "keydown" || !isControl) return true;
  if (event.key === "c" && term.hasSelection()) {
    // After the copying, so that the next Ctrl+C interrupts.
    setTimeout(() => term.clearSelection());
    return false;
  }
  return event.key !== "v";
}

new ResizeObserver(() => box.hidden || shown?.fit.fit()).observe(box);
for (const kind of ["keydown", "paste", "compositionend", "pointerdown", "wheel"]) {
  box.addEventListener(kind, noteUse, { capture: true, passive: true });
}
element("list").addEventListener("click", showList);
element("again").addEventListener("click", () => {
  say("Attaching.");
  attach(shown);
  shown.term.focus();
});
showList();
