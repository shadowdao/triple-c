"use strict";

// Voice calls with Claude in a terminal. The page carries the sound: from its microphone to the
// system, where Claude Code finds it as a microphone, and back. See src/routes/calls.rs, which
// also has the texts and the codes that are used here.
//
// The bar of a call is above every part of the page, since the call goes on while something else
// is shown. It alone says whether the microphone is open.

// Held while a call is on, or begins, by whichever tab: nobody dictates then.
const CALL_LOCK = "triple-c-call";
const CALL_RATE = 48_000;
// Ample for a voice, and half of the data: a phone may pay for it, and its line may be a poor one.
const PHONE_RATE = 24_000;
// In ms. What would wait longer than that is not sent: it would come late, and all after it.
const MOST_UNSENT = 200;
// How long Claude has to pick up, once it is asked: somebody may have to press Enter for that.
const LONGEST_RINGING = 60 * 1000;
// Claude opens what it needs again and again. After so long without it, it has ended the call.
const LONGEST_GONE = 5 * 1000;
// How long the page waits to hear whether Claude is in a call already.
const LONGEST_COUNT = 3 * 1000;
// A connection that says nothing for so long is lost: there is an answer to an echo each time.
const ECHO_EVERY = 2 * 1000;
const LONGEST_NO_WORD = 8 * 1000;
// So long the system keeps the call for a page that comes back. After that the microphone never goes
// on by itself: somebody can have closed the computer and opened it somewhere else.
const LONGEST_LOST = 30 * 1000;
const FIRST_RETRY = 500;
// A connection that lasted this long begins again with the first wait.
const CALL_SETTLED = 10 * 1000;
// Each of these tries counts among the changes that somebody can make in a minute.
const SLOW_RETRY = 15 * 1000;
const MOST_SLOW = 2;
// So many seconds the microphone may give nothing.
const MOST_NOTHING = 4;
// As loud as a voice, and not as what is always there.
const VOICE = 0.1;
const INSTALLS_LOOK = 2 * 1000;
const LONGEST_LOCKS = 2 * 1000;
const SEEN_FOR = 8 * 1000;

const TO_CALL = "Press Call";
const WAS_AWAY = "The call has ended: there was no connection for more than half a minute, as when the computer sleeps. The microphone is off.";
const NO_CALLS = "Voice calls are not allowed. An admin can allow them.";
// For these somebody has to do something, or it is over. It does not go on by itself.
const CALL_IS_OVER = new Map([
  [1000, "The call is over."],
  [1011, `Something went wrong in the service. ${TO_CALL} to try again. If that does not help, tell an admin.`],
  [4401, "You are not signed in any more, so the call is over. Sign in, then call again."],
  [4403, `The call is over. ${NO_CALLS}`],
  [4404, "The terminal has ended, and the call with it. Open another one to call again."],
  [4408, `A call can last three hours, and this one has. ${TO_CALL} to go on in a new one.`],
  [4409, `You have called from another tab or device since. ${TO_CALL} to call here.`],
  [4430, `Not called: you have changed too much in the last minute. Wait a minute, then press Call.`],
]);
// The system may be back in a moment.
const CALL_WAITS = new Map([
  [1001, "The service is restarting."],
  [4423, "Updates are installed in this system, and nobody gets in before that is done."],
  [4425, "The workspace of the system is still starting."],
  [4503, "The system is not connected."],
]);
const CALL_WAITS_LONG = new Map([
  [4429, "Another call of yours has not ended yet."],
  [4513, "The service has no room for another call now."],
]);
const NO_SOUND = new Map([
  ["missing", `The sound programs are not on the system any more. ${TO_CALL} to install them.`],
  ["folder", `A folder that calls need is missing on the system. ${TO_CALL} to make it again.`],
  ["busy", "An earlier call on this system does not make way. Wait half a minute, then press Call."],
  ["sound", `The sound programs on the system have stopped. ${TO_CALL} to try again. If that does not help, restart the system.`],
]);
const NOT_INSTALLED = {
  space: () => "The disk of the system has too little room: about 500 MB have to be free. Make room, then try again.",
  reach: () => "The system cannot fetch the packages. Look at its way to the internet, then try again.",
  lock: () => "Another program on the system installs something, and does not end. Wait until it is done, then try again.",
  remove: (packages) =>
    `Something that you have installed would have to go${packages.length > 0 ? `: ${packages.join(", ")}` : ""}. So nothing was changed. If you do not need it, remove it, then try again.`,
  failed: () => "Installing the sound has failed, and it is not known why. Try again. If that does not help, restart the system.",
};
// Where the sound of a system goes, if not to the call. The system says which files there are, and
// not that it was one of them: so what else it can be is named as well.
const inOneOf = (files) => [files.slice(0, -1).join(", "), files.at(-1)].filter(Boolean).join(" or ");
function whyUnheard({ goes, own }) {
  if (own.length > 0) return `${inOneOf([...own, goes === "pulse" ? "another sound server" : "a file in /etc/alsa/conf.d"])} seems to send this system's sound somewhere else.`;
  if (goes === "pulse") return "another sound server seems to take this system's sound.";
  // The other two are no names of ALSA.
  return `this system's sound goes somewhere else${goes && !["nothing", "something"].includes(goes) ? ` (${goes})` : ""}.`;
}
// The same beside an open microphone, where a phone has little room.
function inShort({ goes, own }) {
  if (own.length > 0) return `probably because of ${inOneOf(own)}`;
  return goes === "pulse" ? "probably because of another sound server" : "probably because this system's sound goes somewhere else";
}
const USED_BY_OTHERS = "Other programs use that too, and somebody may want it so.";
// A Claude Code that runs may have read the setting before.
const CALL_ANEW = "open a new terminal of Claude Code, and press Call there.";
// ALSA reads no file by the new name. One that has it already is kept as well, and so is a folder,
// which would take the file in without -T.
const movesAside = (file) => `${file.startsWith("~") ? "" : "sudo "}mv -T --backup=numbered ${file} ${file}.off`;
// What became of the command for Claude's prompt. The service presses Enter only if it is sure that
// nothing else can come of it. For all but the first, somebody has to do something in the terminal.
const TYPE_IT = "then type /voice call there and press Enter.";
// Claude Code can have begun the call all the same, and hear nobody in it.
const END_IT_THERE = "If Claude is in a call in the terminal, end it there.";
const WAITS_FOR_CLAUDE = "Waiting for Claude.";
const PICKS_UP = "Claude picks up in a moment.";
const PRESS_ENTER = "Press Enter in the terminal";
const LOOK_THERE = `Look at Claude's prompt in the terminal. If only /voice call stands there, press Enter. If not, clear it, ${TYPE_IT}`;
const ASKED_CLAUDE = {
  sent: PICKS_UP,
  put: `${PRESS_ENTER}: Claude picks up then.`,
  left: LOOK_THERE,
  busy: "Claude is working. /voice call stands in its prompt: press Enter in the terminal once it is done.",
  draft: `Something is already typed in Claude's prompt. Send or clear it, ${TYPE_IT}`,
  asks: `Claude asks something, or shows a menu. Answer it in the terminal, ${TYPE_IT}`,
};
// For these the command is typed, or may be, and Enter was not pressed.
const TYPED_ONLY = ["put", "busy", "left", null];
const STILL_TYPED = "Unless you have pressed Enter in the terminal or cleared it, /voice call still stands in Claude's prompt.";
const OWN_COMMAND = "Not called: this project or you may have a command or skill named voice, and Claude would take that for the call. Rename it, then press Call.";
const CANNOT_CALL = "Claude says that it cannot call here: see the terminal. It needs a login with a Claude account that has a plan, not an API key, and a Claude Code that has voice calls.";
const NOT_ASKED = "The page could not type for you. In the terminal, type /voice call and press Enter.";
const MICROPHONE = { off: "Microphone off", on: "Microphone on", muted: "Microphone muted" };
const NOT_IN_CALL = "Claude is not in the call yet";
const IN_A_CALL = "You are in a call. End it, then dictate.";
// On a phone. Its browser may stop a page that is not in front at any time, or let it listen on
// where nobody sees the bar. So it is the same each time: then the microphone goes off.
const NOT_IN_FRONT = "This page was not in front any more.";
const PHONE_TOOK_IT = "The phone gives this page no sound any more, as when somebody phones.";
const PHONE_LOST_IT = "The microphone that you had is gone, as when earphones are taken off.";
// In ms: for so long the system keeps Claude's side of a call that nobody has ended.
const CALL_KEPT = 30_000;
const WAITS_FOR_YOU = "Claude stays in the call for half a minute. After that, Go on calls again.";
const MAY_GET_DARK = "This phone may switch its screen off, and the microphone with it. Touch the page now and then.";
const NO_ECHO_CANCELLING = "This phone does not keep Claude's voice out of the microphone. Use earphones.";

