"use strict";

// The updates of one system: whether some wait, what becomes of them, and "Update now".
// And when they are installed, for the settings and for admins.
// As in the other scripts, all that comes from the service is put into the page as text
// only.

// What an update does, by the words of the API.
const UPDATE_STEPS = new Map([
  ["looking", "Looking for updates"],
  ["downloading", "Downloading the updates. You can go on working in the system meanwhile"],
  ["beginning", "The terminals have ended, and installing is about to begin"],
  ["installing", "Installing"],
  ["restarting", "Starting the system anew, so that the updates are used"],
  ["starting_again", "The system gave no sign for a long time, so it is being switched off and on again"],
  ["checking", "Checking that all is there"],
]);

const isUpdating = ({ doing }) => doing?.kind === "update";

function updatesInWords(count) {
  return count === 1 ? "1 update" : `${count} updates`;
}

// Nothing fails then, so it has to be said why it does not go on.
const HELD_UP =
  "It is not up to date, and an update cannot change that: somebody has set in the system that some packages stay as they are, and newer versions of others may have to wait for them.";

// What there is to say about the updates, in one sentence or two.
function whatWaits({ is_held_up, is_up_to_date, waiting, security, needs_restart, checked_at }) {
  if (!checked_at) {
    return "Whether there are updates is not known yet. The service asks each system once a day while it is running.";
  }
  if (is_held_up) return `${HELD_UP} Whoever has set that can undo it with “apt-mark unhold”.`;
  if (is_up_to_date) return "Up to date: there is nothing to install.";
  if (waiting > 0) {
    const all = `${updatesInWords(waiting)} can be installed.`;
    // Not known, or not worth a word.
    if (!security) return all;
    if (waiting === 1) return `${all} It closes a security hole.`;
    if (security === waiting) return `${all} All of them close security holes.`;
    return `${all} ${security} of them ${security === 1 ? "closes a security hole" : "close security holes"}.`;
  }
  if (needs_restart) {
    return "New versions are installed, but some programs still run in their old version. “Update now” starts the system anew, and then the new ones are used.";
  }
  if (is_up_to_date === false) return "Something of an earlier update is still to be done. “Update now” does it.";
  return "Whether there are updates is not known for sure: what the system has heard of is too old. “Update now” looks again first.";
}

function updateGoesOn({ job }) {
  const what = job.step === "installing" && job.count ? `Installing ${updatesInWords(job.count)}` : UPDATE_STEPS.get(job.step) ?? "Working on it";
  return `${what}. ${sinceWhen(job)}`;
}

// Why it cannot be updated now, or nothing.
function whyNoUpdate(system) {
  const { state, connected, is_between } = system;
  if (is_between) return "Going back to a snapshot was cut off. Go back again first.";
  if (state === "stopped") return "It is off. Start it first, then update it.";
  const notNow = whyNotNow(system);
  if (notNow) return notNow;
  return connected ? "" : "Possible once the system is connected.";
}

// After an update that has failed.
function whyPaused({ unless_new }, next_window) {
  const until = `The next time for updates is ${moment(next_window)}`;
  const why = "The last update did not work, and to try the same again each time would end the terminals for nothing.";
  if (unless_new) return `${why} ${until}, or earlier if there is something new to install.`;
  return `${why} ${until}. Security updates that come before that wait until then too. “Update now” does not wait.`;
}

// When it is done by itself, for one that is not being updated.
function whenByItself(updates, system) {
  // That does not wait for the time.
  const start = updates.at_start && !updates.windows_stopped_for ? "After it was off, it is updated when it starts, before anybody gets in." : "";
  return [whenInWindow(updates, system), start].filter(Boolean).join(" ");
}

function whenInWindow({ next_window, window_from, windows_stopped_for, put_off, pause }, { state }) {
  if (!window_from) return "Nothing is installed by itself: no administrator has set a time for that. “Update now” installs what there is.";
  if (windows_stopped_for === "owner") {
    return "Nothing is installed by itself in your systems on this platform at present, because 3 of them did not come back after an update. Press “Update now” in one of them. Once that has worked, it goes on by itself.";
  }
  if (windows_stopped_for) {
    return "Nothing is installed by itself at present: some systems did not come back after an update, and an administrator has to look at that first.";
  }
  if (pause && next_window) return whyPaused(pause, next_window);
  if (put_off || !next_window) return "";
  const isOff = state === "stopped" ? " That needs the system to be on." : "";
  return `If there is something to install, that is done by itself, the next time from ${moment(next_window)} on, once nobody works in the system.${isOff}`;
}

