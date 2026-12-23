"use strict";

// The sign-in page. Somebody who is signed in goes on to their systems.

// Where signing out leads: see shell.js.
const SIGNED_OUT = "#signed-out";

async function show() {
  const status = document.getElementById("status");
  const hasSignedOut = location.hash === SIGNED_OUT;
  // Reloading the page later must not say it again.
  if (hasSignedOut) history.replaceState(null, "", location.pathname);
  try {
    const response = await fetch("/api/me", { cache: "no-store" });
    if (response.status === 401) {
      document.getElementById("signed-out").hidden = false;
      if (hasSignedOut) {
        status.textContent =
          "You are signed out. Your sign-in provider may still remember you and sign you in again without asking.";
      }
      return;
    }
    if (!response.ok) throw new Error(`/api/me answered ${response.status}`);
    location.replace("/terminal");
  } catch (error) {
    status.textContent = "The service cannot be reached. Reload the page to try again.";
    console.error(error);
  }
}

show();
