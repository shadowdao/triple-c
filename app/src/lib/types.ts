export interface EnvVar {
  key: string;
  value: string;
}

export interface ProjectPath {
  host_path: string;
  mount_name: string;
}

export interface PortMapping {
  host_port: number;
  container_port: number;
  protocol: string;
}

export interface Project {
  id: string;
  name: string;
  paths: ProjectPath[];
  container_id: string | null;
  status: ProjectStatus;
  backend: Backend;
  bedrock_config: BedrockConfig | null;
  ollama_config: OllamaConfig | null;
  llamacpp_config: LlamaCppConfig | null;
  openai_compatible_config: OpenAiCompatibleConfig | null;
  allow_docker_access: boolean;
  sandbox_mode_enabled: boolean;
  mission_control_enabled: boolean;
  /** Mirror container loopback listeners onto host loopback so in-container
   *  browser OAuth logins can complete. Host-side only — no container recreate. */
  auth_bridge_enabled: boolean;
  /** Opt in to the browser-view pane. Host-side only, like `auth_bridge_enabled`. */
  browser_view_enabled: boolean;
  /** Grant NET_ADMIN, /dev/net/tun and the WireGuard `src_valid_mark` sysctl so
   *  a VPN client inside the container can build a tunnel. Unlike the two flags
   *  above this is container state — changing it recreates the container. */
  vpn_support_enabled: boolean;
  /** Use the shared long-lived Claude Code token (from `claude setup-token`,
   *  held in the OS keychain) instead of this project's own `claude login`.
   *  Defaults to true; only applies when `backend` is "anthropic" and a token
   *  has actually been stored. */
  use_shared_auth_token: boolean;
  /** Legacy binary permission flag; superseded by `permission_mode`, kept for
   *  existing projects.json data. */
  full_permissions: boolean;
  /** null = not set → falls back to `full_permissions` (true → "bypass"). */
  permission_mode: PermissionMode | null;
  ssh_key_path: string | null;
  /** Per-project override for the corporate CA certificate path (a single
   *  certificate file or a directory of them). null falls back to
   *  `AppSettings.ca_cert_path`. Changing it recreates the container. */
  ca_cert_path: string | null;
  /** **Write-only.** Rust marks this `#[serde(skip_serializing)]`, so it is
   *  absent from every project the backend hands back — reading it gives
   *  `undefined`, never `null`. Optional here so that is the type, and so a
   *  `=== null` test against it is a compile error rather than a branch that
   *  silently never runs. Still sent on the way *in*: this is how the secret
   *  is set. */
  git_token?: string | null;
  git_user_name: string | null;
  git_user_email: string | null;
  custom_env_vars: EnvVar[];
  port_mappings: PortMapping[];
  claude_instructions: string | null;
  claude_code_settings: ClaudeCodeSettings | null;
  renamed_session_names: Record<string, string>;
  marketplace_installs: MarketplaceInstall[];
  marketplace_disabled: MarketplaceItemRef[];
  /** Host connection id this project runs on; null = local Docker. */
  host_id: string | null;
  aws_placement: AwsPlacement | null;
  aws: AwsWorkspaceConfig | null;
  /** Docker container limits: memory in MiB, and processes plus threads.
   *  Applied on the next start without recreating. Unused on AWS. */
  memory_limit: ResourceLimit;
  pids_limit: ResourceLimit;
  created_at: string;
  updated_at: string;
}

/** Mirrors Rust `ResourceLimit` (models/project.rs). */
export type ResourceLimit =
  | { mode: "default" }
  | { mode: "unlimited" }
  | { mode: "custom"; value: number };

/** Mirrors Rust `docker::limits::LimitDefaults`; null = Docker did not say. */
export interface ResourceLimitDefaults {
  engine_memory_mib: number | null;
  memory_mib: number | null;
  pids: number;
}

export interface AwsPlacement {
  region: string;
  environment: string;
}

export type Arch = "x86_64" | "arm64";
export type StorageMode = "ephemeral" | "hybrid" | "efs";
export type SecretsDelivery = "secrets_manager" | "copy_at_connect";

export interface RepoSource {
  url: string;
  /** null = the remote's default branch. */
  branch: string | null;
  folder: string;
}

export type LaunchType = "fargate" | "ec2";

export interface AwsWorkspaceConfig {
  /** Absent in old data = fargate. */
  launch_type: LaunchType;
  cpu: number;
  memory_mib: number;
  arch: Arch;
  storage: StorageMode;
  ephemeral_gib: number;
  spot: boolean;
  idle_stop_minutes: number | null;
  repos: RepoSource[];
  wip_push_on_stop: boolean;
  secrets_delivery: SecretsDelivery;
  /** Run as `claude` after the clone; null = none. At most 32768 bytes. */
  setup_script: string | null;
  /** Run the LLM gateway as a sidecar (needs 1 vCPU and 2 GiB). */
  gateway_sidecar: boolean;
  /** Store-owned runtime handles; a save cannot change them. */
  task_arn: string | null;
  access_point_id: string | null;
  task_definition_arn: string | null;
  workspace_access_point_id: string | null;
}

/** Where a new project runs: omitted (or all null) = local Docker. An AWS
 *  project passes all three and no folders. */
export interface NewProjectHost {
  hostId: string | null;
  awsPlacement: AwsPlacement | null;
  aws: AwsWorkspaceConfig | null;
}

export interface RemoveProjectOptions {
  /** AWS: also remove the workspace's EFS access point (the files stay on the
   *  user's own file system until offboarding). */
  discardData?: boolean;
  /** AWS: the connection is gone; remove the project and leave its AWS resources. */
  forgetAwsResources?: boolean;
}

/** Prefix of `remove_project`'s refusal when an AWS project's connection is
 *  gone (Rust `AWS_CONNECTION_MISSING`; a Rust test pins the two together). */
export const AWS_CONNECTION_MISSING = "AWS_CONNECTION_MISSING: ";

/** What Stop does with an AWS workspace's unsaved git work (Rust `WipChoice`). */
export type WipChoice = "push" | "discard";

/** One repository line of `triple-c-wip-push --dry-run` (Rust `RepoState`). */
export interface RepoState {
  folder: string;
  dirty: boolean;
  unpushed: number;
  branch: string;
  /** The start's background clone is still writing it: nothing to push. */
  cloning?: boolean;
}

/** What `checkUnsavedWork` found (Rust `UnsavedWork`). `checked: false` (with
 *  `error`) when the workspace could not be asked. */
export interface UnsavedWork {
  checked: boolean;
  repos: RepoState[];
  error: string | null;
}

/** An AWS workspace's background clone and setup script (Rust
 *  `host::aws_host::WorkspaceStatus`, the shape `triple-c-workspace-status`
 *  prints). */
export interface WorkspaceStatus {
  clone: {
    /** Every repo has been tried. */
    done: boolean;
    /** The repos tried so far; `state` is cloning, cloned, failed or exists. */
    repos: { folder: string; state: string }[];
  };
  setup: {
    state: "none" | "running" | "ok" | "failed";
    /** 0 when ok; the exit code when failed, if known. */
    code: number | null;
    /** The setup log's last lines. */
    tail: string[];
  };
}

export type ProjectStatus =
  | "stopped"
  | "starting"
  | "running"
  | "stopping"
  | "error";

/** What `removeProject` could not delete. The project is removed from the
 *  sidebar either way. When `retry_scheduled` is true, anything named here
 *  was recorded on the host and will be retried automatically the next time
 *  the app starts; when false, the record itself could not be saved and
 *  nothing will retry it. `retry_scheduled` is meaningless when nothing was
 *  left behind. */
export interface ProjectRemovalReport {
  container: string | null;
  image: string | null;
  volumes: string[];
  retry_scheduled: boolean;
}

/** True when a `ProjectRemovalReport` left nothing behind. Mirrors the
 *  Rust-side `ProjectRemovalReport::is_clean`. */
export function projectRemovalIsClean(report: ProjectRemovalReport): boolean {
  return !report.container && !report.image && report.volumes.length === 0;
}

/** What Reset (`rebuildProjectContainer`) produced: the project as it stands
 *  after restarting, and any volume Reset could not clear — which is reused
 *  as-is by the new container instead of starting clean. */
export interface ProjectResetOutcome {
  project: Project;
  /** The saved container image, if Reset could not remove it — the new
   *  container is built from it whenever it exists, so this means Reset
   *  silently rebuilt the system layer it was asked to discard. */
  leftover_image: string | null;
  leftover_volumes: string[];
}

export type Backend =
  | "anthropic"
  | "bedrock"
  | "ollama"
  | "llama_cpp"
  | "open_ai_compatible";

/** Backends that point Claude Code at a non-Anthropic endpoint via
 *  `ANTHROPIC_BASE_URL`. These get the `ANTHROPIC_DEFAULT_*_MODEL` aliases
 *  pinned to their configured model; Anthropic and Bedrock do not. Mirrors
 *  Rust `Backend::uses_custom_endpoint`. */
