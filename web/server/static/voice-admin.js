"use strict";

// The part #voice of the page for admins: how the speech container is doing, who may
// dictate, and who may have answers read aloud. The helpers of admin.js and manage.js are used here.

const VOICE = "/api/admin/voice";
const voiceOf = (group) => `${VOICE}/groups?group=${encodeURIComponent(group)}`;

function voiceInWords({ is_set_up, answers, model, is_old }) {
  if (!is_set_up) return "Dictation is not set up. “Dictation” in the README says what to do.";
  if (!answers) return "The speech container does not answer. After its first start it fetches the model, which can take some minutes. Its log says more.";
  if (is_old) return "The speech container answers, but it is an old one, which goes on with recordings that nobody waits for any more. Build it again.";
  return `Dictation works. The speech container answers${model ? `, with the model ${model}` : ""}.`;
}

// Changes a rule at once. Whatever comes of it, what is shown then is what there is now.
function changeVoice(button, doing, problem, failed, method, path, body) {
  return once(button, doing, problem, failed, () => changeAsAdmin(method, path, body), lookAgain);
}

function showVoice() {
  const draw = (place) => {
    const about = addPart(place, "Dictation", [
      "People can speak to Claude in the box under its terminal. What they say is written down there, and they send it themselves.",
      "Neither recordings nor what was said are kept or logged.",
    ]);
    const state = added(about, "p", "");
    state.id = "voice-state";
    addPart(place, "Reading aloud", [
      "People can have the last answer of a terminal of Claude read to them, and hear which terminal is done or needs them.",
      "That is done by the voices of their own device. Nothing that is read leaves your installation, and it costs nothing.",
    ]);

    const forAll = addPart(place, "For everybody", "It counts from the next recording or answer on.");
    const showForAll = addArea(forAll, (area, { dictation, reading, version }) => {
      area.className = "fields";
      added(area, "p", dictation ? "Everybody may dictate, except where a group may not." : "Nobody may dictate, except where a group may.");
      const button = addKeyed(area, `${dictation ? "Forbid" : "Allow"} dictation for everybody`, "wraps", "all", async () => {
        const body = { dictation: !dictation, reading, version };
        const isDone = await changeVoice(button, "Saving", ofAll, "This rule was not changed", "PUT", `${VOICE}/everybody`, body);
        if (isDone) lookAgain();
      });
      const may = reading ? "Everybody may have answers read aloud, except where a group may not." : "Nobody may have answers read aloud, except where a group may.";
      added(area, "p", may);
      const read = addKeyed(area, `${reading ? "Forbid" : "Allow"} reading aloud for everybody`, "wraps", "all-reading", async () => {
        const body = { dictation, reading: !reading, version };
        if (await changeVoice(read, "Saving", ofAll, "This rule was not changed", "PUT", `${VOICE}/everybody`, body)) lookAgain();
      });
    });
    const ofAll = addProblem(forAll);

    const ofGroups = addPart(place, "For groups", [
      "It counts for the members instead of what is set for everybody. Who is in several groups with a rule may do only what all of them allow.",
      "Who is added to a group has it after signing in again.",
    ]);
    const showGroups = addArea(ofGroups, (area, groups) => {
      area.className = "fields";
      if (groups.length === 0) added(area, "p", "No group has a rule.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const { group, name, dictation, reading, version } of groups) {
        const called = groupInWords({ group, name });
        const row = added(rows, "li", "", "row");
        const words = added(row, "div", "");
        added(words, "span", called, "title");
        const both = [`Its members may ${dictation ? "" : "not "}dictate.`, `They may ${reading ? "" : "not "}have answers read aloud.`];
        added(words, "span", both.join(" "), "seen");
        const actions = added(row, "div", "", "actions");
        const turn = addKeyed(actions, `${dictation ? "Forbid" : "Allow"} dictation`, "wraps", `turn:${group}`, async () => {
          const body = { dictation: !dictation, reading, version };
          if (await changeVoice(turn, "Saving", problem, "This rule was not changed", "PUT", voiceOf(group), body)) lookAgain();
        });
        turn.ariaLabel = dictation ? `Forbid ${called} to dictate` : `Let ${called} dictate`;
        const read = addKeyed(actions, `${reading ? "Forbid" : "Allow"} reading aloud`, "wraps", `read:${group}`, async () => {
          const body = { dictation, reading: !reading, version };
          if (await changeVoice(read, "Saving", problem, "This rule was not changed", "PUT", voiceOf(group), body)) lookAgain();
        });
        read.ariaLabel = `${reading ? "Forbid" : "Allow"} reading aloud for ${called}`;
        const remove = addKeyed(actions, "Remove", "", `remove:${group}`, async () => {
          if (await changeVoice(remove, "Removing", problem, "This rule was not removed", "DELETE", voiceOf(group), { version })) lookAgain();
        });
        remove.ariaLabel = `Remove the rule of ${called}`;
      }
    });
    const problem = addProblem(ofGroups);

    // Not drawn anew, or what is typed would be lost.
    const form = added(ofGroups, "form", "", "fields");
    const pair = addPair(form);
    const group = addGroupField(pair);
    const members = addField(added(pair, "div", ""), "Its members", "select");
    added(members, "option", "may dictate").value = "yes";
    added(members, "option", "may not dictate").value = "no";
    const readers = addField(added(pair, "div", ""), "Reading aloud", "select");
    added(readers, "option", "is allowed").value = "yes";
    added(readers, "option", "is not allowed").value = "no";
    const suggestions = added(form, "datalist", "");
    suggestions.id = "known-groups";
    const notAdded = addProblem(form);
    const add = added(form, "button", "Add this rule");
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (isTooSoon(add)) return;
      const [dictation, reading] = [members, readers].map(({ value }) => value === "yes");
      const body = { dictation, reading, version: current.found.version_of_none };
      if (!(await changeVoice(add, "Adding", notAdded, "This rule was not added", "PUT", voiceOf(group.value), body))) return;
      group.value = "";
      lookAgain();
    });
    // Closing the page would lose it.
    drafts.push(() => form.isConnected && group.value !== "");

    return (found) => {
      putText(state, voiceInWords(found));
      showForAll(found.everybody);
      showGroups(found.groups);
      const has = new Set(found.groups.map((one) => one.group));
      suggestions.replaceChildren();
      for (const known of found.known_groups) if (!has.has(known)) added(suggestions, "option", "").value = known;
    };
  };
  // A container that has just been started may answer in a moment.
  return showView("Voice", "#voice", () => askAdmin(VOICE), draw, ({ is_set_up, answers }) => is_set_up && !answers);
}