const callBar = element("in-call");
const callButton = element("call");
const callSays = element("call-says");
const callMute = element("call-mute");
const callActions = element("call-actions");
const [callMeter, claudeMeter] = callBar.querySelectorAll("meter");

// The terminal that is shown, if one can call there.
let callOf = null;
// The call there is, or what is done before one: what begins later takes its place.
let calling = null;
let hidesCall = 0;
// When the button above the terminal came or moved, and when the microphone was muted: a press just
// after that was meant for what was there before.
let callMovedAt = -Infinity;
let mutedAt = -Infinity;

const isCalling = () => calling !== null;
// Not every device with a finger: a computer goes on with a page that is not in front. A phone that
// asks for pages as for a computer says that it is one, and an iPad does so always.
function isOnPhone() {
  const { userAgent, maxTouchPoints } = navigator;
  if (/Android|iPhone|iPad|iPod/.test(userAgent)) return true;
  if (/Macintosh/.test(userAgent)) return maxTouchPoints > 1;
  return hasFinger.matches && !/Windows|CrOS/.test(userAgent);
}
// What other tabs hold, by name. A browser that does not say that must not keep anybody waiting.
async function heldByTabs() {
  try {
    const { held } = await beforeLong(navigator.locks.query(), LONGEST_LOCKS);
    return held.map(({ name }) => name);
  } catch {
    return [];
  }
}
async function isInCall() {
  // Not while the sound is only installed: that takes a while, and no microphone.
  return Boolean(calling?.context) || (await heldByTabs()).includes(CALL_LOCK);
}

// Milliseconds that go on while the computer sleeps, as those of `performance` may not, and that
// never go back, as those of `Date` do when the clock is set.
const callClock = (() => {
  let [time, date, steady] = [0, Date.now(), performance.now()];
  return () => {
    const [newDate, newSteady] = [Date.now(), performance.now()];
    // The date is rounded, so there is always a little between them, which would add up.
    const [byDate, bySteady] = [newDate - date, newSteady - steady];
    time += byDate - bySteady > 1000 ? byDate : bySteady;
    [date, steady] = [newDate, newSteady];
    return time;
  };
})();

// The bar

// Whether Claude is in the call, as far as it is known. Who comes back in time to one that was
// paused finds Claude there, unless the service says something else.
const isClaudeThere = (one) => one.wasIn || (!one.isAsked && callClock() < one.thereUntil);

// An open microphone alone looks like a call that works.
const showClaude = () => setText(element("call-claude"), calling?.stream && !isClaudeThere(calling) ? NOT_IN_CALL : "");

