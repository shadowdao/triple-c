"use strict";

// Variables and secrets: the lists of them, the form for one, and adding several
// variables from pasted lines, for the page of systems (one's own, and those of teams
// that one manages) and for admins (those for everybody and of all teams). As in the
// other scripts, all that comes from the service is put into the page as text only.
//
// A hidden value is only ever in the field that it is entered in, which has the class
// "secret": see `hideWhatIsIn`. Nothing else here may quote one, also not a line that
// was not understood.

// What the service takes: `src/secrets/variable.rs` and `src/routes/secrets.rs`.
// The service adds the names to the end of this file, as VARIABLE_RULES.
const A_VARIABLE = "[A-Za-z_][A-Za-z0-9_]{0,127}";
const MOST_AT_ONCE = 200;
const LONGEST_VALUE = 64 * 1024;
const LONGEST_VISIBLE = 4 * 1024;
const LONGEST_REQUEST = 400 * 1024;

const WHEN_IT_COUNTS =
  "A change reaches only terminals that are opened after it. Those that are open keep the old value until they are ended.";
const WHEN_A_KEY_COUNTS =
  "A system gets what is changed here when the next terminal is opened there, and then it holds for all terminals of that system.";
const WHO_CAN_READ = "Whoever uses a system can read everything that it is given, also what is hidden here.";
const SEEN_HERE = "Its value can be seen here";
// In two parts, or whatever looks for keys in files would take this for one.
const KEY_BEGINS = ["-----BEGIN OPENSSH", "PRIVATE KEY-----"].join(" ");
const LONGEST_KEY = 16 * 1024;
const VISIBLE_TO = {
  own: "For what is no secret, such as NODE_ENV=development. Only you see it.",
  shared: "For what is no secret, such as NODE_ENV=development. Everybody who can use it sees it.",
};

const inBytes = (text) => new TextEncoder().encode(text).length;
const countOfVariables = (number) => `${number} ${number === 1 ? "variable" : "variables"}`;

// What there is

// `askFor` asks the service. Systems are those of whoever asks.
async function loadVariables(askFor = ask) {
  const paths = ["/api/secrets", "/api/teams", "/api/me", "/api/systems"];
  const found = await Promise.all(paths.map((path) => askFor(path)));
  if (found.includes(null)) return null;
  const [secrets, teams, { is_admin }, systems] = found;
  return {
    secrets,
    teams: teams.filter(({ can_manage }) => can_manage),
    isAdmin: is_admin,
    systems: systems.map(({ id, name }) => ({ id, name })),
  };
}

// For whom there can be some on this page, as for backends.
function placesOfVariables({ teams, isAdmin }, isForAdmins) {
  const ofTeams = teams.map(({ id, name }) => ({
    key: id,
    title: `For the team ${name}`,
    whom: `for the team ${name}`,
    about: "Its members can choose them for their systems.",
    none: "The team has none.",
    more: { scope: "team", team_id: id },
    isShared: true,
    isRestricted: !isAdmin,
  }));
  const own = {
    key: "own",
    title: "Your own",
    whom: "of your own",
    about: "Only your systems are given them, and nobody else sees them here.",
    none: "You have none of your own.",
    more: { scope: "user" },
  };
  const everybody = {
    key: "everybody",
    title: "For everybody",
    whom: "for everybody",
    about: "All who may sign in can choose them for their systems.",
    none: "There are none for everybody.",
    more: { scope: "global" },
    isShared: true,
  };
  if (isForAdmins) return [everybody, ...ofTeams];
  return isAdmin ? [own] : [own, ...ofTeams];
}

const isOfPlace = ({ more }, { scope, team_id }) => more.scope === scope && (more.team_id ?? null) === team_id;

function secretInWords({ kind, name, meta }) {
  const what = KINDS_OF_SECRETS.get(kind) ?? kind;
  if (kind === "env") return meta.variable === name ? `${what}.` : `${what} ${meta.variable}.`;
  if (kind === "git") return `${what} to ${meta.host} as ${meta.username}.`;
  if (kind === "bedrock") return `${what}, region ${meta.region}.`;
  if (kind === "ssh_key") return `${what} for ${listInWords(meta.hosts)}.`;
  return `${what}.`;
}

// What can be seen of it, but for a value.
const seenOfSecret = ({ kind, name, meta, required, visible, on_all_systems }) =>
  JSON.stringify([kind, name, meta, required, visible, on_all_systems]);

// The lists

// What became of the last lines that were pasted: said once, above the lists.
let lastPasted = null;

const TYPES_OF_KEYS = new Map([
  ["ed25519", "Ed25519"],
  ["ecdsa", "ECDSA"],
  ["rsa", "RSA"],
]);
const keyInWords = ({ type, bits, fingerprint }) =>
  `${TYPES_OF_KEYS.get(type) ?? type}${type === "ed25519" ? "" : ` with ${bits} bits`}, ${fingerprint}`;

// The public half of an SSH key, to take it to the other side.
function addPublicKey(place, name, { public_key }, key) {
  const text = added(place, "pre", public_key, "value");
  text.ariaLabel = `Public key of ${name}`;
  text.role = "region";
  text.tabIndex = 0;
  const said = document.createElement("p");
  said.className = "done";
  said.role = "status";
  const copy = addKeyed(place, "Copy public key", "", key, async () => {
    putText(said, "");
    try {
      await navigator.clipboard.writeText(text.textContent);
      said.textContent = "Copied.";
    } catch {
      getSelection().selectAllChildren(text);
      said.textContent = "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.";
    }
  });
  copy.ariaLabel = `Copy public key of ${name}`;
  place.append(said);
  return copy;
}

