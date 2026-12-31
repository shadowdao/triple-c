"use strict";

// Copies of projects from the desktop app into a system. The API calls them moves: see
// `src/moves.rs`. What there is of them is asked when a system is shown and when somebody
// comes back to this page, and again and again only while something is under way.
//
// The line with the code is in the dialog that shows it, and nowhere else.
// As in the other scripts, all that comes from the service is put into the page as text only.

// How often it is looked at while something goes on, and while nothing seems to.
const COPY_SOON = 3 * 1000;
const COPY_LATER = 30 * 1000;
// After so many looks at which nothing was new, there is no hurry.
const COPY_CALM = 40;
// The service notes once a minute that the app was there.
const QUIET = 3 * 60 * 1000;
// `CODE_LASTS` in the service, which says it too: this is for when it cannot be asked.
const CODE_LASTS = 10 * 60 * 1000;
const DAY = 24 * 3600 * 1000;
// So many rows of a group are shown at first.
const MOST_ROWS = 100;
// A system that never comes to the end of its list is not asked for ever.
const MOST_PAGES = 2000;
// Those that nobody wants to see in the list any more, by ID, in this browser.
const HIDDEN_COPIES = "hidden-copies";
const MOST_HIDDEN = 200;
// So long without a new step, and it does not only take long.
const STANDS_STILL = 60 * 60 * 1000;

const THE_APP = "In Triple-C on your computer, open the menu of the project and press “Copy to Triple-C Web”.";
const GIVE_TO_NOBODY =
  "Give it to nobody. Whoever has it can put files into this system, and some of them can run something there later.";
const UNTOUCHED = "The project on the computer stays as it is.";

// Why something went wrong in the system, by the word for it.
const FAULTS = new Map([
  ["usage", "The system did not understand what it was asked. An administrator can look whether the service is up to date."],
  ["old-python", "Python in this system is too old for it. Rebuild the system in its settings, which keeps its files."],
  ["wrong-user", "It did not run as the user that it has to run as in the system."],
  ["other-format", "The app sends it in a form that this service does not know. One of the two is too old: update the app, or ask an administrator."],
  ["no-move", "The system does not know this copy."],
  ["other-move", "The system still has another copy that is not finished."],
  ["wrong-state", "The system is at another step of this copy than the service."],
  ["busy", "The system was still at work on the step before."],
  ["cancelled", "It was cancelled in the system."],
  ["no-room", "There is not enough room in the system."],
  ["incomplete", "Something is missing of what the app has sent."],
  ["damaged", "What came is damaged."],
  ["refused", "The system did not take what came: something in it is not allowed in a copy."],
  ["too-much", "More came than the app had announced."],
  ["failed", "The system could not do it."],
  ["cut-off", "It was cut off again and again, such as by restarts of the system."],
  ["gone", "The system does not know this copy any more, such as after going back to a snapshot."],
  ["went-back", "The system has less of this copy than before, such as after going back to a snapshot."],
  ["unexpected", "The system did not answer in a way that can be understood."],
]);

// What a skill, an agent or a command brings that can run or allow something.
const BRINGS = new Map([
  ["hooks", "hooks, which run commands by themselves"],
  ["mcpServers", "MCP servers, which are programs that Claude starts"],
  ["permissionMode", "a permission mode of its own"],
  ["initialPrompt", "a prompt that it begins with by itself"],
  ["allowed-tools", "tools that Claude may use without asking"],
  ["commands", "commands that run as soon as it is used"],
  ["programs", "programs"],
  ["unclear", "something that could not be read for sure"],
]);

// What of the files of a project can run something by itself.
const RUNS_BY_ITSELF = new Map([
  ["claude-settings", "settings of Claude Code"],
  ["mcp", "MCP servers, which are programs that Claude starts"],
  ["vscode-tasks", "tasks of VS Code"],
  ["envrc", ".envrc, with commands that run when somebody enters the folder"],
  ["mise", "mise.toml, with commands that run when somebody enters the folder"],
  ["code-workspace", "a workspace of VS Code, with tasks or settings"],
  ["bare-repository", "a Git repository without files, whose settings can run something"],
  ["claude-skill", "a skill for Claude"],
  ["claude-agent", "an agent for Claude"],
  ["claude-command", "a command for Claude"],
]);

// What Git finds in a folder that is another thing than on the computer.
const DIFFERS = new Map([
  ["head", "the current commit"],
  ["branch", "the branch that is in use"],
  ["branches", "the branches"],
  ["stashes", "the stashes"],
  ["changed", "which files are changed"],
  ["new", "which files are new"],
  ["fsck", "something is damaged"],
  ["tie", "its tie to its repository"],
  ["git", "Git could not look"],
  ["memory", "Git needed too much memory"],
  ["time", "Git needed too long"],
]);

// Why the files of a folder came without their history.
const NO_HISTORY = new Map([
  ["index", "Git's list of files has a path in it that is not allowed"],
  ["replace", "it has commits that take the place of others"],
  ["git", "Git could not read it here"],
  ["memory", "Git needed too much memory"],
  ["time", "Git needed too long"],
  ["no-repository", "the history of the repository that it belongs to did not come"],
]);

// Why a folder is not in its place.
const NOT_PLACED = new Map([
  ["damaged", "It did not arrive whole."],
  ["in-the-way", "No name was free for it."],
  ["no-repository", "The repository that it belongs to could not be put into its place."],
  ["lost", "Somebody removed it here before it had its place."],
  ["unknown", "The system does not know what became of it. Look in this folder yourself: what is there is yours, and stays."],
]);

// Why something of the files stayed when the copy was taken back.
const STAYED = new Map([
  ["in-use", "It stayed, because a program is working in it. Close its terminals, then take it back once more."],
  ["changed", "It stayed, because something in it was changed, added or removed."],
  ["borrowed", "It stayed, because another repository uses its history."],
  ["unsure", "It stayed, because it could not be found out whether something was changed. You can try once more."],
]);

const LEFT = new Map([
  ["other", "Another one of this name is here, and stays as it is."],
  ["left-out", "There are notes here already, and it was chosen in the app to leave these out."],
  ["in-the-way", "Something else is in its place, and stays there."],
  ["no-conversation", "The conversation that it belongs to did not come."],
  ["damaged", "It is damaged."],
  ["repository", "With it, the whole workspace would become a Git repository."],
]);

