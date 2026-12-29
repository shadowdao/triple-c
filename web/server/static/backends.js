"use strict";

// Backends: where Claude Code gets its answers from, if not from Claude. Their
// lists and forms, for the pages of systems and for admins, and the choice of
// one for a system or a terminal. As in the other scripts, all that comes from
// the service is put into the page as text only.

const KINDS_OF_BACKENDS = new Map([
  ["ollama_cloud", ["Ollama Cloud", "Models that Ollama runs on the internet. It needs a key of an account there."]],
  ["ollama", ["Ollama", "A server that you or somebody you trust runs."]],
  [
    "compatible",
    [
      "LiteLLM or a similar server",
      "Any server that speaks the Anthropic API. One that speaks only OpenAI's does not work.",
    ],
  ],
  ["bedrock", ["Amazon Bedrock", "Claude from Amazon Web Services (AWS), paid through an account there."]],
]);
// Said where they apply.
const SHARED_KEY =
  "Everybody who can use this can read its key on their systems. A LiteLLM key with a budget is safer to share.";
const UNENCRYPTED = "The key and all prompts travel unencrypted to this address.";
const LOOKS_PRIVATE = "This address looks private. Systems reach it only if an admin allows it for the platform.";
const NO_WAKING =
  "Triple-C cannot wake its computer: an administrator has not set that up here.";
const IS_GONE =
  "It was removed, an administrator does not allow it, or you cannot use it at the moment. Claude Code does not open with it: choose another. If you last signed in more than 7 days ago, signing in again may help.";
const NOT_ALLOWED = "An administrator does not allow it at the moment, so no terminal opens Claude Code with it.";
const NO_OWN_BACKENDS =
  "An administrator does not allow backends of your own at the moment. You keep those you have, and no terminal gets them.";
const NO_OWN_LOGIN =
  "An administrator does not allow Claude with a login of your own. Claude Code opens with it only if Triple-C gives it a key.";
const IS_IN_A_RULE =
  "A rule of an administrator names this backend. As long as it does, only an administrator can change more than its name.";
const IS_FIXED = "Only an administrator can change it while a rule names this backend.";
// Said before it is removed. The page for administrators says which rules.
const isNamed = ({ is_in_a_rule }) =>
  is_in_a_rule ? "A rule of an administrator names it. Whoever it is for may have nothing left then to open Claude Code with." : "";
const FOR_AN_HOUR = "Terminals that are open lose access within an hour";
// Said to whoever chooses one on Bedrock, who may never have seen its form.
const ownLogin = (region) =>
  `If you have an AWS login of your own on this system: claude that is started in a shell uses that login, in your account and at your cost. So does Claude Code in its own terminal if the program that gets access for it is killed, for example because memory is short. ${otherRegion(region)}`;
const otherRegion = (region) =>
  `And aws commands with that login go to ${region}, whatever ~/.aws/config says, unless they name another with --region.`;
// In a shell or a set-up that went without its backend.
const ANY_LOGIN = "it uses whatever login is on the system";
// What the service takes.
const MOST_IN_A_NAME = 100;
const MOST_IN_A_MODEL = 200;

function backendInWords({ kind, address, region, model, small_model }) {
  const [title] = KINDS_OF_BACKENDS.get(kind) ?? [kind];
  const where = { ollama_cloud: "", bedrock: ` in ${region}` }[kind] ?? ` at ${address}`;
  return `${title}${where}, model ${model}${small_model ? `, smaller model ${small_model}` : ""}.`;
}

function howItSignsIn({ kind, has_key }) {
  if (has_key) return "With a key.";
  return kind === "bedrock" ? "With the AWS role of this service." : "Without a key.";
}

const warningsOf = ({ is_plain, is_private }) =>
  [is_plain && UNENCRYPTED, is_private && LOOKS_PRIVATE].filter(Boolean).join(" ");

// What can be seen of a backend.
const seenOf = ({ kind, name, address, model, small_model, role_arn, mac_address, has_key }) =>
  JSON.stringify([kind, name, address, model, small_model, role_arn, mac_address, has_key]);

function putText(place, text) {
  // Or it would be read out again.
  if (place.textContent !== text) place.textContent = text;
}

// Lists

// The backends that the user can use or manage, and for whom they may add some.
// `askFor` asks the service.
async function loadBackends(askFor = ask) {
  const paths = ["/api/backends", "/api/teams", "/api/me", "/api/me/backend-rule"];
  const found = await Promise.all(paths.map((path) => askFor(path)));
  if (found.includes(null)) return null;
  const [backends, teams, { id, is_admin }, rule] = found;
  return { backends, teams: teams.filter(({ can_manage }) => can_manage), isAdmin: is_admin, me: id, rule };
}

// For whom there can be backends on this page: the one for admins has all that
// are shared, and the other one the user's own and those of teams.
function placesOf({ teams, isAdmin }, isForAdmins) {
  const ofTeams = teams.map(({ id, name }) => ({
    key: id,
    title: `For the team ${name}`,
    whom: `for the team ${name}`,
    about: "For its members.",
    none: "The team has none.",
    more: { scope: "team", team_id: id },
    isShared: true,
    isCloudOnly: !isAdmin,
  }));
  const own = {
    key: "own",
    title: "Your own",
    whom: "of your own",
    about: "Only you can use them, on your systems.",
    none: "You have none of your own.",
    more: { scope: "user" },
  };
  const everybody = {
    key: "everybody",
    title: "For everybody",
    whom: "for everybody",
    about: "For all who may sign in.",
    none: "There are none for everybody.",
    more: { scope: "global" },
    isShared: true,
  };
  if (isForAdmins) return [everybody, ...ofTeams];
  // Admins have those of all teams on their own page.
  return isAdmin ? [own] : [own, ...ofTeams];
}