function showMicrophone(state) {
  if (state === "muted") mutedAt = performance.now();
  callBar.dataset.microphone = state;
  setText(element("call-microphone"), MICROPHONE[state]);
  showClaude();
  // It would be nowhere once the button is gone.
  if (state === "off" && document.activeElement === callMute) callBar.focus();
  callMute.hidden = state === "off";
  callMute.textContent = state === "muted" ? "Unmute" : "Mute";
  element("call-levels").hidden = state === "off";
  setTitleSign(state === "off" ? "" : state === "on" ? "● " : "○ ");
}

// `words` are texts and nodes. Each of `buttons` has its words, what it does, and its class.
function showCall(words, buttons) {
  clearTimeout(hidesCall);
  const hadFocus = callActions.contains(document.activeElement);
  const text = [words].flat();
  // Or it would be said again.
  const said = text.map((one) => one.textContent ?? one).join("");
  const leadsTo = text.find((one) => one.href)?.href;
  const isSame = callSays.textContent === said && callSays.querySelector("a")?.href === leadsTo;
  if (!isSame) callSays.replaceChildren(...text);
  showClaude();
  setText(element("call-copied"), "");
  callActions.replaceChildren();
  for (const [name, act, className = ""] of buttons) addedButton(callActions, name, className, act);
  callBar.hidden = false;
  callButton.hidden = !callOf || isCalling();
  callMovedAt = performance.now();
  if (hadFocus) callBar.focus();
}

function hideCall() {
  clearTimeout(hidesCall);
  const hadFocus = callBar.contains(document.activeElement);
  if (!callBar.hidden) callMovedAt = performance.now();
  callBar.hidden = true;
  callSays.replaceChildren();
  callButton.hidden = !callOf || isCalling();
  if (!hadFocus) return;
  // On a phone the keyboard would come with it.
  if (isOnPhone()) (callButton.hidden ? element("title") : callButton).focus();
  else if (shown) shown.term.focus();
  else element("title").focus();
}

// What is said of a call that is over, or cannot be. It stays until somebody has read it, unless
// it is what they wanted. Each of `buttons` leads to a call. It can come by itself to where Mute, End
// or Cancel was in that moment, and who wanted that must not open the microphone.
function sayCallIsOver(words, buttons = [], isBrief = false) {
  const isNew = callBar.hidden;
  const at = performance.now();
  const later = buttons.map(([name, act, className]) => [name, ({ currentTarget }) => isTooSoon(currentTarget, at) || act(), className]);
  showMicrophone("off");
  showCall(words, [...later, ["Close", hideCall]]);
  // As when a call begins: it answers a press.
  if (isNew) callBar.focus();
  if (isBrief) hidesCall = setTimeout(hideCall, SEEN_FOR);
}

const showOthers = (others) =>
  setText(
    element("call-others"),
    others > 0 ? `${others === 1 ? "Another program" : `${others} other programs`} on the system can hear you too.` : "",
  );

// What the browser says of the echo of Claude's voice. Chrome names "all" since version 141, where
// the phone itself takes out all that it plays. Without that it may only do so for calls of its own
// kind, which this is not.
function whoCancels({ stream }) {
  const [track] = stream.getAudioTracks();
  if (track.getSettings().echoCancellation === false) return "nobody";
  return [track.getCapabilities?.().echoCancellation].flat().includes("all") ? "the phone itself" : "the browser, or not at all";
}

function showNumbers(one) {
  const ways = [...one.ways].sort((a, b) => a - b);
  const way = ways.length > 0 ? `${Math.round(ways[ways.length >> 1])} ms` : "not known yet";
  const { held = 0, gaps = 0, cuts = 0, worked = 0 } = one.heard;
  setText(
    element("call-numbers"),
    `To the system and back: ${way}. Waiting to be played: ${Math.round(held)} ms. Claude's voice had ${gaps} gaps, ${cuts} cuts, and ${Math.round(worked)} ms were caught up. ${one.unsent} pieces of yours were not sent.${one.isOnPhone ? ` The echo is taken out by ${whoCancels(one)}.` : ""}`,
  );
}

// The button

// At a terminal of Claude that uses a login at claude.ai: calls need that.
function offerCall(mine) {
  if (mine.backend) return;
  callOf = mine;
  if (callButton.hidden) callMovedAt = performance.now();
  callButton.hidden = isCalling();
}

function stopOfferingCall() {
  callOf = null;
  callButton.hidden = true;
  // What is said there is of that terminal.
  if (!isCalling()) hideCall();
}

const TOLD_OF_CALLS = "call-told-enter";
const TOLD_ON_PHONE = "call-told-phone";
const OF_PHONES =
  " On a phone the call needs this page in front. If the phone is locked, or another app or tab is in front, the microphone goes off at once. Claude waits for half a minute, and you press Go on when you are back. The screen stays on during a call. An hour takes about 350 MB of data.";
async function tellOfCalls() {
  const isPhone = isOnPhone();
  const told = isPhone ? TOLD_ON_PHONE : TOLD_OF_CALLS;
  // By whom it was read: another person can sign in here.
  if (ifItCan(() => localStorage.getItem(told)) === pageOf) return true;
  const pressed = await askAloud(
    "Before your first call",
    "The page types /voice call into the terminal for you and presses Enter, but only if Claude waits there at an empty prompt. If not, it says what to do. What somebody else types or pastes there in that moment can be lost or cut. Your voice goes to this system, and Claude Code there sends it to Anthropic. While the microphone is on, every program on the system can listen, also other agents that work there. So do not call where a program runs that you do not trust. You need a Claude account with voice calls: they do not work with an API key. Headphones are best, or Claude may hear itself."
      + (isPhone ? OF_PHONES : ""),
    [
      ["", "Not now", ""],
      ["call", "Start the call", "primary"],
    ],
  );
  if (pressed) ifItCan(() => localStorage.setItem(told, pageOf));
  return Boolean(pressed);
}

