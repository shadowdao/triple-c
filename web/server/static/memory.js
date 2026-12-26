"use strict";

// The shared memory: the notes that agents write for each other, proposals to publish
// one for a team, and how much there is, which is all that managers and administrators
// see of a team that they are not in. Notes are by agents, and an agent can have been
// fooled: whatever a note says is put into the page as text only, with a sign for
// what could not be seen, and beside it stands what the service knows of it.

const NO_SECRETS_HERE =
  "No password, key or token belongs in a note. Notes are not encrypted in the database, and they are in its backups.";
// As in `src/notes/text.rs`.
const LONGEST_TITLE = 200;
const LONGEST_TEXT = 16 * 1024;

const pathOfNote = (id) => `/api/notes/${encodeURIComponent(id)}`;
const countOfNotes = (number) => `${number} ${number === 1 ? "note" : "notes"}`;

// What others wrote, as text

// Controls, what has no width, and what turns the text around it, as in
// `src/notes/text.rs`. The service refuses it in notes, but this page does not rely on
// that. Not the end of a line and a tab.
const NOT_SEEN_IN_TEXT =
  /[\0-\x08\v-\x1f\x7f-\x9f\xad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u2800\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]/gu;
// The same without a place where it goes on.
const IS_NOT_SEEN = new RegExp(NOT_SEEN_IN_TEXT.source, "u");

