// The address of the service, which is all that is stored, and the permission
// for it.

const LOCAL_HOSTS = ["localhost", "127.0.0.1"];
const LOCAL_ORIGINS = LOCAL_HOSTS.map((host) => `http://${host}/*`);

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

export async function setService(service) {
  const before = await getService();
  await chrome.storage.local.set({ service });
  if (!before) return;
  const old = permissionFor(before);
  if (old !== permissionFor(service) && !LOCAL_ORIGINS.includes(old)) await chrome.permissions.remove({ origins: [old] });
}
