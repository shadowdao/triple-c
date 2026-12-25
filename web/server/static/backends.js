"use strict";

// Backends: where Claude Code gets its answers from, if not from Claude. Their
// lists and forms, for the pages of systems and for admins, and the choice of
// one for a system or a terminal. As in the other scripts, all that comes from
// the service is put into the page as text only.

const KINDS_OF_BACKENDS = new Map([
  ["ollama_cloud", ["Ollama Cloud", "Models that Ollama runs on the internet. It needs a key of an account there."]],
  ["ollama", ["Ollama", "A server that you or somebody you trust runs."]],
  [
    "compatible",
    [
      "LiteLLM or a similar server",
      "Any server that speaks the Anthropic API. One that speaks only OpenAI's does not work.",
    ],
  ],
]);
// Said where they apply.
const SHARED_KEY =
  "Everybody who can use this can read its key on their systems. A LiteLLM key with a budget is safer to share.";
const UNENCRYPTED = "The key and all prompts travel unencrypted to this address.";
const LOOKS_PRIVATE = "This address looks private. Systems reach it only if an admin allows it for the platform.";
const IS_GONE =
  "It was removed, or you cannot use it at the moment. Claude Code does not open with it: choose another. If you last signed in more than 7 days ago, signing in again may help.";
// In a shell or a set-up that went without its backend.
const ANY_LOGIN = "it uses whatever login is on the system";
// What the service takes.
const MOST_IN_A_NAME = 100;
const MOST_IN_A_MODEL = 200;

function backendInWords({ kind, address, model, small_model }) {
  const [title] = KINDS_OF_BACKENDS.get(kind) ?? [kind];
  const where = kind === "ollama_cloud" ? "" : ` at ${address}`;
  return `${title}${where}, model ${model}${small_model ? `, smaller model ${small_model}` : ""}.`;
}

const warningsOf = ({ is_plain, is_private }) =>
  [is_plain && UNENCRYPTED, is_private && LOOKS_PRIVATE].filter(Boolean).join(" ");

// What can be seen of a backend.
const seenOf = ({ kind, name, address, model, small_model, has_key }) =>
  JSON.stringify([kind, name, address, model, small_model, has_key]);

function putText(place, text) {
  // Or it would be read out again.
  if (place.textContent !== text) place.textContent = text;
}

// Lists

// The backends that the user can use or manage, and for whom they may add some.
// `askFor` asks the service.
async function loadBackends(askFor = ask) {
  const found = await Promise.all(["/api/backends", "/api/teams", "/api/me"].map((path) => askFor(path)));
  if (found.includes(null)) return null;
  const [backends, teams, { is_admin }] = found;
  return { backends, teams: teams.filter(({ can_manage }) => can_manage), isAdmin: is_admin };
}

// For whom there can be backends on this page: the one for admins has all that
// are shared, and the other one the user's own and those of teams.
function placesOf({ teams, isAdmin }, isForAdmins) {
  const ofTeams = teams.map(({ id, name }) => ({
    key: id,
    title: `For the team ${name}`,
    whom: `for the team ${name}`,
    about: "For its members.",
    none: "The team has none.",
    more: { scope: "team", team_id: id },
    isShared: true,
    isCloudOnly: !isAdmin,
  }));
  const own = {
    key: "own",
    title: "Your own",
    whom: "of your own",
    about: "Only you can use them, on your systems.",
    none: "You have none of your own.",
    more: { scope: "user" },
  };
  const everybody = {
    key: "everybody",
    title: "For everybody",
    whom: "for everybody",
    about: "For all who may sign in.",
    none: "There are none for everybody.",
    more: { scope: "global" },
    isShared: true,
  };
  if (isForAdmins) return [everybody, ...ofTeams];
  // Admins have those of all teams on their own page.
  return isAdmin ? [own] : [own, ...ofTeams];
}

const isIn = ({ more }, { scope, team_id }) => more.scope === scope && (more.team_id ?? null) === team_id;