const STILL_DICTATING = "You are dictating. Finish that or discard it, then press Call.";
async function pressCall() {
  const mine = callOf;
  if (!mine || isCalling()) return;
  if (!navigator.mediaDevices) return sayCallIsOver(NEEDS_HTTPS);
  if (dictating?.hasRecording()) return sayCallIsOver(STILL_DICTATING);
  if (!(await tellOfCalls())) return void callButton.focus();
  if (callOf !== mine || isCalling()) return;
  await beginCall(mine);
}

// A call from its beginning to its end

function newCall(mine, { name = element("title").textContent, isMuted = false, thereUntil = -Infinity } = {}) {
  clearTimeout(hidesCall);
  const over = new AbortController();
  const id = decodeURIComponent(mine.path.split("/").at(-1));
  const system = mine.system;
  calling = {
    of: mine,
    // By which the service knows a page that comes back from one where Call was pressed later.
    call: crypto.randomUUID(),
    pressedAt: callClock(),
    path: mine.path,
    system,
    name,
    id,
    over,
    endQuiet: () => {},
    endLock: () => {},
    // What a phone has otherwise. `awake` keeps its screen on, and `taken` are the seconds since
    // which it gives the page no sound.
    isOnPhone: isOnPhone(),
    awake: null,
    taken: 0,
    isInstalling: false,
    context: null,
    stream: null,
    mic: null,
    speaker: null,
    socket: null,
    // The next try, and what looks each second.
    timer: 0,
    ticks: 0,
    // How the connection goes.
    isReady: false,
    readyAt: 0,
    // When the service said something for the last time.
    cameAt: callClock(),
    echoAt: 0,
    lostAt: null,
    tries: 0,
    slowTries: 0,
    problem: null,
    // How many Claudes have the sound open, if that was said, and the terminals that they run in.
    // `isAsked` once the command was put into the prompt, and what is said then.
    claudes: null,
    heardBy: 0,
    terminals: [],
    // What others of these are called, or null for one that is not known.
    names: new Map(),
    shownWho: "",
    isAsked: false,
    isTypedOnly: false,
    asked: WAITS_FOR_CLAUDE,
    // What the system says of its sound, if that goes somewhere else.
    elsewhere: null,
    countUntil: Infinity,
    ringsUntil: Infinity,
    wasIn: false,
    // Until when Claude is still in the call that this one goes on with, by `callClock`.
    thereUntil,
    goneAt: null,
    // What the microphone gives, and for how many seconds it gave nothing.
    isMuted,
    loudest: 0,
    quiet: 0,
    isUsed: false,
    usedAt: -Infinity,
    // For the numbers.
    ways: [],
    heard: {},
    unsent: 0,
  };
  return calling;
}

// The one way out of each call: after it no microphone is open, and nothing that still
// arrives counts. With `isKept` Claude's side of it stays for half a minute, for somebody who comes back.
function freeCall(isKept = false) {
  const was = calling;
  calling = null;
  if (!was) return;
  was.over.abort();
  clearTimeout(was.timer);
  clearInterval(was.ticks);
  for (const node of [was.mic, was.speaker]) if (node) node.port.onmessage = null;
  for (const track of was.stream?.getTracks() ?? []) track.stop();
  was.context?.close().catch(() => {});
  const { socket } = was;
  was.socket = null;
  was.isReady = false;
  if (isOpen(socket) && !isKept) socket.send(JSON.stringify({ type: "end" }));
  socket?.close();
  was.awake?.release().catch(() => {});
  sayOfPhone("");
  was.endQuiet();
  was.endLock();
  showOthers(0);
  showMicrophone("off");
}

function stopCall(words, buttons, isBrief, isKept) {
  // Or the next call finds a prompt that is not empty, and nobody knows why.
  const isLeft = calling?.isTypedOnly && !calling.wasIn;
  freeCall(isKept);
  sayCallIsOver(isLeft ? `${words} ${STILL_TYPED}` : words, buttons, isBrief && !isLeft);
}

// Here the microphone goes off before anything else is done: the browser may stop the page right
// after. Nothing goes on by itself later, only with a press.
function pauseCall(one, why) {
  const { of: mine, name, isMuted } = one;
  const now = callClock();
  // Or it was left again before the service has said who is there. Once Claude was asked to call,
  // it was not.
  const isThere = isClaudeThere(one);
  const isNewWait = one.wasIn || one.thereUntil === Infinity;
  const thereUntil = !isThere ? -Infinity : isNewWait ? now + CALL_KEPT : one.thereUntil;
  const goOn = () => {
    if (isCalling()) return;
    if (dictating?.hasRecording()) return sayCallIsOver(STILL_DICTATING);
    // Where the sound goes in that system was accepted before.
    beginCall(mine, true, { name, isMuted, thereUntil });
  };
  stopCall(isThere ? `${why} ${WAITS_FOR_YOU}` : `${why} Claude was not in the call yet.`, [["Go on", goOn, "primary"]], false, isThere);
}

// Without a word: nobody is there to read it.
function endCall() {
  if (!isCalling()) return;
  freeCall();
  hideCall();
}

const rateOf = (one) => (one.isOnPhone ? PHONE_RATE : CALL_RATE);
function pressEnd() {
  const isLeftThere = calling?.elsewhere && calling.isAsked && !calling.wasIn;
  stopCall(isLeftThere ? `The call is over. ${END_IT_THERE}` : "The call is over.", [], !isLeftThere);
}
const END = ["End", pressEnd, "danger"];
const CANCEL = ["Cancel", () => (freeCall(), hideCall())];
// Only where that terminal is shown.
const againAt = (mine) => (callOf === mine ? [["Try again", pressCall]] : []);

