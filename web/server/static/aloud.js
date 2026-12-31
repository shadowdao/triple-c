"use strict";

// Reading aloud: the last answer of a terminal when somebody asks for it, and by itself
// which terminal is done or needs somebody. What is said comes from the service, and never
// from anything that is on this page. It is said by a voice of the device, by that of this
// server, or by one of a voice service: then the service of this page gives the sound, piece
// by piece.

const VOICE_OF_ME = "/api/me/voice";
// On while this browser is the one that says announcements, and the ID it made up for itself.
const IS_ON = "aloud";
const DEVICE = "aloud-device";
// Whoever has this lock is the one tab that says them, and whoever has that one speaks now.
const SPEAKER = "triple-c-speaks";
const MOUTH = "triple-c-mouth";
// Held while a microphone is on, by whichever tab.
const RECORDING = "triple-c-records";
// How long a tab that comes to the front waits for a word of the one that speaks: a phone
// can put that to sleep.
const LONGEST_SILENCE = 2000;
// The longest that is given to a voice at once: some browsers are said to stop in longer ones.
const MOST_SAID = 200;
// How long a voice may take to begin, and to say that much.
const LONGEST_BEGINNING = 5000;
const LONGEST_SAYING = 60 * 1000;
// How long the service may take for the sound of a piece: it gives up before that.
const LONGEST_SOUND = 75 * 1000;
// How long a browser may take to let sound begin, and how much longer than it is it may play.
const LONGEST_WAKING = 1000;
const MORE_THAN_ITS_LENGTH = 5000;
// Some browsers know their voices only after a moment.
const LONGEST_FOR_VOICES = 2000;
// The states that can be announced.
const SAID_STATES = new Map([
  ["done", ["A terminal is done", "Claude has finished what it was asked for."]],
  ["needs_you", ["A terminal needs you", "Claude asks for a permission or an answer."]],
  ["failed", ["A terminal has failed", "Claude had to give up, or a limit was reached."]],
]);

const SWITCHED_OFF = "Reading aloud was switched off by an admin.";
// A browser on a Linux desktop asks Speech Dispatcher, which often comes without a voice or not at all.
const IS_LINUX = /Linux|X11/.test(navigator.userAgent) && !/Android|CrOS/.test(navigator.userAgent);
// Chromium asks it only with this option: kEnableSpeechDispatcher in its content_switches.cc.
const START_AGAIN = `then start the browser again${/Chrome\//.test(navigator.userAgent) ? " with the option --enable-speech-dispatcher" : ""}`;
const NO_VOICES = `This browser has no voices of its own.${IS_LINUX ? ` On Linux, install speech-dispatcher and espeak-ng, ${START_AGAIN}.` : ""}`;
// Then this server's reads, if there is one, whatever was chosen of a device.
const NO_VOICES_BUT_OWN = "This device has no voices of its own, so this server's voice reads.";
const ELSEWHERE = "Reads aloud on another device now.";
const PRESS_FIRST = "Click or press a key, so that this page may speak.";
const NOT_WHILE_RECORDING = "Nothing is read aloud while you dictate.";
const NOT_IN_A_CALL = "Nothing is read aloud during a call.";
const WHY_NOTHING = new Map([
  ["none", "There is no answer to read yet. A terminal that was opened before the last update has none, and what was answered before reading aloud was allowed is not kept."],
  ["off", "Claude's answers are not passed on: the setting “Messages in the overview” is off."],
  ["code", "The answer has only code."],
]);

// Why a voice service does not read. “Office” is its name here.
const WHY_NO_SOUND = new Map([
  ["used_up", () => "Your characters for this month are used up."],
  ["not_told", (name) => `“${name}” is another one now.`],
  ["gone", (name) => `“${name}” is not there for you any more.`],
  ["key_refused", (name) => `“${name}” refuses the key of this installation. An admin can enter another.`],
  ["no_access", (name) => `“${name}” gets no access at AWS. An admin can find out why.`],
  ["not_allowed", (name) => `“${name}” does not let this installation use this voice, or its model. Choose another voice, or ask an admin.`],
  ["busy", (name) => `“${name}” is busy.`],
  ["slow", (name) => `“${name}” does not answer.`],
  ["not_reached", (name) => `“${name}” cannot be reached.`],
]);
// The same of this server's own voice, which the service calls like this: voice/own.rs.
const OWN_NAME = "This server’s voice";
const WHY_NOT_OWN = new Map([
  ["gone", "This server's voice is not there for you any more."],
  ["key_refused", "This server's voice does not let the service in: their secrets are not the same. An admin can change that."],
  ["busy", "This server's voice is reading to others."],
  ["slow", "This server's voice does not answer."],
  ["not_reached", "This server's voice cannot be reached."],
  ["language", "This answer is in a language that this server's voice does not speak."],
]);
const TRIED = "This is how it sounds when something is read aloud.";

const CAN_SPEAK = "speechSynthesis" in window && "SpeechSynthesisUtterance" in window;
const aloudTabs = new BroadcastChannel("aloud");

// What the person has chosen, once it is known.
let chosenVoice = null;
// A voice of a voice service that is to speak instead, if it can.
let chosenService = null;
// The voice of this server, if there is one. It speaks if nothing is chosen, and not if it was
// chosen that the browser may take any of its own.
let ownVoice = null;
let isOnDevice = false;
let chosenStates = null;
// Raised by whatever makes it silent. What belongs to an older one is thrown away.
let turn = 0;
// Ends the sentence that is being said, and the request that is on its way.
let endSaying = null;
let aloudRequest = null;
// What this tab does now: nothing, "news", or "answer".
let speaks = null;
// The turn in which it says what is new, or waits to.
let newsTurn = null;
// The question that is open about what is being read.
let askingAloud = null;
// Why announcements were said by the device instead, so that it is said once.
const toldInstead = new Set();
// The terminal whose answers can be read here: its path, and what is being shown.
let answerOf = null;
// Whether this tab says announcements, and how it gives that up.
let giveUpSpeaking = null;
let isWaitingToSpeak = false;
// The last change of each terminal when this tab began to listen, and since.
let knownChanges = null;
// What is to be said, by terminal.
const pending = new Map();