// Draws the lists, and returns what shows them as they are later.
function addBackends(place, isForAdmins, askFor, changeFor) {
  added(
    place,
    "p",
    "A backend is where Claude Code on a system gets its answers from, instead of from Claude. It is chosen for each system, or for one terminal.",
    "gone",
  );
  return addArea(place, (area, found) => {
    for (const where of placesOf(found, isForAdmins)) {
      const part = addPart(area, where.title, where.about);
      const backends = found.backends.filter((backend) => isIn(where, backend));
      if (backends.length === 0) added(part, "p", where.none, "none");
      const rows = added(part, "ul", "", "rows");
      for (const backend of backends) addBackendRow(rows, backend, where, askFor, changeFor);
      const link = added(part, "a", "Add a backend", "button");
      link.href = `#new-backend=${where.key}`;
      link.ariaLabel = `Add a backend ${where.whom}`;
      link.dataset.key = `add:${where.key}`;
    }
    if (!isForAdmins && found.isAdmin) {
      const hint = added(area, "p", "Those for everybody and for teams are on ", "hint");
      added(hint, "a", "the page for administrators").href = "/admin#backends";
      hint.append(".");
    }
  });
}

function addBackendRow(rows, backend, where, askFor, changeFor) {
  const { id, name, has_key, can_use, can_manage } = backend;
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", name, "title");
  added(words, "p", `${backendInWords(backend)} ${has_key ? "With a key." : "Without a key."}`, "seen");
  const warnings = warningsOf(backend);
  if (warnings) added(words, "p", warnings, "why");
  if (!can_use) added(words, "p", "You cannot use it yourself at the moment.", "seen");
  if (!can_manage) {
    added(words, "p", "Only an administrator can change it.", "seen");
    return;
  }
  const actions = added(row, "div", "", "actions");
  const link = added(actions, "a", "Change", "button");
  link.href = `#backend=${encodeURIComponent(id)}`;
  link.ariaLabel = `Change ${name}`;
  link.dataset.key = `change:${id}`;
  const remove = addKeyed(actions, "Remove", "", `remove:${id}`, () =>
    removeBackend(backend, where, askFor, changeFor),
  );
  remove.ariaLabel = `Remove ${name}`;
}

const MEANWHILE = "it was changed meanwhile, in another window, by an earlier try or by somebody else";
// Said after what it is now, if that is no other than it was.
const PERHAPS_THE_KEY = "What is seen of it is the same, so it may be the key";

// Asks before a backend is removed. `seen` is how it was shown. If it is another
// one now, the service does not remove it: that is said first, and only then is
// it removed.
function removeBackend(seen, { isShared }, askFor, changeFor) {
  const { id, name } = seen;
  confirmFirst({
    title: `Remove ${name}?`,
    texts: [
      "Systems that have it do not open Claude Code until somebody chooses another. Nothing takes its place by itself.",
      "Terminals that are open keep it, and its key, until they are ended.",
      isShared && "Whoever used it may have kept its key. If it must not be used any more, withdraw it where it comes from.",
    ].filter(Boolean),
    action: "Remove it",
    doing: "Removing",
    run: async () => {
      const { version } = seen;
      try {
        return await changeFor("DELETE", `/api/backends/${encodeURIComponent(id)}`, { version });
      } catch (error) {
        if (isGone(error)) return true;
        if (error.status !== 409) throw error;
        const all = await askFor("/api/backends").catch(() => null);
        const now = all?.find((one) => one.id === id);
        if (!now || now.version === version) throw error;
        // The list behind the question is to say the same.
        await lookAgain();
        const isSame = seenOf(now) === seenOf(seen);
        seen = now;
        const words = `${MEANWHILE}. It is now "${now.name}": ${backendInWords(now)} ${isSame ? PERHAPS_THE_KEY : ""}`;
        throw Object.assign(new Error(words.trim().replace(/\.$/, "")), { isOther: true });
      }
    },
  });
}

// The form

