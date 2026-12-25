"use strict";

// Attaches to terminals, and lists and creates those of a system. What the
// other scripts of the page need too is here as well. Names, and all else that
// comes from the service or a system, are put into the page as text only, never
// as HTML.

// The service takes no larger message.
const MAX_MESSAGE = 64 * 1024;
const USED_EVERY = 60 * 1000;
// After how much more output that was drawn the service hears of it. It sends
// only 256 KiB beyond what it has heard of, so that none piles up here.
const CONFIRM_EVERY = 32 * 1024;
// How long the page waits to hear whether the session is over.
const LONGEST_CHECK = 10 * 1000;
// The same for any other answer, and for that to a change. A request that never
// ends would hold up all that follows it.
const LONGEST_LOOK = 15 * 1000;
const LONGEST_CHANGE = 60 * 1000;
// Waits before attaching again: doubling between these, and spread by half.
const FIRST_WAIT = 1000;
const LONGEST_WAIT = 30 * 1000;
// A connection that lasted this long begins again with the first wait.
const SETTLED = 10 * 1000;
// How often in a row attaching may fail before the page guesses why.
const MANY_FAILURES = 3;

const KINDS = new Map([
  ["claude", "Claude Code"],
  ["bash", "Shell"],
]);
// One that only the service starts.
const SET_UP_KIND = "setup";
// The longest name of a terminal that the service takes.
const MAX_NAME = 80;

// The colours of the desktop app's terminals.
const THEME = {
  background: "#0d1117",
  foreground: "#e6edf3",
  cursor: "#58a6ff",
  selectionBackground: "#264f78",
  black: "#484f58",
  red: "#ff7b72",
  green: "#3fb950",
  yellow: "#d29922",
  blue: "#58a6ff",
  magenta: "#bc8cff",
  cyan: "#39d353",
  white: "#b1bac4",
  brightBlack: "#6e7681",
  brightRed: "#ffa198",
  brightGreen: "#56d364",
  brightYellow: "#e3b341",
  brightBlue: "#79c0ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#56d364",
  brightWhite: "#f0f6fc",
};
const FONT = "'JetBrains Mono', 'Fira Code', 'Cascadia Code', Menlo, Monaco, monospace";
const isNarrow = matchMedia("(max-width: 40rem)");

const element = (id) => document.getElementById(id);
const box = element("terminal");
const encoder = new TextEncoder();

// The terminal that is shown: its path, its own xterm.js, and how attaching to
// it goes. What belongs to one never uses this to find its connection: it may
// be about another by then.
let shown = null;
// The list or form that is shown, or being made, if there is one. What belongs
// to an older one is dropped.
let listing = null;
// What tells whether something would be lost by leaving: one for each form that
// is shown.
let drafts = [];

// `tone` is how it looks: "ok", "busy", "wait" (it goes on by itself) or "stop"
// (it does not).
function say(text, tone = "") {
  element("status").textContent = text;
  element("notice").dataset.tone = tone;
  element("wait").replaceChildren();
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

// Tells the service that somebody has the terminal before them, so that nothing in
// it is new to them any more. Not if it is only open: it is also attached again by
// itself, and a window can lie behind others.
let isInFront = !document.hidden && document.hasFocus();
function noteSeen() {
  if (!isInFront || !shown?.works || !isOpen(shown.socket)) return;
  shown.socket.send(JSON.stringify({ type: "seen" }));
  globalThis.agentIsSeen?.(shown.path);
}
// Also when they go: until then they have seen it.
function noteFront() {
  const wasInFront = isInFront;
  const isNow = !document.hidden && document.hasFocus();
  if (wasInFront === isNow) return;
  isInFront = true;
  noteSeen();
  isInFront = isNow;
}
for (const kind of ["focus", "blur"]) window.addEventListener(kind, noteFront);
document.addEventListener("visibilitychange", noteFront);

// Each opened terminal has its own: what waits to be drawn, the modes and the
// answers of one can then not get into another.
function newTerminal(path) {
  const term = new Terminal({
    scrollback: 10000,
    theme: THEME,
    fontFamily: FONT,
    fontSize: isNarrow.matches ? 12 : 14,
  });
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
      say("Attached.", "ok");
      noteSeen();
      if (mine.lookUp) sayLater(mine);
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

async function sayLater(mine) {
  const found = await mine.lookUp().catch(() => null);
  if (shown !== mine || !found?.kind) return;
  mine.lookUp = null;
  sayTerminal(found);
}

// Somebody may have signed in again in another tab.
async function comeBack() {
  const [mine, was] = [shown, listing];
  const signal = AbortSignal.timeout(LONGEST_CHECK);
  const response = await fetch("/api/me", { cache: "no-store", signal }).catch(() => null);
  if (!response?.ok || shown !== mine || listing !== was || element("sign-in").hidden) return;
  element("sign-in").hidden = true;
  if (!mine) return showPart();
  say("Attaching.", "busy");
  attach(mine);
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
        "stop",
      );
      break;
    case 4410:
      say("Detached. The terminal goes on.", "stop");
      element("again").hidden = false;
      break;
    case 1001:
      attachLater(mine, "The service is restarting.");
      break;
    case 4503:
      attachLater(mine, "The system is not connected.");
      break;
    case 4429:
      attachLater(mine, "Too much is going on on your systems.");
      break;
    case 4513:
      attachLater(mine, "The service is full.");
      break;
    default:
      // A page is not told why, or whether an upgrade was refused.
      checkSession(mine);
  }
}

