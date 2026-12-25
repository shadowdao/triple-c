"use strict";

// Settings for Claude Code: the forms for everybody (for admins), for the user's
// account and for one system, and the permission mode of a new terminal. What
// applies is always what the service says, never what this page would think. As in
// the other scripts, all that comes from the service is put into the page as text
// only.

// From the one that lets Claude do least. The names are those of Claude Code's
// own screen.
const MODES = new Map([
  ["plan", ["Plan", "Claude reads and makes a plan, and changes nothing."]],
  ["dontAsk", ["Don't ask", "What Claude would have to ask about is refused."]],
  ["default", ["Manual", "Claude asks before it changes files or runs commands."]],
  ["acceptEdits", ["Accept edits", "Claude changes files without asking, and asks before most commands."]],
  ["auto", ["Auto", "Claude Code decides by itself what needs no question."]],
  ["bypassPermissions", ["Bypass", "Claude never asks."]],
]);
const BYPASS =
  "Claude then does everything without asking, on a system that holds git tokens and keys and reaches the internet.";
const RANKS = [...MODES.keys()];
const nameOfMode = (mode) => MODES.get(mode)?.[0] ?? mode;

const ON_OFF = [
  [true, "On"],
  [false, "Off"],
];
// What can be set: what it is called, its values if they are a list, and what
// there is to know. In the order of the page.
const SETTINGS = new Map([
  ["permission_mode", { title: "Permission mode", values: [...MODES].map(([mode, [title]]) => [mode, title]) }],
  ["instructions", { title: "Instructions" }],
  [
    "tui",
    {
      title: "Screen",
      values: [
        ["default", "Usual"],
        ["fullscreen", "Full screen"],
      ],
    },
  ],
  [
    "effort",
    {
      title: "Effort",
      about: "How long Claude thinks, as far as the model knows it.",
      values: [
        ["low", "Low"],
        ["medium", "Medium"],
        ["high", "High"],
        ["xhigh", "Extra high"],
      ],
    },
  ],
  ["auto_scroll", { title: "Scroll along", about: "Only on the full screen.", values: ON_OFF }],
  ["focus_view", { title: "Focus view", about: "Shows less of what Claude does in between.", values: ON_OFF }],
  ["thinking_summaries", { title: "Summaries of thinking", values: ON_OFF }],
  ["recap", { title: "Recap", about: "What has happened, for when you come back.", values: ON_OFF }],
  [
    "prompt_caching_1h",
    { title: "Prompt cache for an hour", about: "Instead of 5 minutes. Writing to it costs more.", values: ON_OFF },
  ],
  ["git_name", { title: "Git name", about: "For commits.", nobody: "What git on the system says counts." }],
  ["git_email", { title: "Git email", about: "For commits.", nobody: "What git on the system says counts." }],
  ["time_zone", { title: "Time zone", nobody: "The system's own counts, usually UTC." }],
]);
const MOST_OF = "Most that is allowed";
const ONLY_LATER = "A change applies to terminals that are opened after it.";
const FROM = new Map([
  ["everybody", "set for everybody"],
  ["user", "from the settings of your account"],
  ["system", "from the settings of this system"],
]);

// Browsers still give these for some places, and systems know only the new ones.
const OLD_ZONES = new Map([
  ["Africa/Asmera", "Africa/Asmara"],
  ["America/Buenos_Aires", "America/Argentina/Buenos_Aires"],
  ["America/Catamarca", "America/Argentina/Catamarca"],
  ["America/Coral_Harbour", "America/Atikokan"],
  ["America/Cordoba", "America/Argentina/Cordoba"],
  ["America/Godthab", "America/Nuuk"],
  ["America/Indianapolis", "America/Indiana/Indianapolis"],
  ["America/Jujuy", "America/Argentina/Jujuy"],
  ["America/Louisville", "America/Kentucky/Louisville"],
  ["America/Mendoza", "America/Argentina/Mendoza"],
  ["Asia/Calcutta", "Asia/Kolkata"],
  ["Asia/Katmandu", "Asia/Kathmandu"],
  ["Asia/Rangoon", "Asia/Yangon"],
  ["Asia/Saigon", "Asia/Ho_Chi_Minh"],
  ["Atlantic/Faeroe", "Atlantic/Faroe"],
  ["Europe/Kiev", "Europe/Kyiv"],
  ["Pacific/Enderbury", "Pacific/Kanton"],
  ["Pacific/Ponape", "Pacific/Pohnpei"],
  ["Pacific/Truk", "Pacific/Chuuk"],
]);
const newZone = (zone) => OLD_ZONES.get(zone) ?? zone;
const allZones = () => [...new Set(["UTC", ...Intl.supportedValuesOf("timeZone").map(newZone)])].sort();

