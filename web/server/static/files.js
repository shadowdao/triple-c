"use strict";

// The files of a system (#files=ID): what is in a folder, and what can be done with it. The
// folder is not in the address, which others can see; only this tab keeps it. Each that is opened
// is a step in the browser's history, which has no more than its number. What is shown is
// asked for when somebody opens a folder, presses Refresh or has changed something here, and
// never by itself.
// As in the other scripts, all that comes from the service is put into the page as text only. The
// API writes names so that they can be sent back, and gives beside each what to show.

const FIRST_FOLDER = "/workspace";
// Where one gets with one press from everywhere.
const PLACES = [
  ["Workspace", FIRST_FOLDER],
  ["Home", "/home/claude"],
];
// The largest that are shown here, and not only downloaded.
const MOST_TEXT = 1024 * 1024;
const MOST_PICTURE = 5 * 1024 * 1024;
// A small file can have a picture that takes gigabytes once it is unpacked. This many take
// 200 MB, and a phone may have no memory for more.
const MOST_PIXELS = 50_000_000;
const PICTURES = /\.(png|jpe?g|gif|webp)$/i;
// The longest side of a picture as it is drawn, in pixels.
const LONGEST_DRAWN = 4096;
const LOOKS_SECRET =
  "By its name or folder, there may be a key or a password in it. Whoever sees your screen would see it, and a download leaves a copy on this device.";
// After a list was drawn, the second half of a double click opens nothing in it.
const DRAWN = 500;
let filesDrawnAt = -Infinity;
// So many folders are known for the way back.
const MOST_STEPS = 200;
// What nobody sees or what turns the text around it, as `src/files/names.rs` has it: it could
// make a text look like another one. Some languages and emojis need the first three.
const ODD = /(?![\u200c\u200d\ufe0f\t\n])[\p{Cc}\p{Bidi_Control}\p{Default_Ignorable_Code_Point}\u2028\u2029\u2800\ufff9-\ufffb]/gu;
const marked = (text) => text.replace(ODD, "\ufffd");

const KIND_NAMES = new Map([
  ["folder", "folder"],
  ["file", "file"],
  ["link", "link"],
  ["other", "a device or the like"],
  ["unknown", "not known what it is"],
]);

// As somebody types it for a shell or for Claude, or null if it has something in it that nobody
// sees: a line's end in it would be Enter.
function typedPath(written) {
  let path = null;
  try {
    path = decodeURIComponent(written);
  } catch {
    // It is no text.
    return null;
  }
  if (/\p{Cc}/u.test(path) || marked(path) !== path) return null;
  return /^[\p{L}\p{N}_./+:@,=-]+$/u.test(path) ? path : `'${path.replaceAll("'", "'\\''")}'`;
}
// As the API writes one that has nothing else to be written in another way.
const writtenName = (name) => name.replaceAll("%", "%25");

const folderKey = (id) => `files:${id}`;
const inFolder = (path, name) => `${path === "/" ? "" : path}/${name}`;
const isUsable = (system) => stateOf(system) === "running" && system.connected;
const partOfFiles = (id) => `files=${encodeURIComponent(id)}`;

// The link to them, at a system and at a terminal. In a tab of their own, uploads go on while
// somebody works in the terminal.
function leadToFiles(link, { id, name }) {
  link.href = `/terminal#${partOfFiles(id)}`;
  link.ariaLabel = `Files of ${name}`;
  chooseTab(link);
}
function chooseTab(link) {
  link.target = hasTabs() ? `triple-c-${link.hash.slice(1)}` : "";
  link.ariaDescription = inTab();
}
// A phone that is turned.
isNarrow.addEventListener("change", () => {
  for (const link of document.querySelectorAll('a[href^="/terminal#files="]')) chooseTab(link);
});

// What this tab knows of the folders of a system: the last one, and which step each was.
function foldersOf(id) {
  try {
    const { last, steps } = JSON.parse(sessionStorage.getItem(folderKey(id)));
    return { last, steps: [...steps] };
  } catch {
    return { last: null, steps: [] };
  }
}

// What is shown of files, and its step in the browser's history.
let filesHere = null;
const areFilesHere = () => filesHere?.listing === listing;
// For the history, if somebody stays after all.
const stepOfFiles = () => (areFilesHere() ? { step: filesHere.step } : null);
// Whether the address was left, and is back already, since only a question was closed.
function hasStayedInFiles(url) {
  if (!areFilesHere() || filesHere.staysFrom !== url) return false;
  filesHere.staysFrom = null;
  return true;
}
window.addEventListener("popstate", () => {
  // It may be being left: `systems.js` asks then.
  if (areFilesHere() && left?.listing !== listing) filesHere.goBack();
});

// Small ones as they are.
const sizeOf = (bytes) => (bytes < 1000 ? `${bytes} ${bytes === 1 ? "byte" : "bytes"}` : amount(bytes));

// What to do about a failure that is over in a while, whoever is to blame. If something was only
// read, it is no matter whether that was done.
async function plainly(asked, isRead = false) {
  try {
    return await asked;
  } catch (error) {
    if (isRead) error.isUnknown = false;
    if (!error.code && !error.isUnknown && (error.status === 0 || error.status >= 500)) error.message += ". Try again in a moment";
    throw error;
  }
}

