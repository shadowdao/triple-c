// The addresses of the services. A page of its own, because the browser closes a
// popup when it asks for a permission.

import {
  addService, askFor, getServices, giveBack, isAllowed, isLinked, link, MOST_SERVICES, removeService, serviceIn, whyNot,
} from "./service.js";
import { settle } from "./waiting.js";

const element = (id) => document.getElementById(id);
const field = element("address");
const button = document.querySelector("form button");
const message = element("message");
const list = element("services");

const say = (text, isError = false, isOfField = isError) => {
  message.textContent = text;
  message.classList.toggle("error", isError);
  field.setAttribute("aria-invalid", String(isOfField));
};

// The same at the row of a service, where the button was.
let ofRow = {};
const rowOf = (service) => [...list.children].find(({ dataset }) => dataset.service === service);
function showSaid() {
  list.querySelector(".said")?.remove();
  const { service, text, isError } = ofRow;
  if (!text) return;
  const said = Object.assign(document.createElement("p"), { textContent: text, className: isError ? "said error" : "said" });
  rowOf(service)?.append(said);
}
const sayAt = (service, text, isError = false) => {
  ofRow = { service, text, isError };
  element("heard").textContent = text;
  say("");
  showSaid();
};
// The one that somebody wants to remove, until that is said once more.
let leaving = null;

const TOO_MANY = `Not added: there can be ${MOST_SERVICES} services. Remove one first.`;
const NEEDS = "Your browser has to let this extension use its pages, so that it can take sign-ins by itself. Press Allow.";

function addRow(service, isReady) {
  const row = document.createElement("li");
  row.dataset.service = service;
  const add = (tag, text, className) => {
    const child = Object.assign(document.createElement(tag), { textContent: text, className });
    row.append(child);
    return child;
  };
  add("span", service, "address");
  const addButton = (text, does) => {
    const one = add("button", text, "quiet");
    one.type = "button";
    // Which one is meant, for whoever does not see the row.
    one.setAttribute("aria-label", `${text} ${service}`);
    one.addEventListener("click", () => work(one, does));
    return one;
  };
  if (leaving === service) {
    // First what changes nothing: a second press of the same key does not remove it.
    const keep = add("button", "Keep", "quiet");
    keep.type = "button";
    keep.setAttribute("aria-label", `Keep ${service}`);
    keep.addEventListener("click", () => void (isBusy || ask(null)));
    addButton("Yes, remove", () => remove(service)).className = "";
  } else {
    if (!isReady) addButton("Allow", () => take(service)).className = "";
    const leave = add("button", "Remove", "quiet");
    leave.type = "button";
    leave.setAttribute("aria-label", `Remove ${service}`);
    leave.addEventListener("click", () => void (isBusy || ask(service)));
  }
  row.querySelector(".address").tabIndex = -1;
  if (!isReady) add("p", NEEDS, "note");
  row.dataset.isReady = isReady;
  list.append(row);
}

async function draw() {
  const services = await getServices();
  const isHere = await isAllowed();
  const ready = await Promise.all(services.map(async (service) => isHere && (await isLinked(service))));
  const now = JSON.stringify([services, ready, leaving]);
  // Also when nothing has changed, a new row would take the focus away.
  if (list.dataset.shown === now) return;
  list.dataset.shown = now;
  const { activeElement } = document;
  const focused = activeElement?.closest("li")?.dataset.service;
  const { ariaLabel } = activeElement ?? {};
  list.replaceChildren();
  services.forEach((service, at) => addRow(service, ready[at]));
  showSaid();
  element("yours").hidden = services.length === 0;
  element("add-title").textContent = services.length === 0 ? "Your service" : "Add another service";
  if (focused) focusAt(focused, ariaLabel);
}
// On the same button, and never on another one in its place: that could be pressed unseen.
function focusAt(service, label) {
  const row = rowOf(service);
  const same = [...(row?.querySelectorAll("button") ?? [])].find((one) => one.ariaLabel === label);
  (same ?? row?.querySelector(".address") ?? (list.children.length > 0 ? element("removed") : field)).focus();
}

