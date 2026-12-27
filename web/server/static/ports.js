"use strict";

// The ports of a system: what listens there, and which of them have an address of their
// own. It is looked up when somebody opens this part or asks for it, and by itself only while
// the system is still starting.
// As in the other scripts, all that comes from the service is put into the page as text only.

// The system has 15 s to say what listens. Its open addresses come in the same answer.
const LONGEST_LISTING = 25 * 1000;

const ABOUT_PORTS = [
  "A program that listens on a port of this system, such as a dev server, can be opened in your browser. Give its port an address first.",
  "Only you can open it, while you are signed in here. Pages at the address stop working when you remove it here, sign out, or have not used Triple-C itself for 12 hours. After you sign in again, the address is still there, unless you have removed it.",
];
// What makes a program in a container listen where the system does.
const FOR_DOCKER = [
  ["Start the container in the network of this system, and leave out -p:", "docker run --network container:workspace IMAGE"],
  ["Or write this for its service in your compose file, and leave out its ports:", 'network_mode: "container:workspace"'],
  [
    "Or lead a port to one that the container publishes, here 3000, but not with -p 127.0.0.1:3000:3000. GATEWAY is the address after \"default via\" that the command ip route shows:",
    "socat TCP-LISTEN:3000,bind=127.0.0.1,fork TCP:GATEWAY:3000",
  ],
];