const isIn = ({ more }, { scope, team_id }) => more.scope === scope && (more.team_id ?? null) === team_id;

// Draws the lists, and returns what shows them as they are later. `aboutRules` says what a
// backend and all that was found mean for whoever a rule is for. `addWay` adds to a row who may
// use the backend.
function addBackends(place, isForAdmins, askFor, changeFor, aboutRules = isNamed, addWay = () => {}) {
  added(
    place,
    "p",
    "A backend is where Claude Code on a system gets its answers from, instead of from Claude. It is chosen for each system, or for one terminal.",
    "gone",
  );
  return addArea(place, (area, found) => {
    for (const where of placesOf(found, isForAdmins)) {
      const part = addPart(area, where.title, where.about);
      const isForbidden = where.key === "own" && !found.rule.own_backends;
      if (isForbidden) added(part, "p", NO_OWN_BACKENDS, "why");
      const backends = found.backends.filter((backend) => isIn(where, backend));
      if (backends.length === 0) added(part, "p", where.none, "none");
      const rows = added(part, "ul", "", "rows");
      for (const backend of backends) addWay(addBackendRow(rows, backend, where, askFor, changeFor, aboutRules(backend, found), isForAdmins), backend);
      const link = added(part, "a", "Add a backend", "button");
      link.href = `#new-backend=${where.key}`;
      link.ariaLabel = `Add a backend ${where.whom}`;
      link.dataset.key = `add:${where.key}`;
    }
    if (!isForAdmins && found.isAdmin) {
      const hint = added(area, "p", "Those for everybody and for teams are on ", "hint");
      added(hint, "a", "the page for administrators").href = "/admin#backends";
      hint.append(".");
    }
  });
}

// Gives the places for words and for buttons.
function addBackendRow(rows, backend, where, askFor, changeFor, ofRules, isForAdmins) {
  const { id, name, can_use, is_allowed, can_manage } = backend;
  const row = added(rows, "li", "", "row");
  const words = added(row, "div", "");
  added(words, "span", name, "title");
  added(words, "p", `${backendInWords(backend)} ${howItSignsIn(backend)}`, "seen");
  const warnings = warningsOf(backend);
  if (warnings) added(words, "p", warnings, "why");
  // The service says so of whoever asks, which for admins says nothing of the others.
  if (!is_allowed && !isForAdmins) added(words, "p", NOT_ALLOWED, "seen");
  else if (!can_use) added(words, "p", "You cannot use it yourself at the moment.", "seen");
  if (!can_manage) {
    added(words, "p", "Only an administrator can change it.", "seen");
    return { words, actions: row };
  }
  const actions = added(row, "div", "", "actions");
  const link = added(actions, "a", "Change", "button");
  link.href = `#backend=${encodeURIComponent(id)}`;
  link.ariaLabel = `Change ${name}`;
  link.dataset.key = `change:${id}`;
  const remove = addKeyed(actions, "Remove", "", `remove:${id}`, () =>
    removeBackend(backend, where, askFor, changeFor, ofRules),
  );
  remove.ariaLabel = `Remove ${name}`;
  return { words, actions };
}

const MEANWHILE = "it was changed meanwhile, in another window, by an earlier try or by somebody else";
// Said after what it is now, if that is no other than it was.
const PERHAPS_THE_KEY = "What is seen of it is the same, so it may be the key";

// Asks before a backend is removed. `seen` is how it was shown. If it is another
// one now, the service does not remove it: that is said first, and only then is
// it removed.
function removeBackend(seen, { isShared }, askFor, changeFor, ofRules) {
  const { id, name, kind } = seen;
  const whatIsLeft =
    kind === "bedrock"
      ? [
          `${FOR_AN_HOUR}. To end it at once, take the rights from the user or role in AWS.`,
          "The key stays good in AWS until it is deleted there.",
        ]
      : [
          "Terminals that are open keep it, and its key, until they are ended.",
          isShared && "Whoever used it may have kept its key. If it must not be used any more, withdraw it where it comes from.",
        ];
  confirmFirst({
    title: `Remove ${name}?`,
    texts: [
      "Systems that have it do not open Claude Code until somebody chooses another. Nothing takes its place by itself.",
      ofRules,
      ...whatIsLeft,
    ].filter(Boolean),
    action: "Remove it",
    doing: "Removing",
    run: async () => {
      const { version } = seen;
      try {
        return await changeFor("DELETE", `/api/backends/${encodeURIComponent(id)}`, { version });
      } catch (error) {
        if (isGone(error)) return true;
        if (error.status !== 409) throw error;
        const all = await askFor("/api/backends").catch(() => null);
        const now = all?.find((one) => one.id === id);
        if (!now || now.version === version) throw error;
        // The list behind the question is to say the same.
        await lookAgain();
        const isSame = seenOf(now) === seenOf(seen);
        seen = now;
        const words = `${MEANWHILE}. It is now "${now.name}": ${backendInWords(now)} ${isSame ? PERHAPS_THE_KEY : ""}`;
        throw Object.assign(new Error(words.trim().replace(/\.$/, "")), { isOther: true });
      }
    },
  });
}