// Draws the lists, and returns what shows them as they are later.
function addVariables(place, isForAdmins, askFor, changeFor) {
  const intro = added(place, "div", "", "intro");
  added(
    intro,
    "p",
    "Systems give these to their terminals: variables, and what signs in to Claude, to git or to other servers.",
  );
  added(intro, "p", `${WHEN_IT_COUNTS} Only SSH keys change for the whole system, with the next terminal that is opened there.`, "seen");
  added(intro, "p", WHO_CAN_READ, "seen");
  if (lastPasted) addPasted(place, lastPasted);
  lastPasted = null;
  const ofDeleted = added(place, "div", "");
  const onDeleted = (secret) => secret.kind === "ssh_key" && addDeletedKey(ofDeleted, secret);
  const showLists = addArea(place, (area, found) => {
    const places = placesOfVariables(found, isForAdmins);
    for (const where of places) {
      const part = addPart(area, where.title, where.about);
      const secrets = found.secrets.filter((secret) => isOfPlace(where, secret));
      if (secrets.length === 0) added(part, "p", where.none, "none");
      const rows = added(part, "ul", "", "rows");
      for (const secret of secrets) addSecretRow(rows, secret, found, askFor, changeFor, onDeleted);
      const actions = added(part, "div", "", "actions");
      for (const [text, hash, label] of [
        ["Add one", "new-variable", "Add a variable or secret"],
        ["Paste several variables", "paste-variables", "Paste several variables"],
      ]) {
        const link = added(actions, "a", text, "button");
        link.href = `#${hash}=${where.key}`;
        link.ariaLabel = `${label} ${where.whom}`;
        link.dataset.key = `${hash}:${where.key}`;
      }
    }
    if (isForAdmins) return;
    const isElsewhere = (secret) => secret.can_use && !places.some((where) => isOfPlace(where, secret));
    const others = found.secrets.filter(isElsewhere);
    if (others.length > 0) {
      const part = addPart(area, "Shared with you", "You can choose these for your systems, and not change them here.");
      const rows = added(part, "ul", "", "rows");
      for (const secret of others) addSecretRow(rows, { ...secret, can_manage: false }, found, askFor, changeFor);
    }
    if (found.isAdmin) {
      const hint = added(area, "p", "Those for everybody and for teams are changed on ", "hint");
      added(hint, "a", "the page for administrators").href = "/admin#variables";
      hint.append(".");
    }
  });
  const showGiven = isForAdmins ? () => {} : addGiven(place);
  return (found) => {
    showLists(found);
    showGiven(found);
  };
}

function addPasted(place, { count, left }) {
  const section = added(place, "section", "", "attention");
  const said = added(section, "p", `${countOfVariables(count)} ${count === 1 ? "was" : "were"} added.`, "done");
  said.role = "status";
  if (left.length === 0) return;
  added(section, "p", "Not added:");
  addLeftOut(section, left);
}

// The service has it no more, but the other side still lets it in.
function addDeletedKey(place, { id, name, meta }) {
  const section = added(place, "section", "", "attention fields");
  const said = added(section, "p", `${name} was deleted.`, "done");
  said.role = "status";
  added(section, "p", `To end it for certain, remove this public key at the other server. It was for ${listInWords(meta.hosts)}. Its fingerprint is ${meta.fingerprint}.`);
  addPublicKey(section, name, meta, `copy-deleted:${id}`);
  const close = addedButton(section, "Close", "", () => {
    section.remove();
    element("title").focus();
  });
  close.ariaLabel = `Close what is said about ${name}`;
}

function addSecretRow(rows, secret, found, askFor, changeFor, onDeleted = () => {}) {
  const { id, kind, name, meta, visible, value, can_use, can_manage } = secret;
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", name, "title");
  const isSeen = typeof value === "string";
  const isKey = kind === "ssh_key";
  const about = isSeen ? "Its value:" : visible ? "" : isKey ? "Its private half is hidden." : "Its value is hidden.";
  added(words, "p", `${secretInWords(secret)} ${about}`.trim(), "seen");
  if (isSeen) added(words, "pre", value, "value");
  else if (visible && can_use) added(words, "p", "Its value cannot be shown now. If this stays so, save it again.", "why");
  if (isKey) {
    added(words, "p", `${meta.made_here ? "Made here. " : ""}${keyInWords(meta)}`, "seen");
    addPublicKey(words, name, meta, `copy:${id}`);
    addHostKeys(words, meta);
  }
  if (!can_use) added(words, "p", `You cannot use it yourself at the moment${visible ? ", so its value is not shown to you" : ""}.`, "seen");
  addWhere(words, secret, found);
  for (const { systems } of isKey ? (secret.chosen_for ?? []) : []) addOutgrown(words, systems, found);
  if (!can_manage) return;
  const actions = added(row, "div", "", "actions");
  const link = added(actions, "a", "Change", "button");
  link.href = `#variable=${encodeURIComponent(id)}`;
  link.ariaLabel = `Change ${name}`;
  link.dataset.key = `change:${id}`;
  const remove = addKeyed(actions, "Delete", "", `delete:${id}`, () => deleteSecret(secret, askFor, changeFor, onDeleted));
  remove.ariaLabel = `Delete ${name}`;
}

// Of a shared SSH key: which of one's systems do not get it, because it is for more servers now.
function addOutgrown(place, systems, found) {
  const line = added(place, "p", "Its servers were changed after you chose it, so it is not given to ", "why");
  addLinksTo(line, found.systems.filter(({ id }) => systems.includes(id)));
  line.append(". Look at them there, and choose it again if you agree.");
}

function addLinksTo(line, systems) {
  systems.forEach(({ id, name }, index) => {
    if (index > 0) line.append(index === systems.length - 1 ? " and " : ", ");
    // It is another page than the one for admins.
    added(line, "a", name).href = `/terminal#system=${encodeURIComponent(id)}`;
  });
}

// Which systems have it. Of a shared one, only one's own are known.
function addWhere(place, { scope, required, on_all_systems, systems }, found) {
  if (on_all_systems) return added(place, "p", "On all your systems, also on later ones.", "seen");
  if (required) return added(place, "p", "Required: every system that can have it is given it.", "seen");
  const names = found.systems.filter(({ id }) => systems.includes(id));
  if (names.length === 0) {
    if (scope !== "user") return null;
    return added(place, "p", "On none of your systems yet. Choose it in the settings of a system.", "seen");
  }
  const line = added(place, "p", scope === "user" ? "On " : "Of your systems, on ", "seen");
  addLinksTo(line, names);
  line.append(".");
  return line;
}

