import { useEffect, useState } from "react";
import { useSecretField, withoutUntouchedSecrets } from "../../../../hooks/useSecretField";
import type {
  Backend,
  BedrockAuthMethod,
  BedrockConfig,
  LlamaCppConfig,
  OllamaConfig,
  OpenAiCompatibleConfig,
  Project,
} from "../../../../lib/types";
import { CUSTOM_ENDPOINT_BACKENDS } from "../../../../lib/types";
import Field, {
  ConfigGroup,
  SwitchRow,
  monoInputClass,
  selectClass,
} from "../../../ui/Field";
import Toggle from "../../../ui/Toggle";
import {
  GATEWAY_SIDECAR_HINT,
  GATEWAY_SIDECAR_LABEL,
  GATEWAY_SIDECAR_ON_NOTE,
  gatewaySidecarProblem,
  isAwsProject,
  localEndpointProblem,
} from "../../../../lib/awsWorkspace";
import { useAppState } from "../../../../store/appState";
import { isLinuxWebview } from "../../../../lib/terminalRenderer";
import {
  LOOPBACK_IN_CONTAINER,
  OLLAMA_CLOUD_BASE_URL,
  OLLAMA_LOCAL_BASE_URL,
  isContainerLoopback,
  isOllamaCloudUrl,
  linuxListenHint,
} from "../../../../lib/localModelHints";

/** P6: an AWS workspace can reach a local model only over the network. */
const LOCAL_MODEL_ON_AWS =
  "This project runs on AWS: the URL must be reachable from the AWS task, so host.docker.internal, localhost and this machine's LAN addresses will not work.";

export const BEDROCK_PROFILE_ON_AWS =
  "This project runs on AWS: a named profile is read from ~/.aws on this machine, which the AWS workspace does not have, and an SSO login cannot be refreshed there. Use static keys or a bearer token instead.";

/** Bedrock fields held in the OS keychain, never serialized back to us. */
const BEDROCK_SECRET_KEYS = [
  "aws_access_key_id",
  "aws_secret_access_key",
  "aws_session_token",
  "aws_bearer_token",
] as const;

/** The same, for the OpenAI-compatible backend. */
const OPENAI_SECRET_KEYS = ["api_key"] as const;

/** The same, for Ollama (the Ollama Cloud API key). */
const OLLAMA_SECRET_KEYS = ["api_key"] as const;

export const DEFAULT_BEDROCK_CONFIG: BedrockConfig = {
  auth_method: "static_credentials",
  aws_region: "us-east-1",
  aws_access_key_id: null,
  aws_secret_access_key: null,
  aws_session_token: null,
  aws_profile: null,
  aws_bearer_token: null,
  model_id: null,
  disable_prompt_caching: false,
  service_tier: null,
};

export const DEFAULT_OLLAMA_CONFIG: OllamaConfig = {
  base_url: OLLAMA_LOCAL_BASE_URL,
  model_id: null,
  haiku_model_id: null,
  api_key: null,
};

/** `llama-server` listens on port 8080 unless `--port` says otherwise. */
export const DEFAULT_LLAMACPP_CONFIG: LlamaCppConfig = {
  base_url: "http://host.docker.internal:8080",
  model_id: null,
  haiku_model_id: null,
};

export const DEFAULT_OPENAI_COMPATIBLE_CONFIG: OpenAiCompatibleConfig = {
  base_url: "http://host.docker.internal:4000",
  api_key: null,
  model_id: null,
  haiku_model_id: null,
};

/** Shown under the optional per-backend Haiku override. Kept in one place so
 *  all three custom-endpoint backends explain it identically. */
const HAIKU_HINT =
  "Optional. Claude Code resolves the `haiku` alias to this, and uses it for background work such as conversation titles. Leave blank to reuse the model above — that is what stops background calls failing against a server that only serves one model.";

interface Props {
  project: Project;
  save: (patch: Partial<Project>) => Promise<boolean>;
  disabled: boolean;
}