export const CUSTOM_ENDPOINT_BACKENDS: readonly Backend[] = [
  "ollama",
  "llama_cpp",
  "open_ai_compatible",
];

/** Mirrors Rust `PermissionMode` (serde camelCase). */
export type PermissionMode = "plan" | "default" | "acceptEdits" | "auto" | "bypass";

export type BedrockAuthMethod = "static_credentials" | "profile" | "bearer_token";

export interface BedrockConfig {
  auth_method: BedrockAuthMethod;
  aws_region: string;
  /** **Write-only.** Rust marks this `#[serde(skip_serializing)]`, so it is
   *  absent from every project the backend hands back — reading it gives
   *  `undefined`, never `null`. Optional here so that is the type, and so a
   *  `=== null` test against it is a compile error rather than a branch that
   *  silently never runs. Still sent on the way *in*: this is how the secret
   *  is set. */
  aws_access_key_id?: string | null;
  aws_secret_access_key?: string | null;
  aws_session_token?: string | null;
  aws_profile: string | null;
  /** **Write-only.** Rust marks this `#[serde(skip_serializing)]`, so it is
   *  absent from every project the backend hands back — reading it gives
   *  `undefined`, never `null`. Optional here so that is the type, and so a
   *  `=== null` test against it is a compile error rather than a branch that
   *  silently never runs. Still sent on the way *in*: this is how the secret
   *  is set. */
  aws_bearer_token?: string | null;
  model_id: string | null;
  disable_prompt_caching: boolean;
  service_tier: string | null;
}

export interface OllamaConfig {
  base_url: string;
  model_id: string | null;
  /** Optional override for the model the `haiku` alias resolves to (the alias
   *  Claude Code uses for background work). Blank falls back to `model_id`. */
  haiku_model_id: string | null;
  /** Ollama Cloud API key, sent as the bearer token. **Write-only** — see
   *  `OpenAiCompatibleConfig.api_key` for why it is optional. */
  api_key?: string | null;
}

/** llama.cpp (`llama-server`) — it natively implements the Anthropic Messages
 *  API at `POST /v1/messages`, so Claude Code talks to it directly. */
export interface LlamaCppConfig {
  base_url: string;
  model_id: string | null;
  /** See `OllamaConfig.haiku_model_id`. */
  haiku_model_id: string | null;
}

/** Despite the name (kept for existing project data), the endpoint must
 *  implement the **Anthropic** Messages API — e.g. LiteLLM. */
export interface OpenAiCompatibleConfig {
  base_url: string;
  /** **Write-only.** Rust marks this `#[serde(skip_serializing)]`, so it is
   *  absent from every project the backend hands back — reading it gives
   *  `undefined`, never `null`. Optional here so that is the type, and so a
   *  `=== null` test against it is a compile error rather than a branch that
   *  silently never runs. Still sent on the way *in*: this is how the secret
   *  is set. */
  api_key?: string | null;
  model_id: string | null;
  /** See `OllamaConfig.haiku_model_id`. */
  haiku_model_id: string | null;
}

/**
 * Every field is three-state. `null` means "not set at this level": on a
 * project that is "inherit the global value", and on the global settings it is
 * "leave Claude Code's own default alone". `false` is a deliberate off, which
 * is what lets a project turn a globally-enabled setting back off.
 *
 * Every field is optional as well as nullable: the Rust struct skips
 * serialising a field it has no value for, so an object with nothing set at
 * this level arrives as `{}`. Absent and `null` mean the same thing, which is
 * why every read of one of these has to use `== null` rather than `=== null`.
 */
export interface ClaudeCodeSettings {
  /** `null` = let Claude Code choose the renderer; `"default"` = classic, `"fullscreen"` = alt-screen. */
  tui_mode?: string | null;
  /** `null` = unset, else `"low" | "medium" | "high" | "xhigh"`. Written as `effortLevel`. */
  effort?: string | null;
  auto_scroll_disabled?: boolean | null;
  /** Written as `viewMode: "focus"`. */
  focus_mode?: boolean | null;
  show_thinking_summaries?: boolean | null;
  /**
   * Turns the session recap **off**. Held in the disabled sense because Claude
   * Code's recap is on by default — see the Rust doc on `ClaudeCodeSettings`.
   */
  session_recap_disabled?: boolean | null;
  env_scrub?: boolean | null;
  prompt_caching_1h?: boolean | null;
}

export interface ContainerInfo {
  container_id: string;
  project_id: string;
  status: string;
  image: string;
}


export interface TerminalSession {
  id: string;
  projectId: string;
  projectName: string;
  sessionType: "claude" | "bash";
  sessionName: string | null;
  /** Runs in tmux in an AWS workspace and outlives the app
   *  (`host/persistent.rs`): a lost connection reattaches instead of ending. */
  persistent?: boolean;
  /** Opened for a session already running in the workspace: the view
   *  attaches (and replays its history) once its listeners are up. */
  pendingReattach?: boolean;
}

/** `models/terminal.rs` (`host::persistent::TerminalKind`). */
export type TerminalKind = "claude" | "bash";

/** `open_terminal_session`'s answer. */
export interface OpenedTerminal {
  persistent: boolean;
  /** Say once: the workspace image has no tmux. */
  notice: string | null;
}

/** A terminal running in an AWS workspace (`list_workspace_terminals`). */
export interface WorkspaceTerminal {
  session_id: string;
  kind: TerminalKind;
  name: string | null;
  created_unix: number;
  attached: boolean;
  /** This app opened it and reopens it on connect. */
  known: boolean;
}

/** `reattach_terminal_session`'s answer. */
export type ReattachOutcome =
  | { outcome: "reattached"; kind: TerminalKind; name: string | null }
  | { outcome: "ended" };

export type ImageSource = "registry" | "local_build" | "custom";

export interface GlobalAwsSettings {
  aws_config_path: string | null;
  aws_profile: string | null;
  aws_region: string | null;
  default_model_id: string | null;
}

export interface GlobalOllamaSettings {
  base_url: string | null;
  default_model_id: string | null;
  /** Global fallback for the `haiku` alias override; blank means "use the
   *  resolved model id". */
  default_haiku_model_id: string | null;
}

export interface GlobalLlamaCppSettings {
  base_url: string | null;
  default_model_id: string | null;
  default_haiku_model_id: string | null;
}

export interface GlobalOpenAiCompatibleSettings {
  base_url: string | null;
  default_model_id: string | null;
  default_haiku_model_id: string | null;
}

export interface AppSettings {
  default_ssh_key_path: string | null;
  /** Corporate root CA — a single certificate file or a directory of them —
   *  mounted read-only into every container and installed into the system
   *  trust store, Node's `NODE_EXTRA_CA_CERTS`, Python's
   *  `REQUESTS_CA_BUNDLE`/`SSL_CERT_FILE` and Chrome's NSS database.
   *  Needed when the host is behind a TLS-terminating corporate proxy. */
  ca_cert_path: string | null;
  default_git_user_name: string | null;
  default_git_user_email: string | null;
  docker_socket_path: string | null;
  image_source: ImageSource;
  custom_image_name: string | null;
  global_aws: GlobalAwsSettings;
  global_ollama: GlobalOllamaSettings;
  global_llamacpp: GlobalLlamaCppSettings;
  global_openai_compatible: GlobalOpenAiCompatibleSettings;
  global_claude_instructions: string | null;
  global_custom_env_vars: EnvVar[];
  auto_check_updates: boolean;
  dismissed_update_version: string | null;
  timezone: string | null;
  default_microphone: string | null;
  dismissed_image_digest: string | null;
  web_terminal: WebTerminalSettings;
  stt: SttSettings;
  gateway: GatewaySettings;
  global_claude_code_settings: ClaudeCodeSettings | null;
  /** Whether the terminal loads the WebGL renderer. `null` is auto: on
   *  everywhere except Linux, where the DMA-BUF workaround leaves WebGL
   *  backed by software rasterisation and the addon ends up slower than the
   *  canvas renderer it would otherwise fall back to. See
   *  `resolveTerminalGpuRendering` in `lib/terminalRenderer.ts`. */
  terminal_gpu_rendering: boolean | null;
  marketplace_accounts: MarketplaceAccount[];
  marketplaces: Marketplace[];
  hosts: HostConnection[];
  global_marketplace_installs: MarketplaceInstall[];
}

// ── Marketplace (mirrors src-tauri/src/models/marketplace.rs) ───────────────