// What one system gets, as the service says it: which of two that set the same
// variable, and why one is left out.
function addGiven(place) {
  const part = addPart(place, "What a system gets", [
    "In a terminal that is opened now.",
    "Of two that set the same variable it gets yours first, and of yours one that was chosen for it. Then comes one for everybody, then a team's.",
  ]);
  const section = part.parentElement;
  const cell = added(part, "div", "", "fields");
  const select = addField(cell, "System", "select");
  const answer = added(part, "div", "", "fields");
  answer.ariaLive = "polite";
  let turn = 0;
  const look = async () => {
    turn += 1;
    const mine = turn;
    const isPast = () => mine !== turn || !section.isConnected;
    const id = select.value;
    let given = null;
    let why = "";
    try {
      given = await ask(`/api/systems/${encodeURIComponent(id)}/secrets`);
    } catch (error) {
      why = error.message;
    }
    if (isPast()) return;
    answer.replaceChildren();
    if (!given) {
      added(answer, "p", why ? `This cannot be shown: ${why}.` : "You are not signed in.", "problem");
      return;
    }
    if (given.secrets.length === 0) added(answer, "p", "It gets none of these.", "none");
    const rows = added(answer, "ul", "", "rows");
    for (const secret of given.secrets) {
      const row = added(rows, "li", "", "row");
      const words = added(row, "div", "");
      added(words, "span", secret.name ?? NOT_SEEN, "title");
      if (secret.name) added(words, "p", describeSecret(secret), "seen");
      if (secret.withheld) added(words, "p", `Left out: ${secret.withheld}.`, "why");
      else added(words, "p", "Given.", "done");
      if (secret.remark) added(words, "p", sentence(secret.remark), "seen");
    }
    const link = added(answer, "a", "Choose what it gets", "button");
    link.href = `#system=${encodeURIComponent(id)}`;
  };
  select.addEventListener("input", look);
  let shown = null;
  return ({ systems }) => {
    section.hidden = systems.length === 0;
    const now = JSON.stringify(systems);
    if (now !== shown) {
      const was = select.value;
      select.replaceChildren();
      for (const { id, name } of systems) added(select, "option", name).value = id;
      if (systems.some(({ id }) => id === was)) select.value = was;
      shown = now;
    }
    if (systems.length > 0) look();
  };
}

// Asks before one is deleted, and says it if it is another one by then.
function deleteSecret(seen, askFor, changeFor, onDeleted) {
  const { id, name, scope, kind, meta } = seen;
  const isOwn = scope === "user";
  const ofKey = kind === "ssh_key" && [
    isOwn
      ? "Systems do not get this key any more. One that is running keeps it until you open another terminal there, or restart it."
      : "No system gets this key any more, whoever chose it. One that is running keeps it until its owner opens another terminal there, or restarts it.",
    `Whoever has copied it can still use it. To end it for certain, remove the public key at the other server: ${meta.fingerprint}, used for ${listInWords(meta.hosts)}.`,
    "Its public key stays in view until you close it.",
  ];
  confirmFirst({
    title: `Delete ${name}?`,
    texts: ofKey || [
      scope === "user" ? "Your systems are not given it any more." : "No system is given it any more, whoever chose it.",
      "Terminals that are open keep it until they are ended.",
      (scope !== "user" || kind !== "env") &&
        "Whoever used it may have kept its value. If it must not work any more, withdraw it where it comes from.",
    ].filter(Boolean),
    action: "Delete it",
    doing: "Deleting",
    isDanger: true,
    run: async () => {
      const { version } = seen;
      try {
        const isDone = await changeFor("DELETE", `/api/secrets/${encodeURIComponent(id)}`, { version });
        if (isDone !== null) onDeleted(seen);
        return isDone;
      } catch (error) {
        if (isGone(error)) return true;
        if (error.status !== 409) throw error;
        const all = await askFor("/api/secrets").catch(() => null);
        const now = all?.find((one) => one.id === id);
        if (!now || now.version === version) throw error;
        // The list behind the question is to say the same.
        await lookAgain();
        const isSame = seenOfSecret(now) === seenOfSecret(seen);
        seen = now;
        const what = isSame ? "What is seen of it is the same, so it is the value" : `It is now "${now.name}": ${secretInWords(now)}`;
        throw Object.assign(new Error(`${MEANWHILE}. ${what}`.replace(/\.$/, "")), { isOther: true });
      }
    },
  });
}

// The form for one

// Hides what is in `field`, or shows it. Where a browser has no dots for a field with
// several lines, nothing is seen at all.
function maskWhatIsIn(field, isHidden) {
  field.classList.toggle("secret", isHidden);
  if (CAN_HIDE) field.style.webkitTextSecurity = isHidden ? "disc" : "none";
  else field.style.color = isHidden ? "transparent" : "";
  field.style.caretColor = CAN_HIDE || !isHidden ? "" : "GrayText";
}

function addTextField(place, title, value, hint = "", more = {}) {
  const input = addField(place, title, "input", hint);
  Object.assign(input, { autocomplete: "off", spellcheck: false, required: true, autocapitalize: "off" }, more);
  input.value = value ?? "";
  return input;
}

// `use` here and below: see `hideWhatIsIn`.
function addHiddenField(place, title, use) {
  const input = addTextField(place, title, "");
  hideWhatIsIn(input, use);
}

// A field with several lines, since some values have them. An input would put them all
// into one without a word.
function addValueField(place, title, rows, use) {
  const field = addField(place, title, "textarea");
  field.rows = rows;
  hideWhatIsIn(field, use);
  maskWhatIsIn(field, true);
}

