// In the pages of the services, and only there: passes on what the page says to the
// extension when somebody opens a sign-in. It reads nothing of the page.

(() => {
  const NAME = "triple-c-sign-in";
  // From before an update: that one reaches nobody any more.
  globalThis.leavePage?.();

  const say = (message) => window.postMessage({ from: NAME, ...message }, location.origin);

  async function hear({ source, origin, data }) {
    // Not a frame in the page, nor whoever has opened it.
    if (source !== window || origin !== location.origin || data?.to !== NAME) return;
    // The permission is for the host with all its ports, and this one may have been
    // removed meanwhile. Version 1.1 had only one.
    const { services, service } = await chrome.storage.local.get(["services", "service"]);
    if (!(services ?? [service]).includes(origin)) return;
    const { kind, id, end, state } = data;
    if (kind === "hello") say({ kind: "here", version: chrome.runtime.getManifest().version });
    if (kind === "close") await chrome.runtime.sendMessage({ kind });
    if (kind === "expect") {
      const answer = await chrome.runtime.sendMessage({ kind, end, state });
      say({ kind: "expected", id, isExpected: answer?.isExpected === true, isBlocked: answer?.isBlocked === true });
    }
  }

  // It may be updated or removed while the page is open. Then the page gets no
  // answer, and goes on without it.
  const listen = (event) => void hear(event).catch(() => {});
  window.addEventListener("message", listen);
  // One that this page has opened is not brought after all.
  const pass = ({ kind, service, port }) => {
    if (kind === "blocked" && service === location.origin) say({ kind, port });
  };
  chrome.runtime.onMessage.addListener(pass);
  globalThis.leavePage = () => {
    window.removeEventListener("message", listen);
    // Not possible any more after an update, and not needed then.
    chrome.runtime?.onMessage?.removeListener(pass);
  };
  // The page may have asked before this was there.
  listen({ source: window, origin: location.origin, data: { to: NAME, kind: "hello" } });
})();