// One, and several.
const THINGS = new Map([
  ["conversation", ["conversation", "conversations"]],
  ["memory", ["folder with Claude's notes", "folders with Claude's notes"]],
  ["plan", ["plan", "plans"]],
  ["skill", ["skill", "skills"]],
  ["agent", ["agent", "agents"]],
  ["command", ["command", "commands"]],
  ["instructions", ["file with instructions", "files with instructions"]],
  ["folder", ["folder of the project", "folders of the project"]],
  ["file", ["file beside the folders", "files beside the folders"]],
]);
const isOfProject = ({ kind }) => kind === "folder" || kind === "file";

const inOne = (texts) => new Intl.ListFormat("en").format(texts);
const severalOf = (count, [one, several]) => `${count.toLocaleString("en")} ${count === 1 ? one : several}`;

// Of files, as they are for people.
function amount(bytes) {
  const units = ["KB", "MB", "GB"];
  let [value, at] = [bytes / 1024, 0];
  while (value >= 1000 && at < 2) [value, at] = [value / 1024, at + 1];
  return `${value >= 10 || at === 0 ? Math.ceil(value) : value.toFixed(1)} ${units[at]}`;
}

// What of a copy has this status, such as "7 conversations and 1 plan". Empty if nothing.
function thingsWith(placed, status) {
  const found = [...THINGS].map(([kind, names]) => [placed.counts?.[kind]?.[status] ?? 0, names]);
  return inOne(found.filter(([count]) => count > 0).map(([count, names]) => severalOf(count, names)));
}

// Some of it may be in its place and the rest not, until this is over.
const isHalfPlaced = (copy) => copy.is_placing && !copy.placed && !copy.back;
const isStuck = (copy) => isHalfPlaced(copy) && Boolean(copy.failure);
const isComing = (copy) => copy.state === "waiting" || copy.state === "open" || Boolean(copy.work) || isHalfPlaced(copy);
// Whether files of the project have come, or could not get their place.
const hasFiles = ({ placed }) => Boolean(placed?.counts?.folder || placed?.counts?.file);
const isQuiet = ({ used_at }, now) => now - new Date(used_at) > QUIET;
// Whether something went wrong that somebody can do something about, or that is still tried.
// That it had failed once is kept also of one that has ended since.
const isInTrouble = (copy) =>
  Boolean(copy.failure) &&
  !copy.back &&
  (copy.failure.work === "take-back" ? copy.failure.error !== "gone" : copy.state === "open" || isHalfPlaced(copy));

// The system knew nothing of it any more when it was to be placed. All else that can be wrong
// then is either before anything has its place, or leaves it half placed.
const isLost = ({ failure }) => failure?.work === "place" && failure.error === "gone";

function hiddenCopies() {
  try {
    const found = JSON.parse(localStorage.getItem(HIDDEN_COPIES));
    return Array.isArray(found) ? found : [];
  } catch {
    return [];
  }
}
const hideCopy = (id) => ifItCan(() => localStorage.setItem(HIDDEN_COPIES, JSON.stringify([id, ...hiddenCopies()].slice(0, MOST_HIDDEN))));

// Whether something may happen within seconds.
function isGoingOn(copy, { now, trouble }) {
  if (!isComing(copy) || copy.failure || trouble || (copy.placed && !copy.work)) return false;
  return copy.state === "waiting" || Boolean(copy.work) || !isQuiet(copy, new Date(now));
}

const DISKS = new Map([
  ["home", "There is not enough room on the disk with the home folder of the system."],
  ["workspace", "There is not enough room on the disk with the projects of the system."],
]);

function whyItFailed({ error, needed, free, disk }) {
  const text = (error === "no-room" && DISKS.get(disk)) || (FAULTS.get(error) ?? "The system could not do it.");
  if (error !== "no-room") return text;
  const room = needed ? `${amount(needed)} are needed, and ${amount(free ?? 0)} are free.` : "";
  return `${text} ${room} Delete what you do not need any more, in a terminal.`.replace("  ", " ");
}

// How far each was when it last did something, since this page is open.
const lastSteps = new Map();

// What there is to say of how much is done: only that it goes on, since nobody knows how much
// there will be. Only a copy with files of the project says it.
function howItGoesOn({ id, steps, work }, now) {
  if (steps === undefined) {
    lastSteps.delete(id);
    return null;
  }
  const last = lastSteps.get(id);
  if (last?.steps !== steps || last.work !== work) lastSteps.set(id, { steps, work, since: now });
  else if (now - last.since >= STANDS_STILL) {
    return "Nothing has happened for about an hour. Restarting the system helps then: what has come is kept, and it goes on by itself.";
  }
  return `${severalOf(steps, ["step", "steps"])} so far. Git checks the folders, which can take long with a large repository.`;
}