// Whose voice the service of this page is to give the sound of, if not the device's.
const voiceOfService = () => chosenService ?? (chosenVoice || isOnDevice ? null : ownVoice);
// Whether there may be sound from the service: also if the device turns out to have no voices.
const mayGetSound = () => Boolean(voiceOfService() ?? (ownVoices().length === 0 && ownVoice));
// What the service is told if this device cannot do what it may be asked for. Not looked up if
// nobody asks it: to find none takes a while.
const ifVoiceless = async (byDevice) =>
  ownVoice && (byDevice || voiceOfService()?.service !== ownVoice.service) && (await voicesOfDevice()).length === 0 ? { no_voices: true } : {};
const isOn = () => ifItCan(() => localStorage.getItem(IS_ON)) !== null;
const speaksHere = () => giveUpSpeaking !== null;
// Browsers let a page make a sound only after somebody has done something on it.
const maySpeak = () => navigator.userActivation?.hasBeenActive ?? true;

// Where the browser lets a page keep nothing, it is another one after each loading.
let deviceHere = null;
function ownDevice() {
  deviceHere = ifItCan(() => localStorage.getItem(DEVICE)) ?? deviceHere ?? crypto.randomUUID();
  ifItCan(() => localStorage.setItem(DEVICE, deviceHere));
  return deviceHere;
}
const isKeptHere = () => ownDevice() === ifItCan(() => localStorage.getItem(DEVICE));

// Says something of its own over the page, which must not move. What only those need who
// see nothing is not shown.
const aloudSays = added(document.body, "p", "", "aloud-says unheard");
aloudSays.role = "status";
let sayingEnds = 0;
function tellAloud(text, isShown = true) {
  clearTimeout(sayingEnds);
  aloudSays.classList.toggle("unheard", !isShown || !text);
  aloudSays.textContent = text;
  if (isShown && text && text !== PRESS_FIRST) sayingEnds = setTimeout(() => tellAloud(""), 10 * 1000);
}

// Voices

// Only those that the browser says are of the device: others send the text to its maker. That
// is all it says. What speaks on a phone may still use a server: the page tells of that.
const ownVoices = () => (CAN_SPEAK ? speechSynthesis.getVoices().filter(({ localService }) => localService) : []);

// Waited for once: a device that has none would make each reading wait.
let waitingForVoices = null;
async function voicesOfDevice() {
  if (!CAN_SPEAK || ownVoices().length > 0) return ownVoices();
  waitingForVoices ??= new Promise((resolve) => {
    speechSynthesis.addEventListener("voiceschanged", resolve, { once: true });
    setTimeout(resolve, LONGEST_FOR_VOICES);
  });
  await waitingForVoices;
  return ownVoices();
}

const languageOf = (tag) => tag.toLowerCase().split(/[-_]/)[0];

// The chosen one, or one that speaks the same language, or the browser's own choice.
function pickVoice(voices, wanted) {
  const speaking = (tag) => voices.find(({ lang }) => languageOf(lang) === languageOf(tag));
  const usual = voices.find((one) => one.default);
  if (wanted) return voices.find(({ name, lang }) => name === wanted.name && lang === wanted.language) ?? speaking(wanted.language) ?? usual ?? voices[0];
  return usual ?? speaking(navigator.language) ?? voices[0];
}

// Some browsers let a page speak later only if it has spoken during a press.
let isUnlocked = false;
function unlock() {
  if (mayGetSound() && !sounds) wakeSounds();
  if (isUnlocked || !CAN_SPEAK || speaks) return;
  isUnlocked = true;
  speechSynthesis.speak(new SpeechSynthesisUtterance(""));
}

// Made when it is needed, and once: some browsers let only few of them be.
let sounds = null;
function wakeSounds() {
  sounds ??= new AudioContext();
  // Also if it runs: it may be about to rest.
  sounds.resume().catch(() => {});
  return sounds;
}

// It takes power while it runs. A tab that says announcements keeps it: some browsers would
// not wake it again without a press.
function restSounds() {
  if (sounds && !speaksHere()) sounds.suspend().catch(() => {});
}

// Being silent, and speaking

// The one way to make this tab silent, whatever it does. Nothing that arrives later counts.
function hush() {
  turn += 1;
  pending.clear();
  aloudRequest?.abort();
  aloudRequest = null;
  if (CAN_SPEAK && speaks) speechSynthesis.cancel();
  endSaying?.("stopped");
  askingAloud?.close();
  become(null);
}

// All tabs, before something else is to be heard, or somebody speaks.
function hushAll() {
  hush();
  aloudTabs.postMessage({ type: "hush" });
}

function become(what, words = "") {
  speaks = what;
  if (!what) restSounds();
  showAnswerButton(words);
}

function inUtterances(text) {
  const parts = [];
  let rest = text.trim();
  while (rest.length > MOST_SAID) {
    const head = rest.slice(0, MOST_SAID + 1);
    const after = (...ends) => Math.max(...ends.map((end) => head.lastIndexOf(end) + 1));
    let at = after(". ", "! ", "? ", "。") || after(", ", "; ", ": ") || head.lastIndexOf(" ");
    // Not in the middle of a character that takes two.
    if (at <= 0) at = /[\ud800-\udbff]/.test(head[MOST_SAID - 1]) ? MOST_SAID - 1 : MOST_SAID;
    parts.push(rest.slice(0, at).trim());
    rest = rest.slice(at).trim();
  }
  if (rest) parts.push(rest);
  return parts;
}

