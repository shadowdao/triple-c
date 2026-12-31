// What a click on the icon opens.

import { getService, isAllowed, isLinked } from "./service.js";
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
const expecting = ({ at, until }) => [
  "Waiting for the sign-in that you have opened in Triple-C.",
  `It ends at ${at}. Only that one goes to your service. This stops when you have signed in, or at ${timeOf(until)}.`,
];
const waiting = (until) => {
  const time = timeOf(until);
  return [
    "Waiting for any sign-in.",
    `Sign in now, as the program asks. The next page that opens on localhost goes to your service, whichever program it is for. This stops after one, or at ${time}.`,
  ];
};

function openSetup() {
  chrome.runtime.openOptionsPage();
  window.close();
}

async function show() {
  const service = await getService();
  const isSetUp = service !== null && (await isAllowed());
  const hasPages = isSetUp && (await isLinked(service));
  const { waits, expects } = isSetUp ? await settle() : { waits: null, expects: [] };
  const isWaiting = waits !== null || expects.length > 0;
  const now = JSON.stringify([service, isSetUp, hasPages, waits, expects]);
  // What has not changed is not said again by a screen reader.
  if (now === shown) return;
  shown = now;
  const [texts, name, does] = !isSetUp
    ? [TEXTS.missing, "Set it up", openSetup]
    : !isWaiting
      ? [hasPages ? TEXTS.ready : TEXTS.byHand, "Wait for a sign-in", wait]
      : [[...(waits === null ? [] : waiting(waits)), ...expects.flatMap(expecting)], "Stop waiting", stop];
  element("state").replaceChildren(
    ...texts.map((text) => Object.assign(document.createElement("p"), { textContent: text })),
  );
  element("state").classList.toggle("waiting", isWaiting);
  element("act").textContent = name;
  element("act").classList.toggle("quiet", isWaiting);
  element("act").hidden = false;
  act = does;
  element("allow").hidden = !isSetUp || hasPages;
  element("service").hidden = !isSetUp;
  element("service").querySelector("span").textContent = service ?? "";
  element("change").hidden = !isSetUp;
}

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