// Shows the form for the backend with this ID, or for a new one for `key`, in
// `place`. `load` gives what `loadBackends` does, and `onSaved` goes on.
function addBackendPage(place, found, { id = null, key = null, isForAdmins }, mine, load, changeFor, onSaved) {
  place.replaceChildren();
  const backend = found.backends.find((one) => one.id === id && one.can_manage);
  const where = placesOf(found, isForAdmins).find((one) => (id ? backend && isIn(one, backend) : one.key === key));
  if (!where) {
    added(place, "p", id ? "This backend is gone, or you cannot change it." : "You cannot add a backend there.", "gone");
    added(place, "a", "Show the backends", "button primary").href = "#backends";
    return null;
  }
  const title = backend ? backend.name : "New backend";
  element("title").textContent = title;
  setTitle(title);
  const form = added(place, "form", "", "parts");
  const part = addPart(form, `Backend ${where.whom}`, [
    where.about,
    "Systems talk to it themselves. This service never does, so it cannot say whether what is entered here is right.",
    backend && "A change reaches only terminals that are opened after it.",
  ].filter(Boolean));
  part.classList.add("backend");
  const fields = addBackendFields(part, backend, where);

  const problem = addProblem(part);
  const actions = added(part, "div", "", "actions");
  const submit = added(actions, "button", backend ? "Save backend" : "Add backend", "primary");
  added(actions, "a", "Cancel", "button").href = "#backends";
  watch(form, fields.entered);
  const save = async () => {
    const wanted = fields.value();
    if (!backend) return changeFor("POST", "/api/backends", { ...where.more, ...wanted });
    const { version } = backend;
    try {
      return await changeFor("PUT", `/api/backends/${encodeURIComponent(id)}`, { ...wanted, version });
    } catch (error) {
      if (error.status !== 409 && !isGone(error)) throw error;
      // There are other reasons for these answers.
      const all = await load().catch(() => null);
      const now = all?.backends.find((one) => one.id === id);
      if (!all || now?.version === version) throw error;
      const changed = now && seenOf(now) === seenOf(backend) ? `${MEANWHILE}. ${PERHAPS_THE_KEY}` : MEANWHILE;
      throw Object.assign(new Error(now ? changed : "it was removed meanwhile"), { isOther: true });
    }
  };
  const loadOther = async () => {
    try {
      const now = await load();
      if (listing !== mine || !now) return;
      const again = addBackendPage(place, now, { id, key, isForAdmins }, mine, load, changeFor, onSaved);
      (again ?? element("title")).focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const isSaved = await once(submit, "Saving", problem, "The backend was not saved", save, (error) => {
      if (error.isOther) {
        problem.textContent = `Nothing was saved: ${error.message}. What you have entered is still here. `;
        addedButton(problem, "Load what is saved", "", loadOther);
      } else {
        // As the field is called here.
        problem.textContent = problem.textContent.replace("small_model", '"Smaller model"');
      }
    });
    if (isSaved && listing === mine) onSaved();
  });
  return submit;
}

