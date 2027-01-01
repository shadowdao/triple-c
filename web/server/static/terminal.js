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
// Waits before a system whose workspace is still starting is asked again: doubling between
// these, and spread by a quarter.
const FIRST_PAUSE = 2 * 1000;
const LONGEST_PAUSE = 15 * 1000;
// For how long, all in all: as long as the service calls it a start.
const LONGEST_START = 120 * 1000;
// How often it is asked what a terminal is called that is attached already.
const NAME_TRIES = 5;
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
// How long it is said that something was copied.
const SAID_FOR = 5 * 1000;
// How long after a press or a key a program may put something into the clipboard.
const COPIES_FOR = 5 * 1000;
// As xterm.js tells it, which selects with another key there while a program has the mouse.
const SELECTS_WITH = /^Mac/.test(navigator.platform) ? "Option" : "Shift";
const COPIES_WITH = SELECTS_WITH === "Option" ? "Cmd+C" : "Ctrl+C";
// How long a text that the browser did not let this page copy is kept for a key.
const KEPT_FOR = 60 * 1000;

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
// is shown. One whose form is saved by itself has a `send`, which does that now.
let drafts = [];

// `tone` is how it looks: "ok", "busy", "wait" (it goes on by itself) or "stop"
// (it does not). "news" is as "ok", below the bar.
function say(text, tone = "") {
  noteMoves(() => {
    element("status").textContent = text;
    element("notice").dataset.tone = tone;
    element("wait").replaceChildren();
  });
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
// answers of its own as if they were typed. `kind` is what it stands for, if it is another event.
function noteUse(event, kind = event.type) {
  const now = performance.now();
  if (event.isTrusted && shown) globalThis.wakeForTyping?.(shown, kind);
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
  // The service may not have said it for a while.
  if (!isNow || !shown?.works) return;
  if (shown.find) sayLater(shown, 1);
  else globalThis.warnOfUpdate?.(shown);
}
for (const kind of ["focus", "blur"]) window.addEventListener(kind, noteFront);
document.addEventListener("visibilitychange", noteFront);
// Somebody can stay in a terminal for days. It is asked at most once an hour.
setInterval(() => {
  if (shown?.works && !document.hidden) globalThis.warnOfUpdate?.(shown);
}, 600_000);

// Each opened terminal has its own: what waits to be drawn, the modes and the
// answers of one can then not get into another.
function newTerminal(path) {
  const term = new Terminal({
    scrollback: 10000,
    macOptionClickForcesSelection: true,
    theme: THEME,
    fontFamily: FONT,
    fontSize: isNarrow.matches ? 12 : 14,
  });
  const fit = new FitAddon.FitAddon();
  const mine = { path, term, fit, tries: 0, failures: 0, works: false, isHalf: false };
  term.loadAddon(fit);
  term.open(box);
  term.attachCustomKeyEventHandler((event) => isForTerminal(mine, event));
  term.onData((text) => sendTyped(mine, encoder.encode(text)));
  term.onBinary((text) => sendTyped(mine, Uint8Array.from(text, (c) => c.charCodeAt(0))));
  term.onResize(() => sendSize(mine));
  listenForPages(mine);
  listenForCopies(mine);
  return mine;
}

// A program that takes the mouse, as Claude Code does, selects by itself and sends what it
// copied with this sequence, twice through tmux. But any text that is printed can hold it: so
// it is taken only shortly after a press or a key on this page, and said each time. The browser
// counts a press from its beginning, and one can drag for longer.
let lastPress = -Infinity;
for (const kind of ["pointerdown", "pointerup", "keydown"]) {
  window.addEventListener(kind, () => (lastPress = performance.now()), { capture: true, passive: true });
}

function listenForCopies(mine) {
  mine.term.parser.registerOscHandler(52, (data) => {
    const text = readCopy(data);
    if (text && shown === mine && performance.now() - lastPress < COPIES_FOR) copy(mine, text);
    return true;
  });
}

// Null if it asks for what is in the clipboard, which nobody is told, or is for another one.
function readCopy(data) {
  const [, where, sent] = data.match(/^([^;]*);(.*)$/s) ?? [];
  if (!sent || (where && !where.includes("c"))) return null;
  try {
    const text = new TextDecoder().decode(Uint8Array.from(atob(sent), (c) => c.charCodeAt(0)));
    // What it is pasted into could take the first for keys. The others only turn a text round, so
    // that it is read as another one.
    return text.replace(/(?![\t\n\r])\p{Cc}|\p{Bidi_Control}/gu, "");
  } catch {
    return null;
  }
}

async function copy(mine, text, isKey = false) {
  const count = [...text].length;
  mine.toCopy = null;
  try {
    await navigator.clipboard.writeText(text);
    sayBriefly(mine, `Copied ${count} ${count === 1 ? "character" : "characters"}.`, "news");
  } catch {
    if (isKey) {
      return sayBriefly(mine, `This browser does not let the page copy. Hold ${SELECTS_WITH} while you drag, then press ${COPIES_WITH}.`, "wait");
    }
    // Some let a page do it only while a key is pressed, or just after a press began.
    mine.toCopy = { text, until: performance.now() + KEPT_FOR };
    sayBriefly(mine, "The browser did not let this page copy. Press Ctrl+Shift+C to copy it.", "wait");
  }
}

// In place of "Attached.", and only while that is so.
function sayBriefly(mine, text, tone) {
  if (shown !== mine || !mine.works) return;
  say(text, tone);
  clearTimeout(mine.brief);
  mine.brief = setTimeout(() => {
    if (shown === mine && mine.works && element("status").textContent === text) say("Attached.", "ok");
  }, SAID_FOR);
}

function attach(mine) {
  element("again").hidden = true;
  // Once everything of the last connection is drawn: xterm.js may answer it,
  // and that must not get into the new one.
  mine.term.write("", () => shown === mine && connect(mine));
}

// tmux drops what a program prints as ESC ] and the like. The characters U+0080 to U+009F
// it passes on as text, also from a file, and xterm.js takes them for the same sequences. A
// text could then ask for a page, switch modes, or have xterm.js answer as if somebody had
// typed. The second byte of each becomes a NUL, which xterm.js leaves out together with the
// first. So nothing has to wait for the next piece, and as many bytes are confirmed as came.
function dropControls(mine, output) {
  output.forEach((byte, at) => {
    if (mine.isHalf && byte >= 0x80 && byte < 0xa0) output[at] = 0;
    mine.isHalf = byte === 0xc2;
  });
  return output;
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
      if (mine.find) sayLater(mine);
    }
    draw(dropControls(mine, new Uint8Array(data)));
  };
  socket.onclose = ({ code }) => {
    if (shown !== mine) return;
    if (mine.works && performance.now() - began >= SETTLED) mine.tries = 0;
    mine.works = false;
    afterClose(mine, code);
  };
}