// Says how a copy is: a title, sentences, what the system says of a failure, and what can be
// done: `show`, `again` (placing it), `back` (taking it back) or `cancel`.
function describeCopy(copy, { now: at, trouble }) {
  const { state, work, failure, placed, back, until, is_placing } = copy;
  const now = new Date(at);
  const is = (title, texts, can = {}) => ({
    title,
    texts: texts.filter(Boolean),
    said: failure?.why ?? "",
    can,
    isBad: isInTrouble(copy),
  });
  const goesOn = !trouble && work && howItGoesOn(copy, now);
  const waits = trouble && `This waits: ${sentence(trouble.error)}`;
  if (back) {
    const gone = back.removed > 0 ? `${severalOf(back.removed, ["file was", "files were"])} removed.` : "There was nothing to remove.";
    const stays =
      back.stayed > 0 &&
      (copy.can_take_back_again
        ? `${severalOf(back.stayed, ["thing stays", "things stay"])}.`
        : `${severalOf(back.stayed, ["thing stays, because it was", "things stay, because they were"])} changed since.`);
    const unknown = back.unknown > 0 && `It is not known what became of ${severalOf(back.unknown, ["more", "more"])}. Whatever of that is here stays.`;
    const again = copy.can_take_back_again && "“Show what came” says why. You can take it back once more.";
    if (work === "take-back") return is("The copy is being taken back once more", [waits, goesOn, "It goes on if you close this page."]);
    return is("A copy was taken back", [gone, stays, unknown, again], { show: Boolean(placed), back: Boolean(copy.can_take_back_again) });
  }
  if (failure?.work === "take-back") {
    const isOver = failure.error === "gone";
    const next = isOver
      ? "It cannot be taken back any more. What is here of it stays."
      : work
        ? "It is tried again once an hour by itself."
        : "What is here of it stays until you try again.";
    return is("The copy could not be taken back", [whyItFailed(failure), next], { back: !isOver, show: Boolean(placed) && !isOver });
  }
  if (work === "take-back") return is("The copy is being taken back", [waits, goesOn, "It goes on if you close this page."]);
  if (placed) {
    const [came, same, kept, failed] = ["placed", "same", "kept", "failed"].map((status) => thingsWith(placed, status));
    return is(
      "A project was copied here",
      [
        came ? `It has brought ${came}.` : "It has brought nothing new.",
        same && `Here already, and the same: ${same}.`,
        kept && `Left as it was here: ${kept}.`,
        failed && `${failed} could not be put into place. “Show what came” says why.`,
        "What you do here from now on does not show up on the computer, nor the other way round.",
      ],
      { show: true, back: true },
    );
  }
  if (state === "waiting") {
    const time = new Date(until).toLocaleTimeString([], { timeStyle: "short" });
    return is("A code waits for the desktop app", [`It is good until ${time}, and only once. If you do not have it any more, get a new one.`], { cancel: true });
  }
  if (is_placing) {
    if (!failure) {
      const how = "It goes on without the app too, and if you close this page. It is too late to cancel it. You can take it back afterwards.";
      return is("The project is being put into its place", [waits, goesOn, how]);
    }
    return is(
      "The copy could not be put into its place",
      [
        whyItFailed(failure),
        "Some of it may be in its place already. Try again, or take back what there is of it.",
        state !== "open" && "It is also tried again once an hour by itself.",
      ],
      { again: true, back: true },
    );
  }
  if (state === "open") {
    const last = moment(until);
    if (failure) {
      const next = "The app can try this again. If that does not help, cancel the copy and begin another.";
      return is("The copy cannot go on", [whyItFailed(failure), next], { cancel: true });
    }
    // Not of how much: that is only known before it is packed, which is many times as much.
    const come = copy.arrived > 0 ? `${amount(copy.arrived)} have come so far.` : "Nothing has come yet.";
    if (copy.files === null && !work) {
      const lost = `The app has signed in on ${moment(copy.started_at)} and has not said since what it copies. If it does not know of this copy, cancel it here and get a new code. Otherwise go on in the app, before ${last}.`;
      if (isQuiet(copy, now)) return is("A copy has not begun", [waits, lost], { cancel: true });
      return is("The app has signed in", [waits, "It says next what it copies."], { cancel: true });
    }
    if (work) return is("A project is being copied here", [waits, come, !waits && "The system unpacks and checks what has come."], { cancel: true });
    if (isQuiet(copy, now)) {
      const next = `The app was last here on ${moment(copy.used_at)}. Go on in the app, before ${last}. What has come stays until then.`;
      return is("A copy has stopped half way", [waits, come, next], { cancel: true });
    }
    return is("A project is being copied here", [waits, come, !waits && "Keep Triple-C open on your computer."], { cancel: true });
  }
  const nothing = isLost(copy)
    ? `${whyItFailed(failure)} So nobody can tell whether some of it was put into its place. If so, it stays there.`
    : "Nothing of it was put into its place.";
  const before = failure && !isLost(copy) && `Before that it could not go on. ${whyItFailed(failure)}`;
  if (state === "cancelled") return is("A copy was cancelled", [nothing, before]);
  const ended = "The app did not go on in time, or the system or its owner was shut out meanwhile.";
  return is("A copy has ended before it was finished", [ended, nothing, before]);
}

// How a copy is, in words. What is there stays there: a button must not change under a
// click, only because more has come.
function addCopyWords(place) {
  const title = added(place, "p", "", "copy-title");
  const texts = added(place, "div", "", "copy-texts");
  const about = added(place, "p", "What the system says:", "hint");
  const said = added(place, "p", "", "said");
  about.hidden = said.hidden = true;
  return (words) => {
    setText(title, words.title);
    title.classList.toggle("is-bad", words.isBad);
    words.texts.forEach((text, at) => setText(texts.children[at] ?? added(texts, "p", ""), text));
    while (texts.children.length > words.texts.length) texts.lastChild.remove();
    about.hidden = said.hidden = !words.said;
    setText(said, words.said);
  };
}

// What there is of copies into a system, and who wants to know.
function watchCopies(path) {
  const mine = listing;
  const told = new Set();
  let [found, error] = [null, null];
  let [running, isMore, timer] = [null, false, 0];
  let [failures, same] = [0, 0];
  let [isThere, isConnected] = [false, false];
  const askNow = async () => {
    try {
      const answer = await ask(path);
      if (listing !== mine) return;
      if (!answer) return leave();
      const { now, ...before } = found ?? {};
      const { now: later, ...after } = answer;
      same = JSON.stringify(before) === JSON.stringify(after) ? same + 1 : 0;
      [found, error, failures] = [answer, null, 0];
    } catch (failure) {
      if (listing !== mine) return;
      error = failure;
      failures += 1;
    }
    for (const { tell } of told) tell();
  };
  // Nobody is signed in, or somebody else.
  const leave = () => {
    for (const { onLeave } of told) onLeave?.();
  };
  // Looks now. Resolves once something is known that was asked for after the call.
  const look = () => {
    clearTimeout(timer);
    isMore = true;
    running ??= (async () => {
      while (isMore && listing === mine) {
        isMore = false;
        await askNow();
      }
      running = null;
      plan();
    })();
    return running;
  };
  const plan = () => {
    clearTimeout(timer);
    if (listing !== mine || document.hidden || running) return;
    const waits = [...told].map(({ waitsFor }) => waitsFor?.()).filter(Boolean);
    // Also of a system that is away: a copy can end without it.
    const isWorthIt = isThere && (error || found?.moves.some(isComing));
    if (waits.length === 0 && !isWorthIt) return;
    const isLively = waits.length > 0 || (isConnected && found?.moves.some((copy) => isGoingOn(copy, found)));
    const isSoon = waits.includes("the app") || (same < COPY_CALM && isLively);
    const usual = isSoon ? COPY_SOON : COPY_LATER;
    const wait = failures > 0 ? Math.min(COPY_LATER, COPY_SOON * 2 ** failures) : usual;
    // Nothing is asked while the user is signed out.
    const goOn = () => {
      if (!isSignedOut()) return look();
      leave();
      plan();
    };
    timer = setTimeout(goOn, wait * (0.75 + Math.random() / 2));
  };
  const comeBack = () => {
    // Gone with its system.
    if (listing !== mine) return document.removeEventListener("visibilitychange", comeBack);
    if (document.hidden) return clearTimeout(timer);
    same = 0;
    if (isThere || told.size > 1) look();
  };
  document.addEventListener("visibilitychange", comeBack);
  return {
    look,
    now: () => found,
    error: () => error,
    // `waitsFor` says what somebody sits before it for, if so: "the app", which has to come
    // within minutes, or "more". `onLeave` is for when nobody is signed in any more. Returns
    // what ends it.
    listen: (tell, waitsFor = null, onLeave = null) => {
      const one = { tell, waitsFor, onLeave };
      told.add(one);
      return () => told.delete(one);
    },
    // Whether there can be any, and whether the system is connected.
    setThere: (isNow, isConnectedNow) => {
      const isNew = isNow && (!isThere || isConnectedNow !== isConnected);
      [isThere, isConnected] = [isNow, isConnectedNow];
      if (isNew) look();
    },
  };
}

