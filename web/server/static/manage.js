"use strict";

// Creating a system, and the settings of one. As in the other scripts, all that
// comes from the service is put into the page as text only.

const KINDS_OF_SECRETS = new Map([
  ["anthropic_api_key", "API key for Claude"],
  ["bedrock", "AWS credential for Claude on Bedrock"],
  ["git", "Git access"],
  ["env", "Variable"],
]);
const SCOPES = new Map([
  ["user", "yours"],
  ["team", "from your team"],
  ["global", "for everybody"],
]);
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

function sentence(text) {
  const whole = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(whole) ? whole : `${whole}.`;
}

function moment(time) {
  return new Date(time).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

// Does something that must be sent once only. The button keeps the focus, which
// one that is disabled would lose. Says whether it went well.
async function once(button, doing, problem, failed, run) {
  if (button.ariaDisabled === "true") return false;
  const text = button.textContent;
  button.ariaDisabled = "true";
  button.textContent = doing;
  problem.textContent = "";
  try {
    return (await run()) !== null;
  } catch (error) {
    problem.textContent = `${failed}: ${error.message}.`;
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
// first. What goes wrong is said there, where it can be tried again.
function confirmFirst({ title, texts, action, doing, isDanger = false, name = null, run }) {
  const asker = document.activeElement;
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
  const cancel = addedButton(actions, "Cancel", "", () => dialog.close());
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (input && input.value !== name) {
      problem.textContent = "That is not its name.";
      input.focus();
      return;
    }
    const isDone = await once(submit, doing, problem, "This was not done", () => run(input?.value));
    if (isDone) dialog.close();
  });
  dialog.addEventListener("close", () => {
    dialog.remove();
    // The button that asked may be gone by now, and the focus with it.
    if (document.activeElement !== document.body) return;
    const beside = asker.isConnected && asker.parentElement.querySelector(":scope > :is(a, button):not([hidden])");
    (beside || element("title")).focus();
  });
  dialog.showModal();
  (input ?? cancel).focus();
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

// Secrets

function describeSecret({ kind, scope, meta, variable }) {
  const of = { env: variable ?? meta?.variable, git: meta?.host }[kind];
  const what = KINDS_OF_SECRETS.get(kind) ?? kind;
  return `${of ? `${what} ${kind === "git" ? `to ${of}` : of}` : what}, ${SCOPES.get(scope) ?? scope}.`;
}

// `usable` is what the user may choose from, and `listed` what a system has.
// Returns what gives the IDs of those that are chosen.
function addSecrets(place, usable, listed = []) {
  const known = new Map(listed.map((secret) => [secret.id, secret]));
  const all = [...listed, ...usable.filter(({ id }) => !known.has(id))];
  all.sort((one, other) => (one.name ?? "\uffff").localeCompare(other.name ?? "\uffff"));
  const chosen = new Map();
  if (all.length === 0) {
    added(
      place,
      "p",
      "You have no secrets to choose from. They cannot be added on this page yet: ask an administrator how to add one.",
      "none",
    );
  }
  for (const secret of all) {
    const { id, name, kind, scope, required, withheld, remark } = secret;
    const isKept = secret.chosen === true;
    const notes = [];
    if (withheld) notes.push(`Not given to terminals: ${withheld}.`);
    if (remark) notes.push(sentence(remark));
    const isShared = kind === "bedrock" && scope !== "user";
    if (isShared && !withheld) notes.push("A shared AWS credential is not given to systems.");
    const about = [name && describeSecret(secret), required && "Every system is given it."].filter(Boolean).join(" ");
    const input = addChoice(place, "checkbox", name ?? "A secret that you could use before", about, notes.join(" "));
    input.checked = isKept || Boolean(required);
    // One that was chosen can always be left out.
    input.disabled = Boolean(required) || (isShared && !isKept);
    chosen.set(id, () => (required ? isKept : input.checked));
  }
  return () => [...chosen].filter(([, is]) => is()).map(([id]) => id);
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
  for (const size of sizes) {
    const why = whyNot(size, allowance, left);
    const where = hasSeveral ? ` On ${size.platform}.` : "";
    const input = addChoice(choices, "radio", size.name, `${sizeInWords(size)}.${where}`, why);
    input.name = "size";
    input.value = size.id;
    input.required = true;
    input.disabled = why !== "";
    if (!why) first ??= input;
  }
  if (first) first.checked = true;
  return first !== null;
}

function noSizes({ limits }) {
  return limits.sizes === null
    ? "No system can be created yet. An administrator has to set up a platform and a size first."
    : "None of the sizes there are is open to you. An administrator can change that.";
}

async function showCreation() {
  const mine = begin("New system");
  say("Loading.", "busy");
  try {
    const loaded = await Promise.all(["/api/sizes", "/api/me/limits", "/api/secrets"].map((path) => ask(path)));
    if (listing !== mine || loaded.includes(null)) return;
    say("");
    addCreationForm(element("systems"), ...loaded, mine);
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
  added(basics, "h3", "What you have left");
  addLeft(basics, allowance, left);

  const chosen = addSecrets(
    addPart(form, "Secrets (optional)", "Keys and tokens that its terminals are given. You can change this later."),
    secrets,
  );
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
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    once(submit, "Creating", problem, "The system was not created", async () => {
      const size_id = new FormData(form).get("size");
      const wanted = { name: name.value, size_id, secret_ids: chosen(), ...setUp() };
      const created = await change("POST", "/api/systems", wanted);
      if (created && listing === mine) goToList();
      return created;
    });
  });
  name.focus();
}

// The settings of one system

async function showSettings(id) {
  const mine = begin("System");
  const path = `/api/systems/${encodeURIComponent(id)}`;
  say("Loading the system.", "busy");
  try {
    const system = await ask(path);
    if (listing !== mine || !system) return;
    say("");
    element("title").textContent = system.name;
    document.title = `${system.name} - Triple-C`;
    addSettings(element("systems"), system, path, mine);
  } catch (error) {
    if (listing === mine) say(`The system cannot be shown: ${error.message}.`, "stop");
  }
}

function addSettings(place, system, path, mine) {
  const card = addSystem(place, system, "State");
  addChosenSecrets(place, path, mine);
  const setUp = addSetUpSettings(place, path, mine);
  const parts = { system };
  const showWays = addWays(place, path, parts);
  let terminal;
  const show = ([now, itsSetUp]) => {
    parts.system = now;
    card.update(now);
    // A set-up may begin and end between two looks.
    const latest = itsSetUp.last?.terminal;
    if (terminal !== undefined && latest !== terminal) card.listAgain();
    terminal = latest ?? null;
    showWays();
    setUp.show(itsSetUp, now);
  };
  showWays();
  follow(mine, () => lookAtSystem(path), show, ([now, itsSetUp]) => isUnderWay(now) || itsSetUp.is_starting);
  lookAgain();
}

function addChosenSecrets(place, path, mine) {
  const part = addPart(place, "Secrets", "Keys and tokens that its terminals are given.");
  const load = async () => {
    try {
      const [usable, given] = await Promise.all([ask("/api/secrets"), ask(`${path}/secrets`)]);
      if (listing !== mine || !usable || !given) return;
      part.replaceChildren();
      const chosen = addSecrets(part, usable, given.secrets);
      added(part, "p", given.note, "hint");
      const problem = addProblem(part);
      const done = added(part, "p", "", "done");
      done.role = "status";
      const save = addedButton(part, "Save secrets", "", async () => {
        done.textContent = "";
        const isSaved = await once(save, "Saving", problem, "The secrets were not saved", () =>
          change("PUT", `${path}/secrets`, { secret_ids: chosen() }),
        );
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
  added(part, "p", "Loading.", "none");
  load();
}

// What became of the last set-up, for its owner.
function describeLast({ is_starting, last }) {
  if (is_starting) return "Its set-up terminal is being started.";
  if (!last) return "It has not run yet.";
  const when = moment(last.at);
  if (!last.terminal) return `It could not be started on ${when}: ${last.problem ?? "nobody knows why"}.`;
  const without = last.problem ? ` It went without your git secrets: ${last.problem}.` : "";
  return `Started on ${when}.${without} How it went is only in its terminal.`;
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
  const run = addedButton(buttons, "Run set-up again", "", () =>
    once(run, "Starting", problem, "The set-up was not started", async () => {
      const answer = await change("POST", `${path}/setup/run`);
      if (answer) await lookAgain();
      return answer;
    }),
  );
  let shown = null;
  const open = addedButton(buttons, "Open its terminal", "", () =>
    openTerminal(
      `${path}/terminals/${encodeURIComponent(shown.last.terminal)}`,
      "Setup",
      `${kindName(SET_UP_KIND)} on ${shown.name}`,
    ),
  );
  run.hidden = open.hidden = true;

  // Once only: a later look must not undo what is being typed.
  const addForm = (setUp) => {
    const form = added(part, "form", "", "fields");
    const wanted = addSetUp(form, setUp);
    const failed = addProblem(form);
    const done = added(form, "p", "", "done");
    done.role = "status";
    const save = added(form, "button", "Save set-up");
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      done.textContent = "";
      const isSaved = await once(save, "Saving", failed, "The set-up was not saved", () =>
        change("PUT", `${path}/setup`, wanted()),
      );
      if (!isSaved || listing !== mine) return;
      done.textContent = "Saved. It is used when the set-up runs again.";
      lookAgain();
    });
  };
  const show = (setUp, system) => {
    if (!shown) addForm(setUp);
    shown = { ...setUp, name: system.name };
    setText(last, describeLast(setUp));
    const isEmpty = setUp.repos.length === 0 && setUp.script === null;
    run.hidden = isEmpty || setUp.is_starting || system.state !== "running";
    open.hidden = !setUp.last?.terminal || system.state !== "running";
  };
  return { show };
}

// What changes a system for good: a rebuild, shutting it out, deleting it.
// `parts.system` is as it was seen last. Returns what shows them as they fit.
function addWays(place, path, parts) {
  const rebuild = addPart(place, "Rebuild", "Before it begins you are told what is kept and what is lost.");
  addedButton(rebuild, "Rebuild", "", () =>
    confirmFirst({
      title: `Rebuild ${parts.system.name}?`,
      texts: [parts.system.rebuild_warning],
      action: "Rebuild",
      doing: "Asking",
      isDanger: true,
      run: () => changeAndLook("POST", `${path}/rebuild`),
    }),
  );

  const disconnect = addPart(place, "Emergency disconnect", [
    "For when something harmful runs in it, or somebody else got in.",
    "This is not Stop: Stop switches it off, and you can start it again at any time.",
  ]);
  added(
    disconnect,
    "p",
    "Cuts all its connections at once and shuts its machine out: its terminals close, and it is given no more secrets. The machine itself goes on running, with what it has.",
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
      run: () => changeAndLook("POST", `${path}/disconnect`),
    }),
  );

  const destroy = addPart(place, "Delete", "All its data is destroyed for good.");
  added(destroy, "p", "Destroys the system and everything in it, also your files in /workspace. Nobody can bring them back.");
  const remove = addedButton(destroy, "Delete this system", "danger", () =>
    confirmFirst({
      title: `Delete ${parts.system.name}?`,
      texts: [
        "All its data is destroyed for good, also your files in /workspace. Nobody can bring it back. What you want to keep has to be pushed or copied elsewhere first.",
      ],
      action: "Delete for good",
      doing: "Deleting",
      isDanger: true,
      name: parts.system.name,
      run: async (name) => {
        const answer = await change("DELETE", path, { name });
        if (answer) goToList();
        return answer;
      },
    }),
  );
  return () => {
    const { rebuild_warning, state, is_shut_out } = parts.system;
    rebuild.parentElement.hidden = !rebuild_warning;
    setText(back, is_shut_out ? `It is shut out. ${wayBack(parts.system)}` : "");
    cut.hidden = is_shut_out || state === "deleting";
    remove.hidden = state === "deleting";
  };
}

// How a system that was shut out can be used again.
function wayBack({ rebuild_warning }) {
  return rebuild_warning
    ? "To use it again you have to rebuild it."
    : "Only an administrator can help to use it again. You can also delete it.";
}
