"use strict";

// Creating a system, and the settings of one. As in the other scripts, all that
// comes from the service is put into the page as text only.

const KINDS_OF_SECRETS = new Map([
  ["anthropic_api_key", "API key for Claude"],
  ["bedrock", "AWS credential for Claude on Bedrock"],
  ["ssh_key", "SSH key"],
  ["git", "Git access"],
  ["env", "Variable"],
]);
const SCOPES = new Map([
  ["user", "yours"],
  ["team", "from your team"],
  ["global", "for everybody"],
]);
// Of a system at AWS whose machine has ended or is not shown: see `is_gone` in the API.
const GONE =
  "If its machine was ended, its files are gone for good. If AWS only does not show it, it is back here by itself once AWS does. Ask an administrator to look at AWS before you delete it.";
// Of a system that was ready once: see `is_lost` in the API.
const LOST =
  "Its machine cannot be found or recognised for sure. Ask an administrator before you delete it: your files may still be recoverable.";
// What a secret is called that was chosen and is not the user's to see now.
const NOT_SEEN = "A secret that you could use before";
// What the service takes.
const MAX_REPOS = 20;

// What a size is, for people.
function sizeInWords({ cores, memory_mib, data_gib }) {
  return `${coresInWords(cores)}, ${gigabytes(memory_mib)} memory, ${data_gib} GB disk`;
}

function coresInWords(cores) {
  return `${cores} processor ${cores === 1 ? "core" : "cores"}`;
}

function gigabytes(mib) {
  return `${Number((mib / 1024).toFixed(1))} GB`;
}

// Of something that is saved as soon as it is changed.
function whyNotSaved(why) {
  return `This was not saved: ${why}${/[.!?]$/.test(why) ? "" : "."}`;
}

function sentence(text) {
  const whole = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(whole) ? whole : `${whole}.`;
}

// Of something that lasts for days.
function ageOf(time) {
  const hours = Math.floor((Date.now() - new Date(time)) / 3600_000);
  if (hours < 1) return "less than an hour ago";
  if (hours < 48) return `${hours} ${hours === 1 ? "hour" : "hours"} ago`;
  return `${Math.floor(hours / 24)} days ago`;
}

function moment(time) {
  return new Date(time).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

// Does something that must be sent once only. The button keeps the focus, which
// one that is disabled would lose. Says whether it went well. `onError` can say
// more of what went wrong.
async function once(button, doing, problem, failed, run, onError = null) {
  if (button.ariaDisabled === "true") return false;
  const text = button.textContent;
  button.ariaDisabled = "true";
  button.textContent = doing;
  problem.textContent = "";
  try {
    const answer = await run();
    if (answer === null) askToSignIn(problem);
    return answer !== null;
  } catch (error) {
    // Some of the service's are whole sentences.
    problem.textContent = `${failed}: ${error.message}${/[.!?]$/.test(error.message) ? "" : "."}`;
    if (error.isUnknown) {
      problem.textContent = `It is not known whether this was done: ${error.message}. Look at what is shown now before you try again.`;
      lookAgain();
    }
    await onError?.(error);
    return false;
  } finally {
    button.ariaDisabled = null;
    button.textContent = text;
  }
}

function addProblem(place) {
  const problem = added(place, "p", "", "problem");
  problem.role = "alert";
  return problem;
}

// Asks before something is done, and does it. With `name`, that has to be typed
// first. What goes wrong is said there, where it can be tried again. `next` gives what gets
// the focus if the button that asked is gone afterwards.
function confirmFirst({ title, texts, action, doing, isDanger = false, name = null, otherwise = "Cancel", next = () => null, run }) {
  const asker = document.activeElement;
  // What it has asked for before is not shown yet.
  if (asker.ariaDisabled === "true") return;
  const dialog = added(document.body, "dialog", "", "confirm");
  const form = added(dialog, "form", "");
  const heading = added(form, "h2", title);
  heading.id = "confirm-title";
  dialog.ariaLabelledByElements = [heading];
  for (const text of texts) added(form, "p", text);
  let input = null;
  if (name !== null) {
    input = addField(form, `Type its name, ${name}, to go on`, "input");
    input.autocomplete = "off";
    input.spellcheck = false;
  }
  const problem = addProblem(form);
  const actions = added(form, "div", "", "actions");
  const submit = added(actions, "button", action, isDanger ? "danger" : "primary");
  // What is being sent cannot be taken back, so nothing may look as if it were.
  const isSending = () => submit.ariaDisabled === "true";
  let askedAt = 0;
  const cancel = addedButton(actions, otherwise, "", () => isSending() || dialog.close());
  dialog.addEventListener("cancel", (event) => isSending() && event.preventDefault());
  // A browser closes it at the second Escape, whatever was said to the first.
  dialog.addEventListener("keydown", (event) => event.key === "Escape" && isSending() && event.preventDefault());
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit, askedAt)) return;
    if (input && input.value !== name) {
      problem.textContent = "That is not its name.";
      input.focus();
      return;
    }
    if (isSending()) return;
    cancel.ariaDisabled = "true";
    const isDone = await once(submit, doing, problem, "This was not done", () => run(input?.value), (error) => {
      // What it is about is another thing now, which has to be read first.
      if (error.isOther) askedAt = performance.now();
    });
    cancel.ariaDisabled = null;
    if (!isDone) return;
    dialog.close();
    // The dialog does not wait for this: the change is made, whatever becomes
    // of the look. Only the button does, or it could be asked for twice.
    const isOnPage = element("systems").contains(asker);
    if (isOnPage) asker.ariaDisabled = "true";
    await lookAgain();
    if (isOnPage) asker.ariaDisabled = null;
  });
  dialog.addEventListener("close", () => {
    dialog.remove();
    // The button that asked may be gone by now, and the focus with it.
    if (document.activeElement !== document.body) return;
    const beside = asker.isConnected ? asker.parentElement.querySelector(":scope > :is(a, button):not([hidden])") : next();
    beside?.focus();
    // Nor can one in a menu that has closed take it.
    if (document.activeElement === document.body) element("title").focus();
  });
  dialog.showModal();
  askedAt = performance.now();
  (input ?? cancel).focus();
}

// A place that is drawn anew when what it shows has changed, and only then. What
// had the focus gets it back: by its `data-key`, since it is another one then. If that is
// gone, the title gets it, or the place itself if it `takesFocus`.
function addArea(parent, draw, takesFocus = false) {
  const place = added(parent, "div", "");
  if (takesFocus) place.tabIndex = -1;
  let last = null;
  return (...data) => {
    const now = JSON.stringify(data);
    if (now === last) return;
    last = now;
    const focused = place.contains(document.activeElement) ? document.activeElement : null;
    place.replaceChildren();
    draw(place, ...data);
    if (!focused) return;
    const keyed = [...place.querySelectorAll("[data-key]")];
    const { key } = focused.dataset;
    const instead = takesFocus ? place : element("title");
    (keyed.find((one) => key && one.dataset.key === key) ?? instead).focus();
  };
}

function addKeyed(place, text, className, key, onClick) {
  const button = addedButton(place, text, className, onClick);
  button.dataset.key = key;
  return button;
}

