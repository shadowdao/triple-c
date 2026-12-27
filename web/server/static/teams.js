"use strict";

// Groups of the sign-in, and the teams that an admin makes of them. The choice of a group is
// the same wherever one is needed. As in the other scripts, all that comes from the service
// is put into the page as text only. This one uses what admin.js has.

const KNOWN_GROUPS = "/api/admin/groups";
const WHOSE_GROUPS =
  "Listed are the groups that people had when they last signed in, and those that something is set for here. The sign-in provider does not tell Triple-C which others it has.";
const STRANGE_GROUP = "Nobody had this group when they last signed in. Look whether it is written as the provider writes it.";
const ANOTHER_GROUP = "another";
const NO_GROUP = "none";
const MOST_IN_A_GROUP = 256;

const inPeople = (number) => (number === 1 ? "1 person" : `${number} people`);

// What is there for a group already. The teams are named, since one is often called otherwise.
function setForGroup({ limits, voice, backend_rule, team, manages }) {
  return [
    limits && "limits",
    voice && "rule for voice",
    backend_rule && "rule for backends",
    team !== null && `team ${team}`,
    manages.length > 0 && `manager of ${inARow(manages)}`,
  ].filter(Boolean);
}

const groupInTheList = (one) => `${groupInWords(one)} – ${[one.people === 0 ? "nobody yet" : inPeople(one.people), ...setForGroup(one)].join(", ")}`;

// A choice of a group in `place`: a list of those that are known, and a field for another.
// `whyNot` says of a known one why it cannot be taken here, or nothing. `nobody` is what it
// is called if no group is one of the choices. It is empty until `show` gets the groups.
function addGroupChoice(place, { title = "Group", about = "", nobody = null, whyNot = () => "" } = {}) {
  const cell = added(place, "div", "", "group-choice");
  const select = addField(cell, title, "select", about);
  select.required = true;
  const other = added(cell, "div", "");
  other.hidden = true;
  const input = addField(other, `${title}, as the provider writes it`, "input", "Compared exactly, with capital letters and spaces.");
  Object.assign(input, { autocomplete: "off", spellcheck: false, pattern: ".*\\S.*", title: "Not only spaces", maxLength: MOST_IN_A_GROUP, disabled: true, required: true });
  const said = added(cell, "p", "", "seen");
  said.role = "status";
  let groups = [];

  const valueOf = (group) => `group:${group}`;
  const value = () => {
    if (select.value === ANOTHER_GROUP) return input.value;
    if (select.value === NO_GROUP) return null;
    return select.value.slice(valueOf("").length);
  };
  const isOther = () => select.value === ANOTHER_GROUP;
  const say = () => {
    other.hidden = !isOther();
    input.disabled = !isOther();
    const group = value();
    const known = groups.find((one) => one.group === group);
    const refused = known ? whyNot(known) : "";
    (isOther() ? input : select).setCustomValidity(refused);
    (isOther() ? select : input).setCustomValidity("");
    if (!group) return putText(said, "");
    if (refused) return putText(said, refused);
    const had = known?.people > 0 ? `${inPeople(known.people)} had it at the last sign-in.` : STRANGE_GROUP;
    const set = known ? setForGroup(known) : [];
    putText(said, set.length > 0 ? `${had} Set already: ${inARow(set)}.` : had);
  };
  select.addEventListener("change", say);
  input.addEventListener("input", say);

  let last = null;
  const fill = (wanted) => {
    select.replaceChildren();
    const add = (value, text) => {
      const option = added(select, "option", text);
      option.value = value;
      return option;
    };
    add("", "Choose a group");
    if (nobody !== null) add(NO_GROUP, nobody);
    for (const one of groups) add(valueOf(one.group), groupInTheList(one)).disabled = whyNot(one) !== "";
    add(ANOTHER_GROUP, "Another group …");
    select.value = wanted;
    // It has gone from the list meanwhile. What was chosen stays.
    if (select.value !== wanted) {
      select.value = ANOTHER_GROUP;
      input.value = wanted.slice(valueOf("").length);
    }
  };
  const show = (now) => {
    // A list that is open would close.
    if (JSON.stringify(now) === last) return;
    last = JSON.stringify(now);
    groups = now;
    fill(select.value);
    say();
  };
  const choose = (group) => {
    const isKnown = groups.some((one) => one.group === group);
    select.value = group === null ? NO_GROUP : isKnown ? valueOf(group) : group === "" ? "" : ANOTHER_GROUP;
    input.value = isOther() ? group : "";
    say();
  };
  return { select, value, show, choose };
}

