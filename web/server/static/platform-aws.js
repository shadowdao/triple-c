"use strict";

// Platforms at AWS, on the page for admins: their form, their sizes, and what is said of them
// in admin.js, whose helpers are used here.

// What the API says of one besides its settings, and besides what it says of all.
const NO_SETTINGS_AT_AWS = new Set(["account", "signs_in_with", "max_running_cores", "max_running_memory_mib", "connect_ca"]);
const REGION_FIRST_AT_AWS = "us-west-2";

const isAtAws = (platform) => platform?.kind === "aws";
// What the service says of all of them, such as the types that there are. It does not change.
const aboutAws = () => askAdmin("/api/platforms/aws");

function placeInWords(platform) {
  if (!isAtAws(platform)) return `Node ${platform.node}, pool ${platform.pool}.`;
  const { region, account } = platform;
  return `AWS, ${region}, ${account ? `account ${account}` : "in an account that a check has yet to learn"}.`;
}

// How much of it is used, as `addFacts` takes it.
function factsAtAws({ in_use, max_systems, max_running_cores, max_data_gib, admins_only }) {
  // Each type has as many cores.
  const running = Math.ceil((in_use.running_cores * max_systems) / max_running_cores);
  return [
    ["Systems", String(in_use.systems)],
    ["Running at once", `${running} of ${max_systems}`, running >= max_systems],
    ["Disks", max_data_gib === null ? `${in_use.data_gib} GB, no limit` : `${in_use.data_gib} GB of ${max_data_gib} GB`],
    ["For", admins_only ? "Admins only" : "All users"],
  ];
}

const COSTS =
  "AWS charges for each system by the hour for as long as it runs: about $0.10 with 2 cores and 8 GB of memory, which are about $75 a month if it is never stopped. A stopped system still costs its disks, about 8 cents a month for each GB: about $4 with a disk of 30 GB, and $18 with one of 200 GB. What is sent to the internet can cost more. These are prices of us-west-2 in 2026, and the bill goes to the account.";

const HOW_TO_PREPARE = [
  "Prepare the account first, with the scripts in web/aws: they make a network, an image and a user for this service. Their README says how.",
  "setup.sh access asks for the ID of this installation:",
];

