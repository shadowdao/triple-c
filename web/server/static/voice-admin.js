"use strict";

// The part #voice of the page for admins: how the containers for voice are doing, who may
// dictate, who may have answers read aloud, who may call, and the voice services for that. The helpers of admin.js and manage.js are used here.

const VOICE = "/api/admin/voice";
const SERVICES = `${VOICE}/services`;
// What 1,000 characters cost with Flash of ElevenLabs, in US dollars, and when that was read.
const [PRICE, PRICE_OF] = [0.04, "December 2026"];
const FLASH = "eleven_flash_v2_5";
// The same with the engines of Polly, from aws.amazon.com/polly/pricing, and in GovCloud.
const ENGINES = new Map([
  ["neural", ["Neural", 0.016, 0.0192]],
  ["generative", ["Generative", 0.03, 0.036]],
]);
const REGION_FIRST = "us-west-2";
// What goes wrong when a voice service is tried.
const WHY_NO_VOICES = new Map([
  ["key_refused", "It refuses the key, or the key has not the rights for this."],
  ["not_allowed", "Its account may not use this voice or model. Another model may do."],
  ["busy", "It is busy, or its account has nothing left."],
  ["slow", "It does not answer."],
  ["not_reached", "It cannot be reached."],
  ["refused", "It refuses that. Its model may not be there."],
]);
// Which right a good key has not.
const WHY_KEY_LACKS = new Map([
  ["voices", "Its key is good, but may not read voices. At ElevenLabs, set the right “Voices” of the key to “Read”."],
  ["speech", "Its key is good, but may not speak. At ElevenLabs, give the key the right to “Text to Speech”."],
]);
const WHY_NOT_AT_AWS = new Map([
  ["key", "AWS does not accept the key: it was removed or turned off, or is mistyped, or the account has not turned on this region."],
  ["role", "AWS does not let it take on the role: the role has to trust the user of the key, or else the role of this service, which has to be allowed sts:AssumeRole for it."],
  ["temporary", "The user of the key may not make temporary access: it needs sts:GetFederationToken."],
  ["region", "The AWS account has not turned on this region."],
  ["clock", "The clock of this service is wrong, so AWS does not accept what it asks."],
  ["identity", "This service has no AWS role of its own, so a key is needed."],
  ["rights", "It gets access, but may not use Polly: the role, or the user without one, needs polly:SynthesizeSpeech and polly:DescribeVoices."],
]);
const whyNoVoices = ({ trouble, why }) =>
  trouble === "no_access"
    ? (WHY_NOT_AT_AWS.get(why) ?? "AWS refuses access. The log of this service says why.")
    : (WHY_KEY_LACKS.get(why) ?? WHY_NO_VOICES.get(trouble) ?? "Its answer cannot be used.");

const inDollars = (dollars) => `$${dollars.toFixed(2)}`;
// What 1,000 characters cost. One that is gone is taken for the dearest.
const priceOf = (service) => {
  if (service?.kind !== "polly") return PRICE;
  const [, price, ofGovCloud] = ENGINES.get(service.model) ?? ["", PRICE, PRICE];
  return isGovCloud(service.region) ? ofGovCloud : price;
};
const estimateWith = (services) =>
  services.length > 0 && services.every(({ kind }) => kind === "polly")
    ? `An estimate with the prices of Amazon Polly of ${PRICE_OF}.`
    : `An estimate with the price of ElevenLabs' Flash of ${PRICE_OF}; other models can cost twice that.`;

const voiceOf = (group) => `${VOICE}/groups?group=${encodeURIComponent(group)}`;

// What is wrong with a container that has another secret, or none.
const notLetIn = (here, there) => `It does not let this service in: ${here} of this service and ${there} of the container have to be the same.`;
const letsAllIn = (there) => ` But it asks nobody for a secret, though this service has one: whoever reaches it can use it. Set ${there} there.`;

function voiceInWords({ is_set_up, answers, model, is_old, address, secret }) {
  if (!is_set_up) return "Dictation is not set up. “Dictation” in the README says what to do.";
  if (!answers) return `The speech container at ${address} does not answer. After a start it may need a minute. Its log says more.`;
  if (is_old) return "The speech container answers, but it is an old one, which goes on with recordings that nobody waits for any more. Build it again.";
  if (secret === "wrong") return `The speech container at ${address} answers. ${notLetIn("TCW_DICTATION_TOKEN", "STT_TOKEN")}`;
  return `Dictation works. The speech container at ${address} answers${model ? `, with the model ${model}` : ""}.${secret === "not_asked" ? letsAllIn("STT_TOKEN") : ""}`;
}