// The form

// Shows the form for the backend with this ID, or for a new one for `key`, in
// `place`. `load` gives what `loadBackends` does, and `onSaved` goes on.
function addBackendPage(place, found, { id = null, key = null, isForAdmins }, mine, load, changeFor, onSaved) {
  place.replaceChildren();
  const backend = found.backends.find((one) => one.id === id && one.can_manage);
  const where = placesOf(found, isForAdmins).find((one) => (id ? backend && isIn(one, backend) : one.key === key));
  if (!where) {
    added(place, "p", id ? "This backend is gone, or you cannot change it." : "You cannot add a backend there.", "gone");
    added(place, "a", "Show the backends", "button primary").href = "#backends";
    return null;
  }
  const title = backend ? backend.name : "New backend";
  element("title").textContent = title;
  setTitle(title);
  const form = added(place, "form", "", "parts");
  const part = addPart(form, `Backend ${where.whom}`, [
    where.about,
  ]);
  part.classList.add("backend");
  const fields = addBackendFields(part, backend, where, found.me);

  const problem = addProblem(part);
  const actions = added(part, "div", "", "actions");
  const submit = added(actions, "button", backend ? "Save backend" : "Add backend", "primary");
  added(actions, "a", "Cancel", "button").href = "#backends";
  watch(form, fields.entered);
  const save = async () => {
    const wanted = fields.value();
    if (!backend) return changeFor("POST", "/api/backends", { ...where.more, ...wanted });
    const { version } = backend;
    try {
      return await changeFor("PUT", `/api/backends/${encodeURIComponent(id)}`, { ...wanted, version });
    } catch (error) {
      if (error.status !== 409 && !isGone(error)) throw error;
      // There are other reasons for these answers.
      const all = await load().catch(() => null);
      const now = all?.backends.find((one) => one.id === id);
      if (!all || now?.version === version) throw error;
      const changed = now && seenOf(now) === seenOf(backend) ? `${MEANWHILE}. ${PERHAPS_THE_KEY}` : MEANWHILE;
      throw Object.assign(new Error(now ? changed : "it was removed meanwhile"), { isOther: true });
    }
  };
  const loadOther = async () => {
    try {
      const now = await load();
      if (listing !== mine || !now) return;
      const again = addBackendPage(place, now, { id, key, isForAdmins }, mine, load, changeFor, onSaved);
      (again ?? element("title")).focus();
    } catch (error) {
      if (listing === mine) problem.textContent = `What is saved cannot be loaded: ${error.message}.`;
    }
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isTooSoon(submit)) return;
    const isSaved = await once(submit, "Saving", problem, "The backend was not saved", save, (error) => {
      if (error.isOther) {
        problem.textContent = `Nothing was saved: ${error.message}. What you have entered is still here. `;
        addedButton(problem, "Load what is saved", "", loadOther);
      } else {
        problem.textContent = asOnThePage(problem.textContent);
      }
    });
    if (isSaved && listing === mine) onSaved();
  });
  return submit;
}

// What the service calls the fields, as they are called here.
const NAMES_OF_FIELDS = [
  ["small_model must", '"Smaller model" must'],
  ["role_arn must", '"Role" must'],
  ["mac_address must", '"Hardware address" must'],
  [": region must", ': "Region" must'],
  [": model must be as Bedrock", ': "Model" must be as Bedrock'],
  [": key is a", ": the access key is a"],
  [
    "key must be an access key of an IAM user, as ACCESS_KEY_ID:SECRET_ACCESS_KEY",
    "the access key must be one of an IAM user: its ID begins with AKIA, and both parts have to be whole",
  ],
];
const asOnThePage = (text) => NAMES_OF_FIELDS.reduce((now, [theirs, ours]) => now.replace(theirs, ours), text);

function addBackendInput(place, title, value, hint, more) {
  const input = addField(place, title, "input", hint);
  return Object.assign(input, { autocomplete: "off", spellcheck: false, required: true, value: value ?? "" }, more);
}

// Another hint for a field that has one.
function putHint(input, text) {
  putText(input.closest("label").nextElementSibling, text);
  input.ariaDescription = text;
}

const HINT_OF_MODEL =
  "As the server calls it. Claude Code may take a model that it does not know for one with room for 1 million tokens, so one with less can fail in long conversations.";