export type ItemKind = "agent" | "skill" | "command" | "hook" | "plugin";
export type AccountMethod = "gh_host" | "gh_container" | "token";
export interface MarketplaceAccount {
  id: string;
  label: string;
  host: string;
  method: AccountMethod;
  username: string | null;
}
export interface Marketplace {
  id: string;
  name: string;
  url: string;
  branch: string | null;
  account_id: string | null;
}
export interface MarketplaceItemRef {
  marketplace_id: string;
  kind: ItemKind;
  key: string;
}
export interface MarketplaceInstall extends MarketplaceItemRef {
  commit: string;
}
export interface CatalogItem {
  kind: ItemKind;
  key: string;
  name: string;
  description: string;
  path: string;
  invalid: string | null;
  hook_commands: string[];
  preview: string;
}
/**
 * Plugins only: one thing the plugin brings that runs or adds commands (entry + folder).
 * Not part of `CatalogItem`: read on demand with `marketplacePluginComponents`.
 */
export interface PluginComponent {
  /** Where it comes from, e.g. "marketplace.json entry: mcpServers". */
  label: string;
  content: string;
}
export interface MarketplaceSnapshot {
  marketplace_id: string;
  head_commit: string | null;
  fetched_at: string | null;
  fetch_error: string | null;
  items: CatalogItem[];
}
export interface ItemUpdate {
  item: MarketplaceItemRef;
  pinned: string;
  head: string;
  /** Why the item cannot be installed at `head`, so the update would be refused; null when it applies. */
  invalid_at_head: string | null;
}
export type FileChange = "added" | "removed" | "modified";
export interface FileDiff {
  path: string;
  change: FileChange;
  unified: string | null;
}
export interface SkippedItem {
  item: string;
  reason: string;
}
export interface SyncReport {
  installed: string[];
  updated: string[];
  removed: string[];
  skipped: SkippedItem[];
  errors: string[];
  finished_at: string;
}
export type InstallScope = { type: "global" } | { type: "project"; project_id: string };
export interface ProjectSyncResult {
  project_id: string;
  report: SyncReport;
}

/** What `preview_settings_import` returns before anything is applied —
 *  counts and presence flags only, never a secret value itself. Built from
 *  this, not from the raw import file, which the frontend never sees. */
export interface SettingsImportPreview {
  exported_at: string;
  app_version: string;
  custom_env_var_count: number;
  gateway_model_count: number;
  has_claude_code_settings: boolean;
  has_claude_oauth_token: boolean;
  has_gateway_api_key: boolean;
  has_gateway_master_key: boolean;
  has_web_terminal_access_token: boolean;
  /** Whether the import turns the web terminal on — surfaced separately
   *  from the token above since either can be true without the other, and
   *  "this enables a service that listens on your network" must not hide
   *  inside a generic "settings replaced" summary. */
  enables_web_terminal: boolean;
  /** Non-blank custom base URLs the import would set — endpoints, not
   *  secrets, so shown verbatim to disclose a redirect of model traffic. */
  ollama_base_url: string | null;
  llamacpp_base_url: string | null;
  openai_compatible_base_url: string | null;
  gateway_api_base: string | null;
  /** Whether the import sets a custom Docker image, and its name if so —
   *  this is the image every project container is created from, so worth
   *  more attention than an ordinary setting. */
  image_source: ImageSource;
  custom_image_name: string | null;
  /** Marketplaces the import configures. */
  marketplace_count: number;
  /** Hooks the import installs for all projects — each runs commands in
   *  every project container, without the confirm step a Marketplace-tab
   *  install shows, so the preview warns about them. */
  global_hook_install_count: number;
  /** Plugins the import installs for all projects — a plugin can bring its
   *  own hooks and MCP servers, and skips the same confirm step. */
  global_plugin_install_count: number;
  /** Marketplace account tokens the import restores to the keychain. */
  marketplace_account_token_count: number;
  /** AWS connections the import brings (names cleaned; no key values). */
  aws_connections: AwsConnectionPreview[];
  /** AWS access-key entries the import restores to the keychain. */
  aws_connection_key_count: number;
  /** Local AWS connections the import drops (it replaces the whole list). */
  removed_aws_connections: AwsConnectionSummary[];
}

export interface AwsConnectionSummary {
  name: string;
  auth: "profile" | "keys";
  profile_name: string | null;
  default_region: string;
}

export interface AwsConnectionPreview {
  name: string;
  auth: "profile" | "keys";
  profile_name: string | null;
  default_region: string;
  /** A connection with this id exists here with different content. */
  overwrites_existing: boolean;
  /** The import carries keys for an id that already has keys stored here. */
  overwrites_keys: boolean;
  /** The keychain could not be asked whether keys are already stored. */
  keys_check_failed: boolean;
  /** The local connection with this id, when the import replaces it. */
  local: AwsConnectionSummary | null;
}

/** What `apply_settings_import` returns: the settings that were actually
 *  saved, plus a note for each keychain secret the import carried but could
 *  not be restored (a partial keychain failure must not read as unqualified
 *  success just because the settings half went through). */
export interface SettingsImportOutcome {
  settings: AppSettings;
  secret_restore_warnings: string[];
}

/** What `inspect_ca_cert_path` reports about a corporate CA path. Errors ride
 *  in the payload rather than rejecting, so the field can render them inline
 *  while the user is still typing. */
export interface CaCertInfo {
  exists: boolean;
  is_directory: boolean;
  cert_count: number;
  /** The `.crt` names the certificates are installed as inside the container —
   *  surfacing the silent `.pem` → `.crt` rename that
   *  `update-ca-certificates` requires. */
  installed_names: string[];
  error: string | null;
}

export interface SttSettings {
  enabled: boolean;
  model: string;
  port: number;
  language: string | null;
}

export interface SttStatus {
  container_exists: boolean;
  running: boolean;
  port: number;
  model: string;
  /** `null` when the image lookup failed: unknown, not "no image". */
  image_exists: boolean | null;
}

/** One entry of the gateway's LiteLLM `model_list`. */
export interface GatewayModel {
  /** Friendly name a project puts in its model field. */
  name: string;
  /** Provider-side model id, e.g. `gpt-5.1`. */
  model_id: string;
}

export interface GatewaySettings {
  enabled: boolean;
  port: number;
  /** LiteLLM provider prefix — `openai`, `azure`, `gemini`, … */
  provider: string;
  api_base: string | null;
  models: GatewayModel[];
}

export interface GatewayStatus {
  container_exists: boolean;
  running: boolean;
  port: number;
  image_exists: boolean;
  /** The container runs something other than the pinned image. With `image_exists`, Stop + Start recreates it on the pinned image; without, it keeps its image until one is pulled or built. */
  image_outdated: boolean;
  model_count: number;
  /** Presence only — the provider API key never leaves the keychain. */
  has_api_key: boolean;
  /** The value a project should use as its base URL. */
  base_url: string;
}

export interface WebTerminalSettings {
  enabled: boolean;
  port: number;
  access_token: string | null;
}

export interface WebTerminalInfo {
  running: boolean;
  port: number;
  access_token: string;
  local_ip: string | null;
  url: string | null;
}

export interface UpdateInfo {
  version: string;
  tag_name: string;
  release_url: string;
  body: string;
  assets: ReleaseAsset[];
  published_at: string;
}

export interface ReleaseAsset {
  name: string;
  browser_download_url: string;
  size: number;
}

export interface ImageUpdateInfo {
  remote_digest: string;
  local_digest: string | null;
  remote_updated_at: string | null;
}

export interface FileEntry {
  name: string;
  path: string;
  /** Dereferenced: a symlink pointing at a directory reads as one. */
  is_directory: boolean;
  is_symlink: boolean;
  size: number;
  modified: string;
  permissions: string;
}

/**
 * What one upload dialog's worth of files did — mirrors `UploadOutcome` in
 * `commands/file_commands.rs`.
 *
 * Two lists rather than a count and a flag, because one dialog can select
 * several files and they do not have to agree: a folder among the selection, or
 * a file over the size ceiling, must not cost the user the ones either side of
 * it. Each `failures` entry is already a finished sentence naming its file.
 */
export interface UploadOutcome {
  /** In-container paths, in the order they landed. */
  uploaded: string[];
  /** One sentence per file that did not. */
  failures: string[];
}

/** A file read out of the container for the in-app viewer. */
export interface FileContents {
  /** Base64 — a byte array would cross IPC as JSON numbers. */
  contents_base64: string;
  /** The file was larger than the cap; only a prefix came back. */
  truncated: boolean;
  /** The file's real size, not the length of what was returned. */
  size: number;
}

/** Mirrors `docker::status::DockerStatus` (src-tauri/src/docker/status.rs). */
export type DockerState = "running" | "not_running" | "no_permission" | "not_installed";

export interface DockerStatus {
  state: DockerState;
  /** The endpoint that was tried: `DOCKER_HOST` when set, else the default socket/pipe. */
  endpoint: string;
  detail: string | null;
  os: "linux" | "macos" | "windows" | "unknown";
}

export interface InstallOptions {
  os: "linux" | "macos" | "windows" | "unknown";
  product_name: string;
  can_auto_install: boolean;
  auto_install_method: string | null;
  auto_install_blocker: string | null;
  docs_url: string;
  manual_steps: string[];
  post_install_notes: string[];
}