// How long what is saved by itself may take before somebody is asked.
const LONGEST_SENDING = 3000;
let leaving = null;
// Goes on to something else, once what can be saved by itself is, or the user agrees to
// lose what they have typed. `stay` is called before that question, and if something else is
// asked by then: what is shown stays.
function mayLeave(go, stay = () => globalThis.stayHere?.()) {
  if (!hasDraft()) return go();
  const sent = sendDrafts();
  const askFirst = () => {
    stay();
    askToLeave(go);
    return document.querySelector("dialog[open]");
  };
  if (!sent) return void askFirst();
  // The last way that somebody wanted to go is the one.
  const [mine, was] = [(leaving = {}), listing];
  return Promise.race([sent, sendingIsLate()]).then(async () => {
    if (leaving !== mine || listing !== was) return;
    if (document.querySelector("dialog[open]")) return stay();
    if (!hasDraft()) return go();
    const question = askFirst();
    // It may be saved after all. Then there is nothing left to ask.
    await sent;
    if (!question?.open || hasDraft()) return;
    question.close();
    go();
  });
}

const sendingIsLate = () => new Promise((resolve) => setTimeout(resolve, LONGEST_SENDING));

// Saves what is saved by itself, for something that depends on it. Returns why that cannot be
// done now, or "".
async function whyNotAllIsSaved() {
  const all = drafts.filter((isTyped) => isTyped.follow).map(({ follow }) => follow());
  await Promise.race([sendDrafts(), sendingIsLate()]);
  const how = all.map((look) => look());
  if (how.includes("late")) return "a setting on this page is still being saved. Try again in a moment.";
  if (!how.includes("failed")) return "";
  return "a setting on this page could not be saved. Look what is said there. If you create the terminal again, it goes without that change.";
}

// Sends what is saved by itself and is not yet. Null if there is nothing like it.
function sendDrafts() {
  const some = drafts.filter((isTyped) => isTyped.send && isTyped());
  return some.length > 0 ? Promise.all(some.map(({ send }) => send())) : null;
}
// Somebody who leaves the page like this may not come back: a phone can end it.
document.addEventListener("visibilitychange", () => document.hidden && sendDrafts());

function askToLeave(go) {
  // Something else than a form can say itself what is lost.
  const own = drafts.find((isTyped) => isTyped.leaving && isTyped())?.leaving;
  confirmFirst({
    title: own?.title ?? "Leave without saving?",
    texts: own?.texts ?? ["What you have entered on this page is not saved, and is lost if you leave."],
    action: "Leave",
    doing: "Leaving",
    run: () => {
      // First, since it gives the focus back.
      document.querySelector("dialog[open]").close();
      go();
    },
  });
}

// Whatever was typed is given up.
function dropDrafts() {
  drafts = [];
}

// Calls `isChanged` with whether `value` gives something else than at first,
// now and whenever something is entered in `form`. Returns what makes the
// present, or another, what it is compared with.
function watch(form, value, isChanged = () => {}) {
  let first = JSON.stringify(value());
  const isTyped = () => JSON.stringify(value()) !== first;
  drafts.push(() => form.isConnected && isTyped());
  form.addEventListener("input", () => isChanged(isTyped()));
  return (saved = value()) => {
    first = JSON.stringify(saved);
    isChanged(isTyped());
  };
}

// A part of a form or of the settings: what it is about, and what is in it.
function addPart(place, title, about) {
  const part = added(place, "section", "", "part");
  const left = added(part, "div", "");
  added(left, "h2", title);
  for (const text of [about].flat()) added(left, "p", text, "about");
  return added(part, "div", "", "fields");
}

function addField(place, title, tag, hint = "") {
  const label = added(place, "label", "", "field");
  added(label, "span", title, "title");
  const control = added(label, tag, "");
  if (hint) {
    // Not in the label, which would be read as the name.
    added(place, "p", hint, "hint");
    control.ariaDescription = hint;
  }
  return control;
}

const CAN_HIDE = CSS.supports("-webkit-text-security", "disc");

// Makes `input` one for a secret. Browsers offer to keep what was entered in a
// field for passwords as a login, whatever is said to them. So it is one for
// text that shows only dots, with nothing that would pass the text on. Where a
// browser cannot do that, it is one for passwords: hidden is what counts.
// The price: a screen reader may say what is typed. What is stored is never here.
//
// `use` is given the field, and each one that `emptySecret` puts in its place: whoever
// needs it asks for it there. What listens to it belongs on its label, which stays.
function hideWhatIsIn(input, use) {
  input.classList.add("secret");
  // One with several lines has no type: see `maskWhatIsIn` in variables.js.
  if (input.matches("input")) input.type = CAN_HIDE ? "text" : "password";
  Object.assign(input, {
    // "off" is not heeded for a password. This keeps one from being filled in.
    autocomplete: CAN_HIDE ? "off" : "new-password",
    spellcheck: false,
    autocorrect: false,
    autocapitalize: "off",
    writingSuggestions: "false",
  });
  // Here and not in app.css, which may be missing.
  input.style.webkitTextSecurity = "disc";
  keepSecret(input, use);
}

const usersOfSecrets = new WeakMap();

function keepSecret(input, use) {
  // As in a field for passwords. What is in some can be made visible.
  const keep = (event) => input.classList.contains("secret") && event.preventDefault();
  for (const kind of ["copy", "cut", "dragstart"]) input.addEventListener(kind, keep);
  usersOfSecrets.set(input, use);
  use(input);
}

// Takes what is in a field for a secret out of the page. A browser would bring back with
// Ctrl+Z what was in a field that is only emptied, so a new one takes its place.
function emptySecret(field) {
  const use = usersOfSecrets.get(field);
  // Another one has its place already: what listens may empty fields too.
  if (!use) return field;
  usersOfSecrets.delete(field);
  // With all its attributes, and with what is in it.
  const other = field.cloneNode();
  field.value = other.value = "";
  const hadFocus = document.activeElement === field;
  field.replaceWith(other);
  keepSecret(other, use);
  if (hadFocus) other.focus({ preventScroll: true });
  return other;
}

const secretFields = () => document.querySelectorAll(".secret");

// Below a field that is about to be emptied, until something is typed again.
function sayWhyEmptied(field) {
  if (field.value === "") return;
  const why = document.createElement("p");
  why.className = "hint";
  why.role = "status";
  const label = field.closest("label");
  label.after(why);
  why.textContent = "This was emptied because you signed out in another tab.";
  label.addEventListener("input", () => why.remove(), { once: true });
}

// Something to choose, with what there is to know about it below. `why` says
// why it cannot be chosen, or has no effect.
function addChoice(place, type, title, about, why = "") {
  const label = added(place, "label", "", "choice");
  const input = added(label, "input", "");
  input.type = type;
  const words = added(label, "span", "");
  added(words, "span", title, "title");
  for (const [text, className] of [
    [about, "about"],
    [why, "why"],
  ]) {
    if (!text) continue;
    words.append(" ");
    added(words, "span", text, className);
  }
  return input;
}

// Voice services

const KINDS_OF_VOICES = new Map([
  ["elevenlabs", "ElevenLabs"],
  ["polly", "Amazon Polly"],
]);
const REGIONS_OF_VOICES = new Map([
  ["global", ""],
  ["eu", "in the EU"],
  ["in", "in India"],
  ["sg", "in Singapore"],
]);
const inNumbers = (number) => number.toLocaleString("en");
const whereIs = ({ kind, region }) =>
  [KINDS_OF_VOICES.get(kind) ?? kind, kind === "polly" ? `in ${region}` : REGIONS_OF_VOICES.get(region)].filter(Boolean).join(" ");

// Secrets

