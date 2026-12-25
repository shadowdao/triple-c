"use strict";

// How the user's Claude terminals are doing: the overview above the systems, and
// the number in the title of the tab. The service asks the systems; this only
// asks the service what it knows. What an agent said is a system's own to choose,
// so it is put into the page as text only, as in the other scripts.

// How often it is asked: while somebody sees the page, and while not, since the
// title of a tab is still seen then. Spread, and less often if it does not work.
const AGENTS_SOON = 10 * 1000;
const AGENTS_LATER = 30 * 1000;
const AGENTS_LONGEST = 120 * 1000;
// How long the systems wait for the overview, which would move them.
const LONGEST_BEFORE = 1000;
// For how long a pointer that does not move keeps the order as it is, and how
// long after rows have moved a press does not count: it was meant for what was
// there.
const HOLD = 30 * 1000;
const MOVED = 500;
// How far, in px, a pointer may slip between pressing and letting go.
const SLIP = 10;

const AGENT_STATES = new Map([
  ["needs_you", "Needs you"],
  ["failed", "Failed"],
  ["done", "Done"],
  ["working", "Working"],
  ["starting", "Starting"],
  ["ready", "Ready"],
  ["ended", "Ended"],
  ["unknown", "Unknown"],
  ["not_connected", "Not connected"],
]);

// What the service said last, and how far its clock is ahead of the browser's.
let agents = null;
let clockAhead = 0;
let agentFailure = null;
let agentFailures = 0;
let agentTimer = 0;
let agentLook = null;
// The overview, while the list of systems is shown.
let overview = null;
// Those that were opened here, by their last change: the service hears of it too,
// but its next answer may be of before that.
const seenHere = new Map();

const keyOfAgent = ({ system, terminal }) => `/api/systems/${system}/terminals/${terminal}`;
// Whether somebody should look at it. Being seen answers no question.
const isWanted = (agent) => agent.counts && (agent.state === "needs_you" || seenHere.get(keyOfAgent(agent)) !== agent.change);

