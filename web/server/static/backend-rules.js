"use strict";

// Only these backends, for admins: what people may open Claude Code with. As in the other
// scripts, all that comes from the service is put into the page as text only. This one uses
// what admin.js has.

const NOT_PREVENTED = [
  "It is a rule for what Triple-C gives to terminals. It counts when a backend is chosen, when a terminal is opened, and each time a terminal gets new access to AWS.",
  "It does not stop somebody who wants to get around it. Everybody is in charge of their own system: they can start claude in a shell with a login or key of their own, sign in to another account inside Claude Code, or use another program.",
  "Variables that have other uses too, such as HTTPS_PROXY, NODE_EXTRA_CA_CERTS, CLAUDE_CONFIG_DIR or CLAUDE_CODE_CUSTOM_OAUTH_URL, reach terminals as before, whoever saved them. They can send Claude Code through another server, or give it another login.",
  "To stop that too, limit the network of the systems: let them reach this service, the addresses of the allowed backends and what the work needs, and not api.anthropic.com, claude.ai, platform.claude.com or other providers.",
  "Terminals that are open keep what they have until they are ended. Access to Amazon Bedrock ends within the hour.",
];
const HOW_RULES_ADD_UP =
  "Rules for everybody and for groups count together: one of them is enough to allow a backend, and all of them have to allow the rest. A user's own rule takes the place of all others.";
const MOST_RULES_SAID = 5;
// What a rule says beside the shared backends, as the service calls it.
const REST_OF_A_RULE = [
  ["own_backends", "Backends of their own", "Those that people add themselves, with servers and keys of their own.", "their own backends"],
  [
    "own_keys",
    "Keys of their own",
    "An Anthropic key, an AWS credential for Bedrock or a variable that leads Claude Code elsewhere, if people have saved it themselves, or a team's manager for the team. What an administrator has shared reaches them in any case.",
    "their own keys",
  ],
  [
    "claude_login",
    "Claude with a login of their own",
    "Claude Code opens with Claude although Triple-C gives it no key, and people sign in there with their own account.",
    "their own login at Claude",
  ],
];

// What the question before a backend is removed says of the rules that name it.
function rulesOf({ id }, { rules }) {
  const named = rules.filter(({ backends }) => backends.includes(id)).map((rule) => whomInWords(rule, []));
  if (named.length === 0) return "";
  const some = named.length > MOST_RULES_SAID ? [...named.slice(0, MOST_RULES_SAID - 1), `${named.length - MOST_RULES_SAID + 1} more`] : named;
  const [rule, it] = named.length === 1 ? ["rule", "names it. Whoever it is"] : ["rules", "name it. Whoever they are"];
  return `The ${rule} for ${inARow(some)} ${it} for may have nothing left then to open Claude Code with.`;
}

async function loadBackendRules() {
  const [found, asked] = await Promise.all([loadSharedBackends(), askAll("/api/backend-rules", "/api/users")]);
  if (!found || !asked) return null;
  const [rules, users] = asked;
  const shared = found.backends.filter(({ scope }) => scope !== "user");
  return {
    ...rules,
    shared,
    teams: found.teams.map(({ id, name }) => ({ id, name })),
    users: users.map(({ id, label, email }) => ({ id, label, email })),
  };
}

// Whom a rule is for, as the address of the service and that of its page have it.
function whomOf({ group, user }) {
  if (group !== null) return `group=${encodeURIComponent(group)}`;
  return user === null ? "everybody" : `user=${encodeURIComponent(user)}`;
}

function whomInWords(rule, users) {
  if (rule.group !== null) return `group ${groupInWords(rule)}`;
  if (rule.user === null) return "everybody";
  return userInWords(users.find(({ id }) => id === rule.user) ?? { label: rule.label ?? rule.user });
}

function ruleInWords(rule, shared) {
  const names = shared.filter(({ id }) => rule.backends.includes(id)).map(({ name }) => name);
  const rest = (isAllowed) => REST_OF_A_RULE.filter(([field]) => rule[field] === isAllowed).map(([, , , words]) => words);
  const allowed = [...names, ...rest(true)];
  const not = rest(false);
  return `${allowed.length > 0 ? `Allows ${inARow(allowed)}` : "Allows nothing"}.${not.length > 0 ? ` Not ${inARow(not)}.` : ""}`;
}

// On the page of the backends: whether there are rules, and the way to them.
function addWayToRules(place) {
  const part = addPart(place, "Only these backends", "What people may open Claude Code with, if not everything.");
  const words = added(part, "p", "", "seen");
  added(part, "a", "Show the rules", "button").href = "#backend-rules";
  return ({ rules }) => {
    putText(words, rules.length === 0 ? "This is off: nobody is limited." : `This is on: there ${rules.length === 1 ? "is 1 rule" : `are ${rules.length} rules`}.`);
  };
}

