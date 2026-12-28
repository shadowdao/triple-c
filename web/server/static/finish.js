"use strict";

// Where a browser is sent with the address of a sign-in that a program on a
// system has begun: /finish#ADDRESS. Anybody can make a link to here, with an
// address of their own. So nothing is sent before a click on what says to which
// system, and the page tells what that means.
//
// It runs before the rest of the page is there, to take the address out of the
// browser's history.
(() => {
  const LONGEST_LOOK = 25 * 1000;
  // `PAGE_WAITS` in the service.
  const LONGEST_CHANGE = 60 * 1000;

  // As it came. In no place but this, and only until it is sent.
  let address = "";
  // What belongs to an address before this one is dropped.
  let current = null;

  function take() {
    address = location.hash.slice(1);
    history.replaceState(null, "", location.pathname);
  }
  take();

  const element = (id) => document.getElementById(id);

  function added(parent, tag, text, className = "") {
    const child = document.createElement(tag);
    child.textContent = text;
    child.className = className;
    parent.append(child);
    return child;
  }

  // Says this instead of all that was there.
  function say(...texts) {
    element("finish").replaceChildren();
    element("choices").replaceChildren();
    for (const text of texts) added(element("finish"), "p", text);
  }

  function addLink(text, href, className = "button") {
    added(element("choices"), "a", text, className).href = href;
  }

  // The port, if the address is of a program on a system. The service looks
  // again, and more closely.
  function portOf(given) {
    let url;
    try {
      url = new URL(given);
    } catch {
      return null;
    }
    const isThere = url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
    return isThere ? Number(url.port || 80) : null;
  }

  // How long the page that has opened the sign-in may take to say that it has it.
  const LONGEST_TAKING = 5 * 1000;

  // Asks the other pages whether one of them has opened this sign-in: it goes there without a
  // click. Meanwhile this page goes on as if there was none.
  function askWhose(mine) {
    const url = new URL(address);
    const signIn = signInOf(url, url.searchParams.getAll("state"));
    if (!isSameSignIn(signIn, signIn)) return;
    const pages = new BroadcastChannel(SIGN_INS);
    const key = Math.random();
    let name = null;
    mine.end = () => pages.close();
    pages.onmessage = ({ data }) => {
      if (data.key !== key) return;
      // The first that answers gets it, and this page has it no more: whatever becomes of it
      // there, it is not sent twice.
      if (data.kind === "mine" && current === mine && address) {
        name = data.name;
        // No button of this page counts any more. Another address ends this.
        const handing = { end: mine.end };
        current = handing;
        pages.postMessage({ kind: "take", key, by: data.by, address });
        address = "";
        say(`Handing the address to the page that opened this sign-in, for the program on ${name}.`);
        setTimeout(() => {
          if (current !== handing) return;
          say(
            "The page that opened this sign-in has not answered yet.",
            `Look in the terminal on ${name} whether you are signed in. If not, start its sign-in again.`,
          );
          addLink("Show my systems", "/terminal");
        }, LONGEST_TAKING);
      }
      if (data.kind !== "taken" || name === null) return;
      current = null;
      pages.close();
      say(`The address was handed to the program on ${name} by the page that opened this sign-in. You can close this page.`);
      theExtension.close();
    };
    pages.postMessage({ kind: "whose", key, signIn });
  }

  // The answer, or null if nobody is signed in.
  async function ask(path, most, options = {}) {
    const signal = AbortSignal.timeout(most);
    const failure = (message, more) => Object.assign(new Error(message), more);
    const response = await fetch(path, { cache: "no-store", signal, ...options }).catch(() => {
      throw failure("the service cannot be reached");
    });
    if (response.status === 401) return null;
    const answer = await response.json().catch(() => null);
    if (response.ok && answer !== null) return answer;
    const isOwn = typeof answer?.error === "string";
    const message = isOwn ? answer.error : `the service answered ${response.status}`;
    throw failure(message, { status: response.status, isOwn });
  }

  function signedOut() {
    address = "";
    say(
      "You are not signed in to Triple-C, and the address of the sign-in is not kept meanwhile.",
      "Sign in here first. Then start the sign-in of your program again.",
    );
    addLink("Sign in", "/auth/sign-in?return_to=/terminal", "button primary");
  }

  // The names of the systems on which something listens on the port, and of
  // those that could not be asked. Null if nobody is signed in.
  async function find(port) {
    const systems = await ask("/api/systems", LONGEST_LOOK);
    if (!systems) return null;
    const found = { listening: [], unknown: [] };
    let isOver = false;
    const look = async (system) => {
      try {
        const answer = await ask(`/api/systems/${encodeURIComponent(system.id)}/ports`, LONGEST_LOOK);
        if (!answer) isOver = true;
        else if (answer.ports.includes(port)) found.listening.push(system);
      } catch {
        found.unknown.push(system.name);
      }
    };
    await Promise.all(systems.filter(({ connected }) => connected).map(look));
    return isOver ? null : found;
  }

  async function start() {
    const mine = {};
    current?.end?.();
    current = mine;
    if (typeof showAnswer !== "function" || typeof isTooSoon !== "function" || typeof signInOf !== "function") {
      address = "";
      say("This page did not load completely, and nothing was sent. Start the sign-in of your program again.");
      return;
    }
    if (!address) {
      say(
        "There is no address of a sign-in here. If you have one, open your systems and choose \"Finish a sign-in\" at the system on which the program runs.",
      );
      addLink("Show my systems", "/terminal");
      const extension = added(element("finish"), "p", "", "extension");
      offerExtension(extension, "With the browser extension, your browser brings the address here by itself. ");
      return;
    }
    const port = portOf(address);
    if (port === null) {
      address = "";
      say("This is not the address of a sign-in on a system: that begins with localhost or 127.0.0.1. Nothing was sent.");
      addLink("Show my systems", "/terminal");
      return;
    }
    say(`Looking which of your systems waits for it on port ${port}.`);
    askWhose(mine);
    try {
      const found = await find(port);
      if (current !== mine) return;
      if (!found) return signedOut();
      if (found.listening.length > 0) return choose(mine, port, found);
      const unknown = found.unknown.length > 0 ? ` These could not be asked: ${found.unknown.join(", ")}.` : "";
      say(
        `None of your connected systems has a program that waits on port ${port}.${unknown}`,
        "The program may have ended, or its system is not connected. If looking again does not help, start its sign-in again.",
      );
    } catch (error) {
      if (current !== mine) return;
      say(`Your systems cannot be asked: ${error.message}.`);
    }
    const again = added(element("choices"), "button", "Look again");
    again.type = "button";
    again.addEventListener("click", () => {
      element("title").focus();
      start();
    });
  }

  function choose(mine, port, { listening, unknown }) {
    listening.sort((one, other) => one.name.localeCompare(other.name));
    const [first] = listening;
    say(
      listening.length === 1
        ? `A program on your system ${first.name} waits on port ${port} for a sign-in to be finished.`
        : `Programs on ${listening.length} of your systems wait on port ${port} for a sign-in to be finished. Choose the one on which you have started it.`,
      "Go on only if you have just started this sign-in yourself. If you came here by a link that somebody gave you, close this page: the program could be signed in to an account of theirs.",
    );
    if (unknown.length > 0) added(element("finish"), "p", `These systems could not be asked: ${unknown.join(", ")}.`);
    const askedAt = performance.now();
    for (const system of listening) {
      const text = `Finish it on ${system.name}, port ${port}`;
      const button = added(element("choices"), "button", text, listening.length === 1 ? "primary" : "");
      button.type = "button";
      button.addEventListener("click", () => {
        if (current === mine && !isTooSoon(button, askedAt)) send(system);
      });
    }
    addLink("Do not finish it", "/terminal");
  }

  async function send({ id, name }) {
    const mine = {};
    current = mine;
    const body = JSON.stringify({ address });
    address = "";
    // The button that has the focus goes.
    element("title").focus();
    say(`Giving the address to the program on ${name}.`);
    try {
      const answer = await ask(`/api/systems/${encodeURIComponent(id)}/sign-in`, LONGEST_CHANGE, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body,
      });
      if (current !== mine) return;
      if (!answer) return signedOut();
      showAnswer(element("finish"), answer, name);
    } catch (error) {
      if (current !== mine) return;
      showFailure(element("finish"), error, name);
    }
    addLink("Show my systems", "/terminal");
  }

  document.addEventListener("DOMContentLoaded", start);
  // Another address, with this page still open.
  window.addEventListener("hashchange", () => {
    if (!location.hash) return;
    take();
    start();
  });
  // Nothing stays in a page that the browser keeps to go back to.
  window.addEventListener("pagehide", () => {
    address = "";
    current = null;
  });
  // In another tab.
  window.addEventListener("signedout", () => {
    if (!address) return;
    current = null;
    signedOut();
  });
  window.addEventListener("pageshow", ({ persisted }) => persisted && start());
})();