async function showFiles(part) {
  const mine = begin("Files");
  say("Loading.", "busy");
  try {
    const id = decodeURIComponent(part.slice("files=".length));
    const path = `/api/systems/${encodeURIComponent(id)}`;
    const system = await lookAtSystem(path);
    if (listing !== mine || !system) return;
    say("");
    const title = `Files of ${system.name}`;
    element("title").textContent = title;
    setTitle(title);
    const update = addFiles(element("systems"), system, path);
    follow(mine, () => lookAtSystem(path), update, isUnderWay);
    following.isSoon = isUnderWay(system);
    planLook();
  } catch (error) {
    if (listing !== mine) return;
    if (isGone(error) || error instanceof URIError) showGone();
    else say(`The files cannot be shown: ${error.message}.`, "stop");
  }
}

// Beside a terminal

// The terminal beside which files are shown, or were before it was closed: uploads go on then.
let besideOf = null;
// Whether somebody has seen that all is uploaded.
let isDoneSeen = false;
// Where somebody has typed last: in the terminal, or in the box to write.
let typedIn = null;
document.addEventListener("focusin", ({ target }) => {
  if (target.closest?.("#terminal, #writing")) typedIn = target;
});
function goBackToTyping() {
  typedIn?.focus();
  if (!document.activeElement?.closest("#terminal, #writing")) shown?.term.focus();
}
// As in app.css. With less room they are over the terminal, as after a tablet was turned.
const hasRoomBeside = matchMedia("(min-width: 64rem)");
const isOverTerminal = () => !element("beside").hidden && !hasRoomBeside.matches;
let hasMovedFocus = false;
// Nobody would see what is typed into what is covered.
function coverTerminal() {
  const isOver = isOverTerminal();
  const under = ["terminal", "touch-keys", "writing"].map(element);
  if (isOver && under.some((one) => one.contains(document.activeElement))) {
    hasMovedFocus = true;
    element("beside-title").focus();
  }
  for (const one of under) one.inert = isOver;
  if (isOver || !hasMovedFocus) return;
  hasMovedFocus = false;
  if (element("beside").contains(document.activeElement)) goBackToTyping();
}
hasRoomBeside.addEventListener("change", coverTerminal);

// For what is left.
function dropBeside() {
  besideOf = null;
  element("files-beside").hidden = true;
  element("files-beside").querySelector(".news").textContent = "";
  closeBeside();
  element("beside").replaceChildren();
}
function closeBeside() {
  element("beside").hidden = true;
  element("files-beside").ariaExpanded = "false";
  coverTerminal();
}
// In a word, how uploads go while the place is closed.
function noteBeside({ name }, word) {
  if (word !== "done") isDoneSeen = false;
  else if (!element("beside").hidden) isDoneSeen = true;
  const news = word === "done" && isDoneSeen ? "" : word;
  const button = element("files-beside");
  setText(button.querySelector(".news"), news && `(${news})`);
  button.ariaLabel = `Files of ${name}${news && `, ${news}`}`;
}
const areMissing = (count) => (count === 1 ? "a file is missing" : `${count} files are missing`);
// After the page was loaded again nobody would know of them before the place is opened.
async function noteMissing(terminal) {
  const { length } = await takeUploadNotes(terminal.system.id);
  if (shown === terminal && besideOf !== terminal && length > 0) noteBeside(terminal.system, areMissing(length));
}
function openBeside() {
  const place = element("beside");
  place.hidden = false;
  element("files-beside").ariaExpanded = "true";
  if (element("files-beside").querySelector(".news").textContent === "(done)") noteBeside(shown.system, "done");
  if (besideOf !== shown) fillBeside(place, shown);
  element("beside-title").focus();
}
async function fillBeside(place, terminal) {
  besideOf = terminal;
  // Until another terminal is opened, or something else.
  const mine = {};
  listing = mine;
  const { system } = terminal;
  const path = `/api/systems/${encodeURIComponent(system.id)}`;
  place.replaceChildren();
  const head = added(place, "div", "", "beside-head");
  const title = added(head, "h2", "Files");
  title.id = "beside-title";
  title.tabIndex = -1;
  const own = added(head, "a", "In a tab of its own", "button");
  own.href = `/terminal#${partOfFiles(system.id)}`;
  own.target = `triple-c-${partOfFiles(system.id)}`;
  const close = addedButton(head, "Close", "", () => {
    closeBeside();
    goBackToTyping();
  });
  close.ariaLabel = "Close the files";
  const problem = addProblem(place);
  const beside = {
    // Where paths go: into the message that somebody writes, or else into the terminal.
    whereTo: () => (element("writing").clientHeight > 0 ? "message" : "terminal"),
    // Returns whether they are there.
    putPaths: (paths) => {
      const text = `${paths.join(" ")} `;
      const isForMessage = beside.whereTo() === "message";
      if (!isForMessage && !isOpen(terminal.socket)) {
        problem.textContent = "The terminal is not connected. Try again once it is.";
        return false;
      }
      problem.textContent = "";
      // Or nobody would see it.
      if (isOverTerminal()) closeBeside();
      if (isForMessage) writing.putIn(text);
      else {
        // As one that is pasted: a program can tell it from keys, and there is no Enter.
        terminal.term.paste(text);
        terminal.term.focus();
      }
      return true;
    },
    note: (word) => noteBeside(system, word),
    // For whoever does not see the button while the place is closed.
    tell: (text) => {
      if (element("beside").hidden) setText(element("pages-said"), `Files of ${system.name}: ${text}`);
    },
  };
  const load = async () => {
    const found = await lookAtSystem(path);
    if (listing !== mine || !found) return found;
    again.remove();
    const update = addFiles(place, found, path, beside);
    // What goes wrong is said by the terminal already.
    follow(mine, () => lookAtSystem(path).catch(() => null), update, isUnderWay);
    following.isSoon = isUnderWay(found);
    planLook();
    return found;
  };
  const again = addedButton(place, "Try again", "", () => once(again, "Loading", problem, "The files cannot be shown", load));
  again.click();
}
element("files-beside").addEventListener("click", () => {
  if (element("beside").hidden) return openBeside();
  closeBeside();
  goBackToTyping();
});

