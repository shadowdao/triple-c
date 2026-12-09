import { useCallback, useEffect, useState } from "react";
import type { OrphanVolume, OrphanVolumeReport, VolumeSizes } from "../../lib/types";
import {
  deleteOrphanVolume,
  getVolumeSizes,
  listOrphanVolumes,
} from "../../lib/tauri-commands";
import { formatBytes } from "../../lib/formatBytes";
import Button from "../ui/Button";
import TypedConfirmModal from "../ui/TypedConfirmModal";

const ROLE_LABEL: Record<OrphanVolume["role"], string> = {
  home: "Home volume",
  config: "Claude config volume",
};

function formatDate(iso: string | null): string | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isNaN(t) ? null : new Date(t).toLocaleDateString();
}

/**
 * Home and config volumes no project owns any more (triple-c#89).
 *
 * Listed, never deleted automatically: each one is deleted on its own, against
 * its own name typed out, because the config volume holds a Claude login and
 * every transcript the project had. The backend decides what is an orphan and
 * re-checks it at delete time; this component only shows the answer.
 *
 * Sizes come from Docker's whole-host measurement, which can take minutes on a
 * large disk, so the list renders first and sizes fill in when they arrive.
 */
export default function OrphanVolumesSettings() {
  const [report, setReport] = useState<OrphanVolumeReport | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [sizes, setSizes] = useState<VolumeSizes | null>(null);
  const [measuring, setMeasuring] = useState(false);
  const [confirming, setConfirming] = useState<OrphanVolume | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const measure = useCallback(async (refresh: boolean) => {
    setMeasuring(true);
    try {
      setSizes(await getVolumeSizes(refresh));
    } catch (e) {
      setSizes({ sizes: {}, measured_at: null, error: String(e), pending: false });
    } finally {
      setMeasuring(false);
    }
  }, []);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      const r = await listOrphanVolumes();
      setReport(r);
      if (r.volumes.length > 0) void measure(false);
    } catch (e) {
      setLoadError(String(e));
    }
  }, [measure]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleDelete = async (typed: string) => {
    if (!confirming) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await deleteOrphanVolume(confirming.name, typed);
      setNotice(`Deleted ${confirming.name}.`);
      setConfirming(null);
      await load();
    } catch (e) {
      // Kept open so the reason is read where the user is looking.
      setDeleteError(String(e));
    } finally {
      setDeleting(false);
    }
  };

  const sizeText = (name: string): string => {
    const bytes = sizes?.sizes[name];
    if (bytes !== undefined) return formatBytes(bytes);
    if (measuring) return "Measuring…";
    return "Size unknown";
  };

  const volumes = report?.volumes ?? [];
  const totalKnown = volumes.reduce((sum, v) => sum + (sizes?.sizes[v.name] ?? 0), 0);

  return (
    <div className="space-y-3" data-testid="orphan-volumes">
      <div>
        <h3 className="text-sm font-medium">Orphaned volumes</h3>
        <p className="text-xs text-[var(--text-secondary)] leading-snug mt-0.5">
          Home and Claude config volumes that belong to no project in this Triple-C and that no
          container uses. Nothing here is deleted unless you delete it.
        </p>
        <p className="text-xs text-[var(--text-secondary)] leading-snug mt-1">
          <span aria-hidden="true">⚠ </span>
          Another Triple-C install using this same Docker (for example a Windows and a WSL copy,
          another user, or a development build) keeps its own project list. Its volumes are
          recognised when it labelled them or still has a saved snapshot, but older ones may
          not be — check the name and dates before deleting.
        </p>
      </div>

      {loadError && (
        <p role="alert" className="text-xs text-[var(--error)]">
          {loadError}
        </p>
      )}

      {report?.unavailable && (
        <p className="text-xs px-3 py-2 bg-[var(--bg-primary)] border border-[var(--warning)] rounded">
          {report.unavailable}
        </p>
      )}

      {notice && (
        <p role="status" className="text-xs text-[var(--text-secondary)]">
          {notice}
        </p>
      )}

      {report && !report.unavailable && volumes.length === 0 && (
        <p className="text-xs text-[var(--text-secondary)]">No orphaned volumes.</p>
      )}

      {volumes.length > 0 && (
        <>
          <ul className="space-y-1.5">
            {volumes.map((v) => {
              const created = formatDate(v.created_at);
              const lastUsed = formatDate(v.last_used_at);
              return (
                <li
                  key={v.name}
                  data-testid={`orphan-${v.name}`}
                  className="flex items-start gap-2 px-2 py-1.5 bg-[var(--bg-primary)] border border-[var(--border-color)] rounded-[var(--radius-control)]"
                >
                  <div className="flex-1 min-w-0 text-xs">
                    <div className="text-[var(--text-primary)]">
                      {v.project_name ?? "Unknown project"}{" "}
                      <span className="text-[var(--text-secondary)]">· {ROLE_LABEL[v.role]}</span>
                    </div>
                    <div className="font-mono text-[11px] text-[var(--text-secondary)] break-all">
                      {v.name}
                    </div>
                    <div className="text-[var(--text-secondary)]">
                      {sizeText(v.name)}
                      {created && ` · created ${created}`}
                      {` · last used ${lastUsed ?? "unknown"}`}
                    </div>
                  </div>
                  <Button
                    variant="danger"
                    onClick={() => {
                      setNotice(null);
                      setDeleteError(null);
                      setConfirming(v);
                    }}
                  >
                    Delete…
                  </Button>
                </li>
              );
            })}
          </ul>
          <div className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
            <span>
              {sizes?.error
                ? sizes.error
                : sizes?.measured_at
                  ? `${formatBytes(totalKnown)} in total`
                  : measuring
                    ? "Measuring sizes…"
                    : null}
            </span>
            <Button onClick={() => void measure(true)} disabled={measuring}>
              {measuring ? "Measuring…" : "Measure again"}
            </Button>
          </div>
        </>
      )}

      {confirming && (
        <TypedConfirmModal
          title="Delete orphaned volume"
          expected={confirming.name}
          subject="volume name"
          confirmLabel="Delete volume"
          busy={deleting}
          error={deleteError}
          onConfirm={(typed) => void handleDelete(typed)}
          onCancel={() => {
            setConfirming(null);
            setDeleteError(null);
          }}
        >
          <p>
            This permanently deletes{" "}
            <strong className="text-[var(--text-primary)]">
              {confirming.project_name ?? "an unknown project"}
            </strong>
            &rsquo;s {ROLE_LABEL[confirming.role].toLowerCase()}.
          </p>
          <p>
            {confirming.role === "config"
              ? "It holds that project's Claude login, plugins, skills and every session transcript."
              : "It holds that project's home directory: dotfiles, shell history, installed tools, caches and anything else saved under /home/claude."}{" "}
            There is no other copy.
          </p>
        </TypedConfirmModal>
      )}
    </div>
  );
}
