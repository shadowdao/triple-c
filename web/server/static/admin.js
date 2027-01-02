"use strict";

// The page for admins: the platforms, one of them with its settings and sizes
// (#platform=ID, #platform=new; what is only at AWS is in platform-aws.js), what users may have (#limits, #limits=ID,
// #limits-group=GROUP), the backends for everybody and for teams (#backends,
// #backend=ID, #new-backend=WHOSE), the systems of everybody (#all-systems), and
// API tokens (#tokens, #new-token). The settings for Claude Code (#settings) are
// in settings.js, variables and secrets (#variables) in variables.js, and who may
// dictate (#voice) in voice-admin.js.
// The API decides who is an admin. What Proxmox, users and the service say is put
// into the page as text only. The helpers of terminal.js, manage.js and
// backends.js are used here too.

// Looks of its own count as use of the session, which would never end with them.
// So there are some only while something is under way, and no more than these
// since somebody did something here.
const LOOK_EVERY = 5 * 1000;
const MOST_LOOKS = 60;

const STATES = new Map([
  ["creating", "Being created"],
  ["starting", "Starting"],
  ["running", "Running"],
  ["unreachable", "Not connected"],
  ["stopping", "Stopping"],
  ["stopped", "Stopped"],
  ["rebuilding", "Being rebuilt"],
  ["restoring", "Going back"],
  ["updating", "Being updated"],
  ["deleting", "Being deleted"],
  ["failed", "Cannot be used"],
]);
const UNDER_WAY = new Set(["creating", "starting", "stopping", "rebuilding", "restoring", "updating", "deleting"]);

// What the API says of a platform besides its settings. All else is sent back
// when it is changed, also what this page does not know: the service refuses
// what it does not know either, so nothing is lost without a word.
const NO_SETTINGS = new Set([
  "id",
  "has_token",
  "checked_at",
  "findings",
  "api_reachable",
  "created_at",
  "version",
  "sizes",
  "in_use",
  "unreachable_since",
  "unreachable_node",
  "unknown_guests",
  "out_of_sight",
  "without_tags",
  "unknown_instances",
  "unseen_instances",
  "untagged_instances",
]);
// What a new platform blocks: the same as if the service were not told.
const BLOCKED = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "100.64.0.0/10", "169.254.0.0/16"];
const IMAGE = "ghcr.io/shadowdao/triple-c-sandbox:latest";
const MOST_SYSTEMS = 50;
const MOST_SNAPSHOTS = 10;
const LARGEST = 2 ** 31 - 1;

const BYTE = "(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])";
const ADDRESS = `${BYTE}([.]${BYTE}){3}`;
const ADDRESSES = `\\s*${ADDRESS}([\\s,]+${ADDRESS})*[\\s,]*`;

// What the service calls the fields in its refusals, and this page does not.
const FIELDS = new Map([
  ["connect_url", "Address of this service for systems"],
  ["connect_ca", "Certificate for that address"],
  ["template_vmid", "VMID of the template"],
  ["vmid_first", "First VMID"],
  ["vmid_last", "Last VMID"],
  ["max_running_cores", "Processor cores"],
  ["max_running_memory_mib", "Memory in MiB"],
  ["max_systems", "Systems"],
  ["max_cores", "Processor cores"],
  ["max_memory_mib", "Memory in MiB"],
  ["max_data_gib", "Disks in GB"],
  ["max_snapshots", "Snapshots for each system"],
  ["memory_mib", "Memory in MiB"],
  ["data_gib", "Disk in GB"],
  ["image_id", "Image"],
  ["security_group", "Security group"],
  ["instance_type", "Machine"],
]);

const NO_ADMIN = "you are not an administrator any more, and only they can do this";
const CHANGED = "it was changed meanwhile, in another window or by somebody else";

const count = (number, one, many = `${one}s`) => `${number} ${number === 1 ? one : many}`;
const isSame = (one, other) => JSON.stringify(one) === JSON.stringify(other);

// Asking the service

async function asAdmin(asking) {
  try {
    return await asking;
  } catch (error) {
    if (error.status === 403 && error.isOwn) error.message = NO_ADMIN;
    else error.message = error.message.replace(/\b[a-z]+(_[a-z]+)+\b/g, (name) => (FIELDS.has(name) ? `"${FIELDS.get(name)}"` : name));
    throw error;
  }
}

const askAdmin = (path) => asAdmin(ask(path));
const changeAsAdmin = (method, path, body) => asAdmin(change(method, path, body));

// All of them, or nothing if the user is signed out.
async function askAll(...paths) {
  const answers = await Promise.all(paths.map(askAdmin));
  return answers.includes(null) ? null : answers;
}

// Something that was not saved, because it would undo what somebody else did.
function isOther() {
  return Object.assign(new Error(CHANGED), { isOther: true });
}

// Offers what is saved now instead of what was entered.
function offerSaved(error, problem, load, why = error.message, rest = "What you have entered is still here.") {
  if (!error.isOther) return;
  problem.textContent = `Nothing was saved: ${why}. ${rest} `;
  addedButton(problem, "Load what is saved", "", load);
}

// After saving, when the look that follows has failed: what was read before is
// not what is saved.
function sayUnread(done, load) {
  done.textContent = "Saved, but it could not be read again. Before you change more: ";
  addedButton(done, "Load what is saved", "", load);
}

// What is shown

// What is looked at again: `load` asks for it, and `show` shows it.
let current = null;
let nextLook = 0;
// Checks of platforms that run, or did not work, by the platform's ID.
const checks = new Map();
// The names of those whose settings were changed while a check runs.
const toCheck = new Map();

function entitle(title) {
  element("title").textContent = title;
  setTitle(title);
}

function begin(title, part) {
  const mine = {};
  listing = mine;
  current = null;
  dropToken();
  clearTimeout(nextLook);
  document.querySelector("dialog[open]")?.close();
  drafts = [];
  entitle(title);
  element("new").hidden = true;
  element("list").hidden = false;
  element("sign-in").hidden = true;
  for (const link of element("parts").children) {
    link.ariaCurrent = link.hash === part ? "page" : null;
  }
  element("systems").replaceChildren();
  return mine;
}

// Shows a part of the page. `draw` makes it from what `load` gives, and returns
// what shows it as it is later. `isBusy` says whether it changes by itself.
async function showView(title, part, load, draw, isBusy = () => false) {
  const mine = begin(title, part);
  say("Loading.", "busy");
  try {
    const found = await load();
    if (listing !== mine || !found) return;
    say("");
    // Not before the service has answered as it only does to an admin.
    element("parts").hidden = false;
    current = { mine, load, isBusy, found, left: MOST_LOOKS, turn: 0, last: null, hasFailed: false };
    current.show = draw(element("systems"), found, mine);
    current.show(found);
    planLook();
  } catch (error) {
    if (listing !== mine) return;
    if (error.status === 403) showForAdmins();
    else say(`This cannot be shown: ${error.message}.`, "stop");
  }
}

function showForAdmins() {
  begin("For administrators");
  say("");
  element("parts").hidden = true;
  element("list").hidden = true;
  const place = element("systems");
  added(
    place,
    "p",
    "This page is for administrators, and you are not one. If you should be, or have become one just now, sign out and in again: that is when it is looked up.",
    "gone",
  );
  const link = added(place, "a", "Show my systems", "button primary");
  link.href = "/terminal";
}

function planLook() {
  clearTimeout(nextLook);
  const mine = current;
  if (!mine || document.hidden || mine.left <= 0 || !mine.isBusy(mine.found)) return;
  nextLook = setTimeout(() => {
    mine.left -= 1;
    // What is asked there is about what is shown.
    if (document.querySelector("dialog[open]")) planLook();
    else look();
  }, LOOK_EVERY);
}

// Asks again. Gives whether what is shown now is from this answer or a later one.
async function look() {
  const mine = current;
  if (!mine) return false;
  clearTimeout(nextLook);
  for (let last = (mine.last = lookOnce(mine)); ; last = mine.last) {
    const isNew = await last;
    // One that was asked for later knows more.
    if (mine.last === last) return isNew;
  }
}

async function lookOnce(mine) {
  mine.turn += 1;
  const { turn } = mine;
  const isPast = () => current !== mine || mine.turn !== turn;
  try {
    const found = await mine.load();
    if (isPast() || !found) return false;
    if (mine.hasFailed) say("");
    mine.hasFailed = false;
    mine.found = found;
    mine.show(found);
    planLook();
    return true;
  } catch (error) {
    if (isPast()) return false;
    if (error.status === 403 && !hasDraft()) showForAdmins();
    else {
      mine.hasFailed = true;
      say(`What you see may be old: ${error.message}.`, "wait");
      planLook();
    }
    return false;
  }
}

// After something that somebody did. Also what manage.js calls then.
function lookAgain() {
  if (current) current.left = MOST_LOOKS;
  return look();
}

// Names and values, as short as they are.
function addFacts(place, facts) {
  const list = added(place, "dl", "", "left");
  for (const [title, value, isFull] of facts) {
    const entry = added(list, "div", "");
    added(entry, "dt", title);
    added(entry, "dd", value, isFull ? "why" : "");
  }
}

// Fields

function addInput(place, title, value, hint = "", more = {}) {
  const cell = place.className === "pair" ? added(place, "div", "") : place;
  const input = addField(cell, title, "input", hint);
  input.autocomplete = "off";
  input.spellcheck = false;
  input.required = true;
  Object.assign(input, more);
  input.value = value ?? "";
  return input;
}

function addNumber(place, title, value, hint, min, more = {}) {
  return addInput(place, title, value, hint, { type: "number", min, max: LARGEST, step: 1, ...more });
}

function addLines(place, title, value, hint, rows) {
  const input = addField(place, title, "textarea", hint);
  input.spellcheck = false;
  input.rows = rows;
  input.value = value ?? "";
  return input;
}

// Fields side by side.
function addPair(place) {
  return added(place, "div", "", "pair");
}

// What is rarely needed. A field in it that will not do is shown.
function addMore(place, title) {
  const more = added(place, "details", "", "more");
  added(more, "summary", title);
  const fields = added(more, "div", "", "fields");
  fields.addEventListener("invalid", () => (more.open = true), true);
  return fields;
}

// What gives the value of a field. One that nobody changed gives what it was
// made from: a browser writes some texts in its own way, such as line ends.
function reading(input, original, read) {
  const first = input.value;
  return () => (input.value === first && original !== undefined ? original : read(input.value));
}

const wordsOf = (text) => text.split(/[\s,]+/).filter(Boolean);
const textOrNone = (text) => (text.trim() ? text : null);
const trimmed = (text) => text.trim();

function readAddresses(what) {
  return (text) => {
    const words = wordsOf(text);
    const isGood = words.every((word) => new RegExp(`^${ADDRESS}$`).test(word));
    if (!isGood) throw new Error(`"${what}" has something that is not an address such as 198.51.100.60`);
    return words;
  };
}

