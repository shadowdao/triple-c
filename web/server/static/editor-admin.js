"use strict";

// Who may use the editor, in the part #settings of the page for admins. The helpers of
// admin.js, manage.js and teams.js are used here.

const EDITOR_RULES = "/api/admin/editor";
const editorRuleOf = (group) => `${EDITOR_RULES}/groups?group=${encodeURIComponent(group)}`;

// Adds it below what is there. Returns what shows it as it is later.
function addEditorRules(place) {
  const part = addPart(place, "Editor", [
    "People can open VS Code in their browser for the files of a system. It is installed on the system the first time.",
    "Where web ports are off there is no editor either. A change counts within 10 seconds, also for an editor that is open.",
  ]);
  const setRule = (button, doing, failed, method, path, body) =>
    once(button, doing, problem, failed, () => changeAsAdmin(method, path, body), lookAgain);
  const show = addArea(part, (area, { has_ports, everybody, groups }) => {
    area.className = "fields";
    if (!has_ports) {
      added(area, "p", "Nobody has it yet: it needs addresses for web ports. Set TCW_PORTS_DOMAIN of this service, as “Set up web ports” in its README.md says.", "why");
    }
    const { allowed, version } = everybody;
    added(area, "p", allowed ? "Everybody may use it, except where a group may not." : "Nobody may use it, except where a group may.");
    const all = addKeyed(area, `${allowed ? "Forbid" : "Allow"} the editor for everybody`, "wraps", "editor-all", async () => {
      const body = { allowed: !allowed, version };
      if (await setRule(all, "Saving", "This rule was not changed", "PUT", `${EDITOR_RULES}/everybody`, body)) lookAgain();
    });
    const rows = added(area, "ul", "", "rows");
    rows.role = "list";
    rows.hidden = groups.length === 0;
    for (const { group, name, allowed, version } of groups) {
      const called = groupInWords({ group, name });
      const row = added(rows, "li", "", "row");
      const words = added(row, "div", "");
      added(words, "span", called, "title");
      added(words, "span", `Its members may ${allowed ? "" : "not "}use the editor.`, "seen");
      const actions = added(row, "div", "", "actions");
      const turn = addKeyed(actions, allowed ? "Forbid it" : "Allow it", "", `editor:${group}`, async () => {
        const body = { allowed: !allowed, version };
        if (await setRule(turn, "Saving", "This rule was not changed", "PUT", editorRuleOf(group), body)) lookAgain();
      });
      turn.ariaLabel = `${allowed ? "Forbid" : "Allow"} the editor for ${called}`;
      const remove = addKeyed(actions, "Remove", "", `editor-remove:${group}`, async () => {
        if (await setRule(remove, "Removing", "This rule was not removed", "DELETE", editorRuleOf(group), { version })) lookAgain();
      });
      remove.ariaLabel = `Remove the rule for the editor of ${called}`;
    }
  });
  const problem = addProblem(part);

  // Not drawn anew, or what is chosen would be lost.
  const form = added(part, "form", "", "fields");
  const pair = addPair(form);
  const group = addGroupChoice(pair, {
    about: "What is set for groups counts for their members instead of what is set for everybody. Who is in several may use it only if all of them allow it.",
    whyNot: ({ editor }) => (editor ? "This group has a rule already: change it above." : ""),
  });
  const members = addField(added(pair, "div", ""), "Its members", "select");
  added(members, "option", "may not use the editor").value = "no";
  added(members, "option", "may use the editor").value = "yes";
  const add = added(form, "button", "Add this rule");
  let none = null;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(add)) return;
    const body = { allowed: members.value === "yes", version: none };
    if (!(await setRule(add, "Adding", "This rule was not added", "PUT", editorRuleOf(group.value()), body))) return;
    group.choose("");
    lookAgain();
  });
  drafts.push(() => form.isConnected && group.value() !== "");

  return ({ rules, known }) => {
    none = rules.version_of_none;
    show(rules);
    group.show(known);
  };
}
