// The addresses of the services, which are stored with the one that was used last,
// and what the browser allows.

export const LOCAL_HOSTS = ["localhost", "127.0.0.1"];
const PAGE = "page";
// As many as somebody can still look through.
export const MOST_SERVICES = 10;
export const LOCAL_ORIGINS = LOCAL_HOSTS.map((host) => `http://${host}/*`);

// The origin of what somebody typed or pasted, or null if it cannot be the
// service: `https`, or `http` on this computer.
export function serviceIn(text) {
  const typed = text.trim();
  let url;
  try {
    url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(typed) ? typed : `https://${typed}`);
  } catch {
    return null;
  }
  const isSecure = url.protocol === "https:" || (url.protocol === "http:" && LOCAL_HOSTS.includes(url.hostname));
  // A `*` is a valid host for `URL`, and as a permission it would be every site.
  const isName = /^[a-z0-9_-]+(\.[a-z0-9_-]+)*$/.test(url.hostname);
  return isSecure && isName && !url.username && !url.password ? url.origin : null;
}

// Permissions are for a host with all its ports: Firefox knows no others.
const permissionFor = (service) => {
  const { protocol, hostname } = new URL(service);
  return `${protocol}//${hostname}/*`;
};

// Origins, in the order in which they were added. Version 1.1 had one, as `service`: until that
// is moved it counts as the list.
export async function getServices() {
  const { services, service } = await chrome.storage.local.get(["services", "service"]);
  return services ?? (service ? [service] : []);
}

// Changes the list, one after the other: `to` gets it, and returns the new one.
const changeServices = (to) =>
  navigator.locks.request("services", async () => {
    const services = await to(await getServices());
    // First what is new: if this ends in between, the list is what counts.
    await chrome.storage.local.set({ services });
    await chrome.storage.local.remove("service");
    const { last } = await chrome.storage.local.get("last");
    // With one there is nothing to choose.
    if (last && (services.length < 2 || !services.includes(last))) await chrome.storage.local.remove("last");
  });

// Moves what version 1.1 has stored, if it is there.
async function takeOver() {
  if ("service" in (await chrome.storage.local.get("service"))) await changeServices((services) => services);
}

export const addService = (service) =>
  changeServices((services) => {
    if (services.includes(service)) return services;
    if (services.length >= MOST_SERVICES) throw new Error(`there are ${MOST_SERVICES} services already`);
    return [...services, service];
  });

export const removeService = (service) => changeServices((services) => services.filter((one) => one !== service));

// For which one the button was pressed last. What a page opens by itself does not count.
export async function getLast() {
  const { last } = await chrome.storage.local.get("last");
  return last ?? null;
}
export async function noteLast(service) {
  if ((await getServices()).length > 1 && (await getLast()) !== service) await chrome.storage.local.set({ last: service });
}

// As people know it. An address without the encryption says so.
export const nameOf = (service) => service.replace(/^https:\/\//, "");

// What a redirect needs. Firefox lets people take it away.
export const isAllowed = () => chrome.permissions.contains({ origins: LOCAL_ORIGINS });

// Only possible at once in answer to a click. What is there already is not asked
// for again.
export const askFor = (service) => chrome.permissions.request({ origins: [...LOCAL_ORIGINS, permissionFor(service)] });

// Whether it may speak with the pages of the service. Version 1.0 gave that
// permission back, and people can take it away.
export const isLinked = (service) => chrome.permissions.contains({ origins: [permissionFor(service)] });

// Whether this is one of the permissions that were taken away.
export const isAmong = (service, origins = []) => origins.includes(permissionFor(service));

// For an address that is not a service, or not any more. Another one on the same host still needs it.
export async function giveBack(service) {
  const permission = permissionFor(service);
  const others = (await getServices()).filter((one) => one !== service);
  if (LOCAL_ORIGINS.includes(permission) || others.some((one) => permissionFor(one) === permission)) return;
  await chrome.permissions.remove({ origins: [permission] }).catch(() => {});
}

// Why this cannot be the service, or null if it can. A browser takes what is
// after the `#` along when `/finish` sends it on, and so the code of the sign-in
// would go to whoever is there. Asked without cookies, as before a sign-in.
export async function whyNot(service) {
  let answer;
  try {
    answer = await fetch(`${service}/finish`, {
      redirect: "manual",
      credentials: "omit",
      cache: "no-store",
      signal: AbortSignal.timeout(10_000),
    });
  } catch {
    return "It does not answer. Is it running, and can you open it in this browser?";
  }
  if (answer.type === "opaqueredirect") {
    return (
      "Its page /finish sends the browser on to another address, which would get the code of your sign-in. " +
      "Enter the address that you end up at, or ask whoever runs the service to let /finish through without a sign-in."
    );
  }
  if (answer.status === 401 || answer.status === 403) {
    return "Something in front of it asks for a sign-in. Ask whoever runs the service to let /finish through without one.";
  }
  return answer.ok ? null : "It has no page to finish a sign-in. Is this the address of your Triple-C service?";
}

// Puts `page.js` into the pages of the services, those that are open too, or takes
// it out where there is no permission. An update of the extension ends it, so the
// background does this again. One after the other: the browser refuses an ID that
// is there.
export const link = () =>
  navigator.locks.request("link", async () => {
    await takeOver();
    const services = await getServices();
    const linked = await Promise.all(services.map(isLinked));
    const matches = [...new Set(services.filter((_, at) => linked[at]).map(permissionFor))];
    const [there] = await chrome.scripting.getRegisteredContentScripts({ ids: [PAGE] });
    if (there) await chrome.scripting.unregisterContentScripts({ ids: [PAGE] });
    if (matches.length === 0) return;
    await chrome.scripting.registerContentScripts([{ id: PAGE, js: ["page.js"], matches, runAt: "document_start" }]);
    const open = await chrome.tabs.query({ url: matches });
    // One may be closed by now, or be an error of the browser's.
    const put = ({ id }) => chrome.scripting.executeScript({ target: { tabId: id }, files: ["page.js"] }).catch(() => {});
    await Promise.all(open.map(put));
  });