// Shows the form for the secret with this ID, or for a new one for `key`, in `place`.
// `load` gives what `loadVariables` does, and `onSaved` goes on.
function addVariablePage(place, found, { id = null, key = null, isForAdmins }, mine, load, changeFor, onSaved) {
  place.replaceChildren();
  const secret = found.secrets.find((one) => one.id === id && one.can_manage) ?? null;
  const places = placesOfVariables(found, isForAdmins);
  const where = places.find((one) => (id ? secret && isOfPlace(one, secret) : one.key === key));
  if (!where) return addNoPlace(place, id ? "This is gone, or you cannot change it here." : "You cannot add anything there.");
  const title = secret ? secret.name : "New variable or secret";
  element("title").textContent = title;
  setTitle(title);
  const form = added(place, "form", "", "parts");
  const part = addPart(form, `${secret ? (KINDS_OF_SECRETS.get(secret.kind) ?? secret.kind) : "Variable or secret"} ${where.whom}`, [
    where.about,
    secret && (secret.kind === "ssh_key" ? WHEN_A_KEY_COUNTS : WHEN_IT_COUNTS),
    WHO_CAN_READ,
  ].filter(Boolean));
  part.classList.add("variable");
  const fields = addSecretFields(part, secret, where, found.isAdmin);

  const problem = addProblem(part);
  const actions = added(part, "div", "", "actions");
  const submit = added(actions, "button", secret ? "Save" : "Add", "primary");
  added(actions, "a", "Cancel", "button").href = "#variables";
  watch(form, fields.entered);
  // What a new SSH key is saved as.
  let made = null;
  const save = async () => {
    const wanted = fields.value();
    made = null;
    if (!secret) return (made = await changeFor("POST", "/api/secrets", { ...where.more, ...wanted }));
    const { version } = secret;
    try {
      return await changeFor("PUT", `/api/secrets/${encodeURIComponent(id)}`, { ...wanted, version });
    } catch (error) {
      if (error.status !== 409 && !isGone(error)) throw error;
      // There are other reasons for these answers.
      const all = await load().catch(() => null);
      const now = all?.secrets.find((one) => one.id === id);
      if (!all || now?.version === version) throw error;
      throw Object.assign(new Error(now ? MEANWHILE : "it was deleted meanwhile"), { isOther: true });
    }
  };
  const loadOther = async () => {
    try {
      const now = await load();
      if (listing !== mine || !now) return;
      const again = addVariablePage(place, now, { id, key, isForAdmins }, mine, load, changeFor, onSaved);
      (again ?? element("title")).focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const hasNewKey = fields.hasNewKey();
    const isSaved = await once(submit, "Saving", problem, "It was not saved", save, (error) => {
      if (!error.isOther) return;
      problem.textContent = `Nothing was saved: ${error.message}. What you have entered is still here. `;
      addedButton(problem, "Load what is saved", "", loadOther);
    });
    if (!isSaved) return fields.forget();
    for (const field of form.querySelectorAll(".secret")) emptySecret(field);
    if (hasNewKey && secret) made = await load().then((all) => all?.secrets.find((one) => one.id === id), () => null);
    if (listing !== mine) return;
    if (hasNewKey && made?.meta) showNewKey(place, made, secret, onSaved);
    else onSaved();
  });
  return submit;
}

function addNoPlace(place, text) {
  added(place, "p", text, "gone");
  added(place, "a", "Show variables and secrets", "button primary").href = "#variables";
  return null;
}

// Whether all systems get it, for whom that is to say.
function addForAll(place, saved, { isShared }, isAdmin) {
  if (isShared && !isAdmin) {
    if (saved?.required) added(place, "p", "An administrator made it required: every system that can have it is given it.", "seen");
    return () => ({});
  }
  const name = isShared ? "required" : "on_all_systems";
  const input = isShared
    ? addChoice(place, "checkbox", "Required", "Every system that can have it is given it, whether or not its owner chooses it.")
    : addChoice(place, "checkbox", "On all my systems", "Also on those that you create later. Otherwise choose it in the settings of each system.");
  input.checked = Boolean(saved?.[name]);
  return () => ({ [name]: input.checked });
}

const refusedToManagers = () =>
  `You can set variables whose names end in ${listInWords(VARIABLE_RULES.endings)}. Others, and those that known tools act on, need an administrator.`;

function addSecretFields(part, secret, where, isAdmin) {
  let kind = secret?.kind ?? "env";
  let now = null;
  const area = document.createElement("div");
  area.className = "fields";
  if (!secret) {
    const choices = added(part, "fieldset", "", "choices kinds");
    added(choices, "legend", "Type", "title");
    // Variables first.
    for (const [value, title] of [...KINDS_OF_SECRETS].reverse()) {
      // The service gives a shared one to no system.
      if (value === "bedrock" && where.isShared) continue;
      const input = addChoice(choices, "radio", title, "");
      input.name = "kind";
      input.checked = value === kind;
      input.addEventListener("change", () => {
        kind = value;
        draw();
      });
    }
  }
  part.append(area);
  const forAll = addForAll(part, secret, where, isAdmin);
  const draw = () => {
    for (const field of area.querySelectorAll(".secret")) emptySecret(field);
    area.replaceChildren();
    now =
      kind === "env"
        ? addVariableFields(area, secret, where)
        : kind === "ssh_key"
          ? addSshKeyFields(area, secret, where)
          : addCredentialFields(area, secret, kind);
  };
  draw();
  return {
    value: () => ({ ...now.value(), ...forAll() }),
    entered: () => [kind, now.entered(), forAll()],
    forget: () => now.forget?.(),
    hasNewKey: () => now.hasNewKey?.() ?? false,
  };
}

function addVariableFields(place, secret, { isShared, isRestricted }) {
  const variable = addTextField(
    place,
    "Name of the variable",
    secret?.meta.variable,
    isRestricted ? refusedToManagers() : "Letters, digits and underscores, such as DATABASE_URL.",
    { pattern: A_VARIABLE, maxLength: 128 },
  );
  let field;
  addValueField(place, "Value", 3, (now) => (field = now));
  const hint = added(place, "p", "", "hint");
  const note = added(place, "p", "", "seen");
  const again = added(place, "p", "", "why");
  again.role = "status";
  const visible = addChoice(place, "checkbox", SEEN_HERE, isShared ? VISIBLE_TO.shared : VISIBLE_TO.own);
  visible.checked = Boolean(secret?.visible);
  const name = addTextField(
    place,
    "Name in lists (optional)",
    secret && secret.name !== secret.meta.variable ? secret.name : "",
    "Without one it is called like the variable.",
    { maxLength: 128, required: false },
  );
  // Only one that can be seen is here.
  const isKnown = typeof secret?.value === "string";
  if (isKnown) field.value = secret.value;
  // A browser may write line ends in its own way.
  const first = field.value;
  const isSame = () => isKnown && field.value === first;

  const show = () => {
    const isOther = secret && variable.value.trim() !== secret.meta.variable;
    const isUnveiled = secret && !secret.visible && visible.checked;
    const isNeeded = !isKnown && (isOther || isUnveiled);
    maskWhatIsIn(field, !visible.checked);
    field.required = !secret || isKnown || isNeeded;
    const why = isOther ? "the variable is another one" : "a hidden value cannot be made visible";
    putText(again, isNeeded && field.value === "" ? `Enter the value again, because ${why}.` : "");
    putText(hint, secret && !isKnown && !isNeeded ? "One is saved, which cannot be read here. Leave this empty to keep it." : "");
    const { length } = field.value;
    const hasEdge = /^\s|\s$/.test(field.value);
    const size = `${length} ${length === 1 ? "character" : "characters"}`;
    putText(
      note,
      length > 0 && (hasEdge || !visible.checked)
        ? `${size}.${hasEdge ? " There is a space or a line break at its beginning or end, which is kept." : ""}`
        : "",
    );
    field.ariaDescription = `${again.textContent} ${hint.textContent}`.trim();
  };
  for (const input of [variable, field.closest("label"), visible]) input.addEventListener("input", show);
  show();

  const value = () => {
    const wanted = { name: name.value.trim() || variable.value.trim(), visible: visible.checked };
    const isOther = secret && variable.value.trim() !== secret.meta.variable;
    if (field.value !== "" && !(isSame() && !isOther)) {
      wanted.value = { env: { variable: variable.value.trim(), value: isSame() ? secret.value : field.value } };
    }
    return wanted;
  };
  // Of a hidden value no more than that there is one.
  const entered = () => [
    variable.value,
    visible.checked ? field.value : field.value !== "" && !isSame(),
    visible.checked,
    name.value,
  ];
  return { value, entered };
}