function addBackendFields(part, backend, { isShared, isCloudOnly }, me) {
  let kind = backend?.kind ?? "ollama_cloud";
  // For a team's manager, who may only change its name then.
  const isFixed = Boolean(isCloudOnly && backend?.is_in_a_rule);
  const about = part.previousElementSibling;
  const talks = added(about, "p", "", "about");
  const reaches = added(about, "p", "", "about");
  if (isFixed) added(part, "p", IS_IN_A_RULE, "why");
  if (isCloudOnly) {
    added(part, "p", "On Ollama Cloud. Only an administrator can add other kinds for a team.");
  } else {
    const choices = added(part, "fieldset", "", "choices");
    added(choices, "legend", "Type", "title");
    for (const [value, [title, about]] of KINDS_OF_BACKENDS) {
      const input = addChoice(choices, "radio", title, about);
      input.name = "kind";
      input.checked = value === kind;
      input.addEventListener("change", () => (kind = value));
    }
  }
  // Read before anything is entered.
  const help = added(part, "div", "", "fields");
  const name = addBackendInput(part, "Name", backend?.name, "", { maxLength: MOST_IN_A_NAME });
  const where = added(part, "div", "", "fields");
  const isCloudNow = backend?.kind === "ollama_cloud";
  const isBedrockNow = backend?.kind === "bedrock";
  const address = addBackendInput(
    where,
    "Address",
    isCloudNow || isBedrockNow ? "" : backend?.address,
    "With http or https at its beginning, and without /v1 at its end, which Claude Code adds. The system has to reach it: localhost is the system itself.",
    { inputMode: "url" },
  );
  const warnings = added(where, "p", "", "why");
  warnings.role = "status";
  const mac = addBackendInput(
    where,
    "Hardware address (optional)",
    backend?.mac_address,
    "Only if its computer sleeps when nobody needs it: Triple-C then wakes it before Claude starts. It is also called MAC address, and looks like 00:00:5e:00:53:01.",
    { required: false },
  );
  const noWaking = added(where, "p", "", "why");
  noWaking.role = "status";
  // What is not known is not said.
  let isNotSetUp = false;
  canWakeBackends.then((can) => {
    isNotSetUp = !can;
    show();
  });
  const placeOfRegion = added(part, "div", "", "fields");
  const model = addBackendInput(part, "Model", backend?.model, HINT_OF_MODEL, { maxLength: MOST_IN_A_MODEL });
  const small = addBackendInput(
    part,
    "Smaller model (optional)",
    backend?.small_model,
    "For titles and other small tasks. Without one, the model above does them too.",
    { maxLength: MOST_IN_A_MODEL, required: false },
  );
  for (const input of [model, small]) input.readOnly = isFixed;
  if (isFixed) putHint(small, IS_FIXED);
  const ofKey = added(part, "div", "", "fields");
  let key;
  hideWhatIsIn(addBackendInput(ofKey, "Key", "", "", { required: false }), (now) => (key = now));
  const hint = added(ofKey, "p", "", "hint");
  const again = added(ofKey, "p", "", "why");
  again.role = "status";
  const without = addChoice(ofKey, "checkbox", "Without a key", "The one that is saved is removed.");
  if (isShared) added(ofKey, "p", SHARED_KEY, "why");
  const ofBedrock = added(part, "div", "", "fields");
  const bedrock = isCloudOnly
    ? null
    : addBedrockFields({ help, placeOfRegion, place: ofBedrock }, isBedrockNow ? backend : null, { isShared, me }, () => [
        model.value.trim(),
        small.value.trim(),
      ]);

  // As the service would keep it, but for what it alone knows.
  const plainAddress = () => address.value.trim().replace(/\/+$/, "");
  const show = () => {
    const isCloud = kind === "ollama_cloud";
    const isBedrock = kind === "bedrock";
    putText(
      talks,
      isBedrock
        ? "This service asks AWS for access when a terminal is opened, and Bedrock itself is asked only by systems. So a wrong key is noticed at the first terminal, and a wrong model at the first question."
        : "Systems talk to it themselves. This service never does, so it cannot say whether what is entered here is right.",
    );
    const onlyNew = "A change reaches only terminals that are opened after it.";
    reaches.hidden = !backend;
    putText(reaches, isBedrock && isBedrockNow ? `${FOR_AN_HOUR} if the region or a model changes.` : onlyNew);
    putHint(model, isFixed ? IS_FIXED : isBedrock ? HINT_OF_BEDROCK_MODEL : HINT_OF_MODEL);
    for (const one of [help, placeOfRegion, ofBedrock]) one.hidden = !isBedrock;
    ofKey.hidden = isBedrock || isFixed;
    bedrock?.show(isBedrock);

    const isOtherKind = backend && kind !== backend.kind;
    const isOtherAddress = backend && !isOtherKind && !isCloud && plainAddress() !== backend.address;
    const hadKey = Boolean(backend?.has_key);
    const isMoved = isOtherKind || isOtherAddress;
    where.hidden = isCloud || isBedrock;
    address.disabled = where.hidden;
    mac.disabled = where.hidden;
    putText(noWaking, mac.value.trim() && isNotSetUp ? NO_WAKING : "");
    const isPlain = !isCloud && /^http:/i.test(address.value.trim());
    const isPrivate = !isCloud && backend && !isOtherAddress && backend.is_private;
    putText(warnings, warningsOf({ is_plain: isPlain, is_private: isPrivate }));

    without.closest("label").hidden = !hadKey || isCloud;
    if (isCloud || isBedrock) without.checked = false;
    key.disabled = without.checked || isBedrock;
    if (key.disabled) emptySecret(key);
    const isNeeded = hadKey && isMoved && !without.checked;
    key.required = isNeeded || (isCloud && !hadKey);
    const what = isOtherAddress ? "address" : "type";
    putText(again, isNeeded ? `Enter the key again, because the ${what} is another one.` : "");
    const isKept = hadKey && !isMoved;
    const text = isKept
      ? "One is saved, which nobody can read here. Leave this empty to keep it."
      : isCloud
        ? "Of an account of Ollama Cloud."
        : "Leave this empty if the server needs none.";
    putText(hint, without.checked || isNeeded ? "" : text);
    key.ariaDescription = `${again.textContent} ${hint.textContent}`.trim();
  };
  // A choice says so only in the second of them.
  for (const event of ["input", "change"]) part.addEventListener(event, show);
  show();

  const value = () => {
    const wanted = { kind, name: name.value, model: model.value.trim(), small_model: small.value.trim() || null };
    if (kind === "bedrock") return { ...wanted, ...bedrock.value(Boolean(backend?.has_key)) };
    if (kind !== "ollama_cloud") {
      wanted.address = address.value.trim();
      wanted.mac_address = mac.value.trim() || null;
    }
    // Without a word about it, the one that is saved stays.
    if (key.value !== "") wanted.key = key.value.trim();
    else if (without.checked) wanted.key = null;
    return wanted;
  };
  // Of a key no more than that there is one.
  const entered = () => [
    ...[kind, name.value, address.value, mac.value, model.value, small.value, key.value !== "", without.checked],
    bedrock?.entered(),
  ];
  return { value, entered };
}