function addBackendFields(part, backend, { isShared, isCloudOnly }) {
  let kind = backend?.kind ?? "ollama_cloud";
  if (isCloudOnly) {
    added(part, "p", "On Ollama Cloud. Only an administrator can add other kinds for a team.");
  } else {
    const choices = added(part, "fieldset", "", "choices");
    added(choices, "legend", "Type", "title");
    for (const [value, [title, about]] of KINDS_OF_BACKENDS) {
      const input = addChoice(choices, "radio", title, about);
      input.name = "kind";
      input.checked = value === kind;
      input.addEventListener("change", () => {
        kind = value;
        show();
      });
    }
  }
  const addText = (place, title, value, hint, more) => {
    const input = addField(place, title, "input", hint);
    Object.assign(input, { autocomplete: "off", spellcheck: false, required: true, value: value ?? "" }, more);
    return input;
  };
  const name = addText(part, "Name", backend?.name, "", { maxLength: MOST_IN_A_NAME });
  const where = added(part, "div", "", "fields");
  const isCloudNow = backend?.kind === "ollama_cloud";
  const address = addText(
    where,
    "Address",
    isCloudNow ? "" : backend?.address,
    "With http or https at its beginning, and without /v1 at its end, which Claude Code adds. The system has to reach it: localhost is the system itself.",
    { inputMode: "url" },
  );
  const warnings = added(where, "p", "", "why");
  warnings.role = "status";
  const model = addText(
    part,
    "Model",
    backend?.model,
    "As the server calls it. Claude Code may take a model that it does not know for one with room for 1 million tokens, so one with less can fail in long conversations.",
    { maxLength: MOST_IN_A_MODEL },
  );
  const small = addText(
    part,
    "Smaller model (optional)",
    backend?.small_model,
    "For titles and other small tasks. Without one, the model above does them too.",
    { maxLength: MOST_IN_A_MODEL, required: false },
  );
  const key = addText(part, "Key", "", "", { required: false });
  hideWhatIsIn(key);
  const hint = added(part, "p", "", "hint");
  const again = added(part, "p", "", "why");
  again.role = "status";
  const without = addChoice(part, "checkbox", "Without a key", "The one that is saved is removed.");
  if (isShared) added(part, "p", SHARED_KEY, "why");

  // As the service would keep it, but for what it alone knows.
  const plainAddress = () => address.value.trim().replace(/\/+$/, "");
  const show = () => {
    const isCloud = kind === "ollama_cloud";
    const isOtherKind = backend && kind !== backend.kind;
    const isOtherAddress = backend && (isCloud ? !isCloudNow : plainAddress() !== backend.address);
    const hadKey = Boolean(backend?.has_key);
    const isMoved = isOtherKind || isOtherAddress;
    where.hidden = isCloud;
    address.disabled = isCloud;
    const isPlain = !isCloud && /^http:/i.test(address.value.trim());
    const isPrivate = !isCloud && backend && !isOtherAddress && backend.is_private;
    putText(warnings, warningsOf({ is_plain: isPlain, is_private: isPrivate }));

    without.closest("label").hidden = !hadKey || isCloud;
    if (isCloud) without.checked = false;
    key.disabled = without.checked;
    if (without.checked) key.value = "";
    const isNeeded = hadKey && isMoved && !without.checked;
    key.required = isNeeded || (isCloud && !hadKey);
    const what = isOtherAddress ? "address" : "type";
    putText(again, isNeeded ? `Enter the key again, because the ${what} is another one.` : "");
    const isKept = hadKey && !isMoved;
    const text = isKept
      ? "One is saved, which nobody can read here. Leave this empty to keep it."
      : isCloud
        ? "Of an account of Ollama Cloud."
        : "Leave this empty if the server needs none.";
    putText(hint, without.checked || isNeeded ? "" : text);
    key.ariaDescription = `${again.textContent} ${hint.textContent}`.trim();
  };
  for (const input of [address, without]) input.addEventListener("input", show);
  show();

  const value = () => {
    const wanted = { kind, name: name.value, model: model.value.trim(), small_model: small.value.trim() || null };
    if (kind !== "ollama_cloud") wanted.address = address.value.trim();
    // Without a word about it, the one that is saved stays.
    if (key.value !== "") wanted.key = key.value.trim();
    else if (without.checked) wanted.key = null;
    return wanted;
  };
  // Of a key no more than that there is one.
  const entered = () => [kind, name.value, address.value, model.value, small.value, key.value !== "", without.checked];
  return { value, entered };
}

// The choice

// Those that the user can use, as they were seen last.
let usableBackends = [];

// Asks for them. This counts as use of the session, so only after something
// that somebody has done.
async function readBackends() {
  const all = await ask("/api/backends");
  if (all) usableBackends = all.filter(({ can_use }) => can_use);
  return all && usableBackends;
}

