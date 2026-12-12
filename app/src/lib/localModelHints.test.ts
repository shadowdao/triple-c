import { describe, it, expect } from "vitest";
import {
  dialsDockerHost,
  isContainerLoopback,
  isOllamaCloudUrl,
  linuxListenHint,
} from "./localModelHints";

describe("isOllamaCloudUrl", () => {
  it.each([
    "https://ollama.com",
    "https://ollama.com/",
    " https://OLLAMA.com ",
    "https://www.ollama.com",
    "https://ollama.com:443/v1",
    "HTTPS://ollama.com",
    "https://ollama.com./",
  ])("recognises %s", (url) => expect(isOllamaCloudUrl(url)).toBe(true));

  // Kept in step with `ollama_cloud_is_recognised_by_host_only` in Rust.
  it.each([
    "https://evil.example\\@ollama.com",
    "https://user:pass@ollama.com",
    "http://ollama.com",
    "ollama.com",
    "http://host.docker.internal:11434",
    "http://my-ollama.com.internal:11434",
    "https://notollama.com",
    "https://ollama.com.evil.example",
    "http://192.168.1.10:11434/ollama.com",
    "",
  ])("rejects %s", (url) => expect(isOllamaCloudUrl(url)).toBe(false));
});

describe("isContainerLoopback", () => {
  it.each(["http://localhost:11434", "http://127.0.0.1:11434", "http://[::1]:11434"])(
    "flags %s",
    (url) => expect(isContainerLoopback(url)).toBe(true),
  );
  it.each(["http://host.docker.internal:11434", "http://192.168.1.2:11434", "https://ollama.com"])(
    "leaves %s alone",
    (url) => expect(isContainerLoopback(url)).toBe(false),
  );
});

describe("linuxListenHint", () => {
  it("explains OLLAMA_HOST and the firewall for a host URL on Linux", () => {
    const hint = linuxListenHint("ollama", "http://host.docker.internal:11434", true);
    expect(hint).toContain("OLLAMA_HOST=0.0.0.0");
    expect(hint).toContain("docker0");
  });

  it("explains --host for llama-server", () => {
    expect(linuxListenHint("llama_cpp", "http://172.17.0.1:8080", true)).toContain(
      "--host 0.0.0.0",
    );
  });

  it("says nothing off Linux, for a remote server, or for the cloud", () => {
    expect(linuxListenHint("ollama", "http://host.docker.internal:11434", false)).toBeNull();
    expect(linuxListenHint("ollama", "http://192.168.1.2:11434", true)).toBeNull();
    expect(linuxListenHint("ollama", "https://ollama.com", true)).toBeNull();
    expect(dialsDockerHost("https://ollama.com")).toBe(false);
  });
});
