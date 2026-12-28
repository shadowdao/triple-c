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
function setForGroup({ limits, voice, backend_rule, editor, team, manages }) {
  return [
    limits && "limits",
    voice && "rule for voice",
    backend_rule && "rule for backends",
    editor && "rule for the editor",
    team !== null && `team ${team}`,
    manages.length > 0 && `manager of ${inARow(manages)}`,
  ].filter(Boolean);
}

const groupInTheList = (one) => {
  const who = one.people > 0 ? inPeople(one.people) : one.blocked > 0 ? "only blocked people" : "nobody yet";
  return `${groupInWords(one)} – ${[who, ...setForGroup(one)].join(", ")}`;
};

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
    // A slip that nobody sees otherwise.
    const near = known ? [] : groups.filter((one) => one.group.trim().toLowerCase() === group.trim().toLowerCase());
    if (near.length > 0) return putText(said, `${inARow(near.map((one) => one.group))} is known, and differs only in capital letters or spaces.`);
    const had = known?.people > 0 ? `${inPeople(known.people)} had it at the last sign-in.` : known?.blocked > 0 ? "Only people who are blocked have it." : STRANGE_GROUP;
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
  const found = await askAll("/api/teams", KNOWN_GROUPS, "/api/backends", "/api/secrets", "/api/notes/numbers", "/api/users");
  if (!found) return null;
  const [teams, groups, backends, secrets, numbers, users] = found;
  const of = (all, id) => all.filter(({ team_id }) => team_id === id).length;
  const has = ({ id }) => {
    const { notes = 0, deleted = 0 } = numbers.teams.find((one) => one.id === id) ?? {};
    return { backends: of(backends, id), variables: of(secrets, id), notes: notes + deleted, deleted };
  };
  // Who is blocked gets nothing.
  const people = users.filter(({ blocked }) => !blocked);
  return { groups, people, teams: teams.map((team) => ({ ...team, has: has(team) })) };
}

const several = (number, word) => number > 0 && `${number} ${word}${number === 1 ? "" : "s"}`;

function whatItHas({ backends, variables, notes, deleted }) {
  const all = [several(backends, "backend"), several(variables, "variable"), several(notes, "note")].filter(Boolean);
  return { all, inWords: `${inARow(all)}${deleted > 0 ? `, ${deleted} of them deleted but still kept` : ""}` };
}

const MANAGERS_DO = "Managers add, change and remove the team's variables, which reach the terminals of its members, and its backends on Ollama Cloud.";

// How many people have the group `other` and not the group `one`, who that is in words, and
// how many of them get nothing shared until they sign in again.
function onlyIn(other, one, people) {
  if (other === null) return [0, "", 0];
  const those = people.filter(({ groups }) => groups.includes(other) && !groups.includes(one));
  return [those.length, `whoever has the group ${other}${one === null ? "" : ` and not ${one}`}`, those.filter((user) => !user.gets_shared).length];
}

// What members of the group `next` get instead of those of `group`, which is null for a new
// team, that has nothing yet.
function newMembersInWords(group, next, has, people) {
  const { backends = 0, variables = 0, notes = 0 } = has ?? {};
  const shared = [several(backends, "backend"), several(variables, "variable")].filter(Boolean);
  const all = [shared.length > 0 && `${inARow(shared)} for new terminals`, notes > 0 && `${several(notes, "note")} at once`].filter(Boolean);
  const what = all.length > 0 ? all.join(", and ") : "whatever the team has later";
  const [gain, whoGains, late] = onlyIn(next, group, people);
  const [lose, whoLoses] = onlyIn(group, next, people);
  const more = [
    late > 0 && `${late} of them ${late === 1 ? "has" : "have"} to sign in again first: the last time was more than 7 days ago.`,
    all.length > 0 && "What they have read cannot be taken back.",
    backends > 0 && "Rules may still keep a backend from them.",
  ].filter(Boolean);
  return [
    gain === 0
      ? `Nobody gets anything by it now. Whoever has the group ${next} and signs in later gets ${what}.`
      : `${inPeople(gain)} ${gain === 1 ? "gets" : "get"} ${[`${what}: ${whoGains}.`, ...more].join(" ")}`,
    lose > 0 && `${inPeople(lose)} ${lose === 1 ? "loses" : "lose"} the same: ${whoLoses}.`,
  ].filter(Boolean);
}

// Administrators can manage each team, whatever their groups, and are not counted.
function newManagersInWords(group, next, people) {
  const others = people.filter(({ is_admin }) => !is_admin);
  const [gain, whoGains] = onlyIn(next, group, others);
  const [lose, whoLoses] = onlyIn(group, next, others);
  const later = `Nobody can manage the team by it now. Whoever has the group ${next} and signs in later can.`;
  return [
    next !== null && `${gain === 0 ? later : `${inPeople(gain)} can then manage the team: ${whoGains}, besides administrators.`} ${MANAGERS_DO}`,
    lose > 0 && `${inPeople(lose)} can no longer manage it: ${whoLoses}, besides administrators.`,
  ].filter(Boolean);
}