// Amazon Bedrock

const HINT_OF_BEDROCK_MODEL =
  "As Bedrock calls it, such as us.anthropic.claude-haiku-5-5. How it begins says where prompts can go: us. for North America, eu. for Europe, global. for anywhere. An ARN of an inference profile works too.";
const AT_AWS = [
  ["The prices of Bedrock", "https://aws.amazon.com/bedrock/pricing/"],
  ["Which models there are where", "https://docs.aws.amazon.com/bedrock/latest/userguide/inference-profiles-support.html"],
];

const isGovCloud = (region) => region.startsWith("us-gov-");

// What to know before a key is entered. `me` is the ID of whoever reads it.
const aboutBedrock = (isShared, me) => [
  [
    "What it costs, and whom",
    `AWS charges for each request, by how much Claude reads and writes. The bill goes to the AWS account that the key belongs to, or the role if there is one${isShared ? ", for everybody who uses this backend" : ""}. Triple-C neither counts nor limits what is used. A budget in AWS can warn you, and does not stop anything.`,
  ],
  [
    "What systems get",
    "Systems never get the key. A terminal gets access for an hour at a time and only to the models named here, and new access for as long as it is open.",
  ],
  [
    "When access is taken away",
    `New terminals do not open Claude Code any more. One that is open can go on for up to an hour. To end it within minutes, take the rights from the user or role in AWS.${isShared ? " Claude Code stops for whoever has not signed in here for 7 days." : ""}`,
  ],
  [
    "What AWS sees",
    `In the logs of AWS a person is only an ID of Triple-C, without a name or an email address. Yours is ${me.replaceAll("-", "")}. Whoever owns the AWS account can also turn on a log of all prompts and answers there.`,
  ],
  [
    isShared ? "Somebody's own AWS login on a system" : "An AWS login of your own on a system",
    `Claude Code does not use it in a terminal with this backend, with one exception: if the program that gets access for it is killed, for example because memory is short, Claude Code goes on with that login. What is asked then goes to Bedrock ${isShared ? "in that person's account and at their cost" : "in your account and at your cost"}. And claude that is started in a shell uses such a login whenever there is one. If that must not happen, keep no login there that may use Bedrock. ${otherRegion("the region of this backend")}`,
  ],
];

const INLINE = "Permissions, Add permissions, Create inline policy, JSON";

const MODEL_IN_AWS =
  "Open Amazon Bedrock and its model catalog, choose the model, and ask it something there once. That turns it on for the account. For some models AWS first asks what you want to do.";

// What somebody does in AWS, in the order in which its console lets them. `first` is what
// has to do with the one service of AWS that is to be used.
function stepsInAws(hasRole, hasOwnRole, first = [MODEL_IN_AWS]) {
  const makesRole = (name, whose) =>
    `Under Roles choose Create role, then Custom trust policy. Replace what is there by "Who may take on the role" from below, with ${whose} instead of ${name}. Choose nothing on the page for permissions. Give the role the name that ends the ARN which you have entered under "Role".`;
  const ofRole = `Open the new role and choose ${INLINE}. Replace what is there by "Rights of the role".`;
  return [
    "Sign in to AWS as an administrator of the account that is to pay, and choose a region at the top. The 12 digits of the account are in the menu at the top right, under your name.",
    ...first,
    ...(hasOwnRole
      ? [
          `Choose a name for a new role, and enter its ARN under "Role" now: arn:aws:iam::, the 12 digits, :role/ and the name. Open IAM. ${makesRole("ROLE_OF_THIS_SERVICE", "the name of the role that this service has already, which is that of the EC2 instance or the task role in ECS")}`,
          ofRole,
          `Under Roles open the one that this service has already, and choose ${INLINE}. Replace what is there by "Rights of the role of this service".`,
        ]
      : [
          "Open IAM, and under Users choose Create user, without access to the console. Finish that first: these rights can only be added afterwards.",
          `Open the new user and choose ${INLINE}. Replace what is there by "Rights of the user" from below${hasRole ? "" : ", with the 12 digits of the account everywhere instead of ACCOUNT"}.`,
          ...(hasRole ? [makesRole("USER", "the name of the user"), ofRole] : []),
          "At the user, open Security credentials and choose Create access key. AWS asks what it is for: Application running outside AWS. It shows the secret part only then. Enter both parts here, and keep them nowhere else.",
        ]),
  ];
}