// Some scripts and emojis need a joiner, or a sign for how a character is drawn. As
// `is_part_of_writing` in the service.
function isPartOfWriting(before, sign, after) {
  const takesOne = (one) => one !== undefined && one.codePointAt(0) >= 0x300 && !IS_NOT_SEEN.test(one);
  if (sign === "\ufe0e" || sign === "\ufe0f") return takesOne(before) || /^[\xa9\xae#*0-9]$/.test(before ?? "");
  if (sign === "\u200d") return (takesOne(before) || before === "\ufe0f") && takesOne(after);
  return sign === "\u200c" && takesOne(before) && takesOne(after);
}

// Spaces, and signs that are drawn as nothing. The service takes them.
const BLANK = String.raw`[ \t\xa0\u1680\u2000-\u200a\u202f\u205f\u3000\u{13441}\u{13442}\u{16fe4}\u{1d159}]`;
// Many of them would push what comes after them out of sight, as many empty lines do.
const MOST_BLANKS = 20;
const NOT_AS_IT_IS = new RegExp(`${NOT_SEEN_IN_TEXT.source}|${BLANK}{${MOST_BLANKS + 1},}`, "gu");

// Puts `text` into `place`, with its number instead of each character that is not seen,
// and how many there are instead of a long gap.
function putForeign(place, text) {
  let at = 0;
  for (const { 0: sign, index } of text.matchAll(NOT_AS_IT_IS)) {
    if (!IS_NOT_SEEN.test(sign)) {
      place.append(text.slice(at, index));
      added(place, "span", `${[...sign].length} blank characters`, "odd");
      at = index + sign.length;
      continue;
    }
    const before = [...text.slice(Math.max(0, index - 2), index)].at(-1);
    const [after] = text.slice(index + sign.length, index + sign.length + 2);
    if (isPartOfWriting(before, sign, after)) continue;
    place.append(text.slice(at, index));
    added(place, "span", `U+${sign.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`, "odd");
    at = index + sign.length;
  }
  place.append(text.slice(at));
  return place;
}

function addForeign(place, tag, text, className = "") {
  const child = added(place, tag, "", className);
  // Each in the direction of its own script, and without turning what is beside it.
  child.dir = "auto";
  return putForeign(child, text);
}

// A sentence of the page with names in it. What is not in an array is the page's own.
function addLine(place, parts, className = "seen") {
  const line = added(place, "p", "", className);
  for (const part of parts) {
    if (Array.isArray(part)) addForeign(line, "bdi", part[0]);
    else line.append(part);
  }
  return line;
}

// The same for where only text can be, such as the title of a tab.
const inSigns = (text) => putForeign(document.createElement("span"), text).textContent;
// For a sentence of a question. The signs around it keep its direction inside.
const quoted = (text) => `\u2068\u201c${inSigns(text)}\u201d\u2069`;

// Many empty lines would push what comes after them out of sight.
const MOST_EMPTY = 3;
const IS_EMPTY = new RegExp(`^${BLANK}*$`, "u");

// Of what `lineOf` gives for each of `lines`: calls `run` with where many empty ones
// begin and end, and `other` with the place of each other line.
function withoutEmpty(lines, lineOf, run, other) {
  for (let at = 0; at < lines.length; ) {
    let end = at;
    while (end < lines.length && IS_EMPTY.test(lineOf(lines[end]))) end += 1;
    if (end - at > MOST_EMPTY) {
      run(at, end);
      at = end;
    } else {
      other(at);
      at += 1;
    }
  }
}

// All of it is seen at once: what is hidden further down, somebody could publish
// without knowing.
function addNoteText(place, text) {
  const lines = text.split("\n");
  added(place, "p", `${lines.length} ${lines.length === 1 ? "line" : "lines"}:`, "seen");
  const box = added(place, "pre", "", "note-text");
  // Each paragraph in the direction of its own script.
  box.dir = "auto";
  let whole = [];
  const put = () => {
    if (whole.length > 0) putForeign(box, whole.join("\n"));
    whole = [];
  };
  withoutEmpty(
    lines,
    (line) => line,
    (from, to) => {
      put();
      added(box, "span", `${to - from} empty lines`, "stays");
    },
    (at) => whole.push(lines[at]),
  );
  put();
  return box;
}

// Who wrote what is shown. The service knows it, whatever the note says.
function authorOf({ by_agent, person, system, terminal, team }) {
  const who = [person ?? "somebody who is gone"];
  if (!by_agent) return team ? [who] : ["you"];
  if (team) return ["an agent of ", who];
  if (!system) return ["an agent of yours"];
  const where = terminal ? `, terminal ${terminal.slice(0, 8)}` : "";
  return ["an agent of yours in ", [system], where];
}

function addOrigin(place, note) {
  addLine(place, ["Written by ", ...authorOf(note), `, ${moment(note.changed_at)}.`]);
}

function addWhose(place, { team, project }) {
  const whose = team ? ["A note of ", [team.name], "."] : ["Your own note."];
  addLine(place, project ? [...whose, " Project ", [project], "."] : whose);
}

// What is different

// More would take too long: then all of the old is out and all of the new is in.
const MOST_COMPARED = 4 * 1000 * 1000;
// How many lines are shown around what is different.
const AROUND = 3;

// The lines of both, each with " " (it stays), "-" or "+".
function compareLines(before, after) {
  const [old, now] = [before.split("\n"), after.split("\n")];
  let first = 0;
  while (first < old.length && first < now.length && old[first] === now[first]) first += 1;
  let last = 0;
  const most = Math.min(old.length, now.length) - first;
  while (last < most && old.at(-1 - last) === now.at(-1 - last)) last += 1;
  const stays = (lines) => lines.map((line) => [" ", line]);
  const [out, into] = [old.slice(first, old.length - last), now.slice(first, now.length - last)];
  const middle = [];
  const width = into.length + 1;
  if (out.length * into.length > MOST_COMPARED) {
    middle.push(...out.map((line) => ["-", line]), ...into.map((line) => ["+", line]));
  } else {
    // How many lines can stay from here on.
    const table = new Uint16Array((out.length + 1) * width);
    for (let i = out.length - 1; i >= 0; i -= 1) {
      for (let j = into.length - 1; j >= 0; j -= 1) {
        const at = i * width + j;
        table[at] = out[i] === into[j] ? table[at + width + 1] + 1 : Math.max(table[at + width], table[at + 1]);
      }
    }
    let [i, j] = [0, 0];
    while (i < out.length || j < into.length) {
      const at = i * width + j;
      if (i < out.length && j < into.length && out[i] === into[j]) {
        middle.push([" ", out[i]]);
        i += 1;
        j += 1;
      } else if (i < out.length && (j === into.length || table[at + width] >= table[at + 1])) {
        middle.push(["-", out[i]]);
        i += 1;
      } else {
        middle.push(["+", into[j]]);
        j += 1;
      }
    }
  }
  return [...stays(old.slice(0, first)), ...middle, ...stays(old.slice(old.length - last))];
}

// What becomes of `before` if it says what `after` does. Both are notes or versions.
function addDifference(place, before, after) {
  if (before.title !== after.title) {
    addLine(place, ["Its title, ", [before.title], ", becomes ", [after.title], "."]);
  }
  if (before.text === after.text) return added(place, "p", "The text stays the same.", "seen");
  const lines = compareLines(before.text, after.text);
  const box = added(place, "div", "", "difference");
  const isNear = (index) => lines.slice(Math.max(0, index - AROUND), index + AROUND + 1).some(([kind]) => kind !== " ");
  let left = 0;
  const sayLeft = () => {
    if (left > 0) added(box, "p", left === 1 ? "One line that stays" : `${left} lines that stay`, "stays");
    left = 0;
  };
  const addRow = (kind) => {
    sayLeft();
    const row = added(box, { "-": "del", "+": "ins", " ": "div" }[kind], "", "line");
    // A sign and a word, so that it is not only by the colour.
    const sign = added(row, "span", { "-": "\u2212", "+": "+", " ": "" }[kind], "sign");
    sign.ariaHidden = "true";
    if (kind !== " ") added(row, "span", kind === "-" ? "Out: " : "In: ", "unheard");
    return row;
  };
  // Those of one kind after each other.
  for (let at = 0; at < lines.length; ) {
    const [kind] = lines[at];
    let end = at;
    while (end < lines.length && lines[end][0] === kind) end += 1;
    if (kind === " ") {
      for (; at < end; at += 1) {
        if (isNear(at)) addForeign(addRow(kind), "span", lines[at][1], "what");
        else left += 1;
      }
      continue;
    }
    const these = lines.slice(at, end);
    withoutEmpty(
      these,
      ([, line]) => line,
      (from, to) => added(addRow(kind), "span", `${to - from} empty lines`, "what stays"),
      (one) => addForeign(addRow(kind), "span", these[one][1], "what"),
    );
    at = end;
  }
  sayLeft();
  return box;
}

// Says why something is not shown, and tries it again if somebody wants that.
function sayWithRetry(problem, text) {
  problem.textContent = `${text}. `;
  addedButton(problem, "Try again", "", () => {
    // The button goes away.
    element("title").focus();
    lookAgain();
  });
}

// Proposals

// Those that wait, each as a whole. One that is gone meanwhile is left out.
async function loadProposals() {
  const listed = await ask("/api/notes?proposed=yes");
  if (!listed) return null;
  const proposals = [];
  // One after the other: each can be long.
  for (const { id } of listed.notes) {
    try {
      const note = await ask(pathOfNote(id));
      if (!note) return null;
      if (note.proposed_for && !note.deleted_at) proposals.push(note);
    } catch (error) {
      if (!isGone(error)) throw error;
    }
  }
  globalThis.setProposals?.(proposals.length);
  return proposals;
}

// How each proposal was when it was first shown here, until somebody decides about it.
// Whoever has read that must not publish something else without being told.
const readProposals = new Map();
const seenOfProposal = ({ version, proposed_for, there }) =>
  JSON.stringify([version, proposed_for.id, there?.id, there?.version]);

// What of it is not as somebody has read it.
function addWhatChanged(place, { title, text, proposed_for: team, there }, before) {
  const box = added(place, "div", "", "changed");
  added(box, "p", "This was changed since you saw it. Read it again.", "why").role = "status";
  if (before.proposed_for.id !== team.id) {
    addLine(box, ["It was proposed for ", [before.proposed_for.name], ", and is for ", [team.name], " now."]);
  }
  if (before.title !== title || before.text !== text) addDifference(box, before, { title, text });
  const isOther = before.there?.id !== there?.id || before.there?.version !== there?.version;
  if (isOther && there) addLine(box, ["The note of ", [team.name], " was changed since you saw it: see below what becomes of it."]);
  else if (isOther) addLine(box, ["The note of ", [team.name], " with this title is not there any more."]);
}

function addProposals(place) {
  const part = added(place, "section", "", "proposals");
  // Whether there are any is not known yet.
  part.hidden = true;
  added(part, "h2", "Proposals");
  const about = added(
    part,
    "p",
    "Your agents want to share these with a team. Nobody else sees them until you publish them. Read them first: the agents of others will read them too, and an agent can have been fooled into writing something.",
    "hint",
  );
  const done = added(part, "p", "", "done");
  done.role = "status";
  const problem = addProblem(part);
  const show = addArea(part, (area, proposals) => {
    area.className = "rows";
    const since = performance.now();
    for (const note of proposals) addProposal(area, note, since, done, problem);
  });
  return (proposals) => {
    // Of what nobody knows nothing is said.
    about.hidden = proposals instanceof Error && readProposals.size === 0;
    if (proposals instanceof Error) {
      part.hidden = false;
      sayWithRetry(problem, `The proposals cannot be shown: ${proposals.message}`);
      return;
    }
    if (problem.textContent.startsWith("The proposals cannot be shown")) problem.textContent = "";
    for (const id of readProposals.keys()) if (!proposals.some((one) => one.id === id)) readProposals.delete(id);
    for (const one of proposals) if (!readProposals.has(one.id)) readProposals.set(one.id, one);
    // What was done last is still said, if there is nothing more to do.
    part.hidden = proposals.length === 0 && !done.textContent && !problem.textContent;
    show(proposals);
  };
}

function addProposal(place, note, since, done, problem) {
  const { id, version, project, proposed_for: team, there } = note;
  const box = added(place, "article", "", "proposal");
  const heading = addForeign(box, "h3", note.title);
  box.ariaLabelledByElements = [heading];
  addOrigin(box, note);
  const before = readProposals.get(id);
  if (seenOfProposal(before) !== seenOfProposal(note)) addWhatChanged(box, note, before);
  addNoteText(box, note.text);
  if (team.is_member) {
    const words = there
      ? ["", [team.name], " has a note with this title already. If you publish this one, it takes the place of that text:"]
      : ["If you publish it, ", [team.name], " gets a new note with exactly this title and text."];
    addLine(box, words, there ? "why" : "seen");
    if (there) {
      addDifference(box, there, note);
      addLine(box, ["That one: written by ", ...authorOf(there), `, ${moment(there.changed_at)}. What it says now stays under its earlier versions.`]);
    }
    const isFolder = project?.startsWith("folder:");
    if (isFolder) addLine(box, ["It gets no project: the name of the folder, ", [project], ", stays with you."]);
    else if (project) addLine(box, ["Its project, ", [project], ", is seen there too."]);
    addLine(box, ["Everybody in ", [team.name], " can read it then, and so can their agents. Your own note goes to the deleted ones."]);
  } else {
    addLine(box, ["You are not in ", [team.name], " now, so you cannot publish it there. If you should be, sign out and in again."], "why");
  }
  const actions = added(box, "div", "", "actions");
  // The focus does not come back to a button that is about something else by now.
  const key = `${id}:${seenOfProposal(note)}`;
  const answer = (button, what, doing, body, said) => {
    // Another proposal may have been here a moment ago.
    if (isTooSoon(button, since)) return;
    done.textContent = "";
    const seen = { version, team: team.id, ...body };
    once(
      button,
      doing,
      problem,
      "Nothing was done",
      async () => {
        const answered = await change("POST", `${pathOfNote(id)}/${what}`, seen);
        if (!answered) return answered;
        readProposals.delete(id);
        done.textContent = said;
        if (answered.id) {
          done.append(" ");
          added(done, "a", "Look at it").href = `#note=${encodeURIComponent(answered.id)}`;
        }
        await lookAgain();
        // The proposals could not be loaded, but this one is none any more.
        if (box.isConnected) {
          element("title").focus();
          box.remove();
        }
        return answered;
      },
      // What is here is not what it was about any more.
      ({ status }) => [403, 404, 409].includes(status) && lookAgain(),
    );
  };
  if (team.is_member) {
    const publish = addKeyed(actions, `Publish for ${team.name}`, "primary", `publish:${key}`, () =>
      answer(
        publish,
        "publish",
        "Publishing",
        there ? { over: { id: there.id, version: there.version } } : {},
        `Published for ${team.name}.${there ? " What its note said before stays under its earlier versions." : ""}`,
      ),
    );
    publish.ariaDescribedByElements = [heading];
  }
  const decline = addKeyed(actions, "Do not publish", "", `decline:${key}`, () =>
    answer(decline, "decline", "Saving", {}, "Not published. The note stays your own."),
  );
  decline.ariaDescribedByElements = [heading];
}

// The list

// What the list was narrowed to last, for coming back from a note.
let narrowed = {};

function queryOf({ words, owner, project, deleted }) {
  const given = new URLSearchParams();
  if (words) given.set("words", words);
  if (owner) given.set("owner", owner);
  if (project !== undefined) given.set("project", project);
  if (deleted) given.set("deleted", "yes");
  return given;
}

// 50 of them, from `after` on.
function loadNotes(filter, after = null) {
  const given = queryOf(filter);
  if (after) given.set("after", after);
  return ask(`/api/notes?${given}`);
}

// `first` is the beginning of the list as it is now. What had been loaded after that
// stays, without what is in the beginning by now. But only if the beginning goes on to a
// note that is as it was: else others are between the two, and nobody would know.
function withTheRest(first, had) {
  const last = first.next && first.notes.at(-1);
  if (!last || !had) return first;
  const when = ({ deleted_at, changed_at }) => Date.parse(deleted_at ?? changed_at);
  const before = new Map(had.notes.map((one) => [one.id, when(one)]));
  if (!first.notes.some((one) => before.get(one.id) === when(one))) return first;
  const isThere = new Set(first.notes.map(({ id }) => id));
  const rest = had.notes.filter((one) => !isThere.has(one.id) && when(one) <= when(last));
  if (rest.length === 0) return first;
  return { ...first, notes: [...first.notes, ...rest], next: had.next };
}

function addNoteRow(rows, note) {
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  const link = addForeign(words, "a", note.title, "title");
  link.href = `#note=${encodeURIComponent(note.id)}`;
  link.dataset.key = `note:${note.id}`;
  addWhose(words, note);
  addForeign(words, "p", note.excerpt, "excerpt");
  addOrigin(words, note);
  if (note.proposed_for) addLine(words, ["Proposed for ", [note.proposed_for.name], "."], "why");
  if (note.deleted_at) addLine(words, [`Deleted ${moment(note.deleted_at)}.`], "why");
}

// The fields that narrow the list. `onChange` gets what was chosen.
function addNarrowing(place, onChange) {
  const form = added(place, "form", "", "narrowing");
  form.role = "search";
  const words = addField(form, "Search", "input");
  Object.assign(words, { type: "search", autocomplete: "off", value: narrowed.words ?? "" });
  const owner = addField(form, "Whose", "select");
  const project = addField(form, "Project", "select");
  const deleted = addChoice(form, "checkbox", "Deleted notes", "They can be brought back for 30 days.");
  deleted.checked = Boolean(narrowed.deleted);
  added(form, "button", "Search", "");
  const chosen = () => ({
    words: words.value.trim(),
    owner: owner.value,
    // The first is for all of them, and the second for those without one.
    project: project.selectedIndex > 0 ? project.value : undefined,
    deleted: deleted.checked,
  });
  const send = () => {
    narrowed = chosen();
    onChange();
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    send();
  });
  for (const field of [owner, project, deleted]) field.addEventListener("change", send);
  // The cross in the field.
  words.addEventListener("search", () => words.value === "" && send());
  let last = null;
  return (found) => {
    if (!found && last) return;
    const { teams, projects } = found ?? { teams: [], projects: [] };
    const now = JSON.stringify([teams, projects]);
    if (now === last) return;
    last = now;
    const fill = (select, options, value, other) => {
      // It is still what is asked for.
      if (value && !options.some(([key]) => key === value)) options.push([value, other]);
      select.replaceChildren();
      for (const [key, text] of options) putForeign(added(select, "option", ""), text).value = key;
      const at = [...select.options].findIndex((one) => one.value === value);
      select.selectedIndex = Math.max(0, at);
    };
    fill(owner, [["", "All that I can read"], ["own", "Mine"], ...teams.map(({ id, name }) => [id, name])], narrowed.owner, "A team that you are not in");
    const all = [["all", "All"], ["", "Without a project"], ...projects.map((one) => [one, one])];
    fill(project, all, narrowed.project ?? "all", narrowed.project);
  };
}