// Adds them to the place of a system, closed.
function addPorts(place, { id, name }) {
  const path = `/api/systems/${encodeURIComponent(id)}/ports`;
  const mine = listing;
  const part = added(place, "details", "", "more ports");
  added(part, "summary", "Ports").ariaLabel = `Ports of ${name}`;
  const inside = added(part, "div", "", "fields");
  for (const text of ABOUT_PORTS) added(inside, "p", text, "hint");
  const why = added(inside, "p", "", "why");
  const state = added(inside, "p", "", "none");
  state.role = "status";
  const list = added(inside, "ul", "", "rows");
  // Or a list without marks is none for some screen readers.
  list.role = "list";
  const problem = addProblem(inside);
  const done = added(inside, "p", "", "done");
  done.role = "status";

  const form = added(inside, "form", "", "new-port");
  form.noValidate = true;
  form.hidden = true;
  const input = addField(form, "Another port", "input", "Also one on which nothing listens yet.");
  input.inputMode = "numeric";
  input.autocomplete = "off";
  input.maxLength = 5;
  const submit = added(form, "button", "Give it an address", "wraps");
  const again = addedButton(inside, "Look again", "", () => look());

  added(inside, "p", "A program that listens only inside a Docker container is not seen here.", "hint");
  const docker = added(inside, "details", "", "more");
  added(docker, "summary", "What helps with Docker");
  const ways = added(docker, "div", "", "fields");
  for (const [text, line] of FOR_DOCKER) {
    added(ways, "p", text, "hint");
    added(ways, "code", line, "value");
  }
  added(ways, "p", "In the first two ways, restart the container each time after this system was started again.", "hint");

  let drawnAt = 0;
  let looks = 0;
  let drawn = "";
  // Draws what there is now. Whatever was said before goes, unless it `isAfter` a change.
  const look = (isAfter = false) => {
    patience.stop();
    if (!isAfter) problem.textContent = done.textContent = "";
    setText(state, "Looking what listens.");
    return askNow();
  };
  const askNow = async () => {
    looks += 1;
    const number = looks;
    let found = null;
    let failure = null;
    try {
      found = await ask(path, { signal: AbortSignal.timeout(LONGEST_LISTING) });
    } catch (error) {
      failure = error;
    }
    if (listing !== mine || number !== looks) return;
    const hasWaited = patience.isWaiting();
    // Nobody is signed in, or a change is on its way, whose button must stay.
    const isInTheWay = inside.querySelector("[aria-disabled]") || !(found || failure);
    if (hasWaited && isInTheWay) return patience.wait();
    // The addresses come also if the system does not say what listens.
    if (found && !found.ports) failure = { ...found, status: 503 };
    const isWaiting = failure !== null && patience.goesOn(failure);
    if (!isWaiting) patience.stop();
    if (!found) {
      if (isWaiting) return;
      if (failure) problem.textContent = `${problem.textContent} The ports cannot be listed: ${failure.message}.`.trim();
      return setText(state, "");
    }
    const { ports, open, web } = found;
    const now = JSON.stringify([ports, open, web, isWaiting]);
    // What somebody may be about to press stays as it is.
    if (hasWaited && now === drawn) return;
    drawn = now;
    noteMoves(() => draw(found, isWaiting, hasWaited));
  };
  const patience = addPatience(askNow, () => listing === mine && part.open && part.checkVisibility());

  const draw = ({ ports, open, web, problem: isAway }, isWaiting, hasWaited) => {
    const addresses = new Map(open.map((one) => [one.port, one]));
    const all = [...new Set([...(ports ?? []), ...addresses.keys()])].sort((one, other) => one - other);
    setText(why, web.allowed ? "" : `${sentence(web.reason)} Addresses from before are kept, and open nothing meanwhile.`);
    form.hidden = !web.allowed;
    const rest = all.length > 0 ? "These have an address:" : "No port has an address.";
    if (isWaiting) {
      setText(state, `What listens on this system is not known yet: its workspace is still starting. ${rest}`);
    } else if (!ports && hasWaited) {
      problem.textContent = `What listens on this system cannot be found out: ${isAway}.`;
      setText(state, rest);
    } else if (!ports) {
      setText(state, `What listens on this system is not known now: ${isAway}. ${rest}`);
    } else {
      setText(state, all.length === 0 ? "Nothing listens on this system now, and no port has an address." : "");
    }
    const had = list.contains(document.activeElement) && document.activeElement.ariaLabel;
    list.replaceChildren();
    for (const port of all) addPort(port, addresses.get(port), !ports || ports.includes(port), web.allowed);
    drawnAt = performance.now();
    if (had) ([...list.querySelectorAll("a, button")].find((one) => one.ariaLabel === had) ?? again).focus();
  };

  const addPort = (port, open, isListening, isAllowed) => {
    const row = added(list, "li", "", "row port");
    row.dataset.port = port;
    const about = added(row, "div", "");
    added(about, "span", `Port ${port}`, "title");
    const address = added(about, "p", open?.address ?? "No address yet.", "seen");
    if (!isListening) added(about, "p", "Nothing listens there now.", "seen");
    // Here, since the list may be long.
    const said = added(about, "p", "", "done");
    said.role = "status";
    const actions = added(row, "div", "", "actions");
    const addAction = (text, onClick) => {
      const button = addedButton(actions, text, "wraps", () => onClick(button));
      button.ariaLabel = `${text}, port ${port}`;
      return button;
    };
    if (!open) {
      if (isAllowed) addAction("Give it an address", (button) => give(button, port));
      return;
    }
    if (isAllowed) {
      // An ordinary link, which no blocker of windows stops.
      const link = added(actions, "a", "Open", "button");
      link.href = `${open.address}/.triple-c/open`;
      link.target = "_blank";
      link.rel = "noopener";
      link.ariaLabel = `Open, port ${port}`;
      addAction("Copy address", () => copy(address, said));
    }
    addAction("Remove address", (button) => remove(button, port));
  };

  // To what somebody goes on with, unless they are somewhere else by now.
  const goTo = (port) => {
    if (![document.body, again].includes(document.activeElement)) return;
    const next = list.querySelector(`[data-port="${port}"] :is(a, button)`);
    (next ?? (form.hidden ? again : input)).focus();
  };

  // What went wrong is said below the list, which may be long.
  const showWhy = async () => {
    await look(true);
    problem.scrollIntoView({ block: "nearest" });
  };

  const give = async (button, port) => {
    if (isTooSoon(button, drawnAt)) return false;
    done.textContent = "";
    const isDone = await once(
      button,
      "Giving it an address",
      problem,
      `Port ${port} got no address`,
      async () => {
        const answer = await change("POST", path, { port });
        if (answer) await look(true);
        return answer;
      },
      showWhy,
    );
    if (!isDone || listing !== mine) return false;
    done.textContent = `Port ${port} has an address now.`;
    goTo(port);
    return true;
  };

  const remove = async (button, port) => {
    if (isTooSoon(button, drawnAt)) return;
    done.textContent = "";
    const isDone = await once(
      button,
      "Removing address",
      problem,
      `The address of port ${port} was not removed`,
      async () => {
        const answer = await change("DELETE", `${path}/${port}`).catch((error) => {
          // In another tab, just now.
          if (isGone(error)) return {};
          throw error;
        });
        if (answer) await look(true);
        return answer;
      },
      showWhy,
    );
    if (!isDone || listing !== mine) return;
    done.textContent = `Port ${port} has no address any more.`;
    goTo(port);
  };

  const copy = async (address, said) => {
    problem.textContent = done.textContent = said.textContent = "";
    try {
      await navigator.clipboard.writeText(address.textContent);
      said.textContent = "Copied. It opens for you only.";
    } catch {
      getSelection().selectAllChildren(address);
      said.textContent = "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.";
    }
  };

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const typed = input.value.trim();
    const port = Number(typed);
    if (!/^\d+$/.test(typed) || port < 1 || port > 65535) {
      done.textContent = "";
      problem.textContent = "A port is a number from 1 to 65535.";
      input.focus();
      return;
    }
    if (await give(submit, port)) input.value = "";
  });
  part.addEventListener("toggle", () => part.open && look());
  return part;
}