function readAllowed(text) {
  const lines = text.split("\n").map(trimmed).filter(Boolean);
  return lines.map((line, index) => {
    const [, net, port] = /^(\S+)\s+(\d+)$/.exec(line) ?? [];
    // Not what it is: it may be something that was put in the wrong place.
    if (!net || Number(port) < 1 || Number(port) > 65535) {
      throw new Error(`line ${index + 1} of "Exceptions" is not a network and a port, such as 192.0.2.10/32 443`);
    }
    return { net, port: Number(port) };
  });
}

const fieldsOf = (form) => [...form.elements].filter((field) => field.matches("input, select, textarea"));

// What tells whether something was entered in `form`. Of a token no more than
// that there is one.
function entered(form) {
  const each = (field) => {
    if (field.classList.contains("secret")) return field.value !== "";
    return ["checkbox", "radio"].includes(field.type) ? field.checked : field.value;
  };
  return () => fieldsOf(form).map(each);
}

// The end of a form: what became of it, and its button. `save` gives the answer
// to what it sends. `askFirst` calls what it is given, if and when it may go on.
function addSave(form, title, save, failed, onSaved, onError = () => {}, askFirst = (go) => go()) {
  const problem = addProblem(form);
  const done = added(form, "p", "", "done");
  done.role = "status";
  const button = added(form, "button", title, "primary");
  const submit = async () => {
    done.textContent = "";
    const mine = listing;
    const isSaved = await once(button, "Saving", problem, failed, save, (error) => onError(error, problem));
    if (listing !== mine) return;
    if (isSaved) await onSaved();
    else form.dispatchEvent(new Event("notsaved"));
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!isTooSoon(button) && button.ariaDisabled !== "true") askFirst(submit);
  });
  return { button, done, problem };
}

// Platforms

function settingsOf(platform) {
  const isSetting = (name) => !NO_SETTINGS.has(name) && !(isAtAws(platform) && NO_SETTINGS_AT_AWS.has(name));
  return Object.fromEntries(Object.entries(platform).filter(([name]) => isSetting(name)));
}

const pathOf = (id) => `/api/platforms/${encodeURIComponent(id)}`;

// Replaces the settings of a platform, if they are still those that the change
// was made from. That is for the service to say: nobody comes in between then.
async function replaceSettings({ id, version }, settings) {
  try {
    return await changeAsAdmin("PUT", pathOf(id), { ...settings(), version });
  } catch (error) {
    if (error.status === 404 && error.isOwn) error.message = "the platform was deleted meanwhile";
    if (error.status !== 409) throw error;
    // There are other reasons for this answer.
    const platforms = await askAdmin("/api/platforms").catch(() => null);
    const now = platforms?.find((one) => one.id === id);
    throw now && now.version !== version ? isOther() : error;
  }
}

// A warning that an admin has acknowledged. It counts no more.
const isKnown = (finding) => finding.level === "warning" && Boolean(finding.known);

function countOf(platform, level) {
  return platform.findings.filter((finding) => finding.level === level && !isKnown(finding)).length;
}

// Asks Proxmox or AWS whether systems could work there. What it finds is with the
// platform afterwards.
async function check(id, name) {
  if (checks.get(id)?.isRunning) return;
  const set = (state) => {
    checks.set(id, state);
    current?.show(current.found);
  };
  set({ isRunning: true });
  let error = null;
  try {
    const findings = await changeAsAdmin("POST", `${pathOf(id)}/check`);
    if (!findings) error = "you are not signed in";
    else if (!toCheck.has(id)) {
      const found = countOf({ findings }, "error");
      say(`${name} was checked: ${found ? count(found, "error") : "no errors"}.`, found ? "stop" : "ok");
    }
  } catch (failed) {
    error = failed.message;
    if (!toCheck.has(id)) say(`${name} could not be checked.`, "stop");
  }
  await lookAgain();
  const next = toCheck.get(id);
  toCheck.delete(id);
  set({ isRunning: false, error: next === undefined ? error : null });
  if (next !== undefined) await check(id, next);
}

// After a change: a check that runs already is about the settings from before.
function checkAnew(id, name) {
  if (checks.get(id)?.isRunning) toCheck.set(id, name);
  else check(id, name);
}

// What needs a look, and what to do about it. A VM that nobody here knows may
// well be somebody's, so nothing here says that one should be removed.
function attentionOf(platform, systems) {
  const { unreachable_since, unreachable_node, unknown_guests, out_of_sight, without_tags } = platform;
  const named = new Map(systems.map(({ id, name, owner }) => [id, `${name} (${owner.label})`]));
  const of = ({ system, vmid }) => `The VM ${vmid} of ${named.get(system) ?? "a system"}`;
  const found = [];
  if (unreachable_since) {
    const what = unreachable_node ? `Its node ${unreachable_node}` : isAtAws(platform) ? "AWS" : "Proxmox";
    found.push([
      `${what} has not answered as it should since ${moment(unreachable_since)}.`,
      isAtAws(platform) ? "A check says what is wrong. What else is said here may be old, and systems there cost money meanwhile." : "Look whether it runs. A check says what is wrong. What else is said here may be old.",
    ]);
  }
  if (isAtAws(platform)) found.push(...unknownAtAws(platform, named), ...ofSystemsAtAws(platform, named));
  for (const { vmid, name, marked, reason } of unknown_guests) {
    const what = `No system has the VM ${vmid}${name ? ` (${name})` : ""}`;
    const why = marked ? (reason ? `: ${reason}` : ", though it has this service's tags") : ", and it does not have this service's tags";
    found.push([`${what}${why}.`, "It may be somebody's: find out whose before you do anything to it. The service leaves it alone."]);
  }
  for (const one of out_of_sight) {
    found.push([
      `${of(one)} cannot be seen by the token.`,
      `Put it back into the pool ${platform.pool} if it was taken out, or give the token its rights again.`,
    ]);
  }
  for (const one of without_tags) {
    found.push([
      `${of(one)} does not have all of its tags. The service does nothing to it until they are back.`,
      `If it is this system's, give it these tags in Proxmox: triple-c, tcs-${one.system}, and the one that begins with tci- and that the other VMs here have.`,
    ]);
  }
  return found;
}

function addAttention(place, title, found) {
  if (found.length === 0) return;
  const section = added(place, "section", "", "attention");
  added(section, "h3", title);
  const list = added(section, "ul", "");
  for (const [what, advice] of found) {
    const item = added(list, "li", what);
    if (!advice) continue;
    item.append(" ");
    added(item, "span", advice, "advice");
  }
}

// Acknowledges a warning, or takes that back.
function addAcknowledge(item, { id, name }, finding) {
  const { text } = finding;
  const known = !isKnown(finding);
  const keyOf = (isToAdd) => (isToAdd ? `acknowledge:${id}:${text}` : `known:${id}`);
  const button = addKeyed(item, known ? "Acknowledge" : "Show as a warning again", "", `${known ? "acknowledge" : "again"}:${id}:${text}`, async () => {
    if (button.ariaDisabled === "true" || isTooSoon(button)) return;
    button.ariaDisabled = "true";
    try {
      if (!(await changeAsAdmin("PUT", `${pathOf(id)}/known-warnings`, { text, known }))) return;
      say(known ? `${name}: the warning is acknowledged.` : `${name}: it is shown as a warning again.`, "ok");
    } catch (error) {
      say(`${name}: that was not saved: ${error.message}.`, "stop");
    } finally {
      button.ariaDisabled = null;
    }
    // Another look may have drawn the button anew in the meantime.
    const hasFocus = () => document.activeElement?.dataset.key === button.dataset.key;
    const hadFocus = hasFocus();
    await lookAgain();
    // The button is gone: on to where the warning is now.
    if (!hadFocus || hasFocus()) return;
    const keyed = [...document.querySelectorAll("[data-key]")];
    keyed.find((one) => one.dataset.key === keyOf(!known))?.focus();
  });
  button.ariaLabel = `${button.textContent}: ${sentence(text)}`;
}

function addFindings(place, platform, state) {
  const { checked_at, findings } = platform;
  if (state?.isRunning) {
    added(place, "p", `Asking ${isAtAws(platform) ? "AWS" : "Proxmox"} whether systems can work there. This can take up to a minute.`, "none");
    return;
  }
  if (state?.error) added(place, "p", `The check did not work: ${state.error}.`, "problem");
  if (!checked_at) {
    added(place, "p", "Not checked since its settings were changed.", "why");
    return;
  }
  const known = findings.filter(isKnown);
  const [errors, warnings, good] = ["error", "warning", "ok"].map((level) => countOf(platform, level));
  const words = [errors ? count(errors, "error") : "no errors", warnings ? count(warnings, "warning") : "no warnings"];
  if (known.length > 0) words.push(`${known.length} acknowledged`);
  added(place, "p", `Checked ${moment(checked_at)}: ${words.join(", ")}.`, errors ? "problem" : warnings ? "why" : "done");
  const list = (inside, levels) => {
    const items = added(inside, "ul", "", "findings");
    for (const [level, title, className] of levels) {
      for (const finding of findings.filter((one) => one.level === level && !isKnown(one))) {
        const item = added(items, "li", "");
        if (title) added(item, "strong", `${title}: `, className);
        item.append(sentence(finding.text));
        if (level === "warning") addAcknowledge(item, platform, finding);
      }
    }
  };
  if (errors + warnings > 0) {
    list(place, [
      ["error", "Error", "problem"],
      ["warning", "Warning", "why"],
    ]);
  }
  if (known.length > 0) {
    const more = added(place, "details", "", "more");
    added(more, "summary", `Acknowledged warnings (${known.length})`).dataset.key = `known:${platform.id}`;
    const items = added(more, "ul", "", "findings");
    for (const finding of known) {
      const item = added(items, "li", sentence(finding.text));
      item.append(" ");
      added(item, "span", `Acknowledged by ${finding.known.by}, ${moment(finding.known.at)}.`, "advice");
      addAcknowledge(item, platform, finding);
    }
  }
  if (good > 0) {
    const more = added(place, "details", "", "more");
    added(more, "summary", `What is in order (${good})`).dataset.key = `good:${platform.id}`;
    list(more, [["ok", "", ""]]);
  }
}