// Says one of them. Resolves with "said", "stopped", "blocked" if the browser does not let
// the page speak, or "broken".
function sayOne(text, voice) {
  return new Promise((resolve) => {
    const utterance = new SpeechSynthesisUtterance(text);
    [utterance.voice, utterance.lang] = [voice, voice.lang];
    let timer = 0;
    const end = (how) => {
      clearTimeout(timer);
      if (endSaying === end) endSaying = null;
      resolve(how);
    };
    // Kept here too: a browser may forget one that nothing refers to, and then says no end.
    end.utterance = utterance;
    endSaying = end;
    const within = (time) => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        // First, since a browser may say at once that it was cancelled.
        end("broken");
        speechSynthesis.cancel();
      }, time);
    };
    utterance.onstart = () => within(LONGEST_SAYING);
    utterance.onend = () => end("said");
    utterance.onerror = ({ error }) => {
      if (["canceled", "interrupted"].includes(error)) end("stopped");
      else end(error === "not-allowed" ? "blocked" : "broken");
    };
    within(LONGEST_BEGINNING);
    // It may have been left paused, or with something that never ended.
    if (speechSynthesis.speaking || speechSynthesis.pending) speechSynthesis.cancel();
    speechSynthesis.resume();
    speechSynthesis.speak(utterance);
  });
}

// Says these one after the other, as long as it is still this turn, and returns how that
// ended.
async function sayAll(texts, voice, mine, begins = () => {}) {
  if (!voice) return texts.length > 0 ? "voiceless" : "said";
  for (const [index, text] of texts.entries()) {
    if (mine !== turn) return "stopped";
    begins(index);
    for (const part of inUtterances(text)) {
      const how = await sayOne(part, voice);
      if (mine !== turn) return "stopped";
      if (how !== "said") return how;
    }
  }
  return "said";
}

// The sound of a piece. Whoever gets none knows why by the error's `code`.
async function askForSound(id, at, signal) {
  const options = { method: "POST", cache: "no-store", headers: asMyself(), signal: AbortSignal.any([signal, AbortSignal.timeout(LONGEST_SOUND)]) };
  const before = arrivals;
  const send = () => fetch(`/api/voice/readings/${id}/${at}`, options);
  // Once more if it did not arrive. The service lets nobody ask for one more often.
  const response = await send().catch((error) => (error.name === "TypeError" ? send() : Promise.reject(error)));
  const isAnother = isForAnother(response);
  if (response.ok && !isAnother) return response.arrayBuffer();
  const { code } = await response.json().catch(() => ({}));
  const isOver = isAnother || response.status === 401;
  if (isOver) signedOut(before, isAnother || code === "other_account");
  throw Object.assign(new Error(), { code, status: isOver ? 401 : response.status });
}

// Plays a piece. Resolves as `sayOne` does.
async function playOne(sound, mine) {
  const context = wakeSounds();
  const buffer = await context.decodeAudioData(sound).catch(() => null);
  if (mine !== turn) return "stopped";
  if (!buffer) return "broken";
  await Promise.race([context.resume().catch(() => {}), new Promise((resolve) => setTimeout(resolve, LONGEST_WAKING))]);
  if (mine !== turn) return "stopped";
  if (context.state !== "running") return "blocked";
  return new Promise((resolve) => {
    const source = context.createBufferSource();
    const end = (how) => {
      clearTimeout(timer);
      if (endSaying === end) endSaying = null;
      source.onended = null;
      source.stop();
      source.disconnect();
      resolve(how);
    };
    // A phone can take the sound away, such as for a call.
    const timer = setTimeout(() => end("broken"), buffer.duration * 1000 + MORE_THAN_ITS_LENGTH);
    endSaying = end;
    source.buffer = buffer;
    source.onended = () => end("said");
    source.connect(context.destination);
    source.start();
  });
}

// Plays a reading of a voice service from the piece `from` on, and returns how that ended:
// as `sayOne` does, or with the `trouble` and the piece that it is `at`. The next piece is
// asked for when the one before begins, and no more: who stops has not used up all.
async function playAll({ id, pieces, from = 0 }, mine, begins = () => {}) {
  const { signal } = (aloudRequest = new AbortController());
  const get = (at) => {
    const sound = askForSound(id, at, signal);
    // It is looked at later.
    sound.catch(() => {});
    return sound;
  };
  let next = get(from);
  for (let at = from; at < pieces; at += 1) {
    let sound = null;
    try {
      sound = await next;
    } catch (trouble) {
      return mine === turn ? { trouble, at } : "stopped";
    }
    if (mine !== turn) return "stopped";
    begins(at, pieces);
    if (at + 1 < pieces) next = get(at + 1);
    const how = await playOne(sound, mine);
    if (mine !== turn) return "stopped";
    if (how === "broken") return { trouble: new Error(), at };
    if (how !== "said") return how;
  }
  return "said";
}

// Says what the service has made: a reading of a voice service, or texts for the device.
function sayFound(found, voice, mine, begins = () => {}) {
  if (found.id) return playAll(found, mine, begins);
  const before = found.before ?? 0;
  return sayAll(found.texts, voice, mine, (index) => begins(before + index, before + found.texts.length));
}

const whyNoSound = ({ code }, name) =>
  name === OWN_NAME ? (WHY_NOT_OWN.get(code) ?? "This server's voice cannot read this.") : (WHY_NO_SOUND.get(code) ?? (() => `“${name}” cannot read this.`))(name);
// Why it is not what was chosen that reads, and what does.
function whyInstead({ id, instead, instead_of, service }, does) {
  if (instead === "no_voices") return NO_VOICES_BUT_OWN;
  const why = instead === "gone" ? "The voice that you have chosen is not there any more." : whyNoSound({ code: instead }, instead_of ?? service);
  return `${why} ${id ? "This server's voice" : "A voice of this device"} ${does}.`;
}
// What is left of a reading, for the device, or as a reading by this server if that has no voices.
const askForRest = async ({ id }, at) => change("POST", `/api/voice/readings/${id}/${at}/texts`, await ifVoiceless(true));

// Whether a microphone is on in any tab.
async function isRecording() {
  const { held } = (await navigator.locks?.query()) ?? { held: [] };
  return held.some(({ name }) => name === RECORDING);
}

// While somebody dictates or is in a call nothing is said, or the microphone would hear it. Returns
// what ends that.
function keepQuiet() {
  hushAll();
  let end = () => {};
  const isOver = new Promise((resolve) => (end = resolve));
  navigator.locks?.request(RECORDING, { mode: "shared" }, () => isOver).catch(() => {});
  return end;
}

