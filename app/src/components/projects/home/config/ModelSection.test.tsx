import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import ModelSection, {
  BEDROCK_PROFILE_ON_AWS,
  DEFAULT_LLAMACPP_CONFIG,
  DEFAULT_OLLAMA_CONFIG,
} from "./ModelSection";
import { CUSTOM_ENDPOINT_BACKENDS } from "../../../../lib/types";
import type { AppSettings, Backend, Project } from "../../../../lib/types";
import { useAppState } from "../../../../store/appState";

const baseProject: Project = {
  id: "p1",
  name: "api-server",
  paths: [{ host_path: "/src/api", mount_name: "api" }],
  container_id: null,
  status: "stopped",
  backend: "anthropic",
  bedrock_config: null,
  ollama_config: null,
  llamacpp_config: null,
  openai_compatible_config: null,
  allow_docker_access: false,
  sandbox_mode_enabled: true,
  mission_control_enabled: false,
  auth_bridge_enabled: false,
  use_shared_auth_token: true,
  full_permissions: false,
  permission_mode: null,
  ssh_key_path: null,
  git_token: null,
  git_user_name: null,
  git_user_email: null,
  custom_env_vars: [],
  port_mappings: [],
  claude_instructions: null,
  claude_code_settings: null,
  renamed_session_names: {},
  marketplace_installs: [],
  marketplace_disabled: [],
  memory_limit: { mode: "default" },
  pids_limit: { mode: "default" },
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

const TOGGLE = "Use the shared Claude token";

const save = vi.fn().mockResolvedValue(true);

function renderSection(over: Partial<Project> = {}, disabled = false) {
  return render(
    <ModelSection
      project={{ ...baseProject, ...over }}
      save={save}
      disabled={disabled}
    />,
  );
}

describe("ModelSection — shared auth token toggle", () => {
  beforeEach(() => vi.clearAllMocks());

  it("renders for the Anthropic backend", () => {
    renderSection();
    expect(screen.getByRole("switch", { name: TOGGLE })).toBeInTheDocument();
  });

  it.each<Backend>(["bedrock", "ollama", "llama_cpp", "open_ai_compatible"])(
    "is hidden for the %s backend",
    (backend) => {
      renderSection({ backend });
      expect(screen.queryByRole("switch", { name: TOGGLE })).not.toBeInTheDocument();
    },
  );

  it("defaults to on, including for data written before the field existed", () => {
    renderSection();
    expect(screen.getByRole("switch", { name: TOGGLE })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    const legacy = { ...baseProject } as Partial<Project>;
    delete legacy.use_shared_auth_token;
    renderSection(legacy);
    expect(screen.getAllByRole("switch", { name: TOGGLE })[1]).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("saves the opt-out and explains the consequence", () => {
    renderSection();
    fireEvent.click(screen.getByRole("switch", { name: TOGGLE }));
    expect(save).toHaveBeenCalledWith({ use_shared_auth_token: false });

    renderSection({ use_shared_auth_token: false });
    expect(screen.getByText(/needs its own `claude login`/)).toBeInTheDocument();
  });

  it("follows the container-stopped rule like the rest of the group", () => {
    renderSection({}, true);
    expect(screen.getByRole("switch", { name: TOGGLE })).toBeDisabled();
  });
});

describe("ModelSection — llama.cpp backend", () => {
  beforeEach(() => vi.clearAllMocks());

  it("is offered as a backend choice", () => {
    renderSection();
    expect(
      screen.getByRole("option", { name: "llama.cpp" }),
    ).toBeInTheDocument();
  });

  it("seeds llama-server's default port when the backend is first chosen", () => {
    renderSection();
    fireEvent.change(screen.getByLabelText("Backend"), {
      target: { value: "llama_cpp" },
    });
    expect(save).toHaveBeenCalledWith({
      backend: "llama_cpp",
      llamacpp_config: DEFAULT_LLAMACPP_CONFIG,
    });
    expect(DEFAULT_LLAMACPP_CONFIG.base_url).toContain(":8080");
  });

  it("does not clobber an existing config when re-selected", () => {
    renderSection({
      backend: "ollama",
      llamacpp_config: {
        base_url: "http://gpu-box:9090",
        model_id: "mine",
        haiku_model_id: null,
      },
    });
    fireEvent.change(screen.getByLabelText("Backend"), {
      target: { value: "llama_cpp" },
    });
    expect(save).toHaveBeenCalledWith({ backend: "llama_cpp" });
  });

  it("saves the base URL and model on blur", () => {
    renderSection({ backend: "llama_cpp" });

    const url = screen.getByLabelText("Base URL");
    fireEvent.change(url, { target: { value: "http://gpu-box:8080" } });
    fireEvent.blur(url);
    expect(save).toHaveBeenCalledWith({
      llamacpp_config: { ...DEFAULT_LLAMACPP_CONFIG, base_url: "http://gpu-box:8080" },
    });

    const model = screen.getByLabelText("Model");
    fireEvent.change(model, { target: { value: "qwen3.5-coder-30b" } });
    fireEvent.blur(model);
    expect(save).toHaveBeenCalledWith({
      llamacpp_config: { ...DEFAULT_LLAMACPP_CONFIG, model_id: "qwen3.5-coder-30b" },
    });
  });
});

describe("ModelSection — background (haiku) model override", () => {
  beforeEach(() => vi.clearAllMocks());

  it("covers exactly the backends that point at a custom endpoint", () => {
    expect([...CUSTOM_ENDPOINT_BACKENDS]).toEqual([
      "ollama",
      "llama_cpp",
      "open_ai_compatible",
    ]);
  });

  it.each([...CUSTOM_ENDPOINT_BACKENDS])("is offered for the %s backend", (backend) => {
    renderSection({ backend });
    const field = screen.getByLabelText("Background model");
    expect(field).toBeInTheDocument();
    // Blank is the documented default — it reuses the main model.
    expect(field).toHaveValue("");
    expect(field).toHaveAttribute("placeholder", "(same as the model above)");
  });

  it.each<Backend>(["anthropic", "bedrock"])(
    "is not offered for the %s backend, which keeps Claude Code's defaults",
    (backend) => {
      renderSection({ backend });
      expect(screen.queryByLabelText("Background model")).not.toBeInTheDocument();
    },
  );

  it("saves a trimmed override, and clears it back to null when blanked", () => {
    renderSection({ backend: "ollama" });
    // The default spells the key out as null; an untouched secret is dropped
    // from the patch rather than sent as null (which would delete it).
    const { api_key: _untouched, ...OLLAMA_DEFAULT_SAVED } = DEFAULT_OLLAMA_CONFIG;
    const field = screen.getByLabelText("Background model");

    fireEvent.change(field, { target: { value: "  qwen3.5:3b  " } });
    fireEvent.blur(field);
    expect(save).toHaveBeenCalledWith({
      ollama_config: { ...OLLAMA_DEFAULT_SAVED, haiku_model_id: "qwen3.5:3b" },
    });

    fireEvent.change(field, { target: { value: "   " } });
    fireEvent.blur(field);
    expect(save).toHaveBeenCalledWith({
      ollama_config: { ...OLLAMA_DEFAULT_SAVED, haiku_model_id: null },
    });
  });

  it("shows an existing override and explains what it is for", () => {
    renderSection({
      backend: "llama_cpp",
      llamacpp_config: {
        base_url: "http://host.docker.internal:8080",
        model_id: "big",
        haiku_model_id: "small",
      },
    });
    expect(screen.getByLabelText("Background model")).toHaveValue("small");
    expect(screen.getByText(/background work/i)).toBeInTheDocument();
  });
});

describe("ModelSection — Bedrock on AWS", () => {
  const bedrock = (auth_method: "profile" | "static_credentials" | "bearer_token") => ({
    backend: "bedrock" as const,
    bedrock_config: {
      auth_method,
      aws_region: "us-east-1",
      aws_access_key_id: null,
      aws_secret_access_key: null,
      aws_session_token: null,
      aws_profile: "dev",
      aws_bearer_token: null,
      model_id: null,
      service_tier: null,
      disable_prompt_caching: false,
    } as unknown as Project["bedrock_config"],
  });

  it("warns that a named profile can't work in an AWS workspace", () => {
    renderSection({ ...bedrock("profile"), host_id: "c1" } as Partial<Project>);
    expect(screen.getByText(BEDROCK_PROFILE_ON_AWS)).toBeInTheDocument();
  });

  it("says nothing for a local project or another auth method", () => {
    const { unmount } = renderSection(bedrock("profile"));
    expect(screen.queryByText(BEDROCK_PROFILE_ON_AWS)).toBeNull();
    unmount();
    renderSection({ ...bedrock("static_credentials"), host_id: "c1" } as Partial<Project>);
    expect(screen.queryByText(BEDROCK_PROFILE_ON_AWS)).toBeNull();
  });
});

describe("ModelSection — Ollama Cloud", () => {
  beforeEach(() => vi.clearAllMocks());

  const ollama = (base_url: string) => ({
    backend: "ollama" as const,
    // As Rust sends it: the write-only key is absent, not null.
    ollama_config: { base_url, model_id: "m", haiku_model_id: null },
  });

  it("switching to the cloud sets ollama.com and offers an API key field", () => {
    renderSection(ollama("http://host.docker.internal:11434"));
    expect(screen.queryByLabelText("API key")).not.toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Connection"), { target: { value: "cloud" } });
    // No key in the patch: switching must not touch a stored secret.
    expect(save).toHaveBeenCalledWith({
      ollama_config: { base_url: "https://ollama.com", model_id: "m", haiku_model_id: null },
    });
    expect(screen.getByLabelText("API key")).toBeInTheDocument();
    expect(screen.queryByLabelText("Base URL")).not.toBeInTheDocument();
  });

  it("saves a typed key, and leaves the stored one alone on a bare blur", () => {
    renderSection(ollama("https://ollama.com"));
    const key = screen.getByLabelText("API key");

    fireEvent.blur(key);
    expect(save).toHaveBeenLastCalledWith({
      ollama_config: { base_url: "https://ollama.com", model_id: "m", haiku_model_id: null },
    });

    fireEvent.change(key, { target: { value: "fake-key" } });
    fireEvent.blur(key);
    expect(save).toHaveBeenLastCalledWith({
      ollama_config: {
        base_url: "https://ollama.com",
        model_id: "m",
        haiku_model_id: null,
        api_key: "fake-key",
      },
    });
  });

  it("typing the cloud URL into Base URL saves it before the key field replaces it", () => {
    renderSection(ollama("http://host.docker.internal:11434"));
    fireEvent.change(screen.getByLabelText("Base URL"), {
      target: { value: "https://ollama.com" },
    });
    // The field is gone, so its blur never fires: the URL must already be saved.
    expect(save).toHaveBeenCalledWith({
      ollama_config: { base_url: "https://ollama.com", model_id: "m", haiku_model_id: null },
    });
    expect(screen.queryByLabelText("Base URL")).not.toBeInTheDocument();
    expect(screen.getByLabelText("API key")).toBeInTheDocument();
  });

  it("switching back to a local server clears the key", () => {
    renderSection(ollama("https://ollama.com"));
    fireEvent.change(screen.getByLabelText("Connection"), { target: { value: "local" } });
    expect(save).toHaveBeenCalledWith({
      ollama_config: {
        base_url: DEFAULT_OLLAMA_CONFIG.base_url,
        model_id: "m",
        haiku_model_id: null,
        api_key: null,
      },
    });
  });

  it("warns that localhost is the container itself", () => {
    renderSection(ollama("http://localhost:11434"));
    expect(screen.getByRole("alert")).toHaveTextContent("localhost is the container itself");
  });

  it("gives the Linux listen-address hint only on Linux", () => {
    renderSection(ollama("http://host.docker.internal:11434"));
    expect(screen.queryByText(/OLLAMA_HOST=0\.0\.0\.0/)).not.toBeInTheDocument();

    const ua = vi
      .spyOn(navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15");
    try {
      renderSection(ollama("http://host.docker.internal:11434"));
      expect(screen.getByText(/OLLAMA_HOST=0\.0\.0\.0/)).toBeInTheDocument();
    } finally {
      ua.mockRestore();
    }
  });

  it("a typed key does not reappear after Cloud → Local → Cloud", () => {
    const { rerender } = renderSection(ollama("https://ollama.com"));
    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "fake-key" } });
    fireEvent.change(screen.getByLabelText("Connection"), { target: { value: "local" } });
    fireEvent.change(screen.getByLabelText("Connection"), { target: { value: "cloud" } });
    rerender(
      <ModelSection
        project={{ ...baseProject, ...ollama("https://ollama.com") }}
        save={save}
        disabled={false}
      />,
    );
    expect(screen.getByLabelText("API key")).toHaveValue("");
  });

  it("treats a cloud global default as cloud when the project URL is blank", () => {
    const before = useAppState.getState().appSettings;
    useAppState.setState({
      appSettings: {
        ...(before ?? {}),
        global_ollama: {
          base_url: "https://ollama.com",
          default_model_id: null,
          default_haiku_model_id: null,
        },
      } as AppSettings,
    });
    try {
      renderSection(ollama(""));
      expect(screen.getByLabelText("Connection")).toHaveValue("cloud");
      expect(screen.getByLabelText("API key")).toBeInTheDocument();
    } finally {
      useAppState.setState({ appSettings: before });
    }
  });
});