// Container introspection (read-only) — see src-tauri/src/commands/inspect_commands.rs

/** A Claude Code session transcript stored on the container's config volume. */
export interface ClaudeSession {
  id: string;
  /** User-set display name (`claude -n <name>`), if any. */
  name: string | null;
  /** Claude's auto-generated title, else the session's last prompt. */
  summary: string | null;
  last_modified: string;
  size_bytes: number;
  message_count: number;
  cwd: string | null;
}

export type CapabilityScope = "user" | "project";

export interface CapabilityItem {
  name: string;
  description: string | null;
  scope: CapabilityScope;
}

export interface CapabilityGroup {
  count: number;
  items: CapabilityItem[];
}

export interface ContainerCapabilities {
  skills: CapabilityGroup;
  agents: CapabilityGroup;
  commands: CapabilityGroup;
  /** One item per hook event; `count` totals the individual handlers. */
  hooks: CapabilityGroup;
  plugins: CapabilityGroup;
  mcp_servers: CapabilityGroup;
}

export interface ScheduledTask {
  id: string;
  name: string;
  prompt: string;
  /** Cron expression (one-shot tasks are stored as cron too — see `at`). */
  schedule: string;
  task_type: "recurring" | "once";
  /** Original `--at` value (`"YYYY-MM-DD HH:MM"`) for one-shot tasks. */
  at: string | null;
  enabled: boolean;
  working_dir: string;
  created_at: string | null;
  last_run: string | null;
  /** Known only for enabled one-shot tasks; cron is not evaluated. */
  next_run: string | null;
  /** A run is in flight right now (the runner's pid was verified live). */
  running: boolean;
  /** When that run started. Null unless `running`. */
  running_since: string | null;
}

/** Mirrors Rust `ScheduleKind` — which of the scheduler's two `add` flags to
 *  use: `--schedule "<cron>"` or `--at "YYYY-MM-DD HH:MM"`. */
export type ScheduleKind = "recurring" | "once";

/** The editable fields of a scheduled task, as `add`/`update` take them. */
export interface ScheduledTaskInput {
  name: string;
  prompt: string;
  scheduleKind: ScheduleKind;
  /** A cron expression when `scheduleKind` is `recurring`, otherwise the
   *  `YYYY-MM-DD HH:MM` one-shot time. */
  schedule: string;
  /** Absolute path inside the container; blank means `/workspace`. */
  workingDir: string;
}

export interface SchedulerNotification {
  task_id: string;
  task_name: string | null;
  status: string | null;
  time: string | null;
  task_type: string | null;
  summary: string | null;
  body: string;
  created_at: string;
}

/** One project note. Mirrors `models::Note` — field names are the Rust ones. */
export interface Note {
  id: string;
  title: string;
  body: string;
  pinned: boolean;
  created_at: string;
  updated_at: string;
}

// ── Auth bridge ──────────────────────────────────────────────────────────────

/** Which loopback family the container-side listener was found on.
 *  Mirrors Rust `PortFamily` (serde lowercase). */
export type AuthBridgePortFamily = "v4" | "v6" | "dual";

/** A container loopback port currently mirrored onto the host's loopback. */
export interface BridgedPort {
  port: number;
  family: AuthBridgePortFamily;
  /** RFC 3339 timestamp of when the host listener was bound. */
  bridged_at: string;
  /** Set when only the IPv4 half of the host listener could be bound. The port
   *  is carrying traffic, but a client that resolves `localhost` to `::1` and
   *  does not fall back will still be refused — which otherwise presents as a
   *  login that hangs while the bridge reports itself healthy. */
  ipv6_warning: string | null;
}

/** A discovered loopback listener that could not be bridged (host port taken). */
export interface PortConflict {
  port: number;
  reason: string;
}

export interface AuthBridgeStatus {
  enabled: boolean;
  active_ports: BridgedPort[];
  conflicts: PortConflict[];
}

/** Payload of the `auth-bridge-changed` event, emitted whenever the bridged
 *  port set or the conflict set changes for a project. */
export interface AuthBridgeChangedEvent {
  project_id: string;
  status: AuthBridgeStatus;
}

// ── Browser view ─────────────────────────────────────────────────────────────

/** What the container has, as reported by the in-container Playwright probe.
 *  Mirrors Rust `PlaywrightDetection`. */
export interface PlaywrightDetection {
  node_version: string | null;
  playwright_version: string | null;
  playwright_path: string | null;
  /** Playwright's own `cli.js`, which installs browsers and their apt libraries. */
  playwright_cli: string | null;
  /** Whether the resolved Playwright declares the `browser.bind()` live-dashboard API. */
  has_bind: boolean;
  cli_version: string | null;
  cli_entry: string | null;
  /** Browser bundles in `~/.cache/ms-playwright`, e.g. `chromium-1200`. Never `ffmpeg-*`. */
  browsers: string[];
  /** Path to Google Chrome when the `chrome` channel — what `@playwright/mcp`
   *  asks for — is installed. It is an apt package, so it is never in `browsers`. */
  chrome_channel: string | null;
  /** The Chromium the *viewer's* Playwright would launch, and whether it exists. */
  chromium_executable: string | null;
  chromium_executable_exists: boolean;
  /** What a script's `require("playwright")` resolves to — routinely a different
   *  copy, pinning a different browser revision. If its Chromium is missing,
   *  every script Claude writes fails while the pane still looks green. */
  script_playwright_version: string | null;
  script_chromium_executable: string | null;
  script_chromium_executable_exists: boolean;
  /** Module roots the probe searched, echoed back for the "not found" message.
   *  Includes the npx cache (`~/.npm/_npx/*​/node_modules`), which is where a
   *  Playwright installed through Claude Code's MCP setup actually lives. */
  searched: string[];
}

/** Result of an install action. Mirrors Rust `BrowserSetupOutcome`. */
export interface BrowserSetupOutcome {
  /** Fresh probe taken after the install, so the pane can update itself. */
  detection: PlaywrightDetection;
  /** Tail of the real npm/apt/Playwright output — shown instead of a generic message. */
  log: string;
  /** Whether a browser was actually started and closed. `null` when the step
   *  didn't try (the package step doesn't). */
  browser_launched: boolean | null;
  /** Something that didn't fail the action but the user still needs to know. */
  warning: string | null;
}

/** Browsers the pane can install. `chromium` is Playwright's own build;
 *  `chrome` is the Google Chrome channel `@playwright/mcp` asks for. */
export type BrowserInstallTarget = "chromium" | "chrome";

/** Mirrors Rust `BrowserViewState` (serde snake_case). */
export type BrowserViewState = "off" | "running" | "unavailable";

export interface BrowserViewStatus {
  enabled: boolean;
  state: BrowserViewState;
  /** Token-bearing loopback URL for the pane's iframe. Never leaves the host. */
  url: string | null;
  host_port: number | null;
  container_port: number | null;
  started_at: string | null;
  detection: PlaywrightDetection | null;
  /** Why the view isn't running, and what to do about it. */
  message: string | null;
}

/** Payload of the `browser-view-changed` event. */
export interface BrowserViewChangedEvent {
  project_id: string;
  status: BrowserViewStatus;
}

/**
 * Mirrors Rust `PopoutState` — read from the window, never remembered.
 *
 * The pane is unmounted whenever another Project Home sub-tab is selected while
 * the window carries on, so anything it holds in component state is stale by
 * the time the user comes back.
 */
export interface BrowserViewPopoutState {
  open: boolean;
  always_on_top: boolean;
}

/** Mirrors Rust `page::Viewport` — CSS pixels, clamped backend-side. */
export interface BrowserPageViewport {
  width: number;
  height: number;
}

/**
 * Mirrors Rust `page::PageState`: what the container-side helper reports about
 * the page Triple-C opened. `ready: false` with no error means there is none.
 */
export interface BrowserPageState {
  ready: boolean;
  url: string | null;
  viewport: BrowserPageViewport | null;
  error: string | null;
}

/**
 * Payload of the `browser-view-popout-changed` event: a `BrowserViewPopoutState`
 * plus the project it belongs to.
 *
 * The pop-out window can close without the pane asking — the user hits its X,
 * or the session tears down and takes it — so this is the only reliable way to
 * know whether it is on screen.
 */
export interface BrowserViewPopoutChangedEvent extends BrowserViewPopoutState {
  project_id: string;
}

/** Payload of the `claude-token-progress` event: milestones during
 *  `acquire_claude_token`. Never contains the token. */
/**
 * Result of `clear_claude_token`.
 *
 * Revoking is not one action but three: delete the keychain entry (always
 * succeeds or throws), let container recreation clear the env var, and rewrite
 * any snapshot image that still has the token baked into its `Config.Env`.
 * Only the last one can partly fail, and when it does the user has to be told
 * — a token sitting in an image is readable by `docker image inspect` for as
 * long as the image exists.
 */