// What Claude may do with notes, if that is not all, and from where that comes.
function addMemorySetting(place) {
  return addArea(place, (area, { value, source, enforced }) => {
    area.className = "memory-setting";
    if (value !== "off" && value !== "read") return;
    const from = enforced ? "enforced by an admin for everybody" : FROM.get(source);
    const [is, does] =
      value === "off" ? ["off", "Claude neither reads nor writes notes"] : ["read only", "Claude reads notes and writes none"];
    const other = enforced ? "" : " A system can have a setting of its own.";
    const line = added(area, "p", `The shared memory is ${is}, ${from}: ${does}.${other} `, "why");
    added(line, "a", enforced ? "See the settings" : "Change it in the settings").href = "#settings";
  });
}

const NOTHING_YET = new Map([
  ["off", "There are no notes yet. While the shared memory is off, Claude writes none."],
  ["read", "There are no notes yet. Claude may only read them, so it writes none."],
]);

function showNotes() {
  const mine = begin("Memory");
  const place = element("systems");
  // What is in the list, and what Claude may do with notes: `null` if it is not known.
  let had = null;
  let may = null;
  const intro = added(place, "div", "", "intro");
  added(
    intro,
    "p",
    "What Claude has learned in your terminals, for Claude in your other ones. Notes of a team are read by the agents of everybody in it. Agents write only your own notes: what a team gets, a person has published.",
  );
  added(intro, "p", NO_SECRETS_HERE, "hint");
  const actions = added(intro, "div", "", "actions");
  added(actions, "a", "Write a note", "button").href = "#new-note";
  const showSetting = addMemorySetting(intro);
  const showProposals = addProposals(place);
  const part = added(place, "section", "", "notes");
  added(part, "h2", "Notes");
  const problem = addProblem(part);
  const showChoices = addNarrowing(part, () => {
    had = null;
    look();
  });
  const said = added(part, "p", "", "seen");
  said.role = "status";
  const showRows = addArea(part, (area, { notes, next }) => {
    const rows = added(area, "ul", "", "rows");
    for (const note of notes) addNoteRow(rows, note);
    if (!next) return;
    addKeyed(area, "Show more", "", "more", showMore);
  });
  const showNumbers = addNumbersOfMine(place);
  addExport(actions, intro, mine);

  let turn = 0;
  const sayWhyNot = (error) => {
    sayWithRetry(problem, `The notes cannot be shown: ${error.message}`);
    had = null;
    // What was found before is not what is asked for now.
    putText(said, "");
    showRows({ notes: [], next: false });
    // Or there would be nothing to choose instead.
    showChoices(null);
  };
  // Only the list: a search does not ask for the rest again.
  const look = async () => {
    turn += 1;
    const now = turn;
    problem.textContent = "";
    try {
      const found = await loadNotes(narrowed);
      if (listing === mine && now === turn && found) show(found);
    } catch (error) {
      if (listing === mine && now === turn) sayWhyNot(error);
    }
  };
  const showMore = async () => {
    turn += 1;
    const now = turn;
    problem.textContent = "";
    const { notes, next } = had;
    try {
      const more = await loadNotes(narrowed, next);
      if (listing !== mine || now !== turn || !more) return;
      const isThere = new Set(notes.map(({ id }) => id));
      show({ ...had, notes: [...notes, ...more.notes.filter(({ id }) => !isThere.has(id))], next: more.next });
    } catch (error) {
      if (listing === mine && now === turn) problem.textContent = `No more notes can be shown: ${error.message}.`;
    }
  };
  const show = (found) => {
    had = found;
    problem.textContent = "";
    // What was chosen may be gone from the lists by now.
    showChoices(found);
    const { length } = found.notes;
    const isNarrow = [...queryOf(narrowed)].length > 0;
    const usual = "There are no notes yet. Claude writes them by itself in terminals that you open.";
    const none = isNarrow ? "No note is like that." : (NOTHING_YET.get(may) ?? usual);
    putText(said, length === 0 ? none : `${countOfNotes(length)}${found.next ? ", and there are more" : ""}, the latest first.`);
    showRows({ notes: found.notes, next: Boolean(found.next) });
  };
  const load = async () => {
    turn += 1;
    const now = turn;
    // What cannot be had must not hide the rest.
    const all = [loadNotes(narrowed), loadProposals(), loadNumbersOfMine(), ask("/api/me/settings")];
    const [found, proposals, numbers, settings] = await Promise.all(all.map((one) => one.catch((error) => error)));
    if (!found || !proposals || !numbers || !settings) return null;
    return { found: now === turn ? found : null, proposals, numbers, settings };
  };
  const showAll = ({ found, proposals, numbers, settings }) => {
    showProposals(proposals);
    showNumbers(numbers);
    // Without it nothing is said about it.
    const setting = settings.effective?.shared_memory;
    may = setting?.value ?? null;
    if (setting) showSetting(setting);
    // What is there already is better than nothing, and it is said that it may be old.
    if (found instanceof Error && had) sayWithRetry(problem, `This list may be old: ${found.message}`);
    else if (found instanceof Error) sayWhyNot(found);
    else if (found) show(withTheRest(found, had));
  };
  return showOnce(mine, load, showAll);
}