// Adds them to a system below `above`, and the button for a new one to its `actions`. Returns
// what shows them as the system is now. In the list somebody can hide one, which is with the
// earlier ones in the settings of the system then.
function addCopies(above, actions, system, isInList) {
  const { id, name } = system;
  const path = `/api/systems/${encodeURIComponent(id)}/moves`;
  const watch = watchCopies(path);
  const button = addedButton(actions, "Copy a project here…", "wraps", () => askForCopy(system, path, watch, take));
  button.ariaLabel = `Copy a project here… Into ${name}`;
  button.hidden = true;

  const part = added(above.parentElement, "div", "", "copies");
  above.after(part);
  part.hidden = true;
  // Said when it changes, and not when the page is opened.
  const news = added(part, "p", "", "unheard");
  news.role = "status";
  const old = added(part, "p", "", "none");
  const whereTo = added(part, "p", "Hidden in this browser. It is still under “Earlier copies” in ", "hint");
  const toSettings = added(whereTo, "a", `the settings of ${name}`);
  toSettings.href = `#system=${encodeURIComponent(id)}`;
  whereTo.append(".");
  whereTo.hidden = true;
  const open = added(part, "div", "", "rows");
  const earlier = added(part, "details", "", "more");
  const summary = added(earlier, "summary", "");
  const closed = added(earlier, "div", "", "rows");
  const rows = new Map();
  let isConnected = false;
  // The one that was hidden last since the page was opened.
  let hiddenNow = null;

  const ofCopy = (copy) => `${path}/${encodeURIComponent(copy.id)}`;
  const run = (method, where) => async () => {
    try {
      const answer = await change(method, where);
      if (answer) await watch.look();
      return answer;
    } catch (error) {
      // It is another thing now than what is shown.
      if (error.status === 404 || error.status === 409) await watch.look();
      if (isGone(error)) error.message = "this copy has ended meanwhile";
      throw error;
    }
  };
  const cancel = (copy) =>
    confirmFirst({
      title: `Cancel the copy into ${name}?`,
      texts: [
        "What has come so far is removed from the system, and the app cannot go on with it.",
        isLost(copy)
          ? `Nobody can tell whether some of it was put into its place. If so, it stays there. ${UNTOUCHED}`
          : `Nothing was put into its place yet. ${UNTOUCHED}`,
      ],
      action: "Cancel the copy",
      // Two that say "Cancel" would mean opposite things.
      otherwise: "Let it go on",
      doing: "Cancelling",
      run: async () => {
        // The app may have gone on while this was read, and then it is not what was asked for.
        await watch.look();
        const by = watch.now()?.moves.find((one) => one.id === copy.id);
        if (by?.is_placing || by?.placed) {
          throw new Error("everything has come meanwhile and is put into its place. You can take it back after that");
        }
        return run("DELETE", ofCopy(copy))();
      },
    });
  // Takes a copy back, once somebody has read what that means.
  const take = (copy) => {
    const came = copy.placed && thingsWith(copy.placed, "placed");
    confirmFirst({
      title: `Take back what was copied into ${name}?`,
      texts: [
        came
          ? `This goes: of ${came}, all that nobody has changed since. So does the line about the notes in MEMORY.md.`
          : "This goes: whatever is in its place already and nobody has changed since.",
        "This stays: each conversation that was continued here, and whatever else was changed or added to.",
        hasFiles(copy) &&
          "A folder of the project goes only if nothing in it was changed, added or removed. Otherwise all of it stays. Close the terminals and programs that work in these folders first.",
        "A conversation that is open in Claude now goes too if nothing was written in it since the copy. Close it first, or write something in it if it is to stay.",
        `What was here before stays too. ${UNTOUCHED}`,
      ].filter(Boolean),
      action: "Take it back",
      doing: "Taking it back",
      isDanger: true,
      run: run("POST", `${ofCopy(copy)}/take-back`),
    });
  };

  const addRow = (first) => {
    const row = document.createElement("div");
    row.className = "copy";
    const show = addCopyWords(row);
    const since = added(row, "p", "", "hint");
    const buttons = added(row, "div", "", "actions");
    const problem = addProblem(row);
    let copy = first;
    // When a button last came to where another one was.
    let changedAt = -Infinity;
    const when = moment(first.created_at);
    const add = (key, text, onClick) => {
      const one = addedButton(buttons, text, "wraps", () => {
        if (!isTooSoon(one, changedAt)) onClick(one);
      });
      one.ariaLabel = `${text}. Copy into ${name} of ${when}`;
      one.hidden = true;
      return [key, one];
    };
    const all = new Map([
      add("show", "Show what came", () => showWhatCame(system, ofCopy(copy), isConnected)),
      add("again", "Try again", (one) => once(one, "Trying again", problem, "This was not done", run("POST", `${ofCopy(copy)}/place`), watch.look)),
      add("back", "Take back", () => take(copy)),
      add("cancel", "Cancel the copy", (one) => {
        if (copy.state !== "waiting") return cancel(copy);
        // Nothing is lost by it.
        once(one, "Withdrawing", problem, "The code was not withdrawn", run("DELETE", ofCopy(copy)), watch.look);
      }),
      add("hide", "Hide", () => {
        try {
          hideCopy(copy.id);
        } catch {
          problem.textContent = "It cannot be hidden, since this browser keeps nothing for this page.";
          return;
        }
        hiddenNow = copy.id;
        whereTo.hidden = false;
        noteMoves(draw);
        toSettings.focus();
      }),
    ]);
    const update = (now, words) => {
      copy = now;
      show(words);
      // A code has no use for the time at which it was made.
      setText(since, now.state === "waiting" ? "" : `Begun on ${moment(now.started_at ?? now.created_at)}.`);
      const had = [...all.values()].find((one) => one === document.activeElement);
      const before = [...all.values()].map((one) => one.hidden).join();
      const can = { ...words.can, hide: isInList && !isComing(copy) && !isInTrouble(copy) };
      for (const [key, one] of all) one.hidden = !can[key];
      const end = all.get("cancel");
      const label = now.state === "waiting" ? "Withdraw the code" : "Cancel the copy";
      if (end.ariaDisabled !== "true" && end.textContent !== label) {
        end.textContent = label;
        end.ariaLabel = `${label}. Copy into ${name} of ${when}`;
      }
      if (before !== [...all.values()].map((one) => one.hidden).join()) changedAt = performance.now();
      if (had?.hidden) ([...all.values()].find((one) => !one.hidden) ?? element("title")).focus();
    };
    return { row, update };
  };

  const isAway = (copy, hidden) => isInList && hidden.includes(copy.id) && !isComing(copy) && !isInTrouble(copy);
  const isOpen = (copy, index, now, hidden) => {
    if (isComing(copy) || isInTrouble(copy)) return true;
    return index === 0 && !hidden.includes(copy.id) && now - new Date(copy.ended_at ?? copy.created_at) < DAY;
  };
  let wasSaid = null;
  const draw = () => {
    const found = watch.now();
    if (!found) return;
    const error = watch.error();
    const now = new Date(found.now);
    const hidden = hiddenCopies();
    // Not said any longer than it is so.
    if (!whereTo.hidden && !found.moves.some((copy) => copy.id === hiddenNow && isAway(copy, hidden))) {
      if (whereTo.contains(document.activeElement)) (button.hidden ? element("title") : button).focus();
      whereTo.hidden = true;
    }
    const shownOnes = found.moves.filter((copy) => !isAway(copy, hidden));
    const has = shownOnes.length > 0;
    part.hidden = !has && whereTo.hidden;
    setText(old, error && has ? `What you see of copies may be old: ${error.message}. It is tried again.` : "");
    const ids = new Set(shownOnes.map((copy) => copy.id));
    for (const [id, { row }] of rows) {
      if (ids.has(id)) continue;
      if (row.contains(document.activeElement)) (button.hidden ? element("title") : button).focus();
      row.remove();
      rows.delete(id);
    }
    const counts = new Map([[open, 0], [closed, 0]]);
    let said = "";
    for (const copy of shownOnes) {
      const one = rows.get(copy.id) ?? addRow(copy);
      rows.set(copy.id, one);
      const words = describeCopy(copy, found);
      one.update(copy, words);
      const list = isOpen(copy, found.moves.indexOf(copy), now, hidden) ? open : closed;
      const at = counts.get(list);
      counts.set(list, at + 1);
      if (list.children[at] !== one.row) list.insertBefore(one.row, list.children[at] ?? null);
      if (list === open && !said) said = words.title;
    }
    earlier.hidden = counts.get(closed) === 0;
    setText(summary, `Earlier copies (${counts.get(closed)})`);
    if (wasSaid !== null && said !== wasSaid) setText(news, said && `${name}: ${said}.`);
    wasSaid = said;
  };
  watch.listen(() => noteMoves(draw));

  return (now, state) => {
    isConnected = Boolean(now.connected) && state === "running";
    if (!isConnected && button === document.activeElement) element("title").focus();
    button.hidden = !isConnected;
    watch.setThere(!["creating", "deleting", "failed"].includes(state), Boolean(now.connected));
  };
}

