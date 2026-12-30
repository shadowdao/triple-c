"use strict";

// What a terminal needs where there is no wheel and no whole keyboard: a finger that scrolls,
// a row of keys, and enough lines while the keyboard of the device lies over the page.

const hasFinger = matchMedia("(pointer: coarse)");
const wantsCalm = matchMedia("(prefers-reduced-motion: reduce)");

// Scrolling with one finger

// What the end of a swipe counts for its speed, in ms.
const LAST_OF_SWIPE = 100;
// In px per ms: slower ends at once, and faster runs on no faster.
const LEAST_SPEED = 0.3;
const MOST_SPEED = 3;
// After so many ms it runs on at about a third of the speed.
const RUNS_ON = 325;
// Those in which a program does not hear of the wheel.
const NO_WHEEL = ["none", "x10"];

let swipe = null;
let running = 0;
let isPen = false;

// As the wheel does it there: by lines through what has scrolled away, or a turn for each line for
// the program that has the mouse. `y` is where that program is told that it was.
function scrollTerminal({ term }, lines, { x, y }) {
  const isPlain = term.buffer.active.type === "normal" && NO_WHEEL.includes(term.modes.mouseTrackingMode);
  if (isPlain) return term.scrollLines(lines);
  const turn = { deltaMode: WheelEvent.DOM_DELTA_LINE, deltaY: Math.sign(lines), clientX: x, clientY: y, cancelable: true };
  for (let at = 0; at < Math.abs(lines); at += 1) term.element.dispatchEvent(new WheelEvent("wheel", turn));
}

// The finger is at `y` now. What is less than a line is kept for the next time.
function followFinger(one, y) {
  const line = one.mine.term.element.querySelector(".xterm-screen").clientHeight / one.mine.term.rows;
  const lines = Math.trunc((one.at - y) / line);
  if (!lines) return;
  one.at -= lines * line;
  scrollTerminal(one.mine, lines, one.from);
}

function stopRunning() {
  const wasRunning = running !== 0;
  cancelAnimationFrame(running);
  running = 0;
  return wasRunning;
}

function runOn(one) {
  const now = performance.now();
  const last = one.trail.filter(({ time }) => now - time < LAST_OF_SWIPE);
  if (last.length < 2 || wantsCalm.matches) return;
  let { y } = last.at(-1);
  let speed = (y - last[0].y) / (now - last[0].time);
  speed = Math.sign(speed) * Math.min(Math.abs(speed), MOST_SPEED);
  let before = now;
  const step = (time) => {
    running = 0;
    if (shown !== one.mine || Math.abs(speed) < LEAST_SPEED / 5) return;
    const passed = Math.max(0, time - before);
    before = time;
    y += speed * passed;
    speed *= Math.exp(-passed / RUNS_ON);
    followFinger(one, y);
    running = requestAnimationFrame(step);
  };
  if (Math.abs(speed) >= LEAST_SPEED) running = requestAnimationFrame(step);
}

box.addEventListener("pointerdown", ({ pointerType }) => (isPen = pointerType === "pen"), { capture: true, passive: true });
box.addEventListener(
  "touchstart",
  ({ touches, target }) => {
    const wasRunning = stopRunning();
    swipe = null;
    // Two are for the browser, which makes the page larger with them. The bar at the side moves
    // by itself, the other way round.
    if (touches.length !== 1 || isPen || !shown || target.closest(".scrollbar")) return;
    const [{ clientX: x, clientY: y }] = touches;
    swipe = { mine: shown, from: { x, y }, at: y, trail: [], hasMoved: false, wasRunning };
  },
  { capture: true, passive: true },
);
box.addEventListener(
  "touchmove",
  (event) => {
    if (event.touches.length !== 1 || shown !== swipe?.mine) return (swipe = null);
    const [{ clientX: x, clientY: y }] = event.touches;
    if (!swipe.hasMoved) {
      if (Math.hypot(x - swipe.from.x, y - swipe.from.y) < SLIP) return;
      swipe.hasMoved = true;
      swipe.at = y;
    }
    // Or the browser would move the page, or load it again.
    if (event.cancelable) event.preventDefault();
    swipe.trail.push({ time: performance.now(), y });
    followFinger(swipe, y);
  },
  { capture: true, passive: false },
);
box.addEventListener(
  "touchend",
  (event) => {
    const one = swipe;
    swipe = null;
    if (!one || (!one.hasMoved && !one.wasRunning)) return;
    // It is no click, nor is one that only holds what runs on.
    if (event.cancelable) event.preventDefault();
    if (one.hasMoved && shown === one.mine) runOn(one);
  },
  { capture: true, passive: false },
);
box.addEventListener("touchcancel", () => (swipe = null), { capture: true, passive: true });