function listInWords(words) {
  return words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${words.at(-1)}` : words.join();
}

// Which servers an SSH key is for, as the service says it in one of its lists.
const serversOf = ({ kind, servers, meta }) => (kind === "ssh_key" ? (servers ?? meta) : null);

function describeSecret(secret) {
  const { kind, scope, meta, variable } = secret;
  const hosts = serversOf(secret)?.hosts;
  const of = { env: variable ?? meta?.variable, git: meta?.host, ssh_key: hosts && listInWords(hosts) }[kind];
  const what = KINDS_OF_SECRETS.get(kind) ?? kind;
  const between = { git: "to ", ssh_key: "for " }[kind] ?? "";
  return `${of ? `${what} ${between}${of}` : what}, ${SCOPES.get(scope) ?? scope}.`;
}

// The lines of a `known_hosts` file that came with a key.
function addHostKeys(place, { host_keys }) {
  if (host_keys.length === 0) return;
  const more = added(place, "details", "", "more");
  const lines = host_keys.length === 1 ? "the host key" : `the ${host_keys.length} host keys`;
  added(more, "summary", `Show ${lines} that it brings along`);
  added(more, "p", "By these your systems know the servers. Whoever has the other half of one can pass for that server.", "hint");
  const text = added(more, "pre", host_keys.join("\n"), "value");
  text.ariaLabel = "Host keys";
  text.role = "region";
  text.tabIndex = 0;
}

// Of a shared SSH key that is for more servers than when it was chosen: both, side by side.
// Returns what says whether it is chosen again.
function addServersThenAndNow(place, secret, isChosen) {
  const box = added(place, "div", "", "attention then-and-now");
  added(box, "p", `The servers of ${secret.name} were changed after you chose it. Terminals get it again once you agree to what stands under “Now”.`);
  const both = added(box, "div", "", "pair");
  const [before, now] = [secret.chosen_for, serversOf(secret)];
  for (const [title, servers, other] of [
    ["When you chose it", before, null],
    ["Now", now, before],
  ]) {
    const side = added(both, "div", "");
    added(side, "h3", title);
    if (servers.hosts.length === 0) added(side, "p", "Not known.", "none");
    const list = added(side, "ul", "");
    for (const [lines, what] of [
      [servers.hosts, "hosts"],
      [servers.host_keys, "host_keys"],
    ]) {
      for (const line of lines) {
        const item = added(list, "li", "", what);
        if (other && !other[what].includes(line)) added(item, "strong", "New: ");
        item.append(what === "hosts" ? line : `Host key ${line}`);
      }
    }
  }
  const again = addChoice(box, "checkbox", "Choose it again", "For the servers under “Now”. If they are changed once more, you are asked once more.");
  again.ariaLabel = `Choose it again: ${secret.name}`;
  const show = () => (box.hidden = !isChosen());
  show();
  return { isAgain: () => !box.hidden && again.checked, show };
}

// `usable` is what the user may choose from, `listed` what a system has, and `kept` has the
// IDs of what was chosen before in a new form.
// Returns what gives the IDs of those that are chosen, and what gives the versions of the
// shared SSH keys that somebody has looked at here: the service wants to know that they have.
function addSecrets(place, usable, listed = [], kept = []) {
  const known = new Map(listed.map((secret) => [secret.id, secret]));
  // Whoever manages those of a team need not be in it.
  const all = [...listed, ...usable.filter(({ id, can_use }) => can_use && !known.has(id))];
  all.sort((one, other) => (one.name ?? "\uffff").localeCompare(other.name ?? "\uffff"));
  const chosen = new Map();
  const seen = new Map();
  if (all.length === 0) added(place, "p", "You have no variables or secrets to choose from.", "none");
  for (const secret of all) {
    const { id, name, kind, scope, required, on_all_systems, withheld, remark } = secret;
    const isGivenToAll = Boolean(required || on_all_systems);
    const isKept = secret.chosen === true;
    const notes = [];
    if (withheld) notes.push(`Not given to terminals: ${withheld}.`);
    if (remark) notes.push(sentence(remark));
    const isShared = kind === "bedrock" && scope !== "user";
    if (isShared && !withheld) notes.push("A shared AWS credential is not given to systems.");
    const toAll = required ? "Every system is given it." : on_all_systems && "It is on all your systems.";
    const about = [name && describeSecret(secret), toAll].filter(Boolean).join(" ");
    const input = addChoice(place, "checkbox", name ?? NOT_SEEN, about, notes.join(" "));
    input.checked = isKept || isGivenToAll || kept.includes(id);
    // One that was chosen can always be left out.
    input.disabled = isGivenToAll || (isShared && !isKept);
    chosen.set(id, () => (isGivenToAll ? isKept : input.checked));
    if (kind !== "ssh_key" || scope === "user") continue;
    addHostKeys(place, serversOf(secret));
    if (isGivenToAll) continue;
    const other = isKept && secret.chosen_for && addServersThenAndNow(place, secret, () => input.checked);
    if (other) input.addEventListener("input", other.show);
    const isLookedAt = () => input.checked && (!isKept || Boolean(other?.isAgain()));
    seen.set(id, () => isLookedAt() && secret.version);
  }
  const hint = added(place, "p", "They are added and changed under ", "hint");
  added(hint, "a", "Variables and secrets").href = "#variables";
  hint.append(".");
  return {
    chosen: () => [...chosen].filter(([, is]) => is()).map(([id]) => id),
    seen: () => Object.fromEntries([...seen].map(([id, version]) => [id, version()]).filter(([, version]) => version)),
  };
}

// Which of these that somebody has looked at are others by now, and all that there are.
async function findChanged(seen) {
  const now = Object.keys(seen).length > 0 && (await ask("/api/secrets").catch(() => null));
  const changed = (now || []).filter(({ id, version }) => id in seen && seen[id] !== version);
  return { now, changed, names: listInWords(changed.map(({ name }) => `“${name}”`)) };
}

// Says which of the chosen secrets it is that the service does not find.
async function sayWhichIsGone(problem, chosen, all) {
  const usable = await ask("/api/secrets").catch(() => null);
  if (!usable) return;
  const gone = chosen.filter((id) => !usable.some((secret) => secret.id === id && secret.can_use));
  if (gone.length === 0) return;
  const names = gone.map((id) => `"${all.find((secret) => secret.id === id)?.name ?? NOT_SEEN}"`);
  problem.textContent = `This was not done: you cannot use ${names.join(" and ")} any more. Untick what you cannot use, and try again.`;
}

// Repositories and the script

// The folder that git would take.
function folderOf(url) {
  return url.replace(/\/+$/, "").replace(/\.git$/, "").split(/[/:]/).pop();
}

function addRepository(place, repo, onRemove) {
  const row = added(place, "fieldset", "", "repository");
  added(row, "legend", "Repository");
  const field = (title, value, isRequired) => {
    const input = addField(row, title, "input");
    input.value = value ?? "";
    input.required = isRequired;
    input.autocomplete = "off";
    input.spellcheck = false;
    return input;
  };
  const url = field("Address", repo?.url, true);
  url.inputMode = "url";
  const branch = field("Branch (optional)", repo?.branch, false);
  const folder = field("Folder in /workspace", repo?.folder, true);
  url.addEventListener("input", (event) => {
    if (folder.dataset.typed === "yes") return;
    folder.value = folderOf(event.target.value.trim());
  });
  if (repo) folder.dataset.typed = "yes";
  folder.addEventListener("input", () => {
    folder.dataset.typed = folder.value ? "yes" : "";
  });
  const mine = {
    row,
    url,
    value: () => ({
      url: url.value.trim(),
      branch: branch.value.trim() || null,
      folder: folder.value.trim(),
    }),
  };
  addedButton(row, "Remove this repository", "", () => onRemove(mine));
  return mine;
}

// Returns what gives what was entered.
function addSetUp(place, setUp = { repos: [], script: null }) {
  const rows = added(place, "div", "", "rows");
  let repos = [];
  const show = () => {
    more.hidden = repos.length >= MAX_REPOS;
  };
  const add = (repo) => {
    const mine = addRepository(rows, repo, (gone) => {
      gone.row.remove();
      repos = repos.filter((other) => other !== gone);
      show();
      rows.dispatchEvent(new Event("input", { bubbles: true }));
      more.focus();
    });
    repos.push(mine);
    show();
    return mine;
  };
  const more = addedButton(place, "Add a repository", "", () => add().url.focus());
  setUp.repos.forEach(add);
  const script = addField(
    place,
    "Set-up script (optional)",
    "textarea",
    "Shell commands, such as those that install what your project needs. They run once the repositories are there. The script is not kept secret: choose a secret instead of writing one here.",
  );
  script.rows = 6;
  script.spellcheck = false;
  script.value = setUp.script ?? "";
  return () => ({ repos: repos.map((repo) => repo.value()), script: script.value.trim() ? script.value : null });
}

const REPOSITORIES =
  "Cloned with git into /workspace. The address begins with https. A private repository also needs a git secret, chosen above.";

// Creating

// What the user may have besides what there is.
function whatIsLeft({ limits, use }) {
  const left = (most, used) => Math.max(0, most - used);
  return {
    systems: left(limits.max_systems, use.systems),
    cores: left(limits.max_cores, use.cores),
    memory_mib: left(limits.max_memory_mib, use.memory_mib),
    data_gib: left(limits.max_data_gib, use.data_gib),
  };
}

function addLeft(place, { limits }, left) {
  const list = added(place, "dl", "", "left");
  for (const [title, value, most] of [
    ["Systems", left.systems, limits.max_systems],
    ["Processor cores", left.cores, limits.max_cores],
    ["Memory", gigabytes(left.memory_mib), gigabytes(limits.max_memory_mib)],
    ["Disk", `${left.data_gib} GB`, `${limits.max_data_gib} GB`],
  ]) {
    const entry = added(list, "div", "");
    added(entry, "dt", title);
    added(entry, "dd", `${value} of ${most}`);
  }
  added(place, "p", "Processor cores and memory count only for systems that are running.", "hint");
}

// Why the user cannot have a system of this size now, or nothing.
function whyNot(size, { limits }, left) {
  if (size.cores > limits.max_cores || size.memory_mib > limits.max_memory_mib) {
    return "It is larger than your limits allow.";
  }
  if (size.data_gib > limits.max_data_gib) return "Its disk is larger than your limits allow.";
  if (size.data_gib > left.data_gib) {
    return `It needs ${size.data_gib} GB of disk, and you have ${left.data_gib} GB left: delete a system first.`;
  }
  if (size.cores > left.cores) {
    return `It needs ${coresInWords(size.cores)}, and you have ${left.cores} left: stop a running system first.`;
  }
  if (size.memory_mib > left.memory_mib) {
    return `It needs ${gigabytes(size.memory_mib)} of memory, and you have ${gigabytes(left.memory_mib)} left: stop a running system first.`;
  }
  return "";
}

function addSizes(place, sizes, allowance, left) {
  const choices = added(place, "fieldset", "", "choices");
  added(choices, "legend", "Size", "title");
  const hasSeveral = new Set(sizes.map((size) => size.platform)).size > 1;
  let first = null;
  let isAnyPossible = false;
  for (const size of sizes) {
    const why = whyNot(size, allowance, left);
    // Their names are not for everybody.
    const isMixed = sizes.some((one) => one.instance_type) && !sizes.every((one) => one.instance_type);
    const where = size.instance_type ? " At AWS." : hasSeveral && !isMixed ? ` On ${size.platform}.` : "";
    const input = addChoice(choices, "radio", size.name, `${sizeInWords(size)}.${where}`, why);
    input.name = "size";
    input.value = size.id;
    input.required = true;
    input.disabled = why !== "";
    if (why) continue;
    isAnyPossible = true;
    // One that costs money for every hour is only ever chosen by whoever wants it.
    if (!size.instance_type) first ??= input;
  }
  if (first) first.checked = true;
  return isAnyPossible;
}

function noSizes({ limits }) {
  return limits.sizes === null
    ? "No system can be created yet. An administrator has to set up a platform and a size first, or check the platform again."
    : "None of the sizes there are is open to you. An administrator can change that.";
}

async function showCreation() {
  const mine = begin("New system");
  say("Loading.", "busy");
  try {
    const asked = ["/api/sizes", "/api/me/limits", "/api/secrets"].map((path) => ask(path));
    const loaded = await Promise.all([...asked, readBackends()]);
    if (listing !== mine || loaded.includes(null)) return;
    say("");
    addCreationForm(element("systems"), ...loaded.slice(0, 3), mine);
  } catch (error) {
    if (listing === mine) say(`This page cannot be loaded: ${error.message}.`, "stop");
  }
}

function addCreationForm(place, sizes, allowance, secrets, mine) {
  const left = whatIsLeft(allowance);
  const form = added(place, "form", "", "parts");
  const basics = addPart(form, "Name and size", [
    "A system is a machine of your own that runs Claude Code and shell terminals.",
    "Its size cannot be changed later.",
  ]);
  if (sizes.length === 0) {
    added(basics, "p", noSizes(allowance), "none");
    return;
  }
  if (left.systems === 0) {
    const most = allowance.limits.max_systems;
    added(
      basics,
      "p",
      most === 0
        ? "You may not have any systems. An administrator can change that."
        : `You may have ${most} ${most === 1 ? "system" : "systems"}, also counting those that are stopped or cannot be used. Delete one to create another.`,
      "why",
    );
    addLeft(basics, allowance, left);
    return;
  }
  const name = addField(basics, "Name", "input");
  name.required = true;
  name.maxLength = MAX_NAME;
  name.autocomplete = "off";
  const canCreate = addSizes(basics, sizes, allowance, left);
  if (sizes.some((size) => size.instance_type)) {
    added(basics, "p", `A system at AWS costs money for every hour that it is on, also when nobody uses it, and it does not stop by itself. While it is off, its disks still cost a little. It has no snapshots and no rebuild, and you update it yourself.`, "why");
  }
  added(basics, "h3", "What you have left");
  addLeft(basics, allowance, left);

  const ofBackend = addPart(form, "Backend", [
    "Where Claude Code in its terminals gets its answers from.",
    "You can change this later, and take another one for one terminal.",
  ]);
  const backend = addBackendChoice(ofBackend);
  // Without any there is nothing to choose.
  ofBackend.parentElement.hidden = !backend.isOffered();
  const ofSecrets = addPart(form, "Secrets (optional)", "Keys and tokens that its terminals are given. You can change this later.");
  let ofForm = addSecrets(ofSecrets, secrets);
  const chosen = () => ofForm.chosen();
  const setUp = addSetUp(addPart(form, "Repositories and set-up (optional)", REPOSITORIES));

  const end = added(form, "div", "", "end");
  const problem = addProblem(end);
  const submit = added(end, "button", "Create system", "primary");
  added(
    end,
    "p",
    canCreate
      ? "This usually takes 2 to 3 minutes. It cannot be interrupted, but the system can be deleted afterwards."
      : "You have too little left for any size. The reasons are beside the sizes.",
    "hint",
  );
  if (!canCreate) submit.disabled = true;
  watch(form, () => [name.value, backend.value(), chosen(), setUp()]);
  // The size cannot be changed later, so nothing but the button creates it.
  form.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && event.target.tagName === "INPUT") event.preventDefault();
  });
  const show = addedButton(end, "Show my systems", "primary", () => goToList());
  show.hidden = true;
  name.addEventListener("input", () => {
    show.hidden = true;
    submit.hidden = false;
  });
  // Whether an answer was lost: then it may be there already.
  let isUnknown = false;
  const onError = async (error) => {
    isUnknown ||= error.isUnknown;
    const { now, changed, names } = error.status === 409 ? await findChanged(ofForm.seen()) : { changed: [] };
    if (changed.length > 0) {
      if (listing !== mine) return;
      const kept = chosen().filter((id) => !changed.some((secret) => secret.id === id));
      ofSecrets.replaceChildren();
      ofForm = addSecrets(ofSecrets, now, [], kept);
      problem.textContent = `The system was not created: whoever manages ${names} has changed it meanwhile, so it is not chosen any more. Look at it under Secrets, and choose it there if you still want it.`;
      return;
    }
    if (error.status === 404) {
      return (await sayBackendIsGone(problem, backend)) || sayWhichIsGone(problem, chosen(), secrets);
    }
    if (!error.isUnknown && !(isUnknown && error.status === 409)) return;
    const wanted = name.value.trim();
    const systems = await ask("/api/systems").catch(() => null);
    if (listing !== mine) return;
    if (systems?.some((system) => system.name === wanted)) {
      // It may be one from before.
      problem.textContent = `The answer did not arrive. There is a system called "${wanted}": look whether it is the one that you wanted to create.`;
      submit.hidden = true;
      show.hidden = false;
      show.focus();
    } else if (error.isUnknown) {
      const now = systems ? "There is no system of this name yet." : "Look at the list of your systems, if you can.";
      problem.textContent = `It is not known whether the system was created: ${error.message}. ${now} If you try again with the same name, it is not created twice.`;
    }
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const create = async () => {
      const size_id = new FormData(form).get("size");
      const wanted = { name: name.value, size_id, secret_ids: chosen(), seen: ofForm.seen(), ...setUp() };
      if (backend.isOffered()) wanted.backend_id = backend.value();
      const created = await change("POST", "/api/systems", wanted);
      if (created && listing === mine) goToList();
      return created;
    };
    once(submit, "Creating", problem, "The system was not created", create, onError);
  });
  name.focus();
}

// The settings of one system

// How long the page of a system waits for its terminals, which the system itself has to
// list. Then it is shown without them.
const FOR_TERMINALS = 2000;

async function showSettings(id) {
  const mine = begin("System");
  const path = `/api/systems/${encodeURIComponent(id)}`;
  say("Loading the system.", "busy");
  try {
    // Together, or what is below would move under a click. Without what goes with
    // the system there is still the rest.
    const terminals = ask(`${path}/terminals`);
    const areListed = terminals.catch(() => null);
    const isLongEnough = new Promise((resolve) => setTimeout(resolve, FOR_TERMINALS));
    const [system, ...more] = await Promise.all([
      ask(path),
      ...[ask(`${path}/settings`), askForSecrets(path), readBackends()].map((one) => one.catch((error) => error)),
    ]);
    await Promise.race([areListed, isLongEnough]);
    if (listing !== mine || !system || more.includes(null)) return;
    say("");
    element("title").textContent = system.name;
    setTitle(system.name);
    addSettings(element("systems"), system, more, terminals, path, mine);
  } catch (error) {
    if (listing !== mine) return;
    if (isGone(error)) showGone();
    else say(`The system cannot be shown: ${error.message}.`, "stop");
  }
}

// What a system can be given and is given, or null for one who is signed out.
async function askForSecrets(path) {
  const found = await Promise.all([ask("/api/secrets"), ask(`${path}/secrets`)]);
  return found.includes(null) ? null : found;
}

// Of `settings`, `chosen` and `backends` each can be an error instead.
function addSettings(place, system, [settings, chosen, backends], terminals, path, mine) {
  const card = addSystem(place, system, "State", terminals);
  // Which secrets are withheld goes with the backend.
  addBackendSettings(place, path, mine, [system, backends], () => {
    secrets.loadAgain();
    return lookAgain();
  });
  // Nor do some secrets go with some settings.
  addSystemSettings(place, path, settings, mine, () => secrets.loadAgain());
  const secrets = addChosenSecrets(place, path, mine, chosen);
  const setUp = addSetUpSettings(place, path, mine);
  const parts = { system };
  const showUpdates = addUpdates(place, path, parts);
  const showSnapshots = addSnapshots(place, path, parts);
  const showWays = addWays(place, path, parts, mine);
  let terminal;
  const show = (now) => {
    parts.system = now;
    card.update(now);
    // A set-up may begin and end between two looks.
    const latest = now.setup.last?.terminal ?? null;
    if (terminal !== undefined && latest !== terminal) card.listAgain();
    terminal = latest;
    showUpdates();
    showSnapshots();
    showWays();
    setUp.show(now);
  };
  show(system);
  follow(mine, () => lookAtSystem(path), show, (now) => isUnderWay(now) || now.setup.is_starting);
  following.isSoon = following.isBusy(system);
  planLook();
}

// A proxy may answer 404 too, while the service restarts.
function isGone({ status, isOwn }) {
  return status === 404 && isOwn;
}

// Another tab may have deleted it, or an administrator. What was typed stays:
// somebody may want to copy it.
function showGone() {
  if (hasDraft()) {
    following = null;
    say("This system is gone: it was deleted, or it is not yours. What you have entered cannot be saved here any more, but you can still copy it.", "stop");
    return;
  }
  begin("This system is gone");
  say("");
  const place = element("systems");
  added(place, "p", "It was deleted, or it is not yours.", "gone");
  const list = added(place, "a", "Show my systems", "button primary");
  list.href = "/terminal";
  if (document.activeElement === document.body) element("title").focus();
}

// Somebody has saved something else since the form was made. What was entered
// stays until the user wants the other instead.
async function offerOther(problem, path, version, load, but = "nothing was saved now. What you have entered is still here") {
  const now = await ask(path).catch(() => null);
  if (!now || now.version === version) return;
  problem.textContent = `This was changed meanwhile, in another window or by an earlier try, so ${but}. `;
  addedButton(problem, "Load what is saved", "", load);
}

// `first` is what there is already.
function addChosenSecrets(place, path, mine, first) {
  const part = addPart(place, "Secrets", "Keys and tokens that its terminals are given.");
  let hasChanges = false;
  const load = async () => {
    try {
      const found = first ?? (await askForSecrets(path));
      first = null;
      if (found instanceof Error) throw found;
      if (listing !== mine || !found) return;
      const [usable, given] = found;
      part.replaceChildren();
      const choices = added(part, "div", "", "fields");
      const { chosen, seen } = addSecrets(choices, usable, given.secrets);
      hasChanges = false;
      watch(choices, () => [chosen(), seen()], (isChanged) => (hasChanges = isChanged));
      added(part, "p", given.note, "hint");
      const problem = addProblem(part);
      const done = added(part, "p", "", "done");
      done.role = "status";
      let { version } = given;
      // A secret that is deleted leaves the choice too. Nobody has chosen
      // something else then, so what is entered here may replace it.
      const isOnlyLess = async () => {
        const [there, now] = await Promise.all([ask("/api/secrets"), ask(`${path}/secrets`)]).catch(() => []);
        if (!there || !now) return false;
        const [before, left] = [given, now].map(({ secrets }) => secrets.filter((one) => one.chosen).map(({ id }) => id));
        const isLost = (id) => !left.includes(id) && !there.some((secret) => secret.id === id);
        const isSo = left.every((id) => before.includes(id)) && before.every((id) => left.includes(id) || isLost(id));
        if (isSo) version = now.version;
        return isSo;
      };
      const send = () => change("PUT", `${path}/secrets`, { secret_ids: chosen(), seen: seen(), version });
      const put = async () => {
        try {
          return await send();
        } catch (error) {
          if (error.status !== 409 || !(await isOnlyLess())) throw error;
          return send();
        }
      };
      const save = addedButton(part, "Save secrets", "", async () => {
        if (isTooSoon(save)) return;
        done.textContent = "";
        const isSaved = await once(save, "Saving", problem, "The secrets were not saved", put, async (error) => {
          if (error.status === 404) return sayWhichIsGone(problem, chosen(), [...given.secrets, ...usable]);
          if (error.status !== 409) return undefined;
          const { changed, names } = await findChanged(seen());
          if (changed.length === 0) return offerOther(problem, `${path}/secrets`, version, loadOther);
          problem.textContent = `Nothing was saved, because whoever manages ${names} has changed it meanwhile. Look at it again first. `;
          return addedButton(problem, "Load what is saved", "", loadOther);
        });
        if (!isSaved || listing !== mine) return;
        // Which are withheld may be different now.
        const again = await load();
        if (!again) return;
        again.done.textContent = "Saved.";
        again.save.focus();
      });
      return { done, save };
    } catch (error) {
      if (listing !== mine) return;
      part.replaceChildren();
      added(part, "p", `The secrets cannot be shown: ${error.message}.`, "problem");
    }
  };
  const loadOther = async () => (await load())?.save.focus();
  added(part, "p", "Loading.", "none");
  load();
  const loadAgain = () => {
    // Not if something was chosen that is not saved, nor while somebody is there.
    if (hasChanges) return undefined;
    if (!part.contains(document.activeElement)) return load();
    return part.addEventListener("focusout", () => setTimeout(loadAgain), { once: true });
  };
  return { loadAgain };
}

// What became of the last set-up, for its owner.
function describeLast({ is_starting, last }) {
  if (is_starting) return "Its set-up terminal is being started.";
  if (!last) return "It has not run yet.";
  const when = moment(last.at);
  if (last.was_left_out) {
    return `It was left out on ${when}, because ${last.problem}. Its repositories were not cloned and its script did not run. Once the system runs, press “Run set-up again”.`;
  }
  if (!last.terminal) return `It could not be started on ${when}: ${last.problem ?? "nobody knows why"}.`;
  const without = last.problem ? ` It went without your git secrets: ${last.problem}.` : "";
  const keyless = last.ssh_key_problem ? ` It went without your SSH keys: ${last.ssh_key_problem}.` : "";
  const instead = last.backend_problem
    ? ` It went without its backend: ${last.backend_problem}. If the script starts claude, ${ANY_LOGIN}.`
    : "";
  const unset = last.settings_problem ? ` Not all settings are in place: ${last.settings_problem}.` : "";
  return `Started on ${when}.${without}${keyless}${instead}${unset} How it went is only in its terminal.`;
}

function addSetUpSettings(place, path, mine) {
  const part = addPart(place, "Repositories and set-up", [
    REPOSITORIES,
    "Running it again leaves alone what is there already, and runs the script once more.",
  ]);
  const last = added(part, "p", "Loading.");
  last.role = "status";
  const buttons = added(part, "div", "", "actions");
  const problem = addProblem(part);
  const run = addedButton(buttons, "Run set-up again", "", () => {
    if (isTooSoon(run)) return;
    // What is on the screen, and nothing that another window has saved since.
    const { version } = saved;
    const start = () => changeAndLook("POST", `${path}/setup/run`, { version });
    return once(run, "Starting", problem, "The set-up was not started", start, (error) => {
      if (error.status !== 409) return;
      return offerOther(problem, `${path}/setup`, version, () => load(form), "it was not started");
    });
  });
  // As they were seen last: the system, and what is saved to set it up with.
  let system = null;
  let saved = null;
  let form = null;
  const open = addedButton(buttons, "Open its terminal", "", () =>
    goToTerminal({ id: system.setup.last.terminal, name: "Setup", kind: SET_UP_KIND, system }),
  );
  const saveFirst = added(part, "p", "", "why");
  const showRun = () => {
    const isRunning = system.state === "running";
    const isEmpty = !saved || (saved.repos.length === 0 && saved.script === null);
    run.hidden = isEmpty || system.setup.is_starting || !isRunning;
    open.hidden = !system.setup.last?.terminal || !isRunning;
    saveFirst.hidden = run.hidden || !run.disabled;
  };
  const show = (now) => {
    system = now;
    setText(last, describeLast(now.setup));
    showRun();
  };

  const addForm = () => {
    form = added(part, "form", "", "fields");
    const wanted = addSetUp(form, saved);
    const compareWith = watch(form, wanted, (isChanged) => {
      // It runs what is saved, which is not what the user sees.
      run.disabled = isChanged;
      setText(saveFirst, isChanged ? "Save first: running it again uses what is saved." : "");
      showRun();
    });
    compareWith();
    const failed = addProblem(form);
    const done = added(form, "p", "", "done");
    done.role = "status";
    const save = added(form, "button", "Save set-up");
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (isTooSoon(save)) return;
      done.textContent = "";
      const sent = wanted();
      const put = async () => {
        const answer = await change("PUT", `${path}/setup`, { ...sent, version: saved.version });
        saved = answer ?? saved;
        return answer;
      };
      const isSaved = await once(save, "Saving", failed, "The set-up was not saved", put, (error) => {
        if (error.status === 409) return offerOther(failed, `${path}/setup`, saved.version, () => load(form));
      });
      if (!isSaved || listing !== mine) return;
      compareWith(sent);
      done.textContent = "Saved. It is used when the set-up runs again.";
    });
    return save;
  };
  // Once only, or when the user asks for it: a later look must not undo what is
  // being typed.
  const load = async (old) => {
    try {
      const now = await ask(`${path}/setup`);
      if (listing !== mine || !now) return;
      saved = now;
      problem.textContent = "";
      old.remove();
      const save = addForm();
      if (old.matches("form")) save.focus();
    } catch (error) {
      if (listing !== mine) return;
      const place = old.matches("form") ? old.querySelector("[role=alert]") : old;
      place.textContent = `What is saved cannot be loaded: ${error.message}. `;
      addedButton(place, "Try again", "", () => load(old));
    }
  };
  load(added(part, "p", "Loading.", "none"));
  return { show };
}

// Why nothing else can be begun with a system now, or nothing.
function whyNotNow({ state, step, doing }) {
  if (state === "creating") return "Possible once it is created.";
  if (state === "deleting") return "It is being deleted.";
  // One that is starting without a step only has to connect.
  const isWaiting = ["stopping", "rebuilding", "restoring"].includes(state) || OF_SNAPSHOTS.has(doing?.kind) || doing?.kind === "update";
  const isOther = isWaiting || (step !== null && step !== "set_up");
  return isOther ? "Possible once what is being done with it has ended." : "";
}

// Snapshots

const OF_SNAPSHOTS = new Set(["snapshot", "restore", "drop_snapshot"]);
// What the service takes.
const LONGEST_LABEL = 60;
const NO_BACKUP =
  "A snapshot is a bookmark on the same disk, not a copy. It helps if something in the system goes wrong. If the disk or the server breaks, or the system is deleted, the snapshot is lost with it. Push or copy elsewhere what you cannot lose.";
// The locks that a snapshot leaves if it is cut off.
const LEFT_LOCKS = new Set(["rollback", "snapshot", "snapshot-delete"]);

const snapshotsOf = ({ snapshots }) => snapshots?.snapshots ?? [];
const nameOfSnapshot = ({ label, created_at }) => (label === null ? `the snapshot of ${moment(created_at)}` : `“${label}”`);

// Why no other can be taken, besides what is being done with the system.
function whyNoMore({ snapshots }) {
  const { max, snapshots: all } = snapshots;
  if (max === 0) {
    return "An administrator has set that your systems have no snapshots. What is here stays until you delete it.";
  }
  if (all.length < max) return "";
  if (all.length === max) return `It has ${max} of ${max} snapshots. Delete one to take another.`;
  return `It has ${all.length} snapshots, and may have ${max}. Delete ${all.length - max + 1} to take another.`;
}

// `parts.system` is as it was seen last. Returns what shows them as they are.
function addSnapshots(place, path, parts) {
  const part = addPart(place, "Snapshots", "Go back to how the system was, with all its files, for example after a change that broke it.");
  added(part, "p", NO_BACKUP);
  const form = added(part, "form", "", "fields");
  const label = addField(form, "Name (optional)", "input", "Only you see it.");
  label.maxLength = LONGEST_LABEL;
  label.autocomplete = "off";
  const compareWith = watch(form, () => label.value);
  const why = added(form, "p", "", "why");
  const take = added(form, "button", "Take a snapshot");
  const problem = addProblem(form);
  let isAsking = false;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(take)) return;
    isAsking = true;
    const send = () => changeAndLook("POST", `${path}/snapshots`, { label: label.value });
    const isDone = await once(take, "Asking", problem, "No snapshot was taken", send);
    isAsking = false;
    if (isDone) {
      label.value = "";
      compareWith();
    }
    // It may not be used again yet.
    show();
  });
  // The state of the system stays the same, so this is said here.
  const doing = added(part, "p", "", "done");
  doing.role = "status";
  const failed = added(part, "p", "", "problem");

  const row = (rows, one, age, canChange, isBetween) => {
    const about = added(rows, "li", "", "row");
    const words = added(about, "div", "");
    added(words, "span", one.label ?? "No name", "title");
    words.append(" ");
    added(words, "span", `${moment(one.created_at)}, ${age}.`, "seen");
    const isReady = one.state === "ready";
    const remark = {
      taking: "It is being taken.",
      ready: one.is_newest ? "" : "Delete the newer ones first to go back to this one.",
      broken: "This one is not complete, and can only be deleted.",
    }[one.state];
    if (remark) added(words, "p", remark, "why");
    const actions = added(about, "div", "", "actions");
    const add = (text, name, className, key, onClick) => {
      addKeyed(actions, text, className, `${key}:${one.id}`, onClick).ariaLabel = `${name} ${nameOfSnapshot(one)}`;
    };
    if (canChange && isReady && one.is_newest) add("Go back", "Go back to", "", "restore", () => askToGoBack(path, parts, one));
    // It may be the one that is needed.
    if (canChange && !isBetween && one.state !== "taking") add("Delete", "Delete", "", "drop", () => askToDrop(path, one));
  };
  const showList = addArea(
    part,
    (list, all, ages, ...may) => {
      list.className = "rows";
      list.role = "group";
      list.ariaLabel = "Snapshots of this system";
      if (all.length === 0) added(list, "p", "There are none.", "none");
      const rows = added(list, "ul", "", "rows");
      all.forEach((one, at) => row(rows, one, ages[at], ...may));
    },
    true,
  );

  const show = () => {
    const { system } = parts;
    const { size, state, is_lost, is_between, snapshots, error, error_of } = system;
    const all = snapshotsOf(system);
    // One that somebody enrolled by hand has no machine that is the service's, and one that
    // was never ready nothing worth keeping.
    const wasReady = state !== "creating" && (state !== "failed" || is_lost || is_between);
    const isThere = Boolean(size && snapshots) && wasReady && state !== "deleting";
    part.parentElement.hidden = !isThere || (snapshots.max === 0 && all.length === 0);
    if (part.parentElement.hidden) return;
    const notNow = whyNotNow(system);
    const whyNot = notNow || whyNoMore(system);
    form.hidden = is_between;
    setText(why, whyNot);
    // One that is disabled would lose the focus.
    if (!isAsking) take.ariaDisabled = whyNot ? "true" : null;
    const said = { snapshot: "Taking a snapshot.", drop_snapshot: "Deleting a snapshot." };
    setText(doing, said[system.doing?.kind] ?? "");
    setText(failed, error && OF_SNAPSHOTS.has(error_of) ? sentence(error) : "");
    showList(all, all.map((one) => ageOf(one.created_at)), notNow === "", Boolean(is_between));
  };
  return show;
}

function askToGoBack(path, parts, one) {
  const { id, created_at } = one;
  const { name } = parts.system;
  confirmFirst({
    title: `Go back to ${nameOfSnapshot(one)}?`,
    texts: [
      `It was taken on ${moment(created_at)}, ${ageOf(created_at)}.`,
      "Everything that was done in the system since then is lost for good, also your files in /workspace. What you want to keep has to be pushed or copied elsewhere first.",
      "The snapshot stays, and you can go back to it again.",
      "The system is switched off meanwhile: all its terminals end, with what runs in them.",
      "Updates that were installed since then are gone, also those for security: install them again. Passwords and tokens that you have deleted from files since then are there again.",
    ],
    action: "Go back",
    doing: "Asking",
    isDanger: true,
    name,
    run: (name) => change("POST", `${path}/snapshots/${encodeURIComponent(id)}/restore`, { name }),
  });
}

function askToDrop(path, one) {
  confirmFirst({
    title: `Delete ${nameOfSnapshot(one)}?`,
    texts: ["The system stays as it is, and you cannot go back to that moment any more."],
    action: "Delete",
    doing: "Deleting",
    isDanger: true,
    run: () => change("DELETE", `${path}/snapshots/${encodeURIComponent(one.id)}`),
  });
}

// Before a system is deleted.
function snapshotsAreLost(number) {
  if (number === 0) return "";
  return number === 1 ? "Its snapshot is destroyed too." : `Its ${number} snapshots are destroyed too.`;
}

// What an administrator has to know of a lock that Proxmox has on a VM, if there is one:
// what it is, and what to do.
function aboutLock(lock, vmid) {
  if (!lock || vmid === null) return [];
  const seen = `It was seen on ${moment(lock.at)}.`;
  if (!LEFT_LOCKS.has(lock.name)) return [[`Proxmox is busy with VM ${vmid} (${lock.name}). ${seen}`, "Wait until it is done."]];
  return [
    [
      `Proxmox still has VM ${vmid} locked (${lock.name}). ${seen} This can be right: the service cannot see tasks that others have begun.`,
      `First look in Proxmox, at the VM under Task History and at the server's task list, whether a backup, a replication or another task of this VM still runs, and wait for it. Only if none does, unlock it on the server with qm unlock ${vmid}. Then the owner can try again.`,
    ],
  ];
}