function valueInWords(name, value) {
  const { values } = SETTINGS.get(name);
  return values?.find(([one]) => one === value)?.[1] ?? value;
}

// As the settings are called here.
function inTitles(text) {
  return text.replace(/\b[a-z]+(_[a-z0-9]+)+\b|\b(tui|effort|recap)\b/g, (name) => {
    if (name === "max_permission_mode") return `"${MOST_OF}"`;
    return SETTINGS.has(name) ? `"${SETTINGS.get(name).title}"` : name;
  });
}

// A choice from a list. `null` is the first, called `none`.
function addList(place, title, values, value, none) {
  const select = addField(place, title, "select");
  const all = [[null, none], ...values];
  // One that is saved and is not offered any more stays, until another is chosen.
  if (!all.some(([one]) => one === value)) all.push([value, `${value}, not offered any more`]);
  all.forEach(([one, text], index) => {
    const option = added(select, "option", text);
    option.value = index;
    option.selected = one === value;
  });
  const choose = (wanted) => (select.value = all.findIndex(([one]) => one === wanted));
  return { control: select, value: () => all[select.value][0], choose };
}

function addText(place, title, value, tag = "input") {
  const input = addField(place, title, tag);
  Object.assign(input, { autocomplete: "off", spellcheck: false, value: value ?? "" });
  // A browser writes line ends in its own way, so what nobody changed stays.
  const first = input.value;
  const read = () => {
    if (input.value === first) return value;
    return input.value.trim() ? input.value : null;
  };
  return { control: input, value: read };
}

// The field of a setting. `modes` are those that can be chosen.
function addSettingField(place, name, value, none, modes) {
  const { title, values } = SETTINGS.get(name);
  if (name === "permission_mode") {
    const offered = values.filter(([mode]) => modes.includes(mode) || mode === value);
    return addList(place, title, offered, value, none);
  }
  if (name === "time_zone") {
    const zones = allZones().map((zone) => [zone, zone]);
    return addList(place, title, zones, value, none);
  }
  if (values) return addList(place, title, values, value, none);
  const field = addText(place, title, value, name === "instructions" ? "textarea" : "input");
  if (name === "instructions") {
    field.control.rows = 6;
    field.control.spellcheck = true;
  }
  if (name === "git_email") field.control.inputMode = "email";
  return field;
}

// Offers the zone of the browser, as long as it is not chosen.
function addOwnZone(place, field, onChange) {
  const zone = newZone(Intl.DateTimeFormat().resolvedOptions().timeZone);
  if (!allZones().includes(zone)) return () => {};
  const button = addedButton(place, `Use ${zone}, as this browser`, "", () => {
    field.choose(zone);
    field.control.focus();
    onChange();
  });
  return () => (button.hidden = field.value() === zone);
}

// Where the parts of the form are: beside each other on a page of their own, and
// in one part of the page of a system.
const GROUPS = [
  ["What Claude may do", ["permission_mode"]],
  ["Instructions", ["instructions"]],
  ["Options of Claude Code", ["tui", "effort", "auto_scroll", "focus_view", "thinking_summaries", "recap", "prompt_caching_1h"]],
  ["Git and time", ["git_name", "git_email", "time_zone"]],
];
const ABOUT_GROUPS = new Map([
  ["What Claude may do", "Without asking first, in the terminals that Claude Code runs in."],
  ["Instructions", "What Claude is told at the beginning of each conversation, such as how you want your code."],
]);