// A question or a menu over the page. The focus goes back to where it was, or `comeBack` sees to
// it if that is gone.
function openOver(title, className = "", comeBack = () => element("title").focus()) {
  const asker = document.activeElement;
  const dialog = added(document.body, "dialog", "", `confirm ${className}`.trim());
  const form = added(dialog, "form", "");
  const heading = added(form, "h2", "");
  added(heading, "bdi", title);
  dialog.ariaLabelledByElements = [heading];
  form.addEventListener("submit", (event) => event.preventDefault());
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (document.activeElement !== document.body) return;
    if (asker.isConnected) asker.focus();
    if (document.activeElement === document.body) comeBack();
  });
  return { dialog, form };
}

// Asks for a name. `run` gets it, and says with null that nobody is signed in. `goTo` then moves
// the focus to what has the name.
function askForName({ title, label, value, action, doing, failed, run, goTo }) {
  let given = value;
  const { dialog, form } = openOver(title, "naming", () => goTo(given));
  const input = addField(form, label, "input");
  input.autocomplete = "off";
  input.autocapitalize = "none";
  input.spellcheck = false;
  input.value = value;
  const problem = addProblem(form);
  const actions = added(form, "div", "", "actions");
  const submit = added(actions, "button", action, "primary");
  addedButton(actions, "Cancel", "", () => dialog.close());
  form.addEventListener("submit", async () => {
    if (!input.value) {
      problem.textContent = "Enter a name.";
      return input.focus();
    }
    if (input.value === value) return dialog.close();
    const name = input.value;
    if (!(await once(submit, doing, problem, failed, () => run(name)))) return;
    given = name;
    dialog.close();
    goTo(name);
  });
  dialog.showModal();
  input.focus();
  // Not what comes behind the last dot, which most people want to keep.
  const dot = value.lastIndexOf(".");
  input.setSelectionRange(0, dot > 0 ? dot : value.length);
}