// Runs `say` with a voice, while no other tab speaks. It gives back how that ended. What
// somebody asked for does not wait for others, which were told to be silent: one of them
// can be asleep.
async function speakNow(mine, say, isAskedFor) {
  const run = async () => {
    if (mine !== turn) return "stopped";
    const voice = pickVoice(await voicesOfDevice(), chosenVoice);
    return mine === turn ? say(voice) : "stopped";
  };
  if (!navigator.locks) return run();
  try {
    return await navigator.locks.request(MOUTH, isAskedFor ? { steal: true } : {}, run);
  } catch (error) {
    if (error.name === "AbortError") return "stopped";
    throw error;
  }
}

function sayHowItEnded(how) {
  if (how === "blocked") tellAloud(PRESS_FIRST);
  if (how === "broken") tellAloud("The voice of this browser does not speak. Try another one under “Reading aloud”.");
  if (how === "voiceless") tellAloud(NO_VOICES);
}

// Asks something about what is being read. Resolves with what was pressed, or `null` if it
// was closed or something else is to be heard.
function askAloud(title, text, choices) {
  return new Promise((resolve) => {
    const dialog = (askingAloud = added(document.body, "dialog", "", "confirm"));
    const form = added(dialog, "form", "");
    const heading = added(form, "h2", title);
    dialog.ariaLabelledByElements = [heading];
    added(form, "p", text);
    const actions = added(form, "div", "", "actions");
    let pressed = null;
    const askedAt = performance.now();
    for (const [what, words, className] of choices) {
      const button = addedButton(actions, words, className, () => {
        // Not by a press that was meant for something else.
        if (isTooSoon(button, askedAt)) return;
        pressed = what;
        dialog.close();
      });
    }
    dialog.addEventListener("close", () => {
      dialog.remove();
      if (askingAloud === dialog) askingAloud = null;
      resolve(pressed);
    });
    dialog.showModal();
    actions.lastElementChild.focus();
  });
}

const whereItGoes = (telling) =>
  `What is read aloud is sent to ${whereIs(telling)} (“${telling.name}”), which ${telling.may_keep ? "may keep it" : "is not to keep it"}.`;

// Tells where the text goes, and lets the service know that somebody has agreed. Returns
// "service" or "device", or `null` if nothing is to be read.
async function agree(telling) {
  const about = `${whereItGoes(telling)} That is the text of Claude's answers, and in announcements the names of your terminals and systems. What may be a secret is left out, but that does not find everything.`;
  const pressed = await askAloud("A voice service is to read this", about, [
    ["service", "I know, use it", ""],
    ["device", "Use a voice of this device", ""],
  ]);
  if (pressed !== "service") return pressed;
  const found = await change("PUT", `${VOICE_OF_ME}/told`, { service: telling.service, told: telling.told });
  if (!found) return null;
  // It is another one since that was asked.
  return found.telling ? agree(found.telling) : "service";
}

// Reads what `get` gives, and asks what has to be asked: before a voice service is used, and
// when it fails. `get` is given whether the device is to read. Returns how it ended, as
// `sayOne` does, or `null` if there is nothing to say of that.
async function readFound(mine, get, begins) {
  let found = await get(false);
  if (mine === turn && found?.why === "not_told") {
    const by = await agree(found.telling);
    if (mine !== turn || !by) return null;
    found = await get(by === "device");
    // Changed once more.
    if (found?.why === "not_told") found = await get(true);
  }
  if (mine !== turn || !found) return null;
  if (found.why || (!found.id && found.texts.length === 0)) {
    tellAloud(WHY_NOTHING.get(found.why) ?? WHY_NOTHING.get("none"));
    return null;
  }
  if (found.instead) tellAloud(whyInstead(found, "reads"));
  for (;;) {
    const what = found;
    const how = await speakNow(mine, (voice) => sayFound(what, voice, mine, begins), true);
    if (mine !== turn) return null;
    if (!how.trouble) return how;
    const { trouble, at } = how;
    if (trouble.status === 401) return null;
    if (trouble.status === 403) throw trouble;
    // It was told of another one, and is asked for the same piece again.
    if (trouble.code === "not_told") {
      const { services } = (await knowChoices()) ?? { services: [] };
      const telling = services.find(({ service }) => service === chosenService?.service);
      const by = telling && !telling.is_told ? await agree(telling) : "device";
      if (mine !== turn || !by) return null;
      if (by === "service") {
        found = { ...found, from: at };
        continue;
      }
    } else if ((await voicesOfDevice()).length === 0) {
      // Then there is nothing to ask: this server goes on, or nobody does.
      const why = whyNoSound(trouble, found.service);
      if (mine !== turn) return null;
      const rest = ownVoice && found.service !== OWN_NAME ? await askForRest(found, at) : null;
      if (mine !== turn) return null;
      tellAloud(rest?.id ? `${why} This server's voice goes on.` : `${why} This device has no voices that could go on.`);
      if (!rest?.id) return null;
      found = rest;
      continue;
    } else {
      const goesOn = await askAloud(whyNoSound(trouble, found.service), "Shall a voice of this device go on?", [
        ["stop", "Stop", ""],
        ["device", "Go on with this device", "primary"],
      ]);
      if (mine !== turn || goesOn !== "device") return null;
    }
    const rest = await askForRest(found, at);
    if (mine !== turn || !rest) return null;
    found = { ...rest, before: at };
  }
}

// The last answer

