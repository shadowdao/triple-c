"use strict";

// Waking the computer of a backend that sleeps when nobody needs it: before Claude starts with
// it, by a button, and when somebody types again after a pause. The service looks once for each
// question, from the system, and has a packet sent if nobody answers. So this page asks again
// and again, and once it is closed nothing goes on.

// How long it is from one look to the next. A packet can get lost.
const WAKE_EVERY = 5 * 1000;
const WAKE_FOR = 3 * 60 * 1000;
// After how long without typing a computer may have gone to sleep.
const WAKE_AFTER = 5 * 60 * 1000;
const TYPES = new Set(["keydown", "paste", "compositionend"]);

// After how long a look is worth a word.
const LOOK_IS_LONG = 1000;

const isWaking = ({ name }) => `Waking up ${name}, this can take a minute or two.`;
const doesNotWake = ({ name }) =>
  `${name} did not answer within three minutes. Look whether its computer has power, is connected by cable and lets itself be woken, ` +
  "and whether this system can reach its address: a firewall may be in the way, and a system at AWS usually does not reach a private network.";
// What came of it, by the `state` that the service says.
const WOKEN = {
  answers: ({ name }) => `${name} answers.`,
  unknown: ({ name }) => `This system cannot tell whether ${name} answers.`,
  none: ({ name }) => `${name} cannot be woken any more: it was changed or removed meanwhile.`,
};

// What `promise` gives, or nothing once `signal` says that nobody waits for it any more.
function unlessOver(promise, signal) {
  return new Promise((resolve, reject) => {
    promise.then(resolve, reject);
    if (signal?.aborted) resolve();
    signal?.addEventListener("abort", () => resolve(), { once: true });
  });
}

// Asks as long as nobody answers, it `isWanted` and `signal` does not end it. `path` is the
// system's. `sleeps` is called whenever nobody answers. Returns the `state` in which there is
// nothing more to wait for, `isStopped`, or why it goes on no longer: a `problem`, or an
// `error` if nothing could be asked. Without any of them nobody is signed in any more.
async function wakeBackend(path, { id, ...backend }, isWanted, sleeps, signal) {
  const end = Date.now() + WAKE_FOR;
  const isStopped = () => signal?.aborted || !isWanted();
  for (let isFirst = true; ; isFirst = false) {
    const began = Date.now();
    let answer = null;
    try {
      answer = await unlessOver(change("POST", `${path}/backend/wake`, { backend: id }), signal);
    } catch (error) {
      // First: an error starts Claude all the same, but not for somebody who has gone.
      if (isStopped()) return { isStopped: true };
      if (isFirst || !isPassing(error)) return { error };
      answer = { state: "silent" };
    }
    if (isStopped()) return { isStopped: true };
    if (answer?.state !== "silent") return { state: answer?.state };
    if (answer.problem) return { problem: `${backend.name} does not answer, and ${answer.problem}.` };
    if (Date.now() >= end) return { problem: doesNotWake(backend) };
    sleeps();
    const pause = Math.max(1000, began + WAKE_EVERY - Date.now());
    await unlessOver(new Promise((resolve) => setTimeout(resolve, pause)), signal);
    if (isStopped()) return { isStopped: true };
  }
}