function addNotPrevented(place) {
  const part = addPart(place, "What this does not prevent", "So that nobody relies on more than there is.");
  // Names of variables are longer than a small screen is wide.
  part.classList.add("backend");
  for (const text of NOT_PREVENTED) added(part, "p", text);
}

function showBackendRules() {
  const goTo = (whom) => mayLeave(() => go(`#backend-rule=${encodeURIComponent(whom)}`));
  const draw = (place) => {
    const part = addPart(place, "Rules", [
      "What people may open Claude Code with. Without a rule everybody can use what there is for them, and what they add themselves.",
      HOW_RULES_ADD_UP,
    ]);
    const showRows = addArea(part, (area, rules, shared, users) => {
      area.className = "fields";
      if (rules.length === 0) added(area, "p", "There is no rule, so nobody is limited.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const rule of rules) {
        const [whom, name] = [whomOf(rule), whomInWords(rule, users)];
        const row = added(rows, "li", "", "row");
        const words = added(row, "div", "");
        added(words, "span", rule.user === null ? name[0].toUpperCase() + name.slice(1) : name, "title");
        added(words, "p", ruleInWords(rule, shared), "seen");
        const actions = added(row, "div", "", "actions");
        const link = added(actions, "a", "Change", "button");
        link.href = `#backend-rule=${encodeURIComponent(whom)}`;
        link.ariaLabel = `Change the rule for ${name}`;
        link.dataset.key = `change:${whom}`;
        const remove = addKeyed(actions, "Remove", "", `remove:${whom}`, () => removeBackendRule(rule, name));
        remove.ariaLabel = `Remove the rule for ${name}`;
      }
    });
    const ofAll = addPart(place, "For everybody", "For administrators too, so also for you.");
    const showOfAll = addArea(ofAll, (area, isThere) => {
      area.className = "fields";
      if (isThere) added(area, "p", "There is one already: see above.", "none");
      else addKeyed(area, "Make a rule", "", "everybody", () => goTo("everybody")).ariaLabel = "Make a rule for everybody";
    });
    const ofGroup = addPart(place, "For a group", [
      "For the members of a group of the sign-in. Who is added to a group has its rule after signing in again.",
    ]);
    // Not drawn anew, or what is typed would be lost.
    const form = added(ofGroup, "form", "", "fields");
    const label = added(form, "label", "", "field");
    added(label, "span", "Group", "title");
    const group = element("group").content.firstElementChild.cloneNode();
    const hint = "Exactly as the sign-in provider writes it. Those that users have are suggested.";
    Object.assign(group, { required: true, spellcheck: false, pattern: ".*\\S.*", title: "Not only spaces", ariaDescription: hint });
    label.append(group);
    added(form, "p", hint, "hint");
    const suggestions = added(form, "datalist", "");
    suggestions.id = "known-groups";
    added(form, "button", "Make a rule").ariaLabel = "Make a rule for this group";
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      goTo(`group=${encodeURIComponent(group.value)}`);
    });
    const ofUser = addPart(place, "For one user", "Instead of all other rules, for an exception.");
    const showUsers = addArea(ofUser, (area, users) => {
      area.className = "fields";
      if (users.length === 0) added(area, "p", "All users have a rule of their own.", "none");
      if (users.length === 0) return;
      const select = addField(area, "User", "select");
      for (const user of users) added(select, "option", userInWords(user)).value = user.id;
      select.dataset.key = "user";
      const make = addKeyed(area, "Make a rule", "", "set", () => goTo(`user=${encodeURIComponent(select.value)}`));
      make.ariaLabel = "Make a rule for this user";
    });
    addNotPrevented(place);
    return ({ rules, shared, users, known_groups }) => {
      showRows(rules, shared, users);
      showOfAll(rules.some((rule) => whomOf(rule) === "everybody"));
      showUsers(users.filter(({ id }) => !rules.some(({ user }) => user === id)));
      suggestions.replaceChildren();
      const has = new Set(rules.map((rule) => rule.group));
      for (const known of known_groups) if (!has.has(known)) added(suggestions, "option", "").value = known;
    };
  };
  return showView("Only these backends", "#backends", loadBackendRules, draw);
}

function removeBackendRule(seen, name) {
  const whom = whomOf(seen);
  confirmFirst({
    title: `Remove the rule for ${name}?`,
    texts: ["Other rules that are for them count from then on. If there are none, they can use everything again that is there for them, and what they add themselves."],
    action: "Remove it",
    doing: "Removing",
    run: async () => {
      try {
        return await changeAsAdmin("DELETE", `/api/backend-rules?${whom}`, { version: seen.version });
      } catch (error) {
        if (error.status !== 409) throw error;
        // The list behind the question is to say the same.
        await lookAgain();
        const now = current?.found.rules.find((rule) => whomOf(rule) === whom);
        if (!now) return true;
        seen = now;
        const words = `${CHANGED}. It now says: ${ruleInWords(now, current.found.shared)}`;
        throw Object.assign(new Error(words.replace(/\.$/, "")), { isOther: true });
      }
    },
  });
}