// What runs or is off in an account at AWS and that no system has: it costs money all the
// same. For the page of admins too, as is the next one: what to say, and what to do.
function unknownAtAws({ unknown_instances = [] }, named) {
  return unknown_instances.map(({ instance, name, is_running, reason, system, ends_with_it }) => {
    const its = system ? ` That system is ${named.get(system) ?? system}.` : "";
    const advice = ends_with_it
      ? "It costs money until then."
      : `It costs money until somebody ends it, and the service does not. ${reason ? "" : "It may be left of a system that was forgotten, or of a database from a backup. "}Find out whose it is first.`;
    return [
      `No system here has the machine ${instance}${name ? ` (${name})` : ""} at AWS, which has this service's tags and is ${is_running ? "on" : "off"}${reason ? `: it ${reason}` : ""}.${its}`,
      advice,
    ];
  });
}

function ofSystemsAtAws({ unseen_instances = [], untagged_instances = [] }, named) {
  const of = ({ system, instance }) => `The machine ${instance} of ${named.get(system) ?? "a system"}`;
  return [
    ...unseen_instances.map((one) => [
      `${of(one)} is not shown by AWS.`,
      "It may be gone. The service goes on looking, and says so once it is sure.",
    ]),
    ...untagged_instances.map((one) => [
      `${of(one)} does not have all of its tags. The service does nothing to it until they are back.`,
      `If it is this system's, give it these tags in the AWS console: triple-c-system with ${one.system}, and triple-c-installation as the other machines here have it.`,
    ]),
  ];
}

