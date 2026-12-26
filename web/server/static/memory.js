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
// Some scripts and emojis need these, after one of their characters.
const IS_JOINING = /^[\u200c\u200d\ufe0e\ufe0f]$/;
const TAKES_A_SIGN = /[\u0300-\u{10ffff}\xa9\xae#*0-9]$/u;

// Puts `text` into `place`, with its number instead of each character that is not seen.
function putForeign(place, text) {
  let at = 0;
  for (const { 0: sign, index } of text.matchAll(NOT_SEEN_IN_TEXT)) {
    if (IS_JOINING.test(sign) && TAKES_A_SIGN.test(text.slice(Math.max(0, index - 2), index))) continue;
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

function addNoteText(place, text) {
  return addForeign(place, "pre", text, "note-text");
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
  lines.forEach(([kind, line], index) => {
    if (kind === " " && !isNear(index)) {
      left += 1;
      return;
    }
    sayLeft();
    const row = added(box, { "-": "del", "+": "ins", " ": "div" }[kind], "", "line");
    // A sign and a word, so that it is not only by the colour.
    const sign = added(row, "span", { "-": "\u2212", "+": "+", " ": "" }[kind], "sign");
    sign.ariaHidden = "true";
    if (kind !== " ") added(row, "span", kind === "-" ? "Out: " : "In: ", "unheard");
    addForeign(row, "span", line, "what");
  });
  sayLeft();
  return box;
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

function addProposals(place) {
  const part = added(place, "section", "", "proposals");
  added(part, "h2", "Proposals");
  added(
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
  addNoteText(box, note.text);
  if (team.is_member) {
    const words = there
      ? ["", [team.name], " has a note with this title already. If you publish this one, it takes the place of that text:"]
      : ["If you publish it, ", [team.name], " gets a new note with exactly this title and text."];
    addLine(box, words, there ? "why" : "seen");
    if (there) {
      addDifference(box, there, note);
      addLine(box, ["That one: written by ", ...authorOf(there), `, ${moment(there.changed_at)}.`]);
    }
    const isFolder = project?.startsWith("folder:");
    if (isFolder) addLine(box, ["It gets no project: the name of the folder, ", [project], ", stays with you."]);
    else if (project) addLine(box, ["Its project, ", [project], ", is seen there too."]);
    addLine(box, ["Everybody in ", [team.name], " can read it then, and so can their agents. Your own note goes to the deleted ones."]);
  } else {
    addLine(box, ["You are not in ", [team.name], " now, so you cannot publish it there. If you should be, sign out and in again."], "why");
  }
  const actions = added(box, "div", "", "actions");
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
        if (answered) done.textContent = said;
        if (answered) await lookAgain();
        return answered;
      },
      // What is here is not what it was about any more.
      ({ status }) => [403, 404, 409].includes(status) && lookAgain(),
    );
  };
  if (team.is_member) {
    const publish = addKeyed(actions, `Publish for ${team.name}`, "primary", `publish:${id}`, () =>
      answer(
        publish,
        "publish",
        "Publishing",
        there ? { over: { id: there.id, version: there.version } } : {},
        `Published for ${team.name}.`,
      ),
    );
    publish.ariaDescribedByElements = [heading];
  }
  const decline = addKeyed(actions, "Do not publish", "", `decline:${id}`, () =>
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

// `pages` times 50 of them, in one list.
async function loadNotes(filter, pages) {
  const given = queryOf(filter);
  const all = await ask(`/api/notes?${given}`);
  for (let page = 1; all?.next && page < pages; page += 1) {
    given.set("after", all.next);
    const more = await ask(`/api/notes?${given}`);
    if (!more) return null;
    all.notes.push(...more.notes);
    all.next = more.next;
  }
  return all;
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

function showNotes() {
  const mine = begin("Memory");
  const place = element("systems");
  let pages = 1;
  const intro = added(place, "div", "", "intro");
  added(
    intro,
    "p",
    "What Claude has learned in your terminals, for Claude in your other ones. Notes of a team are read by the agents of everybody in it. Agents write only your own notes: what a team gets, a person has published.",
  );
  added(intro, "p", NO_SECRETS_HERE, "hint");
  const actions = added(intro, "div", "", "actions");
  added(actions, "a", "Write a note", "button").href = "#new-note";
  const showProposals = addProposals(place);
  const part = added(place, "section", "", "notes");
  added(part, "h2", "Notes");
  const problem = addProblem(part);
  const showChoices = addNarrowing(part, () => {
    pages = 1;
    look();
  });
  const said = added(part, "p", "", "seen");
  said.role = "status";
  const showRows = addArea(part, (area, { notes, next }) => {
    const rows = added(area, "ul", "", "rows");
    for (const note of notes) addNoteRow(rows, note);
    if (!next) return;
    addKeyed(area, "Show more", "", "more", () => {
      pages += 1;
      look();
    });
  });
  const showNumbers = addNumbersOfMine(place);
  addExport(actions, intro, mine);

  let turn = 0;
  const sayWhyNot = (error) => {
    problem.textContent = `The notes cannot be shown: ${error.message}.`;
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
      const found = await loadNotes(narrowed, pages);
      if (listing === mine && now === turn && found) show(found);
    } catch (error) {
      if (listing === mine && now === turn) sayWhyNot(error);
    }
  };
  const show = (found) => {
    problem.textContent = "";
    // What was chosen may be gone from the lists by now.
    showChoices(found);
    const { length } = found.notes;
    const isNarrow = [...queryOf(narrowed)].length > 0;
    const none = isNarrow ? "No note is like that." : "There are no notes yet. Claude writes them by itself in terminals that you open.";
    putText(said, length === 0 ? none : `${countOfNotes(length)}${found.next ? ", and there are more" : ""}, the latest first.`);
    showRows({ notes: found.notes, next: Boolean(found.next) });
  };
  const load = async () => {
    turn += 1;
    const now = turn;
    // A filter that the service refuses must not hide the rest.
    const notes = loadNotes(narrowed, pages).catch((error) => error);
    const [found, proposals, numbers] = await Promise.all([notes, loadProposals(), ask("/api/notes/numbers")]);
    return found && proposals && numbers && { found: now === turn ? found : null, proposals, numbers };
  };
  const showAll = ({ found, proposals, numbers }) => {
    showProposals(proposals);
    showNumbers(numbers);
    if (found instanceof Error) sayWhyNot(found);
    else if (found) show(found);
  };
  return showOnce(mine, load, showAll);
}

// Shows what `load` gives, and again after something that somebody does here: looking
// again by itself would count as use of the session.
async function showOnce(mine, load, show) {
  say("Loading.", "busy");
  try {
    const found = await load();
    if (listing !== mine || !found) return;
    say("");
    show(found);
    const loadAgain = () =>
      load().catch((error) => {
        if (!isGone(error)) throw error;
        if (listing === mine) showNoteIsGone();
        return null;
      });
    follow(mine, loadAgain, show, () => false);
    following.isStill = true;
  } catch (error) {
    if (listing !== mine) return;
    if (isGone(error)) showNoteIsGone();
    else say(`This cannot be shown: ${error.message}.`, "stop");
  }
}

function showNoteIsGone() {
  begin("Memory");
  say("");
  const place = element("systems");
  added(place, "p", "This note is gone, or you cannot read it.", "gone");
  added(place, "a", "Show the notes", "button primary").href = "#memory";
}

// All in one file

// Of a very large export the service gives only so much in a minute.
const PATIENCE = 5000;

async function askPatiently(path, isWanted) {
  for (let tries = 0; ; tries += 1) {
    try {
      return await ask(path);
    } catch (error) {
      if (error.status !== 429 || tries > 15 || !isWanted()) throw error;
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
      do {
        const part = await askPatiently(`/api/notes/export${next && `?after=${encodeURIComponent(next)}`}`, () => listing === mine);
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
    }),
  );
  button.ariaDescription = "All notes that you can read, in one JSON file";
}

// One note

function showNote(id) {
  const mine = begin("Note");
  const load = async () => {
    const both = await Promise.all([ask(pathOfNote(id)), ask(`${pathOfNote(id)}/versions`)]);
    return both.includes(null) ? null : both;
  };
  const show = addArea(element("systems"), (place, note, versions) => {
    drawNote(place, note);
    drawVersions(place, note, versions, mine);
  });
  return showOnce(mine, load, ([note, { versions }]) => {
    // The title of a tab has no directions and no signs of its own.
    const title = putForeign(document.createElement("span"), note.title).textContent;
    element("title").replaceChildren();
    putForeign(element("title"), note.title);
    setTitle(title);
    show(note, versions);
  });
}

function drawNote(place, note) {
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
      if (isTooSoon(back)) return;
      once(back, "Bringing it back", problem, "It was not brought back", async () => {
        const done = await change("POST", `${pathOfNote(id)}/restore`, { version });
        if (done) await lookAgain();
        return done;
      });
    });
  } else {
    const link = added(actions, "a", "Change", "button");
    link.href = `#change-note=${encodeURIComponent(id)}`;
    link.dataset.key = "change";
    addKeyed(actions, "Delete", "", "delete", () =>
      confirmFirst({
        title: "Delete this note?",
        texts: [
          team ? "Nobody in the team finds it any more, nor do their agents." : "Your agents do not find it any more.",
          "It can be brought back for 30 days, under Deleted notes.",
        ],
        action: "Delete it",
        doing: "Deleting",
        run: () => change("DELETE", pathOfNote(id), { version }),
      }),
    );
  }
  if (can_delete_for_good) {
    addKeyed(actions, "Delete for good", "danger", "for-good", () =>
      confirmFirst({
        title: "Delete this note for good?",
        texts: [
          "It is removed with all its earlier versions, and nobody can bring it back.",
          "It stays in backups of the database that were made before. If it had a password or a key, change that where it comes from.",
        ],
        action: "Delete it for good",
        doing: "Deleting",
        isDanger: true,
        run: async () => {
          const done = await change("DELETE", `${pathOfNote(id)}/for-good`, { version });
          if (!done) return done;
          // First, since it gives the focus back.
          document.querySelector("dialog[open]").close();
          go("#memory", true);
          return done;
        },
      }),
    );
  }
}

function drawVersions(place, note, versions, mine) {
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
        drawVersion(shown, note, whole);
        return whole;
      });
      if (isLoaded) setOpen(true);
    });
    button.ariaLabel = `Version ${old.version}`;
    button.ariaExpanded = "false";
    row.insertBefore(button, shown);
  }
}