function ownVoiceInWords({ is_set_up, answers, model, is_old, address, secret, at_once, threads }) {
  if (!is_set_up) return "It is not set up. “This server's own voice” in the README says what to do.";
  if (!answers) return `Its container at ${address} does not answer, so the devices read. After a start it may need a minute. Its log says more.`;
  if (is_old) return `Its container at ${address} answers, but is of another version than this service. Build it again from the same source.`;
  if (secret === "wrong") return `Its container at ${address} answers. ${notLetIn("TCW_SPEECH_TOKEN", "TTS_TOKEN")}`;
  const size = threads && at_once ? ` It uses ${threads === 1 ? "one processor" : `${threads} processors`} and works for ${at_once === 1 ? "one person" : `${at_once} people`} at a time.` : "";
  return `It works. Its container at ${address} answers${model ? `, with the model ${model}` : ""}.${size}${secret === "not_asked" ? letsAllIn("TTS_TOKEN") : ""}`;
}

// Changes a rule at once. Whatever comes of it, what is shown then is what there is now.
function changeVoice(button, doing, problem, failed, method, path, body) {
  return once(button, doing, problem, failed, () => changeAsAdmin(method, path, body), lookAgain);
}

// The voice of this server: how it is, and a button to hear whether it speaks.
const WHY_NOT_OWN_VOICE = new Map([
  ["key_refused", notLetIn("TCW_SPEECH_TOKEN", "TTS_TOKEN")],
  ["busy", "It is reading to others."],
  ["slow", "It does not answer."],
  ["not_reached", "It cannot be reached."],
]);
function addOwnVoice(place) {
  const part = addPart(place, "This server's voice", [
    "A natural voice from a container of your own. What it reads goes nowhere else, and it costs nothing. It reads to everybody who may have answers read aloud and has not chosen another voice.",
  ]);
  const state = added(part, "p", "");
  state.id = "own-voice-state";
  const actions = added(part, "div", "", "actions");
  let id = null;
  const test = addKeyed(actions, "Test", "", "test-own", async () => {
    said.textContent = "";
    let found = null;
    const run = async () => (found = await changeAsAdmin("POST", `${SERVICES}/${id}/test`));
    if (!(await once(test, "Testing", problem, "It was not tested", run))) return;
    const { voices, trouble } = found;
    if (trouble) problem.textContent = `It does not speak. ${WHY_NOT_OWN_VOICE.get(trouble) ?? "Its log says more."}`;
    else said.textContent = `It speaks. It has ${voices} voices.`;
  });
  test.ariaLabel = "Test this server's voice";
  const said = added(part, "p", "", "done");
  said.role = "status";
  const problem = addProblem(part);
  return (own) => {
    id = own.id;
    actions.hidden = !own.is_set_up;
    putText(state, ownVoiceInWords(own));
  };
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
      const { id, name, kind, model, no_logging, has_key, version } = service;
      const row = added(rows, "li", "", "row");
      const words = added(row, "div", "");
      added(words, "span", name, "title");
      const keeps = `It ${no_logging ? "is not to keep" : "may keep"} what it is sent.`;
      const about = kind === "polly" ? `${model} voices, with ${has_key ? "an access key" : "the AWS role of this service"}` : `model ${model}`;
      added(words, "span", `${whereIs(service)}, ${about}. ${keeps}`, "seen");
      const actions = added(row, "div", "", "actions");
      const test = addKeyed(actions, "Test", "", `test:${id}`, async () => {
        said.textContent = "";
        let found = null;
        const run = async () => (found = await changeAsAdmin("POST", `${SERVICES}/${id}/test`));
        if (!(await once(test, "Testing", problem, "It was not tested", run))) return;
        const { voices, has_more, trouble } = found;
        if (trouble) problem.textContent = `“${name}” does not work. ${whyNoVoices(found)}`;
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
          texts: [`${has_key ? "Its key is deleted here. " : ""}Whoever has a voice of it hears a voice of their device from then on.`],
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
  fields.kind = addField(form, "Type", "select");
  for (const [kind, words] of KINDS_OF_VOICES) added(fields.kind, "option", words).value = kind;
  fields.name = addInput(form, "Name", "", "People see it, such as “Office”.");
  const ofElevenLabs = added(form, "div", "", "fields");
  const polly = addPollyFields(added(form, "div", "", "fields polly"));
  fields.key = addInput(ofElevenLabs, "Key of ElevenLabs", "", about);
  hideWhatIsIn(fields.key, (now) => (fields.key = now));
  const more = addMore(ofElevenLabs, "Region, model and what it keeps");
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
  const isPolly = () => fields.kind.value === "polly";
  const valuesOf = () => {
    const [kind, name] = [fields.kind.value, fields.name.value.trim()];
    if (isPolly()) return { kind, name, no_logging: false, ...polly.value() };
    const key = fields.key.value.trim();
    const all = { kind, name, region: fields.region.value, model: fields.model.value.trim(), no_logging: fields.keeps.checked };
    return key ? { ...all, key } : all;
  };
  const showKind = () => {
    ofElevenLabs.hidden = isPolly();
    polly.show(isPolly());
    for (const one of [fields.key, fields.model]) one.disabled = isPolly();
    fields.key.required = changed?.kind !== "elevenlabs";
    fields.key.placeholder = fields.key.required ? "" : "Stays as it is";
  };
  fields.kind.addEventListener("change", showKind);
  let first = null;
  const fill = (service) => {
    changed = service;
    const isOfPolly = service?.kind === "polly";
    const { region, model, no_logging } = isOfPolly || !service ? { region: "global", model: FLASH, no_logging: false } : service;
    [fields.kind.value, fields.name.value] = [service?.kind ?? "elevenlabs", service?.name ?? ""];
    emptySecret(fields.key);
    [fields.region.value, fields.model.value, fields.keeps.checked] = [region, model, no_logging];
    polly.fill(isOfPolly ? service : null);
    showKind();
    heading.textContent = service ? `Change ${service.name}` : "Add a voice service";
    save.textContent = service ? "Save" : "Add this voice service";
    cancel.hidden = !service;
    [wrong.textContent, said.textContent, problem.textContent] = ["", "", ""];
    first = JSON.stringify(valuesOf());
  };
  fill(null);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(save)) return;
    const body = { ...valuesOf(), version: changed?.version };
    const [method, path] = changed ? ["PUT", `${SERVICES}/${changed.id}`] : ["POST", SERVICES];
    if (!(await changeVoice(save, "Saving", wrong, "This was not saved", method, path, body))) return;
    fill(null);
    said.textContent = `“${body.name}” is saved. Test it, and say below who may use it.`;
    lookAgain();
  });
  drafts.push(() => form.isConnected && JSON.stringify(valuesOf()) !== first);
  return showRows;
}

