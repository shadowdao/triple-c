import type { Project } from "../../../../lib/types";
import Toggle from "../../../ui/Toggle";
import { ConfigGroup, SwitchRow } from "../../../ui/Field";
import PermissionModeControl, { permissionModePatch } from "../../PermissionModeControl";
import ClaudeInstructionsEditor from "../../ClaudeInstructionsEditor";
import ClaudeCodeSettingsEditor from "../../ClaudeCodeSettingsEditor";
import AuthBridgeRow from "./AuthBridgeRow";
import ResourceLimitsGroup from "./ResourceLimitsGroup";
import {
  EC2_DOCKER_ACCESS_NOTE,
  EC2_VPN_HINT,
  NOT_ON_AWS,
  SANDBOX_OFF_ON_AWS,
  isAwsProject,
  sandboxEffective,
} from "../../../../lib/awsWorkspace";

interface Props {
  project: Project;
  save: (patch: Partial<Project>) => Promise<boolean>;
  disabled: boolean;
  disabledReason?: string;
}

export default function RuntimeSection({
  project,
  save,
  disabled,
  disabledReason,
}: Props) {
  const aws = isAwsProject(project);
  // Docker access and VPN need the user's own EC2 instance (not Fargate).
  const ec2 = aws && project.aws?.launch_type === "ec2";
  const noPrivileged = aws && !ec2;
  // No ECS task can run Claude Code's sandbox: not on Fargate (P9), and not
  // on the user's own EC2 instance either (E8, measured live).
  const sandboxOff = aws;
  return (
    <>
      <ConfigGroup
        title="Runtime"
        description="How much the sandbox lets Claude do, and what contains it."
      >
        <div className="pb-2 border-b border-[var(--border-color)]">
          <PermissionModeControl
            project={project}
            onChange={(mode) => save(permissionModePatch(mode))}
          />
        </div>

        <SwitchRow
          label="Sandbox mode"
          hint={
            sandboxOff
              ? `${SANDBOX_OFF_ON_AWS}: Claude Code's bash sandbox (bubblewrap) can't create its namespaces in an ECS task, on Fargate or EC2, so an AWS workspace runs with it off whatever this says.`
              : "Claude Code's bash sandbox (bubblewrap filesystem and network isolation). Triple-C is the source of truth: toggling this overrides any manual /sandbox configuration in the container's settings.json on next start."
          }
          control={
            <Toggle
              label="Sandbox mode"
              checked={sandboxEffective(project)}
              disabled={disabled || sandboxOff}
              onChange={(v) => save({ sandbox_mode_enabled: v })}
            />
          }
        />

        <SwitchRow
          label="Allow container spawning"
          hint={
            noPrivileged
              ? NOT_ON_AWS
              : ec2
                ? `Mounts the Docker socket so Claude can build and run Docker containers from inside the workspace. ${EC2_DOCKER_ACCESS_NOTE}`
                : "Mounts the Docker socket so Claude can build and run Docker containers from inside the sandbox."
          }
          control={
            <Toggle
              label="Allow container spawning"
              checked={noPrivileged ? false : project.allow_docker_access}
              disabled={disabled || noPrivileged}
              onChange={(v) => save({ allow_docker_access: v })}
            />
          }
        />

        <SwitchRow
          label="VPN support"
          hint={noPrivileged ? NOT_ON_AWS : ec2 ? EC2_VPN_HINT : "Grants NET_ADMIN and the /dev/net/tun device so a VPN client (PIA, WireGuard, OpenVPN) can build a tunnel inside the container. Without it a client installs and runs but its connection hangs until it times out. Anything in the container can then reconfigure the container's own network stack; the host's is untouched. Changing this recreates the container on its next start — the home and .claude volumes are preserved."}
          control={
            <Toggle
              label="VPN support"
              checked={noPrivileged ? false : project.vpn_support_enabled}
              disabled={disabled || noPrivileged}
              onChange={(v) => save({ vpn_support_enabled: v })}
            />
          }
        />

        {/* Not gated on `disabled`: the bridge is host-side and has its own
            command, so it can be switched on while a login is hanging — which
            is the only moment anyone reaches for it. It owns its state rather
            than going through `save`. */}
        <AuthBridgeRow project={project} />

        <SwitchRow
          label="Mission Control"
          hint="A web dashboard for monitoring and managing Claude sessions remotely."
          control={
            <Toggle
              label="Mission Control"
              checked={project.mission_control_enabled}
              disabled={disabled}
              onChange={(v) => save({ mission_control_enabled: v })}
            />
          }
        />

        {disabled && disabledReason && (
          <p className="text-xs text-[var(--text-disabled)]">{disabledReason}</p>
        )}
      </ConfigGroup>

      {/* An AWS workspace is sized in Host settings instead. */}
      {!aws && (
        <ResourceLimitsGroup
          project={project}
          save={save}
          disabled={disabled}
          disabledReason={disabledReason}
        />
      )}

      <ConfigGroup
        title="Claude instructions"
        description="Written to ~/.claude/CLAUDE.md inside this project's container."
      >
        <ClaudeInstructionsEditor
          instructions={project.claude_instructions ?? ""}
          disabled={disabled}
          disabledReason={disabledReason}
          onSave={(value) => save({ claude_instructions: value || null })}
        />
      </ConfigGroup>

      <ConfigGroup
        title="Claude Code settings"
        description={
          "Per-project CLI behaviour. Anything left on Global follows Settings; " +
          "Off overrides a global On. Changing any of these recreates the container, " +
          "which commits a new image layer — so flipping switches repeatedly costs disk. " +
          "Turning TUI mode, Effort level, Focus mode or Session recap back to Global " +
          "also needs the base image updated first: those four are cleared by removing a " +
          "key, and an older image's startup script ignores the instruction to remove it. " +
          "Update the base image from Overview. TUI mode, Effort level and Focus mode " +
          "visibly refuse to switch off until you do; Session recap just stays off silently."
        }
      >
        <ClaudeCodeSettingsEditor
          scope="project"
          settings={project.claude_code_settings}
          disabled={disabled}
          disabledReason={disabledReason}
          onSave={(settings) => save({ claude_code_settings: settings })}
        />
      </ConfigGroup>
    </>
  );
}