// Shows one form. `found` is what the service says, and `draw` makes the fields
// in it: it returns what gives the settings, and more for the request.
function addSettingsForm(place, path, found, draw, { mine, changeFor, load, isOnePart }) {
  place.replaceChildren();
  const form = added(place, "form", "", isOnePart ? "fields" : "parts");
  const groups = new Map();
  for (const [title] of GROUPS) {
    if (!isOnePart) {
      groups.set(title, addPart(form, title, ABOUT_GROUPS.get(title) ?? []));
      continue;
    }
    // What is changed least is not in the way.
    const isRare = !ABOUT_GROUPS.has(title);
    const where = isRare ? added(form, "details", "", "more") : form;
    added(where, isRare ? "summary" : "h3", title);
    if (ABOUT_GROUPS.has(title)) added(where, "p", ABOUT_GROUPS.get(title), "hint");
    groups.set(title, added(where, "div", "", "fields"));
  }
  const wanted = draw(groups);
  const end = isOnePart ? form : added(form, "div", "", "end");
  added(end, "p", ONLY_LATER, "hint");
  const problem = addProblem(end);
  const done = added(end, "p", "", "done");
  done.role = "status";
  const save = added(end, "button", "Save settings", "primary");
  watch(form, wanted);
  const loadOther = async () => {
    try {
      const now = await load();
      if (listing === mine && now) now.save.focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  const send = async () => {
    try {
      return await changeFor("PUT", path, { ...wanted(), version: found.version });
    } catch (error) {
      error.message = inTitles(error.message);
      throw error;
    }
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(save)) return;
    done.textContent = "";
    const isSaved = await once(save, "Saving", problem, "The settings were not saved", send, (error) => {
      if (!error.isOwn || ![403, 409].includes(error.status)) return;
      const why = error.status === 409 ? "this was changed meanwhile, in another window or by an earlier try" : error.message;
      problem.textContent = `Nothing was saved: ${why}. What you have entered is still here. `;
      addedButton(problem, "Load what is saved", "", loadOther);
    });
    if (!isSaved || listing !== mine) return;
    // Not what was entered: the service may have written it in another way.
    try {
      const now = await load();
      if (listing !== mine || !now) return;
      now.done.textContent = `Saved. ${ONLY_LATER}`;
      now.save.focus();
    } catch {
      if (listing !== mine) return;
      dropDrafts();
      done.textContent = "Saved, but it could not be read again. Before you change more: ";
      addedButton(done, "Load what is saved", "", loadOther);
    }
  });
  return { done, save, isTyped: () => drafts.some((isOne) => isOne()) };
}

// What is said below a field, and by a screen reader with it.
function addWords(place, control) {
  const words = added(place, "p", "", "seen");
  const warning = added(place, "p", "", "why");
  warning.role = "status";
  return (text, isBypass) => {
    putText(words, text);
    putText(warning, isBypass ? BYPASS : "");
    control.ariaDescription = `${text} ${warning.textContent}`.trim();
  };
}

const about = (name) => SETTINGS.get(name).about ?? "";
const unset = (name) => SETTINGS.get(name).nobody ?? "Claude Code decides.";
const joined = (...parts) => parts.filter(Boolean).join(" ");

// For an account or a system

// What applies if nothing is set here, and from where.
function describeOther(name, { value, source }) {
  if (value === null) return `Nobody has set it. ${unset(name)}`;
  return `${valueInWords(name, value)}, ${FROM.get(source) ?? source}.`;
}

// What nobody can change, with its value.
function addFixed(place, name, { value }) {
  const box = added(place, "div", "", "fixed");
  added(box, "span", SETTINGS.get(name).title, "title");
  added(box, "p", valueInWords(name, value));
  if (value === "bypassPermissions") added(box, "p", BYPASS, "why");
  added(box, "p", "Enforced by an admin for everybody. It cannot be changed here.", "seen");
}

function addOwnField(place, name, { settings, effective, inherited }, here) {
  const saved = settings[name];
  // What was saved before the rule stays, and has no effect.
  if (name !== "instructions" && effective[name].enforced) {
    addFixed(place, name, effective[name]);
    return () => saved;
  }
  if (name === "instructions") return addOwnInstructions(place, saved, inherited, here);
  const cell = added(place, "div", "", "fields setting");
  const most = RANKS.indexOf(effective.max_permission_mode);
  const field = addSettingField(cell, name, saved, "Not set here", RANKS.slice(0, most + 1));
  const say = addWords(cell, field.control);
  const show = () => {
    showZone();
    const value = field.value();
    const isMode = name === "permission_mode";
    const limit = isMode && most < RANKS.length - 1 ? `An admin allows no more than ${nameOfMode(RANKS[most])}.` : "";
    if (value === null) {
      const { value: other } = inherited[name];
      const what = joined(about(name), describeOther(name, inherited[name]), isMode && MODES.get(other)?.[1], limit);
      return say(what, other === "bypassPermissions");
    }
    const isTooMuch = isMode && RANKS.indexOf(value) > most;
    const old = name === "time_zone" && OLD_ZONES.get(value);
    const what = joined(
      about(name),
      isMode && MODES.get(value)[1],
      `Set here, for ${here}.`,
      limit,
      isTooMuch && `So this has no effect: ${nameOfMode(RANKS[most])} applies.`,
      old && `Systems do not know this name, and go without it: choose ${old}.`,
    );
    return say(what, value === "bypassPermissions" && !isTooMuch);
  };
  const showZone = name === "time_zone" ? addOwnZone(cell, field, () => cell.dispatchEvent(new Event("input", { bubbles: true }))) : () => {};
  cell.addEventListener("input", show);
  show();
  return field.value;
}