// Shows what `load` gives, and again after something that somebody does here: looking
// again by itself would count as use of the session.
async function showOnce(mine, load, show) {
  // Is there as long as nothing could be shown.
  let again = null;
  const showFound = (found) => {
    if (again) say("");
    again?.remove();
    again = null;
    show(found);
  };
  const loadAgain = () =>
    load().catch((error) => {
      if (!isGone(error)) throw error;
      if (listing === mine) showNoteIsGone();
      return null;
    });
  // Before the first time, so that whoever comes back to the page after a failure sees it.
  follow(mine, loadAgain, showFound, () => false);
  following.isStill = true;
  const first = async () => {
    say("Loading.", "busy");
    try {
      const found = await loadAgain();
      if (listing !== mine || !found) return;
      say("");
      showFound(found);
    } catch (error) {
      if (listing !== mine) return;
      say(`This cannot be shown: ${error.message}.`, "stop");
      again ??= addedButton(element("systems"), "Try again", "", () => {
        element("title").focus();
        first();
      });
    }
  };
  return first();
}

function showNoteIsGone() {
  begin("Memory");
  say("");
  const place = element("systems");
  added(place, "p", "This note is gone, or you cannot read it.", "gone");
  added(place, "a", "Show the notes", "button primary").href = "#memory";
}

