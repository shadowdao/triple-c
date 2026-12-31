"use strict";

// Dictation in the box under a terminal of Claude: records what somebody says, and has the
// service write it down. The text goes into the box, and never further by itself.

// As the service takes it: see src/dictation.rs.
const RATE = 16_000;
const MOST_SECONDS = 120;
// From here on it is said that it will stop.
const NEAR_THE_END = 110;
const LEAST_SECONDS = 0.5;
// The loudest sample of a room without a voice, about.
const SILENCE = 0.003;
// So long the microphone may give nothing. A phone can take it away without a word.
const LONGEST_NOTHING = 2000;
// So long the page waits for what records, and for the browser to let it run.
const LONGEST_UNTIL_READY = 10 * 1000;
// The service itself gives up after two minutes.
const LONGEST_ANSWER = 150 * 1000;

const HERE = "Your recording is still here.";
const OTHERS = `Others are dictating. Try again in a moment. ${HERE}`;
const TOO_SLOW = `It took too long to write this down. Try again, or say less at once. ${HERE}`;
const NO_ANSWER = `Dictation does not answer. ${HERE}`;
const NOTHING = "Nothing was heard.";
const DONE = "Written down. Read it before you send it.";
const DOUBTFUL = "Some of it may be noise, and something may be missing.";
const TOO_LONG = "A recording has two minutes at most. What was said until then is in the box.";
const BROKE_OFF = "The microphone stopped by itself. What was said until then is in the box.";
const CANNOT = "This browser cannot record. Reload the page, or try another browser.";
const NOT_THERE = "What it takes to record did not arrive. Try again.";
const NEEDS_HTTPS = "Browsers give the microphone only to pages with https.";

// The dictation of the box that is shown, if this person may dictate.
let dictating = null;
// Ends what was begun for a box that is not there any more.
let boxes = 0;

function whyNoMicrophone({ name }) {
  if (["NotFoundError", "OverconstrainedError"].includes(name)) return "No microphone was found.";
  if (["NotAllowedError", "SecurityError"].includes(name)) {
    return "This browser does not let the page use the microphone. Allow it in the browser's settings for this address.";
  }
  return "The microphone cannot be used. Is another program using it?";
}

function whyNotWritten(error) {
  if (error.status === 503) return OTHERS;
  if (error.status === 0) return `The service cannot be reached. ${HERE}`;
  if (error.isUnknown) return NO_ANSWER;
  if (error.status === 404) return `Dictation is not set up any more. ${HERE}`;
  if (error.status === 408) return `The recording took too long to arrive. ${HERE}`;
  if (error.isOwn && [403, 409].includes(error.status)) {
    return `${error.message[0].toUpperCase()}${error.message.slice(1)}. ${HERE}`;
  }
  return `Not written down: ${error.message}. ${HERE}`;
}

// Fails if it takes too long.
function beforeLong(promise, time) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("too late")), time);
    promise.then(resolve, reject).finally(() => clearTimeout(timer));
  });
}

// The pieces as the service takes them: 16 kHz, one channel, 16 bits.
async function asSamples(pieces, length, rate) {
  const most = MOST_SECONDS * RATE;
  const offline = new OfflineAudioContext(1, Math.min(most, Math.round((length / rate) * RATE)), RATE);
  const sound = offline.createBuffer(1, length, rate);
  let at = 0;
  for (const piece of pieces) {
    sound.copyToChannel(piece, 0, at);
    at += piece.length;
  }
  const source = offline.createBufferSource();
  source.buffer = sound;
  source.connect(offline.destination);
  source.start();
  const made = (await offline.startRendering()).getChannelData(0);
  const bytes = new DataView(new ArrayBuffer(made.length * 2));
  made.forEach((sample, index) => bytes.setInt16(index * 2, Math.max(-1, Math.min(1, sample)) * 32767, true));
  return bytes.buffer;
}

// "As spoken", the browser's own languages, and then all others.
function addLanguages(select, { language, languages }) {
  const names = new Intl.DisplayNames(["en"], { type: "language" });
  const own = navigator.languages.map((tag) => tag.toLowerCase().split("-")[0]).filter((code) => languages.includes(code));
  const others = languages.map((code) => [code, names.of(code)]).sort(([, one], [, other]) => one.localeCompare(other, "en"));
  const all = new Map([["", "As spoken"], ...own.map((code) => [code, names.of(code)]), ...others]);
  for (const [code, name] of all) added(select, "option", name).value = code;
  select.value = language ?? "";
}

