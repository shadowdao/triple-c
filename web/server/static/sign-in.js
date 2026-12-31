"use strict";

// Finishing a sign-in that a program on a system has begun: what /terminal and
// /finish share, and the question that /terminal asks. The address has a code in
// it. It is kept nowhere, and shown only where somebody pastes it. What the
// program answers is put into the page as text only.

// The browser extension, if it is there. A script of its own in this page hears what is said
// here, and only its version 1.1 and later. `version` is null as long as it has said nothing.
const theExtension = (() => {
  const NAME = "triple-c-sign-in";
  // It was updated or removed if it takes longer.
  const LONGEST_ANSWER = 2000;
  const answers = new Map();
  let asked = 0;
  const say = (message) => window.postMessage({ to: NAME, ...message }, location.origin);
  const own = {
    version: null,
    // Whether it can take this sign-in: it may use no other address, sees neither a form nor what
    // is after a "#", and tells one from another by its `state`.
    canTake: ({ end, state, isInQuery }) =>
      own.version !== null && isInQuery && Boolean(state) && /^http:\/\/(localhost|127\.0\.0\.1)(:\d+)?\//.test(end),
    // It hears of each one that ends on this computer, also if it cannot take it: another service
    // may have it wait for something there, which must not get this one.
    canHear: ({ end }) => own.version !== null && /^http:/.test(end),
    // Has it bring what ends there with this `state` to /finish. "yes", "no", or "blocked" if it
    // brings nothing from there for a while.
    expect: (signIn) =>
      new Promise((resolve) => {
        const id = (asked += 1);
        const { end } = signIn;
        const state = own.canTake(signIn) ? signIn.state : null;
        const done = (answer) => {
          answers.delete(id);
          resolve(answer);
        };
        answers.set(id, done);
        setTimeout(() => {
          if (!answers.has(id)) return;
          own.version = null;
          done("no");
        }, LONGEST_ANSWER);
        say({ kind: "expect", id, end, state });
      }),
    // Has it close this window, if it was opened for the sign-in.
    close: () => say({ kind: "close" }),
  };
  window.addEventListener("message", ({ source, origin, data }) => {
    // Not from a frame, nor from another window.
    if (source !== window || origin !== location.origin || data?.from !== NAME) return;
    if (data.kind === "expected") {
      const done = answers.get(data.id);
      if (done) done(data.isBlocked === true ? "blocked" : data.isExpected === true ? "yes" : "no");
      // It was only slow. Otherwise it would count as removed until the page is loaded again.
      else say({ kind: "hello" });
    }
    // It has said "yes" to one at this port, and now another service has one there too.
    if (data.kind === "blocked") window.dispatchEvent(new CustomEvent("sign-in-blocked", { detail: String(data.port) }));
    if (data.kind !== "here") return;
    own.version = String(data.version);
    window.dispatchEvent(new Event("extension"));
  });
  say({ kind: "hello" });
  return own;
})();

// Between the pages of this service in this browser: /finish asks which of them has opened the
// sign-in that it was brought, and gives it the address. No other site hears it.
const SIGN_INS = "sign-ins";
// One that is shorter somebody could guess, and have a program signed in to an account of theirs.
const LEAST_STATE = 16;
// What tells one sign-in from another: where it ends, and the `state` that whoever began it has
// made up, or null.
const signInOf = (end, states) => ({ end: end.origin + end.pathname, state: states.length === 1 ? states[0] : null });
const isSameSignIn = (one, other) => one.end === other.end && one.state === other.state && one.state?.length >= LEAST_STATE;

function sayOf(place, words, className = "") {
  const line = document.createElement("p");
  line.textContent = words;
  line.className = className;
  place.append(line);
}

// Shows what the program answered. Some say 200 and mean no, so nothing here
// calls the user signed in.
function showAnswer(place, { status, text }, name) {
  const isRefused = status >= 400;
  place.replaceChildren();
  sayOf(
    place,
    isRefused
      ? `The program on ${name} was given the address, and answered with error ${status}${text ? ":" : "."}`
      : `The program on ${name} was given the address, and answered${text ? ":" : " without a text."}`,
    isRefused ? "problem" : "",
  );
  if (text) sayOf(place, text, "said");
  sayOf(
    place,
    isRefused
      ? "If you are not signed in there, start its sign-in again: an address is good for one try."
      : "Look in its terminal whether you are signed in.",
  );
}

// Shows why there is no answer: either the program was not given the address, or
// it is not known what came of it. The service says 503 while it has not given
// it on, and 502 and 504 once it has. Of all others above 499, and of what is
// lost or comes from a proxy, nobody knows.
function showFailure(place, { status, isOwn, message }, name) {
  const isNotGiven = (status >= 400 && status < 500) || (status === 503 && isOwn);
  place.replaceChildren();
  sayOf(
    place,
    isNotGiven
      ? `The address was not given to the program on ${name}: ${message}.`
      : `The address for the program on ${name} was sent, and it is not known what came of it: ${message}.`,
    "problem",
  );
  sayOf(
    place,
    isNotGiven
      ? "If the program does not wait any more, start its sign-in again."
      : "Look in its terminal whether you are signed in. If not, start its sign-in again.",
  );
}

// Asks for the address of a sign-in on this system, on /terminal.
function askForAddress({ id, name }) {
  const dialog = added(document.body, "dialog", "", "confirm");
  const form = added(dialog, "form", "");
  const heading = added(form, "h2", `Finish a sign-in on ${name}`);
  dialog.ariaLabelledByElements = [heading];
  added(
    form,
    "p",
    "If a sign-in for a program on this system ends at a page that your browser cannot open, copy the whole address of that page, which begins with localhost or 127.0.0.1, and paste it here.",
  );
  const extension = added(form, "p", "", "extension");
  offerExtension(extension, "With the browser extension you need not copy it: your browser brings it to Triple-C. ");
  const input = addField(form, "Address", "input");
  // No history of the browser's, and no spelling service, is to get it.
  input.autocomplete = "off";
  input.spellcheck = false;
  input.autocapitalize = "off";
  input.inputMode = "url";
  const problem = addProblem(form);
  const result = added(form, "div", "", "answer");
  result.role = "status";
  const actions = added(form, "div", "", "actions");
  const submit = added(actions, "button", "Finish the sign-in", "primary");
  addedButton(actions, "Close", "", () => dialog.close());

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit, askedAt)) return;
    if (submit.ariaDisabled === "true") return;
    const address = input.value.trim();
    problem.textContent = "";
    result.replaceChildren();
    if (!address) {
      problem.textContent = "Paste the address first.";
      input.focus();
      return;
    }
    input.value = "";
    submit.ariaDisabled = "true";
    submit.textContent = "Finishing";
    try {
      const answer = await change("POST", `/api/systems/${encodeURIComponent(id)}/sign-in`, { address });
      if (answer) {
        showAnswer(result, answer, name);
      } else {
        problem.textContent = `The address was not given to the program on ${name}: ${whyNobody()}. `;
        const link = added(problem, "a", "Sign in in a new tab");
        link.href = element("sign-in").href;
        link.target = "_blank";
        problem.append(", then come back and paste the address again.");
      }
    } catch (error) {
      showFailure(result, error, name);
    } finally {
      submit.ariaDisabled = null;
      submit.textContent = "Finish the sign-in";
    }
  });
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (shown) shown.term.focus();
    // The button that asked may be gone by now.
    else if (document.activeElement === document.body) element("title").focus();
  });
  dialog.showModal();
  const askedAt = performance.now();
  input.focus();
}