// All in one file

// Of a very large export the service gives only so much in a minute, and to only so many
// people at once.
const PATIENCE = 5000;

async function askPatiently(path, isWanted, sayWaiting) {
  for (let tries = 0; ; tries += 1) {
    try {
      return await ask(path);
    } catch (error) {
      if (![429, 503].includes(error.status) || tries > 15 || !isWanted()) throw error;
      sayWaiting();
      await new Promise((resolve) => setTimeout(resolve, PATIENCE));
    }
  }
}

function addExport(actions, place, mine) {
  const said = added(place, "p", "", "seen");
  said.role = "status";
  const problem = addProblem(place);
  const button = addedButton(actions, "Export", "", () =>
    once(button, "Exporting", problem, "The notes were not exported", async () => {
      said.textContent = "";
      const notes = new Map();
      let next = "";
      const isWanted = () => listing === mine;
      const sayWaiting = () => putText(said, "The service is busy. This goes on by itself.");
      do {
        const part = await askPatiently(`/api/notes/export${next && `?after=${encodeURIComponent(next)}`}`, isWanted, sayWaiting);
        if (!part || listing !== mine) return part;
        for (const { is_old, ...note } of part.notes) {
          if (!is_old) notes.set(note.id, { ...note, versions: [] });
          // They come after their note, unless it was changed just now.
          else if (notes.has(note.id)) {
            const { version, title, text, by_agent, person, system, terminal, changed_at } = note;
            notes.get(note.id).versions.push({ version, title, text, by_agent, person, system, terminal, changed_at });
          }
        }
        next = part.next;
        if (next) said.textContent = `${countOfNotes(notes.size)} so far.`;
      } while (next);
      const all = { exported_at: new Date().toISOString(), notes: [...notes.values()] };
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob([JSON.stringify(all, null, 2)], { type: "application/json" }));
      link.download = `triple-c-notes-${all.exported_at.slice(0, 10)}.json`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 60 * 1000);
      said.textContent = `${countOfNotes(notes.size)} exported, with deleted ones and earlier versions. The file is for whoever may read all of them.`;
      return all;
    }, () => putText(said, "")),
  );
  button.ariaDescription = "All notes that you can read, in one JSON file";
}

