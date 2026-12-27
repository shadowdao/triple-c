"use strict";

// The updates of one system: whether some wait, what becomes of them, and "Update now".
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

// What there is to say about the updates, in one sentence or two.
function whatWaits({ is_up_to_date, waiting, security, needs_restart, checked_at }) {
  if (!checked_at) {
    return "Whether there are updates is not known yet. The service asks each system once a day while it is running.";
  }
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

// `parts.system` is as it was seen last. Returns what shows them as they are.
function addUpdates(place, path, parts) {
  const part = addPart(place, "Updates", [
    "New versions of the software in your system, for example to close security holes.",
    "Your files stay as they are.",
  ]);
  const doing = added(part, "p", "", "done");
  doing.role = "status";
  const what = added(part, "p", "", "title");
  const failed = added(part, "p", "", "problem");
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
  const about = added(part, "p", "With a snapshot you can go back to how the system is now, if something does not work after the update.", "hint");
  const problem = addProblem(part);

  const show = () => {
    const { system } = parts;
    const { updates, state } = system;
    // One that was never ready has nothing to update.
    const wasReady = !["creating", "deleting"].includes(state) && (state !== "failed" || system.is_between);
    part.parentElement.hidden = !updates || !wasReady;
    if (part.parentElement.hidden) return;
    const { checked_at, updated_at, failure, terminals_ended, kept_back, held, job } = updates;
    setText(doing, job ? updateGoesOn(updates) : "");
    setText(what, job ? "" : whatWaits(updates));
    setText(failed, failure && !job ? `${failure.text} (${moment(failure.at)})` : "");
    const ended = updated_at && terminals_ended ? ` ${terminals_ended === 1 ? "1 terminal" : `${terminals_ended} terminals`} ended for the last update.` : "";
    const times = [
      checked_at && `The system was last asked ${ageOf(checked_at)}, and this is what it says.`,
      updated_at && `It was last known to be up to date on ${moment(updated_at)}.`,
    ];
    setText(when, `${times.filter(Boolean).join(" ")}${ended}`);
    const stays = [
      kept_back > 0 && `${updatesInWords(kept_back)} ${kept_back === 1 ? "is" : "are"} given out by Ubuntu bit by bit, and ${kept_back === 1 ? "comes" : "come"} later by itself.`,
      held > 0 && `${updatesInWords(held)} ${held === 1 ? "is" : "are"} left out because somebody has set that in the system.`,
    ];
    setText(stay, stays.filter(Boolean).join(" "));
    const whyNot = job ? "" : whyNoUpdate(system);
    setText(why, whyNot);
    const focused = [now, first].includes(document.activeElement);
    actions.hidden = Boolean(job);
    // One that is disabled would lose the focus.
    now.ariaDisabled = whyNot ? "true" : null;
    const canTake = Boolean(system.snapshots) && whyNoMore(system) === "" && !whyNot;
    first.hidden = !canTake || Boolean(job);
    about.hidden = first.hidden;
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
      names.length > 0 ? ending : terminals ? "No terminal is open. Whatever else runs in the system ends." : "All its terminals end, with what runs in them.",
      "They end once all is downloaded. Then the updates are installed, and the system starts anew. This usually takes some minutes, and the system cannot be used meanwhile.",
      "Once installing has begun it is not interrupted. It goes on if you close this page.",
      "Your files are kept.",
    ],
    action: "Update now",
    doing: "Asking",
    run: () => change("POST", `${path}/update`),
  });
}