// The dialog that gets a code for the app and shows how the copy begins.
function askForCopy(system, path, watch, takeBack) {
  const mine = listing;
  const dialog = added(document.body, "dialog", "", "confirm copying");
  const heading = added(dialog, "h2", `Copy a project into ${system.name}`);
  dialog.ariaLabelledByElements = [heading];
  const knows = "Its conversations come, with Claude's notes, plans, and your own skills, agents and commands";
  const what = added(dialog, "p", "");
  const sayWhat = () => setText(what, `${knows}${watch.now()?.with_files ? ", and the folders of the project that you choose in the app." : ". Its files do not."} ${UNTOUCHED}`);
  sayWhat();
  const how = added(dialog, "div", "", "with-code");
  how.hidden = true;
  const steps = added(how, "ol", "");
  added(steps, "li", THE_APP);
  added(steps, "li", "Paste this line there:");
  const code = added(how, "code", "", "value");
  // One can scroll in it.
  code.tabIndex = 0;
  code.role = "textbox";
  code.ariaReadOnly = "true";
  code.ariaLabel = "Address and code";
  const lasts = added(how, "p", "", "hint");
  added(how, "p", GIVE_TO_NOBODY, "why");
  const note = added(dialog, "p", "", "none");
  note.role = "status";
  const words = added(dialog, "div", "", "copy");
  const showWords = addCopyWords(words);
  words.hidden = true;
  const actions = added(dialog, "div", "", "actions");
  const problem = addProblem(actions);

  // The ID of the copy that this is about, and whether its code still waits.
  let copyId = null;
  let isWaiting = false;
  // Whether the list had it: one that was asked for before does not.
  let isSeen = false;
  // Which one is in the way of a new one.
  let inTheWay = null;
  let isBusy = false;
  let shownAt = -Infinity;
  let ends = 0;

  // The code must not be on the page any longer than somebody needs it there.
  const forget = () => {
    clearTimeout(ends);
    isWaiting = false;
    code.textContent = "";
    how.hidden = true;
  };
  const isHere = () => listing === mine && dialog.open;
  const showButtons = (...shown) => {
    const had = buttons.find((one) => one === document.activeElement);
    const before = buttons.map((one) => one.hidden).join();
    for (const one of buttons) one.hidden = !shown.includes(one);
    if (before !== buttons.map((one) => one.hidden).join()) shownAt = performance.now();
    if (had?.hidden) close.focus();
  };
  const isOver = (text) => {
    forget();
    words.hidden = true;
    setText(note, text);
    showButtons(anew);
  };
  const draw = () => {
    if (!isHere()) return;
    const found = watch.now();
    sayWhat();
    if (isBusy || !found) return;
    if (inTheWay) return drawInTheWay(found);
    if (!copyId) return;
    const copy = found.moves.find(({ id }) => id === copyId);
    if (!copy) return isWaiting && isSeen && isOver("The code was not used in time, or was withdrawn. It is good for nothing now.");
    isSeen = true;
    if (copy.state === "waiting") return;
    if (isWaiting) forget();
    if (isStuck(copy)) {
      inTheWay = copyId;
      return drawInTheWay(found);
    }
    words.hidden = false;
    showWords(describeCopy(copy, found));
    setText(note, isComing(copy) && !copy.placed ? "You can close this. It is shown at the system how it goes on." : "");
    copy.placed && !copy.back ? showButtons(came) : showButtons();
  };
  // A copy that is not finished, and what can be done so that another one can begin.
  const drawInTheWay = (found) => {
    const copy = found.moves.find(({ id }) => id === inTheWay);
    const isInTheWay = copy && (copy.state === "open" || isHalfPlaced(copy));
    if (!isInTheWay) {
      const isHereNow = copy?.placed && !copy.back;
      return isOver(`The copy from before is not in the way any more${isHereNow ? ": its project was copied here" : ""}.`);
    }
    words.hidden = false;
    showWords(describeCopy(copy, found));
    const only = "Only one project can be copied into a system at a time.";
    if (isStuck(copy)) {
      setText(note, only);
      // Once taking back has begun, it cannot be placed any more.
      const { can } = describeCopy(copy, found);
      return showButtons(...[can.again && again, can.back && back].filter(Boolean));
    }
    if (copy.placed) {
      setText(note, "The app has not said yet that it knows this. If you get a new code now, all that came stays in its place.");
      setText(instead, "Get a new code");
      return showButtons(instead);
    }
    if (copy.is_placing) {
      setText(note, `${only} This one has to come to its end first.`);
      return showButtons();
    }
    setText(note, `${only} If you cancel this one, what has come of it is removed from the system. ${UNTOUCHED}`);
    setText(instead, "Cancel it and get a new code");
    showButtons(instead);
  };

  // Does `run`, which nobody can take back meanwhile.
  const doIt = async (text, failed, run) => {
    if (isBusy) return;
    isBusy = true;
    problem.textContent = "";
    setText(note, text);
    showButtons();
    try {
      await run();
    } catch (error) {
      if (!isHere()) return;
      setText(note, "");
      const isKnown = error.said ?? (error.isUnknown ? "It is not known whether this was done" : failed);
      problem.textContent = `${isKnown}: ${error.message}.`;
      showButtons(anew);
    } finally {
      isBusy = false;
      if (isHere()) draw();
    }
  };
  // Null if nobody is signed in, which is said then.
  const orSignIn = (answer) => {
    if (answer) return answer;
    if (!isHere()) return null;
    setText(note, "");
    askToSignIn(problem, `There is no code: ${whyNobody()}.`);
    showButtons(anew);
    return null;
  };
  const make = async () => {
    let made = null;
    try {
      made = orSignIn(await change("POST", path));
    } catch (error) {
      if (error.status !== 409) throw error;
      await watch.look();
      if (!isHere() || !findInTheWay()) throw error;
      return;
    }
    if (!made) return;
    // Nobody will see it, and it ends by itself.
    if (!isHere()) return watch.look();
    copyId = made.id;
    isSeen = false;
    isWaiting = true;
    code.textContent = made.line;
    ends = setTimeout(() => isWaiting && isOver("The code was not used in time. It is good for nothing now."), CODE_LASTS);
    const time = new Date(made.until).toLocaleTimeString([], { timeStyle: "short" });
    made = null;
    setText(lasts, `Good for 10 minutes, until ${time}, and only once. It is shown only here, and not again.`);
    words.hidden = true;
    how.hidden = false;
    setText(note, "Waiting for the app to sign in.");
    showButtons(copyLine);
    if (document.activeElement === close) copyLine.focus();
    watch.look();
  };
  const findInTheWay = () => {
    const found = watch.now()?.moves.find((copy) => copy.state === "open" || isHalfPlaced(copy));
    inTheWay = found?.id ?? null;
    return inTheWay;
  };
  const begin = () =>
    doIt("Getting a code.", "There is no code", async () => {
      copyId = null;
      forget();
      words.hidden = true;
      await watch.look();
      if (!isHere()) return;
      if (isSignedOut()) return orSignIn(null);
      if (watch.error()) throw watch.error();
      if (!findInTheWay()) await make();
    });
  const press = (run) => (event) => isTooSoon(event.currentTarget, shownAt) || run();

  const copyLine = addedButton(actions, "Copy the line", "primary", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      setText(note, "Copied. Now paste it into the app. This page waits for it to sign in.");
    } catch {
      getSelection().selectAllChildren(code);
      setText(note, "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.");
    }
  });
  const anew = addedButton(actions, "Get a new code", "wraps", press(begin));
  const instead = addedButton(
    actions,
    "",
    "wraps",
    press(() =>
      doIt("Ending the copy from before.", "The copy from before is still there", async () => {
        // Its app may have gone on while this was read, and then it is not what was asked for.
        const read = instead.textContent;
        await watch.look();
        if (!isHere()) return;
        if (isSignedOut()) return orSignIn(null);
        if (watch.error()) throw watch.error();
        const by = watch.now()?.moves.find(({ id }) => id === inTheWay);
        if (by && (by.is_placing || by.placed) && read !== "Get a new code") return;
        const answer = await change("DELETE", `${path}/${encodeURIComponent(inTheWay)}`).catch((error) => {
          // It has ended meanwhile.
          if (isGone(error)) return {};
          if (error.status !== 409) throw error;
          return watch.look().then(() => null);
        });
        if (!answer) return isSignedOut() ? orSignIn(null) : null;
        inTheWay = null;
        words.hidden = true;
        setText(note, "Getting a code.");
        try {
          await make();
        } catch (error) {
          const code = error.isUnknown ? "it is not known whether there is a new code" : "there is no new code";
          throw Object.assign(error, { said: `The copy from before has ended, but ${code}` });
        }
      }),
    ),
  );
  const again = addedButton(
    actions,
    "Try again",
    "",
    press(() =>
      doIt("Trying again.", "This was not done", async () => {
        orSignIn(await change("POST", `${path}/${encodeURIComponent(inTheWay)}/place`)) && (await watch.look());
      }),
    ),
  );
  const back = addedButton(
    actions,
    "Take back",
    "",
    press(() => {
      const copy = watch.now()?.moves.find(({ id }) => id === inTheWay);
      dialog.close();
      if (copy) takeBack(copy);
    }),
  );
  const came = addedButton(actions, "Show what came", "wraps", () => {
    dialog.close();
    showWhatCame(system, `${path}/${encodeURIComponent(copyId)}`, true);
  });
  const buttons = [copyLine, anew, instead, again, back, came];
  for (const one of buttons) one.hidden = true;
  const close = addedButton(actions, "Close", "", () => dialog.close());

  const waitsFor = () => {
    if (!isHere()) return null;
    if (isWaiting) return "the app";
    const copy = watch.now()?.moves.find(({ id }) => id === (inTheWay ?? copyId));
    return copy && isComing(copy) && !copy.placed ? "more" : null;
  };
  // A browser may keep the page as it is, to go back to it.
  const leaveIt = () => isWaiting && isOver("The line is not shown any more. If the app does not have it, get a new code.");
  for (const kind of ["pagehide", "signedout"]) window.addEventListener(kind, leaveIt);
  const stop = watch.listen(draw, waitsFor, leaveIt);
  // At once, however it is closed: what listens for "close" runs a little later.
  dialog.addEventListener("beforetoggle", ({ newState }) => newState === "closed" && forget());
  dialog.addEventListener("close", () => {
    forget();
    stop();
    for (const kind of ["pagehide", "signedout"]) window.removeEventListener(kind, leaveIt);
    dialog.remove();
    // The button that asked may be gone by now.
    if (document.activeElement === document.body) element("title").focus();
  });
  dialog.showModal();
  shownAt = performance.now();
  close.focus();
  begin();
}