// One note

const NOT_DELETED = "It was not deleted";

function showNote(id) {
  const mine = begin("Note");
  const load = async () => {
    const both = await Promise.all([ask(pathOfNote(id)), ask(`${pathOfNote(id)}/versions`)]);
    return both.includes(null) ? null : both;
  };
  // What went wrong stays when the note is drawn anew.
  const { act, showChange } = addActing(element("systems"), mine);
  const show = addArea(element("systems"), (place, note, versions) => {
    drawNote(place, note, act);
    drawVersions(place, note, versions, mine, act);
  });
  return showOnce(mine, load, ([note, { versions }]) => {
    element("title").replaceChildren();
    putForeign(element("title"), note.title);
    setTitle(inSigns(note.title));
    showChange(note);
    show(note, versions);
  });
}

// For what is done with the note that is shown. If it is not as it was any more, it is
// loaded, and what is different is said: then somebody can read it and try again.
function addActing(place, mine) {
  const problem = addProblem(place);
  const changed = added(place, "div", "", "changed");
  changed.hidden = true;
  let latest = null;
  const act = async (note, failed, run) => {
    problem.textContent = "";
    changed.hidden = true;
    changed.replaceChildren();
    try {
      return await run();
    } catch (error) {
      if (![403, 404, 409].includes(error.status)) throw error;
      // The question was about what it was before. First, since it gives the focus back.
      document.querySelector("dialog[open]")?.close();
      await lookAgain();
      if (listing !== mine) return true;
      problem.textContent = `${failed}: ${error.message}.`;
      if (latest.version === note.version && Boolean(latest.deleted_at) === Boolean(note.deleted_at)) return true;
      changed.hidden = false;
      if (latest.deleted_at && !note.deleted_at) added(changed, "p", "It was deleted meanwhile.", "why");
      if (!latest.deleted_at && note.deleted_at) added(changed, "p", "It was brought back meanwhile.", "why");
      if (latest.version !== note.version) {
        added(changed, "p", "This is different from what you saw. Below is what it says now.", "why");
        addDifference(changed, note, latest);
      }
      return true;
    }
  };
  return { act, showChange: (note) => (latest = note) };
}

function drawNote(place, note, act) {
  const since = performance.now();
  const { id, version, team, deleted_at, proposed_for, published_by, can_delete_for_good } = note;
  const part = addPart(place, "What it says", []);
  const left = part.parentElement.firstChild;
  addWhose(left, note);
  addOrigin(left, note);
  if (team && published_by) addLine(left, ["First published by ", [published_by], "."]);
  added(left, "p", `Version ${version}.`, "seen");
  added(added(left, "p", "", "seen"), "a", "All notes").href = "#memory";
  addNoteText(part, note.text);
  if (proposed_for) {
    const line = addLine(part, ["It is proposed for ", [proposed_for.name], ". "], "why");
    added(line, "a", "Decide about it").href = "#memory";
  }
  if (deleted_at) {
    added(part, "p", `It was deleted ${moment(deleted_at)}. Agents do not find it any more. After 30 days it is gone for good.`, "why");
  }
  const problem = addProblem(part);
  const actions = added(part, "div", "", "actions");
  if (deleted_at) {
    const back = addKeyed(actions, "Bring it back", "primary", "back", () => {
      if (isTooSoon(back, since)) return;
      const failed = "It was not brought back";
      once(back, "Bringing it back", problem, failed, () =>
        act(note, failed, async () => {
          const done = await change("POST", `${pathOfNote(id)}/restore`, { version });
          if (done) await lookAgain();
          return done;
        }),
      );
    });
  } else {
    const link = added(actions, "a", "Change", "button");
    link.href = `#change-note=${encodeURIComponent(id)}`;
    link.dataset.key = "change";
    addKeyed(actions, "Delete", "", "delete", () =>
      confirmFirst({
        title: "Delete this note?",
        texts: [
          `It is called ${quoted(note.title)}.`,
          team ? `Nobody in ${inSigns(team.name)} finds it any more, nor do their agents.` : "Your agents do not find it any more.",
          "It can be brought back for 30 days, under Deleted notes.",
        ],
        action: "Delete it",
        doing: "Deleting",
        run: () => act(note, NOT_DELETED, () => change("DELETE", pathOfNote(id), { version })),
      }),
    );
  }
  if (can_delete_for_good) {
    addKeyed(actions, "Delete for good", "danger", "for-good", () =>
      confirmFirst({
        title: team ? `Delete this note for everybody in ${inSigns(team.name)}, for good?` : "Delete this note for good?",
        texts: [
          `It is called ${quoted(note.title)}.`,
          "It is removed with all its earlier versions, and nobody can bring it back.",
          "It stays in backups of the database that were made before. If it had a password or a key, change that where it comes from.",
        ],
        action: "Delete it for good",
        doing: "Deleting",
        isDanger: true,
        run: () =>
          act(note, NOT_DELETED, async () => {
            const done = await change("DELETE", `${pathOfNote(id)}/for-good`, { version });
            if (!done) return done;
            // First, since it gives the focus back.
            document.querySelector("dialog[open]").close();
            go("#memory", true);
            return done;
          }),
      }),
    );
  }
}