async function beginCall(mine, isWhatever = false, before = {}) {
  const one = newCall(mine, before);
  // While this is a press: later a browser may not let it sound.
  try {
    one.context = new AudioContext({ sampleRate: rateOf(one), latencyHint: "interactive" });
  } catch {
    return stopCall("The browser cannot play sound now. Close other tabs that play some and try again, or reload the page.", againAt(mine));
  }
  callBar.hidden = false;
  callBar.focus();
  showMicrophone("off");
  showCall("Looking whether this system has what a call needs.", [CANCEL]);
  const found = await askAboutSound(one);
  if (calling !== one || !found) return;
  const { state } = found;
  if (state === "elsewhere") one.elsewhere = found;
  if (state === "ready" || (state === "elsewhere" && isWhatever)) return openCall(one);
  freeCall();
  if (state === "elsewhere") return sayWhereItGoes(mine, found);
  if (state === "installing") return install(mine, false);
  offerToInstall(mine, found);
}

// How the sound of the system is. Nothing if the call is over, and that is said.
async function askAboutSound(one, method = "GET") {
  try {
    const found = await ask(`/api/systems/${encodeURIComponent(one.system.id)}/sound`, { method, signal: AbortSignal.any([one.over.signal, AbortSignal.timeout(LONGEST_CHANGE)]) });
    if (calling !== one) return null;
    if (!found) stopCall(`Not called: ${whyNobody()}.`);
    else if (found.allowed === false) {
      stopOfferingCall();
      stopCall(NO_CALLS);
    } else return found.sound;
  } catch (error) {
    if (calling !== one) return null;
    // It goes on there, whether it can be asked or not.
    if (one.isInstalling && isPassing(error)) return { state: "installing" };
    stopCall(`Not called: ${error.message}.`, againAt(one.of));
  }
  return null;
}

// What a system needs

// It can still be called: the system does not know what a terminal has set for itself.
function sayWhereItGoes(mine, found) {
  const { goes, own } = found;
  const words = [`Claude would not hear you: ${whyUnheard(found)} ${USED_BY_OTHERS} `];
  const buttons = [["Call, most likely unheard", () => isCalling() || beginCall(mine, true)]];
  if (own.length > 0) {
    const line = document.createElement("code");
    line.textContent = own.map(movesAside).join("; ");
    const [files, it, is] = own.length > 1 ? ["these files", "them", "They are"] : ["this file", "it", "It is"];
    words.push(`If nobody needs ${files}, move ${it} aside with this line, in a terminal with Shell on this system: `, line, ` ${is} kept, with .off at the end of the name. Then ${CALL_ANEW} If that does not help, move ${it} back.`);
    buttons.unshift(["Copy the line", () => copyLine(line), "primary"]);
  } else if (goes === "pulse") {
    words.push(`Calls only work while it does not run. How to stop it depends on how it was started, so there is no line for that here. After that, ${CALL_ANEW}`);
  } else words.push("It is not known here what leads it there: it can be a file in /etc/alsa/conf.d. Calls do not work as long as it is so.");
  sayCallIsOver(words, buttons);
}

async function copyLine(line) {
  const said = element("call-copied");
  setText(said, "");
  // By then something else can be said.
  try {
    await navigator.clipboard.writeText(line.textContent);
    if (line.isConnected) said.textContent = "Copied.";
  } catch {
    if (!line.isConnected) return;
    getSelection().selectAllChildren(line);
    said.textContent = "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.";
  }
}

function offerToInstall(mine, { state, reason, packages }) {
  const why = state === "failed" ? (NOT_INSTALLED[reason] ?? NOT_INSTALLED.failed)(packages) : "This system has no sound yet. That is installed once: about 60 MB, which mostly takes a minute. Your work goes on meanwhile.";
  sayCallIsOver(why, [[state === "failed" ? "Try again" : "Install the sound", () => install(mine, true), "primary"]]);
}

async function install(mine, begins) {
  if (isCalling()) return;
  const one = newCall(mine);
  const leaveIt = ["Close", () => (freeCall(), hideCall())];
  const began = performance.now();
  const time = document.createElement("span");
  time.ariaHidden = "true";
  // Before it is known, so that a second press does nothing.
  showCall([`Installing the sound on ${mine.system.name}. You can go on working. `, time], [leaveIt]);
  let found = await askAboutSound(one, begins ? "POST" : "GET");
  while (calling === one && found?.state === "installing") {
    one.isInstalling = true;
    const seconds = Math.round((performance.now() - began) / 1000);
    time.textContent = `${seconds} s`;
    await new Promise((resolve) => (one.timer = setTimeout(resolve, INSTALLS_LOOK)));
    if (calling !== one) return;
    found = await askAboutSound(one);
  }
  if (calling !== one || !found) return;
  freeCall();
  if (found.state === "elsewhere") return sayWhereItGoes(mine, found);
  if (found.state !== "ready") return offerToInstall(mine, found);
  // The microphone waits for a press: by now somebody may do something else.
  sayCallIsOver(`The sound is installed on ${mine.system.name}. You can call now.`, callOf === mine ? [["Call", pressCall, "primary"]] : []);
}

// The microphone and the loudspeaker