// Adding a platform at AWS, or changing one: as `addPlatformFields` in admin.js.
function addAwsPlatformFields(form, platform, about) {
  const old = platform ? settingsOf(platform) : { kind: "aws", enabled: false };
  const isNew = !platform;
  const basics = addPart(form, "Name", "What it is called here.");
  const name = addInput(basics, "Name", old.name, "", { maxLength: 100 });
  const enabled = addChoice(basics, "checkbox", "Open to users", isNew ? "First save it, give it sizes and check it." : "Only after a check of what is saved has found no error. What you change here is checked after it is saved.");
  enabled.checked = old.enabled;
  enabled.disabled = isNew;

  const aws = addPart(form, "AWS", HOW_TO_PREPARE);
  added(aws.previousElementSibling, "p", about.installation, "about id");
  const region = addInput(aws, "Region", old.region ?? REGION_FIRST_AT_AWS, isNew ? "Where the network and the image are, such as us-west-2 or eu-central-1. It cannot change later." : "It cannot change. For another region, add another platform.", {
    readOnly: !isNew,
  });
  const hadKey = platform?.signs_in_with === "key";
  let hasRole = platform?.signs_in_with === "role";
  const ways = added(aws, "fieldset", "", "choices");
  added(ways, "legend", "How this service signs in to AWS", "title");
  for (const [isRole, title, text] of [
    [false, "With an access key", "Of the user that setup.sh access has made, which is there only for this."],
    [true, "With the AWS role of this service", "Better, if this service itself runs in AWS, on EC2 or ECS, and has a role there: then no key is stored. Name that role to setup.sh access, after --role."],
  ]) {
    const input = addChoice(ways, "radio", title, text);
    input.name = "platform-sign-in";
    input.checked = isRole === hasRole;
    input.addEventListener("change", () => {
      hasRole = isRole;
      show();
    });
  }
  const ofKey = added(aws, "div", "", "fields");
  const hint = hadKey ? "One is saved, which nobody can read here. Leave both empty to keep it." : "After it is saved, nobody can read it here.";
  const parts = [];
  for (const [at, title] of ["Access key ID", "Secret access key"].entries()) {
    const input = addInput(ofKey, title, "", "", { required: false });
    hideWhatIsIn(input, (now) => (parts[at] = now));
    input.ariaDescription = hint;
  }
  added(ofKey, "p", `${hint} Never use a key of the account's root user.`, "hint");
  const keep = addChoice(ofKey, "checkbox", "Keep the present key", "The one that you entered last was not taken, or nobody knows whether it was.");
  const show = () => {
    ofKey.hidden = hasRole;
    for (const input of parts) {
      input.disabled = hasRole;
      if (hasRole) emptySecret(input);
    }
    ways.dispatchEvent(new Event("chosen"));
  };

  const there = addPart(form, "Network and image", [
    "What the scripts have made there.",
    "Another image is for systems that are created afterwards.",
  ]);
  const look = addedButton(there, "Look up what is there", "", () => {
    if (!isTooSoon(look)) once(look, "Asking AWS", problem, "This could not be looked up", lookUp);
  });
  const problem = addProblem(there);
  const found = added(there, "p", "", "done");
  found.role = "status";
  const image = addInput(there, "Image", old.image_id, "The one that build-image.sh has made: ami- and more.", { pattern: "\\s*ami-[0-9a-f]+\\s*", title: "An ID such as ami-1234567890abcdef0" });
  const group = addInput(there, "Security group", old.security_group, "The one that lets nothing in: sg- and more.", { pattern: "\\s*sg-[0-9a-f]+\\s*", title: "An ID such as sg-1234567890abcdef0" });
  const subnets = addInput(there, "Subnets", old.subnets?.join(" "), "One or more, with spaces in between. AWS sometimes has no room in one zone. The next system is then made in another.", {
    pattern: "[\\s,]*subnet-[0-9a-f]+([\\s,]+subnet-[0-9a-f]+)*[\\s,]*",
    title: "IDs such as subnet-1234567890abcdef0, with spaces in between",
  });
  const zones = added(there, "fieldset", "", "choices");
  zones.hidden = true;
  const boxes = new Map();
  const tick = () => {
    const chosen = wordsOf(subnets.value);
    for (const [id, box] of boxes) box.checked = chosen.includes(id);
  };
  subnets.addEventListener("input", tick);
  const offer = (input, title, all) => {
    const list = added(there, "datalist", "");
    list.id = title;
    for (const [id, words] of all) Object.assign(added(list, "option", words), { value: id, label: words });
    input.setAttribute("list", title);
  };
  const clearOffers = () => {
    for (const list of there.querySelectorAll("datalist")) list.remove();
    zones.replaceChildren();
    boxes.clear();
  };
  const keyNow = () => parts.map((input) => input.value.trim()).join(":");
  const isTyped = () => parts.some((input) => input.value !== "");
  const lookUp = async () => {
    found.textContent = "";
    const asked = { region: region.value.trim() };
    if (hasRole) asked.key = null;
    else if (isTyped()) asked.key = keyNow();
    else if (hadKey) asked.platform = platform.id;
    else throw new Error("enter the access key first");
    const all = await changeAsAdmin("POST", "/api/platforms/aws/offers", asked);
    if (!all) return null;
    const { account, signed_in_as, images, security_groups } = all;
    clearOffers();
    offer(image, "images-at-aws", images.map(({ id, name, is_ready }) => [id, is_ready ? name : `${name}, not finished`]));
    offer(group, "groups-at-aws", security_groups.map(({ id, name, network }) => [id, `${name ?? "without a name"}, in ${network}`]));
    // Only where nothing is: what somebody has chosen stays.
    const wereEmpty = [image, group, subnets].filter((input) => !input.value.trim());
    if (!image.value.trim()) image.value = images.find((one) => one.is_ready)?.id ?? "";
    if (!group.value.trim()) group.value = security_groups[0]?.id ?? "";
    const network = security_groups.find(({ id }) => id === group.value.trim())?.network;
    if (!subnets.value.trim()) subnets.value = all.subnets.filter((one) => one.network === network).map(({ id }) => id).join(" ");
    if (all.subnets.length > 0) added(zones, "legend", "Subnets that are there", "title");
    for (const { id, zone, network: its } of all.subnets) {
      const box = addChoice(zones, "checkbox", zone, `${id}, in ${its}`);
      box.addEventListener("change", () => {
        const others = wordsOf(subnets.value).filter((one) => one !== id);
        subnets.value = (box.checked ? [...others, id] : others).join(" ");
      });
      boxes.set(id, box);
    }
    zones.hidden = all.subnets.length === 0;
    tick();
    const missing = [
      images.length === 0 && "no image: build-image.sh makes one",
      security_groups.length === 0 && "no security group, which setup.sh network makes",
      all.subnets.length === 0 && "no subnet, which setup.sh network makes",
    ].filter(Boolean);
    const counted = [count(images.length, "image"), count(security_groups.length, "security group"), count(all.subnets.length, "subnet")];
    found.textContent = `Signed in to the account ${account} as ${signed_in_as}. ${missing.length > 0 ? `There is ${missing.join("; ")}.` : `Found ${inARow(counted)}.${wereEmpty.some((input) => input.value) ? " The fields that were empty are filled in." : ""}`}`;
    form.dispatchEvent(new Event("input"));
    return all;
  };

  const most = addPart(form, "Limits", ["What is refused rather than paid for. A lower limit stops nothing: it refuses the next system or start."]);
  const systems = addNumber(most, "Systems that run at once", old.max_systems ?? about.max_systems, "All together, whoever they belong to.", 1, { max: 100 });
  added(most, "p", COSTS, "why");
  added(most, "p", "Set up a budget in AWS that warns you: setup.sh budget does it.", "hint");
  const adminsOnly = addChoice(most, "checkbox", "Only for admins", "Nobody else sees its sizes. Without it, all users can create systems on it once it is open, within their limits.");
  adminsOnly.checked = old.admins_only ?? true;

  const rare = addMore(addPart(form, "Rarely needed", "This can stay as it is."), "Workspace image, disks, and how systems connect");
  const workspace = addInput(rare, "Workspace image", old.image ?? IMAGE, "The container image that new and rebuilt systems run.");
  const data = addNumber(rare, "Disks in GB", old.max_data_gib, "Of all systems together, stopped ones too. Empty: no limit.", 1, { required: false });
  const connectUrl = addInput(
    rare,
    "Address of this service for systems",
    old.connect_url,
    "Only if systems have to reach it under another name than browsers do, such as wss://triple-c.example.com/connect. They come from the internet.",
    { required: false },
  );
  const readUrl = reading(connectUrl, old.connect_url, (text) => text.trim() || null);
  const settings = () => ({
    ...old,
    name: name.value,
    region: region.value.trim(),
    image_id: image.value.trim(),
    security_group: group.value.trim(),
    subnets: wordsOf(subnets.value),
    max_systems: Number(systems.value),
    admins_only: adminsOnly.checked,
    image: workspace.value.trim(),
    max_data_gib: data.value === "" ? null : Number(data.value),
    connect_url: readUrl(),
    ...(hasRole ? { key: null } : {}),
  });
  show();
  const secret = {
    inputs: parts,
    keep,
    word: "access key",
    kept: "key",
    hasNone: !hadKey,
    isUnused: () => hasRole,
    choice: ways,
    put: (whole) => (whole.key = keyNow()),
  };
  return { settings, secret, name, enabled, isUnblocking: () => false };
}

// The fields of a new size, and what gives them.
function addAwsSizeFields(place, about) {
  const name = addInput(place, "Name", "", "", { maxLength: 100 });
  const type = addField(place, "Machine", "select", "An account on the free plan of AWS can only have the two flex types.");
  for (const one of about.types) {
    added(type, "option", `${one.name}: ${coresInWords(one.cores)}, ${gigabytes(one.memory_mib)} memory`).value = one.name;
  }
  const data = addNumber(place, "Disk in GB", 20, `For the home folder and /workspace. At most ${about.most_data_gib}.`, 1, { max: about.most_data_gib });
  // To which it goes back after one was added.
  data.defaultValue = data.value;
  return { name, read: () => ({ name: name.value, instance_type: type.value, data_gib: Number(data.value) }) };
}
