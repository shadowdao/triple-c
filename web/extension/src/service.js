// The address of the service, which is all that is stored, and the permission
// for it.

const LOCAL_HOSTS = ["localhost", "127.0.0.1"];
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

const origins = (service) => ({ origins: [...LOCAL_ORIGINS, permissionFor(service)] });

export const isAllowed = (service) => chrome.permissions.contains(origins(service));

// Only possible at once in answer to a click. Those for `localhost` are asked
// for too, because Firefox lets people take them away; what is there already is
// not asked for again.
export const askFor = (service) => chrome.permissions.request(origins(service));

// Gives back the permission for `service`, unless `kept` needs it. If the browser
// keeps it, it is in the browser's own list, where anybody can take it away.
async function giveBack(service, kept) {
  const permission = permissionFor(service);
  if (LOCAL_ORIGINS.includes(permission) || (kept && permission === permissionFor(kept))) return;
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
  return answer.ok ? null : "It has no page to finish a sign-in. Is this the address of your Triple-C service?";
}

export const forget = async (service) => giveBack(service, await getService());

export async function setService(service) {
  const before = await getService();
  await chrome.storage.local.set({ service });
  if (before) await giveBack(before, service);
}
