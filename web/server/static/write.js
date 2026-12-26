"use strict";

// The box under a terminal of Claude: a text field with the browser's spell check. What
// is written there goes to the service as a whole, and it puts it into Claude's prompt.

const KNOWS_CMD = /Mac|iPhone|iPad/.test(navigator.platform);
// How many lines the field has at least and at most. It grows with the text.
const LEAST_LINES = 3;
const MOST_LINES = 8;
// So many rows of the terminal should be left.
const ROWS_LEFT = 6;
// What ends Claude Code if there is nothing else in a message.
const ENDINGS = ["exit", "quit", ":q", ":q!", ":wq", ":wq!"];

const NOT_KNOWN =
  "It is not known whether this was sent. Wait half a minute, then look in the terminal before you send it again.";
// What became of a message, and whether it is out of the box.
const BECAME = new Map([
  ["sent", ["Sent.", true]],
  ["put", ["It stands in Claude's prompt. Press Enter there to send it.", true]],
  ["left", ["Not sent. The text may stand in Claude's prompt: look there. If it does, press Enter there and empty this box."]],
  ["draft", ["Something is already typed in Claude's prompt. Send or clear it in the terminal first."]],
  ["asks", ["Claude asks something, or shows a menu. Answer it in the terminal first."]],
  ["elsewhere", ["Claude does not run in this terminal any more."]],
  ["gone", ["This terminal has ended."]],
  ["unknown", ["Claude Code does not say how it is doing. Try again in a moment, or paste the text into the terminal."]],
  ["no-picture", ["A picture is not in the system any more. Add it again."]],
]);

// The box of the terminal that is shown, if it can have one.
let writing = null;

// Why what was written is only put in, if it is.
function whyOnlyPut(text) {
  const only = text.trim();
  if (/^[/!]/.test(only)) return "This is a command. It stands in Claude's prompt: check it, and press Enter there.";
  if (ENDINGS.includes(only)) {
    return "This word ends Claude. It stands in Claude's prompt: press Enter there if you mean it, or clear it.";
  }
  return BECAME.get("put")[0];
}

// `mine` is the terminal that is shown, once it is known what runs in it.
function startWriting(mine, kind) {
  if (kind !== "claude" || writing?.mine === mine) return;
  const place = element("writing");
  const toggle = element("write");
  place.replaceChildren();
  const field = document.createElement("textarea");
  const label = added(place, "label", "Message to Claude", "title");
  label.htmlFor = field.id = "message";
  field.rows = LEAST_LINES;
  field.autocapitalize = "sentences";
  // Or it would be that of the page: the browser is to take the person's own.
  field.lang = "";
  // Until it is known whether it may.
  field.spellcheck = false;
  place.append(field);
  const actions = added(place, "div", "", "actions");
  const submit = addedButton(actions, "Send", "primary", () => send());
  addedButton(actions, "Close", "", () => {
    show(false);
    keep(false);
    toggle.focus();
  });
  const status = added(actions, "p", "");
  status.role = "status";
  const key = KNOWS_CMD ? "Cmd+Enter" : "Ctrl+Enter";
  added(place, "p", `Enter: new line. ${key}: send. Esc: back to the terminal.`, "keys");
  const checks = added(
    place,
    "p",
    "Your browser checks the spelling. Its enhanced spell check, if you switched that on, sends the text to the browser's maker.",
    "checks",
  );
  checks.hidden = true;

  // The height of one line of the terminal, about.
  const line = mine.term.options.fontSize * 1.25;
  const fitField = () => {
    if (place.hidden) return;
    field.rows = LEAST_LINES;
    while (field.rows < MOST_LINES && field.scrollHeight > field.clientHeight) field.rows += 1;
    while (field.rows > 2 && box.clientHeight < ROWS_LEFT * line) field.rows -= 1;
  };
  field.addEventListener("input", fitField);

  let isAsked = false;
  const askWhetherToCheck = async () => {
    if (isAsked) return;
    isAsked = true;
    const found = await ask(mine.path.replace(/\/terminals\/.*$/, "/settings")).catch(() => null);
    isAsked = found !== null;
    const checksIt = found !== null && (found.effective.spell_check.value ?? true);
    field.spellcheck = checksIt;
    checks.hidden = !checksIt;
    fitField();
  };

  const show = (isShown) => {
    place.hidden = !isShown;
    toggle.ariaExpanded = String(isShown);
    fitField();
    if (isShown) askWhetherToCheck();
  };
  // Not worth a word if it fails: the box is as somebody wants it now.
  let hasChosen = false;
  const keep = (isShown) => {
    hasChosen = true;
    change("PUT", "/api/me/preferences", { writing_box: isShown }).catch(() => {});
  };

  let isSending = false;
  const become = (isBusy) => {
    isSending = isBusy;
    field.readOnly = isBusy;
    submit.textContent = isBusy ? "Sending…" : "Send";
    // Not disabled, or it would lose the focus.
    submit.ariaDisabled = String(isBusy);
  };
  const send = async () => {
    if (isSending) return;
    // Two characters for one letter are one in Claude's prompt.
    const text = field.value.normalize("NFC");
    if (text.trim() === "") {
      status.textContent = "There is nothing to send yet.";
      return field.focus();
    }
    become(true);
    status.textContent = "";
    try {
      const answer = await change("POST", `${mine.path}/message`, { text, send: true });
      if (!answer) return askToSignIn(status);
      const [words, isOut] = BECAME.get(answer.said) ?? [NOT_KNOWN];
      status.textContent = answer.said === "put" ? whyOnlyPut(text) : words;
      if (!isOut) return;
      field.value = "";
      if (place.contains(document.activeElement)) field.focus();
    } catch (error) {
      status.textContent = error.isUnknown ? NOT_KNOWN : `Not sent: ${error.message}.`;
    } finally {
      become(false);
      fitField();
    }
  };
  field.addEventListener("keydown", (event) => {
    // An input method takes its keys first.
    if (event.isComposing || event.keyCode === 229) return;
    const { key: pressed, ctrlKey, metaKey, shiftKey, altKey } = event;
    if (pressed === "Enter" && ctrlKey !== metaKey && !shiftKey && !altKey) {
      event.preventDefault();
      if (!event.repeat) send();
    }
    if (pressed === "Escape") {
      event.preventDefault();
      mine.term.focus();
    }
  });

  writing = {
    mine,
    show,
    keep,
    focus: () => field.focus(),
  };
  drafts.push(() => field.value !== "");
  toggle.hidden = false;
  show(false);
  // Whoever is faster than the answer has chosen.
  ask("/api/me/preferences")
    .then((chosen) => writing?.mine === mine && !hasChosen && chosen?.writing_box && show(true))
    .catch(() => {});
}

function stopWriting() {
  writing = null;
  element("write").hidden = true;
  element("writing").hidden = true;
  element("writing").replaceChildren();
}

// Whether there is a box to go to from the terminal.
function goToWriting() {
  if (!writing || element("writing").hidden) return false;
  writing.focus();
  return true;
}

element("write").addEventListener("click", () => {
  const isShown = element("writing").hidden;
  writing.show(isShown);
  writing.keep(isShown);
  if (isShown) writing.focus();
});
for (const kind of ["keydown", "paste", "compositionend", "pointerdown"]) {
  element("writing").addEventListener(kind, noteUse, { capture: true, passive: true });
}
