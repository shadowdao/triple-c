"use strict";

// The way to the editor of a system: /editor#SYSTEM. It says what happens until the editor
// answers, and then goes on to its address. Anybody can make a link to here, so nothing is
// installed before a click.
(() => {
  // `LONGEST_CHANGE` elsewhere: opening writes some files on the system first.
  const LONGEST = 60 * 1000;
  const EVERY = 1000;
  // A system that is busy may miss some.
  const MOST_FAILURES = 5;
  // How long this page waits for an editor that is there and does not answer.
  const PATIENCE = 60 * 1000;
  // In MiB. With less, a system may end programs to save itself.
  const LITTLE_MEMORY = 1024;
  const WAITING = "editor";
  const DOES = new Map([
    ["installing", "Installing the editor. This is done once."],
    ["extension", "Installing Claude's extension for the editor."],
    ["starting", "Starting the editor."],
  ]);

  const element = (id) => document.getElementById(id);
  const inMegabytes = (bytes) => Math.round(bytes / 1e6);
  const sentence = (text) => `${text[0].toUpperCase()}${text.slice(1)}${/[.!?]$/.test(text) ? "" : "."}`;

  // Which system, also after signing in, which drops what is behind the address.
  let id = null;
  try {
    id = decodeURIComponent(location.hash.slice(1)) || sessionStorage.getItem(WAITING);
    sessionStorage.setItem(WAITING, id ?? "");
  } catch {
    // Some browsers give no page a storage. Then signing in leads to the systems.
  }
  const path = `/api/systems/${encodeURIComponent(id)}/editor`;
  let isSignedOut = false;
  // Whether this page has had it opened, and with Claude's extension.
  let asked = null;
  // What was not as it should be when it was opened. It is said before the page goes.
  let problems = [];
  // Since when the editor has not answered, if it does not.
  let silentSince = null;
  // What was begun before the last click is dropped.
  let turn = 0;

  // Says this instead of what was there, unless it is that already: it would be read out again.
  let lastSaid = "";
  function say(...texts) {
    element("choices").replaceChildren();
    element("progress").hidden = true;
    if (texts.join("\n") === lastSaid) return;
    lastSaid = texts.join("\n");
    const lines = texts.map((text) => {
      const line = document.createElement("p");
      line.textContent = text;
      return line;
    });
    element("said").replaceChildren(...lines);
  }

  function addChoice(tag, text, className = "button") {
    const choice = document.createElement(tag);
    choice.textContent = text;
    choice.className = className;
    element("choices").append(choice);
    return choice;
  }
  function addBox(title, about) {
    const label = addChoice("label", "", "choice");
    const box = document.createElement("input");
    box.type = "checkbox";
    const words = document.createElement("span");
    for (const [text, className] of [
      [title, "title"],
      [about, "about"],
    ]) {
      const part = document.createElement("span");
      part.textContent = text;
      part.className = className;
      words.append(part, " ");
    }
    label.append(box, words);
    return box;
  }
  function addLink(text, href, className) {
    addChoice("a", text, className).href = href;
  }
  function addHome(className) {
    addLink("Show my systems", "/terminal", className);
  }
  function addButton(text, onClick, className = "primary") {
    const button = addChoice("button", text, className);
    button.type = "button";
    button.addEventListener("click", () => {
      if (isTooSoon(button)) return;
      // It goes.
      element("title").focus();
      onClick();
    });
  }

  // The answer, or null if something was said instead.
  async function ask(method, body) {
    const mine = turn;
    const options = { method, cache: "no-store", signal: AbortSignal.timeout(LONGEST) };
    if (body) Object.assign(options, { headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    let status = 0;
    let answer = null;
    try {
      const response = await fetch(path, options);
      status = response.status;
      answer = await response.json();
    } catch {
      // A proxy may answer with something else.
    }
    if (mine !== turn) return null;
    if (status === 200 || status === 202) return answer;
    if (status === 401) {
      isSignedOut = true;
      say("You are not signed in to Triple-C. Sign in, and the editor opens. A tab that has the editor open already goes on by itself then: do not reload it.");
      addLink("Sign in", "/auth/sign-in?return_to=/editor", "button primary");
      return null;
    }
    if (status === 404) {
      say("There is no such system, or it is not yours.");
      addHome("button primary");
      return null;
    }
    const why = status === 0 ? "the service cannot be reached" : `the service answered ${status}`;
    return { failed: typeof answer?.error === "string" ? answer.error : why, isPassing: status === 0 || status >= 500 };
  }

  function sayWhyNot(why, isBroken = false) {
    say(`The editor cannot be opened now: ${why}${/[.!?]$/.test(why) ? "" : "."}`);
    addButton("Try again", start);
    // Its files can be damaged, which starting it again does not change.
    if (isBroken) addButton("Install it again", () => open({ install_again: true }), "");
    addHome();
  }

  // Once it was not installed: it takes room, and a while.
  function offer({ size, problem, memory, before }, system) {
    if (before) return offerNew(size, problem, memory, system);
    say(
      ...(problem ? [`${sentence(problem)}`] : []),
      `The editor is VS Code in this browser, for the files on ${system}. It is not installed there yet: that takes a download of ${inMegabytes(size)} MB and about 600 MB of its disk.`,
      ...aboutMemory(memory),
    );
    const box = addBox(
      "Install Claude's extension too",
      "It takes about 340 MB more. The Claude in it is not one of the terminals here: it is not in the overview, and sends no notifications. You can also install it later, in the editor.",
    );
    addButton(problem ? "Try again" : "Install the editor", () => open({ extension: box.checked }));
    addHome();
  }
  function offerNew(size, problem, memory, system) {
    say(
      ...(problem ? [sentence(problem)] : []),
      `There is a new version of the editor for ${system}. It takes a download of ${inMegabytes(size)} MB. Your settings and extensions stay, and the version before goes once the new one runs.`,
      ...aboutMemory(memory),
    );
    addButton(problem ? "Try again" : "Install the new version", () => open());
    addHome();
  }

  // It is there, with whatever runs in its terminals, so nothing here ends it by itself.
  function wait() {
    silentSince ??= Date.now();
    if (Date.now() - silentSince < PATIENCE) {
      say("The editor does not answer at the moment: the system may be busy. This page waits, and goes on by itself once it answers.");
      return true;
    }
    say(
      "The editor still does not answer.",
      "You can go on waiting, or end it and start it anew. That ends the programs in its terminals, also a Claude that works there. What was typed and not saved is in its open tabs only: do not reload them.",
    );
    addButton("Go on waiting", () => {
      silentSince = null;
      say("One moment.");
      follow();
    });
    addButton("End it and start anew", () => open({ end_first: true }), "");
    addHome();
    return false;
  }

  const aboutMemory = (memory) =>
    memory !== null && memory < LITTLE_MEMORY
      ? [`This system has only ${memory} MB of memory left, and the editor needs 400 to 1000 MB. If there is too little, the system ends programs, which can be a Claude that works.`]
      : [];

  async function open({ extension = false, ...how } = {}) {
    turn += 1;
    asked = { extension };
    silentSince = null;
    say(DOES.get("starting"));
    const answer = await ask("POST", { extension, ...how });
    if (!answer) return;
    if (answer.failed) return sayWhyNot(answer.failed);
    const { git_problem, ssh_key_problem, backend_problem, settings_problem } = answer;
    problems = [git_problem, ssh_key_problem, backend_problem, settings_problem].filter(Boolean).map(sentence);
    follow();
  }

  function goOn(address) {
    say("One moment.");
    // As a click on "Open" does at a port. This page is not one to go back to.
    location.replace(`${address}/.triple-c/open`);
  }

  async function follow() {
    const mine = (turn += 1);
    for (let failures = 0; ; ) {
      const answer = await ask("GET");
      if (!answer) return;
      if (answer.failed) {
        failures += 1;
        if (!answer.isPassing || failures > MOST_FAILURES) return sayWhyNot(answer.failed);
      } else {
        failures = 0;
        if (!show(answer)) return;
      }
      await new Promise((resolve) => setTimeout(resolve, EVERY));
      if (mine !== turn) return;
    }
  }

  // Shows how it is, and gives whether that will change by itself.
  function show({ allowed, reason, address, editor, system }) {
    if (!allowed) {
      say(sentence(reason));
      addHome("button primary");
      return false;
    }
    if (editor.state === "running" && address) {
      if (asked?.extension && editor.extension_failed) {
        problems.push("Claude's extension could not be installed. You can install it in the editor, under Extensions.");
      }
      if (problems.length === 0) {
        goOn(address);
        return false;
      }
      say("The editor runs.", ...problems);
      addButton("Go on to the editor", () => goOn(address));
      return false;
    }
    if (editor.state === "silent") return wait();
    silentSince = null;
    if (DOES.has(editor.state)) {
      say(DOES.get(editor.state));
      const progress = element("progress");
      progress.hidden = editor.state !== "installing";
      progress.max = editor.size;
      progress.value = Math.min(editor.bytes ?? 0, editor.size);
      return true;
    }
    if (!editor.installed) {
      offer(editor, system);
      return false;
    }
    if (asked) {
      sayWhyNot(editor.problem ?? "it has ended", editor.is_broken);
      return false;
    }
    // One that runs without an address was opened by somebody who had the system before.
    const about = editor.state === "running" ? [] : aboutMemory(editor.memory);
    if (about.length > 0) {
      say(...about);
      addButton("Start the editor", () => open());
      addHome();
      return false;
    }
    open();
    return false;
  }

  function start() {
    isSignedOut = false;
    asked = null;
    silentSince = null;
    problems = [];
    if (!id) {
      say("There is no editor to open here. Choose “Open editor” at one of your systems.");
      return addHome("button primary");
    }
    say("One moment.");
    return follow();
  }

  // Signed in again in another tab: this one goes on when somebody looks at it.
  function lookAgain() {
    if (isSignedOut && !document.hidden) start();
  }
  element("choices").addEventListener("submit", (event) => event.preventDefault());
  document.addEventListener("visibilitychange", lookAgain);
  window.addEventListener("focus", lookAgain);
  window.addEventListener("hashchange", () => location.reload());
  window.addEventListener("pageshow", ({ persisted }) => persisted && start());
  start();
})();
