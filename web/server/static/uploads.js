"use strict";

// Files on their way into a system. A file goes in pieces, one after the other, and the system
// keeps what has come: so an upload goes on after a cut, and also after the page was loaded
// again, once the same file is chosen again. All that is known about how far one is comes from
// the answers.
// As in the other scripts, all that comes from the service is put into the page as text only.

// What the service takes: see `src/files/upload.rs`.
const BLOCK = 32 * 1024;
const MOST_UPLOAD = 4 * 1024 ** 3;
// The sizes of pieces. The first alone goes while somebody types in a terminal, which would feel
// more, and over a line on which more takes long. The largest is all that nginx lets pass by
// itself, and only for a line that is so quick that a key does not have to wait for it.
const PIECES = [BLOCK, 4 * BLOCK, 16 * BLOCK, 31 * BLOCK];
// The service ends a piece that takes 30 s. After one that took this long the next is smaller,
// and larger only after some that were quick.
const SLOW = 5000;
const QUICK = 2000;
// So long the one before the largest may take, and the largest twice as long.
const VERY_QUICK = 250;
const MOST_FILES = 200;
// How many there may be of a name: "a (2).txt" and so on.
const MOST_NAMES = 100;
// So often in a row something may go wrong that is no matter of time.
const MOST_FAULTS = 5;
// So often it is asked what became of one that was cancelled at its end.
const MOST_ASKED = 5;
const FIRST_REST = 1000;
const LONGEST_REST = 30 * 1000;
// How much is read at once of a file that goes on, to see whether it is the same.
const READ_AT_ONCE = 128 * BLOCK;
// So long the system keeps what has come of a file that is not whole.
const KEPT = 24 * 3600 * 1000;
const EMPTY_SUM = "0".repeat(64);
// What is over in a while, whoever is to blame. The page goes on by itself then.
const PASSING = new Set(["busy", "other_upload", "all_running", "not_connected", "starting", "absent", "shut"]);
const UNDER_WAY_HERE = new Set(["waits", "works", "asks", "paused", "cancelling"]);

const LEAVE_UPLOADS = {
  title: "Leave while files are uploaded?",
  texts: ["The upload stops when you leave. What has come of a file is kept for a day: choose the same file here again, and it goes on."],
};

const hexOf = (bytes) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
const bytesOf = (hex) => Uint8Array.from(hex.match(/../g), (two) => parseInt(two, 16));

// The sum of what has the sum `before` and these bytes behind it: the service and the system
// have the same.
async function sumWith(before, bytes) {
  let sum = bytesOf(before);
  for (let at = 0; at < bytes.length; at += BLOCK) {
    const part = bytes.subarray(at, at + BLOCK);
    const both = new Uint8Array(sum.length + part.length);
    both.set(sum);
    both.set(part, sum.length);
    sum = new Uint8Array(await crypto.subtle.digest("SHA-256", both));
  }
  return hexOf(sum);
}

// "report.pdf" and 2 give "report (2).pdf".
function numbered(name, number) {
  const dot = name.lastIndexOf(".");
  const end = dot > 0 ? dot : name.length;
  return `${name.slice(0, end)} (${number})${name.slice(end)}`;
}

// What this tab knows of uploads that are not finished, for when it is loaded again. A browser
// gives a tab that is opened from another one a copy of that. So each has the page that sends it,
// and as long as that is open, which its lock says, it is no matter of another page.
const THIS_PAGE = globalThis.crypto?.randomUUID?.() ?? null;
const lockOf = (page) => `uploads:${page}`;
let hasLock = false;
function lockThisPage() {
  if (hasLock || !THIS_PAGE || !navigator.locks) return;
  hasLock = true;
  navigator.locks.request(lockOf(THIS_PAGE), () => new Promise(() => {})).catch(() => {});
}
// The one before a reload may take a moment to end.
const LONGEST_END_OF_PAGE = 2000;
async function isOpenElsewhere(page) {
  if (!page || page === THIS_PAGE || !navigator.locks) return false;
  try {
    await navigator.locks.request(lockOf(page), { signal: AbortSignal.timeout(LONGEST_END_OF_PAGE) }, () => {});
    return false;
  } catch {
    return true;
  }
}
const notesKey = (id) => `uploads:${id}`;
function unfinishedUploads(id) {
  try {
    const found = JSON.parse(sessionStorage.getItem(notesKey(id)) ?? "[]");
    return found.filter(({ at }) => Date.now() - at < KEPT);
  } catch {
    return [];
  }
}