// One after the other, or what was asked first could be drawn last.
let drawn = Promise.resolve();
const show = () => (drawn = drawn.catch(() => {}).then(draw));

// Asks at the row whether to remove it, or asks no more.
async function ask(service) {
  const row = service ?? leaving;
  leaving = service;
  if (service) sayAt(service, "Remove it? What waits for it ends, and the browser forgets that this may use it.");
  else ofRow = {};
  await show();
  showSaid();
  focusAt(row, service ? `Keep ${row}` : `Remove ${row}`);
}

// One thing at a time: a check can take ten seconds, and what it says is about
// the address that was pressed.
let isBusy = false;
async function work(pressed, does) {
  if (isBusy) return;
  isBusy = true;
  const buttons = [...document.querySelectorAll("button")];
  const hadFocus = document.activeElement === pressed;
  const service = pressed.closest("li")?.dataset.service;
  // The browser only asks right after a click, so nothing is waited for before it.
  const done = does();
  for (const one of buttons) one.disabled = true;
  field.readOnly = true;
  try {
    await done;
  } catch (error) {
    say(`That did not work: ${error.message}`, true, false);
  } finally {
    isBusy = false;
    for (const one of buttons) one.disabled = false;
    field.readOnly = false;
    await show();
    // A button that is off loses it.
    if (hadFocus && service) focusAt(service, pressed.ariaLabel);
    else if (hadFocus) pressed.focus();
  }
}

// Puts it on the list, or lets one that is there use its pages again.
async function take(service) {
  const isRow = rowOf(service) !== undefined;
  const tell = isRow ? (text, isError) => sayAt(service, text, isError) : say;
  tell("If your browser asks, let it use this address.");
  const [had, isGiven] = await Promise.all([isLinked(service), askFor(service)]);
  const services = await getServices();
  const isThere = services.includes(service);
  const not = isThere ? "Not allowed" : "Not added";
  if (!isGiven) return tell(`${not}, because the browser was not allowed to use this address.`, true);
  if (!isThere && services.length >= MOST_SERVICES) {
    if (!had) await giveBack(service);
    return tell(TOO_MANY, true, false);
  }
  tell("Asking the service...");
  const reason = await whyNot(service);
  if (reason) {
    if (!had) await giveBack(service);
    // Another one on the same host needs the permission, and so this one has it too.
    if (isThere && (await isLinked(service))) return tell(`Allowed, but something is wrong with the service. ${reason}`, true);
    return tell(`${not}. ${reason}`, true);
  }
  await addService(service);
  // It may be at an address on this computer that something waits for.
  await settle();
  await link();
  if (!isRow && serviceIn(field.value) === service) field.value = "";
  tell(
    `${isThere ? "Allowed" : "Added"}. When a program in your system asks you to sign in, press Open in its terminal, and sign in. The rest goes by itself.`,
  );
}

async function remove(service) {
  await removeService(service);
  // Ends what waits for it, and nothing else.
  await settle();
  await giveBack(service);
  await link();
  [leaving, ofRow] = [null, {}];
  element("removed").textContent = `Removed: ${service}`;
  element("heard").textContent = `Removed: ${service}`;
  // The last one takes the list with it.
  say((await getServices()).length === 0 ? `Removed: ${service}` : "");
}

document.querySelector("form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (isBusy) return;
  const service = serviceIn(field.value);
  if (!service) {
    say("That is not an address of a service. It begins with https://, or with http://localhost.", true);
    return field.focus();
  }
  element("removed").textContent = "";
  const row = rowOf(service);
  if (row?.dataset.isReady === "true") return say("This service is on the list already.");
  // Before the browser asks for a permission that is not needed then.
  if (!row && list.children.length >= MOST_SERVICES) return say(TOO_MANY, true, false);
  work(button, () => take(service));
});

// Changed in another tab, or in the browser's settings.
for (const event of [chrome.storage.onChanged, chrome.permissions.onAdded, chrome.permissions.onRemoved]) {
  event.addListener(() => void (isBusy || show()));
}
await show();