// Reads it from the beginning. Whatever is being said stops first.
async function readAnswer() {
  const from = answerOf;
  if (!from) return;
  hushAll();
  const mine = turn;
  if (!CAN_SPEAK && !mayGetSound()) return tellAloud(NO_VOICES);
  // While this is a press.
  if (mayGetSound()) wakeSounds();
  become("answer");
  tellAloud("Reading.", false);
  try {
    if (await isRecording()) {
      const why = (await isInCall()) ? NOT_IN_A_CALL : NOT_WHILE_RECORDING;
      return void (mine === turn && tellAloud(why));
    }
    if (mine !== turn) return;
    const get = async (byDevice) => {
      const body = JSON.stringify({ on_device: byDevice, ...(await ifVoiceless(byDevice)) });
      if (mine !== turn) return null;
      const over = (aloudRequest = new AbortController());
      const signal = AbortSignal.any([over.signal, AbortSignal.timeout(LONGEST_LOOK)]);
      const headers = { "content-type": "application/json" };
      return ask(`${from.path}/reading`, { method: "POST", headers, body, signal });
    };
    const how = await readFound(mine, get, (index, count) => become("answer", count > 1 ? `${index + 1} of ${count}` : ""));
    if (mine !== turn || !how) return;
    if (how === "said") tellAloud("That was all.", false);
    else sayHowItEnded(how);
  } catch (error) {
    if (mine !== turn) return;
    if (error.status === 403) switchedOff();
    else tellAloud(`The answer cannot be read: ${error.message}.`);
  } finally {
    if (mine === turn) {
      become(null);
      // What came meanwhile.
      sayNews();
    }
  }
}

const aloudButton = element("aloud");
function showAnswerButton(words) {
  aloudButton.hidden = !answerOf;
  const [text, count] = aloudButton.querySelectorAll(".whole, .count");
  aloudButton.dataset.speaks = speaks !== null;
  text.textContent = speaks ? "Stop" : "Read the last answer";
  count.textContent = words;
  aloudButton.ariaLabel = speaks ? "Stop reading" : "Read the last answer";
}

function pressAloud() {
  if (!speaks) return void readAnswer();
  const wasAnswer = speaks === "answer";
  hush();
  if (wasAnswer) tellAloud("Stopped.", false);
}

// At a terminal of Claude, if this person may.
async function offerAnswers(mine) {
  const found = await knowChoices();
  if (shown !== mine) return;
  if (found?.calls) offerCall(mine);
  if (!found?.reading) return;
  answerOf = mine;
  showAnswerButton("");
}

function stopOfferingAnswers() {
  answerOf = null;
  if (speaks === "answer") hush();
  else showAnswerButton("");
}

// What was chosen

// What the service has, as it said last, and what shows that on the page: one for each part of
// it, which knows whether something was chosen there that is not saved yet.
let savedSpeak = null;
let speakParts = [];
const SPEAK_OF = {
  voice: ({ voice, service, on_device }) => ([chosenVoice, chosenService, isOnDevice] = [voice, service, Boolean(on_device)]),
  states: ({ states }) => (chosenStates = states),
};
// Takes over what is saved, except for what somebody is choosing now.
function showSaved() {
  for (const [what, take] of Object.entries(SPEAK_OF)) {
    const part = speakParts.find((one) => one.what === what && one.isHere());
    if (part?.isOpen()) continue;
    take(savedSpeak);
    part?.show();
  }
}

// Asks for it. `null` if it cannot be had.
async function knowChoices() {
  const found = await ask(`${VOICE_OF_ME}?device=${ownDevice()}`).catch(() => null);
  if (found) takeChoices(found);
  return found;
}

function takeChoices(found) {
  savedSpeak = found.speak;
  ownVoice = found.own && { service: found.own.service, voice: found.own.voice };
  showSaved();
  // Another person may have signed in here, or another device was chosen.
  if (isOn() && (found.speaks !== "here" || !found.reading)) turnOffHere();
}

// Announcements: which tab says them

function turnOffHere() {
  ifItCan(() => localStorage.removeItem(IS_ON));
  aloudTabs.postMessage({ type: "changed" });
  stopListening();
}

function switchedOff() {
  turnOffHere();
  hush();
  tellAloud(SWITCHED_OFF);
}

function stopListening() {
  giveUpSpeaking?.();
  knownChanges = null;
  pending.clear();
  if (speaks === "news") hush();
  if (aloudSays.textContent === PRESS_FIRST) tellAloud("");
}

// Waits until this tab is the one that says them: the first of those that may speak.
// `steal` takes that from a tab that sleeps.
async function listen(steal = false) {
  if (!CAN_SPEAK || !isOn()) return;
  if (!maySpeak()) return hintToPress();
  if (aloudSays.textContent === PRESS_FIRST) tellAloud("");
  if (speaksHere() || (isWaitingToSpeak && !steal)) return;
  // Without locks nobody knows of the other tabs: then the one in front says them.
  if (!navigator.locks) return beginToListen(() => {});
  isWaitingToSpeak = true;
  await navigator.locks
    .request(SPEAKER, steal ? { steal: true } : {}, () => {
      isWaitingToSpeak = false;
      if (!isOn() || speaksHere()) return;
      return new Promise(beginToListen);
    })
    .catch(() => {
      // Another tab took it, since it had no answer.
      isWaitingToSpeak = false;
      giveUpSpeaking = null;
      stopListening();
      setTimeout(() => listen(), LONGEST_SILENCE);
    });
}

function beginToListen(end) {
  giveUpSpeaking = () => {
    giveUpSpeaking = null;
    end();
  };
  knownChanges = null;
  // The others need not ask for a press any more.
  aloudTabs.postMessage({ type: "here" });
  // What there is now is known, and is no news.
  knowChoices().then(askForAgents);
}

// Only if no other tab says them: then nothing is missed here.
async function hintToPress() {
  const { held } = (await navigator.locks?.query()) ?? { held: [] };
  if (!held.some(({ name }) => name === SPEAKER) && !maySpeak()) tellAloud(PRESS_FIRST);
}

let silence = 0;
// A tab that comes to the front asks whether the one that says them is awake.
function askWhoSpeaks() {
  if (document.hidden || !isOn() || speaksHere()) return;
  listen();
  if (!navigator.locks || !maySpeak()) return;
  aloudTabs.postMessage({ type: "is-anybody-there" });
  clearTimeout(silence);
  silence = setTimeout(async () => {
    const { held } = await navigator.locks.query();
    if (held.some(({ name }) => name === SPEAKER) && !speaksHere() && !document.hidden) listen(true);
  }, LONGEST_SILENCE);
}