function ageInWords(since) {
  const minutes = Math.floor((Date.now() + clockAhead - new Date(since)) / 60000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes} min`;
  if (minutes < 48 * 60) return `${Math.floor(minutes / 60)} h`;
  return `${Math.floor(minutes / (24 * 60))} days`;
}

// For how long after somebody last did something here they are taken to be there. A
// page can stay open in front of nobody.
const STILL_THERE = 2 * 60 * 1000;
// Whoever has just gone to this page is there; not so if it was loaded again.
let lastInput = performance.getEntriesByType("navigation")[0]?.type === "navigate" ? performance.now() : -Infinity;
const noteInput = ({ isTrusted }) => isTrusted && (lastInput = performance.now());
for (const kind of ["pointerdown", "pointermove", "wheel", "keydown", "focus"]) {
  window.addEventListener(kind, noteInput, { capture: true, passive: true });
}

// Asking

const isSomebodyThere = () => !document.hidden && document.hasFocus() && performance.now() - lastInput < STILL_THERE;

// A tab with a terminal shows nothing of the others. It asks only while somebody
// has it before them, so that they get no notification of it: many can be open.
const needsAgents = () => !isAtTerminal() || isSomebodyThere();

// Tells the service what somebody has before them, who needs no notification of it.
function whatIsInFront() {
  if (!isSomebodyThere()) return {};
  const [, system, terminal] = shown?.path.match(/^\/api\/systems\/([^/]+)\/terminals\/([^/]+)$/) ?? [];
  if (terminal) return { "x-in-front": `${system}/${terminal}` };
  return isWithSystems() ? { "x-in-front": "overview" } : {};
}

// Nothing but this may be asked by itself here: it is no use of the session.
async function lookAtAgents() {
  const signal = AbortSignal.timeout(LONGEST_LOOK);
  const response = await fetch("/api/agents", { cache: "no-store", signal, headers: whatIsInFront() }).catch(() => {
    throw new Error("the service cannot be reached");
  });
  checkVersion(response);
  // Whatever else is asked says that. Nobody is to read here what is not theirs.
  if (response.status === 401) return null;
  const found = response.ok && (await response.json().catch(() => null));
  if (!found) throw new Error(`the service answered ${response.status}`);
  const now = Date.parse(response.headers.get("date"));
  // Only whole seconds, and it was on its way. Browsers and services agree
  // mostly, and then the browser's own is better.
  if (now) clockAhead = Math.abs(now - Date.now()) > 5000 ? now - Date.now() : 0;
  return found;
}

function planAgents() {
  clearTimeout(agentTimer);
  const usual = document.hidden ? AGENTS_LATER : AGENTS_SOON;
  const wait = Math.min(AGENTS_LONGEST, usual * 2 ** agentFailures);
  const look = () => (isSignedOut() || !needsAgents() ? planAgents() : askForAgents());
  agentTimer = setTimeout(look, wait * (0.75 + Math.random() / 2));
}

// Resolves once there is an answer, or none.
function askForAgents() {
  clearTimeout(agentTimer);
  agentLook ??= (async () => {
    try {
      const found = await lookAtAgents();
      [agents, agentFailure, agentFailures] = [found, null, 0];
    } catch (error) {
      agentFailure = error.message;
      agentFailures = Math.min(agentFailures + 1, 10);
    }
    agentLook = null;
    showAgents();
    planAgents();
  })();
  return agentLook;
}

function isWithSystems() {
  return overview !== null && overview.mine === listing;
}

function showAgents() {
  const all = agents?.agents ?? [];
  const now = new Map(all.map((agent) => [keyOfAgent(agent), agent.change]));
  for (const key of seenHere.keys()) if (!now.has(key)) seenHere.delete(key);
  // What happens in a terminal that somebody looks at needs no other word.
  const open = shown && all.find((agent) => keyOfAgent(agent) === shown.path);
  if (open && open.state !== "needs_you" && isWanted(open)) noteSeen();
  const others = all.filter((agent) => agent.counts && !isWanted(agent)).length;
  // Only on the pages that lead to them. The title of a terminal's tab begins with
  // its name, by which it is found among others: the same number before each would
  // say nothing about it.
  setTitleCount(isAtTerminal() ? 0 : Math.max(0, (agents?.count ?? 0) - others));
  if (isWithSystems()) overview.show();
}

// Somebody has this terminal before them.
function agentIsSeen(path) {
  const agent = agents?.agents.find((one) => keyOfAgent(one) === path);
  if (!agent || seenHere.get(path) === agent.change) return;
  seenHere.set(path, agent.change);
  showAgents();
}

// The overview

function openAgent({ system, system_name, terminal, name }) {
  goToTerminal({ id: terminal, name, kind: "claude", system: { id: system, name: system_name } });
}

function addAgentRow({ system: id, terminal }) {
  const item = document.createElement("li");
  // What a press does is said for the whole list: see `addOverview`.
  const row = addTerminalLink(item, id, terminal, "agent-row");
  item.row = row;
  // The spaces are for those who hear it. A name can be in any script, and must
  // not turn round what is beside it.
  const part = (className, tag = "span") => {
    const one = added(row, tag, "", className);
    row.append(" ");
    return one;
  };
  const state = part("doing");
  const isNew = part("unheard");
  const name = part("name", "bdi");
  const where = part("where");
  where.append("on ");
  const system = added(where, "bdi", "");
  const note = part("note");
  const age = part("age");
  const update = (agent) => {
    item.agent = agent;
    row.dataset.state = agent.state;
    row.dataset.isWanted = isWanted(agent);
    setText(state, AGENT_STATES.get(agent.state) ?? agent.state);
    setText(isNew, isWanted(agent) && agent.state !== "needs_you" ? "not seen yet" : "");
    setText(name, agent.name ?? "Unnamed");
    setText(system, agent.system_name);
    const said = agent.message ?? agent.reason ?? "";
    if (note.textContent !== (agent.message ? `"${said}"` : said)) {
      note.replaceChildren();
      if (agent.message) note.append('"');
      added(note, agent.message ? "bdi" : "span", said);
      if (agent.message) note.append('"');
    }
    note.classList.toggle("said-by-agent", agent.message !== null);
    setText(age, ageInWords(agent.since));
  };
  return { item, row, update };
}

// Shows how the agents are doing in `place`, as long as `mine` is what is shown.
function addOverview(place, mine) {
  const section = added(place, "section", "", "agents");
  section.ariaLabelledByElements = [added(section, "h2", "Claude terminals")];
  const problem = added(section, "p", "", "problem");
  const none = added(section, "p", "", "none");
  const list = added(section, "ul", "", "agent-rows");
  const more = added(section, "p", "", "none");
  const full = added(section, "p", "", "problem");
  // Only what is new and needs somebody is read out, and that once.
  const news = added(section, "p", "", "unheard");
  news.role = "status";
  const rows = new Map();
  let hasSystems = false;
  let told = null;
  let pointerAt = -Infinity;
  let holdTimer = 0;
  // When rows that were there last got another place, for whatever reason.
  let movedAt = -Infinity;
  let pressed = null;

  const isHeld = () => performance.now() - pointerAt < HOLD;
  const hold = () => {
    pointerAt = performance.now();
    clearTimeout(holdTimer);
    holdTimer = setTimeout(show, HOLD);
  };
  const letGo = () => {
    if (pointerAt === -Infinity) return;
    pointerAt = -Infinity;
    clearTimeout(holdTimer);
    show();
  };
  for (const kind of ["pointerenter", "pointermove", "pointerdown"]) list.addEventListener(kind, hold);
  for (const kind of ["pointerleave", "pointercancel"]) list.addEventListener(kind, letGo);
  // It lets go elsewhere. A finger leaves the list before each click.
  list.addEventListener("pointercancel", () => (pressed = null));
  list.addEventListener("pointerleave", ({ pointerType }) => {
    if (pointerType === "mouse") pressed = null;
  });

  // Rows can move between the press and the click, which then belongs to another
  // row, or to the list if there are two. What was pressed is what is opened.
  list.addEventListener("pointerdown", ({ target, clientX, clientY }) => {
    const item = target.closest("li");
    pressed = item && { agent: item.agent, item, clientX, clientY, at: performance.now() };
  });
  const agentOf = ({ target, type, detail, clientX, clientY }) => {
    const item = target.closest("li");
    const press = pressed;
    pressed = null;
    // A key, for the row that has the focus wherever it is.
    if (type === "click" && detail === 0) return item?.agent;
    // One without a press comes from a program that helps somebody to click.
    const { agent, at } = press ?? { agent: item?.agent, at: performance.now() };
    if (!agent) return null;
    // Whoever goes elsewhere before letting go has thought better of it.
    const isElsewhere = press && Math.hypot(clientX - press.clientX, clientY - press.clientY) > SLIP;
    if (isElsewhere && item !== press.item) return null;
    // What moved after the press was no reason for it.
    if (at >= movedAt && at - movedAt < MOVED && isTooSoon(item?.row ?? list, performance.now())) return null;
    return agent;
  };
  list.addEventListener("click", (event) => {
    const agent = agentOf(event);
    // It would open the link that is there now, which has to be the one.
    if (isForBrowser(event) && agent && agent === event.target.closest("li")?.agent) return;
    event.preventDefault();
    if (agent && !isForBrowser(event)) openAgent(agent);
  });
  // The middle button. For the right one there is a menu, and no press.
  list.addEventListener("auxclick", (event) => {
    if (event.button !== 1) return (pressed = null);
    const agent = agentOf(event);
    if (!agent || agent !== event.target.closest("li")?.agent) event.preventDefault();
  });

  // While a pointer is on the list nothing changes its place: what is new comes
  // last, and what is gone stays, and says so.
  const arrange = (found) => {
    const keys = found.map(keyOfAgent);
    const isStill = isHeld() && rows.size > 0;
    const had = document.activeElement;
    for (const [key, { item, row, update }] of rows) {
      if (keys.includes(key)) continue;
      if (isStill) {
        update({ ...item.agent, state: "ended", reason: null, message: null, counts: false });
        continue;
      }
      if (row === had) element("title").focus();
      item.remove();
      rows.delete(key);
    }
    found.forEach((agent, index) => {
      const key = keyOfAgent(agent);
      const one = rows.get(key) ?? addAgentRow(agent);
      rows.set(key, one);
      one.update(agent);
      if (!one.item.parentNode) list.append(one.item);
      if (isStill || list.children[index] === one.item) return;
      list.insertBefore(one.item, list.children[index]);
    });
    // One that is moved loses it.
    if (list.contains(had) && had !== document.activeElement) had.focus({ preventScroll: true });
  };

  const tell = (found) => {
    const need = found.filter(({ state }) => state === "needs_you");
    const isNew = ({ change, ...agent }) => told && !(told.get(keyOfAgent(agent)) >= change);
    const texts = need.filter(isNew).map(({ name, system_name, reason }) => `${name ?? "Unnamed"} on ${system_name} needs you: ${reason}.`);
    if (texts.length > 3) texts.splice(2, texts.length, `${texts.length - 2} more need you.`);
    if (texts.length > 0) news.textContent = texts.join(" ");
    told = new Map(found.map((agent) => [keyOfAgent(agent), agent.change]));
  };

  // Where the rows are that can be seen.
  const placesOf = () => {
    const seen = [...rows.values()].filter(({ item }) => item.offsetParent !== null);
    return new Map(seen.map(({ item }) => [item, item.offsetTop]));
  };

  function show() {
    if (listing !== mine) return;
    const before = placesOf();
    draw();
    const now = placesOf();
    // Also if one above got higher, or an error is said above them all.
    for (const [item, top] of before) if (now.has(item) && now.get(item) !== top) movedAt = performance.now();
  }

  function draw() {
    section.hidden = !hasSystems || (agents === null && agentFailure === null);
    const found = agents?.agents ?? [];
    arrange(found);
    if (agents) tell(found);
    const isEmpty = agents !== null && found.length === 0 && rows.size === 0 && !agents.left_out;
    setText(none, isEmpty ? "None is open. Each one is listed here, those first that need you." : "");
    const left = (agents?.all ?? 0) - found.length;
    const unknown = agents?.left_out ?? 0;
    setText(more, left > 0 ? `And ${left} more, which are listed with their systems.` : "");
    setText(
      full,
      unknown > 0
        ? `How ${unknown} more ${unknown === 1 ? "is" : "are"} doing is not known: the service watches as many as it can. Look at them yourself, under their systems.`
        : "",
    );
    const old = agents ? " What you see here may be old." : "";
    setText(problem, agentFailure ? `How they are doing is not known: ${agentFailure}.${old} It is tried again.` : "");
  }

  // Waits for the first answer, but not long.
  const before = () => {
    const isLate = new Promise((resolve) => setTimeout(resolve, LONGEST_BEFORE));
    return Promise.race([askForAgents(), isLate]);
  };
  const systemsAre = (isAny) => {
    if (hasSystems === isAny) return;
    hasSystems = isAny;
    show();
  };
  overview = { mine, show };
  return { before, systemsAre };
}

document.addEventListener("visibilitychange", () => (document.hidden ? planAgents() : askForAgents()));