function drawVersion(place, note, old) {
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
    if (isTooSoon(button)) return;
    once(button, "Bringing it back", problem, "It was not brought back", async () => {
      const done = await change("POST", `${pathOfNote(note.id)}/restore`, { version: note.version, to: old.version });
      if (done) await lookAgain();
      return done;
    });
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
    if (isGone(error)) showNoteIsGone();
    else say(`This cannot be shown: ${error.message}.`, "stop");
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
  const actions = added(part, "div", "", "actions");
  const submit = added(actions, "button", note ? "Save note" : "Add note", "primary");
  added(actions, "a", "Cancel", "button").href = note ? `#note=${encodeURIComponent(note.id)}` : "#memory";
  watch(form, () => [title.value, text.value, project?.value, owner?.value]);
  let made = note?.id;
  const save = async () => {
    const says = { title: title.value, text: text.value };
    if (note) return change("PUT", pathOfNote(note.id), { ...says, version: note.version });
    const more = { project: project.value.trim() || null, team: owner.value || null };
    const answer = await change("POST", "/api/notes", { ...says, ...more });
    made = answer?.id;
    return answer;
  };
  const loadOther = async () => {
    try {
      const now = await ask(pathOfNote(note.id));
      if (listing !== mine || !now) return;
      // It has to be brought back first.
      if (now.deleted_at) return go(`#note=${encodeURIComponent(note.id)}`, true);
      addNoteForm(place, now, teams, mine).focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const isSaved = await once(submit, note ? "Saving" : "Adding", problem, "The note was not saved", save, async (error) => {
      // There are other reasons for this answer.
      if (!note || error.status !== 409) return;
      const now = await ask(pathOfNote(note.id)).catch(() => null);
      if (!now || (now.version === note.version && !now.deleted_at)) return;
      problem.textContent = `Nothing was saved: ${MEANWHILE}. What you have entered is still here. `;
      addedButton(problem, "Load what is saved", "", loadOther);
    });
    if (isSaved && listing === mine) go(`#note=${encodeURIComponent(made)}`, true);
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

// For those who manage teams and are no administrators, who have a page of their own.
function addNumbersOfMine(place) {
  const part = addPart(place, "Teams that you manage", ONLY_NUMBERS);
  const show = addArea(part, (area, teams) => {
    area.className = "fields";
    addNumberRows(area, teams);
  });
  return ({ teams, own }) => {
    part.parentElement.hidden = teams.length === 0 || own !== null;
    show(teams);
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
