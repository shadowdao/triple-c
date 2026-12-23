"use strict";

// Shows who is signed in. What the provider says about a user is put into the
// page as text only, never as HTML.
const FIELDS = [
  ["Name", "label"],
  ["Email", "email"],
  ["Admin", "is_admin"],
  ["Groups", "groups"],
  ["ID", "id"],
];

function shown(value) {
  if (Array.isArray(value)) return value.join(", ") || "none";
  if (typeof value === "boolean") return value ? "yes" : "no";
  return value ?? "none";
}

async function show() {
  const status = document.getElementById("status");
  try {
    const response = await fetch("/api/me", { cache: "no-store" });
    if (response.status === 401) {
      document.getElementById("signed-out").hidden = false;
      return;
    }
    if (!response.ok) throw new Error(`/api/me answered ${response.status}`);
    const me = await response.json();
    const list = document.getElementById("me");
    for (const [title, name] of FIELDS) {
      const term = document.createElement("dt");
      term.textContent = title;
      const description = document.createElement("dd");
      description.textContent = shown(me[name]);
      list.append(term, description);
    }
    list.hidden = false;
    document.getElementById("sign-out").hidden = false;
  } catch (error) {
    status.textContent = "The service cannot be reached. Reload the page to try again.";
    console.error(error);
  }
}

async function signOut(event) {
  const button = event.currentTarget;
  button.disabled = true;
  try {
    const response = await fetch("/api/sign-out", { method: "POST" });
    // 401: the session was over already.
    if (!response.ok && response.status !== 401) {
      throw new Error(`/api/sign-out answered ${response.status}`);
    }
    location.reload();
  } catch (error) {
    button.disabled = false;
    document.getElementById("status").textContent =
      "You are still signed in: signing out failed. Try again.";
    console.error(error);
  }
}

document.getElementById("sign-out").addEventListener("click", signOut);
show();