// Returns what shows the state of the system as it is later. `beside` is for those beside a
// terminal: they are no part of the browser's history.
function addFiles(place, first, base, beside = null) {
  const mine = listing;
  const { id } = first;
  const files = `${base}/files`;
  let wasReady = false;
  // What is shown: the folder, with all of its entries that have come.
  let listed = null;
  let loads = 0;
  // The folder that is being asked for.
  let target = null;
  const isOpening = () => listed !== null && target !== null && target !== listed.path;
  // How much of each folder was shown.
  const counts = new Map();

  const section = added(place, "section", "", "files");
  const away = added(section, "div", "", "away");
  const state = added(away, "p", "", "state");
  state.role = "status";
  const why = added(away, "p", "", "none");
  const start = addedButton(away, "Start", "primary", () => {
    if (isTooSoon(start)) return;
    once(start, "Starting", awayProblem, "It was not started", () => changeAndLook("POST", `${base}/start`));
  });
  const awayProblem = addProblem(away);

  const whole = added(section, "div", "", "folder");
  const nav = added(whole, "nav", "");
  nav.ariaLabel = "Folder";
  const crumbs = added(nav, "ol", "", "crumbs");
  crumbs.role = "list";
  const bar = added(whole, "div", "", "actions");
  const upload = addedButton(bar, "Upload files", "primary", () => {
    // Another folder may be shown by the time that files are chosen.
    chosenFor = listed;
    input.click();
  });
  let chosenFor = null;
  const input = added(bar, "input", "");
  input.type = "file";
  input.multiple = true;
  input.hidden = true;
  input.ariaLabel = "Files to upload";
  const make = addedButton(bar, "New folder", "", () => {
    const into = listed;
    askForName({
      title: "New folder",
      label: "Name",
      value: "",
      action: "Create",
      doing: "Creating",
      failed: "The folder was not created",
      run: (name) => changed(plainly(change("POST", `${files}/folders`, { folder: into.path, name })), into),
      goTo: focusOn,
    });
  });
  const refresh = addedButton(bar, "Refresh", "", () => load(target ?? listed?.path ?? wanted, { least: isOpening() ? 0 : listed?.entries.length }));
  const places = added(bar, "span", "", "places");
  for (const [text, path] of PLACES) addedButton(places, text, "", () => load(path, { focus: "" })).ariaLabel = `Go to ${path}`;
  const limits = added(whole, "p", "", "hint");
  const costs = first.is_billed ? added(whole, "p", "What you download from a system at AWS costs a little for its traffic.", "hint") : null;
  if (costs) costs.hidden = true;
  const said = added(whole, "p", "", "none");
  said.role = "status";
  const problem = addProblem(whole);
  const table = added(whole, "table", "", "entries");
  table.role = "table";
  const head = added(added(table, "thead", ""), "tr", "");
  head.role = "row";
  for (const text of ["Name", "Size", "Changed", ""]) {
    const cell = added(head, "th", text);
    cell.scope = "col";
    cell.role = "columnheader";
    if (!text) added(cell, "span", "More", "unheard");
  }
  const body = added(table, "tbody", "");
  body.role = "rowgroup";
  const more = addedButton(whole, "Show more", "", () => goOn());
  const rest = added(whole, "p", "", "none");
  // Until it is known what can be done.
  upload.hidden = make.hidden = table.hidden = more.hidden = true;
  const uploads = addUploads(place, { id, files, ...beside }, (into) => {
    if (listed && into === listed.path && !isOpening()) load(into, { least: listed.entries.length });
  });
  const canChange = (folder) => Boolean(folder?.can_change && folder.allowed !== "download");
  const canUpload = () => canChange(listed);

  // The folder

  const askList = (path, from = 0) => change("POST", `${files}/list`, { path, from });
  const known = foldersOf(id);
  const folderOf = (step) => known.steps.find(([number]) => number === step)?.[1];
  let wanted = (beside ? null : folderOf(history.state?.step)) ?? known.last ?? FIRST_FOLDER;
  const here = { listing, url: location.href, step: history.state?.step, staysFrom: null, goBack: null };
  if (!beside) filesHere = here;

  const noteFolder = (path) => {
    known.last = path;
    if (!beside && folderOf(here.step) !== path) {
      here.step = Math.max(0, ...known.steps.map(([number]) => number)) + 1;
      known.steps.push([here.step, path]);
      known.steps.splice(0, known.steps.length - MOST_STEPS);
      // Not while somebody is asked about leaving: that is another address.
      if (location.href === here.url) {
        if (listed) history.pushState(stepOfFiles(), "");
        else history.replaceState(stepOfFiles(), "");
      }
    }
    fileNames.keep(folderKey(id), JSON.stringify(known));
  };
  here.goBack = () => {
    const question = [...document.querySelectorAll("dialog[open]")].at(-1);
    const isAway = location.href !== here.url;
    if (question || isOpening()) {
      if (question) question.close();
      else stopOpening();
      if (isAway) here.staysFrom = location.href;
      history.pushState(stepOfFiles(), "", here.url);
      return;
    }
    if (isAway) return;
    here.step = history.state?.step;
    const path = folderOf(here.step) ?? FIRST_FOLDER;
    if (listed && path === listed.path) return;
    const above = path === "/" ? "/" : `${path}/`;
    const from = listed?.path.startsWith(above) ? listed.path.slice(above.length).split("/")[0] : "";
    load(path, { focus: from, least: counts.get(path) });
  };
  const stopOpening = () => {
    loads += 1;
    patience.stop();
    wanted = listed.path;
    endLoad();
  };
  const endLoad = () => {
    target = null;
    table.classList.remove("is-left");
    whole.ariaBusy = null;
    setText(said, "");
  };

  // Shows a folder, with at least so many of its entries if it has them. `focus` is the name of
  // what gets the focus then, or "" for the first. Returns the code of what went wrong, if any.
  const load = async (path, { least = 0, focus = null, isQuiet = false } = {}) => {
    loads += 1;
    const number = loads;
    target = path;
    table.classList.toggle("is-left", isOpening());
    problem.textContent = "";
    setText(said, "Loading.");
    whole.ariaBusy = "true";
    let failure = null;
    let found = null;
    const asked = fileNames.asking();
    try {
      found = await askList(path);
      while (found && found.next !== null && found.entries.length < least && number === loads && listing === mine) {
        const next = await askList(path, found.next);
        // What came does not belong together. The first part does.
        if (!next || next.version !== found.version) break;
        found = { ...next, entries: [...found.entries, ...next.entries] };
      }
    } catch (error) {
      failure = error;
    }
    if (listing !== mine || number !== loads) return null;
    const hasWaited = patience.isWaiting();
    if (failure && patience.goesOn(failure)) {
      wanted = path;
      setText(said, "The workspace of the system is still starting. Its files come by themselves then.");
      return null;
    }
    if (hasWaited) patience.stop();
    endLoad();
    if (found) {
      const had = section.contains(document.activeElement) ? nameOf(document.activeElement) : null;
      fileNames.allow(asked);
      noteFolder(found.path);
      listed = found;
      wanted = found.path;
      draw(focus ?? had);
      return null;
    }
    // Nobody is signed in.
    if (!failure) return null;
    if (failure.code === "not_connected" || failure.code === "shut") lookAgain();
    const isPassing = !failure.code && (failure.status === 0 || failure.status >= 500);
    if (!isQuiet) problem.textContent = `${sentence(failure.message)}${isPassing ? " Press Refresh in a moment." : ""}`;
    // Of one that is gone, there is still a way from here.
    if (!listed) drawCrumbs(path, null);
    return failure.code ?? "failed";
  };
  const patience = addPatience(() => load(wanted), () => listing === mine);

  const goOn = async () => {
    if (isOpening()) return;
    const [was, number] = [listed, loads];
    await once(more, "Loading", problem, "The rest cannot be shown", async () => {
      const next = await plainly(askList(was.path, was.next), true);
      if (!next || listing !== mine || listed !== was || number !== loads) return next;
      if (next.version !== was.version) {
        await load(was.path, { least: was.next + 1 });
        return next;
      }
      const at = was.entries.length;
      listed = { ...next, entries: [...was.entries, ...next.entries] };
      next.entries.forEach(addEntry);
      drawEnd();
      goTo(body.rows[at]);
      return next;
    });
  };

  // Shows a folder again once something was changed in it, if it is still the one that is shown.
  // Returns what the service said.
  const changed = async (change, { path, shown }) => {
    const showAgain = async () => {
      if (listed?.path === path && !isOpening()) await load(path, { least: listed.entries.length });
      else setText(said, `This was done in ${shown}.`);
    };
    let answer = null;
    try {
      answer = await change;
    } catch (error) {
      // It may have been done all the same.
      if (error.isUnknown && listed?.path === path && !isOpening()) showAgain();
      throw error;
    }
    if (answer && listing === mine) await showAgain();
    return answer;
  };

  const drawCrumbs = (path, shown) => {
    crumbs.replaceChildren();
    // The two have their slashes at the same places. A slash alone says little to most people.
    const names = (shown ?? path).split("/");
    const parts = path === "/" ? [""] : path.split("/");
    parts.forEach((part, at) => {
      const item = added(crumbs, "li", "");
      const to = parts.slice(0, at + 1).join("/") || "/";
      const from = parts[at + 1];
      const button = addedButton(item, "", "crumb", () => load(to, { focus: from ?? "", least: counts.get(to) }));
      added(button, "bdi", at === 0 ? "Top folder" : names[at]);
      if (at === parts.length - 1) button.ariaCurrent = "page";
    });
  };

  const nameOf = (one) => one.closest("tr[data-name]")?.dataset.name ?? null;
  // One row can be reached with Tab, and the arrows lead to the others.
  const goTo = (row, isMore = false) => {
    if (!row) return;
    for (const one of body.querySelectorAll('[tabindex="0"]')) one.tabIndex = -1;
    for (const one of row.querySelectorAll("button")) one.tabIndex = 0;
    row.querySelector(isMore ? ".more-of" : ".entry").focus();
  };

  const draw = (focus) => {
    drawCrumbs(listed.path, listed.shown);
    body.replaceChildren();
    listed.entries.forEach(addEntry);
    filesDrawnAt = performance.now();
    upload.hidden = !canUpload();
    make.hidden = !canUpload();
    if (costs) costs.hidden = listed.allowed === "upload";
    setText(limits, whatIsNot());
    drawEnd();
    for (const one of body.rows[0]?.querySelectorAll("button") ?? []) one.tabIndex = 0;
    if (focus === null) return;
    focusOn(focus);
  };
  // What is called so, or else the first.
  const focusOn = (name) => {
    const rows = [...body.rows];
    const row = rows.find((one) => one.dataset.name === name || one.dataset.shown === name) ?? rows[0];
    if (row) goTo(row);
    else (crumbs.querySelector("[aria-current]") ?? element("title")).focus();
  };
  const whatIsNot = () => {
    if (listed.allowed === "download") return "The settings let files be viewed and downloaded here, and nothing be changed.";
    const names = listed.allowed === "upload" ? "The settings let files be uploaded here, and nothing be viewed or downloaded. " : "";
    const isOurs = PLACES.some(([, one]) => `${listed.path}/`.startsWith(`${one}/`)) || `${listed.path}/`.startsWith("/tmp/");
    if (listed.can_change) return names.trim();
    return `${names}${isOurs ? "You may not write in this folder." : "Here nothing can be changed: only in /workspace, /home/claude and /tmp."}`;
  };
  const drawEnd = () => {
    counts.set(listed.path, listed.entries.length);
    more.hidden = listed.next === null;
    table.hidden = listed.entries.length === 0;
    const texts = [];
    if (listed.entries.length === 0) texts.push("This folder is empty.");
    if (listed.next !== null) texts.push(`${listed.entries.length.toLocaleString("en")} are shown.`);
    else if (!listed.are_all) texts.push(`Only the first ${listed.entries.length.toLocaleString("en")} are shown. Use a terminal for the others.`);
    setText(rest, texts.join(" "));
  };

  // What each row is. An entry knows the folder it is in, and all that is done to it later is
  // done there, whatever is shown by then.
  const entries = new WeakMap();
  const addEntry = (found) => {
    const entry = { ...found, from: listed, path: inFolder(listed.path, found.name) };
    const { kind, name, shown, size, changed: at, to } = entry;
    const row = added(body, "tr", "");
    entries.set(row, entry);
    row.role = "row";
    row.dataset.name = name;
    row.dataset.shown = shown;
    const cell = (text, className) => {
      const one = added(row, "td", text, className);
      one.role = "cell";
      return one;
    };
    const what = kind === "link" ? `link to ${to || "somewhere"}` : KIND_NAMES.get(kind);
    const press = (does) => (event) => {
      if (isOpening() || (event.detail > 0 && performance.now() - filesDrawnAt < DRAWN)) return;
      goTo(row, event.currentTarget !== open);
      does(entry);
    };
    const open = addedButton(cell("", "of-name"), "", "entry", press(openEntry));
    open.dataset.kind = kind === "link" && entry.leads_to === "folder" ? "folder" : kind;
    open.tabIndex = -1;
    const words = added(open, "span", "");
    added(words, "bdi", shown);
    if (kind === "link") added(words, "span", `leads to ${to || "somewhere"}`, "leads");
    open.ariaLabel = kind === "file" ? shown : `${shown}, ${what}`;
    cell(size === null || kind !== "file" ? "" : sizeOf(size), "of-size");
    cell(at ? moment(at) : "", "of-time");
    const button = addedButton(cell("", "of-more"), "\u22ef", "more-of", press(showEntry));
    button.ariaLabel = `More for ${shown}`;
    button.ariaHasPopup = "dialog";
    button.tabIndex = -1;
  };

  body.addEventListener("keydown", (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const row = event.target.closest("tr");
    const isMore = event.target.matches(".more-of");
    const go = (to, isThere = isMore) => {
      event.preventDefault();
      goTo(to, isThere);
    };
    switch (event.key) {
      case "ArrowDown":
        return go(row.nextElementSibling);
      case "ArrowUp":
        return go(row.previousElementSibling);
      case "ArrowRight":
        return go(row, true);
      case "ArrowLeft":
        return go(row, false);
      case "Home":
        return go(body.rows[0]);
      case "End":
        return go(body.rows[body.rows.length - 1]);
      case "F2":
        event.preventDefault();
        if (canUpload() && !isOpening()) askForNew(entries.get(row));
    }
  });

  // What is in a folder

  const openEntry = async (entry) => {
    const kind = entry.kind === "link" ? (entry.leads_to ?? "unknown") : entry.kind;
    if (kind !== "folder" && kind !== "unknown") return showEntry(entry);
    // Only trying tells what it is.
    const why = await load(entry.path, { focus: "", isQuiet: kind === "unknown" });
    if (kind !== "unknown" || !why) return;
    if (why === "no_folder") return showEntry(entry);
    problem.textContent =
      why === "gone" && entry.kind === "link"
        ? `There is nothing where the link ${entry.shown} leads.`
        : `${entry.shown} cannot be opened. It may be on a disk that does not answer.`;
  };

  const askForNew = (entry) => {
    askForName({
      title: `Rename ${entry.shown}`,
      label: "New name",
      value: entry.shown,
      action: "Rename",
      doing: "Renaming",
      failed: "It was not renamed",
      run: (name) => changed(plainly(change("POST", `${files}/rename`, { folder: entry.from.path, name: entry.name, new: name })), entry.from),
      goTo: focusOn,
    });
  };

  const startDownload = ({ url, name }) => {
    const link = added(document.body, "a", "");
    link.href = url;
    link.download = name;
    link.click();
    link.remove();
  };

  // Of a zip only the browser knows how far it is, and whether it broke off.
  const whatComes = ({ name, count, size, left }, isWithout) => {
    const out = Object.values(left).reduce((sum, one) => sum + one, 0);
    const parts = [
      `Your browser downloads ${name} now: ${count.toLocaleString("en")} ${count === 1 ? "file or folder" : "files and folders"} with ${sizeOf(size)}, which are packed on the way.`,
      left.not_allowed ? `${left.not_allowed.toLocaleString("en")} of what is in it you may not read.` : "",
      out > 0 || isWithout ? `What is left out, such as links, is named in a list in the zip.` : "",
      "If your browser says that it failed, nothing of it can be used: download it anew.",
    ];
    return parts.filter(Boolean).join(" ");
  };

  // Of a folder that is too large for a zip. The last is null if the most is in a folder.
  const whereMost = ({ largest, largest_can_come_alone: canComeAlone }) => {
    if (typeof canComeAlone !== "boolean") return `Most of it is in ${largest}`;
    const rest = canComeAlone ? "can be downloaded by itself" : "is too large to be downloaded here";
    return `The largest in it is the file ${largest}, which ${rest}`;
  };

  // What can be done with one of them.
  const showEntry = (entry) => {
    const { kind, shown, size, changed: at, to, path, from } = entry;
    const { dialog, form } = openOver(shown, "entry-menu", () => focusOn(entry.name));
    const leads = entry.leads_to ?? "unknown";
    const isFile = ["file", "unknown"].includes(kind === "link" ? leads : kind);
    const about = [
      kind === "link" ? `A link to ${to || "somewhere"}.` : "",
      kind === "other" ? "This is a device or the like, not a file, so nothing can be shown of it." : "",
      kind === "file" && size !== null ? `${sizeOf(size)}.` : "",
      at ? `Changed ${moment(at)}.` : "",
    ];
    added(form, "p", about.filter(Boolean).join(" "), "seen");
    const isAllowed = from.allowed === "allowed" || from.allowed === "download";
    const isPicture = PICTURES.test(shown);
    const most = isPicture ? MOST_PICTURE : MOST_TEXT;
    const isShowable = kind !== "file" || size === null || size <= most;
    const warning = added(form, "p", "", "why");
    warning.role = "status";
    const isFolder = (kind === "link" ? leads : kind) === "folder";
    if ((isFile || isFolder) && !isAllowed) {
      added(form, "p", `The settings do not let it be ${isFolder ? "" : "viewed or "}downloaded here.`, "hint");
    }
    const trouble = addProblem(form);
    const actions = added(form, "div", "", "actions");
    let askedAt = -Infinity;
    // One question before the first of the two.
    const isMeant = (button) => {
      if (isTooSoon(button, askedAt)) return false;
      if (!entry.looks_secret || warning.textContent) return true;
      warning.textContent = LOOKS_SECRET;
      for (const one of [view, get]) one.textContent = `${one.textContent} all the same`;
      askedAt = performance.now();
      return false;
    };
    const view = addedButton(actions, "View", "primary", async () => {
      if (!isMeant(view)) return;
      let shows = null;
      const run = async () => {
        const found = await plainly(change("POST", `${files}/download`, { path }), true);
        if (found) shows = await contentOf(found, isPicture, most).catch((error) => {
          isTooLarge = Boolean(error.isTooLarge);
          throw error;
        });
        return found;
      };
      let isTooLarge = false;
      if (!(await once(view, "Loading", trouble, "It cannot be shown", run)) || !dialog.open) {
        if (!isTooLarge) return;
        view.hidden = true;
        if (document.activeElement === document.body || document.activeElement === view) get.focus();
        return;
      }
      dialog.close();
      showContent(shown, shows, () => showEntry(entry));
    });
    const get = addedButton(actions, "Download", isShowable ? "" : "primary", async () => {
      if (!isMeant(get)) return;
      let found = null;
      const run = async () => (found = await plainly(change("POST", `${files}/download`, { path }), true));
      if (!(await once(get, "Preparing", trouble, "It cannot be downloaded", run)) || !dialog.open) return;
      dialog.close();
      startDownload(found);
      setText(said, `Your browser downloads ${shown} now. You can go on here meanwhile.`);
    });
    const pack = addedButton(actions, "Download as .zip", "primary", async () => {
      let found = null;
      const run = async () => {
        try {
          return (found = await plainly(change("POST", `${files}/zip`, { path }), true));
        } catch (error) {
          if (error.largest) error.message += `. ${whereMost(error)}`;
          throw error;
        }
      };
      if (!(await once(pack, "Counting", trouble, "It cannot be downloaded", run)) || !dialog.open) return;
      const starts = (url, isWithout) => {
        dialog.close();
        startDownload({ url, name: found.name });
        setText(said, whatComes(found, isWithout));
      };
      const count = found.secrets.length + found.more_secrets;
      // Without what is written there only now: nobody was asked about that.
      if (count === 0) return starts(found.url_without_secrets, false);
      warning.textContent =
        `${count === 1 ? "By its name or folder, one file" : `By their names or folders, ${count.toLocaleString("en")} files`} in it may have a key or a password in ` +
        `${count === 1 ? "it" : "them"}. A download leaves a copy on this device.`;
      const names = document.createElement("ul");
      names.className = "secret-names";
      for (const name of found.secrets) added(names, "li", name);
      if (found.more_secrets) added(names, "li", `and ${found.more_secrets.toLocaleString("en")} more`);
      warning.after(names);
      const askedAt = performance.now();
      const choices = [
        ["Leave them out", "primary", () => starts(found.url_without_secrets, true)],
        ["Download all of it", "", () => starts(found.url, false)],
      ].map(([text, className, act]) => {
        const button = addedButton(actions, text, className, () => isTooSoon(button, askedAt) || act());
        return button;
      });
      pack.hidden = true;
      rename.hidden = true;
      actions.prepend(...choices);
      choices[0].focus();
    });
    pack.hidden = !(isFolder && isAllowed);
    view.hidden = !(isFile && isAllowed && isShowable);
    get.hidden = !(isFile && isAllowed);
    if (isFile && isAllowed && !isShowable) {
      added(form, "p", `It is too large to be shown here, where at most ${amount(most)} are.`, "hint");
    }
    form.append(trouble, actions);
    const typed = beside ? typedPath(path) : null;
    if (typed) {
      addedButton(actions, `Put the path into the ${beside.whereTo()}`, "", () => {
        dialog.close();
        beside.putPaths([typed]);
      });
    }
    const rename = addedButton(actions, "Rename", "", () => {
      dialog.close();
      askForNew(entry);
    });
    rename.hidden = !canChange(from);
    addedButton(actions, "Close", "", () => dialog.close());
    dialog.showModal();
    [...actions.children].find((one) => !one.hidden).focus();
  };

  // Files from here

  const isWithFiles = ({ dataTransfer }) => [...(dataTransfer?.types ?? [])].includes("Files");
  const take = (some, into) => {
    if (some.length > 0) uploads.add([...some], into);
  };
  input.addEventListener("change", () => {
    take(input.files, chosenFor ?? listed);
    // So that the same one can be chosen again.
    input.value = "";
  });
  // On all of the page, or the browser would show a file that misses the place for it. Beside a
  // terminal only the list takes them, and a message to Claude those that are pictures.
  const isMine = ({ target }) => !beside || place.contains(target);
  const drops = {
    dragover: (event) => {
      if (!isWithFiles(event)) return;
      if (!isMine(event)) section.classList.remove("is-over");
      if (event.defaultPrevented) return;
      event.preventDefault();
      const isFree = isMine(event) && canUpload() && !document.querySelector("dialog[open]");
      event.dataTransfer.dropEffect = isFree ? "copy" : "none";
      section.classList.toggle("is-over", isFree);
    },
    dragleave: ({ relatedTarget }) => {
      if (!relatedTarget) section.classList.remove("is-over");
    },
    drop: (event) => {
      section.classList.remove("is-over");
      if (!isWithFiles(event) || event.defaultPrevented) return;
      event.preventDefault();
      if (!isMine(event) || !canUpload() || document.querySelector("dialog[open]")) return;
      const items = [...event.dataTransfer.items].filter(({ kind }) => kind === "file");
      const isFolder = (item) => item.webkitGetAsEntry?.()?.isDirectory;
      const some = items.filter((item) => !isFolder(item)).map((item) => item.getAsFile());
      problem.textContent = items.some(isFolder) ? "A folder cannot be uploaded as it is. Pack it into one file first, such as a zip." : "";
      take(some.filter(Boolean), listed);
    },
  };
  for (const [kind, act] of Object.entries(drops)) {
    const listen = (event) => {
      if (listing !== mine) return window.removeEventListener(kind, listen);
      act(event);
    };
    window.addEventListener(kind, listen);
  }

  // The system

  const update = (system) => {
    const now = stateOf(system);
    const isReady = isUsable(system);
    const hasFocus = away.contains(document.activeElement);
    away.hidden = isReady;
    whole.hidden = !isReady && !listed;
    state.dataset.state = now;
    setText(state, STATES.get(now) ?? now);
    const isOff = now === "stopped" && system.size && !system.is_shut_out && !system.is_lost;
    const price = system.is_billed ? ` ${COSTS_WHILE_ON}` : "";
    setText(why, isOff ? `Start the system to see its files. They are kept while it is off.${price}` : advice({ ...system, state: now }, true));
    start.hidden = !isOff || isAtSnapshot(system) || isUpdating(system);
    if (hasFocus && (isReady || start.hidden)) element("title").focus();
    if (isReady && !wasReady && !listed) firstLoad();
    wasReady = isReady;
    if (isReady) uploads.goOn();
  };
  // The folder that was shown last may be gone.
  const firstLoad = async () => {
    const why = await load(wanted, { isQuiet: wanted !== FIRST_FOLDER });
    if (why && wanted !== FIRST_FOLDER && listing === mine) await load((wanted = FIRST_FOLDER));
  };
  update(first);
  return update;
}