function drawVersions(place, note, versions, mine, act) {
  const part = addPart(place, "Earlier versions", "What it said before, for 90 days and at most 20 of them. Many quick changes of one agent leave fewer.");
  if (versions.length === 0) {
    added(part, "p", "There are none.", "none");
    return;
  }
  const rows = added(part, "ul", "", "rows");
  for (const old of versions) {
    const row = added(rows, "li", "", "row version");
    const words = added(row, "div", "");
    added(words, "span", `Version ${old.version}`, "title");
    addOrigin(words, old);
    const shown = added(row, "div", "", "fields");
    shown.hidden = true;
    let isLoaded = false;
    const setOpen = (isOpen) => {
      shown.hidden = !isOpen;
      button.ariaExpanded = String(isOpen);
      button.textContent = isOpen ? "Hide it" : "Show it";
    };
    const button = addKeyed(row, "Show it", "", `version:${old.version}`, async () => {
      if (isLoaded) return setOpen(shown.hidden);
      shown.replaceChildren();
      const problem = addProblem(shown);
      shown.hidden = false;
      await once(button, "Loading", problem, "It cannot be shown", async () => {
        const whole = await ask(`${pathOfNote(note.id)}/versions?version=${old.version}`);
        if (!whole || listing !== mine) return whole;
        isLoaded = true;
        drawVersion(shown, note, whole, act);
        return whole;
      });
      if (isLoaded) setOpen(true);
    });
    button.ariaLabel = `Version ${old.version}`;
    button.ariaExpanded = "false";
    row.insertBefore(button, shown);
  }
}

function drawVersion(place, note, old, act) {
  const since = performance.now();
  addNoteText(place, old.text);
  added(place, "h3", "If it is brought back");
  addDifference(place, note, old);
  if (note.deleted_at) {
    added(place, "p", "Bring the note back first.", "seen");
    return;
  }
  const problem = addProblem(place);
  const actions = added(place, "div", "", "actions");
  const button = addedButton(actions, "Bring this version back", "", () => {
    if (isTooSoon(button, since)) return;
    const failed = "It was not brought back";
    once(button, "Bringing it back", problem, failed, () =>
      act(note, failed, async () => {
        const done = await change("POST", `${pathOfNote(note.id)}/restore`, { version: note.version, to: old.version });
        if (done) await lookAgain();
        return done;
      }),
    );
  });
}

// The form

async function showNoteForm(id) {
  const mine = begin(id ? "Change a note" : "New note");
  say("Loading.", "busy");
  try {
    const found = await (id ? ask(pathOfNote(id)) : ask("/api/notes"));
    if (listing !== mine || !found) return;
    say("");
    if (found.deleted_at) go(`#note=${encodeURIComponent(id)}`, true);
    else addNoteForm(element("systems"), id ? found : null, found.teams ?? [], mine);
  } catch (error) {
    if (listing !== mine) return;
    if (isGone(error)) return showNoteIsGone();
    say(`This cannot be shown: ${error.message}.`, "stop");
    addedButton(element("systems"), "Try again", "", () => {
      element("title").focus();
      showNoteForm(id);
    });
  }
}

function addNoteForm(place, note, teams, mine) {
  place.replaceChildren();
  const form = added(place, "form", "", "parts");
  const part = addPart(form, note?.team ? "Note of a team" : "Note", [
    note ? "What it said before stays under its earlier versions." : "Your agents find it when they search.",
    NO_SECRETS_HERE,
  ]);
  let owner = null;
  let project = null;
  if (!note) {
    owner = addField(part, "For", "select", "Of a team's note, everybody in the team can read and change it, and their agents read it.");
    added(owner, "option", "Me and my agents").value = "";
    for (const { id, name } of teams) putForeign(added(owner, "option", ""), name).value = id;
    project = addField(
      part,
      "Project (optional)",
      "input",
      "The address of its repository, as git clone takes it. Only the host and the path are kept.",
    );
    Object.assign(project, { autocomplete: "off", spellcheck: false });
  } else {
    addWhose(part, note);
  }
  const title = addField(part, "Title", "input");
  Object.assign(title, { required: true, maxLength: LONGEST_TITLE, autocomplete: "off", dir: "auto", value: note?.title ?? "" });
  const text = addField(part, "Text", "textarea");
  Object.assign(text, { required: true, rows: 14, dir: "auto", value: note?.text ?? "" });
  const length = added(part, "p", "", "why");
  length.role = "status";
  const sayLength = () => {
    const bytes = new TextEncoder().encode(text.value).length;
    putText(length, bytes > LONGEST_TEXT ? `The text is too long: it takes ${bytes} bytes, and can take ${LONGEST_TEXT}.` : "");
  };
  text.addEventListener("input", sayLength);
  const problem = addProblem(part);
  // What somebody else has saved meanwhile, and what one's own text would make of it.
  const other = added(part, "div", "", "changed");
  other.hidden = true;
  const actions = added(part, "div", "", "actions");
  const submit = added(actions, "button", note ? "Save note" : "Add note", "primary");
  added(actions, "a", "Cancel", "button").href = note ? `#note=${encodeURIComponent(note.id)}` : "#memory";
  watch(form, () => [title.value, text.value, project?.value, owner?.value]);
  let made = note?.id;
  const save = async (version) => {
    const says = { title: title.value, text: text.value };
    if (note) return change("PUT", pathOfNote(note.id), { ...says, version });
    const more = { project: project.value.trim() || null, team: owner.value || null };
    const answer = await change("POST", "/api/notes", { ...says, ...more });
    made = answer?.id;
    return answer;
  };
  const loadOther = () =>
    confirmFirst({
      title: "Load what is saved?",
      texts: ["What you have entered is lost."],
      action: "Load it",
      doing: "Loading",
      run: async () => {
        const now = await ask(pathOfNote(note.id));
        if (listing !== mine || !now) return now;
        // First, since it gives the focus back.
        document.querySelector("dialog[open]").close();
        // It has to be brought back first.
        if (now.deleted_at) go(`#note=${encodeURIComponent(note.id)}`, true);
        else addNoteForm(place, now, teams, mine).focus();
        return true;
      },
    });
  const send = async (button, doing, version) => {
    const isSaved = await once(button, doing, problem, "The note was not saved", () => save(version), async (error) => {
      // There are other reasons for this answer.
      if (!note || error.status !== 409) return;
      const now = await ask(pathOfNote(note.id)).catch(() => null);
      if (!now || (now.version === version && !now.deleted_at)) return;
      problem.textContent = `Nothing was saved: ${MEANWHILE}. What you have entered is still here.`;
      showOther(now);
    });
    if (isSaved && listing === mine) go(`#note=${encodeURIComponent(made)}`, true);
  };
  const showOther = (now) => {
    const since = performance.now();
    other.hidden = false;
    other.replaceChildren();
    if (now.deleted_at) added(other, "p", "It was deleted meanwhile.", "why");
    else {
      added(other, "p", "If yours takes the place of what is saved now:", "why");
      addDifference(other, now, { title: title.value, text: text.value });
    }
    const choices = added(other, "div", "", "actions");
    if (!now.deleted_at) {
      const over = addedButton(choices, "Save mine over it", "", () => {
        if (!isTooSoon(over, since)) send(over, "Saving", now.version);
      });
    }
    addedButton(choices, "Load what is saved", "", loadOther);
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!isTooSoon(submit)) send(submit, note ? "Saving" : "Adding", note?.version);
  });
  return title;
}