aloudTabs.onmessage = ({ data }) => {
  if (data.type === "hush") hush();
  if (data.type === "is-anybody-there" && speaksHere()) aloudTabs.postMessage({ type: "here" });
  if (data.type === "here") {
    clearTimeout(silence);
    if (aloudSays.textContent === PRESS_FIRST) tellAloud("");
  }
  if (data.type !== "changed") return;
  if (!isOn()) return stopListening();
  if (speaksHere()) knowChoices();
  else listen();
};

// Announcements: what is said

// Looks for what is new in what the service said of the agents.
function hearOfAgents(found) {
  if (!speaksHere() || !found) return;
  // It could not be asked before. Nothing is lost by that.
  if (!chosenStates) return void knowChoices();
  const before = knownChanges;
  knownChanges = new Map(found.agents.map((agent) => [keyOfAgent(agent), agent.change]));
  if (!before) return;
  if (!navigator.locks && document.hidden) return;
  for (const agent of found.agents) {
    const { system, terminal, change, state } = agent;
    const key = keyOfAgent(agent);
    // What is not so any more need not be said.
    if (pending.get(key)?.change !== change) pending.delete(key);
    if (before.get(key) >= change || !chosenStates.includes(state)) continue;
    pending.set(key, { system, terminal, change });
  }
  sayNews();
}

// Why the device says announcements.
function tellOnce(why) {
  if (!toldInstead.has(why)) tellAloud(why);
  toldInstead.add(why);
}

// Says what waits, unless something is being said: then it comes after that. The service
// makes the sentences, and leaves out what is over by then or before somebody's eyes.
async function sayNews() {
  if (speaks || newsTurn === turn || pending.size === 0) return;
  const mine = (newsTurn = turn);
  let how = "stopped";
  try {
    how = await speakNow(mine, async (voice) => {
      if (pending.size === 0) return "stopped";
      const of = [...pending.values()].slice(-200);
      pending.clear();
      if (await isRecording()) return "stopped";
      const answer = await askForNews(of);
      if (mine !== turn || !answer) return "stopped";
      if (answer.why === "elsewhere") {
        turnOffHere();
        tellAloud(ELSEWHERE);
        return "stopped";
      }
      if (answer.id || answer.texts.length > 0) become("news");
      if (answer.instead) tellOnce(whyInstead(answer, "says this"));
      const how = await sayFound(answer, voice, mine);
      if (!how.trouble) return how;
      if (how.trouble.status === 403) throw how.trouble;
      // Nobody is asked anything by an announcement. The device says it, or this server.
      const rest = await askForRest(answer, how.at);
      if (mine !== turn || !rest) return "stopped";
      tellOnce(`${whyNoSound(how.trouble, answer.service)} ${rest.id ? "This server's voice" : "A voice of this device"} says this.`);
      return sayFound(rest, voice, mine);
    });
  } catch (error) {
    // It is not repeated: it would be old by then.
    if (error.status === 403 && mine === turn) switchedOff();
  }
  if (mine !== turn) return;
  newsTurn = null;
  sayHowItEnded(how);
  become(null);
  // What came meanwhile.
  sayNews();
}

async function askForNews(of) {
  const mine = turn;
  const voiceless = await ifVoiceless(false);
  if (mine !== turn) return null;
  const over = (aloudRequest = new AbortController());
  const signal = AbortSignal.any([over.signal, AbortSignal.timeout(LONGEST_LOOK)]);
  const body = JSON.stringify({ device: ownDevice(), of, ...voiceless });
  return ask("/api/voice/announcements", { method: "POST", headers: { "content-type": "application/json" }, body, signal });
}

// The part of the page

const ABOUT_ANNOUNCING = [
  "This browser says which of your Claude terminals is done, needs you or has failed: its name and that of its system, and never what Claude said.",
  "One device at a time does that, and only while Triple-C is open there. A device that sleeps says nothing: for that there are notifications, in the settings.",
];
const ABOUT_ANSWERS = [
  "At a terminal of Claude, “Read the last answer” reads what Claude said last. Ctrl+Shift+, does the same, and stops it.",
  "Code and tables are left out, and so is what may be a secret. That does not find everything: a password that is an ordinary word can be read.",
];
const ABOUT_OWN_VOICES =
  "The voices of this device cost nothing, and this page sends nothing to anybody for them. But what speaks on a device may use a server of its maker, as on some Android phones, and browsers do not always say so. The settings of the device for speech may say more.";
const REMEMBERED = "The choice is remembered for you, on all your devices.";
const ABOUT_THIS_SERVER = "This server's voice costs nothing either, and what it reads goes to nobody else. If an answer is in another language, another of its voices reads it, or one of this device.";
const ABOUT_SERVICES = "Those of a voice service get the text sent, and count.";

async function showAloud() {
  const mine = begin("Reading aloud");
  speakParts = [];
  say("Loading.", "busy");
  try {
    const found = await ask(`${VOICE_OF_ME}?device=${ownDevice()}`);
    if (listing !== mine || !found) return;
    takeChoices(found);
    const place = element("systems");
    if (!found.reading) added(place, "p", SWITCHED_OFF, "none");
    else {
      addAnnouncing(place, found.speaks === "elsewhere");
      await addVoices(place, mine, found);
      addPart(place, "Answers", ABOUT_ANSWERS);
    }
    if (listing === mine) say("");
  } catch (error) {
    if (listing === mine) say(`This cannot be shown: ${error.message}.`, "stop");
  }
}