// The rule for whom `id` says, which is as `whomOf` writes it.
function showBackendRule(id) {
  let whom, given;
  try {
    whom = decodeURIComponent(id);
    const [kind, value] = whom.split("=");
    given = { group: kind === "group" ? decodeURIComponent(value) : null, user: kind === "user" ? decodeURIComponent(value) : null };
  } catch {
    return go("#backend-rules", true);
  }
  if (whomOf(given) !== whom) return go("#backend-rules", true);
  const draw = (place, first, mine) => {
    if (given.user !== null && !first.users.some((user) => user.id === given.user)) {
      added(place, "p", "There is no such user.", "gone");
      return () => {};
    }
    const holder = added(place, "div", "");
    const addForm = (found) => {
      holder.replaceChildren();
      const { rules, shared, teams, users, known_groups, version_of_none } = found;
      const was = rules.find((rule) => whomOf(rule) === whom);
      const name = whomInWords(was ?? { ...given, name: null, label: null }, users);
      entitle(`Rule for ${name}`);
      const form = added(holder, "form", "", "parts");
      const isStrange = given.group !== null && !known_groups.includes(given.group);
      const list = addPart(form, "Allowed backends", [
        was ? "" : "There is no rule for them yet.",
        "Whoever this is for can use these, if they are there for them at all: those of a team only as its members.",
        "As long as a rule names a team's backend, only an administrator can change more than its name.",
        given.user !== null && "It takes the place of all other rules for this user, also of stricter ones that are made later.",
        whom === "everybody" && "It is for administrators too, so also for you.",
        isStrange && "Nobody had this group when they last signed in. Look whether it is written as the provider writes it.",
      ].filter(Boolean));
      list.role = "group";
      list.ariaLabel = "Allowed backends";
      if (shared.length === 0) added(list, "p", "There are no shared backends yet. Add one first, or this allows none.", "none");
      const chosen = shared.map((backend) => {
        const team = teams.find((one) => one.id === backend.team_id);
        const about = `${backendInWords(backend)} ${backend.team_id ? `For the team ${team?.name ?? "that it is of"}.` : "For everybody."}`;
        const input = addChoice(list, "checkbox", backend.name, about);
        input.checked = was?.backends.includes(backend.id) ?? false;
        return [backend.id, input];
      });
      const more = addPart(form, "What else is allowed", "Whatever is not chosen here does not reach their terminals.");
      more.role = "group";
      more.ariaLabel = "What else is allowed";
      const rest = REST_OF_A_RULE.map(([field, title, about]) => {
        const input = addChoice(more, "checkbox", title, about);
        input.checked = was?.[field] ?? false;
        return [field, input];
      });
      const label =
        given.group === null
          ? null
          : addInput(more, "Name of the group (optional)", was?.name ?? "", NAME_OF_A_GROUP, { required: false, maxLength: 100 });
      const nothing = added(more, "p", "", "why");
      nothing.role = "status";
      const say = () => {
        const isNothing = [...chosen, ...rest].every(([, { checked }]) => !checked);
        putText(nothing, isNothing ? "With this they open Claude Code only with Claude and a key that an administrator has shared with them." : "");
      };
      form.addEventListener("input", say);
      say();
      const save = async () => {
        const body = {
          backends: chosen.filter(([, { checked }]) => checked).map(([one]) => one),
          ...Object.fromEntries(rest.map(([field, { checked }]) => [field, checked])),
          ...(label && { name: label.value.trim() || null }),
          version: was?.version ?? version_of_none,
        };
        try {
          return await changeAsAdmin("PUT", `/api/backend-rules?${whom}`, body);
        } catch (error) {
          throw error.status === 409 ? isOther() : error;
        }
      };
      const onOther = async () => {
        const isNew = await lookAgain();
        if (listing === mine && isNew) addForm(current.found).focus();
      };
      const end = added(form, "div", "", "end");
      const { button, done, problem } = addSave(form, "Save rule", save, "The rule was not saved", () => go("#backend-rules", true), (error, problem) =>
        offerSaved(error, problem, onOther),
      );
      end.append(problem, done, button);
      watch(form, entered(form));
      return button;
    };
    addForm(first);
    addNotPrevented(place);
    return () => {};
  };
  return showView("Rule for backends", "#backends", loadBackendRules, draw);
}
