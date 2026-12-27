"use strict";

// The part #voice of the page for admins: how the speech container is doing, who may
// dictate, who may have answers read aloud, and the voice services for that. The helpers of admin.js and manage.js are used here.

const VOICE = "/api/admin/voice";
const SERVICES = `${VOICE}/services`;
// What 1,000 characters cost with Flash of ElevenLabs, in US dollars, and when that was read.
const [PRICE, PRICE_OF] = [0.04, "December 2026"];
const FLASH = "eleven_flash_v2_5";
// What goes wrong when a voice service is tried.
const WHY_NO_VOICES = new Map([
  ["key_refused", "It refuses the key, or the key has not the rights for this."],
  ["not_allowed", "Its account may not use this voice or model. Another model may do."],
  ["busy", "It is busy, or its account has nothing left."],
  ["slow", "It does not answer."],
  ["not_reached", "It cannot be reached."],
  ["refused", "It refuses that. Its model may not be there."],
]);
const inDollars = (characters) => `$${((characters * PRICE) / 1000).toFixed(2)}`;
const ESTIMATE = `An estimate with the price of ElevenLabs' Flash of ${PRICE_OF}; other models can cost twice that.`;

const voiceOf = (group) => `${VOICE}/groups?group=${encodeURIComponent(group)}`;

function voiceInWords({ is_set_up, answers, model, is_old }) {
  if (!is_set_up) return "Dictation is not set up. “Dictation” in the README says what to do.";
  if (!answers) return "The speech container does not answer. After a start it may need a minute. Its log says more.";
  if (is_old) return "The speech container answers, but it is an old one, which goes on with recordings that nobody waits for any more. Build it again.";
  return `Dictation works. The speech container answers${model ? `, with the model ${model}` : ""}.`;
}

// Changes a rule at once. Whatever comes of it, what is shown then is what there is now.
function changeVoice(button, doing, problem, failed, method, path, body) {
  return once(button, doing, problem, failed, () => changeAsAdmin(method, path, body), lookAgain);
}