function addPlatform(place, platform, systems, state, isInList) {
  const { id, name, enabled, sizes, in_use, unreachable_since } = platform;
  const section = added(place, "section", "", "system");
  const about = added(section, "div", "", "about");
  added(about, "h2", isInList ? name : "State");
  added(about, "p", enabled ? "Open to users" : "Closed", "state").dataset.state = enabled ? "running" : "stopped";
  added(about, "p", placeInWords(platform), "seen");
  const actions = added(about, "div", "", "actions");
  const button = addKeyed(actions, state?.isRunning ? "Checking" : "Check", "", `check:${id}`, () => {
    if (!isTooSoon(button)) check(id, name);
  });
  button.ariaLabel = `${button.textContent} ${name}`;
  if (state?.isRunning) button.ariaDisabled = "true";
  const change = addKeyed(actions, enabled ? "Close" : "Open to users", "", `open:${id}`, () => setOpen(platform));
  change.ariaLabel = enabled ? `Close ${name}` : `Open ${name} to users`;
  if (isInList) {
    const link = added(actions, "a", "Settings and sizes", "button");
    link.href = `#platform=${encodeURIComponent(id)}`;
    link.ariaLabel = `Settings and sizes of ${name}`;
    link.dataset.key = `settings:${id}`;
  }

  const side = added(section, "div", "", "fields");
  const { max_running_cores, max_running_memory_mib, max_data_gib } = platform;
  const isFull = (used, most) => most !== null && used >= most;
  const facts = () => [
    ["Systems", String(in_use.systems)],
    ["Running cores", `${in_use.running_cores} of ${max_running_cores}`, isFull(in_use.running_cores, max_running_cores)],
    [
      "Running memory",
      `${gigabytes(in_use.running_memory_mib)} of ${gigabytes(max_running_memory_mib)}`,
      isFull(in_use.running_memory_mib, max_running_memory_mib),
    ],
    [
      "Disks",
      max_data_gib === null ? `${in_use.data_gib} GB, no limit` : `${in_use.data_gib} GB of ${max_data_gib} GB`,
      isFull(in_use.data_gib, max_data_gib),
    ],
  ];
  addFacts(side, isAtAws(platform) ? factsAtAws(platform) : facts());
  if (sizes.length === 0) added(side, "p", "It has no sizes, so users cannot create systems on it.", "why");
  else if (isInList) added(side, "p", `Sizes: ${sizes.map((size) => size.name).join(", ")}.`, "seen");
  if (!unreachable_since) added(side, "p", `${isAtAws(platform) ? "AWS" : "Proxmox"}: no trouble is known.`, "seen");
  addAttention(side, "This needs a look", attentionOf(platform, systems));
  addFindings(side, platform, state);
}

const closingOf = (platform) =>
  isAtAws(platform)
    ? "Nobody can create systems on it then. Those that are there go on and cost money as before, and their owners can still start and stop them."
    : "Nobody can create systems on it then. Those that are there go on, and their owners can still start, stop and rebuild them.";
const BLOCKING_NOTHING =
  "Systems that are created from then on can reach whatever nothing else keeps from them: your other machines, each other and the login page of Proxmox. For those that are there nothing changes.";

// What to know before users can create systems on `platform`. A new one has
// nothing yet.
function openingOf(platform) {
  const { sizes = [], checked_at = null, findings = [] } = platform;
  const errors = countOf({ findings }, "error");
  return [
    sizes.length === 0 && "It has no sizes yet, so users cannot create systems on it: add some first.",
    !checked_at && "It was not checked since its settings were changed.",
    errors > 0 && `The last check found ${count(errors, "error")}: systems will not work.`,
    isAtAws(platform) && (!checked_at || errors > 0) && "The service opens it only after a check that found no error.",
    isAtAws(platform) ? `${platform.admins_only ? "It is for admins only: they" : "Users"} can then create systems on it, and are root in them. Each one costs money while it is on, and none stops by itself.` : "Users can then create systems on it, and are root in them. Before that, make sure that the firewall of the datacenter is on in Proxmox: while it is off, systems reach everything in their network. The service cannot see that.",
  ].filter(Boolean);
}

// Asks first, and changes nothing else about the platform.
function setOpen(platform) {
  const { id, name, enabled } = platform;
  confirmFirst({
    title: enabled ? `Close ${name}?` : `Open ${name} to users?`,
    texts: enabled ? [closingOf(platform)] : openingOf(platform),
    action: enabled ? "Close it" : "Open it",
    doing: "Saving",
    run: async () => {
      const shown = current;
      // For the form on this page, which has to know that this was not somebody
      // else. Before it is sent, since the answer may be lost.
      if (shown) shown.opened = { enabled: !enabled, version: platform.version };
      let answer = null;
      try {
        answer = await replaceSettings(platform, () => ({ ...settingsOf(platform), enabled: !enabled }));
      } catch (error) {
        if (shown && !error.isUnknown) shown.opened = null;
        // What the question is about is not what there is.
        if (error.isOther) lookAgain();
        throw error;
      }
      // Once the question is closed: it gives the focus back to what is there now.
      if (answer) setTimeout(() => checkAnew(id, name));
      return answer;
    },
  });
}

function showPlatforms() {
  const load = () => askAll("/api/platforms", "/api/admin/systems");
  const draw = (place) => {
    element("new").hidden = false;
    const show = addArea(place, (area, platforms, systems, states) => {
      if (platforms.length === 0) {
        const none = added(area, "section", "", "no-systems");
        added(none, "h2", "There are no platforms yet");
        added(none, "p", "A platform is one node of a Proxmox cluster where systems can run, with a pool, a storage, a bridge and a template. Prepare them in Proxmox first, with an API token. It can also be a part of an account at AWS.");
      }
      for (const platform of platforms) addPlatform(area, platform, systems, states[platform.id], true);
    });
    return ([platforms, systems]) => show(platforms, namesOf(systems), Object.fromEntries(checks));
  };
  return showView("Platforms", "#platforms", load, draw);
}

// What of the systems is shown with a platform. The rest may change often.
function namesOf(systems) {
  return systems.map(({ id, name, owner }) => ({ id, name, owner }));
}

// Adding a platform, or changing one. Returns what gives its settings, or says
// what is wrong with them, and the field with the token.
function addPlatformFields(form, platform) {
  const old = platform ? settingsOf(platform) : { network: { addressing: {} }, enabled: false };
  const { network } = old;
  const range = typeof network.addressing === "object" ? network.addressing : {};
  const isNew = !platform;

  const basics = addPart(form, "Name", "What it is called here.");
  const name = addInput(basics, "Name", old.name, "", { maxLength: 100 });
  const enabled = addChoice(
    basics,
    "checkbox",
    "Open to users",
    isNew ? "Leave this off until a check finds no errors and there are sizes." : "Users can create systems on it.",
  );
  enabled.checked = old.enabled;

  const has = platform?.in_use.systems > 0;
  const proxmox = addPart(form, "Proxmox", [
    "The places in Proxmox that you have prepared, by their names there.",
    has && "While it has systems, the host, node, pool, storage and bridge cannot change.",
  ].filter(Boolean));
  const url = addInput(proxmox, "URL of Proxmox", old.url, "Begins with https, and has the port, usually 8006. No path.", {
    inputMode: "url",
  });
  const tokens = [];
  const token = addInput(
    proxmox,
    "API token",
    "",
    isNew
      ? "As Proxmox showed it: user@realm!name=secret. It is stored encrypted and never shown again."
      : "Leave it empty to keep the one there is. With another URL or certificate it has to be entered again.",
    { required: isNew },
  );
  hideWhatIsIn(token, (now) => (tokens[0] = now));
  const keep = addChoice(proxmox, "checkbox", "Keep the present token", "The one that you entered last was not taken, or nobody knows whether it was.");
  const ca = addLines(
    proxmox,
    "Certificate of its authority (CA)",
    old.ca,
    "The text of /etc/pve/pve-root-ca.pem, never a private key. If it is given, no other certificate is trusted. Leave it empty if a public authority signed the one of Proxmox.",
    4,
  );
  const places = addPair(proxmox);
  const node = addInput(places, "Node", old.node);
  const pool = addInput(places, "Pool", old.pool);
  const storage = addInput(places, "Storage", old.storage);
  const bridge = addInput(places, "Bridge or VNet", old.bridge);

  const machines = addPart(form, "Machines", [
    "Each system is a copy of the template, and has a VMID from the first to the last.",
    "Nothing else may use these VMIDs.",
  ]);
  const vmids = addPair(machines);
  const template = addNumber(vmids, "VMID of the template", old.template_vmid, "", 100);
  const first = addNumber(vmids, "First VMID", old.vmid_first, "", 100);
  const last = addNumber(vmids, "Last VMID", old.vmid_last, "", 100);
  const image = addInput(machines, "Workspace image", old.image ?? IMAGE, "The container image that new and rebuilt systems run.");

  const net = addPart(form, "Network", [
    "How systems are on the network, and what they can reach.",
    "What they can reach is for systems that are created afterwards. A rebuild does not change it for the others.",
  ]);
  const ways = added(net, "fieldset", "", "choices");
  added(ways, "legend", "Addresses", "title");
  const way = (title, about) => {
    const input = addChoice(ways, "radio", title, about);
    input.name = "addressing";
    return input;
  };
  const isRange = way("A range of its own", "The service gives each system an address. Nothing else may have these, also not the DHCP server.");
  const isDhcp = way("DHCP", "The network's DHCP server gives the addresses.");
  isDhcp.checked = network.addressing === "dhcp";
  isRange.checked = !isDhcp.checked;
  const ip = { pattern: `\\s*${ADDRESS}\\s*`, title: "An address such as 198.51.100.50" };
  const ips = { pattern: ADDRESSES, title: "Addresses such as 198.51.100.1, with spaces in between" };
  const ofRange = added(net, "fieldset", "", "fields");
  ofRange.ariaLabel = "The range";
  const ends = addPair(ofRange);
  const lowest = addInput(ends, "First address", range.first, "", ip);
  const highest = addInput(ends, "Last address", range.last, "", ip);
  const gateway = addInput(ends, "Gateway", range.gateway, "", ip);
  const prefix = addNumber(ends, "Length of the network prefix", range.prefix ?? 24, "", 16, { max: 30 });
  const dns = addInput(ofRange, "DNS servers", range.dns?.join(" "), "One to three addresses.", ips);
  const except = addInput(
    ofRange,
    "Addresses in between that are taken (optional)",
    range.except?.join(" "),
    "Systems do not get these.",
    { ...ips, required: false },
  );
  const ofDhcp = added(net, "fieldset", "", "fields");
  ofDhcp.ariaLabel = "DHCP";
  const dhcpDns = addInput(
    ofDhcp,
    "DNS servers that it gives out",
    network.dns?.join(" "),
    "Up to three. Needed if they are in a network that is blocked, such as the router: names do not resolve in systems otherwise. Leave it empty if not.",
    { ...ips, required: false },
  );
  const showWay = () => {
    for (const [fields, isShown] of [
      [ofRange, isRange.checked],
      [ofDhcp, isDhcp.checked],
    ]) {
      fields.hidden = !isShown;
      // Or what is not seen would have to be filled in.
      fields.disabled = !isShown;
    }
  };
  ways.addEventListener("change", showWay);
  showWay();
  const allowed = addLines(
    net,
    "Exceptions (optional)",
    network.allowed?.map((to) => `${to.net} ${to.port}`).join("\n"),
    "What systems may reach in blocked networks: a network and a TCP port in each line, such as 192.0.2.10/32 443. Your reverse proxy has to be here if its address is private.",
    2,
  );

  const most = addPart(form, "Limits", "For all its systems together. A lower limit stops nothing: it refuses the next system or start.");
  const limits = addPair(most);
  const cores = addNumber(limits, "Processor cores", old.max_running_cores, "Of systems that run.", 1);
  const memory = addNumber(limits, "Memory in MiB", old.max_running_memory_mib, "The same. 1024 are 1 GB.", 1);
  const data = addNumber(limits, "Disks in GB", old.max_data_gib, "Of all systems, stopped ones too. Empty: no limit but the storage itself.", 1, {
    required: false,
  });

  const rare = addMore(addPart(form, "Rarely needed", "Usual networks can leave this as it is."), "Blocked networks, and how systems connect");
  const blocked = addLines(
    rare,
    "Blocked networks",
    (network.blocked ?? BLOCKED).join("\n"),
    "What systems cannot reach. At first these are all private networks. If it is empty, nothing is blocked.",
    5,
  );
  const connectUrl = addInput(
    rare,
    "Address of this service for systems",
    old.connect_url,
    "Only if systems reach it under another name than browsers do, such as wss://triple-c.example.com/connect.",
    { required: false },
  );
  const connectCa = addLines(
    rare,
    "Certificate for that address",
    old.connect_ca,
    "That of the authority, if a private one signed the certificate of your reverse proxy.",
    4,
  );

  const read = {
    origin: reading(url, old.url, trimmed),
    ca: reading(ca, old.ca, textOrNone),
    blocked: reading(blocked, network.blocked, wordsOf),
    allowed: reading(allowed, network.allowed, readAllowed),
    dns: reading(dns, range.dns, readAddresses("DNS servers")),
    except: reading(except, range.except, readAddresses("Addresses in between that are taken")),
    dhcpDns: reading(dhcpDns, network.dns, readAddresses("DNS servers that it gives out")),
    connectUrl: reading(connectUrl, old.connect_url, (text) => text.trim() || null),
    connectCa: reading(connectCa, old.connect_ca, textOrNone),
  };
  const readNetwork = () => {
    const { dns: _, ...others } = network;
    const both = { ...others, blocked: read.blocked(), allowed: read.allowed() };
    if (isDhcp.checked) return { ...both, addressing: "dhcp", dns: read.dhcpDns() };
    const addressing = {
      ...range,
      first: lowest.value.trim(),
      last: highest.value.trim(),
      prefix: Number(prefix.value),
      gateway: gateway.value.trim(),
      dns: read.dns(),
      except: read.except(),
    };
    return { ...both, addressing };
  };
  const settings = () => ({
    ...old,
    name: name.value,
    url: read.origin(),
    ca: read.ca(),
    node: node.value.trim(),
    pool: pool.value.trim(),
    storage: storage.value.trim(),
    bridge: bridge.value.trim(),
    template_vmid: Number(template.value),
    vmid_first: Number(first.value),
    vmid_last: Number(last.value),
    network: readNetwork(),
    image: image.value.trim(),
    connect_url: read.connectUrl(),
    connect_ca: read.connectCa(),
    max_running_cores: Number(cores.value),
    max_running_memory_mib: Number(memory.value),
    max_data_gib: data.value === "" ? null : Number(data.value),
    enabled: enabled.checked,
  });
  // Whether a list that has something would be empty then.
  const isUnblocking = () => (network.blocked ?? BLOCKED).length > 0 && wordsOf(blocked.value).length === 0;
  const secret = {
    inputs: tokens,
    keep,
    word: "API token",
    kept: "one",
    hasNone: !platform,
    isUnused: () => false,
    put: (whole) => (whole.token = tokens[0].value.trim()),
  };
  return { settings, secret, name, enabled, isUnblocking };
}