// The row of keys

// How long a key is held until it repeats, and how often it does then, in ms.
const HELD = 400;
const REPEATS = 80;
const ARROWS = { up: "A", down: "B", right: "C", left: "D" };
const SENDS = {
  enter: "\r",
  escape: "\x1b",
  tab: "\t",
  "back-tab": "\x1b[Z",
  interrupt: "\x03",
  "page-up": "\x1b[5~",
  "page-down": "\x1b[6~",
};

// The word that somebody writes with the keyboard of the device, as long as that may change it. The
// program does not have it yet.
let word = "";
for (const kind of ["compositionstart", "compositionupdate", "compositionend"]) {
  box.addEventListener(kind, ({ type, data }) => (word = type === "compositionend" ? "" : data), true);
}

// So that the word comes before the key that is pressed after it. A browser ends it when the field
// loses the focus, and xterm.js then forgets it. The keyboard stays, since the focus is back at once.
function finishWord({ term }) {
  if (!word) return;
  const written = word;
  term.blur();
  term.focus();
  term.input(written);
}

const keyRow = element("touch-keys");
let repeating = 0;
let hasRepeated = false;

function pressKey(name) {
  if (!shown) return;
  const { term } = shown;
  finishWord(shown);
  // As the program has asked for them.
  const arrow = ARROWS[name] && `\x1b${term.modes.applicationCursorKeysMode ? "O" : "["}${ARROWS[name]}`;
  term.input(arrow ?? SENDS[name]);
}

function letGo() {
  clearTimeout(repeating);
  repeating = 0;
}

keyRow.addEventListener("pointerdown", (event) => {
  letGo();
  hasRepeated = false;
  const name = event.target.closest("button")?.dataset.key;
  if (!ARROWS[name] || !event.isPrimary || event.button !== 0) return;
  const mine = shown;
  const again = () => {
    if (shown !== mine || document.hidden) return;
    if (!hasRepeated) noteUse(event, "keydown");
    hasRepeated = true;
    pressKey(name);
    repeating = setTimeout(again, REPEATS);
  };
  repeating = setTimeout(again, HELD);
});
// The second also if the finger moves the row.
for (const kind of ["pointerup", "pointercancel"]) window.addEventListener(kind, letGo);
// The focus stays where it is, and with it the keyboard of the device.
keyRow.addEventListener("mousedown", (event) => event.preventDefault());
// The menu of a long press.
keyRow.addEventListener("contextmenu", (event) => event.preventDefault());
keyRow.addEventListener("click", (event) => {
  const name = event.target.closest("button")?.dataset.key;
  // A click without a press comes from what helps somebody to click.
  const isEndOfHolding = hasRepeated && event.detail !== 0;
  hasRepeated = false;
  if (!name || isEndOfHolding) return;
  noteUse(event, "keydown");
  pressKey(name);
});

// The room on a small screen

// Up to these heights the page leaves out what is not needed for a terminal: see app.css.
const LITTLE_ROOM = 560;
const LEAST_ROOM = 260;

// Chrome makes the page smaller for its keyboard, as terminal.html asks it to. Safari and some others
// lay it over the page, with the keys and the last lines below. So the page is as high as what is seen.
function fitPage() {
  const { height, scale, offsetTop } = visualViewport;
  const { style, dataset } = document.body;
  const isForFinger = hasFinger.matches && !box.hidden;
  // Whoever has made the page larger sees a part of it, and that is no keyboard.
  if (isForFinger && scale > 1.01) return;
  const wanted = isForFinger ? `${height}px` : "";
  if (style.height !== wanted) style.height = wanted;
  // The browser has moved the page to show where one types.
  if (isForFinger && (offsetTop > 0 || scrollY > 0)) window.scrollTo(0, 0);
  const room = !isForFinger || height > LITTLE_ROOM ? "" : height > LEAST_ROOM ? "little" : "least";
  if ((dataset.room ?? "") !== room) dataset.room = room;
  writing?.fit();
}

const fitSoon = () => requestAnimationFrame(fitPage);
for (const kind of ["resize", "scroll"]) visualViewport.addEventListener(kind, fitSoon);
hasFinger.addEventListener("change", fitSoon);
// The box is seen only then where there is no room for more.
element("writing").addEventListener("focusin", () => writing?.fit());
// It is shown, or hidden.
new ResizeObserver(fitSoon).observe(box);