// What a voice service on Amazon Polly needs: see `addBedrockFields` in backends.js.
function addPollyFields(place) {
  added(place, "p", "AWS charges the account of the key, or of the role if there is one. A budget in AWS can warn you, and does not stop anything.", "about");
  added(place, "p", "AWS may keep what is read and improve its services with it. Only an opt-out policy for AI services of your organization in AWS prevents that.", "why");
  const engine = addField(place, "Voices", "select", `With what AWS takes for a million characters, by its prices of ${PRICE_OF}. Generative ones sound more like a person, and are in fewer regions.`);
  for (const [value, [words, price]] of ENGINES) added(engine, "option", `${words}, $${price * 1000}`).value = value;
  const region = addInput(place, "Region of AWS", REGION_FIRST, "Such as us-west-2 or eu-central-1.");
  let hasOwnRole = false;
  const choices = added(place, "fieldset", "", "choices");
  added(choices, "legend", "How this service signs in to AWS", "title");
  const ways = [
    [true, "With the AWS role of this service", "Better, if this service itself runs in AWS, on EC2 or ECS, and has a role there: then no key is stored."],
    [false, "With an access key", "Of a user in AWS that is there only for this. It is used only to ask for access that lasts an hour."],
  ].map(([value, title, about]) => {
    const input = addChoice(choices, "radio", title, about);
    input.name = "voices-sign-in";
    input.addEventListener("change", () => {
      hasOwnRole = value;
      show(true);
    });
    return [value, input];
  });
  const ofKey = added(place, "div", "", "fields");
  const parts = [];
  for (const [at, title] of ["Access key ID", "Secret access key"].entries()) {
    const input = addInput(ofKey, title, "", "");
    hideWhatIsIn(input, (now) => (parts[at] = now));
  }
  const hint = added(ofKey, "p", "", "hint");
  hint.role = "status";
  const role = addInput(place, "Role", "", " ");
  const more = addMore(place, "What to do in AWS first");
  const steps = added(more, "ol", "", "steps");
  const notRoot = added(more, "p", "Never use a key of the account's root user.", "why");
  const rights = added(more, "div", "", "fields");

  let saved = null;
  let isShown = false;
  let written = "";
  const showRights = () => {
    const [at, by] = [region.value.trim(), role.value.trim()];
    const now = JSON.stringify([at, by, hasOwnRole]);
    if (now === written) return;
    written = now;
    steps.replaceChildren();
    for (const step of stepsInAws(by !== "", hasOwnRole, [])) added(steps, "li", step);
    notRoot.hidden = hasOwnRole;
    rights.replaceChildren();
    const all = rightsForPolly(at, by, hasOwnRole);
    if (!all) added(rights, "p", `Enter ${hasOwnRole || by ? "the region and the role" : "the region"} above first: the rights to copy are then written here.`, "hint");
    for (const [title, policy] of all ?? []) addRights(rights, title, policy);
  };
  const show = (shown) => {
    isShown = shown;
    place.hidden = !isShown;
    for (const [value, input] of ways) input.checked = value === hasOwnRole;
    ofKey.hidden = hasOwnRole;
    const isElsewhere = saved && isGovCloud(region.value.trim()) !== isGovCloud(saved.region);
    const canKeep = Boolean(saved?.has_key) && !isElsewhere;
    for (const input of parts) {
      input.disabled = !isShown || hasOwnRole;
      if (input.disabled) emptySecret(input);
    }
    const isTyped = parts.some((input) => input.value !== "");
    for (const input of parts) input.required = isTyped || !canKeep;
    putText(
      hint,
      canKeep
        ? "One is saved, which nobody can read here. Leave both empty to keep it."
        : `${saved?.has_key ? "Enter the key again, because GovCloud and the other regions have separate accounts. " : ""}After it is saved, nobody can read it here.`,
    );
    region.disabled = engine.disabled = role.disabled = !isShown;
    region.required = true;
    role.required = hasOwnRole;
    putHint(
      role,
      hasOwnRole
        ? "The role in AWS that may use Polly, by its ARN, such as arn:aws:iam::123456789012:role/voices. The role of this service has to be allowed to take it on."
        : "Only if the user may not use Polly itself, but may take on a role that does: its ARN, such as arn:aws:iam::123456789012:role/voices.",
    );
    showRights();
  };
  place.addEventListener("input", () => show(isShown));
  const fill = (service) => {
    saved = service;
    hasOwnRole = Boolean(service && !service.has_key);
    [engine.value, region.value, role.value] = [service?.model ?? "neural", service?.region ?? REGION_FIRST, service?.role_arn ?? ""];
    for (const input of parts) emptySecret(input);
  };
  const value = () => {
    const all = { region: region.value.trim(), model: engine.value, role_arn: role.value.trim() || null };
    if (hasOwnRole) return saved?.has_key ? { ...all, key: null } : all;
    if (parts.every((input) => input.value === "")) return all;
    return { ...all, key: parts.map((input) => input.value.trim()).join(":") };
  };
  return { show, fill, value };
}