// Says this at once, instead of whatever is being said. A voice service has a sentence of its
// own for that.
async function trySaying(text) {
  hushAll();
  const mine = turn;
  if (mayGetSound()) wakeSounds();
  become("answer");
  try {
    if (await isInCall()) return void (mine === turn && tellAloud(NOT_IN_A_CALL));
    const get = async (byDevice) => {
      const tried = (voice) => change("POST", "/api/voice/try", voice);
      if (!byDevice && voiceOfService()) return tried(voiceOfService());
      if (!(await ifVoiceless(true)).no_voices) return { texts: [text] };
      const found = mine === turn ? await tried(ownVoice) : null;
      return found && { ...found, instead: "no_voices" };
    };
    const how = await readFound(mine, get);
    if (mine === turn && how) sayHowItEnded(how);
  } catch (error) {
    if (mine !== turn) return;
    if (error.status === 403) switchedOff();
    else tellAloud(`This voice cannot be tried: ${error.message}.`);
  } finally {
    if (mine === turn) {
      become(null);
      // What came meanwhile.
      sayNews();
    }
  }
}

// Saves `chosen`, a part of what a person wants to hear, one time after the other. What another
// window has saved of the rest stays. Returns whether it is saved: not if nobody is signed in.
let savingSpeak = Promise.resolve();
function saveSpeak(chosen) {
  const run = async () => {
    const now = await ask(VOICE_OF_ME);
    const answer = now && (await change("PUT", VOICE_OF_ME, { speak: { ...now.speak, ...chosen } }));
    if (!answer) return false;
    savedSpeak = answer.speak;
    aloudTabs.postMessage({ type: "changed" });
    return true;
  };
  savingSpeak = savingSpeak.catch(() => {}).then(run);
  return savingSpeak;
}

// Whether that is saved after all, if its answer did not arrive.
async function isSaved(chosen) {
  const now = await ask(VOICE_OF_ME).catch(() => null);
  if (!now) return false;
  savedSpeak = now.speak;
  const parts = Object.keys(chosen).map((name) => [chosen[name], now.speak[name]]);
  return parts.every(([wanted, there]) => isAlike(wanted || null, there || null));
}

// Has what is chosen in a part of the page saved by itself, as the settings are: after a pause,
// since a list says each step that a key goes, and before somebody leaves. `chosen` gives what to
// save, `show` shows what is chosen now, and `about` what there is to say of it. Returns what is
// to be called when something was chosen.
function savesItself(part, what, { chosen, show, about = () => "" }) {
  const done = added(part, "p", "", "done");
  done.role = "status";
  const problem = addProblem(part);
  let timer = 0;
  let isDue = false;
  let running = null;
  const isOpen = () => isDue || running !== null;
  const goOn = async () => {
    while (isDue) {
      isDue = false;
      const wanted = chosen();
      let why = null;
      let isKnown = true;
      try {
        if (!(await saveSpeak(wanted))) why = "";
      } catch (error) {
        if (!error.isUnknown || !(await isSaved(wanted))) [why, isKnown] = [error.message, !error.isUnknown];
      }
      // Something else was chosen meanwhile, and that counts.
      if (isDue) continue;
      if (why === null) done.textContent = ["Saved.", about()].join(" ").trim();
      else if (why === "") askToSignIn(problem, `This was not done: ${whyNobody()}. What is saved is shown again.`);
      else problem.textContent = isKnown ? `${whyNotSaved(why)} What is saved is shown again.` : `It is not known whether this was saved: ${why}. What was saved before is shown.`;
    }
  };
  const save = () => {
    clearTimeout(timer);
    // Then all shows what is saved, also what another window has changed.
    return (running ??= goOn().finally(() => {
      running = null;
      showSaved();
    }));
  };
  const isHere = () => part.isConnected;
  const isTyped = () => isHere() && isOpen();
  isTyped.send = save;
  drafts.push(isTyped);
  speakParts.push({ what, isHere, isOpen, show });
  done.textContent = about();
  return () => {
    [done.textContent, problem.textContent] = ["", ""];
    isDue = true;
    clearTimeout(timer);
    timer = setTimeout(save, AFTER_CHOICE);
  };
}

function addAnnouncing(place, isElsewhere) {
  const part = addPart(place, "Announcements", ABOUT_ANNOUNCING);
  const says = added(part, "p", "");
  says.role = "status";
  const problem = addProblem(part);
  const button = addedButton(added(part, "div", "", "actions"), "", "primary wraps", async () => {
    if (isTooSoon(button)) return;
    unlock();
    const wasOn = isOn();
    // All tabs of this device have to find it.
    if (!wasOn && !isKeptHere()) return void (problem.textContent = "This browser does not let this page keep anything, so this device cannot be switched on.");
    const run = () => change("PUT", `${VOICE_OF_ME}/speaker`, { device: ownDevice(), speaks: !wasOn });
    if (!(await once(button, "Saving", problem, "Nothing was changed", run))) return;
    if (wasOn) turnOffHere();
    else {
      localStorage.setItem(IS_ON, "yes");
      aloudTabs.postMessage({ type: "changed" });
      listen();
      // So that one hears that it works, and how loud it is.
      trySaying("Reading aloud is on.");
    }
    show(false);
  });
  const show = (isElsewhere) => {
    says.textContent = isOn() ? "This device says them." : isElsewhere ? ELSEWHERE : "They are off.";
    button.textContent = isOn() ? "Switch off" : isElsewhere ? "Speak here" : "Switch on for this device";
  };
  show(isElsewhere);
  added(part, "p", "It says so when:");
  const inputs = new Map();
  for (const [state, [title, about]] of SAID_STATES) {
    const input = addChoice(part, "checkbox", title, about);
    input.checked = chosenStates.includes(state);
    inputs.set(state, input);
    input.addEventListener("change", () => {
      chosenStates = [...inputs].filter(([, one]) => one.checked).map(([name]) => name);
      wasChosen();
    });
  }
  const wasChosen = savesItself(part, "states", {
    chosen: () => ({ states: chosenStates }),
    show: () => inputs.forEach((one, name) => (one.checked = chosenStates.includes(name))),
  });
}

// Said beside a choice that cannot be had here.
function whyMissing({ voice, service }, known) {
  if (service) return "The voice that you have chosen is not there now.";
  const reads = known.length > 0 ? ` “${pickVoice(known, voice).name}” reads instead.` : "";
  return `“${voice.name}” is not on this device.${reads}`;
}