// How much there is

const megabytes = (bytes) => (bytes < 100 * 1024 ? `${Math.ceil(bytes / 1024)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`);

function sumInWords({ notes, deleted, bytes }) {
  return `${countOfNotes(notes)}${deleted > 0 ? ` and ${deleted} deleted` : ""}, ${megabytes(bytes)} with earlier versions`;
}

// The numbers of teams, and what `addMore` puts beside each.
function addNumberRows(place, teams, addMore = () => {}) {
  if (teams.length === 0) added(place, "p", "There are no teams.", "none");
  const rows = added(place, "ul", "", "rows");
  for (const team of teams) {
    const row = added(rows, "li", "", "row");
    const words = added(row, "div", "");
    addForeign(words, "span", team.name, "title");
    added(words, "p", `${sumInWords(team)}.`, "seen");
    // The service says the day and no time, by its own clock, and it stays that day.
    const day = team.changed_on && new Date(`${team.changed_on}T12:00:00`).toLocaleDateString([], { dateStyle: "medium" });
    if (day) added(words, "p", `${team.published} published in the last 30 days. Last change on ${day} (UTC).`, "seen");
    addMore(row, team);
  }
}

const ONLY_NUMBERS = "Who manages a team sees how much there is, and nothing of what it says, unless they are in the team.";

// If there are none to be had, that is only said to whoever would see some.
async function loadNumbersOfMine() {
  try {
    return await ask("/api/notes/numbers");
  } catch (error) {
    const [me, teams] = await Promise.all(["/api/me", "/api/teams"].map((path) => ask(path).catch(() => null)));
    const isForThem = me && teams && !me.is_admin && teams.some(({ can_manage }) => can_manage);
    return isForThem ? error : { teams: [], own: null };
  }
}

// For those who manage teams and are no administrators, who have a page of their own.
function addNumbersOfMine(place) {
  const part = addPart(place, "Teams that you manage", ONLY_NUMBERS);
  const show = addArea(part, (area, teams) => {
    area.className = "fields";
    addNumberRows(area, teams);
  });
  const problem = addProblem(part);
  part.parentElement.hidden = true;
  return (numbers) => {
    const isFailed = numbers instanceof Error;
    if (isFailed) sayWithRetry(problem, `How much your teams have cannot be shown: ${numbers.message}`);
    else problem.textContent = "";
    const { teams, own } = isFailed ? { teams: [], own: null } : numbers;
    part.parentElement.hidden = !isFailed && (teams.length === 0 || own !== null);
    if (!isFailed) show(teams);
  };
}

// The parts of the pages

const isPartWithNotes = (part) => /^(memory$|note=|change-note=|new-note$)/.test(part);

// On the page of systems.
function showMyNotes(part) {
  const [what, id] = part.split("=");
  if (what === "note") return showNote(id);
  if (what === "change-note") return showNoteForm(id);
  if (what === "new-note") return showNoteForm(null);
  return showNotes();
}

// On the page for admins.
function showAllNumbers() {
  const load = async () => {
    const numbers = await askAdmin("/api/notes/numbers");
    // Whoever only manages some teams gets those.
    if (numbers && !numbers.own) throw failure(NO_ADMIN, 403, false, true);
    return numbers;
  };
  const draw = (place) => {
    const ofTeams = addPart(place, "Notes of teams", [
      ONLY_NUMBERS,
      "A team that has notes cannot be deleted. Delete them first, without seeing them.",
    ]);
    const showTeams = addArea(ofTeams, (area, teams) => {
      area.className = "fields";
      addNumberRows(area, teams, (row, team) => {
        if (team.notes + team.deleted === 0) return;
        const button = addKeyed(row, "Delete all", "danger", `delete:${team.id}`, () => deleteAllNotes(team));
        button.ariaLabel = `Delete all notes of ${team.name}`;
      });
    });
    const own = addPart(place, "Notes of people", "All that people keep for themselves, in one sum.");
    const sum = added(own, "p", "");
    return (numbers) => {
      showTeams(numbers.teams);
      putText(sum, `${sumInWords(numbers.own)}.`);
    };
  };
  return showView("Memory", "#memory", load, draw);
}

function deleteAllNotes({ id, name, notes, deleted }) {
  confirmFirst({
    title: `Delete all notes of ${name}?`,
    texts: [
      `${countOfNotes(notes + deleted)}, with all earlier versions, for everybody in the team. Nobody can bring them back.`,
      "Ask the team first: its members can export them.",
    ],
    action: "Delete all of them",
    doing: "Deleting",
    isDanger: true,
    name,
    run: (typed) => changeAsAdmin("DELETE", `/api/teams/${encodeURIComponent(id)}/notes`, { name: typed }),
  });
}