// The choice between Claude and `usableBackends`. Whoever has it hides it as long
// as there is nothing to choose: see `isOffered`.
function addBackendChoice(place) {
  const cell = added(place, "div", "", "fields backend");
  const select = addField(cell, "Backend", "select");
  const words = added(cell, "p", "", "seen");
  const warning = added(cell, "p", "", "why");
  warning.role = "status";
  const chosen = () => usableBackends.find(({ id }) => id === select.value);
  const describe = () => {
    const backend = chosen();
    const isGone = !backend && select.value !== CLAUDE;
    putText(words, backend ? backendInWords(backend) : "");
    putText(warning, isGone ? IS_GONE : backend ? warningsOf(backend) : "");
  };
  select.addEventListener("input", describe);
  // The ID of what is chosen, or null for Claude.
  const value = () => (select.value === CLAUDE || select.value === "" ? null : select.value);
  // Offers what there is now. `id` is what is chosen, also if it is gone.
  const show = (id = value()) => {
    select.replaceChildren();
    const offer = (text, id) => (added(select, "option", text).value = id);
    offer("Claude", CLAUDE);
    for (const { id, name, scope } of usableBackends) offer(`${name}, ${SCOPES.get(scope) ?? scope}`, id);
    if (id && !usableBackends.some((backend) => backend.id === id)) offer("One that is gone", id);
    select.value = id ?? CLAUDE;
    describe();
  };
  show(null);
  return { cell, select, show, value, name: () => chosen()?.name ?? null, isOffered: () => select.options.length > 1 };
}

const CLAUDE = "claude";

// After a 404: whether it is the chosen backend that the service does not find.
async function sayBackendIsGone(problem, choice) {
  const id = choice.value();
  const name = choice.name();
  if (!id || !(await readBackends().catch(() => null)) || usableBackends.some((one) => one.id === id)) return false;
  choice.show();
  const which = name === null ? "that backend" : `the backend "${name}"`;
  problem.textContent = `This was not done: you cannot use ${which} any more. Choose another, and try again.`;
  return true;
}

// What the terminals of a system use, in its settings. `onSaved` is called once
// another one is saved. `first` is what there is already: the system, and the backends
// or an error.
function addBackendSettings(place, path, mine, first, onSaved) {
  const part = addPart(place, "Backend", [
    "Where Claude Code in its terminals gets its answers from.",
    "Another one can be taken for one terminal, when it is opened.",
  ]);
  // Without any there is nothing to choose.
  const section = part.parentElement;
  section.hidden = true;
  const load = async () => {
    try {
      const [now, backends] = first ?? (await Promise.all([ask(path), readBackends()]));
      first = null;
      if (backends instanceof Error) throw backends;
      if (listing !== mine || !now) return null;
      return draw(now.backend?.id ?? null);
    } catch (error) {
      if (listing !== mine) return null;
      section.hidden = false;
      part.replaceChildren();
      added(part, "p", `The backends cannot be shown: ${error.message}.`, "problem");
      return null;
    }
  };
  const draw = (was) => {
    part.replaceChildren();
    const choice = addBackendChoice(part);
    choice.show(was);
    section.hidden = !choice.isOffered();
    const compareWith = watch(choice.cell, choice.value);
    const problem = addProblem(part);
    const done = added(part, "p", "", "done");
    done.role = "status";
    const put = async () => {
      const now = await ask(path);
      if (!now) return null;
      if ((now.backend?.id ?? null) !== was) throw Object.assign(new Error(MEANWHILE), { isOther: true });
      return change("PUT", `${path}/backend`, { backend_id: choice.value() });
    };
    const save = addedButton(part, "Save backend", "", async () => {
      if (isTooSoon(save)) return;
      done.textContent = "";
      const wanted = choice.value();
      const isSaved = await once(save, "Saving", problem, "The backend was not saved", put, (error) => {
        if (error.status === 404) return sayBackendIsGone(problem, choice);
        if (!error.isOther) return;
        problem.textContent =
          "This was changed meanwhile, in another window or by an earlier try, so nothing was saved now. What you have entered is still here. ";
        addedButton(problem, "Load what is saved", "", async () => (await load())?.focus());
      });
      if (!isSaved || listing !== mine) return;
      was = wanted;
      compareWith(wanted);
      choice.show();
      done.textContent = "Saved. Terminals that are open keep the one they have.";
      onSaved();
    });
    return save;
  };
  load();
}