// Those of a key, a git token or a Bedrock credential: what of it can be seen, and what
// cannot.
const PARTS_OF_CREDENTIALS = new Map([
  ["anthropic_api_key", { seen: [], hidden: [["key", "API key"]] }],
  [
    "bedrock",
    {
      seen: [["region", "Region", "Such as eu-west-1."]],
      hidden: [
        ["access_key_id", "Access key ID"],
        ["secret_access_key", "Secret access key"],
      ],
    },
  ],
  [
    "git",
    {
      seen: [
        ["host", "Host", "Only its name, such as git.example.com."],
        ["username", "User name", "As the host asks for it together with a token."],
      ],
      hidden: [["token", "Token"]],
    },
  ],
]);

function addCredentialFields(place, secret, kind) {
  const { seen, hidden } = PARTS_OF_CREDENTIALS.get(kind) ?? { seen: [], hidden: [] };
  const name = addTextField(place, "Name", secret?.name, "", { maxLength: 128 });
  const plain = seen.map(([field, title, hint]) => [field, addTextField(place, title, secret?.meta[field], hint)]);
  const secrets = hidden.map(([field]) => [field, null]);
  for (const [at, [, title]] of hidden.entries()) addHiddenField(place, title, (now) => (secrets[at][1] = now));
  if (kind === "bedrock") {
    const instead = added(place, "p", "It is in the terminal as it is, so programs there can read and keep it. ", "why");
    instead.append("A ");
    added(instead, "a", "backend on Amazon Bedrock").href = "/terminal#new-backend=own";
    instead.append(" keeps the key here instead, and gives terminals access for an hour at a time.");
  }
  const words = added(place, "p", "", "hint");
  words.role = "status";
  const isOther = () => plain.some(([field, input]) => input.value.trim() !== secret?.meta[field]);
  const isTyped = () => secrets.some(([, input]) => input.value !== "");
  const isNeeded = () => !secret || isOther() || isTyped();
  const titles = listInWords(hidden.map(([, title]) => title.replace(/^[A-Z](?=[a-z])/, (letter) => letter.toLowerCase())));
  const show = () => {
    for (const [, input] of secrets) input.required = isNeeded();
    const kept = `${hidden.length === 1 ? "It is" : "They are"} saved and cannot be read here. Leave this empty to keep what is saved.`;
    putText(words, !secret ? "" : !isNeeded() ? kept : isOther() && !isTyped() ? `Enter the ${titles} again, because what is above is changed.` : "");
    for (const [, input] of secrets) input.ariaDescription = words.textContent;
  };
  for (const [, input] of [...plain, ...secrets]) input.closest("label").addEventListener("input", show);
  show();
  const value = () => {
    const wanted = { name: name.value };
    if (!isNeeded()) return wanted;
    const entries = [...plain, ...secrets].map(([field, input]) => [field, input.value.trim()]);
    return { ...wanted, value: { [kind]: Object.fromEntries(entries) } };
  };
  const entered = () => [name.value, ...plain.map(([, input]) => input.value), ...secrets.map(([, input]) => input.value !== "")];
  return { value, entered };
}