// Whoever is asked later has to know why, and until when.
function whyPutOff({ put_off, windows_stopped_for }) {
  if (!put_off || windows_stopped_for) return "";
  const { since, latest, because } = put_off;
  const why = because.length > 0 ? ` When it was last looked at: ${because.join(" ")}` : "";
  return `The updates were put off on ${moment(since)}, since somebody worked in the system then. They are installed on ${moment(latest)} at the latest, even if something runs then, and all terminals end.${why}`;
}

// Its versions, as it reports them.
function versionsOf(facts) {
  const { vm, workspace } = facts ?? {};
  const release = (place) => place?.release && `Ubuntu ${place.release}`;
  return [
    ["Workspace", release(workspace)],
    ["Machine under it", release(vm)],
    ["Kernel", vm?.kernel],
    ["Docker", vm?.docker ?? vm?.docker_ce],
    ["Claude Code", workspace?.claude],
  ].map(([title, version]) => [title, version ?? "Not known"]);
}

function addVersions(place, facts) {
  const list = added(place, "dl", "", "left");
  for (const [title, version] of versionsOf(facts)) {
    const entry = added(list, "div", "");
    added(entry, "dt", title);
    added(entry, "dd", version);
  }
}

const WITH_SNAPSHOT = "With a snapshot you can go back to how the system is now, if something does not work after the update. It stays until you delete it, and takes up more room with time.";

// `parts.system` is as it was seen last. Returns what shows them as they are.
function addUpdates(place, path, parts) {
  const part = addPart(place, "Updates", [
    "New versions of the software in your system, for example to close security holes.",
    "Your files stay as they are.",
    "An update ends all terminals. One that is installed by itself waits until nobody works. The service notices Claude Code, a program in front in a terminal, and ports in use. It does not notice what runs in the background, and that ends.",
  ]);
  const doing = added(part, "p", "", "done");
  doing.role = "status";
  const what = added(part, "p", "", "title");
  const failed = added(part, "p", "", "problem");
  const putOff = added(part, "p", "", "seen");
  const byItself = added(part, "p", "", "seen");
  const owner = added(part, "div", "", "seen");
  const when = added(part, "p", "", "seen");
  const stay = added(part, "p", "", "seen");
  const why = added(part, "p", "", "why");
  const actions = added(part, "div", "", "actions");
  const now = addedButton(actions, "Update now", "primary", async () => {
    if (now.ariaDisabled === "true" || isTooSoon(now)) return;
    now.ariaDisabled = "true";
    const terminals = await ask(`${path}/terminals`).catch(() => undefined);
    now.ariaDisabled = null;
    // Signed out, somewhere else by now, or it has begun already.
    if (terminals === null || !now.isConnected || whyNoUpdate(parts.system)) return show();
    now.focus();
    askToUpdate(path, parts.system, terminals);
  });
  const first = addedButton(actions, "Snapshot first", "", () => {
    if (first.ariaDisabled === "true" || isTooSoon(first)) return;
    const send = () => changeAndLook("POST", `${path}/snapshots`, { label: "Before an update" });
    once(first, "Asking", problem, "No snapshot was taken", send).then(show);
  });
  const about = added(part, "p", "", "hint");
  const problem = addProblem(part);
  const more = added(part, "details", "", "more");
  added(more, "summary", "Versions");
  const showOwner = addArea(owner, (area, from) => {
    if (from === "enforced") area.append("An administrator has set when that is.");
    else if (from) added(area, "a", "Choose when updates are installed").href = "#settings";
  });
  const showVersions = addArea(more, addVersions);

  const show = () => {
    const { system } = parts;
    const { updates, state } = system;
    // One that was never ready has nothing to update.
    const wasReady = !["creating", "deleting"].includes(state) && (state !== "failed" || system.is_between);
    part.parentElement.hidden = !updates || !wasReady;
    if (part.parentElement.hidden) return;
    const { checked_at, updated_at, failure, terminals_ended, kept_back, held, is_held_up, job } = updates;
    setText(doing, job ? updateGoesOn(updates) : "");
    setText(what, job ? "" : whatWaits(updates));
    setText(putOff, job ? "" : whyPutOff(updates));
    // Then it is a warning.
    putOff.className = updates.put_off?.is_soon ? "why" : "seen";
    setText(byItself, job ? "" : whenByItself(updates, system));
    showOwner(updates.window_from);
    more.hidden = !updates.facts;
    showVersions(updates.facts);
    setText(failed, failure && !job ? `${failure.text} (${moment(failure.at)})` : "");
    // Also if nothing was installed in the end: they are gone all the same.
    const ended = terminals_ended ? ` ${terminals_ended === 1 ? "1 terminal" : `${terminals_ended} terminals`} ended for the last update.` : "";
    const times = [
      checked_at && `The system was last asked ${ageOf(checked_at)}, and this is what it says.`,
      updated_at && `It was last known to be up to date on ${moment(updated_at)}.`,
    ];
    setText(when, `${times.filter(Boolean).join(" ")}${ended}`);
    const stays = [
      kept_back > 0 && !is_held_up && `${updatesInWords(kept_back)} ${kept_back === 1 ? "is" : "are"} given out by Ubuntu bit by bit, and ${kept_back === 1 ? "comes" : "come"} later by itself.`,
      held > 0 && `${updatesInWords(held)} ${held === 1 ? "is" : "are"} left out because somebody has set that in the system.`,
    ];
    setText(stay, stays.filter(Boolean).join(" "));
    const whyNot = job ? "" : whyNoUpdate(system);
    setText(why, whyNot);
    const focused = [now, first].includes(document.activeElement);
    actions.hidden = Boolean(job);
    // One that is disabled would lose the focus.
    now.ariaDisabled = whyNot ? "true" : null;
    const isPossible = Boolean(system.snapshots) && !whyNot && !job;
    const noMore = isPossible ? whyNoMore(system) : "";
    first.hidden = !isPossible || noMore !== "";
    about.hidden = !isPossible;
    setText(about, noMore ? `There can be no snapshot before the update. ${noMore}` : WITH_SNAPSHOT);
    if (focused && (actions.hidden || document.activeElement.hidden)) element("title").focus();
  };
  return show;
}

