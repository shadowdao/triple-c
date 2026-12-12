/**
 * Helper text for reaching a model server that runs on the user's own machine
 * from inside a project container.
 *
 * Two mistakes produce the same symptom ("connection refused" / "not found")
 * and neither is visible from the config form, so the form says them out loud:
 *
 *  1. `localhost` / `127.0.0.1` in the URL. Inside the container that is the
 *     container itself, not the host.
 *  2. On Linux with Docker Engine, the server listening on loopback only.
 *     Triple-C maps `host.docker.internal` to the bridge gateway
 *     (`172.17.0.1`) on native engines, but Ollama binds `127.0.0.1:11434` and
 *     `llama-server` binds `127.0.0.1:8080` by default — neither answers on the
 *     bridge, and a host firewall can drop traffic arriving from `docker0`.
 *     (Docker Desktop forwards to the host's loopback, so it does not apply
 *     there.)
 */

/** The Ollama Cloud API root, as Claude Code's `ANTHROPIC_BASE_URL`. */
export const OLLAMA_CLOUD_BASE_URL = "https://ollama.com";

/** The default for a self-hosted Ollama reached from a container. */
export const OLLAMA_LOCAL_BASE_URL = "http://host.docker.internal:11434";

/** The host part of a URL-ish string, lowercased; "" when there is none. */
function hostOf(url: string): string {
  const rest = url.trim().replace(/^[a-z][a-z0-9+.-]*:\/\//i, "");
  const authority = rest.split(/[/?#]/)[0] ?? "";
  const host = authority.slice(authority.lastIndexOf("@") + 1);
  // [::1]:11434 → ::1
  if (host.startsWith("[")) return host.slice(1, host.indexOf("]")).toLowerCase();
  return host.split(":")[0].replace(/\.$/, "").toLowerCase();
}

/**
 * Mirrors `is_ollama_cloud_url` in `models/project.rs`: an https URL whose
 * host is exactly ollama.com (or www.), so a self-hosted name that merely
 * contains "ollama" is not taken for the cloud.
 */
export function isOllamaCloudUrl(url: string): boolean {
  // WHATWG parsing, as Claude Code (Node) will read the URL — a hand split
  // would take `https://evil.example\@ollama.com` for ollama.com while Node
  // sends it to evil.example. https only, and no userinfo.
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return false;
  }
  if (parsed.protocol !== "https:" || parsed.username || parsed.password) return false;
  const host = parsed.hostname.replace(/\.$/, "");
  return host === "ollama.com" || host === "www.ollama.com";
}

/** True when the URL points at the container's own loopback. */
export function isContainerLoopback(url: string): boolean {
  const host = hostOf(url);
  return host === "localhost" || host === "::1" || /^127\./.test(host);
}

/** True when the URL reaches the host machine through the Docker bridge. */
export function dialsDockerHost(url: string): boolean {
  const host = hostOf(url);
  return host === "host.docker.internal" || host === "172.17.0.1";
}

export type LocalServer = "ollama" | "llama_cpp";

export const LOOPBACK_IN_CONTAINER =
  "Inside the container, localhost is the container itself, not this machine. Use host.docker.internal to reach a server running here.";

/**
 * The Linux listen-address hint for `server`, or `null` when it does not
 * apply (not Linux, or the URL does not go through the Docker host).
 */
export function linuxListenHint(
  server: LocalServer,
  url: string,
  onLinux: boolean,
): string | null {
  if (!onLinux || !dialsDockerHost(url)) return null;
  if (server === "ollama") {
    return (
      "Linux: Ollama listens on 127.0.0.1 only by default, which containers cannot reach. " +
      'Run `sudo systemctl edit ollama`, add `[Service]` and `Environment="OLLAMA_HOST=0.0.0.0"`, ' +
      "then `sudo systemctl restart ollama`. If a firewall is on, allow port 11434 in on the docker0 " +
      "interface (ufw: `sudo ufw allow in on docker0 to any port 11434`). 0.0.0.0 also exposes Ollama " +
      "to your network unless the firewall blocks it."
    );
  }
  return (
    "Linux: llama-server listens on 127.0.0.1 only by default, which containers cannot reach. " +
    "Start it with `--host 0.0.0.0`, and if a firewall is on, allow its port in on the docker0 " +
    "interface (ufw: `sudo ufw allow in on docker0 to any port 8080`)."
  );
}