// The width and the height that a picture says it has, before anything of it is unpacked. Null if
// it is none of the kinds that are shown here.
function sidesOf(view) {
  const text = (at, length) => String.fromCharCode(...new Uint8Array(view.buffer, at, length));
  try {
    if (text(1, 3) === "PNG") return [view.getUint32(16), view.getUint32(20)];
    if (text(0, 3) === "GIF") return sidesOfGif(view);
    if (text(0, 4) === "RIFF" && text(8, 4) === "WEBP") return sidesOfWebp(view, text(12, 4));
    if (view.getUint16(0) === 0xffd8) return sidesOfJpeg(view);
  } catch (error) {
    // It ends too soon.
    if (!(error instanceof RangeError)) throw error;
  }
  return null;
}
// Its first picture may be larger than the whole says.
function sidesOfGif(view) {
  const colours = (flags) => (flags & 0x80 ? 3 * 2 ** ((flags & 7) + 1) : 0);
  const sides = [view.getUint16(6, true), view.getUint16(8, true)];
  let at = 13 + colours(view.getUint8(10));
  while (view.getUint8(at) === 0x21) {
    at += 2;
    while (view.getUint8(at) > 0) at += 1 + view.getUint8(at);
    at += 1;
  }
  if (view.getUint8(at) !== 0x2c) return null;
  return sides.map((side, one) => Math.max(side, view.getUint16(at + 1 + 2 * one, true) + view.getUint16(at + 5 + 2 * one, true)));
}
function sidesOfWebp(view, kind) {
  const three = (at) => view.getUint16(at, true) + (view.getUint8(at + 2) << 16);
  if (kind === "VP8X") return [three(24) + 1, three(27) + 1];
  if (kind === "VP8 ") return [view.getUint16(26, true) & 0x3fff, view.getUint16(28, true) & 0x3fff];
  if (kind !== "VP8L") return null;
  const bits = view.getUint32(21, true);
  return [(bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1];
}
function sidesOfJpeg(view) {
  for (let at = 2; ; ) {
    if (view.getUint8(at) !== 0xff) return null;
    const kind = view.getUint8(at + 1);
    // One that only fills, and those without a length.
    if (kind === 0xff) at += 1;
    else if (kind === 0x01 || (kind >= 0xd0 && kind <= 0xd7)) at += 2;
    else if (kind >= 0xc0 && kind <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(kind)) return [view.getUint16(at + 7), view.getUint16(at + 5)];
    else at += 2 + view.getUint16(at + 2);
  }
}

// What is in a file, for people: a text, or a picture that is drawn.
async function contentOf({ url, size }, isPicture, most) {
  if (size > most) throw new Error(`it is too large, since at most ${amount(most)} are shown here`);
  const signal = AbortSignal.timeout(LONGEST_CHANGE);
  const response = await fetch(url, { cache: "no-store", signal, headers: asMyself() }).catch(() => null);
  const blob = response?.ok ? await response.blob().catch(() => null) : null;
  if (!blob) {
    const answer = await response?.json().catch(() => null);
    throw new Error(answer?.error ?? "it did not arrive as a whole");
  }
  if (isPicture) {
    const [width, height] = sidesOf(new DataView(await blob.arrayBuffer())) ?? [0, 0];
    if (width * height > MOST_PIXELS) {
      const sides = `${width.toLocaleString("en")} by ${height.toLocaleString("en")}`;
      const why = `it has ${sides} pixels. At most ${MOST_PIXELS / 1e6} million are shown here, since a phone may have no memory for more. Download it instead`;
      throw Object.assign(new Error(why), { isTooLarge: true });
    }
    if (width * height === 0) throw new Error("it is no picture that this browser knows");
    const picture = await createImageBitmap(blob).catch(() => null);
    if (!picture) throw new Error("it is no picture that this browser knows");
    return { picture };
  }
  const bytes = new Uint8Array(await blob.arrayBuffer());
  if (bytes.includes(0)) throw new Error("it is no text. Download it instead");
  const text = new TextDecoder().decode(bytes);
  return { text: marked(text.replace(/\r\n/g, "\n")) };
}

function showContent(name, { text, picture }, goBack) {
  const { dialog, form } = openOver(name, "viewer");
  const inside = added(form, "div", "", "content");
  // So that the arrows scroll in it.
  inside.tabIndex = 0;
  inside.role = "region";
  inside.ariaLabel = "What is in it";
  if (picture) {
    const canvas = added(inside, "canvas", "");
    const scale = Math.min(1, LONGEST_DRAWN / Math.max(picture.width, picture.height));
    canvas.width = Math.max(1, Math.round(picture.width * scale));
    canvas.height = Math.max(1, Math.round(picture.height * scale));
    canvas.getContext("2d").drawImage(picture, 0, 0, canvas.width, canvas.height);
    canvas.role = "img";
    canvas.ariaLabel = `${name}, ${picture.width} by ${picture.height} pixels`;
    picture.close();
  } else {
    added(inside, "pre", text || "This file is empty.", text ? "" : "none");
  }
  const actions = added(form, "div", "", "actions");
  addedButton(actions, "Close", "primary", () => dialog.close());
  addedButton(actions, "More", "", () => {
    dialog.close();
    goBack();
  }).ariaLabel = `More for ${name}`;
  dialog.showModal();
  inside.focus();
}
