// What a click on the icon opens.

import { getLast, getServices, isAllowed, isLinked, nameOf } from "./service.js";
import { settle, stop, wait } from "./waiting.js";

const element = (id) => document.getElementById(id);
let shown;
let act;

const TEXTS = {
  missing: ["First say which service is yours. This is needed once."],
  // Until the browser allows the rest.
  byHand: [
    "When a program in your system asks you to sign in, press this button, then sign in.",
    "Does the browser already say that it cannot reach localhost? Press the button, then reload that page.",
  ],
  ready: [
    "A sign-in that you open in a terminal of Triple-C goes back there by itself.",
    "For one that you have opened in another way, press this button, then sign in.",
    "Does the browser already say that it cannot reach localhost? Press the button, then reload that page.",
  ],
};
const timeOf = (until) => new Date(until).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
// `name` is that of the service if there are several.
const expecting = ({ at, until, name }) => [
  `Waiting for the sign-in that you have opened in ${name ?? "Triple-C"}.`,
  `It ends at ${at}. Only that one goes to ${name ?? "your service"}. This stops when you have signed in, or at ${timeOf(until)}.`,
];
const waiting = ({ until, name }) => {
  const time = timeOf(until);
  return [
    `Waiting for any sign-in${name ? `, for ${name}` : ""}.`,
    `Sign in now, as the program asks. The next page that opens on localhost goes to ${name ?? "your service"}, whichever program it is for. This stops after one, or at ${time}.`,
  ];
};

function openSetup() {
  chrome.runtime.openOptionsPage();
  window.close();
}

const leftAlone = ({ end, until }) => {
  const where = end === "*" ? "on localhost" : `at ${new URL(end).host}`;
  return `Until ${timeOf(until)} nothing is taken ${where}, as sign-ins of two services could be mixed up there. Copy the address at which yours ends, and choose “Finish a sign-in” in Triple-C.`;
};

const choice = element("for");
// The choice cuts a long one at its end, where it may differ from another.
const LONGEST_NAME = 30;
const shortOf = (name) => (name.length > LONGEST_NAME ? `${name.slice(0, 8)}…${name.slice(9 - LONGEST_NAME)}` : name);
// For which one the button is: that of the tab in front if it is one, or else the one that was
// used last. The browser says the address only of tabs that this may use.
async function likely(services) {
  if (services.length === 1) return services[0];
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const front = tab?.url ? new URL(tab.url).origin : null;
  const last = await getLast();
  return [front, last].find((one) => services.includes(one)) ?? services[0];
}
let offered = "";
async function offer(services) {
  if (offered === services.join()) return;
  const chosen = services.includes(choice.value) ? choice.value : await likely(services);
  choice.replaceChildren(...services.map((service) => new Option(shortOf(nameOf(service)), service)));
  choice.value = chosen;
  offered = services.join();
}

async function show() {
  const services = await getServices();
  const isSetUp = services.length > 0 && (await isAllowed());
  if (isSetUp) await offer(services);
  const linked = await Promise.all(services.map(isLinked));
  const { waits, expects, blocked } = isSetUp ? await settle() : { waits: null, expects: [], blocked: [] };
  const isWaiting = waits !== null || expects.length > 0;
  const now = JSON.stringify([services, isSetUp, linked, waits, expects, blocked, choice.value]);
  // What has not changed is not said again by a screen reader.
  if (now === shown) return;
  shown = now;
  const areSeveral = services.length > 1;
  const named = (one) => ({ ...one, name: areSeveral ? nameOf(one.service) : undefined });
  const hasPages = linked[services.indexOf(choice.value)];
  const [texts, name, does] = !isSetUp
    ? [TEXTS.missing, "Set it up", openSetup]
    : !isWaiting
      ? [hasPages ? TEXTS.ready : TEXTS.byHand, "Wait for a sign-in", () => wait(choice.value)]
      : [[...(waits === null ? [] : waiting(named(waits))), ...expects.map(named).flatMap(expecting)], "Stop waiting", stop];
  element("state").replaceChildren(
    ...texts.map((text) => Object.assign(document.createElement("p"), { textContent: text })),
  );
  element("state").classList.toggle("waiting", isWaiting);
  element("blocked").textContent = blocked.map(leftAlone).join(" ");
  const whole = nameOf(choice.value);
  element("whole").textContent = whole.length > LONGEST_NAME ? whole : "";
  element("which").hidden = !isSetUp || !areSeveral || isWaiting;
  element("act").textContent = name;
  element("act").classList.toggle("quiet", isWaiting);
  element("act").hidden = false;
  act = does;
  element("allow").hidden = !isSetUp || linked.every(Boolean);
  element("service").hidden = !isSetUp || areSeveral;
  element("service").querySelector("span").textContent = `Service: ${services[0] ?? ""}`;
  element("change").textContent = areSeveral ? "Change the services" : "Change or add a service";
  element("change").hidden = !isSetUp;
}

choice.addEventListener("change", show);
element("act").addEventListener("click", async () => {
  element("error").textContent = "";
  try {
    await act();
  } catch (error) {
    element("error").textContent = `That did not work: ${error.message}`;
  }
  await show();
});
element("change").addEventListener("click", openSetup);
// There the browser can ask, and says what for.
element("allow").addEventListener("click", openSetup);

await show();
// It may end while this is open.
setInterval(show, 500);