// A group with what it is called and how many people have it.
function groupWithPeople(group, groups) {
  const known = groups.find((one) => one.group === group) ?? { group, name: null, people: 0, blocked: 0 };
  const none = known.blocked > 0 ? "only blocked people" : "which nobody had when they last signed in";
  return `group ${groupInWords(known)}, ${known.people > 0 ? inPeople(known.people) : none}`;
}

// Who has the group and gets nothing shared, as long as they do not sign in.
function lateInWords(group, groups) {
  const { people, recent } = groups.find((one) => one.group === group) ?? { people: 0, recent: 0 };
  const late = people - recent;
  if (late === 0) return "";
  return ` ${late} of them ${late === 1 ? "has" : "have"} not signed in within the last 7 days, and ${late === 1 ? "gets" : "get"} nothing of the team until then.`;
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
  added(words, "p", `Its members: ${groupWithPeople(oidc_group, groups)}.${lateInWords(oidc_group, groups)}`, "seen");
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
  const FAILED = "The team was not saved";
  const draw = (place, first, mine) => {
    const holder = added(place, "div", "");
    let follow = () => {};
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
      const addSaid = () => {
        const said = added(part, "p", "", "why");
        said.role = "status";
        return said;
      };
      const ofMembers = addSaid();
      const managers = addGroupChoice(part, {
        title: "Group of its managers",
        about: "They need not be members, and can use nothing of the team's by managing it.",
        nobody: "Nobody, only administrators",
      });
      const ofManagers = addSaid();
      addWhoseGroups(part);
      for (const [choice, group] of [
        [members, was?.oidc_group ?? ""],
        [managers, was?.manager_group ?? null],
      ]) {
        choice.show(found.groups);
        choice.choose(group);
      }
      // What it has and who is in which group, which others change while the form is open.
      let latest = found;
      const isAsSeen = ({ teams }) => teams.find((team) => team.id === id)?.version === was.version;
      // What a change of the groups means, for the form and for the question before it.
      const changes = () => {
        const [group, manager] = [was?.oidc_group ?? null, was?.manager_group ?? null];
        const has = latest.teams.find((team) => team.id === id)?.has;
        return {
          members: ["", group].includes(members.value()) ? [] : newMembersInWords(group, members.value(), has, latest.people),
          managers: ["", manager].includes(managers.value()) ? [] : newManagersInWords(manager, managers.value(), latest.people),
        };
      };
      const sayChanges = () => {
        const now = changes();
        putText(ofMembers, now.members.join(" "));
        putText(ofManagers, now.managers.join(" "));
      };
      form.addEventListener("input", sayChanges);
      follow = (now) => {
        // Of a team that somebody else has changed, saving says so.
        if (was && !isAsSeen(now)) return;
        latest = now;
        sayChanges();
      };
      const askFirst = async (submit) => {
        const isAsked = () => Object.values(changes()).flat().length > 0;
        if (!was || !isAsked()) return submit();
        const read = async () => {
          const now = await loadTeams();
          if (now && !isAsSeen(now)) throw isOther();
          if (now) follow(now);
          return now;
        };
        // The button is busy meanwhile, so nothing is saved or asked twice.
        const isRead = await once(button, "Looking", problem, FAILED, read, (error) => offerSaved(error, problem, onOther));
        if (!isRead || listing !== mine || !form.isConnected) return;
        // What was entered may be another thing by now.
        if (!isAsked()) return submit();
        const now = changes();
        const texts = [...now.members, ...now.managers];
        // Refresh may have the focus, and is busy too.
        if (document.activeElement.ariaDisabled === "true") button.focus();
        confirmFirst({
          title: now.members.length > 0 ? `Give ${was.name} another group?` : `Change who manages ${was.name}?`,
          texts,
          action: "Save it",
          doing: "Saving",
          run: () => {
            document.querySelector("dialog[open]").close();
            // It goes on beside the form, which has what was entered.
            submit();
            return null;
          },
        });
      };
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
      const { button, done, problem } = addSave(form, title, save, FAILED, () => go("#teams", true), (error, problem) => offerSaved(error, problem, onOther), askFirst);
      end.append(problem, done, button);
      watch(form, entered(form));
      return button;
    };
    addForm(first);
    return (found) => follow(found);
  };
  return showView(id === "new" ? "New team" : "Team", "#teams", loadTeams, draw);
}