async function openCall(one) {
  const held = await heldByTabs();
  if (calling !== one) return;
  if (held.includes(RECORDING) && !held.includes(CALL_LOCK)) {
    return stopCall("You are dictating in another tab. Finish that, then press Call.");
  }
  one.endQuiet = keepQuiet();
  const isOver = new Promise((resolve) => (one.endLock = resolve));
  navigator.locks?.request(CALL_LOCK, { mode: "shared" }, () => isOver).catch(() => {});
  try {
    await beforeLong(one.context.audioWorklet.addModule("/call-sound.js"), LONGEST_UNTIL_READY);
  } catch {
    if (calling === one) stopCall("What it takes to call did not arrive.", againAt(one.of));
    return;
  }
  if (calling !== one || isTooLate(one)) return;
  showCall("Allow the microphone, if the browser asks.", [CANCEL]);
  let stream = null;
  try {
    const audio = { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true };
    stream = await navigator.mediaDevices.getUserMedia({ audio });
  } catch (error) {
    if (calling === one) stopCall(`${whyNoMicrophone(error)} Once that is solved, press Call.`, againAt(one.of));
    return;
  }
  if (calling !== one) return stream.getTracks().forEach((track) => track.stop());
  one.stream = stream;
  // It can have gone to the background while the browser asked.
  if (one.isOnPhone && document.hidden) return pauseCall(one, NOT_IN_FRONT);
  for (const track of stream.getTracks()) track.enabled = !one.isMuted;
  showMicrophone(one.isMuted ? "muted" : "on");
  if (one.isOnPhone) keepScreenOn(one);
  showCall("Connecting.", [END]);
  try {
    await beforeLong(one.context.resume(), LONGEST_UNTIL_READY);
    if (calling !== one) return;
    putSoundTogether(one);
  } catch (error) {
    if (calling !== one) return;
    // Firefox before 148 does not take a microphone with another rate.
    const isOld = error.name === "NotSupportedError";
    return stopCall(isOld ? "This browser is too old to call with this microphone. Update it, then press Call." : "This browser does not let the page play sound. Reload the page, or try another browser.");
  }
  one.ticks = setInterval(() => {
    one.quiet += 1;
    const isTaken = one.isOnPhone && (one.stream.getAudioTracks()[0].muted || one.context.state !== "running");
    one.taken = isTaken ? one.taken + 1 : 0;
    tick(one);
  }, 1000);
  // Whoever has allowed the microphone may have taken their time.
  one.cameAt = callClock();
  connectCall(one);
}

const sayOfPhone = (words) => setText(element("call-phone"), words);

// Or the phone would be locked while somebody talks, and the call paused.
async function keepScreenOn(one) {
  const isStillOn = () => calling === one && !document.hidden;
  const said = [];
  const say = (words) => sayOfPhone([...said, words].join(" "));
  if (one.stream.getAudioTracks()[0].getSettings().echoCancellation === false) {
    say(NO_ECHO_CANCELLING);
    said.push(NO_ECHO_CANCELLING);
  }
  try {
    const awake = await navigator.wakeLock.request("screen");
    if (calling !== one) return void awake.release().catch(() => {});
    one.awake = awake;
    // As when the battery is low.
    awake.addEventListener("release", () => isStillOn() && say(MAY_GET_DARK));
  } catch {
    if (isStillOn()) say(MAY_GET_DARK);
  }
}

function putSoundTogether(one) {
  const { context, stream, over } = one;
  const { signal } = over;
  one.mic = new AudioWorkletNode(context, "mic", { outputChannelCount: [1], channelCount: 1, channelCountMode: "explicit" });
  one.speaker = new AudioWorkletNode(context, "speaker", { numberOfInputs: 0, outputChannelCount: [1] });
  one.speaker.connect(context.destination);
  one.mic.port.onmessage = ({ data }) => sendPiece(one, data);
  one.speaker.port.onmessage = ({ data }) => {
    one.heard = data;
    callMeter.value = Math.max(Math.sqrt(one.loudest), callMeter.value * 0.7);
    claudeMeter.value = Math.max(Math.sqrt(data.loudest), claudeMeter.value * 0.7);
    one.loudest = 0;
    if (element("call-details").open) showNumbers(one);
  };
  const [track] = stream.getAudioTracks();
  const isGone = () => (one.isOnPhone ? pauseCall(one, PHONE_LOST_IT) : stopCall("The microphone is gone, so the call is over. Connect it or allow it again, then press Call."));
  track.addEventListener("ended", isGone, { signal });
  // The browser gets nothing from it for a while.
  for (const kind of ["mute", "unmute"]) track.addEventListener(kind, () => showHowItGoes(one), { signal });
  // It can be that something else needs the sound.
  context.addEventListener("statechange", () => context.state === "running" || context.resume().catch(() => {}), { signal });
  context.createMediaStreamSource(stream).connect(one.mic);
  // It is silent, but in Safari what leads nowhere may not run.
  one.mic.connect(context.destination);
}

function sendPiece(one, piece) {
  one.quiet = 0;
  if (one.isMuted) piece = new ArrayBuffer(piece.byteLength);
  else {
    let loudest = 0;
    for (const sample of new Int16Array(piece)) loudest = Math.max(loudest, Math.abs(sample));
    one.loudest = Math.max(one.loudest, loudest / 32768);
    if (one.loudest > VOICE) one.isUsed = true;
  }
  tick(one);
  // It can have ended the call.
  if (!one.isReady) return;
  // Silence is sent as well: without a word the system does not know that there is none.
  if (one.socket.bufferedAmount < (MOST_UNSENT / 20) * piece.byteLength) one.socket.send(piece);
  else one.unsent += 1;
}

function toggleMute() {
  const one = calling;
  if (!one?.stream || (one.isMuted && isTooSoon(callMute, mutedAt))) return;
  one.isMuted = !one.isMuted;
  for (const track of one.stream.getTracks()) track.enabled = !one.isMuted;
  // That says it. The words below stay, or a screen reader would say both.
  showMicrophone(one.isMuted ? "muted" : "on");
}

