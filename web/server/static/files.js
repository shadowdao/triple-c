"use strict";

// The files of a system (#files=ID): what is in a folder, and what can be done with it. The
// folder is not in the address, which others can see; only this tab keeps it. What is shown is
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
const PICTURES = /\.(png|jpe?g|gif|webp)$/i;
// The longest side of a picture as it is drawn, in pixels.
const LONGEST_DRAWN = 4096;
// Names behind which a key or a password may be.
const SECRETS = /^\.env|^\.netrc$|^\.git-credentials$|^\.?credentials|^id_(?!.*\.pub$)|\.(pem|key|p12|pfx|kdbx)$/i;
const LOOKS_SECRET =
  "Its name looks as if there were a key or a password in it. Whoever sees your screen would see it, and a download leaves a copy on this device.";
// After a list was drawn, the second half of a double click opens nothing in it.
const DRAWN = 500;
let filesDrawnAt = -Infinity;

const KIND_NAMES = new Map([
  ["folder", "folder"],
  ["file", "file"],
  ["link", "link"],
  ["other", "no ordinary file"],
  ["unknown", "not known what it is"],
]);

const folderKey = (id) => `files:${id}`;
const inFolder = (path, name) => `${path === "/" ? "" : path}/${name}`;
const isUsable = (system) => stateOf(system) === "running" && system.connected;
const partOfFiles = (id) => `files=${encodeURIComponent(id)}`;