// Tries that a few times only: asking counts as use of the session.
async function sayLater(mine, most = NAME_TRIES) {
  const { find } = mine;
  mine.find = null;
  for (let tries = 0; tries < most; tries += 1) {
    const found = await find().catch(() => null);
    if (shown !== mine) return;
    if (found?.kind) {
      mine.system = found.system;
      mine.kind = found.kind;
      mine.backend = found.backend;
      sayTerminal(found);
      globalThis.warnOfUpdate?.(mine);
      return startWriting(mine, found.kind);
    }
    await new Promise((resolve) => setTimeout(resolve, FIRST_WAIT * 2 ** tries));
    if (shown !== mine || !isOpen(mine.socket)) break;
  }
  // Once it is attached again, or somebody comes to the tab.
  mine.find = find;
}

// Somebody may have signed in again in another tab.
async function comeBack() {
  const [mine, was] = [shown, listing];
  const signal = AbortSignal.timeout(LONGEST_CHECK);
  const response = await fetch("/api/me", { cache: "no-store", signal, headers: asMyself() }).catch(() => null);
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
    case 4423:
      attachLater(mine, "Updates are installed in this system, and nobody gets in before that is done.");
      break;
    case 4425:
      attachLater(mine, "The workspace of the system is still starting.");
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
  const before = arrivals;
  try {
    const signal = AbortSignal.timeout(LONGEST_CHECK);
    const response = await fetch("/api/me", { cache: "no-store", signal, headers: asMyself() });
    if (shown !== mine) return;
    if (response.status === 401) {
      const isAnother = await saysAnother(response);
      return shown === mine ? signedOut(before, isAnother) : undefined;
    }
    if (response.ok) mine.failures += 1;
    // Nobody has said yet that there is such a terminal, and a page is not told why it
    // cannot attach.
    if (response.ok && mine.find && mine.failures % 3 === 2 && (await isNowhere(mine))) {
      if (shown !== mine) return;
      begin("Terminal");
      return say(TERMINAL_IS_OVER, "stop");
    }
    if (shown !== mine) return;
  } catch {
    if (shown !== mine) return;
    text = "The service cannot be reached.";
  }
  if (mine.failures >= MANY_FAILURES) {
    text += " You can be attached to at most 20 terminals; close some if you have more open.";
  }
  attachLater(mine, text);
}

const TERMINAL_IS_OVER = "This terminal is not there any more: it has ended.";

// Whether the service says that there is no such terminal, or no such system of theirs.
async function isNowhere({ find }) {
  try {
    await find();
    return false;
  } catch (error) {
    return isGone(error);
  }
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
  stopWriting();
  dropPages();
  const left = shown;
  shown = null;
  clearTimeout(left?.timer);
  left?.socket?.close();
  left?.term.dispose();
  element("again").hidden = true;
  element("soon").hidden = true;
  element("finish").hidden = true;
  element("files").hidden = true;
  globalThis.dropBeside?.();
  box.hidden = true;
}

// How often somebody came to this window.
let arrivals = 0;
window.addEventListener("focus", () => (arrivals += 1));

const ANOTHER =
  "Somebody else is signed in now, in another tab. This page is still of the account from before, and nothing of it goes to the other.";

// The same where somebody has just done something.
let isAnotherHere = false;
const whyNobody = () => (isAnotherHere ? "somebody else is signed in now" : "you are not signed in any more");

// `before` is what `arrivals` was when this was asked. Whoever came since may have signed in
// in another window meanwhile, and does not come again: what looks then has to look now.
function signedOut(before = arrivals, isAnother = false) {
  isAnotherHere = isAnother;
  say(isAnother ? ANOTHER : "You are not signed in.", "stop");
  element("sign-in").hidden = false;
  if (arrivals !== before) window.dispatchEvent(new Event("cameback"));
}