export interface ClearTokenOutcome {
  /** Snapshot images that were holding the token and have been rewritten. */
  snapshots_scrubbed: string[];
  /** Images still holding it, each with the reason. Non-empty = incomplete. */
  snapshots_failed: string[];
  /** Images left alone because the project was busy under the per-project lock
   *  (a compaction, a migration, a recreate). **Not a failure and not a
   *  success** — the token is still baked into these, and `clearClaudeToken`
   *  is itself the retry. Kept separate from `snapshots_failed` so a skipped
   *  credential removal can never be reported as a completed one. */
  snapshots_skipped: string[];
  /** Rewritten, but the pre-rewrite image object could not be deleted because a
   *  container still runs off it. Clears itself when that container is
   *  recreated — worth mentioning, not worth alarming about. */
  snapshots_superseded: string[];
  /** Set when Docker could not be reached, so nothing is known. */
  docker_unavailable: string | null;
}

export interface ClaudeTokenProgressEvent {
  project_id: string;
  message: string;
}

/** Payload of the `claude-token-output` event: output from
 *  `claude setup-token`, so the UI can show the URL the user must visit.
 *  Credentials are redacted backend-side before the event is emitted. */
export interface ClaudeTokenOutputEvent {
  project_id: string;
  chunk: string;
}

/** Payload of the `claude-token-link`: a sign-in URL taken from an OSC 8
 *  hyperlink parameter, which is the only place the CLI emits it whole — the
 *  visible text is sliced to the terminal width. **Untrusted**: it is container
 *  output, so it goes through `sanitizeRelayUrl` with the
 *  `ANTHROPIC_SIGN_IN_HOSTS` allowlist before it is shown or opened. */
export interface ClaudeTokenLinkEvent {
  project_id: string;
  url: string;
}

/** Payload of `claude-token-code-rejected`: `claude setup-token` refused the
 *  submitted code and is parked waiting for another one. The flow is still
 *  alive, so this is recoverable — `attempts_remaining` is how many more codes
 *  the backend will pass on before giving up. */
export interface ClaudeTokenCodeRejectedEvent {
  project_id: string;
  message: string;
  attempts_remaining: number;
}

// ── Container base-image migration ───────────────────────────────────────────
//
// A project's container is created from its own `triple-c-snapshot-<id>:latest`
// image and re-committed on every recreation, so it stays on the base image it
// was first built from forever. Migration moves it onto the *current* base
// **without touching either named volume** — unlike Reset, which deletes them
// and takes the login, skills and transcripts with it.
//
// Because `/home/claude` is a volume and the image's copy of it is masked after
// the first mount, almost nothing needs replaying: Claude Code itself, cargo,
// uv, ruff, `~/.claude.json`, the OAuth credential, skills, transcripts,
// scheduled tasks and SSH keys all re-attach for free. What is genuinely lost
// on an image swap is confined to the writable layer: root-level apt installs,
// `npm -g` packages, `/usr/local`, `/opt`, `/srv`, and non-bind-mounted
// `/workspace` content. Those are exactly what `MigrationOptions` replays.
//
// Mirrors Rust `models/migration.rs` (serde snake_case).

/** How a finished migration attempt ended. Mirrors Rust `MigrationPhase`. */
export type MigrationPhase = "succeeded" | "partial" | "failed" | "rolled_back";

/** One package that could not be replayed onto the new base. */
export interface PackageFailure {
  name: string;
  /** Tail of the package manager's own error output. */
  reason: string;
}

/** A data-bearing directory a migration destroys and cannot put back.
 *
 *  Service state lives under /var — a database's files in /var/lib/<service>,
 *  a site in /var/www — and none of it is carried across: replaying the apt
 *  delta reinstalls the *package* onto the new base and hands back an empty
 *  data directory. The ordinary recreate path does not have this problem
 *  because it creates from the project's own snapshot, so migration has to say
 *  so out loud before anything is touched. */
export interface UnpreservedData {
  /** Absolute path, e.g. `/var/lib/postgresql`. */
  path: string;
  /** Total size of the non-package files beneath it. */
  bytes: number;
  /** How many non-package files it holds. */
  file_count: number;
}

/** Why a project is worth migrating, and what migrating would carry across.
 *
 *  An empty array always means "nothing found", never "not checked" —
 *  `probe_error` is the single place a failed inspection is reported. */
export interface ContainerStaleness {
  /** The container's lineage is not the current base. Always false when
   *  `known` is false: an unknown lineage is not a claim of staleness. */
  stale: boolean;
  /** Whether the lineage could be established at all. False means the
   *  container predates the `triple-c.base-image-id` label — "unknown, probe
   *  instead", not "stale". */
  known: boolean;
  base_image_id: string | null;
  current_base_image_id: string | null;
  /** `Created` of the project's snapshot image, RFC 3339. */
  snapshot_created_at: string | null;
  /** Concrete paths the base ships and this container lacks, e.g. `/usr/bin/socat`. */
  missing_paths: string[];
  /** Human labels for the same, e.g. "Auth bridge tunnel (socat)". */
  missing_features: string[];
  /** apt packages the project added on top of the base; migration replays these. */
  apt_delta: string[];
  /** Global npm packages the base does not ship. */
  npm_global_delta: string[];
  /** Non-package paths under /usr/local, /opt, /srv and /workspace that would
   *  be carried across. Empty when nothing user-authored was found — which is
   *  the common case. */
  verbatim_paths: string[];
  /** Data under /var that the migration destroys and cannot restore. Empty on
   *  an ordinary container; when it is not, the pre-flight has to lead with it. */
  unpreserved_data: UnpreservedData[];
  /** dpkg packages the base carries at a different version. A drift measure,
   *  not a promise that every one is newer. */
  outdated_package_count: number;
  /** Set when the container/image could not be inspected; everything else is
   *  then at its default. */
  probe_error: string | null;
}

/** What a migration should replay. All default to false. */
export interface MigrationOptions {
  /** Replay the apt and `npm -g` deltas onto the new base. */
  replay_packages: boolean;
  /** Copy the verbatim payload (/usr/local, /opt, /srv, non-bind-mounted /workspace). */
  copy_paths: boolean;
  /** Keep the `:pre-migration-<ts>` rollback tag after the migration reports
   *  success, so it can still be undone. Costs roughly a whole snapshot on disk
   *  (3.8–12.3 GB on real projects) because snapshots share almost no layers
   *  with the current base. When false the tag is dropped as soon as the
   *  migration is known to have worked, and `rollback_available` is false. */
  keep_rollback: boolean;
}

/** The outcome of one migration attempt. */
export interface MigrationReport {
  phase: MigrationPhase;
  packages_requested: string[];
  packages_installed: string[];
  packages_failed: PackageFailure[];
  paths_copied: string[];
  /** Human labels for base features the container gained. */
  features_restored: string[];
  /** A `:pre-migration-<ts>` image still exists, so `rollbackMigration` works. */
  rollback_available: boolean;
  /** One paragraph fit to show the user verbatim. */
  message: string;
}

/** In-flight phases of `MigrationState.phase`. Distinct from `MigrationPhase`,
 *  which describes *outcomes*.
 *
 *  These are **hyphenated**, matching the `triple-c.migration-state=in-progress`
 *  container label so there is exactly one spelling in the system. Compare
 *  against the constants below rather than writing the literals — that is what
 *  they are for. */
export type MigrationStatePhase =
  | "in-progress"
  | "interrupted"
  | "awaiting-confirmation";

/** A migration is running right now. Poll `getMigrationState` until it changes. */
export const MIGRATION_PHASE_IN_PROGRESS = "in-progress";
/** The app died after the container was swapped. Offer resume (call
 *  `migrateProjectToBase` again — it picks the interrupted run up) or rollback. */
export const MIGRATION_PHASE_INTERRUPTED = "interrupted";
/** Finished; `report` is populated. Offer confirm or rollback. */
export const MIGRATION_PHASE_AWAITING_CONFIRMATION = "awaiting-confirmation";

/** What a migration decided to do, frozen at pre-flight time so a resume
 *  replays the same thing (the deltas cannot be recomputed after the swap). */
export interface MigrationPlan {
  apt_packages: string[];
  npm_packages: string[];
  verbatim_paths: string[];
  missing_paths: string[];
  /** What the pre-flight found under /var that the migration would destroy,
   *  frozen so the finished report can still name it. */
  unpreserved_data: UnpreservedData[];
}

/** Persisted host-side migration record. Present only while a migration is in
 *  flight or waiting for a decision; `confirmMigration` and `rollbackMigration`
 *  both clear it. */