// The link to them, at a system and at a terminal. In a tab of their own, uploads go on while
// somebody works in the terminal.
function leadToFiles(link, { id, name }) {
  link.href = `/terminal#${partOfFiles(id)}`;
  link.target = hasTabs() ? `triple-c-${partOfFiles(id)}` : "";
  link.ariaLabel = `Files of ${name}`;
  link.ariaDescription = inTab();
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
  const { dialog, form } = openOver(title, "", () => goTo(given));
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

// Returns what shows the state of the system as it is later.
function addFiles(place, first, base) {
  const mine = listing;
  const { id } = first;
  const files = `${base}/files`;
  let wasReady = false;
  // What is shown: the folder, with all of its entries that have come.
  let listed = null;
  let loads = 0;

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
  const upload = addedButton(bar, "Upload files", "primary", () => input.click());
  const input = added(bar, "input", "");
  input.type = "file";
  input.multiple = true;
  input.hidden = true;
  input.ariaLabel = "Files to upload";
  const make = addedButton(bar, "New folder", "", () => {
    const into = listed.path;
    askForName({
      title: "New folder",
      label: "Name",
      value: "",
      action: "Create",
      doing: "Creating",
      failed: "The folder was not created",
      run: (name) => changed(change("POST", `${files}/folders`, { folder: into, name }), into),
      goTo: focusOn,
    });
  });
  const refresh = addedButton(bar, "Refresh", "", () => load(listed?.path ?? wanted, { least: listed?.entries.length }));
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
  const uploads = addUploads(place, { id, files }, (into) => {
    if (listed && into === listed.path) load(into, { least: listed.entries.length });
  });
  const canUpload = () => Boolean(listed?.can_change && listed.allowed !== "download");

  // The folder

  const askList = (path, from = 0) => change("POST", `${files}/list`, { path, from });
  let wanted = sessionStorage.getItem(folderKey(id)) ?? FIRST_FOLDER;

  // Shows a folder, with at least so many of its entries if it has them. `focus` is the name of
  // what gets the focus then, or "" for the first. Returns the code of what went wrong, if any.
  const load = async (path, { least = 0, focus = null, isQuiet = false } = {}) => {
    loads += 1;
    const number = loads;
    problem.textContent = "";
    setText(said, "Loading.");
    whole.ariaBusy = "true";
    let failure = null;
    let found = null;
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
    whole.ariaBusy = null;
    setText(said, "");
    if (found) {
      const had = section.contains(document.activeElement) ? nameOf(document.activeElement) : null;
      listed = found;
      wanted = found.path;
      sessionStorage.setItem(folderKey(id), wanted);
      draw(focus ?? had);
      return null;
    }
    // Nobody is signed in.
    if (!failure) return null;
    if (failure.code === "not_connected" || failure.code === "shut") lookAgain();
    if (!isQuiet) problem.textContent = sentence(failure.message);
    // Of one that is gone, there is still a way from here.
    if (!listed) drawCrumbs(path, null);
    return failure.code ?? "failed";
  };
  const patience = addPatience(() => load(wanted), () => listing === mine);

  const goOn = async () => {
    const [was, number] = [listed, loads];
    await once(more, "Loading", problem, "The rest cannot be shown", async () => {
      const next = await askList(was.path, was.next);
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

  // Shows it again once something was changed in it. Returns what the service said.
  const changed = async (change, folder) => {
    let answer = null;
    try {
      answer = await change;
    } catch (error) {
      // It may have been done all the same.
      if (error.isUnknown) load(folder, { least: listed?.entries.length });
      throw error;
    }
    if (answer && listing === mine) await load(folder, { least: listed?.entries.length });
    return answer;
  };

  const drawCrumbs = (path, shown) => {
    crumbs.replaceChildren();
    // The two have their slashes at the same places.
    const names = (shown ?? path).split("/");
    const parts = path === "/" ? [""] : path.split("/");
    parts.forEach((part, at) => {
      const item = added(crumbs, "li", "");
      const target = parts.slice(0, at + 1).join("/") || "/";
      const from = parts[at + 1];
      const button = addedButton(item, "", "crumb", () => load(target, { focus: from ?? "" }));
      added(button, "bdi", at === 0 ? "/" : names[at]);
      if (at === 0) button.ariaLabel = "The root folder";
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
    more.hidden = listed.next === null;
    table.hidden = listed.entries.length === 0;
    const texts = [];
    if (listed.entries.length === 0) texts.push("This folder is empty.");
    if (listed.next !== null) texts.push(`${listed.entries.length.toLocaleString("en")} are shown.`);
    else if (!listed.are_all) texts.push(`Only the first ${listed.entries.length.toLocaleString("en")} are shown. Use a terminal for the others.`);
    setText(rest, texts.join(" "));
  };

  const addEntry = (entry) => {
    const { kind, name, shown, size, changed: at, to } = entry;
    const row = added(body, "tr", "");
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
      if (event.detail > 0 && performance.now() - filesDrawnAt < DRAWN) return;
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
    cell(size === null || kind !== "file" ? "" : amount(size), "of-size");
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
        if (canUpload()) askForNew(listed.entries.find(({ name }) => name === row.dataset.name));
    }
  });

  // What is in a folder

  const openEntry = async (entry) => {
    const kind = entry.kind === "link" ? (entry.leads_to ?? "unknown") : entry.kind;
    if (kind !== "folder" && kind !== "unknown") return showEntry(entry);
    // Only trying tells what it is.
    const why = await load(inFolder(listed.path, entry.name), { focus: "", isQuiet: kind === "unknown" });
    if (kind !== "unknown" || !why) return;
    if (why === "no_folder") return showEntry(entry);
    problem.textContent =
      why === "gone" && entry.kind === "link"
        ? `There is nothing where the link ${entry.shown} leads.`
        : `${entry.shown} cannot be opened. It may be on a disk that does not answer.`;
  };

  const askForNew = (entry) => {
    const folder = listed.path;
    askForName({
      title: `Rename ${entry.shown}`,
      label: "New name",
      value: entry.shown,
      action: "Rename",
      doing: "Renaming",
      failed: "It was not renamed",
      run: (name) => changed(change("POST", `${files}/rename`, { folder, name: entry.name, new: name }), folder),
      goTo: focusOn,
    });
  };

  // What can be done with one of them.
  const showEntry = (entry) => {
    const { kind, shown, size, changed: at, to } = entry;
    const path = inFolder(listed.path, entry.name);
    const { dialog, form } = openOver(shown, "entry-menu", () => focusOn(entry.name));
    const leads = entry.leads_to ?? "unknown";
    const isFile = ["file", "unknown"].includes(kind === "link" ? leads : kind);
    const about = [
      kind === "link" ? `A link to ${to || "somewhere"}.` : "",
      kind === "other" ? "This is no ordinary file, so nothing can be shown of it." : "",
      kind === "file" && size !== null ? `${amount(size)}.` : "",
      at ? `Changed ${moment(at)}.` : "",
    ];
    added(form, "p", about.filter(Boolean).join(" "), "seen");
    const isAllowed = listed.allowed === "allowed" || listed.allowed === "download";
    const isPicture = PICTURES.test(shown);
    const most = isPicture ? MOST_PICTURE : MOST_TEXT;
    const isShowable = kind !== "file" || size === null || size <= most;
    const warning = added(form, "p", "", "why");
    warning.role = "status";
    if (isFile && !isAllowed) added(form, "p", "The settings do not let it be viewed or downloaded here.", "hint");
    const trouble = addProblem(form);
    const actions = added(form, "div", "", "actions");
    let askedAt = -Infinity;
    // One question before the first of the two.
    const isMeant = (button) => {
      if (isTooSoon(button, askedAt)) return false;
      if (!SECRETS.test(shown) || warning.textContent) return true;
      warning.textContent = LOOKS_SECRET;
      for (const one of [view, get]) one.textContent = `${one.textContent} all the same`;
      askedAt = performance.now();
      return false;
    };
    const view = addedButton(actions, "View", "primary", async () => {
      if (!isMeant(view)) return;
      let shows = null;
      const run = async () => {
        const found = await change("POST", `${files}/download`, { path });
        if (found) shows = await contentOf(found, isPicture, most);
        return found;
      };
      if (!(await once(view, "Loading", trouble, "It cannot be shown", run)) || !dialog.open) return;
      dialog.close();
      showContent(shown, shows, () => showEntry(entry));
    });
    const get = addedButton(actions, "Download", isShowable ? "" : "primary", async () => {
      if (!isMeant(get)) return;
      let found = null;
      const run = async () => (found = await change("POST", `${files}/download`, { path }));
      if (!(await once(get, "Preparing", trouble, "It cannot be downloaded", run)) || !dialog.open) return;
      dialog.close();
      const link = added(document.body, "a", "");
      link.href = found.url;
      link.download = found.name;
      link.click();
      link.remove();
      setText(said, `Your browser downloads ${shown} now. You can go on here meanwhile.`);
    });
    view.hidden = !(isFile && isAllowed && isShowable);
    get.hidden = !(isFile && isAllowed);
    if (isFile && isAllowed && !isShowable) {
      added(form, "p", `It is too large to be shown here, where at most ${amount(most)} are.`, "hint");
    }
    form.append(trouble, actions);
    const rename = addedButton(actions, "Rename", "", () => {
      dialog.close();
      askForNew(entry);
    });
    rename.hidden = !canUpload();
    addedButton(actions, "Close", "", () => dialog.close());
    dialog.showModal();
    [...actions.children].find((one) => !one.hidden).focus();
  };

  // Files from here

  const isWithFiles = ({ dataTransfer }) => [...(dataTransfer?.types ?? [])].includes("Files");
  const take = (some) => {
    if (some.length > 0) uploads.add([...some], listed);
  };
  input.addEventListener("change", () => {
    take(input.files);
    // So that the same one can be chosen again.
    input.value = "";
  });
  // On all of the page, or the browser would show a file that misses the place for it.
  const drops = {
    dragover: (event) => {
      if (!isWithFiles(event)) return;
      event.preventDefault();
      const isFree = canUpload() && !document.querySelector("dialog[open]");
      event.dataTransfer.dropEffect = isFree ? "copy" : "none";
      section.classList.toggle("is-over", isFree);
    },
    dragleave: ({ relatedTarget }) => {
      if (!relatedTarget) section.classList.remove("is-over");
    },
    drop: (event) => {
      if (!isWithFiles(event)) return;
      event.preventDefault();
      section.classList.remove("is-over");
      if (!canUpload() || document.querySelector("dialog[open]")) return;
      const items = [...event.dataTransfer.items].filter(({ kind }) => kind === "file");
      const isFolder = (item) => item.webkitGetAsEntry?.()?.isDirectory;
      const some = items.filter((item) => !isFolder(item)).map((item) => item.getAsFile());
      problem.textContent = items.some(isFolder) ? "A folder cannot be uploaded as it is. Pack it into one file first, such as a zip." : "";
      take(some.filter(Boolean));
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
    const picture = await createImageBitmap(blob).catch(() => null);
    if (!picture) throw new Error("it is no picture that this browser knows");
    return { picture };
  }
  const bytes = new Uint8Array(await blob.arrayBuffer());
  if (bytes.includes(0)) throw new Error("it is no text. Download it instead");
  // What nobody sees could make a text look like another one.
  const text = new TextDecoder().decode(bytes);
  return { text: text.replace(/\r\n/g, "\n").replace(/(?![\t\n])\p{Cc}|\p{Bidi_Control}/gu, "\ufffd") };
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
