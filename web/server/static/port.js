"use strict";

// Where the address of a port sends a browser that it does not know: /port#NAME.HASH/path.
// Here is the session, so here it is asked whether the port is the user's, and for a code
// that lets this browser in there. The hash fits a cookie that only it has.
//
// It runs before the rest of the page is there, to take all that out of the browser's
// address. It is in no request but the one that asks, and what is kept is in this tab only.
(() => {
  const LONGEST = 60 * 1000;
  const WAITING = "port";
  const TRIES = "port-tries";
  // A browser that keeps no cookies comes back here each time. So the third way to the same
  // port within this time begins only at a click, however long each takes.
  const MOST_TRIES = 2;
  const WITHIN = 10 * 60 * 1000;
  const FORM = /^([a-z2-7]{26})\.([A-Za-z0-9_-]{43})(\/.*)$/;

  // Whether somebody has to sign in first.
  let isSignedOut = false;
  // What belongs to another port, or to before, is dropped.
  let current = null;

  // Some browsers give no page a storage if they keep no cookies. Then this lasts only as
  // long as the page, which then says that nobody is signed in.
  const held = new Map();
  function keep(key, value) {
    held.set(key, value);
    try {
      if (value === null) sessionStorage.removeItem(key);
      else sessionStorage.setItem(key, JSON.stringify(value));
    } catch {
      // It is in `held`.
    }
  }
  function kept(key) {
    if (held.has(key)) return held.get(key);
    try {
      return JSON.parse(sessionStorage.getItem(key));
    } catch {
      return null;
    }
  }

  function take() {
    const given = FORM.exec(location.hash.slice(1));
    const isGiven = location.hash !== "";
    history.replaceState(null, "", location.pathname);
    if (!isGiven) return;
    const [, name, asked, path] = given ?? [];
    keep(WAITING, given && { name, asked, path });
  }
  take();

  // The ways that led to a port from this tab, each with the port's name.
  function tries() {
    const found = kept(TRIES);
    const now = Date.now();
    return Array.isArray(found) ? found.filter(({ at }) => at <= now && now - at < WITHIN) : [];
  }
  function forget(name) {
    const others = tries().filter((one) => one.name !== name);
    keep(TRIES, others.length > 0 ? others : null);
  }

  const element = (id) => document.getElementById(id);

  // Says this instead of all that was there.
  function say(...texts) {
    element("choices").replaceChildren();
    const lines = texts.map((text) => {
      const line = document.createElement("p");
      line.textContent = text;
      return line;
    });
    element("said").replaceChildren(...lines);
  }

  function addChoice(tag, text, className = "") {
    const choice = document.createElement(tag);
    choice.textContent = text;
    choice.className = className;
    element("choices").append(choice);
    return choice;
  }

  function addLink(text, href, className = "button") {
    addChoice("a", text, className).href = href;
  }

  function addAgain(text, name, className = "") {
    const again = addChoice("button", text, className);
    again.type = "button";
    again.addEventListener("click", () => {
      forget(name);
      // It goes.
      element("title").focus();
      start();
    });
  }

  function askToSignIn() {
    isSignedOut = true;
    say("You are not signed in to Triple-C. Sign in, and you come back to the page that you wanted.");
    // Not by itself: many tabs that did it at once would spoil each other's.
    addLink("Sign in", "/auth/sign-in?return_to=/port", "button primary");
  }

  // `error` is null if the answer is not the service's own.
  function sayWhyNot(status, error, name) {
    if (status === 404 && error) {
      // Nothing comes of it any more, and the path may have a secret of the program's.
      keep(WAITING, null);
      forget(name);
      say("There is no such port. Its address was removed, or it is not yours.", "If you need it again, open Ports at your system and give it an address. That is a new one.");
      return addLink("Show my systems", "/terminal", "button primary");
    }
    if (status === 403 && error) {
      say(`This port cannot be opened: ${error}.`);
      return addLink("Show my systems", "/terminal", "button primary");
    }
    const why = status === 0 ? "the service cannot be reached" : `the service answered ${status}`;
    say(`This port cannot be opened now: ${error ?? why}.`);
    addAgain("Try again", name, "primary");
    addLink("Show my systems", "/terminal");
  }

  // `isQuiet`: what is there stays until an answer says something else. Somebody may be
  // clicking on it.
  async function start(isQuiet = false) {
    const mine = {};
    current = mine;
    const wanted = kept(WAITING);
    if (!isQuiet) isSignedOut = false;
    if (!wanted) {
      say("There is no port to open here.", "Open Ports at one of your systems, and choose \"Open\" there.");
      return addLink("Show my systems", "/terminal", "button primary");
    }
    const { name } = wanted;
    if (tries().filter((one) => one.name === name).length >= MOST_TRIES) {
      say(
        "This port was opened several times now, and your browser came back here each time.",
        "Its address needs a cookie. Allow cookies for it in your browser, then try again.",
      );
      addAgain("Try again", name, "primary");
      return addLink("Show my systems", "/terminal");
    }
    if (!isQuiet) say("One moment.");
    let status = 0;
    let answer = null;
    try {
      const response = await fetch(`/api/ports/${name}/enter`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ asked: wanted.asked, path: wanted.path }),
        cache: "no-store",
        signal: AbortSignal.timeout(LONGEST),
      });
      status = response.status;
      answer = await response.json();
    } catch {
      // A proxy may answer with something else.
    }
    if (current !== mine) return;
    if (status === 200 && typeof answer?.to === "string") {
      // The port's address may take a while to answer. Until then a click on "Sign in", whose
      // first half has already happened, would lead away from it, with nothing kept to come
      // back to.
      isSignedOut = false;
      say("One moment.");
      keep(TRIES, [...tries(), { name, at: Date.now() }]);
      keep(WAITING, null);
      // This page is not one to go back to.
      return location.replace(answer.to);
    }
    if (isQuiet && (status === 401 || status === 0)) return;
    if (status === 401) return askToSignIn();
    isSignedOut = false;
    sayWhyNot(status, typeof answer?.error === "string" ? answer.error : null, name);
  }

  // Signed in again in another tab: this one goes on when somebody looks at it.
  function lookAgain() {
    if (isSignedOut && !document.hidden) start(true);
  }

  document.addEventListener("DOMContentLoaded", () => start());
  document.addEventListener("visibilitychange", lookAgain);
  window.addEventListener("focus", lookAgain);
  // Another port, with this page still open.
  window.addEventListener("hashchange", () => {
    if (!location.hash) return;
    take();
    start();
  });
  window.addEventListener("pageshow", ({ persisted }) => persisted && start());
})();
