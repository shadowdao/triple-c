// The addresses of the services. A page of its own, because the browser closes a
// popup when it asks for a permission.

import {
  addService, askFor, getServices, giveBack, isAllowed, isLinked, link, MOST_SERVICES, removeService, serviceIn, whyNot,
} from "./service.js";
import { settle } from "./waiting.js";

const field = document.getElementById("address");
const button = document.querySelector("form button");
const message = document.getElementById("message");
const list = document.getElementById("services");

const say = (text, isError = false, isOfField = isError) => {
  message.textContent = text;
  message.classList.toggle("error", isError);
  field.setAttribute("aria-invalid", String(isOfField));
};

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
  if (!isReady) addButton("Allow", () => take(service)).className = "";
  addButton("Remove", () => remove(service));
  if (!isReady) add("p", NEEDS, "note");
  list.append(row);
}

async function draw() {
  const services = await getServices();
  const isHere = await isAllowed();
  const ready = await Promise.all(services.map(async (service) => isHere && (await isLinked(service))));
  const now = JSON.stringify([services, ready]);
  // Also when nothing has changed, a new row would take the focus away.
  if (list.dataset.shown === now) return;
  list.dataset.shown = now;
  const focused = document.activeElement?.closest("li")?.dataset.service;
  list.replaceChildren();
  services.forEach((service, at) => addRow(service, ready[at]));
  document.getElementById("yours").hidden = services.length === 0;
  document.getElementById("add-title").textContent = services.length === 0 ? "Your service" : "Add another service";
  if (!focused) return;
  const row = [...list.children].find(({ dataset }) => dataset.service === focused);
  (row?.querySelector("button") ?? field).focus();
}

// One after the other, or what was asked first could be drawn last.
let drawn = Promise.resolve();
const show = () => (drawn = drawn.catch(() => {}).then(draw));

// One thing at a time: a check can take ten seconds, and what it says is about
// the address that was pressed.
let isBusy = false;
async function work(pressed, does) {
  if (isBusy) return;
  isBusy = true;
  const buttons = [...document.querySelectorAll("button")];
  const hadFocus = document.activeElement === pressed;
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
    // A button that is off loses it.
    if (hadFocus) pressed.focus();
    await show();
  }
}

// Puts it on the list, or lets one that is there use its pages again.
async function take(service) {
  say("If your browser asks, let it use this address.");
  const [had, isGiven] = await Promise.all([isLinked(service), askFor(service)]);
  const services = await getServices();
  const isThere = services.includes(service);
  const not = isThere ? "Not allowed" : "Not added";
  if (!isGiven) return say(`${not}, because the browser was not allowed to use this address.`, true, !isThere);
  if (!isThere && services.length >= MOST_SERVICES) {
    if (!had) await giveBack(service);
    return say(`Not added: there can be ${MOST_SERVICES} services. Remove one first.`, true, false);
  }
  say("Asking the service...");
  const reason = await whyNot(service);
  if (reason) {
    if (!had) await giveBack(service);
    return say(`${not}. ${reason}`, true, !isThere);
  }
  await addService(service);
  // It may be at an address on this computer that something waits for.
  await settle();
  await link();
  if (serviceIn(field.value) === service) field.value = "";
  say(
    `${isThere ? "Allowed" : "Added"}. When a program in your system asks you to sign in, press Open in its terminal, and sign in. The rest goes by itself.`,
  );
}

async function remove(service) {
  await removeService(service);
  // Ends what waits for it, and nothing else.
  await settle();
  await giveBack(service);
  await link();
  say(`Removed: ${service}`);
}

document.querySelector("form").addEventListener("submit", (event) => {
  event.preventDefault();
  if (isBusy) return;
  const service = serviceIn(field.value);
  if (!service) {
    say("That is not an address of a service. It begins with https://, or with http://localhost.", true);
    return field.focus();
  }
  const row = [...list.children].find(({ dataset }) => dataset.service === service);
  if (row && !row.querySelector(".note")) return say("This service is on the list already.");
  work(button, () => take(service));
});

// Changed in another tab, or in the browser's settings.
for (const event of [chrome.storage.onChanged, chrome.permissions.onAdded, chrome.permissions.onRemoved]) {
  event.addListener(() => void (isBusy || show()));
}
await show();