export interface MigrationState {
  /** One of `MigrationStatePhase`; typed loosely because an unrecognised value
   *  from a future build must not crash the UI. */
  phase: string;
  from_image_id: string | null;
  to_base_id: string | null;
  started_at: string;
  report: MigrationReport | null;
  /** The `:pre-migration-<ts>` tag holding the old system layer, if kept. */
  rollback_image: string | null;
  /** Host path of the staged payload tar, while one exists. */
  staging_path: string | null;
  options: MigrationOptions;
  plan: MigrationPlan | null;
  /** The post-swap step last started, so an interrupted run can say where it
   *  stopped. Absent on records written by older builds. */
  last_step?: string | null;
  /** RFC 3339; when `last_step` began. */
  last_step_at?: string | null;
}

// ---- Terminal file viewer (commands/file_viewer_commands.rs) ----

export interface ViewerLocation {
  line: number | null;
  col: number | null;
  end_line: number | null;
}

export type ViewerTargetState =
  | { kind: "resolved"; container_path: string }
  | { kind: "choose"; candidates: string[] }
  | { kind: "not_found"; tried: string[] };

export interface ViewerState {
  project_id: string;
  project_name: string;
  /** What was clicked, for the title and the not-found message. */
  raw_path: string;
  state: ViewerTargetState;
  initial: ViewerLocation;
}

export interface ViewerFile {
  contents_base64: string;
  truncated: boolean;
  size: number;
  /** SHA-256 hex of the returned bytes; equals the file's hash when `truncated` is false. */
  hash: string;
  editable: boolean;
  readonly_reason: string | null;
}

/** A successful save (`write.rs`'s `SavedFile`). */
export interface ViewerSaved {
  /** SHA-256 of the bytes written: the editor's new base hash. */
  hash: string;
  /** What the container hashed right after the swap; differs from `hash` only if another writer landed first. */
  disk_hash: string;
}

export interface ViewerPoll {
  exists: boolean;
  hash: string | null;
  size: number | null;
}

export type AwsAuth =
  | { method: "profile"; name: string }
  | { method: "keys"; keyring_ref: string };

export interface HostConnection {
  id: string;
  name: string;
  kind: { type: "aws"; auth: AwsAuth; default_region: string };
}

export type AwsErrorKind = AwsError["kind"];

/** What a failed AWS command rejects with (`aws::AwsError`, tagged on `kind`). */
export type AwsError =
  | { kind: "sso_expired"; profile: string }
  | { kind: "profile_not_found"; profile: string }
  | { kind: "keys_missing" }
  | { kind: "invalid_credentials"; message: string }
  | { kind: "access_denied"; action: string; message: string }
  | { kind: "state_bucket_taken"; bucket: string }
  | { kind: "quota_exceeded"; message: string }
  | { kind: "other"; message: string };

export interface CallerIdentity {
  account: string;
  arn: string;
  user_id: string;
}

export type Tier = "environment_admin" | "workspace_user";

/** One policy file of a tier (`aws/policies/<name>`); a tier needs all of its files. */
export interface PolicyFile {
  name: string;
  json: string;
}

/** `aws::pricing::HourlyEstimate`: the on-demand price of an AWS project's
 *  Fargate task per hour while it runs (a gateway sidecar adds nothing). */
export interface HourlyEstimate {
  usd_per_hour: number;
  /** Spot is on: the Price List has no Spot rates, so say it is usually cheaper. */
  note_spot: boolean;
  /** Hybrid or EFS storage: EFS is billed per GB-month, not in this figure. */
  efs_billed_separately: boolean;
  /** EC2 (E10): the user's instance's on-demand price, whatever the project
   *  reserves of it; instances scale to zero when no workspace is running. */
  ec2_instance: boolean;
  /** EC2: the figure includes the instance's 50 GiB gp3 root volume (its
   *  price could be read). A public IPv4 address is never in it. */
  root_volume_included: boolean;
}

export type Verdict = "allowed" | "denied" | "unverified";

export interface ActionResult {
  action: string;
  verdict: Verdict;
  /** Set when the row is unverified because a call failed; blocks the tier's claim. */
  note: string | null;
}

export interface TierResult {
  tier: Tier;
  results: ActionResult[];
}

export type PermissionMethod = "simulated" | { probed: { reason: string } };

export type PermissionSummary = "environment_admin" | "workspace_user" | "insufficient";

export interface PermissionReport {
  identity: CallerIdentity;
  region: string;
  method: PermissionMethod;
  summary: PermissionSummary;
  /** `[workspace_user, environment_admin]`. */
  tiers: TierResult[];
}

// ── AWS environments (phase 4; `aws::environments`, `commands::environment_commands`) ──

/** How an environment's tasks reach the network (D4). `public` is the default and costs $0. */
export type NetworkChoice =
  | { mode: "public" }
  | { mode: "private-nat" }
  | { mode: "existing"; vpc_id: string; subnet_ids: string[]; assign_public_ip: boolean };

export type ModuleKind = "environment" | "user_onboard" | "permissions_boundary";

/** An environment's validated SSM record (schema 1). */
export interface EnvironmentInfo {
  schema: number;
  name: string;
  template_version: number;
  cluster_arn: string;
  security_group_id: string;
  subnet_ids: string[];
  assign_public_ip: boolean;
  kms_key_arn: string;
  log_group: string;
  network_mode: "public" | "private-nat" | "existing";
  tenancy: string;
  /** Advisory workspace lifetime cap in hours; 0 = none (absent in v1 records). */
  max_workspace_hours: number;
}

/** A held state lock. `who`/`created`/`operation` are sanitized untrusted text. */
export interface LockInfo {
  who: string;
  created: string;
  operation: string;
  age_secs: number;
  local_process: boolean;
}

export type EnvironmentState =
  | { state: "ready" }
  | { state: "deploying"; lock: LockInfo | null }
  | { state: "update_available" }
  | { state: "incomplete"; lock: LockInfo | null }
  | { state: "externally_managed" }
  | { state: "unreadable_record"; reason: string };

/** `push_state`: push the state a failed run on this machine couldn't save (`errored.tfstate`) back to the bucket. */
export type EnvironmentAction = "join" | "update" | "repair" | "destroy" | "follow" | "unlock" | "push_state";

/** A user's EC2 capacity in an environment: their validated user record (`aws::environments::UserCompute`). */
export interface UserCompute {
  instance_type: string;
  max_instances: number;
  /** The `triple-c-user` value the cluster is named after. */
  user_tag: string;
  cluster_arn: string;
  capacity_provider: string;
}

/** `incomplete`: the last onboarding run didn't finish (Join re-applies and finishes it). `ec2`: the caller's recorded EC2 capacity, null for none. */
export type OnboardingState =
  | { state: "joined"; ec2: UserCompute | null }
  | { state: "not_joined" }
  | { state: "in_progress"; lock: LockInfo | null }
  | { state: "incomplete"; lock: LockInfo | null; ec2: UserCompute | null };

/** EC2 capacity as the onboarding module takes it (`aws::tofu_modules::Ec2Compute`). */
export interface Ec2Compute {
  instance_type: string;
  /** 1 to 4. */
  max_instances: number;
  /** The user's `triple-c-user` sign-in tag value. */
  user_tag: string;
}

/** An onboarding's EC2 choice (`environment_commands::Ec2Choice`). */
export type Ec2Choice = { kind: "none" } | ({ kind: "ec2" } & Ec2Compute);

/** `host::aws_host::Ec2Capacity`: the user's EC2 capacity in an AWS project's
 *  environment, for Host settings (phase 7). `available_*` are what the
 *  instance leaves for one workspace (null for a type the app doesn't know). */
export type Ec2Capacity =
  | {
      state: "ec2";
      compute: UserCompute;
      available_cpu: number | null;
      available_memory_mib: number | null;
    }
  | { state: "none" }
  | { state: "unusable"; reason: string }
  | { state: "unknown" };

/** One row of the app's built-in instance table (`models::project::Ec2InstanceType`). */
export interface Ec2InstanceType {
  instance_type: string;
  arch: Arch;
  vcpu: number;
  memory_mib: number;
}

/** `environment_commands::SavedBundle`. */
export interface SavedBundle {
  folder: string;
  /** An onboarding bundle's EC2 name looks taken (a warning; the README has the admin check). */
  warning: string | null;
}

export interface Ec2InstanceTable {
  default_type: string;
  types: Ec2InstanceType[];
}

export type Knowable = "yes" | "no" | "unknown";

export interface DetectedEnvironment {
  name: string;
  template_version: number | null;
  state: EnvironmentState;
  actions: EnvironmentAction[];
  info: EnvironmentInfo | null;
  onboarding: OnboardingState | null;
  /** What the caller can do with their own onboarding's run: `follow`, `unlock`, `push_state`. */
  onboarding_actions: EnvironmentAction[];
  /** Users onboarded to it (non-empty `users/<env>/…` states); null when the bucket can't be listed. */
  onboarded_users: number | null;
}

export interface EnvironmentScan {
  region: string;
  account: string;
  /** The caller's `aws:userid`. */
  owner_id: string;
  owner_key: string;
  state_bucket: Knowable;
  boundary: Knowable;
  environments: DetectedEnvironment[];
}