// `terminals` is not there if the system could not list them.
function askToUpdate(path, { name }, terminals) {
  const names = terminals?.map((one) => one.name) ?? [];
  const ending = names.length === 1 ? `This terminal ends, with what runs in it: ${names[0]}.` : `These ${names.length} terminals end, with what runs in them: ${names.join(", ")}.`;
  confirmFirst({
    title: `Update ${name} now?`,
    texts: [
      names.length > 0 ? `${ending} Whatever else runs in the system ends too, such as servers and containers.` : terminals ? "No terminal is open. Whatever else runs in the system ends." : "All its terminals end, with what runs in them.",
      "They end once all is downloaded. Then the updates are installed, and the system starts anew. This takes about two to three minutes, longer with many updates, and the system cannot be used meanwhile.",
      "Once installing has begun it is not interrupted. It goes on if you close this page.",
      "Your files are kept.",
    ],
    action: "Update now",
    doing: "Asking",
    run: () => change("POST", `${path}/update`),
  });
}

// Above a terminal: that its last hours have begun

const WARN_EVERY = 3600 * 1000;

// At first, when somebody comes back to the page, and while they stay, at most once an hour. `mine` is the
// terminal that is shown.
async function warnOfUpdate(mine) {
  // What is asked for its name says this too, and then this is called again.
  if (mine.find || (mine.warnedAt && Date.now() - mine.warnedAt < WARN_EVERY)) return;
  mine.warnedAt = Date.now();
  // What the page has just read, the first time.
  const { updates: first } = mine.system;
  mine.system = { ...mine.system, updates: undefined };
  const found = first ? { updates: first } : await ask(`/api/systems/${encodeURIComponent(mine.system.id)}`).catch(() => null);
  if (shown !== mine || !found?.updates) return;
  const { put_off, windows_stopped_for, job } = found.updates;
  const isSoon = put_off?.is_soon && !windows_stopped_for && !job;
  element("soon").hidden = !isSoon;
  setText(
    element("soon-text"),
    isSoon ? `This system is updated on ${moment(put_off.latest)} at the latest, and this terminal ends then. To choose the moment yourself, use “Update now” in the settings of the system.` : "",
  );
}

// When updates are installed

const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const HOURS = [1, 2, 3, 4, 6, 8, 12];

const hoursInWords = (minutes) => (minutes % 60 === 0 ? `${minutes / 60} ${minutes === 60 ? "hour" : "hours"}` : `${minutes} minutes`);

function windowInWords({ days, starts, minutes, zone }) {
  const which = days.length === 7 ? "Every day" : days.map((day) => DAYS[day - 1]).join(", ");
  return `${which} from ${starts}, for ${hoursInWords(minutes)} (${zone}).`;
}