function addWhoseGroups(place) {
  added(place, "p", WHOSE_GROUPS, "hint");
}

// Teams

const ABOUT_TEAMS = [
  "A team is a name for a group of the sign-in. It can have backends, variables and notes that only its members get.",
  "Whoever has the group is in the team: there is no list of members here. Who is added to the group is in the team after signing in again.",
];

// The teams, each with how much belongs to it.
async function loadTeams() {
  const found = await askAll("/api/teams", KNOWN_GROUPS, "/api/backends", "/api/secrets", "/api/notes/numbers");
  if (!found) return null;
  const [teams, groups, backends, secrets, numbers] = found;
  const of = (all, id) => all.filter(({ team_id }) => team_id === id).length;
  const has = ({ id }) => {
    const { notes = 0, deleted = 0 } = numbers.teams.find((one) => one.id === id) ?? {};
    return { backends: of(backends, id), variables: of(secrets, id), notes: notes + deleted, deleted };
  };
  return { groups, teams: teams.map((team) => ({ ...team, has: has(team) })) };
}

function whatItHas({ backends, variables, notes, deleted }) {
  const several = (number, word) => number > 0 && `${number} ${word}${number === 1 ? "" : "s"}`;
  const all = [several(backends, "backend"), several(variables, "variable"), several(notes, "note")].filter(Boolean);
  return { all, inWords: `${inARow(all)}${deleted > 0 ? `, ${deleted} of them deleted but still kept` : ""}` };
}

// A group with what it is called and how many people have it.
function groupWithPeople(group, groups) {
  const known = groups.find((one) => one.group === group) ?? { group, name: null, people: 0 };
  return `group ${groupInWords(known)}, ${known.people > 0 ? inPeople(known.people) : "which nobody had when they last signed in"}`;
}

function showTeams() {
  const draw = (place) => {
    const part = addPart(place, "Teams", ABOUT_TEAMS);
    const show = addArea(part, (area, teams, groups) => {
      area.className = "fields";
      if (teams.length === 0) added(area, "p", "There are no teams.", "none");
      const rows = added(area, "ul", "", "rows");
      for (const team of teams) addTeamRow(rows, team, groups);
      const link = added(area, "a", "Make a team", "button");
      link.href = "#team=new";
      link.dataset.key = "new";
    });
    return ({ teams, groups }) => show(teams, groups);
  };
  return showView("Teams", "#teams", loadTeams, draw);
}

function addTeamRow(rows, team, groups) {
  const { id, name, oidc_group, manager_group, has } = team;
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", name, "title");
  added(words, "p", `Its members: ${groupWithPeople(oidc_group, groups)}.`, "seen");
  const managers = manager_group === null ? "Only administrators manage it." : `Managed by ${groupWithPeople(manager_group, groups)}, and by administrators.`;
  added(words, "p", managers, "seen");
  const { all, inWords } = whatItHas(has);
  added(words, "p", all.length > 0 ? `It has ${inWords}.` : "It has no backends, variables or notes.", "seen");
  const problem = addProblem(words);
  const actions = added(row, "div", "", "actions");
  const link = added(actions, "a", "Change", "button");
  link.href = `#team=${encodeURIComponent(id)}`;
  link.ariaLabel = `Change ${name}`;
  link.dataset.key = `change:${id}`;
  const remove = addKeyed(actions, "Remove", "", `remove:${id}`, () => (all.length > 0 ? sayWhatIsLeft(problem, has) : removeTeam(team)));
  remove.ariaLabel = `Remove ${name}`;
}

// The service deletes no team that has something, and so does nobody by one press here.
function sayWhatIsLeft(place, { backends, variables, notes }) {
  place.replaceChildren("It cannot be removed as long as it has something: nothing is deleted together with a team. Remove first its ");
  const ways = [
    [backends, "backends", "#backends"],
    [variables, "variables", "#variables"],
    [notes, "notes", "#memory"],
  ].filter(([number]) => number > 0);
  for (const [at, [, text, hash]] of ways.entries()) {
    if (at > 0) place.append(at === ways.length - 1 ? " and " : ", ");
    added(place, "a", text).href = hash;
  }
  place.append(".");
}