async function checkSession(mine) {
  let text = "The connection is lost.";
  // First, since the answer may take long.
  say(text, "wait");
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
  say(`${why} Attaching again in ${Math.ceil(wait / 1000)} s.`, "wait");
  added(element("wait"), "span", "").style.animationDuration = `${wait}ms`;
  mine.timer = setTimeout(() => attach(mine), wait);
}

function leave() {
  noteSeen();
  const left = shown;
  shown = null;
  clearTimeout(left?.timer);
  left?.socket?.close();
  left?.term.dispose();
  element("again").hidden = true;
  element("finish").hidden = true;
  box.hidden = true;
}

function signedOut() {
  say("You are not signed in.", "stop");
  element("sign-in").hidden = false;
}

// Says it where somebody has just done something, which may be in a dialog or
// far from the notice. In a new tab, or what they have typed would be lost.
function askToSignIn(place) {
  place.textContent = "This was not done: you are not signed in any more. What you have entered stays here. ";
  const link = added(place, "a", "Sign in in a new tab");
  link.href = element("sign-in").href;
  link.target = "_blank";
  place.append(", then come back and try again.");
}

function hasDraft() {
  return drafts.some((isTyped) => isTyped());
}

// Where a terminal is shown

// The part of the page's address that is a terminal. A tab that is loaded again
// shows it again.
const partOf = (system, id) => `terminal=${encodeURIComponent(system)}/${encodeURIComponent(id)}`;
const isAtTerminal = () => location.hash.startsWith("#terminal=");
// A tab with a terminal has a name of its own, by which a press finds it again.
const TAB = "triple-c ";
// Not in the installed app, and not where a screen shows one thing at a time.
const hasTabs = () => !isInstalled() && !isNarrow.matches;
// The browser does it by itself: in a new tab, a new window, or as a file.
const isForBrowser = ({ button, ctrlKey, metaKey, shiftKey, altKey }) => button === 1 || ctrlKey || metaKey || shiftKey || altKey;

// What lists the terminals of a system again, and those systems of which one was
// opened elsewhere: what is said of them here is old once somebody comes back.
const listsOf = new Map();
const openedElsewhere = new Set();
function listOpenedAgain() {
  for (const id of openedElsewhere) listsOf.get(id)?.();
}

function addTerminalLink(place, system, id, className) {
  const link = added(place, "a", "", `button ${className}`);
  link.href = `/terminal#${partOf(system, id)}`;
  // Or a pointer that slips a little would drag it, and that is no press.
  link.draggable = false;
  return link;
}

// Only in a press itself, or browsers take it for a pop-up. Null if one does all
// the same. The tab with this name is used again if there is one that this page,
// or one that it came from, has opened: browsers find no others.
function openTab(address, name) {
  const tab = window.open(address, name);
  if (!tab || tab.closed) return null;
  tab.focus();
  return tab;
}

