"use strict";

// The list of the user's systems, and which part of the page is shown: the list,
// creating a system (#new), the settings of one (#system=ID), its files
// (#files=ID, files.js), the user's
// backends (#backends, #backend=ID, #new-backend=WHOSE), or how Claude Code works
// for them (#settings), their variables and secrets (variables.js), or a terminal
// (#terminal=SYSTEM/ID). As in the other scripts, all that comes from the service is
// put into the page as text only.

// How often what is shown is looked at again: while something is under way, and
// otherwise. Not at all while nobody sees the page. The waits are spread by a
// half, so that all pages do not ask at once after a restart, and double from
// the first to the second while the service cannot be reached.
const SOON = 3 * 1000;
const LATER = 30 * 1000;

const STATES = new Map([
  ["creating", "Being created"],
  ["starting", "Starting"],
  ["running", "Running"],
  ["shut", "Closed for updates"],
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

// The steps of a creation, in their order.
const CREATION = new Map([
  ["reserve", "Reserving a place"],
  ["clone", "Copying its disk"],
  ["configure", "Setting its processor, memory and network"],
  ["data_disk", "Adding the disk for your files"],
  ["firewall", "Setting up its firewall"],
  ["start", "Starting the machine"],
  ["enrol", "Waiting for it to connect"],
  ["verify", "Checking that it works"],
]);
// And at AWS, where one call makes all of the machine.
const CREATION_AT_AWS = new Map([
  ["reserve", CREATION.get("reserve")],
  ["launch", "Asking AWS for the machine"],
  ["start", CREATION.get("start")],
  ["enrol", CREATION.get("enrol")],
  ["verify", CREATION.get("verify")],
]);
// Those of a rebuild, and of the way back if it does not work.
const REBUILD = new Map([
  ["prepare", "Checking that it can be rebuilt"],
  ["off", "Switching the old machine off"],
  ["replace", "Replacing its system disk"],
  ["start", "Starting the new machine"],
  ["enrol", "Waiting for it to connect"],
  ["verify", "Checking that it works"],
  ["activate", "Changing over to the new machine"],
]);
const GOING_BACK = new Map([
  ["shut_out", "Going back: the new machine is being shut out"],
  ["restore", "Going back: the machine from before is being put back"],
  ["restart", "Going back: the machine from before is being started again"],
]);
// Those of going back to a snapshot.
const RESTORE = new Map([
  ["prepare", "Checking the snapshot"],
  ["off", "Switching it off"],
  ["roll_back", "Going back"],
  ["check", "Checking the machine"],
  ["start", "Starting it"],
]);
// What is done with one that goes on running, or stays stopped, meanwhile.
const AT_SNAPSHOT = new Map([
  ["snapshot", "Taking a snapshot"],
  ["drop_snapshot", "Deleting a snapshot"],
]);
const OTHER_STEPS = new Map([
  ["remove", "This did not work. What there is of the machine is being removed"],
  ["set_up", "Starting its set-up"],
]);
const WHY_SHUT = new Map([
  ["start", "It was off, so it is looked at for updates before anybody gets in. If installing has not begun after 5 minutes, you get in without them."],
  ["update", "Updates are being installed, and you get in once that is finished. Your files are kept."],
  ["emergency", "An administrator has declared updates urgent. They are installed by themselves, and if that fails it is tried again. You get in once they are there. Your files are kept."],
]);
// After this long a creation is slower than usual.
// Nobody is asked about money by anything else here.
const COSTS_WHILE_ON = "It costs money for every hour that it is on, also when nobody uses it. It does not stop by itself.";
const COSTS_WHILE_OFF = "Its disks still cost a little. Only a deletion ends that.";
const LONG = 5 * 60 * 1000;

function setText(place, text) {
  // Or it would be read out again.
  if (place.textContent !== text) place.textContent = text;
}

// Looking again

// What is looked at again and again, until something else is shown.
let following = null;
let nextLook = 0;

function follow(mine, look, show, isBusy) {
  following = { mine, look, show, isBusy, isSoon: false, running: null, more: false, failures: 0 };
}

function planLook() {
  clearTimeout(nextLook);
  if (!following || listing !== following.mine || document.hidden || following.isStill) return;
  const { failures, isSoon } = following;
  const usual = isSoon ? SOON : LATER;
  const wait = failures > 0 ? Math.min(LATER, SOON * 2 ** (failures - 1)) : usual;
  // Nothing is asked while the user is signed out.
  const look = () => (isSignedOut() ? planLook() : lookAgain());
  nextLook = setTimeout(look, wait * (0.75 + Math.random() / 2));
}

function isSignedOut() {
  return !element("sign-in").hidden;
}

// Looks now. Resolves once something is shown that was asked for after the call.
function lookAgain() {
  const mine = following;
  if (!mine || listing !== mine.mine) return Promise.resolve();
  clearTimeout(nextLook);
  mine.more = true;
  mine.running ??= (async () => {
    while (mine.more && listing === mine.mine) {
      mine.more = false;
      await showNow(mine);
    }
    mine.running = null;
    if (following === mine) planLook();
  })();
  return mine.running;
}

async function showNow(mine) {
  try {
    const found = await mine.look();
    if (listing !== mine.mine) return;
    // Signed out.
    if (!found) return;
    if (mine.failures > 0) say("");
    mine.failures = 0;
    mine.isSoon = mine.isBusy(found);
    mine.show(found);
  } catch (error) {
    if (listing !== mine.mine) return;
    if (isGone(error)) return showGone();
    mine.failures += 1;
    const text = `What you see may be old: ${error.message}.${mine.isStill ? "" : " It is tried again."}`;
    // Or it would be read out each time.
    if (element("status").textContent !== text) say(text, "wait");
  }
}

// These must ask only for what does not count as use of the session.
async function lookAtList() {
  return ask("/api/systems");
}

async function lookAtSystem(path) {
  return ask(path);
}

function isUnderWay(system) {
  // An emergency can take hours, and the others some minutes.
  const isShut = stateOf(system) === "shut" && system.shut !== "emergency";
  return isShut || UNDER_WAY.has(stateOf(system)) || system.step !== null || isAtSnapshot(system) || isUpdating(system);
}

const isAtSnapshot = ({ doing }) => AT_SNAPSHOT.has(doing?.kind);
// Before the set-up of one that is new or was rebuilt. Their steps have names of their own.
const getsFirstUpdates = ({ doing }) => Boolean(doing?.first_updates);
const isGoingBack = ({ doing }) => doing?.kind === "restore";

// One that was just started and then shut out does not connect.
function stateOf({ state, step, is_shut_out, shut }) {
  // It runs, but nobody gets in. Not known is only for a moment.
  if (state === "running" && shut && shut !== "unknown") return "shut";
  return state === "starting" && step === null && is_shut_out ? "unreachable" : state;
}

// One system

// Resolves once what has changed is shown, so that nobody sends it twice.
async function changeAndLook(method, path, body) {
  const answer = await change(method, path, body);
  if (answer) await lookAgain();
  return answer;
}

// What an owner can do about the state, or has to know.
function advice({ state, size, is_shut_out, is_lost, is_gone, is_between, doing, shut, can }, isInList) {
  const inSettings = isInList ? " in its settings" : " below";
  const isStill = ["stopped", "unreachable", "failed"].includes(state);
  if (is_gone && isStill) return GONE;
  if (is_lost && isStill) return LOST;
  if (is_shut_out && isStill && state !== "failed") {
    const start = state === "stopped" ? " Starting it does not change that." : "";
    const then = size && can?.rebuild !== false
      ? `A rebuild lets it back in, with its files kept: see ${isInList ? "its settings" : "below"}.`
      : `What you can do is${inSettings}.`;
    return `It was disconnected, and its machine is shut out.${start} ${then}`;
  }
  switch (state) {
    case "starting":
      return "It connects by itself, usually in less than a minute.";
    case "shut":
      return WHY_SHUT.get(shut) ?? "";
    case "stopping":
      return "It has some time to shut down by itself.";
    case "stopped":
      return "Its files are kept. Start it to use its terminals.";
    case "rebuilding":
      return "It cannot be used until this is done, which usually takes some minutes. Its files are kept. It goes on if you close this page.";
    case "restoring":
      return `It cannot be used until this is done. ${sinceWhen(doing)}`;
    case "updating":
      return "It cannot be used until this is done. Its files are kept.";
    case "deleting":
      return "Its machine and its data are being destroyed. It leaves the list when that is done.";
    case "failed":
      // The error says what happened, and that both is possible.
      if (is_between) return isInList ? "What you can do is in its settings." : "";
      return `It never became ready, so nothing of yours is on it. You can delete it${inSettings} and create another. If that does not help, ask an administrator.`;
    case "unreachable":
      return size
        ? "It should be connected, and is not. It may come back by itself within some minutes. If not, stop it and start it again: its files are kept."
        : "Its terminals are shown when it is connected.";
    default:
      return "";
  }
}

// Of one at AWS. While it is not known whether it is on, it may be.
function whatItCosts({ state, is_lost }) {
  if (state === "deleting" || state === "failed" || is_lost) return "";
  return state === "stopped" ? COSTS_WHILE_OFF : COSTS_WHILE_ON;
}

function describeError({ state, step, error, error_of, doing }) {
  if (!error) return "";
  // These say themselves what was done, and what was not.
  const isOfSnapshot = AT_SNAPSHOT.has(error_of) || error_of === "restore" || error_of === "update";
  if (isOfSnapshot || (isGoingBack({ doing }) && step === "restart")) return sentence(error);
  if (GOING_BACK.has(step)) return `The rebuild did not work: ${sentence(error)}`;
  if (error_of === "rebuild") return `It was not rebuilt, and still has the machine from before: ${sentence(error)}`;
  if (state === "failed") return sentence(error);
  // The reason may ask to try again, for when nobody else does.
  const why = sentence(error).replace(/ Try again later\.$/, "");
  if (step !== null && step !== "remove") return `It is tried again, because of this: ${why}`;
  return `The last thing done with it failed: ${sentence(error)}`;
}

function describeStep(system) {
  const { step, doing } = system;
  if (isAtSnapshot(system)) return `${AT_SNAPSHOT.get(doing.kind)}. ${sinceWhen(doing)}`;
  if (step === null) return "Waiting for its turn.";
  if (isUpdating(system)) {
    // More is said where the updates are.
    const what = system.state === "updating" ? "Installing updates" : "Looking for updates and downloading them";
    return `${what}. ${sinceWhen(doing)}`;
  }
  if (getsFirstUpdates(system)) return `Installing the first updates, before its set-up. ${sinceWhen(doing.first_updates)}`;
  if (isGoingBack(system) && step === "restart") {
    return "This did not work. If its disks are in order, it is started again.";
  }
  const steps = stepsOf(system);
  if (steps.has(step)) return `Step ${numberOf(step, steps)} of ${steps.size}: ${steps.get(step)}.`;
  return `${GOING_BACK.get(step) ?? OTHER_STEPS.get(step) ?? "Working on it"}.`;
}

function stepsOf(system) {
  if (isGoingBack(system)) return RESTORE;
  if (system.state === "rebuilding") return REBUILD;
  return system.is_billed ? CREATION_AT_AWS : CREATION;
}

// Counted from one. Nothing if it is none of these.
function numberOf(step, steps) {
  return [...steps.keys()].indexOf(step) + 1;
}

function describeTime(created_at) {
  const taken = Date.now() - new Date(created_at);
  if (taken > LONG) return "This takes longer than usual. It goes on if you close this page.";
  return `This usually takes 2 to 3 minutes. ${sinceWhen({ since: created_at })}`;
}

// Something may hang at Proxmox for hours, and is waited for.
function sinceWhen({ since }) {
  const minutes = Math.floor((Date.now() - new Date(since)) / 60000);
  const ago = minutes < 1 ? "less than a minute ago" : `${minutes} min ago`;
  return `It began ${minutes < 60 ? ago : `on ${moment(since)}`}, and goes on if you close this page.`;
}

// A system: what it does and what can be done with it, and its terminals. In
// the list its name is the heading. Returns what shows it as it is later.
function addSystem(place, first, heading = null, asked = null) {
  const path = `/api/systems/${encodeURIComponent(first.id)}`;
  const section = added(place, "section", "", "system");
  const about = added(section, "div", "", "about");
  added(about, "h2", heading ?? first.name);
  const state = added(about, "p", "", "state");
  state.role = "status";
  const size = added(about, "p", "", "seen");
  const seen = added(about, "p", "", "seen");
  const costs = first.is_billed ? added(about, "p", "", "seen") : null;
  const actions = added(about, "div", "", "actions");
  const problem = addProblem(about);
  let settings = null;
  let latest = first;

  const side = added(section, "div", "", "terminals");
  const error = added(side, "p", "", "problem");
  const step = added(side, "p", "", "step");
  const progress = added(side, "progress", "");
  const hint = added(side, "p", "", "none");
  const terminals = added(side, "div", "", "terminals");
  const editor = first.has_web_ports ? addEditor(side, first) : null;
  const ports = first.has_web_ports ? addPorts(side, first) : null;

  const start = addedButton(actions, "Start", "", () => {
    if (isTooSoon(start)) return;
    once(start, "Starting", problem, "It was not started", () => changeAndLook("POST", `${path}/start`));
  });
  const stop = addedButton(actions, "Stop", "", () =>
    confirmFirst({
      title: `Stop ${first.name}?`,
      texts: [
        "Everything that runs in it ends, also what runs in its terminals.",
        latest.is_shut_out
          ? "Its files are kept. It stays shut out: starting it again does not connect it."
          : "Its files are kept, and you can start it again at any time.",
        ...(first.is_billed ? [COSTS_WHILE_OFF] : []),
      ],
      action: "Stop it",
      doing: "Stopping",
      run: () => change("POST", `${path}/stop`),
    }),
  );
  const finish = addedButton(actions, "Finish a sign-in", "", () => askForAddress(first));
  finish.ariaLabel = `Finish a sign-in on ${first.name}`;
  if (!heading) {
    settings = added(actions, "a", "Settings", "button");
    settings.href = `#system=${encodeURIComponent(first.id)}`;
    settings.ariaLabel = `Settings of ${first.name}`;
  }
  const files = added(actions, "a", "Files", "button");
  leadToFiles(files, first);
  const copies = addCopies(terminals, actions, first, !heading);

  let listAgain = null;
  let lastStep = null;
  const update = (now) => {
    latest = now;
    const system = { ...now, state: stateOf(now) };
    const isCreating = system.state === "creating";
    const isRunning = system.state === "running";
    state.dataset.state = system.state;
    setText(state, STATES.get(system.state) ?? system.state);
    setText(size, system.size ? `${sizeInWords(system.size)}.` : "");
    const wasSeen = system.last_seen && !system.connected;
    setText(seen, wasSeen ? `Last connected ${moment(system.last_seen)}.` : "");
    if (costs) setText(costs, whatItCosts(system));
    setText(error, describeError(system));

    const isRebuilding = system.state === "rebuilding";
    const isRestoring = isGoingBack(system);
    const isSeen = isCreating || isRebuilding || isRestoring;
    const hasSteps = isSeen || isAtSnapshot(system) || isUpdating(system) || (isRunning && system.step === "set_up");
    setText(step, hasSteps ? describeStep(system) : "");
    const steps = stepsOf(system);
    // Not on the way back.
    progress.hidden = !isSeen || getsFirstUpdates(system) || (system.step !== null && !steps.has(system.step));
    progress.max = steps.size;
    progress.value = Math.max(0, numberOf(system.step, steps) - 1);
    const does = isRestoring ? "Going back:" : isRebuilding ? "Rebuilding" : "Creating";
    progress.ariaLabel = `${does} ${system.name}`;
    setText(hint, isCreating ? describeTime(system.created_at) : advice(system, !heading));

    copies(system, system.state);
    editor?.(isRunning && system.connected && !system.step);

    // Also of one that is away, or to remove an address one would have to wait for it.
    if (ports) ports.hidden = ["creating", "deleting", "failed"].includes(system.state);

    // Before it is hidden, which takes the focus from it at once.
    const focused = [start, stop, finish, files].find((button) => button === document.activeElement);
    // Refused until that is done.
    const isBusy = isAtSnapshot(system) || isUpdating(system);
    start.hidden = isBusy || !system.size || system.state !== "stopped" || system.is_shut_out || system.is_lost;
    stop.hidden =
      isBusy || !system.size || !(["running", "shut", "unreachable"].includes(system.state) || (system.state === "starting" && !system.step));
    finish.hidden = files.hidden = !system.connected || !isRunning;
    if (focused?.hidden) ([start, stop].find((button) => !button.hidden) ?? settings ?? element("title")).focus();

    // It may be back in a moment, so what somebody types for a new terminal stays.
    const isTyping = system.state === "unreachable" && terminals.querySelector("form:not([hidden])");
    const wasAway = listAgain && terminals.firstChild.hidden;
    if (listAgain) terminals.firstChild.hidden = !isRunning;
    if (!isRunning) {
      if (!isTyping) {
        terminals.replaceChildren();
        listAgain = null;
      }
    } else if (wasAway) {
      listAgain();
    } else if (!listAgain) {
      listAgain = addTerminals(terminals, system, () => latest, asked);
    } else if (lastStep === "set_up" && system.step === null) {
      // There is one more.
      listAgain();
    }
    lastStep = system.step;
  };
  update(first);
  asked = null;
  return { section, update, listAgain: () => listAgain?.() };
}

// The list

async function addNoSystems(place) {
  const section = added(place, "section", "", "no-systems");
  added(section, "h2", "You have no systems yet");
  added(section, "p", "A system is a machine of your own that runs Claude Code and shell terminals. It goes on when you close this page.");
  const mine = listing;
  let sizes = null;
  let allowance = null;
  try {
    // Once only, since this counts as use of the session.
    [sizes, allowance] = await Promise.all([ask("/api/sizes"), ask("/api/me/limits")]);
  } catch {
    // The form says what is wrong.
  }
  if (listing !== mine) return;
  if (sizes?.length === 0 && allowance) {
    added(section, "p", noSizes(allowance));
    return;
  }
  const create = added(section, "a", "Create your first system", "button primary");
  create.href = "#new";
}

// Shows the systems as they are now. What is there already stays, with what
// somebody is typing in it.
function showSystems(place, cards, systems) {
  element("new").hidden = systems.length === 0;
  const none = place.querySelector(".no-systems");
  if (systems.length === 0 && !none) addNoSystems(place);
  if (systems.length > 0) none?.remove();
  const ids = new Set(systems.map(({ id }) => id));
  for (const [id, card] of cards) {
    if (ids.has(id)) continue;
    if (card.section.contains(document.activeElement)) element("title").focus();
    card.section.remove();
    cards.delete(id);
  }
  systems.forEach((system, index) => {
    const card = cards.get(system.id) ?? addSystem(place, system);
    if (cards.has(system.id)) card.update(system);
    cards.set(system.id, card);
    if (place.children[index] !== card.section) place.insertBefore(card.section, place.children[index]);
  });
}

async function showList() {
  const mine = begin("Systems", true);
  say("Loading your systems.", "busy");
  try {
    // For the forms for a new terminal, which ask again. Nothing waits for it, and
    // it is asked once only: it counts as use of the session.
    readBackends().catch(() => null);
    const systems = lookAtList();
    const attention = added(element("systems"), "div", "");
    const overview = addOverview(element("systems"), mine);
    const place = added(element("systems"), "div", "");
    // Together, or the systems would move under a click.
    const [first] = await Promise.all([systems, overview.before()]);
    if (listing !== mine || !first) return;
    say("");
    const cards = new Map();
    const show = (found) => {
      overview.systemsAre(found.length > 0);
      noteMoves(() => showSystems(place, cards, found));
    };
    show(first);
    follow(mine, lookAtList, show, (found) => found.some(isUnderWay));
    following.isSoon = first.some(isUnderWay);
    planLook();
    addAttention(attention, mine);
  } catch (error) {
    if (listing === mine) say(`The systems cannot be listed: ${error.message}.`, "stop");
  }
}

// The user's backends

async function showBackends() {
  const mine = begin("Backends");
  say("Loading.", "busy");
  try {
    const found = await loadBackends();
    if (listing !== mine || !found) return;
    say("");
    const show = addBackends(element("systems"), false, ask, change);
    show(found);
    // Only after something that somebody does here: it counts as use of the session.
    follow(mine, () => loadBackends(), show, () => false);
    following.isStill = true;
  } catch (error) {
    if (listing === mine) say(`The backends cannot be listed: ${error.message}.`, "stop");
  }
}

async function showBackend(which) {
  const mine = begin("Backend");
  say("Loading.", "busy");
  try {
    const found = await loadBackends();
    if (listing !== mine || !found) return;
    say("");
    addBackendPage(element("systems"), found, which, mine, loadBackends, change, () => go("#backends", true));
  } catch (error) {
    if (listing === mine) say(`This page cannot be loaded: ${error.message}.`, "stop");
  }
}

// How Claude Code works for the user

async function showMySettings() {
  const mine = begin("Settings");
  say("Loading.", "busy");
  try {
    if ((await addMySettings(element("systems"), mine)) && listing === mine) say("");
  } catch (error) {
    if (listing === mine) say(`The settings cannot be shown: ${error.message}.`, "stop");
  }
}

// A terminal

// What there is to say about it. Null if nobody is signed in. Without its name and
// kind if the system cannot say them now: attaching waits for it.
async function findTerminal(system, id) {
  const path = `/api/systems/${encodeURIComponent(system)}`;
  const [about, all] = await Promise.all([ask(path), ask(`${path}/terminals`).catch((error) => error)]);
  if (!about || !all) return null;
  if (all instanceof Error) {
    if (isGone(all)) throw all;
    return { id, name: "Terminal", system: about };
  }
  const found = all.find((one) => one.id === id);
  if (!found) throw failure("there is no such terminal", 404, false, true);
  return { ...found, system: about };
}

// For whoever comes by its address: a new tab, one that is loaded again, a
// notification, or going back.
async function showTerminal(part) {
  const mine = begin("Terminal");
  say("Loading.", "busy");
  let [system, id, find] = ["", "", null];
  try {
    [system = "", id = ""] = part.slice("terminal=".length).split("/").map(decodeURIComponent);
    find = () => findTerminal(system, id);
    const found = await find();
    if (listing !== mine || !found) return;
    openTerminal(found, found.kind ? null : find);
  } catch (error) {
    if (listing !== mine) return;
    // It may work in a moment. Attaching is tried again and again, and says why.
    if (error.isUnknown || error.status === 429 || error.status >= 500) {
      return openTerminal({ id, name: "Terminal", system: { id: system, name: "its system" } }, find);
    }
    const isOver = isGone(error) || error instanceof URIError;
    say(isOver ? TERMINAL_IS_OVER : `The terminal cannot be shown: ${error.message}.`, "stop");
  }
}

// Shows that part, as if somebody had gone there on the page.
function openPart(part) {
  if (!canRun) return;
  if (part) location.hash = part;
  else if (location.hash) mayLeave(goToList);
}

// What an admin should look at. It only says what there is: a machine that
// nobody here knows may well be somebody's.
function attentionOf(platforms, systems) {
  const named = new Map(systems.map(({ id, name, owner }) => [id, `${name} (${owner.label})`]));
  const found = [];
  for (const { name, unreachable_since, unreachable_node, unknown_guests, out_of_sight, without_tags, ...more } of platforms) {
    const isAws = more.kind === "aws";
    if (unreachable_since) {
      const what = unreachable_node ? `Its node ${unreachable_node}` : isAws ? "AWS" : "Proxmox";
      found.push(`${name}: ${what} has not answered as it should since ${moment(unreachable_since)}.`);
    }
    if (isAws) found.push(...unknownAtAws(more, named).map(([what, advice]) => `${name}: ${what} ${advice}`));
    if (isAws) found.push(...ofSystemsAtAws(more, named).map(([what, advice]) => `${name}: ${what} ${advice}`));
    for (const guest of unknown_guests ?? []) {
      const what = guest.name ? `${guest.vmid} (${guest.name})` : guest.vmid;
      const why = guest.reason ? `: ${guest.reason}` : "";
      found.push(`${name}: no system here has the VM ${what}${why}. It may be somebody's.`);
    }
    for (const { system, vmid } of out_of_sight ?? []) {
      found.push(
        `${name}: the VM ${vmid} of ${named.get(system) ?? "a system"} cannot be seen. The token may have lost its rights, or the VM is no longer in the pool.`,
      );
    }
    for (const { system, vmid } of without_tags ?? []) {
      found.push(
        `${name}: the VM ${vmid} of ${named.get(system) ?? "a system"} does not have all of its tags. The service does nothing to it until they are back.`,
      );
    }
  }
  for (const { id, leftovers, unknown_disks, lock, vmid } of systems) {
    for (const [what, advice] of aboutLock(lock, vmid)) found.push(`${named.get(id)}: ${what} ${advice}`);
    for (const { volume, since, error } of leftovers ?? []) {
      const why = error ? ` The last try failed: ${sentence(error)}` : "";
      found.push(
        `${named.get(id)}: since ${moment(since)} the disk ${volume} is left of a rebuild. The service destroys it by itself, and the system can be used meanwhile.${why}`,
      );
    }
    for (const { slot, volume } of unknown_disks ?? []) {
      const which = volume ? `the disk ${volume}` : "a disk";
      const cannot = /^unused\d+$/.test(slot) ? "rebuilt or deleted" : "started, rebuilt or deleted";
      found.push(
        `${named.get(id)}: its VM has ${which} in ${slot}, which the service does not know and does not touch. Somebody has to look whose it is. Until then the system cannot be ${cannot}.`,
      );
    }
  }
  return found;
}

async function addAttention(place, mine) {
  try {
    const me = await ask("/api/me");
    if (!me?.is_admin) return;
    // Once only: these count as use of the session.
    const [platforms, systems] = await Promise.all([ask("/api/platforms"), ask("/api/admin/systems")]);
    if (listing !== mine || !platforms || !systems) return;
    const found = attentionOf(platforms, systems);
    if (found.length === 0) return;
    noteMoves(() => {
      const section = added(place, "section", "", "attention");
      added(section, "h2", "For administrators: this needs a look");
      const list = added(section, "ul", "");
      for (const text of found) added(list, "li", text);
    });
  } catch (error) {
    if (listing !== mine) return;
    noteMoves(() => added(place, "p", `Whether a platform needs attention is not known: ${error.message}.`, "none"));
  }
}

// Which part is shown

// Leaves what was shown. What is made for the new part has to belong to what
// this returns, or is dropped.
function begin(title, isList = false) {
  leave();
  // It is not that terminal's tab any more.
  if (window.name.startsWith(TAB)) window.name = "";
  const mine = {};
  listing = mine;
  showAgents();
  following = null;
  continuations.clear();
  clearTimeout(nextLook);
  // A question about something that is left.
  document.querySelector("dialog[open]")?.close();
  drafts = [];
  element("title").textContent = title;
  element("place").textContent = "";
  element("list").textContent = isList ? "Refresh" : "All systems";
  element("new").hidden = true;
  setTitle(title);
  element("sign-in").hidden = true;
  element("systems").replaceChildren();
  return mine;
}

function goToList() {
  if (location.hash) history.pushState(null, "", location.pathname);
  const list = showList();
  // After a question that was closed has given the focus back.
  element("title").focus();
  return list;
}

function go(hash, isInstead = false) {
  if (isInstead) history.replaceState(null, "", hash);
  else history.pushState(null, "", hash);
  const shown = showPart();
  element("title").focus();
  return shown;
}

function showPart() {
  const part = location.hash.slice(1);
  if (part === "backends") return showBackends();
  if (part.startsWith("backend=")) return showBackend({ id: part.slice("backend=".length) });
  if (part.startsWith("new-backend=")) return showBackend({ key: part.slice("new-backend=".length) });
  if (part === "settings") return showMySettings();
  if (isPartWithVariables(part)) return showMyVariables(part);
  if (isPartWithNotes(part)) return showMyNotes(part);
  if (part === "aloud") return showAloud();
  if (part.startsWith("terminal=")) return showTerminal(part);
  if (part.startsWith("files=")) return showFiles(part);
  if (part === "new") return showCreation();
  if (part.startsWith("system=")) return showSettings(part.slice("system=".length));
  return showList();
}

element("list").addEventListener("click", () =>
  mayLeave(() => {
    if (location.hash) history.pushState(null, "", location.pathname);
    showList();
  }),
);
// The address of what is shown, while it is being left: `listing` says what that is.
let left = null;
// The address may be that of what was to come. It goes with what is shown, but only once
// that stays: it would be one more step on the way back.
function stayHere() {
  if (left?.listing === listing) history.pushState(stepOfFiles(), "", left.url);
  left = null;
}
window.addEventListener("hashchange", ({ oldURL, newURL }) => {
  if (hasStayedInFiles(newURL)) return;
  let isHere = false;
  const go = () => {
    if (isHere) history.pushState(null, "", newURL);
    showPart();
    element("title").focus();
  };
  if (!hasDraft()) return go();
  if (left?.listing !== listing) left = { listing, url: oldURL };
  // Somebody has come back before it was left.
  if (left.url === newURL) return (leaving = left = null);
  const stay = () => {
    isHere = true;
    stayHere();
  };
  // It is being asked already, or something else is.
  if (document.querySelector("dialog[open]")) return stay();
  mayLeave(go, stay);
});
window.addEventListener("beforeunload", (event) => {
  if (!hasDraft()) return;
  // Nobody would hear that it was not saved, so the browser asks all the same.
  sendDrafts();
  event.preventDefault();
});
// The provider brings one back to the page without the part of the address that
// says what was shown. Only this tab keeps it, and only until then.
const BACK = "back";
element("sign-in").addEventListener("click", (event) => {
  // This tab stays where it is.
  if (isForBrowser(event)) return;
  const { currentTarget } = event;
  const isTyping = hasDraft() || element("systems").querySelector(".new-terminal:not([hidden])");
  currentTarget.target = isTyping ? "_blank" : "";
  if (!isTyping) ifItCan(() => sessionStorage.setItem(BACK, location.hash));
});
function takeBack() {
  const back = ifItCan(() => sessionStorage.getItem(BACK));
  ifItCan(() => sessionStorage.removeItem(BACK));
  if (back && !location.hash) history.replaceState(null, "", back);
}
element("reload").addEventListener("click", () => location.reload());
document.addEventListener("visibilitychange", () => {
  if (document.hidden) return clearTimeout(nextLook);
  lookAgain();
  listOpenedAgain();
});

// A browser may keep the page as it is, to go back to it. Another tab may have signed out.
for (const kind of ["pagehide", "signedout"]) {
  window.addEventListener(kind, () => {
    for (const field of secretFields()) {
      if (kind === "signedout") sayWhyEmptied(field);
      emptySecret(field);
    }
  });
}

// Signed in again in another window, and this one was seen all the time.
for (const kind of ["focus", "cameback"]) {
  window.addEventListener(kind, () => {
    if (isSignedOut()) isAtTerminal() ? comeBack() : lookAgain();
  });
}

// Whether each of the other scripts is there: terminal.js is, or nothing of this
// one would have run up to here. If one is missing, the sentence in the page
// stays, with its button.
const canRun =
  typeof Terminal === "function" &&
  typeof FitAddon === "object" &&
  typeof addSettings === "function" &&
  typeof addSnapshots === "function" &&
  typeof addUpdates === "function" &&
  typeof addBackendChoice === "function" &&
  typeof addModeChoice === "function" &&
  typeof showMyVariables === "function" &&
  typeof showMyNotes === "function" &&
  typeof askForAddress === "function" &&
  typeof listenForPages === "function" &&
  typeof addPorts === "function" &&
  typeof showFiles === "function" &&
  typeof addUploads === "function" &&
  typeof addEditor === "function" &&
  typeof addCopies === "function" &&
  typeof addOverview === "function" &&
  typeof addDevice === "function" &&
  typeof startWriting === "function" &&
  typeof scrollTerminal === "function" &&
  typeof startDictating === "function" &&
  typeof showAloud === "function" &&
  typeof setTitle === "function";
// Whatever a tab leads to later must not get at the page that opened it.
window.opener = null;
if (canRun) {
  takeBack();
  showPart();
  // For the title, on the other parts too.
  if (!agentLook) needsAgents() ? askForAgents() : planAgents();
  listen();
}
if (canRun && element("account").dataset.isReady) element("broken").remove();