// Returns what gives what was entered.
function addWindowFields(form, window) {
  const days = added(form, "fieldset", "", "days");
  added(days, "legend", "Days", "title");
  const boxes = DAYS.map((day, index) => {
    const label = added(days, "label", "");
    const box = added(label, "input", "");
    box.type = "checkbox";
    box.checked = window.days.includes(index + 1);
    label.append(day);
    return box;
  });
  // At least one, and it is said at the first.
  const check = () => boxes[0].setCustomValidity(boxes.some((box) => box.checked) ? "" : "Choose at least one day.");
  days.addEventListener("input", check);
  const starts = addField(form, "Begins at", "input");
  starts.type = "time";
  starts.required = true;
  starts.value = window.starts;
  const all = HOURS.map((hours) => hours * 60);
  if (!all.includes(window.minutes)) all.push(window.minutes);
  const long = addList(form, "How long", all.map((minutes) => [minutes, hoursInWords(minutes)]), window.minutes, "");
  const cell = added(form, "div", "", "fields setting");
  const zone = addList(cell, "In the time zone", allZones().map((one) => [one, one]), window.zone, "");
  // There is no "none" here. The others keep their numbers.
  for (const { control } of [long, zone]) control.options[0].remove();
  const showOwn = addOwnZone(cell, zone, () => cell.dispatchEvent(new Event("input", { bubbles: true })));
  form.addEventListener("input", showOwn);
  showOwn();
  return () => ({
    days: boxes.flatMap((box, index) => (box.checked ? [index + 1] : [])),
    // Some browsers add seconds.
    starts: starts.value.slice(0, 5),
    minutes: long.value(),
    zone: zone.value(),
  });
}

const ABOUT_WINDOW = "No update begins after the end of this time. One that has begun is finished.";

// The window of the user, in their settings. The rest of the page does not need it.
async function addMyWindow(place, mine) {
  const path = "/api/update-window";
  const area = added(place, "div", "");
  const fields = addPart(area, "When updates are installed", [
    "Systems can install updates by themselves at a time of their own, if nobody works in them. All terminals end then, and the system starts anew if it has to.",
    ABOUT_WINDOW,
  ]);
  const load = async () => {
    const found = await ask(path);
    if (listing !== mine || !found) return;
    fields.replaceChildren();
    draw(found);
  };
  const draw = ({ window, from, next }) => {
    if (!window) {
      added(fields, "p", "No time is set, so nothing is installed by itself. An administrator can switch that on, and then you can choose a time of your own here. “Update now”, on the page of each system, works without it.", "seen");
      return;
    }
    const said = next ? ` The next time is ${moment(next)} by the clock of this browser.` : "";
    if (from === "enforced") {
      const fixed = added(fields, "div", "", "fixed");
      added(fixed, "p", windowInWords(window), "title");
      added(fixed, "p", `An administrator has set this for everybody, and it cannot be changed here.${said}`, "seen");
      return;
    }
    added(fields, "p", `${from === "own" ? "You have chosen this." : "This is what counts for everybody, unless they choose something else."}${said}`, "seen");
    const form = added(fields, "form", "", "fields");
    const value = addWindowFields(form, window);
    // All of it belongs together: with half of a change the time could be now.
    added(form, "p", "Unlike the settings above, this counts only once you press “Save the time”.", "hint");
    const problem = addProblem(form);
    const done = added(form, "p", "", "done");
    done.role = "status";
    const actions = added(form, "div", "", "actions");
    const save = added(actions, "button", "Save the time", "primary");
    const saved = watch(form, value);
    const send = async (button, method, body, text) => {
      if (isTooSoon(button)) return;
      done.textContent = "";
      if (!(await once(button, "Saving", problem, "This was not saved", () => change(method, path, body)))) return;
      saved();
      await load().catch(() => {});
      const status = fields.querySelector(".done");
      if (status) status.textContent = text;
      fields.querySelector("form button.primary")?.focus();
    };
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      send(save, "PUT", value(), "Saved.");
    });
    if (from === "own") {
      const back = addedButton(actions, "Use what counts for everybody", "", () => send(back, "DELETE", undefined, "Saved. What counts for everybody is used."));
    }
  };
  try {
    await load();
  } catch (error) {
    if (listing === mine) addProblem(fields).textContent = `The time for updates cannot be shown: ${error.message}.`;
  }
}

// All systems, for admins

const NOTHING_NAMED = "This is as the systems report it. Whoever has a system can make it say something else. What is installed besides is not shown here, and of terminals only whether somebody works.";