// The fields of an SSH key. A private one is read in the browser, sent once, and then it is in
// no field any more, whatever the answer is.
function addSshKeyFields(place, secret, { isShared }) {
  added(place, "p", "Your systems sign in with it elsewhere: to git over SSH, or to a server.", "seen");
  if (isShared) {
    added(
      place,
      "p",
      "Everybody who can use this key can copy it, and the other server cannot tell who it was. Use one that may do little, such as a deploy key for one repository.",
      "why",
    );
  }
  const [ofKey, others] = [0, 1].map(() => document.createElement("div"));
  ofKey.className = others.className = "fields";
  // What is changed most often first.
  place.append(...(secret ? [others, ofKey] : [ofKey, others]));

  const name = addTextField(others, "Name", secret?.name, "", { maxLength: 128 });
  const addLines = (title, lines, hint) => {
    const field = addField(others, title, "textarea", hint);
    Object.assign(field, { rows: 3, autocomplete: "off", spellcheck: false, autocorrect: false, autocapitalize: "off" });
    field.value = lines?.join("\n") ?? "";
    return field;
  };
  const hosts = addLines(
    "For these hosts",
    secret?.meta.hosts,
    "One on each line, as you type it after ssh or as it is in the address of a repository, such as github.com. With *. before it, a name counts for all below it.",
  );
  hosts.required = true;
  const hostKeys = addLines(
    "Host keys (optional)",
    secret?.meta.host_keys,
    "Lines as in a known_hosts file, by which the servers are known. GitHub, GitLab.com and Bitbucket are known already. For another one without a line here, connect once in a terminal and answer the question.",
  );
  if (secret && isShared) {
    added(others, "p", "If you add hosts or host keys, whoever has chosen this key is not given it until they have looked at them and choose it again.", "why");
  }

  if (secret) {
    added(ofKey, "h3", "The key");
    added(ofKey, "p", keyInWords(secret.meta), "seen");
    addPublicKey(ofKey, secret.name, secret.meta, `copy:${secret.id}`);
  }
  let how = secret ? "keep" : "make";
  const choices = added(ofKey, "fieldset", "", "choices");
  added(choices, "legend", secret ? "Keep or replace it" : "Where it comes from", "title");
  const recommended = "It is Ed25519, and nobody has had it before. You are shown its public half.";
  for (const [value, title, about] of [
    secret && ["keep", "Keep this key", ""],
    ["make", secret ? "Replace it with a new key" : "Make a new key (recommended)", recommended],
    ["have", secret ? "Replace it with one that I have" : "Use one that I have", "From a file or pasted. Better make a new one here if you can: it can do no more than what you let it in for."],
  ].filter(Boolean)) {
    const input = addChoice(choices, "radio", title, about);
    input.name = "how";
    input.checked = value === how;
    input.addEventListener("change", () => {
      how = value;
      show();
    });
  }

  const pasted = added(ofKey, "div", "", "fields");
  const chooser = document.createElement("input");
  chooser.type = "file";
  chooser.hidden = true;
  chooser.ariaLabel = "File with the private key";
  const said = document.createElement("p");
  said.className = "seen";
  said.role = "status";
  // Goes up with whatever makes a file that is still being read one that nobody wants.
  let reading = 0;
  const stopReading = () => {
    reading += 1;
    putText(said, "");
  };
  let key;
  addValueField(pasted, "Private key", 4, (now) => {
    key = now;
    stopReading();
  });
  const hint = added(pasted, "p", `It begins with ${KEY_BEGINS}. Better choose the file than paste it: this page cannot empty your clipboard.`, "hint");
  key.ariaDescription = hint.textContent;
  addedButton(pasted, "Choose a file", "", () => chooser.click());
  pasted.append(chooser, said);
  chooser.addEventListener("change", async () => {
    const [file] = chooser.files;
    // Or the same one could not be chosen again. What it was called is of no use here.
    chooser.value = "";
    if (!file) return;
    stopReading();
    const mine = reading;
    const isWanted = () => mine === reading && pasted.isConnected;
    if (file.size > LONGEST_KEY) return putText(said, "This file is too long for a key. Nothing was read.");
    try {
      const text = await file.text();
      if (!isWanted()) return;
      key.value = text;
      key.dispatchEvent(new Event("input", { bubbles: true }));
      said.textContent = "The file was read. It is sent when you save.";
    } catch {
      if (isWanted()) putText(said, "This file could not be read.");
    }
  });
  key.closest("label").addEventListener("input", stopReading);
  let passphrase;
  addHiddenField(pasted, "Passphrase, if it has one", (now) => (passphrase = now));
  passphrase.required = false;
  const isOnce = added(pasted, "p", "It is used once, now, and not kept.", "hint");
  passphrase.ariaDescription = isOnce.textContent;
  added(pasted, "p", "You cannot see this key here again, and neither can an administrator. It is kept without its passphrase, encrypted by this service.", "seen");
  const note = added(ofKey, "p", "", "why");
  note.role = "status";

  const empty = () => {
    for (const field of [key, passphrase]) emptySecret(field);
  };
  const show = () => {
    pasted.hidden = how !== "have";
    key.required = how === "have";
    if (how !== "have") empty();
    putText(note, secret && how !== "keep" ? "The present key still works at the other side until you remove its public half there. The new one has to be added there." : "");
  };
  show();
  const linesOf = (field) => field.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const servers = () => ({ hosts: linesOf(hosts), host_keys: linesOf(hostKeys) });
  const asSaved = secret && JSON.stringify({ hosts: secret.meta.hosts, host_keys: secret.meta.host_keys });
  const value = () => {
    const ssh_key = {};
    // Together: a host key has to be of one of the hosts.
    const now = servers();
    if (JSON.stringify(now) !== asSaved) Object.assign(ssh_key, { hosts: now.hosts, host_keys: now.host_keys.join("\n") });
    if (how === "make") ssh_key.make = true;
    if (how === "have") ssh_key.private_key = key.value;
    if (how === "have" && passphrase.value !== "") ssh_key.passphrase = passphrase.value;
    const isAny = Object.keys(ssh_key).length > 0;
    return isAny ? { name: name.value, ssh_key } : { name: name.value };
  };
  return {
    value,
    entered: () => [how, name.value, hosts.value, hostKeys.value, key.value !== "", passphrase.value !== ""],
    hasNewKey: () => how !== "keep",
    forget: () => {
      const hadOne = key.value !== "" || passphrase.value !== "";
      empty();
      if (hadOne) said.textContent = "The key and its passphrase were taken out of this page when they were sent. To try again, choose the file or paste it once more.";
    },
  };
}

// What to do with a key that was just made or saved. `old` is what it takes the place of.
function showNewKey(place, { name, meta, scope, on_all_systems, required }, old, onDone) {
  place.replaceChildren();
  element("title").textContent = name;
  setTitle(name);
  const part = addPart(added(place, "div", "", "parts"), "Now let it in at the other side", [
    "The other server lets in whoever has the private half of this key.",
    WHO_CAN_READ,
  ]);
  const said = added(part, "p", old ? "The key was replaced." : meta.made_here ? "The key was made." : "The key was saved.", "done");
  said.role = "status";
  added(part, "p", keyInWords(meta), "seen");
  addPublicKey(part, name, meta, "copy");
  added(part, "p", "Add this public key at the other side: on GitHub under Settings, SSH and GPG keys; on a server as a line in ~/.ssh/authorized_keys.");
  if (old) {
    added(part, "p", `The old key still works there until you remove it: ${old.meta.fingerprint}.`, "why");
  }
  const isGiven = scope === "user" ? on_all_systems : required;
  const from = "Terminals that you open from now on have it.";
  if (old || isGiven) added(part, "p", old && !isGiven ? "Systems that have chosen it get the new one with the next terminal that is opened there." : from);
  else added(part, "p", scope === "user" ? "Then choose it in the settings of a system. Terminals that you open there afterwards have it." : "Whoever wants it chooses it in the settings of their system.");
  const host = meta.hosts.find((one) => !one.startsWith("*."));
  if (host) {
    const isGit = /^(github\.com|gitlab\.com|bitbucket\.org)$/.test(host);
    const line = added(part, "p", "Try it in a terminal there: ");
    added(line, "code", isGit ? `ssh -T git@${host}` : `ssh USER@${host}`);
  }
  addedButton(part, "Done", "primary", onDone);
  element("title").focus();
}

// Several at once

const LEFT_OUT = "What follows # is left out as a comment.";
const END_OF_KEY =
  "What follows the = looks like the end of a longer value. If it is all of the value, put it in quotation marks. If not, put them around the whole value, from its first line on.";

