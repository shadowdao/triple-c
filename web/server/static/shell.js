"use strict";

// What every page for signed-in users has at its top: who is signed in, and
// signing out. What the provider says about a user is put into the page as text
// only, never as HTML. In a function, because the scripts of a page share their
// names.
(() => {
  const FIELDS = [
    ["Name", "label"],
    ["Email", "email"],
    ["Admin", "is_admin"],
    ["Groups", "groups"],
    ["ID", "id"],
  ];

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

  function shown(value) {
    if (Array.isArray(value)) return value.join(", ") || "none";
    if (typeof value === "boolean") return value ? "yes" : "no";
    return value ?? "none";
  }

  async function showAccount() {
    try {
      const response = await fetch("/api/me", { cache: "no-store" });
      // The page itself says so.
      if (response.status === 401) return;
      if (!response.ok) throw new Error(`/api/me answered ${response.status}`);
      const me = await response.json();
      for (const [title, name] of FIELDS) {
        const term = document.createElement("dt");
        term.textContent = title;
        const description = document.createElement("dd");
        description.textContent = shown(me[name]);
        document.getElementById("me").append(term, description);
      }
      document.getElementById("who").textContent = shown(me.label);
      if (me.is_admin) addAdminLink();
      tellExtension(me.extension[kindOfBrowser()]);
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
  const offer = document.createElement("p");
  offer.className = "extension";
  document.getElementById("me").after(offer);
  offerExtension(offer);
  account.dataset.isReady = "yes";
  showAccount();
})();