// The groups of what came, by what somebody wants to know of it.
const isBrought = ({ status }) => status === "placed";
const GROUPS_THAT_CAME = [
  { title: "Taken back, and not here any more", has: ({ back }) => back === "removed" },
  {
    title: "These can run something",
    about: "Claude and other programs use them as if you had written them here. This is what was seen in them. It is no guarantee that there is nothing else.",
    has: (item) => isBrought(item) && (item.brings?.length > 0 || item.runs?.length > 0),
    isWhole: true,
  },
  { title: "Folders and files of the project", has: (item) => isBrought(item) && isOfProject(item) },
  { title: "Conversations", has: (item) => item.kind === "conversation" && ["placed", "same"].includes(item.status) },
  { title: "Claude's notes, and instructions", has: (item) => isBrought(item) && ["memory", "instructions"].includes(item.kind) },
  { title: "Plans, skills, agents and commands", has: isBrought },
  { title: "Left as it was here", has: ({ status }) => status === "kept" },
  { title: "Here already, and the same", has: ({ status }) => status === "same" },
  { title: "Could not be put into place", has: () => true },
];

// The same of a folder of the project, or of a file beside the folders.
function whatOfProject(item) {
  const { kind, status, why, to, files, bytes, repositories, git, filtered, differs, differs_more, history, runs, back, back_why, left, rest } = item;
  const said = [];
  if (status === "placed") {
    const parts = [severalOf(files, ["file", "files"]), amount(bytes)];
    if (repositories > 0) parts.push(severalOf(repositories, ["Git repository", "Git repositories"]));
    if (git?.branch) said.push([`${parts.join(", ")}, on the branch `, git.branch, "."]);
    else said.push(`${parts.join(", ")}.`);
  }
  if (runs?.length > 0) said.push(`It has ${inOne(runs.map((word) => RUNS_BY_ITSELF.get(word) ?? "something that this page does not know"))}.`);
  if (to && status === "placed" && why === "taken") said.push(["There was something of this name here, which stays as it is. So it is beside it, in ", to, "."]);
  if (to && status === "placed" && why === "differs") said.push(["Git finds something else in it than on the computer, so it is in ", to, ". Look at it before you go on with it."]);
  for (const { repository, what } of differs ?? []) said.push(["In ", repository, ` this is different: ${inOne(what.map((word) => DIFFERS.get(word) ?? "something else"))}.`]);
  if (differs_more > 0) said.push(`${severalOf(differs_more, ["more repository differs", "more repositories differ"])}.`);
  if (history) said.push(`Its files came without their Git history: ${NO_HISTORY.get(history) ?? "Git could not take it"}.`);
  if (filtered > 0) said.push(`${severalOf(filtered, ["file is", "files are"])} kept by Git LFS. If they are only short texts here, install git-lfs in the system.`);
  if (status === "kept") said.push(LEFT.get(why) ?? "What was here stays as it is.");
  if (status === "failed") said.push((kind === "folder" && NOT_PLACED.get(why)) || LEFT.get(why) || `The system could not put it there${/^[A-Z0-9]+$/.test(why ?? "") ? ` (${why})` : ""}.`);
  const where = to ?? item.name;
  if (back === "removed") said.push("It was taken back.");
  if (back === "gone") said.push("It was moved or removed before the copy was taken back.");
  if (back === "stayed") {
    const some = severalOf(left ?? 0, ["file is", "files are"]);
    if (back_why === "left") said.push([`Most of it was removed. ${some} still here, because of a change, in `, where, "."]);
    else if (back_why === "given-up") said.push([left ? `Taking it back did not come to its end. ${some} still here, in ` : "Taking it back did not come to its end. What is still here is in ", where, "."]);
    else said.push(STAYED.get(back_why) ?? "It stayed when the copy was taken back.");
  }
  if (rest) said.push(["Some files could not go back into their folder. They are in ", rest, ". Nobody removes them there."]);
  return said;
}