// Says it where somebody has just done something, which may be in a dialog or
// far from the notice. In a new tab, or what they have typed would be lost.
function askToSignIn(place, what = `This was not done: ${whyNobody()}. What you have entered stays here.`) {
  place.textContent = `${what} `;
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

const inTab = () => (hasTabs() ? "Opens in a tab of its own" : null);
isNarrow.addEventListener("change", () => {
  for (const link of document.querySelectorAll(ROWS)) link.ariaDescription = inTab();
});

function addTerminalLink(place, system, id, className) {
  const link = added(place, "a", "", `button ${className}`);
  link.href = `/terminal#${partOf(system, id)}`;
  // Or a pointer that slips a little would drag it, and that is no press.
  link.draggable = false;
  link.ariaDescription = inTab();
  return link;
}

// Presses on rows that can move

const ROWS = ".agent-row, .terminal-row";
// What can be pressed in such a list: a row, or the button beside it.
const PRESSED = `${ROWS}, .end-terminal`;
const LISTS = ".agent-rows, .rows";
// How long after rows have moved a press does not count: it was meant for what
// was there.
const MOVED = 500;
// After this long a press that nobody has heard the end of is over.
const LONGEST_PRESS = 10 * 1000;
// How far, in px, a pointer may slip between pressing and letting go.
const SLIP = 10;
// When rows of a list last got another place, for whatever reason.
const movedAt = new WeakMap();

// Does `draw`, which may move rows wherever they are on the page: also if only
// something above them gets higher.
function noteMoves(draw) {
  const placesOf = () => {
    const seen = [...document.querySelectorAll(ROWS)].filter((row) => row.offsetParent !== null);
    return new Map(seen.map((row) => [row, { list: row.closest(LISTS), top: row.getBoundingClientRect().top }]));
  };
  const before = placesOf();
  draw();
  if (before.size === 0) return;
  for (const [row, { list, top }] of placesOf()) {
    const was = before.get(row);
    // A new one can be where another was, which is gone.
    const isMoved = was ? was.top !== top : [...before.values()].some((one) => one.list === list && one.top === top);
    if (isMoved) movedAt.set(list, performance.now());
  }
}

// Makes presses on the rows of `list`, and on the buttons beside them, count for what
// was under them when they began, or not at all. Each has an `open`. Returns whether
// something in that item of the list is being pressed.
function addPresses(list) {
  let pressed = null;
  const rowOf = (target) => target.closest(PRESSED);
  // It lets go elsewhere. A finger leaves the list before each click.
  list.addEventListener("pointercancel", () => (pressed = null));
  list.addEventListener("pointerleave", ({ pointerType }) => {
    if (pointerType === "mouse") pressed = null;
  });
  // Rows can move between the press and the click, which then belongs to another
  // row, or to the list if there are two. What was pressed is what is opened.
  list.addEventListener("pointerdown", ({ target, clientX, clientY }) => {
    const row = rowOf(target);
    pressed = row && { row, clientX, clientY, at: performance.now() };
  });
  const meantBy = ({ target, type, detail, clientX, clientY }) => {
    const there = rowOf(target);
    const press = pressed;
    pressed = null;
    // A key, for the row that has the focus wherever it is.
    if (type === "click" && detail === 0) return there;
    // One without a press comes from a program that helps somebody to click.
    const { row, at } = press ?? { row: there, at: performance.now() };
    if (!row) return null;
    // Whoever goes elsewhere before letting go has thought better of it.
    const isElsewhere = press && Math.hypot(clientX - press.clientX, clientY - press.clientY) > SLIP;
    if (isElsewhere && there !== row) return null;
    // What moved after the press was no reason for it.
    const moved = movedAt.get(list) ?? -Infinity;
    if (at >= moved && at - moved < MOVED && isTooSoon(there ?? list, performance.now())) return null;
    return row;
  };
  list.addEventListener("click", (event) => {
    const row = meantBy(event);
    // It does nothing of its own with a button.
    const isLeftToIt = isForBrowser(event) && row?.matches(ROWS);
    // It would open the link that is there now, which has to be the one.
    if (isLeftToIt && row === rowOf(event.target)) return;
    event.preventDefault();
    if (row && !isLeftToIt) row.open();
  });
  // The middle button. For the right one there is a menu, and no press.
  list.addEventListener("auxclick", (event) => {
    if (event.button !== 1) return (pressed = null);
    const row = meantBy(event);
    if (!row || row !== rowOf(event.target)) event.preventDefault();
  });
  return (item) => Boolean(pressed && item?.contains(pressed.row)) && performance.now() - pressed.at < LONGEST_PRESS;
}

// Ending a terminal from a list

const pathOfTerminal = (system, id) => `/api/systems/${encodeURIComponent(system)}/terminals/${encodeURIComponent(id)}`;
// The paths of those that are known here to be over. No other ever gets the same one, and
// an answer that is still on its way may be of before.
const endedHere = new Set();
// What takes a terminal out of the list of its system, by the ID of that.
const dropsOf = new Map();

// The button beside a link to a terminal, in an item of a list that has `addPresses`. What
// `about` gives when it is pressed is what is ended, whatever the list shows after that.
function addEnd(item, about) {
  const end = added(item, "button", "End", "end-terminal");
  end.type = "button";
  end.open = () => {
    // Not every browser does that at a press, and the question gives it back.
    end.focus({ preventScroll: true });
    askToEnd(item, about());
  };
  return end;
}

const nameEnd = (end, name, system) => (end.ariaLabel = `End ${name ?? "Unnamed"} on ${system}`);

function askToEnd(item, { id, name, kind, system }) {
  const path = pathOfTerminal(system.id, id);
  const isWorking = agents?.agents.some((agent) => keyOfAgent(agent) === path && agent.state === "working");
  const texts = ["What runs in it ends, and what it shows is gone. All files are kept."];
  if (isWorking) texts.unshift("Claude is working in it at the moment.");
  if (kind === "claude") {
    texts.push("What you have asked Claude in it is kept too: with “Continue a conversation”, beside “New terminal”, you can go on with it later.");
  }
  if (kind === SET_UP_KIND) {
    texts.push("If the system is still being set up, that stops halfway. “Run set-up again” in the settings of the system does it once more.");
  }
  let beside = null;
  confirmFirst({
    title: `End ${name ?? "Unnamed"} on ${system.name}?`,
    texts,
    action: "End it",
    doing: "Ending",
    isDanger: true,
    next: () => beside,
    run: async () => {
      if (!(await endTerminal(system.id, path))) return null;
      beside = itemAfter(item);
      endedHere.add(path);
      dropsOf.get(system.id)?.(id);
      agents = withoutEnded(agents);
      showAgents();
      return {};
    },
  });
}

// Null if nobody is signed in. One that is over already is what was asked for.
async function endTerminal(system, path) {
  try {
    return await change("DELETE", path);
  } catch (error) {
    if (isGone(error)) return {};
    // The service also says so of a system that took too long, or went away meanwhile.
    error.isUnknown ||= error.status >= 500;
    if (error.isUnknown) {
      // What is shown now is to say it. A look that is under way may be of before.
      listsOf.get(system)?.();
      Promise.resolve(agentLook).then(askForAgents);
    }
    throw error;
  }
}

// Where somebody goes on once this item is gone: at the next one, or the one before.
function itemAfter({ nextElementSibling, previousElementSibling }) {
  const item = [nextElementSibling, previousElementSibling].find((one) => one?.matches(".with-end"));
  return item?.querySelector(".end-terminal:not([hidden])") ?? item?.querySelector("a");
}

// Only in a press itself, or browsers take it for a pop-up. Null if one does all
// the same. The tab with this name is used again if there is one that this page,
// or one that it came from, has opened: browsers find no others, nor any once this tab
// was at a provider's page to sign in.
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
  leadToFiles(element("files"), system);
  // Or what `files.js` says there would be gone.
  if (element("files-beside").hidden) element("files-beside").ariaLabel = `Files of ${system.name}`;
}