// The form with its button. `send` sends the settings that it is given, and which
// ones they were made from. With `isTokenLost` a token was entered before, and
// it is not known to be the platform's. `about` is what the service says of those at AWS, for
// one of them. "Token" is here whatever the service signs in with.
function addPlatformForm(place, platform, send, onSaved, onOther, isTokenLost = false, about = null) {
  let from = platform;
  const form = added(place, "form", "", "parts");
  const { settings, secret, name, enabled, isUnblocking } = about ? addAwsPlatformFields(form, platform, about) : addPlatformFields(form, platform);
  const { inputs, keep, word } = secret;
  const isTyped = () => inputs.some((input) => input.value !== "");
  let hadToken = false;
  const withoutToken = `The ${word} is not kept here: enter it again${secret.hasNone ? "" : `, or choose to keep the present ${secret.kept}`}.`;
  // Whether what was sent from here may be what is saved now.
  let mayBeOurs = false;
  // Without the token that was meant, saving must not look as if it were taken.
  const showNeed = () => {
    keep.parentElement.hidden = secret.hasNone || !isTokenLost;
    const isNeeded = secret.hasNone || (isTokenLost && !keep.checked) || (inputs.length > 1 && isTyped());
    for (const input of inputs) input.required = isNeeded && !secret.isUnused();
  };
  const loseToken = () => {
    isTokenLost = true;
    keep.checked = false;
    showNeed();
  };
  showNeed();
  keep.addEventListener("change", showNeed);
  secret.choice?.addEventListener("chosen", showNeed);
  for (const input of inputs) {
    const label = input.closest("label");
    label.addEventListener("input", () => {
      keep.checked = false;
      showNeed();
    });
    label.addEventListener("emptied", loseToken);
  }
  // The token goes out once, whatever comes of it, and is nowhere here then.
  const withToken = () => {
    const whole = settings();
    hadToken = isTyped();
    if (hadToken) secret.put(whole);
    for (const input of inputs) emptySecret(input);
    return whole;
  };
  const save = () => {
    hadToken = false;
    // Says what is wrong before anything is sent.
    settings();
    return send(withToken, from);
  };
  const askFirst = (submit) => {
    try {
      settings();
    } catch {
      // It says what is wrong, and sends nothing.
      return submit();
    }
    const isUnblocked = isUnblocking();
    const isChange = enabled.checked !== (from?.enabled ?? false);
    const { admins_only } = settings();
    const isForMore = !isChange && enabled.checked && from.admins_only === true && !admins_only;
    if (!isChange && !isUnblocked && !isForMore) return submit();
    const called = from?.name ?? "the platform";
    // As it is now, since the form may be from before a check, but for whom the form says.
    const opening = () => openingOf({ ...current?.found.platform, admins_only });
    const [title, texts, action] = isForMore
      ? [`Open ${called} to all users?`, ["Until now it was for admins only.", ...opening()], "Save and open it to all"]
      : !isChange
        ? ["Block nothing?", [], "Save it"]
        : enabled.checked
          ? [`Open ${called} to users?`, opening(), "Save and open it"]
          : [`Close ${called}?`, [closingOf(from)], "Save and close it"];
    confirmFirst({
      title,
      texts: [...texts, isUnblocked && BLOCKING_NOTHING, platform && "What else you have changed is saved with this."].filter(Boolean),
      action,
      doing: "Saving",
      run: () => {
        document.querySelector("dialog[open]").close();
        // It goes on beside the form, which has what was entered.
        submit();
        return null;
      },
    });
  };
  const end = added(form, "div", "", "end");
  const failed = platform ? "The settings were not saved" : "The platform was not added";
  const parts = addSave(form, platform ? "Save settings" : "Add platform", save, failed, () => {
    mayBeOurs = true;
    return onSaved();
  }, (error, problem) => {
    if (error.isUnknown) mayBeOurs = true;
    if (error.isOther) {
      const why = mayBeOurs ? "it is not as it was, perhaps because your last try was saved after all" : error.message;
      const rest = hadToken ? `What else you have entered is still here. ${withoutToken}` : undefined;
      return offerSaved(error, problem, () => onOther(isTokenLost), why, rest);
    }
    if (error.isUnknown && !platform) {
      problem.textContent = `It is not known whether the platform was added: ${error.message}. Look at the list of platforms before you try again.`;
    }
  }, askFirst);
  form.addEventListener("notsaved", () => {
    if (!hadToken) return;
    loseToken();
    if (!parts.problem.textContent.includes(withoutToken)) parts.problem.append(` ${withoutToken}`);
  });
  end.append(parts.problem, parts.done, parts.button);
  added(end, "p", `It is checked at once. A check changes nothing ${about ? "at AWS" : "in Proxmox"}.`, "hint");
  const value = entered(form);
  const first = value();
  const remember = watch(form, value);
  // Takes in that somebody has opened or closed it here, if nothing else is
  // different. Then the rest of the form is as good as before. `version` is what
  // that was made from: another token does not show in the settings.
  const follow = (now, version) => {
    if (from.version !== version) return;
    if (!isSame({ ...settingsOf(from), enabled: now.enabled }, settingsOf(now))) return;
    from = now;
    enabled.checked = now.enabled;
    first[fieldsOf(form).indexOf(enabled)] = now.enabled;
    remember(first);
  };
  return { ...parts, name, follow, remember };
}

function showNewPlatform() {
  const draw = (place) => {
    element("list").hidden = true;
    let made = null;
    const send = async (settings) => {
      made = await changeAsAdmin("POST", "/api/platforms", settings());
      return made;
    };
    const onSaved = async () => {
      // Going back must not lead to an empty form.
      await go(`#platform=${encodeURIComponent(made.id)}`, true);
      checkAnew(made.id, made.name);
    };
    const what = addPart(place, "Where systems run", "This cannot change later.");
    const kinds = added(what, "fieldset", "", "choices");
    added(kinds, "legend", "Kind of platform", "title");
    const problem = addProblem(what);
    // Both stay, with what was entered.
    const forms = new Map();
    const addKind = (kind, title, text, load) => {
      const input = addChoice(kinds, "radio", title, text);
      input.name = "kind";
      input.addEventListener("change", async () => {
        problem.textContent = "";
        for (const [other, part] of forms) part.hidden = other !== kind;
        if (forms.has(kind)) return;
        const part = added(place, "div", "");
        forms.set(kind, part);
        try {
          const about = await load();
          if (about) addPlatformForm(part, null, send, onSaved, undefined, false, about.types && about);
          else askToSignIn(problem);
        } catch (error) {
          forms.delete(kind);
          part.remove();
          input.checked = false;
          problem.textContent = `This cannot be shown: ${error.message}. Choose it again.`;
        }
      });
      return input;
    };
    const first = addKind("proxmox", "Proxmox", "A node of your own, with a pool, a storage, a bridge and a template.", async () => ({}));
    addKind("aws", "AWS", "Machines that Amazon rents out by the hour, in an account of yours.", aboutAws);
    first.checked = true;
    const part = added(place, "div", "");
    forms.set("proxmox", part);
    addPlatformForm(part, null, send, onSaved).name.focus();
    return () => {};
  };
  // What it gives is not needed here, but only admins get it.
  return showView("Add a platform", "#platforms", () => askAdmin("/api/platforms"), draw);
}