function addPlatformOfUpdates(place, { id, name, stopped_at, stopped_for, no_turn }) {
  if (!stopped_at && stopped_for.length === 0 && no_turn === 0) return;
  const notice = added(place, "section", "", "attention");
  added(notice, "h3", name);
  if (no_turn > 0) {
    added(notice, "p", `${count(no_turn, "system")} had no turn lately: the time for updates is too short for so many. Choose a longer one, or more days.`);
  }
  if (!stopped_at && stopped_for.length === 0) return;
  if (stopped_at) {
    added(notice, "p", `Since ${moment(stopped_at)} nothing is installed by itself here, because systems of 3 people did not come back after an update, and none did in between.`);
  } else {
    const whom = stopped_for.map(({ label }) => label).join(", ");
    added(notice, "p", `Nothing is installed by itself here in the systems of ${whom}, because 3 systems of the same person did not come back after an update. It goes on for each of them once “Update now” has worked in one of theirs.`);
  }
  added(notice, "p", "Look what happened to them first. “Update now” works meanwhile.", "advice");
  addKeyed(notice, "Let updates go on", "wraps", `go-on:${id}`, () =>
    confirmFirst({
      title: `Let updates on ${name} go on?`,
      texts: ["From the next time on they are installed by themselves again. If systems do not come back, it stops again: for one person after 3 of theirs, and for everybody after those of 3 people."],
      action: "Let them go on",
      doing: "Saving",
      run: () => changeAsAdmin("POST", `/api/admin/platforms/${encodeURIComponent(id)}/updates-go-on`),
    }),
  ).ariaLabel = `Let updates on ${name} go on`;
}

function addSystemOfUpdates(place, one, platforms) {
  const { id, name, owner, platform, job, failure, facts, checked_at, updated_at, next_window, pause, put_off_since, was_in_use, is_connected, shut } = one;
  const which = `${name} of ${owner.label}`;
  const section = added(place, "section", "", "system");
  const about = added(section, "div", "", "about");
  added(about, "h2", name);
  added(about, "p", `${owner.label}, on ${platforms.get(platform) ?? "a platform"}`, "seen");
  if (!job && is_connected) {
    const actions = added(about, "div", "", "actions");
    addKeyed(actions, "Update now", "", `update:${id}`, () => updateAny(one, which)).ariaLabel = `Update ${which} now`;
  }
  const side = added(section, "div", "", "fields");
  added(side, "p", job ? "It is being updated now." : whatWaits(one), "title");
  if (failure && !job) added(side, "p", `${failure.text} (${moment(failure.at)})`, "problem");
  const notes = [
    WHY_CLOSED.get(shut),
    !is_connected && !job && "It is not connected, so nothing can be installed now.",
    pause && !job && (pause.unless_new
      ? "After the last update failed, it waits for something new, or for the next time below."
      : "After the last update failed, nothing is installed by itself before the next time below, also no later security updates. “Update now” does not wait."),
    put_off_since && `Put off since ${moment(put_off_since)}, because of work in it.`,
    was_in_use && "Somebody worked in it when it was last looked at, or it was not clear.",
    one.is_image_old && "Its workspace is of an older image than the platform's. Only a rebuild brings the new one.",
    one.is_template_old && "Its machine is of another template than the platform's. Only a rebuild brings the new one.",
    one.is_template_old === null && "It is not known which template its machine is of. After a rebuild it is.",
    one.held > 0 && `${updatesInWords(one.held)} ${one.held === 1 ? "is" : "are"} held back in the system.`,
  ];
  for (const text of notes.filter(Boolean)) added(side, "p", text, "seen");
  addFacts(side, [
    ["Last asked", checked_at ? ageOf(checked_at) : "Never"],
    ["Up to date last", updated_at ? moment(updated_at) : "Not known"],
    ["Next time", next_window ? moment(next_window) : "None"],
  ]);
  if (facts) addVersions(side, facts);
}

const WHY_CLOSED = new Map([
  ["start", "Nobody gets in yet: it was off, and is looked at for updates first."],
  ["update", "Nobody gets in while updates are installed."],
  ["emergency", "Nobody gets in, because of an emergency: see above."],
]);

// Asks first whether somebody works. If so, it takes a second yes.
function updateAny({ id }, which) {
  const send = (even_if_in_use) => changeAsAdmin("POST", `/api/admin/systems/${encodeURIComponent(id)}/update`, { even_if_in_use });
  const askAgain = () =>
    confirmFirst({
      title: `Somebody may be working in ${which}`,
      texts: ["If it is updated now all the same, all its terminals end with what runs in them, also Claude Code in the middle of its work. Files are kept."],
      action: "Update all the same",
      doing: "Asking",
      isDanger: true,
      run: () => send(true),
    });
  confirmFirst({
    title: `Update ${which} now?`,
    texts: [
      "It is looked first whether somebody works in it. If so, nothing is done, and you are asked again.",
      "All its terminals end. This takes about two to three minutes, longer with many updates, and the system cannot be used meanwhile.",
    ],
    action: "Update now",
    doing: "Looking",
    run: async () => {
      try {
        return await send(false);
      } catch (error) {
        if (error.status !== 409 || !error.message.startsWith("somebody works")) throw error;
        document.querySelector("dialog[open]").close();
        askAgain();
        return {};
      }
    },
  });
}