// Before Claude starts on a system with the backend `id`, if that can be woken. Says how it goes
// before `problem` and in the `tab` that is open for the terminal, if there is one. Resolves with
// whether to start it. That is at once if there is nothing to wake, and otherwise once the backend
// answers or somebody does not want to wait: the system may not reach it, however awake it is.
// Not if `signal` says so, or the tab is closed.
async function wakeFirst(path, id, problem, tab, signal) {
  // Whoever does not use this has nothing asked, whatever the page knows of backends.
  if (!isWakingSetUp) return true;
  const find = () => usableBackends.find((one) => one.id === id);
  // They may not be read yet where nobody had to choose one.
  if (id && id !== CLAUDE && !find()) await unlessOver(readBackends().catch(() => null), signal);
  const backend = find();
  if (!backend?.can_wake) return true;
  const mine = listing;
  const isWanted = () => !signal.aborted && (tab ? !tab.isClosed() : listing === mine);
  const note = document.createElement("div");
  note.className = "waking";
  note.role = "status";
  // For the focus, if the button that has it goes.
  note.tabIndex = -1;
  problem.before(note);
  // What somebody has decided, which ends what goes on.
  let over = new AbortController();
  let wanted = null;
  const decide = (what) => {
    wanted ??= what;
    over.abort();
  };
  let said = "";
  const say = (text, buttons) => {
    if (said === text) return;
    said = text;
    const hadFocus = note.contains(document.activeElement);
    note.replaceChildren();
    added(note, "p", text);
    tab?.say(text);
    const since = performance.now();
    const actions = added(note, "div", "", "actions");
    for (const [label, what] of buttons) {
      const button = addedButton(actions, label, "", () => isTooSoon(button, since) || decide(what));
      tab?.offer(label, () => decide(what));
    }
    if (hadFocus) note.focus();
  };
  const START = ["Start anyway", "start"];
  const goesOn = () => say(isWaking(backend), [START]);
  const stop = () => decide("nothing");
  signal.addEventListener("abort", stop);
  const watching = setInterval(() => isWanted() || stop(), 500);
  const isLong = setTimeout(() => said || say(`Looking whether ${backend.name} answers.`, [START]), LOOK_IS_LONG);
  try {
    while (true) {
      const { isStopped, problem: why } = await wakeBackend(path, backend, isWanted, goesOn, over.signal);
      // Whatever else is wrong is said by what comes next.
      if (!isStopped && !why) return true;
      if (why) {
        say(why, [["Try again", "again"], START]);
        await unlessOver(new Promise(() => {}), over.signal);
      }
      if (wanted === "start" && isWanted()) return true;
      if (wanted !== "again" || !isWanted()) {
        if (tab?.isClosed() && !signal.aborted) problem.textContent = "The terminal was not created: its tab was closed.";
        return false;
      }
      wanted = null;
      over = new AbortController();
      goesOn();
    }
  } finally {
    clearInterval(watching);
    clearTimeout(isLong);
    signal.removeEventListener("abort", stop);
    note.remove();
  }
}

// The button for the backend that a system has, which `current` gives. Returns what shows it anew.
function addWakeButton(place, path, current, mine) {
  const cell = added(place, "div", "", "fields");
  const about = added(cell, "p", "", "why");
  const button = addedButton(cell, "Wake up", "", async () => {
    if (button.ariaDisabled === "true" || isTooSoon(button)) return;
    const backend = current();
    const isWanted = () => listing === mine && current()?.id === backend.id;
    button.ariaDisabled = "true";
    problem.textContent = "";
    done.textContent = `Looking whether ${backend.name} answers.`;
    const { state, isStopped, problem: why, error } = await wakeBackend(path, backend, isWanted, () =>
      setText(done, isWaking(backend)),
    );
    button.ariaDisabled = null;
    done.textContent = WOKEN[state]?.(backend) ?? "";
    if (isStopped) return;
    if (!state && !why && !error) return askToSignIn(problem);
    problem.textContent = error ? `It cannot be woken now: ${error.message}.` : (why ?? "");
  });
  const problem = addProblem(cell);
  const done = added(cell, "p", "", "done");
  done.role = "status";
  const show = () => {
    const backend = current();
    button.hidden = !backend?.can_wake;
    // Only whoever can change the backend sees that it has an address for it.
    const isNotSetUp = Boolean(backend?.mac_address) && !backend.can_wake;
    setText(about, isNotSetUp ? NO_WAKING : "");
    cell.hidden = button.hidden && !isNotSetUp;
  };
  show();
  return show;
}

// Called for all that is done at a terminal: nothing here may take time. Only typing after a
// pause asks something, so a terminal that is only open keeps no computer awake.
globalThis.wakeForTyping = (mine, what) => {
  if (!isWakingSetUp || mine.kind !== "claude" || !mine.backend || !TYPES.has(what)) return;
  const now = Date.now();
  const isPause = now - (mine.typedAt ?? -Infinity) >= WAKE_AFTER;
  mine.typedAt = now;
  if (!isPause || mine.isWaking) return;
  mine.isWaking = true;
  wakeQuietly(mine)
    // It is only an attempt. Claude itself says that it has no answer.
    .catch(() => {})
    .finally(() => (mine.isWaking = false));
};

async function wakeQuietly(mine) {
  const all = usableBackends.length > 0 ? usableBackends : ((await readBackends()) ?? []);
  // A terminal knows only the name of its backend, which others can have too.
  const named = all.filter(({ name }) => name === mine.backend);
  const backend = named.find(({ id }) => id === mine.system.backend?.id) ?? (named.length === 1 ? named[0] : null);
  if (!backend?.can_wake) return;
  let isSaid = false;
  const path = mine.path.replace(/\/terminals\/.*$/, "");
  const { state, problem } = await wakeBackend(path, backend, () => shown === mine, () => {
    if (!isSaid) sayBriefly(mine, isWaking(backend), "wait");
    isSaid = true;
  });
  if (isSaid && WOKEN[state]) sayBriefly(mine, WOKEN[state](backend), state === "answers" ? "news" : "wait");
  if (problem) sayBriefly(mine, problem, "wait");
}