function removeTeam(seen) {
  confirmFirst({
    title: `Remove the team ${seen.name}?`,
    texts: [
      "It has no backends, variables or notes, so none are lost.",
      "The group stays as it is at the sign-in provider, and so do limits and rules for it.",
    ],
    action: "Remove it",
    doing: "Removing",
    run: async () => {
      try {
        return await changeAsAdmin("DELETE", `/api/teams/${encodeURIComponent(seen.id)}`, { version: seen.version });
      } catch (error) {
        if (isGone(error)) return true;
        if (error.status !== 409) throw error;
        // The list behind the question is to say the same.
        await lookAgain();
        const now = current?.found.teams.find(({ id }) => id === seen.id);
        if (!now) return true;
        const { all, inWords } = whatItHas(now.has);
        const isMany = now.has.backends + now.has.variables + now.has.notes > 1;
        const words = all.length > 0 ? `it has ${inWords} now, which ${isMany ? "have" : "has"} to be removed first` : `${CHANGED}. It is now "${now.name}"`;
        seen = now;
        throw Object.assign(new Error(words), { isOther: true });
      }
    },
  });
}

function showTeam(id) {
  const draw = (place, first, mine) => {
    const holder = added(place, "div", "");
    const addForm = (found) => {
      holder.replaceChildren();
      const was = found.teams.find((team) => team.id === id);
      if (!was && id !== "new") {
        added(holder, "p", "There is no such team.", "gone");
        added(holder, "a", "Show the teams", "button primary").href = "#teams";
        return element("title");
      }
      entitle(was?.name ?? "New team");
      const form = added(holder, "form", "", "parts");
      const part = addPart(form, "Team", ABOUT_TEAMS);
      const name = addInput(part, "Name", was?.name, "What people see. No two teams have the same.", { maxLength: 100, pattern: ".*\\S.*", title: "Not only spaces" });
      const whyNot = ({ team }) => (team !== null && team !== was?.name ? `It is the group of the team "${team}" already. Each team has a group of its own.` : "");
      const members = addGroupChoice(part, { title: "Group of its members", about: "They can use its backends and variables, and read and write its notes.", whyNot });
      const loses = added(part, "p", "", "why");
      loses.role = "status";
      const managers = addGroupChoice(part, {
        title: "Group of its managers",
        about: "They can also change its backends and variables. They need not be members, and get nothing of the team's by managing it.",
        nobody: "Nobody, only administrators",
      });
      addWhoseGroups(part);
      for (const [choice, group] of [
        [members, was?.oidc_group ?? ""],
        [managers, was?.manager_group ?? null],
      ]) {
        choice.show(found.groups);
        choice.choose(group);
      }
      form.addEventListener("input", () => {
        const isOther = was && ![was.oidc_group, ""].includes(members.value());
        putText(loses, isOther ? `Whoever has only the group ${was.oidc_group} is then not in the team any more, and gets nothing of it for new terminals.` : "");
      });
      const save = async () => {
        const body = { name: name.value, oidc_group: members.value(), manager_group: managers.value() };
        if (!was) return changeAsAdmin("POST", "/api/teams", body);
        try {
          return await changeAsAdmin("PUT", `/api/teams/${encodeURIComponent(id)}`, { ...body, version: was.version });
        } catch (error) {
          if (error.status !== 409 && !isGone(error)) throw error;
          // It is also refused if another team has the name or the group.
          const now = (await askAdmin("/api/teams").catch(() => null))?.find((team) => team.id === id);
          if (now && now.version === was.version) throw error;
          throw isOther();
        }
      };
      const onOther = async () => {
        const isNew = await lookAgain();
        if (listing === mine && isNew) addForm(current.found).focus();
      };
      const title = was ? "Save team" : "Make the team";
      const end = added(form, "div", "", "end");
      const { button, done, problem } = addSave(form, title, save, "The team was not saved", () => go("#teams", true), (error, problem) => offerSaved(error, problem, onOther));
      end.append(problem, done, button);
      watch(form, entered(form));
      return button;
    };
    addForm(first);
    return () => {};
  };
  return showView(id === "new" ? "New team" : "Team", "#teams", loadTeams, draw);
}
