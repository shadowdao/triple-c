// The address of the service. A page of its own, because the browser closes a
// popup when it asks for a permission.

import { askFor, getService, giveBack, serviceIn, setService, whyNot } from "./service.js";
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
  // First of all, as the browser only asks right after a click.
  if (!(await askFor(service))) return say("Not saved, because the browser was not allowed to use this address.", true);
  say("Asking the service...");
  const reason = await whyNot(service).finally(() => giveBack(service));
  if (reason) return say(`Not saved. ${reason}`, true);
  // It would wait for the service before.
  await stop();
  await setService(service);
  field.value = service;
  say("Saved. When a program asks you to sign in, press the button of this extension in the browser's bar.");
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