// The voice services: what there are, and a form for another one or for a change.
function addServices(place) {
  const part = addPart(place, "Voice services", [
    "What is read aloud by one is sent to it: answers of Claude without code and what may be a secret, and the names of terminals and systems.",
    "A filter leaves out what may be a secret, and does not find everything: a password that is an ordinary word can be sent.",
    "Whoever may use one may use all voices of its account, also cloned ones.",
  ]);
  const showRows = addArea(part, (area, services) => {
    area.className = "fields";
    if (services.length === 0) added(area, "p", "There is none.", "none");
    const rows = added(area, "ul", "", "rows");
    for (const service of services) {
      const { id, name, model, no_logging, version } = service;
      const row = added(rows, "li", "", "row");
      const words = added(row, "div", "");
      added(words, "span", name, "title");
      added(words, "span", `${whereIs(service)}, model ${model}. It ${no_logging ? "is not to keep" : "may keep"} what it is sent.`, "seen");
      const actions = added(row, "div", "", "actions");
      const test = addKeyed(actions, "Test", "", `test:${id}`, async () => {
        said.textContent = "";
        let found = null;
        const run = async () => (found = await changeAsAdmin("POST", `${SERVICES}/${id}/test`));
        if (!(await once(test, "Testing", problem, "It was not tested", run))) return;
        const { voices, has_more, trouble } = found;
        if (trouble) problem.textContent = `“${name}” does not work. ${WHY_NO_VOICES.get(trouble) ?? "Its answer cannot be used."}`;
        else said.textContent = voices > 0 ? `“${name}” works. It has ${voices}${has_more ? " or more" : ""} voices.` : `“${name}” answers, but its account has no voices.`;
      });
      test.ariaLabel = `Test ${name}`;
      const edit = addKeyed(actions, "Change", "", `change:${id}`, () => {
        fill(service);
        fields.name.focus();
      });
      edit.ariaLabel = `Change ${name}`;
      const remove = addKeyed(actions, "Remove", "", `drop:${id}`, () =>
        confirmFirst({
          title: `Remove ${name}?`,
          texts: ["Its key is deleted here. Whoever has a voice of it hears a voice of their device from then on."],
          action: "Remove",
          doing: "Removing",
          isDanger: true,
          run: async () => {
            const answer = await changeAsAdmin("DELETE", `${SERVICES}/${id}`, { version });
            if (answer && changed?.id === id) fill(null);
            return answer;
          },
        }),
      );
      remove.ariaLabel = `Remove ${name}`;
    }
  });
  const said = added(part, "p", "", "done");
  said.role = "status";
  const problem = addProblem(part);

  // Which one is being changed, if it is no new one.
  let changed = null;
  const form = added(part, "form", "", "fields");
  const heading = added(form, "h3", "");
  const about = "Make one with only the right to Text to Speech and to read Voices, and with a quota. It is kept encrypted and never shown again.";
  const fields = {};
  fields.name = addInput(form, "Name", "", "People see it, such as “Office”.");
  fields.key = addInput(form, "Key of ElevenLabs", "", about);
  hideWhatIsIn(fields.key);
  const more = addMore(form, "Region, model and what it keeps");
  fields.region = addField(more, "Region", "select", "All but the first are for its Enterprise customers. A key is good in its own region only.");
  for (const [region, words] of REGIONS_OF_VOICES) added(fields.region, "option", words || "Anywhere").value = region;
  fields.model = addInput(more, "Model", "", `${FLASH} is quick, and costs half of others.`);
  fields.keeps = addChoice(more, "checkbox", "It is not to keep what it is sent", "ElevenLabs agrees to that with some customers only, and refuses it to others.");
  const wrong = addProblem(form);
  const actions = added(form, "div", "", "actions");
  const save = added(actions, "button", "", "wraps");
  const cancel = addedButton(actions, "Cancel", "", () => {
    fill(null);
    fields.name.focus();
  });
  const valuesOf = () => ({
    kind: "elevenlabs",
    name: fields.name.value.trim(),
    region: fields.region.value,
    model: fields.model.value.trim(),
    no_logging: fields.keeps.checked,
  });
  let first = null;
  const fill = (service) => {
    changed = service;
    const { name, region, model, no_logging } = service ?? { name: "", region: "global", model: FLASH, no_logging: false };
    Object.assign(fields.name, { value: name });
    Object.assign(fields.key, { value: "", required: !service, placeholder: service ? "Stays as it is" : "" });
    [fields.region.value, fields.model.value, fields.keeps.checked] = [region, model, no_logging];
    heading.textContent = service ? `Change ${name}` : "Add a voice service";
    save.textContent = service ? "Save" : "Add this voice service";
    cancel.hidden = !service;
    [wrong.textContent, said.textContent, problem.textContent] = ["", "", ""];
    first = JSON.stringify(valuesOf());
  };
  fill(null);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(save)) return;
    const key = fields.key.value.trim() || null;
    const body = { ...valuesOf(), key, version: changed?.version };
    const [method, path] = changed ? ["PUT", `${SERVICES}/${changed.id}`] : ["POST", SERVICES];
    if (!(await changeVoice(save, "Saving", wrong, "This was not saved", method, path, body))) return;
    fill(null);
    said.textContent = `“${body.name}” is saved. Test it, and say below who may use it.`;
    lookAgain();
  });
  drafts.push(() => form.isConnected && (fields.key.value !== "" || JSON.stringify(valuesOf()) !== first));
  return showRows;
}

