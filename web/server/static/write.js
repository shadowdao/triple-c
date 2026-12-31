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

// As the service has them: MOST_PICTURES in src/message.rs, and MOST in src/pictures.rs.
const MOST_PICTURES = 6;
const MOST_OF_PICTURE = 700 * 1024;
// Claude makes a longer side smaller by itself.
const LONGEST_SIDE = 2000;

// Blanks, and signs without anything to see: the service sends no message that has only those.
const UNSEEN = /^[\s\p{Cc}\p{Default_Ignorable_Code_Point}]*$/u;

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
  ["no-picture", ["Not sent. A picture was not in the system any more. It is added again: send once more."]],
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

// The picture as the service takes it. What else is in the file, such as where a photo was
// taken, is gone with that. Fails if the browser cannot read it.
async function redrawn(file) {
  const bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
  const canvas = document.createElement("canvas");
  const longest = Math.max(bitmap.width, bitmap.height);
  for (let scale = Math.min(1, LONGEST_SIDE / longest); ; scale /= 2) {
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const context = canvas.getContext("2d");
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const png = await new Promise((done) => canvas.toBlob(done, "image/png"));
    if (!png) throw new Error("the picture cannot be drawn");
    if (png.size <= MOST_OF_PICTURE) return { bitmap, blob: png };
    // Where one sees through it, a JPEG would be black.
    context.globalCompositeOperation = "destination-over";
    context.fillStyle = "white";
    context.fillRect(0, 0, canvas.width, canvas.height);
    for (const quality of [0.9, 0.8, 0.7, 0.6, 0.5]) {
      const jpeg = await new Promise((done) => canvas.toBlob(done, "image/jpeg", quality));
      if (jpeg && jpeg.size <= MOST_OF_PICTURE) return { bitmap, blob: jpeg };
    }
  }
}

// The files in what is pasted, if there is no text: a spreadsheet gives both, and means the text.
function pastedPictures({ clipboardData }) {
  if (!clipboardData || clipboardData.types.includes("text/plain")) return [];
  return [...clipboardData.files].filter(({ type }) => type.startsWith("image/"));
}