async function addVoices(place, mine, { services, own, characters }) {
  const known = await voicesOfDevice();
  const all = own ? [own, ...services] : services;
  const lists = await Promise.all(
    all.map(({ service }) => ask(`/api/voice/services/${service}/voices`).catch((error) => ({ voices: [], error }))),
  );
  if (listing !== mine || lists.includes(null)) return;
  const part = addPart(place, "Voice", [ABOUT_OWN_VOICES, own && ABOUT_THIS_SERVER, services.length > 0 && ABOUT_SERVICES, REMEMBERED].filter(Boolean));
  if (known.length === 0 && !own) added(part, "p", NO_VOICES, "none");
  if (known.length === 0 && lists.every(({ voices }) => voices.length === 0)) return;
  const select = addField(part, "Voice", "select");
  const actions = added(part, "div", "", "actions");
  addedButton(actions, "Try it", "", () => trySaying(TRIED));
  const said = added(part, "div", "", "fields");

  const names = new Intl.DisplayNames(["en"], { type: "language" });
  const languageIn = (tag) => {
    try {
      return names.of(tag.replaceAll("_", "-"));
    } catch {
      // Not every browser says it as others do.
      return tag;
    }
  };
  // What each option stands for: its place here is its value.
  const options = [];
  const offer = (parent, text, voice, service) => (added(parent, "option", text).value = options.push({ voice, service }) - 1);
  const addSorted = (parent, all) => {
    const sorted = all.sort(([one], [other]) => one.localeCompare(other, "en"));
    for (const [text, voice, service] of sorted) offer(parent, text, voice, service);
  };
  const ofDevice = known.map(({ name, lang }) => [`${languageIn(lang)}: ${name}`, { name, language: lang }, null]);
  const group = (label) => (all.length > 0 ? Object.assign(added(select, "optgroup", ""), { label }) : select);
  const addOfDevice = () => {
    const first = group("This device");
    offer(first, "The browser's own choice", null, null);
    addSorted(first, ofDevice);
  };
  if (!own) addOfDevice();
  for (const [index, { service, name, kind }] of all.entries()) {
    const { voices, has_more, error } = lists[index];
    const isOwn = service === own?.service;
    if (error) added(part, "p", isOwn ? `${whyNoSound(error, name)} Its voices cannot be shown.` : `The voices of “${name}” cannot be shown. ${whyNoSound(error, name)}`, "none");
    if (has_more) added(part, "p", `“${name}” has more voices than these ${voices.length}.`, "about");
    if (voices.length === 0) {
      if (isOwn) addOfDevice();
      continue;
    }
    const ofService = voices.map((one) => [one.language ? `${languageIn(one.language)}: ${one.name}` : one.name, undefined, { service, voice: one.id }]);
    addSorted(group(isOwn ? "This server" : `${name} (${KINDS_OF_VOICES.get(kind) ?? kind})`), ofService);
    if (isOwn) addOfDevice();
  }
  for (const telling of services) added(part, "p", `“${telling.name}”: ${whereItGoes(telling)}`, "about");
  if (services.length > 0) {
    const { used, limit } = characters;
    const most = limit > 0 ? ` of ${inNumbers(limit)}` : "";
    added(part, "p", `This month voice services have read ${inNumbers(used)}${most} characters for you.`, "about");
  }

  const isChosen = ({ voice, service }) => {
    const speaks = voiceOfService();
    if (speaks || service) return service?.service === speaks?.service && service?.voice === speaks?.voice;
    return voice?.name === chosenVoice?.name && voice?.language === chosenVoice?.language;
  };
  // What was chosen and cannot be had here has an entry too. Otherwise another one would look
  // chosen, and could not be chosen, since a list says nothing if it stays as it is.
  const addMissing = () => {
    const text = chosenService ? "Your choice, not there now" : `${chosenVoice.name}, not on this device`;
    const entry = Object.assign(document.createElement("option"), { textContent: text });
    entry.value = options.push({ voice: chosenService ? undefined : chosenVoice, service: chosenService, isMissing: true }) - 1;
    select.prepend(entry);
  };
  const show = () => {
    if (!options.some(isChosen) && (chosenService || chosenVoice)) addMissing();
    // Without a choice any voice of this server will do.
    select.value = Math.max(options.findIndex(isChosen), 0);
  };
  const about = () => {
    const now = options[select.value];
    const isInstead = known.length === 0 && own && !chosenService && (chosenVoice || isOnDevice);
    return [now.isMissing && whyMissing(now, known), isInstead && NO_VOICES_BUT_OWN].filter(Boolean).join(" ");
  };
  show();
  const wasChosen = savesItself(said, "voice", {
    chosen: () => ({ voice: chosenVoice, service: chosenService, on_device: isOnDevice }),
    show,
    about,
  });
  select.addEventListener("change", () => {
    const { voice, service } = options[select.value];
    // That of the device stays, for when the other one fails.
    if (voice !== undefined) [chosenVoice, isOnDevice] = [voice, voice === null];
    chosenService = service;
    wasChosen();
  });
}

// Everywhere on the page

// Before xterm.js, which takes every key.
window.addEventListener(
  "keydown",
  (event) => {
    const { key, code, ctrlKey, shiftKey, altKey, metaKey, repeat } = event;
    if (!ctrlKey || !shiftKey || altKey || metaKey || !(key === "," || code === "Comma")) return;
    if (!answerOf && !speaks) return;
    event.preventDefault();
    event.stopPropagation();
    if (!repeat) pressAloud();
  },
  true,
);
aloudButton.addEventListener("click", pressAloud);

// The first press on anything lets the page speak.
for (const kind of ["pointerup", "keyup"]) {
  const press = () => {
    if (!isOn() || !CAN_SPEAK) return;
    unlock();
    listen();
  };
  window.addEventListener(kind, press, { capture: true, passive: true });
}
document.addEventListener("visibilitychange", askWhoSpeaks);
window.addEventListener("focus", askWhoSpeaks);
window.addEventListener("signedout", hush);
window.addEventListener("pagehide", hush);
