"use strict";

// Finishing a sign-in that a program on a system has begun: what /terminal and
// /finish share, and the question that /terminal asks. The address has a code in
// it. It is kept nowhere, and shown only where somebody pastes it. What the
// program answers is put into the page as text only.

// Shows what the program answered. Some say 200 and mean no, so nothing here
// calls the user signed in.
function showAnswer(place, { status, text }, name) {
  const say = (words, className = "") => {
    const line = document.createElement("p");
    line.textContent = words;
    line.className = className;
    place.append(line);
  };
  const isRefused = status >= 400;
  place.replaceChildren();
  say(
    isRefused
      ? `The program on ${name} answered with error ${status}${text ? ":" : "."}`
      : `The program on ${name} has the address now${text ? ", and answered:" : "."}`,
    isRefused ? "problem" : "",
  );
  if (text) say(text, "said");
  say(
    isRefused
      ? "If you are not signed in there, start its sign-in again: an address is good for one try."
      : "Look in its terminal whether you are signed in.",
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
        problem.textContent = "This was not done: you are not signed in any more. ";
        const link = added(problem, "a", "Sign in in a new tab");
        link.href = element("sign-in").href;
        link.target = "_blank";
        problem.append(", then come back and paste the address again.");
      }
    } catch (error) {
      problem.textContent = error.isUnknown
        ? `It is not known whether the program has the address: ${error.message}. Look in its terminal.`
        : `The sign-in was not finished: ${error.message}.`;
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
  input.focus();
}