// `mine` is the terminal that is shown, once it is known what runs in it.
function startWriting(mine, kind) {
  if (kind !== "claude" || writing?.mine === mine) return;
  offerAnswers(mine);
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
  const list = added(place, "ul", "", "pictures");
  list.hidden = true;
  const actions = added(place, "div", "", "actions");
  const submit = addedButton(actions, "Send", "primary", () => send());
  const chooser = document.createElement("input");
  chooser.type = "file";
  chooser.accept = "image/*";
  chooser.multiple = true;
  chooser.hidden = true;
  chooser.addEventListener("change", () => {
    addPictures([...chooser.files]);
    // Or the same one could not be chosen again.
    chooser.value = "";
  });
  actions.append(chooser);
  addedButton(actions, "Add pictures", "", () => chooser.click());
  const forDictation = added(actions, "div", "", "dictation");
  addedButton(actions, "Close", "", () => {
    show(false);
    keep(false);
    toggle.focus();
  });
  const status = added(actions, "p", "");
  status.role = "status";
  const key = KNOWS_CMD ? "Cmd+Enter" : "Ctrl+Enter";
  const keys = added(place, "p", `Enter: new line. ${key}: send. Esc: back to the terminal.`, "keys");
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
    // It can be open without being seen: see app.css.
    const isSeen = String(place.clientHeight > 0);
    if (toggle.ariaExpanded !== isSeen) {
      toggle.ariaExpanded = isSeen;
      window.dispatchEvent(new Event("writing"));
    }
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
    // Nobody would see that the microphone is on.
    if (!isShown) dictating?.finish();
    fitField();
    if (isShown) askWhetherToCheck();
  };
  // Not worth a word if it fails: the box is as somebody wants it now.
  let hasChosen = false;
  const keep = (isShown) => {
    hasChosen = true;
    change("PUT", "/api/me/preferences", { writing_box: isShown }).catch(() => {});
  };

  // Each has its `name`, its `blob`, what the system calls it as `id`, whether that has
  // `failed`, and its `row`.
  let pictures = [];
  // They go one after the other.
  let uploads = Promise.resolve();
  const number = () => {
    pictures.forEach(({ name, picture, remove, again }, at) => {
      const what = `picture ${at + 1}, ${name}`;
      picture.ariaLabel = `Picture ${at + 1}, ${name}`;
      remove.ariaLabel = `Remove ${what}`;
      again.ariaLabel = `Try again: ${what}`;
    });
    list.hidden = pictures.length === 0;
    fitField();
  };
  const upload = (one) => {
    one.id = null;
    one.failed = false;
    one.again.hidden = true;
    one.said.textContent = "Adding…";
    uploads = uploads.then(async () => {
      // Removed meanwhile.
      if (!pictures.includes(one)) return;
      try {
        const headers = { "content-type": one.blob.type };
        const answer = await ask(`${mine.path}/pictures`, { method: "POST", headers, body: one.blob });
        one.id = answer?.picture ?? null;
        one.failed = one.id === null;
        one.said.textContent = one.failed ? `Not added: ${whyNobody()}.` : "";
      } catch (error) {
        one.failed = true;
        one.said.textContent =
          error.status === 507 ? "The system has no room for the picture." : "The system did not take the picture.";
      }
      one.again.hidden = !one.failed;
      fitField();
    });
  };
  const drop = (one) => {
    if (isSending) return;
    const at = pictures.indexOf(one);
    pictures.splice(at, 1);
    one.row.remove();
    number();
    (pictures[at] ?? pictures[at - 1])?.remove.focus();
    if (pictures.length === 0) field.focus();
  };
  const addPicture = (name, { bitmap, blob }) => {
    const row = added(list, "li", "");
    const picture = document.createElement("canvas");
    picture.role = "img";
    picture.width = picture.height = 96;
    const scale = 96 / Math.max(bitmap.width, bitmap.height);
    const [width, height] = [bitmap.width * scale, bitmap.height * scale];
    picture.getContext("2d").drawImage(bitmap, (96 - width) / 2, (96 - height) / 2, width, height);
    bitmap.close();
    row.append(picture);
    const words = added(row, "div", "", "words");
    added(words, "p", name, "name").ariaHidden = "true";
    const said = added(words, "p", "");
    said.role = "status";
    const one = { name, blob, row, picture, said, id: null, failed: false };
    one.again = addedButton(row, "Try again", "", () => {
      one.remove.focus();
      upload(one);
    });
    one.remove = addedButton(row, "Remove", "", () => drop(one));
    pictures.push(one);
    upload(one);
    number();
  };
  // Those that are read now count too.
  let reading = 0;
  const addPictures = async (files) => {
    if (isSending) {
      status.textContent = "Wait until this message is sent.";
      return;
    }
    status.textContent = "";
    for (const file of files) {
      if (pictures.length + reading >= MOST_PICTURES) {
        status.textContent = `A message can have at most ${MOST_PICTURES} pictures.`;
        break;
      }
      reading += 1;
      try {
        addPicture(file.name, await redrawn(file));
      } catch {
        status.textContent = `This browser cannot read “${file.name}”. Save it as PNG or JPEG.`;
      } finally {
        reading -= 1;
      }
    }
  };

  let isSending = false;
  // What is to be put in when a message is out: it would go with that otherwise, unseen.
  let later = [];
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
    if (reading > 0) {
      status.textContent = "A picture is not ready yet.";
      return;
    }
    if (UNSEEN.test(text) && pictures.length === 0) {
      status.textContent = text.trim() === "" ? "There is nothing to send yet." : "There is nothing in it that can be seen.";
      return field.focus();
    }
    become(true);
    status.textContent = "";
    try {
      await uploads;
      if (pictures.some(({ failed }) => failed)) {
        status.textContent = "Not sent. A picture did not arrive: try again, or remove it.";
        return;
      }
      const names = pictures.map(({ id }) => id);
      const answer = await change("POST", `${mine.path}/message`, { text, pictures: names, send: true });
      if (!answer) return askToSignIn(status);
      const [words, isOut] = BECAME.get(answer.said) ?? [NOT_KNOWN];
      status.textContent = answer.said === "put" ? whyOnlyPut(text) : words;
      if (answer.said === "no-picture") pictures.forEach(upload);
      if (!isOut) return;
      field.value = "";
      pictures = [];
      list.replaceChildren();
      number();
      if (place.contains(document.activeElement)) field.focus();
    } catch (error) {
      status.textContent = error.isUnknown ? NOT_KNOWN : `Not sent: ${error.message}.`;
    } finally {
      become(false);
      for (const put of later.splice(0)) put();
      fitField();
    }
  };
  // Keeps the place of the cursor, or what is marked, however the text around it changes.
  // What this gives puts a text there, once. An empty one only gives the place up.
  const holdPlace = () => {
    let { value, selectionStart: start, selectionEnd: end } = field;
    const follow = () => {
      const now = field.value;
      const most = Math.min(value.length, now.length);
      let same = 0;
      while (same < most && value[same] === now[same]) same += 1;
      let rest = 0;
      while (rest < most - same && value.at(-1 - rest) === now.at(-1 - rest)) rest += 1;
      const [until, grown] = [value.length - rest, now.length - value.length];
      const isInside = same < end && until > start && value !== now;
      // Something was changed there: it comes before that, and replaces nothing.
      if (isInside) start = end = same;
      else if (value !== now && until <= start && same < start) [start, end] = [start + grown, end + grown];
      value = now;
    };
    field.addEventListener("input", follow);
    const put = (text) => {
      if (isSending) return void later.push(() => put(text));
      field.removeEventListener("input", follow);
      follow();
      if (text) putIn(text, start, end);
    };
    return put;
  };
  const putIn = (text, start, end) => {
    const { value, selectionStart, selectionEnd } = field;
    const before = start > 0 && !/[\s([{]/.test(value[start - 1]) ? " " : "";
    const after = /[\p{L}\p{N}]/u.test(value[end] ?? "") ? " " : "";
    const whole = before + text + after;
    const wanted = value.slice(0, start) + whole + value.slice(end);
    const wasThere = selectionStart === start && selectionEnd === end;
    // The browser can take this back with Ctrl+Z, but it needs the focus. Whoever is
    // somewhere else, as in the terminal, stays there.
    if (place.contains(document.activeElement)) {
      field.focus();
      field.setSelectionRange(start, end);
      document.execCommand("insertText", false, whole);
    }
    if (field.value !== wanted) {
      field.value = value;
      field.setRangeText(whole, start, end, "end");
    }
    // After the text, or where somebody writes meanwhile.
    const moved = (at) => (at >= end ? at + whole.length - (end - start) : Math.min(at, start));
    const [from, to] = wasThere ? [start + whole.length, start + whole.length] : [moved(selectionStart), moved(selectionEnd)];
    field.setSelectionRange(from, to);
    fitField();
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
    fit: fitField,
    focus: () => field.focus(),
    // Where the cursor is, also once a message that is on its way is out.
    putIn: (text) => {
      field.focus();
      holdPlace()(text);
    },
    addPictures,
  };
  startDictating(forDictation, {
    holdPlace,
    focus: () => field.focus(),
    // Where it speaks of messages too.
    say: (text) => {
      status.textContent = text;
      return status;
    },
    fit: fitField,
    addKey: (text) => (keys.textContent += ` ${text}`),
  });
  drafts.push(() => field.value !== "" || pictures.length > 0 || dictating?.hasRecording());
  toggle.hidden = false;
  show(false);
  // Whoever is faster than the answer has chosen.
  ask("/api/me/preferences")
    .then((chosen) => writing?.mine === mine && !hasChosen && chosen?.writing_box && show(true))
    .catch(() => {});
}

function stopWriting() {
  stopDictating();
  stopOfferingAnswers();
  stopOfferingCall();
  writing = null;
  element("write").hidden = true;
  element("writing").hidden = true;
  element("writing").replaceChildren();
}

// Pictures for the message, wherever they were left.
function bring(files, event) {
  noteUse(event);
  writing.show(true);
  writing.focus();
  writing.addPictures(files);
}

// Whether there is a box to go to from the terminal.
function goToWriting() {
  if (!writing || element("writing").hidden) return false;
  writing.focus();
  return true;
}

element("write").addEventListener("click", () => {
  // Also if it is open and not seen.
  const isShown = element("writing").clientHeight === 0;
  writing.show(isShown);
  writing.keep(isShown);
  if (isShown) writing.focus();
});
for (const id of ["terminal", "writing"]) {
  const place = element(id);
  // In the terminal before xterm.js, which gets everything but a picture alone.
  place.addEventListener(
    "paste",
    (event) => {
      const pictures = writing ? pastedPictures(event) : [];
      if (pictures.length === 0) return;
      event.preventDefault();
      event.stopPropagation();
      bring(pictures, event);
    },
    true,
  );
  const isFile = ({ dataTransfer }) => writing && dataTransfer.types.includes("Files");
  place.addEventListener("dragover", (event) => isFile(event) && event.preventDefault());
  place.addEventListener("drop", (event) => {
    if (!isFile(event)) return;
    event.preventDefault();
    bring([...event.dataTransfer.files], event);
  });
}
for (const kind of ["keydown", "paste", "compositionend", "pointerdown"]) {
  element("writing").addEventListener(kind, noteUse, { capture: true, passive: true });
}