export default function ModelSection({ project, save, disabled }: Props) {
  const bedrock = project.bedrock_config ?? DEFAULT_BEDROCK_CONFIG;

  // Local text state — saved on blur, not on every keystroke.
  const [bedrockRegion, setBedrockRegion] = useState(bedrock.aws_region);
  // Secrets are never seeded from `project` — see `useSecretField`.
  const accessKeyId = useSecretField(project.id);
  const secretKey = useSecretField(project.id);
  const sessionToken = useSecretField(project.id);
  const [profile, setProfile] = useState(bedrock.aws_profile ?? "");
  const bearerToken = useSecretField(project.id);
  const [bedrockModelId, setBedrockModelId] = useState(bedrock.model_id ?? "");
  const [serviceTier, setServiceTier] = useState(bedrock.service_tier ?? "");

  const [ollamaBaseUrl, setOllamaBaseUrl] = useState(
    project.ollama_config?.base_url ?? DEFAULT_OLLAMA_CONFIG.base_url,
  );
  const [ollamaModelId, setOllamaModelId] = useState(
    project.ollama_config?.model_id ?? "",
  );
  const [ollamaHaikuModelId, setOllamaHaikuModelId] = useState(
    project.ollama_config?.haiku_model_id ?? "",
  );
  const ollamaApiKey = useSecretField(project.id);

  const [llamaCppBaseUrl, setLlamaCppBaseUrl] = useState(
    project.llamacpp_config?.base_url ?? DEFAULT_LLAMACPP_CONFIG.base_url,
  );
  const [llamaCppModelId, setLlamaCppModelId] = useState(
    project.llamacpp_config?.model_id ?? "",
  );
  const [llamaCppHaikuModelId, setLlamaCppHaikuModelId] = useState(
    project.llamacpp_config?.haiku_model_id ?? "",
  );

  const [oaiBaseUrl, setOaiBaseUrl] = useState(
    project.openai_compatible_config?.base_url ??
      DEFAULT_OPENAI_COMPATIBLE_CONFIG.base_url,
  );
  const oaiApiKey = useSecretField(project.id);
  const [oaiModelId, setOaiModelId] = useState(
    project.openai_compatible_config?.model_id ?? "",
  );
  const [oaiHaikuModelId, setOaiHaikuModelId] = useState(
    project.openai_compatible_config?.haiku_model_id ?? "",
  );

  // Secret fields are deliberately absent here: `useSecretField` owns its own
  // reset, and re-seeding one from `project` would write an empty string over
  // whatever the user had half-typed on any unrelated project update.
  useEffect(() => {
    const bc = project.bedrock_config ?? DEFAULT_BEDROCK_CONFIG;
    setBedrockRegion(bc.aws_region);
    setProfile(bc.aws_profile ?? "");
    setBedrockModelId(bc.model_id ?? "");
    setServiceTier(bc.service_tier ?? "");
    setOllamaBaseUrl(project.ollama_config?.base_url ?? DEFAULT_OLLAMA_CONFIG.base_url);
    setOllamaModelId(project.ollama_config?.model_id ?? "");
    setOllamaHaikuModelId(project.ollama_config?.haiku_model_id ?? "");
    setLlamaCppBaseUrl(
      project.llamacpp_config?.base_url ?? DEFAULT_LLAMACPP_CONFIG.base_url,
    );
    setLlamaCppModelId(project.llamacpp_config?.model_id ?? "");
    setLlamaCppHaikuModelId(project.llamacpp_config?.haiku_model_id ?? "");
    setOaiBaseUrl(
      project.openai_compatible_config?.base_url ??
        DEFAULT_OPENAI_COMPATIBLE_CONFIG.base_url,
    );
    setOaiModelId(project.openai_compatible_config?.model_id ?? "");
    setOaiHaikuModelId(project.openai_compatible_config?.haiku_model_id ?? "");
  }, [project]);

  const saveBedrock = (patch: Partial<BedrockConfig>) =>
    save({
      bedrock_config: withoutUntouchedSecrets(
        { ...bedrock, ...patch },
        patch,
        BEDROCK_SECRET_KEYS,
      ),
    });

  const saveOllama = (patch: Partial<OllamaConfig>) =>
    save({
      ollama_config: withoutUntouchedSecrets(
        { ...(project.ollama_config ?? DEFAULT_OLLAMA_CONFIG), ...patch },
        patch,
        OLLAMA_SECRET_KEYS,
      ),
    });

  const saveLlamaCpp = (patch: Partial<LlamaCppConfig>) =>
    save({
      llamacpp_config: {
        ...(project.llamacpp_config ?? DEFAULT_LLAMACPP_CONFIG),
        ...patch,
      },
    });

  const saveOpenAi = (patch: Partial<OpenAiCompatibleConfig>) =>
    save({
      openai_compatible_config: withoutUntouchedSecrets(
        {
          ...(project.openai_compatible_config ?? DEFAULT_OPENAI_COMPATIBLE_CONFIG),
          ...patch,
        },
        patch,
        OPENAI_SECRET_KEYS,
      ),
    });

  // Defaults to on: projects created before the field existed, and any data
  // that predates it, should still pick the shared token up.
  const useSharedToken = project.use_shared_auth_token !== false;

  const aws = isAwsProject(project);
  // Derived from the URL rather than stored: the URL is what decides where
  // requests go, so the two can never disagree. A blank project URL falls
  // back to the global default — the same resolution the start check and the
  // container env use — so a cloud global default still shows the key field.
  const globalOllamaUrl = useAppState((s) => s.appSettings?.global_ollama?.base_url ?? null);
  const effectiveOllamaUrl = ollamaBaseUrl.trim() || (globalOllamaUrl ?? "").trim();
  const ollamaCloud = isOllamaCloudUrl(effectiveOllamaUrl);
  const setOllamaConnection = (cloud: boolean) => {
    if (cloud === ollamaCloud) return;
    const base_url = cloud ? OLLAMA_CLOUD_BASE_URL : OLLAMA_LOCAL_BASE_URL;
    setOllamaBaseUrl(base_url);
    // Leaving the cloud clears the key, so an Ollama account key is never
    // sent as a bearer token to whatever server the URL is changed to next.
    if (!cloud) ollamaApiKey.reset();
    saveOllama(cloud ? { base_url } : { base_url, api_key: null });
  };
  // The listen-address advice is for Docker Engine on Linux; AWS projects
  // get their own (stronger) warning above instead.
  const onLinux =
    typeof navigator !== "undefined" && isLinuxWebview(navigator.userAgent);
  const ollamaLinuxHint = aws ? null : linuxListenHint("ollama", ollamaBaseUrl, onLinux);
  const llamaCppLinuxHint = aws ? null : linuxListenHint("llama_cpp", llamaCppBaseUrl, onLinux);
  const gateway = useAppState((s) => s.appSettings?.gateway ?? null);
  const savedBaseUrl =
    project.backend === "ollama"
      ? (project.ollama_config ?? DEFAULT_OLLAMA_CONFIG).base_url
      : project.backend === "llama_cpp"
        ? (project.llamacpp_config ?? DEFAULT_LLAMACPP_CONFIG).base_url
        : project.backend === "open_ai_compatible"
          ? (project.openai_compatible_config ?? DEFAULT_OPENAI_COMPATIBLE_CONFIG).base_url
          : null;
  // Q7: with the sidecar, Claude Code talks to the gateway in the task, so
  // the typed base URL is not used on AWS and its warning would mislead.
  const sidecarOn = aws && project.aws?.gateway_sidecar === true;
  const sidecarProblem = aws ? gatewaySidecarProblem(project, gateway) : null;
  const endpointProblem =
    aws && savedBaseUrl
      ? localEndpointProblem(savedBaseUrl, gateway?.enabled ? gateway.port : null)
      : null;

  const handleBackendChange = (mode: Backend) => {
    const patch: Partial<Project> = { backend: mode };
    // The sidecar needs this backend: leaving it turns the sidecar off.
    if (sidecarOn && mode !== "open_ai_compatible" && project.aws)
      patch.aws = { ...project.aws, gateway_sidecar: false };
    if (mode === "bedrock" && !project.bedrock_config)
      patch.bedrock_config = DEFAULT_BEDROCK_CONFIG;
    if (mode === "ollama" && !project.ollama_config)
      patch.ollama_config = DEFAULT_OLLAMA_CONFIG;
    if (mode === "llama_cpp" && !project.llamacpp_config)
      patch.llamacpp_config = DEFAULT_LLAMACPP_CONFIG;
    if (mode === "open_ai_compatible" && !project.openai_compatible_config)
      patch.openai_compatible_config = DEFAULT_OPENAI_COMPATIBLE_CONFIG;
    save(patch);
  };

  return (
    <ConfigGroup title="Model" description="Which provider serves this project's Claude.">
      <Field
        label="Backend"
        hint="Anthropic connects directly via OAuth (run `claude login` in a terminal). Bedrock routes through AWS. Ollama, llama.cpp and OpenAI Compatible point at any endpoint that implements the Anthropic Messages API."
      >
        {(id) => (
          <select
            id={id}
            value={project.backend}
            onChange={(e) => handleBackendChange(e.target.value as Backend)}
            disabled={disabled}
            className={selectClass}
          >
            <option value="anthropic">Anthropic</option>
            <option value="bedrock">Bedrock</option>
            <option value="ollama">Ollama</option>
            <option value="llama_cpp">llama.cpp</option>
            <option value="open_ai_compatible">OpenAI Compatible</option>
          </select>
        )}
      </Field>
      {aws && CUSTOM_ENDPOINT_BACKENDS.includes(project.backend) && !sidecarOn && (
        <div
          role="note"
          className="px-2 py-1.5 space-y-1 text-xs text-[var(--warning)] bg-[var(--warning-muted)] border border-[var(--warning)]/30 rounded-[var(--radius-control)]"
        >
          <p>{LOCAL_MODEL_ON_AWS}</p>
          {endpointProblem && <p>{endpointProblem}</p>}
        </div>
      )}
      {aws && project.backend === "open_ai_compatible" && project.aws && (
        <div className="space-y-2">
          <SwitchRow
            label={GATEWAY_SIDECAR_LABEL}
            hint={GATEWAY_SIDECAR_HINT}
            control={
              <Toggle
                label={GATEWAY_SIDECAR_LABEL}
                checked={sidecarOn}
                onChange={(value) =>
                  save({ aws: { ...project.aws!, gateway_sidecar: value } })
                }
                // Turning it off is always allowed; on only when it can run.
                disabled={disabled || (!sidecarOn && sidecarProblem !== null)}
              />
            }
          />
          {sidecarProblem && (
            <p role="alert" className="text-xs text-[var(--warning)]">
              {sidecarProblem}
            </p>
          )}
          {sidecarOn && (
            <p role="note" aria-label="LLM gateway sidecar" className="text-xs text-[var(--text-secondary)]">
              {GATEWAY_SIDECAR_ON_NOTE}
            </p>
          )}
        </div>
      )}

      {/* Only Anthropic reads CLAUDE_CODE_OAUTH_TOKEN; the other backends
          authenticate through their own credentials entirely. */}
      {project.backend === "anthropic" && (
        <div className="pt-2 border-t border-[var(--border-color)]">
          <SwitchRow
            label="Use the shared Claude token"
            hint={
              useSharedToken
                ? "Signs in with the shared token from Settings → Claude Authentication, so this container needs no `claude login` of its own."
                : "This project is opted out: it ignores the shared token and needs its own `claude login` inside the container."
            }
            control={
              <Toggle
                label="Use the shared Claude token"
                checked={useSharedToken}
                onChange={(value) => save({ use_shared_auth_token: value })}
                disabled={disabled}
              />
            }
          />
        </div>
      )}

      {project.backend === "bedrock" && (
        <div className="space-y-4 pt-2 border-t border-[var(--border-color)]">
          <Field label="Authentication method" hint="How the container proves its identity to Bedrock.">
            {(id) => (
              <select
                id={id}
                value={bedrock.auth_method}
                onChange={(e) =>
                  saveBedrock({ auth_method: e.target.value as BedrockAuthMethod })
                }
                disabled={disabled}
                className={selectClass}
              >
                <option value="static_credentials">Static keys</option>
                <option value="profile">Named profile</option>
                <option value="bearer_token">Bearer token</option>
              </select>
            )}
          </Field>

          <Field label="AWS region" hint="Region where your Bedrock endpoint is available.">
            {(id) => (
              <input
                id={id}
                value={bedrockRegion}
                onChange={(e) => setBedrockRegion(e.target.value)}
                onBlur={() => saveBedrock({ aws_region: bedrockRegion })}
                placeholder="us-east-1"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>

          {bedrock.auth_method === "static_credentials" && (
            <>
              <Field label="Access key ID" hint="IAM access key used for Bedrock API calls.">
                {(id) => (
                  <input
                    id={id}
                    value={accessKeyId.value}
                    onChange={(e) => accessKeyId.setValue(e.target.value)}
                    onBlur={() => saveBedrock(accessKeyId.patch("aws_access_key_id"))}
                    placeholder="AKIA…"
                    disabled={disabled}
                    className={monoInputClass}
                  />
                )}
              </Field>
              <Field
                label="Secret access key"
                hint="Stored locally and injected as an env var into the container."
              >
                {(id) => (
                  <input
                    id={id}
                    type="password"
                    value={secretKey.value}
                    onChange={(e) => secretKey.setValue(e.target.value)}
                    onBlur={() =>
                      saveBedrock(secretKey.patch("aws_secret_access_key"))
                    }
                    disabled={disabled}
                    className={monoInputClass}
                  />
                )}
              </Field>
              <Field
                label="Session token"
                hint="Optional — for assumed-role or MFA-based credentials."
              >
                {(id) => (
                  <input
                    id={id}
                    type="password"
                    value={sessionToken.value}
                    onChange={(e) => sessionToken.setValue(e.target.value)}
                    onBlur={() =>
                      saveBedrock(sessionToken.patch("aws_session_token"))
                    }
                    disabled={disabled}
                    className={monoInputClass}
                  />
                )}
              </Field>
            </>
          )}

          {bedrock.auth_method === "profile" && aws && (
            <p
              role="note"
              className="px-2 py-1.5 text-xs text-[var(--warning)] bg-[var(--warning-muted)] border border-[var(--warning)]/30 rounded-[var(--radius-control)]"
            >
              {BEDROCK_PROFILE_ON_AWS}
            </p>
          )}

          {bedrock.auth_method === "profile" && (
            <Field
              label="AWS profile"
              hint="Named profile from your AWS config/credentials files."
            >
              {(id) => (
                <input
                  id={id}
                  value={profile}
                  onChange={(e) => setProfile(e.target.value)}
                  onBlur={() => saveBedrock({ aws_profile: profile || null })}
                  placeholder="default"
                  disabled={disabled}
                  className={monoInputClass}
                />
              )}
            </Field>
          )}

          {bedrock.auth_method === "bearer_token" && (
            <Field
              label="Bearer token"
              hint="SSO or identity-center token for Bedrock authentication."
            >
              {(id) => (
                <input
                  id={id}
                  type="password"
                  value={bearerToken.value}
                  onChange={(e) => bearerToken.setValue(e.target.value)}
                  onBlur={() => saveBedrock(bearerToken.patch("aws_bearer_token"))}
                  disabled={disabled}
                  className={monoInputClass}
                />
              )}
            </Field>
          )}

          <Field label="Model ID" hint="Optional override. Leave blank for Claude's default.">
            {(id) => (
              <input
                id={id}
                value={bedrockModelId}
                onChange={(e) => setBedrockModelId(e.target.value)}
                onBlur={() => saveBedrock({ model_id: bedrockModelId || null })}
                placeholder="anthropic.claude-sonnet-4-20250514-v1:0"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>

          <Field
            label="Service tier"
            hint="Optional — sets ANTHROPIC_BEDROCK_SERVICE_TIER (e.g. “priority”)."
          >
            {(id) => (
              <input
                id={id}
                value={serviceTier}
                onChange={(e) => setServiceTier(e.target.value)}
                onBlur={() => saveBedrock({ service_tier: serviceTier.trim() || null })}
                placeholder="(account default)"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
        </div>
      )}

      {project.backend === "ollama" && (
        <div className="space-y-4 pt-2 border-t border-[var(--border-color)]">
          <Field
            label="Connection"
            hint="Ollama Cloud runs models on ollama.com with your account's API key — nothing to install or pull. Local server is an Ollama you run yourself, on this machine or elsewhere."
          >
            {(id) => (
              <select
                id={id}
                value={ollamaCloud ? "cloud" : "local"}
                onChange={(e) => setOllamaConnection(e.target.value === "cloud")}
                disabled={disabled}
                className={selectClass}
              >
                <option value="local">Local server</option>
                <option value="cloud">Ollama Cloud</option>
              </select>
            )}
          </Field>
          {ollamaCloud ? (
            <Field
              label="API key"
              hint={
                <>
                  Required. Create one at{" "}
                  <span className="font-mono">ollama.com/settings/keys</span>. Stored in
                  your OS keychain; the field stays blank once saved — type a new key to
                  replace it.
                </>
              }
            >
              {(id) => (
                <input
                  id={id}
                  type="password"
                  value={ollamaApiKey.value}
                  onChange={(e) => ollamaApiKey.setValue(e.target.value)}
                  onBlur={() => saveOllama(ollamaApiKey.patch("api_key"))}
                  placeholder="Paste your Ollama API key"
                  disabled={disabled}
                  autoComplete="off"
                  className={monoInputClass}
                />
              )}
            </Field>
          ) : (
            <Field
              label="Base URL"
              hint="Use host.docker.internal to reach Ollama on this machine, or an IP/hostname for a remote server."
            >
              {(id) => (
                <input
                  id={id}
                  value={ollamaBaseUrl}
                  onChange={(e) => {
                    const next = e.target.value;
                    setOllamaBaseUrl(next);
                    // Typing or pasting the cloud URL swaps this field for the
                    // key field, which unmounts it before its blur can save.
                    // Save now, so a key entered next is stored beside the
                    // cloud URL and not beside the old local one.
                    if (isOllamaCloudUrl(next)) saveOllama({ base_url: next });
                  }}
                  onBlur={() => saveOllama({ base_url: ollamaBaseUrl })}
                  placeholder={OLLAMA_LOCAL_BASE_URL}
                  disabled={disabled}
                  className={monoInputClass}
                />
              )}
            </Field>
          )}
          {!ollamaCloud && isContainerLoopback(ollamaBaseUrl) && (
            <p role="alert" className="text-xs text-[var(--warning)]">
              {LOOPBACK_IN_CONTAINER}
            </p>
          )}
          {!ollamaCloud && ollamaLinuxHint && (
            <p className="text-xs text-[var(--text-secondary)] leading-snug">
              {ollamaLinuxHint}
            </p>
          )}
          <Field
            label="Model"
            hint={
              ollamaCloud
                ? "Required. A model from Ollama's cloud library (ollama.com/search?c=cloud), named as the library lists it, e.g. gemma4:31b."
                : "Required. The model must already be pulled in Ollama before the container starts."
            }
          >
            {(id) => (
              <input
                id={id}
                value={ollamaModelId}
                onChange={(e) => setOllamaModelId(e.target.value)}
                onBlur={() => saveOllama({ model_id: ollamaModelId || null })}
                placeholder={ollamaCloud ? "gemma4:31b" : "qwen3.5:27b"}
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          <Field label="Background model" hint={HAIKU_HINT}>
            {(id) => (
              <input
                id={id}
                value={ollamaHaikuModelId}
                onChange={(e) => setOllamaHaikuModelId(e.target.value)}
                onBlur={() =>
                  saveOllama({ haiku_model_id: ollamaHaikuModelId.trim() || null })
                }
                placeholder="(same as the model above)"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
        </div>
      )}

      {project.backend === "llama_cpp" && (
        <div className="space-y-4 pt-2 border-t border-[var(--border-color)]">
          <Field
            label="Base URL"
            hint="Your llama-server. It listens on port 8080 by default; use host.docker.internal to reach the host machine."
          >
            {(id) => (
              <input
                id={id}
                value={llamaCppBaseUrl}
                onChange={(e) => setLlamaCppBaseUrl(e.target.value)}
                onBlur={() => saveLlamaCpp({ base_url: llamaCppBaseUrl })}
                placeholder="http://host.docker.internal:8080"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          {isContainerLoopback(llamaCppBaseUrl) && (
            <p role="alert" className="text-xs text-[var(--warning)]">
              {LOOPBACK_IN_CONTAINER}
            </p>
          )}
          {llamaCppLinuxHint && (
            <p className="text-xs text-[var(--text-secondary)] leading-snug">
              {llamaCppLinuxHint}
            </p>
          )}
          <Field
            label="Model"
            hint="The model llama-server was started with. llama-server serves one model, so this is mainly what Claude Code reports — but it is also what the model aliases are pinned to."
          >
            {(id) => (
              <input
                id={id}
                value={llamaCppModelId}
                onChange={(e) => setLlamaCppModelId(e.target.value)}
                onBlur={() => saveLlamaCpp({ model_id: llamaCppModelId || null })}
                placeholder="qwen3.5-coder-30b"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          <Field label="Background model" hint={HAIKU_HINT}>
            {(id) => (
              <input
                id={id}
                value={llamaCppHaikuModelId}
                onChange={(e) => setLlamaCppHaikuModelId(e.target.value)}
                onBlur={() =>
                  saveLlamaCpp({ haiku_model_id: llamaCppHaikuModelId.trim() || null })
                }
                placeholder="(same as the model above)"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
        </div>
      )}

      {project.backend === "open_ai_compatible" && (
        <div className="space-y-4 pt-2 border-t border-[var(--border-color)]">
          <Field
            label="Base URL"
            hint="A gateway that implements the Anthropic Messages API (POST /v1/messages) — LiteLLM, for example. An endpoint that only speaks OpenAI /v1/chat/completions will not work."
          >
            {(id) => (
              <input
                id={id}
                value={oaiBaseUrl}
                onChange={(e) => setOaiBaseUrl(e.target.value)}
                onBlur={() => saveOpenAi({ base_url: oaiBaseUrl })}
                placeholder="http://host.docker.internal:4000"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          <Field label="API key" hint="Authentication key for the endpoint, if it requires one.">
            {(id) => (
              <input
                id={id}
                type="password"
                value={oaiApiKey.value}
                onChange={(e) => oaiApiKey.setValue(e.target.value)}
                onBlur={() => saveOpenAi(oaiApiKey.patch("api_key"))}
                placeholder="sk-…"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          <Field label="Model" hint="Optional — model identifier as configured by your provider.">
            {(id) => (
              <input
                id={id}
                value={oaiModelId}
                onChange={(e) => setOaiModelId(e.target.value)}
                onBlur={() => saveOpenAi({ model_id: oaiModelId || null })}
                placeholder="gpt-4o / gemini-pro / …"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
          <Field label="Background model" hint={HAIKU_HINT}>
            {(id) => (
              <input
                id={id}
                value={oaiHaikuModelId}
                onChange={(e) => setOaiHaikuModelId(e.target.value)}
                onBlur={() =>
                  saveOpenAi({ haiku_model_id: oaiHaikuModelId.trim() || null })
                }
                placeholder="(same as the model above)"
                disabled={disabled}
                className={monoInputClass}
              />
            )}
          </Field>
        </div>
      )}
    </ConfigGroup>
  );
}
