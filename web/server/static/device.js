"use strict";

// Notifications in this browser: turning them on and off, and the user's other
// devices. The service sends them to the service of the browser's maker, and
// worker.js shows them.

const CAN_NOTIFY = "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
// Those of Apple with a touch screen, where only an installed page can have them.
// Newer iPads say that they are a Mac.
const IS_IPHONE_OR_IPAD =
  /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
const isInstalled = () => navigator.standalone === true || matchMedia("(display-mode: standalone)").matches;

const DEVICES = "/api/me/devices";
const ABOUT_DEVICE = [
  "Notifications tell you on this device about your Claude terminals, also while this page is closed.",
  "They pass through the push service of the browser's maker, encrypted. They say which terminal it is, unless names are turned off below, and never what Claude said.",
];

// The worker is asked for anew at each visit, or an old one could stay for a day.
const startWorker = () => navigator.serviceWorker.register("/worker.js", { updateViaCache: "none" });

// What this browser has given to the service, if it has: null without.
async function ownSubscription() {
  const registration = CAN_NOTIFY && (await navigator.serviceWorker.getRegistration());
  return (registration && (await registration.pushManager.getSubscription())) || null;
}

const sameKey = (subscription, key) => {
  const bytes = new Uint8Array(subscription.options.applicationServerKey ?? []);
  const text = btoa(String.fromCharCode(...bytes));
  return text.replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "") === key;
};

// Tells the service that this browser is still used, and with which session. If it
// does not know the browser, that is given up. Returns its ID there, or null.
// Nothing is said on the page: nobody asked for this.
async function noteVisit() {
  const subscription = await ownSubscription();
  if (!subscription) return null;
  await startWorker();
  const response = await fetch(`${DEVICES}/visit`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ endpoint: subscription.endpoint }),
    signal: AbortSignal.timeout(LONGEST_LOOK),
  });
  const answer = await response.json().catch(() => null);
  if (response.ok && answer) return answer.id;
  // Only if it is the service that says so.
  if (response.status === 404 && answer?.error) await subscription.unsubscribe();
  return null;
}

// Gives this browser's address to the service. The question of the browser comes
// first: some ask it only right after a click.
async function turnOn(key, choices) {
  const permission = await Notification.requestPermission();
  if (permission !== "granted") {
    throw new Error(permission === "denied" ? "this browser does not allow it" : "the browser's question was not answered");
  }
  await startWorker();
  const { pushManager } = await navigator.serviceWorker.ready;
  // One for another service, or for this one before its database was lost.
  const old = await pushManager.getSubscription();
  if (old && !sameKey(old, key)) await old.unsubscribe();
  const subscription = await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key }).catch((error) => {
    throw new Error(`the browser's push service did not take part (${error.message.replace(/\.$/, "")})`);
  });
  const { endpoint, keys } = subscription.toJSON();
  const { p256dh, auth } = keys;
  const undo = () => subscription.unsubscribe().catch(() => {});
  try {
    const added = await change("POST", DEVICES, { subscription: { endpoint, p256dh, auth }, ...choices });
    if (!added) await undo();
    return added;
  } catch (error) {
    await undo();
    throw error;
  }
}

function addChoices(place, { needs_you, ended }) {
  const first = addChoice(place, "checkbox", "An agent needs you", "Claude asks for a permission or an answer.");
  const second = addChoice(place, "checkbox", "An agent is done", "Or has failed.");
  [first.checked, second.checked] = [needs_you, ended];
  return { inputs: [first, second], value: () => ({ needs_you: first.checked, ended: second.checked }) };
}

function addOn(place, own, show) {
  const path = `${DEVICES}/${own.id}`;
  added(place, "p", "Notifications are on in this browser. They come when:");
  const choices = addChoices(place, own);
  let saved = own;
  let isSaving = false;
  const problem = addProblem(place);
  const done = added(place, "p", "", "done");
  done.role = "status";
  // One change after the other, and the last is what counts.
  const save = async () => {
    if (isSaving) return;
    isSaving = true;
    problem.textContent = "";
    done.textContent = "";
    try {
      while (JSON.stringify(choices.value()) !== JSON.stringify({ needs_you: saved.needs_you, ended: saved.ended })) {
        const next = choices.value();
        if (!(await change("PUT", path, next))) {
          askToSignIn(problem);
          break;
        }
        saved = next;
        done.textContent = "Saved.";
      }
    } catch (error) {
      problem.textContent = `This was not saved: ${error.message}.`;
    }
    isSaving = false;
    if (problem.textContent) [choices.inputs[0].checked, choices.inputs[1].checked] = [saved.needs_you, saved.ended];
  };
  for (const input of choices.inputs) input.addEventListener("change", save);
  const buttons = added(place, "div", "", "actions");
  const test = addedButton(buttons, "Send a test", "", async () => {
    if (isTooSoon(test)) return;
    done.textContent = "";
    const isSent = await once(test, "Sending", problem, "The test was not sent", () => change("POST", `${path}/test`));
    if (isSent) done.textContent = "Sent. It should be here in a moment. If not, look whether your system lets this browser show notifications.";
  });
  const off = addedButton(buttons, "Turn off", "", async () => {
    if (isTooSoon(off)) return;
    const run = async () => {
      const gone = await change("DELETE", path).catch((error) => {
        if (isGone(error)) return {};
        throw error;
      });
      if (gone) await (await ownSubscription())?.unsubscribe();
      return gone;
    };
    if (await once(off, "Turning off", problem, "Notifications are still on", run)) show("Notifications are off in this browser.");
  });
}

