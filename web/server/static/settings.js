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
  [
    "agent_messages",
    {
      title: "Messages in the overview",
      about:
        "The list of your systems shows how each Claude terminal is doing, with the beginning of what Claude said last. Only you see it. But such a message can name a customer or a password, for whoever sees your screen. Turning this off applies at once, also to terminals that are open: nothing is shown any more, and they stop writing it down when the service next looks at them.",
      nobody: "So they are shown.",
      values: ON_OFF,
    },
  ],
  [
    "notification_names",
    {
      title: "Names in notifications",
      about:
        "A notification says that an agent needs you or is done, and in which terminal of which system. Whoever sees your locked screen can read that. Turning this off leaves the names out, at once.",
      nobody: "So they are said.",
      values: ON_OFF,
    },
  ],
  [
    "spell_check",
    {
      title: "Spell check in the writing box",
      about:
        "The browser checks what is written there. If its enhanced spell check is on, as people can choose in Chrome, the text goes to the browser's maker. Turning this off keeps the box from asking for any check. It counts when the page of a terminal is loaded.",
      nobody: "So the browser checks it.",
      values: ON_OFF,
    },
  ],
  [
    "shared_memory",
    {
      title: "Shared memory",
      about:
        "Notes that your agents keep for each other, on all your systems, and those of your teams. What Claude reads there goes to its backend, as all else in the terminal does. A change counts at once, also in terminals that are open. Only one that was opened while this was off has no memory until it is opened anew.",
      nobody: "So Claude reads and writes them.",
      values: [
        ["off", "Off"],
        ["read", "Read only"],
        ["write", "Read and write"],
      ],
    },
  ],
  [
    "web_ports",
    {
      title: "Web ports",
      about:
        "What listens on a port of a system, such as a dev server, can get an address that only the owner of the system can open. A change counts within seconds, also for pages that are open.",
      nobody: "So it is allowed, if whoever runs this service has set up addresses for ports.",
      values: [
        ["off", "Off"],
        ["allowed", "Allowed"],
      ],
    },
  ],
  // In none of GROUPS as long as no page shows files.
  [
    "files",
    {
      title: "Files",
      about:
        "What the owner of a system can do with its files on the pages here. It is no lock: whoever has a terminal can still send files out and in. A change counts at once.",
      nobody: "So everything is allowed.",
      values: [
        ["off", "Off"],
        ["upload", "Upload, and see names only"],
        ["download", "View and download only"],
        ["allowed", "Allowed"],
      ],
    },
  ],
]);
const MOST_OF = "Most that is allowed";
const ONLY_LATER = "A change applies to terminals that are opened after it.";
const BY_ITSELF = "What you change here is saved by itself.";
const FROM = new Map([
  ["everybody", "set for everybody"],
  ["limit", "because of the limit that an admin has set"],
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
  const all = [];
  const offer = (one, text) => (added(select, "option", text).value = all.push([one, text]) - 1);
  offer(null, none);
  for (const [one, text] of values) offer(one, text);
  const choose = (wanted) => {
    // One that is saved and is not offered any more stays, until another is chosen.
    if (!all.some(([one]) => one === wanted)) offer(wanted, `${wanted}, not offered any more`);
    select.value = all.findIndex(([one]) => one === wanted);
  };
  choose(value);
  return { control: select, value: () => all[select.value][0], choose };
}

function addText(place, title, value, tag = "input") {
  const input = addField(place, title, tag);
  Object.assign(input, { autocomplete: "off", spellcheck: false });
  let saved;
  let first;
  const choose = (wanted) => {
    const { selectionStart, selectionEnd } = input;
    saved = wanted;
    input.value = wanted ?? "";
    // A browser writes line ends in its own way, so what nobody changed stays.
    first = input.value;
    // Somebody may be in it.
    if (document.activeElement === input) input.setSelectionRange(selectionStart, selectionEnd);
  };
  choose(value);
  const read = () => {
    if (input.value === first) return saved;
    return input.value.trim() ? input.value : null;
  };
  return { control: input, value: read, choose };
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
  ["Overview of your terminals", ["agent_messages"]],
  ["Notifications", ["notification_names"]],
  ["Writing box", ["spell_check"]],
  ["Shared memory", ["shared_memory"]],
  ["Web ports", ["web_ports"]],
];
const ABOUT_GROUPS = new Map([
  ["What Claude may do", "Without asking first, in the terminals that Claude Code runs in."],
  ["Instructions", "What Claude is told at the beginning of each conversation, such as how you want your code."],
]);

// Makes the parts of a form in it, and returns where the fields of each are.
function addGroups(form, isOnePart) {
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
  return groups;
}

// Shows the form for everybody, which is saved with a button: a slip there would change
// the terminals of all at once. `found` is what the service says, and `draw` makes the
// fields in it: it returns what gives the settings, and more for the request. `read`
// asks again, and `show` makes the form anew from the answer.
function addSettingsForm(place, path, found, draw, { mine, changeFor, read, show }) {
  place.replaceChildren();
  const form = added(place, "form", "", "parts");
  const wanted = draw(addGroups(form, false));
  const end = added(form, "div", "", "end");
  added(end, "p", ONLY_LATER, "hint");
  const problem = addProblem(end);
  const done = added(end, "p", "", "done");
  done.role = "status";
  const save = added(end, "button", "Save settings", "primary");
  const compareWith = watch(form, wanted);
  const isAsSent = (sent) => inWords(wanted()) === inWords(sent);
  const loadOther = async () => {
    try {
      const now = await read();
      if (listing === mine && now) show(now).save.focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  let sent;
  const send = async () => {
    sent = wanted();
    try {
      return await changeFor("PUT", path, { ...sent, version: found.version });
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
    compareWith(sent);
    try {
      const now = await read();
      if (listing !== mine || !now) return;
      const { activeElement } = document;
      const isElsewhere = activeElement !== save && activeElement !== document.body;
      if (isAsSent(sent) && !(isElsewhere && form.contains(activeElement))) {
        // Not what was entered: the service may have written it in another way.
        const next = show(now);
        next.done.textContent = `Saved. ${ONLY_LATER}`;
        if (!isElsewhere) next.save.focus();
        return;
      }
      // Somebody goes on in the form, so it stays. The next change is one to
      // what is saved now, unless that is somebody else's: then the service says so.
      const { settings, max_permission_mode } = now;
      const isOurs = inWords({ max_permission_mode, ...sent }) === inWords({ max_permission_mode, settings });
      if (isOurs) found.version = now.version;
      done.textContent = isAsSent(sent)
        ? `Saved. ${ONLY_LATER}`
        : "Saved, but not what you have entered since. Save again for that.";
    } catch {
      if (listing !== mine) return;
      done.textContent = "Saved, but it could not be read again. Before you change more: ";
      addedButton(done, "Load what is saved", "", loadOther);
    }
  });
  return { done, save, isTyped: () => drafts.some((isOne) => isOne()) };
}

// The same for the same, in whatever order it is.
function inWords(value) {
  const inOrder = (_, one) =>
    one && typeof one === "object" ? Object.fromEntries(Object.entries(one).sort(([a], [b]) => (a < b ? -1 : 1))) : one;
  return JSON.stringify(value, inOrder);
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

const isAlike = (one, other) => inWords(one) === inWords(other);

// Below a field: how saving it goes. Returns what says it: that it is `busy`, or `text`,
// with what can be done then: what a button is called, and what it does.
function addHow(place) {
  const how = added(place, "div", "", "how");
  // Only what comes of it is read out.
  const busy = added(how, "p", "", "seen");
  busy.ariaHidden = "true";
  const said = added(how, "p", "", "done");
  said.role = "status";
  const more = added(how, "div", "");
  const say = ({ isBusy = false, text = "", isProblem = false, isNews = false, isSignedOut = false, theirs = null, ways = [] }) => {
    if (isBusy || text) how.dataset.isUsed = "yes";
    putText(busy, isBusy ? "Saving…" : "");
    said.className = isProblem ? "problem" : isNews ? "seen" : "done";
    if (isSignedOut) askToSignIn(said, text);
    else putText(said, text);
    more.replaceChildren();
    if (theirs !== null) added(more, "div", theirs, "said");
    if (ways.length === 0) return;
    const actions = added(more, "div", "", "actions");
    for (const [title, run] of ways) {
      const button = addedButton(actions, title, "", () => isTooSoon(button) || run());
    }
  };
  return { say, text: () => said.textContent };
}

// Why a value is not even sent, or "". The service says the rest.
function whyNotWhole(name, value) {
  if (value === null) return "";
  if (name === "git_email" && !/^[^@]+@[^@]*[^@.\s]$/.test(value.trim())) {
    return "an email address has something before and after its @";
  }
  if (["git_name", "git_email"].includes(name) && (/[<>]/.test(value) || !/[\p{L}\p{N}]/u.test(value) || [...value].length > 200)) {
    return `"${SETTINGS.get(name).title}" must be 1 to 200 characters, with a letter or digit, and without < and >`;
  }
  return "";
}

// A field for an account or a system. `latest` gives what the service said last. What an
// admin decides can change while it is shown: then it is drawn anew, once nobody is in it.
function addOwnField(place, name, latest, here) {
  const area = added(place, "div", "", "own-setting");
  area.dataset.setting = name;
  const own = { name, area, isText: !SETTINGS.get(name).values && name !== "time_zone" };
  const rules = () => {
    const { effective, inherited } = latest();
    if (name === "instructions") return inherited.instructions;
    return [effective[name].enforced, effective[name].enforced && effective[name].value, name === "permission_mode" && effective.max_permission_mode];
  };
  let drawnFor;
  own.isOld = () => !isAlike(rules(), drawnFor);
  own.draw = () => {
    const before = own.saidLast?.() ?? {};
    drawnFor = rules();
    const { settings, effective, inherited } = latest();
    const saved = settings[name];
    area.replaceChildren();
    // What was saved before the rule stays, and has no effect.
    if (name !== "instructions" && effective[name].enforced) {
      addFixed(area, name, effective[name]);
      const nothing = () => {};
      return Object.assign(own, { control: null, value: () => latest().settings[name], choose: nothing, show: nothing, say: nothing, isWrong: () => false, isBusy: () => false, saidLast: () => ({}) });
    }
    const add = name === "instructions" ? addOwnInstructions : addOwnValue;
    const { control, value, choose, show, cell } = add(area, name, saved, { latest, inherited, here });
    const how = addHow(cell);
    let said = {};
    own.say = (what = {}) => {
      said = what;
      how.say(what);
      // A choice has gone back by then.
      control.ariaInvalid = what.isProblem && own.isText ? "true" : null;
      own.show();
    };
    own.isWrong = () => Boolean(said.isProblem);
    own.isBusy = () => Boolean(said.isBusy);
    own.saidLast = () => said;
    // Whoever comes back to the field hears what is wrong with it.
    own.show = () => show(said.isProblem ? how.text() : "");
    Object.assign(own, { control, value, choose });
    own.say(before);
    return own;
  };
  return own.draw();
}

function addOwnValue(place, name, saved, { latest, here }) {
  const cell = added(place, "div", "", "fields setting");
  const mostNow = () => RANKS.indexOf(latest().effective.max_permission_mode);
  const field = addSettingField(cell, name, saved, "Not set here", RANKS.slice(0, mostNow() + 1));
  const say = addWords(cell, field.control);
  const describe = () => {
    const { inherited } = latest();
    const most = mostNow();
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
  const show = (problem) => {
    showZone();
    describe();
    if (problem) field.control.ariaDescription = joined(problem, field.control.ariaDescription);
  };
  return { ...field, show, cell };
}

function addOwnInstructions(place, name, saved, { inherited, here }) {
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
  const field = addSettingField(place, name, saved);
  const isMore = inherited.instructions.length > 0;
  const hint = `For ${here}. ${isMore ? "Claude is told them after those above, which stay." : "Nobody has set others."}`;
  added(place, "p", hint, "hint");
  return { ...field, cell: place, show: (problem) => (field.control.ariaDescription = joined(problem, hint)) };
}

// Whoever goes through a list with the arrow keys makes a choice with each step. So one
// counts after this long, and text after a longer pause, or when its field is left.
const AFTER_CHOICE = 400;
const AFTER_TYPING = 1500;
// The service takes 30 changes a minute from a user, whatever they change. After so many
// saves in a minute there is this long between two, which makes 25 at most.
const MANY_SAVES = 10;
const BETWEEN_SAVES = 4000;
const MANY_TRIES = 5;
// When they were, also those of a form that was left.
let savedAt = [];

const OTHER_WINDOW = "This was changed meanwhile, in another window or on another device.";

// Saves each of `fields` when it is changed, one request after the other. `first` is what
// they show. Returns what gives the latest that the service said. As long as `mine` is
// what is shown.
function saveOnChange(form, path, first, { mine, read, onSaved = () => {} }) {
  let found = first;
  let fields = [];
  // Whether something was saved since, or may have been: then the version is another one.
  let isStale = false;
  // What is on its way, and what may have arrived.
  let sending = new Map();
  let unsure = new Map();
  let running = null;
  let isHurried = false;
  let wake = () => {};
  const isHere = () => listing === mine && form.isConnected;
  const isChanged = (own) => !isAlike(own.value(), found.settings[own.name]);
  const isOpen = (own) => sending.has(own) || isChanged(own);

  // What may have changed for all of them.
  const showAll = () => {
    for (const own of fields) {
      const isFree = !isOpen(own) && !own.area.contains(document.activeElement);
      if (own.isOld() && isFree) own.draw();
      else own.show();
    }
  };

  const keepMine = (own) => {
    own.theirs = false;
    own.refused = null;
    own.control.focus();
    saveNow(own);
  };
  const takeTheirs = (own) => {
    own.theirs = false;
    own.choose(found.settings[own.name]);
    own.say();
    own.control.focus();
  };
  const sayTheirs = (own, value) => {
    const isLong = own.name === "instructions" && value !== null;
    const there = value === null ? "Not set." : isLong ? "" : sentence(String(valueInWords(own.name, value)));
    own.say({
      text: `${OTHER_WINDOW} Saved there: ${there}`.trim(),
      isProblem: true,
      theirs: isLong ? value : null,
      ways: [
        ["Use what is saved", () => takeTheirs(own)],
        ["Save mine instead", () => keepMine(own)],
      ],
    });
  };

  // Puts what the service says now under what was changed here.
  const take = (now) => {
    const before = found;
    const mayBeThere = unsure;
    const values = new Map(fields.map((own) => [own, own.value()]));
    [found, isStale, unsure] = [now, false, new Map()];
    for (const [own, value] of values) {
      const [was, is] = [before, now].map(({ settings }) => settings[own.name]);
      if (isAlike(was, is)) continue;
      const isOurs = mayBeThere.has(own) && isAlike(mayBeThere.get(own), is);
      if (isAlike(value, is) || isAlike(value, was)) {
        own.theirs = false;
        own.choose(is);
        own.say(isOurs || isAlike(value, is) ? { text: "Saved." } : { text: OTHER_WINDOW, isNews: true });
      } else if (!isOurs) {
        own.theirs = true;
        sayTheirs(own, is);
      }
    }
    showAll();
  };
  // Returns why it is not known now what is saved, or null.
  const look = async () => {
    try {
      const now = await read();
      if (now && isHere()) take(now);
      return now ? null : { message: whyNobody(), isSignedOut: true };
    } catch ({ message }) {
      return { message };
    }
  };
  const lookAt = async (own) => {
    own.control.focus();
    own.say({ isBusy: true });
    const why = await look();
    if (!isHere()) return;
    if (why) sayUnsure(own, why.message);
    else if (!isOpen(own) && !own.theirs) own.say();
  };
  const sayUnsure = (own, why) =>
    own.say({
      text: `It is not known whether this was saved: ${why}.`,
      isProblem: true,
      ways: [own.isText ? ["Try again", () => tryAgain(own)] : ["Look again", () => lookAt(own)]],
    });
  const tryAgain = (own) => {
    own.refused = null;
    own.control.focus();
    saveNow(own);
  };

  // `sent` was not saved. What was changed since goes its own way.
  const fail = (own, sent, { message, isUnknown = false, isRefused = false, isSignedOut = false }) => {
    if (!isAlike(own.value(), sent)) return undefined;
    if (!own.isText) own.choose(found.settings[own.name]);
    if (isUnknown) return sayUnsure(own, message);
    if (isRefused) own.refused = { value: sent };
    const after = own.isText ? isSignedOut && "What you have entered stays here." : "What is saved is shown again.";
    return own.say({
      text: joined(whyNotSaved(message), after),
      isProblem: true,
      isSignedOut,
      ways: own.isText && !isRefused ? [["Try again", () => tryAgain(own)]] : [],
    });
  };

  const isReady = (own) => {
    if (!own.isDue || own.theirs || !isChanged(own)) return false;
    return !(own.refused && isAlike(own.refused.value, own.value())) && !isIncomplete(own);
  };
  const isIncomplete = (own) => {
    const why = whyNotWhole(own.name, own.value());
    if (why) own.say({ text: `This is not saved: ${why}.`, isProblem: true });
    return why !== "";
  };

  const sleep = (time) =>
    new Promise((resolve) => {
      const timer = setTimeout(resolve, time);
      wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  const slowDown = async () => {
    const now = performance.now();
    savedAt = savedAt.filter((at) => now - at < 60_000);
    if (savedAt.length < MANY_SAVES || isHurried) return;
    await sleep(savedAt.at(-1) + BETWEEN_SAVES - now);
  };
  const waitFor = async (seconds, some) => {
    for (const own of some) own.say({ text: `There were many changes in a short time. This is saved in ${seconds} seconds.`, isNews: true });
    await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
  };

  const send = async (some) => {
    // Another may have changed the same, or this may be there already.
    const why = isStale ? await look() : null;
    if (!isHere()) return;
    if (why) {
      for (const own of some) fail(own, own.value(), why);
      return;
    }
    await slowDown();
    if (!isHere()) return;
    const now = some.filter((own) => isChanged(own) && !own.theirs && !isIncomplete(own));
    if (now.length === 0) return;
    sending = new Map(now.map((own) => [own, own.value()]));
    const sent = sending;
    const settings = { ...found.settings, ...Object.fromEntries([...sent].map(([{ name }, value]) => [name, value])) };
    const body = JSON.stringify({ settings, version: found.version });
    savedAt.push(performance.now());
    try {
      // It goes on if the page is left. A browser takes no more than 64 KiB for that.
      const keepalive = new Blob([body]).size < 60_000;
      const answer = await ask(path, { method: "PUT", headers: { "content-type": "application/json" }, body, keepalive });
      sending = new Map();
      if (!isHere()) return;
      if (answer === null) {
        for (const [own, value] of sent) fail(own, value, { message: whyNobody(), isSignedOut: true });
        return;
      }
      found = { ...found, settings };
      isStale = true;
      for (const [own, value] of sent) {
        own.tries = 0;
        if (isAlike(own.value(), value)) own.say({ text: "Saved." });
        else if (own.isText) own.say();
      }
      // For the version, and for what applies now.
      await look();
      if (isHere()) onSaved();
    } catch (error) {
      sending = new Map();
      if (isHere()) await afterFailure(sent, error);
    }
  };

  const afterFailure = async (sent, error) => {
    const { status, isOwn, isUnknown, wait } = error;
    const again = [...sent.keys()];
    const isTooOften = again.some((own) => (own.tries = (own.tries ?? 0) + 1) > MANY_TRIES);
    const message = inTitles(error.message);
    if (!isTooOften && isOwn && status === 409) {
      isStale = true;
      for (const own of again) own.isDue = true;
      return;
    }
    if (!isTooOften && status === 429 && wait > 0) {
      await waitFor(wait, again);
      for (const own of again) own.isDue = true;
      return;
    }
    const isRefused = isOwn && [400, 403, 413, 422].includes(status);
    if (isRefused && again.length > 1) {
      // One of them. The others can be saved.
      for (const own of again) own.isDue = own.isAlone = true;
      return;
    }
    for (const own of again) own.tries = 0;
    if (isUnknown) {
      isStale = true;
      unsure = new Map([...unsure, ...sent]);
      const isKnown = (await look()) === null;
      if (!isHere()) return;
      for (const [own, value] of sent) {
        if (isKnown && (own.theirs || !isChanged(own))) continue;
        fail(own, value, { message, isUnknown: !isKnown });
      }
      return;
    }
    for (const [own, value] of sent) fail(own, value, { message, isRefused });
    // An admin may allow less than before.
    if (status === 403) await look();
  };

  const goOn = async () => {
    while (isHere()) {
      const ready = fields.filter(isReady);
      const alone = ready.find((own) => own.isAlone);
      const next = alone ? [alone] : ready;
      if (next.length === 0) break;
      for (const own of next) {
        own.isDue = own.isAlone = false;
        own.say({ isBusy: true });
      }
      await send(next);
    }
    for (const own of fields) {
      own.isDue = false;
      // Nothing is left to do for it, or somebody goes on typing there.
      if (own.isBusy() && (own.isText || !isOpen(own))) own.say();
    }
  };
  const save = () => (running ??= goOn().finally(() => (running = null)));

  // Now, and not after a pause.
  const saveNow = (...some) => {
    for (const own of some) {
      clearTimeout(own.timer);
      own.isNew = false;
      own.isDue = true;
    }
    return save();
  };
  const isTyped = () => form.isConnected && fields.some(isOpen);
  isTyped.send = async () => {
    isHurried = true;
    wake();
    try {
      // What is on its way already is not sent once more.
      const isSent = (own) => sending.has(own) && isAlike(sending.get(own), own.value());
      await saveNow(...fields.filter((own) => isOpen(own) && !isSent(own)));
    } finally {
      isHurried = false;
    }
  };
  // Returns what says later how it went with all that is to be saved now: "failed", "late", or
  // "" if it is saved. What has failed before does not count, for that was said.
  isTyped.follow = () => {
    const isToSave = (own) => isOpen(own) && (own.isNew || own.isDue || !own.isWrong());
    const some = fields.filter(isToSave).map((own) => [own, own.value()]);
    return () => {
      const left = some.filter(([own, value]) => !isAlike(found.settings[own.name], value)).map(([own]) => own);
      if (left.length === 0) return "";
      return left.some(isToSave) ? "late" : "failed";
    };
  };
  drafts.push(isTyped);

  const add = (own) => {
    fields.push(own);
    const leave = () => own.isNew && isHere() && saveNow(own);
    own.area.addEventListener("input", () => {
      own.show();
      clearTimeout(own.timer);
      own.isNew = true;
      // Whoever enters the same once more means it, and an admin may allow it by now.
      own.refused = null;
      own.timer = setTimeout(leave, own.isText ? AFTER_TYPING : AFTER_CHOICE);
      if (!own.theirs) {
        if (!isOpen(own)) own.say();
        else if (!own.isText) own.say({ isBusy: true });
        else if (!own.isWrong()) own.say();
      } else if (!isChanged(own)) takeTheirs(own);
    });
    // When it is left, and with Enter. A list says this with each step.
    own.area.addEventListener("change", () => own.isText && leave());
    // Once the focus is where it goes.
    own.area.addEventListener("focusout", () => setTimeout(() => isHere() && showAll()));
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    for (const own of fields) if (own.isNew) saveNow(own);
  });
  return { add, latest: () => found };
}

// The form for an account, or for a system: `here` says which.
function addOwnSettings(place, path, found, here, { isOnePart = false, ...more }) {
  added(place, "p", `${BY_ITSELF} ${ONLY_LATER}`, isOnePart ? "hint" : "hint above-parts");
  const form = added(place, "form", "", isOnePart ? "fields" : "parts");
  const groups = addGroups(form, isOnePart);
  const { add, latest } = saveOnChange(form, path, found, more);
  for (const [title, names] of GROUPS) {
    for (const name of names) add(addOwnField(groups.get(title), name, latest, here));
  }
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
  await addDevice(place, mine);
  if (listing !== mine) return null;
  const area = added(place, "div", "");
  addMyWindow(place, mine);
  const read = () => ask(path);
  const found = await read();
  if (listing !== mine || !found) return false;
  addOwnSettings(area, path, found, "all your systems", { mine, read });
  return true;
}

// Those of a system, as a part of its page. `found` is what the service has said
// of them, or the error instead. `onSaved` is called when some were saved.
function addSystemSettings(place, systemPath, found, mine, onSaved) {
  const path = `${systemPath}/settings`;
  const part = addPart(place, "Claude Code", "How it works in the terminals of this system.");
  const other = added(part.previousElementSibling, "p", "What is not set here comes from ", "about");
  added(other, "a", "the settings of your account").href = "#settings";
  other.append(", or from what an admin has set for everybody.");
  const area = added(part, "div", "", "fields");
  if (found instanceof Error) {
    added(area, "p", `The settings cannot be shown: ${found.message}.`, "problem");
    return;
  }
  addOwnSettings(area, path, found, "this system", { mine, read: () => ask(path), onSaved, isOnePart: true });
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

// `mode` gives what is chosen for the permission mode, and its rule.
function addMost(place, saved, mode) {
  const cell = added(place, "div", "", "fields setting");
  // The last is no limit.
  const modes = RANKS.slice(0, -1).map((mode) => [mode, nameOfMode(mode)]);
  const field = addList(cell, MOST_OF, modes, saved === RANKS.at(-1) ? null : saved, "No limit");
  const say = addWords(cell, field.control);
  const show = () => {
    const value = field.value();
    const enforced = mode();
    // With less than that nothing can be saved.
    if (enforced?.mode === "enforced" && (value === null || RANKS.indexOf(value) >= RANKS.indexOf(enforced.value))) {
      const name = nameOfMode(enforced.value);
      return say(`${name} is enforced above, so ${name} is the most, whatever is chosen here.`, false);
    }
    const none = "People can choose any permission mode, also Bypass.";
    return say(value === null ? none : `People choose freely up to ${nameOfMode(value)}. What allows more is refused, also in a shell.`, false);
  };
  // Also when the mode above changes.
  place.addEventListener("input", show);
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
  let shown = null;
  const draw = (found) => {
    shown = found;
    const fields = (groups) => {
      const values = GROUPS.flatMap(([title, names]) =>
        names.map((name) => [name, addRuledField(groups.get(title), name, found.settings[name])]),
      );
      const mode = values.find(([name]) => name === "permission_mode")[1];
      const most = addMost(groups.get("What Claude may do"), found.max_permission_mode, mode);
      return () => ({
        // With those that have no field here, as they are.
        settings: { ...found.settings, ...Object.fromEntries(values.map(([name, value]) => [name, value()])) },
        max_permission_mode: most(),
      });
    };
    form = addSettingsForm(area, "/api/settings", found, fields, { mine, changeFor, read: load, show: draw });
    return form;
  };
  draw(first);
  return (found) => {
    if (found.version !== shown.version && !form.isTyped()) draw(found);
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