function addOwnInstructions(place, saved, inherited, here) {
  for (const { value, source, enforced } of inherited.instructions) {
    const box = added(place, "div", "");
    const who = source === "everybody" ? "For everybody" : "From your account, for all your systems";
    added(box, "span", `${who}${enforced ? ", enforced by an admin" : ""}`, "title");
    const text = added(box, "div", value, "said");
    // It may be long, and has to be reached by keyboard then.
    text.tabIndex = 0;
    text.role = "region";
    text.ariaLabel = `Instructions: ${who.toLowerCase()}`;
  }
  const field = addSettingField(place, "instructions", saved);
  const isMore = inherited.instructions.length > 0;
  const hint = `For ${here}. ${isMore ? "Claude is told them after those above, which stay." : "Nobody has set others."}`;
  added(place, "p", hint, "hint");
  field.control.ariaDescription = hint;
  return field.value;
}

// The form for an account, or for a system: `here` says which.
function addOwnSettings(place, path, found, here, more) {
  const draw = (groups) => {
    const values = GROUPS.flatMap(([title, names]) =>
      names.map((name) => [name, addOwnField(groups.get(title), name, found, here)]),
    );
    return () => ({ settings: Object.fromEntries(values.map(([name, value]) => [name, value()])) });
  };
  return addSettingsForm(place, path, found, draw, more);
}

// Shows the page of the account's settings in `place`.
async function addMySettings(place, mine) {
  const path = "/api/me/settings";
  added(
    place,
    "p",
    "How Claude Code works in the terminals of all your systems. A system can have settings of its own, which count more.",
    "gone",
  );
  const area = added(place, "div", "");
  const load = async () => {
    const found = await ask(path);
    if (listing !== mine || !found) return null;
    return addOwnSettings(area, path, found, "all your systems", { mine, changeFor: change, load });
  };
  return load();
}

// Those of a system, as a part of its page.
function addSystemSettings(place, systemPath, mine, onSaved) {
  const path = `${systemPath}/settings`;
  const part = addPart(place, "Claude Code", "How it works in the terminals of this system.");
  const other = added(part.previousElementSibling, "p", "What is not set here comes from ", "about");
  added(other, "a", "the settings of your account").href = "#settings";
  other.append(", or from what an admin has set for everybody.");
  const area = added(part, "div", "", "fields");
  added(area, "p", "Loading.", "none");
  const load = async (isFirst = false) => {
    const found = await ask(path);
    if (listing !== mine || !found) return null;
    const isOpen = [...area.querySelectorAll("details")].map(({ open }) => open);
    const form = addOwnSettings(area, path, found, "this system", { mine, changeFor: change, load, isOnePart: true });
    area.querySelectorAll("details").forEach((one, index) => (one.open = isOpen[index] ?? false));
    if (!isFirst) onSaved();
    return form;
  };
  load(true).catch((error) => {
    if (listing !== mine) return;
    area.replaceChildren();
    added(area, "p", `The settings cannot be shown: ${error.message}.`, "problem");
  });
}

// For everybody

const ENFORCING =
  "Enforcing keeps honest people within the rules, and does not stop somebody who wants to break them: whoever uses a system has full rights there and can undo it.";

function addRuledField(place, name, saved) {
  const cell = added(place, "div", "", "fields setting");
  const isText = name === "instructions";
  const pair = added(cell, "div", "", isText ? "fields" : "pair");
  const beside = () => (isText ? pair : added(pair, "div", ""));
  const field = addSettingField(beside(), name, saved?.value ?? null, "Not set", RANKS);
  const rules = [["enforced", "Enforced"]];
  const rule = addList(beside(), "Rule", rules, saved?.mode === "enforced" ? "enforced" : null, "Default");
  rule.control.ariaLabel = `Rule: ${SETTINGS.get(name).title}`;
  const say = addWords(cell, field.control);
  const showZone =
    name === "time_zone" ? addOwnZone(cell, field, () => cell.dispatchEvent(new Event("input", { bubbles: true }))) : () => {};
  const show = () => {
    showZone();
    const value = field.value();
    const isSet = value !== null;
    rule.control.disabled = !isSet;
    const isEnforced = isSet && rule.value() === "enforced";
    const theirs = isText ? "People can add their own, which come after them." : "People can choose another.";
    const fixed = isText
      ? "They stay, and people can add their own after them."
      : `Nobody can choose another${name === "permission_mode" ? ", and it is also the most that is allowed" : ""}.`;
    const old = name === "time_zone" && OLD_ZONES.get(value);
    const what = joined(
      about(name),
      name === "permission_mode" && isSet && MODES.get(value)[1],
      isSet ? (isEnforced ? fixed : theirs) : isText ? "" : unset(name),
      old && `Systems do not know this name: choose ${old}.`,
    );
    say(what, value === "bypassPermissions");
    rule.control.ariaDescription = isEnforced ? fixed : "";
  };
  cell.addEventListener("input", show);
  show();
  return () => {
    const value = field.value();
    return value === null ? null : { value, mode: rule.value() ?? "default" };
  };
}