// Nobody has set one yet: at night, by the clock of whoever looks.
function proposedWindow() {
  const own = newZone(Intl.DateTimeFormat().resolvedOptions().timeZone);
  return { days: [1, 2, 3, 4, 5, 6, 7], starts: "03:00", minutes: 120, zone: allZones().includes(own) ? own : "UTC" };
}

function addWindowOfAll(place, first, mine) {
  const fields = addPart(place, "When updates are installed", [
    "This counts for everybody who has not chosen something else.",
    ABOUT_WINDOW,
    "At one time two systems of a platform are updated, so give it some hours if there are many.",
  ]);
  const state = added(fields, "p", "", "title");
  const about = added(fields, "p", "", "seen");
  const form = added(fields, "form", "", "fields");
  let seen = null;
  let value = null;
  let saved = null;
  const area = added(form, "div", "", "fields");
  const say = ({ window }) => {
    state.textContent = window ? "Updates are installed by themselves." : "No time is set, so nothing is installed by itself.";
    about.textContent = window ? "" : "Below is a proposal, by the time zone of this browser. It counts once you save it. From then on all systems install updates in this time while nobody works in them: their terminals end, and with them what runs in the background, and they start anew. “Update now” works without it.";
    save.textContent = window ? "Save the time" : "Switch on";
    // One that is hidden would lose the focus.
    if (!window && document.activeElement === off) save.focus();
    off.hidden = !window;
  };
  const draw = ({ window, enforced, at_start }) => {
    seen = JSON.stringify([window, enforced, at_start]);
    area.replaceChildren();
    const chosen = addWindowFields(area, window ?? proposedWindow());
    const box = addChoice(area, "checkbox", "Nobody can choose another time", "What people have chosen does not count then. It counts again once this is off.");
    box.checked = enforced;
    const start = addChoice(area, "checkbox", "Update a system that was off before anybody gets in", "When somebody starts it, they wait at most 5 minutes until installing begins, and then until it is done. If it does not begin, or fails, they get in without the updates. Not more often than once a day.");
    start.checked = at_start;
    value = () => ({ window: chosen(), enforced: box.checked, at_start: start.checked });
  };
  let isTyped = false;
  const { button: save, done } = addSave(form, "Save the time", () => changeAsAdmin("PUT", "/api/admin/update-windows/everybody", value()), "This was not saved", async () => {
    saved();
    const isRead = await lookAgain();
    if (listing === mine) done.textContent = isRead ? "Saved." : "Saved, but the list below may be old.";
  });
  const off = addedButton(form, "Switch off", "", () =>
    confirmFirst({
      title: "Install nothing by itself any more?",
      texts: [
        "From then on updates are installed only when somebody presses “Update now”. What is being installed is finished.",
        "The times that people have chosen for themselves are kept, and count again once you set one here.",
      ],
      action: "Switch off",
      doing: "Saving",
      run: () => changeAsAdmin("DELETE", "/api/admin/update-windows/everybody"),
    }),
  );
  say(first);
  draw(first);
  saved = watch(form, () => value(), (is) => (isTyped = is));
  return (found) => {
    say(found);
    if (isTyped || JSON.stringify([found.window, found.enforced, found.at_start]) === seen) return;
    draw(found);
    saved();
  };
}

// Emergencies, for admins

// What is so in a system, in the order in which somebody has to look at them.
const IN_EMERGENCY = new Map([
  ["locked", "closed, not updated yet"],
  ["half_way_back", "half way back to a snapshot"],
  ["not_connected", "not connected"],
  ["updating", "being updated"],
  ["being_made", "being made or taken back, updated right after that"],
  ["waits", "waiting for the beginning"],
  ["off", "off, updated when they start"],
  ["let_in", "open without the updates"],
  ["done", "done"],
]);