// Whether somebody should know of it, or do something about it.
const isToBeRead = (item) =>
  item.brings?.length > 0 ||
  item.pointer === false ||
  item.status === "failed" ||
  (isOfProject(item) && Boolean(item.runs?.length || item.to || item.differs?.length || item.history || item.back === "stayed" || item.rest));

function whatOf(item) {
  if (isOfProject(item)) return whatOfProject(item);
  const { kind, status, why, to, pointer, brings, about, back } = item;
  const said = [];
  if (brings?.length > 0) said.push(`It brings ${inOne(brings.map((word) => BRINGS.get(word) ?? "something that this page does not know"))}.`);
  if (kind === "memory" && to) said.push(["It is beside the notes that were here, in ", to, "."]);
  if (kind === "memory" && pointer === false) said.push("Claude does not know of it yet, since no line in MEMORY.md leads there. Tell Claude to read that folder, or to add such a line.");
  if (kind === "instructions" && to) said.push(["It is beside your own instructions, as ", to, ". Claude does not read it by itself: take over from it what you want to keep."]);
  if (status === "kept") said.push(LEFT.get(why) ?? "What was here stays as it is.");
  if (status === "same" && kind === "conversation") said.push("It was here already, and is the same.");
  if (status === "failed") said.push(LEFT.get(why) ?? `The system could not put it there${/^[A-Z0-9]+$/.test(why ?? "") ? ` (${why})` : ""}.`);
  if (back === "removed") said.push("It was taken back.");
  if (back === "stayed") said.push("It stayed when the copy was taken back, because it was changed.");
  if (about?.scripted) said.push("It is of a scheduled task or a program, and cannot be continued in a terminal.");
  return said;
}