/** One line of an OpenTofu run's log. */
export interface TofuEvent {
  ts: string;
  level: string;
  /** The `-json` message `type`, or `"log"` for plain text. */
  kind: string;
  resource: string | null;
  action: string | null;
  message: string;
}

export interface TofuOutcome {
  ok: boolean;
  exit_code: number;
  summary: string | null;
}

/** The Tauri event a deploy's progress is emitted on (`environment_commands::PROGRESS_EVENT`). */
export const AWS_DEPLOY_PROGRESS_EVENT = "aws-deploy-progress";

/** Payload of the `aws-deploy-progress` event. Subscribe before invoking the command; match on `op_id` (or `state_key`). `result` is set only when `done`. */
export interface DeployProgress {
  op_id: string;
  /** `environments/<env>/terraform.tfstate`, `users/<env>/<ownerkey>/terraform.tfstate` or `boundary/terraform.tfstate`. */
  state_key: string;
  events: TofuEvent[];
  done: boolean;
  /** False when Cancel can't reach the run (its PID is unknown, or Windows). */
  cancellable: boolean;
  result?: TofuOutcome;
}

// ── Disk (triple-c#89) — mirror `docker/disk/*.rs` ──────────────────────────

/** `docker::disk::orphans::VolumeRole`. */
export type VolumeRole = "home" | "config";

/** `docker::disk::orphans::OrphanVolume`. */
export interface OrphanVolume {
  name: string;
  project_id: string;
  role: VolumeRole;
  project_name: string | null;
  created_at: string | null;
  last_used_at: string | null;
}

/** `docker::disk::orphans::OrphanVolumeReport`. */
export interface OrphanVolumeReport {
  volumes: OrphanVolume[];
  /** Why nothing could be listed (an untrusted project list, Docker down). */
  unavailable: string | null;
}

/** `docker::disk::usage::VolumeSizes`. */
export interface VolumeSizes {
  sizes: Record<string, number>;
  measured_at: string | null;
  error: string | null;
  /** Still measuring past the wait — not a failure. */
  pending: boolean;
}

/** `docker::disk::usage::ProjectDiskUsage`. */
export interface ProjectDiskUsage {
  home_volume_bytes: number | null;
  config_volume_bytes: number | null;
  container_bytes: number | null;
  measured_at: string | null;
  /** `HOME_VOLUME_WARN_BYTES` in Rust — the one source of the threshold. */
  home_warn_bytes: number;
  error: string | null;
  pending: boolean;
}

/** `docker::disk::caches::CacheClearItem`. */
export interface CacheClearItem {
  name: string;
  status: "cleared" | "absent" | "failed";
  freed_bytes: number;
}

/** `docker::disk::caches::CacheClearReport`. */
export interface CacheClearReport {
  items: CacheClearItem[];
  freed_bytes: number;
}

/** What a finished "Back up container" reports. */
export interface BackupOutcome {
  bytes: number;
  /** Files and folders that vanished or could not be read. */
  skipped: number;
  /** Configuration files left out because their keys could not be removed. */
  unsanitized: string[];
}

// Copy to Triple-C Web: `move_to_web/` in Rust. Names, titles and `said` are texts
// from the container or from the service: shown as text, never as anything else.

/** `move_to_web::inventory::Amount`. */
export interface WebCopyAmount {
  files: number;
  bytes: number;
}

/** What a skill, agent or command can run or allow: `move_to_web::brings::Word`. */
export type WebCopyBrings =
  | "allowed-tools"
  | "commands"
  | "hooks"
  | "initialPrompt"
  | "mcpServers"
  | "permissionMode"
  | "programs"
  | "unclear";

export interface WebCopyConversation {
  name: string;
  title: string | null;
  last: string | null;
  /** Seconds since 1970. */
  time: number;
  cwd: string | null;
  scripted: boolean;
  bytes: number;
  /** Subagents and long outputs. */
  work: WebCopyAmount;
  plans: string[];
  /** It names more plans than are looked for: some may stay. */
  has_more_plans: boolean;
}

export interface WebCopyOwn {
  name: string;
  amount: WebCopyAmount;
  brings: WebCopyBrings[];
  /** Of a skill, the first thousand that go; `amount.files` is how many there are. */
  files: string[];
  /** In its folder, but not copied. `why` as in `WebCopyNotCopied.left`; a folder ends in `/`. */
  stays: { name: string; why: string }[];
  more_stay: number;
  /** So many of its files go though nobody looked for keys in them. */
  not_looked: number;
  /** `U+0435`: letters of its name that can look like others. */
  unusual: string[];
}

/** `move_to_web::listing::Left`. */
export interface WebCopyLeft extends WebCopyAmount {
  /** Whole folders; how much is in them nobody knows. */
  folders: number;
  names: string[];
  unnamed: number;
}

export interface WebCopyRepository {
  folder: string;
  remotes: { name: string; address: string | null }[];
  /** `null` where it could not be found out. */
  not_pushed: number | null;
  changed: number | null;
  stashes: number | null;
}

/** `move_to_web::inventory::NotCopied`. `null` where it could not be read. */
export interface WebCopyNotCopied {
  environment: string[];
  mcp_servers: string[] | null;
  plugins: string[] | null;
  /** How many more there are than are named here. */
  more_mcp_servers: number;
  more_plugins: number;
  more_repositories: number;
  from_triple_c: string[];
  from_marketplace: string[];
  repositories: WebCopyRepository[] | null;
  other_plans: string[];
  /** By `move_to_web::rules::Why`. */
  left: Record<string, WebCopyLeft>;
  is_incomplete: boolean;
}

/** `move_to_web::inventory::Inventory`: what a copy could have. */
export interface WebCopyInventory {
  conversations: WebCopyConversation[];
  /** Of so many, the oldest, no title was read. */
  without_titles: number;
  memory: { folder: string; amount: WebCopyAmount }[];
  skills: WebCopyOwn[];
  agents: WebCopyOwn[];
  commands: WebCopyOwn[];
  instructions: number | null;
  /** There seems to be a key or a token in them: they need `knows` too. */
  instructions_have_key: boolean;
  /** How many more there are than are listed. They cannot be chosen, and stay; the memory goes. */
  unlisted: {
    conversations: number;
    skills: number;
    agents: number;
    commands: number;
    memory: WebCopyAmount;
    from_triple_c: number;
    from_marketplace: number;
    other_plans: number;
  };
  not_copied: WebCopyNotCopied;
}

/** `move_to_web::plan::Choice`. */
export interface WebCopyChoice {
  conversations: string[];
  work: boolean;
  memory: boolean;
  plans: boolean;
  own: { name: string; brings: WebCopyBrings[] }[];
  instructions: boolean;
  /** "I know that conversations can contain passwords and keys". */
  knows: boolean;
}

// Files of the project: `move_to_web/folders/`. All paths are below `/workspace`. A `path` goes
// back as it came, and a `name` is what is shown.

/** `move_to_web::folders::choose::Choice`: what is ticked. */
export interface WebCopyFolderChoice {
  folders: string[];
  loose: string[];
  /** Lines of what is off otherwise. */
  more: string[];
  /** Files that look like keys, or are doubtful, each by itself. */
  keys: string[];
  /** Repositories whose history needs a yes, and got it. */
  history: string[];
  /** Files that can run something, and a yes to them. */
  runs: string[];
}

export interface WebCopyFolderAmount extends WebCopyAmount {
  links: number;
}

export interface WebCopyPath {
  path: string;
  name: string;
}

/** The first of them by name, and how many there are. */
export interface WebCopyNamed {
  count: number;
  names: string[];
}

/** `move_to_web::folders::sort::Why`. */
export type WebCopyFolderWhy =
  | "remade"
  | "ignored"
  | "key"
  | "has-key"
  | "doubtful"
  | "name"
  | "token-in-name"
  | "link"
  | "special"
  | "unreadable"
  | "too-large"
  | "not-a-repository"
  | "makes-repository";

/** `move_to_web::folders::repositories::Obstacle`: why only the files of a repository can come. */
export type WebCopyObstacle =
  | "under-way"
  | "borrowed"
  | "partial"
  | "form"
  | "elsewhere"
  | "of-submodule"
  | "main-stays"
  | "circle"
  | "link"
  | "index"
  | "branch"
  | "stash-log"
  | "unreadable"
  | "git"
  | "busy"
  | "no-room"
  | "split-index"
  | "ref-not-text"
  | "too-large"
  | "long-path"
  | "off";

/** `move_to_web::folders::links::Word`: what can run something by itself. */
export type WebCopyRunsWord =
  | "claude-settings"
  | "mcp"
  | "vscode-tasks"
  | "envrc"
  | "mise"
  | "code-workspace"
  | "bare-repository"
  | "claude-skill"
  | "claude-agent"
  | "claude-command";