function addOpenEmergency(place, { id, reason, for_all, by, starts_at, has_begun, systems, counts }, left_out) {
  const path = `/api/admin/emergencies/${encodeURIComponent(id)}`;
  const notice = added(place, "section", "", "attention");
  added(notice, "h3", reason);
  added(notice, "p", `${has_begun ? "Began" : "Begins"} on ${moment(starts_at)}, for ${for_all ? `all systems${left_out ? " but those at AWS" : ""}` : count(systems.length, "chosen system")}. Declared by ${by}.`);
  const sums = [...IN_EMERGENCY].filter(([state]) => counts[state]).map(([state, words]) => `${counts[state]} ${words}`);
  added(notice, "p", sums.length > 0 ? `Systems: ${sums.join(", ")}.` : "It concerns no system at present.", "title");
  const order = [...IN_EMERGENCY.keys()];
  const left = systems.filter(({ state }) => state !== "done").sort((one, other) => order.indexOf(one.state) - order.indexOf(other.state));
  if (left.length > 0) {
    const list = added(notice, "ul", "", "emergency");
    for (const { id: system, name, owner, state, failure, is_held_up } of left) {
      const which = `${name} of ${owner.label}`;
      const line = added(list, "li", "");
      added(line, "p", `${which}: ${state === "off" ? "off, updated when it starts" : IN_EMERGENCY.get(state) ?? state}.${state === "half_way_back" ? " It cannot be updated like that. Look at it in Proxmox first, as the README says under “A system between two moments”. Then its owner goes back again, or deletes it. You can also delete it under All systems, or end the emergency." : ""}${failure ? ` Its last update failed: ${failure}` : ""}${is_held_up ? ` ${HELD_UP} Its owner can undo that once you let people in.` : ""}`);
      if (!has_begun || !["locked", "not_connected", "off"].includes(state)) continue;
      addKeyed(line, "Let people in", "wraps", `in:${id}:${system}`, () =>
        confirmFirst({
          title: `Let people into ${which}?`,
          texts: ["They get in without the updates, for as long as this emergency goes on. What is dangerous without them stays so there.", "It is not updated because of this emergency any more. “Update now” still works."],
          action: "Let people in",
          doing: "Saving",
          isDanger: true,
          run: () => changeAsAdmin("POST", `${path}/systems/${encodeURIComponent(system)}/let-in`),
        }),
      ).ariaLabel = `Let people into ${which}`;
    }
  }
  added(notice, "p", "It ends by itself once all of these systems are done, also those that are being made.", "advice");
  addKeyed(notice, "End the emergency", "wraps", `end:${id}`, () =>
    confirmFirst({
      title: "End this emergency?",
      texts: [reason, "People get into all of these systems again, also into those that are not updated. What is being installed is finished first."],
      action: "End it",
      doing: "Saving",
      isDanger: true,
      run: () => changeAsAdmin("POST", `${path}/end`),
    }),
  ).ariaLabel = `End the emergency: ${reason}`;
}

// What is typed and chosen stays while the lists around it change.
function addEmergencyForm(place, mine) {
  const more = added(place, "details", "", "more");
  added(more, "summary", "Declare an emergency");
  const form = added(more, "form", "", "fields");
  const reason = addInput(form, "What people read", "", "One line: what is wrong, and why it cannot wait. Everybody concerned sees it on every page.", { maxLength: 500 });
  const minutes = addNumber(form, "Minutes until it begins", 15, "From 5 to 1440. Until then people are told, and the updates are downloaded.", 5, { max: 1440 });
  const all = addChoice(form, "radio", "All systems", "Also those that are made meanwhile.");
  const some = addChoice(form, "radio", "Only these", "");
  all.name = some.name = "whom";
  all.checked = true;
  const chosen = new Set();
  const area = added(form, "div", "", "fields");
  let leftOut = 0;
  const value = () => ({ reason: reason.value.trim(), systems: some.checked ? [...chosen].sort() : null, notice_minutes: Number(minutes.value) });
  const show = addArea(area, (list, systems) => {
    // One that is gone cannot be named.
    for (const id of chosen) if (!systems.some((one) => one.id === id)) chosen.delete(id);
    if (systems.length === 0) added(list, "p", "There is no system that the service made.", "gone");
    for (const { id, which } of systems) {
      const box = addChoice(list, "checkbox", which, "");
      box.dataset.key = `for:${id}`;
      box.checked = chosen.has(id);
      box.addEventListener("change", () => (box.checked ? chosen.add(id) : chosen.delete(id)));
    }
  });
  const showList = () => (area.hidden = !some.checked);
  form.addEventListener("input", showList);
  showList();
  const problem = addProblem(form);
  const done = added(form, "p", "", "done");
  done.role = "status";
  const declare = added(form, "button", "Declare it", "danger wraps");
  const saved = watch(form, value);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (isTooSoon(declare)) return;
    problem.textContent = done.textContent = "";
    const asked = value();
    if (!asked.reason) return (problem.textContent = "Say what people read.");
    if (asked.systems?.length === 0) return (problem.textContent = "Choose at least one system.");
    const whom = asked.systems ? count(asked.systems.length, "system") : "all systems";
    confirmFirst({
      title: `Declare an emergency for ${whom}?`,
      texts: [
        `“${asked.reason}”`,
        `In ${asked.notice_minutes} minutes all terminals in ${asked.systems?.length === 1 ? "it" : "them"} end, also where somebody works, and nobody gets in before the updates are installed.`,
        !asked.systems && leftOut > 0 && notReached(leftOut),
        "Nobody who uses a system can put this off. You can end it at any time.",
      ].filter(Boolean),
      action: "Declare it",
      doing: "Saving",
      isDanger: true,
      run: async () => {
        const answer = await changeAsAdmin("POST", "/api/admin/emergencies", asked);
        if (!answer || listing !== mine) return answer;
        form.reset();
        chosen.clear();
        for (const box of area.querySelectorAll("input")) box.checked = false;
        showList();
        saved();
        done.textContent = "Declared.";
        return answer;
      },
    });
  });
  return (systems, left_out) => {
    leftOut = left_out;
    show(systems.map(({ id, name, owner }) => ({ id, which: `${name} of ${owner.label}` })));
  };
}