// Its fields. `backend` is one on Bedrock, or null, and `models` gives what is entered as
// model and smaller model.
function addBedrockFields({ help, placeOfRegion, place }, backend, { isShared, me }, models) {
  for (const [title, text] of aboutBedrock(isShared, me)) {
    const one = added(help, "div", "");
    added(one, "h3", title);
    added(one, "p", text, "hint");
  }
  const links = added(help, "div", "", "actions");
  for (const [text, href] of AT_AWS) Object.assign(added(links, "a", text), { href, target: "_blank", rel: "noopener" });
  const more = added(help, "details", "", "more");
  added(more, "summary", "What to do in AWS first");
  const inside = added(more, "div", "", "fields");
  const steps = added(inside, "ol", "", "steps");
  const notRoot = added(inside, "p", "Never use a key of the account's root user.", "why");
  const rights = added(inside, "div", "", "fields");

  const region = addBackendInput(placeOfRegion, "Region", backend?.region, "Where Bedrock is asked, such as us-west-2 or eu-central-1. It must offer the model.");
  let hasOwnRole = Boolean(backend && !backend.has_key);
  if (isShared) {
    const choices = added(place, "fieldset", "", "choices");
    added(choices, "legend", "How this service signs in to AWS", "title");
    for (const [value, title, about] of [
      [false, "With an access key", "Of a user in AWS that is there only for this."],
      [true, "With the AWS role of this service", "Only if this service itself runs in AWS, on EC2 or ECS, and has a role there."],
    ]) {
      const input = addChoice(choices, "radio", title, about);
      input.name = "signs-in";
      input.checked = value === hasOwnRole;
      input.addEventListener("change", () => (hasOwnRole = value));
    }
  }
  const ofKey = added(place, "div", "", "fields");
  const parts = [];
  for (const [at, title] of ["Access key ID", "Secret access key"].entries()) {
    const input = addBackendInput(ofKey, title, "", "", { required: false });
    hideWhatIsIn(input, (now) => (parts[at] = now));
  }
  const hint = added(ofKey, "p", "", "hint");
  const again = added(place, "p", "", "why");
  again.role = "status";
  const role = addBackendInput(place, "Role", backend?.role_arn, " ", { required: false });
  const titleOfRole = role.closest("label").querySelector(".title");

  let written = "";
  const showRights = () => {
    const now = rightsForBedrock(region.value.trim(), models(), role.value.trim(), hasOwnRole);
    const todo = stepsInAws(role.value.trim() !== "", hasOwnRole);
    if (JSON.stringify([todo, now]) === written) return;
    written = JSON.stringify([todo, now]);
    steps.replaceChildren();
    for (const step of todo) added(steps, "li", step);
    notRoot.hidden = hasOwnRole;
    rights.replaceChildren();
    const needed = hasOwnRole || role.value.trim() ? "the region, the model and the role" : "the region and the model";
    if (!now) added(rights, "p", `Enter ${needed} below first: the rights to copy are then written here.`, "hint");
    for (const [title, policy] of now ?? []) addRights(rights, title, policy);
  };

  // `isShown` is whether Bedrock is the type that is chosen.
  const show = (isShown) => {
    const isKeyless = hasOwnRole;
    const isElsewhere = backend && isGovCloud(region.value.trim()) !== isGovCloud(backend.region);
    const canKeep = Boolean(backend?.has_key) && !isElsewhere;
    ofKey.hidden = isKeyless;
    region.disabled = !isShown;
    for (const input of parts) {
      input.disabled = !isShown || isKeyless;
      if (input.disabled) emptySecret(input);
    }
    const isTyped = parts.some((input) => input.value !== "");
    for (const input of parts) input.required = isTyped || !canKeep;
    putText(hint, canKeep ? "One is saved, which nobody can read here. Leave both empty to keep it." : "After it is saved, nobody can read it here.");
    putText(
      again,
      isKeyless
        ? backend?.has_key
          ? "The key that is saved is removed."
          : ""
        : backend?.has_key && isElsewhere
          ? "Enter the key again, because GovCloud and the other regions have separate accounts."
          : "",
    );
    for (const input of parts) input.ariaDescription = `${again.textContent} ${hint.textContent}`.trim();
    role.disabled = !isShown;
    role.required = isKeyless;
    putText(titleOfRole, isKeyless ? "Role" : "Role (optional)");
    putHint(
      role,
      isKeyless
        ? "The role in AWS that may use Bedrock, by its ARN, such as arn:aws:iam::123456789012:role/bedrock. The role of this service has to be allowed to take it on."
        : "If the user may not use Bedrock itself, but may take on a role that does: its ARN, such as arn:aws:iam::123456789012:role/bedrock.",
    );
    showRights();
  };
  const value = (hadKey) => {
    const wanted = { region: region.value.trim(), role_arn: role.value.trim() || null };
    if (hasOwnRole) return hadKey ? { ...wanted, key: null } : wanted;
    if (parts.every((input) => input.value === "")) return wanted;
    return { ...wanted, key: parts.map((input) => input.value.trim()).join(":") };
  };
  const entered = () => [region.value, role.value, hasOwnRole, ...parts.map((input) => input.value !== "")];
  return { show, value, entered };
}