// Shows what a copy has brought into a system, and what became of it.
function showWhatCame(system, path, isConnected) {
  const mine = listing;
  const dialog = added(document.body, "dialog", "", "confirm conversations came");
  const heading = added(dialog, "h2", `What was copied into ${system.name}`);
  dialog.ariaLabelledByElements = [heading];
  const note = added(dialog, "p", "", "none");
  note.role = "status";
  const place = added(dialog, "div", "", "groups");
  const actions = added(dialog, "div", "", "actions");
  const problem = addProblem(actions);
  let isBusy = false;
  // Says whether what is being created only waits for a backend that sleeps, and ends that.
  let stopWaiting = () => false;
  let shownAt = -Infinity;
  const items = [];
  let next = 0;
  let pages = 0;
  const isHere = () => listing === mine && dialog.open;

  const goOn = async (button, item) => {
    if (isBusy || isTooSoon(button, shownAt)) return;
    problem.textContent = "";
    const continuation = continuations.get(system.id);
    if (!continuation) {
      problem.textContent = `The terminals of ${system.name} are not shown yet. Try again in a moment.`;
      return;
    }
    isBusy = true;
    stopWaiting = continuation.stopWaiting;
    button.ariaDisabled = "true";
    setText(note, "Creating the terminal.");
    const conversation = item.name.split("/").pop();
    await continuation.continueIt(conversation, item.about?.title, problem, () => dialog.close(), async ({ status }) => {
      if (status !== 409) return;
      // It is open already, most likely: that terminal is what somebody wants.
      const found = await ask(`/api/systems/${encodeURIComponent(system.id)}/conversations`).catch(() => null);
      const terminal = found?.conversations.find(({ id }) => id === conversation)?.open?.terminal;
      if (!terminal || !isHere()) return;
      const lead = addedButton(button.parentElement, "Go to its terminal", "wraps", () => goToConversation(system, terminal, dialog));
      button.replaceWith(lead);
      shownAt = performance.now();
      lead.focus();
    });
    isBusy = false;
    button.ariaDisabled = null;
    if (note.textContent === "Creating the terminal.") setText(note, "");
  };

  const addItem = (list, item) => {
    const { kind, name, about, back } = item;
    const row = added(list, "li", "", "row came-row");
    const text = added(row, "div", "");
    const isTalk = kind === "conversation";
    const title = isTalk ? about?.title ?? "Without a title" : name;
    // Of these the group says it.
    if (!isTalk && !(isOfProject(item) && isBrought(item) && !item.runs?.length)) added(text, "span", `${isOfProject(item) ? kind : (THINGS.get(kind)?.[0] ?? kind)} `, "seen");
    added(text, "bdi", title, "title");
    if (isTalk && (about?.cwd || about?.last)) {
      const where = added(text, "p", "", "seen");
      if (about.cwd) added(where, "bdi", about.cwd);
      where.append(`${about.cwd && about.last ? ", " : ""}${about.last ? moment(about.last) : ""}`);
    }
    for (const said of whatOf(item)) {
      const line = added(text, "p", "", isToBeRead(item) ? "why" : "seen");
      if (typeof said === "string") line.textContent = said;
      else {
        const [before, path, after] = said;
        line.append(before);
        added(line, "bdi", path);
        line.append(after);
      }
    }
    const canGoOn = isConnected && isTalk && ["placed", "same"].includes(item.status) && back !== "removed" && !about?.scripted;
    if (!canGoOn) return;
    const button = addedButton(row, "Continue", "", () => goOn(button, item));
    button.ariaLabel = `Continue ${title}`;
  };

  const draw = () => {
    place.replaceChildren();
    const rest = [...items];
    for (const { title, about, has, isWhole } of GROUPS_THAT_CAME) {
      const mine = [];
      for (let at = 0; at < rest.length; ) has(rest[at]) ? mine.push(...rest.splice(at, 1)) : (at += 1);
      if (mine.length === 0) continue;
      const group = added(place, "section", "");
      added(group, "h3", `${title} (${mine.length})`);
      if (about) added(group, "p", about, "why");
      const list = added(group, "ul", "", "rows");
      // Safari does not take one without its dots for a list.
      list.role = "list";
      const addSome = (count) => {
        for (const item of mine.splice(0, count)) addItem(list, item);
      };
      // Whatever can run something is not kept back.
      addSome(isWhole ? Infinity : MOST_ROWS);
      if (mine.length === 0) continue;
      const more = addedButton(group, "", "", () => {
        const at = list.children.length;
        addSome(MOST_ROWS);
        // Before it goes, and the focus with it.
        const first = list.children[at];
        first.tabIndex = -1;
        first.focus();
        if (mine.length === 0) more.remove();
        else sayMore();
      });
      const sayMore = () => (more.textContent = `Show more (${mine.length} left)`);
      sayMore();
    }
  };
  // All of it is asked for before anything is shown: whatever can run something is at the top.
  const load = async () => {
    let isLost = false;
    problem.textContent = "";
    again.hidden = true;
    setText(note, "Asking the system what came.");
    try {
      while (next !== null) {
        const found = await ask(`${path}/items?from=${next}`);
        if (!isHere()) return;
        if (!found) {
          askToSignIn(problem, `It cannot be listed what came: ${whyNobody()}.`);
          break;
        }
        for (const item of found.items) items.push(item);
        pages += 1;
        if (found.next !== null && (!(found.next > next) || found.items.length === 0 || pages >= MOST_PAGES)) {
          problem.textContent = "The system does not come to the end of its list. This may be only a part of it.";
          next = null;
        } else next = found.next;
        if (next !== null) setText(note, `${items.length} so far.`);
      }
    } catch (error) {
      if (!isHere()) return;
      const old = items.length > 0 ? " This is only a part of it." : "";
      // The service's own words for that are for the app.
      isLost = error.code === "begin_again";
      const why = isLost ? "the system does not know this copy any more, such as after going back to a snapshot" : error.message;
      problem.textContent = `It cannot be listed what came: ${why}.${old}`;
    }
    draw();
    dialog.scrollTop = 0;
    shownAt = performance.now();
    const isAll = next === null;
    again.hidden = isAll || isLost;
    setText(note, isAll && items.length === 0 && !problem.textContent ? "Nothing came." : "");
  };
  const again = addedButton(actions, "Try again", "", () => {
    close.focus();
    load();
  });
  again.hidden = true;
  // What is being created cannot be taken back.
  const mayClose = () => !isBusy || stopWaiting();
  const close = addedButton(actions, "Close", "", () => mayClose() && dialog.close());
  dialog.addEventListener("cancel", (event) => mayClose() || event.preventDefault());
  dialog.addEventListener("keydown", (event) => event.key === "Escape" && !mayClose() && event.preventDefault());
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (shown) shown.term.focus();
    // The button that asked may be gone by now.
    else if (document.activeElement === document.body) element("title").focus();
  });
  dialog.showModal();
  close.focus();
  load();
}