const notReached = (number) =>
  `An emergency does not reach ${number === 1 ? "the 1 system" : `the ${number} systems`} at AWS: ${number === 1 ? "it is" : "they are"} neither updated nor closed. To close one, stop it under All systems.`;

function addEmergencies(place, mine) {
  const fields = addPart(place, "Emergencies", [
    "If something must be closed today, all updates can be declared urgent. After a short notice nobody gets into the systems before they are updated, and nobody can put it off.",
    "It closes the way through this service, and nothing in the machine. Nothing but an admin ever begins one.",
  ]);
  const showLeftOut = addArea(fields, (area, left_out) => {
    if (left_out) added(area, "p", notReached(left_out), "why");
  });
  const showOpen = addArea(fields, (area, open, left_out) => {
    if (open.length === 0) added(area, "p", "There is no emergency.", "title");
    for (const one of open) addOpenEmergency(area, one, left_out);
  });
  const showForm = addEmergencyForm(fields, mine);
  const showOver = addArea(fields, (area, over) => {
    if (over.length === 0) return;
    const more = added(area, "details", "", "more");
    added(more, "summary", "The last ones that are over");
    addFacts(more, over.map(({ reason, by, starts_at, ended_at, has_begun }) => [reason, `Declared by ${by}. ${has_begun ? `From ${moment(starts_at)} to ${moment(ended_at)}.` : `Ended on ${moment(ended_at)}, before it began.`}`]));
  });
  return ({ open, over, left_out = 0 }, systems) => {
    showLeftOut(left_out);
    showOpen(open, left_out);
    showForm(systems, left_out);
    showOver(over);
  };
}

function showUpdates() {
  const draw = (place, [first], mine) => {
    const showNotices = addArea(place, (area, platforms) => platforms.forEach((one) => addPlatformOfUpdates(area, one)));
    const showLeftOut = addArea(place, (area, left_out) => {
      if (left_out) added(area, "p", `${left_out === 1 ? "1 system at AWS is" : `${left_out} systems at AWS are`} not among these: this service does not update ${left_out === 1 ? "it, and its owner has" : "them, and their owners have"} to.`, "why");
    });
    const showSums = addArea(place, (area, sums) => {
      const part = addPart(area, "All systems", "A system can count in several of these. Those that somebody enrolled by hand are not here: their owners update them.");
      addFacts(part, [
        ["Systems", String(sums.all)],
        ["Up to date", String(sums.up_to_date)],
        ["Updates wait", String(sums.waiting)],
        ["Kept from updates", String(sums.held_up)],
        ["Need a restart", String(sums.needs_restart)],
        ["Need a rebuild", String(sums.needs_rebuild)],
        ["Not known", String(sums.not_known)],
      ]);
    });
    const showWindow = addWindowOfAll(place, first, mine);
    const showEmergencies = addEmergencies(place, mine);
    added(place, "p", NOTHING_NAMED, "gone");
    // With the ages, which change while nothing else does.
    const showEach = addArea(place, (area, systems, platforms) => {
      const names = new Map(platforms);
      if (systems.length === 0) added(area, "p", "There is no system that the service made.", "gone");
      for (const one of systems) addSystemOfUpdates(area, one, names);
    });
    return ([found, emergencies]) => {
      showNotices(found.platforms);
      showLeftOut(found.left_out ?? 0);
      showSums(found.sums);
      showWindow(found);
      showEmergencies(emergencies, found.systems);
      showEach(found.systems, found.platforms.map(({ id, name }) => [id, name]), found.systems.map(({ checked_at }) => checked_at && ageOf(checked_at)));
    };
  };
  const isBusy = ([{ systems }]) => systems.some(({ job }) => job);
  return showView("Updates", "#updates", () => askAll("/api/admin/updates", "/api/admin/emergencies"), draw, isBusy);
}