// The rights that have to be there in AWS: those of `speech_policy` in aws/polly.rs, and what
// the service needs to ask for them. Null as long as something is missing.
function rightsForPolly(region, role, hasOwnRole) {
  const partition = isGovCloud(region) ? "aws-us-gov" : "aws";
  const [, ofRole, account = "ACCOUNT"] = ROLE_IN_AWS.exec(role) ?? [];
  if (!REGION_OF_AWS.test(region) || (role && ofRole !== partition) || (hasOwnRole && !role)) return null;
  const speaks = allows(["polly:SynthesizeSpeech", "polly:DescribeVoices"], "*");
  return rightsInAws(partition, account, role, hasOwnRole, [speaks]);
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
    const isMeant = ones.filter(([, one]) => all.checked || one.checked).map(([id]) => id);
    const used = services.filter(({ id }) => isMeant.includes(id));
    // With the dearest of them.
    const price = Math.max(...(used.length > 0 ? used : services).map(priceOf));
    costs.textContent = characters > 0
      ? `That is ${inDollars((characters * price) / 1000)} a month for each person at most. ${estimateWith(used)}`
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
  return addArea(part, (area, use, services) => {
    area.className = "fields";
    const all = use.reduce((sum, { characters }) => sum + characters, 0);
    const of = (id) => services.find((service) => service.id === id);
    const dollars = use.reduce((sum, { characters, service_id }) => sum + (characters * priceOf(of(service_id))) / 1000, 0);
    if (all === 0) return void added(area, "p", "Nothing.", "none");
    added(area, "p", `${inNumbers(all)} characters in all, about ${inDollars(dollars)}. ${estimateWith(use.map(({ service_id }) => of(service_id) ?? {}))}`);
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
      "At first that is done by this server's voice, if it is set up, or else by the voices of their own device. The service sends nothing to anybody for that, and it costs nothing. Some devices speak with the help of a server of their maker.",
      "There can be voices of voice services too. What is read is sent there, and costs. Nobody has them until you allow it, and each person is told first where the text goes.",
    ]);

    addPart(place, "Voice calls", [
      "People can talk with Claude Code in its terminal, as on the phone: while a call is on, their microphone goes through this service to their system, and Claude Code there sends it to Anthropic.",
      "The service keeps nothing of it, and logs only who called when, and for how long. In that system every program can listen, also other agents that work there.",
      "A call needs a Claude account with a plan, no API key. At the first one the system installs what plays sound, about 60 MB. Nobody may call until you allow it. Where you forbid it, calls that are on end within seconds.",
    ]);

    const showOwn = addOwnVoice(place);
    const showServices = addServices(place);

    const forAll = addPart(place, "For everybody", "It counts from the next recording or answer on.");
    // Which of them are open, since they are drawn anew.
    const open = new Set();
    const showForAll = addArea(forAll, (area, rule, services, hasOwn) => {
      const { dictation, reading, own_voice, calls, version } = rule;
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
      if (hasOwn && reading) {
        added(area, "p", own_voice ? "Everybody may use this server's voice, except where a group may not." : "Nobody may use this server's voice, except where a group may.");
        const own = addKeyed(area, `${own_voice ? "Forbid" : "Allow"} this server's voice for everybody`, "wraps", "all-own", async () => {
          const body = { dictation, reading, own_voice: !own_voice, version };
          if (await changeVoice(own, "Saving", ofAll, "This rule was not changed", "PUT", `${VOICE}/everybody`, body)) lookAgain();
        });
      }
      added(area, "p", calls ? "Everybody may make voice calls, except where a group may not." : "Nobody may make voice calls, except where a group may.");
      const call = addKeyed(area, `${calls ? "Forbid" : "Allow"} voice calls for everybody`, "wraps", "all-calls", async () => {
        const body = { dictation, reading, calls: !calls, version };
        if (await changeVoice(call, "Saving", ofAll, "This rule was not changed", "PUT", `${VOICE}/everybody`, body)) lookAgain();
      });
      addServiceRule(area, rule, services, `${VOICE}/everybody`, "everybody", ofAll, open);
    });
    const ofAll = addProblem(forAll);

    const ofGroups = addPart(place, "For groups", [
      "It counts for the members instead of what is set for everybody. Who is in several groups with a rule may do only what all of them allow, with the lowest number of characters.",
      "Who is added to a group has it after signing in again.",
    ]);
    const showGroups = addArea(ofGroups, (area, groups, services, hasOwn) => {
      area.className = "fields";
      if (groups.length === 0) added(area, "p", "No group has a rule.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const rule of groups) {
        const { group, name, dictation, reading, own_voice, calls, version } = rule;
        const called = groupInWords({ group, name });
        const row = added(rows, "li", "", "row");
        const words = added(row, "div", "");
        added(words, "span", called, "title");
        const both = [`Its members may ${dictation ? "" : "not "}dictate.`, `They may ${reading ? "" : "not "}have answers read aloud.`];
        if (hasOwn && reading) both.push(`They may ${own_voice ? "" : "not "}use this server's voice.`);
        both.push(`They may ${calls ? "" : "not "}make voice calls.`);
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
        if (hasOwn && reading) {
          const own = addKeyed(actions, `${own_voice ? "Forbid" : "Allow"} this server's voice`, "wraps", `own:${group}`, async () => {
            const body = { dictation, reading, own_voice: !own_voice, version };
            if (await changeVoice(own, "Saving", problem, "This rule was not changed", "PUT", voiceOf(group), body)) lookAgain();
          });
          own.ariaLabel = `${own_voice ? "Forbid" : "Allow"} this server's voice for ${called}`;
        }
        const call = addKeyed(actions, `${calls ? "Forbid" : "Allow"} voice calls`, "wraps", `calls:${group}`, async () => {
          const body = { dictation, reading, calls: !calls, version };
          if (await changeVoice(call, "Saving", problem, "This rule was not changed", "PUT", voiceOf(group), body)) lookAgain();
        });
        call.ariaLabel = `${calls ? "Forbid" : "Allow"} voice calls for ${called}`;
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
    const group = addGroupChoice(pair, { whyNot: ({ voice }) => (voice ? "This group has a rule already: change it above." : "") });
    const members = addField(added(pair, "div", ""), "Its members", "select");
    added(members, "option", "may dictate").value = "yes";
    added(members, "option", "may not dictate").value = "no";
    const readers = addField(added(pair, "div", ""), "Reading aloud", "select");
    added(readers, "option", "is allowed").value = "yes";
    added(readers, "option", "is not allowed").value = "no";
    // Asked only if there is one. Until somebody chooses it is as for everybody.
    const ofOwn = added(pair, "div", "");
    const hearers = addField(ofOwn, "This server's voice", "select");
    added(hearers, "option", "is allowed").value = "yes";
    added(hearers, "option", "is not allowed").value = "no";
    const callers = addField(added(pair, "div", ""), "Voice calls", "select");
    added(callers, "option", "are allowed").value = "yes";
    added(callers, "option", "are not allowed").value = "no";
    const asked = new Set();
    for (const one of [hearers, callers]) one.addEventListener("change", () => asked.add(one));
    const showAsForAll = ({ own, everybody }) => {
      ofOwn.hidden = !own.is_set_up;
      if (!asked.has(hearers)) hearers.value = everybody.own_voice ? "yes" : "no";
      if (!asked.has(callers)) callers.value = everybody.calls ? "yes" : "no";
    };
    addWhoseGroups(form);
    const notAdded = addProblem(form);
    const add = added(form, "button", "Add this rule");
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (isTooSoon(add)) return;
      const [dictation, reading, calls] = [members, readers, callers].map(({ value }) => value === "yes");
      // Left out, the service takes what is so for everybody.
      const own = ofOwn.hidden ? {} : { own_voice: hearers.value === "yes" };
      const body = { dictation, reading, calls, ...own, version: current.found.version_of_none };
      if (!(await changeVoice(add, "Adding", notAdded, "This rule was not added", "PUT", voiceOf(group.value()), body))) return;
      group.choose("");
      asked.clear();
      lookAgain();
    });
    // Closing the page would lose it.
    drafts.push(() => form.isConnected && group.value() !== "");

    const showUse = addUse(place);

    return (found) => {
      putText(state, voiceInWords(found));
      showOwn(found.own);
      showServices(found.services);
      showForAll(found.everybody, found.services, found.own.is_set_up);
      showGroups(found.groups, found.services, found.own.is_set_up);
      showUse(found.use, found.services);
      group.show(found.known);
      showAsForAll(found);
    };
  };
  // A container that has just been started may answer in a moment.
  const load = async () => {
    const [found, use, known] = (await askAll(VOICE, `${VOICE}/use`, KNOWN_GROUPS)) ?? [null];
    return found && { ...found, use, known };
  };
  return showView("Voice", "#voice", load, draw, (found) => [found, found.own].some(({ is_set_up, answers }) => is_set_up && !answers));
}