// Opens the terminal that somebody has pressed. `system` has at least an ID and a
// name.
function goToTerminal(terminal) {
  const { id, system } = terminal;
  const part = partOf(system.id, id);
  if (hasTabs() && openTab(`/terminal#${part}`, TAB + part)) {
    openedElsewhere.add(system.id);
    return;
  }
  mayLeave(() => {
    if (location.hash !== `#${part}`) history.pushState(null, "", `#${part}`);
    openTerminal(terminal);
  });
}

function sayTerminal({ name, kind, backend, system }) {
  const what = kind ? `${kindName(kind)}${withBackend(backend)} on ` : "On ";
  element("title").textContent = name ?? "Unnamed";
  element("place").textContent = `${what}${system.name}`;
  setTitle(name ?? "Unnamed");
}

// `lookUp` gives what is not known yet, once the system is there.
function openTerminal(terminal, lookUp = null) {
  const { id, system } = terminal;
  leave();
  listing = null;
  drafts = [];
  window.name = TAB + partOf(system.id, id);
  sayTerminal(terminal);
  element("list").textContent = "All systems";
  element("new").hidden = true;
  element("finish").hidden = false;
  element("systems").replaceChildren();
  box.hidden = false;
  say("Attaching.", "busy");
  shown = newTerminal(`/api/systems/${encodeURIComponent(system.id)}/terminals/${encodeURIComponent(id)}`);
  shown.system = system;
  shown.lookUp = lookUp;
  showAgents();
  attach(shown);
  shown.term.focus();
}

// `isUnknown` says that nobody knows what became of the request: it may have
// arrived. `isOwn` says that it is the service that answered, and no proxy.
function failure(message, status, isUnknown, isOwn = false) {
  return Object.assign(new Error(message), { status, isUnknown, isOwn });
}

// A page that was open during an update has scripts of before it.
function checkVersion(response) {
  const now = response.headers.get("x-page-version");
  if (now && now !== document.querySelector("meta[name=version]").content) element("old").hidden = false;
}

async function ask(path, options = {}) {
  const signal = AbortSignal.timeout(options.method ? LONGEST_CHANGE : LONGEST_LOOK);
  const response = await fetch(path, { cache: "no-store", signal, ...options }).catch(() => {
    throw failure("the service cannot be reached", 0, true);
  });
  checkVersion(response);
  if (response.status === 401) {
    signedOut();
    return null;
  }
  // Signed in again, in another tab.
  if (!shown && !element("sign-in").hidden) {
    element("sign-in").hidden = true;
    say("");
  }
  const text = await response.text().catch(() => {
    throw failure("its answer did not arrive", response.status, true);
  });
  // Changes that go on after the answer, or have nothing to say.
  if (text === "" && (response.status === 202 || response.status === 204)) return {};
  let answer = null;
  try {
    answer = JSON.parse(text);
  } catch {
    // A proxy in between answers with something else.
  }
  if (!response.ok || answer === null) {
    const wait = response.status === 429 && Number(response.headers.get("retry-after"));
    const when = wait ? ` (in ${wait} s)` : "";
    // Those of a proxy, which got no answer itself.
    const isUnknown = [502, 504].includes(response.status) || (response.ok && answer === null);
    const isOwn = typeof answer?.error === "string";
    const message = isOwn ? answer.error : `the service answered ${response.status}`;
    const { code } = answer ?? {};
    throw Object.assign(failure(message + when, response.status, isUnknown, isOwn), { code });
  }
  return answer;
}

function change(method, path, body) {
  if (body === undefined) return ask(path, { method });
  const headers = { "content-type": "application/json" };
  return ask(path, { method, headers, body: JSON.stringify(body) });
}

function added(parent, tag, text, className = "") {
  const child = document.createElement(tag);
  child.textContent = text;
  child.className = className;
  parent.append(child);
  return child;
}

function addedButton(parent, text, className, onClick) {
  const button = added(parent, "button", text, className);
  button.type = "button";
  button.addEventListener("click", onClick);
  return button;
}