// Those that are this tab's. The others are forgotten here.
async function takeUploadNotes(id) {
  const pages = [...new Set(unfinishedUploads(id).map(({ page }) => page))];
  const isElsewhere = await Promise.all(pages.map(isOpenElsewhere));
  const others = pages.filter((_, at) => isElsewhere[at]);
  // Meanwhile there may be more.
  const all = unfinishedUploads(id);
  const mine = all.filter(({ page }) => !others.includes(page));
  if (mine.length < all.length) fileNames.keep(notesKey(id), mine.length > 0 ? JSON.stringify(mine) : null);
  return mine;
}

// Adds the place for them, which is seen once there are some. `isThere` is told of each folder
// into which files have come. Beside a terminal `putPaths` puts paths into that or into a message, as
// `whereTo` says, and for when the place is closed `note` is told in a word how it goes, and `tell`
// what is to be heard.
function addUploads(place, { id, files, putPaths, whereTo, note, tell }, isThere) {
  const mine = listing;
  const isHere = () => listing === mine;
  const items = [];
  // Notes from before of which it is not known yet whether they are this tab's.
  let undecided = unfinishedUploads(id);
  let isWorking = false;
  // As the last answer said it. Unknown before the first.
  let isTyping = null;
  let level = 1;
  let largest = PIECES.length - 1;
  let quick = 0;
  let wasSlow = false;
  let lock = null;

  const section = added(place, "section", "", "uploads");
  section.ariaLabel = "Uploads";
  section.hidden = true;
  const head = added(section, "div", "", "uploads-head");
  const title = added(head, "h2", "Uploads");
  title.tabIndex = -1;
  const sums = added(head, "p", "", "seen");
  const keep = added(head, "p", "Keep this page open.", "why");
  const buttons = added(head, "div", "", "actions");
  // Those that were not finished when the page was closed.
  const lost = added(section, "div", "", "actions lost");
  const lostText = added(lost, "p", "", "why");
  const lostInput = added(lost, "input", "");
  lostInput.type = "file";
  lostInput.multiple = true;
  lostInput.hidden = true;
  lostInput.ariaLabel = "The files that are missing";
  addedButton(lost, "Choose them again", "primary", () => lostInput.click());
  lostInput.addEventListener("change", () => {
    const some = [...lostInput.files];
    lostInput.value = "";
    problem.textContent = "";
    const others = some.filter((file) => {
      const item = items.find((one) => isLostOne(one, file));
      if (item) takeUp(item, file);
      return !item;
    });
    if (others.length > 0) problem.textContent = `Not among the missing files: ${others.map(({ name }) => name).join(", ")}.`;
    showAll();
  });
  const problem = addProblem(section);
  const list = added(section, "ul", "", "upload-rows");
  list.role = "list";
  const said = added(section, "p", "", "unheard");
  said.role = "status";
  // Once nothing is left to do, all of it is one line, so that the folder can be seen again.
  let isShown = false;
  const show = addedButton(buttons, "Show", "", () => {
    isShown = !isShown;
    showAll();
  });
  // Those that were not put there yet.
  const newPaths = () =>
    items
      .filter(({ state, isPut }) => state === "done" && !isPut)
      .map((item) => ({ item, path: typedPath(inFolder(item.folder, writtenName(item.name))) }))
      .filter(({ path }) => path);
  const put = addedButton(buttons, "", "", () => {
    const some = newPaths();
    if (some.length === 0 || !putPaths(some.map(({ path }) => path))) return;
    for (const { item } of some) item.isPut = true;
    showAll();
  });
  put.hidden = true;
  const drop = addedButton(buttons, "Remove finished", "", () => {
    for (const item of items.filter(isOver)) forget(item);
    if (items.length === 0) problem.textContent = "";
    showAll();
    (section.hidden ? element("title") : title).focus();
  });
  const cancelAll = addedButton(buttons, "Cancel all", "", () =>
    confirmFirst({
      title: "Cancel all uploads?",
      texts: ["What has come of files that are not whole yet is deleted in the system. Files that are there stay."],
      action: "Cancel all",
      doing: "Cancelling",
      otherwise: "Go on",
      run: async () => {
        await Promise.all(items.filter((item) => !isOver(item)).map(cancel));
        return {};
      },
    }),
  );

  const isUnderWay = () => items.some(({ state }) => UNDER_WAY_HERE.has(state));
  const aboutOf = ({ folder, name, source, size, changed }) => ({ folder, name, source, size, changed });
  const isOver = ({ state }) => state === "done" || state === "skipped";
  const isLostOne = ({ state, source, size }, file) => state === "lost" && source === file.name && size === file.size;
  const isBegun = ({ at, hasSent }) => at > 0 || hasSent;

  // What is seen

  const setState = (item, state, why = "") => {
    [item.state, item.why] = [state, why];
    item.wake?.();
    showAll();
  };

  const showAll = () => {
    if (!isHere()) return;
    section.hidden = items.length === 0 && !problem.textContent;
    for (const item of items) item.show();
    const done = items.filter(({ state }) => state === "done").length;
    const isFinished = items.every((item) => isOver(item) && !item.isLate) && !problem.textContent;
    if (!isFinished) isShown = false;
    const isShort = isFinished && !isShown;
    if (isShort && !list.hidden) {
      // A click that was meant for what was here is none for the folder behind it.
      filesDrawnAt = performance.now();
    }
    list.hidden = isShort;
    section.classList.toggle("is-short", isShort);
    const left = items.length - done;
    const inShort = [done > 0 || left === 0 ? `${done} ${done === 1 ? "file" : "files"} uploaded` : "", left > 0 ? `${left} left out` : ""];
    setText(title, isShort ? inShort.filter(Boolean).join(", ") : "Uploads");
    setText(sums, items.length > 0 && !isShort ? `${done} of ${items.length} ${items.length === 1 ? "file is" : "files are"} there.` : "");
    show.hidden = !isFinished;
    setText(show, isShown ? "Hide" : "Show");
    show.ariaLabel = `${isShown ? "Hide" : "Show"} the uploads`;
    show.ariaExpanded = String(isShown);
    // Nothing else is left then, and the panel goes with it.
    const closes = items.every(isOver);
    setText(drop, closes ? "Close" : "Remove finished");
    drop.ariaLabel = closes ? "Close the uploads" : null;
    keep.hidden = !isUnderWay();
    const paths = putPaths ? newPaths().length : 0;
    put.hidden = paths === 0;
    if (paths > 0) setText(put, `Put the ${paths === 1 ? "path" : "paths"} into the ${whereTo()}`);
    const has = (state) => items.some((one) => one.state === state);
    cancelAll.hidden = items.filter((item) => !isOver(item)).length < 2;
    drop.hidden = !closes && !items.some(isOver);
    const missing = items.filter(({ state }) => state === "lost").length;
    const word = has("asks") ? "a question" : isUnderWay() ? "uploading" : has("failed") ? "not uploaded" : missing > 0 ? areMissing(missing) : "";
    if (undecided.length === 0) note?.(word || (done > 0 ? "done" : ""));
    lost.hidden = missing === 0;
    setText(lostText, missing > 0 ? `${missing === 1 ? "1 file is" : `${missing} files are`} missing, since the page was closed. Choose ${missing === 1 ? "it" : "them"} again.` : "");
    // Also those that had not begun, or they would be missing without a word.
    const kept = items.filter((item) => !isOver(item) && !item.isTooLarge);
    const notes = kept.map((item) => ({ ...aboutOf(item), folderShown: item.folderShown, received: item.at, at: item.since, page: THIS_PAGE }));
    notes.push(...undecided);
    if (kept.length > 0) lockThisPage();
    // If that fails, choosing the same file again after a reload still goes on.
    fileNames.keep(notesKey(id), notes.length > 0 ? JSON.stringify(notes) : null);
  };

  // Also if the place is closed.
  const sayAlways = (text) => {
    said.textContent = text;
    tell?.(text);
  };

  const forget = (item) => {
    items.splice(items.indexOf(item), 1);
    item.row.remove();
  };

  // Each quarter, for whoever does not see it. Not of small ones, which are there at once.
  const sayProgress = (item) => {
    const quarter = Math.floor((4 * item.at) / Math.max(1, item.size));
    if (item.size <= PIECES[2] || quarter === item.quarter || quarter === 4) return;
    item.quarter = quarter;
    if (quarter > 0) said.textContent = `${item.name}: ${25 * quarter} %.`;
  };

  const wordsOf = ({ state, why, at, size, changed, there, isChecking, isLate }) => {
    const much = `${sizeOf(at)} of ${sizeOf(size)}`;
    switch (state) {
      case "waits":
        return at > 0 ? `${much}. It waits for its turn.` : `${sizeOf(size)}. It waits for its turn.`;
      case "works":
        if (why) return `${much}. ${why}`;
        return isChecking ? `${much}. Comparing it with the file on your device.` : `${much}.`;
      case "asks":
        return whatIsThere(there, size, changed);
      case "paused":
        return `${much}. Paused.`;
      case "lost":
        if (at === 0) return `${sizeOf(size)}. It was not finished when the page was closed. Choose the same file again.`;
        return `${much} had come, and then the page was closed. Choose the same file again, and it goes on from there.`;
      case "done":
        return isLate ? `${sizeOf(size)}. It was uploaded already, before it could be cancelled.` : `${sizeOf(size)}. Uploaded.`;
      case "cancelling":
        return `It is being cancelled. Its last part was on its way already, so it is asked what became of it.`;
      case "skipped":
        return "Left out.";
      default:
        return why;
    }
  };
  const whatIsThere = ({ kind, size, changed }, mySize, myTime) => {
    if (kind !== "file") return `Something else has this name already, which cannot be replaced: a ${kind === "other" ? "device or the like" : kind}.`;
    const since = changed ? moment(changed) : "at a time that is not known";
    return `It is there already: ${sizeOf(size ?? 0)}, changed ${since}. Yours: ${sizeOf(mySize)}, changed ${moment(myTime)}.`;
  };

  const addItem = (item) => {
    Object.assign(item, { state: "waits", why: "", hasSent: false, sum: EMPTY_SUM, faults: 0, tries: 0, number: 1, quarter: 0, ...item });
    items.push(item);
    const row = added(list, "li", "", "upload");
    item.row = row;
    const about = added(row, "p", "", "title");
    const words = added(row, "p", "", "seen");
    const bar = added(row, "progress", "");
    const actions = added(row, "div", "", "actions");
    const add = (text, isFor, act, className = "") => {
      const button = addedButton(actions, text, className, () => {
        // Rows above can get higher at any time, and one of these replaces a file.
        if (!isTooSoon(button, item.askedAt ?? -Infinity)) act();
      });
      button.ariaLabel = `${text}: ${item.name}`;
      return [button, isFor];
    };
    const isFileThere = () => item.state === "asks" && item.there.kind === "file" && item.there.version;
    const all = [
      add("Replace", isFileThere, () => choose(item, "replace")),
      add("Keep both", () => item.state === "asks", () => choose(item, "both")),
      add("Skip", () => item.state === "asks", () => choose(item, "skip")),
      add("Pause", () => item.state === "works" || item.state === "waits", () => setState(item, "paused")),
      add("Go on", () => item.state === "paused", () => start(item), "primary"),
      add("Try again", () => item.state === "failed" && item.file, () => start(item), "primary"),
      add("Choose the file", () => item.state === "lost", () => input.click(), "primary"),
      add("Cancel", () => ["waits", "works", "paused", "lost"].includes(item.state), () => cancel(item)),
      add("Remove", () => item.state === "failed", () => cancel(item)),
    ];
    const input = added(row, "input", "");
    input.type = "file";
    input.hidden = true;
    input.ariaLabel = `The file ${item.source}`;
    input.addEventListener("change", () => {
      const [file] = input.files;
      input.value = "";
      if (!file || item.state !== "lost") return;
      if (file.size !== item.size) {
        problem.textContent = `This is not the same file: it has ${sizeOf(file.size)}, and ${item.source} had ${sizeOf(item.size)}.`;
        return;
      }
      takeUp(item, file);
    });
    const forAll = added(row, "label", "", "choice");
    const box = added(forAll, "input", "");
    box.type = "checkbox";
    const forAllText = added(forAll, "span", "", "title");
    item.isForAll = () => box.checked;

    item.show = () => {
      const { state, name, at, size } = item;
      row.dataset.state = state;
      if (about.dataset.name !== name) {
        about.dataset.name = name;
        about.replaceChildren();
        added(about, "bdi", marked(name));
        added(about, "span", ` into ${item.folderShown}`, "leads");
      }
      setText(words, wordsOf(item));
      bar.hidden = !["waits", "works", "paused", "lost"].includes(state) || (state === "waits" && at === 0);
      bar.max = Math.max(1, size);
      bar.value = at;
      bar.ariaLabel = `Upload of ${name}`;
      // Those that may ask the same.
      const others = items.filter((one) => one !== item && one.batch === item.batch && ["waits", "asks"].includes(one.state)).length;
      forAll.hidden = state !== "asks" || others === 0;
      setText(forAllText, `Do the same with the other ${others === 1 ? "file" : `${others} files`} if they are there already`);
      const focused = all.find(([button]) => button === document.activeElement)?.[0];
      for (const [button, isFor] of all) button.hidden = !isFor();
      if (focused?.hidden) (all.find(([button]) => !button.hidden)?.[0] ?? title).focus();
    };
    return item;
  };

  // What somebody does

  const start = (item) => {
    [item.isKnown, item.faults, item.tries] = [false, 0, 0];
    setState(item, "waits");
    work();
  };

  const takeUp = (item, file) => {
    problem.textContent = "";
    [item.file, item.wasLost] = [file, true];
    start(item);
  };

  const cancel = async (item) => {
    const was = item.running;
    // Once the last part is sent, the file may be there, also in place of another one. So it is
    // asked, as after an answer that was lost.
    if (item.isEnding || item.unsure) {
      item.tries = 0;
      setState(item, "cancelling");
      item.sending?.abort();
      work();
      await item.running;
      if (item.state !== "cancelling") return;
    }
    setState(item, "cancelled");
    item.sending?.abort();
    forget(item);
    showAll();
    if (document.activeElement === document.body) (section.hidden ? element("title") : title).focus();
    // Only once nothing of it is on its way any more.
    await was;
    if (isBegun(item)) await giveUp(item);
  };

  // What is left of it goes by itself after a day.
  const giveUp = async (item) => {
    for (let tries = 0; tries < 3 && isHere(); tries += 1) {
      try {
        return await change("POST", `${files}/uploads/give-up`, aboutOf(item));
      } catch (error) {
        if (!mayPass(error)) return null;
      }
      await new Promise((resolve) => setTimeout(resolve, FIRST_REST * 2 ** tries));
    }
    return null;
  };

  const choose = (item, choice) => {
    const some = item.isForAll() ? items.filter((one) => one.batch === item.batch) : [item];
    if (item.isForAll()) item.batch.choice = choice;
    for (const one of some.filter(({ state }) => state === "asks")) {
      // Only what was seen just now is replaced.
      if (choice === "replace" && !(one.there.kind === "file" && one.there.version)) continue;
      apply(one, choice);
      if (one.state === "asks") setState(one, "waits");
    }
    work();
  };

  // Whether it goes on.
  const apply = (item, choice) => {
    item.hasChanged = false;
    if (choice === "replace") item.replaces = item.there.version;
    if (choice === "skip") {
      if (isBegun(item)) giveUp(item);
      setState(item, "skipped");
      return false;
    }
    if (choice === "both") {
      item.number += 1;
      item.first ??= item.name;
      item.name = numbered(item.first, item.number);
      // Whether that is there too.
      [item.keepsBoth, item.isKnown] = [true, false];
    }
    return true;
  };

  // The work, one file after the other

  const work = async () => {
    if (isWorking) return;
    isWorking = true;
    const folders = new Set();
    stayAwake();
    for (;;) {
      const item = isHere() && items.find(({ state, unsure }) => state === "waits" || (state === "cancelling" && unsure));
      if (!item) break;
      if (item.state === "waits") setState(item, "works");
      item.running = send(item);
      await item.running;
      if (item.state === "done") folders.add(item.folder);
    }
    isWorking = false;
    lock?.release().catch(() => {});
    lock = null;
    if (!isHere()) return;
    showAll();
    if (folders.size === 0) return;
    if (!isUnderWay()) sayAlways("All uploads are finished.");
    for (const folder of folders) isThere(folder);
  };

  // Or a phone would end it with its screen. The browser lets go whenever the page is hidden.
  const stayAwake = async () => {
    if (document.hidden || lock) return;
    try {
      const got = await navigator.wakeLock.request("screen");
      if (!isWorking || !isHere()) return void got.release();
      lock = got;
      got.addEventListener("release", () => lock === got && (lock = null));
    } catch {
      // There is none, or the battery is low.
    }
  };

  // One that is being cancelled only until it is known whether it is there.
  const isGoing = (item) => isHere() && (item.state === "works" || (item.state === "cancelling" && Boolean(item.unsure)));

  const pieceNow = () => (isTyping ? PIECES[0] : PIECES[level]);

  const send = async (item) => {
    // A small one goes without a question before it: whether its name is taken is said then too.
    let isAtOnce = item.isNew && isTyping !== null && item.size <= pieceNow();
    item.isNew = false;
    while (isGoing(item)) {
      const next = item.isKnown || item.unsure || isAtOnce ? sendPiece : lookAt;
      isAtOnce = false;
      try {
        await next(item);
      } catch (error) {
        if (isGoing(item)) await afterFault(item, error);
      }
    }
  };

  // Nobody is signed in, or somebody else.
  const SIGNED_OUT = Object.assign(new Error("nobody is signed in"), { code: "signed_out" });
  const answered = async (asks) => {
    const asked = fileNames.asking();
    const answer = await asks();
    if (!answer) throw SIGNED_OUT;
    isTyping = answer.typing;
    fileNames.allow(asked);
    return answer;
  };

  // Asks what of it is there, and what has its name.
  const lookAt = async (item) => {
    const begun = await answered(() => change("POST", `${files}/uploads`, aboutOf(item)));
    if (!isGoing(item)) return;
    if (begun.received !== item.at || begun.sum !== item.sum) {
      if (begun.received > 0 && (await sumUpTo(item, begun.received)) !== begun.sum) {
        if (!isGoing(item)) return;
        // Of another file with the same name, size and time.
        if (!(await change("POST", `${files}/uploads/give-up`, aboutOf(item)))) throw SIGNED_OUT;
        [item.at, item.sum] = [0, EMPTY_SUM];
      } else {
        [item.at, item.sum] = [begun.received, begun.received > 0 ? begun.sum : EMPTY_SUM];
      }
    }
    if (!isGoing(item)) return;
    item.isKnown = true;
    item.there = begun.there;
    const { wasLost } = item;
    item.wasLost = false;
    if (wasLost && item.at === 0 && begun.there?.kind === "file" && begun.there.size === item.size) {
      // It may have arrived whole just before the page was closed.
      const whole = await sumUpTo(item, item.size);
      if (isGoing(item)) item.unsure = whole;
      return;
    }
    if (!begun.there || (item.replaces && item.replaces === begun.there.version)) return showAll();
    item.replaces = null;
    if (item.keepsBoth && item.number < MOST_NAMES) return void apply(item, "both");
    const { choice } = item.batch;
    // What has changed since somebody saw it is asked again.
    const isClear = choice && !item.hasChanged && !(choice === "replace" && !begun.there.version);
    if (isClear) return void apply(item, choice);
    item.askedAt = performance.now();
    setState(item, "asks");
    sayAlways(`${item.name} is there already. Choose under Uploads what becomes of it.`);
    item.row.scrollIntoView({ block: "nearest" });
  };

  const sumUpTo = async (item, end) => {
    item.isChecking = true;
    showAll();
    try {
      let sum = EMPTY_SUM;
      for (let at = 0; at < end && isGoing(item); at += READ_AT_ONCE) {
        sum = await sumWith(sum, await read(item, at, Math.min(end, at + READ_AT_ONCE)));
      }
      return sum;
    } finally {
      item.isChecking = false;
    }
  };

  const read = async ({ file }, from, to) => {
    try {
      const bytes = new Uint8Array(await file.slice(from, to).arrayBuffer());
      if (bytes.length === to - from) return bytes;
      throw new Error("shorter");
    } catch {
      throw Object.assign(new Error("this file cannot be read any more. It was changed or moved on your device. Choose it again"), { code: "unreadable" });
    }
  };

  // A file can change while it is on its way, and not every browser says so. What came of both
  // together never gets the name.
  const isStillTheSame = async (item) => {
    if (item.at === 0 || (await sumUpTo(item, item.at)) === item.sum) return true;
    if (!isGoing(item)) return false;
    if (!(await change("POST", `${files}/uploads/give-up`, aboutOf(item)))) throw SIGNED_OUT;
    [item.at, item.sum, item.hasSent] = [0, EMPTY_SUM, false];
    throw Object.assign(new Error("this file was changed on your device while it was uploaded, so nothing of it was kept. Choose it again"), { code: "mixed" });
  };

  const sendPiece = async (item) => {
    // Whether the last piece has arrived, if its answer was lost, is asked with one behind the
    // end: that is good only if just this file is there.
    const { unsure } = item;
    const from = unsure ? item.size : item.at;
    const to = Math.min(item.size, from + pieceNow());
    const isLast = to === item.size;
    if (isLast && !unsure && !(await isStillTheSame(item))) return;
    const bytes = await read(item, from, to);
    const before = unsure ?? item.sum;
    const after = await sumWith(before, bytes);
    if (!isGoing(item)) return;
    const line = JSON.stringify({ upload: aboutOf(item), from, before, after, replaces: item.replaces ?? null });
    item.sending = new AbortController();
    const signal = AbortSignal.any([item.sending.signal, AbortSignal.timeout(LONGEST_CHANGE)]);
    const headers = { "content-type": "application/octet-stream" };
    const began = performance.now();
    [item.hasSent, item.isEnding] = [true, isLast];
    let answer = null;
    try {
      answer = await answered(() => ask(`${files}/uploads`, { method: "PUT", headers, body: new Blob([`${line}\n`, bytes]), signal }));
    } catch (error) {
      if (to - from > PIECES[2] && (error.status === 413 || error.isUnknown)) {
        // Perhaps a proxy lets less pass. It may also end the connection without a word.
        [level, largest] = [2, 2];
        if (error.status === 413) return;
      }
      if (error.status === 408 || (error.isUnknown && performance.now() - began > SLOW)) goSlower();
      const { code, status, isUnknown } = error;
      if (isLast && (isUnknown || status === 408 || (status >= 500 && code !== "no_room"))) item.unsure = after;
      // Not one that only had to wait.
      else if (!mayPass(error) && code !== "signed_out") item.unsure = null;
      throw error;
    } finally {
      item.isEnding = false;
    }
    item.unsure = null;
    const took = performance.now() - began;
    if (took > SLOW) goSlower();
    else if (level === 3 && took > 2 * VERY_QUICK) [level, quick] = [2, 0];
    else if (!isTyping && (level === 2 ? took < VERY_QUICK && to - from === PIECES[2] : took < QUICK)) goQuicker();
    if (answer.done) {
      item.at = item.size;
      // Also if it was to pause.
      if (item.state === "cancelling") {
        item.isLate = true;
        said.textContent = `${item.name} was uploaded already, before it could be cancelled.`;
      }
      if (item.state !== "cancelled") setState(item, "done");
      return;
    }
    if (answer.received !== to || answer.sum !== after) {
      // It goes on from another place, once it is sure that this is the same file.
      item.isKnown = false;
      if (answer.received === from) throw Object.assign(new Error("the system does not take this file"), { code: "damaged" });
      return;
    }
    [item.at, item.sum, item.tries] = [to, after, 0];
    const hasWaited = item.state === "works" && Boolean(item.why);
    if (item.state === "works") item.why = "";
    if (to < item.size) item.faults = 0;
    // Whole, and without its name.
    else throw Object.assign(new Error("the system does not give this file its name"), { code: "damaged" });
    sayProgress(item);
    if (hasWaited) said.textContent = `${item.name} goes on.`;
    showAll();
  };

  const goSlower = () => {
    [level, quick, wasSlow] = [Math.max(0, level - 1), 0, true];
  };
  const goQuicker = () => {
    quick += 1;
    if (quick < (wasSlow ? 10 : 2) || level === largest) return;
    [level, quick] = [level + 1, 0];
  };

  // What can be over in a while.
  const mayPass = ({ code, status, isUnknown }) => {
    if (code) return PASSING.has(code);
    return isUnknown || status === 408 || status === 429 || status >= 500;
  };

  const afterFault = async (item, error) => {
    const { code } = error;
    if (item.state === "cancelling" && item.tries >= MOST_ASKED) {
      item.unsure = null;
      const why = "It is not known whether it was uploaded before you cancelled it. Press Refresh and look.";
      said.textContent = `${item.name}: ${why}`;
      return setState(item, "failed", why);
    }
    if (code === "signed_out") {
      item.why = "It goes on once you have signed in again.";
      showAll();
      do await rest(item, 2 * FIRST_REST);
      while (isGoing(item) && isSignedOut());
      item.why = "";
      item.isKnown = false;
      return;
    }
    if (mayPass(error)) {
      const wait = error.wait ? error.wait * 1000 : Math.min(LONGEST_REST, FIRST_REST * 2 ** item.tries) * (0.75 + Math.random() / 2);
      item.tries += 1;
      if (item.state === "works") {
        const isNews = !item.why;
        item.why = `${sentence(error.message)} It goes on by itself.`;
        if (isNews) said.textContent = `${item.name}: ${item.why}`;
      }
      item.isKnown = false;
      showAll();
      await rest(item, wait);
      return;
    }
    item.faults += 1;
    if (["exists", "changed", "damaged", "failed"].includes(code) && item.faults < MOST_FAULTS) {
      // Something has the name since, or is another file than the one that was to be replaced.
      item.isKnown = false;
      if (code === "changed") [item.replaces, item.hasChanged] = [null, true];
      if (code === "damaged" || code === "failed") await rest(item, FIRST_REST);
      return;
    }
    const isFull = code === "no_room" && error.needed;
    const why = isFull ? `The system has ${sizeOf(error.free ?? 0)} free, and this needs ${sizeOf(error.needed)}.` : sentence(error.message);
    sayAlways(`${item.name} was not uploaded. ${why}`);
    // It cannot be read any more, or is another one.
    if (code === "mixed" || code === "unreadable") item.file = null;
    setState(item, "failed", why);
  };

  // Until the time is over, or something says that it may go on.
  const rest = (item, wait) =>
    new Promise((resolve) => {
      const wake = () => {
        clearTimeout(timer);
        item.wake = null;
        resolve();
      };
      const timer = setTimeout(wake, wait);
      item.wake = wake;
    });
  const goOn = () => {
    for (const item of items) item.wake?.();
  };
  const comeBack = () => {
    if (!isHere()) {
      document.removeEventListener("visibilitychange", comeBack);
      window.removeEventListener("online", comeBack);
      return;
    }
    if (document.hidden) return;
    if (isWorking) stayAwake();
    goOn();
  };
  document.addEventListener("visibilitychange", comeBack);
  window.addEventListener("online", comeBack);
  // The box to write was opened or closed.
  const sayWhere = () => (isHere() ? showAll() : window.removeEventListener("writing", sayWhere));
  if (putPaths) window.addEventListener("writing", sayWhere);

  isUnderWay.leaving = LEAVE_UPLOADS;
  drafts.push(isUnderWay);

  takeUploadNotes(id).then((found) => {
    undecided = [];
    if (!isHere()) return;
    for (const { received, at, ...note } of found) {
      // Somebody was quicker, and has chosen it already.
      const isThis = (one) => one.folder === note.folder && one.source === note.source && one.size === note.size;
      if (!items.some(isThis)) addItem({ ...note, at: received, since: at, state: "lost", file: null, hasSent: true, batch: {} });
    }
    showAll();
  });

  // Files that somebody has chosen for the folder that is shown.
  const add = (some, { path, shown }) => {
    problem.textContent = "";
    if (!globalThis.crypto?.subtle) {
      problem.textContent = "Files can only be uploaded over HTTPS. Ask an administrator.";
      return showAll();
    }
    if (some.length > MOST_FILES) {
      problem.textContent = `These are ${some.length.toLocaleString("en")} files. Choose at most ${MOST_FILES}, or pack them into one.`;
      return showAll();
    }
    const batch = { choice: null };
    for (const file of some) {
      const lost = items.find((one) => isLostOne(one, file) && one.folder === path);
      if (lost) {
        takeUp(lost, file);
        continue;
      }
      const about = { folder: path, folderShown: shown, name: file.name, source: file.name, size: file.size, changed: file.lastModified };
      const item = addItem({ ...about, file, batch, at: 0, since: Date.now(), isNew: true });
      if (file.size > MOST_UPLOAD) {
        setState(item, "failed", `It has ${sizeOf(file.size)}. At most ${sizeOf(MOST_UPLOAD)} can be uploaded here. For more, use scp or rsync in a terminal.`);
        [item.file, item.isTooLarge] = [null, true];
      }
    }
    showAll();
    work();
  };

  return { add, goOn };
}