function addRights(place, title, policy) {
  added(place, "h3", title);
  const text = added(place, "pre", JSON.stringify(policy, null, 2), "token rights");
  text.ariaLabel = title;
  // It may be longer than its box, which the keys then move.
  text.role = "region";
  text.tabIndex = 0;
  const said = added(place, "p", "", "done");
  said.role = "status";
  const copy = addedButton(place, "Copy", "", async () => {
    putText(said, "");
    try {
      await navigator.clipboard.writeText(text.textContent);
      said.textContent = "Copied.";
    } catch {
      getSelection().selectAllChildren(text);
      said.textContent = "It could not be copied. It is selected now: copy it with the keys or the menu of your browser.";
    }
  });
  copy.ariaLabel = `Copy the ${title.replace(/^[A-Z]/, (letter) => letter.toLowerCase())}`;
}

const allows = (Action, Resource, more = {}) => ({ Effect: "Allow", Action, Resource, ...more });

// As the service reads them: see `Region`, `Model` and `RoleArn` in aws.rs.
const REGION_OF_AWS = /^(us-gov|(?!cn-)[a-z]{2})-(?!gov-)[a-z]{1,20}-\d{1,2}$/;
const MODEL_ITSELF = /^anthropic\.[\w.:-]+$/;
const PROFILE_OF_MODELS = /^(?!anthropic\.)[A-Za-z\d-]+\.anthropic\.[\w.:-]+$/;
const ROLE_IN_AWS = /^arn:([a-z-]+):iam::(\d{12}):role(\/[\w+=,.@-]+)+$/;
const MOST_IN_A_BEDROCK_MODEL = 150;

function isBedrockModel(name, partition, region) {
  const begin = `arn:${partition}:bedrock:${region}:`;
  if (!name.startsWith(begin)) return MODEL_ITSELF.test(name) || PROFILE_OF_MODELS.test(name);
  const [, kind, id] = /^\d{12}:((?:application-)?inference-profile)\/(.+)$/.exec(name.slice(begin.length)) ?? [];
  return kind === "inference-profile" ? PROFILE_OF_MODELS.test(id) : /^[A-Za-z\d]+$/.test(id ?? "");
}

// The rights that have to be there in AWS, with what each is for: those that the service gives
// to terminals (`session_policy` in aws/policy.rs), for one account, and what the service itself
// needs to ask for them. tests/bedrock-rights.json has cases for both. Null as long as what is
// entered is nothing that the service takes: it would be put into them.
function rightsForBedrock(region, models, role, hasOwnRole) {
  const given = models.filter(Boolean);
  const names = given.map((model) => model.replace(/\[1m\]$/, ""));
  const partition = isGovCloud(region) ? "aws-us-gov" : "aws";
  const isModel = (name) => isBedrockModel(name, partition, region);
  if (!REGION_OF_AWS.test(region) || !models[0] || !names.every(isModel)) return null;
  if (given.some((model) => model.length > MOST_IN_A_BEDROCK_MODEL)) return null;
  const [, ofRole, account = "ACCOUNT"] = ROLE_IN_AWS.exec(role) ?? [];
  if (role && ofRole !== partition) return null;
  const at = `arn:${partition}:bedrock:${region}`;
  const isItself = (name) => name.startsWith("anthropic.");
  const themselves = [...new Set(names.filter(isItself))].map((name) => `${at}::foundation-model/${name}`);
  const profiles = [...new Set(names.filter((name) => !isItself(name)))].map((name) =>
    name.startsWith("arn:") ? name : `${at}:${account}:inference-profile/${name}`,
  );
  const invoke = ["bedrock:InvokeModel", "bedrock:InvokeModelWithResponseStream"];
  const ofModels = [
    allows("bedrock:ListInferenceProfiles", "*"),
    allows("bedrock:CountTokens", `${at}::foundation-model/*`),
    themselves.length > 0 && allows(invoke, themselves),
    // A profile leads to other regions, and a global one to none that has a name.
    profiles.length > 0 &&
      allows(invoke, [`arn:${partition}:bedrock:*::foundation-model/*`, `arn:${partition}:bedrock:::foundation-model/*`], {
        Condition: { ArnLike: { "bedrock:InferenceProfileArn": profiles } },
      }),
    profiles.length > 0 && allows([...invoke, "bedrock:GetInferenceProfile"], profiles),
  ].filter(Boolean);
  return rightsInAws(partition, account, role, hasOwnRole, ofModels);
}

// Who needs which rights, so that these `statements` are allowed to what the service asks for.
function rightsInAws(partition, account, role, hasOwnRole, statements) {
  const policy = (...Statement) => ({ Version: "2012-10-17", Statement });
  if (!role) {
    if (hasOwnRole) return null;
    const temporary = allows("sts:GetFederationToken", `arn:${partition}:sts::${account}:federated-user/*`);
    return [["Rights of the user", policy(temporary, ...statements)]];
  }
  const asks = hasOwnRole ? "role/ROLE_OF_THIS_SERVICE" : "user/USER";
  const Principal = { AWS: `arn:${partition}:iam::${account}:${asks}` };
  return [
    [hasOwnRole ? "Rights of the role of this service" : "Rights of the user", policy(allows("sts:AssumeRole", role))],
    ["Rights of the role", policy(...statements)],
    ["Who may take on the role", policy({ Effect: "Allow", Principal, Action: "sts:AssumeRole" })],
  ];
}