function kindName(kind) {
  return KINDS.get(kind) ?? (kind === SET_UP_KIND ? "Set-up" : kind);
}

// The terminals of a system that is connected, and the form for a new one.
// `latest` gives the system as it was seen last. Returns what lists them again.
function addTerminals(place, system, latest) {
  const path = `/api/systems/${encodeURIComponent(system.id)}/terminals`;
  const rows = added(place, "div", "", "rows");
  added(rows, "p", "Loading terminals.", "none");
  const mine = listing;
  let hasForm = false;
  let before = null;
  const load = async () => {
    if (listing !== mine) return;
    try {
      const terminals = await ask(path);
      if (!terminals || listing !== mine) return;
      const now = JSON.stringify(terminals);
      if (now === before) return;
      before = now;
      const focused = rows.contains(document.activeElement) && document.activeElement.href;
      rows.replaceChildren();
      if (terminals.length === 0) added(rows, "p", "No terminals.", "none");
      for (const { id, kind, name, backend, attached } of terminals) {
        const row = addTerminalLink(rows, system.id, id, "terminal-row");
        row.addEventListener("click", (event) => {
          if (isForBrowser(event)) return;
          event.preventDefault();
          goToTerminal({ id, kind, name, backend, system });
        });
        added(row, "span", name ?? "Unnamed", "name");
        // The spaces are for those who hear it.
        row.append(" ");
        added(row, "span", kindName(kind), "kind");
        if (backend) added(row, "span", withBackend(backend), "with");
        row.append(" ");
        if (attached) added(row, "span", "Attached", "attached");
      }
      if (focused) [...rows.children].find(({ href }) => href === focused)?.focus();
      if (!hasForm) addCreation(place, path, system, load, latest);
      hasForm = true;
    } catch (error) {
      if (listing !== mine) return;
      before = null;
      rows.replaceChildren();
      added(rows, "p", `The terminals cannot be listed: ${error.message}.`, "problem");
    }
  };
  listsOf.set(system.id, load);
  load();
  return load;
}

function withBackend(name) {
  return name ? ` with ${name}` : "";
}

// A tab for a terminal that is being created: it has to be opened by the press
// that asks for one, before there is an address. Null if there is to be none.
function openEmptyTab(name) {
  const tab = hasTabs() ? openTab("", "") : null;
  if (!tab) return null;
  const { document: page } = tab;
  page.documentElement.lang = "en";
  page.documentElement.style.colorScheme = "light dark";
  page.documentElement.style.fontFamily = "sans-serif";
  page.title = `${name} - Triple-C`;
  added(page.body, "p", `"${name}" is being created.`);
  // Nobody would send it on any more.
  const close = () => tab.close();
  window.addEventListener("pagehide", close);
  const isOver = () => window.removeEventListener("pagehide", close);
  return {
    // Whether it is still there to show it.
    show: (part) => {
      isOver();
      if (tab.closed) return;
      tab.name = TAB + part;
      tab.location.replace(`/terminal#${part}`);
    },
    close: () => {
      isOver();
      close();
    },
  };
}