// The connection

// Ends the call if there was no word from the service for so long that nobody may count on it any
// more. That is asked before all that would let it go on: after a sleep each of them can be first.
function isTooLate(one) {
  if (callClock() - one.cameAt <= LONGEST_LOST) return false;
  stopCall(WAS_AWAY, callOf === one.of ? [["Call", pressCall, "primary"]] : []);
  return true;
}

function connectCall(one) {
  if (isTooLate(one)) return;
  const ago = Math.round(callClock() - one.pressedAt);
  const url = new URL(`${one.path}/sound?${new URLSearchParams({ rate: rateOf(one), call: one.call, ago })}`, location.href);
  url.protocol = url.protocol.replace("http", "ws");
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  Object.assign(one, { socket, isReady: false, problem: null, claudes: null, goneAt: null, usedAt: -Infinity });
  socket.onmessage = ({ data }) => {
    // It can have waited here while the computer slept.
    if (one.socket !== socket || isTooLate(one)) return;
    one.cameAt = callClock();
    if (typeof data === "string") hearOfCall(one, JSON.parse(data));
    else one.speaker.port.postMessage(data, [data]);
  };
  socket.onclose = ({ code }) => one.socket === socket && callIsCut(one, code);
}

function hearOfCall(one, said) {
  const now = performance.now();
  if (said.type === "ready") {
    Object.assign(one, { isReady: true, readyAt: now, echoAt: now, countUntil: now + LONGEST_COUNT });
    // In time: from here on it waits anew once this ends.
    if (callClock() < one.thereUntil) one.thereUntil = Infinity;
    showHowItGoes(one);
    if (one.claudes !== null) countClaude(one, now);
  }
  if (said.type === "echo") one.ways = [...one.ways, now - said.at].slice(-20);
  if (said.type === "problem") one.problem = said.word;
  if (said.type !== "users") return;
  one.claudes = said.claude;
  // Of the last ones that were there: Claude can be gone for a moment.
  if (said.claude > 0) Object.assign(one, { heardBy: said.claude, terminals: said.terminals ?? [] });
  showOthers(said.others);
  // It can be said before the sound is on, and Claude must not come before that.
  if (one.isReady) countClaude(one, now);
}

function countClaude(one, now) {
  if (one.claudes > 0) {
    one.goneAt = null;
    const who = [one.heardBy, ...one.terminals].join();
    if (one.wasIn && one.shownWho === who) return;
    Object.assign(one, { wasIn: true, shownWho: who });
    showHowItGoes(one);
    learnNames(one);
  } else if (one.wasIn) one.goneAt ??= now;
  else askClaude(one);
}

// What there is to say of a connection that works.
function showHowItGoes(one) {
  if (!one.isReady) return;
  if (one.stream.getAudioTracks()[0].muted) {
    return showCall("The microphone gives no sound now. Is it switched off, or does another program use it?", [END]);
  }
  showCall(one.wasIn ? whoHears(one) : whatItWaitsFor(one), [END]);
}

// Nobody is promised a Claude who most likely does not come.
function whatItWaitsFor(one) {
  const { asked, elsewhere } = one;
  if (!elsewhere || isClaudeThere(one)) return asked;
  const why = `Claude will most likely not hear you, ${inShort(elsewhere)}.`;
  if ([WAITS_FOR_CLAUDE, PICKS_UP].includes(asked)) return `${why} End this, then press Call to read more.`;
  return `${asked === ASKED_CLAUDE.put ? `${PRESS_ENTER}.` : asked} ${why}`;
}

function whyNobodyPicksUp({ asked, elsewhere }) {
  const isSent = asked === PICKS_UP;
  if (!elsewhere) return `Claude did not pick up. The terminal says why${isSent ? "" : ", if you have pressed Enter there"}.`;
  const orNobody = isSent ? "" : ", or because nobody has pressed Enter in the terminal";
  return `Claude did not pick up, ${inShort(elsewhere)}${orNobody}. The terminal may say why. If Claude is in a call there, end it. ${TO_CALL} to read more.`;
}

// Names the terminal of the Claude that listens, which need not be the one where Call was pressed.
function whoHears({ heardBy, terminals, id, name, names, system, isAsked }) {
  const [only] = terminals;
  const isKnown = heardBy === 1 && terminals.length === 1;
  const words = [];
  if (isKnown) {
    const link = document.createElement("a");
    link.href = `#${partOf(system.id, only)}`;
    link.textContent = `${(only === id ? name : names.get(only)) ?? "another terminal"} on ${system.name}`;
    words.push("In a call: ", link);
  } else words.push(`In a call with ${heardBy > 1 ? `${heardBy} Claudes` : "Claude"} on ${system.name}`);
  if (isAsked || terminals.includes(id)) return words;
  // It was in a call before, so nothing was typed here.
  const [they, there] = heardBy > 1 ? ["They were", "their calls"] : ["That one was", "the call there"];
  return [...words, `. ${they} there before, so Claude in ${name} is not called. End ${there} first if you want this one.`];
}

// What the other terminals of the system are called. Asked again for one that is new.
async function learnNames(one) {
  const unknown = one.terminals.filter((id) => id !== one.id && !one.names.has(id));
  if (unknown.length === 0) return;
  for (const id of unknown) one.names.set(id, null);
  const all = await ask(`/api/systems/${encodeURIComponent(one.system.id)}/terminals`).catch(() => null);
  if (calling !== one || !Array.isArray(all)) return;
  for (const { id, name } of all) one.names.set(id, name ?? "Unnamed");
  if (one.wasIn) showHowItGoes(one);
}

