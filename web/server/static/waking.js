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

const isWaking = ({ name }) => `Waking up ${name}, this can take a minute or two.`;
const doesNotWake = ({ name }) =>
  `${name} did not answer within three minutes. Look whether its computer has power, is connected by cable and lets itself be woken.`;

// Asks until the backend answers, as long as it `isWanted`. `path` is the system's. `sleeps` is
// called whenever nobody answers. Returns `isUp`, `isStopped`, or why it goes on no longer: a
// `problem`, or an `error` if nothing could be asked.
async function wakeBackend(path, { id, ...backend }, isWanted, sleeps) {
  const end = Date.now() + WAKE_FOR;
  for (let isFirst = true; ; isFirst = false) {
    const began = Date.now();
    let answer = null;
    try {
      answer = await change("POST", `${path}/backend/wake`, { backend: id });
    } catch (error) {
      if (isFirst || !isPassing(error)) return { error };
      answer = { state: "silent" };
    }
    if (!isWanted()) return { isStopped: true };
    // Null: nobody is signed in any more, which the page says.
    if (answer?.state !== "silent") return { isUp: true };
    if (answer.problem) return { problem: `${backend.name} does not answer, and ${answer.problem}.` };
    if (Date.now() >= end) return { problem: doesNotWake(backend) };
    sleeps();
    await new Promise((resolve) => setTimeout(resolve, Math.max(1000, began + WAKE_EVERY - Date.now())));
    if (!isWanted()) return { isStopped: true };
  }
}

// Before Claude starts on a system with the backend `id`, if that can be woken. Says how it goes
// before `problem` and in the `tab` that is open for the terminal, if there is one. Resolves with
// whether to start it. That is at once if there is nothing to wake, and otherwise once the backend
// answers or somebody does not want to wait. Not if `signal` says so, or the tab is closed.
async function wakeFirst(path, id, problem, tab, signal) {
  const backend = usableBackends.find((one) => one.id === id);
  if (!backend?.can_wake) return true;
  const mine = listing;
  const isWanted = () => !signal.aborted && (tab ? !tab.isClosed() : listing === mine);
  const note = document.createElement("div");
  note.className = "waking";
  note.role = "status";
  // For the focus, if the button that has it goes.
  note.tabIndex = -1;
  problem.before(note);
  const say = (text) => {
    if (note.textContent !== text) note.replaceChildren(Object.assign(document.createElement("p"), { textContent: text }));
    tab?.say(text);
  };
  try {
    while (true) {
      const { isUp, isStopped, problem: why, error } = await wakeBackend(path, backend, isWanted, () => say(isWaking(backend)));
      // What is wrong is said by what comes next.
      if (isUp || error) return true;
      const wanted = isStopped ? "nothing" : await askWhetherToWait(why, say, note, tab, isWanted);
      if (wanted === "start") return true;
      if (wanted === "nothing") {
        if (tab?.isClosed() && !signal.aborted) problem.textContent = "The terminal was not created: its tab was closed.";
        return false;
      }
      if (note.contains(document.activeElement)) note.focus();
      say(isWaking(backend));
    }
  } finally {
    note.remove();
  }
}

// Which button somebody presses, here or in the tab.
function askWhetherToWait(why, say, note, tab, isWanted) {
  say(why);
  return new Promise((resolve) => {
    const since = performance.now();
    const watching = setInterval(() => isWanted() || decide("nothing"), 500);
    const decide = (wanted) => {
      clearInterval(watching);
      resolve(wanted);
    };
    const actions = added(note, "div", "", "actions");
    for (const [text, wanted] of [["Try again", "again"], ["Start anyway", "start"]]) {
      const button = addedButton(actions, text, "", () => isTooSoon(button, since) || decide(wanted));
      tab?.offer(text, () => decide(wanted));
    }
  });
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
    const { isUp, isStopped, problem: why, error } = await wakeBackend(path, backend, isWanted, () =>
      setText(done, isWaking(backend)),
    );
    button.ariaDisabled = null;
    done.textContent = isUp ? `${backend.name} answers.` : "";
    if (isStopped) return;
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
  if (mine.kind !== "claude" || !mine.backend || !TYPES.has(what)) return;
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
  const { isUp, problem } = await wakeBackend(path, backend, () => shown === mine, () => {
    if (!isSaid) sayBriefly(mine, isWaking(backend), "wait");
    isSaid = true;
  });
  if (isUp && isSaid) sayBriefly(mine, `${backend.name} answers.`, "news");
  if (problem) sayBriefly(mine, problem, "wait");
}