export interface WebCopyRuns extends WebCopyPath {
  word: WebCopyRunsWord;
  /** A bare repository: nobody has looked into its history. */
  has_unseen_history: boolean;
  /** Git has it, and the history comes: without a yes, git will call it deleted there. */
  is_tracked: boolean;
}

/** `move_to_web::folders::history::Open`: what is not known of a history. */
export type WebCopyHistoryOpen = "git" | "names" | "index" | "hidden" | "worktree" | "files" | "gone";

export interface WebCopyHistory {
  /** What may be a key in it: by name, in a file as it is now, or doubtful. */
  reasons: { name: string; why: WebCopyFolderWhy }[];
  more_reasons: number;
  /** To be said with each: in older versions only the names of files were looked at. */
  is_only_by_names: boolean;
  open: WebCopyHistoryOpen[];
  /** It only comes if its repository is in `WebCopyFolderChoice.history`. */
  needs_yes: boolean;
  amount: WebCopyFolderAmount;
}

/** `null` is "not known", and never "none". */
export interface WebCopyFolderRepository extends WebCopyPath {
  /** The main repository of a worktree or submodule. */
  of: string | null;
  is_worktree: boolean;
  branch: string | null;
  ahead: number | null;
  changed: number | null;
  stashes: number | null;
  /** Files that git was told not to look at. */
  unwatched: number;
  /** All branches and tags, that is: what only the reflog knows is not counted. */
  pushed: "all" | "not-all" | "unknown";
  obstacles: WebCopyObstacle[];
  history: WebCopyHistory;
  /** `move_to_web::folders::config::Lost`: what of its settings does not come. */
  lost: string[];
  hooks: number;
  left_refs: WebCopyNamed;
  left_logs: number;
}

export interface WebCopyFolderKey extends WebCopyPath {
  why: WebCopyFolderWhy;
  is_tracked: boolean;
}

/** `move_to_web::folders::shown::Aside`. */
export type WebCopyAside =
  | "submodule"
  | "worktree"
  | "bare-repository"
  | "in-git"
  | "empty-folder"
  | "turned-link";

/** More than one copy can hold: `move_to_web::error::OverLimit`. */
export interface WebCopyOverLimit {
  what: "files" | "bytes" | "folders" | "names";
  has: number;
  most: number;
  /** The folder that has the most of it. */
  name: string;
}

export interface WebCopyFolder extends WebCopyPath {
  amount: WebCopyFolderAmount;
  is_on: boolean;
  lines: (WebCopyPath & { why: WebCopyFolderWhy; amount: WebCopyFolderAmount })[];
  more_lines: number;
  keys: WebCopyFolderKey[];
  more_keys: number;
  doubtful: WebCopyFolderKey[];
  more_doubtful: number;
  repositories: WebCopyFolderRepository[];
  stays: Partial<Record<WebCopyFolderWhy, WebCopyNamed>>;
  aside: Partial<Record<WebCopyAside, WebCopyNamed>>;
  over: WebCopyOverLimit | null;
  not_searched: WebCopyNamed;
  left_links: WebCopyNamed;
}

/** `move_to_web::folders::shown::Shown`: what a copy could have of `/workspace`. */
export interface WebCopyFolders {
  folders: WebCopyFolder[];
  more_folders: number;
  loose: (WebCopyPath & { bytes: number; key: WebCopyFolderWhy | null })[];
  more_loose: number;
  stays: Partial<Record<WebCopyFolderWhy, WebCopyNamed>>;
  runs: WebCopyRuns[];
  more_runs: number;
  is_incomplete: boolean;
  over: WebCopyOverLimit | null;
}

/** `move_to_web::folders::later::Here`: what stays here, and the project may need there. */
export interface WebCopyHere {
  /** Keys, then what can run something, then what git ignores. */
  files: WebCopyNamed;
  /** It can be made again there. */
  again: WebCopyNamed;
  /** Those of `files` that Git will call deleted there. */
  missed: WebCopyNamed;
  /** Repositories that come without their history: nobody ticked it. */
  history: WebCopyNamed;
  /** The same for another reason. */
  no_history: WebCopyNamed;
}

/** `move_to_web::copies::Checked`: what comes of the ticks, before anybody signs in. */
export interface WebCopyChecked {
  folders: ({ path: string } & WebCopyFolderAmount)[];
  files: number;
  bytes: number;
  /** Nobody said yes to these yet: as it is they stay, and are not in the numbers. */
  runs: WebCopyRuns[];
  here: WebCopyHere;
  /** Repositories that come without their history only because nobody said yes to it. */
  without_yes: WebCopyPath[];
  over: WebCopyOverLimit | null;
}

/** `move_to_web::copies::OfFiles`: whether files of the project can go there. */
export interface WebCopyOfFiles {
  /** `null` if the system could not be asked. Nothing begins before it is known. */
  is_possible: boolean | null;
  /** On the disk with the projects of the system. */
  needed: number;
  free: number | null;
  /** Names that are there already. `to` is how ours will be called; `null`: it stays out. */
  taken: { name: string; is_folder: boolean; to: string | null }[];
  /** It could be copied without the files. */
  has_more: boolean;
}

/** What becomes of Claude's notes if the system has some: `move_to_web::run::Notes`. */
export type WebCopyNotes = "beside" | "leave";

export interface WebCopyTo {
  host: string;
  system: string;
  account: string;
}

/** `move_to_web::problem::Problem`. */
export interface WebCopyProblem {
  code: string;
  text: string;
  /** What the system itself says. */
  said?: string;
}

export interface WebCopyProgress {
  stage: "beginning" | "packing" | "sending" | "unpacking" | "placing" | "finishing";
  done: number;
  all: number;
  seconds_left: number | null;
  /** Grows while the system works. Nobody knows how far. */
  steps?: number;
  waiting: WebCopyProblem | null;
}

export interface WebCopyThing {
  kind: string;
  name: string;
  title: string | null;
  why: string | null;
  to: string | null;
  pointer: boolean | null;
}

/** Something that was chosen and was not sent. */
export interface WebCopyBehind {
  /** With `is_of_project` a path below `/workspace`. */
  name: string;
  why: WebCopyBehindWhy;
  is_of_project?: boolean;
}

/** `move_to_web::copying::StayedWhy`. From `removed` on only of files of the project. */
export type WebCopyBehindWhy =
  | "gone"
  | "grown"
  | "empty"
  | "changed"
  | "has-key"
  | "removed"
  | "off"
  | "runs"
  | { "cannot-come": WebCopyFolderWhy }
  | "of-git"
  | { history: WebCopyObstacle }
  | "history-has-key"
  | "history-unsure"
  | "off-now"
  | "not-chosen"
  | "unlisted"
  | "no-room"
  | "unsearched"
  | "key-sent"
  | "history-key-sent";

/** `move_to_web::run::Came`: a folder of the project in the system, or a loose file. */
export interface WebCopyCame {
  kind: string;
  name: string;
  status: string;
  to: string | null;
  why: string | null;
  files: number | null;
  bytes: number | null;
  links: number | null;
  repositories: number | null;
  /** Its files came, but not their history: for which repository first, and why. */
  history: { repository: string; why: string } | null;
  /** Repositories in which git finds something else than here, and what. */
  differs: [string, string[]][];
  differs_more: number;
  filtered: number;
}

/** `move_to_web::run::Lack`: what was chosen and is not there any more. */
export interface WebCopyLack {
  files: number;
  of_files: number;
  conversations: number;
  of_conversations: number;
  /** The first of them. */
  names: WebCopyBehind[];
}

/** `move_to_web::run::Outcome`. */
export interface WebCopyOutcome {
  placed: { files: number; bytes: number; counts: Record<string, Record<string, number>> };
  is_without_names: boolean;
  kept: WebCopyThing[];
  failed: WebCopyThing[];
  beside: WebCopyThing[];
  stayed: WebCopyBehind[];
  more: number;
  /** Of the project. */
  folders?: WebCopyCame[];
  here?: WebCopyHere;
}

/** `move_to_web::copies::View`: where the copy of a project is. */
export type WebCopyView =
  | { state: "none" }
  | {
      state: "signed-in";
      to: WebCopyTo;
      needed: number;
      free: number | null;
      conversations: number | null;
      has_memory: boolean;
      trouble: WebCopyProblem | null;
      /** Only with files of the project. */
      files?: WebCopyOfFiles;
    }
  | { state: "going"; to: WebCopyTo; progress: WebCopyProgress }
  | {
      state: "stopped";
      to: WebCopyTo | null;
      problem: WebCopyProblem;
      can_continue: boolean;
      can_cancel: boolean;
      can_forget: boolean;
      /** Continuing then needs `files` of it. */
      missing?: WebCopyLack;
    }
  | {
      state: "done";
      to: WebCopyTo;
      outcome: WebCopyOutcome;
      /** The last answer was lost: it can have been taken back meanwhile. */
      is_unseen: boolean;
    };
