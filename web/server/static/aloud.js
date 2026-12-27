"use strict";

// Reading aloud: the last answer of a terminal when somebody asks for it, and by itself
// which terminal is done or needs somebody. What is said comes from the service, and never
// from anything that is on this page.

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
// Some browsers know their voices only after a moment.
const LONGEST_FOR_VOICES = 2000;
// The states that can be announced.
const SAID_STATES = new Map([
  ["done", ["A terminal is done", "Claude has finished what it was asked for."]],
  ["needs_you", ["A terminal needs you", "Claude asks for a permission or an answer."]],
  ["failed", ["A terminal has failed", "Claude had to give up, or a limit was reached."]],
]);

const SWITCHED_OFF = "Reading aloud was switched off by an admin.";
const NO_VOICES = "This browser has no voices of its own.";
const ELSEWHERE = "Reads aloud on another device now.";
const PRESS_FIRST = "Click or press a key, so that this page may speak.";
const NOT_WHILE_RECORDING = "Nothing is read aloud while you dictate.";
const WHY_NOTHING = new Map([
  ["none", "There is no answer to read yet. A terminal that was opened before the last update has none."],
  ["off", "Claude's answers are not passed on: the setting “Messages in the overview” is off."],
  ["code", "The answer has only code."],
]);

const CAN_SPEAK = "speechSynthesis" in window && "SpeechSynthesisUtterance" in window;
const aloudTabs = new BroadcastChannel("aloud");

// What the person has chosen, once it is known.
let chosenVoice = null;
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
// The terminal whose answers can be read here: its path, and what is being shown.
let answerOf = null;
// Whether this tab says announcements, and how it gives that up.
let giveUpSpeaking = null;
let isWaitingToSpeak = false;
// The last change of each terminal when this tab began to listen, and since.
let knownChanges = null;
// What is to be said, by terminal.
const pending = new Map();

const isOn = () => localStorage.getItem(IS_ON) !== null;
const speaksHere = () => giveUpSpeaking !== null;
// Browsers let a page make a sound only after somebody has done something on it.
const maySpeak = () => navigator.userActivation?.hasBeenActive ?? true;

function ownDevice() {
  const id = localStorage.getItem(DEVICE) ?? crypto.randomUUID();
  localStorage.setItem(DEVICE, id);
  return id;
}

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

// Only those that the device has itself: others send the text to the browser's maker.
const ownVoices = () => (CAN_SPEAK ? speechSynthesis.getVoices().filter(({ localService }) => localService) : []);

async function voicesOfDevice() {
  if (!CAN_SPEAK || ownVoices().length > 0) return ownVoices();
  await new Promise((resolve) => {
    speechSynthesis.addEventListener("voiceschanged", resolve, { once: true });
    setTimeout(resolve, LONGEST_FOR_VOICES);
  });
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
  if (isUnlocked || !CAN_SPEAK || speaks) return;
  isUnlocked = true;
  speechSynthesis.speak(new SpeechSynthesisUtterance(""));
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
  become(null);
}

// All tabs, before something else is to be heard, or somebody speaks.
function hushAll() {
  hush();
  aloudTabs.postMessage({ type: "hush" });
}