// The choice

// Those that the user can use, as they were seen last.
let usableBackends = [];
// Whether Claude opens without a key of the service.
let isLoginAllowed = true;

// Asks for them. This counts as use of the session, so only after something
// that somebody has done.
async function readBackends() {
  const [all, rule] = await Promise.all([ask("/api/backends"), ask("/api/me/backend-rule")]);
  if (!all || !rule) return null;
  usableBackends = all.filter(({ can_use }) => can_use);
  isLoginAllowed = rule.claude_login;
  return usableBackends;
}

// The choice between Claude and `usableBackends`. Whoever has it hides it as long
// as there is nothing to choose: see `isOffered`.
function addBackendChoice(place) {
  const cell = added(place, "div", "", "fields backend");
  const select = addField(cell, "Backend", "select");
  const words = added(cell, "p", "", "seen");
  const warning = added(cell, "p", "", "why");
  warning.role = "status";
  const chosen = () => usableBackends.find(({ id }) => id === select.value);
  const describe = () => {
    const backend = chosen();
    const isClaude = select.value === CLAUDE;
    const isGone = !backend && !isClaude;
    putText(words, backend ? backendInWords(backend) : isClaude && !isLoginAllowed ? NO_OWN_LOGIN : "");
    const said = backend?.kind === "bedrock" ? ownLogin(backend.region) : backend && warningsOf(backend);
    putText(warning, isGone ? IS_GONE : (said ?? ""));
  };
  select.addEventListener("input", describe);
  // The ID of what is chosen, or null for Claude.
  const value = () => (select.value === CLAUDE || select.value === "" ? null : select.value);
  // Offers what there is now. `id` is what is chosen, also if it is gone.
  const show = (id = value()) => {
    select.replaceChildren();
    const offer = (text, id) => (added(select, "option", text).value = id);
    offer("Claude", CLAUDE);
    for (const { id, name, scope } of usableBackends) offer(`${name}, ${SCOPES.get(scope) ?? scope}`, id);
    if (id && !usableBackends.some((backend) => backend.id === id)) offer("One that is gone", id);
    select.value = id ?? CLAUDE;
    describe();
  };
  show(null);
  return { cell, select, show, value, name: () => chosen()?.name ?? null, isOffered: () => select.options.length > 1 || !isLoginAllowed };
}

const CLAUDE = "claude";

// After a 404: whether it is the chosen backend that the service does not find.
async function sayBackendIsGone(problem, choice) {
  const id = choice.value();
  const name = choice.name();
  if (!id || !(await readBackends().catch(() => null)) || usableBackends.some((one) => one.id === id)) return false;
  choice.show();
  const which = name === null ? "that backend" : `the backend "${name}"`;
  problem.textContent = `This was not done: you cannot use ${which} any more. Choose another, and try again.`;
  return true;
}

// What the terminals of a system use, in its settings. `onSaved` is called once
// another one is saved. `first` is what there is already: the system, and the backends
// or an error.
function addBackendSettings(place, path, mine, first, onSaved) {
  const part = addPart(place, "Backend", [
    "Where Claude Code in its terminals gets its answers from.",
    "Another one can be taken for one terminal, when it is opened.",
  ]);
  // Without any there is nothing to choose.
  const section = part.parentElement;
  section.hidden = true;
  const load = async () => {
    try {
      const [now, backends] = first ?? (await Promise.all([ask(path), readBackends()]));
      first = null;
      if (backends instanceof Error) throw backends;
      if (listing !== mine || !now) return null;
      return draw(now.backend?.id ?? null);
    } catch (error) {
      if (listing !== mine) return null;
      section.hidden = false;
      part.replaceChildren();
      added(part, "p", `The backends cannot be shown: ${error.message}.`, "problem");
      return null;
    }
  };
  const draw = (was) => {
    part.replaceChildren();
    const choice = addBackendChoice(part);
    choice.show(was);
    section.hidden = !choice.isOffered();
    const compareWith = watch(choice.cell, choice.value);
    const problem = addProblem(part);
    const done = added(part, "p", "", "done");
    done.role = "status";
    const put = async () => {
      const now = await ask(path);
      if (!now) return null;
      if ((now.backend?.id ?? null) !== was) throw Object.assign(new Error(MEANWHILE), { isOther: true });
      return change("PUT", `${path}/backend`, { backend_id: choice.value() });
    };
    const save = addedButton(part, "Save backend", "", async () => {
      if (isTooSoon(save)) return;
      done.textContent = "";
      const wanted = choice.value();
      const isSaved = await once(save, "Saving", problem, "The backend was not saved", put, (error) => {
        if (error.status === 404) return sayBackendIsGone(problem, choice);
        if (!error.isOther) return;
        problem.textContent =
          "This was changed meanwhile, in another window or by an earlier try, so nothing was saved now. What you have entered is still here. ";
        addedButton(problem, "Load what is saved", "", async () => (await load())?.focus());
      });
      if (!isSaved || listing !== mine) return;
      was = wanted;
      compareWith(wanted);
      choice.show();
      showWaking();
      done.textContent = "Saved. Terminals that are open keep the one they have.";
      onSaved();
    });
    const showWaking = addWakeButton(part, path, () => usableBackends.find(({ id }) => id === was), mine);
    return save;
  };
  load();
}