function showPlatform(id) {
  let about = null;
  const load = async () => {
    const found = await askAll("/api/platforms", "/api/admin/systems");
    if (!found) return null;
    const [platforms, systems] = found;
    const platform = platforms.find((one) => one.id === id) ?? null;
    about ??= isAtAws(platform) ? await aboutAws() : null;
    if (isAtAws(platform) && !about) return null;
    return { platform, systems: namesOf(systems) };
  };
  const draw = (place, { platform }, mine) => {
    if (!platform) return showGonePlatform;
    const showState = addArea(place, (area, now, systems, state) => addPlatform(area, now, systems, state, false));
    const sizes = addSizesPart(place, id, about);
    const settings = added(place, "div", "");
    const showEnd = addArea(place, addDeletion);
    let form = null;
    // Only when somebody asks for it: a look must not undo what is being typed.
    const addForm = (now, isTokenLost = false) => {
      settings.replaceChildren();
      const send = (body, from) => replaceSettings(from, body);
      const loadSaved = async (isTokenLost) => {
        const isNew = await lookAgain();
        if (listing === mine && isNew && current?.found.platform) addForm(current.found.platform, isTokenLost).button.focus();
      };
      const onSaved = async () => {
        // Nothing of it is lost when somebody leaves now.
        form.remember();
        const isNew = await lookAgain();
        if (listing !== mine || !current?.found.platform) return;
        if (isNew) {
          const again = addForm(current.found.platform);
          again.done.textContent = "Saved.";
          again.button.focus();
        } else sayUnread(form.done, () => loadSaved(false));
        checkAnew(id, current.found.platform.name);
      };
      form = addPlatformForm(settings, now, send, onSaved, loadSaved, isTokenLost, about);
      return form;
    };
    addForm(platform);
    return ({ platform: now, systems }) => {
      if (!now) return showGonePlatform();
      entitle(now.name);
      if (now.enabled === current.opened?.enabled) {
        form.follow(now, current.opened.version);
        current.opened = null;
      }
      showState(now, systems, checks.get(id));
      sizes(now.sizes);
      showEnd(id, now.name, now.in_use.systems, now.kind, now.signs_in_with);
    };
  };
  return showView("Platform", "#platforms", load, draw);
}

function showGonePlatform() {
  if (hasDraft()) {
    current = null;
    say("This platform was deleted. What you have entered cannot be saved any more, but you can still copy it.", "stop");
    return;
  }
  begin("There is no such platform", "#platforms");
  say("");
  element("list").hidden = true;
  added(element("systems"), "p", "It was deleted, or the address is wrong.", "gone");
}

function addDeletion(place, id, name, systems, kind, signsInWith) {
  const [secret, stays] = isAtAws({ kind })
    ? [signsInWith === "key" ? "the access key" : "", "Nothing is changed at AWS: the network, the image, the user and its key stay there. The image goes on costing up to $1 a month."]
    : ["the API token", "Nothing is changed in Proxmox: the pool, the template and the token stay there."];
  const part = addPart(place, "Delete", `Removes the platform and its sizes from this service${secret && `, and ${secret} with it`}. Nothing is changed ${isAtAws({ kind }) ? "at AWS" : "in Proxmox"}.`);
  if (systems > 0) {
    added(part, "p", `It has ${count(systems, "system")}. Delete or forget ${systems === 1 ? "it" : "them"} first, under "All systems".`, "none");
    return;
  }
  addKeyed(part, "Delete this platform", "danger", "delete", () =>
    confirmFirst({
      title: `Delete ${name}?`,
      texts: [`${inARow(["Its settings", "its sizes", secret].filter(Boolean))} are gone for good. ${stays}`],
      action: "Delete it",
      doing: "Deleting",
      isDanger: true,
      run: async () => {
        const answer = await changeAsAdmin("DELETE", pathOf(id));
        if (answer) go("#platforms", true);
        return answer;
      },
    }),
  );
}

// Sizes

// `about` is what the service says of platforms at AWS, for one of them.
function addSizesPart(place, id, about) {
  const part = addPart(place, "Sizes", [
    "What users choose from when they create a system here.",
    "A size cannot be changed, only deleted and added anew. Systems that have it stay as they are.",
  ]);
  const show = addArea(part, (area, sizes) => {
    area.className = "fields";
    if (sizes.length === 0) added(area, "p", "No sizes yet.", "none");
    const rows = added(area, "ul", "", "rows");
    for (const size of sizes) {
      const row = added(rows, "li", "", "row");
      const words = added(row, "div", "");
      added(words, "span", size.name, "title");
      added(words, "span", `${sizeInWords(size)}${size.instance_type ? `, as ${size.instance_type}` : ""}.`, "seen");
      const remove = addKeyed(row, "Delete", "", `size:${size.id}`, () => deleteSize(size));
      remove.ariaLabel = `Delete the size ${size.name}`;
    }
  });
  const form = added(part, "form", "", "fields");
  added(form, "h3", "Add a size");
  const fields = addPair(form);
  const { name, read } = about ? addAwsSizeFields(fields, about) : addSizeFields(fields);
  const save = () => changeAsAdmin("POST", `${pathOf(id)}/sizes`, read());
  const { button, done } = addSave(form, "Add size", save, "The size was not added", async () => {
    form.reset();
    done.textContent = "Added.";
    name.focus();
    await lookAgain();
  });
  button.className = "";
  watch(form, entered(form));
  return show;
}

function addSizeFields(place) {
  const name = addInput(place, "Name", "", "", { maxLength: 100 });
  const cores = addNumber(place, "Processor cores", "", "", 1, { max: 512 });
  const memory = addNumber(place, "Memory in MiB", "", "At least 1024, which are 1 GB.", 1024, { max: 4 * 1024 * 1024 });
  const data = addNumber(place, "Disk in GB", "", "For the home folder and /workspace.", 1, { max: 64 * 1024 });
  const read = () => ({
    name: name.value,
    cores: Number(cores.value),
    memory_mib: Number(memory.value),
    data_gib: Number(data.value),
  });
  return { name, read };
}

function deleteSize({ id, name }) {
  confirmFirst({
    title: `Delete the size ${name}?`,
    texts: [
      "Nobody can choose it any more. Systems that have it stay as they are.",
      "If you add it again, it is another one: users whose limits name their sizes do not get it by themselves.",
    ],
    action: "Delete it",
    doing: "Deleting",
    run: () => changeAsAdmin("DELETE", `/api/sizes/${encodeURIComponent(id)}`),
  });
}

// Limits

function limitsOf({ max_systems, max_cores, max_memory_mib, max_data_gib, max_snapshots, sizes }) {
  return { max_systems, max_cores, max_memory_mib, max_data_gib, max_snapshots, sizes };
}

function limitsInWords({ max_systems, max_cores, max_memory_mib, max_data_gib, max_snapshots, sizes }, chosenInWords = ({ length }) => count(length, "size")) {
  const chosen = sizes === null ? "all sizes" : sizes.length === 0 ? "no size" : chosenInWords(sizes);
  const snapshots = max_snapshots === 0 ? "no snapshots" : `${count(max_snapshots, "snapshot")} for each system`;
  return `${count(max_systems, "system")}, ${coresInWords(max_cores)}, ${gigabytes(max_memory_mib)} memory, ${max_data_gib} GB disks, ${snapshots}, ${chosen}.`;
}

// `path` is where they are saved. `was` is what `find` made of the answer at
// `from` that the form is about: nobody undoes a change that they have not seen.
// `addFirst` adds fields of its own, and gives what is sent of them.
function addLimitsForm(place, limits, platforms, { path, from = path, find, was, addFirst = () => () => ({}) }, onSaved, onOther) {
  const form = added(place, "form", "", "fields");
  const more = addFirst(form);
  const pair = addPair(form);
  const systems = addNumber(pair, "Systems", limits.max_systems, `All, also stopped and failed ones. At most ${MOST_SYSTEMS}.`, 0, {
    max: MOST_SYSTEMS,
  });
  const cores = addNumber(pair, "Processor cores", limits.max_cores, "Of systems that run, or are to.", 0);
  const memory = addNumber(pair, "Memory in MiB", limits.max_memory_mib, "The same. 1024 are 1 GB.", 0);
  const data = addNumber(pair, "Disks in GB", limits.max_data_gib, "Of all, also stopped and failed ones.", 0);
  const snapshots = addNumber(
    form,
    "Snapshots for each system",
    limits.max_snapshots,
    "0 switches them off. Each can grow to the size of the system's disks: with 2, a system may take three times its space.",
    0,
    { max: MOST_SNAPSHOTS },
  );
  const choices = added(form, "fieldset", "", "choices");
  added(choices, "legend", "Sizes for new systems", "title");
  const way = (title, about) => {
    const input = addChoice(choices, "radio", title, about);
    input.name = "sizes";
    return input;
  };
  const isAll = way("All sizes", "Also those that are added later.");
  const isSome = way("Only these", "Systems that have another size already go on as before.");
  isAll.checked = limits.sizes === null;
  isSome.checked = !isAll.checked;
  const some = added(form, "fieldset", "", "fields");
  some.ariaLabel = "Sizes that can be chosen";
  const chosen = platforms.flatMap((platform) =>
    platform.sizes.map((size) => {
      const about = `${sizeInWords(size)}. On ${platform.name}${platform.enabled ? "" : ", which is closed"}.`;
      const input = addChoice(some, "checkbox", size.name, about);
      input.checked = limits.sizes?.includes(size.id) ?? false;
      return [size.id, input];
    }),
  );
  if (chosen.length === 0) added(some, "p", "There are no sizes yet.", "none");
  const showSome = () => {
    some.hidden = !isSome.checked;
  };
  choices.addEventListener("change", showSome);
  showSome();
  const save = async () => {
    const now = await askAdmin(from);
    if (!now) return null;
    if (!isSame(find(now), was)) throw isOther();
    return changeAsAdmin("PUT", path, {
      ...more(),
      max_systems: Number(systems.value),
      max_cores: Number(cores.value),
      max_memory_mib: Number(memory.value),
      max_data_gib: Number(data.value),
      max_snapshots: Number(snapshots.value),
      sizes: isAll.checked ? null : chosen.filter(([, input]) => input.checked).map(([id]) => id),
    });
  };
  const parts = addSave(form, "Save limits", save, "The limits were not saved", onSaved, (error, problem) =>
    offerSaved(error, problem, onOther),
  );
  return { ...parts, remember: watch(form, entered(form)) };
}

const ABOUT_LIMITS = [
  "So much one user may have, on all platforms together.",
  "A lower limit stops nothing: it refuses the next system or start.",
];

const peopleOf = (users) => users.map(({ id, label, email }) => ({ id, label, email }));

const loadLimits = async () => {
  const found = await askAll("/api/limits", "/api/platforms", "/api/users", KNOWN_GROUPS);
  if (!found) return null;
  const [limits, platforms, users, groups] = found;
  const sizes = platforms.map(({ name, enabled, sizes }) => ({ name, enabled, sizes }));
  return { limits, platforms: sizes, groups, users: peopleOf(users) };
};

function userInWords({ label, email }) {
  return email && email !== label ? `${label} (${email})` : label;
}

// What admins call a group, if they gave it a name, and the group itself.
const nameOf = ({ group, name }) => name ?? group;

function groupInWords({ group, name }) {
  return name && name !== group ? `${name} (${group})` : group;
}