// What a text with lines such as NAME=value says, as in a .env file. `found` are the
// variables with the line that each is on, and `left` says of every other line why it is
// none, without quoting any of it, also not what is before a "=": it may be a part of a
// value.
function readVariables(text) {
  const lines = text.split(/\r\n|\n|\r/);
  const left = [];
  const found = new Map();
  let comments = 0;
  const leave = (from, why, to = from) => left.push({ from, to, why });
  for (let at = 0; at < lines.length; at += 1) {
    const from = at + 1;
    const line = lines[at].trimStart();
    if (line === "") continue;
    if (line.startsWith("#")) {
      comments += 1;
      continue;
    }
    // A key without quotation marks, as a whole: its last line can look like a name.
    if (/^([^=]*=\s*)?-----BEGIN /.test(line) && !line.includes("-----END ")) {
      const end = lines.findIndex((one, index) => index > at && one.includes("-----END "));
      if (end > at) at = end;
      leave(from, "This value has several lines, which needs quotation marks around it.", at + 1);
      continue;
    }
    const [, name, rest] = /^(?:export\s+)?([^\s=]+)\s*=([^]*)$/.exec(line) ?? [];
    let value = rest?.trim() ?? "";
    const remarks = [];
    const quote = /^["']/.exec(value)?.[0];
    if (quote) {
      const quoted = readQuoted(lines, at, rest.trimStart().slice(1), quote);
      if (!quoted) {
        leave(from, "Its quotation mark is never closed, so nothing from here on was read.", lines.length);
        break;
      }
      at = quoted.to;
      if (!/^(\s+#.*|\s*)$/.test(quoted.after)) {
        leave(from, "Something follows its closing quotation mark.", at + 1);
        continue;
      }
      ({ value } = quoted);
      if (quoted.after.trim() !== "") remarks.push(LEFT_OUT);
      if (/[nrt]/.test(quoted.escaped)) {
        remarks.push("\\n, \\r or \\t in it became a line break or a tab. In single quotation marks they stay as they are.");
      }
      if (/[^nrt]/.test(quoted.escaped)) {
        remarks.push('Backslashes in it were taken away before ", $ or another one. In single quotation marks they stay.');
      }
      if (at + 1 > from) remarks.push(`It has several lines, up to line ${at + 1}.`);
    } else {
      const comment = value === "" ? -1 : rest.search(/\s#/);
      if (comment >= 0) {
        value = rest.slice(0, comment).trim();
        remarks.push(LEFT_OUT);
      }
    }
    if (quote !== "'" && /\$\{?[A-Za-z_]/.test(value)) remarks.push("What begins with $ is not filled in: it stays as it is written.");
    // As in keys that are written on several lines: its name would be a part of one.
    const isEndOfKey = !quote && /^([\p{P}\p{S}\s]+|-----END .*)$/u.test(value);
    const why = isEndOfKey ? END_OF_KEY : whyNoVariable(line, name, value);
    if (why) {
      leave(from, why, at + 1);
      continue;
    }
    // As the service compares them: a terminal gets only one.
    const key = name.toUpperCase();
    const before = found.get(key);
    if (before) leave(before.from, `${before.name} is set again on line ${from}, which counts.`, before.to);
    found.delete(key);
    found.set(key, { from, to: at + 1, name, value, remarks });
  }
  left.sort((one, other) => one.from - other.from);
  return { found: [...found.values()], left, comments };
}

// From after the quotation mark on line `at` to the next: the value, the line that it
// ends on, what follows it there, and which letters had a backslash that counts.
function readQuoted(lines, at, begun, quote) {
  const read = [];
  let all = "";
  let line = begun;
  for (let to = at; ; line = lines[to]) {
    for (let index = 0; index < line.length; index += 1) {
      const letter = line[index];
      if (letter === quote) return { value: read.join(""), to, after: line.slice(index + 1), escaped: all };
      const escaped = quote === '"' && letter === "\\" && { n: "\n", r: "\r", t: "\t", '"': '"', "\\": "\\", $: "$" }[line[index + 1]];
      if (escaped) {
        index += 1;
        all += line[index];
      }
      read.push(escaped || letter);
    }
    to += 1;
    if (to >= lines.length) return null;
    read.push("\n");
  }
}

// As `variable_rule` in the service says it.
const isListed = (name, { names, beginnings, endings = [] }) =>
  names.includes(name) || beginnings.some((one) => name.startsWith(one)) || endings.some((one) => name.endsWith(one));
const isReserved = (name) => isListed(name.toUpperCase(), VARIABLE_RULES.nobody);

// Whether a team's manager may not set it, who is no admin.
function isOnlyForAdmins(name) {
  const upper = name.toUpperCase();
  const isCredential = VARIABLE_RULES.endings.some((one) => upper.endsWith(one) && upper.length > one.length);
  return !isCredential || isListed(upper, VARIABLE_RULES.admins);
}

function whyNoVariable(line, name, value) {
  if (!line.includes("=")) return "It has no =, as in NAME=value.";
  if (!name || !new RegExp(`^${A_VARIABLE}$`).test(name)) {
    return "What is before the = cannot be the name of a variable: only letters, digits and underscores, and no digit first.";
  }
  // Then the name may be the end of a value.
  if (value === "") return "There is nothing after the =, and an empty value cannot be saved.";
  if (isReserved(name)) return `Nobody can set ${name}: the service needs it.`;
  if (value.includes("\0")) return `The value of ${name} has a character that cannot be saved.`;
  return "";
}

const linesInWords = ({ from, to }) => (from === to ? `Line ${from}` : `Lines ${from} to ${to}`);

function addLeftOut(place, left) {
  const list = added(place, "ul", "", "left-out");
  for (const one of left) added(list, "li", `${linesInWords(one)}: ${one.why}`);
}

function addPastePage(place, found, { key, isForAdmins }, mine, changeFor, onSaved) {
  place.replaceChildren();
  const where = placesOfVariables(found, isForAdmins).find((one) => one.key === key);
  if (!where) return addNoPlace(place, "You cannot add anything there.");
  const there = new Set(
    found.secrets
      .filter((secret) => isOfPlace(where, secret))
      .flatMap(({ name, meta }) => [name.toUpperCase(), meta.variable?.toUpperCase()]),
  );
  const form = added(place, "form", "", "parts");
  const part = addPart(form, `Variables ${where.whom}`, [
    "One on each line, as NAME=value, as in a .env file. Quotation marks around a value, export before a name and lines that begin with # are understood.",
    "Nothing is saved before you have seen below what was understood.",
    where.isRestricted && refusedToManagers(),
    WHO_CAN_READ,
  ].filter(Boolean));
  part.classList.add("variable");
  let field;
  addValueField(part, "Lines", 10, (now) => (field = now));
  field.required = true;
  const visible = addChoice(
    part,
    "checkbox",
    "Their values can be seen here",
    `This holds for all of them. ${where.isShared ? VISIBLE_TO.shared : VISIBLE_TO.own}`,
  );
  const forAll = addForAll(part, null, where, found.isAdmin);

  const result = added(form, "section", "", "part");
  const summary = added(added(result, "div", ""), "h2", "What was understood");
  const words = added(result, "div", "", "fields");
  const said = added(words, "p", "");
  said.role = "status";
  const rows = added(words, "div", "", "fields");
  const end = added(form, "div", "", "end");
  const problem = addProblem(end);
  const actions = added(end, "div", "", "actions");
  const submit = added(actions, "button", "Add", "primary");
  added(actions, "a", "Cancel", "button").href = "#variables";
  result.ariaLabelledByElements = [summary];

  let read = null;
  const show = () => {
    maskWhatIsIn(field, !visible.checked);
    const most = visible.checked ? LONGEST_VISIBLE : LONGEST_VALUE;
    read = readVariables(field.value);
    const isGood = (one) => {
      const why = there.has(one.name.toUpperCase())
        ? `There is a ${one.name} already. Change that one in the list.`
        : inBytes(one.value) > most
          ? `The value of ${one.name} is longer than ${most / 1024} KiB${visible.checked ? ", the most for one that can be seen" : ""}.`
          : where.isRestricted && isOnlyForAdmins(one.name)
            ? `Only an administrator can set ${one.name} for others.`
            : "";
      if (why) read.left.push({ ...one, why });
      return !why;
    };
    read.found = read.found.filter(isGood);
    read.left.sort((one, other) => one.from - other.from);
    const { found: good, left, comments } = read;
    const tooMany = good.length > MOST_AT_ONCE && `At most ${MOST_AT_ONCE} can be added at once: take some of the lines out.`;
    const tooLong = inBytes(JSON.stringify(bodyOf())) > LONGEST_REQUEST && "Together they are too long: add them in several parts.";
    const isAny = field.value.trim() !== "";
    putText(
      said,
      !isAny
        ? "Nothing yet."
        : [
            `${countOfVariables(good.length)} understood.`,
            left.length > 0 && `${left.length === 1 ? "One entry is" : `${left.length} entries are`} left out, for the reasons below.`,
            comments > 0 && `${comments} ${comments === 1 ? "line is a comment" : "lines are comments"}.`,
            tooMany || tooLong,
          ]
            .filter(Boolean)
            .join(" "),
    );
    said.className = tooMany || tooLong ? "problem" : "";
    rows.replaceChildren();
    if (left.length > 0) {
      const box = added(rows, "div", "", "attention");
      added(box, "h3", "Not added");
      addLeftOut(box, left);
    }
    const list = added(rows, "ul", "", "rows");
    for (const { name, value, remarks } of good) {
      const row = added(added(list, "li", "", "row"), "div", "");
      added(row, "span", name, "title");
      if (visible.checked) added(row, "pre", value, "value");
      else added(row, "p", `Hidden, ${value.length} ${value.length === 1 ? "character" : "characters"}.`, "seen");
      if (remarks.length > 0) added(row, "p", remarks.join(" "), "why");
    }
    submit.disabled = good.length === 0 || Boolean(tooMany || tooLong);
    submit.textContent = good.length === 0 ? "Add" : `Add ${countOfVariables(good.length)}`;
  };
  const bodyOf = () => ({
    ...where.more,
    visible: visible.checked,
    ...forAll(),
    variables: read.found.map(({ name, value }) => ({ variable: name, value })),
  });
  for (const input of [field.closest("label"), visible]) input.addEventListener("input", show);
  // A browser may keep the page as it is when it is left. The field is emptied then, and
  // nothing may be kept of it here either.
  for (const kind of ["pagehide", "signedout"]) {
    const forget = () => (form.isConnected ? show() : window.removeEventListener(kind, forget));
    window.addEventListener(kind, forget);
  }
  show();
  watch(form, () => [visible.checked ? field.value : field.value !== "", visible.checked, forAll()]);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const count = read.found.length;
    const { left } = read;
    const send = () => changeFor("POST", "/api/secrets/several", bodyOf());
    const isSaved = await once(submit, "Adding", problem, "None of them was added", send);
    if (!isSaved) return;
    emptySecret(field);
    read = null;
    // Said where the page goes on, or a line would be lost without a word.
    lastPasted = { count, left };
    if (listing === mine) onSaved();
  });
  return submit;
}

// The parts of the pages

const isPartWithVariables = (part) => /^(variables$|variable=|new-variable=|paste-variables=)/.test(part);

function whichVariable(part) {
  const [what, which] = part.split("=");
  return { what, id: what === "variable" ? which : null, key: which };
}

// On the page of systems.
async function showMyVariables(part) {
  const { what, id, key } = whichVariable(part);
  const mine = begin("Variables and secrets");
  const place = element("systems");
  say("Loading.", "busy");
  try {
    const found = await loadVariables();
    if (listing !== mine || !found) return;
    say("");
    const onSaved = () => go("#variables", true);
    if (what === "paste-variables") addPastePage(place, found, { key }, mine, change, onSaved);
    else if (what !== "variables") addVariablePage(place, found, { id, key }, mine, loadVariables, change, onSaved);
    else {
      const show = addVariables(place, false, ask, change);
      show(found);
      // Only after something that somebody does here: it counts as use of the session.
      follow(mine, () => loadVariables(), show, () => false);
      following.isStill = true;
    }
  } catch (error) {
    if (listing === mine) say(`This cannot be shown: ${error.message}.`, "stop");
  }
}

// On the page for admins.
function showSharedVariables(part) {
  const { what, id, key } = whichVariable(part);
  const load = async () => {
    const found = await loadVariables(askAdmin);
    // The service gives everybody those that they can use.
    if (found && !found.isAdmin) throw failure(NO_ADMIN, 403, false, true);
    return found;
  };
  const draw = (place, found, mine) => {
    if (what === "variables") return addVariables(place, true, askAdmin, changeAsAdmin);
    const onSaved = () => go("#variables", true);
    const where = added(place, "div", "");
    if (what === "paste-variables") addPastePage(where, found, { key, isForAdmins: true }, mine, changeAsAdmin, onSaved);
    else addVariablePage(where, found, { id, key, isForAdmins: true }, mine, load, changeAsAdmin, onSaved);
    return () => {};
  };
  return showView("Variables and secrets", "#variables", load, draw);
}