// A button, and the form it opens.
function addCreation(place, path, system, load, latest) {
  const ofSystem = path.replace(/\/terminals$/, "");
  const form = document.createElement("form");
  const show = (isShown) => {
    form.hidden = !isShown;
    button.hidden = isShown;
    (isShown ? input : button).focus();
  };
  const button = addedButton(place, "New terminal", "", () => {
    without.textContent = "";
    // The last choice was for one terminal only.
    backend.show(latest().backend?.id ?? null);
    mode.reset();
    showForClaude();
    show(true);
    offerBackends();
    mode.load(ofSystem);
  });
  const without = added(place, "p", "", "problem");
  without.role = "alert";
  form.className = "new-terminal";
  form.hidden = true;

  const kinds = added(form, "fieldset", "");
  added(kinds, "legend", "What it runs");
  const choices = added(kinds, "div", "", "kinds");
  for (const [kind, title] of KINDS) {
    const label = added(choices, "label", "");
    const radio = added(label, "input", "");
    radio.type = "radio";
    radio.name = "kind";
    radio.value = kind;
    radio.defaultChecked = kind === "claude";
    label.append(title);
  }
  const backend = addBackendChoice(form);
  // A shell has the system's, for a `claude` that somebody starts in it.
  const isForClaude = () => new FormData(form).get("kind") === "claude";
  const mode = addModeChoice(form);
  const showForClaude = () => {
    backend.cell.hidden = !isForClaude() || !backend.isOffered();
    mode.cell.hidden = !isForClaude();
  };
  kinds.addEventListener("change", showForClaude);
  // Some may have come or gone since the page has asked.
  const offerBackends = async () => {
    if (!(await readBackends().catch(() => null))) return;
    backend.show();
    showForClaude();
  };
  const label = added(form, "label", "", "name");
  added(label, "span", "Name");
  const input = added(label, "input", "");
  input.name = "name";
  input.maxLength = MAX_NAME;
  input.required = true;
  input.autocomplete = "off";
  const problem = added(form, "p", "", "problem");
  problem.role = "alert";
  const actions = added(form, "div", "", "actions");
  const submit = added(actions, "button", "Create terminal", "primary");
  addedButton(actions, "Cancel", "", () => show(false));

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const mine = listing;
    const { kind, name } = Object.fromEntries(new FormData(form));
    const wanted = { kind, name };
    // What is seen there, also if the system has got another one meanwhile.
    if (kind === "claude" && backend.isOffered()) wanted.backend = backend.value() ?? CLAUDE;
    if (kind === "claude" && mode.value()) wanted.permission_mode = mode.value();
    const nameOfBackend = kind === "claude" ? backend.name() : latest().backend?.name;
    problem.textContent = "";
    submit.disabled = true;
    submit.textContent = "Creating";
    let tab = openEmptyTab(name);
    try {
      const created = await change("POST", path, wanted);
      const { git_problem, backend_problem, settings_problem } = created ?? {};
      const isFine = created && !git_problem && !backend_problem && !settings_problem;
      const hasTab = tab !== null;
      if (isFine && tab) {
        tab.show(partOf(system.id, created.id));
        openedElsewhere.add(system.id);
        tab = null;
      }
      // Not if the user has gone somewhere else meanwhile.
      if (listing !== mine) return;
      if (!created) return askToSignIn(problem);
      if (isFine && !hasTab && !hasDraft()) {
        const part = partOf(system.id, created.id);
        history.pushState(null, "", `#${part}`);
        return openTerminal({ id: created.id, kind, name, backend: nameOfBackend, system });
      }
      await load();
      form.reset();
      show(false);
      // In the terminal nobody would read it.
      without.textContent = [
        git_problem && `"${name}" was created, but without your git secrets: ${git_problem}.`,
        backend_problem &&
          `"${name}" was created, but without its backend: ${backend_problem}. If you start claude in it, ${ANY_LOGIN}.`,
        settings_problem && `"${name}" was created, but not all settings are in place: ${settings_problem}.`,
      ]
        .filter(Boolean)
        .join(" ");
    } catch (error) {
      if (error.isUnknown) {
        problem.textContent = `It is not known whether the terminal was created: ${error.message}. Look whether it is in the list.`;
        load();
        return;
      }
      problem.textContent = `The terminal was not created: ${error.message}.`;
      if (error.code === "backend_unavailable") await offerBackends();
      // An admin may allow less than before.
      if ([403, 409].includes(error.status)) await mode.load(ofSystem);
    } finally {
      // There is something to read here.
      tab?.close();
      submit.disabled = false;
      submit.textContent = "Create terminal";
    }
  });
  place.append(form);
}

// Ctrl+C copies what is selected, and otherwise goes to the terminal. Ctrl+V
// pastes. The browser does both, if xterm.js leaves the key alone.
// Ctrl+Shift+Up leaves the terminal, which takes every other key, Tab too.
function isForTerminal(term, event) {
  if (event.key === "ArrowUp" && event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey) {
    if (event.type === "keydown") element("list").focus();
    return false;
  }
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
element("finish").addEventListener("click", () => askForAddress(shown.system));
element("again").addEventListener("click", () => {
  say("Attaching.", "busy");
  attach(shown);
  shown.term.focus();
});