function become(what, words = "") {
  speaks = what;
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
        speechSynthesis.cancel();
        end("broken");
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

// Whether a microphone is on in any tab.
async function isRecording() {
  const { held } = (await navigator.locks?.query()) ?? { held: [] };
  return held.some(({ name }) => name === RECORDING);
}

// While somebody dictates nothing is said, or the microphone would hear it. Returns what
// ends that.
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
    if (mine !== turn) return "stopped";
    return voice ? say(voice) : "voiceless";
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

// The last answer

// Reads it from the beginning. Whatever is being said stops first.
async function readAnswer() {
  const from = answerOf;
  if (!from) return;
  hushAll();
  const mine = turn;
  if (!CAN_SPEAK) return tellAloud(NO_VOICES);
  become("answer");
  tellAloud("Reading.", false);
  const over = (aloudRequest = new AbortController());
  try {
    if (await isRecording()) return void (mine === turn && tellAloud(NOT_WHILE_RECORDING));
    const signal = AbortSignal.any([over.signal, AbortSignal.timeout(LONGEST_LOOK)]);
    const answer = await ask(`${from.path}/reading`, { method: "POST", signal });
    if (mine !== turn) return;
    // Then the page says that one has to sign in.
    if (answer === null) return;
    if (answer.texts.length === 0) return void tellAloud(WHY_NOTHING.get(answer.why) ?? WHY_NOTHING.get("none"));
    const count = answer.texts.length;
    const begins = (index) => become("answer", count > 1 ? `${index + 1} of ${count}` : "");
    const how = await speakNow(mine, (voice) => sayAll(answer.texts, voice, mine, begins), true);
    if (mine !== turn) return;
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
  if (shown !== mine || !found?.reading) return;
  answerOf = mine;
  showAnswerButton("");
}

function stopOfferingAnswers() {
  answerOf = null;
  if (speaks === "answer") hush();
  else showAnswerButton("");
}

// What was chosen

// Asks for it. `null` if it cannot be had.
async function knowChoices() {
  const found = await ask(`${VOICE_OF_ME}?device=${ownDevice()}`).catch(() => null);
  if (found) takeChoices(found);
  return found;
}

function takeChoices(found) {
  chosenVoice = found.speak.voice;
  chosenStates = found.speak.states;
  // Another person may have signed in here, or another device was chosen.
  if (isOn() && (found.speaks !== "here" || !found.reading)) turnOffHere();
}

// Announcements: which tab says them

function turnOffHere() {
  localStorage.removeItem(IS_ON);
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
  if (!navigator.locks) return begin(() => {});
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
      if (answer.texts.length > 0) become("news");
      return sayAll(answer.texts, voice, mine);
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

function askForNews(of) {
  const over = (aloudRequest = new AbortController());
  const signal = AbortSignal.any([over.signal, AbortSignal.timeout(LONGEST_LOOK)]);
  const body = JSON.stringify({ device: ownDevice(), of });
  return ask("/api/voice/announcements", { method: "POST", headers: { "content-type": "application/json" }, body, signal });
}

// The part of the page

const ABOUT_ANNOUNCING = [
  "This browser says which of your Claude terminals is done, needs you or has failed: its name and that of its system, and never what Claude said.",
  "One device at a time does that, and only while Triple-C is open there. A device that sleeps says nothing: for that there are notifications, in the settings.",
];
const ABOUT_ANSWERS = [
  "At a terminal of Claude, “Read the last answer” reads what Claude said last. Ctrl+Shift+, does the same, and stops it.",
  "Code and tables are left out, and so is what may be a secret. A password that is an ordinary word cannot always be found.",
];
const ABOUT_VOICES = "They are the voices of this device. Nothing that is read leaves your installation. The choice is remembered for you, on all your devices.";

async function showAloud() {
  const mine = begin("Reading aloud");
  say("Loading.", "busy");
  try {
    const found = await ask(`${VOICE_OF_ME}?device=${ownDevice()}`);
    if (listing !== mine || !found) return;
    takeChoices(found);
    const place = element("systems");
    if (!found.reading) added(place, "p", SWITCHED_OFF, "none");
    else {
      addAnnouncing(place, found.speaks === "elsewhere");
      await addVoices(place, mine);
      addPart(place, "Answers", ABOUT_ANSWERS);
    }
    if (listing === mine) say("");
  } catch (error) {
    if (listing === mine) say(`This cannot be shown: ${error.message}.`, "stop");
  }
}

// Says this at once, instead of whatever is being said.
async function trySaying(text) {
  hushAll();
  const mine = turn;
  become("answer");
  const how = await speakNow(mine, (voice) => sayAll([text], voice, mine), true);
  if (mine !== turn) return;
  sayHowItEnded(how);
  become(null);
}

// Saves what is chosen now, one time after the other. Returns the service's answer.
let savingSpeak = Promise.resolve();
function saveSpeak() {
  const run = async () => {
    const answer = await change("PUT", VOICE_OF_ME, { speak: { voice: chosenVoice, states: chosenStates } });
    if (answer) aloudTabs.postMessage({ type: "changed" });
    return answer;
  };
  savingSpeak = savingSpeak.catch(() => {}).then(run);
  return savingSpeak;
}

// Shows how saving ends, and does `undo` if it was in vain.
async function showSaving(done, problem, undo) {
  [done.textContent, problem.textContent] = ["", ""];
  try {
    if (await saveSpeak()) return void (done.textContent = "Saved.");
    askToSignIn(problem);
  } catch (error) {
    problem.textContent = `This was not saved: ${error.message}.`;
  }
  undo();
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
      const before = chosenStates;
      chosenStates = [...inputs].filter(([, one]) => one.checked).map(([name]) => name);
      showSaving(done, problem, () => {
        chosenStates = before;
        for (const [name, one] of inputs) one.checked = before.includes(name);
      });
    });
  }
  const done = added(part, "p", "", "done");
  done.role = "status";
}

async function addVoices(place, mine) {
  const voices = await voicesOfDevice();
  if (listing !== mine) return;
  const part = addPart(place, "Voice", ABOUT_VOICES);
  if (voices.length === 0) return void added(part, "p", NO_VOICES, "none");
  const select = addField(part, "Voice", "select");
  const actions = added(part, "div", "", "actions");
  addedButton(actions, "Try it", "", () => trySaying("This is how it sounds when something is read aloud."));
  const done = added(part, "p", "", "done");
  done.role = "status";
  const problem = addProblem(part);

  added(select, "option", "The browser's own choice").value = "";
  const names = new Intl.DisplayNames(["en"], { type: "language" });
  const languageIn = (tag) => {
    try {
      return names.of(tag.replaceAll("_", "-"));
    } catch {
      // Not every browser says it as others do.
      return tag;
    }
  };
  const words = new Map(voices.map((voice, index) => [index, `${languageIn(voice.lang)}: ${voice.name}`]));
  const sorted = [...words].sort(([, one], [, other]) => one.localeCompare(other, "en"));
  for (const [index, text] of sorted) added(select, "option", text).value = index;
  const show = () => {
    const at = voices.findIndex(({ name, lang }) => name === chosenVoice?.name && lang === chosenVoice?.language);
    select.value = at < 0 ? "" : at;
    if (chosenVoice && at < 0) {
      done.textContent = `“${chosenVoice.name}” is not on this device. “${pickVoice(voices, chosenVoice).name}” reads instead.`;
    }
  };
  show();
  select.addEventListener("change", () => {
    const before = chosenVoice;
    const voice = voices[select.value];
    chosenVoice = voice ? { name: voice.name, language: voice.lang } : null;
    showSaving(done, problem, () => {
      chosenVoice = before;
      show();
    });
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