// What changes a system for good: a rebuild, shutting it out, deleting it.
// `parts.system` is as it was seen last. Returns what shows them as they fit.
function addWays(place, path, parts, mine) {
  // One that somebody enrolled by hand has no machine that is the service's.
  const isOurs = parts.system.size !== null;
  const rebuild = addPart(place, "Rebuild", [
    "Gives it a new machine with the same files, for example if something in it is broken, or it was disconnected.",
    "Before it begins you are told what is kept and what is lost.",
  ]);
  const first = added(rebuild, "p", "", "why");
  const renew = addedButton(rebuild, "Rebuild", "", () =>
    confirmFirst({
      title: `Rebuild ${parts.system.name}?`,
      texts: [
        parts.system.rebuild_warning,
        "It is switched off meanwhile, usually for some minutes, and runs afterwards. If the new machine does not work, the one from before is put back.",
      ],
      action: "Rebuild",
      doing: "Asking",
      isDanger: true,
      run: () => change("POST", `${path}/rebuild`),
    }),
  );

  const { can } = parts.system;
  if (can) {
    const none = addPart(place, "What there is not", "A system at AWS has no snapshots, and cannot be rebuilt: if something in it breaks, it can only be repaired from inside, or deleted. Push or copy elsewhere what you want to keep.");
    if (!can.updates) added(none, "p", "This service does not update it. Update its workspace, where its terminals are, yourself: sudo apt-get update && sudo apt-get upgrade. The Ubuntu under it installs security updates by itself, but uses a new kernel only after you stop the system and start it again. Docker in it stays as it is: a newer one comes only with a new system.");
  }

  const disconnect = addPart(place, "Emergency disconnect", [
    "For when something harmful runs in it, or somebody else got in.",
    isOurs && "This is not Stop: Stop switches it off, and you can start it again at any time.",
  ].filter(Boolean));
  added(
    disconnect,
    "p",
    `Cuts all its connections at once and shuts its machine out: its terminals close, and it is given no more secrets. The machine itself goes on running, with what it has${parts.system.is_billed ? ", and costs money until it is stopped" : ""}.`,
  );
  const back = added(disconnect, "p", "");
  const cut = addedButton(disconnect, "Disconnect now", "danger", () =>
    confirmFirst({
      title: `Disconnect ${parts.system.name}?`,
      texts: [
        "All its terminals close and its machine is shut out. It does not come back by itself, and starting it does not help.",
        wayBack(parts.system),
      ],
      action: "Disconnect now",
      doing: "Disconnecting",
      isDanger: true,
      run: () => change("POST", `${path}/disconnect`),
    }),
  );

  const destroy = addPart(
    place,
    "Delete",
    isOurs ? "All its data is destroyed for good." : "Its machine is shut out, and not touched otherwise.",
  );
  const lost = added(destroy, "p", "", "why");
  added(
    destroy,
    "p",
    isOurs
      ? "Destroys the system and everything in it, also your files in /workspace. Nobody can bring them back."
      : "Removes the system from this service. The machine was not made by the service: it goes on running, and keeps its files.",
  );
  const later = added(destroy, "p", "", "none");
  const remove = addedButton(destroy, "Delete this system", "danger", () =>
    confirmFirst({
      title: `Delete ${parts.system.name}?`,
      texts: [
        parts.system.is_lost && LOST,
        getsFirstUpdates(parts.system) && "It is getting its first updates just now. The deletion does not wait for them: they are cut off. If you only want to use the system, wait: they mostly take some minutes.",
        isOurs
          ? "All its data is destroyed for good, also your files in /workspace. Nobody can bring it back. What you want to keep has to be pushed or copied elsewhere first."
          : "It is removed from this service, and its terminals close. Its machine is not touched: it goes on running, and keeps its files.",
        snapshotsAreLost(snapshotsOf(parts.system).length),
      ].filter(Boolean),
      action: isOurs ? "Delete for good" : "Delete",
      doing: "Deleting",
      isDanger: true,
      name: parts.system.name,
      run: async (name) => {
        const body = getsFirstUpdates(parts.system) ? { name, even_if_updating: true } : { name };
        const answer = await change("DELETE", path, body);
        if (answer && listing === mine) goToList();
        return answer;
      },
    }),
  );
  return () => {
    const { rebuild_warning, state, is_shut_out, is_lost, is_gone, is_between } = parts.system;
    const why = whyNotNow(parts.system);
    const focused = document.activeElement;
    // Of one that was never ready there is nothing to rebuild.
    const wasReady = state !== "failed" || is_lost || is_gone;
    rebuild.parentElement.hidden = !rebuild_warning || !wasReady || is_between || why !== "";
    const { length } = snapshotsOf(parts.system);
    const [many, them] = length === 1 ? ["1 snapshot, which belongs", "it"] : [`${length} snapshots, which belong`, "them"];
    setText(first, length > 0 ? `It has ${many} to the system disk that a rebuild replaces. Delete ${them} first.` : "");
    renew.disabled = length > 0;
    // A new machine is let in at the end, and one that is deleted never again.
    const isPassing = ["creating", "rebuilding", "deleting"].includes(state);
    setText(back, is_shut_out && !isPassing && wasReady ? `It is shut out. ${wayBack(parts.system)}` : "");
    cut.hidden = is_shut_out || state === "deleting";
    const canGo = why === "" || getsFirstUpdates(parts.system);
    remove.hidden = !canGo;
    setText(lost, is_lost && state !== "deleting" ? LOST : "");
    setText(later, canGo ? "" : why);
    // What was hidden would lose it.
    if (place.contains(focused) && focused.closest("[hidden]")) element("title").focus();
  };
}

// How a system that was shut out can be used again.
function wayBack({ rebuild_warning, state, is_lost, can }) {
  if (can?.rebuild === false) return "It cannot be used again then: you can only delete it, and its files with it.";
  if (!rebuild_warning) return "Only an administrator can help to use it again. You can also delete it.";
  if (state === "creating") return "Its creation ends, and all you can do with it then is delete it.";
  if (is_lost) return "An administrator has to look at its machine first. After that, a rebuild lets it back in.";
  return "To use it again, rebuild it: that keeps its files, and lets it back in.";
}
