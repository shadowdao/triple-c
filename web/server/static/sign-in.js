"use strict";

// Finishing a sign-in that a program on a system has begun: what /terminal and
// /finish share, and the question that /terminal asks. The address has a code in
// it. It is kept nowhere, and shown only where somebody pastes it. What the
// program answers is put into the page as text only.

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
        problem.textContent = `The address was not given to the program on ${name}: you are not signed in any more. `;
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