function addMost(place, saved) {
  const cell = added(place, "div", "", "fields setting");
  // The last is no limit.
  const modes = RANKS.slice(0, -1).map((mode) => [mode, nameOfMode(mode)]);
  const field = addList(cell, MOST_OF, modes, saved === RANKS.at(-1) ? null : saved, "No limit");
  const say = addWords(cell, field.control);
  const show = () => {
    const value = field.value();
    const none = "People can choose any permission mode, also Bypass.";
    say(value === null ? none : `People choose freely up to ${nameOfMode(value)}. What allows more is refused, also in a shell.`, false);
  };
  cell.addEventListener("input", show);
  show();
  return field.value;
}

// The page for admins. Returns what shows it as it is later, unless something is
// being entered.
function addSharedSettings(place, first, mine, load, changeFor) {
  added(place, "p", "How Claude Code works in everybody's terminals. A default can be changed by each user, and what is enforced cannot.", "gone");
  added(place, "p", ENFORCING, "seen");
  const area = added(place, "div", "");
  let form = null;
  let version = null;
  const draw = (found) => {
    version = found.version;
    const fields = (groups) => {
      const values = GROUPS.flatMap(([title, names]) =>
        names.map((name) => [name, addRuledField(groups.get(title), name, found.settings[name])]),
      );
      const most = addMost(groups.get("What Claude may do"), found.max_permission_mode);
      return () => ({
        settings: Object.fromEntries(values.map(([name, value]) => [name, value()])),
        max_permission_mode: most(),
      });
    };
    const again = async () => {
      const now = await load();
      return now && listing === mine ? draw(now) : null;
    };
    form = addSettingsForm(area, "/api/settings", found, fields, { mine, changeFor, load: again });
    return form;
  };
  draw(first);
  return (found) => {
    if (found.version !== version && !form.isTyped()) draw(found);
  };
}

// For one new terminal

// The choice of a permission mode for a terminal that is about to be opened.
function addModeChoice(place) {
  const cell = added(place, "div", "", "fields setting");
  const fixed = added(cell, "div", "");
  const area = added(cell, "div", "", "fields");
  let field = null;
  const draw = (effective) => {
    const { permission_mode: now, max_permission_mode } = effective ?? {};
    const was = field?.value() ?? null;
    const isFocused = area.contains(document.activeElement);
    fixed.replaceChildren();
    area.replaceChildren();
    field = null;
    if (now?.enforced) return addFixed(fixed, "permission_mode", now);
    const most = effective ? RANKS.indexOf(max_permission_mode) : -1;
    const modes = RANKS.slice(0, most + 1).map((mode) => [mode, nameOfMode(mode)]);
    const usual = now?.value ? `As set: ${nameOfMode(now.value)}` : "As set";
    field = addList(area, "Permission mode", modes, modes.some(([mode]) => mode === was) ? was : null, usual);
    const say = addWords(area, field.control);
    const show = () => {
      const chosen = field.value();
      const mode = chosen ?? now?.value;
      const from = chosen ? "For this terminal only." : now && sentence(describeOther("permission_mode", now));
      say(joined(from, MODES.get(mode)?.[1]), mode === "bypassPermissions");
    };
    field.control.addEventListener("input", show);
    show();
    if (isFocused) field.control.focus();
    return null;
  };
  draw(null);
  // Asks what is set now. Without an answer the terminal opens as it is set.
  const load = async (path) => {
    const found = await ask(`${path}/settings`).catch(() => null);
    if (found && cell.isConnected) draw(found.effective);
  };
  const reset = () => field?.choose(null);
  return { cell, load, reset, value: () => field?.value() ?? null };
}
