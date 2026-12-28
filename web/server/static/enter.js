"use strict";

// The service's own page at the address of a port: /.triple-c/enter#CODE/path. It gives the
// code to the service, at this address and in no address, and goes on to the path once this
// browser is let in. What listens on the port is not asked before that.
(() => {
  const LONGEST = 30 * 1000;
  // How long the browser may take to clear what is left here.
  const CLEARING = 3 * 1000;

  // As it came: a code, and a path that nobody may have looked at.
  const given = location.hash.slice(1);
  history.replaceState(null, "", location.pathname);

  // Where to go on, always at this address: what looks like a path can lead to another host.
  function place(path) {
    try {
      const url = new URL(path, location.origin);
      const isHere = path.startsWith("/") && url.origin === location.origin;
      if (isHere && !/^\/\.triple-c(\/|$)/i.test(url.pathname)) return url.href;
    } catch {
      // It is no address.
    }
    return `${location.origin}/`;
  }

  const start = given.indexOf("/");
  const code = start < 0 ? given : given.slice(0, start);
  const next = place(start < 0 ? "/" : given.slice(start));

  function say(text, isOver) {
    document.getElementById("status").textContent = text;
    const again = document.getElementById("again");
    again.hidden = !isOver;
    again.querySelector("a").href = next;
  }

  // An editor leaves a service worker here, with files that it showed. They are nothing that
  // anybody has to come back to: an editor that is open makes both anew. What else a program
  // keeps here stays, and nothing of this may hold up the way in.
  async function clear() {
    const isLate = new Promise((done) => setTimeout(done, CLEARING));
    const workers = async () => {
      const all = await navigator.serviceWorker.getRegistrations();
      await Promise.all(all.map((one) => one.unregister()));
    };
    const files = async () => {
      const names = (await caches.keys()).filter((name) => name.startsWith("vscode-"));
      await Promise.all(names.map((name) => caches.delete(name)));
    };
    await Promise.race([Promise.allSettled([workers(), files()]), isLate]);
  }

  async function enter() {
    say("One moment.", false);
    const cleared = clear();
    let status = 0;
    try {
      const signal = AbortSignal.timeout(LONGEST);
      const options = { method: "POST", body: code, cache: "no-store", signal };
      status = (await fetch("/.triple-c/enter", options)).status;
    } catch {
      // The service cannot be reached.
    }
    // Also if the code is good no more: the page then leads the whole way again, where the
    // service's page sees to it that this does not go on for ever.
    if (status === 204 || status === 401) {
      await cleared;
      return location.replace(next);
    }
    if (status === 429) return say("There were too many attempts from your network. Wait a few minutes.", true);
    say("The service does not answer now, or it is busy.", true);
  }

  document.addEventListener("DOMContentLoaded", enter);
})();