// Has the service type the command into Claude's prompt, and press Enter if it can be sure.
async function askClaude(one) {
  if (one.isAsked) return;
  one.isAsked = true;
  // From here on nobody takes Claude for being there.
  showClaude();
  let said = null;
  try {
    const answer = await change("POST", `${one.path}/call`);
    if (calling !== one) return;
    if (!answer) return stopCall(`Not called: ${whyNobody()}.`);
    said = answer.said;
  } catch {
    if (calling !== one) return;
  }
  if (["elsewhere", "gone"].includes(said)) return stopCall("Claude does not run in this terminal any more. Open another one to call.");
  if (said === "own") return stopCall(OWN_COMMAND, againAt(one.of));
  one.isTypedOnly = TYPED_ONLY.includes(said);
  // Another Claude can have come meanwhile.
  if (said === "cannot" && !one.wasIn) return stopCall(CANNOT_CALL, againAt(one.of));
  // Without an answer it may stand there all the same.
  one.asked = said === null ? LOOK_THERE : (ASKED_CLAUDE[said] ?? NOT_ASKED);
  one.ringsUntil = performance.now() + LONGEST_RINGING;
  showHowItGoes(one);
  // Where something is to be done, unless somebody is somewhere else by now.
  const { activeElement } = document;
  if (!one.isOnPhone && one.asked !== PICKS_UP && shown?.path === one.path && !one.wasIn && (activeElement === document.body || callBar.contains(activeElement))) shown.term.focus();
}

function tick(one) {
  if (isTooLate(one)) return;
  const now = performance.now();
  if (one.isOnPhone && Math.max(one.quiet, one.taken) > MOST_NOTHING) return pauseCall(one, PHONE_TOOK_IT);
  if (one.quiet > MOST_NOTHING) return stopCall("The microphone gives nothing any more, so the call is over. Look whether it is connected, then press Call.");
  if (one.isReady && callClock() - one.cameAt > LONGEST_NO_WORD) {
    const { socket } = one;
    callIsCut(one, 1006);
    return socket.close();
  }
  if (!one.isReady) return;
  if (now >= one.countUntil) {
    one.countUntil = Infinity;
    if (!one.wasIn) askClaude(one);
  }
  if (one.goneAt !== null && now - one.goneAt >= LONGEST_GONE) return stopCall("Claude has ended the call.", [], true);
  if (!one.wasIn && now >= one.ringsUntil) return stopCall(whyNobodyPicksUp(one), againAt(one.of));
  if (now - one.echoAt >= ECHO_EVERY) {
    one.echoAt = now;
    one.socket.send(JSON.stringify({ type: "echo", at: now }));
  }
  if (one.isUsed && now - one.usedAt >= USED_EVERY) {
    one.usedAt = now;
    one.isUsed = false;
    one.socket.send(JSON.stringify({ type: "used" }));
  }
}

// Goes on by itself where that can help. The microphone stays on for that long.
function callIsCut(one, code) {
  const now = performance.now();
  const [wasReady, lasted] = [one.isReady, now - one.readyAt];
  one.socket = null;
  one.isReady = false;
  showOthers(0);
  const again = againAt(one.of);
  if (code === 4502) return stopCall(NO_SOUND.get(one.problem) ?? NO_SOUND.get("sound"), again);
  if (code === 4403) stopOfferingCall();
  // Its prompt has gone with it.
  if (code === 4404) one.isTypedOnly = false;
  if (CALL_IS_OVER.has(code)) return stopCall(CALL_IS_OVER.get(code), [1011, 4408].includes(code) ? again : []);
  if (isTooLate(one)) return;
  if (wasReady && lasted >= CALL_SETTLED) Object.assign(one, { tries: 0, slowTries: 0, lostAt: null });
  // Since the last word, which can be a while ago.
  one.lostAt ??= one.cameAt;
  // A code of its own is a word of the service.
  if (code !== 1006) one.cameAt = callClock();
  let why = CALL_WAITS_LONG.get(code);
  let wait = FIRST_RETRY * 2 ** one.tries;
  if (why) {
    one.slowTries += 1;
    if (one.slowTries > MOST_SLOW) return stopCall(`${why} Try again in some minutes.`, again);
    wait = SLOW_RETRY * (1 + Math.random() / 5);
  } else {
    why = CALL_WAITS.get(code) ?? "The connection is lost.";
    one.tries += 1;
    if (callClock() + wait - one.lostAt > LONGEST_LOST) return stopCall(`${why} The call is over, since that took too long. Press Call once it is better.`, again);
    // A page is not told why it was refused.
    if (!wasReady) lookWhoIsHere(one);
  }
  showCall(`${why} Trying again${wait >= SLOW_RETRY ? ` in ${Math.ceil(wait / 1000)} s` : ""}. Claude does not hear you now.`, [END]);
  one.timer = setTimeout(() => connectCall(one), wait);
}

async function lookWhoIsHere(one) {
  const me = await ask("/api/me").catch(() => undefined);
  if (calling === one && me === null) stopCall(CALL_IS_OVER.get(4401));
}

callButton.addEventListener("click", () => isTooSoon(callButton, callMovedAt) || pressCall());
callMute.addEventListener("click", toggleMute);
element("call-details").addEventListener("toggle", () => calling && showNumbers(calling));
// It keeps the session, as in a terminal: only what a person does.
for (const kind of ["keydown", "pointerdown"]) {
  window.addEventListener(kind, ({ isTrusted }) => isTrusted && calling && (calling.isUsed = true), { capture: true, passive: true });
}
for (const kind of ["pagehide", "signedout"]) window.addEventListener(kind, endCall);
// Once somebody looks at it, it says how it is. Before the microphone is on there is no connection.
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) return void (calling?.ticks && isTooLate(calling));
  if (calling?.isOnPhone && calling.stream) pauseCall(calling, NOT_IN_FRONT);
});