// `find` gives what is not known yet, once the system is there.
function openTerminal(terminal, find = null) {
  const { id, system } = terminal;
  leave();
  listing = null;
  drafts = [];
  window.name = TAB + partOf(system.id, id);
  sayTerminal(terminal);
  element("list").textContent = "All systems";
  element("new").hidden = true;
  element("finish").hidden = false;
  element("files").hidden = element("files-beside").hidden = false;
  element("systems").replaceChildren();
  box.hidden = false;
  say("Attaching.", "busy");
  shown = newTerminal(`/api/systems/${encodeURIComponent(system.id)}/terminals/${encodeURIComponent(id)}`);
  shown.system = system;
  shown.kind = terminal.kind;
  shown.backend = terminal.backend;
  shown.find = find;
  startWriting(shown, terminal.kind);
  globalThis.noteMissing?.(shown);
  showAgents();
  attach(shown);
  globalThis.warnOfUpdate?.(shown);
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

// Whose this page is, by the first answer that says so. All tabs have the same session, and in
// another one somebody else can sign in. So each question says whom it is for: the service
// neither does nor shows anything of it for another.
let pageOf = null;
const asMyself = () => (pageOf ? { "x-account": pageOf } : {});
function isForAnother(response) {
  const whose = response.headers.get("x-account");
  pageOf ??= whose;
  return whose !== null && whose !== pageOf;
}

// Of a refusal: whether that is why.
const saysAnother = async (response) => (await response.json().catch(() => null))?.code === "other_account";

async function ask(path, options = {}) {
  const signal = AbortSignal.timeout(options.method ? LONGEST_CHANGE : LONGEST_LOOK);
  const before = arrivals;
  const headers = { ...options.headers, ...asMyself() };
  const response = await fetch(path, { cache: "no-store", signal, ...options, headers }).catch(() => {
    throw failure("the service cannot be reached", 0, true);
  });
  checkVersion(response);
  if (isForAnother(response) || response.status === 401) {
    signedOut(before, response.status !== 401 || (await saysAnother(response)));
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
    // `needed` and `free` in bytes, if a disk has too little room. `largest`: what in a folder has the
    // most, if there is too much in it.
    const { code, needed, free, largest, largest_can_come_alone } = answer ?? {};
    throw Object.assign(failure(message + when, response.status, isUnknown, isOwn), { code, wait, needed, free, largest, largest_can_come_alone });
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

// Whether something is only not known because the system has just been started. The service
// says so for two minutes at most, and only until something answers there.
const isStarting = ({ code }) => code === "starting";
// What may be over in a moment. The service says "absent" of a workspace that has had its
// time to start.
const isPassing = ({ code, status, isUnknown }) => code !== "absent" && (isUnknown || status === 429 || status >= 500);

// Has `askAgain` ask a system again that is still starting, as long as it `isWanted`. While
// nobody sees the page, or is signed in, nothing is asked, and no time passes.
function addPatience(askAgain, isWanted) {
  let tries = 0;
  let waited = 0;
  let askedAt = null;
  let timer = 0;
  const stop = () => {
    tries = waited = 0;
    askedAt = null;
    clearTimeout(timer);
    document.removeEventListener("visibilitychange", goOn);
  };
  const wait = () => {
    const pause = Math.min(LONGEST_PAUSE, FIRST_PAUSE * 2 ** tries) * (0.75 + Math.random() / 2);
    tries += 1;
    waited += pause;
    clearTimeout(timer);
    timer = setTimeout(goOn, pause);
  };
  const goOn = () => {
    document.removeEventListener("visibilitychange", goOn);
    if (!isWanted()) return stop();
    if (document.hidden) return document.addEventListener("visibilitychange", goOn);
    if (isSignedOut()) return (timer = setTimeout(goOn, LONGEST_PAUSE));
    askedAt = performance.now();
    askAgain();
  };
  // Whether it goes on after this failure: only a start begins it, and nothing that passes
  // ends it before its time.
  const goesOn = (failure) => {
    if (askedAt !== null) waited += performance.now() - askedAt;
    askedAt = null;
    const isWorthIt = isStarting(failure) || (tries > 0 && isPassing(failure));
    if (isWorthIt && waited < LONGEST_START) wait();
    else stop();
    return tries > 0;
  };
  return { wait, stop, goesOn, isWaiting: () => tries > 0 };
}

// The terminals of a system that is connected, and the form for a new one.
// `latest` gives the system as it was seen last, and `first` is what they were asked for
// with already. Returns what lists them again.
function addTerminals(place, system, latest, first = null) {
  const path = `/api/systems/${encodeURIComponent(system.id)}/terminals`;
  const list = added(place, "div", "", "rows");
  const problem = addProblem(list);
  const again = addedButton(list, "Try again", "", () =>
    once(again, "Trying again", problem, "The terminals cannot be listed", load),
  );
  again.hidden = true;
  const note = added(list, "p", "Loading terminals.", "none");
  note.role = "status";
  const isPressed = addPresses(list);
  const mine = listing;
  let hasForm = false;
  // The rows stay the same ones, or a press on one could get lost, or be for
  // another that is in its place by then.
  const rows = new Map();
  const addRow = ({ id, kind }) => {
    const item = added(list, "div", "", "with-end");
    const row = addTerminalLink(item, system.id, id, "terminal-row");
    const name = added(row, "span", "", "name");
    // The spaces are for those who hear it.
    row.append(" ");
    added(row, "span", kindName(kind), "kind");
    const backend = document.createElement("span");
    backend.className = "with";
    row.append(" ");
    const attached = added(row, "span", "", "attached");
    let latest = null;
    const end = addEnd(item, () => ({ ...latest, system }));
    item.show = (now) => {
      latest = now;
      row.open = () => goToTerminal({ ...now, system });
      nameEnd(end, now.name, system.name);
      setText(name, now.name ?? "Unnamed");
      setText(backend, withBackend(now.backend));
      if (!now.backend) backend.remove();
      else if (!backend.parentNode) attached.before(backend, " ");
      setText(attached, now.attached ? "Attached" : "");
    };
    return item;
  };
  const sayHowMany = () => {
    setText(note, rows.size === 0 ? "No terminals." : "");
    note.hidden = rows.size > 0;
  };
  const show = (all) => {
    const terminals = all.filter(({ id }) => !endedHere.has(pathOfTerminal(system.id, id)));
    const had = document.activeElement;
    const ids = new Set(terminals.map(({ id }) => id));
    for (const [id, row] of rows) {
      if (ids.has(id) || isPressed(row)) continue;
      if (row.contains(had)) element("title").focus();
      row.remove();
      rows.delete(id);
    }
    const wanted = terminals.map((terminal) => {
      const row = rows.get(terminal.id) ?? addRow(terminal);
      rows.set(terminal.id, row);
      row.show(terminal);
      return row;
    });
    // One that is pressed stays where it is, and the others go around it: a
    // browser forgets a press on what is moved.
    const fixed = wanted.findIndex(isPressed);
    let next = wanted[fixed];
    for (const row of wanted.slice(0, Math.max(fixed, 0)).reverse()) {
      if (next.previousElementSibling !== row) next.before(row);
      next = row;
    }
    let last = wanted[fixed] ?? note;
    for (const row of wanted.slice(fixed + 1)) {
      if (last.nextElementSibling !== row) last.after(row);
      last = row;
    }
    sayHowMany();
    // One that is moved loses it.
    if (list.contains(had) && had !== document.activeElement) had.focus({ preventScroll: true });
  };
  // What is wrong, if anything is, with a way to try it again.
  const sayWrong = (text) => {
    setText(problem, text);
    const hadFocus = again === document.activeElement;
    again.hidden = text === "";
    if (!hadFocus || !again.hidden) return;
    // The button for a new one is not there while its form is.
    const others = [list.querySelector("a"), ...place.querySelectorAll(":scope > .actions > button, .new-terminal [name=name]"), element("title")];
    others.find((one) => one?.checkVisibility()).focus();
  };
  let asked = 0;
  const look = async () => {
    if (listing !== mine) return;
    asked += 1;
    const turn = asked;
    try {
      const answer = first ?? ask(path);
      first = null;
      const terminals = await answer;
      if (listing !== mine || turn !== asked) return;
      if (!terminals) return patience.isWaiting() && patience.wait();
      patience.stop();
      noteMoves(() => show(terminals));
      if (!hasForm) addCreation(place, path, system, load, latest);
      hasForm = true;
      noteMoves(() => sayWrong(""));
    } catch (error) {
      if (listing !== mine || turn !== asked) return;
      const old = rows.size > 0 ? " What you see may be old." : "";
      const isWaiting = patience.goesOn(error);
      noteMoves(() => {
        const waits = `The workspace of this system is still starting. Its terminals are shown here as soon as it answers.${old}`;
        note.hidden = !isWaiting;
        setText(note, isWaiting ? waits : "");
        sayWrong(isWaiting ? "" : `The terminals cannot be listed: ${error.message}.${old}`);
      });
    }
  };
  const patience = addPatience(look, () => listing === mine && list.checkVisibility());
  const load = () => {
    patience.stop();
    return look();
  };
  listsOf.set(system.id, load);
  dropsOf.set(system.id, (id) => {
    if (listing !== mine || !rows.has(id)) return;
    noteMoves(() => {
      rows.get(id).remove();
      rows.delete(id);
      sayHowMany();
    });
  });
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
  // Each text takes the place of the one before, and of its buttons.
  const say = (text) => {
    if (tab.closed || page.body.firstChild.textContent === text) return;
    page.body.replaceChildren();
    added(page.body, "p", text).role = "status";
  };
  return {
    say,
    offer: (text, onClick) => tab.closed || addedButton(page.body, text, "", onClick),
    isClosed: () => tab.closed,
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

// That a terminal has no shared memory is said once in a tab for each system and
// reason: it works all the same. In the tab's own storage it outlasts reloading. It is
// only noted once it is shown.
const memorySaid = (system, why) => `memory-said:${system}:${why}`;
const isNewsOfMemory = (system, why) => !ifItCan(() => sessionStorage.getItem(memorySaid(system, why)));
const noteMemorySaid = (system, why) => ifItCan(() => sessionStorage.setItem(memorySaid(system, why), "yes"));
// What is still to be said where terminals of a system are created, once somebody
// comes back from the one that is shown here.
const toSay = new Map();

// `continueIt`, which makes a terminal in which a conversation goes on, and `stopWaiting`, by the
// ID of the system: for all that shows some.
const continuations = new Map();

// Leads from this dialog to the terminal in which a conversation is open, as a press on its row
// would.
function goToConversation(system, terminal, dialog) {
  const part = partOf(system.id, terminal);
  dialog.close();
  if (hasTabs() && openTab(`/terminal#${part}`, TAB + part)) return openedElsewhere.add(system.id);
  mayLeave(() => go(`#${part}`));
}

// Asks which conversation of this system goes on in a new terminal. `create` makes one for
// the ID and the title of it, says what is wrong in the place it is given, and closes what has asked.
// `stopWaiting` says whether it only waits for a backend that sleeps, and ends that.
function askForConversation(system, create, stopWaiting) {
  const path = `/api/systems/${encodeURIComponent(system.id)}/conversations`;
  const mine = listing;
  const dialog = added(document.body, "dialog", "", "confirm conversations");
  const heading = added(dialog, "h2", `Continue a conversation on ${system.name}`);
  dialog.ariaLabelledByElements = [heading];
  added(dialog, "p", "A new terminal opens, and Claude goes on where the conversation has stopped.");
  const note = added(dialog, "p", "", "none");
  note.role = "status";
  const list = added(dialog, "ul", "", "rows");
  // Safari does not take one without its dots for a list.
  list.role = "list";
  const older = added(dialog, "p", "", "none");
  // These stay in view, however long the list is.
  const actions = added(dialog, "div", "", "actions");
  const problem = addProblem(actions);
  let isBusy = false;
  let shownAt = 0;

  const goOn = async (row, { id, title }) => {
    isBusy = true;
    row.ariaDisabled = "true";
    setText(note, "Creating the terminal.");
    await create(id, title, problem, () => dialog.close(), async ({ status }) => {
      // It is open or gone by now.
      if (status === 409) look();
    });
    isBusy = false;
    row.ariaDisabled = null;
    if (note.textContent === "Creating the terminal.") setText(note, "");
  };
  const addRow = (one) => {
    const { title, folder, folder_is, at, open } = one;
    const item = added(list, "li", "");
    const isElsewhere = open && !open.terminal;
    const row = isElsewhere ? added(item, "div", "", "conversation") : addedButton(item, "", "conversation", () => {
      if (isBusy || isTooSoon(row, shownAt)) return;
      if (open) goToConversation(system, open.terminal, dialog);
      else goOn(row, one);
    });
    added(row, "bdi", title ?? "Without a title", "name");
    // The spaces are for those who hear it.
    row.append(" ");
    const where = added(row, "span", "", "where");
    if (folder) added(where, "bdi", folder);
    where.append(`${folder ? ", " : ""}${ageOf(at)}`);
    const what = open
      ? isElsewhere
        ? "Open in another program of this system. End it there first."
        : "Open in a terminal, which this leads to."
      : { gone: "Its folder is not there, so it goes on in /workspace.", unusable: "Its folder cannot be used here, so it goes on in /workspace." }[folder_is];
    if (!what) return;
    row.append(" ");
    added(row, "span", what, "why");
  };
  const look = async () => {
    const said = problem.textContent;
    again.hidden = true;
    list.replaceChildren();
    setText(older, "");
    setText(note, "Looking for conversations.");
    try {
      const found = await ask(path);
      if (listing !== mine || !dialog.open) return;
      if (!found) {
        setText(note, "");
        again.hidden = false;
        return askToSignIn(problem, `The conversations cannot be listed: ${whyNobody()}.`);
      }
      const { conversations, are_all } = found;
      const none = "There are none yet. What you ask Claude Code in a terminal of this system is kept there, and you can go on with it here later. Those of scheduled tasks are not listed.";
      setText(note, conversations.length === 0 && are_all ? none : "");
      conversations.forEach(addRow);
      setText(older, are_all ? "" : "There are older ones. In a terminal of Claude Code, /resume leads to them.");
      shownAt = performance.now();
      // What was refused is still to be read.
      if (!said) problem.textContent = "";
    } catch (error) {
      if (listing !== mine || !dialog.open) return;
      setText(note, "");
      problem.textContent = `${said ? `${said} ` : ""}The conversations cannot be listed: ${error.message}.`;
      again.hidden = false;
    } finally {
      // The row or the button that had it is gone.
      if (dialog.open && document.activeElement === document.body) close.focus();
    }
  };
  const again = addedButton(actions, "Try again", "", () => {
    problem.textContent = "";
    close.focus();
    look();
  });
  // What is being created cannot be taken back.
  const mayClose = () => !isBusy || stopWaiting();
  const close = addedButton(actions, "Close", "", () => mayClose() && dialog.close());
  dialog.addEventListener("cancel", (event) => mayClose() || event.preventDefault());
  dialog.addEventListener("keydown", (event) => event.key === "Escape" && !mayClose() && event.preventDefault());
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (shown) shown.term.focus();
    // The button that asked may be gone by now.
    else if (document.activeElement === document.body) element("title").focus();
  });
  dialog.showModal();
  close.focus();
  look();
}

// The buttons for a new terminal, and the form that the first one opens.
function addCreation(place, path, system, load, latest) {
  const ofSystem = path.replace(/\/terminals$/, "");
  const form = document.createElement("form");
  const show = (isShown) => {
    form.hidden = !isShown;
    both.hidden = isShown;
    (isShown ? input : button).focus();
  };
  const both = added(place, "div", "", "actions");
  const button = addedButton(both, "New terminal", "", () => {
    without.textContent = "";
    // The last choice was for one terminal only.
    backend.show(latest().backend?.id ?? null);
    mode.reset();
    showForClaude();
    show(true);
    offerBackends();
    mode.load(ofSystem);
  });
  const goOn = addedButton(both, "Continue a conversation", "wraps", () => {
    without.textContent = "";
    askForConversation(system, continueIt, stopWaiting);
  });
  goOn.ariaLabel = `Continue a conversation on ${system.name}`;
  const unsaid = toSay.get(system.id);
  const without = added(place, "p", unsaid?.text ?? "", "problem");
  if (unsaid) noteMemorySaid(system.id, unsaid.why);
  toSay.delete(system.id);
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
  // Ends the waiting for a backend that sleeps. Null once a terminal is being created.
  let waiting = null;
  const stopWaiting = () => {
    waiting?.abort();
    return waiting !== null;
  };
  addedButton(actions, "Cancel", "", () => {
    stopWaiting();
    show(false);
  });

  // Creates a terminal and shows it. `close` closes what has asked for it, and `refused` is
  // told of an error once that is said.
  const create = async (wanted, nameOfBackend, problem, close, refused) => {
    const mine = listing;
    const { kind, name } = wanted;
    problem.textContent = "";
    let tab = openEmptyTab(name);
    const { signal } = (waiting = new AbortController());
    try {
      // It gets what is set when it is made.
      const why = await whyNotAllIsSaved();
      if (listing !== mine) return;
      if (why) {
        problem.textContent = `The terminal was not created: ${why}`;
        return;
      }
      const chosen = wanted.backend ?? latest().backend?.id;
      if (kind === "claude" && !(await wakeFirst(ofSystem, chosen, problem, tab, signal))) return;
      // Also if there was nothing to wake.
      if (signal.aborted) return;
      waiting = null;
      const created = await change("POST", path, wanted);
      const { git_problem, ssh_key_problem, backend_problem, settings_problem, memory_problem } = created ?? {};
      const isFine = created && !git_problem && !ssh_key_problem && !backend_problem && !settings_problem;
      const hasTab = tab !== null;
      if (isFine && tab) {
        tab.show(partOf(system.id, created.id));
        openedElsewhere.add(system.id);
        tab = null;
      }
      // Not if the user has gone somewhere else meanwhile.
      if (listing !== mine) return;
      if (!created) return askToSignIn(problem);
      const isNews = memory_problem && isNewsOfMemory(system.id, memory_problem);
      const forgets = isNews ? `"${name}" was created, but without the shared memory: ${memory_problem}.` : "";
      if (isFine && !hasTab && !hasDraft()) {
        const part = partOf(system.id, created.id);
        if (forgets) toSay.set(system.id, { text: forgets, why: memory_problem });
        close();
        history.pushState(null, "", `#${part}`);
        return openTerminal({ id: created.id, kind, name, backend: nameOfBackend, system });
      }
      await load();
      close();
      if (isNews) noteMemorySaid(system.id, memory_problem);
      // In the terminal nobody would read it.
      without.textContent = [
        git_problem && `"${name}" was created, but without your git secrets: ${git_problem}.`,
        ssh_key_problem && `"${name}" was created, but without your SSH keys: ${ssh_key_problem}.`,
        backend_problem &&
          `"${name}" was created, but without its backend: ${backend_problem}. If you start claude in it, ${ANY_LOGIN}.`,
        settings_problem && `"${name}" was created, but not all settings are in place: ${settings_problem}.`,
        forgets,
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
      await refused(error);
    } finally {
      // There is something to read here.
      tab?.close();
    }
  };
  // Goes on with a conversation. What the system has is taken for all that is not said.
  const continueIt = (conversation, title, ...rest) => {
    // A name for it, which can be shorter. By characters, or half of one would be left.
    const name = [...(title ?? "Conversation")].slice(0, MAX_NAME).join("");
    return create({ kind: "claude", name, conversation }, latest().backend?.name, ...rest);
  };
  continuations.set(system.id, { continueIt, stopWaiting });
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const { kind, name } = Object.fromEntries(new FormData(form));
    const wanted = { kind, name };
    // What is seen there, also if the system has got another one meanwhile.
    if (kind === "claude" && backend.isOffered()) wanted.backend = backend.value() ?? CLAUDE;
    if (kind === "claude" && mode.value()) wanted.permission_mode = mode.value();
    const nameOfBackend = kind === "claude" ? backend.name() : latest().backend?.name;
    submit.disabled = true;
    submit.textContent = "Creating";
    const close = () => {
      form.reset();
      show(false);
    };
    await create(wanted, nameOfBackend, problem, close, async ({ code, status }) => {
      if (code === "backend_unavailable") await offerBackends();
      // An admin may allow less than before.
      if ([403, 409].includes(status)) await mode.load(ofSystem);
    });
    submit.disabled = false;
    submit.textContent = "Create terminal";
  });
  place.append(form);
}

// In a Cyrillic or Greek layout it is the key that has the C on it.
function isC({ key, code }) {
  return key.toLowerCase() === "c" || (code === "KeyC" && !/^[a-z]$/i.test(key));
}

// Ctrl+C copies what is selected, and otherwise goes to the terminal. Ctrl+Shift+C only copies. Ctrl+V
// pastes. The browser does both, if xterm.js leaves the key alone.
// Ctrl+Shift+Up leaves the terminal, which takes every other key, Tab too. Only while
// there is a box below it, Ctrl+Shift+Down goes there.
function isForTerminal({ term, kind }, event) {
  const { key, ctrlKey, shiftKey, altKey, metaKey } = event;
  // xterm.js sends the same for Shift+Enter as for Enter. Claude takes this one, that of
  // Alt+Enter, as a new line. A shell would run the line, whatever is sent.
  if (kind === "claude" && key === "Enter" && shiftKey && !ctrlKey && !altKey && !metaKey && !event.isComposing) {
    if (event.type === "keydown") {
      // Or the browser goes on with a "keypress", which xterm.js takes as Enter.
      event.preventDefault();
      term.input("\x1b\r");
    }
    return false;
  }
  if (event.key === "ArrowUp" && event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey) {
    if (event.type === "keydown") element("list").focus();
    return false;
  }
  if (event.key === "ArrowDown" && event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey) {
    if (event.type === "keydown") return !goToWriting();
    return element("writing").hidden;
  }
  if (dictating && isDictationKey(event)) {
    if (event.type === "keydown" && !event.repeat) {
      event.preventDefault();
      dictateFromTerminal();
    }
    return false;
  }
  // As in other terminals. The browser would open its tools for developers.
  if (isC(event) && ctrlKey && shiftKey && !altKey && !metaKey) {
    event.preventDefault();
    if (event.type !== "keydown" || event.repeat) return false;
    if (term.hasSelection()) copy(shown, term.getSelection(), true);
    else if (performance.now() < shown.toCopy?.until) copy(shown, shown.toCopy.text, true);
    else sayBriefly(shown, `Nothing is selected here. If a program uses the mouse, hold ${SELECTS_WITH} while you drag.`, "wait");
    return false;
  }
  const isControl = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
  if (event.type !== "keydown" || !isControl) return true;
  if (isC(event) && term.hasSelection()) {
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
element("soon-seen")?.addEventListener("click", () => {
  element("soon").hidden = true;
  shown?.term.focus();
});
element("again").addEventListener("click", () => {
  say("Attaching.", "busy");
  attach(shown);
  shown.term.focus();
});
