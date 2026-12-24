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
    } catch (error) {
      // Signing out must be possible all the same.
      document.getElementById("who").textContent = "Account";
      console.error(error);
    }
    account.hidden = false;
  }

  async function signOut(event) {
    const button = event.currentTarget;
    const status = document.getElementById("sign-out-status");
    button.disabled = true;
    status.textContent = "";
    try {
      const response = await fetch("/api/sign-out", { method: "POST" });
      // 401: the session was over already.
      if (!response.ok && response.status !== 401) {
        throw new Error(`/api/sign-out answered ${response.status}`);
      }
      location.assign("/#signed-out");
    } catch (error) {
      button.disabled = false;
      status.textContent = "You are still signed in: signing out failed. Try again.";
      console.error(error);
    }
  }

  document.getElementById("sign-out").addEventListener("click", signOut);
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
  account.dataset.isReady = "yes";
  showAccount();
})();
