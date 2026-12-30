// The address of the service, which is all that is stored, and what the browser
// allows.

export const LOCAL_HOSTS = ["localhost", "127.0.0.1"];
const PAGE = "page";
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

export async function getService() {
  const { service } = await chrome.storage.local.get("service");
  return service ?? null;
}

// What a redirect needs. Firefox lets people take it away.
export const isAllowed = () => chrome.permissions.contains({ origins: LOCAL_ORIGINS });

// Only possible at once in answer to a click. What is there already is not asked
// for again.
export const askFor = (service) => chrome.permissions.request({ origins: [...LOCAL_ORIGINS, permissionFor(service)] });

// Whether it may speak with the pages of the service. Version 1.0 gave that
// permission back, and people can take it away.
export const isLinked = (service) => chrome.permissions.contains({ origins: [permissionFor(service)] });

// For an address that is not the service, or not any more.
export async function giveBack(service) {
  const permission = permissionFor(service);
  if (!LOCAL_ORIGINS.includes(permission)) await chrome.permissions.remove({ origins: [permission] }).catch(() => {});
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

export const setService = (service) => chrome.storage.local.set({ service });

// Puts `page.js` into the pages of the service, those that are open too, or takes
// it out where there is no permission. An update of the extension ends it, so the
// background does this again. One after the other: the browser refuses an ID that
// is there.
export const link = () =>
  navigator.locks.request("link", async () => {
    const service = await getService();
    const isAllowedThere = service !== null && (await isLinked(service));
    const matches = isAllowedThere ? [permissionFor(service)] : [];
    const [there] = await chrome.scripting.getRegisteredContentScripts({ ids: [PAGE] });
    if (there) await chrome.scripting.unregisterContentScripts({ ids: [PAGE] });
    if (!isAllowedThere) return;
    await chrome.scripting.registerContentScripts([{ id: PAGE, js: ["page.js"], matches, runAt: "document_start" }]);
    const open = await chrome.tabs.query({ url: matches });
    // One may be closed by now, or be an error of the browser's.
    const put = ({ id }) => chrome.scripting.executeScript({ target: { tabId: id }, files: ["page.js"] }).catch(() => {});
    await Promise.all(open.map(put));
  });
