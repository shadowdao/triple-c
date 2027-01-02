"use strict";

// What every page for signed-in users has at its top: who is signed in, and
// signing out. What the provider says about a user is put into the page as text
// only, never as HTML. In a function, because the scripts of a page share their
// names.
(() => {
  const account = document.getElementById("account");

  // The part of the browser extension for this browser, by its name in /api/me.
  // Not for a phone or a tablet, where it was not tried.
  function kindOfBrowser() {
    const { userAgent } = navigator;
    if (/Android|Mobile/.test(userAgent)) return null;
    if (/Firefox\//.test(userAgent)) return "firefox";
    return /Chrome\//.test(userAgent) ? "chromium" : null;
  }

  // Where to get the browser extension, once that is known. Null if the service
  // does not say, or there is none for this browser.
  let tellExtension;
  const extension = new Promise((resolve) => (tellExtension = resolve));

  // Whether the computers of backends can be woken here. Not either as long as it is not
  // known, which can be for ever: what somebody starts does not wait for it.
  globalThis.isWakingSetUp = false;
  // The same for what can be said later, once it is known.
  let tellWaking;
  globalThis.canWakeBackends = new Promise((resolve) => (tellWaking = resolve));

  // Says it in `place`, after `text`. Otherwise `place` stays empty.
  globalThis.offerExtension = async (place, text = "") => {
    const address = await extension;
    if (!address) return;
    const addLink = (words, href) => {
      const link = document.createElement("a");
      link.textContent = words;
      link.href = href;
      // Something may be typed here, or a terminal attached.
      link.target = "_blank";
      place.append(link);
    };
    place.append(text);
    addLink("Get the browser extension", address);
    place.append(" ");
    addLink("What it does with your data", "/extension/privacy");
  };

  // The title of the tab, and before it how many agents somebody should look at.
  let title = document.title.replace(/ - Triple-C$/, "");
  let count = 0;
  // And before that a sign, while a microphone is open.
  let sign = "";
  const showTitle = () => (document.title = `${sign}${count > 0 ? `(${count}) ` : ""}${title} - Triple-C`);
  globalThis.setTitleSign = (now) => {
    sign = now;
    showTitle();
  };
  globalThis.setTitle = (now) => {
    title = now;
    showTitle();
  };
  globalThis.setTitleCount = (now) => {
    if (now === count) return;
    count = now;
    showTitle();
  };

  // How many notes of the user's agents wait to be published or not: beside the name,
  // since nobody opens the menu to look for them, and in it.
  globalThis.setProposals = (count) => {
    const link = account.querySelector('[href="/terminal#memory"]');
    if (!link) return;
    link.textContent = "Memory";
    const name = document.getElementById("who");
    name.parentElement.querySelector(".waiting")?.remove();
    if (count === 0) return;
    link.textContent = `Memory (${count} ${count === 1 ? "proposal" : "proposals"})`;
    const sign = document.createElement("span");
    sign.className = "waiting";
    const words = document.createElement("span");
    words.className = "unheard";
    words.textContent = count === 1 ? " proposal for a team" : " proposals for a team";
    sign.append(String(count), words);
    name.after(sign);
  };

  async function showAccount() {
    try {
      const response = await fetch("/api/me", { cache: "no-store" });
      // The page itself says so.
      if (response.status === 401) return;
      if (!response.ok) throw new Error(`/api/me answered ${response.status}`);
      whose ??= response.headers.get("x-account");
      const me = await response.json();
      document.getElementById("who").textContent = me.label;
      if (me.is_admin) addAdminLink();
      setProposals(me.proposals);
      tellExtension(me.extension[kindOfBrowser()]);
      isWakingSetUp = me.wakes_backends === true;
      tellWaking(isWakingSetUp);
    } catch (error) {
      // Signing out must be possible all the same.
      document.getElementById("who").textContent = "Account";
      console.error(error);
    }
    account.hidden = false;
  }

  // Only spares others a page that is not for them: the API decides.
  function addAdminLink() {
    const links = document.querySelector(".top nav");
    if (!links || links.querySelector('[href="/admin"]')) return;
    const link = document.createElement("a");
    link.href = "/admin";
    link.textContent = "Admin";
    links.append(link);
  }

  // A click that was meant for what was there before does not count: another page
  // can lie in front of this one, and be gone at the first click of two. So this
  // is how long the page has to be in front, and a question to be there. A click
  // that comes sooner begins that time again, or the fourth or fifth of a quick
  // row would count.
  const TOO_SOON = 500;
  const LONGEST_HINT = 10 * 1000;
  // Since when somebody can see this page and use it.
  let inFrontSince = Infinity;
  // Since when the mouse has been seen on the page. Whoever clicks into it from another
  // window brings it to the front with that click, however long it was there to be seen.
  // But nothing lay over it where the mouse moved. One move is not enough: a browser also
  // tells of one when a window over the page closes and the mouse rests.
  let mouseSince = Infinity;
  let mouseAt = "";
  // What was last pressed, and whether the last click was one of the mouse: not one of a key, nor
  // the second of a double click. Not every browser says that of the click itself.
  let pressedWith = "";
  let isByMouse = false;
  let lastTooSoon = -Infinity;
  let hint = null;
  let hintEnds = 0;

  function look() {
    inFrontSince = !document.hidden && document.hasFocus() ? performance.now() : Infinity;
  }
  look();
  for (const kind of ["focus", "blur"]) window.addEventListener(kind, look);
  document.addEventListener("visibilitychange", look);

  // Another window may have come in front of it, or the mouse is elsewhere.
  const forgetMouse = () => {
    mouseSince = Infinity;
    mouseAt = "";
  };
  window.addEventListener("blur", forgetMouse);
  document.addEventListener("visibilitychange", forgetMouse);
  document.documentElement.addEventListener("pointerleave", forgetMouse);
  window.addEventListener("pointermove", ({ pointerType, screenX, screenY }) => {
    if (pointerType !== "mouse") return;
    const at = `${screenX} ${screenY}`;
    if (mouseAt && at !== mouseAt && mouseSince === Infinity) mouseSince = performance.now();
    mouseAt = at;
  }, { capture: true, passive: true });
  window.addEventListener("pointerdown", ({ pointerType }) => (pressedWith = pointerType), { capture: true, passive: true });

  function isEarly(since) {
    // By now it is in front, also if the browser did not say so.
    if (inFrontSince === Infinity) look();
    const now = performance.now();
    // A form is sent by the click on its button.
    const isClick = ["click", "submit"].includes(globalThis.event?.type);
    const seenSince = isClick && isByMouse ? Math.min(inFrontSince, mouseSince) : inFrontSince;
    if (now - Math.max(seenSince, lastTooSoon, since) >= TOO_SOON) return false;
    lastTooSoon = now;
    return true;
  }

  function dropHint() {
    clearTimeout(hintEnds);
    hint?.remove();
  }
  // Before the button hears of the click, which may bring the next hint. A row
  // of clicks can also begin beside the buttons that ask.
  document.addEventListener("click", ({ detail }) => {
    isByMouse = detail === 1 && pressedWith === "mouse";
    dropHint();
    isEarly(-Infinity);
  }, true);
  document.addEventListener("keydown", dropHint, true);

  // For the first line of whatever changes something at one click on `button`,
  // or the key for it. Then the click is dropped, and that is said: one that
  // only waited would do in the end what nobody meant. `since` is when the
  // question was asked that the button answers.
  globalThis.isTooSoon = (button, since = -Infinity) => {
    if (!isEarly(since)) return false;
    dropHint();
    hint = document.createElement("p");
    hint.className = "too-soon";
    hint.role = "alert";
    // Whoever is impatient has to know that more clicks do not help.
    hint.textContent =
      "That click came too soon, so nothing was done. Clicking on quickly does not help. Wait a moment, then click once.";
    // Over the page, which must not move under the next click, and not over the
    // button. Nothing outside of an open question is seen or heard.
    const { top, bottom } = button.getBoundingClientRect();
    hint.dataset.at = top + bottom > innerHeight ? "top" : "bottom";
    (button.closest("dialog") ?? document.body).append(hint);
    hintEnds = setTimeout(dropHint, LONGEST_HINT);
    return true;
  };

  // Whoever signs out is told nothing more in this browser. The service sends
  // nothing by then, also if the session was over before: it knows the browser by its
  // cookie. Without that only this ends it.
  const LONGEST_END = 3000;
  async function endNotifications() {
    const registration = await navigator.serviceWorker?.getRegistration();
    if (!registration) return;
    for (const one of await registration.getNotifications()) one.close();
    const subscription = await registration.pushManager?.getSubscription();
    if (subscription && !(await subscription.unsubscribe())) await registration.unregister();
  }

  // The other tabs of this browser forget what is hidden in their fields, and the page
  // goes on: whatever else was typed there may be copied.
  const tabs = new BroadcastChannel("signed-out");
  tabs.onmessage = () => {
    forgetFiles();
    window.dispatchEvent(new Event("signedout"));
  };

  // What `files.js` and `uploads.js` keep in this tab has names of files and folders in it.
  // It is forgotten when somebody signs out, and written only here. An answer can come after that
  // to what was asked before: only one to a later question shows that somebody is signed in again.
  // A browser may let a page keep nothing, or have no room: then nothing is remembered, and all the
  // rest goes on, above all signing out. For the other scripts too.
  const ifItCan = (globalThis.ifItCan = (act) => {
    try {
      return act();
    } catch {
      return null;
    }
  });
  let outs = 0;
  let isKept = true;
  globalThis.fileNames = {
    // For `allow`, once the answer is there.
    asking: () => outs,
    allow: (asked) => {
      if (asked === outs) isKept = true;
    },
    keep: (key, text) =>
      ifItCan(() => {
        if (text === null) sessionStorage.removeItem(key);
        else if (isKept) sessionStorage.setItem(key, text);
      }),
  };
  // When somebody signed out last in this browser, for a tab that nobody could tell.
  const LAST_OUT = "signed-out";
  const lastOut = () => ifItCan(() => localStorage.getItem(LAST_OUT));
  function forgetFiles() {
    outs += 1;
    isKept = false;
    ifItCan(() => {
      for (const key of Object.keys(sessionStorage)) {
        if (key.startsWith("uploads:") || key.startsWith("files:")) sessionStorage.removeItem(key);
      }
      sessionStorage.setItem(LAST_OUT, lastOut());
    });
  }
  const outBefore = lastOut();
  if (outBefore !== null && ifItCan(() => sessionStorage.getItem(LAST_OUT)) !== outBefore) {
    forgetFiles();
    isKept = true;
  }
  const outsBefore = outs;
  // The browser can bring a page back from its memory as it was, with all that was shown.
  window.addEventListener("pageshow", ({ persisted }) => {
    if (!persisted || (outs === outsBefore && lastOut() === outBefore)) return;
    forgetFiles();
    document.documentElement.style.visibility = "hidden";
    globalThis.dropDrafts?.();
    location.reload();
  });

  const button = document.getElementById("sign-out");

  async function signOut() {
    const status = document.getElementById("sign-out-status");
    button.disabled = true;
    status.textContent = "";
    try {
      const response = await fetch("/api/sign-out", { method: "POST" });
      // 401: the session was over already.
      if (!response.ok && response.status !== 401) {
        throw new Error(`/api/sign-out answered ${response.status}`);
      }
      // Nobody waits with an open microphone until the page is gone.
      globalThis.endCall?.();
      ifItCan(() => localStorage.setItem(LAST_OUT, String(Date.now())));
      tabs.postMessage("");
      // What `port.js` keeps in this tab for whoever signs in.
      ifItCan(() => sessionStorage.removeItem("port"));
      forgetFiles();
      const isLate = new Promise((resolve) => setTimeout(resolve, LONGEST_END));
      await Promise.race([endNotifications().catch(console.error), isLate]);
      // The session is over, so the browser must not ask whether to stay.
      globalThis.dropDrafts?.();
      location.assign("/#signed-out");
    } catch (error) {
      button.disabled = false;
      status.textContent = "You are still signed in: signing out failed. Try again.";
      // A question before it has closed this.
      account.open = true;
      console.error(error);
    }
  }

  button.addEventListener("click", () => {
    if (isTooSoon(button)) return;
    // First, while there is a session to save with. Not every page has forms.
    if (globalThis.mayLeave) mayLeave(signOut);
    else signOut();
  });
  account.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || !account.open) return;
    account.open = false;
    account.querySelector("summary").focus();
  });
  // Also when a terminal takes the focus.
  for (const kind of ["pointerdown", "focusin"]) {
    document.addEventListener(kind, ({ target }) => {
      if (!account.contains(target)) account.open = false;
    });
  }
  // What it leads to may be a part of this page.
  account.addEventListener("click", ({ target }) => {
    if (target.closest("a")) account.open = false;
  });

  // Emergencies: what somebody has to know before their terminals end, on every page.
  const LOOK_EVERY = 60 * 1000;
  // How often it is looked at whether somebody who was signed out is back. That asks nothing.
  const SIGNED_IN_AGAIN = 2000;
  const TO_DO = new Set(["waits", "updating", "being_made", "half_way_back", "off", "not_connected", "locked"]);
  let notice = null;
  let noticeSays = "[]";
  let nextLook = 0;
  let isLooking = false;
  // Whose this page is, by the first answer that says so. Somebody else can sign in in another
  // tab, and their emergencies are not for this page. Not every page has `asMyself`.
  let whose = null;

  function atTime(time) {
    const at = new Date(time);
    const isToday = at.toDateString() === new Date().toDateString();
    return at.toLocaleString([], isToday ? { timeStyle: "short" } : { dateStyle: "medium", timeStyle: "short" });
  }

  function addLine(place, className, ...parts) {
    const line = document.createElement("p");
    line.className = className;
    line.append(...parts);
    place.append(line);
  }

  // The names as links to their settings, where "Update now" is.
  function linksTo(systems) {
    return systems.flatMap(({ id, name }, index) => {
      const link = document.createElement("a");
      link.href = `/terminal#system=${encodeURIComponent(id)}`;
      link.textContent = name;
      return index === 0 ? [link] : [", ", link];
    });
  }

  function addEmergency(place, { reason, starts_at, has_begun, systems }) {
    const part = document.createElement("div");
    place.append(part);
    const at = atTime(starts_at);
    addLine(part, "title", has_begun ? "Urgent updates: some of your systems are closed until they are installed" : `Urgent updates from ${at} on`);
    addLine(part, "reason", `An administrator writes: ${reason}`);
    // No update can begin there, whatever is waited for.
    const halfWay = systems.filter(({ state }) => state === "half_way_back");
    systems = systems.filter(({ state }) => state !== "half_way_back");
    if (halfWay.length > 0) addLine(part, "", "Going back to a snapshot was cut off here, so there can be no update. Once an administrator has looked at it, go back again in the settings: ", ...linksTo(halfWay), ".");
    if (systems.length === 0) return;
    if (!has_begun) {
      addLine(part, "", `From ${at} on nobody gets into these systems until their updates are installed, and all terminals in them end: `, ...linksTo(systems), ".");
      addLine(part, "", "Save your work before that. This cannot be put off. If you want it done sooner, use “Update now” in the settings of the system.");
      return;
    }
    const off = systems.filter(({ state }) => state === "off");
    const others = systems.filter(({ state }) => state !== "off");
    if (others.length > 0) addLine(part, "", "The updates are installed by themselves, and you get in again once that is done: ", ...linksTo(others), ".");
    if (off.length > 0) addLine(part, "", "Switched off, and updated once you start them: ", ...linksTo(off), ".");
  }

  function showEmergencies(all) {
    const open = all
      .map((one) => ({ ...one, systems: one.systems.filter(({ state }) => TO_DO.has(state)) }))
      .filter(({ systems }) => systems.length > 0);
    // Or it would be read out again each minute, and come back once it was closed.
    const says = JSON.stringify(open);
    if (says === noticeSays) return;
    noticeSays = says;
    if (!notice) {
      notice = document.createElement("div");
      notice.id = "emergency";
      const text = document.createElement("div");
      text.role = "status";
      const close = document.createElement("button");
      close.type = "button";
      close.textContent = "Close";
      // Only above a terminal, whose first lines it covers.
      close.addEventListener("click", () => {
        notice.dataset.isSeen = "yes";
        document.querySelector("#terminal textarea")?.focus();
      });
      notice.append(text, close);
      document.querySelector("main").prepend(notice);
    }
    delete notice.dataset.isSeen;
    const text = notice.firstChild;
    const focused = text.contains(document.activeElement) ? document.activeElement.href : null;
    text.replaceChildren();
    for (const one of open) addEmergency(text, one);
    notice.hidden = open.length === 0;
    if (!focused) return;
    const instead = [...text.querySelectorAll("a")].find(({ href }) => href === focused);
    (instead ?? document.getElementById("title"))?.focus();
  }

  // It does not count as use of the session. Nothing is said if it cannot be asked: the
  // page itself says that the service is away, or that somebody is signed out.
  async function lookForEmergencies() {
    clearTimeout(nextLook);
    if (document.hidden || isLooking) return;
    let wait = LOOK_EVERY;
    // Nothing is asked while the user is signed out, and soon after that.
    if (document.getElementById("sign-in")?.hidden === false) {
      nextLook = setTimeout(lookForEmergencies, SIGNED_IN_AGAIN);
      return;
    }
    isLooking = true;
    try {
      const headers = whose ? { "x-account": whose } : {};
      const response = await fetch("/api/emergencies", { cache: "no-store", headers, signal: AbortSignal.timeout(LOOK_EVERY) });
      // Until somebody comes back to the page.
      if (response.status === 401) wait = null;
      if (response.ok) {
        whose ??= response.headers.get("x-account");
        const all = await response.json();
        showEmergencies(all);
        // What it says is another thing from then on.
        for (const { starts_at, has_begun } of all) {
          const left = new Date(starts_at) - Date.now();
          if (!has_begun && left > 0) wait = Math.min(wait, left + 1000);
        }
      }
    } catch {
      // The next time.
    }
    isLooking = false;
    if (wait !== null) nextLook = setTimeout(lookForEmergencies, wait);
  }
  document.addEventListener("visibilitychange", lookForEmergencies);

  const offer = document.createElement("p");
  offer.className = "extension";
  account.querySelector(".menu").prepend(offer);
  offerExtension(offer);
  account.dataset.isReady = "yes";
  showAccount();
  lookForEmergencies();
})();