// `box` is what write.js gives of its own: a place in the text, the focus, where it says
// something, and the line with the keys.
async function startDictating(place, box) {
  const ofBox = (boxes += 1);
  place.hidden = true;
  const chosen = await ask("/api/me/voice").catch(() => null);
  if (ofBox !== boxes || !chosen?.dictation) return;

  const button = addedButton(place, "Dictate", "", () => press());
  button.ariaKeyShortcuts = "Control+Shift+.";
  const discard = addedButton(place, "Discard", "", () => giveUp());
  const time = added(place, "span", "", "time");
  const level = added(place, "meter", "");
  // Both change all the time. Whether it records is said.
  time.ariaHidden = level.ariaHidden = "true";
  const language = added(place, "select", "");
  language.ariaLabel = "Language of what you say";
  addLanguages(language, chosen);

  // "idle", "asking" for the microphone, "recording", "writing" down, or "kept", if that failed.
  let state = "idle";
  // Each press that begins a recording has a number of its own. Whatever arrives for one
  // that is over is let go at once.
  let attempt = 0;
  // What there is of a recording while it runs: nothing else holds a microphone.
  let running = null;
  // What was said, and is not in the box yet: the `samples`, `put` for its place, and what to say `then`.
  let kept = null;
  let request = null;
  let saving = Promise.resolve();
  let saved = chosen.language ?? "";

  const become = (next) => {
    state = next;
    button.textContent = { idle: "Dictate", writing: "Writing down…", kept: "Try again" }[state] ?? "Stop";
    button.ariaDisabled = String(state === "writing");
    discard.hidden = !["writing", "kept"].includes(state);
    time.hidden = level.hidden = state !== "recording";
    language.hidden = state !== "idle";
    box.fit();
  };

  // The one way out of each recording: after it no microphone is on, and nothing that
  // still arrives counts. Gives what was recorded.
  const stop = () => {
    attempt += 1;
    const was = running;
    running = null;
    if (!was) return null;
    clearInterval(was.timer);
    was.over.abort();
    was.endQuiet();
    if (was.node) was.node.port.onmessage = null;
    for (const track of was.stream?.getTracks() ?? []) track.stop();
    was.context.close().catch(() => {});
    return was;
  };

  const begin = async () => {
    if (!navigator.mediaDevices) return void box.say(NEEDS_HTTPS);
    const mine = (attempt += 1);
    const over = new AbortController();
    // Made while the press counts: later a phone would not let it run.
    const context = new AudioContext();
    const one = { context, over, endQuiet: keepQuiet(), stream: null, node: null, timer: 0, pieces: [], length: 0, loudest: 0, isNear: false };
    running = one;
    become("asking");
    // What was said of the last one is over.
    box.say("");
    if (await isInCall()) {
      if (mine !== attempt) return;
      stop();
      become("idle");
      box.say(IN_A_CALL);
      return;
    }
    if (mine !== attempt) return;
    // Before there is a microphone, which would be on while nothing records.
    try {
      await beforeLong(context.audioWorklet.addModule("/capture.js"), LONGEST_UNTIL_READY);
      if (mine !== attempt) return;
    } catch {
      if (mine !== attempt) return;
      stop();
      become("idle");
      box.say(NOT_THERE);
      return;
    }
    box.say("Allow the microphone, if the browser asks.");
    try {
      const audio = { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true };
      const stream = await navigator.mediaDevices.getUserMedia({ audio });
      if (mine !== attempt) return stream.getTracks().forEach((track) => track.stop());
      one.stream = stream;
      await beforeLong(context.resume(), LONGEST_UNTIL_READY);
      if (mine !== attempt) return;
    } catch (error) {
      if (mine !== attempt) return;
      const hadMicrophone = one.stream !== null;
      stop();
      become("idle");
      box.say(hadMicrophone ? CANNOT : whyNoMicrophone(error));
      return;
    }
    const [track] = one.stream.getAudioTracks();
    for (const kind of ["ended", "mute"]) track.addEventListener(kind, () => finish(BROKE_OFF), { signal: over.signal });
    one.node = new AudioWorkletNode(context, "capture", { channelCount: 1, channelCountMode: "explicit" });
    let last = performance.now();
    one.node.port.onmessage = ({ data }) => {
      last = performance.now();
      hear(one, data);
    };
    context.createMediaStreamSource(one.stream).connect(one.node);
    // It is silent, but what leads nowhere may not run.
    one.node.connect(context.destination);
    one.timer = setInterval(() => performance.now() - last > LONGEST_NOTHING && finish(BROKE_OFF), 250);
    showTime(0);
    level.value = 0;
    become("recording");
    box.say("Recording.");
  };

  const showTime = (seconds) => {
    const text = `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
    if (time.textContent !== text) time.textContent = text;
  };
  const hear = (one, piece) => {
    const { sampleRate } = one.context;
    one.pieces.push(piece);
    one.length += piece.length;
    let peak = 0;
    for (const sample of piece) peak = Math.max(peak, Math.abs(sample));
    one.loudest = Math.max(one.loudest, peak);
    // As loud as it sounds, and going down slowly.
    level.value = Math.max(Math.sqrt(peak), level.value * 0.9);
    const seconds = one.length / sampleRate;
    showTime(seconds);
    if (seconds >= NEAR_THE_END && !one.isNear) {
      one.isNear = true;
      box.say(`Recording. It stops in ${MOST_SECONDS - NEAR_THE_END} seconds.`);
    }
    if (one.length >= MOST_SECONDS * sampleRate) finish(TOO_LONG);
  };

  // Ends the recording, and has it written down.
  const finish = async (then = DONE) => {
    if (state === "asking") return throwAway();
    if (state !== "recording") return;
    const { pieces, length, loudest, context } = stop();
    if (length / context.sampleRate < LEAST_SECONDS || loudest < SILENCE) {
      become("idle");
      box.say(NOTHING);
      return;
    }
    const mine = { samples: null, put: box.holdPlace(), then };
    kept = mine;
    become("writing");
    box.say("Writing down…");
    try {
      mine.samples = await asSamples(pieces, length, context.sampleRate);
    } catch {
      if (kept !== mine) return;
      giveUp();
      box.say(CANNOT);
      return;
    }
    if (kept === mine) await send(mine);
  };

  const send = async (mine) => {
    become("writing");
    box.say("Writing down…");
    const over = (request = new AbortController());
    // Nothing, if somebody has to sign in.
    let words = null;
    try {
      // The service asks which language it is.
      await saving;
      if (kept !== mine) return;
      const answer = await ask("/api/voice/transcriptions", {
        method: "POST",
        headers: { "content-type": "application/octet-stream" },
        body: mine.samples,
        signal: AbortSignal.any([over.signal, AbortSignal.timeout(LONGEST_ANSWER)]),
      });
      if (kept !== mine) return;
      if (typeof answer?.text === "string") {
        kept = null;
        become("idle");
        mine.put(answer.text);
        // Whatever it is, all of it is in the box: only who has spoken can tell.
        const then = answer.doubtful ? `${mine.then} ${DOUBTFUL}` : mine.then;
        box.say(answer.text ? then : NOTHING);
        return;
      }
      if (answer !== null) words = answer.trouble === "slow" ? TOO_SLOW : NO_ANSWER;
    } catch (error) {
      if (kept !== mine) return;
      words = whyNotWritten(error);
    }
    become("kept");
    if (words) box.say(words);
    else askToSignIn(box.say(""));
  };

  const press = () => {
    if (state === "idle") begin();
    else if (state === "kept") send(kept);
    else finish();
  };

  // Whether there was a recording to throw away.
  const throwAway = () => {
    if (state !== "asking" && state !== "recording") return false;
    const said = state === "recording" ? "The recording was thrown away." : "";
    stop();
    become("idle");
    box.say(said);
    return true;
  };
  const forget = () => {
    kept?.put("");
    kept = null;
    request?.abort();
  };
  const giveUp = () => {
    forget();
    become("idle");
    box.say("");
    box.focus();
  };

  language.addEventListener("change", () => {
    const wanted = language.value;
    saving = saving.then(async () => {
      try {
        const answer = await change("PUT", "/api/me/voice", { language: wanted || null });
        if (answer) return void (saved = wanted);
        askToSignIn(box.say(""));
      } catch (error) {
        box.say(`The language was not saved: ${error.message}.`);
      }
      language.value = saved;
    });
  });

  dictating = {
    press,
    finish,
    // Esc leads out of the box otherwise.
    escape: () => {
      const wasThere = throwAway();
      if (wasThere) box.focus();
      return wasThere;
    },
    hasRecording: () => state !== "idle",
    end: () => {
      stop();
      forget();
      if (state !== "idle") become("idle");
    },
  };
  box.addKey("Ctrl+Shift+.: dictate, and stop.");
  become("idle");
  place.hidden = false;
  box.fit();
}

function stopDictating() {
  boxes += 1;
  dictating?.end();
  dictating = null;
}

// Ctrl+Shift+. from the terminal and in the box. Not Ctrl+., which is for emoji in text fields:
// on Linux, Firefox asks GTK about it before the page, and some versions of IBus take it.
const isDictationKey = ({ key, code, ctrlKey, shiftKey, altKey, metaKey }) =>
  ctrlKey && shiftKey && !altKey && !metaKey && (key === "." || code === "Period");

// From the terminal. Says whether there is something to dictate into.
function dictateFromTerminal() {
  if (!dictating) return false;
  writing.show(true);
  writing.focus();
  dictating.press();
  return true;
}

// Before the field, for which Esc is the way back to the terminal.
element("writing").addEventListener(
  "keydown",
  (event) => {
    if (!dictating || event.isComposing || event.keyCode === 229) return;
    if (isDictationKey(event)) {
      event.preventDefault();
      if (!event.repeat) dictating.press();
    }
    if (event.key === "Escape" && dictating.escape()) {
      event.preventDefault();
      event.stopPropagation();
    }
  },
  true,
);
// The page goes away, or somebody has signed out in another tab.
for (const kind of ["pagehide", "signedout"]) window.addEventListener(kind, () => dictating?.end());