const inARow = (words) => (words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${words.at(-1)}` : words.join());

// Whose limits these are, what they are, and what can be done about them.
function addLimitsRow(rows, title, name, limits, more, hash, key, onRemove) {
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", title, "title");
  added(words, "span", limitsInWords(limits) + more, "seen");
  const actions = added(row, "div", "", "actions");
  const link = added(actions, "a", "Change", "button");
  link.href = hash;
  link.ariaLabel = `Change the limits of ${name}`;
  link.dataset.key = `limits:${key}`;
  const remove = addKeyed(actions, "Remove", "", `remove:${key}`, onRemove);
  remove.ariaLabel = `Remove the limits of ${name}`;
}

// Asks before the limits at `path` are removed. `find` gives them from an answer
// of `/api/limits`, or null, and `seen` is what it gave when they were shown:
// what somebody else has changed since then is said, and only then removed.
function confirmRemoval(name, texts, path, find, seen) {
  const others = (now) => {
    if (!now) return "they are removed already";
    const platforms = current?.found.platforms ?? [];
    const names = new Map(platforms.flatMap(({ sizes }) => sizes.map((size) => [size.id, size.name])));
    const words = limitsInWords(now, (sizes) => `only ${inARow(sizes.map((id) => names.get(id) ?? "one that is new"))}`);
    const isNamed = (now.name ?? null) === (seen?.name ?? null);
    const called = now.name ? `is called ${now.name}` : "has no name";
    return `${CHANGED}. They are now: ${words}${isNamed ? "" : ` The group ${called} now.`}`.replace(/\.$/, "");
  };
  confirmFirst({
    title: `Remove the limits of ${name}?`,
    texts,
    action: "Remove them",
    doing: "Removing",
    run: async () => {
      const limits = await askAdmin("/api/limits");
      if (!limits) return null;
      const now = find(limits);
      if (isSame(now, seen)) return now ? changeAsAdmin("DELETE", path) : true;
      // The list behind the question is to say the same.
      await lookAgain();
      const why = others(now);
      seen = now;
      throw Object.assign(new Error(why), { isOther: true });
    },
  });
}

const pathOfGroup = (group) => `/api/limits/groups?group=${encodeURIComponent(group)}`;

// What was entered with a group on the way to its form.
let named = null;

function addGroupsPart(place) {
  const part = addPart(place, "For groups", [
    "What each member may have, instead of the limits for everybody. Of several groups the highest of each counts.",
    "Who is added to a group has them after signing in again.",
  ]);
  const showRows = addArea(part, (area, groups) => {
    area.className = "fields";
    if (groups.length === 0) added(area, "p", "No group has limits.", "none");
    const rows = added(area, "ul", "", "rows");
    for (const one of groups) {
      const more = groupInWords(one) === one.group ? "" : ` Group ${one.group}.`;
      const hash = `#limits-group=${encodeURIComponent(one.group)}`;
      addLimitsRow(rows, nameOf(one), groupInWords(one), one, more, hash, one.group, () => removeGroupLimits(one));
    }
  });
  // Not drawn anew, or what is typed would be lost.
  const form = added(part, "form", "", "fields");
  const pair = addPair(form);
  const group = addGroupChoice(pair);
  const name = addInput(pair, "Name (optional)", "", NAME_OF_A_GROUP, { required: false, maxLength: 100 });
  addWhoseGroups(form);
  added(form, "button", "Set limits for this group", "wraps");
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    mayLeave(() => {
      named = { group: group.value(), name: name.value };
      go(`#limits-group=${encodeURIComponent(group.value())}`);
    });
  });
  return ({ groups }, known) => {
    showRows(groups);
    group.show(known);
  };
}

const NAME_OF_A_GROUP = "Only for reading, if the provider sends IDs.";

function removeGroupLimits(one) {
  const texts = [
    "Its members have those of their other groups, or else the ones for everybody. Who has limits of their own keeps them.",
    "Systems that they have stay as they are.",
  ];
  const find = ({ groups }) => groups.find(({ group }) => group === one.group) ?? null;
  confirmRemoval(groupInWords(one), texts, pathOfGroup(one.group), find, one);
}

function showLimits() {
  const draw = (place, first, mine) => {
    const part = addPart(place, "For everybody", [...ABOUT_LIMITS, "Groups and users with limits of their own have those instead."]);
    const holder = added(part, "div", "", "fields");
    const addForm = ({ limits, platforms }) => {
      holder.replaceChildren();
      const again = async (text) => {
        const isNew = await lookAgain();
        if (listing !== mine || !isNew) return false;
        const { done, button } = addForm(current.found);
        done.textContent = text;
        button.focus();
        return true;
      };
      const load = () => again("");
      const onSaved = async () => {
        form.remember();
        if (!(await again("Saved.")) && listing === mine) sayUnread(form.done, load);
      };
      const find = (now) => limitsOf(now.default);
      const was = find(limits);
      const form = addLimitsForm(holder, was, platforms, { path: "/api/limits", find, was }, onSaved, load);
      return form;
    };
    addForm(first);
    const showGroups = addGroupsPart(place);
    const own = addPart(place, "For one user", "Limits of their own, instead of those for groups and for everybody.");
    // Who was chosen, also when the list is drawn anew.
    let chosen = null;
    const show = addArea(own, (area, limits, users) => {
      area.className = "fields";
      const known = new Map(users.map((user) => [user.id, user]));
      if (limits.users.length === 0) added(area, "p", "Nobody has limits of their own.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const user of limits.users) {
        const name = userInWords(known.get(user.user) ?? user);
        const hash = `#limits=${encodeURIComponent(user.user)}`;
        addLimitsRow(rows, name, name, user, "", hash, user.user, () => removeLimits(user, name));
      }
      const has = new Set(limits.users.map(({ user }) => user));
      const others = users.filter(({ id }) => !has.has(id));
      if (others.length === 0) return;
      const select = addField(area, "Another user", "select");
      for (const user of others) added(select, "option", userInWords(user)).value = user.id;
      select.dataset.key = "user";
      if (others.some(({ id }) => id === chosen)) select.value = chosen;
      select.addEventListener("change", () => (chosen = select.value));
      addKeyed(area, "Set limits for this user", "wraps", "set", () => {
        mayLeave(() => go(`#limits=${encodeURIComponent(select.value)}`));
      });
    });
    return ({ limits, users, groups }) => {
      showGroups(limits, groups);
      show(limits, users);
    };
  };
  return showView("Limits", "#limits", loadLimits, draw);
}

function removeLimits(own, name) {
  const texts = ["Those of their groups are theirs again, or else the ones for everybody. Systems that they have stay as they are."];
  const path = `/api/users/${encodeURIComponent(own.user)}/limits`;
  // Without the user's label, which may change with a sign-in.
  const find = ({ users }) => {
    const found = users.find(({ user }) => user === own.user);
    return found ? limitsOf(found) : null;
  };
  confirmRemoval(name, texts, path, find, limitsOf(own));
}

// The form for the limits of one user or group. `addAbout` adds the part that it
// is in, and `limitsNow` and `formOf` say what is in it and how it is saved, all
// from what is known now.
function addOwnLimits(place, first, mine, addAbout, limitsNow, formOf) {
  const about = added(place, "div", "");
  const addForm = (found) => {
    about.replaceChildren();
    const onOther = async () => {
      const isNew = await lookAgain();
      if (listing === mine && isNew) addForm(current.found).button.focus();
    };
    const part = addAbout(about, found);
    return addLimitsForm(part, limitsNow(found), found.platforms, formOf(found), () => go("#limits", true), onOther);
  };
  addForm(first);
  return () => {};
}

function showLimitsOfGroup(id) {
  let group;
  try {
    group = decodeURIComponent(id);
  } catch {
    return go("#limits", true);
  }
  // Gone with a reload or on the way back, as whatever else is typed.
  const typed = named?.group === group ? named.name.trim() : "";
  named = null;
  const find = (limits) => limits.groups.find((one) => one.group === group) ?? null;
  const draw = (place, first, mine) => {
    entitle(`Limits of ${typed || nameOf(find(first.limits) ?? { group })}`);
    let isFirst = true;
    const addAbout = (about, { limits }) =>
      addPart(about, "Limits", [
        "So much each member may have, on all platforms together. Of several groups the highest of each counts.",
        ABOUT_LIMITS[1],
        `The group: ${group}`,
        find(limits) ? "These are the group's." : "It has none yet: these are the ones for everybody.",
        !limits.known_groups.includes(group) && STRANGE_GROUP,
      ].filter(Boolean));
    const formOf = ({ limits }) => {
      const was = find(limits);
      const given = (isFirst && typed) || (was?.name ?? "");
      isFirst = false;
      const addFirst = (form) => {
        const name = addInput(addPair(form), "Name (optional)", given, NAME_OF_A_GROUP, { required: false, maxLength: 100 });
        return () => ({ name: name.value.trim() || null });
      };
      return { path: pathOfGroup(group), from: "/api/limits", find, was, addFirst };
    };
    const limitsNow = ({ limits }) => limitsOf(find(limits) ?? limits.default);
    return addOwnLimits(place, first, mine, addAbout, limitsNow, formOf);
  };
  return showView("Limits of a group", "#limits", loadLimits, draw);
}

function showLimitsOf(id) {
  const path = `/api/users/${encodeURIComponent(id)}/limits`;
  // What holds for the user, and why. The names of groups say nothing about that.
  const find = ({ limits, from }) => ({ limits, kind: from.kind });
  const load = async () => {
    const holds = askAdmin(path).catch((error) => {
      if (error.status === 404) return "nobody";
      throw error;
    });
    const [found, own] = await Promise.all([loadLimits(), holds]);
    return found && own && { ...found, own };
  };
  const whence = ({ kind, groups }) => {
    if (kind === "user") return "These are the user's own.";
    if (kind === "everybody") return "The user has none of their own: these are the ones for everybody.";
    return `The user has none of their own: these come from the ${groups.length === 1 ? "group" : "groups"} ${inARow(groups)}.`;
  };
  const draw = (place, first, mine) => {
    const user = first.users.find((one) => one.id === id);
    if (!user || first.own === "nobody") {
      added(place, "p", "There is no such user.", "gone");
      return () => {};
    }
    const name = userInWords(user);
    entitle(`Limits of ${name}`);
    const addAbout = (about, { own }) => addPart(about, "Limits", [...ABOUT_LIMITS, whence(own.from)]);
    const formOf = ({ own }) => ({ path, find, was: find(own) });
    return addOwnLimits(place, first, mine, addAbout, ({ own }) => own.limits, formOf);
  };
  return showView("Limits of a user", "#limits", load, draw);
}

// Backends for everybody and for teams

async function loadSharedBackends() {
  const found = await loadBackends(askAdmin);
  // The service gives everybody those that they can use.
  if (found && !found.isAdmin) throw failure(NO_ADMIN, 403, false, true);
  return found;
}

