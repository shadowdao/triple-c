import { useSettings } from "../../hooks/useSettings";
import Tooltip from "../ui/Tooltip";

export default function OllamaSettings() {
  const { appSettings, saveSettings } = useSettings();

  const globalOllama = appSettings?.global_ollama ?? {
    base_url: null,
    default_model_id: null,
    default_haiku_model_id: null,
  };

  const handleChange = async (
    field: "base_url" | "default_model_id" | "default_haiku_model_id",
    value: string,
  ) => {
    if (!appSettings) return;
    await saveSettings({
      ...appSettings,
      global_ollama: { ...globalOllama, [field]: value || null },
    });
  };

  return (
    <div>
      <label className="block text-sm font-medium mb-2">Ollama Configuration</label>
      <div className="space-y-3 text-sm">
        <p className="text-xs text-[var(--text-secondary)]">
          Global Ollama defaults. Used when a per-project field is blank.
          Changes here require a container rebuild to take effect.
        </p>

        <div>
          <span className="text-[var(--text-secondary)] text-xs block mb-1">Default Base URL<Tooltip text="URL of your Ollama server, or https://ollama.com for Ollama Cloud. Used when a per-project Ollama base URL is blank. The Ollama Cloud API key is set per project, under Config → Model." /></span>
          <input
            type="text"
            value={globalOllama.base_url ?? ""}
            onChange={(e) => handleChange("base_url", e.target.value)}
            placeholder="http://host.docker.internal:11434"
            className="w-full px-2 py-1.5 text-xs bg-[var(--bg-primary)] border border-[var(--border-color)] rounded focus:border-[var(--accent)]"
          />
        </div>

        <div>
          <span className="text-[var(--text-secondary)] text-xs block mb-1">Default Model<Tooltip text="Default Ollama model name. Used when a per-project Ollama model is blank." /></span>
          <input
            type="text"
            value={globalOllama.default_model_id ?? ""}
            onChange={(e) => handleChange("default_model_id", e.target.value)}
            placeholder="qwen3.5:27b"
            className="w-full px-2 py-1.5 text-xs bg-[var(--bg-primary)] border border-[var(--border-color)] rounded focus:border-[var(--accent)]"
          />
        </div>

        <div>
          <span className="text-[var(--text-secondary)] text-xs block mb-1">Default Background Model<span className="text-[var(--text-disabled)]"> (optional)</span><Tooltip text="What the `haiku` alias resolves to, which is also what Claude Code uses for background work such as titles and summaries. Leave blank to reuse the model above — only set this if you have pulled a second, smaller model." /></span>
          <input
            type="text"
            value={globalOllama.default_haiku_model_id ?? ""}
            onChange={(e) => handleChange("default_haiku_model_id", e.target.value)}
            placeholder="(same as the model above)"
            className="w-full px-2 py-1.5 text-xs bg-[var(--bg-primary)] border border-[var(--border-color)] rounded focus:border-[var(--accent)]"
          />
        </div>
      </div>
    </div>
  );
}