// What a rule says of the voices of voice services, and a form to change it.
function addServiceRule(place, rule, services, path, called, problem, open) {
  const { dictation, reading, service_voices, speak_characters, version } = rule;
  const chosen = rule.services;
  // As long as there is none, it is of no interest.
  if (services.length === 0 && !service_voices) return;
  const most = speak_characters > 0 ? `up to ${inNumbers(speak_characters)} characters a month` : "without a limit";
  const more = addMore(place, `Voices of voice services: ${service_voices ? most : "not allowed"}`);
  const details = more.parentElement;
  details.open = open.has(path);
  details.addEventListener("toggle", () => (details.open ? open.add(path) : open.delete(path)));
  const form = added(more, "form", "", "fields");
  const allowed = addChoice(form, "checkbox", "They are allowed", "What is read goes to the voice service, and costs.");
  allowed.checked = service_voices;
  const all = addChoice(form, "checkbox", "All voice services", "Also those that are added later.");
  all.checked = chosen === null;
  const ones = services.map(({ id, name }) => {
    const one = addChoice(form, "checkbox", name, "");
    one.checked = chosen === null || chosen.includes(id);
    return [id, one];
  });
  const number = addNumber(form, "Characters a month for each person", speak_characters, "A minute of speech has about 1,000. With 0 there is no limit.", 0, { max: 100_000_000 });
  const costs = added(form, "p", "", "about");
  costs.role = "status";
  const show = () => {
    for (const [, one] of ones) one.closest("label").hidden = all.checked;
    const characters = Number(number.value);
    costs.textContent = characters > 0
      ? `That is ${inDollars(characters)} a month for each person at most. ${ESTIMATE}`
      : "Without a limit there is no bound to what it costs: whoever is root in a system can have any words spoken.";
  };
  show();
  form.addEventListener("input", show);
  const save = added(added(form, "div", "", "actions"), "button", "Save");
  save.dataset.key = `voices:${path}`;
  save.ariaLabel = `Save the voices for ${called}`;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(save)) return;
    const wanted = all.checked ? null : ones.filter(([, one]) => one.checked).map(([id]) => id);
    const body = { dictation, reading, version, service_voices: allowed.checked, services: wanted, speak_characters: Number(number.value) };
    if (await changeVoice(save, "Saving", problem, "This rule was not changed", "PUT", path, body)) lookAgain();
  });
}

// How much was read this month.
function addUse(place) {
  const part = addPart(place, "Read this month", [
    "What voice services have read to each person since the first of the month (UTC), and never what it was. Earlier months are not kept.",
  ]);
  return addArea(part, (area, use) => {
    area.className = "fields";
    const all = use.reduce((sum, { characters }) => sum + characters, 0);
    if (all === 0) return void added(area, "p", "Nothing.", "none");
    added(area, "p", `${inNumbers(all)} characters in all, about ${inDollars(all)}. ${ESTIMATE}`);
    const rows = added(area, "ul", "", "rows");
    for (const { user, service, characters } of [...use].sort((one, other) => other.characters - one.characters)) {
      const words = added(added(rows, "li", "", "row"), "div", "");
      added(words, "span", user ?? "Somebody", "title");
      added(words, "span", `${inNumbers(characters)} characters by ${service ? `“${service}”` : "one that was removed"}.`, "seen");
    }
  });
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
      "At first that is done by the voices of their own device. The service sends nothing to anybody for that, and it costs nothing. Some devices speak with the help of a server of their maker.",
      "Voices of a voice service sound better. What is read is sent there, and costs. Nobody has them until you allow it, and each person is told first where the text goes.",
    ]);

    const showServices = addServices(place);

    const forAll = addPart(place, "For everybody", "It counts from the next recording or answer on.");
    // Which of them are open, since they are drawn anew.
    const open = new Set();
    const showForAll = addArea(forAll, (area, rule, services) => {
      const { dictation, reading, version } = rule;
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
      addServiceRule(area, rule, services, `${VOICE}/everybody`, "everybody", ofAll, open);
    });
    const ofAll = addProblem(forAll);

    const ofGroups = addPart(place, "For groups", [
      "It counts for the members instead of what is set for everybody. Who is in several groups with a rule may do only what all of them allow, with the lowest number of characters.",
      "Who is added to a group has it after signing in again.",
    ]);
    const showGroups = addArea(ofGroups, (area, groups, services) => {
      area.className = "fields";
      if (groups.length === 0) added(area, "p", "No group has a rule.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const rule of groups) {
        const { group, name, dictation, reading, version } = rule;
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
        addServiceRule(row, rule, services, voiceOf(group), called, problem, open);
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

    const showUse = addUse(place);

    return (found) => {
      putText(state, voiceInWords(found));
      showServices(found.services);
      showForAll(found.everybody, found.services);
      showGroups(found.groups, found.services);
      showUse(found.use);
      const has = new Set(found.groups.map((one) => one.group));
      suggestions.replaceChildren();
      for (const known of found.known_groups) if (!has.has(known)) added(suggestions, "option", "").value = known;
    };
  };
  // A container that has just been started may answer in a moment.
  const load = async () => {
    const [found, use] = (await askAll(VOICE, `${VOICE}/use`)) ?? [null];
    return found && { ...found, use };
  };
  return showView("Voice", "#voice", load, draw, ({ is_set_up, answers }) => is_set_up && !answers);
}