function showBackends() {
  const load = async () => {
    const [found, asked] = await Promise.all([loadSharedBackends(), askAll("/api/backend-rules")]);
    return found && asked && { ...found, rules: asked[0].rules };
  };
  const draw = (place) => {
    const show = addBackends(place, true, askAdmin, changeAsAdmin, rulesOf, addWayToWhoMay);
    addWayToTeams(place);
    const showRules = addWayToRules(place);
    return (found) => {
      show(found);
      showRules(found);
    };
  };
  return showView("Backends", "#backends", load, draw);
}

function showBackend(which) {
  const draw = (place, found, mine) => {
    const onSaved = () => go("#backends", true);
    const where = added(place, "div", "");
    addBackendPage(where, found, { ...which, isForAdmins: true }, mine, loadSharedBackends, changeAsAdmin, onSaved);
    return () => {};
  };
  return showView("Backend", "#backends", loadSharedBackends, draw);
}

function showSharedSettings() {
  const loadSettings = () => askAdmin("/api/settings");
  const load = async () => {
    const [settings, rules, known] = (await askAll("/api/settings", EDITOR_RULES, KNOWN_GROUPS)) ?? [];
    return settings && { settings, rules, known };
  };
  const draw = (place, found, mine) => {
    const showSettings = addSharedSettings(place, found.settings, mine, loadSettings, changeAsAdmin);
    const showEditor = addEditorRules(place);
    return (now) => {
      showSettings(now.settings);
      showEditor(now);
    };
  };
  return showView("Settings", "#settings", load, draw);
}

// The systems of everybody

// What the service says of one that it has forgotten, until the page is left.
let forgotten = [];

function noticesOf({ leftovers, unknown_disks, lock, vmid }) {
  const found = aboutLock(lock, vmid);
  for (const { volume, since, error } of leftovers) {
    const why = error ? ` The last try failed: ${sentence(error)}` : "";
    found.push([`Since ${moment(since)} the disk ${volume} is left of a rebuild.${why}`, "The service destroys it by itself, and the system can be used meanwhile."]);
  }
  for (const { slot, volume } of unknown_disks) {
    const cannot = /^unused\d+$/.test(slot) ? "rebuilt or deleted" : "started, rebuilt or deleted";
    found.push([
      `Its VM has ${volume ? `the disk ${volume}` : "a disk"} in ${slot}, which the service does not know and does not touch.`,
      `Look whose it is, and take it out of the VM in Proxmox. Until then the system cannot be ${cannot}.`,
    ]);
  }
  return found;
}

function addAnySystem(place, system) {
  const { id, name, owner, state, size, platform, vmid, address, error, snapshots } = system;
  const section = added(place, "section", "", "system");
  const about = added(section, "div", "", "about");
  added(about, "h2", name);
  added(about, "p", STATES.get(state) ?? state, "state").dataset.state = state;
  added(about, "p", size ? `${sizeInWords(size)}.` : "Enrolled by hand.", "seen");
  const actions = added(about, "div", "", "actions");
  const which = `${name} of ${owner.label}`;
  const add = (text, className, key, onClick) => {
    addKeyed(actions, text, className, `${key}:${id}`, onClick).ariaLabel = `${text} ${which}`;
  };
  const hasMachine = vmid !== null || Boolean(system.instance_id);
  if (hasMachine && (["running", "unreachable", "starting", "updating"].includes(state) || system.first_updates)) {
    add("Stop", "", "stop", () => stopSystem(system, which));
  }
  if (state !== "deleting") add("Delete", "danger", "delete", () => deleteSystem(system, which));
  // The service decides whether it may be: only after a deletion that failed, or
  // while Proxmox is away in the middle of one.
  if (state === "deleting" || error !== null) add("Forget", "danger", "forget", () => forgetSystem(system, which));

  const side = added(section, "div", "", "fields");
  addFacts(side, [
    ["Owner", owner.label],
    ["Platform", platform ?? "None"],
    isOnAws(system) ? ["Machine at AWS", system.instance_id ?? (system.is_made ? "Not known yet" : "None")] : ["VMID", vmid === null ? "None" : String(vmid)],
    ["Address", address ?? (size && !isOnAws(system) ? "From DHCP" : "Not known")],
  ]);
  if (isOnAws(system) && system.is_made && !system.is_gone) added(side, "p", state === "stopped" ? "It is off, and its disks cost a little." : "It costs money for every hour that it is on.", "seen");
  if (error) added(side, "p", sentence(error), "problem");
  if (snapshots.length > 0) added(side, "h3", `It has ${count(snapshots.length, "snapshot")}`);
  const rows = added(side, "ul", "", "rows");
  for (const one of snapshots) {
    const row = added(rows, "li", "", "row");
    const words = added(row, "div", "");
    added(words, "span", moment(one.created_at), "title");
    words.append(" ");
    added(words, "span", `Taken ${ageOf(one.created_at)}.`, "seen");
    const remove = addKeyed(row, "Delete", "", `snapshot:${one.id}`, () => deleteSnapshot(system, one, which));
    remove.ariaLabel = `Delete the snapshot of ${moment(one.created_at)} of ${which}`;
  }
  addAttention(side, "This needs a look", noticesOf(system));
}

const adminPathOf = ({ id }) => `/api/admin/systems/${encodeURIComponent(id)}`;

function deleteSnapshot(system, { id, created_at }, which) {
  confirmFirst({
    title: `Delete a snapshot of ${which}?`,
    texts: [
      `It was taken on ${moment(created_at)}, ${ageOf(created_at)}. Its owner cannot go back to it any more.`,
      "The system stays as it is, and the room that the snapshot takes on the storage is free again.",
    ],
    action: "Delete",
    doing: "Deleting",
    isDanger: true,
    run: () => changeAsAdmin("DELETE", `${adminPathOf(system)}/snapshots/${encodeURIComponent(id)}`),
  });
}

// What the service says too, if it began after the page was read.
const IS_UPDATING = "Updates are being installed in it, and that is cut off then. The system may not start again. Mostly it repairs itself when it starts; if not, only a rebuild helps, which keeps its files. An update ends by itself, nearly always within 4 hours.";

const FIRST_UPDATES = "They are its first ones, since it is new or was just rebuilt. Its set-up, which clones its repositories and runs its script, comes after them and is left out then. Its owner can run that later.";

function stopSystem(system, which) {
  const isUpdating = system.state === "updating" || system.first_updates;
  confirmFirst({
    title: `Stop ${which}${isUpdating ? " in the middle of an update" : ""}?`,
    texts: [...(isUpdating ? [IS_UPDATING] : []), ...(system.first_updates ? [FIRST_UPDATES] : []), "Everything that runs in it ends, also what runs in its terminals.", "Its files are kept. Its owner can start it again, if their limits and those of the platform allow it then."],
    action: "Stop it",
    doing: "Stopping",
    isDanger: isUpdating,
    run: () => changeAsAdmin("POST", `${adminPathOf(system)}/stop`, isUpdating ? { even_if_updating: true } : undefined),
  });
}

function deleteSystem(system, which) {
  const isUpdating = system.state === "updating" || system.first_updates;
  confirmFirst({
    title: `Delete ${which}?`,
    texts: system.size
      ? [
          isUpdating && "Updates are being installed in it. The deletion does not wait for that.",
          isOnAws(system)
            ? "Its machine at AWS is ended with both disks, at once and for good, also the owner's files. Nobody can bring them back."
            : "Its VM is destroyed with both disks, at once and for good, also the owner's files. Nobody can bring them back, unless Proxmox has a backup.",
          snapshotsAreLost(system.snapshots.length),
          system.state === "failed" && !isOnAws(system) && "If its VM is only missing, bring it back from a backup with the same VMID instead.",
        ].filter(Boolean)
      : ["It is removed from this service. The service did not make its machine: that goes on running, and keeps its files."],
    action: "Delete for good",
    doing: "Deleting",
    isDanger: true,
    name: system.name,
    run: (name) => changeAsAdmin("DELETE", adminPathOf(system), isUpdating ? { name, even_if_updating: true } : { name }),
  });
}

// A system there says which machine it has, also if that is none.
const isOnAws = ({ instance_id }) => instance_id !== undefined;

function whereItIs({ platform, vmid, address, ...more }) {
  if (isOnAws(more)) {
    const known = more.instance_id ? `the machine ${more.instance_id}` : "a machine whose ID is not known";
    // The tag of the job that made it.
    return `on ${platform}, ${known}${more.launch ? `, with the tag triple-c-job of ${more.launch}` : ""}`;
  }
  const words = [vmid === null ? "no VMID is known" : `VMID ${vmid}`, address ? `address ${address}` : "no address is known"];
  return platform ? `on ${platform}, ${words.join(", ")}` : "it has no machine that the service made";
}

function forgetSystem(system, which) {
  confirmFirst({
    title: `Forget ${which}?`,
    texts: isOnAws(system) ? [
      "Only for a system that cannot be deleted. The service removes what it knows of it and changes nothing at AWS, so a machine may be left there, and cost money until somebody ends it.",
      `Look first in the AWS console: it is ${whereItIs(system)}.`,
    ] : [
      "Only for a system that cannot be deleted. The service removes what it knows of it and changes nothing in Proxmox, so a VM may be left there.",
      `Look first whether that VM still runs: ${whereItIs(system)}.${system.address ? " The next system can get the address at once, and two machines would have it." : ""}`,
      "If you do not know whose a guest is, leave it alone: that it has the VMID does not make it this system's.",
    ],
    action: "Forget it",
    doing: "Forgetting",
    isDanger: true,
    name: system.name,
    run: async (name) => {
      const left = await changeAsAdmin("POST", `${adminPathOf(system)}/forget`, { name });
      if (left) {
        forgotten.push([`${which}: ${sentence(left.message)}`, `It was ${whereItIs(left)}.`]);
        // Now, since the look that follows may fail.
        current?.show(current.found);
      }
      return left;
    },
  });
}

function showAllSystems() {
  forgotten = [];
  const draw = (place) => {
    const showForgotten = addArea(place, (area, found) => addAttention(area, "Forgotten: a machine may be left", found));
    // With the ages, which change while nothing else does.
    const show = addArea(place, (area, systems) => {
      if (systems.length === 0) added(area, "p", "Nobody has a system.", "gone");
      for (const system of systems) addAnySystem(area, system);
    });
    return ([systems]) => {
      showForgotten(forgotten);
      show(systems, systems.map(({ snapshots }) => snapshots.map(({ created_at }) => ageOf(created_at))));
    };
  };
  const isBusy = ([systems]) => systems.some(({ state }) => UNDER_WAY.has(state));
  return showView("All systems", "#all-systems", () => askAll("/api/admin/systems"), draw, isBusy);
}

// API tokens

