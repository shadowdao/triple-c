// The address of the service. A page of its own, because the browser closes a
// popup when it asks for a permission.

import { askFor, forget, getService, serviceIn, setService, whyNot } from "./service.js";
import { stop } from "./waiting.js";

const field = document.getElementById("address");
const message = document.getElementById("message");

const say = (text, isError = false) => {
  message.textContent = text;
  message.classList.toggle("error", isError);
  field.setAttribute("aria-invalid", String(isError));
};

document.querySelector("form").addEventListener("submit", async (event) => {
  event.preventDefault();
  say("");
  const service = serviceIn(field.value);
  if (!service) {
    say("That is not an address of a service. It begins with https://, or with http://localhost.", true);
    return field.focus();
  }
  try {
    // First of all, as the browser only asks right after a click.
    if (!(await askFor(service))) return say("Not saved, because the browser was not allowed to use this address.", true);
    say("Asking the service...");
    const reason = await whyNot(service);
    if (reason) {
      await forget(service);
      return say(`Not saved. ${reason}`, true);
    }
    // It would wait for the service before.
    await stop();
    await setService(service);
    field.value = service;
    say("Saved. When a program asks you to sign in, press the button of this extension in the browser's bar.");
  } catch (error) {
    say(`Not saved: ${error.message}`, true);
  }
});

const service = await getService();
// Somebody may have typed already.
if (service && !field.value) field.value = service;
