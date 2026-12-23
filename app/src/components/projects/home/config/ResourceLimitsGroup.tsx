import { useEffect, useState } from "react";
import type { Project, ResourceLimit, ResourceLimitDefaults } from "../../../../lib/types";
import { getResourceLimitDefaults } from "../../../../lib/tauri-commands";
import { ConfigGroup, SwitchRow, monoInputClass, selectClass } from "../../../ui/Field";

/** Mirror `docker/limits.rs`, which has the final say on a save. */
const MIN_MEMORY_MIB = 512;
const MAX_MEMORY_MIB = 16 * 1024 * 1024;
const MIN_PIDS = 256;
const MAX_PIDS = 4_194_304;

interface Props {
  project: Project;
  save: (patch: Partial<Project>) => Promise<boolean>;
  disabled: boolean;
  disabledReason?: string;
}

/** MiB as GiB with at most one decimal. */
const gib = (mib: number) => String(Math.round((mib / 1024) * 10) / 10);

function parseMemory(text: string): number | null {
  const mib = text.trim() === "" ? NaN : Math.round(Number(text) * 1024);
  return mib >= MIN_MEMORY_MIB && mib <= MAX_MEMORY_MIB ? mib : null;
}

function parsePids(text: string): number | null {
  const n = Number(text);
  return Number.isInteger(n) && n >= MIN_PIDS && n <= MAX_PIDS ? n : null;
}

/** Memory and process limits of a Docker project's container. */
export default function ResourceLimitsGroup({ project, save, disabled, disabledReason }: Props) {
  const [defaults, setDefaults] = useState<ResourceLimitDefaults | null>(null);
  useEffect(() => {
    let cancelled = false;
    getResourceLimitDefaults()
      .then((d) => !cancelled && setDefaults(d))
      // Only the numbers beside "Default" are missing then.
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const memory = defaults?.memory_mib ?? null;
  const engine = defaults?.engine_memory_mib ?? null;
  return (
    <ConfigGroup
      title="Resource limits"
      description="Keeps a runaway process inside this project's container instead of letting it take down the machine. Applied on the next start, without recreating the container."
    >
      <LimitRow
        label="Memory limit"
        hint={
          (memory && engine
            ? `Default is ${gib(memory)} GiB, half of the ${gib(engine)} GiB Docker has. `
            : "Default is half of the memory Docker has. ") +
          "At the limit, Linux kills a process in this container, often the biggest one. No swap is added on top."
        }
        limit={project.memory_limit}
        defaultText={memory ? `${gib(memory)} GiB` : null}
        inputLabel="Memory limit in GiB"
        unit="GiB"
        format={gib}
        parse={parseMemory}
        initial={memory ?? 4096}
        problem="Enter at least 0.5 GiB."
        disabled={disabled}
        onSave={(memory_limit) => save({ memory_limit })}
      />
      <LimitRow
        label="Process limit"
        hint="Counts threads as well as processes. At the limit, starting another one fails; what already runs carries on."
        limit={project.pids_limit}
        defaultText={defaults ? String(defaults.pids) : null}
        inputLabel="Process limit count"
        unit="processes"
        format={String}
        parse={parsePids}
        initial={defaults?.pids ?? 8192}
        problem={`Enter a whole number from ${MIN_PIDS} to ${MAX_PIDS}.`}
        disabled={disabled}
        onSave={(pids_limit) => save({ pids_limit })}
      />
      {disabled && disabledReason && (
        <p className="text-xs text-[var(--text-disabled)]">{disabledReason}</p>
      )}
    </ConfigGroup>
  );
}

function LimitRow({
  label,
  hint,
  limit,
  defaultText,
  inputLabel,
  unit,
  format,
  parse,
  initial,
  problem,
  disabled,
  onSave,
}: {
  label: string;
  hint: string;
  limit: ResourceLimit;
  defaultText: string | null;
  inputLabel: string;
  unit: string;
  format: (value: number) => string;
  parse: (text: string) => number | null;
  /** What the field starts from when "Custom" is picked. */
  initial: number;
  problem: string;
  disabled: boolean;
  onSave: (limit: ResourceLimit) => void;
}) {
  const stored = limit.mode === "custom" ? limit.value : null;
  // The text being edited; null when "Custom" is not selected. Picking it only
  // opens the field: the value is saved when the field loses focus.
  const [draft, setDraft] = useState<string | null>(stored === null ? null : format(stored));
  const [invalid, setInvalid] = useState(false);
  useEffect(() => {
    setDraft(stored === null ? null : format(stored));
    setInvalid(false);
    // `format` is a module-level function.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [limit.mode, stored]);

  const pick = (mode: string) => {
    setInvalid(false);
    if (mode === "custom") {
      setDraft(format(initial));
      return;
    }
    setDraft(null);
    if (mode !== limit.mode) onSave({ mode: mode as "default" | "unlimited" });
  };

  const commit = () => {
    if (draft === null) return;
    // Unchanged text is not an edit: the display is rounded.
    if (stored !== null && draft === format(stored)) {
      setInvalid(false);
      return;
    }
    const value = parse(draft);
    setInvalid(value === null);
    if (value !== null) onSave({ mode: "custom", value });
  };

  return (
    <div>
      <SwitchRow
        label={label}
        hint={hint}
        control={
          <div className="flex items-center gap-2">
            {draft !== null && (
              <>
                <input
                  type="text"
                  inputMode="decimal"
                  aria-label={inputLabel}
                  aria-invalid={invalid}
                  value={draft}
                  disabled={disabled}
                  autoFocus={stored === null}
                  onChange={(e) => setDraft(e.target.value)}
                  onBlur={commit}
                  className={`${monoInputClass} max-w-24`}
                />
                <span className="text-xs text-[var(--text-secondary)]">{unit}</span>
              </>
            )}
            <select
              aria-label={label}
              value={draft !== null ? "custom" : limit.mode}
              disabled={disabled}
              onChange={(e) => pick(e.target.value)}
              className={selectClass}
            >
              <option value="default">{defaultText ? `Default (${defaultText})` : "Default"}</option>
              <option value="custom">Custom</option>
              <option value="unlimited">Unlimited</option>
            </select>
          </div>
        }
      />
      {invalid && (
        <p role="alert" className="mt-1 text-right text-xs text-[var(--error)]">
          {problem} The change was not saved.
        </p>
      )}
    </div>
  );
}