// What each area reaches, as far as its name does not say it.
const AREAS = new Map([
  ["teams", ["Teams", "Which group each team is for and who manages it, and so who gets its secrets and backends."]],
  ["limits", ["Limits", "How much everybody, each group and each user may have."]],
  ["backends", ["Backends", "The backends for everybody and for teams, and so where other people's prompts go."]],
  ["backend_rules", ["Rules for backends", "Which backends everybody, groups and users may use, so also to leave them none, administrators too."]],
  ["secrets", ["Secrets", "The secrets for everybody and for teams: their values cannot be read, but new ones can make programs on other people's systems run something."]],
  ["platforms", ["Platforms", "What runs on new and rebuilt systems and where they connect to, and so also their owners' files and own secrets."]],
  ["users", ["Users", "Everybody's email address and groups, and with change also to block and sign out whoever is no administrator, but to unblock nobody."]],
  ["activity", ["Activity", "The whole log, with people's email and IP addresses, the groups of teams, and the addresses of backends, also of people's own."]],
]);
// The service takes no change of it.
const ONLY_READ = new Set(["activity"]);
const DAYS_OF_A_TOKEN = 90;
const SOON = 14 * 24 * 3600 * 1000;

const nameOfArea = (area) => AREAS.get(area)?.[0].toLowerCase() ?? area;

function areasInWords(areas) {
  const of = (isChange) => areas.filter(({ change }) => change === isChange).map(({ area }) => nameOfArea(area));
  const words = [
    ["change", of(true)],
    ["read", of(false)],
  ];
  return words.filter(([, names]) => names.length > 0).map(([what, names]) => `Can ${what} ${inARow(names)}.`).join(" ");
}

// How long a token works, or why it does not, and whether that needs a look.
function howLong({ works, works_until, ends_at, made_by }) {
  const left = Date.parse(works_until) - Date.now();
  const until = moment(works_until);
  if (works) {
    const isLonger = Date.parse(ends_at) > Date.parse(works_until);
    return [`Works until ${until}${isLonger ? `, and longer if ${made_by.label} signs in again` : ""}.`, left < SOON];
  }
  if (Date.parse(ends_at) <= Date.now()) return [`Ended on ${moment(ends_at)}.`, true];
  return [`Has not worked since ${until}: ${made_by.label} has not signed in for too long. It works again after a sign-in.`, true];
}

function addTokenRow(rows, token) {
  const { id, name, areas, made_by, created_at, last_used_at, last_used_from } = token;
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", name, "title");
  added(words, "p", areasInWords(areas), "seen");
  const from = last_used_from ? ` from ${last_used_from}` : "";
  // The answer with its value may have been lost, or nobody was there to see it.
  const use = last_used_at ? `Last used on ${moment(last_used_at)}${from}.` : "Never used. If nobody has its value, revoke it and make another.";
  added(words, "p", `Made by ${made_by.label} on ${moment(created_at)}. ${use}`, "seen");
  const [until, needsALook] = howLong(token);
  added(words, "p", until, needsALook ? "until why" : "until seen");
  const actions = added(row, "div", "", "actions");
  addKeyed(actions, "Revoke", "danger", `revoke:${id}`, () => revokeToken(token)).ariaLabel = `Revoke ${name}`;
}

function revokeToken({ id, name }) {
  confirmFirst({
    title: `Revoke ${name}?`,
    texts: ["Whatever uses it is refused from then on. It cannot be brought back, but you can make another."],
    action: "Revoke it",
    doing: "Revoking",
    isDanger: true,
    run: async () => {
      try {
        return await changeAsAdmin("DELETE", `/api/tokens/${encodeURIComponent(id)}`);
      } catch (error) {
        // Somebody else was quicker.
        if (isGone(error)) return true;
        throw error;
      }
    },
  });
}

function showTokens() {
  const draw = (place) => {
    const part = addPart(place, "Tokens for programs", [
      "With one, a program such as Terraform manages a part of what administrators manage, without a sign-in of its own.",
      "A token works only while whoever made it is an administrator and signs in now and then.",
    ]);
    const show = addArea(part, (area, tokens) => {
      area.className = "fields";
      if (tokens.length === 0) added(area, "p", "There are none yet.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const token of tokens) addTokenRow(rows, token);
    });
    added(part, "a", "Make a token", "button").href = "#new-token";
    return ([tokens]) => show(tokens);
  };
  return showView("API tokens", "#tokens", () => askAll("/api/tokens"), draw);
}

function showNewToken() {
  const draw = (place, first, mine) => {
    const form = added(place, "form", "", "parts");
    const basics = addPart(form, "Token", "For one program, so that it can be revoked alone.");
    const name = addInput(basics, "Name", "", "What uses it. The activity log names it too.", { maxLength: 100 });
    const days = addNumber(
      basics,
      "Days",
      DAYS_OF_A_TOKEN,
      "After so many it ends for good, 365 at most. It stops sooner if you do not sign in for too long: the list says when.",
      1,
      { max: 365 },
    );
    const reach = addPart(form, "What it may do", "As little as the program needs. Whoever has the token can do all of it.");
    const levels = [...AREAS].map(([area, [title, about]]) => {
      const select = addField(reach, title, "select", about);
      added(select, "option", "Nothing").value = "";
      added(select, "option", "Read").value = "read";
      if (!ONLY_READ.has(area)) added(select, "option", "Read and change").value = "change";
      return [area, select];
    });
    watch(form, entered(form));
    let made = null;
    // Of one attempt, however often it is sent: a browser does that by itself when
    // the connection ends before the answer. The service makes one token for it.
    let attempt = crypto.randomUUID();
    const save = async () => {
      const chosen = levels.filter(([, { value }]) => value !== "");
      if (chosen.length === 0) throw new Error("choose what it may do, in one area at least");
      const areas = chosen.map(([area, { value }]) => ({ area, change: value === "change" }));
      const answer = await changeAsAdmin("POST", "/api/tokens", { id: attempt, name: name.value, areas, days: Number(days.value) });
      if (listing === mine) made = answer;
      // Whoever has left for the list finds it there. What is on its way to the
      // page may be from before.
      else if (location.hash === "#tokens") (current ? lookAgain : showTokens)();
      return answer;
    };
    const onSaved = () => {
      place.replaceChildren();
      showMade(place, made);
      made = null;
    };
    const onError = (error, problem) => {
      if (error.status === 409 && error.isOwn) {
        attempt = crypto.randomUUID();
        // It was in the first answer, and is nowhere else.
        problem.textContent = "The token was made, but its value did not arrive here. Revoke it in the list, and make another. ";
      } else if (error.isUnknown) {
        problem.textContent = `It is not known whether the token was made: ${error.message}. Try again: no second one is made. `;
      } else return;
      added(problem, "a", "Show the tokens").href = "#tokens";
    };
    const end = added(form, "div", "", "end");
    const { button, done, problem } = addSave(form, "Make the token", save, "The token was not made", onSaved, onError);
    end.append(problem, done, button);
    return () => {};
  };
  return showView("New API token", "#tokens", () => askAll("/api/tokens"), draw);
}

// Takes the value of a token out of the page, if there is one.
let dropToken = () => {};

// The only time that the value of a token is seen.
function showMade(place, { name, token }) {
  const part = addPart(place, `${name} was made`, [
    "This is its value. It is shown only now: the service does not keep it.",
    "Put it where the program reads its secrets, and nowhere else.",
  ]);
  const value = added(part, "code", token, "token");
  const said = added(part, "p", "", "done");
  said.role = "status";
  const actions = added(part, "div", "", "actions");
  const copy = addedButton(actions, "Copy", "primary", async () => {
    said.textContent = "";
    try {
      await navigator.clipboard.writeText(value.textContent);
      said.textContent = "Copied.";
    } catch {
      getSelection().selectAllChildren(value);
      said.textContent = "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.";
    }
  });
  added(actions, "a", "Show the tokens", "button").href = "#tokens";
  dropToken = () => {
    dropToken = () => {};
    value.remove();
    value.textContent = "";
    copy.hidden = true;
    said.textContent = "It is not shown any more. If you have not kept it, revoke this token and make another.";
  };
  copy.focus();
}

// Which part is shown

function showPart() {
  const [part, id] = location.hash.slice(1).split("=");
  if (part === "platform" && id === "new") return showNewPlatform();
  if (part === "platform" && id) return showPlatform(id);
  if (part === "limits-group" && id) return showLimitsOfGroup(id);
  if (part === "limits") return id ? showLimitsOf(id) : showLimits();
  if (part === "teams") return showTeams();
  if (part === "team" && id) return showTeam(id);
  if (part === "who" && id) return showWhoMay(id);
  if (part === "backends") return showBackends();
  if (part === "backend-rules") return showBackendRules();
  if (part === "backend-rule" && id) return showBackendRule(id);
  if (part === "backend" && id) return showBackend({ id });
  if (part === "new-backend" && id) return showBackend({ key: id });
  if (part === "settings") return showSharedSettings();
  if (isPartWithVariables(location.hash.slice(1))) return showSharedVariables(location.hash.slice(1));
  if (part === "memory") return showAllNumbers();
  if (part === "voice") return showVoice();
  if (part === "all-systems") return showAllSystems();
  if (part === "updates") return showUpdates();
  if (part === "tokens") return showTokens();
  if (part === "new-token") return showNewToken();
  return showPlatforms();
}

function go(hash, isInstead = false) {
  if (isInstead) history.replaceState(null, "", hash);
  else history.pushState(null, "", hash);
  const shown = showPart();
  element("title").focus();
  return shown;
}

element("list").addEventListener("click", () => {
  if (current) lookAgain();
  else mayLeave(showPart);
});
window.addEventListener("hashchange", ({ oldURL, newURL }) => {
  if (!hasDraft()) {
    showPart();
    element("title").focus();
    return;
  }
  // The address has changed already. It goes with what is shown.
  history.pushState(null, "", oldURL);
  if (document.querySelector("dialog[open]")) return;
  mayLeave(() => go(new URL(newURL).hash));
});
window.addEventListener("beforeunload", (event) => {
  if (hasDraft()) event.preventDefault();
});
// A browser may keep the page as it is, to go back to it.
function forgetSecrets() {
  dropToken();
  for (const field of secretFields()) {
    const hadOne = field.value !== "";
    const now = emptySecret(field);
    if (hadOne) now.dispatchEvent(new Event("emptied", { bubbles: true }));
  }
}
window.addEventListener("pagehide", forgetSecrets);
// In another tab.
window.addEventListener("signedout", () => {
  secretFields().forEach(sayWhyEmptied);
  forgetSecrets();
});
element("sign-in").addEventListener("click", ({ currentTarget }) => {
  currentTarget.target = hasDraft() ? "_blank" : "";
});
element("reload").addEventListener("click", () => location.reload());
document.addEventListener("visibilitychange", () => {
  if (document.hidden) clearTimeout(nextLook);
  else if (!document.querySelector("dialog[open]")) lookAgain();
});

// As in systems.js: whether each of the other scripts is there.
const canRun =
  typeof element === "function" && typeof confirmFirst === "function" && typeof addBackends === "function" &&
  typeof addSharedSettings === "function" && typeof showSharedVariables === "function" &&
  typeof showAllNumbers === "function" && typeof showUpdates === "function" && typeof showBackendRules === "function" &&
  typeof showVoice === "function" && typeof addEditorRules === "function" && typeof addGroupChoice === "function" &&
  typeof addAwsPlatformFields === "function";
if (canRun) showPart();
if (canRun && element("account").dataset.isReady) element("broken").remove();
