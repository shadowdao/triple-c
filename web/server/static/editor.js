"use strict";

// The editor of a system: a link to it, and whether it runs. That is asked when the system is
// shown and when somebody comes back to this page, and never again and again.
// As in the other scripts, all that comes from the service is put into the page as text only.

const RUNS =
  "The editor runs. It ends an hour after its last tab is closed, with the programs in its terminals. If a tab of it says that it has lost its connection, do not reload that tab: open the editor here once more, and the tab goes on by itself.";

const SILENT = "The editor runs and does not answer at the moment: the system may be busy. Opening it waits for it.";
const STILL_RUNS =
  "It still runs, with the programs in its terminals, but nobody can open it. It ends an hour after its last tab was closed, or with “Stop editor”.";

// Adds it to the place of a system. Returns what shows it if it `isThere`.
function addEditor(place, { id, name }) {
  const path = `/api/systems/${encodeURIComponent(id)}/editor`;
  const mine = listing;
  const part = added(place, "div", "", "editor");
  part.hidden = true;
  const actions = added(part, "div", "", "actions");
  // An ordinary link, which no blocker of windows stops.
  const link = added(actions, "a", "Open editor", "button");
  link.href = `/editor#${encodeURIComponent(id)}`;
  link.target = "_blank";
  link.rel = "noopener";
  link.ariaLabel = `Open editor of ${name}`;
  const stop = addedButton(actions, "Stop editor", "", () =>
    confirmFirst({
      title: `Stop the editor of ${name}?`,
      texts: ["The programs in its terminals end too. What was typed and not saved is in its open tabs only: save it there first."],
      action: "Stop it",
      doing: "Stopping",
      run: async () => {
        const answer = await change("DELETE", path);
        if (answer) look();
        return answer;
      },
    }),
  );
  stop.ariaLabel = `Stop editor of ${name}`;
  stop.hidden = true;
  const state = added(part, "p", "", "none");
  state.role = "status";

  let isThere = false;
  let looks = 0;
  const look = async () => {
    looks += 1;
    const number = looks;
    let found = null;
    try {
      found = await ask(path);
    } catch {
      // The link says why, once somebody wants the editor.
    }
    if (listing !== mine || number !== looks || !found) return;
    link.hidden = !found.allowed;
    const doing = found.editor?.state ?? "none";
    const isOn = ["running", "silent", "installing", "extension", "starting"].includes(doing);
    if (!isOn && stop === document.activeElement) link.focus();
    stop.hidden = !isOn;
    const isThereNow = doing === "running" || doing === "silent";
    const said = { running: RUNS, silent: SILENT }[doing] ?? (isOn ? "The editor is being opened." : "");
    setText(state, found.allowed ? said : `${sentence(found.reason)}${isThereNow ? ` ${STILL_RUNS}` : ""}`);
  };
  const comeBack = () => {
    // Gone with its system.
    if (listing !== mine) return document.removeEventListener("visibilitychange", comeBack);
    return isThere && !document.hidden && look();
  };
  document.addEventListener("visibilitychange", comeBack);
  return (is) => {
    if (is === isThere) return;
    isThere = is;
    part.hidden = !is;
    if (is) look();
  };
}
