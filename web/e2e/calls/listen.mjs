// A browser that calls as a page does, with call-echo's signal in place of its microphone: right
// before the page's worklet, where the way that is measured begins. A file as the microphone of
// Chromium itself has gaps. The page is that of a terminal, or that of the trial.
// Usage: node listen.mjs PAGE SIGNAL SESSIONS SECONDS
//
// It says lines of JSON: `on` once the page says that the sound is on, and after each session
// all that probe.js found, with what the page itself knows.

import { readFile } from "node:fs/promises";
import { chromium } from "playwright-core";

const [page_, signal, sessions, seconds] = process.argv.slice(2);
const say = (what) => process.stdout.write(`${JSON.stringify(what)}\n`);
const probe = await readFile(new URL("probe.js", import.meta.url), "utf8");
const wave = (await readFile(signal)).toString("base64");
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM || undefined,
  args: ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream", "--autoplay-policy=no-user-gesture-required"],
});
try {
  for (let n = 0; n < Number(sessions); n++) {
    // The page itself lets no worklet run that is not the service's, as probe.js would be.
    const context = await browser.newContext({ bypassCSP: true });
    const page = await context.newPage();
    page.on("pageerror", (error) => say({ error: error.message }));
    await page.addInitScript(({ probe, wave }) => {
      globalThis.found = [];
      // The page would end the call when it goes, and PulseAudio with it, which Claude's stand-in has
      // open already before the next page comes.
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (what) {
        if (what !== '{"type":"end"}') send.call(this, what);
      };
      const add = AudioWorklet.prototype.addModule;
      let context;
      const Real = AudioContext;
      globalThis.AudioContext = class extends Real { constructor(options) { super(options); context = this; } };
      AudioWorklet.prototype.addModule = async function (url) {
        const text = await (await fetch(url)).text();
        await add.call(this, URL.createObjectURL(new Blob([probe, "\n", text], { type: "text/javascript" })));
        const node = new AudioWorkletNode(context, "probe");
        node.port.onmessage = ({ data }) => found.push(data);
        node.connect(context.destination);
      };
      AudioContext.prototype.createMediaStreamSource = function () {
        const samples = new Int16Array(Uint8Array.from(atob(wave), (one) => one.charCodeAt(0)).buffer.slice(44));
        const buffer = this.createBuffer(1, samples.length, 48000);
        buffer.copyToChannel(Float32Array.from(samples, (one) => one / 32768), 0);
        const source = new AudioBufferSourceNode(this, { buffer, loop: true });
        source.start();
        return source;
      };
      addEventListener("DOMContentLoaded", () => {
        const state = document.getElementById("call-says") ?? document.getElementById("state");
        // The page of a terminal says so once the sound is there, and then what to do.
        const isOn = () => /^(Connected|Waiting for Claude|In a call)/.test(state.textContent);
        new MutationObserver(() => { if (isOn()) globalThis.onAt ??= Date.now(); }).observe(state, { childList: true, characterData: true, subtree: true });
        globalThis.numbersOf = () => {
          if (globalThis.numbers) return numbers;
          const { ways, unsent, heard: { held, gaps, cuts, worked } } = calling;
          const sorted = [...ways].sort((a, b) => a - b);
          return { way: sorted[sorted.length >> 1], worst: sorted.at(-1), held, gaps, cuts, worked, unsent };
        };
        globalThis.says = () => state.textContent;
        globalThis.hasFailed = () => { const start = document.getElementById("start"); return start ? !start.hidden : /Try again|Close/.test(document.getElementById("call-actions").textContent); };
      });
    }, { probe, wave });
    await page.goto(page_);
    if (await page.$("#start")) await page.click("#start");
    else {
      const press = page.locator("#call");
      await press.waitFor();
      await page.evaluate(() => localStorage.setItem("call-told-enter", pageOf));
      // A press that comes at once does not count.
      await page.waitForTimeout(1000);
      await press.click();
    }
    await page.waitForFunction(() => globalThis.onAt || hasFailed(), null, { timeout: 60_000, polling: 20 }).catch(async () => { throw new Error(`the page says: ${await page.evaluate(() => says())}`); });
    const on = await page.evaluate(() => globalThis.onAt);
    if (!on) throw new Error(await page.evaluate(() => says()));
    say({ on });
    await new Promise((resolve) => setTimeout(resolve, 1000 * Number(seconds)));
    say(await page.evaluate(() => ({ on: onAt, found, state: says(), numbers: numbersOf() })));
    await context.close();
    // The program there sees that it is gone, before the next one comes.
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
} finally {
  await browser.close();
}
