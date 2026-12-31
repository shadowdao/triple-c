// The address of the service. A page of its own, because the browser closes a
// popup when it asks for a permission.

import { askFor, getService, giveBack, isLinked, link, serviceIn, setService, whyNot } from "./service.js";
import { stop } from "./waiting.js";

const field = document.getElementById("address");
const button = document.querySelector("button");
const message = document.getElementById("message");

const say = (text, isError = false) => {
  message.textContent = text;
  message.classList.toggle("error", isError);
  field.setAttribute("aria-invalid", String(isError));
};

// One address at a time: a check can take ten seconds, and what it says is about
// the address in the field.
const setBusy = (isBusy) => {
  const hadFocus = isBusy && document.activeElement === button;
  button.disabled = isBusy;
  field.readOnly = isBusy;
  return hadFocus;
};

async function save(service) {
  // Nothing is waited for before it: the browser only asks right after a click.
  const [had, isGiven] = await Promise.all([isLinked(service), askFor(service)]);
  if (!isGiven) return say("Not saved, because the browser was not allowed to use this address.", true);
  say("Asking the service...");
  const reason = await whyNot(service);
  if (reason) {
    if (!had) await giveBack(service);
    return say(`Not saved. ${reason}`, true);
  }
  // It would wait for the service before.
  await stop();
  const before = await getService();
  await setService(service);
  if (before && new URL(before).hostname !== new URL(service).hostname) await giveBack(before);
  await link();
  field.value = service;
  button.textContent = "Save";
  say("Saved. When a program in your system asks you to sign in, press Open in its terminal, and sign in. The rest goes by itself.");
}

document.querySelector("form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (button.disabled) return;
  const service = serviceIn(field.value);
  if (!service) {
    say("That is not an address of a service. It begins with https://, or with http://localhost.", true);
    return field.focus();
  }
  say("If your browser asks, let it use this address.");
  const hadFocus = setBusy(true);
  try {
    await save(service);
  } catch (error) {
    say(`Not saved: ${error.message}`, true);
  } finally {
    setBusy(false);
    // A button that is off loses it.
    if (hadFocus) button.focus();
  }
});

const service = await getService();
// Somebody may have typed already.
if (service && !field.value) field.value = service;
// As version 1.0 has left it, or somebody has taken the permission away.
if (service && field.value === service && !(await isLinked(service))) {
  button.textContent = "Allow";
  say("Your browser has to let this extension use the pages of your service, so that it can take sign-ins by itself. Press Allow.");
}