function addOff(place, key, show) {
  if (IS_IPHONE_OR_IPAD && !isInstalled()) {
    added(
      place,
      "p",
      "On an iPhone or iPad, notifications work only once this page is an app: open it in Safari, press Share, then Add to Home Screen. Open Triple-C from there, sign in, and come back to this place.",
    );
    return;
  }
  if (!CAN_NOTIFY) {
    added(place, "p", "This browser cannot show notifications of a page, or not in a private window.");
    return;
  }
  if (Notification.permission === "denied") {
    added(place, "p", "This browser does not let this page show notifications. Allow it in the browser's settings for this site, then reload the page.");
    return;
  }
  added(place, "p", "Notifications are off in this browser. Tell me when:");
  const choices = addChoices(place, { needs_you: true, ended: true });
  const problem = addProblem(place);
  const buttons = added(place, "div", "", "actions");
  const on = addedButton(buttons, "Turn on notifications", "primary wraps", async () => {
    if (isTooSoon(on)) return;
    const isOn = await once(on, "Turning on", problem, "Notifications are not on", () => turnOn(key, choices.value()));
    if (isOn) show("Notifications are on in this browser. Send a test to see whether they arrive.");
  });
}

function addOthers(place, others, show) {
  if (others.length === 0) return;
  added(place, "h3", "Your other devices with notifications");
  const list = added(place, "ul", "", "devices");
  for (const { id, name, visited_at } of others) {
    const item = added(list, "li", "");
    added(item, "span", `${name}, last used ${moment(visited_at)}`);
    const problem = addProblem(item);
    const remove = addedButton(item, "Remove", "", async () => {
      if (isTooSoon(remove)) return;
      const run = () => change("DELETE", `${DEVICES}/${id}`).catch((error) => (isGone(error) ? {} : Promise.reject(error)));
      if (await once(remove, "Removing", problem, "It was not removed", run)) show(`${name} gets no notifications any more.`);
    });
    remove.ariaLabel = `Remove ${name}, last used ${moment(visited_at)}`;
  }
  added(place, "p", "A device that you sign out of is removed by itself, and one where you have not been for 60 days.", "hint");
}

// The part of the settings for this browser, as long as `mine` is what is shown.
async function addDevice(place, mine) {
  const part = addPart(place, "This device", ABOUT_DEVICE);
  part.id = "device";
  const show = async (words = "") => {
    let found;
    let id = null;
    try {
      id = await noteVisit().catch(() => null);
      found = await ask(DEVICES);
    } catch (error) {
      found = error;
    }
    if (listing !== mine || !found) return;
    const hadFocus = part.contains(document.activeElement);
    part.replaceChildren();
    if (found instanceof Error) {
      added(part, "p", `Notifications cannot be shown: ${found.message}.`, "problem");
      return;
    }
    const subscription = await ownSubscription().catch(() => null);
    if (listing !== mine) return;
    const own = subscription && sameKey(subscription, found.key) && found.devices.find((one) => one.id === id);
    const status = added(part, "p", "", "done");
    status.role = "status";
    if (own) addOn(part, own, show);
    else addOff(part, found.key, show);
    const others = found.devices.filter((one) => one !== own);
    addOthers(part, others, show);
    // What had it is gone. After that what is new is read out.
    if (hadFocus) part.querySelector("button, input")?.focus();
    status.textContent = words;
  };
  await show();
}

if (CAN_NOTIFY) {
  noteVisit().catch(() => {});
  // From worker.js, when somebody pressed a notification.
  navigator.serviceWorker.addEventListener("message", ({ data, ports }) => {
    if (data?.type === "what-do-you-show") {
      ports[0].postMessage({ part: location.hash.slice(1), isList: isWithSystems(), hasTabs: hasTabs() });
    }
    if (data?.type === "open") openPart(String(data.part));
  });
  navigator.serviceWorker.startMessages();
}
